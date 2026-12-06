//! ChildWindow (qml/client/desktop/ChildWindow.qml, main.qml:171-180 and 246-288; main.md
//! 2.8 and 10.3): "Open in a new window" shows a document in a window of its own, a
//! DocumentView with parentWindow set to it. The view is the same as the main window's, so
//! each window's pass puts its view in App::document (the main window's parked meanwhile) and
//! runs the shell's document code unchanged: its store set, upload timer, layers, overview,
//! text mode and selection all belong to that window's view.

use super::{App, document, pal};
use eframe::egui::{self, Vec2, ViewportBuilder, ViewportCommand, ViewportId};

pub(super) struct ChildWindow {
    pub id: ViewportId,
    /// The window's DocumentView; None only while its pass has it in App::document.
    pub view: Option<document::DocumentView>,
    pub doc: String,
    pub title: String,
    /// window.width x 0.9 by window.height x 0.9 when it was made (ChildWindow.qml:8-9).
    pub size: Vec2,
    /// closeAction picked this window (activeWindow.close()).
    pub close: bool,
}

impl App {
    /// openDocumentInWindow (main.qml:171-180): requestOpenDocument's checks and password,
    /// then a ChildWindow with the document, then DocumentSelection.clear(). Navigator's
    /// export check is not on this path.
    pub(super) fn open_document_in_window(&mut self, ctx: &egui::Context, id: &str) {
        if !self.entries.iter().any(|e| e.id == id && e.kind != crate::library::Kind::Collection) {
            log::warn!("openDocumentInWindow: No document set");
            return;
        }
        self.request_open_document(ctx, id, None, true);
    }

    /// The opened view goes into a new ChildWindow (the callback of openDocumentInWindow).
    pub(super) fn add_child_window(&mut self, mut view: document::DocumentView, name: &str) {
        view.child = true;
        self.next_child += 1;
        let id = ViewportId::from_hash_of(("rmclient-child", self.next_child));
        let doc = view.id.clone();
        // qsTr("reMarkable - %1").arg(document.visibleName).
        // UX-FIX(qml/client/desktop/ChildWindow.qml:10): app shows "reMarkable - <name>"; we show
        // "rmclient - <name>" because the project is not reMarkable's product (trademark,
        // docs/publishing.md 1).
        let title = format!("{} - {name}", super::sheets::PRODUCT);
        self.children.push(ChildWindow { id, view: Some(view), doc, title, size: self.main_size * 0.9, close: false });
        self.library.selection.clear();
    }

    /// actions.documentViews.window(id): the window showing document `id`, if one does
    /// (DocumentView.open adds it, onClosed removes it).
    pub(super) fn document_window(&self, id: &str) -> Option<ViewportId> {
        if self.document.as_ref().is_some_and(|d| d.id == id) {
            return Some(ViewportId::ROOT);
        }
        self.children.iter().find(|c| c.doc == id).map(|c| c.id)
    }

    /// Runs `f` with child `k`'s view in App::document and the main window's parked.
    pub(super) fn with_child<R>(&mut self, k: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        let mut parked = self.children[k].view.take();
        std::mem::swap(&mut self.document, &mut parked);
        let r = f(self);
        std::mem::swap(&mut self.document, &mut parked);
        self.children[k].view = parked;
        r
    }

    /// Runs `f` with the view showing document `id` in App::document: a ChildWindow's when one
    /// shows it, else the main window's.
    pub(super) fn with_doc<R>(&mut self, id: &str, f: impl FnOnce(&mut Self) -> R) -> R {
        let main = self.document.as_ref().is_some_and(|d| d.id == id);
        match self.children.iter().position(|c| c.doc == id) {
            Some(k) if !main => self.with_child(k, f),
            _ => f(self),
        }
    }

    /// The held scenes of document `id` in whichever window shows it (export reads them, as the
    /// worker does, export.md 0).
    pub(super) fn held_scenes(&self, id: &str) -> std::collections::HashMap<String, Vec<u8>> {
        self.document
            .iter()
            .chain(self.children.iter().filter_map(|c| c.view.as_ref()))
            .find(|d| d.id == id)
            .map(|d| d.doc.pending.clone())
            .unwrap_or_default()
    }

    /// Each child's store set and upload timers (App::document_timers per view).
    pub(super) fn child_timers(&mut self, ctx: &egui::Context, now: f64) {
        for k in 0..self.children.len() {
            self.with_child(k, |app| app.document_timers(ctx, now));
        }
    }

    /// Every ChildWindow's pass, each in its own native window (embedded in the main one when
    /// the backend has a single window, as in tests).
    pub(super) fn child_windows(&mut self, ctx: &egui::Context) {
        let mut k = 0;
        while k < self.children.len() {
            let c = &self.children[k];
            let builder = ViewportBuilder::default().with_title(c.title.clone()).with_app_id("rmclient").with_inner_size(c.size);
            let id = c.id;
            let open = ctx.show_viewport_immediate(id, builder, |ui, _| self.with_child(k, |app| app.child_pass(ui, k)));
            if open {
                k += 1;
            } else {
                // The window is not destroyed in QML, only hidden; nothing reuses it.
                self.children.remove(k);
                if self.active_child == Some(id) {
                    self.active_child = None;
                }
            }
        }
    }

    /// One pass of child `k`, its view in App::document. False once it has closed.
    fn child_pass(&mut self, ui: &mut egui::Ui, k: usize) -> bool {
        let ctx = ui.ctx().clone();
        let id = self.children[k].id;
        let (close_requested, focused) = ui.input(|i| (i.viewport().close_requested(), i.viewport().focused == Some(true)));
        // onActiveChanged: the window becoming active makes it activeWindow.
        if focused {
            self.active_child = Some(id);
        }
        // eframe runs App::raw_input_hook for the root viewport only.
        ctx.input_mut(|i| super::clipboard_events(&mut i.events, crate::images::clip::Offer::read_text));
        // ActionManager's shortcuts fire while a ChildWindow has focus (transient parent,
        // main.md 4.4). Inferred: an action that reaches a document view reaches this one, as
        // the active window's focus item takes it. Ctrl+F4 is closeAction alone (the
        // round-robin with the window's own Close Shortcut is a UX-FIX, actions.rs
        // match_shortcut).
        // UX-FIX(ActionManager.qml:23, 385; main.qml:569-591): the actionHandler is the active
        // window's focus item, this window's view, but importFilesAction's and deleteAction's
        // conditions read the main window's documentView.visible. With the main window on the
        // library, Ctrl+I in this window's text mode alternates between Italic and Import, and
        // Del trashes the library selection instead of deleting a character. We judge them by
        // this window's view (Ctx.document_visible), because a key typed into a document should
        // not act on the library.
        if focused {
            self.action_keys(&ctx);
        }
        // onClosing (the window's close button, or closeAction): childDocumentView.hide(),
        // "Release document lock".
        if close_requested || self.children[k].close {
            if self.document.is_some() {
                self.hide_document(&ctx);
            }
            self.drop_dialog_of(id);
            return false;
        }
        // UX-FIX(main.md 10.3, SearchResultsHeader.qml): in a ChildWindow the app's search bar
        // reads documentView.pageCount and currentPage, which resolve to the main window's
        // view, so its progress and start page are the main document's; ours uses this
        // window's view, because searching one document by another's page count is wrong.
        let had_dialog = self.dialog.is_some();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal().light)).show(ui, |ui| {
            if self.dialog.is_some() && self.dialog_owner == Some(id) {
                // A dialog this window's view raised (Export, the page overview's Tag): drawn
                // over this window, its result applied to this view. Inferred: the app's
                // dialogs are children of the view's window.
                self.dialogs(ui);
            } else if self.document.is_some() {
                // Escape (Keys.onEscapePressed: childWindow.close()) and every other way the
                // view hides itself end in hide_document, which clears App::document.
                self.document_screen(ui);
            }
        });
        if !had_dialog && self.dialog.is_some() {
            self.dialog_owner = Some(id);
        } else if self.dialog.is_none() && self.dialog_owner == Some(id) {
            self.dialog_owner = None;
        }
        if self.document.is_none() {
            self.drop_dialog_of(id);
            ctx.send_viewport_cmd_to(id, ViewportCommand::Close);
            return false;
        }
        true
    }

    /// A closing window takes its dialog with it.
    fn drop_dialog_of(&mut self, id: ViewportId) {
        if self.dialog_owner == Some(id) {
            self.dialog = None;
            self.dialog_owner = None;
        }
    }

    /// closeAction (ActionManager.qml:325-338): the active window if it is not the main one,
    /// else the main window's document. With neither nothing happens (quitOnLastWindowClose is
    /// macOS only).
    pub(super) fn close_action(&mut self, ctx: &egui::Context) {
        if let Some(c) = self.active_child.and_then(|id| self.children.iter_mut().find(|c| c.id == id)) {
            c.close = true;
            ctx.request_repaint_of(c.id);
        } else if self.document.is_some() {
            self.hide_document(ctx);
        }
    }

    /// Every child's worker completes its deferred work, without hide(): quitting destroys
    /// the windows with the main one (main.md 2.8), and ~DocumentWorker stores (as for the
    /// main view, release_document). Logging out does the same (PlatformApp::logout step 1
    /// completes each open document's jobs); inferred: the windows then close, as their
    /// documents leave with the library.
    pub(super) fn release_children(&mut self) {
        for k in 0..self.children.len() {
            self.with_child(k, |app| app.release_document());
        }
        self.children.clear();
        self.active_child = None;
        if self.dialog_owner.take().is_some() {
            self.dialog = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// Open in a new window: the document opens in its own view, the library selection
    /// clears, canOpen turns off for it while the window is up, the main window's library
    /// stays, an edit in the window is held and stored by that window's store set, a second
    /// open of the same document raises the window instead, and the window's close writes
    /// lastOpenedPage and requests one upload.
    #[test]
    fn open_in_a_new_window_has_its_own_view_and_closes_like_the_sheet() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000c1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-childwin-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 2, "pages": ["A", "B"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"Notes","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx))));
        app.client_edit = true;
        app.main_size = Vec2::new(1000.0, 800.0);
        let uploads = |krx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::sync::Request>| {
            let mut n = 0;
            while krx.try_recv().is_ok() {
                n += 1;
            }
            n
        };
        app.library.selection = vec![D.to_string()];
        assert!(actions::props(A::OpenWindow, &app.ctx()).enabled, "canOpen");
        app.run(&ctx, A::OpenWindow);
        assert!(app.document.is_none(), "the main window keeps the library");
        assert_eq!(app.children.len(), 1);
        let w = &app.children[0];
        assert_eq!((w.title.as_str(), w.size), ("rmclient - Notes", Vec2::new(900.0, 720.0)));
        assert!(w.view.as_ref().is_some_and(|v| v.child && v.id == D));
        assert!(app.library.selection.is_empty(), "DocumentSelection.clear()");
        // documentViews.window(id) is set: canOpen is off for it.
        app.library.selection = vec![D.to_string()];
        assert!(!actions::props(A::OpenWindow, &app.ctx()).enabled, "only one window per document");
        uploads(&mut krx);

        // Frames: the main window and the child's (embedded here, a single-window context).
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| {
                app.main_window(ui);
                app.child_windows(ui.ctx());
            })
            .textures_delta.clear();
        };
        frame(&mut app, vec![]);
        assert_eq!(app.children.len(), 1, "still open");
        assert!(app.children[0].view.as_ref().is_some_and(|v| v.layers_button.is_some()), "the window's pass drew its header");

        // An edit in the window: its own store set holds and then writes the page.
        app.with_child(0, |app| app.layer_op(layers::Op::AddLayer, 1.0));
        assert!(app.document.is_none());
        let v = app.children[0].view.as_ref().unwrap();
        assert_eq!(v.stores, ["A".to_string()]);
        let rm = dir.join(D).join("A.rm");
        assert!(!rm.exists());
        app.child_timers(&ctx, 1000.0);
        assert!(rm.exists(), "the window's store set wrote the page");

        // Opening it again from the library raises the window instead of a second view.
        app.open_document(&ctx, D, None);
        assert!(app.document.is_none() && app.children.len() == 1);

        // closeAction with the window active: it closes through hide().
        uploads(&mut krx);
        app.with_child(0, |app| app.document.as_mut().unwrap().go_to_page(1, 1001.0));
        app.active_child = Some(app.children[0].id);
        app.run(&ctx, A::Close);
        frame(&mut app, vec![]);
        assert!(app.children.is_empty() && app.active_child.is_none(), "closed");
        let m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{D}.metadata"))).unwrap()).unwrap();
        assert_eq!(m["lastOpenedPage"], 1, "hide()'s setLastOpenedPage");
        assert_eq!(uploads(&mut krx), 1, "one upload per close");
        app.library.selection = vec![D.to_string()];
        assert!(actions::props(A::OpenWindow, &app.ctx()).enabled, "documentViews.remove on close");

        // Quitting with a window open and a page held stores it, without hide(). The window
        // reopens on lastOpenedPage, B.
        app.run(&ctx, A::OpenWindow);
        assert_eq!(app.children[0].view.as_ref().map(|v| v.current), Some(1));
        app.with_child(0, |app| app.layer_op(layers::Op::AddLayer, 1002.0));
        let b = dir.join(D).join("B.rm");
        assert!(!b.exists());
        eframe::App::on_exit(&mut app);
        assert!(app.children.is_empty());
        assert!(b.exists(), "~DocumentWorker stores the held page");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Two views at once, X in the main window and Y in a ChildWindow: work routed by document
    /// id (a conversion's result, a sync's page reload, export's held scenes) reaches the view
    /// that shows it, and an edit in Y leaves X alone. A dialog Y's pass raised is drawn in Y,
    /// not over the main window, and goes when Y closes.
    #[test]
    fn work_for_a_windowed_document_reaches_its_window_and_not_the_main_view() {
        const X: &str = "6f0d6a6e-0000-4000-8000-0000000000c2";
        const Y: &str = "6f0d6a6e-0000-4000-8000-0000000000c3";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-childwin2-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        for d in [X, Y] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["P"]});
            std::fs::write(dir.join(format!("{d}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
            std::fs::write(dir.join(format!("{d}.metadata")), br#"{"visibleName":"n","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        }
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.library.selection = vec![Y.to_string()];
        app.run(&ctx, A::OpenWindow);
        app.open_document(&ctx, X, None);
        assert_eq!((app.document.as_ref().map(|d| d.id.as_str()), app.children.len()), (Some(X), 1));
        // An edit routed to Y holds Y's page only.
        app.with_doc(Y, |app| app.layer_op(layers::Op::AddLayer, 1.0));
        assert!(app.document.as_ref().unwrap().doc.pending.is_empty(), "X untouched");
        assert!(app.held_scenes(Y).contains_key("P") && app.held_scenes(X).is_empty());
        // with_doc on the main document stays on the main view.
        assert_eq!(app.with_doc(X, |app| app.document.as_ref().map(|d| d.id.clone())), Some(X.to_string()));
        assert_eq!(app.with_doc(Y, |app| app.document.as_ref().map(|d| d.id.clone())), Some(Y.to_string()));
        // A dialog owned by Y is not drawn by the main window, and closing Y drops it.
        app.dialog = Some(Dialog::PageTags);
        app.dialog_owner = Some(app.children[0].id);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        ctx.run_ui(egui::RawInput { screen_rect: screen, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        assert!(app.document.is_some(), "the main window still drew its own view");
        app.active_child = Some(app.children[0].id);
        app.run(&ctx, A::Close);
        ctx.run_ui(egui::RawInput { screen_rect: screen, ..Default::default() }, |ui| {
            app.main_window(ui);
            app.child_windows(ui.ctx());
        })
        .textures_delta.clear();
        assert!(app.children.is_empty() && app.dialog.is_none() && app.dialog_owner.is_none());
        assert!(dir.join(Y).join("P.rm").exists(), "Y's hide() stored its held page");
        assert!(app.document.as_ref().is_some_and(|d| d.id == X), "the main view stays");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A ChildWindow's pass runs the action shortcuts too (eframe's raw_input_hook is the root
    /// viewport's only): in its text mode Ctrl+V reaches pasteAction with only text/html on
    /// the clipboard, Ctrl+Z is undoAction once, and Ctrl+Shift+Z reaches keyAction.
    #[test]
    fn a_child_windows_text_mode_takes_the_action_shortcuts() {
        use crate::images::clip::{Offer, set_test_offer};
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000c4";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-childwin3-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["P"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"n","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.library.selection = vec![D.to_string()];
        app.run(&ctx, A::OpenWindow);
        app.with_child(0, |app| app.enter_text_mode(0.0));
        set_test_offer(None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        // The child is embedded in this single-window context, so it reads the root's input.
        let frame = |app: &mut App, events: Vec<egui::Event>, m: egui::Modifiers| {
            let mut raw = egui::RawInput { screen_rect: screen, events: [vec![egui::Event::ModifiersChanged(m)], events].concat(), ..Default::default() };
            raw.viewports.entry(ViewportId::ROOT).or_default().focused = Some(true);
            ctx.run_ui(raw, |ui| {
                app.main_window(ui);
                app.child_windows(ui.ctx());
            })
            .textures_delta
            .clear();
        };
        let text = |app: &App| {
            let d = app.children[0].view.as_ref().unwrap();
            let b = d.doc.pending.get("P").cloned().unwrap_or_default();
            String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units())
        };
        frame(&mut app, vec![], egui::Modifiers::NONE);
        frame(&mut app, vec![egui::Event::Text("ab".into())], egui::Modifiers::NONE);
        assert_eq!(text(&app), "ab");
        let html = crate::textedit::clipboard_html(&[(crate::textedit::ParagraphStyle::PARAGRAPH, "c".into())]);
        app.clip_text.store(false, Ordering::SeqCst);
        app.set_clipboard_html(html.clone());
        set_test_offer(Some(Offer { html: Some(html), ..Default::default() }));
        frame(&mut app, vec![key(egui::Key::V, ctrl)], ctrl);
        assert_eq!(text(&app), "abc", "Ctrl+V reached the child's pasteAction");
        // Ctrl+Z once: undoAction, the paste alone.
        frame(&mut app, vec![key(egui::Key::Z, ctrl)], ctrl);
        assert_eq!(text(&app), "ab");
        // Ctrl+Shift+Z is keyAction's Redo.
        frame(&mut app, vec![key(egui::Key::Z, ctrl | egui::Modifiers::SHIFT)], ctrl | egui::Modifiers::SHIFT);
        assert_eq!(text(&app), "abc");
        set_test_offer(None);
        app.release_children();
        std::fs::remove_dir_all(&dir).ok();
    }
}
