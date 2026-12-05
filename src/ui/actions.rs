//! The app's ActionManager (qml/client/ActionManager.qml, docs/app/main.md sections 3-4): every
//! menu item, header button and shortcut goes through one of these actions, whose text,
//! visibility and enabled state follow the app's conditions exactly.
//!
//! Only the default handler (ActionManager.handleAction) exists so far. The focused-item
//! handlers (TagsView, DocumentViewport, PageOverview, TagSelectionPopup) come with those views.

use eframe::egui::{Key, KeyboardShortcut, Modifiers};

/// LibraryView filter values the sidebar sets (Sidebar.qml:44-117). Favorites is
/// `Pinned | Documents`, which is not equal to Documents, so it counts as a filtered view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// My files and Trash (Trash is Documents with the trash folder as root).
    Documents,
    NativeDocuments,
    Pdfs,
    Ebooks,
    Favorites,
    Tags,
}

/// The open document as handleAction reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DocCtx {
    pub scale_factor: f64,
    pub note_page: bool,
    /// DocumentView.selectionMode and selectionHandler.visible.
    pub selection_mode: bool,
    pub selection_visible: bool,
    /// sceneController.undoAvailable / redoAvailable.
    pub undo_available: bool,
    pub redo_available: bool,
    /// Clipboard.hasItems.
    pub clipboard_items: bool,
    /// Clipboard.hasText (the system clipboard's text, HTML, image or urls).
    pub clipboard_text: bool,
    /// Clipboard.lastCopiedType === Clipboard.Items (items copied, the system clipboard not
    /// changed since as far as rmclient last saw).
    pub items_last: bool,
    /// sceneController.hasTextSelection: text mode with a selection.
    pub text_selection: bool,
    /// sceneController.backgroundVisible.
    pub background_visible: bool,
    /// templateForPage(currentPage) !== Strings.defaultTemplateName.
    pub has_template: bool,
}

/// What the action conditions read. Field names follow ActionManager.qml.
#[derive(Debug, Clone, Default)]
pub struct Ctx {
    /// ActionManager.active (main.qml:106-110): no export, about, login wizard, onboarding,
    /// settings, naming or log-out dialog up, and Screen Share not on.
    pub active: bool,
    /// main.qml:111: documentView visible, page overview not, about and log-out dialogs not.
    pub viewing: bool,
    pub screen_share_on: bool,
    pub search_view_visible: bool,
    pub document_visible: bool,
    pub logged_in: bool,
    /// UserInfo.featureToggles.clientEdit (canEditDocuments).
    pub can_edit_documents: bool,
    pub filter: Option<Filter>,
    pub in_trash: bool,
    /// rootDirectoryId is "" (My files rather than Trash).
    pub at_root: bool,
    pub entry_count: usize,
    pub grid_zoom: f32,
    /// The open document, when the DocumentView is visible: its handleAction overrides the
    /// zoom and fit actions (DocumentViewport.qml:461-675, main.md 10.2).
    pub doc: Option<DocCtx>,
    /// A dialog, sheet or popup holds the main window's focus. actionHandler follows the
    /// active focus item (main.qml:569-593) and a popup's items are not under the viewport, so
    /// the ActionManager default answers instead of the viewport's handleAction.
    pub modal: bool,
    pub main_fullscreen: bool,
    pub sel: Sel,
    /// movePageSelection.isMoving
    pub moving_pages: bool,
    /// TagsView is the action handler: its pageTagSelection is not null.
    pub tag_pages_selected: bool,
    /// PageOverview is visible and so the action handler (main.md 11.1).
    pub page_overview: bool,
    /// Its page edit conditions, while it shows.
    pub overview: super::overview::Enabled,
}

/// NavigatorSelection's members the conditions use (library.md).
#[derive(Debug, Clone, Default)]
pub struct Sel {
    pub size: usize,
    pub includes_folders: bool,
    pub includes_exporting: bool,
    pub includes_downloading: bool,
    pub password_protected: usize,
    pub copy_count: usize,
    pub move_panel_visible: bool,
    /// copyData.action is Move and the current directory is copyData.parentId.
    pub moving_into_own_folder: bool,
    /// documentViews.window(ids[0]) is set.
    pub has_window: bool,
    /// DocumentSelection.includesOnlyPinned: every selected entry is a favorite, so
    /// togglePinned will unpin them all.
    pub includes_only_pinned: bool,
}

impl Ctx {
    fn is_documents(&self) -> bool {
        self.filter == Some(Filter::Documents)
    }
    pub fn is_my_files(&self) -> bool {
        self.is_documents() && self.at_root
    }
    pub fn is_trash(&self) -> bool {
        self.is_documents() && self.in_trash
    }
    fn selecting(&self) -> bool {
        self.active && self.sel.size > 0 && !self.document_visible
    }
    fn can_paste_copied(&self) -> bool {
        self.active
            && self.sel.copy_count > 0
            && self.is_my_files()
            && !self.document_visible
            && !self.moving_pages
            && !self.sel.moving_into_own_folder
    }
    fn can_delete(&self) -> bool {
        self.selecting()
            && !self.sel.includes_exporting
            && !self.sel.includes_downloading
            && self.is_trash()
            && !self.moving_pages
    }
    fn can_open(&self) -> bool {
        self.selecting() && self.sel.size == 1 && !self.sel.includes_folders && !self.sel.has_window && !self.moving_pages
    }
    fn can_copy(&self) -> bool {
        self.selecting()
            && !self.sel.includes_folders
            && !self.sel.includes_exporting
            && !self.sel.includes_downloading
            && self.is_my_files()
            && !self.sel.move_panel_visible
            && !self.moving_pages
    }
    fn can_move(&self) -> bool {
        self.selecting()
            && !self.sel.includes_exporting
            && !self.sel.includes_downloading
            && !self.sel.move_panel_visible
            && !self.moving_pages
            && self.is_my_files()
    }
    fn can_rename(&self) -> bool {
        self.selecting() && self.sel.size == 1 && !self.sel.includes_exporting && !self.is_trash()
    }
    fn can_export(&self) -> bool {
        (self.selecting()
            && !self.sel.includes_folders
            && !self.sel.includes_exporting
            && self.sel.password_protected < 2
            && !self.moving_pages)
            || (self.viewing && !self.screen_share_on)
    }
    fn can_bookmark(&self) -> bool {
        self.selecting() && !self.is_trash()
    }
    fn can_trash(&self) -> bool {
        self.selecting() && !self.sel.includes_downloading && !self.is_trash() && !self.moving_pages
    }
    fn can_restore(&self) -> bool {
        self.selecting() && self.is_trash()
    }
    fn can_tag(&self) -> bool {
        !self.is_trash() && self.active
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum A {
    Tag,
    OpenWindow,
    Bookmark,
    Copy,
    Cut,
    Move,
    Rename,
    Paste,
    PasteWithoutFormatting,
    Undo,
    Redo,
    Title,
    Subheading,
    Subheading2,
    Paragraph,
    Bulletpoint,
    NumberedList,
    Checkbox,
    Bold,
    Italic,
    FullScreen,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    FitToWidth,
    FitToHeight,
    Export,
    ExportRmBundle,
    Delete,
    DeleteSelection,
    ConvertPageToText,
    ConvertSelectionToText,
    Restore,
    Duplicate,
    Close,
    SignOut,
    OpenSupportPage,
    JoinScreenShare,
    CheckForUpdates,
    ImportFiles,
    About,
    WhatsNew,
    CreateCollection,
    CreateQuicksheet,
    CreateNew,
    EmptyTrash,
    SelectAll,
    HideTemplate,
}

/// Every action with a shortcut, for dispatch. Order does not matter.
pub const WITH_SHORTCUTS: &[A] = &[
    A::Copy,
    A::Cut,
    A::Move,
    A::Paste,
    A::PasteWithoutFormatting,
    A::Undo,
    A::Redo,
    A::Title,
    A::Subheading,
    A::Subheading2,
    A::Paragraph,
    A::Bulletpoint,
    A::NumberedList,
    A::Checkbox,
    A::Bold,
    A::Italic,
    A::FullScreen,
    A::ZoomIn,
    A::ZoomOut,
    A::ZoomReset,
    A::Export,
    A::ExportRmBundle,
    A::Delete,
    A::Close,
    A::ImportFiles,
    A::CreateCollection,
    A::CreateQuicksheet,
    A::CreateNew,
    A::SelectAll,
];

/// What an action shows: ProxyAction's visible/text/enabled after the instance bindings
/// (main.md section 3: an instance `text:` or `enabled:` replaces the proxy's).
#[derive(Debug, Clone)]
pub struct Props {
    pub text: &'static str,
    pub visible: bool,
    pub enabled: bool,
}

const fn p(text: &'static str, visible: bool, enabled: bool) -> Props {
    Props { text, visible, enabled }
}

pub fn props(a: A, c: &Ctx) -> Props {
    use A::*;
    // PageOverview.handleAction (main.md 11.1). pageActionsEnabled: visible, no delete
    // confirmation and Screen Share off.
    if c.page_overview {
        let o = c.overview;
        let on = o.on && !c.screen_share_on;
        match a {
            Export | SelectAll | ZoomIn | ZoomOut | ZoomReset => return Props { enabled: on, ..props_default(a, c) },
            CreateNew => return p("Add page", true, on && o.add),
            Duplicate | Cut | Copy | Delete => return Props { enabled: on && o.edit, ..props_default(a, c) },
            Paste => return Props { enabled: on && o.paste, ..props_default(a, c) },
            ConvertPageToText => return Props { enabled: on && o.convert, ..props_default(a, c) },
            Tag => return Props { enabled: on && o.tag, ..props_default(a, c) },
            OpenWindow => {
                return Props { enabled: false, ..props_default(a, c) };
            }
            _ => {}
        }
    }
    // TagsView.handleAction (main.md 9.10) answers these while the Tags view shows.
    if c.filter == Some(Filter::Tags) {
        match a {
            Tag => return p("Tag", true, c.sel.size > 0 || c.tag_pages_selected),
            Export | Duplicate | SelectAll | Cut | Copy | Move | Paste | Delete | OpenWindow | Bookmark | Rename => {
                return Props { enabled: false, ..props_default(a, c) };
            }
            _ => {}
        }
    }
    props_default(a, c)
}

fn props_default(a: A, c: &Ctx) -> Props {
    use A::*;
    // DocumentViewport.handleAction (DocumentViewport.qml 478-535, 644-670) while the document
    // view shows. PDF text selection is not built.
    if c.viewing && let Some(d) = c.doc {
        match a {
            // hasTextSelection || selectionHandler.visible || pdfTextSelection.hasSelection.
            Copy => return p("Copy", true, d.text_selection || d.selection_visible),
            // hasTextSelection && canEditDocuments || selectionHandler.visible.
            Cut => return p("Cut", true, (d.text_selection && c.can_edit_documents) || d.selection_visible),
            // canEditDocuments && ((Clipboard.hasText && notePage) || Clipboard.hasItems).
            Paste => return p("Paste", true, c.can_edit_documents && ((d.clipboard_text && d.note_page) || d.clipboard_items)),
            // canEditDocuments && hasText && notePage && lastCopiedType === Text.
            PasteWithoutFormatting => return p("Paste without formatting", true, c.can_edit_documents && d.clipboard_text && d.note_page && !d.items_last),
            Undo => return p("Undo", true, d.undo_available),
            Redo => return p("Redo", true, d.redo_available),
            DeleteSelection => return p("Delete", true, d.selection_mode && d.selection_visible),
            ConvertSelectionToText => return p("Convert to text", true, d.selection_mode && d.selection_visible),
            _ => {}
        }
    }
    match a {
        Tag => p("Tag", true, c.can_tag()),
        OpenWindow => p("Open in a new window", true, c.can_open()),
        // UX-FIX(qml/client/ActionManager.qml:150-152): the app's bookmarkAction always reads
        // "Favorite", though togglePinned unpins when every selected entry is already one, so
        // its menus never say that the click removes; we say "Unfavorite" then (Steven,
        // 2026-12-05). Not one of the app's strings, so it is not translated.
        Bookmark => p(if c.sel.includes_only_pinned { "Unfavorite" } else { "Favorite" }, true, c.can_bookmark()),
        Copy => p("Copy", true, c.can_copy()),
        Cut => p("Cut", true, c.can_move()),
        // canMove && isMobile: never on desktop.
        Move => p("Move", true, false),
        Rename => p("Rename", true, c.can_rename()),
        Paste => p("Paste", true, c.can_paste_copied()),
        PasteWithoutFormatting => p("Paste without formatting", true, false),
        Undo => p("Undo", true, false),
        Redo => p("Redo", true, false),
        // The default handler returns only {visible: false}, so enabled stays true and the
        // shortcut stays armed (main.md 4.3).
        Title => p("Title", false, true),
        Subheading => p("Subheading", false, true),
        Subheading2 => p("Subheading 2", false, true),
        Paragraph => p("Body text", false, true),
        Bulletpoint => p("Bullet points", false, true),
        // No case in the default handler: visible, enabled, does nothing (main.md 4.3).
        NumberedList => p("Numbered list", true, true),
        Checkbox => p("Checkboxes", false, true),
        Bold => p("Bold", false, true),
        Italic => p("Italic", false, true),
        FullScreen => p(if c.main_fullscreen { "Show normal" } else { "Show fullscreen" }, true, true),
        ZoomIn if c.doc.is_some() => p("Zoom in", true, c.doc.unwrap().scale_factor < 6.0),
        ZoomOut if c.doc.is_some() => p("Zoom out", true, c.doc.unwrap().scale_factor > 0.5),
        ZoomReset if c.doc.is_some() => p("Reset zoom", true, c.doc.unwrap().scale_factor != 1.0),
        FitToWidth if c.doc.is_some() => p("Fit to width", true, true),
        FitToHeight if c.doc.is_some() => p("Fit to height", true, !c.doc.unwrap().note_page),
        // DocumentViewport.handleAction (DocumentViewport.qml:609-624): `document &&
        // canEditDocuments`, no `active` and no export check (addNoteAction's is the overview's).
        CreateNew if c.doc.is_some() && !c.modal => p("Add page", true, c.can_edit_documents),
        ZoomIn => p("Zoom in", true, c.active),
        ZoomOut => p("Zoom out", true, c.active),
        ZoomReset => p("Reset zoom", true, c.active && c.grid_zoom != 1.0),
        FitToWidth => p("Fit to width", true, false),
        FitToHeight => p("Fit to height", true, false),
        Export => p("Export...", true, c.can_export()),
        ExportRmBundle => p("Export as rM file", true, c.can_export()),
        Delete => p("Delete", true, if c.is_trash() { c.can_delete() } else { c.can_trash() }),
        DeleteSelection => p("Delete", true, false),
        ConvertPageToText | ConvertSelectionToText => p("Convert to text", true, false),
        Restore => p("Restore", true, c.can_restore()),
        Duplicate => p("Duplicate", true, false),
        Close => p("Close", true, true),
        SignOut => p("Log out", true, c.logged_in),
        OpenSupportPage => p("FAQ and support", true, true),
        JoinScreenShare => p("", true, true),
        // !isMobile && PlatformApp.sparkleEnabled(), a constant true on Windows.
        CheckForUpdates => p("Check for updates", true, true),
        ImportFiles => p("Import", true, c.active && !c.document_visible && !c.selecting() && !c.is_trash()),
        About => p("About", true, true),
        WhatsNew => p("What's new", true, true),
        CreateCollection => p(
            "Create a new folder",
            true,
            c.active && !c.document_visible && c.is_my_files() && (c.sel.move_panel_visible || !c.selecting()),
        ),
        CreateQuicksheet => p(
            "Add quick sheets",
            true,
            c.active && !c.document_visible && !c.selecting() && c.is_my_files() && c.can_edit_documents,
        ),
        CreateNew => p(
            "Create a new notebook",
            true,
            c.active
                && !c.selecting()
                && (c.is_my_files() || c.filter == Some(Filter::NativeDocuments))
                && c.can_edit_documents,
        ),
        // A plain Action: no `visible` member, enabled isTrash && entryIds.length.
        EmptyTrash => p("Empty", true, c.is_trash() && c.entry_count > 0),
        // The instance binding wins over the handler's (main.md 4.3).
        SelectAll => p("Select all", true, !c.search_view_visible),
        // DocumentViewport.handleAction (DocumentViewport.qml:626-632).
        HideTemplate if c.doc.is_some() => {
            let d = c.doc.unwrap();
            p(if d.background_visible { "Hide template" } else { "Show template" }, d.note_page, d.has_template)
        }
        HideTemplate => p("", false, true),
    }
}

/// Shortcuts as Windows maps them (main.md 4.4). An Action's `shortcut: StandardKey.X` binds
/// only the primary key of Qt's Windows list (qquickaction.cpp:91-96, QKeySequence(StandardKey)
/// keeps the first binding), so Ctrl+W, Ctrl+Shift+Z, Alt+Enter, Ctrl+Insert, Shift+Insert,
/// Shift+Del and Alt+Backspace are not app shortcuts (docs/traces/qt-runtime.md 2). Text fields
/// keep their own editing keys.
pub fn shortcuts(a: A, c: &Ctx) -> Vec<KeyboardShortcut> {
    use A::*;
    let ctrl = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
    let ctrl_shift = |k| KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, k);
    let plain = |k| KeyboardShortcut::new(Modifiers::NONE, k);
    match a {
        Copy => vec![ctrl(Key::C)],
        Cut => vec![ctrl(Key::X)],
        Paste => vec![ctrl(Key::V)],
        Move => vec![ctrl_shift(Key::M)],
        PasteWithoutFormatting => vec![ctrl_shift(Key::V)],
        Undo => vec![ctrl(Key::Z)],
        Redo => vec![ctrl(Key::Y)],
        Title => vec![ctrl(Key::Num1)],
        Subheading => vec![ctrl(Key::Num2)],
        Subheading2 => vec![ctrl(Key::Num3)],
        Paragraph => vec![ctrl(Key::Num4)],
        Bulletpoint => vec![ctrl(Key::Num5)],
        NumberedList => vec![ctrl(Key::Num6)],
        Checkbox => vec![ctrl(Key::Num7)],
        Bold => vec![ctrl(Key::B)],
        Italic => vec![ctrl(Key::I)],
        FullScreen => vec![plain(Key::F11)],
        // StandardKey.ZoomIn is Ctrl++ on Windows. QShortcutMap matches the key's shifted
        // layers too (QWindowsKeyMapper::possibleKeyCombinations) and retries a keypad key
        // without KeypadModifier, so Ctrl+Shift+= on US, Ctrl+numpad + and an unshifted '+' all
        // match, and Ctrl+= alone does not. egui's logical Key::Plus is the same set.
        ZoomIn => vec![ctrl(Key::Plus)],
        ZoomOut => vec![ctrl(Key::Minus)],
        ZoomReset => vec![ctrl(Key::Num0)],
        Export => vec![ctrl(Key::E)],
        ExportRmBundle => vec![ctrl_shift(Key::E)],
        // Qt.platform.os === "osx" && !viewing ? "Ctrl+Backspace" : StandardKey.Delete
        Delete => {
            let _ = c;
            vec![plain(Key::Delete)]
        }
        Close => vec![ctrl(Key::F4)],
        ImportFiles => vec![ctrl(Key::I)],
        CreateCollection => vec![ctrl_shift(Key::N)],
        CreateQuicksheet => vec![ctrl(Key::O)],
        CreateNew => vec![ctrl(Key::N)],
        SelectAll => vec![ctrl(Key::A)],
        _ => vec![],
    }
}

/// The shortcut's text as Qt's portableText writes it, for the menus.
pub fn shortcut_text(a: A, c: &Ctx) -> String {
    let Some(s) = shortcuts(a, c).into_iter().next() else { return String::new() };
    let mut t = String::new();
    if s.modifiers.command {
        t.push_str("Ctrl+");
    }
    if s.modifiers.alt {
        t.push_str("Alt+");
    }
    if s.modifiers.shift {
        t.push_str("Shift+");
    }
    t.push_str(match s.logical_key {
        Key::Delete => "Del",
        Key::Plus => "+",
        Key::Minus => "-",
        Key::Insert => "Ins",
        k => k.name(),
    });
    t
}

/// The action a key press triggers, if exactly one matches.
///
/// UX-FIX(ActionManager.qml:241-243 italicAction, 383-386 importFilesAction; main.md 4.4,
/// docs/traces/qt-runtime.md row 1): when two enabled bindings share a key, Qt's shortcut map
/// hands each press to the next one in turn. So in the library Ctrl+I alternates between the
/// hidden italicAction (does nothing) and Import, Ctrl+F4 with document windows open closes
/// only on closeAction's turns, and Del in a document never runs Delete selection. We give each
/// key one fixed action, letting only visible actions take shortcuts, because a key that works
/// on every other press looks broken.
pub fn match_shortcut(input: &eframe::egui::InputState, c: &Ctx) -> Option<A> {
    // The selection handler's Delete Shortcut (SceneSelectionHandler.qml 59-75, document.md
    // 3.9) is the fixed action for Del while a selection shows.
    if c.viewing
        && !c.modal
        && c.doc.is_some_and(|d| d.selection_visible)
        && input.modifiers.matches_logically(Modifiers::NONE)
        && input.key_pressed(Key::Delete)
    {
        return Some(A::DeleteSelection);
    }
    let mut hit = None;
    for &a in WITH_SHORTCUTS {
        let pr = props(a, c);
        if !pr.enabled || !pr.visible {
            continue;
        }
        // egui-winit turns Ctrl+C, Ctrl+X and Ctrl+V into Event::Copy, Cut and Paste and sends
        // no key event for them (egui-winit 0.38 on_keyboard_input); Paste only when the
        // clipboard has text or an image.
        let clip = |k: Key| {
            input.events.iter().any(|e| matches!((k, e), (Key::C, eframe::egui::Event::Copy) | (Key::X, eframe::egui::Event::Cut) | (Key::V, eframe::egui::Event::Paste(_))))
        };
        let pressed = shortcuts(a, c).iter().any(|s| {
            (input.modifiers.matches_logically(s.modifiers) && input.key_pressed(s.logical_key)) || (s.modifiers == Modifiers::COMMAND && clip(s.logical_key))
        });
        if pressed {
            if hit.is_some() {
                // Ambiguous, as Qt: neither fires.
                return None;
            }
            hit = Some(a);
        }
    }
    hit
}

#[cfg(test)]
mod tests {

    /// egui-winit sends Ctrl+C, Ctrl+X and Ctrl+V as Event::Copy, Cut and Paste with no key
    /// event; they still reach the Copy, Cut and Paste actions.
    #[test]
    fn clipboard_events_trigger_their_actions() {
        use super::*;
        let doc = Some(DocCtx { scale_factor: 1.0, note_page: true, text_selection: true, clipboard_text: true, ..Default::default() });
        let c = Ctx { active: true, viewing: true, logged_in: true, can_edit_documents: true, document_visible: true, doc, ..Ctx::default() };
        for (e, a) in [(eframe::egui::Event::Copy, A::Copy), (eframe::egui::Event::Cut, A::Cut), (eframe::egui::Event::Paste("x".into()), A::Paste)] {
            let mut i = eframe::egui::InputState::default();
            i.events = vec![e];
            assert_eq!(match_shortcut(&i, &c), Some(a));
        }
    }

    #[test]
    fn page_overview_handles_its_actions() {
        use super::*;
        let doc = Some(DocCtx { scale_factor: 1.0, note_page: true, ..Default::default() });
        let overview = super::super::overview::Enabled { on: true, add: true, ..Default::default() };
        let mut c = Ctx { active: true, logged_in: true, can_edit_documents: true, document_visible: true, page_overview: true, doc, overview, ..Ctx::default() };
        for a in [A::Export, A::SelectAll, A::ZoomIn, A::ZoomOut, A::ZoomReset, A::CreateNew] {
            assert!(props(a, &c).enabled, "{a:?} is on in the overview");
        }
        // With nothing selected the edits and Tag are off.
        for a in [A::Duplicate, A::Cut, A::Copy, A::Paste, A::Delete, A::Tag] {
            assert!(!props(a, &c).enabled, "{a:?} is off with no selection");
        }
        c.overview.edit = true;
        for a in [A::Duplicate, A::Cut, A::Copy, A::Delete] {
            assert!(props(a, &c).enabled, "{a:?} follows canEditPageMap and the selection");
        }
        assert!(!props(A::Tag, &c).enabled, "Tag has its own condition");
        c.overview.tag = true;
        assert!(props(A::Tag, &c).enabled, "tagAction: canEditDocuments and a selection");
        // Convert follows canEditDocuments and onlyNotePagesSelected.
        assert!(!props(A::ConvertPageToText, &c).enabled);
        c.overview.convert = true;
        assert!(props(A::ConvertPageToText, &c).enabled);
        assert_eq!(props(A::CreateNew, &c).text, "Add page");
        // The delete confirmation turns pageActionsEnabled off.
        c.overview.on = false;
        assert!(!props(A::Export, &c).enabled);
        c.overview.on = true;
        c.screen_share_on = true;
        assert!(!props(A::Export, &c).enabled, "pageActionsEnabled needs Screen Share off");
    }

    #[test]
    fn tags_view_handles_its_actions() {
        use super::*;
        let mut c = Ctx { active: true, logged_in: true, filter: Some(Filter::Tags), ..Ctx::default() };
        assert!(!props(A::Tag, &c).enabled);
        c.tag_pages_selected = true;
        assert!(props(A::Tag, &c).enabled, "pages alone enable Tag");
        c.sel.size = 1;
        for a in [A::Export, A::Copy, A::Cut, A::Paste, A::Delete, A::Bookmark, A::Rename, A::SelectAll] {
            assert!(!props(a, &c).enabled, "{a:?} is off in the Tags view");
        }
    }
    use super::*;

    fn library() -> Ctx {
        Ctx { active: true, logged_in: true, filter: Some(Filter::Documents), at_root: true, grid_zoom: 1.0, ..Default::default() }
    }

    #[test]
    fn library_edit_menu_matches_main_md_5_3() {
        let c = library();
        assert!(props(A::Undo, &c).visible && !props(A::Undo, &c).enabled);
        assert!(!props(A::Cut, &c).enabled && !props(A::Copy, &c).enabled && !props(A::Paste, &c).enabled);
        assert!(props(A::SelectAll, &c).enabled);
        assert!(!props(A::Title, &c).visible && !props(A::Bold, &c).visible);
        let n = props(A::NumberedList, &c);
        assert!(n.visible && n.enabled);
        assert!(props(A::ZoomIn, &c).enabled && !props(A::ZoomReset, &c).enabled);
        assert!(!props(A::FitToWidth, &c).enabled);
    }

    #[test]
    fn standard_keys_bind_only_their_primary_key() {
        let c = Ctx::default();
        let ctrl = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        assert_eq!(shortcuts(A::Close, &c), vec![ctrl(Key::F4)]);
        assert_eq!(shortcuts(A::Redo, &c), vec![ctrl(Key::Y)]);
        assert_eq!(shortcuts(A::Undo, &c), vec![ctrl(Key::Z)]);
        assert_eq!(shortcuts(A::Copy, &c), vec![ctrl(Key::C)]);
        assert_eq!(shortcuts(A::FullScreen, &c), vec![KeyboardShortcut::new(Modifiers::NONE, Key::F11)]);
    }

    #[test]
    fn notebook_and_quick_sheets_need_client_edit() {
        let mut c = library();
        assert!(!props(A::CreateNew, &c).enabled && !props(A::CreateQuicksheet, &c).enabled);
        assert!(props(A::CreateCollection, &c).enabled && props(A::ImportFiles, &c).enabled);
        c.can_edit_documents = true;
        assert!(props(A::CreateNew, &c).enabled && props(A::CreateQuicksheet, &c).enabled);
    }

    /// DocumentViewport.handleAction's selection and undo cases (DocumentViewport.qml 478-535,
    /// 644-670).
    #[test]
    fn the_document_view_enables_edit_actions_from_its_selection_and_stack() {
        let mut c = library();
        c.document_visible = true;
        c.viewing = true;
        c.can_edit_documents = true;
        let mut d = DocCtx { scale_factor: 1.0, note_page: true, ..Default::default() };
        c.doc = Some(d);
        for a in [A::Undo, A::Redo, A::Copy, A::Cut, A::Paste, A::DeleteSelection, A::ConvertSelectionToText] {
            assert!(!props(a, &c).enabled, "{a:?}");
        }
        d.selection_mode = true;
        d.selection_visible = true;
        d.undo_available = true;
        d.clipboard_items = true;
        c.doc = Some(d);
        for a in [A::Undo, A::Copy, A::Cut, A::Paste, A::DeleteSelection, A::ConvertSelectionToText] {
            assert!(props(a, &c).enabled, "{a:?}");
        }
        assert!(!props(A::Redo, &c).enabled);
        c.can_edit_documents = false;
        assert!(!props(A::Paste, &c).enabled);
    }

    /// While the document view shows, the viewport answers createNewAction: Add page, on
    /// canEditDocuments alone (DocumentViewport.qml:609-624), so Ctrl+N and the menu add a page.
    #[test]
    fn the_document_view_turns_create_new_into_add_page() {
        let mut c = library();
        c.document_visible = true;
        c.doc = Some(DocCtx { scale_factor: 1.0, note_page: true, ..Default::default() });
        let a = props(A::CreateNew, &c);
        assert_eq!(a.text, "Add page");
        assert!(a.visible && !a.enabled, "off without clientEdit");
        c.can_edit_documents = true;
        assert!(props(A::CreateNew, &c).enabled);
        assert_eq!(shortcuts(A::CreateNew, &c), vec![KeyboardShortcut::new(Modifiers::COMMAND, Key::N)]);
        // A dialog over the view takes the focus: the default handler's New notebook, off
        // while a dialog makes ActionManager inactive.
        c.modal = true;
        c.active = false;
        let a = props(A::CreateNew, &c);
        assert_eq!((a.text, a.enabled), ("Create a new notebook", false));
    }

    #[test]
    fn trash_swaps_delete_rules_and_blocks_import() {
        let mut c = library();
        c.at_root = false;
        c.in_trash = true;
        c.sel.size = 1;
        assert!(!props(A::ImportFiles, &c).enabled);
        assert!(props(A::Delete, &c).enabled && props(A::Restore, &c).enabled);
        assert!(!props(A::Bookmark, &c).enabled && !props(A::Rename, &c).enabled);
        assert!(!props(A::EmptyTrash, &c).enabled);
        c.entry_count = 2;
        assert!(props(A::EmptyTrash, &c).enabled);
    }

    #[test]
    fn favorites_is_a_filtered_view() {
        let mut c = library();
        c.filter = Some(Filter::Favorites);
        assert!(!c.is_my_files() && !props(A::CreateCollection, &c).enabled);
    }

    #[test]
    fn dialogs_switch_actions_off_but_not_select_all() {
        let mut c = library();
        c.active = false;
        assert!(!props(A::ZoomIn, &c).enabled && !props(A::ImportFiles, &c).enabled);
        assert!(props(A::SelectAll, &c).enabled, "instance binding ignores active");
    }

    #[test]
    fn shortcut_texts() {
        let c = library();
        assert_eq!(shortcut_text(A::CreateCollection, &c), "Ctrl+Shift+N");
        assert_eq!(shortcut_text(A::Delete, &c), "Del");
        assert_eq!(shortcut_text(A::FullScreen, &c), "F11");
        assert_eq!(shortcut_text(A::ZoomIn, &c), "Ctrl++");
        assert_eq!(shortcut_text(A::Close, &c), "Ctrl+F4");
    }
}
