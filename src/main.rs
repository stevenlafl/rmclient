//! rmclient: view a reMarkable tablet's Screen Share on Linux.
//!
//!   rmclient [--bench URL] pair <one-time code>   pair this computer with the account
//!   rmclient [--bench URL] view                   open a window and show the tablet
//!   rmclient [--bench URL] snapshot <out.png>     save the first full picture and exit
//!
//! Without --bench it talks to the real reMarkable cloud. Pairing adds a "desktop-windows"
//! entry to the account, the same as installing the official app.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use rmclient::api::{Api, Cloud};
use rmclient::rfb::rgb565_to_rgb32;
use rmclient::session::{self, Event, SharedFb};
use rmclient::{store, view};
use tokio::sync::mpsc;

fn usage() -> ! {
    eprintln!("usage: rmclient [--bench URL] pair <code> | view | snapshot <out.png>");
    std::process::exit(2);
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,datachannel=warn")).init();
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
        Some("view") => view_window(rt, cloud),
        Some("snapshot") => {
            let out = args.get(1).unwrap_or_else(|| usage()).clone();
            rt.block_on(snapshot(cloud, &out))
        }
        _ => usage(),
    }
}

fn api_for(cloud: &Cloud) -> Result<Api> {
    let p = store::load(cloud)?;
    if p.device_token.is_none() {
        bail!("not paired with {}: run `rmclient pair <code>` first", store::profile_name(cloud));
    }
    Api::new(cloud.clone(), p.device_id, p.device_token)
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

fn view_window(rt: tokio::runtime::Runtime, cloud: Cloud) -> Result<()> {
    let mut api = api_for(&cloud)?;
    let fb = SharedFb::default();
    let el = winit::event_loop::EventLoop::<Event>::with_user_event().build()?;
    let proxy = el.create_proxy();
    let fb2 = fb.clone();
    rt.spawn(async move {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let p2 = proxy.clone();
        let fwd = tokio::spawn(async move {
            while let Some(e) = rx.recv().await {
                if p2.send_event(e).is_err() {
                    break;
                }
            }
        });
        let end = match session::run(&mut api, fb2, tx).await {
            Ok(s) => s,
            Err(e) => format!("error: {e:#}"),
        };
        fwd.await.ok();
        proxy.send_event(Event::Ended(end)).ok();
    });
    let mut app = view::App::new(fb);
    el.run_app(&mut app)?;
    rt.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}

async fn snapshot(cloud: Cloud, out: &str) -> Result<()> {
    let mut api = api_for(&cloud)?;
    let fb = SharedFb::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let fb2 = fb.clone();
    let task = tokio::spawn(async move { session::run(&mut api, fb2, tx).await });
    // The first update after the handshake is the whole screen.
    loop {
        match rx.recv().await {
            Some(Event::Updated(..)) => break,
            Some(_) => {}
            None => bail!("session ended before a picture arrived: {:?}", task.await?),
        }
    }
    let g = fb.lock().unwrap();
    let f = g.as_ref().context("no framebuffer")?;
    let mut rgb = Vec::with_capacity(f.pixels.len() * 3);
    for p in &f.pixels {
        let c = rgb565_to_rgb32(*p);
        rgb.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8]);
    }
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(out)?), f.width as u32, f.height as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.write_header()?.write_image_data(&rgb)?;
    println!("wrote {out} ({}x{})", f.width, f.height);
    task.abort();
    Ok(())
}
