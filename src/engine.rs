//! The Screen Share client, as the official app runs it (docs/screenshare-ui.md sections 3-9,
//! the app's screenshare::Client and RestBroker). Runs for the life of the program:
//!
//! - Once logged in: a silent join-active (no message if there is no room).
//! - On ScreenshareRoomCreated: join-active silently unless a session is live, then a second,
//!   loud join-active (the broker's own), whose failure shows "No active Screen Share sessions
//!   found".
//! - Menu "Join active Screen Share session": a loud join-active.
//! - A successful join parks the room and asks the user (ServerAvailable). Nothing reaches the
//!   tablet before Accept. Accept starts negotiation: request-offer broadcast, state
//!   negotiating. Decline goes back to stopped and sends nothing.
//! - Live once the `screenshare` channel opens: handshake, picture.
//! - Endings go through disconnect(reason, code) with the app's reasons and codes. The UI's
//!   "no longer active" dialog follows only when a channel existed, as the app's comes from the
//!   channel's destructor. No REST call on any ending, and no retry.
//! - Timers tick every 10 s: negotiation ends 10 s after the last signalling message, the ping
//!   check after more than 19999 ms without a ping.
//! - The notifications socket reconnects on its own and never ends a session.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, interval, sleep};
use tokio_tungstenite::tungstenite::Message;

use crate::api::{Api, Notification, Room};
use crate::rfb::{self, Decoder, Framebuffer, ServerMsg};
use crate::webrtc::{LABEL, Peer, PeerEvent};

pub type SharedFb = std::sync::Arc<std::sync::Mutex<Option<Framebuffer>>>;

/// From the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// Help > "Join active Screen Share session".
    JoinActive,
    Accept,
    Decline,
    /// The viewer window was closed: stop("Canceled by app", 0).
    Stop,
}

/// To the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A room was joined and waits for the user: show the accept dialog (if not live).
    ServerAvailable,
    /// "No active Screen Share sessions found".
    RoomNotFound,
    /// The picture is live (state 1) or not. The viewer window opens when this turns true.
    Active(bool),
    /// The channel went away: close the viewer, show "Screen Share is no longer active".
    Disconnected { reason: String, code: i32 },
    Resized(u16, u16),
    Updated(u16, u16, u16, u16),
    Cursor(Option<(u16, u16)>),
    Rotation(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Negotiating = 0,
    Active = 1,
    Stopped = 2,
}

const TICK: Duration = Duration::from_secs(10);
const NEGOTIATION_TIMEOUT: Duration = Duration::from_millis(10_000);
const PING_LIMIT: Duration = Duration::from_millis(19_999);

struct Engine {
    api: Api,
    fb: SharedFb,
    events: UnboundedSender<Event>,
    state: State,
    /// Room id held by the broker (set on join, cleared on stop).
    room: Option<String>,
    /// Joined room waiting for accept or decline.
    parked: Option<Room>,
    peer: Option<(Peer, UnboundedReceiver<PeerEvent>)>,
    /// The device that sent us webtrc messages; our answers go back to it.
    tablet: Option<String>,
    pending: Vec<Value>,
    decoder: Decoder,
    had_channel: bool,
    negotiating: bool,
    last_signal: Instant,
    last_ping: Instant,
    /// The app starts its 10 s timers in negotiateRoom and onChannelOpened; restart ours there.
    restart_timer: bool,
}

/// Run until the UI drops its command sender.
pub async fn run(api: Api, fb: SharedFb, mut cmds: UnboundedReceiver<Cmd>, events: UnboundedSender<Event>) {
    let (ntx, mut nrx) = unbounded_channel();
    let notifier = tokio::spawn(notifications(api.clone(), ntx));
    let now = Instant::now();
    let mut e = Engine {
        api,
        fb,
        events,
        state: State::Stopped,
        room: None,
        parked: None,
        peer: None,
        tablet: None,
        pending: Vec::new(),
        decoder: Decoder::new(),
        had_channel: false,
        negotiating: false,
        last_signal: now,
        last_ping: now,
        restart_timer: false,
    };
    let mut tick = interval(TICK);
    tick.tick().await;

    // Logged in: connectedToServer, then a silent join.
    e.join(false).await;

    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(c) => e.command(c).await,
                None => break,
            },
            Some(n) = nrx.recv() => e.notification(n).await,
            pe = async { match &mut e.peer { Some((_, rx)) => rx.recv().await, None => std::future::pending().await } } => {
                match pe {
                    Some(pe) => e.peer_event(pe).await,
                    None => e.channel_closed(),
                }
            }
            _ = tick.tick() => e.timers(),
        }
        if std::mem::take(&mut e.restart_timer) {
            tick.reset();
        }
    }
    e.disconnect("Shutting down", 0);
    notifier.abort();
}

impl Engine {
    fn emit(&self, ev: Event) {
        self.events.send(ev).ok();
    }

    fn set_state(&mut self, s: State) {
        let was_active = self.state == State::Active;
        self.state = s;
        if was_active != (s == State::Active) {
            self.emit(Event::Active(s == State::Active));
        }
    }

    async fn command(&mut self, c: Cmd) {
        match c {
            Cmd::JoinActive => {
                if self.state != State::Active {
                    self.join(true).await;
                }
            }
            Cmd::Accept => {
                if let Some(room) = self.parked.take() {
                    self.start_negotiation(room).await;
                }
            }
            Cmd::Decline => {
                if self.parked.take().is_some() {
                    // Back to stopped; nothing sent, the room id is kept.
                    self.set_state(State::Stopped);
                }
            }
            Cmd::Stop => self.disconnect("Canceled by app", 0),
        }
    }

    /// RestBroker::joinActiveRoom(loud).
    async fn join(&mut self, loud: bool) {
        match self.api.join_active().await {
            Ok(room) => {
                self.room = Some(room.id.clone());
                self.room_joined(room).await;
            }
            Err(err) => {
                // Any failure: the app's error callback (FUN_140118ec0) emits roomNotFound
                // when loud, whatever the reply.
                log::info!("join-active failed: {err:#}");
                if loud {
                    if self.room.is_some() {
                        self.disconnect("Room was not found", 0);
                    }
                    self.emit(Event::RoomNotFound);
                }
            }
        }
    }

    async fn room_joined(&mut self, room: Room) {
        if self.state == State::Active {
            log::info!("Screen share v1 was already active, transitioning to v2 instead...");
            self.start_negotiation(room).await;
        } else {
            self.parked = Some(room);
            self.emit(Event::ServerAvailable);
        }
    }

    /// startWebRtcNegotiation + negotiateRoom.
    async fn start_negotiation(&mut self, room: Room) {
        log::info!("Start WebRTC negotiation for room {}", room.id);
        if self.peer.take().is_some() && self.had_channel {
            // Replacing the peer destroys its channel, which the app reports (inferred).
            self.had_channel = false;
            self.emit(Event::Disconnected { reason: "WebRTC channel closed".into(), code: 5 });
        }
        let (tx, rx) = unbounded_channel();
        match Peer::new(&room.ice_servers, tx) {
            Ok(p) => self.peer = Some((p, rx)),
            Err(err) => {
                log::warn!("WebRTC setup failed: {err:#}");
                return;
            }
        }
        self.tablet = None;
        self.pending.clear();
        self.decoder = Decoder::new();
        self.set_state(State::Negotiating);
        self.negotiating = true;
        self.last_signal = Instant::now();
        self.restart_timer = true;
        if let Err(err) = self.api.broadcast(&room.id, json!({"type": "request-offer"})).await {
            log::warn!("request-offer failed: {err:#}");
        }
    }

    async fn notification(&mut self, n: Notification) {
        if n.source.as_deref() == Some(self.api.device_id.as_str()) {
            return;
        }
        match n.event.as_str() {
            "ScreenshareRoomCreated" => {
                if self.state == State::Active {
                    log::info!("Client has an ongoing session - avoid new notification");
                } else {
                    self.join(false).await;
                }
                // The broker's own join after emitting roomCreated.
                self.join(true).await;
            }
            "ScreenshareMessage" if n.data["type"] == "webtrc" => {
                let Some(src) = n.source else { return };
                self.last_signal = Instant::now();
                let Some(room) = self.room.clone() else { return };
                if self.tablet.is_none() {
                    self.tablet = Some(src.clone());
                    for p in std::mem::take(&mut self.pending) {
                        self.direct(&room, &src, p).await;
                    }
                }
                if self.tablet.as_deref() == Some(src.as_str())
                    && let Some((peer, _)) = &mut self.peer
                    && let Err(err) = peer.handle(&n.data["payload"])
                {
                    log::warn!("signalling message rejected: {err:#}");
                }
            }
            _ => {}
        }
    }

    async fn direct(&mut self, room: &str, to: &str, payload: Value) {
        if let Err(err) = self.api.direct(room, to, json!({"type": "webtrc", "payload": payload})).await {
            log::warn!("direct message failed: {err:#}");
        }
    }

    async fn peer_event(&mut self, pe: PeerEvent) {
        match pe {
            PeerEvent::Signal(p) => match (self.tablet.clone(), self.room.clone()) {
                (Some(t), Some(room)) => self.direct(&room, &t, p).await,
                _ => self.pending.push(p),
            },
            PeerEvent::Open(l) if l == LABEL && self.state != State::Active => {
                // onChannelOpened: handshake, state 1, ping clock starts now.
                self.had_channel = true;
                if let Some((peer, _)) = &self.peer
                    && let Err(err) = peer.send(&rfb::client_handshake(rfb::CLIENT_VERSION))
                {
                    log::warn!("handshake failed: {err:#}");
                }
                self.negotiating = false;
                self.last_ping = Instant::now();
                self.restart_timer = true;
                self.set_state(State::Active);
            }
            PeerEvent::Data(d) => {
                self.decoder.push(&d);
                loop {
                    match self.decoder.next() {
                        Ok(Some(m)) => {
                            if !self.message(m) {
                                return;
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            log::warn!("{err:#}");
                            self.disconnect("Encountered an error", 4);
                            return;
                        }
                    }
                }
            }
            PeerEvent::Closed(l) if l == LABEL => self.channel_closed(),
            PeerEvent::State(s) if matches!(s.as_str(), "Disconnected" | "Failed" | "Closed") => self.channel_closed(),
            _ => {}
        }
    }

    /// Returns false when the session ended.
    fn message(&mut self, m: ServerMsg) -> bool {
        match m {
            ServerMsg::Handshake { width, height, .. } => {
                *self.fb.lock().unwrap() = Some(Framebuffer::new(width, height));
                self.emit(Event::Resized(width, height));
            }
            ServerMsg::Update(rects) => {
                let changed = self.fb.lock().unwrap().as_mut().and_then(|f| f.apply(&rects));
                if let Some((x, y, w, h)) = changed {
                    self.emit(Event::Updated(x, y, w, h));
                }
            }
            ServerMsg::Cursor { x, y } => self.emit(Event::Cursor(((x, y) != (0, 0)).then_some((x, y)))),
            ServerMsg::Rotation(r) => self.emit(Event::Rotation(r)),
            ServerMsg::Ping => self.last_ping = Instant::now(),
            ServerMsg::Shutdown => {
                self.disconnect("Server is shutting down", 1);
                return false;
            }
        }
        true
    }

    /// onChannelClosed: the channel object is gone.
    fn channel_closed(&mut self) {
        if self.state != State::Stopped {
            self.disconnect("WebRTC channel closed", 5);
        } else if self.peer.take().is_some() && self.had_channel {
            self.had_channel = false;
            self.emit(Event::Disconnected { reason: "WebRTC channel closed".into(), code: 5 });
        }
    }

    fn timers(&mut self) {
        let now = Instant::now();
        if self.negotiating && self.state != State::Active && now - self.last_signal >= NEGOTIATION_TIMEOUT {
            self.disconnect("Negotiation timeout", 3);
        } else if self.state == State::Active && now - self.last_ping > PING_LIMIT {
            self.disconnect("Ping timeout", 2);
        }
    }

    /// Client::disconnectFromServer.
    fn disconnect(&mut self, reason: &str, code: i32) {
        log::info!(
            "ScreenShareClient disconnecting: {reason} (code: {code}, hasConnection: {}, currentState: {:?})",
            self.peer.is_some(),
            self.state
        );
        let had = self.peer.take().is_some() && self.had_channel;
        self.had_channel = false;
        self.negotiating = false;
        self.set_state(State::Stopped);
        // stopped: the broker clears its room id.
        self.room = None;
        if had {
            self.emit(Event::Disconnected { reason: reason.into(), code });
        }
    }
}

/// The notifications socket: reconnects with backoff (500 ms growing by 1.5 plus jitter, up to
/// 30 s), pings every 45 s and reopens if no pong within 10 s, refreshes the token on auth
/// errors. Interval values are the tablet's (same Notifications class; the desktop's config was
/// not traced). Forwards only the two Screenshare events, as the app's roomNotification does.
async fn notifications(mut api: Api, tx: UnboundedSender<Notification>) {
    let mut delay = Duration::from_millis(500);
    loop {
        match api.connect_notifications().await {
            Ok(mut ws) => {
                log::info!("Connected to notifications server");
                delay = Duration::from_millis(500);
                let mut ping = interval(Duration::from_secs(45));
                ping.tick().await;
                let mut pong_due: Option<Instant> = None;
                loop {
                    let deadline = pong_due.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
                    tokio::select! {
                        _ = ping.tick() => {
                            if ws.send(Message::Ping(Vec::new().into())).await.is_err() { break; }
                            pong_due = Some(Instant::now() + Duration::from_secs(10));
                        }
                        _ = tokio::time::sleep_until(deadline) => {
                            log::info!(" - socket failed to reply, reopening");
                            break;
                        }
                        m = ws.next() => match m {
                            Some(Ok(Message::Text(t))) => {
                                if let Some(n) = Notification::parse(&t)
                                    && matches!(n.event.as_str(), "ScreenshareRoomCreated" | "ScreenshareMessage")
                                {
                                    tx.send(n).ok();
                                }
                            }
                            Some(Ok(Message::Pong(_))) => pong_due = None,
                            Some(Ok(_)) => {}
                            Some(Err(err)) => {
                                log::info!("notifications socket error: {err}");
                                auth_refresh(&mut api, &err.to_string()).await;
                                break;
                            }
                            None => break,
                        },
                    }
                }
            }
            Err(err) => {
                log::info!("notifications connect failed: {err:#}");
                auth_refresh(&mut api, &format!("{err:#}")).await;
            }
        }
        if tx.is_closed() {
            return;
        }
        sleep(delay).await;
        if delay < Duration::from_secs(30) {
            let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() % 500;
            delay = Duration::from_millis(((delay.as_millis() as u64 + jitter as u64) as f64 * 1.5) as u64)
                .min(Duration::from_secs(30));
        }
    }
}

async fn auth_refresh(api: &mut Api, err: &str) {
    let e = err.to_lowercase();
    if ["401", "403", "unauthorized", "invalid token", "blocklisted"].iter().any(|k| e.contains(k)) {
        log::info!("Fetching new user token");
        if let Err(err) = api.refresh_user_token().await {
            log::warn!("token refresh failed: {err:#}");
        }
    }
}
