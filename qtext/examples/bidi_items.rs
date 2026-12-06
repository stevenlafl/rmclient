// SPDX-License-Identifier: LGPL-3.0-only
//! Itemizes each line of hex UTF-16 code units on stdin as the Qt oracle's bidi mode does
//! (scripts/qtext-oracle/oracle_bidi.h: a QTextEngine with no block, so no format runs and no
//! object handlers) and prints one JSON object per line: hasBidi, the items as [position, bidi
//! level, script, flags] and bidiReorder's visual order, or the reason qtext refuses the string.
//!   bidi_items <ltr|rtl> < lines.hex
use qtext::bidi::{bidi_reorder, levels};
use qtext::itemize::{itemize, ItemizeOptions};
use std::io::{BufRead, Write};

fn main() {
    let rtl = match std::env::args().nth(1).as_deref() {
        Some("rtl") => true,
        Some("ltr") => false,
        _ => panic!("usage: bidi_items <ltr|rtl> < lines.hex"),
    };
    let out = std::io::stdout();
    let mut out = std::io::BufWriter::new(out.lock());
    for line in std::io::stdin().lock().lines() {
        let s: Vec<u16> = line.unwrap().split_whitespace().map(|h| u16::from_str_radix(h, 16).unwrap()).collect();
        if s.is_empty() {
            continue;
        }
        let items = match itemize(&s, &[], ItemizeOptions { rtl, ..Default::default() }) {
            Ok(i) => i,
            Err(e) => {
                writeln!(out, "{{\"unsupported\": \"{e:?}\"}}").unwrap();
                continue;
            }
        };
        let has_bidi = levels(&s, rtl).unwrap().1;
        let lv: Vec<u8> = items.iter().map(|i| i.bidi_level).collect();
        let it: Vec<String> = items.iter().map(|i| format!("[{}, {}, {}, {}]", i.position, i.bidi_level, i.script, i.flags as u8)).collect();
        let order: Vec<String> = bidi_reorder(&lv).iter().map(|o| o.to_string()).collect();
        writeln!(out, "{{\"hasBidi\": {has_bidi}, \"items\": [{}], \"order\": [{}]}}", it.join(", "), order.join(", ")).unwrap();
    }
}
