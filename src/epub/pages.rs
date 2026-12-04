//! An imported book's pages as the worker's EPubRenderer draws them (renderToImage, slot 0x70:
//! FUN_14058f980 -> FUN_1406ebd00, docs/traces/epub.md section 4): the page found through the
//! import's `<id>.epubindex`, its fragment laid out the way the worker lays it out
//! (rebuild::display_chapter), and that page's band drawn into the requested size.

use super::{book, draw, index, matcher, rebuild};
use anyhow::{Context, Result, anyhow};
use qtext::fontdb::FontDb;
use std::path::Path;

/// The fonts a book is laid out with on this machine: the app's own from its extracted
/// resources, plus the Windows fonts folder the user named (settings), as import uses them.
pub fn app_fonts() -> Result<impl Fn() -> std::io::Result<FontDb>> {
    let qrc = crate::text::resources_dir().ok_or_else(|| anyhow!("no app fonts to lay the book out with"))?;
    let sys = crate::store::load_settings().windows_fonts.map(std::path::PathBuf::from);
    Ok(move || {
        let mut db = FontDb::app_fonts(&qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine)?;
        if let Some(d) = &sys {
            db.add_system_dir(d)?;
        }
        Ok(db)
    })
}

/// Page `n` of document `id` in `dir`, drawn into `size` with offset 0 and the size as the
/// target, as the thumbnail job asks for it. Ok(None) where the app's renderer returns a null
/// image ("Negative page number", "Out of bounds page number", "Invalid page=%d", a fragment
/// that does not load), which the caller turns into white. Err for what the port cannot do: no
/// book or index to read, no fonts, or a page whose drawing is not ported.
pub fn render(dir: &Path, id: &str, n: i32, size: (u32, u32)) -> Result<Option<tiny_skia::Pixmap>> {
    let page = matcher::Page::DESKTOP;
    let ix = std::fs::read(dir.join(format!("{id}.epubindex"))).with_context(|| format!("{id}.epubindex"))?;
    let ix = index::Index::read(&ix, (page.width, page.height))?;
    if n < 0 {
        log::warn!("Negative page number {n}");
        return Ok(None);
    }
    if n >= ix.page_count() {
        log::warn!("Out of bounds page number {n} {}", ix.page_count());
        return Ok(None);
    }
    let Some(f) = ix.fragments.iter().find(|f| f.first_page <= n && n < f.first_page + f.page_count) else {
        log::warn!("Invalid page={n}");
        return Ok(None);
    };
    let Some(href) = f.href.as_deref() else { return Ok(None) };
    let bytes = std::fs::read(dir.join(format!("{id}.epub"))).with_context(|| format!("{id}.epub"))?;
    let b = book::Book::open(book::Archive::from_zip(&bytes)?).map_err(|e| anyhow!("The document was not loaded: {e}"))?;
    let fonts = app_fonts()?;
    let Some(d) = rebuild::display_chapter(&b, href, &fonts)? else { return Ok(None) };
    log::debug!("page {n}: {href} page {} of the {} the index has, {} laid out for drawing", n - f.first_page, f.page_count, d.layout.page_count);
    let images = |name: &str| rebuild::chapter_image(&b, href, name);
    draw::page_at(&d.doc, &d.layout, &d.db, n - f.first_page, size, &images).map(Some)
}
