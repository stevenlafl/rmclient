// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QCss::ValueExtractor (qcssparser_p.h:852-888): the constructor, lengthValue
// and lengthValueFromData (qcssparser.cpp:434-467), textLength (:469-476), lengthValue(decl)
// and lengthValues (:478-523), extractBox (:568-593), sizeValue(s) (:605-631), extractBorder
// (:633-689), borderValue (:1008-1057), parseShorthandBackgroundProperty and extractBackground
// (:1059-1165), the font helpers and extractFont (:1167-1413, :1438-1444).
// SPDX-License-Identifier: LGPL-3.0-only

use super::color::{Brush, Color, Palette};
use super::declaration::{brush_from_data, parse_alignment, parse_brush_value, parse_style_value, BrushData};
use super::font::{weight, Capitalization, Font, FontMetrics, FontStyle};
use super::generated::REPEATS;
use super::qstring::{ends_with_ci, q_bound, q_round, to_double, utf16};
use super::*;

/// QCss::LengthData::unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LengthUnit {
    None,
    Px,
    Ex,
    Em,
    Percent,
}

/// QCss::LengthData.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LengthData {
    pub number: f64,
    pub unit: LengthUnit,
}

/// QSize.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

/// QTextLength::Type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum TextLengthType {
    VariableLength = 0,
    FixedLength = 1,
    PercentageLength = 2,
}

/// QTextLength.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextLength {
    pub type_: TextLengthType,
    pub value: f64,
}

/// QCss::ValueExtractor.
pub struct ValueExtractor<'a> {
    declarations: &'a [Declaration],
    metrics: &'a dyn FontMetrics,
    f: Font,
    adjustment: i32,
    /// 0 before extraction, 1 when some font declaration hit, 2 when none did.
    font_extracted: i32,
    pal: Palette,
}

/// ValueExtractor::lengthValue(const Value&) (qcssparser.cpp:439-459): the unit from a px, ex or
/// em suffix (case-insensitive), else Percent for a Percentage value; the number is what
/// QString::toDouble makes of the rest, 0 when it fails. The text is the variant's string, so
/// a known identifier contributes its enum number (`auto` is 37).
pub fn length_value_of(v: &Value) -> LengthData {
    let mut s = utf16(&v.variant.to_string());
    let mut unit = LengthUnit::None;
    if ends_with_ci(&s, "px") {
        unit = LengthUnit::Px;
    } else if ends_with_ci(&s, "ex") {
        unit = LengthUnit::Ex;
    } else if ends_with_ci(&s, "em") {
        unit = LengthUnit::Em;
    }

    if unit != LengthUnit::None {
        s.truncate(s.len() - 2);
    } else if v.type_ == ValueType::Percentage {
        unit = LengthUnit::Percent;
    }

    LengthData { number: to_double(&s).0, unit }
}

impl<'a> ValueExtractor<'a> {
    /// ValueExtractor(declarations, QPalette()) with `f` = QFont(), the application font (resolve
    /// mask 0), and an empty palette: a palette(role) color then gives Unsupported.
    pub fn new(declarations: &'a [Declaration], metrics: &'a dyn FontMetrics) -> ValueExtractor<'a> {
        ValueExtractor::with_palette(declarations, metrics, Palette::default())
    }

    pub fn with_palette(declarations: &'a [Declaration], metrics: &'a dyn FontMetrics, pal: Palette) -> ValueExtractor<'a> {
        let f = metrics.application_font();
        ValueExtractor { declarations, metrics, f, adjustment: 0, font_extracted: 0, pal }
    }

    /// lengthValueFromData (qcssparser.cpp:461-467): em is QFontMetrics(f).height(), ex is
    /// xHeight(), of the font extracted so far.
    pub fn length_value_from_data(&self, data: &LengthData) -> i32 {
        let scale = match data.unit {
            LengthUnit::Ex => self.metrics.x_height(&self.f),
            LengthUnit::Em => self.metrics.height(&self.f),
            _ => 1,
        };
        // raised lower limit due to the implementation of qRound()
        q_round(q_bound(i32::MIN as f64 + 0.1, scale as f64 * data.number, i32::MAX as f64))
    }

    /// ValueExtractor::textLength.
    pub fn text_length(&self, decl: &Declaration) -> TextLength {
        let data = length_value_of(&decl.values[0]);
        if data.unit == LengthUnit::Percent {
            return TextLength { type_: TextLengthType::PercentageLength, value: data.number };
        }
        TextLength { type_: TextLengthType::FixedLength, value: self.length_value_from_data(&data) as f64 }
    }

    /// ValueExtractor::lengthValue(const Declaration&): the first value, 0 when there is none.
    pub fn length_value(&self, decl: &Declaration) -> i32 {
        if decl.values.is_empty() {
            return 0;
        }
        self.length_value_from_data(&length_value_of(&decl.values[0]))
    }

    /// ValueExtractor::lengthValues: up to four values spread over top, right, bottom, left.
    pub fn length_values(&self, decl: &Declaration, m: &mut [i32; 4]) {
        let zero = LengthData { number: 0.0, unit: LengthUnit::None };
        let mut datas = [zero; 4];
        let n = decl.values.len().min(4);
        for i in 0..n {
            datas[i] = length_value_of(&decl.values[i]);
        }
        match n {
            0 => datas = [zero; 4],
            1 => {
                datas[3] = datas[0];
                datas[2] = datas[0];
                datas[1] = datas[0];
            }
            2 => {
                datas[2] = datas[0];
                datas[3] = datas[1];
            }
            3 => datas[3] = datas[1],
            _ => {}
        }
        for i in 0..4 {
            m[i] = self.length_value_from_data(&datas[i]);
        }
    }

    /// ValueExtractor::extractBox (qcssparser.cpp:568-593). Runs the font extraction first, so
    /// em and ex use the node's font. Only the edges a declaration names are written.
    pub fn extract_box(&mut self, margins: &mut [i32; 4], paddings: &mut [i32; 4], mut spacing: Option<&mut i32>) -> bool {
        self.extract_font_private();
        let mut hit = false;
        for decl in self.declarations {
            use Property::*;
            match decl.property_id {
                PaddingLeft => paddings[LEFT_EDGE] = self.length_value(decl),
                PaddingRight => paddings[RIGHT_EDGE] = self.length_value(decl),
                PaddingTop => paddings[TOP_EDGE] = self.length_value(decl),
                PaddingBottom => paddings[BOTTOM_EDGE] = self.length_value(decl),
                Padding => self.length_values(decl, paddings),

                MarginLeft => margins[LEFT_EDGE] = self.length_value(decl),
                MarginRight => margins[RIGHT_EDGE] = self.length_value(decl),
                MarginTop => margins[TOP_EDGE] = self.length_value(decl),
                MarginBottom => margins[BOTTOM_EDGE] = self.length_value(decl),
                Margin => self.length_values(decl, margins),
                QtSpacing => {
                    if let Some(sp) = spacing.as_deref_mut() {
                        *sp = self.length_value(decl);
                    }
                }

                _ => continue,
            }
            hit = true;
        }

        hit
    }

    /// ValueExtractor::sizeValue (qcssparser.cpp:605-624).
    fn size_value(&self, decl: &Declaration) -> Size {
        let none = LengthData { number: 0.0, unit: LengthUnit::None };
        let mut x = [none, none];
        if !decl.values.is_empty() {
            x[0] = length_value_of(&decl.values[0]);
        }
        if decl.values.len() > 1 {
            x[1] = length_value_of(&decl.values[1]);
        } else {
            x[1] = x[0];
        }
        Size { width: self.length_value_from_data(&x[0]), height: self.length_value_from_data(&x[1]) }
    }

    fn size_values(&self, decl: &Declaration, radii: &mut [Size; 4]) {
        radii[0] = self.size_value(decl);
        for i in 1..4 {
            radii[i] = radii[0];
        }
    }

    /// ValueExtractor::extractBorder (qcssparser.cpp:633-689).
    pub fn extract_border(
        &mut self,
        borders: &mut [i32; 4],
        colors: &mut [Brush; 4],
        styles: &mut [BorderStyle; 4],
        radii: &mut [Size; 4],
    ) -> Result<bool, Unsupported> {
        self.extract_font_private();
        let mut hit = false;
        for decl in self.declarations {
            use Property::*;
            match decl.property_id {
                BorderLeftWidth => borders[LEFT_EDGE] = self.length_value(decl),
                BorderRightWidth => borders[RIGHT_EDGE] = self.length_value(decl),
                BorderTopWidth => borders[TOP_EDGE] = self.length_value(decl),
                BorderBottomWidth => borders[BOTTOM_EDGE] = self.length_value(decl),
                BorderWidth => self.length_values(decl, borders),

                BorderLeftColor => colors[LEFT_EDGE] = decl.brush_value(&self.pal)?,
                BorderRightColor => colors[RIGHT_EDGE] = decl.brush_value(&self.pal)?,
                BorderTopColor => colors[TOP_EDGE] = decl.brush_value(&self.pal)?,
                BorderBottomColor => colors[BOTTOM_EDGE] = decl.brush_value(&self.pal)?,
                BorderColor => decl.brush_values(colors, &self.pal)?,

                BorderTopStyle => styles[TOP_EDGE] = decl.style_value(),
                BorderBottomStyle => styles[BOTTOM_EDGE] = decl.style_value(),
                BorderLeftStyle => styles[LEFT_EDGE] = decl.style_value(),
                BorderRightStyle => styles[RIGHT_EDGE] = decl.style_value(),
                BorderStyles => decl.style_values(styles),

                BorderTopLeftRadius => radii[0] = self.size_value(decl),
                BorderTopRightRadius => radii[1] = self.size_value(decl),
                BorderBottomLeftRadius => radii[2] = self.size_value(decl),
                BorderBottomRightRadius => radii[3] = self.size_value(decl),
                BorderRadius => self.size_values(decl, radii),

                BorderLeft => self.border_value(decl, &mut borders[LEFT_EDGE], &mut styles[LEFT_EDGE], &mut colors[LEFT_EDGE])?,
                BorderTop => self.border_value(decl, &mut borders[TOP_EDGE], &mut styles[TOP_EDGE], &mut colors[TOP_EDGE])?,
                BorderRight => self.border_value(decl, &mut borders[RIGHT_EDGE], &mut styles[RIGHT_EDGE], &mut colors[RIGHT_EDGE])?,
                BorderBottom => {
                    self.border_value(decl, &mut borders[BOTTOM_EDGE], &mut styles[BOTTOM_EDGE], &mut colors[BOTTOM_EDGE])?
                }
                Border => {
                    self.border_value(decl, &mut borders[LEFT_EDGE], &mut styles[LEFT_EDGE], &mut colors[LEFT_EDGE])?;
                    borders[TOP_EDGE] = borders[LEFT_EDGE];
                    borders[RIGHT_EDGE] = borders[LEFT_EDGE];
                    borders[BOTTOM_EDGE] = borders[LEFT_EDGE];
                    styles[TOP_EDGE] = styles[LEFT_EDGE];
                    styles[RIGHT_EDGE] = styles[LEFT_EDGE];
                    styles[BOTTOM_EDGE] = styles[LEFT_EDGE];
                    colors[TOP_EDGE] = colors[LEFT_EDGE];
                    colors[RIGHT_EDGE] = colors[LEFT_EDGE];
                    colors[BOTTOM_EDGE] = colors[LEFT_EDGE];
                }

                _ => continue,
            }
            hit = true;
        }

        Ok(hit)
    }

    /// ValueExtractor::borderValue (qcssparser.cpp:1008-1057): [width] [style] [color], in that
    /// order, each optional. Starts from width 0, style none, QColor().
    fn border_value(&self, decl: &Declaration, width: &mut i32, style: &mut BorderStyle, color: &mut Brush) -> Result<(), Unsupported> {
        *width = 0;
        *style = BorderStyle::BorderStyle_None;
        *color = Brush::solid(Color::default());

        let values = &decl.values;
        if values.is_empty() {
            return Ok(());
        }

        let mut i = 0;
        if values[i].type_ == ValueType::Length || values[i].type_ == ValueType::Number {
            let data = length_value_of(&values[i]);
            *width = self.length_value_from_data(&data);
            i += 1;
            if i >= values.len() {
                return Ok(());
            }
        }

        let s = parse_style_value(&values[i]);
        if s != BorderStyle::BorderStyle_Unknown {
            *style = s;
            i += 1;
            if i >= values.len() {
                return Ok(());
            }
        }

        let data = parse_brush_value(&values[i])?;
        if data != BrushData::Invalid {
            *color = brush_from_data(data, &self.pal)?;
        }
        Ok(())
    }

    /// ValueExtractor::extractBackground (qcssparser.cpp:1105-1165). `alignment` is a
    /// Qt::Alignment.
    #[allow(clippy::too_many_arguments)]
    pub fn extract_background(
        &self,
        brush: &mut Brush,
        image: &mut String,
        repeat: &mut Repeat,
        alignment: &mut u32,
        origin: &mut Origin,
        attachment: &mut Attachment,
        clip: &mut Origin,
    ) -> Result<bool, Unsupported> {
        let mut hit = false;
        for decl in self.declarations {
            if decl.values.is_empty() {
                continue;
            }
            let val = &decl.values[0];
            use Property::*;
            match decl.property_id {
                BackgroundColor => *brush = decl.brush_value(&self.pal)?,
                BackgroundImage => {
                    if val.type_ == ValueType::Uri {
                        *image = val.variant.to_string();
                    }
                }
                BackgroundRepeat => {
                    *repeat = Repeat::from_i32(find_known_value(&val.variant.to_string(), &REPEATS).unwrap_or(0));
                }
                BackgroundPosition => *alignment = decl.alignment_value(),
                BackgroundOrigin => *origin = decl.origin_value(),
                BackgroundClip => *clip = decl.origin_value(),
                Background => {
                    let brush_data = parse_shorthand_background_property(&decl.values, image, repeat, alignment)?;
                    *brush = brush_from_data(brush_data, &self.pal)?;
                }
                BackgroundAttachment => *attachment = decl.attachment_value(),
                _ => continue,
            }
            hit = true;
        }
        Ok(hit)
    }

    /// ValueExtractor::extractFont(QFont*, int*) (qcssparser.cpp:1379-1413). The first call
    /// applies every font declaration to `font` and remembers the result as the extractor's
    /// font; later calls (including the one extractBox makes first) copy that font and
    /// adjustment back out. `font_size_adjustment` is the -1..3 of small..xx-large, -255 from
    /// the `font` shorthand, else left as passed.
    pub fn extract_font(&mut self, font: &mut Font, font_size_adjustment: &mut i32) -> bool {
        if self.font_extracted != 0 {
            *font = self.f.clone();
            *font_size_adjustment = self.adjustment;
            return self.font_extracted == 1;
        }

        let mut hit = false;
        for decl in self.declarations {
            if decl.values.is_empty() {
                continue;
            }
            let val = &decl.values[0];
            use Property::*;
            match decl.property_id {
                FontSize => {
                    set_font_size_from_value(val, font, font_size_adjustment);
                }
                FontStyle => {
                    set_font_style_from_value(val, font);
                }
                FontWeight => {
                    set_font_weight_from_value(val, font);
                }
                FontFamily => {
                    set_font_family_from_values(&decl.values, font, 0);
                }
                FontKerning => {
                    set_font_kerning_from_value(val, font);
                }
                TextDecoration => set_text_decoration_from_values(&decl.values, font),
                Font => parse_shorthand_font_property(&decl.values, font, font_size_adjustment),
                FontVariant => set_font_variant_from_value(val, font),
                TextTransform => set_text_transform_from_value(val, font),
                LetterSpacing => set_letter_spacing_from_value(val, font),
                WordSpacing => set_word_spacing_from_value(val, font),
                _ => continue,
            }
            hit = true;
        }

        self.f = font.clone();
        self.adjustment = *font_size_adjustment;
        self.font_extracted = if hit { 1 } else { 2 };
        hit
    }

    /// ValueExtractor::extractFont() (qcssparser.cpp:1438-1444): extracts into the member font
    /// itself, with a dummy adjustment of -255.
    fn extract_font_private(&mut self) {
        if self.font_extracted != 0 {
            return;
        }
        let mut f = self.f.clone();
        let mut dummy = -255;
        self.extract_font(&mut f, &mut dummy);
    }

    /// The font extracted so far (the private member `f`).
    pub fn font(&self) -> &Font {
        &self.f
    }
}

/// parseShorthandBackgroundProperty (qcssparser.cpp:1059-1103). Returns the brush data; sets
/// image, repeat and alignment (starting from none, Repeat_XY and AlignTop | AlignLeft).
fn parse_shorthand_background_property(
    values: &[Value],
    image: &mut String,
    repeat: &mut Repeat,
    alignment: &mut u32,
) -> Result<BrushData, Unsupported> {
    let mut brush = BrushData::Invalid;
    *image = String::new();
    *repeat = Repeat::Repeat_XY;
    *alignment = align::TOP | align::LEFT;

    let mut i = 0usize;
    while i < values.len() {
        let v = &values[i];
        if v.type_ == ValueType::Uri {
            *image = v.variant.to_string();
            i += 1;
            continue;
        } else if v.type_ == ValueType::KnownIdentifier && v.variant.to_int() == KnownValue::Value_None as i32 {
            *image = String::new();
            i += 1;
            continue;
        } else if v.type_ == ValueType::KnownIdentifier && v.variant.to_int() == KnownValue::Value_Transparent as i32 {
            brush = BrushData::Brush(Brush::solid(Color::transparent()));
        }

        let repeat_attempt = Repeat::from_i32(find_known_value(&v.variant.to_string(), &REPEATS).unwrap_or(0));
        if repeat_attempt != Repeat::Repeat_Unknown {
            *repeat = repeat_attempt;
            i += 1;
            continue;
        }

        if v.type_ == ValueType::KnownIdentifier {
            let start = i;
            let mut count = 1;
            if i + 1 < values.len() && values[i + 1].type_ == ValueType::KnownIdentifier {
                i += 1;
                count += 1;
            }
            let a = parse_alignment(&values[start..start + count]);
            if a != 0 {
                *alignment = a;
                i += 1;
                continue;
            }
            i -= count - 1;
        }

        brush = parse_brush_value(v)?;
        i += 1;
    }
    Ok(brush)
}

/// setFontSizeFromValue (qcssparser.cpp:1167-1202): small..xx-large set the adjustment; a
/// length in pt or px sets the size; anything else (em, %, ex, a bare number) does nothing.
fn set_font_size_from_value(value: &Value, font: &mut Font, font_size_adjustment: &mut i32) -> bool {
    if value.type_ == ValueType::KnownIdentifier {
        let adj = match KnownValue::from_i32(value.variant.to_int()) {
            Some(KnownValue::Value_Small) => -1,
            Some(KnownValue::Value_Medium) => 0,
            Some(KnownValue::Value_Large) => 1,
            Some(KnownValue::Value_XLarge) => 2,
            Some(KnownValue::Value_XXLarge) => 3,
            _ => return false,
        };
        *font_size_adjustment = adj;
        return true;
    }
    if value.type_ != ValueType::Length {
        return false;
    }

    let mut valid = false;
    let mut s = utf16(&value.variant.to_string());
    if ends_with_ci(&s, "pt") {
        s.truncate(s.len() - 2);
        // QVariant::convert(qreal), then toReal.
        let (d, ok) = to_double(&s);
        if ok {
            font.set_point_size_f(q_bound(0.0, d, ((1 << 24) - 1) as f64));
            valid = true;
        }
    } else if ends_with_ci(&s, "px") {
        s.truncate(s.len() - 2);
        // QVariant::convert(qreal), then toInt: std::round of the double.
        let (d, ok) = to_double(&s);
        if ok {
            let px = Variant::Double(d).to_int();
            font.set_pixel_size(px.clamp(0, (1 << 24) - 1));
            valid = true;
        }
    }
    valid
}

/// setFontStyleFromValue (qcssparser.cpp:1204-1215).
fn set_font_style_from_value(value: &Value, font: &mut Font) -> bool {
    if value.type_ != ValueType::KnownIdentifier {
        return false;
    }
    match KnownValue::from_i32(value.variant.to_int()) {
        Some(KnownValue::Value_Normal) => font.set_style(FontStyle::StyleNormal),
        Some(KnownValue::Value_Italic) => font.set_style(FontStyle::StyleItalic),
        Some(KnownValue::Value_Oblique) => font.set_style(FontStyle::StyleOblique),
        _ => return false,
    }
    true
}

/// setFontKerningFromValue (qcssparser.cpp:1217-1228).
fn set_font_kerning_from_value(value: &Value, font: &mut Font) -> bool {
    if value.type_ != ValueType::KnownIdentifier {
        return false;
    }
    match KnownValue::from_i32(value.variant.to_int()) {
        Some(KnownValue::Value_Normal) => font.set_kerning(true),
        Some(KnownValue::Value_None) => font.set_kerning(false),
        Some(KnownValue::Value_Auto) => {}
        _ => return false,
    }
    true
}

/// setFontWeightFromValue (qcssparser.cpp:1230-1245): normal, bold, or a number rounded and
/// bounded to 0-1001 (then QFont::setWeight clamps to 1-1000).
fn set_font_weight_from_value(value: &Value, font: &mut Font) -> bool {
    if value.type_ == ValueType::KnownIdentifier {
        match KnownValue::from_i32(value.variant.to_int()) {
            Some(KnownValue::Value_Normal) => {
                font.set_weight(weight::NORMAL);
                return true;
            }
            Some(KnownValue::Value_Bold) => {
                font.set_weight(weight::BOLD);
                return true;
            }
            _ => {}
        }
        return false;
    }
    if value.type_ != ValueType::Number {
        return false;
    }
    font.set_weight(q_round(q_bound(0.0, value.variant.to_real(), 1001.0)));
    true
}

/// setFontFamilyFromValues (qcssparser.cpp:1252-1279): words joined by spaces, families split
/// at commas, stopping at the first value whose string is empty. Each value contributes its
/// variant's string, so a known identifier contributes its enum number.
fn set_font_family_from_values(values: &[Value], font: &mut Font, start: usize) -> bool {
    let mut family = String::new();
    let mut families = Vec::new();
    let mut should_add_space = false;
    for v in values.iter().skip(start) {
        if v.type_ == ValueType::TermOperatorComma {
            families.push(std::mem::take(&mut family));
            should_add_space = false;
            continue;
        }
        let s = v.variant.to_string();
        if s.is_empty() {
            break;
        }
        if should_add_space {
            family.push(' ');
        }
        family.push_str(&s);
        should_add_space = true;
    }
    if !family.is_empty() {
        families.push(family);
    }
    if families.is_empty() {
        return false;
    }
    font.set_families(families);
    true
}

/// setTextDecorationFromValues (qcssparser.cpp:1281-1298).
fn set_text_decoration_from_values(values: &[Value], font: &mut Font) {
    for value in values {
        if value.type_ != ValueType::KnownIdentifier {
            continue;
        }
        match KnownValue::from_i32(value.variant.to_int()) {
            Some(KnownValue::Value_Underline) => font.set_underline(true),
            Some(KnownValue::Value_Overline) => font.set_overline(true),
            Some(KnownValue::Value_LineThrough) => font.set_strike_out(true),
            Some(KnownValue::Value_None) => {
                font.set_underline(false);
                font.set_overline(false);
                font.set_strike_out(false);
            }
            _ => {}
        }
    }
}

/// setLetterSpacingFromValue (qcssparser.cpp:1300-1316): em as PercentageSpacing
/// (val + 1) * 100, px as AbsoluteSpacing.
fn set_letter_spacing_from_value(value: &Value, font: &mut Font) {
    let mut s = utf16(&value.variant.to_string());
    if ends_with_ci(&s, "em") {
        s.truncate(s.len() - 2);
        let (val, ok) = to_double(&s);
        if ok {
            font.set_letter_spacing(false, (val + 1.0) * 100.0);
        }
    } else if ends_with_ci(&s, "px") {
        s.truncate(s.len() - 2);
        let (val, ok) = to_double(&s);
        if ok {
            font.set_letter_spacing(true, val);
        }
    }
}

/// setWordSpacingFromValue (qcssparser.cpp:1318-1329).
fn set_word_spacing_from_value(value: &Value, font: &mut Font) {
    let mut s = utf16(&value.variant.to_string());
    if ends_with_ci(&s, "px") {
        s.truncate(s.len() - 2);
        let (val, ok) = to_double(&s);
        if ok {
            font.set_word_spacing(val);
        }
    }
}

/// parseShorthandFontProperty (qcssparser.cpp:1331-1354): resets style and weight to normal and
/// the adjustment to -255, then [style|weight]* [size] [family...].
fn parse_shorthand_font_property(values: &[Value], font: &mut Font, font_size_adjustment: &mut i32) {
    font.set_style(FontStyle::StyleNormal);
    font.set_weight(weight::NORMAL);
    *font_size_adjustment = -255;

    let mut i = 0;
    while i < values.len() {
        if set_font_style_from_value(&values[i], font) || set_font_weight_from_value(&values[i], font) {
            i += 1;
        } else {
            break;
        }
    }

    if i < values.len() {
        set_font_size_from_value(&values[i], font, font_size_adjustment);
        i += 1;
    }

    if i < values.len() {
        set_font_family_from_values(values, font, i);
    }
}

/// setFontVariantFromValue (qcssparser.cpp:1356-1365).
fn set_font_variant_from_value(value: &Value, font: &mut Font) {
    if value.type_ == ValueType::KnownIdentifier {
        match KnownValue::from_i32(value.variant.to_int()) {
            Some(KnownValue::Value_Normal) => font.set_capitalization(Capitalization::MixedCase),
            Some(KnownValue::Value_SmallCaps) => font.set_capitalization(Capitalization::SmallCaps),
            _ => {}
        }
    }
}

/// setTextTransformFromValue (qcssparser.cpp:1367-1377).
fn set_text_transform_from_value(value: &Value, font: &mut Font) {
    if value.type_ == ValueType::KnownIdentifier {
        match KnownValue::from_i32(value.variant.to_int()) {
            Some(KnownValue::Value_None) => font.set_capitalization(Capitalization::MixedCase),
            Some(KnownValue::Value_Uppercase) => font.set_capitalization(Capitalization::AllUppercase),
            Some(KnownValue::Value_Lowercase) => font.set_capitalization(Capitalization::AllLowercase),
            _ => {}
        }
    }
}
