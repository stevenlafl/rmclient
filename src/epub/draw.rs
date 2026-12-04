//! One page of a laid-out EPUB chapter as the app draws it (docs/traces/epub.md section 6): a
//! QImage in Format_RGB16 at the page size, filled white, the document layout drawn with the
//! page's band as the clip. Glyph placement is qtext::paint's (checked glyph by glyph against
//! the app's Qt, client/qtext/README.md); the pixels come from the same font files' hinted
//! outlines through tiny-skia, so they are close to Qt's DirectWrite rendering, not identical.
//!
//! Drawn: text, in black. Not yet: text colours and decorations, backgrounds, list markers,
//! rules and table borders, images, right-to-left blocks, DirectWrite's bold and oblique
//! simulations. Lines qtext::paint refuses come back as an error.

use anyhow::{Result, anyhow};
use qtext::document::Document;
use qtext::fontdb::FontDb;
use qtext::layout::DocumentLayout;
use std::collections::HashMap;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

/// Page `page` of the chapter, as an RGBA pixmap of the page size.
pub fn page(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32) -> Result<Pixmap> {
    page_at(doc, layout, db, page, (doc.page_width.round() as u32, doc.page_height.round() as u32))
}

/// Page `page` drawn into an image of `size`, as FUN_140715d50 does for a target size: the
/// painter scaled by size.height / pageHeight about the page's top left (no offset; the
/// thumbnail and a fitted page pass none).
pub fn page_at(doc: &Document, layout: &DocumentLayout, db: &FontDb, page: i32, size: (u32, u32)) -> Result<Pixmap> {
    let (w, h) = size;
    let mut pm = Pixmap::new(w, h).ok_or_else(|| anyhow!("page size {w}x{h}"))?;
    pm.fill(tiny_skia::Color::WHITE);
    let runs = qtext::paint::page_runs(doc, layout, page).map_err(|e| anyhow!("page {page}: not drawn yet: {e:?}"))?;
    let top = page as f64 * doc.page_height;
    let k = f64::from(h) / doc.page_height;
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    paint.anti_alias = true;
    // Per engine: the face's outlines and a hinting instance at the engine's pixel size.
    let mut faces: HashMap<usize, Option<Outlines>> = HashMap::new();
    for run in &runs {
        for g in &run.glyphs {
            let Some(e) = db.multi_engine(run.font, (g.id >> 24) as usize) else { continue };
            let engine = db.engine(e);
            let Some(o) = faces.entry(e).or_insert_with(|| Outlines::new(engine)) else { continue };
            let Some(path) = o.path((g.id & 0xff_ffff) as u16) else { continue };
            let t = if cached(engine.pixel_size, k) {
                // getGlyphPositions maps each position through the painter's matrix and truncates
                // it to 26.6 (qfontengine.cpp:358-366); the glyph image is the outline under the
                // same matrix (Wine: FT_Glyph_Transform, freetype.c:695-703).
                let dx = qtext::fixed::Fixed::from_real(g.x * k).to_real();
                let dy = qtext::fixed::Fixed::from_real((g.y - top) * k).to_real();
                let (x, y) = pixel_origin(dx, dy, if engine.supports_sub_pixel_positions() { subpixel_count() } else { 0 });
                Transform::from_scale(k as f32, k as f32).post_translate(x as f32, y as f32)
            } else {
                // QPaintEngineEx::drawStaticTextItem: the glyphs' outlines at their exact positions
                // (GetGlyphRunOutline at the pixel size; Wine hints it the same way,
                // freetype.c:443-470) as one antialiased path under the matrix.
                Transform::from_translate(g.x as f32, (g.y - top) as f32).post_scale(k as f32, k as f32)
            };
            pm.fill_path(&path, &paint, FillRule::Winding, t, None);
        }
    }
    rgb16(&mut pm);
    Ok(pm)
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
}

impl<'a> Outlines<'a> {
    fn new(engine: &'a qtext::font::Engine) -> Option<Outlines<'a>> {
        use skrifa::MetadataProvider as _;
        let font = skrifa::FontRef::from_index(engine.face.data(), engine.face.index()).ok()?;
        let glyphs = font.outline_glyphs();
        let size = skrifa::instance::Size::new(engine.pixel_size as f32);
        let hinting = skrifa::outline::HintingInstance::new(&glyphs, size, skrifa::instance::LocationRef::default(), skrifa::outline::Target::default()).ok();
        Some(Outlines { glyphs, hinting, size })
    }

    /// The glyph's outline in pixels, y down, origin on the baseline.
    fn path(&self, id: u16) -> Option<tiny_skia::Path> {
        use skrifa::outline::DrawSettings;
        let glyph = self.glyphs.get(skrifa::GlyphId::new(u32::from(id)))?;
        let mut pen = Pen(PathBuilder::new());
        let settings = match &self.hinting {
            Some(h) => DrawSettings::hinted(h, false),
            None => DrawSettings::unhinted(self.size, skrifa::instance::LocationRef::default()),
        };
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
