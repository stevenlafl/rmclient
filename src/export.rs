//! Export as PNG and SVG (docs/traces/export.md sections 0, 2, 3, 4 and 6): what the document
//! worker writes for ExportType 1 and 2, one file per page, `<visibleName> - page N.<ext>` in
//! the folder ExportTask made. PDF (type 0) is not built here yet.
//!
//! Not drawn yet, as in the viewer: templates, typed text and images, so a page shows less than
//! the app's. The vectorizer's raster tracing is the app's in outline (an aliased raster of the
//! traced set, one even-odd polygon set per colour); its clustering and simplifier were not
//! traced, so rmclient traces pixel edges and only drops collinear points (looks only).

use crate::ink::{Canvas, Xform};
use crate::lines::{ItemValue, Line};
use crate::scene::{Doc, Page, Scene};
use anyhow::{Context, Result};
use base64::Engine;
use std::collections::HashMap;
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
/// rects, each moved by its anchor offset. How Qt pads a path item's bounding rect was not
/// traced (inferred: half the widest point).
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
        _ => {}
    });
    b
}

/// FUN_1408a8a70(scene, landscape) (section 6), then for a PDF-backed page in PNG and SVG the
/// union with the PDF page; returned as toAlignedRect (x, y, w, h).
pub fn page_rect(page: &Page, landscape: bool) -> (i64, i64, i64, i64) {
    let (sw, sh) = page.scene.as_ref().map(|s| s.paper()).unwrap_or(crate::scene::DEFAULT_PAPER);
    let p = (-sw / 2.0, 0.0, sw, sh);
    let l = (-sh / 2.0, 0.0, sh, sw);
    let c = page.scene.as_ref().and_then(content_bounds);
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
    let (mut l0, mut t0, mut r0, mut b0): (f64, f64, f64, f64) = (x, 0.0, x + w, h);
    if let Some(pdf) = &page.pdf {
        let (pw, ph) = pdf.scene_size();
        let (pl, pt, pr, pb) = (-pw / 2.0, 0.0, pw / 2.0, ph);
        // The primary content rect: the PDF page.
        (l0, t0, r0, b0) = (l0.min(pl), t0.min(pt), r0.max(pr), b0.max(pb));
    }
    // QRectF::toAlignedRect: floor of the left/top, ceil of the right/bottom.
    let (ax, ay) = (l0.floor() as i64, t0.floor() as i64);
    (ax, ay, r0.ceil() as i64 - ax, b0.ceil() as i64 - ay)
}

/// pageOutputPath FUN_140571e30: `<folder>/<name> - page <n>.<ext>`, the name sanitised as
/// validUniqueFilePath does (`.\/:*?"<>|` to `_`). Existing files are overwritten. The cut that
/// keeps the component under 255 characters is approximate (arithmetic not read).
pub fn page_path(folder: &Path, name: &str, n: usize, ext: &str) -> PathBuf {
    let base = format!("{name} - page {n}");
    let mut s: String = base.chars().map(|c| if ".\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let max = 254 - ext.len() - 1;
    if s.chars().count() > max {
        s = s.chars().take(max).collect();
    }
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
    pub darken: bool,
    pub kind: Style,
    /// Each run starts with a moveTo; no close.
    pub runs: Vec<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    /// width in scene units, cap (0 flat, 1 square, 2 round), join (0 bevel, 1 miter, 2 round)
    Stroke { width: f64, cap: u8, join: u8 },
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
        out.push(VPath { color: k, darken: colors[&k], kind: Style::Fill { even_odd: true }, runs });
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
        // lambda_3: the background without items (the PDF page; template and typed text not
        // drawn yet), antialias off.
        let mut c = Canvas::new(w.max(1) as usize, h.max(1) as usize, 0xffffffff);
        if let Some(p) = &page.pdf {
            p.render_tile(&mut c, Xform { m11: 1.0, m22: 1.0, dx: -x as f64, dy: -y as f64 })?;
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
        let blank = Page { scene: None, pdf: None };
        assert_eq!(page_rect(&blank, false), (-702, 0, 1404, 1872));
        assert_eq!(page_rect(&blank, true), (-936, 0, 1872, 1404));
        assert_eq!(page_path(Path::new("/x"), "Notes v1.2", 3, "png"), Path::new("/x/Notes v1_2 - page 3.png"));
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
        let page = Page { scene: Some(Scene::from_file(&f)), pdf: None };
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
            Page { scene: Some(Scene::from_file(&f)), pdf: None }
        };
        let s = svg_page(&page("More_color_highlight_shader_v3.15.4.2.rm"), false, "x").unwrap();
        assert!(s.contains("<g><path style=\"mix-blend-mode: darken\" fill=\"none\" stroke=\"#"), "highlighter");
        assert!(s.contains("stroke-linecap=\"butt\" stroke-linejoin=\"bevel\""));
        let s = svg_page(&page("Normal_A_stroke_2_layers_v3.3.2.rm"), false, "x").unwrap();
        assert!(s.contains("<g><path fill=\"none\" stroke=\"#000000\" stroke-width=\""), "fineliner");
        assert!(s.contains("stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M"));
    }
}
