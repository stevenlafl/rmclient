//! Page edits on a document's `.content`, as the app's page overview makes them
//! (docs/traces/page-edits.md): the format 1 to 2 upgrade (section 1), insert, delete and move on
//! the cPages list (sections 2 and 3), and the page tag and `lastOpened` writes of the handlers.
//! Every register write here is counter + 1 under our author, index 1.

use super::*;
use anyhow::{Result, bail, ensure};

const OURS: u16 = 1;

/// FUN_140a99620 / FUN_140a98c30's successor: add one to the last letter that is not `z` and set
/// the letters after it to `fill`, or append `fill` when every letter is `z`.
/// QUuid(QStringView) over QString::left(size - 3), as recoverUnmappedPages reads a file
/// name (FUN_140665210; quuid.cpp uuidFromString and _q_uuidFromHex, Qt 6.10): the first 38
/// characters, an optional `{`, then 8-4-4-4-12 hex digits, anything after ignored; the null
/// UUID does not count. Given back as toString(WithoutBraces), lower case.
pub fn qt_uuid_prefix(name: &str) -> Option<String> {
    let u: Vec<u16> = name.encode_utf16().collect();
    let cut = if u.len() >= 3 { &u[..u.len() - 3] } else { &u[..] };
    let mut s: Vec<u8> = cut.iter().take(38).map(|c| u8::try_from(*c).unwrap_or(0)).collect();
    if s.first() == Some(&b'{') {
        s.remove(0);
    }
    let groups = [8, 4, 4, 4, 12];
    let mut out = String::new();
    let mut i = 0;
    for (g, n) in groups.iter().enumerate() {
        if g > 0 {
            if s.get(i) != Some(&b'-') {
                return None;
            }
            out.push('-');
            i += 1;
        }
        for _ in 0..*n {
            let c = *s.get(i)?;
            if !c.is_ascii_hexdigit() {
                return None;
            }
            out.push(c.to_ascii_lowercase() as char);
            i += 1;
        }
    }
    (out.bytes().any(|c| c != b'0' && c != b'-')).then_some(out)
}

fn succ(s: &str, fill: u8) -> String {
    let mut b = s.as_bytes().to_vec();
    match b.iter().rposition(|c| *c != b'z') {
        Some(p) => {
            b[p] += 1;
            for c in &mut b[p + 1..] {
                *c = fill;
            }
        }
        None => b.push(fill),
    }
    String::from_utf8(b).unwrap_or_default()
}

/// FUN_140a99a30: the step taken once per (our author index mod 7) before appending after an
/// item whose idx another author wrote.
fn step_other_author(s: &str) -> String {
    let r = if s.len() == 1 { format!("{s}a") } else { s.to_string() };
    let half = r.len() / 2;
    let t: String = r[..half].bytes().map(|c| c.max(b'n') as char).collect();
    let mut t = succ(&t, b'n');
    if t.len() == 1 {
        t.push('n');
    } else {
        let tb = t.as_bytes().to_vec();
        for (i, c) in tb.iter().enumerate() {
            if *c < b'r' {
                break;
            }
            if i >= tb.len() / 2 {
                t.push('n');
                break;
            }
        }
    }
    t + &r[half..]
}

/// FUN_140a98c30: n keys strictly between lo and hi (content-merge.md, New idx values).
fn between(lo: &str, hi: &str, n: usize) -> Vec<String> {
    let (l, h) = (lo.as_bytes(), hi.as_bytes());
    if l.is_empty() || h.is_empty() {
        return Vec::new();
    }
    let m = l.len().min(h.len());
    match l[..m].cmp(&h[..m]) {
        Ordering::Greater => return Vec::new(),
        Ordering::Equal => {
            if h.len() <= l.len() || h[l.len()..].iter().all(|c| *c == b'a') {
                return Vec::new();
            }
        }
        Ordering::Less => {}
    }
    let at = |s: &[u8], i: usize, d: u8| s.get(i).copied().unwrap_or(d);
    let mut p = Vec::new();
    let mut i = 0;
    while i < h.len() && at(l, i, b'a') == h[i] {
        p.push(h[i]);
        i += 1;
    }
    let (mut a, mut b) = (at(l, i, b'a'), at(h, i, b'z'));
    let mut d: i64 = if p.is_empty() { 0 } else { b as i64 - a as i64 };
    while d >= 0 && d as usize <= n {
        p.push(a);
        i += 1;
        a = at(l, i, b'a');
        b = at(h, i, b'z');
        d = d.max(1) * (b as i64 - a as i64);
    }
    p.push(a);
    let mut out = vec![succ(std::str::from_utf8(&p).unwrap_or("a"), b'a')];
    while out.len() < n {
        let next = succ(out.last().unwrap(), b'a');
        out.push(next);
    }
    out
}

/// FUN_140a99780: byte compare with the shorter string padded with `a`.
fn cmp_padded(x: &str, y: &str) -> Ordering {
    let (a, b) = (x.as_bytes(), y.as_bytes());
    for i in 0..a.len().max(b.len()) {
        let o = a.get(i).copied().unwrap_or(b'a').cmp(&b.get(i).copied().unwrap_or(b'a'));
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// What the edit layer needs from `.metadata` and the entry.
#[derive(Debug, Clone)]
pub struct Doc {
    /// The library authorId (UUIDv5 of the client id in the X.500 namespace, library.md 10).
    pub author: [u8; 16],
    /// `.metadata` lastOpenedPage.
    pub last_opened_page: i64,
}

/// Where the v1 template list comes from when a format 1 document is rebuilt.
enum Templates<'a> {
    Pagedata(&'a str),
    List(&'a [String]),
}

/// A document's `.content` opened for page edits, its cPages held as the app's PageMap.
pub struct Edit {
    c: Map<String, Value>,
    pm: PageMap,
    /// Set when a write happened (the `.content` dirty flag +0x108).
    pub dirty: bool,
    /// Set when the document's tags changed (lastModified = now from setPageTags).
    pub tags_changed: bool,
}

impl Edit {
    /// Load and, for format 1, upgrade (ensureFormat FUN_14065e7e0 with the rebuild of
    /// FUN_14065e890). `pagedata` is the `.pagedata` text, read only for format 1.
    pub fn open(content: &[u8], pagedata: &str, doc: &Doc) -> Result<Edit> {
        Edit::open_with(content, Templates::Pagedata(pagedata), doc)
    }

    /// A document built in memory (createDocument, docs/traces/new-notebook.md 2): its v1
    /// template list holds `templates` as given (empty strings for a new notebook's page), not
    /// the `.pagedata` loader's lines padded with Blank.
    pub fn open_created(content: &[u8], templates: &[String], doc: &Doc) -> Result<Edit> {
        Edit::open_with(content, Templates::List(templates), doc)
    }

    fn open_with(content: &[u8], templates: Templates, doc: &Doc) -> Result<Edit> {
        let c = object(content).unwrap_or_default();
        // FUN_1406cefc0 turns a missing or bad value into 1; setContentMetadata keeps the rest.
        let v = c.get("formatVersion").map_or(1, |v| json_int(v).max(1).min(i64::MAX));
        if v > 2 {
            log::warn!("Unsupported format change: {v}->2");
            bail!("unable to ensure correct format version");
        }
        let mut pm = PageMap::new();
        pm.authors.insert(doc.author, OURS);
        pm.authors.last = OURS;
        let mut e = Edit { c, pm, dirty: false, tags_changed: false };
        if v == 2 {
            e.pm.load(e.c.get("cPages"));
        } else {
            log::info!("Updating format version to: 2");
            e.rebuild(templates, doc.last_opened_page);
            e.c.insert("formatVersion".into(), 2.into());
            e.dirty = true;
        }
        Ok(e)
    }

    fn ts(&self, prev: Id) -> Id {
        Id { author: OURS, counter: (prev.counter & 0xffff_ffff_ffff) + 1 }
    }

    /// FUN_14065e890's rebuild (page-edits.md 1.1): the v1 lists into a new PageMap.
    fn rebuild(&mut self, given: Templates, last_opened_page: i64) {
        let c = &self.c;
        let ids: Vec<String> = match c.get("pages") {
            Some(Value::Array(a)) => a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect(),
            _ => Vec::new(),
        };
        let file_type = c.get("fileType").and_then(Value::as_str).unwrap_or("notebook");
        let notebook = !matches!(file_type, "pdf" | "epub");
        let page_count = c.get("pageCount").map_or(ids.len() as i64, json_int).max(0) as usize;
        // setContentMetadata: both keys or neither; a map that is not the page count is dropped
        // and the count goes back to -1; a notebook's map is always cleared. The value checks
        // are the loader's (FUN_1406cf100 and the two after it, as in `convert`).
        let (mut map, mut original) = (Vec::new(), -1i64);
        if c.contains_key("redirectionPageMap") && c.contains_key("originalPageCount") {
            let count = c.get("originalPageCount").map_or(0, json_int);
            let raw: Vec<i64> = match c.get("redirectionPageMap") {
                Some(Value::Array(a)) => a.iter().map(json_int).collect(),
                _ => Vec::new(),
            };
            if count >= 1 && raw.iter().all(|r| *r >= -1 && *r < count) {
                (map, original) = (raw, count);
            }
            if !map.is_empty() && map.len() != ids.len() {
                log::warn!("Redirected exists and differs in size from pagemap!");
                (map, original) = (Vec::new(), -1);
            }
        }
        if notebook {
            map.clear();
        }
        // The .pagedata loader FUN_140661df0: lines trimmed, up to the first empty one or
        // pageCount, then padded to pageCount with the last line, or Blank.
        let mut templates: Vec<String> = Vec::new();
        match given {
            Templates::Pagedata(pagedata) => {
                for l in pagedata.split('\n').map(str::trim) {
                    if l.is_empty() || templates.len() >= page_count {
                        break;
                    }
                    templates.push(l.to_string());
                }
                let pad = templates.last().cloned().unwrap_or_else(|| "Blank".into());
                while templates.len() < page_count {
                    templates.push(pad.clone());
                }
            }
            Templates::List(l) => templates = l.to_vec(),
        }
        // initializePages FUN_140871670.
        if !notebook && original < 0 {
            original = ids.len() as i64;
        }
        if original > 0 {
            self.pm.original = Reg { ts: Id { author: OURS, counter: 1 }, value: original };
        }
        for (i, id) in ids.iter().enumerate() {
            if self.pm.pages.contains_key(id) {
                continue;
            }
            let template = templates.get(i).cloned().unwrap_or_else(|| "Blank".into());
            let redir = if notebook { -1 } else if map.len() == ids.len() { map[i] } else { i as i64 };
            let n = self.pm.live().len();
            self.insert(n, id, &template, redir);
        }
        // FUN_140876db0.
        let live = self.live();
        if last_opened_page >= 0 && (last_opened_page as usize) < live.len() {
            self.pm.last_opened = Reg { ts: Id { author: OURS, counter: 1 }, value: live[last_opened_page as usize].clone() };
        } else {
            log::warn!("Invalid last page={last_opened_page} size={}", live.len());
        }
        for k in ["pages", "redirectionPageMap", "originalPageCount"] {
            self.c.remove(k);
        }
    }

    pub fn live(&self) -> Vec<String> {
        self.pm.live().into_iter().map(String::from).collect()
    }

    pub fn template(&self, id: &str) -> String {
        self.pm.pages.get(id).map(|p| p.template.value.clone()).unwrap_or_default()
    }

    /// The page's `redir`, -1 when unset.
    pub fn redir(&self, id: &str) -> i64 {
        self.pm.pages.get(id).filter(|p| p.redir.ts.counter != 0).map_or(-1, |p| p.redir.value)
    }

    /// The keys FUN_14086fa20 makes for `n` items placed after `bound`, the idx of the live
    /// item `prev` (None at position 0, bound `a`), and before `next`'s idx (None at the end).
    fn keys(&self, prev: Option<&str>, next: Option<&str>, n: usize) -> Result<Vec<String>> {
        let bound = prev.map_or("a".to_string(), |id| self.pm.pages[id].idx.value.clone());
        if let Some(next) = next {
            let hi = &self.pm.pages[next].idx.value;
            let k = between(&bound, hi, n);
            ensure!(k.len() == n, "no idx between {bound} and {hi}");
            return Ok(k);
        }
        // FUN_140870ba0: stepped (our index mod 7) times after another author's item.
        let mut s = bound;
        if let Some(id) = prev
            && self.pm.pages[id].idx.ts.author != OURS
        {
            for _ in 0..OURS % 7 {
                s = step_other_author(&s);
            }
        }
        let mut out = Vec::new();
        for _ in 0..n {
            s = idx_after(&s);
            out.push(s.clone());
        }
        Ok(out)
    }

    /// insertPage FUN_140871e60 with mode 0, through crdt::List insert FUN_140871970.
    pub fn insert(&mut self, pos: usize, id: &str, template: &str, redir: i64) {
        self.insert_mode(pos, id, template, redir, 0);
    }

    /// insertPage with its mode: 1 (addPage from FUN_14065e890's append branch) skips
    /// FUN_1408715d0's counter bump, any other mode applies it.
    fn insert_mode(&mut self, pos: usize, id: &str, template: &str, redir: i64, mode: u32) {
        let live = self.live();
        let pos = pos.min(live.len());
        let prev = pos.checked_sub(1).map(|p| live[p].as_str());
        let bound = prev.map_or("a".to_string(), |p| self.pm.pages[p].idx.value.clone());
        let follow: Vec<String> = live[pos..]
            .iter()
            .take_while(|id| cmp_padded(&self.pm.pages[*id].idx.value, &bound) != Ordering::Greater)
            .cloned()
            .collect();
        let next = live.get(pos + follow.len()).map(String::as_str);
        let keys = match self.keys(prev, next, follow.len() + 1) {
            Ok(k) => k,
            Err(e) => {
                // Not traced: FUN_14086fa20 with no room. Append keys instead.
                log::warn!("{e:#}");
                self.keys(live.last().map(String::as_str), None, follow.len() + 1).unwrap_or_default()
            }
        };
        let mut page = Page::default();
        page.idx = Reg { ts: Id { author: OURS, counter: 1 }, value: keys[0].clone() };
        if !template.is_empty() {
            page.template = Reg { ts: Id { author: OURS, counter: 1 }, value: template.to_string() };
        }
        if redir != -1 {
            page.redir = Reg { ts: Id { author: OURS, counter: 1 }, value: redir };
        }
        for (f, k) in follow.iter().zip(&keys[1..]) {
            let ts = self.ts(self.pm.pages[f].idx.ts);
            self.pm.pages.get_mut(f).unwrap().idx = Reg { ts, value: k.clone() };
        }
        // FUN_1408715d0: mode 0 adds one to each written register's counter.
        for r in [page.idx.ts.counter != 0, page.redir.ts.counter != 0, page.template.ts.counter != 0]
            .into_iter()
            .zip(0..)
            .filter(|_| mode != 1)
        {
            if r.0 {
                match r.1 {
                    0 => page.idx.ts.counter += 1,
                    1 => page.redir.ts.counter += 1,
                    _ => page.template.ts.counter += 1,
                }
            }
        }
        self.pm.pages.insert(id.to_string(), page);
        self.dirty = true;
    }

    /// recoverUnmappedPages (FUN_140665210, page-edits.md 1.1) over the names of the document
    /// folder's files, then the FUN_14065e890 call loadAuxiliaryData makes after it on a format 2
    /// document. A name counts when QUuid reads a non-null UUID at the start of all but its last
    /// three characters (qt_uuid_prefix). A page the PageMap holds as deleted is un-deleted
    /// (FUN_140570d80: the deleted register's counter plus one); for a notebook, an ID that is
    /// neither in the PageMap nor already taken joins the v1 list. That list then goes into the
    /// PageMap: appended with addPage mode 1 (no template, no redirection) when the PageMap holds
    /// any page, deleted ones included (FUN_14065fdb0), else through the rebuild. Returns whether
    /// anything changed (the caller then stores, requestStoreChangesAndUpload).
    pub fn recover_unmapped(&mut self, names: &[String], doc: &Doc) -> bool {
        let notebook = !matches!(self.c.get("fileType").and_then(Value::as_str), Some("pdf" | "epub"));
        let mut changed = false;
        let mut v1: Vec<String> = Vec::new();
        for n in names {
            let Some(u) = qt_uuid_prefix(n) else { continue };
            if self.pm.pages.get(&u).is_some_and(|p| p.deleted.value) {
                let ts = self.ts(self.pm.pages[&u].deleted.ts);
                self.pm.pages.get_mut(&u).unwrap().deleted = Reg { ts, value: false };
                log::warn!("Found deleted unmapped page file: {n} recovered: true");
                changed = true;
            } else if notebook && !v1.contains(&u) && !self.pm.pages.contains_key(&u) {
                log::warn!("Found unmapped page file {n}");
                v1.push(u);
                changed = true;
            }
        }
        if !v1.is_empty() {
            if self.pm.pages.is_empty() {
                // The rebuild: a new PageMap under the document author, initializePages.
                self.pm = PageMap::new();
                self.pm.authors.insert(doc.author, OURS);
                self.pm.authors.last = OURS;
                self.c.insert("pages".into(), Value::Array(v1.into_iter().map(Value::String).collect()));
                self.rebuild(Templates::List(&[]), doc.last_opened_page);
            } else {
                for u in &v1 {
                    let n = self.pm.live().len();
                    self.insert_mode(n, u, "", -1, 1);
                }
            }
        }
        self.dirty |= changed;
        changed
    }

    /// doDeletePages' PageMap part (FUN_1408704d0 -> FUN_140876ca0): indexes descending, out of
    /// range skipped. Returns the deleted ids in the order deleted.
    pub fn delete(&mut self, indexes: &[usize]) -> Vec<String> {
        let mut ix = indexes.to_vec();
        ix.sort_unstable_by(|a, b| b.cmp(a));
        ix.dedup();
        let mut out = Vec::new();
        for i in ix {
            let live = self.live();
            let Some(id) = live.get(i) else { continue };
            let ts = self.ts(self.pm.pages[id].deleted.ts);
            self.pm.pages.get_mut(id).unwrap().deleted = Reg { ts, value: true };
            out.push(id.clone());
        }
        self.dirty |= !out.is_empty();
        out
    }

    /// crdt::List move FUN_140875020 with the original target position.
    pub fn move_pages(&mut self, indexes: &[usize], target: usize) {
        let live = self.live();
        let mut moved: Vec<usize> = indexes.iter().copied().filter(|i| *i < live.len()).collect();
        moved.sort_unstable();
        moved.dedup();
        if moved.is_empty() {
            return;
        }
        let target = target.min(live.len());
        let prev = target.checked_sub(1).map(|p| live[p].as_str());
        let bound = prev.map_or("a".to_string(), |p| self.pm.pages[p].idx.value.clone());
        let mut collected = Vec::new();
        let mut next = None;
        for (i, id) in live.iter().enumerate().skip(target) {
            if moved.contains(&i) {
                continue;
            }
            if cmp_padded(&self.pm.pages[id].idx.value, &bound) == Ordering::Greater {
                next = Some(id.as_str());
                break;
            }
            collected.push(id.clone());
        }
        let order: Vec<String> = moved.iter().map(|i| live[*i].clone()).chain(collected).collect();
        let keys = match self.keys(prev, next, order.len()) {
            Ok(k) => k,
            Err(e) => {
                log::warn!("{e:#}");
                return;
            }
        };
        for (id, k) in order.iter().zip(keys) {
            let ts = self.ts(self.pm.pages[id].idx.ts);
            self.pm.pages.get_mut(id).unwrap().idx = Reg { ts, value: k };
        }
        self.dirty = true;
    }

    /// The `lastOpened` page index, when it names a live page.
    pub fn last_opened(&self) -> Option<usize> {
        self.live().iter().position(|id| *id == self.pm.last_opened.value)
    }

    /// The merge's rule (FUN_140874970, page-edits.md 2.4): when `lastOpened` named a live page
    /// before the edit and no longer does, it takes the page now at its old index, or 0.
    pub fn fix_last_opened(&mut self, before: Option<usize>) {
        let Some(old) = before else { return };
        if self.last_opened().is_some() {
            return;
        }
        let live = self.live();
        let i = if old < live.len() { old } else { 0 };
        let Some(id) = live.get(i) else { return };
        log::info!("Update last opened page to {i}");
        let ts = self.ts(self.pm.last_opened.ts);
        self.pm.last_opened = Reg { ts, value: id.clone() };
        self.dirty = true;
    }

    /// setCurrentPage FUN_140667db0: clamp; when the page differs from `lastOpened` or from
    /// `.metadata` lastOpenedPage, `lastOpened` = its id. Returns the clamped page and whether
    /// `.metadata` must change.
    pub fn set_current_page(&mut self, page: i64, meta_page: i64) -> (usize, bool) {
        let live = self.live();
        let p = page.clamp(0, live.len().saturating_sub(1) as i64) as usize;
        let changed = self.last_opened() != Some(p) || meta_page != p as i64;
        if changed && let Some(id) = live.get(p) {
            let ts = self.ts(self.pm.last_opened.ts);
            self.pm.last_opened = Reg { ts, value: id.clone() };
            self.dirty = true;
        }
        (p, changed)
    }

    /// The page tags held for `ids` (FUN_14065fa00).
    pub fn page_tags(&self, id: &str) -> Vec<String> {
        read_tags(self.c.get("pageTags"), true).into_iter().filter(|t| t.page == id).map(|t| t.name).collect()
    }

    /// setPageTags(deleted ids, [], []) of the delete handler: their entries leave pageTags.
    pub fn drop_page_tags(&mut self, ids: &[String]) {
        let Some(v) = self.c.get("pageTags") else { return };
        let all = read_tags(Some(v), true);
        let kept: Vec<Tag> = all.iter().filter(|t| !ids.contains(&t.page)).cloned().collect();
        if kept.len() != all.len() {
            self.c.insert("pageTags".into(), tags_json(&kept));
            self.dirty = true;
            self.tags_changed = true;
        }
    }

    /// onCopied: the source page's tag names onto the copy, at `now` (ms).
    pub fn add_page_tags(&mut self, id: &str, names: &[String], now: u64) {
        if names.is_empty() {
            return;
        }
        let mut all = read_tags(self.c.get("pageTags"), true);
        for n in names {
            all.retain(|t| !(t.page == id && t.name == *n));
            all.push(Tag { name: n.clone(), ts: now, page: id.to_string() });
        }
        self.c.insert("pageTags".into(), tags_json(&all));
        self.dirty = true;
        self.tags_changed = true;
    }

    /// PageMap::setModifiedTime (FUN_140876eb0 -> FUN_140876e70, pagemap.cpp): the page's
    /// `modifed` = `ms`, as the Document's pageStored handler sets it after a line store.
    pub fn set_modified(&mut self, id: &str, ms: i64) {
        match self.pm.pages.get_mut(id) {
            Some(p) => {
                p.modifed = ms;
                self.dirty = true;
            }
            None => log::warn!("Unknown page id {id} when setting modified time"),
        }
    }

    /// PageMap template set (FUN_140877730 -> FUN_140876bf0): the page's template register gets
    /// `name` with its own counter + 1. doSetPageTemplate (FUN_14055f380) only calls it when the
    /// name differs; returns whether it did.
    pub fn set_template(&mut self, id: &str, name: &str) -> bool {
        let Some(prev) = self.pm.pages.get(id).map(|p| (p.template.value.clone(), p.template.ts)) else {
            log::warn!("Unknown page id {id} when setting template");
            return false;
        };
        if prev.0 == name {
            return false;
        }
        let ts = self.ts(prev.1);
        self.pm.pages.get_mut(id).unwrap().template = Reg { ts, value: name.to_string() };
        self.dirty = true;
        true
    }

    /// Sets a top-level `.content` key (sizeInBytes at the store).
    pub fn set(&mut self, k: &str, v: Value) {
        self.c.insert(k.into(), v);
    }

    /// The `.content` writer FUN_1406ce210 for format 2 (page-edits.md 1.2).
    pub fn bytes(&self) -> Vec<u8> {
        let mut c = self.c.clone();
        c.insert("cPages".into(), self.pm.to_json());
        c.insert("formatVersion".into(), 2.into());
        c.insert("pageCount".into(), self.pm.live().len().into());
        for k in ["originalPageCount", "redirectionPageMap", "pages"] {
            c.remove(k);
        }
        qt_json(&Value::Object(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Doc {
        Doc { author: parse_uuid("11111111-2222-5333-8444-555555555555").unwrap(), last_opened_page: 0 }
    }

    fn cpages(e: &Edit) -> Value {
        let v: Value = serde_json::from_slice(&e.bytes()).unwrap();
        v["cPages"].clone()
    }

    #[test]
    fn idx_model_examples() {
        // content-merge.md, New idx values (scripts/idx-model.py).
        assert_eq!(between("a", "b", 1), ["ab"]);
        assert_eq!(between("a", "ba", 1), ["aab"]);
        assert_eq!(between("ba", "bc", 1), ["bb"]);
        assert_eq!(between("ba", "bc", 2), ["bab", "bac"]);
        assert_eq!(between("b", "bab", 1), ["baab"]);
        assert_eq!(between("ba", "ca", 3), ["bab", "bac", "bad"]);
        assert_eq!(step_other_author("ba"), "ona");
        assert_eq!(step_other_author("zz"), "znz");
        assert_eq!(step_other_author("nnn"), "onnn");
        assert_eq!(cmp_padded("b", "ba"), Ordering::Equal);
    }

    #[test]
    fn upgrade_a_notebook() {
        let c = br#"{"fileType":"notebook","formatVersion":1,"pageCount":2,"pages":["p1","p2"],"extra":5}"#;
        let e = Edit::open(c, "Lined\n\n", &Doc { last_opened_page: 1, ..doc() }).unwrap();
        let v: Value = serde_json::from_slice(&e.bytes()).unwrap();
        assert_eq!(v["formatVersion"], 2);
        assert_eq!(v["pageCount"], 2);
        assert_eq!(v["extra"], 5);
        assert!(v.get("pages").is_none());
        let cp = &v["cPages"];
        assert_eq!(cp["uuids"], serde_json::json!([{"first": "11111111-2222-5333-8444-555555555555", "second": 1}]));
        assert_eq!(cp["pages"][0]["idx"], serde_json::json!({"timestamp": "1:2", "value": "ba"}));
        assert_eq!(cp["pages"][1]["idx"]["value"], "bb");
        // Padded with the last template; never a redir in a notebook.
        assert_eq!(cp["pages"][1]["template"], serde_json::json!({"timestamp": "1:2", "value": "Lined"}));
        assert!(cp["pages"][0].get("redir").is_none());
        assert_eq!(cp["lastOpened"], serde_json::json!({"timestamp": "1:1", "value": "p2"}));
        assert_eq!(cp["original"]["timestamp"], "0:0");
    }

    #[test]
    fn upgrade_a_pdf_without_a_map() {
        let c = br#"{"fileType":"pdf","formatVersion":1,"pageCount":2,"pages":["p1","p2"]}"#;
        let e = Edit::open(c, "\n\n", &doc()).unwrap();
        let cp = cpages(&e);
        assert_eq!(cp["original"], serde_json::json!({"timestamp": "1:1", "value": 2}));
        assert_eq!(cp["pages"][1]["redir"], serde_json::json!({"timestamp": "1:2", "value": 1}));
        assert_eq!(cp["pages"][0]["template"]["value"], "Blank");
    }

    #[test]
    fn format_3_is_refused() {
        assert!(Edit::open(br#"{"formatVersion":3}"#, "", &doc()).is_err());
    }

    fn three() -> Edit {
        let c = br#"{"formatVersion":2,"cPages":{"pages":[
            {"id":"A","idx":{"timestamp":"1:2","value":"ba"}},
            {"id":"B","idx":{"timestamp":"1:2","value":"bb"}},
            {"id":"C","idx":{"timestamp":"1:2","value":"bc"}}],
            "uuids":[{"first":"11111111-2222-5333-8444-555555555555","second":1}]}}"#;
        Edit::open(c, "", &doc()).unwrap()
    }

    #[test]
    fn add_between_and_at_end() {
        let mut e = three();
        e.insert(1, "N", "Blank", -1);
        assert_eq!(e.live(), ["A", "N", "B", "C"]);
        let cp = cpages(&e);
        assert_eq!(cp["pages"][1], serde_json::json!({
            "id": "N",
            "idx": {"timestamp": "1:2", "value": "bab"},
            "template": {"timestamp": "1:2", "value": "Blank"}
        }));
        e.insert(9, "M", "Blank", -1);
        assert_eq!(e.live().last().unwrap(), "M");
        assert_eq!(e.pm.pages["M"].idx.value, "bd");
    }

    #[test]
    fn add_after_another_authors_page_steps_first() {
        let c = br#"{"formatVersion":2,"cPages":{"pages":[
            {"id":"A","idx":{"timestamp":"1:2","value":"ba"}}],
            "uuids":[{"first":"aaaaaaaa-2222-5333-8444-555555555555","second":1}]}}"#;
        let mut e = Edit::open(c, "", &doc()).unwrap();
        // The file's author is renumbered behind ours.
        assert_eq!(e.pm.pages["A"].idx.ts.author, 2);
        e.insert(1, "N", "Blank", -1);
        assert_eq!(e.pm.pages["N"].idx.value, idx_after("ona"));
    }

    #[test]
    fn delete_writes_a_tombstone_and_keeps_order() {
        let mut e = three();
        assert_eq!(e.delete(&[0, 2, 7]), ["C", "A"]);
        assert_eq!(e.live(), ["B"]);
        let cp = cpages(&e);
        assert_eq!(cp["pages"][1]["id"], "A");
        assert_eq!(cp["pages"][1]["deleted"], serde_json::json!({"timestamp": "1:1", "value": 1}));
        let v: Value = serde_json::from_slice(&e.bytes()).unwrap();
        assert_eq!(v["pageCount"], 1);
    }

    #[test]
    fn delete_everything_then_add_gives_ba() {
        let mut e = three();
        e.delete(&[0, 1, 2]);
        assert!(e.live().is_empty());
        e.insert(0, "N", "Blank", -1);
        assert_eq!(e.pm.pages["N"].idx.value, "ba");
    }

    #[test]
    fn move_rekeys_only_the_moved_pages() {
        let mut e = three();
        e.move_pages(&[2], 0);
        assert_eq!(e.live(), ["C", "A", "B"]);
        assert_eq!(e.pm.pages["C"].idx.ts, Id { author: 1, counter: 3 });
        assert_eq!(e.pm.pages["A"].idx.ts.counter, 2);
        e.move_pages(&[0], 3);
        assert_eq!(e.live(), ["A", "B", "C"]);
    }

    #[test]
    fn current_page_and_last_opened() {
        let mut e = three();
        let (p, changed) = e.set_current_page(5, 0);
        assert_eq!((p, changed), (2, true));
        assert_eq!(e.pm.last_opened, Reg { ts: Id { author: 1, counter: 1 }, value: "C".to_string() });
        let before = e.last_opened();
        e.delete(&[2]);
        e.fix_last_opened(before);
        assert_eq!(e.pm.last_opened.value, "A");
        assert_eq!(e.pm.last_opened.ts.counter, 2);
    }

    #[test]
    fn page_tags_drop_and_copy() {
        let c = br#"{"formatVersion":2,"cPages":{"pages":[]},"pageTags":[
            {"name":"x","pageId":"A","timestamp":5},{"name":"y","pageId":"B","timestamp":6}]}"#;
        let mut e = Edit::open(c, "", &doc()).unwrap();
        assert_eq!(e.page_tags("A"), ["x"]);
        e.drop_page_tags(&["A".to_string()]);
        e.add_page_tags("N", &["y".to_string()], 9);
        let v: Value = serde_json::from_slice(&e.bytes()).unwrap();
        let names: Vec<(&str, &str)> =
            v["pageTags"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["pageId"].as_str().unwrap())).collect();
        assert_eq!(names, [("y", "B"), ("y", "N")]);
    }

    #[test]
    fn the_uuid_prefix_reads_as_qt_does() {
        let u = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
        assert_eq!(qt_uuid_prefix(&format!("{u}.rm")).as_deref(), Some(u));
        assert_eq!(qt_uuid_prefix(&format!("{{{}}}.rm", u.to_uppercase())).as_deref(), Some(u));
        // Only the start counts: the cut leaves "<uuid>-metadata.j", still a UUID to QUuid.
        assert_eq!(qt_uuid_prefix(&format!("{u}-metadata.json")).as_deref(), Some(u));
        assert_eq!(qt_uuid_prefix("12.rm"), None);
        assert_eq!(qt_uuid_prefix(&format!("{}.rm", &u[..35])), None);
        assert_eq!(qt_uuid_prefix("00000000-0000-0000-0000-000000000000.rm"), None);
        assert_eq!(qt_uuid_prefix(&format!("x{u}.rm")), None);
    }

    #[test]
    fn unmapped_page_files_join_a_notebook_and_undelete_a_page() {
        let n = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
        let c = br#"{"formatVersion":2,"cPages":{"pages":[
            {"id":"aaaaaaaa-0000-4000-8000-000000000001","idx":{"timestamp":"1:2","value":"ba"}},
            {"id":"aaaaaaaa-0000-4000-8000-000000000002","idx":{"timestamp":"1:2","value":"bb"},
             "deleted":{"timestamp":"1:3","value":1}}],
            "uuids":[{"first":"11111111-2222-5333-8444-555555555555","second":1}]}}"#;
        let mut e = Edit::open(c, "", &doc()).unwrap();
        let names: Vec<String> = [
            "aaaaaaaa-0000-4000-8000-000000000001.rm",
            "aaaaaaaa-0000-4000-8000-000000000002.rm",
            &format!("{n}-metadata.json"),
            &format!("{n}.rm"),
            "notes.txt",
        ]
        .map(String::from)
        .to_vec();
        assert!(e.recover_unmapped(&names, &doc()));
        assert_eq!(e.live(), ["aaaaaaaa-0000-4000-8000-000000000001", "aaaaaaaa-0000-4000-8000-000000000002", n]);
        let cp = cpages(&e);
        assert_eq!(cp["pages"][1]["deleted"], serde_json::json!({"timestamp": "1:4", "value": 0}));
        // addPage mode 1: no bump, no template, no redirection.
        assert_eq!(cp["pages"][2], serde_json::json!({"id": n, "idx": {"timestamp": "1:1", "value": "bc"}}));
        assert!(!e.recover_unmapped(&names, &doc()));
    }

    #[test]
    fn a_pdf_takes_no_unmapped_page() {
        let c = br#"{"formatVersion":2,"fileType":"pdf","cPages":{"pages":[
            {"id":"aaaaaaaa-0000-4000-8000-000000000001","idx":{"timestamp":"1:2","value":"ba"}}]}}"#;
        let mut e = Edit::open(c, "", &doc()).unwrap();
        assert!(!e.recover_unmapped(&["0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d.rm".to_string()], &doc()));
    }
}
