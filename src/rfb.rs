//! The Screen Share byte protocol carried on the `screenshare` DataChannel.
//!
//! Spec: ../docs/screenshare-media.md (client side) and
//! ../../tablet/docs/screenshare-server.md (tablet side). Header integers are big-endian
//! (QDataStream); pixels are little-endian RGB565. The channel is a byte stream: a message may
//! be split across DataChannel messages, so the decoder buffers.
//!
//! The encoder half (server side) exists so tests and the simulated tablet can produce the
//! same bytes the tablet does.

use anyhow::{bail, ensure, Result};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

/// Client handshake magic, followed by a big-endian u16 version.
pub const MAGIC: &[u8; 10] = b"reMarkable";
/// Protocol version we ask for. The tablet echoes 0, 1 or 2 and caps higher values at 2.
pub const CLIENT_VERSION: u16 = 2;

pub const T_UPDATE: u8 = 0x00;
pub const T_CURSOR: u8 = 0x64;
pub const T_SHUTDOWN: u8 = 0x65;
pub const T_ROTATION: u8 = 0x66;
pub const T_PING: u8 = 0x67;
pub const T_HANDSHAKE: u8 = 0x68;

/// The 12 bytes the desktop app sends when the channel opens.
pub fn client_handshake(version: u16) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.extend_from_slice(&version.to_be_bytes());
    v
}

/// Parse a client handshake (server side). Returns the version asked for.
pub fn parse_client_handshake(b: &[u8]) -> Result<u16> {
    ensure!(b.len() >= 12 && &b[..10] == MAGIC, "bad client handshake");
    Ok(u16::from_be_bytes([b[10], b[11]]))
}

/// The version the tablet answers with for a requested one.
pub fn negotiate(requested: u16) -> u16 {
    requested.min(2)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// w*h little-endian RGB565 pixels, row-major, no padding.
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMsg {
    Handshake { version: u16, width: u16, height: u16 },
    Update(Vec<Rect>),
    /// Pen hover position in framebuffer pixels; (0, 0) means hidden.
    Cursor { x: u16, y: u16 },
    /// Degrees: 0, 90, 180, 270. Version 1 can only say 0 or 270.
    Rotation(i32),
    Ping,
    Shutdown,
}

/// Incremental decoder for tablet-to-client bytes.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    version: u16,
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Negotiated version (0 until the handshake arrives; 0 is treated as 1, as the app does).
    pub fn version(&self) -> u16 {
        self.version
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Next complete message, or None if more bytes are needed.
    pub fn next(&mut self) -> Result<Option<ServerMsg>> {
        let Some(&t) = self.buf.first() else { return Ok(None) };
        let b = &self.buf[1..];
        let (msg, used) = match t {
            T_HANDSHAKE => {
                if b.len() < 6 {
                    return Ok(None);
                }
                let mut version = be16(b);
                if version == 0 {
                    version = 1;
                }
                self.version = version;
                (ServerMsg::Handshake { version, width: be16(&b[2..]), height: be16(&b[4..]) }, 6)
            }
            T_UPDATE => {
                if b.len() < 6 {
                    return Ok(None);
                }
                let count = be16(b) as usize;
                let len = be32(&b[2..]) as usize;
                if b.len() < 6 + len {
                    return Ok(None);
                }
                (ServerMsg::Update(parse_rects(&inflate(&b[6..6 + len])?, count)?), 6 + len)
            }
            T_CURSOR => {
                if b.len() < 4 {
                    return Ok(None);
                }
                (ServerMsg::Cursor { x: be16(b), y: be16(&b[2..]) }, 4)
            }
            T_ROTATION => {
                if self.version >= 2 {
                    if b.len() < 4 {
                        return Ok(None);
                    }
                    (ServerMsg::Rotation(be32(b) as i32), 4)
                } else {
                    if b.is_empty() {
                        return Ok(None);
                    }
                    (ServerMsg::Rotation(if b[0] == 1 { 0 } else { 270 }), 1)
                }
            }
            T_PING => (ServerMsg::Ping, 0),
            T_SHUTDOWN => (ServerMsg::Shutdown, 0),
            other => bail!("unknown message type 0x{other:02x}"),
        };
        self.buf.drain(..1 + used);
        Ok(Some(msg))
    }
}

/// Inflate one update. The tablet ends each fresh stream with a partial flush, so the result is
/// normally Ok with all input consumed rather than StreamEnd; accept both.
fn inflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut d = Decompress::new(true);
    let mut out = Vec::with_capacity(data.len() * 4 + 1024);
    loop {
        out.reserve(65536);
        let (in0, out0) = (d.total_in(), d.total_out());
        let status = d.decompress_vec(&data[in0 as usize..], &mut out, FlushDecompress::Sync)?;
        // Done once all input is consumed and inflate stopped with room to spare.
        if status == Status::StreamEnd || (d.total_in() as usize == data.len() && out.len() < out.capacity()) {
            return Ok(out);
        }
        ensure!(d.total_in() != in0 || d.total_out() != out0, "zlib stream truncated or stuck");
    }
}

fn parse_rects(data: &[u8], count: usize) -> Result<Vec<Rect>> {
    let mut rects = Vec::with_capacity(count);
    let mut p = 0;
    for i in 0..count {
        ensure!(data.len() >= p + 12, "inflated data missing header for rect {i}");
        let h = &data[p..p + 12];
        let (x, y, w, hh, len) = (be16(h), be16(&h[2..]), be16(&h[4..]), be16(&h[6..]), be32(&h[8..]) as usize);
        p += 12;
        let need = w as usize * hh as usize * 2;
        ensure!(data.len() >= p + need && data.len() >= p + len, "inflated data missing pixels for rect {i}");
        rects.push(Rect { x, y, w, h: hh, pixels: data[p..p + need].to_vec() });
        // The app advances by len and copies w*h*2; they are equal on the tablet.
        p += len;
    }
    Ok(rects)
}

/// The client's copy of the tablet screen, RGB565 like the app's QImage Format_RGB16.
pub struct Framebuffer {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u16>,
}

impl Framebuffer {
    pub fn new(width: u16, height: u16) -> Self {
        // The app fills with white.
        Self { width, height, pixels: vec![0xffff; width as usize * height as usize] }
    }

    /// Copy rects in, skipping any that fall outside (the app does the same). Returns the
    /// bounding box of what changed as (x, y, w, h), if anything.
    pub fn apply(&mut self, rects: &[Rect]) -> Option<(u16, u16, u16, u16)> {
        let (mut x0, mut y0, mut x1, mut y1) = (u16::MAX, u16::MAX, 0u16, 0u16);
        for r in rects {
            if r.x as u32 + r.w as u32 > self.width as u32 || r.y as u32 + r.h as u32 > self.height as u32 {
                log::warn!("update rect outside of framebuffer: {r:?}", r = (r.x, r.y, r.w, r.h));
                continue;
            }
            for row in 0..r.h as usize {
                let dst = (r.y as usize + row) * self.width as usize + r.x as usize;
                let src = &r.pixels[row * r.w as usize * 2..(row + 1) * r.w as usize * 2];
                for (i, px) in src.chunks_exact(2).enumerate() {
                    self.pixels[dst + i] = u16::from_le_bytes([px[0], px[1]]);
                }
            }
            x0 = x0.min(r.x);
            y0 = y0.min(r.y);
            x1 = x1.max(r.x + r.w);
            y1 = y1.max(r.y + r.h);
        }
        (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
    }
}

/// RGB565 to 0x00RRGGBB, for display.
pub fn rgb565_to_rgb32(p: u16) -> u32 {
    let r = ((p >> 11) & 0x1f) as u32;
    let g = ((p >> 5) & 0x3f) as u32;
    let b = (p & 0x1f) as u32;
    ((r << 3 | r >> 2) << 16) | ((g << 2 | g >> 4) << 8) | (b << 3 | b >> 2)
}

// ---- Encoder (tablet side), for tests and the simulated tablet ----

pub fn encode_handshake(version: u16, width: u16, height: u16) -> Vec<u8> {
    let mut v = vec![T_HANDSHAKE];
    for n in [version, width, height] {
        v.extend_from_slice(&n.to_be_bytes());
    }
    v
}

pub fn encode_cursor(x: u16, y: u16) -> Vec<u8> {
    let mut v = vec![T_CURSOR];
    v.extend_from_slice(&x.to_be_bytes());
    v.extend_from_slice(&y.to_be_bytes());
    v
}

/// Rotation in degrees. Version 1 sends one byte: 1 for portrait, 0 for anything else.
pub fn encode_rotation(version: u16, degrees: i32) -> Vec<u8> {
    let mut v = vec![T_ROTATION];
    if version >= 2 {
        v.extend_from_slice(&degrees.to_be_bytes());
    } else {
        v.push(u8::from(degrees == 0));
    }
    v
}

pub fn encode_ping() -> Vec<u8> {
    vec![T_PING]
}

pub fn encode_shutdown() -> Vec<u8> {
    vec![T_SHUTDOWN]
}

/// A FrameBufferUpdate the way the tablet builds it: a fresh zlib stream at the default level,
/// every row with no flush and the last row of the last rect with a partial flush.
pub fn encode_update(rects: &[Rect]) -> Result<Vec<u8>> {
    let mut c = Compress::new(Compression::default(), true);
    let mut out = Vec::new();
    let mut feed = |data: &[u8], flush: FlushCompress, out: &mut Vec<u8>| -> Result<()> {
        let start = c.total_in();
        loop {
            out.reserve(data.len() + 1024);
            let consumed = (c.total_in() - start) as usize;
            c.compress_vec(&data[consumed..], out, flush)?;
            if (c.total_in() - start) as usize == data.len() && out.len() < out.capacity() {
                return Ok(());
            }
        }
    };
    for (i, r) in rects.iter().enumerate() {
        ensure!(r.pixels.len() == r.w as usize * r.h as usize * 2, "rect pixel length");
        let mut hdr = Vec::with_capacity(12);
        for n in [r.x, r.y, r.w, r.h] {
            hdr.extend_from_slice(&n.to_be_bytes());
        }
        hdr.extend_from_slice(&(r.pixels.len() as u32).to_be_bytes());
        feed(&hdr, FlushCompress::None, &mut out)?;
        let row = r.w as usize * 2;
        for k in 0..r.h as usize {
            let last = i == rects.len() - 1 && k == r.h as usize - 1;
            let flush = if last { FlushCompress::Partial } else { FlushCompress::None };
            feed(&r.pixels[k * row..(k + 1) * row], flush, &mut out)?;
        }
    }
    let mut v = vec![T_UPDATE];
    v.extend_from_slice(&(rects.len() as u16).to_be_bytes());
    v.extend_from_slice(&(out.len() as u32).to_be_bytes());
    v.extend_from_slice(&out);
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u16, y: u16, w: u16, h: u16, seed: u16) -> Rect {
        let mut pixels = Vec::new();
        for i in 0..(w as u32 * h as u32) {
            pixels.extend_from_slice(&((i as u16).wrapping_mul(31).wrapping_add(seed)).to_le_bytes());
        }
        Rect { x, y, w, h, pixels }
    }

    #[test]
    fn client_handshake_bytes() {
        assert_eq!(client_handshake(2), b"reMarkable\x00\x02");
        assert_eq!(parse_client_handshake(&client_handshake(2)).unwrap(), 2);
        assert_eq!(negotiate(7), 2);
    }

    #[test]
    fn tablet_handshake_bytes() {
        // From the tablet doc: version 2, 960x1696.
        assert_eq!(encode_handshake(2, 960, 1696), [0x68, 0x00, 0x02, 0x03, 0xc0, 0x06, 0xa0]);
    }

    #[test]
    fn round_trip_all_messages_split_byte_by_byte() {
        let rects = vec![rect(0, 0, 3, 2, 1), rect(10, 20, 5, 4, 7)];
        let mut stream = encode_handshake(2, 64, 64);
        stream.extend(encode_update(&rects).unwrap());
        stream.extend(encode_cursor(5, 6));
        stream.extend(encode_rotation(2, 90));
        stream.extend(encode_ping());
        stream.extend(encode_shutdown());
        let mut d = Decoder::new();
        let mut got = Vec::new();
        for b in stream {
            d.push(&[b]);
            while let Some(m) = d.next().unwrap() {
                got.push(m);
            }
        }
        assert_eq!(
            got,
            vec![
                ServerMsg::Handshake { version: 2, width: 64, height: 64 },
                ServerMsg::Update(rects),
                ServerMsg::Cursor { x: 5, y: 6 },
                ServerMsg::Rotation(90),
                ServerMsg::Ping,
                ServerMsg::Shutdown,
            ]
        );
    }

    #[test]
    fn version1_rotation_is_one_byte() {
        let mut d = Decoder::new();
        d.push(&encode_handshake(1, 8, 8));
        d.push(&encode_rotation(1, 0));
        d.push(&encode_rotation(1, 180));
        assert!(matches!(d.next().unwrap(), Some(ServerMsg::Handshake { .. })));
        assert_eq!(d.next().unwrap(), Some(ServerMsg::Rotation(0)));
        assert_eq!(d.next().unwrap(), Some(ServerMsg::Rotation(270)));
    }

    #[test]
    fn update_ends_with_partial_flush_not_finish() {
        let u = encode_update(&[rect(0, 0, 4, 4, 3)]).unwrap();
        let z = &u[7..];
        // A partial flush ends with an empty static block; Z_FINISH would end with the adler32
        // trailer after a final block. Check that a strict "stream end" decoder does not see the end.
        let mut d = Decompress::new(true);
        let mut out = Vec::with_capacity(4096);
        let st = d.decompress_vec(z, &mut out, FlushDecompress::None).unwrap();
        assert_ne!(st, Status::StreamEnd);
        assert_eq!(d.total_in() as usize, z.len());
    }

    #[test]
    fn large_update_inflates() {
        let r = rect(0, 0, 960, 400, 9);
        let mut d = Decoder::new();
        d.push(&encode_handshake(2, 960, 1696));
        d.push(&encode_update(std::slice::from_ref(&r)).unwrap());
        d.next().unwrap();
        assert_eq!(d.next().unwrap(), Some(ServerMsg::Update(vec![r])));
    }

    #[test]
    fn framebuffer_apply_and_bounds() {
        let mut fb = Framebuffer::new(8, 8);
        let changed = fb.apply(&[rect(2, 3, 2, 2, 0), rect(7, 7, 2, 2, 0)]);
        assert_eq!(changed, Some((2, 3, 2, 2)));
        assert_eq!(fb.pixels[3 * 8 + 2], 0);
        assert_eq!(fb.pixels[3 * 8 + 3], 31);
        assert_eq!(fb.pixels[0], 0xffff);
    }

    #[test]
    fn unknown_type_is_an_error() {
        let mut d = Decoder::new();
        d.push(&[0x42]);
        assert!(d.next().is_err());
    }

    #[test]
    fn rgb565_white_and_black() {
        assert_eq!(rgb565_to_rgb32(0xffff), 0xffffff);
        assert_eq!(rgb565_to_rgb32(0), 0);
    }
}
