//! A document's table of contents as the app's document worker builds it: LibraryController
//! loadTableOfContents (method 15, FUN_1404e0320) -> LoadToCTask FUN_14068eb50 ->
//! requestLoadTableOfContents FUN_14056c7d0 (job 8) -> doLoadTableOfContents FUN_14055e090,
//! which asks the renderer for chapters() (vtable +0xa8), remaps each page through the
//! document's PageMap and emits tableOfContentsUpdated(QList<DocumentChapter>)
//! (docs/traces/toc.md, observed unless marked).
//!
//! The desktop QML never calls loadTableOfContents or listens to the signal, so the app shows no
//! table of contents (observed: no QML hit). This module is the data side only; a view would
//! call `load` off the UI thread, as the worker runs it, and list the chapters.

use std::path::Path;

/// DocumentChapter (0x38 bytes): title, href (empty for a PDF), page (0-based) and level (0 at
/// the top).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    pub title: String,
    pub href: String,
    pub page: i32,
    pub level: i32,
}

/// doLoadTableOfContents for `<dir>/<id>`. initWorker's NotIfPreviouslyFailed load and
/// ensureDocumentRendererAvailable come first (docload::ensure), and a failure gives an empty
/// list. Then the worker's renderer's chapters(): a PdfRenderer for a PDF, and for an EPUB with
/// `<id>.pdf` beside it (the renderer is chosen by that file, FUN_140560130), pdf::chapters; an
/// EPUB's own renderer, `epub_index_chapters` of its `.epubindex` (EPubRenderer::chapters
/// FUN_14058e2e0 copies the layout context's TOC list, toc.md 3.1); a notebook's
/// NotebookBackgroundRenderer, an empty list (FUN_1405335f0). For "pdf" and "epub" only
/// (FUN_140563770), the pages are remapped.
/// `epub_page` is the EPUB renderer's page size, which the index must match.
pub fn load(dir: &Path, id: &str, password: Option<&str>, epub_page: (f64, f64)) -> Vec<Chapter> {
    let content = std::fs::read(dir.join(format!("{id}.content"))).unwrap_or_default();
    let kind = serde_json::from_slice::<serde_json::Value>(&content).ok().and_then(|v| v.get("fileType")?.as_str().map(str::to_owned));
    let ft = crate::library::file_type(dir, id, kind.as_deref().unwrap_or_default());
    if crate::docload::ensure(dir, id, ft, password, crate::docload::LoadType::NotIfPreviouslyFailed).is_err() {
        return Vec::new();
    }
    let pdf = dir.join(format!("{id}.pdf"));
    let raw = match kind.as_deref() {
        Some("pdf") => pdf_chapters(&pdf, id, password),
        Some("epub") if pdf.is_file() => pdf_chapters(&pdf, id, password),
        Some("epub") => std::fs::read(dir.join(format!("{id}.epubindex"))).map(|b| epub_index_chapters(&b, epub_page)).unwrap_or_default(),
        _ => return Vec::new(),
    };
    let pagedata = std::fs::read_to_string(dir.join(format!("{id}.pagedata"))).unwrap_or_default();
    remap(raw, &crate::content::pages(&content, &pagedata))
}

fn pdf_chapters(path: &Path, id: &str, password: Option<&str>) -> Vec<Chapter> {
    let Ok(b) = std::fs::read(path) else { return Vec::new() };
    crate::pdf::chapters(&b, password).unwrap_or_else(|e| {
        log::warn!("{id}: {e:#}");
        Vec::new()
    })
}

/// The `.epubindex` table of contents (epub::index TocEntry, the same title, href, page and
/// level), in its stored order; a null title or href reads as empty. An index that does not load
/// (a page size mismatch included) gives none.
pub fn epub_index_chapters(b: &[u8], page_size: (f64, f64)) -> Vec<Chapter> {
    crate::epub::index::Index::read(b, page_size)
        .map(|i| i.toc.into_iter().map(|t| Chapter { title: t.title.unwrap_or_default(), href: t.href.unwrap_or_default(), page: t.page, level: t.level }).collect())
        .unwrap_or_default()
}

/// The page remap in doLoadTableOfContents (_global.c:932259-932275), observed: each chapter's
/// page is looked up in an int-to-int map and replaced when found with a value >= 0, else kept.
/// The map is the worker's PageMap index (DocumentWorker second vtable 0x140c9d910 slot +0x20,
/// FUN_14056a540): for each page i of the worker's PageMap list (+0x168, the live pages) it sets
/// map[redir of page i] = i (FUN_140876260 reads PageData +0x58), so a later page with the same
/// `redir` overwrites an earlier one, and a page without `redir` keys -1 (the PageData
/// constructor's value, formats.md row 7). So a chapter on page -1 (no destination) lands on the
/// last page without a PDF page behind it, when the document has one. `pages` is
/// content::pages.
pub fn remap(mut chapters: Vec<Chapter>, pages: &[(String, Option<i64>)]) -> Vec<Chapter> {
    let mut map = std::collections::HashMap::new();
    for (i, (_, redir)) in pages.iter().enumerate() {
        // toInt keeps a redir in int range (formats.md row 7); a missing one is -1.
        if let Ok(r) = i32::try_from(redir.unwrap_or(-1)) {
            map.insert(r, i as i32);
        }
    }
    for c in &mut chapters {
        if let Some(&p) = map.get(&c.page).filter(|p| **p >= 0) {
            c.page = p;
        }
    }
    chapters
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::index::{Index, TocEntry};

    #[test]
    fn pages_follow_the_redirection() {
        let ch = |page| Chapter { title: String::new(), href: String::new(), page, level: 0 };
        // An inserted page first, then source pages 1 and 0 swapped; source 2 deleted.
        let pages = [("n".to_owned(), None), ("b".to_owned(), Some(1)), ("a".to_owned(), Some(0))];
        let got: Vec<i32> = remap(vec![ch(0), ch(1), ch(2), ch(-1)], &pages).iter().map(|c| c.page).collect();
        // Page -1 lands on the note page (its redir is -1); source 2 keeps its raw number.
        assert_eq!(got, [2, 1, 2, 0]);
    }

    #[test]
    fn the_last_page_with_a_redir_wins() {
        let ch = |page| Chapter { title: String::new(), href: String::new(), page, level: 0 };
        // FUN_14056a540 overwrites the value for a repeated key: a copied PDF page (page-edits.md
        // doCopyPages keeps redir) and two note pages.
        let pages = [("a".to_owned(), Some(0)), ("n1".to_owned(), None), ("c".to_owned(), Some(0)), ("n2".to_owned(), None), ("b".to_owned(), Some(1))];
        let got: Vec<i32> = remap(vec![ch(0), ch(-1), ch(1), ch(5)], &pages).iter().map(|c| c.page).collect();
        assert_eq!(got, [2, 3, 4, 5]);
        // With no note page, -1 is kept.
        assert_eq!(remap(vec![ch(-1)], &pages[..1])[0].page, -1);
    }

    #[test]
    fn an_epub_index_gives_its_entries_in_order() {
        let i = Index {
            page_size: (1404.0, 1872.0),
            text_scale: 1.0,
            margins: 125.0,
            line_height: 100.0,
            alignment: 8,
            font_name: None,
            toc: vec![
                TocEntry { title: Some("One".into()), href: Some("OEBPS/ch1.xhtml".into()), page: 0, level: 0 },
                TocEntry { title: None, href: Some("OEBPS/ch1.xhtml#b".into()), page: 3, level: 1 },
            ],
            fragments: Vec::new(),
        };
        let ch = |t: &str, h: &str, page, level| Chapter { title: t.into(), href: h.into(), page, level };
        assert_eq!(epub_index_chapters(&i.write(), (1404.0, 1872.0)), [ch("One", "OEBPS/ch1.xhtml", 0, 0), ch("", "OEBPS/ch1.xhtml#b", 3, 1)]);
        assert!(epub_index_chapters(&i.write(), (1000.0, 1872.0)).is_empty());
    }

    #[test]
    fn a_notebook_has_none_and_a_pdf_is_remapped() {
        let d = std::env::temp_dir().join(format!("rmclient-toc-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("N.content"), br#"{"fileType": "notebook"}"#).unwrap();
        assert!(load(&d, "N", None, (1404.0, 1872.0)).is_empty());
        assert!(load(&d, "missing", None, (1404.0, 1872.0)).is_empty());
        if crate::pdf::pdfium().is_ok() {
            // pdf.rs's outlined PDF: "One" on source page 2, shown first after the pages moved.
            std::fs::write(d.join("P.pdf"), crate::pdf::tests::outlined_pdf(false)).unwrap();
            let page = |id: &str, idx: &str, redir: i64| format!(r#"{{"id": "{id}", "idx": {{"timestamp": "1:2", "value": "{idx}"}}, "redir": {{"timestamp": "1:2", "value": {redir}}}}}"#);
            let content = format!(r#"{{"fileType": "pdf", "formatVersion": 2, "cPages": {{"pages": [{}, {}, {}]}}}}"#, page("c", "ba", 2), page("a", "bb", 0), page("b", "bc", 1));
            std::fs::write(d.join("P.content"), content).unwrap();
            let got: Vec<(String, i32)> = load(&d, "P", None, (1404.0, 1872.0)).into_iter().map(|c| (c.title, c.page)).collect();
            assert_eq!(got, [("One".into(), 0), ("Kid".into(), -1), (String::new(), 1)]);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
