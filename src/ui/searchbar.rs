//! The in-document search bar: SearchResultsHeader.qml (docs/app/main.md 10.5) over
//! crate::search's DocumentSearchController, and its shortcuts in DocumentView.qml (Ctrl+F,
//! Escape, 566-608). Shown in the document view's header in place of the tool buttons.

use crate::search::{Event, Search};
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use super::pal;

/// Values.contentMargin and baseMargin at the desktop's scale 0.5.
const CONTENT_MARGIN: f32 = 16.0;
const BASE_MARGIN: f32 = 8.0;
/// Colors.gray2, the results label and the separator.
const GRAY2: Color32 = Color32::from_rgb(0x6e, 0x63, 0x5e);
/// Colors.searchHighlightBlue `#4034A7FF` and searchActiveBlue `#8035A7FF`, as ARGB.
pub const HIGHLIGHT: u32 = 0x4034a7ff;
pub const ACTIVE: u32 = 0x8035a7ff;

pub struct SearchBar {
    pub visible: bool,
    /// searchField.text.
    pub text: String,
    /// committedSearchInput: the text of the last search started.
    pub committed: String,
    /// pageOnlyModifier.checked, true at start.
    pub page_only: bool,
    focus: bool,
    pub ctl: Search,
}

impl SearchBar {
    /// UX-FIX(main.qml:379): the app has one DocumentView for every document, so a bar left
    /// open shows again on the next document with its old text and a stale `0 / 0`, and `Page
    /// only` keeps its state; rmclient makes a view per document, so each opens with the bar
    /// hidden and `Page only` checked.
    pub fn new(current: usize) -> SearchBar {
        SearchBar { visible: false, text: String::new(), committed: String::new(), page_only: true, focus: false, ctl: Search::new(current) }
    }

    /// visible = true: onVisibleChanged focuses the field.
    pub fn show(&mut self) {
        self.visible = true;
        self.focus = true;
    }

    /// dismiss() (also onVisibleChanged when hidden): the committed input and the text cleared,
    /// the search cancelled, the bar hidden.
    pub fn dismiss(&mut self) -> Vec<Event> {
        self.committed.clear();
        self.text.clear();
        let ev = self.ctl.cancel();
        self.visible = false;
        self.focus = false;
        ev
    }

    /// Ctrl+F (DocumentView.qml:586-590): toggle the bar.
    pub fn toggle(&mut self) -> Vec<Event> {
        if self.visible {
            self.dismiss()
        } else {
            self.show();
            Vec::new()
        }
    }

    /// executeSearch(): a non-blank text is committed and searched from the current page
    /// ("always search relative to the current page"); a blank one cancels.
    pub fn execute_search(&mut self, current: usize, page_count: usize) -> Vec<Event> {
        if self.text.trim().is_empty() {
            return self.ctl.cancel();
        }
        self.committed = self.text.clone();
        self.ctl.search(&self.committed.clone(), current, self.page_only, page_count);
        Vec::new()
    }

    /// searchField.onTextChanged: cancel and uncommit; with Page only, search at once.
    pub fn text_changed(&mut self, current: usize, page_count: usize) -> Vec<Event> {
        let mut ev = self.ctl.cancel();
        self.committed.clear();
        if self.page_only {
            ev.extend(self.execute_search(current, page_count));
        }
        ev
    }

    /// The viewport's page changed: the controller's currentPageNumber binding, and with Page
    /// only and the bar shown, the search runs again on the new page (Connections
    /// onCurrentPageChanged).
    pub fn page_changed(&mut self, current: usize, page_count: usize) -> Vec<Event> {
        self.ctl.set_current_page(current);
        if self.page_only && self.visible {
            let mut ev = self.ctl.cancel();
            ev.extend(self.execute_search(current, page_count));
            return ev;
        }
        Vec::new()
    }

    /// resultsLabel: `%1 / %2` once a committed search has hits, `0 / 0` without, else empty.
    pub fn label(&self) -> String {
        if self.committed.is_empty() {
            String::new()
        } else if self.ctl.total() > 0 {
            format!("{} / {}", self.ctl.current + 1, self.ctl.total())
        } else {
            "0 / 0".into()
        }
    }

    fn prev_enabled(&self) -> bool {
        self.ctl.has_previous() || (!self.ctl.running && self.ctl.total() > 1)
    }

    fn next_enabled(&self) -> bool {
        self.ctl.has_next() || (!self.ctl.running && self.ctl.total() > 1)
    }

    /// The bar's window shortcuts, before the field sees the keys: Escape hides it; Return and
    /// Shift+Return step the results while there are any. A TextInput claims only keys below
    /// Escape through ShortcutOverride (docs/traces/qt-runtime.md), so Return reaches the
    /// Shortcut first and the field's onAccepted runs only when no results exist.
    pub fn keys(&mut self, ui: &egui::Ui) -> Vec<Event> {
        if !self.visible {
            return Vec::new();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            return self.dismiss();
        }
        if self.ctl.total() > 0 {
            if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter)) {
                return self.ctl.decrement();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                return self.ctl.increment();
            }
        }
        Vec::new()
    }

    /// Draws the bar in `r` (one header row) and runs its clicks and typing.
    pub fn ui(&mut self, ui: &mut egui::Ui, r: Rect, current: usize, page_count: usize) -> Vec<Event> {
        let mut ev = Vec::new();
        ui.painter().rect_filled(r, 0.0, pal().light);
        let inner = r.shrink2(Vec2::new(CONTENT_MARGIN, 0.0));
        let cy = r.center().y;
        // Right to left: clear, next, previous, Page only, the separator.
        let mut x = inner.max.x;
        let button = |ui: &mut egui::Ui, glyph: &str, tip: &str, enabled: bool, x: &mut f32| {
            let b = Rect::from_center_size(Pos2::new(*x - 20.0, cy), Vec2::splat(40.0));
            *x -= 40.0 + CONTENT_MARGIN;
            let resp = ui.interact(b, ui.scope_id().with(("search-btn", tip)), Sense::click());
            if enabled && resp.hovered() {
                ui.painter().rect_filled(b, 4.0, pal().toolbar_gray);
            }
            let col = if enabled { pal().dark } else { Color32::GRAY };
            ui.painter().text(b.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), col);
            enabled && resp.clicked()
        };
        if button(ui, "\u{2715}", "clear", true, &mut x) {
            return self.dismiss();
        }
        if button(ui, "\u{2304}", "next", self.next_enabled(), &mut x) {
            ev.extend(self.ctl.increment());
        }
        if button(ui, "\u{2303}", "previous", self.prev_enabled(), &mut x) {
            ev.extend(self.ctl.decrement());
        }
        // RMCheckBox `Page only`.
        let label = ui.painter().layout_no_wrap("Page only".into(), FontId::proportional(15.0), pal().dark);
        let cw = 20.0 + BASE_MARGIN + label.size().x;
        let cb = Rect::from_min_size(Pos2::new(x - cw, cy - 20.0), Vec2::new(cw, 40.0));
        x = cb.min.x - CONTENT_MARGIN;
        let resp = ui.interact(cb, ui.scope_id().with("search-page-only"), Sense::click());
        let bx = Rect::from_center_size(Pos2::new(cb.min.x + 10.0, cy), Vec2::splat(18.0));
        ui.painter().rect_stroke(bx, 2.0, Stroke::new(1.5, pal().dark), egui::StrokeKind::Inside);
        if self.page_only {
            ui.painter().rect_filled(bx.shrink(4.0), 1.0, pal().dark);
        }
        ui.painter().galley(Pos2::new(bx.max.x + BASE_MARGIN, cy - label.size().y / 2.0), label, pal().dark);
        if resp.clicked() {
            // onPageOnlyChanged: uncommit and cancel.
            self.page_only = !self.page_only;
            self.committed.clear();
            ev.extend(self.ctl.cancel());
        }
        // controlSeparator: 1 px, half the bar's height.
        ui.painter().line_segment([Pos2::new(x, cy - r.height() / 4.0), Pos2::new(x, cy + r.height() / 4.0)], Stroke::new(1.0, GRAY2));
        x -= CONTENT_MARGIN;
        // The lens, then the field with the results label at its right.
        ui.painter().text(Pos2::new(inner.min.x + 12.0, cy), Align2::CENTER_CENTER, "\u{2315}", FontId::proportional(22.0), pal().dark);
        let area = Rect::from_min_max(Pos2::new(inner.min.x + 24.0 + CONTENT_MARGIN, r.min.y), Pos2::new(x, r.max.y));
        let results = ui.painter().layout_no_wrap(self.label(), FontId::proportional(16.0), GRAY2);
        let lw = results.size().x;
        ui.painter().galley(Pos2::new(area.max.x - lw, cy - results.size().y / 2.0), results, GRAY2);
        let field_rect = Rect::from_min_max(Pos2::new(area.min.x, cy - 12.0), Pos2::new(area.max.x - lw - CONTENT_MARGIN, cy + 12.0));
        let before = self.text.clone();
        let te = egui::TextEdit::singleline(&mut self.text)
            .id(ui.scope_id().with("search-field"))
            .frame(egui::Frame::NONE)
            .font(FontId::proportional(16.0))
            .text_color(pal().dark)
            .hint_text(RichText::new("Search").color(pal().dark.gamma_multiply(0.5)));
        let fr = ui.put(field_rect, te);
        if std::mem::take(&mut self.focus) {
            fr.request_focus();
        }
        if self.text != before {
            ev.extend(self.text_changed(current, page_count));
        }
        // onAccepted: the field keeps its focus.
        if fr.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            ev.extend(self.execute_search(current, page_count));
            fr.request_focus();
        }
        // The 1 px underline, or the progress bar while a whole-document search runs.
        let line_y = r.max.y - CONTENT_MARGIN;
        if self.ctl.running && !self.page_only {
            let y = r.max.y - BASE_MARGIN;
            let bar = Rect::from_min_max(Pos2::new(area.min.x, y - 4.0), Pos2::new(area.max.x, y));
            ui.painter().rect_filled(bar, 2.0, pal().gray4);
            let f = if page_count == 0 { 0.0 } else { (self.ctl.last_searched.max(0) as f32 / page_count as f32).clamp(0.0, 1.0) };
            ui.painter().rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * f, bar.height())), 2.0, pal().dark);
        } else {
            ui.painter().line_segment([Pos2::new(area.min.x, line_y), Pos2::new(area.max.x, line_y)], Stroke::new(1.0, pal().dark));
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The label, executeSearch and dismiss without a page (no pages: the search finds
    /// nothing and the label reads `0 / 0`).
    #[test]
    fn label_follows_the_committed_search() {
        let mut b = SearchBar::new(0);
        b.show();
        assert_eq!(b.label(), "");
        b.text = "  ".into();
        b.execute_search(0, 0);
        assert_eq!(b.label(), "", "blank text commits nothing");
        b.text = "word".into();
        b.execute_search(0, 0);
        assert_eq!(b.committed, "word");
        assert_eq!(b.label(), "0 / 0");
        b.ctl.accept(0, vec![crate::search::Hit { rects: vec![] }; 3]);
        assert_eq!(b.label(), "1 / 3");
        b.dismiss();
        assert!(!b.visible && b.text.is_empty() && b.label().is_empty());
        assert!(b.page_only, "dismiss keeps the checkbox");
    }

    /// With Page only, typing searches at once and a page change searches again; without it
    /// typing only uncommits.
    #[test]
    fn page_only_searches_as_you_type() {
        let mut b = SearchBar::new(0);
        b.show();
        b.text = "a".into();
        b.text_changed(0, 2);
        assert!(b.ctl.running && b.committed == "a");
        b.page_changed(1, 2);
        assert!(b.ctl.running, "searched again on page 1");
        b.page_only = false;
        b.text = "ab".into();
        b.text_changed(1, 2);
        assert!(!b.ctl.running && b.committed.is_empty());
        b.page_changed(0, 2);
        assert!(!b.ctl.running, "no re-run without Page only");
    }
}
