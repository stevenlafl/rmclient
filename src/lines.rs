//! .rm page files: the lines format, version 6 (docs/app/lines-format.md).
//!
//! Reads a page into a model that keeps everything it was given (block order, versions, the
//! extra header bytes, and any bytes past the fields this reader knows, at every level), so
//! `File::write` gives back the same bytes. Every field is optional because the app's reader
//! treats a field whose index does not match as absent.

use anyhow::{Context, Result, bail, ensure};
use std::cell::RefCell;
use std::rc::Rc;

pub const MAGIC: &[u8; 32] = b"reMarkable .lines file, version=";

/// Field value types: the low 4 bits of a field tag (FUN_1409052a0).
const T1: u8 = 0x1;
const T4: u8 = 0x4;
const T8: u8 = 0x8;
const TSUB: u8 = 0xc;
const TID: u8 = 0xf;

/// A CRDT ID: the author index (into the file's Uuid2Index table) and a counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Id {
    pub author: u16,
    pub counter: u64,
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.author, self.counter)
    }
}

// ---------------------------------------------------------------------------------------------
// Reading and writing primitives.

/// A reader over `b[p..end]`. Leftover bytes kept at any level are logged as (offset, length).
pub struct Rd<'a> {
    b: &'a [u8],
    p: usize,
    end: usize,
    log: Rc<RefCell<Vec<(usize, usize)>>>,
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8], p: usize, end: usize, log: Rc<RefCell<Vec<(usize, usize)>>>) -> Self {
        Self { b, p, end, log }
    }

    fn at_end(&self) -> bool {
        self.p >= self.end
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(
            self.end - self.p >= n,
            "need {n} bytes at {}, have {}",
            self.p,
            self.end - self.p
        );
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into()?))
    }

    /// 7 bits per byte, low first (FUN_14090e050).
    fn varint(&mut self) -> Result<u64> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let b = self.u8()?;
            ensure!(shift < 64, "varint too long at {}", self.p);
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
        }
    }

    /// FUN_14090bcd0: author index, then counter.
    fn id(&mut self) -> Result<Id> {
        let author = self.varint()?;
        ensure!(
            author <= u64::from(u16::MAX),
            "author index {author} too large at {}",
            self.p
        );
        Ok(Id {
            author: author as u16,
            counter: self.varint()?,
        })
    }

    /// Whether field `idx` of type `ty` comes next; on another index, rewinds (absent).
    fn field(&mut self, idx: u8, ty: u8) -> Result<bool> {
        if self.at_end() {
            return Ok(false);
        }
        let start = self.p;
        let tag = self.varint()?;
        if tag >> 4 != u64::from(idx) {
            self.p = start;
            return Ok(false);
        }
        ensure!(
            tag & 0xf == u64::from(ty),
            "field {idx} at {start}: type {:#x}, expected {ty:#x}",
            tag & 0xf
        );
        Ok(true)
    }

    /// The body of a sub-block that starts here (after its tag): u32 length, then the bytes.
    fn sub_body(&mut self) -> Result<Rd<'a>> {
        let len = self.u32()? as usize;
        ensure!(
            self.end - self.p >= len,
            "sub-block of {len} at {} overruns",
            self.p
        );
        let r = Rd::new(self.b, self.p, self.p + len, self.log.clone());
        self.p += len;
        Ok(r)
    }

    fn sub(&mut self, idx: u8) -> Result<Option<Rd<'a>>> {
        if self.field(idx, TSUB)? {
            Ok(Some(self.sub_body()?))
        } else {
            Ok(None)
        }
    }

    /// Bytes left after the known fields, kept and written back (FUN_140931660).
    fn rest(&mut self) -> Vec<u8> {
        let v = self.b[self.p..self.end].to_vec();
        if !v.is_empty() {
            self.log.borrow_mut().push((self.p, v.len()));
        }
        self.p = self.end;
        v
    }
}

/// A block payload being written. `File::write` leaves `cap` unset. The app's writer
/// (lines::store) sets it to its scratch buffer's capacity, and every put then follows the
/// app's serialiser: a single byte (FUN_14093b170, varints FUN_140914ab0, the bytes of a
/// putFixed FUN_140912240) lands only while the position is below the capacity, and a memcpy
/// put (FUN_14093afa0: u16, u32, floats, strings, raw bytes) lands whole or not at all. A
/// dropped put sets `overflowed`, the serialiser's error state 2; later puts that fit still land.
#[derive(Default)]
pub struct Wr {
    pub v: Vec<u8>,
    pub cap: Option<usize>,
    pub overflowed: bool,
}

impl Wr {
    fn byte(&mut self, x: u8) {
        match self.cap {
            Some(c) if self.v.len() >= c => self.overflowed = true,
            _ => self.v.push(x),
        }
    }
    fn chunk(&mut self, b: &[u8]) {
        match self.cap {
            Some(c) if self.v.len() + b.len() > c => self.overflowed = true,
            _ => self.v.extend_from_slice(b),
        }
    }
    fn u8(&mut self, x: u8) {
        self.byte(x);
    }
    fn u16(&mut self, x: u16) {
        self.chunk(&x.to_le_bytes());
    }
    fn u32(&mut self, x: u32) {
        self.chunk(&x.to_le_bytes());
    }
    fn f32(&mut self, x: f32) {
        self.chunk(&x.to_le_bytes());
    }
    fn f64(&mut self, x: f64) {
        self.chunk(&x.to_le_bytes());
    }
    fn varint(&mut self, mut x: u64) {
        loop {
            let b = (x & 0x7f) as u8;
            x >>= 7;
            if x == 0 {
                self.byte(b);
                return;
            }
            self.byte(b | 0x80);
        }
    }
    fn id(&mut self, i: Id) {
        self.varint(u64::from(i.author));
        self.varint(i.counter);
    }
    fn tag(&mut self, idx: u8, ty: u8) {
        self.varint(u64::from(idx) << 4 | u64::from(ty));
    }
    /// A sub-block body: u32 length, then what `f` writes. The app reserves the length with a
    /// putFixed of 0 and patches it with the bytes that landed after it (FUN_140912240 at the
    /// saved position), so under a cap only the placeholder bytes that landed are patched.
    fn sub_body(&mut self, f: impl FnOnce(&mut Wr)) {
        let at = self.v.len();
        for _ in 0..4 {
            self.byte(0);
        }
        let start = self.v.len();
        f(self);
        let len = (self.v.len() - start) as u32;
        let end = start.min(at + 4);
        self.v[at..end].copy_from_slice(&len.to_le_bytes()[..end - at]);
    }
    fn sub(&mut self, idx: u8, f: impl FnOnce(&mut Wr)) {
        self.tag(idx, TSUB);
        self.sub_body(f);
    }
    fn bytes(&mut self, b: &[u8]) {
        self.chunk(b);
    }
}

/// A value that can sit in a tagged field.
pub trait Field: Sized {
    fn read(r: &mut Rd, idx: u8) -> Result<Option<Self>>;
    fn write(&self, w: &mut Wr, idx: u8);
}

macro_rules! scalar_field {
    ($t:ty, $ty:expr, $rd:ident) => {
        impl Field for $t {
            fn read(r: &mut Rd, idx: u8) -> Result<Option<Self>> {
                if r.field(idx, $ty)? {
                    Ok(Some(r.$rd()?))
                } else {
                    Ok(None)
                }
            }
            fn write(&self, w: &mut Wr, idx: u8) {
                w.tag(idx, $ty);
                w.$rd(*self);
            }
        }
    };
}
scalar_field!(u8, T1, u8);
scalar_field!(u32, T4, u32);
scalar_field!(f32, T4, f32);
scalar_field!(f64, T8, f64);
scalar_field!(Id, TID, id);

fn wr_opt<T: Field>(w: &mut Wr, idx: u8, v: &Option<T>) {
    if let Some(v) = v {
        v.write(w, idx);
    }
}

/// The inside of a sub-block field.
pub trait Body: Sized {
    fn read_body(r: &mut Rd) -> Result<Self>;
    fn write_body(&self, w: &mut Wr);
}

/// A sub-block field holding `T`, with any bytes after it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sub<T> {
    pub v: T,
    pub extra: Vec<u8>,
}

impl<T: Body> Field for Sub<T> {
    fn read(r: &mut Rd, idx: u8) -> Result<Option<Self>> {
        let Some(mut s) = r.sub(idx)? else {
            return Ok(None);
        };
        let v = T::read_body(&mut s)?;
        Ok(Some(Sub { v, extra: s.rest() }))
    }
    fn write(&self, w: &mut Wr, idx: u8) {
        w.sub(idx, |w| {
            self.v.write_body(w);
            w.bytes(&self.extra);
        });
    }
}

/// String (FUN_1409150e0): varint byte length, u8 encoding (1 = UTF-8), the bytes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Str {
    pub encoding: u8,
    pub bytes: Vec<u8>,
}

impl Str {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

impl Body for Str {
    fn read_body(r: &mut Rd) -> Result<Self> {
        let len = r.varint()? as usize;
        let encoding = r.u8()?;
        Ok(Str {
            encoding,
            bytes: r.take(len)?.to_vec(),
        })
    }
    fn write_body(&self, w: &mut Wr) {
        w.varint(self.bytes.len() as u64);
        w.u8(self.encoding);
        w.bytes(&self.bytes);
    }
}

impl<const N: usize> Body for [f64; N] {
    fn read_body(r: &mut Rd) -> Result<Self> {
        let mut a = [0.0; N];
        for x in &mut a {
            *x = r.f64()?;
        }
        Ok(a)
    }
    fn write_body(&self, w: &mut Wr) {
        for x in self {
            w.f64(*x);
        }
    }
}

impl<const N: usize> Body for [u32; N] {
    fn read_body(r: &mut Rd) -> Result<Self> {
        let mut a = [0; N];
        for x in &mut a {
            *x = r.u32()?;
        }
        Ok(a)
    }
    fn write_body(&self, w: &mut Wr) {
        for x in self {
            w.u32(*x);
        }
    }
}

/// A varint inside a sub-block (FUN_1409f28c0's value).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VarU(pub u64);

impl Body for VarU {
    fn read_body(r: &mut Rd) -> Result<Self> {
        Ok(VarU(r.varint()?))
    }
    fn write_body(&self, w: &mut Wr) {
        w.varint(self.0);
    }
}

/// Last writer wins: a sub-block with field 1 the timestamp and field 2 the value.
#[derive(Debug, Clone, PartialEq)]
pub struct Lww<T> {
    pub timestamp: Option<Id>,
    pub value: Option<T>,
    pub extra: Vec<u8>,
}

impl<T: Field> Body for Lww<T> {
    fn read_body(r: &mut Rd) -> Result<Self> {
        Ok(Lww {
            timestamp: Id::read(r, 1)?,
            value: T::read(r, 2)?,
            extra: r.rest(),
        })
    }
    fn write_body(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.timestamp);
        wr_opt(w, 2, &self.value);
        w.bytes(&self.extra);
    }
}

impl<T: Field> Field for Lww<T> {
    fn read(r: &mut Rd, idx: u8) -> Result<Option<Self>> {
        let Some(mut s) = r.sub(idx)? else {
            return Ok(None);
        };
        Ok(Some(Self::read_body(&mut s)?))
    }
    fn write(&self, w: &mut Wr, idx: u8) {
        w.sub(idx, |w| self.write_body(w));
    }
}

// ---------------------------------------------------------------------------------------------
// Blocks.

pub mod tag {
    pub const CONVERSION: u8 = 0x00;
    pub const SCENE_TREE_MOVE: u8 = 0x01;
    pub const SCENE_TREE_NODE: u8 = 0x02;
    pub const GLYPH_ITEM: u8 = 0x03;
    pub const GROUP_ITEM: u8 = 0x04;
    pub const LINE_ITEM: u8 = 0x05;
    pub const TEXT_ITEM: u8 = 0x06;
    pub const ROOT_TEXT: u8 = 0x07;
    pub const TOMBSTONE_ITEM: u8 = 0x08;
    pub const UUID2INDEX: u8 = 0x09;
    pub const PAGE_STATS: u8 = 0x0a;
    pub const ARRAY: u8 = 0x0b;
    pub const MIGRATION_INFO: u8 = 0x0c;
    pub const SCENE_INFO: u8 = 0x0d;
    pub const SCENE_IMAGES_TABLE: u8 = 0x0e;
    pub const IMAGE_ITEM: u8 = 0x0f;
}

/// The app's names for the tags (table at 0x14121c520).
pub fn tag_name(t: u8) -> Option<&'static str> {
    const N: [&str; 16] = [
        "Conversion",
        "SceneTreeMove",
        "SceneTreeNode",
        "CrdtGlyphItem",
        "CrdtGroupItem",
        "CrdtLineItem",
        "CrdtTextItem",
        "RootText",
        "CrdtTombstoneItem",
        "Uuid2Index",
        "PageStats",
        "Array",
        "MigrationInfo",
        "SceneInfo",
        "SceneImagesTable",
        "CrdtImageItem",
    ];
    N.get(t as usize).copied()
}

/// The version check value per tag (FUN_140a079c0).
pub fn supported_version(t: u8) -> u8 {
    match t {
        0x00 | 0x0b | 0x0c => 0,
        0x02 | 0x05 | 0x06 | 0x07 | 0x0f => 2,
        0x0e => 3,
        0x01..=0x0f => 1,
        _ => 0,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub tag: u8,
    pub version: u8,
    pub min_version: u8,
    /// Bytes between the 8-byte header and the payload (header byte 4 is their count).
    pub extra_header: Vec<u8>,
    pub body: BlockBody,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BlockBody {
    Authors(Authors),
    Conversion(Conversion),
    PageStats(PageStats),
    SceneInfo(SceneInfo),
    TreeMove(TreeMove),
    TreeNode(TreeNode),
    Item(Item),
    RootText(RootText),
    /// Kept as read: tags this build does not read, or blocks too new to read.
    Raw(Vec<u8>),
}

/// Uuid2Index (FUN_1409e9340): the author table.
#[derive(Debug, Clone, PartialEq)]
pub struct Authors {
    pub entries: Vec<Author>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Author {
    /// The entry's sub-block tag (the writer uses 0x0c; the reader checks only the type).
    pub tag: u64,
    /// The UUID's 16 bytes in string (RFC 4122) order, as FUN_1409e9340 copies them: every
    /// fixture's authors read as version 5 this way. rmscene reads them little-endian.
    pub uuid: [u8; 16],
    pub index: u16,
    pub extra: Vec<u8>,
}

impl Author {
    pub fn uuid(&self) -> uuid::Uuid {
        uuid::Uuid::from_bytes(self.uuid)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conversion {
    pub id: Option<Id>,
    pub is_device: Option<u8>,
    pub field3: Option<u8>,
    pub extra: Vec<u8>,
}

/// loads, merges, textChars, textLines, keyboardCount.
#[derive(Debug, Clone, PartialEq)]
pub struct PageStats {
    pub fields: [Option<u32>; 5],
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneInfo {
    pub current_layer: Option<Lww<Id>>,
    pub background_visible: Option<Lww<u8>>,
    pub root_document_visible: Option<Lww<u8>>,
    pub paper_size: Option<Sub<[u32; 2]>>,
    pub extended_content_rect: Option<Lww<Sub<[f64; 4]>>>,
    pub paper_size_f: Option<Sub<[f64; 2]>>,
    pub lww_paper_size_f: Option<Lww<Sub<[f64; 2]>>>,
    pub preferred_layout: Option<Lww<Sub<VarU>>>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreeMove {
    pub tree_id: Option<Id>,
    pub node_id: Option<Id>,
    pub is_update: Option<u8>,
    pub parent: Option<MoveParent>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MoveParent {
    pub id: Option<Id>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreeNode {
    pub id: Option<Id>,
    pub label: Option<Lww<Sub<Str>>>,
    pub visible: Option<Lww<u8>>,
    /// The old anchor form (fields 4 to 6).
    pub anchor_old: Option<Id>,
    pub anchor_type_old: Option<u8>,
    pub anchor_threshold_old: Option<u32>,
    pub anchor_id: Option<Lww<Id>>,
    pub anchor_type: Option<Lww<u8>>,
    pub anchor_threshold: Option<Lww<f32>>,
    pub anchor_origin_x: Option<Lww<f32>>,
    pub extra: Vec<u8>,
}

/// A CRDT sequence item (envelope FUN_1409f0830).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub parent: Option<Id>,
    pub id: Option<Id>,
    pub left: Option<Id>,
    pub right: Option<Id>,
    pub deleted_length: Option<u32>,
    pub value: Option<Sub<ItemValue>>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemValue {
    Glyph(Glyph),
    Group(Group),
    Line(Line),
    /// Image (kind 7) and any other kind: kept as read.
    Raw {
        kind: u8,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub tool: Option<u32>,
    pub color: Option<u32>,
    pub thickness_scale: Option<f64>,
    pub starting_length: Option<f32>,
    pub points: Option<Sub<Points>>,
    /// Field 6 (+0xa0): the ID of the last change. 0:1 on a new line (FUN_1405b59d0), set by
    /// the line setter FUN_1405b67f0; line equality ignores it. rmscene calls it timestamp.
    pub last_change_id: Option<Id>,
    /// Field 7 (+0x20): the item's old ID when it is reinserted (FUN_1408cbd60).
    pub move_id: Option<Id>,
    pub argb: Option<u32>,
    /// Field 9 (+0xa8): the line this one came from: the eraser gives every piece of a split
    /// ShadingMarker stroke the original's sourceId, or its item ID (FUN_140993ba0).
    pub source_id: Option<Id>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Points {
    /// Block version 1: x, y, speed, direction, width, pressure as f32.
    V1(Vec<[f32; 6]>),
    V2(Vec<Point>),
}

/// The version 2 point (14 bytes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
    pub speed: u16,
    pub width: u16,
    pub direction: u8,
    pub pressure: u8,
}

/// The app's cap on points per line (FUN_140a20dd0, `< 0x7531`).
pub const MAX_POINTS: usize = 30000;

impl Points {
    /// The point count (the points vector's size, FUN_140b3e780).
    pub fn len(&self) -> usize {
        match self {
            Points::V1(p) => p.len(),
            Points::V2(p) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Points as the app holds them: version 1 converted to version 2 on read (FUN_140a20dd0:
    /// speed and width times 4, direction times 255 / 2π, pressure times 255, each `roundf`
    /// then `(int)` then narrowed, so out of range values wrap rather than clamp).
    pub fn v2(&self) -> Vec<Point> {
        let r = |x: f32| x.round() as i32;
        match self {
            Points::V2(p) => p.clone(),
            Points::V1(p) => p
                .iter()
                .map(|&[x, y, speed, dir, width, pressure]| Point {
                    x,
                    y,
                    speed: r(speed * 4.0) as u16,
                    width: r(width * 4.0) as u16,
                    direction: r(dir * 255.0 / std::f32::consts::TAU) as u8,
                    pressure: r(pressure * 255.0) as u8,
                })
                .collect(),
        }
    }

    fn read(r: &mut Rd, v1: bool) -> Result<Self> {
        let len = r.end - r.p;
        let size = if v1 { 24 } else { 14 };
        ensure!(
            len.is_multiple_of(size),
            "Lines Length ({len}) does not match point size ({size})"
        );
        let n = len / size;
        ensure!(
            n <= MAX_POINTS,
            "Number of points ({n}) exceeds maximum ({MAX_POINTS})"
        );
        if v1 {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                let mut p = [0f32; 6];
                for x in &mut p {
                    *x = r.f32()?;
                }
                v.push(p);
            }
            Ok(Points::V1(v))
        } else {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(Point {
                    x: r.f32()?,
                    y: r.f32()?,
                    speed: r.u16()?,
                    width: r.u16()?,
                    direction: r.u8()?,
                    pressure: r.u8()?,
                });
            }
            Ok(Points::V2(v))
        }
    }

    fn write(&self, w: &mut Wr) {
        match self {
            Points::V1(v) => {
                for p in v {
                    for x in p {
                        w.f32(*x);
                    }
                }
            }
            Points::V2(v) => {
                for p in v {
                    w.f32(p.x);
                    w.f32(p.y);
                    w.u16(p.speed);
                    w.u16(p.width);
                    w.u8(p.direction);
                    w.u8(p.pressure);
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub node_id: Option<Id>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Glyph {
    pub start: Option<u32>,
    pub length: Option<u32>,
    pub color: Option<u32>,
    pub text: Option<Sub<Str>>,
    pub rects: Option<Sub<Rects>>,
    /// Fields 7 to 9 anchor the range in the root text (FUN_140a1d180): the ID of the
    /// character at `start`; the ID of the character at start + length, or of the last
    /// character when the range runs to the end of the text; and whether it is that last one.
    pub start_anchor: Option<Id>,
    pub end_anchor: Option<Id>,
    pub end_inclusive: Option<u8>,
    pub argb: Option<u32>,
}

/// QRectF list: varint count, four f64 each (FUN_140a173e0).
#[derive(Debug, Clone, PartialEq)]
pub struct Rects(pub Vec<[f64; 4]>);

impl Body for Rects {
    fn read_body(r: &mut Rd) -> Result<Self> {
        let n = r.varint()? as usize;
        ensure!(n * 32 <= r.end - r.p, "{n} rectangles overrun at {}", r.p);
        (0..n)
            .map(|_| <[f64; 4]>::read_body(r))
            .collect::<Result<_>>()
            .map(Rects)
    }
    fn write_body(&self, w: &mut Wr) {
        w.varint(self.0.len() as u64);
        for q in &self.0 {
            q.write_body(w);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RootText {
    pub id: Option<Id>,
    pub text: Option<Text>,
    pub pos: Option<Sub<[f64; 2]>>,
    pub width: Option<f32>,
    pub field5: Option<Field5>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field5 {
    pub value: Option<Lww<f32>>,
    pub extra: Vec<u8>,
}

/// RootText field 2 (FUN_140917ea0): the text items and the formats.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub items: Option<TextItems>,
    pub formats: Option<Formats>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextItems {
    pub items: Vec<TextItem>,
    /// After the entries, inside the sub-block at index 1.
    pub inner_extra: Vec<u8>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextItem {
    pub tag: u64,
    pub id: Option<Id>,
    pub left: Option<Id>,
    pub right: Option<Id>,
    pub deleted_length: Option<u32>,
    pub value: Option<TextValue>,
    pub extra: Vec<u8>,
}

/// FUN_140917c70: a string, then an optional u32 (a format code, rmscene).
#[derive(Debug, Clone, PartialEq)]
pub struct TextValue {
    pub text: Str,
    pub format: Option<u32>,
    pub extra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Formats {
    pub entries: Vec<FormatEntry>,
    pub inner_extra: Vec<u8>,
    pub extra: Vec<u8>,
}

/// A character id, then an LWW's fields 1 and 2 without a sub-block of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct FormatEntry {
    pub char_id: Id,
    pub timestamp: Option<Id>,
    pub format: Option<Format>,
}

/// FUN_140917460: 1 u8 (older paragraph style), 2 u8, 3 u32.
#[derive(Debug, Clone, PartialEq)]
pub struct Format {
    pub style: Option<u8>,
    pub field2: Option<u8>,
    pub field3: Option<u32>,
    pub extra: Vec<u8>,
}

// ---------------------------------------------------------------------------------------------
// Block readers and writers.

impl Authors {
    fn read(r: &mut Rd) -> Result<Self> {
        let n = r.varint()?;
        let mut entries = Vec::new();
        for _ in 0..n {
            let tag = r.varint()?;
            ensure!(tag & 0xf == u64::from(TSUB), "author entry tag {tag:#x}");
            let mut s = r.sub_body()?;
            let len = s.varint()?;
            ensure!(len == 16, "Expected 16 bytes for UUID, got {len}");
            let uuid = s.take(16)?.try_into()?;
            let index = s.u16()?;
            entries.push(Author {
                tag,
                uuid,
                index,
                extra: s.rest(),
            });
        }
        Ok(Authors {
            entries,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        w.varint(self.entries.len() as u64);
        for e in &self.entries {
            w.varint(e.tag);
            w.sub_body(|w| {
                w.varint(16);
                w.bytes(&e.uuid);
                w.u16(e.index);
                w.bytes(&e.extra);
            });
        }
        w.bytes(&self.extra);
    }
}

impl Conversion {
    fn read(r: &mut Rd) -> Result<Self> {
        Ok(Conversion {
            id: Id::read(r, 1)?,
            is_device: u8::read(r, 2)?,
            field3: u8::read(r, 3)?,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.id);
        wr_opt(w, 2, &self.is_device);
        wr_opt(w, 3, &self.field3);
        w.bytes(&self.extra);
    }
}

impl PageStats {
    fn read(r: &mut Rd) -> Result<Self> {
        let mut fields = [None; 5];
        for (i, f) in fields.iter_mut().enumerate() {
            *f = u32::read(r, i as u8 + 1)?;
        }
        Ok(PageStats {
            fields,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        for (i, f) in self.fields.iter().enumerate() {
            wr_opt(w, i as u8 + 1, f);
        }
        w.bytes(&self.extra);
    }
}

impl SceneInfo {
    fn read(r: &mut Rd) -> Result<Self> {
        Ok(SceneInfo {
            current_layer: Field::read(r, 1)?,
            background_visible: Field::read(r, 2)?,
            root_document_visible: Field::read(r, 3)?,
            paper_size: Field::read(r, 5)?,
            extended_content_rect: Field::read(r, 6)?,
            paper_size_f: Field::read(r, 7)?,
            lww_paper_size_f: Field::read(r, 8)?,
            preferred_layout: Field::read(r, 9)?,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.current_layer);
        wr_opt(w, 2, &self.background_visible);
        wr_opt(w, 3, &self.root_document_visible);
        wr_opt(w, 5, &self.paper_size);
        wr_opt(w, 6, &self.extended_content_rect);
        wr_opt(w, 7, &self.paper_size_f);
        wr_opt(w, 8, &self.lww_paper_size_f);
        wr_opt(w, 9, &self.preferred_layout);
        w.bytes(&self.extra);
    }
}

impl TreeMove {
    fn read(r: &mut Rd) -> Result<Self> {
        let tree_id = Id::read(r, 1)?;
        let node_id = Id::read(r, 2)?;
        let is_update = u8::read(r, 3)?;
        let parent = match r.sub(4)? {
            Some(mut s) => Some(MoveParent {
                id: Id::read(&mut s, 1)?,
                extra: s.rest(),
            }),
            None => None,
        };
        Ok(TreeMove {
            tree_id,
            node_id,
            is_update,
            parent,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.tree_id);
        wr_opt(w, 2, &self.node_id);
        wr_opt(w, 3, &self.is_update);
        if let Some(p) = &self.parent {
            w.sub(4, |w| {
                wr_opt(w, 1, &p.id);
                w.bytes(&p.extra);
            });
        }
        w.bytes(&self.extra);
    }
}

impl TreeNode {
    fn read(r: &mut Rd) -> Result<Self> {
        Ok(TreeNode {
            id: Field::read(r, 1)?,
            label: Field::read(r, 2)?,
            visible: Field::read(r, 3)?,
            anchor_old: Field::read(r, 4)?,
            anchor_type_old: Field::read(r, 5)?,
            anchor_threshold_old: Field::read(r, 6)?,
            anchor_id: Field::read(r, 7)?,
            anchor_type: Field::read(r, 8)?,
            anchor_threshold: Field::read(r, 9)?,
            anchor_origin_x: Field::read(r, 10)?,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.id);
        wr_opt(w, 2, &self.label);
        wr_opt(w, 3, &self.visible);
        wr_opt(w, 4, &self.anchor_old);
        wr_opt(w, 5, &self.anchor_type_old);
        wr_opt(w, 6, &self.anchor_threshold_old);
        wr_opt(w, 7, &self.anchor_id);
        wr_opt(w, 8, &self.anchor_type);
        wr_opt(w, 9, &self.anchor_threshold);
        wr_opt(w, 10, &self.anchor_origin_x);
        w.bytes(&self.extra);
    }
}

/// Reads the item value's sub-block; `v1` when the block's version is 1 (24-byte points).
fn read_item_value(s: &mut Rd, v1: bool) -> Result<ItemValue> {
    let kind = s.u8()?;
    Ok(match kind {
        1 => ItemValue::Glyph(Glyph {
            start: Field::read(s, 2)?,
            length: Field::read(s, 3)?,
            color: Field::read(s, 4)?,
            text: Field::read(s, 5)?,
            rects: Field::read(s, 6)?,
            start_anchor: Field::read(s, 7)?,
            end_anchor: Field::read(s, 8)?,
            end_inclusive: Field::read(s, 9)?,
            argb: Field::read(s, 10)?,
        }),
        2 => ItemValue::Group(Group {
            node_id: Field::read(s, 2)?,
        }),
        3 => {
            let tool = Field::read(s, 1)?;
            let color = Field::read(s, 2)?;
            let thickness_scale = Field::read(s, 3)?;
            let starting_length = Field::read(s, 4)?;
            let points = match s.sub(5)? {
                Some(mut p) => {
                    let v = Points::read(&mut p, v1)?;
                    Some(Sub { v, extra: p.rest() })
                }
                None => None,
            };
            ItemValue::Line(Line {
                tool,
                color,
                thickness_scale,
                starting_length,
                points,
                last_change_id: Field::read(s, 6)?,
                move_id: Field::read(s, 7)?,
                argb: Field::read(s, 8)?,
                source_id: Field::read(s, 9)?,
            })
        }
        _ => ItemValue::Raw {
            kind,
            bytes: s.take(s.end - s.p)?.to_vec(),
        },
    })
}

fn write_item_value(v: &ItemValue, w: &mut Wr) {
    match v {
        ItemValue::Glyph(g) => {
            w.u8(1);
            wr_opt(w, 2, &g.start);
            wr_opt(w, 3, &g.length);
            wr_opt(w, 4, &g.color);
            wr_opt(w, 5, &g.text);
            wr_opt(w, 6, &g.rects);
            wr_opt(w, 7, &g.start_anchor);
            wr_opt(w, 8, &g.end_anchor);
            wr_opt(w, 9, &g.end_inclusive);
            wr_opt(w, 10, &g.argb);
        }
        ItemValue::Group(g) => {
            w.u8(2);
            wr_opt(w, 2, &g.node_id);
        }
        ItemValue::Line(l) => {
            w.u8(3);
            wr_opt(w, 1, &l.tool);
            wr_opt(w, 2, &l.color);
            wr_opt(w, 3, &l.thickness_scale);
            wr_opt(w, 4, &l.starting_length);
            if let Some(p) = &l.points {
                w.sub(5, |w| {
                    p.v.write(w);
                    w.bytes(&p.extra);
                });
            }
            wr_opt(w, 6, &l.last_change_id);
            wr_opt(w, 7, &l.move_id);
            wr_opt(w, 8, &l.argb);
            wr_opt(w, 9, &l.source_id);
        }
        ItemValue::Raw { kind, bytes } => {
            w.u8(*kind);
            w.bytes(bytes);
        }
    }
}

impl Item {
    fn read(r: &mut Rd, v1: bool) -> Result<Self> {
        let parent = Id::read(r, 1)?;
        let id = Id::read(r, 2)?;
        let left = Id::read(r, 3)?;
        let right = Id::read(r, 4)?;
        let deleted_length = u32::read(r, 5)?;
        let value = match r.sub(6)? {
            Some(mut s) => {
                let v = read_item_value(&mut s, v1)?;
                Some(Sub { v, extra: s.rest() })
            }
            None => None,
        };
        Ok(Item {
            parent,
            id,
            left,
            right,
            deleted_length,
            value,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.parent);
        wr_opt(w, 2, &self.id);
        wr_opt(w, 3, &self.left);
        wr_opt(w, 4, &self.right);
        wr_opt(w, 5, &self.deleted_length);
        if let Some(v) = &self.value {
            w.sub(6, |w| {
                write_item_value(&v.v, w);
                w.bytes(&v.extra);
            });
        }
        w.bytes(&self.extra);
    }
}

impl RootText {
    fn read(r: &mut Rd) -> Result<Self> {
        let id = Id::read(r, 1)?;
        let text = match r.sub(2)? {
            Some(mut s) => Some(Text::read(&mut s)?),
            None => None,
        };
        let pos = Field::read(r, 3)?;
        let width = f32::read(r, 4)?;
        let field5 = match r.sub(5)? {
            Some(mut s) => Some(Field5 {
                value: Field::read(&mut s, 1)?,
                extra: s.rest(),
            }),
            None => None,
        };
        Ok(RootText {
            id,
            text,
            pos,
            width,
            field5,
            extra: r.rest(),
        })
    }
    fn write(&self, w: &mut Wr) {
        wr_opt(w, 1, &self.id);
        if let Some(t) = &self.text {
            w.sub(2, |w| t.write(w));
        }
        wr_opt(w, 3, &self.pos);
        wr_opt(w, 4, &self.width);
        if let Some(f) = &self.field5 {
            w.sub(5, |w| {
                wr_opt(w, 1, &f.value);
                w.bytes(&f.extra);
            });
        }
        w.bytes(&self.extra);
    }
}

impl Text {
    fn read(r: &mut Rd) -> Result<Self> {
        // Items and formats each sit in a sub-block at index 1 inside their own field
        // (FUN_1409164b0, FUN_1409168b0).
        let items = match r.sub(1)? {
            Some(mut s) => {
                let mut items = Vec::new();
                let mut inner_extra = Vec::new();
                if let Some(mut l) = s.sub(1)? {
                    let n = l.varint()?;
                    for _ in 0..n {
                        let tag = l.varint()?;
                        ensure!(tag & 0xf == u64::from(TSUB), "text item tag {tag:#x}");
                        let mut e = l.sub_body()?;
                        let id = Id::read(&mut e, 2)?;
                        let left = Id::read(&mut e, 3)?;
                        let right = Id::read(&mut e, 4)?;
                        let deleted_length = u32::read(&mut e, 5)?;
                        let value = match e.sub(6)? {
                            Some(mut v) => {
                                let text = Str::read_body(&mut v)?;
                                Some(TextValue {
                                    text,
                                    format: u32::read(&mut v, 2)?,
                                    extra: v.rest(),
                                })
                            }
                            None => None,
                        };
                        items.push(TextItem {
                            tag,
                            id,
                            left,
                            right,
                            deleted_length,
                            value,
                            extra: e.rest(),
                        });
                    }
                    inner_extra = l.rest();
                }
                Some(TextItems {
                    items,
                    inner_extra,
                    extra: s.rest(),
                })
            }
            None => None,
        };
        let formats = match r.sub(2)? {
            Some(mut s) => {
                let mut entries = Vec::new();
                let mut inner_extra = Vec::new();
                if let Some(mut e) = s.sub(1)? {
                    let n = e.varint()?;
                    for _ in 0..n {
                        let char_id = e.id()?;
                        let timestamp = Id::read(&mut e, 1)?;
                        let format = match e.sub(2)? {
                            Some(mut f) => Some(Format {
                                style: u8::read(&mut f, 1)?,
                                field2: u8::read(&mut f, 2)?,
                                field3: u32::read(&mut f, 3)?,
                                extra: f.rest(),
                            }),
                            None => None,
                        };
                        entries.push(FormatEntry {
                            char_id,
                            timestamp,
                            format,
                        });
                    }
                    inner_extra = e.rest();
                }
                Some(Formats {
                    entries,
                    inner_extra,
                    extra: s.rest(),
                })
            }
            None => None,
        };
        Ok(Text {
            items,
            formats,
            extra: r.rest(),
        })
    }

    fn write(&self, w: &mut Wr) {
        if let Some(t) = &self.items {
            w.sub(1, |w| {
                w.sub(1, |w| {
                    w.varint(t.items.len() as u64);
                    for i in &t.items {
                        w.varint(i.tag);
                        w.sub_body(|w| {
                            wr_opt(w, 2, &i.id);
                            wr_opt(w, 3, &i.left);
                            wr_opt(w, 4, &i.right);
                            wr_opt(w, 5, &i.deleted_length);
                            if let Some(v) = &i.value {
                                w.sub(6, |w| {
                                    v.text.write_body(w);
                                    wr_opt(w, 2, &v.format);
                                    w.bytes(&v.extra);
                                });
                            }
                            w.bytes(&i.extra);
                        });
                    }
                    w.bytes(&t.inner_extra);
                });
                w.bytes(&t.extra);
            });
        }
        if let Some(f) = &self.formats {
            w.sub(2, |w| {
                w.sub(1, |w| {
                    w.varint(f.entries.len() as u64);
                    for e in &f.entries {
                        w.id(e.char_id);
                        wr_opt(w, 1, &e.timestamp);
                        if let Some(fm) = &e.format {
                            w.sub(2, |w| {
                                wr_opt(w, 1, &fm.style);
                                wr_opt(w, 2, &fm.field2);
                                wr_opt(w, 3, &fm.field3);
                                w.bytes(&fm.extra);
                            });
                        }
                    }
                    w.bytes(&f.inner_extra);
                });
                w.bytes(&f.extra);
            });
        }
        w.bytes(&self.extra);
    }
}

// ---------------------------------------------------------------------------------------------
// The header the sync conflict check reads.

/// rmfile.cpp parseVersion (FUN_14084f4d0): 43 bytes, the 32-byte prefix, then atoi of the
/// 11-character field, which must be at least 1. Any failure is None.
pub fn header_version(b: &[u8]) -> Option<i32> {
    if b.len() < 43 || &b[..32] != MAGIC {
        return None;
    }
    let f = &b[32..43];
    let s = f.iter().position(|c| !matches!(c, b' ' | b'\t'..=b'\r')).unwrap_or(f.len());
    let neg = f.get(s) == Some(&b'-');
    let digits = f[s + usize::from(neg || f.get(s) == Some(&b'+'))..].iter().take_while(|c| c.is_ascii_digit());
    let v = digits.fold(0i64, |v, d| (v * 10 + i64::from(d - b'0')).min(i64::from(i32::MAX) + 1));
    let v = if neg { -v } else { v };
    let v = i32::try_from(v).unwrap_or(i32::MAX);
    (v >= 1).then_some(v)
}

/// The two blocks parseMandatoryHeader (FUN_140a02290) reads after the 43-byte header.
#[derive(Debug, Clone, PartialEq)]
pub struct MandatoryHeader {
    /// The Uuid2Index table, or None when the first block is not one ("File missing uuidmap":
    /// the app then uses its twenty built-in authors and reads that first block as Conversion).
    pub authors: Option<Authors>,
    pub conversion: Conversion,
}

/// parseMandatoryHeader: None where the app's read fails ("Unable to read mandatory header",
/// a Uuid2Index whose version and minVersion are both 2 or more, "Unable to read uuidmap", the
/// next block not Conversion, "Unable to read conversion payload").
pub fn mandatory_header(b: &[u8]) -> Option<MandatoryHeader> {
    let log = Rc::new(RefCell::new(Vec::new()));
    let block = |p: usize| -> Option<(u8, u8, u8, usize, usize)> {
        let h = b.get(p..p + 8)?;
        let len = u32::from_le_bytes(h[..4].try_into().ok()?) as usize;
        let start = p + 8 + h[4] as usize;
        let end = start.checked_add(len)?;
        (end <= b.len()).then_some((h[7], h[6], h[5], start, end))
    };
    let (mut tag, version, min, mut start, mut end) = block(43)?;
    let mut authors = None;
    if tag == tag::UUID2INDEX {
        if version >= 2 && min >= 2 {
            return None;
        }
        authors = Some(Authors::read(&mut Rd::new(b, start, end, log.clone())).ok()?);
        (tag, _, _, start, end) = block(end)?;
    }
    if tag != tag::CONVERSION {
        return None;
    }
    let conversion = Conversion::read(&mut Rd::new(b, start, end, log)).ok()?;
    Some(MandatoryHeader { authors, conversion })
}

// ---------------------------------------------------------------------------------------------
// The file.

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    /// The 11 characters after "version=", as read ("6" and spaces).
    pub version_field: [u8; 11],
    pub blocks: Vec<Block>,
    /// (offset, length) of every run of bytes past the known fields, at any level. Empty when
    /// this reader understood the whole file.
    pub leftovers: Vec<(usize, usize)>,
    /// A last block whose payload the file cuts short (allowed when its minVersion is 0; the
    /// app warns and stops reading there), kept whole and written back.
    pub truncated_tail: Vec<u8>,
}

impl File {
    pub fn version(&self) -> Option<u32> {
        std::str::from_utf8(&self.version_field)
            .ok()?
            .trim_end_matches(' ')
            .parse()
            .ok()
    }

    pub fn read(b: &[u8]) -> Result<File> {
        ensure!(b.len() >= 43 && &b[..32] == MAGIC, "not a lines file");
        let version_field: [u8; 11] = b[32..43].try_into()?;
        let digits = version_field
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        ensure!(digits > 0, "no version number");
        ensure!(
            version_field[digits..].iter().all(|&c| c == b' '),
            "Expected white space padding to complete the version number to 11 characters"
        );
        let file = File {
            version_field,
            blocks: Vec::new(),
            leftovers: Vec::new(),
            truncated_tail: Vec::new(),
        };
        ensure!(
            file.version() == Some(6),
            "lines file version {:?} (only 6 is read)",
            file.version()
        );
        // parseMandatoryHeader fails the whole load ("File missing uuidmap" is only a warning:
        // the first block is then the Conversion header).
        ensure!(
            mandatory_header(b).is_some(),
            "parseMandatoryHeader (FUN_140a02290) refuses the first blocks"
        );
        let header_at = if b.get(50) == Some(&tag::UUID2INDEX) { 1 } else { 0 };
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut p = 43;
        let mut blocks = Vec::new();
        let mut truncated_tail = Vec::new();
        while p < b.len() {
            ensure!(b.len() - p >= 8, "Unable to read header at {p}");
            let len = u32::from_le_bytes(b[p..p + 4].try_into()?) as usize;
            let (ext, min_version, version, tag) =
                (b[p + 4] as usize, b[p + 5], b[p + 6], b[p + 7]);
            let start = p + 8 + ext;
            ensure!(start <= b.len(), "Unable to read extra header at {p}");
            let extra_header = b[p + 8..start].to_vec();
            if b.len() - start < len {
                // FUN_140a02fb0: a cut payload ends the file quietly only when minVersion is 0.
                ensure!(
                    min_version == 0,
                    "Unable to read payload for block with tag {tag} at position {p}"
                );
                truncated_tail = b[p..].to_vec();
                break;
            }
            let end = start + len;
            let body = Self::body(b, start, end, blocks.len(), header_at, tag, version, min_version, &log)
                .with_context(|| format!("block {} (tag {tag:#x}) at {p}", blocks.len()))?;
            blocks.push(Block {
                tag,
                version,
                min_version,
                extra_header,
                body,
            });
            p = end;
        }
        let leftovers = log.borrow().clone();
        Ok(File {
            blocks,
            leftovers,
            truncated_tail,
            ..file
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn body(
        b: &[u8],
        start: usize,
        end: usize,
        at: usize,
        header_at: usize,
        tag: u8,
        version: u8,
        min: u8,
        log: &Rc<RefCell<Vec<(usize, usize)>>>,
    ) -> Result<BlockBody> {
        let raw = || BlockBody::Raw(b[start..end].to_vec());
        let mut r = Rd::new(b, start, end, log.clone());
        // parseMandatoryHeader: the first block as the author table when it is one, then the
        // Conversion header (the first block itself when the table is missing).
        if at == 0 && header_at == 1 {
            return Ok(BlockBody::Authors(Authors::read(&mut r)?));
        }
        if at == header_at {
            return Ok(BlockBody::Conversion(Conversion::read(&mut r)?));
        }
        let s = supported_version(tag);
        if s < version && (s == 0 || s < min) {
            if min != 0 {
                bail!(
                    "Lines file is created with a higher version than supported ({s} < {min}) for tag {tag}"
                );
            }
            return Ok(raw());
        }
        Ok(match tag {
            tag::SCENE_TREE_MOVE => BlockBody::TreeMove(TreeMove::read(&mut r)?),
            tag::SCENE_TREE_NODE => BlockBody::TreeNode(TreeNode::read(&mut r)?),
            tag::GLYPH_ITEM
            | tag::GROUP_ITEM
            | tag::LINE_ITEM
            | tag::TOMBSTONE_ITEM
            | tag::IMAGE_ITEM => BlockBody::Item(Item::read(&mut r, version == 1)?),
            tag::ROOT_TEXT => BlockBody::RootText(RootText::read(&mut r)?),
            tag::PAGE_STATS => BlockBody::PageStats(PageStats::read(&mut r)?),
            tag::SCENE_INFO => BlockBody::SceneInfo(SceneInfo::read(&mut r)?),
            _ => raw(),
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.version_field);
        for bl in &self.blocks {
            let mut w = Wr::default();
            match &bl.body {
                BlockBody::Authors(x) => x.write(&mut w),
                BlockBody::Conversion(x) => x.write(&mut w),
                BlockBody::PageStats(x) => x.write(&mut w),
                BlockBody::SceneInfo(x) => x.write(&mut w),
                BlockBody::TreeMove(x) => x.write(&mut w),
                BlockBody::TreeNode(x) => x.write(&mut w),
                BlockBody::Item(x) => x.write(&mut w),
                BlockBody::RootText(x) => x.write(&mut w),
                BlockBody::Raw(x) => w.bytes(x),
            }
            out.extend_from_slice(&(w.v.len() as u32).to_le_bytes());
            out.extend_from_slice(&[
                bl.extra_header.len() as u8,
                bl.min_version,
                bl.version,
                bl.tag,
            ]);
            out.extend_from_slice(&bl.extra_header);
            out.extend_from_slice(&w.v);
        }
        out.extend_from_slice(&self.truncated_tail);
        out
    }

    pub fn authors(&self) -> impl Iterator<Item = &Author> {
        self.blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Authors(a) => Some(a.entries.iter()),
                _ => None,
            })
            .flatten()
    }

    pub fn items(&self) -> impl Iterator<Item = (&Block, &Item)> {
        self.blocks.iter().filter_map(|b| match &b.body {
            BlockBody::Item(i) => Some((b, i)),
            _ => None,
        })
    }
}

pub mod merge;
pub mod store;

#[cfg(test)]
mod tests;

/// An image item's value (kind 7, reader FUN_1409a1b20, docs/traces/images.md 1.2), read from
/// the bytes ItemValue::Raw keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageValue {
    /// Field 1, the LWW UUID: the SceneImagesTable key, its 16 bytes as stored.
    pub key: [u8; 16],
    /// Field 3: vertices of x, y (scene units), u, v.
    pub verts: Vec<[f32; 4]>,
    /// Field 4: triangle indices.
    pub indices: Vec<u32>,
}

impl ImageValue {
    pub fn read(bytes: &[u8]) -> Result<ImageValue> {
        let mut r = Rd::new(bytes, 0, bytes.len(), Default::default());
        let mut lww = r.sub(1)?.context("image value has no key")?;
        Id::read(&mut lww, 1)?;
        let mut k = lww.sub(2)?.context("image key has no value")?;
        let key: [u8; 16] = k.take(16)?.try_into()?;
        Id::read(&mut r, 2)?;
        let mut v = r.sub(3)?.context("image value has no vertices")?;
        let n = v.varint()? as usize;
        // FUN_1409a94b0: whole 16-byte vertices only.
        ensure!(n % 4 == 0, "Parsing verticies failed");
        let mut verts = Vec::with_capacity(n / 4);
        for _ in 0..n / 4 {
            verts.push([v.f32()?, v.f32()?, v.f32()?, v.f32()?]);
        }
        let mut ix = r.sub(4)?.context("image value has no indices")?;
        let n = ix.varint()? as usize;
        let indices = (0..n).map(|_| ix.u32()).collect::<Result<_>>()?;
        Ok(ImageValue { key, verts, indices })
    }

    /// The writer's form (FUN_1409a9720): field 1 at `ts`, field 2 `change`, the vertices and
    /// the fixed index list. For tests and for placing images.
    pub fn write(&self, ts: Id, change: Id) -> Vec<u8> {
        self.write_moved(ts, change, None)
    }

    /// The value writer FUN_1409a52d0: fields 1 to 4 as `write`, then field 5, the move ID
    /// (+0x20), only when it is not zero (its 48-bit counter, as for line field 7).
    pub fn write_moved(&self, ts: Id, change: Id, move_id: Option<Id>) -> Vec<u8> {
        let mut w = self.write_fields(ts, change);
        if let Some(m) = move_id.filter(|m| m.counter & 0xffff_ffff_ffff != 0) {
            m.write(&mut w, 5);
        }
        w.v
    }

    fn write_fields(&self, ts: Id, change: Id) -> Wr {
        let mut w = Wr::default();
        w.sub(1, |w| {
            ts.write(w, 1);
            w.sub(2, |w| w.bytes(&self.key));
        });
        change.write(&mut w, 2);
        w.sub(3, |w| {
            w.varint(self.verts.len() as u64 * 4);
            for v in &self.verts {
                v.iter().for_each(|x| w.f32(*x));
            }
        });
        w.sub(4, |w| {
            w.varint(self.indices.len() as u64);
            self.indices.iter().for_each(|x| w.u32(*x));
        });
        w
    }
}

/// An image value's field 1, the LWW key: its change ID and the 16 key bytes.
pub fn image_key(bytes: &[u8]) -> Result<(Id, [u8; 16])> {
    let mut r = Rd::new(bytes, 0, bytes.len(), Default::default());
    let mut lww = r.sub(1)?.context("image value has no key")?;
    let ts = Id::read(&mut lww, 1)?.unwrap_or_default();
    let mut k = lww.sub(2)?.context("image key has no value")?;
    Ok((ts, k.take(16)?.try_into()?))
}

/// An image value's IDs (reader FUN_1409a1b20): field 1's change ID (+0x58), field 2 (+0xd0)
/// and field 5, the move ID (+0x20), when present.
pub fn image_ids(bytes: &[u8]) -> Result<(Id, Id, Option<Id>)> {
    let mut r = Rd::new(bytes, 0, bytes.len(), Default::default());
    let mut lww = r.sub(1)?.context("image value has no key")?;
    let ts = Id::read(&mut lww, 1)?.unwrap_or_default();
    let change = Id::read(&mut r, 2)?.unwrap_or_default();
    r.sub(3)?.context("image value has no vertices")?;
    r.sub(4)?.context("image value has no indices")?;
    let mv = Id::read(&mut r, 5)?;
    Ok((ts, change, mv))
}

/// The table's body with one entry added (FUN_140a277d0), or a new table holding only it. The
/// entries already there keep their bytes. The entry is written as the table writer
/// FUN_1409ec960 writes every entry: the key, field 1 the name LWW at change ID `ts`, and field 2
/// the rect LWW (FUN_1409fa190), always present, with the optional rect absent: its timestamp
/// then a sub-block holding the optional's flag 0 (`2c .. 1f <rect_ts> 2c 02000000 1100`).
/// persist (FUN_14094c420) zeroes the whole rect LWW, so a placed or pasted picture's entry has
/// `rect_ts` 0:0 (`1f 00 00`); SceneInlineImageInsertAction (FUN_140a46990) gives it a tick.
/// Inferred: the new entry goes last; the app keeps the table in a hash map, whose write order
/// was not traced.
pub fn images_table_add(body: Option<&[u8]>, key: [u8; 16], name: &str, ts: Id, rect_ts: Id) -> Result<Vec<u8>> {
    let (mut entries, mut inner_rest, mut outer_rest) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(body) = body {
        let mut r = Rd::new(body, 0, body.len(), Default::default());
        if let Some(mut t) = r.sub(1)? {
            let n = t.varint()?;
            for _ in 0..n {
                let start = t.p;
                t.sub(0)?.context("image table entry")?;
                entries.push(body[start..t.p].to_vec());
            }
            inner_rest = t.rest();
        }
        outer_rest = r.rest();
    }
    let mut w = Wr::default();
    w.sub(1, |w| {
        w.varint(entries.len() as u64 + 1);
        for e in &entries {
            w.bytes(e);
        }
        w.sub(0, |w| {
            w.bytes(&key);
            w.sub(1, |w| {
                ts.write(w, 1);
                w.sub(2, |w| Str { encoding: 1, bytes: name.as_bytes().to_vec() }.write_body(w));
            });
            images_table_rect(w, rect_ts);
        });
        w.bytes(&inner_rest);
    });
    w.bytes(&outer_rest);
    Ok(w.v)
}

/// A table entry's field 2 as FUN_1409fa190 writes it with the optional rect absent.
fn images_table_rect(w: &mut Wr, ts: Id) {
    w.sub(2, |w| {
        ts.write(w, 1);
        w.sub(2, |w| 0u8.write(w, 1));
    });
}

/// The table body with only the entries whose key `keep` accepts, each kept entry's bytes and
/// the trailing bytes as read (pruneImageTable's erase, FUN_140a30390).
pub fn images_table_retain(body: &[u8], keep: &dyn Fn(&[u8; 16]) -> bool) -> Result<Vec<u8>> {
    let mut r = Rd::new(body, 0, body.len(), Default::default());
    let Some(mut t) = r.sub(1)? else { return Ok(body.to_vec()) };
    let n = t.varint()?;
    let mut entries = Vec::new();
    for _ in 0..n {
        let start = t.p;
        let mut e = t.sub(0)?.context("image table entry")?;
        let key: [u8; 16] = e.take(16)?.try_into()?;
        if keep(&key) {
            entries.push(body[start..t.p].to_vec());
        }
    }
    if entries.len() as u64 == n {
        return Ok(body.to_vec());
    }
    let inner_rest = t.rest();
    let outer_rest = r.rest();
    let mut w = Wr::default();
    w.sub(1, |w| {
        w.varint(entries.len() as u64);
        for e in &entries {
            w.bytes(e);
        }
        w.bytes(&inner_rest);
    });
    w.bytes(&outer_rest);
    Ok(w.v)
}

/// One SceneImagesTable entry split into its two LWW fields: the key, field 1's timestamp and
/// the bytes after it (the name), field 2's timestamp and the bytes after it (the optional rect),
/// and any bytes past field 2.
struct TableEntry {
    key: [u8; 16],
    name_ts: Id,
    name: Vec<u8>,
    rect_ts: Id,
    rect: Vec<u8>,
    tail: Vec<u8>,
    raw: Vec<u8>,
}

impl TableEntry {
    fn read(t: &mut Rd) -> Result<TableEntry> {
        let start = t.p;
        let mut e = t.sub(0)?.context("image table entry")?;
        let key: [u8; 16] = e.take(16)?.try_into()?;
        let mut n = e.sub(1)?.context("image table entry has no name")?;
        let name_ts = Id::read(&mut n, 1)?.unwrap_or_default();
        let name = n.rest();
        let (rect_ts, rect) = match e.sub(2)? {
            Some(mut r) => (Id::read(&mut r, 1)?.unwrap_or_default(), r.rest()),
            None => (Id::default(), Vec::new()),
        };
        let tail = e.rest();
        Ok(TableEntry { key, name_ts, name, rect_ts, rect, tail, raw: t.b[start..t.p].to_vec() })
    }

    fn write(&self, w: &mut Wr) {
        w.sub(0, |w| {
            w.bytes(&self.key);
            w.sub(1, |w| {
                self.name_ts.write(w, 1);
                w.bytes(&self.name);
            });
            w.sub(2, |w| {
                self.rect_ts.write(w, 1);
                w.bytes(&self.rect);
            });
            w.bytes(&self.tail);
        });
    }
}

/// The scene's SceneImagesTable with a file's table read into it (FUN_140a79810 ->
/// FUN_140a28ac0 -> FUN_140a286a0): a key the scene lacks is added (after the scene's entries,
/// inferred: the app keeps a hash map whose write order was not traced); for a key it holds,
/// the name and the rect are each taken from the file's entry when its timestamp or value
/// differs and `older(theirs, ours)` (FUN_140a985b0) is false. No table yet: the file's
/// (FUN_140a271f0). `map` rewrites the file's author indexes into the scene's.
pub fn images_table_merge(ours: Option<&[u8]>, theirs: &[u8], map: &dyn Fn(&mut Id), older: &dyn Fn(Id, Id) -> bool) -> Result<Vec<u8>> {
    let entries = |body: &[u8]| -> Result<(Vec<TableEntry>, Vec<u8>, Vec<u8>)> {
        let mut r = Rd::new(body, 0, body.len(), Default::default());
        let Some(mut t) = r.sub(1)? else { return Ok((Vec::new(), Vec::new(), r.rest())) };
        let n = t.varint()?;
        let v = (0..n).map(|_| TableEntry::read(&mut t)).collect::<Result<Vec<_>>>()?;
        Ok((v, t.rest(), r.rest()))
    };
    let (mut theirs, t_inner, t_outer) = entries(theirs)?;
    for e in &mut theirs {
        map(&mut e.name_ts);
        map(&mut e.rect_ts);
    }
    let (mut mine, inner, outer) = match ours {
        Some(b) => entries(b)?,
        None => (Vec::new(), t_inner, t_outer),
    };
    let mut changed = vec![false; mine.len()];
    for t in theirs {
        match mine.iter().position(|m| m.key == t.key) {
            None => {
                mine.push(t);
                changed.push(true);
            }
            Some(i) => {
                let m = &mut mine[i];
                if (m.name_ts != t.name_ts || m.name != t.name) && !older(t.name_ts, m.name_ts) {
                    (m.name_ts, m.name) = (t.name_ts, t.name);
                    changed[i] = true;
                }
                if (m.rect_ts != t.rect_ts || m.rect != t.rect) && !older(t.rect_ts, m.rect_ts) {
                    (m.rect_ts, m.rect) = (t.rect_ts, t.rect);
                    changed[i] = true;
                }
            }
        }
    }
    let mut w = Wr::default();
    w.sub(1, |w| {
        w.varint(mine.len() as u64);
        for (e, c) in mine.iter().zip(&changed) {
            if *c {
                e.write(w);
            } else {
                w.bytes(&e.raw);
            }
        }
        w.bytes(&inner);
    });
    w.bytes(&outer);
    Ok(w.v)
}

/// SceneImagesTable (tag 0x0e, FUN_1409f03e0) from a block body kept raw: each key and its
/// resource file name (field 1 of the entry, an LWW string).
pub fn images_table(body: &[u8]) -> Result<Vec<([u8; 16], String)>> {
    let mut r = Rd::new(body, 0, body.len(), Default::default());
    let Some(mut t) = r.sub(1)? else { return Ok(Vec::new()) };
    let n = t.varint()?;
    let mut out = Vec::new();
    for _ in 0..n {
        let mut e = t.sub(0)?.context("image table entry")?;
        let key: [u8; 16] = e.take(16)?.try_into()?;
        let mut l = e.sub(1)?.context("image table entry has no name")?;
        Id::read(&mut l, 1)?;
        let mut s = l.sub(2)?.context("image name has no value")?;
        let name = Str::read_body(&mut s)?.text();
        out.push((key, name));
    }
    Ok(out)
}

/// The table's block body (version 3) for the given entries, each with its rect LWW at 0:0 and
/// no rect, as persist (FUN_14094c420) enters them.
pub fn write_images_table(entries: &[([u8; 16], String)], ts: Id) -> Vec<u8> {
    let mut w = Wr::default();
    w.sub(1, |w| {
        w.varint(entries.len() as u64);
        for (k, name) in entries {
            w.sub(0, |w| {
                w.bytes(k);
                w.sub(1, |w| {
                    ts.write(w, 1);
                    w.sub(2, |w| Str { encoding: 1, bytes: name.as_bytes().to_vec() }.write_body(w));
                });
                images_table_rect(w, Id::default());
            });
        }
    });
    w.v
}
