//! The app's windows (docs/app/main.md, dialogs.md, screenshare-ui.md). Function follows the
//! official app exactly; looks are close, not pixel-exact (Steven, 2026-12-02). Where the app's
//! UI behaviour is a clear defect we fix it, marked `UX-FIX` (../CLAUDE.md, Parity).
//!
//! The main window "rmclient" (the app's "reMarkable", sheets::PRODUCT) holds, top to bottom in priority: the Screen Share sheets, the
//! login wizard, the dialogs, and under them the library with its settings panel. Screen
//! Share's viewer is a window of its own.

pub mod actions;
mod appres;
mod covers;
mod document;
mod fmtbar;
mod hwc;
mod icons;
mod imports;
mod layers;
mod library;
mod login;
mod menu;
mod onboarding;
mod overview;
mod palette;
mod recovery;
mod screenshare;
mod searchbar;
mod selection;
pub mod sheets;
mod tagfilter;
mod textmode;
mod checker;
mod childwin;
mod update;
mod whatsnew;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Key, Modifiers, Pos2, Sense, TextureOptions, Vec2, ViewportBuilder,
    ViewportCommand, ViewportId,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::engine::{Cmd, Event, SharedFb};
use crate::i18n::tr;
use crate::rfb::rgb565_to_rgb32;
use actions::{A, Ctx};
use screenshare::{Picture, focus_button, sheet, viewer_id};

pub(crate) use palette::pal;

/// logoutBlocker (LogoutConfirmDialog.qml:30-52): Colors.light over window.contentItem (the
/// menu bar stays), `Please wait...` centred at confirmDialogFontSize (29 x 0.5) in gray1. It
/// takes every click while up.
fn logout_cover(ui: &mut egui::Ui) {
    let r = ui.max_rect();
    ui.interact(r, ui.scope_id().with("logout-cover"), egui::Sense::click_and_drag());
    ui.painter().rect_filled(r, 0.0, pal().light);
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, tr("LogoutConfirmDialog", "Please wait..."), egui::FontId::proportional(14.5), pal().dark);
}

/// NotificationManager.show: default timeout 4000 ms.
const TOAST_SECS: f64 = 4.0;

pub use crate::auth::Request;
use crate::auth::Event as AuthEvent;
/// LoginWizard's toasts: NotificationManager.show with timeout 8000.
const LOGIN_TOAST_SECS: f64 = 8.0;

/// unlockWithPassword's outcome as the PasswordDialog sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unlock {
    /// loadingSucceeded: the dialog accepts.
    Loaded,
    /// invalidPassword: "Incorrect password. Please try again."
    Invalid,
    /// false returned, nothing emitted: the dialog stays as it is.
    Refused,
}

/// Dialogs over the main window, one at a time as the app's sheets stack in practice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    LogoutConfirm,
    About,
    WhatsNew,
    Naming(&'static str),
    Export,
    /// navigator._confirmDeleteDialog with its title (main.md 9.9).
    ConfirmDelete(&'static str),
    /// TagSelectionPopup from the Tag action (Navigator.qml onTag).
    Tags,
    /// The page overview's TagSelectionPopup (PageOverview.tagAction), for the document and
    /// pages in `page_tag_target` (tagPopup.pages).
    PageTags,
    /// unableToViewDialog with the document's loadErrorDescription (main.qml:417-422,
    /// dialogs.md 3.9).
    UnableToView(crate::docload::LoadErrorType),
    /// unsupportedVersionDialog, a SoftwareUpdateDialog (main.qml:409-415, dialogs.md): shown
    /// instead of opening a document with load error UnsupportedFormatVersion.
    UnsupportedVersion,
}

/// unsupportedVersionDialog's accept (main.qml:413).
const UPDATE_PAGE_URL: &str = "https://my.remarkable.com/device/desktop";

/// NavigatorSelection.copyData (library.md 5): ids, the folder they came from, and whether
/// they were cut (moved on paste) or copied (cloned on paste).
#[derive(Debug, Clone)]
struct Clip {
    ids: Vec<String>,
    parent: String,
    cut: bool,
}

/// Where library edits ask the sync task for a run (main.rs fills it per login).
/// The open-document password dialog's state; the text is cleared when it closes.
struct PasswordDialog {
    id: String,
    page: Option<usize>,
    /// openDocumentInWindow's request: the accepted document opens in a ChildWindow.
    window: bool,
    name: String,
    text: String,
    show: bool,
    invalid: bool,
    fresh: bool,
}

/// The page overview's TagFilter pills and the cards' tags from the library entry of the open
/// document (QmlDocumentWrapper.tagLabels(false, []) and tagsForPage, library.rs).
fn overview_tags(entry: Option<&crate::library::Entry>, count: usize) -> overview::PageTags {
    let Some(e) = entry else { return overview::PageTags::default() };
    overview::PageTags { labels: crate::library::document_page_tag_labels(e), per_page: (0..count).map(|i| crate::library::tags_for_page(e, i)).collect() }
}

/// ExportUtils.getPageSelectionString: "Page " and the 1-based pages, runs of consecutive pages
/// as "a-b", joined by ", ".
/// The worker's thumbnail deferral (DocumentWorker +0x6f8, 30000 ms, FUN_14056ff10).
const DEFER_THUMBS: f64 = 30.0;
/// The store set's max wait and short interval (worker +0x760, +0x764; FUN_14056ff10).
const STORE_MAX_WAIT: f64 = 60.0;
const STORE_SHORT: f64 = 3.0;

/// qEnvironmentVariableIntValue (Qt 6.10 qtenvironmentvariables.cpp): base 0 (0x hex, 0b
/// binary, a leading 0 octal), leading and trailing ASCII space allowed, 0 when unset, not a
/// number or outside int.
fn qt_env_int(name: &str) -> i32 {
    std::env::var_os(name).map_or(0, |v| qt_int(v.as_encoded_bytes()))
}

fn qt_int(b: &[u8]) -> i32 {
    let sp = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    let mut p = b.iter().position(|c| !sp(c)).unwrap_or(b.len());
    let neg = b.get(p) == Some(&b'-');
    if neg || b.get(p) == Some(&b'+') {
        p += 1;
    }
    let mut base = 10;
    if b.get(p) == Some(&b'0') {
        match b.get(p + 1) {
            Some(b'x' | b'X') => (base, p) = (16, p + 2),
            Some(b'b' | b'B') => (base, p) = (2, p + 2),
            _ => base = 8,
        }
    }
    let digits = b[p.min(b.len())..].iter().take_while(|c| (**c as char).to_digit(base).is_some()).count();
    if digits == 0 {
        return 0;
    }
    let rest = &b[p + digits..];
    let end = rest.iter().position(|c| *c == 0).unwrap_or(rest.len());
    if !rest[..end].iter().all(sp) {
        return 0;
    }
    let Ok(v) = i64::from_str_radix(std::str::from_utf8(&b[p..p + digits]).unwrap_or(""), base) else { return 0 };
    i32::try_from(if neg { -v } else { v }).unwrap_or(0)
}

/// The size addPageWithTemplateAndPageSize gets from SceneController.explicitPaperSize (the
/// document view's Add page and the handwriting conversion's page). Each page view builds a new
/// SceneController (sceneView.controller, recreated by goToPageId) whose size starts as an
/// invalid QSizeF and only follows a stamp of the viewed scene (FUN_14043aa60 -> FUN_140441600;
/// loading a page emits none). FUN_140490510 passes a size only when QSizeF::isValid, so the
/// new page is an unstamped 1404 x 1872 (docs/traces/handwriting.md 6). Not modelled: a
/// template task with a paper size that stamps the page on view (the one-page quick sheet),
/// which may make the size valid for that view (ISSUES.md, Document view).
fn explicit_paper_size() -> crate::pageedit::Paper {
    crate::scene::DEFAULT_PAPER
}

/// storeLinesTimeout (FUN_14056ff10's helper): XOCHITL_STORE_TIMEOUT in ms, 10000 when below 1.
fn store_timeout() -> f64 {
    match qt_env_int("XOCHITL_STORE_TIMEOUT") {
        ms if ms >= 1 => ms as f64 / 1000.0,
        _ => 10.0,
    }
}

/// DocumentLockManager getTimeout (FUN_1406d28c0) and calculateUploadTimeout (FUN_1406d2460):
/// DOCUMENT_UPLOAD_TIMEOUT in ms, or 180000 when below 1; with more than 1 MiB pending, times
/// min(bytes / 5242880.0 + 1.0, 4.0), truncated to whole ms.
fn upload_timeout(pending: u64) -> f64 {
    let base = match qt_env_int("DOCUMENT_UPLOAD_TIMEOUT") {
        ms if ms >= 1 => ms as i64,
        _ => 180000,
    };
    let ms = if pending > 1 << 20 { (base as f64 * (pending as f64 / 5242880.0 + 1.0).min(4.0)) as i64 } else { base };
    ms as f64 / 1000.0
}

fn page_selection_string(pages: &[usize]) -> String {
    let mut out = String::from("Page ");
    let mut i = 0;
    while i < pages.len() {
        out += &(pages[i] + 1).to_string();
        if i + 1 < pages.len() && pages[i + 1] == pages[i] + 1 {
            while i + 1 < pages.len() && pages[i + 1] == pages[i] + 1 {
                i += 1;
            }
            out += &format!("-{}", pages[i] + 1);
        }
        if i + 1 < pages.len() {
            out += ", ";
        }
        i += 1;
    }
    out
}

pub type SyncKick = Arc<Mutex<Option<UnboundedSender<crate::sync::Request>>>>;

/// What one document's export needs, gathered when the dialog is accepted (ExportTask's
/// settings block, export.md 0).
struct ExportReq {
    dir: std::path::PathBuf,
    id: String,
    name: String,
    format: crate::export::Format,
    /// The picked file or folder, then (after prepare) the PDF file or the new folder.
    target: std::path::PathBuf,
    password: Option<String>,
    keep: bool,
    /// Zero-based; empty for every page.
    pages: Vec<usize>,
    /// The open view's scenes not stored yet: the export runs on the document's worker, which
    /// renders a Ready page as it holds it (doExportDocument FUN_14055b3a0 takes the worker's
    /// page, and loadLinesForPageUnprotected FUN_140563d10 returns at once for status 8).
    held: crate::pageedit::Held,
}

impl ExportReq {
    /// The output, made on the UI thread so that two exports never pick the same name. A
    /// single PDF goes to the file the save dialog returned, several into the folder as
    /// validUniqueFilePath(folder, name, "pdf"); the file is opened for writing (truncated)
    /// now, as beginExport does, so a cancelled export leaves it empty.
    fn prepare(mut self) -> anyhow::Result<ExportReq> {
        if self.format == crate::export::Format::Pdf {
            let t = if self.target.is_dir() { crate::library::edit::unique_file_path(&self.target, &self.name, "pdf") } else { self.target.clone() };
            std::fs::File::create(&t).map_err(|err| anyhow::anyhow!("failed to open output file {} for writing: {err}", t.display()))?;
            self.target = t;
        } else {
            let t = crate::library::edit::unique_file_path(&self.target, &self.name, "");
            std::fs::create_dir_all(&t).map_err(|_| anyhow::anyhow!("Unable to create '{}'", t.display()))?;
            self.target = t;
        }
        Ok(self)
    }

    /// doExportDocument: the pages into the prepared target. `progress` gets i / n before each
    /// page and returns false once cancelled.
    fn run(&self, progress: &mut dyn FnMut(f64) -> bool) -> anyhow::Result<std::path::PathBuf> {
        let mut doc = crate::scene::Doc::open(&self.dir, &self.id);
        doc.password = self.password.clone();
        doc.pending = self.held.clone();
        // doExportDocument first needs the renderer (ensureDocumentRendererAvailable with
        // NotIfPreviouslyFailed, 0x14055b44a); with none: "Failed to get document renderer
        // while exporting..", and exportFinished with no files. A failed initialize is one of
        // those (load error 15, docload::ensure).
        if let Err(e) = crate::docload::ensure(&self.dir, &self.id, doc.file_type(), doc.password.as_deref(), crate::docload::LoadType::NotIfPreviouslyFailed) {
            anyhow::bail!("Failed to get document renderer while exporting.. ({e})");
        }
        let landscape = crate::export::is_landscape(&self.dir, &self.id);
        let pages = (!self.pages.is_empty()).then_some(self.pages.as_slice());
        if self.format == crate::export::Format::Pdf {
            let bytes = crate::export::pdf_document(&doc, landscape, pages, self.keep, progress)?;
            std::fs::write(&self.target, bytes).map_err(|err| anyhow::anyhow!("failed to write {}: {err}", self.target.display()))?;
        } else {
            let out = crate::export::export_pages(&doc, &self.name, landscape, self.format, pages, &self.target, progress)?;
            anyhow::ensure!(!out.is_empty(), "no pages written");
        }
        Ok(self.target.clone())
    }
}

/// A document's export running on its worker thread.
struct ExportJob {
    id: String,
    name: String,
    format: crate::export::Format,
    /// exportProgress, an f64's bits.
    progress: Arc<std::sync::atomic::AtomicU64>,
    /// The worker's cancel token (worker +0x6d8).
    cancel: Arc<AtomicBool>,
    /// abortExport was called: no longer isExporting, and no checkmark at the end.
    aborted: bool,
    done: Receiver<anyhow::Result<std::path::PathBuf>>,
}

impl ExportJob {
    fn start(req: ExportReq) -> ExportJob {
        let progress = Arc::new(std::sync::atomic::AtomicU64::new(0f64.to_bits()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, done) = std::sync::mpsc::channel();
        let (p, c) = (progress.clone(), cancel.clone());
        let job = ExportJob { id: req.id.clone(), name: req.name.clone(), format: req.format, progress, cancel, aborted: false, done };
        std::thread::spawn(move || {
            let res = req.run(&mut |v| {
                p.store(v.to_bits(), Ordering::SeqCst);
                !c.load(Ordering::SeqCst)
            });
            tx.send(res).ok();
        });
        job
    }

    fn progress(&self) -> f64 {
        f64::from_bits(self.progress.load(Ordering::SeqCst))
    }

    fn try_result(&self) -> Option<anyhow::Result<std::path::PathBuf>> {
        match self.done.try_recv() {
            Ok(r) => Some(r),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("export worker ended"))),
        }
    }
}

pub struct App {
    /// The time of the current pass (egui's input time), for the worker's timers.
    clock: f64,
    /// LogoutConfirmDialog's runTimer (150 ms after accept): when it fires.
    logout_at: Option<f64>,
    /// logoutBlocker: the "Please wait..." cover, up from accept to the next loggedInChanged.
    logout_cover: bool,
    cmds: UnboundedSender<Cmd>,
    events: Receiver<Event>,
    requests: Option<UnboundedSender<Request>>,
    auth_events: Option<Receiver<AuthEvent>>,
    fb: SharedFb,
    pic: Arc<Mutex<Picture>>,
    /// Set by the viewer window when the user closes it.
    viewer_closed: Arc<AtomicBool>,
    /// main.qml activeWindow is the viewer: set when the viewer is created, cleared when the main
    /// window becomes active. Ctrl+F4 in the viewer and View > fullscreen depend on it.
    viewer_is_active_window: Arc<AtomicBool>,
    main_focused: bool,
    dirty: Option<(u16, u16, u16, u16)>,
    active: bool,
    /// Viewer window and its size when created.
    viewer: Option<Vec2>,
    main_fullscreen: bool,
    accept_dialog: bool,
    /// ConfirmDialog showFocus: None (neither; Return accepts), Some(false) Cancel, Some(true)
    /// Accept. Left and Right both toggle; it resets when the dialog closes.
    accept_focus: Option<bool>,
    disconnect_dialog: bool,
    toast: Option<(String, f64)>,
    main_size: Vec2,

    /// Authentication.loggedIn: a device token is stored.
    logged_in: bool,
    device_missing: bool,
    wizard: login::Wizard,
    library: library::Library,
    settings: sheets::Settings,
    recovery: recovery::Recovery,
    /// OnboardingClientEdit, the tutorial overlay (ui/onboarding.rs).
    onboarding: onboarding::Onboarding,
    /// The synced library folder and its entries (reloaded after each sync run).
    library_dir: Option<std::path::PathBuf>,
    frames: u32,
    pub entries: Vec<crate::library::Entry>,
    dialog: Option<Dialog>,
    /// UserInfo: filled from the user token once that is read.
    email: String,
    /// UserInfo.id (auth0-profile.UserID), for the page error overlay's diagnostics.
    user_id: String,
    /// The excluded-from-sync badge (crate::inactive).
    inactivity: crate::inactive::Inactivity,
    /// selectedInactiveDelayTimer: when it fires (UI clock).
    inactive_timer: Option<f64>,
    /// SelectedInactiveWarning shown, and its checkbox.
    inactive_sheet: Option<bool>,
    last_selection: Vec<String>,
    /// PasswordDialog for opening a locked PDF (dialogs.md 3.4, main.md requestOpenDocument).
    password: Option<PasswordDialog>,
    name: String,
    client_edit: bool,
    /// The system clipboard for text/html, kept open so this process keeps serving what it set
    /// (X11 and Wayland data offers live with their owner); the last HTML set, for tests.
    clipboard: Option<arboard::Clipboard>,
    clipboard_html: Option<String>,
    /// The last text/plain set, for tests.
    clipboard_plain: Option<String>,
    /// Clipboard +0x28: the in-memory copy of the last text copy, kept for a paste while the
    /// system clipboard's HTML is still what it wrote (FUN_140607f30).
    text_clip: Option<crate::textedit::ClipText>,
    /// egui's input time at the last frame, for timers started outside a frame's input.
    ui_time: f64,
    /// DocumentSync.syncChecker (Settings, Cloud, Check sync).
    checker: checker::Checker,
    /// LibraryHelpers deletedItems and its deletedItemsTimer.
    deleted_items: u32,
    deleted_window_until: f64,
    paper: (u32, u32),
    /// store::Settings::windows_fonts, and the folder picker's answer.
    windows_fonts: String,
    windows_fonts_pick: std::sync::Arc<std::sync::Mutex<Option<std::path::PathBuf>>>,
    /// Settings.handwritingConversionLanguage, as read from the store (row 4).
    hwc_language: String,
    /// hwcFullPage: the page conversion's notification bar while it is visible.
    hwc_bar: Option<hwc::HwcBar>,
    clip: Option<Clip>,
    /// Clipboard.items: the scene items a selection copy or cut put there (cloneSelectedItems).
    scene_clip: Vec<crate::sceneedit::Node>,
    /// The system clipboard's fingerprint when the items were copied: while it is unchanged,
    /// lastCopiedType is Items (a change of the system clipboard makes it Text).
    clip_mark: Option<u64>,
    /// Clipboard.hasText as last read off the UI thread (1 true, 0 false). APPROX: the app is
    /// told by systemClipboardDataChanged; rmclient reads the clipboard again when the main
    /// window gains focus, when a document opens and after a copy.
    clip_text: std::sync::Arc<std::sync::atomic::AtomicBool>,
    clip_viewing: bool,
    /// scripts/document-shot.sh images-select (false) or images-place (true), run once the
    /// document view has drawn.
    shot_image: Option<bool>,
    /// movePageSelection, the page overview's page clipboard (main.md 11.2).
    page_clip: Option<overview::Clip>,
    /// The library authorId: the CRDT author of this install's page edits (library.md 10).
    author: [u8; 16],
    sync_kick: Option<SyncKick>,
    /// sync::writes_allowed for this cloud. Off, the library is read-only: an edit could not
    /// go up, and would only wait to conflict.
    writable: bool,
    /// The folders LanguageSettings loads translations from (i18n::translation_dirs).
    translation_dirs: Vec<std::path::PathBuf>,
    /// whatsNewDialog's state, from PlatformApp.whatsNewJson().
    whats_new: whatsnew::WhatsNew,
    /// A toast set where the frame time is not at hand; its timeout starts when drawn.
    toast_pending: bool,
    /// The naming dialog's text field and whether it just opened (select all, focus).
    naming_text: String,
    naming_fresh: bool,
    /// NamingDialog's coverPageNumber (NewNotebook): -1 or 0.
    naming_cover: i64,
    tag_popup: sheets::TagPopup,
    /// DocumentImporter's queue and ImportProgress (ui/imports.rs).
    importer: imports::Importer,
    /// The page overview's Tag: the document id and the pages the popup tags.
    page_tag_target: (String, Vec<usize>),
    /// Files picked in FileImportDialog, delivered from its thread.
    picked: Arc<Mutex<Option<Vec<std::path::PathBuf>>>>,
    /// The profile's data folder, where "open with" hands files over (openwith.rs), and when
    /// FileImporterWindows' 1000 ms timer next fires.
    open_with: Option<std::path::PathBuf>,
    open_with_due: f64,
    /// exportAsRmBundle: the ids, and the folder its dialog returns.
    export_ids: Vec<String>,
    /// ExportDialog's format while its folder dialog is open; None for exportAsRmBundle.
    export_format: Option<crate::export::Format>,
    /// ExportDialog's state: the format radio and "Keep password protection".
    export_dialog: (crate::export::Format, bool),
    /// ExportDialog.password: given in its own PasswordDialog, or by the open document's
    /// unlock (main.qml:161); emptied when the dialog closes (reset()).
    export_password: String,
    /// The export-layout PasswordDialogs still to answer, the one shown last first.
    export_pw: Vec<PasswordDialog>,
    /// ExportDialog.pageSelection: page mode when not empty (one document only).
    export_pages: Vec<usize>,
    /// Exports running on worker threads.
    exports: Vec<ExportJob>,
    export_folder: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// WinSparkle's updater (PlatformApp +0x1d8): its own window over everything.
    updater: update::Updater,
    /// ENHANCEMENT: the first-start download of the app's resources (appres.rs).
    app_resources: appres::Fetcher,
    /// The DocumentView sheet over the library, while a document is open (main.md 10.1).
    document: Option<document::DocumentView>,
    /// The ChildWindows ("Open in a new window"), each with its own DocumentView (childwin.rs).
    children: Vec<childwin::ChildWindow>,
    /// window.activeWindow when it is a ChildWindow (None: the main window).
    active_child: Option<ViewportId>,
    next_child: u64,
    /// The ChildWindow whose pass raised the open dialog: it is drawn there and its result
    /// runs with that window's view (None: the main window's).
    dialog_owner: Option<ViewportId>,
    /// Dev hook RMCLIENT_OPEN_DOCUMENT=<id>: opens that document once it is in the library;
    /// `export:<id>` selects it and opens the Export dialog instead; `select:<id>` only selects
    /// its tile; `window:<id>` selects it and opens it in a new window; `view-export:<id>`
    /// opens it and then Export (page mode); `overview:<id>` opens it and its page overview
    /// with page 1 selected; `overview-dup:<id>` then duplicates that page and
    /// `overview-delete:<id>` asks to delete it; `convert:<id>` opens it and presses
    /// Convert to text; `convert-overview:<id>` opens its page overview with the current page
    /// selected and presses Convert there. `settings` opens the Settings sheet; `new-notebook`
    /// opens the New notebook dialog.
    auto_open: Option<String>,
}

/// Windows wheel units (docs/traces/qt-runtime.md 4, 7): pixelDelta is always 0 and angleDelta
/// is 120 per notch, and the app's QML scrolls by angleDelta as pixels
/// (MouseWheelScrollHandler: contentY += -angleDelta.y). With a line worth 120 points, egui's
/// scroll delta is already in angle units; touchpad point deltas pass through, as Windows
/// precision touchpads arrive in 1/120-notch units (approximate). egui spreads a notch over
/// about 0.1 s where the app jumps (WheelState::after_events has no off switch); the distance
/// is the same.
pub fn use_windows_wheel(ctx: &egui::Context) {
    ctx.options_mut(|o| o.input_options.line_scroll_speed = ANGLE_PER_NOTCH);
}


pub const ANGLE_PER_NOTCH: f32 = 120.0;

/// One wheel event's vertical delta in Windows angle units.
pub fn angle_delta_y(unit: egui::MouseWheelUnit, delta: egui::Vec2) -> f32 {
    match unit {
        egui::MouseWheelUnit::Line => delta.y * ANGLE_PER_NOTCH,
        // Windows has no page unit; three lines per notch is its default.
        egui::MouseWheelUnit::Page => delta.y * 3.0 * ANGLE_PER_NOTCH,
        egui::MouseWheelUnit::Point => delta.y,
    }
}

impl App {
    pub fn new(cmds: UnboundedSender<Cmd>, events: Receiver<Event>, fb: SharedFb, logged_in: bool) -> Self {
        Self {
            cmds,
            events,
            requests: None,
            auth_events: None,
            fb,
            pic: Arc::default(),
            viewer_closed: Arc::default(),
            viewer_is_active_window: Arc::default(),
            main_focused: false,
            dirty: None,
            active: false,
            viewer: None,
            main_fullscreen: false,
            accept_dialog: false,
            accept_focus: None,
            disconnect_dialog: false,
            toast: None,
            main_size: Vec2::new(1270.0, 875.0),
            logged_in,
            device_missing: false,
            wizard: login::Wizard::new(logged_in),
            library: library::Library::with_settings(),
            settings: sheets::Settings::default(),
            recovery: recovery::Recovery::default(),
            onboarding: onboarding::Onboarding::load(),
            library_dir: None,
            frames: 0,
            entries: Vec::new(),
            dialog: None,
            email: String::new(),
            user_id: String::new(),
            inactivity: Default::default(),
            inactive_timer: None,
            inactive_sheet: None,
            last_selection: Vec::new(),
            password: None,
            name: String::new(),
            client_edit: false,
            clipboard: None,
            clipboard_html: None,
            clipboard_plain: None,
            text_clip: None,
            ui_time: 0.0,
            checker: Default::default(),
            deleted_items: 0,
            deleted_window_until: 0.0,
            paper: crate::store::load_settings().paper_size(),
            windows_fonts: crate::store::load_settings().windows_fonts.unwrap_or_default(),
            windows_fonts_pick: Default::default(),
            hwc_language: crate::store::load_settings().handwriting_conversion_language(sheets::hwc_valid),
            hwc_bar: None,
            clip: None,
            scene_clip: Vec::new(),
            clip_mark: None,
            clip_text: Default::default(),
            clip_viewing: false,
            shot_image: None,
            page_clip: None,
            author: crate::pageedit::uuid_v5(&crate::pageedit::X500, b""),
            sync_kick: None,
            clock: 0.0,
            logout_at: None,
            logout_cover: false,
            writable: true,
            translation_dirs: Vec::new(),
            whats_new: Default::default(),
            toast_pending: false,
            naming_text: String::new(),
            naming_fresh: false,
            naming_cover: -1,
            tag_popup: sheets::TagPopup::default(),
            importer: Default::default(),
            page_tag_target: Default::default(),
            document: None,
            children: Vec::new(),
            active_child: None,
            next_child: 0,
            dialog_owner: None,
            auto_open: std::env::var("RMCLIENT_OPEN_DOCUMENT").ok(),
            picked: Arc::default(),
            open_with: None,
            open_with_due: 0.0,
            export_ids: Vec::new(),
            export_format: None,
            export_dialog: (crate::export::Format::Pdf, true),
            export_password: String::new(),
            export_pw: Vec::new(),
            export_pages: Vec::new(),
            exports: Vec::new(),
            export_folder: Arc::default(),
            updater: update::Updater::default(),
            app_resources: appres::Fetcher::default(),
        }
    }

    pub fn with_sync_kick(mut self, k: SyncKick) -> Self {
        self.sync_kick = Some(k);
        self
    }

    /// ExportDialog (dialogs.md 3.3): Selected, File format and Options columns and an Export
    /// button. Returns true when it closes. Not built: page mode. While a password dialog is
    /// up the dialog's content is hidden (content.visible) and the password card shows.
    fn export_dialog_ui(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::export::Format;
        let r = ui.max_rect();
        ui.painter().rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 0x88));
        if !self.export_pw.is_empty() {
            let close = self.export_password_ui(ui, r);
            if close {
                self.export_close();
            }
            return close;
        }
        let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let mut go = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let names: Vec<String> = self.export_ids.iter().filter_map(|id| self.entries.iter().find(|e| &e.id == id)).map(|e| e.name.clone()).collect();
        let one = names.len() == 1;
        let pages = self.export_pages.clone();
        let locked = self.export_ids.iter().any(|id| self.entries.iter().any(|e| &e.id == id && e.locked_by_password));
        let card = egui::Rect::from_center_size(r.center(), Vec2::new(119.0 * 2.0 + 137.0 + 80.0 + 64.0, 300.0));
        ui.painter().rect_filled(card, 8.0, pal().light);
        let (fmt, keep) = &mut self.export_dialog;
        ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(32.0)), |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Export").size(20.0).color(pal().dark));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(egui::RichText::new("\u{2715}").color(pal().dark)).frame(false)).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(16.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 40.0;
                ui.vertical(|ui| {
                    ui.set_width(119.0);
                    ui.label(egui::RichText::new("Selected").strong().color(pal().dark));
                    if !pages.is_empty() {
                        ui.label(egui::RichText::new(page_selection_string(&pages)).color(pal().dark));
                    }
                    // getDocumentTitles(ids, 5): long names cut to 6 + "..." + 6.
                    for (i, n) in names.iter().enumerate().filter(|_| pages.is_empty()) {
                        if i == 5 {
                            ui.label(egui::RichText::new("...").color(pal().dark));
                            break;
                        }
                        let c: Vec<char> = n.chars().collect();
                        let t = if c.len() > 16 { format!("{}...{}", c[..6].iter().collect::<String>(), c[c.len() - 6..].iter().collect::<String>()) } else { n.clone() };
                        ui.label(egui::RichText::new(t).color(pal().dark));
                    }
                });
                ui.vertical(|ui| {
                    ui.set_width(119.0);
                    ui.label(egui::RichText::new("File format").strong().color(pal().dark));
                    for f in [Format::Pdf, Format::Png, Format::Svg] {
                        // PNG and SVG only for exactly one document.
                        let enabled = f == Format::Pdf || one;
                        ui.add_enabled_ui(enabled, |ui| {
                            if ui.radio(*fmt == f, egui::RichText::new(f.label()).color(pal().dark)).clicked() {
                                *fmt = f;
                            }
                        });
                    }
                });
                ui.vertical(|ui| {
                    ui.set_width(137.0);
                    ui.label(egui::RichText::new("Options").strong().color(pal().dark));
                    if locked && *fmt == Format::Pdf {
                        ui.checkbox(keep, egui::RichText::new("Keep password\nprotection").color(pal().dark));
                    }
                });
            });
            ui.add_space(32.0);
            if ui.add_sized([ui.available_width(), 48.0], egui::Button::new(egui::RichText::new("Export").size(16.0).color(pal().light)).fill(pal().dark)).clicked() {
                go = true;
            }
        });
        if go {
            // saveAs(): PDF of one document asks for a file name; anything else for a folder
            // (accept label "Save items" for PDF, "Place folder here" otherwise, which the
            // portal dialog cannot show).
            let f = self.export_dialog.0;
            self.export_format = Some(f);
            let file = f == Format::Pdf && one;
            let (slot, ctx) = (self.export_folder.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                let picked = if file {
                    // On Windows the folder starts at the Desktop; the portal picks its own here.
                    let d = rfd::AsyncFileDialog::new().set_title("Choose a filename for PDF export").add_filter("PDF files", &["pdf"]);
                    rt.block_on(d.save_file())
                } else {
                    rt.block_on(rfd::AsyncFileDialog::new().set_title("Choose a folder").pick_folder())
                };
                match picked {
                    Some(d) => {
                        *slot.lock().unwrap() = Some(d.path().to_owned());
                        ctx.request_repaint();
                    }
                    // A cancelled picker hands back an empty path: the export is dropped and the
                    // dialog's state reset, as close() would.
                    None => {
                        if file {
                            log::info!("File name not set while exporting PDF");
                        }
                        *slot.lock().unwrap() = Some(std::path::PathBuf::new());
                        ctx.request_repaint();
                    }
                }
            });
            return true;
        }
        if close {
            self.export_close();
        }
        close
    }

    /// ExportDialog.close() without an export: reset() empties the password and the dialogs.
    fn export_close(&mut self) {
        self.export_password.clear();
        self.export_pw.clear();
        self.export_ids.clear();
        self.export_pages.clear();
    }

    /// unlockWithPassword: the worker loads the PDF with it; result 2 is invalidPassword,
    /// anything else counts as loaded (a real load error then shows in the view). A PDF imported
    /// locked gets its pages from this first load (doSetPageCount, import.md 4). An archived
    /// document gets no PasswordTask (FUN_14068a4b0 returns none, "could not set password"):
    /// unlockWithPassword returns false and nothing is emitted, so the dialog stays up with no
    /// message (pdf-password.md 3, step 4).
    fn unlock(&mut self, id: &str, pw: &str) -> Unlock {
        if self.library_dir.as_ref().is_some_and(|dir| crate::thumbs::archived(dir, id)) {
            log::warn!("could not set password");
            return Unlock::Refused;
        }
        let bytes = self.library_dir.as_ref().and_then(|dir| std::fs::read(dir.join(format!("{id}.pdf"))).ok());
        let res = bytes.map(|b| crate::pdf::import_info(&b, Some(pw)));
        if matches!(&res, Some(Err(e)) if e.to_string() == "incorrect password") {
            return Unlock::Invalid;
        }
        if let Some(Ok(info)) = &res
            && self.entries.iter().any(|e| e.id == id && e.page_ids.is_empty())
        {
            let n = info.pages;
            self.quiet_edit("doSetPageCount", |d| crate::library::edit::set_pdf_pages(d, id, n));
        }
        Unlock::Loaded
    }

    /// PasswordDialog in exportLayout (ExportDialog.qml passwordDialogExportComponent): a close
    /// button, the title, "Enter password to export "<name>"" as the field's title (names over
    /// 30 characters keep 15 on each side of "..."), and one wide "Next" button; no Cancel.
    /// Next or Return unlocks; the right password becomes the export password. Close and
    /// Escape close the export dialog too. Returns true when the export dialog closes.
    fn export_password_ui(&mut self, ui: &mut egui::Ui, r: egui::Rect) -> bool {
        let Some(d) = self.export_pw.last_mut() else { return false };
        let mut action = None;
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            action = Some(false);
        }
        let w = 455.0;
        let card = egui::Rect::from_center_size(r.center(), Vec2::new(w + 64.0, 330.0));
        ui.painter().rect_filled(card, 8.0, pal().light);
        let c: Vec<char> = d.name.chars().collect();
        let name = if c.len() > 30 { format!("{}...{}", c[..15].iter().collect::<String>(), c[c.len() - 15..].iter().collect::<String>()) } else { d.name.clone() };
        ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(32.0)), |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Password protected PDF").size(24.0).color(pal().dark));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(egui::RichText::new("\u{2715}").color(pal().dark)).frame(false)).on_hover_text("Close").clicked() {
                        action = Some(false);
                    }
                });
            });
            ui.add_space(24.0);
            ui.label(egui::RichText::new(format!("Enter password to export \"{name}\"")).size(15.0).color(pal().dark));
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut d.text).password(!d.show).desired_width(w - 48.0).min_size(Vec2::new(0.0, 48.0)).font(egui::FontId::proportional(20.0)).text_color(pal().dark).background_color(pal().surface);
                let resp = ui.add(field);
                if d.fresh {
                    resp.request_focus();
                    d.fresh = false;
                }
                if resp.changed() && !d.text.is_empty() {
                    d.invalid = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    action = Some(true);
                }
                let eye = if d.show { "\u{25C9}" } else { "\u{25CE}" };
                if ui.add(egui::Button::new(egui::RichText::new(eye).size(20.0)).frame(false)).on_hover_text(if d.show { "eye_closed" } else { "eye" }).clicked() {
                    d.show = !d.show;
                }
            });
            if d.invalid {
                ui.label(egui::RichText::new("Incorrect password. Please try again.").size(15.0).color(pal().dark));
            }
            ui.add_space(24.0);
            if ui.add_sized([w, 48.0], egui::Button::new(egui::RichText::new("Next").size(16.0).color(pal().light)).fill(pal().dark)).clicked() {
                action = Some(true);
            }
        });
        match action {
            Some(false) => return true,
            Some(true) => {
                let (id, pw) = (d.id.clone(), d.text.clone());
                let res = self.unlock(&id, &pw);
                if res == Unlock::Loaded {
                    // acceptAction: root.password = password; the dialog hides.
                    self.export_password = pw;
                    self.export_pw.pop();
                } else if res == Unlock::Invalid
                    && let Some(d) = self.export_pw.last_mut()
                {
                    d.invalid = true;
                    d.fresh = true;
                }
            }
            None => {}
        }
        false
    }

    /// ExportTask for each document (docs/traces/library.md 12, export.md): the target made
    /// here (a PDF file opened for writing, as beginExport does, or for PNG and SVG a new folder
    /// named by validUniqueFilePath(folder, visibleName, "")), then the pages on a worker
    /// thread, as the DocumentWorker runs them. poll_exports shows the result.
    fn export_documents(&mut self, format: crate::export::Format, folder: &std::path::Path) {
        let Some(dir) = self.library_dir.clone() else { return };
        for id in std::mem::take(&mut self.export_ids) {
            let Some(e) = self.entries.iter().find(|e| e.id == id).cloned() else { continue };
            let req = ExportReq {
                dir: dir.clone(),
                id: e.id.clone(),
                name: e.name.clone(),
                format,
                target: folder.to_owned(),
                // performExport: the password goes only with a locked document, and
                // keepPassword is set only for one (exportFile).
                password: e.locked_by_password.then(|| self.export_password.clone()),
                keep: e.locked_by_password && self.export_dialog.1,
                pages: self.export_pages.clone(),
                held: self.held_scenes(&e.id),
            };
            match req.prepare() {
                Ok(req) => self.exports.push(ExportJob::start(req)),
                Err(err) => {
                    log::warn!("export of {}: {err:#}", e.name);
                    self.toast = Some((format!("Unable to export {} as {}", e.name, format.label()), 0.0));
                    self.toast_pending = true;
                }
            }
        }
        // performExport then root.close(): reset() empties the password and the pages.
        self.export_password.clear();
        self.export_pages.clear();
    }

    /// exportFinished from each worker: "Finished exporting '%1' to '%2'" or "Unable to export
    /// %1 as PNG|SVG|PDF" (ExportTask::onExportCompleted), and the checkmark for 1 s unless the
    /// export was cancelled. Also publishes exportProgress to the tiles.
    fn poll_exports(&mut self, now: f64) {
        let mut i = 0;
        while i < self.exports.len() {
            let Some(res) = self.exports[i].try_result() else {
                i += 1;
                continue;
            };
            let job = self.exports.remove(i);
            let msg = match res {
                Ok(target) => {
                    if !job.aborted {
                        self.library.export_checks.insert(job.id.clone(), now + 1.0);
                    }
                    format!("Finished exporting '{}' to '{}'", job.name, target.display())
                }
                Err(err) => {
                    log::warn!("export of {}: {err:#}", job.name);
                    format!("Unable to export {} as {}", job.name, job.format.label())
                }
            };
            self.toast = Some((msg, 0.0));
            self.toast_pending = true;
        }
        self.library.export_checks.retain(|_, until| *until > now);
        self.library.exports = self.exports.iter().filter(|j| !j.aborted).map(|j| (j.id.clone(), j.progress())).collect();
    }

    /// Entry.abortExport (FUN_140684030): isExporting and the progress clear at once, and the
    /// worker's cancel token stops it before its next page.
    fn abort_export(&mut self, id: &str) {
        for j in self.exports.iter_mut().filter(|j| j.id == id) {
            j.aborted = true;
            j.cancel.store(true, Ordering::SeqCst);
        }
        self.library.exports.remove(id);
    }

    /// Entry.isExporting.
    fn is_exporting(&self, id: &str) -> bool {
        self.exports.iter().any(|j| j.id == id && !j.aborted)
    }

    /// One `<name>.rmdoc` per selected document in `folder`, named by validUniqueFilePath
    /// (ExportTask::execute FUN_14068e4e0, docs/traces/library.md 12).
    fn export_bundles(&mut self, folder: &std::path::Path) {
        let Some(dir) = self.library_dir.clone() else { return };
        for id in std::mem::take(&mut self.export_ids) {
            let Some(e) = self.entries.iter().find(|e| e.id == id) else { continue };
            let out = crate::library::edit::unique_file_path(folder, &e.name, "rmdoc");
            let res = crate::library::edit::export_rmdoc(&dir, &id, &out);
            if let Err(err) = res {
                log::warn!("Unable to export {} as Bundle: {err:#}", e.name);
                // UX-FIX(FUN_140729ed0): see export_rmdoc; the toast names the file it could
                // not read.
                let text = match err.downcast_ref::<crate::library::edit::Unreadable>() {
                    Some(u) => format!("Unable to export {} as Bundle: cannot read {}", e.name, u.0.display()),
                    None => format!("Unable to export {} as Bundle", e.name),
                };
                self.toast = Some((text, 0.0));
                self.toast_pending = true;
            }
        }
    }

    /// Clipboard.hasText for the Paste action: read again off the UI thread when the document
    /// view starts showing or the window regains focus (clip_viewing cleared).
    fn watch_clipboard(&mut self) {
        let viewing = self.document.as_ref().is_some_and(|d| d.overview.is_none());
        if viewing && !self.clip_viewing {
            let flag = self.clip_text.clone();
            std::thread::spawn(move || flag.store(crate::images::clip::Offer::read().has_text(), Ordering::SeqCst));
        }
        self.clip_viewing = viewing;
    }

    /// The images-select and images-place screenshot steps, once the view has a mapping.
    fn shot_image_step(&mut self, ctx: &egui::Context) {
        let Some(place) = self.shot_image else { return };
        let Some(d) = self.document.as_mut() else { return };
        if d.floating_paste_pos(None).is_none() {
            return;
        }
        self.shot_image = None;
        d.set_selection_mode(true);
        if place {
            let (w, h) = (300u32, 200u32);
            let rgba = (0..w * h).flat_map(|i| {
                let (x, y) = (i % w, i / w);
                [(x * 255 / w) as u8, 90, (y * 255 / h) as u8, if (90..110).contains(&y) { 0 } else { 255 }]
            });
            let pic = crate::images::place::Picture { w, h, rgba: rgba.collect(), alpha: true };
            d.place_picture(&pic, (150.0, 750.0));
        } else {
            d.select_image_at((-250.0, 450.0));
        }
        self.document_edits(ctx);
    }

    /// DropManager.handleDropped for an external drop on the grid: importFromUrls into the
    /// current folder, only when every file is supported (supportedFormat). In the Trash the
    /// overlay passes no target (DocumentDropOverlay.qml onEntered, "Drops in Trash should
    /// land in root"), so the files go to the root.
    fn take_drop(&mut self, ctx: &egui::Context) {
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).filter(|p| !p.as_os_str().is_empty()).collect());
        if dropped.is_empty() || !self.logged_in {
            return;
        }
        // imageFileDropArea over a note page in the document view.
        let at = ctx.input(|i| i.pointer.hover_pos());
        let can_edit = self.client_edit;
        if let (Some(d), Some(at)) = (self.document.as_mut(), at)
            && d.overview.is_none()
            && d.view_contains(at)
            && d.accepts_drop(&dropped, can_edit)
        {
            d.drop_files(&dropped, at, can_edit);
            self.document_edits(ctx);
            return;
        }
        if dropped.iter().all(|p| crate::library::edit::is_supported_format(p)) {
            let parent = if self.library.in_trash() { String::new() } else { self.library.dir.clone() };
            self.import_into(dropped, parent);
        } else {
            log::info!("drop refused: unsupported file in {dropped:?}");
        }
    }

    /// importFromUrls (FUN_1404a0b30): each unsupported file logs "unsupported file type: {}"
    /// and is skipped, each supported one goes to the import queue with no options (`source`
    /// "") into the current folder. Drops call import_into with their target; tests call this.
    #[cfg(test)]
    fn import(&mut self, files: Vec<std::path::PathBuf>) {
        let parent = self.library.dir.clone();
        self.import_into(files, parent);
    }

    fn import_into(&mut self, files: Vec<std::path::PathBuf>, parent: String) {
        if !self.import_allowed() {
            return;
        }
        for f in files {
            if !crate::library::edit::is_supported_format(&f) {
                log::warn!("unsupported file type: {}", f.display());
                continue;
            }
            self.importer.enqueue(imports::Job { file: f, parent: parent.clone(), source: "", dropped: true }, self.ui_time);
        }
    }

    /// The edit gate for imports, which run on the queue's thread.
    fn import_allowed(&mut self) -> bool {
        if self.library_dir.is_none() {
            return false;
        }
        if !self.writable {
            // Not the app's behaviour: rmclient's own gate until cloud writes are turned on.
            log::warn!("import: refused, cloud writes are off (RMCLIENT_CLOUD_WRITES=0)");
            self.toast = Some(("Editing is off until cloud writes are turned on".into(), 0.0));
            self.toast_pending = true;
            return false;
        }
        true
    }

    /// The import queue once per frame: ImportProgress' timers, the next job, and a drained
    /// queue's documents handed to the library together (Library::onImported for each), which
    /// reloads it and asks for an entry sync. `block` runs the queue dry (tests).
    fn poll_imports(&mut self, ctx: &egui::Context, now: f64, block: bool) {
        let Some(dir) = self.library_dir.clone() else { return };
        let drained = self.importer.poll(&dir, now, block);
        if let Some(t) = self.importer.progress.tick(now) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((t - now).max(0.0)));
        }
        if self.importer.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        let Some(d) = drained else { return };
        if !d.imported.is_empty() {
            self.edit("imported", |_, _| Ok(()));
        }
        // UX-FIX(FUN_1404a0710, ImportProgress.qml:76): app tells the user nothing when an
        // import fails (a log line, and DocumentImporter.failed only drops the item from
        // ImportProgress, docs/traces/library.md 11); we show a toast in the app's toast style
        // naming the file, because a silent failure looks like a lost file. Drops only; a
        // failed pick or "open with" is logged.
        let failed: Vec<&imports::Job> = d.failed.iter().map(|f| &f.0).filter(|j| j.dropped).collect();
        for (j, e) in &d.failed {
            log::warn!("import failed: {}: {e}", j.file.display());
        }
        if let Some(j) = failed.first() {
            let name = j.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text = if failed.len() == 1 { format!("Unable to import {name}") } else { format!("Unable to import {name} and {} more", failed.len() - 1) };
            self.toast = Some((text, 0.0));
            self.toast_pending = true;
        }
    }

    pub fn with_writable(mut self, w: bool) -> Self {
        self.writable = w;
        self
    }

    /// Where the Language page's choice loads its translation from (main.rs has already
    /// started LanguageSettings from them).
    pub fn with_translations(mut self, dirs: Vec<std::path::PathBuf>) -> Self {
        self.translation_dirs = dirs;
        self
    }

    /// ENHANCEMENT: download and unpack the app's resources on the first frame (main turns it on
    /// when there are none; crate::appres).
    pub fn with_app_resources(mut self, fetch: bool) -> Self {
        self.app_resources = appres::Fetcher::new(fetch);
        self
    }

    /// whatsNewDialog at startup (WhatsNewDialog.qml:25-38): the JSON from the resources
    /// (`:/misc/whatsnew_desktop.json`), and the automatic show with `Get started` when
    /// `showFirstTime` and shouldShowWhatsNew(version) against `WhatsNewVersionRead`.
    pub fn with_whats_new(mut self, resources: Option<&std::path::Path>) -> Self {
        self.whats_new = whatsnew::WhatsNew::from_json(&whatsnew::read_json(resources));
        if self.whats_new.auto_show(crate::store::load_settings().whats_new_version_read.as_deref()) && self.dialog.is_none() {
            self.dialog = Some(Dialog::WhatsNew);
        }
        self
    }

    /// `LanguageSettings.languageCode = code` from the Language page (FUN_14046feb0): on a
    /// change, the translation is active from the next frame and languageCodeChanged's
    /// handler (PlatformApp lambda FUN_140047c40) saves `LanguageCode`. A code whose
    /// translation does not load changes and stores nothing.
    fn set_language(&mut self, code: &str) {
        if crate::i18n::set_language_code(code, &self.translation_dirs) == crate::i18n::Set::Changed {
            let mut st = crate::store::load_settings();
            st.language_code = Some(code.to_owned());
            if let Err(e) = crate::store::save_settings(&st) {
                log::warn!("saving settings: {e:#}");
            }
        }
    }

    /// The client id the authorId derives from: UUIDv5 in the X.500 namespace (setDeviceId
    /// FUN_1404d6290).
    pub fn with_open_with(mut self, data: std::path::PathBuf) -> Self {
        self.open_with = Some(data);
        self
    }

    /// PlatformHelpers::handleDocumentAccepted (the file dialog and "open with"): every file
    /// to the import queue into `parent`, with no format check and `source`
    /// "com.remarkable.windows" (library.rs edit::document_accepted). The app waits for the
    /// library to be ready; rmclient's is loaded before the first frame.
    fn document_accepted(&mut self, files: Vec<std::path::PathBuf>, parent: String) {
        if !self.import_allowed() {
            return;
        }
        for f in files {
            let job = imports::Job { file: f, parent: parent.clone(), source: crate::library::edit::SOURCE_WINDOWS, dropped: false };
            self.importer.enqueue(job, self.ui_time);
        }
    }

    /// Files the import dialog picked and files "open with" handed over, per frame.
    fn take_imports(&mut self, ctx: &egui::Context, now: f64) {
        // FileImportDialog's accept: selection.clear(), then documentAccepted(url, "",
        // currentDirectoryId, false, false) per file (desktop/FileImportDialog.qml:14-18).
        let picked = self.picked.lock().unwrap().take();
        if let Some(files) = picked {
            self.library.selection.clear();
            let parent = self.library.dir.clone();
            self.document_accepted(files, parent);
        }
        // FileImporterWindows' timer: the files "open with" handed over go to My files.
        if let Some(data) = self.open_with.clone() {
            if now >= self.open_with_due {
                self.open_with_due = now + 1.0;
                let files = crate::openwith::take(&data);
                if !files.is_empty() {
                    self.document_accepted(files, String::new());
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((self.open_with_due - now).max(0.0)));
        }
    }

    pub fn with_client_id(mut self, id: &str) -> Self {
        self.author = crate::pageedit::uuid_v5(&crate::pageedit::X500, id.as_bytes());
        self
    }

    /// Runs a library edit, reloads the entries and asks for a sync run so the change goes up.
    /// The app's edit methods set the entry's store-on-unlock flag; the unlock runs
    /// storeChangesAndUpload, whose 0 ms entryUploadTimer emits Entry::uploadRequested, which
    /// Backend and Library forward as entryUploadRequested(id) to requestEntrySync
    /// (docs/traces/document-open.md 4). So the entry sync is requested on the next event-loop
    /// pass; the helper then starts it about 100 ms later (ISSUES.md, Sync).
    fn edit(&mut self, what: &str, f: impl FnOnce(&std::path::Path, &[crate::library::Entry]) -> anyhow::Result<()>) {
        self.edit_upload(what, f, true);
    }

    fn edit_upload(&mut self, what: &str, f: impl FnOnce(&std::path::Path, &[crate::library::Entry]) -> anyhow::Result<()>, upload: bool) {
        let Some(dir) = self.library_dir.clone() else { return };
        if !self.writable {
            // Not the app's behaviour: rmclient's own gate until cloud writes are turned on.
            log::warn!("{what}: refused, cloud writes are off (RMCLIENT_CLOUD_WRITES=0)");
            self.toast = Some(("Editing is off until cloud writes are turned on".into(), 0.0));
            self.toast_pending = true;
            return;
        }
        if let Err(e) = f(&dir, &self.entries) {
            log::warn!("{what}: {e:#}");
        }
        let before = std::mem::replace(&mut self.entries, crate::library::load(&dir));
        crate::template::sync_custom(&dir, &self.entries);
        // entryTimestampModified: updateInactivity for the entries the edit touched.
        self.inactivity.update_all(&self.entries, crate::sync_report::now_ms());
        self.library_notifications(&before);
        // An entry sync for the entries the edit changed, added or removed (requestEntrySync
        // FUN_140137620, reached through entryUploadRequested as above).
        let mut ids: Vec<String> = self.entries.iter().filter(|e| !before.contains(e)).map(|e| e.id.clone()).collect();
        ids.extend(before.iter().filter(|b| !self.entries.iter().any(|e| e.id == b.id)).map(|b| b.id.clone()));
        if let Some(tx) = self.sync_kick.as_ref().and_then(|k| k.lock().unwrap().clone())
            && upload
            && !ids.is_empty()
        {
            tx.send(crate::sync::Request { logout: false, entries: ids }).ok();
        }
    }

    /// A full sync request (setProtocolFlag leaving Limited, FUN_140137ec0 "full sync
    /// requested").
    /// CheckSyncDialog's button: onDevice = false, then startCheck with its four tests. The
    /// http manager's link state is not modelled (LinkProvider, docs/traces/handwriting.md), so
    /// rmclient counts as online, as the app does without a reachability backend. The sync
    /// helper exists while the sync service runs (logged in); the library is ready once its
    /// folder is set.
    fn start_check(&mut self) {
        self.checker.on_device = false;
        let inputs = checker::Inputs {
            online: true,
            token: !self.user_id.is_empty(),
            sync: self.sync_kick.as_ref().is_some_and(|k| k.lock().unwrap().is_some()),
            library: self.library_dir.is_some(),
        };
        if self.checker.start(&inputs) == checker::Do::InternetCheck
            && let Some(tx) = &self.requests
        {
            tx.send(crate::auth::Request::InternetCheck).ok();
        }
    }

    /// The checker's syncStatusChanged and progressCounts connections.
    fn checker_sync(&mut self, s: &crate::engine::SyncState, _now: f64) {
        use crate::engine::SyncState;
        match s {
            SyncState::Syncing => self.checker.sync_status(0, ""),
            SyncState::Done => self.checker.sync_status(1, ""),
            SyncState::Failed { status, detail } => self.checker.sync_status(*status, detail),
            // progressCounts only change while a run's phase is set, so its state reads
            // "Syncing" or "Syncing (throttled)".
            SyncState::Progress(c) => self.checker.progress(if c.throttled { "Syncing (throttled)" } else { "Syncing" }, c.transferred, c.scheduled),
        }
    }

    fn request_full_sync(&self) {
        log::info!("full sync requested");
        if let Some(tx) = self.sync_kick.as_ref().and_then(|k| k.lock().unwrap().clone()) {
            tx.send(crate::sync::Request::default()).ok();
        }
    }

    /// ContentEntriesBase.qml:455-503: a tile turning selected with status ExcludedFromSync
    /// starts selectedInactiveDelayTimer (PlatformHelpers.doubleClickInterval, so a double
    /// click that opens the document shows nothing); when it fires with a selection, Navigator
    /// shows SelectedInactiveWarning if Settings.showInactiveWarning (dialogs.md 3.10).
    fn selected_inactive(&mut self, ui: &mut egui::Ui) {
        let now = ui.input(|i| i.time);
        let sel = self.library.selection.clone();
        let newly = sel.iter().any(|id| !self.last_selection.contains(id) && self.library.excluded.contains(id));
        self.last_selection = sel;
        if newly && self.inactive_timer.is_none() {
            // Qt's doubleClickInterval on Windows is the system's, 500 ms by default.
            self.inactive_timer = Some(now + 0.5);
        }
        if let Some(t) = self.inactive_timer {
            if now >= t {
                self.inactive_timer = None;
                if !self.library.selection.is_empty() && crate::store::load_settings().show_inactive_warning.unwrap_or(true) {
                    self.inactive_sheet = Some(false);
                }
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(t - now));
            }
        }
        let Some(mut dont_show) = self.inactive_sheet else { return };
        let full = ui.max_rect();
        let r = egui::Rect::from_min_max(egui::pos2(full.left() + self.library.sidebar_width, full.bottom() - 365.0), full.max);
        let mut close = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
            ui.painter().rect_filled(r, 0.0, pal().dark);
            let light = pal().light;
            let icon = egui::pos2(r.left() + 95.0, r.top() + 23.0);
            ui.painter().circle_stroke(icon + Vec2::splat(16.0), 14.0, egui::Stroke::new(2.0, light));
            ui.painter().text(icon + Vec2::splat(16.0), egui::Align2::CENTER_CENTER, "i", egui::FontId::proportional(18.0), light);
            let x = icon.x + 32.0 + 32.5;
            let mut y = r.top() + 23.0;
            ui.painter().text(egui::pos2(x, y), egui::Align2::LEFT_TOP, "Cloud limit reached", egui::FontId::proportional(20.0), light);
            y += 24.0 + 23.0;
            let text = "Without Connect, documents stop syncing after 50 days of inactivity. \nReactivate cloud storage and sync documents across all devices by subscribing at my.remarkable.com";
            let g = ui.painter().layout(text.into(), egui::FontId::proportional(15.0), light, 409.0);
            ui.painter().galley(egui::pos2(x, y), g, light);
            y += 84.0 + 36.0;
            let cb = egui::Rect::from_min_size(egui::pos2(x, y), Vec2::new(409.0, 24.0));
            let resp = ui.interact(cb, ui.scope_id().with("inactive-dont-show"), egui::Sense::click());
            if resp.clicked() {
                dont_show = !dont_show;
            }
            let bx = egui::Rect::from_min_size(cb.min, Vec2::splat(20.0));
            ui.painter().rect_stroke(bx, 2.0, egui::Stroke::new(1.5, light), egui::StrokeKind::Inside);
            if dont_show {
                ui.painter().rect_filled(bx.shrink(4.0), 1.0, light);
            }
            ui.painter().text(egui::pos2(bx.right() + 10.0, bx.center().y), egui::Align2::LEFT_CENTER, "Don't show this message again", egui::FontId::proportional(15.0), light);
            y += 24.0 + 33.0;
            let bw = 213.0;
            let left = r.center().x - bw - 7.5;
            for (i, label) in ["Confirm", "Cancel"].into_iter().enumerate() {
                let b = egui::Rect::from_min_size(egui::pos2(left + i as f32 * (bw + 15.0), y), Vec2::new(bw, 48.0));
                let resp = ui.interact(b, ui.scope_id().with(("inactive-btn", i)), egui::Sense::click());
                // Confirm is the plain (light on dark) button, Cancel the inverted one.
                let (fill, fg) = if i == 1 { (light, pal().dark) } else { (pal().dark, light) };
                ui.painter().rect_filled(b, 4.0, fill);
                ui.painter().rect_stroke(b, 4.0, egui::Stroke::new(1.0, light), egui::StrokeKind::Inside);
                ui.painter().text(b.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(16.0), fg);
                if resp.clicked() {
                    close = Some(i);
                }
            }
        });
        self.inactive_sheet = Some(dont_show);
        if let Some(i) = close {
            if dont_show {
                let mut st = crate::store::load_settings();
                st.show_inactive_warning = Some(false);
                if let Err(e) = crate::store::save_settings(&st) {
                    log::warn!("saving settings: {e:#}");
                }
            }
            self.inactive_sheet = None;
            if i == 1 {
                // viewSubscriptionClicked: DocumentSelection.clear().
                self.library.selection.clear();
            }
        }
    }

    /// LibraryHelpers.qml's Library connections (library.md 10.4): entriesTrashed,
    /// entriesRestored and entriesDeleted, each shown for Values.popupTimeout (4000 ms).
    /// moveEntriesToTrash and restoreEntriesFromTrash emit once with every entry moved (facade
    /// FUN_1404839e0, FUN_140483950); deleteEntries calls deleteEntry for each entry on its
    /// to-delete list, folder contents included, and each purge emits entriesDeleted with that
    /// one id (purgeEntry FUN_1404d4860), so "%n item(s) were deleted", which counts signals
    /// within one popupTimeout window, counts the entries deleted. It has no English
    /// translation, so it shows as written (docs/traces/library.md 14). Names are not
    /// middle-elided to half the content width as the app does.
    fn library_notifications(&mut self, before: &[crate::library::Entry]) {
        use crate::library::TRASH_ID;
        let now = self.ui_time;
        let moved = |into: bool| -> Vec<&crate::library::Entry> {
            self.entries
                .iter()
                .filter(|e| before.iter().any(|b| b.id == e.id && (b.parent == TRASH_ID) != into && (e.parent == TRASH_ID) == into))
                .collect()
        };
        let line = |v: &[&crate::library::Entry], one: &str, many: &str| match v {
            [e] => one.replace("%1", &e.name),
            _ => many.replace("%1", &v.len().to_string()),
        };
        let trashed = moved(true);
        let restored = moved(false);
        let mut msg = None;
        if !trashed.is_empty() {
            msg = Some(line(&trashed, "\"%1\" was moved to Trash", "%1 items were moved to Trash"));
        }
        if !restored.is_empty() {
            msg = Some(line(&restored, "\"%1\" was restored to My files", "%1 items were restored to My files"));
        }
        let gone = before.iter().filter(|b| !self.entries.iter().any(|e| e.id == b.id)).count();
        if gone > 0 {
            if now >= self.deleted_window_until {
                self.deleted_window_until = now + TOAST_SECS;
                self.deleted_items = 0;
            }
            self.deleted_items += gone as u32;
            msg = Some(format!("{} item(s) were deleted", self.deleted_items));
        }
        if let Some(m) = msg {
            self.toast = Some((m, 0.0));
            self.toast_pending = true;
        }
    }

    /// Where login, token and logout requests go, and where Authentication's events come from.
    pub fn with_auth(mut self, tx: UnboundedSender<Request>, rx: Receiver<AuthEvent>) -> Self {
        self.requests = Some(tx);
        self.auth_events = Some(rx);
        self
    }

    fn auth_event(&mut self, ctx: &egui::Context, e: AuthEvent) {
        // logoutBlocker hides on Authentication.loggedInChanged (LogoutConfirmDialog.qml:39-41).
        if matches!(e, AuthEvent::LoggedOut | AuthEvent::LoginFinished { .. }) {
            self.logout_cover = false;
        }
        match e {
            AuthEvent::LoginFinished { result, message, error } => match error {
                // loggedIn: the wizard hides unless the account has no tablet.
                None => self.logged_in = true,
                // loggedInChanged with loginResult not Ok: handleErrorMessage.
                Some(detail) if result != crate::api::LoginResult::Ok => {
                    if let Some(t) = self.wizard.handle_error(result, &message, &detail) {
                        self.toast(ctx, &t, LOGIN_TOAST_SECS);
                    }
                }
                // loginResult Ok: the app does nothing here (UX-FIX in login.rs generic_failure).
                Some(detail) => {
                    let t = self.wizard.generic_failure(&detail);
                    self.toast(ctx, &t, LOGIN_TOAST_SECS);
                }
            },
            AuthEvent::UserTokenErrorMessage(body) => {
                let t = self.wizard.user_token_error(&body);
                self.toast(ctx, &t, LOGIN_TOAST_SECS);
            }
            AuthEvent::DeviceMissing(m) => {
                self.device_missing = m;
                self.wizard.device_missing_changed(self.logged_in, m);
            }
            AuthEvent::UserToken(raw) => {
                if let Ok(t) = crate::api::UserToken::parse(&raw) {
                    (self.name, self.email) = t.profile();
                    self.user_id = t.user_id();
                    // requestProtocol(flag, accountCreatedAt) on each new user token.
                    let now = ctx.input(|i| i.time);
                    if self.inactivity.set_protocol(t.protocol_flag(), t.created_at_ms(), &self.entries, now, crate::sync_report::now_ms()) {
                        self.request_full_sync();
                    }
                    // parseScopes on every new user token (featuretoggles.cpp).
                    self.client_edit = t.client_edit();
                }
            }
            AuthEvent::InternetCheck(r) => {
                let now = ctx.input(|i| i.time);
                if self.checker.internet_reply(r, now) == checker::Do::RequestSync {
                    self.request_full_sync();
                }
                if let Some(t) = self.checker.due() {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64((t - now).max(0.0)));
                }
            }
            AuthEvent::LoggedOut => {
                // Logout step 1 (FUN_1404ca160, sync-cloud.md row 12): every open document's
                // worker has its export cancel token (+0x6d8) tripped, without abortExport, so
                // running exports stop before their next page and finish as cancelled ones do.
                for j in &self.exports {
                    j.cancel.store(true, Ordering::SeqCst);
                }
                self.logged_in = false;
                self.device_missing = false;
                self.email.clear();
                self.name.clear();
                self.user_id.clear();
                // Logout tears down the sync helper with its flag, timer and badges; no sync.
                self.inactivity = crate::inactive::Inactivity::default();
                // Clearing the user token empties the scopes, so clientEdit goes false.
                self.client_edit = false;
                self.wizard.signed_out();
                self.settings.hide();
                self.library = library::Library::with_settings();
                // Logout clears the library on disk (auth.rs); drop the old user's entries too.
                // APPROX: a 401/403 on user/new runs only Authentication::logout, which leaves
                // the library, exports and sync helper alone; this one event resets the UI for
                // both (ISSUES.md Sync).
                self.entries.clear();
                self.dialog = None;
            }
        }
    }

    fn send(&self, c: Cmd) {
        self.cmds.send(c).ok();
    }

    fn request(&self, r: Request) {
        match &self.requests {
            Some(tx) => {
                tx.send(r).ok();
            }
            None => log::warn!("no handler for {r:?} yet"),
        }
    }

    fn toast(&mut self, ctx: &egui::Context, text: &str, secs: f64) {
        self.toast = Some((text.into(), ctx.input(|i| i.time) + secs));
    }

    fn open_url(&self, url: &str) {
        // PlatformHelpers.openUrl: QDesktopServices::openUrl, the system browser: xdg-open on
        // Linux, as Qt's does; the system's handler (ShellExecute, NSWorkspace) elsewhere.
        #[cfg(all(unix, not(target_os = "macos")))]
        let r = std::process::Command::new("xdg-open").arg(url).spawn().map(drop);
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let r = webbrowser::open(url);
        if let Err(e) = r {
            log::warn!("cannot open {url}: {e}");
        }
    }

    /// The window state ActionManager reads (main.qml:105-127).
    fn ctx(&self) -> Ctx {
        let wizard_visible = login::Wizard::active(self.logged_in, self.device_missing);
        // screenShareOn: active or initialized or either dialog visible (main.qml:83).
        let screen_share_on = self.active || self.accept_dialog || self.disconnect_dialog;
        let blocking = matches!(
            self.dialog,
            Some(Dialog::Export | Dialog::About | Dialog::Naming(_) | Dialog::LogoutConfirm)
        );
        Ctx {
            active: !blocking && !wizard_visible && !self.settings.open() && !screen_share_on && !self.recovery.visible && !self.onboarding.visible,
            // The document view is the only viewer in this build; not while its page overview
            // shows (main.qml:111).
            viewing: self.document.as_ref().is_some_and(|d| d.overview.is_none()),
            page_overview: self.document.as_ref().is_some_and(|d| d.overview.is_some()),
            overview: self.overview_enabled(screen_share_on),
            screen_share_on,
            search_view_visible: self.library.search_visible,
            document_visible: self.document.is_some(),
            doc: self.document.as_ref().map(|d| actions::DocCtx {
                scale_factor: d.scale_factor,
                note_page: d.note_page(),
                selection_mode: d.selection_mode,
                selection_visible: d.selection_visible(),
                undo_available: d.undo_available(),
                redo_available: d.redo_available(),
                clipboard_items: !self.scene_clip.is_empty(),
                // APPROX: a change of the system clipboard after an item copy is seen only
                // when a paste reads it (clip_mark).
                items_last: !self.scene_clip.is_empty() && self.clip_mark.is_some(),
                text_selection: d.text_selection(),
                cursor_active: d.text.active,
                clipboard_text: self.clip_text.load(Ordering::SeqCst),
                background_visible: d.background_visible_loaded(),
                has_template: d.doc.templates.get(d.current).is_none_or(|t| t != layers::DEFAULT_TEMPLATE),
            }),
            // Every main-window dialog, sheet and popup rmclient draws (Screen Share's live view
            // is its own window and leaves the main window's focus alone).
            modal: self.dialog.is_some() || wizard_visible || self.settings.open() || self.recovery.visible || self.accept_dialog || self.disconnect_dialog || self.onboarding.visible,
            logged_in: self.logged_in,
            can_edit_documents: self.client_edit,
            filter: Some(self.library.filter),
            in_trash: self.library.in_trash(),
            at_root: !self.library.in_trash(),
            // entryIds: collectionModel's and entryModel's ids.
            entry_count: {
                let (f, d) = self.library.view(&self.entries);
                f.len() + d.len()
            },
            grid_zoom: self.library.grid_zoom,
            main_fullscreen: self.main_fullscreen,
            sel: actions::Sel {
                size: self.library.selection.len(),
                includes_folders: self
                    .library
                    .selection
                    .iter()
                    .any(|id| self.entries.iter().any(|e| &e.id == id && e.kind == crate::library::Kind::Collection)),
                includes_exporting: self.library.selection.iter().any(|id| self.is_exporting(id)),
                copy_count: self.clip.as_ref().map_or(0, |c| c.ids.len()),
                moving_into_own_folder: self.clip.as_ref().is_some_and(|c| c.cut && c.parent == self.library.dir),
                has_window: self.library.selection.first().is_some_and(|id| self.document_window(id).is_some()),
                includes_only_pinned: !self.library.selection.is_empty()
                    && self.library.selection.iter().all(|id| self.entries.iter().any(|e| &e.id == id && e.pinned)),
                ..Default::default()
            },
            moving_pages: false,
            tag_pages_selected: !self.library.page_selection.is_empty(),
        }
    }

    /// An action's trigger (the default handler and the instance onTriggered handlers).
    fn run(&mut self, ctx: &egui::Context, a: A) {
        let c = self.ctx();
        if !actions::props(a, &c).enabled {
            return;
        }
        match a {
            A::FullScreen => self.toggle_active_fullscreen(ctx),
            // PageOverview.handleAction's page edits (main.md 11.1, 11.2).
            A::CreateNew if c.page_overview => self.page_add(ctx),
            // DocumentViewport.handleAction's createNewAction (main.md 10.2).
            A::CreateNew if c.doc.is_some() => self.view_add_page(ctx),
            A::Duplicate if c.page_overview => self.page_duplicate(),
            A::Cut if c.page_overview => self.page_clip_set(overview::ClipAction::Cut),
            A::Copy if c.page_overview => self.page_clip_set(overview::ClipAction::Copy),
            A::Delete if c.page_overview => self.page_delete_asked(),
            A::Tag if c.page_overview => self.page_tag(),
            A::Paste if c.page_overview => {
                let index = self.document.as_ref().map_or(0, |d| {
                    let ov = d.overview.as_ref().unwrap();
                    ov.selection.last().map_or(d.doc.pages.len(), |l| l + 1)
                });
                self.page_move_to(index);
            }
            // PageOverview.handleAction: the grid zoom, select all (main.md 11.1).
            A::ZoomIn | A::ZoomOut | A::ZoomReset | A::SelectAll if c.page_overview => {
                let z = self.library.grid_zoom;
                match a {
                    A::ZoomIn => _ = self.library.set_zoom(z + 1.0),
                    A::ZoomOut => _ = self.library.set_zoom(z - 1.0),
                    A::ZoomReset => _ = self.library.set_zoom(1.0),
                    _ => {
                        let tags = self.overview_tags();
                        if let Some(d) = self.document.as_mut() {
                            let n = d.doc.pages.len();
                            let ov = d.overview.as_mut().unwrap();
                            let model = ov.model(n, &tags);
                            ov.select_all(&model);
                        }
                    }
                }
            }
            A::ZoomIn if self.document.is_some() => self.document.as_mut().unwrap().zoom_in(),
            A::ZoomOut if self.document.is_some() => self.document.as_mut().unwrap().zoom_out(),
            A::ZoomReset if self.document.is_some() => self.document.as_mut().unwrap().set_zoom(1.0),
            A::FitToWidth if self.document.is_some() => self.document.as_mut().unwrap().fit(true),
            A::FitToHeight if self.document.is_some() => self.document.as_mut().unwrap().fit(false),
            A::ZoomIn => {
                self.library.set_zoom(self.library.grid_zoom + 1.0);
            }
            A::ZoomOut => {
                self.library.set_zoom(self.library.grid_zoom - 1.0);
            }
            A::ZoomReset => {
                self.library.set_zoom(1.0);
            }
            A::SignOut => {
                // LoginWizard clears its code field when the action triggers.
                self.wizard.code.clear();
                // signOutAction (ActionManager.qml:340-349): an open document view hides first,
                // as its own Close does, before the confirmation shows.
                if self.document.is_some() {
                    self.hide_document(ctx);
                }
                self.dialog = Some(Dialog::LogoutConfirm);
            }
            A::OpenSupportPage => self.open_url("https://support.remarkable.com"),
            A::JoinScreenShare => self.send(Cmd::JoinActive),
            A::About => self.dialog = Some(Dialog::About),
            // checkForUpdatesAction: enableAppStoresNudge is false off macOS, so
            // canUpdateThroughSparkle() ? checkForUpdate() : nothing.
            A::CheckForUpdates => {
                if self.updater.enabled() {
                    self.updater.check_now(&ctx);
                }
            }
            A::WhatsNew => self.dialog = Some(Dialog::WhatsNew),
            // onTag: Library.tagLabels(), the tags of every selected entry, show().
            // FileImportDialog (desktop/FileImportDialog.qml:8-9): the portal's file picker, then
            // documentAccepted per file into the current folder (document_accepted).
            A::ImportFiles => {
                let (slot, ctx) = (self.picked.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                    let files = rt.block_on(
                        rfd::AsyncFileDialog::new()
                            .set_title("Select files to import")
                            .add_filter("Document files", &["pdf", "epub", "rmdoc"])
                            .pick_files(),
                    );
                    if let Some(files) = files {
                        *slot.lock().unwrap() = Some(files.into_iter().map(|f| f.path().to_owned()).collect());
                        ctx.request_repaint();
                    }
                });
            }
            // exportAsRmBundle(selection.ids): only the folder dialog ("Choose a folder", accept
            // label "Place folder here"), then one .rmdoc per document.
            A::ExportRmBundle => {
                self.export_ids = self.library.selection.clone();
                self.export_format = None;
                let (slot, ctx) = (self.export_folder.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                    if let Some(f) = rt.block_on(rfd::AsyncFileDialog::new().set_title("Choose a folder").pick_folder()) {
                        *slot.lock().unwrap() = Some(f.path().to_owned());
                        ctx.request_repaint();
                    }
                });
            }
            A::Tag => {
                let mut per_entry: Vec<Vec<String>> = self
                    .library
                    .selection
                    .iter()
                    .filter_map(|id| self.entries.iter().find(|e| &e.id == id))
                    .map(|e| e.tags.iter().map(|t| t.0.clone()).collect())
                    .collect();
                // TagsView.tagAction: each selected page's tags count like an entry's.
                let pages = crate::library::tagged_pages(&self.entries);
                for sel in &self.library.page_selection {
                    if let Some(p) = pages.iter().find(|p| (&p.doc, p.page) == (&sel.0, sel.1 as i64)) {
                        per_entry.push(p.tags.clone());
                    }
                }
                self.tag_popup = sheets::TagPopup::show(&crate::library::tag_labels(&self.entries), &per_entry);
                self.dialog = Some(Dialog::Tags);
            }
            A::CreateCollection => {
                self.naming_text = crate::library::unique_visible_name(&self.entries, "Folder");
                self.naming_fresh = true;
                self.dialog = Some(Dialog::Naming("New folder"));
            }
            // NavigatorSelection.bookmark(): togglePinned, then clear only in the Favorites view.
            A::Bookmark => {
                let ids = self.library.selection.clone();
                self.edit("togglePinned", |d, all| crate::library::edit::toggle_pinned(d, all, &ids));
                if self.library.filter == actions::Filter::Favorites {
                    self.library.selection.clear();
                }
            }
            // DocumentViewport.handleAction's selection and undo cases (DocumentViewport.qml
            // 478-535, 644-670).
            A::Undo if c.viewing => {
                if let Some(d) = self.document.as_mut() {
                    d.undo();
                }
                self.document_edits(ctx);
            }
            A::Redo if c.viewing => {
                if let Some(d) = self.document.as_mut() {
                    d.redo();
                }
                self.document_edits(ctx);
            }
            // copyAction: the items when the selection handler shows, else copySelectedText,
            // whose textCopied sets Clipboard.text (DocumentViewport.qml:1344).
            A::Copy if c.viewing => {
                if let Some(d) = self.document.as_mut() {
                    if d.selection_visible() {
                        self.scene_clip = d.clone_selection();
                        self.clip_mark = Some(crate::images::clip::Offer::read().mark());
                    } else if let Some(t) = d.copy_text() {
                        self.set_clipboard_text(t);
                    }
                }
            }
            A::Cut if c.viewing => {
                if let Some(d) = self.document.as_mut() {
                    if d.selection_visible() {
                        self.scene_clip = d.clone_selection();
                        self.clip_mark = Some(crate::images::clip::Offer::read().mark());
                        d.delete_selection();
                    } else {
                        let mut outs = Vec::new();
                        if let Some(t) = d.cut_text(ctx.input(|i| i.time), &mut outs) {
                            self.set_clipboard_text(t);
                        }
                    }
                }
                self.document_edits(ctx);
            }
            // pasteAction.onTriggered (DocumentViewport.qml 1061-1096): the items when the last
            // copy was of items, else on a note page pasteClipboardData.
            A::Paste if c.viewing => {
                let pointer = ctx.input(|i| i.pointer.hover_pos());
                let offer = crate::images::clip::Offer::read();
                self.clip_text.store(offer.has_text(), Ordering::SeqCst);
                let items_last = !self.scene_clip.is_empty() && self.clip_mark == Some(offer.mark());
                if let Some(d) = self.document.as_mut() {
                    if items_last {
                        // Not built: in text mode the app calls insertItemsAtCursorPosition
                        // (slot 123) instead of pasteLines.
                        d.paste_items(&self.scene_clip, pointer);
                    } else if d.note_page() && c.can_edit_documents {
                        self.clip_mark = None;
                        Self::paste_clipboard_data(d, &offer, self.text_clip.as_ref(), true, pointer, ctx.input(|i| i.time));
                    }
                }
                self.document_edits(ctx);
            }
            // pasteWithoutFormattingAction: pasteClipboardData(MatchStyle).
            A::PasteWithoutFormatting if c.viewing => {
                let pointer = ctx.input(|i| i.pointer.hover_pos());
                let offer = crate::images::clip::Offer::read();
                self.clip_text.store(offer.has_text(), Ordering::SeqCst);
                if let Some(d) = self.document.as_mut().filter(|d| d.note_page() && c.can_edit_documents) {
                    Self::paste_clipboard_data(d, &offer, self.text_clip.as_ref(), false, pointer, ctx.input(|i| i.time));
                }
                self.document_edits(ctx);
            }
            A::DeleteSelection => {
                if let Some(d) = self.document.as_mut() {
                    d.delete_selection();
                }
                self.document_edits(ctx);
            }
            A::ConvertSelectionToText => self.convert_selection(ctx),
            A::Rename => self.library.start_rename(&self.entries),
            A::Restore => {
                let ids = std::mem::take(&mut self.library.selection);
                self.edit("restoreEntriesFromTrash", |d, _| crate::library::edit::restore(d, &ids));
            }
            // deleteAction: in Trash ask first, elsewhere move to the trash.
            A::Delete => {
                if c.is_trash() {
                    let many = self.library.selection.len() > 1;
                    self.dialog = Some(Dialog::ConfirmDelete(if many { "Delete items permanently?" } else { "Delete item permanently?" }));
                } else {
                    let ids = std::mem::take(&mut self.library.selection);
                    self.edit("moveEntriesToTrash", |d, _| crate::library::edit::trash(d, &ids));
                }
            }
            A::EmptyTrash => {
                let (f, d) = self.library.view(&self.entries);
                self.library.selection = f.iter().chain(d.iter()).map(|e| e.id.clone()).collect();
                self.dialog = Some(Dialog::ConfirmDelete("Empty trash?"));
            }
            A::Cut => {
                self.clip = Some(Clip { ids: std::mem::take(&mut self.library.selection), parent: self.library.dir.clone(), cut: true });
            }
            A::Copy => {
                self.clip = Some(Clip { ids: self.library.selection.clone(), parent: self.library.dir.clone(), cut: false });
            }
            // paste(): a Cut moves the ids here once; then the clipboard becomes a Copy of them
            // (clearOrCopyClipboard). Pasting a Copy clones (cloneEntry, not built yet).
            A::Paste => {
                let Some(clip) = self.clip.clone() else {
                    log::warn!("Invalid paste(): No data");
                    return;
                };
                let target = self.library.dir.clone();
                if clip.cut {
                    if clip.parent != target {
                        self.edit("moveEntries", |d, _| crate::library::edit::move_entries(d, &clip.ids, &target));
                    }
                } else {
                    // cloneEntry(id, current folder) per id.
                    self.edit("cloneEntry", |d, _| {
                        for id in &clip.ids {
                            // Each clone sees the ones before it, so uniqueVisibleName holds.
                            let all = crate::library::load(d);
                            if let Err(e) = crate::library::edit::clone(d, &all, id, &target) {
                                log::warn!("Failed to clone entry {id:?}: {e:#}");
                            }
                        }
                        Ok(())
                    });
                }
                self.clip = Some(Clip { cut: false, ..clip });
            }
            A::CreateNew => {
                self.naming_text = crate::library::unique_visible_name(&self.entries, "Notebook");
                self.naming_fresh = true;
                self.naming_cover = -1;
                self.dialog = Some(Dialog::Naming("New notebook"));
            }
            A::CreateQuicksheet => self.create_quicksheet(ctx),
            A::Export => {
                // While viewing, DocumentView's onExportFiles opens page mode on the current
                // page (main.qml's handler is off then); else open(selection, []). None selected
                // warns and stays closed.
                // In the page overview its exportAction opens it on the selected pages.
                let (docs, pages): (Vec<String>, Vec<usize>) = match &self.document {
                    Some(d) if d.overview.is_some() => (vec![d.id.clone()], d.overview.as_ref().unwrap().selection.clone()),
                    Some(d) => (vec![d.id.clone()], vec![d.current]),
                    None => (self.library.selection.iter().filter(|id| self.entries.iter().any(|e| &e.id == *id && e.kind == crate::library::Kind::Document)).cloned().collect(), Vec::new()),
                };
                self.export_open(docs, pages);
            }
            // closeAction (childwin.rs close_action).
            A::Close => self.close_action(ctx),
            // openWindowAction: openDocumentInWindow(Library.entryForId(selection.ids[0])).
            A::OpenWindow => {
                if let Some(id) = self.library.selection.first().cloned() {
                    self.open_document_in_window(ctx, &id);
                }
            }
            // DocumentViewport.handleAction's formatting actions, on while the cursor is active
            // (DocumentViewport.qml 546-608): cycleParagraphStyle or setTextStyle.
            A::Title | A::Subheading | A::Subheading2 | A::Paragraph | A::Bulletpoint | A::NumberedList | A::Checkbox | A::Bold | A::Italic if c.viewing => {
                use crate::textedit::{CharStyle, ParagraphStyle};
                let k = match a {
                    A::Title => textmode::Key::Style(ParagraphStyle::TITLE),
                    A::Subheading => textmode::Key::Style(ParagraphStyle::SUBHEADING),
                    A::Subheading2 => textmode::Key::Style(ParagraphStyle::SUBHEADING2),
                    A::Paragraph => textmode::Key::Style(ParagraphStyle::PARAGRAPH),
                    A::Bulletpoint => textmode::Key::Style(ParagraphStyle::BULLET),
                    A::NumberedList => textmode::Key::Style(ParagraphStyle::NUMBERED),
                    A::Checkbox => textmode::Key::Style(ParagraphStyle::CHECKBOX),
                    A::Bold => textmode::Key::Char(CharStyle::Bold),
                    _ => textmode::Key::Char(CharStyle::Italic),
                };
                self.text_action(ctx, k);
            }
            // selectAllAction in the document view (DocumentViewport.qml:539-545): its enabled
            // is the instance binding's !searchViewVisible (ActionManager.qml:457), so it is on
            // outside text mode too, where selectText selects the root text once text mode has
            // focused it on this page (Document::text_action).
            A::SelectAll if c.viewing => self.text_action(ctx, textmode::Key::SelectAll),
            // Formatting actions have no trigger in the library; Numbered list does nothing.
            A::Title
            | A::Subheading
            | A::Subheading2
            | A::Paragraph
            | A::Bulletpoint
            | A::NumberedList
            | A::Checkbox
            | A::Bold
            | A::Italic => {}
            // hideTemplateAction (DocumentViewport.qml:626-632): setBackgroundVisible(!backgroundVisible).
            A::HideTemplate => {
                if let Some(d) = self.document.as_ref().filter(|d| d.overview.is_none()) {
                    let v = !d.background_visible_loaded();
                    let now = self.now();
                    self.layer_op(layers::Op::SetBackgroundVisible(v), now);
                }
            }
            other => log::info!("{other:?}: not built yet"),
        }
    }

    /// Where sync writes the library; its entries load now and after each run.
    pub fn with_library(mut self, dir: std::path::PathBuf) -> Self {
        // The load timer's cleanupIntermediateFiles, before requestLoadLibrary.
        crate::pageedit::cleanup_intermediate_files(&dir);
        // loadLibrary's per-entry writes (loadEntryWithCache), then the entries themselves.
        crate::library::load_entry_writes(&dir, self.author);
        self.entries = crate::library::load(&dir);
        crate::template::sync_custom(&dir, &self.entries);
        // Postload sets the library state to ready before the stale cleanup starts.
        crate::ready::set_ready();
        // Metadata::postload after the library's load (LoadWorker::loadLibrary, once per
        // session): the stale resource cleanup. Later reloads of the entry list do not run it.
        crate::pageedit::cleanup_stale_resources(&dir, &self.entries);
        self.library.covers.get_mut().set_dir(Some(dir.clone()));
        self.library_dir = Some(dir);
        self
    }

    fn event(&mut self, ctx: &egui::Context, e: Event) {
        match e {
            // The job's document may be shown in a ChildWindow.
            Event::Converted(out) => {
                let id = self.hwc_bar.as_ref().map(|b| b.doc.clone()).unwrap_or_default();
                self.with_doc(&id, |app| app.converted(ctx, out));
            }
            Event::LibraryChanged { updated } => {
                if let Some(d) = &self.library_dir {
                    self.entries = crate::library::load(d);
                    log::info!("library: {} entries", self.entries.len());
                    crate::template::sync_custom(d, &self.entries);
                    // insertExistingEntry emits entryTimestampModified for each loaded entry.
                    self.inactivity.update_all(&self.entries, crate::sync_report::now_ms());
                }
                self.library.covers.get_mut().forget_all();
                // onEntryUpdate on each open document: its updated pages reload in the view,
                // the main window's and every ChildWindow's.
                let reload = |app: &mut App| {
                    let now = app.now();
                    if let Some(doc) = app.document.as_mut()
                        && let Some((_, pages)) = updated.iter().find(|(id, _)| *id == doc.id)
                    {
                        doc.sync_updated(pages, now);
                    }
                };
                reload(self);
                for k in 0..self.children.len() {
                    self.with_child(k, reload);
                }
            }
            // main.rs routes them to the sync task; nothing for the UI.
            Event::SyncComplete | Event::NotificationsConnected => {}
            Event::InactiveEntries(ids) => self.inactivity.finished(&ids),
            Event::Sync(s) => {
                let now = ctx.input(|i| i.time);
                self.checker_sync(&s, now);
                // LibraryHelpers.qml:65: syncStatusChanged with status > 2 shows "Unable to
                // sync" for 10000 ms. rmsync::Status 3-9 are the failures; 2 (Aborted) is not,
                // and rmclient never aborts a run (docs/traces/library.md 7).
                if matches!(s, crate::engine::SyncState::Failed { status: 3.., .. }) {
                    self.toast(ctx, "Unable to sync", 10.0);
                }
                self.library.sync_status(s, now);
            }
            Event::ServerAvailable => {
                // main.qml: on serverAvailableChanged while not active, hide the disconnect
                // dialog and show the accept dialog.
                if !self.active {
                    self.disconnect_dialog = false;
                    self.accept_dialog = true;
                }
            }
            Event::RoomNotFound => self.toast(ctx, screenshare::NOT_FOUND, TOAST_SECS),
            Event::Active(a) => {
                self.active = a;
                self.pic.lock().unwrap().active = a;
                if a && self.viewer.is_none() {
                    self.viewer = Some(self.viewer_size());
                    self.viewer_is_active_window.store(true, Ordering::SeqCst);
                    self.pic.lock().unwrap().fullscreen = false;
                }
            }
            Event::Disconnected { .. } => {
                // Close it now too: the main window's pass, which would drop it, may not run
                // while a fullscreen viewer covers it.
                if self.viewer.take().is_some() {
                    ctx.send_viewport_cmd_to(viewer_id(), ViewportCommand::Close);
                    // The viewer's close() runs its onClosing, which calls stop() again.
                    self.send(Cmd::Stop);
                }
                self.disconnect_dialog = true;
                *self.pic.lock().unwrap() = Picture::default();
            }
            Event::Resized(w, h) => {
                let img = ColorImage::new([w as usize, h as usize], vec![Color32::WHITE; w as usize * h as usize]);
                self.pic.lock().unwrap().tex = Some(ctx.load_texture("screenshare", img, TextureOptions::LINEAR));
                self.dirty = None;
            }
            Event::Updated(x, y, w, h) => {
                self.dirty = Some(match self.dirty {
                    None => (x, y, w, h),
                    Some((dx, dy, dw, dh)) => {
                        let (x0, y0) = (x.min(dx), y.min(dy));
                        let (x1, y1) = ((x + w).max(dx + dw), (y + h).max(dy + dh));
                        (x0, y0, x1 - x0, y1 - y0)
                    }
                })
            }
            Event::Cursor(c) => self.pic.lock().unwrap().cursor = c,
            Event::Rotation(r) => self.pic.lock().unwrap().rotation = r,
        }
    }

    /// main.qml:300-310: width = main height x 1.2, height = width / (1872 / 1404); the main
    /// window's size when it is fullscreen.
    fn viewer_size(&self) -> Vec2 {
        if self.main_fullscreen {
            return self.main_size;
        }
        let w = (self.main_size.y * 1.2).trunc();
        Vec2::new(w, (w / screenshare::VIEWER_ASPECT).trunc())
    }

    fn upload(&mut self) {
        let Some((x, y, w, h)) = self.dirty.take() else { return };
        let mut pic = self.pic.lock().unwrap();
        let Some(tex) = pic.tex.as_mut() else { return };
        let g = self.fb.lock().unwrap();
        let Some(f) = g.as_ref() else { return };
        let mut px = Vec::with_capacity(w as usize * h as usize);
        for row in y..y + h {
            let start = row as usize * f.width as usize + x as usize;
            for p in &f.pixels[start..start + w as usize] {
                let c = rgb565_to_rgb32(*p);
                px.push(Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8));
            }
        }
        tex.set_partial([x as usize, y as usize], ColorImage::new([w as usize, h as usize], px), TextureOptions::LINEAR);
    }

    fn main_window(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.onboarding.take_keys(&ctx);
        let hook = self.auto_open.clone();
        if hook.as_deref() == Some("settings") {
            self.auto_open = None;
            self.settings.show();
        } else if hook.as_deref() == Some("check-sync") {
            // Settings, Cloud, Check sync, once the user token is in (startCheck tests it).
            if !self.user_id.is_empty() {
                self.auto_open = None;
                self.settings.show();
                self.settings.stack.push(sheets::Page::Cloud);
                self.start_check();
            }
        } else if hook.as_deref() == Some("new-notebook") {
            self.auto_open = None;
            self.run(&ctx, A::CreateNew);
        } else if let Some(h) = hook {
            let (mode, id) = match h.split_once(':') {
                Some((m @ ("export" | "select" | "window" | "view-export" | "overview" | "overview-dup" | "overview-delete" | "convert" | "convert-overview" | "layers" | "select-all" | "text" | "zoom" | "images-select" | "images-place"), i)) => (m, i.to_owned()),
                _ => ("open", h.clone()),
            };
            if self.entries.iter().any(|e| e.id == id) {
                self.auto_open = None;
                if mode == "select" {
                    self.library.selection = vec![id];
                } else if mode == "window" {
                    self.library.selection = vec![id];
                    self.run(&ctx, A::OpenWindow);
                } else if mode.starts_with("overview") {
                    self.open_document(&ctx, &id, None);
                    if let Some(d) = self.document.as_mut() {
                        let mut o = overview::PageOverview::open(d.current);
                        o.selection = vec![1.min(d.doc.pages.len().saturating_sub(1))];
                        d.overview = Some(o);
                    }
                    match mode {
                        "overview-dup" => self.page_duplicate(),
                        "overview-delete" => self.page_delete_asked(),
                        _ => {}
                    }
                } else if mode == "convert-overview" {
                    self.open_document(&ctx, &id, None);
                    if let Some(d) = self.document.as_mut() {
                        let mut o = overview::PageOverview::open(d.current);
                        o.selection = vec![d.current];
                        d.overview = Some(o);
                    }
                    self.start_convert(ctx.input(|i| i.time), vec![self.document.as_ref().map_or(0, |d| d.current)]);
                } else if mode == "convert" {
                    self.open_document(&ctx, &id, None);
                    let page = self.document.as_ref().map_or(0, |d| d.current);
                    self.start_convert(ctx.input(|i| i.time), vec![page]);
                } else if matches!(mode, "images-select" | "images-place") {
                    // Screenshot views of images on a page (scripts/document-shot.sh): the
                    // view needs a frame for its mapping before the click or the placing.
                    self.open_document(&ctx, &id, None);
                    self.shot_image = Some(mode == "images-place");
                } else if matches!(mode, "layers" | "select-all" | "text" | "zoom") {
                    // Screenshot views of the document view (scripts/document-shot.sh).
                    self.open_document(&ctx, &id, None);
                    let now = ctx.input(|i| i.time);
                    match mode {
                        "text" => self.enter_text_mode(now),
                        _ => {
                            if let Some(d) = self.document.as_mut() {
                                match mode {
                                    "layers" => d.layers = Some(Default::default()),
                                    "select-all" => {
                                        d.set_selection_mode(true);
                                        d.add_selection_rect((-100_000, -100_000, 200_000, 200_000), false);
                                    }
                                    _ => d.scale_factor = 2.5,
                                }
                            }
                        }
                    }
                } else if mode == "view-export" {
                    self.open_document(&ctx, &id, None);
                    self.run(&ctx, A::Export);
                } else if mode == "export" {
                    self.library.selection = vec![id];
                    self.run(&ctx, A::Export);
                } else {
                    self.open_document(&ctx, &id, None);
                }
            }
        }
        let c = self.ctx();
        let info = menu::Info {
            has_user: !self.email.is_empty(),
            name: &self.name,
            email: &self.email,
            account_type: "",
            client_edit: self.client_edit,
            onboarding_visible: self.onboarding.visible,
            screen_share_active: self.active,
        };
        let picked = egui::Panel::top("menu").show(ui, |ui| menu::bar(ui, &c, &info)).inner;
        match picked {
            Some(menu::Picked::Action(a)) => self.run(&ctx, a),
            Some(menu::Picked::Extra(menu::Extra::WhatsNew)) => self.dialog = Some(Dialog::WhatsNew),
            Some(menu::Picked::Extra(menu::Extra::RestartTutorial)) => self.onboarding.show(),
            None => {}
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal().light)).show(ui, |ui| {
            if self.logout_cover {
                logout_cover(ui);
            } else if self.accept_dialog {
                self.accept_sheet(ui);
            } else if self.disconnect_dialog {
                self.disconnect_sheet(ui);
            } else if login::Wizard::active(self.logged_in, self.device_missing) {
                for o in self.wizard.ui(ui, self.logged_in) {
                    match o {
                        login::Out::OpenUrl(u) => self.open_url(u),
                        login::Out::Login(code) => self.request(Request::Login(code)),
                        login::Out::RefreshToken => self.request(Request::RefreshToken),
                        login::Out::SignOut => self.run(&ctx, A::SignOut),
                    }
                }
                // The log-out confirmation can open from the missing-device page.
                if self.dialog == Some(Dialog::LogoutConfirm) {
                    self.dialogs(ui);
                }
            } else if self.dialog.is_some() && self.dialog_owner.is_none() {
                self.dialogs(ui);
            } else if self.password.is_some() {
                self.password_screen(ui);
            } else if self.document.is_some() {
                self.document_screen(ui);
            } else {
                self.library_screen(ui, &c);
                // RecoveryPopup's parent is window.contentItem: over the whole app area.
                self.recovery.poll();
                for o in self.recovery.ui(ui) {
                    match o {
                        recovery::Out::OpenUrl(u) => self.open_url(u),
                    }
                }
            }
            // OnboardingClientEdit: over the whole window, taking every click.
            for o in self.onboarding.ui(&ctx) {
                match o {
                    onboarding::Out::OpenUrl(u) => self.open_url(&u),
                }
            }
            // WinSparkle's window is its own top-level window over the app.
            self.updater.draw(ui);
            self.app_resources.draw(&ctx);
            self.paint_toast(ui);
            // ImportProgress (main.qml:448-458): z 1 after the notifications, from the sidebar's
            // edge while the navigator shows (navigatorVisible: no wizard, dialog or document).
            let navigator = self.logged_in && self.dialog.is_none() && self.document.is_none() && !self.settings.open();
            let left = if navigator { self.library.sidebar_width } else { 0.0 };
            imports::draw(ui, left, &self.importer.progress);
        });
    }

    /// open(document): updateLastOpened and markOpened, then the sheet on lastOpenedPage. A
    /// tagged page double-clicked first sets lastOpenedPage (ui/library.rs OpenPage).
    fn open_document(&mut self, ctx: &egui::Context, id: &str, page: Option<usize>) {
        if !self.entries.iter().any(|e| e.id == id && e.kind != crate::library::Kind::Collection) {
            return;
        }
        // ContentEntriesBase.qml:439-448: a document already shown in a ChildWindow is not
        // opened again; its window is raised and activated.
        if let Some(w) = self.document_window(id).filter(|w| *w != ViewportId::ROOT) {
            ctx.send_viewport_cmd_to(w, ViewportCommand::Focus);
            return;
        }
        // Navigator onOpenEntry (main.qml:363-364).
        if self.is_exporting(id) {
            self.toast = Some(("Unable to open document while it is being exported".into(), 0.0));
            self.toast_pending = true;
            return;
        }
        self.request_open_document(ctx, id, page, false);
    }

    /// requestOpenDocument (main.qml:147-169); `window`: openDocumentInWindow's callback, so the
    /// view opens in a new ChildWindow.
    fn request_open_document(&mut self, ctx: &egui::Context, id: &str, page: Option<usize>, window: bool) {
        let Some(e) = self.entries.iter().find(|e| e.id == id && e.kind != crate::library::Kind::Collection).cloned() else {
            return;
        };
        // requestOpenDocument (main.qml:147-169): a load error other than PotentiallyUnstable
        // shows unableToViewDialog with its description instead of opening, before the password
        // check, and UnsupportedFormatVersion shows unsupportedVersionDialog instead. rmclient
        // records 2 and 4 at every entry load (library::load), 1 at the legacy conversion, 3, 5 and 15 at a
        // renderer's initialize (crate::docload); 5 opens, and 15 (a failed
        // initialize) keeps the book closed until the error goes with the process, as in the
        // app, where nothing else loads it Unconditional. A locked document shows the password
        // dialog first, on every open (the flag is never cleared, pdf-password.md 3).
        if let Some(t) = self.library_dir.as_deref().and_then(|d| crate::docload::load_error(d, id))
            && t != crate::docload::LoadErrorType::PotentiallyUnstable
        {
            self.dialog = Some(if t == crate::docload::LoadErrorType::UnsupportedFormatVersion { Dialog::UnsupportedVersion } else { Dialog::UnableToView(t) });
            return;
        }
        if e.locked_by_password {
            self.password = Some(PasswordDialog { id: id.into(), page, window, name: e.name.clone(), text: String::new(), show: false, invalid: false, fresh: true });
            return;
        }
        self.open_unlocked(ctx, id, page, None, window);
    }

    fn open_unlocked(&mut self, ctx: &egui::Context, id: &str, page: Option<usize>, password: Option<String>, window: bool) {
        let Some(e) = self.entries.iter().find(|e| e.id == id && e.kind != crate::library::Kind::Collection).cloned() else {
            return;
        };
        let Some(dir) = self.library_dir.clone() else { return };
        let mut last = e.current_page;
        if let Some(p) = page {
            let author = self.author;
            self.local_edit("setLastOpenedPage", |dir| crate::pageedit::set_last_opened_page(&crate::pageedit::Library { dir, author }, id, p));
            last = p as i64;
        }
        self.local_edit("updateLastOpened", |d| crate::library::edit::document_opened(d, id));
        let now = ctx.input(|i| i.time);
        if !window {
            self.release_document();
        }
        // DocumentViewport.open sets viewport.document, and main.qml's pageSelection.documentId
        // follows it: setDocumentId (FUN_1404ed250) acquires the worker with behaviour 0, so a
        // document with no worker queues loadDocument(NotIfPreviouslyFailed) ahead of the
        // SceneView's Unconditional one (goToPage, then setDocumentWrapper). A crash marker
        // makes that first load emit documentError(PotentiallyUnstable): DocumentView's
        // onLoadErrorChanged hides the sheet and main.qml shows unableToViewDialog, while the
        // Unconditional load behind it still runs, removes the marker and clears the error.
        // The next open then works. (Queue order of the two jobs inferred: same job type.)
        // A load that would initialize an EPUB's renderer runs on the view's thread instead
        // (DocumentView::open), and its error comes back through document_timers.
        let (ft, pw) = (e.file_type, password.as_deref());
        if !crate::docload::initializes(&dir, id, ft, crate::docload::LoadType::NotIfPreviouslyFailed)
            && let Err(crate::docload::Failure::Error(t)) = crate::docload::ensure(&dir, id, ft, pw, crate::docload::LoadType::NotIfPreviouslyFailed)
        {
            if let Err(e) = crate::docload::ensure(&dir, id, ft, pw, crate::docload::LoadType::Unconditional) {
                log::debug!("renderer of {id}: {e:#}");
            }
            self.dialog = Some(Dialog::UnableToView(t));
            return;
        }
        let had_error = crate::docload::load_error(&dir, id).is_some();
        let mut view = document::DocumentView::open(&dir, id, &e.name, last, now, password);
        view.user_id = self.user_id.clone();
        view.author = self.author;
        if window {
            self.add_child_window(view, &e.name);
        } else {
            self.document = Some(view);
        }
        // DocumentView.open: a Notebook shows the tutorial while it is `ready`.
        if e.file_type == crate::library::FileType::Notebook && self.onboarding.ready(self.client_edit) {
            self.onboarding.show();
        }
        // The load cleared the error: the thumbnails it stopped are asked for again, as
        // PageThumbnail requests a missing one whenever it shows (rmclient's queue keeps
        // finished jobs, Covers::forget_all).
        if had_error && crate::docload::load_error(&dir, id).is_none() {
            self.library.covers.borrow_mut().forget(id);
        }
    }

    /// PasswordDialog, normal layout (dialogs.md 3.4): a full-window sheet with a column a third
    /// of the way down. Open (or Return) tries the password: a wrong one shows "Incorrect
    /// password. Please try again." and keeps the dialog; a right one opens the document with
    /// it. The password stays in memory with the open document only.
    fn password_screen(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Some(d) = self.password.as_mut() else { return };
        let r = ui.max_rect();
        ui.painter().rect_filled(r, 0.0, pal().light);
        let mut action = None;
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Escape: the default hide, no rejected signal.
            action = Some(false);
        }
        let w = 183.0 * 2.0 + 16.0;
        let col = egui::Rect::from_min_size(egui::pos2(r.center().x - w / 2.0, r.top() + r.height() / 3.0), Vec2::new(w, r.height() * 2.0 / 3.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(col), |ui| {
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("Password protected PDF").size(24.0).color(pal().dark));
                ui.label(egui::RichText::new(format!("Enter password to open \"{}\"", d.name)).size(20.0).color(pal().dark));
            });
            ui.add_space(16.0);
            ui.label(egui::RichText::new("Password").size(15.0).color(pal().dark));
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut d.text).password(!d.show).desired_width(w - 48.0).min_size(Vec2::new(0.0, 48.0)).font(egui::FontId::proportional(20.0)).text_color(pal().dark).background_color(pal().surface);
                let resp = ui.add(field);
                if d.fresh {
                    resp.request_focus();
                    d.fresh = false;
                }
                // Typing any character clears the error.
                if resp.changed() {
                    d.invalid = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    action = Some(true);
                }
                let eye = if d.show { "\u{25C9}" } else { "\u{25CE}" };
                if ui.add(egui::Button::new(egui::RichText::new(eye).size(20.0)).frame(false)).on_hover_text(if d.show { "eye_closed" } else { "eye" }).clicked() {
                    d.show = !d.show;
                }
            });
            if d.invalid {
                ui.label(egui::RichText::new("Incorrect password. Please try again.").size(15.0).color(pal().dark));
            }
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                if ui.add_sized([183.0, 48.0], egui::Button::new(egui::RichText::new("Cancel").size(16.0).color(pal().dark)).fill(pal().light).stroke(egui::Stroke::new(1.0, pal().dark))).clicked() {
                    action = Some(false);
                }
                ui.add_space(16.0);
                if ui.add_sized([183.0, 48.0], egui::Button::new(egui::RichText::new("Open").size(16.0).color(pal().light)).fill(pal().dark)).clicked() {
                    action = Some(true);
                }
            });
        });
        match action {
            Some(false) => self.password = None,
            Some(true) => {
                let (id, page, pw, window) = (d.id.clone(), d.page, d.text.clone(), d.window);
                let res = self.unlock(&id, &pw);
                if res == Unlock::Loaded {
                    // acceptAction (main.qml:160): exportDialog.password = password.
                    self.export_password = pw.clone();
                    self.password = None;
                    self.open_unlocked(&ctx, &id, page, Some(pw), window);
                } else if res == Unlock::Invalid
                    && let Some(d) = self.password.as_mut()
                {
                    d.invalid = true;
                    // The dialog stays up for another try with the field focused (egui drops
                    // focus on Return).
                    d.fresh = true;
                }
            }
            None => {}
        }
    }

    /// The document's own writes (open, close). With cloud writes off they are skipped
    /// silently: unlike a library edit nothing was asked for, so no toast.
    fn quiet_edit(&mut self, what: &str, f: impl FnOnce(&std::path::Path) -> anyhow::Result<()>) {
        if !self.writable {
            log::info!("{what}: skipped, cloud writes are off (RMCLIENT_CLOUD_WRITES=0)");
            return;
        }
        self.edit(what, |d, _| f(d));
    }

    /// A document write with no upload request: `.metadata` only marked dirty in the app, which
    /// goes up with the entry's next store (document-open.md 4: updateLastOpened takes no lock
    /// and requests nothing).
    fn local_edit(&mut self, what: &str, f: impl FnOnce(&std::path::Path) -> anyhow::Result<()>) {
        if !self.writable {
            log::info!("{what}: skipped, cloud writes are off (RMCLIENT_CLOUD_WRITES=0)");
            return;
        }
        self.edit_upload(what, |d, _| f(d), false);
    }

    fn document_screen(&mut self, ui: &mut egui::Ui) {
        let now = ui.input(|i| i.time);
        // The deferred thumbnail timer (30 s, restarted by each deferral).
        if let Some(t) = self.document.as_ref().and_then(|d| d.deferred_at) {
            if now - t >= DEFER_THUMBS {
                let id = self.document.as_ref().map(|d| d.id.clone()).unwrap_or_default();
                for i in self.take_deferred() {
                    let scene = self.document.as_ref().and_then(|d| {
                        let p = &d.doc.pages.get(i)?.0;
                        Some((p.clone(), d.doc.pending.get(p)?.clone()))
                    });
                    self.library.covers.get_mut().refresh(ui.ctx(), &id, i, scene);
                }
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(DEFER_THUMBS - (now - t)));
            }
        }
        let can_edit = self.client_edit;
        let Some(doc) = self.document.as_mut() else { return };
        if doc.overview.is_some() {
            self.overview_screen(ui, now, can_edit);
            return self.hwc_bar_ui(ui, now);
        }
        doc.bottom_bar = if self.hwc_bar.as_ref().is_some_and(|b| b.doc == doc.id) { hwc::BAR_H } else { 0.0 };
        // The context menu's actions read the viewport handler's context (document/viewbits.rs).
        let actx = self.ctx();
        let Some(doc) = self.document.as_mut() else { return };
        doc.bits.actions = actx;
        let outs = doc.ui(ui, now, can_edit);
        // onInvalidPassword: the document locks itself and the flag is stored.
        if std::mem::take(&mut doc.invalid_password) {
            let id = doc.id.clone();
            if self.entries.iter().any(|e| e.id == id && !e.locked_by_password) {
                self.quiet_edit("setLockedByPassword", |d| crate::library::edit::set_locked_by_password(d, &id));
            }
        }
        // A text edit went through the scene's stack: its changed() defers the store first, so
        // a close in the same frame flushes it.
        let (edits, outs): (Vec<_>, Vec<_>) = outs.into_iter().partition(|o| matches!(o, document::Out::PageEdited(_)));
        for o in edits {
            if let document::Out::PageEdited(i) = o {
                self.defer_page(i, now);
            }
        }
        let Some(doc) = self.document.as_mut() else { return };
        for o in outs {
            match o {
                document::Out::Close => {
                    self.hide_document(ui.ctx());
                    return;
                }
                document::Out::OpenUrl(u) => {
                    self.open_url(&u);
                    return self.hwc_bar_ui(ui, now);
                }
                document::Out::Overview => {
                    self.open_page_overview();
                    return;
                }
                document::Out::Convert => {
                    let page = doc.current;
                    self.start_convert(now, vec![page]);
                    return;
                }
                document::Out::AddPage => {
                    self.run(&ui.ctx().clone(), A::CreateNew);
                    return self.hwc_bar_ui(ui, now);
                }
                document::Out::PageEdited(_) => {}
                document::Out::Act(a) => {
                    self.run(&ui.ctx().clone(), a);
                    return self.hwc_bar_ui(ui, now);
                }
                document::Out::Layers => {
                    doc.layers = match doc.layers {
                        Some(_) => None,
                        None => Some(Default::default()),
                    };
                }
            }
        }
        self.layers_foldout(ui, now);
        self.document_edits(ui.ctx());
        self.hwc_bar_ui(ui, now);
    }

    /// The stack's changed() for each edited page (deferred store and thumbnail), and
    /// onUndoAvailableChanged: once the converted page's history is clear, the finished
    /// hwcFullPage hides when an edit makes undo available (DocumentViewport.qml 1381-1387).
    fn document_edits(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let Some(d) = self.document.as_mut() else { return };
        let edited = d.take_edited();
        let changed = d.take_undo_changed();
        let (current, available) = (d.current, d.undo_available());
        for i in edited {
            self.defer_page(i, now);
        }
        if changed.is_some()
            && let Some(bar) = self.hwc_bar.as_mut()
            && !bar.selection
        {
            if bar.new_page == Some(current) && !available {
                bar.undo_cleared = true;
            } else if bar.undo_cleared && available {
                self.hwc_bar = None;
            }
        }
    }

    /// pasteClipboardData (DocumentViewport.qml 1081-1104) with the clipboard as
    /// transferDataFromSystemClipboard reads it: content with text goes into the root text
    /// (entering text mode); a picture alone becomes a floating image. In text mode the app's
    /// pasteClipboardContent (FUN_140444c30) sends a picture alone to insertImageAsSceneItem
    /// (slot 121, FUN_1404420e0), which places it below the text cursor, with room made in the
    /// text (DocumentView::insert_picture_in_text).
    fn paste_clipboard_data(d: &mut document::DocumentView, offer: &crate::images::clip::Offer, mem: Option<&crate::textedit::ClipText>, keep: bool, pointer: Option<egui::Pos2>, now: f64) {
        match offer.content() {
            crate::images::clip::Content::Image(pic) if d.text_mode() => {
                let mut outs = Vec::new();
                d.insert_picture_in_text(&pic, now, &mut outs);
            }
            crate::images::clip::Content::Image(pic) => {
                d.paste_picture(&pic, pointer);
            }
            crate::images::clip::Content::Text(_) => {
                let mut outs = Vec::new();
                d.paste_text(&offer.clip_text(mem), keep, now, &mut outs);
            }
            crate::images::clip::Content::Empty => {}
        }
    }

    /// Clipboard.text = content (Clipboard::setText FUN_140607560): the in-memory copy, then
    /// text/html from the paragraphs when there are any and text/plain when the plain text is
    /// not empty. Tests keep it off the desktop's clipboard.
    fn set_clipboard_text(&mut self, c: crate::textedit::ClipText) {
        let html = (!c.paras.is_empty()).then(|| crate::textedit::clip_html(&c.paras));
        let plain = (!c.text.is_empty()).then(|| c.text.clone());
        self.text_clip = Some(c);
        self.clip_mark = None;
        self.clip_text.store(html.is_some() || plain.is_some(), Ordering::SeqCst);
        self.clipboard_html = html.clone();
        self.clipboard_plain = plain.clone();
        if cfg!(test) {
            return;
        }
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().map_err(|e| log::warn!("no system clipboard: {e}")).ok();
        }
        let Some(cb) = self.clipboard.as_mut() else { return };
        let r = match (html, plain) {
            (Some(h), p) => cb.set_html(h, p),
            (None, Some(p)) => cb.set_text(p),
            (None, None) => Ok(()),
        };
        if let Err(e) = r {
            log::warn!("clipboard: {e}");
        }
    }

    /// Clipboard::setText with only text/html set (FUN_140607560: text/plain only when the
    /// clipboard's plain text is non-empty, which the conversion leaves empty). Tests keep it
    /// off the desktop's clipboard.
    fn set_clipboard_html(&mut self, html: String) {
        self.clipboard_html = Some(html.clone());
        // The in-memory copy is the conversion's now; rmclient keeps none for it.
        self.text_clip = None;
        // Clipboard.hasText (HTML counts) and lastCopiedType Text, as for set_clipboard_text,
        // so Paste and Paste without formatting are on for it.
        self.clip_mark = None;
        self.clip_text.store(true, Ordering::SeqCst);
        if cfg!(test) {
            return;
        }
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().map_err(|e| log::warn!("no system clipboard: {e}")).ok();
        }
        if let Some(c) = self.clipboard.as_mut()
            && let Err(e) = c.set_html(html, None::<String>)
        {
            log::warn!("clipboard: {e}");
        }
    }

    /// convertSelectionToTextAction (DocumentViewport.qml 660-670): the selection's clones go
    /// to startSelectionToolJob, hwcSelection shows, and the strokes are deleted (one undo
    /// step) and the selection ends.
    fn convert_selection(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let lang = self.hwc_language.clone();
        let Some(d) = self.document.as_mut() else { return };
        let strokes = d.selection_strokes();
        let origin = d.selection_origin();
        let page = d.current;
        let range = crate::hwc::strokes_range(&strokes);
        // setupTasks with page index 0 (FUN_14017b9c0).
        let tasks: Vec<crate::hwc::job::Task> =
            crate::hwc::tasks(&strokes, range).into_iter().map(|t| crate::hwc::job::Task { page: 0, strokes: t.into_iter().map(|i| strokes[i].clone()).collect() }).collect();
        d.delete_selection();
        let id = d.id.clone();
        log::info!("{} tasks, estimated conversion time: {} ms", tasks.len(), tasks.len() * 20000);
        let mut bar = hwc::HwcBar::new(&id, vec![page], &lang, tasks.len(), now);
        bar.selection = true;
        bar.origin = origin;
        self.hwc_bar = Some(bar);
        self.send(Cmd::Convert { lang, tasks });
        self.document_edits(ctx);
    }

    /// hwcFullPage over the document view or its page overview.
    fn hwc_bar_ui(&mut self, ui: &mut egui::Ui, now: f64) {
        let Some(doc) = self.document.as_ref() else { return };
        // goToPage: a page other than the converted one hides the finished bar.
        if self.hwc_bar.as_ref().is_some_and(|b| b.doc == doc.id && b.new_page.is_some_and(|p| p != doc.current)) {
            self.hwc_bar = None;
        }
        let hwc_out = match &mut self.hwc_bar {
            Some(bar) if bar.doc == doc.id => bar.ui(ui, ui.max_rect(), now),
            _ => None,
        };
        let selection = self.hwc_bar.as_ref().is_some_and(|b| b.selection);
        match hwc_out {
            // hwcSelection's onCancel: abortSelectionToolJob, undo, hide; onUndo: undo,
            // selectionMode = true, hide (DocumentView.qml 917-970).
            Some(hwc::Out::Cancel) if selection => {
                self.hwc_cancel();
                if let Some(d) = self.document.as_mut() {
                    d.undo();
                }
                self.document_edits(ui.ctx());
            }
            Some(hwc::Out::Undo(_)) if selection => {
                if let Some(d) = self.document.as_mut() {
                    d.undo();
                    d.set_selection_mode(true);
                }
                self.hwc_bar = None;
                self.document_edits(ui.ctx());
            }
            Some(hwc::Out::Cancel) => self.hwc_cancel(),
            Some(hwc::Out::Undo(page)) => {
                // onUndo: DocumentController.deletePages(id, [newPage]), then select newPage - 1
                // in the overview, or goToPage(newPage - 1).
                let id = doc.id.clone();
                let back = page.saturating_sub(1);
                if self.page_op("deletePages", |lib| crate::pageedit::delete(lib, &id, &[page], back)).is_some() {
                    if let Some(d) = self.document.as_mut() {
                        d.reload(back);
                        match d.overview.as_mut() {
                            Some(ov) => ov.selection = vec![back],
                            None => d.go_to_page(back, now),
                        }
                    }
                }
                self.hwc_bar = None;
            }
            None => {}
        }
    }

    /// hwcFullPage's onCancel: Recognizer.abortRecognitionJob(), then hide().
    fn hwc_cancel(&mut self) {
        if self.hwc_bar.take().is_some() {
            self.send(Cmd::AbortConvert);
        }
    }

    /// convertPageToTextAction (DocumentViewport.qml 650-658 for the current page,
    /// PageOverview.qml 163-170 for the selection): startRecognitionJob(document, pages,
    /// language), then hwcFullPage.show(). The job's worker takes each page's scene in turn
    /// (handwriting.md section 1).
    fn start_convert(&mut self, now: f64, pages: Vec<usize>) {
        let lang = self.hwc_language.clone();
        let Some(doc) = self.document.as_mut() else { return };
        let mut tasks = Vec::new();
        for &page in &pages {
            let strokes = doc.doc.page(page).0.scene.as_ref().map(crate::hwc::page_strokes).unwrap_or_default();
            let range = crate::hwc::strokes_range(&strokes);
            tasks.extend(crate::hwc::tasks(&strokes, range).into_iter().map(|t| crate::hwc::job::Task { page, strokes: t.into_iter().map(|i| strokes[i].clone()).collect() }));
        }
        log::info!("{} tasks, estimated conversion time: {} ms", tasks.len(), tasks.len() * 20000);
        self.hwc_bar = Some(hwc::HwcBar::new(&doc.id, pages, &lang, tasks.len(), now));
        self.send(Cmd::Convert { lang, tasks });
    }

    /// The job's finished signal: on Done, addPageWithTemplateAndPageSize(doc, newPage, "Blank",
    /// the viewport's paper size) with applyFormattedText in its callback, then goToPage(newPage)
    /// (DocumentView.qml 897-913).
    fn converted(&mut self, ctx: &egui::Context, out: crate::hwc::job::Outcome) {
        let now = ctx.input(|i| i.time);
        let Some(bar) = self.hwc_bar.as_ref() else { return };
        if out.status != crate::hwc::job::Status::Done {
            if let Some(bar) = self.hwc_bar.as_mut() {
                bar.finish(hwc::State::Error(out.error), now);
            }
            return;
        }
        if bar.selection {
            // onFinishedChanged (DocumentView.qml 917-970): Clipboard.text =
            // formattedTextToClipboardText(), one paragraph per block with its "\n"s removed,
            // which reaches the system clipboard as text/html only (handwriting.md 6); then on
            // an editable note page selectionConversionFinished pastes it at the selection.
            let paras: Vec<crate::textedit::ClipParagraph> = out
                .pages
                .values()
                .flat_map(|l| crate::hwc::blocks(l.clone()))
                .map(|b| (crate::hwc::apply::paragraph_style(b.kind), b.text().replace('\n', "")))
                .collect();
            let (page, origin, doc) = (bar.pages.first().copied().unwrap_or(0), bar.origin, bar.doc.clone());
            self.set_clipboard_html(crate::textedit::clipboard_html(&paras));
            if let Some(bar) = self.hwc_bar.as_mut() {
                bar.finish(hwc::State::Done(page), now);
            }
            let can_edit = self.client_edit;
            if let (true, Some(origin), Some(d)) = (can_edit, origin, self.document.as_mut().filter(|d| d.id == doc && d.current == page && d.note_page())) {
                let mut outs = Vec::new();
                d.paste_conversion(origin, &paras, now, &mut outs);
                self.document_edits(ctx);
            }
            return;
        }
        let (id, new_page) = (bar.doc.clone(), bar.pages.iter().max().map_or(0, |p| p + 1));
        // FUN_14018e910: each page of the map in order, its lines through the formatter.
        let blocks: Vec<crate::hwc::Block> = out.pages.values().flat_map(|l| crate::hwc::blocks(l.clone())).collect();
        if self.document.as_ref().is_none_or(|d| d.id != id) {
            return;
        }
        let held = self.document.as_ref().map(|d| d.doc.pending.clone()).unwrap_or_default();
        // UX-FIX(FUN_140490510, docs/traces/handwriting.md 6): the app passes explicitPaperSize,
        // invalid for a page opened from disk, so the converted page is an unstamped
        // 1404 x 1872, which a Paper Pro Move shows scaled down with scrollbars (seen
        // 2026-12-04); rmclient takes the size of the last converted page, as addNoteAction's
        // paperSizeFromPage does, so every page written is one the app writes.
        let from = new_page.saturating_sub(1);
        let paper = self.lib_page_paper(&id, from, &held).unwrap_or_else(explicit_paper_size);
        if let Some(added) = self.page_op("addPage", |lib| crate::pageedit::add_converted(lib, &id, new_page, paper, &blocks, &held)) {
            // applyFormattedText writes into the new page's scene in memory; the store set
            // writes it with the text (root-text-edit.md 4.3).
            self.hold_scene(added);
            self.defer_page(new_page, now);
            // The overview selects the new page; otherwise hwcFullPage.newPage is set and the
            // view goes there.
            let mut opened = false;
            if let Some(d) = self.document.as_mut() {
                d.reload(new_page);
                match d.overview.as_mut() {
                    Some(ov) => ov.selection = vec![new_page],
                    None => {
                        d.go_to_page(new_page, now);
                        opened = true;
                    }
                }
            }
            if let Some(bar) = self.hwc_bar.as_mut() {
                bar.finish(hwc::State::Done(new_page), now);
                bar.new_page = opened.then_some(new_page);
                // The job clears the new page's stack after its pushes (FUN_14018e910), the
                // undoAvailable false edge that sets doneAndUndoStackCleared; the new page has
                // no history in rmclient, so the flag is set here.
                bar.undo_cleared = opened;
            }
        } else {
            self.hwc_bar = None;
        }
    }

    /// The document view's Add page (DocumentViewport.qml:609-624):
    /// addPageWithTemplateAndPageSize(id, currentPage + 1, "Blank", explicitPaperSize), and in
    /// its callback setCurrentPage(currentPage + 1). onPageMapChanged keeps currentPage on the
    /// viewed page's id first, which the insert after it does not move, so the view lands on
    /// the new page. The callback then turns selection mode back on if it was on (the view
    /// keeps selection_mode), else text mode. A refused add (page-edits.md 5) never runs the
    /// callback, so the view stays.
    fn view_add_page(&mut self, ctx: &egui::Context) {
        let Some(d) = self.document.as_ref() else { return };
        let (id, pos, in_selection) = (d.id.clone(), d.current + 1, d.selection_mode);
        let held = d.doc.pending.clone();
        // UX-FIX(FUN_140490510, docs/traces/page-edits.md 3.1.1): the app passes
        // explicitPaperSize, invalid for a page opened from disk, so its new page is an
        // unstamped 1404 x 1872 whatever the current page's size, which a Paper Pro Move shows
        // scaled down with scrollbars (seen 2026-12-04); rmclient takes the current page's size,
        // as the page overview's addNoteAction does (paperSizeFromPage), so every page written
        // is one the app writes.
        let paper = self.lib_page_paper(&id, pos - 1, &held).unwrap_or_else(explicit_paper_size);
        let Some(added) = self.page_op("addPage", |lib| crate::pageedit::add_sized(lib, &id, pos, paper, &held)) else { return };
        let (cur, now) = (added.current, ctx.input(|i| i.time));
        // doAddPage keeps the new scene in memory and marks the page dirty (page-edits-open.md B).
        self.hold_scene(added);
        self.defer_page(cur, now);
        if let Some(d) = self.document.as_mut() {
            d.reload(cur);
            d.go_to_page(cur, now);
        }
        // `if (inSelectionMode) selectionMode = true; else textMode = true;` The page change
        // ends the item selection but keeps selection_mode.
        if !in_selection {
            self.enter_text_mode(now);
        }
    }

    /// A text mode action's trigger on the open view (Document::text_action), its edits
    /// deferred for the store.
    fn text_action(&mut self, ctx: &egui::Context, k: textmode::Key) {
        let now = ctx.input(|i| i.time);
        let mut out = Vec::new();
        if let Some(d) = self.document.as_mut() {
            d.text_action(k, now, &mut out);
        }
        for o in out {
            if let document::Out::PageEdited(i) = o {
                self.defer_page(i, now);
            }
        }
        self.document_edits(ctx);
    }

    /// `documentView.textMode = true` on the open view, deferred like the app's until the page
    /// is loaded (focusTextWhenActive): ensureRootDocument on the current page.
    fn enter_text_mode(&mut self, now: f64) {
        let mut out = Vec::new();
        if let Some(d) = self.document.as_mut() {
            d.set_text_mode(true, now, &mut out);
        }
        for o in out {
            if let document::Out::PageEdited(i) = o {
                self.defer_page(i, now);
            }
        }
    }

    /// ExportDialog.open(ids, pages) (dialogs.md 3.3): pages empty for whole documents. None
    /// selected warns and stays closed.
    fn export_open(&mut self, docs: Vec<String>, pages: Vec<usize>) {
        self.export_pages = pages;
        if docs.is_empty() {
            log::warn!("No document selected for export.");
        } else {
            // open(): every locked document gets a password dialog while no password is
            // set; each one created is shown over the last.
            self.export_pw = if self.export_password.is_empty() {
                docs.iter()
                    .filter_map(|id| self.entries.iter().find(|e| &e.id == id && e.locked_by_password))
                    .map(|e| PasswordDialog { id: e.id.clone(), page: None, window: false, name: e.name.clone(), text: String::new(), show: false, invalid: false, fresh: true })
                    .collect()
            } else {
                Vec::new()
            };
            self.export_ids = docs;
            self.export_dialog = (crate::export::Format::Pdf, true);
            self.dialog = Some(Dialog::Export);
        }
    }

    /// PageOverview over the document (main.md 11).
    fn overview_screen(&mut self, ui: &mut egui::Ui, now: f64, can_edit: bool) {
        let en = self.overview_enabled(self.active || self.accept_dialog || self.disconnect_dialog);
        let Some(doc) = self.document.as_mut() else { return };
        let entry = self.entries.iter().find(|e| e.id == doc.id);
        let portrait = !crate::export::is_landscape(&doc.doc.dir, &doc.id);
        let count = doc.doc.pages.len();
        let zoom = self.library.grid_zoom;
        let cut: Vec<usize> = match &self.page_clip {
            Some(c) if c.action == overview::ClipAction::Cut && c.doc == doc.id => c.pages.clone(),
            _ => Vec::new(),
        };
        let tags = overview_tags(entry, count);
        let held = &doc.doc.pending;
        let Some(ov) = doc.overview.as_mut() else { return };
        let outs = ov.ui(ui, &doc.name, count, portrait, entry, self.library.covers.get_mut(), held, zoom, can_edit, en, &cut, &tags);
        self.library.set_grid_avail(ov.avail);
        for o in outs {
            let Some(doc) = self.document.as_mut() else { return };
            match o {
                // hide(); onClosed clears the page selection.
                overview::Out::Close => doc.overview = None,
                // openPage: the document's current page, then hide; onDeactivated goes there.
                overview::Out::Open(n) => {
                    doc.overview = None;
                    doc.go_to_page(n, now);
                }
                overview::Out::Export(pages) => {
                    let id = doc.id.clone();
                    self.export_open(vec![id], pages);
                }
                overview::Out::Zoom(steps) => {
                    self.library.set_zoom(self.library.grid_zoom + steps);
                }
                overview::Out::Add => self.page_add(&ui.ctx().clone()),
                overview::Out::Duplicate => self.page_duplicate(),
                overview::Out::Cut => self.page_clip_set(overview::ClipAction::Cut),
                overview::Out::Copy => self.page_clip_set(overview::ClipAction::Copy),
                overview::Out::Paste => {
                    let ov = doc.overview.as_ref().unwrap();
                    let index = ov.selection.last().map_or(doc.doc.pages.len(), |l| l + 1);
                    self.page_move_to(index);
                }
                overview::Out::DeleteAsked => self.page_delete_asked(),
                overview::Out::Delete(pages) => self.page_delete(pages),
                overview::Out::Convert(pages) => self.start_convert(now, pages),
                overview::Out::Tag => self.page_tag(),
                overview::Out::Drop(index) => {
                    // movePageAction, then moveTo(index, false).
                    self.page_clip_set(overview::ClipAction::Move);
                    self.page_move_to(index);
                }
            }
        }
    }

    /// PageOverview's conditions (main.md 11.1): pageActionsEnabled, canEditPageMap,
    /// canPastePages.
    fn overview_enabled(&self, screen_share_on: bool) -> overview::Enabled {
        let Some(d) = self.document.as_ref() else { return overview::Enabled::default() };
        let Some(ov) = d.overview.as_ref() else { return overview::Enabled::default() };
        let on = !ov.confirm_delete && !screen_share_on;
        let can_edit = self.client_edit;
        let ft = self.entries.iter().find(|e| e.id == d.id).map(|e| e.file_type).unwrap_or_default();
        let notebook = !matches!(ft, crate::library::FileType::Pdf | crate::library::FileType::Ebook);
        let note = |i: usize| d.doc.source_index(i).is_none();
        // onlyNotePagesSelected: the move clipboard's pages while moving, else the selection.
        let only_notes = notebook
            || match &self.page_clip {
                Some(c) if c.action == overview::ClipAction::Move && c.doc == d.id => c.pages.iter().all(|p| note(*p)),
                _ => ov.selection.iter().all(|p| note(*p)),
            };
        let map = (notebook || ft == crate::library::FileType::Pdf || only_notes) && can_edit;
        let paste = self.page_clip.as_ref().is_some_and(|c| !c.pages.is_empty() && (!c.moving_pdf || c.doc == d.id));
        overview::Enabled {
            on,
            add: on && can_edit,
            edit: on && map && !ov.selection.is_empty(),
            paste: on && can_edit && paste,
            drag: on && can_edit && ft != crate::library::FileType::Ebook,
            convert: on && can_edit && only_notes,
            tag: on && can_edit && !ov.selection.is_empty(),
        }
    }

    /// The open document's tags for its page overview (`overview_tags`).
    fn overview_tags(&self) -> overview::PageTags {
        let Some(d) = self.document.as_ref() else { return overview::PageTags::default() };
        overview_tags(self.entries.iter().find(|e| e.id == d.id), d.doc.pages.len())
    }

    /// PageOverview.tagAction (main.md 11.1): the popup gets Library.tagLabels() and each
    /// selected page's tagsForPage as one entry's tags (addTagsForEntry), and remembers the
    /// pages.
    fn page_tag(&mut self) {
        let Some(d) = self.document.as_ref() else { return };
        let Some(ov) = d.overview.as_ref() else { return };
        if ov.selection.is_empty() {
            return;
        }
        let entry = self.entries.iter().find(|e| e.id == d.id);
        let per_page: Vec<Vec<String>> = ov.selection.iter().map(|&p| entry.map(|e| crate::library::tags_for_page(e, p)).unwrap_or_default()).collect();
        self.page_tag_target = (d.id.clone(), ov.selection.clone());
        self.tag_popup = sheets::TagPopup::show(&crate::library::tag_labels(&self.entries), &per_page);
        self.dialog = Some(Dialog::PageTags);
    }

    fn page_toast(&mut self, text: &str) {
        self.toast = Some((text.into(), 0.0));
        self.toast_pending = true;
    }

    /// One page edit through the library edit gate; then the open document's pages are read
    /// again. None when it was refused or failed (logged).
    fn page_op<T>(&mut self, what: &str, f: impl FnOnce(&crate::pageedit::Library) -> anyhow::Result<T>) -> Option<T> {
        // Request(DeletePages), Request(CopyPages), Request(CopyExternalPages) and
        // Request(MovePages) complete the deferred work first (FUN_14056bcc0, FUN_14056b830,
        // FUN_14056b2d0, FUN_14056ca50 call FUN_14056bc20), on the worker's queue ahead of the
        // edit, so a copied page takes a current thumbnail.
        if matches!(what, "deletePages" | "copyPages" | "movePages") {
            self.complete_deferred();
        }
        let author = self.author;
        let mut out = None;
        self.edit(what, |dir, _| {
            let lib = crate::pageedit::Library { dir, author };
            out = Some(f(&lib)?);
            Ok(())
        });
        if let Some(d) = self.document.as_mut() {
            let cur = d.current;
            d.reload(cur);
            self.library.covers.get_mut().forget(&d.id);
        }
        out
    }

    /// Page `index`'s paper size in document `id`, held scenes first (pageedit::page_paper).
    fn lib_page_paper(&self, id: &str, index: usize, held: &crate::pageedit::Held) -> Option<crate::pageedit::Paper> {
        let dir = self.library_dir.as_deref()?;
        crate::pageedit::page_paper(&crate::pageedit::Library { dir, author: self.author }, id, index, held)
    }

    /// The deferred thumbnail set, emptied, as page indexes of the open document.
    fn take_deferred(&mut self) -> Vec<usize> {
        let Some(d) = self.document.as_mut() else { return Vec::new() };
        d.deferred_at = None;
        let ids = std::mem::take(&mut d.deferred);
        ids.iter().filter_map(|p| d.doc.pages.iter().position(|(q, _)| q == p)).collect()
    }

    /// openPageOverview(): hwcFullPage.cancel(); the button also hides layersFoldout. Then
    /// PageOverview onActivated (DocumentView.qml:755) calls requestDeferredCompleted
    /// (FUN_140446700 -> FUN_14056bc20): the deferred thumbnails and the pending stores, so the
    /// grid shows current pages.
    fn open_page_overview(&mut self) {
        let Some(doc) = self.document.as_mut() else { return };
        doc.layers = None;
        doc.overview = Some(overview::PageOverview::open(doc.current));
        self.hwc_cancel();
        self.complete_deferred();
    }

    /// requestDeferredCompleted's work (FUN_14056bc20): the pending stores and the deferred
    /// thumbnails of the open document, done now.
    fn complete_deferred(&mut self) {
        let now = self.now();
        let stored = self.flush_stores();
        self.stored_while_open(stored, now);
        self.flush_deferred_now();
    }

    /// Flush the deferred thumbnails before a page request, drawn here so they are done first.
    fn flush_deferred_now(&mut self) {
        let pages = self.take_deferred();
        if let Some(d) = self.document.as_ref() {
            for i in pages {
                if let Err(e) = crate::thumbs::generate(&d.doc, i) {
                    log::warn!("thumbnail for {} page {i}: {e:#}", d.id);
                }
            }
        }
    }

    /// FUN_140565180: page `index` of the open document joins both deferred sets and their
    /// timers restart (FUN_14056feb0: the store set's short interval once its first deferral
    /// is more than the max wait old). It then emits modified(true), which stops
    /// DocumentLockManager's upload timer if it is running (FUN_1406d2b10); only the next
    /// linesStored arms it again.
    fn defer_page(&mut self, index: usize, now: f64) {
        if let Some(d) = self.document.as_mut()
            && let Some((pid, _)) = d.doc.pages.get(index)
        {
            if !d.deferred.contains(pid) {
                d.deferred.push(pid.clone());
            }
            d.deferred_at = Some(now);
            if !d.stores.contains(pid) {
                d.stores.push(pid.clone());
            }
            let first = *d.stores_first.get_or_insert(now);
            d.stores_due = Some(now + if now - first > STORE_MAX_WAIT { STORE_SHORT } else { store_timeout() });
            d.lock_due = None;
        }
    }

    fn now(&self) -> f64 {
        self.clock
    }

    /// The open document's store set timer and DocumentLockManager's upload timer.
    fn document_timers(&mut self, ctx: &egui::Context, now: f64) {
        // The renderer's thread ended: a documentError from the first load hides the view and
        // shows unableToViewDialog (DocumentView's onLoadErrorChanged, main.qml), as the open
        // does when that load fails at once.
        if let Some(Some(t)) = self.document.as_mut().and_then(|d| d.poll_init()) {
            self.hide_document(ctx);
            self.dialog = Some(Dialog::UnableToView(t));
        }
        if self.document.as_ref().and_then(|d| d.stores_due).is_some_and(|t| now >= t) {
            let stored = self.flush_stores();
            self.stored_while_open(stored, now);
        }
        if let Some(d) = self.document.as_mut()
            && d.lock_due.is_some_and(|t| now >= t)
        {
            // timeout (FUN_1406d31b0): Entry::requestUploadLater.
            d.lock_due = None;
            let id = d.id.clone();
            self.request_upload(&id);
        }
        if let Some(d) = self.document.as_ref()
            && let Some(t) = [d.stores_due, d.lock_due].into_iter().flatten().reduce(f64::min)
        {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((t - now).max(0.0)));
        }
    }

    /// documentView.hide(): the view's Close, and signOutAction before its confirmation.
    fn hide_document(&mut self, ctx: &egui::Context) {
        // UX-FIX(DocumentViewport.qml:771-785 close): the app's close destroys the view
        // (nukeView) without endItemSelection, so a selection moved but not yet committed is
        // dropped (inferred: nothing on that path applies the pending edit); we commit it first
        // because losing a visible move on close looks like data loss.
        if let Some(d) = self.document.as_mut() {
            d.end_item_selection();
        }
        self.document_edits(ctx);
        // onClosed: hwcFullPage.cancel().
        self.hwc_cancel();
        let Some(doc) = self.document.as_mut() else { return };
        // onDeactivated: viewport.close(), LibraryController.setLastOpenedPage(id,
        // currentPage); onClosed clears the library selection.
        let (id, page) = (doc.id.clone(), doc.current);
        let author = self.author;
        self.local_edit("setLastOpenedPage", |dir| crate::pageedit::set_last_opened_page(&crate::pageedit::Library { dir, author }, &id, page));
        // clearDocumentAndWorker stops the upload timer and queues a
        // DocumentLockManagerTask, which locks the entry and marks it
        // store-on-unlock; its execute completes the deferred work (the stores,
        // which request nothing while +0x51 is set, and the thumbnails; a page only
        // viewed gets none), and its unlock runs storeChangesAndUpload: one upload
        // request per close (document-open.md 4).
        let deferred = self.take_deferred();
        self.flush_stores();
        self.document = None;
        if self.writable {
            self.request_upload(&id);
        }
        for i in deferred {
            self.library.covers.get_mut().refresh(ctx, &id, i, None);
        }
        self.library.selection.clear();
    }

    /// LogoutConfirmDialog's runTimer: 150 ms after accept, the wizard goes to its intro page
    /// and PlatformApp.logout() runs.
    fn logout_timer(&mut self, ctx: &egui::Context, now: f64) {
        let Some(t) = self.logout_at else { return };
        if now < t {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(t - now));
            return;
        }
        self.logout_at = None;
        // loginWizard.state = login, then intro.
        self.wizard.page = login::Page::Intro;
        self.platform_logout();
    }

    /// PlatformApp::logout (FUN_14003ca70), the steps the UI owns, then the rest in auth.rs.
    /// Step 1 (DotFiles FUN_1404ca160, docs/traces/sync-cloud.md row 12): each open
    /// document's worker has its export and EPUB layout cancel tokens tripped and
    /// DocumentWorker::completeJobs (FUN_140557370) finishes its pending writes, so they land
    /// before step 5 deletes the library. That has to happen here, before the request goes: by
    /// LoggedOut, auth.rs has already cleared the library and a later store would write the old
    /// user's pages back into it. Steps 2 to 6 run in auth.rs logout.
    fn platform_logout(&mut self) {
        for j in &self.exports {
            j.cancel.store(true, Ordering::SeqCst);
        }
        if self.document.is_some() {
            self.flush_stores();
            self.flush_deferred_now();
        }
        self.release_children();
        self.request(Request::Logout);
    }

    /// The open view goes without its Close (another document opened over it, the app
    /// quitting): the worker still completes its deferred work (clearDocumentAndWorker on a
    /// document change, ~DocumentWorker FUN_1405500f0 at shutdown), so held scenes are stored
    /// and the deferred thumbnails drawn. The upload request follows the store, as at close.
    fn release_document(&mut self) {
        let Some(id) = self.document.as_ref().map(|d| d.id.clone()) else { return };
        self.flush_stores();
        self.flush_deferred_now();
        self.document = None;
        // clearDocumentAndWorker's DocumentLockManagerTask (FUN_1406d1f60) locks the entry and
        // marks it store-on-unlock; its destructor's unlock runs storeChangesAndUpload. So every
        // close requests one upload, and the line stores it waits for request none of their own
        // (+0x51 is set). document-open.md 4.
        if self.writable {
            self.request_upload(&id);
        }
    }

    /// NamingDialog's createNewNotebook (docs/traces/new-notebook.md 1): createDocument with
    /// setOrientation and setCoverPageNumber (one store, one upload request, as the app's
    /// collapsed timer gives), then the view opens, then the template task on the first page.
    /// Then `documentView.textMode = true`.
    fn create_notebook(&mut self, ctx: &egui::Context, name: &str, parent: &str, cover: i64) {
        let author = self.author;
        let mut made = None;
        self.edit("createDocument", |d, _| {
            made = Some(crate::library::edit::create_notebook(d, parent, name, cover, author)?);
            Ok(())
        });
        let Some((id, _)) = made else { return };
        log::info!("Setting orientation on {id} to portrait; cover page number {cover}");
        self.open_document(ctx, &id, None);
        let paper = self.paper;
        self.template_task(ctx, &id, 0, "Blank", Some(crate::pageedit::preset_paper(paper)));
        self.enter_text_mode(ctx.input(|i| i.time));
    }

    /// DocumentController.setTemplateForPage's task (SetPageTemplateTask, new-notebook.md 3 and
    /// 5), run after the view opened as the app's task runs after its pass: the template set
    /// when it differs, then storeChangesAndUpload, which requests an upload whether or not
    /// anything changed. With the document open, the page's scene comes into memory (a page
    /// with no file loads blank at the worker's layout mode 1), stamped with `paper` when that
    /// differs from 1404 x 1872, and a changed template defers its store and thumbnail.
    fn template_task(&mut self, ctx: &egui::Context, id: &str, index: usize, name: &str, paper: Option<crate::pageedit::Paper>) {
        if !self.writable {
            log::info!("setTemplateForPage: skipped, cloud writes are off (RMCLIENT_CLOUD_WRITES=0)");
            return;
        }
        let author = self.author;
        let mut changed = false;
        self.edit_upload(
            "setTemplateForPage",
            |dir, _| {
                changed = crate::pageedit::set_template(&crate::pageedit::Library { dir, author }, id, index, name)?;
                Ok(())
            },
            false,
        );
        self.request_upload(id);
        let Some(dir) = self.library_dir.clone() else { return };
        let Some(d) = self.document.as_mut().filter(|d| d.id == id) else { return };
        let cur = d.current;
        d.reload(cur);
        let Some(page) = d.doc.pages.get(index).map(|p| p.0.clone()) else { return };
        let file = dir.join(id).join(format!("{page}.rm"));
        if !d.doc.pending.contains_key(&page) && !file.is_file() {
            let paper = paper.unwrap_or(crate::pageedit::DEFAULT_PAPER);
            // The held scene (loads 0); the store writes it with loads 1 (lines::store).
            d.doc.pending.insert(page, crate::pageedit::blank_scene_layout(&author, "Layer 1", paper, 1));
        } else if let Some(p) = paper
            && d.stamp_paper_size(&page, p)
        {
            // FUN_1408aa520 on the page's scene (held or loaded from its file): the stamped
            // scene is held and goes to disk with the page's store. That the stamp alone defers
            // a store is inferred: the scene is changed in memory, and only the template change
            // is traced to onModifiedPageNumber.
            changed = true;
        }
        if changed {
            // doSetPageTemplate's templateChanged -> onModifiedPageNumber -> FUN_140565180.
            let now = ctx.input(|i| i.time);
            self.defer_page(index, now);
        }
    }

    /// LibraryHelpers.createNewQuicksheet (new-notebook.md 4): the quick sheets document, made
    /// when there is none; a page added at its end when its last page has contents, else (one
    /// page) its paper size stamped; then openNotebookInEditMode.
    fn create_quicksheet(&mut self, ctx: &egui::Context) {
        let author = self.author;
        let name = "Quick sheets";
        let find = |all: &[crate::library::Entry]| {
            all.iter()
                .filter(|e| e.kind == crate::library::Kind::Document && e.name == name && !crate::library::trashed(all, e))
                .map(|e| e.id.clone())
                .min()
        };
        let mut id = find(&self.entries);
        if id.is_none() {
            self.edit("createDocument", |d, _| {
                id = Some(crate::library::edit::create_notebook(d, "", name, -1, author)?.0);
                Ok(())
            });
        }
        let Some(id) = id else { return };
        let Some(e) = self.entries.iter().find(|e| e.id == id).cloned() else { return };
        if self.is_exporting(&id) {
            self.toast = Some(("Unable to add page while file is being exported".into(), 0.0));
            self.toast_pending = true;
            return;
        }
        // isDownloading ("Unable to add page while file is being downloaded") is not modelled:
        // rmclient has no per-document download state (ISSUES.md, Library).
        let Some(dir) = self.library_dir.clone() else { return };
        let lib = crate::pageedit::Library { dir: &dir, author };
        let held = self.document.as_ref().filter(|d| d.id == id).map(|d| d.doc.pending.clone()).unwrap_or_default();
        let count = e.page_count.max(0) as usize;
        let last = count.saturating_sub(1);
        let mut stamp = None;
        let mut added = None;
        if crate::pageedit::has_contents_on_page(&lib, &id, last, &held) {
            // addPageWithTemplateAndPaperSizeFromPage(id, -1, "Blank", pageCount - 1).
            added = self.page_op("addPage", |lib| crate::pageedit::add(lib, &id, count, last, &held));
            if added.is_none() {
                return;
            }
        } else if count == 1 {
            stamp = Some(crate::pageedit::template_for_page(&lib, &id, 0));
        }
        self.open_notebook_in_edit_mode(ctx, &id, stamp, added);
    }

    /// LibraryHelpers.openNotebookInEditMode: notebooks only; setLastOpenedPage on the last
    /// page, the view opened there, then the queued template tasks: the quick sheet's stamp
    /// (`stamp`: page 0 with its own template and Settings.paperSize) and "Blank" on the last
    /// page. A page just added is held by the view and deferred, as in an open document.
    fn open_notebook_in_edit_mode(&mut self, ctx: &egui::Context, id: &str, stamp: Option<String>, added: Option<crate::pageedit::Added>) {
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return };
        if e.file_type != crate::library::FileType::Notebook {
            return;
        }
        let last = (e.page_count.max(1) - 1) as usize;
        let author = self.author;
        self.local_edit("setLastOpenedPage", |dir| crate::pageedit::set_last_opened_page(&crate::pageedit::Library { dir, author }, id, last));
        self.open_document(ctx, id, None);
        if let Some(a) = added {
            let now = ctx.input(|i| i.time);
            let page = a.current;
            self.hold_scene(a);
            self.defer_page(page, now);
        }
        if let Some(t) = stamp {
            let paper = self.paper;
            self.template_task(ctx, id, 0, &t, Some(crate::pageedit::preset_paper(paper)));
        }
        self.template_task(ctx, id, last, "Blank", None);
        // documentView.textMode = true (LibraryHelpers.qml:171-177).
        self.enter_text_mode(ctx.input(|i| i.time));
    }

    /// doAddPage's new scene, held by the open view until the store set writes it.
    fn hold_scene(&mut self, added: crate::pageedit::Added) {
        if let Some(d) = self.document.as_mut() {
            d.doc.pending.insert(added.page, added.bytes);
        }
    }

    /// The store set flushed (FUN_1405641a0 on worker +0x730): the timer stops and each page
    /// whose scene is held in memory (dirty) is written, then dropped from memory. Returns the
    /// pages stored with their sizes. A store that fails to write keeps the scene in memory,
    /// unstored (the app's "Disk full" refusal never happens on desktop, document-open.md 4).
    fn flush_stores(&mut self) -> Vec<(String, u64)> {
        let Some(dir) = self.library_dir.clone() else { return Vec::new() };
        let author = self.author;
        let Some(d) = self.document.as_mut() else { return Vec::new() };
        d.stores_due = None;
        d.stores_first = None;
        // storeLinesForPageUnprotected runs clearDirtyAndUpdateIfNeeded first (0x1405702bf), so a
        // page file a sync placed since is read into the held scene before the write.
        for p in d.stores.clone() {
            d.read_file_into_held(&p);
        }
        // storeLinesForPageUnprotected stores only a page whose status is Ready; a page a
        // refused store left in an error status stays held, unstored ("page {} not ready after
        // update, status:{}").
        let pages: Vec<(String, Vec<u8>)> = std::mem::take(&mut d.stores)
            .into_iter()
            .filter(|p| match d.page_status.get(p) {
                Some(st) => {
                    log::info!("page {p} not ready after update, status:{}", *st as i32);
                    false
                }
                None => true,
            })
            .filter_map(|p| d.doc.pending.get(&p).map(|b| (p, b.clone())))
            .collect();
        if pages.is_empty() || !self.writable {
            return Vec::new();
        }
        let lib = crate::pageedit::Library { dir: &dir, author };
        let stored = match crate::pageedit::store_lines(&lib, &d.id, &pages) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("storeLines {}: {e:#}", d.id);
                return Vec::new();
            }
        };
        // A page the writer refused stays held, unstored, with the status it was given.
        for (p, b) in &stored.pages {
            d.page_stored(p, b);
        }
        d.page_status.extend(stored.refused);
        self.entries = crate::library::load(&dir);
        self.inactivity.update_all(&self.entries, crate::sync_report::now_ms());
        stored.pages.into_iter().map(|(p, b)| (p, b.len() as u64)).collect()
    }

    /// A store while the document is open: DocumentLockManager.linesStored keeps each page's
    /// size and restarts its upload timer; the Document's own handler requests no upload
    /// because linesStoredTriggersUpload is false (document-open.md 4).
    fn stored_while_open(&mut self, stored: Vec<(String, u64)>, now: f64) {
        let Some(d) = self.document.as_mut() else { return };
        if stored.is_empty() {
            return;
        }
        for (p, n) in stored {
            d.lock_pending.insert(p, n);
        }
        let sum = d.lock_pending.values().sum();
        d.lock_due = Some(now + upload_timeout(sum));
    }

    /// Entry::requestUploadLater for `id`: an entry sync (requestEntrySync, as in edit()).
    fn request_upload(&self, id: &str) {
        if let Some(tx) = self.sync_kick.as_ref().and_then(|k| k.lock().unwrap().clone()) {
            tx.send(crate::sync::Request { logout: false, entries: vec![id.to_string()] }).ok();
        }
    }

    /// The open document's id, current page and page overview selection.
    fn page_target(&self) -> Option<(String, usize, Vec<usize>)> {
        let d = self.document.as_ref()?;
        Some((d.id.clone(), d.current, d.overview.as_ref()?.selection.clone()))
    }

    fn set_page_after_edit(&mut self, current: usize, select: Option<Vec<usize>>) {
        if let Some(d) = self.document.as_mut() {
            d.reload(current);
            if let Some(ov) = d.overview.as_mut() {
                ov.current = d.current;
                if let Some(s) = select {
                    ov.select(s);
                }
            }
        }
    }

    /// PageActions.addNoteAction.
    fn page_add(&mut self, ctx: &egui::Context) {
        let Some((id, _, sel)) = self.page_target() else { return };
        if self.is_exporting(&id) {
            return self.page_toast("Unable to add page while file is being exported");
        }
        let count = self.document.as_ref().map_or(0, |d| d.doc.pages.len());
        let pos = sel.last().map_or(count, |l| l + 1);
        // The paper size comes from the highest selected page, or the last page.
        let from = sel.iter().max().copied().unwrap_or(count.saturating_sub(1));
        let held = self.document.as_ref().map(|d| d.doc.pending.clone()).unwrap_or_default();
        let Some(added) = self.page_op("addPage", |lib| crate::pageedit::add(lib, &id, pos, from, &held)) else { return };
        let cur = added.current;
        // doAddPage keeps the new scene in memory and defers the page.
        self.hold_scene(added);
        self.defer_page(cur, ctx.input(|i| i.time));
        if sel.is_empty() {
            // openPage(new, true): the overview hides and the document goes to the new page.
            let now = ctx.input(|i| i.time);
            if let Some(d) = self.document.as_mut() {
                d.reload(cur);
                d.overview = None;
                d.go_to_page(cur, now);
            }
            // openPage's textMode = true (PageOverview.qml addNoteAction).
            self.enter_text_mode(now);
        } else {
            self.set_page_after_edit(cur, Some(vec![cur]));
        }
    }

    /// PageActions.deletePageAction: the confirmation, or a toast.
    fn page_delete_asked(&mut self) {
        let Some((id, _, sel)) = self.page_target() else { return };
        if self.is_exporting(&id) {
            return self.page_toast("Unable to delete page while file is being exported");
        }
        if sel.is_empty() {
            return self.page_toast("Unable to delete page");
        }
        if let Some(ov) = self.document.as_mut().and_then(|d| d.overview.as_mut()) {
            ov.confirm_delete = true;
        }
    }

    /// The confirmation's accept: DocumentController.deletePages.
    fn page_delete(&mut self, pages: Vec<usize>) {
        let Some((id, current, _)) = self.page_target() else { return };
        if let Some(cur) = self.page_op("deletePages", |lib| crate::pageedit::delete(lib, &id, &pages, current)) {
            self.set_page_after_edit(cur, None);
        }
    }

    /// PageActions.duplicatePageAction: copyPages(doc, pages, doc, last selected + 1), then
    /// the copies are selected even when the copy was refused.
    fn page_duplicate(&mut self) {
        let Some((id, current, sel)) = self.page_target() else { return };
        if self.is_exporting(&id) {
            return self.page_toast("Unable to duplicate while the document is being exported");
        }
        let Some(&last) = sel.last() else { return self.page_toast("Unable to duplicate page") };
        let pos = last + 1;
        let r = self.page_op("copyPages", |lib| crate::pageedit::copy(lib, &id, &sel, &id, pos, current));
        let cur = match r {
            Some((cur, _)) => cur,
            None => {
                self.page_toast("Unable to duplicate page");
                current
            }
        };
        self.set_page_after_edit(cur, Some((pos..pos + sel.len()).collect()));
    }

    /// cutPageAction, copyPageAction, movePageAction.
    fn page_clip_set(&mut self, action: overview::ClipAction) {
        let Some((id, _, sel)) = self.page_target() else { return };
        let moving_pdf = self.document.as_ref().is_some_and(|d| (0..sel.len()).any(|i| d.doc.source_index(i).is_some()));
        self.page_clip = Some(overview::Clip { action, doc: id, pages: sel, moving_pdf });
        if action != overview::ClipAction::Copy
            && let Some(ov) = self.document.as_mut().and_then(|d| d.overview.as_mut())
        {
            ov.selection.clear();
        }
    }

    /// PageActions.moveTo(index): Move and Cut through movePages, Copy through copyPages.
    fn page_move_to(&mut self, index: usize) {
        let Some((here, current, _)) = self.page_target() else { return };
        let clip = self.page_clip.clone().filter(|c| !c.pages.is_empty() && self.entries.iter().any(|e| e.id == c.doc));
        let Some(clip) = clip else {
            let moving = self.page_clip.as_ref().is_some_and(|c| c.action == overview::ClipAction::Move);
            return self.page_toast(if moving { "Unable to move pages" } else { "Unable to paste pages" });
        };
        let select = overview::moved_selection(&clip, &here, index);
        let src_current = self.entries.iter().find(|e| e.id == clip.doc).map_or(0, |e| e.last_opened_page.max(0) as usize);
        let same = clip.doc == here;
        let r = match clip.action {
            overview::ClipAction::Copy => self.page_op("copyPages", |lib| crate::pageedit::copy(lib, &clip.doc, &clip.pages, &here, index, current).map(|r| r.0)),
            _ if same => self.page_op("movePages", |lib| crate::pageedit::move_pages(lib, &here, &clip.pages, index, current)),
            _ => self.page_op("movePages", |lib| crate::pageedit::move_across(lib, &clip.doc, &clip.pages, &here, index, (src_current, current))),
        };
        let Some(cur) = r else {
            let text = match clip.action {
                overview::ClipAction::Move if clip.pages.len() == 1 => "Unable to move page",
                overview::ClipAction::Move => "Unable to move pages",
                _ => "Unable to paste pages",
            };
            return self.page_toast(text);
        };
        self.page_clip = match clip.action {
            overview::ClipAction::Move => None,
            // Cut becomes a Copy of the pasted pages; a Copy points at the new pages.
            _ => Some(overview::Clip { action: overview::ClipAction::Copy, doc: here.clone(), pages: select.clone(), moving_pdf: false }),
        };
        self.set_page_after_edit(cur, Some(select));
        if let (Some(c), Some(d)) = (self.page_clip.as_mut(), self.document.as_ref()) {
            c.moving_pdf = (0..c.pages.len()).any(|i| d.doc.source_index(i).is_some());
        }
    }

    fn library_screen(&mut self, ui: &mut egui::Ui, c: &Ctx) {
        let ctx = ui.ctx().clone();
        let language = crate::i18n::language_code();
        let values = sheets::Values {
            email: &self.email,
            subscribed: false,
            logged_in: self.logged_in,
            client_edit: self.client_edit,
            language: &language,
            hwc_language: &self.hwc_language.clone(),
            paper: self.paper,
            windows_fonts: &self.windows_fonts.clone(),
            checker: &self.checker,
        };
        if let Some(d) = self.windows_fonts_pick.lock().unwrap().take() {
            self.windows_fonts = d.to_string_lossy().into_owned();
            let mut st = crate::store::load_settings();
            st.windows_fonts = Some(self.windows_fonts.clone());
            if let Err(e) = crate::store::save_settings(&st) {
                log::warn!("saving settings: {e:#}");
            }
        }
        let mut settings_out = Vec::new();
        let paper_before = self.paper;
        let (settings, paper) = (&mut self.settings, &mut self.paper);
        let open = settings.open();
        // RecoveryPopup ignores Escape (line 14); the page under it must not see it either.
        let popup = self.recovery.visible;
        let mut draw = |ui: &mut egui::Ui| {
            if popup {
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            }
            settings_out = settings.ui(ui, &values, paper)
        };
        // A dialog or popup over the library (the tag popup, the delete confirmation, What's new)
        // takes keyboard focus in the app, so the grid's Keys handler and Ctrl+F see nothing
        // while one is up. Ctx.active stays as main.qml computes it for the actions.
        let mut grid = c.clone();
        grid.active &= self.dialog.is_none();
        self.library.excluded = self.entries.iter().filter(|e| self.inactivity.is_excluded(&e.id)).map(|e| e.id.clone()).collect();
        let outs = self.library.ui(ui, &grid, &self.entries, if open { Some(&mut draw) } else { None });
        if let Some(code) = self.settings.take_language() {
            self.set_language(code);
        }
        self.selected_inactive(ui);
        if self.paper != paper_before {
            // The paperSize setter writes "PaperSize" when the value changes.
            let mut st = crate::store::load_settings();
            st.paper_size = Some(self.paper);
            if let Err(e) = crate::store::save_settings(&st) {
                log::warn!("saving settings: {e:#}");
            }
        }
        for o in outs {
            match o {
                library::Out::Action(a) => self.run(&ctx, a),
                library::Out::OpenSettings => self.settings.show(),
                library::Out::TopLevel => self.settings.hide(),
                library::Out::Open => {
                    if let [one] = self.library.selection.as_slice() {
                        let id = one.clone();
                        self.open_document(&ctx, &id, None);
                    }
                }
                library::Out::OpenEntry(id) => self.open_document(&ctx, &id, None),
                library::Out::OpenPage(doc, page) => self.open_document(&ctx, &doc, Some(page)),
                library::Out::AbortExport(id) => self.abort_export(&id),
                library::Out::TogglePinned(id) => {
                    self.edit("togglePinned", |d, all| crate::library::edit::toggle_pinned(d, all, std::slice::from_ref(&id)));
                }
                library::Out::Move(ids, target) => {
                    if target == crate::library::TRASH_ID {
                        self.edit("moveEntriesToTrash", |d, _| crate::library::edit::trash(d, &ids));
                    } else {
                        self.edit("moveEntries", |d, _| crate::library::edit::move_entries(d, &ids, &target));
                    }
                }
                library::Out::SortOrder(o) => {
                    self.library.sort_order = o;
                    let mut st = crate::store::load_settings();
                    st.home_sort_order = o as i64;
                    if let Err(e) = crate::store::save_settings(&st) {
                        log::warn!("saving settings: {e:#}");
                    }
                }
                library::Out::Rename(id, name) => {
                    // setVisibleName refuses a name that is empty after trimming, silently.
                    if name.trim().is_empty() {
                        log::warn!("Invalid entry name");
                    } else {
                        self.edit("setVisibleName", |d, _| crate::library::edit::rename(d, &id, &name).map(|_| ()));
                    }
                }
            }
        }
        for o in settings_out {
            match o {
                sheets::Out::OpenUrl(u) => self.open_url(u),
                sheets::Out::ConfirmLogout => self.dialog = Some(Dialog::LogoutConfirm),
                sheets::Out::WhatsNew => self.dialog = Some(Dialog::WhatsNew),
                sheets::Out::RestartTutorial => self.onboarding.show(),
                sheets::Out::DiscoverDevice => self.recovery.discover(ui.ctx()),
                sheets::Out::CheckSync => self.start_check(),
                sheets::Out::SetHwcLanguage(code) => {
                    // The setter writes on every click (docs/traces/dialogs-shell.md row 4).
                    let mut st = crate::store::load_settings();
                    st.set_handwriting_conversion_language(code, sheets::hwc_valid);
                    if let Err(e) = crate::store::save_settings(&st) {
                        log::warn!("saving settings: {e:#}");
                    }
                    self.hwc_language = st.handwriting_conversion_language(sheets::hwc_valid);
                }
                sheets::Out::PickWindowsFonts => {
                    let (slot, ctx) = (self.windows_fonts_pick.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                        if let Some(f) = rt.block_on(rfd::AsyncFileDialog::new().set_title("Choose the Windows fonts folder").pick_folder()) {
                            *slot.lock().unwrap() = Some(f.path().to_owned());
                            ctx.request_repaint();
                        }
                    });
                }
            }
        }
    }

    fn dialogs(&mut self, ui: &mut egui::Ui) {
        let Some(d) = self.dialog else { return };
        let close = match d {
            Dialog::LogoutConfirm => {
                // The text is rich text with the email in bold; drawn plain here.
                let line = tr("LogoutConfirmDialog", "Logging out <b>%1</b> will remove all documents from this app.").replace("%1", &self.email).replace("<b>", "").replace("</b>", "");
                match sheets::confirm(ui, &tr("LogoutConfirmDialog", "Log out?"), &line, &tr("LogoutConfirmDialog", "Log out")) {
                    Some(true) => {
                        // onAccepted: show logoutBlocker, then runTimer (150 ms). Without an
                        // auth handler (tests) there is no loggedInChanged to hide the cover.
                        if self.requests.is_some() {
                            self.logout_cover = true;
                            self.logout_at = Some(ui.input(|i| i.time) + 0.15);
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
                        } else {
                            log::warn!("no handler for logout yet");
                        }
                        true
                    }
                    Some(false) => true,
                    None => false,
                }
            }
            // UX-FIX(qml/client/settings/AboutSettingsDialog.qml:18): app shows "reMarkable for
            // <os>"; we show "rmclient for <os>" and the not-affiliated line because the project
            // is not reMarkable's product (trademark, docs/publishing.md 1).
            Dialog::About => sheets::placeholder(
                ui,
                "About",
                &format!("{}\n{}\n\n{}", sheets::about_row(), sheets::version_text(), sheets::NOT_AFFILIATED),
                260.0,
            ),
            Dialog::WhatsNew => {
                let mut url = None;
                let closed = whatsnew::ui(ui, &self.whats_new, &mut url);
                if let Some(u) = url {
                    self.open_url(&u);
                }
                if closed == Some(whatsnew::Close::Read)
                    && let Some(v) = self.whats_new.read_marker()
                {
                    // markWhatsNewAsRead: PlatformHelpers.setValue(WhatsNewVersionRead, version).
                    let mut st = crate::store::load_settings();
                    st.whats_new_version_read = Some(v.to_owned());
                    if let Err(e) = crate::store::save_settings(&st) {
                        log::warn!("saving settings: {e:#}");
                    }
                }
                closed.is_some()
            }
            Dialog::Naming("New folder") => match sheets::naming(ui, "New folder", &mut self.naming_text, std::mem::take(&mut self.naming_fresh), None) {
                Some(true) => {
                    let (name, parent) = (self.naming_text.clone(), self.library.dir.clone());
                    let mut made = None;
                    self.edit("createCollection", |d, _| {
                        made = Some(crate::library::edit::create_collection(d, &parent, &name)?);
                        Ok(())
                    });
                    if let Some(id) = made {
                        self.library.navigate_to(&id);
                    }
                    true
                }
                Some(false) => true,
                None => false,
            },
            Dialog::Naming("New notebook") => {
                match sheets::naming(ui, "New notebook", &mut self.naming_text, std::mem::take(&mut self.naming_fresh), Some(&mut self.naming_cover)) {
                    Some(true) => {
                        let ctx = ui.ctx().clone();
                        let (name, parent, cover) = (self.naming_text.clone(), self.library.dir.clone(), self.naming_cover);
                        self.create_notebook(&ctx, &name, &parent, cover);
                        true
                    }
                    Some(false) => true,
                    None => false,
                }
            }
            Dialog::Naming(title) => sheets::placeholder(ui, title, "Not built yet.", 200.0),
            // onAccepted: if modified, setEntryTags(id, selectedTags, partiallySelectedTags)
            // for each selected entry, then clear the selection.
            Dialog::Tags => {
                let all = crate::library::tag_labels(&self.entries);
                match sheets::tag_popup(ui, &mut self.tag_popup, &all) {
                    // Escape: the navigator clears the selection, which hides the Tag button the
                    // popup points to, and that cancels it (onVisibleChanged -> cancel()).
                    Some(false) => {
                        self.library.selection.clear();
                        self.library.page_selection.clear();
                        true
                    }
                    Some(true) => {
                        if self.tag_popup.modified {
                            let ids = std::mem::take(&mut self.library.selection);
                            let pages = std::mem::take(&mut self.library.page_selection);
                            let (tags, keep) = (self.tag_popup.selected.clone(), self.tag_popup.partial.clone());
                            if self.library.filter == actions::Filter::Tags {
                                self.library.reset_tag_filter();
                            }
                            // TagUtils.setTagOnSelections: one setPageTags per document with
                            // its selected pages, then setEntryTags per selected entry.
                            let mut by_doc: Vec<(String, Vec<usize>)> = Vec::new();
                            for (doc, pg) in pages {
                                match by_doc.iter_mut().find(|(d, _)| *d == doc) {
                                    Some((_, v)) => v.push(pg),
                                    None => by_doc.push((doc, vec![pg])),
                                }
                            }
                            self.edit("setEntryTags", |d, _| {
                                for (doc, pgs) in &by_doc {
                                    crate::library::edit::set_page_tags(d, doc, pgs, &tags, &keep)?;
                                }
                                for id in &ids {
                                    crate::library::edit::set_entry_tags(d, id, &tags, &keep)?;
                                }
                                Ok(())
                            });
                        }
                        true
                    }
                    None => false,
                }
            }
            // PageOverview's tagPopup.onAccepted: if modified, setEntryTags for every id in
            // DocumentSelection (the library's selection, which opening a document leaves as
            // it was), setPageTags(document.id, pages, selected, partial), then clear the
            // page selection. The filter is left as it is.
            Dialog::PageTags => {
                let all = crate::library::tag_labels(&self.entries);
                let (doc, pages) = self.page_tag_target.clone();
                match sheets::tag_popup(ui, &mut self.tag_popup, &all) {
                    // Escape reaches PageOverview.onEscape, whose page selection clear hides the
                    // ActionBar's Tag button the popup points to, and that cancels it
                    // (TagSelectionPopup.qml:153-159; inferred, as in the library).
                    Some(false) => {
                        if let Some(ov) = self.document.as_mut().and_then(|d| d.overview.as_mut()) {
                            ov.selection.clear();
                        }
                        true
                    }
                    Some(true) => {
                        if self.tag_popup.modified {
                            let ids = self.library.selection.clone();
                            let (tags, keep) = (self.tag_popup.selected.clone(), self.tag_popup.partial.clone());
                            self.edit("setPageTags", |d, _| {
                                for id in &ids {
                                    crate::library::edit::set_entry_tags(d, id, &tags, &keep)?;
                                }
                                if !pages.is_empty() {
                                    crate::library::edit::set_page_tags(d, &doc, &pages, &tags, &keep)?;
                                }
                                Ok(())
                            });
                            if let Some(ov) = self.document.as_mut().and_then(|d| d.overview.as_mut()) {
                                ov.selection.clear();
                            }
                        }
                        true
                    }
                    None => false,
                }
            }
            Dialog::ConfirmDelete(title) => {
                let line = if self.library.selection.len() > 1 {
                    "The items will be deleted permanently across all your synced devices."
                } else {
                    "The item will be deleted permanently across all your synced devices."
                };
                match sheets::confirm(ui, title, line, "Delete") {
                    Some(true) => {
                        let ids = std::mem::take(&mut self.library.selection);
                        self.edit("deleteEntries", |d, all| crate::library::edit::delete(d, all, &ids).map(|_| ()));
                        true
                    }
                    Some(false) => {
                        self.library.selection.clear();
                        true
                    }
                    None => false,
                }
            }
            Dialog::Export => self.export_dialog_ui(ui),
            Dialog::UnableToView(t) => sheets::notice(ui, "Unable to view", t.description(), "Cancel"),
            // SoftwareUpdateDialog.qml: accepting hides it and opens the download page
            // (main.qml:411-414); Cancel only hides it.
            Dialog::UnsupportedVersion => {
                let r = sheets::confirm(
                    ui,
                    &tr("SoftwareUpdateDialog", "Update software to view"),
                    &tr("SoftwareUpdateDialog", "This document is not supported by your current software version."),
                    &tr("SoftwareUpdateDialog", "Check for updates"),
                );
                if r == Some(true) {
                    self.open_url(UPDATE_PAGE_URL);
                }
                r.is_some()
            }
        };
        if close {
            self.dialog = None;
        }
    }

    fn paint_toast(&mut self, ui: &mut egui::Ui) {
        let now = ui.input(|i| i.time);
        // UX-FIX(QFontDatabasePrivate::findFont): app never lacks Windows' fonts; we tell the
        // user once per book when we lay one out in the embedded fallback fonts (epub/fallback.rs),
        // for 8 s as the login toasts, since the text is long.
        if self.toast.is_none()
            && let Some(m) = crate::epub::fallback::take_notice()
        {
            self.toast = Some((m, now + LOGIN_TOAST_SECS));
        }
        if std::mem::take(&mut self.toast_pending)
            && let Some((_, until)) = self.toast.as_mut()
        {
            *until = now + TOAST_SECS;
        }
        let Some((text, until)) = &self.toast else { return };
        if now < *until {
            let r = ui.max_rect();
            ui.painter().text(Pos2::new(r.center().x, r.bottom() - 40.0), Align2::CENTER_CENTER, text, FontId::proportional(15.0), pal().dark);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(until - now));
        } else {
            self.toast = None;
        }
    }

    /// fullScreenAction: showFullScreen / showNormal on activeWindow.
    fn toggle_active_fullscreen(&mut self, ctx: &egui::Context) {
        if self.viewer.is_some() && self.viewer_is_active_window.load(Ordering::SeqCst) {
            let full = !self.pic.lock().unwrap().fullscreen;
            ctx.send_viewport_cmd_to(viewer_id(), ViewportCommand::Fullscreen(full));
        } else {
            self.main_fullscreen = !self.main_fullscreen;
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Fullscreen(self.main_fullscreen));
        }
    }

    fn accept_sheet(&mut self, ui: &mut egui::Ui) {
        let (left, right, ret, esc) = ui.input(|i| {
            (i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape))
        });
        if left || right {
            // setButtonFocus: Cancel if Accept had focus, otherwise Accept.
            self.accept_focus = Some(self.accept_focus != Some(true));
        }
        let mut answer = None;
        sheet(ui, screenshare::ACCEPT_TITLE, Some(screenshare::ACCEPT_TEXT), |ui| {
            if focus_button(ui, "Cancel", self.accept_focus == Some(false)).clicked() {
                answer = Some(Cmd::Decline);
            }
            if focus_button(ui, "Accept", self.accept_focus == Some(true)).clicked() {
                answer = Some(Cmd::Accept);
            }
        });
        if ret && answer.is_none() {
            answer = Some(if self.accept_focus == Some(false) { Cmd::Decline } else { Cmd::Accept });
        }
        if let Some(c) = answer {
            self.send(c);
            self.accept_dialog = false;
        } else if esc {
            // SheetDialog: Escape hides without accepting or declining.
            self.accept_dialog = false;
        }
        if !self.accept_dialog {
            self.accept_focus = None;
        }
    }

    fn disconnect_sheet(&mut self, ui: &mut egui::Ui) {
        let mut close = ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape));
        sheet(ui, screenshare::DISCONNECT_TITLE, None, |ui| {
            close |= focus_button(ui, "Close", true).clicked();
        });
        if close {
            self.disconnect_dialog = false;
        }
    }

    fn viewer_window(&mut self, ctx: &egui::Context) {
        let Some(size) = self.viewer else { return };
        let builder = ViewportBuilder::default().with_title("Screen Share").with_app_id("rmclient").with_inner_size(size);
        let (pic, closed, is_active) = (self.pic.clone(), self.viewer_closed.clone(), self.viewer_is_active_window.clone());
        ctx.show_viewport_deferred(viewer_id(), builder, move |ui, _| {
            let (req, keys, full, focused, f11) = ui.input(|i| {
                let ctrl = |k| i.modifiers.matches_exact(Modifiers::COMMAND) && i.key_pressed(k);
                (
                    i.viewport().close_requested(),
                    // Shortcut { sequence: StandardKey.Close } binds Ctrl+F4 only on Windows.
                    ctrl(Key::F4),
                    i.viewport().fullscreen,
                    i.viewport().focused == Some(true),
                    i.key_pressed(Key::F11),
                )
            });
            // UX-FIX(main.qml:187-191, ActionManager.qml:325-338): the app sets activeWindow to
            // the viewer only when it is created and moves it to the main window whenever that
            // becomes active, never back, so after one visit to the main window Ctrl+F4 in the
            // viewer does nothing. We make the viewer activeWindow again whenever it has focus,
            // so the shortcut always works where it is pressed.
            if focused {
                is_active.store(true, Ordering::SeqCst);
            }
            // The viewer's Shortcut triggers closeAction, which closes activeWindow when that
            // is not the main window.
            let keys = keys && is_active.load(Ordering::SeqCst);
            // UX-FIX(main.qml fullScreenAction, StandardKey.FullScreen on the main window's menu
            // item): the app's F11 belongs to the main window, so the viewer has no key of its
            // own for fullscreen. F11 pressed in the viewer toggles the viewer.
            if f11 {
                let now = pic.lock().unwrap().fullscreen;
                ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(!now));
            }
            if req || keys {
                closed.store(true, Ordering::SeqCst);
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
            let mut pic = pic.lock().unwrap();
            if let Some(f) = full {
                pic.fullscreen = f;
            }
            let bg = if pic.fullscreen { pal().dark } else { pal().light };
            egui::CentralPanel::default().frame(egui::Frame::new().fill(bg)).show(ui, |ui| {
                // Swallow clicks, as the app's full-window MouseArea does.
                let area = ui.allocate_rect(ui.max_rect(), Sense::click());
                screenshare::paint_picture(&pic, ui, area.rect);
            });
        });
    }
}

/// Dev hook: with RMCLIENT_SCREENSHOT=<file.png> the app saves its own main window after a
/// few frames and quits (for checking the UI without capturing anything else on screen).
/// RMCLIENT_SCREENSHOT_AFTER=<seconds> waits that long first (e.g. past the sync bar's 20 s).
/// With a ChildWindow open it saves that window instead.
fn self_screenshot(ctx: &egui::Context, frames: &mut u32, target: ViewportId) {
    let Some(path) = std::env::var_os("RMCLIENT_SCREENSHOT") else { return };
    let after: f64 = std::env::var("RMCLIENT_SCREENSHOT_AFTER").ok().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    if *frames < 29 || ctx.input(|i| i.time) >= after {
        *frames += 1;
    }
    // egui repaints only on input; keep frames coming until the shot is taken.
    if *frames <= 30 {
        ctx.request_repaint();
    }
    if *frames == 30 {
        let c = ctx.clone();
        let cb = egui::ScreenshotCallback::new(move |img: std::sync::Arc<egui::ColorImage>| {
            let save = || -> anyhow::Result<()> {
                let f = std::io::BufWriter::new(std::fs::File::create(&path)?);
                let mut enc = png::Encoder::new(f, img.resolution()[0] as u32, img.resolution()[1] as u32);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header()?.write_image_data(img.as_raw())?;
                Ok(())
            };
            match save() {
                Ok(()) => log::info!("screenshot saved to {}", std::path::Path::new(&path).display()),
                Err(e) => log::error!("screenshot: {e:#}"),
            }
            c.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            c.request_repaint();
        });
        ctx.send_viewport_cmd_to(target, ViewportCommand::Screenshot(cb));
    }
    ctx.request_repaint();
}

impl eframe::App for App {
    /// The root viewport's clipboard events for text fields (clipboard_events).
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        clipboard_events(&mut raw_input.events, crate::images::clip::Offer::read_text);
    }

    /// Shutdown: the open document's worker completes its deferred work.
    fn on_exit(&mut self) {
        self.release_document();
        self.release_children();
        // The workers' destruction interrupts any renderer still initializing and waits for it.
        if let Some(dir) = &self.library_dir {
            crate::docload::shut_down(dir);
        }
    }

    /// Runs before every pass and also while the main window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        palette::follow(ctx);
        let mut any = false;
        // SparkleWindows' init at start: automatic checks every 3600 s.
        self.updater.start(ctx);
        self.app_resources.start(ctx);
        // The helper's SYNC_REFRESH_INACTIVE_MS timer (Limited mode only).
        let now = ctx.input(|i| i.time);
        self.clock = now;
        self.document_timers(ctx, now);
        self.child_timers(ctx, now);
        self.logout_timer(ctx, now);
        if let Some(wait) = self.inactivity.tick(&self.entries, now, crate::sync_report::now_ms()) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait.max(1.0)));
        }
        let folder = self.export_folder.lock().unwrap().take();
        if let Some(folder) = folder {
            match self.export_format.take() {
                _ if folder.as_os_str().is_empty() => self.export_close(),
                Some(f) => self.export_documents(f, &folder),
                None => self.export_bundles(&folder),
            }
        }
        self.poll_exports(now);
        if !self.exports.is_empty() || !self.library.export_checks.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.take_imports(ctx, now);
        self.poll_imports(ctx, now, false);

        while let Ok(e) = self.events.try_recv() {
            self.event(ctx, e);
            any = true;
        }
        while let Some(e) = self.auth_events.as_ref().and_then(|r| r.try_recv().ok()) {
            self.auth_event(ctx, e);
        }
        if self.viewer_closed.swap(false, Ordering::SeqCst) && self.viewer.is_some() {
            // onClosing: ScreenShareClient.stop(), drop the window.
            self.viewer = None;
            self.send(Cmd::Stop);
        }
        self.upload();
        if any {
            ctx.request_repaint_of(viewer_id());
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.ui_time = ui.input(|i| i.time);
        self.checker.tick(self.ui_time);
        let ctx = ui.ctx().clone();
        let target = self.children.first().map_or(ViewportId::ROOT, |c| c.id);
        self_screenshot(&ctx, &mut self.frames, target);
        self.take_drop(&ctx);
        self.shot_image_step(&ctx);
        ctx.input(|i| {
            if let Some(r) = i.viewport().inner_rect {
                self.main_size = r.size();
            }
            if let Some(f) = i.viewport().fullscreen {
                self.main_fullscreen = f;
            }
            // onActiveChanged: the main window becoming active makes it activeWindow.
            let focused = i.viewport().focused.unwrap_or(false);
            if focused && !self.main_focused {
                self.viewer_is_active_window.store(false, Ordering::SeqCst);
                self.active_child = None;
                self.clip_viewing = false;
            }
            self.main_focused = focused;
        });
        self.watch_clipboard();
        // Action shortcuts belong to the main window (main.md 4.4).
        if self.main_focused {
            self.action_keys(&ctx);
        }
        self.main_window(ui);
        self.child_windows(&ctx);
        self.viewer_window(&ctx);
    }
}

/// What egui-winit's clipboard shortcuts gave egui's text fields. rmclient turns them off
/// (main.rs): egui-winit drops Ctrl+V when the clipboard has no text/plain and no image, as
/// after a selection conversion (text/html only), so the Paste action never saw it. The key
/// events stay for the actions (actions::match_shortcut); before each key press egui-winit
/// would have taken, this adds Event::Copy or Cut, and Event::Paste with the clipboard's text
/// when there is some (CRLF as LF, as egui-winit does). The root viewport
/// runs it from App::raw_input_hook, each ChildWindow at the start of its pass (eframe calls
/// the hook for the root only).
pub(crate) fn clipboard_events(events: &mut Vec<egui::Event>, read_text: impl Fn() -> Option<String>) {
    let mut out = Vec::with_capacity(events.len());
    for e in events.drain(..) {
        if let egui::Event::Key { key, pressed: true, modifiers: m, .. } = &e {
            // egui-winit's is_cut_command, is_copy_command and is_paste_command on Linux.
            let only = m.command_only();
            if *key == Key::Cut || (only && *key == Key::X) {
                out.push(egui::Event::Cut);
            } else if *key == Key::Copy || (only && *key == Key::C) {
                out.push(egui::Event::Copy);
            } else if (*key == Key::Paste || (only && *key == Key::V))
                && let Some(t) = read_text().map(|t| t.replace("\r\n", "\n")).filter(|t| !t.is_empty())
            {
                out.push(egui::Event::Paste(t));
            }
        }
        out.push(e);
    }
    *events = out;
}

impl App {
    /// The window's action shortcuts (main.md 4.4), for the main window and each ChildWindow.
    /// Text fields keep their keys (they accept ShortcutOverride). The SceneView does not
    /// (docs/traces/text-mode.md E.4), so in text mode an enabled action takes its key before
    /// SceneKeyHandler, and only a disabled one leaves it to the SceneView's handler
    /// (Document::text_keys, text-mode.md C.1): Ctrl+Z and Ctrl+Y with nothing to undo or
    /// redo, Ctrl+A while the search view shows, Delete. The shortcut map eats the key it
    /// matched, so the key is taken out of this frame's input in text mode.
    fn action_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let c = self.ctx();
        let Some(a) = ctx.input(|i| actions::match_shortcut(i, &c)) else { return };
        if self.document.as_ref().is_some_and(|d| d.text.active && d.overview.is_none()) {
            ctx.input_mut(|i| {
                for s in actions::shortcuts(a, &c) {
                    i.consume_shortcut(&s);
                }
            });
        }
        self.run(ctx, a);
    }
}

#[cfg(test)]
impl App {
    /// Waits for every running export and handles its result.
    fn finish_exports(&mut self) {
        while !self.exports.is_empty() {
            self.poll_exports(0.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_default_size() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let app = App::new(tx, rx, SharedFb::default(), true);
        assert_eq!(app.viewer_size(), Vec2::new(1050.0, 787.0));
    }

    #[test]
    fn login_events_drive_the_wizard() {
        use crate::api::LoginResult;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let mut app = App::new(tx, rx, SharedFb::default(), false);
        app.wizard.page = login::Page::Waiting;

        // UX-FIX: Ok with an error (a generic failure) goes back to the code page and toasts
        // the request's error for 8 s.
        app.auth_event(&ctx, AuthEvent::LoginFinished { result: LoginResult::Ok, message: "Bad request".into(), error: Some("HTTP 400: Bad request".into()) });
        assert!(!app.logged_in);
        assert_eq!(app.wizard.page, login::Page::Login);
        assert_eq!(app.toast.as_ref().unwrap().0, "HTTP 400: Bad request");
        // Even an empty loginErrorMessage (a whitespace body) is a failure, not a login.
        app.wizard.page = login::Page::Waiting;
        app.auth_event(&ctx, AuthEvent::LoginFinished { result: LoginResult::Ok, message: String::new(), error: Some("HTTP 500:".into()) });
        assert!(!app.logged_in);
        assert_eq!(app.wizard.page, login::Page::Login);

        app.auth_event(&ctx, AuthEvent::LoginFinished { result: LoginResult::DeviceAlreadyConnected, message: String::new(), error: Some("HTTP 409".into()) });
        assert_eq!(app.toast.as_ref().unwrap().0, "HTTP 409");

        app.auth_event(&ctx, AuthEvent::LoginFinished { result: LoginResult::Ok, message: String::new(), error: None });
        assert!(app.logged_in && app.ctx().active, "wizard gone, actions live");

        // A user-token error toasts its body; the wizard's page does not move.
        app.auth_event(&ctx, AuthEvent::UserTokenErrorMessage("You must connect a rM device".into()));
        assert_eq!(app.toast.as_ref().unwrap().0, "You must connect a rM device");
        app.auth_event(&ctx, AuthEvent::DeviceMissing(true));
        assert_eq!(app.wizard.page, login::Page::MissingDevice);
        assert!(!app.ctx().active);
        app.auth_event(&ctx, AuthEvent::DeviceMissing(false));

        app.settings.show();
        app.entries.push(crate::library::parse_metadata("x", br#"{"visibleName":"old"}"#).unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let (_tx, done) = std::sync::mpsc::channel();
        app.exports.push(ExportJob { id: "x".into(), name: "old".into(), format: crate::export::Format::Pdf, progress: Arc::new(std::sync::atomic::AtomicU64::new(0)), cancel: cancel.clone(), aborted: false, done });
        app.auth_event(&ctx, AuthEvent::LoggedOut);
        assert!(cancel.load(Ordering::SeqCst), "logout trips the running export's cancel token");
        assert!(!app.logged_in && !app.settings.open());
        assert!(app.entries.is_empty(), "the old user's library is gone");
        assert_eq!(app.wizard.page, login::Page::Intro);
    }

    /// A dialog over the library takes the keyboard: Enter under the delete confirmation does
    /// not open the focused folder behind it, and does once the dialog is gone.
    #[test]
    fn wheel_notch_is_120_angle_units() {
        let d = egui::vec2(0.0, 1.0);
        assert_eq!(angle_delta_y(egui::MouseWheelUnit::Line, d), 120.0);
        assert_eq!(angle_delta_y(egui::MouseWheelUnit::Point, d * 30.0), 30.0);
        let ctx = egui::Context::default();
        use_windows_wheel(&ctx);
        assert_eq!(ctx.options(|o| o.input_options.line_scroll_speed), 120.0);
    }

    #[test]
    fn grid_keys_are_inert_under_a_dialog() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let dir = std::env::temp_dir().join(format!("rmclient-gridkeys-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let a = edit::create_collection(&dir, "", "A").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.logged_in = true;
        app.library.selection = vec![a.clone()];
        app.library.focus = Some(a.clone());
        let ctx = egui::Context::default();
        let enter = |app: &mut App| {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
            ctx.run_ui(input, |ui| {
                let c = app.ctx();
                app.library_screen(ui, &c);
            })
            .textures_delta
            .clear();
        };
        app.dialog = Some(Dialog::ConfirmDelete("Delete item permanently?"));
        enter(&mut app);
        assert_eq!(app.library.dir, "", "Enter under the dialog opened nothing");
        app.dialog = None;
        enter(&mut app);
        assert_eq!(app.library.dir, a, "without the dialog Enter opens the folder");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The star on a tile (library.rs tile_star, a UX-FIX): a click favorites that entry alone
    /// without selecting it, and a second click unfavorites it; the selection's action reads
    /// "Unfavorite" only when every selected entry is a favorite.
    #[test]
    fn a_tiles_star_toggles_the_favorite_and_the_action_says_which() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-star-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let a = edit::create_collection(&dir, "", "A").unwrap();
        let b = edit::create_collection(&dir, "", "B").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let pinned = |app: &App, id: &str| app.entries.iter().any(|e| e.id == id && e.pinned);
        let click = |app: &mut App, at: Pos2| {
            frame(app, vec![egui::Event::PointerMoved(at)]);
            frame(app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
            frame(app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let star = library::folder_star_at(app.library.folder_rect(&a).expect("folder A drawn"));
        click(&mut app, star);
        assert!(pinned(&app, &a) && !pinned(&app, &b));
        assert!(app.library.selection.is_empty(), "the star does not select the tile");

        app.library.selection = vec![a.clone()];
        assert_eq!(actions::props(A::Bookmark, &app.ctx()).text, "Unfavorite");
        app.library.selection = vec![a.clone(), b.clone()];
        assert_eq!(actions::props(A::Bookmark, &app.ctx()).text, "Favorite", "not all are favorites");
        app.library.selection.clear();

        frame(&mut app, vec![]);
        let star = library::folder_star_at(app.library.folder_rect(&a).unwrap());
        click(&mut app, star);
        assert!(!pinned(&app, &a), "a second click unfavorites");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The library actions go through LibraryController's edits, follow the app's enable
    /// rules, and ask the sync task for a run.
    #[test]
    fn library_actions_edit_and_kick_sync() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-actions-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let a = edit::create_collection(&dir, "", "A").unwrap();
        let b = edit::create_collection(&dir, "", "B").unwrap();
        let kick: SyncKick = Arc::default();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        *kick.lock().unwrap() = Some(ktx);
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(kick);
        let parent = |app: &App, id: &str| app.entries.iter().find(|e| e.id == id).map(|e| e.parent.clone());

        // Favorite pins; the second toggle unpins.
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Bookmark);
        assert!(app.entries.iter().any(|e| e.id == a && e.pinned));
        assert_eq!(krx.try_recv().unwrap().entries, vec![a.clone()], "an edit asks for an entry sync");

        // Cut B, paste into A: B moves; pasting again would clone, so nothing moves.
        app.library.selection = vec![b.clone()];
        app.run(&ctx, A::Cut);
        assert!(app.library.selection.is_empty());
        app.library.navigate_to(&a);
        app.run(&ctx, A::Paste);
        assert_eq!(parent(&app, &b).as_deref(), Some(a.as_str()));

        // Delete outside the trash moves to the trash, without asking.
        app.library.navigate_to("");
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Delete);
        assert_eq!(parent(&app, &a).as_deref(), Some("trash"));
        assert!(app.dialog.is_none());

        // In the trash: Rename and Favorite are off, Delete asks first.
        app.library.navigate_to("trash");
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Rename);
        assert!(app.library.rename_id.is_none(), "no rename in the trash");
        app.run(&ctx, A::Delete);
        assert_eq!(app.dialog, Some(Dialog::ConfirmDelete("Delete item permanently?")));
        app.dialog = None;
        app.run(&ctx, A::Restore);
        assert_eq!(parent(&app, &a).as_deref(), Some(""));

        // Tag: a partial tag stays on the entries that have it, a new one goes on all.
        let docs: Vec<String> = (0..2)
            .map(|i| {
                let id = uuid::Uuid::new_v4().to_string();
                std::fs::write(dir.join(format!("{id}.metadata")), br#"{"type":"DocumentType","visibleName":"d","parent":""}"#).unwrap();
                let tags = if i == 0 { r#"[{"name":"A","timestamp":1}]"# } else { "[]" };
                std::fs::write(dir.join(format!("{id}.content")), format!(r#"{{"tags":{tags}}}"#)).unwrap();
                id
            })
            .collect();
        app.entries = crate::library::load(&dir);
        app.library.navigate_to("");
        app.library.selection = docs.clone();
        app.run(&ctx, A::Tag);
        assert_eq!(app.dialog, Some(Dialog::Tags));
        assert_eq!((app.tag_popup.partial.clone(), app.tag_popup.visible_tags[0].clone()), (vec!["A".to_string()], "A".to_string()));
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let esc = || egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        // Escape cancels: nothing applied, selection cleared.
        app.tag_popup.toggle("Z");
        frame(&mut app, vec![]);
        frame(&mut app, vec![esc()]);
        assert!(app.dialog.is_none() && app.library.selection.is_empty());
        assert!(app.entries.iter().all(|e| e.tags.iter().all(|t| t.0 != "Z")));
        // A click outside the card accepts.
        app.library.selection = docs.clone();
        app.run(&ctx, A::Tag);
        app.tag_popup.toggle("B");
        app.tag_popup.input = "  C ".into();
        assert!(app.tag_popup.create(&[]));
        let at = Pos2::new(1250.0, 860.0);
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        frame(&mut app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        assert!(app.dialog.is_none() && app.library.selection.is_empty());
        let names = |id: &str| app.entries.iter().find(|e| e.id == id).unwrap().tags.iter().map(|t| t.0.clone()).collect::<Vec<_>>();
        assert_eq!(names(&docs[0]), ["A", "B", "C"]);
        assert_eq!(names(&docs[1]), ["B", "C"]);

        // New folder's default name is unique library-wide.
        app.library.navigate_to("");
        app.run(&ctx, A::CreateCollection);
        assert_eq!((app.dialog, app.naming_text.as_str()), (Some(Dialog::Naming("New folder")), "Folder"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The dialogs and the rename field, driven through real frames: New folder with Return,
    /// rename by typing over the selected name, Escape on the delete confirmation, and the
    /// read-only gate.
    #[test]
    fn password_dialog_through_frames() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-pwframes-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let id = "55555555-5555-4555-8555-555555555555";
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"Locked PDF","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"pdf","formatVersion":1,"lockedByPassword":true,"originalPageCount":1,"pageCount":1,"pages":["l1"],"redirectionPageMap":[0]}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf"), dir.join(format!("{id}.pdf"))).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let key = |k: egui::Key| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        app.open_document(&ctx, id, None);
        assert!(app.password.is_some() && app.document.is_none(), "a locked document asks first");
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("nope".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        let d = app.password.as_ref().expect("a wrong password keeps the dialog");
        assert!(d.invalid, "and shows Incorrect password");
        assert!(app.document.is_none());
        // Typing clears the error; the right password opens the document with it.
        frame(&mut app, vec![]);
        let backspaces = (0..4).map(|_| key(egui::Key::Backspace)).collect();
        frame(&mut app, backspaces);
        assert!(!app.password.as_ref().unwrap().invalid);
        frame(&mut app, vec![egui::Event::Text("secret".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        assert!(app.password.is_none(), "closed");
        let doc = app.document.as_ref().expect("opened");
        assert_eq!(doc.doc.password.as_deref(), Some("secret"));
        // Every open asks again (the flag is never cleared).
        app.document = None;
        app.open_document(&ctx, id, None);
        assert!(app.password.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn page_selection_strings() {
        assert_eq!(page_selection_string(&[0]), "Page 1");
        assert_eq!(page_selection_string(&[0, 1, 2, 4, 6, 7]), "Page 1-3, 5, 7-8");
        assert_eq!(page_selection_string(&[3, 2]), "Page 4, 3");
    }

    #[test]
    fn export_password_through_frames() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-exportpw-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let id = "55555555-5555-4555-8555-555555555555";
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"Locked PDF","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"pdf","formatVersion":1,"lockedByPassword":true,"originalPageCount":1,"pageCount":1,"pages":["l1"],"redirectionPageMap":[0]}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf"), dir.join(format!("{id}.pdf"))).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let key = |k: egui::Key| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        app.library.selection = vec![id.into()];
        app.run(&ctx, A::Export);
        assert_eq!(app.export_pw.len(), 1, "a locked document asks for its password first");
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("nope".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        assert!(app.export_pw[0].invalid && app.export_password.is_empty());
        frame(&mut app, vec![]);
        frame(&mut app, (0..4).map(|_| key(egui::Key::Backspace)).collect());
        frame(&mut app, vec![egui::Event::Text("secret".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        assert!(app.export_pw.is_empty() && app.export_password == "secret", "Next with the right one");
        assert_eq!(app.dialog, Some(Dialog::Export), "the export dialog stays");
        // The export opens the PDF with it; Keep password protection keeps the file locked.
        let e = app.entries.iter().find(|e| e.id == id).unwrap().clone();
        let lib = app.library_dir.clone().unwrap();
        let locked_out = |keep: bool| {
            let mut a = App::new(tokio::sync::mpsc::unbounded_channel().0, std::sync::mpsc::channel().1, SharedFb::default(), true);
            a.export_password = "secret".into();
            a.export_dialog.1 = keep;
            let f = dir.join(format!("out-{keep}.pdf"));
            let req = ExportReq { dir: lib.clone(), id: e.id.clone(), name: e.name.clone(), format: crate::export::Format::Pdf, target: f.clone(), password: Some(a.export_password.clone()), keep: a.export_dialog.1, pages: Vec::new(), held: Default::default() };
            req.prepare().unwrap().run(&mut |_| true).unwrap();
            crate::pdf::import_info(&std::fs::read(&f).unwrap(), None).is_err()
        };
        assert!(locked_out(true), "kept");
        assert!(!locked_out(false), "removed");
        // Escape on a fresh dialog closes the export dialog and forgets the password.
        app.dialog = None;
        app.export_close();
        app.run(&ctx, A::Export);
        frame(&mut app, vec![key(egui::Key::Escape)]);
        assert!(app.dialog.is_none() && app.export_pw.is_empty() && app.export_ids.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn edit_dialogs_through_frames() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-frames-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let a = edit::create_collection(&dir, "", "Folder").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let key = |k: egui::Key| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };

        app.run(&ctx, A::CreateCollection);
        assert_eq!(app.naming_text, "Folder 2", "the name is taken library-wide");
        for _ in 0..2 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, vec![key(egui::Key::Enter)]);
        assert!(app.dialog.is_none(), "Return creates");
        let made = app.entries.iter().find(|e| e.name == "Folder 2").expect("created").id.clone();
        assert_eq!(app.library.dir, made, "and opens the new folder");

        // Inline rename: the field opens with the name selected; typing replaces it.
        app.library.navigate_to("");
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Rename);
        for _ in 0..2 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, vec![egui::Event::Text("Projects".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        frame(&mut app, vec![]);
        assert_eq!(app.entries.iter().find(|e| e.id == a).unwrap().name, "Projects");
        assert!(app.library.rename_id.is_none());

        // The confirmation in the trash: Escape rejects and clears the selection.
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Delete);
        app.library.navigate_to("trash");
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Delete);
        assert!(matches!(app.dialog, Some(Dialog::ConfirmDelete(_))));
        frame(&mut app, vec![key(egui::Key::Escape)]);
        assert!(app.dialog.is_none() && app.library.selection.is_empty());
        assert!(dir.join(format!("{a}.metadata")).exists(), "nothing deleted");

        // Read-only: edits are refused before touching a file.
        app.writable = false;
        app.library.selection = vec![a.clone()];
        app.run(&ctx, A::Restore);
        assert_eq!(app.entries.iter().find(|e| e.id == a).unwrap().parent, "trash");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The uploads an added page causes (document-open.md 4): one from the add's own store,
    /// none from the line store while the document is open, one at the lock manager's
    /// timeout, and one from the store at close or at shutdown.
    /// A document opens on its cPages `lastOpened` page (Document::lastOpenedPage, not the
    /// `.metadata` key), and a sync that updates its pages while it is open reloads them in the
    /// view: a held page has the downloaded file read into it and stays held (requestUpdatePages,
    /// clearDirtyAndUpdateIfNeeded), so its store writes both.
    #[test]
    fn a_sync_reloads_the_open_documents_updated_pages() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d2";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-syncview-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 2, "cPages": {
            "lastOpened": {"timestamp": "1:1", "value": "B"},
            "pages": [{"id": "A", "idx": {"timestamp": "1:1", "value": "ba"}}, {"id": "B", "idx": {"timestamp": "1:2", "value": "bb"}}]}});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        assert_eq!(app.document.as_ref().unwrap().current, 1, "the register's page, not lastOpenedPage 0");
        app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
        app.page_add(&ctx);
        let p = app.document.as_ref().unwrap().doc.pages.last().unwrap().0.clone();
        assert!(app.document.as_ref().unwrap().doc.pending.contains_key(&p), "held until stored");
        // The tablet's copy of the page arrives.
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Color_and_tool_v3.14.4.rm"), dir.join(D).join(format!("{p}.rm"))).unwrap();
        app.event(&ctx, Event::LibraryChanged { updated: vec![("other".into(), vec![p.clone()])] });
        assert!(app.document.as_ref().unwrap().doc.pending.contains_key(&p), "another entry's update leaves it");
        app.event(&ctx, Event::LibraryChanged { updated: vec![(D.into(), vec![p.clone()])] });
        let d = app.document.as_ref().unwrap();
        let held = crate::lines::File::read(&d.doc.pending[&p]).unwrap();
        let tablet = crate::lines::File::read(&std::fs::read(dir.join(D).join(format!("{p}.rm"))).unwrap()).unwrap();
        assert_eq!(held.items().count(), tablet.items().count(), "the held page took the file's items");
        assert!(held.authors().any(|a| a.uuid == app.author), "and kept its own author");
        let i = d.doc.pages.iter().position(|(q, _)| *q == p).unwrap();
        assert!(d.doc.page(i).0.scene.is_some_and(|s| crate::export::content_bounds(&s).is_some()), "drawn with the download");
        // The store writes the held page with both.
        app.document_timers(&ctx, 10.0);
        let stored = crate::lines::File::read(&std::fs::read(dir.join(D).join(format!("{p}.rm"))).unwrap()).unwrap();
        assert!(stored.authors().any(|a| a.uuid == app.author) && stored.items().count() == tablet.items().count());
        assert!(!app.document.as_ref().unwrap().doc.pending.contains_key(&p));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// DocumentViewport.qml 330-339: after a sync changes the page list the view stays on the
    /// current page's ID, else goes to lastOpenedPage.
    #[test]
    fn a_synced_page_list_keeps_the_view_on_its_page() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d7";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-syncfollow-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let content = |last: &str, pages: serde_json::Value| {
            let c = serde_json::json!({"fileType": "notebook", "formatVersion": 2, "cPages": {
                "lastOpened": {"timestamp": "1:1", "value": last}, "pages": pages}});
            std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        };
        let page = |id: &str, idx: &str| serde_json::json!({"id": id, "idx": {"timestamp": "1:1", "value": idx}});
        content("B", serde_json::json!([page("A", "ba"), page("B", "bb"), page("C", "bc")]));
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        assert_eq!(app.document.as_ref().unwrap().current, 1);
        // Another device put a page in front: the view stays on B.
        content("B", serde_json::json!([page("Z", "aa"), page("A", "ba"), page("B", "bb"), page("C", "bc")]));
        app.event(&ctx, Event::LibraryChanged { updated: vec![(D.into(), vec![])] });
        assert_eq!(app.document.as_ref().unwrap().current, 2);
        // B deleted elsewhere: Document::lastOpenedPage, the register's page A (index 1), not
        // `.metadata`'s 0 or the index B had.
        let mut b = page("B", "bb");
        b["deleted"] = serde_json::json!({"timestamp": "1:2", "value": 1});
        content("A", serde_json::json!([page("Z", "aa"), page("A", "ba"), b, page("C", "bc")]));
        app.event(&ctx, Event::LibraryChanged { updated: vec![(D.into(), vec![])] });
        assert_eq!(app.document.as_ref().unwrap().current, 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The store timer fires after a sync placed a held page's file and before the library
    /// heard of it: storeLinesForPageUnprotected reads the file into the held scene first, so
    /// the tablet's page is not overwritten by the held one.
    #[test]
    fn a_store_reads_a_synced_file_into_the_held_page_first() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d3";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-syncstore-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
        app.page_add(&ctx);
        let p = app.document.as_ref().unwrap().doc.pages.last().unwrap().0.clone();
        let file = dir.join(D).join(format!("{p}.rm"));
        assert!(!file.exists());
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Color_and_tool_v3.14.4.rm"), &file).unwrap();
        let tablet = crate::lines::File::read(&std::fs::read(&file).unwrap()).unwrap();
        app.document_timers(&ctx, 10.0);
        let stored = crate::lines::File::read(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(stored.items().count(), tablet.items().count(), "the tablet's strokes survive the store");
        assert!(stored.authors().any(|a| a.uuid == app.author));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The selection tool through the shell: a rubber band over the page, Delete selection,
    /// the store, then Undo and Redo (Edit menu actions), each stored like any held page.
    #[test]
    fn a_selection_delete_and_its_undo_are_stored() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-selection-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let file = dir.join(D).join("A.rm");
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Color_and_tool_v3.14.4.rm"), &file).unwrap();
        let lines = |f: &std::path::Path| {
            crate::lines::File::read(&std::fs::read(f).unwrap()).unwrap().items().filter(|(_, i)| matches!(i.value.as_ref().map(|v| &v.v), Some(crate::lines::ItemValue::Line(_)))).count()
        };
        let before = lines(&file);
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        assert!(!actions::props(A::Undo, &app.ctx()).enabled);
        let d = app.document.as_mut().unwrap();
        d.selection_mode = true;
        d.add_selection_rect((-100_000, -100_000, 200_000, 200_000), false);
        assert!(d.selection_visible());
        assert!(actions::props(A::DeleteSelection, &app.ctx()).enabled);
        app.run(&ctx, A::DeleteSelection);
        let d = app.document.as_ref().unwrap();
        assert!(!d.selection_visible());
        assert_eq!(d.stores, ["A".to_string()], "the edited page joined the store set");
        assert!(actions::props(A::Undo, &app.ctx()).enabled);
        app.document_timers(&ctx, 1e9);
        let deleted = lines(&file);
        assert!(deleted < before, "{deleted} of {before}");
        let stored = crate::lines::File::read(&std::fs::read(&file).unwrap()).unwrap();
        assert!(stored.authors().any(|a| a.uuid == app.author));
        // A deleted line keeps its block type with no value (selection.md 3).
        assert!(stored.items().any(|(b, i)| b.tag == crate::lines::tag::LINE_ITEM && i.deleted_length.unwrap_or(0) > 0 && i.value.is_none()));
        app.run(&ctx, A::Undo);
        assert!(actions::props(A::Redo, &app.ctx()).enabled);
        app.document_timers(&ctx, 2e9);
        assert_eq!(lines(&file), before);
        app.run(&ctx, A::Redo);
        app.document_timers(&ctx, 3e9);
        assert_eq!(lines(&file), deleted);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A notebook with one page, the rmscene fixture with strokes, for the selection tests.
    fn stroke_notebook(tag: &str, d: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rmclient-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(d)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{d}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{d}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Color_and_tool_v3.14.4.rm"), dir.join(d).join("A.rm")).unwrap();
        dir
    }

    /// The selection tool's mouse path through frames: a rubber band selects, a drag on the box
    /// moves it as a pending edit, a click outside commits it and the page is stored with the
    /// strokes moved (new IDs, move IDs pointing at the originals).
    #[test]
    fn selection_mouse_through_frames() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e2";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = stroke_notebook("selframes", D);
        let file = dir.join(D).join("A.rm");
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let t = std::cell::Cell::new(0.0);
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            t.set(t.get() + 0.05);
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), time: Some(t.get()), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let press = |p: Pos2, down: bool| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
        let drag = |app: &mut App, a: Pos2, b: Pos2| {
            frame(app, vec![egui::Event::PointerMoved(a)]);
            frame(app, vec![press(a, true)]);
            for k in 1..=5 {
                frame(app, vec![egui::Event::PointerMoved(a + (b - a) * (k as f32 / 5.0))]);
            }
            frame(app, vec![press(b, false)]);
            frame(app, vec![]);
        };
        frame(&mut app, vec![]);
        app.document.as_mut().unwrap().selection_mode = true;
        frame(&mut app, vec![]);
        let v = app.document.as_ref().unwrap().view().expect("a frame ran");
        // A rubber band over the whole viewport selects the page's strokes.
        drag(&mut app, v.rect.min + Vec2::new(5.0, 5.0), v.rect.max - Vec2::new(5.0, 5.0));
        let h = app.document.as_ref().unwrap().tool.handler.clone().expect("selected");
        assert!(!h.sel.is_empty());
        assert_eq!(h.pending, selection::IDENTITY);
        // A drag on the box moves it 40 px right (in scene units at this zoom).
        let centre = v.to_view((h.rect.0 + h.rect.2 / 2.0, h.rect.1 + h.rect.3 / 2.0));
        drag(&mut app, centre, centre + Vec2::new(40.0, 0.0));
        let h2 = app.document.as_ref().unwrap().tool.handler.clone().expect("still selected");
        assert!((h2.pending[4] - 40.0 / v.scale).abs() < 1e-6 && h2.pending[5].abs() < 1e-6, "{:?}", h2.pending);
        assert!(app.document.as_ref().unwrap().stores.is_empty(), "nothing written before the commit");
        // A click outside the box ends the selection and commits the move.
        let outside = v.rect.min + Vec2::new(3.0, 3.0);
        assert!(!h2.rect.0.is_nan());
        frame(&mut app, vec![egui::Event::PointerMoved(outside)]);
        frame(&mut app, vec![press(outside, true)]);
        frame(&mut app, vec![press(outside, false)]);
        frame(&mut app, vec![]);
        let d = app.document.as_ref().unwrap();
        assert!(d.tool.handler.is_none());
        assert_eq!(d.stores, ["A".to_string()]);
        app.document_timers(&ctx, 1e9);
        let f = crate::lines::File::read(&std::fs::read(&file).unwrap()).unwrap();
        let moved: Vec<_> = f
            .items()
            .filter_map(|(_, i)| match i.value.as_ref().map(|v| &v.v) {
                Some(crate::lines::ItemValue::Line(l)) if i.id.is_some_and(|id| id.author != 0 && f.authors().any(|a| a.uuid == app.author && a.index == id.author)) => Some(l.move_id),
                _ => None,
            })
            .collect();
        assert!(!moved.is_empty() && moved.iter().all(|m| m.is_some()), "the moved copies are ours, each with a move ID");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The selection's Convert to text (DocumentView.qml 917-970): the strokes go when the job
    /// starts; at the finish the clipboard gets the HTML form, and the text is pasted into the
    /// page's root text in text mode, one undo step with the strokes' delete, so one Undo
    /// brings the strokes back and takes the text out.
    #[test]
    fn a_converted_selection_is_pasted_into_the_page_text() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e9";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = stroke_notebook("selpaste", D);
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let frame = |app: &mut App| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        frame(&mut app);
        let d = app.document.as_mut().unwrap();
        d.selection_mode = true;
        d.add_selection_rect((-100_000, -100_000, 200_000, 200_000), false);
        let strokes = d.selection_strokes().len();
        assert!(strokes > 0);
        app.run(&ctx, A::ConvertSelectionToText);
        assert!(app.document.as_mut().unwrap().selection_strokes().is_empty(), "the strokes went at the start");
        let word = |t: &str, brk: bool| crate::hwc::Word { rect: crate::hwc::Rect { x: 100.0, y: 100.0, w: 50.0, h: 40.0 }, text: t.into(), brk };
        let mut pages = std::collections::BTreeMap::new();
        pages.insert(0, vec![vec![word("Buy", false), word(" milk", true)]]);
        let out = crate::hwc::job::Outcome { status: crate::hwc::job::Status::Done, error: crate::hwc::job::ConvertError::NoError, pages };
        app.converted(&ctx, out);
        assert_eq!(app.clipboard_html.as_deref(), Some("<html><meta charset=\"utf-8\" /><p>Buy milk</p></html>"));
        let d = app.document.as_ref().unwrap();
        assert!(d.text.active, "selectionConversionFinished sets cursorActive");
        let held = d.doc.pending.get(&d.doc.pages[0].0).cloned().unwrap();
        let ed = crate::textedit::Editor::open_page(Some(&held), true, &app.author).unwrap();
        assert_eq!(String::from_utf16_lossy(&ed.units()), "Buy milk");
        // KeepStyle: the Title paragraph takes the block's Paragraph style.
        assert_eq!(ed.paragraph_style_at(0), crate::textedit::ParagraphStyle::PARAGRAPH);
        app.run(&ctx, A::Undo);
        let d = app.document.as_mut().unwrap();
        let held = d.doc.pending.get(&d.doc.pages[0].0).cloned().unwrap();
        let ed = crate::textedit::Editor::open_page(Some(&held), true, &app.author).unwrap();
        assert_eq!(String::from_utf16_lossy(&ed.units()), "", "the paste is undone");
        d.selection_mode = true;
        d.add_selection_rect((-100_000, -100_000, 200_000, 200_000), false);
        assert_eq!(d.selection_strokes().len(), strokes, "with the strokes' delete");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The conversion paste with ink below the selection: the cursor overscrolls past the end
    /// of the text (FUN_14093a750 mode 1), the pending lines are written out before the text
    /// (FUN_14094d710 -> FUN_14094be00, and on the empty text the initial anchors), and all of
    /// it with the paste and the strokes' delete is one undo step (the app's takes six; the
    /// UX-FIX in paste_conversion). Needs the app's fonts.
    #[test]
    fn a_conversion_paste_above_ink_overscrolls_and_writes_the_lines_out_first() {
        if crate::text::paragraph_pitch().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000eb";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = stroke_notebook("selpaste-below", D);
        let rm = dir.join(D).join("A.rm");
        let mut s = crate::sceneedit::PageScene::load(&std::fs::read(&rm).unwrap(), &[5; 16]).unwrap();
        let strokes_bottom = s.items_rect().map(|r| r.1 + r.3).unwrap();
        let layer = s.current_layer().unwrap();
        let pic = crate::images::place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
        let p = crate::images::place::Persisted { key: [5; 16], name: "x.png".into(), size: (100, 50), pic };
        s.place_image(layer, &p, (0.0, strokes_bottom + 1500.0)).unwrap();
        std::fs::write(&rm, s.write()).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let frame = |app: &mut App| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        frame(&mut app);
        let d = app.document.as_mut().unwrap();
        d.selection_mode = true;
        d.add_selection_rect((-100_000, -100_000, 200_000, 100_000 + strokes_bottom.ceil() as i64 + 10), false);
        let strokes = d.selection_strokes().len();
        assert!(strokes > 0);
        // The live lines of the page as held (the page file before the first edit).
        let lines = |app: &App| {
            let d = app.document.as_ref().unwrap();
            let b = d.doc.pending.get(&d.doc.pages[0].0).cloned().unwrap_or_else(|| std::fs::read(&rm).unwrap());
            crate::lines::File::read(&b).unwrap().items().filter(|(_, i)| matches!(i.value.as_ref().map(|v| &v.v), Some(crate::lines::ItemValue::Line(_)))).count()
        };
        let before = lines(&app);
        app.run(&ctx, A::ConvertSelectionToText);
        let word = |t: &str, brk: bool| crate::hwc::Word { rect: crate::hwc::Rect { x: 100.0, y: 100.0, w: 50.0, h: 40.0 }, text: t.into(), brk };
        let mut pages = std::collections::BTreeMap::new();
        pages.insert(0, vec![vec![word("Buy", false), word(" milk", true)]]);
        app.converted(&ctx, crate::hwc::job::Outcome { status: crate::hwc::job::Status::Done, error: crate::hwc::job::ConvertError::NoError, pages });
        let pasted = lines(&app);
        assert!(pasted + strokes <= before, "the selection's lines deleted: {pasted} of {before}");
        let text = |app: &mut App| {
            let d = app.document.as_mut().unwrap();
            let held = d.doc.pending.get(&d.doc.pages[0].0).cloned().unwrap();
            String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&held), true, &app.author).unwrap().units())
        };
        let t = text(&mut app);
        let n = t.len() - "Buy milk".len();
        assert!(n >= 1 && t == format!("{}Buy milk", "\n".repeat(n)), "{t:?}");
        assert_eq!(app.document.as_ref().unwrap().text.lines(), 0);
        // paste_conversion's divergence: one Undo takes the paste, the newlines, the ink's anchoring
        // and the strokes' delete together; one Redo puts all of it back.
        let d = app.document.as_ref().unwrap();
        assert_eq!((d.undo_available(), d.redo_available()), (true, false));
        app.run(&ctx, A::Undo);
        assert_eq!(text(&mut app), "", "one Undo takes the paste and the newlines");
        assert_eq!(lines(&app), before, "and brings the strokes back");
        let d = app.document.as_ref().unwrap();
        assert!(!d.undo_available(), "nothing else is left to undo");
        app.run(&ctx, A::Redo);
        assert_eq!(text(&mut app), t, "one Redo puts them back");
        assert_eq!(lines(&app), pasted, "and deletes the strokes again");
        let d = app.document.as_ref().unwrap();
        assert!(d.undo_available() && !d.redo_available());
        app.run(&ctx, A::Undo);
        let d = app.document.as_mut().unwrap();
        d.selection_mode = true;
        d.add_selection_rect((-100_000, -100_000, 200_000, 100_000 + strokes_bottom.ceil() as i64 + 10), false);
        assert_eq!(d.selection_strokes().len(), strokes, "with the strokes' delete");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Images through the shell: a dropped PNG is placed and selected, the page stored with its
    /// resource and the stale marker cleared; a click selects it in selection mode (not on its
    /// clear part) and, outside selection mode, turns selection mode on; Copy and Paste store the
    /// picture again under a new key; a clipboard picture is placed at the view's centre.
    #[test]
    fn images_are_dropped_selected_and_pasted() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e4";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = stroke_notebook("selimages", D);
        let res = dir.join(D).join("A");
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let t = std::cell::Cell::new(0.0);
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            t.set(t.get() + 0.05);
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), time: Some(t.get()), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let press = |p: Pos2, down: bool| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
        let click = |app: &mut App, p: Pos2| {
            frame(app, vec![egui::Event::PointerMoved(p)]);
            frame(app, vec![press(p, true)]);
            frame(app, vec![press(p, false)]);
            frame(app, vec![]);
        };
        frame(&mut app, vec![]);
        let v = app.document.as_ref().unwrap().view().expect("a frame ran");
        // 200 x 100, the right half clear: stored as PNG.
        let png = dir.join("drop.PNG");
        let rgba: Vec<u8> = (0..200 * 100).flat_map(|i| [200, 40, 40, if i % 200 < 100 { 255 } else { 0 }]).collect();
        image::save_buffer(&png, &rgba, 200, 100, image::ExtendedColorType::Rgba8).unwrap();
        let at = v.rect.center();
        let d = app.document.as_mut().unwrap();
        assert!(!d.accepts_drop(&[dir.join("a.pdf")], true) && !d.accepts_drop(std::slice::from_ref(&png), false));
        assert_eq!(d.drop_files(std::slice::from_ref(&png), at, true), 1);
        assert!(d.selection_mode && d.selection_visible());
        let h = d.tool.handler.clone().unwrap();
        assert!(!h.contains_stroke, "Convert to text is hidden for images only");
        assert!(!d.accepts_drop(std::slice::from_ref(&png), true), "no drop over an item selection");
        frame(&mut app, vec![]);
        assert!(!app.document.as_ref().unwrap().tool.boxes.is_empty(), "the item's box shows");
        app.document.as_mut().unwrap().end_item_selection();
        app.document_timers(&ctx, 1e9);
        let table = |app: &App| {
            let f = crate::lines::File::read(&std::fs::read(dir.join(D).join("A.rm")).unwrap()).unwrap();
            let _ = app;
            f.blocks.iter().find_map(|b| match &b.body {
                crate::lines::BlockBody::Raw(t) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => crate::lines::images_table(t).ok(),
                _ => None,
            })
        };
        let t1 = table(&app).expect("the page has a table");
        assert_eq!(t1.len(), 1);
        assert!(t1[0].1.ends_with(".png") && res.join(&t1[0].1).is_file());
        assert!(!dir.join(D).join("A.staleresources").exists(), "the store cleared the marker");
        // Selection mode: a click on the opaque half selects it, on the clear half nothing.
        let scale = v.scale as f32;
        click(&mut app, at + Vec2::new(40.0 * scale, 0.0));
        assert!(app.document.as_ref().unwrap().tool.handler.is_none(), "clear pixels are not hit");
        click(&mut app, at - Vec2::new(40.0 * scale, 0.0));
        assert!(app.document.as_ref().unwrap().selection_visible(), "the opaque half selects");
        // Outside selection mode a single click on it turns selection mode on.
        app.document.as_mut().unwrap().set_selection_mode(false);
        click(&mut app, at - Vec2::new(40.0 * scale, 0.0));
        let d = app.document.as_ref().unwrap();
        assert!(d.selection_mode && d.selection_visible());
        // Copy, Paste: a second item under a new key and file.
        app.run(&ctx, A::Copy);
        frame(&mut app, vec![egui::Event::PointerMoved(at + Vec2::new(0.0, 150.0))]);
        app.run(&ctx, A::Paste);
        app.document.as_mut().unwrap().end_item_selection();
        app.document_timers(&ctx, 2e9);
        let t2 = table(&app).unwrap();
        assert_eq!(t2.len(), 2);
        assert_ne!(t2[0].0, t2[1].0);
        assert!(res.join(&t2[1].1).is_file());
        // A clipboard picture goes in at the view's centre when the pointer is off the page.
        let pic = crate::images::place::Picture { w: 10, h: 10, rgba: vec![0; 400], alpha: false };
        let d = app.document.as_mut().unwrap();
        assert!(d.paste_picture(&pic, None));
        let h = d.tool.handler.clone().unwrap();
        let c = v.to_scene(v.rect.center());
        assert!(((h.rect.0 + h.rect.2 / 2.0) - c.0).abs() < 1e-6 && ((h.rect.1 + h.rect.3 / 2.0) - c.1).abs() < 1e-6, "{:?}", h.rect);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// onUndoAvailableChanged: after a page conversion opens the new page, its first undoable
    /// edit hides the finished hwcFullPage.
    #[test]
    fn an_edit_on_the_converted_page_hides_the_finished_bar() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e3";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = stroke_notebook("selhwc", D);
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let frame = |app: &mut App| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))), ..Default::default() };
            ctx.run_ui(input, |ui| app.main_window(ui)).textures_delta.clear();
        };
        frame(&mut app);
        // Copy the page's strokes for a paste later.
        let d = app.document.as_mut().unwrap();
        d.selection_mode = true;
        d.add_selection_rect((-100_000, -100_000, 200_000, 200_000), false);
        app.run(&ctx, A::Copy);
        assert!(!app.scene_clip.is_empty());
        app.document.as_mut().unwrap().end_item_selection();
        app.start_convert(0.0, vec![0]);
        let out = crate::hwc::job::Outcome { status: crate::hwc::job::Status::Done, error: crate::hwc::job::ConvertError::NoError, pages: Default::default() };
        app.converted(&ctx, out);
        assert_eq!(app.document.as_ref().unwrap().current, 1, "the converted page opened");
        assert!(app.hwc_bar.as_ref().is_some_and(|b| b.undo_cleared));
        frame(&mut app);
        assert!(app.hwc_bar.is_some(), "viewing the page keeps the bar");
        app.run(&ctx, A::Paste);
        assert!(app.document.as_ref().unwrap().undo_available());
        assert!(app.hwc_bar.is_none(), "the edit hid it");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn deferred_stores_upload_like_the_app() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-stores-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx))));
        let uploads = |krx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::sync::Request>| {
            let mut n = 0;
            while let Ok(r) = krx.try_recv() {
                assert_eq!(r.entries, [D]);
                n += 1;
            }
            n
        };
        app.open_document(&ctx, D, None);
        uploads(&mut krx);
        let add = |app: &mut App| {
            app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
            app.page_add(&ctx);
            let d = app.document.as_ref().unwrap();
            d.doc.pages.last().unwrap().0.clone()
        };
        let rm = |p: &str| dir.join(D).join(format!("{p}.rm"));
        let p1 = add(&mut app);
        assert_eq!(uploads(&mut krx), 1, "the add's store uploads at once, without the page file");
        assert!(!rm(&p1).exists());
        app.document_timers(&ctx, 10.0);
        assert!(rm(&p1).exists());
        assert_eq!(uploads(&mut krx), 0, "a store while open waits for the lock manager");
        app.document_timers(&ctx, 189.0);
        assert_eq!(uploads(&mut krx), 0);
        app.document_timers(&ctx, 190.0);
        assert_eq!(uploads(&mut krx), 1, "the lock manager's timeout");
        // Close (Escape): the held page is stored and the store requests the upload.
        let p2 = add(&mut app);
        uploads(&mut krx);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        // The add left the view in text mode: the first Escape is exitEditMode, the second closes.
        for events in [vec![], vec![esc.clone()], vec![esc]] {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        }
        assert!(app.document.is_none(), "closed");
        assert!(rm(&p2).exists());
        // close's setLastOpenedPage and its line store request nothing; the one request is
        // the lock manager task's.
        assert_eq!(uploads(&mut krx), 1);
        // Quitting with a page held stores it too.
        app.open_document(&ctx, D, None);
        let p3 = add(&mut app);
        uploads(&mut krx);
        eframe::App::on_exit(&mut app);
        assert!(app.document.is_none() && rm(&p3).exists());
        assert_eq!(uploads(&mut krx), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Text mode on a note page (docs/traces/text-mode.md): entering it puts the Title root in
    /// the held scene without deferring a store (createRootDocument is not pushed); typed text
    /// is a pushed edit, so the store set writes the page with its root text.
    #[test]
    fn text_typed_in_text_mode_is_stored_with_the_page() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e7";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-textmode-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let rm = dir.join(D).join("A.rm");
        app.enter_text_mode(0.0);
        let d = app.document.as_ref().unwrap();
        assert!(d.text.active && d.doc.pending.contains_key("A"));
        assert!(d.stores.is_empty() && !rm.exists(), "the Title root alone defers nothing");
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        for events in [vec![], vec![egui::Event::Text("Hi".into())]] {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        }
        let d = app.document.as_ref().unwrap();
        assert_eq!(d.stores, ["A".to_string()], "the insert defers the store");
        app.document_timers(&ctx, 1000.0);
        let f = crate::lines::File::read(&std::fs::read(&rm).unwrap()).unwrap();
        let ed = crate::textedit::Editor::open_page(Some(&std::fs::read(&rm).unwrap()), false, &app.author).unwrap();
        assert_eq!(String::from_utf16_lossy(&ed.units()), "Hi");
        assert_eq!(ed.paragraph_style_at(0), crate::textedit::ParagraphStyle::TITLE);
        assert!(f.blocks.iter().any(|b| matches!(b.body, crate::lines::BlockBody::RootText(_))));
        // Escape leaves text mode; the view stays open.
        ctx.run_ui(egui::RawInput { screen_rect: screen, events: vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }], ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        let d = app.document.as_ref().unwrap();
        assert!(!d.text.active, "exitEditMode");
        // A left press inside the page turns text mode on (mainMouse onPressed).
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let click = |at: Pos2| {
            [
                vec![egui::Event::PointerMoved(at)],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            ]
        };
        for events in click(Pos2::new(635.0, 400.0)) {
            frame(&mut app, events);
        }
        assert!(app.document.as_ref().unwrap().text.active, "a press on the page");
        // The header's Text button (seventh from the right: Search, Add page, Page overview,
        // Layers, Convert, Selection, Text; 72 wide after 8 px of padding) toggles it off.
        // Walk down its column as the Add page test does.
        for y in (2..120).step_by(4) {
            for events in click(Pos2::new(1270.0 - 8.0 - 6.0 * 72.0 - 36.0, y as f32)) {
                frame(&mut app, events);
            }
            if !app.document.as_ref().unwrap().text.active {
                break;
            }
        }
        assert!(!app.document.as_ref().unwrap().text.active, "textEditButton toggles textMode");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Text mode on a legacy version 5 page: the editor opens the migrated scene (its clock at
    /// the migration's tick M, 0:15 here), so the root text's IDs start above it, and the store
    /// writes the page as version 6 with the migrated line kept.
    #[test]
    fn text_on_a_legacy_page_is_stored_as_version_6() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e8";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-textmode-legacy-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let rm = dir.join(D).join("A.rm");
        std::fs::write(&rm, crate::lines_legacy::sample_v5(1)).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        assert!(app.document.as_ref().unwrap().text.active);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        for events in [vec![], vec![egui::Event::Text("Hi".into())]] {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        }
        app.document_timers(&ctx, 1000.0);
        let bytes = std::fs::read(&rm).unwrap();
        assert!(bytes.starts_with(b"reMarkable .lines file, version=6"));
        let ed = crate::textedit::Editor::open_page(Some(&bytes), false, &app.author).unwrap();
        assert_eq!(String::from_utf16_lossy(&ed.units()), "Hi");
        let f = crate::lines::File::read(&bytes).unwrap();
        let first = f.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::RootText(t) => t.text.as_ref()?.items.as_ref()?.items.iter().filter_map(|i| i.id).map(|i| (i.author, i.counter)).min_by_key(|i| i.1),
            _ => None,
        });
        assert_eq!(first.map(|f| f.0), Some(1));
        assert!(first.is_some_and(|f| f.1 > 15), "{first:?}");
        // The first typing on the empty text anchors the ink (FUN_14096e060): the line is now a
        // copy in an anchored group, its move ID the original's, its last change ID kept. Without
        // the app's fonts there is no layout to anchor on and the line stays as it was.
        let line = f.items().find_map(|(_, i)| match &i.value.as_ref()?.v {
            crate::lines::ItemValue::Line(l) => Some((i.id.unwrap().counter, l.move_id.map(|m| m.counter), l.last_change_id.unwrap().counter)),
            _ => None,
        });
        let line = line.unwrap();
        if crate::text::paragraph_pitch().is_some() {
            assert_eq!((line.1, line.2), (Some(14), 15));
            assert!(line.0 > 15, "{line:?}");
        } else {
            assert_eq!((line.0, line.2), (14, 15));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Ink below the text: text mode on puts the cursor at the end with placeholder lines
    /// (focusRootDocument, FUN_14093a750 mode 1), and the first typed key writes them out as
    /// newlines before the text (FUN_14094d710 -> FUN_14094be00), stored with the page. Needs
    /// the app's fonts.
    #[test]
    fn typing_below_the_text_writes_the_placeholder_lines_out_first() {
        if crate::text::paragraph_pitch().is_none() {
            return;
        }
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000ea";
        let mut ed = crate::textedit::Editor::open_page(None, false, &[5; 16]).unwrap();
        assert!(ed.ensure_root());
        ed.insert(0, "T", (false, false)).unwrap();
        let mut s = crate::sceneedit::PageScene::load(&ed.write_page().unwrap(), &[5; 16]).unwrap();
        let layer = s.current_layer().unwrap();
        let pic = crate::images::place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
        let p = crate::images::place::Persisted { key: [5; 16], name: "x.png".into(), size: (100, 50), pic };
        s.place_image(layer, &p, (0.0, 1200.0)).unwrap();
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-textmode-below-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 2, "pageCount": 1, "cPages": {"pages": [{"id": "A", "idx": {"timestamp": "1:1", "value": "ba"}}]}});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let rm = dir.join(D).join("A.rm");
        std::fs::write(&rm, s.write()).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        let d = app.document.as_ref().unwrap();
        assert!(d.text.active);
        let n = d.text.lines();
        assert!(n >= 1, "{n}");
        assert_eq!(d.text.cursor, 1);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        for events in [vec![], vec![egui::Event::Text("x".into())]] {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        }
        let d = app.document.as_ref().unwrap();
        assert_eq!((d.text.lines(), d.text.cursor), (0, n + 2));
        app.document_timers(&ctx, 1000.0);
        let bytes = std::fs::read(&rm).unwrap();
        let ed = crate::textedit::Editor::open_page(Some(&bytes), false, &app.author).unwrap();
        assert_eq!(String::from_utf16_lossy(&ed.units()), format!("T{}x", "\n".repeat(n)));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A click on a checkbox (DocumentViewport onPressed/onClicked, toggleCheckboxByIndex,
    /// docs/traces/text-mode.md B.4): read-only, nothing; with editing, the press turns text
    /// mode on and the click checks the parent and derives its child, one undo step on the
    /// scene's stack, stored with the page.
    #[test]
    fn a_checkbox_click_toggles_it_and_its_child() {
        use crate::textedit::{Editor, ParagraphStyle};
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e9";
        let cb = |indent: u32, st: u32| ParagraphStyle { kind: 3, props: indent | 1 << 4 | st << 8 };
        let mut ed = Editor::open_page(None, false, &[5; 16]).unwrap();
        assert!(ed.ensure_root());
        ed.insert(0, "Task\nsub", (false, false)).unwrap();
        ed.set_paragraph_style(0, 0, cb(0, 0)).unwrap();
        ed.set_paragraph_style(5, 5, cb(1, 0)).unwrap();
        let bytes = ed.write_page().unwrap();
        let doc = Editor::open_page(Some(&bytes), false, &[5; 16]).unwrap().doc();
        let Some(lay) = doc.layout() else { return };
        let link = crate::checkbox::links(&doc, &lay)[0].clone();
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-checkbox-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let rm = dir.join(D).join("A.rm");
        std::fs::write(&rm, &bytes).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let click = |app: &mut App| {
            frame(app, vec![]);
            let v = app.document.as_ref().unwrap().view().unwrap();
            let (x, y, w, h) = link.rect;
            let c = v.rect.center();
            let at = Pos2::new(c.x + ((x + w / 2.0 - v.center.0) * v.scale) as f32, c.y + ((y + h / 2.0 - v.center.1) * v.scale) as f32);
            frame(app, vec![egui::Event::PointerMoved(at)]);
            frame(app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
            frame(app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        };
        let styles = |app: &App| {
            let d = app.document.as_ref().unwrap();
            let b = d.doc.pending.get("A").cloned().unwrap_or_else(|| std::fs::read(&rm).unwrap());
            Editor::open_page(Some(&b), true, &app.author).unwrap().paragraphs()
        };
        // canEditDocuments off: the link is there, the toggle is not.
        click(&mut app);
        assert!(!app.document.as_ref().unwrap().text.active);
        assert_eq!(styles(&app), [(0, cb(0, 0)), (5, cb(1, 0))]);
        app.client_edit = true;
        click(&mut app);
        assert!(app.document.as_ref().unwrap().text.active, "the press turns text mode on");
        assert_eq!(styles(&app), [(0, cb(0, 1)), (5, cb(1, 3))]);
        assert_eq!(app.document.as_ref().unwrap().stores, ["A".to_string()], "the push defers the store");
        // One undo step takes both back.
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        frame(&mut app, vec![egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: ctrl }]);
        assert_eq!(styles(&app), [(0, cb(0, 0)), (5, cb(1, 0))]);
        frame(&mut app, vec![egui::Event::Key { key: egui::Key::Y, physical_key: None, pressed: true, repeat: false, modifiers: ctrl }]);
        assert_eq!(styles(&app), [(0, cb(0, 1)), (5, cb(1, 3))]);
        // A second click (after the double-click timer) unchecks both; the stored page holds it.
        click(&mut app);
        assert_eq!(styles(&app), [(0, cb(0, 0)), (5, cb(1, 0))]);
        app.document_timers(&ctx, 1000.0);
        let back = Editor::open_page(Some(&std::fs::read(&rm).unwrap()), false, &app.author).unwrap();
        assert_eq!(back.paragraphs(), [(0, cb(0, 0)), (5, cb(1, 0))]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A store the writer refuses (here an item of unknown type, "Attempt to write an item of
    /// unknown type") leaves the page file as it was and the page held with StorageError
    /// (storeLinesForPageUnprotected FUN_140570230); later flushes pass the page by until it is
    /// loaded again (a page change), when the store is tried once more.
    #[test]
    fn a_refused_store_keeps_the_page_held_with_its_status() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e9";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-refused-store-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 2, "pages": ["A", "B"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut f = crate::lines::File::read(&crate::pageedit::blank_scene_layout(&[1; 16], "Layer 1", (1404.0, 1872.0), 1)).unwrap();
        let item = crate::lines::Item {
            parent: Some(crate::lines::Id { author: 0, counter: 11 }),
            id: Some(crate::lines::Id { author: 1, counter: 14 }),
            left: Some(Default::default()),
            right: Some(Default::default()),
            deleted_length: Some(0),
            value: Some(crate::lines::Sub { v: crate::lines::ItemValue::Raw { kind: 4, bytes: vec![] }, extra: vec![] }),
            extra: vec![],
        };
        f.blocks.push(crate::lines::Block { tag: crate::lines::tag::LINE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: crate::lines::BlockBody::Item(item) });
        let rm = dir.join(D).join("A.rm");
        let before = f.write();
        std::fs::write(&rm, &before).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        app.enter_text_mode(0.0);
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("Hi".into())]);
        app.document_timers(&ctx, 1000.0);
        assert_eq!(std::fs::read(&rm).unwrap(), before, "the refused page keeps its file");
        let d = app.document.as_ref().unwrap();
        assert_eq!(d.page_status.get("A"), Some(&crate::lines::store::PageStatus::StorageError));
        assert!(d.doc.pending.contains_key("A"), "and stays held");
        frame(&mut app, vec![egui::Event::Text("!".into())]);
        app.document_timers(&ctx, 2000.0);
        assert_eq!(app.document.as_ref().unwrap().page_status.get("A"), Some(&crate::lines::store::PageStatus::StorageError));
        // Going to the page again loads it: Ready.
        let d = app.document.as_mut().unwrap();
        d.go_to_page(1, 3.0);
        d.go_to_page(0, 4.0);
        assert!(d.page_status.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Text edits go onto the scene's action stack (docs/traces/text-mode.md D): Ctrl+Z in text
    /// mode undoes the typed word (its characters merged into one insert), Ctrl+Y redoes it,
    /// and Edit > Undo takes the same stack; the stored page holds what the stack left.
    #[test]
    fn text_mode_typing_is_undone_through_the_scene_stack() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e8";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-textundo-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        // egui-winit sets ctrl and command together on Linux.
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let text = |app: &App| {
            let d = app.document.as_ref().unwrap();
            let b = d.doc.pending.get("A").cloned().unwrap();
            String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units())
        };
        frame(&mut app, vec![]);
        for t in ["a", "b", " ", "c"] {
            frame(&mut app, vec![egui::Event::Text(t.into())]);
        }
        assert_eq!(text(&app), "ab c");
        frame(&mut app, vec![key(egui::Key::Z, ctrl)]);
        assert_eq!(text(&app), "ab ", "the word after the space is its own step");
        frame(&mut app, vec![key(egui::Key::Z, ctrl)]);
        assert_eq!(text(&app), "");
        assert!(app.document.as_ref().unwrap().text.active, "undo keeps text mode");
        frame(&mut app, vec![key(egui::Key::Y, ctrl)]);
        assert_eq!(text(&app), "ab ");
        // Typing after the redo goes on at the cursor the redo left.
        frame(&mut app, vec![egui::Event::Text("d".into())]);
        assert_eq!(text(&app), "ab d");
        app.run(&ctx, A::Undo);
        assert_eq!(text(&app), "ab ");
        // A selection removed, then both steps undone and redone through each other's IDs.
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        frame(&mut app, vec![key(egui::Key::ArrowLeft, shift)]);
        frame(&mut app, vec![key(egui::Key::ArrowLeft, shift)]);
        let t = &app.document.as_ref().unwrap().text;
        assert_eq!((t.anchor, t.cursor), (3, 1), "the cursor the undo left, then Shift+Left twice");
        frame(&mut app, vec![key(egui::Key::Backspace, egui::Modifiers::NONE)]);
        assert_eq!(text(&app), "a");
        frame(&mut app, vec![key(egui::Key::Z, ctrl)]);
        assert_eq!(text(&app), "ab ");
        frame(&mut app, vec![key(egui::Key::Z, ctrl)]);
        assert_eq!(text(&app), "");
        frame(&mut app, vec![key(egui::Key::Y, ctrl)]);
        assert_eq!(text(&app), "ab ");
        frame(&mut app, vec![key(egui::Key::Y, ctrl)]);
        assert_eq!(text(&app), "a");
        app.document_timers(&ctx, 1000.0);
        let rm = dir.join(D).join("A.rm");
        let ed = crate::textedit::Editor::open_page(Some(&std::fs::read(&rm).unwrap()), false, &app.author).unwrap();
        assert_eq!(String::from_utf16_lossy(&ed.units()), "a");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Text mode's clipboard (DocumentViewport.qml 478-523, 1081-1104): Copy and Cut take the
    /// text selection to text/html and text/plain, Paste puts it back (the in-memory copy while
    /// the HTML is ours), a paste outside text mode enters it at the end, Paste without
    /// formatting types plain text, and the input method's preedit shows while its commit is
    /// one undo step.
    #[test]
    fn text_mode_copy_cut_paste_and_ime() {
        use crate::images::clip::{Offer, set_test_offer};
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e9";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-textclip-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let mut o = ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui));
            o.textures_delta.clear();
            o.platform_output
        };
        let text = |app: &App| {
            let d = app.document.as_ref().unwrap();
            let b = d.doc.pending.get("A").cloned().unwrap();
            String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units())
        };
        let enabled = |app: &App, a: A| actions::props(a, &app.ctx()).enabled;
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("Hello".into())]);
        assert!(!enabled(&app, A::Copy) && !enabled(&app, A::Cut), "no text selection");
        frame(&mut app, vec![key(egui::Key::A, ctrl)]);
        assert!(enabled(&app, A::Copy) && enabled(&app, A::Cut));
        app.run(&ctx, A::Copy);
        let html = "<html><meta charset=\"utf-8\" /><h1 style=\" font-weight:300;\">Hello</h1></html>";
        assert_eq!((app.clipboard_html.as_deref(), app.clipboard_plain.as_deref()), (Some(html), Some("Hello")));
        app.run(&ctx, A::Cut);
        assert_eq!(text(&app), "");
        // The system clipboard still holds what the cut wrote: the in-memory copy comes back.
        set_test_offer(Some(Offer { html: Some(html.into()), text: Some("Hello".into()), ..Default::default() }));
        assert!(enabled(&app, A::Paste) && enabled(&app, A::PasteWithoutFormatting));
        app.run(&ctx, A::Paste);
        assert_eq!(text(&app), "Hello");
        // Outside text mode a paste with text enters it, the cursor at the end (MoveAnchor).
        frame(&mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(!app.document.as_ref().unwrap().text.active);
        set_test_offer(Some(Offer { html: Some("<p>x <b>y</b></p>".into()), text: Some("x y".into()), ..Default::default() }));
        app.run(&ctx, A::Paste);
        assert!(app.document.as_ref().unwrap().text.active);
        assert_eq!(text(&app), "Hellox y");
        // Paste without formatting: plain text alone is typed.
        set_test_offer(Some(Offer { text: Some("z".into()), ..Default::default() }));
        app.run(&ctx, A::PasteWithoutFormatting);
        assert_eq!(text(&app), "Hellox yz");
        // The input method: the preedit writes nothing and asks for the IME at the cursor.
        let out = frame(&mut app, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: "ni".into(), active_range_chars: None })]);
        assert_eq!(text(&app), "Hellox yz");
        assert_eq!(app.document.as_ref().unwrap().text.preedit.as_deref(), Some("ni"));
        // The cursor's place needs the text layout, so the app's fonts (absent on CI).
        assert_eq!(out.ime.is_some(), app.document.as_ref().unwrap().text.ime_cursor().is_some());
        assert!(out.ime.is_some() || crate::text::resources_dir().is_none(), "the fonts are here but no IME rect");
        frame(&mut app, vec![egui::Event::Ime(egui::ImeEvent::Commit("\u{4f60}\u{597d}".into()))]);
        assert_eq!(text(&app), "Hellox yz\u{4f60}\u{597d}");
        frame(&mut app, vec![key(egui::Key::Z, ctrl)]);
        assert_eq!(text(&app), "Hellox yz", "the commit is one step");
        set_test_offer(None);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// selectAllAction outside text mode (text-mode.md E.4): selectText does not look at
    /// cursorActive, so once text mode has focused the page's root text, Ctrl+A selects all of
    /// it, Copy takes it, and text mode entered again keeps that selection (focusRootDocument
    /// does nothing when the cursor's item is already the root text). A page text mode never
    /// focused gets nothing.
    #[test]
    fn select_all_outside_text_mode_selects_a_focused_root_text() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000ea";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-selectall-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let mut o = ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui));
            o.textures_delta.clear();
        };
        let enabled = |app: &App, a: A| actions::props(a, &app.ctx()).enabled;
        frame(&mut app, vec![]);
        // Never focused: nothing to select.
        app.run(&ctx, A::SelectAll);
        assert!(!enabled(&app, A::Copy));
        app.enter_text_mode(0.0);
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("Hello".into())]);
        frame(&mut app, vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]);
        assert!(!app.document.as_ref().unwrap().text.active);
        assert!(!enabled(&app, A::Copy), "exitEditMode cleared the selection");
        assert!(enabled(&app, A::SelectAll));
        app.run(&ctx, A::SelectAll);
        assert!(!app.document.as_ref().unwrap().text.active, "still outside text mode");
        assert!(enabled(&app, A::Copy) && enabled(&app, A::Cut));
        app.run(&ctx, A::Copy);
        assert_eq!(app.clipboard_plain.as_deref(), Some("Hello"));
        app.enter_text_mode(0.0);
        let t = &app.document.as_ref().unwrap().text;
        assert!(t.active && (t.anchor, t.cursor) == (0, 5), "the selection is kept");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Text mode's keys go the app's way (docs/traces/text-mode.md E.4): an enabled action
    /// takes its shortcut before the SceneView's key handler, once (the key does not reach the
    /// handler too), and a disabled one leaves the key to the handler. Ctrl+1..7 cycle,
    /// Ctrl+B and Ctrl+I set the style, Ctrl+Z and Ctrl+Y are undoAction and redoAction,
    /// Ctrl+A is selectAllAction unless the search view shows, and Ctrl+Shift+Z, no action's
    /// shortcut, is keyAction's Redo. Ctrl+V and Ctrl+Shift+V paste a clipboard holding only
    /// text/html, as a selection conversion leaves it.
    #[test]
    fn text_mode_shortcuts_reach_the_actions_first() {
        use crate::images::clip::{Offer, set_test_offer};
        use crate::textedit::ParagraphStyle;
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000ea";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-textkeys-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        set_test_offer(None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let ctrl_shift = ctrl | egui::Modifiers::SHIFT;
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        // One frame as the main window runs it: the clipboard events (raw_input_hook), the
        // action shortcuts, then the window with the SceneView's keys.
        let frame = |app: &mut App, mut events: Vec<egui::Event>, modifiers: egui::Modifiers| {
            clipboard_events(&mut events, Offer::read_text);
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| {
                app.action_keys(ui.ctx());
                app.main_window(ui);
            })
            .textures_delta
            .clear();
        };
        let press = |app: &mut App, k: egui::Key, m: egui::Modifiers| frame(app, vec![key(k, m)], m);
        let text = |app: &App| {
            let d = app.document.as_ref().unwrap();
            let b = d.doc.pending.get("A").cloned().unwrap();
            String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units())
        };
        let style = |app: &App| app.document.as_ref().unwrap().text.current_style().unwrap();
        let sel = |app: &App| {
            let t = &app.document.as_ref().unwrap().text;
            (t.anchor, t.cursor)
        };
        let enabled = |app: &App, a: A| actions::props(a, &app.ctx()).enabled;
        frame(&mut app, vec![], egui::Modifiers::NONE);
        frame(&mut app, vec![egui::Event::Text("Hello".into())], egui::Modifiers::NONE);
        assert_eq!(text(&app), "Hello");
        // Ctrl+5 once: cycleParagraphStyle(Bulletpoint) makes a bullet at indent 0; the key
        // handler seeing it too would cycle the indent to 1.
        press(&mut app, egui::Key::Num5, ctrl);
        assert_eq!(style(&app), ParagraphStyle::BULLET);
        // Ctrl+4 is paragraphAction's cycleParagraphStyle(Paragraph).
        press(&mut app, egui::Key::Num4, ctrl);
        assert_eq!(style(&app), ParagraphStyle::PARAGRAPH);
        // Ctrl+A: selectAllAction.
        press(&mut app, egui::Key::A, ctrl);
        assert_eq!(sel(&app), (0, 5));
        // Ctrl+B once: bold on (twice would put it back off). The formatting menu's
        // editingText is left as it was: the action path does not call textEdited().
        let editing = app.document.as_ref().unwrap().text.editing;
        press(&mut app, egui::Key::B, ctrl);
        assert_eq!(app.document.as_ref().unwrap().text.editing, editing);
        let bold = |app: &mut App| {
            let t = app.document.as_mut().unwrap().copy_text().unwrap();
            crate::textedit::clip_html(&t.paras).contains("font-weight:700")
        };
        assert!(bold(&mut app), "bold once");
        // Ctrl+Z: undoAction, one step (bold off; the style change stays).
        assert!(enabled(&app, A::Undo));
        press(&mut app, egui::Key::Z, ctrl);
        assert!(!bold(&mut app));
        assert_eq!((text(&app), style(&app)), ("Hello".to_string(), ParagraphStyle::PARAGRAPH));
        // Ctrl+Shift+Z is no action's shortcut: keyAction's Redo brings bold back.
        press(&mut app, egui::Key::Z, ctrl_shift);
        assert!(bold(&mut app));
        // Ctrl+Y with nothing to redo: redoAction is off and the key handler's Redo does nothing.
        assert!(!enabled(&app, A::Redo));
        press(&mut app, egui::Key::Y, ctrl);
        assert!(bold(&mut app));
        // With the search view showing selectAllAction is off: Ctrl+A reaches keyAction's
        // SelectAll, which selects as well.
        press(&mut app, egui::Key::End, ctrl);
        assert_eq!(sel(&app), (5, 5));
        app.library.search_visible = true;
        assert!(!enabled(&app, A::SelectAll));
        press(&mut app, egui::Key::A, ctrl);
        assert_eq!(sel(&app), (0, 5));
        app.library.search_visible = false;
        press(&mut app, egui::Key::End, ctrl);

        // A selection conversion leaves text/html alone on the clipboard; Paste was off before.
        app.clip_text.store(false, Ordering::SeqCst);
        assert!(!enabled(&app, A::Paste));
        let html = crate::textedit::clipboard_html(&[(ParagraphStyle::PARAGRAPH, " conv".into())]);
        app.set_clipboard_html(html.clone());
        set_test_offer(Some(Offer { html: Some(html), ..Default::default() }));
        assert!(enabled(&app, A::Paste) && enabled(&app, A::PasteWithoutFormatting));
        press(&mut app, egui::Key::V, ctrl);
        assert_eq!(text(&app), "Helloconv", "Ctrl+V reached pasteAction");
        press(&mut app, egui::Key::V, ctrl_shift);
        assert_eq!(text(&app), "Helloconvconv", "Ctrl+Shift+V reached pasteWithoutFormattingAction");
        set_test_offer(None);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ENHANCEMENT (ui/fmtbar.rs): the format bar through frames. It shows only in text mode;
    /// each control runs the existing action (cycleParagraphStyle, setTextStyle, the Tab key's
    /// indentParagraph, undoAction and redoAction); the inverted state follows the paragraph,
    /// a list line showing the Body t not inverted; the foldout picks a text style and a press
    /// outside only closes it; a click on B keeps the selection. Undo and Redo on the bar and in
    /// the header follow the stack. Needs no fonts.
    #[test]
    fn the_format_bar_runs_the_text_actions() {
        use crate::textedit::ParagraphStyle;
        use fmtbar::{Ctl, Icon};
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000ec";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-fmtbar-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let t = std::cell::Cell::new(0.0);
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            t.set(t.get() + 0.05);
            ctx.run_ui(egui::RawInput { screen_rect: screen, time: Some(t.get()), events, ..Default::default() }, |ui| {
                app.action_keys(ui.ctx());
                app.main_window(ui);
            })
            .textures_delta
            .clear();
        };
        let click = |app: &mut App, at: Pos2| {
            frame(app, vec![egui::Event::PointerMoved(at)]);
            frame(app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
            frame(app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
            frame(app, vec![]);
        };
        fn doc(app: &App) -> &document::DocumentView {
            app.document.as_ref().unwrap()
        }
        let rect = |app: &App, c: Ctl| doc(app).text.bar.rects.iter().find(|r| r.0 == c).map(|r| r.1).unwrap();
        let tap = |app: &mut App, c: Ctl| {
            let at = rect(app, c).center();
            click(app, at);
        };
        let header = |app: &App, a: A| doc(app).undo_buttons.iter().find(|b| b.0 == a).map(|b| b.1).unwrap();
        // The bar as drawn now, from the same state the view reads.
        let state = |app: &App| {
            let d = doc(app);
            fmtbar::buttons(d.text.current_style(), d.text.char_styles(), d.undo_available(), d.redo_available())
        };
        let button = |app: &App, c: Ctl| *state(app).iter().find(|b| b.ctl == c).unwrap();
        let style = |app: &App| doc(app).text.current_style().unwrap();
        let text = |app: &App| {
            let b = doc(app).doc.pending.get("A").cloned().unwrap();
            String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units())
        };
        let html = |app: &mut App| {
            let t = app.document.as_mut().unwrap().copy_text().unwrap();
            crate::textedit::clip_html(&t.paras)
        };

        // Outside text mode: no bar; the header's Undo and Redo show, both off.
        frame(&mut app, vec![]);
        assert!(doc(&app).text.bar.rects.is_empty(), "no bar outside text mode");
        assert_eq!(doc(&app).undo_buttons.iter().map(|b| b.0).collect::<Vec<_>>(), [A::Redo, A::Undo]);
        assert!(header(&app, A::Undo).max.x < 1270.0 - 8.0 - 7.0 * 72.0, "left of the seven tool buttons");

        app.enter_text_mode(0.0);
        frame(&mut app, vec![]);
        let order: Vec<Ctl> = doc(&app).text.bar.rects.iter().map(|r| r.0).collect();
        assert_eq!(order, [Ctl::Tab, Ctl::Undo, Ctl::Redo, Ctl::Style, Ctl::Bullets, Ctl::Numbered, Ctl::Checkboxes, Ctl::Bold, Ctl::Italic]);
        // The fresh Title paragraph: its serif T, inverted; createRootDocument is not pushed,
        // so Undo is off on the bar and in the header, and a click on either does nothing.
        assert_eq!((button(&app, Ctl::Style).icon, button(&app, Ctl::Style).inverted), (Icon::Title, true));
        assert!(!button(&app, Ctl::Undo).enabled && !button(&app, Ctl::Redo).enabled);
        tap(&mut app, Ctl::Undo);
        let at = header(&app, A::Undo).center();
        click(&mut app, at);
        assert_eq!(style(&app), ParagraphStyle::TITLE);

        frame(&mut app, vec![egui::Event::Text("Hello".into())]);
        assert_eq!(text(&app), "Hello");
        assert!(button(&app, Ctl::Undo).enabled && !button(&app, Ctl::Redo).enabled);

        // Bullets: cycleParagraphStyle(Bulletpoint). The list line shows the Body t, not
        // inverted, and the Bullets button inverted.
        tap(&mut app, Ctl::Bullets);
        assert_eq!(style(&app), ParagraphStyle::BULLET);
        assert_eq!((button(&app, Ctl::Style).icon, button(&app, Ctl::Style).inverted), (Icon::Body, false));
        let lit = |app: &App| state(app).iter().filter(|b| b.inverted).map(|b| b.ctl).collect::<Vec<_>>();
        assert_eq!(lit(&app), [Ctl::Bullets]);
        // Tab: the Tab key's indentParagraph, a bullet one level in; no tab typed.
        tap(&mut app, Ctl::Tab);
        assert_eq!(style(&app), ParagraphStyle { kind: 3, props: 0x001 });
        assert_eq!(text(&app), "Hello");
        tap(&mut app, Ctl::Numbered);
        assert!(style(&app).matches_button(ParagraphStyle::NUMBERED));
        assert_eq!(lit(&app), [Ctl::Numbered]);
        tap(&mut app, Ctl::Checkboxes);
        assert!(style(&app).matches_button(ParagraphStyle::CHECKBOX));
        assert_eq!(lit(&app), [Ctl::Checkboxes]);

        // The foldout: the style button opens it, a row picks the style and closes it.
        tap(&mut app, Ctl::Style);
        assert!(doc(&app).text.bar.foldout);
        let rows: Vec<A> = doc(&app).text.bar.row_rects.iter().map(|r| r.0).collect();
        assert_eq!(rows, [A::Title, A::Subheading, A::Subheading2, A::Paragraph]);
        let sub = doc(&app).text.bar.row_rects[1].1.center();
        click(&mut app, sub);
        assert_eq!(style(&app), ParagraphStyle::SUBHEADING);
        assert!(!doc(&app).text.bar.foldout);
        assert_eq!((button(&app, Ctl::Style).icon, button(&app, Ctl::Style).inverted), (Icon::Subheading, true));
        // Open again; a press on the page only closes it: the cursor stays.
        tap(&mut app, Ctl::Style);
        assert!(doc(&app).text.bar.foldout);
        let cursor = doc(&app).text.cursor;
        click(&mut app, Pos2::new(635.0, 300.0));
        assert!(!doc(&app).text.bar.foldout);
        assert_eq!(doc(&app).text.cursor, cursor);
        assert_eq!(style(&app), ParagraphStyle::SUBHEADING);

        // Ctrl+A, then B and I: setTextStyle over the selection, which the click keeps.
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        frame(&mut app, vec![egui::Event::ModifiersChanged(ctrl), egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: ctrl }]);
        frame(&mut app, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        let sel = |app: &App| (doc(app).text.anchor, doc(app).text.cursor);
        assert_eq!(sel(&app), (0, 5));
        assert!(!button(&app, Ctl::Bold).inverted);
        tap(&mut app, Ctl::Bold);
        assert_eq!(sel(&app), (0, 5), "the click on B does not move the cursor");
        assert!(html(&mut app).contains("font-weight:"), "bold");
        assert!(button(&app, Ctl::Bold).inverted && !button(&app, Ctl::Italic).inverted);
        tap(&mut app, Ctl::Italic);
        assert!(html(&mut app).contains("font-style:italic"));
        assert!(button(&app, Ctl::Bold).inverted && button(&app, Ctl::Italic).inverted);

        // The bar's Undo takes italic off; Redo is on in both places; the header's Redo brings
        // it back and both Redo buttons go off.
        tap(&mut app, Ctl::Undo);
        assert!(!html(&mut app).contains("font-style:italic"));
        assert!(button(&app, Ctl::Redo).enabled);
        frame(&mut app, vec![]);
        let at = header(&app, A::Redo).center();
        click(&mut app, at);
        assert!(html(&mut app).contains("font-style:italic"));
        assert!(!button(&app, Ctl::Redo).enabled);
        tap(&mut app, Ctl::Redo);
        assert!(html(&mut app).contains("font-style:italic"));

        // Without a selection B and I show the format at the cursor, and B there is the
        // pending format (no edit).
        frame(&mut app, vec![egui::Event::ModifiersChanged(ctrl), egui::Event::Key { key: egui::Key::End, physical_key: None, pressed: true, repeat: false, modifiers: ctrl }]);
        frame(&mut app, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert_eq!(sel(&app), (5, 5));
        assert!(button(&app, Ctl::Bold).inverted);
        let before = text(&app);
        tap(&mut app, Ctl::Bold);
        assert!(!button(&app, Ctl::Bold).inverted && button(&app, Ctl::Italic).inverted);
        assert_eq!(text(&app), before);

        // Escape leaves text mode: the bar goes, the header's buttons stay.
        frame(&mut app, vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        frame(&mut app, vec![]);
        assert!(!doc(&app).text.active && doc(&app).text.bar.rects.is_empty());
        assert_eq!(doc(&app).undo_buttons.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// clipboard_events gives text fields what egui-winit's clipboard shortcuts gave them,
    /// keeping the key events for the actions: Copy and Cut, and Paste only with text/plain.
    /// A focused field pastes it, and no action runs.
    #[test]
    fn clipboard_events_feed_text_fields_and_keep_the_keys() {
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        let mut ev = vec![key(egui::Key::C, ctrl), key(egui::Key::X, ctrl), key(egui::Key::V, ctrl)];
        clipboard_events(&mut ev, || Some("a\r\nb".into()));
        assert_eq!(
            ev,
            vec![egui::Event::Copy, key(egui::Key::C, ctrl), egui::Event::Cut, key(egui::Key::X, ctrl), egui::Event::Paste("a\nb".into()), key(egui::Key::V, ctrl)]
        );
        // No text/plain (HTML only, or an image): the key alone. Ctrl+Shift+V is a key only.
        let mut ev = vec![key(egui::Key::V, ctrl), key(egui::Key::V, ctrl | egui::Modifiers::SHIFT)];
        clipboard_events(&mut ev, || None);
        assert_eq!(ev, vec![key(egui::Key::V, ctrl), key(egui::Key::V, ctrl | egui::Modifiers::SHIFT)]);

        // A focused text field in the main window pastes; the shortcut dispatch stays out.
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx, rx, SharedFb::default(), true);
        let ctx = egui::Context::default();
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0)));
        let mut field = String::new();
        let id = egui::Id::unique("field");
        let pass = |field: &mut String, app: &mut App, mut events: Vec<egui::Event>, modifiers| {
            clipboard_events(&mut events, || Some("pasted".into()));
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| {
                app.action_keys(ui.ctx());
                ui.add(egui::TextEdit::singleline(field).id(id));
            })
            .textures_delta
            .clear();
        };
        pass(&mut field, &mut app, vec![], egui::Modifiers::NONE);
        ctx.memory_mut(|m| m.request_focus(id));
        pass(&mut field, &mut app, vec![], egui::Modifiers::NONE);
        pass(&mut field, &mut app, vec![key(egui::Key::V, ctrl)], ctrl);
        assert_eq!(field, "pasted");
    }

    /// The document view's Add page (DocumentViewport.qml:609-624, the header's page_add
    /// button and Ctrl+N through createNewAction): a Blank page after the current one with no paper size, the view
    /// on it, its scene held for the store set; the add's own store requests one upload, the
    /// store timer writes the `.rm`, and shutdown stores a page still held. Without clientEdit
    /// nothing happens, and the library's naming dialog never opens.
    #[test]
    fn the_document_views_add_page_takes_the_current_pages_size() {
        // UX-FIX(FUN_140490510): the app's + adds an unstamped 1404 x 1872 page to a Paper Pro
        // Move notebook, which the tablet shows scaled down; rmclient copies the current page,
        // here one made on the tablet, whose paper is 954 x 1696 px x 227 / 264 dpi (the f64
        // bytes of a real page), unrounded as doAddPage copies it.
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d5";
        let move_paper = (f64::from_le_bytes(*b"\x74\xd1\x45\x17\x5d\xa2\x89\x40"), f64::from_le_bytes(*b"\xd9\x64\x93\x4d\x36\xc9\x96\x40"));
        assert_eq!(move_paper, (954.0 * (227.0 / 264.0), 1696.0 * (227.0 / 264.0)));
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-viewadd-size-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 2, "pages": ["A", "B"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Blank\nBlank\n").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        std::fs::write(dir.join(D).join("A.rm"), crate::pageedit::blank_page_sized(&app.author, "Layer 1", move_paper)).unwrap();
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.run(&ctx, A::CreateNew);
        let d = app.document.as_ref().unwrap();
        let new = d.doc.pages[1].0.clone();
        let f = crate::lines::File::read(&d.doc.pending[&new]).unwrap();
        assert_eq!(crate::scene::Scene::from_file(&f).paper(), move_paper, "the current page's size");
        let info = f.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::SceneInfo(i) => Some(i),
            _ => None,
        });
        assert_eq!(info.and_then(|i| i.paper_size.as_ref()).map(|p| p.v), Some([820, 1458]), "field 5 rounded");
        assert_eq!(info.and_then(|i| i.paper_size_f.as_ref()).map(|p| p.v), Some([move_paper.0, move_paper.1]), "field 7 unrounded");
        // The next add copies the new page, held in memory and not stored yet.
        app.run(&ctx, A::CreateNew);
        let d = app.document.as_ref().unwrap();
        let (second, third) = (d.doc.pages[2].0.clone(), d.doc.pages[1].0.clone());
        assert_eq!(third, new);
        let f = crate::lines::File::read(&d.doc.pending[&second]).unwrap();
        assert_eq!(crate::scene::Scene::from_file(&f).paper(), move_paper, "a held page counts");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_document_views_add_page_inserts_after_the_current_page() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d4";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-viewadd-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 3, "pages": ["A", "B", "C"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Lines\nLines\nLines\n").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx))));
        let uploads = |krx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::sync::Request>| std::iter::from_fn(|| krx.try_recv().ok()).count();
        app.open_document(&ctx, D, None);
        uploads(&mut krx);
        app.run(&ctx, A::CreateNew);
        assert_eq!(app.document.as_ref().unwrap().doc.pages.len(), 3, "canEditDocuments is off");
        app.client_edit = true;
        app.run(&ctx, A::CreateNew);
        assert!(app.dialog.is_none(), "not the library's New notebook");
        let d = app.document.as_ref().unwrap();
        let ids: Vec<String> = d.doc.pages.iter().map(|p| p.0.clone()).collect();
        assert_eq!((ids.len(), &ids[0], &ids[2], &ids[3]), (4, &"A".to_string(), &"B".to_string(), &"C".to_string()));
        let new = ids[1].clone();
        assert_eq!(d.current, 1, "setCurrentPage(currentPage + 1)");
        assert!(d.overview.is_none());
        assert_eq!(crate::pageedit::template_for_page(&crate::pageedit::Library { dir: &dir, author: app.author }, D, 1), "Blank", "not the previous page's Lines");
        let m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{D}.metadata"))).unwrap()).unwrap();
        assert_eq!(m["lastOpenedPage"], 1);
        let rm = |p: &str| dir.join(D).join(format!("{p}.rm"));
        assert!(!rm(&new).exists(), "held for the store set");
        assert!(d.doc.pending.contains_key(&new) && d.stores == [new.clone()] && d.deferred == [new.clone()]);
        assert_eq!(uploads(&mut krx), 1, "the add's store uploads at once");
        app.document_timers(&ctx, 10.0);
        let f = crate::lines::File::read(&std::fs::read(rm(&new)).unwrap()).unwrap();
        assert_eq!(crate::scene::Scene::from_file(&f).paper(), crate::scene::DEFAULT_PAPER, "no explicit paper size");
        assert_eq!(uploads(&mut krx), 0, "a store while open waits for the lock manager");
        // A second add goes after the page now viewed, the new one; shutdown stores it.
        app.run(&ctx, A::CreateNew);
        let d = app.document.as_ref().unwrap();
        let second = d.doc.pages[2].0.clone();
        assert_eq!((d.current, d.doc.pages[1].0.as_str(), d.doc.pages[3].0.as_str()), (2, new.as_str(), "B"));
        // A dialog over the view holds the focus, so the default handler answers: nothing.
        app.dialog = Some(Dialog::Export);
        app.run(&ctx, A::CreateNew);
        assert_eq!((app.document.as_ref().unwrap().doc.pages.len(), app.dialog.clone()), (5, Some(Dialog::Export)));
        app.dialog = None;
        // The header's "+" (second from the right) triggers the same action. The menu bar's
        // height is egui's, so walk down the button's column until the click lands.
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let click = |at: Pos2| {
            [
                vec![egui::Event::PointerMoved(at)],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            ]
        };
        frame(&mut app, vec![]);
        for y in (2..120).step_by(4) {
            for events in click(Pos2::new(1270.0 - 8.0 - 72.0 - 36.0, y as f32)) {
                frame(&mut app, events);
            }
            if app.document.as_ref().unwrap().doc.pages.len() > 5 {
                break;
            }
        }
        let d = app.document.as_ref().unwrap();
        let third = d.doc.pages[3].0.clone();
        assert_eq!((d.doc.pages.len(), d.current, d.doc.pages[2].0.as_str(), d.doc.pages[4].0.as_str()), (6, 3, second.as_str(), "B"), "one page, after the current one");
        uploads(&mut krx);
        eframe::App::on_exit(&mut app);
        assert!(rm(&second).exists() && rm(&third).exists());
        assert_eq!(uploads(&mut krx), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// NamingDialog's New notebook (docs/traces/new-notebook.md), driven through the dialog:
    /// createDocument writes the constructor's `.content` at format 2 and `.metadata`, no
    /// `.rm`, with one upload request; the template task sets the first page to Blank with a
    /// second; the view opens with that page held and deferred; the store set writes it and
    /// close uploads it with lastOpenedPage 0. A stored Settings.paperSize stamps the page.
    #[test]
    fn new_notebook_follows_create_document() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-newnb-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx))));
        app.paper = (1404, 1872);
        app.client_edit = true;
        let uploads = |krx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::sync::Request>| {
            let mut n = 0;
            while let Ok(r) = krx.try_recv() {
                assert_eq!(r.entries.len(), 1);
                n += 1;
            }
            n
        };
        app.run(&ctx, A::CreateNew);
        assert_eq!((app.dialog, app.naming_text.as_str(), app.naming_cover), (Some(Dialog::Naming("New notebook")), "Notebook", -1));
        // The dialog: one frame to focus the field, then `First page` and Enter.
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        ctx.run_ui(egui::RawInput { screen_rect: screen, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        app.naming_cover = 0;
        ctx.run_ui(egui::RawInput { screen_rect: screen, events: vec![enter], ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        assert_eq!(app.dialog, None, "Create");
        let d = app.document.as_ref().expect("the view opens");
        let (id, page) = (d.id.clone(), d.doc.pages[0].0.clone());
        assert_eq!(uploads(&mut krx), 2, "createDocument's collapsed store, then the template task's");
        let c: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.content"))).unwrap()).unwrap();
        let keys: Vec<&str> = c.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "cPages", "coverPageNumber", "customZoomCenterX", "customZoomCenterY", "customZoomOrientation", "customZoomPageHeight",
                "customZoomPageWidth", "customZoomScale", "documentMetadata", "extraMetadata", "fileType", "fontName", "formatVersion",
                "lineHeight", "orientation", "pageCount", "pageTags", "sizeInBytes", "tags", "textAlignment", "textScale", "zoomMode",
            ]
        );
        assert_eq!((c["fileType"].as_str(), c["formatVersion"].as_i64(), c["pageCount"].as_i64()), (Some("notebook"), Some(2), Some(1)));
        assert_eq!((c["coverPageNumber"].as_i64(), c["orientation"].as_str()), (Some(0), Some("portrait")));
        let p = &c["cPages"]["pages"][0];
        assert_eq!(p["id"], page.as_str());
        assert_eq!(p["template"], serde_json::json!({"timestamp": "1:1", "value": "Blank"}));
        assert_eq!(c["cPages"]["lastOpened"], serde_json::json!({"timestamp": "0:0", "value": ""}), "the rebuild had lastOpenedPage -1");
        assert!(!dir.join(format!("{id}.pagedata")).exists());
        let meta = || -> serde_json::Value { serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.metadata"))).unwrap()).unwrap() };
        let m = meta();
        assert_eq!((m["type"].as_str(), m["visibleName"].as_str(), m["parent"].as_str()), (Some("DocumentType"), Some("Notebook"), Some("")));
        assert_eq!((m["lastOpenedPage"].as_i64(), m["new"].as_bool(), m["source"].as_str()), (Some(-1), Some(false), Some("")));
        let rm = dir.join(&id).join(format!("{page}.rm"));
        assert!(!rm.exists(), "createDocument writes no page file");
        let d = app.document.as_ref().unwrap();
        assert_eq!((d.stores.as_slice(), d.doc.pending.contains_key(&page)), (std::slice::from_ref(&page), true));
        let due = d.stores_due.expect("the store set's timer");
        app.document_timers(&ctx, due);
        // The blank page with the Title root text textMode's ensureRootDocument made.
        let ed = crate::textedit::Editor::open_page(Some(&std::fs::read(&rm).unwrap()), false, &app.author).unwrap();
        assert!(ed.has_root() && ed.is_empty());
        assert_eq!(ed.paragraph_style_at(0), crate::textedit::ParagraphStyle::TITLE);
        let blank = crate::lines::File::read(&crate::pageedit::blank_page(&app.author, "Layer 1")).unwrap();
        let stored = crate::lines::File::read(&std::fs::read(&rm).unwrap()).unwrap();
        let other = |f: &crate::lines::File| f.blocks.iter().filter(|b| !matches!(b.body, crate::lines::BlockBody::RootText(_) | crate::lines::BlockBody::PageStats(_))).cloned().collect::<Vec<_>>();
        assert_eq!(other(&stored), other(&blank), "only the root text and its stats added");
        assert_eq!(uploads(&mut krx), 0, "a store while open waits for the lock manager");
        // Close: setLastOpenedPage writes 0 and names the page, requesting nothing; the lock
        // manager task's unlock requests the one upload.
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        // The view opened in text mode: the first Escape is exitEditMode, the second closes.
        for events in [vec![], vec![esc.clone()], vec![esc]] {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        }
        assert!(app.document.is_none(), "closed");
        assert_eq!(meta()["lastOpenedPage"].as_i64(), Some(0));
        let c: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.content"))).unwrap()).unwrap();
        assert_eq!(c["cPages"]["lastOpened"]["value"], page.as_str());
        assert_eq!(uploads(&mut krx), 1, "every close requests one upload");
        // A stored Settings.paperSize other than 1404 x 1872 stamps the first page; the Move
        // preset as the Move writes it (UX-FIX in pageedit::preset_paper).
        app.paper = (954, 1696);
        app.create_notebook(&ctx, "Small", "", -1);
        let d = app.document.as_ref().unwrap();
        let bytes = d.doc.pending[&d.doc.pages[0].0].clone();
        let (w, h) = crate::scene::Scene::from_file(&crate::lines::File::read(&bytes).unwrap()).paper();
        assert_eq!((w, h), crate::pageedit::preset_paper((954, 1696)));
        assert_eq!((w.round(), h.round()), (820.0, 1458.0));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// createNewQuicksheet (docs/traces/new-notebook.md 4). With none: createDocument "Quick
    /// sheets" in the root (cover -1), then the stamp task on page 0, setLastOpenedPage, the
    /// Blank task, the view: three upload requests, the page held stamped with
    /// Settings.paperSize and deferred. Once its page is stored, the next press adds a page at
    /// the end with the last page's paper size and opens it: the add's request and the Blank
    /// task's, which requests an upload though the template is already Blank.
    #[test]
    fn quick_sheets_follow_create_new_quicksheet() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-quick-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx))));
        app.paper = (954, 1696);
        app.client_edit = true;
        let uploads = |krx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::sync::Request>| {
            let mut n = 0;
            while krx.try_recv().is_ok() {
                n += 1;
            }
            n
        };
        // A trashed "Quick sheets" does not count.
        let trashed = "00000000-0000-4000-8000-000000000000";
        std::fs::write(dir.join(format!("{trashed}.metadata")), br#"{"visibleName":"Quick sheets","type":"DocumentType","parent":"trash","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{trashed}.content")), br#"{"fileType":"notebook","formatVersion":1,"pages":["p"],"pageCount":1}"#).unwrap();
        app.entries = crate::library::load(&dir);
        app.run(&ctx, A::CreateQuicksheet);
        let d = app.document.as_ref().expect("the view opens");
        let (id, page) = (d.id.clone(), d.doc.pages[0].0.clone());
        assert_ne!(id, trashed);
        assert_eq!(uploads(&mut krx), 3, "createDocument, the stamp task, the Blank task");
        let read = |f: &str| -> serde_json::Value { serde_json::from_slice(&std::fs::read(dir.join(f)).unwrap()).unwrap() };
        let c = read(&format!("{id}.content"));
        assert_eq!((c["coverPageNumber"].as_i64(), c["pageCount"].as_i64()), (Some(-1), Some(1)));
        assert_eq!(c["cPages"]["pages"][0]["template"], serde_json::json!({"timestamp": "1:1", "value": "Blank"}));
        let m = read(&format!("{id}.metadata"));
        assert_eq!((m["visibleName"].as_str(), m["parent"].as_str(), m["lastOpenedPage"].as_i64()), (Some("Quick sheets"), Some(""), Some(0)));
        let d = app.document.as_ref().unwrap();
        let (w, h) = crate::scene::Scene::from_file(&crate::lines::File::read(&d.doc.pending[&page]).unwrap()).paper();
        assert_eq!((w.round(), h.round(), d.stores.as_slice()), (820.0, 1458.0, std::slice::from_ref(&page)));
        let due = d.stores_due.unwrap();
        app.document_timers(&ctx, due);
        assert!(dir.join(&id).join(format!("{page}.rm")).is_file());
        uploads(&mut krx);
        app.release_document();
        app.document = None;
        uploads(&mut krx);
        // The last page has contents (its file): a page is added after it and opened.
        app.run(&ctx, A::CreateQuicksheet);
        let d = app.document.as_ref().expect("the view opens");
        assert_eq!((d.id.as_str(), d.doc.pages.len(), d.current), (id.as_str(), 2, 1));
        let added = d.doc.pages[1].0.clone();
        assert!(d.doc.pending.contains_key(&added) && d.stores.contains(&added));
        let (w, h) = crate::scene::Scene::from_file(&crate::lines::File::read(&d.doc.pending[&added]).unwrap()).paper();
        assert_eq!((w, h), crate::pageedit::preset_paper((954, 1696)), "the last page's paper size, unrounded");
        assert!(!dir.join(&id).join(format!("{added}.rm")).exists());
        assert_eq!(uploads(&mut krx), 2, "the add, then the Blank task");
        assert_eq!(read(&format!("{id}.metadata"))["lastOpenedPage"].as_i64(), Some(1));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn qt_env_ints_parse_like_qt() {
        for (s, v) in [("10", 10), (" 42 ", 42), ("0x10", 16), ("010", 8), ("0b11", 3), ("+5", 5), ("-3", -3), ("0", 0)] {
            assert_eq!(qt_int(s.as_bytes()), v, "{s}");
        }
        for s in ["", "x", "0x", "12a", "1 2", "99999999999", "--1"] {
            assert_eq!(qt_int(s.as_bytes()), 0, "{s}");
        }
    }

    #[test]
    fn upload_timeout_scales_past_one_mib() {
        assert_eq!(upload_timeout(0), 180.0);
        assert_eq!(upload_timeout(1 << 20), 180.0);
        // 2 MiB: x (2 / 5 + 1) = 1.4, and 180000 x 1.4 is 251999.99.. in doubles, truncated.
        assert_eq!(upload_timeout(2 << 20), 251.999);
        assert_eq!(upload_timeout(100 << 20), 720.0);
    }

    /// The EPUB crash guard as the user meets it (docload, import.md section 4). Two books,
    /// each drawn from its `<id>.pdf` (the PdfRenderer, so no fonts are needed), each with the
    /// `<id>.pdf.temp` a crash during initialize leaves:
    /// - A: a thumbnail job (NotIfPreviouslyFailed) is refused with error 5 and draws nothing,
    ///   not even the cover; the tile shows the error overlay; export fails the same way. Open
    ///   goes ahead (requestOpenDocument passes PotentiallyUnstable): the PageSelection load is
    ///   refused silently, the view's Unconditional load succeeds, the marker goes and the
    ///   error clears.
    /// - B: no load before the open, so PageSelection's load emits error 5: the view stays
    ///   closed and unableToViewDialog shows, while the Unconditional load still clears it.
    ///   The next open works.
    /// loadAuxiliaryData's checks at the entry load (Document.c:471-541): a `.content`
    /// formatVersion above 2 is UnsupportedFormatVersion, whose cover shows the restore
    /// overlay and whose open shows unsupportedVersionDialog (main.qml:149-150); an archived
    /// document is CloudArchive, with no overlay (PageThumbnail.qml:98) and unableToViewDialog
    /// on open; formatVersion 2, or one toInt reads as 0, loads.
    #[test]
    fn a_newer_format_version_or_an_archive_is_a_load_error() {
        const NEW: &str = "6f0d6a6e-0000-4000-8000-0000000000f1";
        const ARCH: &str = "6f0d6a6e-0000-4000-8000-0000000000f2";
        const OK: &str = "6f0d6a6e-0000-4000-8000-0000000000f3";
        const ODD: &str = "6f0d6a6e-0000-4000-8000-0000000000f4";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-formatversion-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        for (id, v) in [(NEW, serde_json::json!(3)), (ARCH, serde_json::json!(1)), (OK, serde_json::json!(2)), (ODD, serde_json::json!(3.5))] {
            let c = serde_json::json!({"fileType": "notebook", "formatVersion": v, "pageCount": 0, "pages": []});
            std::fs::write(dir.join(format!("{id}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
            std::fs::write(dir.join(format!("{id}.metadata")), br#"{"visibleName":"n","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        }
        std::fs::write(dir.join(format!("{ARCH}.cloudarchive")), b"").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        use crate::docload::{LoadErrorType, load_error};
        assert_eq!(load_error(&dir, NEW), Some(LoadErrorType::UnsupportedFormatVersion));
        assert_eq!(load_error(&dir, ARCH), Some(LoadErrorType::CloudArchive));
        assert_eq!(load_error(&dir, OK), None);
        assert_eq!(load_error(&dir, ODD), None, "toInt(0) of 3.5 is 0, raised to 1");
        let entry = |id: &str| app.entries.iter().find(|e| e.id == id).unwrap().clone();
        assert_eq!(app.library.covers.borrow().load_error(&entry(NEW)), Some(LoadErrorType::UnsupportedFormatVersion));
        assert_eq!(app.library.covers.borrow().load_error(&entry(ARCH)), None, "no overlay on an archived document");
        // The worker's failed flag is seeded from the error, so background loads are refused:
        // no thumbnail, no export.
        let e = crate::thumbs::generate(&crate::scene::Doc::open(&dir, NEW), 0).unwrap_err().to_string();
        assert!(e.starts_with("no document renderer!"), "{e}");
        let req = ExportReq { id: NEW.into(), name: "n".into(), dir: dir.clone(), format: crate::export::Format::Pdf, target: dir.join("out.pdf"), pages: Vec::new(), password: None, keep: false, held: Default::default() };
        let e = req.run(&mut |_| true).unwrap_err().to_string();
        assert!(e.starts_with("Failed to get document renderer while exporting.."), "{e}");
        app.open_document(&ctx, NEW, None);
        assert!(app.document.is_none());
        assert_eq!(app.dialog, Some(Dialog::UnsupportedVersion));
        app.dialog = None;
        app.open_document(&ctx, ARCH, None);
        assert!(app.document.is_none());
        assert_eq!(app.dialog, Some(Dialog::UnableToView(LoadErrorType::CloudArchive)));
        app.dialog = None;
        app.open_document(&ctx, OK, None);
        assert!(app.document.is_some());
        app.release_document();
        // The next entry load (after a sync replaced the files): both errors go.
        std::fs::write(dir.join(format!("{NEW}.content")), br#"{"fileType":"notebook","formatVersion":2,"pageCount":0,"pages":[]}"#).unwrap();
        std::fs::remove_file(dir.join(format!("{ARCH}.cloudarchive"))).unwrap();
        crate::library::load(&dir);
        assert_eq!(load_error(&dir, NEW), None);
        assert_eq!(load_error(&dir, ARCH), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A PDF document whose `<id>.pdf` is gone: the first load (the thumbnail job) fails the
    /// PdfRenderer's initialize with MissingPdf (0x14056113d-0x140561232), the tile shows the
    /// warning overlay, and opening shows unableToViewDialog with "Your PDF file seems to be
    /// missing. Try importing it again." instead of the view. One that pdfium cannot read is
    /// Unspecified, with the same dialog's restart text.
    #[test]
    fn a_pdf_whose_file_is_gone_is_missing_pdf() {
        const GONE: &str = "6f0d6a6e-0000-4000-8000-0000000000d1";
        const BAD: &str = "6f0d6a6e-0000-4000-8000-0000000000d2";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-missingpdf-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        for id in [GONE, BAD] {
            let c = serde_json::json!({"fileType": "pdf", "formatVersion": 1, "pageCount": 1, "pages": ["p"], "redirectionPageMap": [0]});
            std::fs::write(dir.join(format!("{id}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
            std::fs::write(dir.join(format!("{id}.metadata")), br#"{"visibleName":"p","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        }
        std::fs::write(dir.join(format!("{BAD}.pdf")), b"%PDF").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        use crate::docload::{LoadErrorType, load_error};
        for (id, t) in [(GONE, LoadErrorType::MissingPdf), (BAD, LoadErrorType::Unspecified)] {
            assert!(crate::thumbs::generate(&crate::scene::Doc::open(&dir, id), 0).is_err());
            assert_eq!(load_error(&dir, id), Some(t));
            let e = app.entries.iter().find(|e| e.id == id).unwrap().clone();
            assert_eq!(app.library.covers.borrow().load_error(&e), Some(t));
            app.open_document(&ctx, id, None);
            assert!(app.document.is_none());
            assert_eq!(app.dialog, Some(Dialog::UnableToView(t)));
            app.dialog = None;
        }
        assert_eq!(LoadErrorType::MissingPdf.description(), "Your PDF file seems to be missing. Try importing it again.");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// unlockWithPassword for an archived document returns false with no signal: no
    /// "Incorrect password", the dialog stays up. The same password loads it once the archive
    /// marker is gone.
    #[test]
    fn an_archived_document_refuses_the_unlock() {
        const ID: &str = "6f0d6a6e-0000-4000-8000-0000000000e1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let dir = std::env::temp_dir().join(format!("rmclient-archunlock-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf"), dir.join(format!("{ID}.pdf"))).unwrap();
        std::fs::write(dir.join(format!("{ID}.content")), br#"{"fileType":"pdf","formatVersion":1,"lockedByPassword":true,"pageCount":1,"pages":["p"],"redirectionPageMap":[0]}"#).unwrap();
        std::fs::write(dir.join(format!("{ID}.metadata")), br#"{"visibleName":"l","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{ID}.cloudarchive")), b"").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        assert_eq!(app.unlock(ID, "secret"), Unlock::Refused);
        assert_eq!(app.unlock(ID, "wrong"), Unlock::Refused);
        std::fs::remove_file(dir.join(format!("{ID}.cloudarchive"))).unwrap();
        assert_eq!(app.unlock(ID, "wrong"), Unlock::Invalid);
        assert_eq!(app.unlock(ID, "secret"), Unlock::Loaded);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_crash_marker_refuses_background_loads_until_the_book_is_opened() {
        const A: &str = "6f0d6a6e-0000-4000-8000-0000000000e1";
        const B: &str = "6f0d6a6e-0000-4000-8000-0000000000e2";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-crashmarker-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        for id in [A, B] {
            let c = serde_json::json!({"fileType": "epub", "formatVersion": 1, "pageCount": 1, "pages": ["p"], "redirectionPageMap": [0]});
            std::fs::write(dir.join(format!("{id}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
            std::fs::write(dir.join(format!("{id}.metadata")), br#"{"visibleName":"b","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
            std::fs::write(dir.join(format!("{id}.pdf")), crate::pdf::tests::square_pdf()).unwrap();
            std::fs::write(dir.join(format!("{id}.pdf.temp")), b"").unwrap();
        }
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let (ma, mb) = (dir.join(format!("{A}.pdf.temp")), dir.join(format!("{B}.pdf.temp")));
        use crate::docload::{LoadErrorType, load_error};

        let e = crate::thumbs::generate(&crate::scene::Doc::open(&dir, A), 0).unwrap_err().to_string();
        assert!(e.starts_with("no document renderer!"), "{e}");
        assert!(!dir.join(format!("{A}.thumbnails")).exists());
        assert!(ma.exists());
        assert_eq!(load_error(&dir, A), Some(LoadErrorType::PotentiallyUnstable));
        let ea = app.entries.iter().find(|e| e.id == A).unwrap().clone();
        assert!(app.library.covers.borrow().load_error(&ea).is_some());
        let req = ExportReq { id: A.into(), name: "b".into(), dir: dir.clone(), format: crate::export::Format::Pdf, target: dir.join("out.pdf"), pages: Vec::new(), password: None, keep: false, held: Default::default() };
        let e = req.run(&mut |_| true).unwrap_err().to_string();
        assert!(e.starts_with("Failed to get document renderer while exporting.."), "{e}");
        app.open_document(&ctx, A, None);
        assert!(app.document.is_some(), "PotentiallyUnstable opens");
        assert!(app.dialog.is_none());
        assert!(!ma.exists());
        assert_eq!(load_error(&dir, A), None);
        assert!(app.library.covers.borrow().load_error(&ea).is_none());

        app.release_document();
        app.document = None;
        app.open_document(&ctx, B, None);
        assert!(app.document.is_none());
        assert_eq!(app.dialog, Some(Dialog::UnableToView(LoadErrorType::PotentiallyUnstable)));
        assert_eq!(LoadErrorType::PotentiallyUnstable.description(), "Something seems to be wrong. Please try to restart.");
        assert!(!mb.exists());
        assert_eq!(load_error(&dir, B), None);
        app.dialog = None;
        app.open_document(&ctx, B, None);
        assert!(app.document.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An EPUB whose renderer fails to initialize gets load error 15: thumbnails and export are
    /// refused, the tile shows "Unable to view", and every open shows unableToViewDialog with
    /// error 15's description without opening (requestOpenDocument, main.qml:147-156).
    #[test]
    fn a_failed_initialize_is_error_15_and_keeps_the_book_closed() {
        const C: &str = "6f0d6a6e-0000-4000-8000-0000000000e3";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-error15-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let c = serde_json::json!({"fileType": "epub", "formatVersion": 1, "pageCount": 1, "pages": ["p"], "redirectionPageMap": [0]});
        std::fs::write(dir.join(format!("{C}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{C}.metadata")), br#"{"visibleName":"c","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        // Not a book: the EPubRenderer's initialize fails.
        std::fs::write(dir.join(format!("{C}.epub")), b"not a zip").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        use crate::docload::{LoadErrorType, load_error};

        let e = crate::thumbs::generate(&crate::scene::Doc::open(&dir, C), 0).unwrap_err().to_string();
        assert!(e.starts_with("no document renderer!"), "{e}");
        assert_eq!(load_error(&dir, C), Some(LoadErrorType::Unspecified));
        let ec = app.entries.iter().find(|e| e.id == C).unwrap().clone();
        assert!(app.library.covers.borrow().load_error(&ec).is_some());
        let req = ExportReq { id: C.into(), name: "c".into(), dir: dir.clone(), format: crate::export::Format::Pdf, target: dir.join("out.pdf"), pages: Vec::new(), password: None, keep: false, held: Default::default() };
        assert!(req.run(&mut |_| true).unwrap_err().to_string().starts_with("Failed to get document renderer while exporting.."));
        for _ in 0..2 {
            app.open_document(&ctx, C, None);
            assert!(app.document.is_none());
            assert_eq!(app.dialog, Some(Dialog::UnableToView(LoadErrorType::Unspecified)));
            assert_eq!(LoadErrorType::Unspecified.description(), "Something seems to be wrong. Please try to restart.");
            app.dialog = None;
        }
        assert_eq!(load_error(&dir, C), Some(LoadErrorType::Unspecified));
        assert!(!dir.join(format!("{C}.pdf.temp")).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A book whose renderer has to initialize opens at once and initializes on the view's
    /// thread, loading meanwhile; when that first load fails, the view goes and
    /// unableToViewDialog shows its error, as when the load fails before the view opens.
    #[test]
    fn a_book_initializes_off_the_ui_thread() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e4";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-initthread-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let c = serde_json::json!({"fileType": "epub", "formatVersion": 1, "pageCount": 1, "pages": ["p"], "redirectionPageMap": [0]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.epub")), b"not a zip").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        assert!(crate::docload::initializes(&dir, D, crate::library::FileType::Ebook, crate::docload::LoadType::NotIfPreviouslyFailed));
        app.open_document(&ctx, D, None);
        assert!(app.document.is_some());
        assert!(app.dialog.is_none());
        let t0 = std::time::Instant::now();
        while app.document.as_ref().is_some_and(|d| d.initializing()) {
            assert!(app.document.as_ref().unwrap().is_loading());
            assert!(t0.elapsed() < std::time::Duration::from_secs(30));
            std::thread::yield_now();
        }
        app.document_timers(&ctx, 0.0);
        assert!(app.document.is_none());
        assert_eq!(app.dialog, Some(Dialog::UnableToView(crate::docload::LoadErrorType::Unspecified)));
        assert!(!dir.join(format!("{D}.pdf.temp")).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// documentAccepted (the file dialog and "open with") imports with `source`
    /// "com.remarkable.windows" and no format check; a drop (importFromUrls) passes no options.
    /// "Open with" files go to My files, the dialog's to the current folder.
    #[test]
    fn document_accepted_sets_the_windows_source() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("rmclient-accepted-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let f = edit::create_collection(&dir, "", "In").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_open_with(base.clone());
        app.library.navigate_to(&f);
        for n in ["picked", "dropped", "opened"] {
            std::fs::write(base.join(format!("{n}.pdf")), crate::pdf::tests::square_pdf()).unwrap();
        }
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        let meta = |app: &App, name: &str| {
            let e = app.entries.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("{name} imported"));
            let m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{}.metadata", e.id))).unwrap()).unwrap();
            (m["source"].as_str().unwrap().to_owned(), m["parent"].as_str().unwrap().to_owned())
        };
        app.library.selection = vec![f.clone()];
        *app.picked.lock().unwrap() = Some(vec![base.join("picked.pdf"), base.join("a.txt")]);
        app.import(vec![base.join("dropped.pdf")]);
        std::fs::write(base.join(crate::openwith::FILE_IMPORTED), format!("{};", base.join("opened.pdf").display())).unwrap();
        app.take_imports(&ctx, 0.0);
        app.poll_imports(&ctx, 0.0, true);
        assert_eq!(meta(&app, "picked"), (edit::SOURCE_WINDOWS.to_owned(), f.clone()));
        assert!(app.library.selection.is_empty(), "the dialog's accept clears the selection");
        assert_eq!(meta(&app, "dropped"), (String::new(), f.clone()));
        assert_eq!(meta(&app, "opened"), (edit::SOURCE_WINDOWS.to_owned(), String::new()));
        assert_eq!(std::fs::read_to_string(base.join(crate::openwith::FILE_IMPORTED)).unwrap(), "");
        assert_eq!(app.entries.len(), 4, "the .txt has no renderer and adds nothing");
        std::fs::remove_dir_all(&base).ok();
    }

    /// The worker's deferred thumbnails (DocumentWorker +0x6f8): an added page joins the set,
    /// a page request flushes it first and synchronously, and a document that was only viewed
    /// has nothing to flush at close.
    #[test]
    fn opening_the_page_overview_completes_deferred_work() {
        // PageOverview onActivated (DocumentView.qml:755): requestDeferredCompleted.
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-overview-flush-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Blank\n").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
        app.page_add(&ctx);
        let d = app.document.as_ref().unwrap();
        let new = d.doc.pages[1].0.clone();
        let thumb = dir.join(format!("{D}.thumbnails")).join(format!("{new}.png"));
        let rm = dir.join(D).join(format!("{new}.rm"));
        assert!(!thumb.exists() && !rm.exists() && d.overview.is_none());
        app.open_page_overview();
        let d = app.document.as_ref().unwrap();
        assert!(d.overview.is_some());
        assert!(thumb.exists() && rm.exists(), "drawn and stored on opening");
        assert!(d.deferred.is_empty() && d.stores.is_empty() && d.doc.pending.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn page_edits_flush_deferred_thumbnails() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000d0";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-deferred-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 2, "pages": ["A", "B"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Blank\nBlank\n").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        let d = app.document.as_mut().expect("opened");
        assert!(d.deferred.is_empty(), "viewing defers nothing, so close draws no thumbnail");
        d.overview = Some(overview::PageOverview::open(0));
        app.page_add(&ctx);
        let d = app.document.as_ref().unwrap();
        assert_eq!(d.doc.pages.len(), 3);
        let new = d.doc.pages[2].0.clone();
        assert_eq!(d.deferred, [new.clone()]);
        assert!(d.deferred_at.is_some());
        let thumb = dir.join(format!("{D}.thumbnails")).join(format!("{new}.png"));
        assert!(!thumb.exists(), "deferred, not drawn yet");
        // The scene is held for the store set: the add's own store lists the page without a file.
        let rm = dir.join(D).join(format!("{new}.rm"));
        assert!(!rm.exists());
        assert!(d.doc.pending.contains_key(&new) && d.stores == [new.clone()]);
        assert_eq!(d.stores_due, Some(10.0), "XOCHITL_STORE_TIMEOUT's default");
        // The add went to the new page and closed the overview; open it again to delete.
        app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
        app.page_delete(vec![0]);
        assert_eq!(app.document.as_ref().unwrap().doc.pages.len(), 2, "deleted");
        assert!(thumb.exists(), "the delete request completed the deferred thumbnail first");
        assert!(rm.exists(), "and the deferred store");
        let d = app.document.as_ref().unwrap();
        assert!(d.deferred.is_empty() && d.stores.is_empty() && d.doc.pending.is_empty());
        // The store while open arms DocumentLockManager's 180 s timer, not an upload.
        assert_eq!(d.lock_due, Some(180.0));
        assert_eq!(d.lock_pending.get(&new), Some(&(std::fs::metadata(&rm).unwrap().len())));
        // Each deferral restarts the one timer (FUN_1405701a0); a page joins the set once.
        // modified(true) stops the lock manager's timer (FUN_1406d2b10).
        app.defer_page(0, 5.0);
        assert_eq!(app.document.as_ref().unwrap().lock_due, None);
        app.defer_page(1, 20.0);
        app.defer_page(0, 25.0);
        let d = app.document.as_ref().unwrap();
        assert_eq!(d.deferred, [d.doc.pages[0].0.clone(), d.doc.pages[1].0.clone()]);
        assert_eq!(d.deferred_at, Some(25.0));
        // The store set: 10 s after each restart, 3 s once its first deferral is over 60 s old.
        assert_eq!(d.stores_due, Some(35.0));
        app.defer_page(0, 66.0);
        assert_eq!(app.document.as_ref().unwrap().stores_due, Some(69.0));
        // Its timer firing stores nothing that is not held in memory (not dirty).
        app.document_timers(&ctx, 70.0);
        let d = app.document.as_ref().unwrap();
        assert!(d.stores.is_empty() && d.stores_due.is_none() && d.stores_first.is_none());
        assert_eq!(d.lock_due, None, "no store, no restart");
        // A held scene stored by the timer; then the lock manager's timeout fires.
        app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
        app.page_add(&ctx);
        let p = app.document.as_ref().unwrap().doc.pages[2].0.clone();
        app.document_timers(&ctx, 100.0);
        assert!(dir.join(D).join(format!("{p}.rm")).exists());
        assert_eq!(app.document.as_ref().unwrap().lock_due, Some(280.0));
        app.document_timers(&ctx, 280.0);
        assert_eq!(app.document.as_ref().unwrap().lock_due, None);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// LibraryHelpers' toasts after trash, restore and permanent delete edits.
    #[test]
    fn library_edits_raise_the_app_notifications() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let base = std::env::temp_dir().join(format!("rmclient-notify-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let a = edit::create_collection(&dir, "", "Alpha").unwrap();
        let b = edit::create_collection(&dir, "", "Beta").unwrap();
        let c = edit::create_collection(&dir, "", "Gamma").unwrap();
        edit::create_collection(&dir, &c, "Inside").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let text = |app: &App| app.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        app.edit("moveEntriesToTrash", |d, _| edit::trash(d, std::slice::from_ref(&a)));
        assert_eq!(text(&app), "\"Alpha\" was moved to Trash");
        app.edit("moveEntriesToTrash", |d, _| edit::trash(d, &[b.clone(), c.clone()]));
        assert_eq!(text(&app), "2 items were moved to Trash");
        app.edit("restoreEntriesFromTrash", |d, _| edit::restore(d, std::slice::from_ref(&a)));
        assert_eq!(text(&app), "\"Alpha\" was restored to My files");
        app.edit("deleteEntries", |d, all| edit::delete(d, all, std::slice::from_ref(&b)).map(|_| ()));
        assert_eq!(text(&app), "1 item(s) were deleted");
        app.edit("deleteEntries", |d, all| edit::delete(d, all, std::slice::from_ref(&c)).map(|_| ()));
        assert_eq!(text(&app), "3 item(s) were deleted", "one signal per entry, folder contents included, within the popup timeout");
        std::fs::remove_dir_all(&base).ok();
    }

    /// importFromUrls from the picker or a drop: an .rmdoc lands in the current folder, a PDF
    /// fails with only a log line (not built yet), an unsupported file is skipped.
    #[test]
    fn export_png_and_svg_into_a_new_folder() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let base = std::env::temp_dir().join(format!("rmclient-export-ui-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"Notes v1.2","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"notebook","formatVersion":1,"pages":["p1","p2"]}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Lines_v2.rm"), dir.join(id).join("p1.rm")).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        for (f, ext) in [(crate::export::Format::Png, "png"), (crate::export::Format::Svg, "svg")] {
            app.export_ids = vec![id.into()];
            app.export_documents(f, &out);
            app.finish_exports();
            assert!(app.toast.as_ref().unwrap().0.starts_with("Finished exporting 'Notes v1.2' to '"), "{:?}", app.toast);
            // The folder is validUniqueFilePath(folder, name, ""): the second gets " (1)".
            let folder = if ext == "png" { out.join("Notes v1_2") } else { out.join("Notes v1_2 (1)") };
            for n in [1, 2] {
                assert!(folder.join(format!("Notes v1_2 - page {n}.{ext}")).is_file(), "{folder:?} page {n}");
            }
        }
        // PDF into a folder: <name>.pdf there.
        app.export_ids = vec![id.into()];
        app.export_documents(crate::export::Format::Pdf, &out);
        app.finish_exports();
        assert!(app.toast.as_ref().unwrap().0.starts_with("Finished exporting"), "{:?}", app.toast);
        assert!(std::fs::read(out.join("Notes v1_2.pdf")).unwrap().starts_with(b"%PDF"));
        // A document that cannot load reports the app's failure text.
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"pdf","formatVersion":1,"pages":["p1"]}"#).unwrap();
        app.export_ids = vec![id.into()];
        app.export_documents(crate::export::Format::Pdf, &out);
        app.finish_exports();
        assert_eq!(app.toast.as_ref().unwrap().0, "Unable to export Notes v1.2 as PDF");
        std::fs::remove_dir_all(&base).ok();
    }

    /// Exporting the open document renders the view's held scenes, as the worker does: a page
    /// added in the last 10 s, not on disk yet, exports with what it holds.
    #[test]
    fn export_of_the_open_document_reads_held_scenes() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("rmclient-export-held-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"N","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"notebook","formatVersion":1,"pages":["p1","p2"]}"#).unwrap();
        let lines = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Lines_v2.rm")).unwrap();
        std::fs::write(dir.join(id).join("p1.rm"), &lines).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let export = |app: &mut App, folder: &str| -> (String, String) {
            app.export_ids = vec![id.into()];
            app.export_documents(crate::export::Format::Svg, &out);
            app.finish_exports();
            let f = out.join(folder);
            (std::fs::read_to_string(f.join("N - page 1.svg")).unwrap(), std::fs::read_to_string(f.join("N - page 2.svg")).unwrap())
        };
        let (p1, p2) = export(&mut app, "N");
        assert_ne!(p1, p2, "page 2 has no file");
        app.open_document(&ctx, id, None);
        app.document.as_mut().unwrap().doc.pending.insert("p2".into(), lines.clone());
        let (p1, p2) = export(&mut app, "N (1)");
        assert_eq!(p1, p2, "page 2 exports the held scene");
        std::fs::remove_dir_all(&base).ok();
    }

    /// The page overview's Tag and TagFilter (main.md 11.1): the filter narrows the grid and
    /// Select all, Tag opens the popup on the selected pages, and its accept writes setPageTags
    /// (and setEntryTags for the library selection, DocumentSelection) and clears the pages.
    #[test]
    fn the_page_overview_tags_pages_and_filters_them() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e7";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-ovtags-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 3, "pages": ["A", "B", "C"],
            "pageTags": [{"name": "Work", "pageId": "B", "timestamp": 5}, {"name": "Old", "pageId": "C", "timestamp": 2}]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Blank\nBlank\nBlank\n").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx))));
        app.open_document(&ctx, D, None);
        app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
        let tags = app.overview_tags();
        assert_eq!(tags.labels, ["Work", "Old"], "newest first");
        assert_eq!(tags.per_page, [vec![], vec!["Work".to_string()], vec!["Old".to_string()]]);
        fn ov(app: &mut App) -> &mut overview::PageOverview {
            app.document.as_mut().unwrap().overview.as_mut().unwrap()
        }
        // Select all takes the filtered model only.
        ov(&mut app).tag_filter.select_tags(&["Work".into()]);
        app.run(&ctx, A::SelectAll);
        assert_eq!(ov(&mut app).selection, [1]);
        // Tag needs canEditDocuments.
        app.run(&ctx, A::Tag);
        assert!(app.dialog.is_none(), "canEditDocuments is off");
        app.client_edit = true;
        app.run(&ctx, A::Tag);
        assert_eq!(app.dialog, Some(Dialog::PageTags));
        assert_eq!(app.tag_popup.selected, ["Work"], "the page's tags are fully selected");
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let esc = || egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        // Escape cancels and clears the page selection.
        app.tag_popup.toggle("Z");
        frame(&mut app, vec![]);
        frame(&mut app, vec![esc()]);
        assert!(app.dialog.is_none() && ov(&mut app).selection.is_empty());
        std::iter::from_fn(|| krx.try_recv().ok()).count();
        // Accept (a click outside the card): B gets New and keeps Work; the library selection
        // (DocumentSelection) gets the same tags as entry tags.
        ov(&mut app).selection = vec![1];
        app.library.selection = vec![D.to_string()];
        app.run(&ctx, A::Tag);
        app.tag_popup.input = "New".into();
        assert!(app.tag_popup.create(&[]));
        let at = Pos2::new(1250.0, 860.0);
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        frame(&mut app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        assert!(app.dialog.is_none() && ov(&mut app).selection.is_empty());
        assert_eq!(ov(&mut app).tag_filter.selected, ["Work"], "the filter stays");
        let e = app.entries.iter().find(|e| e.id == D).unwrap().clone();
        assert_eq!(crate::library::tags_for_page(&e, 1), ["New", "Work"]);
        assert_eq!(crate::library::tags_for_page(&e, 2), ["Old"]);
        let mut entry_tags: Vec<&str> = e.tags.iter().map(|t| t.0.as_str()).collect();
        entry_tags.sort();
        assert_eq!(entry_tags, ["New", "Work"]);
        assert!(std::iter::from_fn(|| krx.try_recv().ok()).any(|r| r.entries.contains(&D.to_string())), "an entry sync");
        // A filter that matches nothing draws the empty state; the grid has no cards.
        ov(&mut app).tag_filter.select_tags(&["Old".into(), "Work".into()]);
        frame(&mut app, vec![]);
        let tags = app.overview_tags();
        assert!(ov(&mut app).model(3, &tags).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The page overview's missing thumbnail for a page the view holds unstored is drawn from
    /// that scene (missingThumbnailRequested runs on the document's worker), not from disk.
    #[test]
    fn overview_thumbnails_draw_held_scenes() {
        let base = std::env::temp_dir().join(format!("rmclient-covers-held-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"N","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"notebook","formatVersion":1,"pages":["p1","p2"]}"#).unwrap();
        let lines = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Lines_v2.rm")).unwrap();
        std::fs::write(dir.join(id).join("p1.rm"), &lines).unwrap();
        let entry = crate::library::load(&dir).into_iter().find(|e| e.id == id).unwrap();
        let ctx = egui::Context::default();
        let mut covers = covers::Covers::default();
        covers.set_dir(Some(dir.clone()));
        let held = crate::pageedit::Held::from([("p2".to_string(), lines.clone())]);
        let wait = |page: &str| -> Vec<u8> {
            let f = crate::thumbs::folder(&dir, id).join(format!("{page}.png"));
            for _ in 0..500 {
                if let Ok(b) = std::fs::read(&f) {
                    return b;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("no thumbnail for {page}");
        };
        assert!(covers.page_held(&ctx, &entry, 0, &held).is_none());
        assert!(covers.page_held(&ctx, &entry, 1, &held).is_none());
        assert_eq!(wait("p2"), wait("p1"), "p2 drawn from its held scene, which is p1's");
        std::fs::remove_dir_all(&base).ok();
    }

    /// abortExport: the tile stops showing the export at once, the worker stops before its next
    /// page, the result is "Unable to export", and opening is refused while it runs.
    #[test]
    fn an_export_runs_on_a_worker_and_can_be_aborted() {
        let base = std::env::temp_dir().join(format!("rmclient-export-abort-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.metadata")), r#"{"visibleName":"Big","type":"DocumentType","parent":"","lastModified":"1"}"#).unwrap();
        let pages: Vec<String> = (0..40).map(|i| format!("\"p{i}\"")).collect();
        std::fs::write(dir.join(format!("{id}.content")), format!(r#"{{"fileType":"notebook","formatVersion":1,"pages":[{}]}}"#, pages.join(","))).unwrap();
        let mut app = App::new(tokio::sync::mpsc::unbounded_channel().0, std::sync::mpsc::channel().1, SharedFb::default(), true).with_library(dir.clone());
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        // Nothing polls the job here, so it counts as exporting until finish_exports.
        app.export_ids = vec![id.into()];
        app.export_documents(crate::export::Format::Png, &out);
        assert_eq!(app.exports.len(), 1);
        assert!(app.is_exporting(id));
        let ctx = egui::Context::default();
        app.open_document(&ctx, id, None);
        assert!(app.document.is_none());
        assert_eq!(app.toast.as_ref().unwrap().0, "Unable to open document while it is being exported");
        app.abort_export(id);
        assert!(!app.is_exporting(id) && !app.library.exports.contains_key(id));
        app.finish_exports();
        // Pages may finish before the token is seen; either way no checkmark.
        assert!(app.library.export_checks.is_empty(), "a cancelled export shows no checkmark");
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn import_files_into_the_current_folder() {
        use crate::library::edit;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let base = std::env::temp_dir().join(format!("rmclient-import-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let dir = base.join("library");
        let f = edit::create_collection(&dir, "", "In").unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.library.navigate_to(&f);
        let bundle = base.join("Doc.rmdoc");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&bundle).unwrap());
        z.start_file("22222222-2222-4222-8222-222222222222.metadata", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, br#"{"visibleName":"From bundle"}"#).unwrap();
        z.finish().unwrap();
        std::fs::write(base.join("a.pdf"), b"%PDF").unwrap();
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        app.import(vec![bundle, base.join("a.txt"), base.join("a.pdf")]);
        assert!(app.entries.is_empty() || !app.entries.iter().any(|e| e.name == "From bundle"), "the queue runs off the UI thread");
        app.poll_imports(&egui::Context::default(), 0.0, true);
        let e = app.entries.iter().find(|e| e.name == "From bundle").expect("imported");
        assert_eq!(e.parent, f);
        assert_eq!(app.entries.len(), 2, "the .txt and the unreadable PDF add nothing");
        // UX-FIX: a failed import shows a toast naming the file (the app shows nothing).
        assert_eq!(app.toast.take().map(|t| t.0).as_deref(), Some("Unable to import a.pdf"));
        // Export as rM file into a folder: one <name>.rmdoc, never over an existing file.
        let id = app.entries.iter().find(|e| e.name == "From bundle").unwrap().id.clone();
        std::fs::write(dir.join(format!("{id}.content")), b"{}").unwrap();
        app.export_ids = vec![id.clone()];
        app.export_bundles(&base);
        let first = std::fs::read(base.join("From bundle.rmdoc")).unwrap();
        app.toast = None;
        std::fs::write(dir.join(format!("{id}.content")), b"{\"changed\":1}").unwrap();
        app.export_ids = vec![id.clone()];
        app.export_bundles(&base);
        assert_eq!(std::fs::read(base.join("From bundle.rmdoc")).unwrap(), first);
        assert!(base.join("From bundle (1).rmdoc").is_file(), "a taken name gets (1)");
        assert!(app.toast.is_none());

        // Two copies pasted at once of documents with the same name get distinct names.
        std::fs::remove_file(base.join("From bundle (1).rmdoc")).unwrap();
        let twin = crate::library::edit::import_rmdoc(&dir, &base.join("From bundle.rmdoc"), &f).unwrap();
        app.entries = crate::library::load(&dir);
        app.library.selection = vec![id.clone(), twin];
        app.run(&egui::Context::default(), A::Copy);
        app.run(&egui::Context::default(), A::Paste);
        let mut copies: Vec<&str> = app.entries.iter().filter(|e| e.name.starts_with("From bundle copy")).map(|e| e.name.as_str()).collect();
        copies.sort();
        assert_eq!(copies, ["From bundle copy", "From bundle copy 2"]);

        // A file dropped on the window imports into the current folder.
        #[derive(Debug)]
        struct Dropped(std::path::PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                std::fs::read(&self.0).map_err(|e| e.to_string())
            }
        }
        app.logged_in = true;
        let before = app.entries.len();
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))),
            dropped_files: vec![std::sync::Arc::new(Dropped(base.join("From bundle.rmdoc")))],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest())).textures_delta.clear();
        app.poll_imports(&ctx, 0.0, true);
        assert_eq!(app.entries.len(), before + 1);
        // In the Trash a drop lands in the root (the overlay passes no target).
        app.library.navigate_to(crate::library::TRASH_ID);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0))),
            dropped_files: vec![std::sync::Arc::new(Dropped(base.join("From bundle.rmdoc")))],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest())).textures_delta.clear();
        app.poll_imports(&ctx, 0.0, true);
        assert_eq!(app.entries.len(), before + 2);
        assert!(app.entries.iter().filter(|e| e.name.starts_with("From bundle") && e.parent.is_empty()).count() >= 1, "into the root");
        std::fs::remove_dir_all(&base).ok();
    }

    /// One library-screen frame at `time` with `events`; returns every text drawn with its rect.
    fn settings_frame(app: &mut App, ctx: &egui::Context, time: f64, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput { time: Some(time), events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1200.0, 900.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let c = app.ctx();
            app.library_screen(ui, &c);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for c in out.shapes {
            if let egui::epaint::Shape::Text(t) = c.shape {
                texts.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2())));
            }
        }
        texts
    }

    /// Clicks the text `label` drawn by the settings page at `time` (press, then release).
    fn click_setting(app: &mut App, ctx: &egui::Context, time: f64, label: &str) {
        let texts = settings_frame(app, ctx, time, vec![]);
        let at = texts.iter().find(|t| t.0 == label).unwrap_or_else(|| panic!("{label} not drawn: {texts:?}")).1.center();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        settings_frame(app, ctx, time + 0.01, vec![egui::Event::PointerMoved(at), button(true)]);
        settings_frame(app, ctx, time + 0.02, vec![button(false)]);
    }

    /// HwcLanguagePicker: a click stores `HandwritingConversion/Language` (dropping the legacy
    /// key) and the conversion uses it; the page hides 500 ms later. A new App reads it back.
    #[test]
    fn the_handwriting_language_is_stored_and_read_back() {
        let mut st = crate::store::load_settings();
        st.language_hwr = Some("de_DE".into());
        crate::store::save_settings(&st).unwrap();
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let mut app = App::new(tx, rx, SharedFb::default(), true);
        assert_eq!(app.hwc_language, "de_DE", "LanguageHWR is read first");
        app.settings.show();
        let general = settings_frame(&mut app, &ctx, 1.0, vec![]);
        assert!(general.iter().any(|t| t.0 == "Handwriting conversion") && general.iter().any(|t| t.0 == "German (DE)"), "{general:?}");
        app.settings.stack.push(sheets::Page::Handwriting);
        click_setting(&mut app, &ctx, 2.0, "French (FR)");
        assert_eq!(app.hwc_language, "fr_FR");
        let st = crate::store::load_settings();
        assert_eq!((st.language_hwr.as_deref(), st.hwc_language.as_deref()), (None, Some("fr_FR")));
        settings_frame(&mut app, &ctx, 2.3, vec![]);
        assert_eq!(app.settings.stack.len(), 2, "still up before 500 ms");
        settings_frame(&mut app, &ctx, 2.6, vec![]);
        assert_eq!(app.settings.stack, vec![sheets::Page::General], "hidden after 500 ms");
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        assert_eq!(App::new(tx, rx, SharedFb::default(), true).hwc_language, "fr_FR");
    }

    /// LanguagePicker: the four codes in the app's order; a click checks the language, the
    /// page hides 300 ms later and only then applies it, which stores `LanguageCode` and
    /// retranslates at once. A language whose translation does not load changes nothing.
    #[test]
    fn the_language_page_switches_and_stores_the_language() {
        use crate::i18n::tests::{qm, translations};
        let (_t, dirs) = translations(&[
            ("en", qm(&[])),
            ("de", qm(&[("GeneralSettings", "Language", "", &[Some("Sprache")]), ("LanguagePicker", "Language", "", &[Some("Sprache")])])),
        ]);
        crate::i18n::start(None, "C", &dirs);
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_translations(dirs);
        app.settings.show();
        let general = settings_frame(&mut app, &ctx, 1.0, vec![]);
        let row = general.iter().position(|t| t.0 == "Language").unwrap_or_else(|| panic!("{general:?}"));
        assert_eq!(general[row + 1].0, "English", "the row's status is the display name");
        app.settings.stack.push(sheets::Page::Language);
        let page = settings_frame(&mut app, &ctx, 1.1, vec![]);
        let names: Vec<&str> = page.iter().map(|t| t.0.as_str()).filter(|t| ["English", "Deutsch", "Fran\u{e7}ais", "Espa\u{f1}ol"].contains(t)).collect();
        assert_eq!(names, ["English", "Deutsch", "Fran\u{e7}ais", "Espa\u{f1}ol"]);
        // No reMarkable_fr.qm: nothing changes, nothing is stored.
        click_setting(&mut app, &ctx, 2.0, "Fran\u{e7}ais");
        settings_frame(&mut app, &ctx, 2.4, vec![]);
        assert_eq!(app.settings.stack, vec![sheets::Page::General]);
        settings_frame(&mut app, &ctx, 2.5, vec![]);
        assert_eq!((crate::i18n::language_code().as_str(), crate::store::load_settings().language_code), ("en", None));
        app.settings.stack.push(sheets::Page::Language);
        click_setting(&mut app, &ctx, 3.0, "Deutsch");
        assert_eq!(crate::i18n::language_code(), "en", "pending until the page closes");
        settings_frame(&mut app, &ctx, 3.2, vec![]);
        assert_eq!(app.settings.stack.len(), 2, "still up before 300 ms");
        settings_frame(&mut app, &ctx, 3.35, vec![]);
        let general = settings_frame(&mut app, &ctx, 3.4, vec![]);
        assert_eq!(crate::i18n::language_code(), "de");
        assert_eq!(crate::store::load_settings().language_code.as_deref(), Some("de"));
        let row = general.iter().position(|t| t.0 == "Sprache").unwrap_or_else(|| panic!("retranslated: {general:?}"));
        assert_eq!(general[row + 1].0, "Deutsch");
        // Back before the timer applies it too (onClosed).
        app.settings.stack.push(sheets::Page::Language);
        click_setting(&mut app, &ctx, 4.0, "English");
        app.settings.hide();
        settings_frame(&mut app, &ctx, 4.05, vec![]);
        assert_eq!(crate::store::load_settings().language_code.as_deref(), Some("en"));
    }

    /// whatsNewDialog: shown at start with Get started when the JSON asks and the version is
    /// unread; Get started stores the version, so the next start does not show it; Escape
    /// hides without storing.
    #[test]
    fn whats_new_shows_once_per_version() {
        let res = std::env::temp_dir().join(format!("rmclient-whatsnew-app-{}", std::process::id()));
        std::fs::create_dir_all(res.join("misc")).unwrap();
        std::fs::write(res.join(whatsnew::JSON_PATH), r#"{"version": "7.5", "showFirstTime": true, "list": ["<b>New</b> thing"]}"#).unwrap();
        let app = || {
            let (tx, _) = tokio::sync::mpsc::unbounded_channel();
            let (_, rx) = std::sync::mpsc::channel();
            App::new(tx, rx, SharedFb::default(), true).with_whats_new(Some(&res))
        };
        let ctx = egui::Context::default();
        let frame = |app: &mut App, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput { time: Some(time), events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1200.0, 900.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.dialogs(ui));
            out.textures_delta.clear();
            out.shapes.into_iter().filter_map(|c| match c.shape {
                egui::epaint::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let mut a = app();
        assert_eq!(a.dialog, Some(Dialog::WhatsNew));
        let texts = frame(&mut a, 1.0, vec![]);
        assert!(texts.iter().any(|t| t.0 == "Update 7.5") && texts.iter().any(|t| t.0 == "New thing"), "{texts:?}");
        // Escape: hidden, not stored, so it shows again.
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(&mut a, 1.1, vec![esc]);
        assert_eq!((a.dialog, crate::store::load_settings().whats_new_version_read), (None, None));
        let mut a = app();
        assert_eq!(a.dialog, Some(Dialog::WhatsNew));
        let texts = frame(&mut a, 2.0, vec![]);
        let at = texts.iter().find(|t| t.0 == "Get started").unwrap_or_else(|| panic!("{texts:?}")).1.center();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut a, 2.1, vec![egui::Event::PointerMoved(at), button(true)]);
        frame(&mut a, 2.2, vec![button(false)]);
        assert_eq!((a.dialog, crate::store::load_settings().whats_new_version_read.as_deref()), (None, Some("7.5")));
        assert_eq!(app().dialog, None, "read: no automatic show");
        // From the menu it still opens, without Get started.
        let mut a = app();
        a.run(&ctx, A::WhatsNew);
        let texts = frame(&mut a, 3.0, vec![]);
        assert!(texts.iter().any(|t| t.0 == "Update 7.5") && !texts.iter().any(|t| t.0 == "Get started"), "{texts:?}");
        std::fs::remove_dir_all(&res).ok();
    }

    /// Logout with an open document: Log out hides the view first (its stores land and its
    /// upload is asked, as Close does); accepting shows the cover and sends nothing for
    /// 150 ms; then step 1 completes the open document's pending stores before the logout
    /// request goes; LoggedOut drops the cover.
    #[test]
    fn logout_hides_the_document_and_completes_its_writes_first() {
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_auth_tx, auth_rx) = std::sync::mpsc::channel();
        let (ktx, mut krx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-logout-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone()).with_sync_kick(Arc::new(Mutex::new(Some(ktx)))).with_auth(req_tx, auth_rx);
        app.email = "a@b.c".into();
        let rm = |p: &str| dir.join(D).join(format!("{p}.rm"));
        let add = |app: &mut App| {
            app.document.as_mut().unwrap().overview = Some(overview::PageOverview::open(0));
            app.page_add(&ctx);
            app.document.as_ref().unwrap().doc.pages.last().unwrap().0.clone()
        };
        app.open_document(&ctx, D, None);
        let p1 = add(&mut app);
        while krx.try_recv().is_ok() {}
        assert!(!rm(&p1).exists(), "held, not stored yet");
        app.run(&ctx, A::SignOut);
        assert!(app.document.is_none() && rm(&p1).exists(), "signOutAction hid the view, which stored the page");
        assert_eq!(krx.try_recv().map(|r| r.entries).ok(), Some(vec![D.to_string()]), "the hide's upload request");
        assert_eq!(app.dialog, Some(Dialog::LogoutConfirm));
        // A document open when the logout runs (not through signOutAction).
        app.open_document(&ctx, D, None);
        let p2 = add(&mut app);
        assert!(!rm(&p2).exists());
        let frame = |app: &mut App, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput { time: Some(time), events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1200.0, 900.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.dialogs(ui));
            out.textures_delta.clear();
            out.shapes.into_iter().filter_map(|c| match c.shape {
                egui::epaint::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let texts = frame(&mut app, 5.0, vec![]);
        assert!(texts.iter().any(|t| t.0 == "Logging out a@b.c will remove all documents from this app."), "{texts:?}");
        let at = texts.iter().find(|t| t.0 == "Log out").unwrap_or_else(|| panic!("{texts:?}")).1.center();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut app, 5.01, vec![egui::Event::PointerMoved(at), button(true)]);
        frame(&mut app, 5.02, vec![button(false)]);
        assert!(app.dialog.is_none() && app.logout_cover, "accepted: the cover is up");
        app.wizard.page = login::Page::MissingDevice;
        app.logout_timer(&ctx, 5.1);
        assert!(req_rx.try_recv().is_err(), "nothing before 150 ms");
        assert!(!rm(&p2).exists());
        app.logout_timer(&ctx, 5.2);
        assert!(matches!(req_rx.try_recv(), Ok(Request::Logout)), "PlatformApp.logout after 150 ms");
        assert!(rm(&p2).exists(), "step 1 stored the open document's page before the request");
        assert!(app.document.as_ref().unwrap().doc.pending.is_empty() && app.document.as_ref().unwrap().stores.is_empty());
        assert_eq!(app.wizard.page, login::Page::Intro);
        assert!(app.logout_cover, "up until loggedInChanged");
        app.auth_event(&ctx, AuthEvent::LoggedOut);
        assert!(!app.logout_cover);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// RecoveryPopup ignores Escape, so the Recovery page under it must stay.
    #[test]
    fn escape_under_the_recovery_popup_keeps_the_page() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let mut app = App::new(tx, rx, SharedFb::default(), true);
        app.settings.stack = vec![sheets::Page::General, sheets::Page::Recovery];
        let escape = || {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
            input
        };
        app.recovery.visible = true;
        ctx.run_ui(escape(), |ui| {
            let c = app.ctx();
            app.library_screen(ui, &c);
        }).textures_delta.clear();
        assert_eq!(app.settings.stack.len(), 2, "popup up: Escape ignored");
        app.recovery.visible = false;
        ctx.run_ui(escape(), |ui| {
            let c = app.ctx();
            app.library_screen(ui, &c);
        }).textures_delta.clear();
        assert_eq!(app.settings.stack.len(), 1, "no popup: Escape pops the page");
    }

    #[test]
    fn wizard_and_settings_switch_actions_off() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx, rx, SharedFb::default(), false);
        assert!(!app.ctx().active, "login wizard up");
        app.logged_in = true;
        assert!(app.ctx().active);
        app.settings.show();
        assert!(!app.ctx().active, "settings open");
    }

    /// The document view's search, driven by keys: Ctrl+F shows the bar and hides the tools,
    /// typing searches the page (Page only), the page keys stay with the field while it has the
    /// focus, Escape hides the bar and the highlights, Ctrl+F toggles.
    #[test]
    fn the_document_views_search_bar_finds_and_highlights() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000e5";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-viewsearch-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let page = |id: &str, v: &str| serde_json::json!({"id": id, "idx": {"timestamp": "1:2", "value": v}, "redir": {"timestamp": "1:2", "value": 0}});
        let c = serde_json::json!({"fileType": "pdf", "formatVersion": 2, "pageCount": 2, "cPages": {"pages": [page("p", "ba"), page("q", "bb")]}});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pdf")), crate::pdf::tests::text_pdf("")).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        };
        let key = |key: egui::Key, modifiers: egui::Modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let d = |app: &App| app.document.as_ref().unwrap().search.visible;
        frame(&mut app, vec![]);
        frame(&mut app, vec![key(egui::Key::F, egui::Modifiers::COMMAND)]);
        assert!(d(&app), "Ctrl+F shows the bar");
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("world".into())]);
        for _ in 0..50 {
            if !app.document.as_ref().unwrap().search.ctl.running {
                break;
            }
            frame(&mut app, vec![]);
        }
        let v = app.document.as_ref().unwrap();
        assert_eq!((v.search.text.as_str(), v.search.label()), ("world", "1 / 1".to_string()));
        assert_eq!((v.search.ctl.filtered.len(), v.search.ctl.filtered_index), (1, 0));
        assert!(!v.search.ctl.filtered[0].rects.is_empty());
        // The field has the focus: the arrows do not turn the page.
        frame(&mut app, vec![key(egui::Key::ArrowRight, egui::Modifiers::NONE)]);
        assert_eq!(app.document.as_ref().unwrap().current, 0);
        // Escape hides the bar (it does not close the document), and the highlights go.
        frame(&mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        let v = app.document.as_ref().expect("still open");
        assert!(!v.search.visible && v.search.ctl.filtered.is_empty() && v.search.text.is_empty());
        // Ctrl+F twice: shown, then hidden.
        frame(&mut app, vec![key(egui::Key::F, egui::Modifiers::COMMAND)]);
        assert!(d(&app));
        frame(&mut app, vec![key(egui::Key::F, egui::Modifiers::COMMAND)]);
        assert!(!d(&app));
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A tablet page whose SceneInfo gives only paperSize (field 5), with strokes and no root
    /// text, written for the cursor tests.
    fn inked_page(paper: (u32, u32), ys: &[f32]) -> Vec<u8> {
        use crate::lines::{self, Id, ItemValue, Sub};
        let me = [9u8; 16];
        let mut s = crate::sceneedit::PageScene::load(&crate::pageedit::blank_page_layout(&me, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1), &me).unwrap();
        let layer = s.current_layer().unwrap();
        for &y in ys {
            let n = crate::sceneedit::Node {
                id: Id::default(),
                left: Id::default(),
                right: Id::default(),
                deleted: 0,
                value: Some(Sub {
                    v: ItemValue::Line(lines::Line {
                        tool: Some(15),
                        color: Some(0),
                        thickness_scale: Some(2.0),
                        starting_length: Some(0.0),
                        points: Some(Sub {
                            v: lines::Points::V2(vec![
                                lines::Point { x: -300.0, y, speed: 0, width: 8, direction: 0, pressure: 100 },
                                lines::Point { x: 300.0, y: y + 20.0, speed: 0, width: 8, direction: 0, pressure: 100 },
                            ]),
                            extra: vec![],
                        }),
                        last_change_id: Some(Id { author: 0, counter: 1 }),
                        move_id: None,
                        argb: None,
                        source_id: None,
                    }),
                    extra: vec![],
                }),
                extra: vec![],
                tag: lines::tag::LINE_ITEM,
                version: 2,
                min_version: 2,
                image: None,
            };
            s.append(layer, n);
        }
        let mut f = lines::File::read(&s.write()).unwrap();
        for b in &mut f.blocks {
            if let lines::BlockBody::SceneInfo(i) = &mut b.body {
                i.paper_size = Some(Sub { v: [paper.0, paper.1], extra: vec![] });
                i.paper_size_f = None;
                i.lww_paper_size_f = None;
                i.preferred_layout = None;
                i.extended_content_rect = None;
            }
        }
        f.write()
    }

    /// The screen rects of the black caret shapes a frame paints, each cut to its clip rect;
    /// empty when the caret is clipped away or blinked off.
    fn carets(fo: &egui::FullOutput) -> Vec<egui::Rect> {
        fo.shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Rect(r) if r.fill == egui::Color32::BLACK => Some(r.rect.intersect(cs.clip_rect)),
                _ => None,
            })
            // Caret-thin only: the format bar's inverted buttons are black-filled too.
            .filter(|r| r.width() > 0.0 && r.width() < 8.0 && r.height() > 0.0)
            .collect()
    }

    /// A one-page notebook in a fresh library dir, the page's .rm given (None: no file).
    fn one_page_doc(name: &str, id: &str, rm: Option<Vec<u8>>) -> (App, std::path::PathBuf) {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let dir = std::env::temp_dir().join(format!("rmclient-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(id)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{id}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{id}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        if let Some(b) = rm {
            std::fs::write(dir.join(id).join("A.rm"), b).unwrap();
        }
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        (app, dir)
    }

    /// An 820 x 1458 page (a Paper Pro Move's paper, field 5 only) with ink and no
    /// preferredLayout: the scene keeps layout 1, so the empty text's box is FUN_1408a55f0's
    /// 936 wide at x -468, past both page edges (-410..410), and the cursor at x -464 is outside
    /// the page. The app draws the cursor into the tiles, which ShadowOverlay masks outside the
    /// page; rmclient's overlay cursor is clipped the same way. Needs the app's fonts.
    #[test]
    fn the_cursor_outside_the_page_is_masked() {
        if crate::text::paragraph_pitch().is_none() {
            return;
        }
        // A Move page holding a 936-wide root text at -468, as an earlier rmclient (and the app)
        // made it there: the text and its cursor run past the page's -410.
        let page = {
            use crate::lines;
            let me = [9u8; 16];
            let wide = crate::pageedit::blank_scene_layout(&me, "Layer 1", (1404.0, 1872.0), 1);
            let mut ed = crate::textedit::Editor::open_page(Some(&wide), true, &me).unwrap();
            assert!(ed.ensure_root());
            let rt = lines::File::read(&ed.write_page().unwrap()).unwrap().blocks.into_iter().find(|b| matches!(b.body, lines::BlockBody::RootText(_))).unwrap();
            let mut f = lines::File::read(&inked_page((820, 1458), &[500.0, 600.0])).unwrap();
            f.blocks.push(rt);
            f.write()
        };
        let (mut app, dir) = one_page_doc("cursor-masked", "6f0d6a6e-0000-4000-8000-0000000000f1", Some(page));
        let ctx = egui::Context::default();
        app.open_document(&ctx, "6f0d6a6e-0000-4000-8000-0000000000f1", None);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        ctx.run_ui(egui::RawInput { screen_rect: screen, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        app.enter_text_mode(0.0);
        let mut fo = ctx.run_ui(egui::RawInput { screen_rect: screen, time: Some(0.05), ..Default::default() }, |ui| app.main_window(ui));
        fo.textures_delta.clear();
        let d = app.document.as_ref().unwrap();
        assert!(d.text.active);
        let (x, _, _) = d.text.cursor_scene().unwrap();
        assert_eq!(x, -464.0, "the wide text's cursor, left of the page's -410");
        let v = d.view.unwrap();
        let left = v.rect.center().x + ((-410.0 - v.center.0) * v.scale) as f32;
        let right = v.rect.center().x + ((410.0 - v.center.0) * v.scale) as f32;
        for r in carets(&fo) {
            assert!(r.min.x >= left - 0.5 && r.max.x <= right + 0.5, "a caret drawn outside the page {left}..{right}: {r:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Steven's path in a new notebook: text mode on, typing, the cursor moved, then the
    /// selection tool and the Text button again. exitEditMode hides the cursor
    /// (setCursorVisible(false)) and keeps its index; focusRootDocument then finds the
    /// controller on the root text and leaves the cursor where it was (FUN_14042c700), and
    /// CursorBlinkManager.start() shows it at once.
    #[test]
    fn text_mode_off_and_on_keeps_the_cursor() {
        // Without the app's fonts (scripts/extract.sh) Ctrl+Home below leaves the cursor at 5
        // (CI, and here with the fonts hidden); why is not traced (ISSUES.md, Downloaded
        // builds), so this runs only with them.
        let Some(_) = crate::text::resources_dir() else { return };
        const D: &str = "6f0d6a6e-0000-4000-8000-0000000000f2";
        let (mut app, dir) = one_page_doc("cursor-reentry", D, None);
        let ctx = egui::Context::default();
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let mut t = 0.0;
        let mut frame = |app: &mut App, events: Vec<egui::Event>| {
            t += 0.05;
            let mut fo = ctx.run_ui(egui::RawInput { screen_rect: screen, events, time: Some(t), ..Default::default() }, |ui| app.main_window(ui));
            fo.textures_delta.clear();
            carets(&fo)
        };
        // Ctrl+Home (Start), which needs no layout.
        let home = egui::Event::Key { key: egui::Key::Home, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        frame(&mut app, vec![egui::Event::Text("Hello".into())]);
        let start = frame(&mut app, vec![home]);
        assert_eq!(app.document.as_ref().unwrap().text.cursor, 0);
        let click = |at: Pos2| {
            [
                vec![egui::Event::PointerMoved(at)],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            ]
        };
        // The header's Selection tool and Text buttons (sixth and seventh from the right).
        let button = |n: f32| 1270.0 - 8.0 - n * 72.0 - 36.0;
        for y in (2..120).step_by(4) {
            for ev in click(Pos2::new(button(5.0), y as f32)) {
                frame(&mut app, ev);
            }
            if app.document.as_ref().unwrap().selection_mode {
                break;
            }
        }
        let d = app.document.as_ref().unwrap();
        assert!(d.selection_mode && !d.text.active);
        for _ in 0..12 {
            assert!(frame(&mut app, vec![]).is_empty(), "no cursor outside text mode");
        }
        let mut shown = Vec::new();
        for y in (2..120).step_by(4) {
            for ev in click(Pos2::new(button(6.0), y as f32)) {
                shown = frame(&mut app, ev);
            }
            if app.document.as_ref().unwrap().text.active {
                break;
            }
        }
        let d = app.document.as_ref().unwrap();
        assert!(d.text.active && !d.selection_mode);
        assert_eq!((d.text.cursor, d.text.anchor), (0, 0), "focusRootDocument leaves the cursor alone");
        // With the app's fonts the caret shows at once where Ctrl+Home left it.
        if crate::text::paragraph_pitch().is_some() {
            assert_eq!(start.len(), 1);
            assert_eq!(shown, start);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The stroke notebook with a picture far below the strokes, so the strokes and the picture
    /// are ink below the (not yet made) root text.
    fn ink_below_notebook(tag: &str, d: &str) -> std::path::PathBuf {
        let dir = stroke_notebook(tag, d);
        let rm = dir.join(d).join("A.rm");
        let mut s = crate::sceneedit::PageScene::load(&std::fs::read(&rm).unwrap(), &[5; 16]).unwrap();
        let bottom = s.items_rect().map(|r| r.1 + r.3).unwrap();
        let layer = s.current_layer().unwrap();
        let pic = crate::images::place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
        let p = crate::images::place::Persisted { key: [5; 16], name: "x.png".into(), size: (100, 50), pic };
        s.place_image(layer, &p, (0.0, bottom + 1500.0)).unwrap();
        std::fs::write(&rm, s.write()).unwrap();
        dir
    }

    /// The first edit on a page with ink below and no typed text (the UX-FIX in
    /// textmode::replay): typing a character, Ctrl+V of plain text, Enter and Ctrl+2 each write
    /// the placeholder lines out and anchor the ink first, which the app leaves as about twenty
    /// undo entries here; in rmclient one Undo gives the page back as it was (no text, the
    /// lines unanchored, nothing left to undo) and one Redo does it all again. Typing on after
    /// the first character still merges into the same step. Needs the app's fonts.
    #[test]
    fn a_first_edit_above_ink_is_one_undo_step() {
        if crate::text::paragraph_pitch().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        let text_ev = |t: &str| egui::Event::Text(t.into());
        let cases: Vec<(&str, Vec<Vec<egui::Event>>)> = vec![
            ("type", vec![vec![text_ev("x")]]),
            ("type on", vec![vec![text_ev("x")], vec![text_ev("y")]]),
            ("paste", vec![]),
            ("enter", vec![vec![key(egui::Key::Enter, egui::Modifiers::NONE)]]),
            ("ctrl+2", vec![vec![key(egui::Key::Num2, ctrl)]]),
        ];
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        for (i, (name, events)) in cases.into_iter().enumerate() {
            let d_id = format!("6f0d6a6e-0000-4000-8000-0000000002{i:02}");
            let (tx, _) = tokio::sync::mpsc::unbounded_channel();
            let (_, rx) = std::sync::mpsc::channel();
            let ctx = egui::Context::default();
            let dir = ink_below_notebook(&format!("first-edit-{i}"), &d_id);
            let rm = dir.join(&d_id).join("A.rm");
            let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
            app.client_edit = true;
            app.open_document(&ctx, &d_id, None);
            app.enter_text_mode(0.0);
            let frame = |app: &mut App, events: Vec<egui::Event>| {
                ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
            };
            // The held page: its text and its lines as (ID, move ID), anchored copies having
            // new IDs that point at the originals.
            let page = |app: &App| {
                let d = app.document.as_ref().unwrap();
                let b = d.doc.pending.get(&d.doc.pages[0].0).cloned().unwrap_or_else(|| std::fs::read(&rm).unwrap());
                let text = String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units());
                let lines: Vec<_> = crate::lines::File::read(&b)
                    .unwrap()
                    .items()
                    .filter_map(|(_, i)| match &i.value.as_ref()?.v {
                        crate::lines::ItemValue::Line(l) => Some(l.move_id.is_some()),
                        _ => None,
                    })
                    .collect();
                (text, lines.len(), lines.iter().filter(|m| **m).count())
            };
            frame(&mut app, vec![]);
            assert!(app.document.as_ref().unwrap().text.lines() > 0, "{name}: placeholder lines");
            let before = page(&app);
            assert_eq!(before.2, 0, "{name}: nothing anchored yet");
            if name == "paste" {
                let mut out = Vec::new();
                let c = crate::textedit::ClipText { text: "hi".into(), page: String::new(), paras: Vec::new() };
                assert!(app.document.as_mut().unwrap().paste_text(&c, true, 0.0, &mut out));
            }
            for e in events {
                frame(&mut app, e);
            }
            let after = page(&app);
            assert!(after.0.starts_with('\n') && after.2 > 0, "{name}: lines written out and ink anchored: {after:?}");
            let d = app.document.as_ref().unwrap();
            assert_eq!(d.undo_depth(), 1, "{name}: one undo step");
            app.run(&ctx, A::Undo);
            let undone = page(&app);
            assert_eq!((undone.0.as_str(), undone.1), ("", before.1), "{name}: one Undo gives the page back");
            assert!(!app.document.as_ref().unwrap().undo_available(), "{name}");
            app.run(&ctx, A::Redo);
            assert_eq!(page(&app), after, "{name}: one Redo does it all again");
            assert!(!app.document.as_ref().unwrap().redo_available(), "{name}");
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    /// The fold in textmode::replay runs no action: on the scene, the placeholder lines'
    /// write-out with the ink's first anchoring (each entry as the app pushes it) and a typed
    /// character replayed as rmclient does write the same page after the edit, after undoing
    /// everything (one press against the app's many) and after redoing everything. Needs the
    /// app's fonts.
    #[test]
    fn the_first_edit_fold_writes_what_the_presses_in_a_row_write() {
        if crate::text::paragraph_pitch().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let bytes = {
            let d = "6f0d6a6e-0000-4000-8000-0000000002ff";
            let dir = ink_below_notebook("first-edit-bytes", d);
            let b = std::fs::read(dir.join(d).join("A.rm")).unwrap();
            std::fs::remove_dir_all(&dir).ok();
            b
        };
        let run = |ours: bool| {
            let mut s = crate::sceneedit::PageScene::load(&bytes, &[9; 16]).unwrap();
            let mut stack: crate::undo::Stack<crate::sceneedit::PageScene> = crate::undo::Stack::new();
            s.with_text(|t| {
                t.ensure_root();
                t.placeholder = 5;
            });
            let start = stack.mark();
            // write_placeholder_first's pushes.
            for e in s.before_text_edit(0) {
                let m = stack.mark();
                for a in e {
                    stack.push(a, &mut s);
                }
                stack.fold(m);
            }
            let a = s.with_text(|t| t.insert(5, "x", (false, false))).flatten().unwrap();
            let steps = vec![textmode::Push::Fold(vec![a])];
            let wrap = |a| Box::new(crate::sceneedit::TextEdit::new(a)) as Box<dyn crate::undo::Edit<crate::sceneedit::PageScene>>;
            // The app: each push as it comes, nothing folded across them.
            let from = if ours { start } else { stack.mark() };
            textmode::replay(&mut stack, &mut s, steps, from, wrap);
            let done = s.write();
            let mut presses = 0;
            while stack.undo(&mut s) {
                presses += 1;
            }
            let undone = s.write();
            while stack.redo(&mut s) {}
            (presses, done, undone, s.write())
        };
        let (ours, app) = (run(true), run(false));
        assert_eq!(ours.0, 1);
        assert!(app.0 > 2, "the app's presses: {}", app.0);
        assert!(ours.1 == app.1 && ours.2 == app.2 && ours.3 == app.3, "the same bytes");
    }

    /// A picture pasted in text mode over a selection (the UX-FIX in insert_picture_in_text):
    /// the app removes the selection as an undo step of its own before the picture's; in
    /// rmclient one Undo gives the text back with no picture and one Redo does both again.
    /// Needs the app's fonts.
    #[test]
    fn a_picture_pasted_over_a_text_selection_is_one_undo_step() {
        if crate::text::paragraph_pitch().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        const D: &str = "6f0d6a6e-0000-4000-8000-000000000300";
        let mut ed = crate::textedit::Editor::open_page(None, false, &[5; 16]).unwrap();
        assert!(ed.ensure_root());
        ed.insert(0, "Hello", (false, false)).unwrap();
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-picsel-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(D).join("A.rm"), ed.write_page().unwrap()).unwrap();
        let mut app = App::new(tx, rx, SharedFb::default(), true).with_library(dir.clone());
        app.client_edit = true;
        app.open_document(&ctx, D, None);
        app.enter_text_mode(0.0);
        let screen = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        for events in [vec![], vec![egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: ctrl }]] {
            ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui)).textures_delta.clear();
        }
        let page = |app: &App| {
            let d = app.document.as_ref().unwrap();
            let b = d.doc.pending.get(&d.doc.pages[0].0).cloned().unwrap_or_else(|| std::fs::read(dir.join(D).join("A.rm")).unwrap());
            let text = String::from_utf16_lossy(&crate::textedit::Editor::open_page(Some(&b), true, &app.author).unwrap().units());
            let pics = crate::lines::File::read(&b).unwrap().items().filter(|(_, i)| matches!(i.value.as_ref().map(|v| &v.v), Some(crate::lines::ItemValue::Raw { kind: 7, .. }))).count();
            (text, pics)
        };
        assert!(app.document.as_ref().unwrap().text_selection());
        let pic = crate::images::place::Picture { w: 4, h: 2, rgba: vec![255; 32], alpha: false };
        let mut out = Vec::new();
        assert!(app.document.as_mut().unwrap().insert_picture_in_text(&pic, 0.0, &mut out));
        let after = page(&app);
        assert!(!after.0.contains("Hello") && after.1 == 1, "{after:?}");
        assert_eq!(app.document.as_ref().unwrap().undo_depth(), 1, "one undo step");
        app.run(&ctx, A::Undo);
        assert_eq!(page(&app), ("Hello".to_string(), 0), "one Undo gives the text back");
        assert!(!app.document.as_ref().unwrap().undo_available());
        app.run(&ctx, A::Redo);
        assert_eq!(page(&app), after, "one Redo does both again");
        std::fs::remove_dir_all(&dir).ok();
    }
}
