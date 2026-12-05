//! WinSparkle's "Software Update" window (vslavik/winsparkle v0.9.1 src/ui.cpp UpdateDialog),
//! drawn over the main window. The flow and texts are WinSparkle's; the rules are in
//! crate::update.

use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, Key, RichText, Vec2};

use crate::update::{self, Checker, Found, Item};
use super::pal;

const APP_NAME: &str = "rmclient";

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Hidden,
    /// ShowCheckingUpdates: "Checking for updates..." with Cancel.
    Checking,
    UpToDate,
    Error(String),
    /// StateUpdateAvailable without auto-install (the hourly check found one).
    Available(Item),
    Downloading(u64, Option<u64>),
    /// StateUpdateDownloaded: "Ready to install." with Install update; `failed` once an
    /// install failed ("Failed to launch the installer.", a message box in WinSparkle).
    Ready { path: std::path::PathBuf, failed: bool },
    /// OnRunInstaller: "Launching the installer..." while the package is put in place.
    Installing,
}

/// The updater behind Help > Check for updates. None of it runs without a feed
/// (canUpdateThroughSparkle false).
#[derive(Clone)]
pub struct Updater {
    feed: Option<String>,
    phase: Arc<Mutex<Phase>>,
    /// Bumped by Cancel and Close so a running check or download drops its result.
    generation: Arc<Mutex<u64>>,
    started: bool,
}

impl Default for Updater {
    fn default() -> Self {
        Self { feed: update::feed_url(), phase: Arc::new(Mutex::new(Phase::Hidden)), generation: Arc::default(), started: false }
    }
}

fn spawn(f: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(f);
        }
    });
}

impl Updater {
    pub fn enabled(&self) -> bool {
        self.feed.is_some()
    }

    fn set(&self, generation: u64, p: Phase, ctx: &egui::Context) {
        if *self.generation.lock().unwrap() == generation {
            *self.phase.lock().unwrap() = p;
            ctx.request_repaint();
        }
    }

    fn generation(&self) -> u64 {
        *self.generation.lock().unwrap()
    }

    fn hide(&self) {
        *self.generation.lock().unwrap() += 1;
        *self.phase.lock().unwrap() = Phase::Hidden;
    }

    /// win_sparkle_init with automatic checks on: PeriodicUpdateChecker, once per run.
    pub fn start(&mut self, ctx: &egui::Context) {
        if self.started || self.feed.is_none() {
            return;
        }
        self.started = true;
        let (me, ctx) = (self.clone(), ctx.clone());
        spawn(async move {
            let Ok(http) = update::http() else { return };
            let feed = me.feed.clone().unwrap();
            loop {
                tokio::time::sleep(update::until_next_check(&update::load_state(), now())).await;
                match update::check(&http, &feed, Checker::Periodic).await {
                    // Only a found update shows the window; a quiet check stays quiet.
                    Ok(Found::Available(item)) if *me.phase.lock().unwrap() == Phase::Hidden => {
                        let g = me.generation();
                        me.set(g, Phase::Available(item), &ctx);
                    }
                    Ok(_) => {}
                    // A failed check sets no LastCheckTime; Run still waits the interval.
                    Err(err) => {
                        log::warn!("update check failed: {err:#}");
                        tokio::time::sleep(update::CHECK_INTERVAL).await;
                    }
                }
            }
        });
    }

    /// win_sparkle_check_update_with_ui_and_install: ManualAutoInstallUpdateChecker.
    pub fn check_now(&self, ctx: &egui::Context) {
        let Some(feed) = self.feed.clone() else { return };
        self.hide();
        let g = self.generation();
        *self.phase.lock().unwrap() = Phase::Checking;
        let (me, ctx) = (self.clone(), ctx.clone());
        spawn(async move {
            let Ok(http) = update::http() else { return };
            match update::check(&http, &feed, Checker::Manual).await {
                Ok(Found::UpToDate) => me.set(g, Phase::UpToDate, &ctx),
                // ui_and_install: installAutomatically, so the update downloads at once and
                // installs when downloaded (StateUpdateAvailable, StateUpdateDownloaded).
                Ok(Found::Available(item)) => me.download(g, http, item, ctx, true).await,
                Err(err) => {
                    log::warn!("update check failed: {err:#}");
                    me.set(g, Phase::Error(ERROR_CHECK.into()), &ctx)
                }
            }
        });
    }

    async fn download(&self, g: u64, http: reqwest::Client, item: Item, ctx: egui::Context, automatically: bool) {
        let dir = match update::download_dir() {
            Ok(d) => d,
            Err(err) => return self.set(g, Phase::Error(format!("{err:#}")), &ctx),
        };
        let r = update::download(&http, &item, &dir, |got, total| self.set(g, Phase::Downloading(got, total), &ctx)).await;
        match r {
            Ok(path) if automatically => {
                self.set(g, Phase::Ready { path: path.clone(), failed: false }, &ctx);
                self.run_installer(path, &ctx);
            }
            Ok(path) => self.set(g, Phase::Ready { path, failed: false }, &ctx),
            Err(err) => {
                log::warn!("update download failed: {err:#}");
                self.set(g, Phase::Error(ERROR_CHECK.into()), &ctx)
            }
        }
    }

    /// Install update (OnInstall) from the Available state.
    fn install(&self, item: Item, ctx: &egui::Context) {
        let g = self.generation();
        let (me, ctx) = (self.clone(), ctx.clone());
        *self.phase.lock().unwrap() = Phase::Downloading(0, item.length);
        spawn(async move {
            let Ok(http) = update::http() else { return };
            me.download(g, http, item, ctx, false).await;
        });
    }

    /// OnRunInstaller: WinSparkle runs the downloaded installer and asks the app to quit. Ours
    /// puts the package in place (update::install), then quits; main starts the new build once
    /// the window is gone (update::take_relaunch). A failure stays on Ready to install.
    fn run_installer(&self, path: std::path::PathBuf, ctx: &egui::Context) {
        let g = self.generation();
        *self.phase.lock().unwrap() = Phase::Installing;
        ctx.request_repaint();
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = std::env::current_exe().map_err(anyhow::Error::from).and_then(|exe| update::install(&path, &exe, std::env::consts::OS).map(|()| exe));
            match r {
                Ok(exe) => {
                    update::request_relaunch(exe);
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                    ctx.request_repaint();
                }
                Err(err) => {
                    log::warn!("installing the update failed: {err:#}");
                    me.set(g, Phase::Ready { path, failed: true }, &ctx);
                }
            }
        });
    }

    /// The window, when one is up. Drawn after everything else.
    pub fn draw(&self, ui: &mut egui::Ui) {
        let phase = self.phase.lock().unwrap().clone();
        if phase == Phase::Hidden {
            return;
        }
        let r = ui.max_rect();
        ui.painter().rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 0x88));
        let height = if matches!(phase, Phase::Available(_)) { 360.0 } else { 200.0 };
        let card = egui::Rect::from_center_size(r.center(), Vec2::new(520.0, height));
        ui.painter().rect_filled(card, 8.0, pal().surface);
        let mut close = ui.input(|i| i.key_pressed(Key::Escape));
        ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(24.0)), |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Software Update").size(12.0).color(Color32::GRAY));
                ui.add_space(8.0);
                let heading = |ui: &mut egui::Ui, s: &str| ui.label(RichText::new(s).size(18.0).strong().color(pal().ink));
                let text = |ui: &mut egui::Ui, s: &str| ui.label(RichText::new(s).size(14.0).color(pal().ink));
                match &phase {
                    Phase::Hidden => {}
                    Phase::Checking => {
                        text(ui, "Checking for updates...");
                        ui.add(egui::Spinner::new());
                        close |= ui.button("Cancel").clicked();
                    }
                    Phase::UpToDate => {
                        heading(ui, "You're up to date!");
                        text(ui, &format!("{APP_NAME} {} is currently the newest version available.", update::BUILD_VERSION));
                        close |= ui.button("Close").clicked();
                    }
                    Phase::Error(msg) => {
                        heading(ui, "Update Error!");
                        text(ui, msg);
                        close |= ui.button("Cancel").clicked();
                    }
                    Phase::Available(item) => {
                        heading(ui, &format!("A new version of {APP_NAME} is available!"));
                        text(
                            ui,
                            &format!(
                                "{APP_NAME} {} is now available (you have {}). Would you like to download it now?",
                                item.shown_version(),
                                update::BUILD_VERSION
                            ),
                        );
                        if !item.description.is_empty() || !item.release_notes_url.is_empty() {
                            ui.add_space(8.0);
                            text(ui, "Release notes:");
                            egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                                if item.description.is_empty() {
                                    ui.hyperlink(&item.release_notes_url);
                                } else {
                                    text(ui, &item.description);
                                }
                            });
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Skip this version").clicked() {
                                if let Err(err) = update::skip(item) {
                                    log::warn!("saving SkipThisVersion failed: {err:#}");
                                }
                                close = true;
                            }
                            close |= ui.button("Remind me later").clicked();
                            if ui.button("Install update").clicked() {
                                self.install(item.clone(), ui.ctx());
                            }
                        });
                    }
                    Phase::Downloading(got, total) => {
                        text(ui, "Downloading update...");
                        match total {
                            Some(t) if *t > 0 => {
                                ui.add(egui::ProgressBar::new(*got as f32 / *t as f32));
                                text(ui, &format!("{} of {}", size(*got), size(*t)));
                            }
                            _ => {
                                ui.add(egui::Spinner::new());
                                text(ui, &size(*got));
                            }
                        }
                        close |= ui.button("Cancel").clicked();
                    }
                    Phase::Ready { path, failed } => {
                        text(ui, "Ready to install.");
                        ui.add(egui::ProgressBar::new(1.0));
                        if *failed {
                            text(ui, "Failed to launch the installer.");
                        }
                        // Only Install update shows here (HIDE(m_closeButtonSizer)); Escape
                        // still closes the window.
                        if ui.button("Install update").clicked() {
                            self.run_installer(path.clone(), ui.ctx());
                        }
                    }
                    Phase::Installing => {
                        text(ui, "Launching the installer...");
                        ui.add(egui::Spinner::new());
                    }
                }
            });
        });
        if close {
            self.hide();
        }
    }
}

/// UpdateDialog::StateUpdateError for Err_Generic, which any check or download failure gives.
const ERROR_CHECK: &str = "An error occurred in retrieving update information; are you connected to the internet? Please try again later.";

/// wxFileName::GetHumanReadableSize(n, "", 1, wxSIZE_CONV_SI).
fn size(b: u64) -> String {
    let f = b as f64;
    match b {
        0..1000 => format!("{b} bytes"),
        1000..1_000_000 => format!("{:.1} kB", f / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", f / 1e6),
        _ => format!("{:.1} GB", f / 1e9),
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}
