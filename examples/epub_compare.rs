//! A whole book against the app's Qt: runs rmclient's EPUB rebuild (src/epub/rebuild.rs) and, for
//! each spine item, gives the oracle (scripts/qtext-oracle.sh layout) exactly what the port's
//! setHtml got: the rewritten chapter, its baseUrl, every rewritten stylesheet and every image
//! as the app's loadResource serves them, and the book's @font-face fonts. Then diffs Qt's
//! document model and layout against the port's, chapter by chapter, and the page counts.
//!   cargo run --release --example epub_compare -- <book.epub> <A|B> <work dir>
//! With QTEXT_EPUB_DISPLAY=1 it runs the display path instead (rebuild::display_with: no book
//! stylesheets or fonts, as a drawn page is laid out), and the oracle gets the same nothing.
//! scripts/compare-epub-book.sh sets up the fonts (QTEXT_SYSTEM_FONTS here, QTEXT_ORACLE_FONTS
//! for the oracle) as compare-fallback.sh does; with them the font set is fully known, so a
//! character no font has takes Qt's glyph 0 (FontDb::complete) instead of refusing.
//! Not served as the app would: an `svgcache:n` image is a blank PNG at the size the port
//! computed (svg.rs is checked on its own), and images are added only for manifest items with
//! an image/ media type other than SVG.
#[path = "../qtext/examples/common/oracle.rs"]
mod oracle;

use rmclient::epub::{book, rebuild};
use serde_json::Value as J;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (epub, mode, work) = (&a[1], a[2].as_str(), PathBuf::from(&a[3]));
    let font_mode = if mode == "A" { qtext::font::Mode::A } else { qtext::font::Mode::B };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut qrcs: Vec<_> = std::fs::read_dir(here.join("../extracted"))?.flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
    qrcs.sort();
    let qrc = qrcs.pop().ok_or_else(|| anyhow::anyhow!("no app fonts: run scripts/extract.sh"))?;
    let b = book::Book::open(book::Archive::from_zip(&std::fs::read(epub)?)?).map_err(anyhow::Error::msg)?;
    let rtl = rebuild::language_direction(b.metadata.get("language").map_or("", String::as_str)) == 1;
    let images: Vec<(String, Vec<u8>)> = b
        .manifest
        .values()
        .filter(|i| i.media_type.starts_with("image/") && i.media_type != "image/svg+xml")
        .filter_map(|i| Some((i.href.clone(), b.archive.open(&i.href)?.to_vec())))
        .collect();
    let systems: Vec<PathBuf> = std::env::var("QTEXT_SYSTEM_FONTS").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    let db = || {
        let mut db = qtext::fontdb::FontDb::app_fonts(&qrc, font_mode, qtext::fontdb::Platform::Wine)?;
        for d in &systems {
            db.add_system_dir(d)?;
            db.complete = true;
        }
        Ok(db)
    };

    let (mut n, mut differ, mut qt_pages, mut port_pages) = (0usize, 0usize, 0i64, 0i64);
    let mut fail: Option<anyhow::Error> = None;
    let pass = if std::env::var("QTEXT_EPUB_DISPLAY").is_ok_and(|v| v == "1") { rebuild::display_with } else { rebuild::rebuild_with };
    let result = pass(&b, &db, &mut |c| {
        if fail.is_some() {
            return;
        }
        n += 1;
        match chapter(c, n, &b, &images, &work, mode, rtl, here) {
            Ok((ok, q, p)) => {
                differ += (!ok) as usize;
                qt_pages += q;
                port_pages += p;
            }
            Err(e) => fail = Some(e),
        }
    });
    if let Some(e) = fail {
        return Err(e);
    }
    if let Err(e) = result {
        println!("port stopped: {e:#}");
    }
    println!("{n} chapters, {differ} differ; pages qt {qt_pages} port {port_pages}");
    std::process::exit(if differ == 0 { 0 } else { 1 });
}

#[allow(clippy::too_many_arguments)]
fn chapter(c: &rebuild::Chapter, n: usize, b: &book::Book, images: &[(String, Vec<u8>)], work: &Path, mode: &str, rtl: bool, here: &Path) -> anyhow::Result<(bool, i64, i64)> {
    let dir = work.join(format!("{n:03}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("in.html"), c.html)?;
    let mut tsv = String::new();
    for (i, (href, text)) in c.stylesheets.iter().enumerate() {
        std::fs::write(dir.join(format!("s{i}.css")), text)?;
        writeln!(tsv, "css\t{href}\ts{i}.css")?;
    }
    for (i, path) in c.fonts.iter().enumerate() {
        if let Some(data) = b.archive.open(path) {
            std::fs::write(dir.join(format!("f{i}")), data)?;
            writeln!(tsv, "font\t{path}\tf{i}")?;
        }
    }
    for (i, (href, data)) in images.iter().enumerate() {
        std::fs::write(dir.join(format!("i{i}")), data)?;
        writeln!(tsv, "image\t{href}\ti{i}")?;
    }
    for (name, (w, h)) in &c.doc.image_sizes {
        if name.starts_with("svgcache:") {
            let file = format!("{}.png", name.replace(':', "_"));
            let img = image::RgbaImage::from_pixel((*w as u32).max(1), (*h as u32).max(1), image::Rgba([255, 255, 255, 255]));
            img.save(dir.join(&file))?;
            writeln!(tsv, "image\t{name}\t{file}")?;
        }
    }
    std::fs::write(dir.join("resources.tsv"), tsv)?;

    let out = std::process::Command::new(here.join("scripts/qtext-oracle.sh"))
        .args(["layout", &dir.join("in.html").to_string_lossy(), mode, if rtl { "rtl" } else { "ltr" }])
        .env("QTEXT_ORACLE_RESOURCES", &dir)
        .env("QTEXT_ORACLE_BASE", c.href)
        .output()?;
    std::fs::write(dir.join("qt.json"), &out.stdout)?;
    std::fs::write(dir.join("qt.err"), &out.stderr)?;
    let j: J = serde_json::from_slice(&out.stdout).map_err(|e| anyhow::anyhow!("{}: oracle output: {e} (see {})", c.href, dir.display()))?;
    let qt_pages = j["pageCount"].as_i64().unwrap_or(-1);
    println!("== {n:03} {} ({mode})", c.href);
    let qt = oracle::load_doc(&j);
    let bad = oracle::diff_model(&qt, c.doc);
    println!("model: {} blocks, {bad} differ", qt.blocks.len());
    let (layout_ok, port_pages) = match c.layout {
        Ok(l) => (oracle::diff_layout(&j, l) & oracle::diff_glyphs(&j, c.doc, l).unwrap_or(true), l.page_count as i64),
        Err(e) => {
            println!("port refused the layout: {e:?}");
            (false, 0)
        }
    };
    Ok((bad == 0 && layout_ok, qt_pages, port_pages))
}
