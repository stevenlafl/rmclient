//! rmclient: the reMarkable desktop app's Screen Share, on Linux.
//!
//!   rmclient [--bench URL] pair <one-time code>   pair this computer with the account
//!   rmclient [--bench URL]                        run the app: main window, Screen Share
//!
//! Without --bench it talks to the real reMarkable cloud. Pairing adds a "desktop-windows"
//! entry to the account, the same as installing the official app.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use rmclient::api::{Api, Cloud};
use rmclient::engine::{self, SharedFb};
use rmclient::{store, ui};
use tokio::sync::mpsc;

fn usage() -> ! {
    eprintln!("usage: rmclient [--bench URL] [pair <code>]");
    std::process::exit(2);
}

fn main() -> Result<()> {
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
        None => run_app(rt, cloud),
        _ => usage(),
    }
}

async fn pair(cloud: Cloud, code: &str) -> Result<()> {
    let mut p = store::load(&cloud)?;
    if p.device_token.is_some() {
        bail!("already paired ({}); remove its file under ~/.config/rmclient to pair again", store::profile_name(&cloud));
    }
    let mut api = Api::new(cloud.clone(), p.device_id.clone(), None)?;
    p.device_token = Some(api.pair(code).await?);
    store::save(&cloud, &p)?;
    api.refresh_user_token().await?;
    println!("paired as {} ({})", p.device_id, store::profile_name(&cloud));
    Ok(())
}

fn run_app(rt: tokio::runtime::Runtime, cloud: Cloud) -> Result<()> {
    let p = store::load(&cloud)?;
    let logged_in = p.device_token.is_some();

    let fb = SharedFb::default();
    let (ctx_tx, ctx_rx) = std::sync::mpsc::channel::<eframe::egui::Context>();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let (ui_tx, ui_rx) = std::sync::mpsc::channel();
    if logged_in {
        let mut api = Api::new(cloud, p.device_id, p.device_token)?;
        // The app fetches the user token at login, before Screen Share starts.
        rt.block_on(api.refresh_user_token())?;
        rt.spawn(engine::run(api, fb.clone(), cmd_rx, ev_tx));
    } else {
        // Not paired: the login wizard shows. Pairing from it comes with the login stage;
        // until then `rmclient pair <code>` pairs.
        drop((cmd_rx, ev_tx));
    }
    // Hand events to the UI thread and wake it.
    rt.spawn_blocking(move || {
        let Ok(ctx) = ctx_rx.recv() else { return };
        while let Some(e) = ev_rx.blocking_recv() {
            if ui_tx.send(e).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });

    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("reMarkable")
            // Wayland takes the window icon from the .desktop file named by the app id
            // (scripts/install-desktop.sh).
            .with_app_id("rmclient")
            .with_inner_size([1270.0, 875.0])
            .with_min_inner_size([420.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(
        "reMarkable",
        opts,
        Box::new(move |cc| {
            ctx_tx.send(cc.egui_ctx.clone()).ok();
            Ok(Box::new(ui::App::new(cmd_tx, ui_rx, fb, logged_in)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    rt.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}
