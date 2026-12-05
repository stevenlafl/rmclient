//! A simulated tablet for end-to-end tests and manual viewer runs against the test bench.
//!
//! Follows ../../../tablet/docs/screenshare-server.md: owns the room and keeps it alive every
//! 30 s, offers to whoever broadcasts request-offer (one peer per viewer), creates the
//! `screenshare` channel with default settings, answers the 12-byte client handshake with the
//! negotiated version, pings every second, sends updates at most every 20 ms, and on stop sends
//! shutdown and deletes the room without closing the channel. Large messages are split into
//! 64 KiB DataChannel messages, as the app's Channel::write splits by maxMessageSize.
//!
//! This only proves the client agrees with the same docs the simulator was written from. It is
//! not evidence of interoperability with the real tablet.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use rmclient::api::{Api, Cloud, Notification};
use rmclient::rfb::{self, Framebuffer, Rect};
use rmclient::webrtc::{LABEL, Peer, PeerEvent};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::interval;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

pub const CHUNK: usize = 64 * 1024;

/// Mint a one-time code on the bench and pair `device_id` with it.
pub async fn pair_on_bench(base: &Url, device_id: &str, desc: &str) -> Result<Api> {
    let code: serde_json::Value =
        reqwest::Client::new().post(base.join("/bench/v1/otc")?).send().await?.json().await?;
    let mut api = Api::new(Cloud::Bench(base.clone()), device_id.into(), None)?;
    api.pair_as(code["code"].as_str().context("no code")?, desc).await?;
    Ok(api)
}

const WHITE: u16 = 0xffff;
const BLACK: u16 = 0x0000;
const GRID: u16 = 0xc618; // light grey

/// The page the sim starts with: white, a grey 100 px grid, a black border and a black
/// triangle in the top-left corner, so a viewer can tell orientation and placement by eye.
pub fn draw_page(fb: &mut Framebuffer) {
    let (w, h) = (fb.width as usize, fb.height as usize);
    for y in 0..h {
        for x in 0..w {
            let border = x < 4 || y < 4 || x >= w - 4 || y >= h - 4;
            let marker = x + y < 160;
            let grid = x % 100 == 0 || y % 100 == 0;
            fb.pixels[y * w + x] = if border || marker { BLACK } else if grid { GRID } else { WHITE };
        }
    }
}

/// Pen position for update `n`: a wavy line working down the page.
pub fn pen(n: u32, w: u16, h: u16) -> (u16, u16) {
    let (w, h) = (w as f64, h as f64);
    let x = w / 2.0 + w * 0.38 * (n as f64 * 0.05).sin();
    let m = h / 12.0;
    let y = m + (n as f64 * 3.0) % (h - 2.0 * m);
    (x as u16, y as u16)
}

/// Draw a pen dot into the sim's own picture and return the rect around it.
pub fn draw_dot(fb: &mut Framebuffer, (cx, cy): (u16, u16), r: i32) -> (u16, u16, u16, u16) {
    let (w, h) = (fb.width as i32, fb.height as i32);
    let (x0, y0) = ((cx as i32 - r).max(0), (cy as i32 - r).max(0));
    let (x1, y1) = ((cx as i32 + r + 1).min(w), (cy as i32 + r + 1).min(h));
    for y in y0..y1 {
        for x in x0..x1 {
            let (dx, dy) = (x - cx as i32, y - cy as i32);
            if dx * dx + dy * dy <= r * r {
                fb.pixels[(y * w + x) as usize] = BLACK;
            }
        }
    }
    (x0 as u16, y0 as u16, (x1 - x0) as u16, (y1 - y0) as u16)
}

/// A rect carrying the current pixels of `fb` in that area.
pub fn rect_from(fb: &Framebuffer, x: u16, y: u16, w: u16, h: u16) -> Rect {
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 2);
    for yy in y..y + h {
        for xx in x..x + w {
            pixels.extend_from_slice(&fb.pixels[yy as usize * fb.width as usize + xx as usize].to_le_bytes());
        }
    }
    Rect { x, y, w, h, pixels }
}

#[derive(Default)]
pub struct Script {
    pub width: u16,
    pub height: u16,
    /// Number of updates after the first full frame; 0 runs until the process stops.
    pub updates: u32,
    pub rotation: i32,
    pub cursor: (u16, u16),
    /// Counts request-offer broadcasts the tablet received, for tests.
    pub offers: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// When set, open a second `screenshare` channel to each viewer once it has shaken hands,
    /// and set the flag when the viewer closes that channel.
    pub second_channel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Wait this long after a request-offer before offering, to model a slow link.
    pub offer_delay: std::time::Duration,
    /// Notified once the tablet's room exists, so a test can start its viewer after it.
    pub room: std::sync::Arc<tokio::sync::Notify>,
}

struct Viewer {
    peer: Peer,
    events: mpsc::UnboundedReceiver<PeerEvent>,
    version: Option<u16>,
    second: Option<mpsc::UnboundedReceiver<PeerEvent>>,
}

/// Run the tablet. Returns the picture it ended with, for comparison with a viewer's copy.
pub async fn run_tablet(mut api: Api, script: Script) -> Result<Framebuffer> {
    let mut ws = api.connect_notifications().await?;
    let room = api.create_room().await?;
    log::info!("sim tablet: room {}", room.id);
    script.room.notify_one();
    let mut viewers: HashMap<String, Viewer> = HashMap::new();
    let mut fb = Framebuffer::new(script.width, script.height);
    draw_page(&mut fb);
    let mut keepalive = interval(Duration::from_secs(30));
    let mut ping = interval(Duration::from_secs(1));
    let mut tick = interval(Duration::from_millis(20));
    let mut sent = 0u32;
    let mut started = false;
    keepalive.tick().await;

    loop {
        tokio::select! {
            _ = keepalive.tick() => api.keepalive(&room.id).await?,
            _ = ping.tick() => {
                for v in viewers.values_mut().filter(|v| v.version.is_some()) {
                    v.peer.send(&rfb::encode_ping()).ok();
                }
            }
            _ = tick.tick() => {
                if !viewers.values().any(|v| v.version.is_some()) {
                    continue;
                }
                let rects = if !started {
                    started = true;
                    vec![rect_from(&fb, 0, 0, script.width, script.height)]
                } else if script.updates == 0 || sent < script.updates {
                    sent += 1;
                    // One stroke segment per update, as a pen drawing a line.
                    let (x, y, w, h) = draw_dot(&mut fb, pen(sent, script.width, script.height), 5);
                    vec![rect_from(&fb, x, y, w, h)]
                } else {
                    for v in viewers.values_mut().filter(|v| v.version.is_some()) {
                        v.peer.send(&rfb::encode_shutdown()).ok();
                    }
                    api.delete_room(&room.id).await?;
                    // Give the shutdown time to leave before the peers drop.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    return Ok(fb);
                };
                let bytes = rfb::encode_update(&rects)?;
                let mut gone = Vec::new();
                for (id, v) in viewers.iter_mut().filter(|(_, v)| v.version.is_some()) {
                    let sent_ok = bytes.chunks(CHUNK).try_for_each(|c| v.peer.send(c)).is_ok()
                        && (sent != 1 || v.peer.send(&rfb::encode_cursor(script.cursor.0, script.cursor.1)).is_ok());
                    if !sent_ok {
                        gone.push(id.clone());
                    }
                }
                for id in gone {
                    // A viewer that went away costs only its own peer.
                    log::info!("sim tablet: viewer {id} gone");
                    viewers.remove(&id);
                }
            }
            m = ws.next() => {
                let m = m.context("notifications closed")??;
                match m {
                    Message::Text(t) => {
                        let Some(n) = Notification::parse(&t) else { continue };
                        let Some(src) = n.source.clone() else { continue };
                        if src == api.device_id || n.event != "ScreenshareMessage" {
                            continue;
                        }
                        match n.data["type"].as_str() {
                            Some("request-offer") => {
                                script.offers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                if !script.offer_delay.is_zero() {
                                    tokio::time::sleep(script.offer_delay).await;
                                }
                                let (tx, rx) = mpsc::unbounded_channel();
                                let mut peer = Peer::new(&room.ice_servers, tx.clone())?;
                                peer.create_channel(tx)?;
                                viewers.insert(src.clone(), Viewer { peer, events: rx, version: None, second: None });
                                log::info!("sim tablet: offering to {src}");
                            }
                            Some("webtrc") => {
                                if let Some(v) = viewers.get_mut(&src) {
                                    v.peer.handle(&n.data["payload"])?;
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Ping(p) => ws.send(Message::Pong(p)).await?,
                    _ => {}
                }
            }
            // Drain peer events for every viewer.
            _ = tokio::time::sleep(Duration::from_millis(5)) => {}
        }

        let ids: Vec<String> = viewers.keys().cloned().collect();
        for id in ids {
            let mut outgoing = Vec::new();
            let mut closed = false;
            let v = viewers.get_mut(&id).unwrap();
            while let Ok(e) = v.events.try_recv() {
                match e {
                    PeerEvent::Signal(p) => outgoing.push(p),
                    PeerEvent::Data(d) if v.version.is_none() => {
                        // Each inbound message is parsed as a handshake, no reassembly.
                        match rfb::parse_client_handshake(&d) {
                            Ok(req) => {
                                let ver = rfb::negotiate(req);
                                v.version = Some(ver);
                                // A viewer that left before its handshake was answered costs only
                                // its own peer, as in the update path.
                                if v.peer.send(&rfb::encode_handshake(ver, script.width, script.height)).is_err()
                                    || v.peer.send(&rfb::encode_rotation(ver, script.rotation)).is_err()
                                {
                                    closed = true;
                                    continue;
                                }
                                // A new viewer needs the whole picture.
                                started = false;
                                if script.second_channel.is_some() && v.second.is_none() {
                                    let (tx, rx) = mpsc::unbounded_channel();
                                    v.peer.create_extra_channel(tx)?;
                                    v.second = Some(rx);
                                    log::info!("sim tablet: second channel to {id}");
                                }
                            }
                            Err(e) => log::warn!("sim tablet: {e}"),
                        }
                    }
                    PeerEvent::Open(l, _) if l == LABEL => log::info!("sim tablet: channel open to {id}"),
                    PeerEvent::Closed(..) => closed = true,
                    _ => {}
                }
            }
            if let (Some(rx), Some(flag)) = (v.second.as_mut(), script.second_channel.as_ref()) {
                while let Ok(e) = rx.try_recv() {
                    if matches!(e, PeerEvent::Closed(..)) {
                        log::info!("sim tablet: viewer {id} closed the second channel");
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
            if closed {
                log::info!("sim tablet: viewer {id} closed");
                viewers.remove(&id);
                continue;
            }
            for p in outgoing {
                api.direct(&room.id, &id, json!({"type": "webtrc", "payload": p})).await?;
            }
        }
    }
}

/// Points rmclient's config, data and cache folders at target/tmp/homes, once per test binary,
/// unless a test set its own; without it every bench profile left a bench-<addr> folder in
/// ~/.local/share/rmclient.
pub fn scratch_homes() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp/homes");
        for (var, sub) in [("RMCLIENT_CONFIG_HOME", "config"), ("RMCLIENT_DATA_HOME", "data"), ("RMCLIENT_CACHE_HOME", "cache")] {
            if std::env::var_os(var).is_none() {
                // SAFETY: called before the bench and the client start, so no other test
                // thread of this binary reads the environment yet.
                unsafe { std::env::set_var(var, base.join(sub)) };
            }
        }
    });
}

/// rmbench::spawn with the scratch folders in place first.
pub async fn spawn_bench(addr: &str, cfg: rmbench::Config) -> Result<std::net::SocketAddr> {
    scratch_homes();
    rmbench::spawn(addr, cfg).await
}
