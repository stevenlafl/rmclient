//! The `.content` conflict merge, as the desktop app does it (docs/app/content-merge.md:
//! crdtconflictresolver.cpp, pagemap.cpp, entrytag_merge.cpp in 3.29.0.1804).

use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// What the resolver decided (SyncConflict::Choice, applied by processSyncConflict).
#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    /// Choice 0: no resolution (for .content, neither side's page list matches the page files
    /// on disk). Sync leaves the server's copy as `<file>.remote` and uploads ours next run.
    Unresolved,
    /// Choice 1: keep our file.
    Ours,
    /// Choice 2: take their file.
    Theirs,
    /// Choice 3: the merged file, written over ours.
    Merged(Vec<u8>),
}

/// The choice the conflict carries before the resolver runs. Sync sets Theirs
/// (onEntryUpdate FUN_140135fe0 at 1401362b6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Ours,
    Theirs,
}

/// resolveContent (FUN_140101db0). `folder` is the document's page folder, `<library>/<id>`;
/// `<library>/<id>.pagedata` beside it gives the templates when a side needs converting.
pub fn resolve(ours: &[u8], theirs: &[u8], folder: &Path, preset: Preset) -> Resolution {
    let fallback = match preset {
        Preset::Ours => Resolution::Ours,
        Preset::Theirs => Resolution::Theirs,
    };
    let (Some(mut o), Some(mut t)) = (object(ours), object(theirs)) else { return fallback };
    if o.is_empty() || t.is_empty() {
        return fallback;
    }
    let (vo, vt) = (format_version(&o), format_version(&t));
    if vo != 2 && vt != 2 {
        log::warn!("Only version 2 is supported for crdt resolution our={vo} their={vt}");
        return fallback;
    }
    // FUN_140100cf0: both sides read the local .pagedata (their `.content.remote` loses 15
    // characters, our `.content` 8, then `.pagedata` is appended), at most 10 MiB
    // (FUN_1403c2af0: a larger file reads as empty, logging "file '{}' is too large").
    if vo != 2 || vt != 2 {
        let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let pagedata = folder.with_file_name(format!("{name}.pagedata"));
        let text = std::fs::read(&pagedata).ok().filter(|b| b.len() <= 0xa0_0000).unwrap_or_default();
        let templates = templates(&String::from_utf8_lossy(&text));
        if vo != 2 {
            convert(&mut o, &templates);
            log::info!("Converted our .content to v2 {}", folder.display());
        }
        if vt != 2 {
            convert(&mut t, &templates);
            log::info!("Converted their .content to v2 {}", folder.display());
        }
    }
    // matchContentsAgainstFS (FUN_140101a70), skipped for pdf and epub (FUN_140101c60).
    let pdf_epub = |m: &Map<String, Value>| matches!(m.get("fileType").and_then(Value::as_str), Some("pdf" | "epub"));
    if !pdf_epub(&o) && !pdf_epub(&t) {
        match (matches_filesystem(&o, folder), matches_filesystem(&t, folder)) {
            (false, true) => return Resolution::Theirs,
            (true, false) => return Resolution::Ours,
            (false, false) => {
                log::warn!("Neither pagemap matches the files in {}", folder.display());
                return Resolution::Unresolved;
            }
            (true, true) => {}
        }
    }
    let mut pm = PageMap::new();
    pm.load(o.get("cPages"));
    pm.load(t.get("cPages"));
    let mut out = match preset {
        Preset::Ours => o.clone(),
        Preset::Theirs => t.clone(),
    };
    out.insert("cPages".into(), pm.to_json());
    if o.contains_key("tags") || t.contains_key("tags") {
        let m = merged_tags(read_tags(o.get("tags"), false), read_tags(t.get("tags"), false), false);
        out.insert("tags".into(), tags_json(&m));
    }
    if o.contains_key("pageTags") || t.contains_key("pageTags") {
        let m = merged_page_tags(read_tags(o.get("pageTags"), true), read_tags(t.get("pageTags"), true));
        out.insert("pageTags".into(), tags_json(&m));
    }
    Resolution::Merged(qt_json(&Value::Object(out)))
}

fn object(b: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice::<Value>(b) {
        Ok(Value::Object(m)) => Some(m),
        // QJsonDocument::object() of anything else is an empty object.
        _ => Some(Map::new()),
    }
}

/// contentMatchesFilesystem (FUN_140101000): every page that is not deleted has its `.rm`.
/// A missing document folder counts as a match.
fn matches_filesystem(c: &Map<String, Value>, folder: &Path) -> bool {
    if !folder.is_dir() {
        log::warn!("{} does not exist, not matching pages against it", folder.display());
        return true;
    }
    let mut pm = PageMap::new();
    pm.load(c.get("cPages"));
    for id in pm.live() {
        if !folder.join(format!("{id}.rm")).exists() {
            log::info!("content references page {id} which does not exist in {}", folder.display());
            return false;
        }
    }
    true
}

/// FUN_1406cefc0(c, 1): 1 when the key is missing, and anything below 1 counts as 1.
/// QJsonValue::toInt gives 0 for a non-integer.
/// A document's pages in display order, as the viewer opens them: the page id and its `redir`
/// register when set (the source PDF or EPUB page; -1 for an inserted page). Format 1 content
/// goes through the in-memory conversion first, with `pagedata` as the template lines.
pub fn pages(content: &[u8], pagedata: &str) -> Vec<(String, Option<i64>)> {
    let mut c = object(content).unwrap_or_default();
    if format_version(&c) < 2 {
        convert(&mut c, &templates(pagedata));
    }
    let mut pm = PageMap::new();
    pm.load(c.get("cPages"));
    pm.live()
        .into_iter()
        .map(|id| {
            let r = &pm.pages[id].redir;
            (id.to_string(), (r.ts != Id::default()).then_some(r.value))
        })
        .collect()
}

/// Each page's `template` register, in the order of `pages` ("" when absent, which draws
/// nothing; templates.md section 1.1).
pub fn page_templates(content: &[u8], pagedata: &str) -> Vec<String> {
    let mut c = object(content).unwrap_or_default();
    if format_version(&c) < 2 {
        convert(&mut c, &templates(pagedata));
    }
    let mut pm = PageMap::new();
    pm.load(c.get("cPages"));
    pm.live().into_iter().map(|id| pm.pages[id].template.value.clone()).collect()
}

/// The cPages `lastOpened` page's index as Document::lastOpenedPage (FUN_140660ca0) reads it,
/// or None when the Document's PageMap holds no page, deleted ones included (FUN_14065fdb0:
/// its id map's size at +0x1f0). A format 1 `.content` loads into an empty PageMap
/// (setContentMetadata), so it gives None too. With pages: -1 when the register's 48-bit
/// counter is 0 (FUN_1408714d0), else the register's page's index among the live pages, -1
/// when it is not one of them (FUN_140871630, FUN_140870ad0).
pub fn last_opened_index(c: &Value) -> Option<i64> {
    let o = c.as_object()?;
    if format_version(o) < 2 {
        return None;
    }
    let mut pm = PageMap::new();
    pm.load(o.get("cPages"));
    if pm.pages.is_empty() {
        return None;
    }
    if pm.last_opened.ts.counter & 0xffff_ffff_ffff == 0 {
        return Some(-1);
    }
    Some(pm.live().iter().position(|p| *p == pm.last_opened.value).map_or(-1, |i| i as i64))
}

fn format_version(c: &Map<String, Value>) -> i64 {
    c.get("formatVersion").map_or(1, |v| json_int(v).max(1))
}

/// The `.pagedata` lines, trimmed, up to the first empty one (FUN_140100cf0).
fn templates(text: &str) -> Vec<String> {
    text.split('\n').map(str::trim).take_while(|l| !l.is_empty()).map(String::from).collect()
}

/// The v1 to v2 conversion (FUN_1406cd640, PageMap::initializePages FUN_140871670). The pages
/// are inserted in order by default author 1 (FUN_140a95f20 on the FUN_140a96db0 table), the
/// only entry of the new table, each appended with the next idx after the previous page's.
fn convert(c: &mut Map<String, Value>, templates: &[String]) {
    let ids: Vec<String> = match c.get("pages") {
        Some(Value::Array(a)) => a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect(),
        _ => Vec::new(),
    };
    // FUN_1406cf100, FUN_1406cf450, FUN_1406cf9f0: the map is read only when both keys are
    // there, and dropped whole when the count is below 1 or an entry is below -1 or not
    // below the count.
    let (map, original) = if c.contains_key("redirectionPageMap") && c.contains_key("originalPageCount") {
        let count = c.get("originalPageCount").map_or(0, json_int);
        let raw: Vec<i64> = match c.get("redirectionPageMap") {
            Some(Value::Array(a)) => a.iter().map(json_int).collect(),
            _ => Vec::new(),
        };
        let ok = count >= 1 && raw.iter().all(|r| *r >= -1 && *r < count);
        if !ok {
            log::warn!("Invalid redirection map for originalPageCount {count} - rejecting");
        }
        (if ok { raw } else { Vec::new() }, count)
    } else {
        (Vec::new(), -1)
    };
    let using_map = !map.is_empty() && original >= 0;
    let map_fits = !map.is_empty() && map.len() == ids.len();
    if !map.is_empty() && !map_fits {
        log::warn!("Inconsistent pagemap vs redirection map count ({} vs {})", ids.len(), map.len());
    }
    if templates.len() != ids.len() {
        log::warn!("Inconsistent pagemap vs templatemap count ({} vs {})", ids.len(), templates.len());
    }
    let mut pm = PageMap::new();
    pm.authors.insert(parse_uuid(DEFAULT_AUTHORS[0]).unwrap(), 1);
    pm.authors.last = 1;
    // FUN_140871670 sets `original` once (counter 1); insertPage's mode 0 (FUN_1408715d0) bumps
    // each page register it wrote, so those end at counter 2.
    let ts = |counter| Id { author: 1, counter };
    if original > 0 {
        pm.original = Reg { ts: ts(1), value: original };
    }
    let mut last = String::from("a");
    for (i, id) in ids.iter().enumerate() {
        if pm.pages.contains_key(id) {
            continue;
        }
        let idx = idx_after(&last);
        let mut page = Page { idx: Reg { ts: ts(2), value: idx.clone() }, ..Page::default() };
        let template = templates.get(i).cloned().unwrap_or_else(|| "Blank".into());
        page.template = Reg { ts: ts(2), value: template };
        let redir = if !using_map { -1 } else if map_fits { map[i] } else { i as i64 };
        if redir != -1 {
            page.redir = Reg { ts: ts(2), value: redir };
        }
        pm.pages.insert(id.clone(), page);
        last = idx;
    }
    c.insert("cPages".into(), pm.to_json());
    c.insert("formatVersion".into(), 2.into());
    c.insert("pageCount".into(), pm.pages.len().into());
    for k in ["originalPageCount", "redirectionPageMap", "pages"] {
        c.remove(k);
    }
}

/// QJsonValue::toInt(0): a number that is a whole value in int range, else 0.
pub(crate) fn json_int(v: &Value) -> i64 {
    let n = as_int(v);
    if i32::try_from(n).is_ok() && v.as_f64().is_some_and(|f| f == n as f64) { n } else { 0 }
}

/// The idx that follows `s` when appending (FUN_140a99620 with fill 'a' and threshold 'n'):
/// add one to the last letter that is not 'z' and reset the rest to 'a' (or append 'a' when
/// all are 'z'); then append 'a' when the result is one letter, or when none of the letters
/// up to the middle is below 'n'.
fn idx_after(s: &str) -> String {
    let mut b = s.as_bytes().to_vec();
    match b.iter().rposition(|c| *c != b'z') {
        Some(p) => {
            b[p] += 1;
            for c in &mut b[p + 1..] {
                *c = b'a';
            }
        }
        None => b.push(b'a'),
    }
    let n = b.len();
    if n == 1 {
        b.push(b'a');
    } else {
        for i in 0..n {
            if b[i] < b'n' {
                break;
            }
            if n / 2 <= i {
                b.push(b'a');
                break;
            }
        }
    }
    String::from_utf8(b).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// CRDT values

/// A CRDT ID: author index << 48 | counter. JSON form "<author>:<counter>" (FUN_1403ee750).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Id {
    author: u16,
    counter: u64,
}

impl Id {
    fn parse(s: &str) -> Id {
        let mut it = s.splitn(2, ':');
        let a = it.next().and_then(|a| a.parse().ok());
        let c = it.next().and_then(|c| c.parse::<u64>().ok());
        match (a, c) {
            (Some(author), Some(counter)) => Id { author, counter: counter & 0xffff_ffff_ffff },
            _ => Id::default(),
        }
    }
    fn text(&self) -> String {
        format!("{}:{}", self.author, self.counter)
    }
}

/// A last-writer-wins register: `{"timestamp": "<id>", "value": <value>}`.
#[derive(Debug, Clone, PartialEq, Default)]
struct Reg<T> {
    ts: Id,
    value: T,
}

const ZERO: [u8; 16] = [0; 16];

/// The twenty authors the app assumes for a file with no `uuids` (FUN_140a96db0), indexes 1-20.
pub(crate) const DEFAULT_AUTHORS: [&str; 20] = [
    "03d838ed-7925-4b6a-bf45-6ba222c966bd",
    "0b5566fc-d546-4486-ab8f-305380c6e362",
    "237c507b-4dda-4ed1-9b3d-8a67edff7017",
    "4d63ac2b-b8e5-4911-8f3d-2d2b4e18171c",
    "5292d52a-85f6-4540-92a7-9b5f9d66d224",
    "6890290d-0038-47e8-8f93-5569e8e15d1d",
    "6d4e69c1-c82c-4d12-8897-5f94999f3593",
    "6dff705b-bb8d-4dd7-ae35-d8c2cd374b8a",
    "72ca7f9d-832c-4854-8b5b-1291bbcd2724",
    "7542aed1-05af-4e31-94c1-c4a96a9b9769",
    "7b9dd5a6-4d20-44ba-8a69-2b2af1494830",
    "7ef62d4c-cc20-4afe-b95d-019fcc1b8145",
    "7f1a2b65-fcf7-4fd6-b34c-33c3bbf4bfc9",
    "a4c7ad7d-5d71-4d0c-a07c-6256ac3fe108",
    "b42dd15e-e3c6-4b32-9ef7-a1faf4c47604",
    "c8c26b6b-749f-4721-b6ef-ac8cf5bc5a8c",
    "c9af840f-39b2-48ea-b2e2-d7c02b66575f",
    "d263f57c-e137-4acc-a5eb-409a2dac9a83",
    "e4a45ee1-9300-4e2c-bea8-02f1236580c8",
    "e6027f0d-bc3a-4306-b2f7-47d6a0087bb5",
];

/// The 16 bytes in string order (sscanf "%02x" x16, FUN_140a96a20).
pub(crate) fn parse_uuid(s: &str) -> Option<[u8; 16]> {
    let h: String = s.chars().filter(|c| *c != '-').collect();
    if h.len() != 32 || s.len() != 36 {
        return None;
    }
    let mut u = [0u8; 16];
    for (i, b) in u.iter_mut().enumerate() {
        *b = u8::from_str_radix(h.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(u)
}

fn uuid_text(u: &[u8; 16]) -> String {
    let h = hex::encode(u);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// The author table: an MSVC std::unordered_map keyed by UUID (FNV-1a over the 16 bytes), whose
/// list order is the order `uuids` is written in (FUN_140a976f0); see `msvc_insert`.
#[derive(Debug, Clone)]
struct Authors {
    list: Vec<([u8; 16], u16)>,
    buckets: usize,
    last: u16,
}

pub(crate) fn fnv1a(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ *x as u64).wrapping_mul(0x100_0000_01b3))
}

impl Authors {
    fn new() -> Authors {
        Authors { list: Vec::new(), buckets: 8, last: 0 }
    }

    #[cfg(test)]
    fn bucket(&self, u: &[u8; 16]) -> u64 {
        fnv1a(u) & (self.buckets as u64 - 1)
    }

    fn index(&self, u: &[u8; 16]) -> Option<u16> {
        self.list.iter().find(|e| e.0 == *u).map(|e| e.1)
    }

    fn uuid(&self, i: u16) -> [u8; 16] {
        if i == 0 {
            return ZERO;
        }
        self.list.iter().find(|e| e.1 == i).map_or(ZERO, |e| e.0)
    }

    fn insert(&mut self, u: [u8; 16], i: u16) {
        msvc_insert(&mut self.list, &mut self.buckets, (u, i), |e| fnv1a(&e.0));
    }
}

/// Insert into an MSVC std::unordered_map's list (max load factor 1.0, 8 buckets to start),
/// keeping the list order its iterators walk. A new node goes before the first node of its
/// bucket, or last if the bucket is empty (FUN_140a94d00, FUN_14092ab60). When the size would
/// pass the bucket count, the table grows (x8 below 512 buckets, else to the size, a power of
/// two) and _Forced_rehash (FUN_140531e50) walks the list: a node whose new bucket is empty
/// stays where it is and takes that bucket; any other is spliced before its bucket's first
/// node. Keys are unique, so no equal-key placement is needed.
pub(crate) fn msvc_insert<T>(list: &mut Vec<T>, buckets: &mut usize, item: T, hash: impl Fn(&T) -> u64) {
    let n = list.len() + 1;
    if n as f32 / *buckets as f32 > 1.0 {
        let want = n.max(8);
        let mut nb = *buckets;
        if nb < want {
            nb = if nb <= 0x1ff && nb * 8 >= want { nb * 8 } else { want };
        }
        *buckets = nb.next_power_of_two();
        let mask = *buckets as u64 - 1;
        let mut out: Vec<T> = Vec::with_capacity(list.len());
        for e in std::mem::take(list) {
            let b = hash(&e) & mask;
            match out.iter().position(|x| hash(x) & mask == b) {
                Some(p) => out.insert(p, e),
                None => out.push(e),
            }
        }
        *list = out;
    }
    let mask = *buckets as u64 - 1;
    let b = hash(&item) & mask;
    match list.iter().position(|e| hash(e) & mask == b) {
        Some(p) => list.insert(p, item),
        None => list.push(item),
    }
}

impl Authors {
    /// Merge a file's table into this one (FUN_140a973a0) and return the index map. The file's
    /// indexes are walked in ascending order: the zero UUID maps to 0, a known UUID to our index,
    /// a new one to our last index plus one.
    fn merge(&mut self, theirs: &BTreeMap<u16, [u8; 16]>) -> HashMap<u16, u16> {
        let mut map = HashMap::new();
        for (i, u) in theirs {
            let ours = if *u == ZERO {
                0
            } else if let Some(o) = self.index(u) {
                o
            } else {
                self.last = self.last.wrapping_add(1);
                self.insert(*u, self.last);
                self.last
            };
            map.insert(*i, ours);
        }
        map
    }
}

// ---------------------------------------------------------------------------------------------
// PageMap

#[derive(Debug, Clone, Default)]
struct Page {
    idx: Reg<String>,
    deleted: Reg<bool>,
    redir: Reg<i64>,
    template: Reg<String>,
    vscroll: Reg<f64>,
    scroll_time: Reg<String>,
    modifed: i64,
    extra: Map<String, Value>,
}

#[derive(Debug, Clone)]
struct PageMap {
    authors: Authors,
    pages: BTreeMap<String, Page>,
    original: Reg<i64>,
    last_opened: Reg<String>,
    extra: Map<String, Value>,
}

fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn as_int(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)).unwrap_or(0)
}

impl PageMap {
    fn new() -> PageMap {
        // FUN_1400ff340: `original` starts at -1.
        PageMap {
            authors: Authors::new(),
            pages: BTreeMap::new(),
            original: Reg { ts: Id::default(), value: -1 },
            last_opened: Reg::default(),
            extra: Map::new(),
        }
    }

    /// FUN_140a985b0: the incoming value replaces the stored one unless its counter is lower,
    /// or the counters are equal and the stored author's UUID sorts lower.
    fn wins(&self, stored: Id, incoming: Id) -> bool {
        if incoming.counter != stored.counter {
            return incoming.counter > stored.counter;
        }
        self.authors.uuid(stored.author) >= self.authors.uuid(incoming.author)
    }

    fn set<T>(&self, stored: &mut Reg<T>, incoming: Option<Reg<T>>) {
        if let Some(r) = incoming {
            if self.wins(stored.ts, r.ts) {
                *stored = r;
            }
        }
    }

    /// PageMap::loadJson (FUN_140872fb0): loading a second file is the merge.
    fn load(&mut self, c: Option<&Value>) {
        let Some(c) = c.and_then(Value::as_object) else { return };
        let mut table = BTreeMap::new();
        for e in c.get("uuids").and_then(Value::as_array).into_iter().flatten() {
            let u = e.get("first").and_then(Value::as_str).and_then(parse_uuid);
            let i = e.get("second").and_then(Value::as_u64);
            if let (Some(u), Some(i)) = (u, i) {
                table.insert(i as u16, u);
            }
        }
        if table.is_empty() {
            for (n, s) in DEFAULT_AUTHORS.iter().enumerate() {
                table.insert(n as u16 + 1, parse_uuid(s).unwrap());
            }
        }
        let remap = self.authors.merge(&table);
        // Every register reader (FUN_140866350, FUN_140865f90, FUN_140866710, FUN_140866ad0,
        // FUN_140866e90) takes the value with toObject, so a register that is not an object reads
        // as {}; the timestamp is `timestamp`, else `1`, read with toString (FUN_140864c30); the
        // value is `value`, else `2`. With neither value key ("Missing tag value") the register
        // keeps its start value, still with the timestamp read, and the merge compare runs.
        let reg = |v: &Value| -> Option<(Id, Option<Value>)> {
            let empty = Map::new();
            let o = v.as_object().unwrap_or(&empty);
            let mut ts = Id::parse(o.get("timestamp").or_else(|| o.get("1")).and_then(Value::as_str).unwrap_or(""));
            ts.author = remap.get(&ts.author).copied().unwrap_or(0);
            let value = o.get("value").or_else(|| o.get("2")).cloned();
            if value.is_none() {
                log::warn!("Missing tag value");
            }
            Some((ts, value))
        };
        // toString: non-strings give "".
        let string = |v: &Value| reg(v).map(|(ts, v)| Reg { ts, value: v.as_ref().and_then(Value::as_str).unwrap_or("").to_string() });
        // toInt(0) (FUN_140865cb0): a whole number in int32 range, else 0.
        let int = |v: &Value, start: i64| reg(v).map(|(ts, v)| Reg { ts, value: v.as_ref().map_or(start, json_int) });
        for (k, v) in c {
            match k.as_str() {
                "uuids" => {}
                "pages" => {
                    for p in v.as_array().into_iter().flatten() {
                        let Some(p) = p.as_object() else { continue };
                        let Some(id) = p.get("id").and_then(Value::as_str) else {
                            log::warn!("Couldn't find id in json object");
                            continue;
                        };
                        let mut page = self.pages.remove(id).unwrap_or_default();
                        for (pk, pv) in p {
                            match pk.as_str() {
                                "id" => {}
                                "idx" => {
                                    let r = string(pv).map(|mut r| {
                                        r.value = repair_idx(id, r.value);
                                        r
                                    });
                                    self.set(&mut page.idx, r);
                                }
                                "deleted" => {
                                    // FUN_140867bc0: toInt(0) != 0, so JSON `true` reads as not deleted.
                                    let r = reg(pv).map(|(ts, v)| Reg { ts, value: v.as_ref().is_some_and(|v| json_int(v) != 0) });
                                    self.set(&mut page.deleted, r);
                                }
                                "redir" => self.set(&mut page.redir, int(pv, 0)),
                                "template" => self.set(&mut page.template, string(pv)),
                                "verticalScroll" => {
                                    let r = reg(pv).map(|(ts, v)| Reg { ts, value: v.as_ref().and_then(Value::as_f64).unwrap_or(0.0) });
                                    self.set(&mut page.vscroll, r);
                                }
                                "scrollTime" => self.set(&mut page.scroll_time, string(pv)),
                                "modifed" => {
                                    let m = pv.as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                                    page.modifed = page.modifed.max(m);
                                }
                                _ => {
                                    log::info!("Unknown page json key={pk}");
                                    page.extra.insert(pk.clone(), pv.clone());
                                }
                            }
                        }
                        self.pages.insert(id.to_string(), page);
                    }
                }
                "original" => {
                    let r = int(v, -1);
                    let mut o = std::mem::take(&mut self.original);
                    self.set(&mut o, r);
                    self.original = o;
                }
                "lastOpened" => {
                    let r = string(v);
                    let mut o = std::mem::take(&mut self.last_opened);
                    self.set(&mut o, r);
                    self.last_opened = o;
                }
                "deleted" => log::info!("depricated json key={k}"),
                _ => {
                    log::info!("Unknown json key={k}");
                    self.extra.insert(k.clone(), v.clone());
                }
            }
        }
    }

    /// The pages that are not deleted, in order (comparator FUN_14052ef90): by idx, then by the
    /// UUID of the idx timestamp's author, then by page id.
    fn live(&self) -> Vec<&str> {
        let mut v: Vec<(&String, &Page)> = self.pages.iter().filter(|(_, p)| !p.deleted.value).collect();
        v.sort_by(|a, b| {
            a.1.idx
                .value
                .as_bytes()
                .cmp(b.1.idx.value.as_bytes())
                .then_with(|| self.authors.uuid(a.1.idx.ts.author).cmp(&self.authors.uuid(b.1.idx.ts.author)))
                .then_with(|| utf16_cmp(a.0, b.0))
        });
        v.into_iter().map(|(id, _)| id.as_str()).collect()
    }

    /// FUN_140877e60.
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        let uuids: Vec<Value> = self
            .authors
            .list
            .iter()
            .map(|(u, i)| serde_json::json!({"first": uuid_text(u), "second": *i}))
            .collect();
        m.insert("uuids".into(), Value::Array(uuids));
        let mut ids: Vec<&str> = self.live();
        let mut gone: Vec<&str> = self.pages.iter().filter(|(_, p)| p.deleted.value).map(|(id, _)| id.as_str()).collect();
        gone.sort_by(|a, b| utf16_cmp(a, b));
        ids.extend(gone);
        let pages: Vec<Value> = ids.iter().map(|id| page_json(id, &self.pages[*id])).collect();
        m.insert("pages".into(), Value::Array(pages));
        m.insert("original".into(), reg_json(self.original.ts, self.original.value.into()));
        m.insert("lastOpened".into(), reg_json(self.last_opened.ts, self.last_opened.value.clone().into()));
        for (k, v) in &self.extra {
            m.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(m)
    }
}

/// FUN_140a9a110 and FUN_140a99820: idx is lowercase a to z; anything else keeps only those
/// letters, or becomes "a".
fn repair_idx(page: &str, idx: String) -> String {
    if idx.bytes().all(|b| b.is_ascii_lowercase()) {
        return idx;
    }
    let fixed: String = idx.chars().filter(|c| c.is_ascii_lowercase()).collect();
    let fixed = if fixed.is_empty() { "a".to_string() } else { fixed };
    log::warn!("Page {page} has invalid index {idx} - changed to: {fixed}");
    fixed
}

fn reg_json(ts: Id, value: Value) -> Value {
    serde_json::json!({"timestamp": ts.text(), "value": value})
}

/// FUN_140877a70: id and idx always; other registers only once written (non-zero counter).
fn page_json(id: &str, p: &Page) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), id.into());
    m.insert("idx".into(), reg_json(p.idx.ts, p.idx.value.clone().into()));
    if p.deleted.ts.counter != 0 {
        m.insert("deleted".into(), reg_json(p.deleted.ts, (p.deleted.value as i64).into()));
    }
    if p.redir.ts.counter != 0 {
        m.insert("redir".into(), reg_json(p.redir.ts, p.redir.value.into()));
    }
    if p.template.ts.counter != 0 {
        m.insert("template".into(), reg_json(p.template.ts, p.template.value.clone().into()));
    }
    if p.vscroll.ts.counter != 0 {
        m.insert("verticalScroll".into(), reg_json(p.vscroll.ts, float(p.vscroll.value)));
    }
    if p.scroll_time.ts.counter != 0 {
        m.insert("scrollTime".into(), reg_json(p.scroll_time.ts, p.scroll_time.value.clone().into()));
    }
    if p.modifed > 0 {
        m.insert("modifed".into(), p.modifed.to_string().into());
    }
    for (k, v) in &p.extra {
        m.entry(k.clone()).or_insert_with(|| v.clone());
    }
    Value::Object(m)
}

/// A JSON double, kept a double even when it is whole (QJsonValue(double)).
fn float(f: f64) -> Value {
    serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number)
}

// ---------------------------------------------------------------------------------------------
// Tags (entrytag_merge.cpp)

#[derive(Debug, Clone, PartialEq)]
struct Tag {
    name: String,
    ts: u64,
    page: String,
}

fn read_tags(v: Option<&Value>, page: bool) -> Vec<Tag> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|t| Tag {
            name: t.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            ts: t.get("timestamp").map_or(0, |v| v.as_u64().unwrap_or_else(|| v.as_f64().unwrap_or(0.0) as u64)),
            page: if page { t.get("pageId").and_then(Value::as_str).unwrap_or("").to_string() } else { String::new() },
        })
        .collect()
}

/// FUN_14087b9c0, FUN_140880c10: timestamp is written as a double.
fn tags_json(tags: &[Tag]) -> Value {
    let v = tags
        .iter()
        .map(|t| {
            let mut m = Map::new();
            m.insert("name".into(), t.name.clone().into());
            m.insert("timestamp".into(), float(t.ts as f64));
            if !t.page.is_empty() {
                m.insert("pageId".into(), t.page.clone().into());
            }
            Value::Object(m)
        })
        .collect();
    Value::Array(v)
}

/// Newest first: timestamp descending, then name descending.
fn sort_tags(v: &mut [Tag]) {
    v.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| utf16_cmp(&b.name, &a.name)));
}

fn same_tags(a: &[Tag], b: &[Tag], page: bool) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.ts == y.ts && x.name == y.name && (!page || x.page == y.page))
}

/// mergedTags (FUN_140859820 for entry tags, FUN_14085a670 for one page's tags). `a` is ours.
fn merged_tags(mut a: Vec<Tag>, mut b: Vec<Tag>, page: bool) -> Vec<Tag> {
    if b.is_empty() {
        return a;
    }
    if a.is_empty() {
        return b;
    }
    sort_tags(&mut a);
    sort_tags(&mut b);
    if same_tags(&a, &b, page) {
        return a;
    }
    let mut res = Vec::new();
    let mut common: Option<Tag> = None;
    // Where in b the last tag was taken from; the trim below starts there.
    let mut last = b.len();
    for (xi, x) in a.iter().enumerate() {
        let mut j = 0;
        let mut found = None;
        while j < b.len() {
            if x.ts == b[j].ts && common.is_none() {
                // FUN_140856ff0: a tag both sides hold with this timestamp.
                common = a[xi..]
                    .iter()
                    .take_while(|t| t.ts == x.ts)
                    .find(|t| b[j..].iter().take_while(|u| u.ts == x.ts).any(|u| u.name == t.name))
                    .cloned();
            }
            if b[j].name == x.name {
                found = Some(j);
                break;
            }
            if x.ts < b[j].ts && common.is_none() {
                res.push(b.remove(j));
                last = j;
            } else {
                j += 1;
            }
        }
        match found {
            Some(j) => {
                let y = b.remove(j);
                res.push(if x.ts < y.ts { y } else { x.clone() });
                last = j;
            }
            None if common.is_none() => res.push(x.clone()),
            None => {}
        }
    }
    if let Some(c) = &common {
        if !b.is_empty() {
            let mut i = last.min(b.len());
            while i > 0 && b[i - 1].ts <= c.ts {
                i -= 1;
            }
            b.truncate(i);
        }
    }
    res.extend(b);
    sort_tags(&mut res);
    res
}

/// mergedPageTags (FUN_14085f100): per page id, one side's list or the merge of both.
fn merged_page_tags(a: Vec<Tag>, b: Vec<Tag>) -> Vec<Tag> {
    if b.is_empty() {
        return a;
    }
    if a.is_empty() {
        return b;
    }
    if same_tags(&a, &b, true) {
        return a;
    }
    let group = |v: Vec<Tag>| {
        let mut m: BTreeMap<Vec<u16>, Vec<Tag>> = BTreeMap::new();
        for t in v {
            if t.page.is_empty() {
                log::warn!("missing page id for page tag (discard): {}", t.name);
                continue;
            }
            m.entry(t.page.encode_utf16().collect()).or_default().push(t);
        }
        m
    };
    let (mut ga, mut gb) = (group(a), group(b));
    let keys: BTreeSet<Vec<u16>> = ga.keys().chain(gb.keys()).cloned().collect();
    let mut out = Vec::new();
    for k in keys {
        match (ga.remove(&k), gb.remove(&k)) {
            (Some(x), Some(y)) => out.extend(merged_tags(x, y, true)),
            (Some(x), None) | (None, Some(x)) => out.extend(x),
            (None, None) => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// QJsonDocument::toJson(Indented)

/// The bytes QJsonDocument::toJson(QJsonDocument::Indented) gives for this value: keys sorted
/// (QJsonObject keeps them in UTF-16 order), four-space indent, a newline after the top level.
pub fn qt_json(v: &Value) -> Vec<u8> {
    let mut s = String::new();
    match v {
        Value::Object(_) | Value::Array(_) => {
            value(v, &mut s, 0);
            s.push('\n');
        }
        _ => value(v, &mut s, 0),
    }
    s.into_bytes()
}

fn value(v: &Value, s: &mut String, indent: usize) {
    match v {
        Value::Null => s.push_str("null"),
        Value::Bool(b) => s.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                s.push_str(&i.to_string());
            } else if let (Some(u), true) = (n.as_u64(), n.is_u64()) {
                // Past i64 the Qt parser keeps a double.
                s.push_str(&qt_double(u as f64));
            } else {
                s.push_str(&qt_double(n.as_f64().unwrap_or(0.0)));
            }
        }
        Value::String(t) => {
            s.push('"');
            escape(t, s);
            s.push('"');
        }
        Value::Array(a) => {
            s.push_str("[\n");
            let pad = " ".repeat(4 * (indent + 1));
            for (i, e) in a.iter().enumerate() {
                s.push_str(&pad);
                value(e, s, indent + 1);
                s.push_str(if i + 1 == a.len() { "\n" } else { ",\n" });
            }
            s.push_str(&" ".repeat(4 * indent));
            s.push(']');
        }
        Value::Object(m) => {
            s.push_str("{\n");
            let pad = " ".repeat(4 * (indent + 1));
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_by(|a, b| utf16_cmp(a, b));
            for (i, k) in keys.iter().enumerate() {
                s.push_str(&pad);
                s.push('"');
                escape(k, s);
                s.push_str("\": ");
                value(&m[*k], s, indent + 1);
                s.push_str(if i + 1 == keys.len() { "\n" } else { ",\n" });
            }
            s.push_str(&" ".repeat(4 * indent));
            s.push('}');
        }
    }
}

fn escape(t: &str, s: &mut String) {
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\u{8}' => s.push_str("\\b"),
            '\u{c}' => s.push_str("\\f"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c if (c as u32) < 0x20 => s.push_str(&format!("\\u{:04x}", c as u32)),
            c => s.push(c),
        }
    }
}

/// A double as QJsonDocument::toJson writes it: the shortest round-trip digits, in decimal form
/// for a whole value below 2^63 ('f'), else in whichever of decimal and exponent form is shorter
/// ('g'), exponent padded to two digits. Checked against PyQt6 (scripts/qt-json-oracle.py,
/// tests/data/qtjson/doubles.tsv).
pub fn qt_double(d: f64) -> String {
    if !d.is_finite() {
        return "null".into();
    }
    if d == 0.0 {
        return "0".into();
    }
    let whole = d.fract() == 0.0 && d.abs() < 9_223_372_036_854_775_808.0;
    let e = format!("{:e}", d.abs());
    let (mant, exp) = e.split_once('e').unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let exp: i64 = exp.parse().unwrap();
    let n = digits.len() as i64;
    let digits = even_tie(d.abs(), digits, exp);
    let decpt = exp + 1;
    let dec = if decpt <= 0 {
        format!("0.{}{digits}", "0".repeat((-decpt) as usize))
    } else if decpt >= n {
        format!("{digits}{}", "0".repeat((decpt - n) as usize))
    } else {
        format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
    };
    let dot = if n > 1 { "." } else { "" };
    let sci = format!("{}{dot}{}e{}{:02}", &digits[..1], &digits[1..], if exp < 0 { '-' } else { '+' }, exp.abs());
    // The shorter form, decimal on a tie (QLocaleData::doubleToString's length test).
    let body = if whole || dec.len() <= sci.len() { dec } else { sci };
    let mut out = String::new();
    if d < 0.0 {
        out.push('-');
    }
    out.push_str(&body);
    out
}

/// When the double sits exactly halfway between two shortest candidates, Qt takes the one whose
/// last digit is even (612980825720966.25 gives ...966.2); Rust's shortest form rounds up. The
/// exact decimal expansion ({:.1100e} is exact) shows the tie.
fn even_tie(d: f64, digits: String, exp: i64) -> String {
    let n = digits.len();
    let last = digits.as_bytes()[n - 1] - b'0';
    if last % 2 == 0 {
        return digits;
    }
    let ex = format!("{:.1100e}", d);
    let (m, e) = ex.split_once('e').unwrap();
    if e.parse::<i64>().unwrap() != exp {
        return digits;
    }
    let all: String = m.chars().filter(|c| *c != '.').collect();
    let (head, rest) = all.split_at(n);
    if !(rest.starts_with('5') && rest[1..].bytes().all(|b| b == b'0')) {
        return digits;
    }
    if head == digits {
        // Rust rounded down to an odd digit; the other candidate is one up.
        let mut b = digits.into_bytes();
        b[n - 1] += 1;
        String::from_utf8(b).unwrap()
    } else {
        head.to_string()
    }
}

pub mod edit;
#[cfg(test)]
mod tests;
