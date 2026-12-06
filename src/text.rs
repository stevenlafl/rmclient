//! A page's root text (the typed text), laid out the way the app's QTextDocument does: for
//! character positions, which place anchored groups (docs/traces/anchors.md sections 3 and 5),
//! and for drawing it (docs/traces/root-text.md).
//!
//! The fonts are the app's own (reMarkable Sans and Serif Small). They are not part of this
//! repo: they are read at run time from the app's resources (resources_dir: RMCLIENT_APP_RESOURCES,
//! a checkout's extracted/, or what the first start unpacked from reMarkable's installer,
//! appres). Without them there is no layout, and anchored ink draws unshifted.

use crate::crdt::{self, Entry};
use crate::lines::{self, Id};
use harfrust::{Buffer, Direction, Font, ShapeOptions, ShaperFont, shape};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tiny_skia::Pixmap;

/// QTextDocument's default documentMargin; the app never sets it.
const MARGIN: f64 = 4.0;

pub struct Face {
    font: Font,
    upem: f64,
    ascent: f64,
    descent: f64,
    gap: f64,
}

impl Face {
    fn load(path: &Path) -> Option<Face> {
        let bytes = std::fs::read(path).ok()?;
        let font = Font::new(harfrust::font::Blob::from(bytes), 0)?;
        let m = font.metrics();
        let upem = f64::from(m.units_per_em);
        let line = if m.use_typo_metrics { m.typo_line.or(m.hhea_line) } else { m.hhea_line.or(m.typo_line) }?;
        Some(Face {
            upem,
            ascent: f64::from(line.ascender.to_f32()),
            descent: -f64::from(line.descender.to_f32()),
            gap: f64::from(line.line_gap.to_f32()),
            font,
        })
    }

    fn ascent(&self, px: f64) -> f64 {
        self.ascent * px / self.upem
    }

    /// QFontMetricsF::height(): ascent + descent.
    fn height(&self, px: f64) -> f64 {
        (self.ascent + self.descent) * px / self.upem
    }

    fn leading(&self, px: f64) -> f64 {
        self.gap * px / self.upem
    }

    /// Advance of each UTF-16 unit of `s` after shaping (kerning included); a cluster's
    /// advance goes to its first unit.
    fn advances(&self, s: &[u16], px: f64) -> Vec<f64> {
        let text = String::from_utf16_lossy(s);
        // Byte offset of each UTF-16 unit, to map clusters back.
        let mut unit_of_byte = vec![0usize; text.len() + 1];
        let (mut b, mut u) = (0, 0);
        for c in text.chars() {
            for k in 0..c.len_utf8() {
                unit_of_byte[b + k] = u;
            }
            b += c.len_utf8();
            u += c.len_utf16();
        }
        let mut out = vec![0.0; s.len()];
        if text.is_empty() {
            return out;
        }
        let mut buf = Buffer::new();
        buf.push_str(&text);
        buf.set_direction(Direction::LeftToRight);
        buf.guess_segment_properties();
        if shape(&ShaperFont::new(&self.font), &mut buf, ShapeOptions::new()).is_err() {
            return out;
        }
        let k = px / self.upem;
        for (i, p) in buf.glyph_infos().iter().zip(buf.glyph_positions()) {
            if let Some(&u) = unit_of_byte.get(i.cluster as usize) {
                out[u] += f64::from(p.x_advance) * k;
            }
        }
        out
    }
}

/// The app's fonts are on this machine.
pub struct Fonts;

/// The app's fonts, checked once. None when they are not on this machine.
pub fn fonts() -> Option<&'static Fonts> {
    static F: OnceLock<Option<Fonts>> = OnceLock::new();
    F.get_or_init(|| {
        let dir = resources_dir()?;
        for f in ["reMarkableSans-Regular.ttf", "reMarkableSans-Medium.ttf", "reMarkableSerifSmall-Regular.ttf"] {
            PaintFont::get(f)?;
        }
        log::info!("text layout fonts from {}", dir.display());
        Some(Fonts)
    })
    .as_ref()
}

/// A font file of the app's for drawing: shaping (harfrust) and outlines (ab_glyph) from the
/// same bytes, so glyph ids agree.
pub struct PaintFont {
    face: Face,
    outlines: ab_glyph::FontVec,
}

/// One shaped glyph: id, pen x and y offset from the run start, and its shaped advance, in
/// pixels.
pub struct Glyph {
    pub id: u16,
    pub x: f64,
    pub y: f64,
    pub adv: f64,
}

impl PaintFont {
    /// The app's resource font `file` (e.g. "reMarkableSans-Bold.ttf"), loaded once.
    pub fn get(file: &str) -> Option<&'static PaintFont> {
        static CACHE: OnceLock<std::sync::Mutex<HashMap<String, Option<&'static PaintFont>>>> = OnceLock::new();
        let mut m = CACHE.get_or_init(Default::default).lock().unwrap();
        *m.entry(file.to_owned()).or_insert_with(|| {
            let path = resources_dir()?.join(file);
            let face = Face::load(&path)?;
            let outlines = ab_glyph::FontVec::try_from_vec(std::fs::read(&path).ok()?).ok()?;
            Some(Box::leak(Box::new(PaintFont { face, outlines })))
        })
    }

    /// Shapes `s` at pixel size `px` (left to right, kerning on).
    pub fn shape(&self, s: &str, px: f64) -> Vec<Glyph> {
        let mut buf = Buffer::new();
        buf.push_str(s);
        buf.set_direction(Direction::LeftToRight);
        buf.guess_segment_properties();
        if shape(&ShaperFont::new(&self.face.font), &mut buf, ShapeOptions::new()).is_err() {
            return Vec::new();
        }
        let k = px / self.face.upem;
        let mut x = 0.0;
        let mut out = Vec::new();
        for (i, p) in buf.glyph_infos().iter().zip(buf.glyph_positions()) {
            out.push(Glyph { id: i.glyph_id as u16, x: x + f64::from(p.x_offset) * k, y: -f64::from(p.y_offset) * k, adv: f64::from(p.x_advance) * k });
            x += f64::from(p.x_advance) * k;
        }
        out
    }

    /// The glyph's ink extent in x (min, max) at pixel size `px`, None for a blank glyph.
    pub fn bounds(&self, id: u16, px: f64) -> Option<(f64, f64)> {
        use ab_glyph::Font as _;
        let b = self.outlines.outline(ab_glyph::GlyphId(id))?.bounds;
        let k = px / self.face.upem;
        Some((f64::from(b.min.x) * k, f64::from(b.max.x) * k))
    }

    /// QFontMetrics::boundingRect(s).width(): qRound(advances - the first inked glyph's left
    /// bearing - the last glyph's right bearing) (root-text.md 3.3).
    pub fn bounding_width(&self, s: &str, px: f64) -> i32 {
        let g = self.shape(s, px);
        let total: f64 = g.iter().map(|g| g.adv).sum();
        let lb = g.iter().find_map(|g| self.bounds(g.id, px).filter(|b| b.1 > b.0).map(|b| b.0)).unwrap_or(0.0);
        let rb = g.last().map_or(0.0, |l| self.bounds(l.id, px).map_or(0.0, |b| self.advance(l.id, px) - b.1));
        (total - lb - rb).round() as i32
    }

    /// The glyph's nominal advance at pixel size `px` (hmtx).
    pub fn advance(&self, id: u16, px: f64) -> f64 {
        use ab_glyph::Font as _;
        f64::from(self.outlines.h_advance_unscaled(ab_glyph::GlyphId(id))) * px / self.face.upem
    }

    /// The glyph's outline at pixel size `px`, y down, origin on the baseline: a list of
    /// contours' segments (line or quadratic or cubic, as the font stores them).
    pub fn outline(&self, id: u16, px: f64) -> Vec<ab_glyph::OutlineCurve> {
        use ab_glyph::Font as _;
        let k = (px / self.face.upem) as f32;
        let scale = |p: ab_glyph::Point| ab_glyph::point(p.x * k, -p.y * k);
        self.outlines
            .outline(ab_glyph::GlyphId(id))
            .map(|o| {
                o.curves
                    .into_iter()
                    .map(|c| match c {
                        ab_glyph::OutlineCurve::Line(a, b) => ab_glyph::OutlineCurve::Line(scale(a), scale(b)),
                        ab_glyph::OutlineCurve::Quad(a, b, c) => ab_glyph::OutlineCurve::Quad(scale(a), scale(b), scale(c)),
                        ab_glyph::OutlineCurve::Cubic(a, b, c, d) => ab_glyph::OutlineCurve::Cubic(scale(a), scale(b), scale(c), scale(d)),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The app's resources, in order: RMCLIENT_APP_RESOURCES; the newest extracted/<version>/qrc
/// of this checkout; the copy the first start unpacked from reMarkable's installer
/// (appres::installed, `<data base>/rmclient/app-resources/<version>/qrc`).
pub(crate) fn resources_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("RMCLIENT_APP_RESOURCES") {
        return Some(d.into());
    }
    let ex = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted");
    let mut v: Vec<PathBuf> = std::fs::read_dir(ex).into_iter().flatten().flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
    v.sort_by_key(|p| {
        let ver = p.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ver.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>()
    });
    let d = v.pop().or_else(crate::appres::installed);
    if d.is_none() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| log::info!("no app resources (rmclient downloads them on start; RMCLIENT_APP_RESOURCES or scripts/extract.sh in a checkout): typed text is not laid out"));
    }
    d
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum LineHeight {
    /// LineDistanceHeight with this distance (h = the plain font's height).
    Distance(f64),
    Single,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Family {
    Sans,
    Serif,
}

/// A list paragraph's props (document-open.md 9): kind 0 bullet, 1 checkbox, 2 numbered; the
/// indent level; the checked state.
#[derive(Clone, Copy, PartialEq, Debug)]
struct List {
    kind: u8,
    level: u8,
    state: u8,
}

impl List {
    fn of(props: u32) -> List {
        List { kind: ((props >> 4) & 0xf) as u8, level: (props & 0xf) as u8, state: ((props >> 8) & 7) as u8 }
    }

    /// Checkbox state 1 or 3 is checked (root-text.md 3.1).
    fn checked(&self) -> bool {
        self.kind == 1 && (self.state == 1 || self.state == 3)
    }
}

#[derive(Clone, Copy, Debug)]
struct Style {
    family: Family,
    /// The block char format's weight: 300, 400 or 500.
    weight: u16,
    px: f64,
    top: f64,
    line: LineHeight,
    list: Option<List>,
    /// BlockIndent: 48 px per step (root-text.md 3.2).
    indent: u8,
}

/// A paragraph format value (FUN_140917460): with field 2 = 0 the field 1 byte is an older
/// paragraph code (FUN_140a92600); otherwise the style is (kind = field 2, props = field 3) and
/// field 1 is ignored (root-text.md 2.3).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Para {
    Old(u8),
    New { kind: u8, props: u32 },
}

/// U+FFFC, the one character of a format -1 item (FUN_140940440): an inline object.
const OBJECT: u16 = 0xfffc;

/// FUN_140a92600's list props for old codes 4 to 11: indent | kind << 4 | state << 8.
fn old_list(code: u8) -> u32 {
    match code {
        4 => 0,
        5 => 1,
        6 => 1 << 4,
        7 => 1 << 4 | 1 << 8,
        8 => 1 | 1 << 4,
        9 => 1 | 1 << 4 | 1 << 8,
        10 => 2 << 4,
        _ => 1 | 2 << 4,
    }
}

/// The paragraph style table (FUN_140a3c480, anchors.md 5, root-text.md 3).
/// FUN_140930fd0 for the Paragraph button's style (FUN_1408b6140): the style table's line
/// metric for it (FUN_140a3cc30, kind 2 level 0 -> +0x20, which FUN_140a3c480 sets to
/// FUN_140a3bfd0 on the bare format: QFontMetricsF::height of Sans 32 px) plus the block
/// format's LineHeight (0.2 h), top margin (32 x 0.75 = 24) and bottom margin (0). None
/// without the app's fonts.
pub fn paragraph_pitch() -> Option<f64> {
    fonts()?;
    let h = PaintFont::get("reMarkableSans-Regular.ttf")?.face.height(32.0);
    let st = style(None, h);
    let LineHeight::Distance(d) = st.line else { return None };
    Some(h + d + st.top)
}

fn style(p: Option<Para>, h_plain: f64) -> Style {
    let plain = Style { family: Family::Sans, weight: 400, px: 32.0, top: 24.0, line: LineHeight::Distance(0.2 * h_plain), list: None, indent: 0 };
    let text = |level: u8| match level {
        1 => Style { family: Family::Serif, weight: 300, px: 64.0, top: 88.0, line: LineHeight::Single, ..plain },
        2 => Style { weight: 500, px: 36.0, top: 40.0, line: LineHeight::Single, ..plain },
        3 => Style { family: Family::Serif, px: 46.0, top: 56.0, line: LineHeight::Single, ..plain },
        _ => plain,
    };
    let list = |props: u32| Style { list: Some(List::of(props)), indent: (props & 0xf) as u8 + 1, ..plain };
    let image = Style { line: LineHeight::Distance(20.0), ..plain };
    match p {
        Some(Para::Old(2)) => text(1),
        Some(Para::Old(3)) => text(2),
        Some(Para::Old(c @ 4..=11)) => list(old_list(c)),
        Some(Para::Old(12)) => image,
        // Kind 2's level is props byte 0 (FUN_1408b5b40).
        Some(Para::New { kind: 2, props }) => Style { indent: ((props >> 8) & 0xf) as u8, ..text(props as u8) },
        // Only list kinds 0 to 2 are lists (FUN_1408b5e30); any other kind 3 is plain.
        Some(Para::New { kind: 3, props }) if (props >> 4) & 0xf <= 2 => list(props),
        Some(Para::New { kind: 4, .. }) => image,
        _ => plain,
    }
}

/// The registered face Qt's bestStyle picks for a run (root-text.md 2.4): bold is 700, or 800
/// in the Sans 36 heading (weight 500); italic has no Light or Medium face, so it falls back to
/// RegularItalic; Serif Small has no 300 face.
fn face_file(st: &Style, bold: bool, italic: bool) -> &'static str {
    match (st.family, bold, italic) {
        (Family::Sans, false, false) if st.weight == 500 => "reMarkableSans-Medium.ttf",
        (Family::Sans, false, false) => "reMarkableSans-Regular.ttf",
        (Family::Sans, true, false) if st.weight == 500 => "reMarkableSans-ExtraBold.ttf",
        (Family::Sans, true, false) => "reMarkableSans-Bold.ttf",
        (Family::Sans, false, true) => "reMarkableSans-RegularItalic.ttf",
        (Family::Sans, true, true) if st.weight == 500 => "reMarkableSans-ExtraBoldItalic.ttf",
        (Family::Sans, true, true) => "reMarkableSans-BoldItalic.ttf",
        (Family::Serif, false, false) => "reMarkableSerifSmall-Regular.ttf",
        (Family::Serif, true, false) => "reMarkableSerifSmall-Bold.ttf",
        (Family::Serif, false, true) => "reMarkableSerifSmall-RegularItalic.ttf",
        (Family::Serif, true, true) => "reMarkableSerifSmall-BoldItalic.ttf",
    }
}

/// setCursorPosition's overscroll modes, FUN_14093a750's last argument (docs/app/document.md):
/// OverscrollNotAllowed, OverscrollAllowed (the content rect decides), OverscrollAlwaysAllowed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Overscroll {
    Not,
    Allowed,
    Always,
}

/// The text in document order: UTF-16 units with the ID of each, and where each known ID sits.
pub struct Doc {
    units: Vec<u16>,
    /// Each unit's (bold, italic): the FormatState counts above 0 (root-text.md 2.2).
    fmt: Vec<(bool, bool)>,
    /// ID to its visual index (deleted IDs: the count of live units before their run).
    pos: HashMap<Id, usize>,
    /// Each live unit's own ID.
    ids: Vec<Id>,
    /// Block starts (index of the first unit) and each block's paragraph format.
    blocks: Vec<(usize, Option<Para>)>,
    pub text_pos: (f64, f64),
    pub width: f64,
    pub text_width: f64,
    /// Each live inline object's unit index and its SceneImagesTable key, as stored (the
    /// format -1 item's string through QUuid, `inline_key`).
    keys: HashMap<usize, [u8; 16]>,
    /// The pictures of the objects that loaded (FUN_140a3de80 added a resource and applied the
    /// image format); any other object is a zero-size inline object (images.md 4).
    pics: HashMap<usize, Arc<Pixmap>>,
}

/// The table key a format -1 item's string names: QUuid(QAnyStringView) (Qt 6.10
/// uuidFromString, _q_uuidFromHex) reads at most 38 characters, an optional `{`, then
/// 8-4-4-4-12 hex digits with dashes and ignores the rest; anything else is the null UUID. The
/// table holds the key in stored order, the canonical bytes reversed (lines-format.md, byte
/// order), so the result is reversed to match it.
pub fn inline_key(s: &str) -> [u8; 16] {
    // QChar::toLatin1: anything above 0xff becomes 0, which no test below passes.
    let b: Vec<u8> = s.encode_utf16().take(38).map(|u| if u > 0xff { 0 } else { u as u8 }).collect();
    let mut at = usize::from(b.first() == Some(&b'{'));
    let mut out = Vec::with_capacity(16);
    for (i, n) in [4, 2, 2, 2, 6].into_iter().enumerate() {
        if i > 0 {
            if b.get(at) != Some(&b'-') {
                return [0; 16];
            }
            at += 1;
        }
        for _ in 0..n {
            let digit = |k: usize| b.get(k).and_then(|&c| (c as char).to_digit(16));
            let (Some(hi), Some(lo)) = (digit(at), digit(at + 1)) else { return [0; 16] };
            out.push((hi * 16 + lo) as u8);
            at += 2;
        }
    }
    let mut k = [0u8; 16];
    k.copy_from_slice(&out);
    k.reverse();
    k
}

struct LineL {
    /// Block-relative unit range.
    ls: usize,
    le: usize,
    /// Left edge and top in text coordinates (origin at the text item's origin).
    x: f64,
    top: f64,
    ascent: f64,
    /// The line's height (its pitch to the next line of the block).
    /// One line's height without the paragraph's extra distance (search's per-character rects).
    step: f64,
    h: f64,
}

struct BlockL {
    start: usize,
    st: Style,
    adv: Vec<f64>,
    /// Block-relative runs of one face.
    runs: Vec<(usize, usize, &'static str)>,
    lines: Vec<LineL>,
    /// The numbered list item's userState (FUN_140943ca0), else -1.
    number: i32,
    /// The block font's ascent (the strike-out sits a third of it above the baseline).
    font_ascent: f64,
}

/// The root text laid out as QTextDocumentLayout does (anchors.md 5, root-text.md 3).
pub struct Layout {
    blocks: Vec<BlockL>,
    /// The document's height: the last line's bottom plus documentMargin.
    pub height: f64,
}

impl Layout {
    /// QTextDocument::lineCount: the laid-out lines of every block.
    pub fn line_count(&self) -> usize {
        self.blocks.iter().map(|b| b.lines.len()).sum()
    }
}

/// Doc::find over any UTF-16 text.
pub fn find_in(units: &[u16], term: &str) -> Vec<usize> {
    let fold = |c: char| {
        let mut l = c.to_lowercase();
        match (l.next(), l.next()) {
            (Some(x), None) => x,
            _ => c,
        }
    };
    // The text's code points with their UTF-16 positions.
    let mut text: Vec<(usize, char)> = Vec::new();
    let mut at = 0;
    for c in char::decode_utf16(units.iter().copied()) {
        let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        text.push((at, fold(c)));
        at += c.len_utf16();
    }
    let needle: Vec<char> = term.chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    (0..text.len())
        .filter(|&i| text.len() - i >= needle.len() && text[i..i + needle.len()].iter().map(|p| p.1).eq(needle.iter().copied()))
        .map(|i| text[i].0)
        .collect()
}

/// The load-time marker check FUN_140aab3c0 (end of FUN_140917ea0, before the replay): over
/// the live markers in text order, a start (1, 3, 5) enters its style's set and an end (2, 4, 6)
/// takes ID - 1 (same author, counter - 1) out of it. An end with no such start, and a start
/// left in a set, are unmatched ("Format markers mismatch:") and tombstoned in memory
/// (FUN_14093d670), so they format nothing.
fn unmatched_markers(segs: &[crdt::Seg], entries: &[Entry], code: &dyn Fn(usize) -> i32) -> std::collections::HashSet<Id> {
    let mut open: [std::collections::HashSet<Id>; 3] = Default::default();
    let mut bad = std::collections::HashSet::new();
    for s in segs {
        let e = entries[s.entry];
        let c = code(s.entry);
        if e.deleted || !(1..=6).contains(&c) {
            continue;
        }
        let id = Id { author: e.id.author, counter: e.id.counter + s.off };
        let style = ((c - 1) / 2) as usize;
        if c % 2 == 1 {
            open[style].insert(id);
        } else if id.counter == 0 || !open[style].remove(&Id { author: id.author, counter: id.counter - 1 }) {
            bad.insert(id);
        }
    }
    for set in open {
        bad.extend(set);
    }
    if !bad.is_empty() {
        log::warn!("Format markers mismatch: {} unmatched", bad.len());
    }
    bad
}

/// The paragraph format map's list order (an MSVC unordered_map at doc +0x228; constructor
/// FUN_140923dc0, try_emplace FUN_140901cc0, rehash FUN_14092b5e0, rebucket FUN_14092ab60):
/// FNV-1a over the key's 8 bytes (author << 48 | counter, little endian), 8 buckets, max load
/// factor 1. A key already present keeps its first entry. A new key goes at the list's end when
/// its bucket is empty, else just before the bucket's first node. Before linking, when
/// size + 1 exceeds the bucket count, the table grows (x8 while under 512 buckets if that is
/// enough, else to the need, a power of two) and is rebucketed by walking the list: a node whose
/// bucket is empty stays, any other moves before that bucket's first node. Returns the indexes
/// of the entries kept, in list order.
pub fn format_map_order(keys: &[Id]) -> Vec<usize> {
    let hash = |id: Id| {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in ((u64::from(id.author) << 48) | id.counter).to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    };
    let mut list: Vec<usize> = Vec::new();
    let mut buckets: Vec<Option<usize>> = vec![None; 8];
    let mut seen = std::collections::HashSet::new();
    let link = |list: &mut Vec<usize>, buckets: &mut Vec<Option<usize>>, node: usize| {
        let b = (hash(keys[node]) & (buckets.len() as u64 - 1)) as usize;
        match buckets[b] {
            None => {
                list.push(node);
                buckets[b] = Some(node);
            }
            Some(lo) => {
                let at = list.iter().position(|&n| n == lo).unwrap();
                list.insert(at, node);
                buckets[b] = Some(node);
            }
        }
    };
    for (i, &k) in keys.iter().enumerate() {
        if !seen.insert(k) {
            continue;
        }
        let need = list.len() + 1;
        if need > buckets.len() {
            let n = buckets.len();
            let grown = if n < 512 && n * 8 >= need { n * 8 } else { need.max(8) };
            buckets = vec![None; grown.next_power_of_two()];
            for node in std::mem::take(&mut list) {
                link(&mut list, &mut buckets, node);
            }
        }
        link(&mut list, &mut buckets, i);
    }
    list
}

impl Doc {
    pub fn from_root(rt: &lines::RootText, uuid: &dyn Fn(u16) -> [u8; 16]) -> Doc {
        let items: Vec<&lines::TextItem> = rt.text.as_ref().and_then(|t| t.items.as_ref()).map(|i| i.items.iter().collect()).unwrap_or_default();
        let units_of = |it: &lines::TextItem| -> Vec<u16> {
            it.value.as_ref().map(|v| v.text.text().encode_utf16().collect()).unwrap_or_default()
        };
        // An item's format code (value field 2, FUN_140917c70): 0 a string, -1 one inline
        // object, anything else a marker of one ID and no character (root-text.md 2.2).
        let code = |it: &lines::TextItem| it.value.as_ref().and_then(|v| v.format).unwrap_or(0) as i32;
        // Run lengths: deleted length if set, else the string length for code 0, else 1.
        let mut entries = Vec::new();
        let mut idx = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let Some(id) = it.id else { continue };
            let del = u64::from(it.deleted_length.unwrap_or(0));
            let len = if del > 0 { del } else if code(it) == 0 { units_of(it).len() as u64 } else { 1 };
            idx.push(i);
            entries.push(Entry { id, left: it.left.unwrap_or_default(), right: it.right.unwrap_or_default(), len, deleted: del > 0 });
        }
        // FUN_1409164b0 on an empty container: ascending by (counter, UUID) integrates, else
        // the file order is the text order.
        let ascending = entries.windows(2).all(|w| !crdt::less_sort(w[1].id, w[0].id, uuid));
        let segs = if ascending {
            crdt::integrate_all(&entries, uuid)
        } else {
            entries.iter().enumerate().map(|(i, e)| crdt::Seg { entry: i, off: 0, len: e.len }).collect()
        };
        let mut units = Vec::new();
        let mut fmt = Vec::new();
        let mut ids = Vec::new();
        let mut pos = HashMap::new();
        let mut obj_keys = HashMap::new();
        // FormatState (b, i, a) as nesting counts: codes 1/2 bold +/-, 3/4 italic +/-, 5/6
        // link (no visible effect in this build), FUN_140a9b2a0.
        let (mut bold, mut italic) = (0i32, 0i32);
        let unmatched = unmatched_markers(&segs, &entries, &|i| code(items[idx[i]]));
        for s in segs {
            let e = entries[s.entry];
            let it = items[idx[s.entry]];
            let c = code(it);
            let text = match c {
                0 => units_of(it),
                -1 => vec![OBJECT],
                _ => Vec::new(),
            };
            if !e.deleted && !unmatched.contains(&e.id) {
                match c {
                    1 => bold += 1,
                    2 => bold -= 1,
                    3 => italic += 1,
                    4 => italic -= 1,
                    _ => {}
                }
            }
            for k in s.off..s.off + s.len {
                let id = Id { author: e.id.author, counter: e.id.counter + k };
                // A marker or deleted ID sits at the live count before it (findVisualPositions
                // FUN_140aad2a0).
                if e.deleted || text.is_empty() {
                    pos.insert(id, units.len());
                } else if let Some(&u) = text.get(k as usize) {
                    pos.insert(id, units.len());
                    if c == -1 {
                        obj_keys.insert(units.len(), inline_key(&it.value.as_ref().map(|v| v.text.text()).unwrap_or_default()));
                    }
                    units.push(u);
                    fmt.push((bold > 0, italic > 0));
                    ids.push(id);
                }
            }
        }
        let mut blocks: Vec<(usize, Option<Para>)> = vec![(0, None)];
        for (i, &u) in units.iter().enumerate() {
            if u == u16::from(b'\n') {
                blocks.push((i + 1, None));
            }
        }
        // The load replay (FUN_140aac180, root-text.md 2.3): the reader keeps a key's first
        // entry (try_emplace), then each entry formats the block at position 0 for 0:0, else
        // at its key's visual index + 1, where an unknown key's index is -1. A position past
        // the end formats nothing; a later entry on the same block wins. The replay walks the
        // map's list, whose order format_map_order copies.
        let fmts = rt.text.as_ref().and_then(|t| t.formats.as_ref()).map(|f| f.entries.as_slice()).unwrap_or_default();
        let keys: Vec<Id> = fmts.iter().map(|e| e.char_id).collect();
        for e in format_map_order(&keys).into_iter().map(|i| &fmts[i]) {
            let Some(f) = &e.format else { continue };
            let p = match f.field2.unwrap_or(0) {
                0 => Para::Old(f.style.unwrap_or(0)),
                kind => Para::New { kind, props: f.field3.unwrap_or(0) },
            };
            let at = if e.char_id == Id::default() { 0 } else { pos.get(&e.char_id).map_or(0, |&i| i + 1) };
            if at <= units.len() {
                let b = blocks.partition_point(|&(s, _)| s <= at) - 1;
                blocks[b].1 = Some(p);
            }
        }
        let width = match rt.field5.as_ref().and_then(|f| f.value.as_ref()).and_then(|v| v.value) {
            Some(w) if w > 0.0 => f64::from(w),
            _ => f64::from(rt.width.unwrap_or(0.0).max(0.0)),
        };
        // Width 0: the scene's layout decides (`with_layout`); Narrow's 936 until it is set.
        let text_width = if width > 0.0 { width } else { 936.0 };
        let text_pos = rt.pos.as_ref().map(|p| (p.v[0], p.v[1])).unwrap_or((0.0, 0.0));
        Doc { units, fmt, pos, ids, blocks, text_pos, width, text_width, keys: obj_keys, pics: HashMap::new() }
    }

    /// The pictures behind the inline objects, as the load replay's image callback
    /// (FUN_140aac180 +0xb8 -> FUN_140938d10 -> FUN_140a3de80) fetches them: the table entry
    /// for the key ("Image description not found" without one), then the shared loader. An
    /// object whose picture does not come back stays a zero-size object.
    pub fn with_pictures(mut self, get: &dyn Fn(&[u8; 16]) -> Option<Arc<Pixmap>>) -> Doc {
        self.pics = self.keys.iter().filter_map(|(&i, k)| get(k).map(|p| (i, p))).collect();
        self
    }

    /// The table keys of the live inline objects, in text order.
    pub fn image_keys(&self) -> Vec<[u8; 16]> {
        let mut v: Vec<(&usize, &[u8; 16])> = self.keys.iter().collect();
        v.sort();
        v.into_iter().map(|(_, k)| *k).collect()
    }

    /// An inline object's size (Qt 6.10 qtextimagehandler.cpp getSize): ImageWidth is the
    /// document's textWidth (FUN_140a3de80, updateFixedSizeImages FUN_140a3e170), no height or
    /// maximum width is set, so width = qRound(textWidth), height = qRound(width * picture
    /// height / picture width). No DPI factor: the layout has no paint device (images.md 4).
    fn object_size(&self, i: usize) -> Option<(f64, f64)> {
        let p = self.pics.get(&i)?;
        let w = self.text_width.round();
        Some((w, (w * f64::from(p.height()) / f64::from(p.width())).round()))
    }

    /// FUN_140972cf0: 0xfffffffffffe is -1, 0xffffffffffff the length, else the ID's index.
    pub fn index_of(&self, id: Id) -> Option<i64> {
        match id.counter {
            0xfffffffffffe => Some(-1),
            0xffffffffffff => Some(self.units.len() as i64),
            _ => self.pos.get(&id).map(|&p| p as i64),
        }
    }

    /// FUN_140972ed0: the anchor ID for index `i`: -1 is 0xfffffffffffe, the length
    /// 0xffffffffffff, else the ID of the live character there (FUN_140aaca90).
    pub fn id_at(&self, i: i64) -> Id {
        if i < 0 {
            Id { author: 0, counter: 0xfffffffffffe }
        } else if i as usize >= self.units.len() {
            Id { author: 0, counter: 0xffffffffffff }
        } else {
            self.ids[i as usize]
        }
    }

    pub fn has(&self, id: Id) -> bool {
        self.index_of(id).is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// The text's length in UTF-16 units.
    pub fn char_count(&self) -> usize {
        self.units.len()
    }

    /// QTextDocument::blockCount: the paragraphs, the empty one after a final "\n" included.
    pub fn paragraph_count(&self) -> usize {
        self.blocks.len()
    }

    /// The root text's textWidth by the scene's layout (`scene_layout`), FUN_140942c90
    /// (0x140942ca2-0x140942d25; anchors.md 5): Reflow (3) takes +0x508, the worker's 936;
    /// otherwise the width when it is not 0; at width 0, Narrow (0) takes QSize(1404,
    /// 1872).height() * 0.5 = 936 and Wide (2) 1152.
    pub fn with_layout(mut self, layout: i32) -> Doc {
        match layout {
            3 => self.text_width = 936.0,
            _ if self.width != 0.0 => {}
            0 => self.text_width = 936.0,
            2 => self.text_width = 1152.0,
            // Any other layout leaves textWidth 0 (setTextWidth(0)): Qt keeps wrapping, the
            // root frame's contents width goes to 0 less the margins and QTextLine::
            // setLineWidth bounds it at 0 (qtextlayout.cpp:1616), so every line takes one
            // break unit, a character when no word boundary comes first
            // (WrapAtWordBoundaryOrAnywhere), as wrap_lines does at width 0.
            _ => self.text_width = 0.0,
        }
        self
    }

    /// The text origin in scene units (FUN_14093bb80's translate).
    fn origin(&self) -> (f64, f64) {
        (self.text_pos.0 + (self.width - self.text_width) * 0.5, self.text_pos.1)
    }

    /// Lays the text out; None without the app's fonts.
    pub fn layout(&self) -> Option<Layout> {
        fonts()?;
        let h_plain = PaintFont::get("reMarkableSans-Regular.ttf")?.face.height(32.0);
        let wrap = self.text_width - 2.0 * MARGIN;
        let mut y = MARGIN;
        let mut blocks: Vec<BlockL> = Vec::new();
        for (b, &(start, para)) in self.blocks.iter().enumerate() {
            let end = self.blocks.get(b + 1).map(|n| n.0 - 1).unwrap_or(self.units.len());
            let st = style(para, h_plain);
            if b > 0 {
                y += st.top;
            }
            let text = &self.units[start..end];
            let mut runs = Vec::new();
            let mut k = 0;
            while k < text.len() {
                let f = self.fmt[start + k];
                let mut e = k + 1;
                while e < text.len() && self.fmt[start + e] == f {
                    e += 1;
                }
                runs.push((k, e, face_file(&st, f.0, f.1)));
                k = e;
            }
            let mut adv = vec![0.0; text.len()];
            for &(a, e, file) in &runs {
                let v = PaintFont::get(file)?.face.advances(&text[a..e], st.px);
                adv[a..e].copy_from_slice(&v);
            }
            // An inline object is as wide as its image (QTextDocumentLayout::resizeInlineObject
            // sets the width). One with no image format has no handler, so resizeInlineObject
            // returns before setting anything and the QScriptItem keeps its constructor's -1
            // width, ascent, descent and leading (QFixed(-1) is -1 px; qtextengine_p.h).
            for (k, &u) in text.iter().enumerate() {
                if u == OBJECT {
                    adv[k] = self.object_size(start + k).map_or(-1.0, |s| s.0);
                }
            }
            let indent = 48.0 * f64::from(st.indent);
            let base = &PaintFont::get(face_file(&st, false, false))?.face;
            let (fa, fd, fl) = (base.ascent(st.px), base.height(st.px) - base.ascent(st.px), base.leading(st.px));
            let lines = wrap_lines(text, &adv, (wrap - indent).max(0.0))
                .into_iter()
                .map(|(ls, le)| {
                    // QTextLine::layout_helper merges each item into the line as QScriptLine
                    // operator+= does: ascent and descent take the max, and leading + ascent
                    // takes the max of every item's leading + ascent, all starting from 0. Text
                    // items bring the font's metrics; an image object (AlignNormal) ascent =
                    // its height, descent 0, and the leading -1 it was constructed with; an
                    // object with no handler -1 for all three. An empty line is the font's
                    // default height (setDefaultHeight).
                    let has_text = le == ls || (ls..le).any(|k| text[k] != OBJECT);
                    let (mut a, mut d, mut la) = if has_text { (fa, fd, fa + fl) } else { (0.0f64, 0.0f64, 0.0f64) };
                    for k in (ls..le).filter(|&k| text[k] == OBJECT) {
                        let (oa, od) = self.object_size(start + k).map_or((-1.0, -1.0), |s| (s.1, 0.0));
                        a = a.max(oa);
                        d = d.max(od);
                        la = la.max(oa - 1.0);
                    }
                    let raw = if (ls..le).any(|k| text[k] == OBJECT) { (d + la).ceil() } else { (base.height(st.px) + base.leading(st.px)).ceil() };
                    let lh = match st.line {
                        LineHeight::Distance(dist) => raw + dist,
                        LineHeight::Single => raw,
                    };
                    let line = LineL { ls, le, x: MARGIN + indent, top: y, ascent: a, h: lh, step: raw };
                    y += lh;
                    line
                })
                .collect();
            blocks.push(BlockL { start, st, adv, runs, lines, number: -1, font_ascent: fa });
        }
        // FUN_140943ca0: a numbered item continues the nearest earlier numbered item at its
        // level, skipping deeper ones; anything else restarts at 1. 1000 or more becomes 1.
        for b in 0..blocks.len() {
            let Some(l) = blocks[b].st.list.filter(|l| l.kind == 2) else { continue };
            let mut n = 1;
            for j in (0..b).rev() {
                match blocks[j].st.list.filter(|p| p.kind == 2) {
                    Some(p) if p.level > l.level => continue,
                    Some(p) if p.level == l.level => {
                        n = blocks[j].number + 1;
                        break;
                    }
                    _ => break,
                }
            }
            blocks[b].number = if n >= 1000 { 1 } else { n };
        }
        Some(Layout { blocks, height: y + MARGIN })
    }

    /// The position of character `i` (FUN_1409342a0): its left edge and the baseline of its
    /// line, in scene units. `i` is clamped to [0, len - 1], with len = characterCount() - 1 =
    /// the unit count.
    pub fn char_pos(&self, lay: &Layout, i: i64) -> (f64, f64) {
        let len = self.units.len() as i64;
        let i = i.min(len - 1).max(0) as usize;
        let (x0, y0) = self.origin();
        for (b, bl) in lay.blocks.iter().enumerate() {
            let start = bl.start;
            let end = lay.blocks.get(b + 1).map(|n| n.start - 1).unwrap_or(self.units.len());
            // The block holds its text and its separator (the '\n' at `end`).
            let in_block = i >= start && i <= end;
            for (n, l) in bl.lines.iter().enumerate() {
                let j = i.wrapping_sub(start);
                if in_block && (j < l.le || n == bl.lines.len() - 1) && j >= l.ls {
                    let x: f64 = bl.adv[l.ls..j.min(bl.adv.len())].iter().sum();
                    return (x0 + l.x + x, y0 + l.top + l.ascent);
                }
            }
        }
        (x0, y0)
    }

    /// The text item's box (FUN_14092e220): the origin, textWidth wide, the document's height
    /// tall; None for an empty text (inferred: an empty root text adds no content bounds).
    pub fn bounds(&self, lay: &Layout) -> Option<(f64, f64, f64, f64)> {
        if self.units.is_empty() {
            return None;
        }
        let (x0, y0) = self.origin();
        Some((x0, y0, x0 + self.text_width, y0 + lay.height))
    }

    /// Where `term` occurs, as UTF-16 positions: QString::indexOf(term, from,
    /// Qt::CaseInsensitive) over toPlainText from 0, then from each hit + 1, so hits overlap
    /// (FUN_1405f6c80, observed). The term is not trimmed. APPROX: Qt compares case-folded
    /// code points; this folds each code point to its lowercase when that is one code point
    /// (the same for every script but a few, such as long s and final sigma).
    pub fn find(&self, term: &str) -> Vec<usize> {
        find_in(&self.units, term)
    }

    /// The rects of `len` units from `start`, one per line, top to bottom (DocumentSearchController
    /// maybeAccumulateGlyphMetrics FUN_1405f5920 over FUN_140931ed0, observed): each character
    /// but U+FFFC gives (its left edge, the line's top, its advance, the line height), width 0
    /// for whitespace; they are grouped by line and each group united. Inferred: the line
    /// height is the layout's single line step (ascent + descent + leading, ceiled).
    pub fn range_rects(&self, lay: &Layout, start: usize, len: usize) -> Vec<(f64, f64, f64, f64)> {
        let (x0, y0) = self.origin();
        let mut out: Vec<(f64, (f64, f64, f64, f64))> = Vec::new();
        for i in start..(start + len).min(self.units.len()) {
            let u = self.units[i];
            if u == OBJECT || u == u16::from(b'\n') {
                continue;
            }
            let Some(bl) = lay.blocks.iter().rev().find(|b| b.start <= i) else { continue };
            let j = i - bl.start;
            let Some(l) = bl.lines.iter().find(|l| j >= l.ls && j < l.le) else { continue };
            let x = x0 + l.x + bl.adv[l.ls..j].iter().sum::<f64>();
            let blank = char::from_u32(u32::from(u)).is_some_and(char::is_whitespace);
            let w = if blank { 0.0 } else { bl.adv[j] };
            let top = y0 + l.top;
            let r = (x, top, x + w, top + l.step);
            match out.iter_mut().find(|(t, _)| *t == top) {
                Some((_, a)) => *a = (a.0.min(r.0), a.1.min(r.1), a.2.max(r.2), a.3.max(r.3)),
                None => out.push((top, r)),
            }
        }
        out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        out.into_iter().map(|(_, r)| (r.0, r.1, r.2 - r.0, r.3 - r.1)).collect()
    }

    /// The block holding position `i` (0 to the length): its index, first unit and end (the
    /// unit index of its separator, or the length for the last block).
    pub fn block_at(&self, i: usize) -> (usize, usize, usize) {
        let b = self.blocks.partition_point(|&(s, _)| s <= i).max(1) - 1;
        let end = self.blocks.get(b + 1).map(|n| n.0 - 1).unwrap_or(self.units.len());
        (b, self.blocks[b].0, end)
    }

    /// The paragraph format of block `b` as the replay left it (None: no entry, plain).
    pub fn para(&self, b: usize) -> Option<Para> {
        self.blocks.get(b).and_then(|x| x.1)
    }

    /// The (bold, italic) state of unit `i`.
    pub fn fmt(&self, i: usize) -> Option<(bool, bool)> {
        self.fmt.get(i).copied()
    }

    /// The text cursor at position `i` (0 to the length), as QTextLayout::drawCursor places it:
    /// x at cursorToX on the line holding `i`, that line's top and height, in scene units. A
    /// position at a wrap point is at the start of the next line.
    pub fn cursor_at(&self, lay: &Layout, i: usize) -> (f64, f64, f64) {
        let (x0, y0) = self.origin();
        let (b, start, _) = self.block_at(i.min(self.units.len()));
        let Some(bl) = lay.blocks.get(b) else { return (x0 + MARGIN, y0 + MARGIN, 0.0) };
        let j = i - start;
        let n = bl.lines.iter().position(|l| j < l.le).unwrap_or(bl.lines.len() - 1);
        let l = &bl.lines[n];
        let x: f64 = bl.adv[l.ls.min(bl.adv.len())..j.min(bl.adv.len())].iter().sum();
        (x0 + l.x + x, y0 + l.top, l.h)
    }

    /// The nearest cursor position to the scene point (x, y), as QTextDocumentLayout's hitTest
    /// with FuzzyHit does: the line under y (the first or last line when above or below the
    /// text), then the nearest character edge on it.
    pub fn hit(&self, lay: &Layout, x: f64, y: f64) -> usize {
        let (x0, y0) = self.origin();
        let (lx, ly) = (x - x0, y - y0);
        let mut pick: Option<(&BlockL, &LineL, bool)> = None;
        'outer: for bl in &lay.blocks {
            for (n, l) in bl.lines.iter().enumerate() {
                let last = n + 1 == bl.lines.len();
                pick = Some((bl, l, last));
                if ly < l.top + l.h {
                    break 'outer;
                }
            }
        }
        let Some((bl, l, last)) = pick else { return 0 };
        // A wrapped line's end is the next line's start; it is reachable only on the last line.
        let end = if last { l.le } else { l.le.saturating_sub(1).max(l.ls) };
        let mut best = l.ls;
        let mut edge = l.x;
        let mut d = (lx - edge).abs();
        for k in l.ls..end {
            edge += bl.adv[k];
            let dk = (lx - edge).abs();
            if dk < d {
                d = dk;
                best = k + 1;
            }
        }
        bl.start + best
    }

    /// The text item's box as FUN_14092e220 gives it, (x, y, w, h): the origin, textWidth wide,
    /// the document's height tall, an empty text included.
    pub fn item_rect(&self, lay: &Layout) -> (f64, f64, f64, f64) {
        let (x0, y0) = self.origin();
        (x0, y0, self.text_width, lay.height)
    }

    /// charPos (FUN_1409342a0, mode 0) at `i` in [0, len]: the caret's x and the baseline of
    /// its line; len is the end of the last line.
    pub fn caret_pos(&self, lay: &Layout, i: i64) -> (f64, f64) {
        let len = self.units.len() as i64;
        if i >= len && len > 0 {
            let (x0, y0) = self.origin();
            if let Some(bl) = lay.blocks.last()
                && let Some(l) = bl.lines.last()
            {
                let x: f64 = bl.adv[l.ls.min(bl.adv.len())..l.le.min(bl.adv.len())].iter().sum();
                return (x0 + l.x + x, y0 + l.top + l.ascent);
            }
        }
        self.char_pos(lay, i)
    }

    /// The scene item's line pitch (SceneTextItem +0x4e8, FUN_1409247b0): the plain style's
    /// lineHeight(QTextLine::height(), 1) plus the larger of its bottom (0) and top (24)
    /// margins. None without the fonts.
    pub fn line_pitch(&self) -> Option<f64> {
        let face = &PaintFont::get("reMarkableSans-Regular.ttf")?.face;
        let h = face.height(32.0);
        let raw = (h + face.leading(32.0)).ceil();
        let st = style(None, h);
        let dist = match st.line {
            LineHeight::Distance(d) => d,
            LineHeight::Single => 0.0,
        };
        Some(raw + dist + st.top.max(0.0))
    }

    /// FUN_14093a750(text, x, y, mode), a scene point to a text position (handwriting-selection.md
    /// 5.2, disassembly 0x14093a750-0x14093ab9e). `content_bottom` is the bottom of scene
    /// +0x2c0, the content rect (read in mode 1 only). In mode 1 a point below the text, when
    /// the content reaches below it, is clamped to one pitch below the content and gives
    /// characterCount (len + 1) plus a line per pitch past the last line's height; the caller
    /// turns what is past len into placeholder lines (overscroll). Otherwise, and when
    /// that point is not past the last line, Qt's fuzzy hit at y and at half a pitch above and
    /// below while those stay inside (0, height): the probe whose caret (charPos) is nearest
    /// the original point wins, strictly, so the earlier one on a tie.
    pub fn point_index(&self, lay: &Layout, p: (f64, f64), mode: Overscroll, content_bottom: f64) -> i64 {
        let (_, top) = self.origin();
        let pitch = self.line_pitch().unwrap_or(0.0);
        let h = lay.height;
        let ly = p.1 - top;
        // blockBoundingRect(lastBlock).bottom: its last line's top plus its ceiled height.
        let last_bottom = || lay.blocks.last().and_then(|b| b.lines.last()).map_or(f64::MAX, |l| l.top + l.step);
        let (y, last) = match mode {
            Overscroll::Not => (ly, f64::MAX),
            Overscroll::Allowed => {
                let cb = content_bottom - top;
                if h >= cb { (ly, f64::MAX) } else { (ly.min(cb + pitch), last_bottom()) }
            }
            Overscroll::Always => (ly, last_bottom()),
        };
        if y > last && pitch > 0.0 {
            match lay.blocks.last().and_then(|b| b.lines.last()) {
                // FUN_14093ad00: lineHeight(height, 1.0) + the line's y (the block's bottom
                // margin is never set, so max(top, bottom) - top is 0).
                Some(l) => {
                    let e = l.top + l.h;
                    if y - e >= 0.0 {
                        return self.units.len() as i64 + 1 + ((y - e) / pitch).floor() as i64;
                    }
                }
                // The last line is invalid only before a layout, which FUN_140931350 forces
                // first; the formula with the Title font's height is kept for that case.
                None => {
                    let st = style(Some(Para::Old(2)), 0.0);
                    let title = PaintFont::get(face_file(&st, false, false)).map_or(0.0, |f| f.face.height(st.px));
                    let v = (y - MARGIN) + title;
                    return if v >= 0.0 { (v / pitch).floor() as i64 + 1 } else { 0 };
                }
            }
        }
        let probe = |py: f64| {
            let i = self.hit_fuzzy(lay, p.0, top + py);
            let c = self.caret_pos(lay, i as i64);
            (i, ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt())
        };
        let mut best = probe(y);
        if y - pitch * 0.5 > 0.0 {
            let c = probe(y - pitch * 0.5);
            if c.1 < best.1 {
                best = c;
            }
        }
        if y + pitch * 0.5 < h {
            let c = probe(y + pitch * 0.5);
            if c.1 < best.1 {
                best = c;
            }
        }
        best.0 as i64
    }

    /// Whether Down or NextBlock may add a placeholder line (FUN_140936880): only when the
    /// text item's box ends above the content rect's bottom `content_bottom`, and then while
    /// (lines + 1) pitches below the box stay above two pitches below the content.
    pub fn may_add_line(&self, lay: &Layout, lines: usize, content_bottom: f64) -> bool {
        let b = self.origin().1 + lay.height;
        let Some(pitch) = self.line_pitch() else { return false };
        b < content_bottom && (lines as f64 + 1.0) * pitch + b < pitch + pitch + content_bottom
    }

    /// The cursor on the `n`th placeholder line below the text (FUN_1409342a0 mode 1 with
    /// +0x520 = n > 0), as (x, top, height) in scene units: x at documentMargin plus the
    /// Paragraph format's left margin (0); its baseline at FUN_14093ad00 of the last line plus
    /// (n - 1) pitches plus the Paragraph top margin (24) plus the placeholder line's ascent
    /// (+0x4f0), and the line's ascent and descent (+0x4f0, +0x4f8) tall. Inferred: the
    /// placeholder line is the plain Sans 32 font's.
    pub fn placeholder_cursor(&self, lay: &Layout, n: usize) -> Option<(f64, f64, f64)> {
        let (x0, y0) = self.origin();
        let pitch = self.line_pitch()?;
        let l = lay.blocks.last()?.lines.last()?;
        let face = &PaintFont::get("reMarkableSans-Regular.ttf")?.face;
        let h_plain = face.height(32.0);
        let st = style(None, h_plain);
        let e = l.top + l.h;
        let top = y0 + e + (n as f64 - 1.0) * pitch + st.top;
        Some((x0 + MARGIN, top, h_plain))
    }

    /// QTextDocumentLayout::hitTest with Qt::FuzzyHit at the scene point (x, y), clamped to
    /// [0, len] (Qt 6.10 qtextdocumentlayout.cpp): blocks top down; a point above a block's
    /// top margin stops at that block's start, one below its last line passes on (the
    /// position after the block); in a block, lines above the point push the position to
    /// their end, the first line below it caps it at its start, and the line under it gives
    /// xToCursor (the line start left of it, the line end right of it, one less on a wrapped
    /// line, else the nearest character edge).
    pub fn hit_fuzzy(&self, lay: &Layout, x: f64, y: f64) -> usize {
        let (x0, y0) = self.origin();
        let (lx, ly) = (x - x0, y - y0);
        let len = self.units.len();
        let mut pos = 0usize;
        for bl in &lay.blocks {
            let Some(first) = bl.lines.first() else { continue };
            let last = bl.lines.last().expect("lines");
            if ly < first.top - bl.st.top {
                return bl.start.min(len);
            }
            if ly > last.top + last.step {
                pos = bl.start + bl.adv.len() + 1;
                continue;
            }
            let mut off = 0;
            for (n, l) in bl.lines.iter().enumerate() {
                if l.top > ly {
                    off = off.min(l.ls);
                } else if l.top + l.step <= ly {
                    off = off.max(l.le);
                } else {
                    off = self.x_to_cursor(bl, l, n + 1 == bl.lines.len(), lx);
                    break;
                }
            }
            return (bl.start + off).min(len);
        }
        pos.min(len)
    }

    /// QTextLine::xToCursor(x, CursorBetweenCharacters) on a laid-out line.
    fn x_to_cursor(&self, bl: &BlockL, l: &LineL, last: bool, lx: f64) -> usize {
        if lx <= l.x {
            return l.ls;
        }
        let width: f64 = bl.adv[l.ls..l.le].iter().sum();
        if lx >= l.x + width {
            return if last { l.le } else { l.le.saturating_sub(1).max(l.ls) };
        }
        let mut edge = l.x;
        for k in l.ls..l.le {
            if lx <= edge + bl.adv[k] * 0.5 {
                return k;
            }
            edge += bl.adv[k];
        }
        l.le
    }

    /// The line rects FUN_1409741d0 walks (FUN_1409243f0 from the line holding `i`, stepped by
    /// FUN_140938700): each line (x + cursorToX(textStart) on a wrapped line, its top,
    /// naturalTextWidth less that, QTextLine::height), in scene units, to the last line.
    pub fn line_rects_from(&self, lay: &Layout, i: usize) -> Vec<(f64, f64, f64, f64)> {
        let (x0, y0) = self.origin();
        let mut out = Vec::new();
        let mut started = false;
        for (b, bl) in lay.blocks.iter().enumerate() {
            let end = lay.blocks.get(b + 1).map(|n| n.start - 1).unwrap_or(self.units.len());
            for (n, l) in bl.lines.iter().enumerate() {
                if !started {
                    let j = i.wrapping_sub(bl.start);
                    let holds = i >= bl.start && i <= end && j >= l.ls && (j < l.le || n + 1 == bl.lines.len());
                    if !holds {
                        continue;
                    }
                    started = true;
                }
                // naturalTextWidth: trailing spaces do not count.
                let mut e = l.le;
                while e > l.ls && matches!(self.units[bl.start + e - 1], 0x20 | 0x09) {
                    e -= 1;
                }
                let natural: f64 = bl.adv[l.ls..e].iter().sum();
                let indent = l.x - MARGIN;
                let shift = if l.ls >= 1 { indent } else { 0.0 };
                out.push((x0 + l.x + shift, y0 + l.top, natural - shift, l.step));
            }
        }
        out
    }

    /// The selection highlight for [a, b), one rectangle (x, y, w, h) per line it touches, in
    /// scene units. A selected separator adds a space's width at the line end (Qt draws the
    /// selected paragraph separator that way; APPROX: a fixed 10 px).
    pub fn selection_rects(&self, lay: &Layout, a: usize, b: usize) -> Vec<(f64, f64, f64, f64)> {
        let (x0, y0) = self.origin();
        let mut out = Vec::new();
        for (bi, bl) in lay.blocks.iter().enumerate() {
            let end = lay.blocks.get(bi + 1).map(|n| n.start - 1).unwrap_or(self.units.len());
            for (n, l) in bl.lines.iter().enumerate() {
                let (ls, le) = (bl.start + l.ls, bl.start + l.le);
                let last = n + 1 == bl.lines.len();
                let (s, e) = (a.max(ls), b.min(le));
                let sep = last && a <= end && b > end && end < self.units.len();
                if s >= e && !sep {
                    continue;
                }
                let xs: f64 = bl.adv[l.ls..s.max(ls).min(le) - bl.start].iter().sum();
                let mut w: f64 = if s < e { bl.adv[s - bl.start..e - bl.start].iter().sum() } else { 0.0 };
                if sep {
                    w += 10.0;
                }
                out.push((x0 + l.x + xs, y0 + l.top, w, l.h));
            }
        }
        out
    }

    /// The bounds of the paragraph holding `i` (textParagraphBounds): from the text's left
    /// edge, the block's first line top to its last line bottom, the text width wide.
    pub fn paragraph_rect(&self, lay: &Layout, i: usize) -> Option<(f64, f64, f64, f64)> {
        let (x0, y0) = self.origin();
        let (b, _, _) = self.block_at(i.min(self.units.len()));
        let bl = lay.blocks.get(b)?;
        let (f, l) = (bl.lines.first()?, bl.lines.last()?);
        Some((x0 + MARGIN, y0 + f.top, self.text_width - 2.0 * MARGIN, l.top + l.h - f.top))
    }

    /// The top and bottom of the block holding `i` as FUN_1409339c0 gives them:
    /// QTextDocumentLayout::blockBoundingRect (the layout's position, its lines from the first
    /// one's top to the last one's top plus its ceiled height, leading included) moved by the
    /// text position, its top raised by the block's top margin (0x1030) and its bottom lowered
    /// by the bottom margin (0x1031, never set, so 0). The top margin is taken off the first
    /// block too, which Qt lays out without it. In scene units.
    pub fn block_y(&self, lay: &Layout, i: usize) -> Option<(f64, f64)> {
        let (b, _, _) = self.block_at(i.min(self.units.len()));
        let bl = lay.blocks.get(b)?;
        let (f, l) = (bl.lines.first()?, bl.lines.last()?);
        let y0 = self.text_pos.1;
        Some((y0 + f.top - bl.st.top, y0 + l.top + l.step))
    }

    /// The inline pictures as the layout draws them (QTextLine::draw hands each object
    /// QTextImageHandler::drawObject, which stretches the whole picture over the object rect):
    /// x after the line's advances before it, the bottom on the baseline (ascent = height,
    /// descent 0), the object's size, in scene units. Only objects whose picture loaded.
    pub fn images(&self, lay: &Layout) -> Vec<(Arc<Pixmap>, (f64, f64, f64, f64))> {
        let (x0, y0) = self.origin();
        let mut out = Vec::new();
        for bl in &lay.blocks {
            for l in &bl.lines {
                for k in l.ls..l.le {
                    let i = bl.start + k;
                    let (Some(p), Some((w, h))) = (self.pics.get(&i), self.object_size(i)) else { continue };
                    let x = x0 + l.x + bl.adv[l.ls..k].iter().sum::<f64>();
                    out.push((p.clone(), (x, y0 + l.top + l.ascent - h, w, h)));
                }
            }
        }
        out
    }

    /// The text as FUN_14093bb80 paints it, in scene units: black glyph runs (Qt's layout
    /// draw), the strike-out of checked checkbox items, then the list markers the app paints
    /// itself (root-text.md 1.2, 3.3). APPROX: the strike-out is 2 px thick (Qt's ad hoc
    /// lineThickness for Sans 32 at 400; the font engine's own value was not checked), and
    /// tabs advance as glyphs instead of to the 48 px tab stops.
    pub fn prims(&self, lay: &Layout) -> Vec<crate::template::Prim> {
        use crate::template::{Prim, Seg};
        const BLACK: u32 = 0xff000000;
        let (x0, y0) = self.origin();
        let mut out = Vec::new();
        for bl in &lay.blocks {
            let text = &self.units[bl.start..bl.start + bl.adv.len()];
            for l in &bl.lines {
                let base = y0 + l.top + l.ascent;
                for &(ra, re, file) in &bl.runs {
                    let (a, e) = (ra.max(l.ls), re.min(l.le));
                    if a >= e {
                        continue;
                    }
                    let s: String = String::from_utf16_lossy(&text[a..e]).chars().filter(|&c| c != '\u{fffc}').collect();
                    if s.trim().is_empty() {
                        continue;
                    }
                    let x = x0 + l.x + bl.adv[l.ls..a].iter().sum::<f64>();
                    out.push(Prim::Text { text: s, size: bl.st.px, color: BLACK, x, y: base, rot: 0.0, file });
                }
                if bl.st.list.is_some_and(|li| li.checked()) {
                    // Spaces at the line's end hang outside it.
                    let mut le = l.le;
                    while le > l.ls && (text[le - 1] == u16::from(b' ') || text[le - 1] == u16::from(b'\t')) {
                        le -= 1;
                    }
                    let w: f64 = bl.adv[l.ls..le].iter().sum();
                    if w > 0.0 {
                        let (xa, xb) = ((x0 + l.x).floor(), (x0 + l.x + w).floor());
                        let yc = base - bl.font_ascent / 3.0;
                        out.push(Prim::Fill { segs: vec![Seg::M(xa, yc - 1.0), Seg::L(xb, yc - 1.0), Seg::L(xb, yc + 1.0), Seg::L(xa, yc + 1.0), Seg::Z], color: BLACK, aa: true });
                    }
                }
            }
            let (Some(li), Some(first)) = (bl.st.list, bl.lines.first()) else { continue };
            // R.left = documentMargin, R.top = the first line's top, I = 48 x level, asc =
            // QFontMetrics(Sans 32).ascent() rounded.
            let marker = "reMarkableSans-Regular.ttf";
            let Some(mf) = PaintFont::get(marker) else { continue };
            let asc = mf.face.ascent(32.0).round();
            let i = 48.0 * f64::from(li.level);
            let (rl, rt) = (x0 + MARGIN, y0 + first.top);
            match li.kind {
                0 => {
                    let t = match li.level {
                        1 => "\u{25e6}",
                        2 => "-",
                        _ => "\u{2022}",
                    };
                    out.push(Prim::Text { text: t.into(), size: 32.0, color: BLACK, x: rl + i.trunc() + 20.0, y: rt + asc, rot: 0.0, file: marker });
                }
                1 => {
                    let name = match li.state {
                        1 | 3 => "checkbox_checked.svg",
                        2 => "checkbox_indeterminate.svg",
                        _ => "checkbox_unchecked.svg",
                    };
                    if let Some(segs) = checkbox(name) {
                        // The 48 x 48 viewBox into (R.left + I, R.top - 2, 40, 40).
                        let k = 40.0 / 48.0;
                        let (ox, oy) = (rl + i, rt - 2.0);
                        let map = |x: f64, y: f64| (ox + x * k, oy + y * k);
                        let segs = segs
                            .iter()
                            .map(|s| match *s {
                                Seg::M(x, y) => {
                                    let p = map(x, y);
                                    Seg::M(p.0, p.1)
                                }
                                Seg::L(x, y) => {
                                    let p = map(x, y);
                                    Seg::L(p.0, p.1)
                                }
                                Seg::C(a, b, c, d, e, f) => {
                                    let (p, q, r) = (map(a, b), map(c, d), map(e, f));
                                    Seg::C(p.0, p.1, q.0, q.1, r.0, r.1)
                                }
                                Seg::Z => Seg::Z,
                            })
                            .collect();
                        out.push(Prim::Fill { segs, color: BLACK, aa: true });
                    }
                }
                _ if bl.number > 0 => {
                    let t = format!("{}.", list_number(bl.number, li.level % 3).to_lowercase());
                    let tw = f64::from(mf.bounding_width(&t, 32.0));
                    // R.width: the indented line width (the layout's lines are as wide as the
                    // wrap width less the indent).
                    let rw = (self.text_width - 2.0 * MARGIN - 48.0 * f64::from(bl.st.indent)).max(0.0);
                    let x = rl + rw + (30.0 - (tw - i.trunc() + rw.trunc()));
                    out.push(Prim::Text { text: t, size: 32.0, color: BLACK, x, y: rt + asc, rot: 0.0, file: marker });
                }
                _ => {}
            }
        }
        out
    }
}

impl Doc {
    /// Each block's first unit, paragraph format and block rect top-left in scene units:
    /// FUN_140939f10 translates the layout's blockBoundingRect by the text origin. Inferred
    /// (from Qt's QTextDocumentLayout, not the decompile): that rect's top-left is the block
    /// layout's position (documentMargin, the first line's top), the R the list markers are
    /// painted from (prims).
    pub fn block_origins(&self, lay: &Layout) -> Vec<(usize, Option<Para>, (f64, f64))> {
        let (x0, y0) = self.origin();
        lay.blocks
            .iter()
            .zip(&self.blocks)
            .filter_map(|(bl, &(start, para))| bl.lines.first().map(|f| (start, para, (x0 + MARGIN, y0 + f.top))))
            .collect()
    }
}

/// A numbered item's label by style (FUN_140943ca0's caller): 0 decimal, 1 letters (bijective
/// base 26 from A), 2 Roman numerals.
fn list_number(n: i32, style: u8) -> String {
    match style {
        1 => {
            let mut n = n;
            let mut s = Vec::new();
            while n > 0 {
                n -= 1;
                s.push(b'A' + (n % 26) as u8);
                n /= 26;
            }
            s.reverse();
            String::from_utf8(s).unwrap_or_default()
        }
        2 => {
            let mut n = n;
            let mut s = String::new();
            for (v, r) in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] {
                while n >= v {
                    s += r;
                    n -= v;
                }
            }
            s
        }
        _ => n.to_string(),
    }
}

/// The app's checkbox image (`:/images/<name>`, a single 48 x 48 path) as path segments, read
/// from the extracted resources once.
fn checkbox(name: &str) -> Option<&'static [crate::template::Seg]> {
    static CACHE: OnceLock<std::sync::Mutex<HashMap<String, Option<&'static [crate::template::Seg]>>>> = OnceLock::new();
    let mut m = CACHE.get_or_init(Default::default).lock().unwrap();
    *m.entry(name.to_owned()).or_insert_with(|| {
        let svg = std::fs::read_to_string(resources_dir()?.join("images").join(name)).ok()?;
        let d = svg.split(" d=\"").nth(1)?.split('"').next()?;
        Some(Box::leak(svg_path(d)?.into_boxed_slice()))
    })
}

/// SVG path data with absolute M, L, H, V, C and Z commands (what the checkbox images use).
fn svg_path(d: &str) -> Option<Vec<crate::template::Seg>> {
    use crate::template::Seg;
    let mut toks = Vec::new();
    let mut num = String::new();
    let flush = |num: &mut String, toks: &mut Vec<String>| {
        if !num.is_empty() {
            toks.push(std::mem::take(num));
        }
    };
    for c in d.chars() {
        if c.is_ascii_alphabetic() && c != 'e' {
            flush(&mut num, &mut toks);
            toks.push(c.to_string());
        } else if c == ',' || c.is_whitespace() {
            flush(&mut num, &mut toks);
        } else if c == '-' && !num.is_empty() && !num.ends_with('e') {
            flush(&mut num, &mut toks);
            num.push(c);
        } else {
            num.push(c);
        }
    }
    flush(&mut num, &mut toks);
    let mut out = Vec::new();
    let (mut x, mut y) = (0.0, 0.0);
    let mut cmd = 'M';
    let mut i = 0;
    let n = |i: &mut usize| -> Option<f64> {
        let v = toks.get(*i)?.parse().ok();
        *i += 1;
        v
    };
    let toks_len = toks.len();
    while i < toks_len {
        let t = toks[i].clone();
        if t.len() == 1 && t.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            cmd = t.chars().next()?;
            i += 1;
            if cmd == 'Z' || cmd == 'z' {
                out.push(Seg::Z);
                continue;
            }
        }
        match cmd {
            'M' => {
                (x, y) = (n(&mut i)?, n(&mut i)?);
                out.push(Seg::M(x, y));
                cmd = 'L';
            }
            'L' => {
                (x, y) = (n(&mut i)?, n(&mut i)?);
                out.push(Seg::L(x, y));
            }
            'H' => {
                x = n(&mut i)?;
                out.push(Seg::L(x, y));
            }
            'V' => {
                y = n(&mut i)?;
                out.push(Seg::L(x, y));
            }
            'C' => {
                let (a, b, c, d) = (n(&mut i)?, n(&mut i)?, n(&mut i)?, n(&mut i)?);
                (x, y) = (n(&mut i)?, n(&mut i)?);
                out.push(Seg::C(a, b, c, d, x, y));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Greedy wrapping at word boundaries (QTextOption::WrapAtWordBoundaryOrAnywhere): a line
/// breaks after a run of spaces, spaces at a line's end do not count toward its width, and a
/// word wider than the line breaks anywhere. Returns (start, end) unit ranges.
fn wrap_lines(text: &[u16], adv: &[f64], width: f64) -> Vec<(usize, usize)> {
    let space = |u: u16| u == u16::from(b' ') || u == u16::from(b'\t');
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut last_break = None;
        let mut i = start;
        let mut end = text.len();
        while i < text.len() {
            if space(text[i]) {
                i += 1;
                if i < text.len() && !space(text[i]) {
                    last_break = Some(i);
                }
                continue;
            }
            // Width up to and including i; spaces after it do not count.
            if adv[start..=i].iter().sum::<f64>() > width && i > start {
                end = last_break.unwrap_or(i);
                break;
            }
            i += 1;
        }
        lines.push((start, end));
        start = end;
    }
    if lines.is_empty() {
        lines.push((0, 0));
    }
    lines
}

/// The scene's layout as FUN_1408aa250 reads it: SceneInfo preferredLayout when its
/// timestamp's 48-bit counter is not 0 and its value is not -1, else scene +0x330, which is 1
/// (anchors.md 5; that nothing on the desktop changes +0x330 is inferred).
pub fn scene_layout(f: &lines::File) -> i32 {
    layout_of(f.blocks.iter())
}

/// scene_layout over a scene's blocks.
pub fn layout_of<'a>(mut blocks: impl Iterator<Item = &'a lines::Block>) -> i32 {
    blocks
        .find_map(|b| match &b.body {
            lines::BlockBody::SceneInfo(si) => si.preferred_layout.as_ref(),
            _ => None,
        })
        .filter(|l| l.timestamp.is_some_and(|t| t.counter & 0xffff_ffff_ffff != 0))
        .and_then(|l| l.value.as_ref())
        .map(|v| v.v.0 as i32)
        .filter(|&v| v != -1)
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root text from (string, format code, deleted length) items typed in order, author 1,
    /// and (key, field 1, field 2, field 3) paragraph formats.
    fn root(items: &[(&str, u32, u32)], formats: &[(Id, u8, u8, u32)]) -> lines::RootText {
        let mut c = 16;
        let mut left = Id::default();
        let mut out = Vec::new();
        for &(t, code, del) in items {
            let id = Id { author: 1, counter: c };
            let n = if del > 0 { del as u64 } else if code == 0 { t.len() as u64 } else { 1 };
            out.push(lines::TextItem {
                tag: 0,
                id: Some(id),
                left: Some(left),
                right: Some(Id::default()),
                deleted_length: (del > 0).then_some(del),
                value: (del == 0).then(|| lines::TextValue { text: lines::Str { encoding: 1, bytes: t.as_bytes().to_vec() }, format: (code != 0).then_some(code), extra: vec![] }),
                extra: vec![],
            });
            left = Id { author: 1, counter: c + n - 1 };
            c += n;
        }
        let entries = formats
            .iter()
            .map(|&(char_id, f1, f2, f3)| lines::FormatEntry { char_id, timestamp: None, format: Some(lines::Format { style: Some(f1), field2: Some(f2), field3: Some(f3), extra: vec![] }) })
            .collect();
        lines::RootText {
            id: None,
            text: Some(lines::Text { items: Some(lines::TextItems { items: out, inner_extra: vec![], extra: vec![] }), formats: Some(lines::Formats { entries, inner_extra: vec![], extra: vec![] }), extra: vec![] }),
            pos: None,
            width: None,
            field5: None,
            extra: vec![],
        }
    }

    fn doc(items: &[(&str, u32, u32)], formats: &[(Id, u8, u8, u32)]) -> Doc {
        Doc::from_root(&root(items, formats), &|_| [0; 16])
    }

    fn id(counter: u64) -> Id {
        Id { author: 1, counter }
    }

    /// FUN_14093a750 (handwriting-selection.md 5.2): mode 1 with content three pitches below
    /// the text clamps a point far below to one pitch past the content and counts the lines
    /// past the last line's height from characterCount; with the content inside the text, and
    /// in mode 0, a point below gives the end. Mode 2 overscrolls whatever the content.
    /// FUN_140936880 lets Down add lines only while they stay above two pitches past the
    /// content. Needs the app's fonts.
    #[test]
    fn overscroll_counts_placeholder_lines_below_the_text() {
        let d = doc(&[("ab\ncd", 0, 0)], &[]);
        let Some(lay) = d.layout() else { return };
        let p = d.line_pitch().unwrap();
        let (_, top) = d.origin();
        let len = d.units.len() as i64;
        let l = lay.blocks.last().unwrap().lines.last().unwrap();
        let e = l.top + l.h;
        let below = top + lay.height + 3.0 * p;
        let far = (0.0, top + 10_000.0);
        let want = len + 1 + ((below - top + p - e) / p).floor() as i64;
        assert_eq!(d.point_index(&lay, far, Overscroll::Allowed, below), want);
        assert!(want >= len + 4, "{want}");
        // Just under the last line, in mode 1: the first placeholder line.
        let just = (0.0, top + e + 1.0);
        assert_eq!(d.point_index(&lay, just, Overscroll::Allowed, below), len + 1);
        // Content no lower than the text: no overscroll.
        assert_eq!(d.point_index(&lay, far, Overscroll::Allowed, top + lay.height), len);
        assert_eq!(d.point_index(&lay, far, Overscroll::Not, below), len);
        assert_eq!(d.point_index(&lay, (0.0, top + e + 2.5 * p), Overscroll::Always, f64::MIN), len + 3);
        // Inside the text all modes hit test.
        let (cx, cy) = d.char_pos(&lay, 1);
        for m in [Overscroll::Not, Overscroll::Allowed, Overscroll::Always] {
            assert_eq!(d.point_index(&lay, (cx + 0.1, cy - 5.0), m, below), 1);
        }
        // FUN_140936880.
        let b = top + lay.height;
        let most = (0..20).take_while(|&n| d.may_add_line(&lay, n, below)).count();
        assert!(((most as f64 + 1.0) * p + b >= 2.0 * p + below) && (most as f64 * p + b < 2.0 * p + below), "{most}");
        assert!(!d.may_add_line(&lay, 0, b), "content no lower than the text");
    }

    /// FUN_140942c90's textWidth (anchors.md 5) and FUN_1408aa250's layout.
    #[test]
    fn text_width_follows_the_scene_layout() {
        let tw = |width: Option<f32>, layout| {
            let mut rt = root(&[("a", 0, 0)], &[]);
            rt.width = width;
            Doc::from_root(&rt, &|_| [0; 16]).with_layout(layout).text_width
        };
        assert_eq!(tw(None, 0), 936.0);
        assert_eq!(tw(None, 2), 1152.0);
        assert_eq!(tw(Some(1000.0), 2), 1000.0, "a set width wins");
        assert_eq!(tw(Some(1000.0), 3), 936.0, "Reflow always takes +0x508");
        assert_eq!(tw(None, 1), 0.0, "another layout keeps width 0");
        // At width 0 each line holds one break unit: a character, trailing spaces kept.
        let t: Vec<u16> = "ab cd".encode_utf16().collect();
        assert_eq!(wrap_lines(&t, &[10.0; 5], 0.0), vec![(0, 1), (1, 3), (3, 4), (4, 5)]);
        let layout = |mode| scene_layout(&lines::File::read(&crate::pageedit::blank_scene_layout(&[1; 16], "Layer 1", (1404.0, 1872.0), mode)).unwrap());
        assert_eq!(layout(2), 2);
        assert_eq!(layout(0), 0);
    }

    /// Items are classed by format code (root-text.md 2.2): -1 is one U+FFFC whatever its
    /// string, a marker's string is no text, and codes 7 and up change no format.
    #[test]
    fn items_follow_their_format_code() {
        let d = doc(&[("ab", 0, 0), ("01234567-89ab-cdef-0123-456789abcdef", 0xffff_ffff, 0), ("https://x", 5, 0), ("", 7, 0), ("", 1, 0), ("c", 0, 0), ("", 2, 0), ("d", 0, 0)], &[]);
        assert_eq!(String::from_utf16_lossy(&d.units), "ab\u{fffc}cd");
        // The bold pair's IDs (21, 23) are not adjacent, so the load check drops both.
        assert_eq!(d.fmt, vec![(false, false); 5]);
        // IDs: a=16 b=17 object=18 link=19 7=20 bold=21 c=22 end=23 d=24.
        assert_eq!(d.pos[&id(18)], 2);
        assert_eq!(d.pos[&id(21)], 3);
        assert_eq!(d.pos[&id(22)], 3);
        assert_eq!(d.pos[&id(24)], 4);
    }

    /// A root text whose items get the given IDs, kept in file order (not ascending, so the file
    /// order is the text order).
    fn doc_ids(items: &[(&str, u32)], ids: &[u64]) -> Doc {
        let mut rt = root(&items.iter().map(|&(t, c)| (t, c, 0)).collect::<Vec<_>>(), &[]);
        for (it, &c) in rt.text.as_mut().unwrap().items.as_mut().unwrap().items.iter_mut().zip(ids) {
            it.id = Some(id(c));
        }
        Doc::from_root(&rt, &|_| [0; 16])
    }

    /// FUN_140aab3c0: an end needs the start with its ID - 1 open; a stray end and a start left
    /// open format nothing.
    #[test]
    fn unmatched_markers_are_dropped() {
        let bold = |d: &Doc| d.fmt.iter().map(|f| f.0).collect::<Vec<_>>();
        assert_eq!(bold(&doc_ids(&[("", 1), ("x", 0), ("", 2), ("y", 0)], &[50, 16, 51, 17])), [true, false]);
        assert_eq!(bold(&doc_ids(&[("", 2), ("", 1), ("x", 0), ("", 2)], &[40, 50, 16, 51])), [true]);
        assert_eq!(bold(&doc_ids(&[("", 1), ("x", 0), ("", 2)], &[50, 16, 53])), [false]);
        // An end before its start does not close it.
        assert_eq!(bold(&doc_ids(&[("", 2), ("x", 0), ("", 1)], &[51, 16, 50])), [false]);
    }

    /// The map's list order (section 2 of root-text.md): FNV-1a buckets, a later key in a
    /// non-empty bucket goes before its first node, a duplicate keeps the first entry, and a
    /// rehash at 9 keys re-splices the list.
    #[test]
    fn format_map_order_follows_the_msvc_list() {
        let fnv = |c: u64| {
            let mut h: u64 = 0xcbf29ce484222325;
            for b in ((1u64 << 48) | c).to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x100000001b3);
            }
            h
        };
        // Two keys in one of 8 buckets, then one in another.
        let a = 16u64;
        let b = (17..200).find(|&c| fnv(c) & 7 == fnv(a) & 7).unwrap();
        let c = (17..200).find(|&c| fnv(c) & 7 != fnv(a) & 7).unwrap();
        assert_eq!(format_map_order(&[id(a), id(c), id(b), id(a)]), [2, 0, 1]);
        // Nine keys force a rehash (8 -> 64 buckets); each key stays exactly once.
        let got = format_map_order(&(16..25).map(id).collect::<Vec<_>>());
        let mut sorted = got.clone();
        sorted.sort();
        assert_eq!(sorted, (0..9).collect::<Vec<_>>());
    }

    /// Kind 2's level is props byte 0, not field 1; list kinds above 2 are plain.
    #[test]
    fn new_styles_read_props() {
        let h = 40.0;
        assert_eq!(style(Some(Para::New { kind: 2, props: 1 }), h).px, 64.0);
        assert_eq!(style(Some(Para::New { kind: 2, props: 4 }), h).px, 32.0);
        let d = doc(&[("a", 0, 0)], &[(Id::default(), 1, 2, 4)]);
        assert_eq!(d.blocks[0].1, Some(Para::New { kind: 2, props: 4 }));
        let odd = style(Some(Para::New { kind: 3, props: 3 << 4 }), h);
        assert_eq!((odd.list, odd.indent), (None, 0));
    }

    /// The load replay (FUN_140aac180): a key formats the block at its visual index + 1, an
    /// unknown key the first block, a deleted ID's key the block its live count + 1 falls in;
    /// a key's first entry is the one kept and a later entry on the same block wins.
    #[test]
    fn paragraph_formats_replay_by_position() {
        // Text "a\nb\nc": a=16 \n=17 b=18, 19 deleted (live count 3), \n=20 c=21.
        let items = [("a\n", 0, 0), ("b", 0, 0), ("", 0, 1), ("\nc", 0, 0)];
        let blocks = |f: &[(Id, u8, u8, u32)]| doc(&items, f).blocks.iter().map(|b| b.1).collect::<Vec<_>>();
        // 17 -> position 2, block 1; its second entry is dropped. 99 is unknown -> block 0.
        assert_eq!(blocks(&[(id(17), 2, 0, 0), (id(17), 3, 0, 0), (id(99), 3, 0, 0)]), vec![Some(Para::Old(3)), Some(Para::Old(2)), None]);
        // Deleted 19 -> position 4, block 2; then 20 (the newline) lands on block 2 and wins.
        assert_eq!(blocks(&[(id(19), 4, 0, 0)]), vec![None, None, Some(Para::Old(4))]);
        assert_eq!(blocks(&[(id(19), 4, 0, 0), (id(20), 5, 0, 0)]), vec![None, None, Some(Para::Old(5))]);
    }

    #[test]
    fn list_labels() {
        assert_eq!(list_number(1, 0), "1");
        assert_eq!(list_number(26, 1), "Z");
        assert_eq!(list_number(28, 1), "AB");
        assert_eq!(list_number(14, 2), "XIV");
        assert_eq!(list_number(1994, 2), "MCMXCIV");
    }

    #[test]
    fn checkbox_path_data() {
        use crate::template::Seg;
        let p = svg_path("M8 8H40V40H8V8ZM11 11V26.5C11 32.299 15.701 37 21.5 37H37V11H11Z").unwrap();
        assert_eq!(p[0], Seg::M(8.0, 8.0));
        assert_eq!(p[1], Seg::L(40.0, 8.0));
        assert_eq!(p[4], Seg::L(8.0, 8.0));
        assert_eq!(p[5], Seg::Z);
        assert!(p.contains(&Seg::C(11.0, 32.299, 15.701, 37.0, 21.5, 37.0)));
        assert!(svg_path("M1-2L3 4").is_some_and(|p| p[0] == Seg::M(1.0, -2.0)));
    }

    #[test]
    fn faces_follow_qt_best_style() {
        let h = 40.0;
        let heading = style(Some(Para::Old(3)), h);
        assert_eq!(face_file(&heading, false, false), "reMarkableSans-Medium.ttf");
        assert_eq!(face_file(&heading, true, false), "reMarkableSans-ExtraBold.ttf");
        assert_eq!(face_file(&heading, false, true), "reMarkableSans-RegularItalic.ttf");
        let title = style(Some(Para::Old(2)), h);
        assert_eq!(face_file(&title, false, false), "reMarkableSerifSmall-Regular.ttf");
        assert_eq!(face_file(&style(None, h), true, true), "reMarkableSans-BoldItalic.ttf");
        // Old list codes: indent 1 for the odd ones, checked for 7 and 9.
        let l = style(Some(Para::Old(9)), h);
        assert_eq!((l.indent, l.list.unwrap().checked()), (2, true));
        assert_eq!(style(Some(Para::Old(10)), h).list, Some(List { kind: 2, level: 0, state: 0 }));
        assert_eq!(style(Some(Para::New { kind: 3, props: 0x21 }), h).indent, 2);
    }

    /// FUN_140943ca0's numbering over levels, and the drawn labels. Needs the app's fonts.
    #[test]
    fn numbered_items_count_per_level() {
        if fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let num = |level: u32| Some(Para::New { kind: 3, props: 2 << 4 | level });
        let paras = [num(0), num(0), num(1), num(1), num(0), None, num(0)];
        let text: String = paras.iter().map(|_| "x").collect::<Vec<_>>().join("\n");
        let units: Vec<u16> = text.encode_utf16().collect();
        let blocks = paras.iter().enumerate().map(|(i, p)| (i * 2, *p)).collect();
        let doc = Doc { fmt: vec![(false, false); units.len()], units, pos: HashMap::new(), ids: Vec::new(), blocks, text_pos: (-468.0, 234.0), width: 936.0, text_width: 936.0, keys: HashMap::new(), pics: HashMap::new() };
        let lay = doc.layout().unwrap();
        assert_eq!(lay.blocks.iter().map(|b| b.number).collect::<Vec<_>>(), [1, 2, 1, 2, 3, -1, 1]);
        let labels: Vec<String> = doc
            .prims(&lay)
            .into_iter()
            .filter_map(|p| match p {
                crate::template::Prim::Text { text, .. } if text.ends_with('.') => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["1.", "2.", "a.", "b.", "3.", "1."]);
    }

    /// rmscene's Bold_Heading_Bullet_Normal: a Sans 36 heading, a Serif 64 title, a bullet item
    /// with its marker, plain text. Needs the app's fonts.
    #[test]
    fn styled_paragraphs_draw_in_their_faces() {
        if fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Bold_Heading_Bullet_Normal.rm");
        let s = crate::scene::Scene::from_file(&lines::File::read(&std::fs::read(p).unwrap()).unwrap());
        let t = s.text.as_ref().expect("root text");
        let runs: Vec<(&str, &str)> = t
            .prims
            .iter()
            .filter_map(|p| match p {
                crate::template::Prim::Text { text, file, .. } => Some((text.as_str(), *file)),
                _ => None,
            })
            .collect();
        assert!(runs.contains(&("A", "reMarkableSans-Medium.ttf")), "{runs:?}");
        assert!(runs.contains(&("new line", "reMarkableSerifSmall-Regular.ttf")), "{runs:?}");
        assert!(runs.contains(&("\u{2022}", "reMarkableSans-Regular.ttf")), "{runs:?}");
        let b = t.bounds.unwrap();
        assert_eq!((b.0, b.1, b.2), (-468.0, 234.0, 468.0));
    }

    /// The text cursor and hit test agree: every position's cursor point hits that position,
    /// and the selection of the whole text covers every line. Needs the app's fonts.
    #[test]
    fn cursor_points_hit_their_positions() {
        if fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Bold_Heading_Bullet_Normal.rm");
        let f = lines::File::read(&std::fs::read(p).unwrap()).unwrap();
        let rt = f.blocks.iter().find_map(|b| match &b.body {
            lines::BlockBody::RootText(t) => Some(t.clone()),
            _ => None,
        });
        let d = Doc::from_root(&rt.unwrap(), &|_| [0; 16]);
        let lay = d.layout().expect("layout");
        let n = d.units.len();
        for i in 0..=n {
            let (x, y, h) = d.cursor_at(&lay, i);
            assert!(h > 0.0, "{i}");
            assert_eq!(d.hit(&lay, x, y + h / 2.0), i, "position {i}");
        }
        let lines: usize = lay.blocks.iter().map(|b| b.lines.len()).sum();
        assert_eq!(d.selection_rects(&lay, 0, n).len(), lines);
    }

    /// QUuid(QAnyStringView): braces optional, case ignored, anything after the 36th digit
    /// position ignored, anything malformed the null UUID; the key comes back in stored order.
    #[test]
    fn inline_keys_parse_as_quuid() {
        let k: [u8; 16] = std::array::from_fn(|i| i as u8 * 17);
        let b = crate::images::braced(&k);
        assert_eq!(inline_key(&b), k);
        assert_eq!(inline_key(&b[1..37]), k, "no braces");
        assert_eq!(inline_key(&b.to_uppercase()), k);
        assert_eq!(inline_key(&format!("{b}trailing")), k);
        assert_eq!(inline_key("nonsense"), [0; 16]);
        assert_eq!(inline_key(&b.replace('-', "")), [0; 16], "dashes are required");
        assert_eq!(inline_key(&b[..30]), [0; 16], "too short");
        // The canonical text is the stored bytes reversed.
        assert!(b.starts_with("{ffeeddcc-"), "{b}");
    }

    /// A doc of "ab\n", one object keyed `K`, "\ncd" (IDs 16 to 23: the first newline 18,
    /// the object 19), with `pic` behind K and the given paragraph formats.
    fn inline_doc(pic: Option<(u32, u32)>, formats: &[(Id, u8, u8, u32)]) -> Doc {
        const K: [u8; 16] = [9; 16];
        let key = crate::images::braced(&K);
        let d = doc(&[("ab\n", 0, 0), (&key, 0xffff_ffff, 0), ("\ncd", 0, 0)], formats);
        let p = pic.map(|(w, h)| Arc::new(Pixmap::new(w, h).unwrap()));
        d.with_pictures(&|k| (*k == K).then(|| p.clone()).flatten())
    }

    /// images.md 4 with Qt's getSize and layout_helper: the object is qRound(textWidth) wide
    /// and qRound(width * h / w) tall, sits on the baseline, its line has no text metrics
    /// (ascent h, descent 0, leading -1, so h - 1 tall), and everything below moves down. A
    /// missing picture is an object of width -1 and a line of height 0. Needs the app's fonts.
    #[test]
    fn inline_pictures_lay_out_as_objects() {
        if fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let h_plain = PaintFont::get("reMarkableSans-Regular.ttf").unwrap().face.height(32.0);
        let d = inline_doc(Some((100, 50)), &[]);
        let lay = d.layout().unwrap();
        let b = &lay.blocks[1];
        assert_eq!(b.adv, [936.0]);
        assert_eq!(b.lines.len(), 1);
        let l = &b.lines[0];
        assert_eq!((l.ascent, l.step), (468.0, 467.0));
        assert!((l.h - (467.0 + 0.2 * h_plain)).abs() < 1e-9, "{}", l.h);
        let imgs = d.images(&lay);
        assert_eq!(imgs.len(), 1);
        let (x0, y0) = d.origin();
        let r = imgs[0].1;
        assert_eq!((r.0, r.2, r.3), (x0 + MARGIN, 936.0, 468.0));
        assert!((r.1 - (y0 + l.top)).abs() < 1e-9, "{r:?}");
        assert_eq!(lay.blocks[2].lines[0].top, l.top + l.h + 24.0);
        // The object is one cursor position: before it at the line start, after it at its
        // right edge.
        assert_eq!(d.cursor_at(&lay, 3).0, x0 + MARGIN);
        assert_eq!(d.cursor_at(&lay, 4).0, x0 + MARGIN + 936.0);
        // The same text without the picture: a zero-size object.
        let none = inline_doc(None, &[]);
        let nl = none.layout().unwrap();
        assert_eq!(nl.blocks[1].adv, [-1.0]);
        assert_eq!(nl.blocks[1].lines[0].step, 0.0);
        assert!(none.images(&nl).is_empty());
        // Ink anchored to "c" sits lower by the picture's line.
        let (c_with, c_without) = (d.char_pos(&lay, 5).1, none.char_pos(&nl, 5).1);
        assert!((c_with - c_without - 467.0).abs() < 1e-9, "{c_with} {c_without}");
        // Code 12 (ImageBlock) gives the line 20 px of distance.
        let blk = inline_doc(Some((100, 50)), &[(id(18), 12, 0, 0)]);
        let bl = blk.layout().unwrap();
        assert_eq!(bl.blocks[1].lines[0].h, 487.0);
    }

    /// An object that does not fit after text on its line breaks before it (the object is a
    /// break opportunity and alone it may overflow), and text after it breaks after it.
    #[test]
    fn an_inline_picture_takes_its_own_line() {
        if fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        const K: [u8; 16] = [3; 16];
        let key = crate::images::braced(&K);
        let p = Arc::new(Pixmap::new(10, 10).unwrap());
        let d = doc(&[("ab", 0, 0), (&key, 0xffff_ffff, 0), ("cd", 0, 0)], &[]).with_pictures(&|k| (*k == K).then(|| p.clone()));
        let lay = d.layout().unwrap();
        let ranges: Vec<(usize, usize)> = lay.blocks[0].lines.iter().map(|l| (l.ls, l.le)).collect();
        assert_eq!(ranges, [(0, 2), (2, 3), (3, 5)]);
        // The text line after the picture keeps the font's metrics; the picture's line is
        // 936 - 1 tall.
        assert_eq!(lay.blocks[0].lines[1].step, 935.0);
        assert!(lay.blocks[0].lines[2].ascent < 40.0);
    }

    #[test]
    fn wrapping_breaks_after_spaces_and_hangs_them() {
        let t: Vec<u16> = "ab cd ef".encode_utf16().collect();
        let a = vec![10.0; t.len()];
        assert_eq!(wrap_lines(&t, &a, 45.0), [(0, 3), (3, 6), (6, 8)]);
        assert_eq!(wrap_lines(&t, &a, 50.0), [(0, 6), (6, 8)]);
        let long: Vec<u16> = "abcdef".encode_utf16().collect();
        assert_eq!(wrap_lines(&long, &[10.0; 6], 25.0), [(0, 2), (2, 4), (4, 6)]);
    }
}
