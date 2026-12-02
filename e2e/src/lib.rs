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

/// The test picture for update number `n`: a gradient that shifts per update.
pub fn pixel(n: u32, x: u16, y: u16) -> u16 {
    (x as u32 * 7 + y as u32 * 13 + n * 101) as u16
}

pub fn rect_for(n: u32, x: u16, y: u16, w: u16, h: u16) -> Rect {
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 2);
    for yy in y..y + h {
        for xx in x..x + w {
            pixels.extend_from_slice(&pixel(n, xx, yy).to_le_bytes());
        }
    }
    Rect { x, y, w, h, pixels }
}

pub struct Script {
    pub width: u16,
    pub height: u16,
    /// Number of updates after the first full frame; 0 runs until the process stops.
    pub updates: u32,
    pub rotation: i32,
    pub cursor: (u16, u16),
}

struct Viewer {
    peer: Peer,
    events: mpsc::UnboundedReceiver<PeerEvent>,
    version: Option<u16>,
}

/// Run the tablet. Returns the picture it ended with, for comparison with a viewer's copy.
pub async fn run_tablet(mut api: Api, script: Script) -> Result<Framebuffer> {
    let mut ws = api.connect_notifications().await?;
    let room = api.create_room().await?;
    log::info!("sim tablet: room {}", room.id);
    let mut viewers: HashMap<String, Viewer> = HashMap::new();
    let mut fb = Framebuffer::new(script.width, script.height);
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
                for v in viewers.values().filter(|v| v.version.is_some()) {
                    v.peer.send(&rfb::encode_ping()).ok();
                }
            }
            _ = tick.tick() => {
                let ready: Vec<&Viewer> = viewers.values().filter(|v| v.version.is_some()).collect();
                if ready.is_empty() {
                    continue;
                }
                let rects = if !started {
                    started = true;
                    vec![rect_for(0, 0, 0, script.width, script.height)]
                } else if script.updates == 0 || sent < script.updates {
                    sent += 1;
                    // Two dirty regions per update, like strokes in different places.
                    let (w, h) = (script.width / 4, script.height / 8);
                    let x = (sent as u16 * 37) % (script.width - w);
                    let y = (sent as u16 * 53) % (script.height - h);
                    vec![rect_for(sent, x, y, w, h), rect_for(sent, script.width - w, script.height - h, w, h)]
                } else {
                    for v in &ready {
                        v.peer.send(&rfb::encode_shutdown()).ok();
                    }
                    api.delete_room(&room.id).await?;
                    // Give the shutdown time to leave before the peers drop.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    return Ok(fb);
                };
                fb.apply(&rects);
                let bytes = rfb::encode_update(&rects)?;
                let mut gone = Vec::new();
                for (id, v) in viewers.iter().filter(|(_, v)| v.version.is_some()) {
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
                                let (tx, rx) = mpsc::unbounded_channel();
                                let mut peer = Peer::new(&room.ice_servers, tx.clone())?;
                                peer.create_channel(tx)?;
                                viewers.insert(src.clone(), Viewer { peer, events: rx, version: None });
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
                                v.peer.send(&rfb::encode_handshake(ver, script.width, script.height))?;
                                v.peer.send(&rfb::encode_rotation(ver, script.rotation))?;
                                // A new viewer needs the whole picture.
                                started = false;
                            }
                            Err(e) => log::warn!("sim tablet: {e}"),
                        }
                    }
                    PeerEvent::Open(l) if l == LABEL => log::info!("sim tablet: channel open to {id}"),
                    PeerEvent::Closed(_) => closed = true,
                    _ => {}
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
