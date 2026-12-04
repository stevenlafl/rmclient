//! One page of a laid-out EPUB chapter as the app draws it (docs/traces/epub.md section 6): a
//! QImage in Format_RGB16 at the page size, filled white, the document layout drawn with the
//! page's band as the clip. Glyph placement is qtext::paint's (checked glyph by glyph against
//! the app's Qt, client/qtext/README.md); the pixels come from the same font files' hinted
//! outlines through tiny-skia, so they are close to Qt's DirectWrite rendering, not identical.
//!
//! Drawn: text, in black, images, horizontal rules, list markers and table borders (solid,
//! inset and outset, without border-collapse). Not yet: text colours and decorations,
//! backgrounds, collapsed and per-cell table borders, right-to-left blocks, DirectWrite's oblique simulation.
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
/// top left and the page size at the view scale (document-open.md section 1, the tile job).
#[allow(clippy::too_many_arguments)]
pub fn page_into(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32, size: (u32, u32), offset: (f64, f64), target_h: f64, images: Images) -> Result<Pixmap> {
    let (w, h) = size;
    let mut pm = Pixmap::new(w, h).ok_or_else(|| anyhow!("page size {w}x{h}"))?;
    pm.fill(tiny_skia::Color::WHITE);
    let parts = qtext::paint::page(doc, layout, page).map_err(|e| anyhow!("page {page}: not drawn yet: {e:?}"))?;
    let top = page as f64 * doc.page_height;
    let k = target_h / doc.page_height;
    let (ox, oy) = offset;
    for f in &parts.fills {
        // QRasterPaintEngine::drawRects (qpaintengine_raster.cpp:1490-1513): the rect as a line
        // from the middle of its left edge to the middle of its right edge, width h / w of it.
        let (x, y, w, h) = f.rect;
        let map = |px: f64, py: f64| (px * k - ox, (py - top) * k - oy);
        fill_rect(&mut pm, map(x, y + h * 0.5), map(x + w, y + h * 0.5), h / w, f.color);
    }
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    paint.anti_alias = true;
    // Per engine: the face's outlines and a hinting instance at the engine's pixel size.
    let mut faces: HashMap<usize, Option<Outlines>> = HashMap::new();
    for run in &parts.runs {
        for g in &run.glyphs {
            let Some(e) = db.multi_engine(run.font, (g.id >> 24) as usize) else { continue };
            let engine = db.engine(e);
            let Some(o) = faces.entry(e).or_insert_with(|| Outlines::new(engine)) else { continue };
            let Some(path) = o.path((g.id & 0xff_ffff) as u16) else { continue };
            let t = if cached(engine.pixel_size, k) {
                // getGlyphPositions maps each position through the painter's matrix and truncates
                // it to 26.6 (qfontengine.cpp:358-366); the glyph image is the outline under the
                // same matrix (Wine: FT_Glyph_Transform, freetype.c:695-703).
                let dx = qtext::fixed::Fixed::from_real(g.x * k - ox).to_real();
                let dy = qtext::fixed::Fixed::from_real((g.y - top) * k - oy).to_real();
                let (x, y) = pixel_origin(dx, dy, if engine.supports_sub_pixel_positions() { subpixel_count() } else { 0 });
                Transform::from_scale(k as f32, k as f32).post_translate(x as f32, y as f32)
            } else {
                // QPaintEngineEx::drawStaticTextItem: the glyphs' outlines at their exact positions
                // (GetGlyphRunOutline at the pixel size; Wine hints it the same way,
                // freetype.c:443-470) as one antialiased path under the matrix.
                Transform::from_translate(g.x as f32, (g.y - top) as f32).post_scale(k as f32, k as f32).post_translate(-ox as f32, -oy as f32)
            };
            pm.fill_path(&path, &paint, FillRule::Winding, t, None);
        }
    }
    for im in &parts.images {
        let (x, y, w, h) = im.rect;
        let img = images(&im.name).map_err(|e| anyhow!("page {page}: not drawn yet: {e:#}"))?.unwrap_or_else(missing_image);
        draw_image(&mut pm, &img, (x, y - top, w, h), k, offset);
    }
    for bullet in &parts.bullets {
        draw_bullet(&mut pm, bullet, k, (ox, oy), top);
    }
    for r in &parts.rules {
        draw_rule(&mut pm, (r.x1 * k - ox, (r.y - top) * k - oy), (r.x2 * k - ox, (r.y - top) * k - oy), k);
    }
    rgb16(&mut pm);
    Ok(pm)
}

/// drawListItem's bullets on a painter with Antialiasing set, in black: fillRect for a square,
/// drawEllipse with a cosmetic pen and no brush for a circle, drawEllipse with the pen's brush
/// and no pen for a disc. APPROX: tiny-skia's antialiased fill and hairline stand in for Qt's
/// gray rasterizer and antialiased cosmetic stroker, and its oval for Qt's four-curve ellipse,
/// so edge pixels are close, not identical.
fn draw_bullet(pm: &mut Pixmap, b: &qtext::paint::Bullet, k: f64, (ox, oy): (f64, f64), top: f64) {
    use qtext::paint::Bullet;
    let (r, fill) = match *b {
        Bullet::Square(x, y, w, h) => ((x, y, w, h), Some(false)),
        Bullet::Circle(x, y, w, h) => ((x, y, w, h), None),
        Bullet::Disc(x, y, w, h) => ((x, y, w, h), Some(true)),
    };
    let dev = |x: f64, y: f64| ((x * k - ox) as f32, ((y - top) * k - oy) as f32);
    let (x0, y0) = dev(r.0, r.1);
    let (x1, y1) = dev(r.0 + r.2, r.1 + r.3);
    let Some(rect) = tiny_skia::Rect::from_ltrb(x0, y0, x1, y1) else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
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
        cosmetic_hline(pm, a, b, (255 * opacity) >> 8);
    } else {
        raster_hline(pm, a, b, k / ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt());
    }
}

/// QRasterizer::rasterizeLine (qrasterizer.cpp:703-865) without a square cap, antialiased, for
/// a horizontal line, which is how drawRects hands it a rect: clipped to the device grown by
/// half the band, turned into a vertical band, and spans whose coverage comes from the 16.16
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
    if !same(pa.1, pb.1) {
        return; // only rects reach here, so the line is horizontal
    }
    let x = (pa.0 + pb.0) * 0.5;
    let dy = width * (pb.0 - pa.0).abs() * 0.5;
    let (y, width) = (pa.1, 1.0 / width);
    let (mut pa, mut pb) = ((x, y - dy), (x, y + dy));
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

/// blend_color_generic on Format_RGB16 for an opaque colour (qdrawhelper.cpp:3993-4025): the
/// pixel read as ARGB32 (the widened 5-6-5 bits), comp_func_solid_Source's
/// BYTE_MUL(color, coverage) + BYTE_MUL(dest, 255 - coverage), stored back truncated to 5-6-5.
/// The pixmap keeps the widened value, as reading it back would give.
fn rgb16_span(pm: &mut Pixmap, x: i64, y: i64, color: u32, coverage: u32) {
    if x < 0 || y < 0 || x >= i64::from(pm.width()) || y >= i64::from(pm.height()) {
        return;
    }
    let i = 4 * (y as usize * pm.width() as usize + x as usize);
    let d = &mut pm.data_mut()[i..i + 3];
    let byte_mul = |v: u32, a: u32| {
        let t = v * a;
        (t + (t >> 8) + 0x80) >> 8
    };
    let src = [(color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff];
    for (k, c) in d.iter_mut().enumerate() {
        let v = if coverage == 255 { src[k] } else { byte_mul(src[k], coverage) + byte_mul(u32::from(*c), 255 - coverage) };
        *c = match k {
            1 => {
                let g6 = v >> 2;
                ((g6 << 2) | (g6 >> 4)) as u8
            }
            _ => {
                let c5 = v >> 3;
                ((c5 << 3) | (c5 >> 2)) as u8
            }
        };
    }
}

fn blend_black(pm: &mut Pixmap, x: i64, y: i64, coverage: i32) {
    if x < 0 || y < 0 || x >= i64::from(pm.width()) || y >= i64::from(pm.height()) {
        return;
    }
    let i = 4 * (y as usize * pm.width() as usize + x as usize);
    let d = &mut pm.data_mut()[i..i + 3];
    for c in d {
        *c = ((u32::from(*c) * (255 - coverage as u32) + 127) / 255) as u8;
    }
}

/// QCosmeticStroker::drawLine for one line from a fresh stroker (no previous pixel, both caps):
/// the rough float clip to the device rect grown by 1 and 2, 26.6 truncation, capAdjust's half
/// pixel at each end, and the horizontal branch of drawLine (qcosmeticstroker.cpp:709-907).
fn cosmetic_hline(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), coverage: i32) {
    let (w, h) = (f64::from(pm.width()), f64::from(pm.height()));
    if a == b {
        // drawPoints: the pixel under the point.
        blend_black(pm, a.0.floor() as i64, a.1.floor() as i64, coverage);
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
    if x1 > x2 {
        std::mem::swap(&mut x1, &mut x2);
        std::mem::swap(&mut y1, &mut y2);
    }
    let yinc = ((y2 - y1) << 16) / (x2 - x1);
    let mut y = y1 << 10;
    x1 -= 32;
    y -= yinc >> 1;
    x2 += 32;
    let (mut x, xs) = ((x1 + 32) >> 6, (x2 + 32) >> 6);
    let round = if yinc > 0 { 32 } else { 0 };
    if x != xs {
        y += (((x << 6) + round - x1) * yinc) >> 6;
        loop {
            blend_black(pm, x, y >> 16, coverage);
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

/// QRasterizer::rasterizeLine (qrasterizer.cpp:768) for a horizontal line, aliased, square cap,
/// `width` relative to the line's length, against the device rect.
fn raster_hline(pm: &mut Pixmap, a: (f64, f64), b: (f64, f64), mut width: f64) {
    if a == b || !(width > 0.0) {
        return;
    }
    let (cw, ch) = (f64::from(pm.width()), f64::from(pm.height()));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut pa, mut pb) = ((a.0 - 0.5 * width * dx, a.1 - 0.5 * width * dy), (b.0 + 0.5 * width * dx, b.1 + 0.5 * width * dy));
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
            blend_black(pm, px, py, 255);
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
/// APPROX: a source with alpha goes through qt_scale_image_argb32_on_rgb16, whose sampling and
/// RGB16 blend are not copied (the blend here is 8-bit, before the RGB16 rounding).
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
            for c in 0..3 {
                d[c] = ((u32::from(s[c]) * a + u32::from(d[c]) * (255 - a) + 127) / 255) as u8;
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
