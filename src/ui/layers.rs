//! LayersFoldout.qml (qml/client/desktop/document/): the document header's "Layers and
//! templates" foldout. It shows the scene's layers top first (the repeater is turned by 180
//! degrees), then the Text, Template and Background rows and "New layer"; every row turns
//! into one SceneController slot (docs/traces/layers.md). The shell applies the ops to the
//! page through crate::layers.

use super::palette::pal;
use crate::layers::{Layer, MAX_LAYERS};
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Stroke, Vec2};

/// LayerComponent's row (ark/controls/LayerComponent.qml) with the client tokens
/// (ark/tokens/Toolbar.qml primary.foldout): every padding and spacing is
/// foldout.layer.idle.container.spacing 8, and each eye and action button is a 24 px icon in
/// 8 px of padding (layer.idle.action.background spacing 8), so 40 square and the row
/// 8 + 40 + 8 = 56 tall. FoldoutItem ("New layer") is 16 + 24 + 16 = 56 (foldout.item
/// background verticalPadding 16).
const ROW_H: f32 = 56.0;
const PAD: f32 = 8.0;
const BUTTON: f32 = 40.0;
const ICON: f32 = 24.0;
/// The label's fixedWidth (LayerComponent.qml:124, 196 without accessibility).
const LABEL_W: f32 = 196.0;
/// The four action buttons (up, down, merge, trash) with their spacing.
const ACTIONS_W: f32 = 4.0 * BUTTON + 3.0 * PAD;
/// FoldoutItem: horizontalPadding 16, icon, itemSpacing 8, then the label.
const ITEM_PAD: f32 = 16.0;
/// Style.label.md: 14 px.
const LABEL_PX: f32 = 14.0;
/// QQuickItem's press-and-hold threshold (QStyleHints::mousePressAndHoldInterval, 800 ms).
const HOLD: f64 = 0.8;
/// Strings.defaultTemplateName (Strings.qml:13).
pub const DEFAULT_TEMPLATE: &str = "Blank";
/// Values.contentMargin (inferred 8: not traced here).
const CONTENT_MARGIN: f32 = 8.0;

/// What the foldout shows: the SceneLayersModel rows and the foldout's input properties,
/// as DocumentView.qml binds them.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub layers: Vec<Layer>,
    pub current: usize,
    pub background_visible: bool,
    pub root_document_visible: bool,
    /// rootDocumentAvailable: the page's root text has characters (rootDocumentLength > 0).
    pub root_document_available: bool,
    pub note_page: bool,
    pub note_book: bool,
    /// hasTemplate: notePage && noteBook && templateForPage(currentPage) !== "Blank".
    pub has_template: bool,
}

/// A slot call on the SceneController.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    AddLayer,
    SetCurrentLayer(usize),
    SetLayerVisible(usize, bool),
    MoveLayer(usize, i64),
    MergeLayerDown(usize),
    DeleteLayer(usize),
    SetLayerName(usize, String),
    SetBackgroundVisible(bool),
    SetRootDocumentVisible(bool),
}

#[derive(Default)]
pub struct Foldout {
    /// The row whose name is pressed, and when the press began (onTextPressAndHold).
    press: Option<(usize, f64)>,
    /// The inline rename: the layer and the text being edited, and whether it has had focus.
    rename: Option<(usize, String, bool)>,
    /// The layer selected on the last frame (onSelectedChanged hides the rename field).
    selected: Option<usize>,
    /// The state last read from the page, and what it was read from.
    cache: Option<(Key, State)>,
}

/// An op, or Close: a press outside the foldout closes it (ArkControls.Foldout, a popup).
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Op(Op),
    Close,
}

/// The eye button of a row (the first item of LayerComponent's left Row).
pub fn eye_rect(row: Rect) -> Rect {
    Rect::from_min_size(Pos2::new(row.min.x + PAD, row.min.y + PAD), Vec2::splat(BUTTON))
}

/// Action button `k` (0 up, 1 down, 2 merge, 3 trash) of a layer row; hidden buttons keep
/// their place (opacity 0).
pub fn action_rect(row: Rect, k: usize) -> Rect {
    let x = row.max.x - PAD - ACTIONS_W + k as f32 * (BUTTON + PAD);
    Rect::from_min_size(Pos2::new(x, row.min.y + PAD), Vec2::splat(BUTTON))
}

/// A LayerComponent.Button's icon colour and background for its ButtonBase state (disabled,
/// then hover or down; the layer buttons are never `selected`).
fn button_state(r: &egui::Response, disabled: bool) -> (egui::Color32, Option<egui::Color32>) {
    if disabled {
        (pal().divider, None)
    } else if r.is_pointer_button_down_on() {
        (pal().item_text_strong, Some(pal().item_down))
    } else if r.hovered() {
        (pal().item_text_strong, Some(pal().item_hover))
    } else {
        (pal().item_text, None)
    }
}

impl Foldout {
    /// The foldout's width: its content's implicit width (Foldout has no padding). A layer row
    /// is 8 + (40 + 8 + 196) + 8 + 8 + actions + 8, the actions 4 x 40 + 3 x 8 when a layer
    /// can be deleted (two or more layers) and empty otherwise; FoldoutItem's "New layer" is
    /// narrower than either.
    pub fn width(s: &State) -> f32 {
        let actions = if s.layers.len() > 1 { ACTIONS_W } else { 0.0 };
        4.0 * PAD + BUTTON + PAD + LABEL_W + actions
    }

    /// The foldout's height for `s`.
    pub fn height(s: &State) -> f32 {
        let rows = s.layers.len() + s.root_document_available as usize + s.has_template as usize + (!s.note_page && !s.note_book) as usize + 1;
        rows as f32 * ROW_H
    }

    /// Where the foldout sits under the layers button (DocumentView.qml layersFoldout x/y):
    /// centred on the button, moved left when it would pass the header's right edge.
    pub fn place(button: Rect, header_right: f32, width: f32) -> Pos2 {
        let x = button.center().x - width / 2.0;
        Pos2::new(x.min(header_right - width - 2.0 * CONTENT_MARGIN), button.max.y)
    }

    /// Draws the foldout with its top left corner at `pos` and returns what happened.
    pub fn ui(&mut self, ui: &mut egui::Ui, pos: Pos2, s: &State, now: f64) -> Vec<Out> {
        let mut out = Vec::new();
        let w = Self::width(s);
        let rect = Rect::from_min_size(pos, Vec2::new(w, Self::height(s)));
        let p = ui.painter().clone();
        // foldout.container: fill #f9f6f1, a 0.5 px #d2cabc border, radius 2.
        p.rect(rect, 2.0, pal().light, Stroke::new(0.5, pal().divider), egui::StrokeKind::Outside);
        // Blocks clicks through to the page under it.
        ui.interact(rect, ui.scope_id().with("layers-bg"), Sense::click_and_drag());
        // onSelectedChanged hides the renamed row's field when that row's selection changes.
        if let Some(prev) = self.selected.replace(s.current)
            && prev != s.current
            && self.rename.as_ref().is_some_and(|r| r.0 == prev || r.0 == s.current)
        {
            self.rename = None;
        }
        let count = s.layers.len();
        let mut y = rect.min.y;
        for i in (0..count).rev() {
            let row = Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::new(w, ROW_H));
            y += ROW_H;
            self.layer_row(ui, row, s, i, now, &mut out);
        }
        // The Text, Template and Background rows: LayerComponents with no actions. The
        // Template row's actionDelegate is the template button, but its actionsModel is an
        // empty ListModel (LayersFoldout.qml:243-247), so no button is made.
        let mut simple = |ui: &mut egui::Ui, label: &str, visible: bool, toggle: Op, name_op: Option<Op>| {
            let row = Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::new(w, ROW_H));
            y += ROW_H;
            if eye(ui, row, label, visible) {
                out.push(Out::Op(toggle.clone()));
            }
            let name = name_rect(row);
            let r = ui.interact(name, ui.scope_id().with(("layers-name", label)), Sense::click());
            ui.painter().text(name.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(LABEL_PX), pal().item_text);
            // The Template row's name and the row itself emit chooseTemplateSelected, which
            // no handler in the desktop QML connects (docs/traces/layers.md 4).
            if r.clicked()
                && let Some(op) = &name_op
            {
                out.push(Out::Op(op.clone()));
            }
        };
        if s.root_document_available {
            let t = Op::SetRootDocumentVisible(!s.root_document_visible);
            simple(ui, "Text", s.root_document_visible, t.clone(), Some(t));
        }
        if s.has_template {
            simple(ui, "Template", s.background_visible, Op::SetBackgroundVisible(!s.background_visible), None);
        }
        if !s.note_page && !s.note_book {
            let t = Op::SetBackgroundVisible(!s.background_visible);
            simple(ui, "Background", s.background_visible, t.clone(), Some(t));
        }
        // newLayerRow: a FoldoutItem with its top divider (FoldoutDivider, 1 px #d2cabc). At
        // the limit it stays enabled and only ignores the click (LayersFoldout.qml:284-290),
        // so it still takes hover and press fills.
        let row = Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::new(w, ROW_H));
        let limit = count >= MAX_LAYERS;
        let (icon, label) = if limit { ("information_circle", "Limit of 5 layers reached") } else { ("plus_circle", "New layer") };
        let r = ui.interact(row, ui.scope_id().with("layers-new"), Sense::click());
        let (colour, fill) = button_state(&r, false);
        if let Some(f) = fill {
            ui.painter().rect_filled(row, 0.0, f);
        }
        ui.painter().line_segment([row.left_top(), row.right_top()], Stroke::new(1.0, pal().divider));
        super::icons::paint(ui, icon, Pos2::new(row.min.x + ITEM_PAD + ICON / 2.0, row.center().y), ICON, colour);
        ui.painter().text(Pos2::new(row.min.x + ITEM_PAD + ICON + PAD, row.center().y), Align2::LEFT_CENTER, label, FontId::proportional(LABEL_PX), colour);
        if r.clicked() && !limit {
            out.push(Out::Op(Op::AddLayer));
        }
        let outside = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
        if outside {
            out.push(Out::Close);
        }
        if self.press.is_some() || self.rename.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
        out
    }

    fn layer_row(&mut self, ui: &mut egui::Ui, row: Rect, s: &State, i: usize, now: f64, out: &mut Vec<Out>) {
        let l = &s.layers[i];
        let count = s.layers.len();
        let selected = s.current == i;
        // LayerComponent's states are Idle and Selected only: no hover fill on the row; the
        // selected one takes foldout.item's selected fill and label colour.
        if selected {
            ui.painter().rect_filled(row, 0.0, pal().item_selected);
        }
        let label_colour = if selected { pal().item_text_strong } else { pal().item_text };
        // LayerComponent (ark/controls/LayerComponent.qml) is a button whose eye, name and
        // action buttons each take their own presses, so the row's onPressed fires only on the
        // rest of the row, at the press (setCurrentLayer, which ticks even on the current
        // layer, FUN_1408aa470).
        let whole = ui.interact(row, ui.scope_id().with(("layers-row", i)), Sense::click());
        if whole.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
            out.push(Out::Op(Op::SetCurrentLayer(i)));
        }
        if eye(ui, row, &format!("layer {i}"), l.visible) {
            out.push(Out::Op(Op::SetLayerVisible(i, !l.visible)));
        }
        // SceneLayersModel roles 0x105 to 0x108 (FUN_14045bdb0).
        let up = i + 1 < count;
        let down = i > 0;
        let merge = i > 0;
        let trash = count > 1;
        let actions: [(&str, &str, bool, bool, Op); 4] = [
            ("up", "arrow_up", count == 1, !up, Op::MoveLayer(i, i as i64 + 1)),
            ("down", "arrow_down", count == 1, !down, Op::MoveLayer(i, i as i64 - 1)),
            ("merge", "merge", !merge, !merge, Op::MergeLayerDown(i)),
            ("delete", "trashcan", !trash, !trash, Op::DeleteLayer(i)),
        ];
        // `if (!layerTrashEnabled) return;` leaves the model empty: no buttons at all.
        let n = if trash { actions.len() } else { 0 };
        let name = name_rect(row);
        for (k, (key, icon, hidden, disabled, op)) in actions.into_iter().take(n).enumerate() {
            let b = action_rect(row, k);
            if hidden {
                continue;
            }
            let r = ui.interact(b, ui.scope_id().with(("layers-act", i, key)), if disabled { Sense::hover() } else { Sense::click() });
            let (colour, fill) = button_state(&r, disabled);
            if let Some(f) = fill {
                ui.painter().rect_filled(b, 2.0, f);
            }
            super::icons::paint(ui, icon, b.center(), ICON, colour);
            if r.clicked() {
                out.push(Out::Op(op));
            }
        }
        if let Some((idx, text, focused)) = self.rename.as_mut().filter(|r| r.0 == i) {
            let _ = idx;
            let id = ui.scope_id().with(("layers-rename", i));
            let edit = ui.put(name, egui::TextEdit::singleline(text).id(id).font(FontId::proportional(LABEL_PX)));
            if !*focused {
                edit.request_focus();
                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                    let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
                    st.cursor.set_char_range(Some(all));
                    st.store(ui.ctx(), id);
                }
                *focused = true;
            } else if edit.lost_focus() {
                // onAccepted on Enter; any other focus loss just hides the field.
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    out.push(Out::Op(Op::SetLayerName(i, text.clone())));
                }
                self.rename = None;
            }
            return;
        }
        let r = ui.interact(name, ui.scope_id().with(("layers-name", i)), Sense::click_and_drag());
        ui.painter().with_clip_rect(name).text(name.left_center(), Align2::LEFT_CENTER, &l.name, FontId::proportional(LABEL_PX), label_colour);
        if r.is_pointer_button_down_on() {
            let (_, t0) = *self.press.get_or_insert((i, now));
            if now - t0 >= HOLD {
                // The name's MouseArea onPressAndHold -> onTextPressAndHold: the field shows
                // the name, all selected, without selecting the layer; no click follows.
                self.press = None;
                self.rename = Some((i, l.name.clone(), false));
                return;
            }
        } else if self.press.is_some_and(|(p, _)| p == i) {
            self.press = None;
        }
        // The name's MouseArea onClicked -> onTextClicked: setCurrentLayer.
        if r.clicked() {
            out.push(Out::Op(Op::SetCurrentLayer(i)));
        }
    }
}

/// The row's label: after the eye and the Row's spacing, 196 wide. APPROX: Qt elides the
/// middle of a longer name (Text.ElideMiddle); rmclient clips it.
fn name_rect(row: Rect) -> Rect {
    Rect::from_min_size(Pos2::new(row.min.x + PAD + BUTTON + PAD, row.min.y), Vec2::new(LABEL_W, ROW_H))
}

/// The row's visibility button (LayerComponent visibleIcon: eye or eye_closed); true when
/// clicked. The icon tells the state; its colour follows the button state only.
fn eye(ui: &mut egui::Ui, row: Rect, key: &str, visible: bool) -> bool {
    let b = eye_rect(row);
    let r = ui.interact(b, ui.scope_id().with(("layers-eye", key)), Sense::click());
    let (colour, fill) = button_state(&r, false);
    if let Some(f) = fill {
        ui.painter().rect_filled(b, 2.0, f);
    }
    super::icons::paint(ui, if visible { "eye" } else { "eye_closed" }, b.center(), ICON, colour);
    r.clicked()
}

/// What the foldout state was computed from: the page id, the held bytes' length and the page
/// file's modification time, so the page is parsed again only when one of them changes.
type Key = (String, Option<usize>, Option<std::time::SystemTime>);

impl super::App {
    /// The current page's scene as the controller holds it: the held scene when there is one,
    /// else the page file (DocumentView::disk_scene: a legacy file as its migration leaves it,
    /// with that scene's clock), else a new scene (FUN_1408a6080 gives an empty scene "Layer 1";
    /// APPROX: at the default paper size, as template_task does).
    fn layer_page(&self) -> Option<crate::layers::Page> {
        let d = self.document.as_ref()?;
        let pid = &d.doc.pages.get(d.current)?.0;
        let open = |b: &[u8]| match crate::layers::Page::open(b, &self.author, false) {
            Ok(p) => Some(p),
            Err(e) => {
                log::warn!("layers: page {pid} does not read: {e:#}");
                None
            }
        };
        if let Some(b) = d.doc.pending.get(pid) {
            return open(b);
        }
        match d.disk_scene(pid) {
            Ok((b, floor)) => open(&b).map(|mut p| {
                p.raise_clock(floor);
                p
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => open(&crate::pageedit::blank_page_layout(&self.author, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1)),
            Err(e) => {
                log::warn!("layers: page {pid} does not read: {e:#}");
                None
            }
        }
    }

    fn layer_key(&self) -> Option<Key> {
        let d = self.document.as_ref()?;
        let pid = d.doc.pages.get(d.current)?.0.clone();
        let held = d.doc.pending.get(&pid).map(|b| b.len());
        let mtime = std::fs::metadata(d.doc.dir.join(&d.id).join(format!("{pid}.rm"))).and_then(|m| m.modified()).ok();
        Some((pid, held, mtime))
    }

    fn layer_state(&self, p: &crate::layers::Page) -> Option<State> {
        let d = self.document.as_ref()?;
        let note_page = d.note_page();
        let note_book = !d.doc.is_pdf && !d.doc.is_epub;
        Some(State {
            layers: p.layers(),
            current: p.current(),
            background_visible: crate::layers::background_visible(&p.file),
            root_document_visible: crate::layers::root_document_visible(&p.file),
            root_document_available: crate::layers::root_document_length(&p.file) > 0,
            note_page,
            note_book,
            has_template: note_page && note_book && d.doc.templates.get(d.current).is_none_or(|t| t != DEFAULT_TEMPLATE),
        })
    }

    /// The foldout over the document view while it is visible.
    pub(super) fn layers_foldout(&mut self, ui: &mut egui::Ui, now: f64) {
        let Some(d) = self.document.as_mut() else { return };
        if d.layers.is_none() {
            return;
        }
        // layersButton.onVisibleChanged: a hidden button hides the foldout.
        let Some(button) = d.layers_button else {
            d.layers = None;
            return;
        };
        let key = self.layer_key();
        let cached = self.document.as_ref().and_then(|d| d.layers.as_ref()).and_then(|f| f.cache.clone()).filter(|(k, _)| Some(k) == key.as_ref());
        let state = match cached {
            Some((_, s)) => s,
            None => {
                let Some(s) = self.layer_page().and_then(|p| self.layer_state(&p)) else {
                    if let Some(d) = self.document.as_mut() {
                        d.layers = None;
                    }
                    return;
                };
                if let (Some(k), Some(f)) = (key, self.document.as_mut().and_then(|d| d.layers.as_mut())) {
                    f.cache = Some((k, s.clone()));
                }
                s
            }
        };
        let pos = Foldout::place(button, ui.max_rect().right(), Foldout::width(&state));
        let Some(f) = self.document.as_mut().and_then(|d| d.layers.as_mut()) else { return };
        let outs = f.ui(ui, pos, &state, now);
        for o in outs {
            match o {
                // A press on the button itself is its click, which toggles the foldout.
                Out::Close => {
                    let on_button = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| button.contains(p));
                    if !on_button && let Some(d) = self.document.as_mut() {
                        d.layers = None;
                    }
                }
                Out::Op(op) => self.layer_op(op, now),
            }
        }
    }

    /// One SceneController slot on the current page: the action runs on the page's scene, which
    /// stays held and joins the store set (changed() -> onModifiedPageId, FUN_140565180), as
    /// for every scene edit. An action whose initialize refuses changes nothing.
    pub(super) fn layer_op(&mut self, op: Op, now: f64) {
        log::debug!("layers: {op:?}");
        let Some(mut page) = self.layer_page() else { return };
        let ok = match &op {
            Op::AddLayer => page.add_layer(),
            Op::SetCurrentLayer(i) => page.set_current(*i),
            Op::SetLayerVisible(i, v) => page.set_visible(*i, *v),
            Op::MoveLayer(i, to) => page.move_layer(*i, *to),
            Op::MergeLayerDown(i) => page.merge_down(*i),
            Op::DeleteLayer(i) => page.delete_layer(*i),
            Op::SetLayerName(i, n) => page.set_name(*i, n),
            Op::SetBackgroundVisible(v) => page.set_background_visible(*v),
            Op::SetRootDocumentVisible(v) => page.set_root_document_visible(*v),
        };
        if !ok {
            return;
        }
        let bytes = page.bytes();
        let Some(d) = self.document.as_mut() else { return };
        let Some(pid) = d.doc.pages.get(d.current).map(|p| p.0.clone()) else { return };
        d.legacy_base(&pid);
        d.doc.pending.insert(pid, bytes);
        d.page_edited();
        if let Some(f) = d.layers.as_mut() {
            f.cache = None;
        }
        let cur = d.current;
        self.defer_page(cur, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lines::Id;

    fn state(n: usize) -> State {
        State {
            layers: (0..n).map(|i| Layer { node: Id { author: 1, counter: 10 + i as u64 }, name: format!("Layer {}", i + 1), visible: true }).collect(),
            current: n - 1,
            background_visible: true,
            root_document_visible: true,
            root_document_available: false,
            note_page: true,
            note_book: true,
            has_template: true,
        }
    }

    /// One frame of the foldout at (0, 0) with `events`; returns its outputs and the texts drawn.
    fn frame(f: &mut Foldout, s: &State, t: f64, events: Vec<egui::Event>) -> (Vec<Out>, Vec<(String, Rect)>) {
        let ctx = egui::Context::default();
        frame_in(&ctx, f, s, t, events)
    }

    fn frame_in(ctx: &egui::Context, f: &mut Foldout, s: &State, t: f64, events: Vec<egui::Event>) -> (Vec<Out>, Vec<(String, Rect)>) {
        let input = egui::RawInput { time: Some(t), events, screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 800.0))), ..Default::default() };
        let mut outs = Vec::new();
        let mut out = ctx.run_ui(input, |ui| outs = f.ui(ui, Pos2::ZERO, s, t));
        out.textures_delta.clear();
        let texts = out
            .shapes
            .into_iter()
            .filter_map(|c| match c.shape {
                egui::epaint::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => None,
            })
            .collect();
        (outs, texts)
    }

    fn click(ctx: &egui::Context, f: &mut Foldout, s: &State, t: f64, at: Pos2) -> Vec<Out> {
        let b = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut v = frame_in(ctx, f, s, t, vec![egui::Event::PointerMoved(at)]).0;
        v.extend(frame_in(ctx, f, s, t + 0.01, vec![b(true)]).0);
        v.extend(frame_in(ctx, f, s, t + 0.02, vec![b(false)]).0);
        v
    }

    fn at(texts: &[(String, Rect)], label: &str) -> Pos2 {
        texts.iter().find(|t| t.0 == label).unwrap_or_else(|| panic!("{label}: {texts:?}")).1.center()
    }

    #[test]
    fn rows_show_layers_top_first_then_template_then_new_layer() {
        let (_, texts) = frame(&mut Foldout::default(), &state(2), 1.0, vec![]);
        let order: Vec<&str> = texts.iter().map(|t| t.0.as_str()).filter(|t| t.chars().any(char::is_alphabetic)).collect();
        assert_eq!(order, ["Layer 2", "Layer 1", "Template", "New layer"]);
        // A PDF page: no template row, the Background row instead.
        let mut s = state(1);
        s.note_page = false;
        s.note_book = false;
        s.has_template = false;
        s.root_document_available = true;
        let (_, texts) = frame(&mut Foldout::default(), &s, 1.0, vec![]);
        let order: Vec<&str> = texts.iter().map(|t| t.0.as_str()).filter(|t| t.chars().any(char::is_alphabetic)).collect();
        assert_eq!(order, ["Layer 1", "Text", "Background", "New layer"]);
    }

    /// The row whose label is `label`, from the drawn texts.
    fn row_of(texts: &[(String, Rect)], s: &State, label: &str) -> Rect {
        let y = at(texts, label).y;
        Rect::from_min_size(Pos2::new(0.0, y - ROW_H / 2.0), Vec2::new(Foldout::width(s), ROW_H))
    }

    #[test]
    fn a_single_layer_has_no_actions_and_five_reach_the_limit() {
        let ctx = egui::Context::default();
        let mut f = Foldout::default();
        let s = state(1);
        let (_, texts) = frame_in(&ctx, &mut f, &s, 0.5, vec![]);
        // One layer: no action model, so the foldout is only as wide as the label row, and a
        // press where a trash button would be only selects the layer (onPressed).
        assert_eq!(Foldout::width(&s), 276.0);
        assert_eq!(Foldout::width(&state(2)), 460.0);
        let row = row_of(&texts, &s, "Layer 1");
        assert_eq!(click(&ctx, &mut f, &s, 0.6, Pos2::new(row.max.x - 20.0, row.center().y)), [Out::Op(Op::SetCurrentLayer(0))]);
        let s = state(5);
        let (_, texts) = frame_in(&ctx, &mut f, &s, 1.0, vec![]);
        let p = at(&texts, "Limit of 5 layers reached");
        assert!(click(&ctx, &mut f, &s, 2.0, p).is_empty());
        let s = state(4);
        let (_, texts) = frame_in(&ctx, &mut f, &s, 3.0, vec![]);
        let p = at(&texts, "New layer");
        assert_eq!(click(&ctx, &mut f, &s, 4.0, p), [Out::Op(Op::AddLayer)]);
    }

    #[test]
    fn clicks_map_to_the_controller_slots() {
        let ctx = egui::Context::default();
        let mut f = Foldout::default();
        let s = state(3);
        let (_, texts) = frame_in(&ctx, &mut f, &s, 1.0, vec![]);
        assert_eq!(click(&ctx, &mut f, &s, 2.0, at(&texts, "Layer 1")), [Out::Op(Op::SetCurrentLayer(0))]);
        // A press on the row outside its buttons and name: onPressed, at the press.
        let row = Pos2::new(3.0, at(&texts, "Layer 1").y);
        assert_eq!(click(&ctx, &mut f, &s, 2.5, row), [Out::Op(Op::SetCurrentLayer(0))]);
        // The template name emits chooseTemplateSelected, which nothing handles, and the
        // Template row has no template button (its action model is empty).
        assert!(click(&ctx, &mut f, &s, 3.0, at(&texts, "Template")).is_empty());
        let t = row_of(&texts, &s, "Template");
        assert!(click(&ctx, &mut f, &s, 3.5, action_rect(t, 3).center()).is_empty());
        // Row "Layer 2" (index 1): its trash, merge and up buttons.
        let l2 = row_of(&texts, &s, "Layer 2");
        assert_eq!(click(&ctx, &mut f, &s, 4.0, action_rect(l2, 3).center()), [Out::Op(Op::DeleteLayer(1))]);
        assert_eq!(click(&ctx, &mut f, &s, 5.0, action_rect(l2, 2).center()), [Out::Op(Op::MergeLayerDown(1))]);
        assert_eq!(click(&ctx, &mut f, &s, 6.0, action_rect(l2, 0).center()), [Out::Op(Op::MoveLayer(1, 2))]);
        assert_eq!(click(&ctx, &mut f, &s, 6.5, action_rect(l2, 1).center()), [Out::Op(Op::MoveLayer(1, 0))]);
        // The top layer cannot move up: a disabled button, so the press reaches the row.
        let l3 = row_of(&texts, &s, "Layer 3");
        assert_eq!(click(&ctx, &mut f, &s, 6.8, action_rect(l3, 0).center()), [Out::Op(Op::SetCurrentLayer(2))]);
        // The eyes: a layer's toggles its visibility, the template's the background.
        assert_eq!(click(&ctx, &mut f, &s, 6.9, eye_rect(l2).center()), [Out::Op(Op::SetLayerVisible(1, false))]);
        assert_eq!(click(&ctx, &mut f, &s, 7.0, eye_rect(t).center()), [Out::Op(Op::SetBackgroundVisible(false))]);
        // A press outside closes it.
        let outs = click(&ctx, &mut f, &s, 8.0, Pos2::new(700.0, 700.0));
        assert_eq!(outs.first(), Some(&Out::Close));
    }

    #[test]
    fn press_and_hold_on_a_name_renames_on_enter() {
        let ctx = egui::Context::default();
        let mut f = Foldout::default();
        let s = state(2);
        let (_, texts) = frame_in(&ctx, &mut f, &s, 1.0, vec![]);
        let p = at(&texts, "Layer 2");
        let b = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame_in(&ctx, &mut f, &s, 1.1, vec![egui::Event::PointerMoved(p)]);
        frame_in(&ctx, &mut f, &s, 1.2, vec![b(true)]);
        frame_in(&ctx, &mut f, &s, 1.5, vec![]);
        frame_in(&ctx, &mut f, &s, 2.1, vec![]);
        assert!(f.rename.is_some(), "held 900 ms");
        frame_in(&ctx, &mut f, &s, 2.2, vec![b(false)]);
        frame_in(&ctx, &mut f, &s, 2.3, vec![]);
        let key = |k, pressed| egui::Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        // The name is all selected, so typing replaces it.
        frame_in(&ctx, &mut f, &s, 2.4, vec![egui::Event::Text("Ink".into())]);
        let (outs, _) = frame_in(&ctx, &mut f, &s, 2.5, vec![key(egui::Key::Enter, true)]);
        assert_eq!(outs, [Out::Op(Op::SetLayerName(1, "Ink".into()))]);
        assert!(f.rename.is_none());
    }

    /// The shell: an op holds the page and joins the store set, the store writes it, a later op
    /// reads the stored file without counting a second load, and View > Hide template runs
    /// setBackgroundVisible with the QML's text and state.
    #[test]
    fn a_layer_op_holds_the_page_and_the_store_set_writes_it() {
        use crate::layers as L;
        use crate::lines::{BlockBody, File};
        use crate::ui::actions::{A, props};
        const D: &str = "6f0d6a6e-0000-4000-8000-00000000a7e1";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-layers-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Lines\n").unwrap();
        let mut app = super::super::App::new(tx, rx, crate::engine::SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        app.client_edit = true;
        let p = props(A::HideTemplate, &app.ctx());
        assert_eq!((p.text, p.visible, p.enabled), ("Hide template", true, true));

        app.layer_op(Op::AddLayer, 1.0);
        let d = app.document.as_ref().unwrap();
        let held = File::read(&d.doc.pending["A"]).unwrap();
        assert_eq!(L::layers(&held).len(), 2);
        assert_eq!(d.stores, ["A".to_string()]);
        let rm = dir.join(D).join("A.rm");
        assert!(!rm.exists(), "held for the store set");
        app.document_timers(&ctx, 1000.0);
        let loads = |f: &File| {
            f.blocks.iter().find_map(|b| match &b.body {
                BlockBody::PageStats(s) => s.fields[0],
                _ => None,
            })
        };
        let stored = File::read(&std::fs::read(&rm).unwrap()).unwrap();
        assert_eq!(L::layers(&stored).len(), 2);
        assert!(app.document.as_ref().unwrap().doc.pending.is_empty());

        app.layer_op(Op::SetLayerName(1, "Ink".into()), 1001.0);
        let d = app.document.as_ref().unwrap();
        let held = File::read(&d.doc.pending["A"]).unwrap();
        assert_eq!(L::layers(&held)[1].name, "Ink");
        // The second edit reads back the page the first stored: the scene's loads, one below
        // the file's, so a second store in the same open writes the same count.
        assert_eq!(loads(&held).map(|n| n + 1), loads(&stored), "one load per open");
        app.document_timers(&ctx, 2000.0);
        let again = File::read(&std::fs::read(&rm).unwrap()).unwrap();
        assert_eq!(loads(&again), loads(&stored), "one load per open");

        app.run(&ctx, A::HideTemplate);
        let held = File::read(&app.document.as_ref().unwrap().doc.pending["A"]).unwrap();
        assert!(!L::background_visible(&held));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A legacy version 5 page opens through the migration (lines_legacy::migrated_scene): a
    /// layer op holds the migrated scene, its new IDs start one above the migration's tick M
    /// (the clock the scene stands at, not in the bytes of a page with no lines), and the store
    /// set writes it as version 6 with our author at index 1, Conversion 1:1 migrated, loads 1.
    #[test]
    fn a_legacy_page_is_edited_as_its_migration_and_stored_as_version_6() {
        use crate::layers as L;
        use crate::lines::{BlockBody, File, Id};
        const D: &str = "6f0d6a6e-0000-4000-8000-00000000a7e3";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-layers-legacy-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 2, "pages": ["A", "B"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(D).join("A.rm"), crate::lines_legacy::sample_v5(0)).unwrap();
        std::fs::write(dir.join(D).join("B.rm"), crate::lines_legacy::sample_v5(2)).unwrap();
        let mut app = super::super::App::new(tx, rx, crate::engine::SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        app.client_edit = true;
        let me = app.author;
        // Page A has no lines: M is 0:14, nowhere in the bytes; the new layer is node 1:15.
        app.layer_op(Op::AddLayer, 1.0);
        let held = File::read(&app.document.as_ref().unwrap().doc.pending["A"]).unwrap();
        assert_eq!(L::layers(&held).iter().map(|l| l.node).collect::<Vec<_>>(), [Id { author: 0, counter: 11 }, Id { author: 1, counter: 15 }]);
        let rm = dir.join(D).join("A.rm");
        assert!(crate::lines_legacy::legacy_version(&std::fs::read(&rm).unwrap()).is_some(), "held until the store set");
        app.document_timers(&ctx, 1000.0);
        let bytes = std::fs::read(&rm).unwrap();
        assert!(bytes.starts_with(b"reMarkable .lines file, version=6"));
        let f = File::read(&bytes).unwrap();
        assert_eq!(f.authors().map(|a| (a.index, a.uuid)).collect::<Vec<_>>(), [(1, me)]);
        let conv = f.blocks.iter().find_map(|b| match &b.body {
            BlockBody::Conversion(c) => Some((c.id, c.is_device, c.field3)),
            _ => None,
        });
        assert_eq!(conv, Some((Some(Id { author: 1, counter: 1 }), Some(0), Some(1))));
        let loads = f.blocks.iter().find_map(|b| match &b.body {
            BlockBody::PageStats(s) => s.fields[0],
            _ => None,
        });
        assert_eq!(loads, Some(1));
        assert_eq!(L::layers(&f).len(), 2);

        // Page B's two lines, 0:14 and 0:15, carry M (0:16) as their last change; the new layer
        // is 1:17.
        app.document.as_mut().unwrap().go_to_page(1, 2000.0);
        app.layer_op(Op::AddLayer, 2001.0);
        let held = File::read(&app.document.as_ref().unwrap().doc.pending["B"]).unwrap();
        assert_eq!(L::layers(&held)[1].node, Id { author: 1, counter: 17 });
        app.document_timers(&ctx, 3000.0);
        let f = File::read(&std::fs::read(dir.join(D).join("B.rm")).unwrap()).unwrap();
        let lines: Vec<_> = f.items().filter_map(|(_, i)| match &i.value.as_ref()?.v {
            crate::lines::ItemValue::Line(l) => Some((i.id.unwrap(), l.last_change_id)),
            _ => None,
        }).collect();
        let id = |c| Id { author: 0, counter: c };
        assert_eq!(lines, [(id(14), Some(id(16))), (id(15), Some(id(16)))]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Through the window: the header's layers button opens the foldout, "New layer" adds a
    /// layer to the held page, a second click on the button closes it.
    #[test]
    fn the_header_button_opens_the_foldout_and_new_layer_adds_one() {
        const D: &str = "6f0d6a6e-0000-4000-8000-00000000a7e2";
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rmclient-layers-ui-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(D)).unwrap();
        let c = serde_json::json!({"fileType": "notebook", "formatVersion": 1, "pageCount": 1, "pages": ["A"]});
        std::fs::write(dir.join(format!("{D}.content")), serde_json::to_vec(&c).unwrap()).unwrap();
        std::fs::write(dir.join(format!("{D}.metadata")), br#"{"visibleName":"d","type":"DocumentType","parent":"","lastOpenedPage":0,"lastModified":"1"}"#).unwrap();
        std::fs::write(dir.join(format!("{D}.pagedata")), "Blank\n").unwrap();
        let mut app = super::super::App::new(tx, rx, crate::engine::SharedFb::default(), true).with_library(dir.clone());
        app.open_document(&ctx, D, None);
        app.client_edit = true;
        let screen = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0)));
        let t = std::cell::Cell::new(1.0);
        let frame = |app: &mut super::super::App, events: Vec<egui::Event>| {
            t.set(t.get() + 0.05);
            let mut out = ctx.run_ui(egui::RawInput { time: Some(t.get()), screen_rect: screen, events, ..Default::default() }, |ui| app.main_window(ui));
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|c| match c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let press = |at: Pos2, pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let click = |app: &mut super::super::App, at: Pos2| {
            frame(app, vec![egui::Event::PointerMoved(at)]);
            frame(app, vec![press(at, true)]);
            frame(app, vec![press(at, false)]);
            frame(app, vec![])
        };
        frame(&mut app, vec![]);
        let button = app.document.as_ref().unwrap().layers_button.expect("the layers button is drawn").center();
        let texts = click(&mut app, button);
        assert!(app.document.as_ref().unwrap().layers.is_some(), "open");
        // A Blank page: no Template row.
        assert!(texts.iter().any(|t| t.0 == "Layer 1") && !texts.iter().any(|t| t.0 == "Template"), "{texts:?}");
        let new = texts.iter().find(|t| t.0 == "New layer").expect("New layer row").1.center();
        click(&mut app, new);
        let d = app.document.as_ref().unwrap();
        assert!(d.layers.is_some(), "still open");
        let held = crate::lines::File::read(&d.doc.pending["A"]).unwrap();
        assert_eq!(crate::layers::layers(&held).iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Layer 1", "Layer 2"]);
        click(&mut app, button);
        assert!(app.document.as_ref().unwrap().layers.is_none(), "the button toggles it closed");
        std::fs::remove_dir_all(&dir).ok();
    }
}
