//! The document view's text mode: DocumentView.qml `textMode` (DocumentViewport
//! `cursorActive`), the text cursor and selection, the keys the SceneView turns into
//! SceneKeyHandlerActions, and TextFormattingMenu.qml (docs/traces/text-mode.md).

use crate::text::{self, Overscroll};
use crate::textcursor::{Doc, Laid, Op};
use crate::textedit::{Action, CharStyle, ClipText, Editor, ParagraphStyle, Upkeep};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

/// What a text edit asks of the view.
pub enum Edit {
    /// Nothing changed on the page.
    None,
    /// The page's scene changed without an undo-stack push (createRootDocument's Title, which
    /// runs its action directly): held, not deferred.
    Held,
    /// Actions for the scene's action stack: the stack's changed() defers the page's store
    /// and thumbnail (FUN_1408b0700 -> onModifiedPageId). They wait in TextMode::pushed.
    Pushed,
}

/// How the view pushes one key's actions onto the scene's action stack.
#[derive(Debug)]
pub enum Push {
    /// FUN_1408f3c70 for each, between the stack's mark (FUN_140a4f2f0) and its fold
    /// (FUN_140a4f300 -> FUN_1408f3920): two or more new entries become one macro, while an
    /// action the top entry absorbed (its merge) adds none.
    Fold(Vec<Action>),
    /// stack::pushAndMerge (FUN_1408f4040): joined with the top entry.
    Merge(Action),
    /// The checkbox manager's pending batch at the stack's changed() (FUN_140982f50): pushed
    /// when its init kept something, then FUN_1408f3920(stack, 2) folds the top two entries.
    Upkeep(Option<Action>),
    /// The end of one undo step within a key's pushes: the auto-format after a typed space
    /// (FUN_14094d080) stays an undo step of its own, as in the app, so Undo first gives the
    /// typed "- " back.
    Break,
}

/// The view's replay of one user action's pushes onto the scene's stack (ui/document.rs
/// text_edited_from), each as the app pushes it, `wrap` making the stack's action.
///
/// UX-FIX(FUN_140986040, FUN_14094be00): the app leaves one key's actions as several undo
/// entries when the checkbox manager pushes its immediate batch under the edit (FUN_140986040,
/// text-mode.md B.4.6: Enter at the end of a checkbox item, a remove or style change that
/// changes the records) or when the placeholder lines were written out and the ink anchored
/// first (FUN_14094be00, each push its own entry); we fold everything pushed since `start`
/// (the depth before the action's first push) into one entry, up to each Push::Break, because
/// one key press should take one Undo (my decision, 2026-12-06). The fold runs no action, so the
/// page bytes after the edit, the Undo and the Redo are the app's for the same presses.
pub fn replay<T: 'static>(s: &mut crate::undo::Stack<T>, t: &mut T, steps: Vec<Push>, start: usize, wrap: impl Fn(Action) -> Box<dyn crate::undo::Edit<T>>) {
    let mut m = start;
    for p in steps {
        match p {
            Push::Fold(v) => {
                let k = s.mark();
                for a in v {
                    s.push(wrap(a), t);
                }
                s.fold(k);
            }
            Push::Merge(a) => s.push_and_merge(wrap(a), t),
            Push::Upkeep(a) => {
                if let Some(a) = a {
                    s.push(wrap(a), t);
                }
                s.fold_top(2);
            }
            Push::Break => {
                s.fold(m);
                m = s.mark();
            }
        }
    }
    s.fold(m);
}

/// One editor call's pushes in the app's order (docs/traces/text-mode.md B.4.6): the checkbox
/// manager's batches pushed while the call's action ran (they land under it), the action
/// (stack::push, or pushAndMerge when `merge`), then the manager's pending batch flushed at
/// the stack's changed().
fn staged(ed: &mut Editor, a: Option<Action>, merge: bool) -> Vec<Push> {
    let Some(a) = a else { return Vec::new() };
    let mut out: Vec<Push> = ed
        .take_nested()
        .into_iter()
        .map(|u| match u {
            Upkeep::Push(b) => Push::Fold(vec![b]),
            Upkeep::Fold(b) => Push::Upkeep(b),
        })
        .collect();
    out.push(if merge { Push::Merge(a) } else { Push::Fold(vec![a]) });
    if let Some(Upkeep::Fold(b)) = ed.flush_pending() {
        out.push(Push::Upkeep(b));
    }
    out
}

#[derive(Default)]
pub struct TextMode {
    /// cursorActive.
    pub active: bool,
    /// The page text mode is on, and the page's root text editor while the view lends it
    /// (the editor lives in the page's held scene, ui/document.rs with_text).
    pub page: Option<String>,
    pub ed: Option<Editor>,
    view: Option<(text::Doc, Option<text::Layout>)>,
    /// The cursor position and the selection anchor (textCursorIndex, textCursorAnchorIndex).
    pub cursor: usize,
    pub anchor: usize,
    /// The cursor controller's current item is the root text (controller +0x18, set by
    /// FUN_14094ddb0 on focus, a press or any cursor placing): focusRootDocument then leaves
    /// the cursor alone (FUN_14042c700). Nothing in text mode clears it; it goes with the
    /// page's scene (a page change).
    pub focused: bool,
    /// The format the next typed text takes when it differs from the text around it (the
    /// controller's pending FormatState, set by setTextStyle without a selection).
    pub pending: Option<(bool, bool)>,
    /// editingText: set by an edit, cleared by a cursor move; hides the formatting menu.
    pub editing: bool,
    /// TextFormattingMenu.expanded.
    pub menu_open: bool,
    /// When the cursor blink restarted (CursorBlinkManager.restart on every cursor move).
    blink: f64,
    /// mainMouse's click counting: count, when the 500 ms timer started, the first press.
    clicks: (u32, f64, Pos2),
    dragging: bool,
    /// The actions of the last edit, for the view to push onto the scene's action stack.
    pub pushed: Vec<Push>,
    /// Where the formatting menu was drawn last frame: presses there are the menu's.
    menu_rects: Vec<Rect>,
    /// The input method's preedit text at the cursor (setPreeditText, FUN_140934940): drawn
    /// there, never written to the text.
    pub preedit: Option<String>,
    /// ENHANCEMENT: the format bar (ui/fmtbar.rs), shown while text mode is on.
    pub bar: super::fmtbar::Bar,
    /// Scene +0x2e0, the items' rect (PageScene::items_rect), taken by the view as it lends
    /// the editor; the content rect +0x2c0 is it united with the text's box.
    pub content: Option<(f64, f64, f64, f64)>,
}

/// The cursor blink half period (Qt's default cursorFlashTime 1000 ms; inferred, the
/// CursorBlinkManager interval was not read).
const BLINK: f64 = 0.5;
/// mainMouse's click counter timeout and double-click distance (DocumentViewport.qml).
const CLICK_MS: f64 = 0.5;
const CLICK_DIST: f32 = 10.0;
/// The selection colour in the light theme (root-text.md 1.2): QColor(0x35, 0xa7, 0xff, 0x66).
const SELECTION: Color32 = Color32::from_rgba_premultiplied(0x15, 0x42, 0x66, 0x66);

impl TextMode {
    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    fn range(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    /// Leaves text mode (exitEditMode, textMode = false): the selection is cleared
    /// (clearSelectedText, FUN_14094bce0: the anchor goes to the cursor) and the cursor hidden
    /// (setCursorVisible(false), FUN_140954590 -> FUN_14093d590 clears +0x524). The cursor
    /// index, the placeholder lines and the controller's item stay, so the next entry finds
    /// the cursor where it was. The editor stays with the page.
    pub fn exit(&mut self) {
        self.active = false;
        self.anchor = self.cursor;
        self.menu_open = false;
        self.bar.foldout = false;
        self.pending = None;
    }

    /// Another page shown: the view's layout goes.
    pub fn forget(&mut self) {
        self.page = None;
        self.view = None;
        self.focused = false;
    }

    /// CursorBlinkManager.start() when cursorEnabled turns on: the cursor shown at once and
    /// the 500 ms timer restarted.
    pub fn start_blink(&mut self, now: f64) {
        self.blink = now;
    }

    /// The lent editor's state taken in: the layout again, the cursor kept inside the text,
    /// and the cursor an undo or redo left (FUN_140a4a2f0). The placeholder lines stay, as
    /// FUN_140a4a2f0's restore mode 0 keeps them (FUN_14094ddb0 with -1).
    /// APPROX(FUN_140953f40): an action with restore mode 1 zeroes them on undo and redo; which
    /// actions carry mode 1 (+0x14) was not mapped, so rmclient keeps them through every one.
    pub fn sync(&mut self) {
        if let Some(h) = self.ed.as_mut().and_then(|e| e.cursor_hint.take()) {
            self.cursor = h;
            self.anchor = h;
            self.focused = true;
        }
        self.refresh();
        self.clamp();
    }

    /// Keeps the cursor and anchor inside the text.
    fn clamp(&mut self) {
        let n = self.len();
        self.cursor = self.cursor.min(n);
        self.anchor = self.anchor.min(n);
    }

    fn refresh(&mut self) {
        self.view = self.ed.as_ref().map(|ed| {
            let d = ed.doc();
            let l = d.layout();
            (d, l)
        });
    }

    pub fn len(&self) -> usize {
        self.ed.as_ref().map_or(0, |e| e.len())
    }

    /// ensureRootDocument (DocumentViewport.qml:429-440): createRootDocument(Title) when the
    /// page has no root text, then focusRootDocument with no point (FUN_14094e950 ->
    /// FUN_1409311c0): the cursor at FUN_14093a750(R.left, R.bottom + 2 pitches, mode 1), R
    /// the content rect, and the overscroll as placeholder lines. With ink below the text
    /// that is the end of the text and a line per pitch down to one pitch below the ink; else
    /// the end. Without the app's fonts the end. When the cursor controller already has the
    /// root text (an earlier entry on this page's scene) focusRootDocument does nothing
    /// (FUN_14042c700): the cursor and the placeholder lines stay as text mode left them.
    pub fn ensure_root(&mut self) -> Edit {
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let created = ed.ensure_root();
        self.refresh();
        if self.focused && !created {
            self.clamp();
            return Edit::None;
        }
        self.focused = true;
        let pitch = self.view.as_ref().and_then(|(d, _)| d.line_pitch());
        let (c, over) = match (self.content_rect(), pitch) {
            (Some(r), Some(p)) => self.locate((r.0, r.1 + r.3 + 2.0 * p), Overscroll::Allowed),
            _ => (self.len(), 0),
        };
        self.cursor = c;
        self.anchor = c;
        self.set_lines(over);
        if created { Edit::Held } else { Edit::None }
    }

    /// The placeholder lines below the text (SceneTextItem +0x520, on the editor).
    pub fn lines(&self) -> usize {
        self.ed.as_ref().map_or(0, |e| e.placeholder)
    }

    fn set_lines(&mut self, n: usize) {
        if let Some(e) = self.ed.as_mut() {
            e.placeholder = n;
        }
    }

    /// Scene +0x2c0, the content rect: the items' rect (+0x2e0) united with the text item's
    /// box (FUN_1408a4b90 flag 2, FUN_14092e220), as (x, y, w, h). None without a layout.
    fn content_rect(&self) -> Option<(f64, f64, f64, f64)> {
        let (d, lay) = self.view.as_ref()?;
        let r = d.item_rect(lay.as_ref()?);
        match self.content {
            Some(c) => crate::sceneedit::unite(Some(c), r),
            None => Some(r),
        }
    }

    /// setCursorPosition's lambda (FUN_140434f40) at a scene point: p = FUN_14093a750 with
    /// `mode`, over = max(0, p - len), the cursor at p - over and `over` placeholder lines
    /// (FUN_14094ddb0 sets +0x520). Without the app's fonts the end of the text.
    fn locate(&self, p: (f64, f64), mode: Overscroll) -> (usize, usize) {
        let len = self.len();
        let Some((d, Some(lay))) = self.view.as_ref() else { return (len, 0) };
        let cb = self.content_rect().map_or(f64::MIN, |r| r.1 + r.3);
        let hit = d.point_index(lay, p, mode, cb).max(0) as usize;
        let over = hit.saturating_sub(len);
        (hit - over, over)
    }

    /// setCursorPosition(point, MoveAnchor, overscroll): the cursor and the placeholder lines
    /// at a scene point (the conversion paste, handwriting-selection.md 5.1).
    pub fn place_cursor(&mut self, p: (f64, f64), mode: Overscroll, now: f64) {
        let (c, over) = self.locate(p, mode);
        self.cursor = c;
        self.anchor = c;
        self.set_lines(over);
        self.focused = true;
        self.moved(now);
    }

    /// Whether the key's edit first writes out the placeholder lines and anchors the ink
    /// (FUN_14094be00, which the view runs on the scene before the key): typing at a collapsed
    /// cursor (FUN_14094d710: text, line break, Enter but in an empty list item, Tab's "\t"),
    /// setParagraphStyle and cycleParagraphStyle without a selection unless nothing is
    /// pending and the style is the same (FUN_140954780). A KeepAnchor move over placeholder
    /// lines writes them out too (FUN_140951c10), which `keep_anchor_first` tells.
    pub fn edits_at_cursor(&self, k: &Key) -> bool {
        if self.has_selection() {
            return false;
        }
        let Some(ed) = self.ed.as_ref() else { return false };
        let cur = ed.paragraph_style_at(self.cursor);
        match k {
            Key::Text(_) | Key::LineBreak => true,
            Key::Return => {
                let units = ed.units();
                let pos = self.cursor;
                let nl = u16::from(b'\n');
                let at_start = pos == 0 || units[pos - 1] == nl;
                let not_end = pos < units.len() && units[pos] != nl;
                // In an empty list item Enter only outdents (FUN_14092ffa0, no typing).
                !(Editor::is_list_style(cur) && at_start && !not_end)
            }
            // Tab types "\t" only with no placeholder lines and outside lists or indents.
            Key::Tab { back: false } => self.lines() == 0 && !ed.indents_selection(self.cursor, self.cursor, self.cursor),
            Key::SetStyle(s) => self.lines() > 0 || cur != *s,
            // Inferred: cycling a list style always changes it (its indent), any other style
            // only when it differs.
            Key::Style(s) => self.lines() > 0 || cur != *s || Editor::is_list_style(*s),
            _ => false,
        }
    }

    /// moveCursor with KeepAnchor over placeholder lines (FUN_140951c10): they are written out
    /// before the move.
    pub fn keep_anchor_first(&self, k: &Key) -> bool {
        matches!(k, Key::Move { keep: true, .. }) && self.lines() > 0
    }

    fn moved(&mut self, now: f64) {
        // FUN_140934940's "commit preedit text" on setCursorPosition and selectText drops it.
        self.preedit = None;
        self.editing = false;
        self.menu_open = false;
        self.blink = now;
        self.pending = None;
    }

    fn apply(&mut self, steps: Vec<Push>, now: f64) -> Edit {
        self.blink = now;
        let steps: Vec<Push> = steps.into_iter().filter(|p| !matches!(p, Push::Fold(v) if v.is_empty())).collect();
        if steps.is_empty() {
            return Edit::None;
        }
        self.editing = true;
        self.refresh();
        self.pushed.extend(steps);
        Edit::Pushed
    }

    /// One action pushed on its own, with the checkbox manager's pushes around it.
    fn one(&mut self, a: Option<Action>, now: f64) -> Edit {
        let steps = self.ed.as_mut().map_or_else(Vec::new, |ed| staged(ed, a, false));
        self.apply(steps, now)
    }

    /// FUN_140952940: the selection (if any) removed and `s` inserted at the cursor with the
    /// pending FormatState or the one there, then the range formats the insert needs, each
    /// its own push (folded into one entry by the caller).
    fn insert_action(&mut self, s: &str) -> Vec<Action> {
        let (a, b) = self.range();
        let Some(ed) = self.ed.as_mut() else { return Vec::new() };
        let mut acts: Vec<Action> = Vec::new();
        if a < b {
            let r = ed.remove(a, b);
            ed.stage(&mut acts, r);
        }
        let fmt = self.pending.take().unwrap_or_else(|| ed.format_at(a));
        let before = ed.len();
        let r = ed.insert(a, s, fmt);
        ed.stage(&mut acts, r);
        let to = a + (ed.len() - before);
        self.cursor = to;
        self.anchor = to;
        acts
    }

    /// handleKeyStroke (FUN_14094fad0): the insert, then after a typed space the auto-format
    /// (FUN_14094d080), its own undo step.
    fn type_text(&mut self, s: &str, now: f64) -> Edit {
        let a = self.insert_action(s);
        let first = self.apply(vec![Push::Fold(a)], now);
        if s != " " {
            return first;
        }
        let at = self.pushed.len();
        match self.auto_format(now) {
            Edit::None => first,
            e => {
                self.pushed.insert(at, Push::Break);
                e
            }
        }
    }

    /// FUN_14094d080 after a typed " ": a paragraph starting "*", "+" or "-" becomes a bullet
    /// list, "[]" a checkbox, "1." a numbered list, unless it already is a list. One macro: the
    /// trigger and the space removed, then the paragraph style set (FUN_140949960).
    fn auto_format(&mut self, now: f64) -> Edit {
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let units = ed.units();
        let c = self.cursor;
        if c == 0 || units[c - 1] != u16::from(b' ') {
            return Edit::None;
        }
        let nl = u16::from(b'\n');
        let sp = u16::from(b' ');
        let start = units[..c - 1].iter().rposition(|&u| u == sp || u == nl).map_or(0, |i| i + 1);
        let word = String::from_utf16_lossy(&units[start..c - 1]);
        if start != 0 && units[start - 1] != nl {
            return Edit::None;
        }
        if Editor::is_list_style(ed.paragraph_style_at(start)) {
            return Edit::None;
        }
        let style = match word.as_str() {
            "*" | "+" | "-" => ParagraphStyle::BULLET,
            "[]" => ParagraphStyle::CHECKBOX,
            "1." => ParagraphStyle::NUMBERED,
            _ => return Edit::None,
        };
        let mut acts: Vec<Action> = ed.remove(start, c).into_iter().collect();
        acts.extend(ed.set_paragraph_style(start, start, style));
        self.cursor = start;
        self.anchor = start;
        // FUN_140949960 pushes one SceneMacroAction; the checkbox manager's pushes from its
        // redo land under it.
        let m = if acts.len() > 1 { Some(Action::Group(acts)) } else { acts.pop() };
        self.one(m, now)
    }

    /// keyAction for one SceneKeyHandlerAction (docs/traces/text-mode.md C.2): typing,
    /// Enter, Backspace, Delete, word deletes, Tab, moves and the style shortcuts.
    pub fn key(&mut self, k: Key, now: f64) -> Edit {
        let Some(len) = self.ed.as_ref().map(|e| e.len()) else { return Edit::None };
        let units = self.ed.as_ref().map(|e| e.units()).unwrap_or_default();
        match k {
            Key::Text(s) => self.type_text(&s, now),
            // LineBreak: U+2028 typed as text (FUN_14092fb70 does not rewrite it).
            Key::LineBreak => self.type_text("\u{2028}", now),
            Key::Return => self.enter(now),
            // FUN_14093ba10: over placeholder lines Backspace takes one away, nothing else.
            Key::Backspace if !self.has_selection() && self.lines() > 0 => {
                self.set_lines(self.lines() - 1);
                self.blink = now;
                Edit::None
            }
            Key::Backspace => self.backspace(&units, now),
            Key::Delete => {
                if self.has_selection() {
                    return self.delete_selection(&units, now);
                }
                // FUN_140936510: at the end or over placeholder lines Delete does nothing.
                if self.cursor >= len || self.lines() > 0 {
                    return Edit::None;
                }
                let c = self.cursor;
                let Some(ed) = self.ed.as_mut() else { return Edit::None };
                // FUN_140952c90 direction 1: the separator and the image blocks after it
                // (FUN_140951730) as one SceneTextRemoveAction; else one grapheme forward, or
                // with FUN_140951b50 the emptied paragraph between image blocks and the
                // separator before it.
                let next = next_char(&units, c);
                let r = if let Some(b) = images_after(ed, &units, c) {
                    ed.remove(c, b)
                } else if around_image(ed, &units, c, next) {
                    self.cursor = c - 1;
                    self.anchor = c - 1;
                    ed.remove(c - 1, next)
                } else {
                    ed.remove_char(c, next, false)
                };
                self.one(r, now)
            }
            Key::DeleteWord { back } => {
                if self.has_selection() {
                    let (a, b) = self.range();
                    return self.remove_range(a, b, now);
                }
                // deleteText (FUN_14094cf50): FUN_140932150 with StartOfWord or EndOfWord.
                let Some(ed) = self.ed.as_ref() else { return Edit::None };
                let op = if back { Op::StartOfWord } else { Op::EndOfWord };
                let (a, b) = Doc::of(ed, &units).word_range(self.cursor, op);
                if a == b {
                    return Edit::None;
                }
                self.remove_range(a, b, now)
            }
            // indentParagraph and unindentParagraph do nothing over placeholder lines.
            Key::Tab { .. } if self.lines() > 0 => Edit::None,
            Key::Tab { back } => self.tab(back, &units, now),
            Key::Move { op, keep } => {
                let to = self.move_cursor(op, keep, &units);
                self.cursor = to;
                if !keep {
                    self.anchor = to;
                }
                self.moved(now);
                Edit::None
            }
            Key::SelectAll => {
                self.anchor = 0;
                self.cursor = len;
                self.moved(now);
                Edit::None
            }
            Key::SetStyle(s) => {
                let (a, b) = self.range();
                let r = self.ed.as_mut().and_then(|e| e.set_paragraph_style(a, b, s));
                self.one(r, now)
            }
            Key::Style(s) => self.paragraph_style(s, now),
            Key::Char(c) => self.char_style(c, now),
            // keyAction's Undo and Redo go to the scene's stack (the view's).
            Key::Undo | Key::Redo => Edit::None,
        }
    }

    /// FUN_1404428b0, where insertImageAsSceneItem puts its picture: with no selection the
    /// cursor, clamped to the text; with one, its start, after the selected text is removed
    /// (FUN_14094cf50 -> FUN_140952fc0, its own undo step).
    pub fn image_insert_pos(&mut self, now: f64) -> (usize, Edit) {
        let (a, b) = self.range();
        if a == b {
            return (self.cursor.min(self.len()), Edit::None);
        }
        (a, self.remove_range(a, b, now))
    }

    fn remove_range(&mut self, a: usize, b: usize, now: f64) -> Edit {
        let r = self.ed.as_mut().and_then(|e| e.remove(a, b));
        if r.is_some() {
            self.cursor = a;
            self.anchor = a;
        }
        self.one(r, now)
    }

    /// Backspace or Delete over a selection (handleKeyDelete): one remove of [lo, hi); when
    /// the range started a paragraph and ends inside one, the end paragraph's style is applied
    /// to the result if it differs from the style at the cursor before.
    fn delete_selection(&mut self, units: &[u16], now: f64) -> Edit {
        let (lo, hi) = self.range();
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let nl = u16::from(b'\n');
        let keep = hi != units.len() && units[hi] != nl && (lo == 0 || units[lo - 1] == nl);
        let saved = ed.paragraph_style_at(hi);
        let before = ed.paragraph_style_at(self.cursor);
        // FUN_140951b50 first: a whole paragraph between two image blocks goes with the
        // separator before it.
        let from = if lo < hi && around_image(ed, units, lo, hi) { lo - 1 } else { lo };
        let r = ed.remove(from, hi);
        let mut steps = staged(ed, r, false);
        if keep && before != saved {
            let r = ed.set_paragraph_style(lo, lo, saved);
            steps.extend(staged(ed, r, true));
        }
        self.cursor = lo;
        self.anchor = lo;
        self.apply(steps, now)
    }

    /// handleKeyDelete for Backspace (docs/traces/text-mode.md C.2c).
    fn backspace(&mut self, units: &[u16], now: f64) -> Edit {
        if self.has_selection() {
            return self.delete_selection(units, now);
        }
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let pos = self.cursor;
        let nl = u16::from(b'\n');
        let at_start = pos == 0 || units[pos - 1] == nl;
        let style = ed.paragraph_style_at(pos);
        // "backspace infront of list item, remove formatting": the paragraph becomes Paragraph.
        if at_start && Editor::is_list_style(style) {
            let r = ed.set_paragraph_style(pos, pos, ParagraphStyle::PARAGRAPH);
            return self.one(r, now);
        }
        if pos == 0 {
            return Edit::None;
        }
        // At the start of a non-empty paragraph after an empty one, its style survives.
        let keep = pos < units.len() && units[pos] != nl && units[pos - 1] == nl && (pos <= 1 || units[pos - 2] == nl);
        // FUN_140952c90 direction 0. After image blocks (FUN_140951530) they all go, with the
        // separator before them when a paragraph precedes, as one SceneTextRemoveAction.
        // Otherwise one grapheme as a SceneTextRemoveCharAction, unless it empties a paragraph
        // between two image blocks (FUN_140951b50): then the paragraph and the separator
        // before it go as a SceneTextRemoveAction.
        let mut to = prev_char(units, pos);
        let r = if let Some(a) = images_before(ed, units, pos) {
            to = a;
            ed.remove(a, pos)
        } else if around_image(ed, units, to, pos) {
            to -= 1;
            ed.remove(to, pos)
        } else {
            ed.remove_char(to, pos, true)
        };
        let mut steps = staged(ed, r, false);
        if keep && ed.paragraph_style_at(to) != style {
            let r = ed.set_paragraph_style(to, to, style);
            steps.extend(staged(ed, r, true));
        }
        self.cursor = to;
        self.anchor = to;
        self.apply(steps, now)
    }

    /// handleKeyEnter (FUN_14094f2d0): in an empty list item one level out (or Paragraph);
    /// else "\n" typed, and a list or a split paragraph carries its style to the new
    /// paragraph, a checkbox unchecked.
    fn enter(&mut self, now: f64) -> Edit {
        let Some(ed) = self.ed.as_ref() else { return Edit::None };
        let units = ed.units();
        let pos = self.cursor;
        let nl = u16::from(b'\n');
        let style = ed.paragraph_style_at(pos);
        let list = Editor::is_list_style(style);
        let at_start = pos == 0 || units[pos - 1] == nl;
        let not_end = pos < units.len() && units[pos] != nl;
        if list && at_start && !not_end {
            let (a, b) = self.range();
            let r = self.ed.as_mut().and_then(|e| e.set_paragraph_style(a, b, Editor::outdented(style)));
            return self.one(r, now);
        }
        let acts = self.insert_action("\n");
        if acts.is_empty() {
            return Edit::None;
        }
        let mut steps = vec![Push::Fold(acts)];
        if list || not_end {
            // "merge newline with formatting": pushAndMerge, one undo step with the insert
            // unless the checkbox manager pushed during its redo (then it joins that batch).
            let c = self.cursor;
            if let Some(ed) = self.ed.as_mut() {
                let r = ed.set_paragraph_style(c, c, Editor::unchecked(style));
                steps.extend(staged(ed, r, true));
            }
        }
        self.apply(steps, now)
    }

    /// Tab and Shift+Tab (indentParagraph / unindentParagraph): a list or an indented text
    /// paragraph changes its indent; otherwise Tab types "\t" and Shift+Tab deletes a "\t"
    /// before the cursor.
    fn tab(&mut self, back: bool, units: &[u16], now: f64) -> Edit {
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let (a, b) = (self.cursor.min(self.anchor), self.cursor.max(self.anchor));
        if ed.indents_selection(self.cursor, a, b) {
            let r = if back { ed.unindent(a, b) } else { ed.indent(a, b) };
            return self.one(r, now);
        }
        if !back {
            return self.type_text("\t", now);
        }
        if self.cursor > 0 && units[self.cursor - 1] == u16::from(b'\t') {
            return self.remove_range(self.cursor - 1, self.cursor, now);
        }
        Edit::None
    }

    /// copySelectedText (FUN_14042b970 -> FUN_14094bf40 mode 0): the selection's clipboard
    /// content, with the page it came from; nothing without a selection.
    pub fn copy(&self) -> Option<ClipText> {
        let (a, b) = self.range();
        let ed = self.ed.as_ref().filter(|_| a < b)?;
        let mut c = ed.clip_text(a, b);
        c.page = self.page.clone().unwrap_or_default();
        Some(c)
    }

    /// cutSelectedText (FUN_14094bf40 mode 1): the content, then the range removed
    /// (FUN_140952fc0, one SceneTextRemoveAction).
    pub fn cut(&mut self, now: f64) -> (Option<ClipText>, Edit) {
        let Some(c) = self.copy() else { return (None, Edit::None) };
        let (a, b) = self.range();
        (Some(c), self.remove_range(a, b, now))
    }

    /// pasteText's worker (FUN_140952250): content with no paragraphs is typed as one insert
    /// (FUN_140952940 with the plain text, no fold, no auto-format); else the stack's mark,
    /// FUN_1409502d0 (the selection removed by FUN_14094d710, then Editor::paste_clip) and the
    /// fold: one undo step. `keep` is KeepStyle (pasteText maps anything but MatchStyle to it).
    pub fn paste(&mut self, c: &ClipText, keep: bool, now: f64) -> Edit {
        if c.paras.is_empty() {
            if c.text.is_empty() {
                return Edit::None;
            }
            let a = self.insert_action(&c.text);
            return self.apply(vec![Push::Fold(a)], now);
        }
        let (a, b) = self.range();
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let mut acts: Vec<Action> = Vec::new();
        if a < b {
            let r = ed.remove(a, b);
            ed.stage(&mut acts, r);
        }
        // FUN_140930600 at the position: the pending format, else the one there.
        let cur = self.pending.take().unwrap_or_else(|| ed.format_at(a));
        let (more, end) = ed.paste_clip(a, &c.paras, keep, cur);
        acts.extend(more);
        self.cursor = end;
        self.anchor = end;
        self.apply(vec![Push::Fold(acts)], now)
    }

    /// The input method's preedit (inputMethodEvent FUN_140455b70 -> setPreeditText): shown at
    /// the cursor, no text written; empty clears it.
    pub fn set_preedit(&mut self, s: &str, now: f64) {
        self.preedit = (!s.is_empty()).then(|| s.to_string());
        self.blink = now;
    }

    /// The input method's commit (FUN_140455b70 -> replaceText FUN_1409537c0 with no
    /// replacement range): the selection removed, the text inserted line by line with the
    /// format at the cursor, each "\n" through handleKeyEnter (FUN_14094f2d0), all folded into
    /// one undo step since the transaction began (FUN_1408f3920), then the auto-format
    /// (FUN_14094d080) as its own. A single line is the same push as typing it.
    pub fn commit(&mut self, s: &str, now: f64) -> Edit {
        self.preedit = None;
        if s.is_empty() {
            return Edit::None;
        }
        let mut acts: Vec<Action> = Vec::new();
        for (k, line) in s.split('\n').enumerate() {
            if k > 0 {
                let before = self.pushed.len();
                self.enter(now);
                for p in self.pushed.drain(before..).collect::<Vec<_>>() {
                    match p {
                        Push::Fold(v) => acts.extend(v),
                        Push::Merge(a) | Push::Upkeep(Some(a)) => acts.push(a),
                        Push::Upkeep(None) | Push::Break => {}
                    }
                }
            }
            if !line.is_empty() {
                acts.extend(self.insert_action(line));
            }
        }
        let first = self.apply(vec![Push::Fold(acts)], now);
        let at = self.pushed.len();
        match self.auto_format(now) {
            Edit::None => first,
            e => {
                self.pushed.insert(at, Push::Break);
                e
            }
        }
    }

    /// Where the input method's candidate window goes, in scene units: the cursor (x, y, h).
    pub fn ime_cursor(&self) -> Option<(f64, f64, f64)> {
        self.active.then(|| self.cursor_scene()).flatten()
    }

    /// cycleParagraphStyle(type) on the paragraphs the cursor or selection touches.
    pub fn paragraph_style(&mut self, s: ParagraphStyle, now: f64) -> Edit {
        let (a, b) = self.range();
        let c = self.cursor;
        let r = self.ed.as_mut().and_then(|e| e.cycle_paragraph_style(a, b, c, s));
        self.one(r, now)
    }

    /// TextFormattingUtils.checkTextStyle's bold and italic: with a selection
    /// textSelectionStyles, FUN_1409412e0's "fully" over it (FUN_1409561a0 stores its first
    /// result there, _global.c:1603437-1603438); else textStyles, the pending format at the
    /// cursor or the format there (FUN_140930600).
    pub fn char_styles(&self) -> (bool, bool) {
        let (a, b) = self.range();
        let Some(ed) = self.ed.as_ref() else { return (false, false) };
        if a < b {
            return ed.range_format(a, b);
        }
        self.pending.unwrap_or_else(|| ed.format_at(a))
    }

    /// setTextStyle(Bold or Italic).
    pub fn char_style(&mut self, c: CharStyle, now: f64) -> Edit {
        let (a, b) = self.range();
        if a == b {
            if self.ed.is_none() {
                return Edit::None;
            }
            let cur = self.char_styles();
            self.pending = Some(match c {
                CharStyle::Bold => (!cur.0, cur.1),
                CharStyle::Italic => (cur.0, !cur.1),
            });
            return Edit::None;
        }
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let r = ed.toggle_char_style(a, b, c);
        self.one(r, now)
    }

    /// FUN_140938140(op, moveMode == MoveAnchor) with the placeholder lines: none, the move
    /// (target), and a Down that stays put adds the first line (when FUN_140936880 lets it,
    /// MoveAnchor only) and goes to the end. With some: Down (MoveAnchor) adds one while
    /// FUN_140936880 lets it; Up takes one away and on the last goes to the start of the line;
    /// Left (PreviousBlock too, not mapped here) takes one away; Start and WordLeft (and
    /// PreviousCharacter, PreviousWord, not mapped) drop them all and move; the rest do
    /// nothing. Inferred: the last block is left to right (rmclient lays out no right to left
    /// text), so Right and WordRight are the ones that do nothing. KeepAnchor moves find none
    /// here (the view writes them out first, keep_anchor_first).
    fn move_cursor(&mut self, op: Move, keep: bool, units: &[u16]) -> usize {
        let c = self.cursor;
        let n = self.lines();
        let mut to = c;
        if n == 0 {
            to = self.target(op, keep, units);
        } else {
            match op {
                Move::Down if !keep => {
                    if self.may_add_line(n) {
                        self.set_lines(n + 1);
                    }
                }
                Move::Up => {
                    self.set_lines(n - 1);
                    if n == 1 {
                        to = self.target(Move::StartOfLine, keep, units);
                    }
                }
                Move::Left => self.set_lines(n - 1),
                Move::Start | Move::WordLeft => {
                    self.set_lines(0);
                    to = self.target(op, keep, units);
                }
                _ => {}
            }
        }
        if self.lines() == 0 && to == c && op == Move::Down {
            if !keep && self.may_add_line(0) {
                self.set_lines(1);
            }
            to = units.len();
        }
        to
    }

    /// FUN_140936880 with `n` placeholder lines.
    fn may_add_line(&self, n: usize) -> bool {
        let (Some((d, Some(lay))), Some(r)) = (self.view.as_ref(), self.content_rect()) else { return false };
        d.may_add_line(lay, n, r.1 + r.3)
    }

    /// The cursor position a move operation (SceneTextItem::MoveOperation) goes to: QTextCursor
    /// and FUN_1409377f0's rules (crate::textcursor).
    fn target(&self, op: Move, keep: bool, units: &[u16]) -> usize {
        let len = units.len();
        let c = self.cursor;
        let Some(ed) = self.ed.as_ref() else { return c };
        let doc = Doc::of(ed, units);
        match op {
            // With a selection, Left and Right with MoveAnchor collapse it (QTextCursor's
            // Left/Right; inferred from Qt's behaviour); with KeepAnchor (Shift) they extend it
            // (FUN_140951c10 skips the move only for MoveAnchor, text-mode.md C.2e).
            Move::Left if !keep && self.has_selection() => return self.range().0,
            Move::Right if !keep && self.has_selection() => return self.range().1,
            Move::Left => return doc.moved(c, Op::Left),
            Move::Right => return doc.moved(c, Op::Right),
            Move::WordLeft => return doc.moved(c, Op::WordLeft),
            Move::WordRight => return doc.moved(c, Op::WordRight),
            Move::StartOfBlock => return doc.moved(c, Op::StartOfBlock),
            Move::EndOfBlock => return doc.moved(c, Op::EndOfBlock),
            Move::Start => return 0,
            Move::End => return len,
            _ => {}
        }
        let Some((d, Some(lay))) = self.view.as_ref() else { return c };
        match op {
            Move::StartOfLine | Move::EndOfLine => {
                let (x, y, h) = d.cursor_at(lay, c);
                let _ = x;
                let left = d.hit(lay, f64::MIN / 4.0, y + h / 2.0);
                let right = d.hit(lay, f64::MAX / 4.0, y + h / 2.0);
                if op == Move::StartOfLine { left } else { right }
            }
            // Up and Down from the layout, then FUN_1409377f0's image-block rule.
            Move::Up | Move::Down => {
                let (x, y, h) = d.cursor_at(lay, c);
                if op == Move::Up {
                    let to = if y - 1.0 < d.cursor_at(lay, 0).1 + 1.0 { 0 } else { d.hit(lay, x, y - h / 2.0) };
                    doc.laid(c, Laid::Up(to))
                } else {
                    let ny = y + h * 1.5;
                    let (_, ly, lh) = d.cursor_at(lay, len);
                    let to = if y + 1.0 > ly && (ly + lh) > 0.0 && y >= ly - 0.5 { len } else { d.hit(lay, x, ny) };
                    doc.laid(c, Laid::Down(to))
                }
            }
            _ => c,
        }
    }

    /// The cursor's scene point, for scrolling it into view.
    pub fn cursor_scene(&self) -> Option<(f64, f64, f64)> {
        let (d, lay) = self.view.as_ref()?;
        Some(self.caret(d, lay.as_ref()?))
    }

    /// The cursor as drawn (x, top, height): on the last placeholder line when there are any
    /// (FUN_1409342a0 mode 1), else at its position.
    fn caret(&self, d: &text::Doc, lay: &text::Layout) -> (f64, f64, f64) {
        match self.lines() {
            0 => d.cursor_at(lay, self.cursor),
            n => d.placeholder_cursor(lay, n).unwrap_or_else(|| d.cursor_at(lay, self.cursor)),
        }
    }

    /// textParagraphStyle: the style of the paragraph the cursor is in.
    pub fn current_style(&self) -> Option<ParagraphStyle> {
        self.ed.as_ref().map(|e| e.paragraph_style_at(self.cursor))
    }

    /// mainMouse onPressed on a note page with editing on: text mode on, cursor to the point
    /// (Shift keeps the anchor); within 500 ms the click counts up instead.
    pub fn press(&mut self, scene: (f64, f64), at: Pos2, shift: bool, now: f64) {
        if self.clicks.0 > 0 && (now - self.clicks.1 > CLICK_MS || at.distance(self.clicks.2) > CLICK_DIST) {
            self.clicks.0 = 0;
        }
        if self.clicks.0 == 0 {
            self.clicks = (0, now, at);
            // setCursorPosition(point, moveMode, OverscrollAllowed) (DocumentViewport.qml:944):
            // the overscroll only with MoveAnchor; KeepAnchor zeroes the placeholder lines.
            let mode = if shift { Overscroll::Not } else { Overscroll::Allowed };
            let (c, over) = self.locate(scene, mode);
            self.cursor = c;
            self.set_lines(over);
            self.focused = true;
            if !shift {
                self.anchor = self.cursor;
            }
            self.moved(now);
        }
        self.clicks.0 += 1;
        self.clicks.1 = now;
        self.dragging = false;
    }


    /// A drag with the button held, past the first click: the cursor follows with KeepAnchor.
    pub fn drag(&mut self, scene: (f64, f64), now: f64) {
        if self.clicks.0 != 1 {
            return;
        }
        self.dragging = true;
        // setCursorPosition(point, KeepAnchor) (DocumentViewport.qml:875): no overscroll.
        if matches!(self.view, Some((_, Some(_)))) {
            self.cursor = self.locate(scene, Overscroll::Not).0;
            self.set_lines(0);
            self.blink = now;
        }
    }

    /// onReleased: a second click selects the word (SelectToken), a third the paragraph
    /// (SelectBlock). Returns whether it was a single click without a drag (where the app
    /// then tries selectImageAtPoint).
    pub fn release(&mut self) -> bool {
        let single = self.clicks.0 == 1 && !self.dragging;
        let units = self.ed.as_ref().map(|e| e.units()).unwrap_or_default();
        match self.clicks.0 {
            2 => {
                let (a, b) = word_at(&units, self.cursor);
                self.anchor = a;
                self.cursor = b;
            }
            3 => {
                if let Some((d, _)) = self.view.as_ref() {
                    let (_, s, e) = d.block_at(self.cursor);
                    self.anchor = s;
                    self.cursor = e;
                }
            }
            _ => {}
        }
        self.dragging = false;
        single
    }

    /// resetClickState: the click count starts again.
    pub fn reset_clicks(&mut self) {
        self.clicks.0 = 0;
        self.dragging = false;
    }

    /// The selection and the blinking cursor over the page (FUN_14093bb80's selection and
    /// drawCursor, width 2), mapped by `to_view`.
    pub fn paint(&self, p: &egui::Painter, to_view: &dyn Fn(f64, f64) -> Pos2, scale: f64, now: f64) {
        if !self.active {
            return;
        }
        let Some((d, Some(lay))) = self.view.as_ref() else { return };
        if self.has_selection() {
            let (a, b) = self.range();
            for (x, y, w, h) in d.selection_rects(lay, a, b) {
                p.rect_filled(Rect::from_min_max(to_view(x, y), to_view(x + w, y + h)), 0.0, SELECTION);
            }
            return;
        }
        // CursorBlinkManager: visible while active and nothing is selected; blinks from the
        // last move or edit.
        if ((now - self.blink) / BLINK) as i64 % 2 == 1 {
            return;
        }
        let (x, y, h) = self.caret(d, lay);
        let top = to_view(x, y);
        // APPROX: the app lays the preedit into the line (QTextLayout::setPreeditArea, italic
        // and weight from the cursor's format); rmclient draws it over the text at the cursor,
        // underlined, in the UI font.
        if let Some(pre) = self.preedit.as_deref() {
            let font = egui::FontId::proportional(((h * scale) as f32 * 0.7).max(8.0));
            let g = p.layout_no_wrap(pre.to_string(), font, Color32::BLACK);
            let r = Rect::from_min_size(top, Vec2::new(g.size().x, (h * scale) as f32));
            p.rect_filled(r, 0.0, Color32::WHITE);
            p.galley(Pos2::new(top.x, r.bottom() - g.size().y), g, Color32::BLACK);
            p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, Color32::BLACK));
            return;
        }
        let w = (2.0 * scale).max(1.0) as f32;
        p.rect_filled(Rect::from_min_size(Pos2::new(top.x - w / 2.0, top.y), Vec2::new(w, (h * scale) as f32)), 0.0, Color32::BLACK);
    }

    /// Whether a point is on the formatting menu or the format bar.
    pub fn over_menu(&self, p: Pos2) -> bool {
        self.active && (self.menu_rects.iter().any(|r| r.contains(p)) || self.bar.over(p))
    }

    /// When the next blink flips, for a repaint.
    pub fn next_blink(&self, now: f64) -> Option<f64> {
        (self.active && !self.has_selection()).then(|| BLINK - (now - self.blink).rem_euclid(BLINK))
    }

    /// The paragraph rect of the cursor's paragraph in scene units (textParagraphBounds).
    pub fn paragraph_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let (d, lay) = self.view.as_ref()?;
        d.paragraph_rect(lay.as_ref()?, self.cursor)
    }

    /// TextFormattingMenu.qml: a 40 px button left of the paragraph (60 px off), shown while
    /// active and not typing; its foldout lists the seven styles, down when there is room.
    /// Returns the style picked.
    pub fn menu(&mut self, ui: &mut egui::Ui, view: Rect, to_view: &dyn Fn(f64, f64) -> Pos2, scale: f64) -> Option<ParagraphStyle> {
        self.menu_rects.clear();
        if !self.active || self.editing {
            return None;
        }
        let (x, y, _w, h) = self.paragraph_bounds()?;
        let size = 40.0;
        let left = to_view(x, y);
        let ph = (h * scale) as f32;
        let current = self.current_style();
        let offset = MENU.iter().find(|m| current.is_some_and(|c| c.matches_button(m.0))).map_or(7.0, |m| m.2);
        // Centre on a paragraph shorter than the button, else align by the style's baseline
        // offset; clamped into the viewport while the paragraph shows.
        let target = if ph < 24.0 { left.y - (size - ph) / 2.0 } else { left.y - 15.0 + offset * scale as f32 };
        let margin = 10.0;
        let by = (margin + view.min.y + (target + ph - size - margin - view.min.y).min(0.0)).max(target);
        let bx = (left.x - size - 30.0).max(view.min.x + margin);
        let button = Rect::from_min_size(Pos2::new(bx, by), Vec2::splat(size));
        self.menu_rects.push(button);
        let resp = ui.interact(button, ui.scope_id().with("text-format-menu"), egui::Sense::click());
        let p = ui.painter();
        if resp.hovered() || self.menu_open {
            p.rect_filled(button, 2.0, super::pal().button_face);
        }
        p.text(button.center(), egui::Align2::CENTER_CENTER, "\u{00b6}", egui::FontId::proportional(20.0), super::pal().ink);
        if resp.clicked() {
            self.menu_open = !self.menu_open;
        }
        if !self.menu_open {
            return None;
        }
        let total = (MENU.len() as f32 + 1.0) * size + 15.0;
        let down = by < view.max.y - total;
        let mut picked = None;
        for (i, (style, glyph, _)) in MENU.iter().enumerate() {
            let k = i as f32;
            let r = if down {
                Rect::from_min_size(Pos2::new(bx, by + size + 15.0 + k * size), Vec2::splat(size))
            } else {
                Rect::from_min_size(Pos2::new(bx, by - 15.0 - (k + 1.0) * size), Vec2::splat(size))
            };
            self.menu_rects.push(r);
            let resp = ui.interact(r, ui.scope_id().with(("text-format", i)), egui::Sense::click());
            let selected = current.is_some_and(|c| c.matches_button(*style));
            let fill = if resp.is_pointer_button_down_on() || selected {
                super::pal().toolbar_gray
            } else if resp.hovered() {
                super::pal().button_face
            } else {
                super::pal().surface
            };
            let p = ui.painter();
            p.rect(r, 2.0, fill, Stroke::new(1.0, super::pal().toolbar_gray), egui::StrokeKind::Inside);
            p.text(r.center(), egui::Align2::CENTER_CENTER, *glyph, egui::FontId::proportional(15.0), super::pal().ink);
            if resp.clicked() {
                picked = Some(*style);
            }
        }
        if picked.is_some() {
            self.menu_open = false;
        }
        picked
    }
}

impl TextMode {
    /// The lent editor's checkbox links (Scene::linkAt's fallback, crate::checkbox::links),
    /// from the current layout. None without an editor or the app's fonts.
    pub fn checkbox_links(&self) -> Option<Vec<crate::links::SceneLink>> {
        let (d, lay) = self.view.as_ref()?;
        Some(crate::checkbox::links(d, lay.as_ref()?))
    }

    /// toggleCheckboxByIndex(index) (FUN_140449870 for index >= 0, lambda FUN_140435200,
    /// FUN_140988a80): one SceneTextBatchParagraphFormatAction pushed with FUN_1408f3c70, its
    /// own undo step (its merge, 0x14043a970, refuses). A click is not a key action, so
    /// editingText (textEdited) and the cursor stay as the press left them.
    pub fn toggle_checkbox(&mut self, index: i32) -> Edit {
        if index < 0 {
            return Edit::None;
        }
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let Some(a) = ed.toggle_checkbox(index) else { return Edit::None };
        let steps = staged(ed, Some(a), false);
        self.refresh();
        self.pushed.extend(steps);
        Edit::Pushed
    }
}

/// The foldout, top to bottom (TextFormattingMenu.qml model): style, a stand-in for its icon,
/// and the per-style baseline offset.
const MENU: [(ParagraphStyle, &str, f32); 7] = [
    (ParagraphStyle::TITLE, "T1", 14.0),
    (ParagraphStyle::SUBHEADING, "T2", 10.0),
    (ParagraphStyle::SUBHEADING2, "T3", 7.0),
    (ParagraphStyle::PARAGRAPH, "\u{00b6}", 7.0),
    (ParagraphStyle::BULLET, "\u{2022}", 7.0),
    (ParagraphStyle::NUMBERED, "1.", 7.0),
    (ParagraphStyle::CHECKBOX, "\u{2610}", 7.0),
];

/// Cursor movements (SceneTextItem::MoveOperation, the ones the Windows key map produces).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    StartOfLine,
    EndOfLine,
    Start,
    End,
    StartOfBlock,
    EndOfBlock,
}

/// A key in text mode, as SceneKeyHandler maps it (FUN_140408d10, Windows flavour).
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Text(String),
    Return,
    LineBreak,
    Backspace,
    Delete,
    /// DeleteStartOfWord (back) or DeleteEndOfWord.
    DeleteWord { back: bool },
    Tab { back: bool },
    Move { op: Move, keep: bool },
    SelectAll,
    /// Ctrl+1 to Ctrl+4: setParagraphStyle.
    SetStyle(ParagraphStyle),
    /// Ctrl+5 to Ctrl+7 and the menu: cycleParagraphStyle.
    Style(ParagraphStyle),
    Char(CharStyle),
    /// Ctrl+Z (and Key_Undo); Ctrl+Y or Ctrl+Shift+Z (and Key_Redo).
    Undo,
    Redo,
}

/// The text-mode keys of one frame, from egui's events (docs/traces/text-mode.md C.1). Exact
/// modifier tests are exact, as the handler's are. Copy, cut and paste are not built here.
pub fn keys(i: &egui::InputState) -> Vec<Key> {
    let mut out = Vec::new();
    for e in &i.events {
        match e {
            egui::Event::Text(t) => {
                // KeyStroke: any text with the Ctrl bit clear.
                if !i.modifiers.ctrl && !i.modifiers.command && !t.is_empty() {
                    out.push(Key::Text(t.clone()));
                }
            }
            egui::Event::Key { key, pressed: true, modifiers: m, .. } => {
                use egui::Key as K;
                let only_ctrl = m.ctrl && !m.shift && !m.alt;
                let ctrl_shift = m.ctrl && m.shift && !m.alt;
                let keep = m.shift;
                let mv = |op| if m.alt { None } else { Some(Key::Move { op, keep }) };
                let k = match key {
                    K::Num1 if only_ctrl => Some(Key::SetStyle(ParagraphStyle::TITLE)),
                    K::Num2 if only_ctrl => Some(Key::SetStyle(ParagraphStyle::SUBHEADING)),
                    K::Num3 if only_ctrl => Some(Key::SetStyle(ParagraphStyle::SUBHEADING2)),
                    K::Num4 if only_ctrl => Some(Key::SetStyle(ParagraphStyle::PARAGRAPH)),
                    K::Num5 if only_ctrl => Some(Key::Style(ParagraphStyle::BULLET)),
                    K::Num6 if only_ctrl => Some(Key::Style(ParagraphStyle::NUMBERED)),
                    K::Num7 if only_ctrl => Some(Key::Style(ParagraphStyle::CHECKBOX)),
                    K::A if only_ctrl => Some(Key::SelectAll),
                    K::B if only_ctrl => Some(Key::Char(CharStyle::Bold)),
                    K::I if only_ctrl => Some(Key::Char(CharStyle::Italic)),
                    K::Z if only_ctrl => Some(Key::Undo),
                    K::Y if only_ctrl => Some(Key::Redo),
                    K::Z if ctrl_shift => Some(Key::Redo),
                    K::Enter if m.shift => Some(Key::LineBreak),
                    K::Enter => Some(Key::Return),
                    K::Tab => Some(Key::Tab { back: m.shift && !m.ctrl && !m.alt }),
                    K::Backspace if only_ctrl => Some(Key::DeleteWord { back: true }),
                    K::Backspace if ctrl_shift => Some(Key::DeleteWord { back: false }),
                    K::Backspace => Some(Key::Backspace),
                    K::Delete if only_ctrl => Some(Key::DeleteWord { back: false }),
                    K::Delete => Some(Key::Delete),
                    K::ArrowLeft => mv(if m.ctrl { Move::WordLeft } else { Move::Left }),
                    K::ArrowRight => mv(if m.ctrl { Move::WordRight } else { Move::Right }),
                    K::ArrowUp => mv(if m.ctrl { Move::StartOfBlock } else { Move::Up }),
                    K::ArrowDown => mv(if m.ctrl { Move::EndOfBlock } else { Move::Down }),
                    K::Home => mv(if m.ctrl { Move::Start } else { Move::StartOfLine }),
                    K::End => mv(if m.ctrl { Move::End } else { Move::EndOfLine }),
                    _ => None,
                };
                out.extend(k);
            }
            _ => {}
        }
    }
    out
}

/// The paragraphs as QTextBlocks: (start, length with the separator, image block). The last
/// block's length counts the document's closing separator, as QTextBlock::length does.
fn blocks(ed: &Editor) -> Vec<(usize, usize, bool)> {
    let p = ed.paragraphs();
    let end = ed.len() + 1;
    p.iter().enumerate().map(|(i, &(s, st))| (s, p.get(i + 1).map_or(end, |n| n.0) - s, st.kind == 4)).collect()
}

fn block_of(b: &[(usize, usize, bool)], pos: usize) -> usize {
    b.partition_point(|x| x.0 <= pos).saturating_sub(1)
}

/// FUN_140951530: `pos` starts a block that follows an image block (FUN_1408b5da0, kind 4),
/// with a paragraph separator before it ("Image block does not end with a newline" otherwise).
fn after_image(b: &[(usize, usize, bool)], units: &[u16], pos: usize) -> bool {
    let i = block_of(b, pos);
    b[i].0 == pos && i > 0 && b[i - 1].2 && units.get(pos.wrapping_sub(1)) == Some(&u16::from(b'\n'))
}

/// FUN_140951730: `pos` ends a block (before its separator) that an image block follows.
fn before_image(b: &[(usize, usize, bool)], units: &[u16], pos: usize) -> bool {
    let i = block_of(b, pos);
    pos == b[i].0 + b[i].1 - 1 && b.get(i + 1).is_some_and(|n| n.2) && units.get(pos) == Some(&u16::from(b'\n'))
}

/// FUN_140951b50(start, length): the range is a whole paragraph between two image blocks.
fn around_image(ed: &Editor, units: &[u16], a: usize, b: usize) -> bool {
    let bl = blocks(ed);
    a > 0 && after_image(&bl, units, a) && before_image(&bl, units, b)
}

/// FUN_140952c90's backward walk: the start of the range Backspace at `pos` removes when image
/// blocks come before it: every image block back to the first non-image one, plus that block's
/// separator when there is one.
fn images_before(ed: &Editor, units: &[u16], pos: usize) -> Option<usize> {
    let b = blocks(ed);
    if !after_image(&b, units, pos) {
        return None;
    }
    let mut j = block_of(&b, pos);
    let mut n = 0;
    while j > 0 && b[j - 1].2 {
        n += b[j - 1].1;
        j -= 1;
    }
    if j > 0 {
        n += 1;
    }
    Some(pos - n)
}

/// FUN_140952c90's forward walk: the end of the range Delete at `pos` removes when image blocks
/// follow: the separator and every image block up to the next non-image one. Inferred: when the
/// images run to the end, the closing separator QTextBlock::length counts is not removed.
fn images_after(ed: &Editor, units: &[u16], pos: usize) -> Option<usize> {
    let b = blocks(ed);
    if !before_image(&b, units, pos) {
        return None;
    }
    let mut j = block_of(&b, pos) + 1;
    let mut n = 1;
    while j < b.len() && b[j].2 {
        n += b[j].1;
        j += 1;
    }
    Some((pos + n).min(units.len()))
}

fn is_word(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn prev_char(u: &[u16], c: usize) -> usize {
    let c = c.min(u.len());
    if c >= 2 && (0xdc00..0xe000).contains(&u[c - 1]) && (0xd800..0xdc00).contains(&u[c - 2]) { c - 2 } else { c.saturating_sub(1) }
}

fn next_char(u: &[u16], c: usize) -> usize {
    if c + 1 < u.len() && (0xd800..0xdc00).contains(&u[c]) && (0xdc00..0xe000).contains(&u[c + 1]) { c + 2 } else { (c + 1).min(u.len()) }
}

/// The word around `c` (SelectToken): a run of word characters, else the one character.
fn word_at(u: &[u16], c: usize) -> (usize, usize) {
    let (mut a, mut b) = (c.min(u.len()), c.min(u.len()));
    while a > 0 && is_word(u[a - 1]) {
        a -= 1;
    }
    while b < u.len() && is_word(u[b]) {
        b += 1;
    }
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text mode on a fresh page (Title root), no fonts needed.
    fn on() -> TextMode {
        let mut t = TextMode::default();
        t.page = Some("p".into());
        t.ed = Some(Editor::open_page(None, true, &[7; 16]).unwrap());
        t.active = true;
        assert!(matches!(t.ensure_root(), Edit::Held));
        t
    }

    fn typed(t: &mut TextMode, s: &str) {
        for c in s.chars() {
            let k = if c == '\n' { Key::Return } else { Key::Text(c.to_string()) };
            t.key(k, 0.0);
        }
    }

    fn text(t: &TextMode) -> String {
        String::from_utf16_lossy(&t.ed.as_ref().unwrap().units())
    }

    fn style(t: &TextMode) -> ParagraphStyle {
        t.current_style().unwrap()
    }

    /// Ink below the text (the items' rect the view hands over): focusRootDocument puts the
    /// cursor at the end with placeholder lines (FUN_14093a750 mode 1); Backspace (FUN_14093ba10)
    /// and Left take one away and push nothing; Delete and Tab do nothing; Down adds lines while
    /// FUN_140936880 lets it; Up takes them away and on the last goes to the line's start; a
    /// Down that cannot move adds the first one again; Start drops them; a press below the text
    /// overscrolls, a Shift press zeroes them. Needs the app's fonts.
    #[test]
    fn placeholder_lines_below_the_text() {
        let mut t = on();
        typed(&mut t, "T");
        let Some((d, Some(lay))) = t.view.as_ref() else { return };
        let (x, y, _, h) = d.item_rect(lay);
        let p = d.line_pitch().unwrap();
        let ink = (x, y + h + 4.0 * p, 10.0, 10.0);
        t.content = Some(ink);
        // focusRootDocument on a scene whose controller has no item yet (a fresh page view).
        t.focused = false;
        t.ensure_root();
        let n0 = t.lines();
        assert_eq!(t.cursor, 1);
        assert!(n0 >= 4, "{n0}");
        // The cursor is drawn on the last placeholder line.
        let (_, cy, _) = t.cursor_scene().unwrap();
        assert!(cy > y + h + (n0 as f64 - 1.0) * p, "{cy}");
        assert!(matches!(t.key(Key::Backspace, 0.0), Edit::None));
        assert_eq!((t.lines(), text(&t).as_str()), (n0 - 1, "T"));
        t.key(Key::Move { op: Move::Left, keep: false }, 0.0);
        assert_eq!((t.lines(), t.cursor), (n0 - 2, 1));
        assert!(matches!(t.key(Key::Delete, 0.0), Edit::None));
        assert!(matches!(t.key(Key::Tab { back: false }, 0.0), Edit::None));
        assert!(matches!(t.key(Key::Tab { back: true }, 0.0), Edit::None));
        assert_eq!((t.lines(), text(&t).as_str()), (n0 - 2, "T"));
        let before = t.pushed.len();
        for _ in 0..20 {
            t.key(Key::Move { op: Move::Down, keep: false }, 0.0);
        }
        let most = t.lines();
        assert!(most >= n0, "{most} {n0}");
        let (d, lay) = match t.view.as_ref() {
            Some((d, Some(lay))) => (d, lay),
            _ => unreachable!(),
        };
        assert!(!d.may_add_line(lay, most, ink.1 + ink.3) && d.may_add_line(lay, most - 1, ink.1 + ink.3));
        for k in (0..most).rev() {
            t.key(Key::Move { op: Move::Up, keep: false }, 0.0);
            assert_eq!(t.lines(), k);
        }
        assert_eq!(t.cursor, 0, "the last Up goes to the start of the line");
        t.key(Key::Move { op: Move::Down, keep: false }, 0.0);
        assert_eq!((t.lines(), t.cursor), (0, 1), "Down moves to the end first");
        t.key(Key::Move { op: Move::Down, keep: false }, 0.0);
        assert_eq!((t.lines(), t.cursor), (1, 1), "then adds a line");
        t.key(Key::Move { op: Move::Down, keep: true }, 0.0);
        assert_eq!(t.lines(), 1, "KeepAnchor does not add one");
        t.key(Key::Move { op: Move::Start, keep: false }, 0.0);
        assert_eq!((t.lines(), t.cursor), (0, 0));
        assert_eq!(t.pushed.len(), before, "no edits");
        // A press far below the text, then a Shift press.
        let far = (x + 5.0, y + 50.0 * p);
        t.press(far, Pos2::ZERO, false, 10.0);
        assert_eq!((t.cursor, t.lines()), (1, n0));
        t.release();
        t.press(far, Pos2::new(100.0, 0.0), true, 20.0);
        assert_eq!((t.cursor, t.lines()), (1, 0));
        // No ink below: no placeholder lines.
        t.content = None;
        t.focused = false;
        t.ensure_root();
        assert_eq!((t.cursor, t.lines()), (1, 0));
    }

    /// "- " at a paragraph start makes a bullet (FUN_14094d080); Enter continues the list;
    /// Enter in the empty item ends it (Paragraph at indent 0).
    #[test]
    fn markdown_bullets_and_enter() {
        let mut t = on();
        typed(&mut t, "T\n- a\n");
        assert_eq!(text(&t), "T\na\n");
        assert_eq!(style(&t), ParagraphStyle::BULLET);
        let e = t.key(Key::Return, 0.0);
        assert!(matches!(e, Edit::Pushed) && matches!(t.pushed.last(), Some(Push::Fold(v)) if matches!(v[..], [Action::Paragraph { .. }])));
        assert_eq!(text(&t), "T\na\n");
        assert_eq!(style(&t), ParagraphStyle::PARAGRAPH);
    }

    /// Tab indents a list item and Shift+Tab undoes it; in a heading Tab types a tab.
    #[test]
    fn tab_indents_lists_only() {
        let mut t = on();
        typed(&mut t, "T");
        t.key(Key::Tab { back: false }, 0.0);
        assert_eq!(text(&t), "T\t");
        typed(&mut t, "\n[] x");
        assert_eq!(style(&t), ParagraphStyle::CHECKBOX);
        t.key(Key::Tab { back: false }, 0.0);
        assert_eq!(style(&t), ParagraphStyle { kind: 3, props: 0x011 });
        t.key(Key::Tab { back: true }, 0.0);
        assert_eq!(style(&t), ParagraphStyle::CHECKBOX);
        // Backspace at the item's start removes the list style, not a character.
        t.key(Key::Move { op: Move::Left, keep: false }, 0.0);
        t.key(Key::Backspace, 0.0);
        assert_eq!((text(&t), style(&t)), ("T\t\nx".to_string(), ParagraphStyle::PARAGRAPH));
        t.key(Key::Backspace, 0.0);
        assert_eq!(text(&t), "T\tx");
    }

    /// Tab on a list item that starts with tabs folds them into the indent: tabs - 1, the tabs
    /// removed in the same action (FUN_140a452d0, FUN_1408b6510); one undo restores both.
    #[test]
    fn tab_folds_leading_tabs() {
        let mut t = on();
        typed(&mut t, "T\n[] x");
        t.cursor = 2;
        t.anchor = 2;
        t.type_text("\t\t", 0.0);
        assert_eq!(text(&t), "T\n\t\tx");
        t.pushed.clear();
        t.key(Key::Tab { back: false }, 0.0);
        assert_eq!(text(&t), "T\nx");
        assert_eq!(style(&t), ParagraphStyle { kind: 3, props: 0x011 });
        assert!(matches!(&t.pushed[..], [Push::Fold(v)] if matches!(&v[..], [Action::Group(g)] if matches!(&g[..], [Action::Remove { .. }, Action::Paragraph { .. }]))));
        let mut s = crate::undo::Stack::new();
        let steps = std::mem::take(&mut t.pushed);
        let mut ed = t.ed.take().unwrap();
        replay(&mut s, &mut ed, steps);
        s.undo(&mut ed);
        assert_eq!(String::from_utf16_lossy(&ed.units()), "T\n\t\tx");
        assert_eq!(ed.paragraphs()[1].1, ParagraphStyle::CHECKBOX);
        s.redo(&mut ed);
        assert_eq!(String::from_utf16_lossy(&ed.units()), "T\nx");
    }

    /// A list style set over a paragraph that starts with tabs folds them too
    /// (FUN_140a451a0); a list over a list with IndentHandling 0 keeps its indent instead.
    #[test]
    fn list_style_folds_leading_tabs() {
        let mut t = on();
        typed(&mut t, "T\n\t\t\tx");
        t.key(Key::SetStyle(ParagraphStyle::BULLET), 0.0);
        assert_eq!(text(&t), "T\nx");
        assert_eq!(style(&t), ParagraphStyle { kind: 3, props: 2 });
    }

    /// Tab over a selection from a block start through its last non-space character indents
    /// a kind 2 paragraph (FUN_140955000); Shift+Tab on a Paragraph at indent 0 then takes one
    /// leading tab.
    #[test]
    fn tab_with_a_selection_indents_paragraphs() {
        let sub = |t: &mut TextMode| t.key(Key::SetStyle(ParagraphStyle::SUBHEADING), 0.0);
        let mut t = on();
        typed(&mut t, "T\nabc  ");
        sub(&mut t);
        t.anchor = 2;
        t.cursor = 5;
        t.key(Key::Tab { back: false }, 0.0);
        assert_eq!(text(&t), "T\nabc  ");
        assert_eq!(style(&t), ParagraphStyle { kind: 2, props: 0x103 });
        // Short of the last non-space character it types a tab over the selection.
        let mut t = on();
        typed(&mut t, "T\nabc");
        sub(&mut t);
        t.anchor = 2;
        t.cursor = 4;
        t.key(Key::Tab { back: false }, 0.0);
        assert_eq!(text(&t), "T\n\tc");
        // A Paragraph (from Backspace at a checkbox's start) that starts with a tab.
        let mut t = on();
        typed(&mut t, "T\n[] \tab");
        t.cursor = 2;
        t.anchor = 2;
        t.key(Key::Backspace, 0.0);
        assert_eq!(style(&t), ParagraphStyle::PARAGRAPH);
        t.anchor = 2;
        t.cursor = 5;
        t.key(Key::Tab { back: true }, 0.0);
        assert_eq!(text(&t), "T\nab");
        assert_eq!(style(&t), ParagraphStyle::PARAGRAPH);
    }

    /// Typing over a selection replaces it, as one undo step, with the cursor after the text;
    /// a space typed over a selection runs the auto-format check at the right place.
    #[test]
    fn typing_replaces_the_selection() {
        let mut t = on();
        typed(&mut t, "hello");
        t.anchor = 1;
        t.cursor = 4;
        typed(&mut t, "X");
        assert_eq!((text(&t), t.cursor, t.anchor), ("hXo".to_string(), 2, 2));
        assert!(matches!(t.pushed.last(), Some(Push::Fold(g)) if g.len() == 2));
        t.anchor = 0;
        t.cursor = 3;
        typed(&mut t, " ");
        assert_eq!((text(&t), t.cursor), (" ".to_string(), 1));
    }

    /// Ctrl+B with no selection sets the pending style; the next letters are bold.
    #[test]
    fn pending_bold_applies_to_typing() {
        let mut t = on();
        typed(&mut t, "a");
        t.key(Key::Char(CharStyle::Bold), 0.0);
        typed(&mut t, "bc");
        let ed = t.ed.as_ref().unwrap();
        assert_eq!((ed.format_at(1), ed.format_at(3)), ((false, false), (true, false)));
        assert_eq!(ed.range_format(1, 3), (true, false));
    }

    /// Copy takes the selection's text and paragraphs; cut also removes it as one step;
    /// paste of paragraphs is one folded step with the cursor after the text; plain text alone
    /// is typed.
    #[test]
    fn copy_cut_and_paste() {
        let mut t = on();
        typed(&mut t, "Ti\n- ab");
        t.anchor = 1;
        t.cursor = 5;
        let c = t.copy().unwrap();
        assert_eq!((c.text.as_str(), c.page.as_str(), c.paras.len()), ("i\nab", "p", 2));
        let n = t.pushed.len();
        let (cut, e) = t.cut(0.0);
        assert_eq!(cut.as_ref(), Some(&c));
        assert!(matches!(e, Edit::Pushed) && t.pushed.len() == n + 1);
        assert_eq!((text(&t), t.cursor), ("T".to_string(), 1));
        assert!(t.copy().is_none());
        t.paste(&c, true, 0.0);
        assert_eq!((text(&t), t.cursor, t.anchor), ("Ti\nab".to_string(), 5, 5));
        assert_eq!(style(&t), ParagraphStyle::BULLET);
        assert!(matches!(t.pushed.last(), Some(Push::Fold(v)) if v.len() > 1));
        t.paste(&ClipText { text: "x\ny".into(), ..Default::default() }, true, 0.0);
        assert_eq!((text(&t), t.cursor), ("Ti\nabx\ny".to_string(), 8));
    }

    /// Paste without formatting keeps the paragraph's style and types with the format there.
    #[test]
    fn paste_match_style_keeps_the_style_there() {
        let mut t = on();
        typed(&mut t, "T");
        let c = ClipText { text: "a".into(), page: String::new(), paras: vec![crate::textedit::ClipPara { style: ParagraphStyle::BULLET, frags: vec![("a".into(), crate::textedit::CODE_BOLD)] }] };
        t.paste(&c, false, 0.0);
        assert_eq!((text(&t), style(&t)), ("Ta".to_string(), ParagraphStyle::TITLE));
        assert_eq!(t.ed.as_ref().unwrap().format_at(2), (false, false));
    }

    /// The input method: a preedit writes nothing and goes on a move; a commit is typed like
    /// keys (one step, "\n" as Enter) and runs the auto-format.
    #[test]
    fn ime_preedit_and_commit() {
        let mut t = on();
        typed(&mut t, "T");
        let n = t.pushed.len();
        t.set_preedit("ni", 0.0);
        assert_eq!((text(&t), t.pushed.len(), t.preedit.as_deref()), ("T".to_string(), n, Some("ni")));
        t.key(Key::Move { op: Move::Left, keep: false }, 0.0);
        assert!(t.preedit.is_none());
        t.key(Key::Move { op: Move::End, keep: false }, 0.0);
        t.set_preedit("ni", 0.0);
        assert!(matches!(t.commit("\u{4f60}\n- ", 0.0), Edit::Pushed));
        assert_eq!((text(&t), style(&t), t.preedit.as_deref()), ("T\u{4f60}\n".to_string(), ParagraphStyle::BULLET, None));
        // The commit's step, then the auto-format's, a Push::Break between them.
        assert_eq!(t.pushed.len(), n + 3);
        assert!(matches!(t.pushed[n + 1], Push::Break));
    }

    /// A text action on a stack of the editor alone, as sceneedit::TextEdit is on the scene's.
    struct Step(Action, bool);

    impl crate::undo::Edit<Editor> for Step {
        fn redo(&mut self, ed: &mut Editor) {
            if !std::mem::take(&mut self.1) {
                ed.redo(&mut self.0);
            }
        }
        fn undo(&mut self, ed: &mut Editor) {
            ed.undo(&mut self.0);
        }
        fn merge(&mut self, next: &mut Box<dyn crate::undo::Edit<Editor>>) -> bool {
            let Some(n) = next.as_any().and_then(|a| a.downcast_mut::<Step>()) else { return false };
            crate::textedit::merge(&mut self.0, &n.0)
        }
        fn name(&self) -> &'static str {
            "text"
        }
        fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }
    }

    /// The app's undo entries for the pushes: each as pushed, nothing folded across them.
    fn app_replay(s: &mut crate::undo::Stack<Editor>, ed: &mut Editor, steps: Vec<Push>) {
        for p in steps {
            match p {
                Push::Fold(v) => {
                    let m = s.mark();
                    for a in v {
                        s.push(Box::new(Step(a, true)), ed);
                    }
                    s.fold(m);
                }
                Push::Merge(a) => s.push_and_merge(Box::new(Step(a, true)), ed),
                Push::Upkeep(a) => {
                    if let Some(a) = a {
                        s.push(Box::new(Step(a, true)), ed);
                    }
                    s.fold_top(2);
                }
                Push::Break => {}
            }
        }
    }

    /// rmclient's: the view's replay (super::replay, as ui/document.rs text_edited_from runs it).
    fn replay(s: &mut crate::undo::Stack<Editor>, ed: &mut Editor, steps: Vec<Push>) {
        let start = s.mark();
        super::replay(s, ed, steps, start, |a| Box::new(Step(a, true)));
    }

    fn cbs(indent: u32, state: u32) -> ParagraphStyle {
        ParagraphStyle { kind: 3, props: indent | 1 << 4 | state << 8 }
    }

    /// "[x] P" with "a" derived-checked under it, Enter at the end of "a": the new unchecked
    /// item gets its record and the walk up from it makes P partial, pushed as a batch while
    /// the new item's style ran, so the pushAndMerge joins that batch instead of the newline
    /// (B.4.6): two undo steps, ticks in the order insert, new item, P.
    #[test]
    fn enter_under_a_checked_parent_makes_it_partial() {
        let mut t = on();
        typed(&mut t, "T\n[] P\n");
        t.key(Key::Tab { back: false }, 0.0);
        typed(&mut t, "a");
        t.toggle_checkbox(2);
        assert_eq!(t.ed.as_ref().unwrap().paragraphs(), [(0, ParagraphStyle::TITLE), (2, cbs(0, 1)), (4, cbs(1, 3))]);
        t.pushed.clear();
        let c = t.ed.as_ref().unwrap().clock.counter;
        t.key(Key::Return, 0.0);
        let ed = t.ed.as_ref().unwrap();
        assert_eq!(ed.paragraphs(), [(0, ParagraphStyle::TITLE), (2, cbs(0, 2)), (4, cbs(1, 3)), (6, cbs(1, 0))]);
        let ticks = |p: &Push| match p {
            Push::Fold(v) => match &v[..] {
                [Action::Insert { first, .. }] => (0, first.counter),
                [Action::Paragraph { changes }] => (1, changes[0].3.counter),
                x => panic!("{x:?}"),
            },
            Push::Merge(Action::Paragraph { changes }) => (2, changes[0].3.counter),
            x => panic!("{x:?}"),
        };
        assert_eq!(t.pushed.iter().map(ticks).collect::<Vec<_>>(), [(0, c + 1), (1, c + 3), (2, c + 2)]);
        // P's state 2 writes the unchecked code 6 with fields 2 and 3.
        let f = ed.formats.iter().find(|e| e.timestamp.is_some_and(|ts| ts.counter == c + 3)).and_then(|e| e.format.clone()).unwrap();
        assert_eq!((f.style, f.field2, f.field3), (Some(6), Some(3), Some(0x210)));
        // On the app's stack: the newline alone, then the batch and the new item's style
        // together.
        let mut s = crate::undo::Stack::new();
        let steps = std::mem::take(&mut t.pushed);
        let mut ed = t.ed.take().unwrap();
        app_replay(&mut s, &mut ed, steps);
        s.undo(&mut ed);
        assert_eq!(String::from_utf16_lossy(&ed.units()), "T\nP\na\n");
        assert_eq!(ed.paragraphs(), [(0, ParagraphStyle::TITLE), (2, cbs(0, 1)), (4, cbs(1, 3)), (6, ParagraphStyle::PLAIN)]);
        s.undo(&mut ed);
        assert_eq!(String::from_utf16_lossy(&ed.units()), "T\nP\na");
        assert!(!s.undo_available());
        s.redo(&mut ed);
        s.redo(&mut ed);
        assert_eq!(ed.paragraphs().iter().map(|p| p.1).collect::<Vec<_>>(), [ParagraphStyle::TITLE, cbs(0, 2), cbs(1, 3), cbs(1, 0)]);
        assert_eq!(ed.checkboxes.recs.iter().map(|r| (r.index, r.parent)).collect::<Vec<_>>(), [(2, -1), (4, 2), (6, 2)]);
    }

    /// The same Enter on rmclient's stack (the UX-FIX in super::replay): one undo step, and the
    /// page written after the Enter, after the one Undo and after the one Redo is the page the
    /// app's two Undos and two Redos write.
    #[test]
    fn enter_under_a_checked_parent_is_one_undo_step_with_the_apps_bytes() {
        let setup = || {
            let mut t = on();
            typed(&mut t, "T\n[] P\n");
            t.key(Key::Tab { back: false }, 0.0);
            typed(&mut t, "a");
            t.toggle_checkbox(2);
            t.pushed.clear();
            t.key(Key::Return, 0.0);
            let steps = std::mem::take(&mut t.pushed);
            (t.ed.take().unwrap(), steps)
        };
        let run = |ours: bool| {
            let (mut ed, steps) = setup();
            let mut s = crate::undo::Stack::new();
            if ours {
                replay(&mut s, &mut ed, steps);
            } else {
                app_replay(&mut s, &mut ed, steps);
            }
            let done = ed.write_page().unwrap();
            let mut presses = 0;
            while s.undo(&mut ed) {
                presses += 1;
            }
            let undone = ed.write_page().unwrap();
            assert_eq!(String::from_utf16_lossy(&ed.units()), "T\nP\na");
            while s.redo(&mut ed) {}
            (presses, done, undone, ed.write_page().unwrap())
        };
        let (ours, app) = (run(true), run(false));
        assert_eq!((ours.0, app.0), (1, 2));
        assert!(ours.1 == app.1 && ours.2 == app.2 && ours.3 == app.3, "the same bytes");
    }

    /// Typing "- " on a new line: the space and the auto-format stay two undo steps on
    /// rmclient's stack too (Push::Break), so Undo first gives "- " back, as in the app.
    #[test]
    fn the_auto_format_stays_its_own_undo_step() {
        let mut t = on();
        typed(&mut t, "T\n-");
        t.pushed.clear();
        t.key(Key::Text(" ".into()), 0.0);
        assert_eq!(text(&t), "T\n");
        let mut s = crate::undo::Stack::new();
        let steps = std::mem::take(&mut t.pushed);
        let mut ed = t.ed.take().unwrap();
        replay(&mut s, &mut ed, steps);
        s.undo(&mut ed);
        assert_eq!(String::from_utf16_lossy(&ed.units()), "T\n- ");
        s.undo(&mut ed);
        assert_eq!(String::from_utf16_lossy(&ed.units()), "T\n-");
    }

    /// Tab moves an unchecked item under a checked one: the parent's new state goes through
    /// the pending map, pushed after the indent and folded with it into one undo step.
    #[test]
    fn tab_under_a_checked_parent_is_one_step_with_its_upkeep() {
        let mut t = on();
        typed(&mut t, "T\n[] P\nc");
        t.toggle_checkbox(2);
        t.pushed.clear();
        t.key(Key::Tab { back: false }, 0.0);
        assert!(matches!(&t.pushed[..], [Push::Fold(v), Push::Upkeep(Some(Action::Paragraph { .. }))] if matches!(v[..], [Action::Paragraph { .. }])));
        assert_eq!(t.ed.as_ref().unwrap().paragraphs()[1..], [(2, cbs(0, 0)), (4, cbs(1, 0))]);
        let mut s = crate::undo::Stack::new();
        let steps = std::mem::take(&mut t.pushed);
        let mut ed = t.ed.take().unwrap();
        replay(&mut s, &mut ed, steps);
        s.undo(&mut ed);
        assert!(!s.undo_available());
        assert_eq!(ed.paragraphs()[1..], [(2, cbs(0, 1)), (4, cbs(0, 0))]);
    }

    const IMAGE: ParagraphStyle = ParagraphStyle { kind: 4, props: 0 };

    /// "a", two image blocks, then "b" (positions: a 0, images 2 and 4, b 6).
    fn with_images() -> TextMode {
        let mut t = on();
        let ed = t.ed.as_mut().unwrap();
        ed.insert(0, "a\n\n\nb", (false, false)).unwrap();
        ed.insert_inline_image(2, "00000000-0000-0000-0000-000000000001").unwrap();
        ed.insert_inline_image(4, "00000000-0000-0000-0000-000000000002").unwrap();
        ed.set_paragraph_style(2, 4, IMAGE).unwrap();
        assert_eq!(ed.paragraphs().iter().map(|p| p.0).collect::<Vec<_>>(), [0, 2, 4, 6]);
        t
    }

    fn removes(t: &TextMode) -> Vec<(usize, usize)> {
        t.pushed
            .iter()
            .flat_map(|p| match p {
                Push::Fold(v) => v.clone(),
                _ => Vec::new(),
            })
            .filter_map(|a| match a {
                Action::Remove { pos, pieces, dir, .. } => Some((pos, pieces.iter().map(|p| p.units.len()).sum::<usize>() + if dir.is_some() { 100 } else { 0 })),
                _ => None,
            })
            .collect()
    }

    /// Backspace after image blocks takes them all and the separator before them
    /// (FUN_140952c90 with FUN_140951530): one SceneTextRemoveAction, "b" joins "a".
    #[test]
    fn backspace_after_image_blocks_removes_them() {
        let mut t = with_images();
        t.cursor = 6;
        t.anchor = 6;
        t.pushed.clear();
        t.key(Key::Backspace, 0.0);
        assert_eq!(text(&t), "ab");
        assert_eq!(t.cursor, 1);
        assert_eq!(removes(&t), [(1, 5)]);
    }

    /// Delete before image blocks takes the separator and the images (FUN_140951730).
    #[test]
    fn delete_before_image_blocks_removes_them() {
        let mut t = with_images();
        t.cursor = 1;
        t.anchor = 1;
        t.pushed.clear();
        t.key(Key::Delete, 0.0);
        assert_eq!(text(&t), "ab");
        assert_eq!(t.cursor, 1);
        assert_eq!(removes(&t), [(1, 5)]);
    }

    /// Emptying a paragraph between two image blocks removes the paragraph with the separator
    /// before it (FUN_140951b50), whichever key does it.
    #[test]
    fn emptying_a_paragraph_between_images_removes_it() {
        for k in [Key::Backspace, Key::Delete] {
            let mut t = on();
            let ed = t.ed.as_mut().unwrap();
            ed.insert(0, "\nx\n", (false, false)).unwrap();
            ed.insert_inline_image(0, "00000000-0000-0000-0000-000000000001").unwrap();
            ed.insert_inline_image(4, "00000000-0000-0000-0000-000000000002").unwrap();
            ed.set_paragraph_style(0, 0, IMAGE).unwrap();
            ed.set_paragraph_style(4, 4, IMAGE).unwrap();
            assert_eq!(ed.paragraphs().iter().map(|p| (p.0, p.1.kind)).collect::<Vec<_>>(), [(0, 4), (2, 1), (4, 4)]);
            let c = if k == Key::Backspace { 3 } else { 2 };
            t.cursor = c;
            t.anchor = c;
            t.pushed.clear();
            t.key(k, 0.0);
            assert_eq!(t.ed.as_ref().unwrap().paragraphs().iter().map(|p| (p.0, p.1.kind)).collect::<Vec<_>>(), [(0, 4), (2, 4)]);
            assert_eq!(t.cursor, 1);
            assert_eq!(removes(&t), [(1, 2)]);
        }
    }

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn word_at_takes_the_word() {
        let t = u("one two  three");
        assert_eq!(word_at(&t, 5), (4, 7));
    }

    /// Ctrl+Backspace and Ctrl+Delete remove FUN_140932150's range, apostrophes included.
    #[test]
    fn word_deletes_follow_the_app_rules() {
        let mut t = on();
        typed(&mut t, "we don't go");
        t.key(Key::DeleteWord { back: true }, 0.0);
        assert_eq!(text(&t), "we don't ");
        t.key(Key::DeleteWord { back: true }, 0.0);
        assert_eq!(text(&t), "we ");
        t.cursor = 0;
        t.anchor = 0;
        t.key(Key::DeleteWord { back: false }, 0.0);
        assert_eq!(text(&t), " ");
    }

    #[test]
    fn surrogate_pairs_move_as_one() {
        let t = u("a\u{1F600}b");
        assert_eq!(next_char(&t, 1), 3);
        assert_eq!(prev_char(&t, 3), 1);
    }
}
