//! The page overview, PageOverview.qml inside the DocumentView (docs/app/main.md 11): a grid of
//! page cards with selection, keys, opening a page and exporting the selection or the whole
//! document. Built: 11.1 open/openPage/keys/Escape/export/select all/zoom and the delete
//! confirmation, 11.2's page edits (add, duplicate, cut, copy, paste, delete, drag and drop;
//! the shell runs them through crate::pageedit), 11.3 header and action bar, 11.4 context
//! menu, 11.5 grid sizing and Ctrl+wheel, 11.6 cards with their tag chips, Tag on the
//! selection and the TagFilter over the grid with its empty state, 11.7's drag image and
//! 11.8's auto-scroll strips.

use super::covers::Covers;
use super::pal;
use crate::library::Entry;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, Vec2};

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
/// Values.contentMargin: headerItems' spacing and side margins, the grid's top margin.
const CONTENT_MARGIN: f32 = 16.0;
/// Values.tagPillHeight.
const PILL_H: f32 = 27.0;

pub enum Out {
    /// hide(): Back or Escape with nothing selected.
    Close,
    /// openPage(page): the DocumentView goes to it and the overview hides.
    Open(usize),
    /// exportDialog.open([document.id], pages); empty for the whole document.
    Export(Vec<usize>),
    /// Ctrl+wheel steps for window.gridZoomFactor.
    Zoom(f32),
    /// createNewAction: addNoteAction.
    Add,
    /// duplicateAction, cutAction, copyAction, pasteAction.
    Duplicate,
    Cut,
    Copy,
    Paste,
    /// The delete confirmation's accept: deletePages(selection).
    Delete(Vec<usize>),
    /// deleteAction while nothing is selected or the document exports.
    DeleteAsked,
    /// PageDragItem.droppedAt(index): movePageAction, then moveTo(index, false).
    Drop(usize),
    /// convertPageToTextAction: startRecognitionJob(id, the selected pages, language).
    Convert(Vec<usize>),
    /// tagAction: tagAction() opens the TagSelectionPopup on the selected pages.
    Tag,
}

/// What the page edits may do now (PageOverview.handleAction's conditions, main.md 11.1).
#[derive(Debug, Clone, Copy, Default)]
pub struct Enabled {
    /// pageActionsEnabled without the Screen Share part: no delete confirmation up.
    pub on: bool,
    pub add: bool,
    /// Duplicate, Cut, Copy, Delete: canEditPageMap and a selection.
    pub edit: bool,
    pub paste: bool,
    /// PageGridItemBase drag and drop: not an EPUB, editing allowed.
    pub drag: bool,
    /// convertPageToTextAction: canEditDocuments and onlyNotePagesSelected.
    pub convert: bool,
    /// tagAction: canEditDocuments and a selection.
    pub tag: bool,
}

/// What the TagFilter and the cards read from the document (main.md 11.1, 11.6).
#[derive(Debug, Clone, Default)]
pub struct PageTags {
    /// document.tagLabels(false, []): the filter's pills (library.rs document_page_tag_labels).
    pub labels: Vec<String>,
    /// document.tagsForPage(i) for every page (library.rs tags_for_page); pageTagMap() holds
    /// the same names.
    pub per_page: Vec<Vec<String>>,
}

/// TagUtils.getPagesFromSelectedTags (TagUtils.qml:41-67), PageGridView's model: every page
/// with no tag selected, else the pages carrying every selected tag (AND).
pub fn pages_from_selected_tags(count: usize, selected: &[String], per_page: &[Vec<String>]) -> Vec<usize> {
    (0..count)
        .filter(|&i| selected.is_empty() || per_page.get(i).is_some_and(|t| !t.is_empty() && selected.iter().all(|s| t.contains(s))))
        .collect()
}

/// TagUtils.getNoTagsMessage: the IconMessage over an empty grid, shown only while tags are
/// selected (PageOverview.qml:346-353), so only the first branch shows here.
pub const NO_TAG_MATCH: &str = "You can sort your pages after combination of tags. \nSelect one that matches what you're looking for.";

/// movePageSelection's clipboard action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipAction {
    Cut,
    Copy,
    Move,
}

/// movePageSelection: the page clipboard, kept across documents.
#[derive(Debug, Clone)]
pub struct Clip {
    pub action: ClipAction,
    pub doc: String,
    pub pages: Vec<usize>,
    /// movingPDFPages, with the app's `for ... in` bug: some page among the source document's
    /// first n pages (n = the clipboard's count) is not a note page.
    pub moving_pdf: bool,
}

/// PageActions.moveTo's new selection (main.md 11.2): same document and not a copy, the moved
/// pages land at index minus the moved pages before it; otherwise index..index + count - 1.
pub fn moved_selection(clip: &Clip, here: &str, index: usize) -> Vec<usize> {
    let n = clip.pages.len();
    let start = if clip.doc == here && clip.action != ClipAction::Copy {
        index - clip.pages.iter().filter(|p| **p < index).count().min(index)
    } else {
        index
    };
    (start..start + n).collect()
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
    /// The delete ConfirmDialog is up (pageActionsEnabled is false meanwhile).
    pub confirm_delete: bool,
    /// The drop marker while a page drag hovers a card: the index droppedAt would get.
    drop_at: Option<usize>,
    /// Whether the grid can scroll up and down (the AutoScrollDropAreas' visibility), the
    /// scroll they ask for next frame, and when the last drag frame ran.
    room: (bool, bool),
    auto_scroll: f32,
    /// A page drag is in flight (PageDragItem dragNote > -1).
    dragging: bool,
    drag_frame_at: f64,
    /// TagFilter.selectedTags (its _tagMap's set names, in the order they were set). A fresh
    /// overview starts with none: TagFilter.onVisibleChanged resets it on every show and hide.
    pub tags_selected: Vec<String>,
    /// TagFilter.expanded ("View all" / "View less").
    tags_expanded: bool,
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
        PageOverview {
            current: page,
            selection: Vec::new(),
            first: None,
            scroll_to: Some(page),
            avail: 0.0,
            columns: 2,
            confirm_delete: false,
            drop_at: None,
            room: (false, false),
            auto_scroll: 0.0,
            dragging: false,
            drag_frame_at: 0.0,
            tags_selected: Vec::new(),
            tags_expanded: false,
        }
    }

    /// Select only these pages and scroll to the first (after an edit).
    pub fn select(&mut self, pages: Vec<usize>) {
        self.first = pages.first().copied();
        self.scroll_to = self.first;
        self.selection = pages;
    }

    /// selectAllAction: pageSelection.setPageNumbers(gridView.model), so only the pages the
    /// tag filter shows.
    pub fn select_all(&mut self, model: &[usize]) {
        self.selection = model.to_vec();
    }

    /// The grid's model for this document: `pages_from_selected_tags` with the filter's tags.
    pub fn model(&self, count: usize, tags: &PageTags) -> Vec<usize> {
        pages_from_selected_tags(count, &self.tags_selected, &tags.per_page)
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

    /// Keys: Return/Enter, arrows (navigateTo), Escape. Returns what the overview does. The
    /// arrows move to the neighbouring card of the grid's `model`, so a tag filter's hidden
    /// pages are skipped; Shift's range is by page number (addRange), hidden pages included.
    pub fn key(&mut self, key: Key, shift: bool, model: &[usize], count: usize) -> Option<Out> {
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
                // The last selected page's card; a page the filter hides has none, and the
                // app's navigateTo on a missing delegate does nothing (inferred).
                let at = model.iter().position(|&p| p == last)?;
                // Left and right wrap across rows; up and down stay in range.
                let next = match key {
                    Key::ArrowLeft => at.checked_sub(1),
                    Key::ArrowRight => Some(at + 1).filter(|&n| n < model.len()),
                    Key::ArrowUp => at.checked_sub(c),
                    _ => Some(at + c).filter(|&n| n < model.len()),
                }
                .map(|i| model[i])?;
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
    pub fn ui(&mut self, ui: &mut egui::Ui, name: &str, count: usize, portrait: bool, entry: Option<&Entry>, covers: &mut Covers, held: &crate::pageedit::Held, zoom: f32, can_edit: bool, en: Enabled, cut: &[usize], tags: &PageTags) -> Vec<Out> {
        let mut out = Vec::new();
        let rect = ui.max_rect();
        if self.confirm_delete {
            // ConfirmDialog (main.md 11.1): accept deletes, clears and hides.
            let one = self.selection.len() == 1;
            let title = if one { "Delete page permanently?" } else { "Delete pages permanently?" };
            let line = if one {
                "The page will be deleted permanently across all your synced devices."
            } else {
                "The pages will be deleted permanently across all your synced devices."
            };
            if let Some(yes) = super::sheets::confirm(ui, title, line, "Delete") {
                self.confirm_delete = false;
                if yes {
                    out.push(Out::Delete(std::mem::take(&mut self.selection)));
                }
            }
            return out;
        }
        ui.painter().rect_filled(rect, 0.0, pal().light);
        let bar = Rect::from_min_size(rect.min, Vec2::new(rect.width(), BAR_H));
        self.header(ui, bar, can_edit, en, &mut out);
        // headerItems, a Column with contentMargin spacing: the header, TagFilter (16 px side
        // margins), PageOverviewHeader (16 px side margins).
        let filter_top = Pos2::new(rect.min.x + CONTENT_MARGIN, bar.max.y + CONTENT_MARGIN);
        let filter_h = self.tag_filter(ui, filter_top, rect.width() - 2.0 * CONTENT_MARGIN, &tags.labels);
        let title = Rect::from_min_size(Pos2::new(rect.min.x + CONTENT_MARGIN, filter_top.y + filter_h + CONTENT_MARGIN), Vec2::new(rect.width() - 2.0 * CONTENT_MARGIN, TITLE_H));
        let p = ui.painter();
        let name_g = p.layout_no_wrap(name.to_string(), FontId::proportional(20.0), pal().dark);
        p.galley(Pos2::new(title.min.x + MARGIN, title.min.y), name_g, pal().dark);
        p.text(Pos2::new(title.min.x + MARGIN, title.min.y + 20.0 + MARGIN), Align2::LEFT_TOP, count_line(count), FontId::proportional(16.0), pal().dark);

        // PageGridView under the column (topMargin contentMargin) with 16 px side margins.
        let grid = Rect::from_min_max(Pos2::new(rect.min.x + CONTENT_MARGIN, title.max.y + CONTENT_MARGIN), Pos2::new(rect.max.x - CONTENT_MARGIN, rect.max.y));
        let avail = grid.width() - 1.0;
        self.avail = avail;
        let (columns, cw, ch) = cell(avail, zoom, portrait);
        self.columns = columns;
        let model = self.model(count, tags);
        // IconMessage over the grid while a tag filter leaves no page.
        if model.is_empty() && !self.tags_selected.is_empty() {
            no_match(ui, grid);
        }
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
        let mut drag_start: Option<usize> = None;
        let mut dragging = false;
        let mut released = false;
        let mut drop_at = None;
        let (pointer, now) = ui.input(|i| (i.pointer.latest_pos(), i.time));
        // AutoScrollDropArea (main.md 11.8): cellHeight / 4 strips, each only while the grid
        // can scroll that way, flick(0, +/-1250) every 25 ms (about 1250 px/s) while a page
        // drag is in one; a strip holds the drag instead of the card under it.
        // UX-FIX(client/desktop/document/PageGridView.qml:88-102): app declares the strips
        // inside the GridView, so they sit in its content item and scroll with the pages: the
        // top one only exists while the content's top is scrolled out of view, the bottom one
        // while its bottom is (inferred from Flickable reparenting, not run), so neither can
        // be reached; we put them at the grid's visible top and bottom edges because a drag
        // should scroll a long document.
        let strip = pointer.filter(|_| self.dragging).and_then(|p| strip_at(grid, p, ch, self.room));
        let dt = (now - self.drag_frame_at).clamp(0.0, 0.1) as f32;
        self.drag_frame_at = now;
        let auto_scroll = std::mem::take(&mut self.auto_scroll);
        let shown = egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            if auto_scroll != 0.0 {
                ui.scroll_with_delta(Vec2::new(0.0, auto_scroll));
            }
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let left = ui.cursor().left();
            let top0 = ui.cursor().top();
            let rows = model.len().div_ceil(columns);
            let (_, bg) = ui.allocate_exact_size(Vec2::new(ui.available_width(), rows as f32 * ch), Sense::click());
            // Cards are laid out by model position; everything else is the page number.
            for (at, &page) in model.iter().enumerate() {
                let (r, c) = (at / columns, at % columns);
                let cellr = Rect::from_min_size(Pos2::new(left + c as f32 * cw, top0 + r as f32 * ch), Vec2::new(cw, ch));
                if scroll_to == Some(page) {
                    ui.scroll_to_rect(cellr, None);
                }
                if !ui.is_rect_visible(cellr) {
                    continue;
                }
                let sense = if en.drag { Sense::click_and_drag() } else { Sense::click() };
                let resp = ui.interact(cellr, ui.scope_id().with(("page", page)), sense);
                if resp.drag_started() {
                    drag_start = Some(page);
                }
                dragging |= resp.dragged();
                released |= resp.drag_stopped();
                let selected = self.selection.contains(&page);
                // The drop target (PageGridItemBase.qml:16, 147-165): the whole card drops
                // before it (dropLeft, marked only on an unselected card); on the document's
                // last page the right half drops after it, also only when unselected.
                if let Some(pos) = pointer
                    && cellr.contains(pos)
                    && strip.is_none()
                {
                    drop_at = Some(drop_index(cellr, pos, page, count, selected));
                }
                let tex = entry.and_then(|e| covers.page_held(ui.ctx(), e, page, held));
                let faded = (self.drop_at.is_some() || dragging) && selected;
                let covered = self.selection.is_empty() && cut.contains(&page);
                let page_tags = tags.per_page.get(page).map_or(&[][..], Vec::as_slice);
                card(ui, cellr, page, page == self.current, selected, portrait, tex.as_ref(), faded, covered, page_tags);
                let marker = match self.drop_at {
                    Some(d) if d == page && !selected => Some(cellr.left()),
                    Some(d) if d == count && page + 1 == count => Some(cellr.right() - 3.0),
                    _ => None,
                };
                if let Some(x) = marker {
                    ui.painter().rect_filled(Rect::from_min_size(Pos2::new(x, cellr.top() + MARGIN), Vec2::new(3.0, cellr.height() - 2.0 * MARGIN)), 1.5, pal().dark);
                }
                if resp.double_clicked() {
                    out.push(Out::Open(page));
                } else if resp.clicked() {
                    clicked = Some((page, ui.input(|i| i.modifiers)));
                } else if resp.secondary_clicked() {
                    context = Some(page);
                }
                resp.context_menu(|ui| menu(ui, &mut out, &self.selection, en));
            }
            bg.context_menu(|ui| menu(ui, &mut out, &self.selection, en));
        });
        let max = (shown.content_size.y - shown.inner_rect.height()).max(0.0);
        self.room = (shown.state.clamped_offset().y > 0.5, shown.state.clamped_offset().y < max - 0.5);
        // The dragged card may have scrolled out of view (and out of the loop): the drag
        // follows the button.
        let down = ui.input(|i| i.pointer.primary_down());
        let dragging = dragging || (self.dragging && down);
        let released = released || (self.dragging && !down);
        // A drag starting on an unselected page selects it first.
        if let Some(page) = drag_start {
            self.dragging = true;
            if !self.selection.contains(&page) {
                self.selection = vec![page];
                self.first = Some(page);
            }
            self.drop_at = drop_at;
        } else if dragging {
            self.drop_at = drop_at;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(dir) = strip {
                self.auto_scroll = dir * 1250.0 * dt;
            }
            if let Some(p) = pointer {
                drag_image(ui, p, cw, ch, self.selection.len());
            }
            ui.ctx().request_repaint();
        }
        if released {
            // Released on a strip: no card holds the drag, so nothing happens.
            if let Some(i) = if strip.is_some() { None } else { self.drop_at.take().or(drop_at) } {
                out.push(Out::Drop(i));
            }
            self.drop_at = None;
            self.dragging = false;
        }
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
                        && let Some(o) = self.key(k, shift, &model, count)
                    {
                        out.push(o);
                    }
                }
            }
        }
        out
    }

    /// TagFilter (qml/client/elements/TagFilter.qml) at `top_left`, `width` wide: the
    /// document's tags as TagPills in a Flow (10 px spacing and padding 5), at most 50 and 3
    /// rows (maxTagRows) until "View all" expands it, a click toggling a tag in the filter
    /// (canLongpress is false in the overview). "View all" / "View less" shows when the rows
    /// overflow, when the last pill would sit under it, past 50 tags, or while expanded; a pill
    /// under the button is hidden (opacity 0). Returns the item's height, max(30, content).
    /// APPROX: the grid follows a click at once where the app waits 100 ms (updateDelay), and
    /// the height does not animate.
    fn tag_filter(&mut self, ui: &mut egui::Ui, top_left: Pos2, width: f32, labels: &[String]) -> f32 {
        const SPACING: f32 = 10.0;
        const PAD: f32 = 5.0;
        // tagsContent is 20 * scale narrower than the filter.
        let content_w = width - 10.0;
        let font = FontId::proportional(14.0);
        let shown = if self.tags_expanded { labels } else { &labels[..labels.len().min(50)] };
        let mut boxes = Vec::with_capacity(shown.len());
        let (mut x, mut y) = (PAD, PAD);
        for t in shown {
            let tw = ui.fonts_mut(|f| f.layout_no_wrap(t.clone(), font.clone(), pal().dark).size().x);
            // TagPill: the label at least 100 * scale wide, plus 50 * scale.
            let w = tw.max(50.0) + 25.0;
            if x > PAD && x + w > content_w - PAD {
                x = PAD;
                y += PILL_H + SPACING;
            }
            boxes.push(Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, PILL_H)));
            x += w + SPACING;
        }
        let implicit = if boxes.is_empty() { 2.0 * PAD } else { y + PILL_H + PAD };
        let max_rows = 3.0 * (PILL_H + SPACING);
        let flow_h = if self.tags_expanded { implicit } else { implicit.min(max_rows) };
        let content_h = flow_h + if self.tags_expanded { 30.0 } else { 0.0 };
        let height = content_h.max(30.0);
        // viewAll: anchored at tagsContent's bottom right, baseMargin in.
        let label = if self.tags_expanded { "View less" } else { "View all" };
        let lw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), FontId::proportional(16.0), pal().dark).size().x);
        let button = Rect::from_min_max(
            Pos2::new(top_left.x + content_w - MARGIN - lw - 20.0, top_left.y + content_h - MARGIN - 24.0),
            Pos2::new(top_left.x + content_w - MARGIN, top_left.y + content_h - MARGIN),
        );
        let overlaps = |b: &Rect| top_left.x + b.max.x > button.min.x && top_left.y + b.max.y > button.min.y;
        let last_overlaps = !self.tags_expanded && boxes.last().is_some_and(overlaps);
        let view_all = implicit > flow_h || last_overlaps || self.tags_expanded || labels.len() > 50;
        let mut toggled = None;
        for (t, b) in shown.iter().zip(&boxes) {
            let r = b.translate(top_left.to_vec2());
            // Clipped below the third row, or under the button.
            if b.max.y > flow_h || overlaps(b) {
                continue;
            }
            let resp = ui.interact(r.expand(10.0), ui.scope_id().with(("ov-tag", t)), Sense::click());
            let on = self.tags_selected.contains(t);
            let fill = if on || resp.is_pointer_button_down_on() { pal().dark } else if resp.hovered() { pal().gray3 } else { pal().gray4 };
            ui.painter().rect_filled(r, PILL_H / 2.0, fill);
            let text = if on { pal().light } else { pal().dark };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t, font.clone(), text);
            if resp.clicked() {
                toggled = Some(t.clone());
            }
        }
        if let Some(t) = toggled {
            if let Some(i) = self.tags_selected.iter().position(|x| *x == t) {
                self.tags_selected.remove(i);
            } else {
                self.tags_selected.push(t);
            }
        }
        if view_all {
            let resp = ui.interact(button, ui.scope_id().with("ov-view-all"), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(button, 4.0, pal().gray3);
            }
            let arrow = if self.tags_expanded { "\u{25b4}" } else { "\u{25be}" };
            ui.painter().text(Pos2::new(button.min.x, button.center().y), Align2::LEFT_CENTER, label, FontId::proportional(16.0), pal().dark);
            ui.painter().text(Pos2::new(button.max.x, button.center().y), Align2::RIGHT_CENTER, arrow, FontId::proportional(16.0), pal().dark);
            if resp.clicked() {
                self.tags_expanded = !self.tags_expanded;
            }
        }
        height
    }

    /// PageActionHeader (11.3): Back, Export (whole document), Add page; the ActionBar over it
    /// while pages are selected: Cancel and the buttons whose action is enabled.
    fn header(&mut self, ui: &mut egui::Ui, r: Rect, can_edit: bool, en: Enabled, out: &mut Vec<Out>) {
        let p = ui.painter().clone();
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal().gray3));
        let button = |ui: &mut egui::Ui, b: Rect, id: &str, tip: &str, glyph: &str| {
            let resp = ui.interact(b, ui.scope_id().with(("ov-btn", id)), Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(b, 4.0, pal().gray3);
            }
            ui.painter().text(b.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), pal().ink);
            resp.clicked()
        };
        if !self.selection.is_empty() {
            p.rect_filled(r, 0.0, pal().light);
            let cancel = Rect::from_min_size(r.min + Vec2::new(8.0, 4.0), Vec2::new(72.0, 40.0));
            let resp = ui.interact(cancel, ui.scope_id().with("ov-cancel"), Sense::click());
            if resp.hovered() {
                p.rect_filled(cancel, 4.0, pal().gray3);
            }
            p.text(cancel.center(), Align2::CENTER_CENTER, "Cancel", FontId::proportional(15.0), pal().dark);
            if resp.clicked() {
                self.selection.clear();
            }
            // Buttons in their order, each only while its action is enabled: Tag, Convert,
            // Add page, Duplicate, Export, Delete.
            let mut x = r.max.x - 8.0;
            let mut slot = |ui: &mut egui::Ui, id: &str, tip: &str, glyph: &str| {
                let b = Rect::from_min_size(Pos2::new(x - 40.0, r.min.y + 4.0), Vec2::new(40.0, 40.0));
                x -= 44.0;
                button(ui, b, id, tip, glyph)
            };
            if en.edit && slot(ui, "sel-delete", "Delete", "\u{1f5d1}") {
                out.push(Out::DeleteAsked);
            }
            if slot(ui, "sel-export", "Export", "\u{21e5}") {
                out.push(Out::Export(self.selection.clone()));
            }
            if en.edit && slot(ui, "sel-dup", "Duplicate", "\u{29c9}") {
                out.push(Out::Duplicate);
            }
            if en.add && slot(ui, "sel-add", "Add page", "+") {
                out.push(Out::Add);
            }
            if en.convert && slot(ui, "sel-convert", "Convert", "A") {
                out.push(Out::Convert(self.selection.clone()));
            }
            if en.tag && slot(ui, "sel-tag", "Tag", "\u{1f3f7}") {
                out.push(Out::Tag);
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
                out.push(Out::Add);
            }
            x -= 44.0;
        }
        let b = Rect::from_min_size(Pos2::new(x - 40.0, r.min.y + 4.0), Vec2::new(40.0, 40.0));
        if button(ui, b, "export", "Export", "\u{21e5}") {
            out.push(Out::Export(Vec::new()));
        }
    }
}

/// IconMessage (qml/common/IconMessage.qml) filling the grid: the text 0.75 of the width,
/// centred, wrapped, 16 px in gray1, and the tag icon (iconSizeExtraLarge, 48 px) above it
/// with navigatorMargin (21 px) between. The icon is drawn as a shape (looks only).
fn no_match(ui: &egui::Ui, grid: Rect) {
    let p = ui.painter();
    let mut job = egui::text::LayoutJob::simple(NO_TAG_MATCH.to_string(), FontId::proportional(16.0), pal().dark, grid.width() * 0.75);
    job.halign = egui::Align::Center;
    let g = p.layout_job(job);
    let top = grid.center().y - g.size().y / 2.0;
    p.galley(Pos2::new(grid.center().x, top), g, pal().dark);
    let c = Pos2::new(grid.center().x, top - 21.0 - 24.0);
    let s = 48.0 / 14.0;
    let pts = vec![c + Vec2::new(-7.0, -5.0) * s, c + Vec2::new(3.0, -5.0) * s, c + Vec2::new(7.0, 0.0) * s, c + Vec2::new(3.0, 5.0) * s, c + Vec2::new(-7.0, 5.0) * s];
    p.add(egui::Shape::convex_polygon(pts, pal().dark, Stroke::NONE));
    p.circle_filled(c + Vec2::new(-3.5, 0.0) * s, 1.2 * s, pal().light);
}

/// makeArray(a, b): the inclusive range, sorted.
fn range(a: usize, b: usize) -> Vec<usize> {
    (a.min(b)..=a.max(b)).collect()
}

/// PageContextMenu (11.4).
fn menu(ui: &mut egui::Ui, out: &mut Vec<Out>, selection: &[usize], en: Enabled) {
    if ui.button("Export...").clicked() {
        out.push(Out::Export(selection.to_vec()));
        ui.close();
    }
    ui.separator();
    for (t, on, o) in [("Copy", en.edit, Out::Copy), ("Cut", en.edit, Out::Cut), ("Paste", en.paste, Out::Paste)] {
        if ui.add_enabled(on, egui::Button::new(t)).clicked() {
            out.push(o);
            ui.close();
        }
    }
    ui.separator();
    if ui.add_enabled(en.edit, egui::Button::new("Duplicate")).clicked() {
        out.push(Out::Duplicate);
        ui.close();
    }
    if ui.add_enabled(en.tag, egui::Button::new("Tag")).clicked() {
        out.push(Out::Tag);
        ui.close();
    }
    if ui.add_enabled(en.edit, egui::Button::new("Delete")).clicked() {
        out.push(Out::DeleteAsked);
        ui.close();
    }
}

/// PageGridItem.qml visuals.
#[allow(clippy::too_many_arguments)]
/// The AutoScrollDropArea under `p`: +1 (scroll up) in the top cellHeight / 4 of the grid
/// while it can scroll up, -1 in the bottom one while it can scroll down.
fn strip_at(grid: Rect, p: Pos2, ch: f32, room: (bool, bool)) -> Option<f32> {
    if !grid.contains(p) {
        None
    } else if p.y < grid.top() + ch / 4.0 && room.0 {
        Some(1.0)
    } else if p.y > grid.bottom() - ch / 4.0 && room.1 {
        Some(-1.0)
    } else {
        None
    }
}

/// droppedAt's index for a drop at `pos` on the card of `page` (PageGridItemBase.qml:16,
/// 147-165): the card's index (dropLeft over the whole card), or after it (dropRight) on the
/// right half of the document's last page while that card is not selected.
fn drop_index(cell: Rect, pos: Pos2, page: usize, count: usize, selected: bool) -> usize {
    if !selected && page + 1 == count && pos.x > cell.center().x { count } else { page }
}

/// PageDragItem's image (main.md 11.7; DragIconImageProvider FUN_1405fa6f0,
/// docs/traces/library.md 13): `w` = cellWidth + baseMargin, `h` = round(w x 1872/1404), the
/// hot spot at the PageDragItem's centre (cellWidth / 2, cellHeight / 2). A sheet at (1, 15),
/// (w - 30) x (h - 30), pen rgbF(.13, .13, .13, .8) and brush white 0.8; for more than one
/// page a second sheet at (5, 20) on top and a 30 px dark circle at (w - 40, 5) with the
/// count in white. `n` is max(1, pageSelection.count).
fn drag_image(ui: &egui::Ui, pointer: Pos2, cw: f32, ch: f32, n: usize) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("page-drag")));
    let w = cw + MARGIN;
    let h = (w * ASPECT).round();
    let o = pointer - Vec2::new(cw / 2.0, ch / 2.0);
    let dark = Color32::from_rgba_unmultiplied(33, 33, 33, 204);
    let white = Color32::from_rgba_unmultiplied(255, 255, 255, 204);
    let sheet = |x: f32, y: f32| {
        let r = Rect::from_min_size(o + Vec2::new(x, y), Vec2::new(w - 30.0, h - 30.0));
        painter.rect(r, 0.0, white, Stroke::new(1.0, dark), egui::StrokeKind::Middle);
    };
    sheet(1.0, 15.0);
    let n = n.max(1);
    if n > 1 {
        sheet(5.0, 20.0);
        let c = o + Vec2::new(w - 40.0 + 15.0, 5.0 + 15.0);
        painter.circle_filled(c, 15.0, dark);
        painter.text(c, Align2::CENTER_CENTER, n.to_string(), FontId::proportional(13.0), Color32::WHITE);
    }
}

fn card(ui: &egui::Ui, cell: Rect, page: usize, current: bool, selected: bool, portrait: bool, tex: Option<&egui::TextureHandle>, faded: bool, covered: bool, tags: &[String]) {
    // While dragged and selected the card is at 30% opacity.
    let mut p = ui.painter().clone();
    if faded {
        p.multiply_opacity(0.3);
    }
    if selected {
        p.rect_filled(cell, 0.0, pal().dark);
    }
    let top_h = if portrait { cell.width() * ASPECT } else { cell.width() / ASPECT };
    let thumb = Rect::from_min_size(cell.min + Vec2::splat(MARGIN), Vec2::new(cell.width() - 2.0 * MARGIN, top_h - 2.0 * MARGIN));
    p.rect_filled(thumb, 0.0, Color32::WHITE);
    if let Some(t) = tex {
        let [w, h] = t.resolution();
        let k = (thumb.width() / w as f32).min(thumb.height() / h as f32);
        let r = Rect::from_center_size(thumb.center(), Vec2::new(w as f32 * k, h as f32 * k));
        p.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }
    // ThumbnailTags at the thumbnail's bottom, up to 3 and a "+N" (document.tagsForPage);
    // not faded with the card while dragged (looks only).
    if !tags.is_empty() {
        let names: Vec<&str> = tags.iter().map(String::as_str).collect();
        super::library::thumbnail_tag_pills(ui, thumb, &names, 3);
    }
    p.rect_stroke(thumb, 0.0, Stroke::new(1.0, pal().gray3), egui::StrokeKind::Inside);
    // A page in a Cut clipboard of this document, nothing selected: a light 50% cover.
    if covered {
        p.rect_filled(thumb, 0.0, pal().light.gamma_multiply(0.5));
    }
    if current && !selected {
        p.rect_filled(Rect::from_min_max(Pos2::new(thumb.min.x, thumb.max.y - 4.0), thumb.max), 0.0, pal().dark);
    }
    let colour = if selected { pal().light } else { pal().dark };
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
        let all: Vec<usize> = (0..5).collect();
        // Enter with nothing selected opens the current page.
        assert!(matches!(o.key(Key::Enter, false, &all, 5), Some(Out::Open(2))));
        // The first arrow selects the current page, the next moves from it.
        o.key(Key::ArrowRight, false, &all, 5);
        assert_eq!(o.selection, [2]);
        o.key(Key::ArrowRight, false, &all, 5);
        assert_eq!(o.selection, [3]);
        o.key(Key::ArrowLeft, true, &all, 5);
        o.key(Key::ArrowLeft, true, &all, 5);
        assert_eq!(o.selection, [3, 2, 1]);
        // Several selected: Enter does nothing.
        assert!(o.key(Key::Enter, false, &all, 5).is_none());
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
        assert!(o.key(Key::Escape, false, &all, 5).is_none());
        assert!(o.selection.is_empty());
        assert!(matches!(o.key(Key::Escape, false, &all, 5), Some(Out::Close)));
    }

    #[test]
    fn the_tag_filter_narrows_the_grid() {
        let tags = PageTags {
            labels: vec!["b".into(), "a".into()],
            per_page: vec![vec!["a".into()], vec![], vec!["a".into(), "b".into()], vec!["b".into()]],
        };
        let mut o = PageOverview::open(0);
        // No tag selected: every page, a page past per_page included.
        assert_eq!(o.model(5, &tags), [0, 1, 2, 3, 4]);
        o.tags_selected = vec!["a".into()];
        assert_eq!(o.model(5, &tags), [0, 2]);
        // AND across the selected tags.
        o.tags_selected.push("b".into());
        assert_eq!(o.model(5, &tags), [2]);
        o.tags_selected = vec!["z".into()];
        assert!(o.model(5, &tags).is_empty());
        // getPagesFromSelectedTags gives nothing for a document with no pages.
        assert!(pages_from_selected_tags(0, &[], &[]).is_empty());
        // Select all takes the filtered model; arrows step through it, skipping hidden pages.
        o.tags_selected = vec!["a".into()];
        let model = o.model(5, &tags);
        o.select_all(&model);
        assert_eq!(o.selection, [0, 2]);
        o.selection = vec![0];
        o.key(Key::ArrowRight, false, &model, 5);
        assert_eq!(o.selection, [2]);
        assert!(o.key(Key::ArrowRight, false, &model, 5).is_none());
        assert_eq!(o.selection, [2], "no card past the last one");
        // Shift's range is by page number, hidden pages included (addRange).
        o.key(Key::ArrowLeft, true, &model, 5);
        assert_eq!(o.selection, [2, 1, 0]);
        // A reopened overview starts with no filter (TagFilter.onVisibleChanged: reset()).
        assert!(PageOverview::open(0).tags_selected.is_empty());
    }

    #[test]
    fn page_drops_and_strips_follow_page_grid_item_base() {
        let cell = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(200.0, 300.0));
        let (left, right) = (Pos2::new(50.0, 100.0), Pos2::new(150.0, 100.0));
        assert_eq!(drop_index(cell, left, 2, 5, false), 2);
        assert_eq!(drop_index(cell, right, 2, 5, false), 2, "the whole card drops before it");
        assert_eq!(drop_index(cell, right, 4, 5, false), 5, "the last page's right half: after it");
        assert_eq!(drop_index(cell, right, 4, 5, true), 4, "not while it is selected (dropLeft is false)");
        assert_eq!(drop_index(cell, left, 4, 5, false), 4);
        let grid = Rect::from_min_max(Pos2::new(0.0, 100.0), Pos2::new(1000.0, 900.0));
        // cellHeight 320: 80 px strips.
        assert_eq!(strip_at(grid, Pos2::new(500.0, 170.0), 320.0, (true, true)), Some(1.0));
        assert_eq!(strip_at(grid, Pos2::new(500.0, 190.0), 320.0, (true, true)), None);
        assert_eq!(strip_at(grid, Pos2::new(500.0, 830.0), 320.0, (true, true)), Some(-1.0));
        assert_eq!(strip_at(grid, Pos2::new(500.0, 170.0), 320.0, (false, true)), None, "at the beginning: no top strip");
        assert_eq!(strip_at(grid, Pos2::new(500.0, 830.0), 320.0, (true, false)), None, "at the end: no bottom strip");
        assert_eq!(strip_at(grid, Pos2::new(500.0, 50.0), 320.0, (true, true)), None, "above the grid");
    }

    #[test]
    fn paste_selection_follows_move_to() {
        let clip = |action, doc: &str, pages: Vec<usize>| Clip { action, doc: doc.into(), pages, moving_pdf: false };
        // Pages 0 and 1 cut and pasted at 4 in the same document land at 2..3.
        assert_eq!(moved_selection(&clip(ClipAction::Cut, "d", vec![0, 1]), "d", 4), [2, 3]);
        // A copy, or another document, lands at the index itself.
        assert_eq!(moved_selection(&clip(ClipAction::Copy, "d", vec![0, 1]), "d", 4), [4, 5]);
        assert_eq!(moved_selection(&clip(ClipAction::Move, "e", vec![0]), "d", 1), [1]);
    }
}
