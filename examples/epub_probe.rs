//! The port's side of scripts/compare-epub-qt.sh, in the oracle's line formats
//! (../scripts/qtext-oracle/qtext-oracle.cpp imageMode, urlMode):
//!   cargo run --example epub_probe -- image < hex lines    {"width", "height"} per line
//!   cargo run --example epub_probe -- url < pair lines     {"path"} per "hex base<TAB>hex rel"
//! url inputs are UTF-8 hex; the path is printed as UTF-16 code units in hex, as the oracle does.
use rmclient::epub::{imagesize::qimage_size, url::resource_path};
use std::io::{BufRead, Write};

fn main() {
    let mode = std::env::args().nth(1).expect("image or url");
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        match mode.as_str() {
            "image" => {
                let (w, h) = qimage_size(&hex::decode(line.trim()).unwrap());
                writeln!(out, "{{\"width\": {w}, \"height\": {h}}}").unwrap();
            }
            "url" => {
                let (b, r) = line.split_once('\t').expect("tab");
                let s = |h: &str| String::from_utf8(hex::decode(h).unwrap()).expect("UTF-8 input");
                let p: String = resource_path(&s(b), &s(r)).encode_utf16().map(|u| format!("{u:04x}")).collect();
                writeln!(out, "{{\"path\": \"{p}\"}}").unwrap();
            }
            _ => panic!("mode is image or url"),
        }
    }
}
