// SPDX-License-Identifier: LGPL-3.0-only
//! Prints, for each line of hex UTF-16 code units on stdin, the QCharAttributes bytes and the
//! script runs, one JSON object per line, in the same layout as the Qt oracle's breaks mode
//! (scripts/qtext-oracle), so the two can be diffed.
use qtext::breaks::{char_attributes, opt, scripts};
use std::io::BufRead;

fn main() {
    let options: u32 = std::env::args().nth(1).map_or(opt::TEXT_ENGINE, |s| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap());
    for line in std::io::stdin().lock().lines() {
        let s: Vec<u16> = line.unwrap().split_whitespace().map(|h| u16::from_str_radix(h, 16).unwrap()).collect();
        if s.is_empty() {
            continue;
        }
        let a = char_attributes(&s, options);
        let bytes: Vec<String> = a
            .iter()
            .map(|x| {
                let b = x.grapheme_boundary as u8
                    | (x.word_break as u8) << 1
                    | (x.sentence_boundary as u8) << 2
                    | (x.line_break as u8) << 3
                    | (x.white_space as u8) << 4
                    | (x.word_start as u8) << 5
                    | (x.word_end as u8) << 6
                    | (x.mandatory_break as u8) << 7;
                b.to_string()
            })
            .collect();
        let sc: Vec<String> = scripts(&s).iter().map(|(p, k)| format!("[{p}, {k}]")).collect();
        println!("{{\"scripts\": [{}], \"attributes\": [{}]}}", sc.join(", "), bytes.join(", "));
    }
}
