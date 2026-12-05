//! The document view's context menu, link clicks, pinch zoom, scrollbars and loading indicator
//! (DocumentView.qml, DocumentViewport.qml; docs/app/main.md 10.1 and 10.2). A child of
//! document.rs, which calls `bits_input` after its own input and `bits_overlay` last.

use super::{DocumentView, Out};
use crate::ui::actions::{self, A, Ctx};
use eframe::egui::{self, Rect};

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

impl DocumentView {
    /// The context menu, after the view's own input.
    pub(super) fn bits_input(&mut self, _ui: &mut egui::Ui, resp: &egui::Response, _view: Rect, _scale: f64, _now: f64, out: &mut Vec<Out>) {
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
}
