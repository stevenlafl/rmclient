// Copyright (C) 2020-2022 The Qt Company Ltd.
// Copyright (C) 2016-2022 Intel Corporation.
// Copyright (C) 2019 Mail.ru Group.
// Copyright (C) 2020 Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Marc Mutz <marc.mutz@kdab.com>
// Copyright (C) 2021 Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com
// Copyright (C) 2025 Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Giuseppe D'Angelo <giuseppe.dangelo@kdab.com>
// Modified: ported to Rust for qtext (rmclient).
// Port of the Qt 6.10.3 QtCore string and number helpers QCss relies on:
// QStringView::toDouble (qstring.cpp:8037-8046) with qt_asciiToDouble
// (qlocale_tools.cpp:256-367), QString::toLongLong/toInt (qstring.cpp:7765-7790, qstring.h:1169-1182)
// with qstrntoll and checkParsed (qlocale_tools.cpp:440-471, qlocale.cpp:4909-4933),
// QString::number(double, 'g', QLocale::FloatingPointShortest) (dtoString and resolveFormat,
// qlocale_tools.cpp:605-800), QVariant's double to int conversion (qIntegerConversionFromFPHelper,
// qmetatype.cpp:1013-1032, with convertDoubleTo's x86-64 behaviour, qnumeric_p.h:164-230), qRound
// and qBound (qnumeric.h:528-566, qminmax.h:19-27), and the case-insensitive comparisons.
// SPDX-License-Identifier: LGPL-3.0-only
//
// QCss works on QString, that is UTF-16 code units, so these take &[u16].

use crate::unicode::{cat, properties};

/// QChar::isSpace on one UTF-16 code unit (qchar.h:625-629).
pub fn is_space(u: u16) -> bool {
    let u = u as u32;
    u == 0x20
        || (0x09..=0x0d).contains(&u)
        || (u > 127
            && (u == 0x85
                || u == 0xa0
                || matches!(
                    properties(u).category,
                    cat::SEPARATOR_SPACE | cat::SEPARATOR_LINE | cat::SEPARATOR_PARAGRAPH
                )))
}

/// QStringView::trimmed / qt_trimmed.
pub fn trimmed(s: &[u16]) -> &[u16] {
    let mut a = 0;
    let mut b = s.len();
    while a < b && is_space(s[a]) {
        a += 1;
    }
    while b > a && is_space(s[b - 1]) {
        b -= 1;
    }
    &s[a..b]
}

pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// QString to Rust String. A lone surrogate (only reachable through a CSS escape such as
/// `\D800`) becomes U+FFFD.
pub fn to_string(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

/// QChar::toCaseFolded on one code unit, as ucstricmp uses it. ASCII is exact; other code units
/// use Rust's lowercase mapping when it is a single BMP character, which matches Unicode simple
/// case folding except for a few characters (U+017F, U+1E9E and the like) that no CSS keyword
/// can be spelled with anyway.
fn fold(u: u16) -> u16 {
    if u < 0x80 {
        return (u as u8).to_ascii_lowercase() as u16;
    }
    match char::from_u32(u as u32) {
        Some(c) => {
            let mut l = c.to_lowercase();
            match (l.next(), l.next()) {
                (Some(x), None) if (x as u32) < 0x10000 => x as u16,
                _ => u,
            }
        }
        None => u,
    }
}

/// QString::compare(a, b, Qt::CaseInsensitive) sign.
pub fn compare_ci(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    let n = a.len().min(b.len());
    for i in 0..n {
        let (x, y) = (fold(a[i]), fold(b[i]));
        if x != y {
            return x.cmp(&y);
        }
    }
    a.len().cmp(&b.len())
}

pub fn eq_ci(a: &[u16], b: &[u16]) -> bool {
    compare_ci(a, b) == std::cmp::Ordering::Equal
}

/// QString::endsWith(suffix, Qt::CaseInsensitive).
pub fn ends_with_ci(s: &[u16], suffix: &str) -> bool {
    let suf = utf16(suffix);
    s.len() >= suf.len() && eq_ci(&s[s.len() - suf.len()..], &suf)
}

/// QString::toLower, applied one character at a time as Qt does (no final-sigma context).
pub fn to_lower(s: &str) -> String {
    s.chars().flat_map(|c| c.to_lowercase()).collect()
}

/// qt_to_latin1: code units above U+00FF become '?'.
fn to_latin1(s: &[u16]) -> Vec<u8> {
    s.iter().map(|&u| if u > 0xff { b'?' } else { u as u8 }).collect()
}

fn ascii_isspace(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// qt_asciiToDouble with TrailingJunkProhibited, on the double-conversion path
/// (StringToDoubleConverter with NO_FLAGS). Returns (result, ok); overflow gives +-inf with
/// ok false, underflow 0 with ok false, garbage 0 with ok false.
fn ascii_to_double(num: &[u8]) -> (f64, bool) {
    let n = num.len();
    if n == 0 {
        return (0.0, false);
    }
    let c0 = num[0];
    if n >= 3 && matches!(c0, b'-' | b'+' | b'I' | b'i' | b'N' | b'n') {
        let negative = c0 == b'-';
        let has_sign = negative || c0 == b'+';
        let offset = has_sign as usize;
        let c = num[offset];
        if c > b'9' {
            if n != offset + 3 {
                return (0.0, false);
            }
            let (c, c2, c3) = (c | 0x20, num[offset + 1] | 0x20, num[offset + 2] | 0x20);
            if c == b'i' && c2 == b'n' && c3 == b'f' {
                return (if negative { f64::NEG_INFINITY } else { f64::INFINITY }, true);
            } else if c == b'n' && c2 == b'a' && c3 == b'n' && !has_sign {
                return (f64::NAN, true);
            }
            return (0.0, false);
        }
    }
    // double-conversion with NO_FLAGS accepts [+-]? digits [. digits] [(e|E) [+-]? digits],
    // with digits on at least one side of the point, and nothing else. Rust's grammar is the
    // same once letters other than e/E are excluded (it would also take "inf" and "nan").
    if !num.iter().all(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.' | b'e' | b'E')) {
        return (0.0, false);
    }
    let s = std::str::from_utf8(num).unwrap();
    let d: f64 = match s.parse() {
        Ok(d) => d,
        Err(_) => return (0.0, false),
    };
    if d.is_infinite() {
        return (d, false);
    }
    if d == 0.0 {
        for &c in num {
            if (b'1'..=b'9').contains(&c) {
                return (d, false);
            } else if c == b'e' || c == b'E' {
                break;
            }
        }
    }
    (d, true)
}

/// QString::toDouble(&ok).
pub fn to_double(s: &[u16]) -> (f64, bool) {
    let t = trimmed(s);
    ascii_to_double(&to_latin1(t))
}

/// qstrntoll plus checkParsed: QString::toLongLong(&ok, base) for base 10 or 16.
pub fn to_long_long(s: &[u16], base: u32) -> (i64, bool) {
    let num = to_latin1(s);
    let mut p = 0;
    while p < num.len() && ascii_isspace(num[p]) {
        p += 1;
    }
    let negate = p < num.len() && num[p] == b'-';
    if negate || (p < num.len() && num[p] == b'+') {
        p += 1;
    }
    // scanPrefix: base 16 skips a 0x prefix.
    if base == 16 && p + 1 < num.len() && num[p] == b'0' && (num[p + 1] | 0x20) == b'x' {
        p += 2;
    }
    let digit = |c: u8| (c as char).to_digit(base);
    if p >= num.len() || digit(num[p]).is_none() {
        return (0, false);
    }
    let start = p;
    while p < num.len() && digit(num[p]).is_some() {
        p += 1;
    }
    let digits = std::str::from_utf8(&num[start..p]).unwrap();
    let value = match u64::from_str_radix(digits, base) {
        Ok(v) => v,
        Err(_) => return (0, false),
    };
    let result = if negate {
        if value > i64::MAX as u64 + 1 {
            return (0, false);
        }
        (value as i64).wrapping_neg()
    } else {
        if value > i64::MAX as u64 {
            return (0, false);
        }
        value as i64
    };
    // checkParsed: trailing ASCII spaces, or a NUL, may follow the digits.
    let mut used = p;
    if used < num.len() && num[used] != 0 {
        while used < num.len() && ascii_isspace(num[used]) {
            used += 1;
        }
    }
    if used < num.len() && num[used] != 0 {
        return (0, false);
    }
    (result, true)
}

/// QString::toInt(&ok): toLongLong, then 0 and ok false when the value does not fit.
pub fn to_int(s: &[u16]) -> (i32, bool) {
    let (v, ok) = to_long_long(s, 10);
    if v as i32 as i64 != v {
        return (0, false);
    }
    (v as i32, ok)
}

/// QStringView::toUShort(&ok, 16).
pub fn to_ushort_hex(s: &[u16]) -> (u16, bool) {
    let (v, ok) = to_long_long(s, 16);
    if !ok || !(0..=0xffff).contains(&v) {
        return (0, false);
    }
    (v as u16, true)
}

/// QString::number(d, 'g', QLocale::FloatingPointShortest): QVariant's double to string.
pub fn number_g(d: f64) -> String {
    if d.is_nan() {
        return "nan".into();
    }
    if d.is_infinite() {
        return if d < 0.0 { "-inf".into() } else { "inf".into() };
    }
    if d == 0.0 {
        return "0".into();
    }
    // Shortest round-trip digits and the decimal point position, as qt_doubleToAscii gives
    // them (double-conversion SHORTEST; Rust's {:e} is the same shortest representation).
    let e = format!("{:e}", d.abs());
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let length = digits.len() as i32;
    let decpt = exp + 1;
    // resolveFormat (qlocale_tools.cpp:605-635).
    let mut bias = 2 + 2;
    if length <= decpt && length > 1 {
        bias += 1;
    } else if length == 1 && decpt <= 0 {
        bias -= 1;
    }
    let use_decimal = if decpt <= 0 {
        1 - decpt <= bias
    } else if decpt <= length {
        true
    } else {
        decpt <= length + bias
    };
    let mut r = String::new();
    if d < 0.0 {
        r.push('-');
    }
    if use_decimal {
        if decpt < 0 {
            r.push_str("0.0");
            let mut k = decpt;
            loop {
                k += 1;
                if k >= 0 {
                    break;
                }
                r.push('0');
            }
            r.push_str(&digits);
        } else if decpt > length {
            r.push_str(&digits);
            for _ in length..decpt {
                r.push('0');
            }
        } else if decpt > 0 {
            r.push_str(&digits[..decpt as usize]);
            if decpt < length {
                r.push('.');
                r.push_str(&digits[decpt as usize..]);
            }
        } else {
            r.push('0');
            r.push('.');
            r.push_str(&digits);
        }
    } else {
        r.push_str(&digits[..1]);
        if length > 1 {
            r.push('.');
            r.push_str(&digits[1..]);
        }
        let x = decpt - 1;
        r.push('e');
        r.push(if x < 0 { '-' } else { '+' });
        let x = x.abs();
        if x < 10 {
            r.push('0');
        }
        r.push_str(&x.to_string());
    }
    r
}

/// QVariant(double).toInt(&ok): std::round, then convertDoubleTo<qint64> (x86-64: out of range
/// gives the indefinite value i64::MIN), then truncation to int.
pub fn double_to_int(d: f64) -> (i32, bool) {
    if d.is_nan() {
        return (0, false);
    }
    (double_to_long_long(d) as i32, true)
}

pub fn double_to_long_long(d: f64) -> i64 {
    let r = d.round();
    if r >= -9223372036854775808.0 && r < 9223372036854775808.0 {
        r as i64
    } else {
        i64::MIN
    }
}

/// qRound(double) as the app's MSVC x64 build has it (the d >= 0 ? d + 0.5 : d - 0.5 branch,
/// then truncation). Out of int range is undefined in Qt; CVTTSD2SI gives INT_MIN.
pub fn q_round(d: f64) -> i32 {
    let r = if d >= 0.0 { d + 0.5 } else { d - 0.5 };
    if r > -2147483649.0 && r < 2147483648.0 {
        r as i32
    } else {
        i32::MIN
    }
}

/// qBound(min, v, max) = qMax(min, qMin(max, v)); a NaN comes out as min.
pub fn q_bound(min: f64, v: f64, max: f64) -> f64 {
    let m = if max < v { max } else { v };
    if min < m { m } else { min }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_g_matches_qt() {
        for (d, s) in [
            (0.0, "0"),
            (1.0, "1"),
            (12.0, "12"),
            (1.5, "1.5"),
            (0.5, "0.5"),
            (0.01, "0.01"),
            (0.001, "0.001"),
            // Shortest mode picks the shorter form, unlike printf %g.
            (0.0001, "1e-04"),
            (0.00001, "1e-05"),
            (10000.0, "10000"),
            (100000.0, "1e+05"),
            (123456.0, "123456"),
            (1000000.0, "1e+06"),
            (1e21, "1e+21"),
            (-2.5, "-2.5"),
            (120.0, "120"),
            (1.2e-7, "1.2e-07"),
        ] {
            assert_eq!(number_g(d), s, "{d}");
        }
    }

    #[test]
    fn to_double_matches_qt() {
        let t = |s: &str| to_double(&utf16(s));
        assert_eq!(t("12"), (12.0, true));
        assert_eq!(t(" 1.5 "), (1.5, true));
        assert_eq!(t(".5"), (0.5, true));
        assert_eq!(t("5."), (5.0, true));
        assert_eq!(t("1e3"), (1000.0, true));
        assert_eq!(t("12px"), (0.0, false));
        assert_eq!(t("1e"), (0.0, false));
        assert_eq!(t("inf"), (f64::INFINITY, true));
        assert_eq!(t("infinity").1, false);
        assert_eq!(t("1e999"), (f64::INFINITY, false));
        assert_eq!(t("1e-999"), (0.0, false));
        assert_eq!(t(""), (0.0, false));
    }

    #[test]
    fn to_int_matches_qt() {
        let t = |s: &str| to_int(&utf16(s));
        assert_eq!(t("12"), (12, true));
        assert_eq!(t(" -3 "), (-3, true));
        assert_eq!(t("+4"), (4, true));
        assert_eq!(t("1.5"), (0, false));
        assert_eq!(t("3000000000"), (0, false));
        assert_eq!(t("1e+06"), (0, false));
        assert_eq!(to_ushort_hex(&utf16("41")), (0x41, true));
        assert_eq!(to_ushort_hex(&utf16("10ffff")), (0, false));
    }

    #[test]
    fn rounding() {
        assert_eq!(q_round(2.5), 3);
        assert_eq!(q_round(-2.5), -3);
        assert_eq!(q_round(0.49999999999999994), 1);
        assert_eq!(double_to_int(0.5), (1, true));
        assert_eq!(double_to_int(3e9).0, 3000000000i64 as i32);
        assert_eq!(q_bound(0.0, f64::NAN, 1.0), 0.0);
    }
}
