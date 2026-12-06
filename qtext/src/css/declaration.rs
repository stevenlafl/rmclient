// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QCss::Declaration's value accessors (qcssparser.cpp:1502-1918) and the color,
// brush, border style and alignment parsing they share with ValueExtractor: parseAlignment
// (:724-745), parseColorValue (:747-838), colorFromData (:840-848), parseBrushValue (:850-961),
// brushFromData (:963-970), parseStyleValue (:972-1006). SPDX-License-Identifier: LGPL-3.0-only
//
// Qt caches each accessor's result in Declaration::d->parsed. The cache is left out: for every
// accessor here the cached and uncached paths return the same value.

use super::color::{Brush, Color, Palette};
use super::generated::{ATTACHMENTS, ORIGINS, REPEATS};
use super::parser::Parser;
use super::qstring::{ends_with_ci, to_double, to_int, to_string, trimmed, utf16};
use super::*;

/// QCss::ColorData.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorData {
    Invalid,
    /// type Color. The color itself may be invalid (a name QColor::fromString rejects).
    Color(Color),
    /// type Role: a QPalette::ColorRole.
    Role(i32),
}

/// QCss::BrushData, without gradients (they return Unsupported::Gradient instead).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BrushData {
    Invalid,
    Brush(Brush),
    Role(i32),
}

fn palette_color(pal: &Palette, role: i32) -> Result<Color, Unsupported> {
    pal.colors.get(role as usize).copied().flatten().ok_or(Unsupported::PaletteRole(role))
}

/// parseAlignment (qcssparser.cpp:724-745). Never returns 0 for a known identifier: a lone
/// value that is not an alignment still gets HCenter from the second fix-up.
pub(crate) fn parse_alignment(values: &[Value]) -> u32 {
    let mut a = [0u32; 2];
    for i in 0..values.len().min(2) {
        if values[i].type_ != ValueType::KnownIdentifier {
            break;
        }
        let v = values[i].variant.to_int();
        a[i] = match KnownValue::from_i32(v) {
            Some(KnownValue::Value_Left) => align::LEFT,
            Some(KnownValue::Value_Right) => align::RIGHT,
            Some(KnownValue::Value_Top) => align::TOP,
            Some(KnownValue::Value_Bottom) => align::BOTTOM,
            Some(KnownValue::Value_Center) => align::CENTER,
            _ => a[i],
        };
    }

    if a[0] == align::CENTER && a[1] != 0 && a[1] != align::CENTER {
        a[0] = if a[1] == align::LEFT || a[1] == align::RIGHT { align::VCENTER } else { align::HCENTER };
    }
    if (a[1] == 0 || a[1] == align::CENTER) && a[0] != align::CENTER {
        a[1] = if a[0] == align::LEFT || a[0] == align::RIGHT { align::VCENTER } else { align::HCENTER };
    }
    a[0] | a[1]
}

/// parseColorValue (qcssparser.cpp:747-838).
pub fn parse_color_value(v: &Value) -> ColorData {
    let mut v = v.clone();
    if v.type_ == ValueType::Identifier || v.type_ == ValueType::String {
        // QVariant::convert to QColor: QColor::fromString of the string, invalid on failure.
        v.variant = Variant::Color(Color::from_string(&utf16(&v.variant.to_string())));
        v.type_ = ValueType::Color;
    }

    if v.type_ == ValueType::Color {
        return ColorData::Color(match v.variant {
            Variant::Color(c) => c,
            _ => Color::default(),
        });
    }

    if v.type_ == ValueType::KnownIdentifier && v.variant.to_int() == KnownValue::Value_Transparent as i32 {
        return ColorData::Color(Color::transparent());
    }

    if v.type_ != ValueType::Function {
        return ColorData::Invalid;
    }

    let lst = v.variant.to_string_list();
    if lst.len() != 2 {
        return ColorData::Invalid;
    }

    let identifier = &lst[0];
    if eq_ci(&utf16(identifier), &utf16("palette")) {
        let role = find_value(&to_string(trimmed(&utf16(&lst[1])))) as i32;
        if role >= KnownValue::Value_FirstColorRole as i32 && role <= KnownValue::Value_LastColorRole as i32 {
            return ColorData::Role(role - KnownValue::Value_FirstColorRole as i32);
        }
        return ColorData::Invalid;
    }

    let rgb = identifier.starts_with("rgb");
    let hsv = !rgb && identifier.starts_with("hsv");
    let hsl = !rgb && !hsv && identifier.starts_with("hsl");

    if !rgb && !hsv && !hsl {
        return ColorData::Invalid;
    }

    let id16 = utf16(identifier);
    let has_alpha = id16.len() == 4 && id16[3] == b'a' as u16;
    if id16.len() > 3 && !has_alpha {
        return ColorData::Invalid;
    }

    let mut p = Parser::new(&lst[1], false);
    if !p.test_expr() {
        return ColorData::Invalid;
    }

    let mut color_digits = Vec::new();
    if !p.parse_expr(&mut color_digits) {
        return ColorData::Invalid;
    }
    let token_count = color_digits.len();

    let mut i = 0;
    while i < token_count.min(7) {
        if color_digits[i].type_ == ValueType::Percentage {
            let max_range = if rgb || i != 0 { 255.0 } else { 359.0 };
            color_digits[i].variant = Variant::Double(color_digits[i].variant.to_real() * (max_range / 100.0));
            color_digits[i].type_ = ValueType::Number;
        } else if color_digits[i].type_ != ValueType::Number {
            return ColorData::Invalid;
        }
        i += 2;
    }

    if token_count < 5 {
        return ColorData::Invalid;
    }

    if has_alpha && token_count != 7 {
        return ColorData::Invalid;
    }
    if !has_alpha && token_count != 5 {
        return ColorData::Invalid;
    }

    let v1 = color_digits[0].variant.to_int();
    let v2 = color_digits[2].variant.to_int();
    let v3 = color_digits[4].variant.to_int();
    let mut alpha = 255;
    if token_count == 7 {
        let alpha_value = color_digits[6].variant.to_int();
        if alpha_value <= 1 {
            alpha = (color_digits[6].variant.to_real() * 255.0) as i32;
        } else {
            alpha = alpha_value;
        }
    }

    ColorData::Color(if rgb {
        Color::from_rgb(v1, v2, v3, alpha)
    } else if hsv {
        Color::from_hsv(v1, v2, v3, alpha)
    } else {
        Color::from_hsl(v1, v2, v3, alpha)
    })
}

/// colorFromData (qcssparser.cpp:840-848).
fn color_from_data(c: ColorData, pal: &Palette) -> Result<Color, Unsupported> {
    match c {
        ColorData::Color(c) => Ok(c),
        ColorData::Role(r) => palette_color(pal, r),
        ColorData::Invalid => Ok(Color::default()),
    }
}

/// parseBrushValue (qcssparser.cpp:850-961). Gradient functions are not ported.
pub(crate) fn parse_brush_value(v: &Value) -> Result<BrushData, Unsupported> {
    match parse_color_value(v) {
        ColorData::Color(c) => return Ok(BrushData::Brush(Brush::solid(c))),
        ColorData::Role(r) => return Ok(BrushData::Role(r)),
        ColorData::Invalid => {}
    }

    if v.type_ != ValueType::Function {
        return Ok(BrushData::Invalid);
    }

    let lst = v.variant.to_string_list();
    if lst.len() != 2 {
        return Ok(BrushData::Invalid);
    }

    let grad_funcs = ["qlineargradient", "qradialgradient", "qconicalgradient", "qgradient"];
    if !grad_funcs.contains(&qstring::to_lower(&lst[0]).as_str()) {
        return Ok(BrushData::Invalid);
    }
    Err(Unsupported::Gradient)
}

/// brushFromData (qcssparser.cpp:963-970). An Invalid BrushData holds QBrush().
pub(crate) fn brush_from_data(c: BrushData, pal: &Palette) -> Result<Brush, Unsupported> {
    match c {
        BrushData::Role(r) => Ok(Brush::solid(palette_color(pal, r)?)),
        BrushData::Brush(b) => Ok(b),
        BrushData::Invalid => Ok(Brush::default()),
    }
}

/// parseStyleValue (qcssparser.cpp:972-1006).
pub(crate) fn parse_style_value(v: &Value) -> BorderStyle {
    use BorderStyle::*;
    if v.type_ == ValueType::KnownIdentifier {
        match KnownValue::from_i32(v.variant.to_int()) {
            Some(KnownValue::Value_None) => return BorderStyle_None,
            Some(KnownValue::Value_Dotted) => return BorderStyle_Dotted,
            Some(KnownValue::Value_Dashed) => return BorderStyle_Dashed,
            Some(KnownValue::Value_Solid) => return BorderStyle_Solid,
            Some(KnownValue::Value_Double) => return BorderStyle_Double,
            Some(KnownValue::Value_DotDash) => return BorderStyle_DotDash,
            Some(KnownValue::Value_DotDotDash) => return BorderStyle_DotDotDash,
            Some(KnownValue::Value_Groove) => return BorderStyle_Groove,
            Some(KnownValue::Value_Ridge) => return BorderStyle_Ridge,
            Some(KnownValue::Value_Inset) => return BorderStyle_Inset,
            Some(KnownValue::Value_Outset) => return BorderStyle_Outset,
            Some(KnownValue::Value_Native) => return BorderStyle_Native,
            _ => {}
        }
    }
    BorderStyle_Unknown
}

/// intValueHelper (qcssparser.cpp:1627-1644).
fn int_value_helper(v: &Value, unit: Option<&str>) -> Option<i32> {
    if unit.is_some() && v.type_ != ValueType::Length {
        return None;
    }
    let mut s = utf16(&v.variant.to_string());
    if let Some(unit) = unit {
        if !ends_with_ci(&s, unit) {
            return None;
        }
        s.truncate(s.len() - utf16(unit).len());
    }
    let (val, ok) = to_int(&s);
    ok.then_some(val)
}

/// Fill the four edges from the first one to four values the way Qt's *Values helpers do
/// (`if (i == 0) ... else if (i == 1) ...`), `i` being how many were set.
fn spread<T: Copy>(c: &mut [T; 4], i: usize, empty: T) {
    match i {
        0 => *c = [empty; 4],
        1 => {
            c[3] = c[0];
            c[2] = c[0];
            c[1] = c[0];
        }
        2 => {
            c[2] = c[0];
            c[3] = c[1];
        }
        3 => c[3] = c[1],
        _ => {}
    }
}

impl Declaration {
    /// Declaration::colorValue (qcssparser.cpp:1504-1533). QColor() unless there is exactly one
    /// value.
    pub fn color_value(&self, pal: &Palette) -> Result<Color, Unsupported> {
        if self.values.len() != 1 {
            return Ok(Color::default());
        }
        color_from_data(parse_color_value(&self.values[0]), pal)
    }

    /// Declaration::brushValue (qcssparser.cpp:1535-1557). QBrush() unless there is exactly one
    /// value.
    pub fn brush_value(&self, pal: &Palette) -> Result<Brush, Unsupported> {
        if self.values.len() != 1 {
            return Ok(Brush::default());
        }
        brush_from_data(parse_brush_value(&self.values[0])?, pal)
    }

    /// Declaration::brushValues (qcssparser.cpp:1559-1603).
    pub fn brush_values(&self, c: &mut [Brush; 4], pal: &Palette) -> Result<(), Unsupported> {
        let n = self.values.len().min(4);
        for i in 0..n {
            c[i] = brush_from_data(parse_brush_value(&self.values[i])?, pal)?;
        }
        spread(c, n, Brush::default());
        Ok(())
    }

    /// Declaration::realValue (qcssparser.cpp:1605-1625).
    pub fn real_value(&self, unit: Option<&str>) -> Option<f64> {
        if self.values.len() != 1 {
            return None;
        }
        let v = &self.values[0];
        if unit.is_some() && v.type_ != ValueType::Length {
            return None;
        }
        let mut s = utf16(&v.variant.to_string());
        if let Some(unit) = unit {
            if !ends_with_ci(&s, unit) {
                return None;
            }
            s.truncate(s.len() - utf16(unit).len());
        }
        let (val, ok) = to_double(&s);
        ok.then_some(val)
    }

    /// Declaration::intValue (qcssparser.cpp:1646-1651).
    pub fn int_value(&self, unit: Option<&str>) -> Option<i32> {
        if self.values.len() != 1 {
            return None;
        }
        int_value_helper(&self.values[0], unit)
    }

    /// Declaration::styleValue (qcssparser.cpp:1739-1744).
    pub fn style_value(&self) -> BorderStyle {
        if self.values.len() != 1 {
            return BorderStyle::BorderStyle_None;
        }
        parse_style_value(&self.values[0])
    }

    /// Declaration::styleValues (qcssparser.cpp:1746-1755).
    pub fn style_values(&self, s: &mut [BorderStyle; 4]) {
        let n = self.values.len().min(4);
        for i in 0..n {
            s[i] = parse_style_value(&self.values[i]);
        }
        spread(s, n, BorderStyle::BorderStyle_None);
    }

    /// Declaration::repeatValue (qcssparser.cpp:1757-1767).
    pub fn repeat_value(&self) -> Repeat {
        if self.values.len() != 1 {
            return Repeat::Repeat_Unknown;
        }
        Repeat::from_i32(find_known_value(&self.values[0].variant.to_string(), &REPEATS).unwrap_or(0))
    }

    /// Declaration::originValue (qcssparser.cpp:1769-1779).
    pub fn origin_value(&self) -> Origin {
        if self.values.len() != 1 {
            return Origin::Origin_Unknown;
        }
        Origin::from_i32(find_known_value(&self.values[0].variant.to_string(), &ORIGINS).unwrap_or(0))
    }

    /// Declaration::attachmentValue (qcssparser.cpp:1793-1803).
    pub fn attachment_value(&self) -> Attachment {
        if self.values.len() != 1 {
            return Attachment::Attachment_Unknown;
        }
        Attachment::from_i32(find_known_value(&self.values[0].variant.to_string(), &ATTACHMENTS).unwrap_or(0))
    }

    /// Declaration::uriValue (qcssparser.cpp:1819-1824).
    pub fn uri_value(&self) -> String {
        match self.values.first() {
            Some(v) if v.type_ == ValueType::Uri => v.variant.to_string(),
            _ => String::new(),
        }
    }

    /// Declaration::alignmentValue (qcssparser.cpp:1826-1836), a Qt::Alignment.
    pub fn alignment_value(&self) -> u32 {
        if self.values.is_empty() || self.values.len() > 2 {
            return align::LEFT | align::TOP;
        }
        parse_alignment(&self.values)
    }

    /// Declaration::borderCollapseValue (qcssparser.cpp:1883-1889).
    pub fn border_collapse_value(&self) -> bool {
        self.values.len() == 1 && self.values[0].to_string() == "collapse"
    }

    /// Declaration::dashArray (qcssparser.cpp:1891-1918).
    pub fn dash_array(&self) -> Vec<f64> {
        if self.property_id != Property::QtStrokeDashArray || self.values.is_empty() {
            return Vec::new();
        }
        let mut is_valid = true;
        let mut dashes = Vec::new();
        for (i, v) in self.values.iter().enumerate() {
            // Separators must be at odd indices and Numbers at even indices.
            let is_valid_separator = (i & 1) == 1 && v.type_ == ValueType::TermOperatorComma;
            let is_valid_number = (i & 1) == 0 && v.type_ == ValueType::Number;
            if !is_valid_number && !is_valid_separator {
                is_valid = false;
                break;
            } else if is_valid_number {
                let (d, ok) = v.variant.to_real_ok();
                dashes.push(d);
                if !ok {
                    is_valid = false;
                    break;
                }
            }
        }
        is_valid &= dashes.len() & 1 == 0;
        if is_valid { dashes } else { Vec::new() }
    }
}

use super::qstring::eq_ci;
