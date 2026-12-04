//! EPubContainer (src/epub/src/epubcontainer.cpp in the app): opening a book, its package
//! metadata, manifest, spine and table of contents (docs/traces/epub.md 1.1 and 2.3,
//! epub-svg-toc.md 3 and 4). Every XML file goes through dom.rs, so a file that breaks part way
//! keeps what came before the break.

use std::collections::{BTreeMap, HashMap};

use super::dom::{Dom, NodeId};
use super::kzip::{self, Node};
use super::path::{clean_path, file_info_path};

/// The book's files, as KZip reads them (kzip.rs). The app's archive (FUN_1406f6c20) splits a
/// path on '/' with empty parts skipped, finds each folder with KArchiveDirectory::entry
/// (FUN_14072d5f0) and the file with file() (FUN_14072dca0): exact, case-sensitive names, each
/// part cleaned again, so a `..` part is found only when the archive holds a ".." folder.
#[derive(Debug, Default)]
pub struct Archive {
    root: HashMap<String, Node>,
}

impl Archive {
    pub fn from_zip(bytes: &[u8]) -> anyhow::Result<Archive> {
        kzip::open(bytes).map(|root| Archive { root }).map_err(|e| anyhow::anyhow!(e))
    }

    #[cfg(test)]
    pub fn from_files(files: &[(&str, &[u8])]) -> Archive {
        let mut root = HashMap::new();
        for (p, b) in files {
            let mut dir = &mut root;
            let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
            for f in &parts[..parts.len() - 1] {
                let Node::Dir(d) = dir.entry(f.to_string()).or_insert_with(|| Node::Dir(HashMap::new())) else { panic!() };
                dir = d;
            }
            dir.insert(parts[parts.len() - 1].to_string(), Node::File(Some(b.to_vec()), b.len() as u32, kzip::Meta::default()));
        }
        Archive { root }
    }

    /// FUN_1406f6bf0: the file at `path`, or None ("Unable to find file").
    pub fn open(&self, path: &str) -> Option<&[u8]> {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let (last, folders) = parts.split_last()?;
        let mut dir = &self.root;
        for f in folders {
            match kzip::lookup(dir, f)? {
                Node::Dir(d) => dir = d,
                Node::File(..) => return None,
            }
        }
        match kzip::lookup(dir, last)? {
            Node::File(d, ..) => d.as_deref(),
            Node::Dir(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// cleanPath(opf dir + percent-decoded href).
    pub href: String,
    pub media_type: String,
}

/// One table of contents entry as the map at container +0x88 holds it (epub-svg-toc.md 3.4).
#[derive(Debug, Clone, PartialEq)]
pub struct TocNode {
    /// None for a null QString (an NCX navPoint without navLabel/text).
    pub title: Option<String>,
    pub href: Option<String>,
    pub depth: i32,
}

#[derive(Debug, Default)]
pub struct Book {
    pub archive: Archive,
    /// The package metadata hash (container +0x28): one value per key, the last stored.
    pub metadata: HashMap<String, String>,
    /// Every creator, in order (container +0xc0).
    pub creators: Vec<String>,
    pub manifest: HashMap<String, Item>,
    /// Manifest hrefs of the `text/css` items, in manifest order (container +0x58).
    pub stylesheets: Vec<String>,
    /// Spine idrefs found in the manifest, in order (container +0x38).
    pub spine: Vec<String>,
    /// The id of the last manifest item with properties exactly "nav" (container +0x90).
    pub nav: String,
    /// The id of the last manifest item with properties exactly "cover-image" or id "cover"
    /// (container +0xa8; None while that QString is null).
    pub cover: Option<String>,
}

/// QUrl::fromPercentEncoding(s.toUtf8()): QByteArray::fromPercentEncoding (qbytearray.cpp:4723),
/// which decodes `%` and the next two bytes whenever two follow, hex or not, then fromUtf8.
pub fn from_percent_encoding(s: &str) -> String {
    let b = s.as_bytes();
    let nib = |c: u8| match c {
        b'0'..=b'9' => (c - b'0') as i32,
        b'a'..=b'f' => (c - b'a' + 10) as i32,
        b'A'..=b'F' => (c - b'A' + 10) as i32,
        _ => c as i32,
    };
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(((nib(b[i + 1]) << 4) | nib(b[i + 2])) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    super::css::from_local_8bit(&out)
}

/// QString::toInt(&ok, 10) (epub-svg-toc.md 3.2): Latin-1, leading and trailing ASCII
/// whitespace allowed, one sign, decimal digits, inside int.
pub fn qt_to_int(s: &str) -> Option<i32> {
    let ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r');
    let t = s.trim_start_matches(ws).trim_end_matches(ws);
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse::<i64>().ok().and_then(|v| i32::try_from(v).ok())
}

impl Book {
    /// FUN_1406f7f10 for an .epub file: the archive, the `mimetype` entry (missing fails, other
    /// contents only warn), then container.xml. Err when the app's open returns false ("The
    /// document was not loaded").
    pub fn open(archive: Archive) -> Result<Book, String> {
        let mut book = Book { archive, ..Book::default() };
        let Some(m) = book.archive.open("mimetype") else { return Err("Unable to find file mimetype".into()) };
        if m != b"application/epub+zip" {
            log::warn!("Unexpected mimetype {}", String::from_utf8_lossy(m));
        }
        if !book.read_container() {
            return Err("Unable to find and use any content files".into());
        }
        Ok(book)
    }

    /// FUN_1406f8290: each `rootfile` in document order; the first whose OPF opens is used.
    fn read_container(&mut self) -> bool {
        let Some(bytes) = self.archive.open("META-INF/container.xml").map(|b| b.to_vec()) else {
            log::warn!("no container file");
            return false;
        };
        let dom = Dom::parse(&bytes, false);
        for rf in dom.elements_by_tag_name(0, "rootfile") {
            let path = dom.attribute(rf, "full-path").unwrap_or_default().to_string();
            if path.is_empty() {
                log::warn!("Invalid root file entry: {path:?}");
            } else if self.read_package(&path) {
                return true;
            }
        }
        false
    }

    /// FUN_1406f8660: false only when the file is missing.
    fn read_package(&mut self, path: &str) -> bool {
        let Some(bytes) = self.archive.open(path).map(|b| b.to_vec()) else { return false };
        let dom = Dom::parse(&bytes, true);
        for md in dom.elements_by_tag_name(0, "metadata") {
            for &c in dom.children(md) {
                self.metadata_node(&dom, c);
            }
        }
        let dir = match path.rfind('/') {
            Some(i) if i > 0 => &path[..=i],
            _ => "",
        };
        for m in dom.elements_by_tag_name(0, "manifest") {
            for it in dom.elements_by_tag_name(m, "item") {
                self.manifest_item(&dom, it, dir);
            }
        }
        for s in dom.elements_by_tag_name(0, "spine") {
            for r in dom.elements_by_tag_name(s, "itemref") {
                let idref = dom.attribute(r, "idref").unwrap_or_default();
                if idref.is_empty() {
                    log::warn!("Invalid spine item");
                } else if self.manifest.contains_key(idref) {
                    self.spine.push(idref.to_string());
                } else {
                    log::warn!("Unable to find {idref:?} in items");
                }
            }
        }
        true
    }

    /// FUN_1406fa040.
    fn manifest_item(&mut self, dom: &Dom, it: NodeId, dir: &str) {
        let id = dom.attribute(it, "id").unwrap_or_default().to_string();
        let href = from_percent_encoding(dom.attribute(it, "href").unwrap_or_default());
        let media_type = dom.attribute(it, "media-type").unwrap_or_default().to_string();
        let properties = dom.attribute(it, "properties").unwrap_or_default();
        if id.is_empty() || href.is_empty() {
            log::warn!("Invalid item");
            return;
        }
        let href = clean_path(&format!("{dir}{href}"));
        if properties == "nav" {
            self.nav = id.clone();
        }
        if properties == "cover-image" || id == "cover" {
            self.cover = Some(id.clone());
        }
        if media_type == "text/css" {
            self.stylesheets.push(href.clone());
        }
        self.manifest.insert(id, Item { href, media_type });
    }

    /// EpubContainer::getImage (FUN_1406f68f0) for the cover item: the item's bytes when its
    /// media-type is byte for byte one QImageReader::supportedMimeTypes lists with the app's
    /// plugins (qgif, qico, qjpeg, qsvg next to reMarkable.exe, and Qt6Gui's built-in formats).
    /// QImage::fromData then picks the decoder from the bytes, not the type.
    pub fn cover_bytes(&self) -> Option<&[u8]> {
        const SUPPORTED: &[&str] = &[
            "image/bmp",
            "image/gif",
            "image/jpeg",
            "image/png",
            "image/svg+xml",
            "image/svg+xml-compressed",
            "image/vnd.microsoft.icon",
            "image/x-portable-bitmap",
            "image/x-portable-graymap",
            "image/x-portable-pixmap",
            "image/x-xbitmap",
            "image/x-xpixmap",
        ];
        let item = self.manifest.get(self.cover.as_deref()?)?;
        if !SUPPORTED.contains(&item.media_type.as_str()) {
            return None;
        }
        self.archive.open(&item.href)
    }

    /// FUN_1406fab70, one child node of `<metadata>`.
    fn metadata_node(&mut self, dom: &Dom, n: NodeId) {
        if dom.is_comment(n) {
            return;
        }
        let tag = dom.tag_name(n);
        let (key, value) = if tag == "meta" {
            (dom.attribute(n, "name").unwrap_or_default().to_string(), dom.attribute(n, "content").unwrap_or_default().to_string())
        } else if tag == "link" {
            (String::new(), String::new())
        } else if dom.prefix(n) == Some("dc") {
            if tag == "date" {
                let event = dom.attribute(n, "event").unwrap_or_default();
                let key = if event.is_empty() {
                    if self.metadata.contains_key("date") {
                        log::warn!("Date already exists, ignore date with event: {event:?}");
                        return;
                    }
                    "date".to_string()
                } else if event == "publication" {
                    "date".to_string()
                } else {
                    event.to_string()
                };
                (key, dom.text(n))
            } else if tag == "title" && self.metadata.contains_key("title") && !matches!(dom.attribute(n, "id"), Some("full-title" | "fulltitle")) {
                (String::new(), String::new())
            } else {
                (tag.to_string(), dom.text(n))
            }
        } else {
            log::warn!("Unsupported metadata tag {tag:?}");
            return;
        };
        if key == "creator" {
            self.creators.push(value.clone());
        }
        if !key.is_empty() && !value.is_empty() {
            self.metadata.insert(key, value);
        }
    }

    /// FUN_1406fd270 via FUN_1406f72f0: the NCX of the manifest item with id "ncx", else the
    /// nav document; None when that parse fails or there is neither.
    pub fn toc(&self) -> Option<BTreeMap<i32, TocNode>> {
        if let Some(ncx) = self.manifest.get("ncx") {
            return self.ncx(&ncx.href);
        }
        if !self.nav.is_empty() {
            let href = self.manifest.get(&self.nav).map(|i| i.href.clone()).unwrap_or_default();
            return self.nav_toc(&href);
        }
        None
    }

    fn toc_dir(href: &str) -> String {
        if href.contains('/') { file_info_path(href) } else { String::new() }
    }

    /// FUN_1406fc210 with FUN_1406fcbe0 and FUN_1406fc610.
    fn ncx(&self, href: &str) -> Option<BTreeMap<i32, TocNode>> {
        let bytes = self.archive.open(href)?;
        let dom = Dom::parse(bytes, false);
        let dir = Self::toc_dir(href);
        let nav_map = dom.document_element().and_then(|r| dom.first_child_element(r, "navMap"));
        let Some(nav_map) = nav_map else {
            log::warn!("Cannot find <navMap> element");
            return None;
        };
        let Some(first) = dom.first_child_element(nav_map, "navPoint") else {
            log::warn!("navMap contains no navPoints");
            return None;
        };
        let mut map = BTreeMap::new();
        let mut counter = 0;
        Self::nav_points(&dom, Some(first), &mut counter, 0, &dir, &mut map);
        Some(map)
    }

    fn nav_points(dom: &Dom, node: Option<NodeId>, counter: &mut i32, depth: i32, dir: &str, map: &mut BTreeMap<i32, TocNode>) {
        let Some(n) = node else { return };
        if depth == 20 {
            log::warn!("Way too deep now...");
            return;
        }
        let title = dom.first_child_element(n, "navLabel").and_then(|l| dom.first_child_element(l, "text")).map(|t| dom.text(t));
        let mut href = dom.first_child_element(n, "content").and_then(|c| dom.attribute(c, "src")).map(str::to_string);
        let key = dom.attribute(n, "playOrder").and_then(qt_to_int).unwrap_or(*counter + 1);
        if !dir.is_empty() {
            href = Some(format!("{dir}/{}", href.unwrap_or_default()));
        }
        map.insert(key, TocNode { title, href, depth });
        *counter += 1;
        Self::nav_points(dom, dom.first_child_element(n, "navPoint"), counter, depth + 1, dir, map);
        Self::nav_points(dom, dom.next_sibling_element(n, "navPoint"), counter, depth, dir, map);
    }

    /// FUN_1406fbfe0 with FUN_1406fbce0 and FUN_1406f94a0.
    fn nav_toc(&self, href: &str) -> Option<BTreeMap<i32, TocNode>> {
        let bytes = self.archive.open(href)?;
        let dom = Dom::parse(bytes, false);
        let dir = Self::toc_dir(href);
        let mut map = BTreeMap::new();
        for nav in dom.elements_by_tag_name(0, "nav") {
            if dom.attribute(nav, "epub:type") != Some("toc") {
                log::warn!("Nav element is missing epub:type=toc");
                continue;
            }
            let mut counter = 0;
            Self::nav_list(&dom, dom.first_child_element(nav, "ol"), &mut counter, 0, &dir, &mut map);
        }
        Some(map)
    }

    fn nav_list(dom: &Dom, ol: Option<NodeId>, counter: &mut i32, depth: i32, dir: &str, map: &mut BTreeMap<i32, TocNode>) {
        let Some(ol) = ol else { return };
        if depth == 20 {
            log::warn!("Way too deep now...");
            return;
        }
        let mut li = dom.first_child_element(ol, "li");
        while let Some(l) = li {
            let mut c = dom.first_child_element(l, "");
            while let Some(e) = c {
                match dom.tag_name(e) {
                    "a" => {
                        *counter += 1;
                        let a = dom.attribute(e, "href");
                        let href = match (dir.is_empty(), a) {
                            (true, None) => None,
                            (true, Some(a)) => Some(a.to_string()),
                            (false, a) => Some(format!("{dir}/{}", a.unwrap_or_default())),
                        };
                        map.insert(*counter, TocNode { title: Some(dom.text(e)), href, depth });
                    }
                    "ol" => Self::nav_list(dom, Some(e), counter, depth + 1, dir, map),
                    other => log::debug!("Unhandled item: {other}"),
                }
                c = dom.next_sibling_element(e, "");
            }
            li = dom.next_sibling_element(l, "li");
        }
    }

    /// FUN_14058f400: the fields documentMetadata gets.
    pub fn title(&self) -> Option<&str> {
        self.metadata.get("title").map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTAINER: &[u8] = b"<?xml version=\"1.0\"?><container xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"missing.opf\"/><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>";

    fn opf(body: &str) -> Vec<u8> {
        format!("<?xml version=\"1.0\"?><package xmlns=\"http://www.idpf.org/2007/opf\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" version=\"2.0\">{body}</package>").into_bytes()
    }

    #[test]
    fn the_cover_is_the_last_cover_image_or_id_cover_item_with_a_qt_image_type() {
        let book = |items: &str| {
            let p = opf(&format!("<manifest>{items}</manifest>"));
            let a = Archive::from_files(&[("mimetype", b"application/epub+zip"), ("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &p), ("OEBPS/a.png", b"A"), ("OEBPS/b.jpg", b"B")]);
            Book::open(a).unwrap()
        };
        let b = book(r#"<item id="x" href="a.png" media-type="image/png" properties="cover-image"/><item id="cover" href="b.jpg" media-type="image/jpeg"/>"#);
        assert_eq!(b.cover.as_deref(), Some("cover"));
        assert_eq!(b.cover_bytes(), Some(&b"B"[..]));
        // properties must be exactly "cover-image", and the type exactly one Qt lists.
        let b = book(r#"<item id="x" href="a.png" media-type="image/png" properties="cover-image svg"/>"#);
        assert_eq!(b.cover, None);
        let b = book(r#"<item id="x" href="b.jpg" media-type="image/jpg" properties="cover-image"/>"#);
        assert_eq!(b.cover.as_deref(), Some("x"));
        assert_eq!(b.cover_bytes(), None);
    }

    #[test]
    fn opens_the_first_rootfile_that_exists() {
        let p = opf(r#"<metadata><dc:title>First</dc:title><dc:title id="sub">Sub</dc:title><dc:creator>A</dc:creator><dc:creator/><meta name="creator" content="B"/><title>no prefix</title></metadata>
            <manifest><item id="c1" href="Text/ch%2001.xhtml" media-type="application/xhtml+xml"/><item id="css" href="../Styles/a.css" media-type="text/css"/><item id="nav" href="nav.xhtml" properties="nav"/><item href="x"/></manifest>
            <spine toc="ncx"><itemref idref="c1"/><itemref idref="gone"/><itemref idref="c1"/></spine>"#);
        let a = Archive::from_files(&[("mimetype", b"application/epub+zip"), ("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &p)]);
        let b = Book::open(a).unwrap();
        assert_eq!(b.title(), Some("First"));
        assert_eq!(b.creators, ["A", "", "B"]);
        assert_eq!(b.manifest["c1"].href, "OEBPS/Text/ch 01.xhtml");
        assert_eq!(b.stylesheets, ["Styles/a.css"]);
        assert_eq!(b.nav, "nav");
        assert_eq!(b.spine, ["c1", "c1"]);
    }

    #[test]
    fn metadata_rules() {
        let p = opf(r#"<metadata xmlns:opf="http://www.idpf.org/2007/opf"><dc:title>First</dc:title><dc:title id="fulltitle">Full</dc:title><dc:date>2001</dc:date><dc:date opf:event="modification">2002</dc:date><dc:date>2003</dc:date><dc:date opf:event="publication">2004</dc:date><dc:language> en </dc:language></metadata>"#);
        let a = Archive::from_files(&[("mimetype", b"x"), ("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &p)]);
        let b = Book::open(a).unwrap();
        assert_eq!(b.title(), Some("Full"));
        assert_eq!(b.metadata["date"], "2004");
        assert_eq!(b.metadata["modification"], "2002");
        assert_eq!(b.metadata["language"], " en ");
        let a = Archive::from_files(&[("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &p)]);
        assert!(Book::open(a).is_err());
    }

    #[test]
    fn ncx_and_nav() {
        let ncx = br#"<ncx><navMap><navPoint playOrder="3"><navLabel><text>C</text></navLabel><content src="Text/c.xhtml#x"/><navPoint><navLabel><text>C1</text></navLabel><content src="Text/c.xhtml"/></navPoint></navPoint><navPoint playOrder=" 1 "><content src="a.xhtml"/></navPoint></navMap></ncx>"#;
        let p = opf(r#"<manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest>"#);
        let a = Archive::from_files(&[("mimetype", b"application/epub+zip"), ("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &p), ("OEBPS/toc.ncx", ncx)]);
        let t = Book::open(a).unwrap().toc().unwrap();
        let got: Vec<_> = t.iter().map(|(k, v)| (*k, v.title.clone(), v.href.clone(), v.depth)).collect();
        assert_eq!(
            got,
            [
                (1, None, Some("OEBPS/a.xhtml".into()), 0),
                (2, Some("C1".into()), Some("OEBPS/Text/c.xhtml".into()), 1),
                (3, Some("C".into()), Some("OEBPS/Text/c.xhtml#x".into()), 0),
            ]
        );
        let nav = br#"<html xmlns:epub="e"><body><nav epub:type="landmarks"><ol><li><a href="x">L</a></li></ol></nav><nav epub:type="toc"><ol><li><span>H</span><a href="../Text/c.xhtml">
 <b>One</b> </a><ol><li><a href="d.xhtml">Two</a></li></ol></li></ol></nav></body></html>"#;
        let p = opf(r#"<manifest><item id="n" href="nav/nav.xhtml" properties="nav"/></manifest>"#);
        let a = Archive::from_files(&[("mimetype", b"application/epub+zip"), ("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", &p), ("OEBPS/nav/nav.xhtml", nav)]);
        let t = Book::open(a).unwrap().toc().unwrap();
        let got: Vec<_> = t.iter().map(|(k, v)| (*k, v.title.clone().unwrap(), v.href.clone().unwrap(), v.depth)).collect();
        assert_eq!(got, [(1, "One".into(), "OEBPS/nav/../Text/c.xhtml".into(), 0), (2, "Two".into(), "OEBPS/nav/d.xhtml".into(), 1)]);
    }

    #[test]
    fn archive_paths() {
        let a = Archive::from_files(&[("OEBPS/a.png", b"x")]);
        assert!(a.open("/OEBPS//a.png").is_some());
        assert!(a.open("OEBPS/../OEBPS/a.png").is_none());
        assert!(a.open("oebps/a.png").is_none());
        assert_eq!(qt_to_int(" 3 "), Some(3));
        assert_eq!(qt_to_int("+3"), Some(3));
        assert_eq!(qt_to_int("3a"), None);
        assert_eq!(qt_to_int("4294967296"), None);
        assert_eq!(from_percent_encoding("a%20b%2"), "a b%2");
        assert_eq!(from_percent_encoding("%zz"), "\u{fffd}");
    }
}
