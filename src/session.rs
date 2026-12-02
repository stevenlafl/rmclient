//! A viewer session, in the order the desktop app runs it (docs/screenshare-signalling.md
//! section 5): join the active room (or wait for ScreenshareRoomCreated), broadcast
//! request-offer, answer the tablet's offer, trade candidates by direct message, then read the
//! byte protocol from the `screenshare` channel after sending the 12-byte handshake.
//! Timeouts as in the app: 10 s for the channel to open, 20 s without a ping.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, interval, sleep_until};
use tokio_tungstenite::tungstenite::Message;

use crate::api::{Api, NotFound, Notification};
use crate::rfb::{self, Decoder, Framebuffer, ServerMsg};
use crate::webrtc::{LABEL, Peer, PeerEvent};

const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(10);
const PING_TIMEOUT: Duration = Duration::from_secs(20);
const WS_PING: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Status(String),
    /// Framebuffer created or resized: width, height.
    Resized(u16, u16),
    /// Region changed: x, y, w, h.
    Updated(u16, u16, u16, u16),
    /// Pen hover position; None when hidden.
    Cursor(Option<(u16, u16)>),
    Rotation(i32),
    Ended(String),
}

/// Shared picture the UI draws from.
pub type SharedFb = Arc<Mutex<Option<Framebuffer>>>;

pub async fn run(api: &mut Api, fb: SharedFb, events: mpsc::UnboundedSender<Event>) -> Result<String> {
    let status = |s: String| {
        log::info!("{s}");
        events.send(Event::Status(s)).ok();
    };
    let mut ws = api.connect_notifications().await.context("notifications socket")?;
    status("connected to notifications".into());

    // Join now, or wait for the tablet to start sharing.
    let room = loop {
        match api.join_active().await {
            Ok(r) => break r,
            Err(e) if e.downcast_ref::<NotFound>().is_some() => {
                status("no active Screen Share; waiting for the tablet to start one".into());
                loop {
                    let m = ws.next().await.context("notifications socket closed")??;
                    if let Message::Text(t) = m
                        && let Some(n) = Notification::parse(&t)
                        && n.event == "ScreenshareRoomCreated"
                        && n.source.as_deref() != Some(api.device_id.as_str())
                    {
                        break;
                    }
                }
            }
            Err(e) => return Err(e),
        }
    };
    status(format!("joined room {}", room.id));

    let (ptx, mut prx) = mpsc::unbounded_channel();
    let mut peer = Peer::new(&room.ice_servers, ptx)?;
    api.broadcast(&room.id, json!({"type": "request-offer"})).await?;
    status("requested an offer".into());

    let mut tablet: Option<String> = None;
    let mut pending: Vec<Value> = Vec::new();
    let mut decoder = Decoder::new();
    let mut opened = false;
    let mut deadline = Instant::now() + NEGOTIATION_TIMEOUT;
    let mut ws_ping = interval(WS_PING);
    ws_ping.tick().await;
    // Once the channel is open the media no longer needs signalling, so losing the
    // notifications socket (token expiry, network blip) must not end the picture.
    let mut ws_alive = true;

    loop {
        tokio::select! {
            _ = sleep_until(deadline) => {
                bail!(if opened { "ping timeout" } else { "negotiation timeout" });
            }
            _ = ws_ping.tick(), if ws_alive => {
                if let Err(e) = ws.send(Message::Ping(Vec::new().into())).await {
                    if !opened { return Err(e.into()); }
                    log::warn!("notifications socket lost after the channel opened: {e}");
                    ws_alive = false;
                }
            }
            m = ws.next(), if ws_alive => {
                let m = match m {
                    Some(Ok(m)) => m,
                    Some(Err(e)) if !opened => return Err(e.into()),
                    None if !opened => bail!("notifications socket closed"),
                    other => {
                        log::warn!("notifications socket lost after the channel opened: {other:?}");
                        ws_alive = false;
                        continue;
                    }
                };
                let Message::Text(t) = m else { continue };
                let Some(n) = Notification::parse(&t) else { continue };
                let Some(src) = n.source.clone() else { continue };
                if src == api.device_id || n.event != "ScreenshareMessage" || n.data["type"] != "webtrc" {
                    continue;
                }
                if tablet.is_none() {
                    tablet = Some(src.clone());
                    // Local signals produced before we knew where to send them.
                    for p in pending.drain(..) {
                        api.direct(&room.id, &src, json!({"type": "webtrc", "payload": p})).await?;
                    }
                }
                if tablet.as_deref() == Some(src.as_str())
                    && let Err(e) = peer.handle(&n.data["payload"])
                {
                    log::warn!("signalling message rejected: {e:#}");
                }
            }
            e = prx.recv() => match e.context("peer gone")? {
                PeerEvent::Signal(p) => match &tablet {
                    Some(t) => api.direct(&room.id, t, json!({"type": "webtrc", "payload": p})).await?,
                    None => pending.push(p),
                },
                PeerEvent::Open(l) if l == LABEL && !opened => {
                    opened = true;
                    peer.send(&rfb::client_handshake(rfb::CLIENT_VERSION))?;
                    deadline = Instant::now() + PING_TIMEOUT;
                    status("screenshare channel open".into());
                }
                PeerEvent::Data(d) => {
                    decoder.push(&d);
                    while let Some(msg) = decoder.next()? {
                        match msg {
                            ServerMsg::Handshake { width, height, version } => {
                                *fb.lock().unwrap() = Some(Framebuffer::new(width, height));
                                status(format!("tablet screen {width}x{height}, protocol {version}"));
                                events.send(Event::Resized(width, height)).ok();
                            }
                            ServerMsg::Update(rects) => {
                                let changed = fb.lock().unwrap().as_mut().context("update before handshake")?.apply(&rects);
                                if let Some((x, y, w, h)) = changed {
                                    events.send(Event::Updated(x, y, w, h)).ok();
                                }
                            }
                            ServerMsg::Cursor { x, y } => {
                                events.send(Event::Cursor(((x, y) != (0, 0)).then_some((x, y)))).ok();
                            }
                            ServerMsg::Rotation(r) => { events.send(Event::Rotation(r)).ok(); }
                            ServerMsg::Ping => deadline = Instant::now() + PING_TIMEOUT,
                            ServerMsg::Shutdown => return Ok("tablet stopped sharing".into()),
                        }
                    }
                }
                PeerEvent::Closed(l) if l == LABEL => return Ok("channel closed".into()),
                PeerEvent::State(s) => log::debug!("peer: {s}"),
                _ => {}
            },
        }
    }
}
