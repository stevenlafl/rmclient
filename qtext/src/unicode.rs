// Copyright (C) 2020-2022 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/corelib/text/qunicodetables_p.h and the lookup in
// qunicodetables.cpp. SPDX-License-Identifier: LGPL-3.0-only (Qt's code); the tables in data/
// are Qt's generated UCD 17.0 data, Unicode-3.0.

/// QUnicodeTables::Properties, one row of uc_properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Properties {
    pub category: u8,
    pub direction: u8,
    pub emoji_flags: u8,
    pub combining_class: u8,
    pub joining: u8,
    pub digit_value: i8,
    pub mirror_diff: i16,
    pub unicode_version: u8,
    pub east_asian_width: u8,
    pub nf_quick_check: u8,
    pub case_index: u16,
    pub grapheme_break_class: u8,
    pub word_break_class: u8,
    pub line_break_class: u8,
    pub sentence_break_class: u8,
    pub idna_status: u8,
    pub script: u8,
}

static TRIE: &[u8] = include_bytes!("../data/props_trie.bin");
static PROPS: &[u8] = include_bytes!("../data/props.bin");

fn trie(i: usize) -> usize {
    u16::from_le_bytes([TRIE[2 * i], TRIE[2 * i + 1]]) as usize
}

/// qGetProp.
pub fn properties(ucs4: u32) -> Properties {
    let ucs4 = ucs4 as usize;
    let row = if ucs4 < 0x11000 {
        trie(trie(ucs4 >> 5) + (ucs4 & 0x1f))
    } else {
        trie(trie(((ucs4 - 0x11000) >> 8) + 0x880) + (ucs4 & 0xff))
    };
    let f = |k: usize| i16::from_le_bytes([PROPS[36 * row + 2 * k], PROPS[36 * row + 2 * k + 1]]);
    Properties {
        category: f(0) as u8,
        direction: f(1) as u8,
        emoji_flags: f(2) as u8,
        combining_class: f(3) as u8,
        joining: f(4) as u8,
        digit_value: f(5) as i8,
        mirror_diff: f(6),
        unicode_version: f(7) as u8,
        east_asian_width: f(8) as u8,
        nf_quick_check: f(9) as u8,
        case_index: f(10) as u16,
        grapheme_break_class: f(11) as u8,
        word_break_class: f(12) as u8,
        line_break_class: f(13) as u8,
        sentence_break_class: f(14) as u8,
        idna_status: f(15) as u8,
        script: f(16) as u8,
    }
}

/// QChar::Category.
pub mod cat {
    pub const MARK_NON_SPACING: u8 = 0;
    pub const MARK_SPACING_COMBINING: u8 = 1;
    pub const MARK_ENCLOSING: u8 = 2;
    pub const SEPARATOR_SPACE: u8 = 6;
    pub const SEPARATOR_LINE: u8 = 7;
    pub const SEPARATOR_PARAGRAPH: u8 = 8;
    pub const OTHER_NOT_ASSIGNED: u8 = 13;
    pub const PUNCTUATION_INITIAL_QUOTE: u8 = 23;
    pub const PUNCTUATION_FINAL_QUOTE: u8 = 24;
}

/// QChar::Script values used here.
pub mod script {
    pub const UNKNOWN: u8 = 0;
    pub const INHERITED: u8 = 1;
    pub const COMMON: u8 = 2;
    pub const DEVANAGARI: u8 = 11;
    pub const BENGALI: u8 = 12;
    pub const TAMIL: u8 = 16;
    pub const KANNADA: u8 = 18;
    pub const MALAYALAM: u8 = 19;
    pub const SINHALA: u8 = 20;
    pub const THAI: u8 = 21;
    pub const TIBETAN: u8 = 23;
    pub const MYANMAR: u8 = 24;
    pub const KHMER: u8 = 32;
}

/// QUnicodeTables::EastAsianWidth.
pub mod eaw {
    pub const F: u8 = 1;
    pub const H: u8 = 2;
    pub const W: u8 = 5;
}

/// QUnicodeTables::GraphemeBreakClass.
pub mod gb {
    pub const ANY: u8 = 0;
    pub const LF: u8 = 2;
    pub const EXTEND: u8 = 4;
    pub const ZWJ: u8 = 5;
    pub const REGIONAL_INDICATOR: u8 = 6;
    pub const PREPEND: u8 = 7;
    pub const SPACING_MARK: u8 = 8;
    pub const L: u8 = 9;
    pub const V: u8 = 10;
    pub const T: u8 = 11;
    pub const LV: u8 = 12;
    pub const LVT: u8 = 13;
    pub const EXTENDED_PICTOGRAPHIC: u8 = 14;
}

/// QUnicodeTables::LineBreakClass, in Qt's order (the pair table is indexed by it).
#[allow(non_upper_case_globals)]
pub mod lb {
    pub const OP: u8 = 0;
    pub const CL: u8 = 1;
    pub const CP: u8 = 2;
    pub const QU: u8 = 3;
    pub const QU_Pi: u8 = 4;
    pub const QU_Pf: u8 = 5;
    pub const QU_19: u8 = 6;
    pub const GL: u8 = 7;
    pub const NS: u8 = 8;
    pub const EX: u8 = 9;
    pub const SY: u8 = 10;
    pub const IS: u8 = 11;
    pub const PR: u8 = 12;
    pub const PO: u8 = 13;
    pub const NU: u8 = 14;
    pub const AL: u8 = 15;
    pub const HL: u8 = 16;
    pub const ID: u8 = 17;
    pub const IN: u8 = 18;
    pub const HY: u8 = 19;
    pub const WS_HY: u8 = 20;
    pub const HH: u8 = 21;
    pub const BA: u8 = 22;
    pub const WS_BA: u8 = 23;
    pub const HYBA: u8 = 24;
    pub const BB: u8 = 25;
    pub const B2: u8 = 26;
    pub const ZW: u8 = 27;
    pub const CM: u8 = 28;
    pub const WJ: u8 = 29;
    pub const H2: u8 = 30;
    pub const H3: u8 = 31;
    pub const JL: u8 = 32;
    pub const JV: u8 = 33;
    pub const JT: u8 = 34;
    pub const RI: u8 = 35;
    pub const CB: u8 = 36;
    pub const EB: u8 = 37;
    pub const EM: u8 = 38;
    pub const AK: u8 = 39;
    pub const AP: u8 = 40;
    pub const AS: u8 = 41;
    pub const VI: u8 = 42;
    pub const VF: u8 = 43;
    pub const ZWJ: u8 = 44;
    pub const SA: u8 = 45;
    pub const SG: u8 = 46;
    pub const SP: u8 = 47;
    pub const CR: u8 = 48;
    pub const LF: u8 = 49;
    pub const BK: u8 = 50;
}

static CASES: &[u8] = include_bytes!("../data/case.bin");
static SPECIAL_CASE: &[u8] = include_bytes!("../data/special_case.bin");

/// convertCase_helper (qchar.cpp:1596-1608): which is 0 LowerCase, 1 UpperCase, 2 TitleCase,
/// 3 CaseFold. A special mapping is taken only when it is a single unit; otherwise the
/// character stays.
fn convert_case(ucs4: u32, which: usize) -> u32 {
    if ucs4 > 0x10ffff {
        return ucs4;
    }
    let k = 2 * (4 * properties(ucs4).case_index as usize + which);
    let v = i16::from_le_bytes([CASES[k], CASES[k + 1]]);
    let (special, diff) = (v & 1 != 0, (v >> 1) as i32);
    if special {
        let unit = |i: usize| u16::from_le_bytes([SPECIAL_CASE[2 * i], SPECIAL_CASE[2 * i + 1]]) as u32;
        let at = diff as usize;
        return if unit(at) == 1 { unit(at + 1) } else { ucs4 };
    }
    (ucs4 as i32 + diff) as u32
}

/// QChar::toUpper.
pub fn to_upper(ucs4: u32) -> u32 {
    convert_case(ucs4, 1)
}

/// QChar::toLower.
pub fn to_lower(ucs4: u32) -> u32 {
    convert_case(ucs4, 0)
}

/// QChar::isLetterOrNumber: categories Number_DecimalDigit to Number_Other (3 to 5) and
/// Letter_Uppercase to Letter_Other (14 to 18).
pub fn is_letter_or_number(ucs4: u32) -> bool {
    (0x41..=0x7a).contains(&ucs4) && (ucs4 >= 0x61 || ucs4 <= 0x5a)
        || (0x30..=0x39).contains(&ucs4)
        || (ucs4 > 127 && ucs4 <= 0x10ffff && matches!(properties(ucs4).category, 3..=5 | 14..=18))
}

/// QChar::isSpace.
pub fn is_space(ucs4: u32) -> bool {
    const MAX_SEPARATOR_CODEPOINT: u32 = 0x3000;
    ucs4 == 0x20
        || (0x09..=0x0d).contains(&ucs4)
        || (ucs4 > 127
            && (ucs4 == 0x85
                || ucs4 == 0xa0
                || (ucs4 <= MAX_SEPARATOR_CODEPOINT
                    && matches!(properties(ucs4).category, cat::SEPARATOR_SPACE | cat::SEPARATOR_LINE | cat::SEPARATOR_PARAGRAPH))))
}

pub fn is_high_surrogate(u: u32) -> bool {
    (0xd800..0xdc00).contains(&u)
}

pub fn is_low_surrogate(u: u32) -> bool {
    (0xdc00..0xe000).contains(&u)
}

pub fn surrogate_to_ucs4(h: u32, l: u32) -> u32 {
    (h << 10) + l - 0x35fdc00
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_rows() {
        let a = properties('A' as u32);
        assert_eq!((a.category, a.line_break_class, a.script), (14, lb::AL, 3), "Lu, AL, Latin");
        assert_eq!(properties(' ' as u32).line_break_class, lb::SP);
        assert_eq!(properties('\n' as u32).line_break_class, lb::LF);
        assert_eq!(properties(0x201c).category, cat::PUNCTUATION_INITIAL_QUOTE);
        assert_eq!(properties(0x4e00).east_asian_width, eaw::W);
        assert_eq!(properties(0x1f600).grapheme_break_class, gb::EXTENDED_PICTOGRAPHIC);
        assert_eq!(properties(0x10fffd).category, 12, "plane 16 private use");
        assert_eq!((to_upper('a' as u32), to_lower('A' as u32), to_upper('A' as u32)), ('A' as u32, 'a' as u32, 'A' as u32));
        // Simple mappings only: the sharp s and the fi ligature have no single-unit upper case.
        assert_eq!((to_upper(0xdf), to_upper(0xfb01)), (0xdf, 0xfb01));
        assert_eq!((to_upper(0xb5), to_upper(0x10428)), (0x39c, 0x10400), "micro, Deseret");
        // UnicodeData gives U+1F80 the simple upper case U+1F88, but SpecialCasing a two-letter
        // full one, which Qt's table stores as special, so QChar::toUpper keeps U+1F80.
        assert_eq!(to_upper(0x1f80), 0x1f80);
        assert_eq!((to_upper(0x0250), to_lower(0x2c6f)), (0x2c6f, 0x0250), "special-map entries");
        assert!(is_space(0x3000) && is_space(0xa0) && !is_space(0x200b));
        assert_eq!(surrogate_to_ucs4(0xd83d, 0xde00), 0x1f600);
        let sc = |c| properties(c).script;
        assert_eq!(
            [sc(0x915), sc(0x995), sc(0xb95), sc(0xc95), sc(0xd15), sc(0xd9a), sc(0xe01), sc(0xf40), sc(0x1000), sc(0x1780)],
            [script::DEVANAGARI, script::BENGALI, script::TAMIL, script::KANNADA, script::MALAYALAM, script::SINHALA, script::THAI, script::TIBETAN, script::MYANMAR, script::KHMER],
        );
    }
}
