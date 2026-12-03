//! The page overview, PageOverview.qml inside the DocumentView (docs/app/main.md 11): a grid of
//! page cards with selection, keys, opening a page and exporting the selection or the whole
//! document. Built: 11.1 open/openPage/keys/Escape/export/select all/zoom, 11.3 header and
//! action bar, 11.4 context menu, 11.5 grid sizing and Ctrl+wheel, 11.6 cards. Not built: the
//! page edits (add, duplicate, cut, copy, paste, delete, drag and drop), tags and the tag
//! filter, and page conversion; their actions stay disabled (ISSUES.md, Page overview).

use super::covers::{self, Covers};
use super::{DARK, LIGHT};
use crate::library::Entry;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, Vec2};

const GRAY1: Color32 = Color32::from_rgb(0x37, 0x32, 0x2f);
const GRAY3: Color32 = Color32::from_rgb(0xe0, 0xda, 0xcc);
/// Values.navigatorContentGridItemWidth, as the library grid.
const GRID_ITEM: f32 = 180.0;
/// Values.navigatorGridBottomItemHeight: fontSizeLarge + fontSizeSmall + margin * 5 / 2.
const BOTTOM: f32 = 48.0;
const ASPECT: f32 = 1872.0 / 1404.0;
/// NavigationBar height, as the document header.
const BAR_H: f32 = 48.0;
/// PageOverviewHeader: 112 * Values.scale.
const TITLE_H: f32 = 56.0;
/// Values.baseMargin.
const MARGIN: f32 = 8.0;

pub enum Out {
    /// hide(): Back or Escape with nothing selected.
    Close,
    /// openPage(page): the DocumentView goes to it and the overview hides.
    Open(usize),
    /// exportDialog.open([document.id], pages); empty for the whole document.
    Export(Vec<usize>),
    /// Ctrl+wheel steps for window.gridZoomFactor.
    Zoom(f32),
    NotBuilt(&'static str),
}

pub struct PageOverview {
    /// currentPage: the page open() was given.
    pub current: usize,
    /// pageSelection, in the order pages were added.
    pub selection: Vec<usize>,
    /// PageGridItemBase's firstSelected, the Shift range anchor.
    first: Option<usize>,
    /// positionViewAtIndex pending (open() scrolls to the current page).
    scroll_to: Option<usize>,
    /// The grid width calculateGridItemSize got last frame, for the zoom limit.
    pub avail: f32,
    columns: usize,
}

/// calculateColumnCount then calculateGridItemSize (LibraryHelpers.qml:81-100).
pub fn cell(avail: f32, zoom: f32, portrait: bool) -> (usize, f32, f32) {
    let columns = ((avail / GRID_ITEM).round() - zoom).clamp(2.0, 16.0);
    let w = (avail / columns).floor();
    let h = if portrait { (w * ASPECT + BOTTOM).round() } else { (w / ASPECT + BOTTOM).round() };
    (columns as usize, w, h)
}

/// The page card's label (PageGridItem.qml pageNumber).
pub fn label(page: usize, current: bool) -> String {
    if current { format!("{} (Current)", page + 1) } else { format!("{}", page + 1) }
}

/// PageOverviewHeader's count line: `qsTr("%1 %2")` with the noun hardcoded in English.
pub fn count_line(n: usize) -> String {
    format!("{n} {}", if n > 1 { "pages" } else { "page" })
}

impl PageOverview {
    /// open(document, page): currentPage, then scroll to it.
    pub fn open(page: usize) -> PageOverview {
        PageOverview { current: page, selection: Vec::new(), first: None, scroll_to: Some(page), avail: 0.0, columns: 2 }
    }

    /// selectAllAction: pageSelection.setPageNumbers(gridView.model).
    pub fn select_all(&mut self, count: usize) {
        self.selection = (0..count).collect();
    }

    /// PageGridItemBase onClicked, left button.
    pub fn click(&mut self, page: usize, m: Modifiers) {
        if m.command {
            if let Some(i) = self.selection.iter().position(|&p| p == page) {
                self.selection.remove(i);
            } else {
                self.selection.push(page);
                self.first = Some(page);
            }
        } else if m.shift {
            let from = self.first.or_else(|| (self.selection.len() == 1).then(|| self.selection[0])).unwrap_or(page);
            self.selection = range(from, page);
            self.first = Some(from);
        } else if self.selection == [page] {
            self.selection.clear();
        } else {
            self.selection = vec![page];
            self.first = Some(page);
        }
    }

    /// Keys: Return/Enter, arrows (navigateTo), Escape. Returns what the overview does.
    pub fn key(&mut self, key: Key, shift: bool, count: usize) -> Option<Out> {
        match key {
            Key::Enter if self.selection.len() <= 1 => Some(Out::Open(self.selection.first().copied().unwrap_or(self.current))),
            Key::Escape if !self.selection.is_empty() => {
                self.selection.clear();
                None
            }
            Key::Escape => Some(Out::Close),
            Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown => {
                // navigateTo with no selection selects the current page.
                let Some(&last) = self.selection.last() else {
                    self.selection = vec![self.current.min(count.saturating_sub(1))];
                    self.first = self.selection.first().copied();
                    self.scroll_to = self.first;
                    return None;
                };
                let c = self.columns.max(1);
                // Left and right wrap across rows; up and down stay in range.
                let next = match key {
                    Key::ArrowLeft => last.checked_sub(1),
                    Key::ArrowRight => Some(last + 1).filter(|&n| n < count),
                    Key::ArrowUp => last.checked_sub(c),
                    _ => Some(last + c).filter(|&n| n < count),
                }?;
                if shift {
                    let from = self.first.unwrap_or(last);
                    self.selection = range(from, next);
                    // The moving end stays last, so the next arrow moves from it.
                    if next < from {
                        self.selection.reverse();
                    }
                } else {
                    self.selection = vec![next];
                    self.first = Some(next);
                }
                self.scroll_to = Some(next);
                None
            }
            _ => None,
        }
    }

    /// The overview, filling `ui`. `entry` gives the thumbnails; None (not in the library
    /// yet) draws white cards.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(&mut self, ui: &mut egui::Ui, name: &str, count: usize, portrait: bool, entry: Option<&Entry>, covers: &mut Covers, zoom: f32, can_edit: bool) -> Vec<Out> {
        let mut out = Vec::new();
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, LIGHT);
        let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), BAR_H));
        self.header(ui, bar, can_edit, &mut out);
        let title = Rect::from_min_size(Pos2::new(rect.min.x, bar.max.y), Vec2::new(rect.width(), TITLE_H));
        let p = ui.painter();
        let name_g = p.layout_no_wrap(name.to_string(), FontId::proportional(20.0), DARK);
        p.galley(Pos2::new(title.min.x + MARGIN, title.min.y), name_g, DARK);
        p.text(Pos2::new(title.min.x + MARGIN, title.min.y + 20.0 + MARGIN), Align2::LEFT_TOP, count_line(count), FontId::proportional(16.0), DARK);

        // PageGridView with 16 px margins.
        let grid = Rect::from_min_max(Pos2::new(rect.min.x + 2.0 * MARGIN, title.max.y), Pos2::new(rect.max.x - 2.0 * MARGIN, rect.max.y));
        let avail = grid.width() - 1.0;
        self.avail = avail;
        let (columns, cw, ch) = cell(avail, zoom, portrait);
        self.columns = columns;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(grid));
        if child.rect_contains_pointer(grid) {
            let steps: f32 = child.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::MouseWheel { unit, delta, modifiers, .. } if modifiers.command => {
                            Some(super::angle_delta_y(*unit, *delta) / super::ANGLE_PER_NOTCH)
                        }
                        _ => None,
                    })
                    .sum()
            });
            if steps != 0.0 {
                out.push(Out::Zoom(steps));
            }
        }
        let scroll_to = self.scroll_to.take();
        let mut clicked: Option<(usize, Modifiers)> = None;
        let mut context: Option<usize> = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let left = ui.cursor().left();
            let top0 = ui.cursor().top();
            let rows = count.div_ceil(columns);
            let (_, bg) = ui.allocate_exact_size(Vec2::new(ui.available_width(), rows as f32 * ch), Sense::click());
            for page in 0..count {
                let (r, c) = (page / columns, page % columns);
                let cellr = Rect::from_min_size(Pos2::new(left + c as f32 * cw, top0 + r as f32 * ch), Vec2::new(cw, ch));
                if scroll_to == Some(page) {
                    ui.scroll_to_rect(cellr, None);
                }
                if !ui.is_rect_visible(cellr) {
                    continue;
                }
                let resp = ui.interact(cellr, ui.scope_id().with(("page", page)), Sense::click());
                let selected = self.selection.contains(&page);
                let tex = entry.and_then(|e| covers.page(ui.ctx(), e, page));
                card(ui, cellr, page, page == self.current, selected, portrait, tex.as_ref());
                if resp.double_clicked() {
                    out.push(Out::Open(page));
                } else if resp.clicked() {
                    clicked = Some((page, ui.input(|i| i.modifiers)));
                } else if resp.secondary_clicked() {
                    context = Some(page);
                }
                resp.context_menu(|ui| menu(ui, &mut out, &self.selection));
            }
            bg.context_menu(|ui| menu(ui, &mut out, &self.selection));
        });
        if let Some((page, m)) = clicked {
            self.click(page, m);
        }
        // Right click on a card selects it first if it was not selected.
        if let Some(page) = context
            && !self.selection.contains(&page)
        {
            self.selection = vec![page];
            self.first = Some(page);
        }
        // Keys, while no text field has focus (pageActionsEnabled).
        if ui.ctx().memory(|m| m.focused().is_none()) {
            for k in [Key::Enter, Key::Escape, Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown] {
                for shift in [false, true] {
                    let m = if shift { Modifiers::SHIFT } else { Modifiers::NONE };
                    if ui.input_mut(|i| i.consume_key(m, k))
                        && let Some(o) = self.key(k, shift, count)
                    {
                        out.push(o);
                    }
                }
            }
        }
        out
    }

    /// PageActionHeader (11.3): Back, Export (whole document), Add page; the ActionBar over it
    /// while pages are selected: Cancel and the buttons whose action is enabled.
    fn header(&mut self, ui: &mut egui::Ui, r: Rect, can_edit: bool, out: &mut Vec<Out>) {
        let p = ui.painter().clone();
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, GRAY3));
        let button = |ui: &mut egui::Ui, b: Rect, id: &str, tip: &str, glyph: &str| {
            let resp = ui.interact(b, ui.scope_id().with(("ov-btn", id)), Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(b, 4.0, GRAY3);
            }
            ui.painter().text(b.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), Color32::BLACK);
            resp.clicked()
        };
        if !self.selection.is_empty() {
            p.rect_filled(r, 0.0, LIGHT);
            let cancel = Rect::from_min_size(r.min + Vec2::new(8.0, 4.0), Vec2::new(72.0, 40.0));
            let resp = ui.interact(cancel, ui.scope_id().with("ov-cancel"), Sense::click());
            if resp.hovered() {
                p.rect_filled(cancel, 4.0, GRAY3);
            }
            p.text(cancel.center(), Align2::CENTER_CENTER, "Cancel", FontId::proportional(15.0), DARK);
            if resp.clicked() {
                self.selection.clear();
            }
            // Tag, Convert, Add page, Duplicate and Delete show only while their actions are
            // enabled, and those actions are not built.
            let b = Rect::from_min_size(Pos2::new(r.max.x - 48.0, r.min.y + 4.0), Vec2::new(40.0, 40.0));
            if button(ui, b, "sel-export", "Export", "\u{21e5}") {
                out.push(Out::Export(self.selection.clone()));
            }
            return;
        }
        let back = Rect::from_min_size(r.min + Vec2::new(8.0, 4.0), Vec2::new(40.0, 40.0));
        if button(ui, back, "back", "Back", "\u{2039}") {
            out.push(Out::Close);
        }
        let mut x = r.max.x - 8.0;
        let b = Rect::from_min_size(Pos2::new(x - 40.0, r.min.y + 4.0), Vec2::new(40.0, 40.0));
        if can_edit {
            if button(ui, b, "add", "Add page", "+") {
                out.push(Out::NotBuilt("Add page"));
            }
            x -= 44.0;
        }
        let b = Rect::from_min_size(Pos2::new(x - 40.0, r.min.y + 4.0), Vec2::new(40.0, 40.0));
        if button(ui, b, "export", "Export", "\u{21e5}") {
            out.push(Out::Export(Vec::new()));
        }
    }
}

/// makeArray(a, b): the inclusive range, sorted.
fn range(a: usize, b: usize) -> Vec<usize> {
    (a.min(b)..=a.max(b)).collect()
}

/// PageContextMenu (11.4). Only Export is built; the edits stay disabled.
fn menu(ui: &mut egui::Ui, out: &mut Vec<Out>, selection: &[usize]) {
    if ui.button("Export...").clicked() {
        out.push(Out::Export(selection.to_vec()));
        ui.close();
    }
    ui.separator();
    for t in ["Copy", "Cut", "Paste"] {
        ui.add_enabled(false, egui::Button::new(t));
    }
    ui.separator();
    for t in ["Duplicate", "Tag", "Delete"] {
        ui.add_enabled(false, egui::Button::new(t));
    }
}

/// PageGridItem.qml visuals.
fn card(ui: &egui::Ui, cell: Rect, page: usize, current: bool, selected: bool, portrait: bool, tex: Option<&egui::TextureHandle>) {
    let p = ui.painter();
    if selected {
        p.rect_filled(cell, 0.0, DARK);
    }
    let top_h = if portrait { cell.width() * ASPECT } else { cell.width() / ASPECT };
    let thumb = Rect::from_min_size(cell.min + Vec2::splat(MARGIN), Vec2::new(cell.width() - 2.0 * MARGIN, top_h - 2.0 * MARGIN));
    p.rect_filled(thumb, 0.0, Color32::WHITE);
    if let Some(t) = tex {
        covers::paint(ui, thumb, t);
    }
    p.rect_stroke(thumb, 0.0, Stroke::new(1.0, GRAY3), egui::StrokeKind::Inside);
    if current && !selected {
        p.rect_filled(Rect::from_min_max(Pos2::new(thumb.min.x, thumb.max.y - 4.0), thumb.max), 0.0, DARK);
    }
    let colour = if selected { LIGHT } else { GRAY1 };
    let x = (cell.min.x + MARGIN + cell.max.x) / 2.0;
    p.text(Pos2::new(x, cell.min.y + top_h), Align2::CENTER_TOP, label(page, current), FontId::proportional(16.0), colour);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_cells_follow_library_helpers() {
        // 1000 px: round(1000 / 180) = 6, minus zoom 1 = 5 columns of 200.
        assert_eq!(cell(1000.0, 1.0, true), (5, 200.0, (200.0 * ASPECT + BOTTOM).round()));
        assert_eq!(cell(1000.0, 1.0, false).2, (200.0 / ASPECT + BOTTOM).round());
        assert_eq!(cell(300.0, 5.0, true).0, 2);
    }

    #[test]
    fn labels() {
        assert_eq!(label(0, true), "1 (Current)");
        assert_eq!(label(4, false), "5");
        assert_eq!(count_line(1), "1 page");
        assert_eq!(count_line(3), "3 pages");
    }

    #[test]
    fn clicks_and_keys() {
        let mut o = PageOverview::open(2);
        // Enter with nothing selected opens the current page.
        assert!(matches!(o.key(Key::Enter, false, 5), Some(Out::Open(2))));
        // The first arrow selects the current page, the next moves from it.
        o.key(Key::ArrowRight, false, 5);
        assert_eq!(o.selection, [2]);
        o.key(Key::ArrowRight, false, 5);
        assert_eq!(o.selection, [3]);
        o.key(Key::ArrowLeft, true, 5);
        o.key(Key::ArrowLeft, true, 5);
        assert_eq!(o.selection, [3, 2, 1]);
        // Several selected: Enter does nothing.
        assert!(o.key(Key::Enter, false, 5).is_none());
        o.click(0, Modifiers::NONE);
        assert_eq!(o.selection, [0]);
        o.click(0, Modifiers::NONE);
        assert!(o.selection.is_empty());
        o.click(1, Modifiers::NONE);
        o.click(3, Modifiers::SHIFT);
        assert_eq!(o.selection, [1, 2, 3]);
        o.click(2, Modifiers::COMMAND);
        assert_eq!(o.selection, [1, 3]);
        // Escape clears, then closes.
        assert!(o.key(Key::Escape, false, 5).is_none());
        assert!(o.selection.is_empty());
        assert!(matches!(o.key(Key::Escape, false, 5), Some(Out::Close)));
    }
}
