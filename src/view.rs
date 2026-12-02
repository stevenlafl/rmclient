//! Drawing the tablet picture: rotate, fit into the window keeping the aspect ratio, and draw the
//! pen hover dot, like the app's screenshare::Painter (docs/screenshare-media.md section 4).
//! The window is winit + softbuffer, so it runs natively on Wayland.
//!
//! Rotation is applied clockwise by the degrees the tablet reports. The direction is not
//! confirmed (the app leaves it to QML, which was not read); `r` adds 90 degrees by hand.

use std::num::NonZeroU32;
use std::rc::Rc;

use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::rfb::{Framebuffer, rgb565_to_rgb32};
use crate::session::{Event, SharedFb};

const BACKGROUND: u32 = 0x202020;
const CURSOR: u32 = 0xd03030;
const CURSOR_RADIUS: i32 = 6;

/// Size of the picture after rotating by `deg` (multiples of 90).
pub fn rotated_size(w: usize, h: usize, deg: i32) -> (usize, usize) {
    if deg.rem_euclid(180) == 90 { (h, w) } else { (w, h) }
}

/// Source pixel for a pixel of the rotated picture.
pub fn source_of(w: usize, h: usize, deg: i32, rx: usize, ry: usize) -> (usize, usize) {
    match deg.rem_euclid(360) {
        90 => (ry, h - 1 - rx),
        180 => (w - 1 - rx, h - 1 - ry),
        270 => (w - 1 - ry, rx),
        _ => (rx, ry),
    }
}

/// Rotated-picture position of a source pixel (inverse of source_of).
pub fn rotated_of(w: usize, h: usize, deg: i32, sx: usize, sy: usize) -> (usize, usize) {
    match deg.rem_euclid(360) {
        90 => (h - 1 - sy, sx),
        180 => (w - 1 - sx, h - 1 - sy),
        270 => (sy, w - 1 - sx),
        _ => (sx, sy),
    }
}

/// Render into a 0x00RRGGBB buffer of out_w x out_h.
pub fn render(fb: &Framebuffer, deg: i32, cursor: Option<(u16, u16)>, out_w: usize, out_h: usize, out: &mut [u32]) {
    out.fill(BACKGROUND);
    let (w, h) = (fb.width as usize, fb.height as usize);
    if w == 0 || h == 0 || out_w == 0 || out_h == 0 {
        return;
    }
    let (rw, rh) = rotated_size(w, h, deg);
    let scale = (out_w as f64 / rw as f64).min(out_h as f64 / rh as f64);
    let (dw, dh) = (((rw as f64 * scale) as usize).max(1), ((rh as f64 * scale) as usize).max(1));
    let (x0, y0) = ((out_w - dw.min(out_w)) / 2, (out_h - dh.min(out_h)) / 2);
    for oy in 0..dh.min(out_h) {
        let ry = ((oy as f64 / scale) as usize).min(rh - 1);
        let row = &mut out[(y0 + oy) * out_w + x0..(y0 + oy) * out_w + x0 + dw.min(out_w)];
        for (ox, px) in row.iter_mut().enumerate() {
            let rx = ((ox as f64 / scale) as usize).min(rw - 1);
            let (sx, sy) = source_of(w, h, deg, rx, ry);
            *px = rgb565_to_rgb32(fb.pixels[sy * w + sx]);
        }
    }
    if let Some((cx, cy)) = cursor
        && (cx as usize) < w
        && (cy as usize) < h
    {
        let (rx, ry) = rotated_of(w, h, deg, cx as usize, cy as usize);
        let (px, py) = ((x0 as f64 + rx as f64 * scale) as i32, (y0 as f64 + ry as f64 * scale) as i32);
        for dy in -CURSOR_RADIUS..=CURSOR_RADIUS {
            for dx in -CURSOR_RADIUS..=CURSOR_RADIUS {
                let (x, y) = (px + dx, py + dy);
                if dx * dx + dy * dy <= CURSOR_RADIUS * CURSOR_RADIUS
                    && x >= 0
                    && y >= 0
                    && (x as usize) < out_w
                    && (y as usize) < out_h
                {
                    out[y as usize * out_w + x as usize] = CURSOR;
                }
            }
        }
    }
}

pub struct App {
    fb: SharedFb,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    rotation: i32,
    extra: i32,
    cursor: Option<(u16, u16)>,
    status: String,
}

impl App {
    pub fn new(fb: SharedFb) -> Self {
        Self { fb, window: None, surface: None, rotation: 0, extra: 0, cursor: None, status: "starting".into() }
    }

    fn redraw(&mut self) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else { return };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buf) = surface.buffer_mut() else { return };
        match self.fb.lock().unwrap().as_ref() {
            Some(fb) => render(fb, self.rotation + self.extra, self.cursor, w.get() as usize, h.get() as usize, &mut buf),
            None => buf.fill(BACKGROUND),
        }
        window.pre_present_notify();
        buf.present().ok();
    }

    fn set_title(&self) {
        if let Some(w) = &self.window {
            w.set_title(&format!("reMarkable Screen Share - {}", self.status));
        }
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("reMarkable Screen Share")
            .with_inner_size(winit::dpi::LogicalSize::new(540.0, 954.0));
        let window = Rc::new(el.create_window(attrs).expect("create window"));
        let ctx = softbuffer::Context::new(window.clone()).expect("softbuffer context");
        self.surface = Some(softbuffer::Surface::new(&ctx, window.clone()).expect("softbuffer surface"));
        self.window = Some(window);
        self.set_title();
    }

    fn user_event(&mut self, el: &ActiveEventLoop, e: Event) {
        match e {
            Event::Status(s) => {
                self.status = s;
                self.set_title();
            }
            Event::Ended(s) => {
                eprintln!("{s}");
                el.exit();
            }
            Event::Rotation(r) => {
                self.rotation = r;
                log::info!("tablet rotation {r}, showing {}", (self.rotation + self.extra).rem_euclid(360));
            }
            Event::Cursor(c) => self.cursor = c,
            Event::Resized(..) | Event::Updated(..) => {}
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, e: WindowEvent) {
        match e {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => match event.logical_key {
                Key::Character(c) if c.as_str() == "r" => {
                    self.extra = (self.extra + 90) % 360;
                    log::info!("r pressed, showing {}", (self.rotation + self.extra).rem_euclid(360));
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                Key::Named(NamedKey::Escape) => el.exit(),
                _ => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_maps_round_trip() {
        let (w, h) = (3, 5);
        for deg in [0, 90, 180, 270] {
            let (rw, rh) = rotated_size(w, h, deg);
            for ry in 0..rh {
                for rx in 0..rw {
                    let (sx, sy) = source_of(w, h, deg, rx, ry);
                    assert!(sx < w && sy < h);
                    assert_eq!(rotated_of(w, h, deg, sx, sy), (rx, ry), "deg {deg}");
                }
            }
        }
    }

    #[test]
    fn rotate_90_is_clockwise() {
        // Top-left source pixel ends up top-right after a clockwise turn.
        let (w, h) = (3, 5);
        let (rw, _) = rotated_size(w, h, 90);
        assert_eq!(rotated_of(w, h, 90, 0, 0), (rw - 1, 0));
    }

    #[test]
    fn render_fits_and_centres() {
        let mut fb = Framebuffer::new(2, 4);
        fb.pixels.fill(0);
        let mut out = vec![0u32; 8 * 8];
        render(&fb, 0, None, 8, 8, &mut out);
        // 2x4 scaled by 2 into 8x8: a 4x8 black column centred, background on both sides.
        assert_eq!(out[0], BACKGROUND);
        assert_eq!(out[2], 0);
        assert_eq!(out[5], 0);
        assert_eq!(out[6], BACKGROUND);
    }
}
