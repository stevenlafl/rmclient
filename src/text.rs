//! A page's root text, laid out the way the app's QTextDocument does, for character positions
//! (docs/traces/anchors.md sections 3 and 5). Anchored groups are placed from these.
//!
//! The fonts are the app's own (reMarkable Sans and Serif Small). They are not part of this
//! repo: they are read at run time from the installer scripts/extract.sh unpacks, or from
//! RMCLIENT_APP_RESOURCES. Without them there is no layout, and anchored ink draws unshifted.

use crate::crdt::{self, Entry};
use crate::lines::{self, Id};
use harfrust::{Buffer, Direction, Font, ShapeOptions, ShaperFont, shape};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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

pub struct Fonts {
    sans: Face,
    sans_medium: Face,
    serif: Face,
}

/// The app's fonts, loaded once. None when they are not on this machine.
pub fn fonts() -> Option<&'static Fonts> {
    static F: OnceLock<Option<Fonts>> = OnceLock::new();
    F.get_or_init(|| {
        let dir = resources_dir()?;
        let f = Fonts {
            sans: Face::load(&dir.join("reMarkableSans-Regular.ttf"))?,
            sans_medium: Face::load(&dir.join("reMarkableSans-Medium.ttf"))?,
            serif: Face::load(&dir.join("reMarkableSerifSmall-Regular.ttf"))?,
        };
        log::info!("text layout fonts from {}", dir.display());
        Some(f)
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

/// RMCLIENT_APP_RESOURCES, else the newest extracted/<version>/qrc of this checkout.
pub(crate) fn resources_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("RMCLIENT_APP_RESOURCES") {
        return Some(d.into());
    }
    let ex = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted");
    let mut v: Vec<PathBuf> = std::fs::read_dir(ex).ok()?.flatten().map(|e| e.path().join("qrc")).filter(|p| p.is_dir()).collect();
    v.sort_by_key(|p| {
        let ver = p.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ver.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>()
    });
    let d = v.pop();
    if d.is_none() {
        log::info!("no app fonts (run scripts/extract.sh or set RMCLIENT_APP_RESOURCES): typed text is not laid out");
    }
    d
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum LineHeight {
    /// LineDistanceHeight with this distance (h = the plain font's height).
    Distance(f64),
    Single,
}

#[derive(Clone, Copy, Debug)]
struct Style {
    face: u8, // 0 Sans, 1 Sans Medium, 2 Serif Small
    px: f64,
    top: f64,
    line: LineHeight,
}

/// The paragraph style table (FUN_140a3c480), keyed by the older u8 paragraph code
/// (FUN_140a92600). Inline bold and italic fonts are not traced; runs use the block's font.
fn style(code: Option<u8>, h_plain: f64) -> Style {
    let plain = Style { face: 0, px: 32.0, top: 24.0, line: LineHeight::Distance(0.2 * h_plain) };
    match code {
        Some(2) => Style { face: 2, px: 64.0, top: 88.0, line: LineHeight::Single },
        Some(3) => Style { face: 1, px: 36.0, top: 40.0, line: LineHeight::Single },
        Some(12) => Style { line: LineHeight::Distance(20.0), ..plain },
        _ => plain,
    }
}

/// The text in document order: UTF-16 units with the ID of each, and where each known ID sits.
pub struct Doc {
    units: Vec<u16>,
    /// ID to its visual index (deleted IDs: the count of live units before their run).
    pos: HashMap<Id, usize>,
    /// Block starts (index of the first unit) and each block's paragraph code.
    blocks: Vec<(usize, Option<u8>)>,
    pub text_pos: (f64, f64),
    pub width: f64,
    pub text_width: f64,
}

impl Doc {
    pub fn from_root(rt: &lines::RootText, uuid: &dyn Fn(u16) -> [u8; 16]) -> Doc {
        let items: Vec<&lines::TextItem> = rt.text.as_ref().and_then(|t| t.items.as_ref()).map(|i| i.items.iter().collect()).unwrap_or_default();
        let units_of = |it: &lines::TextItem| -> Vec<u16> {
            it.value.as_ref().map(|v| v.text.text().encode_utf16().collect()).unwrap_or_default()
        };
        // Run lengths: deleted length if set, else 1 for a format item, else the string length.
        let mut entries = Vec::new();
        let mut idx = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let Some(id) = it.id else { continue };
            let del = u64::from(it.deleted_length.unwrap_or(0));
            let n = units_of(it).len() as u64;
            let len = if del > 0 { del } else if n == 0 { 1 } else { n };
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
        let mut ids = Vec::new();
        let mut pos = HashMap::new();
        for s in segs {
            let e = entries[s.entry];
            let it = items[idx[s.entry]];
            let text = units_of(it);
            for k in s.off..s.off + s.len {
                let id = Id { author: e.id.author, counter: e.id.counter + k };
                // Format items hold no character (inferred: findVisualPositions' non-string
                // branch was not read).
                if e.deleted || text.is_empty() {
                    pos.insert(id, units.len());
                } else if let Some(&u) = text.get(k as usize) {
                    pos.insert(id, units.len());
                    units.push(u);
                    ids.push(id);
                }
            }
        }
        // Paragraph formats name the '\n' that starts their block; the first block is 0:0
        // (inferred from the fixtures).
        let mut fmt: HashMap<Id, u8> = HashMap::new();
        for e in rt.text.as_ref().and_then(|t| t.formats.as_ref()).map(|f| f.entries.as_slice()).unwrap_or_default() {
            if let Some(f) = &e.format
                && f.field2.unwrap_or(0) == 0
                && let Some(s) = f.style
            {
                fmt.insert(e.char_id, s);
            }
        }
        let mut blocks = vec![(0, fmt.get(&Id::default()).copied())];
        for (i, &u) in units.iter().enumerate() {
            if u == u16::from(b'\n') {
                blocks.push((i + 1, fmt.get(&ids[i]).copied()));
            }
        }
        let width = match rt.field5.as_ref().and_then(|f| f.value.as_ref()).and_then(|v| v.value) {
            Some(w) if w > 0.0 => f64::from(w),
            _ => f64::from(rt.width.unwrap_or(0.0).max(0.0)),
        };
        // Width 0: the preferred layout decides (Narrow 936, Wide 1152); scene +0x170 is not
        // read here, so Narrow is assumed.
        let text_width = if width > 0.0 { width } else { 936.0 };
        let text_pos = rt.pos.as_ref().map(|p| (p.v[0], p.v[1])).unwrap_or((0.0, 0.0));
        Doc { units, pos, blocks, text_pos, width, text_width }
    }

    /// FUN_140972cf0: 0xfffffffffffe is -1, 0xffffffffffff the length, else the ID's index.
    pub fn index_of(&self, id: Id) -> Option<i64> {
        match id.counter {
            0xfffffffffffe => Some(-1),
            0xffffffffffff => Some(self.units.len() as i64),
            _ => self.pos.get(&id).map(|&p| p as i64),
        }
    }

    pub fn has(&self, id: Id) -> bool {
        self.index_of(id).is_some()
    }

    /// Lays the text out and returns the position of character `i` (FUN_1409342a0): its left
    /// edge and the baseline of its line, in scene units. `i` is clamped to [0, len - 1],
    /// with len = characterCount() - 1 = the unit count.
    pub fn char_pos(&self, f: &Fonts, i: i64) -> (f64, f64) {
        let len = self.units.len() as i64;
        let i = i.min(len - 1).max(0) as usize;
        let x0 = self.text_pos.0 + (self.width - self.text_width) * 0.5;
        let h_plain = f.sans.height(32.0);
        let wrap = self.text_width - 2.0 * MARGIN;
        let mut y = MARGIN;
        for (b, &(start, code)) in self.blocks.iter().enumerate() {
            let end = self.blocks.get(b + 1).map(|n| n.0 - 1).unwrap_or(self.units.len());
            let st = style(code, h_plain);
            let face = match st.face {
                1 => &f.sans_medium,
                2 => &f.serif,
                _ => &f.sans,
            };
            if b > 0 {
                y += st.top;
            }
            let text = &self.units[start..end];
            let adv = face.advances(text, st.px);
            let lines = wrap_lines(text, &adv, wrap);
            let raw = (face.height(st.px) + face.leading(st.px)).ceil();
            let lh = match st.line {
                LineHeight::Distance(d) => raw + d,
                LineHeight::Single => raw,
            };
            // The block holds its text and its separator (the '\n' at `end`).
            let in_block = i >= start && i <= end;
            for (n, &(ls, le)) in lines.iter().enumerate() {
                let j = i.wrapping_sub(start);
                if in_block && (j < le || n == lines.len() - 1) && j >= ls {
                    let x: f64 = adv[ls..j.min(adv.len())].iter().sum();
                    return (x0 + MARGIN + x, self.text_pos.1 + y + face.ascent(st.px));
                }
                y += lh;
            }
        }
        (x0, self.text_pos.1)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
