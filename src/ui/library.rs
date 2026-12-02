//! The library screen (desktop Navigator: qml/client/Sidebar.qml, desktop/navigator/*.qml;
//! docs/app/main.md section 9, library.md). Skeleton: sidebar, navigation bar, breadcrumbs and
//! the empty view; the entries grid arrives with sync (stage 2).

use eframe::egui::{self, Color32, FontId, RichText, Sense, Vec2};

use super::actions::{self, A, Ctx, Filter};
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
    /// pathIds and pathNames below the root crumb.
    pub path: Vec<(String, String)>,
    pub selection: Vec<String>,
    pub search_visible: bool,
    pub grid_zoom: f32,
}

impl Default for Library {
    fn default() -> Self {
        Self { filter: Filter::Documents, dir: String::new(), path: Vec::new(), selection: Vec::new(), search_visible: false, grid_zoom: 1.0 }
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
}

impl Library {
    pub fn in_trash(&self) -> bool {
        self.dir == TRASH_ID || self.path.first().is_some_and(|(id, _)| id == TRASH_ID)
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
    pub fn ui(&mut self, ui: &mut egui::Ui, c: &Ctx, settings: Option<&mut dyn FnMut(&mut egui::Ui)>) -> Vec<Out> {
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
                if self.path.len() > 0 && ui.button("Back").clicked() {
                    self.path.pop();
                    self.dir = self.path.last().map(|p| p.0.clone()).unwrap_or_default();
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
                        let keep = i;
                        self.path.truncate(keep);
                        self.dir = if i == 0 { if self.in_trash() { TRASH_ID.into() } else { String::new() } } else { id.clone() };
                    }
                    if i < last {
                        ui.label(RichText::new("\u{203a}").size(16.0).color(DARK));
                    }
                }
            });
            if let Some((title, desc)) = self.empty_view() {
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
}
