//! Export as PDF, PNG and SVG (docs/traces/export.md): what the document worker writes for
//! ExportType 0, 1 and 2. PNG and SVG are one file per page, `<visibleName> - page N.<ext>`, in
//! the folder ExportTask made; PDF is one file.
//!
//! Not drawn yet, as in the viewer: typed text and images, and templates on PDF export's note
//! pages, so a page shows less than
//! the app's. The vectorizer's raster tracing is the app's in outline (an aliased raster of the
//! traced set, one even-odd polygon set per colour); its clustering and simplifier were not
//! traced, so rmclient traces pixel edges and only drops collinear points (looks only).

use crate::ink::{Canvas, Xform};
use crate::lines::{ItemValue, Line};
use crate::scene::{Doc, Page, Scene};
use anyhow::{Context, Result};
use base64::Engine;
use std::collections::HashMap;
use pdfium_render::prelude::PdfiumLibraryBindingsAccessor;
use std::path::{Path, PathBuf};

/// m: 5 mm at 227 per inch (DAT_140c8cf18).
const MARGIN: f64 = 44.685;

/// ExportType (PlatformHelpers moc).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Pdf,
    Png,
    Svg,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Pdf => "pdf",
            Format::Png => "png",
            Format::Svg => "svg",
        }
    }
    /// The word in "Unable to export %1 as PDF" and the dialog's radio buttons.
    pub fn label(self) -> &'static str {
        match self {
            Format::Pdf => "PDF",
            Format::Png => "PNG",
            Format::Svg => "SVG",
        }
    }
}

/// Content bounds (scene bounds with flags 7): line points grown by half their width, glyph
/// rects, each moved by its anchor offset, and the root text's box (flag 2). How Qt pads a
/// path item's bounding rect was not traced (inferred: half the widest point).
pub fn content_bounds(scene: &Scene) -> Option<(f64, f64, f64, f64)> {
    let mut b: Option<(f64, f64, f64, f64)> = None;
    let mut add = |l: f64, t: f64, r: f64, bt: f64| {
        b = Some(match b {
            None => (l, t, r, bt),
            Some((a, c, d, e)) => (a.min(l), c.min(t), d.max(r), e.max(bt)),
        });
    };
    scene.walk(&mut |v, (ox, oy)| match v {
        ItemValue::Line(l) => {
            if let Some(p) = l.points.as_ref().map(|p| p.v.v2()) {
                for q in p {
                    let h = q.width as f64 / 8.0;
                    add(q.x as f64 + ox - h, q.y as f64 + oy - h, q.x as f64 + ox + h, q.y as f64 + oy + h);
                }
            }
        }
        ItemValue::Glyph(g) => {
            for &[x, y, w, h] in g.rects.as_ref().map(|r| r.v.0.as_slice()).unwrap_or_default() {
                add(x + ox, y + oy, x + ox + w, y + oy + h);
            }
        }
        // SceneImageItem slot +0x18: the item transform's mapRect of its rect.
        ItemValue::Raw { kind: 7, bytes } => {
            if let Some((_, g)) = crate::scene::image(bytes) {
                let (l, t, r, bt) = crate::images::bounds(&g);
                add(l + ox, t + oy, r + ox, bt + oy);
            }
        }
        _ => {}
    });
    if let Some((l, t, r, bt)) = scene.text.as_ref().and_then(|t| t.bounds) {
        add(l, t, r, bt);
    }
    b
}

/// The exported page's rect as toAlignedRect (x, y, w, h) (doExportDocument, _global.c:930883-
/// 930910): FUN_1408a8a70(scene, landscape) (section 6) for a page with no source page; for a
/// PDF-backed page the scene's bounding rect (scene +0x2c0 after FUN_1408ab350(scene, 1): the
/// tree's bounds united with the root text's) united with the primary content rect, the PDF
/// page. The paper rect plays no part there. rmclient has no root text bounds yet.
pub fn page_rect(page: &Page, landscape: bool) -> (i64, i64, i64, i64) {
    rect_of(page.scene.as_ref(), page.pdf.as_ref(), landscape)
}

fn rect_of(scene: Option<&Scene>, pdf: Option<&crate::pdf::OpenPage>, landscape: bool) -> (i64, i64, i64, i64) {
    let c = scene.and_then(content_bounds);
    if let Some(pdf) = pdf {
        let (pw, ph) = pdf.scene_size();
        let (mut l0, mut t0, mut r0, mut b0): (f64, f64, f64, f64) = (-pw / 2.0, 0.0, pw / 2.0, ph);
        if let Some(c) = c {
            (l0, t0, r0, b0) = (l0.min(c.0), t0.min(c.1), r0.max(c.2), b0.max(c.3));
        }
        let (ax, ay) = (l0.floor() as i64, t0.floor() as i64);
        return (ax, ay, r0.ceil() as i64 - ax, b0.ceil() as i64 - ay);
    }
    let (sw, sh) = scene.map(|s| s.paper()).unwrap_or(crate::scene::DEFAULT_PAPER);
    let p = (-sw / 2.0, 0.0, sw, sh);
    let l = (-sh / 2.0, 0.0, sh, sw);
    let (x, w, mut h);
    if landscape {
        (x, w, h) = (l.0, l.2, l.3);
    } else if c.is_none_or(|c| p.0 - MARGIN < c.0 && c.2 < p.0 + p.2 + MARGIN) {
        (x, w, h) = (p.0, p.2, p.3);
    } else {
        (x, w, h) = (l.0, l.2, p.3);
    }
    if let Some(c) = c
        && c.3 > h + MARGIN
    {
        h = c.3 + MARGIN;
    }
    let (l0, t0, r0, b0): (f64, f64, f64, f64) = (x, 0.0, x + w, h);
    // QRectF::toAlignedRect: floor of the left/top, ceil of the right/bottom.
    let (ax, ay) = (l0.floor() as i64, t0.floor() as i64);
    (ax, ay, r0.ceil() as i64 - ax, b0.ceil() as i64 - ay)
}

/// pageOutputPath FUN_140571e30: `<folder>/<name> - page <n>.<ext>`, the name sanitised as
/// validUniqueFilePath does (`.\/:*?"<>|` to `_`). Existing files are overwritten. Only the
/// document name is cut, in UTF-16 units (0x140571f39..0x140571f5d): with L the length of
/// ` - page <n>` plus the extension, a name with L + 1 + name > 255 becomes its first 254 - L
/// units, so the file name is 255.
pub fn page_path(folder: &Path, name: &str, n: usize, ext: &str) -> PathBuf {
    let part = format!(" - page {n}");
    let l = part.encode_utf16().count() + ext.encode_utf16().count();
    let name = if l + 1 + name.encode_utf16().count() <= 255 {
        name.to_owned()
    } else {
        crate::library::edit::qstring_left(name, 254usize.saturating_sub(l))
    };
    let s: String = format!("{name}{part}").chars().map(|c| if ".\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    folder.join(format!("{s}.{ext}"))
}

/// One page as the PNG exporter draws it: W x H at 1 px per scene unit, white base, the PDF
/// page and the ink (FUN_1408eb850 with lambda_2), antialiased.
pub fn png_page(page: &Page, landscape: bool) -> Result<Canvas> {
    let (x, y, w, h) = page_rect(page, landscape);
    let mut c = Canvas::new(w.max(1) as usize, h.max(1) as usize, 0xffffffff);
    page.draw(&mut c, Xform { m11: 1.0, m22: 1.0, dx: -x as f64, dy: -y as f64 })?;
    Ok(c)
}

/// QImageWriter for ".png" from Format_RGB32: 8-bit RGB, no alpha.
pub fn png_bytes(c: &Canvas) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, c.w as u32, c.h as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let mut wr = e.write_header()?;
        let mut rgb = Vec::with_capacity(c.px.len() * 3);
        for &p in &c.px {
            rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
        wr.write_image_data(&rgb)?;
    }
    Ok(out)
}

/// QString::number(v, 'g', 6).
pub fn g6(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return "0".into();
    }
    let sci = format!("{v:.5e}");
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let trim = |s: &str| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s.to_owned() }
    };
    if !(-4..6).contains(&exp) {
        format!("{}e{}{:02}", trim(mant), if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        let prec = (5 - exp).max(0) as usize;
        trim(&format!("{v:.prec$}"))
    }
}

/// QString::toHtmlEscaped.
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A path the vectorizer emits (the painter's beginPath style, then moveTo/lineTo runs).
#[derive(Debug, Clone, PartialEq)]
pub struct VPath {
    pub color: u32,
    /// A merged text highlight (4.3), which the PDF painter can turn into an annotation.
    pub highlight: bool,
    pub darken: bool,
    pub kind: Style,
    /// Each run starts with a moveTo; no close.
    pub runs: Vec<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    /// width in scene units, cap (0 flat, 1 square, 2 round), join (0 bevel, 1 miter, 2 round)
    Stroke { width: f64, cap: u8, join: u8 },
    /// An image item through the painter's addImage (4.1): the decoded picture over the unit
    /// rect (-0.5, -0.5, 1, 1) under `m`, the item transform then the anchor offset (Qt's
    /// m11, m12, m21, m22, dx, dy). No runs; colour and darken unused.
    Image { pic: std::sync::Arc<tiny_skia::Pixmap>, m: crate::images::Geometry },
    Fill { even_odd: bool },
}

fn line_points(l: &Line) -> Vec<crate::lines::Point> {
    l.points.as_ref().map(|p| p.v.v2()).unwrap_or_default()
}

fn bbox(l: &Line, off: (f64, f64)) -> Option<(f64, f64, f64, f64)> {
    let p = line_points(l);
    let h = p.iter().map(|q| q.width as f64 / 8.0).fold(0.0, f64::max);
    let xs = p.iter().map(|q| q.x as f64 + off.0);
    let ys = p.iter().map(|q| q.y as f64 + off.1);
    let (l0, r0) = xs.fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)));
    let (t0, b0) = ys.fold((f64::MAX, f64::MIN), |(a, b), y| (a.min(y), b.max(y)));
    (l0 <= r0).then_some((l0 - h, t0 - h, r0 + h, b0 + h))
}

/// SceneVectorizer FUN_1409d9a80 with flags 3 (section 4): direct lines, then merged text
/// highlights, then the traced raster set.
pub fn vectorize(scene: &Scene) -> Vec<VPath> {
    // 4.1: erasers' extents; fineliners and highlighters clear of them are drawn directly.
    // (The app splits per layer at each eraser; any overlap here is inferred to be the same.)
    let mut erasers = Vec::new();
    scene.walk(&mut |v, off| {
        if let ItemValue::Line(l) = v
            && l.tool == Some(6)
            && let Some(b) = bbox(l, off)
        {
            erasers.push(b);
        }
    });
    let hits = |b: (f64, f64, f64, f64)| erasers.iter().any(|e| b.0 < e.2 && e.0 < b.2 && b.1 < e.3 && e.1 < b.3);
    let is_direct = |l: &Line, off: (f64, f64)| {
        matches!(l.tool, Some(4 | 5 | 17 | 18)) && bbox(l, off).is_none_or(|b| !hits(b))
    };
    let mut out = Vec::new();
    let mut highlights: Vec<(u32, [f64; 4])> = Vec::new();
    let mut raster_tools: HashMap<u32, bool> = HashMap::new();
    scene.walk(&mut |v, off| match v {
        ItemValue::Line(l) if is_direct(l, off) => {
            let p = line_points(l);
            let Some(first) = p.first() else { return };
            let tool = l.tool.unwrap_or(0);
            let color = crate::ink::line_color(tool, l.color.unwrap_or(0), l.argb.unwrap_or(0xff000000));
            // 4.2: round/round; tool 5 square/bevel darken; tool 18 flat/bevel darken.
            let (cap, join, darken) = match tool {
                5 => (1, 0, true),
                18 => (0, 0, true),
                _ => (2, 2, false),
            };
            out.push(VPath {
                color,
                highlight: false,
                darken,
                kind: Style::Stroke { width: first.width as f64 * 0.25, cap, join },
                runs: vec![p.iter().map(|q| (q.x as f64 + off.0, q.y as f64 + off.1)).collect()],
            });
        }
        ItemValue::Line(l) if l.tool != Some(6) && l.tool != Some(8) => {
            let tool = l.tool.unwrap_or(0);
            let color = crate::ink::line_color(tool, l.color.unwrap_or(0), l.argb.unwrap_or(0xff000000));
            let blend = matches!(tool, 5 | 18 | 23);
            let e = raster_tools.entry(color).or_insert(blend);
            *e &= blend;
        }
        // Images join the output list in sequence order; one with no picture is left out
        // (images.md 3: no placeholder in PDF or SVG).
        ItemValue::Raw { kind: 7, bytes } => {
            if let Some((v, g)) = crate::scene::image(bytes)
                && let Some(pic) = scene.images.get(&v.key)
            {
                let m = [g[0], g[1], g[2], g[3], g[4] + off.0, g[5] + off.1];
                out.push(VPath { color: 0, highlight: false, darken: false, kind: Style::Image { pic, m }, runs: Vec::new() });
            }
        }
        ItemValue::Glyph(g) => {
            let c = g.color.unwrap_or(0);
            let col = crate::ink::line_color(18, if c == 0 { 3 } else { c }, g.argb.unwrap_or(0xff000000));
            for &[x, y, w, h] in g.rects.as_ref().map(|r| r.v.0.as_slice()).unwrap_or_default() {
                highlights.push((col, [x + off.0, y + off.1, x + off.0 + w, y + off.1 + h]));
            }
        }
        _ => {}
    });
    out.extend(merge_highlights(highlights));
    out.extend(trace(scene, &raster_tools, &is_direct));
    out
}

/// 4.3: sorted, same colour, same top and bottom, touching: merged. Colour drawn over white
/// (FUN_1409d2080, inferred to be source-over on white), darken, winding fill.
fn merge_highlights(mut h: Vec<(u32, [f64; 4])>) -> Vec<VPath> {
    h.sort_by(|a, b| (a.0, a.1[1], a.1[3], a.1[0]).partial_cmp(&(b.0, b.1[1], b.1[3], b.1[0])).unwrap());
    let mut merged: Vec<(u32, [f64; 4])> = Vec::new();
    for (c, r) in h {
        if let Some((pc, pr)) = merged.last_mut()
            && *pc == c
            && pr[1] == r[1]
            && pr[3] == r[3]
            && r[0] <= pr[2]
        {
            pr[2] = pr[2].max(r[2]);
            continue;
        }
        merged.push((c, r));
    }
    let mut by: Vec<(u32, Vec<[f64; 4]>)> = Vec::new();
    for (c, r) in merged {
        match by.iter_mut().find(|(x, _)| *x == c) {
            Some((_, v)) => v.push(r),
            None => by.push((c, vec![r])),
        }
    }
    by.into_iter()
        .map(|(c, rs)| VPath {
            color: over_white(c),
            highlight: true,
            darken: true,
            kind: Style::Fill { even_odd: false },
            runs: rs.into_iter().map(|[l, t, r, b]| vec![(l, t), (r, t), (r, b), (l, b)]).collect(),
        })
        .collect()
}

fn over_white(c: u32) -> u32 {
    let a = (c >> 24) & 0xff;
    let ch = |s: u32| (((c >> s) & 0xff) * a + 255 * (255 - a)) / 255;
    0xff000000 | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// 4.4: the raster set drawn aliased at 1 px per scene unit with a 64 px margin, each pixel
/// given the nearest of the set's colours (rmclient's renderer antialiases, so a pixel counts
/// when at least half covered, relative to the colour's own alpha), then each colour's pixel
/// edges traced into even-odd polygons in that colour, alpha kept (the SVG's opacity). White
/// ink on the white base is not seen (APPROX: the app renders on a transparent base).
fn trace(scene: &Scene, colors: &HashMap<u32, bool>, is_direct: &dyn Fn(&Line, (f64, f64)) -> bool) -> Vec<VPath> {
    if colors.is_empty() {
        return Vec::new();
    }
    // Lines are skipped by identity of their points pointer: the walk's direct decision with
    // offsets is redone here from the same items.
    let mut direct: Vec<*const Line> = Vec::new();
    scene.walk(&mut |v, off| {
        if let ItemValue::Line(l) = v
            && is_direct(l, off)
        {
            direct.push(l as *const Line);
        }
    });
    let Some((l, t, r, b)) = content_bounds(scene) else { return Vec::new() };
    let (ox, oy) = ((l - 64.0).floor(), (t - 64.0).floor());
    let (w, h) = (((r + 64.0).ceil() - ox) as usize, ((b + 64.0).ceil() - oy) as usize);
    if w == 0 || h == 0 || w * h > 64_000_000 {
        return Vec::new();
    }
    let mut c = Canvas::new(w, h, 0xffffffff);
    scene.draw_tree_where(&mut c, Xform { m11: 1.0, m22: 1.0, dx: -ox, dy: -oy }, &|v| match v {
        ItemValue::Line(l) => !direct.contains(&(l as *const Line)),
        _ => false,
    });
    let palette: Vec<u32> = colors.keys().copied().filter(|&c| c & 0xffffff != 0xffffff).collect();
    let mut label = vec![u32::MAX; w * h];
    for (i, &p) in c.px.iter().enumerate() {
        if p & 0xffffff == 0xffffff {
            continue;
        }
        let d = [255.0 - ((p >> 16) & 0xff) as f64, 255.0 - ((p >> 8) & 0xff) as f64, 255.0 - (p & 0xff) as f64];
        let mut best = (f64::MAX, 0.0, 0u32);
        for &k in &palette {
            let e = [255.0 - ((k >> 16) & 0xff) as f64, 255.0 - ((k >> 8) & 0xff) as f64, 255.0 - (k & 0xff) as f64];
            let ee: f64 = e.iter().map(|x| x * x).sum();
            if ee == 0.0 {
                continue;
            }
            let tt = (d[0] * e[0] + d[1] * e[1] + d[2] * e[2]) / ee;
            // A colour cannot make a pixel darker than its own alpha allows; among equal fits
            // the one whose alpha is nearest the coverage wins (an opaque pen and a translucent
            // marker of the same RGB otherwise tie).
            let a = (k >> 24) as f64 / 255.0;
            if tt > a * 1.15 + 0.02 {
                continue;
            }
            let res: f64 = (0..3).map(|j| (d[j] - tt * e[j]).powi(2)).sum::<f64>() + 1e-3 * (a - tt).abs();
            if res < best.0 {
                best = (res, tt, k);
            }
        }
        if best.0 < f64::MAX && best.1 >= 0.5 * ((best.2 >> 24) as f64 / 255.0) {
            label[i] = best.2;
        }
    }
    let mut keys: Vec<u32> = palette.clone();
    keys.sort();
    let mut out = Vec::new();
    for k in keys {
        let runs = contours(&label, w, h, k)
            .into_iter()
            .map(|run| run.into_iter().map(|(x, y)| (x as f64 + ox, y as f64 + oy)).collect())
            .collect::<Vec<Vec<(f64, f64)>>>();
        if runs.is_empty() {
            continue;
        }
        out.push(VPath { color: k, highlight: false, darken: colors[&k], kind: Style::Fill { even_odd: true }, runs });
    }
    out
}

/// The pixel-edge boundaries of the pixels labelled `k`, as closed loops of corner points with
/// collinear points dropped (the last point is not repeated: the painter emits no close).
fn contours(label: &[u32], w: usize, h: usize, k: u32) -> Vec<Vec<(i32, i32)>> {
    let at = |x: i32, y: i32| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && label[y as usize * w + x as usize] == k;
    let mut next: HashMap<(i32, i32), Vec<(i32, i32)>> = HashMap::new();
    let mut starts = Vec::new();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if !at(x, y) {
                continue;
            }
            let mut e = |a: (i32, i32), b: (i32, i32)| {
                next.entry(a).or_default().push(b);
                starts.push(a);
            };
            if !at(x, y - 1) {
                e((x + 1, y), (x, y));
            }
            if !at(x, y + 1) {
                e((x, y + 1), (x + 1, y + 1));
            }
            if !at(x - 1, y) {
                e((x, y), (x, y + 1));
            }
            if !at(x + 1, y) {
                e((x + 1, y + 1), (x + 1, y));
            }
        }
    }
    let mut loops = Vec::new();
    for s in starts {
        let Some(v) = next.get_mut(&s) else { continue };
        let Some(mut cur) = v.pop() else { continue };
        let mut pts = vec![s];
        while cur != s {
            pts.push(cur);
            let Some(n) = next.get_mut(&cur).and_then(|v| v.pop()) else { break };
            cur = n;
        }
        let n = pts.len();
        let simple: Vec<(i32, i32)> = (0..n)
            .filter(|&i| {
                let (a, b, c) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
                (b.0 - a.0) * (c.1 - b.1) != (b.1 - a.1) * (c.0 - b.0)
            })
            .map(|i| pts[i])
            .collect();
        if simple.len() >= 3 {
            loops.push(simple);
        }
    }
    loops
}

fn hex(c: u32) -> String {
    format!("#{:06x}", c & 0xffffff)
}

/// The SVG painter (vtable 0x140ffe2e0) for one path.
pub fn svg_path(p: &VPath) -> String {
    if let Style::Image { pic, m } = &p.kind {
        // addImage FUN_140595570; a picture that will not encode is left out.
        let Ok(png) = pic.encode_png() else {
            log::warn!("Failed to write image for SVG export:");
            return String::new();
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        let n: Vec<String> = m.iter().map(|x| g6(*x)).collect();
        return format!(
            "<image width=\"1\" height=\"1\" x=\"-0.5\" y=\"-0.5\" preserveAspectRatio=\"none\" transform=\"matrix({})\" xlink:href=\"data:image/png;base64,{b64}\"/>\n",
            n.join(",")
        );
    }
    let mut s = String::from("<g><path");
    if p.darken {
        s += " style=\"mix-blend-mode: darken\"";
    }
    let a = p.color >> 24;
    let opacity = if a < 255 { format!(" opacity=\"{}\"", g6(a as f64 / 255.0)) } else { String::new() };
    match &p.kind {
        Style::Fill { even_odd } => {
            s += &format!(" fill=\"{}\"", hex(p.color));
            if *even_odd {
                s += " fill-rule=\"evenodd\"";
            }
        }
        Style::Image { .. } => unreachable!(),
        Style::Stroke { width, cap, join } => {
            let cap = ["butt", "square", "round"][*cap as usize];
            let join = ["bevel", "miter", "round"][*join as usize];
            s += &format!(" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"{cap}\" stroke-linejoin=\"{join}\"", hex(p.color), g6(*width));
        }
    }
    s += &opacity;
    s += " d=\"";
    for run in &p.runs {
        for (i, (x, y)) in run.iter().enumerate() {
            s += if i == 0 { "M" } else { "L" };
            s += &format!("{} {} ", g6(*x), g6(*y));
        }
    }
    s += "\"/></g>";
    s
}

/// One page as the SVG exporter writes it (section 3).
pub fn svg_page(page: &Page, landscape: bool, name: &str) -> Result<String> {
    let (x, y, w, h) = page_rect(page, landscape);
    let mut s = format!(
        "<svg width=\"{w}\" height=\"{h}\" viewBox=\"{x} {y} {w} {h}\" xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"><title>{}</title>\\n",
        html_escape(name)
    );
    let bg = page.scene.as_ref().is_none_or(|s| s.background_visible);
    if bg {
        // lambda_3: the background without items (the PDF page, the template and the typed
        // text), antialias off (the template renderer sets its own, FUN_140a0cc70).
        let mut c = Canvas::new(w.max(1) as usize, h.max(1) as usize, 0xffffffff);
        let xf = Xform { m11: 1.0, m22: 1.0, dx: -x as f64, dy: -y as f64 };
        if let Some(p) = &page.pdf {
            p.render_tile(&mut c, xf)?;
        }
        if let Some(t) = &page.template {
            t.draw(&mut c, xf, page.scene.as_ref().map_or(crate::scene::DEFAULT_PAPER, |s| s.paper()));
        }
        if let Some(t) = page.scene.as_ref().and_then(|s| s.text.as_ref()) {
            t.draw(&mut c, xf);
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes(&c)?);
        s += &format!("<image x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" xlink:href=\"data:image/png;base64,{b64}\"/>\n");
    }
    if let Some(sc) = &page.scene {
        for p in vectorize(sc) {
            s += &svg_path(&p);
        }
    }
    s += "\n</svg>";
    Ok(s)
}

/// Worker +0x39c: the Document's orientation, 1 (landscape) from .content "landscape".
pub fn is_landscape(dir: &Path, id: &str) -> bool {
    std::fs::read(dir.join(format!("{id}.content")))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|v| v["orientation"] == "landscape")
}

/// The exported page list (section 0): the selection, numbered by source page, or every page.
fn page_list(doc: &Doc, pages: Option<&[usize]>) -> Vec<usize> {
    match pages {
        Some(p) => p.to_vec(),
        None => (0..doc.pages.len()).collect(),
    }
}

/// FPDF_FILEWRITE with the bytes it collects (the app writes to its opened output file).
#[repr(C)]
struct Sink {
    fw: pdfium_render::prelude::FPDF_FILEWRITE,
    out: Vec<u8>,
}

unsafe extern "C" fn write_block(this: *mut pdfium_render::prelude::FPDF_FILEWRITE, data: *const std::ffi::c_void, size: std::ffi::c_ulong) -> std::ffi::c_int {
    // SAFETY: `this` is the first field of a live Sink (repr C); pdfium passes `size` bytes.
    unsafe {
        let sink = &mut *(this as *mut Sink);
        sink.out.extend_from_slice(std::slice::from_raw_parts(data as *const u8, size as usize));
    }
    1
}

/// The PDF render matrix (FUN_14059dcf0 / FUN_14059e160): scene to page points. `dx` in scene
/// units, the box (left, bottom, right, top) the crop box else the media box, `rot` /Rotate.
#[derive(Clone, Copy)]
struct PdfXf {
    dx: f64,
    rot: i32,
    bx: (f64, f64, f64, f64),
}

impl PdfXf {
    const K: f64 = 72.0 / 227.0;
    fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let (px, py) = ((x + self.dx) * Self::K, y * Self::K);
        let (l, b, r, t) = self.bx;
        let (u, v) = match self.rot {
            1 => (l + py, b + px),
            2 => (r - px, b + py),
            3 => (r - py, t - px),
            _ => (l + px, t - py),
        };
        // FUN_1405a0960: coordinates under 0.01 become 0.
        let z = |c: f64| if c.abs() < 0.01 { 0.0 } else { c };
        (z(u), z(v))
    }
}

/// doExportDocument for PDF (section 1): the whole file's bytes. `keep_password` is the
/// dialog's "Keep password protection" (FPDF_SaveAsCopy flags 2, else 3). The settings key
/// `Experimental/AnnotatePdfs` (off unless set by hand) turns highlights into highlight
/// annotations and, on PDF pages, wraps each path in a stamp annotation (1.3).
/// APPROX: the PDF-based target drops every page and re-imports the kept ones in order where
/// the app deletes only unwanted pages and re-imports out-of-order ones (same pages, same
/// Info dictionary; the page objects are copies).
/// `progress` gets exportProgress(i / n) before each page and returns false once the export is
/// cancelled ("export was interrupted").
pub fn pdf_document(doc: &Doc, landscape: bool, pages: Option<&[usize]>, keep_password: bool, progress: &mut dyn FnMut(f64) -> bool) -> Result<Vec<u8>> {
    let list = page_list(doc, pages);
    anyhow::ensure!(!list.is_empty(), "no pages specified..");
    let b = crate::pdf::pdfium()?.bindings();
    let pw = doc.password.as_deref();
    // Exporter +0x2a1, from Experimental/AnnotatePdfs (PlatformApp FUN_1400a14f0).
    let annotate = crate::store::load_settings().annotate_pdfs.unwrap_or(false);
    // SAFETY: every document and page handle is closed on all paths below; the source bytes
    // outlive both documents loaded from them.
    unsafe {
        let src_bytes = doc.pdf.clone();
        // Source types "pdf" and "epub" (+0x330, FUN_1405a0ed0) export from `<id>.pdf`.
        let (orig, target) = match (&src_bytes, doc.is_pdf || doc.is_epub) {
            (Some(bytes), true) => {
                // Every load sets pdfium's process-wide last error, so it takes the load lock
                // even though this one does not read it (pdf.rs load_lock).
                let (o, t) = {
                    let _guard = crate::pdf::load_lock();
                    (b.FPDF_LoadMemDocument(bytes, pw), b.FPDF_LoadMemDocument(bytes, pw))
                };
                if o.is_null() || t.is_null() {
                    if !o.is_null() {
                        b.FPDF_CloseDocument(o);
                    }
                    if !t.is_null() {
                        b.FPDF_CloseDocument(t);
                    }
                    anyhow::bail!("Loading the original document failed!");
                }
                for i in (0..b.FPDF_GetPageCount(t)).rev() {
                    b.FPDFPage_Delete(t, i);
                }
                (Some(o), t)
            }
            (None, true) => anyhow::bail!("Failed to find {}.pdf", doc.id),
            _ => (None, b.FPDF_CreateNewDocument()),
        };
        let mut fonts = std::collections::HashMap::new();
        let res = (|| -> Result<()> {
            for (k, &i) in list.iter().enumerate() {
                anyhow::ensure!(progress(k as f64 / list.len() as f64), "export was interrupted");
                anyhow::ensure!(i < doc.pages.len(), "invalid page while exporting.. {i}/{}", doc.pages.len());
                let (page, err) = doc.page(i);
                if let Some(e) = err {
                    log::warn!("export of {} page {i}: {e}", doc.id);
                }
                let src = doc.source_index(i).filter(|_| orig.is_some());
                let bg = page.scene.as_ref().is_none_or(|s| s.background_visible);
                let k = k as i32;
                log::debug!("exporting page={i} ({k}), pageInPdf={src:?}, {}", if src.is_some() { "pdf-page" } else { "note-page" });
                // Section 6 without the PDF union: the note page's rect R.
                let rect = {
                    let r = rect_of(page.scene.as_ref(), None, landscape);
                    (r.0 as f64, r.1 as f64, r.2 as f64, r.3 as f64)
                };
                match (src, orig) {
                    (Some(s), Some(o)) => {
                        anyhow::ensure!(b.FPDF_ImportPages(target, o, &(s + 1).to_string(), k) != 0, "importing source page {s}");
                        if !bg {
                            // " -> background not visible in page {}, replace with blank page"
                            let pg = b.FPDF_LoadPage(target, k);
                            #[allow(deprecated)]
                            let (w, h) = (b.FPDF_GetPageWidth(pg), b.FPDF_GetPageHeight(pg));
                            b.FPDF_ClosePage(pg);
                            b.FPDFPage_Delete(target, k);
                            let np = b.FPDFPage_New(target, k, w, h);
                            b.FPDF_ClosePage(np);
                        }
                    }
                    _ => {
                        // createNotePageInTarget: R / 227 inches (template and typed text not drawn).
                        let np = b.FPDFPage_New(target, k, rect.2 * PdfXf::K, rect.3 * PdfXf::K);
                        anyhow::ensure!(!np.is_null(), "Failed to create notepage in PDF, page={i}");
                        b.FPDF_ClosePage(np);
                    }
                }
                let pg = b.FPDF_LoadPage(target, k);
                anyhow::ensure!(!pg.is_null(), "page {k} failed to load");
                let mut bx = (0f32, 0f32, 0f32, 0f32);
                let has = b.FPDFPage_GetCropBox(pg, &mut bx.0, &mut bx.1, &mut bx.2, &mut bx.3) != 0
                    || b.FPDFPage_GetMediaBox(pg, &mut bx.0, &mut bx.1, &mut bx.2, &mut bx.3) != 0;
                let mut bxf = (bx.0 as f64, bx.1 as f64, bx.2 as f64, bx.3 as f64);
                if !has {
                    #[allow(deprecated)]
                    let (w, h) = (b.FPDF_GetPageWidth(pg), b.FPDF_GetPageHeight(pg));
                    bxf = (0.0, 0.0, w as f64, h as f64);
                    b.FPDFPage_SetMediaBox(pg, 0.0, 0.0, w as f32, h as f32);
                    b.FPDFPage_SetCropBox(pg, 0.0, 0.0, w as f32, h as f32);
                }
                let dx = match &page.pdf {
                    Some(p) if src.is_some() => p.scene_size().0 / 2.0,
                    _ => -rect.0,
                };
                let xf = PdfXf { dx, rot: if src.is_some() { b.FPDFPage_GetRotation(pg) } else { 0 }, bx: bxf };
                // createNotePageInTarget: the template as vectors over R, before the ink.
                if src.is_none() && bg && let Some(t) = &page.template {
                    let paper = page.scene.as_ref().map_or(crate::scene::DEFAULT_PAPER, |s| s.paper());
                    add_template(b, target, pg, &t.prims(rect, paper), &xf, &mut fonts);
                }
                // Root text visible: FUN_14093bb80(text, painter, 0), drawn by QPainter into the
                // note page, so real text. Not on PDF pages (section 1.2).
                if src.is_none()
                    && let Some(t) = page.scene.as_ref().and_then(|s| s.text.as_ref())
                {
                    // The inline pictures go through QPdfWriter's drawPixmap as image objects
                    // (images.md 3), before the glyphs as the layout draws them.
                    for (pic, r) in &t.images {
                        add_image(b, target, pg, pic, &crate::images::rect_geometry(*r), &xf);
                    }
                    add_template(b, target, pg, &t.prims, &xf, &mut fonts);
                }
                if let Some(sc) = &page.scene {
                    // Grow the page boxes by 5 mm around ink that overflows (PDF pages only).
                    if src.is_some()
                        && let Some((l, t, r, bt)) = content_bounds(sc)
                    {
                        let pts = [xf.map(l, t), xf.map(r, t), xf.map(l, bt), xf.map(r, bt)];
                        let (mut nl, mut nb, mut nr, mut nt) = bxf;
                        let m = 14.1732;
                        let minx = pts.iter().map(|p| p.0).fold(f64::MAX, f64::min);
                        let maxx = pts.iter().map(|p| p.0).fold(f64::MIN, f64::max);
                        let miny = pts.iter().map(|p| p.1).fold(f64::MAX, f64::min);
                        let maxy = pts.iter().map(|p| p.1).fold(f64::MIN, f64::max);
                        if minx < nl { nl = minx - m }
                        if maxx > nr { nr = maxx + m }
                        if miny < nb { nb = miny - m }
                        if maxy > nt { nt = maxy + m }
                        if (nl, nb, nr, nt) != bxf {
                            log::debug!(" -> expanding page: horizontal={}->{}, vertical={}->{}", bxf.2 - bxf.0, nr - nl, bxf.3 - bxf.1, nt - nb);
                            b.FPDFPage_SetMediaBox(pg, nl as f32, nb as f32, nr as f32, nt as f32);
                            b.FPDFPage_SetCropBox(pg, nl as f32, nb as f32, nr as f32, nt as f32);
                        }
                    }
                    // +0x2a2: AnnotatePdfs on a PDF page (pageType 0).
                    let stamp = annotate && src.is_some();
                    for vp in vectorize(sc) {
                        match &vp.kind {
                            Style::Image { pic, m } => add_image(b, target, pg, pic, m, &xf),
                            _ if annotate && vp.highlight => add_highlight(b, pg, &vp, &xf),
                            _ => add_path(b, pg, &vp, &xf, stamp),
                        }
                    }
                }
                b.FPDFPage_GenerateContent(pg);
                b.FPDF_ClosePage(pg);
            }
            Ok(())
        })();
        let out = res.and_then(|()| {
            let mut sink = Sink { fw: pdfium_render::prelude::FPDF_FILEWRITE { version: 1, WriteBlock: Some(write_block) }, out: Vec::new() };
            let flags = if keep_password { 2 } else { 3 };
            anyhow::ensure!(b.FPDF_SaveAsCopy(target, &mut sink.fw, flags) != 0, "saving the PDF failed");
            Ok(sink.out)
        });
        for f in fonts.into_values().flatten() {
            b.FPDFFont_Close(f);
        }
        b.FPDF_CloseDocument(target);
        if let Some(o) = orig {
            b.FPDF_CloseDocument(o);
        }
        out
    }
}

/// The PDF painter (vtable 0x140ffde98): one path object per vectorizer path.
/// A template drawn by QPainter into the note page's QPdfWriter (resolution 227, so one scene
/// unit is K points). APPROX: Qt writes opaque non-cosmetic pens as PDF strokes but outlines
/// cosmetic and translucent ones into fills; every stroke here is a PDF stroke of the same
/// width and dash. Texts are TrueType text objects in the app's font, as QPdfWriter embeds it.
unsafe fn add_template(
    b: &dyn pdfium_render::prelude::PdfiumLibraryBindings,
    doc: pdfium_render::prelude::FPDF_DOCUMENT,
    pg: pdfium_render::prelude::FPDF_PAGE,
    prims: &[crate::template::Prim],
    xf: &PdfXf,
    fonts: &mut std::collections::HashMap<&'static str, Option<pdfium_render::prelude::FPDF_FONT>>,
) {
    use crate::template::{Prim, Seg};
    let k = PdfXf::K;
    let rgba = |c: u32| ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff, c >> 24);
    // SAFETY: pg is a loaded page of doc; every object made here is handed to it.
    unsafe {
        let trace = |obj, segs: &[Seg]| {
            for s in segs {
                match *s {
                    Seg::M(x, y) => {
                        let (u, v) = xf.map(x, y);
                        b.FPDFPath_MoveTo(obj, u as f32, v as f32);
                    }
                    Seg::L(x, y) => {
                        let (u, v) = xf.map(x, y);
                        b.FPDFPath_LineTo(obj, u as f32, v as f32);
                    }
                    Seg::C(x1, y1, x2, y2, x3, y3) => {
                        let (p, q, r) = (xf.map(x1, y1), xf.map(x2, y2), xf.map(x3, y3));
                        b.FPDFPath_BezierTo(obj, p.0 as f32, p.1 as f32, q.0 as f32, q.1 as f32, r.0 as f32, r.1 as f32);
                    }
                    Seg::Z => {
                        b.FPDFPath_Close(obj);
                    }
                }
            }
        };
        for p in prims {
            match p {
                Prim::Stroke { segs, color, width, dash, .. } => {
                    let obj = b.FPDFPageObj_CreateNewPath(0.0, 0.0);
                    if obj.is_null() {
                        continue;
                    }
                    let (r, g, bl, a) = rgba(*color);
                    b.FPDFPageObj_SetStrokeColor(obj, r, g, bl, a);
                    b.FPDFPath_SetDrawMode(obj, 0, 1);
                    // QPdf::Stroker: a zero width becomes 0.1 and its dashes grow tenfold.
                    let w = if *width < 0.0001 { 0.1 } else { *width };
                    b.FPDFPageObj_SetStrokeWidth(obj, (w * k) as f32);
                    b.FPDFPageObj_SetLineCap(obj, 2);
                    b.FPDFPageObj_SetLineJoin(obj, 2);
                    if *dash {
                        let d = [(13.0 * k) as f32, (17.0 * k) as f32];
                        b.FPDFPageObj_SetDashArray(obj, d.as_ptr(), 2, 0.0);
                    }
                    trace(obj, segs);
                    b.FPDFPage_InsertObject(pg, obj);
                }
                Prim::Fill { segs, color, .. } => {
                    let obj = b.FPDFPageObj_CreateNewPath(0.0, 0.0);
                    if obj.is_null() {
                        continue;
                    }
                    let (r, g, bl, a) = rgba(*color);
                    b.FPDFPageObj_SetFillColor(obj, r, g, bl, a);
                    b.FPDFPath_SetDrawMode(obj, 1, 0);
                    trace(obj, segs);
                    b.FPDFPage_InsertObject(pg, obj);
                }
                Prim::Text { text, size, color, x, y, rot, file } => {
                    let file = *file;
                    let font = *fonts.entry(file).or_insert_with(|| {
                        let bytes = std::fs::read(crate::text::resources_dir()?.join(file)).ok()?;
                        // FPDF_FONT_TRUETYPE, CID font (the text is any Unicode).
                        let f = b.FPDFText_LoadFont(doc, bytes.as_ptr(), bytes.len() as u32, 2, 1);
                        (!f.is_null()).then_some(f)
                    });
                    let Some(font) = font else { continue };
                    let obj = b.FPDFPageObj_CreateTextObj(doc, font, (*size * k) as f32);
                    if obj.is_null() {
                        continue;
                    }
                    b.FPDFText_SetText_str(obj, text);
                    let (r, g, bl, a) = rgba(*color);
                    b.FPDFPageObj_SetFillColor(obj, r, g, bl, a);
                    // Clockwise in the scene (y down) is clockwise on the page (y up).
                    let (sn, cs) = rot.to_radians().sin_cos();
                    let (u, v) = xf.map(*x, *y);
                    b.FPDFPageObj_Transform(obj, cs, -sn, sn, cs, u, v);
                    b.FPDFPage_InsertObject(pg, obj);
                }
                Prim::Image { img, m } => {
                    // A PNG template: the unit square of add_image onto the picture's pixels.
                    let (w, h) = (f64::from(img.width()), f64::from(img.height()));
                    let g = [m[0] * w, m[1] * w, m[2] * h, m[3] * h, 0.5 * (m[0] * w + m[2] * h) + m[4], 0.5 * (m[1] * w + m[3] * h) + m[5]];
                    add_image(b, doc, pg, img, &g, xf);
                }
                Prim::Svg { svg, m, target } => {
                    // QSvgRenderer::render into the QPdfWriter painter: paths as PDF paths.
                    let t = tiny_skia::Transform::from_row(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32);
                    match svg.shapes(t, *target) {
                        Some(shapes) => add_svg_shapes(b, pg, &shapes, xf),
                        None => {
                            // APPROX: what QPdfWriter would write as shadings, images, or its own
                            // rasterized layers (gradients, images, opacity, masks, filters) goes
                            // in as one picture at one pixel per scene unit.
                            let (pw, ph) = (target.2.ceil().max(1.0) as u32, target.3.ceil().max(1.0) as u32);
                            let Some(mut pic) = tiny_skia::Pixmap::new(pw, ph) else { continue };
                            svg.render(&mut pic.as_mut(), tiny_skia::Transform::from_translate(-target.0 as f32, -target.1 as f32), Some(*target));
                            // The picture's pixels onto the target rect, then the painter.
                            let (kx, ky) = (target.2 / f64::from(pw), target.3 / f64::from(ph));
                            let mi = [m[0] * kx, m[1] * kx, m[2] * ky, m[3] * ky, m[0] * target.0 + m[2] * target.1 + m[4], m[1] * target.0 + m[3] * target.1 + m[5]];
                            let (w, h) = (f64::from(pw), f64::from(ph));
                            let g = [mi[0] * w, mi[1] * w, mi[2] * h, mi[3] * h, 0.5 * (mi[0] * w + mi[2] * h) + mi[4], 0.5 * (mi[1] * w + mi[3] * h) + mi[5]];
                            add_image(b, doc, pg, &pic, &g, xf);
                        }
                    }
                }
            }
        }
    }
}

/// An SVG template's plain shapes (crate::qsvg::Svg::shapes, scene coordinates) as PDF path
/// objects: fills with their rule, strokes with their width, caps, joins and dashes in points.
unsafe fn add_svg_shapes(b: &dyn pdfium_render::prelude::PdfiumLibraryBindings, pg: pdfium_render::prelude::FPDF_PAGE, shapes: &[crate::qsvg::Shape], xf: &PdfXf) {
    use crate::qsvg::Shape;
    let k = PdfXf::K;
    // SAFETY: pg is a loaded page; every object made here is handed to it.
    unsafe {
        let trace = |obj, path: &tiny_skia::Path| {
            let mut last = (0.0f32, 0.0f32);
            for seg in path.segments() {
                match seg {
                    tiny_skia::PathSegment::MoveTo(p) => {
                        let (u, v) = xf.map(f64::from(p.x), f64::from(p.y));
                        b.FPDFPath_MoveTo(obj, u as f32, v as f32);
                        last = (p.x, p.y);
                    }
                    tiny_skia::PathSegment::LineTo(p) => {
                        let (u, v) = xf.map(f64::from(p.x), f64::from(p.y));
                        b.FPDFPath_LineTo(obj, u as f32, v as f32);
                        last = (p.x, p.y);
                    }
                    tiny_skia::PathSegment::QuadTo(c, p) => {
                        // The quadratic as the cubic with the same curve.
                        let c1 = (last.0 + 2.0 / 3.0 * (c.x - last.0), last.1 + 2.0 / 3.0 * (c.y - last.1));
                        let c2 = (p.x + 2.0 / 3.0 * (c.x - p.x), p.y + 2.0 / 3.0 * (c.y - p.y));
                        let (a, bb, e) = (xf.map(f64::from(c1.0), f64::from(c1.1)), xf.map(f64::from(c2.0), f64::from(c2.1)), xf.map(f64::from(p.x), f64::from(p.y)));
                        b.FPDFPath_BezierTo(obj, a.0 as f32, a.1 as f32, bb.0 as f32, bb.1 as f32, e.0 as f32, e.1 as f32);
                        last = (p.x, p.y);
                    }
                    tiny_skia::PathSegment::CubicTo(c1, c2, p) => {
                        let (a, bb, e) = (xf.map(f64::from(c1.x), f64::from(c1.y)), xf.map(f64::from(c2.x), f64::from(c2.y)), xf.map(f64::from(p.x), f64::from(p.y)));
                        b.FPDFPath_BezierTo(obj, a.0 as f32, a.1 as f32, bb.0 as f32, bb.1 as f32, e.0 as f32, e.1 as f32);
                        last = (p.x, p.y);
                    }
                    tiny_skia::PathSegment::Close => {
                        b.FPDFPath_Close(obj);
                    }
                }
            }
        };
        for sh in shapes {
            let obj = b.FPDFPageObj_CreateNewPath(0.0, 0.0);
            if obj.is_null() {
                continue;
            }
            match sh {
                Shape::Fill { path, rgba, even_odd } => {
                    b.FPDFPageObj_SetFillColor(obj, u32::from(rgba[0]), u32::from(rgba[1]), u32::from(rgba[2]), u32::from(rgba[3]));
                    // FPDF_FILLMODE_ALTERNATE 1, FPDF_FILLMODE_WINDING 2.
                    b.FPDFPath_SetDrawMode(obj, if *even_odd { 1 } else { 2 }, 0);
                    trace(obj, path);
                }
                Shape::Stroke { path, rgba, stroke } => {
                    b.FPDFPageObj_SetStrokeColor(obj, u32::from(rgba[0]), u32::from(rgba[1]), u32::from(rgba[2]), u32::from(rgba[3]));
                    b.FPDFPath_SetDrawMode(obj, 0, 1);
                    b.FPDFPageObj_SetStrokeWidth(obj, (f64::from(stroke.width) * k) as f32);
                    let cap = match stroke.line_cap {
                        tiny_skia::LineCap::Butt => 0,
                        tiny_skia::LineCap::Round => 1,
                        tiny_skia::LineCap::Square => 2,
                    };
                    let join = match stroke.line_join {
                        tiny_skia::LineJoin::Round => 1,
                        tiny_skia::LineJoin::Bevel => 2,
                        _ => 0,
                    };
                    b.FPDFPageObj_SetLineCap(obj, cap);
                    b.FPDFPageObj_SetLineJoin(obj, join);
                    trace(obj, path);
                }
            }
            b.FPDFPage_InsertObject(pg, obj);
        }
    }
}

/// FUN_14059e640: a new annotation of `subtype` whose rect is the page's media box.
unsafe fn media_box_annot(b: &dyn pdfium_render::prelude::PdfiumLibraryBindings, pg: pdfium_render::prelude::FPDF_PAGE, subtype: i32) -> pdfium_render::prelude::FPDF_ANNOTATION {
    // SAFETY: pg is a loaded page.
    unsafe {
        let annot = b.FPDFPage_CreateAnnot(pg, subtype);
        if !annot.is_null() {
            let (mut l, mut bt, mut r, mut t) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            b.FPDFPage_GetMediaBox(pg, &mut l, &mut bt, &mut r, &mut t);
            let rect = pdfium_render::prelude::FS_RECTF { left: l, top: t, right: r, bottom: bt };
            b.FPDFAnnot_SetRect(annot, &rect);
        }
        annot
    }
}

/// The highlight slots with AnnotatePdfs on (FUN_14059d930, FUN_14059c930, FUN_14059f690): one
/// highlight annotation (subtype 9) per colour, coloured with the style's colour, and each
/// merged rectangle's corners appended as quad points (top-left, top-right, bottom-left,
/// bottom-right through the page transform). On any page type. The SetColor arguments were
/// read in the decompile only.
unsafe fn add_highlight(b: &dyn pdfium_render::prelude::PdfiumLibraryBindings, pg: pdfium_render::prelude::FPDF_PAGE, p: &VPath, xf: &PdfXf) {
    // SAFETY: pg is a loaded page; the annotation is closed before returning.
    unsafe {
        let annot = media_box_annot(b, pg, 9);
        if annot.is_null() {
            return;
        }
        let (r, g, bl, a) = ((p.color >> 16) & 0xff, (p.color >> 8) & 0xff, p.color & 0xff, p.color >> 24);
        b.FPDFAnnot_SetColor(annot, 0, r, g, bl, a);
        for run in &p.runs {
            // Runs are (l, t), (r, t), (r, b), (l, b).
            let [(l, t), (rr, _), (_, bt), ..] = run[..] else { continue };
            let (tl, tr, bl2, br) = (xf.map(l, t), xf.map(rr, t), xf.map(l, bt), xf.map(rr, bt));
            let q = pdfium_render::prelude::FS_QUADPOINTSF {
                x1: tl.0 as f32,
                y1: tl.1 as f32,
                x2: tr.0 as f32,
                y2: tr.1 as f32,
                x3: bl2.0 as f32,
                y3: bl2.1 as f32,
                x4: br.0 as f32,
                y4: br.1 as f32,
            };
            b.FPDFAnnot_AppendAttachmentPoints(annot, &q);
        }
        b.FPDFPage_CloseAnnot(annot);
    }
}

/// beginPath FUN_14059d9f0 .. endPath FUN_14059f6d0. With `stamp` (+0x2a2) the path goes into a
/// new stamp annotation (subtype 13) over the media box instead of the page content.
unsafe fn add_path(b: &dyn pdfium_render::prelude::PdfiumLibraryBindings, pg: pdfium_render::prelude::FPDF_PAGE, p: &VPath, xf: &PdfXf, stamp: bool) {
    // SAFETY: pg is a loaded page; the object is handed to it by InsertObject or to the
    // annotation by AppendObject, and the annotation is closed.
    unsafe {
        let annot = if stamp { media_box_annot(b, pg, 13) } else { std::ptr::null_mut() };
        let obj = b.FPDFPageObj_CreateNewPath(0.0, 0.0);
        if obj.is_null() {
            if !annot.is_null() {
                b.FPDFPage_CloseAnnot(annot);
            }
            return;
        }
        if p.darken {
            b.FPDFPageObj_SetBlendMode(obj, "Darken");
        }
        let (r, g, bl, a) = ((p.color >> 16) & 0xff, (p.color >> 8) & 0xff, p.color & 0xff, p.color >> 24);
        match &p.kind {
            Style::Stroke { width, cap, join } => {
                b.FPDFPageObj_SetStrokeColor(obj, r, g, bl, a);
                b.FPDFPath_SetDrawMode(obj, 0, 1);
                b.FPDFPageObj_SetStrokeWidth(obj, (*width * PdfXf::K) as f32);
                // Qt Flat -> 0 butt, Square -> 2 projecting, Round -> 1; Bevel -> 2, Miter 0, Round 1.
                b.FPDFPageObj_SetLineCap(obj, [0, 2, 1][*cap as usize]);
                b.FPDFPageObj_SetLineJoin(obj, [2, 0, 1][*join as usize]);
            }
            Style::Fill { even_odd } => {
                b.FPDFPageObj_SetFillColor(obj, r, g, bl, a);
                b.FPDFPath_SetDrawMode(obj, if *even_odd { 1 } else { 2 }, 0);
            }
            Style::Image { .. } => {}
        }
        for run in &p.runs {
            for (i, &(x, y)) in run.iter().enumerate() {
                let (u, v) = xf.map(x, y);
                if i == 0 {
                    b.FPDFPath_MoveTo(obj, u as f32, v as f32);
                } else {
                    b.FPDFPath_LineTo(obj, u as f32, v as f32);
                }
            }
        }
        if annot.is_null() {
            b.FPDFPage_InsertObject(pg, obj);
        } else {
            b.FPDFAnnot_AppendObject(annot, obj);
            b.FPDFPage_CloseAnnot(annot);
        }
    }
}

/// addImage FUN_14059c390: the picture as a BGRA bitmap (the app's non-RGB32 branch; an
/// opaque JPEG would be BGRx there, the same pixels) in an image object whose matrix maps the
/// unit square onto the item's rect through the page transform.
unsafe fn add_image(
    b: &dyn pdfium_render::prelude::PdfiumLibraryBindings,
    doc: pdfium_render::prelude::FPDF_DOCUMENT,
    pg: pdfium_render::prelude::FPDF_PAGE,
    pic: &tiny_skia::Pixmap,
    m: &crate::images::Geometry,
    xf: &PdfXf,
) {
    // Straight (not premultiplied) BGRA, as QImage Format_ARGB32 lays it out.
    let mut buf: Vec<u8> = pic
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.blue(), c.green(), c.red(), c.alpha()]
        })
        .collect();
    let (w, h) = (pic.width() as i32, pic.height() as i32);
    // Item point for image space (s, t), t = 1 at the picture's top row, then scene, then page.
    let at = |s: f64, t: f64| {
        let (x, y) = (-0.5 + s, -0.5 + (1.0 - t));
        xf.map(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    };
    let (o, sx, ty) = (at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0));
    let mat = pdfium_render::prelude::FS_MATRIX {
        a: (sx.0 - o.0) as f32,
        b: (sx.1 - o.1) as f32,
        c: (ty.0 - o.0) as f32,
        d: (ty.1 - o.1) as f32,
        e: o.0 as f32,
        f: o.1 as f32,
    };
    // SAFETY: buf outlives the bitmap, which SetBitmap copies before it is destroyed; the
    // object is handed to the page by InsertObject or destroyed.
    unsafe {
        let obj = b.FPDFPageObj_NewImageObj(doc);
        if obj.is_null() {
            log::warn!("Failed to create PDF image object");
            return;
        }
        let bm = b.FPDFBitmap_CreateEx(w, h, 4, buf.as_mut_ptr() as *mut std::ffi::c_void, w * 4);
        if bm.is_null() {
            log::warn!("Failed to create PDF bitmap");
            b.FPDFPageObj_Destroy(obj);
            return;
        }
        let mut pages = [pg];
        b.FPDFImageObj_SetBitmap(pages.as_mut_ptr(), 1, obj, bm);
        b.FPDFBitmap_Destroy(bm);
        b.FPDFPageObj_SetMatrix(obj, &mat);
        b.FPDFPage_InsertObject(pg, obj);
    }
}

/// doExportDocument for PNG or SVG into `folder`: the selected pages (file numbers keep the
/// source page, settings +0x6c) or every page. Returns the paths written; a page that fails is
/// left out ("failed to write image to file"). `cancel` is checked before each page.
pub fn export_pages(doc: &Doc, name: &str, landscape: bool, format: Format, pages: Option<&[usize]>, folder: &Path, progress: &mut dyn FnMut(f64) -> bool) -> Result<Vec<PathBuf>> {
    anyhow::ensure!(format != Format::Pdf, "PDF export is not built yet");
    let list: Vec<(usize, usize)> = match pages {
        Some(p) => p.iter().map(|&i| (i, i + 1)).collect(),
        None => (0..doc.pages.len()).map(|i| (i, i + 1)).collect(),
    };
    anyhow::ensure!(!list.is_empty(), "no pages specified..");
    let mut out = Vec::new();
    for (k, &(i, n)) in list.iter().enumerate() {
        if !progress(k as f64 / list.len() as f64) {
            log::info!("export was interrupted");
            return Ok(Vec::new());
        }
        anyhow::ensure!(i < doc.pages.len(), "invalid page while exporting.. {i}/{}", doc.pages.len());
        let (page, err) = doc.page(i);
        if let Some(e) = err {
            log::warn!("export of {} page {i}: {e}", doc.id);
        }
        let path = page_path(folder, name, n, format.ext());
        let res = match format {
            Format::Png => png_page(&page, landscape).and_then(|c| png_bytes(&c)).and_then(|b| std::fs::write(&path, b).context("write")),
            Format::Svg => svg_page(&page, landscape, name).and_then(|s| std::fs::write(&path, s).context("write")),
            Format::Pdf => unreachable!(),
        };
        match res {
            Ok(()) => out.push(path),
            Err(e) => log::warn!("failed to write image to file {}: {e:#}", path.display()),
        }
    }
    progress(1.0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_as_qt_g6() {
        for (v, s) in [(0.0, "0"), (1.0, "1"), (-702.0, "-702"), (0.5, "0.5"), (123.456789, "123.457"), (1872.0, "1872"), (1e6, "1e+06"), (0.0001, "0.0001"), (0.00001234, "1.234e-05"), (2.25, "2.25"), (1404.12345, "1404.12")] {
            assert_eq!(g6(v), s, "{v}");
        }
    }

    #[test]
    fn page_rect_follows_section_6() {
        let blank = Page { scene: None, pdf: None, epub: None, template: None };
        assert_eq!(page_rect(&blank, false), (-702, 0, 1404, 1872));
        assert_eq!(page_rect(&blank, true), (-936, 0, 1872, 1404));
        assert_eq!(page_path(Path::new("/x"), "Notes v1.2", 3, "png"), Path::new("/x/Notes v1_2 - page 3.png"));
        // Only the name is cut, and the file name comes to 255: " - page 3" (9) + ".png" (4).
        let long = "n".repeat(300);
        let p = page_path(Path::new("/x"), &long, 3, "png");
        let f = p.file_name().unwrap().to_str().unwrap();
        assert_eq!(f.len(), 255);
        assert!(f.ends_with(" - page 3.png"));
        let fits = "n".repeat(242);
        assert_eq!(page_path(Path::new("/x"), &fits, 3, "png").file_name().unwrap().len(), 255);
        // A PDF-backed page is its PDF page (100 x 200 pt) united with the content, not the
        // paper: 315.27 x 630.55 scene units, centred on x = 0.
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let pdf = crate::pdf::OpenPage::open(std::sync::Arc::new(crate::pdf::tests::square_pdf()), 0, None).unwrap();
        let page = Page { scene: None, pdf: Some(pdf), epub: None, template: None };
        assert_eq!(page_rect(&page, false), (-158, 0, 316, 631));
    }

    /// Page sizes and object counts of a PDF, through pdfium.
    fn inspect(bytes: &[u8]) -> Vec<(f32, f32, i32)> {
        let b = crate::pdf::pdfium().unwrap().bindings();
        unsafe {
            let d = { let _g = crate::pdf::load_lock(); b.FPDF_LoadMemDocument(bytes, None) };
            assert!(!d.is_null());
            let v = (0..b.FPDF_GetPageCount(d))
                .map(|i| {
                    let p = b.FPDF_LoadPage(d, i);
                    #[allow(deprecated)]
                    let r = (b.FPDF_GetPageWidth(p) as f32, b.FPDF_GetPageHeight(p) as f32, b.FPDFPage_CountObjects(p));
                    b.FPDF_ClosePage(p);
                    r
                })
                .collect();
            b.FPDF_CloseDocument(d);
            v
        }
    }

    /// A notebook whose one page has a 4 x 2 picture placed at (100, 200), 300 x 150, and an
    /// item whose picture is missing.
    fn image_doc(tag: &str) -> (PathBuf, &'static str) {
        let dir = std::env::temp_dir().join(format!("rmclient-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let nb = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(dir.join(nb).join("a")).unwrap();
        std::fs::write(dir.join(format!("{nb}.content")), r#"{"fileType":"notebook","formatVersion":1,"pages":["a"]}"#).unwrap();
        let mut pic = tiny_skia::Pixmap::new(4, 2).unwrap();
        pic.fill(tiny_skia::Color::from_rgba8(200, 30, 30, 255));
        std::fs::write(crate::images::resource_dir(&dir, nb, "a").join("p.png"), pic.encode_png().unwrap()).unwrap();
        let table = [([1u8; 16], "p.png".to_string()), ([2u8; 16], "gone.png".to_string())];
        let items = [crate::images::placed([1; 16], (100.0, 200.0), 300.0, 150.0, 0.0), crate::images::placed([2; 16], (0.0, 900.0), 100.0, 100.0, 0.0)];
        std::fs::write(dir.join(nb).join("a.rm"), crate::images::page_with(&table, &items)).unwrap();
        (dir, nb)
    }

    #[test]
    fn images_in_svg_and_pdf_exports() {
        let (dir, nb) = image_doc("imgexport");
        let doc = Doc::open(&dir, nb);
        let (page, err) = doc.page(0);
        assert!(err.is_none());
        // SVG: one <image> with the item transform as its matrix; the missing one left out.
        let s = svg_page(&page, false, "x").unwrap();
        assert_eq!(s.matches("<image width=").count(), 1, "{s}");
        assert!(s.contains("<image width=\"1\" height=\"1\" x=\"-0.5\" y=\"-0.5\" preserveAspectRatio=\"none\" transform=\"matrix(300,0,0,150,100,200)\" xlink:href=\"data:image/png;base64,"));
        // PNG: drawn at the item, the placeholder outline where the picture is missing.
        let mut c = Canvas::new(1404, 1872, 0xffffffff);
        page.scene.as_ref().unwrap().draw_tree(&mut c, Xform { m11: 1.0, m22: 1.0, dx: 702.0, dy: 0.0 });
        assert_eq!(c.px[200 * 1404 + 802] & 0xffffff, 0xc81e1e);
        assert_ne!(c.px[900 * 1404 + 652] & 0xffffff, 0xffffff, "placeholder outline at x = -50");
        // PDF: one image object, nothing for the missing picture.
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let out = pdf_document(&doc, false, None, false, &mut |_| true).unwrap();
        assert_eq!(inspect(&out)[0].2, 1);
        let b = crate::pdf::pdfium().unwrap().bindings();
        unsafe {
            let d = { let _g = crate::pdf::load_lock(); b.FPDF_LoadMemDocument(&out, None) };
            let p = b.FPDF_LoadPage(d, 0);
            let o = b.FPDFPage_GetObject(p, 0);
            assert_eq!(b.FPDFPageObj_GetType(o), 3, "image object");
            let (mut l, mut bt, mut r, mut t) = (0f32, 0f32, 0f32, 0f32);
            b.FPDFPageObj_GetBounds(o, &mut l, &mut bt, &mut r, &mut t);
            // x from -50 to 250 scene units, page left at -702: 652..952 x 72/227 pt.
            let k = 72.0 / 227.0;
            assert!((l - 652.0 * k).abs() < 0.05 && (r - 952.0 * k).abs() < 0.05, "{l} {r}");
            assert!((t - (1872.0 - 125.0) * k).abs() < 0.05 && (bt - (1872.0 - 275.0) * k).abs() < 0.05, "{bt} {t}");
            b.FPDF_ClosePage(p);
            b.FPDF_CloseDocument(d);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pdf_export_of_a_notebook_and_of_a_pdf() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let dir = std::env::temp_dir().join(format!("rmclient-pdfexport-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let (nb, pd) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
        std::fs::create_dir_all(dir.join(nb)).unwrap();
        std::fs::create_dir_all(dir.join(pd)).unwrap();
        std::fs::write(dir.join(format!("{nb}.content")), r#"{"fileType":"notebook","formatVersion":1,"pages":["a","b"]}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Normal_A_stroke_2_layers_v3.3.2.rm"), dir.join(nb).join("a.rm")).unwrap();
        let out = pdf_document(&Doc::open(&dir, nb), false, None, false, &mut |_| true).unwrap();
        let pages = inspect(&out);
        // A default portrait page: 1404 x 1872 scene units = 445.32 x 593.76 pt (section 6).
        assert_eq!(pages.len(), 2);
        assert!((pages[1].0 - 445.32).abs() < 0.01 && (pages[1].1 - 593.76).abs() < 0.01, "{pages:?}");
        assert!(pages[0].2 > 0, "ink paths on the first page");
        assert_eq!(pages[1].2, 0, "an empty page has no objects");
        // With a template, the note page carries it as vectors and text (needs the app's
        // resources).
        if crate::text::resources_dir().is_some_and(|d| d.join("templates").is_dir()) {
            std::fs::write(dir.join(format!("{nb}.pagedata")), "Blank\nP Week US\n").unwrap();
            let out = pdf_document(&Doc::open(&dir, nb), false, None, false, &mut |_| true).unwrap();
            std::fs::write(std::env::temp_dir().join(format!("rmclient-template-{}.pdf", std::process::id())), &out).ok();
            let pages = inspect(&out);
            assert!(pages[1].2 > 0, "the planner's lines and labels: {pages:?}");
            std::fs::remove_file(dir.join(format!("{nb}.pagedata"))).unwrap();
        }
        // A PDF: its page kept at its size, with the ink added; a page added on the tablet
        // (redirection -1) becomes a note page.
        std::fs::write(dir.join(format!("{pd}.pdf")), crate::pdf::tests::square_pdf()).unwrap();
        std::fs::write(dir.join(format!("{pd}.content")), r#"{"fileType":"pdf","formatVersion":2,"cPages":{"pages":[{"id":"q","idx":{"timestamp":"1:2","value":"ba"},"redir":{"timestamp":"1:2","value":0}},{"id":"n","idx":{"timestamp":"1:2","value":"bb"},"redir":{"timestamp":"1:2","value":-1}}]}}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Lines_v2.rm"), dir.join(pd).join("q.rm")).unwrap();
        let out = pdf_document(&Doc::open(&dir, pd), false, None, false, &mut |_| true).unwrap();
        let pages = inspect(&out);
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert!(pages[0].2 > 1, "the square plus ink: {pages:?}");
        assert!((pages[1].0 - 445.32).abs() < 0.01, "{pages:?}");
        // A selection keeps only the chosen pages.
        let out = pdf_document(&Doc::open(&dir, pd), false, Some(&[1]), false, &mut |_| true).unwrap();
        assert_eq!(inspect(&out).len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Each page's annotation subtypes and object count.
    fn annots(bytes: &[u8]) -> Vec<(Vec<i32>, i32)> {
        let b = crate::pdf::pdfium().unwrap().bindings();
        unsafe {
            let d = { let _g = crate::pdf::load_lock(); b.FPDF_LoadMemDocument(bytes, None) };
            assert!(!d.is_null());
            let v = (0..b.FPDF_GetPageCount(d))
                .map(|i| {
                    let p = b.FPDF_LoadPage(d, i);
                    let t = (0..b.FPDFPage_GetAnnotCount(p))
                        .map(|k| {
                            let a = b.FPDFPage_GetAnnot(p, k);
                            let s = b.FPDFAnnot_GetSubtype(a);
                            b.FPDFPage_CloseAnnot(a);
                            s
                        })
                        .collect();
                    let n = b.FPDFPage_CountObjects(p);
                    b.FPDF_ClosePage(p);
                    (t, n)
                })
                .collect();
            b.FPDF_CloseDocument(d);
            v
        }
    }

    /// Experimental/AnnotatePdfs: text highlights become one highlight annotation (9) per
    /// colour on any page, and on a PDF page each ink path a stamp annotation (13) instead of
    /// page content; a note page keeps its ink as content. Off, there are no annotations.
    #[test]
    fn annotate_pdfs_writes_highlights_and_ink_as_annotations() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let dir = std::env::temp_dir().join(format!("rmclient-annotate-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let pd = "33333333-3333-4333-8333-333333333333";
        std::fs::create_dir_all(dir.join(pd)).unwrap();
        std::fs::write(dir.join(format!("{pd}.pdf")), crate::pdf::tests::square_pdf()).unwrap();
        std::fs::write(dir.join(format!("{pd}.content")), r#"{"fileType":"pdf","formatVersion":2,"cPages":{"pages":[{"id":"h","idx":{"timestamp":"1:2","value":"ba"},"redir":{"timestamp":"1:2","value":0}},{"id":"q","idx":{"timestamp":"1:2","value":"bb"},"redir":{"timestamp":"1:2","value":0}},{"id":"n","idx":{"timestamp":"1:2","value":"bc"},"redir":{"timestamp":"1:2","value":-1}}]}}"#).unwrap();
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/");
        std::fs::copy(format!("{data}Wikipedia_highlighted_p1.rm"), dir.join(pd).join("h.rm")).unwrap();
        std::fs::copy(format!("{data}Lines_v2.rm"), dir.join(pd).join("q.rm")).unwrap();
        std::fs::copy(format!("{data}Lines_v2.rm"), dir.join(pd).join("n.rm")).unwrap();
        let doc = Doc::open(&dir, pd);
        let highlights = vectorize(doc.page(0).0.scene.as_ref().unwrap()).iter().filter(|p| p.highlight).count();
        assert!(highlights > 0);
        let ink = vectorize(doc.page(1).0.scene.as_ref().unwrap()).len();
        let off = annots(&pdf_document(&doc, false, None, false, &mut |_| true).unwrap());
        assert!(off.iter().all(|(t, _)| t.is_empty()), "{off:?}");
        let mut s = crate::store::load_settings();
        s.annotate_pdfs = Some(true);
        crate::store::save_settings(&s).unwrap();
        let on = annots(&pdf_document(&doc, false, None, false, &mut |_| true).unwrap());
        s.annotate_pdfs = None;
        crate::store::save_settings(&s).unwrap();
        assert_eq!(on[0].0.iter().filter(|&&t| t == 9).count(), highlights, "{on:?}");
        assert_eq!(on[1].0, vec![13; ink], "one stamp per path");
        assert_eq!(on[1].1, 1, "only the PDF's square stays page content");
        assert!(on[2].0.is_empty() && on[2].1 == off[2].1, "a note page keeps its ink as content");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_render_matrix_follows_page_rotation() {
        // A 100 x 200 pt box; the scene's top-left corner (x = -dx, y = 0) lands on the
        // displayed top-left for each /Rotate, and +x runs along the displayed width.
        let bx = (0.0, 0.0, 100.0, 200.0);
        let at = |rot, x: f64, y: f64| PdfXf { dx: 50.0, rot, bx }.map(x, y);
        let k = PdfXf::K;
        assert_eq!(at(0, -50.0, 0.0), (0.0, 200.0));
        assert_eq!(at(1, -50.0, 0.0), (0.0, 0.0));
        assert_eq!(at(2, -50.0, 0.0), (100.0, 0.0));
        assert_eq!(at(3, -50.0, 0.0), (100.0, 200.0));
        let step = |rot| {
            let (a, b) = (at(rot, -50.0, 0.0), at(rot, 50.0, 0.0));
            ((b.0 - a.0) / k, (b.1 - a.1) / k)
        };
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
        assert!(near(step(0), (100.0, 0.0)));
        assert!(near(step(1), (0.0, 100.0)));
        assert!(near(step(2), (-100.0, 0.0)));
        assert!(near(step(3), (0.0, -100.0)));
    }

    #[test]
    fn contours_trace_a_square_with_a_hole() {
        let (w, h) = (4, 4);
        let mut l = vec![u32::MAX; 16];
        for y in 0..3 {
            for x in 0..3 {
                if (x, y) != (1, 1) {
                    l[y * w + x] = 7;
                }
            }
        }
        let mut c = contours(&l, w, h, 7);
        c.sort_by_key(|r| std::cmp::Reverse(r.len()));
        assert_eq!(c.len(), 2, "{c:?}");
        let corners = |r: &Vec<(i32, i32)>| {
            let mut v = r.clone();
            v.sort();
            v
        };
        assert_eq!(corners(&c[0]), vec![(0, 0), (0, 3), (3, 0), (3, 3)]);
        assert_eq!(corners(&c[1]), vec![(1, 1), (1, 2), (2, 1), (2, 2)]);
    }

    #[test]
    fn svg_of_a_fixture_page() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Color_and_tool_v3.14.4.rm");
        let f = crate::lines::File::read(&std::fs::read(p).unwrap()).unwrap();
        let page = Page { scene: Some(Scene::from_file(&f)), pdf: None, epub: None, template: None };
        let s = svg_page(&page, false, "A <b>").unwrap();
        assert!(s.starts_with("<svg width=\"1620\" height=\"2160\" viewBox=\"-810 0 1620 2160\" xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"><title>A &lt;b&gt;</title>\\n<image x=\"-810\" y=\"0\""), "{}", &s[..300]);
        assert!(s.ends_with("\"/></g>\n</svg>"));
        // Ballpoints traced as even-odd polygons; the translucent shading marker traced too,
        // with darken and its alpha as opacity.
        assert!(s.contains("fill-rule=\"evenodd\" d=\"M"));
        assert!(s.contains("<g><path style=\"mix-blend-mode: darken\" fill=\"#211e1c\" fill-rule=\"evenodd\" opacity=\""), "shading marker");
        // Highlighterv2 (18) is a direct stroke: flat cap, bevel join, darken; Finelinerv2 (17)
        // round and round.
        let page = |f: &str| {
            let f = crate::lines::File::read(&std::fs::read(format!("{}/tests/data/rm/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
            Page { scene: Some(Scene::from_file(&f)), pdf: None, epub: None, template: None }
        };
        let s = svg_page(&page("More_color_highlight_shader_v3.15.4.2.rm"), false, "x").unwrap();
        assert!(s.contains("<g><path style=\"mix-blend-mode: darken\" fill=\"none\" stroke=\"#"), "highlighter");
        assert!(s.contains("stroke-linecap=\"butt\" stroke-linejoin=\"bevel\""));
        let s = svg_page(&page("Normal_A_stroke_2_layers_v3.3.2.rm"), false, "x").unwrap();
        assert!(s.contains("<g><path fill=\"none\" stroke=\"#000000\" stroke-width=\""), "fineliner");
        assert!(s.contains("stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M"));
    }
}
