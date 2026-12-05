//! EPubContext::rebuildIndex, FUN_1406ea660 (docs/traces/epub.md 2.3): the book's stylesheets
//! rewritten once (FUN_1406e94b0, 3.4), then every spine item copied (load.rs), handed to qtext's
//! setHtml and laid out, giving each fragment's block and page counts and each table of contents
//! entry's page. The result is the `.epubindex` the app writes for a desktop import.

use anyhow::{Context, Result, anyhow};
use qtext::fontdb::FontDb;
use qtext::format::{prop, Format, Value};

use super::book::Book;
use super::css::{self, LoadedFont};
use super::index::{Fragment, Index, TocEntry};
use super::load::{self, LoadError};
use super::matcher::Page;
use super::url::Url;

/// FUN_1405e3e60: the language's direction, right to left (1) when its primary subtag, after
/// trimmed() and toLower(), section('-', 0) and section('_', 0), is in the app's set
/// (DAT_140cf9bc8 to DAT_140cf9c38).
pub fn language_direction(language: &str) -> i32 {
    const RTL: [&str; 15] = ["ar", "he", "fa", "ur", "ps", "dv", "syr", "yi", "iw", "ara", "heb", "fas", "urd", "pus", "div"];
    let l = language.trim().to_lowercase();
    let primary = l.split('-').next().unwrap_or("").split('_').next().unwrap_or("");
    (!primary.is_empty() && RTL.contains(&primary)) as i32
}

/// The rewritten stylesheets: by manifest URL (context +0x80) and as a list (+0xc8).
struct Styles {
    by_url: Vec<(Url, String)>,
    list: Vec<String>,
    /// Manifest href and rewritten text of each stylesheet, and the book fonts that loaded.
    by_href: Vec<(String, String)>,
    font_paths: Vec<String>,
}

/// FUN_1406e94b0 with FUN_1406e7440 per stylesheet: read as fromLocal8Bit, its @font-face fonts
/// loaded from the book into `db`, the seven rewrites, then, when any font loaded, the aliases
/// replaced in every stylesheet. A stylesheet missing from the book is cached as empty
/// (inferred: readAll on no device is not traced).
fn styles(book: &Book, text_scale: f64, db: &mut FontDb) -> Styles {
    let mut fonts: Vec<LoadedFont> = Vec::new();
    let mut texts = Vec::new();
    for href in &book.stylesheets {
        let mut text = book.archive.open(href).map(css::from_local_8bit).unwrap_or_default();
        for face in css::font_faces(&text) {
            let path = css::font_path(href, &face.src);
            let Some(data) = book.archive.open(&path) else {
                log::warn!("Failed to open {path}");
                continue;
            };
            if data.is_empty() {
                log::warn!("Could not read any data from {path}");
                continue;
            }
            match db.add_data(data.to_vec()) {
                Ok(family) if family.is_empty() => log::warn!("Empty font family found for {path}"),
                Ok(family) => {
                    log::debug!("Loading font {} at: {path}", face.alias);
                    fonts.push(LoadedFont { alias: face.alias, path, family: css::quote_family(&family) });
                }
                Err(e) => log::warn!("Failed to add {path}: {e:?}"),
            }
        }
        css::preprocess(&mut text, text_scale);
        texts.push(text);
    }
    if !fonts.is_empty() {
        let n: i32 = texts.iter_mut().map(|t| css::replace_aliases(t, &fonts)).sum();
        log::debug!("fonts loaded, replaced {n} occurences in {} css", texts.len());
    }
    Styles {
        by_url: book.stylesheets.iter().map(|h| Url::parse(h)).zip(texts.iter().cloned()).collect(),
        by_href: book.stylesheets.iter().cloned().zip(texts.iter().cloned()).collect(),
        font_paths: fonts.iter().map(|f| f.path.clone()).collect(),
        list: texts,
    }
}

/// The fragment's QTextDocument resources: loadResource(StyleSheetResource) (FUN_140713f70)
/// looks baseUrl.resolved(href) up in the stylesheet cache, empty when absent. The key compare
/// is on the parsed URLs; QUrl compares its stored, partly decoded form, which differs only for
/// percent escapes (not checked).
struct Resources<'a> {
    base: Url,
    styles: &'a Styles,
}

impl qtext::html::Resources for Resources<'_> {
    fn style_sheet(&self, url: &str) -> Option<String> {
        let u = self.base.resolved(&Url::parse(url));
        Some(self.styles.by_url.iter().find(|(k, _)| *k == u).map(|(_, t)| t.clone()).unwrap_or_default())
    }
}

fn names(f: &Format) -> Option<&Vec<String>> {
    match f.get(prop::ANCHOR_NAME) {
        Some(Value::StrList(v)) if f.bool(prop::IS_ANCHOR) => Some(v),
        _ => None,
    }
}

/// FUN_1406e5e60 reduced to the block findBlock(pos) gives: the first block whose char format,
/// or one of whose fragments, is an anchor naming `name` (case-sensitive).
fn anchor_block(doc: &qtext::document::Document, name: &str) -> Option<usize> {
    doc.blocks.iter().position(|b| {
        let hit = |f: &Format| names(f).is_some_and(|n| n.iter().any(|x| x == name));
        hit(&b.char_format) || b.ranges.iter().any(|(_, _, f)| hit(f))
    })
}

/// The resource sizes Qt's image handler reads for the images that lack a width or height
/// (qtext's Document::image_sizes): loadResource(ImageResource) (FUN_140713f70) gives an
/// `svgcache:n` name its cut-out SVG drawn at FUN_140711990's size, and any other name the
/// book file at baseUrl.resolved(name).path(FullyDecoded), decoded by QImage. A name that loads
/// nothing is left out (Qt's 16 x 16 fallback); a `data` URL loads FUN_140713cc0's bytes. Err
/// for what is not ported: an ICO file, and an SVG svg::default_size cannot size.
fn image_sizes(doc: &qtext::document::Document, book: &Book, href: &str, svgs: &[Vec<u8>], page: Page) -> Result<std::collections::HashMap<String, (f64, f64)>, String> {
    let image_box = ((page.width - (page.left + page.right)) as i32, (page.height - (page.top + page.bottom + 15.0)) as i32);
    let mut out = std::collections::HashMap::new();
    let formats = doc.blocks.iter().flat_map(|b| b.ranges.iter().map(|(_, _, f)| f));
    for f in formats {
        if f.int(prop::OBJECT_TYPE) != 1 || (f.has(prop::IMAGE_WIDTH) && f.has(prop::IMAGE_HEIGHT)) {
            continue;
        }
        let name = f.string(prop::IMAGE_NAME);
        if out.contains_key(&name) {
            continue;
        }
        let size = if let Some(key) = name.strip_prefix("svgcache:") {
            let svg = key.parse::<usize>().ok().filter(|n| n.to_string() == key && *n >= 1).and_then(|n| svgs.get(n - 1));
            match svg {
                Some(b) => Some(super::svg::image_size(b, image_box)?),
                None => {
                    log::warn!("Couldn't find SVG {key}");
                    None
                }
            }
        } else {
            // A `data` URL's bytes come from FUN_140713cc0, anything else from the book.
            let url = Url::parse(&name);
            let data;
            let bytes = if url.scheme() == Some("data") {
                data = super::url::data_url_bytes(&url);
                Some(&data[..])
            } else {
                book.archive.open(&super::url::resource_path(href, &name))
            };
            match bytes {
                None => None,
                Some(b) => {
                    if b.starts_with(&[0, 0, 1, 0]) {
                        return Err(format!("img {name:.60}: an ICO file"));
                    }
                    // The header's size; a file whose header reads but whose data QImage cannot
                    // decode would get the fallback instead (not handled). An SVG is the
                    // renderer's defaultSize.
                    let s = super::imagesize::qimage_size_checked(b).map_err(|e| format!("img {name:.60}: {e}"))?;
                    (s != super::imagesize::INVALID).then_some(s)
                }
            }
        };
        if let Some((w, h)) = size {
            out.insert(name, (w as f64, h as f64));
        }
    }
    Ok(out)
}

/// The image QTextImageHandler draws for `name` in chapter `href`: loadResource's bytes, read the
/// way QImage::loadFromData reads them, or for `svgcache:n` FUN_140711990's image of the cut-out
/// SVG `svgs[n - 1]`. Ok(None) when the book has no such file, QImage could not read its header,
/// or the SVG is missing (Qt draws its file icon then). Err for what the port does not draw yet:
/// an SVG svg::render does not port, an SVG or ICO file (a `data` URL's bytes come from
/// FUN_140713cc0), and an image whose header reads but that the image crate cannot decode.
pub fn chapter_image(book: &Book, href: &str, name: &str, svgs: &[Vec<u8>]) -> Result<Option<image::RgbaImage>> {
    if let Some(key) = name.strip_prefix("svgcache:") {
        let Some(svg) = key.parse::<usize>().ok().filter(|n| n.to_string() == key && *n >= 1).and_then(|n| svgs.get(n - 1)) else { return Ok(None) };
        let page = Page::DESKTOP;
        let image_box = ((page.width - (page.left + page.right)) as i32, (page.height - (page.top + page.bottom + 15.0)) as i32);
        let (w, h) = super::svg::image_size(svg, image_box).map_err(|e| anyhow!("img {name}: {e}"))?;
        return super::svg::render(svg, (w, h)).map(Some).map_err(|e| anyhow!("img {name}: not drawn yet: {e}"));
    }
    let url = Url::parse(name);
    let data;
    let b = if url.scheme() == Some("data") {
        data = super::url::data_url_bytes(&url);
        &data[..]
    } else {
        let Some(b) = book.archive.open(&super::url::resource_path(href, name)) else { return Ok(None) };
        b
    };
    let head = b.iter().copied().skip_while(u8::is_ascii_whitespace).take(5).collect::<Vec<u8>>();
    if head.starts_with(b"<") || b.starts_with(b"\x1f\x8b") || b.starts_with(&[0, 0, 1, 0]) {
        return Err(anyhow!("img {name:.60}: an SVG or ICO file, not drawn yet"));
    }
    if super::imagesize::qimage_size(b) == super::imagesize::INVALID {
        return Ok(None);
    }
    Ok(Some(image::load_from_memory(b).with_context(|| format!("img {name}"))?.to_rgba8()))
}

/// One spine item as rebuild handed it to qtext, for comparing against the app's Qt
/// (examples/epub_compare.rs).
pub struct Chapter<'a> {
    pub href: &'a str,
    /// What setHtml got: the item after load.rs's copy and rewrites.
    pub html: &'a str,
    pub doc: &'a qtext::document::Document,
    pub layout: &'a std::result::Result<qtext::layout::DocumentLayout, qtext::layout::Unsupported>,
    /// Every manifest stylesheet's href and rewritten text, as loadResource serves them.
    pub stylesheets: &'a [(String, String)],
    /// Archive paths of the @font-face fonts that loaded.
    pub fonts: &'a [String],
    /// The fonts the chapter was laid out with, which drawing needs for the same engines.
    pub db: &'a FontDb,
    /// The cut-out inline SVGs, `svgcache:1` first.
    pub svgs: &'a [Vec<u8>],
}

/// FUN_1406ea660 for a desktop import. `db` holds the app's fonts (FontDb::app_fonts); the
/// book's @font-face fonts are added to it. Err when qtext cannot lay out a fragment the way Qt
/// would (an unported feature), since the page count would then be wrong.
pub fn rebuild(book: &Book, base_db: &dyn Fn() -> std::io::Result<FontDb>) -> Result<Index> {
    rebuild_with(book, base_db, &mut |_| {})
}

/// rebuild with the context's abort flag (+0x110): tested before each spine item, after the
/// progress signal, and the loop stops there (`break`, 0x1406eaa8b); the index holds the items
/// laid out so far.
pub fn rebuild_until(book: &Book, base_db: &dyn Fn() -> std::io::Result<FontDb>, abort: &std::sync::atomic::AtomicBool) -> Result<Index> {
    lay_out(book, base_db, true, &mut |_| {}, &|| abort.load(std::sync::atomic::Ordering::SeqCst))
}

/// rebuild, showing `observe` every spine item once it is laid out (or refused).
pub fn rebuild_with(book: &Book, base_db: &dyn Fn() -> std::io::Result<FontDb>, observe: &mut dyn FnMut(&Chapter)) -> Result<Index> {
    lay_out(book, base_db, true, observe, &|| false)
}

/// The layout a drawn page comes from (docs/traces/epub.md section 4): the worker's renderer
/// reuses the import's index, and a context that reuses its index never runs FUN_1406e94b0, so
/// loadResource (FUN_140713f70) finds no stylesheet in the cache and serves an empty one. Each
/// spine item is therefore loaded and laid out with no book stylesheets, no @font-face fonts,
/// and so no span-to-div rewrite or CSS image scaling, which read the same list (+0xc8).
/// Observed in the decompile, not in the running app (epub.md section 6). The returned index
/// is what that layout would paginate to; the app keeps the import's, so drawing uses its page
/// boundaries with this layout's content.
pub fn display_with(book: &Book, base_db: &dyn Fn() -> std::io::Result<FontDb>, observe: &mut dyn FnMut(&Chapter)) -> Result<Index> {
    lay_out(book, base_db, false, observe, &|| false)
}

fn lay_out(book: &Book, base_db: &dyn Fn() -> std::io::Result<FontDb>, book_css: bool, observe: &mut dyn FnMut(&Chapter), abort: &dyn Fn() -> bool) -> Result<Index> {
    let settings = qtext::app::Settings {
        direction: language_direction(book.metadata.get("language").map_or("", String::as_str)),
        ..Default::default()
    };
    let page = Page::DESKTOP;
    let mut db = base_db().context("app fonts")?;
    let styles = if book_css {
        styles(book, settings.text_scale, &mut db)
    } else {
        Styles { by_url: Vec::new(), list: Vec::new(), by_href: Vec::new(), font_paths: Vec::new() }
    };
    let toc = book.toc().unwrap_or_default();
    let mut index = Index {
        page_size: (page.width, page.height),
        text_scale: settings.text_scale,
        margins: settings.side_margin,
        line_height: 100.0,
        alignment: settings.alignment,
        font_name: None,
        toc: Vec::new(),
        fragments: Vec::new(),
    };
    let (mut first_block, mut first_page) = (0, 0);
    for idref in &book.spine {
        if abort() {
            break;
        }
        let href = book.manifest.get(idref).map(|i| i.href.clone()).unwrap_or_default();
        let Some(c) = chapter(book, &href, &settings, &styles, page, base_db, &mut db)? else { continue };
        let (doc, layout) = (c.doc, c.layout);
        observe(&Chapter { href: &href, html: &c.html, doc: &doc, layout: &layout, stylesheets: &styles.by_href, fonts: &styles.font_paths, db: &db, svgs: &c.svgs });
        let layout = layout.map_err(|e| anyhow!("{href}: layout: {e:?}"))?;
        let block_count = doc.blocks.len() as i32;
        let page_count = layout.page_count;
        for node in toc.values() {
            let Some(th) = node.href.as_deref() else { continue };
            if Url::parse(th).path_fully_decoded() != href {
                continue;
            }
            // QUrl(tocHref).fragment(QUrl::PrettyDecoded) (epub-svg-toc.md 2).
            let p = match Url::parse(th).fragment() {
                Some(name) => match anchor_block(&doc, name) {
                    Some(b) => first_page + (layout.blocks[b].rect.1 / page.height).floor() as i32,
                    None => index.toc.last().map_or(first_page, |e| e.page),
                },
                None => first_page,
            };
            index.toc.push(TocEntry { title: node.title.clone(), href: node.href.clone(), page: p, level: node.depth });
        }
        index.fragments.push(Fragment { href: Some(href.clone()), first_block, block_count, first_page, page_count });
        first_block += block_count;
        first_page += page_count;
    }
    Ok(index)
}

/// A spine item loaded and laid out: what setHtml got, the document and its layout.
struct Loaded {
    html: String,
    doc: qtext::document::Document,
    layout: std::result::Result<qtext::layout::DocumentLayout, qtext::layout::Unsupported>,
    /// The cut-out inline SVGs, `svgcache:1` first.
    svgs: Vec<Vec<u8>>,
}

/// One spine item through FUN_140712990's load, setHtml and layout. None when the item is
/// skipped as the app skips it (a missing file, a parse failure), with the app's warning.
fn chapter(book: &Book, href: &str, settings: &qtext::app::Settings, styles: &Styles, page: Page, base_db: &dyn Fn() -> std::io::Result<FontDb>, db: &mut FontDb) -> Result<Option<Loaded>> {
    let Some(bytes) = book.archive.open(href) else {
        log::warn!("Missing file {href} referenced in TOC");
        return Ok(None);
    };
    let mut resource = |p: &str| book.archive.open(p).map(<[u8]>::to_vec);
    let mut lb = load::Book { stylesheets: &styles.list, page, resource: &mut resource };
    let loaded = match load::load(bytes, href, &mut lb) {
        Ok(l) => l,
        Err(LoadError::Failed(e)) => {
            log::warn!("Parsing EPub failed {e}");
            return Ok(None);
        }
        Err(LoadError::UnsupportedEncoding) => return Err(anyhow!("{href}: an encoding the app's Qt decodes with ICU")),
    };
    let html = String::from_utf8(loaded.html).context("writer output")?;
    let res = Resources { base: Url::parse(href), styles };
    let metrics = qtext::css_glue::AppMetrics::new(base_db().context("app fonts")?);
    let mut doc = qtext::app::build_document(&html, &res, settings, Box::new(metrics)).map_err(|e| anyhow!("{href}: setHtml: {e:?}"))?;
    doc.image_sizes = image_sizes(&doc, book, href, &loaded.svgs, page).map_err(|e| anyhow!("{href}: {e}"))?;
    let layout = qtext::layout::layout(&doc, db);
    Ok(Some(Loaded { html, doc, layout, svgs: loaded.svgs }))
}

/// One fragment laid out for drawing: its document and layout, drawn with the context's fonts.
pub struct Display {
    pub doc: qtext::document::Document,
    pub layout: qtext::layout::DocumentLayout,
    /// The cut-out inline SVGs, `svgcache:1` first.
    pub svgs: Vec<Vec<u8>>,
}

/// An EPubContext as far as drawing needs it: the book's settings, its stylesheet cache
/// (+0x80, +0xc8) and the fonts. A context that ran rebuildIndex has the book's stylesheets and
/// @font-face fonts (FUN_1406e94b0); one that reused the index has none (docs/traces/epub.md
/// section 4).
pub struct EpubContext {
    settings: qtext::app::Settings,
    styles: Styles,
    pub db: FontDb,
    base_db: Box<dyn Fn() -> std::io::Result<FontDb> + Send>,
}

impl EpubContext {
    pub fn new(book: &Book, base_db: Box<dyn Fn() -> std::io::Result<FontDb> + Send>, book_css: bool) -> Result<EpubContext> {
        let settings = qtext::app::Settings {
            direction: language_direction(book.metadata.get("language").map_or("", String::as_str)),
            ..Default::default()
        };
        let mut db = base_db().context("app fonts")?;
        let styles = if book_css {
            styles(book, settings.text_scale, &mut db)
        } else {
            Styles { by_url: Vec::new(), list: Vec::new(), by_href: Vec::new(), font_paths: Vec::new() }
        };
        Ok(EpubContext { settings, styles, db, base_db })
    }

    /// loadFragment (FUN_1406e8340) for the item at `href`. None when the app would find no
    /// such item to load.
    pub fn fragment(&mut self, book: &Book, href: &str) -> Result<Option<Display>> {
        let Some(c) = chapter(book, href, &self.settings, &self.styles, Page::DESKTOP, &*self.base_db, &mut self.db)? else { return Ok(None) };
        let layout = c.layout.map_err(|e| anyhow!("{href}: layout: {e:?}"))?;
        Ok(Some(Display { doc: c.doc, layout, svgs: c.svgs }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction() {
        assert_eq!(language_direction(" AR-eg "), 1);
        assert_eq!(language_direction("he_IL"), 1);
        assert_eq!(language_direction("syr"), 1);
        assert_eq!(language_direction("en"), 0);
        assert_eq!(language_direction(""), 0);
        assert_eq!(language_direction("arab"), 0);
    }

    /// A small book through the whole pipeline, with the app's fonts (skipped without them).
    #[test]
    fn small_book() {
        let Some(qrc) = crate::text::resources_dir() else { return };
        let container = br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
        let opf = br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>T</dc:title><dc:language>en</dc:language></metadata>
<manifest><item id="ncx" href="toc.ncx"/><item id="a" href="Text/a.xhtml" media-type="application/xhtml+xml"/><item id="b" href="Text/b.xhtml" media-type="application/xhtml+xml"/><item id="s" href="Styles/s.css" media-type="text/css"/></manifest>
<spine><itemref idref="a"/><itemref idref="gone"/><itemref idref="b"/></spine></package>"#;
        let ncx = br#"<ncx><navMap><navPoint><navLabel><text>A</text></navLabel><content src="Text/a.xhtml"/></navPoint><navPoint><navLabel><text>B2</text></navLabel><content src="Text/b.xhtml#two"/></navPoint><navPoint><navLabel><text>X</text></navLabel><content src="Text/b.xhtml#nowhere"/></navPoint></navMap></ncx>"#;
        let para = "<p>Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.</p>".repeat(60);
        let a = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="../Styles/s.css"/></head><body><div><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><rect width="100" height="50"/></svg></div>{para}</body></html>"#);
        let b = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{para}<h1 id="two">Two</h1>{para}</body></html>"#);
        let css = b"p { margin: 1em 0; }";
        let archive = super::super::book::Archive::from_files(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            ("OEBPS/toc.ncx", ncx),
            ("OEBPS/Text/a.xhtml", a.as_bytes()),
            ("OEBPS/Text/b.xhtml", b.as_bytes()),
            ("OEBPS/Styles/s.css", css),
        ]);
        let book = Book::open(archive).unwrap();
        let db = || FontDb::app_fonts(&qrc, qtext::font::Mode::B, qtext::fontdb::Platform::Wine);
        let index = rebuild(&book, &db).unwrap();
        let f = &index.fragments;
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].first_block, f[0].first_page), (0, 0));
        assert_eq!((f[1].first_block, f[1].first_page), (f[0].block_count, f[0].page_count));
        assert!(f[0].page_count > 1 && f[1].page_count > f[0].page_count, "{f:?}");
        let pages: Vec<_> = index.toc.iter().map(|e| (e.title.clone().unwrap(), e.page)).collect();
        let two = pages[1].1;
        assert!(two > f[1].first_page && two < index.page_count(), "{pages:?}");
        assert_eq!(pages, [("A".into(), 0), ("B2".into(), two), ("X".into(), two)]);
        // The index round-trips through its file format.
        assert_eq!(Index::read(&index.write(), index.page_size).unwrap(), index);
    }
}
