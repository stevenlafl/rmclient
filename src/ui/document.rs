//! The document view: DocumentView.qml and DocumentViewport.qml (docs/app/main.md 10.1, 10.2),
//! drawing pages with crate::scene. This slice shows pages and moves between them, searches
//! them (super::searchbar), types on note pages in text mode (ui/textmode.rs), has the
//! selection tool (ui::selection, docs/traces/selection.md) with the page's undo stack
//! (crate::undo) and opens the layers foldout (ui/layers.rs).

use crate::ink::{Canvas, Xform};
use crate::scene;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, TextureHandle, Vec2};
use std::path::Path;
use super::pal;
use super::textmode::{self, TextMode};

// The context menu, link clicks, pinch, scrollbars and the loading indicator (main.md 10.1, 10.2).
mod viewbits;

const TOP_PADDING: f32 = 10.0;
const BOTTOM_PADDING: f32 = 100.0;
const MIN_SCALE: f64 = 0.5;
const MAX_SCALE: f64 = 6.0;
const PAGE_LABEL_MS: f64 = 3.0;
/// The header NavigationBar: a 48 px button row in 8 px of padding (ark tokens
/// NavigationBar.qml primary.container spacing 8; tertiary Button 24 + 2 x 12).
const HEADER_H: f32 = 64.0;
const NAV_PAD: f32 = 8.0;
const NAV_BUTTON: Vec2 = Vec2::new(72.0, 48.0);
const NAV_ICON: f32 = 24.0;
/// ENHANCEMENT: the format bar's distance from the bottom of the view (the page label's).
const FMTBAR_MARGIN: f32 = 24.0;

/// What the shell must do after a frame.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// hide(): the sheet closes; the shell runs close() (setLastOpenedPage).
    Close,
    /// The Page overview button: openPageOverview() (main.md 10.1).
    Overview,
    /// hwcButton with no item selection: convertPageToTextAction.
    Convert,
    /// newPageButton: actions.createNewAction.trigger() (DocumentView.qml:725-735).
    AddPage,
    /// A text action went through page `index`'s scene action stack: the stack's changed()
    /// defers the page's store and thumbnail (onModifiedPageId, FUN_140565180).
    PageEdited(usize),
    /// An action triggered from the view: one of the selection's contextual buttons (onCut,
    /// onCopy, onConvert, onDeleteSelection, DocumentViewport.qml 1295-1298) or a context menu
    /// item's triggered() (viewbits.rs).
    Act(super::actions::A),
    /// SceneLinkHandler.onOpenUrl: PlatformHelpers.openUrl(url) (viewbits.rs).
    OpenUrl(String),
    /// layersButton: layersFoldout.visible = !layersFoldout.visible (DocumentView.qml:673).
    Layers,
}

/// The current page's scene held for editing, with its action stack (scene +0x368). One per
/// page view: goToPageId destroys the SceneController, and with no other cache token the
/// Scene and its history go with it (inferred, docs/traces/selection.md 4).
struct Editor {
    page: String,
    /// The bytes it was loaded from or last wrote, to notice another writer (a sync's merge,
    /// a conversion) replacing the page.
    bytes: Vec<u8>,
    scene: crate::sceneedit::PageScene,
    stack: crate::undo::Stack<crate::sceneedit::PageScene>,
}

pub struct DocumentView {
    pub id: String,
    pub name: String,
    pub(crate) doc: scene::Doc,
    pub current: usize,
    /// lastOpenedPage when the document was opened, to tell whether close changes it.
    pub opened_page: usize,
    /// The worker's deferred thumbnail set (DocumentWorker +0x6f8): ids of pages added since
    /// the last flush (FUN_140565180 from doAddPage and onModifiedPageNumber), and when its 30 s timer
    /// was last restarted.
    pub deferred: Vec<String>,
    pub deferred_at: Option<f64>,
    /// The worker's deferred line stores (worker +0x730): page ids, when the first one joined
    /// (the set's QElapsedTimer) and when the timer fires.
    pub stores: Vec<String>,
    pub stores_first: Option<f64>,
    pub stores_due: Option<f64>,
    /// DocumentLockManager: the last stored size of each page stored while open (the map at
    /// +0x50, never cleared by the timeout), and when its upload timer fires.
    pub lock_pending: std::collections::HashMap<String, u64>,
    pub lock_due: Option<f64>,
    /// scaleFactor (setZoom), 1 on open.
    pub scale_factor: f64,
    /// The scene point at the viewport's centre.
    center: (f64, f64),
    centred: bool,
    loaded: Option<(usize, scene::Page)>,
    load_error: Option<String>,
    /// The book's renderer initializing off the UI thread (open): the thread's result is the
    /// first load's documentError, if any. Until it ends the page is not loaded.
    init: Option<std::thread::JoinHandle<Option<crate::docload::LoadErrorType>>>,
    /// The Page::StatusCode a refused store left on each page (storeLinesForPageUnprotected
    /// FUN_140570230): its scene stays held, PageErrorOverlay shows over it, and the store set
    /// passes it by ("page {} not ready after update") until the page is loaded again.
    pub page_status: std::collections::HashMap<String, crate::lines::store::PageStatus>,
    pub user_id: String,
    /// The PDF refused this view's password (or none): the shell locks the document.
    pub invalid_password: bool,
    tex: Option<(TextureHandle, (usize, u64, [i64; 4]))>,
    label_until: f64,
    /// The height of a notification bar along the bottom (hwcFullPage), which the page label
    /// sits above (DocumentView.qml 412).
    pub bottom_bar: f32,
    viewport: Rect,
    /// The PageOverview sheet while it is visible.
    pub overview: Option<super::overview::PageOverview>,
    /// SearchResultsHeader and its controller.
    pub search: super::searchbar::SearchBar,
    /// The page the search bar last saw (its currentPage binding and Connections).
    search_page: usize,
    /// A hit's rect to scroll into view once the page is centred (resultLocationChanged).
    scroll_to: Option<crate::search::Rect>,
    /// The highlights the page texture was drawn with.
    highlights: Vec<(crate::search::Rect, bool)>,
    /// Text mode was editing last frame (onEditingTextChanged fires on the change).
    text_was_editing: bool,
    /// A press placed the text cursor and the button is still down (mainMouse dragging).
    text_selecting: bool,
    /// No widget had keyboard focus last frame (the viewport had the keys).
    keys_free: bool,
    /// An action moved the text cursor outside the key handler: onTextCursorPositionChanged
    /// scrolls it into view on the next frame, which knows the view.
    follow_pending: bool,
    /// Text mode (DocumentView textMode).
    pub text: TextMode,
    /// ENHANCEMENT: the header's Undo and Redo buttons as last drawn.
    pub undo_buttons: Vec<(super::actions::A, Rect)>,
    /// The library author (the scene's setAuthor UUID), for text edits.
    pub author: [u8; 16],
    /// DocumentView.selectionMode.
    pub selection_mode: bool,
    /// selectionMouse and the SceneSelectionHandler.
    pub tool: super::selection::Tool,
    editor: Option<Editor>,
    /// Pages whose scene an edit changed since the shell last asked (the stack's changed()
    /// signal, onModifiedPageId), by page id.
    edited: Vec<String>,
    /// The view mapping as of the last frame.
    pub(crate) view: Option<super::selection::View>,
    /// Per page, a hash of the page file the held scene already contains (the file an edit
    /// started from, or the one a store wrote), so only a file a sync replaced is read into a
    /// held page (the app's dirty mark).
    pub file_base: std::collections::HashMap<String, u64>,
    /// Context menu, links, pinch, scrollbars, loading indicator (viewbits.rs).
    pub(crate) bits: viewbits::Bits,
    /// LayersFoldout while it is visible, and the layers button's rect on the last frame (None
    /// when the button is hidden).
    pub layers: Option<super::layers::Foldout>,
    pub layers_button: Option<Rect>,
    /// Shown in a ChildWindow, not the main window: no Back button (DocumentView.qml:559).
    pub child: bool,
    /// Pages stored since the document opened. The app keeps a page's scene in memory across
    /// its stores and the writer adds one load without storing it back, so the file holds the
    /// scene's loads plus one; rmclient drops a stored page from memory, so reading that file
    /// back takes the one off (disk_scene).
    stored_this_open: std::collections::HashSet<String>,
    /// Scenes of other pages of this document, with the bytes they were last written as: the
    /// app's scene cache keeps a page's scene (and so its clock) while the document is open,
    /// though goToPageId drops its history.
    stash: std::collections::HashMap<String, (Vec<u8>, crate::sceneedit::PageScene)>,
}

/// Stored page bytes with PageStats loads one lower: the scene the writer wrote them from.
/// Bytes that do not read are returned as they are.
fn scene_of_stored(b: &[u8]) -> Vec<u8> {
    let Ok(mut f) = crate::lines::File::read(b) else { return b.to_vec() };
    for blk in &mut f.blocks {
        if let crate::lines::BlockBody::PageStats(p) = &mut blk.body {
            p.fields[0] = p.fields[0].map(|n| n.saturating_sub(1));
        }
    }
    f.write()
}

pub fn file_hash(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

impl DocumentView {
    /// open(document) (DocumentView.qml:83-91, DocumentViewport open): goToPage(lastOpenedPage),
    /// scaleFactor 1, centre the focal point.
    pub fn open(dir: &Path, id: &str, name: &str, last_opened_page: i64, now: f64, password: Option<String>) -> DocumentView {
        let mut doc = scene::Doc::open(dir, id);
        doc.password = password;
        // The SceneView's load: acquireDocumentWorker behaviour 2 (setDocumentWrapper,
        // 0x140457d9b), loadDocument(Unconditional). It passes a crash marker and a recorded
        // load error, so opening is how the user gets a PotentiallyUnstable book back. A failed
        // initialize shows on the page (the viewer's page render meets it again).
        // An EPUB whose renderer has to initialize (a rebuild when it has no index, seconds)
        // does it on a thread, as the app's DocumentWorker runs every load: first the
        // pageSelection's NotIfPreviouslyFailed load the open queued ahead (App::open_unlocked
        // leaves it to this thread), whose documentError the thread returns, then this
        // Unconditional one. Meanwhile the page is not loaded, so the viewport is loading
        // (is_loading) and the LoadingIndicator runs, as documentViewport.isLoading shows it
        // while the page is not ready (DocumentViewport.qml:202-206, DocumentView.qml:818-822).
        let ft = doc.file_type();
        let init = if crate::docload::initializes(dir, id, ft, crate::docload::LoadType::NotIfPreviouslyFailed) {
            let (dir, id, password) = (dir.to_path_buf(), id.to_string(), doc.password.clone());
            Some(std::thread::spawn(move || {
                let first = match crate::docload::ensure(&dir, &id, ft, password.as_deref(), crate::docload::LoadType::NotIfPreviouslyFailed) {
                    Err(crate::docload::Failure::Error(t)) => Some(t),
                    _ => None,
                };
                if let Err(e) = crate::docload::ensure(&dir, &id, ft, password.as_deref(), crate::docload::LoadType::Unconditional) {
                    log::debug!("renderer of {id}: {e:#}");
                }
                first
            }))
        } else {
            if let Err(e) = crate::docload::ensure(dir, id, ft, doc.password.as_deref(), crate::docload::LoadType::Unconditional) {
                log::debug!("renderer of {id}: {e:#}");
            }
            None
        };
        let mut v = DocumentView {
            id: id.into(),
            name: name.into(),
            doc,
            current: 0,
            opened_page: 0,
            deferred: Vec::new(),
            deferred_at: None,
            stores: Vec::new(),
            stores_first: None,
            stores_due: None,
            lock_pending: Default::default(),
            lock_due: None,
            scale_factor: 1.0,
            center: (0.0, 0.0),
            centred: false,
            loaded: None,
            load_error: None,
            init,
            page_status: Default::default(),
            user_id: String::new(),
            invalid_password: false,
            tex: None,
            label_until: now + PAGE_LABEL_MS,
            bottom_bar: 0.0,
            viewport: Rect::NOTHING,
            overview: None,
            search: super::searchbar::SearchBar::new(0),
            search_page: 0,
            scroll_to: None,
            highlights: Vec::new(),
            text_was_editing: false,
            text_selecting: false,
            keys_free: true,
            follow_pending: false,
            text: TextMode::default(),
            undo_buttons: Vec::new(),
            author: [0; 16],
            selection_mode: false,
            tool: Default::default(),
            editor: None,
            edited: Vec::new(),
            view: None,
            file_base: Default::default(),
            bits: Default::default(),
            layers: None,
            layers_button: None,
            child: false,
            stored_this_open: Default::default(),
            stash: Default::default(),
        };
        // goToPage(n) rejects n < 0 or n > pageCount ("bad page"); a value past the end is
        // then not a page and setLastOpenedPage clamps on close.
        let n = last_opened_page.max(0) as usize;
        v.current = n.min(v.doc.pages.len().saturating_sub(1));
        v.opened_page = n;
        v.search = super::searchbar::SearchBar::new(v.current);
        v.search_page = v.current;
        v
    }

    /// The page list again after a page edit, with `current` as the current page; the
    /// loaded scene and texture are dropped so the page is drawn from disk.
    pub fn reload(&mut self, current: usize) {
        // The held scene and its history stay while the page and its bytes do (editor()).
        self.end_item_selection();
        let password = self.doc.password.take();
        let mut pending = std::mem::take(&mut self.doc.pending);
        self.doc = scene::Doc::open(&self.doc.dir.clone(), &self.id);
        self.doc.password = password;
        // A page deleted since keeps nothing in memory.
        pending.retain(|p, _| self.doc.pages.iter().any(|(q, _)| q == p));
        self.doc.pending = pending;
        self.current = current.min(self.doc.pages.len().saturating_sub(1));
        self.loaded = None;
        self.tex = None;
        // The editor stays: attach reopens it when the page's bytes changed (text_editor).
    }

    /// A sync's onEntryUpdate for this open document, `pages` being its updated page ids. The
    /// entry is read from disk again (updateFromDisk; loadAuxiliaryData mode 2 keeps the worker
    /// and its renderer, so the PDF the view loaded stays). Each updated page was marked dirty
    /// (setPageDirty FUN_140668370) and Document::updatedPages asks the worker to reload the
    /// ones it holds (requestUpdatePages FUN_14056df40: an UpdateLinesForPage job per cached
    /// page, whose clearDirtyAndUpdateIfNeeded FUN_140556a00 reads the page file into the
    /// page's scene). That read keeps what the scene holds (lines::merge), so a page the view
    /// holds unstored keeps its held content with the downloaded file's read into it, and stays
    /// held for the next store. The view then follows the page list as DocumentViewport.qml
    /// 330-339 does on Document::pageMapChanged (emitted by the pageMapMerged handler
    /// FUN_14065aff0, docs/traces/document-open.md 6): it stays on the current page's ID, else
    /// goes to the document's lastOpenedPage (library::current_page); setCurrentPage ignores an index outside the pages
    /// (677-681), so the index then stays, kept inside the list.
    pub fn sync_updated(&mut self, pages: &[String], now: f64) {
        self.end_item_selection();
        for p in pages {
            self.read_file_into_held(p);
        }
        let pdf = self.doc.pdf.clone();
        let id = self.doc.pages.get(self.current).map(|p| p.0.clone());
        self.reload(self.current);
        let target = match id.and_then(|id| self.doc.pages.iter().position(|(q, _)| *q == id)) {
            Some(i) => Some(i),
            None => {
                // Document::lastOpenedPage (FUN_140660ca0): the cPages lastOpened register's
                // live page, else `.metadata` lastOpenedPage, clamped at 0.
                let read = |ext: &str| -> serde_json::Value {
                    std::fs::read(self.doc.dir.join(format!("{}.{ext}", self.id))).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
                };
                let meta = crate::library::metadata_last_opened_page(read("metadata").get("lastOpenedPage"));
                usize::try_from(crate::library::current_page(&read("content"), meta)).ok()
            }
        };
        if let Some(n) = target {
            self.go_to_page(n, now);
        }
        if self.doc.is_pdf || self.doc.is_epub {
            self.doc.pdf = pdf;
        }
    }

    /// clearDirtyAndUpdateIfNeeded for a held page: when a page file exists on disk, it is read
    /// into the held scene (lines::merge::read_into). A held page is one rmclient made or edited
    /// (an added or converted page, or a layers edit, which starts from the page file) and has
    /// not stored yet, so the file holds either what the held scene already has or what a sync
    /// brought, which is what the app's dirty mark (setPageDirty, or the `<id>.dirty` token sync
    /// writes) records. Returns whether the held page changed.
    pub fn read_file_into_held(&mut self, page: &str) -> bool {
        let Some(held) = self.doc.pending.get(page) else { return false };
        let Ok(file) = std::fs::read(self.doc.dir.join(&self.id).join(format!("{page}.rm"))) else { return false };
        if self.file_base.get(page) == Some(&file_hash(&file)) {
            return false;
        }
        if crate::lines_legacy::legacy_version(&file).is_some() {
            // A legacy file goes through the legacy reader, whose scene reset (FUN_1408a5060)
            // drops what the scene held, then migratePage and setAuthor
            // (clearDirtyAndUpdateIfNeeded, G:927396-927397).
            let i = self.doc.pages.iter().position(|p| p.0 == page).unwrap_or(usize::MAX);
            return match self.doc.held_legacy(i, &file, &self.author) {
                Ok((b, _)) => {
                    log::info!("clearDirtyAndUpdateIfNeeded - Dirty doc: {} page: {page}: reloaded lines with success", self.id);
                    self.doc.pending.insert(page.to_string(), b);
                    self.file_base.insert(page.to_string(), file_hash(&file));
                    self.loaded = None;
                    self.tex = None;
                    true
                }
                Err(e) => {
                    log::warn!(" - error when reloading {page}: {e:#}");
                    false
                }
            };
        }
        match crate::lines::merge::read_into(held, &file) {
            Ok(merged) => {
                log::info!("clearDirtyAndUpdateIfNeeded - Dirty doc: {} page: {page}: reloaded lines with success", self.id);
                self.doc.pending.insert(page.to_string(), merged);
                self.loaded = None;
                self.tex = None;
                true
            }
            Err(e) => {
                log::warn!(" - error when reloading {page}: {e:#}");
                false
            }
        }
    }

    /// The current page's scene changed in memory: draw it again from `doc.pending`.
    pub(super) fn page_edited(&mut self) {
        self.loaded = None;
        self.tex = None;
    }

    /// The SceneController's backgroundVisible as the loaded scene holds it (true before the
    /// page loads).
    pub fn background_visible_loaded(&self) -> bool {
        self.loaded.as_ref().filter(|(i, _)| *i == self.current).is_none_or(|(_, p)| p.background_visible())
    }

    /// isNotepage: no source page behind the current page.
    pub fn note_page(&self) -> bool {
        self.doc.source_index(self.current).is_none()
    }

    pub fn go_to_page(&mut self, n: usize, now: f64) {
        if n >= self.doc.pages.len() || n == self.current {
            return;
        }
        // goToPageId builds a fresh scene view and runs exitEditMode; the page change ends the
        // selection (onUpdatingChanged) and drops the page's scene and its history. The
        // scale factor and centre stay.
        self.text.exit();
        self.end_item_selection();
        self.reclaim_text();
        self.text.forget();
        if let Some(e) = self.editor.take() {
            self.stash.insert(e.page, (e.bytes, e.scene));
        }
        // The new page's SceneView asks loadLinesForPage for it; loadLinesForPageUnprotected
        // (FUN_140563d10) reloads a page whose status is neither Ready nor LoadError or
        // VersionError into the scene it holds (FUN_140573830 keeps it), and initPage
        // (FUN_140562980) sets Ready. Inferred: that the page change is what asks for the load.
        if let Some((pid, _)) = self.doc.pages.get(n) {
            self.page_status.remove(pid);
        }
        self.current = n;
        self.label_until = now + PAGE_LABEL_MS;
        self.centred = false;
    }

    /// Whether the renderer is still initializing on its thread.
    pub fn initializing(&self) -> bool {
        self.init.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// The renderer's thread once it has ended: Some(the first load's documentError), once.
    pub fn poll_init(&mut self) -> Option<Option<crate::docload::LoadErrorType>> {
        if self.init.as_ref().is_none_or(|h| !h.is_finished()) {
            return None;
        }
        let h = self.init.take()?;
        self.loaded = None;
        self.tex = None;
        Some(h.join().unwrap_or(None))
    }

    fn page(&mut self) -> Option<&scene::Page> {
        if self.initializing() {
            return None;
        }
        self.poll_init();
        if self.loaded.as_ref().is_none_or(|(i, _)| *i != self.current) {
            let (page, err) = self.doc.page(self.current);
            // A password failure is not a load error: the Document locks itself instead
            // (onInvalidPassword, pdf-password.md 1).
            if err.as_deref() == Some("incorrect password") {
                self.invalid_password = true;
                self.load_error = None;
            } else {
                self.load_error = err;
            }
            self.loaded = Some((self.current, page));
            self.tex = None;
        }
        self.loaded.as_ref().map(|(_, p)| p)
    }

    /// viewportScale (DocumentView.qml:318-319): note pages max(min(w, h - bottomPadding) /
    /// 1872, 0.4); otherwise min(w, h - bottomPadding) / max(paper height, content height).
    fn viewport_scale(&mut self, size: Vec2) -> f64 {
        let m = (size.x as f64).min(size.y as f64 - BOTTOM_PADDING as f64);
        if self.note_page() {
            (m / scene::DEFAULT_PAPER.1).max(0.4)
        } else {
            let h = self.page().map(|p| p.rect().3).unwrap_or(scene::DEFAULT_PAPER.1);
            m / h
        }
    }

    /// setZoom(s): sets scaleFactor and recentres.
    pub fn set_zoom(&mut self, s: f64) {
        self.scale_factor = s.clamp(MIN_SCALE, MAX_SCALE);
    }

    pub fn zoom_in(&mut self) {
        self.set_zoom((self.scale_factor * 1.2).min(MAX_SCALE));
    }
    pub fn zoom_out(&mut self) {
        self.set_zoom((self.scale_factor * 0.8).max(MIN_SCALE));
    }

    /// fitToWidthAction / fitToHeightAction: container size / (scene size x viewportScale).
    pub fn fit(&mut self, width: bool) {
        let size = self.viewport.size();
        if size.x <= 0.0 {
            return;
        }
        let vs = self.viewport_scale(size);
        let r = self.page().map(|p| p.rect()).unwrap_or((0.0, 0.0, scene::DEFAULT_PAPER.0, scene::DEFAULT_PAPER.1));
        let s = if width { size.x as f64 / (r.2 * vs) } else { size.y as f64 / (r.3 * vs) };
        self.set_zoom(s);
    }

    /// Draws the sheet over `rect`.
    pub fn ui(&mut self, ui: &mut egui::Ui, now: f64, can_edit: bool) -> Vec<Out> {
        let mut out = Vec::new();
        // Text mode belongs to the page it was entered on: a new current page (a reload after a
        // delete or a move) gets goToPageId's exitEditMode.
        if self.text.active && self.doc.pages.get(self.current).map(|p| p.0.as_str()) != self.text.page.as_deref() {
            self.text.exit();
        }
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, pal().surface);
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), HEADER_H));
        // Ctrl+F (DocumentView.qml:586-590) and the bar's own shortcuts come before the field.
        let mut ev = if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) { self.search.toggle() } else { Vec::new() };
        ev.extend(self.search.keys(ui));
        self.header(ui, header, can_edit, &mut out, &mut ev);
        // SearchResultsHeader onEditingTextChanged (58-63): a text edit starting hides the bar.
        let editing = self.text.active && self.text.editing;
        if editing && !self.text_was_editing && self.search.visible {
            ev.extend(self.search.dismiss());
        }
        self.text_was_editing = editing;
        self.search_frame(ui, now, ev);
        let view = Rect::from_min_max(Pos2::new(rect.min.x, header.max.y), rect.max);
        self.viewport = view;
        let resp = ui.interact(view, ui.scope_id().with("doc-viewport"), Sense::click_and_drag());
        let vs = self.viewport_scale(view.size());
        let scale = vs * self.scale_factor;
        let r = self.page().map(|p| p.rect()).unwrap_or((-702.0, 0.0, 1404.0, 1872.0));
        if !self.centred {
            self.center = (r.0 + r.2 / 2.0, (view.height() as f64 / 2.0 - TOP_PADDING as f64) / scale);
            self.centred = true;
        }
        if let Some(r) = self.scroll_to.take() {
            self.scroll_into_view(ui, view, scale, r);
        }
        self.input(ui, &resp, view, scale, now, can_edit, r, &mut out);
        self.bits_input(ui, &resp, view, scale, now, can_edit, &mut out);
        let scale = vs * self.scale_factor;
        if std::mem::take(&mut self.follow_pending) && self.text.active {
            self.follow_cursor(view, scale);
        }
        self.clamp(view, scale, r);
        self.view = Some(super::selection::View { rect: view, center: self.center, scale });
        self.paint(ui, view, scale);
        self.text_overlay(ui, view, scale, now, &mut out);
        self.format_bar(ui, view, now, &mut out);
        // The selection tool button shows only with canEditDocuments.
        if self.selection_mode && !can_edit {
            self.selection_mode = false;
            self.end_item_selection();
        }
        if self.selection_mode {
            self.selection_frame(ui, &resp, &mut out, can_edit);
        }
        if let Some(e) = self.load_error.clone() {
            self.error_overlay(ui, view, ("Unable to view page", "Try restarting your application or contact support if the problem persists"), &e);
        } else if let Some(st) = self.doc.pages.get(self.current).and_then(|(id, _)| self.page_status.get(id)) {
            // PageErrorOverlay.qml findTitleText / findContentText; the status carries no
            // details (an empty QString).
            let text = match st {
                crate::lines::store::PageStatus::TooLargeError => ("Stroke limit reached", "Please start a new page or erase something to make further changes"),
                crate::lines::store::PageStatus::StorageError => ("Unable to save page", "Try restarting your application or contact support if the problem persists"),
            };
            self.error_overlay(ui, view, text, "");
        }
        self.page_label(ui, view, now);
        self.bits_overlay(ui, view, rect, now);
        out
    }

    /// PageErrorOverlay.qml (document.md 4.2) with its title and text for the page's status:
    /// LoadError (a .rm the reader refuses or a PDF page that fails to load), or the
    /// TooLargeError and StorageError a refused store leaves. No background fill. The diagnostics column is anchored bottom with NaN margins, so Qt
    /// ignores the y and leaves it at the top of the overlay, over the title
    /// (docs/traces/qt-runtime.md row 5). Copied; moving it is a UX-FIX candidate for me to decide
    /// (docs/app/document.md 12).
    fn error_overlay(&self, ui: &egui::Ui, view: Rect, (title, text): (&str, &str), details: &str) {
        let p = ui.painter();
        let w = view.width() - 2.0 * 18.0;
        let title = p.layout(title.into(), FontId::proportional(18.0), pal().ink, w);
        let text = p.layout(text.into(), FontId::proportional(15.0), pal().ink, w);
        let total = title.size().y + text.size().y;
        let mut y = view.center().y - total / 2.0;
        for g in [title, text] {
            let x = view.center().x - g.size().x / 2.0;
            let h = g.size().y;
            p.galley(Pos2::new(x, y), g, pal().ink);
            y += h;
        }
        let page = self.doc.pages.get(self.current).map(|(id, _)| id.as_str()).unwrap_or("<pageid>");
        let lines = [
            ("Diagnostic information:".to_string(), true),
            (self.id.clone(), false),
            (page.to_string(), false),
            (details.to_string(), false),
            (self.user_id.clone(), false),
            (crate::api::user_agent(), false),
        ];
        let gal: Vec<_> = lines
            .into_iter()
            .map(|(t, bold)| {
                // The title line is bold in the app; rmclient has no bold face loaded (ISSUES).
                let _ = bold;
                p.layout(t, FontId::proportional(12.0), pal().ink, view.width())
            })
            .collect();
        let mut y = view.min.y;
        for g in gal {
            let x = view.center().x - g.size().x / 2.0;
            let h = g.size().y;
            p.galley(Pos2::new(x, y), g, pal().ink);
            y += h;
        }
    }

    /// The search's frame: the queued pages run for a few milliseconds, then the controller's
    /// events (openPage, resultLocationChanged) and page changes are applied until none is left.
    fn search_frame(&mut self, ui: &egui::Ui, now: f64, mut ev: Vec<crate::search::Event>) {
        if self.search.ctl.running {
            ev.extend(self.search.ctl.step(&self.doc, std::time::Duration::from_millis(8)));
            ui.ctx().request_repaint();
        }
        loop {
            if self.current != self.search_page {
                self.search_page = self.current;
                ev.extend(self.search.page_changed(self.current, self.doc.pages.len()));
            }
            if ev.is_empty() {
                break;
            }
            for e in std::mem::take(&mut ev) {
                match e {
                    // SearchResultsHeader.onOpenPage: documentViewport.setCurrentPage.
                    crate::search::Event::OpenPage(p) => self.go_to_page(p, now),
                    crate::search::Event::ResultLocation(r) => self.scroll_to = Some(r),
                }
            }
        }
    }

    /// onResultLocationChanged: scrollToMakeSceneRectangleVisible(rect, 0, 100, 0, 100), in
    /// device pixels as the viewport item is sized (main.md 10.2).
    fn scroll_into_view(&mut self, ui: &egui::Ui, view: Rect, scale: f64, r: crate::search::Rect) {
        let ppp = ui.ctx().pixels_per_point() as f64;
        let s = scale * ppp;
        let (w, h) = (view.width() as f64 * ppp, view.height() as f64 * ppp);
        let x = (r.0 - self.center.0) * s + w / 2.0;
        let y = (r.1 - self.center.1) * s + h / 2.0;
        // QRectF::toRect: rounded corners.
        let (x0, y0) = (x.round() as i32, y.round() as i32);
        let rr = (x0, y0, (x + r.2 * s).round() as i32 - x0, (y + r.3 * s).round() as i32 - y0);
        let (dx, dy) = crate::search::scroll_into_view(rr, (0, 100, 0, 100), (w.round() as i32, h.round() as i32));
        self.center.0 -= f64::from(dx) / s;
        self.center.1 -= f64::from(dy) / s;
    }

    fn header(&mut self, ui: &mut egui::Ui, r: Rect, can_edit: bool, out: &mut Vec<Out>, ev: &mut Vec<crate::search::Event>) {
        // ArkControls.NavigationBar, primary: fill #f9f6f1, 8 px padding, no divider (no
        // borderPosition). Its buttons are tertiary Buttons, Large: a 24 px icon in 24 px of
        // horizontal and 12 px of vertical padding, so 72 x 48, side by side (ark tokens
        // NavigationBar.qml, Button.qml tertiary; controls/NavigationBar.qml).
        ui.painter().rect_filled(r, 0.0, pal().light);
        let inner = r.shrink(NAV_PAD);
        // backButton: chevron_left and "Back" (label.lg_subtle, 16 px), only in the main
        // window (DocumentView.qml:553-560). The bar has no title, so the document's name is
        // not shown (a ChildWindow carries it in its window title).
        let mut left = inner.min.x;
        if !self.child {
            let font = FontId::proportional(16.0);
            let tw = ui.painter().layout_no_wrap("Back".into(), font.clone(), pal().item_text).size().x;
            let back = Rect::from_min_size(inner.min, Vec2::new(NAV_ICON + 8.0 + tw + 2.0 * 24.0, NAV_BUTTON.y));
            left = back.max.x;
            let resp = ui.interact(back, ui.scope_id().with("doc-back"), Sense::click());
            let colour = nav_button(ui, back, &resp, false);
            let x0 = back.center().x - (NAV_ICON + 8.0 + tw) / 2.0;
            super::icons::paint(ui, "chevron_left", Pos2::new(x0 + NAV_ICON / 2.0, back.center().y), NAV_ICON, colour);
            ui.painter().text(Pos2::new(x0 + NAV_ICON + 8.0, back.center().y), Align2::LEFT_CENTER, "Back", font, colour);
            if resp.clicked() {
                out.push(Out::Close);
            }
        }
        // Right side, right to left (main.md 10.1 header table). While the search bar shows,
        // only Page overview stays.
        let note = self.note_page();
        let tools = !self.search.visible;
        let buttons: [(&'static str, &'static str, bool); 7] = [
            ("Search", "lens", tools),
            ("Add page", "page_add", can_edit && tools),
            ("Page overview", "page_overview", true),
            ("Layers and templates", "layers", can_edit && tools),
            ("Convert to text", "hwc", can_edit && note && tools),
            ("Selection tool", "selection_tool", can_edit && tools),
            ("Text", "typing", can_edit && note && tools),
        ];
        let mut x = inner.max.x;
        self.layers_button = None;
        for (tip, icon, visible) in buttons {
            if !visible {
                continue;
            }
            let b = Rect::from_min_size(Pos2::new(x - NAV_BUTTON.x, inner.min.y), NAV_BUTTON);
            x -= NAV_BUTTON.x;
            let resp = ui.interact(b, ui.scope_id().with(("doc-btn", tip)), Sense::click()).on_hover_text(tip);
            if tip == "Layers and templates" {
                self.layers_button = Some(b);
            }
            // textEditButton, selectionToolButton and layersButton: down ? active : hovered ?
            // hover : (mode or foldout on) ? selected : idle (DocumentView.qml:614, 632, 672).
            let selected = match tip {
                "Layers and templates" => self.layers.is_some(),
                "Text" => self.text.active,
                "Selection tool" => self.selection_mode,
                _ => false,
            };
            let colour = nav_button(ui, b, &resp, selected);
            super::icons::paint(ui, icon, b.center(), NAV_ICON, colour);
            if resp.clicked() && tip == "Search" {
                self.search.show();
            } else if resp.clicked() {
                if tip == "Page overview" {
                    // openPageOverview(): the search bar hides first.
                    ev.extend(self.search.dismiss());
                }
                out.push(match tip {
                    "Page overview" => Out::Overview,
                    "Convert to text" => Out::Convert,
                    "Add page" => Out::AddPage,
                    "Text" => {
                        // textEditButton: toggles textMode when editing is allowed on a note
                        // page that is not loading.
                        let on = !self.text.active;
                        self.set_text_mode(on, ui.input(|i| i.time), out);
                        continue;
                    }
                    "Selection tool" => {
                        // selectionMode = !selectionMode.
                        let on = !self.selection_mode;
                        self.set_selection_mode(on);
                        continue;
                    }
                    _ => Out::Layers,
                });
            }
        }
        // ENHANCEMENT: Undo and Redo in the header in every tool, left of the tool
        // buttons, disabled when the stack has nothing to undo or redo. They trigger the Edit
        // menu's undoAction and redoAction (A::Undo, A::Redo). Hidden with the other tools while
        // the search bar shows, so its bounds are unchanged.
        self.undo_buttons.clear();
        if tools && can_edit {
            x -= 16.0;
            for (a, icon, enabled) in [(super::actions::A::Redo, super::fmtbar::Icon::Redo, self.redo_available()), (super::actions::A::Undo, super::fmtbar::Icon::Undo, self.undo_available())] {
                let b = Rect::from_min_size(Pos2::new(x - NAV_BUTTON.y, inner.min.y), Vec2::splat(NAV_BUTTON.y));
                x -= NAV_BUTTON.y;
                self.undo_buttons.push((a, b));
                let tip = if a == super::actions::A::Undo { "Undo" } else { "Redo" };
                let resp = ui.interact(b, ui.scope_id().with(("doc-btn", tip)), if enabled { Sense::click() } else { Sense::hover() }).on_hover_text(tip);
                let colour = if enabled { nav_button(ui, b, &resp, false) } else { pal().item_text.gamma_multiply(0.35) };
                super::fmtbar::paint_icon(ui.painter(), icon, b, colour);
                if enabled && resp.clicked() {
                    out.push(Out::Act(a));
                }
            }
        }
        if self.search.visible {
            // Between two fill spacers: preferred width min(page width, half the header), at
            // least 500 (DocumentView.qml:566-573).
            let page_w = if self.viewport.width() > 0.0 {
                let vs = self.viewport_scale(self.viewport.size());
                (self.page().map(|p| p.rect().2).unwrap_or(scene::DEFAULT_PAPER.0) * vs * self.scale_factor) as f32
            } else {
                f32::INFINITY
            };
            let (left, right) = (left, x);
            let w = page_w.min(r.width() / 2.0).max(500.0).min(right - left);
            let cx = (left + right) / 2.0;
            let br = Rect::from_min_max(Pos2::new(cx - w / 2.0, r.min.y), Pos2::new(cx + w / 2.0, r.max.y - 1.0));
            ev.extend(self.search.ui(ui, br, self.current, self.doc.pages.len()));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn input(&mut self, ui: &mut egui::Ui, resp: &egui::Response, view: Rect, scale: f64, now: f64, can_edit: bool, r: (f64, f64, f64, f64), out: &mut Vec<Out>) {
        // A focused text field (the layers foldout's rename) takes the keys.
        let typing = ui.ctx().text_edit_focused();
        let (wheel, ctrl, keys) = ui.input(|i| {
            let k = |key| !typing && i.key_pressed(key);
            // Wheel in Windows angle units, 120 per notch (super::angle_delta_y); scroll()
            // receives +angleDelta.
            let mut w = Vec2::ZERO;
            for e in &i.raw.events {
                if let egui::Event::MouseWheel { unit, delta, .. } = e {
                    w.x += super::angle_delta_y(*unit, Vec2::new(0.0, delta.x));
                    w.y += super::angle_delta_y(*unit, *delta);
                }
            }
            (
                w,
                i.modifiers.command,
                [k(Key::PageUp), k(Key::PageDown), k(Key::ArrowUp), k(Key::ArrowDown), k(Key::ArrowLeft), k(Key::ArrowRight)],
            )
        });
        if resp.hovered() && wheel != Vec2::ZERO {
            if ctrl {
                // Ctrl+wheel: x1.2 up, x0.9 down, clamped, about the cursor.
                let f = if wheel.y > 0.0 { 1.2 } else { 0.9 };
                let before = self.scale_factor;
                self.set_zoom(before * f);
                if let Some(m) = resp.hover_pos() {
                    let k = self.scale_factor / before;
                    let (mx, my) = self.to_scene(view, scale, m);
                    self.center.0 = mx + (self.center.0 - mx) / k;
                    self.center.1 = my + (self.center.1 - my) / k;
                }
            } else {
                // Pan, locked to the dominant axis (PanLockHandler).
                if wheel.y.abs() >= wheel.x.abs() {
                    self.center.1 -= wheel.y as f64 / scale;
                } else {
                    self.center.0 -= wheel.x as f64 / scale;
                }
            }
        }
        // mainMouse (disabled in selection mode, where selectionMouse takes the drags) on a note page (DocumentViewport.qml:880-1060): a press inside the page with
        // editing on turns text mode on and places the cursor; a drag selects; release counts
        // double and triple clicks. Elsewhere a drag pans.
        let editable = can_edit && self.note_page() && self.load_error.is_none();
        let (pressed, released, shift, pointer) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.modifiers.shift, i.pointer.interact_pos()));
        let on_page = |p: Pos2, me: &Self| {
            let (x, y) = me.to_scene(view, scale, p);
            // pageBoundsContainsPos: note pages count twice the paper's height.
            x > r.0 && x < r.0 + r.2 && y > r.1 && y < r.1 + 2.0 * r.3
        };
        if editable && !self.selection_mode && pressed && let Some(p) = pointer.filter(|p| resp.is_pointer_button_down_on() && view.contains(*p) && !self.text.over_menu(*p) && on_page(*p, self)) {
            if !self.text.active {
                self.set_text_mode(true, now, out);
                // onStatusChanged's editingText = true hides the menu only on the deferred
                // path; a click shows it.
                self.text.editing = false;
            }
            if self.text_editor() {
                let sp = self.to_scene(view, scale, p);
                if !shift {
                    self.refresh_content();
                }
                self.text.press(sp, p, shift, now);
            }
            self.text_selecting = true;
        } else if self.text_selecting && resp.dragged() {
            if let Some(p) = pointer {
                let sp = self.to_scene(view, scale, p);
                self.text.drag(sp, now);
            }
        } else if resp.dragged() && !self.selection_mode {
            let d = resp.drag_delta();
            self.center.0 -= d.x as f64 / scale;
            self.center.1 -= d.y as f64 / scale;
        }
        if released && self.text_selecting {
            let single = self.text.release();
            self.text_selecting = false;
            // mainMouse onReleased, clickCount 1 without a drag inside the page: try an
            // image there; on a hit selection mode turns on (resetClickState).
            if single && let Some(p) = pointer.filter(|p| on_page(*p, self)) {
                let sp = self.to_scene(view, scale, p);
                if self.select_image_at(sp) {
                    self.set_selection_mode(true);
                    self.text.reset_clicks();
                }
            }
        }
        // egui moves keyboard focus on Tab; in text mode Tab is the editor's (indent), so a
        // focus that Tab just gave a widget, while the viewport had the keys, goes back.
        if self.text.active && self.keys_free && ui.input(|i| i.key_pressed(Key::Tab)) {
            ui.memory_mut(|m| {
                if let Some(f) = m.focused() {
                    m.surrender_focus(f);
                }
            });
        }
        self.keys_free = ui.memory(|m| m.focused().is_none());
        if !self.keys_free {
            return;
        }
        if self.text.active {
            return self.text_keys(ui, view, scale, now, out);
        }
        let h = view.height() as f64 / scale;
        let [pgup, pgdn, up, down, left, right] = keys;
        if pgup {
            self.center.1 -= h;
        }
        if pgdn {
            self.center.1 += h;
        }
        // Return/Enter turns text mode on on a note page with editing (Keys.onPressed).
        if editable && !self.selection_mode && ui.input(|i| i.key_pressed(Key::Enter)) {
            self.set_text_mode(true, now, out);
        }
        // Up/Down scroll 25 px (50 x scale); with a selection shown the arrows move it by
        // that much instead (moveSelectedItems, DocumentViewport.qml 1401-1425).
        let step = 50.0 * 0.5;
        if self.selection_mode && let Some(h) = self.tool.handler.as_mut() {
            let (dx, dy) = match (up, down, left, right) {
                (true, _, _, _) => (0.0, -step),
                (_, true, _, _) => (0.0, step),
                (_, _, true, _) => (-step, 0.0),
                (_, _, _, true) => (step, 0.0),
                _ => (0.0, 0.0),
            };
            if (dx, dy) != (0.0, 0.0) {
                h.move_by(dx, dy);
                self.refresh_preview();
            }
        } else {
            if up {
                self.center.1 -= 25.0 / scale;
            }
            if down {
                self.center.1 += 25.0 / scale;
            }
            if left && self.current > 0 {
                self.go_to_page(self.current - 1, now);
            }
            if right {
                self.go_to_page(self.current + 1, now);
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            out.push(Out::Close);
        }
    }

    /// textMode = on or off (DocumentView textMode, DocumentViewport onCursorActiveChanged):
    /// on a note page, ensureRootDocument (createRootDocument(Title) when the page has no root
    /// text, then focusRootDocument); off, exitEditMode (the selection cleared).
    /// selectionMode = on (onSelectionModeChanged, DocumentView.qml:75-81): on ends text mode,
    /// off ends the item selection.
    pub fn set_selection_mode(&mut self, on: bool) {
        self.selection_mode = on;
        if on {
            self.text.exit();
        } else {
            self.end_item_selection();
        }
    }

    pub fn set_text_mode(&mut self, on: bool, now: f64, out: &mut Vec<Out>) {
        if !on {
            self.text.exit();
            return;
        }
        if !self.text_editor() {
            return;
        }
        // onTextModeChanged (DocumentView.qml:65-73): text mode ends selection mode.
        if self.selection_mode {
            self.end_item_selection();
            self.selection_mode = false;
        }
        self.text.active = true;
        // editingText = true hides the format menu on the initial show (onStatusChanged).
        self.text.editing = true;
        // cursorEnabled turns on: CursorBlinkManager.start() shows the cursor at once.
        self.text.start_blink(now);
        self.refresh_content();
        let e = self.text.ensure_root();
        self.text_edited(e, now, out);
    }

    /// The root text editor of the current note page's scene, lent to text mode (the held
    /// bytes, else the page file). False when there is none (not a note page, or a page it
    /// cannot edit).
    fn text_editor(&mut self) -> bool {
        if !self.note_page() {
            return false;
        }
        let Some(pid) = self.doc.pages.get(self.current).map(|p| p.0.clone()) else { return false };
        if self.text.ed.is_some() && self.text.page.as_deref() == Some(pid.as_str()) && self.editor.as_ref().is_some_and(|e| e.page == pid && Some(&e.bytes) == self.page_bytes(&pid).as_ref().map(|b| &b.0)) {
            return true;
        }
        let Some(e) = self.editor() else { return false };
        let ed = e.scene.lend_text();
        let fresh = self.text.page.as_deref() != Some(pid.as_str());
        self.text.page = Some(pid);
        self.text.ed = ed;
        if fresh {
            self.text.cursor = 0;
            self.text.anchor = 0;
            self.text.focused = false;
        }
        self.text.sync();
        self.text.ed.is_some()
    }

    /// Text mode's editor back into the page's scene (before the stack or the writer uses it).
    fn reclaim_text(&mut self) {
        let Some(ed) = self.text.ed.take() else { return };
        match self.editor.as_mut().filter(|e| Some(&e.page) == self.text.page.as_ref()) {
            Some(e) => e.scene.return_text(ed),
            None => log::debug!("text editor of a scene no longer held dropped"),
        }
    }

    /// After a text edit: the actions go onto the scene's stack (a pushed action defers the
    /// page's store, FUN_1408b0700), and the scene is held in memory with the edit.
    /// ensureRootDocument's create is held but pushes nothing and marks nothing edited.
    fn text_edited(&mut self, e: textmode::Edit, now: f64, out: &mut Vec<Out>) {
        self.text_edited_from(None, e, now, out);
    }

    /// text_edited for a user action whose first pushes went on before the edit's own
    /// (`start`, the depth write_placeholder_first returned): the edit's pushes replayed by
    /// textmode::replay, which folds the action into one undo step from `start`, else from the
    /// depth before the edit (the UX-FIX there).
    fn text_edited_from(&mut self, start: Option<usize>, e: textmode::Edit, _now: f64, out: &mut Vec<Out>) {
        if matches!(e, textmode::Edit::None) {
            // A KeepAnchor move over placeholder lines pushes only their write-out.
            if let (Some(m), Some(ed)) = (start, self.editor.as_mut()) {
                ed.stack.fold(m);
            }
            return;
        }
        let steps = std::mem::take(&mut self.text.pushed);
        self.reclaim_text();
        let Some(ed) = self.editor.as_mut() else { return };
        let start = start.unwrap_or_else(|| ed.stack.mark());
        textmode::replay(&mut ed.stack, &mut ed.scene, steps, start, |a| Box::new(crate::sceneedit::TextEdit::new(a)));
        match e {
            textmode::Edit::Pushed => {
                self.stored();
                out.push(Out::PageEdited(self.current));
            }
            _ => {
                self.held();
            }
        }
        self.text_editor();
    }

    /// Scene +0x2e0 for text mode (PageScene::items_rect), taken with the text back in the
    /// scene, before what reads the content rect: focusRootDocument, a press, Down, the
    /// conversion paste's setCursorPosition. Inferred: the app keeps +0x2e0 from the last item
    /// action (FUN_1408ab350); reading it when needed gives the same rect unless a text edit
    /// moved anchored ink since.
    fn refresh_content(&mut self) {
        self.reclaim_text();
        let content = self.editor().and_then(|e| e.scene.items_rect());
        self.text.content = content;
        self.text_editor();
    }

    /// FUN_14094be00 before an edit at the text cursor (`keep_anchor` false: typing, paste,
    /// the input method's text, setParagraphStyle), or moveCursor with KeepAnchor over
    /// placeholder lines (FUN_140951c10): the placeholder lines written out at the cursor and
    /// the ink anchored as the scene's anchor manager does (PageScene::before_text_edit,
    /// write_placeholder), each push its own undo entry in the app, then the cursor after the
    /// newlines. Returns the stack's depth before them, which the caller hands to
    /// text_edited_from so they and the edit become one undo step (textmode::replay's UX-FIX).
    fn write_placeholder_first(&mut self, keep_anchor: bool, out: &mut Vec<Out>) -> Option<usize> {
        if !self.text_editor() {
            return None;
        }
        let (pos, n) = (self.text.cursor, self.text.lines());
        // Nothing to write out and a text that is not empty: FUN_14094be00 returns at once.
        if n == 0 && self.text.len() > 0 {
            return None;
        }
        self.reclaim_text();
        let Some(ed) = self.editor.as_mut().filter(|e| Some(&e.page) == self.text.page.as_ref()) else { return None };
        let start = ed.stack.mark();
        let entries = if keep_anchor { ed.scene.write_placeholder(pos) } else { ed.scene.before_text_edit(pos) };
        let pushed = !entries.is_empty();
        for e in entries {
            let m = ed.stack.mark();
            for a in e {
                ed.stack.push(a, &mut ed.scene);
            }
            ed.stack.fold(m);
        }
        if pushed {
            self.stored();
            out.push(Out::PageEdited(self.current));
        }
        self.text_editor();
        if n > 0 {
            self.text.cursor = pos + n;
            if !keep_anchor {
                self.text.anchor = pos + n;
            }
        }
        Some(start)
    }

    /// The SceneView's keys in text mode: SceneKeyHandler actions to keyAction; PageUp and
    /// PageDown scroll; Escape exitEditMode (DocumentView.qml:132-136).
    fn text_keys(&mut self, ui: &mut egui::Ui, view: Rect, scale: f64, now: f64, out: &mut Vec<Out>) {
        let keys = ui.input(textmode::keys);
        let ime: Vec<egui::ImeEvent> = ui.input(|i| i.events.iter().filter_map(|e| if let egui::Event::Ime(x) = e { Some(x.clone()) } else { None }).collect());
        if keys.is_empty() && ime.is_empty() && !ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::PageUp) || i.key_pressed(Key::PageDown)) {
            return;
        }
        if !self.text_editor() {
            self.set_text_mode(false, now, out);
            return;
        }
        let (pgup, pgdn, esc) = ui.input(|i| (i.key_pressed(Key::PageUp), i.key_pressed(Key::PageDown), i.key_pressed(Key::Escape)));
        let h = view.height() as f64 / scale;
        if pgup {
            self.center.1 -= h;
        }
        if pgdn {
            self.center.1 += h;
        }
        if esc {
            self.set_text_mode(false, now, out);
            return;
        }
        let mut moved = false;
        // inputMethodEvent (FUN_140455b70): the commit replaces, the preedit only shows.
        for x in ime {
            match x {
                egui::ImeEvent::Preedit { text, .. } => self.text.set_preedit(&text, now),
                egui::ImeEvent::Commit(t) => {
                    // replaceText (FUN_1409537c0) -> FUN_14094d710 at a collapsed cursor.
                    let start = if !self.text.has_selection() && !t.is_empty() { self.write_placeholder_first(false, out) } else { None };
                    let e = self.text.commit(&t, now);
                    self.text_edited_from(start, e, now, out);
                    moved = true;
                }
                _ => {}
            }
        }
        // While the input method composes, the keys are its (inferred: on Linux winit does not
        // send the keys an input method takes).
        let keys = if self.text.preedit.is_some() { Vec::new() } else { keys };
        for k in keys {
            // Undo and Redo reach keyAction only while undoAction or redoAction is off, or
            // as Ctrl+Shift+Z, which is no action's shortcut (App::action_keys): the scene's
            // undo and redo, and onSceneKeyActionReceived's textEdited() (editingText).
            match k {
                textmode::Key::Undo => {
                    self.undo();
                    self.text.editing = true;
                    moved = true;
                    continue;
                }
                textmode::Key::Redo => {
                    self.redo();
                    self.text.editing = true;
                    moved = true;
                    continue;
                }
                _ => {}
            }
            let start = if self.text.edits_at_cursor(&k) {
                self.write_placeholder_first(false, out)
            } else if self.text.keep_anchor_first(&k) {
                self.write_placeholder_first(true, out)
            } else {
                None
            };
            if matches!(k, textmode::Key::Move { op: textmode::Move::Down, keep: false }) {
                self.refresh_content();
            }
            let e = self.text.key(k, now);
            self.text_edited_from(start, e, now, out);
            moved = true;
        }
        if moved {
            self.follow_cursor(view, scale);
        }
    }

    /// onTextCursorPositionChanged: keep the cursor 5% of the height from the top and bottom.
    /// ENHANCEMENT: and above the format bar, which covers the bottom of the view in text mode.
    fn follow_cursor(&mut self, view: Rect, scale: f64) {
        let Some((_, y, h)) = self.text.cursor_scene() else { return };
        let half = view.height() as f64 / 2.0 / scale;
        let edge = (view.height() as f64 * 0.05).round() / scale;
        let bar = if self.text.active { f64::from(self.bottom_bar + FMTBAR_MARGIN + super::fmtbar::HEIGHT) / scale } else { 0.0 };
        let bottom = edge.max(bar + edge / 2.0);
        if y - edge < self.center.1 - half {
            self.center.1 = y - edge + half;
        } else if y + h + bottom > self.center.1 + half {
            self.center.1 = y + h + bottom - half;
        }
    }

    /// ENHANCEMENT(../tablet FormatMenuVirtualKeyboard.qml): the format bar (ui/fmtbar.rs),
    /// centred along the bottom of the view while text mode is on, above a notification bar.
    /// Each control runs an existing path: the A:: actions through the shell (Out::Act, so
    /// App::run's enabled checks), Tab through `text_action` like the Tab key.
    fn format_bar(&mut self, ui: &mut egui::Ui, view: Rect, now: f64, out: &mut Vec<Out>) {
        if !self.text.active {
            self.text.bar.rects.clear();
            self.text.bar.row_rects.clear();
            return;
        }
        let style = self.text.current_style();
        let buttons = super::fmtbar::buttons(style, self.text.char_styles(), self.undo_available(), self.redo_available());
        let rows = super::fmtbar::rows(style);
        let w = super::fmtbar::Bar::width();
        // Centred, but clear of the page label's widest form (page_label: 24 + 84 + 110).
        let x = (view.center().x - w / 2.0).max(view.min.x + 24.0 + 194.0 + 12.0);
        let at = Pos2::new(x, view.max.y - self.bottom_bar - FMTBAR_MARGIN);
        match self.text.bar.ui(ui, at, &buttons, &rows) {
            Some(super::fmtbar::Click::Act(a)) => out.push(Out::Act(a)),
            Some(super::fmtbar::Click::Tab) => self.text_action(textmode::Key::Tab { back: false }, now, out),
            None => {}
        }
    }

    /// The cursor, selection and formatting menu over the page.
    fn text_overlay(&mut self, ui: &mut egui::Ui, view: Rect, scale: f64, now: f64, out: &mut Vec<Out>) {
        if !self.text.active {
            return;
        }
        let (c, center) = (view.center(), self.center);
        let to_view = move |x: f64, y: f64| Pos2::new(c.x + ((x - center.0) * scale) as f32, c.y + ((y - center.1) * scale) as f32);
        // The app draws the cursor, the selection and the preedit into the scene's tiles
        // (FUN_14093bb80), and DocumentView's ShadowOverlay (outsidePageBounds, z above the
        // SceneView) covers everything outside the page bounds, a note page's twice as tall
        // (DocumentView.qml:339-351, ShadowOverlay.qml). So a cursor outside the page, as the
        // 936-wide default text box gives on an 820-wide Paper Pro Move page, is not seen.
        let (px, py, pw, ph) = self.page().map(|p| p.rect()).unwrap_or((-702.0, 0.0, 1404.0, 1872.0));
        let ph = if self.note_page() { ph * 2.0 } else { ph };
        let hole = Rect::from_min_max(to_view(px, py), to_view(px + pw, py + ph));
        let painter = ui.painter().with_clip_rect(view.intersect(hole));
        self.text.paint(&painter, &to_view, scale, now);
        // UX-FIX(SceneView inputMethodQuery FUN_140456030): the app answers the input method's
        // cursor rectangle with QRectF(-1.318e305, -1.318e305, 0, 0) (DAT_140c8bf40), so the
        // candidate window has no place near the text; we give it the text cursor because a
        // candidate list away from the text is hard to use.
        if self.keys_free
            && let Some((x, y, h)) = self.text.ime_cursor()
        {
            let top = to_view(x, y);
            let cursor_rect = Rect::from_min_size(top, Vec2::new(2.0, (h * scale) as f32));
            ui.ctx().output_mut(|o| o.ime = Some(egui::output::IMEOutput { purpose: Default::default(), rect: view, cursor_rect, should_interrupt_composition: false }));
        }
        if let Some(style) = self.text.menu(ui, view, &to_view, scale)
            && self.text_editor()
        {
            let start = if self.text.edits_at_cursor(&textmode::Key::Style(style)) { self.write_placeholder_first(false, out) } else { None };
            let e = self.text.paragraph_style(style, now);
            self.text_edited_from(start, e, now, out);
        }
        if let Some(t) = self.text.next_blink(now) {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(t));
        }
    }

    fn to_scene(&self, view: Rect, scale: f64, p: Pos2) -> (f64, f64) {
        let c = view.center();
        (self.center.0 + (p.x - c.x) as f64 / scale, self.center.1 + (p.y - c.y) as f64 / scale)
    }

    /// limitScrollingToPaper: keep the view centre on the page.
    fn clamp(&mut self, view: Rect, scale: f64, r: (f64, f64, f64, f64)) {
        let half_h = view.height() as f64 / 2.0 / scale;
        let top = r.1 + half_h - TOP_PADDING as f64 / scale;
        let bottom = (r.1 + r.3 - half_h + BOTTOM_PADDING as f64 / scale).max(top);
        self.center.1 = self.center.1.clamp(top, bottom);
        self.center.0 = self.center.0.clamp(r.0, r.0 + r.2);
    }

    fn paint(&mut self, ui: &mut egui::Ui, view: Rect, scale: f64) {
        let ppp = ui.ctx().pixels_per_point() as f64;
        let (w, h) = ((view.width() as f64 * ppp).round() as usize, (view.height() as f64 * ppp).round() as usize);
        if w == 0 || h == 0 {
            return;
        }
        // The app's viewport origin is a whole pixel (FUN_1408e64b0), and its tile grid is
        // anchored at scene (0, 0), so the pixel textures are phased by that origin.
        let s = scale * ppp;
        let (nx, ny) = crate::ink::view_origin(w, h, self.center, s);
        let xf = Xform { m11: s, m22: s, dx: -nx as f64, dy: -ny as f64 };
        let key = (self.current, (scale * 1e6) as u64, [xf.dx.round() as i64, xf.dy.round() as i64, w as i64, h as i64]);
        // PageSearchResultOverlayItem (DocumentView.qml:376-384): while the bar shows, the
        // filtered hits (the current page's), the active one in its own colour.
        let hl: Vec<(crate::search::Rect, bool)> = if self.search.visible {
            let ctl = &self.search.ctl;
            ctl.filtered.iter().enumerate().flat_map(|(i, h)| h.rects.iter().map(move |r| (*r, i as i64 == ctl.filtered_index))).collect()
        } else {
            Vec::new()
        };
        if hl != self.highlights {
            self.highlights = hl;
            self.tex = None;
        }
        if self.tex.as_ref().is_none_or(|(_, k)| *k != key) {
            let page_rect = self.page().map(|p| p.rect());
            let mut c = Canvas::new(w, h, 0xffffffff);
            c.grid = (nx, ny);
            if let Some((_, p)) = &self.loaded {
                if let Err(e) = p.draw(&mut c, xf) {
                    self.load_error = Some(format!("{e:#}"));
                }
            }
            // Outside the page the sheet's own colour shows (Colors.light).
            if let Some((x, y, pw, ph)) = page_rect {
                let (x0, y0) = xf.map(x, y);
                let (x1, y1) = xf.map(x + pw, y + ph);
                for py in 0..h {
                    for px in 0..w {
                        let (fx, fy) = (px as f64 + 0.5, py as f64 + 0.5);
                        if fx < x0 || fx > x1 || fy < y0 || fy > y1 {
                            c.px[py * w + px] = 0xfff5f5f5;
                        }
                    }
                }
            }
            for &((x, y, rw, rh), active) in &self.highlights {
                let (x0, y0) = xf.map(x, y);
                let (x1, y1) = xf.map(x + rw, y + rh);
                let col = if active { super::searchbar::ACTIVE } else { super::searchbar::HIGHLIGHT };
                crate::search::darken(&mut c, (x0, y0, x1 - x0, y1 - y0), col);
            }
            let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &c.rgba());
            let tex = ui.ctx().load_texture("document-page", img, egui::TextureOptions::NEAREST);
            self.tex = Some((tex, key));
        }
        if let Some((t, _)) = &self.tex {
            ui.painter().image(t.id(), view, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
    }

    /// The page label (bottom left, 24 px margin, 44 tall): previous and next buttons, widened
    /// to `Page %1 of %2` for 3000 ms after open and every page change.
    fn page_label(&mut self, ui: &mut egui::Ui, view: Rect, now: f64) {
        let wide = now < self.label_until;
        let text = format!("Page {} of {}", self.current + 1, self.doc.pages.len());
        let tw = if wide { 110.0 } else { 0.0 };
        let r = Rect::from_min_size(Pos2::new(view.min.x + 24.0, view.max.y - self.bottom_bar - 24.0 - 44.0), Vec2::new(84.0 + tw, 44.0));
        let p = ui.painter();
        p.rect(r, 4.0, pal().button_face, Stroke::new(1.0, pal().toolbar_gray), egui::StrokeKind::Inside);
        let prev = Rect::from_min_size(r.min + Vec2::new(2.0, 2.0), Vec2::new(40.0, 40.0));
        let next = Rect::from_min_size(Pos2::new(r.max.x - 42.0, r.min.y + 2.0), Vec2::new(40.0, 40.0));
        if wide {
            p.text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(14.0), pal().ink);
        }
        // buttonLeft and buttonRight: RMIconButtons with chevron_left and angle_right at
        // Values.iconSizeSidebarMenu (40 x 0.5), in Colors.gray1, at half opacity when
        // disabled; the cell behind takes gray4 on hover and gray3 when pressed
        // (DocumentView.qml:429-439, 471-523).
        for (b, icon, enabled, step) in [(prev, "chevron_left", self.current > 0, -1i64), (next, "angle_right", self.current + 1 < self.doc.pages.len(), 1)] {
            let resp = ui.interact(b, ui.scope_id().with(("doc-page", step)), Sense::click());
            if enabled && resp.is_pointer_button_down_on() {
                ui.painter().rect_filled(b, 4.0, pal().gray3);
            } else if enabled && resp.hovered() {
                ui.painter().rect_filled(b, 4.0, pal().gray4);
            }
            let col = if enabled { pal().dark } else { pal().dark.gamma_multiply(0.5) };
            super::icons::paint(ui, icon, b.center(), 20.0, col);
            if enabled && resp.clicked() {
                self.go_to_page((self.current as i64 + step) as usize, now);
            }
        }
        if wide {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((self.label_until - now).max(0.0)));
        }
    }
}

/// A tertiary NavigationBar button's background for its ButtonBase state (active when down,
/// else hover, else selected; radius 2), returning its icon and label colour (tertiary
/// tokens: idle #2c2826, the others #211e1c).
fn nav_button(ui: &egui::Ui, b: Rect, resp: &egui::Response, selected: bool) -> Color32 {
    let fill = if resp.is_pointer_button_down_on() {
        Some(pal().item_down)
    } else if resp.hovered() {
        Some(pal().item_hover)
    } else if selected {
        Some(pal().item_selected)
    } else {
        None
    };
    match fill {
        Some(f) => {
            ui.painter().rect_filled(b, 2.0, f);
            pal().item_text_strong
        }
        None => pal().item_text,
    }
}

/// The drop area's file filter: a name ending .png, .jpg or .jpeg, case ignored.
pub fn is_image_file(p: &std::path::Path) -> bool {
    let n = p.to_string_lossy().to_lowercase();
    n.ends_with(".png") || n.ends_with(".jpg") || n.ends_with(".jpeg")
}

/// The selected items of `scene` put through the pending edit, as the preview shows them.
fn preview_transform(scene: &mut crate::sceneedit::PageScene, sel: &[crate::sceneedit::Selected], m: [f64; 6]) {
    scene.preview_transform(sel, m);
}

/// The selection tool and the undo stack (docs/traces/selection.md).
impl DocumentView {
    /// The current page's bytes as the worker would load them: held in memory, else the file,
    /// else a new page's blank scene (APPROX: loadLines on a missing file builds the scene the
    /// app's initPage makes; rmclient takes its blank page with one layer), with the clock floor
    /// of disk_scene. None when the file is there but does not load.
    fn page_bytes(&self, pid: &str) -> Option<(Vec<u8>, u64)> {
        if let Some(b) = self.doc.pending.get(pid) {
            return Some((b.clone(), 0));
        }
        match self.disk_scene(pid) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some((crate::pageedit::blank_page_sized(&self.author, "Layer 1", crate::pageedit::DEFAULT_PAPER), 0)),
            Err(e) => {
                log::warn!("page {pid} cannot be edited: {e:#}");
                None
            }
        }
    }

    /// setTemplateForPage's stamp on a page the view has a scene for (held, or read from its
    /// file): FUN_1408aa520 with `paper`; a change holds the stamped scene for the store set.
    /// True when the size changed.
    pub fn stamp_paper_size(&mut self, pid: &str, paper: crate::pageedit::Paper) -> bool {
        let Some((bytes, floor)) = self.page_bytes(pid) else { return false };
        let held = self.doc.pending.contains_key(pid) || floor > 0;
        let mut scene = match crate::sceneedit::PageScene::load_held(&bytes, &self.author, held) {
            Ok(mut s) => {
                s.clock = s.clock.max(floor);
                s
            }
            Err(e) => {
                log::warn!("page {pid}: no scene to stamp: {e:#}");
                return false;
            }
        };
        if !scene.set_paper_size(paper) {
            return false;
        }
        self.legacy_base(pid);
        self.doc.pending.insert(pid.to_string(), scene.write());
        self.loaded = None;
        self.tex = None;
        true
    }

    /// The current page's editable scene, loaded (or loaded again when another writer replaced
    /// the page, which drops its history) on first use.
    fn editor(&mut self) -> Option<&mut Editor> {
        self.reclaim_text();
        let pid = self.doc.pages.get(self.current)?.0.clone();
        let Some((bytes, floor)) = self.page_bytes(&pid) else {
            self.editor = None;
            return None;
        };
        if self.editor.as_ref().is_none_or(|e| e.page != pid || e.bytes != bytes) {
            if let Ok(file) = std::fs::read(self.doc.dir.join(&self.id).join(format!("{pid}.rm"))) {
                self.file_base.insert(pid.clone(), file_hash(&file));
            }
            // The page's scene kept from an earlier visit, when nothing replaced it since.
            if let Some((b, scene)) = self.stash.remove(&pid)
                && b == bytes
            {
                self.editor = Some(Editor { page: pid, bytes, scene, stack: crate::undo::Stack::new() });
                return self.editor.as_mut();
            }
            // A migrated legacy page is a scene the worker holds, not a file read, and its clock
            // stands at the migration's last tick (disk_scene).
            let held = self.doc.pending.contains_key(&pid) || floor > 0;
            match crate::sceneedit::PageScene::load_held(&bytes, &self.author, held) {
                Ok(mut scene) => {
                    scene.clock = scene.clock.max(floor);
                    scene.load_inline_pictures(crate::images::resource_dir(&self.doc.dir, &self.id, &pid));
                    self.editor = Some(Editor { page: pid, bytes, scene, stack: crate::undo::Stack::new() });
                }
                Err(e) => {
                    log::warn!("page {pid} cannot be edited: {e:#}");
                    self.editor = None;
                }
            }
        }
        self.editor.as_mut()
    }

    /// A held page went to disk as `written` (the app's writer, not the held bytes): it leaves
    /// memory, and the file is what the view's scene already holds, so neither the dirty check
    /// nor the editor takes it for another writer's. The app's scene and its history outlive
    /// the store.
    pub fn page_stored(&mut self, page: &str, written: &[u8]) {
        self.doc.pending.remove(page);
        self.file_base.insert(page.to_string(), file_hash(written));
        self.stored_this_open.insert(page.to_string());
        let scene = scene_of_stored(written);
        if let Some(e) = self.editor.as_mut().filter(|e| e.page == page) {
            e.bytes = scene;
        } else if let Some(s) = self.stash.get_mut(page) {
            s.0 = scene;
        }
    }

    /// A held page migrated from a legacy file keeps that file as its base, so the dirty check
    /// (read_file_into_held) reads it again only when another file replaces it.
    pub fn legacy_base(&mut self, page: &str) {
        if self.doc.pending.contains_key(page) || self.file_base.contains_key(page) {
            return;
        }
        if let Ok(b) = std::fs::read(self.doc.dir.join(&self.id).join(format!("{page}.rm")))
            && crate::lines_legacy::legacy_version(&b).is_some()
        {
            self.file_base.insert(page.to_string(), file_hash(&b));
        }
    }

    /// A page file read as the scene the app would hold for it: the file itself, or, for a
    /// page this open stored, the file with the writer's added load taken off, or, for a legacy
    /// version 3 to 5 file, the scene its migration and initPage leave (scene::Doc::held_legacy),
    /// which an edit stores as version 6. With it, a floor for the clock of the editor that
    /// opens it: a migrated legacy page's clock stands at the migration's last tick (M, or
    /// initPage's extendedContentRect stamp on a PDF page), which its bytes need not hold (the
    /// lines carry M only as their last change ID, and an empty page not at all), so the next
    /// ID is one above it, as the app's; 0 for any other page. Once an edit holds the page, its
    /// bytes carry a higher ID.
    pub fn disk_scene(&self, page: &str) -> std::io::Result<(Vec<u8>, u64)> {
        let b = std::fs::read(self.doc.dir.join(&self.id).join(format!("{page}.rm")))?;
        if crate::lines_legacy::legacy_version(&b).is_some() {
            let i = self.doc.pages.iter().position(|p| p.0 == page).unwrap_or(usize::MAX);
            return self.doc.held_legacy(i, &b, &self.author).map_err(std::io::Error::other);
        }
        Ok((if self.stored_this_open.contains(page) { scene_of_stored(&b) } else { b }, 0))
    }

    /// The stack's changed(): the edited scene is held for the store set and drawn again.
    fn stored(&mut self) {
        let Some(pid) = self.held() else { return };
        if !self.edited.contains(&pid) {
            self.edited.push(pid);
        }
    }

    /// The scene written and held in memory, drawn again; the page id.
    fn held(&mut self) -> Option<String> {
        self.reclaim_text();
        let e = self.editor.as_mut()?;
        let bytes = e.scene.write();
        e.bytes = bytes.clone();
        let pid = e.page.clone();
        self.legacy_base(&pid);
        self.doc.pending.insert(pid.clone(), bytes);
        self.loaded = None;
        self.tex = None;
        Some(pid)
    }

    /// The pages edited since last asked, as indexes (onModifiedPageId).
    pub fn take_edited(&mut self) -> Vec<usize> {
        let ids = std::mem::take(&mut self.edited);
        ids.iter().filter_map(|id| self.doc.pages.iter().position(|(p, _)| p == id)).collect()
    }

    pub fn selection_visible(&self) -> bool {
        self.tool.handler.is_some()
    }

    /// SceneController.undoAvailable / redoAvailable for the current page.
    pub fn undo_available(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.stack.undo_available() && self.doc.pages.get(self.current).is_some_and(|(p, _)| *p == e.page))
    }

    pub fn redo_available(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.stack.redo_available() && self.doc.pages.get(self.current).is_some_and(|(p, _)| *p == e.page))
    }

    /// The number of undo entries on the current page's stack (Undo presses back to the start).
    #[cfg(test)]
    pub fn undo_depth(&self) -> usize {
        self.editor.as_ref().filter(|e| self.doc.pages.get(self.current).is_some_and(|(p, _)| *p == e.page)).map_or(0, |e| e.stack.mark())
    }

    /// undoAvailableChanged: the availability when it changed since last asked.
    pub fn take_undo_changed(&mut self) -> Option<bool> {
        self.editor.as_mut().and_then(|e| e.stack.take_changed()).map(|(u, _)| u)
    }

    /// selectionMouse's frame and what it asks for.
    fn selection_frame(&mut self, ui: &mut egui::Ui, resp: &egui::Response, out: &mut Vec<Out>, can_edit: bool) {
        let Some(v) = self.view else { return };
        let note = self.note_page();
        self.update_boxes(ui, &v);
        for o in self.tool.ui(ui, resp, &v, note, can_edit) {
            use super::selection::Out as S;
            match o {
                S::SelectRect { rect, toggle } => self.add_selection_rect(rect, toggle),
                // endItemSelection, then selectImageAtPoint.
                S::ClickOutside { at } => {
                    self.end_item_selection();
                    self.select_image_at(at);
                }
                S::Pending => self.refresh_preview(),
                S::Cut => out.push(Out::Act(super::actions::A::Cut)),
                S::Copy => out.push(Out::Act(super::actions::A::Copy)),
                S::Convert => out.push(Out::Act(super::actions::A::ConvertSelectionToText)),
                S::Delete => out.push(Out::Act(super::actions::A::DeleteSelection)),
            }
        }
    }

    /// addSelectionRect(rect, InitalSelection or ToggleSelection) on the current layer, then
    /// areaSelected: a valid rect opens the handler, an empty one ends the selection.
    /// The view mapping as of the last frame.
    #[cfg(test)]
    pub(super) fn view(&self) -> Option<super::selection::View> {
        self.view
    }

    /// selectionLineBoundingRects' model for this frame: with the rubber band out
    /// showRects(area), else updateRects() over the selection as the preview holds it.
    fn update_boxes(&mut self, ui: &egui::Ui, v: &super::selection::View) {
        if !self.tool.boxes_visible() {
            self.tool.boxes.clear();
            return;
        }
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let area = self.tool.rubber(v, pointer);
        let (sel, pending) = self.tool.handler.as_ref().map(|h| (h.sel.clone(), h.pending)).unwrap_or((Vec::new(), super::selection::IDENTITY));
        // The editor as loaded (it is when a selection shows; a first rubber band, or one on
        // another page, loads it).
        let current = self.doc.pages.get(self.current).map(|p| p.0.clone());
        if self.editor.as_ref().is_none_or(|e| Some(&e.page) != current.as_ref()) {
            self.editor();
        }
        let Some(e) = self.editor.as_ref() else { return };
        let Some(layer) = e.scene.current_layer() else { return };
        let boxes = e.scene.rects_to_be_selected(layer, &sel, area, pending);
        self.tool.boxes = boxes;
    }

    /// The current page's picture for `key` from its resource folder, as the scene's cache
    /// loads it (loadResource FUN_1405b1810, no EXIF rotation).
    fn picture(&self, key: &[u8; 16]) -> Option<std::sync::Arc<crate::images::place::Picture>> {
        let e = self.editor.as_ref()?;
        let names = crate::lines::images_table(e.scene.images_table()?).ok()?;
        let name = &names.iter().find(|(k, _)| k == key)?.1;
        let path = crate::images::resource_dir(&self.doc.dir, &self.id, &e.page).join(name);
        if std::fs::metadata(&path).ok()?.len() > 0xa0_0000 {
            return None;
        }
        match crate::images::place::Picture::from_file(&path, false) {
            Ok(p) => Some(std::sync::Arc::new(p)),
            Err(err) => {
                log::warn!("Failed to load image (id={name},err={err:#})");
                None
            }
        }
    }

    /// selectImageAtPoint(pos, currentLayer): the image under the point selected (areaSelected
    /// opens the handler). Returns whether one was.
    pub(super) fn select_image_at(&mut self, at: (f64, f64)) -> bool {
        let Some(e) = self.editor() else { return false };
        let Some(layer) = e.scene.current_layer() else { return false };
        let keys: Vec<[u8; 16]> = e.scene.layer_nodes(layer).iter().flat_map(|n| e.scene.live(*n).filter_map(|x| x.image.as_ref().map(|i| i.key)).collect::<Vec<_>>()).collect();
        let pics: Vec<([u8; 16], std::sync::Arc<crate::images::place::Picture>)> = keys.iter().filter_map(|k| self.picture(k).map(|p| (*k, p))).collect();
        let Some(e) = self.editor.as_ref() else { return false };
        let hit = e.scene.select_image_at_point(layer, at, |k| pics.iter().find(|(x, _)| x == k).map(|(_, p)| (p.w, p.h, &p.rgba[..])));
        match hit {
            Some(sel) => {
                self.open_selection(vec![sel], false);
                self.tool.handler.is_some()
            }
            None => false,
        }
    }

    pub(super) fn add_selection_rect(&mut self, rect: (i64, i64, i64, i64), toggle: bool) {
        // A pending edit is committed first, so the toggle sees the moved items.
        self.apply_pending();
        let prev = self.tool.handler.as_ref().map(|h| h.sel.clone()).unwrap_or_default();
        let Some(e) = self.editor() else { return };
        let Some(layer) = e.scene.current_layer() else { return };
        let sel = e.scene.select_area(layer, rect, toggle, if toggle { &prev } else { &[] });
        self.open_selection(sel, false);
    }

    /// onAreaSelected: SceneSelectionHandler.open with the selection's rect, or
    /// endItemSelection for an empty one ("invalid selection").
    fn open_selection(&mut self, sel: Vec<crate::sceneedit::Selected>, from_paste: bool) {
        let rect = self.editor.as_ref().and_then(|e| e.scene.bounds(&sel)).filter(|r| r.2 > 0.0 && r.3 > 0.0);
        let contains_stroke = self.editor.as_ref().is_some_and(|e| e.scene.contains_stroke(&sel));
        match rect {
            Some(rect) if !sel.is_empty() => {
                log::debug!("selected {} items", sel.iter().map(|s| s.ids.len()).sum::<usize>());
                self.tool.handler = Some(super::selection::Handler {
                    sel,
                    rect,
                    pending: super::selection::IDENTITY,
                    from_paste,
                    // SelectionAnalyzer: any item of type 3.
                    contains_stroke,
                });
            }
            _ => {
                log::info!("invalid selection, area=[0x0], selection-tool={}", if self.selection_mode { "yes" } else { "no" });
                self.tool.handler = None;
            }
        }
    }

    /// applyPendingEdit (FUN_1409b48a0): a moved, scaled or rotated selection is written to
    /// the scene as one undo step, and the handler keeps the new copies selected.
    fn apply_pending(&mut self) {
        let Some(h) = self.tool.handler.clone() else { return };
        if h.pending == super::selection::IDENTITY {
            return;
        }
        let Some(e) = self.editor() else { return };
        let Some((steps, sel)) = e.scene.commit_transform(&h.sel, h.pending) else { return };
        // The commit and the re-anchor's actions are one step (FUN_1409b48a0 folding from the
        // depth before its push, FUN_1408f3920); after a paste the paste joins it too.
        let mark = e.stack.mark().saturating_sub(usize::from(h.from_paste));
        for a in steps {
            e.stack.push(a, &mut e.scene);
        }
        e.stack.fold(mark);
        let rect = e.scene.bounds(&sel).unwrap_or(h.rect);
        self.tool.handler = Some(super::selection::Handler { sel, rect, pending: super::selection::IDENTITY, from_paste: false, ..h });
        self.stored();
    }

    /// endItemSelection (DocumentViewport.qml 832-837): applyPendingEdit, then close.
    pub fn end_item_selection(&mut self) {
        if self.tool.handler.is_some() {
            self.apply_pending();
            self.tool.handler = None;
            self.loaded = None;
            self.tex = None;
        }
    }

    /// The selection preview: the page drawn with the selected items under the pending edit,
    /// and the box set to their bounds (the scene's areaSelected after each preview step,
    /// FUN_1409b1e40, document.md 3.7).
    fn refresh_preview(&mut self) {
        let Some(h) = self.tool.handler.clone() else { return };
        self.loaded = None;
        self.tex = None;
        let Some(e) = self.editor.as_ref() else { return };
        if h.pending == super::selection::IDENTITY {
            if let Some(r) = e.scene.bounds(&h.sel)
                && let Some(t) = self.tool.handler.as_mut()
            {
                t.rect = r;
            }
            return;
        }
        let mut copy = e.scene.clone();
        let pid = e.page.clone();
        preview_transform(&mut copy, &h.sel, h.pending);
        if let Some(r) = copy.bounds(&h.sel)
            && let Some(t) = self.tool.handler.as_mut()
        {
            t.rect = r;
        }
        let Ok(f) = copy.file() else { return };
        let sc = scene::Scene::from_file_at(&f, Some(crate::images::resource_dir(&self.doc.dir, &self.id, &pid)));
        if self.page().is_some()
            && let Some((_, p)) = self.loaded.as_mut()
        {
            p.scene = Some(sc);
        }
    }

    /// Undo (DocumentViewport.qml 524-533): with a selection shown, endItemSelection first,
    /// then the stack's undo. Inferred: SceneController::undo returns early while its "has
    /// items to edit" flag is still set (FUN_140449f00), which a queued clear may leave set
    /// at that moment, so the app can drop that Ctrl+Z; rmclient always undoes.
    pub fn undo(&mut self) {
        if self.selection_mode {
            self.end_item_selection();
        }
        if let Some(e) = self.editor()
            && e.stack.undo(&mut e.scene)
        {
            self.stored();
        }
        self.text_after_undo();
    }

    pub fn redo(&mut self) {
        if let Some(e) = self.editor()
            && e.stack.redo(&mut e.scene)
        {
            self.stored();
        }
        self.text_after_undo();
    }

    /// In text mode the editor goes back to text mode (editor() took it), with the cursor the
    /// undo left.
    fn text_after_undo(&mut self) {
        if self.text.active {
            self.text_editor();
            // The cursor scrolls into view (onTextCursorPositionChanged) whichever way the undo
            // came. editingText is set only on the key path (text_keys): undoAction does not
            // pass onSceneKeyActionReceived.
            self.follow_pending = true;
        }
    }

    /// deleteSelectedItems(currentLayer), then endItemSelection.
    pub fn delete_selection(&mut self) {
        let Some(h) = self.tool.handler.take() else { return };
        if let Some(e) = self.editor()
            && let Some(action) = e.scene.delete_selected(&h.sel)
        {
            e.stack.push(Box::new(action), &mut e.scene);
            self.stored();
        }
        self.loaded = None;
        self.tex = None;
    }

    /// SceneView.defaultScale: the view's fit zoom (handwriting-selection.md 1.3; APPROX, taken
    /// as viewportScale).
    pub fn default_scale(&mut self) -> f64 {
        let size = self.viewport.size();
        if size.x <= 0.0 { 1.0 } else { self.viewport_scale(size) }
    }

    /// cloneSelectedItems(currentLayer, defaultScale): the selection's copies, scaled by
    /// defaultScale and then put through the pending edit (handwriting-selection.md 1.3).
    pub fn clone_selection(&mut self) -> Vec<crate::sceneedit::Node> {
        let s = self.default_scale();
        let Some(h) = self.tool.handler.clone() else { return Vec::new() };
        let Some(e) = self.editor() else { return Vec::new() };
        let mut items = e.scene.clone_selected(&h.sel, 1.0);
        let m = super::selection::then(&[s, 0.0, 0.0, s, 0.0, 0.0], &h.pending);
        if !(crate::sceneedit::fuzzy_one(s) && h.pending == super::selection::IDENTITY) {
            for it in &mut items {
                crate::sceneedit::transform(it, m);
            }
        }
        // The copies carry their decoded pictures (FUN_1409a75b0 before the copy), which a
        // paste stores again.
        crate::sceneedit::fill_pictures(&mut items, |k| self.picture(k));
        items
    }

    /// pasteLines (DocumentViewport.qml 693-724): the selection ends, selection mode turns on,
    /// and the items go in centred on the pointer (getSelectionPastePos keeps them on the
    /// page) or on the view's centre, at 1 / defaultScale (and narrower when wider than the
    /// page), selected.
    pub fn paste_items(&mut self, items: &[crate::sceneedit::Node], pointer: Option<Pos2>) {
        self.end_item_selection();
        if items.is_empty() {
            return;
        }
        self.set_selection_mode(true);
        let Some(v) = self.view else { return };
        let bounds = self.page().map(|p| p.rect()).unwrap_or((-702.0, 0.0, 1404.0, 1872.0));
        let mid = v.to_scene(v.rect.center());
        let mut pos = match pointer.filter(|p| v.rect.contains(*p)) {
            Some(p) => crate::sceneedit::paste_pos(items, bounds, v.to_scene(p), false),
            None => mid,
        };
        let mut scale = 1.0 / self.default_scale();
        let w = crate::sceneedit::items_rect(items).map_or(0.0, |r| r.2);
        if w > bounds.2 {
            scale *= bounds.2 / w;
            pos.0 = mid.0;
        }
        let (library, doc) = (self.doc.dir.clone(), self.id.clone());
        let Some(e) = self.editor() else { return };
        let Some(layer) = e.scene.current_layer() else { return };
        let page = e.page.clone();
        let mut persist = |p: &crate::images::place::Picture| crate::images::place::persist(&library, &doc, &page, p);
        let Some((action, sel)) = e.scene.paste(layer, items, scale, pos, &mut persist) else { return };
        e.stack.push(Box::new(action), &mut e.scene);
        self.stored();
        self.open_selection(sel, true);
    }

    /// FUN_1404377b0 for one picture: stored as the page's resource
    /// (createPersistedSceneImageItem), added to the current layer centred on `pos` (scene
    /// units) and selected, one undo step that the first commit joins. False when it was not
    /// placed ("failed to persist image resource: {}").
    pub fn place_picture(&mut self, pic: &crate::images::place::Picture, pos: (f64, f64)) -> bool {
        let (library, doc) = (self.doc.dir.clone(), self.id.clone());
        let Some(e) = self.editor() else { return false };
        let Some(layer) = e.scene.current_layer() else { return false };
        let placed = crate::images::place::persist(&library, &doc, &e.page, pic).and_then(|p| e.scene.place_image(layer, &p, pos));
        let (action, sel) = match placed {
            Ok(x) => x,
            Err(err) => {
                log::warn!("failed to persist image resource: {err:#}");
                return false;
            }
        };
        e.stack.push(Box::new(action), &mut e.scene);
        self.stored();
        self.open_selection(sel, true);
        true
    }

    /// floatingImagePastePosition (DocumentViewport.qml): the pointer when it is over the page,
    /// else the view's centre, in scene units.
    pub fn floating_paste_pos(&mut self, pointer: Option<Pos2>) -> Option<(f64, f64)> {
        let v = self.view?;
        let bounds = self.page().map(|p| p.rect()).unwrap_or((-702.0, 0.0, 1404.0, 1872.0));
        let on_page = |q: (f64, f64)| q.0 > bounds.0 && q.0 < bounds.0 + bounds.2 && q.1 > bounds.1 && q.1 < bounds.1 + 2.0 * bounds.3;
        Some(pointer.filter(|p| v.rect.contains(*p)).map(|p| v.to_scene(p)).filter(|q| on_page(*q)).unwrap_or_else(|| v.to_scene(v.rect.center())))
    }

    /// pasteClipboardContentAsFloatingSceneImage's caller (pasteClipboardData off text mode):
    /// the item selection ends, selection mode turns on, and the picture goes in at the
    /// floating paste position.
    pub fn paste_picture(&mut self, pic: &crate::images::place::Picture, pointer: Option<Pos2>) -> bool {
        if self.tool.handler.is_some() {
            self.end_item_selection();
        }
        self.set_selection_mode(true);
        let Some(pos) = self.floating_paste_pos(pointer) else { return false };
        self.place_picture(pic, pos)
    }

    /// pasteClipboardContent with a picture alone in text mode (FUN_140444c30 ->
    /// insertImageAsSceneItem, slot 121, FUN_1404420e0; images.md 5.1.1): the picture stored
    /// as the page's resource, then the insert position (FUN_1404428b0: the cursor, or the
    /// selection's start once the selection is removed as its own step), then the scene's item
    /// and the room in the text as one undo step (FUN_140951040's mark and fold). Text mode
    /// stays on, nothing is selected, and the cursor ends after the room's newlines. The app
    /// does nothing without a root text, and logs "failed to persist image resource: {}" when
    /// the store fails, leaving the selection as it was.
    pub fn insert_picture_in_text(&mut self, pic: &crate::images::place::Picture, now: f64, out: &mut Vec<Out>) -> bool {
        if !self.text.active || !self.text_editor() || !self.text.ed.as_ref().is_some_and(|e| e.has_root()) {
            return false;
        }
        if crate::text::paragraph_pitch().is_none() {
            // APPROX: without the app's fonts there is no layout to measure the room with;
            // placed as outside text mode.
            log::warn!("no text layout without the app's fonts: picture placed as outside text mode");
            return self.paste_picture(pic, None);
        }
        let (library, doc) = (self.doc.dir.clone(), self.id.clone());
        let Some(page) = self.editor().map(|e| e.page.clone()) else { return false };
        let p = match crate::images::place::persist(&library, &doc, &page, pic) {
            Ok(p) => p,
            Err(err) => {
                log::warn!("failed to persist image resource: {err:#}");
                return false;
            }
        };
        self.text_editor();
        // UX-FIX(FUN_1404428b0): the app removes a selection under the picture as an undo step
        // of its own before the picture's; we take the depth before it, so the removal joins
        // the picture's fold and one Undo takes the whole paste back (my decision, 2026-12-06). The
        // fold runs no action, so the bytes are the app's.
        let before = self.editor.as_ref().filter(|e| Some(&e.page) == self.text.page.as_ref()).map(|e| e.stack.mark());
        let (pos, e) = self.text.image_insert_pos(now);
        self.text_edited(e, now, out);
        self.reclaim_text();
        let Some(ed) = self.editor() else { return false };
        let Some(layer) = ed.scene.current_layer() else { return false };
        let Some(crate::sceneedit::TextImage { acts, steps, cursor, .. }) = ed.scene.insert_image_in_text(layer, &p, pos) else {
            self.text_editor();
            return false;
        };
        let m = before.unwrap_or_else(|| ed.stack.mark()).min(ed.stack.mark());
        for a in acts {
            ed.stack.push(Box::new(crate::sceneedit::TextEdit::new(a)), &mut ed.scene);
        }
        for a in steps {
            ed.stack.push(a, &mut ed.scene);
        }
        ed.stack.fold(m);
        self.stored();
        out.push(Out::PageEdited(self.current));
        self.text_editor();
        self.text.cursor = cursor;
        self.text.anchor = cursor;
        true
    }

    /// imageFileDropArea.onDropped (DocumentViewport.qml 233-316): with editing on, a note
    /// page and no item selection, up to 25 .png, .jpg or .jpeg files (case ignored) are placed:
    /// selection mode on, the first centred on the drop point, each further one with its top
    /// left 40 * i past the first's top left (centred by its own natural size). Each file is
    /// read with EXIF rotation applied (insertImageFileAsSceneItem); one that does not load is
    /// logged and skipped. Returns how many were placed.
    pub fn drop_files(&mut self, paths: &[std::path::PathBuf], at: Pos2, can_edit: bool) -> usize {
        if !self.accepts_drop(paths, can_edit) {
            return 0;
        }
        let Some(v) = self.view else { return 0 };
        let urls: Vec<&std::path::PathBuf> = paths.iter().filter(|p| is_image_file(p)).take(25).collect();
        self.set_selection_mode(true);
        let first = v.to_scene(at);
        let mut top_left = None;
        let mut placed = 0;
        for (i, path) in urls.iter().enumerate() {
            let pic = match crate::images::place::Picture::from_file(path, true) {
                Ok(p) => p,
                Err(e) => {
                    log::warn!("Failed to load image from: {} error: {e:#}", path.display());
                    continue;
                }
            };
            let pos = match top_left {
                None => first,
                Some((x, y)) => {
                    let off = 40.0 * i as f64;
                    (x + off + f64::from(pic.w) / 2.0, y + off + f64::from(pic.h) / 2.0)
                }
            };
            // Inferred: a first file that does not load leaves the next one as the anchor.
            if top_left.is_none() {
                top_left = Some((first.0 - f64::from(pic.w) / 2.0, first.1 - f64::from(pic.h) / 2.0));
            }
            if self.place_picture(&pic, pos) {
                placed += 1;
            }
        }
        placed
    }

    /// Whether `p` is over the page view.
    pub fn view_contains(&self, p: Pos2) -> bool {
        self.view.is_some_and(|v| v.rect.contains(p))
    }

    /// imageFileDropArea's enabled and onEntered checks.
    pub fn accepts_drop(&self, paths: &[std::path::PathBuf], can_edit: bool) -> bool {
        can_edit && self.note_page() && self.tool.handler.is_none() && paths.iter().any(|p| is_image_file(p))
    }

    /// The strokes a selection conversion sends (startSelectionToolJob with the clones): the
    /// page job's line filter over cloneSelectedItems' copies (handwriting-selection.md 1.2).
    /// The selection box's top-left in view pixels (the rect selectionConversionFinished keeps).
    pub fn selection_origin(&self) -> Option<Pos2> {
        let (h, v) = (self.tool.handler.as_ref()?, self.view?);
        Some(v.to_view((h.rect.0, h.rect.1)))
    }

    /// selectionConversionFinished (DocumentViewport.qml 726-737) on an editable note page:
    /// text mode on (ensureRootDocument, the Title root held with no undo action), the cursor
    /// at `origin` + 50 view px down mapped with the view as it is now (FUN_14093a750 with
    /// OverscrollAllowed), then pasteClipboardContent(KeepStyle, MergeWithPreviousAction):
    /// the paste's actions as one entry joined with the one under it: in the app the strokes'
    /// delete, or the last entry the placeholder lines' write-out pushed (FUN_1409502d0 runs
    /// FUN_14094d710 first, which pushes it). With ink below the text the cursor goes to the
    /// end of the text and the overscroll becomes placeholder lines (handwriting-selection.md
    /// 5.2), written out before the paste.
    ///
    /// UX-FIX(FUN_14094be00): the app pushes the placeholder lines' write-out and each of the
    /// ink's anchoring actions (FUN_14096e060, FUN_140975140) as their own undo entries, so the
    /// paste joins only the last of them and getting the strokes back takes several Undos (six
    /// on an empty text with ink below); we fold the write-out, the paste and the entry under
    /// them (the strokes' delete) into one entry, so one Undo restores the page as it was before
    /// the conversion and one Redo does all of it again, because the conversion is one user
    /// action (my decision, 2026-12-06). The actions and their order are the app's, so the bytes
    /// written by the paste, by the Undo and by the Redo are those of the app's presses in a row.
    pub fn paste_conversion(&mut self, origin: Pos2, paras: &[crate::textedit::ClipParagraph], now: f64, out: &mut Vec<Out>) -> bool {
        let Some(v) = self.view else { return false };
        self.set_text_mode(true, now, out);
        if !self.text.active || !self.text_editor() {
            return false;
        }
        self.refresh_content();
        self.text.place_cursor(v.to_scene(origin + Vec2::new(0.0, 50.0)), crate::text::Overscroll::Allowed, now);
        // The depth under the write-out: the entry below it (MergeWithPreviousAction's) joins
        // the fold too.
        let mark = self.editor.as_ref().map(|e| e.stack.mark().saturating_sub(1));
        let pasted = self.paste_converted(paras, now, out);
        if let Some(m) = mark
            && let Some(ed) = self.editor.as_mut()
        {
            ed.stack.fold(m);
        }
        pasted
    }

    /// paste_conversion's write-out and pasteClipboardContent(KeepStyle,
    /// MergeWithPreviousAction).
    fn paste_converted(&mut self, paras: &[crate::textedit::ClipParagraph], now: f64, out: &mut Vec<Out>) -> bool {
        let start = self.write_placeholder_first(false, out);
        if !self.text_editor() {
            return false;
        }
        let pos = self.text.cursor;
        let Some(ed) = self.text.ed.as_mut() else { return false };
        let (acts, end) = ed.paste(pos, 0, paras);
        if acts.is_empty() {
            return false;
        }
        self.text.cursor = end;
        self.text.anchor = end;
        self.text.editing = true;
        self.text.pushed.push(textmode::Push::Merge(crate::textedit::Action::Group(acts)));
        self.text_edited_from(start, textmode::Edit::Pushed, now, out);
        true
    }

    /// The triggers of the formatting actions and of selectAllAction in text mode
    /// (DocumentViewport.qml 539-608): cycleParagraphStyle for all seven paragraph actions
    /// (Ctrl+1..4 included, where keyAction would call setParagraphStyle), setTextStyle, and
    /// selectText(SelectAll). The action path does not pass onSceneKeyActionReceived, so
    /// editingText (the formatting menu's visibility) stays as it was; the cursor still
    /// scrolls into view (onTextCursorPositionChanged).
    pub fn text_action(&mut self, k: textmode::Key, now: f64, out: &mut Vec<Out>) {
        if !self.text.active {
            // selectText (FUN_140447900 -> FUN_140434a60 -> FUN_1409541f0) does not look at
            // cursorActive: outside text mode SelectAll selects the whole root text when the
            // controller's cursor item is the root text (FUN_14094b190), a selection Copy and
            // Cut then act on. The other triggers need text mode.
            if matches!(k, textmode::Key::SelectAll) && self.text_editor() && self.text.focused {
                let e = self.text.key(k, now);
                self.text_edited(e, now, out);
            }
            return;
        }
        if !self.text_editor() {
            return;
        }
        let editing = self.text.editing;
        let start = if self.text.edits_at_cursor(&k) { self.write_placeholder_first(false, out) } else { None };
        let e = match k {
            textmode::Key::Style(s) => self.text.paragraph_style(s, now),
            textmode::Key::Char(c) => self.text.char_style(c, now),
            // ENHANCEMENT: the format bar's Tab (ui/fmtbar.rs) runs the Tab key's
            // indentParagraph; the tablet's button calls indentParagraph() directly
            // (FormatMenuVirtualKeyboard.qml:70), so like the actions it skips textEdited().
            k @ (textmode::Key::SelectAll | textmode::Key::Tab { back: false }) => self.text.key(k, now),
            k => {
                log::warn!("{k:?} is no action's trigger");
                self.text_edited_from(start, textmode::Edit::None, now, out);
                return;
            }
        };
        self.text_edited_from(start, e, now, out);
        self.text.editing = editing;
        self.follow_pending = true;
    }

    /// DocumentView.textMode.
    pub fn text_mode(&self) -> bool {
        self.text.active
    }

    /// sceneController.hasTextSelection.
    pub fn text_selection(&self) -> bool {
        (self.text.active || self.text.focused) && self.text.has_selection()
    }

    /// copySelectedText: the text mode selection's clipboard content.
    pub fn copy_text(&mut self) -> Option<crate::textedit::ClipText> {
        if !(self.text.active || self.text.focused) || !self.text_editor() {
            return None;
        }
        self.text.copy()
    }

    /// cutSelectedText: the content, and the selection removed (one undo step).
    pub fn cut_text(&mut self, now: f64, out: &mut Vec<Out>) -> Option<crate::textedit::ClipText> {
        if !(self.text.active || self.text.focused) || !self.text_editor() {
            return None;
        }
        let (c, e) = self.text.cut(now);
        self.text_edited(e, now, out);
        c
    }

    /// pasteClipboardData's text branch (DocumentViewport.qml 1081-1104): outside text mode
    /// (shouldPasteClipboardContentInTextMode, FUN_140443290: the content has text)
    /// enterTextModeAndPaste turns text mode on and moves the cursor to the end (MoveAnchor);
    /// then pasteClipboardContent, KeepStyle or MatchStyle.
    pub fn paste_text(&mut self, c: &crate::textedit::ClipText, keep: bool, now: f64, out: &mut Vec<Out>) -> bool {
        if !c.has_text() {
            return false;
        }
        if !self.text.active {
            self.set_text_mode(true, now, out);
            if !self.text.active {
                return false;
            }
            let end = self.text.len();
            self.text.cursor = end;
            self.text.anchor = end;
        }
        if !self.text_editor() {
            return false;
        }
        // pasteText (FUN_140952250) -> FUN_14094d710 at a collapsed cursor.
        let start = if self.text.has_selection() { None } else { self.write_placeholder_first(false, out) };
        let e = self.text.paste(c, keep, now);
        let pushed = matches!(e, textmode::Edit::Pushed);
        self.text_edited_from(start, e, now, out);
        pushed
    }

    pub fn selection_strokes(&mut self) -> Vec<crate::hwc::Stroke> {
        let items = self.clone_selection();
        items
            .iter()
            .filter_map(|n| match n.value.as_ref().map(|v| &v.v) {
                Some(crate::lines::ItemValue::Line(l)) => crate::hwc::line_stroke(l),
                _ => None,
            })
            .collect()
    }
}
