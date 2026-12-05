//! The document view's context menu, link clicks, pinch zoom, scrollbars and loading indicator
//! (DocumentView.qml, DocumentViewport.qml; docs/app/main.md 10.1 and 10.2). A child of
//! document.rs, which calls `bits_input` after its own input and `bits_overlay` last.

use super::{DocumentView, Out};
use crate::links::{self, Activation, SceneLink};
use crate::ui::actions::{self, A, Ctx};
use eframe::egui::{self, CursorIcon, Pos2, Rect};

/// State the view keeps for these parts.
#[derive(Default)]
pub struct Bits {
    /// The menu context for this frame, set by the shell before `ui` (the viewport is the
    /// action handler while the view shows, main.md 10.2).
    pub actions: Ctx,
    /// textMode and selectionMode (DocumentView.qml:41-43). Not built: always false here; the
    /// text and selection tools set them.
    pub text_mode: bool,
    pub selection_mode: bool,
    /// The current page's links as read, keyed by the document's page ids and the current
    /// index, so a page edit (add, delete, move, duplicate, convert) reads them again.
    links: Option<(u64, Vec<SceneLink>)>,
    /// mainMouse.linkIndexPressed (DocumentViewport.qml:850).
    link_pressed: i32,
    /// A press on the viewport is in progress (mainMouse holds the grab).
    pressed_in_view: bool,
}

/// One context menu row.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Item { action: A, text: &'static str, enabled: bool, shortcut: String },
    Separator,
}

/// The context menu (DocumentViewport.qml:792-830): Copy, Cut, Paste, Paste without formatting
/// (text mode), Convert to text and Delete (selection mode), a separator, Bold and Italic, a
/// separator and Select all (text mode). The menu's `visible:` bindings hide those rows; the
/// first three follow their action's visible (menu/MenuItem.qml:13). A disabled action's row
/// shows greyed. Text and enabled come from the action (actions::props), so each row follows
/// the handler rules as they are built.
pub fn context_menu(text_mode: bool, selection_mode: bool, c: &Ctx) -> Vec<Entry> {
    let rows: [(Option<A>, Option<bool>); 11] = [
        (Some(A::Copy), None),
        (Some(A::Cut), None),
        (Some(A::Paste), None),
        (Some(A::PasteWithoutFormatting), Some(text_mode)),
        (Some(A::ConvertSelectionToText), Some(selection_mode)),
        (Some(A::DeleteSelection), Some(selection_mode)),
        (None, Some(text_mode)),
        (Some(A::Bold), Some(text_mode)),
        (Some(A::Italic), Some(text_mode)),
        (None, Some(text_mode)),
        (Some(A::SelectAll), Some(text_mode)),
    ];
    let mut v = Vec::new();
    for (a, visible) in rows {
        match a {
            None if visible.unwrap_or(true) => v.push(Entry::Separator),
            None => {}
            Some(a) => {
                let p = actions::props(a, c);
                if visible.unwrap_or(p.visible) {
                    v.push(Entry::Item { action: a, text: p.text, enabled: p.enabled, shortcut: actions::shortcut_text(a, c) });
                }
            }
        }
    }
    v
}

/// What the link cache is keyed on: the current index and every page id in order, so a page
/// edit (add, delete, move, duplicate, convert) reads and maps the links again.
fn links_key(current: usize, pages: &[(String, Option<i64>)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    current.hash(&mut h);
    for (id, _) in pages {
        id.hash(&mut h);
    }
    h.finish()
}

impl DocumentView {
    /// The scene bounds the view pans within (rmclient's limitScrollingToPaper: the page rect).
    fn bits_bounds(&mut self) -> (f64, f64, f64, f64) {
        self.page().map(|p| p.rect()).unwrap_or((-702.0, 0.0, 1404.0, 1872.0))
    }

    /// The current page's links: a PDF document's page with a source page (EPUB books have
    /// none, crate::links). Internal links go through the adaptor's page mapping.
    ///
    /// INFERRED: the rects are moved left by W/2 onto the drawn page. As traced, FUN_14071dc50
    /// leaves them in the page's own frame (x from 0 at the left edge) while the page is drawn
    /// at -W/2..W/2 and linkAt (FUN_1408a7ac0) compares the scene point as it is; a shipped app
    /// with every PDF link half a page off is unlikely, so the shift is taken to be in code not
    /// traced (docs/poam.md row 15 has the live check).
    fn bits_links(&mut self) -> &[SceneLink] {
        let key = links_key(self.current, &self.doc.pages);
        if self.bits.links.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut v = Vec::new();
            if self.doc.is_pdf
                && let (Some(n), Some(bytes)) = (self.doc.source_index(self.current), self.doc.pdf.clone())
            {
                match links::extract_pdf(&bytes, self.doc.password.as_deref(), n, true) {
                    Ok(found) => {
                        let redirect: Vec<Option<usize>> = (0..self.doc.pages.len()).map(|i| self.doc.source_index(i)).collect();
                        let w = self.bits_bounds().2;
                        v = found
                            .into_iter()
                            .map(|l| {
                                let mut l = links::map_internal(l, &redirect);
                                l.rect.0 -= w / 2.0;
                                l
                            })
                            .collect();
                    }
                    Err(e) => log::debug!("links of page {}: {e:#}", self.current),
                }
            }
            self.bits.links = Some((key, v));
        }
        &self.bits.links.as_ref().unwrap().1
    }

    fn bits_link_at(&mut self, view: Rect, scale: f64, p: Pos2) -> Option<SceneLink> {
        let s = self.to_scene(view, scale, p);
        links::link_at(self.bits_links(), s).cloned()
    }

    /// pageBoundsContainsPos: inside the page as ShadowOverlay bounds it (note pages twice as
    /// tall, so the bottom never counts as outside), edges excluded.
    fn bits_in_page(&mut self, view: Rect, scale: f64, p: Pos2) -> bool {
        let (x, y, w, mut h) = self.bits_bounds();
        if self.note_page() {
            h *= 2.0;
        }
        let (sx, sy) = self.to_scene(view, scale, p);
        sx > x && sx < x + w && sy > y && sy < y + h
    }

    /// Links, the cursor shape and the context menu, after the view's own input.
    pub(super) fn bits_input(&mut self, ui: &mut egui::Ui, resp: &egui::Response, view: Rect, _scale: f64, now: f64, out: &mut Vec<Out>) {
        let scale = self.viewport_scale(view.size()) * self.scale_factor;
        let (pressed, released, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.interact_pos()));
        // mainMouse is enabled only outside selection mode, and handles links on every page.
        if !self.bits.selection_mode && self.load_error.is_none() {
            if let Some(p) = pos.filter(|_| pressed && resp.hovered()) {
                // onPressed: remember the link under the press (its index, -1 for none or for
                // any URL link).
                self.bits.link_pressed = self.bits_link_at(view, scale, p).filter(SceneLink::valid).map_or(-1, |l| l.index());
                self.bits.pressed_in_view = true;
            }
            if released && std::mem::take(&mut self.bits.pressed_in_view) {
                // onClicked: the link under the release, if its index is the one pressed. URL
                // links all have index -1, as does a press on no link, so a press anywhere
                // released on a URL link opens it (copied; ISSUES.md).
                if let Some(p) = pos.filter(|p| view.contains(*p))
                    && let Some(l) = self.bits_link_at(view, scale, p).filter(|l| l.valid() && l.index() == self.bits.link_pressed)
                {
                    self.bits_activate(&l, now, out);
                }
                self.bits.link_pressed = -1;
            }
            // mouseCursorMoved: a pointing hand over a link, an I-beam in the page, else an arrow.
            if let Some(p) = resp.hover_pos() {
                let icon = if self.bits_link_at(view, scale, p).is_some_and(|l| l.valid()) {
                    CursorIcon::PointingHand
                } else if self.bits_in_page(view, scale, p) {
                    CursorIcon::Text
                } else {
                    CursorIcon::Default
                };
                ui.ctx().set_cursor_icon(icon);
            }
        }
        // Right press: contextMenu.popup at the cursor, on every page and in selection mode
        // (DocumentViewport.qml:895-898, 916-919, 1145-1148). APPROX: egui opens it on the
        // secondary click's release, the app on the press.
        let entries = context_menu(self.bits.text_mode, self.bits.selection_mode, &self.bits.actions);
        resp.context_menu(|ui| {
            for e in &entries {
                match e {
                    Entry::Separator => {
                        ui.separator();
                    }
                    Entry::Item { action, text, enabled, shortcut } => {
                        let b = egui::Button::new(*text).shortcut_text(shortcut.as_str());
                        if ui.add_enabled(*enabled, b).clicked() {
                            // menu/MenuItem.qml emits action.triggered(); the shell's run()
                            // checks enabled as ProxyAction does.
                            out.push(Out::Action(*action));
                            ui.close();
                        }
                    }
                }
            }
        });
    }

    /// SceneLinkHandler in DocumentView.qml:272-290.
    fn bits_activate(&mut self, l: &SceneLink, now: f64, out: &mut Vec<Out>) {
        match l.activate() {
            Activation::OpenUrl(u) => out.push(Out::OpenUrl(u)),
            // onGoToPage: nothing for the current page, else setCurrentPage, which warns
            // outside the document.
            Activation::GoToPage(i) if i as usize == self.current => {}
            Activation::GoToPage(i) if i < 0 || i as usize >= self.doc.pages.len() => {
                log::warn!("invalid page index {i}");
            }
            Activation::GoToPage(i) => self.go_to_page(i as usize, now),
            // onToggleCheckbox: toggleCheckboxByIndex when canEditDocuments. Checkbox links come
            // from typed text, which this view does not lay out for clicks yet.
            Activation::ToggleCheckbox(i) => log::info!("document view: checkbox {i} toggling is not built"),
            Activation::Nothing => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_ctx() -> Ctx {
        Ctx {
            active: true,
            logged_in: true,
            document_visible: true,
            viewing: true,
            can_edit_documents: true,
            doc: Some(actions::DocCtx { scale_factor: 1.0, note_page: true }),
            ..Ctx::default()
        }
    }

    #[test]
    fn the_menu_shows_copy_cut_paste_greyed_outside_the_edit_modes() {
        let rows = context_menu(false, false, &doc_ctx());
        let names: Vec<_> = rows
            .iter()
            .map(|e| match e {
                Entry::Item { text, enabled, .. } => (*text, *enabled),
                Entry::Separator => ("-", false),
            })
            .collect();
        assert_eq!(names, [("Copy", false), ("Cut", false), ("Paste", false)]);
        let Entry::Item { shortcut, .. } = &rows[0] else { panic!() };
        assert_eq!(shortcut, "Ctrl+C");
    }

    #[test]
    fn text_mode_and_selection_mode_add_their_rows_in_the_apps_order() {
        let texts = |t, s| -> Vec<&'static str> {
            context_menu(t, s, &doc_ctx())
                .into_iter()
                .map(|e| match e {
                    Entry::Item { text, .. } => text,
                    Entry::Separator => "-",
                })
                .collect()
        };
        assert_eq!(texts(true, false), ["Copy", "Cut", "Paste", "Paste without formatting", "-", "Bold", "Italic", "-", "Select all"]);
        assert_eq!(texts(false, true), ["Copy", "Cut", "Paste", "Convert to text", "Delete"]);
    }

    /// The link cache follows the page list: the same index after a page edit reads again.
    #[test]
    fn the_link_cache_key_follows_page_edits() {
        let mut pages: Vec<(String, Option<i64>)> = vec![("a".into(), Some(0)), ("b".into(), Some(1))];
        let k = links_key(0, &pages);
        assert_eq!(k, links_key(0, &pages.clone()));
        assert_ne!(k, links_key(1, &pages));
        pages.insert(1, ("n".into(), None));
        assert_ne!(k, links_key(0, &pages), "a page added after the current one still remaps");
        pages.remove(1);
        pages.swap(0, 1);
        assert_ne!(k, links_key(0, &pages), "a moved page");
    }
}
