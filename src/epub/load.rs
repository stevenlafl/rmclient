//! EPubFragmentDocument::load, FUN_140712990 (docs/traces/epub.md section 3.3 step 1): one spine
//! item copied token by token from Qt's QXmlStreamReader to a QXmlStreamWriter (both from
//! client/qtext/src/xml), with the app's rewrites: `img` sized (FUN_140710b40), inline `svg` cut
//! out into the item's SVG cache (FUN_14070e7e0), a block `span` written as `div`, and the table
//! structure check. The output is what the app hands to setHtml.

use qtext::xml::{attribute_value, Attribute, Error, TokenType, XmlStreamReader, XmlStreamWriter};

use super::matcher::{self, Page, Record};
use super::url::{resource, Resource};
use super::xhtml::{Start, TableCheck};

fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn string(s: Option<&[u16]>) -> String {
    String::from_utf16_lossy(s.unwrap_or(&[]))
}

fn attr(attrs: &[Attribute], name: &str) -> Option<String> {
    attribute_value(attrs, name).map(String::from_utf16_lossy)
}

/// FUN_140716740: the first attribute whose qualified name is `key` gets `value`; with none, a
/// QXmlStreamAttribute(key, value) is appended.
fn set_attribute(attrs: &mut Vec<Attribute>, key: &str, value: &str) {
    let fresh = Attribute { name: Some(u16s(key)), namespace_uri: None, qualified_name: Some(u16s(key)), value: Some(u16s(value)), is_default: false };
    match attrs.iter_mut().find(|a| string(a.qualified_name.as_deref()) == key) {
        Some(a) => *a = fresh,
        None => attrs.push(fresh),
    }
}

/// A spine item after the copy.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The writer's bytes, UTF-8, for setHtml.
    pub html: Vec<u8>,
    /// The cut-out inline SVGs, `svgcache:1` first.
    pub svgs: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoadError {
    /// "Parsing EPub failed" with the reader's errorString: a reader error with atEnd() false,
    /// which only a premature end with the device not at its end gives. No case found reaches
    /// it (epub.md 3.3). The item gives no pages.
    Failed(String),
    /// The item declares an encoding the app's Qt hands to ICU (qtext::xml returns Unsupported);
    /// what the app does then depends on the Windows build (ISSUES.md).
    UnsupportedEncoding,
}

/// What the load needs from the book: `resource(path)` is loadResource on the container, the
/// file at that archive path, or None when it is missing.
pub struct Book<'a> {
    pub stylesheets: &'a [String],
    pub page: Page,
    pub resource: &'a mut dyn FnMut(&str) -> Option<Vec<u8>>,
}

/// FUN_140712990's copy loop for the spine item `href` with bytes `item`.
pub fn load(item: &[u8], href: &str, book: &mut Book) -> Result<Loaded, LoadError> {
    let mut r = XmlStreamReader::new(item);
    r.set_namespace_processing(false);
    let mut w = XmlStreamWriter::new();
    let mut records: Vec<Record> = Vec::new();
    let mut tables = TableCheck::default();
    let mut svgs = Vec::new();
    while !r.at_end() && r.error() == Error::NoError {
        match r.read_next() {
            TokenType::Invalid => log::debug!("XmlStreamReader: Invalid"),
            TokenType::StartElement => {
                let name = string(r.name());
                let attrs = r.attributes();
                records.push(Record::new(&name, &attr(attrs, "class").unwrap_or_default(), &attr(attrs, "style").unwrap_or_default()));
                if name == "img" {
                    if !image(&r, &mut w, href, &records, book) {
                        w.write_current_token(&r);
                    }
                } else if name == "svg" {
                    // Its end tag is consumed by the copy, so neither it nor the record pop
                    // happens here: the record stays and the img stays open.
                    svg(&mut r, &mut w, href, book, &mut svgs);
                } else if name == "span" && matcher::span_is_block(records.last().unwrap(), book.stylesheets) {
                    let attrs = r.attributes().to_vec();
                    w.write_start_element_ns(r.namespace_uri().unwrap_or(&[]), &u16s("div"));
                    w.write_attributes(&attrs);
                } else {
                    match tables.start(&name) {
                        Start::Keep => w.write_current_token(&r),
                        Start::Skip => {
                            r.skip_current_element();
                            records.pop();
                        }
                    }
                }
            }
            TokenType::EndElement => {
                tables.end(&string(r.name()));
                w.write_current_token(&r);
                records.pop();
            }
            _ => w.write_current_token(&r),
        }
    }
    if r.unsupported() {
        return Err(LoadError::UnsupportedEncoding);
    }
    if !r.at_end() {
        let e = string(r.error_string());
        log::warn!("Parsing EPub failed {e}");
        return Err(LoadError::Failed(e));
    }
    Ok(Loaded { html: w.into_bytes(), svgs })
}

/// FUN_140710b40: an `img` with a `src` written with its `width` and `height` set.
fn image(r: &XmlStreamReader, w: &mut XmlStreamWriter, href: &str, records: &[Record], book: &mut Book) -> bool {
    let mut attrs = r.attributes().to_vec();
    let src = attr(&attrs, "src").unwrap_or_default();
    let m = matcher::image_match(records, book.stylesheets);
    let (width, height) = (attr(&attrs, "width"), attr(&attrs, "height"));
    let archive = &mut *book.resource;
    // loadResource (vtable +0x68, 0x140710b40 line 130): a data URL is decoded, not looked up.
    let intrinsic = || {
        let bytes = match resource(href, &src) {
            Resource::Data(b) => Some(b),
            Resource::Path(p) => archive(&p),
        };
        bytes.map_or(super::imagesize::INVALID, |b| super::imagesize::qimage_size(&b))
    };
    let Some((wv, hv)) = matcher::image_size(&src, width.as_deref(), height.as_deref(), intrinsic, &m, book.page) else {
        return false;
    };
    set_attribute(&mut attrs, "width", &matcher::number_g6(wv));
    set_attribute(&mut attrs, "height", &matcher::number_g6(hv));
    w.write_start_element_ns(r.namespace_uri().unwrap_or(&[]), &u16s("img"));
    w.write_attributes(&attrs);
    true
}

/// FUN_14070e7e0 with FUN_14070f730: the outermost svg and everything in it copied to its own
/// writer (no XML declaration) and cached as `svgcache:<n>`; the main writer gets an `img`
/// with only that `src`, never closed (epub-svg-toc.md 1.2-1.4).
fn svg(r: &mut XmlStreamReader, w: &mut XmlStreamWriter, href: &str, book: &mut Book, svgs: &mut Vec<Vec<u8>>) {
    let n = svgs.len() + 1;
    let mut inner = XmlStreamWriter::new();
    let mut depth = 0i32;
    loop {
        match r.token_type() {
            TokenType::StartElement => depth += 1,
            TokenType::EndElement => depth -= 1,
            _ => {}
        }
        if r.token_type() == TokenType::StartElement && string(r.name()) == "image" {
            if !svg_image(r, &mut inner, href, book) {
                inner.write_current_token(r);
            }
        } else {
            inner.write_current_token(r);
        }
        if depth == 0 {
            break;
        }
        r.read_next();
        if r.has_error() {
            log::warn!("copySvgImage failed: {}", string(r.error_string()));
            break;
        }
    }
    svgs.push(inner.into_bytes());
    let src = Attribute { name: Some(u16s("src")), namespace_uri: None, qualified_name: Some(u16s("src")), value: Some(u16s(&format!("svgcache:{n}"))), is_default: false };
    w.write_start_element_ns(r.namespace_uri().unwrap_or(&[]), &u16s("img"));
    w.write_attributes(&[src]);
}

/// FUN_14070f0f0: an svg `image` whose `xlink:href` is set gets the file inlined as
/// `data:image/jpeg;base64,...` (always labelled jpeg; a missing file gives no data). A href
/// that is itself a data URL is decoded by loadResource first (url::resource).
fn svg_image(r: &XmlStreamReader, inner: &mut XmlStreamWriter, href: &str, book: &mut Book) -> bool {
    use base64::Engine;
    let mut attrs = r.attributes().to_vec();
    let link = attr(&attrs, "xlink:href").unwrap_or_default();
    if link.is_empty() {
        return false;
    }
    let bytes = match resource(href, &link) {
        Resource::Data(b) => b,
        Resource::Path(p) => (book.resource)(&p).unwrap_or_default(),
    };
    let value = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    set_attribute(&mut attrs, "xlink:href", &value);
    inner.write_start_element_ns(r.namespace_uri().unwrap_or(&[]), &u16s("image"));
    inner.write_attributes(&attrs);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(item: &str, css: &[&str], files: &[(&str, Vec<u8>)]) -> Result<(String, Vec<String>), LoadError> {
        let css: Vec<String> = css.iter().map(|s| s.to_string()).collect();
        let files: Vec<(String, Vec<u8>)> = files.iter().map(|(p, b)| (p.to_string(), b.clone())).collect();
        let mut resource = |p: &str| files.iter().find(|(f, _)| f == p).map(|(_, b)| b.clone());
        let mut book = Book { stylesheets: &css, page: Page::DESKTOP, resource: &mut resource };
        let l = load(item.as_bytes(), "OEBPS/Text/c.xhtml", &mut book)?;
        Ok((String::from_utf8(l.html).unwrap(), l.svgs.into_iter().map(|s| String::from_utf8(s).unwrap()).collect()))
    }

    const DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>";

    #[test]
    fn inline_svg_as_traced() {
        // epub-svg-toc.md 1.7.
        let (html, svgs) = run(
            "<html><body><p>A<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 50\" class=\"f\"><rect width=\"100\" height=\"50\"/></svg>B</p><p>C</p></body></html>",
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(svgs, ["<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 50\" class=\"f\"><rect width=\"100\" height=\"50\"/></svg>"]);
        // The trace's example leaves out the declaration from the StartDocument token.
        assert_eq!(html, format!("{DECL}<html><body><p>A<img src=\"svgcache:1\">B</img><p>C</p></p></body></html>\n"));
        let (html, _) = run("<html><body><p><svg/><svg/></p></body></html>", &[], &[]).unwrap();
        assert_eq!(html, format!("{DECL}<html><body><p><img src=\"svgcache:1\"><img src=\"svgcache:2\"/></img></p></body></html>\n"));
    }

    #[test]
    fn svg_image_is_inlined() {
        let (_, svgs) = run(
            "<svg><image xlink:href=\"../Images/a.png\" width=\"10\" height=\"10\"/><image href=\"b.png\"/></svg>",
            &[],
            &[("OEBPS/Images/a.png", vec![0x89, b'P'])],
        )
        .unwrap();
        assert_eq!(svgs, ["<svg><image xlink:href=\"data:image/jpeg;base64,iVA=\" width=\"10\" height=\"10\"/><image href=\"b.png\"/></svg>"]);
    }

    #[test]
    fn svg_image_data_url_is_decoded_and_relabelled() {
        // epub-svg-toc.md 1.3: FUN_140713cc0 decodes it, then it is re-encoded as jpeg.
        let (_, svgs) = run("<svg><image xlink:href=\"data:image/png;base64,iVA\"/></svg>", &[], &[]).unwrap();
        assert_eq!(svgs, ["<svg><image xlink:href=\"data:image/jpeg;base64,iVA=\"/></svg>"]);
    }

    #[test]
    fn img_span_and_tables() {
        let (html, _) = run(
            "<html><body><img src=\"a.png\" width=\"100\" height=\"50\"/><img alt=\"x\"/><span class=\"b\">s</span><span>t</span><td>gone</td><table><tr><td>k</td></tr></table></body></html>",
            &[".b { display: block }"],
            &[],
        )
        .unwrap();
        assert_eq!(
            html,
            format!("{DECL}<html><body><img src=\"a.png\" width=\"315.278\" height=\"157.639\"/><img alt=\"x\"/><div class=\"b\">s</div><span>t</span><table><tr><td>k</td></tr></table></body></html>\n")
        );
    }

    #[test]
    fn errors_cut_or_drop() {
        // An undeclared entity ends the copy there; the item is still laid out.
        let (html, _) = run("<html><body><p>a&nbsp;b</p></body></html>", &[], &[]).unwrap();
        assert_eq!(html, format!("{DECL}<html><body><p>a"));
        // A decode error after the first 8192 bytes ends the input at offset 8192 with a
        // premature end; the oracle reports atEnd() true there even with 30 KB unread, so the
        // item is cut off too.
        for tail in [0, 30000] {
            let mut bad = format!("<html><body><p>{}", "x".repeat(9000)).into_bytes();
            bad.extend_from_slice(&[0xff, 0xbf]);
            bad.extend(format!("{}</p></body></html>", "y".repeat(tail)).into_bytes());
            let mut none = |_: &str| None;
            let mut book = Book { stylesheets: &[], page: Page::DESKTOP, resource: &mut none };
            assert_eq!(load(&bad, "c.xhtml", &mut book).unwrap().html, format!("{DECL}<html><body><p").into_bytes());
        }
        let mut none = |_: &str| None;
        let mut book = Book { stylesheets: &[], page: Page::DESKTOP, resource: &mut none };
        assert_eq!(load(b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><a/>", "c.xhtml", &mut book), Err(LoadError::UnsupportedEncoding));
    }
}
