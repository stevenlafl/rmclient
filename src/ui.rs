//! The windows around a Screen Share session, as the official app has them
//! (docs/screenshare-ui.md sections 3-7). Function follows the app exactly; looks are close,
//! not pixel-exact (Steven, 2026-12-02: function parity, appearance may diverge a little).
//!
//! - Main window "reMarkable" with Help > "Join active Screen Share session" (enabled while
//!   not active) and View > "Show fullscreen"/"Show normal". The app's library has no
//!   counterpart here, so the window is otherwise empty.
//! - The accept dialog and the "no longer active" dialog are sheets over the main window. Accept
//!   or Cancel answer the engine; Escape only hides the accept dialog.
//! - "No active Screen Share sessions found" is a toast in the main window.
//! - The viewer is a separate window "Screen Share", created when the channel opens and closed
//!   on disconnect. Closing it (title bar, Ctrl+W, Ctrl+F4) stops the session.
//! - Picture: the largest framebuffer-shaped box that fits once rotated, smooth-scaled, turned
//!   counter-clockwise by the tablet's rotation. Pen cursor: 15 px disc, #F41515 at 80% alpha.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Key, Modifiers, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::engine::{Cmd, Event, SharedFb};
use crate::rfb::rgb565_to_rgb32;

const LIGHT: Color32 = Color32::from_rgb(0xf9, 0xf6, 0xf1); // Colors.light
const DARK: Color32 = Color32::from_rgb(0x37, 0x32, 0x2f); // Colors.dark / gray1
const CURSOR: Color32 = Color32::from_rgba_unmultiplied_const(0xf4, 0x15, 0x15, 0xcc);
const CURSOR_SIZE: f32 = 15.0;
/// Values.qml: the viewer's aspect, 1872 / 1404.
const VIEWER_ASPECT: f32 = 1872.0 / 1404.0;
/// NotificationManager.show: default timeout 4000 ms.
const TOAST_SECS: f64 = 4.0;

const ACCEPT_TITLE: &str = "Screen Share";
const ACCEPT_TEXT: &str = "Accept the connection from your reMarkable paper tablet to start sharing, collaborating and presenting on\u{a0}your\u{a0}computer\u{a0}screen.";
const DISCONNECT_TITLE: &str = "Screen Share is no longer active";
const NOT_FOUND: &str = "No active Screen Share sessions found";
const CONNECTING: &str = "Screen Share is connecting";

/// What the viewer window draws. It is a deferred viewport with its own repaints, so the
/// picture keeps moving when the main window is minimised or covered (on Wayland a covered
/// window may get no frames, and then eframe runs only App::logic for it).
#[derive(Default)]
struct Picture {
    tex: Option<TextureHandle>,
    active: bool,
    rotation: i32,
    cursor: Option<(u16, u16)>,
    fullscreen: bool,
}

pub struct App {
    cmds: UnboundedSender<Cmd>,
    events: Receiver<Event>,
    fb: SharedFb,
    pic: Arc<Mutex<Picture>>,
    /// Set by the viewer window when the user closes it.
    viewer_closed: Arc<AtomicBool>,
    /// main.qml activeWindow is the viewer: set when the viewer is created, cleared when the main
    /// window becomes active. Ctrl+W in the viewer and View > fullscreen depend on it.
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
}

impl App {
    pub fn new(cmds: UnboundedSender<Cmd>, events: Receiver<Event>, fb: SharedFb) -> Self {
        Self {
            cmds,
            events,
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
        }
    }

    fn send(&self, c: Cmd) {
        self.cmds.send(c).ok();
    }

    fn event(&mut self, ctx: &egui::Context, e: Event) {
        match e {
            Event::ServerAvailable => {
                // main.qml: on serverAvailableChanged while not active, hide the disconnect
                // dialog and show the accept dialog.
                if !self.active {
                    self.disconnect_dialog = false;
                    self.accept_dialog = true;
                }
            }
            Event::RoomNotFound => self.toast = Some((NOT_FOUND.into(), ctx.input(|i| i.time) + TOAST_SECS)),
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
        Vec2::new(w, (w / VIEWER_ASPECT).trunc())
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
        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("View", |ui| {
                    // fullScreenAction: the label follows the main window; it acts on
                    // activeWindow.
                    let label = if self.main_fullscreen { "Show normal" } else { "Show fullscreen" };
                    if ui.button(label).clicked() {
                        self.toggle_active_fullscreen(&ctx);
                    }
                });
                ui.menu_button("Help", |ui| {
                    if ui.add_enabled(!self.active, egui::Button::new("Join active Screen Share session")).clicked() {
                        self.send(Cmd::JoinActive);
                    }
                });
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(LIGHT)).show(ui, |ui| {
            if self.accept_dialog {
                self.accept_sheet(ui);
            } else if self.disconnect_dialog {
                self.disconnect_sheet(ui);
            }
            if let Some((text, until)) = &self.toast {
                let now = ctx.input(|i| i.time);
                if now < *until {
                    let r = ui.max_rect();
                    ui.painter().text(
                        Pos2::new(r.center().x, r.bottom() - 40.0),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(15.0),
                        DARK,
                    );
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(until - now));
                } else {
                    self.toast = None;
                }
            }
        });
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
        sheet(ui, ACCEPT_TITLE, Some(ACCEPT_TEXT), |ui| {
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
        sheet(ui, DISCONNECT_TITLE, None, |ui| {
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
                    ctrl(Key::W) || ctrl(Key::F4),
                    i.viewport().fullscreen,
                    i.viewport().focused == Some(true),
                    i.key_pressed(Key::F11),
                )
            });
            // UX-FIX(main.qml:187-191, ActionManager.qml:325-338): the app sets activeWindow to
            // the viewer only when it is created and moves it to the main window whenever that
            // becomes active, never back, so after one visit to the main window Ctrl+W in the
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
            let bg = if pic.fullscreen { DARK } else { LIGHT };
            egui::CentralPanel::default().frame(egui::Frame::new().fill(bg)).show(ui, |ui| {
                // Swallow clicks, as the app's full-window MouseArea does.
                let area = ui.allocate_rect(ui.max_rect(), Sense::click());
                paint_picture(&pic, ui, area.rect);
            });
        });
    }
}

fn paint_picture(pic: &Picture, ui: &egui::Ui, win: Rect) {
    let p = ui.painter();
    p.text(win.center(), Align2::CENTER_CENTER, CONNECTING, FontId::proportional(15.0), DARK);
    let (Some(tex), true) = (&pic.tex, pic.active) else { return };
    let [fw, fh] = tex.resolution().map(|v| v as f32);
    let dpr = ui.ctx().pixels_per_point().clamp(1.0, 2.0);
    let size = item_size(win.size(), Vec2::new(fw, fh), pic.rotation, dpr);
    let rect = Rect::from_center_size(win.center(), size);
    let angle = (-pic.rotation as f32).to_radians();
    egui::Image::new((tex.id(), size)).rotate(angle, Vec2::splat(0.5)).paint_at(ui, rect);
    if let Some(c) = pic.cursor {
        let at = win.center() + cursor_offset(c, size, fh, pic.rotation);
        p.circle_filled(at, CURSOR_SIZE / dpr / 2.0, CURSOR);
    }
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

fn viewer_id() -> ViewportId {
    ViewportId::from_hash_of("screenshare-viewer")
}

/// A sheet over the whole main window, as the app's SheetDialog: title, optional text, buttons.
fn sheet(ui: &mut egui::Ui, title: &str, text: Option<&str>, buttons: impl FnOnce(&mut egui::Ui)) {
    let r = ui.max_rect();
    ui.painter().rect_filled(r, 0.0, LIGHT);
    let inner = Rect::from_center_size(r.center(), Vec2::new(r.width().min(480.0), 220.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(title).size(22.0).color(DARK));
            ui.add_space(12.0);
            if let Some(t) = text {
                ui.label(egui::RichText::new(t).size(15.0).color(DARK));
                ui.add_space(20.0);
            }
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 220.0).max(0.0) / 2.0);
                buttons(ui);
            });
        });
    });
}

fn focus_button(ui: &mut egui::Ui, text: &str, focused: bool) -> egui::Response {
    let b = egui::Button::new(egui::RichText::new(text).size(15.0)).min_size(Vec2::new(100.0, 32.0));
    let b = if focused { b.stroke(egui::Stroke::new(2.0, DARK)) } else { b };
    ui.add(b)
}

impl eframe::App for App {
    /// Runs before every pass and also while the main window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut any = false;
        while let Ok(e) = self.events.try_recv() {
            self.event(ctx, e);
            any = true;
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
        let ctx = ui.ctx().clone();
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
            }
            self.main_focused = focused;
        });
        // StandardKey.FullScreen belongs to the main window's menu item, so it fires there.
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            self.toggle_active_fullscreen(&ctx);
        }
        self.main_window(ui);
        self.viewer_window(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FB: Vec2 = Vec2::new(960.0, 1696.0);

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

    #[test]
    fn viewer_default_size() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, rx) = std::sync::mpsc::channel();
        let app = App::new(tx, rx, SharedFb::default());
        assert_eq!(app.viewer_size(), Vec2::new(1050.0, 787.0));
    }
}
