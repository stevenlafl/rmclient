//! rmclient: the reMarkable desktop app's Screen Share, on Linux.
//!
//!   rmclient [--bench URL] pair <one-time code>   pair this computer with the account
//!   rmclient [--bench URL] sync                   one download-only sync of the library
//!   rmclient fetch-resources                      download and unpack the app's resources
//!                                                 (appres) now, as the first start does
//!   rmclient [--bench URL] [FILE...]              run the app; unpaired, it shows the login.
//!                                                 FILEs import into My files as the app's
//!                                                 "open with" does; with the app already
//!                                                 running they go to it (openwith.rs)
//!
//! Without --bench it talks to the real reMarkable cloud. Pairing adds a "desktop-windows"
//! entry to the account, the same as installing the official app.

// A release build on Windows is a GUI program, as reMarkable.exe is, so starting it opens no
// console window; main attaches to the console of a shell that started it, for pair and sync.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rmclient::api::{Api, Cloud};
use rmclient::engine::{self, SharedFb};
use rmclient::{auth, store, ui};
use tokio::sync::mpsc;

fn usage() -> ! {
    eprintln!("usage: rmclient [--bench URL] [pair <code> | sync | fetch-resources | FILE...]");
    std::process::exit(2);
}

fn main() -> Result<()> {
    #[cfg(windows)]
    // SAFETY: no arguments to check; it fails harmlessly when there is no parent console.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,datachannel=warn,wgpu_hal=warn,wgpu_core=warn,egui_wgpu=warn,zbus=warn,tracing=warn,egui_system_font_provider=error")).init();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let cloud = match args.iter().position(|a| a == "--bench") {
        Some(i) => {
            let url = args.get(i + 1).cloned().unwrap_or_else(|| usage());
            args.drain(i..=i + 1);
            Cloud::Bench(url::Url::parse(&url).context("bench URL")?)
        }
        None => Cloud::Production,
    };
    let rt = tokio::runtime::Runtime::new()?;
    match args.first().map(String::as_str) {
        Some("pair") => {
            let code = args.get(1).unwrap_or_else(|| usage()).clone();
            rt.block_on(pair(cloud, &code))
        }
        Some("sync") => rt.block_on(sync_once(cloud)),
        Some("fetch-resources") => rt.block_on(fetch_resources()),
        _ => run_app(rt, cloud, &args),
    }
}

/// ENHANCEMENT: the first start's resource download (appres), from a shell, with progress in
/// the log.
async fn fetch_resources() -> Result<()> {
    let http = rmclient::update::http()?;
    let root = rmclient::appres::root()?;
    let last = std::sync::atomic::AtomicU64::new(0);
    let progress = |s: rmclient::appres::Step| match s {
        rmclient::appres::Step::Download { got, total } => {
            let tenth = got * 10 / total.max(1);
            if last.swap(tenth, std::sync::atomic::Ordering::Relaxed) != tenth || got == 0 {
                log::info!("downloaded {got} of {total} bytes");
            }
        }
        rmclient::appres::Step::Unpack => log::info!("unpacking"),
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let q = rmclient::appres::ensure(&http, &root, &rmclient::appres::fetch::Config::default(), &cancel, &progress).await?;
    println!("app resources: {}", q.display());
    Ok(())
}

async fn pair(cloud: Cloud, code: &str) -> Result<()> {
    let mut p = store::load(&cloud)?;
    if p.device_token.is_some() {
        bail!("already paired ({}); remove {} to pair again", store::profile_name(&cloud), store::profile_path(&cloud)?.display());
    }
    let mut api = Api::new(cloud.clone(), p.device_id.clone(), None)?;
    p.device_token = Some(api.pair(code).await?);
    store::save(&cloud, &p)?;
    api.refresh_user_token().await?;
    println!("paired as {} ({})", p.device_id, store::profile_name(&cloud));
    Ok(())
}

/// One sync over store::data_dir (library/ and tree.json), plus the run a resolved conflict asks for.
async fn sync_once(cloud: Cloud) -> Result<()> {
    let p = store::load(&cloud)?;
    if p.device_token.is_none() {
        bail!("not paired; run pair first");
    }
    let mut api = Api::new(cloud.clone(), p.device_id.clone(), p.device_token.clone())?;
    let user = api.refresh_user_token().await?.user_id();
    let dir = store::data_dir(&cloud)?;
    let mut d = rmclient::sync::Syncer {
        t: rmclient::sync::Transport::new(api)?,
        library: dir.join("library"),
        tree_file: dir.join("tree.json"),
        reports: Default::default(),
        progress: Default::default(),
    };
    // A resolved conflict asks for another run at once, as in sync::service.
    loop {
        let o = d.run(&user).await?;
        println!(
            "generation {} root {} entries fetched {} files fetched {} removed {} entries uploaded {} files uploaded {} conflicts {:?} writes skipped {} schema hash mismatches {:?} sync again {}",
            o.generation,
            o.root.as_deref().unwrap_or("-"),
            o.entries_fetched,
            o.files_fetched,
            o.entries_removed,
            o.entries_uploaded,
            o.files_uploaded,
            o.conflicts,
            o.writes_skipped,
            o.hash_mismatches,
            o.sync_again
        );
        if !o.sync_again {
            break;
        }
    }
    println!("library: {}", d.library.display());
    Ok(())
}

fn run_app(rt: tokio::runtime::Runtime, cloud: Cloud, files: &[String]) -> Result<()> {
    let data = store::data_dir(&cloud)?;
    // FileImporterWindows: one app per profile; a second start hands its files over and exits.
    let instance = match rmclient::openwith::start(&data, files)? {
        rmclient::openwith::Start::First(i) => i,
        rmclient::openwith::Start::Handed => return Ok(()),
    };
    if let Ok(exe) = std::env::current_exe() {
        rmclient::update::remove_leftovers(&exe, std::env::consts::OS);
    }
    let bench = match &cloud {
        Cloud::Bench(u) => vec!["--bench".to_owned(), u.to_string()],
        Cloud::Production => vec![],
    };
    let p = store::load(&cloud)?;
    if p.device_token.is_none() {
        // Keep the generated device id: the app keeps its deviceID across logins.
        store::save(&cloud, &p)?;
    }
    let logged_in = p.device_token.is_some();
    let client_id = p.device_id.clone();
    // createTemplatesModel: the template library and its zipped imports, before the library
    // loads (its TemplateType entries become custom templates in ui with_library).
    rmclient::template::init(&data);

    let fb = SharedFb::default();
    let (ctx_tx, ctx_rx) = std::sync::mpsc::channel::<eframe::egui::Context>();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<engine::Cmd>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (ui_tx, ui_rx) = std::sync::mpsc::channel();
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (auth_tx, auth_rx) = mpsc::unbounded_channel();
    let (auth_ui_tx, auth_ui_rx) = std::sync::mpsc::channel();

    // The engine runs while logged in with a user token; the UI's commands go to whichever
    // engine is current. Dropping its sender ends it after the Stop.
    let current: Arc<Mutex<Option<mpsc::UnboundedSender<engine::Cmd>>>> = Arc::default();
    let cur = current.clone();
    rt.spawn(async move {
        while let Some(c) = cmd_rx.recv().await {
            if let Some(tx) = cur.lock().unwrap().as_ref() {
                tx.send(c).ok();
            }
        }
    });
    // The engine's events go to the UI, except SyncComplete and the notifications connect,
    // which kick the sync task as DocumentSyncInterfaceHelper's slots do.
    let (engine_tx, mut engine_rx) = mpsc::unbounded_channel::<engine::Event>();
    let kick: Arc<Mutex<Option<mpsc::UnboundedSender<rmclient::sync::Request>>>> = Arc::default();
    let last_success: Arc<Mutex<rmclient::sync::LastSuccess>> = Arc::default();
    let (k, ui_ev, ui_kick, last) = (kick.clone(), ev_tx.clone(), kick.clone(), last_success.clone());
    rt.spawn(async move {
        while let Some(e) = engine_rx.recv().await {
            let req = match e {
                engine::Event::SyncComplete => rmclient::sync::Request::sync_complete(),
                engine::Event::NotificationsConnected => {
                    // FUN_140136c80 waits for the library's ready state and then runs whole,
                    // so the request is computed then.
                    if !rmclient::ready::is_ready() {
                        log::info!("Library not ready, scheduling reconnect after ready state");
                        let (k, last) = (k.clone(), last.clone());
                        tokio::spawn(async move {
                            rmclient::ready::wait().await;
                            let l = last.lock().unwrap().0;
                            log::info!("Reconnect sync, last successful at {l:?}");
                            let req = rmclient::sync::Request::reconnect(l, std::time::Instant::now());
                            if let Some(tx) = k.lock().unwrap().as_ref() {
                                tx.send(req).ok();
                            }
                        });
                        continue;
                    }
                    let l = last.lock().unwrap().0;
                    log::info!("Reconnect sync, last successful at {l:?}");
                    rmclient::sync::Request::reconnect(l, std::time::Instant::now())
                }
                e => {
                    ui_ev.send(e).ok();
                    continue;
                }
            };
            if let Some(tx) = k.lock().unwrap().as_ref() {
                tx.send(req).ok();
            }
        }
    });
    let writable = rmclient::sync::writes_allowed(&cloud);
    let (efb, eev, sev, sdata) = (fb.clone(), engine_tx, ev_tx.clone(), data.clone());
    let sync_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>> = Arc::default();
    let switch: auth::EngineSwitch = Box::new(move |api, startup| match api {
        Some(api) => {
            let (tx, rx) = mpsc::unbounded_channel();
            *current.lock().unwrap() = Some(tx);
            tokio::spawn(engine::run(api.clone(), efb.clone(), rx, eev.clone()));
            // A login, or a first token fetched after startup, builds the sync helper and
            // requests a full sync (syncProtocolChanged -> requestSync); the stored token at
            // startup does not, and the first run comes from the notifications connect.
            // SyncComplete and later connects request more. A new helper has no last success.
            let (ktx, krx) = mpsc::unbounded_channel();
            *kick.lock().unwrap() = Some(ktx);
            *last_success.lock().unwrap() = Default::default();
            let (sev, last) = (sev.clone(), last_success.clone());
            let status = move |s: rmclient::sync::Status| {
                let st = match &s {
                    rmclient::sync::Status::Syncing => engine::SyncState::Syncing,
                    rmclient::sync::Status::Progress(c) => engine::SyncState::Progress(*c),
                    rmclient::sync::Status::Done(o) => {
                        sev.send(engine::Event::LibraryChanged { updated: o.updated.clone() }).ok();
                        sev.send(engine::Event::InactiveEntries(o.inactive.clone())).ok();
                        engine::SyncState::Done
                    }
                    rmclient::sync::Status::Failed { status, detail } => engine::SyncState::Failed { status: *status, detail: detail.clone() },
                };
                let code = match &st {
                    engine::SyncState::Syncing | engine::SyncState::Progress(_) => 0,
                    engine::SyncState::Done => 1,
                    engine::SyncState::Failed { status, .. } => *status,
                };
                last.lock().unwrap().status(code, std::time::Instant::now());
                sev.send(engine::Event::Sync(st)).ok();
            };
            // A full requestSync before the library is ready is dropped.
            let first = (!startup).then(rmclient::sync::Request::default).filter(|_| {
                let ready = rmclient::ready::is_ready();
                if !ready {
                    log::info!("full sync request ignored - library not ready");
                }
                ready
            });
            *sync_task.lock().unwrap() = Some(tokio::spawn(rmclient::sync::service(api, sdata.clone(), first, krx, status)));
        }
        None => {
            if let Some(tx) = current.lock().unwrap().take() {
                tx.send(engine::Cmd::Stop).ok();
            }
            kick.lock().unwrap().take();
            if let Some(t) = sync_task.lock().unwrap().take() {
                t.abort();
            }
        }
    });
    drop(ev_tx);
    rt.spawn(auth::run(cloud, p, req_rx, auth_tx, switch));

    // Hand events to the UI thread and wake it.
    let (ctx2_tx, ctx2_rx) = std::sync::mpsc::channel::<eframe::egui::Context>();
    rt.spawn_blocking(move || forward(ctx_rx, ev_rx, ui_tx));
    rt.spawn_blocking(move || forward(ctx2_rx, auth_rx, auth_ui_tx));

    // LanguageSettings: the stored LanguageCode, else the system language, else en.
    let translations = rmclient::i18n::app_dirs();
    let system = rmclient::i18n::os_system_language();
    rmclient::i18n::start(store::load_settings().language_code.as_deref(), &system, &translations);

    // ENHANCEMENT: no app resources anywhere, so the first frame starts their download (appres).
    let fetch_resources_now = rmclient::appres::fetch_enabled() && rmclient::i18n::resources().is_none();
    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            // UX-FIX(qml/main.qml:31): app shows "reMarkable"; we show "rmclient" because the
            // project is not reMarkable's product (trademark, docs/publishing.md 1).
            .with_title(ui::sheets::PRODUCT)
            // Wayland takes the window icon from the .desktop file named by the app id
            // (scripts/install-desktop.sh); Windows, macOS and X11 take this one, our own
            // (assets/icon, docs/publishing.md 1), not the app's logo.
            .with_app_id("rmclient")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/rmclient-256.png")).expect("the committed icon is a PNG"))
            .with_inner_size([1270.0, 875.0])
            .with_min_inner_size([420.0, 400.0]),
        // egui-winit sends Ctrl+V on only when the clipboard has text/plain or an image, so a
        // clipboard holding text/html alone never reached the Paste action; the keys come as
        // key events and ui::clipboard_events gives text fields their clipboard events.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    // UX-FIX(qml/main.qml:31): the app's name is "reMarkable"; ours is "rmclient" because the
    // project is not reMarkable's product (trademark, docs/publishing.md 1). eframe uses it only
    // as the default title and app id, both set above.
    eframe::run_native(
        ui::sheets::PRODUCT,
        opts,
        Box::new(move |cc| {
            ui::use_windows_wheel(&cc.egui_ctx);
            ctx_tx.send(cc.egui_ctx.clone()).ok();
            ctx2_tx.send(cc.egui_ctx.clone()).ok();
            Ok(Box::new(ui::App::new(cmd_tx, ui_rx, fb, logged_in).with_auth(req_tx, auth_ui_rx).with_client_id(&client_id).with_library(data.join("library")).with_sync_kick(ui_kick).with_writable(writable).with_open_with(data.clone()).with_translations(translations).with_whats_new(rmclient::i18n::resources().as_deref()).with_app_resources(fetch_resources_now)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    rt.shutdown_timeout(Duration::from_secs(1));
    // An installed update: the new build starts once this one has let go of the instance lock
    // (WinSparkle's installer is started before the app quits; a second rmclient would hand
    // over to this one and exit).
    drop(instance);
    if let Some(exe) = rmclient::update::take_relaunch() {
        if let Err(e) = std::process::Command::new(&exe).args(&bench).spawn() {
            log::error!("starting the updated {}: {e}", exe.display());
        }
    }
    Ok(())
}

fn forward<T>(ctx: std::sync::mpsc::Receiver<eframe::egui::Context>, mut rx: mpsc::UnboundedReceiver<T>, tx: std::sync::mpsc::Sender<T>) {
    let Ok(ctx) = ctx.recv() else { return };
    while let Some(e) = rx.blocking_recv() {
        if tx.send(e).is_err() {
            break;
        }
        ctx.request_repaint();
    }
}
