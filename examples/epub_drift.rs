//! How far the drawing layout drifts from the import's page ranges (docs/traces/epub.md section
//! 4): per fragment, the pages the import's index gives it (rebuild, book CSS) against the
//! pages the worker's layout for drawing holds (display_with, no book CSS). Index pages past the
//! end of the drawing layout come out blank; drawing pages past the end of the index's range
//! are never shown. Fonts as epub_thumbs: the app's, plus rmclient's Windows fonts setting.
//!   cargo run --release --example epub_drift -- <book.epub> [...]
use rmclient::epub::{book, pages, rebuild};

fn main() -> anyhow::Result<()> {
    let fonts = pages::app_fonts()?;
    println!("{:<28} {:>9} {:>11} {:>7} {:>9} {:>12}", "book", "fragments", "index pages", "blank", "unshown", "differing");
    for path in std::env::args().skip(1) {
        let b = book::Book::open(book::Archive::from_zip(&std::fs::read(&path)?)?).map_err(anyhow::Error::msg)?;
        let index = rebuild::rebuild(&b, &*fonts.make)?;
        let display = rebuild::display_with(&b, &*fonts.make, &mut |_| {})?;
        let (mut blank, mut unshown, mut differ) = (0, 0, 0);
        for f in &index.fragments {
            let d = display.fragments.iter().find(|d| d.href == f.href).map_or(0, |d| d.page_count);
            blank += (f.page_count - d).max(0);
            unshown += (d - f.page_count).max(0);
            differ += i32::from(d != f.page_count);
        }
        let name = std::path::Path::new(&path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned());
        println!("{name:<28} {:>9} {:>11} {blank:>7} {unshown:>9} {differ:>12}", index.fragments.len(), index.page_count());
    }
    Ok(())
}
