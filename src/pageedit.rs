//! The page overview's page edits on disk (docs/traces/page-edits.md): DocumentController's
//! checks, the DocumentWorker jobs' file work, and the document-thread handlers' current page,
//! save and upload request. The cPages part is crate::content::edit.

use crate::content::edit::{Doc, Edit};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// FUN_140491790 and the copy path: more than 512 MiB free on the document's volume.
const MIN_FREE: u64 = 0x2000_0000;
/// copyEntries FUN_14057a260: the page's size plus 50 MiB.
const COPY_MARGIN: u64 = 0x320_0000;

/// What every edit needs: the library folder and our CRDT author.
pub struct Library<'a> {
    pub dir: &'a Path,
    pub author: [u8; 16],
}

/// A page id from cPages, used as a file name: refused unless it is a plain name, so a
/// document from the cloud cannot point a remove or a copy outside its folder.
fn safe(id: &str) -> Result<&str> {
    ensure!(
        !id.is_empty() && id != "." && id != ".." && !id.contains(['/', '\\', '\0']),
        "invalid page id {id:?}"
    );
    Ok(id)
}

/// FUN_140491790 and the importer's FUN_14049f9f0: more than 512 MiB free, and a volume whose
/// free space cannot be read counts as full.
pub(crate) fn enough_space(p: &Path) -> bool {
    free_space(p).is_some_and(|f| f > MIN_FREE)
}

/// The bytes free to this user on `p`'s volume: statvfs's f_bavail on Unix, as QStorageInfo's
/// bytesAvailable is; GetDiskFreeSpaceExW's FreeBytesAvailableToCaller on Windows, which is
/// what the app's QStorageInfo reads there.
#[cfg(windows)]
fn free_space(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: w is a NUL-terminated wide path and free a writable u64; the other outputs are
    // optional and null.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(unix)]
fn free_space(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is a valid NUL-terminated path and s a writable statvfs.
    (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

fn read_meta(dir: &Path, id: &str) -> Result<Map<String, Value>> {
    match serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.metadata"))).with_context(|| format!("Invalid entry {id}"))?)? {
        Value::Object(m) => Ok(m),
        _ => bail!("Invalid entry {id}"),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A document opened for one edit: its `.content` as an Edit and its `.metadata`.
struct Open {
    id: String,
    edit: Edit,
    meta: Map<String, Value>,
}

impl Open {
    fn new(lib: &Library, id: &str) -> Result<Open> {
        safe(id)?;
        let meta = read_meta(lib.dir, id)?;
        let content = std::fs::read(lib.dir.join(format!("{id}.content"))).unwrap_or_default();
        // The .pagedata loader reads at most 10 MiB (FUN_140661df0).
        let pd = std::fs::read(lib.dir.join(format!("{id}.pagedata"))).ok().filter(|b| b.len() <= 0xa0_0000).unwrap_or_default();
        let last = crate::library::metadata_last_opened_page(meta.get("lastOpenedPage"));
        let edit = Edit::open(&content, &String::from_utf8_lossy(&pd), &Doc { author: lib.author, last_opened_page: last })?;
        Ok(Open { id: id.to_string(), edit, meta })
    }

    fn folder(&self, lib: &Library) -> PathBuf {
        lib.dir.join(&self.id)
    }

    fn meta_page(&self) -> i64 {
        // MetadataFile +0x90: -1 when the key is absent (library::metadata_last_opened_page).
        crate::library::metadata_last_opened_page(self.meta.get("lastOpenedPage"))
    }

    /// storeChangesAndUpload without setCurrentPage: lastModified = now when `changed`, then
    /// `.content` with sizeInBytes recomputed (the size-dirty flag +0x248) and `.metadata`.
    fn save(mut self, lib: &Library, changed: bool) -> Result<()> {
        if changed {
            self.meta.insert("lastModified".into(), Value::String(now_ms().to_string()));
        }
        let cp = lib.dir.join(format!("{}.content", self.id));
        crate::sync::write_atomic(&cp, &self.edit.bytes())?;
        let size = crate::library::disk_size(lib.dir, &self.id);
        self.edit.set("sizeInBytes", Value::String(size.to_string()));
        crate::sync::write_atomic(&cp, &self.edit.bytes())?;
        crate::library::edit::write_json(&lib.dir.join(format!("{}.metadata", self.id)), &self.meta)
    }

    /// The handler's tail (page-edits.md 2.4): the merge's lastModified, setCurrentPage, then
    /// storeChangesAndUpload (`.content` when dirty with sizeInBytes, `.metadata`).
    fn finish(mut self, lib: &Library, changed: bool, current: i64) -> Result<usize> {
        let now = now_ms().to_string();
        if changed || self.edit.tags_changed {
            self.meta.insert("lastModified".into(), Value::String(now.clone()));
        }
        let (page, moved) = self.edit.set_current_page(current, self.meta_page());
        if moved {
            self.meta.insert("lastOpenedPage".into(), Value::from(page as i64));
            self.meta.insert("lastModified".into(), Value::String(now));
        }
        let cp = lib.dir.join(format!("{}.content", self.id));
        if self.edit.dirty {
            crate::sync::write_atomic(&cp, &self.edit.bytes())?;
            let size = crate::library::disk_size(lib.dir, &self.id);
            self.edit.set("sizeInBytes", Value::String(size.to_string()));
            crate::sync::write_atomic(&cp, &self.edit.bytes())?;
        }
        if changed || self.edit.tags_changed || moved || self.edit.dirty {
            crate::library::edit::write_json(&lib.dir.join(format!("{}.metadata", self.id)), &self.meta)?;
        }
        Ok(page)
    }
}

/// recoverUnmappedPages (FUN_140665210, docs/traces/page-edits.md 1.1), the step of
/// Document::loadAuxiliaryData after moveIndexedLinesToUuid, with the FUN_14065e890 call after
/// it, for a format 2 document. The names are the document folder's files ending in `.rm`, case
/// sensitive: the library cache's page list (buildCache FUN_14069b7e0) or, without one,
/// FUN_140666440's listing (FileSystem slot 0xb0, flags 1: QDir Files | NoDotAndDotDot, then
/// QString::endsWith(".rm", Qt::CaseSensitive)). APPROX(0x1403c06b0): QDir NoSort gives NTFS's
/// order there, taken here as sorted by name. When something changed it
/// logs "Recovered unmapped UUID page files in {}" and stores as requestStoreChangesAndUpload
/// does (Entry signal 25), without a new lastModified. APPROX(0x140665210): a format 1
/// document's v1 list is not grown (its PageMap is built only when a worker is made).
pub fn recover_unmapped_pages(lib: &Library, id: &str) -> Result<bool> {
    safe(id)?;
    let content = std::fs::read(lib.dir.join(format!("{id}.content"))).unwrap_or_default();
    let v: Value = serde_json::from_slice(&content).unwrap_or_default();
    if v.get("formatVersion").and_then(Value::as_i64) != Some(2) {
        return Ok(false);
    }
    let mut names: Vec<String> = std::fs::read_dir(lib.dir.join(id))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| f.file_name().into_string().ok())
        .filter(|n| n.ends_with(".rm"))
        .collect();
    if names.is_empty() {
        return Ok(false);
    }
    names.sort();
    let mut o = Open::new(lib, id)?;
    let doc = Doc { author: lib.author, last_opened_page: o.meta_page() };
    if !o.edit.recover_unmapped(&names, &doc) {
        return Ok(false);
    }
    log::warn!("Recovered unmapped UUID page files in {id}");
    o.save(lib, false)?;
    Ok(true)
}

/// LibraryController.setLastOpenedPage (FUN_1404e21d0 -> Document::setLastOpenedPage
/// FUN_140667db0, docs/traces/document-open.md 4): on formatVersion 2 content the cPages
/// `lastOpened` register takes the page's id, its timestamp our author with the register's own
/// counter + 1 (FUN_140876db0 -> FUN_140876bf0), together with `.metadata` lastOpenedPage and
/// lastModified; nothing is written when neither differs. Format 1 content has no register and
/// is not upgraded here, so only `.metadata` changes.
pub fn set_last_opened_page(lib: &Library, id: &str, page: usize) -> Result<()> {
    safe(id)?;
    let content = std::fs::read(lib.dir.join(format!("{id}.content"))).unwrap_or_default();
    let v2 = serde_json::from_slice::<Value>(&content).is_ok_and(|c| c.get("formatVersion").and_then(Value::as_i64) == Some(2));
    if !v2 {
        return crate::library::edit::set_last_opened_page(lib.dir, id, page);
    }
    Open::new(lib, id)?.finish(lib, false, page as i64).map(|_| ())
}

/// addPageWithTemplateAndPaperSizeFromPage as addNoteAction calls it (page-edits.md 3.1):
/// template Blank at `pos` (the page count when out of range), with the paper size of page
/// `from` (doAddPage G:928839-928846: that page's scene size, stamped when it differs from
/// 1404 x 1872; a page that does not load gives none). Returns the new current page.
pub fn add(lib: &Library, id: &str, pos: usize, from: usize, held: &Held) -> Result<Added> {
    let paper = page_paper(lib, id, from, held).unwrap_or(DEFAULT_PAPER);
    add_sized(lib, id, pos, paper, held)
}

/// The open view's scenes not stored yet, by page id (scene::Doc pending). doAddPage reads its
/// reference page from the worker's memory, so a page added a moment ago counts.
pub type Held = std::collections::HashMap<String, Vec<u8>>;

/// A page's scene: held in memory, else its `.rm`.
fn scene_bytes(folder: &Path, page: &str, held: &Held) -> Option<Vec<u8>> {
    match held.get(page) {
        Some(b) => Some(b.clone()),
        None => std::fs::read(folder.join(format!("{}.rm", safe(page).ok()?))).ok(),
    }
}

/// The paper size of page `index`'s scene, as doAddPage copies it (G:928842: the scene's
/// +0x158/+0x160 doubles, unrounded). A tablet-made Paper Pro Move page holds 820.29... x
/// 1458.30..., and the added page repeats those doubles.
pub fn page_paper(lib: &Library, id: &str, index: usize, held: &Held) -> Option<Paper> {
    let d = Open::new(lib, id).ok()?;
    let page = d.edit.live().get(index)?.to_string();
    let bytes = scene_bytes(&d.folder(lib), &page, held)?;
    Some(crate::scene::Scene::from_file(&crate::lines::File::read(&bytes).ok()?).paper())
}

/// addPageWithTemplateAndPageSize with template Blank and an explicit paper size, as
/// createNewAction and the handwriting conversion call it (doAddPage, page-edits.md 3.1).
pub fn add_sized(lib: &Library, id: &str, pos: usize, paper: Paper, held: &Held) -> Result<Added> {
    add_page(lib, id, pos, held, &|author, mode| Ok(blank_scene_layout(author, LAYER_1, paper, mode)))
}

/// The handwriting conversion's add (DocumentView.qml hwcFullPage): the Blank page at `pos`,
/// whose `.rm` is the blank page with the converted root text already in it, since
/// applyFormattedText runs on the in-memory scene before the store timer writes it
/// (root-text-edit.md 4.3, inferred).
pub fn add_converted(lib: &Library, id: &str, pos: usize, paper: Paper, blocks: &[crate::hwc::Block], held: &Held) -> Result<Added> {
    add_page(lib, id, pos, held, &|author, mode| crate::hwc::apply::converted_page(author, LAYER_1, paper, mode, blocks))
}

/// doAddPage's layout mode (G:928891-928950): the worker's 1, or, when the page before `pos`
/// loads and has root text, 2 for its width 1152, 1 for 936 (FUN_140558120, 1872 x 0.5) and
/// 0 for 740; another width keeps 1.
fn layout_mode(folder: &Path, before: Option<&str>, held: &Held) -> i32 {
    let Some(page) = before else { return WORKER_MODE };
    let Some(bytes) = scene_bytes(folder, page, held) else { return WORKER_MODE };
    let Ok(f) = crate::lines::File::read(&bytes) else { return WORKER_MODE };
    let Some(rt) = f.blocks.iter().find_map(|b| match &b.body {
        crate::lines::BlockBody::RootText(rt) => Some(rt),
        _ => None,
    }) else {
        return WORKER_MODE;
    };
    // FUN_1408aa280: the text item's +0x500 layout width.
    match crate::text::Doc::from_root(rt, &|_| [0; 16]).width {
        w if w == 1152.0 => 2,
        w if w == 1872.0 * 0.5 => 1,
        w if w == 740.0 => 0,
        _ => WORKER_MODE,
    }
}

/// Worker config +0x10 (page-edits-open.md C).
const WORKER_MODE: i32 = 1;

/// An added page: the new current page, and the page's id and scene bytes, which stay in
/// memory until the worker's store set writes them (docs/traces/document-open.md 4).
#[derive(Debug)]
pub struct Added {
    pub current: usize,
    pub page: String,
    pub bytes: Vec<u8>,
}

fn add_page(lib: &Library, id: &str, pos: usize, held: &Held, rm: &dyn Fn(&[u8; 16], i32) -> Result<Vec<u8>>) -> Result<Added> {
    if !enough_space(lib.dir) {
        bail!("Cannot add page, running out of disk space..");
    }
    let mut d = Open::new(lib, id).context("Cannot add page, unable to ensure correct format version")?;
    let n = d.edit.live().len();
    let pos = if pos > n { n } else { pos };
    let folder = d.folder(lib);
    let mode = layout_mode(&folder, pos.checked_sub(1).and_then(|i| d.edit.live().get(i).map(|p| p.to_string())).as_deref(), held);
    let page = uuid::Uuid::new_v4().to_string();
    log::info!("Adding page {page} to {id} at pos {pos}");
    d.edit.insert(pos, &page, "Blank", -1);
    std::fs::create_dir_all(&folder).with_context(|| format!("Could not create directory {}", folder.display()))?;
    // The scene is not written here: doAddPage defers it to the store set, so the add's own
    // store and upload list a page with no `.rm` yet (page-edits-open.md B).
    let bytes = rm(&lib.author, mode)?;
    let current = d.finish(lib, true, pos as i64)?;
    Ok(Added { current, page, bytes })
}

/// A flush of the store set: doStoreLinesForPage (FUN_14055f5c0) writes each page's `.rm`,
/// then the Document's pageStored handler (FUN_1406606b0) sets lastModified and the page's
/// `modifed` to now. That those two reach disk with the store is inferred (the app keeps them
/// in memory until the entry's next store). Returns each page stored with the bytes the writer
/// wrote, which differ from the held scene (loads + 1, block order): the lock manager takes
/// their sizes and the view their hash. A page the writer refused is not written and comes
/// back in `refused` with the status storeLinesForPageUnprotected gives it.
pub fn store_lines(lib: &Library, id: &str, pages: &[(String, Vec<u8>)]) -> Result<Stored> {
    // doStoreLinesForPage's "Disk full, not storing" asks the worker settings' storage
    // function (worker +0x530, impl at +0x568), which nothing on desktop sets: the global
    // settings start it empty and no std::function<bool()> exists in the binary, so the store
    // never refuses (document-open.md 4). The Document's +0x248 on pageStored is the size-dirty
    // flag, hence sizeInBytes below.
    let mut d = Open::new(lib, id)?;
    let folder = d.folder(lib);
    std::fs::create_dir_all(&folder)?;
    let mut stored = Vec::new();
    let mut refused = Vec::new();
    for (page, held) in pages {
        // storePage (FUN_1405a95e0) through writeSceneFileV6: the app's writer, which may refuse
        // the page ("Failed to store lines {}"); its file is then left as it was, and
        // storeLinesForPageUnprotected (FUN_140570230) sets the page's status: TooLargeError for
        // too many points, StorageError for any other failure.
        let bytes = match crate::lines::store::store_bytes(held) {
            Ok(b) => b,
            Err(e) => {
                log::warn!("Failed to store lines {page}: {e:#}");
                let status = e.downcast_ref::<crate::lines::store::Refused>().map_or(crate::lines::store::PageStatus::StorageError, |r| r.status());
                refused.push((page.clone(), status));
                continue;
            }
        };
        crate::sync::write_atomic(&folder.join(format!("{}.rm", safe(page)?)), &bytes)?;
        log::debug!("   page stored with size {}", bytes.len());
        // storePage's resource step (FUN_1405a95e0): for a page with a stale marker (a placed
        // or pasted picture sets one, FUN_14094c420), checkResourcesForPage (FUN_1405b0a10) and,
        // once the `.rm` is written, the marker cleared (FUN_14083e9e0), so sync no longer
        // holds the document back.
        if folder.join(format!("{}.staleresources", safe(page)?)).exists() && !(check_resources(&folder, page, &bytes) && clear_stale(&folder, page)) {
            log::warn!("Failed to clear stale marker for page {page}");
        }
        // pageStored's handler: lastModified and the page's modifed from one clock reading.
        let now = now_ms();
        d.meta.insert("lastModified".into(), Value::String(now.to_string()));
        d.edit.set_modified(page, now as i64);
        stored.push((page.clone(), bytes));
    }
    d.save(lib, false)?;
    Ok(Stored { pages: stored, refused })
}

/// What a flush of the store set did: each page written with the bytes the writer wrote, and
/// each page the writer refused with the status it now has.
#[derive(Debug, Default)]
pub struct Stored {
    pub pages: Vec<(String, Vec<u8>)>,
    pub refused: Vec<(String, crate::lines::store::PageStatus)>,
}

/// templateForPage (QmlDocumentWrapper method 43, FUN_1406694b0): the page's PageMap template
/// as stored ("" for a page createDocument made), or "" for an invalid page.
pub fn template_for_page(lib: &Library, id: &str, index: usize) -> String {
    let Ok(d) = Open::new(lib, id) else { return String::new() };
    match d.edit.live().get(index) {
        Some(p) => d.edit.template(p),
        None => {
            log::warn!("Asked for template for invalid page {index}");
            String::new()
        }
    }
}

/// hasContentsOnPage (FUN_14065fbf0, docs/traces/new-notebook.md 4): the page's `.rm` exists;
/// else, with the view's scene held, the scene content test FUN_1408a6a30 (root text with
/// items, or a scene tree whose bounding rect is not null, Scene::has_bounds); else false. A page the open view never loaded
/// (status None, which the app counts as content) is not told apart here.
pub fn has_contents_on_page(lib: &Library, id: &str, index: usize, held: &Held) -> bool {
    let Ok(d) = Open::new(lib, id) else { return false };
    let Some(page) = d.edit.live().get(index).cloned() else { return false };
    if d.folder(lib).join(format!("{page}.rm")).is_file() {
        return true;
    }
    let Some(bytes) = held.get(&page) else { return false };
    let Ok(f) = crate::lines::File::read(bytes) else { return true };
    let text = f.blocks.iter().any(|b| match &b.body {
        crate::lines::BlockBody::RootText(rt) => !crate::text::Doc::from_root(rt, &|_| [0; 16]).is_empty(),
        _ => false,
    });
    text || crate::scene::Scene::from_file(&f).has_bounds()
}

/// setTemplateForPage's task (SetPageTemplateTask, docs/traces/new-notebook.md 3): the worker's
/// Request(SetTemplate) sets the page's template register when the name differs, and the
/// finish handler merges it (lastModified = now) and stores. Returns whether it changed, which
/// is when doSetPageTemplate emits modified and defers the page.
pub fn set_template(lib: &Library, id: &str, index: usize, name: &str) -> Result<bool> {
    let mut d = Open::new(lib, id)?;
    let Some(page) = d.edit.live().get(index).cloned() else { return Ok(false) };
    log::debug!(" -> doSetPageTemplate: {index}, name={name}, id={page}");
    let changed = d.edit.set_template(&page, name);
    if changed {
        d.save(lib, true)?;
    }
    Ok(changed)
}

/// setStaleResourceMarker FUN_14084c220 for `<doc>/<page>` (a `.rm` suffix already chopped):
/// the empty file `<library>/<doc>/<page>.staleresources`, written when absent. A failure is
/// logged ("Failed to set stale resource marker for {}") and returned.
pub(crate) fn set_stale_marker(library: &std::path::Path, page: &str) -> bool {
    let marker = library.join(format!("{page}.staleresources"));
    marker.exists() || std::fs::write(&marker, b"").map_err(|e| log::error!("Failed to set stale resource marker for {}: {e}", marker.display())).is_ok()
}

/// cleanupIntermediateFiles (FUN_1404cb810), run once from the load timer before the library
/// loads (library.md 2 step 3): regular files directly in the library ending in
/// `.zip`, `.glyphs`, `.downloading` or `.uploading` go; a `*.failure` goes only when the entry
/// its name up to the first dot names has no `.metadata`; then workAreaCleanup (FUN_1404d7380)
/// recovers interrupted document and page copies from `.workarea` and removes it; then
/// directoryCleanup (`directory_cleanup`).
pub fn cleanup_intermediate_files(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let files: Vec<String> = rd
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .map(|f| f.file_name().to_string_lossy().into_owned())
        .collect();
    // The listing leaves out hidden files, which on Windows means the hidden attribute only
    // (qfilesystemmetadata_p.h fillFromFileAttribute), so dot-names are listed. QDir name filters match without case on Windows.
    let ends = |n: &str, ext: &str| n.len() >= ext.len() && n[n.len() - ext.len()..].eq_ignore_ascii_case(ext);
    for n in &files {
        if [".zip", ".glyphs", ".downloading", ".uploading"].iter().any(|e| ends(n, e)) {
            let _ = std::fs::remove_file(dir.join(n));
        }
    }
    for n in &files {
        let base = n.split('.').next().unwrap_or_default();
        if ends(n, ".failure") && !dir.join(format!("{base}.metadata")).exists() {
            let _ = std::fs::remove_file(dir.join(n));
        }
    }
    work_area_cleanup(dir);
    directory_cleanup(dir);
}

/// directoryCleanup (FUN_1404cee30, library-metadata.cpp:0x106): every folder directly in the
/// library (FileSystem list flags 0xa: directories, full paths, not hidden, which on Windows is
/// the hidden attribute, so dot-names are listed) whose name up to the first dot has no
/// `<base>.metadata` is removed recursively ("Removing folder {} due to missing metadata
/// file"), the removal's result ignored. A listing error logs "Failed listing orphaned
/// directories: {}. Will not cleanup {:?}". This takes a removed entry's `<id>.thumbnails/`,
/// a half-downloaded entry's folders, and any folder rmclient did not make. An interrupted
/// rmclient sync loses nothing to it: sync saves its tree only at the end of a run that
/// succeeded, so the next run downloads again whatever it had written (docs/traces/library.md
/// section 2, step 3).
pub fn directory_cleanup(dir: &Path) {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            log::warn!("Failed listing orphaned directories: {e}. Will not cleanup {:?}", dir.display().to_string());
            return;
        }
    };
    let mut folders: Vec<std::path::PathBuf> = rd.flatten().filter(|f| f.file_type().is_ok_and(|t| t.is_dir())).map(|f| f.path()).collect();
    folders.sort();
    for p in folders {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let base = name.split('.').next().unwrap_or_default();
        if !dir.join(format!("{base}.metadata")).exists() {
            log::warn!("Removing folder {} due to missing metadata file", p.display());
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

/// workAreaCleanup (FUN_1404d7380).
fn work_area_cleanup(dir: &Path) {
    let work = dir.join(".workarea");
    if !work.exists() {
        return;
    }
    let markers: Vec<String> = std::fs::read_dir(&work)
        .map(|rd| rd.flatten().filter(|f| f.file_type().is_ok_and(|t| t.is_file())).map(|f| f.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let has_files = |p: &Path| walk_files(p).is_some_and(|v| !v.is_empty());
    // Document copies (documentcopyhelper.cpp cleanUpAfterInterruptedRename, FUN_1406b29a0).
    for m in &markers {
        let Some(x) = m.strip_suffix(".copydoc") else { continue };
        let d = work.join(x);
        if !d.exists() || !has_files(&d) {
            log::warn!("All files already moved for document {x}");
        } else if let Ok(rd) = std::fs::read_dir(dir) {
            for f in rd.flatten() {
                let n = f.file_name().to_string_lossy().into_owned();
                if !n.starts_with(x) {
                    continue;
                }
                let p = f.path();
                let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                match r {
                    Ok(()) => log::info!("Removed unfinished document entry {n}"),
                    Err(_) => log::warn!("Failed to remove unfinished document entry {n}"),
                }
            }
        }
        if d.exists() && std::fs::remove_dir_all(&d).is_err() {
            log::warn!("Failed to remove left over path {}", d.display());
        }
    }
    // Page copies (pagecopyhelper.cpp cleanUpAfterInterruptedRename, FUN_1405799a0), markers
    // `<doc>.<page>.copypage` as copy_page_files writes them.
    for m in &markers {
        let Some((doc, page)) = m.strip_suffix(".copypage").and_then(|s| s.split_once('.')) else { continue };
        let p = work.join(page);
        if !p.exists() {
            log::warn!("No leftover path for marked document {doc} and page {page}");
            continue;
        }
        if !has_files(&p) {
            log::warn!("All files already moved to document {doc} for page {page}");
        } else {
            match delete_page_files(&Library { dir, author: [0; 16] }, doc, page) {
                Ok(()) => log::info!("Removed unfinished page files to document {doc} for page {page}"),
                Err(_) => log::warn!("Failed to remove unfinished page files to document {doc} for page {page}"),
            }
        }
        if std::fs::remove_dir_all(&p).is_err() {
            log::warn!("Failed to remove leftover path {}", p.display());
        }
    }
    if std::fs::remove_dir_all(&work).is_err() {
        log::warn!("Unable to clear work area {}", work.display());
    }
}

/// Every regular file under `p`, recursively (FileSystem list with flags 0x101).
fn walk_files(p: &Path) -> Option<Vec<std::path::PathBuf>> {
    let mut out = Vec::new();
    for f in std::fs::read_dir(p).ok()?.flatten() {
        let path = f.path();
        if path.is_dir() {
            out.extend(walk_files(&path)?);
        } else {
            out.push(path);
        }
    }
    Some(out)
}

/// deletePageFiles FUN_14083f0d0. First the stale resource marker for `<id>/<pageId>`: the
/// empty file `<id>/<pageId>.staleresources` (setStaleResourceMarker FUN_14084c220, name from
/// FUN_14084c510: a `.rm` suffix chopped, `.staleresources` added), written when absent. Then
/// the page's thumbnail, metadata and lines files. Only when the marker was set and the `.rm`
/// removal did not fail does the resource folder go, and then the marker is removed
/// (clearStaleResourceMarker FUN_14084a9e0); otherwise both stay.
fn delete_page_files(lib: &Library, doc: &str, page: &str) -> Result<()> {
    let page = safe(page)?;
    let folder = lib.dir.join(doc);
    let marker = folder.join(format!("{page}.staleresources"));
    let marked = set_stale_marker(&lib.dir, &format!("{doc}/{page}"));
    if !marked {
        log::warn!("Failed to set stale marker for page {page}");
    }
    let _ = std::fs::remove_file(lib.dir.join(format!("{doc}.thumbnails")).join(format!("{page}.png")));
    let _ = std::fs::remove_file(folder.join(format!("{page}-metadata.json")));
    let rm = folder.join(format!("{page}.rm"));
    let rm_ok = !rm.exists() || std::fs::remove_file(&rm).map_err(|e| log::warn!("Failed to remove lines file {e}")).is_ok();
    let _ = std::fs::remove_file(folder.join(format!("{page}.rm.tmp")));
    let _ = std::fs::remove_file(folder.join(format!("{page}.rm.backup")));
    if !(marked && rm_ok) {
        return Ok(());
    }
    let res = folder.join(page);
    if res.is_dir() {
        std::fs::remove_dir_all(&res).with_context(|| format!("Failed to delete resources for page {page} at {}", res.display()))?;
    }
    if let Err(e) = std::fs::remove_file(&marker) {
        log::warn!("Failed to clear stale marker for page {page}: {e}");
    }
    Ok(())
}

/// The library-load stale resource cleanup (docs/traces/page-edits.md, Stale resources).
/// buildCache (FUN_14069b7e0) marks every entry folder holding a `<uuid>.staleresources` file
/// (the name before the last `.` a UUID, FUN_14069caa0); Metadata::postload ends in
/// cleanupNextStaleResource (FUN_1404cbe00), which takes one id at a time ("Signalling cleanup
/// of next stale doc: {} ({} remaining)"). An id that is not a document stops the chain ("stale
/// resource marker on a non-document uuid={}. Ignored"). For a document, each page with a
/// marker (pagesWithStaleResources FUN_140841c70) is cleaned when it is live, i.e. in the
/// PageMap (FUN_140565720); a page that is not keeps its marker ("Failed to find page number
/// for page UUID = {}"). The app walks its unordered_set in hash order; rmclient sorts the ids,
/// which only matters when a non-document id stops the chain.
pub fn cleanup_stale_resources(dir: &Path, entries: &[crate::library::Entry]) {
    let mut stale: Vec<String> = Vec::new();
    for d in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(id) = d.file_name().to_str().map(str::to_owned) else { continue };
        if !d.path().is_dir() {
            continue;
        }
        if !stale_pages(&d.path()).is_empty() {
            stale.push(id);
        }
    }
    stale.sort();
    let total = stale.len();
    for (n, id) in stale.iter().enumerate() {
        log::info!("Signalling cleanup of next stale doc: {id} ({} remaining)", total - n - 1);
        let Some(e) = entries.iter().find(|e| e.id == *id).filter(|e| e.kind == crate::library::Kind::Document) else {
            log::warn!("stale resource marker on a non-document uuid={id}. Ignored");
            return;
        };
        let folder = dir.join(&e.id);
        let pages = stale_pages(&folder);
        log::info!("Collected {} page(s) in need of stale resource adjustment", pages.len());
        let live = &e.page_ids;
        // The AND of the pages' results goes out in cleanupStaleResourcesCompleted, which
        // nothing found listens to; the chain moves on either way.
        for page in pages {
            if !live.contains(&page) {
                log::warn!("Failed to find page number for page UUID = {page}");
                continue;
            }
            clean_page(&folder, id, &page);
        }
    }
}

/// The page ids of `<folder>/<uuid>.staleresources` files.
fn stale_pages(folder: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| f.file_name().to_str()?.strip_suffix(".staleresources").map(str::to_owned))
        .filter(|p| crate::content::parse_uuid(p).is_some())
        .collect();
    v.sort();
    v
}

/// FUN_140556210 for one live page of document `doc` (folder `<doc>/`). Returns false when a
/// resource operation failed; the marker then stays.
fn clean_page(folder: &Path, doc: &str, page: &str) -> bool {
    let marker = folder.join(format!("{page}.staleresources"));
    if page.is_empty() {
        return false;
    }
    if !marker.exists() {
        log::warn!("Signalled non-existing stale marker for page={page}: {}", marker.display());
        return true;
    }
    if folder.join(format!("{page}.rm.remote")).exists() {
        log::info!("Page {page} has a conflict marker. Will not cleanup resources");
        return true;
    }
    // Candidates: `<uuid>.<ext>` files in the page's resource folder (the last `.` at index
    // 36, FUN_1408426e0), sorted and deduplicated.
    let res = folder.join(page);
    let mut candidates: Vec<String> = Vec::new();
    if res.is_dir() {
        match std::fs::read_dir(&res) {
            Ok(rd) => {
                for f in rd.flatten() {
                    let Some(n) = f.file_name().to_str().map(str::to_owned) else { continue };
                    if f.path().is_file() && n.rfind('.') == Some(36) && crate::content::parse_uuid(&n[..36]).is_some() {
                        candidates.push(n);
                    }
                }
            }
            Err(e) => {
                log::warn!("Oh no! Failed to retrieve resources for page={page}: {e}");
                return false;
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    let rm = |p: &Path| !p.exists() || std::fs::remove_file(p).is_ok();
    // The names the page's first SceneImagesTable lists (resourcesFromLockedPage
    // FUN_14056e9e0).
    // UX-FIX(FUN_14056e9e0, FUN_140556210): app treats a `.rm` that is missing or does not
    // parse as listing no images, so it deletes every image in the page's folder and the
    // tombstones then delete them on the server; we delete nothing on such a page and only
    // clear its marker, because a damaged or missing page file is no evidence the images are
    // unused (my decision, 2026-12-04). Deletions that do happen keep the app's exact tombstones.
    // The marker goes so sync stops rolling the document back (beginEntry skips a document
    // with a marker).
    let Some(page_file) = std::fs::read(folder.join(format!("{page}.rm"))).ok().and_then(|b| crate::lines::File::read(&b).ok()) else {
        log::warn!("Page {page} of doc={doc} has no readable lines file, keeping its {} resource(s)", candidates.len());
        let cleared = rm(&marker);
        log::info!("Clearing stale marker for page={page}: {cleared}");
        return cleared;
    };
    let referenced: Vec<String> = page_file
        .blocks
        .into_iter()
        .find_map(|b| match b.body {
            crate::lines::BlockBody::Raw(body) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => Some(body),
            _ => None,
        })
        .and_then(|body| crate::lines::images_table(&body).ok())
        .map(|t| t.into_iter().map(|(_, n)| n).collect())
        .unwrap_or_default();
    let mut ok = true;
    for c in &candidates {
        let path = res.join(c);
        let (deleted, tombstone) = (res.join(format!("{c}.deleted")), res.join(format!("{c}.tombstone")));
        if referenced.contains(c) {
            ok &= rm(&deleted) & rm(&tombstone);
        } else {
            // deleteResource FUN_14083f4a0: the tombstone first, so sync removes it on the
            // server; then the file and its .deleted marker.
            let r = (tombstone.exists() || std::fs::write(&tombstone, b"").is_ok()) && rm(&path) && rm(&deleted);
            ok &= r;
            log::info!("Deleted resource {c} on page {page}: {ok} (was not referenced)");
        }
    }
    let dangling: Vec<&String> = referenced.iter().filter(|n| !candidates.contains(n)).collect();
    if !dangling.is_empty() {
        log::warn!("Dangling image references ({}) discovered in doc={doc}, page={page}", dangling.len());
    }
    if ok {
        let cleared = rm(&marker);
        log::info!("Clearing stale marker for page={page}: {cleared}");
    } else {
        log::warn!("Some resource operations failed on page={page}. Keeping stale marker");
    }
    ok
}

/// checkResourcesForPage (FUN_1405b0a10, _global.c:981800-981835): three sorted lists, the
/// page's `<uuid>.<ext>` files (FUN_1408403c0), the names the scene references (the resource
/// handler's slot +0x10) and the names with a `.deleted` marker (FUN_140840620). With no
/// marker and the first two equal it only clears the stale marker (FUN_1405b1310). Otherwise
/// FUN_1405b2120 gives every file the scene does not reference `<name>.deleted`
/// (FUN_140842810 -> setDeletedMarker FUN_14084bed0) and FUN_1405b11a0 clears the marker of
/// every referenced name that has one (FUN_14083e8b0, clearDeletedMarker). Nothing is removed
/// or tombstoned here (the worker's exit pass deletes marked files, formats.md). Inferred: the
/// handler's names are the images table's, read here from the bytes just written. False when a
/// marker operation failed, or when the page or its table does not parse (nothing is marked
/// then, so an unreadable page never condemns its pictures).
fn check_resources(folder: &Path, page: &str, written: &[u8]) -> bool {
    let Ok(file) = crate::lines::File::read(written) else { return false };
    let table = file.blocks.into_iter().find_map(|b| match b.body {
        crate::lines::BlockBody::Raw(body) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => Some(body),
        _ => None,
    });
    let referenced: Vec<String> = match table.map(|t| crate::lines::images_table(&t)) {
        None => Vec::new(),
        Some(Ok(t)) => t.into_iter().map(|(_, n)| n).collect(),
        Some(Err(_)) => return false,
    };
    let res = folder.join(page);
    let files: Vec<String> = std::fs::read_dir(&res)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.path().is_file())
        .filter_map(|f| f.file_name().to_str().map(str::to_owned))
        .filter(|n| n.rfind('.') == Some(36) && crate::content::parse_uuid(&n[..36]).is_some())
        .collect();
    let mut ok = true;
    for f in files.iter().filter(|f| !referenced.contains(f)) {
        let marker = res.join(format!("{f}.deleted"));
        ok &= marker.exists() || std::fs::write(&marker, b"").is_ok();
    }
    for r in &referenced {
        let marker = res.join(format!("{r}.deleted"));
        ok &= !marker.exists() || std::fs::remove_file(&marker).is_ok();
    }
    ok
}

/// clearStaleResourceMarker for `<folder>/<page>.staleresources`.
fn clear_stale(folder: &Path, page: &str) -> bool {
    let m = folder.join(format!("{page}.staleresources"));
    !m.exists() || std::fs::remove_file(&m).is_ok()
}

/// The first layer's label, `tr("Layer %1").arg(1)` in rmclient's one language.
const LAYER_1: &str = "Layer 1";

/// deletePages (page-edits.md 3.2). Returns the new current page.
pub fn delete(lib: &Library, id: &str, indexes: &[usize], current: usize) -> Result<usize> {
    let mut d = Open::new(lib, id).context("Cannot delete page, unable to ensure correct format version")?;
    let n = d.edit.live().len();
    log::info!("Deleting pages {indexes:?} from {id}");
    let before = d.edit.last_opened();
    let ids = d.edit.delete(indexes);
    for p in &ids {
        if let Err(e) = delete_page_files(lib, id, p) {
            log::warn!("{e:#}");
        }
    }
    if d.edit.live().is_empty() {
        let page = uuid::Uuid::new_v4().to_string();
        d.edit.insert(0, &page, "Blank", -1);
        let folder = d.folder(lib);
        std::fs::create_dir_all(&folder)?;
        crate::sync::write_atomic(&folder.join(format!("{page}.rm")), &blank_page(&lib.author, LAYER_1))?;
    }
    d.edit.fix_last_opened(before);
    d.edit.drop_page_tags(&ids);
    let below = indexes.iter().filter(|i| **i < current && **i < n).count();
    let cur = current.saturating_sub(below).min(d.edit.live().len().saturating_sub(1));
    d.finish(lib, !ids.is_empty(), cur as i64)
}

/// movePages within one document (page-edits.md 3.3). Returns the new current page.
pub fn move_pages(lib: &Library, id: &str, indexes: &[usize], target: usize, current: usize) -> Result<usize> {
    let mut d = Open::new(lib, id).context("Cannot move page, unable to ensure correct format version")?;
    log::info!("Move pages {indexes:?} in {id} to {id} at position {target}");
    let live = d.edit.live();
    let cur_id = live.get(current).cloned();
    d.edit.move_pages(indexes, target);
    let cur = cur_id.and_then(|c| d.edit.live().iter().position(|x| *x == c)).unwrap_or(current);
    d.finish(lib, true, cur as i64)
}

/// copyPageFiles FUN_14057a4e0: through `.workarea/<newId>/` into the target under the new id.
fn copy_page_files(lib: &Library, src: &str, page: &str, dst: &str, new: &str) -> Result<()> {
    let page = safe(page)?;
    let from = [
        (lib.dir.join(src).join(page), lib.dir.join(dst).join(new)),
        (lib.dir.join(src).join(format!("{page}.rm")), lib.dir.join(dst).join(format!("{new}.rm"))),
        (lib.dir.join(format!("{src}.highlights")).join(format!("{page}.json")), lib.dir.join(format!("{dst}.highlights")).join(format!("{new}.json"))),
        (lib.dir.join(src).join(format!("{page}-metadata.json")), lib.dir.join(dst).join(format!("{new}-metadata.json"))),
        (lib.dir.join(format!("{src}.thumbnails")).join(format!("{page}.png")), lib.dir.join(format!("{dst}.thumbnails")).join(format!("{new}.png"))),
    ];
    let have: Vec<&(PathBuf, PathBuf)> = from.iter().filter(|(s, _)| s.exists()).collect();
    let size: u64 = have.iter().map(|(s, _)| tree_size(s)).sum();
    if !free_space(lib.dir).is_some_and(|f| f >= size + COPY_MARGIN) {
        bail!("Not enough space to copy page {page} in document {src}");
    }
    let src_stale = lib.dir.join(src).join(format!("{page}.staleresources")).exists();
    let has_resources = from[0].0.is_dir();
    let work = lib.dir.join(".workarea").join(safe(new)?);
    std::fs::create_dir_all(&work).with_context(|| format!("Unable to create temporary directory {}", work.display()))?;
    let res = (|| -> Result<()> {
        let mut staged = Vec::new();
        for (k, (s, t)) in have.iter().enumerate() {
            let w = work.join(k.to_string());
            copy_tree(s, &w).with_context(|| format!("Failed to copy page {page} in document {src} to work area"))?;
            staged.push((w, t));
        }
        // cleanupResources FUN_14057a120 -> cleanupResourcesForDuplicatedPage FUN_14083e310 on
        // the copy's resource folder: every `<r>.tombstone` goes (clearTombstoneMarker), and
        // unless the source page has a stale marker (which the copy then gets too), every
        // `<r>.deleted` goes with its resource `<r>` (clearDeletedMarker after the remove).
        if let Some((w, _)) = staged.iter().find(|(_, t)| **t == from[0].1) {
            clean_duplicated_resources(w, src_stale).with_context(|| format!("Could not cleanup resources for page {new} in document copy {dst}"))?;
        }
        // renameEntries FUN_14057af50: when the source page has a resource folder, the new page
        // is marked stale (the target folder made first) before anything moves; after the
        // moves the mark is cleared unless the source page was stale.
        let stale = lib.dir.join(dst).join(format!("{}.staleresources", safe(new)?));
        if has_resources {
            std::fs::create_dir_all(lib.dir.join(dst)).and_then(|_| if stale.exists() { Ok(()) } else { std::fs::write(&stale, b"") }).with_context(|| format!("Could not set stale resource marker for page {page} in document {dst}"))?;
        }
        // renameEntries FUN_14057af50: the page copy marker, the empty file
        // `.workarea/<dst>.<new>.copypage` (pageCopyMarkerAbsolutePath FUN_14084b990,
        // "{}/{}.{}{}"), is written before the moves and removed after they all succeed; a
        // failed move leaves it.
        let marker = lib.dir.join(".workarea").join(format!("{}.{}.copypage", safe(dst)?, safe(new)?));
        std::fs::write(&marker, b"").with_context(|| format!("Failed to create page copy marker for page {new} in document {dst}"))?;
        for (w, t) in staged {
            if let Some(p) = t.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::rename(&w, t).with_context(|| format!("Failed to move page {page} to document {dst} from work area"))?;
        }
        if let Err(e) = std::fs::remove_file(&marker) {
            log::warn!("Failed to remove page copy marker for page {new} in document {dst}: {e}");
        }
        if !src_stale && stale.exists() {
            if let Err(e) = std::fs::remove_file(&stale) {
                log::warn!("Failed to clear stale resource marker for path {}: {e}", stale.display());
            }
        }
        Ok(())
    })();
    if std::fs::remove_dir_all(&work).is_err() {
        log::warn!("Unable to remove temporary directory {}", work.display());
    }
    res
}

/// cleanupResourcesForDuplicatedPage FUN_14083e310: the folder's regular files ending in
/// `.tombstone`, plus `.deleted` when the page is not stale; `<r>` is the name before the last
/// `.`.
fn clean_duplicated_resources(dir: &Path, stale: bool) -> Result<()> {
    for f in std::fs::read_dir(dir)?.flatten() {
        if !f.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Some(name) = f.file_name().to_str().map(str::to_owned) else { continue };
        let base = &name[..name.rfind('.').unwrap_or(name.len())];
        if name.ends_with(".tombstone") {
            std::fs::remove_file(f.path()).with_context(|| format!("Failed to cleanup resource markers for path {}", dir.display()))?;
        } else if !stale && name.ends_with(".deleted") {
            let r = dir.join(base);
            if r.exists() {
                std::fs::remove_file(&r)?;
            }
            std::fs::remove_file(f.path()).with_context(|| format!("Failed to clear deleted marker for {}", f.path().display()))?;
        }
    }
    Ok(())
}

fn tree_size(p: &Path) -> u64 {
    if p.is_dir() {
        std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| tree_size(&e.path())).sum()
    } else {
        std::fs::metadata(p).map_or(0, |m| m.len())
    }
}

fn copy_tree(s: &Path, t: &Path) -> Result<()> {
    if s.is_dir() {
        std::fs::create_dir_all(t)?;
        for e in std::fs::read_dir(s)? {
            let e = e?;
            copy_tree(&e.path(), &t.join(e.file_name()))?;
        }
    } else {
        std::fs::copy(s, t)?;
    }
    Ok(())
}

/// copyPages (page-edits.md 3.4 and 4). Same document: the copies keep template and redir;
/// another document: never redir. Returns the target's new current page and the source ids
/// copied.
pub fn copy(lib: &Library, src: &str, indexes: &[usize], dst: &str, position: usize, current: usize) -> Result<(usize, Vec<String>)> {
    // UX-FIX(FUN_140490bb0, docs/traces/page-edits.md 3.4): the app asks QStorageInfo about the
    // target's documentFilePrefix `<root>/<id>` (FUN_140681750), the target's page folder; on
    // Windows a path that does not exist gives an invalid QStorageInfo (qstorageinfo_win.cpp
    // canonicalPath), read as no space, so a copy into a document that has no page folder yet
    // (a fresh PDF or EPUB import) is refused as "Running low on disk space". rmclient asks
    // about the library folder, the same volume, so the copy goes ahead; the files written are
    // those the app writes for a target that has the folder.
    if !enough_space(lib.dir) {
        bail!("Running low on disk space, not copying..");
    }
    log::info!("Copy pages {indexes:?} in {src} to {dst} at position {position}");
    let same = src == dst;
    let s = Open::new(lib, src).context("Cannot copy pages, unable to ensure correct format version")?;
    let mut ix = indexes.to_vec();
    ix.sort_unstable();
    ix.dedup();
    let live = s.edit.live();
    let pages: Vec<(String, String, i64, Vec<String>)> = ix
        .iter()
        .filter_map(|i| {
            let id = live.get(*i);
            if id.is_none() {
                log::warn!("invalid index while copying page {i}, pageCount={}", live.len());
            }
            id
        })
        .map(|id| (id.clone(), s.edit.template(id), s.edit.redir(id), s.edit.page_tags(id)))
        .collect();
    let mut d = if same { s } else { Open::new(lib, dst).context("Cannot copy pages, unable to ensure correct format version")? };
    let n = d.edit.live().len();
    let pos = if same { position.min(n) } else if position > n { n } else { position };
    let mut copied = Vec::new();
    let mut new_indexes = Vec::new();
    let now = now_ms();
    for (k, (page, template, redir, tags)) in pages.iter().enumerate() {
        let new = uuid::Uuid::new_v4().to_string();
        if let Err(e) = copy_page_files(lib, src, page, dst, &new) {
            log::warn!("Failed to copy page {page} to {new}: {e:#}");
            let _ = delete_page_files(lib, dst, &new);
            break;
        }
        d.edit.insert(pos + k, &new, template, if same { *redir } else { -1 });
        d.edit.add_page_tags(&new, tags, now);
        copied.push(page.clone());
        new_indexes.push(pos + k);
    }
    if copied.len() < pages.len() {
        log::warn!("not all pages were copied: {} of {} from doc: {src:?}", copied.len(), pages.len());
    }
    let cur = current + new_indexes.iter().filter(|i| **i <= current).count();
    let page = d.finish(lib, !copied.is_empty(), cur as i64)?;
    Ok((page, copied))
}

/// movePages across documents (page-edits.md 3.3): CopyExternalPagesTask on the target, then
/// DeletePagesTask on the source. Returns the target's current page.
pub fn move_across(lib: &Library, src: &str, indexes: &[usize], dst: &str, position: usize, current: (usize, usize)) -> Result<usize> {
    let ft = std::fs::read(lib.dir.join(format!("{dst}.content"))).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    ensure!(ft.is_some(), "Invalid source and/or target while moving..");
    let (page, copied) = copy(lib, src, indexes, dst, position, current.1)?;
    let s = Open::new(lib, src)?;
    let live = s.edit.live();
    drop(s);
    let gone: Vec<usize> = copied.iter().filter_map(|c| live.iter().position(|x| x == c)).collect();
    delete(lib, src, &gone, current.0)?;
    Ok(page)
}

/// The `.rm` storePage writes for a new, empty page (docs/traces/page-edits-open.md C):
/// writeSceneFileV6's header, then Uuid2Index with our author at 1, Conversion 1:1 not on the
/// device, PageStats with one load, every SceneInfo field the desktop writer emits (paper 1404 x
/// 1872, preferredLayout mode 1), and the tree of a fresh scene: root 0:1 and its first layer
/// 0:11, labelled `label` (`tr("Layer %1").arg(1)`).
pub fn blank_page(author: &[u8; 16], label: &str) -> Vec<u8> {
    blank_page_sized(author, label, DEFAULT_PAPER)
}

/// A scene's paper size, width first, in scene units: the doubles the Scene holds at
/// +0x158/+0x160 and FUN_1408aa520 takes.
pub type Paper = (f64, f64);

/// The scene's default paper size (the Scene constructor's lwwPaperSizeF).
pub const DEFAULT_PAPER: Paper = crate::scene::DEFAULT_PAPER;

/// Settings.paperSize's presets are whole numbers (store.rs PAPER_SIZES); the app passes the
/// QSizeF through to FUN_1408aa520 as it is (FUN_140492d60 -> FUN_140690dc0 -> FUN_14068d6e0).
///
/// UX-FIX(FUN_14038bce0): the app stamps the Paper Pro Move preset as 954 x 1696, the Move's
/// screen in pixels, which the Move shows scaled down by 0.86; we stamp what the Move itself
/// writes for its pages, its devicescreen paperSize width x (227 / dpi) by height x (227 / dpi)
/// at 264 dpi (xochitl FUN_00a183f0 case 5, traces/new-notebook.md 3), so a notebook made
/// here opens full size there. The other presets are stamped as the app does.
pub fn preset_paper(p: (u32, u32)) -> Paper {
    if p == (954, 1696) {
        return (954.0 * (227.0 / 264.0), 1696.0 * (227.0 / 264.0));
    }
    (p.0 as f64, p.1 as f64)
}

/// FUN_1408aa520's test for "the same size": qFuzzyCompare on each side (FUN_1400a6640).
pub fn same_paper(a: Paper, b: Paper) -> bool {
    let fuzzy = |a: f64, b: f64| (a - b).abs() * 1e12 <= a.abs().min(b.abs());
    fuzzy(a.0, b.0) && fuzzy(a.1, b.1)
}

/// blank_page for a page added with an explicit paper size (doAddPage step 2,
/// page-edits-open.md C): FUN_1408aa520 sets lwwPaperSizeF with the next tick, 0:14, when the
/// size differs from the default, and preferredLayout then takes 0:15. The writer FUN_1409f92f0
/// derives paperSize (field 5, rounded) and paperSizeF (field 7) from the same value.
pub fn blank_page_sized(author: &[u8; 16], label: &str, paper: Paper) -> Vec<u8> {
    blank_page_layout(author, label, paper, WORKER_MODE)
}

/// The blank page with preferredLayout = `mode` (doAddPage's FUN_1408aab00), as storePage writes
/// it: lines::store::write of blank_scene_layout (test a_new_scene_is_stored_as_the_traced_page).
pub fn blank_page_layout(author: &[u8; 16], label: &str, paper: Paper, mode: i32) -> Vec<u8> {
    page_bytes(author, label, paper, mode, 1)
}

/// The same page as the scene holds it before its first store: PageStats loads 0 (the Scene
/// constructor's counters, page-edits-open.md C), which the writer stores as 1. Pages held in
/// memory (pageedit::Added, the document view's pending scenes) are in this form, and
/// store_lines writes them through lines::store.
pub fn blank_scene_layout(author: &[u8; 16], label: &str, paper: Paper, mode: i32) -> Vec<u8> {
    page_bytes(author, label, paper, mode, 0)
}

fn page_bytes(author: &[u8; 16], label: &str, paper: Paper, mode: i32, loads: u32) -> Vec<u8> {
    fn h(s: &str) -> Vec<u8> {
        hex::decode(s.replace(' ', "")).expect("hex")
    }
    fn block(out: &mut Vec<u8>, tag: u8, min: u8, version: u8, payload: &[u8]) {
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend([0, min, version, tag]);
        out.extend(payload);
    }
    let mut out = b"reMarkable .lines file, version=6          ".to_vec();
    let mut uuids = h("01 0c 13000000 10");
    uuids.extend(author);
    uuids.extend(h("0100"));
    block(&mut out, 0x09, 1, 1, &uuids);
    block(&mut out, 0x00, 1, 1, &h("1f0101 2100 3100"));
    let mut stats = h("14");
    stats.extend(loads.to_le_bytes());
    stats.extend(h("24 00000000 34 00000000 44 00000000 54 00000000"));
    block(&mut out, 0x0a, 0, 1, &stats);
    let sized = !same_paper(paper, DEFAULT_PAPER);
    let (w, hgt) = paper;
    let mut size = w.to_le_bytes().to_vec();
    size.extend(hgt.to_le_bytes());
    let mut info = h(concat!(
        "1c 06000000 1f0000 2f0000",
        "2c 05000000 1f0000 2101",
        "3c 05000000 1f0000 2101",
        "5c 08000000",
    ));
    info.extend((w.round() as u32).to_le_bytes());
    info.extend((hgt.round() as u32).to_le_bytes());
    info.extend(h("6c 28000000 1f0000 2c 20000000 0000000000000000000000000000000000000000000000000000000000000000"));
    info.extend(h("7c 10000000"));
    info.extend(&size);
    info.extend(h(if sized { "8c01 18000000 1f000e 2c 10000000" } else { "8c01 18000000 1f0000 2c 10000000" }));
    info.extend(&size);
    info.extend(h(if sized { "9c01 09000000 1f000f 2c 01000000" } else { "9c01 09000000 1f000e 2c 01000000" }));
    info.push(mode as u8);
    block(&mut out, 0x0d, 0, 1, &info);
    block(&mut out, 0x01, 1, 1, &h("1f000b 2f0000 3101 4c 03000000 1f0001"));
    block(&mut out, 0x02, 1, 2, &h("1f0001 2c 0a000000 1f0000 2c 02000000 0001 3c 05000000 1f0000 2101"));
    // The label: an LWW string, varint length, is-ASCII flag 1, the bytes (lines-format.md).
    let mut s = vec![label.len() as u8, 1];
    s.extend(label.as_bytes());
    let mut lww = h("1f000c 2c");
    lww.extend((s.len() as u32).to_le_bytes());
    lww.extend(&s);
    let mut node = h("1f000b 2c");
    node.extend((lww.len() as u32).to_le_bytes());
    node.extend(&lww);
    node.extend(h("3c 05000000 1f0000 2101"));
    block(&mut out, 0x02, 1, 2, &node);
    block(&mut out, 0x04, 1, 1, &h("1f0001 2f000d 3f0000 4f0000 54 00000000 6c 04000000 02 2f000b"));
    out
}

/// QUuid::createUuidV5 (SHA-1, RFC 4122 section 4.3) of `name` in `ns`.
pub fn uuid_v5(ns: &[u8; 16], name: &[u8]) -> [u8; 16] {
    use sha1::Digest;
    let mut h = sha1::Sha1::new();
    h.update(ns);
    h.update(name);
    let d = h.finalize();
    let mut u = [0u8; 16];
    u.copy_from_slice(&d[..16]);
    u[6] = (u[6] & 0x0f) | 0x50;
    u[8] = (u[8] & 0x3f) | 0x80;
    u
}

/// RFC 4122's X.500 namespace, 6ba7b814-9dad-11d1-80b4-00c04fd430c8.
pub const X500: [u8; 16] = [0x6b, 0xa7, 0xb8, 0x14, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8];

#[cfg(test)]
mod tests {
    /// The Move preset gives the bytes a page made on the Move holds (SceneInfo fields 7 and 8:
    /// 74d145175da28940 d964934d36c99640, field 5 rounded to 820 x 1458); the others are the
    /// app's.
    #[test]
    fn the_move_preset_is_stamped_as_the_move_writes_it() {
        let (w, h) = super::preset_paper((954, 1696));
        assert_eq!([w.to_le_bytes(), h.to_le_bytes()].concat(), [0x74, 0xd1, 0x45, 0x17, 0x5d, 0xa2, 0x89, 0x40, 0xd9, 0x64, 0x93, 0x4d, 0x36, 0xc9, 0x96, 0x40]);
        assert_eq!((w.round(), h.round()), (820.0, 1458.0));
        assert_eq!(super::preset_paper((1404, 1872)), (1404.0, 1872.0));
        assert_eq!(super::preset_paper((1620, 2160)), (1620.0, 2160.0));
    }

    use super::*;

    /// cleanupIntermediateFiles: the four kinds go from the root only, an orphan `.failure`
    /// goes, and an interrupted page copy is undone before `.workarea` goes.
    #[test]
    fn intermediate_files_are_cleaned_before_the_load() {
        let t = tempdir::Dir::new();
        let d = &t.0;
        for n in ["x.zip", "X.ZIP", "a.glyphs", "b.downloading", "c.uploading", "A.failure", "B.failure", "A.metadata", ".h.zip"] {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        std::fs::create_dir_all(d.join("A")).unwrap();
        std::fs::write(d.join("A/p.zip"), b"x").unwrap();
        // A half-moved page copy into A: staged files, the marker, and one file already moved.
        std::fs::create_dir_all(d.join(".workarea/N")).unwrap();
        std::fs::write(d.join(".workarea/N/0"), b"x").unwrap();
        std::fs::write(d.join(".workarea/A.N.copypage"), b"").unwrap();
        std::fs::write(d.join("A/N.rm"), b"half").unwrap();
        cleanup_intermediate_files(d);
        for n in ["x.zip", "X.ZIP", "a.glyphs", "b.downloading", "c.uploading", "B.failure", ".h.zip"] {
            assert!(!d.join(n).exists(), "{n} kept");
        }
        for n in ["A.failure", "A.metadata", "A/p.zip"] {
            assert!(d.join(n).exists(), "{n} removed");
        }
        assert!(!d.join("A/N.rm").exists(), "the unfinished page is removed");
        assert!(!d.join(".workarea").exists());
    }

    /// directoryCleanup (FUN_1404cee30): a folder whose name up to the first dot has no
    /// `.metadata` goes with everything in it, dot-names included; files are left alone.
    #[test]
    fn folders_without_metadata_are_removed() {
        let t = tempdir::Dir::new();
        let d = &t.0;
        std::fs::write(d.join("a.metadata"), b"{}").unwrap();
        std::fs::write(d.join("loose.txt"), b"x").unwrap();
        for f in ["a", "a.thumbnails", "a.x.y", "b", "b.thumbnails", "b.highlights", "junk", ".hidden", "a.metadata.d"] {
            std::fs::create_dir_all(d.join(f).join("sub")).unwrap();
            std::fs::write(d.join(f).join("sub/f"), b"x").unwrap();
        }
        cleanup_intermediate_files(d);
        for f in ["a", "a.thumbnails", "a.x.y", "a.metadata.d", "loose.txt", "a.metadata"] {
            assert!(d.join(f).exists(), "{f} removed");
        }
        for f in ["b", "b.thumbnails", "b.highlights", "junk", ".hidden"] {
            assert!(!d.join(f).exists(), "{f} kept");
        }
    }
    use serde_json::json;

    #[test]
    fn an_explicit_paper_size_stamps_the_size_and_moves_the_layout_tick() {
        let a = [0x11; 16];
        assert_eq!(blank_page_sized(&a, "Layer 1", DEFAULT_PAPER), blank_page(&a, "Layer 1"));
        let b = blank_page_sized(&a, "Layer 1", (954.0, 1696.0));
        let hx = hex::encode(&b);
        let w = hex::encode(954f64.to_le_bytes()) + &hex::encode(1696f64.to_le_bytes());
        assert!(hx.contains(&format!("5c08000000{}{}", hex::encode(954u32.to_le_bytes()), hex::encode(1696u32.to_le_bytes()))));
        assert!(hx.contains(&format!("7c10000000{w}")));
        assert!(hx.contains(&format!("8c01180000001f000e2c10000000{w}")));
        assert!(hx.contains("9c01090000001f000f2c0100000001"));
        assert_eq!(b.len(), blank_page(&a, "Layer 1").len());
    }

    #[test]
    fn uuid_v5_matches_python() {
        // python3 -c "import uuid; print(uuid.uuid5(uuid.NAMESPACE_X500, 'abc'))"
        assert_eq!(hex::encode(uuid_v5(&X500, b"abc")), "53e882a663b1578b8bf18f0878cfa6b7");
    }

    #[test]
    fn blank_page_follows_the_trace() {
        let a = [0x11u8; 16];
        let b = blank_page(&a, "Layer 1");
        // Block lengths from page-edits-open.md C: 25, 7, 25, 155, 16, 28, 35, 26.
        let mut p = 43;
        let mut lens = Vec::new();
        while p < b.len() {
            let n = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
            lens.push((b[p + 7], n));
            p += 8 + n;
        }
        assert_eq!(p, b.len());
        assert_eq!(lens, [(9, 25), (0, 7), (10, 25), (13, 155), (1, 16), (2, 28), (2, 35), (4, 26)]);
        // Our own reader takes it, with the author at index 1 and the layer label.
        let f = crate::lines::File::read(&b).unwrap();
        assert_eq!(f.write(), b);
    }

    /// storePage of a new scene: the app's writer turns the held blank scene (loads 0) into the
    /// page page-edits-open.md C traces, byte for byte, for every size and layout mode.
    #[test]
    fn a_new_scene_is_stored_as_the_traced_page() {
        let a = [0x11u8; 16];
        for (paper, mode) in [(DEFAULT_PAPER, 1), (DEFAULT_PAPER, 0), (DEFAULT_PAPER, 2), ((954.0, 1696.0), 1), ((954.0 * (227.0 / 264.0), 1696.0 * (227.0 / 264.0)), 1)] {
            let held = blank_scene_layout(&a, "Layer 1", paper, mode);
            let stored = crate::lines::store::store_bytes(&held).unwrap();
            assert_eq!(stored, blank_page_layout(&a, "Layer 1", paper, mode), "{paper:?} {mode}");
            // ui flush_stores sends the held length with the page's lock; the store keeps it.
            assert_eq!(stored.len(), held.len());
        }
    }

    #[test]
    fn page_ids_must_be_plain_names() {
        for bad in ["", ".", "..", "../x", "a/b", "a\\b"] {
            assert!(safe(bad).is_err(), "{bad}");
        }
        assert!(safe("6f0d6a6e-0000-4000-8000-000000000000").is_ok());
    }

    /// The library-load stale resource cleanup (FUN_1404cbe00, FUN_140556210): live page A's
    /// unreferenced image goes with a tombstone, the referenced one stays, a non-UUID name and
    /// deleted page B are left alone.
    #[test]
    fn stale_resources_are_cleaned_on_live_pages_only() {
        let a = "aaaaaaaa-0000-4000-8000-000000000001";
        let b = "bbbbbbbb-0000-4000-8000-000000000002";
        let u1 = "11111111-0000-4000-8000-000000000001.png";
        let u2 = "22222222-0000-4000-8000-000000000002.jpg";
        let d = "dddddddd-0000-4000-8000-00000000000d";
        let coll = "00000000-0000-4000-8000-00000000000c";
        let setup = |rm: Option<Vec<u8>>| {
            let t = tempdir::Dir::new();
            std::fs::write(t.0.join(format!("{d}.content")), serde_json::to_vec(&json!({"fileType": "notebook", "pages": [a]})).unwrap()).unwrap();
            std::fs::write(t.0.join(format!("{d}.metadata")), br#"{"visibleName":"d","type":"DocumentType","lastModified":"1"}"#).unwrap();
            let res = t.0.join(d).join(a);
            std::fs::create_dir_all(&res).unwrap();
            if let Some(rm) = rm {
                std::fs::write(t.0.join(d).join(format!("{a}.rm")), rm).unwrap();
            }
            for f in [u1.to_owned(), format!("{u1}.tombstone"), u2.to_owned(), format!("{u2}.deleted"), "notauuid.png".into()] {
                std::fs::write(res.join(f), b"x").unwrap();
            }
            for p in [a, b] {
                std::fs::write(t.0.join(d).join(format!("{p}.staleresources")), b"").unwrap();
            }
            t
        };
        let page = crate::images::page_with(&[([7; 16], u1.to_owned())], &[]);
        let t = setup(Some(page.clone()));
        let entries = crate::library::load(&t.0);
        cleanup_stale_resources(&t.0, &entries);
        let res = t.0.join(d).join(a);
        assert!(res.join(u1).exists() && !res.join(format!("{u1}.tombstone")).exists(), "referenced: kept, tombstone cleared");
        assert!(!res.join(u2).exists() && !res.join(format!("{u2}.deleted")).exists());
        assert_eq!(std::fs::read(res.join(format!("{u2}.tombstone"))).unwrap(), b"", "unreferenced: an empty tombstone");
        assert!(res.join("notauuid.png").exists());
        assert!(!t.0.join(d).join(format!("{a}.staleresources")).exists(), "live page: marker cleared");
        assert!(t.0.join(d).join(format!("{b}.staleresources")).exists(), "deleted page: marker kept");

        // A conflict copy of the page: nothing is touched.
        let t = setup(Some(page));
        std::fs::write(t.0.join(d).join(format!("{a}.rm.remote")), b"x").unwrap();
        cleanup_stale_resources(&t.0, &crate::library::load(&t.0));
        assert!(t.0.join(d).join(a).join(u2).exists() && t.0.join(d).join(format!("{a}.staleresources")).exists());

        // UX-FIX: a .rm that does not parse, or is missing, deletes nothing (the app deletes
        // every image); the images, their markers and tombstones stay, and the marker goes.
        for rm in [Some(b"garbage".to_vec()), None] {
            let t = setup(rm);
            cleanup_stale_resources(&t.0, &crate::library::load(&t.0));
            let res = t.0.join(d).join(a);
            for f in [u1.to_owned(), format!("{u1}.tombstone"), u2.to_owned(), format!("{u2}.deleted")] {
                assert!(res.join(&f).exists(), "{f} kept");
            }
            assert!(!res.join(format!("{u2}.tombstone")).exists(), "no new tombstone");
            assert!(!t.0.join(d).join(format!("{a}.staleresources")).exists(), "marker cleared");
        }

        // A marker under a collection that sorts first stops the chain before D.
        let t = setup(None);
        std::fs::write(t.0.join(format!("{coll}.metadata")), br#"{"visibleName":"c","type":"CollectionType","lastModified":"1"}"#).unwrap();
        std::fs::create_dir_all(t.0.join(coll)).unwrap();
        std::fs::write(t.0.join(coll).join(format!("{a}.staleresources")), b"").unwrap();
        cleanup_stale_resources(&t.0, &crate::library::load(&t.0));
        assert!(t.0.join(d).join(a).join(u2).exists(), "D was never reached");
    }

    #[test]
    fn only_rm_files_are_recovered_and_the_content_is_stored() {
        let t = tempdir::Dir::new();
        let (a, n, m) = ("aaaaaaaa-0000-4000-8000-000000000001", "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d", "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4e");
        let c = json!({"fileType": "notebook", "formatVersion": 2, "cPages": {"pages": [{"id": a, "idx": {"timestamp": "1:2", "value": "ba"}}]}});
        std::fs::write(t.0.join("D.content"), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(t.0.join("D.metadata"), br#"{"visibleName":"d","type":"DocumentType","lastModified":"1"}"#).unwrap();
        std::fs::create_dir_all(t.0.join("D")).unwrap();
        for f in [format!("{a}.rm"), format!("{n}.rm"), format!("{m}-metadata.json"), format!("{m}.rm.tmp"), format!("{m}.RM")] {
            std::fs::write(t.0.join("D").join(f), b"").unwrap();
        }
        let lib = Library { dir: &t.0, author: uuid_v5(&X500, b"client") };
        assert!(recover_unmapped_pages(&lib, "D").unwrap());
        let c: Value = serde_json::from_slice(&std::fs::read(t.0.join("D.content")).unwrap()).unwrap();
        let ids: Vec<&str> = c["cPages"]["pages"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(ids, [a, n]);
        assert_eq!(c["pageCount"], 2);
        assert!(!recover_unmapped_pages(&lib, "D").unwrap(), "nothing left to recover");
    }

    fn library() -> (tempdir::Dir, [u8; 16]) {
        let t = tempdir::Dir::new();
        let c = json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 3, "pages": ["A", "B", "C"]});
        std::fs::write(t.0.join("D.content"), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(t.0.join("D.metadata"), br#"{"visibleName":"d","type":"DocumentType","lastOpenedPage":1,"lastModified":"1"}"#).unwrap();
        std::fs::write(t.0.join("D.pagedata"), "Blank\nLined\nGrid\n").unwrap();
        std::fs::create_dir_all(t.0.join("D")).unwrap();
        std::fs::create_dir_all(t.0.join("D.thumbnails")).unwrap();
        for p in ["A", "B", "C"] {
            std::fs::write(t.0.join("D").join(format!("{p}.rm")), p).unwrap();
            std::fs::write(t.0.join("D.thumbnails").join(format!("{p}.png")), p).unwrap();
        }
        (t, uuid_v5(&X500, b"client"))
    }

    fn content(dir: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(dir.join("D.content")).unwrap()).unwrap()
    }

    fn live(dir: &Path) -> Vec<String> {
        crate::content::pages(&std::fs::read(dir.join("D.content")).unwrap(), "").into_iter().map(|p| p.0).collect()
    }

    fn hello() -> Vec<crate::hwc::Block> {
        let w = crate::hwc::Word { rect: crate::hwc::Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, text: "Hello".into(), brk: false };
        vec![crate::hwc::Block { kind: crate::hwc::Kind::Paragraph, lines: vec![vec![w]] }]
    }

    /// hasContentsOnPage: a page file counts; a held scene counts only with items or root
    /// text, so a blank page held after a Quick sheet stamp is empty.
    #[test]
    fn contents_on_page_need_a_file_or_a_scene_with_something_in_it() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        std::fs::remove_file(t.0.join("D").join("C.rm")).unwrap();
        let none = Held::new();
        assert!(has_contents_on_page(&lib, "D", 0, &none));
        assert!(!has_contents_on_page(&lib, "D", 2, &none), "no file, no worker");
        assert!(!has_contents_on_page(&lib, "D", 3, &none), "no such page");
        let held = |b: Vec<u8>| Held::from([("C".to_string(), b)]);
        assert!(!has_contents_on_page(&lib, "D", 2, &held(blank_page(&author, LAYER_1))));
        assert!(!has_contents_on_page(&lib, "D", 2, &held(blank_page_layout(&author, LAYER_1, (954.0, 1696.0), 1))));
        let text = crate::hwc::apply::converted_page(&author, LAYER_1, DEFAULT_PAPER, 1, &hello()).unwrap();
        assert!(has_contents_on_page(&lib, "D", 2, &held(text)));
        let strokes = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm/Lines_v2.rm")).unwrap();
        assert!(has_contents_on_page(&lib, "D", 2, &held(strokes)));
    }

    /// `.metadata` without lastOpenedPage reads -1 (the Entry constructors' default): the format
    /// 1 upgrade then sets no `lastOpened` ("Invalid last page=-1"), so the edit's
    /// setCurrentPage writes the register's first value, counter 1, and the page into
    /// `.metadata`, where a key of 1 would have seeded the register at the upgrade.
    #[test]
    fn an_absent_last_opened_page_seeds_no_register() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        std::fs::write(t.0.join("D.metadata"), br#"{"visibleName":"d","type":"DocumentType","lastModified":"1"}"#).unwrap();
        add(&lib, "D", 3, 0, &Held::new()).unwrap();
        let c = content(&t.0);
        let ts = c["cPages"]["lastOpened"]["timestamp"].as_str().unwrap().to_owned();
        assert_eq!(ts.split_once(':').unwrap().1, "1", "{ts}");
        let meta: Value = serde_json::from_slice(&std::fs::read(t.0.join("D.metadata")).unwrap()).unwrap();
        assert!(meta["lastOpenedPage"].is_i64());
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        add(&lib, "D", 3, 1, &Held::new()).unwrap();
        let ts = content(&t.0)["cPages"]["lastOpened"]["timestamp"].as_str().unwrap().to_owned();
        assert_ne!(ts.split_once(':').unwrap().1, "1", "seeded at the upgrade, then moved: {ts}");
    }

    #[test]
    fn last_opened_page_sets_the_register_only_on_format_2() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let before = std::fs::read(t.0.join("D.content")).unwrap();
        set_last_opened_page(&lib, "D", 2).unwrap();
        // Format 1: .metadata only, the content is not upgraded.
        assert_eq!(std::fs::read(t.0.join("D.content")).unwrap(), before);
        let meta: Value = serde_json::from_slice(&std::fs::read(t.0.join("D.metadata")).unwrap()).unwrap();
        assert_eq!(meta["lastOpenedPage"], 2);
        // A page edit upgrades it; then the register follows the page, its counter + 1.
        add(&lib, "D", 3, 2, &Held::new()).unwrap();
        let reg = |c: &Value| (c["cPages"]["lastOpened"]["value"].clone(), c["cPages"]["lastOpened"]["timestamp"].as_str().unwrap().to_owned());
        let (_, ts) = reg(&content(&t.0));
        let (a, n) = ts.split_once(':').unwrap();
        set_last_opened_page(&lib, "D", 0).unwrap();
        let (v, ts2) = reg(&content(&t.0));
        assert_eq!(v, json!(live(&t.0)[0]));
        assert_eq!(ts2, format!("{a}:{}", n.parse::<u64>().unwrap() + 1));
        // The same page again changes nothing.
        let (c, m) = (std::fs::read(t.0.join("D.content")).unwrap(), std::fs::read(t.0.join("D.metadata")).unwrap());
        set_last_opened_page(&lib, "D", 0).unwrap();
        assert_eq!(std::fs::read(t.0.join("D.content")).unwrap(), c);
        assert_eq!(std::fs::read(t.0.join("D.metadata")).unwrap(), m);
    }

    #[test]
    fn a_page_added_after_root_text_takes_its_layout_mode() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        // B has a wide (1152) root text; a page added after it is laid out wide too.
        let wide = crate::hwc::apply::converted_page(&author, "Layer 1", DEFAULT_PAPER, 2, &hello()).unwrap();
        std::fs::write(t.0.join("D").join("B.rm"), &wide).unwrap();
        let a = add_converted(&lib, "D", 2, DEFAULT_PAPER, &hello(), &Held::new()).unwrap();
        assert_eq!((a.current, a.bytes), (2, wide));
        // After A, whose file has no root text, the worker's mode 1 holds.
        let a = add(&lib, "D", 1, 0, &Held::new()).unwrap();
        assert_eq!((a.current, a.bytes), (1, blank_scene_layout(&author, "Layer 1", DEFAULT_PAPER, 1)));
    }

    #[test]
    fn an_added_page_takes_the_reference_pages_paper_size() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        // C is a 954 x 1696 page; adding with C as the reference stamps that size.
        std::fs::write(t.0.join("D").join("C.rm"), blank_page_sized(&author, "Layer 1", (954.0, 1696.0))).unwrap();
        let a = add(&lib, "D", 3, 2, &Held::new()).unwrap();
        assert_eq!((a.current, a.bytes), (3, blank_scene_layout(&author, "Layer 1", (954.0, 1696.0), 1)));
        // A reference page that does not load gives no size.
        let a = add(&lib, "D", 0, 0, &Held::new()).unwrap();
        assert_eq!((a.current, a.bytes), (0, blank_scene_layout(&author, "Layer 1", DEFAULT_PAPER, 1)));
    }

    /// doAddPage copies the reference scene's doubles (G:928842) unrounded. A page made on a
    /// Paper Pro Move holds 954 x 1696 px x 227 / 264 dpi (devicescreen::Info paperSize on the
    /// tablet), whose f64 bytes the added page repeats in fields 7 and 8, with 820 x 1458 in
    /// field 5; from the disk and from a held scene alike.
    #[test]
    fn an_added_page_repeats_a_tablet_pages_unrounded_size() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let w = "74d145175da28940d964934d36c99640";
        let mut b = [0u8; 16];
        b.copy_from_slice(&hex::decode(w).unwrap());
        let tablet = (f64::from_le_bytes(b[..8].try_into().unwrap()), f64::from_le_bytes(b[8..].try_into().unwrap()));
        assert_eq!(tablet, (954.0 * (227.0 / 264.0), 1696.0 * (227.0 / 264.0)));
        std::fs::write(t.0.join("D").join("C.rm"), blank_page_sized(&[0x22; 16], "Layer 1", tablet)).unwrap();
        let a = add(&lib, "D", 3, 2, &Held::new()).unwrap();
        let hx = hex::encode(&a.bytes);
        assert!(hx.contains(&format!("5c08000000{}{}", hex::encode(820u32.to_le_bytes()), hex::encode(1458u32.to_le_bytes()))), "field 5 rounded");
        assert!(hx.contains(&format!("7c10000000{w}")), "field 7");
        assert!(hx.contains(&format!("8c01180000001f000e2c10000000{w}")), "field 8, stamped at 0:14");
        let stored = hex::encode(crate::lines::store::store_bytes(&a.bytes).unwrap());
        assert!(stored.contains(&format!("7c10000000{w}")) && stored.contains(&format!("8c01180000001f000e2c10000000{w}")), "the store keeps the doubles");
        let page = Open::new(&lib, "D").unwrap().edit.live()[3].to_string();
        let held: Held = [(page, a.bytes.clone())].into();
        let next = add(&lib, "D", 4, 3, &held).unwrap();
        assert_eq!(next.bytes, a.bytes, "a held page gives the same doubles");
    }

    /// The document view's Add page passes no reference page and, for a view opened from
    /// disk, no paper size (explicitPaperSize invalid): after a 954 x 1696 page it still gets
    /// the unstamped 1404 x 1872 page, and template Blank whatever the page before has.
    #[test]
    fn the_document_views_add_takes_no_size_from_the_current_page() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        std::fs::write(t.0.join("D").join("B.rm"), blank_page_sized(&author, "Layer 1", (954.0, 1696.0))).unwrap();
        set_template(&lib, "D", 1, "Lines").unwrap();
        let a = add_sized(&lib, "D", 2, DEFAULT_PAPER, &Held::new()).unwrap();
        assert_eq!((a.current, a.bytes), (2, blank_scene_layout(&author, "Layer 1", DEFAULT_PAPER, 1)));
        assert_eq!(template_for_page(&lib, "D", 1), "Lines");
        assert_eq!(template_for_page(&lib, "D", 2), "Blank");
    }

    /// storePage on a page with a stale marker: unlisted resources get `.deleted` (nothing is
    /// removed or tombstoned), listed ones lose it, and the marker goes.
    #[test]
    fn a_stored_page_marks_its_unlisted_resources_and_clears_the_stale_marker() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let a = add_sized(&lib, "D", 1, DEFAULT_PAPER, &Held::new()).unwrap();
        let (used, unused) = ("0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png", "1c6f6d4f-1b4f-4d58-8b47-4b2bf9b4b7e2.jpg");
        let res = t.0.join("D").join(&a.page);
        std::fs::create_dir_all(&res).unwrap();
        for n in [used, unused] {
            std::fs::write(res.join(n), b"x").unwrap();
        }
        std::fs::write(res.join(format!("{used}.deleted")), b"").unwrap();
        assert!(set_stale_marker(&t.0, &format!("D/{}", a.page)));
        let mut f = crate::lines::File::read(&a.bytes).unwrap();
        let table = crate::lines::images_table_add(None, [3; 16], used, crate::lines::Id { author: 1, counter: 99 }, Default::default()).unwrap();
        f.blocks.push(crate::lines::Block { tag: crate::lines::tag::SCENE_IMAGES_TABLE, version: 3, min_version: 3, extra_header: vec![], body: crate::lines::BlockBody::Raw(table) });
        // The picture is referenced by an inline object in the root text (pruneImageTable
        // keeps what an item or the text references; images.md 4).
        crate::images::add_root_text(&mut f, &[("a", 0), (&crate::images::braced(&[3; 16]), -1)], &[]);
        store_lines(&lib, "D", &[(a.page.clone(), f.write())]).unwrap();
        assert!(!t.0.join("D").join(format!("{}.staleresources", a.page)).exists());
        assert!(res.join(used).exists() && !res.join(format!("{used}.deleted")).exists());
        assert!(res.join(unused).exists() && res.join(format!("{unused}.deleted")).exists());
        assert!(!res.join(format!("{unused}.tombstone")).exists());
    }

    #[test]
    fn undoing_a_conversion_deletes_its_page() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let before = live(&t.0);
        let a = add_converted(&lib, "D", 2, DEFAULT_PAPER, &hello(), &Held::new()).unwrap();
        let (page, new) = (a.current, a.page.clone());
        store_lines(&lib, "D", &[(a.page, a.bytes)]).unwrap();
        assert!(t.0.join("D").join(format!("{new}.rm")).exists());
        assert_eq!(delete(&lib, "D", &[page], page - 1).unwrap(), 1);
        assert_eq!(live(&t.0), before);
        assert!(!t.0.join("D").join(format!("{new}.rm")).exists());
    }

    #[test]
    fn add_upgrades_and_inserts() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let a = add(&lib, "D", 1, 0, &Held::new()).unwrap();
        assert_eq!(a.current, 1);
        let c = content(&t.0);
        assert_eq!(c["formatVersion"], 2);
        assert_eq!(c["pageCount"], 4);
        assert!(c["sizeInBytes"].as_str().unwrap().parse::<u64>().unwrap() > 0);
        let l = live(&t.0);
        assert_eq!((l[0].as_str(), l[2].as_str()), ("A", "B"));
        assert_eq!(c["cPages"]["lastOpened"]["value"], l[1].as_str());
        assert_eq!(l[1], a.page);
        // The add writes no scene: its store and upload list the page without a file.
        assert!(!t.0.join("D").join(format!("{}.rm", a.page)).exists());
        assert_eq!(a.bytes, blank_scene_layout(&author, "Layer 1", DEFAULT_PAPER, 1));
        // .pagedata stays (page-edits.md 1.2).
        assert!(t.0.join("D.pagedata").exists());
        let m: Value = serde_json::from_slice(&std::fs::read(t.0.join("D.metadata")).unwrap()).unwrap();
        assert_eq!(m["lastOpenedPage"], 1);
        assert_ne!(m["lastModified"], "1");
    }

    /// doAddPage reads its reference page from memory: a page added a moment ago, whose `.rm`
    /// is not stored yet, still gives its paper size and its root text's layout mode.
    #[test]
    fn an_add_reads_held_scenes() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let mut held = Held::new();
        let first = add_sized(&lib, "D", 3, (954.0, 1696.0), &held).unwrap();
        assert!(!t.0.join("D").join(format!("{}.rm", first.page)).exists());
        held.insert(first.page.clone(), first.bytes);
        let second = add(&lib, "D", 4, 3, &held).unwrap();
        assert_eq!(second.bytes, blank_scene_layout(&author, "Layer 1", (954.0, 1696.0), 1));
        let conv = add_converted(&lib, "D", 5, DEFAULT_PAPER, &hello(), &Held::new()).unwrap();
        let wide = crate::hwc::apply::converted_page(&author, "Layer 1", DEFAULT_PAPER, 1, &hello()).unwrap();
        assert_eq!(conv.bytes, wide, "after a held page with no root text, mode 1");
        // A held converted page laid out wide (mode 2) makes the next add wide too.
        let w2 = crate::hwc::apply::converted_page(&author, "Layer 1", DEFAULT_PAPER, 2, &hello()).unwrap();
        held.insert(conv.page.clone(), w2);
        let after = add(&lib, "D", 6, 0, &held).unwrap();
        assert_eq!(after.bytes, blank_scene_layout(&author, "Layer 1", DEFAULT_PAPER, 2));
        let cold = add(&lib, "D", 7, 0, &Held::new()).unwrap();
        assert_eq!(cold.bytes, blank_scene_layout(&author, "Layer 1", DEFAULT_PAPER, 1), "the same add reading only the disk");
    }

    /// The store set's flush: the scene goes to disk, then pageStored's lastModified and the
    /// page's `modifed` (setModifiedTime) follow.
    #[test]
    fn a_store_writes_the_page_and_its_modified_time() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        let a = add(&lib, "D", 1, 0, &Held::new()).unwrap();
        let m0: Value = serde_json::from_slice(&std::fs::read(t.0.join("D.metadata")).unwrap()).unwrap();
        assert!(content(&t.0)["cPages"]["pages"].as_array().unwrap().iter().all(|p| p.get("modifed").is_none()));
        std::thread::sleep(std::time::Duration::from_millis(2));
        let n = store_lines(&lib, "D", &[(a.page.clone(), a.bytes.clone())]).unwrap().pages;
        // The store writes the held scene through the app's writer (lines::store).
        let stored = crate::lines::store::store_bytes(&a.bytes).unwrap();
        assert_eq!(n, [(a.page.clone(), stored.clone())]);
        assert_eq!(std::fs::read(t.0.join("D").join(format!("{}.rm", a.page))).unwrap(), stored);
        let c = content(&t.0);
        let p = c["cPages"]["pages"].as_array().unwrap().iter().find(|p| p["id"] == a.page.as_str()).unwrap().clone();
        let m: Value = serde_json::from_slice(&std::fs::read(t.0.join("D.metadata")).unwrap()).unwrap();
        assert_eq!(p["modifed"], m["lastModified"]);
        assert!(m["lastModified"].as_str().unwrap().parse::<u64>().unwrap() > m0["lastModified"].as_str().unwrap().parse::<u64>().unwrap());
        assert!(c["sizeInBytes"].as_str().unwrap().parse::<i64>().unwrap() > a.bytes.len() as i64);
    }

    #[test]
    fn delete_removes_files_and_refills() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        assert_eq!(delete(&lib, "D", &[1], 2).unwrap(), 1);
        assert!(!t.0.join("D/B.rm").exists());
        assert!(!t.0.join("D.thumbnails/B.png").exists());
        assert_eq!(live(&t.0), ["A", "C"]);
        delete(&lib, "D", &[0, 1], 1).unwrap();
        let l = live(&t.0);
        assert_eq!(l.len(), 1);
        assert_eq!(std::fs::read(t.0.join("D").join(format!("{}.rm", l[0]))).unwrap(), blank_page(&author, "Layer 1"));
    }

    /// deletePageFiles' stale resource marker: set before the removals, cleared with the
    /// resource folder, and both kept when the `.rm` cannot be removed.
    #[test]
    fn page_resources_go_under_a_stale_marker() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        std::fs::create_dir_all(t.0.join("D/B")).unwrap();
        std::fs::write(t.0.join("D/B/img.png"), b"x").unwrap();
        delete_page_files(&lib, "D", "B").unwrap();
        assert!(!t.0.join("D/B").exists() && !t.0.join("D/B.staleresources").exists());

        std::fs::create_dir_all(t.0.join("D/C")).unwrap();
        std::fs::remove_file(t.0.join("D/C.rm")).ok();
        std::fs::create_dir_all(t.0.join("D/C.rm")).unwrap();
        delete_page_files(&lib, "D", "C").unwrap();
        assert!(t.0.join("D/C").is_dir(), "the .rm removal failed: resources stay");
        assert_eq!(std::fs::read(t.0.join("D/C.staleresources")).unwrap(), b"", "and so does the empty marker");
        assert!(!crate::sync::entry_files(&t.0, "D").iter().any(|f| f.contains("staleresources")), "never synced");
    }

    /// cleanupResources and renameEntries on a page copy: tombstones go, `.deleted` resources go
    /// unless the source page is stale, and only a stale source leaves the copy marked.
    #[test]
    fn a_page_copy_cleans_its_resources() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        for f in ["img.png", "old.png", "old.png.deleted", "gone.png.tombstone"] {
            std::fs::create_dir_all(t.0.join("D/A")).unwrap();
            std::fs::write(t.0.join("D/A").join(f), b"x").unwrap();
        }
        let names = |p: &Path| -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(p).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        copy_page_files(&lib, "D", "A", "D", "N1").unwrap();
        assert_eq!(names(&t.0.join("D/N1")), ["img.png"]);
        assert!(!t.0.join("D/N1.staleresources").exists());

        std::fs::write(t.0.join("D/A.staleresources"), b"").unwrap();
        copy_page_files(&lib, "D", "A", "D", "N2").unwrap();
        assert_eq!(names(&t.0.join("D/N2")), ["img.png", "old.png", "old.png.deleted"]);
        assert!(t.0.join("D/N2.staleresources").exists(), "a stale source leaves the copy stale");
        assert_eq!(names(&t.0.join("D/A")).len(), 4, "the source is untouched");
    }

    #[test]
    fn move_and_duplicate() {
        let (t, author) = library();
        let lib = Library { dir: &t.0, author };
        assert_eq!(move_pages(&lib, "D", &[0], 3, 0).unwrap(), 2);
        assert_eq!(live(&t.0), ["B", "C", "A"]);
        let (cur, copied) = copy(&lib, "D", &[2], "D", 3, 0).unwrap();
        assert_eq!((cur, copied), (0, vec!["A".to_string()]));
        let l = live(&t.0);
        assert_eq!(l.len(), 4);
        assert_eq!(std::fs::read(t.0.join("D").join(format!("{}.rm", l[3]))).unwrap(), b"A");
        assert!(t.0.join("D.thumbnails").join(format!("{}.png", l[3])).exists());
        assert!(!t.0.join(".workarea").read_dir().unwrap().next().is_some());
    }

    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Dir {
                let p = std::env::temp_dir().join(format!("rmclient-pageedit-{}", uuid::Uuid::new_v4()));
                std::fs::create_dir_all(&p).unwrap();
                Dir(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
}
