//! Imports a book into a fresh library folder as the app does and writes the thumbnails of the
//! pages asked for (thumbs::generate: page 0 is the cover, other pages are drawn through the
//! EPUB renderer at 384 x 512). Uses the app fonts and the Windows fonts folder from rmclient's
//! settings, as an import would. EPUB_THUMBS_AS_DOWNLOADED=1 deletes the index after the import,
//! as for a book that came through sync, so the renderer rebuilds it.
//!   cargo run --release --example epub_thumbs -- <book.epub> <out dir> <page> [page ...]
fn main() -> anyhow::Result<()> {
    env_logger::init();
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 4, "usage: epub_thumbs <book.epub> <out dir> <page> [page ...]");
    let out = std::path::Path::new(&a[2]);
    anyhow::ensure!(!out.exists(), "{} exists; give a new folder", out.display());
    std::fs::create_dir_all(out)?;
    let id = rmclient::library::edit::import_epub(out, std::path::Path::new(&a[1]), "", "")?;
    if std::env::var_os("EPUB_THUMBS_AS_DOWNLOADED").is_some() {
        // A book that arrived through sync has no index (sync leaves `.epubindex` out).
        std::fs::remove_file(out.join(format!("{id}.epubindex")))?;
    }
    let doc = rmclient::scene::Doc::open(out, &id);
    println!("{id}: {} pages", doc.pages.len());
    for p in &a[3..] {
        let p: usize = p.parse()?;
        match rmclient::thumbs::generate(&doc, p) {
            Ok(f) => println!("page {p}: {}", f.display()),
            Err(e) => println!("page {p}: {e:#}"),
        }
    }
    Ok(())
}
