//! Writes every inline SVG of a book as the app caches it (svgcache:n, load.rs), with the image
//! size FUN_140711990 gives it and svg::render's drawing: <out>/<chapter>-<n>.svg and .ppm, and
//! a line "svg TAB width TAB height TAB result" each on stdout, so scripts/compare-svg.sh can put
//! the app's QSvgRenderer beside it. Usage: epub_svgs <book.epub> <out dir>
use rmclient::epub::{book, rebuild, svg};
use std::path::{Path, PathBuf};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() == 3, "usage: epub_svgs <book.epub> <out dir>");
    let out = PathBuf::from(&a[2]);
    std::fs::create_dir_all(&out)?;
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut qrcs: Vec<_> = std::fs::read_dir(here.join("../extracted"))?.flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
    qrcs.sort();
    let qrc = qrcs.pop().ok_or_else(|| anyhow::anyhow!("no app fonts: run scripts/extract.sh"))?;
    let b = book::Book::open(book::Archive::from_zip(&std::fs::read(&a[1])?)?).map_err(anyhow::Error::msg)?;
    let db = || qtext::fontdb::FontDb::app_fonts(&qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine);
    // FUN_140711990's box on desktop (epub-svg-toc.md 1.6).
    let image_box = (1154, 1857);
    let mut chapter = 0;
    let _ = rebuild::display_with(&b, &db, &mut |c| {
        chapter += 1;
        for (i, bytes) in c.svgs.iter().enumerate() {
            let stem = out.join(format!("{chapter}-{}", i + 1));
            let path = stem.with_extension("svg");
            std::fs::write(&path, bytes).expect("write svg");
            let result = match svg::image_size(bytes, image_box) {
                Err(e) => format!("size: {e}"),
                Ok((w, h)) => {
                    let r = match svg::render(bytes, (w, h)) {
                        Ok(img) => {
                            let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
                            for p in img.pixels() {
                                ppm.extend_from_slice(&p.0[..3]);
                            }
                            std::fs::write(stem.with_extension("ppm"), ppm).expect("write ppm");
                            "ok".to_string()
                        }
                        Err(e) => e.to_string(),
                    };
                    println!("{}\t{w}\t{h}\t{r}", path.display());
                    continue;
                }
            };
            println!("{}\t\t\t{result}", path.display());
        }
    });
    Ok(())
}
