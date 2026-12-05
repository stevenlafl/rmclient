//! The app's own CSS matcher, which decides the span-to-div rewrite and each img's width and
//! height before Qt sees the XHTML (docs/traces/epub-css-matcher.md; epub.md sections 3.3, 3.5).
//! It is a handful of regexes over the processed stylesheet texts, not a CSS engine, and its
//! quirks change output, so they are kept: the per-stylesheet loop that applies a `style`
//! attribute once per stylesheet, the first leftmost selector match, `.` in a selector meaning
//! any character, and the shorthand margin stopping the margin loop.
//!
//! Qt compiles QRegularExpression for PCRE2 with UTF and without UCP, so `\w`, `\d` and `\s` are
//! ASCII, and its bundled PCRE2 treats only LF as a newline; the pcre2 crate is built the same
//! way here. Qt matches over UTF-16, this over UTF-8: the same code points, so the same matches.

use pcre2::bytes::{Captures, Regex, RegexBuilder};
use std::sync::LazyLock;

/// The unset value of every result field (0x140d28a08).
const UNSET: f64 = -999.0;

/// One element as FUN_140714d90 records it: QXmlStreamReader::name() (the local name) and the
/// raw `class` and `style` attribute values (empty when absent).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Record {
    pub tag: String,
    pub class: String,
    pub style: String,
}

impl Record {
    pub fn new(tag: &str, class: &str, style: &str) -> Record {
        Record { tag: tag.into(), class: class.into(), style: style.into() }
    }
}

/// The match result (0x38 bytes): scales are fractions (0.5 for 50%), margins px, in QMarginsF
/// order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    pub width_scale: f64,
    pub height_scale: f64,
    pub margin_left: f64,
    pub margin_top: f64,
    pub margin_right: f64,
    pub margin_bottom: f64,
    /// None when no `display` was seen, else whether it was exactly `block`.
    pub display_block: Option<bool>,
}

impl Default for Match {
    fn default() -> Match {
        Match {
            width_scale: UNSET,
            height_scale: UNSET,
            margin_left: UNSET,
            margin_top: UNSET,
            margin_right: UNSET,
            margin_bottom: UNSET,
            display_block: None,
        }
    }
}

impl Match {
    fn margins_mut(&mut self) -> [&mut f64; 4] {
        [&mut self.margin_left, &mut self.margin_top, &mut self.margin_right, &mut self.margin_bottom]
    }
    fn margins(&self) -> [f64; 4] {
        [self.margin_left, self.margin_top, self.margin_right, self.margin_bottom]
    }

    /// FUN_140702b80: a later lookup overrides only the fields it sets (a scale above 0, a
    /// margin other than -999, a display seen).
    fn override_with(&mut self, b: &Match) {
        if b.width_scale > 0.0 {
            self.width_scale = b.width_scale;
        }
        if b.height_scale > 0.0 {
            self.height_scale = b.height_scale;
        }
        let bm = b.margins();
        for (a, v) in self.margins_mut().into_iter().zip(bm) {
            if v != UNSET {
                *a = v;
            }
        }
        if b.display_block.is_some() {
            self.display_block = b.display_block;
        }
    }

    /// FUN_140701030: scales multiply, margins add, display is ignored.
    fn accumulate(&mut self, b: &Match) {
        if b.width_scale > 0.0 {
            self.width_scale = b.width_scale * if self.width_scale > 0.0 { self.width_scale } else { 1.0 };
        }
        if b.height_scale > 0.0 {
            self.height_scale = b.height_scale * if self.height_scale > 0.0 { self.height_scale } else { 1.0 };
        }
        let bm = b.margins();
        for (a, v) in self.margins_mut().into_iter().zip(bm) {
            if v != UNSET {
                *a = v + if *a != UNSET { *a } else { 0.0 };
            }
        }
    }
}

/// QRegularExpression with the given options: 2 DotMatchesEverything, 4 Multiline.
fn build(pattern: &str, dotall: bool) -> Option<Regex> {
    RegexBuilder::new().utf(true).ucp(false).multi_line(true).dotall(dotall).build(pattern).ok()
}

static SCALE: LazyLock<Regex> = LazyLock::new(|| build(r"[\{|\s](width|height)\s*:\s*(\d+?.?\d+?)%", false).unwrap());
static MARGIN: LazyLock<Regex> = LazyLock::new(|| {
    build(
        r"(margin(\-(bottom|top|left|right))?:)\s*?(\d*px|auto|0)\s*(\d*px|auto|0)?\s*(\d*px|auto|0)?\s*(\d*px|auto|0)?\s*?",
        false,
    )
    .unwrap()
});
static DISPLAY: LazyLock<Regex> = LazyLock::new(|| build(r"[\{\s]display\s*:\s*([\w-]+)", false).unwrap());

fn cap<'a>(c: &'a Captures, i: usize) -> &'a str {
    c.get(i).map_or("", |m| std::str::from_utf8(m.as_bytes()).unwrap_or(""))
}

/// QString::toDouble on what the patterns capture: 0 when it is not a number.
fn to_double(s: &str) -> f64 {
    s.parse().unwrap_or(0.0)
}

/// FUN_140704f90 on a rule block (braces included) or a raw `style` attribute.
pub fn declarations(text: &str) -> Match {
    let mut r = Match::default();
    let b = text.as_bytes();
    // FUN_140705020: every match, the last per property wins.
    for c in SCALE.captures_iter(b).flatten() {
        let v = to_double(cap(&c, 2)) / 100.0;
        if cap(&c, 1) == "width" {
            r.width_scale = v;
        } else {
            r.height_scale = v;
        }
    }
    // FUN_1407044e0: per side, the first value; the shorthand by lastCapturedIndex, then stop.
    for c in MARGIN.captures_iter(b).flatten() {
        let v = |i| to_double(&cap(&c, i).replace("px", ""));
        match cap(&c, 1) {
            "margin-left:" => r.margin_left = v(4),
            "margin-right:" => r.margin_right = v(4),
            "margin-top:" => r.margin_top = v(4),
            "margin-bottom:" => r.margin_bottom = v(4),
            _ => {
                let last = (0..c.len()).rev().find(|&i| c.get(i).is_some()).unwrap_or(0);
                let (t, rt, bt, l) = match last {
                    4 => (v(4), v(4), v(4), v(4)),
                    5 => (v(4), v(5), v(4), v(5)),
                    6 => (v(4), v(5), v(6), v(5)),
                    7 => (v(4), v(5), v(6), v(7)),
                    _ => (UNSET, UNSET, UNSET, UNSET),
                };
                (r.margin_top, r.margin_right, r.margin_bottom, r.margin_left) = (t, rt, bt, l);
                break;
            }
        }
    }
    // FUN_140703c80: the first match only.
    if let Ok(Some(c)) = DISPLAY.captures(b) {
        r.display_block = Some(cap(&c, 1) == "block");
    }
    r
}

/// FUN_140702810 then FUN_140703550: the first rule block the selector regex finds, read as
/// declarations; unset when there is none or the pattern does not compile (a class token with a
/// regex metacharacter).
pub fn lookup(selector: &str, css: &str) -> Match {
    let pattern = r"(?<!\>)(^%1|[^\w\d\-]%1)(?:\s*|,[^{]+)(\{[^}]+\})".replace("%1", selector);
    let Some(re) = build(&pattern, true) else {
        log::warn!("invalid selector pattern for {selector:?}");
        return Match::default();
    };
    match re.captures(css.as_bytes()) {
        Ok(Some(c)) => declarations(cap(&c, 2)),
        _ => Match::default(),
    }
}

/// FUN_140702c20: one element against one stylesheet. Tag, then each `.class`, then each
/// `tag.class`, then the `style` attribute, each overriding what it sets.
pub fn element(rec: &Record, css: &str) -> Match {
    let mut r = lookup(&rec.tag, css);
    if !rec.class.is_empty() {
        let tokens: Vec<&str> = rec.class.split(' ').filter(|t| !t.is_empty()).collect();
        for t in &tokens {
            r.override_with(&lookup(&format!(".{t}"), css));
        }
        for t in &tokens {
            r.override_with(&lookup(&format!("{}.{t}", rec.tag), css));
        }
    }
    if !rec.style.is_empty() {
        r.override_with(&declarations(&rec.style));
    }
    r
}

/// FUN_1406ebe60: whether a `span` is written as `div`. The last stylesheet whose result has
/// a display decides; ancestors are not consulted.
pub fn span_is_block(rec: &Record, css: &[String]) -> bool {
    let mut value = false;
    for s in css {
        if let Some(b) = element(rec, s).display_block {
            value = b;
        }
    }
    value
}

/// FUN_1406e3390 with FUN_1407038c0: the element on top of `stack` and its ancestors down to and
/// including the first `body`, per stylesheet, everything accumulated.
pub fn image_match(stack: &[Record], css: &[String]) -> Match {
    let mut total = Match::default();
    for s in css {
        let mut r = Match::default();
        for rec in stack.iter().rev() {
            r.accumulate(&element(rec, s));
            if rec.tag == "body" {
                break;
            }
        }
        total.accumulate(&r);
    }
    total
}

/// QString::toInt(&ok, 10) on a `width` or `height` attribute, -1 when absent or not an int.
/// Only ASCII whitespace around the number is skipped (qlocale_tools.cpp:440-470,
/// qlocale.cpp:4909-4925; epub-css-matcher.md 12), so a no-break space makes it -1.
pub fn attr_int(v: Option<&str>) -> i32 {
    v.and_then(crate::epub::book::qt_to_int).unwrap_or(-1)
}

/// The page geometry the image box comes from: page size and the root frame's text margins.
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

impl Page {
    /// 1404 x 1872, 125 px left and right, 0 top and bottom (epub.md section 3.2).
    pub const DESKTOP: Page = Page { width: 1404.0, height: 1872.0, left: 125.0, right: 125.0, top: 0.0, bottom: 0.0 };
}

/// FUN_140710b40's arithmetic: from the `width` and `height` attributes, the image's own size
/// when one is missing (QImageReader::size, asked only then), and the matcher's result, the
/// width and height written back. `None` when `src` is empty, which leaves the element as is.
pub fn image_size(src: &str, width: Option<&str>, height: Option<&str>, intrinsic: impl FnOnce() -> (i32, i32), m: &Match, page: Page) -> Option<(f64, f64)> {
    if src.is_empty() {
        return None;
    }
    let bw = (page.width - (page.left + page.right)) as i32 as f64;
    let bh = (page.height - (page.top + page.bottom + 15.0)) as i32 as f64;
    let (mut w, mut h) = (attr_int(width) as f64, attr_int(height) as f64);
    if w < 0.0 || h < 0.0 {
        let (iw, ih) = intrinsic();
        let (iw, ih) = (iw as f64, ih as f64);
        if w < 0.0 && h < 0.0 {
            (w, h) = (iw, ih);
        } else if w < 0.0 {
            w = if ih == 0.0 { 0.0 } else { iw * h / ih };
        } else {
            h = if iw == 0.0 { 0.0 } else { ih * w / iw };
        }
    }
    let ratio = w / h;
    let (ws, hs) = (m.width_scale, m.height_scale);
    if ws > 0.0 && hs > 0.0 {
        (w, h) = (bw * ws, bh * hs);
    } else if ws > 0.0 {
        w = bw * ws;
        h = w / ratio;
    } else if hs > 0.0 {
        h = bh * hs;
        w = ratio * h;
    } else {
        w *= 227.0 / 72.0;
        h *= 227.0 / 72.0;
    }
    let side = |v: f64| if v == UNSET { 0.0 } else { v };
    let cw = bw as i32 - side(m.margin_right) as i32 - side(m.margin_left) as i32;
    let (cw, ch) = (cw as f64, bh);
    if w > cw {
        h = cw / ratio;
        w = cw;
    }
    if h > ch {
        w = ch * ratio;
        h = ch;
    }
    Some((w, h))
}

/// QString::number(v, 'g', 6): C's %.6g (qlocale.cpp:4122-4135).
pub fn number_g6(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{v:.5e}");
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let chop = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if !(-4..6).contains(&exp) {
        format!("{}e{}{:02}", chop(mant.to_string()), if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        chop(format!("{:.*}", (5 - exp) as usize, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn css(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn m(w: f64, h: f64, l: f64, t: f64, r: f64, b: f64) -> (f64, f64, [f64; 4]) {
        (w, h, [l, t, r, b])
    }

    fn got(x: &Match) -> (f64, f64, [f64; 4]) {
        (x.width_scale, x.height_scale, x.margins())
    }

    const U: f64 = UNSET;

    #[test]
    fn declaration_vectors() {
        // epub-css-matcher.md section 11, D1-D17.
        assert_eq!(got(&declarations("{ width: 50% }")), m(0.5, U, U, U, U, U));
        assert_eq!(got(&declarations("width: 50%")), m(U, U, U, U, U, U));
        assert_eq!(got(&declarations("height:30%; width:50%")), m(0.5, U, U, U, U, U));
        assert_eq!(got(&declarations("{ width: 5% }")), m(U, U, U, U, U, U));
        assert_eq!(got(&declarations("{ width: 12.5% }")), m(0.125, U, U, U, U, U));
        assert_eq!(got(&declarations("{ max-width: 50% }")), m(U, U, U, U, U, U));
        assert_eq!(got(&declarations("{ width: 300px }")), m(U, U, U, U, U, U));
        assert_eq!(got(&declarations("{ margin: 10px; margin-left: 30px }")), m(U, U, 10.0, 10.0, 10.0, 10.0));
        assert_eq!(got(&declarations("{ margin: 0 auto }")), m(U, U, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(got(&declarations("{ margin: 10px 20px 30px }")), m(U, U, 20.0, 10.0, 20.0, 30.0));
        assert_eq!(got(&declarations("{ margin: 1px 2px 3px 4px }")), m(U, U, 4.0, 1.0, 2.0, 3.0));
        assert_eq!(got(&declarations("{ margin: 0.5px }")), m(U, U, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(got(&declarations("{ margin-left: -10px }")), m(U, U, U, U, U, U));
        assert_eq!(got(&declarations("{ margin-left: 10px 20px }")), m(U, U, 10.0, U, U, U));
        assert_eq!(declarations("{color:red;display:block}").display_block, None);
        assert_eq!(declarations("{ display: none; display: block }").display_block, Some(false));
        assert_eq!(declarations("{ display: block!important }").display_block, Some(true));
        // section 6.2: margin-left before the shorthand is overwritten; a trailing em ends it.
        assert_eq!(got(&declarations("{ margin-left: 30px; margin: 10px }")), m(U, U, 10.0, 10.0, 10.0, 10.0));
        assert_eq!(got(&declarations("{ margin: 0 0 1em 0}")), m(U, U, 0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn selector_vectors() {
        // Section 5's table: lookup S over the text, widthScale 0.5 when it matches.
        let cases: &[(&str, &str, bool)] = &[
            ("img { width: 50% }", "img", true),
            ("img{width:50%}", "img", true),
            ("IMG { width: 50% }", "img", false),
            ("imgx { width: 50% }", "img", false),
            ("img {}", "img", false),
            ("p, img { width: 50% }", "img", true),
            ("img, p { width: 50% }", "img", true),
            ("div img { width: 50% }", "img", true),
            ("div img { width: 50% }", "div", false),
            ("div > p { width: 50% }", "p", false),
            ("div>p { width: 50% }", "p", true),
            ("img:first-child { width: 50% }", "img", false),
            ("#cover { width: 50% }", ".cover", true),
            (".img { width: 50% }", "img", true),
            ("img.big { width: 50% }", ".big", false),
            ("img.big { width: 50% }", "img.big", true),
            ("a.b { width: 50% }", ".b", false),
            ("/* img { width: 50% } */", "img", true),
            ("@media print { img { width: 50% } }", "img", true),
            ("img { width: 50% } img { width: 20% }", "img", true),
            ("x { font-family: a, b } .y { width:50% }", "a", true),
        ];
        for &(text, sel, yes) in cases {
            assert_eq!(lookup(sel, text).width_scale, if yes { 0.5 } else { U }, "{sel} in {text}");
        }
        // A class token with a metacharacter makes an invalid pattern: no match.
        assert_eq!(lookup(".a(b", ".a(b { width: 50% }"), Match::default());
    }

    #[test]
    fn span_vectors() {
        // S1-S8.
        let r = |c: &str, s: &str| Record::new("span", c, s);
        assert!(span_is_block(&r("calibre1", ""), &css(&[".calibre1 { display: block }"])));
        assert!(span_is_block(&r("", ""), &css(&["span { display: block }"])));
        assert!(!span_is_block(&r("x", ""), &css(&["span { display: block }\n.x { display: inline }"])));
        assert!(!span_is_block(&r("x", ""), &css(&[".x { display: block }", "span { display: inline }"])));
        assert!(span_is_block(&r("x", ""), &css(&[".x { display: block }", "p { color: red }"])));
        assert!(span_is_block(&r("", " display: block"), &css(&["p { color: red }"])));
        assert!(!span_is_block(&r("", "display: block"), &css(&["p { color: red }"])));
        assert!(!span_is_block(&r("", " display: block"), &css(&[])));
    }

    #[test]
    fn image_vectors() {
        // I1-I12: (stack above body, W x H attributes, css) -> width, height as written.
        let sty = " width: 50%; margin-left: 10px";
        let base = |above: &[Record], body_class: &str| {
            let mut v = vec![Record::new("html", "", ""), Record::new("body", body_class, "")];
            v.extend_from_slice(above);
            v
        };
        let img = |s: &str| Record::new("img", "", s);
        let div = |c: &str| Record::new("div", c, "");
        let cases: Vec<(Vec<Record>, (i32, i32), Vec<String>, &str, &str)> = vec![
            (base(&[img("")], ""), (200, 100), css(&[]), "630.556", "315.278"),
            (base(&[img("")], ""), (200, 100), css(&["img { width: 50% }"]), "577", "288.5"),
            (base(&[div("figure"), img("")], ""), (400, 300), css(&[".figure { width: 80% }\nimg { width: 50% }"]), "461.6", "346.2"),
            (base(&[div("figure"), img("")], ""), (400, 300), css(&["img { width: 50% }", ".figure { width: 80% }"]), "461.6", "346.2"),
            (base(&[img("")], "calibre"), (800, 600), css(&[".calibre { margin: 0 16px }\nimg { width: 100% }"]), "1122", "841.5"),
            (base(&[img(sty)], ""), (400, 300), css(&["p {}", "h1 {}"]), "288.5", "216.375"),
            (base(&[img(sty)], ""), (400, 300), css(&["p {}"]), "577", "432.75"),
            (base(&[img("")], ""), (100, 1000), css(&[]), "185.7", "1857"),
            (base(&[img("")], ""), (100, 100), css(&["img { height: 50% }"]), "928.5", "928.5"),
            (base(&[img("")], ""), (100, 100), css(&["img { width: 100%; height: 100% }"]), "1154", "1857"),
            (base(&[img("")], ""), (200, 100), css(&["html { width: 50% }"]), "630.556", "315.278"),
            // I12: the record of div.a leaked by an inline svg stays under p.
            (base(&[div("a"), Record::new("p", "", ""), img("")], ""), (200, 100), css(&[".a { width: 50% }"]), "577", "288.5"),
        ];
        for (k, (stack, (w, h), css, ew, eh)) in cases.into_iter().enumerate() {
            let mt = image_match(&stack, &css);
            let (gw, gh) = image_size("a.png", Some(&w.to_string()), Some(&h.to_string()), || unreachable!(), &mt, Page::DESKTOP).unwrap();
            assert_eq!((number_g6(gw).as_str(), number_g6(gh).as_str()), (ew, eh), "I{}", k + 1);
        }
    }

    #[test]
    fn intrinsic_size_and_attributes() {
        let none = Match::default();
        // Only the height given: width from the image's ratio, in doubles.
        let (w, h) = image_size("a", None, Some("100"), || (300, 200), &none, Page::DESKTOP).unwrap();
        assert_eq!((number_g6(w), number_g6(h)), ("472.917".into(), "315.278".into()));
        // "100px" is not an int, so the image is read.
        assert_eq!(attr_int(Some("100px")), -1);
        assert_eq!(attr_int(Some(" 42 ")), 42);
        // toInt skips ASCII whitespace only: a trailing no-break space fails.
        assert_eq!(attr_int(Some("100\u{a0}")), -1);
        assert_eq!(attr_int(Some("\t+7\n")), 7);
        assert_eq!(image_size("", Some("1"), Some("1"), || unreachable!(), &none, Page::DESKTOP), None);
    }

    #[test]
    fn g6() {
        for (v, s) in [(1154.0, "1154"), (288.5, "288.5"), (630.5555555, "630.556"), (1234567.0, "1.23457e+06"), (0.0001, "0.0001"), (0.00001234, "1.234e-05"), (999999.5, "1e+06")] {
            assert_eq!(number_g6(v), s);
        }
    }
}
