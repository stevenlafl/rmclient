//! The size of an inline SVG's image, FUN_140711990 (docs/traces/epub-svg-toc.md 1.6):
//! `QSvgRenderer(bytes).viewBox().size()` scaled into the image box with KeepAspectRatio, or the
//! box itself when that size is not valid. The viewBox rules are qtsvg 6.10.3's:
//! QSvgHandler::parse and startElement decide whether the renderer is valid
//! (qsvghandler.cpp:4108-4200), createSvgNode reads the root's width, height and viewBox
//! (qsvghandler.cpp:3484), QSvgUtils parses the numbers (qsvgutils.cpp). Not ported: the
//! content bounds a root without a usable viewBox or size falls back to, the use-cycle check
//! that invalidates a document, and gzip-compressed data.

use qtext::xml::{attribute_value, TokenType, XmlStreamReader};

/// QSvgUtils::toDouble(const QChar *&): the longest number at the start of `s`, and how much
/// of it was read.
fn to_double(s: &[u16]) -> (f64, usize) {
    let digit = |c: Option<&u16>| c.is_some_and(|&c| (b'0' as u16..=b'9' as u16).contains(&c));
    let mut i = 0;
    let mut t = String::new();
    if s.first() == Some(&(b'-' as u16)) {
        t.push('-');
        i += 1;
    } else if s.first() == Some(&(b'+' as u16)) {
        i += 1;
    }
    const MAX: usize = 255;
    while digit(s.get(i)) && t.len() < MAX {
        t.push(s[i] as u8 as char);
        i += 1;
    }
    if s.get(i) == Some(&(b'.' as u16)) && t.len() < MAX {
        t.push('.');
        i += 1;
    }
    while digit(s.get(i)) && t.len() < MAX {
        t.push(s[i] as u8 as char);
        i += 1;
    }
    let mut exponent = false;
    if matches!(s.get(i), Some(&c) if c == b'e' as u16 || c == b'E' as u16) && t.len() < MAX {
        exponent = true;
        t.push('e');
        i += 1;
        if matches!(s.get(i), Some(&c) if c == b'-' as u16 || c == b'+' as u16) && t.len() < MAX {
            t.push(s[i] as u8 as char);
            i += 1;
        }
        while digit(s.get(i)) && t.len() < MAX {
            t.push(s[i] as u8 as char);
            i += 1;
        }
    }
    let v = if !exponent && t.len() < 10 {
        // The int path: digits accumulated in an int, then divided by 10^decimals.
        let (neg, body) = t.strip_prefix('-').map_or((false, t.as_str()), |b| (true, b));
        let (mut ival, mut div) = (0i32, 1i32);
        let mut frac = false;
        for c in body.chars() {
            if c == '.' {
                frac = true;
                continue;
            }
            ival = ival.wrapping_mul(10).wrapping_add(c as i32 - '0' as i32);
            if frac {
                div = div.wrapping_mul(10);
            }
        }
        let v = if frac { ival as f64 / div as f64 } else { ival as f64 };
        if neg { -v } else { v }
    } else {
        // QByteArray::toDouble, 0 when it does not parse; then 0 unless a normal float.
        let v: f64 = t.parse().unwrap_or(0.0);
        if (v as f32).is_normal() { v } else { 0.0 }
    };
    (v, i)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    Percent,
    Px,
    Pc,
    Pt,
    Mm,
    Cm,
    In,
    Other,
}

fn trimmed(s: &[u16]) -> &[u16] {
    let ws = |c: &u16| char::from_u32(*c as u32).is_some_and(super::dom::qt_is_space);
    let start = s.iter().position(|c| !ws(c)).unwrap_or(s.len());
    let end = s.iter().rposition(|c| !ws(c)).map_or(start, |e| e + 1);
    &s[start..end]
}

/// QSvgUtils::parseLength.
fn parse_length(s: &[u16]) -> (f64, Unit) {
    let n = trimmed(s);
    if n.is_empty() {
        return (0.0, Unit::Other);
    }
    let ends = |suffix: &str| {
        let suf: Vec<u16> = suffix.encode_utf16().collect();
        n.ends_with(&suf)
    };
    let (n, unit) = if ends("%") {
        (&n[..n.len() - 1], Unit::Percent)
    } else {
        let unit = [("px", Unit::Px), ("pc", Unit::Pc), ("pt", Unit::Pt), ("mm", Unit::Mm), ("cm", Unit::Cm), ("in", Unit::In)].into_iter().find(|(s, _)| ends(s));
        match unit {
            Some((_, u)) => (&n[..n.len() - 2], u),
            None => (n, Unit::Px),
        }
    };
    (to_double(n).0, unit)
}

/// QSvgUtils::convertToPixels.
fn to_pixels(v: f64, unit: Unit) -> f64 {
    match unit {
        Unit::Pt => v * 1.25,
        Unit::Mm => v * 3.543307,
        Unit::Cm => v * 35.43307,
        Unit::In => v * 90.0,
        _ => v,
    }
}

/// splitWithDelimiter: split on runs of `[,\s]` (QRegularExpression's \s without UCP: ASCII
/// whitespace), empty parts skipped.
fn split_delimited(s: &[u16]) -> Vec<&[u16]> {
    s.split(|&c| c == b',' as u16 || matches!(c, 0x9..=0xd | 0x20)).filter(|p| !p.is_empty()).collect()
}

/// createSvgNode's viewBox: the attribute's four numbers, else (0, 0, width, height) when both
/// are non-zero, else None (an implicit viewBox). The pt test reads the unit last parsed (the
/// height's when it has one), since both parses share the variable.
fn root_view_box(width: &[u16], height: &[u16], view_box: &[u16]) -> Option<(f64, f64, f64, f64)> {
    let mut unit = Unit::Px;
    let mut w = 0.0;
    if !width.is_empty() {
        let (v, u) = parse_length(width);
        unit = u;
        w = if u != Unit::Pt { to_pixels(v, u) } else { v };
    }
    let mut h = 0.0;
    if !height.is_empty() {
        let (v, u) = parse_length(height);
        unit = u;
        h = if u != Unit::Pt { to_pixels(v, u) } else { v };
    }
    let parts = if view_box.is_empty() { Vec::new() } else { split_delimited(view_box) };
    if parts.len() == 4 {
        let n: Vec<f64> = parts.iter().map(|p| parse_length(trimmed(p)).0).collect();
        return Some((n[0], n[1], n[2], n[3]));
    }
    if w != 0.0 && h != 0.0 {
        if unit == Unit::Pt {
            w = to_pixels(w, Unit::Pt);
            h = to_pixels(h, Unit::Pt);
        }
        return Some((0.0, 0.0, w, h));
    }
    None
}

fn q_round(d: f64) -> i32 {
    qtext::css::qstring::q_round(d)
}

/// QSize::scaled(box, Qt::KeepAspectRatio), qsize.cpp:190.
fn scaled(s: (i32, i32), b: (i32, i32)) -> (i32, i32) {
    if s.0 == 0 || s.1 == 0 {
        return b;
    }
    let rw = (b.1 as i64 * s.0 as i64 / s.1 as i64) as i32;
    if rw <= b.0 { (rw, b.1) } else { (b.0, (b.0 as i64 * s.1 as i64 / s.0 as i64) as i32) }
}

/// The image size FUN_140711990 gives the cached SVG `bytes` in the image box `b`
/// (1154 x 1857 on desktop). Err for a root whose viewBox would come from its content.
pub fn image_size(bytes: &[u8], b: (i32, i32)) -> Result<(i32, i32), &'static str> {
    let Some(vb) = view_box(bytes)? else { return Ok(b) };
    // QRectF::toRect (qrect.h:888), then size().
    let (x, y, w, h) = vb;
    let s = (q_round(w + (x - q_round(x) as f64) / 2.0), q_round(h + (y - q_round(y) as f64) / 2.0));
    Ok(if s.0 >= 0 && s.1 >= 0 { scaled(s, b) } else { b })
}

/// QSvgRenderer::viewBoxF: Ok(None) for an invalid renderer (QRect()), Ok(Some) for an explicit
/// viewBox, Err when it would be the content's bounds.
fn view_box(bytes: &[u8]) -> Result<Option<(f64, f64, f64, f64)>, &'static str> {
    if bytes.starts_with(b"\x1f\x8b") {
        return Err("gzip-compressed SVG");
    }
    let mut r = XmlStreamReader::new(bytes);
    r.set_namespace_processing(false);
    let mut root: Option<Option<(f64, f64, f64, f64)>> = None;
    // QSvgHandler::m_skipNodes, reduced to what the parse result depends on.
    let mut skip: Vec<bool> = Vec::new();
    let mut remaining = 2048;
    let mut done = false;
    while !r.at_end() && !done {
        match r.read_next() {
            TokenType::StartElement => {
                let name = String::from_utf16_lossy(r.name().unwrap_or(&[]));
                if remaining == 0 || (root.is_none() && name != "svg") {
                    return Ok(None);
                }
                remaining -= 1;
                if root.is_none() {
                    let a = r.attributes();
                    let get = |n: &str| attribute_value(&a, n).unwrap_or(&[]).to_vec();
                    root = Some(root_view_box(&get("width"), &get("height"), &get("viewBox")));
                    skip.push(false);
                } else {
                    // A nested svg is skipped (Doc); an element inside a skipped one too.
                    skip.push(name == "svg" || skip.last() == Some(&true));
                }
            }
            TokenType::EndElement => {
                let name = String::from_utf16_lossy(r.name().unwrap_or(&[]));
                let doc_skip = skip.last() == Some(&true);
                skip.pop();
                remaining += 1;
                done = name == "svg" && !doc_skip;
            }
            _ => {}
        }
    }
    if r.has_error() {
        return Ok(None);
    }
    match root {
        None => Ok(None),
        // setViewBox: a null rectangle (0 x 0) is implicit, so the content's bounds.
        Some(Some((_, _, w, h))) if w == 0.0 && h == 0.0 => Err("SVG viewBox from its content's bounds"),
        Some(Some(vb)) => Ok(Some(vb)),
        Some(None) => Err("SVG viewBox from its content's bounds"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: (i32, i32) = (1154, 1857);

    #[test]
    fn trace_examples() {
        let s = |svg: &str| image_size(svg.as_bytes(), BOX);
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"><rect/></svg>"#), Ok((1154, 577)));
        assert_eq!(s(r#"<svg viewBox="0 0 50 100"/>"#), Ok((928, 1857)));
        assert_eq!(s(r#"<svg width="200" height="100"/>"#), Ok((1154, 577)));
        assert_eq!(s(r#"<svg viewBox="0 0 10.6 10.4"/>"#), Ok((1154, 1049)));
        assert_eq!(s(r#"<svg viewBox="0,0, 2000 3000"/>"#), Ok((1154, 1731)));
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"><rect></svg>"#), Ok(BOX), "not well-formed");
        assert_eq!(s(r#"<svg viewBox="0 0 0 50"/>"#), Ok(BOX));
        // name() is the local part even without namespace processing, so a prefixed root counts.
        assert_eq!(s(r#"<svg:svg xmlns:svg="x" viewBox="0 0 1 1"/>"#), Ok((1154, 1154)));
        assert_eq!(s(r#"<html viewBox="0 0 1 1"/>"#), Ok(BOX), "root must be named svg");
        assert!(s(r#"<svg viewBox="0 0 0 0"><rect width="5" height="5"/></svg>"#).is_err());
        assert!(s(r#"<svg width="10"><rect/></svg>"#).is_err());
        // pt reads the shared unit, the height's: width in pt with height in px is taken raw.
        assert_eq!(root_view_box(&u("8pt"), &u("10"), &[]), Some((0.0, 0.0, 8.0, 10.0)));
        assert_eq!(root_view_box(&u("8pt"), &u("10pt"), &[]), Some((0.0, 0.0, 10.0, 12.5)));
        assert_eq!(root_view_box(&u("1in"), &u("50%"), &[]), Some((0.0, 0.0, 90.0, 50.0)));
        // Trailing data after the root's end is not read.
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"/><junk"#), Ok((1154, 577)));
    }

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn numbers() {
        assert_eq!(to_double(&u("12.5px")), (12.5, 4));
        assert_eq!(to_double(&u("-.5")), (-0.5, 3));
        assert_eq!(to_double(&u("1e3")), (1000.0, 3));
        assert_eq!(to_double(&u("abc")), (0.0, 0));
        assert_eq!(scaled((0, 5), BOX), BOX);
    }
}
