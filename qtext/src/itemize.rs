// Port of Qt 6.10.3 qtbase/src/gui/text/qtextengine.cpp: QTextEngine::itemize and the Itemizer,
// for left-to-right text. SPDX-License-Identifier: LGPL-3.0-only
//
// Not ported yet, and refused rather than approximated: the bidi algorithm (QBidiAlgorithm, run
// only when checkForBidi finds right-to-left or embedding characters), the emoji segmenter
// (emoji_presentation_scanner.c, which moves emoji sequences to Script_Emoji items) and
// QFont::Capitalize (it needs word boundaries).

use crate::breaks::scripts;
use crate::unicode::{self as u, properties};

/// QScriptAnalysis::Flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Flags {
    None = 0,
    Lowercase = 1,
    Uppercase = 2,
    SmallCaps = 3,
    LineOrParagraphSeparator = 4,
    Space = 5,
    Nbsp = 6,
    Tab = 7,
    Object = 8,
}

/// QFont::Capitalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Caps {
    #[default]
    MixedCase,
    AllUppercase,
    AllLowercase,
    SmallCaps,
    Capitalize,
}

/// QScriptItem as itemize leaves it (before shaping).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptItem {
    pub position: usize,
    pub script: u8,
    pub bidi_level: u8,
    pub flags: Flags,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    Bidi(usize),
    Emoji(usize),
    Capitalize,
}

/// The QTextOption flags itemize reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct ItemizeOptions {
    pub show_tabs_and_spaces: bool,
    pub show_line_and_paragraph_separators: bool,
    /// The document layout has object handlers (QAbstractTextDocumentLayoutPrivate::hasHandlers):
    /// true for QTextDocument's own layout, which registers the image handler.
    pub object_handlers: bool,
}

const MAX_ITEM_LENGTH: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Analysis {
    script: u8,
    bidi_level: u8,
    flags: Flags,
}

/// QBidiAlgorithm::checkForBidi with an LTR base level: Some(position) where bidi would run.
fn check_for_bidi(s: &[u16]) -> Option<usize> {
    const R: u8 = 1;
    const AN: u8 = 5;
    const LRE: u8 = 11;
    const PDI: u8 = 22;
    const AL: u8 = 13;
    for (i, &c) in s.iter().enumerate() {
        if c >= 0x590 {
            let d = properties(c as u32).direction;
            // DirR, DirAN, and DirLRE..DirPDF less DirNSM and DirBN, plus the isolates.
            if d == R || d == AN || d == AL || ((LRE..=PDI).contains(&d) && d != 17 && d != 18) {
                return Some(i);
            }
        }
    }
    None
}

/// Characters whose emoji category could make the segmenter mark an emoji sequence.
fn emoji_risk(s: &[u16]) -> Option<usize> {
    const MODIFIER: u8 = 4;
    const MODIFIER_BASE: u8 = 8;
    const PRESENTATION: u8 = 2;
    let mut i = 0;
    while i < s.len() {
        let (c, n) = if u::is_high_surrogate(s[i] as u32) && i + 1 < s.len() {
            (u::surrogate_to_ucs4(s[i] as u32, s[i + 1] as u32), 2)
        } else {
            (s[i] as u32, 1)
        };
        let f = properties(c).emoji_flags;
        let keycap_base = (0x30..=0x39).contains(&c) || c == 0x23 || c == 0x2a;
        if !keycap_base
            && (c == 0x20e3 || c == 0xfe0f || c == 0x1f3f4 || (0x1f1e6..=0x1f1ff).contains(&c) || f & (MODIFIER | MODIFIER_BASE | PRESENTATION) != 0)
        {
            return Some(i);
        }
        i += n;
    }
    None
}

fn generate(s: &[u16], a: &[Analysis], items: &mut Vec<ScriptItem>, start: usize, length: usize, caps: Caps) -> Result<(), Unsupported> {
    if length == 0 {
        return Ok(());
    }
    let item = |p: usize, an: Analysis| ScriptItem { position: p, script: an.script, bidi_level: an.bidi_level, flags: an.flags };
    match caps {
        Caps::Capitalize => return Err(Unsupported::Capitalize),
        Caps::SmallCaps => {
            let is_lower = |i: usize| properties(s[i] as u32).category == 15;
            let mut start = start;
            let mut lower = is_lower(start);
            let end = start + length;
            let push = |items: &mut Vec<ScriptItem>, st: usize, lower: bool| {
                let mut it = item(st, a[st]);
                if lower {
                    it.flags = Flags::SmallCaps;
                }
                items.push(it);
            };
            for i in start + 1..end {
                let l = is_lower(i);
                if a[i] == a[start] && a[i].flags < Flags::Tab && l == lower && i - start < MAX_ITEM_LENGTH {
                    continue;
                }
                push(items, start, lower);
                start = i;
                lower = l;
            }
            push(items, start, lower);
        }
        _ => {
            let first_new = items.len();
            let mut start = start;
            let end = start + length;
            for i in start + 1..end {
                if a[i].bidi_level == a[start].bidi_level
                    && a[i].flags == a[start].flags
                    && (a[i].script == a[start].script || s[i] == b'.' as u16)
                    && a[i].flags < Flags::Space
                    && i - start < MAX_ITEM_LENGTH
                {
                    continue;
                }
                items.push(item(start, a[start]));
                start = i;
            }
            items.push(item(start, a[start]));
            if caps != Caps::MixedCase {
                let f = if caps == Caps::AllLowercase { Flags::Lowercase } else { Flags::Uppercase };
                for it in &mut items[first_new..] {
                    if it.flags < Flags::LineOrParagraphSeparator {
                        it.flags = f;
                    }
                }
            }
        }
    }
    Ok(())
}

/// QTextEngine::itemize for a block: `runs` are the block's fragments as (length, capitalization),
/// in order, covering the string (the block separator excluded).
pub fn itemize(s: &[u16], runs: &[(usize, Caps)], opt: ItemizeOptions) -> Result<Vec<ScriptItem>, Unsupported> {
    let length = s.len();
    if length == 0 {
        return Ok(Vec::new());
    }
    if let Some(p) = check_for_bidi(s) {
        return Err(Unsupported::Bidi(p));
    }
    if let Some(p) = emoji_risk(s) {
        return Err(Unsupported::Emoji(p));
    }
    let mut a = vec![Analysis { script: 0, bidi_level: 0, flags: Flags::None }; length];
    let runs_s = scripts(s);
    for (k, &(pos, script)) in runs_s.iter().enumerate() {
        let end = runs_s.get(k + 1).map_or(length, |r| r.0);
        for x in &mut a[pos..end] {
            x.script = script;
        }
    }
    for (i, &c) in s.iter().enumerate() {
        a[i].flags = match c {
            0xfffc => {
                if opt.object_handlers {
                    Flags::Object
                } else {
                    Flags::None
                }
            }
            0x2028 => Flags::LineOrParagraphSeparator,
            0x09 => Flags::Tab,
            0x20 if opt.show_tabs_and_spaces => Flags::Space,
            0xa0 if opt.show_tabs_and_spaces => Flags::Nbsp,
            _ => Flags::None,
        };
    }
    if opt.show_line_and_paragraph_separators {
        a[length - 1].flags = Flags::LineOrParagraphSeparator;
    }

    // The fragment walk: one generate per run of equal format.
    let mut items = Vec::new();
    let mut pos = 0;
    for &(len, caps) in runs {
        let len = len.min(length - pos);
        generate(s, &a, &mut items, pos, len, caps)?;
        pos += len;
    }
    if pos < length {
        generate(s, &a, &mut items, pos, length - pos, runs.last().map_or(Caps::MixedCase, |r| r.1))?;
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(t: &str) -> Vec<u16> {
        t.encode_utf16().collect()
    }

    #[test]
    fn splits_on_script_tab_object_and_format() {
        let s = u16s("ab\u{3b1}.\u{3b2}\tc\u{fffc}d");
        let opt = ItemizeOptions { object_handlers: true, ..Default::default() };
        let items = itemize(&s, &[(5, Caps::MixedCase), (4, Caps::AllUppercase)], opt).unwrap();
        let got: Vec<(usize, Flags)> = items.iter().map(|i| (i.position, i.flags)).collect();
        // The '.' stays in the Greek item; the tab and the object get items of their own.
        assert_eq!(got, [(0, Flags::None), (2, Flags::None), (5, Flags::Tab), (6, Flags::Uppercase), (7, Flags::Object), (8, Flags::Uppercase)]);
    }

    #[test]
    fn refuses_what_is_not_ported() {
        assert_eq!(itemize(&u16s("a \u{5d0}"), &[], Default::default()), Err(Unsupported::Bidi(2)));
        assert_eq!(itemize(&u16s("hi \u{1f600}"), &[], Default::default()), Err(Unsupported::Emoji(3)));
        assert!(itemize(&u16s("\u{a9} 2024 #1"), &[], Default::default()).is_ok(), "text-presentation and keycap bases alone are fine");
    }
}
