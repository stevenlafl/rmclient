//! WebRTC peer on libdatachannel (the library the official app and the tablet use).
//!
//! Spec: ../docs/screenshare-media.md section 1-2 and ../docs/screenshare-signalling.md section
//! 4. Signalling payloads are reMarkable's: `{"type": "offer"|"answer", "description": sdp}` and
//! `{"type": "candidate", "candidate": line, "mid": mid}`. Configuration matches the desktop:
//! ICE servers only from the room reply, port range 1024-65535, everything else default.

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use datachannel::{
    DataChannelHandler, DataChannelInfo, IceCandidate, PeerConnectionHandler, RtcConfig, RtcDataChannel,
    RtcPeerConnection, SdpType, SessionDescription,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

pub const LABEL: &str = "screenshare";

#[derive(Debug)]
pub enum PeerEvent {
    /// A signalling payload to send to the other side (wrap as `webtrc`).
    Signal(Value),
    /// The named channel is open and can be written. The number tells channels apart within
    /// a peer.
    Open(String, u32),
    Data(Vec<u8>),
    Closed(String, u32),
    State(String),
}

#[derive(Clone)]
struct Chan {
    label: String,
    serial: u32,
    tx: UnboundedSender<PeerEvent>,
    /// Channels the remote opens are reported once, from on_data_channel; only our own
    /// report on_open.
    own: bool,
}

impl DataChannelHandler for Chan {
    fn on_open(&mut self) {
        if self.own {
            self.tx.send(PeerEvent::Open(self.label.clone(), self.serial)).ok();
        }
    }
    fn on_closed(&mut self) {
        self.tx.send(PeerEvent::Closed(self.label.clone(), self.serial)).ok();
    }
    fn on_error(&mut self, err: &str) {
        self.tx.send(PeerEvent::State(format!("channel error: {err}"))).ok();
    }
    fn on_message(&mut self, msg: &[u8]) {
        self.tx.send(PeerEvent::Data(msg.to_vec())).ok();
    }
}

type Shared = Arc<Mutex<std::collections::VecDeque<(u32, Box<RtcDataChannel<Chan>>)>>>;
type Serials = Arc<std::sync::atomic::AtomicU32>;

struct Handler {
    tx: UnboundedSender<PeerEvent>,
    /// Channels the remote opened, oldest first, until the owner adopts or rejects each.
    fresh: Shared,
    serials: Serials,
    /// Serial given to the channel data_channel_handler made last; on_data_channel follows it.
    last: u32,
}

impl PeerConnectionHandler for Handler {
    type DCH = Chan;

    fn data_channel_handler(&mut self, info: DataChannelInfo) -> Chan {
        self.last = self.serials.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Chan { label: info.label, serial: self.last, tx: self.tx.clone(), own: false }
    }

    fn on_description(&mut self, d: SessionDescription) {
        let t = match d.sdp_type {
            SdpType::Offer => "offer",
            SdpType::Answer => "answer",
            SdpType::Pranswer => "pranswer",
            SdpType::Rollback => "rollback",
        };
        self.tx.send(PeerEvent::Signal(json!({"type": t, "description": d.sdp.to_string()}))).ok();
    }

    fn on_candidate(&mut self, c: IceCandidate) {
        self.tx.send(PeerEvent::Signal(json!({"type": "candidate", "candidate": c.candidate, "mid": c.mid}))).ok();
    }

    fn on_connection_state_change(&mut self, s: datachannel::ConnectionState) {
        self.tx.send(PeerEvent::State(format!("{s:?}"))).ok();
    }

    fn on_data_channel(&mut self, dc: Box<RtcDataChannel<Chan>>) {
        let label = dc.label();
        if label != LABEL {
            // The app ignores channels with other names.
            log::warn!("ignoring data channel {label}");
            return;
        }
        self.fresh.lock().unwrap().push_back((self.last, dc));
        // A channel the remote created is already open when it arrives.
        self.tx.send(PeerEvent::Open(label, self.last)).ok();
    }
}

pub struct Peer {
    pc: Box<RtcPeerConnection<Handler>>,
    channel: Option<(u32, Box<RtcDataChannel<Chan>>)>,
    fresh: Shared,
    serials: Serials,
    has_remote: bool,
    /// Further channels the offerer opened (the simulated tablet's tests).
    extra: Vec<Box<RtcDataChannel<Chan>>>,
    /// Candidates that came before the remote description (the app's premature candidates).
    stash: Vec<IceCandidate>,
}

impl Peer {
    pub fn new(ice_servers: &[String], tx: UnboundedSender<PeerEvent>) -> Result<Self> {
        let mut cfg = RtcConfig::new(ice_servers);
        cfg.port_range_begin = 1024;
        cfg.port_range_end = 65535;
        let fresh: Shared = Arc::default();
        let serials: Serials = Arc::default();
        let pc = RtcPeerConnection::new(&cfg, Handler { tx, fresh: fresh.clone(), serials: serials.clone(), last: 0 })?;
        Ok(Self { pc, channel: None, fresh, serials, has_remote: false, extra: Vec::new(), stash: Vec::new() })
    }

    /// Answerer side: keep the oldest channel the remote opened (one Open event each) as this
    /// peer's channel.
    pub fn adopt(&mut self) {
        if let Some(c) = self.fresh.lock().unwrap().pop_front() {
            self.channel = Some(c);
        }
    }

    /// Close the oldest channel the remote opened (WebRtc::Manager::deleteChannel).
    pub fn reject(&mut self) {
        drop(self.fresh.lock().unwrap().pop_front());
    }

    pub fn has_channel(&self) -> bool {
        self.channel.is_some()
    }

    /// The serial of this peer's channel, as its Open and Closed events carry it.
    pub fn channel_serial(&self) -> Option<u32> {
        self.channel.as_ref().map(|(n, _)| *n)
    }

    fn serial(&self) -> u32 {
        self.serials.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    /// Offerer side (what the tablet does): create the channel; libdatachannel then negotiates
    /// on its own and emits the offer. Default init: reliable, ordered.
    pub fn create_channel(&mut self, tx: UnboundedSender<PeerEvent>) -> Result<()> {
        let serial = self.serial();
        let dc = self.pc.create_data_channel(LABEL, Chan { label: LABEL.into(), serial, tx, own: true })?;
        self.channel = Some((serial, dc));
        Ok(())
    }

    /// Offerer side: open one more `screenshare` channel next to the first, reporting its
    /// events to `tx`. For the simulated tablet only; the app never does this.
    pub fn create_extra_channel(&mut self, tx: UnboundedSender<PeerEvent>) -> Result<()> {
        let serial = self.serial();
        let dc = self.pc.create_data_channel(LABEL, Chan { label: LABEL.into(), serial, tx, own: true })?;
        self.extra.push(dc);
        Ok(())
    }

    /// Apply a signalling payload from the other side.
    pub fn handle(&mut self, v: &Value) -> Result<()> {
        match v["type"].as_str() {
            Some(t @ ("offer" | "answer")) => {
                let sdp = v["description"].as_str().context("description missing")?;
                let sdp = webrtc_sdp::parse_sdp(sdp, false).map_err(|e| anyhow::anyhow!("bad sdp: {e}"))?;
                let sdp_type = if t == "offer" { SdpType::Offer } else { SdpType::Answer };
                self.pc.set_remote_description(&SessionDescription { sdp, sdp_type })?;
                self.has_remote = true;
                let stash = std::mem::take(&mut self.stash);
                if !stash.is_empty() {
                    log::debug!("Added {} premature candidates to peer", stash.len());
                }
                for c in stash {
                    self.pc.add_remote_candidate(&c)?;
                }
            }
            Some("candidate") => {
                let candidate = v["candidate"].as_str().context("candidate missing")?.to_owned();
                let mid = v["mid"].as_str().unwrap_or("0").to_owned();
                let c = IceCandidate { candidate, mid };
                if self.has_remote {
                    self.pc.add_remote_candidate(&c)?;
                } else {
                    log::debug!("Tried setting remote candidate without remote description - stashing");
                    self.stash.push(c);
                }
            }
            other => bail!("unknown webrtc message type {other:?}"),
        }
        Ok(())
    }

    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        let (_, dc) = self.channel.as_mut().context("channel not open")?;
        dc.send(data)?;
        Ok(())
    }
}
