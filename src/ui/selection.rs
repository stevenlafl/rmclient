//! SceneSelectionHandler (qml/common/SceneSelectionHandler.qml, SelectionHandle.qml) as
//! DocumentViewport uses it (DocumentViewport.qml 1132-1210 selectionMouse, 1270-1305 the
//! handler's settings; docs/app/document.md 3, docs/traces/selection.md): the selection box,
//! its corner handles (scale about the opposite corner, mirroring allowed), the rotation
//! handle, the move drag, and the contextual buttons (cut, copy, convert, delete).
//!
//! What the handles change is the pending edit (SceneController +0x2c8, document.md 3.7): an
//! affine transform the view previews and endItemSelection commits (applyPendingEdit,
//! crate::sceneedit::PageScene::commit_transform).

use crate::sceneedit::{RectF, Selected};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};

/// handleSize 24 * Values.scale (0.5), rotationHandleSize 32 * 0.5, controlsWidth 4 * 0.5.
const HANDLE: f32 = 12.0;
const ROTATION_HANDLE: f32 = 16.0;
const CONTROLS_W: f32 = 2.0;
/// minRectSize (view px).
const MIN_RECT: f32 = 20.0;
/// The handles' drag threshold (SelectionHandle.qml).
const DRAG_THRESHOLD: f32 = 10.0;
/// selectionMouse.overThreshold: both sides over 10 px.
pub const RUBBER_THRESHOLD: f32 = 10.0;

/// An affine map x' = m0 x + m2 y + m4, y' = m1 x + m3 y + m5 (QTransform's m11 m12 m21 m22
/// dx dy).
pub type Affine = [f64; 6];
pub const IDENTITY: Affine = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[cfg(test)]
pub fn map(m: &Affine, p: (f64, f64)) -> (f64, f64) {
    (m[0] * p.0 + m[2] * p.1 + m[4], m[1] * p.0 + m[3] * p.1 + m[5])
}

/// `a` then `b` (Qt's a * b).
pub fn then(a: &Affine, b: &Affine) -> Affine {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

pub fn translate(dx: f64, dy: f64) -> Affine {
    [1.0, 0.0, 0.0, 1.0, dx, dy]
}

/// A map about the point `c`: translate(-c), `m`, translate(c).
fn about(c: (f64, f64), m: Affine) -> Affine {
    then(&then(&translate(-c.0, -c.1), &m), &translate(c.0, c.1))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Grip {
    Body,
    /// Corner index 0 top left, 1 top right, 2 bottom right, 3 bottom left.
    Corner(usize),
    Rotate,
}

#[derive(Debug, Clone)]
enum Drag {
    /// The rubber band (selectionDragRect) from its press point; toggle is isReselecting.
    Rubber { start: Pos2 },
    /// A drag outside a shown selection without Shift: onPositionChanged leaves the rect
    /// empty, so the release is a short click.
    Outside,
    /// A handle pressed, not yet past the threshold, or dragging: the pending edit when it
    /// started and the press point in scene units.
    Handle { grip: Grip, press: Pos2, base: Affine, rect: RectF, from: (f64, f64), live: bool },
}

/// What a frame of the handler asks for.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// addSelectionRect(rect in scene units, toggle).
    SelectRect { rect: (i64, i64, i64, i64), toggle: bool },
    /// A short click outside the selection: endItemSelection, then selectImageAtPoint at the
    /// point (scene units).
    ClickOutside { at: (f64, f64) },
    /// The pending edit changed (the preview needs drawing again).
    Pending,
    Cut,
    Copy,
    Convert,
    Delete,
}

/// The view's scene mapping: scene = centre + (view - view centre) / scale.
#[derive(Clone, Copy)]
pub struct View {
    pub rect: Rect,
    pub center: (f64, f64),
    pub scale: f64,
}

impl View {
    pub fn to_scene(&self, p: Pos2) -> (f64, f64) {
        let c = self.rect.center();
        (self.center.0 + (p.x - c.x) as f64 / self.scale, self.center.1 + (p.y - c.y) as f64 / self.scale)
    }
    pub fn to_view(&self, p: (f64, f64)) -> Pos2 {
        let c = self.rect.center();
        Pos2::new(c.x + ((p.0 - self.center.0) * self.scale) as f32, c.y + ((p.1 - self.center.1) * self.scale) as f32)
    }
}

/// The handler while it is visible (selectionHandler.visible).
#[derive(Debug, Clone)]
pub struct Handler {
    pub sel: Vec<Selected>,
    /// sceneSelectionRect: areaSelected's rect, which the scene emits again after each preview
    /// step with the bounds of the transformed items (document.md 3.7), so the box and its
    /// handles stay axis-aligned.
    pub rect: RectF,
    /// The pending edit.
    pub pending: Affine,
    /// The selection came from cloneAddAndSelectItems (selection +0x1d0 = 1), so the commit
    /// joins the paste's undo step.
    pub from_paste: bool,
    /// controller.selectionContainsStroke.
    pub contains_stroke: bool,
}

impl Handler {
    /// The selection box's corners in scene units.
    fn corners(&self) -> [(f64, f64); 4] {
        let (x, y, w, h) = self.rect;
        [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
    }

    /// The box in view coordinates, grown to at least minRectSize about its centre
    /// (expandToAtLeast).
    fn view_corners(&self, v: &View) -> [Pos2; 4] {
        let mut c = self.corners().map(|p| v.to_view(p));
        let centre = Pos2::new(c.iter().map(|p| p.x).sum::<f32>() / 4.0, c.iter().map(|p| p.y).sum::<f32>() / 4.0);
        let w = (c[1] - c[0]).length();
        let h = (c[3] - c[0]).length();
        let (gx, gy) = ((MIN_RECT / w.max(0.001)).max(1.0), (MIN_RECT / h.max(0.001)).max(1.0));
        if gx > 1.0 || gy > 1.0 {
            let ux = (c[1] - c[0]) / w.max(0.001);
            let uy = (c[3] - c[0]) / h.max(0.001);
            let (hw, hh) = (w.max(MIN_RECT) / 2.0, h.max(MIN_RECT) / 2.0);
            c = [centre - ux * hw - uy * hh, centre + ux * hw - uy * hh, centre + ux * hw + uy * hh, centre - ux * hw + uy * hh];
        }
        c
    }

    fn rotation_handle(&self, v: &View) -> Pos2 {
        let c = self.view_corners(v);
        let top = c[0] + (c[1] - c[0]) / 2.0;
        let up = (c[0] - c[3]).normalized();
        top + up * (ROTATION_HANDLE * 2.0)
    }

    fn grip_at(&self, v: &View, p: Pos2) -> Option<Grip> {
        if (self.rotation_handle(v) - p).length() <= ROTATION_HANDLE {
            return Some(Grip::Rotate);
        }
        let c = self.view_corners(v);
        for (i, q) in c.iter().enumerate() {
            if (*q - p).length() <= HANDLE {
                return Some(Grip::Corner(i));
            }
        }
        inside(&c, p).then_some(Grip::Body)
    }

    /// tapInsideSelection: the point is in the box.
    pub fn contains(&self, v: &View, p: Pos2) -> bool {
        inside(&self.view_corners(v), p)
    }

    /// moveSelectedItems(dx, dy) in scene units (the arrow keys).
    pub fn move_by(&mut self, dx: f64, dy: f64) {
        self.pending = then(&self.pending, &translate(dx, dy));
    }
}

/// The pending edit for a handle dragged from `from` to `to` (scene units), `rect` being the
/// box and `base` the pending edit when the drag started. Each case appends to the pending
/// edit in scene space (pending *= ..., document.md 3.7).
/// - Body: moveSelectedItems(dx, dy).
/// - Corner (SelectionHandle.qml calculateScale and onReleased): one factor, |opposite corner
///   to pointer| / |opposite corner to handle|, on both axes, negative on an axis where the
///   pointer crossed the opposite corner, snapped to exactly +-1 when mirrored within 0.1;
///   scaleSelectedItems about the opposite corner.
/// - Rotate (SceneSelectionHandler.qml, document.md 3.6): the angle of the pointer about the
///   box centre, 0 straight up and clockwise positive; rotateSelectedItems about the centre.
fn drag_to(grip: Grip, rect: RectF, base: &Affine, from: (f64, f64), to: (f64, f64)) -> Affine {
    let (x, y, w, h) = rect;
    match grip {
        Grip::Body => then(base, &translate(to.0 - from.0, to.1 - from.1)),
        Grip::Corner(i) => {
            let c = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
            let (p0, p1) = (c[i], c[(i + 2) % 4]);
            let original = (p0.0 - p1.0).hypot(p0.1 - p1.1);
            let current = (to.0 - p1.0).hypot(to.1 - p1.1);
            let scale = if original > 0.0 { current / original } else { 1.0 };
            let sign = |v: f64| if v < 0.0 { -1.0 } else { 1.0 };
            let invert_x = sign(p0.0 - p1.0) != sign(to.0 - p1.0);
            let invert_y = sign(p0.1 - p1.1) != sign(to.1 - p1.1);
            let (mut sx, mut sy) = (if invert_x { -scale } else { scale }, if invert_y { -scale } else { scale });
            if (invert_x || invert_y) && (1.0 - scale).abs() < 0.1 {
                (sx, sy) = (sign(sx), sign(sy));
            }
            then(base, &about(p1, [sx, 0.0, 0.0, sy, 0.0, 0.0]))
        }
        Grip::Rotate => {
            let c = (x + w / 2.0, y + h / 2.0);
            let deg = (to.0 - c.0).atan2(c.1 - to.1).to_degrees();
            let (s, co) = deg.to_radians().sin_cos();
            then(base, &about(c, [co, s, -s, co, 0.0, 0.0]))
        }
    }
}

#[cfg(test)]
pub fn invert(m: &Affine) -> Option<Affine> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-12 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * d)])
}

fn inside(c: &[Pos2; 4], p: Pos2) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (c[i], c[(i + 1) % 4]);
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

/// The selection tool's mouse and drawing state (selectionMouse plus the handler).
#[derive(Default)]
pub struct Tool {
    pub handler: Option<Handler>,
    drag: Option<Drag>,
    /// getLineBoundingRectsToBeSelected's boxes in scene units, set by the view each frame.
    pub boxes: Vec<(i64, i64, i64, i64)>,
}

/// viewToScene(rect), then the QRectF to QRect conversion of the addSelectionRect parameter
/// (QRectF::toRect rounds; inferred).
fn scene_rect(v: &View, r: Rect) -> (i64, i64, i64, i64) {
    let a = v.to_scene(r.min);
    let b = v.to_scene(r.max);
    (a.0.round() as i64, a.1.round() as i64, (b.0 - a.0).round() as i64, (b.1 - a.1).round() as i64)
}

impl Tool {
    /// One frame over the viewport: the box, the handles, the contextual buttons and the
    /// rubber band, and what the mouse did. `show_convert` is showConvertToText (notePage).
    pub fn ui(&mut self, ui: &mut egui::Ui, resp: &egui::Response, v: &View, show_convert: bool, can_edit: bool) -> Vec<Out> {
        let mut out = Vec::new();
        let shift = ui.input(|i| i.modifiers.shift);
        let reselecting = self.handler.is_some() && shift;
        // The contextual buttons first, so their clicks do not reach the viewport.
        let menu_hit = self.menu(ui, v, show_convert, can_edit, &mut out);
        if resp.drag_started() && !menu_hit {
            let p = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()).unwrap_or_default();
            let grip = self.handler.as_ref().filter(|_| !reselecting).and_then(|h| h.grip_at(v, p));
            self.drag = Some(match (grip, &self.handler) {
                (Some(grip), Some(h)) => Drag::Handle { grip, press: p, base: h.pending, rect: h.rect, from: v.to_scene(p), live: false },
                (None, Some(_)) if !reselecting => Drag::Outside,
                _ => Drag::Rubber { start: p },
            });
        }
        let pointer = ui.input(|i| i.pointer.interact_pos());
        if let (Some(p), Some(drag)) = (pointer, self.drag.as_mut()) {
            if let Drag::Handle { grip, press, base, rect, from, live } = drag {
                if !*live && (p - *press).length() > DRAG_THRESHOLD {
                    *live = true;
                }
                if *live && let Some(h) = self.handler.as_mut() {
                    let m = drag_to(*grip, *rect, base, *from, v.to_scene(p));
                    if m != h.pending {
                        h.pending = m;
                        out.push(Out::Pending);
                    }
                }
            }
        }
        if resp.drag_stopped() {
            let d = self.drag.take();
            let at = v.to_scene(resp.interact_pointer_pos().unwrap_or_default());
            if matches!(d, Some(Drag::Outside)) {
                out.push(Out::ClickOutside { at });
            }
            if let Some(Drag::Rubber { start }) = d {
                let end = resp.interact_pointer_pos().unwrap_or(start);
                let r = Rect::from_two_pos(start, end);
                if r.width() > RUBBER_THRESHOLD && r.height() > RUBBER_THRESHOLD {
                    out.push(Out::SelectRect { rect: scene_rect(v, r), toggle: reselecting });
                } else {
                    out.push(Out::ClickOutside { at: v.to_scene(end) });
                }
            }
        } else if resp.clicked() && !menu_hit {
            // onReleased with no drag, then onClicked: a tap outside the box ends the
            // selection (and tries an image at the point).
            let p = resp.interact_pointer_pos().unwrap_or_default();
            if !reselecting && !self.handler.as_ref().is_some_and(|h| h.contains(v, p)) {
                out.push(Out::ClickOutside { at: v.to_scene(p) });
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) && matches!(self.drag, Some(Drag::Handle { .. })) {
            self.drag = None;
        }
        self.paint(ui, v, pointer);
        out
    }

    /// The rubber band in scene units while one is dragged (showRects' area), for the boxes
    /// of what it would select.
    pub fn rubber(&self, v: &View, pointer: Option<Pos2>) -> Option<(i64, i64, i64, i64)> {
        match (&self.drag, pointer) {
            (Some(Drag::Rubber { start }), Some(at)) => Some(scene_rect(v, Rect::from_two_pos(*start, at))),
            _ => None,
        }
    }

    /// Whether the per-item boxes show (selectionLineBoundingRects.visible): while the rubber
    /// band is out, or while the handler shows its controls (not during a handle drag,
    /// controlsAreVisible).
    pub fn boxes_visible(&self) -> bool {
        match &self.drag {
            Some(Drag::Rubber { .. }) => true,
            Some(Drag::Handle { live: true, .. }) => false,
            _ => self.handler.is_some(),
        }
    }

    fn paint(&self, ui: &egui::Ui, v: &View, pointer: Option<Pos2>) {
        let p = ui.painter().with_clip_rect(v.rect);
        // selectionLineBoundingRects: each box sceneToView, a 1 px border in
        // selectionToolBlue at opacity 0.8, no fill.
        if self.boxes_visible() {
            let c = super::pal().selection_blue.gamma_multiply(0.8);
            for b in &self.boxes {
                let r = Rect::from_two_pos(v.to_view((b.0 as f64, b.1 as f64)), v.to_view(((b.0 + b.2) as f64, (b.1 + b.3) as f64)));
                p.rect_stroke(r, 0.0, Stroke::new(1.0, c), egui::StrokeKind::Inside);
            }
        }
        // selectionDragRect: a border of Values.scale * 2 and a fill at opacity 0.15, both
        // selectionToolBlue.
        if let (Some(Drag::Rubber { start }), Some(at)) = (&self.drag, pointer) {
            let r = Rect::from_two_pos(*start, at);
            p.rect_filled(r, 0.0, super::pal().selection_blue.gamma_multiply(0.15));
            p.rect_stroke(r, 0.0, Stroke::new(1.0, super::pal().selection_blue), egui::StrokeKind::Inside);
        }
        let Some(h) = &self.handler else { return };
        let c = h.view_corners(v);
        let mut pts = c.to_vec();
        pts.push(c[0]);
        p.add(Shape::dashed_line(&pts, Stroke::new(CONTROLS_W, super::pal().selection_blue), 6.0, 4.0));
        for q in c {
            p.rect(Rect::from_center_size(q, Vec2::splat(HANDLE)), 2.0, Color32::WHITE, Stroke::new(CONTROLS_W, super::pal().selection_blue), egui::StrokeKind::Inside);
        }
        let rh = h.rotation_handle(v);
        let top = c[0] + (c[1] - c[0]) / 2.0;
        p.line_segment([top, rh], Stroke::new(CONTROLS_W, super::pal().selection_blue));
        p.circle(rh, ROTATION_HANDLE / 2.0, Color32::WHITE, Stroke::new(CONTROLS_W, super::pal().selection_blue));
    }

    /// The contextual buttons (the handler's tools row): Cut, Copy, Convert to text (with
    /// showConvertToText and selectionContainsStroke), Delete, under the box (above it when
    /// there is no room; SelectionContextualMenu.qml placement, simplified). Returns whether
    /// the pointer is over them.
    fn menu(&mut self, ui: &mut egui::Ui, v: &View, show_convert: bool, can_edit: bool, out: &mut Vec<Out>) -> bool {
        let Some(h) = &self.handler else { return false };
        if self.drag.as_ref().is_some_and(|d| matches!(d, Drag::Handle { live: true, .. })) {
            return false;
        }
        let mut items: Vec<(&str, Out)> = Vec::new();
        if can_edit {
            items.push(("Cut", Out::Cut));
        }
        items.push(("Copy", Out::Copy));
        if show_convert && h.contains_stroke && can_edit {
            items.push(("Convert to text", Out::Convert));
        }
        if can_edit {
            items.push(("Delete", Out::Delete));
        }
        let font = FontId::proportional(14.0);
        let widths: Vec<f32> = items.iter().map(|(t, _)| ui.painter().layout_no_wrap(t.to_string(), font.clone(), Color32::BLACK).size().x + 24.0).collect();
        let total: f32 = widths.iter().sum();
        let c = h.view_corners(v);
        let (min_y, max_y) = (c.iter().map(|p| p.y).fold(f32::MAX, f32::min), c.iter().map(|p| p.y).fold(f32::MIN, f32::max));
        let cx = c.iter().map(|p| p.x).sum::<f32>() / 4.0;
        // gap: Values.iconSizeMedium (24 * 0.5) times devicePixelRatio + 0.1 (inferred 1.1).
        let gap = 12.0 * 1.1;
        let height = 36.0;
        let below = max_y + gap + HANDLE;
        let y = if below + height > v.rect.max.y { min_y - gap - height - ROTATION_HANDLE * 2.5 } else { below };
        let x = (cx - total / 2.0).clamp(v.rect.min.x + gap, (v.rect.max.x - gap - total).max(v.rect.min.x + gap));
        let bar = Rect::from_min_size(Pos2::new(x, y), Vec2::new(total, height));
        let p = ui.painter();
        p.rect(bar, 6.0, Color32::WHITE, Stroke::new(1.0, Color32::from_gray(200)), egui::StrokeKind::Inside);
        let mut bx = x;
        let mut over = false;
        for ((t, o), w) in items.into_iter().zip(widths) {
            let b = Rect::from_min_size(Pos2::new(bx, y), Vec2::new(w, height));
            bx += w;
            let r = ui.interact(b, ui.scope_id().with(("selection-menu", t)), Sense::click());
            over |= r.hovered() || r.is_pointer_button_down_on();
            if r.hovered() {
                ui.painter().rect_filled(b.shrink(2.0), 4.0, Color32::from_gray(230));
            }
            ui.painter().text(b.center(), Align2::CENTER_CENTER, t, font.clone(), Color32::BLACK);
            if r.clicked() {
                out.push(o);
            }
        }
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn affine_composition_and_inverse() {
        let m = then(&translate(5.0, 0.0), &[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        assert!(close(map(&m, (1.0, 1.0)), (12.0, 2.0)), "translate first, then scale");
        let i = invert(&m).unwrap();
        assert!(close(map(&i, map(&m, (3.0, -4.0))), (3.0, -4.0)));
    }

    const BOX: RectF = (0.0, 0.0, 100.0, 50.0);

    #[test]
    fn a_corner_scales_by_one_factor_about_the_opposite_one_and_mirrors() {
        // Bottom right dragged to (200, 100): x2 about the top left.
        let m = drag_to(Grip::Corner(2), BOX, &IDENTITY, (100.0, 50.0), (200.0, 100.0));
        assert!(close(map(&m, (0.0, 0.0)), (0.0, 0.0)));
        assert!(close(map(&m, (100.0, 50.0)), (200.0, 100.0)));
        // Not proportional: one factor, |(0,0)-(200,60)| / |(0,0)-(100,50)|, on both axes.
        let m = drag_to(Grip::Corner(2), BOX, &IDENTITY, (100.0, 50.0), (200.0, 60.0));
        let k = 200f64.hypot(60.0) / 100f64.hypot(50.0);
        assert!(close(map(&m, (100.0, 50.0)), (100.0 * k, 50.0 * k)));
        // Past the anchor on x: mirrored on x only, and snapped to -1 near the original size.
        let m = drag_to(Grip::Corner(2), BOX, &IDENTITY, (100.0, 50.0), (-100.0, 52.0));
        assert!(close(map(&m, (100.0, 50.0)), (-100.0, 50.0)));
    }

    #[test]
    fn rotation_follows_the_pointer_angle_and_body_moves() {
        // Pointer straight right of the centre (50, 25): 90 degrees clockwise.
        let m = drag_to(Grip::Rotate, BOX, &IDENTITY, (50.0, -100.0), (175.0, 25.0));
        assert!(close(map(&m, (50.0, 25.0)), (50.0, 25.0)));
        assert!(close(map(&m, (50.0, 0.0)), (75.0, 25.0)));
        let m = drag_to(Grip::Body, BOX, &IDENTITY, (10.0, 10.0), (15.0, 30.0));
        assert!(close(map(&m, (0.0, 0.0)), (5.0, 20.0)));
        // Appended after an earlier edit, in scene space.
        let m = drag_to(Grip::Body, BOX, &translate(1.0, 0.0), (0.0, 0.0), (0.0, 2.0));
        assert!(close(map(&m, (0.0, 0.0)), (1.0, 2.0)));
    }
}
