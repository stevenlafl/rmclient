// Copyright (C) 2021 The Qt Company Ltd.
// Copyright (C) 2022 Intel Corporation.
// Copyright (C) 2019 Mail.ru Group.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/gui/text/qtextengine.cpp: QBidiAlgorithm (:202-1137, UAX #9
// revision 37 as Qt implements it) and QTextEngine::bidiReorder (:1141-1190), with
// QtPrivate::isRightToLeft (corelib/text/qstring.cpp:9688-9734) for FSI.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Qt's quirks are kept on purpose, since the check is equality with the app's Qt, not with the
// Unicode test files: checkForBidi and rule N0 read single UTF-16 units, so a right-to-left
// character outside the BMP does not start the algorithm in a left-to-right paragraph; the NSM
// fix-up after a bracket pair scans the raw text, not the run sequence; the bracket stack gives
// up at 63; explicit embedding characters stay in the text and take the lowest neighbouring
// level instead of being removed (X9).

use crate::unicode::{self as u, properties};

/// QChar::Direction.
pub mod dir {
    pub const L: u8 = 0;
    pub const R: u8 = 1;
    pub const EN: u8 = 2;
    pub const ES: u8 = 3;
    pub const ET: u8 = 4;
    pub const AN: u8 = 5;
    pub const CS: u8 = 6;
    pub const B: u8 = 7;
    pub const S: u8 = 8;
    pub const WS: u8 = 9;
    pub const ON: u8 = 10;
    pub const LRE: u8 = 11;
    pub const LRO: u8 = 12;
    pub const AL: u8 = 13;
    pub const RLE: u8 = 14;
    pub const RLO: u8 = 15;
    pub const PDF: u8 = 16;
    pub const NSM: u8 = 17;
    pub const BN: u8 = 18;
    pub const LRI: u8 = 19;
    pub const RLI: u8 = 20;
    pub const FSI: u8 = 21;
    pub const PDI: u8 = 22;
}
use dir::*;

/// QScriptAnalysis::BidiFlags.
const BIDI_BN: u8 = 1;
const BIDI_MAYBE_RESET_TO_PARAGRAPH_LEVEL: u8 = 2;
const BIDI_RESET_TO_PARAGRAPH_LEVEL: u8 = 4;
const BIDI_MIRRORED: u8 = 8;

const PUNCTUATION_OPEN: u8 = 21;
const PUNCTUATION_CLOSE: u8 = 22;

/// A place where Qt has Q_UNREACHABLE (undefined behaviour in its release build); the port
/// refuses instead of guessing.
#[derive(Debug, PartialEq, Eq)]
pub struct Unreachable(pub usize);

/// The bidi fields of QScriptAnalysis.
#[derive(Clone, Copy, Default)]
struct Analysis {
    direction: u8,
    flags: u8,
    level: u8,
}

#[derive(Clone, Copy)]
struct IsolatePair {
    start: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct DirectionalRun {
    start: i32,
    end: i32,
    continuation: i32,
    level: u16,
    is_continuation: bool,
    has_content: bool,
}

#[derive(Clone, Copy)]
struct StackItem {
    level: u16,
    is_override: bool,
    is_isolate: bool,
    run_before_isolate: i32,
}

/// IsolatedRunSequenceIterator. `pos` is -1 at the end.
#[derive(Clone, Copy)]
struct SeqIter {
    current: i32,
    pos: i32,
}

/// IsolatedRunSequenceIterator::Position; invalid when pos is -1.
#[derive(Clone, Copy)]
struct SeqPos {
    current: i32,
    pos: i32,
}

const NO_POS: SeqPos = SeqPos { current: -1, pos: -1 };

impl SeqIter {
    fn new(runs: &[DirectionalRun], i: usize) -> SeqIter {
        SeqIter { current: i as i32, pos: runs[i].start }
    }
    fn at_end(&self) -> bool {
        self.pos < 0
    }
    fn next(&mut self, runs: &[DirectionalRun]) {
        self.pos += 1;
        if self.pos > runs[self.current as usize].end {
            self.current = runs[self.current as usize].continuation;
            self.pos = if self.current > -1 { runs[self.current as usize].start } else { -1 };
        }
    }
    fn position(&self) -> SeqPos {
        SeqPos { current: self.current, pos: self.pos }
    }
    fn set(&mut self, p: SeqPos) {
        self.current = p.current;
        self.pos = p.pos;
    }
}

/// QStringView::isRightToLeft (QtPrivate::isRightToLeft), over code points.
pub fn is_right_to_left(s: &[u16]) -> bool {
    let mut isolate_level = 0;
    let mut i = 0;
    while i < s.len() {
        // QStringIterator::next: a lone surrogate reads as U+FFFD.
        let c = s[i] as u32;
        let c = if (0xd800..0xe000).contains(&c) {
            if u::is_high_surrogate(c) && i + 1 < s.len() && u::is_low_surrogate(s[i + 1] as u32) {
                i += 1;
                u::surrogate_to_ucs4(c, s[i] as u32)
            } else {
                0xfffd
            }
        } else {
            c
        };
        i += 1;
        match properties(c).direction {
            RLI | LRI | FSI => isolate_level += 1,
            PDI => {
                if isolate_level > 0 {
                    isolate_level -= 1;
                }
            }
            L => {
                if isolate_level == 0 {
                    return false;
                }
            }
            R | AL => {
                if isolate_level == 0 {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

struct Bidi<'a> {
    text: &'a [u16],
    a: Vec<Analysis>,
    base_level: u8,
}

/// The state generateDirectionalRuns keeps in locals and lambdas (:295-505).
struct RunGen {
    runs: Vec<DirectionalRun>,
    stack: Vec<StackItem>,
    level: u16,
    override_: bool,
    run_start: i32,
    continuation_from: i32,
    last_run_with_content: i32,
    run_has_content: bool,
    overflow_isolate_count: i32,
    overflow_embedding_count: i32,
    valid_isolate_count: i32,
    isolate_pair_position: usize,
}

impl RunGen {
    /// appendRun (:336-354).
    fn append_run(&mut self, run_end: i32) {
        if run_end < self.run_start {
            return;
        }
        let n = self.runs.len() as i32;
        let mut is_continuation = false;
        if self.continuation_from != -1 {
            self.runs[self.continuation_from as usize].continuation = n;
            is_continuation = true;
        } else if self.last_run_with_content != -1 && self.level == self.runs[self.last_run_with_content as usize].level {
            self.runs[self.last_run_with_content as usize].continuation = n;
            is_continuation = true;
        }
        if self.run_has_content {
            self.last_run_with_content = n;
        }
        self.runs.push(DirectionalRun {
            start: self.run_start,
            end: run_end,
            continuation: -1,
            level: self.level,
            is_continuation,
            has_content: self.run_has_content,
        });
        self.run_has_content = false;
        self.run_start = run_end + 1;
        self.continuation_from = -1;
    }

    fn strong(&self) -> u8 {
        if self.level & 1 != 0 { R } else { L }
    }

    /// The bottom of the stack is never popped; Qt's top() reads items[counter - 1].
    fn top(&self) -> StackItem {
        *self.stack.last().expect("the base entry")
    }

    /// The paragraph-level cleanup at a paragraph separator and at the end (:469-477, 496-504).
    fn close_open_isolates(&mut self) {
        while self.stack.len() > 1 {
            let t = self.top();
            if t.is_isolate {
                self.runs[t.run_before_isolate as usize].continuation = -2;
            }
            self.stack.pop();
        }
    }
}

impl Bidi<'_> {
    /// initScriptAnalysisAndIsolatePairs (:219-284).
    fn init_script_analysis_and_isolate_pairs(&mut self, isolate_pairs: &mut Vec<IsolatePair>) {
        let length = self.text.len();
        let mut isolate_stack = [0usize; 128];
        let mut isolate_level = 0usize;
        let mut i = 0;
        while i < length {
            let pos = i;
            let mut uc = self.text[i] as u32;
            if u::is_high_surrogate(uc) && i + 1 < length && u::is_low_surrogate(self.text[i + 1] as u32) {
                i += 1;
                self.a[i].direction = NSM;
                uc = u::surrogate_to_ucs4(uc, self.text[i] as u32);
            }
            let p = properties(uc);
            self.a[pos].direction = p.direction;
            match p.direction {
                ON => {
                    // all mirrored chars are DirON
                    if p.mirror_diff != 0 {
                        self.a[pos].flags = BIDI_MIRRORED;
                    }
                }
                LRE | RLE | LRO | RLO | PDF | BN => self.a[pos].flags = BIDI_MAYBE_RESET_TO_PARAGRAPH_LEVEL | BIDI_BN,
                LRI | RLI | FSI => {
                    if isolate_level < 128 {
                        isolate_stack[isolate_level] = isolate_pairs.len();
                        isolate_pairs.push(IsolatePair { start: pos, end: length });
                    }
                    isolate_level += 1;
                    self.a[pos].flags = BIDI_MAYBE_RESET_TO_PARAGRAPH_LEVEL;
                }
                PDI | WS => {
                    if p.direction == PDI && isolate_level > 0 {
                        isolate_level -= 1;
                        if isolate_level < 128 {
                            isolate_pairs[isolate_stack[isolate_level]].end = pos;
                        }
                    }
                    self.a[pos].flags = BIDI_MAYBE_RESET_TO_PARAGRAPH_LEVEL;
                }
                S | B => {
                    self.a[pos].flags = BIDI_RESET_TO_PARAGRAPH_LEVEL;
                    if uc == 0x2029 {
                        // close all open isolates as we start a new paragraph
                        while isolate_level > 0 {
                            isolate_level -= 1;
                            if isolate_level < 128 {
                                isolate_pairs[isolate_stack[isolate_level]].end = pos;
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// generateDirectionalRuns (:295-505).
    fn generate_directional_runs(&mut self, isolate_pairs: &[IsolatePair]) -> Vec<DirectionalRun> {
        const MAX_DEPTH: u16 = 125;
        let length = self.text.len();
        let level = self.base_level as u16;
        let mut g = RunGen {
            runs: Vec::new(),
            stack: vec![StackItem { level, is_override: false, is_isolate: false, run_before_isolate: -1 }],
            level,
            override_: false,
            run_start: 0,
            continuation_from: -1,
            last_run_with_content: -1,
            run_has_content: false,
            overflow_isolate_count: 0,
            overflow_embedding_count: 0,
            valid_isolate_count: 0,
            isolate_pair_position: 0,
        };
        for i in 0..length {
            let d = self.a[i].direction;
            // doEmbed (:362-394)
            let embed = |a: &mut [Analysis], g: &mut RunGen, is_rtl: bool, is_override: bool, is_isolate: bool| {
                if is_isolate {
                    if g.override_ {
                        a[i].direction = g.strong();
                    }
                    g.run_has_content = true;
                    g.last_run_with_content = -1;
                    g.isolate_pair_position += 1;
                }
                let mut run_before_isolate = g.runs.len() as i32;
                let top = g.top().level;
                let new_level = if is_rtl { (top + 1) | 1 } else { (top + 2) & !1 };
                if new_level <= MAX_DEPTH && g.overflow_embedding_count == 0 && g.overflow_isolate_count == 0 {
                    if is_isolate {
                        g.valid_isolate_count += 1;
                    } else {
                        run_before_isolate = -1;
                    }
                    g.append_run(if is_isolate { i as i32 } else { i as i32 - 1 });
                    g.stack.push(StackItem { level: new_level, is_override, is_isolate, run_before_isolate });
                    g.override_ = is_override;
                    g.level = new_level;
                } else if is_isolate {
                    g.overflow_isolate_count += 1;
                } else if g.overflow_isolate_count == 0 {
                    g.overflow_embedding_count += 1;
                }
                if !is_isolate {
                    a[i].direction = if g.override_ { g.strong() } else { BN };
                }
            };
            match d {
                LRE => embed(&mut self.a, &mut g, false, false, false),
                RLE => embed(&mut self.a, &mut g, true, false, false),
                LRO => embed(&mut self.a, &mut g, false, true, false),
                RLO => embed(&mut self.a, &mut g, true, true, false),
                LRI => embed(&mut self.a, &mut g, false, false, true),
                RLI => embed(&mut self.a, &mut g, true, false, true),
                FSI => {
                    let mut is_rtl = false;
                    if g.isolate_pair_position < isolate_pairs.len() {
                        let pair = isolate_pairs[g.isolate_pair_position];
                        is_rtl = is_right_to_left(&self.text[pair.start + 1..pair.end]);
                    }
                    embed(&mut self.a, &mut g, is_rtl, false, true);
                }
                PDF => {
                    self.a[i].direction = if g.override_ { g.strong() } else { BN };
                    if g.overflow_isolate_count != 0 {
                        // do nothing
                    } else if g.overflow_embedding_count != 0 {
                        g.overflow_embedding_count -= 1;
                    } else if !g.top().is_isolate && g.stack.len() >= 2 {
                        g.append_run(i as i32);
                        g.stack.pop();
                        g.override_ = g.top().is_override;
                        g.level = g.top().level;
                    }
                }
                PDI => {
                    g.run_has_content = true;
                    if g.overflow_isolate_count != 0 {
                        g.overflow_isolate_count -= 1;
                    } else if g.valid_isolate_count == 0 {
                        // do nothing
                    } else {
                        g.append_run(i as i32 - 1);
                        g.overflow_embedding_count = 0;
                        while !g.top().is_isolate {
                            g.stack.pop();
                        }
                        g.continuation_from = g.top().run_before_isolate;
                        g.stack.pop();
                        g.override_ = g.top().is_override;
                        g.level = g.top().level;
                        g.last_run_with_content = -1;
                        g.valid_isolate_count -= 1;
                    }
                    if g.override_ {
                        self.a[i].direction = g.strong();
                    }
                }
                B => {
                    // paragraph separator, go down to base direction, reset all state
                    if self.text[i] == 0x2029 {
                        g.append_run(i as i32 - 1);
                        g.close_open_isolates();
                        g.continuation_from = -1;
                        g.last_run_with_content = -1;
                        g.valid_isolate_count = 0;
                        g.overflow_isolate_count = 0;
                        g.overflow_embedding_count = 0;
                        g.level = self.base_level as u16;
                    }
                }
                _ => {
                    if d != BN {
                        g.run_has_content = true;
                    }
                    if g.override_ {
                        self.a[i].direction = g.strong();
                    }
                }
            }
        }
        g.append_run(length as i32 - 1);
        g.close_open_isolates();
        g.runs
    }

    fn dir_at(&self, pos: i32) -> u8 {
        self.a[pos as usize].direction
    }

    fn set_dir(&mut self, pos: i32, d: u8) {
        self.a[pos as usize].direction = d;
    }

    /// resolveW1W2W3 (:561-606). `last = ON` for an isolate is overwritten before it is read, in
    /// Qt as here, so an NSM after an isolate initiator takes the initiator's direction.
    #[allow(unused_assignments)]
    fn resolve_w1_w2_w3(&mut self, runs: &[DirectionalRun], i: usize, sos: u8) {
        let mut last = sos;
        let mut last_strong = sos;
        let mut it = SeqIter::new(runs, i);
        while !it.at_end() {
            let pos = it.pos;
            // Rule W1: Resolve NSM
            let mut current = self.dir_at(pos);
            if current == NSM {
                current = last;
                self.set_dir(pos, current);
            } else if current >= LRI {
                last = ON;
            } else if current == BN {
                current = last;
            } else {
                last = current;
            }
            // Rule W2
            if current == EN && last_strong == AL {
                current = AN;
                self.set_dir(pos, current);
            }
            // remember last strong char for rule W2
            if current == L || current == R {
                last_strong = current;
            } else if current == AL {
                // Rule W3
                last_strong = current;
                self.set_dir(pos, R);
            }
            last = current;
            it.next(runs);
        }
    }

    /// resolveW4 (:609-645).
    fn resolve_w4(&mut self, runs: &[DirectionalRun], i: usize, sos: u8) {
        let mut second_last = sos;
        let mut it = SeqIter::new(runs, i);
        let mut last_pos = it.pos;
        let mut last = self.dir_at(last_pos);
        it.next(runs);
        while !it.at_end() {
            let pos = it.pos;
            let current = self.dir_at(pos);
            if current == BN {
                it.next(runs);
                continue;
            }
            if last == ES && current == EN && second_last == EN {
                last = EN;
                self.set_dir(last_pos, last);
            } else if last == CS {
                if current == EN && second_last == EN {
                    last = EN;
                    self.set_dir(last_pos, last);
                } else if current == AN && second_last == AN {
                    last = AN;
                    self.set_dir(last_pos, last);
                }
            }
            second_last = last;
            last = current;
            last_pos = pos;
            it.next(runs);
        }
    }

    /// resolveW5 (:647-688).
    fn resolve_w5(&mut self, runs: &[DirectionalRun], i: usize) {
        let mut last_et = NO_POS;
        let mut it = SeqIter::new(runs, i);
        let last_pos = it.pos;
        let mut last = self.dir_at(last_pos);
        if last == ET || last == BN {
            last_et = it.position();
        }
        it.next(runs);
        while !it.at_end() {
            let pos = it.pos;
            let mut current = self.dir_at(pos);
            if current == BN {
                it.next(runs);
                continue;
            }
            if current == ET {
                if last == EN {
                    current = EN;
                    self.set_dir(pos, current);
                } else if last_et.pos == -1 {
                    last_et = it.position();
                }
            } else if last_et.pos != -1 {
                if current == EN {
                    it.set(last_et);
                    while it.pos != pos {
                        self.set_dir(it.pos, EN);
                        it.next(runs);
                    }
                }
                last_et = NO_POS;
            }
            last = current;
            it.next(runs);
        }
    }

    /// resolveW6W7 (:690-715).
    fn resolve_w6_w7(&mut self, runs: &[DirectionalRun], i: usize, sos: u8) {
        let mut last_strong = sos;
        let mut it = SeqIter::new(runs, i);
        while !it.at_end() {
            let pos = it.pos;
            // Rule W6
            let current = self.dir_at(pos);
            if current == BN {
                it.next(runs);
                continue;
            }
            if current == ET || current == ES || current == CS {
                self.set_dir(pos, ON);
            }
            // Rule W7
            else if current == L || current == R {
                last_strong = current;
            } else if current == EN && last_strong == L {
                self.set_dir(pos, last_strong);
            }
            it.next(runs);
        }
    }

    /// BracketPair::containedDirection (:723-746): the raw positions between the brackets, not
    /// the run sequence.
    fn contained_direction(&self, first: i32, second: i32, embedding_dir: u8) -> u8 {
        let mut isolate_counter = 0;
        let mut contained = ON;
        for k in first + 1..second {
            let d = self.dir_at(k);
            if isolate_counter != 0 {
                if d == PDI {
                    isolate_counter -= 1;
                }
                continue;
            }
            if d == L {
                contained = d;
                if embedding_dir == d {
                    break;
                }
            } else if d == R || d == AN || d == EN {
                contained = R;
                if embedding_dir == R {
                    break;
                }
            } else if d == LRI || d == RLI || d == FSI {
                isolate_counter += 1;
            }
        }
        contained
    }

    /// resolveN0 (:786-872).
    fn resolve_n0(&mut self, runs: &[DirectionalRun], i: usize, sos: u8) -> Result<(), Unreachable> {
        let level = runs[i].level;
        // (first, second); second -1 until the closing bracket is found.
        let mut bracket_pairs: Vec<(i32, i32)> = Vec::new();
        {
            // BracketStack (:750-784): 63 entries; one more push overflows it.
            const MAX_DEPTH: usize = 63;
            let mut stack = [(0u32, 0usize); MAX_DEPTH];
            let mut position = 0usize;
            let mut it = SeqIter::new(runs, i);
            while !it.at_end() {
                let pos = it.pos;
                if self.dir_at(pos) == ON {
                    // assumes no mirrored pairs outside BMP (util/unicode guarantees this)
                    let unit = self.text[pos as usize] as u32;
                    let p = properties(unit);
                    if p.mirror_diff != 0 {
                        if p.category == PUNCTUATION_OPEN {
                            let closing = (unit as i32 + p.mirror_diff as i32) as u32;
                            if position < MAX_DEPTH {
                                stack[position] = (closing, bracket_pairs.len());
                            }
                            position += 1;
                            if position > MAX_DEPTH {
                                bracket_pairs.clear();
                                break;
                            }
                            bracket_pairs.push((pos, -1));
                        } else if p.category == PUNCTUATION_CLOSE {
                            // BracketStack::match
                            let mut k = position;
                            while k > 0 {
                                k -= 1;
                                let (paired, at) = stack[k];
                                // U+3009 and U+2329 are canonical equivalents of each other.
                                if paired == unit || (paired == 0x3009 && unit == 0x232a) || (paired == 0x232a && unit == 0x3009) {
                                    position = k;
                                    bracket_pairs[at].1 = pos;
                                    break;
                                }
                            }
                        }
                    }
                }
                it.next(runs);
            }
        }

        let mut last_strong = sos;
        let mut it = SeqIter::new(runs, i);
        let embedding_dir = if level & 1 != 0 { R } else { L };
        for &(first, second) in &bracket_pairs {
            if second <= 0 {
                continue;
            }
            let contained = self.contained_direction(first, second, embedding_dir);
            if contained == ON {
                continue;
            } else if contained == embedding_dir {
                self.set_dir(first, embedding_dir);
                self.set_dir(second, embedding_dir);
            } else {
                // case c.
                while it.pos < first {
                    if it.at_end() {
                        return Err(Unreachable(first as usize));
                    }
                    match self.dir_at(it.pos) {
                        R | EN | AN => last_strong = R,
                        L => last_strong = L,
                        _ => {}
                    }
                    it.next(runs);
                }
                self.set_dir(first, last_strong);
                self.set_dir(second, last_strong);
            }
            for k in second as usize + 1..self.text.len() {
                if properties(self.text[k] as u32).direction == NSM {
                    self.a[k].direction = self.dir_at(second);
                } else {
                    break;
                }
            }
        }
        Ok(())
    }

    /// resolveN1N2 (:874-929).
    fn resolve_n1_n2(&mut self, runs: &[DirectionalRun], i: usize, sos: u8, eos: u8) -> Result<(), Unreachable> {
        let mut last_strong = sos;
        let mut ni_pos = NO_POS;
        let mut it = SeqIter::new(runs, i);
        loop {
            let pos = it.pos;
            let current = if pos >= 0 { self.dir_at(pos) } else { eos };
            match current {
                EN | AN | L | R => {
                    let current_strong = if current == EN || current == AN { R } else { current };
                    if ni_pos.pos != -1 {
                        let mut d = current_strong;
                        if last_strong != current_strong {
                            d = if runs[i].level & 1 != 0 { R } else { L };
                        }
                        it.set(ni_pos);
                        while it.pos != pos {
                            if self.dir_at(it.pos) != BN {
                                self.set_dir(it.pos, d);
                            }
                            it.next(runs);
                        }
                        ni_pos = NO_POS;
                    }
                    last_strong = current_strong;
                }
                BN | S | WS | ON | FSI | LRI | RLI | PDI | B => {
                    if ni_pos.pos == -1 {
                        ni_pos = it.position();
                    }
                }
                _ => return Err(Unreachable(pos.max(0) as usize)),
            }
            if it.at_end() {
                break;
            }
            it.next(runs);
        }
        Ok(())
    }

    /// resolveImplicitLevelsForIsolatedRun (:931-1013).
    fn resolve_implicit_levels_for_isolated_run(&mut self, runs: &[DirectionalRun], i: usize) -> Result<(), Unreachable> {
        // Rule X10
        let level = runs[i].level as i32;
        let mut before = i as i32 - 1;
        while before >= 0 && !runs[before as usize].has_content {
            before -= 1;
        }
        let level_before = if before >= 0 { runs[before as usize].level as i32 } else { self.base_level as i32 };
        let mut after = i;
        while runs[after].continuation >= 0 {
            after = runs[after].continuation as usize;
        }
        if runs[after].continuation == -2 {
            after = runs.len();
        } else {
            after += 1;
            while after < runs.len() && !runs[after].has_content {
                after += 1;
            }
        }
        let level_after = if after == runs.len() { self.base_level as i32 } else { runs[after].level as i32 };
        let sos = if level_before.max(level) & 1 != 0 { R } else { L };
        let eos = if level_after.max(level) & 1 != 0 { R } else { L };

        self.resolve_w1_w2_w3(runs, i, sos);
        self.resolve_w4(runs, i, sos);
        self.resolve_w5(runs, i);
        self.resolve_w6_w7(runs, i, sos);
        // Resolve neutral types: rule N0, then N1 and N2.
        self.resolve_n0(runs, i, sos)?;
        self.resolve_n1_n2(runs, i, sos, eos)?;

        // Rules I1 & I2: set correct levels
        let level = runs[i].level;
        let mut it = SeqIter::new(runs, i);
        while !it.at_end() {
            let pos = it.pos as usize;
            let l = match self.a[pos].direction {
                BN => None,
                L => Some((level + 1) & !1),
                R => Some(level | 1),
                AN | EN => Some((level + 2) & !1),
                _ => return Err(Unreachable(pos)),
            };
            if let Some(l) = l {
                self.a[pos].level = l as u8;
            }
            it.next(runs);
        }
        Ok(())
    }

    /// checkForBidi (:1025-1043), per UTF-16 unit.
    fn check_for_bidi(&self) -> bool {
        if self.base_level != 0 {
            return true;
        }
        self.text.iter().any(|&c| {
            c >= 0x590 && matches!(properties(c as u32).direction, R | AN | LRE | LRO | AL | RLE | RLO | PDF | LRI | RLI | FSI | PDI)
        })
    }

    /// process (:1045-1130), after the memset that zeroes every analysis.
    fn process(&mut self) -> Result<bool, Unreachable> {
        if !self.check_for_bidi() {
            return Ok(false);
        }
        let mut isolate_pairs = Vec::new();
        self.init_script_analysis_and_isolate_pairs(&mut isolate_pairs);
        let runs = self.generate_directional_runs(&isolate_pairs);
        // now we have a list of isolated run sequences inside the vector of runs, that can be fed
        // through the implicit level resolving
        for i in 0..runs.len() {
            if !runs[i].is_continuation {
                self.resolve_implicit_levels_for_isolated_run(&runs, i)?;
            }
        }

        // Rule L1:
        let base = self.base_level;
        let mut reset_level = true;
        for x in self.a.iter_mut().rev() {
            if x.flags & BIDI_RESET_TO_PARAGRAPH_LEVEL != 0 {
                x.level = base;
                reset_level = true;
            } else if reset_level && x.flags & BIDI_MAYBE_RESET_TO_PARAGRAPH_LEVEL != 0 {
                x.level = base;
            } else {
                reset_level = false;
            }
        }

        // set directions for BN to the minimum of adjacent chars
        // This makes is possible to be conformant with the Bidi algorithm even though we don't
        // remove BN and explicit embedding chars from the stream of characters to reorder
        let length = self.a.len();
        let mut last_level = base;
        let mut last_bn_pos: Option<usize> = None;
        for i in 0..length {
            if self.a[i].flags & BIDI_BN != 0 {
                if last_bn_pos.is_none() {
                    last_bn_pos = Some(i);
                }
                self.a[i].level = last_level;
            } else {
                let l = self.a[i].level;
                if let Some(p) = last_bn_pos {
                    if l < last_level {
                        for x in &mut self.a[p..i] {
                            x.level = l;
                        }
                    }
                    last_bn_pos = None;
                }
                last_level = l;
            }
        }
        if let Some(p) = last_bn_pos {
            if base < last_level {
                for x in &mut self.a[p..] {
                    x.level = base;
                }
            }
        }
        Ok(true)
    }
}

/// QBidiAlgorithm(text, analysis, length, rtl).process(): the embedding level of every UTF-16
/// unit, and whether the algorithm ran (layoutData->hasBidi). Levels are all 0 when it did not.
pub fn levels(text: &[u16], rtl: bool) -> Result<(Vec<u8>, bool), Unreachable> {
    let mut b = Bidi { text, a: vec![Analysis::default(); text.len()], base_level: rtl as u8 };
    let has_bidi = b.process()?;
    Ok((b.a.iter().map(|x| x.level).collect(), has_bidi))
}

/// QTextEngine::bidiReorder: the visual order of runs with the given levels (rule L2).
pub fn bidi_reorder(levels: &[u8]) -> Vec<usize> {
    let n = levels.len();
    // first find highest and lowest levels
    let mut level_low = 128u8;
    let mut level_high = 0u8;
    for &l in levels {
        level_high = level_high.max(l);
        level_low = level_low.min(l);
    }
    // reversing is only done up to the lowest odd level
    if level_low % 2 == 0 {
        level_low += 1;
    }
    let mut order: Vec<usize> = (0..n).collect();
    if n == 0 {
        return order;
    }
    let count = n - 1;
    while level_high >= level_low {
        let mut i = 0;
        while i < count {
            while i < count && levels[i] < level_high {
                i += 1;
            }
            let start = i;
            while i <= count && levels[i] >= level_high {
                i += 1;
            }
            let end = i as isize - 1;
            if start as isize != end {
                let end = end as usize;
                for j in 0..(end - start + 1) / 2 {
                    order.swap(start + j, end - j);
                }
            }
            i += 1;
        }
        level_high -= 1;
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(t: &str) -> Vec<u16> {
        t.encode_utf16().collect()
    }

    #[test]
    fn levels_from_the_oracle() {
        // scripts/qtext-oracle bidi, Wine 10, 2026-12-03 (per item, expanded to units).
        let (l, b) = levels(&u16s("A \u{5d0}\u{5d1} 12"), false).unwrap();
        assert!(b);
        assert_eq!(l, [0, 0, 1, 1, 1, 2, 2]);
        let (l, _) = levels(&u16s("\u{5d0}(a)"), true).unwrap();
        assert_eq!(l, [1, 1, 2, 1]);
        let (l, _) = levels(&u16s("\u{202e}ab\u{202c}c"), true).unwrap();
        assert_eq!(l, [1, 3, 3, 2, 2]);
        assert_eq!(levels(&u16s("plain"), false).unwrap(), (vec![0; 5], false));
    }

    #[test]
    fn astral_rtl_alone_does_not_start_bidi() {
        // U+10800 CYPRIOT SYLLABLE A is R, but checkForBidi reads its surrogates (both L).
        let s: Vec<u16> = "a\u{10800}".encode_utf16().collect();
        assert_eq!(levels(&s, false).unwrap(), (vec![0; 3], false));
    }

    #[test]
    fn reorder() {
        assert_eq!(bidi_reorder(&[2, 1, 1, 2]), [3, 2, 1, 0]);
        assert_eq!(bidi_reorder(&[0, 1, 2]), [0, 2, 1]);
        assert_eq!(bidi_reorder(&[1, 3, 2]), [1, 2, 0]);
        assert_eq!(bidi_reorder(&[]), Vec::<usize>::new());
    }
}
