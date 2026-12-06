// Copyright (C) 2020 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/corelib/text/qunicodetools.cpp, namespace Tailored: the
// per-script attribute passes initCharAttributes runs after the default algorithm
// (indicAttributes, thaiAttributes, tibetanAttributes, myanmarAttributes, khmerAttributes,
// charAttributeFunction, getCharAttributes), line for line.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Thai: Qt asks libthai, loaded at run time through QLibrary("thai", 0). The app is the Windows
// build, whose Qt6Core.dll has that code compiled in (QT_CONFIG(library); the strings "thai",
// "th_brk_find_breaks", "th_next_cell", "th_brk_new" and "th_brk_delete" are in it), but no
// thai.dll ships with the app or Windows, so QLibrary::resolve returns null for every symbol,
// LibThai::isInitialized() is false and thaiAssignAttributes returns before touching the
// attributes. thai_attributes ports that path: Thai runs keep the default algorithm's result.

use crate::breaks::CharAttributes;
use crate::unicode::script;

/// Tailored::Form.
mod form {
    pub const INVALID: u8 = 0;
    pub const CONSONANT: u8 = 1;
    pub const NUKTA: u8 = 2;
    pub const HALANT: u8 = 3;
    pub const MATRA: u8 = 4;
    pub const VOWEL_MARK: u8 = 5;
    pub const STRESS_MARK: u8 = 6;
    pub const INDEPENDENT_VOWEL: u8 = 7;
    pub const LENGTH_MARK: u8 = 8;
    pub const CONTROL: u8 = 9;
    pub const OTHER: u8 = 10;
}
use form::*;

const INV: u8 = INVALID;
const CON: u8 = CONSONANT;
const NUK: u8 = NUKTA;
const HAL: u8 = HALANT;
const MAT: u8 = MATRA;
const VMK: u8 = VOWEL_MARK;
const STR: u8 = STRESS_MARK;
const IVW: u8 = INDEPENDENT_VOWEL;
const LEN: u8 = LENGTH_MARK;
const OTH: u8 = OTHER;

/// indicForms, U+0900 to U+0DFF (Qt lists it four per line; same values, sixteen per row here).
#[rustfmt::skip]
static INDIC_FORMS: [u8; 0xe00 - 0x900] = [
    // Devanagari
    INV, VMK, VMK, VMK, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, // 0900
    IVW, IVW, IVW, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0910
    CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0920
    CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, INV, NUK, OTH, MAT, MAT, // 0930
    MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, HAL, INV, INV, // 0940
    OTH, STR, STR, STR, STR, INV, INV, INV, CON, CON, CON, CON, CON, CON, CON, CON, // 0950
    IVW, IVW, VMK, VMK, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0960
    OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, CON, CON, CON, CON, CON, // 0970
    // Bengali
    INV, VMK, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, INV, IVW, // 0980
    IVW, INV, INV, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0990
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 09A0
    CON, INV, CON, INV, INV, INV, CON, CON, CON, CON, INV, INV, NUK, OTH, MAT, MAT, // 09B0
    MAT, MAT, MAT, MAT, MAT, INV, INV, MAT, MAT, INV, INV, MAT, MAT, HAL, CON, INV, // 09C0
    INV, INV, INV, INV, INV, INV, INV, VMK, INV, INV, INV, INV, CON, CON, INV, CON, // 09D0
    IVW, IVW, VMK, VMK, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 09E0
    CON, CON, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 09F0
    // Gurmukhi
    INV, VMK, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, INV, INV, INV, INV, IVW, // 0A00
    IVW, INV, INV, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0A10
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 0A20
    CON, INV, CON, CON, INV, CON, CON, INV, CON, CON, INV, INV, NUK, OTH, MAT, MAT, // 0A30
    MAT, MAT, MAT, INV, INV, INV, INV, MAT, MAT, INV, INV, MAT, MAT, HAL, INV, INV, // 0A40
    INV, INV, INV, INV, INV, INV, INV, INV, INV, CON, CON, CON, CON, INV, CON, INV, // 0A50
    OTH, OTH, INV, INV, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0A60
    STR, STR, CON, CON, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0A70
    // Gujarati
    INV, VMK, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, IVW, // 0A80
    IVW, IVW, INV, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0A90
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 0AA0
    CON, INV, CON, CON, INV, CON, CON, CON, CON, CON, INV, INV, NUK, OTH, MAT, MAT, // 0AB0
    MAT, MAT, MAT, MAT, MAT, MAT, INV, MAT, MAT, MAT, INV, MAT, MAT, HAL, INV, INV, // 0AC0
    OTH, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, // 0AD0
    IVW, IVW, VMK, VMK, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0AE0
    OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0AF0
    // Oriya
    INV, VMK, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, INV, IVW, // 0B00
    IVW, INV, INV, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0B10
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 0B20
    CON, INV, CON, CON, INV, CON, CON, CON, CON, CON, INV, INV, NUK, OTH, MAT, MAT, // 0B30
    MAT, MAT, MAT, MAT, INV, INV, INV, MAT, MAT, INV, INV, MAT, MAT, HAL, INV, INV, // 0B40
    OTH, INV, INV, INV, INV, INV, LEN, LEN, INV, INV, INV, INV, CON, CON, INV, CON, // 0B50
    IVW, IVW, INV, INV, INV, INV, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0B60
    OTH, CON, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0B70
    // Tamil
    INV, INV, VMK, OTH, INV, IVW, IVW, IVW, IVW, IVW, IVW, INV, INV, INV, IVW, IVW, // 0B80
    IVW, INV, IVW, IVW, IVW, CON, INV, INV, INV, CON, CON, INV, CON, INV, CON, CON, // 0B90
    INV, INV, INV, CON, CON, INV, INV, INV, CON, CON, CON, INV, INV, INV, CON, CON, // 0BA0
    CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, INV, INV, INV, MAT, MAT, // 0BB0
    MAT, MAT, MAT, INV, INV, INV, MAT, MAT, MAT, INV, MAT, MAT, MAT, HAL, INV, INV, // 0BC0
    INV, INV, INV, INV, INV, INV, INV, LEN, INV, INV, INV, INV, INV, INV, INV, INV, // 0BD0
    INV, INV, INV, INV, INV, INV, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0BE0
    OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0BF0
    // Telugu
    INV, VMK, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, IVW, IVW, // 0C00
    IVW, INV, IVW, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0C10
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 0C20
    CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, INV, INV, INV, INV, MAT, MAT, // 0C30
    MAT, MAT, MAT, MAT, MAT, INV, MAT, MAT, MAT, INV, MAT, MAT, MAT, HAL, INV, INV, // 0C40
    INV, INV, INV, INV, INV, LEN, MAT, INV, INV, INV, INV, INV, INV, INV, INV, INV, // 0C50
    IVW, IVW, INV, INV, INV, INV, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0C60
    OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0C70
    // Kannada
    INV, INV, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, IVW, IVW, // 0C80
    IVW, INV, IVW, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0C90
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 0CA0
    CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, INV, INV, NUK, OTH, MAT, MAT, // 0CB0
    MAT, MAT, MAT, MAT, MAT, INV, MAT, MAT, MAT, INV, MAT, MAT, MAT, HAL, INV, INV, // 0CC0
    INV, INV, INV, INV, INV, LEN, LEN, INV, INV, INV, INV, INV, INV, INV, CON, INV, // 0CD0
    IVW, IVW, VMK, VMK, INV, INV, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0CE0
    OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0CF0
    // Malayalam
    INV, INV, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, IVW, IVW, // 0D00
    IVW, INV, IVW, IVW, IVW, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0D10
    CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, CON, CON, CON, CON, CON, // 0D20
    CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, INV, INV, INV, MAT, MAT, // 0D30
    MAT, MAT, MAT, MAT, INV, INV, MAT, MAT, MAT, INV, MAT, MAT, MAT, HAL, INV, INV, // 0D40
    INV, INV, INV, INV, INV, INV, INV, MAT, INV, INV, INV, INV, INV, INV, INV, INV, // 0D50
    IVW, IVW, INV, INV, INV, INV, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0D60
    OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0D70
    // Sinhala
    INV, INV, VMK, VMK, INV, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, IVW, // 0D80
    IVW, IVW, IVW, IVW, IVW, IVW, IVW, INV, INV, INV, CON, CON, CON, CON, CON, CON, // 0D90
    CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, CON, // 0DA0
    CON, CON, INV, CON, CON, CON, CON, CON, CON, CON, CON, CON, INV, CON, INV, INV, // 0DB0
    CON, CON, CON, CON, CON, CON, CON, INV, INV, INV, HAL, INV, INV, INV, INV, MAT, // 0DC0
    MAT, MAT, MAT, MAT, MAT, INV, MAT, INV, MAT, MAT, MAT, MAT, MAT, MAT, MAT, MAT, // 0DD0
    INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, INV, // 0DE0
    INV, INV, MAT, MAT, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, OTH, // 0DF0
];

/// form().
fn form(uc: u16) -> u8 {
    if !(0x900..=0xdff).contains(&uc) {
        if uc == 0x25cc {
            return CONSONANT;
        }
        if uc == 0x200c || uc == 0x200d {
            return CONTROL;
        }
        return OTHER;
    }
    INDIC_FORMS[(uc - 0x900) as usize]
}

/* syllables are of the form:

   (Consonant Nukta? Halant)* Consonant Matra? VowelMark? StressMark?
   (Consonant Nukta? Halant)* Consonant Halant
   IndependentVowel VowelMark? StressMark?

   We return syllable boundaries on invalid combinations as well
*/
/// indic_nextSyllableBoundary. Each `break 'finish` is Qt's `goto finish`.
fn indic_next_syllable_boundary(script: u8, s: &[u16], start: usize, end: usize, invalid: &mut bool) -> usize {
    *invalid = false;
    let uc = &s[start..];

    let mut pos = 0usize;
    let mut state = form(uc[pos]);
    pos += 1;

    if state != CONSONANT && state != INDEPENDENT_VOWEL {
        if state != OTHER {
            *invalid = true;
        }
        return pos + start;
    }

    'finish: while pos < end - start {
        let mut new_state = form(uc[pos]);
        match new_state {
            CONTROL => {
                new_state = state;
                if state == HALANT && uc[pos] == 0x200d {
                    // ZWJ
                } else if state == CONSONANT && script == script::BENGALI && uc[pos - 1] == 0x09b0 && uc[pos] == 0x200d {
                    // the control character should be the last char in the item
                } else if state == CONSONANT && script == script::KANNADA && uc[pos - 1] == 0x0cb0 && uc[pos] == 0x200d {
                    // Bengali and Kannada has a special exception for rendering yaphala with ra (to
                    // avoid reph) see http://www.unicode.org/faq/indic.html#15
                } else {
                    pos += 1;
                    break 'finish;
                }
            }
            CONSONANT => {
                if !(state == HALANT && (script != script::SINHALA || uc[pos - 1] == 0x200d)) {
                    break 'finish;
                }
            }
            HALANT => {
                if state == NUKTA || state == CONSONANT {
                } else if script == script::BENGALI && pos == 1 && (uc[0] == 0x0985 || uc[0] == 0x098f) {
                    // Bengali has a special exception allowing the combination Vowel_A/E + Halant + Ya
                } else if script == script::SINHALA && state == MATRA {
                    // Sinhala uses the Halant as a component of certain matras. Allow these, but keep
                    // the state on Matra.
                    pos += 1;
                    continue;
                } else if script == script::MALAYALAM && state == MATRA && uc[pos - 1] == 0x0d41 {
                    pos += 1;
                    continue;
                } else {
                    break 'finish;
                }
            }
            NUKTA => {
                if state != CONSONANT {
                    break 'finish;
                }
            }
            STRESS_MARK | VOWEL_MARK | MATRA => {
                // case StressMark falls through to case VowelMark, which falls through to case Matra.
                let ok = 'case: {
                    if new_state == STRESS_MARK && state == VOWEL_MARK {
                        break 'case true;
                    }
                    if new_state != MATRA && (state == MATRA || state == LENGTH_MARK || state == INDEPENDENT_VOWEL) {
                        break 'case true;
                    }
                    if state == CONSONANT || state == NUKTA {
                        break 'case true;
                    }
                    if state == MATRA {
                        // ### needs proper testing for correct two/three part matras
                        break 'case true;
                    }
                    // the combination Independent_A + Vowel Sign AA is allowed.
                    if script == script::BENGALI && uc[pos] == 0x9be && uc[pos - 1] == 0x985 {
                        break 'case true;
                    }
                    if script == script::TAMIL && state == MATRA {
                        if uc[pos - 1] == 0x0bc6 && (uc[pos] == 0xbbe || uc[pos] == 0xbd7) {
                            break 'case true;
                        }
                        if uc[pos - 1] == 0x0bc7 && uc[pos] == 0xbbe {
                            break 'case true;
                        }
                    }
                    false
                };
                if !ok {
                    break 'finish;
                }
            }
            LENGTH_MARK => {
                if state != MATRA {
                    // ### needs proper testing for correct two/three part matras
                    break 'finish;
                }
            }
            // IndependentVowel, Invalid, Other
            _ => break 'finish,
        }
        state = new_state;
        pos += 1;
    }
    pos + start
}

/// The loop indicAttributes, tibetanAttributes and khmerAttributes share; myanmarAttributes adds
/// lineBreak. Qt's trailing assert(i == boundary) is compiled out of the app's release build.
fn mark_syllables(
    a: &mut [CharAttributes],
    s: &[u16],
    from: usize,
    len: usize,
    line_break: bool,
    next: impl Fn(&[u16], usize, usize, &mut bool) -> usize,
) {
    let end = from + len;
    let a = &mut a[from..];
    let mut i = 0usize;
    while i < len {
        let mut invalid = false;
        let mut boundary = next(s, from + i, end, &mut invalid) - from;
        a[i].grapheme_boundary = true;
        if line_break {
            a[i].line_break = true;
        }

        if boundary > len - 1 {
            boundary = len;
        }
        i += 1;
        while i < boundary {
            a[i].grapheme_boundary = false;
            i += 1;
        }
    }
}

/// indicAttributes.
fn indic_attributes(script: u8, s: &[u16], from: usize, len: usize, a: &mut [CharAttributes]) {
    mark_syllables(a, s, from, len, false, |s, start, end, invalid| {
        indic_next_syllable_boundary(script, s, start, end, invalid)
    });
}

/// thaiAttributes with thaiAssignAttributes returning at `!libThai->isInitialized()` (see the
/// file header): nothing changes.
fn thai_attributes(script: u8, _s: &[u16], _from: usize, _len: usize, _a: &mut [CharAttributes]) {
    debug_assert_eq!(script, script::THAI);
}

/* tibetan syllables are of the form:
    head position consonant
    first sub-joined consonant
    ....intermediate sub-joined consonants (if any)
    last sub-joined consonant
    sub-joined vowel (a-chung U+0F71)
    standard or compound vowel sign (or 'virama' for devanagari transliteration)
*/

// TibetanForm
const T_OTH: u8 = 0;
const T_HEAD: u8 = 1;
const T_SUBC: u8 = 2;
#[allow(dead_code)]
const T_SUBV: u8 = 3; // TibetanSubjoinedVowel: in the enum, never in the table
const T_VOW: u8 = 4;

/// tibetanForm, from U+0F40.
#[rustfmt::skip]
static TIBETAN_FORM: [u8; 0x80] = [
    T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD,
    T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD,
    T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_HEAD, T_OTH, T_OTH, T_OTH, T_OTH,
    T_OTH, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW,
    T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_VOW, T_OTH, T_OTH, T_OTH, T_OTH, T_OTH, T_OTH, T_OTH, T_OTH,
    T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC,
    T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC,
    T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_SUBC, T_OTH, T_OTH, T_OTH,
];

/// tibetan_form.
fn tibetan_form(c: u16) -> u8 {
    if (0x0f40..0x0fc0).contains(&c) { TIBETAN_FORM[(c - 0x0f40) as usize] } else { T_OTH }
}

/// tibetan_nextSyllableBoundary.
fn tibetan_next_syllable_boundary(s: &[u16], start: usize, end: usize, invalid: &mut bool) -> usize {
    let uc = &s[start..];

    let mut pos = 0usize;
    let mut state = tibetan_form(uc[0]);

    pos += 1;

    'finish: {
        if state != T_HEAD {
            if state != T_OTH {
                *invalid = true;
            }
            break 'finish;
        }

        while pos < end - start {
            let new_state = tibetan_form(uc[pos]);
            match new_state {
                T_SUBC | T_SUBV => {
                    if state != T_HEAD && state != T_SUBC {
                        break 'finish;
                    }
                    state = new_state;
                }
                T_VOW => {
                    if state != T_HEAD && state != T_SUBC && state != T_SUBV {
                        break 'finish;
                    }
                }
                // TibetanOther, TibetanHeadConsonant
                _ => break 'finish,
            }
            pos += 1;
        }
    }
    *invalid = false;
    start + pos
}

/// tibetanAttributes.
fn tibetan_attributes(_script: u8, s: &[u16], from: usize, len: usize, a: &mut [CharAttributes]) {
    mark_syllables(a, s, from, len, false, tibetan_next_syllable_boundary);
}

// MymrCharClassValues
const MYMR_CC_RESERVED: i32 = 0;
const MYMR_CC_CONSONANT: i32 = 1; /* Consonant of type 1, that has subscript form */
const MYMR_CC_CONSONANT2: i32 = 2; /* Consonant of type 2, that has no subscript form */
const MYMR_CC_NGA: i32 = 3; /* Consonant NGA */
const MYMR_CC_YA: i32 = 4; /* Consonant YA */
const MYMR_CC_RA: i32 = 5; /* Consonant RA */
const MYMR_CC_WA: i32 = 6; /* Consonant WA */
const MYMR_CC_HA: i32 = 7; /* Consonant HA */
const MYMR_CC_IND_VOWEL: i32 = 8; /* Independent vowel */
const MYMR_CC_ZERO_WIDTH_NJ_MARK: i32 = 9; /* Zero Width non joiner character (0x200C) */
const MYMR_CC_VIRAMA: i32 = 10; /* Subscript consonant combining character */
const MYMR_CC_PRE_VOWEL: i32 = 11; /* Dependent vowel, prebase (Vowel e) */
const MYMR_CC_BELOW_VOWEL: i32 = 12; /* Dependent vowel, prebase (Vowel u, uu) */
const MYMR_CC_ABOVE_VOWEL: i32 = 13; /* Dependent vowel, prebase (Vowel i, ii, ai) */
const MYMR_CC_POST_VOWEL: i32 = 14; /* Dependent vowel, prebase (Vowel aa) */
const MYMR_CC_SIGN_ABOVE: i32 = 15;
const MYMR_CC_SIGN_BELOW: i32 = 16;
const MYMR_CC_SIGN_AFTER: i32 = 17;
const MYMR_CC_ZERO_WIDTH_J_MARK: i32 = 18; /* Zero width joiner character */
const MYMR_CC_COUNT: usize = 19; /* This is the number of character classes */

// MymrCharClassFlags
const MYMR_CF_CLASS_MASK: i32 = 0x0000ffff;
const MYMR_CF_CONSONANT: i32 = 0x01000000; /* flag to speed up comparing */
const MYMR_CF_MEDIAL: i32 = 0x02000000; /* flag to speed up comparing */
const MYMR_CF_IND_VOWEL: i32 = 0x04000000; /* flag to speed up comparing */
const MYMR_CF_DEP_VOWEL: i32 = 0x08000000; /* flag to speed up comparing */
const MYMR_CF_DOTTED_CIRCLE: i32 = 0x10000000; /* add a dotted circle if a character with this flag is the first in a syllable */
const MYMR_CF_VIRAMA: i32 = 0x20000000; /* flag to speed up comparing */
/* position flags */
const MYMR_CF_POS_BEFORE: i32 = 0x00080000;
const MYMR_CF_POS_BELOW: i32 = 0x00040000;
const MYMR_CF_POS_ABOVE: i32 = 0x00020000;
const MYMR_CF_POS_AFTER: i32 = 0x00010000;
const MYMR_CF_AFTER_KINZI: i32 = 0x00100000;

/* Characters that get refrered to by name */
const MYMR_C_SIGN_ZWNJ: u16 = 0x200c;
const MYMR_C_SIGN_ZWJ: u16 = 0x200d;

const MYMR_XX: i32 = MYMR_CC_RESERVED;
const MYMR_C1: i32 = MYMR_CC_CONSONANT | MYMR_CF_CONSONANT | MYMR_CF_POS_BELOW;
const MYMR_C2: i32 = MYMR_CC_CONSONANT2 | MYMR_CF_CONSONANT;
const MYMR_NG: i32 = MYMR_CC_NGA | MYMR_CF_CONSONANT | MYMR_CF_POS_ABOVE;
const MYMR_YA: i32 = MYMR_CC_YA | MYMR_CF_CONSONANT | MYMR_CF_MEDIAL | MYMR_CF_POS_AFTER | MYMR_CF_AFTER_KINZI;
const MYMR_RA: i32 = MYMR_CC_RA | MYMR_CF_CONSONANT | MYMR_CF_MEDIAL | MYMR_CF_POS_BEFORE;
const MYMR_WA: i32 = MYMR_CC_WA | MYMR_CF_CONSONANT | MYMR_CF_MEDIAL | MYMR_CF_POS_BELOW;
const MYMR_HA: i32 = MYMR_CC_HA | MYMR_CF_CONSONANT | MYMR_CF_MEDIAL | MYMR_CF_POS_BELOW;
const MYMR_ID: i32 = MYMR_CC_IND_VOWEL | MYMR_CF_IND_VOWEL;
const MYMR_VI: i32 = MYMR_CC_VIRAMA | MYMR_CF_VIRAMA | MYMR_CF_POS_ABOVE | MYMR_CF_DOTTED_CIRCLE;
const MYMR_DL: i32 = MYMR_CC_PRE_VOWEL | MYMR_CF_DEP_VOWEL | MYMR_CF_POS_BEFORE | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_AFTER_KINZI;
const MYMR_DB: i32 = MYMR_CC_BELOW_VOWEL | MYMR_CF_DEP_VOWEL | MYMR_CF_POS_BELOW | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_AFTER_KINZI;
const MYMR_DA: i32 = MYMR_CC_ABOVE_VOWEL | MYMR_CF_DEP_VOWEL | MYMR_CF_POS_ABOVE | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_AFTER_KINZI;
const MYMR_DR: i32 = MYMR_CC_POST_VOWEL | MYMR_CF_DEP_VOWEL | MYMR_CF_POS_AFTER | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_AFTER_KINZI;
const MYMR_SA: i32 = MYMR_CC_SIGN_ABOVE | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_POS_ABOVE | MYMR_CF_AFTER_KINZI;
const MYMR_SB: i32 = MYMR_CC_SIGN_BELOW | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_POS_BELOW | MYMR_CF_AFTER_KINZI;
const MYMR_SP: i32 = MYMR_CC_SIGN_AFTER | MYMR_CF_DOTTED_CIRCLE | MYMR_CF_AFTER_KINZI;

/// mymrCharClasses, U+1000 to U+105F.
#[rustfmt::skip]
static MYMR_CHAR_CLASSES: [i32; 0x60] = {
    const XX: i32 = MYMR_XX; const C1: i32 = MYMR_C1; const C2: i32 = MYMR_C2; const NG: i32 = MYMR_NG;
    const YA: i32 = MYMR_YA; const RA: i32 = MYMR_RA; const WA: i32 = MYMR_WA; const HA: i32 = MYMR_HA;
    const ID: i32 = MYMR_ID; const VI: i32 = MYMR_VI; const DL: i32 = MYMR_DL; const DB: i32 = MYMR_DB;
    const DA: i32 = MYMR_DA; const DR: i32 = MYMR_DR; const SA: i32 = MYMR_SA; const SB: i32 = MYMR_SB;
    const SP: i32 = MYMR_SP;
    [
        C1, C1, C1, C1, NG, C1, C1, C1, C1, C1, C2, C1, C1, C1, C1, C1, /* 1000 - 100F */
        C1, C1, C1, C1, C1, C1, C1, C1, C1, C1, YA, RA, C1, WA, C1, HA, /* 1010 - 101F */
        C2, C2, XX, ID, ID, ID, ID, ID, XX, ID, ID, XX, DR, DA, DA, DB, /* 1020 - 102F */
        DB, DL, DA, XX, XX, XX, SA, SB, SP, VI, XX, XX, XX, XX, XX, XX, /* 1030 - 103F */
        XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, /* 1040 - 104F */
        XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, XX, /* 1050 - 105F */
    ]
};

/// getMyanmarCharClass.
fn get_myanmar_char_class(ch: u16) -> i32 {
    if ch == MYMR_C_SIGN_ZWJ {
        return MYMR_CC_ZERO_WIDTH_J_MARK;
    }
    if ch == MYMR_C_SIGN_ZWNJ {
        return MYMR_CC_ZERO_WIDTH_NJ_MARK;
    }
    if !(0x1000..=0x105f).contains(&ch) {
        return MYMR_CC_RESERVED;
    }
    MYMR_CHAR_CLASSES[(ch - 0x1000) as usize]
}

/// mymrStateTable.
#[rustfmt::skip]
static MYMR_STATE_TABLE: [[i8; MYMR_CC_COUNT]; 28] = [
/*   xx  c1, c2  ng  ya  ra  wa  ha  id zwnj vi  dl  db  da  dr  sa  sb  sp zwj */
    [ 1,  4,  4,  2,  4,  4,  4,  4, 24,  1, 27, 17, 18, 19, 20, 21,  1,  1,  4], /*  0 - ground state */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1], /*  1 - exit state (or sp to the right of the syllable) */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  3, 17, 18, 19, 20, 21, -1, -1,  4], /*  2 - NGA */
    [-1,  4,  4,  4,  4,  4,  4,  4, -1, 23, -1, -1, -1, -1, -1, -1, -1, -1, -1], /*  3 - Virama after NGA */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  5, 17, 18, 19, 20, 21,  1,  1, -1], /*  4 - Base consonant */
    [-2,  6, -2, -2,  7,  8,  9, 10, -2, 23, -2, -2, -2, -2, -2, -2, -2, -2, -2], /*  5 - First virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 25, 17, 18, 19, 20, 21, -1, -1, -1], /*  6 - c1 after virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 12, 17, 18, 19, 20, 21, -1, -1, -1], /*  7 - ya after virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 12, 17, 18, 19, 20, 21, -1, -1, -1], /*  8 - ra after virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 12, 17, 18, 19, 20, 21, -1, -1, -1], /*  9 - wa after virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 17, 18, 19, 20, 21, -1, -1, -1], /* 10 - ha after virama */
    [-1, -1, -1, -1,  7,  8,  9, 10, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1], /* 11 - Virama after NGA+zwj */
    [-2, -2, -2, -2, -2, -2, 13, 14, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2], /* 12 - Second virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 15, 17, 18, 19, 20, 21, -1, -1, -1], /* 13 - wa after virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 17, 18, 19, 20, 21, -1, -1, -1], /* 14 - ha after virama */
    [-2, -2, -2, -2, -2, -2, -2, 16, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2], /* 15 - Third virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 17, 18, 19, 20, 21, -1, -1, -1], /* 16 - ha after virama */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 20, 21,  1,  1, -1], /* 17 - dl, Dependent vowel e */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 19, -1, 21,  1,  1, -1], /* 18 - db, Dependent vowel u,uu */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  1,  1,  1, -1], /* 19 - da, Dependent vowel i,ii,ai */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 22, -1, -1, -1, -1, -1,  1,  1, -1], /* 20 - dr, Dependent vowel aa */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  1,  1, -1], /* 21 - sa, Sign anusvara */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, 23, -1, -1, -1, -1, -1, -1, -1, -1, -1], /* 22 - atha */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  1,  1, -1], /* 23 - zwnj for atha */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  1, -1], /* 24 - Independent vowel */
    [-2, -2, -2, -2, 26, 26, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2, -2], /* 25 - Virama after subscript consonant */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 12, 17, 18, 19, 20, 21, -1,  1, -1], /* 26 - ra/ya after subscript consonant + virama */
    [-1,  6, -1, -1,  7,  8,  9, 10, -1, 23, -1, -1, -1, -1, -1, -1, -1, -1, -1], /* 27 - Virama after ground state */
/* exit state -2 is for invalid order of medials and combination of invalids
   with virama where virama should treat as start of next syllable
 */
];

/*
//  Given an input string of characters and a location in which to start looking
//  calculate, using the state table, which one is the last character of the syllable
//  that starts in the starting position.
*/
/// myanmar_nextSyllableBoundary.
fn myanmar_next_syllable_boundary(s: &[u16], start: usize, end: usize, invalid: &mut bool) -> usize {
    let mut state: i8 = 0;
    let mut pos = start;
    *invalid = false;

    while pos < end {
        let char_class = get_myanmar_char_class(s[pos]);
        state = MYMR_STATE_TABLE[state as usize][(char_class & MYMR_CF_CLASS_MASK) as usize];
        if pos == start {
            *invalid = char_class & MYMR_CF_DOTTED_CIRCLE != 0;
        }

        if state < 0 {
            if state < -1 {
                pos -= 1;
            }
            break;
        }
        pos += 1;
    }
    pos
}

/// myanmarAttributes: like the others, but each syllable start also gets lineBreak.
fn myanmar_attributes(_script: u8, s: &[u16], from: usize, len: usize, a: &mut [CharAttributes]) {
    mark_syllables(a, s, from, len, true, myanmar_next_syllable_boundary);
}

// KhmerCharClassValues. Order is important here! This order must be the same that is found in
// each horizontal line in the statetable for Khmer (see khmerStateTable).
const CC_RESERVED: u32 = 0;
const CC_CONSONANT: u32 = 1; /* Consonant of type 1 or independent vowel */
const CC_CONSONANT2: u32 = 2; /* Consonant of type 2 */
const CC_CONSONANT3: u32 = 3; /* Consonant of type 3 */
const CC_ZERO_WIDTH_NJ_MARK: u32 = 4; /* Zero Width non joiner character (0x200C) */
const CC_CONSONANT_SHIFTER: u32 = 5;
const CC_ROBAT: u32 = 6; /* Khmer special diacritic accent -treated differently in state table */
const CC_COENG: u32 = 7; /* Subscript consonant combining character */
const CC_DEPENDENT_VOWEL: u32 = 8;
const CC_SIGN_ABOVE: u32 = 9;
const CC_SIGN_AFTER: u32 = 10;
const CC_ZERO_WIDTH_J_MARK: u32 = 11; /* Zero width joiner character */
const CC_COUNT: usize = 12; /* This is the number of character classes */

// KhmerCharClassFlags
const CF_CLASS_MASK: u32 = 0x0000ffff;
const CF_CONSONANT: u32 = 0x01000000; /* flag to speed up comparing */
const CF_SPLIT_VOWEL: u32 = 0x02000000; /* flag for a split vowel -> the first part is added in front of the syllable */
const CF_DOTTED_CIRCLE: u32 = 0x04000000; /* add a dotted circle if a character with this flag is the first in a syllable */
const CF_COENG: u32 = 0x08000000; /* flag to speed up comparing */
const CF_SHIFTER: u32 = 0x10000000; /* flag to speed up comparing */
const CF_ABOVE_VOWEL: u32 = 0x20000000; /* flag to speed up comparing */
/* position flags */
const CF_POS_BEFORE: u32 = 0x00080000;
const CF_POS_BELOW: u32 = 0x00040000;
const CF_POS_ABOVE: u32 = 0x00020000;
const CF_POS_AFTER: u32 = 0x00010000;

/* Characters that get referred to by name */
const C_SIGN_ZWNJ: u16 = 0x200c;
const C_SIGN_ZWJ: u16 = 0x200d;

/// khmerCharClasses, U+1780 to U+17DF (KhmerFirstChar to KhmerLastChar).
#[rustfmt::skip]
static KHMER_CHAR_CLASSES: [u32; 0x60] = {
    const XX: u32 = CC_RESERVED;
    const SA: u32 = CC_SIGN_ABOVE | CF_DOTTED_CIRCLE | CF_POS_ABOVE;
    const SP: u32 = CC_SIGN_AFTER | CF_DOTTED_CIRCLE | CF_POS_AFTER;
    const C1: u32 = CC_CONSONANT | CF_CONSONANT;
    const C2: u32 = CC_CONSONANT2 | CF_CONSONANT;
    const C3: u32 = CC_CONSONANT3 | CF_CONSONANT;
    const RB: u32 = CC_ROBAT | CF_POS_ABOVE | CF_DOTTED_CIRCLE;
    const CS: u32 = CC_CONSONANT_SHIFTER | CF_DOTTED_CIRCLE | CF_SHIFTER;
    const DL: u32 = CC_DEPENDENT_VOWEL | CF_POS_BEFORE | CF_DOTTED_CIRCLE;
    const DB: u32 = CC_DEPENDENT_VOWEL | CF_POS_BELOW | CF_DOTTED_CIRCLE;
    const DA: u32 = CC_DEPENDENT_VOWEL | CF_POS_ABOVE | CF_DOTTED_CIRCLE | CF_ABOVE_VOWEL;
    const DR: u32 = CC_DEPENDENT_VOWEL | CF_POS_AFTER | CF_DOTTED_CIRCLE;
    const CO: u32 = CC_COENG | CF_COENG | CF_DOTTED_CIRCLE;
    /* split vowel */
    const VA: u32 = DA | CF_SPLIT_VOWEL;
    const VR: u32 = DR | CF_SPLIT_VOWEL;
    [
        C1, C1, C1, C3, C1, C1, C1, C1, C3, C1, C1, C1, C1, C3, C1, C1, /* 1780 - 178F */
        C1, C1, C1, C1, C3, C1, C1, C1, C1, C3, C2, C1, C1, C1, C3, C3, /* 1790 - 179F */
        C1, C3, C1, C1, C1, C1, C1, C1, C1, C1, C1, C1, C1, C1, C1, C1, /* 17A0 - 17AF */
        C1, C1, C1, C1, DR, DR, DR, DA, DA, DA, DA, DB, DB, DB, VA, VR, /* 17B0 - 17BF */
        VR, DL, DL, DL, VR, VR, SA, SP, SP, CS, CS, SA, RB, SA, SA, SA, /* 17C0 - 17CF */
        SA, SA, CO, SA, XX, XX, XX, XX, XX, XX, XX, XX, XX, SA, XX, XX, /* 17D0 - 17DF */
    ]
};

/// getKhmerCharClass.
fn get_khmer_char_class(uc: u16) -> u32 {
    if uc == C_SIGN_ZWJ {
        return CC_ZERO_WIDTH_J_MARK;
    }
    if uc == C_SIGN_ZWNJ {
        return CC_ZERO_WIDTH_NJ_MARK;
    }
    if !(0x1780..=0x17df).contains(&uc) {
        return CC_RESERVED;
    }
    KHMER_CHAR_CLASSES[(uc - 0x1780) as usize]
}

/// khmerStateTable.
#[rustfmt::skip]
static KHMER_STATE_TABLE: [[i8; CC_COUNT]; 21] = [
    /* xx  c1  c2  c3 zwnj cs  rb  co  dv  sa  sp zwj */
    [ 1,  2,  2,  2,  1,  1,  1,  6,  1,  1,  1,  2], /*  0 - ground state */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1], /*  1 - exit state (or sign to the right of the syllable) */
    [-1, -1, -1, -1,  3,  4,  5,  6, 16, 17,  1, -1], /*  2 - Base consonant */
    [-1, -1, -1, -1, -1,  4, -1, -1, 16, -1, -1, -1], /*  3 - First ZWNJ before a register shifter It can only be followed by a shifter or a vowel */
    [-1, -1, -1, -1, 15, -1, -1,  6, 16, 17,  1, 14], /*  4 - First register shifter */
    [-1, -1, -1, -1, -1, -1, -1, -1, 20, -1,  1, -1], /*  5 - Robat */
    [-1,  7,  8,  9, -1, -1, -1, -1, -1, -1, -1, -1], /*  6 - First Coeng */
    [-1, -1, -1, -1, 12, 13, -1, 10, 16, 17,  1, 14], /*  7 - First consonant of type 1 after coeng */
    [-1, -1, -1, -1, 12, 13, -1, -1, 16, 17,  1, 14], /*  8 - First consonant of type 2 after coeng */
    [-1, -1, -1, -1, 12, 13, -1, 10, 16, 17,  1, 14], /*  9 - First consonant or type 3 after ceong */
    [-1, 11, 11, 11, -1, -1, -1, -1, -1, -1, -1, -1], /* 10 - Second Coeng (no register shifter before) */
    [-1, -1, -1, -1, 15, -1, -1, -1, 16, 17,  1, 14], /* 11 - Second coeng consonant (or ind. vowel) no register shifter before */
    [-1, -1, -1, -1, -1, 13, -1, -1, 16, -1, -1, -1], /* 12 - Second ZWNJ before a register shifter */
    [-1, -1, -1, -1, 15, -1, -1, -1, 16, 17,  1, 14], /* 13 - Second register shifter */
    [-1, -1, -1, -1, -1, -1, -1, -1, 16, -1, -1, -1], /* 14 - ZWJ before vowel */
    [-1, -1, -1, -1, -1, -1, -1, -1, 16, -1, -1, -1], /* 15 - ZWNJ before vowel */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, 17,  1, 18], /* 16 - dependent vowel */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  1, 18], /* 17 - sign above */
    [-1, -1, -1, -1, -1, -1, -1, 19, -1, -1, -1, -1], /* 18 - ZWJ after vowel */
    [-1,  1, -1,  1, -1, -1, -1, -1, -1, -1, -1, -1], /* 19 - Third coeng */
    [-1, -1, -1, -1, -1, -1, -1, -1, -1, -1,  1, -1], /* 20 - dependent vowel after a Robat */
];

/*
//  Given an input string of characters and a location in which to start looking
//  calculate, using the state table, which one is the last character of the syllable
//  that starts in the starting position.
*/
/// khmer_nextSyllableBoundary.
fn khmer_next_syllable_boundary(s: &[u16], start: usize, end: usize, invalid: &mut bool) -> usize {
    let mut state: i8 = 0;
    let mut pos = start;
    *invalid = false;

    while pos < end {
        let char_class = get_khmer_char_class(s[pos]);
        if pos == start {
            *invalid = char_class > 0 && char_class & CF_CONSONANT == 0;
        }
        state = KHMER_STATE_TABLE[state as usize][(char_class & CF_CLASS_MASK) as usize];

        if state < 0 {
            break;
        }
        pos += 1;
    }
    pos
}

/// khmerAttributes.
fn khmer_attributes(_script: u8, s: &[u16], from: usize, len: usize, a: &mut [CharAttributes]) {
    mark_syllables(a, s, from, len, false, khmer_next_syllable_boundary);
}

type CharAttributeFunction = fn(u8, &[u16], usize, usize, &mut [CharAttributes]);

/// charAttributeFunction: every script Qt lists returns nullptr except these.
fn char_attribute_function(script: u8) -> Option<CharAttributeFunction> {
    match script {
        script::DEVANAGARI..=script::SINHALA => Some(indic_attributes),
        script::THAI => Some(thai_attributes),
        script::TIBETAN => Some(tibetan_attributes),
        script::MYANMAR => Some(myanmar_attributes),
        script::KHMER => Some(khmer_attributes),
        _ => None,
    }
}

/// Tailored::getCharAttributes. `items` are (position, QChar::Script) as initScripts or
/// QTextEngine::itemize produce them.
pub fn get_char_attributes(s: &[u16], items: &[(usize, u8)], a: &mut [CharAttributes]) {
    if s.is_empty() {
        return;
    }
    for (i, &(position, script)) in items.iter().enumerate() {
        let Some(attribute_function) = char_attribute_function(script) else {
            continue;
        };
        let end = if i < items.len() - 1 { items[i + 1].0 } else { s.len() };
        attribute_function(script, s, position, end - position, a);
    }
}

#[cfg(test)]
mod tests {
    use crate::breaks::{char_attributes, default_char_attributes, opt};

    fn u16s(t: &str) -> Vec<u16> {
        t.encode_utf16().collect()
    }

    fn graphemes(t: &str, f: fn(&[u16], u32) -> Vec<crate::breaks::CharAttributes>) -> Vec<usize> {
        let a = f(&u16s(t), opt::TEXT_ENGINE);
        (0..a.len()).filter(|&k| a[k].grapheme_boundary).collect()
    }

    #[test]
    fn indic_conjunct_is_one_cluster() {
        // क्षि: KA, VIRAMA, SSA, VOWEL SIGN I. Qt's default table splits before SSA (no GB9c);
        // indicAttributes keeps the syllable whole.
        assert_eq!(graphemes("\u{915}\u{94d}\u{937}\u{93f}", default_char_attributes), [0, 2, 4]);
        assert_eq!(graphemes("\u{915}\u{94d}\u{937}\u{93f}", char_attributes), [0, 4]);
    }

    #[test]
    fn khmer_coeng_subscript_is_one_cluster() {
        // ស្ត្រី: SA, COENG, TA, COENG, RO, VOWEL SIGN II.
        assert_eq!(graphemes("\u{179f}\u{17d2}\u{178f}\u{17d2}\u{179a}\u{17b8}", char_attributes), [0, 6]);
    }

    #[test]
    fn myanmar_marks_line_breaks_at_syllables() {
        // မြန်: MA, MEDIAL RA (outside Qt's table, so reserved: its own syllable), NA, ASAT.
        let a = char_attributes(&u16s("\u{1019}\u{103c}\u{1014}\u{103a}"), opt::TEXT_ENGINE);
        let lb: Vec<usize> = (0..a.len()).filter(|&k| a[k].line_break).collect();
        assert_eq!(lb, [0, 1, 2, 3, 4], "myanmarAttributes sets lineBreak at every syllable start, position 0 too");
    }

    #[test]
    fn thai_keeps_the_default_algorithm_without_libthai() {
        let s = u16s("\u{e20}\u{e32}\u{e29}\u{e32}\u{e44}\u{e17}\u{e22} \u{e14}\u{e35}");
        assert_eq!(char_attributes(&s, opt::TEXT_ENGINE), default_char_attributes(&s, opt::TEXT_ENGINE));
    }
}
