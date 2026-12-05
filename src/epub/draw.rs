//! One page of a laid-out EPUB chapter as the app draws it (docs/traces/epub.md section 6): a
//! QImage in Format_RGB16 at the page size, filled white, the document layout drawn with the
//! page's band as the clip. Glyph placement is qtext::paint's (checked glyph by glyph against
//! the app's Qt, client/qtext/README.md); the pixels come from the same font files' hinted
//! outlines through tiny-skia, so they are close to Qt's DirectWrite rendering, not identical.
//!
//! Drawn, in qtext::paint's order: text in its colour (translucent included), underlines in
//! every style, strike-outs and overlines, backgrounds, images (alpha blended as Qt blends them),
//! horizontal rules, list markers (checkboxes included) and table borders in every style, left
//! to right or right to left. Not yet: DirectWrite's oblique simulation, gradient brushes.
//! Bold simulation is Wine's (embolden.rs). Lines qtext::paint refuses come back as an error.

use anyhow::{Result, anyhow};
use qtext::document::Document;
use qtext::fontdb::FontDb;
use qtext::layout::DocumentLayout;
use std::collections::HashMap;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

/// The image an `<img>` names, decoded, as QTextImageHandler gets it from the document's
/// loadResource: None when nothing loads (Qt then draws its file icon), Err for a resource the
/// port cannot draw yet, which fails the page.
pub type Images<'a> = &'a dyn Fn(&str) -> Result<Option<image::RgbaImage>>;

/// Page `page` of the chapter, as an RGBA pixmap of the page size.
pub fn page(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32, images: Images) -> Result<Pixmap> {
    page_at(doc, layout, db, page, (doc.page_width.round() as u32, doc.page_height.round() as u32), images)
}

/// Page `page` drawn into an image of `size`, offset 0, with the size as the target: the
/// thumbnail's request and a fitted page's.
pub fn page_at(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32, size: (u32, u32), images: Images) -> Result<Pixmap> {
    page_into(doc, layout, db, page, size, (0.0, 0.0), f64::from(size.1), images)
}

/// renderToImage's {size, offset, target} as FUN_140715d50 applies them: an image of `size`,
/// the painter translated by -offset, then scaled by target height / pageHeight about the
/// page's top left. A view tile passes the tile size, the tile's origin relative to the page's
/// top left and the page size at the view scale (document-open.md section 1, FUN_140569760).
#[allow(clippy::too_many_arguments)]
pub fn page_into(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32, size: (u32, u32), offset: (f64, f64), target_h: f64, images: Images) -> Result<Pixmap> {
    let (w, h) = size;
    let mut pm = Pixmap::new(w, h).ok_or_else(|| anyhow!("page size {w}x{h}"))?;
    pm.fill(tiny_skia::Color::WHITE);
    let parts = qtext::paint::page(doc, layout, page).map_err(|e| anyhow!("page {page}: not drawn yet: {e:?}"))?;
    let top = page as f64 * doc.page_height;
    let k = target_h / doc.page_height;
    let (ox, oy) = offset;
    let map = |px: f64, py: f64| (px * k - ox, (py - top) * k - oy);
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    // Per engine: the face's outlines and a hinting instance at the engine's pixel size.
    let mut faces: HashMap<usize, Option<Outlines>> = HashMap::new();
    // drawTextItem turns Antialiasing on for a scaled painter while it computes a line's pen
    // (the page painter has no hints of its own); the line itself is stroked later, without it.
    let antialiased = k != 1.0;
    use qtext::paint::Op;
    for op in &parts.order {
        match *op {
            Op::Fill(i) => {
                // QRasterPaintEngine::drawRects (qpaintengine_raster.cpp:1490-1513): the rect as a
                // line from the middle of its left edge to the middle of its right edge, width
                // h / w of it.
                let f = &parts.fills[i];
                let (x, y, w, h) = f.rect;
                fill_rect(&mut pm, map(x, y + h * 0.5), map(x + w, y + h * 0.5), h / w, f.color);
            }
            Op::Background(i) => {
                let f = &parts.backgrounds[i];
                let (x, y, w, h) = f.rect;
                fill_aligned(&mut pm, map(x, y), map(x + w, y + h), f.color);
            }
            Op::Run(i) => {
                let run = &parts.runs[i];
                let c = run.color;
                paint.set_color_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8);
                for g in &run.glyphs {
                    let Some(e) = db.multi_engine(run.font, (g.id >> 24) as usize) else { continue };
                    let engine = db.engine(e);
                    let Some(o) = faces.entry(e).or_insert_with(|| Outlines::new(engine)) else { continue };
                    let Some(path) = o.path((g.id & 0xff_ffff) as u16) else { continue };
                    if cached(engine.pixel_size, k) {
                        // getGlyphPositions maps each position through the painter's matrix and
                        // truncates it to 26.6 (qfontengine.cpp:358-366); the glyph image is the
                        // outline under the same matrix (Wine: FT_Glyph_Transform,
                        // freetype.c:695-703).
                        let dx = qtext::fixed::Fixed::from_real(g.x * k - ox).to_real();
                        let dy = qtext::fixed::Fixed::from_real((g.y - top) * k - oy).to_real();
                        let (x, y) = pixel_origin(dx, dy, if engine.supports_sub_pixel_positions() { subpixel_count() } else { 0 });
                        blend_glyph(&mut pm, &path, Transform::from_scale(k as f32, k as f32).post_translate(x as f32, y as f32), c);
                    } else {
                        // QPaintEngineEx::drawStaticTextItem: the glyphs' outlines at their exact
                        // positions (GetGlyphRunOutline at the pixel size; Wine hints it the same
                        // way, freetype.c:443-470) as one antialiased path under the matrix.
                        // APPROX: tiny-skia's coverage and blend, a translucent colour included,
                        // not the raster engine's span blend into RGB16.
                        let t = Transform::from_translate(g.x as f32, (g.y - top) as f32).post_scale(k as f32, k as f32).post_translate(-ox as f32, -oy as f32);
                        pm.fill_path(&path, &paint, FillRule::Winding, t, None);
                    }
                }
            }
            Op::Image(i) => {
                let im = &parts.images[i];
                let (x, y, w, h) = im.rect;
                let img = images(&im.name).map_err(|e| anyhow!("page {page}: not drawn yet: {e:#}"))?.unwrap_or_else(missing_image);
                draw_image(&mut pm, &img, (x, y - top, w, h), k, offset);
            }
            Op::Bullet(i) => draw_bullet(&mut pm, &parts.bullets[i], k, (ox, oy), top),
            Op::Rule(i) => {
                let r = &parts.rules[i];
                draw_rule(&mut pm, map(r.x1, r.y), map(r.x2, r.y), k);
            }
            Op::Decorations(i) => {
                let engine = |d: &qtext::paint::Decoration| db.multi_engine(d.font, d.engine).map(|e| db.engine(e));
                for l in qtext::paint::decoration_lines(&parts.decorations[i], engine, antialiased) {
                    draw_decoration(&mut pm, map(l.x1, l.y), map(l.x2, l.y), l.width, k, l.color, dash_pattern(l.style));
                }
            }
            Op::Wave(i) => {
                let d = &parts.waves[i];
                let Some(fe) = db.multi_engine(d.font, d.engine).map(|e| db.engine(e)) else { continue };
                if let Some(w) = d.wave(fe) {
                    draw_wave(&mut pm, &w, k, (ox, oy), top);
                }
            }
            Op::Line(i) => {
                let l = &parts.lines[i];
                draw_border_line(&mut pm, map(l.a.0, l.a.1), map(l.b.0, l.b.1), l.width, k, dash_pattern(l.style), l.color);
            }
        }
    }
    rgb16(&mut pm);
    Ok(pm)
}

/// The tables Qt's Windows text blending uses, all from gamma 2.31: QWindowsFontEngineData's
/// pow_gamma (qwindowsfontdatabase.cpp:78-80), and the QColorTrcLut colorProfileForA8Text builds
/// (qguiapplication.cpp:4554-4558, qcolortrclut.cpp:33-52: 4081 entries each way, in 0..65280).
struct TextGamma {
    pow: [u32; 256],
    to_linear: Vec<u16>,
    from_linear: Vec<u16>,
}

fn text_gamma() -> &'static TextGamma {
    static G: std::sync::OnceLock<TextGamma> = std::sync::OnceLock::new();
    G.get_or_init(|| {
        let round = |d: f64| if d >= 0.0 { (d + 0.5) as i64 } else { (d - 0.5) as i64 };
        let roundf = |d: f32| if d >= 0.0 { (d + 0.5) as i32 } else { (d - 0.5) as i32 };
        let mut pow = [0u32; 256];
        for (i, p) in pow.iter_mut().enumerate() {
            *p = round((i as f64 / 255.0).powf(2.31) * 2047.0) as u32;
        }
        const RES: usize = 16 * 255;
        let ires = 1.0f32 / RES as f32;
        let gamma = 2.31f32;
        let to_linear = (0..=RES).map(|i| roundf((i as f32 * ires).powf(gamma) * 65280.0).clamp(0, 65280) as u16).collect();
        let from_linear = (0..=RES).map(|i| roundf((i as f32 * ires).powf(1.0 / gamma).clamp(0.0, 1.0) * 65280.0) as u16).collect();
        TextGamma { pow, to_linear, from_linear }
    })
}

/// One glyph as QRasterPaintEngine::drawCachedGlyphs puts it on the RGB16 page, gamma corrected
/// because QFontEngine::expectsGammaCorrectedBlending is true. The alpha map is
/// QWindowsFontEngineDirectWrite::alphaMapForGlyph's: each coverage a becomes
/// 255 - pow_gamma[255 - a] x 255 / 2047, truncated (qwindowsfontenginedirectwrite.cpp:766).
/// qt_alphamapblit_quint16 hands a gamma-corrected (or translucent) blit to
/// qt_alphamapblit_generic (qdrawhelper.cpp:5459-5556), on RGBA64 pixels with the pen colour
/// premultiplied (QSpanData::setup): a pixel the map covers fully gets blend_pixel(dst, colour);
/// a partial one, for an opaque colour, is taken to linear, blended with the linear colour by
/// blend_pixel(dst, src, coverage) and taken back; for a translucent colour the pixel is first
/// blended with the colour as it is, and that result, taken to linear, is what gets blended in
/// by coverage. Stored back as RGB16 (toArgb32, qUnpremultiply, truncated). The two gammas cancel for
/// dark text on a light page and thicken light text on a dark one. A transparent pen draws
/// nothing. APPROX: the coverage is tiny-skia's from the hinted outline, not DirectWrite's
/// alpha texture.
fn blend_glyph(pm: &mut Pixmap, path: &tiny_skia::Path, t: Transform, color: u32) {
    let a8 = color >> 24;
    if a8 == 0 {
        return;
    }
    let Some(dev) = path.clone().transform(t) else { return };
    let b = dev.bounds();
    let (x0, y0) = (b.left().floor() as i64, b.top().floor() as i64);
    let (w, h) = ((b.right().ceil() as i64 - x0).max(1) as u32, (b.bottom().ceil() as i64 - y0).max(1) as u32);
    let Some(mut mask) = tiny_skia::Mask::new(w, h) else { return };
    mask.fill_path(&dev, FillRule::Winding, true, Transform::from_translate(-x0 as f32, -y0 as f32));
    let g = text_gamma();
    let widen = |c: u32| c << 8 | c;
    // QRgba64 premultiplied() (qrgba64.h:108-128): each channel x alpha, divided as
    // multiplyAlpha65535 does.
    let alpha = widen(a8);
    let src: Rgba64 = premultiply64([widen((color >> 16) & 0xff), widen((color >> 8) & 0xff), widen(color & 0xff), alpha]);
    let src_lin = linear(g, src, true);
    let (pw, ph) = (i64::from(pm.width()), i64::from(pm.height()));
    let stride = pm.width() as usize;
    let data = pm.data_mut();
    for my in 0..h as i64 {
        let y = y0 + my;
        if y < 0 || y >= ph {
            continue;
        }
        for mx in 0..w as i64 {
            let x = x0 + mx;
            let a = u32::from(mask.data()[(my * i64::from(w) + mx) as usize]);
            if x < 0 || x >= pw || a == 0 {
                continue;
            }
            let cov = (255.0 - f64::from(g.pow[(255 - a) as usize]) * 255.0 / 2047.0) as u32;
            if cov == 0 {
                continue;
            }
            let i = 4 * (y as usize * stride + x as usize);
            let d = &mut data[i..i + 3];
            // RGB16's fetch: the stored 5-6-5 value widened to 8 bits, then to 16.
            let dst: Rgba64 = [widen(widened(0, d[0])), widen(widened(1, d[1])), widen(widened(2, d[2])), 0xffff];
            let out = if cov == 255 {
                over(dst, src)
            } else {
                // grayBlendPixel: the destination taken to linear, blended with the (linear)
                // source by coverage, and taken back.
                let s = if a8 == 255 { src_lin } else { linear(g, over(dst, src), true) };
                let mut o = blend_coverage(linear(g, dst, true), s, cov);
                if o[3] == 0xffff {
                    o = linear(g, o, false);
                } else if o[3] != 0 {
                    o = premultiply64(linear(g, unpremultiply64(o), false));
                }
                o
            };
            // toArgb32 (qrgba64_p.h:290-299), qUnpremultiply, then the 5-6-5 store, kept widened
            // as the page reads it back.
            let c8 = out.map(|c| {
                let t = c + 128;
                (t - (t >> 8)) >> 8
            });
            let c8 = unpremultiply32(c8);
            for k in 0..3 {
                d[k] = rgb16_channel(k, c8[k]);
            }
        }
    }
}

/// A QRgba64 as [red, green, blue, alpha].
type Rgba64 = [u32; 4];

/// multiplyAlpha65535 on one 16-bit channel (qrgba64_p.h:32-46, the SSE2 build's).
fn mul65535(v: u32, a: u32) -> u32 {
    let t = v * a;
    (t + (t >> 16) + 0x8000) >> 16
}

/// blend_pixel(dst, src) (qrgba64_p.h:406-433): src over dst, src premultiplied.
fn over(dst: Rgba64, src: Rgba64) -> Rgba64 {
    if src[3] == 0xffff {
        return src;
    }
    if src[3] == 0 {
        return dst;
    }
    let ia = 0xffff - src[3];
    [0, 1, 2, 3].map(|k| (src[k] + mul65535(dst[k], ia)) & 0xffff)
}

/// blend_pixel(dst, src, const_alpha) (qrgba64_p.h:436-460): the source scaled by
/// multiplyAlpha255 (multiplyAlpha65535 by const_alpha x 257 in the SSE2 build), then over.
fn blend_coverage(dst: Rgba64, src: Rgba64, cov: u32) -> Rgba64 {
    if cov == 255 {
        return over(dst, src);
    }
    if src[3] == 0 {
        return dst;
    }
    let s = src.map(|c| mul65535(c, cov * 257));
    let ia = 0xffff - s[3];
    [0, 1, 2, 3].map(|k| (s[k] + mul65535(dst[k], ia)) & 0xffff)
}

/// QColorTrcLut::toLinear or fromLinear on a QRgba64 (convertWithTable, qcolortrclut_p.h:224-239):
/// every lane v - (v >> 8), the colour lanes looked up, every lane plus (it >> 8).
fn linear(g: &TextGamma, c: Rgba64, to: bool) -> Rgba64 {
    let table = if to { &g.to_linear } else { &g.from_linear };
    let mut v = c.map(|x| x - (x >> 8));
    for x in &mut v[..3] {
        *x = u32::from(table[(*x >> 4) as usize]);
    }
    v.map(|x| (x + (x >> 8)) & 0xffff)
}

/// QRgba64::premultiplied.
fn premultiply64(c: Rgba64) -> Rgba64 {
    if c[3] == 0xffff {
        return c;
    }
    [mul65535(c[0], c[3]), mul65535(c[1], c[3]), mul65535(c[2], c[3]), c[3]]
}

/// QRgba64::unpremultiplied as the 64-bit build does it (unpremultiplied_64bit,
/// qrgba64.h:165-176): fa = (0xffff00008000 + a / 2) / a, each colour lane (x * fa + 2^31) >> 32,
/// kept to 16 bits.
fn unpremultiply64(c: Rgba64) -> Rgba64 {
    let a = u64::from(c[3]);
    if a == 0xffff || a == 0 {
        return c;
    }
    let fa = (0xffff_0000_8000u64 + a / 2) / a;
    let f = |x: u32| ((u64::from(x) * fa + 0x8000_0000) >> 32) as u32 & 0xffff;
    [f(c[0]), f(c[1]), f(c[2]), c[3]]
}

/// qUnpremultiply on 8-bit channels (qrgb.h:60-72): qt_inv_premul_factor[a] = 0x00ff00ff / a.
fn unpremultiply32(c: [u32; 4]) -> [u32; 4] {
    let a = c[3];
    if a == 255 || a == 0 {
        return if a == 0 { [0; 4] } else { c };
    }
    let inv = 0x00ff_00ff / a;
    [(c[0] * inv + 0x8000) >> 16, (c[1] * inv + 0x8000) >> 16, (c[2] * inv + 0x8000) >> 16, a]
}

/// QRasterPaintEngine::fillRect(QRectF) without Antialiasing under a translation or scale
/// (qpaintengine_raster.cpp:1696-1714): the mapped rect's edges qRound-ed
/// (toNormalizedFillRect), filled whole. `a` and `b` are the top left and bottom right in device
/// pixels.
fn fill_aligned(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), color: u32) {
    let r = |v: f64| if v >= 0.0 { (v + 0.5) as i64 } else { (v - 0.5) as i64 };
    let (mut x1, mut y1, mut x2, mut y2) = (r(a.0), r(a.1), r(b.0), r(b.1));
    if x2 < x1 {
        std::mem::swap(&mut x1, &mut x2);
    }
    if y2 < y1 {
        std::mem::swap(&mut y1, &mut y2);
    }
    let (x1, y1) = (x1.max(0), y1.max(0));
    let (x2, y2) = (x2.min(i64::from(pm.width())), y2.min(i64::from(pm.height())));
    for y in y1..y2 {
        for x in x1..x2 {
            rgb16_span(pm, x, y, color, 255);
        }
    }
}

/// QPainter::drawLine with drawTextItemDecoration's pen: solid, flat cap, `width` wide, not
/// cosmetic, from `a` to `b` in device pixels, aliased: drawDecorations runs after drawTextItem
/// has put back the painter's hints (qpainter.cpp:6303-6309), and the page painter sets none.
/// QRasterPaintEngine::drawLines takes the fast pen when width x scale <= 1 (updatePen,
/// qpaintengine_raster.cpp:656-659): QCosmeticStroker's aliased line, no caps, with opacity
/// int(256 x width x scale); a line whose ends meet is drawPoints, the pixel under it. Wider,
/// QPaintEngineEx::drawLines strokes it to QRasterPaintEngine::stroke's line branch
/// (:1554-1596): QRasterizer::rasterizeLine with width x scale over the length, no square cap,
/// and a line whose ends meet draws nothing. Decorations are horizontal, so only those
/// branches are ported. A dashed underline (`pattern`, QPen::dashPattern) goes the same two
/// ways: the cosmetic stroker's Dasher steps through the pattern taken as whole pixels, and the
/// wide line goes through rasterizeLine_dashed.
fn draw_decoration(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), width: f64, k: f64, color: u32, pattern: &[f64]) {
    if width * k <= 1.0 {
        let opacity = ((256.0 * width * k) as i32).clamp(0, 256);
        if a == b {
            rgb16_span(pm, a.0.floor() as i64, a.1.floor() as i64, color, ((255 * opacity) >> 8) as u32);
        } else {
            cosmetic_hline(pm, a, b, (255 * opacity) >> 8, false, color, pattern);
        }
    } else if a != b {
        dashed(a, b, width * k, pattern, |p, q, w| raster_hline(pm, p, q, w, false, color));
    }
}

/// QPen::dashPattern (qpen.cpp:438-469) for a Qt::PenStyle, in pen widths: dash 4, dot 1,
/// space 2. Solid (and anything else) has none.
fn dash_pattern(style: i32) -> &'static [f64] {
    match style {
        2 => &[4.0, 2.0],
        3 => &[1.0, 2.0],
        4 => &[4.0, 2.0, 1.0, 2.0],
        5 => &[4.0, 2.0, 1.0, 2.0, 1.0, 2.0],
        _ => &[],
    }
}

/// QRasterPaintEngine::stroke's line branch for a wide pen (qpaintengine_raster.cpp:1550-1604):
/// a solid line is one rasterizeLine; a dashed one, from the pattern's start (dash offset 0,
/// restarted for each line), goes through rasterizeLine_dashed (:3192-3241), which rasterizes
/// each dash as its own line, `width` over its length, and the whole line solid when it would
/// repeat the pattern more than QDashStroker::repetitionLimit (10000) times. `raster` is
/// rasterizeLine(p1, p2, width relative to the length).
fn dashed(a: (f64, f64), b: (f64, f64), width: f64, pattern: &[f64], mut raster: impl FnMut((f64, f64), (f64, f64), f64)) {
    let total: f64 = pattern.iter().sum();
    let length = (b.0 - a.0).hypot(b.1 - a.1);
    if total <= 0.0 || length / (total * width) > 10000.0 {
        raster(a, b, width / length);
        return;
    }
    let (mut p1, p2) = (a, b);
    let (mut index, mut offset, mut in_dash) = (0, 0.0, true);
    let mut length = length;
    while length > 0.0 {
        let rasterize = in_dash;
        let mut dash = (pattern[index] - offset) * width;
        let end;
        if dash >= length {
            dash = (p2.0 - p1.0).hypot(p2.1 - p1.1);
            offset += dash / width;
            length = 0.0;
            end = p2;
        } else {
            offset = 0.0;
            in_dash = !in_dash;
            index = (index + 1) % pattern.len();
            length -= dash;
            // QLineF::setLength.
            let old = (p2.0 - p1.0).hypot(p2.1 - p1.1);
            end = (p1.0 + dash * ((p2.0 - p1.0) / old), p1.1 + dash * ((p2.1 - p1.1) / old));
        }
        if rasterize && dash > 0.0 {
            raster(p1, end, width / dash);
        }
        p1 = end;
    }
}

/// A dotted or dashed table border edge: QPainter::drawLine with qPenFromStyle's flat-capped
/// pen `width` wide on a painter with Antialiasing (drawBorder, drawTableCellBorder). Within
/// the fast pen (width x scale <= 1, updatePen) it is QCosmeticStroker's antialiased line with
/// the Dasher, no caps, opacity int(256 x width x scale); wider, rasterizeLine_dashed on the
/// antialiased rasterizer (fill_rect). Border edges are horizontal or vertical.
fn draw_border_line(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), width: f64, k: f64, pattern: &[f64], color: u32) {
    if width * k <= 1.0 {
        let opacity = ((256.0 * width * k) as i32).clamp(0, 256);
        cosmetic_line_aa(pm, a, b, opacity, pattern, color);
    } else if a != b {
        dashed(a, b, width * k, pattern, |p, q, w| fill_rect(pm, p, q, w, color));
    }
}

/// QCosmeticStroker's Dasher (qcosmeticstroker.cpp:53-98) for a line from a fresh stroker (dash
/// offset 0): the pattern as cumulative 26.6 lengths (each int(length x 64), 1 to 65536),
/// reversed for a line drawn backwards, stepped one pixel at a time from `start` to `stop`
/// (26.6).
struct Dasher {
    pattern: Vec<i64>,
    length: i64,
    offset: i64,
    index: usize,
    on: usize,
}

impl Dasher {
    fn new(pattern: &[f64], reverse: bool, start: i64, stop: i64) -> Option<Self> {
        if pattern.is_empty() {
            return None;
        }
        let mut cum = Vec::with_capacity(pattern.len());
        let mut length = 0;
        let ordered: Vec<f64> = if reverse { pattern.iter().rev().copied().collect() } else { pattern.to_vec() };
        for p in ordered {
            length += ((p * 64.0) as i64).clamp(1, 65536);
            cum.push(length);
        }
        let delta = stop - start;
        let mut offset = if reverse { length - delta - ((start & 63) - 32) } else { -((start & 63) - 32) } % length;
        if offset < 0 {
            offset += length;
        }
        let mut index = 0;
        while index < cum.len() - 1 && offset >= cum[index] {
            index += 1;
        }
        Some(Dasher { pattern: cum, length, offset, index, on: usize::from(!reverse) })
    }
    fn on(&self) -> bool {
        (self.index + self.on) & 1 == 1
    }
    fn adjust(&mut self) {
        self.offset += 64;
        if self.offset >= self.pattern[self.index] {
            self.index = (self.index + 1) % self.pattern.len();
        }
        self.offset %= self.length;
    }
}

/// QCosmeticStroker's drawLineAA (qcosmeticstroker.cpp:910-1050) for one line from a fresh
/// stroker without caps: the rough clip, 26.6 truncation, then along the major axis two pixels
/// per step split by the 16.16 minor position's fraction, the first and last scaled by how much
/// of them the line covers; with a `pattern`, only where the Dasher is on. Each pixel's coverage
/// times `opacity` / 256 goes to blend_color_generic (rgb16_span).
fn cosmetic_line_aa(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), opacity: i32, pattern: &[f64], color: u32) {
    let (w, h) = (f64::from(pm.width()), f64::from(pm.height()));
    let put = |pm: &mut Pixmap, x: i64, y: i64, cov: i64| rgb16_span(pm, x, y, color, ((cov * i64::from(opacity)) >> 8) as u32);
    if a == b {
        // drawPoints: the pixel under the point.
        put(pm, a.0.floor() as i64, a.1.floor() as i64, 255);
        return;
    }
    let ((mut rx1, mut ry1), (mut rx2, mut ry2)) = (a, b);
    if !clip_line(&mut rx1, &mut ry1, &mut rx2, &mut ry2, (-1.0, w + 1.0, -1.0, h + 1.0)) {
        return;
    }
    let f26 = |v: f64| (v * 64.0) as i32 as i64;
    let (mut x1, mut y1, mut x2, mut y2) = (f26(rx1), f26(ry1), f26(rx2), f26(ry2));
    let (dx, dy) = (x2 - x1, y2 - y1);
    // Swap the axes so the loop always runs along the major one; `pix` swaps them back.
    let vertical = dx.abs() < dy.abs();
    if !vertical && dx == 0 {
        return;
    }
    if vertical {
        std::mem::swap(&mut x1, &mut y1);
        std::mem::swap(&mut x2, &mut y2);
    }
    let pix = |u: i64, v: i64| if vertical { (v, u) } else { (u, v) };
    let inc = ((y2 - y1) << 16) / (x2 - x1);
    let swapped = x1 > x2;
    if swapped {
        std::mem::swap(&mut x1, &mut x2);
        std::mem::swap(&mut y1, &mut y2);
    }
    let mut v = (y1 - 32) * (1 << 10);
    v -= (((x1 & 63) - 32) * inc) >> 6;
    let mut dasher = Dasher::new(pattern, swapped, x1, x2);
    let on = |d: &Option<Dasher>| d.as_ref().is_none_or(Dasher::on);
    let adjust = |d: &mut Option<Dasher>| {
        if let Some(d) = d {
            d.adjust();
        }
    };
    let (mut u, us) = (x1 >> 6, x2 >> 6);
    let (alpha_start, alpha_end) = if u == us { (x2 - x1, 0) } else { (64 - (x1 & 63), x2 & 63) };
    let two = |pm: &mut Pixmap, u: i64, v: i64, scale: i64| {
        let alpha = (v >> 8) & 0xff;
        let (p, q) = (pix(u, v >> 16), pix(u, (v >> 16) + 1));
        put(pm, p.0, p.1, ((255 - alpha) * scale) >> 6);
        put(pm, q.0, q.1, (alpha * scale) >> 6);
    };
    if on(&dasher) {
        two(pm, u, v, alpha_start);
    }
    adjust(&mut dasher);
    v += inc;
    u += 1;
    while u < us {
        if on(&dasher) {
            two(pm, u, v, 64);
        }
        adjust(&mut dasher);
        v += inc;
        u += 1;
    }
    if alpha_end != 0 && on(&dasher) {
        two(pm, u, v, alpha_end);
    }
}

/// A wave underline (qtext::paint::Wave): generateWavyPixmap's tile, the half-wave path stroked
/// with a square-capped pen on an antialiased painter into a transparent ARGB32 pixmap, then
/// fillRect with it as a tiled brush. APPROX(qpainter.cpp:5949-6043): tiny-skia strokes the
/// tile and draws the tiled fill (nearest-neighbour, as Qt without SmoothPixmapTransform), not
/// Qt's stroker, gray rasterizer and texture blend, and the fill is not antialiased whatever
/// drawTextItem's hint.
fn draw_wave(pm: &mut Pixmap, w: &qtext::paint::Wave, k: f64, (ox, oy): (f64, f64), top: f64) {
    let (Ok(tw), Ok(th)) = (u32::try_from(w.tile_width), u32::try_from(w.tile_height)) else { return };
    let Some(mut tile) = Pixmap::new(tw, th) else { return };
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, w.radius as f32);
    let (mut xs, mut ys) = (0.0, w.radius);
    while xs < f64::from(w.tile_width) {
        xs += w.half_period;
        ys = -ys;
        pb.quad_to((xs - w.half_period / 2.0) as f32, (ys + w.radius) as f32, xs as f32, w.radius as f32);
    }
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    let c = w.color;
    paint.set_color_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8);
    paint.anti_alias = true;
    let stroke = tiny_skia::Stroke { width: w.pen_width as f32, line_cap: tiny_skia::LineCap::Square, ..Default::default() };
    tile.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    let page = Transform::from_translate(0.0, (-top) as f32).post_scale(k as f32, k as f32).post_translate(-ox as f32, -oy as f32);
    let shader = tiny_skia::Pattern::new(tile.as_ref(), tiny_skia::SpreadMode::Repeat, tiny_skia::FilterQuality::Nearest, 1.0, Transform::from_translate(0.0, w.y as f32).post_concat(page));
    let Some(rect) = tiny_skia::Rect::from_xywh(w.x as f32, w.y as f32, w.width as f32, w.height as f32) else { return };
    let fill = Paint { shader, anti_alias: false, ..Default::default() };
    pm.fill_rect(rect, &fill, page, None);
}

/// drawListItem's bullets on a painter with Antialiasing set, in the pen's colour: fillRect for a square,
/// drawEllipse with a cosmetic pen and no brush for a circle, drawEllipse with the pen's brush
/// and no pen for a disc, and a checkbox's box and cross. APPROX: tiny-skia's antialiased fill,
/// stroke and hairline stand in for Qt's gray rasterizer and antialiased cosmetic stroker, and
/// its oval for Qt's four-curve ellipse, so edge pixels are close, not identical.
fn draw_bullet(pm: &mut Pixmap, b: &qtext::paint::Bullet, k: f64, (ox, oy): (f64, f64), top: f64) {
    use qtext::paint::Bullet;
    let dev = |x: f64, y: f64| ((x * k - ox) as f32, ((y - top) * k - oy) as f32);
    let (r, fill, c) = match *b {
        Bullet::Square(x, y, w, h, c) => ((x, y, w, h), Some(false), c),
        Bullet::Circle(x, y, w, h, c) => ((x, y, w, h), None, c),
        Bullet::Disc(x, y, w, h, c) => ((x, y, w, h), Some(true), c),
        Bullet::Check { outer, cross, color } => {
            // The diagonals with QPen(colour, 2): square cap, scaled with the painter; then
            // drawRect(outer) with the cosmetic pen QPen(colour, 0), one pixel at any scale.
            let mut paint = Paint::default();
            paint.set_color_rgba8((color >> 16) as u8, (color >> 8) as u8, color as u8, (color >> 24) as u8);
            paint.anti_alias = true;
            if let Some((x, y, w, h)) = cross {
                let mut pb = PathBuilder::new();
                let (a, b2, c2, d2) = (dev(x, y), dev(x + w, y + h), dev(x + w, y), dev(x, y + h));
                pb.move_to(a.0, a.1);
                pb.line_to(b2.0, b2.1);
                pb.move_to(c2.0, c2.1);
                pb.line_to(d2.0, d2.1);
                if let Some(p) = pb.finish() {
                    let stroke = tiny_skia::Stroke { width: (2.0 * k) as f32, line_cap: tiny_skia::LineCap::Square, ..Default::default() };
                    pm.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
                }
            }
            let (x0, y0) = dev(outer.0, outer.1);
            let (x1, y1) = dev(outer.0 + outer.2, outer.1 + outer.3);
            if let Some(rect) = tiny_skia::Rect::from_ltrb(x0, y0, x1, y1) {
                let p = PathBuilder::from_rect(rect);
                pm.stroke_path(&p, &paint, &tiny_skia::Stroke { width: 0.0, ..Default::default() }, Transform::identity(), None);
            }
            return;
        }
    };
    let (x0, y0) = dev(r.0, r.1);
    let (x1, y1) = dev(r.0 + r.2, r.1 + r.3);
    let Some(rect) = tiny_skia::Rect::from_ltrb(x0, y0, x1, y1) else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8);
    paint.anti_alias = true;
    match fill {
        Some(false) => pm.fill_rect(rect, &paint, Transform::identity(), None),
        Some(true) => {
            if let Some(p) = PathBuilder::from_oval(rect) {
                pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        None => {
            if let Some(p) = PathBuilder::from_oval(rect) {
                let stroke = tiny_skia::Stroke { width: 0.0, ..Default::default() };
                pm.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
            }
        }
    }
}

/// QPainter::drawLine(QLineF) with drawBlock's pen, QPen(colour): width 1, not cosmetic, square
/// cap, in black. QRasterPaintEngine::drawLines (qpaintengine_raster.cpp:3246) takes the fast
/// pen when 1 x txscale <= 1 (updatePen, :656-659): QCosmeticStroker's aliased line, one pixel
/// thick, with coverage 255 x int(256 x txscale) >> 8 (setup, qcosmeticstroker.cpp:256-263).
/// Above that it strokes through QPaintEngineEx to QRasterizer::rasterizeLine, an aliased
/// k px band. `a` and `b` are in device pixels. A rule is always horizontal, so only those
/// branches are ported.
///
/// APPROX: a coverage below 255 (scale under 1) is blended in 8 bits before the RGB16 rounding,
/// not as Qt's RGB16 span blend does it.
fn draw_rule(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), k: f64) {
    if k <= 1.0 {
        let opacity = ((256.0 * k) as i32).clamp(0, 256);
        cosmetic_hline(pm, a, b, (255 * opacity) >> 8, true, BLACK, &[]);
    } else {
        raster_hline(pm, a, b, k / ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt(), true, BLACK);
    }
}

/// QRasterizer::rasterizeLine (qrasterizer.cpp:703-865) without a square cap, antialiased, for
/// a horizontal line (how drawRects hands it a rect) or a vertical one: clipped to the device
/// grown by half the band, a horizontal line turned into a vertical band, and spans whose coverage comes from the 16.16
/// fractional pixel widths and row heights. Each span is blended as blend_color_generic does on
/// RGB16 (rgb16_span).
fn fill_rect(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), mut width: f64, color: u32) {
    if a == b || !(width > 0.0) {
        return;
    }
    let (cw, ch) = (f64::from(pm.width()), f64::from(pm.height()));
    let (mut pa, mut pb) = (a, b);
    let offs = ((b.1 - a.1).abs() * width * 0.5, (b.0 - a.0).abs() * width * 0.5);
    if !clip_line(&mut pa.0, &mut pa.1, &mut pb.0, &mut pb.1, (-offs.0, cw + offs.0, -offs.1, ch + offs.1)) {
        return;
    }
    let w0 = (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2);
    let w = (pa.0 - pb.0).powi(2) + (pa.1 - pb.1).powi(2);
    if w == 0.0 {
        return;
    }
    width *= (w0 / w).sqrt();
    let same = |p: f64, q: f64| ((q - p) * 64.0) as i64 == 0;
    let (mut pa, mut pb, width) = if same(pa.1, pb.1) {
        let x = (pa.0 + pb.0) * 0.5;
        let dy = width * (pb.0 - pa.0).abs() * 0.5;
        ((x, pa.1 - dy), (x, pa.1 + dy), 1.0 / width)
    } else if same(pa.0, pb.0) {
        (pa, pb, width)
    } else {
        return; // rects and border edges are horizontal or vertical
    };
    if pa.1 > pb.1 {
        std::mem::swap(&mut pa, &mut pb);
    }
    let half = 0.5 * width * (pb.1 - pa.1);
    let left = (pa.0 - half).clamp(0.0, cw);
    let right = (pa.0 + half).clamp(0.0, cw);
    pa.1 = pa.1.clamp(0.0, ch);
    pb.1 = pb.1.clamp(0.0, ch);
    if same(left, right) || same(pa.1, pb.1) {
        return;
    }
    const ONE: i64 = 65536;
    let fixed = |v: f64| (v * 65536.0) as i64;
    let (il, ir) = (left as i64, right as i64);
    let lw = (il + 1) * ONE - fixed(left);
    let rw = fixed(right) - ir * ONE;
    // (x, len, coverage in 16.16 of 255)
    let mut spans: Vec<(i64, i64, i64)> = Vec::with_capacity(3);
    if il == ir {
        spans.push((il, 1, if lw == ONE { rw * 255 } else { (rw + lw - ONE) * 255 }));
    } else {
        spans.push((il, if lw == ONE { ir - il } else { 1 }, lw * 255));
        if lw != ONE && ir - il > 1 {
            spans.push((il + 1, ir - il - 1, 255 * ONE));
        }
        if rw != 0 {
            spans.push((ir, 1, rw * 255));
        }
    }
    let (y_pa, y_pb) = (fixed(pa.1), fixed(pb.1));
    let mut y_fp = (pa.1 as i64) * ONE;
    let bottom_fp = (pb.1 as i64) * ONE;
    while y_fp <= bottom_fp {
        let row = (y_fp + ONE).min(y_pb) - y_fp.max(y_pa);
        let py = y_fp >> 16;
        if py > i64::from(pm.height()) - 1 {
            break;
        }
        for &(sx, len, cov) in &spans {
            let c = ((row * cov) >> 16) >> 16;
            if c > 0 && len > 0 {
                for px in sx..sx + len {
                    rgb16_span(pm, px, py, color, c.min(255) as u32);
                }
            }
        }
        y_fp += ONE;
    }
}

/// blend_color_generic on Format_RGB16 (qdrawhelper.cpp:3993-4025): the pixel read as ARGB32
/// (the widened 5-6-5 bits) and stored back truncated to 5-6-5. An opaque colour turns
/// SourceOver into Source, BYTE_MUL(color, coverage) + BYTE_MUL(dest, 255 - coverage); a
/// translucent one stays SourceOver (comp_func_solid_SourceOver): the premultiplied colour
/// (QSpanData::setup's qPremultiply on the QRgba64, then toArgb32), scaled by the coverage when
/// below 255, plus BYTE_MUL(dest, 255 - its alpha). A transparent colour draws nothing.
/// The pixmap keeps the widened value, as reading it back would give.
fn rgb16_span(pm: &mut Pixmap, x: i64, y: i64, color: u32, coverage: u32) {
    if x < 0 || y < 0 || x >= i64::from(pm.width()) || y >= i64::from(pm.height()) {
        return;
    }
    let a = color >> 24;
    if a == 0 {
        return;
    }
    let i = 4 * (y as usize * pm.width() as usize + x as usize);
    let d = &mut pm.data_mut()[i..i + 3];
    let src = [(color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff];
    // The glyphs are drawn in 8 bits and only rounded to 5-6-5 at the end (rgb16), so the
    // pixel is rounded here first, as the RGB16 image would hold it.
    if a == 255 {
        for (k, c) in d.iter_mut().enumerate() {
            let dst = widened(k, *c);
            let v = if coverage == 255 { src[k] } else { byte_mul(src[k], coverage) + byte_mul(dst, 255 - coverage) };
            *c = rgb16_channel(k, v);
        }
        return;
    }
    let pm8 = premultiplied32(color);
    let pm8 = if coverage == 255 { pm8 } else { pm8.map(|c| byte_mul(c, coverage)) };
    for (k, c) in d.iter_mut().enumerate() {
        let v = pm8[k] + byte_mul(widened(k, *c), 255 - pm8[3]);
        *c = rgb16_channel(k, v);
    }
}

/// A QRgb colour as QSpanData::setup keeps it for a solid brush, premultiplied in 16 bits
/// (QRgba64::premultiplied), then QRgba64::toArgb32: [red, green, blue, alpha].
fn premultiplied32(color: u32) -> [u32; 4] {
    let widen = |c: u32| c << 8 | c;
    let a = widen(color >> 24);
    let to8 = |c: u32| {
        let t = c + 128;
        (t - (t >> 8)) >> 8
    };
    let ch = |c: u32| to8(if a == 0xffff { widen(c) } else { mul65535(widen(c), a) });
    [ch((color >> 16) & 0xff), ch((color >> 8) & 0xff), ch(color & 0xff), to8(a)]
}

const BLACK: u32 = 0xff00_0000;

/// BYTE_MUL on one channel, as qPremultiply also computes it: v x a / 255 rounded the way Qt
/// approximates the division.
fn byte_mul(v: u32, a: u32) -> u32 {
    let t = v * a;
    (t + (t >> 8) + 0x80) >> 8
}

/// Channel `k` (0 red, 1 green, 2 blue) of a page pixel as the RGB16 image holds it, widened to
/// 8 bits the way Qt reads it back (convertPixelToRGB32's bit replication).
fn widened(k: usize, c: u8) -> u32 {
    let q = u32::from(c);
    if k == 1 { ((q >> 2) << 2) | (q >> 6) } else { ((q >> 3) << 3) | (q >> 5) }
}

/// An 8-bit channel stored into RGB16 (truncated to 5 or 6 bits) and widened back.
fn rgb16_channel(k: usize, v: u32) -> u8 {
    if k == 1 {
        let g6 = v >> 2;
        ((g6 << 2) | (g6 >> 4)) as u8
    } else {
        let c5 = v >> 3;
        ((c5 << 3) | (c5 >> 2)) as u8
    }
}

/// QCosmeticStroker::drawLine for one line from a fresh stroker (no previous pixel): the rough
/// float clip to the device rect grown by 1 and 2, 26.6 truncation, capAdjust's half pixel at
/// each end when `caps` (any cap but flat), and the horizontal branch of drawLine
/// (qcosmeticstroker.cpp:709-907), with the Dasher when there is a `pattern`. Pixels blend as
/// blend_color_generic does (rgb16_span).
fn cosmetic_hline(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), coverage: i32, caps: bool, color: u32, pattern: &[f64]) {
    let (w, h) = (f64::from(pm.width()), f64::from(pm.height()));
    if a == b {
        // drawPoints: the pixel under the point.
        rgb16_span(pm, a.0.floor() as i64, a.1.floor() as i64, color, coverage as u32);
        return;
    }
    let ((mut x1, mut y1), (mut x2, mut y2)) = (a, b);
    if !clip_line(&mut x1, &mut y1, &mut x2, &mut y2, (-1.0, w + 1.0, -1.0, h + 1.0)) {
        return;
    }
    let f26 = |v: f64| (v * 64.0) as i64;
    let (mut x1, y1, mut x2, mut y2) = (f26(x1), f26(y1), f26(x2), f26(y2));
    let (dx, dy) = ((x2 - x1).abs(), (y2 - y1).abs());
    if dx < dy || dx == 0 {
        return;
    }
    let mut y1 = y1;
    let swapped = x1 > x2;
    if swapped {
        std::mem::swap(&mut x1, &mut x2);
        std::mem::swap(&mut y1, &mut y2);
    }
    let yinc = ((y2 - y1) << 16) / (x2 - x1);
    let mut y = y1 << 10;
    if caps {
        x1 -= 32;
        y -= yinc >> 1;
        x2 += 32;
    }
    let (mut x, xs) = ((x1 + 32) >> 6, (x2 + 32) >> 6);
    let round = if yinc > 0 { 32 } else { 0 };
    if x != xs {
        y += (((x << 6) + round - x1) * yinc) >> 6;
        let mut dasher = Dasher::new(pattern, swapped, x << 6, xs << 6);
        loop {
            if dasher.as_ref().is_none_or(Dasher::on) {
                rgb16_span(pm, x, y >> 16, color, coverage as u32);
            }
            if let Some(d) = &mut dasher {
                d.adjust();
            }
            y += yinc;
            x += 1;
            if x >= xs {
                break;
            }
        }
    }
}

/// The rough clip both QCosmeticStroker::clipLine and qrasterizer.cpp's qClipLine do, on
/// (xmin, xmax, ymin, ymax). False when the line is clipped away.
fn clip_line(x1: &mut f64, y1: &mut f64, x2: &mut f64, y2: &mut f64, (xmin, xmax, ymin, ymax): (f64, f64, f64, f64)) -> bool {
    if !(x1.is_finite() && y1.is_finite() && x2.is_finite() && y2.is_finite()) {
        return false;
    }
    if *x1 < xmin {
        if *x2 <= xmin {
            return false;
        }
        *y1 += (*y2 - *y1) / (*x2 - *x1) * (xmin - *x1);
        *x1 = xmin;
    } else if *x1 > xmax {
        if *x2 >= xmax {
            return false;
        }
        *y1 += (*y2 - *y1) / (*x2 - *x1) * (xmax - *x1);
        *x1 = xmax;
    }
    if *x2 < xmin {
        *y2 += (*y2 - *y1) / (*x2 - *x1) * (xmin - *x2);
        *x2 = xmin;
    } else if *x2 > xmax {
        *y2 += (*y2 - *y1) / (*x2 - *x1) * (xmax - *x2);
        *x2 = xmax;
    }
    if *y1 < ymin {
        if *y2 <= ymin {
            return false;
        }
        *x1 += (*x2 - *x1) / (*y2 - *y1) * (ymin - *y1);
        *y1 = ymin;
    } else if *y1 > ymax {
        if *y2 >= ymax {
            return false;
        }
        *x1 += (*x2 - *x1) / (*y2 - *y1) * (ymax - *y1);
        *y1 = ymax;
    }
    if *y2 < ymin {
        *x2 += (*x2 - *x1) / (*y2 - *y1) * (ymin - *y2);
        *y2 = ymin;
    } else if *y2 > ymax {
        *x2 += (*x2 - *x1) / (*y2 - *y1) * (ymax - *y2);
        *y2 = ymax;
    }
    true
}

/// QRasterizer::rasterizeLine (qrasterizer.cpp:768) for a horizontal line, aliased, with or
/// without a square cap, `width` relative to the line's length, against the device rect.
fn raster_hline(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), mut width: f64, square: bool, color: u32) {
    if a == b || !(width > 0.0) {
        return;
    }
    let (cw, ch) = (f64::from(pm.width()), f64::from(pm.height()));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let cap = if square { 0.5 * width } else { 0.0 };
    let (mut pa, mut pb) = ((a.0 - cap * dx, a.1 - cap * dy), (b.0 + cap * dx, b.1 + cap * dy));
    let offs = (dy.abs() * width * 0.5, dx.abs() * width * 0.5);
    if !clip_line(&mut pa.0, &mut pa.1, &mut pb.0, &mut pb.1, (-offs.0, cw + offs.0, -offs.1, ch + offs.1)) {
        return;
    }
    let w0 = dx * dx + dy * dy;
    let w = (pa.0 - pb.0).powi(2) + (pa.1 - pb.1).powi(2);
    if w == 0.0 {
        return;
    }
    width *= (w0 / w).sqrt();
    let same = |p: f64, q: f64| ((q - p) * 64.0) as i64 == 0;
    if !same(pa.1, pb.1) {
        return; // not horizontal: not a rule
    }
    let x = (pa.0 + pb.0) * 0.5;
    let half = (pb.0 - pa.0).abs() * 0.5;
    let y = pa.1;
    let d = width * half;
    let (mut ta, mut tb) = ((x, y - d), (x, y + d));
    let width = 1.0 / width;
    if ta.1 > tb.1 {
        std::mem::swap(&mut ta, &mut tb);
    }
    let half_w = 0.5 * width * (tb.1 - ta.1);
    let left = (ta.0 - half_w).clamp(0.0, cw);
    let right = (ta.0 + half_w).clamp(0.0, cw);
    let top = ta.1.clamp(0.0, ch);
    let bottom = tb.1.clamp(0.0, ch);
    if same(left, right) || same(top, bottom) {
        return;
    }
    let i_top = (top + 0.5) as i64;
    let i_bottom = if bottom < 0.5 { -1 } else { (bottom - 0.5) as i64 };
    let i_left = (left + 0.5) as i64;
    let i_right = if right < 0.5 { -1 } else { (right - 0.5) as i64 };
    for py in i_top..=i_bottom {
        for px in i_left..=i_right {
            rgb16_span(pm, px, py, color, 255);
        }
    }
}

/// What QTextImageHandler's getAs draws when the resource gives no image: Qt's
/// `:/qt-project.org/styles/commonstyle/images/file-16.png`, which Qt6Widgets.dll carries and the
/// app loads (client/assets/qt/README.md).
fn missing_image() -> image::RgbaImage {
    image::load_from_memory(include_bytes!("../../assets/qt/file-16.png")).expect("Qt's file-16.png").to_rgba8()
}

/// QPainter::drawImage(rect, image, image.rect()) on the app's page painter, which has no
/// SmoothPixmapTransform and no Antialiasing (FUN_140715d50 sets no render hint): an empty rect
/// draws nothing; otherwise QRasterPaintEngine::drawImage (qpaintengine_raster.cpp:2196) fills
/// the device rect with its edges rounded (fillRect_normalized under a scale, the aliased
/// rasterizer under a translation) from a nearest-neighbour texture, source over.
/// fetchTransformed_fetcher (qdrawhelper.cpp) samples it in 16.16 fixed point: per row, from the
/// span's first pixel centre, fx = int((m11 * cx + dx) * 65536) stepped by int(m11 * 65536),
/// the source pixel fx >> 16 clamped to the image; the matrix is the inverse of
/// translate(1/65536) * painter matrix * translate(rect) * scale(rect / image) (setupMatrix,
/// qpaintengine_raster.cpp:4638). `r` is the rect in document units relative to the page top,
/// `k` the painter's scale and `offset` its translation before the scale, in pixels.
///
/// The app draws on its DocumentWorker's thread, so QTextImageHandler::drawObject hands the
/// painter the decoded QImage as it is (its QImage branch, qtextimagehandler.cpp:164-166), not a
/// QPixmap: a PNG with alpha stays Format_ARGB32, which has no qScaleFunctions or qBlendFunctions
/// entry on RGB16 either, so it takes the same texture path as an opaque image. The span's
/// pixels go through blend_src_generic: the source fetched to ARGB32_Premultiplied (qPremultiply),
/// the RGB16 destination widened to ARGB32, comp_func_SourceOver (the source where its alpha is
/// 255, nothing where it is 0, else s + BYTE_MUL(d, 255 - alpha)), and stored back as RGB16.
fn draw_image(pm: &mut Pixmap, img: &image::RgbaImage, r: (f64, f64, f64, f64), k: f64, offset: (f64, f64)) {
    let (rx, ry, rw, rh) = r;
    if rw <= 0.0 || rh <= 0.0 || img.width() == 0 || img.height() == 0 {
        return;
    }
    let (iw, ih) = (img.width() as i64, img.height() as i64);
    // The device rect, edges rounded (qRound).
    let round = |v: f64| (v + 0.5).floor() as i64;
    let (ox, oy) = offset;
    let (x1, y1, x2, y2) = (round(rx * k - ox), round(ry * k - oy), round((rx + rw) * k - ox), round((ry + rh) * k - oy));
    // QTransform arithmetic as Qt does it: the painter's scale(k) and translate, then
    // translate(rect) (m31 += x * m11) and scale(rect / image), then the 1/65536 delta product
    // and the TxScale inverse.
    let (m11, m22) = (k * (rw / iw as f64), k * (rh / ih as f64));
    let (dx, dy) = (rx * k - ox, ry * k - oy);
    let (dx, dy) = ((1.0 / 65536.0) * m11 + dx, (1.0 / 65536.0) * m22 + dy);
    let (i11, i22) = (1.0 / m11, 1.0 / m22);
    let (idx, idy) = (-dx * i11, -dy * i22);
    let (pw, ph) = (i64::from(pm.width()), i64::from(pm.height()));
    let (sx0, sx1) = (x1.max(0), x2.min(pw));
    if sx0 >= sx1 {
        return;
    }
    let fdx = (i11 * 65536.0) as i32;
    let stride = pm.width() as usize;
    let data = pm.data_mut();
    for py in y1.max(0)..y2.min(ph) {
        let fy = ((i22 * (py as f64 + 0.5) + idy) * 65536.0) as i32;
        let sy = i64::from(fy >> 16).clamp(0, ih - 1) as u32;
        let mut fx = ((i11 * (sx0 as f64 + 0.5) + idx) * 65536.0) as i32;
        for px in sx0..sx1 {
            let sx = i64::from(fx >> 16).clamp(0, iw - 1) as u32;
            fx = fx.wrapping_add(fdx);
            let s = img.get_pixel(sx, sy).0;
            let d = &mut data[4 * (py as usize * stride + px as usize)..][..4];
            let a = u32::from(s[3]);
            if a == 0 {
                continue;
            }
            for c in 0..3 {
                let v = if a == 255 { u32::from(s[c]) } else { byte_mul(u32::from(s[c]), a) + byte_mul(widened(c, d[c]), 255 - a) };
                d[c] = rgb16_channel(c, v);
            }
        }
    }
}

/// QRasterPaintEngine::shouldDrawCachedGlyphs for a DirectWrite engine: the font database
/// registers every face smoothly scalable (qwindowsdirectwritefontdatabase.cpp:511-513), so the
/// glyph cache is used only while pixelSize^2 x |det(matrix)| <= 64^2
/// (QPaintEngineEx::shouldDrawCachedGlyphs, qpaintengineex.cpp:1083-1096, QT_MAX_CACHED_GLYPH_SIZE
/// 64). At scale 1 that sends a 76 px h1 to the path route.
fn cached(pixel_size: f64, k: f64) -> bool {
    pixel_size * pixel_size * (k * k) <= 64.0 * 64.0
}

/// Where QRasterPaintEngine::drawCachedGlyphs puts a glyph (qpaintengine_raster.cpp:2838-2843):
/// the baseline rounded to a whole pixel (no vertical subpixel positioning), x floored, and the
/// glyph rendered at QFontEngine::subPixelPositionFor's fraction (qfontengine.cpp:874-892): the
/// position's fraction plus 1/64, floored to a multiple of 1/count. `count` 0 or 1 means no
/// subpixel positions.
fn pixel_origin(x: f64, y: f64, count: u32) -> (f64, f64) {
    let fx = qtext::fixed::Fixed::from_real(x);
    let mut ox = fx.floor().to_real();
    if count > 1 && fx.0 != 0 {
        // In QFixed's 1/64 units: v = fraction + fromFixed(1); (v * count).floor() / QFixed(count).
        let v = fx.0 - fx.floor().0 + 1;
        ox += f64::from(((v * count as i32) & !63) / count as i32) / 64.0;
    }
    (ox, qtext::fixed::Fixed::from_real(y).round().to_real())
}

/// QFontEngine::m_subPixelPositionCount as QTextureGlyphCache::calculateSubPixelPositionCount
/// finds it: how many distinct images the rasteriser gives a glyph at 12 offsets. That depends on
/// DirectWrite's output, so it is measured against the oracle (RMCLIENT_EPUB_SUBPIXEL overrides).
fn subpixel_count() -> u32 {
    std::env::var("RMCLIENT_EPUB_SUBPIXEL").ok().and_then(|v| v.parse().ok()).unwrap_or(1)
}

/// A face's glyph outlines as Wine's DirectWrite rasterises them for the oracle: loaded with
/// FreeType's default flags at the engine's whole pixel size (proton-wine dlls/dwrite/
/// freetype.c:93-107, 689), so hinted with the TrueType bytecode for a smooth target, which
/// FreeType's v40 interpreter applies vertically only. skrifa's hinter is FreeType-compatible.
/// On Windows, DirectWrite's default grid fit follows the font's gasp table, which turns it on
/// for EB Garamond at every size (inferred; docs/epub-port.md section 2.2).
struct Outlines<'a> {
    glyphs: skrifa::outline::OutlineGlyphCollection<'a>,
    hinting: Option<skrifa::outline::HintingInstance>,
    size: skrifa::instance::Size,
    /// DWRITE_FONT_SIMULATIONS_BOLD on this engine: the strength to embolden by (embolden.rs).
    bold: Option<i64>,
}

impl<'a> Outlines<'a> {
    fn new(engine: &'a qtext::font::Engine) -> Option<Outlines<'a>> {
        use skrifa::MetadataProvider as _;
        let font = skrifa::FontRef::from_index(engine.face.data(), engine.face.index()).ok()?;
        let glyphs = font.outline_glyphs();
        let size = skrifa::instance::Size::new(engine.pixel_size as f32);
        let hinting = skrifa::outline::HintingInstance::new(&glyphs, size, skrifa::instance::LocationRef::default(), skrifa::outline::Target::default()).ok();
        let bold = engine.bold_simulation.then(|| super::embolden::strength(engine.pixel_size));
        Some(Outlines { glyphs, hinting, size, bold })
    }

    /// The glyph's outline in pixels, y down, origin on the baseline; emboldened as Wine does
    /// when the engine simulates bold.
    fn path(&self, id: u16) -> Option<tiny_skia::Path> {
        use skrifa::outline::DrawSettings;
        let glyph = self.glyphs.get(skrifa::GlyphId::new(u32::from(id)))?;
        let mut pen = Pen(PathBuilder::new());
        let settings = match &self.hinting {
            Some(h) => DrawSettings::hinted(h, false),
            None => DrawSettings::unhinted(self.size, skrifa::instance::LocationRef::default()),
        };
        if let Some(strength) = self.bold {
            let mut raw = super::embolden::RawPen::default();
            glyph.draw(settings, &mut raw).ok()?;
            let mut o = raw.finish();
            super::embolden::embolden_xy(&mut o, strength, 0);
            return super::embolden::to_path(&o);
        }
        glyph.draw(settings, &mut pen).ok()?;
        pen.0.finish()
    }
}

/// skrifa's pen into a tiny-skia path, flipping y (font units point up).
struct Pen(PathBuilder);

impl skrifa::outline::OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, -y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(cx0, -cy0, x, -y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to(cx0, -cy0, cx1, -cy1, x, -y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// Format_RGB16's 5-6-5 bits, read back the way Qt widens them (qt_conv16ToRgb: the top bits
/// repeated into the low ones).
fn rgb16(pm: &mut Pixmap) {
    for px in pm.data_mut().chunks_exact_mut(4) {
        let (r, g, b) = (px[0] >> 3, px[1] >> 2, px[2] >> 3);
        px[0] = (r << 3) | (r >> 2);
        px[1] = (g << 2) | (g >> 4);
        px[2] = (b << 3) | (b >> 2);
        px[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark(pm: &Pixmap) -> Vec<(u32, u32, u8)> {
        let w = pm.width();
        pm.data().chunks_exact(4).enumerate().filter(|(_, p)| p[0] < 255).map(|(i, p)| (i as u32 % w, i as u32 / w, p[0])).collect()
    }

    #[test]
    fn a_flat_capped_line_has_no_half_pixel_ends() {
        // x from 2 to 6 at y 10.5: columns 2 to 5 without caps, 2 to 6 with them.
        for (caps, n) in [(false, 4), (true, 5)] {
            let mut pm = Pixmap::new(10, 20).unwrap();
            pm.fill(tiny_skia::Color::WHITE);
            cosmetic_hline(&mut pm, (2.0, 10.5), (6.0, 10.5), 255, caps, BLACK, &[]);
            assert_eq!(dark(&pm), (2..2 + n).map(|x| (x, 10, 0)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_background_fills_its_rounded_rect() {
        let mut pm = Pixmap::new(10, 10).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        // (1.4, 2.5) to (3.5, 4.4): qRound gives x 1..4 and y 3..4.
        fill_aligned(&mut pm, (1.4, 2.5), (3.5, 4.4), BLACK);
        assert_eq!(dark(&pm), vec![(1, 3, 0), (2, 3, 0), (3, 3, 0)]);
    }

    #[test]
    fn a_glyph_blend_cancels_on_white_and_thickens_light_text_on_dark() {
        // A box covering pixel 0 fully and pixel 1 by half. On white, black text at half
        // coverage lands near the plain blend (128): the alpha map's gamma and the linear blend
        // cancel. White on black at half coverage comes out near 255 x 0.798^(1/2.31) = 231.
        let half = {
            let mut pb = tiny_skia::PathBuilder::new();
            pb.push_rect(tiny_skia::Rect::from_xywh(0.0, 0.0, 1.5, 2.0).unwrap());
            pb.finish().unwrap()
        };
        let mut on_white = Pixmap::new(3, 2).unwrap();
        on_white.fill(tiny_skia::Color::WHITE);
        blend_glyph(&mut on_white, &half, Transform::identity(), BLACK);
        assert_eq!(on_white.pixel(0, 0).unwrap().red(), 0);
        let g = on_white.pixel(1, 0).unwrap().green();
        assert!((120..=136).contains(&g), "{g}");
        assert_eq!(on_white.pixel(2, 0).unwrap().red(), 255);
        let mut on_black = Pixmap::new(3, 2).unwrap();
        on_black.fill(tiny_skia::Color::BLACK);
        blend_glyph(&mut on_black, &half, Transform::identity(), 0xffff_ffff);
        let g = on_black.pixel(1, 0).unwrap().green();
        assert!((222..=240).contains(&g), "{g}");
        assert_eq!(on_black.pixel(0, 0).unwrap().green(), 255);
    }

    #[test]
    fn an_image_is_point_sampled_in_16_16_fixed_point_over_its_rounded_rect() {
        // Three source columns stretched over 10 pixels starting at x = 0.4 (rounded to 0):
        // fx starts at int((0.3 * 0.5 - (0.4 + 1/65536 * 10/3) * 0.3) * 65536) and steps by
        // int(0.3 * 65536).
        let img = image::RgbaImage::from_fn(3, 1, |x, _| image::Rgba([[255, 0, 0], [0, 255, 0], [0, 0, 255]][x as usize].map(|c| c as u8).into_iter().chain([255]).collect::<Vec<_>>().try_into().unwrap()));
        let mut pm = Pixmap::new(12, 2).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        draw_image(&mut pm, &img, (0.4, 0.0, 10.0, 1.0), 1.0, (0.0, 0.0));
        let row: Vec<u8> = (0..12).map(|x| pm.pixel(x, 0).unwrap()).map(|p| if p.red() == 255 && p.green() == 255 { 9 } else if p.red() == 255 { 0 } else if p.green() == 255 { 1 } else { 2 }).collect();
        assert_eq!(row, [0, 0, 0, 0, 1, 1, 1, 2, 2, 2, 9, 9]);
        assert!((0..12).all(|x| pm.pixel(x, 1).unwrap().red() == 255 && pm.pixel(x, 1).unwrap().blue() == 255));
        // An empty rect draws nothing.
        let mut empty = Pixmap::new(4, 4).unwrap();
        draw_image(&mut empty, &img, (0.0, 0.0, 0.0, 4.0), 1.0, (0.0, 0.0));
        assert!(empty.data().iter().all(|&b| b == 0));
    }
}
