//! The document view: DocumentView.qml and DocumentViewport.qml (docs/app/main.md 10.1, 10.2),
//! drawing pages with crate::scene. This slice shows pages, moves between them and has the
//! selection tool (ui::selection, docs/traces/selection.md) with the page's undo stack
//! (crate::undo); text mode, layers, search and ChildWindows are not built (ISSUES.md,
//! Document view).

use crate::ink::{Canvas, Xform};
use crate::scene;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, TextureHandle, Vec2};
use std::path::Path;
use super::pal;

const TOP_PADDING: f32 = 10.0;
const BOTTOM_PADDING: f32 = 100.0;
const MIN_SCALE: f64 = 0.5;
const MAX_SCALE: f64 = 6.0;
const PAGE_LABEL_MS: f64 = 3.0;
const HEADER_H: f32 = 48.0;

/// What the shell must do after a frame.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// hide(): the sheet closes; the shell runs close() (setLastOpenedPage).
    Close,
    /// A header button whose feature is not built.
    NotBuilt(&'static str),
    /// The Page overview button: openPageOverview() (main.md 10.1).
    Overview,
    /// hwcButton with no item selection: convertPageToTextAction.
    Convert,
    /// newPageButton: actions.createNewAction.trigger() (DocumentView.qml:725-735).
    AddPage,
    /// One of the selection's contextual buttons: the action it triggers (onCut, onCopy,
    /// onConvert, onDeleteSelection, DocumentViewport.qml 1295-1298).
    Act(super::actions::A),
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
    /// DocumentView.selectionMode.
    pub selection_mode: bool,
    /// selectionMouse and the SceneSelectionHandler.
    pub tool: super::selection::Tool,
    editor: Option<Editor>,
    /// This computer's author UUID (setAuthor on the page's scene).
    pub author: [u8; 16],
    /// Pages whose scene an edit changed since the shell last asked (the stack's changed()
    /// signal, onModifiedPageId), by page id.
    edited: Vec<String>,
    /// The view mapping as of the last frame.
    view: Option<super::selection::View>,
    /// Per page, a hash of the page file the held scene already contains (the file an edit
    /// started from, or the one a store wrote), so only a file a sync replaced is read into a
    /// held page (the app's dirty mark).
    pub file_base: std::collections::HashMap<String, u64>,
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
        if let Err(e) = crate::docload::ensure(dir, id, doc.is_epub, crate::docload::LoadType::Unconditional) {
            log::debug!("renderer of {id}: {e:#}");
        }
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
            user_id: String::new(),
            invalid_password: false,
            tex: None,
            label_until: now + PAGE_LABEL_MS,
            bottom_bar: 0.0,
            viewport: Rect::NOTHING,
            overview: None,
            selection_mode: false,
            tool: Default::default(),
            editor: None,
            author: [0; 16],
            edited: Vec::new(),
            view: None,
            file_base: Default::default(),
        };
        // goToPage(n) rejects n < 0 or n > pageCount ("bad page"); a value past the end is
        // then not a page and setLastOpenedPage clamps on close.
        let n = last_opened_page.max(0) as usize;
        v.current = n.min(v.doc.pages.len().saturating_sub(1));
        v.opened_page = n;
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
    }

    /// A sync's onEntryUpdate for this open document, `pages` being its updated page ids. The
    /// entry is read from disk again (updateFromDisk; loadAuxiliaryData mode 2 keeps the worker
    /// and its renderer, so the PDF the view loaded stays). Each updated page was marked dirty
    /// (setPageDirty FUN_140668370) and Document::updatedPages asks the worker to reload the
    /// ones it holds (requestUpdatePages FUN_14056df40: an UpdateLinesForPage job per cached
    /// page, whose clearDirtyAndUpdateIfNeeded FUN_140556a00 reads the page file into the
    /// page's scene). That read keeps what the scene holds (lines::merge), so a page the view
    /// holds unstored keeps its held content with the downloaded file's read into it, and stays
    /// held for the next store. Inferred: that the current page keeps its index
    /// (docs/traces/document-open.md 6).
    pub fn sync_updated(&mut self, pages: &[String]) {
        self.end_item_selection();
        for p in pages {
            self.read_file_into_held(p);
        }
        let pdf = self.doc.pdf.clone();
        self.reload(self.current);
        if self.doc.is_pdf || self.doc.is_epub {
            self.doc.pdf = pdf;
        }
    }

    /// clearDirtyAndUpdateIfNeeded for a held page: when a page file exists on disk, it is read
    /// into the held scene (lines::merge::read_into). A held page is one rmclient made and has
    /// not stored yet, so a file under its id came from a sync, which is what the app's dirty
    /// mark (setPageDirty, or the `<id>.dirty` token sync writes) records. Returns whether the
    /// held page changed.
    pub fn read_file_into_held(&mut self, page: &str) -> bool {
        let Some(held) = self.doc.pending.get(page) else { return false };
        let Ok(file) = std::fs::read(self.doc.dir.join(&self.id).join(format!("{page}.rm"))) else { return false };
        if self.file_base.get(page) == Some(&file_hash(&file)) {
            return false;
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

    /// isNotepage: no source page behind the current page.
    pub fn note_page(&self) -> bool {
        self.doc.source_index(self.current).is_none()
    }

    pub fn go_to_page(&mut self, n: usize, now: f64) {
        if n >= self.doc.pages.len() || n == self.current {
            return;
        }
        // The page change ends the selection (onUpdatingChanged) and drops the page's scene
        // and its history.
        self.end_item_selection();
        self.editor = None;
        // goToPageId builds a fresh scene view; the scale factor and centre stay.
        self.current = n;
        self.label_until = now + PAGE_LABEL_MS;
        self.centred = false;
    }

    fn page(&mut self) -> Option<&scene::Page> {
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
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, pal().surface);
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), HEADER_H));
        self.header(ui, header, can_edit, &mut out);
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
        self.input(ui, &resp, view, scale, now, &mut out);
        let scale = vs * self.scale_factor;
        self.clamp(view, scale, r);
        self.view = Some(super::selection::View { rect: view, center: self.center, scale });
        self.paint(ui, view, scale);
        // The selection tool button shows only with canEditDocuments.
        if self.selection_mode && !can_edit {
            self.selection_mode = false;
            self.end_item_selection();
        }
        if self.selection_mode {
            self.selection_frame(ui, &resp, &mut out, can_edit);
        }
        if let Some(e) = self.load_error.clone() {
            self.error_overlay(ui, view, &e);
        }
        self.page_label(ui, view, now);
        out
    }

    /// PageErrorOverlay.qml (document.md 4.2) for Page::StatusCode LoadError, the one status
    /// rmclient produces: a .rm the reader refuses or a PDF page that fails to load. No
    /// background fill. The diagnostics column is anchored bottom with NaN margins, so Qt
    /// ignores the y and leaves it at the top of the overlay, over the title
    /// (docs/traces/qt-runtime.md row 5). Copied; moving it is a UX-FIX candidate for Steven
    /// (docs/app/document.md 12).
    fn error_overlay(&self, ui: &egui::Ui, view: Rect, details: &str) {
        let p = ui.painter();
        let w = view.width() - 2.0 * 18.0;
        let title = p.layout("Unable to view page".into(), FontId::proportional(18.0), pal().ink, w);
        let text = p.layout(
            "Try restarting your application or contact support if the problem persists".into(),
            FontId::proportional(15.0),
            pal().ink,
            w,
        );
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

    fn header(&mut self, ui: &mut egui::Ui, r: Rect, can_edit: bool, out: &mut Vec<Out>) {
        let p = ui.painter();
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal().toolbar_gray));
        let font = FontId::proportional(15.0);
        let back = Rect::from_min_size(r.min + Vec2::new(8.0, 4.0), Vec2::new(40.0, 40.0));
        let resp = ui.interact(back, ui.scope_id().with("doc-back"), Sense::click()).on_hover_text("Back");
        if resp.hovered() {
            p.rect_filled(back, 4.0, pal().toolbar_gray);
        }
        p.text(back.center(), Align2::CENTER_CENTER, "\u{2039}", FontId::proportional(28.0), pal().ink);
        if resp.clicked() {
            out.push(Out::Close);
        }
        p.text(back.right_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, &self.name, font, pal().ink);
        // Right side, right to left (main.md 10.1 header table, search bar hidden).
        let note = self.note_page();
        let buttons: [(&'static str, &'static str, bool); 7] = [
            ("Search", "\u{2315}", true),
            ("Add page", "+", can_edit),
            ("Page overview", "\u{25a6}", true),
            ("Layers and templates", "\u{2261}", can_edit),
            ("Convert to text", "A", can_edit && note),
            ("Selection tool", "\u{2b1a}", can_edit),
            ("Text", "T", can_edit && note),
        ];
        let mut x = r.max.x - 8.0;
        for (tip, glyph, visible) in buttons {
            if !visible {
                continue;
            }
            let b = Rect::from_min_size(Pos2::new(x - 40.0, r.min.y + 4.0), Vec2::new(40.0, 40.0));
            x -= 44.0;
            let resp = ui.interact(b, ui.scope_id().with(("doc-btn", tip)), Sense::click()).on_hover_text(tip);
            // selectionToolButton's "selected" state.
            if resp.hovered() || (tip == "Selection tool" && self.selection_mode) {
                ui.painter().rect_filled(b, 4.0, pal().toolbar_gray);
            }
            ui.painter().text(b.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), pal().ink);
            if resp.clicked() {
                out.push(match tip {
                    "Page overview" => Out::Overview,
                    "Convert to text" => Out::Convert,
                    "Add page" => Out::AddPage,
                    "Selection tool" => {
                        // selectionMode = !selectionMode; off ends the selection.
                        self.selection_mode = !self.selection_mode;
                        if !self.selection_mode {
                            self.end_item_selection();
                        }
                        continue;
                    }
                    _ => Out::NotBuilt(tip),
                });
            }
        }
    }

    fn input(&mut self, ui: &mut egui::Ui, resp: &egui::Response, view: Rect, scale: f64, now: f64, out: &mut Vec<Out>) {
        let (wheel, ctrl, keys) = ui.input(|i| {
            let k = |key| i.key_pressed(key);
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
        // mainMouse is disabled in selection mode; selectionMouse takes the drags.
        if resp.dragged() && !self.selection_mode {
            let d = resp.drag_delta();
            self.center.0 -= d.x as f64 / scale;
            self.center.1 -= d.y as f64 / scale;
        }
        if !ui.memory(|m| m.focused().is_none()) {
            return;
        }
        let h = view.height() as f64 / scale;
        let [pgup, pgdn, up, down, left, right] = keys;
        if pgup {
            self.center.1 -= h;
        }
        if pgdn {
            self.center.1 += h;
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
        for (b, glyph, enabled, step) in [(prev, "\u{2039}", self.current > 0, -1i64), (next, "\u{203a}", self.current + 1 < self.doc.pages.len(), 1)] {
            let resp = ui.interact(b, ui.scope_id().with(("doc-page", step)), Sense::click());
            if enabled && resp.hovered() {
                ui.painter().rect_filled(b, 4.0, pal().toolbar_gray);
            }
            let col = if enabled { pal().ink } else { Color32::GRAY };
            ui.painter().text(b.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(24.0), col);
            if enabled && resp.clicked() {
                self.go_to_page((self.current as i64 + step) as usize, now);
            }
        }
        if wide {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((self.label_until - now).max(0.0)));
        }
    }
}

/// The selection tool and the undo stack (docs/traces/selection.md).
impl DocumentView {
    /// The current page's bytes as the worker would load them: held in memory, else the file,
    /// else a new page's blank scene (APPROX: loadLines on a missing file builds the scene the
    /// app's initPage makes; rmclient takes its blank page with one layer).
    fn page_bytes(&self, pid: &str) -> Vec<u8> {
        if let Some(b) = self.doc.pending.get(pid) {
            return b.clone();
        }
        std::fs::read(self.doc.dir.join(&self.id).join(format!("{pid}.rm")))
            .unwrap_or_else(|_| crate::pageedit::blank_page_sized(&self.author, "Layer 1", crate::pageedit::DEFAULT_PAPER))
    }

    /// The current page's editable scene, loaded (or loaded again when another writer replaced
    /// the page, which drops its history) on first use.
    fn editor(&mut self) -> Option<&mut Editor> {
        let pid = self.doc.pages.get(self.current)?.0.clone();
        let bytes = self.page_bytes(&pid);
        if self.editor.as_ref().is_none_or(|e| e.page != pid || e.bytes != bytes) {
            if let Ok(file) = std::fs::read(self.doc.dir.join(&self.id).join(format!("{pid}.rm"))) {
                self.file_base.insert(pid.clone(), file_hash(&file));
            }
            match crate::sceneedit::PageScene::load(&bytes, &self.author) {
                Ok(scene) => self.editor = Some(Editor { page: pid, bytes, scene, stack: crate::undo::Stack::new() }),
                Err(e) => {
                    // A legacy page is edited after its migration, which rmclient does not
                    // write back (lines_legacy).
                    log::warn!("page {pid} cannot be edited: {e:#}");
                    self.editor = None;
                }
            }
        }
        self.editor.as_mut()
    }

    /// The stack's changed(): the edited scene is held for the store set and drawn again.
    fn stored(&mut self) {
        let Some(e) = self.editor.as_mut() else { return };
        let bytes = e.scene.write();
        e.bytes = bytes.clone();
        let pid = e.page.clone();
        self.doc.pending.insert(pid.clone(), bytes);
        if !self.edited.contains(&pid) {
            self.edited.push(pid);
        }
        self.loaded = None;
        self.tex = None;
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

    /// undoAvailableChanged: the availability when it changed since last asked.
    pub fn take_undo_changed(&mut self) -> Option<bool> {
        self.editor.as_mut().and_then(|e| e.stack.take_changed()).map(|(u, _)| u)
    }

    /// selectionMouse's frame and what it asks for.
    fn selection_frame(&mut self, ui: &mut egui::Ui, resp: &egui::Response, out: &mut Vec<Out>, can_edit: bool) {
        let Some(v) = self.view else { return };
        let note = self.note_page();
        for o in self.tool.ui(ui, resp, &v, note, can_edit) {
            use super::selection::Out as S;
            match o {
                S::SelectRect { rect, toggle } => self.add_selection_rect(rect, toggle),
                // endItemSelection, then selectImageAtPoint (not built: rmclient keeps image
                // items raw, so there is no image to select).
                S::ClickOutside => self.end_item_selection(),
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
        match rect {
            Some(rect) if !sel.is_empty() => {
                log::debug!("selected {} items", sel.iter().map(|s| s.ids.len()).sum::<usize>());
                self.tool.handler = Some(super::selection::Handler {
                    sel,
                    rect,
                    pending: super::selection::IDENTITY,
                    from_paste,
                    // SelectionAnalyzer: any item of type 3 (rmclient selects lines only).
                    contains_stroke: true,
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
        let Some((action, sel)) = e.scene.commit_transform(&h.sel, h.pending) else { return };
        // After a paste, the paste and its first commit are one step (FUN_1408f3920 merging
        // into a SceneMacroAction).
        if h.from_paste {
            e.stack.push_and_merge(Box::new(action), &mut e.scene);
        } else {
            e.stack.push(Box::new(action), &mut e.scene);
        }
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
        for s in &h.sel {
            if let Some(seq) = copy.seqs.get_mut(&s.parent) {
                for n in seq.iter_mut().filter(|n| s.ids.contains(&n.id)) {
                    if let Some(crate::lines::Sub { v: crate::lines::ItemValue::Line(l), .. }) = &mut n.value {
                        crate::sceneedit::transform_line(l, h.pending);
                    }
                }
            }
        }
        if let Some(r) = copy.bounds(&h.sel)
            && let Some(t) = self.tool.handler.as_mut()
        {
            t.rect = r;
        }
        let Ok(f) = copy.file() else { return };
        let mut sc = scene::Scene::from_file(&f);
        sc.images.dir = Some(crate::images::resource_dir(&self.doc.dir, &self.id, &pid));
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
        let Some(e) = self.editor() else { return };
        if e.stack.undo(&mut e.scene) {
            self.stored();
        }
    }

    pub fn redo(&mut self) {
        let Some(e) = self.editor() else { return };
        if e.stack.redo(&mut e.scene) {
            self.stored();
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
                if let Some(crate::lines::Sub { v: crate::lines::ItemValue::Line(l), .. }) = &mut it.value {
                    crate::sceneedit::transform_line(l, m);
                }
            }
        }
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
        self.selection_mode = true;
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
        let Some(e) = self.editor() else { return };
        let Some(layer) = e.scene.current_layer() else { return };
        let Some((action, sel)) = e.scene.paste(layer, items, scale, pos) else { return };
        e.stack.push(Box::new(action), &mut e.scene);
        self.stored();
        self.open_selection(sel, true);
    }

    /// The strokes a selection conversion sends (startSelectionToolJob with the clones): the
    /// page job's line filter over cloneSelectedItems' copies (handwriting-selection.md 1.2).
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
