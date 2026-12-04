//! Paginate an .epub as the desktop app's import does and print the layout index, or the first
//! thing the port cannot do yet:
//!   cargo run --release --example epub_index -- <book.epub> [out.epubindex]
//! Uses the app's fonts from extracted/<version>/qrc (or RMCLIENT_APP_RESOURCES), and as the
//! Windows system fonts the folder in WINDOWS_FONTS, else ../windows-fonts when it exists
//! (scripts/windows-fonts.sh).
use rmclient::epub::{book, rebuild};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let qrc = std::env::var_os("RMCLIENT_APP_RESOURCES").map(std::path::PathBuf::from).or_else(|| {
        let ex = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted");
        let mut v: Vec<_> = std::fs::read_dir(ex).ok()?.flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
        v.sort();
        v.pop()
    });
    let qrc = qrc.ok_or_else(|| anyhow::anyhow!("no app fonts: run scripts/extract.sh"))?;
    let b = book::Book::open(book::Archive::from_zip(&std::fs::read(&a[1])?)?).map_err(anyhow::Error::msg)?;
    println!("title {:?}, {} spine items, {} stylesheets", b.title(), b.spine.len(), b.stylesheets.len());
    let t = std::time::Instant::now();
    let sys = std::env::var_os("WINDOWS_FONTS").map(std::path::PathBuf::from).or_else(|| {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../windows-fonts");
        d.is_dir().then_some(d)
    });
    let index = rebuild::rebuild(&b, &|| {
        let mut db = qtext::fontdb::FontDb::app_fonts(&qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine)?;
        if let Some(d) = &sys {
            db.add_system_dir(d)?;
        }
        Ok(db)
    })?;
    for f in &index.fragments {
        println!("{:5} {:4} {:6} {:4}  {}", f.first_page, f.page_count, f.first_block, f.block_count, f.href.as_deref().unwrap_or(""));
    }
    for e in &index.toc {
        println!("toc {:4} {}{}", e.page, "  ".repeat(e.level as usize), e.title.as_deref().unwrap_or(""));
    }
    println!("{} pages in {:.1}s", index.page_count(), t.elapsed().as_secs_f64());
    if let Some(out) = a.get(2) {
        std::fs::write(out, index.write())?;
    }
    Ok(())
}
