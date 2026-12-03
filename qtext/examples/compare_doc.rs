//! Lays out the document the Qt oracle built (its layout dump: frame, block and char formats,
//! text) with qtext, and diffs every block position and line against the oracle's own layout.
//! This checks layout separately from the HTML importer.
//!   compare_doc <oracle json> <qrc dir> <A|B>
#[path = "common/oracle.rs"]
mod oracle;
use qtext::font::Mode;
use qtext::fontdb::{FontDb, Platform};
use serde_json::Value as J;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let j: J = serde_json::from_str(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let mode = if a[3] == "A" { Mode::A } else { Mode::B };
    let mut db = FontDb::app_fonts(std::path::Path::new(&a[2]), mode, Platform::Wine).unwrap();
    if !j["rootFrame"]["children"].as_array().unwrap().is_empty() {
        println!("the root frame has child frames; not supported yet");
        std::process::exit(2);
    }
    let doc = oracle::load_doc(&j);
    let l = match qtext::layout::layout(&doc, &mut db) {
        Ok(l) => l,
        Err(e) => {
            println!("unsupported: {e:?}");
            std::process::exit(2);
        }
    };
    std::process::exit(if oracle::diff_layout(&j, &l) { 0 } else { 1 });
}
