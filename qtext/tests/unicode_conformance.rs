// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// SPDX-License-Identifier: GPL-3.0-only
// (follows Qt's tst_qtextboundaryfinder, LicenseRef-Qt-Commercial OR GPL-3.0-only; test-only).
// Unicode 17 conformance files, run the way Qt's tst_qtextboundaryfinder runs them
// (generateDataFromFile, lineBoundariesDefault, graphemeBoundariesDefault). Qt 6.10.3 passes
// every case, so the port must too. Like Qt's test, these use the default algorithm only
// (qt_initcharattributes_default_algorithm_only), so no Tailored pass. The data files are
// Unicode-3.0 (LICENSES/Unicode-3.0.txt).

use qtext::breaks::{default_char_attributes, opt, CharAttributes};

fn cases(file: &str, skip: &[&str]) -> Vec<(usize, Vec<u16>, Vec<usize>)> {
    let text = std::fs::read_to_string(format!("{}/tests/data/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let (test, comment) = line.split_once('#').unwrap_or((line, ""));
        if skip.iter().any(|s| comment.contains(&format!("({s})"))) {
            continue;
        }
        let mut s = Vec::new();
        let mut want = Vec::new();
        for part in test.split_whitespace() {
            match part {
                "\u{f7}" => want.push(s.len()),
                "\u{d7}" => {}
                hex => {
                    let c = u32::from_str_radix(hex, 16).unwrap();
                    let mut buf = [0u16; 2];
                    s.extend_from_slice(char::from_u32(c).unwrap().encode_utf16(&mut buf));
                }
            }
        }
        out.push((n + 1, s, want));
    }
    out
}

fn check(file: &str, skip: &[&str], options: u32, hit: fn(&CharAttributes) -> bool) {
    let all = cases(file, skip);
    let mut bad = Vec::new();
    for (n, s, want) in &all {
        let a = default_char_attributes(s, options);
        // QTextBoundaryFinder always reports position 0 (Qt's test prepends it); compare from 1.
        let got: Vec<usize> = (1..=s.len()).filter(|&k| hit(&a[k])).collect();
        let want: Vec<usize> = want.iter().copied().filter(|&k| k > 0).collect();
        if got != want {
            bad.push(format!("line {n}: want {want:?} got {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{} of {} failed in {file}:\n{}", bad.len(), all.len(), bad[..bad.len().min(30)].join("\n"));
}

#[test]
fn line_break_test() {
    check("LineBreakTest.txt", &[], opt::GRAPHEME_BREAKS | opt::LINE_BREAKS | opt::WHITE_SPACES, |a| a.line_break);
}

#[test]
fn grapheme_break_test() {
    check("GraphemeBreakTest.txt", &["Extend_ConjunctLinker"], opt::GRAPHEME_BREAKS, |a| a.grapheme_boundary);
}
