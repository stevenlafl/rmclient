//! The library screen (desktop Navigator: qml/client/Sidebar.qml, desktop/navigator/*.qml;
//! docs/app/main.md section 9, library.md): sidebar, navigation bar, breadcrumbs, the folder
//! rows and document grid of the synced library, and the empty view. Thumbnails come with the
//! document viewer (stage 3); tiles show a blank cover until then.

use eframe::egui::{self, Color32, FontId, RichText, Sense, Vec2};

use super::actions::{self, A, Ctx, Filter};
use crate::library::{self as lib, Entry, filter as fb};
use super::pal;

/// Library.trashId (library.md: the literal "trash").
pub const TRASH_ID: &str = "trash";

/// SidebarItem: 24 padding + (24 icon or 16 px label over an empty 18 px description) + 24
/// (ark.md 4.13). An empty FixedHeight Text is one 18 px line (qquicktext.cpp:456-478).
const ITEM_HEIGHT: f32 = 90.0;
/// navigationHeaderBarHeight 128 x 0.5.
const HEADER_HEIGHT: f32 = 64.0;

/// Navigator state: entryModel's filter and folder, the selection, search.
pub struct Library {
    /// Entries with status ExcludedFromSync (crate::inactive), set by the app each frame.
    pub excluded: std::collections::HashSet<String>,
    /// The sidebar's width this frame (sheets anchored to sidebar.right use it).
    pub sidebar_width: f32,
    pub filter: Filter,
    /// entryModel.currentDirectoryId; rootDirectoryId is the same except inside folders.
    pub dir: String,
    /// pathIds and pathNames below the root crumb, rebuilt from the entries every frame
    /// (updatePath FUN_140bbec20).
    pub path: Vec<(String, String)>,
    /// The walk up from `dir` ended at the trash collection.
    under_trash: bool,
    pub selection: Vec<String>,
    /// selection.firstSelected (Navigator.qml:109): the Shift range anchor. Set on a Ctrl
    /// select and when a range starts from a single selection; never cleared.
    first_selected: String,
    /// The tile with active focus (ContentEntriesBase forceActiveFocus); None while the grid
    /// itself has it.
    pub(crate) focus: Option<String>,
    /// The ids being dragged (DropManager.startDrag), and the drop targets drawn this frame:
    /// folder tiles and breadcrumbs, with their rects.
    drag: Option<Vec<String>>,
    drop_targets: Vec<(String, egui::Rect)>,
    /// The folder under the drag and when it was entered (dragOpenTimer).
    drag_hover: Option<(String, f64)>,
    /// The grid's area this frame, which DocumentDropOverlay fills (ContentEntries.qml:77-83),
    /// and whether the grid can scroll up and down (the auto-scroll strips' visibility).
    grid_rect: Option<egui::Rect>,
    grid_room: (bool, bool),
    /// The scroll the auto-scroll strips ask the grid for next frame, in points.
    auto_scroll: f32,
    /// When the last drag frame ran, for the strips' speed.
    drag_frame_at: f64,
    /// BlinkAnimation on a folder tile: the folder and when its blink ends.
    blink: Option<(String, f64)>,
    /// dragOpenTimer fired: the target opens when the blink [1] ends (250 ms).
    open_after_blink: Option<(String, f64)>,
    /// Scroll the focused tile into view next frame.
    scroll_focus: bool,
    pub search_visible: bool,
    /// SyncNotification: syncing now, when syncMessageDelayTimer (20000 ms) ends, when
    /// syncCompleteMessageTimer (3000 ms) ends, and whether the last run moved anything.
    syncing: bool,
    sync_delay_until: f64,
    sync_complete_until: f64,
    /// DocumentSync.progressCounts as last sent; its state is "" outside a run's phases.
    sync_counts: crate::sync::Counts,
    sync_state_set: bool,
    /// DocumentSync.hasFailure after the last run.
    sync_failed: bool,
    /// TagsView: the tab (0 All, 1 Pages, 2 Documents), TagFilter's selected tags and whether
    /// it shows every tag.
    tags_tab: usize,
    /// TagsView's TagFilter.
    tag_filter: super::tagfilter::TagFilter,
    /// pageTagSelection: the selected tagged pages (document id, page).
    pub page_selection: Vec<(String, usize)>,
    /// ContentSearch's field (displayText) and whether it takes focus next frame.
    search_text: String,
    search_focus: bool,
    pub grid_zoom: f32,
    /// The grid's last available width, for the zoom rule (library.md 3.2).
    grid_avail: f32,
    /// positionViewAtBeginning after a zoom change.
    scroll_top: bool,
    /// entryModel.sortOrder, copied from Settings HomeSortOrder (ContentEntries.qml:47).
    pub sort_order: lib::SortOrder,
    /// selection.renameId and the tile's text field (library.md 4.1, Rename).
    pub rename_id: Option<String>,
    rename_text: String,
    rename_focus: bool,
    /// Tile thumbnails (PageThumbnail); a RefCell so the tile loops, which borrow the rest of
    /// the navigator, can load and queue them.
    pub covers: std::cell::RefCell<super::covers::Covers>,
    /// exportProgress of each exporting document, set by the shell every frame.
    pub exports: std::collections::HashMap<String, f64>,
    /// Documents whose export finished, with the time their checkmark goes.
    pub export_checks: std::collections::HashMap<String, f64>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            excluded: Default::default(),
            sidebar_width: 0.0,
            filter: Filter::Documents,
            dir: String::new(),
            path: Vec::new(),
            under_trash: false,
            selection: Vec::new(),
            first_selected: String::new(),
            focus: None,
            drag: None,
            drop_targets: Vec::new(),
            drag_hover: None,
            grid_rect: None,
            grid_room: (false, false),
            auto_scroll: 0.0,
            drag_frame_at: 0.0,
            blink: None,
            open_after_blink: None,
            scroll_focus: false,
            search_visible: false,
            syncing: false,
            sync_delay_until: 0.0,
            sync_complete_until: 0.0,
            sync_counts: Default::default(),
            sync_state_set: false,
            sync_failed: false,
            tags_tab: 0,
            tag_filter: Default::default(),
            page_selection: Vec::new(),
            search_text: String::new(),
            search_focus: false,
            grid_zoom: 1.0,
            grid_avail: 0.0,
            scroll_top: false,
            sort_order: lib::SortOrder::default(),
            rename_id: None,
            rename_text: String::new(),
            rename_focus: false,
            covers: Default::default(),
            exports: Default::default(),
            export_checks: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    MyFiles,
    Notebooks,
    Pdfs,
    Ebooks,
    Favorites,
    Tags,
    Trash,
    Settings,
}

impl Slot {
    /// The model's icon (Sidebar.qml filters_header, filters, filters_footer, settings).
    fn icon(self) -> &'static str {
        match self {
            Slot::MyFiles => "my_files",
            Slot::Notebooks => "notebook",
            Slot::Pdfs => "document",
            Slot::Ebooks => "ebook",
            Slot::Favorites => "star",
            Slot::Tags => "tag",
            Slot::Trash => "trashcan",
            Slot::Settings => "cog",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Slot::MyFiles => "My files",
            Slot::Notebooks => "Notebooks",
            Slot::Pdfs => "PDFs",
            Slot::Ebooks => "Ebooks",
            Slot::Favorites => "Favorites",
            Slot::Tags => "Tags",
            Slot::Trash => "Trash",
            Slot::Settings => "Settings",
        }
    }
    /// The filter and root a click sets (setTopLevel).
    fn target(self) -> Option<(Filter, &'static str)> {
        Some(match self {
            Slot::MyFiles => (Filter::Documents, ""),
            Slot::Notebooks => (Filter::NativeDocuments, ""),
            Slot::Pdfs => (Filter::Pdfs, ""),
            Slot::Ebooks => (Filter::Ebooks, ""),
            Slot::Favorites => (Filter::Favorites, ""),
            Slot::Tags => (Filter::Tags, ""),
            Slot::Trash => (Filter::Documents, TRASH_ID),
            Slot::Settings => return None,
        })
    }
}

/// What the library asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    Action(A),
    OpenSettings,
    /// setTopLevel: hide the settings panel and the document.
    TopLevel,
    /// Open the one selected document (Enter, the tags view's double click).
    Open,
    /// A document tile double-clicked: openEntry(entry), that tile whatever is selected.
    OpenEntry(String),
    /// updateVisibleName: LibraryController.setVisibleName(id, text).
    Rename(String, String),
    /// A dropdown row: Settings HomeSortOrder and entryModel.sortOrder.
    SortOrder(lib::SortOrder),
    /// A drop (DropManager): moveEntries(ids, target), or moveEntriesToTrash for "trash".
    Move(Vec<String>, String),
    /// A tagged page double-clicked: setLastOpenedPage(doc, page), then open the document.
    OpenPage(String, usize),
    /// The status icon of an exporting tile clicked: entry.abortExport().
    AbortExport(String),
    /// A tile's star clicked: togglePinned on that entry alone (tile_star).
    TogglePinned(String),
}

/// EntryStatusItem's export states on a document tile (EntryStatusIcon.qml, export.md 5).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TileStatus {
    None,
    /// Entry.Exporting: x_small (click aborts) and the progress bar at exportProgress.
    Exporting(f64),
    /// statusTimeout running after an export that was not cancelled: the checkmark for 1 s.
    Done,
}

/// The zoom rule of library.md 3.2: no change once the columns sit at 2 (zooming in) or 16
/// (zooming out).
fn zoom_allowed(avail: f32, old: f32, new: f32) -> bool {
    let columns = ((avail / GRID_ITEM).round() - old).clamp(2.0, 16.0);
    new != old && !(columns <= 2.0 && new > old) && !(columns >= 16.0 && new < old)
}

/// Where an arrow key leads from a tile.
#[derive(Debug, PartialEq)]
enum Nav {
    To(usize),
    /// Up past the top row (the breadcrumb header) or Left past the first column (the sidebar).
    Out,
    Stay,
}

/// The grid as drawn: folder rows of `fcols` tiles `fw` wide over file rows of `cols` tiles
/// `tw` wide, indexed folders first.
struct GridLayout {
    folders: usize,
    files: usize,
    fcols: usize,
    fw: f32,
    cols: usize,
    tw: f32,
}

impl GridLayout {
    /// navigateTo's 25 px probe past the tile edge, worked out on the layout: horizontal moves
    /// wrap to the neighbouring row; vertical ones keep the tile's centre x and cross between
    /// the folder rows and the file rows (skipping the gap between them). No tile under the
    /// probe means no move.
    fn step(&self, idx: usize, dx: i32, dy: i32, shift: bool) -> Nav {
        let total = self.folders + self.files;
        let (sec, i, cols, w) =
            if idx < self.folders { (0, idx, self.fcols, self.fw) } else { (1, idx - self.folders, self.cols, self.tw) };
        let (row, col) = (i / cols.max(1), i % cols.max(1));
        if dx < 0 {
            if col == 0 && !shift {
                return Nav::Out;
            }
            return if idx == 0 { Nav::Stay } else { Nav::To(idx - 1) };
        }
        if dx > 0 {
            return if idx + 1 < total { Nav::To(idx + 1) } else { Nav::Stay };
        }
        let cx = (col as f32 + 0.5) * w;
        let pick = |base: usize, count: usize, cols: usize, w: f32, row: usize| -> Nav {
            let c = (cx / w).floor() as usize;
            let k = row * cols + c;
            if c < cols && k < count { Nav::To(base + k) } else { Nav::Stay }
        };
        if dy < 0 {
            if row > 0 {
                return if sec == 0 { pick(0, self.folders, self.fcols, self.fw, row - 1) } else { pick(self.folders, self.files, self.cols, self.tw, row - 1) };
            }
            if sec == 1 && self.folders > 0 {
                let last = (self.folders - 1) / self.fcols.max(1);
                return pick(0, self.folders, self.fcols, self.fw, last);
            }
            return Nav::Out;
        }
        let rows = |n: usize, c: usize| n.div_ceil(c.max(1));
        if sec == 0 {
            if row + 1 < rows(self.folders, self.fcols) {
                return pick(0, self.folders, self.fcols, self.fw, row + 1);
            }
            return if self.files > 0 { pick(self.folders, self.files, self.cols, self.tw, 0) } else { Nav::Stay };
        }
        if row + 1 < rows(self.files, self.cols) {
            return pick(self.folders, self.files, self.cols, self.tw, row + 1);
        }
        Nav::Stay
    }
}

/// Tile sizes (library.md 3.2).
const GRID_ITEM: f32 = 180.0;
const BOTTOM: f32 = 48.0;
const FOLDER_H: f32 = 56.0;
const FOLDER_W: f32 = 163.0;

impl Library {
    /// A fresh library view with the saved HomeSortOrder.
    pub fn with_settings() -> Self {
        let s = crate::store::load_settings();
        Self { sort_order: lib::SortOrder::from_i64(s.home_sort_order), grid_zoom: s.grid_zoom, ..Self::default() }
    }

    /// onGridZoomFactorChanged (EntryGridView.qml:42-62): a change that would push the columns
    /// past 2 or 16 is put back; otherwise it is kept, the view scrolls to the top and the
    /// value is saved as GridViewZoomFactor. Returns whether it was kept.
    /// The grid width the zoom limit checks, for a grid the library does not draw (the page
    /// overview shares gridZoomFactor).
    pub fn set_grid_avail(&mut self, avail: f32) {
        self.grid_avail = avail;
    }

    pub fn set_zoom(&mut self, z: f32) -> bool {
        if !zoom_allowed(self.grid_avail, self.grid_zoom, z) {
            return false;
        }
        self.grid_zoom = z;
        self.scroll_top = true;
        let mut s = crate::store::load_settings();
        s.grid_zoom = z;
        if let Err(e) = crate::store::save_settings(&s) {
            log::warn!("saving settings: {e:#}");
        }
        true
    }

    pub fn in_trash(&self) -> bool {
        self.dir == TRASH_ID || self.under_trash
    }

    /// Sidebar.qml:119-215 highlighted: Settings alone while the settings panel shows;
    /// My files only at the root; Trash by directory; others by filter.
    fn highlighted(&self, s: Slot, settings_open: bool) -> bool {
        if settings_open {
            return s == Slot::Settings;
        }
        match s {
            Slot::MyFiles => self.dir.is_empty() && self.filter == Filter::Documents,
            Slot::Trash => self.dir == TRASH_ID,
            Slot::Settings => false,
            other => other.target().map(|t| t.0) == Some(self.filter) && self.filter != Filter::Documents,
        }
    }

    /// Navigator.setTopLevel(filter, dirId).
    fn set_top_level(&mut self, filter: Filter, dir: &str) {
        if self.filter == filter && self.dir == dir {
            return;
        }
        self.selection.clear();
        self.filter = filter;
        self.dir = dir.into();
        self.path.clear();
        if filter == Filter::Tags {
            // TagsView.onVisibleChanged: tab All; TagFilter.onVisibleChanged: reset().
            self.tags_tab = 0;
            self.tag_filter.reset();
        }
        self.page_selection.clear();
    }

    /// Values.getLocationName: crumb 0's text.
    fn location_name(&self) -> &'static str {
        if self.in_trash() {
            return "Trash";
        }
        match self.filter {
            Filter::Documents => "My files",
            Filter::NativeDocuments => "Notebooks",
            Filter::Pdfs => "PDFs",
            Filter::Ebooks => "Ebooks",
            Filter::Favorites => "Favorites",
            Filter::Tags => "Tags",
        }
    }

    /// _entryModel's filter bits and ignoreParent (main.md 2.5; Sidebar.qml:128-129).
    fn entry_filter(&self) -> (u32, bool) {
        let f = match self.filter {
            Filter::Documents => fb::DOCUMENTS,
            Filter::NativeDocuments => fb::NATIVE,
            Filter::Pdfs => fb::PDFS,
            Filter::Ebooks => fb::EBOOKS,
            Filter::Favorites => fb::PINNED | fb::DOCUMENTS,
            Filter::Tags => fb::TAGS | fb::DOCUMENTS,
        };
        (f, self.filter != Filter::Documents)
    }

    /// _collectionModel: Collections (plus Pinned) for Documents and Pinned filters, else none.
    fn collection_filter(&self) -> u32 {
        let (f, _) = self.entry_filter();
        if f == fb::DOCUMENTS || f & fb::PINNED != 0 { fb::COLLECTIONS | (f & fb::PINNED) } else { 0 }
    }

    /// The folders and files the grid shows.
    pub fn view<'a>(&self, all: &'a [Entry]) -> (Vec<&'a Entry>, Vec<&'a Entry>) {
        let (f, ignore) = self.entry_filter();
        let c = self.collection_filter();
        let folders = if c == 0 { Vec::new() } else { lib::view(all, &self.dir, c, ignore, self.sort_order) };
        (folders, lib::view(all, &self.dir, f, ignore, self.sort_order))
    }

    /// LibraryNavigator::navigateTo for a collection: into the folder, path extended.
    fn enter(&mut self, e: &Entry) {
        self.navigate_to(&e.id);
    }

    pub fn navigate_to(&mut self, id: &str) {
        self.selection.clear();
        self.filter = Filter::Documents;
        self.dir = id.into();
    }

    /// NavigatorSelection.rename(): the tile's text field opens with the current name, all of
    /// it selected, when exactly one entry is selected.
    pub fn start_rename(&mut self, all: &[Entry]) {
        if let [id] = self.selection.as_slice()
            && let Some(e) = all.iter().find(|e| &e.id == id)
        {
            self.rename_id = Some(id.clone());
            self.rename_text = e.name.clone();
            self.rename_focus = true;
        }
    }

    /// The Cancel button and Escape on a selection: renameId cleared, then the selection.
    fn cancel_selection(&mut self) {
        self.rename_id = None;
        self.selection.clear();
    }

    /// updatePath: for the Documents and Collections filters, walk from the current folder to
    /// the top collecting ids and names, root first; otherwise no path.
    fn update_path(&mut self, all: &[Entry]) {
        self.path.clear();
        self.under_trash = false;
        if self.filter != Filter::Documents {
            return;
        }
        let mut id = self.dir.clone();
        // A parent cycle in synced metadata must not hang the UI.
        for _ in 0..all.len() + 1 {
            if id.is_empty() {
                break;
            }
            if id == TRASH_ID {
                self.under_trash = true;
                break;
            }
            let Some(e) = all.iter().find(|e| e.id == id) else { break };
            self.path.push((e.id.clone(), e.name.clone()));
            id = e.parent.clone();
        }
        self.path.reverse();
    }

    /// navigateUp (FUN_140bbd4c0): the parent folder; at a top level, root with Documents.
    fn navigate_up(&mut self, all: &[Entry]) {
        match all.iter().find(|e| e.id == self.dir) {
            Some(e) => self.dir = e.parent.clone(),
            None => {
                self.dir.clear();
                self.filter = Filter::Documents;
            }
        }
        self.selection.clear();
    }

    /// Values.emptyViewTitle / emptyViewDescription; shown only for filters other than
    /// Documents and Tags (EmptyViewPlaceholderItem.qml:13-16).
    fn empty_view(&self) -> Option<(&'static str, &'static str)> {
        if self.in_trash() {
            return Some((
                "Clear out the clutter",
                "Items you delete from My files and folders will appear here. You can restore or permanently delete them.",
            ));
        }
        match self.filter {
            Filter::Favorites => Some((
                "Collect your best content",
                "You can favorite any document, folder, book, or quick sheet.\nThey will appear right here.",
            )),
            Filter::Pdfs => Some(("Create a reading list", "Drag and drop PDF files from your desktop to add some documents.")),
            Filter::Ebooks => Some(("Upload your library", "Drag and drop EPUB files from your desktop to add some ebooks.")),
            _ => None,
        }
    }

    /// `settings` draws the settings panel over the content area (GeneralSettings is anchored
    /// to the sidebar's right edge, main.qml:464-470) when it is open.
    pub fn ui(&mut self, ui: &mut egui::Ui, c: &Ctx, entries: &[Entry], settings: Option<&mut dyn FnMut(&mut egui::Ui)>) -> Vec<Out> {
        // updateEntries step 2: the current folder went away (deleted or moved by sync).
        if !lib::dir_exists(entries, &self.dir) {
            log::warn!("Current directory deleted, moving to toplevel");
            self.dir.clear();
        }
        self.update_path(entries);
        let settings_open = settings.is_some();
        let mut out = Vec::new();
        // Deselecting the tile while renaming commits the typed text (onSelectedChanged).
        if let Some(id) = self.rename_id.clone()
            && !self.selection.contains(&id)
        {
            self.rename_id = None;
            out.push(Out::Rename(id, self.rename_text.clone()));
        }
        let font = FontId::proportional(16.0);
        let slots = [Slot::MyFiles, Slot::Notebooks, Slot::Pdfs, Slot::Ebooks, Slot::Favorites, Slot::Tags, Slot::Trash, Slot::Settings];
        let widest = slots
            .iter()
            .map(|s| ui.fonts_mut(|f| f.layout_no_wrap(s.label().into(), font.clone(), pal().dark).size().x))
            .fold(0.0, f32::max);
        let width = (24.0 + 24.0 + 8.0 + widest + 48.0).ceil();
        self.sidebar_width = width;

        egui::Panel::left("sidebar")
            .exact_size(width)
            .resizable(false)
            .frame(egui::Frame::new().fill(pal().light).stroke(egui::Stroke::new(1.0, pal().divider)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let mut click = |ui: &mut egui::Ui, s: Slot, out: &mut Vec<Out>| {
                        if sidebar_item(ui, s.icon(), s.label(), self.highlighted(s, settings_open), width) {
                            match s.target() {
                                None => out.push(Out::OpenSettings),
                                Some((f, d)) => {
                                    out.push(Out::TopLevel);
                                    self.set_top_level(f, d);
                                }
                            }
                        }
                    };
                    click(ui, Slot::MyFiles, &mut out);
                    // SidebarLabel (ark.md 4.13): label.sm_subtle 12 px, padding left 8, top 8,
                    // bottom 4.
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Filters").size(12.0).color(pal().dark));
                    });
                    ui.add_space(4.0);
                    for s in [Slot::Notebooks, Slot::Pdfs, Slot::Ebooks, Slot::Favorites, Slot::Tags] {
                        click(ui, s, &mut out);
                    }
                    let left = ui.available_height() - 2.0 * ITEM_HEIGHT;
                    if left > 0.0 {
                        ui.add_space(left);
                    }
                    click(ui, Slot::Trash, &mut out);
                    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0, pal().divider));
                    click(ui, Slot::Settings, &mut out);
                });
            });

        self.drop_targets.clear();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal().light)).show(ui, |ui| {
            // SyncNotification (Navigator.qml:193): a dark bar along the navigator's bottom.
            let now = ui.input(|i| i.time);
            if self.syncing || now < self.sync_complete_until {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
            if let Some((text, value)) = self.sync_bar(now) {
                let full = ui.max_rect();
                let bar = egui::Rect::from_min_max(egui::pos2(full.left(), full.bottom() - HEADER_HEIGHT), full.max);
                let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("sync-bar")));
                p.rect_filled(bar, 0.0, pal().dark);
                let r = p.text(egui::pos2(bar.left() + 24.0, bar.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(18.0), pal().light);
                // ArkControls.ProgressBar after the text, Row spacing contentMargin (16), width
                // min(syncProgressBarWidth 183, the space left). The track and fill are drawn
                // thin, approximating the Ark bar.
                if let Some(v) = value {
                    let left = r.right() + 16.0;
                    let w = (bar.right() - 16.0 - left).min(183.0);
                    if w > 0.0 {
                        let track = egui::Rect::from_min_size(egui::pos2(left, bar.center().y - 2.0), egui::vec2(w, 4.0));
                        p.rect_filled(track, 2.0, pal().light.gamma_multiply(0.3));
                        p.rect_filled(egui::Rect::from_min_size(track.min, egui::vec2(w * v as f32, 4.0)), 2.0, pal().light);
                    }
                }
            }
            if let Some(draw) = settings {
                draw(ui);
                return;
            }
            // Content's Search action: Ctrl+F (StandardKey.Find) unless the Tags view shows.
            if c.active && self.filter != Filter::Tags && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                self.show_search();
            }
            if self.search_visible {
                self.search_ui(ui, c, entries, &mut out);
                return;
            }
            // ActionHeader: the ActionBar while something is selected (main.md 9.5), else the
            // NavigationBar.
            if !self.selection.is_empty() {
                let bar = ui.available_rect_before_wrap();
                let bar = egui::Rect::from_min_size(bar.min, egui::vec2(bar.width(), HEADER_HEIGHT));
                ui.painter().rect_filled(bar, 0.0, pal().action_bar);
                ui.horizontal(|ui| {
                    ui.set_height(HEADER_HEIGHT);
                    ui.add_space(8.0);
                    if action_bar_button(ui, None, &crate::i18n::tr("ActionHeader", "Cancel")) {
                        self.cancel_selection();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(8.0);
                        // ActionHeader.qml:200-221, drawn right to left; the star is filled
                        // when the selection is all favorites (onlyPinned).
                        let star = if c.sel.includes_only_pinned { "star_inverted" } else { "star" };
                        for (a, icon) in [
                            (A::Delete, "trashcan"),
                            (A::Restore, "restore"),
                            (A::Export, "export"),
                            (A::Rename, "text_edit"),
                            (A::Bookmark, star),
                            (A::Tag, "tag"),
                        ] {
                            // The Export button's own text, "Export" (ActionHeader.qml:212).
                            let text = if a == A::Export { crate::i18n::tr("ActionHeader", "Export") } else { super::menu::action_text(a, c) };
                            if actions::props(a, c).enabled && action_bar_button(ui, Some(icon), &text) {
                                out.push(Out::Action(a));
                            }
                        }
                    });
                });
            } else {
            ui.horizontal(|ui| {
                ui.set_height(HEADER_HEIGHT);
                if !self.path.is_empty() && ui.button("Back").clicked() {
                    self.navigate_up(entries);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(16.0);
                    // Search: no selection and the Tags view hidden.
                    if self.selection.is_empty() && self.filter != Filter::Tags && ui.button("\u{1f50d}").clicked() {
                        self.show_search();
                    }
                    for (a, text) in [
                        (A::EmptyTrash, "Empty trash"),
                        (A::ImportFiles, "Import"),
                        (A::CreateQuicksheet, "Quick sheets"),
                        (A::CreateCollection, "Folder"),
                        (A::CreateNew, "Notebook"),
                    ] {
                        if actions::props(a, c).enabled && ui.button(text).clicked() {
                            out.push(Out::Action(a));
                        }
                    }
                });
            });
            }
            // pageActionBar: over the header when only pages are selected: Cancel, then the
            // action row (Tag is the only action TagsView enables).
            if self.filter == Filter::Tags && self.selection.is_empty() && !self.page_selection.is_empty() {
                ui.horizontal(|ui| {
                    ui.set_height(HEADER_HEIGHT);
                    ui.add_space(16.0);
                    if ui.button("Cancel").clicked() {
                        self.page_selection.clear();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(16.0);
                        if actions::props(A::Tag, c).enabled && ui.button("Tag").clicked() {
                            out.push(Out::Action(A::Tag));
                        }
                    });
                });
            }
            ui.add_space(10.0);
            if self.filter == Filter::Tags {
                self.tags_view(ui, entries, &mut out);
                return;
            }
            // ContentEntriesHeader: breadcrumbs (the sort button hides while the view is empty).
            let empty = {
                let (f, d) = self.view(entries);
                f.is_empty() && d.is_empty()
            };
            ui.horizontal(|ui| {
                ui.set_height(HEADER_HEIGHT);
                ui.add_space(8.0);
                let mut crumbs = vec![(String::new(), self.location_name().to_string())];
                crumbs.extend(self.path.iter().cloned());
                let last = crumbs.len() - 1;
                for (i, (id, name)) in crumbs.iter().enumerate() {
                    let size = if i == 0 { 20.0 } else { 16.0 };
                    let label = egui::Label::new(RichText::new(name).size(size).color(pal().dark)).sense(if i < last { Sense::click() } else { Sense::hover() });
                    let lr = ui.add(label);
                    if i < last {
                        let target = if i == 0 { if self.in_trash() { TRASH_ID.to_string() } else { String::new() } } else { id.clone() };
                        self.drop_targets.push((target, lr.rect));
                    }
                    if lr.clicked() {
                        self.selection.clear();
                        self.dir = if i == 0 { if self.in_trash() { TRASH_ID.into() } else { String::new() } } else { id.clone() };
                    }
                    if i < last {
                        ui.label(RichText::new("\u{203a}").size(16.0).color(pal().dark));
                    }
                }
                // SortOrderButton (library.md 6): hidden in the Tags view and while empty.
                if self.filter != Filter::Tags && !empty {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(16.0);
                        let trash = self.in_trash();
                        let cur = self.sort_order;
                        ui.menu_button(RichText::new(format!("{} \u{2304}", cur.label(trash))).size(16.0).color(pal().dark), |ui| {
                            ui.set_min_width(195.0);
                            ui.label(RichText::new("Sort by").strong());
                            for o in lib::SortOrder::MENU {
                                let mark = if o == cur { "\u{2713} " } else { "    " };
                                if ui.button(format!("{mark}{}", o.label(trash))).clicked() {
                                    out.push(Out::SortOrder(o));
                                    ui.close();
                                }
                            }
                        });
                    });
                }
            });
            let (folders, files) = self.view(entries);
            // The overlay fills the grid's area, there (empty) in an empty folder too.
            self.grid_rect = Some(ui.available_rect_before_wrap());
            if folders.is_empty() && files.is_empty() {
                self.grid_room = (false, false);
            }
            if !folders.is_empty() || !files.is_empty() {
                self.grid(ui, c, entries, &folders, &files, &mut out);
            } else if let Some((title, desc)) = self.empty_view() {
                let r = ui.available_rect_before_wrap();
                let w = (r.width() - 2.0 * 112.0).max(100.0);
                let inner = egui::Rect::from_center_size(r.center(), Vec2::new(w, 160.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(title).size(20.0).color(pal().dark));
                        ui.add_space(16.0);
                        ui.label(RichText::new(desc).size(16.0).color(pal().dark));
                    });
                });
            }
        });
        self.drag_frame(ui, entries, &mut out);
        out
    }
}

impl Library {
    /// GridViewHeader folder rows over the EntryGridView files (library.md 3, 4).
    fn grid(&mut self, ui: &mut egui::Ui, c: &Ctx, all: &[Entry], folders: &[&Entry], files: &[&Entry], out: &mut Vec<Out>) {
        let margin = 21.0;
        let avail = ui.available_width() - 2.0 * margin - 1.0;
        self.grid_avail = avail;
        // WheelHandler with Ctrl: gridZoomFactor += angleDelta.y / 120 (EntryGridView.qml:174),
        // so a touchpad gives fractional steps.
        if ui.rect_contains_pointer(ui.max_rect()) {
            let steps: f32 = ui.input(|i| {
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
                self.set_zoom(self.grid_zoom + steps);
            }
        }
        let columns = ((avail / GRID_ITEM).round() - self.grid_zoom).clamp(2.0, 16.0);
        let tile_w = (avail / columns).floor();
        let tile_h = (tile_w * 1872.0 / 1404.0 + BOTTOM).round();
        let (fcols, fw) = if 123.0 < tile_w && tile_w < 326.0 {
            (columns, tile_w)
        } else {
            let n = ((ui.available_width() - 32.0) / FOLDER_W).floor().max(1.0);
            (n, (avail / n).floor())
        };
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let searching = self.search_visible;
        if c.active && self.rename_id.is_none() && ui.ctx().memory(|m| m.focused().is_none()) {
            let layout = GridLayout { folders: folders.len(), files: files.len(), fcols: fcols as usize, fw, cols: columns as usize, tw: tile_w };
            let items: Vec<&Entry> = folders.iter().chain(files).copied().collect();
            self.keys(ui, &layout, &items, out);
        }
        let scroll_to = if std::mem::take(&mut self.scroll_focus) { self.focus.clone() } else { None };
        let mut clicked: Option<(String, bool, bool)> = None;
        let mut double: Option<String> = None;
        let mut right: Option<String> = None;
        let mut enter: Option<Entry> = None;
        let mut selection = self.selection.clone();
        // A blinking folder shows as selected (ContentEntriesGridItem folderSelected:
        // selected || blink, inferred from BlinkAnimation's target property).
        let now = ui.input(|i| i.time);
        if let Some((id, until)) = &self.blink {
            if now < *until {
                selection.push(id.clone());
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(until - now));
            }
        }
        let renaming = self.rename_id.clone();
        let auto_scroll = std::mem::take(&mut self.auto_scroll);
        let statuses: std::collections::HashMap<String, TileStatus> = files.iter().map(|e| (e.id.clone(), self.tile_status(&e.id))).collect();
        let (rename_text, rename_focus) = (&mut self.rename_text, &mut self.rename_focus);
        let mut rename_done: Option<(String, String)> = None;
        let mut folder_rects: Vec<(String, egui::Rect)> = Vec::new();
        let mut drag_start: Option<String> = None;
        let mut abort: Option<String> = None;
        let mut pin: Option<String> = None;
        let stars = !c.is_trash();
        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
        if std::mem::take(&mut self.scroll_top) {
            area = area.vertical_scroll_offset(0.0);
        }
        let shown = area.show(ui, |ui| {
            if auto_scroll != 0.0 {
                ui.scroll_with_delta(Vec2::new(0.0, auto_scroll));
            }
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let left = ui.cursor().left() + margin;
            let mut row = |ui: &mut egui::Ui, items: &[&Entry], cols: f32, w: f32, h: f32, folder: bool| {
                for chunk in items.chunks(cols as usize) {
                    let top = ui.cursor().top();
                    for (i, e) in chunk.iter().enumerate() {
                        let rect = egui::Rect::from_min_size(egui::pos2(left + i as f32 * w, top), Vec2::new(w, h));
                        let resp = ui.interact(rect, ui.scope_id().with(&e.id), Sense::click_and_drag());
                        if folder {
                            folder_rects.push((e.id.clone(), rect.shrink(8.0)));
                        }
                        if resp.drag_started() {
                            drag_start = Some(e.id.clone());
                        }
                        let selected = selection.contains(&e.id);
                        let r = rect.shrink(8.0);
                        let editing = renaming.as_deref() == Some(e.id.as_str());
                        // The star: a favorite's, or the hover star of a tile under the pointer.
                        let hot = stars && !editing && resp.contains_pointer();
                        let name_rect = if folder {
                            let star = !editing && (e.pinned || hot);
                            let text = folder_tile(ui, r, e, selected, resp.hovered(), all, editing, star);
                            if star && tile_star(ui, folder_star_at(r), e, selected, text, hot) {
                                pin = Some(e.id.clone());
                            }
                            egui::Rect::from_min_size(egui::pos2(r.left() + 35.0, r.center().y - 12.0), Vec2::new(r.width() - 46.0, 24.0))
                        } else {
                            let cover = self.covers.borrow_mut().page(ui.ctx(), e, super::covers::Covers::cover_page(e));
                            let status = statuses.get(&e.id).copied().unwrap_or(TileStatus::None);
                            let unviewable = self.covers.borrow().load_error(e);
                            // The status item hides the pin while active.
                            let star = !editing && status == TileStatus::None && (e.pinned || hot);
                            document_tile(ui, r, e, selected, resp.hovered(), all, editing, cover.as_ref(), unviewable, self.excluded.contains(&e.id), status, star);
                            if star && tile_star(ui, status_rect(r).center(), e, false, pal().dark, hot) {
                                pin = Some(e.id.clone());
                            }
                            if status_clicked(ui, r, e, status) {
                                abort = Some(e.id.clone());
                            }
                            egui::Rect::from_min_size(egui::pos2(r.left(), r.bottom() - BOTTOM + 4.0), Vec2::new(r.width(), 24.0))
                        };
                        if editing {
                            let id = ui.scope_id().with(("rename", &e.id));
                            let size = 16.0;
                            let te = egui::TextEdit::singleline(rename_text).id(id).font(FontId::proportional(size));
                            let r = ui.put(name_rect, te);
                            if std::mem::take(rename_focus) {
                                r.request_focus();
                                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                                    st.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(rename_text)));
                                    st.store(ui.ctx(), id);
                                }
                            }
                            let (enter_key, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                            if r.lost_focus() && enter_key {
                                rename_done = Some((e.id.clone(), rename_text.clone()));
                            } else if r.has_focus() && esc {
                                // Escape resets the text only; the field stays open.
                                *rename_text = e.name.clone();
                            }
                        }
                        if resp.secondary_clicked() {
                            right = Some(e.id.clone());
                        }
                        resp.context_menu(|ui| context_menu(ui, c, out));
                        if resp.double_clicked() {
                            if folder || searching {
                                enter = Some((*e).clone());
                            } else {
                                // onDoubleClicked (ContentEntriesBase.qml:417-448): selectEntry()
                                // again, which undoes the first click's toggle, then
                                // openEntry(entry) for this tile whatever the selection holds.
                                // So a tile already selected opens too.
                                double = Some(e.id.clone());
                            }
                        } else if resp.clicked() {
                            clicked = Some((e.id.clone(), ctrl, shift));
                        }
                        if scroll_to.as_deref() == Some(e.id.as_str()) {
                            ui.scroll_to_rect(rect, None);
                        }
                    }
                    ui.allocate_space(Vec2::new(ui.available_width(), h));
                }
            };
            row(ui, folders, fcols, fw, FOLDER_H, true);
            if !folders.is_empty() {
                ui.add_space(20.0);
            }
            row(ui, files, columns, tile_w, tile_h, false);
        });
        // atYBeginning and atYEnd, for the strips.
        let max = (shown.content_size.y - shown.inner_rect.height()).max(0.0);
        self.grid_room = (shown.state.clamped_offset().y > 0.5, shown.state.clamped_offset().y < max - 0.5);
        // Folder tiles clipped by the scroll area are only targets where visible.
        let clip = ui.clip_rect();
        self.drop_targets.extend(folder_rects.into_iter().filter_map(|(id, r)| {
            let r = r.intersect(clip);
            r.is_positive().then_some((id, r))
        }));
        if let Some(id) = abort {
            out.push(Out::AbortExport(id));
        }
        if let Some(id) = pin {
            out.push(Out::TogglePinned(id));
        }
        if let Some(id) = drag_start {
            self.start_drag(id);
        }
        if let Some((id, text)) = rename_done {
            self.rename_id = None;
            out.push(Out::Rename(id, text));
        }
        if let Some(e) = enter {
            if searching {
                self.activate_result(&e);
            } else {
                self.enter(&e);
            }
        } else if let Some(id) = double {
            out.push(self.double_click(id));
        } else if let Some((id, ctrl, shift)) = clicked {
            self.focus = Some(id.clone());
            if shift && !ctrl {
                let items: Vec<String> = folders.iter().chain(files).map(|e| e.id.clone()).collect();
                self.select_range(&items, id);
            } else {
                self.click(id, ctrl);
            }
        } else if let Some(id) = right {
            self.focus = Some(id.clone());
            // openContextMenu: select it if not selected.
            if !self.selection.contains(&id) {
                self.selection = vec![id];
            }
        }
    }

    /// drag.onActiveChanged (ContentEntriesBase; library.md 3.4, 9.1): unless renaming, select
    /// the tile if it is not selected; outside the Trash and only in the Documents filter, the
    /// selection is dragged.
    fn start_drag(&mut self, id: String) {
        if self.rename_id.is_some() {
            return;
        }
        if !self.selection.contains(&id) {
            self.selection = vec![id];
        }
        let (f, _) = self.entry_filter();
        if !self.in_trash() && f == fb::DOCUMENTS {
            self.drag = Some(self.selection.clone());
        }
    }

    /// The drag in flight (DropManager, main.md 8 and 9.8): the count under the pointer, the
    /// target under it, DocumentDropOverlay over the grid while any drop area holds the drag,
    /// the auto-scroll strips, the auto-open, and the drop on release. Dropping a folder onto
    /// itself is refused (DropManager.qml:31-34, docs/traces/library.md 1): the dragged ids are
    /// never targets, so no dropData is set over them.
    ///
    /// Targets: folder tiles, breadcrumbs (not the current folder's own) and the sidebar's
    /// Trash first, then the overlay itself (the current folder). A strip takes the drag from
    /// the overlay (its DropArea is the overlay's child): dropData is cleared, so the overlay
    /// hides and a drop there does nothing. Inferred: that folder tiles take the drag before
    /// the overlay, which is declared after the grid (ContentEntries.qml:77) and so stacks
    /// above it; rmclient keeps the tiles as targets, as they were before the overlay.
    fn drag_frame(&mut self, ui: &egui::Ui, all: &[Entry], out: &mut Vec<Out>) {
        let (pos, down, now) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.time));
        // BlinkAnimation's action: the target opens once the blink [1] has shown (250 ms),
        // whether or not the drag is still over it (only dragOpenTimer stops on exit).
        if let Some((t, at)) = self.open_after_blink.clone() {
            if now >= at {
                self.open_after_blink = None;
                // ContentEntriesGridItem trigger: openEntry; PathItem trigger: clicked(index).
                self.navigate_to(&t);
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(at - now));
            }
        }
        let dt = (now - self.drag_frame_at).clamp(0.0, 0.1) as f32;
        self.drag_frame_at = now;
        let hovered_files = ui.input(|i| i.raw.hovered_files.iter().map(|f| f.path.clone().unwrap_or_default()).collect::<Vec<_>>());
        let Some(ids) = self.drag.clone() else {
            // An external drag from the file manager: winit reports it only on Windows, macOS
            // and X11 (not Wayland, winit 0.30), and without a position, so the overlay takes
            // it as over the grid.
            if !hovered_files.is_empty()
                && let Some(g) = self.grid_rect
            {
                let target = if self.in_trash() { None } else { Some(self.dir.clone()) };
                let name = self.target_name(all, &self.dir);
                let supported = hovered_files.iter().all(|p| crate::library::edit::is_supported_format(p));
                drop_overlay(ui, g, &overlay_texts(supported, false, false, target.as_deref(), &name));
            }
            return;
        };
        let parent = all.iter().find(|e| Some(&e.id) == ids.first()).map(|e| e.parent.clone()).unwrap_or_default();
        // AutoScroll strips: 25 px (navigatorContentAutoScrollHeight) at the top and bottom of
        // the overlay, each only while the grid can scroll that way.
        let strip = match (pos, self.grid_rect) {
            (Some(p), Some(g)) if g.contains(p) && p.y < g.top() + 25.0 && self.grid_room.0 => Some(1.0),
            (Some(p), Some(g)) if g.contains(p) && p.y > g.bottom() - 25.0 && self.grid_room.1 => Some(-1.0),
            _ => None,
        };
        enum Target {
            Area(String, egui::Rect),
            Overlay(String),
        }
        let target = if strip.is_some() {
            None
        } else if let Some((t, r)) = pos.and_then(|p| self.drop_targets.iter().find(|(id, r)| r.contains(p) && !ids.contains(id)).cloned()) {
            Some(Target::Area(t, r))
        } else if let (Some(p), Some(g)) = (pos, self.grid_rect)
            && g.contains(p)
            && !self.in_trash()
        {
            // Everything except an internal drag in the Trash (DocumentDropOverlay `active`).
            Some(Target::Overlay(self.dir.clone()))
        } else {
            None
        };
        if !down {
            self.drag = None;
            self.drag_hover = None;
            match target {
                Some(Target::Area(t, _)) => {
                    // handleDropped: selection.clear(), then the move; a folder tile blinks
                    // [1, 0] (ContentEntriesGridItem.qml:133). A breadcrumb's blink sets a
                    // property nothing reads (PathItem.qml:46, 105), so it shows nothing.
                    self.selection.clear();
                    if self.is_folder_tile(&t) {
                        self.blink = Some((t.clone(), now + 0.25));
                    }
                    if t != parent {
                        out.push(Out::Move(ids, t));
                    }
                }
                Some(Target::Overlay(t)) => {
                    // The current folder: a move when the drag came from elsewhere (a folder
                    // opened on hover), else importFromUrls with the drag's urls, none.
                    self.selection.clear();
                    if t != parent {
                        out.push(Out::Move(ids, t));
                    }
                }
                None => {}
            }
            return;
        }
        if let Some(dir) = strip {
            // scrollTimer: view.flick(0, +/-1250) every 25 ms, so about 1250 px/s.
            self.auto_scroll = dir * 1250.0 * dt;
        }
        // The overlay, under the target's highlight and the badge.
        if let Some(g) = self.grid_rect
            && let Some(t) = &target
        {
            let (id, own) = match t {
                Target::Area(id, _) => (id.clone(), false),
                Target::Overlay(id) => (id.clone(), true),
            };
            let name = self.target_name(all, &id);
            let same = own && id == parent;
            drop_overlay(ui, g, &overlay_texts(true, true, same, Some(&id), &name));
        }
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("drag")));
        if let Some(Target::Area(t, r)) = &target {
            painter.rect_filled(*r, 2.0, pal().dark.gamma_multiply(0.4));
            // dragOpenTimer (autoOpenDelay 1500 ms) on folder tiles and breadcrumbs, then the
            // blink [1] and the trigger.
            let opens = t != TRASH_ID && (self.is_folder_tile(t) || t.is_empty() || self.path.iter().any(|(p, _)| p == t));
            match &self.drag_hover {
                Some((h, since)) if h == t => {
                    if opens && now - since >= 1.5 && self.open_after_blink.is_none() {
                        self.drag_hover = None;
                        if self.is_folder_tile(t) {
                            self.blink = Some((t.clone(), now + 0.25));
                        }
                        self.open_after_blink = Some((t.clone(), now + 0.25));
                    }
                }
                _ => self.drag_hover = Some((t.clone(), now)),
            }
        } else {
            self.drag_hover = None;
        }
        if let Some(p) = pos {
            // image://dragicon/N (FUN_1405fa580): a 32x32 cell with a black 30 px circle at
            // (1, 1) and N in white, centred. Hot spot (-20, -20) on Windows puts the cell's
            // top-left 20 px right of and below the cursor (Qt's hot-spot meaning, inferred).
            // N is selection.size, downloading items included (DropManager.qml:120,143).
            let cell = egui::Rect::from_min_size(p + Vec2::new(20.0, 20.0), Vec2::new(32.0, 32.0));
            painter.circle_filled(cell.min + Vec2::new(16.0, 16.0), 15.0, Color32::BLACK);
            painter.text(cell.center(), egui::Align2::CENTER_CENTER, self.selection.len().max(1).to_string(), egui::FontId::proportional(13.0), Color32::WHITE);
        }
        ui.ctx().request_repaint();
    }

    /// A folder tile among the drop targets (not a breadcrumb, the root or the Trash).
    fn is_folder_tile(&self, id: &str) -> bool {
        !id.is_empty() && id != TRASH_ID && self.path.iter().all(|(p, _)| p != id)
    }

    /// The targetName a drop area passes: a folder's visibleName; the root's
    /// currentDirectoryName() falls back to filterTitle(AllEntries), "My files".
    fn target_name(&self, all: &[Entry], id: &str) -> String {
        if id == TRASH_ID {
            return "Trash".into();
        }
        all.iter().find(|e| e.id == id).map_or_else(|| "My files".into(), |e| e.name.clone())
    }

    /// TagsView.qml (main.md 9.10): tabs, the TagFilter pills, then tagged folders (All tab
    /// only) over documents and pages, newest first. Page tiles are drawn as blank pages with
    /// "Page %1 of %2" and the document name until the page renderer exists, and take no
    /// clicks (PageGridItem is `enabled: false`); TagsViewSelectionBehavior is not built:
    /// documents select on click and open on double click.
    fn tags_view(&mut self, ui: &mut egui::Ui, all: &[Entry], out: &mut Vec<Out>) {
        // Both LibraryNavigators filter by selectedTags, which follows the pills 100 ms after a
        // click. The pages are TagUtils.filter(taggedPages, _tagMap), run by updateModels, which
        // runs on the navigator's entryIdsChanged; at that point _tagMap and selectedTags hold
        // the same tags, so the pages follow selectedTags too.
        // UX-FIX(TagsView.qml:209-222): updateModels runs only when the documents' ids change
        // (inferred from the signal's name), so a tag that narrows the pages but not the
        // documents leaves the pages unfiltered; rmclient filters the pages on every change.
        // APPROX: the navigators' updateInterval (250 ms) is not waited for.
        let sel = self.tag_filter.selected.clone();
        let folders = lib::tagged(all, fb::TAGS | fb::COLLECTIONS, &sel);
        let docs = lib::tagged(all, fb::TAGS | fb::DOCUMENTS, &sel);
        let mut pages: Vec<lib::TaggedPage> = lib::tagged_pages(all)
            .into_iter()
            .filter(|p| sel.iter().all(|t| p.tags.contains(t)))
            .collect();
        pages.sort_by_key(|p| std::cmp::Reverse(p.timestamp));
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            let titles = ["All".to_string(), format!("Pages ({})", pages.len()), format!("Documents ({})", docs.len())];
            for (i, t) in titles.iter().enumerate() {
                if ui.selectable_label(self.tags_tab == i, RichText::new(t).size(16.0).color(pal().dark)).clicked() && self.tags_tab != i {
                    self.tags_tab = i;
                    self.selection.clear();
                    self.page_selection.clear();
                }
            }
        });
        ui.add_space(20.0);
        // TagFilter (ui/tagfilter.rs): 3 rows and 50 tags until "View all".
        let labels = lib::tag_labels(all);
        let top = ui.cursor().min;
        let h = self.tag_filter.ui(ui, egui::Pos2::new(top.x + 24.0, top.y), ui.available_width() - 48.0, &labels);
        ui.add_space(h + 20.0);
        // The tab's model; folders head the All tab only.
        enum Item<'a> {
            Doc(&'a Entry),
            Page(lib::TaggedPage),
        }
        let mut items: Vec<(i64, Item)> = Vec::new();
        if self.tags_tab != 1 {
            items.extend(docs.iter().map(|d| (d.last_modified, Item::Doc(d))));
        }
        if self.tags_tab != 2 {
            items.extend(pages.into_iter().map(|p| (p.timestamp, Item::Page(p))));
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.0));
        let folders: Vec<&Entry> = if self.tags_tab == 0 { folders } else { Vec::new() };
        if items.is_empty() && folders.is_empty() {
            if !sel.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(80.0);
                    ui.label(
                        RichText::new("You can sort your pages after combination of tags. \nSelect one that matches what you're looking for.")
                            .size(16.0)
                            .color(pal().dark),
                    );
                });
            }
            return;
        }
        let margin = 21.0;
        let avail = ui.available_width() - 2.0 * margin - 1.0;
        // No clamp on the zoom here (TagsView's WheelHandler), but the column count is.
        let columns = ((avail / GRID_ITEM).round() - self.grid_zoom).clamp(2.0, 16.0);
        let tile_w = (avail / columns).floor();
        let tile_h = (tile_w * 1872.0 / 1404.0 + BOTTOM).round();
        let fcols = ((ui.available_width() - 32.0) / FOLDER_W).floor().max(1.0);
        let fw = (avail / fcols).floor();
        let selection = self.selection.clone();
        let page_sel = self.page_selection.clone();
        let mut clicked: Option<String> = None;
        let mut toggled: Option<String> = None;
        let mut page_toggled: Option<(String, usize)> = None;
        let mut open: Option<Entry> = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let left = ui.cursor().left() + margin;
            for chunk in folders.chunks(fcols as usize) {
                let top = ui.cursor().top();
                for (i, e) in chunk.iter().enumerate() {
                    let rect = egui::Rect::from_min_size(egui::pos2(left + i as f32 * fw, top), Vec2::new(fw, FOLDER_H));
                    let resp = ui.interact(rect, ui.scope_id().with(&e.id), Sense::click());
                    let r = rect.shrink(8.0);
                    let text = folder_tile(ui, r, e, selection.contains(&e.id), resp.hovered(), all, false, e.pinned);
                    if e.pinned {
                        star_icon(ui, folder_star_at(r), selection.contains(&e.id), true, text);
                    }
                    if resp.double_clicked() {
                        open = Some((*e).clone());
                    } else if resp.clicked() {
                        clicked = Some(e.id.clone());
                    }
                }
                ui.allocate_space(Vec2::new(ui.available_width(), FOLDER_H));
            }
            if !folders.is_empty() {
                ui.add_space(8.0);
            }
            for chunk in items.chunks(columns as usize) {
                let top = ui.cursor().top();
                for (i, (_, it)) in chunk.iter().enumerate() {
                    let rect = egui::Rect::from_min_size(egui::pos2(left + i as f32 * tile_w, top), Vec2::new(tile_w, tile_h));
                    let r = rect.shrink(8.0);
                    match it {
                        Item::Doc(e) => {
                            let resp = ui.interact(rect, ui.scope_id().with(&e.id), Sense::click());
                            let cover = self.covers.borrow_mut().page(ui.ctx(), e, super::covers::Covers::cover_page(e));
                            let status = self.tile_status(&e.id);
                            let unviewable = self.covers.borrow().load_error(e);
                            let star = e.pinned && status == TileStatus::None;
                            document_tile(ui, r, e, selection.contains(&e.id), resp.hovered(), all, false, cover.as_ref(), unviewable, self.excluded.contains(&e.id), status, star);
                            if star {
                                star_icon(ui, status_rect(r).center(), false, true, pal().dark);
                            }
                            if status_clicked(ui, r, e, status) {
                                out.push(Out::AbortExport(e.id.clone()));
                            }
                            // TagsViewSelectionBehavior: a click toggles, a double click opens.
                            if resp.double_clicked() {
                                open = Some((*e).clone());
                            } else if resp.clicked() {
                                toggled = Some(e.id.clone());
                            }
                        }
                        Item::Page(p) => {
                            let resp = ui.interact(rect, ui.scope_id().with((&p.doc, p.page)), Sense::click());
                            // A tag group whose page id is gone lists as page -1: nothing to open
                            // or select.
                            let index = usize::try_from(p.page).ok();
                            if let Some(pg) = index {
                                if resp.double_clicked() {
                                    out.push(Out::OpenPage(p.doc.clone(), pg));
                                } else if resp.clicked() {
                                    page_toggled = Some((p.doc.clone(), pg));
                                }
                            }
                            let picked = index.is_some_and(|pg| page_sel.contains(&(p.doc.clone(), pg)));
                            let p_ = ui.painter();
                            let cover = egui::Rect::from_min_max(r.min, egui::pos2(r.right(), r.bottom() - BOTTOM));
                            p_.rect_filled(cover, 2.0, Color32::WHITE);
                            let doc = all.iter().find(|e| e.id == p.doc);
                            if let (Some(d), Some(pg)) = (doc, index)
                                && let Some(t) = self.covers.borrow_mut().page(ui.ctx(), d, pg)
                            {
                                super::covers::paint(ui, cover, &t);
                            }
                            if let Some(t) = doc.and_then(|d| self.covers.borrow().load_error(d)) {
                                super::covers::error_overlay(ui, cover, t);
                            }
                            let edge = if picked { egui::Stroke::new(3.0, pal().dark) } else { egui::Stroke::new(1.0, pal().gray3) };
                            p_.rect_stroke(cover, 2.0, edge, egui::StrokeKind::Inside);
                            let total = doc.map_or(0, |d| d.page_ids.len());
                            let name = doc.map_or("", |d| d.name.as_str());
                            p_.text(egui::pos2(r.left(), cover.bottom() + 6.0), egui::Align2::LEFT_TOP, format!("Page {} of {}", p.page + 1, total), egui::FontId::proportional(14.0), pal().dark);
                            p_.text(egui::pos2(r.left(), cover.bottom() + 24.0), egui::Align2::LEFT_TOP, name, egui::FontId::proportional(12.0), pal().dark);
                        }
                    }
                }
                ui.allocate_space(Vec2::new(ui.available_width(), tile_h));
            }
        });
        if let Some(e) = open {
            if e.kind == lib::Kind::Collection {
                self.navigate_to(&e.id);
            } else {
                self.selection = vec![e.id.clone()];
                out.push(Out::Open);
            }
        } else if let Some(id) = clicked {
            self.click(id, ui.input(|i| i.modifiers.command));
        } else if let Some(id) = toggled {
            if let Some(i) = self.selection.iter().position(|s| *s == id) {
                self.selection.remove(i);
            } else {
                self.selection.push(id);
            }
        } else if let Some(pg) = page_toggled {
            if let Some(i) = self.page_selection.iter().position(|s| *s == pg) {
                self.page_selection.remove(i);
            } else {
                self.page_selection.push(pg);
            }
        }
        // Keys.onEscapePressed: clear both selections.
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) && ui.ctx().memory(|m| m.focused().is_none()) {
            self.selection.clear();
            self.page_selection.clear();
        }
    }

    /// TagsView's tagPopup.onAccepted ends with tagFilter.reset().
    pub fn reset_tag_filter(&mut self) {
        self.tag_filter.reset();
    }

    /// SyncNotification.onSyncStatusChanged: a start stops the complete message and starts the
    /// 20 s delay; an end starts the 3 s complete message only if the delay already ran out.
    pub fn sync_status(&mut self, s: crate::engine::SyncState, now: f64) {
        use crate::engine::SyncState;
        match s {
            SyncState::Syncing => {
                self.syncing = true;
                self.sync_failed = false;
                self.sync_counts = Default::default();
                self.sync_state_set = false;
                self.sync_complete_until = 0.0;
                self.sync_delay_until = now + 20.0;
            }
            SyncState::Progress(c) => {
                self.sync_counts = c;
                self.sync_state_set = true;
            }
            SyncState::Done | SyncState::Failed { .. } => {
                self.syncing = false;
                self.sync_failed = matches!(s, SyncState::Failed { .. });
                // The phase goes back to 0 at the end of a run (FUN_1401cf860): state "".
                self.sync_state_set = false;
                if now >= self.sync_delay_until {
                    self.sync_complete_until = now + 3.0;
                }
            }
        }
    }

    /// progressCounts.state (FUN_14011fe20): "Syncing (throttled)" or "Syncing" while a run's
    /// phase is set, else "".
    fn sync_state_text(&self) -> &'static str {
        match (self.sync_state_set, self.sync_counts.throttled) {
            (false, _) => "",
            (true, true) => "Syncing (throttled)",
            (true, false) => "Syncing",
        }
    }

    /// SyncNotification.qml: the progress row (shouldShowProgress: syncing, progress > 0 or a
    /// state, and the 20 s delay over) with makeTransferCountLabel's text and the progress
    /// value, or "Sync completed" while the 3 s timer runs after a run with progress > 0 and no
    /// failure. Returns the text and, for the progress row, the bar's value.
    fn sync_bar(&self, now: f64) -> Option<(String, Option<f64>)> {
        let c = &self.sync_counts;
        let state = self.sync_state_text();
        if self.syncing && (c.progress > 0.0 || !state.is_empty()) && now >= self.sync_delay_until {
            let label = if state.is_empty() {
                "Syncing".to_owned()
            } else if c.scheduled <= 1 {
                state.to_owned()
            } else {
                format!("{state} ({} of {})", c.transferred, c.scheduled)
            };
            Some((label, Some(c.progress)))
        } else if !self.syncing && c.progress > 0.0 && !self.sync_failed && now < self.sync_complete_until {
            Some(("Sync completed".to_owned(), None))
        } else {
            None
        }
    }

    /// ContentSearch.show(): clear the field, show it, focus it.
    pub fn show_search(&mut self) {
        self.search_text.clear();
        self.search_visible = true;
        self.search_focus = true;
    }

    /// ContentSearch.hide(); on close Content focuses the grid.
    fn hide_search(&mut self) {
        self.search_text.clear();
        self.search_visible = false;
        self.focus = None;
    }

    /// The two LibrarySearch models (library.md 7): collections, then entries, under the
    /// location root (rootDirectoryId: "" or the trash), sorted Alphabetically.
    fn search_results<'a>(&self, all: &'a [Entry]) -> (Vec<&'a Entry>, Vec<&'a Entry>) {
        let root = if self.in_trash() { TRASH_ID } else { "" };
        let (f, _) = self.entry_filter();
        let c = if f == fb::DOCUMENTS || f & fb::PINNED != 0 { fb::COLLECTIONS | (f & fb::PINNED) } else { 0 };
        let o = lib::SortOrder::Alphabetically;
        let folders = if c == 0 { Vec::new() } else { lib::search(all, root, c, &self.search_text, o) };
        (folders, lib::search(all, root, f, &self.search_text, o))
    }

    /// activate() in search (ContentEntriesBase): a document opens its folder and is selected
    /// and scrolled to; a folder opens. Search hides.
    fn activate_result(&mut self, e: &Entry) {
        self.hide_search();
        if e.kind == lib::Kind::Collection {
            self.navigate_to(&e.id);
        } else {
            self.navigate_to(&e.parent);
            self.selection = vec![e.id.clone()];
            self.focus = Some(e.id.clone());
            self.scroll_focus = true;
        }
    }

    /// ContentSearch.qml: field and close button, "Search results" and the results grid, or
    /// the no-results placeholder.
    fn search_ui(&mut self, ui: &mut egui::Ui, c: &Ctx, all: &[Entry], out: &mut Vec<Out>) {
        let (folders, files) = if self.search_text.is_empty() { (Vec::new(), Vec::new()) } else { self.search_results(all) };
        let mut close = false;
        ui.horizontal(|ui| {
            ui.set_height(HEADER_HEIGHT);
            ui.add_space(16.0);
            let field = egui::TextEdit::singleline(&mut self.search_text)
                .hint_text(RichText::new("Search for an item").color(pal().dark.gamma_multiply(0.5)))
                .desired_width(ui.available_width() - 80.0);
            let r = ui.add(field);
            if std::mem::take(&mut self.search_focus) {
                r.request_focus();
            }
            let (esc, down) = ui.input(|i| (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::ArrowDown)));
            if (r.has_focus() || r.lost_focus()) && esc {
                close = true;
            } else if r.has_focus() && down {
                // Down: no results hides search and focuses the grid; else the first result.
                if let Some(first) = folders.iter().chain(&files).next() {
                    r.surrender_focus();
                    self.focus = Some(first.id.clone());
                    self.selection = vec![first.id.clone()];
                } else {
                    close = true;
                }
            }
            if ui.button("\u{2715}").clicked() {
                close = true;
            }
        });
        if close || (ui.input(|i| i.key_pressed(egui::Key::Escape)) && ui.ctx().memory(|m| m.focused().is_none())) {
            self.hide_search();
            return;
        }
        if self.search_text.is_empty() {
            return;
        }
        if folders.is_empty() && files.is_empty() {
            let r = ui.available_rect_before_wrap();
            let inner = egui::Rect::from_center_size(r.center(), Vec2::new((r.width() - 224.0).max(100.0), 160.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Find what you're looking for").size(20.0).color(pal().dark));
                    ui.add_space(16.0);
                    ui.label(RichText::new("Please try again with different spelling, or try a new search.").size(16.0).color(pal().dark));
                });
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new("Search results").size(20.0).color(pal().dark));
        });
        self.grid(ui, c, all, &folders, &files, out);
    }

    /// Keys on the grid (EntryGridView.qml:33-39) and on a focused tile
    /// (ContentEntriesBase.qml:193-206, navigateTo :65-182; library.md 3.3, 4.1).
    fn keys(&mut self, ui: &egui::Ui, g: &GridLayout, items: &[&Entry], out: &mut Vec<Out>) {
        use egui::Key;
        let (shift, pressed) = ui.input(|i| {
            let p = [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::Space, Key::Enter].into_iter().find(|k| i.key_pressed(*k));
            (i.modifiers.shift, p)
        });
        let Some(key) = pressed else { return };
        let ids: Vec<String> = items.iter().map(|e| e.id.clone()).collect();
        let at = self.focus.as_ref().and_then(|f| ids.iter().position(|i| i == f));
        let Some(idx) = at else {
            self.focus = None;
            // The grid itself: Right and Down select the first item (selectFirstItem); Up and
            // Left move focus to the header and sidebar, which take no keys here.
            if matches!(key, Key::ArrowRight | Key::ArrowDown) && !ids.is_empty() {
                self.focus = Some(ids[0].clone());
                self.scroll_focus = true;
                self.selection = vec![ids[0].clone()];
            }
            return;
        };
        let to = match key {
            Key::Space => {
                // Space: clear the whole selection if this tile is selected, else add it.
                if self.selection.contains(&ids[idx]) {
                    self.selection.clear();
                } else {
                    self.selection.push(ids[idx].clone());
                }
                return;
            }
            Key::Enter if self.search_visible => {
                // activate() in search acts on the focused result.
                let e = items[idx].clone();
                self.activate_result(&e);
                return;
            }
            Key::Enter => {
                // activate(): with exactly one selected, open it.
                if let [one] = self.selection.as_slice()
                    && let Some(e) = items.iter().find(|e| &e.id == one)
                {
                    if e.kind == lib::Kind::Collection {
                        let e = (*e).clone();
                        self.enter(&e);
                    } else {
                        out.push(Out::Open);
                    }
                }
                return;
            }
            Key::ArrowLeft => g.step(idx, -1, 0, shift),
            Key::ArrowRight => g.step(idx, 1, 0, shift),
            Key::ArrowUp => g.step(idx, 0, -1, shift),
            _ => g.step(idx, 0, 1, shift),
        };
        match to {
            Nav::To(n) => {
                self.focus = Some(ids[n].clone());
                self.scroll_focus = true;
                if shift {
                    self.select_range(&ids, ids[n].clone());
                } else {
                    self.selection = vec![ids[n].clone()];
                }
            }
            // The header and sidebar take focus; the grid's tile focus goes.
            Nav::Out => self.focus = None,
            Nav::Stay => {}
        }
    }

    /// selectRangeFromFirstSelected (ContentEntriesBase.qml:256-293) over `items`, the folders
    /// then the files in display order. JavaScript's slice and splice with an index of -1 are
    /// kept as they behave there. DocumentSelection.add appending ids not yet selected is
    /// inferred.
    fn select_range(&mut self, items: &[String], id: String) {
        let Some(first) = self.selection.first().cloned() else {
            self.selection.push(id);
            return;
        };
        if self.selection.len() == 1 {
            self.first_selected = first.clone();
        }
        let initial = if self.first_selected.is_empty() { first } else { self.first_selected.clone() };
        let index = |x: &str| items.iter().position(|i| i == x).map_or(-1, |i| i as i64);
        let (mut a, mut b) = (index(&initial), index(&id));
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        let len = items.len() as i64;
        let start = if a < 0 { (len + a).max(0) } else { a.min(len) };
        let end = (b + 1).clamp(0, len);
        let mut re: Vec<String> = if start < end { items[start as usize..end as usize].to_vec() } else { Vec::new() };
        // splice(indexOf(initial), 1): -1 removes the last element.
        match re.iter().position(|x| *x == initial) {
            Some(i) => {
                re.remove(i);
            }
            None => {
                re.pop();
            }
        }
        re.insert(0, initial.clone());
        if self.selection.contains(&initial) {
            let i0 = index(&initial);
            for step in [1i64, -1] {
                let mut k = i0 + step;
                while k >= 0 && k < len && self.selection.contains(&items[k as usize]) {
                    let x = items[k as usize].clone();
                    self.selection.retain(|s| *s != x);
                    k += step;
                }
            }
        }
        for x in re {
            if !self.selection.contains(&x) {
                self.selection.push(x);
            }
        }
    }

    /// selectEntry / Ctrl toggle (library.md 4.1).
    /// onDoubleClicked on a document tile (ContentEntriesBase.qml:417-448): the double click's
    /// first click has already run selectEntry; selectEntry again, then openEntry(entry) for
    /// this tile, whatever the selection now holds.
    fn double_click(&mut self, id: String) -> Out {
        self.focus = Some(id.clone());
        self.click(id.clone(), false);
        Out::OpenEntry(id)
    }

    fn click(&mut self, id: String, ctrl: bool) {
        if ctrl {
            if let Some(i) = self.selection.iter().position(|s| *s == id) {
                self.selection.remove(i);
            } else {
                self.first_selected = id.clone();
                self.selection.push(id);
            }
        } else if self.selection.len() == 1 && self.selection[0] == id {
            self.selection.clear();
        } else {
            self.selection = vec![id];
        }
    }
}

/// The tile's context menu (library.md 5): Open in a new window; Export...; Favorite; Rename;
/// Restore (Trash only); Cut; Copy; Tag; Delete.
fn context_menu(ui: &mut egui::Ui, c: &Ctx, out: &mut Vec<Out>) {
    let mut item = |ui: &mut egui::Ui, a: A, visible: bool| {
        let pr = actions::props(a, c);
        if visible && ui.add_enabled(pr.enabled, egui::Button::new(pr.text)).clicked() {
            out.push(Out::Action(a));
            ui.close();
        }
    };
    item(ui, A::OpenWindow, true);
    item(ui, A::Export, true);
    ui.separator();
    item(ui, A::Bookmark, true);
    item(ui, A::Rename, true);
    item(ui, A::Restore, c.is_trash());
    ui.separator();
    item(ui, A::Cut, true);
    item(ui, A::Copy, true);
    ui.separator();
    item(ui, A::Tag, true);
    item(ui, A::Delete, true);
}

/// A folder tile; `star` keeps the star's place (drawn by the caller). Its label colour.
#[allow(clippy::too_many_arguments)]
fn folder_tile(ui: &egui::Ui, r: egui::Rect, e: &Entry, selected: bool, hovered: bool, all: &[Entry], editing: bool, star: bool) -> Color32 {
    let fill = if selected { pal().dark } else if hovered { pal().gray3 } else { pal().gray4 };
    let p = ui.painter();
    p.rect_filled(r, 2.0, fill);
    let text = if selected { pal().light } else { pal().dark };
    // folder_inverted when it has children and is not selected (4.2); drawn as filled/outline.
    let full = all.iter().any(|c| c.parent == e.id) && !selected;
    let icon = egui::Rect::from_center_size(egui::pos2(r.left() + 11.0 + 8.0, r.center().y), Vec2::new(16.0, 12.0));
    if full {
        p.rect_filled(icon, 1.0, text);
    } else {
        p.rect_stroke(icon, 1.0, egui::Stroke::new(1.5, text), egui::StrokeKind::Inside);
    }
    if !editing {
        let name = elide(ui, &e.name, FontId::proportional(14.0), r.width() - 11.0 * 2.0 - 24.0);
        p.text(egui::pos2(r.left() + 11.0 + 24.0, r.center().y), egui::Align2::LEFT_CENTER, name, FontId::proportional(14.0), text);
    }
    let mut right = r.right() - 11.0;
    if star {
        right -= 16.0 + 11.0;
    }
    // tagIcon (ContentEntriesGridItem.qml:199-209): left of the star, when the folder has tags.
    if !e.tags.is_empty() && !editing {
        tag_icon(p, egui::pos2(right - 7.0, r.center().y), text);
    }
    text
}

/// The pin's centre on a folder tile: navigatorFolderItemInnerMargin from the right, raised 3
/// (ContentEntriesGridItem.qml:187-197).
pub(super) fn folder_star_at(r: egui::Rect) -> egui::Pos2 {
    egui::pos2(r.right() - 11.0 - 8.0, r.center().y - 3.0)
}

/// The pin icon, iconSizeSmall (16): star_inverted (filled) for a favorite, star when the tile
/// is selected (its colours are inverted), as ContentEntriesGridItem.qml:189 picks; `filled`
/// false gives the other one.
fn star_icon(ui: &egui::Ui, at: egui::Pos2, selected: bool, filled: bool, colour: Color32) {
    let icon = if filled != selected { "star_inverted" } else { "star" };
    super::icons::paint(ui, icon, at, 16.0, colour);
}

/// UX-FIX(qml/client/navigator/ContentEntriesGridItem.qml:187-197, 452-462): the app's pin only
/// shows that an entry is a favorite; favoriting takes the menu or the selection bar. We also
/// show an outline star on a hovered tile that is not a favorite, and make the star a button:
/// under the pointer it shows what a click gives (filled to favorite, outline to unfavorite,
/// with that word as its tooltip) and a click runs togglePinned on that entry alone, without
/// selecting or opening it (Steven, 2026-12-05). `hot`: the pointer is on the tile. Clicked.
fn tile_star(ui: &egui::Ui, at: egui::Pos2, e: &Entry, selected: bool, colour: Color32, hot: bool) -> bool {
    let area = egui::Rect::from_center_size(at, Vec2::splat(24.0));
    let resp = ui.interact(area, ui.scope_id().with(("pin", &e.id)), Sense::click());
    let on_star = resp.hovered();
    let filled = e.pinned != on_star;
    let colour = if e.pinned || on_star || !hot { colour } else { colour.gamma_multiply(0.5) };
    star_icon(ui, at, selected, filled, colour);
    resp.on_hover_text(if e.pinned { "Unfavorite" } else { "Favorite" }).clicked()
}

/// A small tag shape standing in for the tag / tag_inverted icons.
fn tag_icon(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let pts = vec![
        c + Vec2::new(-7.0, -5.0),
        c + Vec2::new(3.0, -5.0),
        c + Vec2::new(7.0, 0.0),
        c + Vec2::new(3.0, 5.0),
        c + Vec2::new(-7.0, 5.0),
    ];
    p.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

/// ThumbnailTags.qml with Values.scale 0.5: up to 3 pills (only on tiles wider than 100 px)
/// stacked up from the cover's bottom-left, 27 px high and 4 px apart with 10 px margins, and
/// a "+N" pill at the bottom right for the rest.
fn thumbnail_tags(ui: &egui::Ui, cover: egui::Rect, tags: &[(String, i64)]) {
    let max = if cover.width() > 100.0 { 3 } else { 0 };
    let names: Vec<&str> = tags.iter().map(|t| t.0.as_str()).collect();
    thumbnail_tag_pills(ui, cover, &names, max);
}

/// ThumbnailTags with `max` pills (maxItems) over `cover`; the page overview's cards set 3
/// (PageGridItem.qml:97-103).
pub(super) fn thumbnail_tag_pills(ui: &egui::Ui, cover: egui::Rect, tags: &[&str], max: usize) {
    let shown = &tags[..tags.len().min(max)];
    let hidden = tags.len() - shown.len();
    let p = ui.painter();
    let h = 27.0;
    let font = FontId::proportional(13.0);
    let hidden_w = h * 1.3;
    let mut bottom = cover.bottom() - 10.0;
    // The Grid flows top to bottom and is anchored at the bottom: the first tag is the top one.
    for (i, t) in shown.iter().enumerate().rev() {
        let mut maxw = cover.width() - 20.0 + 5.0;
        if hidden > 0 && i == 2 {
            maxw -= hidden_w;
        }
        let text = elide(ui, t, font.clone(), maxw - 20.0);
        let tw = ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), font.clone(), pal().dark).size().x);
        let pill = egui::Rect::from_min_size(egui::pos2(cover.left() + 10.0, bottom - h), Vec2::new((tw + 20.0).min(maxw), h));
        p.rect_filled(pill, h / 2.0, pal().gray4);
        p.text(pill.center(), egui::Align2::CENTER_CENTER, text, font.clone(), pal().dark);
        bottom -= h + 4.0;
    }
    if hidden > 0 {
        let pill = egui::Rect::from_min_size(egui::pos2(cover.right() - 10.0 - hidden_w, cover.bottom() - 10.0 - h), Vec2::new(hidden_w, h));
        p.rect_filled(pill, h / 2.0, pal().gray4);
        p.text(pill.center(), egui::Align2::CENTER_CENTER, format!("+{hidden}"), font, pal().dark);
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
/// The status icon's rect on a document tile: iconSizeSmall (16), right-aligned on the name
/// line, raised 4 (ContentEntriesGridItem.qml:478-487).
fn status_rect(r: egui::Rect) -> egui::Rect {
    let cover_bottom = r.bottom() - BOTTOM;
    egui::Rect::from_center_size(egui::pos2(r.right() - 8.0, cover_bottom + 6.0 + 10.0 - 4.0), Vec2::splat(16.0))
}

/// EntryStatusIcon's MouseArea, enabled while exporting and clickMargin (its width) bigger on
/// every side: a click aborts. The tooltip says "Export is being canceled" (the app's text).
fn status_clicked(ui: &egui::Ui, r: egui::Rect, e: &Entry, status: TileStatus) -> bool {
    if !matches!(status, TileStatus::Exporting(_)) {
        return false;
    }
    let area = status_rect(r).expand(16.0);
    ui.interact(area, ui.scope_id().with(("abort-export", &e.id)), Sense::click()).on_hover_text("Export is being canceled").clicked()
}

impl Library {
    /// A folder tile's rect as last drawn (its drop target).
    #[cfg(test)]
    pub(super) fn folder_rect(&self, id: &str) -> Option<egui::Rect> {
        self.drop_targets.iter().find(|(f, _)| f == id).map(|t| t.1)
    }

    fn tile_status(&self, id: &str) -> TileStatus {
        if let Some(&p) = self.exports.get(id) {
            TileStatus::Exporting(p)
        } else if self.export_checks.contains_key(id) {
            TileStatus::Done
        } else {
            TileStatus::None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn document_tile(ui: &egui::Ui, r: egui::Rect, e: &Entry, selected: bool, hovered: bool, all: &[Entry], editing: bool, cover_tex: Option<&egui::TextureHandle>, unviewable: Option<crate::docload::LoadErrorType>, inactive: bool, status: TileStatus, star: bool) {
    let p = ui.painter();
    let cover = egui::Rect::from_min_max(r.min, egui::pos2(r.right(), r.bottom() - BOTTOM));
    if hovered {
        p.rect_filled(cover.translate(Vec2::new(0.0, 2.0)), 2.0, Color32::from_black_alpha(0x33));
    }
    p.rect_filled(cover, 2.0, Color32::WHITE);
    if let Some(t) = cover_tex {
        super::covers::paint(ui, cover, t);
    }
    if let Some(t) = unviewable {
        super::covers::error_overlay(ui, cover, t);
    }
    if e.locked_by_password {
        padlock(ui, cover.center());
    }
    if inactive {
        inactive_warning(ui, cover);
    }
    let edge = if selected { egui::Stroke::new(3.0, pal().dark) } else { egui::Stroke::new(1.0, pal().gray3) };
    p.rect_stroke(cover, 2.0, edge, egui::StrokeKind::Inside);
    thumbnail_tags(ui, cover, &e.tags);
    if !editing {
        let name = elide(ui, &e.name, FontId::proportional(16.0), r.width() - if star { 20.0 } else { 0.0 });
        p.text(egui::pos2(r.left(), cover.bottom() + 6.0), egui::Align2::LEFT_TOP, name, FontId::proportional(16.0), pal().dark);
    }
    // The status item hides the pin and the sublabel while active.
    match status {
        TileStatus::None => {
            let sub = elide(ui, &lib::subtext(all, e), FontId::proportional(14.0), r.width());
            p.text(egui::pos2(r.left(), cover.bottom() + 28.0), egui::Align2::LEFT_TOP, sub, FontId::proportional(14.0), pal().dark);
        }
        TileStatus::Exporting(v) => {
            // x_small, then RMProgressBar under the label (baseMargin / 2 below it), outlineSize
            // * 3 high, as wide as the label row times the progress.
            let ic = status_rect(r);
            let st = egui::Stroke::new(1.5, pal().dark);
            let d = 4.0;
            p.line_segment([ic.center() - Vec2::splat(d), ic.center() + Vec2::splat(d)], st);
            p.line_segment([ic.center() + Vec2::new(-d, d), ic.center() + Vec2::new(d, -d)], st);
            let top = cover.bottom() + 6.0 + 20.0 + 4.0;
            let w = (r.width() - 11.0) * v.clamp(0.0, 1.0) as f32;
            p.rect_filled(egui::Rect::from_min_size(egui::pos2(r.left(), top), Vec2::new(w, 3.0)), 0.0, pal().dark);
        }
        TileStatus::Done => {
            let ic = status_rect(r);
            let st = egui::Stroke::new(1.5, pal().dark);
            let c = ic.center();
            p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(-1.5, 3.5)], st);
            p.line_segment([c + Vec2::new(-1.5, 3.5), c + Vec2::new(5.0, -4.0)], st);
        }
    }
}

/// The centred padlock on a locked document's tile (ContentEntriesGridItem.qml, iconSizeMedium,
/// gray1); drawn as shapes (looks only).
fn padlock(ui: &egui::Ui, c: egui::Pos2) {
    let p = ui.painter();
    let st = egui::Stroke::new(2.0, pal().dark);
    let body = egui::Rect::from_center_size(c + Vec2::new(0.0, 4.0), Vec2::new(20.0, 15.0));
    p.rect_stroke(body, 2.0, st, egui::StrokeKind::Middle);
    let r = 6.0;
    let top = body.top();
    p.line_segment([egui::pos2(c.x - r, top), egui::pos2(c.x - r, top - 5.0)], st);
    p.line_segment([egui::pos2(c.x + r, top), egui::pos2(c.x + r, top - 5.0)], st);
    let arc: Vec<egui::Pos2> = (0..=12).map(|i| {
        let a = std::f32::consts::PI * (i as f32 / 12.0);
        egui::pos2(c.x - r * a.cos(), top - 5.0 - r * a.sin())
    }).collect();
    p.add(egui::Shape::line(arc, st));
    p.circle_filled(body.center(), 1.8, pal().dark);
}

/// InactiveWarning on a tile (ContentEntriesGridItem.qml:302-315, document.md 5.4): a white
/// band inactiveWarningHeight (40) high along the cover's bottom, 4 narrower, with `Not
/// syncing` in gray1 left of a cloud icon 20 from the right, 14 apart. The app's
/// cloud_not_synced icon is drawn as a struck-through cloud outline (looks only).
fn inactive_warning(ui: &egui::Ui, cover: egui::Rect) {
    let p = ui.painter();
    let band = egui::Rect::from_min_max(egui::pos2(cover.left() + 2.0, cover.bottom() - 40.0), egui::pos2(cover.right(), cover.bottom()));
    p.rect_filled(band, 0.0, Color32::WHITE);
    let icon = egui::pos2(band.right() - 20.0 - 8.0, band.center().y - 4.0 + 1.0);
    // A cloud outline (three bumps on a flat base) with a slash through it.
    let st = egui::Stroke::new(1.3, super::palette::LIGHT.dark);
    p.circle_stroke(icon + Vec2::new(-3.5, 1.0), 3.5, st);
    p.circle_stroke(icon + Vec2::new(1.0, -1.5), 4.5, st);
    p.circle_stroke(icon + Vec2::new(5.0, 1.5), 3.0, st);
    p.line_segment([icon + Vec2::new(-7.0, 4.5), icon + Vec2::new(8.0, 4.5)], st);
    p.line_segment([icon + Vec2::new(-7.0, 7.0), icon + Vec2::new(8.0, -7.0)], egui::Stroke::new(1.5, super::palette::LIGHT.dark));
    p.text(egui::pos2(icon.x - 8.0 - 14.0, band.center().y), egui::Align2::RIGHT_CENTER, "Not syncing", FontId::proportional(13.0), super::palette::LIGHT.dark);
}

/// Elides at the end (the app elides names in the middle; looks only).
fn elide(ui: &egui::Ui, s: &str, font: FontId, width: f32) -> String {
    let fits = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.into(), font.clone(), pal().dark).size().x) <= width;
    if fits(s) {
        return s.into();
    }
    let mut t: String = s.into();
    while !t.is_empty() && !fits(&format!("{t}\u{2026}")) {
        t.pop();
    }
    format!("{t}\u{2026}")
}

/// SidebarItem: idle none, hover, pressed, selected fills (ark.md 4.13). Returns clicked.
fn sidebar_item(ui: &mut egui::Ui, icon: &str, label: &str, highlighted: bool, width: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ITEM_HEIGHT), Sense::click());
    // State order active, hover, selected (ark.md 3.1): hover shows even when highlighted.
    let fill = if resp.is_pointer_button_down_on() {
        Some(pal().item_down)
    } else if resp.hovered() {
        Some(pal().item_hover)
    } else if highlighted {
        Some(pal().item_selected)
    } else {
        None
    };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, 0.0, f);
    }
    let colour = if fill.is_some() { pal().dark } else { pal().item_text };
    // The icon, 24 square after the 24 left padding, in the label's colour (ark.md 4.13);
    // read from the app's resources, so without them the space stays empty.
    if let Some(t) = super::icons::ark(ui.ctx(), icon, 24.0, colour) {
        let r = egui::Rect::from_min_size(egui::pos2(rect.left() + 24.0, rect.center().y - 12.0), Vec2::splat(24.0));
        ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    }
    ui.painter().text(
        egui::pos2(rect.left() + 24.0 + 24.0 + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(16.0),
        colour,
    );
    resp.clicked()
}

/// DocumentDropOverlay's icon (DocumentDropOverlay.qml update()).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropIcon {
    Warning,
    Move,
    Trash,
    Upload,
}

/// DocumentDropOverlay's texts (update(), main.md 9.8).
#[derive(Debug, Clone, PartialEq, Eq)]
struct OverlayTexts {
    icon: DropIcon,
    main: String,
    secondary: &'static str,
    /// canceltext, shown while the format is supported.
    cancel: bool,
}

/// update(): `supported` is dropManager.supportedFormat(), `internal` a drag from the grid
/// (dragData), `same` inSameFolder (the overlay holds an internal drag whose parent is the
/// current folder), `target` and `name` dropData's targetId and targetName.
fn overlay_texts(supported: bool, internal: bool, same: bool, target: Option<&str>, name: &str) -> OverlayTexts {
    const FORMATS: &str = "PDF, EPUB, and RMDOC files are supported";
    if !supported {
        return OverlayTexts { icon: DropIcon::Warning, main: "File format is not supported".into(), secondary: FORMATS, cancel: false };
    }
    if internal {
        let icon = if target == Some(TRASH_ID) { DropIcon::Trash } else { DropIcon::Move };
        let main = if same { "Drop into a folder to move".into() } else { format!("Drop to move file to {name}") };
        return OverlayTexts { icon, main, secondary: "", cancel: true };
    }
    // `dropData.targetId` is falsy for the root ("") and in the Trash (undefined).
    let main = match target {
        Some(t) if !t.is_empty() => format!("Drop file to upload to {name}"),
        _ => "Drop file to upload to your reMarkable".into(),
    };
    OverlayTexts { icon: DropIcon::Upload, main, secondary: FORMATS, cancel: true }
}

/// The overlay over the grid: DropAreaBackground (Colors.dark) at 0.88, a 32 px icon
/// 2 x contentMargin above the main text (Title Large, 28 px, centred in the area and wrapped
/// to its width less 50), the secondary text baseMargin below it (fontSizeLarge), and the
/// cancel text 2 x contentMargin above the bottom (fontSizeMedium), all in Colors.light. The
/// 100 ms opacity fade is not drawn.
fn drop_overlay(ui: &egui::Ui, r: egui::Rect, t: &OverlayTexts) {
    use egui::{Align2, FontId, Stroke, pos2};
    let pal = pal();
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("drop-overlay")));
    painter.rect_filled(r, 0.0, pal.dark.gamma_multiply(0.88));
    let mut job = egui::text::LayoutJob::simple(t.main.clone(), FontId::proportional(28.0), pal.light, (r.width() - 50.0).max(10.0));
    job.halign = egui::Align::Center;
    let galley = painter.layout_job(job);
    let main = egui::Rect::from_center_size(r.center(), galley.size());
    painter.galley(pos2(r.center().x, main.top()), galley, pal.light);
    let c = pos2(r.center().x, main.top() - 32.0 - 16.0);
    let st = Stroke::new(2.0, pal.light);
    match t.icon {
        DropIcon::Warning => {
            painter.circle_stroke(c, 14.0, st);
            painter.line_segment([c + Vec2::new(0.0, -7.0), c + Vec2::new(0.0, 3.0)], st);
            painter.circle_filled(c + Vec2::new(0.0, 8.0), 1.5, pal.light);
        }
        DropIcon::Move => {
            painter.line_segment([c + Vec2::new(-12.0, 0.0), c + Vec2::new(12.0, 0.0)], st);
            painter.line_segment([c + Vec2::new(5.0, -7.0), c + Vec2::new(12.0, 0.0)], st);
            painter.line_segment([c + Vec2::new(5.0, 7.0), c + Vec2::new(12.0, 0.0)], st);
        }
        DropIcon::Trash => {
            painter.rect_stroke(egui::Rect::from_min_max(c + Vec2::new(-9.0, -8.0), c + Vec2::new(9.0, 13.0)), 1.0, st, egui::StrokeKind::Middle);
            painter.line_segment([c + Vec2::new(-13.0, -8.0), c + Vec2::new(13.0, -8.0)], st);
            painter.line_segment([c + Vec2::new(-4.0, -13.0), c + Vec2::new(4.0, -13.0)], st);
        }
        DropIcon::Upload => {
            painter.circle_stroke(c + Vec2::new(-4.0, 0.0), 8.0, st);
            painter.circle_stroke(c + Vec2::new(6.0, 2.0), 7.0, st);
            painter.line_segment([c + Vec2::new(0.0, -3.0), c + Vec2::new(0.0, 12.0)], st);
            painter.line_segment([c + Vec2::new(-4.0, 1.0), c + Vec2::new(0.0, -3.0)], st);
            painter.line_segment([c + Vec2::new(4.0, 1.0), c + Vec2::new(0.0, -3.0)], st);
        }
    }
    if !t.secondary.is_empty() {
        painter.text(pos2(r.center().x, main.bottom() + 8.0), Align2::CENTER_TOP, t.secondary, FontId::proportional(16.0), pal.light);
    }
    if t.cancel {
        painter.text(pos2(r.center().x, r.bottom() - 32.0), Align2::CENTER_BOTTOM, "Drag files out of window to cancel", FontId::proportional(14.0), pal.light);
    }
}


/// ArkControls.ActionBar.ActionButton (ark controls/ActionBar.qml, tokens ActionBar.primary.
/// item.actionButton): the icon, 24 square, over its label (label.sm_strong, 12 px bold) 4 apart,
/// with 16 px side and 4 px vertical padding, radius 2, the hover and active fills; without an
/// icon (ActionBar.Button, Cancel) the label alone, larger. Clicked.
fn action_bar_button(ui: &mut egui::Ui, icon: Option<&str>, label: &str) -> bool {
    let font = if icon.is_some() { FontId::new(12.0, egui::FontFamily::Proportional) } else { FontId::proportional(16.0) };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, pal().action_bar_text);
    let content = match icon {
        Some(_) => Vec2::new(galley.size().x.max(24.0), 24.0 + 4.0 + galley.size().y),
        None => galley.size(),
    };
    let pad = if icon.is_some() { Vec2::new(16.0, 4.0) } else { Vec2::new(24.0, 8.0) };
    let (rect, resp) = ui.allocate_exact_size(content + pad * 2.0, egui::Sense::click());
    let fill = if resp.is_pointer_button_down_on() {
        Some(pal().action_bar_down)
    } else if resp.hovered() {
        Some(pal().action_bar_hover)
    } else {
        None
    };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, 2.0, f);
    }
    let colour = if fill.is_some() { pal().action_bar_text_strong } else { pal().action_bar_text };
    match icon {
        Some(icon) => {
            let top = rect.center().y - content.y / 2.0;
            super::icons::paint(ui, icon, egui::pos2(rect.center().x, top + 12.0), 24.0, colour);
            ui.painter().galley(egui::pos2(rect.center().x - galley.size().x / 2.0, top + 28.0), galley, colour);
        }
        None => {
            ui.painter().galley(rect.center() - galley.size() / 2.0, galley, colour);
        }
    }
    resp.clicked()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_covers_the_location_and_opens_results_in_place() {
        use crate::library::{FileType, Kind};
        let e = |id: &str, name: &str, kind, parent: &str| Entry {
            id: id.into(), name: name.into(), kind, file_type: FileType::Notebook, parent: parent.into(), pinned: false,
            page_count: 1, last_opened_page: 0, current_page: 0, last_modified: 0, created: 0, last_opened: 0, size_bytes: 0, tags: Vec::new(), page_tags: Vec::new(), page_ids: Vec::new(), index_thumbnails: true, cover_page_number: -1, locked_by_password: false,
        };
        let all = vec![
            e("d", "Drafts", Kind::Collection, ""),
            e("n1", "Meeting notes", Kind::Document, "d"),
            e("n2", "notes 2", Kind::Document, ""),
            e("t", "Old notes", Kind::Document, TRASH_ID),
        ];
        let mut l = Library::default();
        l.navigate_to("d");
        l.show_search();
        l.search_text = "NOTES".into();
        let (f, d) = l.search_results(&all);
        let ids = |v: Vec<&Entry>| v.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        assert!(f.is_empty());
        assert_eq!(ids(d), ["n1", "n2"], "whole My files from inside a folder, A-Z, trash left out");
        l.search_text = "draft".into();
        assert_eq!(ids(l.search_results(&all).0), ["d"]);
        let n1 = all[1].clone();
        l.activate_result(&n1);
        assert!(!l.search_visible && l.search_text.is_empty());
        assert_eq!((l.dir.as_str(), l.selection.clone()), ("d", vec!["n1".to_string()]), "its folder, selected");
    }

    #[test]
    fn drags_start_only_in_my_files_outside_the_trash() {
        let mut l = Library { selection: vec!["a".into(), "b".into()], ..Library::default() };
        l.start_drag("b".into());
        assert_eq!(l.drag, Some(vec!["a".to_string(), "b".to_string()]), "a selected tile drags the selection");
        l.drag = None;
        l.start_drag("c".into());
        assert_eq!(l.drag, Some(vec!["c".to_string()]), "an unselected tile is selected first");
        l.drag = None;
        l.set_top_level(Filter::Pdfs, "");
        l.start_drag("c".into());
        assert_eq!(l.drag, None, "filtered views do not drag");
        l.set_top_level(Filter::Documents, TRASH_ID);
        l.start_drag("c".into());
        assert_eq!(l.drag, None, "nor the Trash");
    }

    #[test]
    fn the_drop_overlay_says_what_a_drop_will_do() {
        let t = |s, i, same, target: Option<&str>, name: &str| {
            let o = overlay_texts(s, i, same, target, name);
            (o.icon, o.main, o.secondary, o.cancel)
        };
        let formats = "PDF, EPUB, and RMDOC files are supported";
        assert_eq!(t(false, false, false, Some("f"), "F"), (DropIcon::Warning, "File format is not supported".into(), formats, false));
        assert_eq!(t(true, true, true, Some(""), "My files"), (DropIcon::Move, "Drop into a folder to move".into(), "", true));
        assert_eq!(t(true, true, false, Some("f"), "Drafts"), (DropIcon::Move, "Drop to move file to Drafts".into(), "", true));
        assert_eq!(t(true, true, false, Some(TRASH_ID), "Trash"), (DropIcon::Trash, "Drop to move file to Trash".into(), "", true));
        assert_eq!(t(true, false, false, Some(""), "My files"), (DropIcon::Upload, "Drop file to upload to your reMarkable".into(), formats, true));
        assert_eq!(t(true, false, false, None, "My files"), (DropIcon::Upload, "Drop file to upload to your reMarkable".into(), formats, true), "in the Trash");
        assert_eq!(t(true, false, false, Some("f"), "Drafts"), (DropIcon::Upload, "Drop file to upload to Drafts".into(), formats, true));
    }

    /// One frame of drag_frame with the pointer at `at` and the button `down`.
    fn drag_step(ctx: &egui::Context, l: &mut Library, all: &[Entry], time: f64, at: egui::Pos2, down: bool) -> Vec<Out> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1000.0, 800.0))),
            time: Some(time),
            events: vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() },
            ],
            ..Default::default()
        };
        let mut out = Vec::new();
        ctx.run_ui(input, |ui| l.drag_frame(ui, all, &mut out)).textures_delta.clear();
        out
    }

    /// A double click opens the tile clicked, selected before or not: Steven saw an already
    /// selected document only unselect, because rmclient opened "the one selected" after the
    /// first click had cleared it.
    #[test]
    fn a_double_click_opens_its_tile_whatever_was_selected() {
        let pair = |l: &mut Library| {
            l.click("a".into(), false);
            l.double_click("a".into())
        };
        let mut l = Library { selection: vec!["a".into()], ..Default::default() };
        assert_eq!(pair(&mut l), Out::OpenEntry("a".into()));
        assert_eq!(l.selection, vec!["a".to_string()], "the two selectEntry calls cancel out");
        let mut l = Library { selection: vec!["a".into(), "b".into()], ..Default::default() };
        assert_eq!(pair(&mut l), Out::OpenEntry("a".into()));
        let mut l = Library::default();
        assert_eq!(pair(&mut l), Out::OpenEntry("a".into()));
        assert!(l.selection.is_empty(), "as the app: selected by the first click, cleared by the second");
        // A single click on the one selected tile still unselects it.
        let mut l = Library { selection: vec!["a".into()], ..Default::default() };
        l.click("a".into(), false);
        assert!(l.selection.is_empty());
    }

    #[test]
    fn drags_open_folders_blink_scroll_and_drop_into_the_current_folder() {
        use crate::library::{FileType, Kind};
        let e = |id: &str, name: &str, kind, parent: &str| Entry {
            id: id.into(), name: name.into(), kind, file_type: FileType::Notebook, parent: parent.into(), pinned: false,
            page_count: 1, last_opened_page: 0, current_page: 0, last_modified: 0, created: 0, last_opened: 0, size_bytes: 0, tags: Vec::new(), page_tags: Vec::new(), page_ids: Vec::new(), index_thumbnails: true, cover_page_number: -1, locked_by_password: false,
        };
        let all = vec![e("f", "Drafts", Kind::Collection, ""), e("a", "Note", Kind::Document, "")];
        let ctx = egui::Context::default();
        let folder = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), Vec2::new(200.0, 60.0));
        let start = |l: &mut Library| {
            l.selection = vec!["a".into()];
            l.drag = Some(vec!["a".into()]);
            l.grid_rect = Some(egui::Rect::from_min_max(egui::pos2(0.0, 50.0), egui::pos2(1000.0, 800.0)));
            l.drop_targets = vec![("f".into(), folder)];
        };
        let empty = egui::pos2(600.0, 400.0);

        // Dropped where it came from: selection cleared, no move.
        let mut l = Library::default();
        start(&mut l);
        assert!(drag_step(&ctx, &mut l, &all, 0.0, empty, true).is_empty());
        assert!(drag_step(&ctx, &mut l, &all, 0.1, empty, false).is_empty(), "the same folder: importFromUrls with no urls");
        assert!(l.drag.is_none() && l.selection.is_empty());

        // Onto a folder tile: the move, and the folder blinks [1, 0] for 250 ms.
        let mut l = Library::default();
        start(&mut l);
        drag_step(&ctx, &mut l, &all, 0.0, folder.center(), true);
        let out = drag_step(&ctx, &mut l, &all, 0.2, folder.center(), false);
        assert!(matches!(&out[..], [Out::Move(ids, t)] if ids == &["a"] && t == "f"));
        assert!(matches!(&l.blink, Some((f, t)) if f == "f" && (t - 0.45).abs() < 1e-9));

        // Hovered 1500 ms (autoOpenDelay): the blink [1], then the folder opens 250 ms later;
        // a drop on its empty grid moves into it.
        let mut l = Library::default();
        start(&mut l);
        drag_step(&ctx, &mut l, &all, 0.0, folder.center(), true);
        drag_step(&ctx, &mut l, &all, 1.4, folder.center(), true);
        assert!(l.open_after_blink.is_none());
        drag_step(&ctx, &mut l, &all, 1.5, folder.center(), true);
        assert_eq!((l.blink.clone(), l.open_after_blink.clone()), (Some(("f".into(), 1.75)), Some(("f".into(), 1.75))));
        drag_step(&ctx, &mut l, &all, 1.6, empty, true);
        assert_eq!(l.dir, "", "not before the blink ends");
        drag_step(&ctx, &mut l, &all, 1.8, empty, true);
        assert_eq!(l.dir, "f");
        l.drop_targets.clear();
        let out = drag_step(&ctx, &mut l, &all, 1.9, empty, false);
        assert!(matches!(&out[..], [Out::Move(ids, t)] if ids == &["a"] && t == "f"), "{out:?}");

        // Leaving the folder before 1500 ms restarts the timer.
        let mut l = Library::default();
        start(&mut l);
        drag_step(&ctx, &mut l, &all, 0.0, folder.center(), true);
        drag_step(&ctx, &mut l, &all, 1.0, empty, true);
        drag_step(&ctx, &mut l, &all, 1.2, folder.center(), true);
        drag_step(&ctx, &mut l, &all, 2.0, folder.center(), true);
        assert!(l.open_after_blink.is_none());

        // The strips: 25 px at the grid's edges while it can scroll that way; a drop on one
        // does nothing.
        let mut l = Library::default();
        start(&mut l);
        drag_step(&ctx, &mut l, &all, 0.0, egui::pos2(600.0, 60.0), true);
        drag_step(&ctx, &mut l, &all, 0.05, egui::pos2(600.0, 60.0), true);
        assert_eq!(l.auto_scroll, 0.0, "at the beginning: no top strip");
        l.grid_room = (true, true);
        drag_step(&ctx, &mut l, &all, 0.1, egui::pos2(600.0, 60.0), true);
        assert!((l.auto_scroll - 62.5).abs() < 0.01, "1250 px/s up: {}", l.auto_scroll);
        drag_step(&ctx, &mut l, &all, 0.15, egui::pos2(600.0, 790.0), true);
        assert!(l.auto_scroll < 0.0);
        assert!(drag_step(&ctx, &mut l, &all, 0.2, egui::pos2(600.0, 790.0), false).is_empty());
        assert_eq!(l.selection, ["a"], "no drop area held it");
    }

    #[test]
    fn sync_bar_timers() {
        use crate::engine::SyncState::*;
        use crate::sync::Counts;
        let text = |l: &Library, t: f64| l.sync_bar(t).map(|(s, _)| s);
        let mut l = Library::default();
        l.sync_status(Syncing, 0.0);
        assert_eq!(text(&l, 25.0), None, "no state, no progress yet: nothing");
        l.sync_status(Progress(Counts { scheduled: 1, ..Default::default() }), 1.0);
        assert_eq!(text(&l, 19.0), None, "progress waits 20 s");
        assert_eq!(text(&l, 20.0).as_deref(), Some("Syncing"), "scheduled <= 1: the bare state");
        l.sync_status(Progress(Counts { transferred: 3, scheduled: 5, throttled: false, progress: 0.4 }), 21.0);
        assert_eq!(l.sync_bar(21.0), Some(("Syncing (3 of 5)".to_owned(), Some(0.4))));
        l.sync_status(Progress(Counts { transferred: 8, scheduled: 11, throttled: true, progress: 0.7 }), 22.0);
        assert_eq!(text(&l, 22.0).as_deref(), Some("Syncing (throttled) (8 of 11)"));
        l.sync_status(Done, 25.0);
        assert_eq!(text(&l, 27.0).as_deref(), Some("Sync completed"));
        assert_eq!(text(&l, 28.5), None, "for 3 s");
        l.sync_status(Syncing, 30.0);
        l.sync_status(Progress(Counts { scheduled: 2, transferred: 2, progress: 1.0, ..Default::default() }), 31.0);
        l.sync_status(Done, 35.0);
        assert_eq!(text(&l, 36.0), None, "a short run shows nothing");
        l.sync_status(Syncing, 40.0);
        l.sync_status(Progress(Counts::default()), 41.0);
        l.sync_status(Done, 70.0);
        assert_eq!(text(&l, 71.0), None, "progress 0: no message");
        l.sync_status(Syncing, 80.0);
        l.sync_status(Progress(Counts { progress: 0.5, ..Default::default() }), 81.0);
        l.sync_status(Failed { status: 3, detail: String::new() }, 110.0);
        assert_eq!(text(&l, 111.0), None, "a failed run: no message");
    }

    #[test]
    fn arrows_follow_the_grid_layout() {
        // Two folder rows of 3 (wide tiles), then files in rows of 4.
        let g = GridLayout { folders: 5, files: 6, fcols: 3, fw: 200.0, cols: 4, tw: 150.0 };
        assert_eq!(g.step(0, -1, 0, false), Nav::Out, "left of the first column: sidebar");
        assert_eq!(g.step(3, -1, 0, true), Nav::To(2), "Shift wraps to the row above");
        assert_eq!(g.step(2, 1, 0, false), Nav::To(3), "right wraps to the next row");
        assert_eq!(g.step(4, 1, 0, false), Nav::To(5), "from the last folder into the files");
        assert_eq!(g.step(1, 0, -1, false), Nav::Out, "up past the top: header");
        assert_eq!(g.step(1, 0, 1, false), Nav::To(4));
        assert_eq!(g.step(2, 0, 1, false), Nav::Stay, "no folder under the probe in the row below");
        assert_eq!(g.step(4, 0, 1, false), Nav::To(7), "folder centre 300 px -> file column 2");
        assert_eq!(g.step(5, 0, -1, false), Nav::To(3), "file column 0 up into the last folder row");
        assert_eq!(g.step(8, 0, -1, false), Nav::Stay, "x 525 has no folder in the last row");
        assert_eq!(g.step(10, 0, 1, false), Nav::Stay);
        assert_eq!(g.step(10, 1, 0, false), Nav::Stay);
    }

    #[test]
    fn shift_selects_a_range_around_the_anchor() {
        let items: Vec<String> = ["f", "a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        let mut l = Library::default();
        l.select_range(&items, "b".into());
        assert_eq!(l.selection, ["b"], "nothing selected: just this one");
        l.select_range(&items, "d".into());
        assert_eq!(l.selection, ["b", "c", "d"], "anchor first");
        l.select_range(&items, "a".into());
        assert_eq!(l.selection, ["b", "a"], "the old run next to the anchor goes");
        l.click("e".into(), true);
        assert_eq!(l.selection, ["b", "a", "e"]);
        l.select_range(&items, "c".into());
        assert_eq!(l.selection, ["b", "a", "e", "c", "d"], "a Ctrl select moves the anchor; the rest stays");
    }

    #[test]
    fn zoom_stops_at_two_and_sixteen_columns() {
        // 1260 px: round(7) - 1 = 6 columns.
        assert!(zoom_allowed(1260.0, 1.0, 2.0));
        assert!(!zoom_allowed(1260.0, 5.0, 6.0), "already 2 columns");
        assert!(zoom_allowed(1260.0, 5.0, 4.0));
        assert!(!zoom_allowed(4000.0, 6.0, 5.0), "already 16 columns");
        assert!(!zoom_allowed(1260.0, 1.0, 1.0));
    }

    #[test]
    fn highlight_rules() {
        let mut l = Library::default();
        assert!(l.highlighted(Slot::MyFiles, false));
        assert!(!l.highlighted(Slot::MyFiles, true) && l.highlighted(Slot::Settings, true));
        l.set_top_level(Filter::Documents, TRASH_ID);
        assert!(l.highlighted(Slot::Trash, false) && !l.highlighted(Slot::MyFiles, false));
        l.set_top_level(Filter::Favorites, "");
        assert!(l.highlighted(Slot::Favorites, false) && !l.highlighted(Slot::MyFiles, false));
    }

    #[test]
    fn empty_views_per_filter() {
        let mut l = Library::default();
        assert!(l.empty_view().is_none(), "My files shows nothing when empty");
        l.set_top_level(Filter::Tags, "");
        assert!(l.empty_view().is_none());
        l.set_top_level(Filter::Pdfs, "");
        assert_eq!(l.empty_view().unwrap().0, "Create a reading list");
        l.set_top_level(Filter::Documents, TRASH_ID);
        assert_eq!(l.empty_view().unwrap().0, "Clear out the clutter");
        assert_eq!(l.location_name(), "Trash");
    }

    #[test]
    fn models_per_filter() {
        use crate::library::{FileType, Kind};
        let e = |id: &str, kind, ft, parent: &str, pinned| Entry {
            id: id.into(), name: id.into(), kind, file_type: ft, parent: parent.into(), pinned,
            page_count: 1, last_opened_page: 0, current_page: 0, last_modified: 0, created: 0, last_opened: 0, size_bytes: 0, tags: Vec::new(), page_tags: Vec::new(), page_ids: Vec::new(), index_thumbnails: true, cover_page_number: -1, locked_by_password: false,
        };
        let all = vec![
            e("dir", Kind::Collection, FileType::Undefined, "", true),
            e("pdf", Kind::Document, FileType::Pdf, "dir", true),
            e("nb", Kind::Document, FileType::Notebook, "", false),
            e("old", Kind::Document, FileType::Notebook, TRASH_ID, false),
        ];
        let ids = |(f, d): (Vec<&Entry>, Vec<&Entry>)| (f.iter().map(|e| e.id.clone()).collect::<Vec<_>>(), d.iter().map(|e| e.id.clone()).collect::<Vec<_>>());
        let mut l = Library::default();
        assert_eq!(ids(l.view(&all)), (vec!["dir".into()], vec!["nb".into()]));
        l.enter(&all[0]);
        l.update_path(&all);
        assert_eq!((l.dir.as_str(), l.path.len()), ("dir", 1));
        assert_eq!(ids(l.view(&all)), (vec![], vec!["pdf".into()]));
        l.set_top_level(Filter::Pdfs, "");
        assert_eq!(ids(l.view(&all)), (vec![], vec!["pdf".into()]), "no folders, PDFs from every folder");
        l.set_top_level(Filter::Favorites, "");
        assert_eq!(ids(l.view(&all)), (vec!["dir".into()], vec!["pdf".into()]));
        l.set_top_level(Filter::Documents, TRASH_ID);
        assert_eq!(ids(l.view(&all)), (vec![], vec!["old".into()]));
        l.click("old".into(), false);
        l.click("old".into(), false);
        assert!(l.selection.is_empty(), "a second click on the only selected tile deselects");
    }

    #[test]
    fn path_from_parents() {
        use crate::library::{FileType, Kind};
        let dir = |id: &str, parent: &str, pinned| Entry {
            id: id.into(), name: id.to_uppercase(), kind: Kind::Collection, file_type: FileType::Undefined,
            parent: parent.into(), pinned, page_count: 0, last_opened_page: 0, current_page: 0, last_modified: 0, created: 0, last_opened: 0, size_bytes: 0, tags: Vec::new(), page_tags: Vec::new(), page_ids: Vec::new(), index_thumbnails: true, cover_page_number: -1, locked_by_password: false,
        };
        let mut all = vec![dir("a", "", false), dir("b", "a", true), dir("t", TRASH_ID, false)];
        let mut l = Library::default();
        // From Favorites into a nested folder: the whole chain shows.
        l.set_top_level(Filter::Favorites, "");
        l.enter(&all[1].clone());
        l.update_path(&all);
        assert_eq!(l.path, vec![("a".into(), "A".into()), ("b".into(), "B".into())]);
        // Renamed by sync: the crumb follows.
        all[0].name = "Renamed".into();
        l.update_path(&all);
        assert_eq!(l.path[0].1, "Renamed");
        l.navigate_up(&all);
        assert_eq!(l.dir, "a");
        // A folder inside Trash stays in Trash, and up goes back to Trash.
        l.set_top_level(Filter::Documents, TRASH_ID);
        l.enter(&all[2].clone());
        l.update_path(&all);
        assert!(l.in_trash());
        assert_eq!(l.location_name(), "Trash");
        l.navigate_up(&all);
        assert_eq!(l.dir, TRASH_ID);
        // A parent cycle ends.
        let cyc = vec![dir("x", "y", false), dir("y", "x", false)];
        l.dir = "x".into();
        l.update_path(&cyc);
        assert!(l.path.len() <= 3);
    }
}
