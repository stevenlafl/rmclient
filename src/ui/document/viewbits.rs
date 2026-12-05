//! The document view's context menu, link clicks, pinch zoom, scrollbars and loading indicator
//! (DocumentView.qml, DocumentViewport.qml; docs/app/main.md 10.1 and 10.2). A child of
//! document.rs, which calls `bits_input` after its own input and `bits_overlay` last.

use super::{DocumentView, Out, MAX_SCALE, MIN_SCALE, TOP_PADDING};
use crate::links::{self, Activation, SceneLink};
use crate::ui::actions::{self, A, Ctx};
use eframe::egui::{self, Color32, CursorIcon, Pos2, Rect, Sense, Vec2};

/// Gaps in the event stream that end a pinch. egui drops winit's gesture phases, so the
/// PinchArea's pinchFinished is taken as no Zoom event for this long (inferred, not the app).
const PINCH_IDLE: f64 = 0.15;
/// endPinchAnimation: 300 ms OutCubic (DocumentView.qml:229-233).
const PINCH_BACK: f64 = 0.3;
/// scrollbarTimeout (DocumentView.qml:28).
const SCROLLBAR_TIMEOUT: f64 = 2.0;
/// The ScrollBar's `opacity: active ? 1 : 0` Behavior: NumberAnimation's default 250 ms.
const SCROLLBAR_FADE: f64 = 0.25;
/// Basic ScrollBar (qtdeclarative src/quickcontrols/basic/ScrollBar.qml): padding 2, a 6 px
/// handle, so 10 px across; anchored with 8 x scale = 4 px margins (DocumentView.qml:764-806).
const BAR_PAD: f32 = 2.0;
const BAR_HANDLE: f32 = 6.0;
const BAR_MARGIN: f32 = 4.0;
/// The handle's "active" state opacity 0.75 (Basic style; its colours are pal().scrollbar_*).
const BAR_OPACITY: f32 = 0.75;

/// State the view keeps for these parts.
#[derive(Default)]
pub struct Bits {
    /// The menu context for this frame, set by the shell before `ui` (the viewport is the
    /// action handler while the view shows, main.md 10.2).
    pub actions: Ctx,
    /// The current page's links as read, keyed by the document's page ids and the current
    /// index, so a page edit (add, delete, move, duplicate, convert) reads them again.
    links: Option<(u64, Vec<SceneLink>)>,
    /// mainMouse.linkIndexPressed (DocumentViewport.qml:850).
    link_pressed: i32,
    /// A press on the viewport is in progress (mainMouse holds the grab).
    pressed_in_view: bool,
    pinch: Option<Pinch>,
    /// endPinchAnimation: from, to, start time, the pinch centre.
    pinch_back: Option<(f64, f64, f64, Pos2)>,
    /// documentViewport.gesturing (set by the PinchArea).
    pub gesturing: bool,
    bars: [Bar; 2],
    /// When the scrollBarTimer was last restarted, and the last bar values it watched.
    bar_timer: f64,
    bar_last: Option<[(f64, f64); 2]>,
    /// LoadingIndicator: when `running` turned on.
    loading_since: Option<f64>,
}

struct Pinch {
    start_scale: f64,
    product: f64,
    last: f64,
    center: Pos2,
}

#[derive(Default, Clone, Copy)]
struct Bar {
    pressed: bool,
    offset: f64,
    /// The control opacity (0..1) and when it last changed direction.
    opacity: f32,
}

/// One context menu row.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Item { action: A, text: &'static str, enabled: bool, shortcut: String },
    Separator,
}

/// The context menu (DocumentViewport.qml:792-830): Copy, Cut, Paste, Paste without formatting
/// (text mode), Convert to text and Delete (selection mode), a separator, Bold and Italic, a
/// separator and Select all (text mode). The menu's `visible:` bindings hide those rows; the
/// first three follow their action's visible (menu/MenuItem.qml:13). A disabled action's row
/// shows greyed. Text and enabled come from the action (actions::props), so each row follows
/// the handler rules as they are built.
pub fn context_menu(text_mode: bool, selection_mode: bool, c: &Ctx) -> Vec<Entry> {
    let rows: [(Option<A>, Option<bool>); 11] = [
        (Some(A::Copy), None),
        (Some(A::Cut), None),
        (Some(A::Paste), None),
        (Some(A::PasteWithoutFormatting), Some(text_mode)),
        (Some(A::ConvertSelectionToText), Some(selection_mode)),
        (Some(A::DeleteSelection), Some(selection_mode)),
        (None, Some(text_mode)),
        (Some(A::Bold), Some(text_mode)),
        (Some(A::Italic), Some(text_mode)),
        (None, Some(text_mode)),
        (Some(A::SelectAll), Some(text_mode)),
    ];
    let mut v = Vec::new();
    for (a, visible) in rows {
        match a {
            None if visible.unwrap_or(true) => v.push(Entry::Separator),
            None => {}
            Some(a) => {
                let p = actions::props(a, c);
                if visible.unwrap_or(p.visible) {
                    v.push(Entry::Item { action: a, text: p.text, enabled: p.enabled, shortcut: actions::shortcut_text(a, c) });
                }
            }
        }
    }
    v
}

/// The PinchArea's scale for a pinch at `product` times its start scale, with the elastic
/// overshoot past the limits (DocumentView.qml:190-199): the excess is kept at 0.2 below the
/// minimum and 0.05 above the maximum.
pub fn pinch_scale(start: f64, product: f64) -> f64 {
    let mut s = product * start;
    if s < MIN_SCALE {
        s -= (s - MIN_SCALE) * 0.8;
    } else if s > MAX_SCALE {
        s -= (s - MAX_SCALE) * 0.95;
    }
    s
}

/// Easing.OutCubic.
fn out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    t * t * t + 1.0
}

/// QQuickScrollBarPrivate::visualArea (qquickscrollbar.cpp:134-148): the handle's position and
/// size along the track, with the minimum size.
pub fn visual_area(position: f64, size: f64, min: f64) -> (f64, f64) {
    let mut pos = position;
    if min > size && size != 1.0 {
        pos = position / (1.0 - size) * (1.0 - min);
    }
    let max = (1.0 - pos).max(0.0);
    let vsize = min.max((size.max(min) + pos.min(0.0)).min(max));
    let pos = pos.min((1.0 - vsize).max(0.0)).max(0.0);
    (pos, vsize)
}

/// logicalPosition (qquickscrollbar.cpp:151-156).
fn logical(x: f64, size: f64, min: f64) -> f64 {
    if min > size && min != 1.0 { x * (1.0 - size) / (1.0 - min) } else { x }
}

/// updateScrollbars (DocumentViewport.qml:377-404) over the scene bounds `b` (x, y, w, h) for
/// the visible scene rect `vis` (left, top, right, bottom): [vertical, horizontal] as
/// (position, size). The vertical extent subtracts topPadding (10, a pixel value used in scene
/// units, as written). Horizontal positions count from the bounds' left edge.
///
/// UX-FIX(DocumentViewport.qml:393 updateScrollbars, 423-427 scrollToHorizontalPos): the app
/// offsets x by paperSize.width / 2 when it shows the bar and by paperPortraitBounds.height / 2
/// when the bar is dragged, which differ on a portrait page, so dragging the horizontal bar
/// moves the view away from where the bar shows it; we offset by the bounds' left edge both
/// ways because the bar should drag where it points.
pub fn scrollbars(b: (f64, f64, f64, f64), vis: (f64, f64, f64, f64)) -> [(f64, f64); 2] {
    let h = b.3 - TOP_PADDING as f64;
    let ny1 = (vis.1 / h).max(0.0);
    let ny2 = (vis.3 / h).min(1.0);
    let origin = -b.0;
    let nx1 = ((vis.0 + origin) / b.2).max(0.0);
    let nx2 = ((vis.2 + origin) / b.2).min(1.0);
    [(ny1, ny2 - ny1), (nx1, nx2 - nx1)]
}

/// LoadingIndicator.qml (90 px, 9 px dots 9 apart, a 15 px hop, animationDuration 100): the
/// dots' y offsets `t` seconds after `running` turned on, or None while still hidden. The
/// pause timer shows it after 500 ms and fires again 500 ms later to start the hops; each dot
/// rises 200 ms (starting 100 ms apart), then from 400 ms each falls 200 ms, the timer stops
/// at 700 ms and the 500 ms pause restarts the cycle: 1200 ms a round.
pub fn loading_dots(t: f64) -> Option<[f32; 3]> {
    if t < 0.5 {
        return None;
    }
    let hop = 90.0 / 6.0;
    let mut y = [0.0f32; 3];
    if t < 1.0 {
        return Some(y);
    }
    let p = (t - 1.0) % 1.2;
    for (i, d) in y.iter_mut().enumerate() {
        let up = 0.1 + 0.1 * i as f64;
        let down = 0.4 + 0.1 * i as f64;
        let f = if p < up {
            0.0
        } else if p < up + 0.2 {
            (p - up) / 0.2
        } else if p < down {
            1.0
        } else if p < down + 0.2 {
            1.0 - (p - down) / 0.2
        } else {
            0.0
        };
        *d = -(f as f32) * hop;
    }
    Some(y)
}

/// What the link cache is keyed on: the current index and every page id in order, so a page
/// edit (add, delete, move, duplicate, convert) reads and maps the links again.
fn links_key(current: usize, pages: &[(String, Option<i64>)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    current.hash(&mut h);
    for (id, _) in pages {
        id.hash(&mut h);
    }
    h.finish()
}

impl DocumentView {
    /// The scene bounds the view pans within (rmclient's limitScrollingToPaper: the page rect).
    fn bits_bounds(&mut self) -> (f64, f64, f64, f64) {
        self.page().map(|p| p.rect()).unwrap_or((-702.0, 0.0, 1404.0, 1872.0))
    }

    /// The visible scene rect (viewToScene of the viewport's corners).
    fn bits_visible(&self, view: Rect, scale: f64) -> (f64, f64, f64, f64) {
        let (l, t) = self.to_scene(view, scale, view.min);
        let (r, b) = self.to_scene(view, scale, view.max);
        (l, t, r, b)
    }

    /// The current page's links: a PDF document's page with a source page (EPUB books have
    /// none, crate::links). Internal links go through the adaptor's page mapping.
    ///
    /// INFERRED: the rects are moved left by W/2 onto the drawn page. As traced, FUN_14071dc50
    /// leaves them in the page's own frame (x from 0 at the left edge) while the page is drawn
    /// at -W/2..W/2 and linkAt (FUN_1408a7ac0) compares the scene point as it is; a shipped app
    /// with every PDF link half a page off is unlikely, so the shift is taken to be in code not
    /// traced (docs/poam.md row 16 has the live check).
    fn bits_links(&mut self) -> &[SceneLink] {
        let key = links_key(self.current, &self.doc.pages);
        if self.bits.links.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut v = Vec::new();
            if self.doc.is_pdf
                && let (Some(n), Some(bytes)) = (self.doc.source_index(self.current), self.doc.pdf.clone())
            {
                match links::extract_pdf(&bytes, self.doc.password.as_deref(), n, true) {
                    Ok(found) => {
                        let redirect: Vec<Option<usize>> = (0..self.doc.pages.len()).map(|i| self.doc.source_index(i)).collect();
                        let w = self.bits_bounds().2;
                        v = found
                            .into_iter()
                            .map(|l| {
                                let mut l = links::map_internal(l, &redirect);
                                l.rect.0 -= w / 2.0;
                                l
                            })
                            .collect();
                    }
                    Err(e) => log::debug!("links of page {}: {e:#}", self.current),
                }
            }
            self.bits.links = Some((key, v));
        }
        &self.bits.links.as_ref().unwrap().1
    }

    /// Scene::linkAt (FUN_1408a7ac0): the document's links first, then the checkbox
    /// manager's (FUN_140987930) when the scene has a root text with checkboxes.
    fn bits_link_at(&mut self, view: Rect, scale: f64, p: Pos2) -> Option<SceneLink> {
        let s = self.to_scene(view, scale, p);
        if let Some(l) = links::link_at(self.bits_links(), s) {
            return Some(l.clone());
        }
        links::link_at(&self.bits_checkbox_links(), s).cloned()
    }

    /// The checkbox manager's links on the current page: from the editor text mode holds for
    /// it (its layout follows every edit), else from the page as loaded.
    fn bits_checkbox_links(&mut self) -> Vec<SceneLink> {
        let pid = self.doc.pages.get(self.current).map(|p| p.0.clone());
        if pid.is_some() && self.text.page == pid
            && let Some(v) = self.text.checkbox_links()
        {
            return v;
        }
        self.page().and_then(|p| p.scene.as_ref()).and_then(|s| s.text.as_ref()).map(|t| t.checkboxes.clone()).unwrap_or_default()
    }

    /// pageBoundsContainsPos: inside the page as ShadowOverlay bounds it (note pages twice as
    /// tall, so the bottom never counts as outside), edges excluded.
    fn bits_in_page(&mut self, view: Rect, scale: f64, p: Pos2) -> bool {
        let (x, y, w, mut h) = self.bits_bounds();
        if self.note_page() {
            h *= 2.0;
        }
        let (sx, sy) = self.to_scene(view, scale, p);
        sx > x && sx < x + w && sy > y && sy < y + h
    }

    /// Pinch, links, the cursor shape and the context menu, after the view's own input.
    pub(super) fn bits_input(&mut self, ui: &mut egui::Ui, resp: &egui::Response, view: Rect, _scale: f64, now: f64, can_edit: bool, out: &mut Vec<Out>) {
        self.bits_pinch(ui, resp, view, now);
        let scale = self.viewport_scale(view.size()) * self.scale_factor;
        let (pressed, released, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.interact_pos()));
        // mainMouse is enabled only outside selection mode, and handles links on every page.
        if !self.selection_mode && self.load_error.is_none() {
            if let Some(p) = pos.filter(|_| pressed && resp.hovered()) {
                // onPressed: remember the link under the press (its index, -1 for none or for
                // any URL link).
                self.bits.link_pressed = self.bits_link_at(view, scale, p).filter(SceneLink::valid).map_or(-1, |l| l.index());
                self.bits.pressed_in_view = true;
            }
            if released && std::mem::take(&mut self.bits.pressed_in_view) {
                // onClicked: the link under the release, if its index is the one pressed. URL
                // links all have index -1, as does a press on no link, so a press anywhere
                // released on a URL link opens it (copied; ISSUES.md).
                if let Some(p) = pos.filter(|p| view.contains(*p))
                    && let Some(l) = self.bits_link_at(view, scale, p).filter(|l| l.valid() && l.index() == self.bits.link_pressed)
                {
                    self.bits_activate(&l, now, can_edit, out);
                }
                self.bits.link_pressed = -1;
            }
            // mouseCursorMoved: a pointing hand over a link, an I-beam in the page, else an arrow.
            if let Some(p) = resp.hover_pos() {
                let icon = if self.bits_link_at(view, scale, p).is_some_and(|l| l.valid()) {
                    CursorIcon::PointingHand
                } else if self.bits_in_page(view, scale, p) {
                    CursorIcon::Text
                } else {
                    CursorIcon::Default
                };
                ui.ctx().set_cursor_icon(icon);
            }
        }
        // Right press: contextMenu.popup at the cursor, on every page and in selection mode
        // (DocumentViewport.qml:895-898, 916-919, 1145-1148). APPROX: egui opens it on the
        // secondary click's release, the app on the press.
        let entries = context_menu(self.text.active, self.selection_mode, &self.bits.actions);
        resp.context_menu(|ui| {
            for e in &entries {
                match e {
                    Entry::Separator => {
                        ui.separator();
                    }
                    Entry::Item { action, text, enabled, shortcut } => {
                        let b = egui::Button::new(*text).shortcut_text(shortcut.as_str());
                        if ui.add_enabled(*enabled, b).clicked() {
                            // menu/MenuItem.qml emits action.triggered(); the shell's run()
                            // checks enabled as ProxyAction does.
                            out.push(Out::Act(*action));
                            ui.close();
                        }
                    }
                }
            }
        });
    }

    /// SceneLinkHandler in DocumentView.qml:272-290.
    fn bits_activate(&mut self, l: &SceneLink, now: f64, can_edit: bool, out: &mut Vec<Out>) {
        match l.activate() {
            Activation::OpenUrl(u) => out.push(Out::OpenUrl(u)),
            // onGoToPage: nothing for the current page, else setCurrentPage, which warns
            // outside the document.
            Activation::GoToPage(i) if i as usize == self.current => {}
            Activation::GoToPage(i) if i < 0 || i as usize >= self.doc.pages.len() => {
                log::warn!("invalid page index {i}");
            }
            Activation::GoToPage(i) => self.go_to_page(i as usize, now),
            // onToggleCheckbox: toggleCheckboxByIndex when canEditDocuments, on the scene's
            // stack like a text edit. APPROX: only note pages have a text editor here, so a
            // checkbox in a PDF page's typed text does not toggle.
            Activation::ToggleCheckbox(i) if can_edit => {
                if self.text_editor() {
                    let e = self.text.toggle_checkbox(i);
                    self.text_edited(e, now, out);
                }
            }
            Activation::ToggleCheckbox(_) => {}
            Activation::Nothing => {}
        }
    }

    /// The PinchArea (DocumentView.qml:170-234), driven by egui's Zoom events (a touchpad pinch;
    /// winit 0.30 sends PinchGesture only on macOS and iOS, so none on Linux) and its multi-touch
    /// zoom (a touchscreen pinch). Ctrl+wheel is document.rs's, not this. The scale is the start scale times the pinch's product, with the
    /// elastic ends; it zooms about the pinch centre; at the end a scale past a limit animates
    /// back to it over 300 ms OutCubic.
    ///
    /// UX-FIX(DocumentView.qml:170 PinchArea; qtbase qwindowspointerhandler.cpp:67-68): Qt on
    /// Windows hands touchpad pointer input to the legacy mouse messages, and Windows delivers a
    /// precision touchpad pinch to such apps as Ctrl+wheel, so the app's touchpad pinch steps
    /// x1.2 / x0.9 per wheel message (inferred from the Qt source; not run). We feed the
    /// gesture's scale to the PinchArea's rules, what a touchscreen pinch on Windows gets,
    /// because stepping x1.2 per gesture event would zoom far faster than the fingers move.
    fn bits_pinch(&mut self, ui: &mut egui::Ui, resp: &egui::Response, view: Rect, now: f64) {
        let (factors, at) = ui.input(|i| {
            let mut f: Vec<f32> = i.raw.events.iter().filter_map(|e| if let egui::Event::Zoom(z) = e { Some(*z) } else { None }).collect();
            let mut at = None;
            // A held two-finger touch keeps the pinch going even when it does not move.
            if let Some(t) = i.multi_touch() {
                f.push(t.zoom_delta);
                at = Some(t.center_pos);
            }
            (f, at)
        });
        let at = at.or(resp.hover_pos()).unwrap_or(view.center());
        if !factors.is_empty() && (resp.hovered() || self.bits.pinch.is_some()) {
            if self.bits.pinch.is_none() {
                // onPinchStarted: stop the animation back, start from the current scale.
                self.bits.pinch_back = None;
                self.bits.pinch = Some(Pinch { start_scale: self.scale_factor, product: 1.0, last: now, center: at });
                self.bits.gesturing = true;
            }
            let p = self.bits.pinch.as_mut().unwrap();
            for z in factors {
                p.product *= z as f64;
            }
            p.last = now;
            p.center = at;
            let s = pinch_scale(p.start_scale, p.product);
            self.bits_zoom_about(view, s, at);
        }
        if let Some(p) = &self.bits.pinch {
            if now - p.last >= PINCH_IDLE {
                // onPinchFinished.
                let center = p.center;
                self.bits.pinch = None;
                self.bits.gesturing = false;
                let s = self.scale_factor;
                if s > MAX_SCALE || s < MIN_SCALE {
                    self.bits.pinch_back = Some((s, s.clamp(MIN_SCALE, MAX_SCALE), now, center));
                }
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(PINCH_IDLE));
            }
        }
        if let Some((from, to, t0, center)) = self.bits.pinch_back {
            let t = (now - t0) / PINCH_BACK;
            let s = from + (to - from) * out_cubic(t);
            self.bits_zoom_about(view, s, center);
            if t >= 1.0 {
                self.bits.pinch_back = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
    }

    /// updatePinch: set the scale factor (unclamped) and keep the scene point under `p` fixed.
    fn bits_zoom_about(&mut self, view: Rect, s: f64, p: Pos2) {
        let vs = self.viewport_scale(view.size());
        let before = vs * self.scale_factor;
        let (mx, my) = self.to_scene(view, before, p);
        let k = s / self.scale_factor;
        self.scale_factor = s;
        self.center.0 = mx + (self.center.0 - mx) / k;
        self.center.1 = my + (self.center.1 - my) / k;
    }

    /// Scrollbars and the loading indicator, drawn over everything else in the view.
    pub(super) fn bits_overlay(&mut self, ui: &mut egui::Ui, view: Rect, sheet: Rect, now: f64) {
        self.bits_scrollbars(ui, view, sheet, now);
        self.bits_loading(ui, sheet, now);
    }

    /// The vertical (right) and horizontal (bottom) ScrollBars (DocumentView.qml:762-806): size
    /// and position from updateScrollbars; shown while hovered, pressed or for 2000 ms after
    /// either changes, fading; the handle only while its size is under 1. Dragging calls
    /// scrollToVerticalPos / scrollToHorizontalPos with the ScrollBar's own press and move
    /// rules (qquickscrollbar.cpp handlePress, handleMove, handleRelease).
    fn bits_scrollbars(&mut self, ui: &mut egui::Ui, view: Rect, sheet: Rect, now: f64) {
        let scale = self.viewport_scale(view.size()) * self.scale_factor;
        let b = self.bits_bounds();
        let vals = scrollbars(b, self.bits_visible(view, scale));
        if self.bits.bar_last.is_some_and(|l| l != vals) {
            // onSizeChanged / onPositionChanged restart the timer.
            self.bits.bar_timer = now;
        }
        self.bits.bar_last = Some(vals);
        let w = 2.0 * BAR_PAD + BAR_HANDLE;
        let rects = [
            Rect::from_min_max(Pos2::new(sheet.max.x - BAR_MARGIN - w, view.min.y + BAR_MARGIN), Pos2::new(sheet.max.x - BAR_MARGIN, sheet.max.y - BAR_MARGIN)),
            Rect::from_min_max(Pos2::new(sheet.min.x + BAR_MARGIN, sheet.max.y - BAR_MARGIN - w), Pos2::new(sheet.max.x - BAR_MARGIN, sheet.max.y - BAR_MARGIN)),
        ];
        let timer = now - self.bits.bar_timer < SCROLLBAR_TIMEOUT;
        let mut animating = timer;
        for (k, r) in rects.into_iter().enumerate() {
            let vertical = k == 0;
            let (pos, size) = vals[k];
            let resp = ui.interact(r, ui.scope_id().with(("doc-scrollbar", k)), Sense::drag());
            // minimumSize: the bar's thickness over its length.
            let len = if vertical { r.height() } else { r.width() } as f64;
            let min = w as f64 / len;
            let avail = len - 2.0 * BAR_PAD as f64;
            let at = |p: Pos2| {
                let along = if vertical { p.y - r.min.y } else { p.x - r.min.x } as f64;
                logical(along - BAR_PAD as f64, size, min) / avail
            };
            let bar = &mut self.bits.bars[k];
            let mut moved_to = None;
            if resp.drag_started()
                && let Some(p) = resp.interact_pointer_pos()
            {
                // handlePress: the grab offset, or half the handle when pressed off it.
                let sz = size.max(logical(min, size, min));
                bar.offset = at(p) - pos;
                if bar.offset < 0.0 || bar.offset > sz {
                    bar.offset = sz / 2.0;
                }
                bar.pressed = true;
            }
            if bar.pressed
                && let Some(p) = ui.input(|i| i.pointer.interact_pos())
            {
                if resp.dragged() && resp.drag_delta() != Vec2::ZERO {
                    moved_to = Some((at(p) - bar.offset).clamp(0.0, (1.0 - size).max(0.0)));
                }
                if resp.drag_stopped() {
                    // handleRelease: a release inside the padding sets the position once more.
                    let along = if vertical { p.y - r.min.y } else { p.x - r.min.x };
                    if along >= BAR_PAD && along < len as f32 - BAR_PAD {
                        moved_to = Some((at(p) - bar.offset).clamp(0.0, (1.0 - size).max(0.0)));
                    }
                    bar.pressed = false;
                    bar.offset = 0.0;
                }
            }
            let active = resp.hovered() || bar.pressed || timer;
            // Behavior on opacity: a 250 ms NumberAnimation either way.
            let step = (ui.input(|i| i.stable_dt).min(0.1) as f64 / SCROLLBAR_FADE) as f32;
            bar.opacity = if active { (bar.opacity + step).min(1.0) } else { (bar.opacity - step).max(0.0) };
            if bar.opacity > 0.0 && bar.opacity < 1.0 {
                animating = true;
            }
            let (pressed, opacity) = (bar.pressed, bar.opacity);
            if let Some(np) = moved_to {
                // onPositionChanged while pressed.
                self.bits.bar_timer = now;
                let vb = self.bits_visible(view, scale);
                if vertical {
                    // scrollToVerticalPos: position x bounds height + half the viewport - topPadding.
                    self.center.1 = np * b.3 + (vb.3 - vb.1) / 2.0 - TOP_PADDING as f64;
                } else {
                    self.center.0 = np * b.2 + (vb.2 - vb.0) / 2.0 + b.0;
                }
            }
            if opacity > 0.0 && size < 1.0 {
                let (vp, vsz) = visual_area(pos, size, min);
                let track = r.shrink(BAR_PAD);
                let handle = if vertical {
                    Rect::from_min_size(Pos2::new(track.min.x, track.min.y + (vp * avail) as f32), Vec2::new(BAR_HANDLE, (vsz * avail) as f32))
                } else {
                    Rect::from_min_size(Pos2::new(track.min.x + (vp * avail) as f32, track.min.y), Vec2::new((vsz * avail) as f32, BAR_HANDLE))
                };
                let c = if pressed { super::super::pal().scrollbar_dark } else { super::super::pal().scrollbar_mid };
                ui.painter().rect_filled(handle, BAR_HANDLE / 2.0, c.gamma_multiply(BAR_OPACITY * opacity));
            }
        }
        if animating {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    /// documentViewport.isLoading (DocumentViewport.qml:202-206): no page error, and the page
    /// not ready, the first tile set awaited, tiles pending outside a gesture, or the
    /// controller working. rmclient loads and draws a page within the frame, so only a page
    /// whose draw is still pending counts, and a book whose renderer is initializing (its page
    /// cannot be ready before).
    pub fn is_loading(&self) -> bool {
        self.load_error.is_none() && ((self.tex.is_none() && self.loaded.is_some()) || self.initializing())
    }

    /// LoadingIndicator (DocumentView.qml:818-822): centred in the sheet, running while the
    /// viewport is loading and the page overview hidden.
    fn bits_loading(&mut self, ui: &mut egui::Ui, sheet: Rect, now: f64) {
        if !self.is_loading() {
            self.bits.loading_since = None;
            return;
        }
        let t0 = *self.bits.loading_since.get_or_insert(now);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        let Some(dots) = loading_dots(now - t0) else { return };
        let p = ui.painter();
        // A white Rectangle, radius >= half its size, so a circle of 90 px.
        p.circle_filled(sheet.center(), 45.0, Color32::WHITE);
        let e = 9.0;
        for (i, dy) in dots.iter().enumerate() {
            // A Row of three, spacing one dot: 5 dots wide, centred.
            let c = Pos2::new(sheet.center().x - 2.0 * e + 2.0 * e * i as f32, sheet.center().y + dy);
            p.circle_filled(c, e / 2.0, Color32::BLACK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_ctx() -> Ctx {
        Ctx {
            active: true,
            logged_in: true,
            document_visible: true,
            viewing: true,
            can_edit_documents: true,
            doc: Some(actions::DocCtx { scale_factor: 1.0, note_page: true, ..Default::default() }),
            ..Ctx::default()
        }
    }

    #[test]
    fn the_menu_shows_copy_cut_paste_greyed_outside_the_edit_modes() {
        let rows = context_menu(false, false, &doc_ctx());
        let names: Vec<_> = rows
            .iter()
            .map(|e| match e {
                Entry::Item { text, enabled, .. } => (*text, *enabled),
                Entry::Separator => ("-", false),
            })
            .collect();
        assert_eq!(names, [("Copy", false), ("Cut", false), ("Paste", false)]);
        let Entry::Item { shortcut, .. } = &rows[0] else { panic!() };
        assert_eq!(shortcut, "Ctrl+C");
    }

    #[test]
    fn text_mode_and_selection_mode_add_their_rows_in_the_apps_order() {
        let texts = |t, s| -> Vec<&'static str> {
            context_menu(t, s, &doc_ctx())
                .into_iter()
                .map(|e| match e {
                    Entry::Item { text, .. } => text,
                    Entry::Separator => "-",
                })
                .collect()
        };
        assert_eq!(texts(true, false), ["Copy", "Cut", "Paste", "Paste without formatting", "-", "Bold", "Italic", "-", "Select all"]);
        assert_eq!(texts(false, true), ["Copy", "Cut", "Paste", "Convert to text", "Delete"]);
    }

    /// The link cache follows the page list: the same index after a page edit reads again.
    #[test]
    fn the_link_cache_key_follows_page_edits() {
        let mut pages: Vec<(String, Option<i64>)> = vec![("a".into(), Some(0)), ("b".into(), Some(1))];
        let k = links_key(0, &pages);
        assert_eq!(k, links_key(0, &pages.clone()));
        assert_ne!(k, links_key(1, &pages));
        pages.insert(1, ("n".into(), None));
        assert_ne!(k, links_key(0, &pages), "a page added after the current one still remaps");
        pages.remove(1);
        pages.swap(0, 1);
        assert_ne!(k, links_key(0, &pages), "a moved page");
    }

    #[test]
    fn pinch_scale_is_elastic_past_the_limits() {
        assert_eq!(pinch_scale(1.0, 2.0), 2.0);
        // 0.25 is 0.25 under the minimum: 0.2 of it is kept.
        assert!((pinch_scale(0.5, 0.5) - 0.45).abs() < 1e-12);
        // 8 is 2 over the maximum: 0.05 of it is kept.
        assert!((pinch_scale(4.0, 2.0) - 6.1).abs() < 1e-12);
        assert_eq!(out_cubic(0.0), 0.0);
        assert_eq!(out_cubic(1.0), 1.0);
        assert!(out_cubic(0.5) > 0.5);
    }

    #[test]
    fn scrollbars_follow_update_scrollbars() {
        // A 1404 x 1872 page, the view showing x -351..351 and y 0..936.
        let [(vp, vs), (hp, hs)] = scrollbars((-702.0, 0.0, 1404.0, 1872.0), (-351.0, 0.0, 351.0, 936.0));
        assert_eq!(vp, 0.0);
        assert!((vs - 936.0 / 1862.0).abs() < 1e-12, "the height less topPadding");
        assert_eq!((hp, hs), (0.25, 0.5));
        // Wholly visible: size 1, no handle.
        let [(_, vs), (_, hs)] = scrollbars((-702.0, 0.0, 1404.0, 1872.0), (-800.0, -10.0, 800.0, 2000.0));
        assert_eq!((vs, hs), (1.0, 1.0));
    }

    #[test]
    fn visual_area_keeps_the_minimum_handle() {
        assert_eq!(visual_area(0.25, 0.5, 0.1), (0.25, 0.5));
        // A size under the minimum is drawn at the minimum, the position rescaled.
        let (p, s) = visual_area(0.5, 0.01, 0.1);
        assert_eq!(s, 0.1);
        assert!((p - 0.5 / 0.99 * 0.9).abs() < 1e-12);
    }

    #[test]
    fn the_loading_indicator_waits_500_ms_and_hops_in_turn() {
        assert_eq!(loading_dots(0.4), None);
        assert_eq!(loading_dots(0.6), Some([0.0; 3]));
        // 1.0 s: the hops start; at 1.2 s dot 0 is half up, dot 1 just starting.
        let d = loading_dots(1.2).unwrap();
        assert!((d[0] + 7.5).abs() < 1e-4 && d[1].abs() < 1e-4 && d[2] == 0.0);
        // 1.35 s: dot 0 up, holding.
        assert!((loading_dots(1.35).unwrap()[0] + 15.0).abs() < 1e-4);
        // 1.75 s: dot 2 still falling (it started at 1.6); 1.85 s all down; the next round
        // starts at 2.2 s.
        assert!(loading_dots(1.75).unwrap()[2] < 0.0);
        assert_eq!(loading_dots(1.85), Some([0.0; 3]));
        assert!(loading_dots(2.4).unwrap()[0] < 0.0);
    }
}
