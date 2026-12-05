//! The app's QtSvg (qsvg, Qt 6.10.3), the one SVG renderer every SVG rmclient draws goes
//! through: imported templates, EPUB inline SVGs and SVG files, SVG covers, the app's icons and
//! illustrations.
//!
//! The app never sets QtSvg options (no setOptions import), so QSvgRenderer runs with the default
//! QtSvg::Options: the SVG Tiny 1.2 elements plus mask, marker, symbol, pattern and part of the
//! filters. Three layers:
//!
//! 1. [load] walks the document the way QSvgHandler does (qsvghandler.cpp:4106-4420) and writes
//!    the tree QSvgHandler builds as plain SVG: whether the document is valid, which elements
//!    become nodes, and where they land. Where QtSvg and resvg disagree about what is drawn, the
//!    rewrite follows QtSvg (each rule is checked against the app's Qt6Svg.dll in the oracle,
//!    client/scripts/qtext-oracle.sh svgs, and pinned by a test below):
//!    - the root must be named `svg`; an XML error before the root's end, more than 2048
//!      unfinished elements, or a gzip stream that does not inflate to SVG makes it invalid;
//!    - an element no factory knows (clipPath, title, desc, textPath, ...) is no node, but its
//!      children are still read and added to the enclosing node, so a clipPath outside defs is
//!      drawn as shapes; `a`, `switch`-less utilities and `foreignObject` are transparent the
//!      same way;
//!    - a nested `svg` is skipped with everything in it;
//!    - a node is added only where QSvgHandler adds it (shapes and groups into structure nodes,
//!      tspan into text, filter primitives into filter);
//!    - properties QtSvg has no parser for are dropped: clip-path, shape-rendering and the rest
//!      of [IGNORED], so resvg cannot apply them;
//!    - an `image` needs a positive width and height, is stretched over them
//!      (preserveAspectRatio is not read) and is sampled bilinearly (SmoothPixmapTransform)
//!      unless image-rendering is optimizeSpeed;
//!    - filters run in sRGB (QtSvg has no color-interpolation-filters).
//! 2. The geometry is QtSvg's, not resvg's: viewBoxF (the attribute, else width x height, else
//!    the content's bounds as QSvgNode::bounds computes them), defaultSize and
//!    mapSourceToTarget's stretch (the root's preserveAspectRatio is never read), all here.
//!    The rewritten root has no viewBox, so resvg's user space is the document's.
//! 3. resvg fills the pixels (antialiased, as initPainter's hints).
//!
//! APPROX: resvg's rasterizer, text shaping and font matching, gradients and filter maths are not
//! Qt's; `<style>` rules apply to the whole document where QtSvg applies a rule only to elements
//! after it; SVG fonts, textArea, solidColor, animations (the document is drawn as at time 0
//! without them) and `use` cycles (QtSvg discards the document) are not ported.

use resvg::tiny_skia::{self, Pixmap, PixmapMut, Transform};
use resvg::usvg;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

// ---------------------------------------------------------------------------------------------
// QSvgUtils numbers and lengths (qsvgutils.cpp)

/// QSvgUtils::toDouble(const QChar *&): the longest number at the start of `s`, and how much
/// of it was read.
pub(crate) fn to_double(s: &[u16]) -> (f64, usize) {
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
pub(crate) enum Unit {
    Percent,
    Px,
    Pc,
    Pt,
    Mm,
    Cm,
    In,
    Other,
}

fn qt_space(c: u16) -> bool {
    char::from_u32(u32::from(c)).is_some_and(crate::epub::dom::qt_is_space)
}

fn trimmed(s: &[u16]) -> &[u16] {
    let start = s.iter().position(|c| !qt_space(*c)).unwrap_or(s.len());
    let end = s.iter().rposition(|c| !qt_space(*c)).map_or(start, |e| e + 1);
    &s[start..end]
}

/// QSvgUtils::parseLength.
pub(crate) fn parse_length(s: &[u16]) -> (f64, Unit) {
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
pub(crate) fn to_pixels(v: f64, unit: Unit) -> f64 {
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

pub(crate) type RectF = (f64, f64, f64, f64);

/// createSvgNode's viewBox: the attribute's four numbers, else (0, 0, width, height) when both
/// are non-zero, else None (an implicit viewBox). The pt test reads the unit last parsed (the
/// height's when it has one), since both parses share the variable.
pub(crate) fn root_view_box(width: &[u16], height: &[u16], view_box: &[u16]) -> Option<RectF> {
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

pub(crate) fn q_round(d: f64) -> i32 {
    qtext::css::qstring::q_round(d)
}

/// QRectF::toRect (qrect.h:888).
pub fn to_rect(r: RectF) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = r;
    (q_round(x), q_round(y), q_round(w + (x - q_round(x) as f64) / 2.0), q_round(h + (y - q_round(y) as f64) / 2.0))
}

// ---------------------------------------------------------------------------------------------
// gzip (qsvgtinydocument.cpp)

/// hasSvgHeader (qsvgtinydocument.cpp:48): the text, trimmed, starts with `<svg` or
/// `<!DOCTYPE svg`, or starts with `<?xml` or `<!--` and holds either. QTextStream decodes it;
/// UTF-8 (lossy) here, UTF-16 is not ported.
pub fn has_svg_header(buf: &[u8]) -> bool {
    let s = String::from_utf8_lossy(buf);
    let t = s.trim_matches(|c: char| crate::epub::dom::qt_is_space(c));
    if t.starts_with("<svg") || t.starts_with("<!DOCTYPE svg") {
        return true;
    }
    (t.starts_with("<?xml") || t.starts_with("<!--")) && (t.contains("<!DOCTYPE svg") || t.contains("<svg"))
}

/// qt_inflateSvgzDataFrom with doCheckContent: every gzip member inflated (zlib with
/// MAX_WBITS + 16), None on a stream error or when the first 4096-byte chunk's output fails
/// hasSvgHeader. A stream cut short keeps what inflated.
pub fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut d = flate2::read::MultiGzDecoder::new(data);
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let mut checked = false;
    loop {
        match d.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if !checked && out.len() >= 4096 {
                    if !has_svg_header(&out) {
                        return None;
                    }
                    checked = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(_) => return None,
        }
    }
    if !checked && !has_svg_header(&out) {
        return None;
    }
    Some(out)
}

/// QSvgTinyDocument::isLikelySvg (qsvgtinydocument.cpp:550), the svg image plugin's test: at
/// least 8 bytes; gzip data must inflate to 8 bytes or more from its first 4096 bytes; then
/// hasSvgHeader on (the inflated part of) the first 4096 bytes.
pub fn is_likely_svg(data: &[u8]) -> bool {
    use std::io::Read;
    let head = &data[..data.len().min(4096)];
    if head.len() < 8 {
        return false;
    }
    if head.starts_with(&[0x1f, 0x8b]) {
        let mut d = flate2::read::GzDecoder::new(head);
        let mut out = vec![0u8; 4096];
        let mut n = 0;
        while n < out.len() {
            match d.read(&mut out[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(_) => break,
            }
        }
        return n >= 8 && has_svg_header(&out[..n]);
    }
    has_svg_header(head)
}

// ---------------------------------------------------------------------------------------------
// QSvgHandler's walk

/// What a QSvgHandler node is, for the parent checks.
#[derive(Clone, Copy, PartialEq, Debug)]
enum NodeType {
    Doc,
    Group,
    Defs,
    Switch,
    Mask,
    Symbol,
    Marker,
    Pattern,
    Filter,
    FeMerge,
    Fe,
    Text,
    Textarea,
    Tspan,
    Shape,
    Anim,
}

impl NodeType {
    /// The node types QSvgHandler adds group and graphics children to.
    fn structure(self) -> bool {
        matches!(self, Self::Doc | Self::Group | Self::Defs | Self::Switch | Self::Mask | Self::Symbol | Self::Marker | Self::Pattern)
    }
}

/// The factories of qsvghandler.cpp:3730-3990 in the order startElement tries them.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Factory {
    Group(NodeType),
    Graphics(NodeType),
    Filter(NodeType),
    Animation,
    Util,
    Style,
    StyleUtil,
    Unknown,
}

fn factory(name: &str) -> Factory {
    use Factory::*;
    match name {
        "defs" => Group(NodeType::Defs),
        "filter" => Group(NodeType::Filter),
        "g" => Group(NodeType::Group),
        "mask" => Group(NodeType::Mask),
        "marker" => Group(NodeType::Marker),
        "svg" => Group(NodeType::Doc),
        "switch" => Group(NodeType::Switch),
        "symbol" => Group(NodeType::Symbol),
        "pattern" => Group(NodeType::Pattern),
        "circle" | "ellipse" | "image" | "line" | "path" | "polygon" | "polyline" | "rect" | "use" | "video" => Graphics(NodeType::Shape),
        "text" => Graphics(NodeType::Text),
        "textArea" => Graphics(NodeType::Textarea),
        "tspan" => Graphics(NodeType::Tspan),
        "feMerge" => Filter(NodeType::FeMerge),
        "feColorMatrix" | "feGaussianBlur" | "feOffset" | "feMergeNode" | "feComposite" | "feFlood" | "feBlend" => Filter(NodeType::Fe),
        "feComponentTransfer" | "feConvolveMatrix" | "feDiffuseLighting" | "feDisplacementMap" | "feDropShadow" | "feFuncA" | "feFuncB" | "feFuncG" | "feFuncR" | "feImage" | "feMorphology"
        | "feSpecularLighting" | "feTile" | "feTurbulence" => Filter(NodeType::Fe),
        "animate" | "animateColor" | "animateMotion" | "animateTransform" => Animation,
        "a" | "audio" | "discard" | "foreignObject" | "handler" | "hkern" | "metadata" | "mpath" | "prefetch" | "script" | "set" | "style" | "tbreak" => Util,
        "font" | "linearGradient" | "radialGradient" | "solidColor" => Style,
        "font-face" | "font-face-name" | "font-face-src" | "font-face-uri" | "glyph" | "missing-glyph" | "stop" => StyleUtil,
        _ => Unknown,
    }
}

/// Presentation properties QtSvg has no parser for (none of these names occurs in qtsvg's
/// sources), which resvg would otherwise apply. Dropped from attributes, `style` attributes and
/// `<style>` sheets.
const IGNORED: &[&str] = &[
    "clip-path",
    "clip-rule",
    "shape-rendering",
    "text-rendering",
    "paint-order",
    "mix-blend-mode",
    "isolation",
    "letter-spacing",
    "word-spacing",
    "text-decoration",
    "dominant-baseline",
    "alignment-baseline",
    "baseline-shift",
    "writing-mode",
    "font-kerning",
    "font-stretch",
    "transform-origin",
    "color-interpolation-filters",
    "textLength",
    "lengthAdjust",
    "mask-type",
];

/// One element of the rewritten document.
#[derive(Debug, Default)]
struct OutElem {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<OutChild>,
}

#[derive(Debug)]
enum OutChild {
    Elem(usize),
    Text(String),
}

fn s16(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

/// The image-rendering value QtSvg reads (parseRenderingHints: auto, optimizeSpeed,
/// optimizeQuality) as resvg's: optimizeSpeed turns SmoothPixmapTransform off (nearest), the
/// others leave it on (bilinear, resvg's `smooth`). Anything else is not read.
fn image_rendering(v: &str) -> Option<&'static str> {
    match v.trim() {
        "optimizeSpeed" => Some("optimizeSpeed"),
        "auto" | "optimizeQuality" => Some("smooth"),
        _ => None,
    }
}

/// A CSS declaration list with the properties QtSvg ignores taken out, and `extra` too.
fn filter_declarations(css: &str, extra: &[&str]) -> String {
    css.split(';')
        .filter_map(|d| {
            let Some((name, value)) = d.split_once(':') else { return Some(d.to_string()) };
            let n = name.trim();
            if IGNORED.contains(&n) || extra.contains(&n) {
                return None;
            }
            if n == "image-rendering" {
                return image_rendering(value).map(|v| format!("{name}:{v}"));
            }
            Some(d.to_string())
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// A style sheet with filter_declarations applied inside every block.
fn filter_sheet(css: &str, extra: &[&str]) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        let close = rest.find('}').unwrap_or(rest.len());
        out.push_str(&filter_declarations(&rest[..close], extra));
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

/// The root element's sizing attributes, as createSvgNode reads them.
#[derive(Clone, Debug, Default)]
struct RootAttrs {
    width: Vec<u16>,
    height: Vec<u16>,
    view_box: Vec<u16>,
}

/// QSvgHandler::parse over `data` (already inflated): None for an invalid document, else the
/// root's attributes and the rewritten document.
fn walk(data: &[u8]) -> Option<(RootAttrs, Vec<OutElem>)> {
    use qtext::xml::{TokenType, XmlStreamReader};
    #[derive(Clone, Copy, PartialEq)]
    enum Skip {
        Graphics,
        Style,
        Unknown,
        Doc,
    }
    let mut r = XmlStreamReader::new(data);
    r.set_namespace_processing(false);
    let mut out: Vec<OutElem> = Vec::new();
    // m_nodes: the node type and its element in `out` (None when not written).
    let mut nodes: Vec<(NodeType, Option<usize>)> = Vec::new();
    let mut skips: Vec<Skip> = Vec::new();
    // The style element whose stops are being read (m_style), and the style sheet being read.
    let mut style: Option<usize> = None;
    let mut in_style: Option<usize> = None;
    let mut root: Option<RootAttrs> = None;
    let mut remaining = 2048;
    let mut done = false;
    let add = |out: &mut Vec<OutElem>, parent: Option<usize>, e: OutElem| -> usize {
        out.push(e);
        let i = out.len() - 1;
        if let Some(p) = parent {
            out[p].children.push(OutChild::Elem(i));
        }
        i
    };
    while !r.at_end() && !done {
        match r.read_next() {
            TokenType::StartElement => {
                if remaining == 0 {
                    return None;
                }
                remaining -= 1;
                let name = s16(r.name().unwrap_or(&[]));
                if root.is_none() && name != "svg" {
                    return None;
                }
                if root.is_some() && name == "svg" {
                    skips.push(Skip::Doc);
                }
                if skips.last() == Some(&Skip::Doc) {
                    // Inside a skipped nested svg nothing is pushed (but the nested svg itself).
                    continue;
                }
                let attrs = r.attributes().to_vec();
                let get = |n: &str| qtext::xml::attribute_value(&attrs, n).unwrap_or(&[]).to_vec();
                let top = nodes.last().copied();
                let elem = |name: &str| OutElem { name: name.to_string(), attrs: copy_attrs(&attrs, name), children: Vec::new() };
                let mut pushed: Option<(NodeType, Option<usize>)> = None;
                match factory(&name) {
                    Factory::Group(t) => {
                        if root.is_none() {
                            root = Some(RootAttrs { width: get("width"), height: get("height"), view_box: get("viewBox") });
                            let mut e = elem("svg");
                            e.attrs.retain(|(k, _)| !matches!(k.as_str(), "width" | "height" | "viewBox" | "preserveAspectRatio" | "x" | "y"));
                            let i = add(&mut out, None, e);
                            pushed = Some((NodeType::Doc, Some(i)));
                        } else if let Some((pt, po)) = top.filter(|(pt, _)| pt.structure()) {
                            let _ = pt;
                            let i = add(&mut out, po, elem(&name));
                            pushed = Some((t, Some(i)));
                        }
                    }
                    Factory::Graphics(t) => match top {
                        Some((pt, po)) if pt.structure() && t != NodeType::Tspan => {
                            let ok = name != "image" || image_ok(&get("xlink:href"), &get("href"), &get("width"), &get("height"));
                            let i = (ok && name != "video").then(|| add(&mut out, po, elem(&name)));
                            pushed = Some((t, i));
                        }
                        Some((NodeType::Text | NodeType::Textarea, po)) if t == NodeType::Tspan => {
                            let i = add(&mut out, po, elem(&name));
                            pushed = Some((t, Some(i)));
                        }
                        _ => {}
                    },
                    Factory::Filter(t) => match top {
                        Some((NodeType::Filter, po)) => pushed = Some((t, Some(add(&mut out, po, elem(&name))))),
                        Some((NodeType::FeMerge, po)) if name == "feMergeNode" => pushed = Some((t, Some(add(&mut out, po, elem(&name))))),
                        _ => {}
                    },
                    Factory::Animation => pushed = Some((NodeType::Anim, None)),
                    Factory::Util => {
                        if name == "style" {
                            let ty = s16(&get("type"));
                            let has_type = qtext::xml::attribute_value(&attrs, "type").is_some();
                            if !has_type || ty.eq_ignore_ascii_case("text/css") {
                                let i = add(&mut out, Some(0), OutElem { name: "style".into(), ..Default::default() });
                                in_style = Some(i);
                            }
                        }
                    }
                    Factory::Style => {
                        style = None;
                        if matches!(name.as_str(), "linearGradient" | "radialGradient") {
                            style = Some(add(&mut out, Some(0), elem(&name)));
                        }
                    }
                    Factory::StyleUtil => {
                        if name == "stop"
                            && let Some(s) = style
                        {
                            add(&mut out, Some(s), elem("stop"));
                        }
                    }
                    Factory::Unknown => {
                        skips.push(Skip::Unknown);
                        continue;
                    }
                }
                match pushed {
                    Some(n) => {
                        nodes.push(n);
                        skips.push(Skip::Graphics);
                    }
                    None => skips.push(Skip::Style),
                }
            }
            TokenType::EndElement => {
                let name = s16(r.name().unwrap_or(&[]));
                let node = skips.last().copied();
                if node == Some(Skip::Doc) && name != "svg" {
                    remaining += 1;
                    continue;
                }
                skips.pop();
                remaining += 1;
                if name == "style" {
                    in_style = None;
                }
                if node == Some(Skip::Unknown) {
                    continue;
                }
                if node == Some(Skip::Graphics) {
                    nodes.pop();
                } else if style.is_some() && skips.last().is_some_and(|s| *s != Skip::Style) {
                    style = None;
                }
                done = name == "svg" && node != Some(Skip::Doc);
            }
            TokenType::Characters => {
                let text = s16(r.text().unwrap_or(&[]));
                if let Some(s) = in_style {
                    out[s].children.push(OutChild::Text(text));
                    continue;
                }
                if skips.is_empty() || skips.last() == Some(&Skip::Unknown) || skips.last() == Some(&Skip::Doc) {
                    continue;
                }
                if let Some((NodeType::Text | NodeType::Textarea | NodeType::Tspan, Some(o))) = nodes.last().copied() {
                    out[o].children.push(OutChild::Text(text));
                }
            }
            _ => {}
        }
    }
    if r.has_error() {
        return None;
    }
    Some((root?, out))
}

/// What bounds_document takes out of every declaration (fill is then set black).
const BOUNDS_DROP: &[&str] = &["mask", "filter", "marker", "marker-start", "marker-mid", "marker-end", "display", "opacity", "fill"];

/// The rewritten document resvg draws.
fn document(out: &[OutElem]) -> String {
    let mut s = String::new();
    write_elem(out, 0, &mut s, true, false);
    s
}

/// The document whose shapes give QSvgNode::bounds (checked against the app's Qt6Svg.dll):
/// defs, mask and pattern content counts as if drawn, and so do shapes with display none,
/// visibility hidden, no fill or opacity 0; markers, symbols and filters do not. So those
/// three are left out, the others become groups, mask, filter and marker references go, and
/// every element is displayed and filled (a fill does not change a bounds; a stroke does).
fn bounds_document(out: &[OutElem]) -> String {
    let mut s = String::new();
    write_elem(out, 0, &mut s, true, true);
    s
}

/// createImageNode's checks: a non-empty (trimmed) href, xlink:href first, and a positive
/// width and height.
fn image_ok(xlink: &[u16], href: &[u16], w: &[u16], h: &[u16]) -> bool {
    let f = if xlink.is_empty() { href } else { xlink };
    let (w, wu) = parse_length(w);
    let (h, hu) = parse_length(h);
    !trimmed(f).is_empty() && to_pixels(w, wu) > 0.0 && to_pixels(h, hu) > 0.0
}

/// The attributes of an element kept for resvg: no namespace declarations or prefixed names
/// but `xlink:` and `xml:`, none of the IGNORED properties, the `style` declarations filtered,
/// image-rendering as QtSvg reads it, and an image stretched over its rect.
fn copy_attrs(attrs: &[qtext::xml::Attribute], elem: &str) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for a in attrs {
        let q = s16(a.qualified_name());
        let val = s16(a.value());
        if q == "xmlns" || q.starts_with("xmlns:") {
            continue;
        }
        if let Some((p, _)) = q.split_once(':')
            && p != "xlink"
            && p != "xml"
        {
            continue;
        }
        if IGNORED.contains(&q.as_str()) || (elem == "image" && q == "preserveAspectRatio") {
            continue;
        }
        match q.as_str() {
            "style" => v.push((q, filter_declarations(&val, &[]))),
            "image-rendering" => {
                if let Some(ir) = image_rendering(&val) {
                    v.push((q, ir.to_string()));
                }
            }
            _ => v.push((q, val)),
        }
    }
    if elem == "image" {
        v.push(("preserveAspectRatio".into(), "none".into()));
    }
    v
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\t' if attr => out.push_str("&#9;"),
            '\n' if attr => out.push_str("&#10;"),
            '\r' if attr => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn write_elem(out: &[OutElem], i: usize, s: &mut String, root: bool, bounds: bool) {
    let e = &out[i];
    let name = match e.name.as_str() {
        "marker" | "symbol" | "filter" if bounds => return,
        "defs" | "mask" | "pattern" if bounds => "g",
        n => n,
    };
    s.push('<');
    s.push_str(name);
    if root {
        // The rewritten root: user space is the document's (no viewBox), percentages resolve
        // against 100 as QtSvg's convertToPixels leaves them as numbers, images default to
        // bilinear sampling and filters to sRGB.
        s.push_str(r#" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="100" color-interpolation-filters="sRGB""#);
        if !e.attrs.iter().any(|(k, _)| k == "image-rendering") {
            s.push_str(r#" image-rendering="smooth""#);
        }
    }
    let mut style = None;
    for (k, v) in &e.attrs {
        if bounds && matches!(k.as_str(), "mask" | "filter" | "marker-start" | "marker-mid" | "marker-end" | "display" | "opacity") {
            continue;
        }
        if bounds && k == "style" {
            style = Some(v.as_str());
            continue;
        }
        s.push(' ');
        s.push_str(k);
        s.push_str("=\"");
        escape(v, true, s);
        s.push('"');
    }
    if bounds && name != "style" {
        s.push_str(" style=\"");
        escape(&filter_declarations(style.unwrap_or(""), BOUNDS_DROP), true, s);
        s.push_str(";fill:#000\"");
    }
    s.push('>');
    for c in &e.children {
        match c {
            OutChild::Elem(j) => write_elem(out, *j, s, false, bounds),
            OutChild::Text(t) if e.name == "style" => escape(&filter_sheet(t, if bounds { BOUNDS_DROP } else { &[] }), false, s),
            OutChild::Text(t) => escape(t, false, s),
        }
    }
    s.push_str("</");
    s.push_str(name);
    s.push('>');
}

// ---------------------------------------------------------------------------------------------
// Fonts for SVG text

/// The fonts SVG text is drawn with: the app's (its theme fonts and EB Garamond, read from the
/// extracted resources), the Windows fonts folder when the setting names one, and the free
/// fonts compiled into rmclient last (docs/epub-port.md 1.4's order). APPROX: QFont's matching
/// on DirectWrite is not ported; fontdb picks by family, weight and style.
static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut db = usvg::fontdb::Database::new();
    let mut load = |dir: &Path| {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            if matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc"))
                && let Ok(data) = std::fs::read(&p)
            {
                db.load_font_data(data);
            }
        }
    };
    if let Some(dir) = crate::text::resources_dir() {
        load(&dir);
        load(&dir.join("fonts"));
    }
    if let Some(w) = crate::store::load_settings().windows_fonts {
        load(Path::new(&w));
    }
    for f in crate::epub::fallback::files() {
        db.load_font_data(f.to_vec());
    }
    let has = |db: &usvg::fontdb::Database, fam: &str| db.faces().any(|f| f.families.iter().any(|(n, _)| n == fam));
    // Generic families on Windows: Times New Roman, Arial, Courier New (Liberation stands in).
    for (fam, free, set) in [
        ("Times New Roman", "Liberation Serif", usvg::fontdb::Database::set_serif_family as fn(&mut usvg::fontdb::Database, String)),
        ("Arial", "Liberation Sans", usvg::fontdb::Database::set_sans_serif_family),
        ("Courier New", "Liberation Mono", usvg::fontdb::Database::set_monospace_family),
    ] {
        let name = if has(&db, fam) { fam } else { free };
        set(&mut db, name.to_string());
    }
    Arc::new(db)
});

fn options(base: Option<PathBuf>) -> usvg::Options<'static> {
    let mut o = usvg::Options {
        // The application font (the app sets reMarkable Sans with QGuiApplication::setFont),
        // which QPainter's default font is; initPainter keeps it.
        font_family: "reMarkable Sans".into(),
        fontdb: FONTS.clone(),
        ..Default::default()
    };
    // createImageNode: a data URL through QImage::fromData; otherwise a file, relative to the
    // SVG's own file when it was loaded from one (else to the working directory, so nothing
    // here), and never an SVG file (the handler is not in trusted source mode).
    o.image_href_resolver.resolve_string = Box::new(move |href: &str, opts: &usvg::Options| {
        let p = Path::new(href);
        let p = if p.is_absolute() { p.to_path_buf() } else { base.as_ref()?.join(p) };
        let data = std::fs::read(&p).ok()?;
        if is_likely_svg(&data) {
            return None;
        }
        (usvg::ImageHrefResolver::default_data_resolver())("", Arc::new(data), opts)
    });
    o
}

// ---------------------------------------------------------------------------------------------
// The document

/// A loaded QSvgRenderer: valid by construction.
pub struct Svg {
    tree: usvg::Tree,
    /// viewBoxF: explicit or the content's bounds; `implicit` as m_implicitViewBox.
    view_box: RectF,
    implicit: bool,
    /// m_size (QSize, -1 when unset) and the percent flags.
    size: (i32, i32),
    percent: (bool, bool),
    has_text: bool,
}

/// Identity: two documents are equal only when they are the same load.
impl PartialEq for Svg {
    fn eq(&self, other: &Svg) -> bool {
        std::ptr::eq(self, other)
    }
}

impl std::fmt::Debug for Svg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Svg").field("view_box", &self.view_box).field("implicit", &self.implicit).field("size", &self.size).finish()
    }
}

/// QSvgRenderer(const QByteArray &) / load(QByteArray): gzip data (by its magic) inflated first.
/// None for what QSvgRenderer::isValid would refuse.
pub fn load(bytes: &[u8]) -> Option<Svg> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return from_data(&inflate(bytes)?, None);
    }
    from_data(bytes, None)
}

/// QSvgRenderer::load(const QString &fileName): only a name ending in `.svgz` or `.svg.gz`
/// (case insensitive) is inflated; any other file is parsed as it is, so a gzipped `.svg` is
/// invalid. Images resolve relative to the file.
pub fn load_file(path: &Path) -> Option<Svg> {
    let bytes = std::fs::read(path).ok()?;
    let lower = path.to_string_lossy().to_lowercase();
    let base = path.parent().map(Path::to_path_buf);
    if lower.ends_with(".svgz") || lower.ends_with(".svg.gz") {
        return from_data(&inflate(&bytes)?, base);
    }
    from_data(&bytes, base)
}

fn from_data(data: &[u8], base: Option<PathBuf>) -> Option<Svg> {
    let (root, out) = walk(data)?;
    let opts = options(base);
    let tree = match usvg::Tree::from_str(&document(&out), &opts) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("SVG not drawn: the rewritten document does not parse: {e}");
            return None;
        }
    };
    let stored = |s: &[u16]| {
        if s.is_empty() {
            return (-1, false);
        }
        let (v, u) = parse_length(s);
        let px = if u != Unit::Pt { to_pixels(v, u) } else { v };
        (px as i32, u == Unit::Percent)
    };
    let ((sw, pw), (sh, ph)) = (stored(&root.width), stored(&root.height));
    let explicit = root_view_box(&root.width, &root.height, &root.view_box).filter(|v| !(v.2 == 0.0 && v.3 == 0.0));
    let has_text = has_text(tree.root());
    let (view_box, implicit) = match explicit {
        Some(v) => (v, false),
        None => {
            let b = usvg::Tree::from_str(&bounds_document(&out), &opts).ok().and_then(|t| content_bounds(t.root()));
            (b.unwrap_or((0.0, 0.0, 0.0, 0.0)), true)
        }
    };
    if has_text {
        log::warn!("SVG text drawn with rmclient's font matching, not Qt's (APPROX)");
    }
    Some(Svg { tree, view_box, implicit, size: (sw, sh), percent: (pw, ph), has_text })
}

fn has_text(g: &usvg::Group) -> bool {
    g.children().iter().any(|n| match n {
        usvg::Node::Text(_) => true,
        usvg::Node::Group(g) => has_text(g),
        _ => false,
    })
}

/// QRectF |= (qrect.cpp): a null rect (0 x 0) adds nothing.
fn unite(a: Option<RectF>, b: RectF) -> Option<RectF> {
    if b.2 == 0.0 && b.3 == 0.0 {
        return a;
    }
    let Some(a) = a else { return Some(b) };
    let (l, t) = (a.0.min(b.0), a.1.min(b.1));
    let (r, bt) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
    Some((l, t, r - l, bt - t))
}

fn sk_rect(r: tiny_skia::Rect) -> RectF {
    (f64::from(r.x()), f64::from(r.y()), f64::from(r.width()), f64::from(r.height()))
}

/// QSvgNode::bounds() of the document (qsvgnode.cpp:364, QSvgStructureNode::internalBounds):
/// the union of every node's bounds under its transform. A path without a stroke (none, or
/// width 0) gives its exact bounds (QPainterPath::boundingRect); with one,
/// QPainterPathStroker's outline at that width with its default square caps and bevel joins
/// (boundsOnStroke, BoundsMode::Simplistic). APPROX: text gives resvg's bounds, and resvg
/// expands markers into the tree, where QtSvg leaves them out of internalBounds.
fn content_bounds(g: &usvg::Group) -> Option<RectF> {
    let mut acc: Option<RectF> = None;
    for n in g.children() {
        match n {
            usvg::Node::Group(c) => {
                if let Some(b) = content_bounds(c) {
                    acc = unite(acc, b);
                }
            }
            usvg::Node::Path(p) => {
                let t = p.abs_transform();
                let sw = p.stroke().map_or(0.0, |s| s.width().get());
                let path = if sw > 0.0 {
                    let st = tiny_skia::Stroke { width: sw, line_cap: tiny_skia::LineCap::Square, line_join: tiny_skia::LineJoin::Bevel, ..Default::default() };
                    p.data().stroke(&st, 1.0)
                } else {
                    Some(p.data().clone())
                };
                if let Some(b) = path.and_then(|q| q.transform(t)).and_then(|q| q.compute_tight_bounds()) {
                    acc = unite(acc, sk_rect(b));
                }
            }
            usvg::Node::Image(i) => acc = unite(acc, sk_rect(i.abs_bounding_box())),
            usvg::Node::Text(t) => acc = unite(acc, sk_rect(t.abs_bounding_box())),
        }
    }
    acc
}

impl Svg {
    /// QSvgRenderer::viewBoxF.
    pub fn view_box_f(&self) -> RectF {
        self.view_box
    }

    /// QSvgRenderer::viewBox: viewBoxF().toRect().
    pub fn view_box(&self) -> (i32, i32, i32, i32) {
        to_rect(self.view_box)
    }

    /// QSvgRenderer::defaultSize = QSvgTinyDocument::size() (qsvgtinydocument_p.h:124).
    pub fn default_size(&self) -> (i32, i32) {
        let (w, h) = self.size;
        if w <= 0 || h <= 0 {
            let (vw, vh) = (self.view_box.2, self.view_box.3);
            // QSizeF::toSize: qRound each side.
            return (q_round(vw), q_round(vh));
        }
        if self.percent.0 || self.percent.1 {
            let width = if self.percent.0 { q_round(0.01 * w as f64 * self.view_box.2) } else { w };
            let height = if self.percent.1 { q_round(0.01 * h as f64 * self.view_box.3) } else { h };
            return (width, height);
        }
        (w, h)
    }

    /// Whether the document draws text (logged as APPROX when loaded).
    pub fn has_text(&self) -> bool {
        self.has_text
    }

    /// QSvgTinyDocument::draw's mapSourceToTarget (qsvgtinydocument.cpp:429), the transform from
    /// the document's user space to the painter's coordinates for render(painter, target): the
    /// viewBox stretched onto `target`, x and y independent (the root never sets
    /// preserveAspectRatio, and an implicit viewBox stretches too). No mapping when source and
    /// target are equal or the viewBox has a (fuzzy) zero side.
    pub fn map(&self, target: RectF) -> Transform {
        let s = self.view_box;
        let fuzzy_null = |v: f64| v.abs() <= 0.000000000001;
        if s == target || fuzzy_null(s.2) || fuzzy_null(s.3) {
            return Transform::identity();
        }
        let (sx, sy) = (target.2 / s.2, target.3 / s.3);
        // c2 = scale(sx, sy).mapRect(source).
        let c2x = (s.0 * sx).min((s.0 + s.2) * sx);
        let c2y = (s.1 * sy).min((s.1 + s.3) * sy);
        let t = Transform::from_row(sx as f32, 0.0, 0.0, sy as f32, (target.0 - c2x) as f32, (target.1 - c2y) as f32);
        // isValidMatrix: a non-finite determinant keeps the old transform.
        if !(t.sx * t.sy - t.kx * t.ky).is_finite() {
            return Transform::identity();
        }
        t
    }

    /// QSvgRenderer::render(painter, target) on `pm` with the painter's transform `painter`;
    /// `target` None is render(painter): the device rect (QSvgRenderer::render(QPainter*)
    /// passes an empty QRectF, which mapSourceToTarget replaces with the device's).
    pub fn render(&self, pm: &mut PixmapMut, painter: Transform, target: Option<RectF>) {
        let target = target.unwrap_or((0.0, 0.0, f64::from(pm.width()), f64::from(pm.height())));
        resvg::render(&self.tree, painter.pre_concat(self.map(target)), pm);
    }

    /// The document as plain shapes in the painter's coordinates (render's transforms), for a
    /// vector target such as the PDF painter, or None when it draws anything else (images,
    /// gradients, patterns, group opacity, masks, filters, blend modes), which only a raster
    /// can show. Text is its outlines.
    pub fn shapes(&self, painter: Transform, target: RectF) -> Option<Vec<Shape>> {
        let mut v = Vec::new();
        shapes(self.tree.root(), painter.pre_concat(self.map(target)), &mut v)?;
        Some(v)
    }
}

/// One plain shape of [Svg::shapes]: a path in the target's coordinates (already transformed)
/// with a solid fill or stroke.
#[derive(Clone, Debug)]
pub enum Shape {
    Fill { path: tiny_skia::Path, rgba: [u8; 4], even_odd: bool },
    /// Width, dashes and miter limit already scaled by the transform's (uniform) scale.
    Stroke { path: tiny_skia::Path, rgba: [u8; 4], stroke: tiny_skia::Stroke },
}

fn solid(p: &usvg::Paint, opacity: f32) -> Option<[u8; 4]> {
    match p {
        usvg::Paint::Color(c) => Some([c.red, c.green, c.blue, (opacity * 255.0).round() as u8]),
        _ => None,
    }
}

fn shapes(g: &usvg::Group, t: Transform, out: &mut Vec<Shape>) -> Option<()> {
    for n in g.children() {
        match n {
            usvg::Node::Group(c) => {
                if c.opacity().get() < 1.0 || c.clip_path().is_some() || c.mask().is_some() || !c.filters().is_empty() || c.blend_mode() != usvg::BlendMode::Normal {
                    return None;
                }
                shapes(c, t, out)?;
            }
            usvg::Node::Path(p) => {
                if !p.is_visible() {
                    continue;
                }
                let m = t.pre_concat(p.abs_transform());
                let fill = |out: &mut Vec<Shape>| -> Option<()> {
                    if let Some(f) = p.fill() {
                        let rgba = solid(f.paint(), f.opacity().get())?;
                        out.push(Shape::Fill { path: p.data().clone().transform(m)?, rgba, even_odd: f.rule() == usvg::FillRule::EvenOdd });
                    }
                    Some(())
                };
                let stroke = |out: &mut Vec<Shape>| -> Option<()> {
                    if let Some(s) = p.stroke() {
                        let rgba = solid(s.paint(), s.opacity().get())?;
                        // A uniform scale only; a skewed or stretched stroke is left to the raster.
                        let k = (m.sx * m.sy - m.kx * m.ky).abs().sqrt();
                        if (m.sx.hypot(m.ky) - m.kx.hypot(m.sy)).abs() > 1e-3 * k.max(1e-6) {
                            return None;
                        }
                        let mut st = s.to_tiny_skia();
                        st.width *= k;
                        if let Some(d) = s.dasharray() {
                            st.dash = tiny_skia::StrokeDash::new(d.iter().map(|v| v * k).collect(), s.dashoffset() * k);
                        }
                        out.push(Shape::Stroke { path: p.data().clone().transform(m)?, rgba, stroke: st });
                    }
                    Some(())
                };
                match p.paint_order() {
                    usvg::PaintOrder::FillAndStroke => {
                        fill(out)?;
                        stroke(out)?;
                    }
                    usvg::PaintOrder::StrokeAndFill => {
                        stroke(out)?;
                        fill(out)?;
                    }
                }
            }
            usvg::Node::Image(_) => return None,
            usvg::Node::Text(tx) => shapes(tx.flattened(), t, out)?,
        }
    }
    Some(())
}

/// QImage::fromData(bytes) when the svg image plugin reads it (QSvgIOHandler::read,
/// qsvgiohandler.cpp): a QSvgRenderer on the whole data, then an ARGB32_Premultiplied image of
/// defaultSize filled with the handler's backColor (transparent), the document rendered into
/// it. None (a null image) when the renderer is invalid or the size is empty; a side over
/// 0xffff fails the read.
pub fn image(bytes: &[u8]) -> Option<Pixmap> {
    let svg = load(bytes)?;
    let (w, h) = svg.default_size();
    if w <= 0 || h <= 0 || w.max(h) > 0xffff {
        return None;
    }
    let mut pm = Pixmap::new(w as u32, h as u32)?;
    svg.render(&mut pm.as_mut(), Transform::identity(), None);
    Some(pm)
}

/// `pm` as straight-alpha RGBA, for the image crate.
pub fn to_rgba(pm: &Pixmap) -> image::RgbaImage {
    let mut img = image::RgbaImage::new(pm.width(), pm.height());
    for (o, p) in img.pixels_mut().zip(pm.pixels()) {
        let c = p.demultiply();
        *o = image::Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn rewritten(svg: &str) -> String {
        document(&walk(svg.as_bytes()).unwrap().1)
    }

    #[test]
    fn numbers_and_lengths() {
        assert_eq!(to_double(&u("12.5px")), (12.5, 4));
        assert_eq!(to_double(&u("-.5")), (-0.5, 3));
        assert_eq!(to_double(&u("1e3")), (1000.0, 3));
        assert_eq!(to_double(&u("abc")), (0.0, 0));
        // pt reads the shared unit, the height's: width in pt with height in px is taken raw.
        assert_eq!(root_view_box(&u("8pt"), &u("10"), &[]), Some((0.0, 0.0, 8.0, 10.0)));
        assert_eq!(root_view_box(&u("8pt"), &u("10pt"), &[]), Some((0.0, 0.0, 10.0, 12.5)));
        assert_eq!(root_view_box(&u("1in"), &u("50%"), &[]), Some((0.0, 0.0, 90.0, 50.0)));
        assert_eq!(to_rect((0.0, 0.0, 10.6, 10.4)), (0, 0, 11, 10));
    }

    /// QSvgHandler's structure, checked against the app's Qt6Svg.dll (qtext-oracle.sh svgs):
    /// a clipPath's children are drawn where it stands and clip-path is not read, a nested svg
    /// is skipped, `a` is transparent, title text is not text.
    #[test]
    fn the_handler_walk_keeps_what_qsvg_builds() {
        let s = rewritten(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:i="x" viewBox="0 0 40 40" i:foo="1"><clipPath id="c"><rect width="10" height="10" fill="red"/></clipPath><circle r="15" clip-path="url(#c)" style="fill:#0f0;clip-path:url(#c)"/><svg><rect width="5" height="5"/></svg><a transform="scale(2)"><path d="M0 0h1"/></a><text>A<title>B</title>C</text></svg>"##,
        );
        assert_eq!(
            s,
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="100" color-interpolation-filters="sRGB" image-rendering="smooth"><rect width="10" height="10" fill="red"></rect><circle r="15" style="fill:#0f0"></circle><path d="M0 0h1"></path><text>AC</text></svg>"##
        );
        // Shapes only go into structure nodes; tspan only into text.
        let s = rewritten(r#"<svg><rect><circle r="1"/></rect><tspan>x</tspan><text><tspan>y</tspan><rect/></text></svg>"#);
        assert!(s.contains("<rect></rect><text><tspan>y</tspan></text>"), "{s}");
        // Images need a size and are stretched; gradients and their stops are kept.
        let s = rewritten(r#"<svg><image href="data:x" width="2" height="0"/><image xlink:href="data:x" width="2" height="1" preserveAspectRatio="xMidYMid"/><linearGradient id="g"><stop offset="0"/></linearGradient></svg>"#);
        assert!(s.contains(r#"<image xlink:href="data:x" width="2" height="1" preserveAspectRatio="none">"#) && !s.contains("height=\"0\""), "{s}");
        assert!(s.contains(r#"<linearGradient id="g"><stop offset="0"></stop></linearGradient>"#), "{s}");
        // Style sheets lose the properties QtSvg does not parse.
        let s = rewritten("<svg><style>.a{fill:red;shape-rendering:crispEdges} rect{image-rendering:pixelated}</style></svg>");
        assert!(s.contains("<style>.a{fill:red} rect{}</style>"), "{s}");
    }

    #[test]
    fn validity_follows_the_handler() {
        assert!(load(b"<html/>").is_none(), "root must be svg");
        assert!(load(b"<svg><rect></svg>").is_none(), "XML error");
        assert!(load(b"<svg viewBox='0 0 1 1'/><junk").is_some(), "nothing read after the root");
        let deep = format!("<svg>{}{}</svg>", "<g>".repeat(2048), "</g>".repeat(2048));
        assert!(load(deep.as_bytes()).is_none(), "2048 unfinished elements");
        // gzip: inflated by magic from bytes; from a file only by the .svgz suffix.
        let mut gz = Vec::new();
        {
            use std::io::Write;
            let mut e = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            e.write_all(br#"<svg width="30" height="40"/>"#).unwrap();
        }
        assert_eq!(load(&gz).map(|s| s.default_size()), Some((30, 40)));
        assert!(is_likely_svg(&gz) && !is_likely_svg(b"\x1f\x8b\x08\x00"));
        let dir = std::env::temp_dir().join(format!("rmclient-qsvg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.svg"), &gz).unwrap();
        std::fs::write(dir.join("a.svgz"), &gz).unwrap();
        assert!(load_file(&dir.join("a.svg")).is_none());
        assert!(load_file(&dir.join("a.svgz")).is_some());
        std::fs::remove_file(dir.join("a.svg")).unwrap();
        std::fs::remove_file(dir.join("a.svgz")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn view_box_and_default_size() {
        let s = |svg: &str| load(svg.as_bytes()).unwrap();
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"/>"#).view_box_f(), (0.0, 0.0, 100.0, 50.0));
        assert_eq!(s(r#"<svg width="30" height="40"/>"#).default_size(), (30, 40));
        assert_eq!(s(r#"<svg width="50%" height="40" viewBox="0 0 200 10"/>"#).default_size(), (100, 40));
        // No viewBox and no size: the content's bounds, a stroke adding half its width (square
        // caps), transforms applied.
        let c = s(r#"<svg><rect x="10" y="20" width="30" height="40"/><path d="M0 0L5 0" stroke="black" stroke-width="2" transform="translate(100 100)"/></svg>"#);
        assert_eq!(c.view_box_f(), (10.0, 20.0, 96.0, 81.0));
        assert_eq!(c.default_size(), (96, 81));
    }

    /// QSvgNode::bounds for an implicit viewBox, each case's numbers from the app's Qt6Svg.dll
    /// (qtext-oracle.sh svgs): defs, mask and pattern content and undisplayed, unfilled or
    /// hidden shapes count; markers, symbols and filters do not; strokes add the
    /// stroker's outline with square caps whatever the linecap.
    #[test]
    fn content_bounds_match_qt() {
        let cases: &[(&str, RectF)] = &[
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><mask id="m"><rect x="100" width="10" height="10"/></mask></svg>"##, (0.0, 0.0, 110.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><marker id="m"><rect x="100" width="10" height="10"/></marker></svg>"##, (0.0, 0.0, 10.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><symbol id="m"><rect x="100" width="10" height="10"/></symbol></svg>"##, (0.0, 0.0, 10.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><pattern id="m"><rect x="100" width="10" height="10"/></pattern></svg>"##, (0.0, 0.0, 110.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><filter id="m"><feFlood/></filter></svg>"##, (0.0, 0.0, 10.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><defs><rect id="r" width="10" height="10"/></defs><use xlink:href="#r" x="100" y="100"/></svg>"##, (0.0, 0.0, 110.0, 110.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><rect x="100" width="10" height="10" fill="none"/></svg>"##, (0.0, 0.0, 110.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/><rect x="100" width="10" height="10" visibility="hidden"/></svg>"##, (0.0, 0.0, 110.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><style>.h{display:none}</style><rect width="10" height="10"/><rect class="h" x="100" width="10" height="10"/></svg>"##, (0.0, 0.0, 110.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><style>rect{stroke:#000;stroke-width:4}</style><rect width="10" height="10"/></svg>"##, (-2.0, -2.0, 14.0, 14.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><g transform="scale(2)"><path d="M0 0L10 0" stroke="#000" stroke-width="2"/></g></svg>"##, (-2.0, -2.0, 24.0, 4.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><rect width="0" height="10"/><rect x="20" width="10" height="10"/></svg>"##, (20.0, 0.0, 10.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><image x="3" y="4" width="20" height="10" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="/></svg>"##, (3.0, 4.0, 20.0, 10.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><circle cx="10" cy="10" r="5" stroke="#000" stroke-width="2"/></svg>"##, (4.0, 4.0, 12.0, 12.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><path d="M10 10L50 10" stroke="#000" stroke-width="6" stroke-linecap="butt"/></svg>"##, (7.0, 7.0, 46.0, 6.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><path d="M0 0L20 0L0 5" stroke="#000" stroke-width="2" fill="none"/></svg>"##, (-1.2126781251816641, -1.0, 21.455213750217997, 7.2126781251816654)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><path d="M10 10L50 10L50 40" stroke="#000" stroke-width="6" fill="none"/></svg>"##, (7.0, 7.0, 46.0, 36.0)),
            (r##"<svg xmlns="http://www.w3.org/2000/svg"><defs><rect x="-50" y="-50" width="10" height="10"/></defs><rect x="5" y="5" width="20" height="30" fill="blue"/><rect x="100" y="100" width="10" height="10" display="none"/><g transform="translate(30 0) rotate(45)"><rect width="10" height="10" fill="red"/></g></svg>"##, (-50.0, -50.0, 160.0, 160.0)),
        ];
        for (svg, want) in cases {
            let got = load(svg.as_bytes()).unwrap().view_box_f();
            let close = |a: f64, b: f64| (a - b).abs() < 0.01;
            assert!(close(got.0, want.0) && close(got.1, want.1) && close(got.2, want.2) && close(got.3, want.3), "{svg}: {got:?} want {want:?}");
        }
    }

    /// The oracle comparison: `RMCLIENT_QSVG_CASES=<dir>` holding qtext-oracle.sh svgs's input
    /// (list.tsv, the SVGs) and output (`<name>.qt.pam`); each case drawn here the same way, the
    /// per-channel difference printed and `<name>.rs.png` / `<name>.qt.png` written beside it.
    #[test]
    #[ignore]
    fn compare_with_the_oracle() {
        let Some(dir) = std::env::var_os("RMCLIENT_QSVG_CASES").map(PathBuf::from) else { return };
        let list = std::fs::read_to_string(dir.join("list.tsv")).unwrap();
        for line in list.lines().filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            let n = |i: usize| f[i].parse::<f64>().unwrap();
            let (name, w, h) = (f[0], n(1) as u32, n(2) as u32);
            let svg = load(&std::fs::read(dir.join(format!("{name}.svg"))).unwrap());
            let pam = std::fs::read(dir.join(format!("{name}.qt.pam"))).unwrap();
            let body = &pam[pam.windows(7).position(|w| w == b"ENDHDR\n").unwrap() + 7..];
            let mut pm = Pixmap::new(w, h).unwrap();
            if let Some(svg) = &svg {
                let t = Transform::from_row(n(3) as f32, 0.0, 0.0, n(4) as f32, n(5) as f32, n(6) as f32);
                svg.render(&mut pm.as_mut(), t, (n(9) > 0.0).then(|| (n(7), n(8), n(9), n(10))));
            }
            let (mut max, mut sum, mut over) = (0i32, 0i64, 0usize);
            for (i, p) in pm.pixels().iter().enumerate() {
                let q = &body[i * 4..i * 4 + 4];
                let d = [p.red(), p.green(), p.blue(), p.alpha()].iter().zip(q).map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()).max().unwrap();
                max = max.max(d);
                sum += i64::from(d);
                over += usize::from(d > 32);
            }
            println!("{name}\tvalid={}\tmax={max}\tmean={:.3}\tover32={over}", svg.is_some(), sum as f64 / f64::from(w * h));
            pm.save_png(dir.join(format!("{name}.rs.png"))).unwrap();
            let qt = Pixmap::from_vec(body[..(w * h * 4) as usize].to_vec(), tiny_skia::IntSize::from_wh(w, h).unwrap()).unwrap();
            qt.save_png(dir.join(format!("{name}.qt.png"))).unwrap();
        }
    }
}
