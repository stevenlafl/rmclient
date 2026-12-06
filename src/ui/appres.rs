//! ENHANCEMENT: the first-start download of the app's resources (crate::appres), shown as a
//! card in the main window's corner. The app has no such step: its resources are inside its
//! exe. The card does not block the window, so rmclient stays usable without the resources
//! as before (no typed-text layout, no templates or app icons); Cancel keeps what was
//! downloaded and the next start resumes it.
//!
//! Readers that look each time (resources_dir is not cached) see the files at once, but the
//! fonts, the missing-image icon, ink textures, SVG fonts and templates are each read once and
//! kept (absent included), and translations and What's new are read before the window opens,
//! so the card offers Restart, which starts rmclient again the way an installed update does
//! (update::request_relaunch).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, RichText};

use super::pal;
use crate::appres::{self, Step};

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Hidden,
    Starting,
    Downloading(u64, u64),
    Unpacking,
    Done,
    Failed(String),
}

/// Off unless main turns it on (with_app_resources), so no test window downloads anything.
#[derive(Clone)]
pub struct Fetcher {
    enabled: bool,
    started: bool,
    phase: Arc<Mutex<Phase>>,
    /// The running job's cancel flag; each run gets a fresh one.
    cancel: Arc<Mutex<Arc<AtomicBool>>>,
}

impl Default for Fetcher {
    fn default() -> Self {
        Fetcher { enabled: false, started: false, phase: Arc::new(Mutex::new(Phase::Hidden)), cancel: Arc::default() }
    }
}

impl Fetcher {
    pub fn new(enabled: bool) -> Self {
        Fetcher { enabled, ..Default::default() }
    }

    /// Once per run, on the first frame.
    pub fn start(&mut self, ctx: &egui::Context) {
        if self.enabled && !self.started {
            self.started = true;
            self.run(ctx);
        }
    }

    fn run(&self, ctx: &egui::Context) {
        // A cancelled run may still be winding down; it keeps the old flag.
        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancel.lock().unwrap() = cancel.clone();
        let me = self.clone();
        *self.phase.lock().unwrap() = Phase::Starting;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let set = |p: Phase| {
                if !cancel.load(Ordering::Relaxed) {
                    *me.phase.lock().unwrap() = p;
                    ctx.request_repaint();
                }
            };
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let r = rt.block_on(async {
                let http = crate::update::http()?;
                let root = appres::root()?;
                let progress = |s: Step| match s {
                    Step::Download { got, total } => set(Phase::Downloading(got, total)),
                    Step::Unpack => set(Phase::Unpacking),
                };
                appres::ensure(&http, &root, &appres::fetch::Config::default(), &cancel, &progress).await
            });
            match r {
                Ok(q) => {
                    log::info!("app resources in {}", q.display());
                    set(Phase::Done)
                }
                Err(e) if matches!(e.downcast_ref::<appres::fetch::Error>(), Some(appres::fetch::Error::Cancelled)) => {}
                Err(e) => {
                    log::warn!("getting the app resources failed: {e:#}");
                    set(Phase::Failed(format!("{e:#}")))
                }
            }
        });
    }

    fn hide(&self) {
        *self.phase.lock().unwrap() = Phase::Hidden;
    }

    /// The card, bottom right over the window, when there is something to show.
    pub fn draw(&self, ctx: &egui::Context) {
        let phase = self.phase.lock().unwrap().clone();
        if phase == Phase::Hidden {
            return;
        }
        let mut hide = false;
        egui::Area::new(egui::Id::unique("app-resources"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0))
            .show(ctx, |ui| {
                egui::Frame::new().fill(pal().surface).corner_radius(8.0).inner_margin(16.0).stroke(egui::Stroke::new(1.0, Color32::from_gray(0xcc))).show(ui, |ui| {
                    ui.set_width(380.0);
                    let heading = |ui: &mut egui::Ui, s: &str| ui.label(RichText::new(s).size(16.0).strong().color(pal().ink));
                    let text = |ui: &mut egui::Ui, s: &str| ui.label(RichText::new(s).size(13.0).color(pal().ink));
                    heading(ui, "reMarkable fonts and templates");
                    ui.add_space(6.0);
                    match &phase {
                        Phase::Hidden => {}
                        Phase::Starting | Phase::Downloading(..) => {
                            text(ui, "rmclient uses the reMarkable app's own fonts, templates, icons and translations. They are not shipped with rmclient, so it is downloading reMarkable's Windows installer from downloads.remarkable.com to unpack them on this computer.");
                            ui.add_space(6.0);
                            let (got, total) = match phase {
                                Phase::Downloading(g, t) => (g, t),
                                _ => (0, appres::PINNED.length),
                            };
                            ui.add(egui::ProgressBar::new(if total > 0 { got as f32 / total as f32 } else { 0.0 }));
                            text(ui, &format!("{} of {}", size(got), size(total)));
                            if ui.button("Cancel").clicked() {
                                self.cancel.lock().unwrap().store(true, Ordering::Relaxed);
                                hide = true;
                            }
                        }
                        Phase::Unpacking => {
                            text(ui, "Unpacking...");
                            ui.add(egui::Spinner::new());
                        }
                        Phase::Done => {
                            text(ui, "Done. Restart rmclient to use them.");
                            ui.horizontal(|ui| {
                                if ui.button("Restart").clicked() {
                                    match std::env::current_exe() {
                                        Ok(exe) => {
                                            crate::update::request_relaunch(exe);
                                            ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                                        }
                                        Err(e) => log::warn!("restarting: {e}"),
                                    }
                                    hide = true;
                                }
                                hide |= ui.button("Later").clicked();
                            });
                        }
                        Phase::Failed(msg) => {
                            text(ui, "The download did not finish. rmclient works without these files, but typed text, templates and the app's icons are missing.");
                            ui.label(RichText::new(msg).size(11.0).color(Color32::GRAY));
                            ui.horizontal(|ui| {
                                if ui.button("Retry").clicked() {
                                    self.run(ui.ctx());
                                }
                                hide |= ui.button("Close").clicked();
                            });
                        }
                    }
                });
            });
        if hide {
            self.hide();
        }
    }
}

/// Sizes as the update window shows them (SI, one decimal).
fn size(b: u64) -> String {
    let f = b as f64;
    match b {
        0..1000 => format!("{b} bytes"),
        1000..1_000_000 => format!("{:.1} kB", f / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", f / 1e6),
        _ => format!("{:.1} GB", f / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The card draws in every phase, nothing while hidden, and is off unless main turns it on.
    #[test]
    fn the_card_draws_each_phase_and_starts_only_when_enabled() {
        let ctx = egui::Context::default();
        let mut f = Fetcher::default();
        f.start(&ctx);
        assert_eq!(*f.phase.lock().unwrap(), Phase::Hidden, "a default window never downloads");
        let shapes = |f: &Fetcher| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| f.draw(ui.ctx()));
            out.textures_delta.clear();
            out.shapes.len()
        };
        let empty = shapes(&f);
        for p in [Phase::Starting, Phase::Downloading(5_000_000, 100_005_368), Phase::Unpacking, Phase::Done, Phase::Failed("HTTP 500".into())] {
            *f.phase.lock().unwrap() = p.clone();
            assert!(shapes(&f) > empty, "{p:?} shows the card");
        }
        assert_eq!(size(100_005_368), "100.0 MB");
    }
}
