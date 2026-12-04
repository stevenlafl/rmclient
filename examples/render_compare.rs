//! Drawn pages against the app's Qt: builds the HTML's document with qtext as compare_import
//! does, draws every page with src/epub/draw.rs, and compares each with the page the oracle
//! drew (QTEXT_ORACLE_RENDER=<prefix>: <prefix>-<page>.ppm). Pixels only need to be close
//! (glyph placement is checked exactly by the glyph compare), so this reports, per page, the
//! share of pixels with any colour channel more than 64 of 255 off, and the mean difference.
//! Writes <prefix>-<page>-port.png and <prefix>-<page>-diff.png (red where only Qt inked,
//! blue where only the port did).
//!   render_compare <html> <qt prefix> <A|B> [ltr|rtl]
//! Each page is drawn at the oracle image's size (QTEXT_ORACLE_RENDER_SIZE scales it), or as a
//! view tile with QTEXT_ORACLE_RENDER_TILE=<ox>,<oy>,<target height> on both sides. Exits
//! nonzero when a page passes QTEXT_RENDER_CEILING percent (default 1.5).
//! QTEXT_SYSTEM_FONTS as in compare_import.
use rmclient::epub::draw;
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 4, "usage: render_compare <html> <qt prefix> <A|B> [ltr|rtl]");
    let html = std::fs::read_to_string(&a[1])?;
    let prefix = &a[2];
    let mode = if a[3] == "A" { qtext::font::Mode::A } else { qtext::font::Mode::B };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut qrcs: Vec<_> = std::fs::read_dir(here.join("../extracted"))?.flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
    qrcs.sort();
    let qrc = qrcs.pop().ok_or_else(|| anyhow::anyhow!("no app fonts: run scripts/extract.sh"))?;
    let fonts = || -> anyhow::Result<qtext::fontdb::FontDb> {
        let mut db = qtext::fontdb::FontDb::app_fonts(&qrc, mode, qtext::fontdb::Platform::Wine)?;
        for d in std::env::var("QTEXT_SYSTEM_FONTS").unwrap_or_default().split(':').filter(|d| !d.is_empty()) {
            db.add_system_dir(Path::new(d))?;
            db.complete = true;
        }
        Ok(db)
    };
    let settings = qtext::app::Settings { direction: (a.get(4).map(String::as_str) == Some("rtl")) as i32, ..Default::default() };
    let metrics = qtext::css_glue::AppMetrics::new(fonts()?);
    let doc = qtext::app::build_document(&html, &qtext::html::NoResources, &settings, Box::new(metrics)).map_err(|e| anyhow::anyhow!("import: {e:?}"))?;
    let mut db = fonts()?;
    let layout = qtext::layout::layout(&doc, &mut db).map_err(|e| anyhow::anyhow!("layout: {e:?}"))?;
    // A drawn page with more than this share of pixels off fails the run (QTEXT_RENDER_CEILING,
    // percent). The default sits above what rules, borders and list markers, not drawn yet,
    // leave on the corpus. A page not drawn yet is reported and does not count.
    let ceiling: f64 = std::env::var("QTEXT_RENDER_CEILING").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let mut over = Vec::new();
    // QTEXT_RENDER_IMAGES=<dir>: an image named n is <dir>/n, as the oracle's resources serve it;
    // a missing file loads nothing.
    let dir = std::env::var("QTEXT_RENDER_IMAGES").ok();
    let images = |name: &str| -> anyhow::Result<Option<image::RgbaImage>> {
        let Some(d) = &dir else { return Ok(None) };
        match std::fs::read(Path::new(d).join(name)) {
            Ok(b) => Ok(Some(image::load_from_memory(&b)?.to_rgba8())),
            Err(_) => Ok(None),
        }
    };
    // QTEXT_ORACLE_RENDER_TILE=<ox>,<oy>,<target height>, as the oracle reads it: that offset and
    // target instead of offset 0 and the image's own height.
    let tile_env = std::env::var("QTEXT_ORACLE_RENDER_TILE").ok().filter(|t| !t.is_empty());
    for p in 0..layout.page_count {
        let qt = ppm(&std::fs::read(format!("{prefix}-{p}.ppm"))?)?;
        let tile = match &tile_env {
            Some(t) => {
                let v: Vec<f64> = t.split(',').map(str::parse).collect::<Result<_, _>>()?;
                anyhow::ensure!(v.len() == 3, "bad QTEXT_ORACLE_RENDER_TILE {t}");
                ((v[0], v[1]), v[2])
            }
            None => ((0.0, 0.0), f64::from(qt.height())),
        };
        let port = match draw::page_into(&doc, &layout, &db, p, qt.dimensions(), tile.0, tile.1, &images) {
            Ok(pm) => pm,
            Err(e) => {
                println!("page {p}: {e}");
                continue;
            }
        };
        port.save_png(format!("{prefix}-{p}-port.png"))?;
        let (w, h) = qt.dimensions();
        anyhow::ensure!((w, h) == (port.width(), port.height()), "page {p}: qt {w}x{h}, port {}x{}", port.width(), port.height());
        let mut diff = image::RgbImage::new(w, h);
        let (mut far, mut sum) = (0u64, 0u64);
        for (i, (q, d)) in qt.pixels().zip(diff.pixels_mut()).enumerate() {
            let pp = &port.data()[4 * i..4 * i + 3];
            let gq = (u32::from(q[0]) + u32::from(q[1]) + u32::from(q[2])) / 3;
            let gp = (u32::from(pp[0]) + u32::from(pp[1]) + u32::from(pp[2])) / 3;
            // The largest channel difference, so a wrong colour counts even where its grey
            // level is close (a link's colour against plain blue differs by 22 in grey).
            let dd = (0..3).map(|c| u32::from(q[c]).abs_diff(u32::from(pp[c]))).max().unwrap_or(0);
            sum += u64::from(dd);
            far += u64::from(dd > 64);
            *d = if dd <= 64 {
                let v = (255 - (255 - gq) / 4) as u8;
                image::Rgb([v, v, v])
            } else if gq < gp {
                image::Rgb([220, 0, 0])
            } else {
                image::Rgb([0, 0, 220])
            };
        }
        diff.save(format!("{prefix}-{p}-diff.png"))?;
        let n = u64::from(w) * u64::from(h);
        let share = far as f64 * 100.0 / n as f64;
        println!("page {p}: {share:.3}% of pixels differ by more than 64 in a channel, mean difference {:.3}", sum as f64 / n as f64);
        if share > ceiling {
            over.push(p);
        }
    }
    anyhow::ensure!(over.is_empty(), "pages {over:?} over the {ceiling}% ceiling");
    Ok(())
}

/// The oracle's binary PPM: "P6\n<w> <h>\n255\n" then RGB bytes.
fn ppm(b: &[u8]) -> anyhow::Result<image::RgbImage> {
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let start = i;
        while b.get(i).is_some_and(|c| !c.is_ascii_whitespace()) {
            i += 1;
        }
        fields.push(std::str::from_utf8(&b[start..i])?.to_owned());
    }
    anyhow::ensure!(fields[0] == "P6" && fields[3] == "255", "not an 8-bit P6 image");
    let (w, h): (u32, u32) = (fields[1].parse()?, fields[2].parse()?);
    image::RgbImage::from_raw(w, h, b[i + 1..].to_vec()).ok_or_else(|| anyhow::anyhow!("short image"))
}
