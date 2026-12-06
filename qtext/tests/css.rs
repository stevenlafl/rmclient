// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 tests/auto/gui/text/qcssparser/tst_qcssparser.cpp, the cases that cover
// what qtext::css ports. SPDX-License-Identifier: GPL-3.0-only (the Qt test is
// LicenseRef-Qt-Commercial OR GPL-3.0-only; LICENSES/GPL-3.0-only.txt). The scanner data in
// tests/data/css_scanner is copied from the same test's testdata/scanner.
//
// Left out: gradient, extractBorderImage(Cuts) (not ported). QDomDocument is replaced
// by a small element tree, QFontMetrics by a fixed fake, and qApp->palette() by an explicit
// Palette. extractFontFamily checks QFont::families instead of QFontInfo (no font database here).

use qtext::css::generated::{KnownValue, Property, PSEUDOS};
use qtext::css::qstring::{q_round, utf16};
use qtext::css::*;

// ---------------------------------------------------------------- helpers

fn parse_sheet(css: &str) -> (bool, StyleSheet) {
    let mut p = Parser::new(css, false);
    let mut sheet = StyleSheet::default();
    let ok = p.parse(&mut sheet, CaseSensitivity::CaseSensitive);
    (ok, sheet)
}

/// `(!sheet.styleRules.isEmpty()) ? sheet.styleRules.at(0) : *sheet.nameIndex.begin()`
fn only_rule(sheet: &StyleSheet) -> StyleRule {
    if let Some(r) = sheet.style_rules.first() {
        return r.clone();
    }
    if let Some(v) = sheet.name_index.values().next() {
        return v.last().unwrap().clone();
    }
    sheet.id_index.values().next().unwrap().last().unwrap().clone()
}

fn index_len(i: &RuleIndex) -> usize {
    i.values().map(|v| v.len()).sum()
}

struct FakeMetrics;
impl FontMetrics for FakeMetrics {
    fn application_font(&self) -> Font {
        Font { families: vec!["Arial".into()], point_size: 9.0, ..Font::default() }
    }
    fn height(&self, f: &Font) -> i32 {
        let pt = if f.point_size > 0.0 { f.point_size } else { f.pixel_size * 0.75 };
        q_round(pt * 1.5) + if f.weight >= 700 { 1 } else { 0 }
    }
    fn x_height(&self, f: &Font) -> i32 {
        let pt = if f.point_size > 0.0 { f.point_size } else { f.pixel_size * 0.75 };
        q_round(pt * 0.6) + if f.weight >= 700 { 2 } else { 0 }
    }
}

/// QPalette with every role set to a distinct color.
fn palette() -> Palette {
    let mut p = Palette::default();
    for (i, c) in p.colors.iter_mut().enumerate() {
        *c = Some(Color::from_rgb(i as i32, 100, 200, 255));
    }
    p
}

fn role(name: &str) -> usize {
    let v = find_known_value(name, &generated::VALUES).unwrap();
    (v as i32 - KnownValue::Value_FirstColorRole as i32) as usize
}

fn pseudo(name: &str) -> u64 {
    find_known_value(name, &PSEUDOS).unwrap()
}

/// The QDomDocument the Qt test builds, reduced to elements. Node 0 is the null element.
#[derive(Default)]
struct Dom {
    names: Vec<String>,
    attrs: Vec<Vec<(String, String)>>,
    parent: Vec<usize>,
    children: Vec<Vec<usize>>,
}

impl Dom {
    /// Parses the tiny XML the tests use: elements, double-quoted attributes, self-closing tags,
    /// whitespace between tags.
    fn parse(xml: &str) -> Dom {
        let mut d = Dom { names: vec![String::new()], attrs: vec![vec![]], parent: vec![0], children: vec![vec![]] };
        let b = xml.as_bytes();
        let mut i = 0;
        let mut stack = vec![0usize];
        while i < b.len() {
            if b[i] != b'<' {
                i += 1;
                continue;
            }
            i += 1;
            if b[i] == b'!' {
                while b[i] != b'>' {
                    i += 1;
                }
                continue;
            }
            if b[i] == b'/' {
                while b[i] != b'>' {
                    i += 1;
                }
                i += 1;
                stack.pop();
                continue;
            }
            let start = i;
            while !b[i].is_ascii_whitespace() && b[i] != b'/' && b[i] != b'>' {
                i += 1;
            }
            let name = xml[start..i].to_string();
            let mut attrs = vec![];
            loop {
                while b[i].is_ascii_whitespace() {
                    i += 1;
                }
                if b[i] == b'/' || b[i] == b'>' {
                    break;
                }
                let ks = i;
                while b[i] != b'=' {
                    i += 1;
                }
                let k = xml[ks..i].to_string();
                i += 2;
                let vs = i;
                while b[i] != b'"' {
                    i += 1;
                }
                attrs.push((k, xml[vs..i].to_string()));
                i += 1;
            }
            let node = d.names.len();
            let parent = *stack.last().unwrap();
            d.names.push(name);
            d.attrs.push(attrs);
            d.parent.push(parent);
            d.children.push(vec![]);
            d.children[parent].push(node);
            if b[i] == b'/' {
                i += 2;
            } else {
                i += 1;
                stack.push(node);
            }
        }
        d
    }

    fn document_element(&self) -> usize {
        self.children[0][0]
    }
    fn first_child_element(&self, n: usize) -> usize {
        self.children[n].first().copied().unwrap_or(0)
    }
    fn named_item(&self, n: usize, name: &str) -> usize {
        self.children[n].iter().copied().find(|&c| self.names[c] == name).unwrap_or(0)
    }
}

impl StyleSelector for Dom {
    fn node_names(&self, node: NodePtr) -> Vec<String> {
        vec![self.names[node].clone()]
    }
    fn attribute_value(&self, node: NodePtr, a: &AttributeSelector) -> Option<String> {
        self.attrs[node].iter().find(|(k, _)| *k == a.name).map(|(_, v)| v.clone())
    }
    fn has_attributes(&self, node: NodePtr) -> bool {
        !self.attrs[node].is_empty()
    }
    fn is_null_node(&self, node: NodePtr) -> bool {
        node == 0
    }
    /// parentNode().toElement(): the document element's parent is the document, not an element.
    fn parent_node(&self, node: NodePtr) -> NodePtr {
        self.parent[node]
    }
    fn previous_sibling_node(&self, node: NodePtr) -> NodePtr {
        let sibs = &self.children[self.parent[node]];
        let i = sibs.iter().position(|&c| c == node).unwrap();
        if i == 0 { 0 } else { sibs[i - 1] }
    }
}

fn selector_state(sheet: StyleSheet) -> StyleSelectorState {
    StyleSelectorState { style_sheets: vec![sheet], ..StyleSelectorState::default() }
}

/// The marginValue/shorthandBackgroundProperty setup: `<test> <dummy/> </test>` and
/// `dummy {css}`, returning the first matched rule's declarations.
fn dummy_decls(css: &str) -> Option<Vec<Declaration>> {
    let (ok, sheet) = parse_sheet(&format!("dummy {{{css}}}"));
    if !ok {
        return None;
    }
    let dom = Dom::parse("<!DOCTYPE test><test> <dummy/> </test>");
    let e = dom.first_child_element(dom.document_element());
    let rules = selector_state(sheet).style_rules_for_node(&dom, e);
    Some(rules[0].declarations.clone())
}

// ---------------------------------------------------------------- scanner

#[test]
fn scanner() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/css_scanner");
    let mut n = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let input = std::fs::read_to_string(path.join("input")).unwrap().replace("\r\n", "\n");
        let (pre, _) = Scanner::preprocess(&utf16(&input));
        let mut symbols = Scanner::scan(&pre);
        assert!(symbols.len() > 1);
        let last = symbols.pop().unwrap();
        assert_eq!(last.token, TokenType::S);
        assert_eq!(String::from_utf16(&last.lexem(&pre)).unwrap(), "\n");

        let output = std::fs::read_to_string(path.join("output")).unwrap().replace("\r\n", "\n");
        let lines: Vec<&str> = output.strip_suffix('\n').unwrap_or(&output).split('\n').collect();
        assert_eq!(lines.len(), symbols.len(), "{}", path.display());
        for (line, sym) in lines.iter().zip(&symbols) {
            let l: Vec<&str> = line.split('|').collect();
            assert_eq!(l.len(), 2);
            assert_eq!(sym.token.name(), l[0], "{}", path.display());
            assert_eq!(String::from_utf16(&sym.lexem(&pre)).unwrap(), l[1], "{}", path.display());
        }
        n += 1;
    }
    assert_eq!(n, 7);
}

// ---------------------------------------------------------------- term, expr

#[test]
fn term() {
    let s = |x: &str| Variant::String(x.into());
    // Qt expects QVariant(double(200)) for the percentages, but parseTerm stores the chopped
    // string; the Qt test passes because QVariant::equals compares a QString and a double
    // numerically (qvariant.cpp qIsNumericType counts QString). The port keeps the string.
    let rows: Vec<(&str, bool, &str, ValueType, Variant)> = vec![
        ("percentage", true, "200%", ValueType::Percentage, s("200")),
        ("px", true, "10px", ValueType::Length, s("10px")),
        ("cm", true, "10cm", ValueType::Length, s("10cm")),
        ("mm", true, "10mm", ValueType::Length, s("10mm")),
        ("pt", true, "10pt", ValueType::Length, s("10pt")),
        ("pc", true, "10pc", ValueType::Length, s("10pc")),
        ("inch", true, "42in", ValueType::Length, s("42in")),
        ("deg", true, "10deg", ValueType::Length, s("10deg")),
        ("rad", true, "10rad", ValueType::Length, s("10rad")),
        ("grad", true, "10grad", ValueType::Length, s("10grad")),
        ("time", true, "10ms", ValueType::Length, s("10ms")),
        ("times", true, "10s", ValueType::Length, s("10s")),
        ("hz", true, "10hz", ValueType::Length, s("10hz")),
        ("khz", true, "10khz", ValueType::Length, s("10khz")),
        ("dimension", true, "10myunit", ValueType::Length, s("10myunit")),
        ("minuspercentage", true, "-200%", ValueType::Percentage, s("-200")),
        ("ems", true, "10em", ValueType::Length, s("10em")),
        ("string", true, "\"foo\"", ValueType::String, s("foo")),
        (
            "function",
            true,
            "myFunc(23, (nested text))",
            ValueType::Function,
            Variant::StringList(vec!["myFunc".into(), "23, (nested text)".into()]),
        ),
        ("function_failure", false, "myFunction((blah)", ValueType::Unknown, Variant::Invalid),
        ("function_failure2", false, "+myFunc(23, (nested text))", ValueType::Unknown, Variant::Invalid),
        ("hexcolor", true, "#12ff34", ValueType::Color, Variant::Color(Color::from_string(&utf16("#12ff34")))),
        ("hexcolor2", true, "#fb0", ValueType::Color, Variant::Color(Color::from_string(&utf16("#ffbb00")))),
        ("uri1", true, "url(\"www.kde.org\")", ValueType::Uri, s("www.kde.org")),
        ("uri2", true, "url(www.kde.org)", ValueType::Uri, s("www.kde.org")),
        (
            "uri_query_quoted",
            true,
            "url(\"www.kde.org/test?key=value&v=123\")",
            ValueType::Uri,
            s("www.kde.org/test?key=value&v=123"),
        ),
        // QEXPECT_FAIL("uri_query_unquoted", "QTBUG-131842", Abort): Qt fails to parse it.
        ("uri_query_unquoted", false, "url(www.kde.org/test?key=value&v=123)", ValueType::Uri, Variant::Invalid),
        ("italic", true, "italic", ValueType::KnownIdentifier, Variant::Int(KnownValue::Value_Italic as i32)),
        ("ItaLIc", true, "ItaLIc", ValueType::KnownIdentifier, Variant::Int(KnownValue::Value_Italic as i32)),
    ];
    for (name, success, css, ty, variant) in rows {
        let mut p = Parser::new(css, false);
        let mut val = Value::default();
        assert!(p.test_term(), "{name}");
        assert_eq!(p.parse_term(&mut val), success, "{name}");
        if success {
            assert_eq!(val.type_, ty, "{name}");
            assert_eq!(val.variant, variant, "{name}");
        }
    }
}

#[test]
fn expr() {
    let mut p = Parser::new("foo, bar, baz", false);
    let mut values = vec![];
    assert!(p.test_expr());
    assert!(p.parse_expr(&mut values));
    let id = |s: &str| Value { type_: ValueType::Identifier, variant: Variant::String(s.into()) };
    let comma = Value { type_: ValueType::TermOperatorComma, variant: Variant::Invalid };
    assert_eq!(values, vec![id("foo"), comma.clone(), id("bar"), comma, id("baz")]);
}

// ---------------------------------------------------------------- at-rules

#[test]
fn import() {
    let mut p = Parser::new("@import \"plainstring\";", false);
    assert!(p.test_import());
    let mut rule = ImportRule::default();
    assert!(p.parse_import(&mut rule));
    assert_eq!(rule.href, "plainstring");

    let mut p = Parser::new("@import url(\"www.kde.org\") print/*comment*/,screen;", false);
    assert!(p.test_import());
    assert!(p.parse_import(&mut rule));
    assert_eq!(rule.href, "www.kde.org");
    assert_eq!(rule.media, vec!["print", "screen"]);
}

#[test]
fn media() {
    let mut p = Parser::new("@media print/*comment*/,screen /*comment to ignore*/{ }", false);
    assert!(p.test_media());
    let mut rule = MediaRule::default();
    assert!(p.parse_media(&mut rule));
    assert_eq!(rule.media, vec!["print", "screen"]);
    assert!(rule.style_rules.is_empty());
}

/// Not in tst_qcssparser: Qt's parseMedia has no media queries, so `@media screen and (...)`
/// fails the whole parse (EPUB stylesheets use these).
#[test]
fn media_query_fails_parse() {
    let (ok, _) = parse_sheet("@media screen and (min-width: 10px) { p { color: red } } h1 { color: blue }");
    assert!(!ok);
}

#[test]
fn animation() {
    let mut p = Parser::new(
        concat!(
            "@keyframes emptyAnimation{} ",
            "@keyframes motion{from {x : 10;} to {x : 50;}} ",
            "@keyframes color{0% {fill : blue;} 25% {fill : yellow;} 100% {fill : red;}}"
        ),
        false,
    );
    let mut rule = AnimationRule::default();
    assert!(p.test_animation());
    assert!(p.parse_animation(&mut rule));
    assert_eq!(rule.anim_name, "emptyAnimation");
    assert!(rule.rule_sets.is_empty());

    let mut rule = AnimationRule::default();
    assert!(p.test_animation());
    assert!(p.parse_animation(&mut rule));
    assert_eq!(rule.anim_name, "motion");
    assert_eq!(rule.rule_sets.len(), 2);
    assert_eq!(rule.rule_sets[0].key_frame, 0.0);
    assert_eq!(rule.rule_sets[1].key_frame, 1.0);
    assert_eq!(rule.rule_sets[0].declarations[0].property, "x");
    assert_eq!(rule.rule_sets[0].declarations[0].values[0].to_string(), "10");
    assert_eq!(rule.rule_sets[1].declarations[0].property, "x");
    assert_eq!(rule.rule_sets[1].declarations[0].values[0].to_string(), "50");

    let mut rule = AnimationRule::default();
    assert!(p.test_animation());
    assert!(p.parse_animation(&mut rule));
    assert_eq!(rule.anim_name, "color");
    assert_eq!(rule.rule_sets.len(), 3);
    assert_eq!(rule.rule_sets.iter().map(|r| r.key_frame).collect::<Vec<_>>(), vec![0.0, 0.25, 1.0]);
    let fills: Vec<String> = rule.rule_sets.iter().map(|r| r.declarations[0].values[0].to_string()).collect();
    assert_eq!(fills, vec!["blue", "yellow", "red"]);
    assert!(rule.rule_sets.iter().all(|r| r.declarations[0].property == "fill"));
}

#[test]
fn page() {
    let mut p = Parser::new("@page :first/*comment to ignore*/{ }", false);
    assert!(p.test_page());
    let mut rule = PageRule::default();
    assert!(p.parse_page(&mut rule));
    assert_eq!(rule.selector, "first");
    assert!(rule.declarations.is_empty());
}

// ---------------------------------------------------------------- rulesets and selectors

#[test]
fn ruleset() {
    {
        let mut p = Parser::new("p/*foo*/{ }", false);
        assert!(p.test_ruleset());
        let mut rule = StyleRule::default();
        assert!(p.parse_ruleset(&mut rule));
        assert_eq!(rule.selectors.len(), 1);
        assert_eq!(rule.selectors[0].basic_selectors.len(), 1);
        assert_eq!(rule.selectors[0].basic_selectors[0].element_name, "p");
        assert!(rule.declarations.is_empty());
    }
    {
        let mut p = Parser::new("p/*comment*/,div{ }", false);
        assert!(p.test_ruleset());
        let mut rule = StyleRule::default();
        assert!(p.parse_ruleset(&mut rule));
        assert_eq!(rule.selectors.len(), 2);
        assert_eq!(rule.selectors[0].basic_selectors[0].element_name, "p");
        assert_eq!(rule.selectors[1].basic_selectors[0].element_name, "div");
        assert!(rule.declarations.is_empty());
    }
    {
        let mut p = Parser::new(":before, :after { }", false);
        assert!(p.test_ruleset());
        let mut rule = StyleRule::default();
        assert!(p.parse_ruleset(&mut rule));
        assert_eq!(rule.selectors.len(), 2);
        assert_eq!(rule.selectors[0].basic_selectors.len(), 1);
        assert_eq!(rule.selectors[0].basic_selectors[0].pseudos.len(), 1);
        assert_eq!(rule.selectors[0].basic_selectors[0].pseudos[0].name, "before");
        assert_eq!(rule.selectors[1].basic_selectors[0].pseudos[0].name, "after");
        assert!(rule.declarations.is_empty());
    }
}

#[test]
fn selector() {
    fn bs(name: &str, rel: Relation) -> BasicSelector {
        BasicSelector { element_name: name.into(), relation_to_next: rel, ..BasicSelector::default() }
    }
    fn attr(name: &str, value: &str, m: ValueMatchType) -> AttributeSelector {
        AttributeSelector { name: name.into(), value: value.into(), value_match_criterium: m }
    }
    fn with_attrs(name: &str, a: Vec<AttributeSelector>) -> BasicSelector {
        BasicSelector { attribute_selectors: a, ..bs(name, Relation::NoRelation) }
    }
    fn with_pseudo(name: &str, pname: &str, func: &str) -> BasicSelector {
        let p = Pseudo { name: pname.into(), function: func.into(), ..Pseudo::default() };
        BasicSelector { pseudos: vec![p], ..bs(name, Relation::NoRelation) }
    }
    use Relation::*;
    use ValueMatchType::*;
    let rows: Vec<(&str, &str, Vec<BasicSelector>)> = vec![
        ("comment", "p/* */+ div", vec![bs("p", MatchNextSelectorIfDirectAdjecent), bs("div", NoRelation)]),
        ("any", "*", vec![bs("", NoRelation)]),
        ("element", "e", vec![bs("e", NoRelation)]),
        ("descendant", "e f", vec![bs("e", MatchNextSelectorIfAncestor), bs("f", NoRelation)]),
        ("parent", "e > f", vec![bs("e", MatchNextSelectorIfParent), bs("f", NoRelation)]),
        ("first-child", "e:first-child", vec![with_pseudo("e", "first-child", "")]),
        ("lang", "e:lang(c)", vec![with_pseudo("e", "c", "lang")]),
        ("lastsibling", "e + f", vec![bs("e", MatchNextSelectorIfDirectAdjecent), bs("f", NoRelation)]),
        ("previoussibling", "e ~ f", vec![bs("e", MatchNextSelectorIfIndirectAdjecent), bs("f", NoRelation)]),
        ("attr", "e[foo]", vec![with_attrs("e", vec![attr("foo", "", NoMatch)])]),
        ("attr-equal", "e[foo=\"warning\"]", vec![with_attrs("e", vec![attr("foo", "warning", MatchEqual)])]),
        ("attr-includes", "e[foo~=\"warning\"]", vec![with_attrs("e", vec![attr("foo", "warning", MatchIncludes)])]),
        ("attr-dash", "e[lang|=\"en\"]", vec![with_attrs("e", vec![attr("lang", "en", MatchDashMatch)])]),
        ("attr-contains", "e[foo*=\"warning\"]", vec![with_attrs("e", vec![attr("foo", "warning", MatchContains)])]),
        (
            "class",
            "div.warning.foo",
            vec![with_attrs("div", vec![attr("class", "warning", MatchIncludes), attr("class", "foo", MatchIncludes)])],
        ),
        ("id", "e#myid", vec![BasicSelector { ids: vec!["myid".into()], ..bs("e", NoRelation) }]),
    ];
    for (name, css, expected) in rows {
        let mut p = Parser::new(css, false);
        assert!(p.test_selector(), "{name}");
        let mut sel = Selector::default();
        assert!(p.parse_selector(&mut sel), "{name}");
        assert_eq!(sel.basic_selectors.len(), expected.len(), "{name}");
        for (s, e) in sel.basic_selectors.iter().zip(&expected) {
            assert_eq!(s.element_name, e.element_name, "{name}");
            assert_eq!(s.relation_to_next, e.relation_to_next, "{name}");
            assert_eq!(s.pseudos.len(), e.pseudos.len(), "{name}");
            for (a, b) in s.pseudos.iter().zip(&e.pseudos) {
                assert_eq!((&a.name, &a.function), (&b.name, &b.function), "{name}");
            }
            assert_eq!(s.attribute_selectors, e.attribute_selectors, "{name}");
            if name == "id" {
                assert_eq!(s.ids, e.ids);
            }
        }
    }
}

#[test]
fn prio() {
    assert!(Parser::new("!important", false).test_prio());
    assert!(Parser::new("!impOrTAnt", false).test_prio());
    let mut p = Parser::new("!\"important\"", false);
    assert!(!p.test_prio());
    assert_eq!(p.index, 0);
    let mut p = Parser::new("!importbleh", false);
    assert!(!p.test_prio());
    assert_eq!(p.index, 0);
}

#[test]
fn escapes() {
    let mut p = Parser::new("\\hello", false);
    p.test(TokenType::IDENT);
    assert_eq!(p.lexem(), "hello");
}

#[test]
fn malformed_declarations() {
    let rows = [
        "p { color:green }",
        "p { color:green; color }  /* malformed declaration missing ':', value */",
        "p { color:red;   color; color:green }  /* same with expected recovery */",
        "p { color:green; color: } /* malformed declaration missing value */",
        "p { color:red;   color:; color:green } /* same with expected recovery */",
        "p { color:green; color{;color:maroon} } /* unexpected tokens { } */",
        "p { color:red;   color{;color:maroon}; color:green } /* same with recovery */",
    ];
    for css in rows {
        let mut p = Parser::new(css, false);
        assert!(p.test_ruleset(), "{css}");
        let mut rule = StyleRule::default();
        assert!(p.parse_ruleset(&mut rule), "{css}");
        assert_eq!(rule.selectors.len(), 1);
        assert_eq!(rule.selectors[0].basic_selectors.len(), 1);
        assert_eq!(rule.selectors[0].basic_selectors[0].element_name, "p");
        let last = rule.declarations.last().expect(css);
        assert_eq!(last.property_id, Property::Color, "{css}");
        assert_eq!(last.values.len(), 1, "{css}");
        assert_eq!(last.values[0].type_, ValueType::Identifier, "{css}");
        assert_eq!(last.values[0].variant.to_string(), "green", "{css}");
    }
}

#[test]
fn invalid_at_keywords() {
    let (ok, sheet) = parse_sheet(concat!(
        "@three-dee {",
        "  @background-lighting {",
        "    azimuth: 30deg;",
        "    elevation: 190deg;",
        "  }",
        "  h1 { color: red }",
        "}",
        "h1 { color: blue }"
    ));
    assert!(ok);
    assert_eq!(sheet.style_rules.len() + index_len(&sheet.name_index), 1);
    let rule = only_rule(&sheet);
    assert_eq!(rule.selectors.len(), 1);
    assert_eq!(rule.selectors[0].basic_selectors[0].element_name, "h1");
    assert_eq!(rule.declarations.len(), 1);
    assert_eq!(rule.declarations[0].property_id, Property::Color);
    assert_eq!(rule.declarations[0].values[0].type_, ValueType::Identifier);
    assert_eq!(rule.declarations[0].values[0].variant.to_string(), "blue");
}

// ---------------------------------------------------------------- colors

#[test]
fn color_value() {
    let pal = palette();
    let named = |s: &str| Color::from_string(&utf16(s));
    let rows: Vec<(&str, &str, Color)> = vec![
        ("identifier", "color: black", named("black")),
        ("string", "color: \"green\"", named("green")),
        ("hexcolor", "color: #12af0e", Color::from_rgb(0x12, 0xaf, 0x0e, 255)),
        ("functional1", "color: rgb(21, 45, 73)", Color::from_rgb(21, 45, 73, 255)),
        ("functional2", "color: rgb(100%, 0%, 100%)", Color::from_rgb(0xff, 0, 0xff, 255)),
        ("rgb", "color: rgb(10, 20, 30)", Color::from_rgb(10, 20, 30, 255)),
        ("rgba", "color: rgba(10, 20, 30, 40)", Color::from_rgb(10, 20, 30, 40)),
        ("rgbaf", "color: rgba(10, 20, 30, 0.5)", Color::from_rgb(10, 20, 30, 127)),
        ("hsv", "color: hsv(10, 20, 30)", Color::from_hsv(10, 20, 30, 255)),
        ("hsva", "color: hsva(10, 20, 30, 40)", Color::from_hsv(10, 20, 30, 40)),
        ("hsva-percent", "color: hsva(100%, 20%, 40%, 60%)", Color::from_hsv(359, 51, 102, 153)),
        // QColor::fromHsvF(0.5f, 0.2f, 0.4f, 0.6f) stores the same 16-bit fields.
        ("hsva-float", "color: hsva(180, 20%, 40%, 0.6)", Color::from_hsv(180, 51, 102, 153)),
        ("hsl", "color: hsl(60, 100%, 50%)", Color::from_hsl(60, 255, 127, 255)),
        ("hsla", "color: hsla(240, 255, 127, 192)", Color::from_hsl(240, 255, 127, 192)),
        ("hsla-percent", "color: hsla(100%, 80%, 40%, 0%)", Color::from_hsl(359, 204, 102, 0)),
        // QColor::fromHslF(0.7f, 0.4f, 0.6f, 0.2f).
        ("hsla-float", "color: hsla(252, 40%, 60%, 0.2)", Color::from_hsl(252, 102, 153, 51)),
        ("invalid1", "color: rgb(why, does, it, always, rain, on, me)", Color::default()),
        ("invalid2", "color: rgba(i, meant, norway)", Color::default()),
        ("invalid3", "color: rgb(21)", Color::default()),
        ("invalid4", "color: rgbx(1, 2, 3)", Color::default()),
        ("invalid5", "color: rgbax(1, 2, 3, 4)", Color::default()),
        ("invalid6", "color: hsv(360, 0, 0)", Color::default()),
        ("invalid7", "color: hsla(1, a, 1, 21)", Color::default()),
        ("role", "color: palette(base)", pal.colors[role("base")].unwrap()),
        ("role2", "color: palette( window-text ) ", pal.colors[role("window-text")].unwrap()),
        ("role3", "color: palette(accent)", pal.colors[role("accent")].unwrap()),
        ("transparent", "color: transparent", Color::transparent()),
        ("rgb-invalid", "color: rgb(10, 20, 30, 40)", Color::default()),
        ("rgba-invalid", "color: rgba(10, 20, 30)", Color::default()),
    ];
    for (name, css, expected) in rows {
        let mut p = Parser::new(css, false);
        let mut decl = Declaration::default();
        assert!(p.parse_next_declaration(&mut decl), "{name}");
        let col = decl.color_value(&pal).unwrap();
        assert_eq!(col.is_valid(), expected.is_valid(), "{name}");
        assert_eq!(col, expected, "{name}");
    }
}

/// A palette role the caller did not supply is reported, not guessed.
#[test]
fn color_value_missing_role() {
    let mut p = Parser::new("color: palette(link)", false);
    let mut decl = Declaration::default();
    assert!(p.parse_next_declaration(&mut decl));
    assert_eq!(decl.color_value(&Palette::default()), Err(Unsupported::PaletteRole(role("link") as i32)));
}

#[test]
fn border_color() {
    let c = |s: &str| Color::from_string(&utf16(s));
    let rows = [
        ("border-color: red green blue white", ["red", "green", "blue", "white"]),
        ("border-color: red green blue", ["red", "green", "blue", "green"]),
        ("border-color: red green", ["red", "green", "red", "green"]),
        ("border-color: red", ["red", "red", "red", "red"]),
    ];
    for (css, expected) in rows {
        let (ok, sheet) = parse_sheet(&format!("dummy {{{css}}}"));
        assert!(ok);
        assert_eq!(sheet.style_rules.len() + index_len(&sheet.name_index), 1);
        let decls = only_rule(&sheet).declarations;
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].property_id, Property::BorderColor);
        let mut colors: [Brush; 4] = Default::default();
        decls[0].brush_values(&mut colors, &Palette::default()).unwrap();
        for e in 0..4 {
            assert_eq!(colors[e].color, c(expected[e]), "{css} edge {e}");
        }
    }
}

// ---------------------------------------------------------------- the cascade

#[test]
fn style_selector() {
    let rows: Vec<(&str, bool, &str, &str, &str)> = vec![
        ("plain", true, "p", "<p />", ""),
        ("noplain", false, "bar", "<p />", ""),
        ("class", true, ".foo", "<p class=\"foo\" />", ""),
        ("noclass", false, ".bar", "<p class=\"foo\" />", ""),
        ("attrset", true, "[justset]", "<p justset=\"bar\" />", ""),
        ("notattrset", false, "[justset]", "<p otherattribute=\"blub\" />", ""),
        ("attrmatch", true, "[foo=bar]", "<p foo=\"bar\" />", ""),
        ("noattrmatch", false, "[foo=bar]", "<p foo=\"xyz\" />", ""),
        ("includes", true, "[foo~=bar]", "<p foo=\"baz bleh bar\" />", ""),
        ("notincludes", false, "[foo~=bar]", "<p foo=\"bazblehbar\" />", ""),
        ("dashmatch", true, "[foo|=bar]", "<p foo=\"bar-bleh\" />", ""),
        ("nodashmatch", false, "[foo|=bar]", "<p foo=\"barbleh\" />", ""),
        ("beginswith", true, "[foo^=bar]", "<p foo=\"barbleh\" />", ""),
        ("nobeginswith", false, "[foo^=bar]", "<p foo=\"blehbleh\" />", ""),
        ("endswith", true, "[foo$=bar]", "<p foo=\"barbar\" />", ""),
        ("noendswith", false, "[foo$=bar]", "<p foo=\"blehbleh\" />", ""),
        ("contains", true, "[foo*=bar]", "<p foo=\"blehbarbleh\" />", ""),
        ("nocontains", false, "[foo*=bar]", "<p foo=\"blehbleh\" />", ""),
        ("attr2", true, "[bar=foo]", "<p bleh=\"bar\" bar=\"foo\" />", ""),
        ("universal1", true, "*", "<p />", ""),
        ("universal3", false, "*[foo=bar]", "<p foo=\"bleh\" />", ""),
        ("universal4", true, "*[foo=bar]", "<p foo=\"bar\" />", ""),
        ("universal5", false, "[foo=bar]", "<p foo=\"bleh\" />", ""),
        ("universal6", true, "[foo=bar]", "<p foo=\"bar\" />", ""),
        ("universal7", true, ".charfmt1", "<p class=\"charfmt1\" />", ""),
        ("id", true, "#blub", "<p id=\"blub\" />", ""),
        ("noid", false, "#blub", "<p id=\"other\" />", ""),
        ("childselector", true, "parent > child", "<parent><child /></parent>", "parent/child"),
        ("nochildselector2", false, "parent > child", "<child><parent /></child>", "child/parent"),
        (
            "nochildselector3",
            false,
            "parent > child",
            "<parent><intermediate><child /></intermediate></parent>",
            "parent/intermediate/child",
        ),
        ("childselector2", true, "parent[foo=bar] > child", "<parent foo=\"bar\"><child /></parent>", "parent/child"),
        ("nochildselector4", false, "parent[foo=bar] > child", "<parent><child /></parent>", "parent/child"),
        (
            "nochildselector5",
            false,
            "parent[foo=bar] > child",
            "<parent foo=\"bar\"><parent><child /></parent></parent>",
            "parent/parent/child",
        ),
        (
            "childselectors",
            true,
            "grandparent > parent > child",
            "<grandparent><parent><child /></parent></grandparent>",
            "grandparent/parent/child",
        ),
        (
            "descendant",
            true,
            "grandparent child",
            "<grandparent><parent><child /></parent></grandparent>",
            "grandparent/parent/child",
        ),
        ("nodescendant", false, "grandparent child", "<other><parent><child /></parent></other>", "other/parent/child"),
        (
            "descendant2",
            true,
            "grandgrandparent grandparent child",
            "<grandgrandparent><inbetween><grandparent><parent><child /></parent></grandparent></inbetween></grandgrandparent>",
            "grandgrandparent/inbetween/grandparent/parent/child",
        ),
        (
            "combined",
            true,
            "grandparent parent > child",
            "<grandparent><inbetween><parent><child /></parent></inbetween></grandparent>",
            "grandparent/inbetween/parent/child",
        ),
        (
            "combined2",
            true,
            "grandparent > parent child",
            "<grandparent><parent><inbetween><child /></inbetween></parent></grandparent>",
            "grandparent/parent/inbetween/child",
        ),
        (
            "nocombined",
            false,
            "grandparent parent > child",
            "<inbetween><parent><child /></parent></inbetween>",
            "inbetween/parent/child",
        ),
        ("nocombined2", false, "grandparent parent > child", "<parent><child /></parent>", "parent/child"),
        ("previoussibling", true, "p1 + p2", "<p1 /><p2 />", "p2"),
        ("notprevioussibling", false, "p2 + p1", "<p1 /><p2 />", "p2"),
        ("anyprevioussibling", true, "p1 ~ p3", "<p1 /><p2 /><p3 />", "p3"),
        ("noprevioussibling", false, "p3 ~ p2", "<p1 /><p2 /><p3 />", "p3"),
        ("ancestry_firstmismatch", false, "parent child[foo=bar]", "<parent><child /></parent>", "parent/child"),
        ("unknown-pseudo", false, "p:enabled:foobar", "<p/>", ""),
    ];
    for (name, matches, selector, xml, element) in rows {
        let (ok, sheet) = parse_sheet(&format!("{selector} {{ background-color: green }}"));
        assert!(ok, "{name}");
        let dom = Dom::parse(&format!("<!DOCTYPE test><test>{xml}</test>"));
        let mut e = dom.document_element();
        if element.is_empty() {
            e = dom.first_child_element(e);
        } else {
            for part in element.split('/') {
                e = dom.named_item(e, part);
            }
        }
        assert_ne!(e, 0, "{name}");
        let decls = selector_state(sheet).declarations_for_node(&dom, e, None);
        if matches {
            assert_eq!(decls.len(), 1, "{name}");
            assert_eq!(decls[0].property_id, Property::BackgroundColor, "{name}");
            assert_eq!(decls[0].values.len(), 1);
            assert_eq!(decls[0].values[0].type_, ValueType::Identifier);
            assert_eq!(decls[0].values[0].variant.to_string(), "green");
        } else {
            assert!(decls.is_empty(), "{name}");
        }
    }
}

#[test]
fn specificity() {
    let rows = [
        ("universal", "*", 0),
        ("elements+pseudos1", "foo", 1),
        ("elements+pseudos2", "foo *[blah]", 1 + 0x10),
        // Qt: "should strictly speaking be '2', but we don't support pseudo-elements yet".
        ("elements+pseudos3", "li:first-line", 1 + 0x10),
        ("elements+pseudos4", "ul li", 2),
        ("elements+pseudos5", "ul ol+li", 3),
        ("elements+pseudos6", "h1 + *[rel=up]", 1 + 0x10),
        ("elements+pseudos7", "ul ol li.red", 3 + 0x10),
        ("elements+pseudos8", "li.red.level", 1 + 2 * 0x10),
        ("id", "#x34y", 0x100),
    ];
    for (name, sel, spec) in rows {
        let (ok, sheet) = parse_sheet(&format!("{sel} {{ }}"));
        assert!(ok, "{name}");
        assert_eq!(sheet.style_rules.len() + index_len(&sheet.name_index) + index_len(&sheet.id_index), 1, "{name}");
        let rule = only_rule(&sheet);
        assert_eq!(rule.selectors.len(), 1);
        assert_eq!(rule.selectors[0].specificity(), spec, "{name}");
    }
}

#[test]
fn specificity_sort() {
    let rows = [
        ("universal1", "*", "p", "<p />"),
        ("attr", "p", "p[foo=bar]", "<p foo=\"bar\" />"),
        ("id", "p", "#hey", "<p id=\"hey\" />"),
        ("id2", "[id=hey]", "#hey", "<p id=\"hey\" />"),
        ("class", "p", ".hey", "<p class=\"hey\" />"),
    ];
    for (name, first, second, xml) in rows {
        let first = format!("{first} {{ color: green; }}");
        let second = format!("{second} {{ color: red; }}");
        let dom = Dom::parse(&format!("<!DOCTYPE test><test>{xml}</test>"));
        for css in [format!("{first}{second}"), format!("{second}{first}")] {
            let (ok, sheet) = parse_sheet(&css);
            assert!(ok, "{name}");
            let e = dom.first_child_element(dom.document_element());
            let decls = selector_state(sheet).declarations_for_node(&dom, e, None);
            assert_eq!(decls.len(), 2, "{name}");
            for (d, v) in decls.iter().zip(["green", "red"]) {
                assert_eq!(d.property_id, Property::Color, "{name}");
                assert_eq!(d.values.len(), 1);
                assert_eq!(d.values[0].type_, ValueType::Identifier);
                assert_eq!(d.values[0].variant.to_string(), v, "{name} {css}");
            }
        }
    }
}

#[test]
fn rules_for_node() {
    let hover = pseudo("hover");
    let focus = pseudo("focus");
    let checked = pseudo("checked");
    let pressed = pseudo("pressed");
    let rows: Vec<(&str, &str, u64, usize, &str, &str)> = vec![
        ("universal1", "* { color: red }", pseudo_class::UNSPECIFIED, 1, "red", ""),
        ("basic", "p:enabled { color: red; bg:blue; }", pseudo_class::ENABLED, 2, "red", "blue"),
        ("single", "p:enabled { color: red; } *:hover { color: white }", hover, 1, "white", ""),
        (
            "multisel",
            "p:enabled { color: red; } p:hover { color: gray } *:hover { color: white } ",
            hover,
            2,
            "white",
            "gray",
        ),
        (
            "multisel2",
            "p:enabled { color: red; } p:hover:focus { color: gray } *:hover { color: white } ",
            hover | focus,
            2,
            "white",
            "gray",
        ),
        (
            "multisel3-diffspec",
            "p:enabled { color: red; } p:hover:focus { color: gray } *:hover { color: white } ",
            hover,
            1,
            "white",
            "",
        ),
        (
            "!-1",
            "p:checked:!hover { color: red; } p:checked:hover { color: gray } p:checked { color: white }",
            hover | checked,
            2,
            "white",
            "gray",
        ),
        (
            "!-2",
            "p:checked:!hover:!pressed { color: red; } p:!checked:hover { color: gray } p:!focus { color: blue }",
            focus,
            0,
            "",
            "",
        ),
        (
            "!-3",
            "p:checked:!hover:!pressed { color: red; } p:!checked:hover { color: gray } p:!focus { color: blue; }",
            pressed,
            1,
            "blue",
            "",
        ),
    ];
    for (name, css, pseudo_class, decl_count, value0, value1) in rows {
        let dom = Dom::parse("<!DOCTYPE test><test><p/></test>");
        let (ok, sheet) = parse_sheet(css);
        assert!(ok, "{name}");
        let e = dom.first_child_element(dom.document_element());
        let rules = selector_state(sheet).style_rules_for_node(&dom, e);
        let mut decls = vec![];
        for r in &rules {
            let mut negated = 0u64;
            let css_class = r.selectors[0].pseudo_class(Some(&mut negated));
            if css_class == pseudo_class::UNSPECIFIED
                || ((css_class & pseudo_class) == css_class && (negated & pseudo_class) == 0)
            {
                decls.extend(r.declarations.iter().cloned());
            }
        }
        assert_eq!(decls.len(), decl_count, "{name}");
        if decl_count > 0 {
            assert_eq!(decls[0].values[0].variant.to_string(), value0, "{name}");
        }
        if decl_count > 1 {
            assert_eq!(decls[1].values[0].variant.to_string(), value1, "{name}");
        }
    }
}

#[test]
fn pseudo_element() {
    let rows = [
        ("dummy:hover { color: red }", "", 1),
        ("dummy:hover { color: red }", "pe", 0),
        ("dummy::pe:hover { color: red }", "pe", 1),
        ("dummy::pe:hover { color: red }", "x", 0),
        ("whatever::pe:hover { color: red }", "pe", 0),
        ("dummy { color: white; } dummy::pe:hover { color: red }", "x", 0),
        ("dummy { color: white; } dummy::pe:hover { color: red } dummy { x:y }", "", 2),
        ("dummy { color: white; } dummy::pe:hover { color: red }", "pe", 1),
        ("dummy { color: white; } dummy::pe:hover { color: red } dummy::pe:checked { x: y} ", "pe", 2),
        ("dummy { color: white; } dummy::pe1:hover { color: red } dummy::pe2:checked { x: y} ", "", 1),
        ("dummy { color: white; } dummy::pe1:hover { color: red } dummy::pe2:checked { x: y} ", "pe1", 1),
        ("dummy { color: white; } dummy::pe1:hover { color: red } dummy::pe2:checked { x: y} ", "pe2", 1),
    ];
    for (css, pe, count) in rows {
        let dom = Dom::parse("<!DOCTYPE test><test> <dummy/> </test>");
        let (ok, sheet) = parse_sheet(css);
        assert!(ok, "{css}");
        let e = dom.first_child_element(dom.document_element());
        let rules = selector_state(sheet).style_rules_for_node(&dom, e);
        let n: usize = rules
            .iter()
            .filter(|r| r.selectors[0].pseudo_element().to_lowercase() == pe.to_lowercase())
            .map(|r| r.declarations.len())
            .sum();
        assert_eq!(n, count, "{css} / {pe}");
    }
}

// ---------------------------------------------------------------- ValueExtractor

#[test]
fn margin_value() {
    let m = FakeMetrics;
    let f = m.application_font();
    let (ex, em) = (m.x_height(&f), m.height(&f));
    let mut f20 = f.clone();
    f20.point_size = 20.0;
    f20.weight = 700;
    let (ex20, em20) = (m.x_height(&f20), m.height(&f20));
    let rows: Vec<(&str, &str, String)> = vec![
        ("one value", "margin: 1px", "1 1 1 1".into()),
        ("two values", "margin: 1px 2px", "1 2 1 2".into()),
        ("three value", "margin: 1px 2px 3px", "1 2 3 2".into()),
        ("four values", "margin: 1px 2px 3px 4px", "1 2 3 4".into()),
        ("default px", "margin: 1 2 3 4", "1 2 3 4".into()),
        ("em", "margin: 1ex 2ex 3ex 4ex", format!("{} {} {} {}", ex, 2 * ex, 3 * ex, 4 * ex)),
        ("ex", "margin: 1 2em 3px 4ex", format!("1 {} 3 {}", 2 * em, 4 * ex)),
        ("em2", "font: bold 20pt; margin: 1ex 2ex 3ex 4ex", format!("{} {} {} {}", ex20, 2 * ex20, 3 * ex20, 4 * ex20)),
        ("ex2", "margin: 1 2em 3px 4ex; font-size: 20pt; font-weight: bold;", format!("1 {} 3 {}", 2 * em20, 4 * ex20)),
        ("crap", "margin: crap", "0 0 0 0".into()),
    ];
    for (name, css, expected) in rows {
        let decls = dummy_decls(css).expect(name);
        let mut v = ValueExtractor::new(&decls, &m);
        let (mut mg, mut pd, mut sp) = ([0; 4], [0; 4], 0);
        v.extract_box(&mut mg, &mut pd, Some(&mut sp));
        assert_eq!(format!("{} {} {} {}", mg[0], mg[1], mg[2], mg[3]), expected, "{name}");
    }
}

/// Not in tst_qcssparser: margin: auto is a KnownIdentifier whose variant is the enum value,
/// which lengthValue reads as a number of pixels.
#[test]
fn margin_auto_is_enum_value() {
    let decls = dummy_decls("margin: auto").unwrap();
    let mut v = ValueExtractor::new(&decls, &FakeMetrics);
    let (mut mg, mut pd) = ([0; 4], [0; 4]);
    v.extract_box(&mut mg, &mut pd, None);
    assert_eq!(mg, [KnownValue::Value_Auto as i32; 4]);
}

#[test]
fn shorthand_background_property() {
    let pal = palette();
    let red = Color::from_string(&utf16("red"));
    let blue = Color::from_string(&utf16("blue"));
    let none = Brush::default().color;
    use align::*;
    use Repeat::*;
    let rows: Vec<(&str, &str, Color, &str, Repeat, u32)> = vec![
        ("simple color", "background: red", red, "", Repeat_XY, LEFT | TOP),
        ("plain color", "background-color: red", red, "", Repeat_XY, LEFT | TOP),
        ("palette color", "background-color: palette(mid)", pal.colors[role("mid")].unwrap(), "", Repeat_XY, LEFT | TOP),
        ("multiple", "background: url(chess.png) blue repeat-y", blue, "chess.png", Repeat_Y, LEFT | TOP),
        ("plain alignment", "background-position: center", none, "", Repeat_XY, CENTER),
        ("plain alignment2", "background-position: left top", none, "", Repeat_XY, LEFT | TOP),
        ("plain alignment3", "background-position: left", none, "", Repeat_XY, LEFT | VCENTER),
        ("multi", "background: left url(blah.png) repeat-x", none, "blah.png", Repeat_X, LEFT | VCENTER),
        ("multi2", "background: url(blah.png) repeat-x top", none, "blah.png", Repeat_X, TOP | HCENTER),
        ("multi3", "background: url(blah.png) top right", none, "blah.png", Repeat_XY, TOP | RIGHT),
        (
            "url-query-quoted",
            "background: url(\"https://placecats.com/300/200?fit=contain&position=top\")",
            none,
            "https://placecats.com/300/200?fit=contain&position=top",
            Repeat_XY,
            TOP | LEFT,
        ),
    ];
    for (name, css, color, image_expected, repeat_expected, align_expected) in rows {
        let decls = dummy_decls(css).expect(name);
        let v = ValueExtractor::with_palette(&decls, &FakeMetrics, pal.clone());
        let mut brush = Brush::default();
        let mut image = String::new();
        let mut repeat = Repeat_XY;
        let mut alignment = TOP | LEFT;
        let mut origin = Origin::Origin_Padding;
        let mut attachment = Attachment::default();
        let mut ignored = Origin::default();
        for pass in 0..2 {
            // QTBUG-9674: a second evaluation gives the same results.
            let hit = v
                .extract_background(&mut brush, &mut image, &mut repeat, &mut alignment, &mut origin, &mut attachment, &mut ignored)
                .unwrap();
            if pass == 1 {
                assert!(hit, "{name}");
            }
            assert_eq!(brush.color, color, "{name}");
            assert_eq!(image, image_expected, "{name}");
            assert_eq!(repeat, repeat_expected, "{name}");
            assert_eq!(alignment, align_expected, "{name}");
        }
    }
    // QEXPECT_FAIL("url-query-unquoted", "QTBUG-131842", Abort): the parse fails.
    assert!(dummy_decls("background: url(https://placecats.com/300/200?fit=contain&position=top)").is_none());
}

#[test]
fn extract_font_family() {
    // Qt checks QFontInfo(font).family() == "Times New Roman", which needs the font installed;
    // here the requested families are checked exactly (setFontFamilyFromValues,
    // qcssparser.cpp:1252-1279).
    let tnr = "Times New Roman";
    let rows: Vec<(&str, Vec<&str>)> = vec![
        ("font-family: 'Times New Roman'", vec![tnr]),
        ("font-family: Times New Roman", vec![tnr]),
        ("font-family: Times        New     Roman", vec![tnr]),
        ("font-family: Times New Roman  , foobar, 'baz'", vec![tnr, "foobar", "baz"]),
        ("font-family: invalid,  Times New   Roman ", vec!["invalid", tnr]),
        ("font: 12pt Times New Roman", vec![tnr]),
        ("font: 12pt invalid, \"Times New Roman\" ", vec!["invalid", tnr]),
        ("font: 12pt invalid, Times New Roman ", vec!["invalid", tnr]),
        ("font-family: invalid spaces, Times New Roman ", vec!["invalid spaces", tnr]),
        ("font-family: 'invalid spaces', 'Times New Roman' ", vec!["invalid spaces", tnr]),
    ];
    for (css, expected) in rows {
        let (ok, sheet) = parse_sheet(&format!("dummy {{{css}}}"));
        assert!(ok, "{css}");
        assert_eq!(sheet.style_rules.len() + index_len(&sheet.name_index), 1);
        let decls = only_rule(&sheet).declarations;
        assert!(!decls.is_empty());
        let mut ex = ValueExtractor::new(&decls, &FakeMetrics);
        let (mut adjustment, mut fnt) = (0, Font::default());
        ex.extract_font(&mut fnt, &mut adjustment);
        assert_eq!(fnt.families, expected, "{css}");
    }
}

/// Not in tst_qcssparser: setFontFamilyFromValues reads v.variant.toString(), so a family word
/// that is a known value becomes the enum number.
#[test]
fn font_family_known_value_is_enum_number() {
    let (ok, sheet) = parse_sheet("dummy { font-family: normal, Arial }");
    assert!(ok);
    let decls = only_rule(&sheet).declarations;
    let mut ex = ValueExtractor::new(&decls, &FakeMetrics);
    let (mut adjustment, mut fnt) = (0, Font::default());
    ex.extract_font(&mut fnt, &mut adjustment);
    assert_eq!(fnt.families, vec![(KnownValue::Value_Normal as i32).to_string(), "Arial".to_string()]);
}

#[test]
fn extract_font_size() {
    let rows: [(&str, i32, i32, f64); 16] = [
        ("font-size: 12pt", -1, 12, 12.0),
        ("font-size: 12.3pt", -1, 12, 12.3),
        ("font-size: 12.5pt", -1, 13, 12.5),
        ("font-size: 12.7pt", -1, 13, 12.7),
        ("font-size: 12px", 12, -1, -1.0),
        ("font-size: 12.3px", 12, -1, -1.0),
        ("font-size: 12.5px", 13, -1, -1.0),
        ("font-size: 12.7px", 13, -1, -1.0),
        ("font: 12pt Arial", -1, 12, 12.0),
        ("font: 12.3pt Arial", -1, 12, 12.3),
        ("font: 12.5pt Arial", -1, 13, 12.5),
        ("font: 12.7pt Arial", -1, 13, 12.7),
        ("font: 12px Arial", 12, -1, -1.0),
        ("font: 12.3px Arial", 12, -1, -1.0),
        ("font: 12.5px Arial", 13, -1, -1.0),
        ("font: 12.7px Arial", 13, -1, -1.0),
    ];
    for (css, px, pt, ptf) in rows {
        let (ok, sheet) = parse_sheet(&format!("dummy {{{css}}}"));
        assert!(ok, "{css}");
        let decls = only_rule(&sheet).declarations;
        let mut ex = ValueExtractor::new(&decls, &FakeMetrics);
        let (mut adjustment, mut font) = (0, Font::default());
        ex.extract_font(&mut font, &mut adjustment);
        assert_eq!(font.pixel_size(), px, "{css}");
        // QFont::pointSize: qRound(pointSizeF).
        assert_eq!(q_round(font.point_size_f()), pt, "{css}");
        assert_eq!(font.point_size_f(), ptf, "{css}");
    }
}

#[test]
fn extract_border() {
    use BorderStyle::*;
    let pal = palette();
    let c = |s: &str| Color::from_string(&utf16(s));
    let none = Color::default();
    let rows: Vec<(&str, i32, BorderStyle, Color)> = vec![
        ("border: 2px solid green", 2, BorderStyle_Solid, c("green")),
        ("border: 2px solid palette(highlight)", 2, BorderStyle_Solid, pal.colors[role("highlight")].unwrap()),
        ("border: 2px", 2, BorderStyle_None, none),
        ("border: solid", 0, BorderStyle_Solid, none),
        ("border: green", 0, BorderStyle_None, c("green")),
        ("border: 2px solid", 2, BorderStyle_Solid, none),
        ("border: solid green", 0, BorderStyle_Solid, c("green")),
        ("border: 3px green", 3, BorderStyle_None, c("green")),
        ("border: groove", 0, BorderStyle_Groove, none),
        ("border: ridge", 0, BorderStyle_Ridge, none),
        ("border: double", 0, BorderStyle_Double, none),
        ("border: inset", 0, BorderStyle_Inset, none),
        ("border: outset", 0, BorderStyle_Outset, none),
        ("border: dashed", 0, BorderStyle_Dashed, none),
        ("border: dotted", 0, BorderStyle_Dotted, none),
        ("border: dot-dash", 0, BorderStyle_DotDash, none),
        ("border: dot-dot-dash", 0, BorderStyle_DotDotDash, none),
        ("border-top: 3px green", 3, BorderStyle_None, c("green")),
    ];
    for (css, width, style, color) in rows {
        let (ok, sheet) = parse_sheet(&format!("dummy {{{css}}}"));
        assert!(ok, "{css}");
        let decls = only_rule(&sheet).declarations;
        let mut ex = ValueExtractor::with_palette(&decls, &FakeMetrics, pal.clone());
        let mut widths = [0; 4];
        let mut colors: [Brush; 4] = Default::default();
        let mut styles = [BorderStyle_None; 4];
        let mut radii = [Size::default(); 4];
        for pass in 0..2 {
            let hit = ex.extract_border(&mut widths, &mut colors, &mut styles, &mut radii).unwrap();
            if pass == 1 {
                assert!(hit, "{css}");
            }
            assert_eq!(widths[TOP_EDGE], width, "{css}");
            assert_eq!(styles[TOP_EDGE], style, "{css}");
            assert_eq!(colors[TOP_EDGE].color, color, "{css}");
        }
    }
}

#[test]
fn no_text_decoration() {
    let (ok, sheet) = parse_sheet("dummy { text-decoration: none; }");
    assert!(ok);
    let decls = only_rule(&sheet).declarations;
    let mut ex = ValueExtractor::new(&decls, &FakeMetrics);
    let mut f = Font::default();
    f.set_underline(true);
    f.set_overline(true);
    f.set_strike_out(true);
    let mut adjustment = 0;
    assert!(ex.extract_font(&mut f, &mut adjustment));
    assert!(!f.underline && !f.overline && !f.strike_out);
}

// ---------------------------------------------------------------- identifiers

#[test]
fn quoted_and_unquoted_identifiers() {
    let (ok, sheet) = parse_sheet("foo { font-style: \"italic\"; font-weight: bold }");
    assert!(ok);
    let decls = only_rule(&sheet).declarations;
    assert_eq!(decls.len(), 2);
    assert_eq!(decls[0].values[0].type_, ValueType::String);
    assert_eq!(decls[0].property, "font-style");
    assert_eq!(decls[0].values[0].to_string(), "italic");
    assert_eq!(decls[1].values[0].type_, ValueType::KnownIdentifier);
    assert_eq!(decls[1].property, "font-weight");
    assert_eq!(decls[1].values[0].to_string(), "bold");
}

#[test]
fn whitespace_values() {
    for value in ["normal", "inherit", "nowrap", "pre", "pre-wrap", "pre-line"] {
        let (ok, sheet) = parse_sheet(&format!("foo {{ white-space: {value} }}"));
        assert!(ok);
        let rule = only_rule(&sheet);
        assert_eq!(rule.declarations.len(), 1);
        assert_eq!(rule.declarations[0].property, "white-space");
        assert_eq!(rule.declarations[0].values[0].to_string(), value);
    }
}

#[test]
fn stroke_line_cap_and_join_values() {
    let rows = [
        ("-qt-stroke-linecap", "flatcap"),
        ("-qt-stroke-linecap", "roundcap"),
        ("-qt-stroke-linecap", "squarecap"),
        ("-qt-stroke-linejoin", "beveljoin"),
        ("-qt-stroke-linejoin", "miterjoin"),
        ("-qt-stroke-linejoin", "roundjoin"),
        ("-qt-stroke-linejoin", "svgmiterjoin"),
    ];
    for (prop, value) in rows {
        let (ok, sheet) = parse_sheet(&format!("foo {{ {prop}: {value} }}"));
        assert!(ok);
        let rule = only_rule(&sheet);
        assert_eq!(rule.declarations.len(), 1);
        assert_eq!(rule.declarations[0].property, prop);
        assert_eq!(rule.declarations[0].values[0].type_, ValueType::KnownIdentifier);
        assert_eq!(rule.declarations[0].values[0].to_string(), value);
    }
}

// ---------------------------------------------------------------- the caller's configuration
//
// Not in tst_qcssparser, which always parses and matches case-sensitively with one sheet, no
// medium and no extra pseudo. QTextHtmlStyleSelector uses the opposite of each; expectations
// follow buildIndexes and styleRulesForNode/declarationsForNode (qcssparser.cpp:2010-2058,
// :2228-2304).

fn decl_values(decls: &[Declaration]) -> Vec<String> {
    decls.iter().map(|d| d.values[0].variant.to_string()).collect()
}

#[test]
fn case_insensitive_names() {
    let dom = Dom::parse("<!DOCTYPE test><test><p/></test>");
    let e = dom.first_child_element(dom.document_element());
    for (cs, expected) in [(CaseSensitivity::CaseInsensitive, 1), (CaseSensitivity::CaseSensitive, 0)] {
        let mut p = Parser::new("P { color: red }", false);
        let mut sheet = StyleSheet::default();
        assert!(p.parse(&mut sheet, cs));
        // The index key is lowercased only when case-insensitive.
        let key = if cs == CaseSensitivity::CaseInsensitive { "p" } else { "P" };
        assert!(sheet.name_index.contains_key(key));
        let st = StyleSelectorState { style_sheets: vec![sheet], medium: String::new(), name_case_sensitivity: cs };
        assert_eq!(st.declarations_for_node(&dom, e, None).len(), expected, "{cs:?}");
    }
}

#[test]
fn medium_filtering() {
    let dom = Dom::parse("<!DOCTYPE test><test><p/></test>");
    let e = dom.first_child_element(dom.document_element());
    let css = "p { color: green } @media print, tv { p { color: red } }";
    for (medium, expected) in [("", vec!["green"]), ("screen", vec!["green"]), ("PRINT", vec!["green", "red"])] {
        let (ok, sheet) = parse_sheet(css);
        assert!(ok);
        let st = StyleSelectorState { style_sheets: vec![sheet], medium: medium.into(), ..StyleSelectorState::default() };
        // Media rules are not indexed; their order is the index inside the media rule, so the
        // media rule's p (order 0) ties with the sheet's p (order 0) and comes after it.
        assert_eq!(decl_values(&st.declarations_for_node(&dom, e, None)), expected, "{medium}");
    }
}

#[test]
fn extra_pseudo() {
    let dom = Dom::parse("<!DOCTYPE test><test><a/></test>");
    let e = dom.first_child_element(dom.document_element());
    let css = "a { color: green } a:hover { color: red } a::link { color: blue } a::other { color: gray }";
    let (ok, sheet) = parse_sheet(css);
    assert!(ok);
    let st = selector_state(sheet);
    assert_eq!(decl_values(&st.declarations_for_node(&dom, e, None)), vec!["green"]);
    // The extra pseudo-element is matched case-sensitively, and wins over the pseudo-class
    // filter. Both rules have specificity 1 (pseudo-elements do not count), so source order holds.
    assert_eq!(decl_values(&st.declarations_for_node(&dom, e, Some("link"))), vec!["green", "blue"]);
    assert_eq!(decl_values(&st.declarations_for_node(&dom, e, Some("LINK"))), vec!["green"]);
}

#[test]
fn cascade_origin_and_depth() {
    let dom = Dom::parse("<!DOCTYPE test><test><p id=\"x\"/></test>");
    let e = dom.first_child_element(dom.document_element());
    let sheet = |css: &str, origin: StyleSheetOrigin, depth: i32| {
        let (ok, mut s) = parse_sheet(css);
        assert!(ok);
        s.origin = origin;
        s.depth = depth;
        s
    };
    use StyleSheetOrigin::*;
    // Origin outweighs specificity: the user-agent #x rule sorts before the author p rule.
    let st = StyleSelectorState {
        style_sheets: vec![
            sheet("p { color: green }", StyleSheetOrigin_Author, 0),
            sheet("#x { color: red }", StyleSheetOrigin_UserAgent, 0),
        ],
        ..StyleSelectorState::default()
    };
    assert_eq!(decl_values(&st.declarations_for_node(&dom, e, None)), vec!["red", "green"]);
    // Depth adds to the origin: UserAgent (1) at depth 3 outweighs Author (3) at depth 0.
    let st = StyleSelectorState {
        style_sheets: vec![
            sheet("p { color: green }", StyleSheetOrigin_UserAgent, 3),
            sheet("#x { color: red }", StyleSheetOrigin_Author, 0),
        ],
        ..StyleSelectorState::default()
    };
    assert_eq!(decl_values(&st.declarations_for_node(&dom, e, None)), vec!["red", "green"]);
}

/// matchRule appends the matched selector to a multi-selector rule, but declarationsForNode
/// checks selectors[0]. Only unindexed (universal) rules keep several selectors, so `.a, .b::pe`
/// matched through `.b::pe` is filtered by `.a`, which has no pseudo-element: the declarations
/// are kept even though the selector that matched names a pseudo-element.
#[test]
fn first_selector_decides_pseudo_element() {
    let dom = Dom::parse("<!DOCTYPE test><test><p class=\"b\"/></test>");
    let e = dom.first_child_element(dom.document_element());
    let (ok, sheet) = parse_sheet(".a, .b::pe { color: red }");
    assert!(ok);
    let st = selector_state(sheet);
    let rules = st.style_rules_for_node(&dom, e);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].selectors.len(), 3);
    assert_eq!(rules[0].selectors[2].pseudo_element(), "pe");
    assert_eq!(decl_values(&st.declarations_for_node(&dom, e, None)), vec!["red"]);
}
