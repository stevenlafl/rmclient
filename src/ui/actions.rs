//! The app's ActionManager (qml/client/ActionManager.qml, docs/app/main.md sections 3-4): every
//! menu item, header button and shortcut goes through one of these actions, whose text,
//! visibility and enabled state follow the app's conditions exactly.
//!
//! props answers with the default handler (ActionManager.handleAction) and the focused-item
//! handlers rmclient has: PageOverview, TagsView and DocumentViewport. TagSelectionPopup's is
//! not built.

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
    /// DocumentViewport.cursorActive (DocumentView.textMode is its alias): text mode on.
    pub cursor_active: bool,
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
    // DocumentViewport.handleAction (DocumentViewport.qml 478-608, 644-670) while the document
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
            // The formatting actions (DocumentViewport.qml 546-608): visible, enabled while the
            // cursor is active, so in text mode their shortcuts reach them before the
            // SceneView's key handler (docs/traces/text-mode.md E.4).
            Title => return p("Title", true, d.cursor_active),
            Subheading => return p("Subheading", true, d.cursor_active),
            Subheading2 => return p("Subheading 2", true, d.cursor_active),
            Paragraph => return p("Body text", true, d.cursor_active),
            Bulletpoint => return p("Bullet points", true, d.cursor_active),
            NumberedList => return p("Numbered list", true, d.cursor_active),
            Checkbox => return p("Checkboxes", true, d.cursor_active),
            Bold => return p("Bold", true, d.cursor_active),
            Italic => return p("Italic", true, d.cursor_active),
            _ => {}
        }
    }
    match a {
        Tag => p("Tag", true, c.can_tag()),
        OpenWindow => p("Open in a new window", true, c.can_open()),
        // UX-FIX(qml/client/ActionManager.qml:150-152): the app's bookmarkAction always reads
        // "Favorite", though togglePinned unpins when every selected entry is already one, so
        // its menus never say that the click removes; we say "Unfavorite" then (my
        // decision, 2026-12-05). Not one of the app's strings, so it is not translated.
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
        // Ctrl+C, Ctrl+X and Ctrl+V come as key events too (clipboard_shortcuts off, main.rs;
        // ui::clipboard_events).
        let pressed = shortcuts(a, c).iter().any(|s| shortcut_pressed(input, s));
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

/// A press of `s` as QShortcutMap matches it on Windows: the modifiers exactly, and, since
/// QWindowsKeyMapper::possibleKeyCombinations also offers a key's Shift layer when it is
/// another Qt key, without its Shift (main.md 4.4), Shift held on top of a shifted character
/// egui reports as its own key (Ctrl+Shift+= gives Plus on US). A letter's Shift layer is the
/// same Qt key, so Ctrl+Shift+V is not Ctrl+V and Ctrl+Shift+Z is not Ctrl+Z; and a key egui
/// gives as its physical key (no egui Key for the shifted glyph, as Shift+5 = '%') is not a
/// shifted character. APPROX: a layout whose Shift layer of a digit key is that digit
/// (AZERTY's Shift+& = 1) matches in Qt and not here, egui naming it by its physical key.
fn shortcut_pressed(input: &eframe::egui::InputState, s: &KeyboardShortcut) -> bool {
    let m = input.modifiers;
    let name = s.logical_key.name();
    let letter = name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic());
    input.events.iter().any(|e| match e {
        eframe::egui::Event::Key { key, physical_key, pressed: true, .. } if *key == s.logical_key => {
            m.matches_exact(s.modifiers)
                || (!letter
                    && *physical_key != Some(*key)
                    && m.shift
                    && !s.modifiers.shift
                    && Modifiers { shift: false, ..m }.matches_exact(s.modifiers))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {

    /// Ctrl+C, Ctrl+X and Ctrl+V reach the Copy, Cut and Paste actions as key events, whatever
    /// the clipboard holds; a clipboard event alone (ui::clipboard_events) triggers nothing.
    #[test]
    fn clipboard_keys_trigger_their_actions() {
        use super::*;
        use eframe::egui::Event;
        let doc = Some(DocCtx { scale_factor: 1.0, note_page: true, text_selection: true, clipboard_text: true, ..Default::default() });
        let c = Ctx { active: true, viewing: true, logged_in: true, can_edit_documents: true, document_visible: true, doc, ..Ctx::default() };
        let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
        let key = |k, m| Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m };
        let input = |events: Vec<Event>, m: Modifiers| {
            let mut i = eframe::egui::InputState::default();
            i.modifiers = m;
            i.events = events;
            i
        };
        for (k, a) in [(Key::C, A::Copy), (Key::X, A::Cut), (Key::V, A::Paste)] {
            assert_eq!(match_shortcut(&input(vec![key(k, ctrl)], ctrl), &c), Some(a));
        }
        let shift = ctrl | Modifiers::SHIFT;
        assert_eq!(match_shortcut(&input(vec![key(Key::V, shift)], shift), &c), Some(A::PasteWithoutFormatting));
        for e in [Event::Copy, Event::Cut, Event::Paste("x".into())] {
            assert_eq!(match_shortcut(&input(vec![e], ctrl), &c), None);
        }
    }

    /// Modifiers match as Qt's shortcut map does: Ctrl+Shift+Z is not Ctrl+Z, Ctrl+Shift+5
    /// (no egui key for '%', so the physical 5) is not Ctrl+5, and Ctrl+Shift+= (egui's Plus)
    /// is Ctrl++.
    #[test]
    fn shortcuts_match_with_qts_modifier_rules() {
        use super::*;
        use eframe::egui::Event;
        let doc = Some(DocCtx { scale_factor: 1.0, note_page: true, undo_available: true, cursor_active: true, ..Default::default() });
        let c = Ctx { active: true, viewing: true, logged_in: true, can_edit_documents: true, document_visible: true, doc, ..Ctx::default() };
        let ctrl = Modifiers { ctrl: true, command: true, ..Default::default() };
        let shift = ctrl | Modifiers::SHIFT;
        let at = |k: Key, p: Option<Key>, m: Modifiers| {
            let mut i = eframe::egui::InputState::default();
            i.modifiers = m;
            i.events = vec![Event::Key { key: k, physical_key: p, pressed: true, repeat: false, modifiers: m }];
            match_shortcut(&i, &c)
        };
        assert_eq!(at(Key::Z, Some(Key::Z), ctrl), Some(A::Undo));
        assert_eq!(at(Key::Z, Some(Key::Z), shift), None);
        assert_eq!(at(Key::Num5, Some(Key::Num5), ctrl), Some(A::Bulletpoint));
        assert_eq!(at(Key::Num5, Some(Key::Num5), shift), None);
        assert_eq!(at(Key::Plus, Some(Key::Equals), shift), Some(A::ZoomIn));
        assert_eq!(at(Key::Plus, Some(Key::Equals), ctrl | Modifiers::ALT), None);
    }

    /// In text mode the formatting actions are on (DocumentViewport.qml 546-608), and Delete
    /// and Import are off while the document shows, so none of them leaves its key to the
    /// SceneView except when disabled (docs/traces/text-mode.md E.4).
    #[test]
    fn text_mode_formatting_actions_follow_the_cursor() {
        use super::*;
        let mut d = DocCtx { scale_factor: 1.0, note_page: true, ..Default::default() };
        let mut c = Ctx { active: true, viewing: true, logged_in: true, can_edit_documents: true, document_visible: true, doc: Some(d), ..Ctx::default() };
        let style = [A::Title, A::Subheading, A::Subheading2, A::Paragraph, A::Bulletpoint, A::NumberedList, A::Checkbox, A::Bold, A::Italic];
        for a in style {
            let pr = props(a, &c);
            assert!(pr.visible && !pr.enabled, "{a:?}: visible, off without the cursor");
        }
        d.cursor_active = true;
        c.doc = Some(d);
        for a in style {
            assert!(props(a, &c).enabled, "{a:?} is on in text mode");
        }
        assert!(!props(A::ImportFiles, &c).enabled && !props(A::Delete, &c).enabled);
        assert!(props(A::SelectAll, &c).enabled);
        c.search_view_visible = true;
        assert!(!props(A::SelectAll, &c).enabled, "the instance binding: !searchViewVisible");
        assert!(!props(A::Undo, &c).enabled && !props(A::Redo, &c).enabled, "nothing to undo");
        // Outside a document the default handler hides them and leaves them on.
        let lib = Ctx { active: true, ..Ctx::default() };
        assert!(!props(A::Bold, &lib).visible && props(A::Bold, &lib).enabled);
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
