//! An imported book's pages as the worker's EPubRenderer draws them (renderToImage, slot 0x70:
//! FUN_14058f980 -> FUN_1406ebd00, docs/traces/epub.md section 4): the page found through the
//! book's index, its fragment laid out in the renderer's context, and that page's band drawn
//! into the requested size.

use super::{book, draw, index, matcher, rebuild};
use anyhow::{Context, Result, anyhow};
use qtext::fontdb::FontDb;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The fonts a book is laid out with on this machine: the app's own from its extracted
/// resources, plus the Windows fonts folder the user named (settings), as import uses them.
pub fn app_fonts() -> Result<impl Fn() -> std::io::Result<FontDb> + Send + 'static> {
    let qrc = crate::text::resources_dir().ok_or_else(|| anyhow!("no app fonts to lay the book out with"))?;
    let sys = crate::store::load_settings().windows_fonts.map(PathBuf::from);
    Ok(move || {
        let mut db = FontDb::app_fonts(&qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine)?;
        if let Some(d) = &sys {
            db.add_system_dir(d)?;
        }
        Ok(db)
    })
}

/// A document's EPubRenderer: the book, its index and the context that draws, and the fragment
/// loaded last (context +0x118/+0x120: loadFragment keeps one).
struct Renderer {
    book: book::Book,
    index: index::Index,
    ctx: rebuild::EpubContext,
    loaded: Option<(String, Option<rebuild::Display>)>,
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
/// inside the guard.
pub(crate) fn initialize(dir: &Path, id: &str) -> Result<()> {
    let r = Arc::new(Mutex::new(Renderer::initialize(dir, id)?));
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
    fn initialize(dir: &Path, id: &str) -> Result<Renderer> {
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
                (rebuild::rebuild(&book, &fonts)?, true)
            }
            None => {
                log::debug!(" -> failed to load index, must be recreated..");
                (rebuild::rebuild(&book, &fonts)?, true)
            }
        };
        crate::sync::write_atomic(&path, &index.write())?;
        let ctx = rebuild::EpubContext::new(&book, Box::new(fonts), rebuilt)?;
        Ok(Renderer { book, index, ctx, loaded: None })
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
            crate::docload::ensure(dir, id, true, crate::docload::LoadType::NotIfPreviouslyFailed)?;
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
        r.loaded = Some((href.clone(), d));
    }
    let Some((_, Some(d))) = &r.loaded else { return Ok(None) };
    log::debug!("page {n}: {href} page {} of the {} the index has, {} laid out for drawing", n - f.first_page, f.page_count, d.layout.page_count);
    let book = &r.book;
    let images = |name: &str| rebuild::chapter_image(book, &href, name, &d.svgs);
    draw::page_into(&d.doc, &d.layout, &r.ctx.db, n - f.first_page, size, offset, target_h, &images).map(Some)
}
