//! The library screen (desktop Navigator: qml/client/Sidebar.qml, desktop/navigator/*.qml;
//! docs/app/main.md section 9, library.md): sidebar, navigation bar, breadcrumbs, the folder
//! rows and document grid of the synced library, and the empty view. Thumbnails come with the
//! document viewer (stage 3); tiles show a blank cover until then.

use eframe::egui::{self, Color32, FontId, RichText, Sense, Vec2};

use super::actions::{self, A, Ctx, Filter};
use crate::library::{self as lib, Entry, filter as fb};
use super::{DARK, LIGHT};

/// Library.trashId (library.md: the literal "trash").
pub const TRASH_ID: &str = "trash";

const SIDEBAR_FILL: Color32 = LIGHT;
const DIVIDER: Color32 = Color32::from_rgb(0xd2, 0xca, 0xbc);
const ITEM_HOVER: Color32 = Color32::from_rgb(0xe7, 0xe1, 0xd5);
const ITEM_DOWN: Color32 = Color32::from_rgb(0xd9, 0xd2, 0xc4);
const ITEM_SELECTED: Color32 = Color32::from_rgb(0xe0, 0xda, 0xcc);
const ITEM_TEXT: Color32 = Color32::from_rgb(0x2c, 0x28, 0x26);
/// SidebarItem: 24 padding + (24 icon or 16 px label over an empty 18 px description) + 24
/// (ark.md 4.13; the empty description line is inferred, ark.md open question).
const ITEM_HEIGHT: f32 = 90.0;
/// navigationHeaderBarHeight 128 x 0.5.
const HEADER_HEIGHT: f32 = 64.0;

/// Navigator state: entryModel's filter and folder, the selection, search.
pub struct Library {
    pub filter: Filter,
    /// entryModel.currentDirectoryId; rootDirectoryId is the same except inside folders.
    pub dir: String,
    /// pathIds and pathNames below the root crumb, rebuilt from the entries every frame
    /// (updatePath FUN_140bbec20).
    pub path: Vec<(String, String)>,
    /// The walk up from `dir` ended at the trash collection.
    under_trash: bool,
    pub selection: Vec<String>,
    pub search_visible: bool,
    pub grid_zoom: f32,
}

impl Default for Library {
    fn default() -> Self {
        Self { filter: Filter::Documents, dir: String::new(), path: Vec::new(), under_trash: false, selection: Vec::new(), search_visible: false, grid_zoom: 1.0 }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Action(A),
    OpenSettings,
    /// setTopLevel: hide the settings panel and the document.
    TopLevel,
    /// Double-click on a document: openEntry (the viewer is stage 3).
    Open,
}

/// Tile sizes (library.md 3.2).
const GRID_ITEM: f32 = 180.0;
const BOTTOM: f32 = 48.0;
const FOLDER_H: f32 = 56.0;
const FOLDER_W: f32 = 163.0;
const GRAY3: Color32 = Color32::from_rgb(0xe0, 0xda, 0xcc);
const GRAY4: Color32 = Color32::from_rgb(0xec, 0xe6, 0xda);
const GRAY1: Color32 = Color32::from_rgb(0x37, 0x32, 0x2f);

impl Library {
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
        let folders = if c == 0 { Vec::new() } else { lib::view(all, &self.dir, c, ignore) };
        (folders, lib::view(all, &self.dir, f, ignore))
    }

    /// LibraryNavigator::navigateTo for a collection: into the folder, path extended.
    fn enter(&mut self, e: &Entry) {
        self.selection.clear();
        self.filter = Filter::Documents;
        self.dir = e.id.clone();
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
        let font = FontId::proportional(16.0);
        let slots = [Slot::MyFiles, Slot::Notebooks, Slot::Pdfs, Slot::Ebooks, Slot::Favorites, Slot::Tags, Slot::Trash, Slot::Settings];
        let widest = slots
            .iter()
            .map(|s| ui.fonts_mut(|f| f.layout_no_wrap(s.label().into(), font.clone(), DARK).size().x))
            .fold(0.0, f32::max);
        let width = (24.0 + 24.0 + 8.0 + widest + 48.0).ceil();

        egui::Panel::left("sidebar")
            .exact_size(width)
            .resizable(false)
            .frame(egui::Frame::new().fill(SIDEBAR_FILL).stroke(egui::Stroke::new(1.0, DIVIDER)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let mut click = |ui: &mut egui::Ui, s: Slot, out: &mut Vec<Out>| {
                        if sidebar_item(ui, s.label(), self.highlighted(s, settings_open), width) {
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
                    ui.add_space(8.0);
                    ui.label(RichText::new("Filters").size(12.0).color(DARK));
                    ui.add_space(4.0);
                    for s in [Slot::Notebooks, Slot::Pdfs, Slot::Ebooks, Slot::Favorites, Slot::Tags] {
                        click(ui, s, &mut out);
                    }
                    let left = ui.available_height() - 2.0 * ITEM_HEIGHT;
                    if left > 0.0 {
                        ui.add_space(left);
                    }
                    click(ui, Slot::Trash, &mut out);
                    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0, DIVIDER));
                    click(ui, Slot::Settings, &mut out);
                });
            });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(LIGHT)).show(ui, |ui| {
            if let Some(draw) = settings {
                draw(ui);
                return;
            }
            // ActionHeader: the NavigationBar (no selection yet, so the ActionBar never shows).
            ui.horizontal(|ui| {
                ui.set_height(HEADER_HEIGHT);
                if !self.path.is_empty() && ui.button("Back").clicked() {
                    self.navigate_up(entries);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(16.0);
                    // Search: no selection and the Tags view hidden.
                    if self.selection.is_empty() && self.filter != Filter::Tags && ui.button("\u{1f50d}").clicked() {
                        self.search_visible = true;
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
            ui.add_space(10.0);
            // ContentEntriesHeader: breadcrumbs (the sort button hides while the view is empty).
            ui.horizontal(|ui| {
                ui.set_height(HEADER_HEIGHT);
                ui.add_space(8.0);
                let mut crumbs = vec![(String::new(), self.location_name().to_string())];
                crumbs.extend(self.path.iter().cloned());
                let last = crumbs.len() - 1;
                for (i, (id, name)) in crumbs.iter().enumerate() {
                    let size = if i == 0 { 20.0 } else { 16.0 };
                    let label = egui::Label::new(RichText::new(name).size(size).color(DARK)).sense(if i < last { Sense::click() } else { Sense::hover() });
                    if ui.add(label).clicked() {
                        self.selection.clear();
                        self.dir = if i == 0 { if self.in_trash() { TRASH_ID.into() } else { String::new() } } else { id.clone() };
                    }
                    if i < last {
                        ui.label(RichText::new("\u{203a}").size(16.0).color(DARK));
                    }
                }
            });
            let (folders, files) = self.view(entries);
            if !folders.is_empty() || !files.is_empty() {
                self.grid(ui, entries, &folders, &files, &mut out);
            } else if let Some((title, desc)) = self.empty_view() {
                let r = ui.available_rect_before_wrap();
                let w = (r.width() - 2.0 * 112.0).max(100.0);
                let inner = egui::Rect::from_center_size(r.center(), Vec2::new(w, 160.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(title).size(20.0).color(DARK));
                        ui.add_space(16.0);
                        ui.label(RichText::new(desc).size(16.0).color(DARK));
                    });
                });
            }
        });
        out
    }
}

impl Library {
    /// GridViewHeader folder rows over the EntryGridView files (library.md 3, 4).
    fn grid(&mut self, ui: &mut egui::Ui, all: &[Entry], folders: &[&Entry], files: &[&Entry], out: &mut Vec<Out>) {
        let margin = 21.0;
        let avail = ui.available_width() - 2.0 * margin - 1.0;
        let columns = ((avail / GRID_ITEM).round() - self.grid_zoom).clamp(2.0, 16.0);
        let tile_w = (avail / columns).floor();
        let tile_h = (tile_w * 1872.0 / 1404.0 + BOTTOM).round();
        let (fcols, fw) = if 123.0 < tile_w && tile_w < 326.0 {
            (columns, tile_w)
        } else {
            let n = ((ui.available_width() - 32.0) / FOLDER_W).floor().max(1.0);
            (n, (avail / n).floor())
        };
        let ctrl = ui.input(|i| i.modifiers.command);
        let mut clicked: Option<(String, bool)> = None;
        let mut enter: Option<Entry> = None;
        let selection = self.selection.clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let left = ui.cursor().left() + margin;
            let mut row = |ui: &mut egui::Ui, items: &[&Entry], cols: f32, w: f32, h: f32, folder: bool| {
                for chunk in items.chunks(cols as usize) {
                    let top = ui.cursor().top();
                    for (i, e) in chunk.iter().enumerate() {
                        let rect = egui::Rect::from_min_size(egui::pos2(left + i as f32 * w, top), Vec2::new(w, h));
                        let resp = ui.interact(rect, ui.scope_id().with(&e.id), Sense::click());
                        let selected = selection.contains(&e.id);
                        if folder {
                            folder_tile(ui, rect.shrink(8.0), e, selected, resp.hovered(), all);
                        } else {
                            document_tile(ui, rect.shrink(8.0), e, selected, resp.hovered(), all);
                        }
                        if resp.double_clicked() {
                            if folder {
                                enter = Some((*e).clone());
                            } else {
                                out.push(Out::Open);
                            }
                        } else if resp.clicked() {
                            clicked = Some((e.id.clone(), ctrl));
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
        if let Some(e) = enter {
            self.enter(&e);
        } else if let Some((id, ctrl)) = clicked {
            self.click(id, ctrl);
        }
    }

    /// selectEntry / Ctrl toggle (library.md 4.1).
    fn click(&mut self, id: String, ctrl: bool) {
        if ctrl {
            if let Some(i) = self.selection.iter().position(|s| *s == id) {
                self.selection.remove(i);
            } else {
                self.selection.push(id);
            }
        } else if self.selection.len() == 1 && self.selection[0] == id {
            self.selection.clear();
        } else {
            self.selection = vec![id];
        }
    }
}

fn folder_tile(ui: &egui::Ui, r: egui::Rect, e: &Entry, selected: bool, hovered: bool, all: &[Entry]) {
    let fill = if selected { DARK } else if hovered { GRAY3 } else { GRAY4 };
    let p = ui.painter();
    p.rect_filled(r, 2.0, fill);
    let text = if selected { LIGHT } else { GRAY1 };
    // folder_inverted when it has children and is not selected (4.2); drawn as filled/outline.
    let full = all.iter().any(|c| c.parent == e.id) && !selected;
    let icon = egui::Rect::from_center_size(egui::pos2(r.left() + 11.0 + 8.0, r.center().y), Vec2::new(16.0, 12.0));
    if full {
        p.rect_filled(icon, 1.0, text);
    } else {
        p.rect_stroke(icon, 1.0, egui::Stroke::new(1.5, text), egui::StrokeKind::Inside);
    }
    let name = elide(ui, &e.name, FontId::proportional(14.0), r.width() - 11.0 * 2.0 - 24.0);
    p.text(egui::pos2(r.left() + 11.0 + 24.0, r.center().y), egui::Align2::LEFT_CENTER, name, FontId::proportional(14.0), text);
    if e.pinned {
        p.text(egui::pos2(r.right() - 11.0, r.center().y), egui::Align2::RIGHT_CENTER, "\u{2605}", FontId::proportional(14.0), text);
    }
}

fn document_tile(ui: &egui::Ui, r: egui::Rect, e: &Entry, selected: bool, hovered: bool, all: &[Entry]) {
    let p = ui.painter();
    let cover = egui::Rect::from_min_max(r.min, egui::pos2(r.right(), r.bottom() - BOTTOM));
    if hovered {
        p.rect_filled(cover.translate(Vec2::new(0.0, 2.0)), 2.0, Color32::from_black_alpha(0x33));
    }
    p.rect_filled(cover, 2.0, Color32::WHITE);
    let edge = if selected { egui::Stroke::new(3.0, DARK) } else { egui::Stroke::new(1.0, GRAY3) };
    p.rect_stroke(cover, 2.0, edge, egui::StrokeKind::Inside);
    let name = elide(ui, &e.name, FontId::proportional(16.0), r.width() - if e.pinned { 20.0 } else { 0.0 });
    p.text(egui::pos2(r.left(), cover.bottom() + 6.0), egui::Align2::LEFT_TOP, name, FontId::proportional(16.0), DARK);
    if e.pinned {
        p.text(egui::pos2(r.right(), cover.bottom() + 6.0), egui::Align2::RIGHT_TOP, "\u{2605}", FontId::proportional(16.0), DARK);
    }
    let sub = elide(ui, &lib::subtext(all, e), FontId::proportional(14.0), r.width());
    p.text(egui::pos2(r.left(), cover.bottom() + 28.0), egui::Align2::LEFT_TOP, sub, FontId::proportional(14.0), GRAY1);
}

/// Elides at the end (the app elides names in the middle; looks only).
fn elide(ui: &egui::Ui, s: &str, font: FontId, width: f32) -> String {
    let fits = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.into(), font.clone(), DARK).size().x) <= width;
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
fn sidebar_item(ui: &mut egui::Ui, label: &str, highlighted: bool, width: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ITEM_HEIGHT), Sense::click());
    // State order active, hover, selected (ark.md 3.1): hover shows even when highlighted.
    let fill = if resp.is_pointer_button_down_on() {
        Some(ITEM_DOWN)
    } else if resp.hovered() {
        Some(ITEM_HOVER)
    } else if highlighted {
        Some(ITEM_SELECTED)
    } else {
        None
    };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, 0.0, f);
    }
    let colour = if fill.is_some() { DARK } else { ITEM_TEXT };
    ui.painter().text(
        egui::pos2(rect.left() + 24.0 + 24.0 + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(16.0),
        colour,
    );
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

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
            page_count: 1, last_opened_page: 0, last_modified: 0, created: 0,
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
            parent: parent.into(), pinned, page_count: 0, last_opened_page: 0, last_modified: 0, created: 0,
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
