// Port of Qt 6.10.3 qtbase/src/gui/text/qtextengine.cpp: QTextEngine::shapeText,
// shapeTextWithHarfbuzzNG and applyVisibilityRules, with qharfbuzzng.cpp's font setup
// (_hb_qt_font_create, the Qt font funcs), for one font engine. HarfBuzz is harfrust.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Refused rather than approximated: characters the font lacks (Qt's QFontEngineMulti would
// take them from a Windows fallback font) and the Lowercase/Uppercase/SmallCaps item flags.
// Letter and word spacing are not applied yet.

use crate::fixed::Fixed;
use crate::font::Engine;
use crate::itemize::{Flags, ScriptItem};
use crate::line::{Item, ItemKind, VAlign};
use crate::script_tags::QT_SCRIPT_TO_HB;
use crate::unicode::{self as u, properties};
use harfrust::{Buffer, Direction, Feature, GlyphId, Language, Script, ShapeOptions, ShaperFont, Tag};

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// A character the font has no glyph for, at this UTF-16 position.
    Fallback(usize),
    /// An item that needs case conversion.
    Case,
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

/// QTextEngine::shapeText for a text item: returns the item with its glyph layout.
/// `s` is the whole block string; the item covers s[si.position..si.position + len].
pub fn shape_text(s: &[u16], si: &ScriptItem, len: usize, engine: &Engine, font_index: usize) -> Result<Item, Unsupported> {
    if si.flags != Flags::None && si.flags <= Flags::SmallCaps {
        return Err(Unsupported::Case);
    }
    let start = si.position;
    let end = start + len;
    // QFontEngineMulti::stringToCMap: anything the font lacks would come from a fallback engine.
    let mut i = start;
    while i < end {
        let (c, n) = code_point(&s[..end], i);
        if engine.glyph_index(c) == 0 && !is_ignorable(c) {
            return Err(Unsupported::Fallback(i));
        }
        i += n;
    }

    // shapeTextWithHarfbuzzNG
    let mut buffer = Buffer::new();
    let mut pre = Vec::new();
    let mut k = start;
    while k > 0 && pre.len() < 5 {
        k -= 1;
        let (c, n) = if u::is_low_surrogate(s[k] as u32) && k > 0 && u::is_high_surrogate(s[k - 1] as u32) {
            k -= 1;
            (u::surrogate_to_ucs4(s[k] as u32, s[k + 1] as u32), 2)
        } else {
            code_point(s, k)
        };
        let _ = n;
        pre.push(c);
    }
    pre.reverse();
    buffer.set_pre_context_codepoints(&pre);
    let mut i = start;
    while i < end {
        let (c, n) = code_point(&s[..end], i);
        buffer.push(c, i as u32);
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
    harfrust::shape(&font, &mut buffer, ShapeOptions::new().features(&features)).map_err(|_| Unsupported::Fallback(start))?;
    // HB_DIRECTION_IS_BACKWARD: Qt keeps glyphs in logical order (qtextengine.cpp:1712-1713).
    if si.bidi_level % 2 == 1 {
        buffer.reverse();
    }

    let infos = buffer.glyph_infos();
    let positions = buffer.glyph_positions();
    let mut glyphs = Vec::new();
    let mut advances = Vec::new();
    let mut cluster_start = Vec::new();
    let mut dont_print = Vec::new();
    let mut log_clusters = vec![0u16; len];
    if infos.is_empty() {
        glyphs.push(0);
        advances.push(Fixed::ZERO);
        cluster_start.push(true);
        dont_print.push(true);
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
                        log_clusters[str_pos] = last_glyph_pos;
                        str_pos += 1;
                        j += 1;
                    }
                }
                last_glyph_pos = gi as u16;
                last_cluster = cluster;
                apply_visibility_rules(s[start + str_pos], gi, &mut glyphs, &mut advances, &mut dont_print, engine);
            } else {
                cluster_start.push(false);
            }
        }
        while str_pos < len {
            log_clusters[str_pos] = last_glyph_pos;
            str_pos += 1;
        }
    }
    if !engine.supports_sub_pixel_positions() {
        for a in &mut advances {
            *a = a.round();
        }
    }
    let width = advances.iter().zip(&dont_print).fold(Fixed::ZERO, |w, (a, d)| if *d { w } else { w + *a });
    Ok(Item {
        position: start,
        kind: if si.flags == Flags::LineOrParagraphSeparator { ItemKind::LineOrParagraphSeparator } else { ItemKind::Text },
        font: font_index,
        ascent: engine.ascent(),
        descent: engine.descent(),
        leading: engine.leading(),
        width,
        valign: VAlign::Normal,
        glyphs,
        advances,
        dont_print,
        cluster_start,
        log_clusters,
    })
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
