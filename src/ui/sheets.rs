//! Dialogs and settings pages (docs/app/dialogs.md sections 2.11-2.13, 3, 4). Skeleton: every
//! page exists with its title, items and navigation; actions that need services not built yet
//! are logged and do nothing.

use eframe::egui::{self, Color32, Key, RichText, Sense, Vec2};

use super::pal;
use crate::i18n::tr;


/// What a sheet asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    OpenUrl(&'static str),
    /// Account page and missing-device page: show LogoutConfirmDialog.
    ConfirmLogout,
    WhatsNew,
    RestartTutorial,
    /// "Start recovery": deviceRecovery.discoverDevice().
    DiscoverDevice,
    /// CheckSyncDialog's button: onDevice = false, then startCheck().
    CheckSync,
    /// Pick the Windows fonts folder (rmclient only, see the General page).
    PickWindowsFonts,
    /// HwcLanguagePicker: `Settings.handwritingConversionLanguage = code` on the click.
    SetHwcLanguage(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Account,
    Language,
    Handwriting,
    Cloud,
    PaperWidth,
    Help,
    Recovery,
    About,
    Legal,
}

impl Page {
    /// The page's title as drawn: its QML file's qsTr (pages whose title the app has no
    /// translation for keep the English text).
    fn title_tr(self) -> String {
        let t = self.title();
        match self {
            Page::General => tr("GeneralSettings", "General settings"),
            Page::Account => tr("AccountDialog", "Account"),
            Page::Language => tr("LanguagePicker", "Language"),
            Page::Handwriting => tr("HwcLanguagePicker", "Handwriting conversion language"),
            Page::PaperWidth => tr("PaperSizeDialog", "Document paper width"),
            Page::Help => tr("HelpDialog", "Help"),
            Page::Recovery => tr("RecoverySettings", "Recovery"),
            Page::About => tr("AboutSettingsDialog", "About"),
            Page::Legal => tr("AboutSettingsDialog", "Legal information"),
            Page::Cloud => t.to_owned(),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::General => "General settings",
            Page::Account => "Account",
            Page::Language => "Language",
            Page::Handwriting => "Handwriting conversion language",
            Page::Cloud => "Cloud",
            Page::PaperWidth => "Document paper width",
            Page::Help => "Help",
            Page::Recovery => "Recovery",
            Page::About => "About",
            Page::Legal => "Legal information",
        }
    }
}

/// Settings.paperSize choices (PaperSizeDialog.qml; labels not translated).
pub const PAPER_SIZES: [(&str, u32, u32); 3] = [
    ("reMarkable 1 / reMarkable 2", 1404, 1872),
    ("reMarkable Paper Pro", 1620, 2160),
    ("reMarkable Paper Pro Move", 954, 1696),
];

/// HandwritingLanguageModel (FUN_1403992a0), code then name, in the app's order.
pub const HWC_LANGUAGES: [(&str, &str); 33] = [
    ("eu_ES", "Basque"),
    ("bg_BG", "Bulgarian"),
    ("ca_ES", "Catalan"),
    ("hr_HR", "Croatian"),
    ("cs_CZ", "Czech"),
    ("da_DK", "Danish"),
    ("nl_BE", "Dutch (BE)"),
    ("nl_NL", "Dutch (NL)"),
    ("en_CA", "English (CA)"),
    ("en_GB", "English (UK)"),
    ("en_US", "English (US)"),
    ("et_EE", "Estonian"),
    ("fi_FI", "Finnish"),
    ("fr_CA", "French (CA)"),
    ("fr_FR", "French (FR)"),
    ("gl_ES", "Galician"),
    ("de_AT", "German (AT)"),
    ("de_DE", "German (DE)"),
    ("el_GR", "Greek"),
    ("hu_HU", "Hungarian"),
    ("is_IS", "Icelandic"),
    ("ga_IE", "Irish"),
    ("it_IT", "Italian"),
    ("lv_LV", "Latvian"),
    ("lt_LT", "Lithuanian"),
    ("no_NO", "Norwegian"),
    ("pl_PL", "Polish"),
    ("pt_PT", "Portuguese"),
    ("ro_RO", "Romanian"),
    ("sk_SK", "Slovak"),
    ("sl_SI", "Slovenian"),
    ("es_ES", "Spanish"),
    ("sv_SE", "Swedish"),
];

/// HandwritingLanguageModel::validCode (FUN_140399bf0): exact membership in the list.
pub fn hwc_valid(code: &str) -> bool {
    HWC_LANGUAGES.iter().any(|l| l.0 == code)
}

/// Values shown by the settings pages that come from services (UserInfo, Settings).
pub struct Values<'a> {
    pub email: &'a str,
    pub subscribed: bool,
    pub logged_in: bool,
    pub client_edit: bool,
    /// LanguageSettings.languageCode.
    pub language: &'a str,
    pub hwc_language: &'a str,
    pub paper: (u32, u32),
    /// store::Settings::windows_fonts, empty when unset.
    pub windows_fonts: &'a str,
    /// DocumentSync.syncChecker.
    pub checker: &'a super::checker::Checker,
}

/// The settings panel: a stack of pages over the content area (GeneralSettings at the bottom).
#[derive(Default)]
pub struct Settings {
    pub stack: Vec<Page>,
    /// A picker's hide timer (egui time it fires), started by a click: 300 ms on
    /// LanguagePicker, 500 ms on HwcLanguagePicker.
    hide_at: Option<f64>,
    /// LanguagePicker's pendingLanguageCode: the clicked code, applied when the page closes.
    pending_language: Option<&'static str>,
    /// A pending language whose page has closed, for the app to apply (take_language).
    closed_language: Option<&'static str>,
}

impl Settings {
    pub fn open(&self) -> bool {
        !self.stack.is_empty()
    }

    pub fn show(&mut self) {
        if self.stack.is_empty() {
            self.stack.push(Page::General);
        }
    }

    pub fn hide(&mut self) {
        self.stack.clear();
        self.closed();
    }

    /// Closes the top page, as its Back button, Escape or a picker's timer do.
    fn pop(&mut self) {
        self.stack.pop();
        self.closed();
    }

    /// LanguagePicker.onClosed: a pending language is applied however the page closes (the
    /// timer, Back, or the whole panel hiding).
    fn closed(&mut self) {
        self.hide_at = None;
        if let Some(c) = self.pending_language.take() {
            self.closed_language = Some(c);
        }
    }

    /// The language to set as `LanguageSettings.languageCode`, once its picker has closed.
    pub fn take_language(&mut self) -> Option<&'static str> {
        self.closed_language.take()
    }

    /// Draws the top page into `ui`. Escape is disabled on the top-level page and hides
    /// a nested page (SettingsDialog: nested pages keep SheetDialog's default onEscape).
    pub fn ui(&mut self, ui: &mut egui::Ui, v: &Values, v_paper: &mut (u32, u32)) -> Vec<Out> {
        let mut out = Vec::new();
        let Some(&page) = self.stack.last() else { return out };
        let nested = self.stack.len() > 1;
        let now = ui.input(|i| i.time);
        if let Some(t) = self.hide_at {
            if now >= t {
                self.pop();
                return out;
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(t - now));
        }
        if nested && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.pop();
            return out;
        }
        ui.painter().rect_filled(ui.max_rect(), 0.0, pal().light);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(8.0);
            if nested && ui.button(format!("\u{2039} {}", tr("SettingsDialog", "Back"))).clicked() {
                self.pop();
                return;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(64.0);
                ui.vertical(|ui| {
                    ui.set_max_width(500.0);
                    ui.label(RichText::new(page.title_tr()).size(20.0).color(pal().dark));
                    ui.add_space(32.0);
                    self.page(ui, page, v, v_paper, now, &mut out);
                });
            });
        });
        out
    }

    fn page(&mut self, ui: &mut egui::Ui, page: Page, v: &Values, paper: &mut (u32, u32), now: f64, out: &mut Vec<Out>) {
        let mut go = |ui: &mut egui::Ui, label: &str, status: &str, to: Option<Page>| -> bool {
            let clicked = cell_row(ui, label, status);
            if clicked && let Some(p) = to {
                self.stack.push(p);
            }
            clicked
        };
        match page {
            Page::General => {
                let paper_name = PAPER_SIZES.iter().find(|p| p.1 == v.paper.0).map(|p| p.0).unwrap_or("");
                go(ui, &tr("GeneralSettings", "Account"), v.email, Some(Page::Account));
                go(ui, &tr("GeneralSettings", "Language"), &crate::i18n::display_name(v.language), Some(Page::Language));
                let hwc_name = HWC_LANGUAGES.iter().find(|l| l.0 == v.hwc_language).map(|l| l.1).unwrap_or("English (US)");
                go(ui, &tr("GeneralSettings", "Handwriting conversion"), hwc_name, Some(Page::Handwriting));
                ui.add_space(32.0);
                go(ui, "Cloud", &tr("GeneralSettings", "Check sync"), Some(Page::Cloud));
                go(ui, &tr("GeneralSettings", "Document paper width"), paper_name, Some(Page::PaperWidth));
                // UX-FIX(GeneralSettings.qml): the app has no such row, since on Windows the
                // fonts EPUB pagination falls back to are installed; rmclient on Linux and macOS
                // needs their folder to paginate books that use them (docs/epub-port.md 1.4).
                // On Windows it takes the system's folder and shows no row, as the app.
                if crate::store::WINDOWS_FONTS_SETTING && go(ui, "Windows fonts", if v.windows_fonts.is_empty() { "Not set" } else { v.windows_fonts }, None) {
                    out.push(Out::PickWindowsFonts);
                }
                ui.add_space(32.0);
                go(ui, &tr("GeneralSettings", "Help"), "", Some(Page::Help));
                go(ui, &tr("GeneralSettings", "About"), "", Some(Page::About));
            }
            Page::Account => {
                info_box(ui, v.email, &tr("AccountDialog", "Your login details for your reMarkable account."));
                if ui.button(tr("AccountDialog", "Log out")).clicked() {
                    out.push(Out::ConfirmLogout);
                }
                if v.logged_in && v.subscribed {
                    ui.add_space(32.0);
                    info_box(ui, "", &tr("AccountDialog", "You have unlimited cloud storage, sync, and access to all note-taking features in the mobile and desktop apps."));
                }
            }
            Page::Language => {
                // LanguagePicker.qml: LanguageSettings.availableLanguageCodes, each labelled with
                // getLanguageDisplayName; a click checks it as pending and hides the page after
                // 300 ms, and the page's onClosed applies it.
                for code in crate::i18n::AVAILABLE {
                    let checked = self.pending_language.unwrap_or(v.language) == code;
                    if ui.radio(checked, crate::i18n::display_name(code)).clicked() {
                        self.pending_language = Some(code);
                        self.hide_at = Some(now + 0.3);
                    }
                }
            }
            Page::Handwriting => {
                // HwcLanguagePicker.qml: the click sets the setting at once, then the page hides
                // after 500 ms.
                for (code, name) in HWC_LANGUAGES {
                    if ui.radio(v.hwc_language == code, name).clicked() {
                        out.push(Out::SetHwcLanguage(code));
                        self.hide_at = Some(now + 0.5);
                    }
                }
            }
            Page::Cloud => {
                // CheckSyncDialog.qml: spacing 32 on desktop.
                let c = v.checker;
                let line = if c.error() { tr("CheckSyncDialog", "There was an issue with your last sync. Click 'Check sync' to try again.") } else { tr("CheckSyncDialog", "Check if your application is syncing:") };
                ui.label(RichText::new(line).size(16.0).color(pal().dark));
                ui.add_space(32.0);
                if !c.running() && ui.button(tr("CheckSyncDialog", "Check sync")).clicked() {
                    out.push(Out::CheckSync);
                }
                if !c.status.text.is_empty() {
                    ui.add_space(32.0);
                    status_box(ui, c.status.icon, &c.status.text, &c.status.detail);
                }
            }
            Page::PaperWidth => {
                for (label, w, h) in PAPER_SIZES {
                    if ui.radio(*paper == (w, h), label).clicked() {
                        *paper = (w, h);
                    }
                }
            }
            Page::Help => {
                if go(ui, &tr("HelpDialog", "FAQ and support"), "", None) {
                    out.push(Out::OpenUrl("https://support.remarkable.com"));
                }
                if v.client_edit {
                    if go(ui, &tr("HelpDialog", "What's new"), "", None) {
                        out.push(Out::WhatsNew);
                    }
                    if go(ui, &tr("HelpDialog", "Restart the tutorial"), "", None) {
                        out.push(Out::RestartTutorial);
                    }
                }
                go(ui, &tr("HelpDialog", "Recovery"), "", Some(Page::Recovery));
            }
            Page::Recovery => {
                ui.label(
                    RichText::new("If your reMarkable is unresponsive you can reset the software by following these steps.\nMake sure your computer has a stable network connection.")
                        .size(16.0)
                        .color(pal().dark),
                );
                ui.add_space(32.0);
                for t in [
                    tr("RecoverySettings", "Connect your device to a computer with a USB-C cable."),
                    tr("RecoverySettings", "Hold the power button for 30 seconds, followed by a short press."),
                    tr("RecoverySettings", "Start recovery. It can take up to 20 minutes to complete."),
                ] {
                    ui.label(RichText::new(t).size(14.0).color(pal().dark));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tr("RecoverySettings", "Read more on ")).size(14.0).color(pal().dark));
                    if ui.link(RichText::new("support.remarkable.com").size(14.0).color(pal().dark)).clicked() {
                        out.push(Out::OpenUrl("https://support.remarkable.com"));
                    }
                });
                if ui.button(tr("RecoverySettings", "Start recovery")).clicked() {
                    out.push(Out::DiscoverDevice);
                }
            }
            Page::About => about(ui, &mut self.stack),
            Page::Legal => {
                ui.label(RichText::new(legal_text()).size(14.0).color(pal().dark));
            }
        }
    }
}

/// The product name the user reads: in the window title, the child windows and About.
// UX-FIX(qml/main.qml:31, qml/client/settings/AboutSettingsDialog.qml:18): app shows
// "reMarkable"; we show "rmclient" because the project is not reMarkable's product (trademark,
// docs/publishing.md 1).
pub const PRODUCT: &str = "rmclient";

/// The not-affiliated notice, on the About page and in the About dialog (docs/publishing.md 1).
pub const NOT_AFFILIATED: &str =
    "reMarkable is a trademark of reMarkable AS. rmclient is an independent project, not affiliated with or endorsed by reMarkable.";

/// AboutSettingsDialog's one cell. `reMarkable for %1` takes Qt.platform.os.
fn about(ui: &mut egui::Ui, stack: &mut Vec<Page>) {
    cell_row(ui, &about_row(), &version_text());
    if cell_row(ui, &tr("AboutSettingsDialog", "Show legal information"), "") {
        stack.push(Page::Legal);
    }
    // UX-FIX(qml/client/settings/AboutSettingsDialog.qml): app has no such line; we add the
    // not-affiliated notice because rmclient is not reMarkable's product (docs/publishing.md 1).
    ui.add_space(16.0);
    ui.label(RichText::new(NOT_AFFILIATED).size(14.0).color(pal().dark));
}

/// `reMarkable for %1`, translated with the app's string as the key, then the brand swapped for
/// ours (UX-FIX on PRODUCT): "rmclient for linux".
pub fn about_row() -> String {
    tr("AboutSettingsDialog", "reMarkable for %1").replace("reMarkable", PRODUCT).replace("%1", std::env::consts::OS)
}

/// `Version %1 (%2)`: ours, not the Windows build we mirror.
pub fn version_text() -> String {
    format!("Version {} (rmclient)", env!("CARGO_PKG_VERSION"))
}

fn legal_text() -> String {
    format!("rmclient, an unofficial client for reMarkable tablets, licensed GPL-3.0-or-later.\n{NOT_AFFILIATED}")
}

/// An Ark cell row: label on the left, status text and an arrow on the right. Returns clicked.
fn cell_row(ui: &mut egui::Ui, label: &str, status: &str) -> bool {
    let w = ui.available_width().min(500.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 56.0), egui::Sense::click());
    let fill = if resp.hovered() { pal().item_hover } else { pal().gray6 };
    ui.painter().rect_filled(rect, 4.0, fill);
    let font = egui::FontId::proportional(16.0);
    let label_rect = ui.painter().text(rect.left_center() + Vec2::new(16.0, 0.0), egui::Align2::LEFT_CENTER, label, font.clone(), pal().dark);
    let room = rect.right() - 16.0 - (label_rect.right() + 24.0);
    let status = fit_from_left(ui, status, &font, room);
    ui.painter().text(rect.right_center() - Vec2::new(16.0, 0.0), egui::Align2::RIGHT_CENTER, status, font, pal().dark);
    resp.clicked()
}

/// `text` as is when it fits in `room` points, else its end after "…", so a long folder path
/// keeps its last parts and never runs into the row's label.
fn fit_from_left(ui: &egui::Ui, text: &str, font: &egui::FontId, room: f32) -> String {
    let width = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.to_owned(), font.clone(), Color32::BLACK).size().x);
    if width(text) <= room {
        return text.to_owned();
    }
    let mut start = 0;
    for (i, _) in text.char_indices().skip(1) {
        start = i;
        if width(&format!("…{}", &text[i..])) <= room {
            break;
        }
    }
    format!("…{}", &text[start..])
}

/// InfoMessage: a gray6 box with a bold title and a message.
fn info_box(ui: &mut egui::Ui, title: &str, message: &str) {
    egui::Frame::new().fill(pal().gray6).corner_radius(4.0).inner_margin(egui::Margin::symmetric(25, 16)).show(ui, |ui| {
        ui.set_width(ui.available_width().min(575.0));
        if !title.is_empty() {
            ui.label(RichText::new(title).size(16.0).strong().color(pal().dark));
        }
        ui.label(RichText::new(message).size(14.0).color(pal().dark));
    });
}

/// InfoMessage with an icon (24, gray1), the message, and below a 2 px gray5 rule the
/// description when there is one (dialogs.md 4.10).
fn status_box(ui: &mut egui::Ui, icon: &str, message: &str, description: &str) {
    egui::Frame::new().fill(pal().gray6).corner_radius(4.0).inner_margin(egui::Margin::symmetric(25, 16)).show(ui, |ui| {
        ui.set_width(ui.available_width().min(575.0));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            if let Some(t) = super::icons::ark(ui.ctx(), icon, 24.0, pal().dark) {
                ui.image((t.id(), Vec2::splat(24.0)));
            }
            ui.label(RichText::new(message).size(14.0).color(pal().dark));
        });
        if !description.is_empty() {
            ui.add_space(14.0);
            let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 2.0), egui::Sense::hover());
            // gray5 is not in the palette; the divider colour stands in (APPROX).
            ui.painter().rect_filled(r, 0.0, pal().divider);
            ui.add_space(14.0);
            ui.label(RichText::new(description).size(14.0).color(pal().dark));
        }
    });
}

/// A ConfirmDialog sheet over the whole window (dialogs.md 1.4). Returns Some(true) on accept,
/// Some(false) on Cancel, None while open; Escape gives Some(false) without the reject
/// signal, which only matters to callers that care (none here).
pub fn confirm(ui: &mut egui::Ui, title: &str, line: &str, accept: &str) -> Option<bool> {
    let r = ui.max_rect();
    ui.painter().rect_filled(r, 0.0, pal().light);
    let mut res = None;
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        res = Some(false);
    }
    let inner = egui::Rect::from_center_size(r.center(), Vec2::new((r.width() - 64.0).max(200.0), 220.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(title).size(20.0).color(pal().dark));
            ui.add_space(16.0);
            ui.label(RichText::new(line).size(16.0).color(pal().dark));
            ui.add_space(32.0);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 2.0 * 183.0 - 16.0).max(0.0) / 2.0);
                if ui.add(egui::Button::new(RichText::new(tr("ConfirmDialog", "Cancel")).size(15.0)).min_size(Vec2::new(183.0, 32.0))).clicked() {
                    res = Some(false);
                }
                let b = egui::Button::new(RichText::new(accept).size(15.0).color(pal().light)).fill(pal().dark).min_size(Vec2::new(183.0, 32.0));
                if ui.add(b).clicked() {
                    res = Some(true);
                }
            });
        });
    });
    res
}

/// A ConfirmDialog with only its accept button (no rejectText), as UnableToViewDialog, whose
/// one button reads `Cancel` and hides it. Returns true once closed (the button or Escape).
pub fn notice(ui: &mut egui::Ui, title: &str, line: &str, accept: &str) -> bool {
    let r = ui.max_rect();
    ui.painter().rect_filled(r, 0.0, pal().light);
    let mut close = ui.input(|i| i.key_pressed(Key::Escape));
    let inner = egui::Rect::from_center_size(r.center(), Vec2::new((r.width() - 64.0).max(200.0), 220.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(title).size(20.0).color(pal().dark));
            ui.add_space(16.0);
            ui.label(RichText::new(line).size(16.0).color(pal().dark));
            ui.add_space(32.0);
            let b = egui::Button::new(RichText::new(accept).size(15.0).color(pal().light)).fill(pal().dark).min_size(Vec2::new(183.0, 32.0));
            close |= ui.add(b).clicked();
        });
    });
    close
}

/// TagSelectionPopup (elements/TagSelectionPopup.qml) state: the shown tags, which are fully
/// or partly selected over the selected entries, and the "New tag" field.
#[derive(Debug, Default)]
pub struct TagPopup {
    pub visible_tags: Vec<String>,
    pub selected: Vec<String>,
    pub partial: Vec<String>,
    pub modified: bool,
    pub create_mode: bool,
    pub input: String,
    /// showAllDialog: every visible tag over the whole window ("View all").
    pub show_all: bool,
}

/// maxTagsInPopup.
const MAX_TAGS_IN_POPUP: usize = 35;

impl TagPopup {
    /// onTag + show(): `tags` is Library.tagLabels(), `per_entry` each selected entry's tags.
    /// A tag every entry has is selected, one only some have is partial
    /// (updateSelectedTags), then sortVisibleTags; with no tags at all, the onboarding tags.
    pub fn show(tags: &[String], per_entry: &[Vec<String>]) -> Self {
        let mut count: Vec<(String, usize)> = Vec::new();
        for e in per_entry {
            for t in e {
                match count.iter_mut().find(|(n, _)| n == t) {
                    Some(c) => c.1 += 1,
                    None => count.push((t.clone(), 1)),
                }
            }
        }
        let (mut selected, mut partial) = (Vec::new(), Vec::new());
        for (t, n) in count {
            if n < per_entry.len() { partial.push(t) } else { selected.push(t) }
        }
        let mut p = Self { selected, partial, ..Default::default() };
        p.sort_visible(tags);
        p
    }

    /// TagUtils.sortVisibleTags: partial then selected, reversed, then the rest of allTags.
    fn sort_visible(&mut self, all: &[String]) {
        let mut v: Vec<String> = self.partial.iter().chain(&self.selected).cloned().collect();
        v.reverse();
        for t in all {
            if !v.contains(t) {
                v.push(t.clone());
            }
        }
        if v.is_empty() {
            v = vec!["Important".into(), "Follow up".into()];
        }
        self.visible_tags = v;
    }

    /// toggleTagSelection.
    pub fn toggle(&mut self, tag: &str) {
        self.partial.retain(|t| t != tag);
        match self.selected.iter().position(|t| t == tag) {
            Some(i) => {
                self.selected.remove(i);
            }
            None => self.selected.push(tag.into()),
        }
        self.modified = true;
    }

    /// createNewTag in create mode: trimmed, added to the selection if new; then accept().
    /// Returns false (stay open) when the trimmed name is empty.
    pub fn create(&mut self, all: &[String]) -> bool {
        let tag = self.input.trim().to_owned();
        if tag.is_empty() {
            return false;
        }
        if !self.selected.contains(&tag) {
            self.selected.push(tag);
        }
        self.sort_visible(all);
        self.modified = true;
        true
    }
}

/// The popup; Some(true) when accepted (a click outside, or a created tag), Some(false) on
/// Escape (the popup has no key handling; Escape reaches the navigator, whose selection clear
/// hides the Tag button and so cancels the popup), None while open.
pub fn tag_popup(ui: &mut egui::Ui, p: &mut TagPopup, all: &[String]) -> Option<bool> {
    let r = ui.max_rect();
    if p.show_all {
        all_tags(ui, p, r);
        return None;
    }
    let outside = ui.interact(r, ui.scope_id().with("tag-outside"), Sense::click());
    let card = egui::Rect::from_center_size(r.center(), Vec2::new(350.0, if p.create_mode { 180.0 } else { 320.0 }));
    ui.painter().rect_filled(card, 4.0, pal().light);
    ui.painter().rect_stroke(card, 4.0, egui::Stroke::new(1.0, Color32::from_gray(0xbb)), egui::StrokeKind::Outside);
    let mut res = None;
    let inside = ui.input(|i| i.pointer.interact_pos()).is_some_and(|q| card.contains(q));
    if outside.clicked() && !inside {
        res = Some(true);
    }
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        res = Some(false);
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(15.0)), |ui| {
        if p.create_mode {
            ui.add_space(20.0);
            let field = ui.add(egui::TextEdit::singleline(&mut p.input).hint_text(tr("TagSelectionPopup", "Enter tag name")).char_limit(20).desired_width(f32::INFINITY));
            if !field.has_focus() && !field.lost_focus() {
                field.request_focus();
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                let create = ui.add(egui::Button::new(RichText::new(tr("TagSelectionPopup", "Create")).color(pal().light)).fill(pal().dark).min_size(Vec2::new(150.0, 32.0))).clicked();
                if (create || enter) && p.create(all) {
                    p.create_mode = false;
                    res = Some(true);
                }
                if ui.add(egui::Button::new(tr("TagSelectionPopup", "Cancel")).min_size(Vec2::new(150.0, 32.0))).clicked() {
                    p.create_mode = false;
                }
            });
        } else {
            let flow = egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let shown: Vec<String> = p.visible_tags.iter().take(MAX_TAGS_IN_POPUP).cloned().collect();
                    for t in shown {
                        let mark = if p.selected.contains(&t) {
                            "\u{2713} "
                        } else if p.partial.contains(&t) {
                            "\u{2012} "
                        } else {
                            ""
                        };
                        let sel = p.selected.contains(&t) || p.partial.contains(&t);
                        if ui.add(egui::Button::new(format!("{mark}{t}")).selected(sel)).clicked() {
                            p.toggle(&t);
                        }
                    }
                });
            });
            // viewAllVisible: the Flow is taller than its box (here the 200 px scroll area), or
            // the list was cut at maxTagsInPopup.
            let overflow = flow.content_size.y > flow.inner_rect.height() + 0.5 || p.visible_tags.len() > MAX_TAGS_IN_POPUP;
            if overflow && ui.button(format!("{} \u{203a}", tr("TagSelectionPopup", "View all"))).clicked() {
                p.show_all = true;
            }
            ui.add_space(15.0);
            if ui.button(format!("+ {}", tr("TagSelectionPopup", "New tag"))).clicked() {
                p.create_mode = true;
                p.input.clear();
            }
        }
    });
    res
}

/// showAllDialog (TagSelectionPopup.qml:241-310): a light page over the window with a dark
/// header bar (Close on the left, "Your tags" centred) and every visible tag in two columns,
/// filled top to bottom; a click toggles the tag. Close returns to the popup.
fn all_tags(ui: &mut egui::Ui, p: &mut TagPopup, r: egui::Rect) {
    // Swallow clicks so nothing behind the page gets them.
    ui.interact(r, ui.scope_id().with("all-tags"), Sense::click());
    ui.painter().rect_filled(r, 0.0, pal().light);
    let head = egui::Rect::from_min_size(r.min, Vec2::new(r.width(), 64.0));
    ui.painter().rect_filled(head, 0.0, pal().dark);
    ui.painter().text(head.center(), egui::Align2::CENTER_CENTER, tr("TagSelectionPopup", "Your tags"), egui::FontId::proportional(18.0), pal().light);
    ui.scope_builder(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(head.min + Vec2::new(16.0, 16.0), Vec2::new(120.0, 32.0))), |ui| {
        if ui.add(egui::Button::new(RichText::new(tr("TagSelectionPopup", "Close")).color(pal().light)).frame(false)).clicked() {
            p.show_all = false;
        }
    });
    let body = egui::Rect::from_min_max(egui::pos2(r.left() + 24.0, head.bottom() + 24.0), r.max - Vec2::new(24.0, 24.0));
    let cell_h = 35.0;
    let rows = ((body.height() / cell_h).floor() as usize).max(1);
    let cell_w = body.width() / 2.0;
    let tags = p.visible_tags.clone();
    for (i, t) in tags.iter().enumerate() {
        // FlowTopToBottom in a non-interactive view: what does not fit is not shown.
        let (col, row) = (i / rows, i % rows);
        if col > 1 {
            break;
        }
        let cell = egui::Rect::from_min_size(body.min + Vec2::new(col as f32 * cell_w, row as f32 * cell_h), Vec2::new(cell_w, cell_h));
        let sel = p.selected.contains(t) || p.partial.contains(t);
        let mark = if p.selected.contains(t) { "\u{2713} " } else if p.partial.contains(t) { "\u{2012} " } else { "" };
        ui.scope_builder(egui::UiBuilder::new().max_rect(cell), |ui| {
            if ui.add(egui::Button::new(format!("{mark}{t}")).selected(sel)).clicked() {
                p.toggle(t);
            }
        });
    }
}

/// NamingDialog (dialogs.md 3.5): title, `Name`, the field, and a `Create` button. Returns
/// Some(true) to create (button, Return or Enter, only when the trimmed name is not empty),
/// Some(false) on Escape or a click on the backdrop, None while open. `fresh` selects the
/// whole text and focuses the field, as the dialog does each time it becomes visible.
pub fn naming(ui: &mut egui::Ui, title: &str, text: &mut String, fresh: bool, cover: Option<&mut i64>) -> Option<bool> {
    let r = ui.max_rect();
    let backdrop = ui.interact(r, ui.scope_id().with("naming-backdrop"), Sense::click());
    ui.painter().rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 0x88));
    let mut res = None;
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        res = Some(false);
    }
    let h = if cover.is_some() { 300.0 } else { 230.0 };
    let card = egui::Rect::from_center_size(r.center(), Vec2::new(456.0 + 64.0, h));
    ui.painter().rect_filled(card, 8.0, pal().light);
    let inside = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| card.contains(p));
    if backdrop.clicked() && !inside {
        res = Some(false);
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(32.0)), |ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(20.0).color(pal().dark));
            ui.add_space(16.0);
            ui.label(RichText::new("Name").size(18.0).color(pal().dark));
            let id = ui.scope_id().with("naming-field");
            let field = ui.add(egui::TextEdit::singleline(text).id(id).font(egui::FontId::proportional(18.0)).desired_width(f32::INFINITY));
            if fresh {
                field.request_focus();
                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                    st.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(text)));
                    st.store(ui.ctx(), id);
                }
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            // NewNotebook only (NamingDialog.qml 200-224): `Notebook cover`, then the radio
            // pair, -1 `Last page visited` (the default) and 0 `First page`.
            if let Some(cover) = cover {
                ui.add_space(16.0);
                ui.label(RichText::new(tr("NamingDialog", "Notebook cover")).size(18.0).color(pal().dark));
                for (v, label) in [(-1, tr("NamingDialog", "Last page visited")), (0, tr("NamingDialog", "First page"))] {
                    if ui.radio(*cover == v, RichText::new(label).size(15.0).color(pal().dark)).clicked() {
                        *cover = v;
                    }
                }
            }
            ui.add_space(24.0);
            let b = egui::Button::new(RichText::new(tr("NamingDialog", "Create")).size(15.0).color(pal().light)).fill(pal().dark).min_size(Vec2::new(183.0, 32.0));
            if (ui.add(b).clicked() || enter) && !text.trim().is_empty() {
                res = Some(true);
            }
        });
    });
    res
}

/// A simple stand-in sheet for dialogs not built yet: title, a line, Close, on a card `height`
/// tall. Returns closed.
pub fn placeholder(ui: &mut egui::Ui, title: &str, line: &str, height: f32) -> bool {
    let r = ui.max_rect();
    ui.painter().rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 0x88));
    let mut close = ui.input(|i| i.key_pressed(Key::Escape));
    let card = egui::Rect::from_center_size(r.center(), Vec2::new(456.0 + 64.0, height));
    ui.painter().rect_filled(card, 8.0, pal().light);
    ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(32.0)), |ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(20.0).color(pal().dark));
            ui.add_space(16.0);
            ui.label(RichText::new(line).size(14.0).color(pal().dark));
            ui.add_space(16.0);
            close |= ui.button("Close").clicked();
        });
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text the General page draws.
    fn general_texts(v: &Values) -> Vec<String> {
        page_texts(v, Page::General)
    }

    /// Every text a page draws.
    fn page_texts(v: &Values, page: Page) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut s = Settings::default();
        s.show();
        if page != Page::General {
            s.stack.push(page);
        }
        let mut paper = v.paper;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            s.ui(ui, v, &mut paper);
        });
        let mut out = out;
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for c in out.shapes {
            if let egui::epaint::Shape::Text(t) = c.shape {
                texts.push(t.galley.text().to_string());
            }
        }
        texts
    }

    /// CheckSyncDialog: the lead line follows `error`, the button hides while running, the
    /// InfoMessage shows the status text and detail.
    #[test]
    fn the_cloud_page_follows_the_checker() {
        let mut c = crate::ui::checker::Checker::default();
        fn v(c: &crate::ui::checker::Checker) -> Values<'_> {
            Values { email: "", subscribed: false, logged_in: true, client_edit: true, language: "en", hwc_language: "en_US", paper: (1404, 1872), windows_fonts: "", checker: c }
        }
        let t = page_texts(&v(&c), Page::Cloud);
        assert!(t.iter().any(|x| x == "Check if your application is syncing:") && t.iter().any(|x| x == "Check sync"), "{t:?}");
        c.sync_status(8, "timed out");
        let t = page_texts(&v(&c), Page::Cloud);
        assert!(t.iter().any(|x| x == "There was an issue with your last sync. Click 'Check sync' to try again."), "{t:?}");
        assert!(t.iter().any(|x| x == crate::ui::checker::long_text(8)) && t.iter().any(|x| x == "timed out"), "{t:?}");
        c.sync_status(0, "");
        let t = page_texts(&v(&c), Page::Cloud);
        assert!(!t.iter().any(|x| x == "Check sync") && t.iter().any(|x| x == "Syncing..."), "running hides the button: {t:?}");
    }

    /// On Windows there is no row: the system's fonts folder is used (store::windows_fonts_dir).
    #[cfg(windows)]
    #[test]
    fn the_windows_fonts_setting_is_not_on_windows() {
        let c = crate::ui::checker::Checker::default();
        let v = Values { email: "", subscribed: false, logged_in: true, client_edit: true, language: "en", hwc_language: "en_US", paper: (1404, 1872), windows_fonts: "", checker: &c };
        let t = general_texts(&v);
        assert!(!t.iter().any(|x| x == "Windows fonts") && t.iter().any(|x| x == "Help"), "{t:?}");
        let dir = crate::store::windows_fonts_dir().unwrap();
        assert!(dir.join("arial.ttf").is_file(), "{}", dir.display());
    }

    #[cfg(not(windows))]
    #[test]
    fn the_windows_fonts_setting_appears() {
        let c = crate::ui::checker::Checker::default();
        let mut v = Values { email: "", subscribed: false, logged_in: true, client_edit: true, language: "en", hwc_language: "en_US", paper: (1404, 1872), windows_fonts: "", checker: &c };
        let t = general_texts(&v);
        assert!(t.iter().any(|x| x == "Windows fonts") && t.iter().any(|x| x == "Not set"), "{t:?}");
        v.windows_fonts = "/fonts/here";
        assert!(general_texts(&v).iter().any(|x| x == "/fonts/here"));
        // A real folder path is wider than the row: it keeps its end, after an ellipsis.
        let long = "/home/someone/.local/share/wineprefixes/windows-11/drive_c/windows/Fonts";
        v.windows_fonts = long;
        let t = general_texts(&v);
        let shown = t.iter().find(|x| x.starts_with('…')).unwrap_or_else(|| panic!("{t:?}"));
        assert!(long.ends_with(&shown['…'.len_utf8()..]) && shown.len() < long.len(), "{shown}");
    }
}
