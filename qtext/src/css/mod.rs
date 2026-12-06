// Copyright (C) 2016-2018 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QCss, the CSS engine QTextDocument::setHtml runs:
// qtbase/src/gui/text/qcssparser_p.h (types, :56-850), qcssparser.cpp and the generated
// qcssscanner.cpp. SPDX-License-Identifier: LGPL-3.0-only
//
// What is ported is everything qtexthtmlparser.cpp reaches: the scanner, Parser, StyleSheet,
// selectors and StyleSelector (the cascade), Declaration's value accessors, color parsing and
// ValueExtractor's font, box, border and background extraction. Widget styling (extractPalette,
// extractGeometry, extractPosition, extractOutline, extractImage, extractIcon, border-image,
// style features) is not, nor are gradients and palette colors, which have no source here: the
// accessors that would need them return Unsupported.
//
// Qt keeps QString (UTF-16) throughout; the scanner and parser work on UTF-16 code units, and
// values reach callers as Rust Strings. Declaration::parsed, Qt's per-declaration cache, is left
// out: every reachable accessor computes the same result with or without it (checked for each
// writer and reader of `parsed` that qtexthtmlparser.cpp reaches).

pub mod color;
mod declaration;
pub mod extractor;
pub mod font;
pub mod generated;
pub mod parser;
pub mod qstring;
pub mod scanner;
pub mod selector;

pub use color::{Brush, BrushStyle, Color, Palette, Spec};
pub use declaration::{parse_color_value, ColorData};
pub use extractor::{LengthData, LengthUnit, Size, TextLength, ValueExtractor};
pub use font::{Capitalization, Font, FontMetrics, FontStyle};
pub use generated::{KnownValue, Property};
pub use parser::Parser;
pub use scanner::{Scanner, Symbol, TokenType};
pub use selector::{NodePtr, StyleSelector, StyleSelectorState};

use qstring::{compare_ci, utf16};

/// Qt::CaseSensitivity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseSensitivity {
    CaseInsensitive = 0,
    CaseSensitive = 1,
}

/// Something Qt computes from state this port does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// A palette(role) color or brush (QPalette::ColorRole), and the Palette given has no color
    /// for it. qtexthtmlparser reaches this for `<a href>` (color: palette(link)).
    PaletteRole(i32),
    /// qlineargradient, qradialgradient, qconicalgradient or qgradient (parseBrushValue,
    /// qcssparser.cpp:862-960).
    Gradient,
}

/// QCss::BorderStyle.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum BorderStyle {
    BorderStyle_Unknown = 0,
    #[default]
    BorderStyle_None = 1,
    BorderStyle_Dotted = 2,
    BorderStyle_Dashed = 3,
    BorderStyle_Solid = 4,
    BorderStyle_Double = 5,
    BorderStyle_DotDash = 6,
    BorderStyle_DotDotDash = 7,
    BorderStyle_Groove = 8,
    BorderStyle_Ridge = 9,
    BorderStyle_Inset = 10,
    BorderStyle_Outset = 11,
    BorderStyle_Native = 12,
    NumKnownBorderStyles = 13,
}

/// QCss::Edge, the index into the four-element arrays.
pub const TOP_EDGE: usize = 0;
pub const RIGHT_EDGE: usize = 1;
pub const BOTTOM_EDGE: usize = 2;
pub const LEFT_EDGE: usize = 3;

/// QCss::Repeat.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum Repeat {
    #[default]
    Repeat_Unknown = 0,
    Repeat_None = 1,
    Repeat_X = 2,
    Repeat_Y = 3,
    Repeat_XY = 4,
    NumKnownRepeats = 5,
}

/// QCss::Origin.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum Origin {
    #[default]
    Origin_Unknown = 0,
    Origin_Padding = 1,
    Origin_Border = 2,
    Origin_Content = 3,
    Origin_Margin = 4,
    NumKnownOrigins = 5,
}

/// QCss::Attachment.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum Attachment {
    #[default]
    Attachment_Unknown = 0,
    Attachment_Fixed = 1,
    Attachment_Scroll = 2,
    NumKnownAttachments = 3,
}

impl Repeat {
    fn from_i32(i: i32) -> Repeat {
        [Repeat::Repeat_Unknown, Repeat::Repeat_None, Repeat::Repeat_X, Repeat::Repeat_Y, Repeat::Repeat_XY]
            .get(i as usize)
            .copied()
            .unwrap_or(Repeat::Repeat_Unknown)
    }
}
impl Origin {
    fn from_i32(i: i32) -> Origin {
        [Origin::Origin_Unknown, Origin::Origin_Padding, Origin::Origin_Border, Origin::Origin_Content, Origin::Origin_Margin]
            .get(i as usize)
            .copied()
            .unwrap_or(Origin::Origin_Unknown)
    }
}
impl Attachment {
    fn from_i32(i: i32) -> Attachment {
        [Attachment::Attachment_Unknown, Attachment::Attachment_Fixed, Attachment::Attachment_Scroll]
            .get(i as usize)
            .copied()
            .unwrap_or(Attachment::Attachment_Unknown)
    }
}

/// QCss::StyleFeature.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum StyleFeature {
    StyleFeature_None = 0,
    StyleFeature_BackgroundColor = 1,
    StyleFeature_BackgroundGradient = 2,
    NumKnownStyleFeatures = 4,
}

/// Qt::AlignmentFlag values parseAlignment produces.
pub mod align {
    pub const LEFT: u32 = 0x0001;
    pub const RIGHT: u32 = 0x0002;
    pub const HCENTER: u32 = 0x0004;
    pub const JUSTIFY: u32 = 0x0008;
    pub const TOP: u32 = 0x0020;
    pub const BOTTOM: u32 = 0x0040;
    pub const VCENTER: u32 = 0x0080;
    pub const CENTER: u32 = HCENTER | VCENTER;
}

/// QCss::Value::Type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum ValueType {
    #[default]
    Unknown = 0,
    Number = 1,
    Percentage = 2,
    Length = 3,
    String = 4,
    Identifier = 5,
    KnownIdentifier = 6,
    Uri = 7,
    Color = 8,
    Function = 9,
    TermOperatorSlash = 10,
    TermOperatorComma = 11,
}

/// The QVariant inside a QCss::Value, with the types QCss stores in it and QVariant's
/// conversions between them.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Variant {
    #[default]
    Invalid,
    Int(i32),
    Double(f64),
    String(String),
    StringList(Vec<String>),
    Color(Color),
}

impl Variant {
    /// QVariant::toString.
    pub fn to_string(&self) -> String {
        match self {
            Variant::Invalid => String::new(),
            Variant::Int(i) => i.to_string(),
            Variant::Double(d) => qstring::number_g(*d),
            Variant::String(s) => s.clone(),
            Variant::StringList(l) => {
                if l.len() == 1 {
                    l[0].clone()
                } else {
                    String::new()
                }
            }
            Variant::Color(c) => c.variant_name().unwrap_or_default(),
        }
    }

    /// QVariant::toLongLong(&ok).
    pub fn to_long_long(&self) -> (i64, bool) {
        match self {
            Variant::Int(i) => (*i as i64, true),
            Variant::Double(d) => {
                if d.is_nan() {
                    (0, false)
                } else {
                    (qstring::double_to_long_long(*d), true)
                }
            }
            Variant::String(s) => qstring::to_long_long(&utf16(s), 10),
            _ => (0, false),
        }
    }

    /// QVariant::toInt(&ok). A string goes through toLongLong and is then truncated to int,
    /// without a range check (qmetatype.cpp:1140-1148).
    pub fn to_int_ok(&self) -> (i32, bool) {
        match self {
            Variant::Double(d) => qstring::double_to_int(*d),
            _ => {
                let (v, ok) = self.to_long_long();
                (v as i32, ok)
            }
        }
    }

    /// QVariant::toInt().
    pub fn to_int(&self) -> i32 {
        self.to_int_ok().0
    }

    /// QVariant::toReal(&ok) / toDouble(&ok). A string that overflows gives +-inf with ok false,
    /// as QString::toDouble does.
    pub fn to_real_ok(&self) -> (f64, bool) {
        match self {
            Variant::Int(i) => (*i as f64, true),
            Variant::Double(d) => (*d, true),
            Variant::String(s) => qstring::to_double(&utf16(s)),
            _ => (0.0, false),
        }
    }

    pub fn to_real(&self) -> f64 {
        self.to_real_ok().0
    }

    /// QVariant::toStringList.
    pub fn to_string_list(&self) -> Vec<String> {
        match self {
            Variant::StringList(l) => l.clone(),
            Variant::String(s) => vec![s.clone()],
            _ => Vec::new(),
        }
    }
}

/// QCss::Value.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Value {
    pub type_: ValueType,
    pub variant: Variant,
}

impl Value {
    /// QCss::Value::toString (qcssparser.cpp:283-290): a known identifier gives its name, through
    /// indexOfId.
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        if self.type_ == ValueType::KnownIdentifier {
            let id = self.variant.to_int();
            generated::INDEX_OF_ID
                .get(id as usize)
                .and_then(|&i| generated::VALUES.get(i as usize))
                .map(|(n, _)| n.to_string())
                .unwrap_or_default()
        } else {
            self.variant.to_string()
        }
    }

    /// For a KnownIdentifier value, the KnownValue its variant holds (the
    /// `static_cast<QCss::KnownValue>(variant.toInt())` qtexthtmlparser does).
    pub fn known_value(&self) -> KnownValue {
        if self.type_ == ValueType::KnownIdentifier {
            KnownValue::from_i32(self.variant.to_int()).unwrap_or(KnownValue::UnknownValue)
        } else {
            KnownValue::UnknownValue
        }
    }
}

/// QCss::Declaration (its DeclarationData, without the `parsed` cache).
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub property: String,
    pub property_id: Property,
    pub values: Vec<Value>,
    pub important: bool,
    pub inheritable: bool,
}

impl Default for Declaration {
    fn default() -> Declaration {
        Declaration {
            property: String::new(),
            property_id: Property::UnknownProperty,
            values: Vec::new(),
            important: false,
            inheritable: false,
        }
    }
}

impl Declaration {
    pub fn is_empty(&self) -> bool {
        self.property.is_empty() && self.property_id == Property::UnknownProperty
    }
}

/// QCss::Pseudo.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Pseudo {
    pub type_: u64,
    pub name: String,
    pub function: String,
    pub negated: bool,
}

/// PseudoClass_* constants (qcssparser_p.h:476-523) the cascade tests.
pub mod pseudo_class {
    pub const UNKNOWN: u64 = 0x0000000000000000;
    pub const ENABLED: u64 = 0x0000000000000001;
    pub const UNSPECIFIED: u64 = 0x0000000000000100;
    pub const ANY: u64 = 0x0000ffffffffffff;
}

/// QCss::AttributeSelector::ValueMatchType.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ValueMatchType {
    #[default]
    NoMatch,
    MatchEqual,
    MatchIncludes,
    MatchDashMatch,
    MatchBeginsWith,
    MatchEndsWith,
    MatchContains,
}

/// QCss::AttributeSelector.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AttributeSelector {
    pub name: String,
    pub value: String,
    pub value_match_criterium: ValueMatchType,
}

/// QCss::BasicSelector::Relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Relation {
    #[default]
    NoRelation,
    MatchNextSelectorIfAncestor,
    MatchNextSelectorIfParent,
    MatchNextSelectorIfDirectAdjecent,
    MatchNextSelectorIfIndirectAdjecent,
}

/// QCss::BasicSelector.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BasicSelector {
    pub element_name: String,
    pub ids: Vec<String>,
    pub pseudos: Vec<Pseudo>,
    pub attribute_selectors: Vec<AttributeSelector>,
    pub relation_to_next: Relation,
}

/// QCss::Selector.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Selector {
    pub basic_selectors: Vec<BasicSelector>,
}

/// QCss::StyleRule.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct StyleRule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    pub order: i32,
}

/// QCss::MediaRule.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MediaRule {
    pub media: Vec<String>,
    pub style_rules: Vec<StyleRule>,
}

/// QCss::PageRule.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PageRule {
    pub selector: String,
    pub declarations: Vec<Declaration>,
}

/// QCss::AnimationRule::AnimationRuleSet.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AnimationRuleSet {
    /// Left uninitialised in Qt when the selector is neither a percentage, "from" nor "to";
    /// 0 here.
    pub key_frame: f32,
    pub declarations: Vec<Declaration>,
}

/// QCss::AnimationRule.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AnimationRule {
    pub anim_name: String,
    pub rule_sets: Vec<AnimationRuleSet>,
}

/// QCss::ImportRule.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ImportRule {
    pub href: String,
    pub media: Vec<String>,
}

/// QCss::StyleSheetOrigin.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum StyleSheetOrigin {
    #[default]
    StyleSheetOrigin_Unspecified = 0,
    StyleSheetOrigin_UserAgent = 1,
    StyleSheetOrigin_User = 2,
    StyleSheetOrigin_Author = 3,
    StyleSheetOrigin_Inline = 4,
}

/// A QMultiHash<QString, StyleRule>: values per key in insertion order. QMultiHash iterates a
/// key's values most recent first (insertMulti prepends, qhash.h:206-210), so readers walk
/// each Vec backwards.
pub type RuleIndex = std::collections::HashMap<String, Vec<StyleRule>>;

/// QCss::StyleSheet.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct StyleSheet {
    /// After build_indexes, only the rules that are not indexed.
    pub style_rules: Vec<StyleRule>,
    pub media_rules: Vec<MediaRule>,
    pub page_rules: Vec<PageRule>,
    pub animation_rules: Vec<AnimationRule>,
    pub import_rules: Vec<ImportRule>,
    pub origin: StyleSheetOrigin,
    pub depth: i32,
    pub name_index: RuleIndex,
    pub id_index: RuleIndex,
}

/// findKnownValue (qcssparser.cpp:397-404): std::lower_bound over the sorted table with a
/// case-insensitive compare, and a match only when the name is not less than the element found.
pub fn find_known_value<T: Copy>(name: &str, table: &[(&str, T)]) -> Option<T> {
    let n = utf16(name);
    let i = table.partition_point(|(k, _)| compare_ci(&utf16(k), &n) == std::cmp::Ordering::Less);
    if i == table.len() || compare_ci(&n, &utf16(table[i].0)) == std::cmp::Ordering::Less {
        return None;
    }
    Some(table[i].1)
}

pub(crate) fn find_property(name: &str) -> Property {
    find_known_value(name, &generated::PROPERTIES).unwrap_or(Property::UnknownProperty)
}

pub(crate) fn find_value(name: &str) -> KnownValue {
    find_known_value(name, &generated::VALUES).unwrap_or(KnownValue::UnknownValue)
}

/// isInheritable (qcssparser.cpp:406-430).
pub fn is_inheritable(p: Property) -> bool {
    use Property::*;
    matches!(
        p,
        Font | FontKerning
            | FontFamily
            | FontSize
            | FontStyle
            | FontWeight
            | TextIndent
            | Whitespace
            | ListStyleType
            | ListStyle
            | TextAlignment
            | FontVariant
            | TextTransform
            | LineHeight
            | LetterSpacing
            | WordSpacing
    )
}
