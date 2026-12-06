// Copyright (C) 2020-2022 The Qt Company Ltd.
// Copyright (C) 2020 Intel Corporation.
// Modified: ported to Rust for qtext (rmclient).
// Port of the parts of Qt 6.10.3 qtbase/src/corelib/text/qstringconverter.cpp,
// qstringconverter_p.h and qstringconverter_base.h that QXmlStreamReader and QXmlStreamWriter
// reach: the stateful UTF-8, UTF-16, UTF-32 and Latin-1 decoders with their BOM handling, the
// name lookup and encodingForData, and QUtf8::convertFromUnicode with a state.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Names that are not one of Qt's own encodings go to ICU in the app's Qt (QT_USE_ICU_CODECS,
// qstringconverter.cpp:17-33). Qt6Core.dll imports icuuc.dll, and the icuuc.dll the app ships
// (36 KiB) only forwards to icu.dll, the ICU in Windows 10 and 11, so which names it accepts and
// how it maps bytes depends on the user's Windows build. The oracle's Wine has no working
// icu.dll (its ucnv_open is unimplemented), so the oracle cannot check any of it either. Every
// such name is Lookup::Unsupported, as is "Locale" (the system code page).

/// QStringConverter::Flag
pub mod flag {
    pub const STATELESS: u32 = 0x1;
    pub const CONVERT_INVALID_TO_NULL: u32 = 0x2;
    pub const WRITE_BOM: u32 = 0x4;
    pub const CONVERT_INITIAL_BOM: u32 = 0x8;
}

// qstringconverter.cpp:62, 678
const ENDIAN: usize = 0;
const DATA: usize = 1;
const HEADER_DONE: i32 = 1;

/// DataEndianness (qstringconverter_p.h:308-313).
const DETECT_ENDIANNESS: u32 = 0;
const BIG_ENDIANNESS: u32 = 1;
const LITTLE_ENDIANNESS: u32 = 2;

const REPLACEMENT: u16 = 0xfffd;
const BYTE_ORDER_MARK: u16 = 0xfeff;
const BYTE_ORDER_SWAPPED: u16 = 0xfffe;

/// QStringConverter::Encoding (the ones Qt has itself, qstringconverter_base.h:96-110).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    Utf16LE,
    Utf16BE,
    Utf32,
    Utf32LE,
    Utf32BE,
    Latin1,
    System,
}

/// encodingInterfaces[] names, in enum order (qstringconverter.cpp:2071-2084).
const INTERFACE_NAMES: [&str; 9] = ["UTF-8", "UTF-16", "UTF-16LE", "UTF-16BE", "UTF-32", "UTF-32LE", "UTF-32BE", "ISO-8859-1", "Locale"];
const ENCODINGS: [Encoding; 9] = [
    Encoding::Utf8,
    Encoding::Utf16,
    Encoding::Utf16LE,
    Encoding::Utf16BE,
    Encoding::Utf32,
    Encoding::Utf32LE,
    Encoding::Utf32BE,
    Encoding::Latin1,
    Encoding::System,
];

/// QStringConverter::State. state_data is kept as its 16 bytes, which the UTF-8 decoder copies
/// bytewise and UTF-16 and UTF-32 read as uint slots.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub flags: u32,
    pub internal_state: i32,
    pub remaining_chars: usize,
    pub invalid_chars: usize,
    pub state_data: [u8; 16],
}

impl State {
    fn slot(&self, i: usize) -> u32 {
        u32::from_le_bytes(self.state_data[4 * i..4 * i + 4].try_into().unwrap())
    }
    fn set_slot(&mut self, i: usize, v: u32) {
        self.state_data[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
    }
}

#[derive(Clone, Copy, Debug)]
enum Iface {
    Builtin(Encoding),
}

/// QStringDecoder: invalid when default constructed or built from a name nothing knows.
#[derive(Clone, Debug, Default)]
pub struct Decoder {
    iface: Option<Iface>,
    pub state: State,
}

/// What QStringDecoder(name) does with a name.
pub enum Lookup {
    Decoder(Decoder),
    /// A name Qt would hand to ICU, or Locale: what the app does with it is not known here.
    Unsupported,
}

impl Decoder {
    /// QStringDecoder(Encoding, Flags)
    pub fn new(e: Encoding) -> Decoder {
        Decoder { iface: Some(Iface::Builtin(e)), state: State::default() }
    }

    /// QStringDecoder(QAnyStringView name, Flags) (qstringconverter.cpp:2401-2411), name given
    /// as UTF-16 code units.
    pub fn for_name(name: &[u16]) -> Lookup {
        match encoding_for_name(name) {
            // The Locale codec is the system code page, which the oracle under Wine does not share
            // with the app (the exe's manifest asks for UTF-8, the oracle's does not).
            Some(Encoding::System) => Lookup::Unsupported,
            Some(e) => Lookup::Decoder(Decoder::new(e)),
            None => Lookup::Unsupported,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.iface.is_some()
    }

    /// QStringConverter::hasError
    pub fn has_error(&self) -> bool {
        self.state.invalid_chars != 0
    }

    /// QStringConverter::name: the iface name for Qt's own codecs.
    pub fn name(&self) -> Option<&'static str> {
        match self.iface? {
            Iface::Builtin(e) => Some(INTERFACE_NAMES[e as usize]),
        }
    }

    /// decodeAsString (qstringconverter.h:134-146).
    pub fn decode(&mut self, input: &[u8]) -> Vec<u16> {
        let mut out = Vec::with_capacity(input.len() + 4);
        let Some(iface) = self.iface else {
            self.state.invalid_chars = 1;
            return out;
        };
        let st = &mut self.state;
        match iface {
            Iface::Builtin(Encoding::Utf8) => utf8_to_unicode(&mut out, input, st),
            Iface::Builtin(Encoding::Utf16) => utf16_to_unicode(&mut out, input, st, DETECT_ENDIANNESS),
            Iface::Builtin(Encoding::Utf16LE) => utf16_to_unicode(&mut out, input, st, LITTLE_ENDIANNESS),
            Iface::Builtin(Encoding::Utf16BE) => utf16_to_unicode(&mut out, input, st, BIG_ENDIANNESS),
            Iface::Builtin(Encoding::Utf32) => utf32_to_unicode(&mut out, input, st, DETECT_ENDIANNESS),
            Iface::Builtin(Encoding::Utf32LE) => utf32_to_unicode(&mut out, input, st, LITTLE_ENDIANNESS),
            Iface::Builtin(Encoding::Utf32BE) => utf32_to_unicode(&mut out, input, st, BIG_ENDIANNESS),
            Iface::Builtin(Encoding::Latin1) => out.extend(input.iter().map(|&b| b as u16)),
            Iface::Builtin(Encoding::System) => unreachable!("for_name never makes a Locale decoder"),
        }
        out
    }
}

// match names case insensitive and skipping '-' and '_' (qstringconverter.cpp:2086-2102)
fn name_match(a: &str, b: &[u16]) -> bool {
    let a = a.as_bytes();
    let (mut i, mut j) = (0, 0);
    loop {
        while i < a.len() && (a[i] == b'-' || a[i] == b'_') {
            i += 1;
        }
        while j < b.len() && (b[j] == b'-' as u16 || b[j] == b'_' as u16) {
            j += 1;
        }
        if i == a.len() && j == b.len() {
            return true;
        }
        // *b past the end reads the view's next unit in Qt; the do-while then compares it with
        // a's terminating NUL or a letter, which only matches if both are NUL. Treat the end as 0.
        let bc = if j < b.len() { b[j] } else { 0 };
        if bc > 127 {
            return false;
        }
        let ac = if i < a.len() { a[i] } else { 0 };
        i += 1;
        j += 1;
        if ac.to_ascii_lowercase() != (bc as u8).to_ascii_lowercase() {
            return false;
        }
        if ac == 0 {
            // Both ended on a NUL at different skip positions: Qt would read past the end of a.
            return false;
        }
    }
}

/// QStringConverter::encodingForName (qstringconverter.cpp:2475-2486).
pub fn encoding_for_name(name: &[u16]) -> Option<Encoding> {
    if name.is_empty() {
        return None;
    }
    for (i, n) in INTERFACE_NAMES.iter().enumerate() {
        if name_match(n, name) {
            return Some(ENCODINGS[i]);
        }
    }
    if name_match("latin1", name) {
        return Some(Encoding::Latin1);
    }
    None
}

/// QStringConverter::encodingForData (qstringconverter.cpp:2496-2536), on a little-endian
/// machine.
pub fn encoding_for_data(data: &[u8], expected_first_character: u16) -> Option<Encoding> {
    let n = data.len();
    if n > 3 {
        let uc = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        if uc == (BYTE_ORDER_MARK as u32).to_be() {
            return Some(Encoding::Utf32BE);
        }
        if uc == BYTE_ORDER_MARK as u32 {
            return Some(Encoding::Utf32LE);
        }
        if expected_first_character != 0 {
            if uc == expected_first_character as u32 {
                return Some(Encoding::Utf32LE);
            } else if uc.to_be() == expected_first_character as u32 {
                return Some(Encoding::Utf32BE);
            }
        }
    }
    if n > 2 && data[..3] == [0xef, 0xbb, 0xbf] {
        return Some(Encoding::Utf8);
    }
    if n > 1 {
        let uc = u16::from_le_bytes([data[0], data[1]]);
        if uc == BYTE_ORDER_MARK.to_be() {
            return Some(Encoding::Utf16BE);
        }
        if uc == BYTE_ORDER_MARK {
            return Some(Encoding::Utf16LE);
        }
        if expected_first_character != 0 {
            if uc == expected_first_character {
                return Some(Encoding::Utf16LE);
            } else if uc.to_be() == expected_first_character {
                return Some(Encoding::Utf16BE);
            }
        }
    }
    None
}

const ERROR: isize = -1;
const END_OF_STRING: isize = -2;

fn is_continuation_byte(b: u8) -> bool {
    b & 0xc0 == 0x80
}

fn is_surrogate(u: u32) -> bool {
    (0xd800..0xe000).contains(&u)
}

fn push_ucs4(out: &mut Vec<u16>, uc: u32) {
    // QChar::highSurrogate / lowSurrogate (qchar.h:591-598)
    out.push(((uc >> 10) + 0xd7c0) as u16);
    out.push((uc % 0x400 + 0xdc00) as u16);
}

/// QUtf8Functions::fromUtf8 with QUtf8BaseTraits (qstringconverter_p.h:198-291): b is the byte
/// already taken, src the rest. Returns the bytes consumed including b, or ERROR or
/// END_OF_STRING; on success the continuation bytes are consumed from src (*pos advanced).
fn from_utf8(b: u8, out: &mut Vec<u16>, src: &[u8], pos: &mut usize) -> isize {
    if b < 0x80 {
        out.push(b as u16);
        return 1;
    }
    let (chars_needed, min_uc, mut uc): (usize, u32, u32) = if b <= 0xc1 {
        return ERROR;
    } else if b < 0xe0 {
        (2, 0x80, (b & 0x1f) as u32)
    } else if b < 0xf0 {
        (3, 0x800, (b & 0x0f) as u32)
    } else if b < 0xf5 {
        (4, 0x10000, (b & 0x07) as u32)
    } else {
        return ERROR;
    };
    let avail = src.len() - *pos;
    if avail < chars_needed - 1 {
        if avail > 0 && !is_continuation_byte(src[*pos]) {
            return ERROR;
        }
        if avail > 1 && !is_continuation_byte(src[*pos + 1]) {
            return ERROR;
        }
        return END_OF_STRING;
    }
    let b1 = src[*pos];
    if !is_continuation_byte(b1) {
        return ERROR;
    }
    uc = (uc << 6) | (b1 & 0x3f) as u32;
    if chars_needed > 2 {
        let b2 = src[*pos + 1];
        if !is_continuation_byte(b2) {
            return ERROR;
        }
        uc = (uc << 6) | (b2 & 0x3f) as u32;
        if chars_needed > 3 {
            let b3 = src[*pos + 2];
            if !is_continuation_byte(b3) {
                return ERROR;
            }
            uc = (uc << 6) | (b3 & 0x3f) as u32;
        }
    }
    if uc < min_uc || is_surrogate(uc) || uc > 0x10ffff {
        return ERROR;
    }
    if uc < 0x10000 {
        out.push(uc as u16);
    } else {
        push_ucs4(out, uc);
    }
    *pos += chars_needed - 1;
    chars_needed as isize
}

/// QUtf8::convertToUnicode(char16_t *, QByteArrayView, State *) (qstringconverter.cpp:905-1001).
fn utf8_to_unicode(out: &mut Vec<u16>, input: &[u8], state: &mut State) {
    if input.is_empty() {
        return;
    }
    let replacement = if state.flags & flag::CONVERT_INVALID_TO_NULL != 0 { 0 } else { REPLACEMENT };
    let mut src = 0usize;
    let end = input.len();
    if state.flags & flag::STATELESS == 0 {
        let headerdone = state.internal_state & HEADER_DONE != 0 || state.flags & flag::CONVERT_INITIAL_BOM != 0;
        if state.remaining_chars != 0 || !headerdone {
            // handle incoming state first
            let mut rcd = [0u8; 4];
            let rcc = state.remaining_chars;
            let new_chars = (4 - rcc).min(end - src);
            rcd[..rcc].copy_from_slice(&state.state_data[..rcc]);
            rcd[rcc..rcc + new_chars].copy_from_slice(&input[src..src + new_chars]);
            let window = &rcd[..rcc + new_chars];
            let mut p = 1usize;
            let res = from_utf8(rcd[0], out, window, &mut p);
            if res == ERROR {
                state.invalid_chars += 1;
                out.push(replacement);
                src += 1;
            } else if res == END_OF_STRING {
                // too few bytes in src; copy to the state and return
                state.remaining_chars = rcc + new_chars;
                state.state_data[..state.remaining_chars].copy_from_slice(window);
                return;
            } else if !headerdone {
                // eat the UTF-8 BOM
                if out.last() == Some(&0xfeff) {
                    out.pop();
                }
            }
            state.internal_state |= HEADER_DONE;
            if res >= 0 {
                src += res as usize - rcc;
            }
        }
    } else if state.flags & flag::CONVERT_INITIAL_BOM == 0 && end > 2 && input[..3] == [0xef, 0xbb, 0xbf] {
        src += 3;
    }

    // main body, stateless decoding (convertToUnicode with the error lambda, :859-885)
    let mut res: isize = 0;
    while src < end {
        let b = input[src];
        src += 1;
        let r = from_utf8(b, out, input, &mut src);
        if r >= 0 {
            continue;
        }
        if r == ERROR {
            state.invalid_chars += 1;
            out.push(replacement);
            continue;
        }
        res = r;
        break;
    }

    if res == END_OF_STRING {
        // unterminated UTF sequence
        if state.flags & flag::STATELESS != 0 {
            out.push(REPLACEMENT);
            state.invalid_chars += 1;
            while src < end {
                src += 1;
                out.push(REPLACEMENT);
                state.invalid_chars += 1;
            }
            state.remaining_chars = 0;
        } else {
            src -= 1; // unread the byte in ch
            state.remaining_chars = end - src;
            state.state_data[..end - src].copy_from_slice(&input[src..end]);
        }
    } else {
        state.remaining_chars = 0;
    }
}

/// QUtf16::convertToUnicode (qstringconverter.cpp:1179-1258), on a little-endian machine.
fn utf16_to_unicode(out: &mut Vec<u16>, input: &[u8], state: &mut State, mut endian: u32) {
    let len = input.len();
    if endian == DETECT_ENDIANNESS {
        endian = state.slot(ENDIAN);
    }
    let mut chars = 0usize;
    let end = len;
    if state.remaining_chars + len < 2 {
        if len != 0 {
            state.remaining_chars = 1;
            state.set_slot(DATA, input[0] as i8 as i32 as u32);
        }
        return;
    }
    let mut headerdone = state.internal_state & HEADER_DONE != 0;
    if state.flags & flag::CONVERT_INITIAL_BOM != 0 {
        headerdone = true;
    }
    if !headerdone || state.remaining_chars != 0 {
        let buf: u8 = if state.remaining_chars != 0 {
            state.slot(DATA) as u8
        } else {
            chars += 1;
            input[chars - 1]
        };
        state.internal_state |= HEADER_DONE;
        // QChar(uchar cell, uchar row)
        let mut ch = (buf as u16) | ((input[chars] as u16) << 8);
        chars += 1;
        if endian == DETECT_ENDIANNESS {
            endian = if ch == BYTE_ORDER_SWAPPED {
                BIG_ENDIANNESS
            } else {
                // a BOM, or nothing: the system byte order, little endian
                LITTLE_ENDIANNESS
            };
        }
        if endian == BIG_ENDIANNESS {
            ch = ch.swap_bytes();
        }
        if headerdone || ch != BYTE_ORDER_MARK {
            out.push(ch);
        }
    } else if endian == DETECT_ENDIANNESS {
        endian = LITTLE_ENDIANNESS;
    }
    let n_pairs = (end - chars) >> 1;
    for k in 0..n_pairs {
        let (a, b) = (input[chars + 2 * k], input[chars + 2 * k + 1]);
        out.push(if endian == BIG_ENDIANNESS { u16::from_be_bytes([a, b]) } else { u16::from_le_bytes([a, b]) });
    }
    state.set_slot(ENDIAN, endian);
    state.remaining_chars = 0;
    if (end - chars) & 1 != 0 {
        if state.flags & flag::STATELESS != 0 {
            out.push(if state.flags & flag::CONVERT_INVALID_TO_NULL != 0 { 0 } else { REPLACEMENT });
        } else {
            state.remaining_chars = 1;
            state.set_slot(DATA, input[end - 1] as i8 as i32 as u32);
        }
    } else {
        state.set_slot(DATA, 0);
    }
}

/// QChar::fromUcs4 into out (qchar.h, qstringview.h): two units from 0x10000 up, with the
/// surrogate formulas applied as they are to any value above 0x10ffff.
fn push_from_ucs4(out: &mut Vec<u16>, c: u32) {
    if c >= 0x10000 {
        push_ucs4(out, c);
    } else {
        out.push(c as u16);
    }
}

/// QUtf32::convertToUnicode (qstringconverter.cpp:1351-1434), on a little-endian machine.
fn utf32_to_unicode(out: &mut Vec<u16>, input: &[u8], state: &mut State, mut endian: u32) {
    let len = input.len();
    if endian == DETECT_ENDIANNESS {
        endian = state.slot(ENDIAN);
    }
    let mut chars = 0usize;
    let end = len;
    let mut tuple: [u8; 4] = state.state_data[4 * DATA..4 * DATA + 4].try_into().unwrap();
    if state.remaining_chars + len < 4 {
        if len != 0 {
            while chars < end {
                tuple[state.remaining_chars] = input[chars];
                state.remaining_chars += 1;
                chars += 1;
            }
            state.state_data[4 * DATA..4 * DATA + 4].copy_from_slice(&tuple);
        }
        return;
    }
    let mut headerdone = state.internal_state & HEADER_DONE != 0;
    if state.flags & flag::CONVERT_INITIAL_BOM != 0 {
        headerdone = true;
    }
    let mut num = state.remaining_chars;
    state.remaining_chars = 0;
    if !headerdone || endian == DETECT_ENDIANNESS || num != 0 {
        while num < 4 {
            tuple[num] = input[chars];
            num += 1;
            chars += 1;
        }
        if endian == DETECT_ENDIANNESS {
            endian = if tuple == [0xff, 0xfe, 0, 0] {
                LITTLE_ENDIANNESS
            } else if tuple == [0, 0, 0xfe, 0xff] {
                BIG_ENDIANNESS
            } else {
                LITTLE_ENDIANNESS
            };
        }
        let code = if endian == BIG_ENDIANNESS { u32::from_be_bytes(tuple) } else { u32::from_le_bytes(tuple) };
        if headerdone || code != BYTE_ORDER_MARK as u32 {
            push_from_ucs4(out, code);
        }
        num = 0;
    } else if endian == DETECT_ENDIANNESS {
        endian = LITTLE_ENDIANNESS;
    }
    state.set_slot(ENDIAN, endian);
    state.internal_state |= HEADER_DONE;
    while chars < end {
        tuple[num] = input[chars];
        num += 1;
        chars += 1;
        if num == 4 {
            let code = if endian == BIG_ENDIANNESS { u32::from_be_bytes(tuple) } else { u32::from_le_bytes(tuple) };
            push_from_ucs4(out, code);
            num = 0;
        }
    }
    if num != 0 {
        if state.flags & flag::STATELESS != 0 {
            out.push(REPLACEMENT);
        } else {
            state.set_slot(ENDIAN, endian);
            state.remaining_chars = num;
            state.state_data[4 * DATA..4 * DATA + 4].copy_from_slice(&tuple);
        }
    }
}

/// QStringEncoder::State for QUtf8::convertFromUnicode (the writer's, Default flags).
#[derive(Clone, Debug, Default)]
pub struct EncoderState {
    pub remaining_chars: usize,
    pub invalid_chars: usize,
    pub state_data0: u16,
}

/// QUtf8Functions::toUtf8 with QUtf8BaseTraits (qstringconverter_p.h:135-189): u is the unit
/// already taken from src[..*pos]. Returns 0, ERROR or END_OF_STRING.
fn to_utf8(u: u16, out: &mut Vec<u8>, src: &[u16], pos: &mut usize) -> isize {
    if u < 0x80 {
        out.push(u as u8);
        return 0;
    }
    let mut u = u as u32;
    if u < 0x0800 {
        // first of two bytes
        out.push(0xc0 | (u >> 6) as u8);
    } else {
        if !is_surrogate(u) {
            // first of three bytes
            out.push(0xe0 | (u >> 12) as u8);
        } else {
            // need one more code unit
            if *pos == src.len() {
                return END_OF_STRING;
            }
            let low = src[*pos] as u32;
            if !(0xd800..0xdc00).contains(&u) {
                return ERROR;
            }
            if !(0xdc00..0xe000).contains(&low) {
                return ERROR;
            }
            *pos += 1;
            let ucs4 = (u << 10) + low - 0x35fdc00;
            out.push(0xf0 | ((ucs4 >> 18) as u8 & 0xf));
            out.push(0x80 | ((ucs4 >> 12) as u8 & 0x3f));
            u = ucs4 & 0xffff;
        }
        // second to last byte
        out.push(0x80 | ((u >> 6) as u8 & 0x3f));
    }
    // last byte
    out.push(0x80 | (u as u8 & 0x3f));
    0
}

/// QUtf8::convertFromUnicode(char *, QStringView, State *) (qstringconverter.cpp:733-788), with
/// Default flags (no BOM, replacement character on error).
pub fn utf8_from_unicode(out: &mut Vec<u8>, input: &[u16], state: &mut EncoderState) {
    if input.is_empty() {
        return;
    }
    let mut src = 0usize;
    if state.remaining_chars != 0 {
        let res = to_utf8(state.state_data0, out, input, &mut src);
        if res < 0 {
            out.extend_from_slice(&[0xef, 0xbf, 0xbd]);
        }
        state.state_data0 = 0;
        state.remaining_chars = 0;
    }
    while src < input.len() {
        let u = input[src];
        src += 1;
        let res = to_utf8(u, out, input, &mut src);
        if res == ERROR {
            state.invalid_chars += 1;
            out.extend_from_slice(&[0xef, 0xbf, 0xbd]);
        } else if res == END_OF_STRING {
            state.remaining_chars = 1;
            state.state_data0 = u;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn names() {
        assert_eq!(encoding_for_name(&u("utf8")), Some(Encoding::Utf8));
        assert_eq!(encoding_for_name(&u("UTF_16-le")), Some(Encoding::Utf16LE));
        assert_eq!(encoding_for_name(&u("iso88591")), Some(Encoding::Latin1));
        assert_eq!(encoding_for_name(&u("latin-1")), Some(Encoding::Latin1));
        assert_eq!(encoding_for_name(&u("utf-8x")), None);
        assert_eq!(encoding_for_name(&u("utf")), None);
    }

    #[test]
    fn utf8_chunks() {
        let mut d = Decoder::new(Encoding::Utf8);
        let bytes = "\u{feff}a\u{20ac}b".as_bytes().to_vec();
        let mut out = d.decode(&bytes[..5]);
        out.extend(d.decode(&bytes[5..]));
        assert_eq!(out, u("a\u{20ac}b"));
        assert!(!d.has_error());
        // a pending sequence at the end is not an error
        let mut d = Decoder::new(Encoding::Utf8);
        assert_eq!(d.decode(b"a\xe2\x82"), u("a"));
        assert!(!d.has_error());
    }

    #[test]
    fn utf8_bad_continuation_after_chunk_eats_a_byte() {
        // qstringconverter.cpp:938-941: the stashed lead bytes and one new byte become one U+FFFD
        let mut d = Decoder::new(Encoding::Utf8);
        let mut out = d.decode(b"a\xe2\x82");
        out.extend(d.decode(b"AB"));
        assert_eq!(out, vec![0x61, 0xfffd, 0x42]);
        assert!(d.has_error());
    }

    #[test]
    fn utf16_bom() {
        let mut d = Decoder::new(Encoding::Utf16BE);
        assert_eq!(d.decode(&[0xfe, 0xff, 0, 0x3c, 0]), vec![0x3c]);
        let mut out = d.decode(&[0x41]);
        out.extend(d.decode(&[]));
        assert_eq!(out, vec![0x41]);
    }
}
