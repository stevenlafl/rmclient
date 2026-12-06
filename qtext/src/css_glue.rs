// Copyright (C) 2016-2021 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// The CSS side of Qt 6.10.3's HTML parser (qtbase/src/gui/text/qtexthtmlparser.cpp): style sheet
// bookkeeping (inline <style>, <link> and @import), QTextHtmlStyleSelector, the cascade in
// declarationsForNode with standardDeclarationForNode, applyCssDeclarations and
// parseStyleAttribute, plus QTextCharFormat::setFont(FontPropertiesSpecifiedOnly). The CSS engine
// itself is crate::css.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Brushes, colors and pens are stored as Value::Other with their type name: layout never reads
// them, and the oracle dumps them the same way; for table and cell borders only whether a brush
// is set is kept, since the formats carry a brush only then.

use std::cell::RefCell;

use crate::css::font::{resolve, FontStyle};
use crate::css::{
    AttributeSelector, Brush, BrushStyle, CaseSensitivity, Color, Declaration, Font, FontMetrics, KnownValue, NodePtr,
    Palette, Property, StyleSelector, StyleSelectorState, StyleSheet, StyleSheetOrigin, Value as CssValue, ValueExtractor,
    ValueType, Variant,
};
use crate::fontdb::{FontDb, FontSpec};
use crate::format::{prop, Format, Value};
use crate::html::{el, float, list_style, Node, Parser, WhiteSpace};

/// QFontMetrics for the CSS lengths (em, ex), over the app's registered fonts. The fonts the
/// extractor measures start from QFont(), which is the application font.
pub struct AppMetrics {
    db: RefCell<FontDb>,
}

impl AppMetrics {
    pub fn new(db: FontDb) -> AppMetrics {
        AppMetrics { db: RefCell::new(db) }
    }

    /// The css Font resolved over the application font, as QFontMetrics(font) sees it.
    fn spec(f: &Font) -> FontSpec {
        let mut s = FontDb::app_font();
        if f.resolve_mask & (resolve::FAMILIES | resolve::FAMILY) != 0 && !f.families.is_empty() {
            s.families = f.families.clone();
        }
        if f.resolve_mask & resolve::SIZE != 0 {
            if f.pixel_size > 0.0 {
                s.pixel_size = f.pixel_size as i32;
                s.point_size = -1.0;
            } else if f.point_size > 0.0 {
                s.point_size = f.point_size;
                s.pixel_size = -1;
            }
        }
        if f.resolve_mask & resolve::WEIGHT != 0 {
            s.weight = f.weight;
        }
        if f.resolve_mask & resolve::STYLE != 0 {
            s.italic = f.style != FontStyle::StyleNormal;
        }
        s
    }

    fn with_engine<T>(&self, f: &Font, g: impl Fn(&crate::font::Engine) -> T) -> Option<T> {
        let mut db = self.db.borrow_mut();
        let mut spec = AppMetrics::spec(f);
        // Spacing and capitalization don't change height metrics.
        spec.capitalization = 0;
        spec.letter_spacing = None;
        spec.word_spacing = 0.0;
        let e = db.engine_for(&spec).ok()?;
        Some(g(db.engine(e)))
    }
}

impl FontMetrics for AppMetrics {
    fn application_font(&self) -> Font {
        let mut f = Font::default();
        f.families = FontDb::app_font().families;
        f.point_size = FontDb::app_font().point_size;
        f.resolve_mask = 0;
        f
    }
    /// QFontMetrics::height: qRound(ascent) + qRound(descent). A family outside the app's
    /// fonts would come from Windows; it measures as the application font here (APPROX, and
    /// only for em lengths inside such a family's own declarations).
    fn height(&self, f: &Font) -> i32 {
        let h = |e: &crate::font::Engine| e.ascent().round().to_int() + e.descent().round().to_int();
        self.with_engine(f, h).or_else(|| self.with_engine(&self.application_font(), h)).unwrap_or(0)
    }
    fn x_height(&self, f: &Font) -> i32 {
        let h = |e: &crate::font::Engine| e.x_height().round().to_int();
        self.with_engine(f, h).or_else(|| self.with_engine(&self.application_font(), h)).unwrap_or(0)
    }
}

/// The application palette. Every role resolves, as in Qt. Link and LinkVisited are what
/// QWindowsTheme::populateLightSystemBasePalette gives them, the accent's Dark2 and Dark3
/// (qwindowstheme.cpp:303-331), from the stock Windows accent palette, which Wine also seeds
/// (proton-wine dlls/windows.ui/uisettings.c:289-296; the oracle draws an `<a href>` in it). A
/// Windows user with another accent colour gets other link colours. The rest only feed
/// palette() values in style sheets and are unverified.
fn app_palette() -> Palette {
    let mut p = Palette::default();
    for (i, c) in p.colors.iter_mut().enumerate() {
        *c = Some(match i {
            14 => Color::from_rgb(0x00, 0x42, 0x75, 255), // Link
            15 => Color::from_rgb(0x00, 0x26, 0x42, 255), // LinkVisited
            0 | 6 | 8 | 19 => Color::from_rgb(0, 0, 0, 255),
            _ => Color::from_rgb(255, 255, 255, 255),
        });
    }
    p
}

/// The parser's style sheets: the document's default sheet (user agent origin), then external
/// sheets in load order, then inline <style> sheets, as declarationsForNode lists them.
pub struct CssState {
    default_sheet: StyleSheet,
    external: Vec<(String, StyleSheet)>,
    inline: Vec<StyleSheet>,
    selector: StyleSelectorState,
    metrics: Box<dyn FontMetrics>,
    palette: Palette,
    /// The first construct Qt handles that the port refuses (a gradient, a background image).
    pub unsupported: Option<String>,
}

impl CssState {
    /// `default_css` is QTextDocument::defaultStyleSheet.
    pub fn new(default_css: &str, metrics: Box<dyn FontMetrics>) -> CssState {
        let mut default_sheet = StyleSheet { origin: StyleSheetOrigin::StyleSheetOrigin_UserAgent, ..Default::default() };
        // setDefaultStyleSheet parses with the default (case sensitive) names.
        crate::css::Parser::new(default_css, false).parse(&mut default_sheet, CaseSensitivity::CaseSensitive);
        let mut s = CssState {
            default_sheet,
            external: vec![],
            inline: vec![],
            selector: StyleSelectorState {
                style_sheets: vec![],
                // QTextDocument::metaInformation(CssMedia) defaults to "screen".
                medium: "screen".into(),
                name_case_sensitivity: CaseSensitivity::CaseInsensitive,
            },
            metrics,
            palette: app_palette(),
            unsupported: None,
        };
        s.rebuild();
        s
    }

    fn rebuild(&mut self) {
        let mut sheets = vec![self.default_sheet.clone()];
        sheets.extend(self.external.iter().map(|(_, s)| s.clone()));
        sheets.extend(self.inline.iter().cloned());
        self.selector.style_sheets = sheets;
    }

    fn refuse(&mut self, what: &str) {
        if self.unsupported.is_none() {
            self.unsupported = Some(what.to_string());
        }
    }
}

/// QTextHtmlStyleSelector over the parser's nodes.
struct Selector<'a> {
    nodes: &'a [Node],
}

impl StyleSelector for Selector<'_> {
    fn node_names(&self, node: NodePtr) -> Vec<String> {
        vec![self.nodes[node].tag.to_lowercase()]
    }
    fn attribute_value(&self, node: NodePtr, a: &AttributeSelector) -> Option<String> {
        // findAttribute: the name at an even index.
        let attrs = &self.nodes[node].attributes;
        let mut i = 0;
        while i + 1 < attrs.len() {
            if attrs[i] == a.name {
                return Some(attrs[i + 1].clone());
            }
            i += 2;
        }
        None
    }
    fn has_attributes(&self, node: NodePtr) -> bool {
        !self.nodes[node].attributes.is_empty()
    }
    fn is_null_node(&self, node: NodePtr) -> bool {
        node == 0
    }
    fn parent_node(&self, node: NodePtr) -> NodePtr {
        if node != 0 { self.nodes[node].parent } else { 0 }
    }
    fn previous_sibling_node(&self, node: NodePtr) -> NodePtr {
        if node == 0 {
            return 0;
        }
        let parent = self.nodes[node].parent;
        if parent == 0 {
            return 0;
        }
        match self.nodes[parent].children.iter().position(|&c| c == node) {
            Some(i) if i > 0 => self.nodes[parent].children[i - 1],
            _ => 0,
        }
    }
}

fn known(p: Property, name: &str, v: KnownValue, inheritable: bool) -> Declaration {
    Declaration {
        property: name.into(),
        property_id: p,
        values: vec![CssValue { type_: ValueType::KnownIdentifier, variant: Variant::Int(v as i32) }],
        important: false,
        inheritable,
    }
}

/// QFontDatabase::systemFont(FixedFont) on Windows (qwindowsfontdatabasebase.cpp): Courier New.
const SYSTEM_FIXED_FONT: &str = "Courier New";

/// standardDeclarationForNode.
fn standard_declarations(node: &Node) -> Vec<Declaration> {
    let mut decls = Vec::new();
    match node.id {
        el::A | el::U => {
            let mut needs_underline = node.id == el::U;
            if node.id == el::A {
                let mut i = 0;
                while i + 1 < node.attributes.len() {
                    if node.attributes[i].eq_ignore_ascii_case("href") && !node.attributes[i + 1].is_empty() {
                        needs_underline = true;
                        decls.push(Declaration {
                            property: "color".into(),
                            property_id: Property::Color,
                            values: vec![CssValue {
                                type_: ValueType::Function,
                                variant: Variant::StringList(vec!["palette".into(), "link".into()]),
                            }],
                            important: false,
                            inheritable: true,
                        });
                        break;
                    }
                    i += 2;
                }
            }
            if needs_underline {
                decls.push(known(Property::TextDecoration, "text-decoration", KnownValue::Value_Underline, true));
            }
        }
        el::B | el::STRONG | el::H1 | el::H2 | el::H3 | el::H4 | el::H5 | el::TH | el::BIG | el::SMALL | el::CENTER | el::TD => {
            let id = node.id;
            if matches!(id, el::B | el::STRONG | el::H1 | el::H2 | el::H3 | el::H4 | el::H5 | el::TH) {
                decls.push(known(Property::FontWeight, "font-weight", KnownValue::Value_Bold, true));
                if id == el::B || id == el::STRONG {
                    return decls;
                }
            }
            if matches!(id, el::H1 | el::H2 | el::H3 | el::H4 | el::H5 | el::TH | el::BIG | el::SMALL) && id != el::TH {
                let v = match id {
                    el::H1 => KnownValue::Value_XXLarge,
                    el::H2 => KnownValue::Value_XLarge,
                    el::H3 | el::BIG => KnownValue::Value_Large,
                    el::H4 => KnownValue::Value_Medium,
                    _ => KnownValue::Value_Small,
                };
                decls.push(known(Property::FontSize, "font-size", v, false));
                return decls;
            }
            // th falls through to here and is centered, like center.
            let v = if id == el::TD { KnownValue::Value_Left } else { KnownValue::Value_Center };
            decls.push(known(Property::TextAlignment, "text-align", v, true));
        }
        el::S => decls.push(known(Property::TextDecoration, "text-decoration", KnownValue::Value_LineThrough, true)),
        el::EM | el::I | el::CITE | el::ADDRESS | el::VAR | el::DFN => {
            decls.push(known(Property::FontStyle, "font-style", KnownValue::Value_Italic, true))
        }
        el::SUB | el::SUP => {
            let v = if node.id == el::SUB { KnownValue::Value_Sub } else { KnownValue::Value_Super };
            decls.push(known(Property::VerticalAlignment, "vertical-align", v, true));
        }
        el::UL | el::OL => {
            let v = if node.id == el::UL { KnownValue::Value_Disc } else { KnownValue::Value_Decimal };
            decls.push(known(Property::ListStyle, "list-style", v, true));
        }
        el::CODE | el::TT | el::KBD | el::SAMP | el::PRE | el::BR | el::NOBR => {
            if matches!(node.id, el::CODE | el::TT | el::KBD | el::SAMP | el::PRE) {
                decls.push(Declaration {
                    property: "font-family".into(),
                    property_id: Property::FontFamily,
                    values: vec![CssValue { type_: ValueType::String, variant: Variant::String(SYSTEM_FIXED_FONT.into()) }],
                    important: false,
                    inheritable: true,
                });
                if node.id != el::PRE {
                    return decls;
                }
            }
            let v = match node.id {
                el::BR => KnownValue::Value_PreWrap,
                el::NOBR => KnownValue::Value_NoWrap,
                _ => KnownValue::Value_Pre,
            };
            decls.push(known(Property::Whitespace, "whitespace", v, true));
        }
        _ => {}
    }
    decls
}

/// QTextHtmlParser::declarationsForNode.
pub fn declarations_for_node(p: &Parser, node: usize) -> Vec<Declaration> {
    let sel = Selector { nodes: &p.nodes };
    let state = &p.css.selector;
    let extra = if p.nodes[node].id == el::A && p.nodes[node].has_href { Some("link") } else { None };
    let mut decls = standard_declarations(&p.nodes[node]);
    decls.extend(state.declarations_for_node(&sel, node, extra));
    let mut n = sel.parent_node(node);
    while !sel.is_null_node(n) {
        for d in state.declarations_for_node(&sel, n, extra) {
            if d.inheritable {
                decls.insert(0, d);
            }
        }
        n = sel.parent_node(n);
    }
    decls
}

/// The closing </style>: parse its text as an author sheet and load its imports.
pub fn add_inline_style_sheet(p: &mut Parser, text: &str) {
    let mut sheet = StyleSheet { origin: StyleSheetOrigin::StyleSheetOrigin_Author, ..Default::default() };
    crate::css::Parser::new(text, false).parse(&mut sheet, CaseSensitivity::CaseInsensitive);
    let imports = sheet.import_rules.clone();
    p.css.inline.push(sheet);
    p.css.rebuild();
    resolve_imports(p, &imports);
}

fn resolve_imports(p: &mut Parser, imports: &[crate::css::ImportRule]) {
    for rule in imports {
        if rule.media.is_empty() || rule.media.iter().any(|m| m.eq_ignore_ascii_case("screen")) {
            import_style_sheet(p, &rule.href);
        }
    }
}

/// importStyleSheet: load once by URL through the resource provider.
pub fn import_style_sheet(p: &mut Parser, href: &str) {
    if p.css.external.iter().any(|(u, _)| u == href) {
        return;
    }
    let Some(css) = p.resources.style_sheet(href) else { return };
    if css.is_empty() {
        return;
    }
    // A sheet parsed here keeps QCss::StyleSheet's default origin (Unspecified).
    let mut sheet = StyleSheet::default();
    crate::css::Parser::new(&css, false).parse(&mut sheet, CaseSensitivity::CaseInsensitive);
    let imports = sheet.import_rules.clone();
    p.css.external.push((href.to_string(), sheet));
    p.css.rebuild();
    resolve_imports(p, &imports);
}

/// parseStyleAttribute.
pub fn parse_style_attribute(p: &mut Parser, node: usize, value: &str) {
    let mut sheet = StyleSheet::default();
    crate::css::Parser::new(&format!("* {{{value}}}"), false).parse(&mut sheet, CaseSensitivity::CaseInsensitive);
    if sheet.style_rules.len() != 1 {
        return;
    }
    let decls = sheet.style_rules[0].declarations.clone();
    apply_css_declarations(p, node, &decls);
}

/// QColor::fromString(value) set as a brush, for the color and bgcolor attributes. QBrush(color)
/// is solid whether or not the color parsed.
pub fn color_brush_from_string(value: &str) -> Value {
    solid_brush(&crate::css::Color::from_string(&crate::css::qstring::utf16(value)))
}

/// QBrush(color), solid: its QRgb where Color::rgba8 has it (an invalid colour paints black),
/// else a brush the port cannot paint.
pub fn solid_brush(c: &crate::css::Color) -> Value {
    c.rgba8().map_or(Value::Other("QBrush".into()), Value::Brush)
}

/// QTextCharFormat::setUnderlineColor(c): a valid colour's QRgb; an invalid one is stored and
/// then ignored by drawing (underlineColor().isValid() is false), which `INVALID_COLOR` marks.
pub fn underline_color(c: &crate::css::Color) -> Value {
    if !c.is_valid() {
        return Value::Other(INVALID_COLOR.into());
    }
    c.rgba8().map_or(Value::Other("QColor".into()), Value::Brush)
}

pub const INVALID_COLOR: &str = "QColor(invalid)";

/// Qt::darkGray (#808080), the border brush QTextFrameFormat's constructor sets.
pub const DARK_GRAY: u32 = 0xff80_8080;

/// QBrush::style() != Qt::NoBrush for a stored brush. Only brushes with a style are stored.
pub fn brush_is_visible(v: &Value) -> bool {
    matches!(v, Value::Brush(_)) || matches!(v, Value::Other(t) if t == "QBrush")
}

/// QTextCharFormat::setUnderlineStyle.
fn set_underline_style(cf: &mut Format, style: i32) {
    cf.set_int(prop::TEXT_UNDERLINE_STYLE, style);
    cf.set_bool(prop::FONT_UNDERLINE, style == 1);
}

/// QTextCharFormat::setFont(font, FontPropertiesSpecifiedOnly), for the properties a css Font
/// carries.
fn set_font_specified_only(cf: &mut Format, f: &Font) {
    let mask = f.resolve_mask;
    if mask & resolve::FAMILIES != 0 {
        cf.set(prop::FONT_FAMILIES, Value::StrList(f.families.clone()));
    }
    if mask & resolve::SIZE != 0 {
        if f.point_size > 0.0 {
            cf.set_double(prop::FONT_POINT_SIZE, f.point_size);
        } else if f.pixel_size() > 0 {
            cf.set_int(prop::FONT_PIXEL_SIZE, f.pixel_size());
        }
    }
    if mask & resolve::WEIGHT != 0 {
        cf.set_int(prop::FONT_WEIGHT, f.weight);
    }
    if mask & resolve::STYLE != 0 {
        cf.set_bool(prop::FONT_ITALIC, f.style != FontStyle::StyleNormal);
    }
    if mask & resolve::UNDERLINE != 0 {
        set_underline_style(cf, f.underline as i32);
    }
    if mask & resolve::OVERLINE != 0 {
        cf.set_bool(prop::FONT_OVERLINE, f.overline);
    }
    if mask & resolve::STRIKE_OUT != 0 {
        cf.set_bool(prop::FONT_STRIKE_OUT, f.strike_out);
    }
    if mask & resolve::CAPITALIZATION != 0 {
        cf.set_int(prop::FONT_CAPITALIZATION, f.capital as i32);
    }
    if mask & resolve::WORD_SPACING != 0 {
        cf.set_double(prop::FONT_WORD_SPACING, f.word_spacing.to_real());
    }
    if mask & resolve::LETTER_SPACING != 0 {
        // QFont::SpacingType: PercentageSpacing 0, AbsoluteSpacing 1.
        cf.set_int(prop::FONT_LETTER_SPACING_TYPE, f.letter_spacing_is_absolute as i32);
        cf.set_double(prop::FONT_LETTER_SPACING, f.letter_spacing.to_real());
    }
    if mask & resolve::KERNING != 0 {
        cf.set_bool(prop::FONT_KERNING, f.kerning);
    }
}

/// toQTextFrameFormat: a CSS border style as QTextFrameFormat::BorderStyle (None for unknown,
/// none and native).
fn frame_border_style(s: crate::css::BorderStyle) -> i32 {
    use crate::css::BorderStyle::*;
    match s {
        BorderStyle_Unknown | BorderStyle_None | BorderStyle_Native | NumKnownBorderStyles => 0,
        other => other as i32 - 1,
    }
}

/// QTextHtmlParserNode::applyCssDeclarations.
pub fn apply_css_declarations(p: &mut Parser, n: usize, decls: &[Declaration]) {
    let css = &mut p.css;
    let node = &mut p.nodes[n];
    let mut extractor = ValueExtractor::with_palette(decls, css.metrics.as_ref(), css.palette.clone());
    extractor.extract_box(&mut node.margin, &mut node.padding, None);

    let mut refused: Option<&str> = None;
    // getBorderValues: extractBorder, styles mapped to QTextFrameFormat's, widths as qreal.
    let border_values = |extractor: &mut ValueExtractor| {
        let mut borders = [0; 4];
        let mut brushes: [Brush; 4] = Default::default();
        let mut styles = [crate::css::BorderStyle::BorderStyle_None; 4];
        let mut radii: [crate::css::Size; 4] = Default::default();
        let hit = extractor.extract_border(&mut borders, &mut brushes, &mut styles, &mut radii);
        let widths = borders.map(|b| b as f64);
        (hit, widths, styles.map(frame_border_style), brushes)
    };
    if node.id == el::TD || node.id == el::TH {
        let (hit, w, st, br) = border_values(&mut extractor);
        if hit.is_err() {
            refused = Some("table cell border brush");
        }
        (node.table_cell_border, node.table_cell_border_style, node.table_cell_border_brush) = (w, st, br.map(|b| (b.style != BrushStyle::NoBrush).then(|| b.color.rgba8())));
    }

    for decl in decls {
        let Some(first) = decl.values.first() else { continue };
        let ident = if first.type_ == ValueType::KnownIdentifier { first.known_value() } else { KnownValue::UnknownValue };
        match decl.property_id {
            Property::Color => match decl.color_value(&css.palette) {
                Ok(c) => node.char_format.set(prop::FOREGROUND_BRUSH, solid_brush(&c)),
                Err(_) => refused = Some("color"),
            },
            Property::Float => {
                node.css_float = match ident {
                    KnownValue::Value_Left => float::FLOAT_LEFT,
                    KnownValue::Value_Right => float::FLOAT_RIGHT,
                    _ => float::IN_FLOW,
                }
            }
            Property::QtBlockIndent => node.block_format.set_int(prop::BLOCK_INDENT, first.variant.to_int()),
            Property::QtLineHeightType => {
                let name = first.variant.to_string().to_lowercase();
                let t = match name.as_str() {
                    "proportional" => crate::format::line_height::PROPORTIONAL,
                    "fixed" => crate::format::line_height::FIXED,
                    "minimum" => crate::format::line_height::MINIMUM,
                    "line-distance" => crate::format::line_height::LINE_DISTANCE,
                    _ => crate::format::line_height::SINGLE,
                };
                if node.has_line_height_multiplier {
                    let lh = node.block_format.double(prop::LINE_HEIGHT) / 100.0;
                    node.block_format.set_double(prop::LINE_HEIGHT, lh);
                }
                node.block_format.set_int(prop::LINE_HEIGHT_TYPE, t);
                node.has_own_line_height_type = true;
            }
            Property::LineHeight => {
                let (mut lh, mut t);
                if let Some(v) = decl.real_value(Some("px")) {
                    lh = v;
                    t = crate::format::line_height::MINIMUM;
                } else {
                    let s = first.to_string();
                    match crate::html::qt_to_double(&s) {
                        Some(v) => {
                            lh = v;
                            if !node.has_own_line_height_type && first.type_ == ValueType::Number {
                                lh *= 100.0;
                                node.has_line_height_multiplier = true;
                            }
                            t = crate::format::line_height::PROPORTIONAL;
                        }
                        None => {
                            lh = 0.0;
                            t = crate::format::line_height::SINGLE;
                        }
                    }
                }
                if node.has_own_line_height_type {
                    t = node.block_format.int(prop::LINE_HEIGHT_TYPE);
                }
                node.block_format.set_double(prop::LINE_HEIGHT, lh);
                node.block_format.set_int(prop::LINE_HEIGHT_TYPE, t);
            }
            Property::TextIndent => {
                if let Some(v) = decl.real_value(Some("px")) {
                    node.block_format.set_double(prop::TEXT_INDENT, v);
                }
            }
            Property::QtListIndent => {
                if let Some(v) = decl.int_value(None) {
                    node.css_list_indent = v;
                    node.has_css_list_indent = true;
                }
            }
            Property::QtParagraphType => {
                if first.variant.to_string().eq_ignore_ascii_case("empty") {
                    node.is_empty_paragraph = true;
                }
            }
            Property::QtTableType => {
                let s = first.variant.to_string();
                if s.eq_ignore_ascii_case("frame") {
                    node.is_text_frame = true;
                } else if s.eq_ignore_ascii_case("root") {
                    node.is_text_frame = true;
                    node.is_root_frame = true;
                }
            }
            Property::QtUserState => node.user_state = first.variant.to_int(),
            Property::Whitespace => {
                node.wsm = match ident {
                    KnownValue::Value_Normal => WhiteSpace::Normal,
                    KnownValue::Value_Pre => WhiteSpace::Pre,
                    KnownValue::Value_NoWrap => WhiteSpace::NoWrap,
                    KnownValue::Value_PreWrap => WhiteSpace::PreWrap,
                    KnownValue::Value_PreLine => WhiteSpace::PreLine,
                    _ => node.wsm,
                }
            }
            Property::VerticalAlignment => {
                // QTextCharFormat::VerticalAlignment.
                let v = match ident {
                    KnownValue::Value_Sub => 2,
                    KnownValue::Value_Super => 1,
                    KnownValue::Value_Middle => 3,
                    KnownValue::Value_Top => 4,
                    KnownValue::Value_Bottom => 5,
                    _ => 0,
                };
                node.char_format.set_int(prop::TEXT_VERTICAL_ALIGNMENT, v);
            }
            Property::PageBreakBefore | Property::PageBreakAfter => {
                let flag = if decl.property_id == Property::PageBreakBefore {
                    crate::format::page_break::ALWAYS_BEFORE
                } else {
                    crate::format::page_break::ALWAYS_AFTER
                };
                let cur = node.block_format.page_break_policy();
                match ident {
                    KnownValue::Value_Always => node.block_format.set_int(prop::PAGE_BREAK_POLICY, cur | flag),
                    KnownValue::Value_Auto => node.block_format.set_int(prop::PAGE_BREAK_POLICY, cur & !flag),
                    _ => {}
                }
            }
            Property::TextUnderlineStyle => {
                // QTextCharFormat::UnderlineStyle.
                let s = match ident {
                    KnownValue::Value_None => Some(0),
                    KnownValue::Value_Solid => Some(1),
                    KnownValue::Value_Dashed => Some(2),
                    KnownValue::Value_Dotted => Some(3),
                    KnownValue::Value_DotDash => Some(4),
                    KnownValue::Value_DotDotDash => Some(5),
                    KnownValue::Value_Wave => Some(6),
                    _ => None,
                };
                if let Some(s) = s {
                    set_underline_style(&mut node.char_format, s);
                }
            }
            Property::TextDecorationColor => match decl.color_value(&css.palette) {
                Ok(c) => node.char_format.set(prop::TEXT_UNDERLINE_COLOR, underline_color(&c)),
                Err(_) => refused = Some("text-decoration-color"),
            },
            Property::ListStyleType | Property::ListStyle => set_list_style(node, &decl.values),
            Property::QtListNumberPrefix => node.text_list_number_prefix = Some(first.variant.to_string()),
            Property::QtListNumberSuffix => node.text_list_number_suffix = Some(first.variant.to_string()),
            Property::TextAlignment => {
                // Qt::AlignLeft, Qt::AlignCenter (HCenter | VCenter), Qt::AlignRight.
                let a = match ident {
                    KnownValue::Value_Left => Some(0x1),
                    KnownValue::Value_Center => Some(0x84),
                    KnownValue::Value_Right => Some(0x2),
                    _ => None,
                };
                if let Some(a) = a {
                    node.block_format.set_int(prop::BLOCK_ALIGNMENT, a);
                }
            }
            Property::QtForegroundTextureCacheKey => refused = Some("-qt-fg-texture-cachekey"),
            Property::QtStrokeColor => match decl.color_value(&css.palette) {
                Ok(_) => node.char_format.set(prop::TEXT_OUTLINE, Value::Other("QPen".into())),
                Err(_) => refused = Some("-qt-stroke-color"),
            },
            Property::QtStrokeWidth => {
                if decl.real_value(Some("px")).is_some() {
                    node.char_format.set(prop::TEXT_OUTLINE, Value::Other("QPen".into()));
                }
            }
            Property::QtStrokeLineCap | Property::QtStrokeLineJoin => {
                node.char_format.set(prop::TEXT_OUTLINE, Value::Other("QPen".into()))
            }
            Property::QtStrokeMiterLimit | Property::QtStrokeDashOffset => {
                if decl.real_value(None).is_some() {
                    node.char_format.set(prop::TEXT_OUTLINE, Value::Other("QPen".into()));
                }
            }
            Property::QtStrokeDashArray => {
                if !decl.dash_array().is_empty() {
                    node.char_format.set(prop::TEXT_OUTLINE, Value::Other("QPen".into()));
                }
            }
            Property::QtForeground => match decl.brush_value(&css.palette) {
                Ok(b) if b.style == BrushStyle::SolidPattern => node.char_format.set(prop::FOREGROUND_BRUSH, solid_brush(&b.color)),
                Ok(_) => node.char_format.set(prop::FOREGROUND_BRUSH, Value::Other("QBrush".into())),
                Err(_) => refused = Some("-qt-foreground"),
            },
            // QTextImageFormat::setMaximumWidth(extractor.textLength(decl)) (qtexthtmlparser.cpp:1493).
            Property::MaximumWidth if node.id == el::IMG => {
                let l = extractor.text_length(decl);
                node.char_format.set(prop::IMAGE_MAX_WIDTH, Value::Length(l.type_ as i32, l.value));
            }
            Property::BorderColor => {
                let mut c: [Brush; 4] = Default::default();
                match decl.brush_values(&mut c, &css.palette) {
                    Ok(()) if c[0].color.is_valid() => node.border_brush = c[0].color,
                    Ok(()) => {}
                    Err(_) => refused = Some("border-color"),
                }
            }
            Property::BorderStyles => {
                let st = decl.style_value();
                if st != crate::css::BorderStyle::BorderStyle_Unknown && st != crate::css::BorderStyle::BorderStyle_Native {
                    node.border_style = st as i32 - 1;
                }
            }
            Property::BorderWidth => {
                let mut borders = [0; 4];
                extractor.length_values(decl, &mut borders);
                node.table_border = borders[0] as f64;
            }
            Property::Border => {
                let (hit, w, st, br) = border_values(&mut extractor);
                match hit {
                    Ok(true) => {
                        node.table_border = w[0];
                        if br[0].color.is_valid() {
                            node.border_brush = br[0].color;
                        }
                        if st[0] != -1 {
                            node.border_style = st[0];
                        }
                    }
                    Ok(false) => {}
                    Err(_) => refused = Some("table border brush"),
                }
            }
            Property::BorderCollapse => node.border_collapse = decl.border_collapse_value(),
            _ => {}
        }
    }

    let mut f = Font::default();
    let mut adjustment = -255;
    extractor.extract_font(&mut f, &mut adjustment);
    if f.pixel_size() > i32::MAX / 2 {
        f.set_pixel_size(i32::MAX / 2);
    }
    set_font_specified_only(&mut node.char_format, &f);
    if adjustment >= -1 {
        node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, adjustment);
    }

    let mut brush = Brush::default();
    let mut image = String::new();
    let (mut rep, mut align) = (Default::default(), 0u32);
    let (mut origin, mut attachment, mut clip) = (Default::default(), Default::default(), Default::default());
    match extractor.extract_background(&mut brush, &mut image, &mut rep, &mut align, &mut origin, &mut attachment, &mut clip) {
        Err(_) => refused = Some("background brush"),
        Ok(_) => {
            if !image.is_empty() {
                refused = Some("background-image");
            } else if brush.style != BrushStyle::NoBrush {
                let v = if brush.style == BrushStyle::SolidPattern { solid_brush(&brush.color) } else { Value::Other("QBrush".into()) };
                node.char_format.set(prop::BACKGROUND_BRUSH, v.clone());
                if node.id == el::HR {
                    node.block_format.set(prop::BACKGROUND_BRUSH, v);
                }
            }
        }
    }
    if let Some(r) = refused {
        css.refuse(r);
    }
}

/// setListStyle.
fn set_list_style(node: &mut Node, values: &[CssValue]) {
    for v in values {
        if v.type_ != ValueType::KnownIdentifier {
            continue;
        }
        let s = match v.known_value() {
            KnownValue::Value_None => Some(list_style::UNDEFINED),
            KnownValue::Value_Disc => Some(list_style::DISC),
            KnownValue::Value_Square => Some(list_style::SQUARE),
            KnownValue::Value_Circle => Some(list_style::CIRCLE),
            KnownValue::Value_Decimal => Some(list_style::DECIMAL),
            KnownValue::Value_LowerAlpha => Some(list_style::LOWER_ALPHA),
            KnownValue::Value_UpperAlpha => Some(list_style::UPPER_ALPHA),
            KnownValue::Value_LowerRoman => Some(list_style::LOWER_ROMAN),
            KnownValue::Value_UpperRoman => Some(list_style::UPPER_ROMAN),
            _ => None,
        };
        if let Some(s) = s {
            node.has_own_list_style = true;
            node.list_style = s;
        }
    }
    if node.id == el::LI && node.has_own_list_style {
        node.block_format.set_int(prop::LIST_STYLE, node.list_style);
    }
}
