//! The whole pipeline against the oracle: builds the document from the HTML with qtext (parser,
//! CSS, importer, the app's setup and block pass), diffs it against the document the oracle's Qt
//! built (root frame format, each block's text, separator, block format, block char format,
//! ranges, and the list or table object its formats name),
//! then lays out qtext's own document and diffs the layout.
//!   compare_import <html> <oracle json> <qrc dir> <A|B> [ltr|rtl]
//! QTEXT_SYSTEM_FONTS, a colon-separated list of folders, registers their fonts as the Windows
//! system fonts (FontDb::add_system_dir), to match an oracle run with QTEXT_ORACLE_FONTS.
#[path = "common/oracle.rs"]
mod oracle;
use qtext::font::Mode;
use qtext::fontdb::{FontDb, Platform};
use qtext::format::Format;
use serde_json::Value as J;

/// A format as the oracle dumps it: properties by id. The root frame's ObjectIndex is left out:
/// the oracle dumps it after layout created the frame, the port models only list indices.
fn normal(f: &Format) -> (i32, Vec<(u32, qtext::format::Value)>) {
    let mut p: Vec<_> = f.props.iter().filter(|(k, _)| !(*k == 0 && f.format_type == qtext::format::format_type::FRAME)).cloned().collect();
    p.sort_by_key(|(k, _)| *k);
    (f.format_type, p)
}

fn show(f: &Format) -> String {
    let (t, p) = normal(f);
    let mut s = format!("type {t}");
    for (k, v) in p {
        s += &format!(" {k:#x}={v:?}");
    }
    s
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let html = std::fs::read_to_string(&a[1]).unwrap();
    let j: J = serde_json::from_str(&std::fs::read_to_string(&a[2]).unwrap()).unwrap();
    let mode = if a[4] == "A" { Mode::A } else { Mode::B };
    let qt = oracle::load_doc(&j);
    let qrc = std::path::Path::new(&a[3]);
    let fonts = || {
        let mut db = FontDb::app_fonts(qrc, mode, Platform::Wine).unwrap();
        for d in std::env::var("QTEXT_SYSTEM_FONTS").unwrap_or_default().split(':').filter(|d| !d.is_empty()) {
            db.add_system_dir(std::path::Path::new(d)).unwrap();
            db.complete = true;
        }
        db
    };
    let metrics = qtext::css_glue::AppMetrics::new(fonts());
    // The book's direction, as the oracle's block pass got it (QTEXT_ORACLE_DIRECTION).
    let settings = qtext::app::Settings { direction: (a.get(5).map(String::as_str) == Some("rtl")) as i32, ..Default::default() };
    let port = match qtext::app::build_document(&html, &qtext::html::NoResources, &settings, Box::new(metrics)) {
        Ok(d) => d,
        Err(e) => {
            println!("import unsupported: {e:?}");
            std::process::exit(2);
        }
    };

    let mut bad = 0;
    let mut report = |what: String| {
        bad += 1;
        if bad <= 12 {
            println!("{what}");
        }
    };
    if normal(&qt.root_frame) != normal(&port.root_frame) {
        report(format!("root frame:\n  qt   {}\n  port {}", show(&qt.root_frame), show(&port.root_frame)));
    }
    if qt.blocks.len() != port.blocks.len() {
        report(format!("blocks: qt {}, port {}", qt.blocks.len(), port.blocks.len()));
    }
    for (i, (q, p)) in qt.blocks.iter().zip(&port.blocks).enumerate() {
        if q.text != p.text {
            report(format!(
                "block {i} text:\n  qt   {:?}\n  port {:?}",
                String::from_utf16_lossy(&q.text),
                String::from_utf16_lossy(&p.text)
            ));
        }
        if normal(&q.format) != normal(&p.format) {
            report(format!("block {i} format:\n  qt   {}\n  port {}", show(&q.format), show(&p.format)));
        }
        if normal(&q.char_format) != normal(&p.char_format) {
            report(format!("block {i} char format:\n  qt   {}\n  port {}", show(&q.char_format), show(&p.char_format)));
        }
        let qo = qt.object_for_format(&q.format).map(normal);
        let po = port.object_for_format(&p.format).map(normal);
        if qo != po {
            report(format!("block {i} list object:\n  qt   {qo:?}\n  port {po:?}"));
        }
        if q.sep != p.sep {
            report(format!("block {i} separator: qt {:#x}, port {:#x}", q.sep, p.sep));
        }
        let qt_t = qt.object_for_format(&q.char_format).map(normal);
        let port_t = port.object_for_format(&p.char_format).map(normal);
        if qt_t != port_t {
            report(format!("block {i} table object:\n  qt   {qt_t:?}\n  port {port_t:?}"));
        }
        let qr: Vec<_> = q.ranges.iter().map(|(s, l, f)| (*s, *l, normal(f))).collect();
        let pr: Vec<_> = p.ranges.iter().map(|(s, l, f)| (*s, *l, normal(f))).collect();
        if qr != pr {
            let mut s = format!("block {i} ranges:");
            for (s0, l, f) in &q.ranges {
                s += &format!("\n  qt   {s0}+{l} {}", show(f));
            }
            for (s0, l, f) in &p.ranges {
                s += &format!("\n  port {s0}+{l} {}", show(f));
            }
            report(s);
        }
    }
    let model_ok = bad == 0;
    println!("model: {} blocks, {bad} differ", qt.blocks.len());

    let mut db = fonts();
    // With QTEXT_ORACLE_FAMILIES=1 the oracle lists Qt's families and writing systems; every
    // family the port registered must be there with the same writing systems.
    let mut families_ok = true;
    if let Some(qf) = j["families"].as_array() {
        for (name, ws, _, _) in db.families() {
            let q = qf.iter().find(|f| f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&name)));
            let port: Vec<u64> = (0..34).filter(|i| ws & (1 << i) != 0).collect();
            let qt: Option<Vec<u64>> = q.map(|f| f["writingSystems"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect());
            if qt.as_ref() != Some(&port) {
                println!("family {name}: qt writing systems {qt:?}, port {port:?}");
                families_ok = false;
            }
        }
    }
    let l = match qtext::layout::layout(&port, &mut db) {
        Ok(l) => l,
        Err(e) => {
            println!("layout unsupported: {e:?}");
            std::process::exit(2);
        }
    };
    let layout_ok = oracle::diff_layout(&j, &l);
    std::process::exit(if model_ok && layout_ok && families_ok { 0 } else { 1 });
}
