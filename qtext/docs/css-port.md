# QCss port report (qtext::css)

Commits in client/qtext, both signed: 304227f "qtext: port Qt's CSS engine (QCss)" and
e9cad74 "qtext: test QCss the way the HTML parser drives it".

## Deviations from the interface contract (read first)

I checked the call sites as of this commit. src/html.rs:529 calls
`crate::css_glue::declarations_for_node(self, n)`; that module does not exist yet, so nothing
in it can be checked. src/import.rs:95 `Parser::new(resources, css)` is the HTML importer's own
Parser, not css::Parser. I found no mismatches. Watch for `css::Parser::new(x, true)`: it compiles
and then panics (item 1).

1. **The second argument to `Parser::new` is `is_file`, not an inline-style flag.** That is
   what Qt's second argument is (it reads the CSS from the file named by `css`). qtexthtmlparser
   never passes true; a style attribute is parsed as `"* {" + value + "}"` with `false`, and
   Qt requires exactly one rule (qtexthtmlparser.cpp:1643-1651). `Parser::new(css, true)`
   panics. For a style attribute:
   `Parser::new(&format!("* {{{value}}}"), false)`, then `parse(&mut sheet, CaseInsensitive)`,
   then use `sheet.style_rules[0].declarations` when `style_rules.len() == 1`. Indexes are built,
   but `*` is never indexed, so the rule stays in style_rules.
2. **Palette.** `<a href>` gets `color: palette(link)`, so palette roles can be reached. The
   color and brush accessors, `ValueExtractor::extract_border` and `extract_background` take or
   hold a `Palette { colors: [Option<Color>; 22] }` indexed by QPalette::ColorRole. A missing
   role returns `Err(Unsupported::PaletteRole(role))`. Gradients return
   `Err(Unsupported::Gradient)`. `ValueExtractor::new` uses an empty palette, and
   `ValueExtractor::with_palette` takes one.
3. **`extract_font` keeps Qt's in/out state.** The first call on an extractor extracts into the
   font passed in, after setting `f = *font`. A call after `extract_box` or `extract_border`
   (which extract into the member font first) copies the member font out. Use one extractor per
   declaration list, the way Qt does.
4. **`StyleSelector::attribute_value` returns `Option<String>`.** None is Qt's null QString
   (no such attribute) and Some("") is an empty attribute. basicSelectorMatches tells the two
   apart.
5. **The state struct is `StyleSelectorState`.** Its fields are `style_sheets`, `medium` and
   `name_case_sensitivity`. The default is CaseSensitive, as in Qt; QTextHtmlStyleSelector sets
   CaseInsensitive. It takes the node callbacks as a `&S: StyleSelector` argument.
6. **`Declaration::int_value` and `real_value` return `Option`.** They do not use Qt's bool
   plus out-param. The `unit` argument is `Option<&str>`.
7. **`NodePtr = usize`.** 0 is null by convention, but `is_null_node` decides. duplicateNode
   and freeNode are not in the trait, because they are no-ops for index nodes.

## What was ported (Qt 6.10.3 line ranges)

```
File            Qt source
scanner.rs      qcssparser_p.h:689-756; qcssparser.cpp:2306-2395 (preprocess, handleCommentStart,
                scan, Symbol::lexem); qcssscanner.cpp state machine generated into generated.rs
parser.rs       qcssparser_p.h:758-850 (test/next helpers); qcssparser.cpp:2397-3147 (every
                parse* incl. @import/@media/@page/@keyframes, until, lexemUntil,
                testTokenAndEndsWith, removeOptionalQuotes)
mod.rs          qcssparser_p.h:56-850 types: Property, KnownValue, BorderStyle, Repeat, Origin,
                Attachment, Value (+ toString :283-290), Declaration, Pseudo, AttributeSelector,
                BasicSelector, Selector, StyleRule, MediaRule, PageRule, ImportRule,
                AnimationRule, StyleSheet; findKnownValue :397-404
selector.rs     specificity/pseudoElement/pseudoClass :1967-2006; buildIndexes :2008-2058;
                StyleSelector :2060-2304 (nodeNameEquals, nodeIds, selectorMatches,
                basicSelectorMatches, matchRule, styleRulesForNode, declarationsForNode)
declaration.rs  Declaration accessors :1502-1918; parseAlignment :724-745; parseColorValue
                :747-838; colorFromData :840-848; parseBrushValue :850-961 (no gradients);
                brushFromData :963-970; parseStyleValue :972-1006
extractor.rs    ValueExtractor: lengthValue(s)/lengthValueFromData/textLength :434-523;
                extractBox :568-593; sizeValue(s) :605-631; extractBorder :633-689;
                borderValue :1008-1057; parseShorthandBackgroundProperty+extractBackground
                :1059-1165; font helpers + extractFont (both) :1167-1413, :1438-1444
color.rs        QColor layout and operator== (qcolor.cpp:2881-2899), fromRgb/Rgba/Rgba64
                (:2393-2476), fromHsv/fromHsl (:2493-2575), fromString/get_hex_rgb/
                get_named_rgb (:33-110, :300-330, :979-993), name() (:833-843), transparent
font.rs         QFont request fields + resolve mask (qfont.h:113-136, qfont_p.h:38-90),
                setters with range checks, operator== (qfont.cpp:1800-1815)
qstring.rs      QString::toDouble/toLongLong/toInt, QString::number(d,'g',Shortest),
                QVariant double->int, qRound (MSVC x64 form), qBound, case-insensitive compares
generated.rs    lookup tables: properties (120 names), values (85 names), pseudos (44),
                origins, repeats, attachments, indexOfId, 148 color names; the enums
                Property (122 variants) and KnownValue (88) include the unnamed sentinels
                (UnknownProperty, NumProperties, ...); the 73-state scanner
```

The generated file comes from `python3 -I scripts/gen_css.py /media/Data3/Packages/qt-6.10.3/qtbase`.
The generator asserts the state count, the condition counts and the single comment hook, so a
change in Qt's scanner fails loudly. Two runs give identical output.

## Left out, and why

- **Gradients** (qlineargradient, qradialgradient, qconicalgradient, qgradient) return
  Unsupported::Gradient. qtexthtmlparser reads only the brush color, and a guess would be wrong.
- **Palette colors from the platform.** The caller supplies them, or gets Unsupported.
- **Widget styling** is out of scope. That covers extractPalette, extractGeometry,
  extractPosition, extractOutline, extractImage, extractIcon, extractStyleFeatures,
  border-image and the QIcon/QPalette types.
- **Parser file mode.** qtexthtmlparser never uses it.
- **Declaration::d->parsed cache.** I checked every reader and writer, and every accessor here
  returns the same value cached or not.
- **duplicateNode and freeNode** are no-ops for index nodes.
- **Tests not ported:** gradient and extractBorderImage(Cuts).

## Tests

```
Suite                          Result
cargo test --lib (css unit)    23 passed (5 in css: number_g, to_double, to_int, rounding, colors)
cargo test --test css          38 passed, 0 failed
cargo test --test unicode_*    2 passed (unchanged)
```

tests/css.rs (GPL-3.0-only, like tst_qcssparser) ports these cases: scanner (all 7 testdata
dirs, copied to tests/data/css_scanner), term, expr, import, media, page, ruleset, selector,
prio, escapes, animation, malformedDeclarations, invalidAtKeywords, colorValue (palette rows use an
explicit Palette), marginValue, styleSelector, specificity, specificitySort, rulesForNode,
pseudoElement, shorthandBackgroundProperty, extractFontFamily, extractFontSize, extractBorder,
noTextDecoration, quotedAndUnquotedIdentifiers, whitespaceValues, strokeLineCap/JoinValues and
borderColor. It adds tests of its own:
- a missing palette role returns Unsupported;
- `margin: auto` gives 37 px;
- `@media screen and (...)` fails the parse;
- a known-value family word becomes the enum number.

It also covers the configuration qtexthtmlparser uses, which Qt's test never does, with
expectations read from qcssparser.cpp:2010-2058 and :2228-2304:
- a CaseInsensitive parse and match, with the lowercased index key;
- medium filtering ("", "screen", "PRINT");
- `extra_pseudo`, matched case-sensitively;
- origin and depth in the cascade weight across two sheets;
- the `selectors[0]` quirk.

Test substitutions:
- A tiny element tree stands in for QDomDocument. It keeps the same parent semantics: the
  document element's parent is null.
- A fixed fake stands in for QFontMetrics. Expected em and ex values come from the same fake.
- extractFontFamily checks the exact QFont::families list, where Qt checks QFontInfo, because
  there is no font database here.
- `cargo test` with no filter currently fails to build the other agent's untracked
  examples/compare_import.rs (qtext::app and qtext::html are not in lib.rs yet). That is not
  from this port.

## Surprising Qt behaviour kept (do not "fix")

Tested in tests/css.rs or the unit tests: 37 px auto, percentage strings, the @media failure,
selectors[0], cascade weight and order, known-value family numbers, the hsl rounding and the
'g' formatting. The rest come from reading the source and are not tested directly.

- **`margin: auto` is 37 px.** A KnownIdentifier's variant is the enum int (Value_Auto = 37),
  and lengthValue reads it as a number. Font-family words that are known values also turn into
  numbers.
- **Percentages keep the string.** `200%` is stored as QString "200", not as a double. Qt's own
  test expects double(200) and passes only because QVariant::equals compares QString and double
  numerically (qvariant.cpp qIsNumericType counts QString).
- **`@media screen and (...)` fails the whole parse,** because there are no media queries. On
  failure, parse() returns false and skips buildIndexes, and the rules parsed so far stay in
  style_rules with order 0. qtexthtmlparser ignores the result, so callers should do the same.
- **declarationsForNode uses `selectors[0]`** of each matched rule. matchRule appends the
  matched selector, so for `a, b {}` matching b, the pseudo-element check still looks at the
  first selector.
- **QMultiHash order.** A key's rules iterate most recent first, and the cascade is a stable
  sort by `order + spec*0x100000 + (origin+depth)*0x10000000000`.
- **The scanner stops** at the first character that no token can start with. Everything after
  it is dropped.
- **parseFunction arguments** include whitespace and comment lexems.
- **rgb(),** like the other color functions, accepts any operator between components.
- **hsl/hsv percentages** scale by 255/100 or 359/100 in doubles, and the conversion to int
  rounds. So 50% gives 127, from 127.49999999999999.
- **font-size in em or %** is ignored by setFontSizeFromValue.
- **Double formatting** uses the shortest form: 0.0001 prints as "1e-04", unlike printf %g.
- **QVariant string to int** goes through toLongLong and truncates. **Double to int** rounds,
  and out-of-range values give i64::MIN truncated, as on x86-64.
- **QColor equality** compares hue mod 36000 for Hsv/Hsl. `#rrrgggbbb` keeps 12-bit precision.
- **parseAlignment** never returns 0 for a known identifier.

## Public API (qtext::css)

```rust
// parser
pub struct Parser { pub text: Vec<u16>, pub symbols: Vec<Symbol>, pub index: isize,
                    pub error_index: isize, pub has_escape_sequences: bool, pub source_path: String }
impl Parser {
    pub fn new(css: &str, is_file: bool) -> Parser;          // panics if is_file
    pub fn from_utf16(css: &[u16]) -> Parser;
    pub fn parse(&mut self, style_sheet: &mut StyleSheet, name_case_sensitivity: CaseSensitivity) -> bool;
    pub fn parse_next_declaration(&mut self, decl: &mut Declaration) -> bool;
    // plus every Qt parse_*/test_* method, snake_case
}
pub enum CaseSensitivity { CaseInsensitive = 0, CaseSensitive = 1 }

// stylesheet
pub struct StyleSheet { pub style_rules: Vec<StyleRule>, pub media_rules: Vec<MediaRule>,
    pub page_rules: Vec<PageRule>, pub animation_rules: Vec<AnimationRule>,
    pub import_rules: Vec<ImportRule>, pub origin: StyleSheetOrigin, pub depth: i32,
    pub name_index: RuleIndex, pub id_index: RuleIndex }
impl StyleSheet { pub fn build_indexes(&mut self, cs: CaseSensitivity); }
pub type RuleIndex = HashMap<String, Vec<StyleRule>>;      // read each Vec backwards
pub struct StyleRule { pub selectors: Vec<Selector>, pub declarations: Vec<Declaration>, pub order: i32 }
pub struct MediaRule { pub media: Vec<String>, pub style_rules: Vec<StyleRule> }
pub struct PageRule { pub selector: String, pub declarations: Vec<Declaration> }
pub struct ImportRule { pub href: String, pub media: Vec<String> }
pub enum StyleSheetOrigin { StyleSheetOrigin_Unspecified=0, _UserAgent=1, _User=2, _Author=3, _Inline=4 }

// selectors and cascade
pub struct Selector { pub basic_selectors: Vec<BasicSelector> }
impl Selector { pub fn specificity(&self) -> i32; pub fn pseudo_element(&self) -> String;
                pub fn pseudo_class(&self, negated: Option<&mut u64>) -> u64; }
pub struct BasicSelector { pub element_name: String, pub ids: Vec<String>, pub pseudos: Vec<Pseudo>,
    pub attribute_selectors: Vec<AttributeSelector>, pub relation_to_next: Relation }
pub struct AttributeSelector { pub name: String, pub value: String, pub value_match_criterium: ValueMatchType }
pub type NodePtr = usize;
pub trait StyleSelector {
    fn node_names(&self, node: NodePtr) -> Vec<String>;
    fn attribute_value(&self, node: NodePtr, a: &AttributeSelector) -> Option<String>;
    fn has_attributes(&self, node: NodePtr) -> bool;
    fn is_null_node(&self, node: NodePtr) -> bool;
    fn parent_node(&self, node: NodePtr) -> NodePtr;
    fn previous_sibling_node(&self, node: NodePtr) -> NodePtr;
    fn node_ids(&self, node: NodePtr) -> Vec<Option<String>>;                     // default
    fn node_name_equals(&self, node: NodePtr, name: &str, cs: CaseSensitivity) -> bool; // default
}
pub struct StyleSelectorState { pub style_sheets: Vec<StyleSheet>, pub medium: String,
                                pub name_case_sensitivity: CaseSensitivity }
impl StyleSelectorState {
    pub fn style_rules_for_node<S: StyleSelector + ?Sized>(&self, s: &S, node: NodePtr) -> Vec<StyleRule>;
    pub fn declarations_for_node<S: StyleSelector + ?Sized>(&self, s: &S, node: NodePtr,
                                                            extra_pseudo: Option<&str>) -> Vec<Declaration>;
}

// declarations and values
pub struct Declaration { pub property: String, pub property_id: Property, pub values: Vec<Value>,
                         pub important: bool, pub inheritable: bool }
impl Declaration {
    pub fn color_value(&self, pal: &Palette) -> Result<Color, Unsupported>;
    pub fn brush_value(&self, pal: &Palette) -> Result<Brush, Unsupported>;
    pub fn brush_values(&self, c: &mut [Brush; 4], pal: &Palette) -> Result<(), Unsupported>;
    pub fn real_value(&self, unit: Option<&str>) -> Option<f64>;
    pub fn int_value(&self, unit: Option<&str>) -> Option<i32>;
    pub fn style_value(&self) -> BorderStyle;
    pub fn style_values(&self, s: &mut [BorderStyle; 4]);
    pub fn repeat_value(&self) -> Repeat;  pub fn origin_value(&self) -> Origin;
    pub fn attachment_value(&self) -> Attachment;  pub fn uri_value(&self) -> String;
    pub fn alignment_value(&self) -> u32;  pub fn border_collapse_value(&self) -> bool;
    pub fn dash_array(&self) -> Vec<f64>;
}
pub struct Value { pub type_: ValueType, pub variant: Variant }
impl Value { pub fn to_string(&self) -> String; pub fn known_value(&self) -> KnownValue; }
pub enum Variant { Invalid, Int(i32), Double(f64), String(String), StringList(Vec<String>), Color(Color) }
impl Variant { to_string, to_long_long, to_int_ok, to_int, to_real_ok, to_real, to_string_list }
pub enum ValueType { Unknown, Number, Percentage, Length, String, Identifier, KnownIdentifier,
                     Uri, Color, Function, TermOperatorSlash, TermOperatorComma }
pub fn parse_color_value(v: &Value) -> ColorData;   // ColorData { Invalid, Color(Color), Role(i32) }
pub enum Unsupported { PaletteRole(i32), Gradient }
// generated::{Property, KnownValue} keep Qt's names and discriminants;
// BorderStyle/Repeat/Origin/Attachment keep Qt's names (BorderStyle_Solid, Repeat_XY, ...).
// TOP_EDGE=0, RIGHT_EDGE=1, BOTTOM_EDGE=2, LEFT_EDGE=3; align::{LEFT, RIGHT, HCENTER, ...}.

// ValueExtractor
pub trait FontMetrics { fn application_font(&self) -> Font; fn height(&self, f: &Font) -> i32;
                        fn x_height(&self, f: &Font) -> i32; }
impl<'a> ValueExtractor<'a> {
    pub fn new(declarations: &'a [Declaration], metrics: &'a dyn FontMetrics) -> Self;
    pub fn with_palette(declarations: &'a [Declaration], metrics: &'a dyn FontMetrics, pal: Palette) -> Self;
    pub fn extract_font(&mut self, font: &mut Font, font_size_adjustment: &mut i32) -> bool;
    pub fn font(&self) -> &Font;                                 // after extract_font()
    pub fn extract_box(&mut self, margins: &mut [i32; 4], paddings: &mut [i32; 4],
                       spacing: Option<&mut i32>) -> bool;
    pub fn extract_border(&mut self, borders: &mut [i32; 4], colors: &mut [Brush; 4],
                          styles: &mut [BorderStyle; 4], radii: &mut [Size; 4]) -> Result<bool, Unsupported>;
    pub fn extract_background(&self, brush: &mut Brush, image: &mut String, repeat: &mut Repeat,
                              alignment: &mut u32, origin: &mut Origin, attachment: &mut Attachment,
                              clip: &mut Origin) -> Result<bool, Unsupported>;
    pub fn length_value(&self, decl: &Declaration) -> i32;
    pub fn length_values(&self, decl: &Declaration, m: &mut [i32; 4]);
    pub fn length_value_from_data(&self, data: &LengthData) -> i32;
    pub fn text_length(&self, decl: &Declaration) -> TextLength;  // { type_: TextLengthType, value: f64 }
}
pub fn length_value_of(v: &Value) -> LengthData;               // { number: f64, unit: LengthUnit }

// Qt type stand-ins
pub struct Color { pub spec: Spec, pub ct: [u16; 5] }   // PartialEq = QColor::operator==
impl Color { is_valid, from_rgb(r,g,b,a), from_rgba(u32), from_rgba64, from_hsv, from_hsl,
             transparent(), from_string(&[u16]), alpha(), variant_name() }
pub struct Brush { pub style: BrushStyle, pub color: Color }  // Brush::solid(c)
pub struct Palette { pub colors: [Option<Color>; 22] }        // index = QPalette::ColorRole
pub struct Font { families, point_size: f64, pixel_size: f64, weight: i32, style: FontStyle,
                  underline, overline, strike_out, kerning, capital: Capitalization,
                  letter_spacing_is_absolute, letter_spacing: Fixed, word_spacing: Fixed,
                  resolve_mask: u32 }    // setters set resolve bits (font::resolve::*)
pub struct Size { pub width: i32, pub height: i32 }
```

The QString helpers in `qtext::css::qstring` (utf16, to_double, to_int, number_g, q_round and
others) are public, so the HTML parser port can share Qt's conversions.
