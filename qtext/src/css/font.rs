// Copyright (C) 2016-2024 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// The parts of Qt 6.10.3 QFont that QCss::ValueExtractor sets: the request fields, the
// QFontPrivate flags and the resolve mask (qtbase/src/gui/text/qfont.h:113-136, qfont_p.h:38-90),
// the setters with their range checks (qfont.cpp:1023-1078, 1129-1138, 1218-1233, 1275-1337,
// 1388-1397, 1668-1731, 1755-1765, 2731-2738) and operator== (qfont.cpp:1800-1815).
// SPDX-License-Identifier: LGPL-3.0-only

use crate::fixed::Fixed;

/// QFont::ResolveProperties.
pub mod resolve {
    pub const FAMILY: u32 = 0x0001;
    pub const SIZE: u32 = 0x0002;
    pub const STYLE_HINT: u32 = 0x0004;
    pub const STYLE_STRATEGY: u32 = 0x0008;
    pub const WEIGHT: u32 = 0x0010;
    pub const STYLE: u32 = 0x0020;
    pub const UNDERLINE: u32 = 0x0040;
    pub const OVERLINE: u32 = 0x0080;
    pub const STRIKE_OUT: u32 = 0x0100;
    pub const FIXED_PITCH: u32 = 0x0200;
    pub const STRETCH: u32 = 0x0400;
    pub const KERNING: u32 = 0x0800;
    pub const CAPITALIZATION: u32 = 0x1000;
    pub const LETTER_SPACING: u32 = 0x2000;
    pub const WORD_SPACING: u32 = 0x4000;
    pub const HINTING_PREFERENCE: u32 = 0x8000;
    pub const STYLE_NAME: u32 = 0x10000;
    pub const FAMILIES: u32 = 0x20000;
    pub const FEATURES: u32 = 0x40000;
    pub const VARIABLE_AXES: u32 = 0x80000;
    pub const ALL: u32 = 0xfffff;
}

/// QFont::Style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum FontStyle {
    #[default]
    StyleNormal = 0,
    StyleItalic = 1,
    StyleOblique = 2,
}

/// QFont::Capitalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum Capitalization {
    #[default]
    MixedCase = 0,
    AllUppercase = 1,
    AllLowercase = 2,
    SmallCaps = 3,
    Capitalize = 4,
}

/// QFont::Weight values QCss uses.
pub mod weight {
    pub const NORMAL: i32 = 400;
    pub const BOLD: i32 = 700;
}

/// QFont, reduced to what QCss reads and writes. Fields QCss never touches (style hint,
/// stretch, fixed pitch, hinting, features, axes) are not modelled; a FontMetrics implementation
/// that needs them keeps them itself.
#[derive(Clone, Debug)]
pub struct Font {
    /// QFontDef::families.
    pub families: Vec<String>,
    /// QFontDef::pointSize, -1 when the size is in pixels.
    pub point_size: f64,
    /// QFontDef::pixelSize (a qreal), -1 when the size is in points.
    pub pixel_size: f64,
    /// QFontDef::weight, 1-1000.
    pub weight: i32,
    pub style: FontStyle,
    pub underline: bool,
    pub overline: bool,
    pub strike_out: bool,
    pub kerning: bool,
    pub capital: Capitalization,
    pub letter_spacing_is_absolute: bool,
    pub letter_spacing: Fixed,
    pub word_spacing: Fixed,
    /// QFont::resolveMask(): the ResolveProperties bits set on this font.
    pub resolve_mask: u32,
}

impl Default for Font {
    /// A QFontDef/QFontPrivate with no family and no size set: what QFont() is before
    /// QGuiApplication sets the application font. The application font comes from
    /// FontMetrics::application_font.
    fn default() -> Font {
        Font {
            families: Vec::new(),
            point_size: -1.0,
            pixel_size: -1.0,
            weight: weight::NORMAL,
            style: FontStyle::StyleNormal,
            underline: false,
            overline: false,
            strike_out: false,
            kerning: true,
            capital: Capitalization::MixedCase,
            letter_spacing_is_absolute: false,
            letter_spacing: Fixed(0),
            word_spacing: Fixed(0),
            resolve_mask: 0,
        }
    }
}

impl PartialEq for Font {
    /// QFont::operator==, over the fields modelled here. QFontDef::operator== does not compare
    /// pointSize; QFont::operator== adds it. The resolve mask is not compared.
    fn eq(&self, o: &Font) -> bool {
        self.pixel_size == o.pixel_size
            && self.weight == o.weight
            && self.style == o.style
            && self.families == o.families
            && self.point_size == o.point_size
            && self.underline == o.underline
            && self.overline == o.overline
            && self.strike_out == o.strike_out
            && self.kerning == o.kerning
            && self.capital == o.capital
            && self.letter_spacing_is_absolute == o.letter_spacing_is_absolute
            && self.letter_spacing == o.letter_spacing
            && self.word_spacing == o.word_spacing
    }
}

impl Font {
    /// QFont::pointSizeF.
    pub fn point_size_f(&self) -> f64 {
        self.point_size
    }
    /// QFont::pixelSize: the qreal request truncated to int.
    pub fn pixel_size(&self) -> i32 {
        self.pixel_size as i32
    }

    /// QFont::setPointSizeF: ignored (with a warning) when <= 0.
    pub fn set_point_size_f(&mut self, point_size: f64) {
        if point_size <= 0.0 {
            return;
        }
        self.point_size = point_size;
        self.pixel_size = -1.0;
        self.resolve_mask |= resolve::SIZE;
    }

    /// QFont::setPixelSize: ignored (with a warning) when <= 0.
    pub fn set_pixel_size(&mut self, pixel_size: i32) {
        if pixel_size <= 0 {
            return;
        }
        self.pixel_size = pixel_size as f64;
        self.point_size = -1.0;
        self.resolve_mask |= resolve::SIZE;
    }

    pub fn set_style(&mut self, style: FontStyle) {
        self.style = style;
        self.resolve_mask |= resolve::STYLE;
    }

    /// QFont::setWeight: clamped to 1-1000 (with a warning).
    pub fn set_weight(&mut self, weight: i32) {
        self.weight = weight.clamp(1, 1000);
        self.resolve_mask |= resolve::WEIGHT;
    }

    pub fn set_families(&mut self, families: Vec<String>) {
        self.families = families;
        self.resolve_mask |= resolve::FAMILIES;
    }

    pub fn set_kerning(&mut self, enable: bool) {
        self.kerning = enable;
        self.resolve_mask |= resolve::KERNING;
    }

    pub fn set_underline(&mut self, enable: bool) {
        self.underline = enable;
        self.resolve_mask |= resolve::UNDERLINE;
    }

    pub fn set_overline(&mut self, enable: bool) {
        self.overline = enable;
        self.resolve_mask |= resolve::OVERLINE;
    }

    pub fn set_strike_out(&mut self, enable: bool) {
        self.strike_out = enable;
        self.resolve_mask |= resolve::STRIKE_OUT;
    }

    pub fn set_capitalization(&mut self, caps: Capitalization) {
        self.capital = caps;
        self.resolve_mask |= resolve::CAPITALIZATION;
    }

    /// QFont::setLetterSpacing(type, spacing): absolute is QFont::AbsoluteSpacing, else
    /// PercentageSpacing. The value is stored as QFixed::fromReal.
    pub fn set_letter_spacing(&mut self, absolute: bool, spacing: f64) {
        self.letter_spacing = Fixed::from_real(spacing);
        self.letter_spacing_is_absolute = absolute;
        self.resolve_mask |= resolve::LETTER_SPACING;
    }

    pub fn set_word_spacing(&mut self, spacing: f64) {
        self.word_spacing = Fixed::from_real(spacing);
        self.resolve_mask |= resolve::WORD_SPACING;
    }
}

/// What QCss asks of the font system: QFont() (the application font, resolve mask 0) and
/// QFontMetrics(f).height() / xHeight() for em and ex lengths (qcssparser.cpp:461-467).
pub trait FontMetrics {
    fn application_font(&self) -> Font;
    fn height(&self, f: &Font) -> i32;
    fn x_height(&self, f: &Font) -> i32;
}
