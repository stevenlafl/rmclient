// Port of Qt 6.10.3 qtbase/src/gui/text/qtextengine.cpp: QTextEngine::shapeText,
// shapeTextWithHarfbuzzNG and applyVisibilityRules, with qharfbuzzng.cpp's font setup
// (_hb_qt_font_create, the Qt font funcs), over a QFontEngineMulti (qfontengine.cpp:
// stringToCMap): each character the matched font lacks comes from the first fallback engine
// that has it, and the item is shaped in runs per engine. HarfBuzz is harfrust.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Refused rather than approximated: a character no registered font has, unless FontDb::complete
// says the registered fonts are all there are (Qt then shows the matched font's notdef glyph),
// and the Lowercase/Uppercase/SmallCaps item flags. Letter and word
// spacing are not applied yet.

use crate::fixed::Fixed;
use crate::font::Engine;
use crate::fontdb::FontDb;
use crate::itemize::{Flags, ScriptItem};
use crate::line::{Item, ItemKind, VAlign};
use crate::script_tags::QT_SCRIPT_TO_HB;
use crate::unicode::{self as u, properties};
use harfrust::{Buffer, Direction, Feature, GlyphId, Language, Script, ShapeOptions, ShaperFont, Tag};

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// A character no registered font has a glyph for: its UTF-16 position and code point.
    /// Debug prints the code point as U+XXXX, since it ends up in the import error.
    Fallback(usize, CodePoint),
    /// HarfBuzz refused the run starting at this UTF-16 position.
    Shaping(usize),
    /// Loading a fallback engine failed.
    Font(crate::fontdb::Unsupported),
    /// An item that needs case conversion.
    Case,
}

#[derive(PartialEq, Eq)]
pub struct CodePoint(pub u32);

impl std::fmt::Debug for CodePoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "U+{:04X} {:?}, in no registered font", self.0, char::from_u32(self.0).unwrap_or('\u{fffd}'))
    }
}

/// QFontEngine::isIgnorableChar (emoji segmenter enabled).
fn is_ignorable(c: u32) -> bool {
    c == 0x2028 || c == 0x0a || c == 0x0d || c == 0x2029 || (c & 0xfff0) == 0xfe00 || properties(c).category == 9
}

/// The Qt font funcs (_hb_qt_font_get_*): cmap through the engine, advances from recalcAdvances.
struct QtFuncs<'e>(&'e Engine);

impl harfrust::FontFuncs for QtFuncs<'_> {
    fn nominal_glyph(&self, _: &ShaperFont, c: u32) -> Option<GlyphId> {
        let g = self.0.glyph_index(c);
        (g != 0).then(|| GlyphId::new(g))
    }
    fn variation_glyph(&self, _: &ShaperFont, c: u32, _vs: u32) -> Option<GlyphId> {
        let g = self.0.glyph_index(c);
        (g != 0).then(|| GlyphId::new(g))
    }
    fn glyph_h_advance(&self, _: &ShaperFont, glyph: GlyphId) -> i32 {
        self.0.advance(glyph.to_u32()).0
    }
}

/// hb_buffer_add_utf16's code point at `i`: a pair, or U+FFFD for a lone surrogate.
fn code_point(s: &[u16], i: usize) -> (u32, usize) {
    let c = s[i] as u32;
    if u::is_high_surrogate(c) {
        if i + 1 < s.len() && u::is_low_surrogate(s[i + 1] as u32) {
            return (u::surrogate_to_ucs4(c, s[i + 1] as u32), 2);
        }
        return (0xfffd, 1);
    }
    if u::is_low_surrogate(c) {
        return (0xfffd, 1);
    }
    (c, 1)
}

/// QFontEngineMulti::stringToCMap with GlyphIndicesOnly: per code point, the slot of the engine
/// whose glyph it gets (0 the matched font). Characters at `i` start at `s[i]`; the result has one
/// entry per UTF-16 unit, the second unit of a pair repeating the first.
fn map_engines(s: &[u16], start: usize, end: usize, db: &mut FontDb, multi: usize) -> Result<Vec<usize>, Unsupported> {
    let mut out = vec![0usize; end - start];
    let mut last_fallback: Option<usize> = None;
    let mut i = start;
    while i < end {
        let (c, n) = code_point(&s[..end], i);
        let e0 = db.multi_engine0(multi);
        let mut slot = 0;
        let mut found = db.engine(e0).glyph_index(c) != 0;
        // ZWJ or ZWNJ after a fallback glyph tries that fallback first.
        if let Some(x) = last_fallback.filter(|_| c == 0x200d || c == 0x200c) {
            let e = db.multi_engine(multi, x).expect("a fallback that gave a glyph");
            if db.engine(e).glyph_index(c) != 0 {
                slot = x;
                found = true;
            } else {
                last_fallback = None;
            }
        } else {
            last_fallback = None;
        }
        if !found && !is_ignorable(c) {
            let n_slots = db.multi_slots(multi).min(255);
            for x in 1..=n_slots {
                let Some(e) = db.ensure_multi_engine(multi, x).map_err(Unsupported::Font)? else { continue };
                if db.engine(e).glyph_index(c) != 0 {
                    slot = x;
                    found = true;
                    last_fallback = Some(x);
                    break;
                }
            }
            if !found && !db.complete {
                return Err(Unsupported::Fallback(i, CodePoint(c)));
            }
        }
        for k in 0..n {
            out[i - start + k] = slot;
        }
        i += n;
    }
    Ok(out)
}

/// QTextEngine::shapeText for a text item: returns the item with its glyph layout. `s` is the
/// whole block string; the item covers s[si.position..si.position + len]. `multi` is the item's
/// QFontEngineMulti (FontDb::multi_for); a glyph from fallback slot x carries x in its high byte.
pub fn shape_text(s: &[u16], si: &ScriptItem, len: usize, db: &mut FontDb, multi: usize) -> Result<Item, Unsupported> {
    if si.flags != Flags::None && si.flags <= Flags::SmallCaps {
        return Err(Unsupported::Case);
    }
    let start = si.position;
    let end = start + len;
    let slots = map_engines(s, start, end, db, multi)?;
    // The item boundaries: a new run wherever the engine changes, and the item's height metrics
    // the maximum over the engines used.
    let e0 = db.engine(db.multi_engine0(multi));
    let (mut ascent, mut descent, mut leading) = (e0.ascent(), e0.descent(), e0.leading());
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (k, &x) in slots.iter().enumerate() {
        if runs.last().is_none_or(|r| r.1 != x) {
            runs.push((start + k, x));
            if x != 0 {
                let e = db.engine(db.multi_engine(multi, x).expect("loaded"));
                ascent = ascent.max(e.ascent());
                descent = descent.max(e.descent());
                leading = leading.max(e.leading());
            }
        }
    }

    let mut glyphs = Vec::new();
    let mut advances = Vec::new();
    let mut cluster_start = Vec::new();
    let mut dont_print = Vec::new();
    let mut log_clusters = vec![0u16; len];
    for (r, &(run_start, x)) in runs.iter().enumerate() {
        let run_end = runs.get(r + 1).map_or(end, |n| n.0);
        let engine = db.engine(db.multi_engine(multi, x).expect("loaded"));
        shape_run(s, si, start, run_start, run_end, engine, x, &mut glyphs, &mut advances, &mut cluster_start, &mut dont_print, &mut log_clusters)?;
    }
    let width = advances.iter().zip(&dont_print).fold(Fixed::ZERO, |w, (a, d)| if *d { w } else { w + *a });
    Ok(Item {
        position: start,
        kind: if si.flags == Flags::LineOrParagraphSeparator { ItemKind::LineOrParagraphSeparator } else { ItemKind::Text },
        font: multi,
        ascent,
        descent,
        leading,
        width,
        valign: VAlign::Normal,
        glyphs,
        advances,
        dont_print,
        cluster_start,
        log_clusters,
    })
}

/// One engine's part of shapeTextWithHarfbuzzNG: s[run_start..run_end] with up to five
/// characters of context either side from the whole block string, as hb_buffer_add_utf16 takes.
#[allow(clippy::too_many_arguments)]
fn shape_run(
    s: &[u16],
    si: &ScriptItem,
    item_start: usize,
    start: usize,
    end: usize,
    engine: &Engine,
    slot: usize,
    glyphs: &mut Vec<u32>,
    advances: &mut Vec<Fixed>,
    cluster_start: &mut Vec<bool>,
    dont_print: &mut Vec<bool>,
    log_clusters: &mut [u16],
) -> Result<(), Unsupported> {
    let len = end - start;
    let glyphs_shaped = glyphs.len();
    let mut buffer = Buffer::new();
    let mut pre = Vec::new();
    let mut k = start;
    while k > 0 && pre.len() < 5 {
        k -= 1;
        let c = if u::is_low_surrogate(s[k] as u32) && k > 0 && u::is_high_surrogate(s[k - 1] as u32) {
            k -= 1;
            u::surrogate_to_ucs4(s[k] as u32, s[k + 1] as u32)
        } else {
            code_point(s, k).0
        };
        pre.push(c);
    }
    pre.reverse();
    buffer.set_pre_context_codepoints(&pre);
    let mut i = start;
    while i < end {
        let (c, n) = code_point(&s[..end], i);
        buffer.push(c, (i - start) as u32);
        i += n;
    }
    let mut post = Vec::new();
    let mut k = end;
    while k < s.len() && post.len() < 5 {
        let (c, n) = code_point(s, k);
        post.push(c);
        k += n;
    }
    buffer.set_post_context_codepoints(&post);
    buffer.set_direction(if si.bidi_level % 2 == 1 { Direction::RightToLeft } else { Direction::LeftToRight });
    let tag = QT_SCRIPT_TO_HB.get(si.script as usize).copied().unwrap_or(*b"Zyyy");
    buffer.set_script(Script::from_iso15924_tag(Tag::new(&tag)));
    // hb_language_get_default: the C runtime locale, which nothing on Windows changes from "C".
    buffer.set_language("c".parse::<Language>().ok());

    let px = Fixed::from_real(engine.pixel_size).0;
    let funcs = QtFuncs(engine);
    let font = ShaperFont::new(&engine.face.hb).with_scale_separate(px, -px).with_font_funcs(Some(&funcs));
    let features = [Feature::new(Tag::new(b"kern"), 1, ..)];
    harfrust::shape(&font, &mut buffer, ShapeOptions::new().features(&features)).map_err(|_| Unsupported::Shaping(start))?;
    // HB_DIRECTION_IS_BACKWARD: Qt keeps glyphs in logical order (qtextengine.cpp:1712-1713).
    if si.bidi_level % 2 == 1 {
        buffer.reverse();
    }

    let infos = buffer.glyph_infos();
    let positions = buffer.glyph_positions();
    let log = &mut log_clusters[start - item_start..end - item_start];
    let first = glyphs.len();
    if infos.is_empty() {
        // Harfbuzz gave no glyph: a placeholder.
        glyphs.push(0);
        advances.push(Fixed::ZERO);
        cluster_start.push(true);
        dont_print.push(true);
        for l in log.iter_mut() {
            *l = glyphs_shaped as u16;
        }
    } else {
        let mut str_pos = 0usize;
        let mut last_cluster = u32::MAX;
        let mut last_glyph_pos = 0u16;
        for (gi, (info, pos)) in infos.iter().zip(positions).enumerate() {
            glyphs.push(info.glyph_id);
            advances.push(Fixed(pos.x_advance));
            dont_print.push(false);
            let cluster = info.cluster;
            if last_cluster != cluster {
                cluster_start.push(true);
                if last_cluster != u32::MAX {
                    let mut j = last_cluster;
                    while j < cluster && str_pos < len {
                        log[str_pos] = last_glyph_pos;
                        str_pos += 1;
                        j += 1;
                    }
                }
                last_glyph_pos = (gi + glyphs_shaped) as u16;
                last_cluster = cluster;
                let at = first + gi;
                apply_visibility_rules(s[start + str_pos], at, glyphs, advances, dont_print, engine);
            } else {
                cluster_start.push(false);
            }
        }
        while str_pos < len {
            log[str_pos] = last_glyph_pos;
            str_pos += 1;
        }
    }
    if slot != 0 {
        for g in &mut glyphs[first..] {
            *g |= (slot as u32) << 24;
        }
    }
    if !engine.supports_sub_pixel_positions() {
        for a in &mut advances[first..] {
            *a = a.round();
        }
    }
    Ok(())
}

/// applyVisibilityRules.
fn apply_visibility_rules(ucs: u16, at: usize, glyphs: &mut [u32], advances: &mut [Fixed], dont_print: &mut [bool], engine: &Engine) {
    match ucs {
        0x0a | 0x0c | 0x0d | 0x2028 | 0x2029 => dont_print[at] = true,
        0x00ad => {
            // Not a symbol font: the soft hyphen shows a hyphen if the line breaks there.
            let mut g = engine.glyph_index(0x2d);
            if g == 0 {
                g = engine.glyph_index(0x2010);
            }
            if g == 0 {
                g = engine.glyph_index(0xad);
            }
            glyphs[at] = g;
            if g != 0 {
                advances[at] = engine.advance(g);
            }
            dont_print[at] = true;
        }
        _ => {}
    }
}
