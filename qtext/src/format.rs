// QTextFormat's property map and the getters layout reads (qtbase/src/gui/text/qtextformat.h and
// qtextformat.cpp, Qt 6.10.3). SPDX-License-Identifier: LGPL-3.0-only

use std::collections::BTreeMap;

/// A property value: the types the HTML importer stores.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Bool(bool),
    Str(String),
    StrList(Vec<String>),
    /// QTextLength: (type, value). Type 0 variable, 1 fixed, 2 percentage.
    Length(i32, f64),
    Lengths(Vec<(i32, f64)>),
    /// Colors, brushes, pens: layout never reads them.
    Other(String),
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
    pub const TEXT_VERTICAL_ALIGNMENT: u32 = 0x2021;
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Format {
    /// QTextFormat::type(): 1 block, 2 char, 3 list, 5 frame.
    pub format_type: i32,
    pub props: BTreeMap<u32, Value>,
}

impl Format {
    pub fn has(&self, id: u32) -> bool {
        self.props.contains_key(&id)
    }

    /// QTextFormat::doubleProperty: 0 unless the value is a double (ints count, as QVariant
    /// converts them).
    pub fn double(&self, id: u32) -> f64 {
        match self.props.get(&id) {
            Some(Value::Num(v)) => *v,
            _ => 0.0,
        }
    }

    /// QTextFormat::intProperty.
    pub fn int(&self, id: u32) -> i32 {
        match self.props.get(&id) {
            Some(Value::Num(v)) => *v as i32,
            Some(Value::Bool(b)) => *b as i32,
            _ => 0,
        }
    }

    pub fn bool(&self, id: u32) -> bool {
        match self.props.get(&id) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Num(v)) => *v != 0.0,
            _ => false,
        }
    }

    pub fn length(&self, id: u32) -> (i32, f64) {
        match self.props.get(&id) {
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
