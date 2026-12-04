//! Extracts a book's cover the way the app's page 0 thumbnail job does (thumbs::extract_cover):
//! the cover item's image saved as PNG at its own size, or the error that makes the app draw
//! page 0 instead.
//!   cargo run --release --example epub_cover -- <book.epub> <out.png>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() == 3, "usage: epub_cover <book.epub> <out.png>");
    let out = std::path::Path::new(&a[2]);
    anyhow::ensure!(!out.exists(), "{} exists; the app would skip extraction", out.display());
    rmclient::thumbs::extract_cover(std::path::Path::new(&a[1]), out)?;
    let (w, h, _) = rmclient::thumbs::load(out)?;
    println!("{}: {w} x {h}", out.display());
    Ok(())
}
