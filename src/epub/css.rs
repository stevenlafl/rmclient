//! Book stylesheet preprocessing, FUN_1406e7440 (docs/traces/epub.md section 3.4): the seven
//! regex rewrites the app applies, in order, to every manifest stylesheet before Qt sees it.
//! The @font-face loading (step 1 there) and the alias replacement (step 3) are not here yet.
//!
//! The app uses QRegularExpression (PCRE2 with UTF but without Unicode properties), so `\d`,
//! `\s` and `\w` are ASCII; the patterns here are built the same way. Each rewrite matches,
//! replaces inside the match, and searches on from just after its replacement, as the app's loops
//! do; offsets are byte offsets here and UTF-16 offsets in Qt, which agree because every
//! replacement is computed from the same match.

use regex::{Regex, RegexBuilder};
use std::sync::LazyLock;

/// The app's em size: 38 px at text scale 1 (0x140d27790).
pub const EM: f64 = 38.0;
/// devicescreen::Info's dpi (FUN_1403a4850), which the cm rewrite divides by 2.54; the pt rewrite
/// passes 227 as a literal (0x1406e7b1a).
pub const DPI: f64 = 227.0;

fn re(p: &str) -> Regex {
    // QRegularExpression::MultilineOption (4) only changes ^ and $, which no pattern uses.
    RegexBuilder::new(p).unicode(false).build().expect("pattern")
}

static LINE_HEIGHT: LazyLock<Regex> = LazyLock::new(|| re(r"line-height\s*:\s*(\d+\.?\d*)(?:em)?%?"));
static EM_LENGTH: LazyLock<Regex> = LazyLock::new(|| re(r"(?:\:|\s|\-)(\d*\.?\d+)(em|rem)(?:;|\s)"));
static FONT_SIZE_PERCENT: LazyLock<Regex> = LazyLock::new(|| re(r"font-size:\s*(\d+)(%)(?:;|\s)"));
static CM_LENGTH: LazyLock<Regex> = LazyLock::new(|| re(r"(?:\:|\s|\-)(\d*\.?\d+)(cm)(?:;|\s)"));
static PT_LENGTH: LazyLock<Regex> = LazyLock::new(|| re(r"(?:\:|\s|\-)(\d*\.?\d+)(pt)(?:;|\s)"));
static BACKGROUND_INITIAL: LazyLock<Regex> = LazyLock::new(|| re(r"(background(?:-color)?\s*:\s*initial\s*;?)"));
static JUSTIFY: LazyLock<Regex> = LazyLock::new(|| re(r"text-align:\s*(justify)"));

/// The (int) cast of a double as x86-64's cvttsd2si does it: toward zero, and 0x80000000 for a
/// value out of range or NaN.
fn trunc_i32(v: f64) -> i32 {
    if v.is_nan() || v >= 2147483648.0 || v <= -2147483649.0 { i32::MIN } else { v.trunc() as i32 }
}

/// QString::toDouble for what the patterns capture (digits with at most one dot).
fn to_double(s: &str) -> f64 {
    s.parse().unwrap_or(0.0)
}

/// QString::fromLocal8Bit on the app's Windows: the ANSI code page, Windows-1252 on an English or
/// Western European system (the code page depends on the Windows locale; this assumes 1252).
pub fn from_local_8bit(b: &[u8]) -> String {
    const HIGH: [u16; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f,
        0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    b.iter()
        .map(|&c| match c {
            0x80..=0x9f => char::from_u32(HIGH[(c - 0x80) as usize] as u32).expect("cp1252"),
            _ => c as char,
        })
        .collect()
}

/// The loop every rewrite shares: for each match, `edit` returns the replacements (start, end,
/// text) in the order the app applies them, and the search goes on after the last one.
fn rewrite_each(s: &mut String, re: &Regex, mut edit: impl FnMut(&regex::Captures) -> Option<Vec<(usize, usize, String)>>) -> i32 {
    let mut count = 0;
    let mut from = 0;
    loop {
        let Some(c) = re.captures_at(s, from) else { break };
        let whole_end = c.get(0).unwrap().end();
        match edit(&c) {
            None => from = whole_end,
            Some(edits) => {
                // Each edit is given in the string as it is after the edits before it.
                let edits: Vec<_> = edits;
                drop(c);
                let mut next = 0;
                for (start, end, text) in edits {
                    s.replace_range(start..end, &text);
                    next = start + text.len();
                }
                from = next;
                count += 1;
            }
        }
    }
    count
}

/// Step 1, FUN_1407061b0: a line-height not ending in % becomes a percentage, int(v * 100), with
/// 1 for a value at or below 1e-12. A trailing "em" stays ("1.2em" -> "120%em").
fn line_height(s: &mut String) -> i32 {
    rewrite_each(s, &LINE_HEIGHT, |c| {
        if c.get(0).unwrap().as_str().ends_with('%') {
            return None;
        }
        let g = c.get(1).unwrap();
        let mut v = to_double(g.as_str()).abs();
        if v <= 1e-12 {
            v = 1.0;
        }
        Some(vec![(g.start(), g.end(), format!("{}%", trunc_i32(v * 100.0)))])
    })
}

/// The unit rewrites, steps 2 to 5: the number becomes `value(number)` and the unit "px".
fn unit(s: &mut String, re: &Regex, value: impl Fn(f64) -> i32) -> i32 {
    rewrite_each(s, re, |c| {
        let (n, u) = (c.get(1).unwrap(), c.get(2).unwrap());
        let text = value(to_double(n.as_str())).to_string();
        let unit_start = n.start() + text.len();
        let unit_len = u.end() - u.start();
        Some(vec![(n.start(), n.end(), text), (unit_start, unit_start + unit_len, "px".to_string())])
    })
}

/// Steps 1 to 7 on one stylesheet's text, as FUN_1406e7440 runs them after the @font-face pass.
pub fn preprocess(css: &mut String, text_scale: f64) {
    let em = text_scale * EM;
    line_height(css);
    unit(css, &EM_LENGTH, |v| trunc_i32(v * em));
    unit(css, &FONT_SIZE_PERCENT, |v| trunc_i32(v / 100.0 * em));
    unit(css, &CM_LENGTH, |v| trunc_i32((v * (DPI / 2.54)).ceil()));
    unit(css, &PT_LENGTH, |v| trunc_i32((DPI / 72.0 * v).ceil()));
    *css = BACKGROUND_INITIAL.replace_all(css, "").into_owned();
    rewrite_each(css, &JUSTIFY, |c| {
        let g = c.get(1).unwrap();
        Some(vec![(g.start(), g.end(), "left".to_string())])
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str) -> String {
        let mut s = s.to_string();
        preprocess(&mut s, 1.0);
        s
    }

    #[test]
    fn line_height() {
        assert_eq!(run("p { line-height: 1.2 }"), "p { line-height: 120% }");
        assert_eq!(run("p { line-height: 1.2em }"), "p { line-height: 120%em }");
        assert_eq!(run("p { line-height: 150% }"), "p { line-height: 150% }");
        assert_eq!(run("p{line-height:0}"), "p{line-height:100%}");
        assert_eq!(run("a{line-height:1.5}b{line-height:2}"), "a{line-height:150%}b{line-height:200%}");
        // A trailing dot parses as QString::toDouble reads it.
        assert_eq!(run("p{line-height:2.}"), "p{line-height:200%}");
    }

    #[test]
    fn em_needs_a_delimiter_on_both_sides() {
        // 1.5 * 38 = 57; 0.5 * 38 = 19; rem too.
        assert_eq!(run("p { margin: 1.5em 0.5em; }"), "p { margin: 57px 19px; }");
        assert_eq!(run("p{text-indent:1.5rem;}"), "p{text-indent:57px;}");
        // No delimiter after the unit (end of block): unchanged.
        assert_eq!(run("p{margin:1em}"), "p{margin:1em}");
        // A negative value: the minus is the delimiter, so it stays.
        assert_eq!(run("p { text-indent: -2em; }"), "p { text-indent: -76px; }");
    }

    #[test]
    fn font_size_percent_and_absolute_units() {
        assert_eq!(run("p { font-size: 80%; }"), "p { font-size: 30px; }");
        // 2.54 cm is 227 px; 72 pt is 227 px; ceil.
        assert_eq!(run("p { width: 2.54cm; height: 1cm; }"), "p { width: 227px; height: 90px; }");
        assert_eq!(run("p { font-size: 12pt; }"), "p { font-size: 38px; }");
    }

    #[test]
    fn background_initial_and_justify() {
        // The space after the semicolon stays.
        assert_eq!(run("p { background-color: initial; color: red }"), "p {  color: red }");
        assert_eq!(run("p { text-align: justify }"), "p { text-align: left }");
    }

    #[test]
    fn local_8bit() {
        assert_eq!(from_local_8bit(b"a\x93b\x94\xe9"), "a\u{201c}b\u{201d}\u{e9}");
    }
}
