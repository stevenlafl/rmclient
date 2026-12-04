//! Draws one page of a book the way the app's EPUB view does (src/epub/draw.rs): the display
//! layout (rebuild::display_with), chapter `n` (1-based, in spine order), page `p` of it.
//!   cargo run --release --example epub_page -- <book.epub> <chapter> <page> <out.png> [A|B]
//! QTEXT_SYSTEM_FONTS, a colon-separated list of folders, registers their fonts as the Windows
//! system fonts, as in epub_compare.
use rmclient::epub::{book, draw, rebuild};
use std::path::{Path, PathBuf};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 5, "usage: epub_page <book.epub> <chapter> <page> <out.png> [A|B]");
    let (want, page, out) = (a[2].parse::<usize>()?, a[3].parse::<i32>()?, PathBuf::from(&a[4]));
    let font_mode = if a.get(5).is_some_and(|m| m == "A") { qtext::font::Mode::A } else { qtext::font::Mode::B };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut qrcs: Vec<_> = std::fs::read_dir(here.join("../extracted"))?.flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
    qrcs.sort();
    let qrc = qrcs.pop().ok_or_else(|| anyhow::anyhow!("no app fonts: run scripts/extract.sh"))?;
    let b = book::Book::open(book::Archive::from_zip(&std::fs::read(&a[1])?)?).map_err(anyhow::Error::msg)?;
    let systems: Vec<PathBuf> = std::env::var("QTEXT_SYSTEM_FONTS").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    let db = || {
        let mut db = qtext::fontdb::FontDb::app_fonts(&qrc, font_mode, qtext::fontdb::Platform::Wine)?;
        for d in &systems {
            db.add_system_dir(d)?;
            db.complete = true;
        }
        Ok(db)
    };
    let (mut n, mut result) = (0usize, None);
    let _ = rebuild::display_with(&b, &db, &mut |c| {
        n += 1;
        if n != want {
            return;
        }
        result = Some(match c.layout {
            Ok(l) => {
                println!("{}: {} pages", c.href, l.page_count);
                draw::page(c.doc, l, c.db, page, &|name| rebuild::chapter_image(&b, c.href, name, c.svgs))
            }
            Err(e) => Err(anyhow::anyhow!("{}: layout refused: {e:?}", c.href)),
        });
    });
    let pm = result.ok_or_else(|| anyhow::anyhow!("the book has {n} chapters"))??;
    pm.save_png(&out)?;
    println!("wrote {}", out.display());
    Ok(())
}
