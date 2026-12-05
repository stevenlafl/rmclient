//! The text item's cursor moves (SceneTextItem FUN_1409377f0 over a QTextCursor on the root
//! text's QTextDocument; docs/traces/text-mode.md C.2e), with the Qt 6.10 QTextCursor and
//! QTextLayout rules they build on (qtextcursor.cpp movePosition, qtextlayout.cpp
//! next/previousCursorPosition with SkipWords, qtextengine.cpp atWordSeparator), written here
//! from those rules.
//!
//! Positions are UTF-16 offsets into the text, where "\n" is the paragraph separator (U+2029 in
//! the QTextDocument). A block is a paragraph: its length counts its separator, and the last
//! block's counts the document's closing one, as QTextBlock::length does.

use crate::textedit::Editor;

/// QTextCursor::MoveOperation values the app uses here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    NoMove = 0,
    StartOfBlock = 4,
    StartOfWord = 5,
    PreviousBlock = 6,
    PreviousCharacter = 7,
    PreviousWord = 8,
    Left = 9,
    WordLeft = 10,
    EndOfWord = 14,
    EndOfBlock = 15,
    NextBlock = 16,
    NextCharacter = 17,
    NextWord = 18,
    Right = 19,
    WordRight = 20,
}

/// A move the layout decides (Up, Down, line starts and ends): where Qt put the cursor, and
/// whether it is an upward move (Up 2) or a downward one (Down 12) for the image-block rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Laid {
    Up(usize),
    Down(usize),
    Other(usize),
}

/// A QTextDocument's text as the cursor sees it.
pub struct Doc<'a> {
    units: &'a [u16],
    /// (start, length with the separator, image block (kind 4, FUN_1408b5da0)).
    blocks: Vec<(usize, usize, bool)>,
}

impl<'a> Doc<'a> {
    pub fn new(units: &'a [u16], paragraphs: &[(usize, crate::textedit::ParagraphStyle)]) -> Doc<'a> {
        let end = units.len() + 1;
        let blocks = paragraphs.iter().enumerate().map(|(i, &(s, st))| (s, paragraphs.get(i + 1).map_or(end, |n| n.0) - s, st.kind == 4)).collect();
        Doc { units, blocks }
    }

    pub fn of(ed: &Editor, units: &'a [u16]) -> Doc<'a> {
        Doc::new(units, &ed.paragraphs())
    }

    fn block(&self, pos: usize) -> usize {
        self.blocks.partition_point(|b| b.0 <= pos).saturating_sub(1)
    }

    /// QChar::isSpace on the block text's unit: the White_Space property, the same set.
    fn space(&self, at: usize) -> bool {
        char::from_u32(u32::from(self.units[at])).is_some_and(char::is_whitespace)
    }

    /// QTextEngine::atWordSeparator.
    fn sep(&self, at: usize) -> bool {
        matches!(self.units[at], 0x2e | 0x2c | 0x3f | 0x21 | 0x40 | 0x23 | 0x24 | 0x3a | 0x3b | 0x2d | 0x3c | 0x3e | 0x5b | 0x5d | 0x28 | 0x29 | 0x7b | 0x7d | 0x3d | 0x2f | 0x2b | 0x25 | 0x26 | 0x5e | 0x2a | 0x27 | 0x22 | 0x60 | 0x7e | 0x7c | 0x5c)
    }

    /// QTextDocumentPrivate::nextCursorPosition, then QTextLayout::nextCursorPosition. The
    /// character step goes over a surrogate pair only (APPROX: Qt steps over grapheme clusters).
    fn next(&self, pos: usize, words: bool) -> usize {
        if pos >= self.units.len() {
            return pos;
        }
        let (start, len, _) = self.blocks[self.block(pos)];
        let end = start + len - 1;
        if pos == end {
            return end + 1;
        }
        let mut p = pos;
        if !words {
            p += 1;
            if p < end && (0xdc00..0xe000).contains(&self.units[p]) && (0xd800..0xdc00).contains(&self.units[p - 1]) {
                p += 1;
            }
            return p;
        }
        if self.sep(p) {
            p += 1;
            while p < end && self.sep(p) {
                p += 1;
            }
        } else {
            while p < end && !self.space(p) && !self.sep(p) {
                p += 1;
            }
        }
        while p < end && self.space(p) {
            p += 1;
        }
        p
    }

    /// QTextDocumentPrivate::previousCursorPosition, then QTextLayout::previousCursorPosition.
    fn prev(&self, pos: usize, words: bool) -> usize {
        if pos == 0 {
            return 0;
        }
        let (start, _, _) = self.blocks[self.block(pos)];
        if pos == start {
            return start - 1;
        }
        let mut p = pos;
        if !words {
            p -= 1;
            if p > start && (0xdc00..0xe000).contains(&self.units[p]) && (0xd800..0xdc00).contains(&self.units[p - 1]) {
                p -= 1;
            }
            return p;
        }
        while p > start && self.space(p - 1) {
            p -= 1;
        }
        if p > start && self.sep(p - 1) {
            p -= 1;
            while p > start && self.sep(p - 1) {
                p -= 1;
            }
        } else {
            while p > start && !self.space(p - 1) && !self.sep(p - 1) {
                p -= 1;
            }
        }
        p
    }

    /// QTextCursorPrivate::movePosition for one step, the anchor left out (the controller
    /// keeps its own). None when Qt returns false without moving.
    fn qt(&self, pos: usize, op: Op) -> Option<usize> {
        let b = self.block(pos);
        let (start, len, _) = self.blocks[b];
        let rel = pos - start;
        let to = match op {
            Op::NoMove => return Some(pos),
            Op::StartOfBlock => start,
            Op::PreviousBlock => self.blocks[b.checked_sub(1)?].0,
            Op::NextBlock => self.blocks.get(b + 1)?.0,
            Op::EndOfBlock => start + len - 1,
            Op::PreviousCharacter | Op::Left => self.prev(pos, false),
            Op::NextCharacter | Op::Right => self.next(pos, false),
            Op::PreviousWord | Op::WordLeft => self.prev(pos, true),
            Op::NextWord | Op::WordRight => self.next(pos, true),
            Op::StartOfWord => {
                if rel == 0 {
                    pos
                } else if rel == len - 1 && (self.space(pos - 1) || self.sep(pos - 1)) {
                    return None;
                } else {
                    self.prev(if rel < len - 1 { pos + 1 } else { pos }, true)
                }
            }
            Op::EndOfWord => {
                let end = len - 1;
                if rel >= end {
                    return None;
                }
                let mut r = rel;
                if self.sep(start + r) {
                    r += 1;
                    while r < end && self.sep(start + r) {
                        r += 1;
                    }
                } else {
                    while r < end && !self.space(start + r) && !self.sep(start + r) {
                        r += 1;
                    }
                }
                start + r
            }
        };
        Some(to)
    }

    fn image(&self, pos: usize) -> bool {
        self.blocks[self.block(pos)].2
    }

    fn at(&self, pos: usize) -> u16 {
        // QTextDocument::characterAt: the separator for a block end, U+2029 past the text.
        self.units.get(pos).copied().unwrap_or(0x2029)
    }

    /// FUN_1409377f0(item, cursor, block of the cursor, op, mode) for a QTextCursor op: Qt's
    /// move, then the app's rules.
    pub fn moved(&self, pos: usize, op: Op) -> usize {
        self.app(pos, op, None)
    }

    /// FUN_1409377f0 for a move the layout made (Up, Down and the line moves), `to` being where
    /// QTextCursor put the cursor: only the image-block rule applies.
    pub fn laid(&self, pos: usize, l: Laid) -> usize {
        match l {
            Laid::Up(to) => self.app(pos, Op::NoMove, Some((to, true))),
            Laid::Down(to) => self.app(pos, Op::NoMove, Some((to, false))),
            Laid::Other(to) => to,
        }
    }

    fn app(&self, start: usize, op: Op, laid: Option<(usize, bool)>) -> usize {
        let (bs, bl, _) = self.blocks[self.block(start)];
        let mut c = start;
        // StartOfBlock at a block start goes to the previous block's start; EndOfBlock at a
        // block end to the next block's end.
        if op == Op::StartOfBlock && c == bs {
            return self.qt(c, Op::PreviousBlock).unwrap_or(c);
        }
        if op == Op::EndOfBlock && c == bs + bl - 1 {
            c = self.qt(c, Op::NextCharacter).unwrap_or(c);
            return self.qt(c, Op::EndOfBlock).unwrap_or(c);
        }
        let (up, down) = match laid {
            Some((to, u)) => {
                c = to;
                (u, !u)
            }
            None => {
                c = self.qt(c, op).unwrap_or(c);
                (matches!(op, Op::PreviousCharacter | Op::Left), matches!(op, Op::NextCharacter | Op::Right))
            }
        };
        // Up, PreviousCharacter or Left into an image block: back over the image blocks to the
        // end of the block before them ("Image block ended unexpectedly" when they start the
        // text: the cursor stays where the last step left it). Down, NextCharacter or Right:
        // on to the start of the block after them, or the end of the last one.
        if up && self.image(c) {
            let Some(mut p) = self.qt(c, Op::PreviousBlock) else {
                log::warn!("Image block ended unexpectedly");
                return c;
            };
            loop {
                if !self.image(p) {
                    return self.qt(p, Op::EndOfBlock).unwrap_or(p);
                }
                match self.qt(p, Op::PreviousBlock) {
                    Some(q) => p = q,
                    None => {
                        log::warn!("Image block ended unexpectedly");
                        return p;
                    }
                }
            }
        }
        if down && self.image(c) {
            while self.image(c) {
                match self.qt(c, Op::NextBlock) {
                    Some(q) => c = q,
                    None => {
                        log::warn!("Image block ended unexpectedly");
                        return self.qt(c, Op::EndOfBlock).unwrap_or(c);
                    }
                }
            }
            return c;
        }
        if laid.is_some() {
            return c;
        }
        // The word moves' apostrophe rules, on the op they reduce to: WordLeft and StartOfWord
        // as PreviousWord, WordRight as NextWord (left-to-right text; APPROX(0x140937ccb): the
        // app swaps them when the last block's text direction is right-to-left).
        let mut m = match op {
            Op::WordLeft | Op::StartOfWord => Op::PreviousWord,
            Op::WordRight => Op::NextWord,
            x => x,
        };
        let (bs, bl) = (bs as i64, bl as i64);
        let q = |c: usize| c as i64;
        loop {
            if matches!(m, Op::EndOfWord | Op::NextWord) {
                // An apostrophe right after the cursor: a word after it means the move goes on
                // through it (NextWord once more); none, and the cursor stops before it.
                if q(c) < bs + bl - 1 && self.at(c) == 0x27 {
                    let p0 = c;
                    let t = self.qt(p0 + 1, Op::EndOfWord).unwrap_or(p0 + 1);
                    if t == p0 + 1 {
                        return p0;
                    }
                    c = t;
                    if m == Op::NextWord {
                        c = self.qt(c, Op::NextWord).unwrap_or(c);
                    }
                    continue;
                }
                // An apostrophe right before it that ends a word: move again from there.
                if c > 0 && self.at(c - 1) == 0x27 {
                    let p0 = c;
                    let w = self.qt(p0 - 1, Op::PreviousWord).unwrap_or(p0 - 1);
                    if self.qt(w, Op::EndOfWord).unwrap_or(w) != p0 - 1 {
                        return p0;
                    }
                    c = self.qt(p0, m).unwrap_or(p0);
                    if c == p0 {
                        return c;
                    }
                    continue;
                }
                return c;
            }
            if m != Op::PreviousWord {
                return c;
            }
            // PreviousWord: an apostrophe before the cursor that follows a word joins it, so
            // the move goes on to that word's start; one at the cursor that a word ends at does
            // too, when a word follows it at once.
            if q(c) > bs && c > 0 && self.at(c - 1) == 0x27 {
                let p0 = c;
                let w = self.qt(p0 - 1, Op::PreviousWord).unwrap_or(p0 - 1);
                if self.qt(w, Op::EndOfWord).unwrap_or(w) != p0 - 1 {
                    return p0;
                }
                c = w;
                m = Op::PreviousWord;
                continue;
            }
            if q(c) >= bs + bl || self.at(c) != 0x27 {
                return c;
            }
            let p0 = c;
            let t = self.qt(p0, Op::NextWord).unwrap_or(p0);
            if p0 + 1 < t || q(t) >= bs + bl {
                return p0;
            }
            let w = self.qt(p0, Op::PreviousWord).unwrap_or(p0);
            if self.qt(w, Op::EndOfWord).unwrap_or(w) != p0 {
                return p0;
            }
            c = w;
        }
    }

    /// FUN_140932150(item, NoMove, op): the range deleteText removes (FUN_14094cf50) for
    /// DeleteStartOfWord (StartOfWord) and DeleteEndOfWord (EndOfWord). When the end op does
    /// not move: EndOfWord goes NextWord then EndOfWord, StartOfWord goes PreviousWord then
    /// StartOfWord.
    pub fn word_range(&self, pos: usize, op: Op) -> (usize, usize) {
        let mut c = self.moved(pos, op);
        if c == pos && op == Op::EndOfWord {
            c = self.moved(c, Op::NextWord);
            c = self.moved(c, Op::EndOfWord);
        } else if c == pos && op == Op::StartOfWord {
            c = self.moved(c, Op::PreviousWord);
            c = self.moved(c, Op::StartOfWord);
        }
        (c.min(pos), c.max(pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::textedit::ParagraphStyle;

    fn doc(s: &str) -> (Vec<u16>, Vec<(usize, ParagraphStyle)>) {
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut p = vec![(0, ParagraphStyle::PLAIN)];
        p.extend(u.iter().enumerate().filter(|x| *x.1 == 10).map(|(i, _)| (i + 1, ParagraphStyle::PLAIN)));
        (u, p)
    }

    #[test]
    fn qt_word_moves() {
        let (u, p) = doc("hello, world  foo\nbar");
        let d = Doc::new(&u, &p);
        // NextWord: to the end of the word, then over the spaces; separators are words.
        assert_eq!(d.moved(0, Op::WordRight), 5);
        assert_eq!(d.moved(5, Op::WordRight), 7);
        assert_eq!(d.moved(7, Op::WordRight), 14);
        assert_eq!(d.moved(14, Op::WordRight), 17);
        assert_eq!(d.moved(17, Op::WordRight), 18, "a block end steps into the next block");
        assert_eq!(d.moved(18, Op::WordLeft), 17);
        assert_eq!(d.moved(17, Op::WordLeft), 14);
        assert_eq!(d.moved(14, Op::WordLeft), 7);
        assert_eq!(d.moved(7, Op::WordLeft), 5);
        assert_eq!(d.moved(5, Op::WordLeft), 0);
        assert_eq!(d.word_range(10, Op::EndOfWord), (10, 12));
        assert_eq!(d.word_range(10, Op::StartOfWord), (7, 10));
        // At a word end EndOfWord does not move, so NextWord then EndOfWord.
        assert_eq!(d.word_range(12, Op::EndOfWord), (12, 17));
        // StartOfWord at a word start goes back a word.
        assert_eq!(d.word_range(7, Op::StartOfWord), (5, 7));
    }

    #[test]
    fn apostrophes_join_words() {
        let (u, p) = doc("we don't go");
        let d = Doc::new(&u, &p);
        // Qt alone stops at the apostrophe; the app's rules go through it.
        assert_eq!(d.moved(3, Op::WordRight), 9);
        assert_eq!(d.moved(9, Op::WordLeft), 3);
        assert_eq!(d.moved(8, Op::WordLeft), 3);
        assert_eq!(d.word_range(3, Op::EndOfWord), (3, 8));
        assert_eq!(d.word_range(8, Op::StartOfWord), (3, 8));
        // A quote not followed by a word stays a stop.
        let (u, p) = doc("say 'hi' now");
        let d = Doc::new(&u, &p);
        assert_eq!(d.moved(7, Op::WordRight), 9);
    }

    #[test]
    fn character_and_line_moves_skip_image_blocks() {
        let (u, mut p) = doc("a\nI\nJ\nb");
        p[1].1 = ParagraphStyle { kind: 4, props: 0 };
        p[2].1 = ParagraphStyle { kind: 4, props: 0 };
        let d = Doc::new(&u, &p);
        assert_eq!(d.moved(1, Op::Right), 6);
        assert_eq!(d.moved(6, Op::Left), 1);
        assert_eq!(d.laid(0, Laid::Down(2)), 6);
        assert_eq!(d.laid(6, Laid::Up(4)), 1);
        // Images at the start: there is no block before them, so the cursor stays where the
        // move put it.
        let (u, mut p) = doc("I\nb");
        p[0].1 = ParagraphStyle { kind: 4, props: 0 };
        let d = Doc::new(&u, &p);
        assert_eq!(d.moved(2, Op::Left), 1);
        // Images at the end: Down ends at the last one's end.
        let (u, mut p) = doc("a\nI");
        p[1].1 = ParagraphStyle { kind: 4, props: 0 };
        let d = Doc::new(&u, &p);
        assert_eq!(d.laid(0, Laid::Down(2)), 3);
    }

    #[test]
    fn block_moves_at_block_edges() {
        let (u, p) = doc("ab\ncd\nef");
        let d = Doc::new(&u, &p);
        assert_eq!(d.moved(3, Op::StartOfBlock), 0);
        assert_eq!(d.moved(4, Op::StartOfBlock), 3);
        assert_eq!(d.moved(2, Op::EndOfBlock), 5);
        assert_eq!(d.moved(1, Op::EndOfBlock), 2);
    }
}
