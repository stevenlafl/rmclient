// Copyright (C) 2021 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// QTextFormat's property map and the getters layout reads (qtbase/src/gui/text/qtextformat.h and
// qtextformat.cpp, Qt 6.10.3). SPDX-License-Identifier: LGPL-3.0-only

/// A property value: the types the HTML importer stores.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// QMetaType::Int (and the other integer types).
    Int(i32),
    /// QMetaType::Double or Float.
    Double(f64),
    Bool(bool),
    Str(String),
    StrList(Vec<String>),
    /// QTextLength: (type, value). Type 0 variable, 1 fixed, 2 percentage.
    Length(i32, f64),
    Lengths(Vec<(i32, f64)>),
    /// Colors, brushes, pens: layout never reads them.
    Other(String),
    /// A solid brush's colour as QRgb (0xAARRGGBB), kept where drawing needs it: the table
    /// border brush.
    Brush(u32),
}

impl Value {
    /// QVariant::toInt: doubles round half away from zero (qIntegerConversionFromFPHelper,
    /// qmetatype.cpp), bools give 0 or 1, numeric strings parse.
    pub fn to_int(&self) -> i32 {
        match self {
            Value::Int(v) => *v,
            Value::Double(v) if v.is_nan() => 0,
            Value::Double(v) => v.round() as i64 as i32,
            Value::Bool(b) => *b as i32,
            Value::Str(s) => s.trim().parse::<i64>().map(|v| v as i32).unwrap_or(0),
            _ => 0,
        }
    }
    /// QVariant::toReal.
    pub fn to_real(&self) -> f64 {
        match self {
            Value::Int(v) => *v as f64,
            Value::Double(v) => *v,
            Value::Bool(b) => *b as i32 as f64,
            Value::Str(s) => s.trim().parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    /// QVariant::toBool.
    pub fn to_bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            Value::Int(v) => *v != 0,
            Value::Double(v) => *v != 0.0,
            Value::Str(s) => !(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false")),
            _ => false,
        }
    }
}

/// QTextFormat::Property ids (qtextformat.h:105-230).
pub mod prop {
    pub const OBJECT_INDEX: u32 = 0x0;
    pub const CSS_FLOAT: u32 = 0x0800;
    pub const LAYOUT_DIRECTION: u32 = 0x0801;
    pub const BLOCK_ALIGNMENT: u32 = 0x1010;
    pub const BLOCK_TOP_MARGIN: u32 = 0x1030;
    pub const BLOCK_BOTTOM_MARGIN: u32 = 0x1031;
    pub const BLOCK_LEFT_MARGIN: u32 = 0x1032;
    pub const BLOCK_RIGHT_MARGIN: u32 = 0x1033;
    pub const TEXT_INDENT: u32 = 0x1034;
    pub const BLOCK_INDENT: u32 = 0x1040;
    pub const LINE_HEIGHT: u32 = 0x1048;
    pub const LINE_HEIGHT_TYPE: u32 = 0x1049;
    pub const BLOCK_NON_BREAKABLE_LINES: u32 = 0x1050;
    pub const FONT_CAPITALIZATION: u32 = 0x1FE0;
    pub const FONT_LETTER_SPACING: u32 = 0x1FE1;
    pub const FONT_WORD_SPACING: u32 = 0x1FE2;
    pub const FONT_FAMILIES: u32 = 0x1FE7;
    pub const FONT_STYLE_NAME: u32 = 0x1FE8;
    pub const FONT_LETTER_SPACING_TYPE: u32 = 0x1FE9;
    pub const FONT_STRETCH: u32 = 0x1FEA;
    pub const FONT_POINT_SIZE: u32 = 0x2001;
    pub const FONT_SIZE_ADJUSTMENT: u32 = 0x2002;
    pub const FONT_WEIGHT: u32 = 0x2003;
    pub const FONT_ITALIC: u32 = 0x2004;
    pub const FONT_FIXED_PITCH: u32 = 0x2008;
    pub const FONT_PIXEL_SIZE: u32 = 0x2009;
    pub const FONT_UNDERLINE: u32 = 0x2005;
    pub const FONT_OVERLINE: u32 = 0x2006;
    pub const FONT_STRIKE_OUT: u32 = 0x2007;
    pub const FONT_STYLE_HINT: u32 = 0x1FE3;
    pub const FONT_STYLE_STRATEGY: u32 = 0x1FE4;
    pub const FONT_KERNING: u32 = 0x1FE5;
    pub const FONT_HINTING_PREFERENCE: u32 = 0x1FE6;
    pub const BACKGROUND_BRUSH: u32 = 0x820;
    pub const FOREGROUND_BRUSH: u32 = 0x821;
    pub const BACKGROUND_IMAGE_URL: u32 = 0x823;
    pub const BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH: u32 = 0x1060;
    pub const HEADING_LEVEL: u32 = 0x1070;
    pub const BLOCK_QUOTE_LEVEL: u32 = 0x1080;
    pub const BLOCK_CODE_LANGUAGE: u32 = 0x1090;
    pub const BLOCK_MARKER: u32 = 0x10A0;
    pub const TEXT_UNDERLINE_COLOR: u32 = 0x2020;
    pub const TEXT_VERTICAL_ALIGNMENT: u32 = 0x2021;
    pub const TEXT_OUTLINE: u32 = 0x2022;
    pub const TEXT_UNDERLINE_STYLE: u32 = 0x2023;
    pub const TEXT_TOOL_TIP: u32 = 0x2024;
    pub const IS_ANCHOR: u32 = 0x2030;
    pub const ANCHOR_HREF: u32 = 0x2031;
    pub const ANCHOR_NAME: u32 = 0x2032;
    pub const LIST_STYLE: u32 = 0x3000;
    pub const LIST_INDENT: u32 = 0x3001;
    pub const LIST_NUMBER_PREFIX: u32 = 0x3002;
    pub const LIST_NUMBER_SUFFIX: u32 = 0x3003;
    pub const LIST_START: u32 = 0x3004;
    pub const IMAGE_NAME: u32 = 0x5000;
    pub const IMAGE_TITLE: u32 = 0x5001;
    pub const IMAGE_ALT_TEXT: u32 = 0x5002;
    pub const IMAGE_WIDTH: u32 = 0x5010;
    pub const IMAGE_HEIGHT: u32 = 0x5011;
    pub const IMAGE_MAX_WIDTH: u32 = 0x5015;
    pub const OBJECT_TYPE: u32 = 0x2f00;
    pub const FRAME_BORDER: u32 = 0x4000;
    pub const FRAME_MARGIN: u32 = 0x4001;
    pub const FRAME_PADDING: u32 = 0x4002;
    pub const FRAME_WIDTH: u32 = 0x4003;
    pub const FRAME_HEIGHT: u32 = 0x4004;
    pub const FRAME_TOP_MARGIN: u32 = 0x4005;
    pub const FRAME_BOTTOM_MARGIN: u32 = 0x4006;
    pub const FRAME_LEFT_MARGIN: u32 = 0x4007;
    pub const FRAME_RIGHT_MARGIN: u32 = 0x4008;
    pub const FRAME_BORDER_BRUSH: u32 = 0x4009;
    pub const FRAME_BORDER_STYLE: u32 = 0x4010;
    pub const TABLE_COLUMNS: u32 = 0x4100;
    pub const TABLE_COLUMN_WIDTH_CONSTRAINTS: u32 = 0x4101;
    pub const TABLE_CELL_SPACING: u32 = 0x4102;
    pub const TABLE_CELL_PADDING: u32 = 0x4103;
    pub const TABLE_HEADER_ROW_COUNT: u32 = 0x4104;
    pub const TABLE_BORDER_COLLAPSE: u32 = 0x4105;
    pub const TABLE_CELL_ROW_SPAN: u32 = 0x4810;
    pub const TABLE_CELL_COLUMN_SPAN: u32 = 0x4811;
    /// Top, bottom, left, right (QTextFormat's order for cell paddings, borders, styles, brushes).
    pub const TABLE_CELL_PADDING_TBLR: [u32; 4] = [0x4812, 0x4813, 0x4814, 0x4815];
    pub const TABLE_CELL_BORDER_TBLR: [u32; 4] = [0x4816, 0x4817, 0x4818, 0x4819];
    pub const TABLE_CELL_BORDER_STYLE_TBLR: [u32; 4] = [0x481a, 0x481b, 0x481c, 0x481d];
    pub const TABLE_CELL_BORDER_BRUSH_TBLR: [u32; 4] = [0x481e, 0x481f, 0x4820, 0x4821];
    pub const PAGE_BREAK_POLICY: u32 = 0x7000;
}

/// QTextFormat::PageBreakFlag.
pub mod page_break {
    pub const ALWAYS_BEFORE: i32 = 0x001;
    pub const ALWAYS_AFTER: i32 = 0x010;
}

/// QTextBlockFormat::LineHeightTypes.
pub mod line_height {
    pub const SINGLE: i32 = 0;
    pub const PROPORTIONAL: i32 = 1;
    pub const FIXED: i32 = 2;
    pub const MINIMUM: i32 = 3;
    pub const LINE_DISTANCE: i32 = 4;
}

/// QTextFormat::FormatType.
pub mod format_type {
    pub const INVALID: i32 = 0;
    pub const BLOCK: i32 = 1;
    pub const CHAR: i32 = 2;
    pub const LIST: i32 = 3;
    pub const FRAME: i32 = 5;
}

/// QTextFormat. Properties keep their insertion order, as QTextFormatPrivate's QList does: Qt
/// compares formats property by property in that order, so the same properties set in a
/// different order make a different format index, which splits fragments and text items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Format {
    /// QTextFormat::type(): 1 block, 2 char, 3 list, 5 frame.
    pub format_type: i32,
    pub props: Vec<(u32, Value)>,
}

impl Format {
    pub fn block() -> Format {
        Format { format_type: format_type::BLOCK, props: Vec::new() }
    }
    pub fn char() -> Format {
        Format { format_type: format_type::CHAR, props: Vec::new() }
    }

    /// QTextFormat::setProperty (insertProperty): replace in place, else append. An invalid
    /// QVariant would clear; callers use clear.
    pub fn set(&mut self, id: u32, v: Value) {
        match self.props.iter_mut().find(|(k, _)| *k == id) {
            Some(p) => p.1 = v,
            None => self.props.push((id, v)),
        }
    }
    pub fn set_int(&mut self, id: u32, v: i32) {
        self.set(id, Value::Int(v));
    }
    pub fn set_double(&mut self, id: u32, v: f64) {
        self.set(id, Value::Double(v));
    }
    pub fn set_bool(&mut self, id: u32, v: bool) {
        self.set(id, Value::Bool(v));
    }
    pub fn set_str(&mut self, id: u32, v: &str) {
        self.set(id, Value::Str(v.to_string()));
    }
    pub fn clear(&mut self, id: u32) {
        self.props.retain(|(k, _)| *k != id);
    }
    pub fn get(&self, id: u32) -> Option<&Value> {
        self.props.iter().find(|(k, _)| *k == id).map(|(_, v)| v)
    }
    pub fn property_count(&self) -> usize {
        self.props.len()
    }

    /// QTextFormat::merge: the other format's properties win; formats of different types
    /// don't merge.
    pub fn merge(&mut self, other: &Format) {
        if self.format_type != other.format_type {
            return;
        }
        for (k, v) in &other.props {
            self.set(*k, v.clone());
        }
    }

    pub fn has(&self, id: u32) -> bool {
        self.get(id).is_some()
    }

    /// QTextFormat::doubleProperty: 0 unless the value is a double.
    pub fn double(&self, id: u32) -> f64 {
        match self.get(id) {
            Some(Value::Double(v)) => *v,
            _ => 0.0,
        }
    }

    /// QTextFormat::intProperty: 0 unless the value is an int, except that a missing or
    /// non-int LayoutDirection reads as Qt::LayoutDirectionAuto (2).
    pub fn int(&self, id: u32) -> i32 {
        match self.get(id) {
            Some(Value::Int(v)) => *v,
            _ if id == prop::LAYOUT_DIRECTION => 2,
            _ => 0,
        }
    }

    /// QTextFormat::boolProperty: false unless the value is a bool.
    pub fn bool(&self, id: u32) -> bool {
        matches!(self.get(id), Some(Value::Bool(true)))
    }

    /// QTextFormat::stringProperty.
    pub fn string(&self, id: u32) -> String {
        match self.get(id) {
            Some(Value::Str(s)) => s.clone(),
            _ => String::new(),
        }
    }

    pub fn length(&self, id: u32) -> (i32, f64) {
        match self.get(id) {
            Some(Value::Length(t, v)) => (*t, *v),
            _ => (0, 0.0),
        }
    }

    // QTextFrameFormat: the side margins fall back to margin() (qtextformat.cpp:2948-3040).
    fn frame_side(&self, id: u32) -> f64 {
        if self.has(id) { self.double(id) } else { self.double(prop::FRAME_MARGIN) }
    }
    pub fn frame_top_margin(&self) -> f64 {
        self.frame_side(prop::FRAME_TOP_MARGIN)
    }
    pub fn frame_bottom_margin(&self) -> f64 {
        self.frame_side(prop::FRAME_BOTTOM_MARGIN)
    }
    pub fn frame_left_margin(&self) -> f64 {
        self.frame_side(prop::FRAME_LEFT_MARGIN)
    }
    pub fn frame_right_margin(&self) -> f64 {
        self.frame_side(prop::FRAME_RIGHT_MARGIN)
    }

    /// QTextBlockFormat::lineHeight(scriptLineHeight, scaling).
    pub fn line_height(&self, script_line_height: f64, scaling: f64) -> f64 {
        let v = self.double(prop::LINE_HEIGHT);
        match self.int(prop::LINE_HEIGHT_TYPE) {
            line_height::SINGLE => script_line_height,
            line_height::PROPORTIONAL => script_line_height * v / 100.0,
            line_height::FIXED => v * scaling,
            line_height::MINIMUM => script_line_height.max(v * scaling),
            line_height::LINE_DISTANCE => script_line_height + v * scaling,
            _ => 0.0,
        }
    }

    pub fn page_break_policy(&self) -> i32 {
        self.int(prop::PAGE_BREAK_POLICY)
    }
}
