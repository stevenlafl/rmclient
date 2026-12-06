//! The Screen Share client, as the official app runs it (docs/screenshare-ui.md sections 3-9,
//! the app's screenshare::Client, RestBroker and WebRtc::Manager). Runs for the life of the
//! program:
//!
//! - Once logged in: a silent join-active (no message if there is no room).
//! - On ScreenshareRoomCreated: join-active silently unless a session is live, then a second,
//!   loud join-active (the broker's own), whose failure shows "No active Screen Share sessions
//!   found".
//! - Menu "Join active Screen Share session": a loud join-active.
//! - A successful join parks the room and asks the user (ServerAvailable). Accept starts
//!   negotiation (negotiateRoom: state 0, negotiation timer, request-offer broadcast). Decline
//!   goes back to stopped and sends nothing. A room joined while live renegotiates at once.
//! - Signalling (WebRtc::Manager): one peer per sending device, made by its first offer and
//!   reused for later offers ("PeerConnection already exists"); candidates that come before a
//!   peer or its remote description are stashed and added after the offer. Every incoming
//!   webtrc message is handled whatever the state.
//! - The first `screenshare` channel to open is the connection (hasConnection): handshake,
//!   state 1. Any further channel while one is held is closed ("Another connection is already
//!   established"); the held one stays.
//! - Endings go through disconnect(reason, code) with the app's reasons and codes. It deletes
//!   the held channel and with it its peer; other peers stay, as in the app. The UI's "no longer
//!   active" dialog follows only when a channel was held (the app's comes from the channel's
//!   destruction, onChannelClosed). No REST call on any ending. The app's Reconnector is
//!   compiled in but never enabled on Windows, so nothing is retried.
//! - Two 10 s timers. Negotiation: started by negotiateRoom, stopped when the channel opens and
//!   on disconnect; outside state 1 it ends the session 10 s after the last incoming signalling
//!   message. Ping: started when a channel opens unless already running, stopped when the
//!   channel closes; in state 1 with a connection it ends the session after more than 19999 ms
//!   without a ping.
//! - The notifications socket reconnects on its own and never ends a session.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval, interval_at, sleep};
use tokio_tungstenite::tungstenite::Message;

use crate::api::{Api, Notification, Room};
use crate::rfb::{self, Decoder, Framebuffer, ServerMsg};
use crate::webrtc::{LABEL, Peer, PeerEvent};

pub type SharedFb = std::sync::Arc<std::sync::Mutex<Option<Framebuffer>>>;

/// From the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    /// Help > "Join active Screen Share session".
    JoinActive,
    Accept,
    Decline,
    /// The viewer window was closed: stop("Canceled by app", 0).
    Stop,
    /// Recognizer.startRecognitionJob: convert a page's tasks (hwc::job). A job still running
    /// is aborted first.
    Convert { lang: String, tasks: Vec<crate::hwc::job::Task> },
    /// Recognizer.abortRecognitionJob.
    AbortConvert,
}

/// To the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A room was joined and waits for the user: show the accept dialog (if not live).
    ServerAvailable,
    /// "No active Screen Share sessions found".
    RoomNotFound,
    /// The client's state signal: live (state 1) or not. The viewer window opens on true.
    Active(bool),
    /// The held channel went away: close the viewer, show "Screen Share is no longer active".
    Disconnected { reason: String, code: i32 },
    Resized(u16, u16),
    Updated(u16, u16, u16, u16),
    Cursor(Option<(u16, u16)>),
    Rotation(i32),
    /// The account's `SyncComplete` notification: another device moved the root.
    SyncComplete,
    /// Notifications::connected: the notifications socket (re)connected.
    NotificationsConnected,
    /// A sync run finished (sent by main.rs's router, not the engine): reload the library.
    /// `updated` holds the documents whose onEntryUpdate ran, with their updated page ids
    /// (sync::Outcome::updated), for the open document view.
    LibraryChanged { updated: Vec<(String, Vec<String>)> },
    /// DocumentSync's status for SyncNotification and LibraryHelpers (main.rs's router).
    Sync(SyncState),
    /// A finished run's inactive entries (FinishedAction -> onExcludedFromSyncEntriesChanged).
    InactiveEntries(Vec<String>),
    /// RecognitionJob::finished, with the job's status, error and lines.
    Converted(crate::hwc::job::Outcome),
}

#[derive(Debug, Clone, PartialEq)]
pub enum SyncState {
    Syncing,
    /// progressCounts changed.
    Progress(crate::sync::Counts),
    Done,
    /// syncStatusChanged with a failure: the rmsync::Status and the detail.
    Failed { status: u8, detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Negotiating = 0,
    Active = 1,
    Stopped = 2,
}

/// Both timers' interval (QBasicTimer::start(10 s) in negotiateRoom and onChannelOpened).
const TIMER: Duration = Duration::from_secs(10);
const NEGOTIATION_TIMEOUT: Duration = Duration::from_millis(10_000);
const PING_LIMIT: Duration = Duration::from_millis(19_999);

struct Engine {
    api: Api,
    /// The room broker's Api: same tokens, its own http::Manager (screenshare::ClientFacade's).
    share: Api,
    fb: SharedFb,
    events: UnboundedSender<Event>,
    state: State,
    /// Room id held by the broker (set on join, cleared on stop).
    room: Option<String>,
    /// The room of the last request-offer, for answering signalling that arrives after the
    /// session ended (see UX-FIX in peer_event).
    signal_room: Option<String>,
    /// Joined room waiting for accept or decline.
    parked: Option<Room>,
    /// ICE servers from the last startWebRtcNegotiation (Manager::setConfig).
    ice: Vec<String>,
    /// WebRtc::Manager's peers, by the sending device's id.
    peers: HashMap<String, Peer>,
    /// Candidates from devices with no peer yet.
    stash: HashMap<String, Vec<Value>>,
    peer_tx: UnboundedSender<(String, PeerEvent)>,
    /// hasConnection: the device whose channel is the connection.
    conn: Option<String>,
    decoder: Decoder,
    negotiation_timer: Option<Interval>,
    /// Time of negotiateRoom or the last incoming webtrc message; None once the timer stops.
    last_signal: Option<Instant>,
    ping_timer: Option<Interval>,
    last_ping: Instant,
    /// The running handwriting conversion (Recognizer +0x28).
    hwc: Option<tokio::task::JoinHandle<()>>,
    /// join-active replies (loud, result): room requests run as tasks, since the app's are
    /// asynchronous and the http Manager may retry one for a minute or more.
    joins: UnboundedSender<(bool, anyhow::Result<Room>)>,
    /// The notifications socket is connected (Notifications::connected, until it drops).
    notifications_up: bool,
    /// A request-offer waiting for the notifications socket: the room it is for (see the
    /// UX-FIX in start_negotiation).
    held_offer: Option<String>,
}

fn timer() -> Interval {
    let mut t = interval_at(Instant::now() + TIMER, TIMER);
    t.set_missed_tick_behavior(MissedTickBehavior::Delay);
    t
}

async fn tick(t: &mut Option<Interval>) {
    match t {
        Some(t) => {
            t.tick().await;
        }
        None => std::future::pending().await,
    }
}

async fn token_changed(rx: &mut Option<tokio::sync::watch::Receiver<Option<crate::api::UserToken>>>) -> Result<(), ()> {
    match rx {
        Some(rx) => rx.changed().await.map_err(|_| ()),
        None => std::future::pending().await,
    }
}

/// Run until the UI drops its command sender.
pub async fn run(api: Api, fb: SharedFb, mut cmds: UnboundedReceiver<Cmd>, events: UnboundedSender<Event>) {
    let (ntx, mut nrx) = unbounded_channel();
    let notifier = tokio::spawn(notifications(api.clone(), ntx));
    let (peer_tx, mut prx) = unbounded_channel();
    let (joins, mut jrx) = unbounded_channel();
    // FUN_140039210 builds a second http::Manager (FUN_14010b500, with a
    // ProxyAuthenticationProvider) for screenshare::ClientFacade (FUN_1400543d0), so the room
    // broker's retries and host holds are apart from the rest (sync-cloud.md row 13).
    let share = api.clone().with_manager(std::sync::Arc::new(crate::api::Manager::default()));
    let mut e = Engine {
        api,
        share,
        fb,
        events,
        state: State::Stopped,
        room: None,
        signal_room: None,
        parked: None,
        ice: Vec::new(),
        peers: HashMap::new(),
        stash: HashMap::new(),
        peer_tx,
        conn: None,
        decoder: Decoder::new(),
        negotiation_timer: None,
        last_signal: None,
        ping_timer: None,
        last_ping: Instant::now(),
        hwc: None,
        joins,
        notifications_up: false,
        held_offer: None,
    };

    let mut tokens = e.api.token_changes();

    // Logged in: connectedToServer, then a silent join.
    e.join(false).await;

    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(c) => e.command(c).await,
                None => break,
            },
            Some(n) = nrx.recv() => match n {
                Note::Connected => {
                    e.notifications_up = true;
                    e.emit(Event::NotificationsConnected);
                    e.release_offer();
                }
                Note::Disconnected => e.notifications_up = false,
                Note::Received(n) => e.notification(n).await,
            },
            Some((id, pe)) = prx.recv() => e.peer_event(id, pe).await,
            Some((loud, r)) = jrx.recv() => e.joined(loud, r).await,
            _ = tick(&mut e.negotiation_timer) => e.negotiation_tick(),
            _ = tick(&mut e.ping_timer) => e.ping_tick(),
            Ok(()) = token_changed(&mut tokens) => e.reinit_broker().await,
        }
    }
    e.disconnect("Shutting down", 0);
    notifier.abort();
}

impl Engine {
    fn emit(&self, ev: Event) {
        self.events.send(ev).ok();
    }

    /// A state change the app signals (disconnect, onChannelOpened).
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
            Cmd::Convert { lang, tasks } => {
                if let Some(h) = self.hwc.take() {
                    h.abort();
                }
                let (mut api, events) = (self.api.clone(), self.events.clone());
                self.hwc = Some(tokio::spawn(async move {
                    match crate::hwc::job::run(&mut api, &lang, tasks, true, |_| {}).await {
                        Ok(out) => {
                            events.send(Event::Converted(out)).ok();
                        }
                        Err(e) => log::warn!("handwriting conversion refused: {e:#}"),
                    }
                }));
            }
            Cmd::AbortConvert => {
                if let Some(h) = self.hwc.take() {
                    h.abort();
                }
            }
        }
    }

    /// initBroker (FUN_14005d780), run on every authTokenChanged and UserInfo idChanged
    /// (FUN_14010f310, slot 0x1400686e0): it first calls the old broker's vtable +0x68
    /// (FUN_1401165e0), which sends DELETE /screenshare/v1/rooms/{id} when the broker holds a
    /// room id, then builds a new broker with none (docs/traces/screenshare-auth.md).
    async fn reinit_broker(&mut self) {
        if let Some(room) = self.room.take() {
            log::info!("Deleting room {room}");
            let mut api = self.share.clone();
            tokio::spawn(async move {
                if let Err(err) = api.delete_room(&room).await {
                    log::warn!("delete room failed: {err:#}");
                }
            });
        }
    }

    /// RestBroker::joinActiveRoom(loud): the request runs as a task; its reply comes back
    /// through `joins` to `joined`.
    async fn join(&mut self, loud: bool) {
        let (mut api, joins) = (self.share.clone(), self.joins.clone());
        tokio::spawn(async move {
            joins.send((loud, api.join_active().await)).ok();
        });
    }

    /// The join-active reply's callbacks.
    async fn joined(&mut self, loud: bool, r: anyhow::Result<Room>) {
        match r {
            Ok(room) => {
                self.room = Some(room.id.clone());
                self.room_joined(room).await;
            }
            Err(err) => {
                // Any failure: the app's error callback (FUN_140118ec0) emits roomNotFound
                // when loud, whatever the reply.
                log::info!("join-active failed: {err:#}");
                if loud {
                    // FUN_140067fa0 emits roomNotFound inside the room-held branch and again
                    // after it, so the toast is shown twice in that case.
                    if self.room.is_some() {
                        self.disconnect("Room was not found", 0);
                        self.emit(Event::RoomNotFound);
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

    /// startWebRtcNegotiation (Manager::setConfig) + negotiateRoom. No peer is made here and
    /// none is replaced; a held channel stays.
    async fn start_negotiation(&mut self, room: Room) {
        log::info!("Start WebRTC negotiation for room {}", room.id);
        self.ice = room.ice_servers.clone();
        log::info!("negotiating room {}", room.id);
        // negotiateRoom writes the state without signalling it.
        self.state = State::Negotiating;
        self.negotiation_timer = Some(timer());
        self.last_signal = Some(Instant::now());
        self.signal_room = Some(room.id.clone());
        // UX-FIX(negotiateRoom FUN_14005d610, docs/screenshare-ui.md sections 3 and 9): the app
        // broadcasts request-offer at once, even when the notifications socket's first connect,
        // which runs beside the login join, is not up yet. The cloud delivers only to connected
        // sockets, so the tablet's offer is lost and the session ends silently at the 10 s
        // negotiation timer. We hold the request (byte for byte the app's) until the socket
        // is connected, and the negotiation timeout counts from when it goes out, because an
        // Accept that silently does nothing is broken client logic (my decision, 2026-12-04). With
        // the socket up, as in every normal Accept, nothing differs.
        if self.notifications_up {
            self.request_offer(room.id);
        } else {
            log::info!("holding request-offer for room {} until the notifications socket connects", room.id);
            self.held_offer = Some(room.id);
        }
    }

    /// The request-offer broadcast negotiateRoom sends.
    fn request_offer(&self, id: String) {
        let mut api = self.share.clone();
        tokio::spawn(async move {
            if let Err(err) = api.broadcast(&id, json!({"type": "request-offer"})).await {
                log::warn!("request-offer failed: {err:#}");
            }
        });
    }

    /// The notifications socket connected: a held request-offer goes out now, and the
    /// negotiation timeout starts over from it.
    fn release_offer(&mut self) {
        if let Some(id) = self.held_offer.take() {
            log::info!("notifications socket up, sending the held request-offer for room {id}");
            self.last_signal = Some(Instant::now());
            self.request_offer(id);
        }
    }

    async fn notification(&mut self, n: Notification) {
        if n.source.as_deref() == Some(self.api.device_id.as_str()) {
            return;
        }
        match n.event.as_str() {
            "SyncComplete" => self.emit(Event::SyncComplete),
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
                self.last_signal = Some(Instant::now());
                self.signalling(&src, &n.data["payload"]);
            }
            _ => {}
        }
    }

    /// WebRtc::Manager::onSignalingMessage.
    fn signalling(&mut self, src: &str, payload: &Value) {
        match payload["type"].as_str() {
            Some("offer") => {
                if self.peers.contains_key(src) {
                    log::warn!("PeerConnection already exists");
                } else {
                    let (tx, mut rx) = unbounded_channel();
                    match Peer::new(&self.ice, tx) {
                        Ok(p) => {
                            self.peers.insert(src.to_owned(), p);
                            let (fwd, id) = (self.peer_tx.clone(), src.to_owned());
                            tokio::spawn(async move {
                                while let Some(pe) = rx.recv().await {
                                    if fwd.send((id.clone(), pe)).is_err() {
                                        break;
                                    }
                                }
                            });
                        }
                        Err(err) => {
                            log::warn!("WebRTC setup failed: {err:#}");
                            return;
                        }
                    }
                }
                let peer = self.peers.get_mut(src).expect("peer just made");
                if let Err(err) = peer.handle(payload) {
                    log::warn!("offer rejected: {err:#}");
                }
                for c in self.stash.remove(src).unwrap_or_default() {
                    if let Err(err) = peer.handle(&c) {
                        log::warn!("candidate rejected: {err:#}");
                    }
                }
            }
            Some("answer") => {
                if let Some(peer) = self.peers.get_mut(src)
                    && let Err(err) = peer.handle(payload)
                {
                    log::warn!("answer rejected: {err:#}");
                }
            }
            Some("candidate") => match self.peers.get_mut(src) {
                Some(peer) => {
                    if let Err(err) = peer.handle(payload) {
                        log::warn!("candidate rejected: {err:#}");
                    }
                }
                None => {
                    log::debug!("Candidate received from unknown client: {src} - stashing");
                    self.stash.entry(src.to_owned()).or_default().push(payload.clone());
                }
            },
            other => log::warn!("Unknown message type from {src}, type: {other:?}"),
        }
    }

    async fn peer_event(&mut self, id: String, pe: PeerEvent) {
        match pe {
            // UX-FIX(roombroker.cpp sendDirectMessage FUN_14011b000, check at line 0x37): after
            // the 10 s negotiation timeout, `stopped` clears the room id (FUN_140115fe0) but the
            // tablet's late offer is still answered (no room or state check on the way,
            // FUN_1401173b0, FUN_1400680f0), and sending the answer with no room id fails a
            // contract check that calls terminate(): the app crashes. We send it to the room we
            // asked in, so a link slower than 10 s goes live late; on the wire that is the
            // app's normal session. The room id itself is still cleared as the app does.
            PeerEvent::Signal(p) => match self.room.clone().or_else(|| self.signal_room.clone()) {
                Some(room) => {
                    let mut api = self.share.clone();
                    tokio::spawn(async move {
                        if let Err(err) = api.direct(&room, &id, json!({"type": "webtrc", "payload": p})).await {
                            log::warn!("direct message failed: {err:#}");
                        }
                    });
                }
                None => log::warn!("no room to send signalling to {id}"),
            },
            PeerEvent::Open(l, _) if l == LABEL => self.channel_opened(&id),
            PeerEvent::Data(d) if self.conn.as_deref() == Some(id.as_str()) => {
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
            PeerEvent::Closed(l, n)
                if l == LABEL
                    && self.conn.as_deref() == Some(id.as_str())
                    && self.peers.get(&id).and_then(Peer::channel_serial) == Some(n) =>
            {
                self.peers.remove(&id);
                self.channel_closed();
            }
            // FUN_140637540: Disconnected (3), Failed (4, after an unheard peerConnectionFailed)
            // and Closed (5) delete the peer, whichever it is. Its channel goes with it, and only
            // the held channel's close reaches the client.
            PeerEvent::State(s) if matches!(s.as_str(), "Disconnected" | "Failed" | "Closed") => {
                self.peers.remove(&id);
                if self.conn.as_deref() == Some(id.as_str()) {
                    self.channel_closed();
                }
            }
            _ => {}
        }
    }

    /// Client::onChannelOpened.
    fn channel_opened(&mut self, id: &str) {
        let Some(peer) = self.peers.get_mut(id) else { return };
        log::info!("WebRTC channel opened for screenshare");
        if self.conn.is_some() {
            log::warn!("Another connection is already established, disconnecting this low level connection");
            peer.reject();
            if !peer.has_channel() {
                log::info!("No datachannels left, deleting peer");
                self.peers.remove(id);
            }
            return;
        }
        peer.adopt();
        self.conn = Some(id.to_owned());
        self.last_ping = Instant::now();
        if self.ping_timer.is_none() {
            self.ping_timer = Some(timer());
        }
        self.decoder = Decoder::new();
        if let Err(err) = peer.send(&rfb::client_handshake(rfb::CLIENT_VERSION)) {
            log::warn!("handshake failed: {err:#}");
        }
        self.set_state(State::Active);
        self.stop_negotiation_timer();
        log::info!("WebRTC connection successfully established");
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

    /// Client::onChannelClosed: the held channel is gone.
    fn channel_closed(&mut self) {
        self.ping_timer = None;
        self.decoder = Decoder::new();
        if self.conn.take().is_none() {
            return;
        }
        if self.state != State::Stopped {
            self.disconnect("WebRTC channel closed", 5);
        } else {
            log::info!("WebRTC channel closed but client already stopped, not triggering disconnect");
        }
        self.emit(Event::Disconnected { reason: "WebRTC channel closed".into(), code: 5 });
    }

    fn stop_negotiation_timer(&mut self) {
        self.negotiation_timer = None;
        self.last_signal = None;
    }

    /// handleNegotiationTimerEvent.
    fn negotiation_tick(&mut self) {
        if self.state != State::Active
            && self.held_offer.is_none()
            && let Some(t) = self.last_signal
            && t.elapsed() >= NEGOTIATION_TIMEOUT
        {
            self.disconnect("Negotiation timeout", 3);
        }
    }

    /// handlePingTimerEvent.
    fn ping_tick(&mut self) {
        if self.state == State::Active && self.conn.is_some() && self.last_ping.elapsed() > PING_LIMIT {
            self.disconnect("Ping timeout", 2);
        }
    }

    /// Client::disconnectFromServer.
    fn disconnect(&mut self, reason: &str, code: i32) {
        log::info!(
            "ScreenShareClient disconnecting: {reason} (code: {code}, hasConnection: {}, currentState: {:?})",
            self.conn.is_some(),
            self.state
        );
        let held = self.conn.clone();
        self.set_state(State::Stopped);
        self.stop_negotiation_timer();
        self.held_offer = None;
        // stopped: the broker clears its room id.
        self.room = None;
        if let Some(id) = held {
            log::info!("Disconnecting WebRTC channel");
            // deleteChannel: the channel goes, and its peer with it (its only channel). The
            // channel's destruction runs onChannelClosed with the state already stopped.
            self.peers.remove(&id);
            self.ping_timer = None;
            self.decoder = Decoder::new();
            self.conn = None;
            log::info!("WebRTC channel closed but client already stopped, not triggering disconnect");
            self.emit(Event::Disconnected { reason: reason.into(), code });
        }
    }
}

/// The notifications socket (Notifications, notifications.cpp; docs/screenshare-ui.md section 9).
/// What the notifications task hands the engine.
enum Note {
    /// Notifications::connected (signal 8).
    Connected,
    /// The connected socket dropped or was closed.
    Disconnected,
    Received(Notification),
}

/// Timings from the config built at 0x1400394ff: reconnect 500 ms, jitter bound 500 ms, ping
/// every 45 s, pong wait 10 s, connect timeout 10 s. A dropped or rejected socket is retried
/// after 500 ms: checkIfShouldConnect restarts the reconnect timer at 500 ms when the socket
/// goes Unconnected or Closing. Only a failed TCP connect waits longer: Qt reports it with
/// stateChanged before errorOccurred, so onNotificationSocketError (FUN_1402e9970) then grows
/// the just-restarted timer once, to (500 + jitter) * 1.5 ms (f32, truncated, at most 30 s).
/// The app's backoff never builds past that. Asks auth for a new token on auth errors, and
/// forwards the two Screenshare events, as roomNotification does, and SyncComplete, which
/// onNotificationReceived (FUN_1402e9270) turns into a sync.
async fn notifications(mut api: Api, tx: UnboundedSender<Note>) {
    const RECONNECT_MS: u32 = 500;
    const JITTER_MS: u32 = 500;
    loop {
        let mut delay = Duration::from_millis(RECONNECT_MS.into());
        match tokio::time::timeout(Duration::from_secs(10), api.connect_notifications()).await {
            Ok(Ok(mut ws)) => {
                log::info!("Connected to notifications server");
                tx.send(Note::Connected).ok();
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
                                    && matches!(n.event.as_str(), "ScreenshareRoomCreated" | "ScreenshareMessage" | "SyncComplete")
                                {
                                    tx.send(Note::Received(n)).ok();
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
                tx.send(Note::Disconnected).ok();
            }
            Ok(Err(err)) => {
                log::info!("notifications connect failed: {err:#}");
                if err.downcast_ref::<crate::api::TcpConnectFailed>().is_some() {
                    let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() % JITTER_MS;
                    delay = Duration::from_millis(grown_interval(RECONNECT_MS, jitter).into());
                }
                auth_refresh(&mut api, &format!("{err:#}")).await;
            }
            // The connect timer (+0x20) closes the socket, which then goes Unconnected.
            Err(_) => log::info!("notifications connect timed out"),
        }
        if tx.is_closed() {
            return;
        }
        sleep(delay).await;
    }
}

/// FUN_1402e9970's step: below 30 s, (interval + jitter) * 1.5 in f32, truncated, capped.
fn grown_interval(interval: u32, jitter: u32) -> u32 {
    if interval >= 30000 {
        return interval;
    }
    (((interval + jitter) as f32 * 1.5f32) as u32).min(30000)
}

/// onNotificationSocketError (FUN_1402e9970): an error text holding any of these asks for a
/// new user token through AuthProvider (vtable +0x68 of the object at +200).
async fn auth_refresh(api: &mut Api, err: &str) {
    const AUTH_ERRORS: [&str; 6] = ["401", "403", "Unauthorized", "invalid token", "user or device is blocklisted", "Unsupported WWW-Authenticate"];
    if AUTH_ERRORS.iter().any(|k| err.contains(k)) {
        log::info!("Fetching new user token: {err}");
        if !api.request_refresh()
            && let Err(err) = api.refresh_user_token().await
        {
            log::warn!("token refresh failed: {err:#}");
        }
    }
}

#[cfg(test)]
mod notification_timing_tests {
    use super::grown_interval;

    #[test]
    fn a_failed_connect_waits_as_the_app_does() {
        assert_eq!((grown_interval(500, 0), grown_interval(500, 499)), (750, 1498));
        assert_eq!((grown_interval(29999, 499), grown_interval(30000, 499)), (30000, 30000));
    }
}
