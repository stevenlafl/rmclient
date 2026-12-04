//! snapshot [--bench URL] <out.png>
//! Test tool, not app behaviour: runs the client engine with a paired rmclient profile, presses
//! Accept on the user's behalf, saves the first full picture as PNG and exits. Without --bench
//! it uses the production profile and the real cloud.
use anyhow::{Context, Result, bail};
use rmclient::api::{Api, Cloud};
use rmclient::engine::{self, Cmd, Event, SharedFb};
use rmclient::rfb::rgb565_to_rgb32;
use rmclient::store;
use tokio::sync::mpsc::unbounded_channel;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,datachannel=warn")).init();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let cloud = match args.iter().position(|a| a == "--bench") {
        Some(i) => {
            let url = args.get(i + 1).context("--bench needs a URL")?.clone();
            args.drain(i..=i + 1);
            Cloud::Bench(url::Url::parse(&url)?)
        }
        None => Cloud::Production,
    };
    let out = args.first().context("usage: snapshot [--bench URL] <out.png>")?.clone();
    let p = store::load(&cloud)?;
    if p.device_token.is_none() {
        bail!("not paired with {}", store::profile_name(&cloud));
    }
    let mut api = Api::new(cloud, p.device_id, p.device_token)?;
    api.refresh_user_token().await?;

    let fb = SharedFb::default();
    let (cmds, crx) = unbounded_channel();
    let (etx, mut events) = unbounded_channel();
    tokio::spawn(engine::run(api, fb.clone(), crx, etx));
    // The first update after the handshake is the whole screen. Accept waits for the
    // notifications socket too: the offer comes back on it, and the login join can finish first.
    let (mut dialog, mut listening) = (false, false);
    loop {
        match events.recv().await.context("engine stopped")? {
            Event::ServerAvailable => dialog = true,
            Event::NotificationsConnected => listening = true,
            Event::Updated(..) => break,
            Event::Disconnected { reason, code } => bail!("session ended before a picture: {reason} ({code})"),
            _ => {}
        }
        if dialog && listening {
            dialog = false;
            cmds.send(Cmd::Accept)?;
        }
    }
    {
        let g = fb.lock().unwrap();
        let f = g.as_ref().context("no framebuffer")?;
        let mut rgb = Vec::with_capacity(f.pixels.len() * 3);
        for px in &f.pixels {
            let c = rgb565_to_rgb32(*px);
            rgb.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8]);
        }
        let file = std::io::BufWriter::new(std::fs::File::create(&out)?);
        let mut enc = png::Encoder::new(file, f.width as u32, f.height as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header()?.write_image_data(&rgb)?;
        println!("wrote {out} ({}x{})", f.width, f.height);
    }
    cmds.send(Cmd::Stop)?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    Ok(())
}
