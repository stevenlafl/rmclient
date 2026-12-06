// Copyright (C) 2020-2022 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// The parts of Qt 6.10.3 QColor and QBrush that QCss reaches: the data layout and operator==
// (qtbase/src/gui/painting/qcolor.h, qcolor.cpp:2881-2899), fromRgb/fromRgba/fromRgba64
// (qcolor.cpp:2393-2476), fromHsv and fromHsl (:2493-2575), fromString with get_hex_rgb and
// get_named_rgb (:33-110, :300-330, :979-993), name() (:833-843), the QColor(Qt::transparent)
// constructor (:654-709), plus the QBrush style and color QCss sets.
// SPDX-License-Identifier: LGPL-3.0-only

use super::generated::RGB_TBL;

/// QColor::Spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spec {
    Invalid,
    Rgb,
    Hsv,
    Cmyk,
    Hsl,
    ExtendedRgb,
}

/// QColor: the spec and the five 16-bit fields of its union (argb: alpha, red, green, blue,
/// pad; ahsv and ahsl reuse them as alpha, hue, saturation, value/lightness, pad). Equality is
/// QColor::operator==.
#[derive(Clone, Copy, Debug)]
pub struct Color {
    pub spec: Spec,
    pub ct: [u16; 5],
}

impl Default for Color {
    /// QColor(): invalid, ct(USHRT_MAX, 0, 0, 0, 0) (qcolor.h:38-39).
    fn default() -> Color {
        Color { spec: Spec::Invalid, ct: [u16::MAX, 0, 0, 0, 0] }
    }
}

impl PartialEq for Color {
    fn eq(&self, o: &Color) -> bool {
        // The ExtendedRgb branch is unreachable: QCss never makes ExtendedRgb colors.
        self.spec == o.spec
            && self.ct[0] == o.ct[0]
            && (((self.spec == Spec::Hsv || self.spec == Spec::Hsl) && (self.ct[1] % 36000) == (o.ct[1] % 36000))
                || self.ct[1] == o.ct[1])
            && self.ct[2] == o.ct[2]
            && self.ct[3] == o.ct[3]
            && self.ct[4] == o.ct[4]
    }
}

fn div_257(x: u16) -> u32 {
    let x = x as u32;
    (x - (x >> 8) + 0x80) >> 8
}

impl Color {
    pub fn is_valid(&self) -> bool {
        self.spec != Spec::Invalid
    }

    /// QColor::fromRgb(int, int, int, int): invalid (with a warning) when out of 0-255.
    pub fn from_rgb(r: i32, g: i32, b: i32, a: i32) -> Color {
        if ![r, g, b, a].iter().all(|v| (0..=255).contains(v)) {
            return Color::default();
        }
        let s = |v: i32| (v * 0x101) as u16;
        Color { spec: Spec::Rgb, ct: [s(a), s(r), s(g), s(b), 0] }
    }

    /// QColor::fromRgba(QRgb).
    pub fn from_rgba(rgba: u32) -> Color {
        Color::from_rgb(((rgba >> 16) & 0xff) as i32, ((rgba >> 8) & 0xff) as i32, (rgba & 0xff) as i32, (rgba >> 24) as i32)
    }

    /// QColor::fromRgba64.
    pub fn from_rgba64(r: u16, g: u16, b: u16, a: u16) -> Color {
        Color { spec: Spec::Rgb, ct: [a, r, g, b, 0] }
    }

    /// QColor::fromHsv(int, int, int, int).
    pub fn from_hsv(h: i32, s: i32, v: i32, a: i32) -> Color {
        Color::from_hue_spec(Spec::Hsv, h, s, v, a)
    }

    /// QColor::fromHsl(int, int, int, int).
    pub fn from_hsl(h: i32, s: i32, l: i32, a: i32) -> Color {
        Color::from_hue_spec(Spec::Hsl, h, s, l, a)
    }

    fn from_hue_spec(spec: Spec, h: i32, s: i32, v: i32, a: i32) -> Color {
        if ((h < 0 || h >= 360) && h != -1) || !(0..=255).contains(&s) || !(0..=255).contains(&v) || !(0..=255).contains(&a) {
            return Color::default();
        }
        let hue = if h == -1 { u16::MAX } else { ((h % 360) * 100) as u16 };
        Color { spec, ct: [(a * 0x101) as u16, hue, (s * 0x101) as u16, (v * 0x101) as u16, 0] }
    }

    /// QColor(Qt::transparent): setRgb(0, 0, 0, 0).
    pub fn transparent() -> Color {
        Color::from_rgb(0, 0, 0, 0)
    }

    /// QColor::fromString (also what a QVariant string converts to).
    pub fn from_string(name: &[u16]) -> Color {
        if name.is_empty() {
            return Color::default();
        }
        if name[0] == b'#' as u16 {
            if let Some((r, g, b, a)) = get_hex_rgb(name) {
                return Color::from_rgba64(r, g, b, a);
            }
        } else if let Some(rgb) = get_named_rgb(name) {
            return Color::from_rgba(rgb);
        }
        Color::default()
    }

    /// QColor::rgba() for an Rgb colour, or an invalid one (its fields read as opaque black).
    /// None for the other specs, whose toRgb is not ported.
    pub fn rgba8(&self) -> Option<u32> {
        match self.spec {
            Spec::Rgb | Spec::Invalid => Some((div_257(self.ct[0]) << 24) | (div_257(self.ct[1]) << 16) | (div_257(self.ct[2]) << 8) | div_257(self.ct[3])),
            _ => None,
        }
    }

    /// QColor::alpha().
    pub fn alpha(&self) -> u32 {
        div_257(self.ct[0])
    }

    /// QColor::name(alpha() != 255 ? HexArgb : HexRgb), the QVariant QColor to QString
    /// conversion (qguivariant.cpp:91-94). Only Rgb colors reach it in QCss (a Value of type
    /// Color always comes from parseHexColor); other specs would need QColor::toRgb, not ported.
    pub fn variant_name(&self) -> Option<String> {
        match self.spec {
            Spec::Rgb => {}
            Spec::Invalid => {
                // rgba() of an invalid color is the zero-initialised argb fields, alpha
                // USHRT_MAX: "#000000".
            }
            _ => return None,
        }
        let (a, r, g, b) = (div_257(self.ct[0]), div_257(self.ct[1]), div_257(self.ct[2]), div_257(self.ct[3]));
        if a != 255 {
            Some(format!("#{a:02x}{r:02x}{g:02x}{b:02x}"))
        } else {
            Some(format!("#{r:02x}{g:02x}{b:02x}"))
        }
    }
}

/// hex2int (qcolor.cpp:33-45).
fn hex2int(s: &[u8], n: usize) -> i32 {
    let mut result = 0i32;
    for &c in &s[..n] {
        result *= 16;
        let h = match c {
            b'0'..=b'9' => (c - b'0') as i32,
            b'a'..=b'f' => (c - b'a' + 10) as i32,
            b'A'..=b'F' => (c - b'A' + 10) as i32,
            _ => return -1,
        };
        result += h;
    }
    result
}

/// get_hex_rgb (qcolor.cpp:47-110), from the QChar overload: at most 13 characters, each
/// through QChar::toLatin1 (0 above U+00FF).
fn get_hex_rgb(name: &[u16]) -> Option<(u16, u16, u16, u16)> {
    if name.len() > 13 {
        return None;
    }
    let tmp: Vec<u8> = name.iter().map(|&u| if u > 0xff { 0 } else { u as u8 }).collect();
    if tmp[0] != b'#' {
        return None;
    }
    let s = &tmp[1..];
    let len = s.len();
    let mut a = 65535i32;
    let (r, g, b);
    if len == 12 {
        r = hex2int(&s[0..], 4);
        g = hex2int(&s[4..], 4);
        b = hex2int(&s[8..], 4);
    } else if len == 9 {
        let (r0, g0, b0) = (hex2int(&s[0..], 3), hex2int(&s[3..], 3), hex2int(&s[6..], 3));
        if r0 == -1 || g0 == -1 || b0 == -1 {
            return None;
        }
        r = (r0 << 4) | (r0 >> 8);
        g = (g0 << 4) | (g0 >> 8);
        b = (b0 << 4) | (b0 >> 8);
    } else if len == 8 {
        a = hex2int(&s[0..], 2) * 0x101;
        r = hex2int(&s[2..], 2) * 0x101;
        g = hex2int(&s[4..], 2) * 0x101;
        b = hex2int(&s[6..], 2) * 0x101;
    } else if len == 6 {
        r = hex2int(&s[0..], 2) * 0x101;
        g = hex2int(&s[2..], 2) * 0x101;
        b = hex2int(&s[4..], 2) * 0x101;
    } else if len == 3 {
        r = hex2int(&s[0..], 1) * 0x1111;
        g = hex2int(&s[1..], 1) * 0x1111;
        b = hex2int(&s[2..], 1) * 0x1111;
    } else {
        r = -1;
        g = -1;
        b = -1;
    }
    if r as u32 > 65535 || g as u32 > 65535 || b as u32 > 65535 || a as u32 > 65535 {
        return None;
    }
    Some((r as u16, g as u16, b as u16, a as u16))
}

/// get_named_rgb (qcolor.cpp:314-330): drop tabs and spaces, lowercase ASCII, and look the
/// result up as a C string, so a character above U+00FF (toLatin1 gives 0) ends the name.
fn get_named_rgb(name: &[u16]) -> Option<u32> {
    if name.len() > 255 {
        return None;
    }
    let mut buf = Vec::new();
    for &u in name {
        if u != b'\t' as u16 && u != b' ' as u16 {
            let c = if u > 0xff { 0 } else { u as u8 };
            buf.push(c.to_ascii_lowercase());
        }
    }
    if let Some(z) = buf.iter().position(|&c| c == 0) {
        buf.truncate(z);
    }
    RGB_TBL.binary_search_by(|(n, _)| n.as_bytes().cmp(&buf[..])).ok().map(|i| RGB_TBL[i].1)
}

/// Qt::BrushStyle values QCss produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum BrushStyle {
    NoBrush = 0,
    SolidPattern = 1,
    LinearGradientPattern = 15,
    RadialGradientPattern = 16,
    ConicalGradientPattern = 17,
}

/// QBrush as QCss builds it: a style and a color. Gradient brushes are not ported: they carry
/// the gradient style and an invalid color, and `is_supported` is false for them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brush {
    pub style: BrushStyle,
    pub color: Color,
}

impl Default for Brush {
    /// QBrush(): NoBrush, black (QBrushData default color is Qt::black).
    fn default() -> Brush {
        Brush { style: BrushStyle::NoBrush, color: Color::from_rgb(0, 0, 0, 255) }
    }
}

impl Brush {
    /// QBrush(const QColor &): SolidPattern, even for an invalid color.
    pub fn solid(color: Color) -> Brush {
        Brush { style: BrushStyle::SolidPattern, color }
    }
    pub fn is_supported(&self) -> bool {
        !matches!(
            self.style,
            BrushStyle::LinearGradientPattern | BrushStyle::RadialGradientPattern | BrushStyle::ConicalGradientPattern
        )
    }
}

/// QPalette::ColorRole count (NColorRoles).
pub const N_COLOR_ROLES: usize = 22;

/// The palette QCss resolves palette(role) through: the app's QGuiApplication::palette(), which
/// this crate does not know. A role left None makes the color accessors return
/// Unsupported::PaletteRole instead of guessing.
#[derive(Clone, Debug, Default)]
pub struct Palette {
    pub colors: [Option<Color>; N_COLOR_ROLES],
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::qstring::utf16;

    #[test]
    fn from_string() {
        assert_eq!(Color::from_string(&utf16("red")), Color::from_rgb(255, 0, 0, 255));
        assert_eq!(Color::from_string(&utf16("Light Blue")), Color::from_rgb(173, 216, 230, 255));
        assert_eq!(Color::from_string(&utf16("transparent")), Color::transparent());
        assert_eq!(Color::from_string(&utf16("#f00")), Color::from_rgb(255, 0, 0, 255));
        assert_eq!(Color::from_string(&utf16("#80ff0000")), Color::from_rgb(255, 0, 0, 128));
        assert!(!Color::from_string(&utf16("#ff00")).is_valid());
        assert!(!Color::from_string(&utf16("nosuchcolor")).is_valid());
        // #rrrgggbbb keeps 12-bit precision, so it is not equal to the 8-bit color.
        assert_ne!(Color::from_string(&utf16("#800000000")), Color::from_rgb(128, 0, 0, 255));
        assert_eq!(Color::from_hsl(0, 255, 128, 255), Color::from_hsl(0, 255, 128, 255));
        assert_ne!(Color::from_hsl(0, 255, 128, 255), Color::from_rgb(255, 0, 0, 255));
        assert_eq!(Color::from_rgb(1, 2, 3, 255).variant_name().unwrap(), "#010203");
    }
}
