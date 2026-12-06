//! An imported book's pages as the worker's EPubRenderer draws them (renderToImage, slot 0x70:
//! FUN_14058f980 -> FUN_1406ebd00, docs/traces/epub.md section 4): the page found through the
//! book's index, its fragment laid out in the renderer's context, and that page's band drawn
//! into the requested size.

use super::{book, draw, fallback, index, matcher, rebuild};
use anyhow::{Context, Result, anyhow};
use qtext::fontdb::{FontDb, FreeReport};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The fonts a book is laid out with on this machine: the app's own from its extracted
/// resources, the Windows fonts folder the user named (settings), and last the embedded free
/// fonts (fallback.rs, a UX-FIX), which every database `make` builds shares one report of.
#[derive(Clone)]
pub struct Fonts {
    pub make: Arc<dyn Fn() -> std::io::Result<FontDb> + Send + Sync>,
    pub report: Arc<Mutex<FreeReport>>,
    /// Whether a Windows fonts folder is set.
    pub windows_fonts: bool,
}

impl Fonts {
    pub fn new(qrc: PathBuf, windows_fonts: Option<PathBuf>) -> Fonts {
        let report: Arc<Mutex<FreeReport>> = Default::default();
        let (r, set) = (report.clone(), windows_fonts.is_some());
        let make = move || {
            let mut db = FontDb::app_fonts(&qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine)?;
            if let Some(d) = &windows_fonts {
                db.add_system_dir(d)?;
            }
            Ok(db.with_free(fallback::fonts(), r.clone()))
        };
        Fonts { make: Arc::new(make), report, windows_fonts: set }
    }

    /// Hands what the free fonts were used for so far to fallback::report, for document `id`.
    pub fn report(&self, id: &str, name: &str) {
        let r = self.report.lock().unwrap_or_else(|e| e.into_inner()).clone();
        fallback::report(id, name, &r, self.windows_fonts);
    }

    /// `make` as EpubContext keeps it.
    pub fn boxed(&self) -> Box<dyn Fn() -> std::io::Result<FontDb> + Send> {
        let m = self.make.clone();
        Box::new(move || m())
    }
}

/// Fonts as import and the renderer use them, with the Windows fonts folder (the system's on
/// Windows, else the one from settings: store::windows_fonts_dir).
pub fn app_fonts() -> Result<Fonts> {
    let qrc = crate::text::resources_dir().ok_or_else(|| anyhow!("no app fonts to lay the book out with"))?;
    Ok(Fonts::new(qrc, crate::store::windows_fonts_dir()))
}

/// The name a book's notices and warnings use: its title, else its id.
pub fn book_name(book: &book::Book, id: &str) -> String {
    book.metadata.get("title").filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| id.to_string())
}

/// A document's EPubRenderer: the book, its index and the context that draws, and the fragment
/// loaded last (context +0x118/+0x120: loadFragment keeps one).
struct Renderer {
    book: book::Book,
    index: index::Index,
    ctx: rebuild::EpubContext,
    loaded: Option<(String, Option<rebuild::Display>)>,
    fonts: Fonts,
}

/// One renderer per document for the life of the process. APPROX: the app's renderer lives as
/// long as the document's worker; what matters is the same here, that a renderer which rebuilt
/// the index keeps the book's stylesheets for every page it draws. Renderers are made only
/// through crate::docload::ensure, which runs the app's crash guard around `initialize`.
static RENDERERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Renderer>>>>> = LazyLock::new(Default::default);

/// Whether document `id` has its EPubRenderer.
pub(crate) fn has_renderer(dir: &Path, id: &str) -> bool {
    RENDERERS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&dir.join(id))
}

/// Makes document `id`'s EPubRenderer (initialize, slot 0x80). Called by docload::ensure only,
/// inside the guard, with the worker's interruption flag (docload's RUNNING).
pub(crate) fn initialize(dir: &Path, id: &str, abort: &std::sync::atomic::AtomicBool) -> Result<()> {
    let r = Arc::new(Mutex::new(Renderer::initialize(dir, id, abort)?));
    RENDERERS.lock().unwrap_or_else(|e| e.into_inner()).insert(dir.join(id), r);
    Ok(())
}

impl Renderer {
    /// EPubRenderer::initialize (FUN_14058eb90, epub.md section 1): open the book, load the
    /// index, and rebuild it when it does not load or its text settings differ from the
    /// renderer's; then write it back, which happens either way. A context that rebuilt keeps
    /// the book's stylesheets and fonts, so its pages are drawn with them; one that reused the
    /// index draws without (epub.md section 4). A book that came through sync has no index
    /// (sync leaves `.epubindex` out), so its renderer rebuilds.
    fn initialize(dir: &Path, id: &str, abort: &std::sync::atomic::AtomicBool) -> Result<Renderer> {
        let page = matcher::Page::DESKTOP;
        let bytes = std::fs::read(dir.join(format!("{id}.epub"))).with_context(|| format!("{id}.epub"))?;
        let book = book::Book::open(book::Archive::from_zip(&bytes)?).map_err(|e| anyhow!("The document was not loaded: {e}"))?;
        ensure_default_settings(dir, id)?;
        let path = dir.join(format!("{id}.epubindex"));
        let loaded = std::fs::read(&path).ok().and_then(|b| index::Index::read(&b, (page.width, page.height)).ok());
        let fonts = app_fonts()?;
        let (index, rebuilt) = match loaded {
            Some(ix) if compatible(&ix) => {
                log::debug!(" -> reusing index!");
                (ix, false)
            }
            Some(_) => {
                log::debug!(" -> incompatible index..");
                (rebuild::rebuild_until(&book, &*fonts.make, abort)?, true)
            }
            None => {
                log::debug!(" -> failed to load index, must be recreated..");
                (rebuild::rebuild_until(&book, &*fonts.make, abort)?, true)
            }
        };
        let aborted = abort.load(std::sync::atomic::Ordering::SeqCst);
        // UX-FIX(FUN_14058eb90): the app writes the index before it tests the abort flag, so a
        // rebuild interrupted part way leaves an index of the spine items laid out so far, which
        // the next initialize reuses (its text settings match), and the book stays short; we do
        // not write an index the interruption cut short.
        if !(aborted && rebuilt) {
            crate::sync::write_atomic(&path, &index.write())?;
        }
        if aborted {
            log::debug!("Aborted during init!");
            return Err(anyhow::Error::new(crate::docload::Failure::Interrupted));
        }
        let ctx = rebuild::EpubContext::new(&book, fonts.boxed(), rebuilt)?;
        fonts.report(id, &book_name(&book, id));
        Ok(Renderer { book, index, ctx, loaded: None, fonts })
    }
}

/// The renderer's text settings for a document whose `.content` carries none of its own: a
/// desktop import's (epub.md section 3.2): textScale 1, margins 125, lineHeight 100, alignment
/// 8 (justify), fontName null. The compare is exact, as the app's is.
fn compatible(ix: &index::Index) -> bool {
    ix.text_scale == 1.0 && ix.margins == 125.0 && ix.line_height == 100.0 && ix.alignment == 8 && ix.font_name.as_deref().unwrap_or("").is_empty()
}

/// Text settings a tablet wrote into `.content` (margins, lineHeight, textScale, fontName,
/// textAlignment) reach the renderer through createWorker; laying a book out with them is not
/// ported, so such a document is refused rather than drawn with the wrong ones.
fn ensure_default_settings(dir: &Path, id: &str) -> Result<()> {
    let c: serde_json::Value = std::fs::read(dir.join(format!("{id}.content"))).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let num = |k: &str, d: f64| c.get(k).and_then(serde_json::Value::as_f64).is_none_or(|v| v == d);
    let ok = num("textScale", 1.0)
        && num("lineHeight", 100.0)
        && c.get("margins").is_none_or(|v| v.as_f64() == Some(125.0))
        && c.get("fontName").and_then(serde_json::Value::as_str).is_none_or(str::is_empty)
        && c.get("textAlignment").and_then(serde_json::Value::as_str).is_none_or(|a| a == "justify");
    anyhow::ensure!(ok, "{id}: EPUB text settings other than the desktop defaults are not ported");
    Ok(())
}

/// Page `n` of document `id` in `dir`, drawn into `size` with offset 0 and the size as the
/// target, as the thumbnail job asks for it. Ok(None) where the app's renderer returns a null
/// image ("Negative page number", "Out of bounds page number", "Invalid page=%d", a fragment
/// that does not load), which the caller turns into white. Err for what the port cannot do: no
/// book to read, no fonts, or a page whose drawing is not ported.
pub fn render(dir: &Path, id: &str, n: i32, size: (u32, u32)) -> Result<Option<tiny_skia::Pixmap>> {
    render_into(dir, id, n, size, (0.0, 0.0), f64::from(size.1))
}

/// Page `n` as renderToImage draws it for any request: an image of `size`, the page at
/// `offset` (the image's origin relative to the page's top left, in pixels) and `target_h`
/// pixels tall (draw::page_into). A view tile asks this way (document-open.md section 1).
pub fn render_into(dir: &Path, id: &str, n: i32, size: (u32, u32), offset: (f64, f64), target_h: f64) -> Result<Option<tiny_skia::Pixmap>> {
    let key = dir.join(id);
    let get = || RENDERERS.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
    // A page job (tile, thumbnail) needs the renderer first: ensureDocumentRendererAvailable
    // with NotIfPreviouslyFailed (processJob, 0x14056715a).
    let r = match get() {
        Some(r) => r,
        None => {
            crate::docload::ensure(dir, id, crate::library::FileType::Ebook, None, crate::docload::LoadType::NotIfPreviouslyFailed)?;
            get().ok_or_else(|| anyhow!("no document renderer!"))?
        }
    };
    let mut r = r.lock().unwrap_or_else(|e| e.into_inner());
    let r = &mut *r;
    if n < 0 {
        log::warn!("Negative page number {n}");
        return Ok(None);
    }
    if n >= r.index.page_count() {
        log::warn!("Out of bounds page number {n} {}", r.index.page_count());
        return Ok(None);
    }
    let Some(f) = r.index.fragments.iter().find(|f| f.first_page <= n && n < f.first_page + f.page_count).cloned() else {
        log::warn!("Invalid page={n}");
        return Ok(None);
    };
    let Some(href) = f.href.clone() else { return Ok(None) };
    if r.loaded.as_ref().is_none_or(|(h, _)| *h != href) {
        let d = r.ctx.fragment(&r.book, &href)?;
        r.fonts.report(id, &book_name(&r.book, id));
        r.loaded = Some((href.clone(), d));
    }
    let Some((_, Some(d))) = &r.loaded else { return Ok(None) };
    log::debug!("page {n}: {href} page {} of the {} the index has, {} laid out for drawing", n - f.first_page, f.page_count, d.layout.page_count);
    let book = &r.book;
    let images = |name: &str| rebuild::chapter_image(book, &href, name, &d.svgs);
    draw::page_into(&d.doc, &d.layout, &r.ctx.db, n - f.first_page, size, offset, target_h, &images).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-chapter book with `body` as its chapter's body.
    fn book(body: &str) -> book::Book {
        let container = br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#;
        let opf = br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>T</dc:title><dc:language>en</dc:language></metadata>
<manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#;
        let a = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{}</body></html>"#, body.repeat(40));
        let archive = book::Archive::from_files(&[("mimetype", b"application/epub+zip"), ("META-INF/container.xml", container), ("content.opf", opf), ("a.xhtml", a.as_bytes())]);
        book::Book::open(archive).unwrap()
    }

    fn plain(qrc: &Path, windows: Option<&Path>) -> impl Fn() -> std::io::Result<FontDb> {
        move || {
            let mut db = FontDb::app_fonts(qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine)?;
            if let Some(d) = windows {
                db.add_system_dir(d)?;
            }
            Ok(db)
        }
    }

    /// Without Windows fonts, a family nobody registers and a character no registered font has
    /// used to fail the book; with the embedded fonts it lays out, and the report says what
    /// they gave. Skipped without the app's fonts.
    #[test]
    fn embedded_fonts_lay_out_what_failed() {
        let Some(qrc) = crate::text::resources_dir() else { return };
        let b = book("<p style=\"font-family: Georgia\">Set in Georgia on Windows.</p><p style=\"font-family: 'Courier New'\">Code</p><p>A check mark \u{2713} done.</p><p style=\"font-family: serif\">Generic</p>");
        assert!(rebuild::rebuild(&b, &plain(&qrc, None)).is_err());
        let fonts = Fonts::new(qrc, None);
        let index = rebuild::rebuild(&b, &*fonts.make).unwrap();
        assert!(index.page_count() >= 1);
        let r = fonts.report.lock().unwrap().clone();
        assert!(r.families.iter().any(|(f, font)| f == &["Georgia"] && font == "Liberation Sans"), "{r:?}");
        // CSS generic names land on Tahoma in Qt on Windows, so on Tahoma's stand-in here.
        assert!(r.families.iter().any(|(f, font)| f.iter().any(|x| x == "serif") && font == "Liberation Sans"), "{r:?}");
        assert!(r.families.iter().any(|(f, font)| f == &["Courier New"] && font == "Liberation Mono"), "{r:?}");
        assert_eq!(r.glyphs.get(&0x2713).map(String::as_str), Some("DejaVu Sans"));
        assert!(!fonts.windows_fonts);
    }

    /// An img whose src is a `data:` URL is drawn from loadResource's bytes (FUN_140713cc0, the
    /// base64 after `;base64,`), here a 2 x 2 red PNG that FUN_140710b40 sizes to 315.278 x
    /// 157.639 (100 x 50 times 227/72), eleven to a page. Skipped without the app's fonts.
    #[test]
    fn a_data_url_image_is_drawn() {
        use base64::Engine;
        let Some(qrc) = crate::text::resources_dir() else { return };
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let src = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png));
        let b = book(&format!("<p><img src=\"{src}\" width=\"100\" height=\"50\"/></p>"));
        let fonts = Fonts::new(qrc, None);
        let mut ctx = rebuild::EpubContext::new(&b, fonts.boxed(), false).unwrap();
        let d = ctx.fragment(&b, "a.xhtml").unwrap().unwrap();
        let images = |name: &str| rebuild::chapter_image(&b, "a.xhtml", name, &d.svgs);
        let pm = draw::page(&d.doc, &d.layout, &ctx.db, 0, &images).unwrap();
        let red = pm.pixels().iter().filter(|p| p.red() == 255 && p.green() == 0 && p.blue() == 0).count();
        assert_eq!(red, 11 * 315 * 158);
    }

    /// rebuildIndex stops at the first spine item it finds the abort flag set on, so an index
    /// rebuilt under an interruption holds only what came before. Skipped without the app's
    /// fonts.
    #[test]
    fn an_interrupted_rebuild_stops_before_the_next_spine_item() {
        let Some(qrc) = crate::text::resources_dir() else { return };
        let b = book("<p>Text.</p>");
        let fonts = Fonts::new(qrc, None);
        let set = std::sync::atomic::AtomicBool::new(true);
        assert!(rebuild::rebuild_until(&b, &*fonts.make, &set).unwrap().fragments.is_empty());
        let clear = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(rebuild::rebuild_until(&b, &*fonts.make, &clear).unwrap().fragments.len(), 1);
    }

    /// (c) With the Windows fonts folder (scripts/windows-fonts.sh) the embedded fonts change
    /// nothing for text it covers: a family it has, one it lacks (Tahoma), and a character the
    /// book font lacks (from a Windows font through Qt's fallback). Skipped without both.
    #[test]
    fn windows_fonts_win() {
        let Some(qrc) = crate::text::resources_dir() else { return };
        let win = Path::new(env!("CARGO_MANIFEST_DIR")).join("../windows-fonts");
        if !win.join("tahoma.ttf").exists() {
            return;
        }
        let b = book("<p style=\"font-family: Georgia\">Georgia.</p><p style=\"font-family: Nowhere, serif\">Tahoma.</p><p>Hebrew \u{5d0}\u{5d1} in a Latin book.</p>");
        let before = rebuild::rebuild(&b, &plain(&qrc, Some(&win))).unwrap();
        let fonts = Fonts::new(qrc, Some(win));
        assert_eq!(rebuild::rebuild(&b, &*fonts.make).unwrap(), before);
        assert!(fonts.report.lock().unwrap().is_empty());
    }
}
