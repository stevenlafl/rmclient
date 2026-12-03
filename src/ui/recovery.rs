//! RecoverySettings.qml's DeviceRecovery handlers and RecoveryPopup.qml (docs/app/recovery.md
//! sections 1-2). The tool runs on its own thread; its events come back through a channel that
//! `poll` drains each frame.
//!
//! Never run a real recovery tool against Steven's tablet (../../CLAUDE.md).

use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Color32, RichText, Vec2};

use super::pal;
use crate::recovery::{self as rec, Event, Outcome};

const SUPPORT: &str = "https://support.remarkable.com";
const FACTORY_RESET: &str = "https://support.remarkable.com/s/article/Performing-a-factory-reset";

/// RecoveryPopup.RecoveryState (DownloadFailed is declared but unused).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupState {
    NotStarted,
    ConnectionError,
    ReadyForRecovery,
    FlashInProgress,
    Success,
    RecoveryFailed,
}

/// RecoveryPopup.RecoveryType: Rootfs keeps the user partition, All reflashes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rootfs,
    All,
}

pub enum Out {
    OpenUrl(&'static str),
}

pub struct Recovery {
    pub state: rec::State,
    pub popup: PopupState,
    pub visible: bool,
    pub kind: Kind,
    /// radio1 ("Restore data"); checked at creation and kept across shows, as in the QML.
    pub restore: bool,
    /// The run in progress: discover (true) or restore/reset, and its events.
    running: Option<(bool, Receiver<Event>)>,
    tool: std::path::PathBuf,
}

impl Default for Recovery {
    fn default() -> Self {
        Self::with_tool(rec::tool_path())
    }
}

impl Recovery {
    pub fn with_tool(tool: std::path::PathBuf) -> Self {
        Recovery {
            state: rec::State::default(),
            popup: PopupState::NotStarted,
            visible: false,
            kind: Kind::Rootfs,
            restore: true,
            running: None,
            tool,
        }
    }

    #[cfg(test)]
    fn running(&self) -> bool {
        self.running.is_some()
    }

    /// deviceRecovery.discoverDevice(): "Start recovery" and Retry.
    pub fn discover(&mut self, ctx: &egui::Context) {
        self.start(ctx, true, true);
    }

    /// deviceRecovery.startRecovery(keepUserData).
    pub fn start_recovery(&mut self, ctx: &egui::Context, keep_user_data: bool) {
        self.start(ctx, false, keep_user_data);
    }

    fn start(&mut self, ctx: &egui::Context, discover: bool, keep: bool) {
        // UX-FIX(devicerecovery process runner, docs/traces/recovery-usb.md row 7): the app,
        // started while running, finishes at once with "Executable {} already running" while
        // the first flash goes on; we ignore the second click because that error misreports a
        // run that is still working.
        if self.running.is_some() {
            return;
        }
        self.state.start(discover);
        let (tx, rx) = std::sync::mpsc::channel();
        let (tool, ctx) = (self.tool.clone(), ctx.clone());
        let command = rec::command(discover, keep);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            rt.block_on(async move {
                let (etx, mut erx) = tokio::sync::mpsc::unbounded_channel();
                let run = tokio::spawn(rec::run(tool, command, etx));
                while let Some(e) = erx.recv().await {
                    tx.send(e).ok();
                    ctx.request_repaint();
                }
                run.await.ok();
            });
        });
        self.running = Some((discover, rx));
    }

    /// Applies the tool's events; on Finished does what RecoverySettings' onDiscoverDeviceFinished
    /// and onRecoveryFinished do.
    pub fn poll(&mut self) {
        loop {
            let Some((discover, rx)) = &self.running else { return };
            let discover = *discover;
            match rx.try_recv() {
                Ok(Event::Trace(t)) => self.state.apply(discover, &t),
                Ok(Event::Finished) | Err(TryRecvError::Disconnected) => {
                    self.running = None;
                    self.finished(discover);
                }
                Err(TryRecvError::Empty) => return,
            }
        }
    }

    fn finished(&mut self, discover: bool) {
        if discover {
            self.popup = if self.state.discover_result == Outcome::Ok {
                PopupState::ReadyForRecovery
            } else {
                PopupState::ConnectionError
            };
            self.visible = true;
        } else {
            self.popup = if self.state.recovery_result == Outcome::Ok { PopupState::Success } else { PopupState::RecoveryFailed };
        }
    }

    /// Cancel and the close buttons: hide; onClosed resets the state to NotStarted.
    fn hide(&mut self) {
        self.visible = false;
        self.popup = PopupState::NotStarted;
    }

    /// Continue on "Restore or reset".
    fn proceed(&mut self, ctx: &egui::Context) {
        self.kind = if self.restore { Kind::Rootfs } else { Kind::All };
        self.popup = PopupState::FlashInProgress;
        self.start_recovery(ctx, self.restore);
    }

    /// The popup over the whole content area, while visible. Escape does nothing (line 14).
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.visible {
            return out;
        }
        let r = ui.max_rect();
        ui.painter().rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 0x88));
        // Swallow clicks meant for what is under the popup.
        ui.allocate_rect(r, egui::Sense::click());
        let w = 570.0_f32.min(r.width() - 32.0);
        let card = egui::Rect::from_center_size(r.center(), Vec2::new(w, 380.0_f32.min(r.height() - 32.0)));
        ui.painter().rect_filled(card, 8.0, pal().light);
        let ctx = ui.ctx().clone();
        ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(32.0)), |ui| {
            ui.vertical(|ui| self.body(ui, &ctx, &mut out));
        });
        out
    }

    fn body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, out: &mut Vec<Out>) {
        let text = |ui: &mut egui::Ui, s: &str| {
            ui.add(egui::Label::new(RichText::new(s).size(14.0).color(pal().dark)).wrap());
        };
        let link_line = |ui: &mut egui::Ui, out: &mut Vec<Out>, before: &str| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(before).size(14.0).color(pal().dark));
                if ui.link(RichText::new("support.remarkable.com").size(14.0).color(pal().dark)).clicked() {
                    out.push(Out::OpenUrl(SUPPORT));
                }
            });
        };
        let title = |ui: &mut egui::Ui, s: &str| {
            ui.label(RichText::new(s).size(20.0).color(pal().dark));
            ui.add_space(16.0);
        };
        let button = |ui: &mut egui::Ui, s: &str, primary: bool| {
            let t = RichText::new(s).size(15.0).color(if primary { pal().light } else { pal().dark });
            let b = egui::Button::new(t).min_size(Vec2::new(183.0, 32.0));
            ui.add(if primary { b.fill(pal().dark) } else { b }).clicked()
        };
        let progress = |ui: &mut egui::Ui, label: &str, s: &rec::State| {
            ui.add_space(16.0);
            ui.add(egui::ProgressBar::new((s.progress / 100.0) as f32).desired_width(ui.available_width()).text(label));
            if !s.last_task.is_empty() {
                text(ui, &format!("Last task completed: {}", s.last_task));
            }
        };
        match (self.popup, self.kind) {
            (PopupState::ConnectionError, _) => {
                title(ui, "Check your connection");
                text(ui, "Connect your reMarkable to this computer with a USB-C cable and make sure you have a network connection. Hold the power button for 30 seconds, followed by a short-press.");
                ui.add_space(16.0);
                link_line(ui, out, "If the problem persists please read more on ");
                ui.add_space(24.0);
                ui.horizontal(|ui| {
                    if button(ui, "Cancel", false) {
                        self.hide();
                    }
                    if button(ui, "Retry", true) {
                        self.discover(ctx);
                    }
                });
            }
            (PopupState::ReadyForRecovery, _) => {
                title(ui, "Restore or reset");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(RichText::new("Choose to restore the existing content and settings on your device, or reset your reMarkable to its ").size(14.0).color(pal().dark));
                    if ui.link(RichText::new("factory settings").size(14.0).color(pal().dark)).clicked() {
                        out.push(Out::OpenUrl(FACTORY_RESET));
                    }
                    ui.label(RichText::new(".").size(14.0).color(pal().dark));
                });
                ui.add_space(16.0);
                ui.radio_value(&mut self.restore, true, "Restore data");
                ui.radio_value(&mut self.restore, false, "Factory reset");
                ui.add_space(24.0);
                ui.horizontal(|ui| {
                    if button(ui, "Cancel", false) {
                        self.hide();
                    }
                    if button(ui, "Continue", true) {
                        self.proceed(ctx);
                    }
                });
            }
            (PopupState::FlashInProgress, Kind::Rootfs) => {
                title(ui, "Recovery in progress");
                text(ui, "Trying to restore data. Do not exit the application or disconnect until the recovery process is complete.");
                ui.add_space(16.0);
                text(ui, "Your digital paper screen may blink a few times. When the recovery is completed, the device will restart automatically.");
                progress(ui, "Restoring...", &self.state);
            }
            (PopupState::FlashInProgress, Kind::All) => {
                title(ui, "Factory reset in progress");
                text(ui, "Your content and settings are being erased from your reMarkable. Do not exit the application or disconnect until the process is complete.");
                ui.add_space(16.0);
                text(ui, "Your digital paper screen may blink a few times. When the recovery is completed, the device will restart automatically.");
                progress(ui, "Resetting...", &self.state);
            }
            (PopupState::Success, Kind::Rootfs) => {
                title(ui, "Your reMarkable is recovered");
                text(ui, "Recovery is complete. You can now safely disconnect the USB-C cable and continue as you were.");
                ui.add_space(24.0);
                if button(ui, "Close", true) {
                    self.hide();
                }
            }
            (PopupState::Success, Kind::All) => {
                title(ui, "Your reMarkable is reset");
                text(ui, "Factory reset complete. You can now safely disconnect the USB-C cable, and set up your device as new with a\u{a0}Wi-Fi\u{a0}connection.");
                ui.add_space(16.0);
                text(ui, "You can access your content by pairing with your reMarkable account.");
                ui.add_space(24.0);
                if button(ui, "Close", true) {
                    self.hide();
                }
            }
            (PopupState::RecoveryFailed, _) => {
                title(ui, "Recovery was unsuccessful");
                text(ui, "An error occurred in the recovery process. If your device hasn't restarted by itself, hold the power button for up to 10 seconds, followed by a short-press.");
                ui.add_space(16.0);
                link_line(ui, out, "If the problem persists, please contact us on ");
                ui.add_space(24.0);
                if button(ui, "Close", true) {
                    self.hide();
                }
            }
            (PopupState::NotStarted, _) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(r: &mut Recovery) {
        for _ in 0..500 {
            r.poll();
            if !r.running() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("tool did not finish");
    }

    #[test]
    fn missing_tool_shows_check_your_connection() {
        let ctx = egui::Context::default();
        let mut r = Recovery::with_tool("/nonexistent/rm_recover".into());
        r.discover(&ctx);
        wait(&mut r);
        assert!(r.visible);
        assert_eq!(r.popup, PopupState::ConnectionError);
    }

    /// Draws every state headless; Escape does not close the popup (the page under it is
    /// covered by ui::tests::escape_under_the_recovery_popup_keeps_the_page).
    #[test]
    fn every_state_draws() {
        let ctx = egui::Context::default();
        let mut r = Recovery::with_tool("/nonexistent/rm_recover".into());
        r.visible = true;
        for popup in [
            PopupState::ConnectionError,
            PopupState::ReadyForRecovery,
            PopupState::FlashInProgress,
            PopupState::Success,
            PopupState::RecoveryFailed,
        ] {
            for kind in [Kind::Rootfs, Kind::All] {
                r.popup = popup;
                r.kind = kind;
                r.state.last_task = "Flash".into();
                let mut input = egui::RawInput::default();
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                });
                ctx.run_ui(input, |ui| {
                    r.ui(ui);
                }).textures_delta.clear();
                assert!(r.visible && r.popup == popup, "{popup:?} {kind:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn discover_then_reset_with_a_fake_tool() {
        // A shell script standing in for the tool; it touches no device.
        let dir = std::env::temp_dir().join(format!("rmclient-recovery-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("fake_recover");
        std::fs::write(
            &tool,
            "#!/bin/sh\necho '{\"fields\":{\"command\":\"'$2'\",\"progress\":100,\"task\":\"Done\",\"status\":\"OK\"}}'\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ctx = egui::Context::default();
        let mut r = Recovery::with_tool(tool.clone());
        r.discover(&ctx);
        wait(&mut r);
        assert_eq!(r.popup, PopupState::ReadyForRecovery);
        r.restore = false;
        r.proceed(&ctx);
        assert_eq!((r.popup, r.kind), (PopupState::FlashInProgress, Kind::All));
        wait(&mut r);
        std::fs::remove_file(&tool).ok();
        std::fs::remove_dir(&dir).ok();
        assert_eq!(r.popup, PopupState::Success);
        assert_eq!((r.state.progress, r.state.last_task.as_str()), (100.0, "Done"));
        r.hide();
        assert_eq!((r.visible, r.popup), (false, PopupState::NotStarted));
    }
}
