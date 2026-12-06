//! The local library as the app's entry loader sees it: one entry per `*.metadata` in the
//! library folder, its id the name up to the first dot (sync's populateEntries is what rejects
//! non-UUID names; the loader does not), with the keys MetadataFile reads
//! (../../cloud/docs/api/sync.md, Per-document files).

use std::collections::BTreeMap;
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
    /// `.metadata` lastOpenedPage (MetadataFile +0x90): -1 when the key is absent, the
    /// default the Entry constructors store (0x14067f097, 0x14067fef7), which fromJson keeps.
    pub last_opened_page: i64,
    /// Document::lastOpenedPage (FUN_140660ca0), what the subtext, the cover and the page a
    /// document opens on read (see `current_page`).
    pub current_page: i64,
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Parent collection id, "" for the top level, "trash" when trashed.
    pub parent: String,
    /// ms since epoch.
    pub last_modified: i64,
    pub created: i64,
    /// `.metadata` lastOpened (ms); lastModified when absent (FUN_14084cef0, document.md).
    pub last_opened: i64,
    /// Document +0x240: `.content` sizeInBytes (a decimal string, toLongLong), else the files'
    /// sizes on disk (FUN_1406651d0, `disk_size`).
    pub size_bytes: i64,
    /// `.content` coverPageNumber, read with toInt(-1) (FUN_1406cda70): below 0 the cover is
    /// the last opened page (ContentEntriesBase.qml:43-49).
    pub cover_page_number: i64,
    /// .content `lockedByPassword`: the key's presence locks, whatever its value
    /// (setContentMetadata FUN_1406669f0, docs/traces/pdf-password.md 1).
    pub locked_by_password: bool,
    pub pinned: bool,
    /// `.content` tags: name and timestamp (ms), as Tag's fromJson (FUN_14087b800) reads them.
    pub tags: Vec<(String, i64)>,
    /// `.content` pageTags: page id, name and timestamp (FUN_140880c10 writes
    /// `{"name", "timestamp", "pageId"}`).
    pub page_tags: Vec<(String, String, i64)>,
    /// The visible pages' ids in order (see `page_ids`).
    pub page_ids: Vec<String>,
    /// Whether a missing page thumbnail may fall back to `<index>.png`: FUN_14065fde0 is false
    /// (see `index_thumbnails`).
    pub index_thumbnails: bool,
}

/// FUN_1406651d0 through FUN_14083df70: a document's size when `.content` has no sizeInBytes.
/// The files beside the entry with the suffixes of table 0x14101bbb0, plus everything one level
/// inside its folders (table 0x141013620); a folder counts 0 (inferred: QFileInfo-like sizes).
pub(crate) fn disk_size(dir: &Path, id: &str) -> i64 {
    const FILES: [&str; 9] = [".content", ".pagedata", ".metadata", ".pdf", ".epub", ".epubindex", ".crdt", ".local", ".template"];
    const DIRS: [&str; 4] = ["", ".thumbnails", ".textconversion", ".highlights"];
    let size = |p: &Path| std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file).map_or(0, |m| m.len() as i64);
    let mut n: i64 = FILES.iter().map(|x| size(&dir.join(format!("{id}{x}")))).sum();
    for d in DIRS {
        for f in std::fs::read_dir(dir.join(format!("{id}{d}"))).into_iter().flatten().flatten() {
            n += size(&f.path());
        }
    }
    n
}

/// QJsonValue::toInt(-1): a number that is a whole int, else -1.
pub(crate) fn qt_to_int_or_minus1(v: &Value) -> i64 {
    v.as_f64().filter(|f| f.fract() == 0.0 && *f >= i32::MIN as f64 && *f <= i32::MAX as f64).map_or(-1, |f| f as i64)
}

/// MetadataFile fromJson's lastOpenedPage (FUN_14084cf70): read with QJsonValue::toInt (a
/// whole number in int range, else 0) only when the key is present, else the constructor's -1.
pub fn metadata_last_opened_page(v: Option<&Value>) -> i64 {
    match v {
        None => -1,
        Some(v) => v.as_f64().filter(|f| f.fract() == 0.0 && *f >= f64::from(i32::MIN) && *f <= f64::from(i32::MAX)).map_or(0, |f| f as i64),
    }
}

/// Document::lastOpenedPage (FUN_140660ca0, the tail of the cover rule FUN_14065b430): when the
/// Document's PageMap holds any page, the index of its cPages `lastOpened` page
/// (content::last_opened_index), else `.metadata` lastOpenedPage; either way at least 0. So for
/// a format 2 document `.metadata` lastOpenedPage is not read. The subtext (progressText
/// FUN_140664b50), the cover when coverPageNumber is below 0, and the page a document opens on
/// (QmlDocumentWrapper property 2) all read it. Not copied: a format 1 document's PageMap is
/// filled when it gets a worker in the app's session (createWorker), after which a
/// lastOpenedPage past the last page reads 0 instead of itself.
pub fn current_page(c: &Value, metadata_page: i64) -> i64 {
    crate::content::last_opened_index(c).unwrap_or(metadata_page).max(0)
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
        last_opened_page: metadata_last_opened_page(v.get("lastOpenedPage")),
        current_page: 0,
        id: id.to_owned(),
        name: v["visibleName"].as_str().unwrap_or_default().to_owned(),
        kind: Kind::parse(v["type"].as_str().unwrap_or_default()),
        parent: v["parent"].as_str().unwrap_or_default().to_owned(),
        last_modified: ms(&v["lastModified"]),
        created: ms(&v["createdTime"]),
        last_opened: if v.get("lastOpened").is_some() { ms(&v["lastOpened"]) } else { ms(&v["lastModified"]) },
        size_bytes: 0,
        pinned: v["pinned"].as_bool().unwrap_or(false),
        tags: Vec::new(),
        page_tags: Vec::new(),
        page_ids: Vec::new(), index_thumbnails: true, cover_page_number: -1, locked_by_password: false,
    })
}

/// The `tags` array of a `.content`: `{"name": .., "timestamp": ..}` objects (Tag toJson
/// FUN_14087b9c0 writes the timestamp as a JSON number).
pub fn content_tags(c: &Value) -> Vec<(String, i64)> {
    c["tags"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| Some((t["name"].as_str()?.to_owned(), t["timestamp"].as_f64().unwrap_or(0.0) as i64)))
                .collect()
        })
        .unwrap_or_default()
}

/// The `pageTags` array of a `.content`.
pub fn content_page_tags(c: &Value) -> Vec<(String, String, i64)> {
    c["pageTags"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    Some((t["pageId"].as_str()?.to_owned(), t["name"].as_str()?.to_owned(), t["timestamp"].as_f64().unwrap_or(0.0) as i64))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The visible pages in order, as FUN_140663160 and its siblings pick them: the PageMap
/// (Document +0x128, from `cPages`) when its id map holds any page, deleted ones included
/// (+0x1f0 != 0, page-edits.md 1), its live pages by `idx`; else the v1 list (+0x398, from
/// `pages`).
/// The thumbnail index fallback's condition, !FUN_14065fde0: that function is true when the
/// format 1 page set (Document +0x398, filled from `pages` only, each value's toString) is
/// not empty (FUN_14087a900) and holds no "" (FUN_14087a850). So the fallback is open to a
/// document without a `pages` list, such as one with only `cPages`.
pub fn index_thumbnails(c: &Value) -> bool {
    let pages = c["pages"].as_array().map(|a| a.iter().map(|p| p.as_str().unwrap_or("")).collect::<Vec<_>>()).unwrap_or_default();
    pages.is_empty() || pages.contains(&"")
}

pub fn page_ids(c: &Value) -> Vec<String> {
    if let Some(a) = c["cPages"]["pages"].as_array().filter(|a| !a.is_empty()) {
        let mut v: Vec<(String, String)> = a
            .iter()
            // `deleted` reads as toInt(0) != 0 (FUN_140867bc0): JSON `true` is not deleted.
            .filter(|p| crate::content::json_int(&p["deleted"]["value"]) == 0)
            .filter_map(|p| Some((p["idx"]["value"].as_str().unwrap_or_default().to_owned(), p["id"].as_str()?.to_owned())))
            .collect();
        v.sort();
        return v.into_iter().map(|(_, id)| id).collect();
    }
    c["pages"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// One tagged page, a PageTagsReport (FUN_140640c60, JSON by FUN_140697ae0):
/// {page, tags, timestamp, documentId, title, isPage: true}.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedPage {
    pub doc: String,
    pub title: String,
    /// 0-based index of the page id in the document's pages, -1 when it is not there
    /// (FUN_140663450).
    pub page: i64,
    /// The page's tag names in name order (std::less<tag::Name>).
    pub tags: Vec<String>,
    /// The page's newest tag timestamp (findNewestTimeStamp FUN_1406495a0).
    pub timestamp: i64,
}

/// Library.taggedPages() (FUN_1404ad3c0): every non-empty page-tag group of every document not
/// in the trash, a page id missing from the page list included (page -1). The order is hash
/// order in the app; TagsView sorts by timestamp (docs/traces/library.md 8).
pub fn tagged_pages(all: &[Entry]) -> Vec<TaggedPage> {
    let mut out = Vec::new();
    for e in all.iter().filter(|e| e.kind == Kind::Document && !trashed(all, e)) {
        let mut groups: BTreeMap<&str, BTreeMap<&str, i64>> = BTreeMap::new();
        for (pid, name, ts) in &e.page_tags {
            let ts0 = groups.entry(pid).or_default().entry(name).or_insert(*ts);
            *ts0 = (*ts0).max(*ts);
        }
        for (pid, tags) in groups {
            let page = e.page_ids.iter().position(|p| p == pid).map_or(-1, |i| i as i64);
            let timestamp = tags.values().copied().max().unwrap_or(0);
            out.push(TaggedPage { doc: e.id.clone(), title: e.name.clone(), page, tags: tags.keys().map(|n| n.to_string()).collect(), timestamp });
        }
    }
    out
}

/// isTrashed: reparent copies the parent's trashed flag to each child, so anything under the
/// trash at any depth is trashed (FUN_140682f20, docs/traces/library.md 6).
pub fn trashed(all: &[Entry], e: &Entry) -> bool {
    let mut parent = e.parent.as_str();
    for _ in 0..10_000 {
        if parent == TRASH_ID {
            return true;
        }
        match all.iter().find(|x| x.id == parent) {
            Some(p) => parent = p.parent.as_str(),
            None => return false,
        }
    }
    false
}

/// Library.tagLabels() = tagLabels(true) (DotFiles FUN_1404d69e0): for every entry not trashed
/// and not Invalid (Unknown here), its entry tags, and a document's page tags; one per name (case-sensitive),
/// keeping the newest timestamp; sorted by (timestamp, name) descending.
pub fn tag_labels(all: &[Entry]) -> Vec<String> {
    let mut newest: BTreeMap<&str, i64> = BTreeMap::new();
    for e in all.iter().filter(|e| e.kind != Kind::Unknown && !trashed(all, e)) {
        let page_tags = e.page_tags.iter().filter(|_| e.kind == Kind::Document).map(|(_, n, ts)| (n, *ts));
        for (n, ts) in e.tags.iter().map(|(n, ts)| (n, *ts)).chain(page_tags) {
            let t = newest.entry(n).or_insert(ts);
            *t = (*t).max(ts);
        }
    }
    let mut v: Vec<(i64, &str)> = newest.into_iter().map(|(n, ts)| (ts, n)).collect();
    v.sort_by(|a, b| b.cmp(a));
    v.into_iter().map(|(_, n)| n.to_owned()).collect()
}

/// QmlDocumentWrapper.tagLabels(false, []) (moc method 36, FUN_140669330 -> the page-tag store
/// at Document +0x478, FUN_1406a6f70 -> FUN_1406a73a0): with includeDocumentTags false only
/// the document's page tags go into the same name map as Library.tagLabels (FUN_1406a4090,
/// newest timestamp per name), removeIrrelevantTags (FUN_1406a7e00) does nothing for an empty
/// selection, and FUN_1406a8200 sorts through FUN_1406a3e40 / FUN_1406a2410, the comparator
/// `tag_labels` follows: (timestamp, name) descending. A tag on a page id no longer in the
/// page list still counts, as the store keeps it. What PageOverview.open and TagFilter's
/// onPageTagsChanged load into the overview's tag filter (main.md 11.1).
pub fn document_page_tag_labels(e: &Entry) -> Vec<String> {
    let mut newest: BTreeMap<&str, i64> = BTreeMap::new();
    for (_, n, ts) in &e.page_tags {
        let t = newest.entry(n).or_insert(*ts);
        *t = (*t).max(*ts);
    }
    let mut v: Vec<(i64, &str)> = newest.into_iter().map(|(n, ts)| (ts, n)).collect();
    v.sort_by(|a, b| b.cmp(a));
    v.into_iter().map(|(_, n)| n.to_owned()).collect()
}

/// QmlDocumentWrapper.tagsForPage(page) (moc method 39, FUN_140669410 -> FUN_1406a82e0): the
/// page number becomes the page id (the store's +0x38 function), FUN_1406a4510 looks that id's
/// tag map up and FUN_1406a7c80 takes its names in map order, name ascending
/// (std::less<tag::Name>, as taggedPages reads the same maps; inferred from that). Empty for a
/// page with no tags or an index past the end.
pub fn tags_for_page(e: &Entry, page: usize) -> Vec<String> {
    let Some(pid) = e.page_ids.get(page) else { return Vec::new() };
    let names: std::collections::BTreeSet<&str> = e.page_tags.iter().filter(|t| &t.0 == pid).map(|t| t.1.as_str()).collect();
    names.into_iter().map(str::to_owned).collect()
}

/// A LibraryNavigator with the Tags bit, ignoreParent from the root and filterTags (library.md
/// 2.8): entries passing `f` that carry every tag in `tags`, newest lastModified first (the
/// timestamp TagsView sorts by; entryIdsWithExtraInfo FUN_140bbc670 reports lastModified).
pub fn tagged<'a>(all: &'a [Entry], f: u32, tags: &[String]) -> Vec<&'a Entry> {
    let mut v = Vec::new();
    descendants(all, "", &mut v);
    v.retain(|e| admits(e, f) && tags.iter().all(|t| e.tags.iter().any(|(n, _)| n == t)));
    v.sort_by_key(|e| std::cmp::Reverse(e.last_modified));
    v
}

/// Document::setContentMetadata (document.cpp, FUN_1406669f0): an empty fileType is filled
/// from the files present, `<id>.pdf` then `<id>.epub` (suffixes at 0x140666b09 and 0x140666b80),
/// else notebook, so an EPUB with `<id>.pdf` beside it and no fileType reads as a PDF; then
/// FUN_14065ef70 matches "notebook", "pdf",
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

/// setContentMetadata's page count (FUN_1406669f0, Document +0x24c): a pageCount key below 1
/// logs "Invalid pageCount entry" and gives max(1, pages); with no key, the pages. The pages
/// counted are the v1 list (+0x398) filled from the `pages` key only; `cPages` never counts,
/// so a format 2 `.content` without `pageCount` gives 0.
pub fn page_count(c: &Value) -> i64 {
    let pages = c["pages"].as_array().map_or(0, |a| a.len() as i64);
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

/// What LoadWorker::loadLibrary's LibraryCache (buildCache FUN_14069b7e0) knows of each id:
/// whether any file keys to it, and whether a `.remote` or a `.failure` does.
#[derive(Default)]
struct CacheEntry {
    conflict: bool,
    fail: bool,
}

/// buildCache FUN_14069b7e0 (docs/traces/library.md, Cache and enumeration): every regular file under the
/// library, recursively, as a path relative to it, leaving out any path whose first character
/// is '.'; the first suffix of `.rm`, `.remote`, `.failure`, `.staleresources`, `.deleted` it
/// ends with (case-sensitive) names the id it belongs to.
fn build_cache(dir: &Path) -> std::collections::HashMap<String, CacheEntry> {
    fn walk(root: &Path, p: &Path, out: &mut Vec<String>) {
        for f in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let path = f.path();
            let Some(rel) = path.strip_prefix(root).ok().and_then(|r| r.to_str()).map(str::to_owned) else { continue };
            if rel.starts_with('.') {
                continue;
            }
            match f.file_type() {
                Ok(t) if t.is_dir() => walk(root, &path, out),
                Ok(t) if t.is_file() => out.push(rel),
                _ => {}
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    let mut cache: std::collections::HashMap<String, CacheEntry> = std::collections::HashMap::new();
    let file_name = |rel: &str| rel.rsplit('/').next().unwrap_or_default().to_owned();
    // QFileInfo(path).dir().dirName(): the parent folder's name, "." at the top.
    let dir_name = |rel: &str| rel.rsplit_once('/').map_or(".".to_owned(), |(p, _)| p.rsplit('/').next().unwrap_or_default().to_owned());
    let base_name = |rel: &str| file_name(rel).split('.').next().unwrap_or_default().to_owned();
    for rel in files {
        if rel.ends_with(".rm") {
            cache.entry(dir_name(&rel)).or_default();
        } else if rel.ends_with(".remote") {
            // FUN_14069bf70: a page file (`<doc>/<page>.rm.remote`, `<doc>/<page>-metadata.json.remote`)
            // keys to its folder, anything else with two dots to its base name; fewer than two
            // dots gives the empty key, which is still inserted.
            let name = file_name(&rel);
            let key = if name.matches('.').count() < 2 {
                String::new()
            } else {
                let inner = name[..name.len() - ".remote".len()].rsplit_once('.').map_or("", |(_, e)| e);
                if inner == "rm" || (inner == "json" && name.contains("-metadata.json")) { dir_name(&rel) } else { base_name(&rel) }
            };
            cache.entry(key).or_default().conflict = true;
        } else if rel.ends_with(".failure") {
            cache.entry(base_name(&rel)).or_default().fail = true;
        } else if rel.ends_with(".staleresources") {
            // FUN_14069caa0: the name before the last dot must be a UUID; key the folder.
            let name = file_name(&rel);
            let stem = name.rsplit_once('.').map_or("", |(s, _)| s);
            if crate::content::parse_uuid(stem).is_some() {
                let k = dir_name(&rel);
                if !k.is_empty() {
                    cache.entry(k).or_default();
                }
            }
        } else if rel.ends_with(".deleted") {
            // FUN_14069c1f0: `<doc uuid>/<page uuid>/...`, the last '/' at index 73.
            if rel.rfind('/') == Some(73) && rel.is_char_boundary(36) && rel.is_char_boundary(73) && crate::content::parse_uuid(&rel[..36]).is_some() && crate::content::parse_uuid(&rel[37..73]).is_some() {
                cache.entry(rel[..36].to_owned()).or_default();
            }
        }
    }
    cache
}

/// Whether QJsonDocument::fromJson would give a document: an object or an array at the top
/// (Qt's parser takes nothing else), after an optional UTF-8 byte order mark (Parser::eatBOM).
/// APPROX: serde_json stands in for Qt's parser; they differ at nesting past 128 levels
/// (serde's limit; Qt's is 1024).
fn qt_json_parses(b: &[u8]) -> bool {
    let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    matches!(serde_json::from_slice::<Value>(b), Ok(Value::Object(_) | Value::Array(_)))
}

/// The `.content` the app writes for a Document whose `.content` never loaded
/// (loadOrCreateContentMetadata FUN_140661bc0 -> storeContentMetadataFile FUN_140668cc0 ->
/// FUN_14065b300 = the stored extra JSON +0x470, `tags` (FUN_1406cef10), then
/// fillContentFromDocument FUN_1406ce210), from the Document constructor's state
/// (FUN_14064f3c0, docs/traces/library.md 2): fileType +0x238 = 0 is written as "notebook"
/// ("File type is undefined, falling back to Notebook"), but redirectionPageMap is written
/// because the writer tests +0x238 != 1; `pages` is left out while the page list is empty;
/// originalPageCount +0x408 = -1, pageCount +0x24c = 0, coverPageNumber +0x250 = -1,
/// orientation +0x2a8 = 2 (portrait), zoomMode +0x2ac = 0 (bestFit), textAlignment +0x278 =
/// 8 (justify), textScale 1, lineHeight 100, fontName "", sizeInBytes +0x240 = 0 as a string,
/// customZoom* from QRectF(-702, 0, 1404, 1872), documentMetadata and extraMetadata empty;
/// margins, lockedByPassword, keyboardMetadata and viewBackgroundFilter are not written.
/// QJsonDocument::toJson(Indented) (content::qt_json).
pub fn fresh_content() -> Vec<u8> {
    let v = serde_json::json!({
        "coverPageNumber": -1,
        "customZoomCenterX": 0,
        "customZoomCenterY": 936,
        "customZoomOrientation": "portrait",
        "customZoomPageHeight": 1872,
        "customZoomPageWidth": 1404,
        "customZoomScale": 1,
        "documentMetadata": {},
        "extraMetadata": {},
        "fileType": "notebook",
        "fontName": "",
        "formatVersion": 1,
        "lineHeight": 100,
        "orientation": "portrait",
        "originalPageCount": -1,
        "pageCount": 0,
        "pageTags": [],
        "redirectionPageMap": [],
        "sizeInBytes": "0",
        "tags": [],
        "textAlignment": "justify",
        "textScale": 1,
        "zoomMode": "bestFit",
    });
    crate::content::qt_json(&v)
}

/// The writes loadLibrary's per-entry load makes (loadEntryWithCache FUN_1404b6d50 ->
/// Entry::load, internalLoad FUN_140682b30 with mode 1), run once at startup before `load`,
/// for every entry whose `.metadata` loads with a known type (docs/traces/library.md,
/// Cache and enumeration, and 2a):
/// - a Document whose `.content` is missing, empty or not JSON gets `fresh_content()`
///   (loadContentMetadataFile FUN_1406618b0: "Required content file missing for {}", "Empty
///   content file for {}", "Could not parse info: "; then "failed to load content metadata -
///   create it"). A `.content` that parses always loads (setContentMetadata returns true), so
///   it is never rewritten. Since `.content` syncs, the new file goes up on the next sync;
///   a PDF or EPUB whose `.content` was lost becomes a notebook with no pages, as in the app.
/// - loadAuxiliaryData FUN_1406611a0: the legacy notebook conversion (convert_notebook), then,
///   when no `<id>.lines` was there before it, moveIndexedLinesToUuid (move_indexed_lines),
///   which renames index-named pages and stores `.content`; then recoverUnmappedPages
///   (pageedit::recover_unmapped_pages) with `author` as the document author.
/// - setDownloadErrorOnConflict FUN_140683d90: when the entry has no failure and has a
///   conflict copy, `<id>.failure` is written, if missing, with tr("Entry has unresolved
///   conflict") in Latin-1. Both tests read the cache when it knows the id, else the disk:
///   `<id>.failure`, and `*.remote` files in `<id>/` (QDir filter, case ignored) or
///   `<id><ext>.remote` for the nine entry suffixes (erroneousFileFinder FUN_14083fae0).
/// - removeDirtyToken FUN_140683990: `<id>.dirty` is removed ("Removing dirty token during
///   load: {}").
pub fn load_entry_writes(dir: &Path, author: [u8; 16]) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let cache = build_cache(dir);
    let mut seen = std::collections::HashSet::new();
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| f.file_name().to_str().map(str::to_owned))
        .filter(|n| n.ends_with(".metadata"))
        .collect();
    names.sort();
    for name in names {
        let id = name.split('.').next().unwrap_or_default().to_owned();
        if !seen.insert(id.clone()) {
            continue;
        }
        let bytes = std::fs::read(dir.join(format!("{id}.metadata"))).ok().filter(|b| !b.is_empty() && b.len() <= 10 << 20);
        let Some(kind) = bytes.and_then(|b| parse_metadata(&id, &b)).map(|e| e.kind).filter(|k| *k != Kind::Unknown) else { continue };
        if kind == Kind::Document {
            let cp = dir.join(format!("{id}.content"));
            let bad = match std::fs::read(&cp) {
                Err(_) => {
                    log::info!("Required content file missing for {id}");
                    true
                }
                Ok(b) if b.is_empty() => {
                    log::info!("Empty content file for {id}");
                    true
                }
                Ok(b) => {
                    let ok = qt_json_parses(&b);
                    if !ok {
                        log::warn!("Could not parse info: {}", cp.display());
                    }
                    !ok
                }
            };
            if bad {
                log::warn!("failed to load content metadata - create it");
                if let Err(e) = crate::sync::write_atomic(&cp, &fresh_content()) {
                    log::error!("failed to create content metadata: {e:#}");
                }
            }
            // loadAuxiliaryData (Document.c:471-541), in its order: a format version above 2
            // (setLoadError(2)) ends the load and an archived document (setLoadError(4)) skips
            // the rest, both set by load_error_checks at every entry load; otherwise the legacy
            // notebook step (formats.md row 10): a `<id>.lines` becomes `<id>/<n>.rm` pages, or
            // `convertLegacyFailed` is set; a failure now or before is setLoadError(1)
            // (FUN_140667ed0). Whether `<id>.lines` was there is read first; when it was not,
            // moveIndexedLinesToUuid gives index-named pages IDs, so a conversion's pages get
            // theirs at the next load.
            let content = std::fs::read(&cp).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).unwrap_or_default();
            let newer = crate::docload::format_version_error(&content).is_some();
            if newer {
                log::warn!("{id}: format version {} is newer than {}", crate::docload::format_version(&content), crate::docload::SUPPORTED_FORMAT_VERSION);
            }
            let legacy_steps = !newer && !crate::thumbs::archived(dir, &id);
            let had_lines = dir.join(format!("{id}.lines")).exists();
            if legacy_steps && crate::lines_legacy::convert_notebook(dir, &id) == crate::lines_legacy::NotebookConversion::Failed {
                crate::docload::set_load_error(dir, &id, Some(crate::docload::LoadErrorType::LegacyLinesConversionFailed));
            }
            if legacy_steps && !had_lines && let Err(e) = crate::lines_legacy::move_indexed_lines(dir, &id) {
                log::warn!("{id}: {e:#}");
            }
            if legacy_steps && let Err(e) = crate::pageedit::recover_unmapped_pages(&crate::pageedit::Library { dir, author }, &id) {
                log::warn!("{id}: {e:#}");
            }
        }
        let failure = dir.join(format!("{id}.failure"));
        let (failed, conflict) = match cache.get(&id) {
            Some(c) => (c.fail, c.conflict),
            None => {
                const FILES: [&str; 9] = [".content", ".pagedata", ".metadata", ".pdf", ".epub", ".epubindex", ".crdt", ".local", ".template"];
                let in_folder = std::fs::read_dir(dir.join(&id)).into_iter().flatten().flatten().any(|f| {
                    f.file_type().is_ok_and(|t| t.is_file()) && f.file_name().to_str().is_some_and(|n| n.len() >= 7 && n.is_char_boundary(n.len() - 7) && n[n.len() - 7..].eq_ignore_ascii_case(".remote"))
                });
                (failure.exists(), in_folder || FILES.iter().any(|x| dir.join(format!("{id}{x}.remote")).exists()))
            }
        };
        if !failed && conflict {
            log::warn!("setting download error: {id}");
            if !failure.exists() {
                log::info!("writing missing failure file");
                if let Err(e) = std::fs::write(&failure, b"Entry has unresolved conflict") {
                    log::warn!("Failed to write failure file: {}: {e}", failure.display());
                }
            }
        }
        let dirty = dir.join(format!("{id}.dirty"));
        if dirty.exists() {
            log::warn!("Removing dirty token during load: {id}");
            if std::fs::remove_file(&dirty).is_err() {
                log::warn!("Failed to remove dirty token: {}", dirty.display());
            }
        }
    }
}

/// Every entry in the library folder; unreadable or malformed metadata is skipped with a log
/// line.
pub fn load(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // enumerateUnderLock (FUN_1404b5bf0): every `*.metadata` regular file in the root (hidden
    // on Windows means the hidden attribute, so dot-names are listed); the id is the name up to the first dot, with no UUID check, and the entry
    // reads `<id>.metadata` (loadEntryWithCache FUN_1404b6d50).
    for f in rd.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".metadata") || !f.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let id = name.split('.').next().unwrap_or_default().to_string();
        if !seen.insert(id.clone()) {
            continue;
        }
        let id = id.as_str();
        let path = dir.join(format!("{id}.metadata"));
        // Over 10 MiB, empty, missing or bad JSON: "could not load json from file".
        let bytes = std::fs::read(&path).ok().filter(|b| !b.is_empty() && b.len() <= 10 << 20);
        let Some(bytes) = bytes else {
            log::warn!("could not load json from file: {}", path.display());
            continue;
        };
        match parse_metadata(id, &bytes) {
            Some(e) if e.kind == Kind::Unknown => {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                log::warn!("Could not load entry {id} with type {}", v["type"].as_str().unwrap_or_default());
            }
            Some(mut e) => {
                let c = std::fs::read(dir.join(format!("{id}.content"))).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                let c = c.unwrap_or_default();
                if e.kind == Kind::Document {
                    e.file_type = file_type(dir, id, c["fileType"].as_str().unwrap_or_default());
                }
                e.page_count = page_count(&c);
                e.size_bytes = if c.get("sizeInBytes").is_some() { ms(&c["sizeInBytes"]) } else if e.kind == Kind::Document { disk_size(dir, id) } else { 0 };
                e.tags = content_tags(&c);
                e.page_tags = content_page_tags(&c);
                e.page_ids = page_ids(&c);
                e.index_thumbnails = index_thumbnails(&c);
                e.cover_page_number = c.get("coverPageNumber").map_or(-1, qt_to_int_or_minus1);
                e.current_page = current_page(&c, e.last_opened_page);
                e.locked_by_password = c.get("lockedByPassword").is_some();
                if e.kind == Kind::Document {
                    load_error_checks(dir, id, &c);
                }
                out.push(e)
            }
            None => log::warn!("cannot read {name}"),
        }
    }
    out
}

/// loadAuxiliaryData's first two tests (Document.c:471-480 and FUN_140669d10) on every load of
/// an entry, so a document a sync brings in or updates gets them too (the app's loadEntry and
/// updateFromDisk run loadAuxiliaryData, inferred for both): a format version above 2 is
/// UnsupportedFormatVersion; otherwise setArchived(`<id>.cloudarchive` exists, FUN_140666910)
/// sets CloudArchive when it turns on and clears it when it turns off. An UnsupportedFormatVersion
/// whose `.content` is now readable is cleared (inferred: the app's next load would not set it
/// and nothing else clears it but loadingSucceeded). Other errors are left alone.
fn load_error_checks(dir: &Path, id: &str, content: &Value) {
    use crate::docload::{LoadErrorType as T, format_version_error, load_error, set_load_error};
    let cur = load_error(dir, id);
    if let Some(t) = format_version_error(content) {
        set_load_error(dir, id, Some(t));
        return;
    }
    let cur = if cur == Some(T::UnsupportedFormatVersion) {
        set_load_error(dir, id, None);
        None
    } else {
        cur
    };
    let archived = crate::thumbs::archived(dir, id);
    if archived && cur.is_none() {
        set_load_error(dir, id, Some(T::CloudArchive));
    } else if !archived && cur == Some(T::CloudArchive) {
        set_load_error(dir, id, None);
    }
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

/// The filter (FUN_140bbccc0) for one entry. The Tags bit admits tagged entries; filterTags
/// (the tags view) is not built.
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
    ty && (f & PINNED == 0 || e.pinned) && (f & TAGS == 0 || !e.tags.is_empty())
}

/// QCollator numeric compare of lower-cased names, approximated: digit runs compare by value.
/// The shipped Qt6Core uses CompareStringW with SORT_DIGITSASNUMBERS (docs/traces/qt-runtime.md
/// row 6). Known gaps against Windows: other characters compare by code point (punctuation,
/// space and accents land in the wrong place), the hyphen and apostrophe are not skipped, and
/// "01" and "1" compare equal where Windows puts "01" first. Partial: an exact match needs the
/// Windows sort weight tables, which were read only in Wine's reimplementation.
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

/// LibraryView.SortOrder (library.md 2.3); Settings HomeSortOrder holds its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    LastModifiedDate = 0,
    Size = 1,
    Alphabetically = 2,
    RecentlyOpenedDate = 3,
    FileSize = 4,
    DateCreated = 5,
}

impl SortOrder {
    /// The dropdown's rows in SortOrderButton.qml's order (library.md 6).
    pub const MENU: [SortOrder; 6] = [
        SortOrder::LastModifiedDate,
        SortOrder::RecentlyOpenedDate,
        SortOrder::DateCreated,
        SortOrder::Alphabetically,
        SortOrder::FileSize,
        SortOrder::Size,
    ];

    pub fn from_i64(n: i64) -> SortOrder {
        Self::MENU.into_iter().find(|o| *o as i64 == n).unwrap_or_default()
    }

    /// The row's label; LastModifiedDate reads "Date removed" in the Trash.
    pub fn label(self, in_trash: bool) -> &'static str {
        match self {
            SortOrder::LastModifiedDate if in_trash => "Date removed",
            SortOrder::LastModifiedDate => "Last modified",
            SortOrder::RecentlyOpenedDate => "Last opened",
            SortOrder::DateCreated => "Date created",
            SortOrder::Alphabetically => "Alphabetical (A-Z)",
            SortOrder::FileSize => "File size",
            SortOrder::Size => "Page count",
        }
    }
}

/// Sort (FUN_140bbe050): collections first, and any pair that is not two documents by name;
/// documents by the order's key (library.md 2.8 table). Stable, as library.md 2.8 asks of
/// rmclient.
fn sort(v: &mut [&Entry], order: SortOrder) {
    v.sort_by(|a, b| {
        let (ac, bc) = (a.kind == Kind::Collection, b.kind == Kind::Collection);
        bc.cmp(&ac).then_with(|| {
            if a.kind != Kind::Document || b.kind != Kind::Document {
                return name_cmp(&a.name, &b.name);
            }
            match order {
                SortOrder::LastModifiedDate => b.last_modified.cmp(&a.last_modified),
                SortOrder::Size => b.page_count.cmp(&a.page_count),
                SortOrder::Alphabetically => name_cmp(&a.name, &b.name),
                SortOrder::RecentlyOpenedDate => b.last_opened.cmp(&a.last_opened),
                SortOrder::FileSize => b.size_bytes.cmp(&a.size_bytes),
                SortOrder::DateCreated => b.created.cmp(&a.created).then(b.last_modified.cmp(&a.last_modified)),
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
/// directory: DotFiles builds it as a standalone collection, not a child of root
/// (docs/traces/library.md 6).
pub fn view<'a>(all: &'a [Entry], dir: &str, f: u32, ignore_parent: bool, order: SortOrder) -> Vec<&'a Entry> {
    let mut v = Vec::new();
    if ignore_parent {
        descendants(all, dir, &mut v);
    } else {
        v.extend(all.iter().filter(|e| e.parent == dir));
    }
    v.retain(|e| admits(e, f));
    sort(&mut v, order);
    v
}

/// LibrarySearch (FUN_140bbe7b0; library.md 2.10) with a term: every descendant of `root`
/// that passes the filter and whose visibleName contains the term, case-insensitive
/// (indexOf with Qt::CaseInsensitive; Rust's lowercase stands in for Qt's case folding).
pub fn search<'a>(all: &'a [Entry], root: &str, f: u32, term: &str, order: SortOrder) -> Vec<&'a Entry> {
    let mut v = Vec::new();
    descendants(all, root, &mut v);
    let t = term.to_lowercase();
    v.retain(|e| admits(e, f) && e.name.to_lowercase().contains(&t));
    sort(&mut v, order);
    v
}

/// Whether a directory id still exists ("" root and trash always do).
pub fn dir_exists(all: &[Entry], dir: &str) -> bool {
    dir.is_empty() || dir == TRASH_ID || all.iter().any(|e| e.id == dir && e.kind == Kind::Collection)
}

/// Document subtext (FUN_140668ef0 / progressText FUN_140664b50), without the password and
/// transfer cases; folder text from ContentEntriesBase.qml:58.
pub fn subtext(all: &[Entry], e: &Entry) -> String {
    // FUN_140668ef0: "Password protected %1" with the file type upper-cased comes first.
    if e.kind == Kind::Document && e.locked_by_password {
        let t = match e.file_type {
            FileType::Pdf => "PDF",
            FileType::Ebook => "EPUB",
            FileType::Notebook => "NOTEBOOK",
            _ => "UNDEFINED",
        };
        return format!("Password protected {t}");
    }
    match e.kind {
        Kind::Collection => match all.iter().filter(|c| c.parent == e.id).count() {
            1 => "1 item".into(),
            n => format!("{n} items"),
        },
        // progressText (FUN_140664b50): an EPUB's float32 round(page / (pageCount - 1) * 100)
        // (0x140664b9c-0x140664bf0), "0% read" below 2 pages.
        _ if e.file_type == FileType::Ebook => {
            if e.page_count < 2 {
                "0% read".into()
            } else {
                format!("{}% read", (e.current_page as f32 / (e.page_count - 1) as f32 * 100.0).round())
            }
        }
        _ => format!("Page {} of {}", e.current_page + 1, e.page_count),
    }
}

/// uniqueVisibleName (FUN_1404ad780): `name` if no entry in the library has it, else
/// "name 2", "name 3", ... (library-wide, not per folder; library.md 2.11).
pub fn unique_visible_name(all: &[Entry], name: &str) -> String {
    let used = |n: &str| all.iter().any(|e| e.name == n);
    if !used(name) {
        return name.into();
    }
    (2..).map(|i| format!("{name} {i}")).find(|n| !used(n)).unwrap()
}

/// Library edits, as LibraryController does them (librarycontroller.cpp; sync.md has the sync
/// side). Each one rewrites `<id>.metadata` in place, keeping keys it does not set; the next sync
/// uploads the change.
pub mod edit {
    use std::path::Path;

    use anyhow::{Context, Result, bail, ensure};
    use serde_json::{Map, Value, json};

    use super::TRASH_ID;

    fn now_ms() -> String {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()).to_string()
    }

    /// The app writes .metadata and .content with QJsonDocument::Indented: keys sorted,
    /// four-space indent, and an empty array or object opened and closed on two lines
    /// (content::qt_json; serde's pretty printer wrote `[]` and `{}`).
    pub(crate) fn write_json(path: &Path, v: &Map<String, Value>) -> Result<()> {
        crate::sync::write_atomic(path, &crate::content::qt_json(&Value::Object(v.clone())))
    }

    /// Document's markCreated override FUN_140662320: LocalMetadata (`<id>.local`, localmetadata.cpp)
    /// gets contentFormatVersion = the Document's format version (+0x254, FUN_1406d0e40) and is
    /// stored (FUN_1406d0e60): the old object read back, the key set, QJsonDocument Indented.
    /// Folders take the base markCreated and get no `.local` (document-open.md 7).
    fn store_local(dir: &Path, id: &str, format_version: i64) -> Result<()> {
        let p = dir.join(format!("{id}.local"));
        let mut m = match std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        m.insert("contentFormatVersion".into(), Value::from(format_version));
        write_json(&p, &m)
    }

    fn read_meta(dir: &Path, id: &str) -> Result<Map<String, Value>> {
        let p = dir.join(format!("{id}.metadata"));
        let b = std::fs::read(&p).with_context(|| format!("Invalid entry {id}"))?;
        match serde_json::from_slice(&b)? {
            Value::Object(m) => Ok(m),
            _ => bail!("Invalid entry {id}"),
        }
    }

    /// Sets one field; when the value changed, lastModified becomes now (setVisibleName
    /// FUN_1406843c0, setPinned FUN_1406842c0). Returns whether it changed.
    fn set_field(dir: &Path, id: &str, key: &str, v: Value) -> Result<bool> {
        let mut m = read_meta(dir, id)?;
        if m.get(key) == Some(&v) {
            return Ok(false);
        }
        m.insert(key.into(), v);
        m.insert("lastModified".into(), Value::String(now_ms()));
        write_json(&dir.join(format!("{id}.metadata")), &m)?;
        Ok(true)
    }

    pub fn rename(dir: &Path, id: &str, name: &str) -> Result<bool> {
        set_field(dir, id, "visibleName", Value::String(name.into()))
    }

    pub fn set_pinned(dir: &Path, id: &str, pinned: bool) -> Result<bool> {
        set_field(dir, id, "pinned", Value::Bool(pinned))
    }

    /// togglePinned: every entry pinned unless all already are (library.md).
    pub fn toggle_pinned(dir: &Path, all: &[super::Entry], ids: &[String]) -> Result<()> {
        let pin = !ids.iter().all(|id| all.iter().any(|e| &e.id == id && e.pinned));
        for id in ids {
            set_pinned(dir, id, pin)?;
        }
        Ok(())
    }

    fn parent_of(dir: &Path, id: &str) -> Option<String> {
        read_meta(dir, id).ok()?.get("parent")?.as_str().map(str::to_owned)
    }

    /// moveEntry_helper (FUN_1404e0c10): parent becomes the target and lastModified now. The
    /// target must be the top level, the trash or a folder, and not the entry or one of its
    /// folders' descendants ("Invalid move, target is an ancestor of source.").
    pub fn move_entry(dir: &Path, id: &str, target: &str) -> Result<()> {
        if !(target.is_empty() || target == TRASH_ID) {
            let t = read_meta(dir, target).with_context(|| format!("Invalid target {target}"))?;
            ensure!(t.get("type").and_then(Value::as_str) == Some("CollectionType"), "Invalid target {target}");
            let mut cur = Some(target.to_owned());
            let mut hops = 0;
            while let Some(c) = cur.filter(|c| !c.is_empty() && c != TRASH_ID) {
                ensure!(c != id, "Invalid move, target is an ancestor of source.");
                hops += 1;
                ensure!(hops < 10_000, "parent loop at {c}");
                cur = parent_of(dir, &c);
            }
        }
        log::info!("Moving {id} to {target}");
        let mut m = read_meta(dir, id)?;
        // setParent (FUN_140684270) bumps lastModified only when the parent really changes;
        // moveEntryToTrash's flag 1 bumps it always (docs/traces/library.md 1).
        let changed = m.get("parent").and_then(Value::as_str).unwrap_or_default() != target;
        m.insert("parent".into(), Value::String(target.into()));
        if changed || target == TRASH_ID {
            m.insert("lastModified".into(), Value::String(now_ms()));
        }
        write_json(&dir.join(format!("{id}.metadata")), &m)
    }

    /// Entry by entry, as the batch helper (FUN_1404dfa80) does: a failure is logged and the
    /// rest still move. Fails only if none moved.
    pub fn move_entries(dir: &Path, ids: &[String], target: &str) -> Result<()> {
        let mut moved = 0;
        for id in ids {
            match move_entry(dir, id, target) {
                Ok(()) => moved += 1,
                Err(e) if target == TRASH_ID => log::warn!("Failed to move to trash: {e:#}"),
                Err(e) if target.is_empty() => log::warn!("Failed to restore from trash: {e:#}"),
                Err(e) => log::warn!("Failed to move {id}: {e:#}"),
            }
        }
        ensure!(moved > 0 || ids.is_empty(), "nothing moved");
        Ok(())
    }

    /// validUniqueFilePath (FUN_1403c4310): `<folder>/<name>.<ext>` with each of `.\\/:*?"<>|` in
    /// the name replaced by `_`, or the first free `<name> (n).<ext>` from n = 1; an existing
    /// file is never replaced. Each candidate cuts the sanitised name against its own suffix
    /// (`.ext`, then ` (n).ext`): when name plus suffix reaches 255 UTF-16 units the name becomes
    /// its first 255 - len(suffix) units (FUN_1403bb390 for the first, called at 0x1403c46de,
    /// and the same code inlined in the loop at 0x1403c4894..0x1403c4a52, both on the uncut
    /// name at 0x50(%rbp)).
    pub fn unique_file_path(folder: &Path, name: &str, ext: &str) -> std::path::PathBuf {
        let clean: String = name.chars().map(|c| if ".\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
        let ext = ext.trim_start_matches('.');
        let dot = if ext.is_empty() { String::new() } else { format!(".{ext}") };
        let n16 = clean.encode_utf16().count();
        let fit = |suffix: &str| -> String {
            let s16 = suffix.encode_utf16().count();
            if n16 + s16 < 255 { format!("{clean}{suffix}") } else { qstring_left(&clean, 255usize.saturating_sub(s16)) + suffix }
        };
        let first = folder.join(fit(&dot));
        if !first.exists() {
            return first;
        }
        (1..).map(|n| folder.join(fit(&format!(" ({n}){dot}")))).find(|p| !p.exists()).unwrap()
    }

    /// QString::left: the first `n` UTF-16 units. A cut inside a surrogate pair drops the pair,
    /// since a Rust string cannot hold half of it (the app would keep a lone high surrogate).
    pub fn qstring_left(s: &str, n: usize) -> String {
        let mut used = 0;
        s.chars()
            .take_while(|c| {
                used += c.len_utf16();
                used <= n
            })
            .collect()
    }

    /// moveEntryToTrash (FUN_1404e0b80): a move to the trash ("moving {:?} to trash").
    pub fn trash(dir: &Path, ids: &[String]) -> Result<()> {
        move_entries(dir, ids, TRASH_ID)
    }

    /// restoreEntriesFromTrash (FUN_1404e18a0): a move to the top level, not the old folder.
    pub fn restore(dir: &Path, ids: &[String]) -> Result<()> {
        move_entries(dir, ids, "")
    }

    /// createCollection (FUN_1404dcfc0): a new folder is only its .metadata; its .content
    /// (CollectionContentFile) starts clean and is not written. An unknown parent becomes the
    /// top level ("Trying to create collection with invalid parent, defaulting to toplevel").
    pub fn create_collection(dir: &Path, parent: &str, name: &str) -> Result<String> {
        let parent = if parent.is_empty() || dir.join(format!("{parent}.metadata")).is_file() {
            parent
        } else {
            log::warn!("Trying to create collection with invalid parent, defaulting to toplevel");
            ""
        };
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        // The keys the app's metadata writer (FUN_14084d720) sets for a collection.
        let m = json!({
            "createdTime": now,
            "lastModified": now,
            "new": false,
            "parent": parent,
            "pinned": false,
            "source": "",
            "type": "CollectionType",
            "visibleName": name,
        });
        let Value::Object(m) = m else { unreachable!() };
        std::fs::create_dir_all(dir)?;
        write_json(&dir.join(format!("{id}.metadata")), &m)?;
        Ok(id)
    }

    /// LibraryController.createDocument (FUN_1404dd3b0) with the setOrientation(Qt.Vertical)
    /// and setCoverPageNumber(cover) NamingDialog runs in the same pass, whose upload requests
    /// the app collapses into one (docs/traces/new-notebook.md 1, 2, 2a). The `.content` is the
    /// Document constructor's defaults (import.md 3) for a notebook with one page, upgraded to
    /// format 2 by the format 1 rebuild (FUN_140668010 -> FUN_14065e890) with an empty template.
    /// No `.rm` is written. Returns the document id and the first page's id.
    pub fn create_notebook(dir: &Path, parent: &str, name: &str, cover: i64, author: [u8; 16]) -> Result<(String, String)> {
        log::debug!("Creating document {name:?} in Collection({parent})");
        if !crate::pageedit::enough_space(dir) {
            bail!("Not enough free disk space, refusing to create new document");
        }
        let parent_ok = parent.is_empty() || read_meta(dir, parent).is_ok_and(|m| m.get("type").and_then(Value::as_str) == Some("CollectionType"));
        ensure!(parent_ok, "parent collection not locked.");
        let id = uuid::Uuid::new_v4().to_string();
        let page = uuid::Uuid::new_v4().to_string();
        let c = json!({
            "coverPageNumber": cover,
            "customZoomCenterX": 0,
            "customZoomCenterY": 936,
            "customZoomOrientation": "portrait",
            "customZoomPageHeight": 1872,
            "customZoomPageWidth": 1404,
            "customZoomScale": 1,
            "documentMetadata": {},
            "extraMetadata": {},
            "fileType": "notebook",
            "fontName": "",
            "formatVersion": 1,
            "lineHeight": 100,
            "orientation": "portrait",
            "pageCount": 1,
            "pageTags": [],
            "pages": [page],
            "tags": [],
            "textAlignment": "justify",
            "textScale": 1,
            "zoomMode": "bestFit",
        });
        // The constructor's lastOpenedPage is -1: the rebuild sets no lastOpened register
        // ("Invalid last page=-1"), and `.metadata` keeps -1 until close.
        let doc = crate::content::edit::Doc { author, last_opened_page: -1 };
        let mut e = crate::content::edit::Edit::open_created(&serde_json::to_vec(&c)?, &[String::new()], &doc)?;
        let now = now_ms();
        // createdTime: the library add (DotFiles FUN_1404d27f0) calls the entry's vtable 0xa0,
        // FUN_140683550, which sets it to now when 0 (new-notebook.md 3).
        let m = json!({
            "createdTime": now,
            "lastModified": now,
            "lastOpened": now,
            "lastOpenedPage": -1,
            "new": false,
            "parent": parent,
            "pinned": false,
            "source": "",
            "type": "DocumentType",
            "visibleName": name,
        });
        let Value::Object(m) = m else { unreachable!() };
        std::fs::create_dir_all(dir.join(&id))?;
        let cp = dir.join(format!("{id}.content"));
        crate::sync::write_atomic(&cp, &e.bytes())?;
        write_json(&dir.join(format!("{id}.metadata")), &m)?;
        // The library add's markCreated writes `.local` before the unlock's store sizes the
        // entry (new-notebook.md 1 step 8); ensureFormat made the Document format 2.
        store_local(dir, &id, 2)?;
        e.set("sizeInBytes", Value::String(super::disk_size(dir, &id).to_string()));
        crate::sync::write_atomic(&cp, &e.bytes())?;
        log::info!("Setting orientation on {id} to portrait; cover page number {cover}");
        Ok((id, page))
    }

    /// BundleExporter::beginExport (bundleexporter.cpp FUN_14057c1f0, docs/traces/bundle.md 2):
    /// a KZip of the document. `<id>.metadata` and `<id>.content` are required ("No .metadata
    /// file present during bundle export", "No .content ..."), `<id>.pagedata` is added when not
    /// empty; these three are written with mode 0100644 and "now" as their time. Then
    /// `<id>.pdf`, `<id>.epub`, `<id>.epubindex` when they exist, then the files directly in
    /// `<id>`, `<id>.textconversion` and `<id>.highlights` (not `<id>.thumbnails`), dotfiles
    /// included, each `.rm` followed by its `<page>/` png, jpg and jpeg images; these carry their own
    /// modification time (local) and a Windows st_mode. A file that cannot be read is left out.
    /// The app writes the first three from its Document; here their files are used
    /// (ISSUES.md "Export as rM file").
    pub fn export_rmdoc(dir: &Path, id: &str, out: &Path) -> Result<()> {
        use crate::epub::kzip;
        let name = read_meta(dir, id).ok().and_then(|m| m.get("visibleName").and_then(Value::as_str).map(str::to_owned)).unwrap_or_default();
        log::info!("Exporting path={}, name={name}", out.display());
        // KArchive writes through a QSaveFile: nothing appears at `out` until close commits.
        let tmp = out.with_extension("rmdoc.part");
        let file = match std::fs::File::create(&tmp) {
            Ok(f) => f,
            Err(e) => {
                log::warn!("Failed to open archive {:?}, error={:?}", out.display().to_string(), e.to_string());
                bail!("Failed to open archive {out:?}: {e}");
            }
        };
        let mut z = kzip::Writer::new(std::io::BufWriter::new(file));
        let res = (|| -> Result<()> {
            for (suffix, required) in [(".metadata", true), (".content", true), (".pagedata", false)] {
                let data = std::fs::read(dir.join(format!("{id}{suffix}"))).unwrap_or_default();
                if data.is_empty() {
                    if required {
                        log::warn!("No {suffix} file present during bundle export");
                        bail!("No {suffix} file present during bundle export");
                    }
                    continue;
                }
                log::debug!(" - adding {id}{suffix} with size: {}", data.len());
                z.add(&format!("{id}{suffix}"), &data, 0o100644, None)?;
            }
            // UX-FIX(FUN_140729ed0): app's addLocalFile leaves out a file _stat64 or open
            // refuses, with no entry (KArchive only sets its errorString, which nothing reads),
            // so the bundle silently lacks it; we fail the export naming the file, because a
            // bundle missing a page looks complete until it is imported.
            let mut add = |rel: &str| -> Result<()> {
                let p = dir.join(rel);
                log::debug!(" - adding {} as '{rel}'", p.display());
                let read = std::fs::metadata(&p).and_then(|md| std::fs::read(&p).map(|d| (md, d)));
                let (md, data) = read.map_err(|e| anyhow::Error::new(Unreadable(p.clone(), e.to_string())))?;
                // APPROX(Windows st_mode): MSVC's _stat64 gives 0100666, or 0100444 for a
                // read-only file, the owner bits copied to group and other (not seen in a run).
                let mode = if md.permissions().readonly() { 0o100444 } else { 0o100666 };
                z.add(rel, &data, mode, md.modified().ok())?;
                Ok(())
            };
            for suffix in [".pdf", ".epub", ".epubindex"] {
                let rel = format!("{id}{suffix}");
                if dir.join(&rel).exists() {
                    add(&rel)?;
                }
            }
            // The page image formats (FUN_14057c850): png, jpg, jpeg, as `*.%0` filters.
            const IMAGES: [&str; 3] = ["png", "jpg", "jpeg"];
            for suffix in ["", ".textconversion", ".highlights"] {
                let d = format!("{id}{suffix}");
                for n in listing(&dir.join(&d), |_| true) {
                    add(&format!("{d}/{n}"))?;
                    if let Some(page) = n.strip_suffix(".rm") {
                        let images = |n: &str| n.rsplit_once('.').is_some_and(|(_, e)| IMAGES.contains(&e.to_lowercase().as_str()));
                        for i in listing(&dir.join(&d).join(page), images) {
                            add(&format!("{d}/{page}/{i}"))?;
                        }
                    }
                }
            }
            Ok(())
        })();
        // The app ignores close's result; a file rmclient could not write is still an error.
        let res = res.and_then(|()| z.finish().map(|_| ()).map_err(Into::into));
        match res {
            Ok(()) => std::fs::rename(&tmp, out).map_err(Into::into),
            Err(e) => {
                std::fs::remove_file(&tmp).ok();
                Err(e)
            }
        }
    }

    /// A file the bundle export could not read (its path and the error).
    #[derive(Debug)]
    pub struct Unreadable(pub std::path::PathBuf, pub String);

    impl std::fmt::Display for Unreadable {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Unable to read {}: {}", self.0.display(), self.1)
        }
    }

    impl std::error::Error for Unreadable {}

    /// QDirIterator(path, filters, QDir::Files | NoDotAndDotDot): the files of one folder
    /// (symlinks to files included, not recursive), names matching `keep`. Without QDir::Hidden
    /// the app skips hidden files, which on Windows means the FILE_ATTRIBUTE_HIDDEN attribute
    /// only (Qt 6.10.3 qfilesystemmetadata_p.h:336, qdirlisting.cpp:457), never a leading dot;
    /// the files of a library carry no such attribute, so dotfiles are listed and nothing is
    /// skipped. APPROX(NTFS FindFirstFile order): the app takes the OS order; NTFS returns
    /// names in its upcase-table collation, here each UTF-16 unit uppercased (not seen in a
    /// run), with ties, which NTFS cannot hold, by bytes.
    fn listing(folder: &Path, keep: impl Fn(&str) -> bool) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(folder) else { return Vec::new() };
        let mut v: Vec<String> = rd
            .flatten()
            .filter(|f| f.path().is_file())
            .map(|f| f.file_name().to_string_lossy().into_owned())
            .filter(|n| keep(n))
            .collect();
        let key = |n: &str| -> Vec<u16> {
            n.encode_utf16()
                .map(|u| {
                    let Some(c) = char::from_u32(u.into()) else { return u };
                    let mut up = c.to_uppercase();
                    match (up.next(), up.next()) {
                        (Some(x), None) if (x as u32) < 0x10000 => x as u16,
                        _ => u,
                    }
                })
                .collect()
        };
        v.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.cmp(b)));
        v
    }

    /// isSupportedFormat (FUN_1404a11c0): the file name's suffix, lower-cased, is pdf, epub or
    /// rmdoc.
    pub fn is_supported_format(p: &Path) -> bool {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["pdf", "epub", "rmdoc"].contains(&e.to_lowercase().as_str()))
    }

    /// importFromUrls (FUN_1404a0b30): each unsupported file logs "unsupported file type: {}"
    /// and is skipped; each supported one is imported into `parent`, after the import job's
    /// first check (FUN_14049f9f0, import.md): more than 512 MiB free on the library's volume
    /// (that the path asked is the library folder is inferred). Returns one result per
    /// supported file.
    pub fn import_files(dir: &Path, files: &[std::path::PathBuf], parent: &str) -> Vec<Result<String>> {
        let mut out = Vec::new();
        for f in files {
            if !is_supported_format(f) {
                log::warn!("unsupported file type: {}", f.display());
                continue;
            }
            out.push(import_job(dir, f, parent, ""));
        }
        out
    }

    /// EntitySource 0 as FUN_14074a1e0 formats it: "com.remarkable." + "windows" (table at
    /// 0x140d2d2a0). The app's table has no Linux value; rmclient writes the Windows one, as the
    /// app does (my decision, 2026-12-04).
    pub const SOURCE_WINDOWS: &str = "com.remarkable.windows";

    /// PlatformHelpers::handleDocumentAccepted (FUN_1400f6350 -> FUN_1400f6680, the file dialog
    /// and "open with"): each file goes straight to the import queue with options present, so
    /// there is no isSupportedFormat check and a PDF or EPUB gets `source`
    /// "com.remarkable.windows" (FUN_140684310; `new` stays false, options index 0). A
    /// `.rmdoc` goes to importBundle, which takes no options. Any other suffix has no renderer:
    /// "No renderer available to import document of type:" and the import fails. scanned is
    /// never read and deleteLater is false for both callers. The caller waits for the library
    /// to be ready first (rmclient loads it before the first frame).
    pub fn document_accepted(dir: &Path, files: &[std::path::PathBuf], parent: &str) -> Vec<Result<String>> {
        files.iter().map(|f| import_job(dir, f, parent, SOURCE_WINDOWS)).collect()
    }

    /// The import job (FUN_14049dd90): the free-space check (FUN_14049f9f0, import.md 1; that
    /// the path asked is the library folder is inferred), then importBundle for a `.rmdoc` and
    /// FUN_14049e600 with the suffix's renderer otherwise. `source` is what present options
    /// write ("" when the caller passes none).
    pub fn import_job(dir: &Path, f: &Path, parent: &str, source: &str) -> Result<String> {
        if !crate::pageedit::enough_space(dir) {
            log::warn!("Not enough free space to download");
            return Err(anyhow::anyhow!("Not enough free space to download"));
        }
        let suffix = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match suffix.as_str() {
            "rmdoc" => import_rmdoc(dir, f, parent),
            "pdf" => import_pdf(dir, f, parent, "", source),
            "epub" => import_epub(dir, f, parent, "", source),
            _ => {
                log::warn!("No renderer available to import document of type: {suffix}");
                Err(anyhow::anyhow!("Failed to import document {}", f.display()))
            }
        }
        .inspect_err(|e| log::warn!("Something went wrong when importing {}: {e:#}", f.display()))
    }

    /// cloneEntry(docId, collectionId) (FUN_1404dc640, Document::clone FUN_14065a590): a new
    /// document with a new id, named `tr("%1 copy")` through uniqueVisibleName, in `target`.
    /// The app builds the new Document from the source's .content and copies the page files
    /// through DocumentCopyHelper, which maps source page ids to the new document's
    /// (FUN_1406b2640); that the ids come out the same is inferred. Here every file of the
    /// entry is copied as is. The metadata is the new Document's own: only visibleName and parent come
    /// from the clone (setVisibleName FUN_1406843c0, setParent FUN_140684270, then the move to
    /// `target`); the writer (FUN_14084d720) always adds lastOpened and lastOpenedPage for a
    /// document. createdTime = now and the zeroed lastOpened are inferred. Folders cannot be copied (canCopy).
    pub fn clone(dir: &Path, all: &[super::Entry], id: &str, target: &str) -> Result<String> {
        let src = all.iter().find(|e| e.id == id).with_context(|| format!("Invalid source document {id}"))?;
        ensure!(src.kind == super::Kind::Document, "Invalid source document {id}");
        let name = super::unique_visible_name(all, &format!("{} copy", src.name));
        let new = clone_document(dir, id, dir, &name, &src.parent)?;
        if src.parent != target {
            move_entry(dir, &new, target)?;
        }
        log::info!("Cloning {id:?} to {new:?}");
        Ok(new)
    }

    /// Document::clone's file side: a new id, every file of `id` in `from` copied into `to`
    /// under it, and the new Document's own metadata (see `clone`).
    fn clone_document(from: &Path, id: &str, to: &Path, name: &str, parent: &str) -> Result<String> {
        let new = uuid::Uuid::new_v4().to_string();
        for f in std::fs::read_dir(from)?.flatten() {
            let n = f.file_name().to_string_lossy().into_owned();
            let Some(rest) = n.strip_prefix(id) else { continue };
            if !(rest.starts_with('.') || rest.is_empty()) || [".metadata", ".tombstone", ".remote", ".local"].iter().any(|x| rest.ends_with(x)) {
                continue;
            }
            copy_tree(&f.path(), &to.join(format!("{new}{rest}")))?;
        }
        let now = now_ms();
        let m = json!({
            "createdTime": now,
            "lastModified": now,
            "lastOpened": "0",
            "lastOpenedPage": 0,
            "new": false,
            "parent": parent,
            "pinned": false,
            "source": "",
            "type": "DocumentType",
            "visibleName": name,
        });
        let Value::Object(m) = m else { unreachable!() };
        write_json(&to.join(format!("{new}.metadata")), &m)?;
        // The clone copies the source's format version (+0x254, FUN_14065a590) and its
        // markCreated writes `.local` with it (document-open.md 7); the source's `.local` is
        // not copied.
        let source = std::fs::read(from.join(format!("{id}.content"))).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let version = source.as_ref().and_then(|c| c.get("formatVersion")).and_then(Value::as_i64).unwrap_or(1);
        store_local(to, &new, version)?;
        Ok(new)
    }

    /// The import job for a PDF (FUN_14049dd90 -> FUN_14049e600, docs/traces/import.md 7): a
    /// new id, the file copied byte for byte to `<id>.pdf`, then pdfium with no password. A
    /// wrong-password PDF is kept, locked, with no thumbnail and an empty PageMap: initialize
    /// fails before the renderer reports a page count, so doSetPageCount never runs
    /// (ensureDocumentRendererAvailable FUN_140560130), and the writer falls back to the v1
    /// fields, whose constructor default for originalPageCount is -1 (FUN_14064f3c0 +0x408,
    /// FUN_140663050). Its pages come with the first unlocked load (`set_pdf_pages`). Any other
    /// failure removes the copy ("Failed to read imported document"). `source` is "" for a drop
    /// (no options) and "com.remarkable.windows" for the file dialog and "open with"
    /// (document_accepted). The free-space check (FUN_14049f9f0) runs first, in import_job.
    /// documentMetadata is written as `{}` when the PDF has neither title nor author: the key is
    /// written unconditionally (FUN_1406ce210) from what FUN_140843cb0 builds (import.md 9).
    pub fn import_pdf(dir: &Path, file: &Path, parent: &str, visual_name: &str, source: &str) -> Result<String> {
        ensure!(file.exists(), "Dropped non-existent file");
        let id = uuid::Uuid::new_v4().to_string();
        let dst = dir.join(format!("{id}.pdf"));
        std::fs::copy(file, &dst).context("Unable to copy in new file")?;
        log::info!("copy '{}' -> '{}'", file.display(), dst.display());
        let bytes = std::fs::read(&dst)?;
        let (info, locked) = match crate::pdf::import_info(&bytes, None) {
            Ok(i) => (i, false),
            Err(e) if e.to_string() == "incorrect password" => (crate::pdf::ImportInfo { pages: 0, title: String::new(), author: String::new(), landscape: false }, true),
            Err(e) => {
                std::fs::remove_file(&dst).ok();
                return Err(e.context(format!("Failed to read imported document {}", dst.display())));
            }
        };
        // visualName, else completeBaseName (a.b.pdf gives a.b); a PDF keeps it over its title.
        let name = if visual_name.is_empty() {
            let n = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            n.rsplit_once('.').map_or(n.clone(), |(b, _)| b.to_owned())
        } else {
            visual_name.to_owned()
        };
        let orientation = if info.landscape { "landscape" } else { "portrait" };
        let mut dm = Map::new();
        if !info.title.is_empty() {
            dm.insert("title".into(), json!(info.title));
        }
        if !info.author.is_empty() {
            dm.insert("authors".into(), json!([info.author]));
        }
        let c = json!({
            "coverPageNumber": 0,
            "customZoomCenterX": 0,
            "customZoomCenterY": 936,
            "customZoomOrientation": orientation,
            "customZoomPageHeight": 1872,
            "customZoomPageWidth": 1404,
            "customZoomScale": 1,
            "documentMetadata": dm,
            "extraMetadata": {},
            "fileType": "pdf",
            "fontName": "",
            "formatVersion": 1,
            "lineHeight": 100,
            "orientation": orientation,
            "originalPageCount": 0,
            "pageCount": 0,
            "pageTags": [],
            "redirectionPageMap": [],
            "sizeInBytes": "0",
            "tags": [],
            "textAlignment": "justify",
            "textScale": 1,
            "zoomMode": "bestFit",
        });
        let Value::Object(mut c) = c else { unreachable!() };
        if locked {
            c.insert("lockedByPassword".into(), Value::Bool(true));
            c.insert("originalPageCount".into(), json!(-1));
        }
        write_json(&dir.join(format!("{id}.content")), &c)?;
        // onImported: the job's collection, or root when the id is not a collection.
        let is_collection = read_meta(dir, parent).is_ok_and(|m| m.get("type").and_then(Value::as_str) == Some("CollectionType"));
        let parent = if parent == TRASH_ID || is_collection { parent } else { "" };
        let now = now_ms();
        let m = json!({
            "createdTime": now,
            "lastModified": now,
            "lastOpened": "0",
            "lastOpenedPage": 0,
            "new": false,
            "parent": parent,
            "pinned": false,
            "source": source,
            "type": "DocumentType",
            "visibleName": name,
        });
        let Value::Object(m) = m else { unreachable!() };
        write_json(&dir.join(format!("{id}.metadata")), &m)?;
        if !locked {
            set_pdf_pages(dir, &id, info.pages)?;
            // The page 0 StoreThumbnail request (skipped for a locked PDF).
            if let Err(e) = crate::thumbs::generate(&crate::scene::Doc::open(dir, &id), 0) {
                log::warn!("import thumbnail for {id}: {e:#}");
            }
        }
        store_size(dir, &id)?;
        // onImported's library add, after the job stored the entry: markCreated writes `.local`
        // at the constructor's format version 1 (document-open.md 7).
        store_local(dir, &id, 1)?;
        log::info!("returning document");
        Ok(id)
    }

    /// The import job for an EPUB (FUN_14049e600 with EPubRenderer::initialize FUN_14058eb90,
    /// import.md 7, epub.md 1): the file copied to `<id>.epub`, the book opened ("The document
    /// was not loaded" removes the copy), its metadata read (FUN_14058f400), the layout index
    /// rebuilt and written to `<id>.epubindex`, the title replacing the name, and the paginated
    /// page count stored as the worker's first load would. Not like the app: a book qtext cannot
    /// lay out the way Qt would (an unported layout feature), or no app fonts to lay out with,
    /// fails the import instead of storing a page count that would differ. A font or character
    /// Windows has and this machine lacks does not: it comes from the embedded free fonts, and
    /// the user gets a notice (epub/fallback.rs, a UX-FIX).
    pub fn import_epub(dir: &Path, file: &Path, parent: &str, visual_name: &str, source: &str) -> Result<String> {
        use crate::epub::{book, rebuild};
        ensure!(file.exists(), "Dropped non-existent file");
        let id = uuid::Uuid::new_v4().to_string();
        let dst = dir.join(format!("{id}.epub"));
        std::fs::copy(file, &dst).context("Unable to copy in new file")?;
        log::info!("copy '{}' -> '{}'", file.display(), dst.display());
        let fail = |e: anyhow::Error| {
            std::fs::remove_file(&dst).ok();
            std::fs::remove_file(dir.join(format!("{id}.epubindex"))).ok();
            e.context(format!("Failed to read imported document {}", dst.display()))
        };
        let opened = std::fs::read(&dst)
            .map_err(anyhow::Error::from)
            .and_then(|b| book::Archive::from_zip(&b))
            .and_then(|a| book::Book::open(a).map_err(|e| anyhow::anyhow!("The document was not loaded: {e}")));
        let b = opened.map_err(fail)?;
        let fonts = crate::epub::pages::app_fonts().map_err(fail)?;
        let index = rebuild::rebuild(&b, &*fonts.make).map_err(fail)?;
        crate::sync::write_atomic(&dir.join(format!("{id}.epubindex")), &index.write()).map_err(fail)?;
        let n = index.page_count();
        let get = |k: &str| b.metadata.get(k).filter(|v| !v.is_empty());
        let mut dm = Map::new();
        if let Some(t) = get("title") {
            dm.insert("title".into(), json!(t));
        }
        if !b.creators.is_empty() {
            dm.insert("authors".into(), json!(b.creators));
        }
        for (k, key) in [("publisher", "publisher"), ("date", "publicationDate"), ("language", "language")] {
            if let Some(v) = get(k) {
                dm.insert(key.into(), json!(v));
            }
        }
        log::debug!("Parsed Epub metadata: {}", Value::Object(dm.clone()));
        let mut name = if visual_name.is_empty() {
            let n = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            n.rsplit_once('.').map_or(n.clone(), |(b, _)| b.to_owned())
        } else {
            visual_name.to_owned()
        };
        if let Some(t) = get("title") {
            log::debug!("Replacing document name {name:?} with title {t:?}");
            name = t.clone();
        }
        let c = json!({
            "coverPageNumber": 0,
            "customZoomCenterX": 0,
            "customZoomCenterY": 936,
            "customZoomOrientation": "portrait",
            "customZoomPageHeight": 1872,
            "customZoomPageWidth": 1404,
            "customZoomScale": 1,
            "documentMetadata": dm,
            "extraMetadata": {},
            "fileType": "epub",
            "fontName": "",
            "formatVersion": 1,
            "lineHeight": 100,
            "orientation": "portrait",
            "originalPageCount": 0,
            "pageCount": 0,
            "pageTags": [],
            "redirectionPageMap": [],
            "sizeInBytes": "0",
            "tags": [],
            "textAlignment": "justify",
            "textScale": 1,
            "zoomMode": "bestFit",
        });
        let Value::Object(c) = c else { unreachable!() };
        write_json(&dir.join(format!("{id}.content")), &c)?;
        let is_collection = read_meta(dir, parent).is_ok_and(|m| m.get("type").and_then(Value::as_str) == Some("CollectionType"));
        let parent = if parent == TRASH_ID || is_collection { parent } else { "" };
        let now = now_ms();
        let m = json!({
            "createdTime": now,
            "lastModified": now,
            "lastOpened": "0",
            "lastOpenedPage": 0,
            "new": false,
            "parent": parent,
            "pinned": false,
            "source": source,
            "type": "DocumentType",
            "visibleName": name,
        });
        let Value::Object(m) = m else { unreachable!() };
        write_json(&dir.join(format!("{id}.metadata")), &m)?;
        set_pdf_pages(dir, &id, n as usize)?;
        // The page 0 StoreThumbnail request (FUN_14049dd90 sends it for every type): the book's
        // cover when it has one, else page 0 drawn (thumbs::generate). The import's worker holds
        // the pages doSetPageCount made, template "" (import.md section 4), so page 0 takes the
        // direct branch; the "Blank" a later load gives them comes from the v1 conversion.
        log::info!("EPUB {id}: {n} pages");
        fonts.report(&id, &name);
        let mut doc = crate::scene::Doc::open(dir, &id);
        doc.templates = vec![String::new(); doc.pages.len()];
        if let Err(e) = crate::thumbs::generate(&doc, 0) {
            log::warn!("thumbnail of page 0: {e:#}");
        }
        store_size(dir, &id)?;
        // onImported's library add, after the job stored the entry: markCreated writes `.local`
        // at the constructor's format version 1 (document-open.md 7).
        store_local(dir, &id, 1)?;
        log::info!("returning document");
        Ok(id)
    }

    /// doSetPageCount(max(n, 1)) from the worker's first load, stored by "Initial load
    /// triggered page changes" (import.md 4): n new page ids with template "" and redirection
    /// i, originalPageCount n, and a .pagedata of n empty lines. A no-op when the document
    /// already has pages.
    pub fn set_pdf_pages(dir: &Path, id: &str, n: usize) -> Result<()> {
        let p = dir.join(format!("{id}.content"));
        let mut c: Map<String, Value> = match std::fs::read(&p).ok().map(|b| serde_json::from_slice::<Value>(&b)) {
            Some(Ok(Value::Object(m))) => m,
            _ => bail!("Invalid content for {id}"),
        };
        if c.get("pages").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
            return Ok(());
        }
        let n = n.max(1);
        let pages: Vec<Value> = (0..n).map(|_| Value::String(uuid::Uuid::new_v4().to_string())).collect();
        c.insert("pages".into(), Value::Array(pages));
        c.insert("redirectionPageMap".into(), Value::Array((0..n).map(|i| json!(i)).collect()));
        c.insert("originalPageCount".into(), json!(n));
        c.insert("pageCount".into(), json!(n));
        write_json(&p, &c)?;
        crate::sync::write_atomic(&dir.join(format!("{id}.pagedata")), "\n".repeat(n).as_bytes())
    }

    /// storeAuxiliaryData's sizeInBytes: what is on disk now (FUN_14083df70).
    fn store_size(dir: &Path, id: &str) -> Result<()> {
        let p = dir.join(format!("{id}.content"));
        let Value::Object(mut c) = serde_json::from_slice::<Value>(&std::fs::read(&p)?)? else { bail!("Invalid content for {id}") };
        c.insert("sizeInBytes".into(), Value::String(super::disk_size(dir, id).to_string()));
        write_json(&p, &c)
    }

    /// importBundle (documentimporter.cpp FUN_14049fbf0, docs/traces/bundle.md 1) for an
    /// `.rmdoc`. Read with KZip ("Could not open bundle"), checked by checkArchive ("Incorrect
    /// archive file {:?}: {}": a symlink, a path climbing out or absolute, anywhere in the zip),
    /// then the document id is a top-level `<id>.metadata` with any stem ("bundle is empty",
    /// "bundle doesn't contain an rM Document.."). Every entry is unpacked into the import
    /// folder as copyTo does (an unsupported method anywhere: "Failed to unpack"), the
    /// document loaded ("Failed to load import") and cloned under its own visibleName (no
    /// " copy", no uniqueVisibleName); the import folder is then removed. It lands in `parent`:
    /// importBundle sets no parent, and Library::onImported then gives it the job's collection,
    /// or root when that id is not a collection (docs/traces/library.md section 10).
    pub fn import_rmdoc(dir: &Path, bundle: &Path, parent: &str) -> Result<String> {
        use crate::epub::kzip;
        let url = format!("file://{}", bundle.display());
        let fail = |msg: String| -> anyhow::Error {
            log::warn!("{msg}");
            anyhow::anyhow!(msg)
        };
        // QDebug spaces its operands: `"Could not open bundle " << url` has two spaces.
        let root = std::fs::read(bundle).map_err(|e| e.to_string()).and_then(|b| kzip::open(&b)).map_err(|_| fail(format!("Could not open bundle  QUrl({url:?})")))?;
        kzip::check(&root).map_err(|e| fail(format!("Incorrect archive file {url:?}: {e}")))?;
        if root.is_empty() {
            return Err(fail("bundle is empty".into()));
        }
        // The first name in the root's QHash order; sorted here (kzip.rs names), so of several
        // top-level .metadata files the app may pick another.
        let mut keys: Vec<&String> = root.keys().collect();
        keys.sort();
        let id = keys.iter().find_map(|n| n.strip_suffix(".metadata")).ok_or_else(|| fail("bundle doesn't contain an rM Document..".into()))?.to_owned();
        // UX-FIX(FUN_14049fbf0 0x1404a0021): app uses `<TempLocation>/remarkable-imports`; we
        // use `remarkable-imports` beside the library because /tmp is tmpfs (RAM) here and a
        // large bundle would sit in memory until the clone (my decision, 2026-12-04). Local only, no
        // wire effect. Same life as the app's: cleared first, a failure there only logged,
        // kept after a failed unpack or load, removed after success.
        let work = dir.with_file_name("remarkable-imports");
        if work.exists()
            && let Err(e) = std::fs::remove_dir_all(&work)
        {
            log::warn!("Failed to remove imports from {}: {e}", work.display());
        }
        if let Err(e) = std::fs::create_dir_all(&work) {
            log::warn!("Failed to create directory {}: {e}", work.display());
        }
        // UX-FIX(FUN_14072c120): app never checks a member's CRC-32, so a damaged bundle is
        // imported with damaged pages; we fail the import as the app's unpack failure does,
        // because a corrupt page imported silently is worse than no import. Local only: the
        // bundle never reaches the cloud as is.
        if let Some(bad) = kzip::crc_mismatch(&root) {
            log::debug!("copyTo: {bad}");
            return Err(fail(format!("Failed to unpack  QUrl({url:?})")));
        }
        kzip::copy_to(&root, &work).map_err(|e| {
            log::debug!("copyTo: {e}");
            fail(format!("Failed to unpack  QUrl({url:?})"))
        })?;
        let meta = read_meta(&work, &id).map_err(|_| fail(format!("Failed to load import  QUrl({url:?})")))?;
        let name = meta.get("visibleName").and_then(Value::as_str).unwrap_or_default().to_owned();
        // onImported (FUN_1404d3930): the job's collection, or root when the id is not a
        // collection; "trash" resolves to the trash.
        let is_collection = read_meta(dir, parent).is_ok_and(|m| m.get("type").and_then(Value::as_str) == Some("CollectionType"));
        let parent = if parent == TRASH_ID || is_collection { parent } else { "" };
        let new = clone_document(&work, &id, dir, &name, parent)?;
        if let Err(e) = std::fs::remove_dir_all(&work) {
            log::warn!("Failed to remove import directory {}: {e}", work.display());
        }
        Ok(new)
    }

    fn copy_tree(from: &Path, to: &Path) -> Result<()> {
        if from.is_dir() {
            std::fs::create_dir_all(to)?;
            for f in std::fs::read_dir(from)?.flatten() {
                copy_tree(&f.path(), &to.join(f.file_name()))?;
            }
        } else {
            std::fs::copy(from, to)?;
        }
        Ok(())
    }

    /// setEntryTags(id, tags, keepTags) (FUN_1404e1f30, merge FUN_14087fa00): an existing tag
    /// stays if it is in `tags` or `keep`, keeping its timestamp; a tag in `tags` not present
    /// is added with timestamp now; then lastModified = now (FUN_1406840c0) and the entry is
    /// dirty. Tags live in `.content`; a folder with none gets one started as `{}` (the merge's
    /// change callback marks its CollectionContentFile dirty, docs/app/document.md 10.2).
    pub fn set_entry_tags(dir: &Path, id: &str, tags: &[String], keep: &[String]) -> Result<()> {
        let mut meta = read_meta(dir, id).with_context(|| format!("entry {id} does not exist"))?;
        let cp = dir.join(format!("{id}.content"));
        let mut c = match std::fs::read(&cp).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let now: i64 = now_ms().parse()?;
        let old = super::content_tags(&Value::Object(c.clone()));
        let mut new: Vec<(String, i64)> = old.iter().filter(|(n, _)| tags.contains(n) || keep.contains(n)).cloned().collect();
        for t in tags {
            if !new.iter().any(|(n, _)| n == t) {
                new.push((t.clone(), now));
            }
        }
        log::info!("setEntryTags: {id} to {:?}", new.iter().map(|t| &t.0).collect::<Vec<_>>());
        c.insert("tags".into(), Value::Array(new.into_iter().map(|(n, ts)| json!({"name": n, "timestamp": ts})).collect()));
        write_json(&cp, &c)?;
        meta.insert("lastModified".into(), Value::String(now.to_string()));
        write_json(&dir.join(format!("{id}.metadata")), &meta)
    }

    /// setPageTags(id, pages, tags, keepTags) (FUN_1404e2750): setEntryTags' merge for each of
    /// the given pages (0-based, among the visible pages), on `.content` pageTags
    /// (`{"name", "timestamp", "pageId"}`), bumping lastModified on every call but the one
    /// that changes nothing (FUN_140668730, docs/traces/library.md 9).
    pub fn set_page_tags(dir: &Path, id: &str, pages: &[usize], tags: &[String], keep: &[String]) -> Result<()> {
        let mut meta = read_meta(dir, id).with_context(|| format!("entry {id} does not exist"))?;
        let cp = dir.join(format!("{id}.content"));
        let mut c = match std::fs::read(&cp).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let now: i64 = now_ms().parse()?;
        let cv = Value::Object(c.clone());
        let ids = super::page_ids(&cv);
        let mut all = super::content_page_tags(&cv);
        // FUN_140896c80: nothing at all when the document has no page tags and none are given;
        // otherwise the store is rewritten and lastModified bumped, changed or not.
        if all.is_empty() && tags.is_empty() {
            return Ok(());
        }
        for &pg in pages {
            let Some(pid) = ids.get(pg) else { continue };
            let old: Vec<(String, String, i64)> = all.iter().filter(|t| &t.0 == pid).cloned().collect();
            all.retain(|t| &t.0 != pid);
            let mut new: Vec<(String, String, i64)> = old.into_iter().filter(|t| tags.contains(&t.1) || keep.contains(&t.1)).collect();
            for t in tags {
                if !new.iter().any(|x| &x.1 == t) {
                    new.push((pid.clone(), t.clone(), now));
                }
            }
            all.extend(new);
        }
        log::info!("setPageTags: {tags:?} to {id}'s all {pages:?} pages. Keep tags {keep:?}");
        c.insert(
            "pageTags".into(),
            Value::Array(all.into_iter().map(|(pid, n, ts)| json!({"name": n, "pageId": pid, "timestamp": ts})).collect()),
        );
        write_json(&cp, &c)?;
        meta.insert("lastModified".into(), Value::String(now.to_string()));
        write_json(&dir.join(format!("{id}.metadata")), &meta)
    }

    /// setLastOpenedPage(docId, page) (FUN_1404e21d0 to Document::setLastOpenedPage
    /// FUN_140667db0, docs/traces/document-open.md section 4): the page is clamped to
    /// 0..pageCount-1 and nothing happens when it is unchanged; otherwise `.metadata`
    /// lastOpenedPage and lastModified = now (ms). The `.metadata` half only: format 2 content's
    /// `lastOpened` register goes through crate::pageedit::set_last_opened_page.
    pub fn set_last_opened_page(dir: &Path, id: &str, page: usize) -> Result<()> {
        let mut meta = read_meta(dir, id).with_context(|| format!("entry {id} does not exist"))?;
        let content = std::fs::read(dir.join(format!("{id}.content"))).unwrap_or_default();
        let count = serde_json::from_slice::<Value>(&content).map(|c| super::page_count(&c)).unwrap_or(0);
        let page = page.min(count.max(1) as usize - 1) as i64;
        if meta.get("lastOpenedPage").and_then(Value::as_i64) == Some(page) {
            return Ok(());
        }
        meta.insert("lastOpenedPage".into(), Value::from(page));
        meta.insert("lastModified".into(), Value::String(now_ms()));
        write_json(&dir.join(format!("{id}.metadata")), &meta)
    }

    /// Document.updateLastOpened() and markOpened() on open (FUN_140669d40, FUN_140684080):
    /// `.metadata` lastOpened = now (ms) and `new` = false; lastModified is untouched. The app
    /// sets them in memory and they reach disk with the entry's next store (inferred); here they
    /// are written at once.
    /// onInvalidPassword: a load that fails on the password locks the document; the next store
    /// writes `"lockedByPassword": true` to .content (FUN_1406ce210 writes the key only when
    /// set). lastModified is not touched (inferred: storeChangesAndUpload was not read for it).
    pub fn set_locked_by_password(dir: &Path, id: &str) -> Result<()> {
        let p = dir.join(format!("{id}.content"));
        let mut c: Map<String, Value> = match std::fs::read(&p).ok().map(|b| serde_json::from_slice::<Value>(&b)) {
            Some(Ok(Value::Object(m))) => m,
            _ => bail!("Invalid content for {id}"),
        };
        if c.get("lockedByPassword") == Some(&Value::Bool(true)) {
            return Ok(());
        }
        c.insert("lockedByPassword".into(), Value::Bool(true));
        write_json(&p, &c)
    }

    pub fn document_opened(dir: &Path, id: &str) -> Result<()> {
        let mut meta = read_meta(dir, id).with_context(|| format!("entry {id} does not exist"))?;
        meta.insert("lastOpened".into(), Value::String(now_ms()));
        meta.insert("new".into(), Value::Bool(false));
        write_json(&dir.join(format!("{id}.metadata")), &meta)
    }

    /// deleteEntries (FUN_1404df200): only entries in the trash ("Tried to delete an entry not
    /// located under trash {}"), folders with everything under them. Each gets `<id>.tombstone`
    /// (deleteEntry FUN_1404ce1b0; the content, the entry id, is inferred) and loses its
    /// files, so the next sync removes it on the server. Returns how many were deleted.
    pub fn delete(dir: &Path, all: &[super::Entry], ids: &[String]) -> Result<usize> {
        let mut doomed: Vec<&str> = Vec::new();
        for id in ids {
            let Some(e) = all.iter().find(|e| &e.id == id) else {
                log::warn!("Trying to delete an entry which does not exist {id}");
                continue;
            };
            // Any ancestor may be the trash (FUN_1404df200 walks the parents).
            let mut up = e.parent.clone();
            let mut hops = 0;
            while !up.is_empty() && up != TRASH_ID && hops <= all.len() {
                up = all.iter().find(|x| x.id == up).map(|x| x.parent.clone()).unwrap_or_default();
                hops += 1;
            }
            if up != TRASH_ID {
                log::warn!("Tried to delete an entry not located under trash {id}");
                continue;
            }
            let mut stack = vec![e.id.as_str()];
            while let Some(x) = stack.pop() {
                if !doomed.contains(&x) {
                    doomed.push(x);
                    stack.extend(all.iter().filter(|c| c.parent == x).map(|c| c.id.as_str()));
                }
            }
        }
        for id in &doomed {
            std::fs::write(dir.join(format!("{id}.tombstone")), id.as_bytes())?;
            // Everything that belongs to the entry (FUN_14081b300: `<id>.` or `<id>/`).
            for f in std::fs::read_dir(dir)?.flatten() {
                let n = f.file_name().to_string_lossy().into_owned();
                let mine = n.strip_prefix(id).is_some_and(|r| r.starts_with('.')) && !n.ends_with(".tombstone");
                if mine && f.path().is_file() {
                    std::fs::remove_file(f.path())?;
                } else if mine && f.path().is_dir() {
                    std::fs::remove_dir_all(f.path())?;
                }
            }
            let sub = dir.join(id);
            if sub.is_dir() {
                std::fs::remove_dir_all(&sub)?;
            }
        }
        log::info!("Requested: {} To delete: {} Deleted: {}", ids.len(), doomed.len(), doomed.len());
        Ok(doomed.len())
    }

    /// deleteAllEntriesFromTrash: everything directly in the trash.
    pub fn empty_trash(dir: &Path, all: &[super::Entry]) -> Result<usize> {
        let ids: Vec<String> = all.iter().filter(|e| e.parent == TRASH_ID).map(|e| e.id.clone()).collect();
        delete(dir, all, &ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// loadEntryWithCache's writes: a fresh `.content` for a Document whose `.content` is
    /// missing, empty or not JSON (byte for byte), `.failure` on a conflict copy by the cache's
    /// keys or the disk fallback, and `.dirty` removed.
    #[test]
    fn load_time_writes_follow_the_app() {
        let dir = std::env::temp_dir().join(format!("rmclient-loadwrites-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let w = |n: &str, b: &[u8]| {
            let p = dir.join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        let doc = br#"{"type":"DocumentType","visibleName":"x"}"#;
        for id in ["A", "B", "C", "D", "E", "G", "H", "J", "K", "L", "P"] {
            w(&format!("{id}.metadata"), doc);
        }
        w("F.metadata", br#"{"type":"CollectionType","visibleName":"f"}"#);
        w("T.metadata", br#"{"type":"TemplateType","visibleName":"t"}"#);
        w("U.metadata", br#"{"type":"Weird","visibleName":"u"}"#);
        w("B.content", b"");
        w("C.content", b"{ nope");
        w("D.content", b"[]");
        w("E.content", b"\xef\xbb\xbf{}");
        w("P.content", b"{}");
        w("P.pdf", b"%PDF");
        std::fs::remove_file(dir.join("P.content")).unwrap();
        for id in ["G", "H", "J", "K", "L"] {
            w(&format!("{id}.content"), b"{}");
        }
        w("G/p.rm", b"x");
        w("G/p.rm.remote", b"x");
        w("H.content.remote", b"x");
        w("H.failure", b"other");
        // No cache key for J or K: the fallback lists `<id>/*.remote`.
        w("J/foo.png.remote", b"x");
        w("K/x.REMOTE", b"x");
        for id in ["L", "T", "U"] {
            w(&format!("{id}.dirty"), b"");
        }
        load_entry_writes(&dir, [0; 16]);
        let want = "{\n    \"coverPageNumber\": -1,\n    \"customZoomCenterX\": 0,\n    \"customZoomCenterY\": 936,\n    \"customZoomOrientation\": \"portrait\",\n    \"customZoomPageHeight\": 1872,\n    \"customZoomPageWidth\": 1404,\n    \"customZoomScale\": 1,\n    \"documentMetadata\": {\n    },\n    \"extraMetadata\": {\n    },\n    \"fileType\": \"notebook\",\n    \"fontName\": \"\",\n    \"formatVersion\": 1,\n    \"lineHeight\": 100,\n    \"orientation\": \"portrait\",\n    \"originalPageCount\": -1,\n    \"pageCount\": 0,\n    \"pageTags\": [\n    ],\n    \"redirectionPageMap\": [\n    ],\n    \"sizeInBytes\": \"0\",\n    \"tags\": [\n    ],\n    \"textAlignment\": \"justify\",\n    \"textScale\": 1,\n    \"zoomMode\": \"bestFit\"\n}\n";
        for id in ["A", "B", "C", "P"] {
            assert_eq!(String::from_utf8(std::fs::read(dir.join(format!("{id}.content"))).unwrap()).unwrap(), want, "{id}");
        }
        assert_eq!(std::fs::read(dir.join("D.content")).unwrap(), b"[]");
        assert_eq!(std::fs::read(dir.join("E.content")).unwrap(), b"\xef\xbb\xbf{}");
        assert!(!dir.join("F.content").exists() && !dir.join("T.content").exists(), "only documents");
        // A PDF whose .content was lost is now a notebook, as in the app.
        assert_eq!(load(&dir).iter().find(|e| e.id == "P").unwrap().file_type, FileType::Notebook);
        for id in ["G", "J", "K"] {
            assert_eq!(std::fs::read(dir.join(format!("{id}.failure"))).unwrap(), b"Entry has unresolved conflict", "{id}");
        }
        assert_eq!(std::fs::read(dir.join("H.failure")).unwrap(), b"other", "an existing failure stays");
        for id in ["A", "L"] {
            assert!(!dir.join(format!("{id}.failure")).exists());
        }
        assert!(!dir.join("L.dirty").exists() && !dir.join("T.dirty").exists());
        assert!(dir.join("U.dirty").exists(), "an entry that does not load is not touched");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// UX-FIX(FUN_140729ed0): a file the export cannot read fails it, naming the file, and no
    /// bundle is left behind (the app leaves the file out silently).
    #[test]
    fn an_unreadable_file_fails_the_export() {
        let dir = std::env::temp_dir().join(format!("rmclient-export-unreadable-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let id = "33333333-3333-4333-8333-333333333333";
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.metadata")), br#"{"visibleName":"D","type":"DocumentType"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), b"{}").unwrap();
        let page = dir.join(id).join("p.rm");
        std::fs::write(&page, b"x").unwrap();
        // Unreadable: no permissions on Unix; on Windows, held open with no sharing.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&page, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::File::options().read(true).share_mode(0).open(&page).unwrap()
        };
        if std::fs::read(&page).is_ok() {
            // Running as root: permissions do not stop the read, so there is nothing to test.
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        let out = dir.join("D.rmdoc");
        let err = edit::export_rmdoc(&dir, id, &out).unwrap_err();
        let u = err.downcast_ref::<edit::Unreadable>().expect("an Unreadable error");
        assert_eq!(u.0, page);
        assert!(!out.exists() && !dir.join("D.rmdoc.part").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&page, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        #[cfg(windows)]
        drop(held);
        edit::export_rmdoc(&dir, id, &out).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// enumerateUnderLock and loadEntryWithCache: the id is the name up to the first dot with
    /// no UUID check, an unknown type makes no entry, and toInt takes 3.0 but not "3".
    #[test]
    fn the_loader_follows_the_apps_listing() {
        let t = std::env::temp_dir().join(format!("rmlib-load-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let meta = |n: &str, ty: &str, page: &str| std::fs::write(t.join(n), format!(r#"{{"type":"{ty}","visibleName":"x","parent":"","lastOpenedPage":{page}}}"#)).unwrap();
        meta("a.b.metadata", "DocumentType", "1");
        meta("plain.metadata", "DocumentType", "3.0");
        meta("odd.metadata", "Foo", "1");
        meta("str.metadata", "DocumentType", "\"3\"");
        let mut ids: Vec<(String, i64)> = load(&t).into_iter().map(|e| (e.id, e.last_opened_page)).collect();
        ids.sort();
        assert_eq!(ids, vec![("plain".to_string(), 3), ("str".to_string(), 0)], "a.b reads a.metadata, which is missing");
        meta("a.metadata", "DocumentType", "1");
        assert!(load(&t).iter().filter(|e| e.id == "a").count() == 1);
        std::fs::remove_dir_all(&t).ok();
    }

    /// MetadataFile's lastOpenedPage (-1 when absent, toInt when present), Document::
    /// lastOpenedPage (the cPages register for a format 2 document, the metadata for format 1,
    /// at least 0) and progressText's "Page N of M" and "% read" over pageCount - 1.
    #[test]
    fn the_subtext_reads_the_documents_last_opened_page() {
        use serde_json::json;
        assert_eq!(metadata_last_opened_page(None), -1);
        assert_eq!(metadata_last_opened_page(Some(&json!(2.5))), 0);
        assert_eq!(metadata_last_opened_page(Some(&json!(3))), 3);
        let v2 = json!({"formatVersion": 2, "cPages": {"lastOpened": {"timestamp": "1:3", "value": "b"},
            "pages": [{"id": "a", "idx": {"timestamp": "1:1", "value": "ba"}}, {"id": "b", "idx": {"timestamp": "1:2", "value": "bb"}}]}});
        assert_eq!(current_page(&v2, 0), 1, "the register, not lastOpenedPage");
        assert_eq!(current_page(&json!({"formatVersion": 1, "pages": ["a", "b"]}), 1), 1);
        assert_eq!(current_page(&json!({}), -1), 0);
        let mut e = ent("d", "d", Kind::Document, FileType::Notebook, "", 0, false);
        e.current_page = 1;
        assert_eq!(subtext(&[], &e), "Page 2 of 3");
        e.file_type = FileType::Ebook;
        assert_eq!(subtext(&[], &e), "50% read", "1 / (3 - 1)");
        e.current_page = 2;
        assert_eq!(subtext(&[], &e), "100% read");
        e.page_count = 1;
        assert_eq!(subtext(&[], &e), "0% read");
    }

    fn ent(id: &str, name: &str, kind: Kind, ft: FileType, parent: &str, lm: i64, pinned: bool) -> Entry {
        Entry { file_type: ft, page_count: 3, last_opened_page: 0, current_page: 0, id: id.into(), name: name.into(), kind, parent: parent.into(), last_modified: lm, created: 0, last_opened: lm, size_bytes: 0, pinned, tags: Vec::new(), page_tags: Vec::new(), page_ids: Vec::new(), index_thumbnails: true, cover_page_number: -1, locked_by_password: false }
    }

    #[test]
    fn created_imported_and_cloned_documents_get_a_local_file() {
        // document-open.md 7: markCreated's override FUN_140662320 writes `<id>.local`.
        let dir = std::env::temp_dir().join(format!("rmclient-local-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let local = |id: &str| String::from_utf8(std::fs::read(dir.join(format!("{id}.local"))).unwrap()).unwrap();
        let (n, _) = edit::create_notebook(&dir, "", "N", -1, [1; 16]).unwrap();
        assert_eq!(local(&n), "{\n    \"contentFormatVersion\": 2\n}\n");
        // A clone takes the source's version; the source's own `.local` is not copied.
        std::fs::write(dir.join(format!("{n}.local")), b"{\"contentFormatVersion\": 7, \"x\": 1}").unwrap();
        let k = edit::clone(&dir, &load(&dir), &n, "").unwrap();
        assert_eq!(local(&k), "{\n    \"contentFormatVersion\": 2\n}\n");
        // Folders get none.
        let f = edit::create_collection(&dir, "", "F").unwrap();
        assert!(!dir.join(format!("{f}.local")).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pdf_import_writes_what_the_app_writes() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let dir = std::env::temp_dir().join(format!("rmclient-pdfimport-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let src = dir.join("in/My notes.v2.pdf");
        std::fs::write(&src, crate::pdf::tests::square_pdf()).unwrap();
        let lib = dir.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let id = edit::import_pdf(&lib, &src, "", "", "").unwrap();
        let read = |x: &str| serde_json::from_slice::<Value>(&std::fs::read(lib.join(format!("{id}{x}"))).unwrap()).unwrap();
        assert_eq!(std::fs::read(lib.join(format!("{id}.pdf"))).unwrap(), std::fs::read(&src).unwrap(), "copied byte for byte");
        let m = read(".metadata");
        assert_eq!(read(".local"), serde_json::json!({"contentFormatVersion": 1}));
        assert_eq!(m["visibleName"], "My notes.v2");
        assert_eq!((m["source"].as_str(), m["new"].as_bool(), m["lastOpened"].as_str()), (Some(""), Some(false), Some("0")));
        let c = read(".content");
        assert_eq!(c["formatVersion"], 1);
        assert_eq!((c["pageCount"].as_i64(), c["originalPageCount"].as_i64()), (Some(1), Some(1)));
        assert_eq!(c["redirectionPageMap"], serde_json::json!([0]));
        assert_eq!(c["orientation"], "portrait");
        assert_eq!((c["textAlignment"].as_str(), c["zoomMode"].as_str(), c["customZoomCenterY"].as_i64()), (Some("justify"), Some("bestFit"), Some(936)));
        assert!(c.get("cPages").is_none() && c.get("lockedByPassword").is_none());
        assert!(c["sizeInBytes"].as_str().unwrap().parse::<i64>().unwrap() > 0);
        let pid = c["pages"][0].as_str().unwrap();
        assert_eq!(std::fs::read(lib.join(format!("{id}.pagedata"))).unwrap(), b"\n");
        assert!(lib.join(format!("{id}.thumbnails/{pid}.png")).exists());
        assert!(!lib.join(&id).exists(), "no page folder");
        // A wrong-password PDF is kept, locked, with no pages or thumbnail until unlocked.
        let locked = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf");
        let lid = edit::import_pdf(&lib, Path::new(locked), "", "", "").unwrap();
        let c = serde_json::from_slice::<Value>(&std::fs::read(lib.join(format!("{lid}.content"))).unwrap()).unwrap();
        assert_eq!(c["lockedByPassword"], true);
        assert!(c.get("pages").is_none());
        assert_eq!((c["originalPageCount"].as_i64(), c["pageCount"].as_i64()), (Some(-1), Some(0)));
        assert_eq!(c["redirectionPageMap"], serde_json::json!([]));
        assert!(!lib.join(format!("{lid}.thumbnails")).exists());
        edit::set_pdf_pages(&lib, &lid, 1).unwrap();
        let e = load(&lib).into_iter().find(|e| e.id == lid).unwrap();
        assert!(e.locked_by_password && e.page_ids.len() == 1);
        // Anything else that pdfium cannot read leaves nothing behind.
        let bad = dir.join("in/bad.pdf");
        std::fs::write(&bad, b"not a pdf").unwrap();
        let before = std::fs::read_dir(&lib).unwrap().count();
        assert!(edit::import_pdf(&lib, &bad, "", "", "").is_err());
        assert_eq!(std::fs::read_dir(&lib).unwrap().count(), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_epub_import_writes_what_the_app_writes() {
        if crate::text::resources_dir().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rmclient-epubimport-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let lib = dir.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let src = dir.join("in/book.file.epub");
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(std::fs::File::create(&src).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            let para = "<p>Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor.</p>".repeat(80);
            for (n, b) in [
                ("mimetype", "application/epub+zip".to_string()),
                ("META-INF/container.xml", r#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#.to_string()),
                ("content.opf", r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>The Title</dc:title><dc:creator>A</dc:creator><dc:creator>B</dc:creator><dc:date>2001-02-03</dc:date><dc:language>en</dc:language></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#.to_string()),
                ("c.xhtml", format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{para}</body></html>"#)),
            ] {
                z.start_file(n, o).unwrap();
                z.write_all(b.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let id = edit::import_epub(&lib, &src, "", "", "").unwrap();
        let read = |x: &str| serde_json::from_slice::<Value>(&std::fs::read(lib.join(format!("{id}{x}"))).unwrap()).unwrap();
        assert_eq!(std::fs::read(lib.join(format!("{id}.epub"))).unwrap(), std::fs::read(&src).unwrap());
        assert_eq!(read(".metadata")["visibleName"], "The Title");
        let c = read(".content");
        assert_eq!(c["fileType"], "epub");
        assert_eq!(c["documentMetadata"], serde_json::json!({"title": "The Title", "authors": ["A", "B"], "publicationDate": "2001-02-03", "language": "en"}));
        let index = crate::epub::index::Index::read(&std::fs::read(lib.join(format!("{id}.epubindex"))).unwrap(), (1404.0, 1872.0)).unwrap();
        let n = index.page_count();
        assert!(n > 1);
        assert_eq!((c["pageCount"].as_i64(), c["originalPageCount"].as_i64()), (Some(n as i64), Some(n as i64)));
        assert_eq!(std::fs::read(lib.join(format!("{id}.pagedata"))).unwrap().len(), n as usize);
        // No cover, so page 0's thumbnail is the page drawn at 384 x 512 (the direct branch),
        // text and all.
        let p0 = c["pages"][0].as_str().unwrap();
        let (w, h, px) = crate::thumbs::load(&crate::thumbs::folder(&lib, &id).join(format!("{p0}.png"))).unwrap();
        assert_eq!((w, h), (384, 512));
        assert!(px.chunks(4).filter(|p| p[0] < 128).count() > 1000);
        assert!(!crate::thumbs::folder(&lib, &id).join("cover.png").exists());
        // The import's thumbnail made the worker's EPubRenderer inside the crash guard
        // (docload), which leaves no marker.
        assert!(crate::epub::pages::has_renderer(&lib, &id));
        assert!(!lib.join(format!("{id}.pdf.temp")).exists());
        // The viewer's tile path: page 0 has source page 0, and a tile drawn 7 px further right
        // holds the same pixels 7 px over.
        let d = crate::scene::Doc::open(&lib, &id);
        assert_eq!(d.source_index(0), Some(0));
        let (page, err) = d.page(0);
        assert!(err.is_none() && page.epub.is_some());
        let tile = |dx: f64| {
            let mut c = crate::ink::Canvas::new(400, 300, 0xffffffff);
            page.draw(&mut c, crate::ink::Xform { m11: 0.5, m22: 0.5, dx, dy: -40.0 }).unwrap();
            c
        };
        let (a, b) = (tile(351.0), tile(358.0));
        assert!(a.px.iter().filter(|&&v| v & 0xff < 128).count() > 500);
        assert!((0..300).all(|y| (0..393).all(|x| a.px[y * 400 + x] == b.px[y * 400 + x + 7])));
        // A zip that is not a book leaves nothing behind.
        let bad = dir.join("in/bad.epub");
        std::fs::write(&bad, b"not a zip").unwrap();
        let before = std::fs::read_dir(&lib).unwrap().count();
        assert!(edit::import_epub(&lib, &bad, "", "", "").is_err());
        assert_eq!(std::fs::read_dir(&lib).unwrap().count(), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn locked_by_password_is_a_presence_test() {
        let dir = std::env::temp_dir().join(format!("rmclient-locked-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
        for id in [a, b] {
            std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"D","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        }
        // The key's presence locks, even as false (setContentMetadata).
        std::fs::write(dir.join(format!("{a}.content")), r#"{"fileType":"pdf","lockedByPassword":false}"#).unwrap();
        std::fs::write(dir.join(format!("{b}.content")), r#"{"fileType":"pdf"}"#).unwrap();
        let es = load(&dir);
        let get = |es: &[Entry], id: &str| es.iter().find(|e| e.id == id).unwrap().clone();
        assert!(get(&es, a).locked_by_password);
        assert!(!get(&es, b).locked_by_password);
        assert_eq!(subtext(&es, &get(&es, a)), "Password protected PDF");
        // A failed password load stores the flag; lastModified is left alone.
        edit::set_locked_by_password(&dir, b).unwrap();
        let c: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{b}.content"))).unwrap()).unwrap();
        assert_eq!(c["lockedByPassword"], Value::Bool(true));
        assert_eq!(c["fileType"], "pdf");
        assert!(get(&load(&dir), b).locked_by_password);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn moves_names_and_sizes_follow_the_app() {
        let dir = std::env::temp_dir().join(format!("rmclient-traced-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        let f = "22222222-2222-4222-8222-222222222222";
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"D","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{f}.metadata")), r#"{"visibleName":"F","type":"CollectionType","parent":"","lastModified":"1"}"#).unwrap();
        let lm = || serde_json::from_slice::<Value>(&std::fs::read(dir.join(format!("{id}.metadata"))).unwrap()).unwrap()["lastModified"].as_str().unwrap().to_owned();
        edit::move_entry(&dir, id, "").unwrap();
        assert_eq!(lm(), "1", "same parent: no bump");
        edit::move_entry(&dir, id, f).unwrap();
        assert_ne!(lm(), "1", "new parent: bumped");

        // No page tags and none given: nothing written, no bump.
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"D","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"pages":["a"]}"#).unwrap();
        edit::set_page_tags(&dir, id, &[0], &[], &[]).unwrap();
        assert_eq!(lm(), "1");

        // No sizeInBytes: the files on disk (content 15 + metadata + page 4).
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}/p.rm")), b"page").unwrap();
        let meta_len = std::fs::metadata(dir.join(format!("{id}.metadata"))).unwrap().len() as i64;
        let e = load(&dir).into_iter().find(|e| e.id == id).unwrap();
        assert_eq!(e.size_bytes, 15 + meta_len + 4);

        // validUniqueFilePath: the app's character set, then (1), (2).
        let p = edit::unique_file_path(&dir, "Notes v1.2: a/b", "rmdoc");
        assert_eq!(p.file_name().unwrap(), "Notes v1_2_ a_b.rmdoc");
        std::fs::write(&p, b"").unwrap();
        assert_eq!(edit::unique_file_path(&dir, "Notes v1.2: a/b", "rmdoc").file_name().unwrap(), "Notes v1_2_ a_b (1).rmdoc");

        // FUN_1403bb390: name + ".rmdoc" under 255 UTF-16 units is kept; at 255 the name is cut
        // to 249, and a " (1)" candidate is cut against its own suffix, to 245.
        let n = |len: usize| "a".repeat(len);
        let name = |p: std::path::PathBuf| p.file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(name(edit::unique_file_path(&dir, &n(248), "rmdoc")), format!("{}.rmdoc", n(248)));
        let first = edit::unique_file_path(&dir, &n(300), "rmdoc");
        assert_eq!(name(first.clone()), format!("{}.rmdoc", n(249)));
        std::fs::write(&first, b"").unwrap();
        assert_eq!(name(edit::unique_file_path(&dir, &n(300), "rmdoc")), format!("{} (1).rmdoc", n(245)));
        let wide = "\u{1F600}".repeat(130);
        assert_eq!(name(edit::unique_file_path(&dir, &wide, "")).encode_utf16().count(), 254);
        assert_eq!(edit::qstring_left("ab\u{1F600}c", 3), "ab");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn page_tags_merge_per_page() {
        let dir = std::env::temp_dir().join(format!("rmclient-pagetags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"D","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(
            dir.join(format!("{id}.content")),
            r#"{"pages":["a","b"],"pageTags":[{"name":"Old","pageId":"a","timestamp":1},{"name":"Keep","pageId":"a","timestamp":2},{"name":"X","pageId":"b","timestamp":3}]}"#,
        )
        .unwrap();
        edit::set_page_tags(&dir, id, &[0], &["New".into()], &["Keep".into()]).unwrap();
        let c: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.content"))).unwrap()).unwrap();
        let mut got: Vec<(String, String)> = content_page_tags(&c).into_iter().map(|(p, n, _)| (p, n)).collect();
        got.sort();
        let want: Vec<(String, String)> = [("a", "Keep"), ("a", "New"), ("b", "X")].iter().map(|(p, n)| (p.to_string(), n.to_string())).collect();
        assert_eq!(got, want, "Old dropped, Keep kept, New added, page b untouched");
        edit::set_last_opened_page(&dir, id, 1).unwrap();
        let m: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.metadata"))).unwrap()).unwrap();
        assert_eq!(m["lastOpenedPage"], 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tags_view_models() {
        let c: Value = serde_json::from_str(
            r#"{"cPages":{"pages":[
                {"id":"p2","idx":{"timestamp":"1:2","value":"bb"}},
                {"id":"gone","idx":{"timestamp":"1:2","value":"ab"},"deleted":{"timestamp":"1:3","value":1}},
                {"id":"p1","idx":{"timestamp":"1:2","value":"ba"}}]},
              "pageTags":[{"name":"Work","pageId":"p2","timestamp":5},{"name":"Todo","pageId":"p2","timestamp":9},
                          {"name":"Work","pageId":"gone","timestamp":7}]}"#,
        )
        .unwrap();
        assert_eq!(page_ids(&c), ["p1", "p2"], "by idx, deleted left out");
        let mut d = ent("d", "Doc", Kind::Document, FileType::Notebook, "", 3, false);
        d.page_tags = content_page_tags(&c);
        d.page_ids = page_ids(&c);
        d.tags = vec![("Work".into(), 1)];
        let mut f = ent("f", "Folder", Kind::Collection, FileType::Undefined, "", 0, false);
        f.tags = vec![("Old".into(), 0)];
        let all = vec![d, f];
        // Every non-empty group, a page id missing from the list as -1; tags in name order.
        assert_eq!(
            tagged_pages(&all),
            [
                TaggedPage { doc: "d".into(), title: "Doc".into(), page: -1, tags: vec!["Work".into()], timestamp: 7 },
                TaggedPage { doc: "d".into(), title: "Doc".into(), page: 1, tags: vec!["Todo".into(), "Work".into()], timestamp: 9 },
            ]
        );
        // Newest timestamp per name; ties by name descending, case-sensitive; nested trash out.
        assert_eq!(tag_labels(&all), ["Todo", "Work", "Old"]);
        let base = all.clone();
        let mut all = all;
        let mut g = ent("g", "In trash", Kind::Collection, FileType::Undefined, TRASH_ID, 0, false);
        g.tags = vec![("Gone".into(), 99)];
        let mut h = ent("h", "Nested", Kind::Document, FileType::Notebook, "g", 0, false);
        h.tags = vec![("Gone2".into(), 99)];
        let mut k = ent("k", "Tie", Kind::Document, FileType::Notebook, "", 0, false);
        k.tags = vec![("a".into(), 9), ("B".into(), 9)];
        all.extend([g, h, k]);
        assert_eq!(tag_labels(&all), ["a", "Todo", "B", "Work", "Old"]);
        assert!(trashed(&all, &all[2]) && trashed(&all, &all[3]) && !trashed(&all, &all[0]));
        let all = base;
        let ids = |v: Vec<&Entry>| v.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(tagged(&all, filter::TAGS | filter::DOCUMENTS, &[])), ["d"]);
        assert_eq!(ids(tagged(&all, filter::TAGS | filter::DOCUMENTS, &["Work".into(), "Todo".into()])), Vec::<String>::new(), "AND: the document lacks Todo");
        assert_eq!(ids(tagged(&all, filter::TAGS | filter::COLLECTIONS, &[])), ["f"]);
        // The document's own tagLabels(false, []): page tags only (not its entry tag "Work" at
        // 1, which would lose to the page tag's 7 anyway), the gone page's included, newest
        // first. tagsForPage by index, names ascending.
        let mut d = all[0].clone();
        d.page_tags.push(("p1".into(), "Alpha".into(), 3));
        d.tags = vec![("Entry".into(), 100)];
        assert_eq!(document_page_tag_labels(&d), ["Todo", "Work", "Alpha"]);
        assert_eq!(tags_for_page(&d, 1), ["Todo", "Work"]);
        assert_eq!(tags_for_page(&d, 0), ["Alpha"]);
        assert!(tags_for_page(&d, 2).is_empty());
    }

    #[test]
    fn sort_orders_follow_the_comparator_table() {
        let mk = |id: &str, name: &str, kind, lm, created, opened, pages, size| Entry {
            last_opened: opened,
            page_count: pages,
            size_bytes: size,
            created,
            ..ent(id, name, kind, FileType::Notebook, "", lm, false)
        };
        let all = vec![
            mk("a", "Doc 10", Kind::Document, 30, 1, 5, 2, 900),
            mk("b", "doc 2", Kind::Document, 20, 3, 50, 9, 100),
            mk("c", "Doc 1", Kind::Document, 10, 3, 40, 5, 500),
            mk("f", "Zed", Kind::Collection, 0, 0, 0, 0, 0),
        ];
        let order = |o| view(&all, "", filter::DOCUMENTS | filter::COLLECTIONS, false, o).iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(",");
        assert_eq!(order(SortOrder::LastModifiedDate), "f,a,b,c");
        assert_eq!(order(SortOrder::Size), "f,b,c,a", "page count, largest first");
        assert_eq!(order(SortOrder::Alphabetically), "f,c,b,a", "lowercase, numeric");
        assert_eq!(order(SortOrder::RecentlyOpenedDate), "f,b,c,a");
        assert_eq!(order(SortOrder::FileSize), "f,a,c,b");
        assert_eq!(order(SortOrder::DateCreated), "f,b,c,a", "ties by lastModified");
        assert_eq!(SortOrder::from_i64(5), SortOrder::DateCreated);
        assert_eq!(SortOrder::from_i64(9), SortOrder::LastModifiedDate);
        assert_eq!(SortOrder::LastModifiedDate.label(true), "Date removed");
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
        assert_eq!(ids(view(&all, "", DOCUMENTS, false, SortOrder::default())), "p,n", "newest first; folders are the other model's");
        assert_eq!(ids(view(&all, "", COLLECTIONS, false, SortOrder::default())), "f2,f10", "numeric names");
        assert_eq!(ids(view(&all, "", PDFS, true, SortOrder::default())), "p,q", "PDFs everywhere under root");
        assert_eq!(ids(view(&all, "", PINNED | DOCUMENTS, true, SortOrder::default())), "p");
        assert_eq!(ids(view(&all, "", PINNED | COLLECTIONS, true, SortOrder::default())), "f2");
        assert_eq!(ids(view(&all, TRASH_ID, DOCUMENTS, false, SortOrder::default())), "t");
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
        assert_eq!(pc(r#"{"pageCount":0,"cPages":{"pages":[1,2,3]}}"#), 1, "cPages never counts");
        assert_eq!(pc(r#"{"cPages":{"pages":[1,2,3]}}"#), 0);
        let ids = |v: &str| page_ids(&serde_json::from_str(v).unwrap());
        assert_eq!(ids(r#"{"cPages":{"pages":[]},"pages":["a"]}"#), ["a"], "an empty PageMap falls back to the v1 list");
        assert_eq!(ids(r#"{"cPages":{"pages":[{"id":"x","idx":{"value":"ba"},"deleted":{"value":1}}]},"pages":["a"]}"#), Vec::<String>::new(), "a PageMap of deleted pages still wins");
        assert_eq!(pc(r#"{"pages":["a","b"]}"#), 2);
        assert_eq!(pc("{}"), 0);
    }

    #[test]
    fn edits() {
        // The library sits in its own folder: the bundle import works beside it.
        let base = std::env::temp_dir().join(format!("rmclient-edit-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let a = edit::create_collection(&dir, "", "A").unwrap();
        let b = edit::create_collection(&dir, &a, "B").unwrap();
        let odd = edit::create_collection(&dir, "nope", "C").unwrap();
        let files: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(files.len(), 3, "only .metadata: {files:?}");
        let m = |id: &str| serde_json::from_slice::<Value>(&std::fs::read(dir.join(format!("{id}.metadata"))).unwrap()).unwrap();
        assert_eq!(m(&b)["parent"], a.as_str());
        assert_eq!(m(&odd)["parent"], "");
        assert_eq!(m(&a)["type"], "CollectionType");
        assert!(std::fs::read_to_string(dir.join(format!("{a}.metadata"))).unwrap().starts_with("{\n    \"createdTime\""));

        // Rename and pin bump lastModified only on a change.
        let mut v = m(&a);
        v["lastModified"] = "1".into();
        v["somethingElse"] = 7.into();
        std::fs::write(dir.join(format!("{a}.metadata")), v.to_string()).unwrap();
        assert!(!edit::rename(&dir, &a, "A").unwrap());
        assert_eq!(m(&a)["lastModified"], "1");
        assert!(edit::rename(&dir, &a, "Renamed").unwrap());
        assert_ne!(m(&a)["lastModified"], "1");
        assert_eq!(m(&a)["somethingElse"], 7, "unknown keys kept");
        assert!(edit::set_pinned(&dir, &a, true).unwrap());

        // No moving a folder into itself or below.
        assert!(edit::move_entry(&dir, &a, &b).is_err());
        assert!(edit::move_entry(&dir, &a, &a).is_err());
        edit::move_entry(&dir, &b, "").unwrap();
        edit::trash(&dir, std::slice::from_ref(&a)).unwrap();
        assert_eq!(m(&a)["parent"], TRASH_ID);
        edit::restore(&dir, std::slice::from_ref(&a)).unwrap();
        assert_eq!(m(&a)["parent"], "");

        // Delete only from the trash, folders with their contents, leaving tombstones.
        edit::move_entry(&dir, &b, &a).unwrap();
        std::fs::create_dir_all(dir.join(&b)).unwrap();
        std::fs::write(dir.join(format!("{b}/p.rm")), b"x").unwrap();
        let all = load(&dir);
        assert_eq!(edit::delete(&dir, &all, std::slice::from_ref(&a)).unwrap(), 0, "not in trash");
        edit::trash(&dir, std::slice::from_ref(&a)).unwrap();
        std::fs::create_dir_all(dir.join(format!("{b}.highlights"))).unwrap();
        std::fs::write(dir.join(format!("{b}.highlights/p.json")), b"{}").unwrap();
        // Copy and paste: "X copy", unique, files copied, fresh metadata in the target.
        let doc = uuid::Uuid::new_v4().to_string();
        std::fs::write(dir.join(format!("{doc}.metadata")), br#"{"type":"DocumentType","visibleName":"Notes","parent":"","pinned":true,"lastModified":"1","tags":["x"]}"#).unwrap();
        std::fs::write(dir.join(format!("{doc}.content")), b"{}").unwrap();
        std::fs::create_dir_all(dir.join(&doc)).unwrap();
        std::fs::write(dir.join(format!("{doc}/p1.rm")), b"page").unwrap();
        std::fs::write(dir.join(format!("{doc}.tombstone")), b"").unwrap();
        let c1 = edit::clone(&dir, &load(&dir), &doc, &odd).unwrap();
        let c2 = edit::clone(&dir, &load(&dir), &doc, &odd).unwrap();
        let all = load(&dir);
        let get = |id: &str| all.iter().find(|e| e.id == id).unwrap().clone();
        assert_eq!((get(&c1).name, get(&c1).parent.clone(), get(&c1).pinned), ("Notes copy".into(), odd.clone(), false));
        assert_eq!(get(&c2).name, "Notes copy 2");
        assert_eq!(std::fs::read(dir.join(format!("{c1}/p1.rm"))).unwrap(), b"page");
        assert!(dir.join(format!("{c1}.content")).exists() && !dir.join(format!("{c1}.tombstone")).exists());
        assert!(!std::fs::read_to_string(dir.join(format!("{c1}.metadata"))).unwrap().contains("tags"));
        assert!(edit::clone(&dir, &all, &odd, "").is_err(), "folders cannot be copied");

        // .rmdoc import: a name climbing out of the bundle fails the whole bundle, leaving
        // nothing in the library; without it the bundle's document comes in under a new id, its
        // own name, in the target.
        let bundle = base.join("t.rmdoc");
        let bid = "11111111-1111-4111-8111-111111111111";
        let write_bundle = |evil: bool| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&bundle).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            let mut files = vec![(format!("{bid}.content"), &b"{}"[..]), (format!("{bid}.metadata"), br#"{"visibleName":"Bundled","parent":"elsewhere"}"#), (format!("{bid}/p.rm"), b"rm")];
            if evil {
                files.push(("../evil".into(), b"x"));
            }
            for (n, b) in files {
                z.start_file(n, o).unwrap();
                std::io::Write::write_all(&mut z, b).unwrap();
            }
            z.finish().unwrap();
        };
        write_bundle(true);
        let before = load(&dir).len();
        let err = edit::import_rmdoc(&dir, &bundle, &odd).unwrap_err().to_string();
        assert!(err.starts_with("Incorrect archive file ") && err.contains("Parent directory reference found: "), "{err}");
        assert_eq!(load(&dir).len(), before);
        assert!(!base.join("evil").exists() && !base.join("remarkable-imports").exists());
        write_bundle(false);
        let im = edit::import_rmdoc(&dir, &bundle, &odd).unwrap();
        let e = load(&dir).into_iter().find(|e| e.id == im).unwrap();
        assert_eq!((e.name.as_str(), e.parent.as_str()), ("Bundled", odd.as_str()));
        assert_eq!(std::fs::read(dir.join(format!("{im}/p.rm"))).unwrap(), b"rm");
        assert!(!base.join("remarkable-imports").exists(), "removed after success");
        std::fs::remove_file(&bundle).unwrap();

        // Export as an .rmdoc and back: the same files, no thumbnails.
        std::fs::create_dir_all(dir.join(format!("{im}.thumbnails"))).unwrap();
        std::fs::write(dir.join(format!("{im}.thumbnails/p.png")), b"t").unwrap();
        let out = base.join("out.rmdoc");
        edit::export_rmdoc(&dir, &im, &out).unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_owned()).collect();
        names.sort();
        assert_eq!(names, [format!("{im}.content"), format!("{im}.metadata"), format!("{im}/p.rm")]);
        let back = edit::import_rmdoc(&dir, &out, "").unwrap();
        assert_eq!(std::fs::read(dir.join(format!("{back}/p.rm"))).unwrap(), b"rm");
        std::fs::remove_file(&out).unwrap();
        assert!(edit::export_rmdoc(&dir, &odd, &out).is_err(), "a folder has no .content");
        assert!(!out.exists() && !out.with_extension("rmdoc.part").exists());

        // Tags: added with a timestamp, kept by keepTags, dropped otherwise.
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        edit::set_entry_tags(&dir, &c1, &s(&["Work", "Home"]), &[]).unwrap();
        let ts = load(&dir).into_iter().find(|e| e.id == c1).unwrap().tags;
        assert_eq!(ts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["Work", "Home"]);
        assert!(ts[0].1 > 1_600_000_000_000);
        std::fs::write(dir.join(format!("{c1}.content")), br#"{"fileType":"notebook","tags":[{"name":"Old","timestamp":5},{"name":"Work","timestamp":7},{"name":"Gone","timestamp":9}]}"#).unwrap();
        edit::set_entry_tags(&dir, &c1, &s(&["Work", "New"]), &s(&["Old"])).unwrap();
        let c = std::fs::read_to_string(dir.join(format!("{c1}.content"))).unwrap();
        let v: Value = serde_json::from_str(&c).unwrap();
        assert_eq!(v["fileType"], "notebook", "other keys kept");
        let ts = content_tags(&v);
        assert_eq!(&ts[..2], &[("Old".to_string(), 5), ("Work".to_string(), 7)]);
        assert_eq!(ts.len(), 3);
        assert_eq!(tag_labels(&load(&dir))[0], "New", "newest first");

        // A batch keeps going past an id it cannot move.
        edit::trash(&dir, &["missing".to_string(), odd.clone()]).unwrap();
        edit::restore(&dir, std::slice::from_ref(&odd)).unwrap();
        // Nested under a trashed folder counts as in the trash.
        let all = load(&dir);
        assert_eq!(edit::delete(&dir, &all, std::slice::from_ref(&b)).unwrap(), 1);
        assert!(!dir.join(format!("{b}.highlights")).exists(), "<id>.<x>/ directories go too");
        let all = load(&dir);
        assert_eq!(edit::empty_trash(&dir, &all).unwrap(), 1);
        for id in [&a, &b] {
            assert!(!dir.join(format!("{id}.metadata")).exists());
            assert!(dir.join(format!("{id}.tombstone")).exists());
        }
        assert!(!dir.join(&b).exists());
        assert!(dir.join(format!("{odd}.metadata")).exists());
        std::fs::remove_dir_all(&base).ok();
    }

    /// The bundle import's whole-bundle failures and document pick, and the export's order,
    /// modes and times (docs/traces/bundle.md 1 and 2). The zip crate reads the export as an
    /// independent reader.
    #[test]
    fn bundles_follow_the_app() {
        use crate::epub::kzip;
        let base = std::env::temp_dir().join(format!("rmclient-bundle-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        std::fs::create_dir_all(&dir).unwrap();
        let bundle = base.join("b.rmdoc");
        let import = |z: Vec<u8>| {
            std::fs::write(&bundle, z).unwrap();
            edit::import_rmdoc(&dir, &bundle, "").map_err(|e| e.to_string())
        };
        // Any stem names the document; entries outside it are unpacked and unused.
        let id = import(kzip::tests::zip(&[(b"foo.content", b"{}", 0), (b"foo.metadata", br#"{"visibleName":"Foo"}"#, 8), (b"foo/p.rm", b"rm", 8), (b"other.txt", b"x", 0)])).unwrap();
        assert_eq!(load(&dir).iter().find(|e| e.id == id).unwrap().name, "Foo");
        assert_eq!(std::fs::read(dir.join(format!("{id}/p.rm"))).unwrap(), b"rm");
        // A .metadata only inside a folder is no document.
        assert_eq!(import(kzip::tests::zip(&[(b"x/foo.metadata", b"{}", 0)])).unwrap_err(), "bundle doesn't contain an rM Document..");
        // A zip64 end record ahead of the end record fails the read.
        let mut z = kzip::tests::zip(&[(b"foo.metadata", b"{}", 0)]);
        let at = z.len() - 22;
        z.splice(at..at, b"PK\x06\x06".iter().copied().chain([0; 52]));
        assert!(import(z).unwrap_err().starts_with("Could not open bundle "));
        // An unsupported method anywhere fails the unpack.
        assert!(import(kzip::tests::zip(&[(b"foo.metadata", b"{}", 0), (b"junk.bin", b"x", 12)])).unwrap_err().starts_with("Failed to unpack "));
        // A file or folder name Windows cannot create fails the unpack as copyTo does there.
        for bad in [&b"foo/a:b.rm"[..], b"foo/con.rm", b"NUL", b"foo/p.rm.", b"foo/p.rm ", b"foo\\p.rm", b"COM1.txt", b"x?y", b"bad|dir/p.rm", b"lpt\xc2\xb9"] {
            let r = import(kzip::tests::zip(&[(b"foo.metadata", br#"{"visibleName":"Foo"}"#, 0), (bad, b"x", 0)]));
            assert!(r.as_ref().is_err_and(|e| e.starts_with("Failed to unpack ")), "{}: {r:?}", String::from_utf8_lossy(bad));
        }
        // UX-FIX: a member whose bytes do not match its CRC fails the unpack (the app imports it).
        let mut z = kzip::tests::zip(&[(b"foo.metadata", br#"{"visibleName":"Foo"}"#, 0), (b"foo/p.rm", b"page-bytes", 0)]);
        let at = z.windows(10).position(|w| w == b"page-bytes").unwrap();
        z[at] ^= 1;
        assert!(import(z).unwrap_err().starts_with("Failed to unpack "));
        assert_eq!(load(&dir).len(), 1, "nothing imported");
        // Names Windows does take: the import goes through.
        let ok = import(kzip::tests::zip(&[(b"foo.metadata", br#"{"visibleName":"Ok"}"#, 0), (b"foo/console.rm", b"x", 0), (b"foo/a.b c.rm", b"x", 0), (b"COM10", b"x", 0)])).unwrap();
        assert!(dir.join(format!("{ok}/console.rm")).exists());
        edit::trash(&dir, std::slice::from_ref(&ok)).unwrap();
        edit::delete(&dir, &load(&dir), &[ok]).unwrap();
        // A document that does not load: the import folder stays until the next import.
        assert!(import(kzip::tests::zip(&[(b"foo.metadata", b"not json", 0)])).unwrap_err().starts_with("Failed to load import "));
        assert!(base.join("remarkable-imports/foo.metadata").exists());
        assert_eq!(load(&dir).len(), 1);

        // Export: the in-memory three (0100644, now), then the files, dotfiles included (not
        // hidden on Windows), in the NTFS-like order, each `.rm` followed by its page images,
        // each file with its own time and a Windows mode; other files in a page folder stay out.
        let doc = "22222222-2222-4222-8222-222222222222";
        std::fs::write(dir.join(format!("{doc}.metadata")), br#"{"visibleName":"D","type":"DocumentType"}"#).unwrap();
        std::fs::write(dir.join(format!("{doc}.content")), b"{}").unwrap();
        std::fs::write(dir.join(format!("{doc}.pagedata")), b"\n").unwrap();
        std::fs::write(dir.join(format!("{doc}.pdf")), b"%PDF").unwrap();
        std::fs::create_dir_all(dir.join(format!("{doc}/a"))).unwrap();
        for n in [".hidden", "B.rm", "a.rm", "_x.rm", "c.json", "a/i.PNG", "a/.h.png", "a/n.txt"] {
            std::fs::write(dir.join(format!("{doc}/{n}")), n).unwrap();
        }
        let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_001);
        std::fs::File::options().write(true).open(dir.join(format!("{doc}/a.rm"))).unwrap().set_modified(t).unwrap();
        let ro = dir.join(format!("{doc}/B.rm"));
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();
        let today = || kzip::dos_time(std::time::SystemTime::now()).1;
        let before = today();
        let out = base.join("D.rmdoc");
        edit::export_rmdoc(&dir, doc, &out).unwrap();
        let after = today();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let got: Vec<(String, Option<u32>)> = (0..z.len()).map(|i| z.by_index(i).map(|f| (f.name().to_owned(), f.unix_mode())).unwrap()).collect();
        let want: Vec<(String, Option<u32>)> = [
            (format!("{doc}.metadata"), 0o100644),
            (format!("{doc}.content"), 0o100644),
            (format!("{doc}.pagedata"), 0o100644),
            (format!("{doc}.pdf"), 0o100666),
            (format!("{doc}/.hidden"), 0o100666),
            (format!("{doc}/a.rm"), 0o100666),
            (format!("{doc}/a/.h.png"), 0o100666),
            (format!("{doc}/a/i.PNG"), 0o100666),
            (format!("{doc}/B.rm"), 0o100444),
            (format!("{doc}/c.json"), 0o100666),
            (format!("{doc}/_x.rm"), 0o100666),
        ]
        .into_iter()
        .map(|(n, m)| (n, Some(m)))
        .collect();
        assert_eq!(got, want);
        for i in 0..z.len() {
            assert_eq!(z.by_index(i).unwrap().compression(), zip::CompressionMethod::Deflated);
        }
        assert!([before, after].contains(&z.by_index(0).unwrap().last_modified().unwrap().datepart()), "in-memory entries take now");
        // a.rm carries its own modification time, in local time.
        let (y, mo, d, h, mi, sec) = crate::epub::kzip::local_time(1_700_000_001);
        let m = z.by_index(5).unwrap().last_modified().unwrap();
        let fields = (m.year() as i32, m.month() as i32, m.day() as i32, m.hour() as i32, m.minute() as i32, m.second() as i32);
        assert_eq!(fields, (y, mo, d, h, mi, sec & !1));
        // Every entry reads back through the zip crate, CRC checked, as its source.
        for i in 3..z.len() {
            let mut f = z.by_index(i).unwrap();
            let mut got = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut got).unwrap();
            assert_eq!(got, std::fs::read(dir.join(f.name())).unwrap(), "{}", f.name());
        }
        let mut f = z.by_index(0).unwrap();
        let mut got = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut got).unwrap();
        assert_eq!(got, std::fs::read(dir.join(format!("{doc}.metadata"))).unwrap());
        drop(f);
        // No UTF-8 flag, no descriptor: the first local header's flags are 0.
        let raw = std::fs::read(&out).unwrap();
        assert_eq!(&raw[6..8], [0, 0]);
        // And it comes back in.
        let back = edit::import_rmdoc(&dir, &out, "").unwrap();
        assert_eq!(std::fs::read(dir.join(format!("{back}/_x.rm"))).unwrap(), b"_x.rm");
        std::fs::remove_dir_all(&base).ok();
    }
}
