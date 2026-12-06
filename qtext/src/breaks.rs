// Copyright (C) 2020 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/corelib/text/qunicodetools.cpp: getGraphemeBreaks,
// getLineBreaks, getWhiteSpaces, initCharAttributes and initScripts, line for line.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Not ported: word and sentence breaks (QTextEngine::attributes() does not ask for them). The
// Tailored pass that initCharAttributes ends with (Indic, Thai, Tibetan, Myanmar and Khmer runs)
// is in tailored.rs.

use crate::tailored;
use crate::unicode::{self as u, cat, eaw, gb, lb, properties, Properties};

/// QCharAttributes. The buffer has one entry per UTF-16 unit plus one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharAttributes {
    pub grapheme_boundary: bool,
    pub word_break: bool,
    pub sentence_boundary: bool,
    pub line_break: bool,
    pub white_space: bool,
    pub word_start: bool,
    pub word_end: bool,
    pub mandatory_break: bool,
}

/// QUnicodeTools::CharAttributeOption.
pub mod opt {
    pub const GRAPHEME_BREAKS: u32 = 0x01;
    pub const LINE_BREAKS: u32 = 0x08;
    pub const WHITE_SPACES: u32 = 0x10;
    pub const HANGUL_LINE_BREAK_TAILORING: u32 = 0x20;
    /// What QTextEngine::attributes() passes.
    pub const TEXT_ENGINE: u32 = GRAPHEME_BREAKS | LINE_BREAKS | WHITE_SPACES | HANGUL_LINE_BREAK_TAILORING;
}

const fn flag(x: u8) -> u32 {
    1 << x
}

/// QStringIterator::nextOrRawCodeUnit: (code point, units consumed).
fn next_or_raw(s: &[u16], i: usize) -> (u32, usize) {
    let c = s[i] as u32;
    if u::is_high_surrogate(c) && i + 1 < s.len() && u::is_low_surrogate(s[i + 1] as u32) {
        return (u::surrogate_to_ucs4(c, s[i + 1] as u32), 2);
    }
    (c, 1)
}

mod gbt {
    use super::flag;
    use crate::unicode::gb::*;
    const ESZ: u32 = flag(EXTEND) | flag(SPACING_MARK) | flag(ZWJ);
    const HARD: u32 = 0;
    pub const TABLE: [u32; 15] = [
        ESZ,                                                                                 // Any
        flag(LF),                                                                            // CR
        HARD,                                                                                // LF
        HARD,                                                                                // Control
        ESZ,                                                                                 // Extend
        ESZ,                                                                                 // ZWJ
        ESZ,                                                                                 // RegionalIndicator
        ESZ | flag(ANY) | flag(PREPEND) | flag(L) | flag(V) | flag(T) | flag(LV) | flag(LVT)
            | flag(REGIONAL_INDICATOR) | flag(EXTENDED_PICTOGRAPHIC),                        // Prepend
        ESZ,                                                                                 // SpacingMark
        ESZ | flag(L) | flag(V) | flag(LV) | flag(LVT),                                      // L
        ESZ | flag(V) | flag(T),                                                             // V
        ESZ | flag(T),                                                                       // T
        ESZ | flag(V) | flag(T),                                                             // LV
        ESZ | flag(T),                                                                       // LVT
        ESZ,                                                                                 // Extended_Pictographic
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GbState {
    Normal,
    Gb11ExtPicExt,
    Gb11ExtPicExtZwj,
    Gb12_13Ri,
}

fn grapheme_breaks(s: &[u16], a: &mut [CharAttributes]) {
    let mut lcls = gb::LF;
    let mut state = GbState::Normal;
    let mut i = 0;
    while i < s.len() {
        let pos = i;
        let (ucs4, n) = next_or_raw(s, i);
        i += n;
        let cls = properties(ucs4).grapheme_break_class;
        let mut should_break = gbt::TABLE[lcls as usize] & flag(cls) == 0;
        let mut handled = false;
        match state {
            GbState::Normal => {}
            GbState::Gb11ExtPicExt => {
                if cls == gb::EXTEND {
                    handled = true;
                } else if cls == gb::ZWJ {
                    state = GbState::Gb11ExtPicExtZwj;
                    handled = true;
                } else {
                    state = GbState::Normal;
                }
            }
            GbState::Gb11ExtPicExtZwj => {
                if cls == gb::EXTENDED_PICTOGRAPHIC {
                    should_break = false;
                    handled = true;
                }
                state = GbState::Normal;
            }
            GbState::Gb12_13Ri => {
                if cls == gb::REGIONAL_INDICATOR {
                    should_break = false;
                    handled = true;
                }
                state = GbState::Normal;
            }
        }
        if !handled {
            if lcls == gb::EXTENDED_PICTOGRAPHIC {
                if cls == gb::EXTEND {
                    state = GbState::Gb11ExtPicExt;
                } else if cls == gb::ZWJ {
                    state = GbState::Gb11ExtPicExtZwj;
                }
            } else if cls == gb::REGIONAL_INDICATOR {
                state = GbState::Gb12_13Ri;
            }
        }
        if should_break {
            a[pos].grapheme_boundary = true;
        }
        lcls = cls;
    }
    a[s.len()].grapheme_boundary = true;
}

// LB25 number sequences (namespace LB::NS).
mod ns {
    pub const NONE: u8 = 0;
    pub const START: u8 = 1;
    pub const CONTINUE: u8 = 2;
    pub const BREAK: u8 = 3;
    pub const NEED_OPNU: u8 = 4;
    pub const C_NEED_NU: u8 = 5;
    pub const C_NEED_ISNU: u8 = 6;

    pub const XX: u8 = 0;
    pub const PRPO: u8 = 1;
    pub const OP: u8 = 2;
    pub const HY: u8 = 3;
    pub const NU: u8 = 4;
    pub const SY: u8 = 5;
    pub const IS: u8 = 6;
    pub const CLCP: u8 = 7;

    const N: u8 = NONE;
    const S: u8 = START;
    const C: u8 = CONTINUE;
    const B: u8 = BREAK;
    const O: u8 = NEED_OPNU;
    pub const ACTION: [[u8; 8]; 8] = [
        //XX PRPO OP HY NU SY IS CLCP
        [N, O, S, N, S, N, N, N], // XX
        [N, O, C, B, S, N, N, N], // PRPO
        [N, S, S, B, C, N, C, N], // OP
        [N, N, N, S, C, N, N, N], // HY
        [B, B, B, B, C, C, C, C], // NU
        [B, B, B, B, C, C, C, C], // SY
        [B, B, B, B, C, C, C, C], // IS
        [B, C, B, B, B, B, B, B], // CLCP
    ];

    pub fn to_class(lbc: u8) -> u8 {
        use crate::unicode::lb;
        match lbc {
            lb::PR | lb::PO => PRPO,
            lb::OP => OP,
            lb::HY => HY,
            lb::NU => NU,
            lb::SY => SY,
            lb::IS => IS,
            lb::CL | lb::CP => CLCP,
            _ => XX,
        }
    }
}

// LB28a Brahmic sequences (namespace LB::BRS).
mod brs {
    use crate::unicode::lb;
    pub const DOTTED_CIRCLE: u32 = 0x25cc;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum State {
        None,
        Start,
        Lb28a2Vf,
        Lb28a2Vi,
        Lb28a3ViAk,
        Lb28a4,
        Lb28a4Vf,
        Restart,
    }

    pub fn update_state(state: State, lbc: u8, ucs4: u32) -> State {
        if lbc == lb::CM {
            return state;
        }
        match state {
            State::Start => {
                if lbc == lb::VF {
                    return State::Lb28a2Vf;
                }
                if lbc == lb::VI {
                    return State::Lb28a2Vi;
                }
                if ucs4 == DOTTED_CIRCLE || lbc == lb::AK || lbc == lb::AS {
                    return State::Lb28a4;
                }
            }
            State::Lb28a2Vi => {
                if ucs4 == DOTTED_CIRCLE || lbc == lb::AK {
                    return State::Lb28a3ViAk;
                }
            }
            State::Lb28a4 => {
                if lbc == lb::VF {
                    return State::Lb28a4Vf;
                }
                return State::Restart;
            }
            State::None => {
                if ucs4 == DOTTED_CIRCLE || lbc == lb::AK || lbc == lb::AS {
                    return State::Start;
                }
            }
            State::Lb28a2Vf | State::Lb28a4Vf | State::Lb28a3ViAk | State::Restart => unreachable!(),
        }
        State::None
    }
}

// LB::Action
const PB: u8 = 0;
const DB: u8 = 1;
const IB: u8 = 2;
const CI: u8 = 3;
const CP: u8 = 4;
const HH: u8 = 5;
const IN: u8 = 6;
const DN: u8 = 7;

/// LB::breakTable, from the UAX #14 rev 37 example pair table as Qt extends it.
#[rustfmt::skip]
static BREAK_TABLE: [[u8; 44]; 44] = [
/*   1 down, 2 across: OP  CL  CP  QU  +Pi +Pf +19 GL  NS  EX  SY  IS  PR  PO  NU  AL  HL  ID  IN  HY  +WS HH  BA  +WS HYBA BB  B2  ZW  CM  WJ  H2  H3  JL  JV  JT  RI  CB  EB  EM  AK  AP  AS  VI  VF */
    /* OP * */ [PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, CP, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB],
    /* CL * */ [DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* CP * */ [DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, PB, DB, DB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* QU * */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB],
    /* +Pi* */ [PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, CP, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB],
    /* +Pf* */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB],
    /* +19* */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB],
    /* GL * */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB],
    /* NS * */ [DB, PB, PB, DB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* EX * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* SY * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* IS * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DN, DB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* PR * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, IB, IB, IB, IB, IB, DB, DB, IB, IB, DB, DB, DB, DB, DB],
    /* PO * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* NU * */ [IN, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* AL * */ [IN, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* HL * */ [IN, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, IB, CI, CI, IB, CI, CI, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* ID * */ [DB, PB, PB, DB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* IN * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* HY * */ [HH, PB, PB, IB, IB, PB, IB, HH, IB, PB, PB, PB, HH, HH, IB, HH, HH, HH, IB, IB, IB, IB, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB, HH, HH, HH, HH, HH],
    /* +WS* */ [HH, PB, PB, IB, IB, PB, IB, HH, IB, PB, PB, PB, HH, HH, IB, IB, IB, HH, IB, IB, IB, IB, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB, HH, HH, HH, HH, HH],
    /* HH * */ [HH, PB, PB, IB, IB, PB, IB, HH, IB, PB, PB, PB, HH, HH, IB, HH, HH, HH, IB, IB, IB, IB, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB, HH, HH, HH, HH, HH],
    /* BA * */ [HH, PB, PB, IB, IB, PB, IB, HH, IB, PB, PB, PB, HH, HH, HH, HH, HH, HH, IB, IB, IB, IB, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB, HH, HH, HH, HH, HH],
    /* +WS* */ [HH, PB, PB, IB, IB, PB, IB, HH, IB, PB, PB, PB, HH, HH, HH, IB, IB, HH, IB, IB, IB, IB, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB, HH, HH, HH, HH, HH],
    /* HYBA* */ [PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, DB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB],
    /* BB * */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB],
    /* B2 * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, PB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* ZW * */ [DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* CM * */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, IB, IB, IB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* WJ * */ [IB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB],
    /* H2 * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, IB, IB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* H3 * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, IB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* JL * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, IB, IB, IB, IB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* JV * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, IB, IB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* JT * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, IB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* RI * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, IB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* CB * */ [DB, PB, PB, IB, IB, PB, IB, IB, DB, PB, PB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* EB * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, IB, DB, DB, DB, DB, DB],
    /* EM * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* AK * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, IB, IB],
    /* AP * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, IB, DB, IB, DB, DB],
    /* AS * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, IB, IB],
    /* VI * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
    /* VF * */ [DB, PB, PB, IB, IB, PB, IB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB],
];

fn is_east_asian(w: u8) -> bool {
    w == eaw::W || w == eaw::F || w == eaw::H
}

enum Flow {
    Next,
    NextNoClsUpdate,
}

fn line_breaks(s: &[u16], a: &mut [CharAttributes], options: u32) {
    let len = s.len();
    let mut nestart = 0usize;
    let mut nelast = ns::XX;
    let mut neactlast = ns::NONE;
    let mut brs_state = brs::State::None;
    let mut brs_start = 0usize;

    let mut lcls = lb::LF;
    let mut cls = lcls;
    let mut last_prop = properties('\n' as u32);
    let a_prop = properties('A' as u32);
    let marks = flag(cat::MARK_NON_SPACING) | flag(cat::MARK_SPACING_COMBINING);

    let mut i = 0usize;
    while i != len {
        let pos = i;
        let mut ucs4 = s[i] as u32;
        if u::is_high_surrogate(ucs4) && i + 1 != len {
            let low = s[i + 1] as u32;
            if u::is_low_surrogate(low) {
                ucs4 = u::surrogate_to_ucs4(ucs4, low);
                i += 1;
            }
        }

        let mut prop: Properties = properties(ucs4);
        let mut ncls = prop.line_break_class;

        let flow = 'body: {
            if options & opt::HANGUL_LINE_BREAK_TAILORING != 0 {
                if (ncls >= lb::H2 && ncls <= lb::JT) || ((0x3130..=0x318f).contains(&ucs4) && ncls == lb::ID) {
                    // LB27: Korean uses SPACE for line breaking
                    ncls = lb::AL;
                } else if ncls == lb::SA && flag(prop.category) & marks != 0 {
                    ncls = lb::CM;
                }
            }

            if ncls == lb::SA && flag(prop.category) & marks != 0 {
                // LB1
                ncls = lb::CM;
            }

            if ncls == lb::QU {
                if prop.category == cat::PUNCTUATION_INITIAL_QUOTE {
                    // LB15a
                    const LB15A: [u8; 10] = [lb::BK, lb::CR, lb::LF, lb::OP, lb::QU, lb::QU_Pi, lb::QU_Pf, lb::GL, lb::SP, lb::ZW];
                    if LB15A.contains(&lcls) {
                        ncls = lb::QU_Pi;
                    }
                } else if prop.category == cat::PUNCTUATION_FINAL_QUOTE {
                    // LB15b
                    let nncls = if i + 1 >= len {
                        lb::LF
                    } else {
                        let mut c = s[i + 1] as u32;
                        let mut sg = false;
                        if u::is_high_surrogate(c) && i + 2 < len {
                            let low = s[i + 2] as u32;
                            if u::is_low_surrogate(low) {
                                c = u::surrogate_to_ucs4(c, low);
                            } else {
                                sg = true;
                            }
                        }
                        if sg { lb::SG } else { properties(c).line_break_class }
                    };
                    const LB15B: [u8; 15] = [
                        lb::SP, lb::GL, lb::WJ, lb::CL, lb::QU, lb::QU_Pi, lb::QU_Pf, lb::CP, lb::EX, lb::IS, lb::SY, lb::BK, lb::CR, lb::LF, lb::ZW,
                    ];
                    if LB15B.contains(&nncls) {
                        ncls = lb::QU_Pf;
                    }
                }
            }

            if (lcls >= lb::SP || lcls == lb::ZW || lcls == lb::GL || lcls == lb::CB) && (ncls == lb::HY || ncls == lb::HH) {
                // LB20a
                ncls = if ncls == lb::HH { lb::WS_BA } else { lb::WS_HY };
            }

            if cls == lb::AP && ucs4 == brs::DOTTED_CIRCLE && lcls != lb::SP {
                // LB28a: AP x (AK | dotted circle | AS)
                break 'body Flow::Next;
            }
            loop {
                let old = brs_state;
                brs_state = brs::update_state(brs_state, ncls, ucs4);
                if brs_state == old {
                    break;
                }
                match brs_state {
                    brs::State::Start => brs_start = i,
                    brs::State::Lb28a2Vi => {
                        for j in brs_start + 1..i {
                            a[j].line_break = false;
                        }
                        brs_start = i;
                        break 'body Flow::Next;
                    }
                    brs::State::Restart => {
                        brs_state = brs::State::Start;
                        brs_start = pos - 1;
                        continue;
                    }
                    brs::State::Lb28a2Vf | brs::State::Lb28a4Vf | brs::State::Lb28a3ViAk => {
                        for j in brs_start + 1..i {
                            a[j].line_break = false;
                        }
                        if brs_state == brs::State::Lb28a3ViAk {
                            brs_state = brs::State::Start;
                            brs_start = i;
                        } else {
                            brs_state = brs::State::None;
                        }
                        break 'body Flow::Next;
                    }
                    brs::State::Lb28a4 | brs::State::None => {}
                }
                break;
            }

            if ncls == lb::IS && lcls == lb::SP && i + 1 < len {
                // LB15c
                const INVALID: u32 = !0;
                let mut ch = s[i + 1] as u32;
                if u::is_high_surrogate(ch) && i + 2 < len {
                    let low = s[i + 2] as u32;
                    ch = if u::is_low_surrogate(low) { u::surrogate_to_ucs4(ch, low) } else { INVALID };
                }
                if ch != INVALID && properties(ch).line_break_class == lb::NU {
                    a[pos].line_break = true;
                    break 'body Flow::Next;
                }
            }

            if lcls == lb::HL && (ncls == lb::HY || ncls == lb::HH) {
                // LB21a
                ncls = lb::HYBA;
                break 'body Flow::Next;
            }

            // LB25
            {
                let necur = ns::to_class(ncls);
                let mut neact = ns::ACTION[nelast as usize][necur as usize];
                if neactlast == ns::C_NEED_NU && necur != ns::NU {
                    neact = ns::NONE;
                } else if neactlast == ns::NEED_OPNU {
                    neact = if necur == ns::OP {
                        ns::C_NEED_ISNU
                    } else if necur == ns::NU {
                        ns::CONTINUE
                    } else {
                        ns::NONE
                    };
                } else if neactlast == ns::C_NEED_ISNU {
                    neact = if necur == ns::IS {
                        ns::C_NEED_NU
                    } else if necur == ns::NU {
                        ns::CONTINUE
                    } else {
                        ns::NONE
                    };
                }
                match neact {
                    ns::BREAK | ns::NONE => {
                        if neact == ns::BREAK {
                            for j in nestart + 1..pos {
                                a[j].line_break = false;
                            }
                        }
                        nelast = ns::XX;
                    }
                    ns::NEED_OPNU | ns::START => {
                        if neactlast == ns::START || neactlast == ns::CONTINUE {
                            for j in nestart + 1..pos {
                                a[j].line_break = false;
                            }
                        }
                        nestart = i;
                        nelast = necur;
                    }
                    _ => nelast = necur,
                }
                neactlast = neact;
            }

            // LB19a
            if ncls == lb::QU && lcls != lb::SP && lcls != lb::ZW {
                let next_non_east_asian = || {
                    if i + 1 < len {
                        let rest = &s[i + 1..];
                        let mut nch = rest[0] as u32;
                        if u::is_high_surrogate(nch) && rest.len() > 1 && u::is_low_surrogate(rest[1] as u32) {
                            nch = u::surrogate_to_ucs4(nch, rest[1] as u32);
                        }
                        let np = properties(nch);
                        return np.line_break_class != lb::CM && np.line_break_class <= lb::SP && !is_east_asian(np.east_asian_width);
                    }
                    true
                };
                if !is_east_asian(last_prop.east_asian_width) || next_non_east_asian() {
                    ncls = lb::QU_19;
                }
            }

            if lcls >= lb::CR {
                // LB4, LB5
                if lcls > lb::CR || ncls != lb::LF {
                    a[pos].line_break = true;
                    a[pos].mandatory_break = true;
                }
                break 'body Flow::Next;
            }

            if ncls >= lb::SP {
                if ncls > lb::SP {
                    break 'body Flow::Next; // LB6
                }
                break 'body Flow::NextNoClsUpdate; // LB7
            }

            // LB19
            if ((ncls == lb::QU || ncls == lb::QU_19) && prop.category != cat::PUNCTUATION_INITIAL_QUOTE)
                || (cls == lb::QU && last_prop.category != cat::PUNCTUATION_FINAL_QUOTE)
            {
                if lcls != lb::SP && lcls != lb::ZW && ncls != lb::CM {
                    break 'body Flow::Next;
                }
            }

            if (ncls == lb::CM || ncls == lb::ZWJ) && lcls != lb::ZW && lcls < lb::SP {
                // LB9
                break 'body Flow::NextNoClsUpdate;
            }

            if lcls == lb::ZWJ {
                break 'body Flow::Next; // LB8a
            }

            if ncls == lb::RI && lcls == lb::RI {
                // LB30a
                ncls = lb::SP;
                break 'body Flow::Next;
            }

            if ncls == lb::EM
                && last_prop.category == cat::OTHER_NOT_ASSIGNED
                && last_prop.grapheme_break_class == gb::EXTENDED_PICTOGRAPHIC
                && lcls != lb::SP
            {
                break 'body Flow::Next; // LB30b
            }

            if cls >= lb::SA {
                cls = lb::AL;
            }
            let mut tcls = cls;
            // LB10
            if tcls == lb::CM || tcls == lb::ZWJ {
                tcls = lb::AL;
                last_prop = a_prop;
            }
            if ncls == lb::CM || ncls == lb::ZWJ {
                ncls = lb::AL;
                prop = a_prop;
            }

            let col = if ncls < lb::ZWJ { ncls } else { lb::AL };
            match BREAK_TABLE[tcls as usize][col as usize] {
                DB => a[pos].line_break = true,
                IB => {
                    if lcls == lb::SP {
                        a[pos].line_break = true;
                    }
                }
                CI => {
                    if lcls != lb::SP {
                        break 'body Flow::NextNoClsUpdate;
                    }
                    a[pos].line_break = true;
                }
                CP => {
                    if lcls != lb::SP {
                        break 'body Flow::NextNoClsUpdate;
                    }
                }
                HH => {
                    if lcls != lb::HL {
                        a[pos].line_break = true;
                    }
                }
                IN => {
                    let w = prop.east_asian_width;
                    if is_east_asian(w) || lcls == lb::SP {
                        a[pos].line_break = true;
                    }
                }
                DN => {
                    if neactlast == ns::NONE || neactlast > ns::BREAK {
                        a[pos].line_break = true;
                    }
                }
                _ => {}
            }
            Flow::Next
        };

        if let Flow::Next = flow {
            if ncls != lb::CM && ncls != lb::ZWJ {
                cls = ncls;
                last_prop = prop;
            }
        }
        lcls = ncls;
        i += 1;
    }

    if ns::ACTION[nelast as usize][ns::XX as usize] == ns::BREAK {
        for j in nestart + 1..len {
            a[j].line_break = false;
        }
    }

    a[0].line_break = false; // LB2
    a[0].mandatory_break = false;
    a[len].line_break = true; // LB3
    a[len].mandatory_break = true;
}

fn white_spaces(s: &[u16], a: &mut [CharAttributes]) {
    let mut i = 0;
    while i < s.len() {
        let (c, n) = next_or_raw(s, i);
        if u::is_space(c) {
            a[i].white_space = true;
        }
        i += n;
    }
}

/// initCharAttributes with qt_initcharattributes_default_algorithm_only set, as
/// tst_qtextboundaryfinder runs the Unicode conformance files: no Tailored pass.
/// Returns s.len() + 1 entries. Empty input returns all-default entries, as Qt leaves them.
pub fn default_char_attributes(s: &[u16], options: u32) -> Vec<CharAttributes> {
    let mut a = vec![CharAttributes::default(); s.len() + 1];
    if s.is_empty() {
        return a;
    }
    if options & opt::GRAPHEME_BREAKS != 0 {
        grapheme_breaks(s, &mut a);
    }
    if options & opt::LINE_BREAKS != 0 {
        line_breaks(s, &mut a, options);
    }
    if options & opt::WHITE_SPACES != 0 {
        white_spaces(s, &mut a);
    }
    a
}

/// initCharAttributes: the default algorithm, then Tailored::getCharAttributes over `items`,
/// (position, QChar::Script) runs. QTextEngine::attributes() passes its itemized items here.
pub fn init_char_attributes(s: &[u16], items: &[(usize, u8)], options: u32) -> Vec<CharAttributes> {
    let mut a = default_char_attributes(s, options);
    if s.is_empty() || items.is_empty() {
        return a;
    }
    tailored::get_char_attributes(s, items, &mut a);
    a
}

/// initCharAttributes over the string's own initScripts runs.
pub fn char_attributes(s: &[u16], options: u32) -> Vec<CharAttributes> {
    init_char_attributes(s, &scripts(s), options)
}

/// initScripts: (position in UTF-16 units, QChar::Script) runs.
pub fn scripts(s: &[u16]) -> Vec<(usize, u8)> {
    let mut out = Vec::new();
    let mut sor = 0;
    let mut script = u::script::COMMON;
    let marks = flag(cat::MARK_NON_SPACING) | flag(cat::MARK_SPACING_COMBINING) | flag(cat::MARK_ENCLOSING);
    let mut i = 0;
    while i < s.len() {
        let eor = i;
        let (c, n) = next_or_raw(s, i);
        i += n;
        let prop = properties(c);
        let nscript = prop.script;
        if nscript == script || nscript <= u::script::COMMON {
            continue;
        }
        if script <= u::script::COMMON {
            script = nscript;
            continue;
        }
        if flag(prop.category) & marks != 0 {
            continue;
        }
        out.push((sor, script));
        sor = eor;
        script = nscript;
    }
    out.push((sor, script));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn breaks(t: &str) -> String {
        let s: Vec<u16> = t.encode_utf16().collect();
        let a = char_attributes(&s, opt::TEXT_ENGINE);
        let mut out = String::new();
        for (k, c) in t.encode_utf16().enumerate() {
            if a[k].mandatory_break {
                out.push('!');
            } else if a[k].line_break {
                out.push('|');
            }
            out.push(char::from_u32(c as u32).unwrap_or('?'));
        }
        out
    }

    #[test]
    fn breaks_after_spaces_not_inside_words() {
        assert_eq!(breaks("Hello world, again."), "Hello |world, |again.");
    }

    #[test]
    fn numbers_and_hyphens() {
        assert_eq!(breaks("cost $1,000.50 well-known"), "cost |$1,000.50 |well-|known");
        assert_eq!(breaks("a -5"), "a |-5");
    }

    #[test]
    fn mandatory_after_newline() {
        assert_eq!(breaks("a\nb"), "a\n!b");
        assert_eq!(breaks("a\r\nb"), "a\r\n!b");
    }

    #[test]
    fn quotes_and_brackets() {
        assert_eq!(breaks("he said \u{201c}hi\u{201d} (ok)"), "he |said |\u{201c}hi\u{201d} |(ok)");
        // LB15a: no break after an initial quote that follows a space, even across spaces.
        assert_eq!(breaks("a \u{201c} b"), "a |\u{201c} b");
        // LB15b: no break before a final quote followed by a space.
        assert_eq!(breaks("a \u{201d} b"), "a \u{201d} |b");
        // Neither: a plain QU between letters (LB19) stays glued.
        assert_eq!(breaks("x\"y"), "x\"y");
    }

    #[test]
    fn ideographs_break_between() {
        assert_eq!(breaks("\u{4e00}\u{4e8c}\u{3002}\u{4e09}"), "\u{4e00}|\u{4e8c}\u{3002}|\u{4e09}");
    }

    #[test]
    fn graphemes_and_white_space() {
        let t: Vec<u16> = "e\u{301}\u{1f600} x".encode_utf16().collect();
        let a = char_attributes(&t, opt::TEXT_ENGINE);
        let g: Vec<bool> = a.iter().map(|x| x.grapheme_boundary).collect();
        assert_eq!(g, [true, false, true, false, true, true, true]);
        assert!(a[4].white_space && !a[0].white_space);
    }

    #[test]
    fn script_runs() {
        let t: Vec<u16> = "ab \u{3b1}\u{3b2} 1".encode_utf16().collect();
        assert_eq!(scripts(&t), [(0, 3), (3, 4)], "Latin then Greek; the spaces and digit are Common");
    }
}
