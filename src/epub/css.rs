//! Book stylesheet preprocessing, FUN_1406e7440 (docs/traces/epub.md section 3.4): the seven
//! regex rewrites the app applies, in order, to every manifest stylesheet before Qt sees it.
//! Also the @font-face parsing (step 1 there) and the alias replacement (step 3); loading the
//! font file and naming its family is the caller's.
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

/// QString::fromLocal8Bit as the app gets it: reMarkable.exe's manifest sets
/// `<activeCodePage>UTF-8</activeCodePage>`, so GetACP() is CP_UTF8 (Windows 10 1903 and later)
/// and Qt decodes with its own UTF-8 decoder, stateless (qstringconverter_p.h:387-404,
/// qstringconverter.cpp:958-995, the sequence rules at qstringconverter_p.h:199-290). An
/// initial byte-order mark is dropped, noncharacters are kept, and every byte that does not
/// start a valid sequence (a stray continuation, C0, C1, F5 and up, an overlong form, a
/// surrogate, past U+10FFFF, or a sequence cut short) becomes one U+FFFD and decoding resumes at
/// the next byte. That is not String::from_utf8_lossy, which replaces a maximal subpart once.
pub fn from_local_8bit(b: &[u8]) -> String {
    let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    let mut out = String::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let (need, min, init) = match c {
            0x00..=0x7f => {
                out.push(c as char);
                i += 1;
                continue;
            }
            0xc2..=0xdf => (2, 0x80, (c & 0x1f) as u32),
            0xe0..=0xef => (3, 0x800, (c & 0x0f) as u32),
            0xf0..=0xf4 => (4, 0x10000, (c & 0x07) as u32),
            _ => (0, 0, 0),
        };
        let mut uc = init;
        let mut ok = need > 0 && i + need <= b.len();
        if ok {
            for k in 1..need {
                let d = b[i + k];
                if d & 0xc0 != 0x80 {
                    ok = false;
                    break;
                }
                uc = (uc << 6) | (d & 0x3f) as u32;
            }
        }
        match ok.then(|| char::from_u32(uc)).flatten() {
            Some(ch) if uc >= min => {
                out.push(ch);
                i += need;
            }
            _ => {
                out.push('\u{fffd}');
                i += 1;
            }
        }
    }
    out
}

/// The loop every rewrite shares: for each match, `edit` returns the replacements (start, end,
/// text) in the order the app applies them, and the search goes on after the last one.
fn rewrite_each(s: &mut String, re: &Regex, mut edit: impl FnMut(&regex::Captures) -> Option<Vec<(usize, usize, String)>>) -> i32 {
    let mut count = 0;
    let mut from = 0;
    while let Some(c) = re.captures_at(s, from) {
        let whole_end = c.get(0).unwrap().end();
        match edit(&c) {
            None => from = whole_end,
            Some(edits) => {
                // Each edit is given in the string as it is after the edits before it.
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

/// One @font-face block as FUN_140703e40 reads it: the alias is the last `-family:` value up to
/// its `;` (quotes and trailing spaces kept; the colon must follow directly), the source the
/// first `url(...)` with every `"` and `'` removed, untrimmed and undecoded
/// (epub-svg-toc.md section 5.1).
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace {
    pub alias: String,
    pub src: String,
}

fn pcre(p: &str, multiline: bool) -> pcre2::bytes::Regex {
    pcre2::bytes::RegexBuilder::new().utf(true).ucp(false).multi_line(multiline).build(p).expect("pattern")
}

fn cap_str<'a>(c: &'a pcre2::bytes::Captures, i: usize) -> &'a str {
    c.get(i).map_or("", |m| std::str::from_utf8(m.as_bytes()).unwrap_or(""))
}

static FONT_FACE: LazyLock<pcre2::bytes::Regex> = LazyLock::new(|| pcre(r"@font-face\s*{([^}]+)}", true));
static FONT_FAMILY: LazyLock<pcre2::bytes::Regex> = LazyLock::new(|| pcre(r"(-family):\s*([^\;]+)\s*\;", true));
static FONT_SRC: LazyLock<pcre2::bytes::Regex> = LazyLock::new(|| pcre(r"url\s*\(([^\)]+)\)", false));

/// The @font-face blocks of a stylesheet's text as read (before the rewrites), the pairs kept
/// only when both alias and source are non-empty (FUN_1406d9330).
pub fn font_faces(css: &str) -> Vec<FontFace> {
    let mut out = Vec::new();
    for block in FONT_FACE.captures_iter(css.as_bytes()).flatten() {
        let body = cap_str(&block, 1);
        let alias = FONT_FAMILY.captures_iter(body.as_bytes()).flatten().last().map(|c| cap_str(&c, 2).to_string()).unwrap_or_default();
        let src = match FONT_SRC.captures(body.as_bytes()) {
            Ok(Some(c)) => cap_str(&c, 1).replace(['"', '\''], ""),
            _ => String::new(),
        };
        if !alias.is_empty() && !src.is_empty() {
            out.push(FontFace { alias, src });
        }
    }
    out
}

/// The font file's archive path: cleanPath(QFileInfo(stylesheet path).path() + "/" + src)
/// (FUN_1406e7440, line 1181545-1181617). The stylesheet path is its manifest href.
pub fn font_path(css_path: &str, src: &str) -> String {
    super::path::clean_path(&format!("{}/{src}", super::path::file_info_path(css_path)))
}

/// FUN_1406e7ca0's last step on applicationFontFamilies()[0]: in double quotes when it has a
/// space and does not already start with one.
pub fn quote_family(family: &str) -> String {
    if family.contains(' ') && !family.starts_with('"') { format!("\"{family}\"") } else { family.to_string() }
}

/// A loaded book font (context +0xe0): the alias, the file's archive path, the family to use.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedFont {
    pub alias: String,
    pub path: String,
    pub family: String,
}

/// FUN_140706930: every `font-family:` naming `alias` (inserted into the pattern unescaped) gets
/// `family` instead, each search going on after the replacement. Nothing when they are equal or
/// the pattern does not compile. Returns the count.
pub fn replace_alias(css: &mut String, alias: &str, family: &str) -> i32 {
    if alias == family {
        return 0;
    }
    let pattern = format!(r"(?:font-family\:\s*)({alias})(?:\s*!important)?(?:\s*;|,)");
    let Ok(re) = pcre2::bytes::RegexBuilder::new().utf(true).ucp(false).multi_line(true).build(&pattern) else {
        log::warn!("invalid font alias pattern for {alias:?}");
        return 0;
    };
    let mut count = 0;
    let mut from = 0;
    loop {
        let mut locs = re.capture_locations();
        let (start, end) = match re.captures_read_at(&mut locs, css.as_bytes(), from) {
            Ok(Some(_)) => locs.get(1).expect("group 1"),
            _ => break,
        };
        css.replace_range(start..end, family);
        from = start + family.len();
        count += 1;
    }
    count
}

/// FUN_140705a00 on one processed stylesheet: the loaded fonts in order, an alias already
/// replaced in this stylesheet skipped, a record with an empty alias or family skipped with
/// "Missing alias:". FUN_1406e94b0 runs it on every stylesheet, in list order, only when some
/// font loaded.
pub fn replace_aliases(css: &mut String, fonts: &[LoadedFont]) -> i32 {
    let mut done: Vec<&str> = Vec::new();
    let mut count = 0;
    for f in fonts {
        if done.contains(&f.alias.as_str()) {
            continue;
        }
        if f.alias.is_empty() || f.family.is_empty() {
            log::warn!("Missing alias: {:?} - resolved family: {:?}", f.alias, f.family);
            continue;
        }
        count += replace_alias(css, &f.alias, &f.family);
        done.push(&f.alias);
    }
    count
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
    fn font_face_blocks() {
        // epub-svg-toc.md 5.1.
        let f = font_faces("@font-face { font-family: \"Charis SIL\"; src: url(../Fonts/x.ttf); }");
        assert_eq!(f, vec![FontFace { alias: "\"Charis SIL\"".into(), src: "../Fonts/x.ttf".into() }]);
        let f = font_faces("@font-face {font-family: Foo ;src: url( \"a.ttf\" ), url(b.woff2)}");
        assert_eq!(f, vec![FontFace { alias: "Foo ".into(), src: " a.ttf ".into() }]);
        // The colon must follow -family; the last declaration needs its ;.
        assert!(font_faces("@font-face { font-family : Foo; src: url(a.ttf) }").is_empty());
        assert!(font_faces("@font-face { src: url(a.ttf); font-family: Foo }").is_empty());
        // The last -family wins.
        assert_eq!(font_faces("@font-face{font-family:A;x-family:B;src:url(a)}")[0].alias, "B");
        assert_eq!(font_path("OEBPS/Styles/main.css", "../Fonts/a.ttf"), "OEBPS/Fonts/a.ttf");
        assert_eq!(font_path("main.css", "./fonts/a.ttf"), "fonts/a.ttf");
        assert_eq!(quote_family("Charis SIL"), "\"Charis SIL\"");
        assert_eq!(quote_family("Gentium"), "Gentium");
    }

    #[test]
    fn alias_replacement() {
        let mut c = "p { font-family: \"MyFont\"; } h1 { font-family:\"MyFont\" !important; } b { font-family: \"MyFont\", serif }".to_string();
        assert_eq!(replace_alias(&mut c, "\"MyFont\"", "\"Charis SIL\""), 3);
        assert_eq!(c, "p { font-family: \"Charis SIL\"; } h1 { font-family:\"Charis SIL\" !important; } b { font-family: \"Charis SIL\", serif }");
        // Not at the end of a value list, and not without a delimiter.
        let mut c = "p { font-family: serif, MyFont; } q { font-family: MyFont }".to_string();
        assert_eq!(replace_alias(&mut c, "MyFont", "X"), 0);
        // The same alias twice in the records is replaced once; an empty family is skipped.
        let fonts = [
            LoadedFont { alias: "A".into(), path: "a".into(), family: "B".into() },
            LoadedFont { alias: "A".into(), path: "a2".into(), family: "C".into() },
            LoadedFont { alias: "D".into(), path: "d".into(), family: String::new() },
        ];
        let mut c = "p{font-family:A;}q{font-family:D;}".to_string();
        assert_eq!(replace_aliases(&mut c, &fonts), 1);
        assert_eq!(c, "p{font-family:B;}q{font-family:D;}");
    }

    #[test]
    fn local_8bit_is_qt_utf8() {
        assert_eq!(from_local_8bit("\u{feff}caf\u{e9} \u{1f600}".as_bytes()), "caf\u{e9} \u{1f600}");
        // One U+FFFD per bad byte: a cut sequence before ASCII, a stray continuation, an overlong
        // form, a surrogate, a cut sequence at the end.
        assert_eq!(from_local_8bit(b"\xe2\x82A\x80\xc0\xaf\xed\xa0\x80\xe2\x82"), "\u{fffd}\u{fffd}A\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}");
        // Noncharacters are kept.
        assert_eq!(from_local_8bit("\u{fffe}".as_bytes()), "\u{fffe}");
        // A lone Windows-1252 byte is invalid UTF-8.
        assert_eq!(from_local_8bit(b"\x93"), "\u{fffd}");
    }
}
