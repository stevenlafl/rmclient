//! The local library as the app's entry loader sees it: one entry per `<uuid>.metadata` in the
//! library folder (populateEntries rejects other names), with the keys MetadataFile reads
//! (../../cloud/docs/api/sync.md, Per-document files).

use std::path::Path;

use serde_json::Value;

/// MetadataFile's type (FUN_14084dc60).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unknown,
    Document,
    Collection,
    Template,
}

impl Kind {
    pub fn parse(s: &str) -> Kind {
        match s {
            "DOC" | "document" | "DocumentType" => Kind::Document,
            "COL" | "collection" | "CollectionType" => Kind::Collection,
            "TemplateType" => Kind::Template,
            _ => Kind::Unknown,
        }
    }
}

/// Document.FileType, from `.content` fileType (see `file_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileType {
    #[default]
    Undefined,
    Notebook,
    Pdf,
    Ebook,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub file_type: FileType,
    /// Document +0x24c (getter FUN_140663080), from `.content` (see `page_count`).
    pub page_count: i64,
    /// `.metadata` lastOpenedPage.
    pub last_opened_page: i64,
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Parent collection id, "" for the top level, "trash" when trashed.
    pub parent: String,
    /// ms since epoch.
    pub last_modified: i64,
    pub created: i64,
    pub pinned: bool,
}

/// QString::toLongLong of the value's string form: anything else is 0.
fn ms(v: &Value) -> i64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

pub fn parse_metadata(id: &str, text: &[u8]) -> Option<Entry> {
    let v: Value = serde_json::from_slice(text).ok()?;
    v.as_object()?;
    Some(Entry {
        file_type: FileType::Undefined,
        page_count: 0,
        last_opened_page: v["lastOpenedPage"].as_i64().unwrap_or(0),
        id: id.to_owned(),
        name: v["visibleName"].as_str().unwrap_or_default().to_owned(),
        kind: Kind::parse(v["type"].as_str().unwrap_or_default()),
        parent: v["parent"].as_str().unwrap_or_default().to_owned(),
        last_modified: ms(&v["lastModified"]),
        created: ms(&v["createdTime"]),
        pinned: v["pinned"].as_bool().unwrap_or(false),
    })
}

/// Document::setContentMetadata (document.cpp, FUN_1406669f0): an empty fileType is filled
/// from the files present, `<id>.pdf` then `<id>.epub`, else notebook (the two paths checked are
/// inferred from which name each branch picks); then FUN_14065ef70 matches "notebook", "pdf",
/// "epub" exactly, and anything else logs "Read fileType is undefined, falling back to Notebook
/// for" and is a Notebook. A document with no `.content` is treated the same (inferred).
pub fn file_type(dir: &Path, id: &str, read: &str) -> FileType {
    let name = if read.is_empty() {
        if dir.join(format!("{id}.pdf")).exists() {
            "pdf"
        } else if dir.join(format!("{id}.epub")).exists() {
            "epub"
        } else {
            "notebook"
        }
    } else {
        read
    };
    match name {
        "notebook" => FileType::Notebook,
        "pdf" => FileType::Pdf,
        "epub" => FileType::Ebook,
        _ => {
            log::warn!("Read fileType is undefined, falling back to Notebook for {id}");
            FileType::Notebook
        }
    }
}

/// setContentMetadata's page count: a pageCount key below 1 logs "Invalid pageCount entry" and
/// gives max(1, pages); with no key, the pages. The page list counted (FUN_14087b230) is taken
/// as `cPages.pages` (format 2), else `pages` (inferred: which list it reads was not traced).
pub fn page_count(c: &Value) -> i64 {
    let pages = c["cPages"]["pages"].as_array().or_else(|| c["pages"].as_array()).map_or(0, |a| a.len() as i64);
    match c.get("pageCount") {
        None => pages,
        Some(v) => match v.as_i64() {
            Some(n) if n >= 1 => n,
            _ => {
                log::debug!("Invalid pageCount entry");
                pages.max(1)
            }
        },
    }
}

/// Every entry in the library folder; unreadable or malformed metadata is skipped with a log
/// line.
pub fn load(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for f in rd.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".metadata") else { continue };
        if uuid::Uuid::parse_str(id).is_err() {
            log::warn!("Invalid metadata name: {name}");
            continue;
        }
        match std::fs::read(f.path()).ok().and_then(|b| parse_metadata(id, &b)) {
            Some(mut e) => {
                let c = std::fs::read(dir.join(format!("{id}.content"))).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                let c = c.unwrap_or_default();
                if e.kind == Kind::Document {
                    e.file_type = file_type(dir, id, c["fileType"].as_str().unwrap_or_default());
                }
                e.page_count = page_count(&c);
                out.push(e)
            }
            None => log::warn!("cannot read {name}"),
        }
    }
    out
}

/// LibraryView.Filter bits (library.md 2.3).
pub mod filter {
    pub const NATIVE: u32 = 1;
    pub const COLLECTIONS: u32 = 2;
    pub const PDFS: u32 = 4;
    pub const EBOOKS: u32 = 8;
    pub const PINNED: u32 = 16;
    pub const TAGS: u32 = 128;
    pub const DOCUMENTS: u32 = 13;
}

pub const TRASH_ID: &str = "trash";

/// The filter (FUN_140bbccc0) for one entry; tags are not synced into Entry yet, so the Tags
/// bit admits nothing.
fn admits(e: &Entry, f: u32) -> bool {
    use filter::*;
    let ty = match e.kind {
        Kind::Collection => f & COLLECTIONS != 0,
        Kind::Document => match e.file_type {
            FileType::Notebook => f & NATIVE != 0,
            FileType::Pdf => f & PDFS != 0,
            FileType::Ebook => f & EBOOKS != 0,
            FileType::Undefined => false,
        },
        _ => false,
    };
    ty && (f & PINNED == 0 || e.pinned) && f & TAGS == 0
}

/// QCollator numeric compare of lower-cased names, approximated: digit runs compare by value.
pub fn name_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (n, m) = (take(&mut x), take(&mut y));
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o.is_ne() {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Sort (FUN_140bbe050) with SortOrder LastModifiedDate (HomeSortOrder's default): collections
/// first, by name; documents newest first. Stable, as library.md 2.8 asks of rmclient.
fn sort(v: &mut [&Entry]) {
    v.sort_by(|a, b| {
        let (ac, bc) = (a.kind == Kind::Collection, b.kind == Kind::Collection);
        bc.cmp(&ac).then_with(|| {
            if a.kind != Kind::Document || b.kind != Kind::Document {
                name_cmp(&a.name, &b.name)
            } else {
                b.last_modified.cmp(&a.last_modified)
            }
        })
    });
}

fn descendants<'a>(all: &'a [Entry], dir: &str, out: &mut Vec<&'a Entry>) {
    for e in all.iter().filter(|e| e.parent == dir) {
        out.push(e);
        if e.kind == Kind::Collection {
            descendants(all, &e.id, out);
        }
    }
}

/// LibraryNavigator::updateEntries (FUN_140bbe500): the current directory's children, or with
/// ignoreParent everything under it, filtered and sorted. Trash is reached only as its own
/// directory (open question 7 in library.md; inferred: "trash" is not a child of root).
pub fn view<'a>(all: &'a [Entry], dir: &str, f: u32, ignore_parent: bool) -> Vec<&'a Entry> {
    let mut v = Vec::new();
    if ignore_parent {
        descendants(all, dir, &mut v);
    } else {
        v.extend(all.iter().filter(|e| e.parent == dir));
    }
    v.retain(|e| admits(e, f));
    sort(&mut v);
    v
}

/// Whether a directory id still exists ("" root and trash always do).
pub fn dir_exists(all: &[Entry], dir: &str) -> bool {
    dir.is_empty() || dir == TRASH_ID || all.iter().any(|e| e.id == dir && e.kind == Kind::Collection)
}

/// Document subtext (FUN_140668ef0 / progressText FUN_140664b50), without the password and
/// transfer cases; folder text from ContentEntriesBase.qml:58.
pub fn subtext(all: &[Entry], e: &Entry) -> String {
    match e.kind {
        Kind::Collection => match all.iter().filter(|c| c.parent == e.id).count() {
            1 => "1 item".into(),
            n => format!("{n} items"),
        },
        _ if e.file_type == FileType::Ebook => {
            if e.page_count < 2 {
                "0% read".into()
            } else {
                format!("{}% read", ((e.last_opened_page as f64 / e.page_count as f64) * 100.0).round())
            }
        }
        _ => format!("Page {} of {}", e.last_opened_page.max(0) + 1, e.page_count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(id: &str, name: &str, kind: Kind, ft: FileType, parent: &str, lm: i64, pinned: bool) -> Entry {
        Entry { file_type: ft, page_count: 3, last_opened_page: 0, id: id.into(), name: name.into(), kind, parent: parent.into(), last_modified: lm, created: 0, pinned }
    }

    #[test]
    fn navigator_view() {
        use filter::*;
        let all = vec![
            ent("f10", "Folder 10", Kind::Collection, FileType::Undefined, "", 0, false),
            ent("f2", "folder 2", Kind::Collection, FileType::Undefined, "", 0, true),
            ent("n", "Note", Kind::Document, FileType::Notebook, "", 5, false),
            ent("p", "Paper", Kind::Document, FileType::Pdf, "", 9, true),
            ent("q", "Inner", Kind::Document, FileType::Pdf, "f2", 1, false),
            ent("t", "Gone", Kind::Document, FileType::Notebook, TRASH_ID, 1, false),
            ent("u", "Odd", Kind::Document, FileType::Undefined, "", 1, false),
        ];
        let ids = |v: Vec<&Entry>| v.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(",");
        assert_eq!(ids(view(&all, "", DOCUMENTS, false)), "p,n", "newest first; folders are the other model's");
        assert_eq!(ids(view(&all, "", COLLECTIONS, false)), "f2,f10", "numeric names");
        assert_eq!(ids(view(&all, "", PDFS, true)), "p,q", "PDFs everywhere under root");
        assert_eq!(ids(view(&all, "", PINNED | DOCUMENTS, true)), "p");
        assert_eq!(ids(view(&all, "", PINNED | COLLECTIONS, true)), "f2");
        assert_eq!(ids(view(&all, TRASH_ID, DOCUMENTS, false)), "t");
        assert!(dir_exists(&all, "f2") && !dir_exists(&all, "n") && !dir_exists(&all, "gone"));
        assert_eq!(subtext(&all, &all[1]), "1 item");
        assert_eq!(subtext(&all, &all[2]), "Page 1 of 3");
    }

    #[test]
    fn metadata_keys() {
        let e = parse_metadata(
            "x",
            br#"{"visibleName":"A","type":"CollectionType","parent":"trash","lastModified":"1700000000000","pinned":true}"#,
        )
        .unwrap();
        assert_eq!((e.kind, e.parent.as_str(), e.last_modified, e.pinned), (Kind::Collection, "trash", 1_700_000_000_000, true));
        // A number where a string is expected reads as 0, as toString().toLongLong does.
        let e = parse_metadata("x", br#"{"type":"DOC","lastModified":1700000000000}"#).unwrap();
        assert_eq!((e.kind, e.last_modified), (Kind::Document, 0));
        assert!(parse_metadata("x", b"[1]").is_none());
        let dir = std::env::temp_dir().join(format!("rmclient-ft-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(file_type(&dir, "a", "PDF"), FileType::Notebook, "exact match only");
        assert_eq!(file_type(&dir, "a", ""), FileType::Notebook);
        std::fs::write(dir.join("a.epub"), b"").unwrap();
        assert_eq!(file_type(&dir, "a", ""), FileType::Ebook);
        std::fs::write(dir.join("a.pdf"), b"").unwrap();
        assert_eq!(file_type(&dir, "a", ""), FileType::Pdf, "pdf is checked first");
        assert_eq!(file_type(&dir, "a", "epub"), FileType::Ebook);
        std::fs::remove_dir_all(&dir).ok();
        let pc = |v: &str| page_count(&serde_json::from_str(v).unwrap());
        assert_eq!(pc(r#"{"pageCount":0,"pages":null}"#), 1, "rmapi's fresh PDF");
        assert_eq!(pc(r#"{"pageCount":7}"#), 7);
        assert_eq!(pc(r#"{"pageCount":0,"cPages":{"pages":[1,2,3]}}"#), 3);
        assert_eq!(pc(r#"{"pages":["a","b"]}"#), 2);
        assert_eq!(pc("{}"), 0);
    }
}
