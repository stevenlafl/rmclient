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
    /// The named channel is open and can be written.
    Open(String),
    Data(Vec<u8>),
    Closed(String),
    State(String),
}

#[derive(Clone)]
struct Chan {
    label: String,
    tx: UnboundedSender<PeerEvent>,
}

impl DataChannelHandler for Chan {
    fn on_open(&mut self) {
        self.tx.send(PeerEvent::Open(self.label.clone())).ok();
    }
    fn on_closed(&mut self) {
        self.tx.send(PeerEvent::Closed(self.label.clone())).ok();
    }
    fn on_error(&mut self, err: &str) {
        self.tx.send(PeerEvent::State(format!("channel error: {err}"))).ok();
    }
    fn on_message(&mut self, msg: &[u8]) {
        self.tx.send(PeerEvent::Data(msg.to_vec())).ok();
    }
}

type Shared = Arc<Mutex<Option<Box<RtcDataChannel<Chan>>>>>;

struct Handler {
    tx: UnboundedSender<PeerEvent>,
    channel: Shared,
}

impl PeerConnectionHandler for Handler {
    type DCH = Chan;

    fn data_channel_handler(&mut self, info: DataChannelInfo) -> Chan {
        Chan { label: info.label, tx: self.tx.clone() }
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
        *self.channel.lock().unwrap() = Some(dc);
        // A channel the remote created is already open when it arrives.
        self.tx.send(PeerEvent::Open(label)).ok();
    }
}

pub struct Peer {
    pc: Box<RtcPeerConnection<Handler>>,
    channel: Shared,
}

impl Peer {
    pub fn new(ice_servers: &[String], tx: UnboundedSender<PeerEvent>) -> Result<Self> {
        let mut cfg = RtcConfig::new(ice_servers);
        cfg.port_range_begin = 1024;
        cfg.port_range_end = 65535;
        let channel: Shared = Arc::default();
        let pc = RtcPeerConnection::new(&cfg, Handler { tx, channel: channel.clone() })?;
        Ok(Self { pc, channel })
    }

    /// Offerer side (what the tablet does): create the channel; libdatachannel then negotiates
    /// on its own and emits the offer. Default init: reliable, ordered.
    pub fn create_channel(&mut self, tx: UnboundedSender<PeerEvent>) -> Result<()> {
        let dc = self.pc.create_data_channel(LABEL, Chan { label: LABEL.into(), tx })?;
        *self.channel.lock().unwrap() = Some(dc);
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
            }
            Some("candidate") => {
                let candidate = v["candidate"].as_str().context("candidate missing")?.to_owned();
                let mid = v["mid"].as_str().unwrap_or("0").to_owned();
                self.pc.add_remote_candidate(&IceCandidate { candidate, mid })?;
            }
            other => bail!("unknown webrtc message type {other:?}"),
        }
        Ok(())
    }

    pub fn send(&self, data: &[u8]) -> Result<()> {
        let mut g = self.channel.lock().unwrap();
        let dc = g.as_mut().context("channel not open")?;
        dc.send(data)?;
        Ok(())
    }
}
