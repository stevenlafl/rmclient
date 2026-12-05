//! The document view's text mode: DocumentView.qml `textMode` (DocumentViewport
//! `cursorActive`), the text cursor and selection, the keys the SceneView turns into
//! SceneKeyHandlerActions, and TextFormattingMenu.qml (docs/traces/text-mode.md).

use crate::text;
use crate::textedit::{Action, CharStyle, ClipText, Editor, ParagraphStyle};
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

    /// Leaves text mode (exitEditMode, textMode = false): the selection is cleared and the
    /// cursor hidden. The editor stays with the page.
    pub fn exit(&mut self) {
        self.active = false;
        self.anchor = self.cursor;
        self.menu_open = false;
        self.pending = None;
    }

    /// Another page shown: the view's layout goes.
    pub fn forget(&mut self) {
        self.page = None;
        self.view = None;
    }

    /// The lent editor's state taken in: the layout again, the cursor kept inside the text,
    /// and the cursor an undo or redo left (FUN_140a4a2f0).
    pub fn sync(&mut self) {
        if let Some(h) = self.ed.as_mut().and_then(|e| e.cursor_hint.take()) {
            self.cursor = h;
            self.anchor = h;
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
    /// page has no root text, then focusRootDocument.
    pub fn ensure_root(&mut self) -> Edit {
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let created = ed.ensure_root();
        let focus = ed.focus_position();
        self.cursor = focus;
        self.anchor = focus;
        self.refresh();
        if created { Edit::Held } else { Edit::None }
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

    /// One action pushed on its own.
    fn one(&mut self, a: Option<Action>, now: f64) -> Edit {
        self.apply(vec![Push::Fold(a.into_iter().collect())], now)
    }

    /// FUN_140952940: the selection (if any) removed and `s` inserted at the cursor with the
    /// pending FormatState or the one there, then the range formats the insert needs, each
    /// its own push (folded into one entry by the caller).
    fn insert_action(&mut self, s: &str) -> Vec<Action> {
        let (a, b) = self.range();
        let Some(ed) = self.ed.as_mut() else { return Vec::new() };
        let mut acts: Vec<Action> = Vec::new();
        if a < b {
            acts.extend(ed.remove(a, b));
        }
        let fmt = self.pending.take().unwrap_or_else(|| ed.format_at(a));
        let before = ed.len();
        match ed.insert(a, s, fmt) {
            Some(Action::Group(v)) => acts.extend(v),
            Some(x) => acts.push(x),
            None => {}
        }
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
        match self.auto_format(now) {
            Edit::None => first,
            e => e,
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
        // FUN_140949960 pushes one SceneMacroAction.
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
            Key::Backspace => self.backspace(&units, now),
            Key::Delete => {
                if self.has_selection() {
                    return self.delete_selection(&units, now);
                }
                if self.cursor >= len {
                    return Edit::None;
                }
                let c = self.cursor;
                let r = self.ed.as_mut().and_then(|e| e.remove_char(c, next_char(&units, c), false));
                self.one(r, now)
            }
            Key::DeleteWord { back } => {
                if self.has_selection() {
                    let (a, b) = self.range();
                    return self.remove_range(a, b, now);
                }
                let (a, b) = if back { (word_left(&units, self.cursor), self.cursor) } else { (self.cursor, word_right(&units, self.cursor)) };
                self.remove_range(a, b, now)
            }
            Key::Tab { back } => self.tab(back, &units, now),
            Key::Move { op, keep } => {
                let to = self.target(op, keep, &units);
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
        let mut steps = vec![Push::Fold(ed.remove(lo, hi).into_iter().collect())];
        if keep && before != saved {
            steps.extend(ed.set_paragraph_style(lo, lo, saved).map(Push::Merge));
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
        let to = prev_char(units, pos);
        let mut steps = vec![Push::Fold(ed.remove_char(to, pos, true).into_iter().collect())];
        if keep && ed.paragraph_style_at(to) != style {
            steps.extend(ed.set_paragraph_style(to, to, style).map(Push::Merge));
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
            // "merge newline with formatting": pushAndMerge, one undo step with the insert.
            let c = self.cursor;
            steps.extend(self.ed.as_mut().and_then(|e| e.set_paragraph_style(c, c, Editor::unchecked(style))).map(Push::Merge));
        }
        self.apply(steps, now)
    }

    /// Tab and Shift+Tab (indentParagraph / unindentParagraph): a list or an indented text
    /// paragraph changes its indent; otherwise Tab types "\t" and Shift+Tab deletes a "\t"
    /// before the cursor.
    fn tab(&mut self, back: bool, units: &[u16], now: f64) -> Edit {
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        let (a, b) = (self.cursor.min(self.anchor), self.cursor.max(self.anchor));
        if ed.indents(self.cursor) {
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
            acts.extend(ed.remove(a, b));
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
                        Push::Merge(a) => acts.push(a),
                    }
                }
            }
            if !line.is_empty() {
                acts.extend(self.insert_action(line));
            }
        }
        let first = self.apply(vec![Push::Fold(acts)], now);
        match self.auto_format(now) {
            Edit::None => first,
            e => e,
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

    /// setTextStyle(Bold or Italic).
    pub fn char_style(&mut self, c: CharStyle, now: f64) -> Edit {
        let (a, b) = self.range();
        let Some(ed) = self.ed.as_mut() else { return Edit::None };
        if a == b {
            let cur = self.pending.unwrap_or_else(|| ed.format_at(a));
            self.pending = Some(match c {
                CharStyle::Bold => (!cur.0, cur.1),
                CharStyle::Italic => (cur.0, !cur.1),
            });
            return Edit::None;
        }
        let r = ed.toggle_char_style(a, b, c);
        self.one(r, now)
    }

    /// The cursor position a move operation (SceneTextItem::MoveOperation) goes to.
    fn target(&self, op: Move, keep: bool, units: &[u16]) -> usize {
        let len = units.len();
        let c = self.cursor;
        let Some((d, Some(lay))) = self.view.as_ref() else {
            return match op {
                Move::Left if !keep && self.has_selection() => self.range().0,
                Move::Right if !keep && self.has_selection() => self.range().1,
                Move::Left => prev_char(units, c),
                Move::Right => next_char(units, c),
                Move::Start => 0,
                Move::End => len,
                _ => c,
            };
        };
        match op {
            // With a selection, Left and Right with MoveAnchor collapse it (QTextCursor's
            // Left/Right; inferred from Qt's behaviour); with KeepAnchor (Shift) they extend it
            // (FUN_140951c10 skips the move only for MoveAnchor, text-mode.md C.2e).
            Move::Left if !keep && self.has_selection() => self.range().0,
            Move::Right if !keep && self.has_selection() => self.range().1,
            Move::Left => prev_char(units, c),
            Move::Right => next_char(units, c),
            Move::WordLeft => word_left(units, c),
            Move::WordRight => word_right(units, c),
            Move::Start => 0,
            Move::End => len,
            Move::StartOfBlock | Move::EndOfBlock => {
                let (_, a, b) = d.block_at(c);
                if op == Move::StartOfBlock { a } else { b }
            }
            Move::StartOfLine | Move::EndOfLine => {
                let (x, y, h) = d.cursor_at(lay, c);
                let _ = x;
                let left = d.hit(lay, f64::MIN / 4.0, y + h / 2.0);
                let right = d.hit(lay, f64::MAX / 4.0, y + h / 2.0);
                if op == Move::StartOfLine { left } else { right }
            }
            Move::Up | Move::Down => {
                let (x, y, h) = d.cursor_at(lay, c);
                if op == Move::Up {
                    if y - 1.0 < d.cursor_at(lay, 0).1 + 1.0 { 0 } else { d.hit(lay, x, y - h / 2.0) }
                } else {
                    let ny = y + h * 1.5;
                    let (_, ly, lh) = d.cursor_at(lay, len);
                    if y + 1.0 > ly && (ly + lh) > 0.0 && y >= ly - 0.5 { len } else { d.hit(lay, x, ny) }
                }
            }
        }
    }

    /// The cursor's scene point, for scrolling it into view.
    pub fn cursor_scene(&self) -> Option<(f64, f64, f64)> {
        let (d, lay) = self.view.as_ref()?;
        Some(d.cursor_at(lay.as_ref()?, self.cursor))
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
            if let Some((d, Some(lay))) = self.view.as_ref() {
                self.cursor = d.hit(lay, scene.0, scene.1);
            } else {
                self.cursor = self.len();
            }
            if !shift {
                self.anchor = self.cursor;
            }
            self.moved(now);
        }
        self.clicks.0 += 1;
        self.clicks.1 = now;
        self.dragging = false;
    }

    /// The text position under a scene point: the layout's hit test, else the end of the text
    /// (APPROX without the app's fonts).
    pub fn pos_at(&self, scene: (f64, f64)) -> usize {
        match self.view.as_ref() {
            Some((d, Some(lay))) => d.hit(lay, scene.0, scene.1),
            _ => self.len(),
        }
    }

    /// A drag with the button held, past the first click: the cursor follows with KeepAnchor.
    pub fn drag(&mut self, scene: (f64, f64), now: f64) {
        if self.clicks.0 != 1 {
            return;
        }
        self.dragging = true;
        if let Some((d, Some(lay))) = self.view.as_ref() {
            self.cursor = d.hit(lay, scene.0, scene.1);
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
        let (x, y, h) = d.cursor_at(lay, self.cursor);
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

    /// Whether a point is on the formatting menu.
    pub fn over_menu(&self, p: Pos2) -> bool {
        self.active && self.menu_rects.iter().any(|r| r.contains(p))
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
        let Some(a) = self.ed.as_mut().and_then(|e| e.toggle_checkbox(index)) else { return Edit::None };
        self.refresh();
        self.pushed.push(Push::Fold(vec![a]));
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

/// QTextCursor WordLeft: back over spaces, then to the start of the word.
fn word_left(u: &[u16], c: usize) -> usize {
    let mut i = c.min(u.len());
    while i > 0 && !is_word(u[i - 1]) && u[i - 1] != u16::from(b'\n') {
        i -= 1;
    }
    if i == c && i > 0 && !is_word(u[i - 1]) {
        return i - 1;
    }
    while i > 0 && is_word(u[i - 1]) {
        i -= 1;
    }
    i
}

/// QTextCursor WordRight: to the end of the word, then over the spaces after it.
fn word_right(u: &[u16], c: usize) -> usize {
    let mut i = c;
    while i < u.len() && is_word(u[i]) {
        i += 1;
    }
    while i < u.len() && !is_word(u[i]) && u[i] != u16::from(b'\n') {
        i += 1;
    }
    if i == c { (c + 1).min(u.len()) } else { i }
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
        // The commit's step, then the auto-format's.
        assert_eq!(t.pushed.len(), n + 2);
    }

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn word_moves() {
        let t = u("one two  three");
        assert_eq!(word_right(&t, 0), 4);
        assert_eq!(word_right(&t, 4), 9);
        assert_eq!(word_left(&t, 9), 4);
        assert_eq!(word_left(&t, 4), 0);
        assert_eq!(word_at(&t, 5), (4, 7));
    }

    #[test]
    fn surrogate_pairs_move_as_one() {
        let t = u("a\u{1F600}b");
        assert_eq!(next_char(&t, 1), 3);
        assert_eq!(prev_char(&t, 3), 1);
    }
}
