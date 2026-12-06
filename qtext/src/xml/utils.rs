// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/corelib/serialization/qxmlutils.cpp (the parts the stream reader
// calls) and qxmlstream.cpp's fastDetermineNameChar (:1559-1608). Characters are UTF-16 code
// units, as QChar is. SPDX-License-Identifier: LGPL-3.0-only

use super::tables::{BASE_RANGES, COMBINING_RANGES, DIGIT_RANGES, EXTENDER_RANGES, IDEOGRAPHIC_RANGES, NAME_CHAR_TABLE};
use crate::unicode;

/// QXmlUtils::rangeContains (qxmlutils.cpp:29-68): the first two ranges by hand, then a binary
/// search that can stop one range short, kept as written.
fn range_contains(ranges: &[(u16, u16)], c: u16) -> bool {
    let mut begin = 0usize;
    let mut end = ranges.len();
    if c <= ranges[begin].1 {
        return c >= ranges[begin].0;
    }
    begin += 1;
    if begin == end {
        return false;
    }
    if c <= ranges[begin].1 {
        return c >= ranges[begin].0;
    }
    while begin != end {
        let delta = (end - begin) / 2;
        let mid = begin + delta;
        if ranges[mid].0 > c {
            end = mid;
        } else if ranges[mid].1 < c {
            begin = mid;
        } else {
            return true;
        }
        if delta == 0 {
            break;
        }
    }
    false
}

fn is_base_char(c: u16) -> bool {
    range_contains(&BASE_RANGES, c)
}
fn is_ideographic(c: u16) -> bool {
    range_contains(&IDEOGRAPHIC_RANGES, c)
}
fn is_combining_char(c: u16) -> bool {
    range_contains(&COMBINING_RANGES, c)
}
fn is_digit(c: u16) -> bool {
    range_contains(&DIGIT_RANGES, c)
}
fn is_extender(c: u16) -> bool {
    range_contains(&EXTENDER_RANGES, c)
}
fn is_letter(c: u16) -> bool {
    is_base_char(c) || is_ideographic(c)
}
fn is_name_char(c: u16) -> bool {
    is_base_char(c)
        || is_digit(c)
        || c == b'.' as u16
        || c == b'-' as u16
        || c == b'_' as u16
        || c == b':' as u16
        || is_combining_char(c)
        || is_ideographic(c)
        || is_extender(c)
}

fn is_ascii_letter_or_number(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_alphanumeric()
}

/// QXmlUtils::isEncName: [A-Za-z][A-Za-z0-9._\-]*
pub fn is_enc_name(s: &[u16]) -> bool {
    let Some(&first) = s.first() else { return false };
    if !(first < 128 && (first as u8).is_ascii_alphabetic()) {
        return false;
    }
    s[1..].iter().all(|&c| is_ascii_letter_or_number(c) || c == b'.' as u16 || c == b'_' as u16 || c == b'-' as u16)
}

/// QXmlUtils::isPublicID
pub fn is_public_id(s: &[u16]) -> bool {
    s.iter().all(|&c| {
        is_ascii_letter_or_number(c)
            || matches!(c, 0x20 | 0x0d | 0x0a)
            || (c < 128 && b"-'()+,./:=?;!*#@$_%".contains(&(c as u8)))
    })
}

/// QXmlUtils::isNCName
pub fn is_nc_name(s: &[u16]) -> bool {
    let Some(&first) = s.first() else { return false };
    if !is_letter(first) && first != b'_' as u16 && first != b':' as u16 {
        return false;
    }
    s.iter().all(|&c| is_name_char(c) && c != b':' as u16)
}

pub const NAME_BEGINNING: u8 = 0;
pub const NAME_NOT_BEGINNING: u8 = 1;
pub const NOT_NAME: u8 = 2;

/// fastDetermineNameChar, on QChar(c) (a code unit; QChar's category of a lone surrogate is
/// Other_Surrogate).
pub fn fast_determine_name_char(c: u16) -> u8 {
    if c & !0x7f == 0 {
        return NAME_CHAR_TABLE[c as usize];
    }
    let cat = unicode::properties(c as u32).category;
    // QChar::Category: Number_DecimalDigit 3 .. Number_Other 5, Number_Letter 4,
    // Letter_Uppercase 14 .. Letter_Other 18, Mark_NonSpacing 0 .. Mark_Enclosing 2
    if (14..=18).contains(&cat) || cat == 4 {
        return NAME_BEGINNING;
    }
    if (3..=5).contains(&cat) || cat <= 2 {
        return NAME_NOT_BEGINNING;
    }
    NOT_NAME
}

/// QString::simplified over code units with QChar::isSpace.
pub fn simplified(s: &[u16]) -> Vec<u16> {
    let sp = |c: u16| unicode::is_space(c as u32);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() && sp(s[i]) {
        i += 1;
    }
    let mut end = s.len();
    while end > i && sp(s[end - 1]) {
        end -= 1;
    }
    let mut pending_space = false;
    for &c in &s[i..end] {
        if sp(c) {
            pending_space = true;
        } else {
            if pending_space {
                out.push(0x20);
                pending_space = false;
            }
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn names() {
        assert!(is_nc_name(&u("html")));
        assert!(is_nc_name(&u("_x-1.y")));
        assert!(!is_nc_name(&u("a:b")));
        assert!(!is_nc_name(&u("1a")));
        assert!(!is_nc_name(&u("")));
        assert!(is_enc_name(&u("UTF-8")));
        assert!(!is_enc_name(&u("8bit")));
        assert!(is_public_id(&u("-//W3C//DTD XHTML 1.1//EN")));
        assert!(!is_public_id(&u("a\"b")));
        assert_eq!(simplified(&u("  a \t b  ")), u("a b"));
    }
}
