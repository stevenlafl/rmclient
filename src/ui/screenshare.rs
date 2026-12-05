//! Screen Share's picture and sheets (docs/screenshare-ui.md sections 4-7).
//!
//! - The accept dialog and the "no longer active" dialog are sheets over the main window.
//! - The viewer is a separate window "Screen Share", created when the channel opens and closed
//!   on disconnect. Closing it (title bar or Ctrl+F4) stops the session.
//! - Picture: the largest framebuffer-shaped box that fits once rotated, smooth-scaled, turned
//!   counter-clockwise by the tablet's rotation. Pen cursor: 15 px disc, #F41515 at 80% alpha.

use eframe::egui::{self, Align2, Color32, FontId, Rect, TextureHandle, Vec2, ViewportId};

use super::pal;

const CURSOR: Color32 = Color32::from_rgba_unmultiplied_const(0xf4, 0x15, 0x15, 0xcc);
const CURSOR_SIZE: f32 = 15.0;
/// Values.qml: the viewer's aspect, 1872 / 1404.
pub const VIEWER_ASPECT: f32 = 1872.0 / 1404.0;

pub const ACCEPT_TITLE: &str = "Screen Share";
pub const ACCEPT_TEXT: &str = "Accept the connection from your reMarkable paper tablet to start sharing, collaborating and presenting on\u{a0}your\u{a0}computer\u{a0}screen.";
pub const DISCONNECT_TITLE: &str = "Screen Share is no longer active";
pub const NOT_FOUND: &str = "No active Screen Share sessions found";
const CONNECTING: &str = "Screen Share is connecting";

/// What the viewer window draws. It is a deferred viewport with its own repaints, so the
/// picture keeps moving when the main window is minimised or covered (on Wayland a covered
/// window may get no frames, and then eframe runs only App::logic for it).
#[derive(Default)]
pub struct Picture {
    pub tex: Option<TextureHandle>,
    pub active: bool,
    pub rotation: i32,
    pub cursor: Option<(u16, u16)>,
    pub fullscreen: bool,
}

pub fn paint_picture(pic: &Picture, ui: &egui::Ui, win: Rect) {
    let p = ui.painter();
    p.text(win.center(), Align2::CENTER_CENTER, CONNECTING, FontId::proportional(15.0), pal().dark);
    let (Some(tex), true) = (&pic.tex, pic.active) else { return };
    let [fw, fh] = tex.resolution().map(|v| v as f32);
    let shown = shown_width(fw, fh);
    let dpr = ui.ctx().pixels_per_point().clamp(1.0, 2.0);
    let size = item_size(win.size(), Vec2::new(shown, fh), pic.rotation, dpr);
    let rect = Rect::from_center_size(win.center(), size);
    let angle = (-pic.rotation as f32).to_radians();
    let uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(shown / fw, 1.0));
    egui::Image::new((tex.id(), size)).uv(uv).rotate(angle, Vec2::splat(0.5)).paint_at(ui, rect);
    if let Some(c) = pic.cursor {
        let at = win.center() + cursor_offset(c, size, fh, pic.rotation);
        p.circle_filled(at, CURSOR_SIZE / dpr / 2.0, CURSOR);
    }
}

/// The framebuffer columns the tablet paints. UX-FIX(ScreenShare.qml updateSize): the app
/// shows all of the framebuffer, and the Paper Pro Move's is 960 x 1696 for a 954 x 1696 panel,
/// so its 6 unpainted columns show as a white strip on the right; we leave them out because
/// they are never part of the tablet's screen (../tablet docs/screenshare-server.md 4: the
/// chiappa device trees give display-width 954; the strip was seen live 2026-12-04).
fn shown_width(fw: f32, fh: f32) -> f32 {
    if (fw, fh) == (960.0, 1696.0) { 954.0 } else { fw }
}

/// ScreenShare.qml updateSize: the largest framebuffer-shaped box that fits the window once
/// rotated, computed in device pixels (ratio clamped to 1..2 by the caller), returned in points.
fn item_size(win: Vec2, fb: Vec2, rotation: i32, dpr: f32) -> Vec2 {
    let (w, h) = (win.x * dpr, win.y * dpr);
    let (iw, ih) = if rotation % 180 == 0 {
        (w.min(h * fb.x / fb.y).floor(), h.min(w * fb.y / fb.x).floor())
    } else {
        (h.min(w * fb.x / fb.y).floor(), w.min(h * fb.y / fb.x).floor())
    };
    Vec2::new(iw, ih) / dpr
}

/// Where a framebuffer point lands, from the picture's centre. The Painter places it in the
/// unrotated item (factor item height / buffer height); the item is then turned by
/// `-rotation`, clockwise-positive on a y-down screen, so counter-clockwise by the value.
fn cursor_offset((cx, cy): (u16, u16), size: Vec2, fb_h: f32, rotation: i32) -> Vec2 {
    let f = size.y / fb_h;
    let d = Vec2::new(cx as f32 * f, cy as f32 * f) - size / 2.0;
    let (s, c) = (-rotation as f32).to_radians().sin_cos();
    Vec2::new(d.x * c - d.y * s, d.x * s + d.y * c)
}

pub fn viewer_id() -> ViewportId {
    ViewportId::from_hash_of("screenshare-viewer")
}

/// A sheet over the whole main window, as the app's SheetDialog: title, optional text, buttons.
pub fn sheet(ui: &mut egui::Ui, title: &str, text: Option<&str>, buttons: impl FnOnce(&mut egui::Ui)) {
    let r = ui.max_rect();
    ui.painter().rect_filled(r, 0.0, pal().light);
    let inner = Rect::from_center_size(r.center(), Vec2::new(r.width().min(480.0), 220.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(title).size(22.0).color(pal().dark));
            ui.add_space(12.0);
            if let Some(t) = text {
                ui.label(egui::RichText::new(t).size(15.0).color(pal().dark));
                ui.add_space(20.0);
            }
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 220.0).max(0.0) / 2.0);
                buttons(ui);
            });
        });
    });
}

pub fn focus_button(ui: &mut egui::Ui, text: &str, focused: bool) -> egui::Response {
    let b = egui::Button::new(egui::RichText::new(text).size(15.0)).min_size(Vec2::new(100.0, 32.0));
    let b = if focused { b.stroke(egui::Stroke::new(2.0, pal().dark)) } else { b };
    ui.add(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FB: Vec2 = Vec2::new(960.0, 1696.0);

    #[test]
    fn the_moves_padding_columns_are_left_out() {
        assert_eq!(shown_width(960.0, 1696.0), 954.0);
        assert_eq!(shown_width(1404.0, 1872.0), 1404.0, "other tablets show whole");
        assert_eq!(shown_width(1620.0, 2160.0), 1620.0);
    }

    #[test]
    fn portrait_fits_by_height() {
        let s = item_size(Vec2::new(1050.0, 787.0), FB, 0, 1.0);
        assert_eq!(s, Vec2::new((787.0f32 * 960.0 / 1696.0).floor(), 787.0));
    }

    #[test]
    fn quarter_turn_swaps_the_fit() {
        // Turned 90, the item's height lies along the window's width.
        let s = item_size(Vec2::new(1050.0, 787.0), FB, 90, 1.0);
        assert_eq!(s, Vec2::new(787.0f32.min(1050.0 * 960.0 / 1696.0).floor(), 1050.0f32.min(787.0 * 1696.0 / 960.0).floor()));
        assert!(s.y <= 1050.0 && s.x <= 787.0);
    }

    #[test]
    fn rotation_is_counter_clockwise() {
        let size = Vec2::new(480.0, 848.0);
        let top_left = cursor_offset((0, 0), size, FB.y, 0);
        assert_eq!(top_left, Vec2::new(-240.0, -424.0));
        // 90 counter-clockwise: the top-left corner ends up bottom-left.
        let o = cursor_offset((0, 0), size, FB.y, 90);
        assert!((o.x - -424.0).abs() < 1e-3 && (o.y - 240.0).abs() < 1e-3, "{o:?}");
        // 270 (a quarter turn clockwise): top-right.
        let o = cursor_offset((0, 0), size, FB.y, 270);
        assert!((o.x - 424.0).abs() < 1e-3 && (o.y - -240.0).abs() < 1e-3, "{o:?}");
    }
}
