//! One page of a laid-out EPUB chapter as the app draws it (docs/traces/epub.md section 6): a
//! QImage in Format_RGB16 at the page size, filled white, the document layout drawn with the
//! page's band as the clip. Glyph placement is qtext::paint's (checked glyph by glyph against
//! the app's Qt, client/qtext/README.md); the pixels come from the same font files' outlines
//! through tiny-skia, so they are close to Qt's DirectWrite rendering, not identical.
//!
//! Drawn: text, in black. Not yet: text colours and decorations, backgrounds, list markers,
//! rules and table borders, images, right-to-left blocks, DirectWrite's bold simulation, glyph
//! offsets from shaping (mark positioning). Lines qtext::paint refuses come back as an error.

use anyhow::{Result, anyhow};
use qtext::document::Document;
use qtext::fontdb::FontDb;
use qtext::layout::DocumentLayout;
use std::collections::HashMap;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

/// Page `page` of the chapter, as an RGBA pixmap of the page size.
pub fn page(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32) -> Result<Pixmap> {
    let (w, h) = (doc.page_width.round() as u32, doc.page_height.round() as u32);
    let mut pm = Pixmap::new(w, h).ok_or_else(|| anyhow!("page size {w}x{h}"))?;
    pm.fill(tiny_skia::Color::WHITE);
    let runs = qtext::paint::page_runs(doc, layout, page).map_err(|e| anyhow!("page {page}: not drawn yet: {e:?}"))?;
    let top = page as f64 * doc.page_height;
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    paint.anti_alias = true;
    let mut faces: HashMap<usize, Option<ab_glyph::FontRef>> = HashMap::new();
    for run in &runs {
        for g in &run.glyphs {
            let Some(e) = db.multi_engine(run.font, (g.id >> 24) as usize) else { continue };
            let engine = db.engine(e);
            let face = &engine.face;
            let Some(outlines) = faces.entry(e).or_insert_with(|| ab_glyph::FontRef::try_from_slice_and_index(face.data(), face.index()).ok()) else {
                continue;
            };
            let k = (engine.pixel_size / f64::from(face.upem)) as f32;
            if let Some(path) = glyph_path(outlines, (g.id & 0xff_ffff) as u16, k) {
                let (x, y) = pixel_origin(g.x, g.y - top, if engine.supports_sub_pixel_positions() { subpixel_count() } else { 0 });
                let t = Transform::from_translate(x as f32, y as f32);
                pm.fill_path(&path, &paint, FillRule::Winding, t, None);
            }
        }
    }
    rgb16(&mut pm);
    Ok(pm)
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

/// The glyph's outline scaled by `k` (pixels per font unit), y down, origin on the baseline.
fn glyph_path(f: &ab_glyph::FontRef, id: u16, k: f32) -> Option<tiny_skia::Path> {
    use ab_glyph::{Font as _, OutlineCurve as C};
    let o = f.outline(ab_glyph::GlyphId(id))?;
    let p = |q: ab_glyph::Point| (q.x * k, -q.y * k);
    let mut b = PathBuilder::new();
    let mut last: Option<(f32, f32)> = None;
    for c in &o.curves {
        let start = match c {
            C::Line(a, _) | C::Quad(a, _, _) | C::Cubic(a, _, _, _) => p(*a),
        };
        if last != Some(start) {
            if last.is_some() {
                b.close();
            }
            b.move_to(start.0, start.1);
        }
        let end = match c {
            C::Line(_, e) => {
                let e = p(*e);
                b.line_to(e.0, e.1);
                e
            }
            C::Quad(_, c1, e) => {
                let (c1, e) = (p(*c1), p(*e));
                b.quad_to(c1.0, c1.1, e.0, e.1);
                e
            }
            C::Cubic(_, c1, c2, e) => {
                let (c1, c2, e) = (p(*c1), p(*c2), p(*e));
                b.cubic_to(c1.0, c1.1, c2.0, c2.1, e.0, e.1);
                e
            }
        };
        last = Some(end);
    }
    if last.is_some() {
        b.close();
    }
    b.finish()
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
