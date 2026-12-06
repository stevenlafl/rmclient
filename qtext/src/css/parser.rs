// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QCss::Parser: qcssparser_p.h:758-850 (the inline test/next helpers) and
// qcssparser.cpp:2397-3147 (init, parse and every parse* function, until, lexemUntil,
// testTokenAndEndsWith). SPDX-License-Identifier: LGPL-3.0-only

use super::color::Color;
use super::generated::PSEUDOS;
use super::qstring::{ends_with_ci, eq_ci, to_double, to_string, utf16};
use super::scanner::{Scanner, Symbol, TokenType};
use super::selector::build_indexes;
use super::TokenType::*;
use super::*;

/// QCss::Parser.
#[derive(Clone, Debug)]
pub struct Parser {
    /// The preprocessed text the symbols index into.
    pub text: Vec<u16>,
    pub symbols: Vec<Symbol>,
    /// Qt's int index; it can step to -1 only where Qt would read out of range.
    pub index: isize,
    pub error_index: isize,
    pub has_escape_sequences: bool,
    pub source_path: String,
}

impl Parser {
    /// QCss::Parser(css, file) (qcssparser.cpp:2397-2432). Qt's second argument is `isFile`: true
    /// reads the stylesheet from the file named by `css`. qtexthtmlparser never passes true (a
    /// style attribute is parsed as `"* {" + value + "}"` with file false,
    /// qtexthtmlparser.cpp:1643-1651), so file mode is not ported and panics.
    pub fn new(css: &str, is_file: bool) -> Parser {
        assert!(!is_file, "QCss::Parser file mode is not ported (qtexthtmlparser never uses it)");
        Parser::from_utf16(&utf16(css))
    }

    /// Parser(css) on UTF-16 text.
    pub fn from_utf16(css: &[u16]) -> Parser {
        let (pre, has_escape_sequences) = Scanner::preprocess(css);
        let symbols = Scanner::scan(&pre);
        Parser { text: pre, symbols, index: 0, error_index: -1, has_escape_sequences, source_path: String::new() }
    }

    /// Parser::parse (qcssparser.cpp:2434-2477). On failure it returns false with whatever rules
    /// were already appended, and without building the indexes (so those rules all keep
    /// order 0 and stay in style_rules).
    pub fn parse(&mut self, style_sheet: &mut StyleSheet, name_case_sensitivity: CaseSensitivity) -> bool {
        if self.test_token_and_ends_with(ATKEYWORD_SYM, "charset") {
            while self.test(S) || self.test(CDO) || self.test(CDC) {}
            if !self.next_is(STRING) {
                return false;
            }
            if !self.next_is(SEMICOLON) {
                return false;
            }
        }

        while self.test(S) || self.test(CDO) || self.test(CDC) {}

        while self.test_import() {
            let mut rule = ImportRule::default();
            if !self.parse_import(&mut rule) {
                return false;
            }
            style_sheet.import_rules.push(rule);
            while self.test(S) || self.test(CDO) || self.test(CDC) {}
        }

        loop {
            if self.test_media() {
                let mut rule = MediaRule::default();
                if !self.parse_media(&mut rule) {
                    return false;
                }
                style_sheet.media_rules.push(rule);
            } else if self.test_page() {
                let mut rule = PageRule::default();
                if !self.parse_page(&mut rule) {
                    return false;
                }
                style_sheet.page_rules.push(rule);
            } else if self.test_animation() {
                let mut rule = AnimationRule::default();
                if !self.parse_animation(&mut rule) {
                    return false;
                }
                style_sheet.animation_rules.push(rule);
            } else if self.test_ruleset() {
                let mut rule = StyleRule::default();
                if !self.parse_ruleset(&mut rule) {
                    return false;
                }
                style_sheet.style_rules.push(rule);
            } else if self.test(ATKEYWORD_SYM) {
                if !self.until(RBRACE, NONE) {
                    return false;
                }
            } else if self.has_next() {
                return false;
            }
            while self.test(S) || self.test(CDO) || self.test(CDC) {}
            if !self.has_next() {
                break;
            }
        }
        build_indexes(style_sheet, name_case_sensitivity);
        true
    }

    /// Parser::errorSymbol.
    pub fn error_symbol(&self) -> Option<Symbol> {
        if self.error_index == -1 {
            return None;
        }
        self.symbols.get(self.error_index as usize).copied()
    }

    pub fn parse_import(&mut self, import_rule: &mut ImportRule) -> bool {
        self.skip_space();

        if self.test(STRING) {
            import_rule.href = self.lexem();
        } else if !self.test_and_parse_uri(&mut import_rule.href) {
            return false;
        }
        remove_optional_quotes(&mut import_rule.href);

        self.skip_space();

        if self.test_medium() {
            if !self.parse_medium(&mut import_rule.media) {
                return false;
            }
            while self.test(COMMA) {
                self.skip_space();
                if !self.parse_next_medium(&mut import_rule.media) {
                    return false;
                }
            }
        }

        if !self.next_is(SEMICOLON) {
            return false;
        }

        self.skip_space();
        true
    }

    pub fn parse_media(&mut self, media_rule: &mut MediaRule) -> bool {
        loop {
            self.skip_space();
            if !self.parse_next_medium(&mut media_rule.media) {
                return false;
            }
            if !self.test(COMMA) {
                break;
            }
        }

        if !self.next_is(LBRACE) {
            return false;
        }
        self.skip_space();

        while self.test_ruleset() {
            let mut rule = StyleRule::default();
            if !self.parse_ruleset(&mut rule) {
                return false;
            }
            media_rule.style_rules.push(rule);
        }

        if !self.next_is(RBRACE) {
            return false;
        }
        self.skip_space();
        true
    }

    pub fn parse_medium(&mut self, media: &mut Vec<String>) -> bool {
        media.push(self.lexem());
        self.skip_space();
        true
    }

    pub fn parse_page(&mut self, page_rule: &mut PageRule) -> bool {
        self.skip_space();

        if self.test_pseudo_page() && !self.parse_pseudo_page(&mut page_rule.selector) {
            return false;
        }

        self.skip_space();
        if !self.next_is(LBRACE) {
            return false;
        }

        loop {
            self.skip_space();
            let mut decl = Declaration::default();
            if !self.parse_next_declaration(&mut decl) {
                return false;
            }
            if !decl.is_empty() {
                page_rule.declarations.push(decl);
            }
            if !self.test(SEMICOLON) {
                break;
            }
        }

        if !self.next_is(RBRACE) {
            return false;
        }
        self.skip_space();
        true
    }

    pub fn parse_pseudo_page(&mut self, selector: &mut String) -> bool {
        if !self.next_is(IDENT) {
            return false;
        }
        *selector = self.lexem();
        true
    }

    pub fn parse_next_operator(&mut self, value: &mut Value) -> bool {
        if !self.has_next() {
            return true;
        }
        match self.next() {
            SLASH => {
                value.type_ = ValueType::TermOperatorSlash;
                self.skip_space();
            }
            COMMA => {
                value.type_ = ValueType::TermOperatorComma;
                self.skip_space();
            }
            _ => self.prev(),
        }
        true
    }

    /// Parser::parseAnimation (qcssparser.cpp:2590-2654).
    pub fn parse_animation(&mut self, animation_rule: &mut AnimationRule) -> bool {
        self.skip_space();
        if !self.test(IDENT) {
            return false;
        }

        animation_rule.anim_name = self.lexem();

        if !self.next_is(LBRACE) {
            return false;
        }
        self.skip_space();

        while self.test(PERCENTAGE) || self.test(IDENT) {
            let mut set = AnimationRuleSet::default();
            if self.lookup() == PERCENTAGE {
                let mut name = self.lexem_u16();
                name.pop();
                // QString::toFloat: toDouble, then 0 when it does not fit a float.
                let (d, ok) = to_double(&name);
                let f = if ok && (d.abs() <= f32::MAX as f64 || d.is_infinite()) { d as f32 } else { 0.0 };
                set.key_frame = f / 100.0;
            } else if self.lookup() == IDENT {
                let mut name = String::new();
                if self.parse_element_name(&mut name) {
                    if name == "from" {
                        set.key_frame = 0.0;
                    } else if name == "to" {
                        set.key_frame = 1.0;
                    }
                }
            }

            self.skip_space();
            if !self.next_is(LBRACE) {
                return false;
            }
            let declaration_start = self.index;

            loop {
                self.skip_space();
                let mut decl = Declaration::default();
                let rewind = self.index;
                if !self.parse_next_declaration(&mut decl) {
                    self.index = rewind;
                    let found_semicolon = self.until(SEMICOLON, NONE);
                    let semicolon_index = self.index;

                    self.index = declaration_start;
                    let found_rbrace = self.until(RBRACE, NONE);

                    if found_semicolon && semicolon_index < self.index {
                        decl = Declaration::default();
                        self.index = semicolon_index - 1;
                    } else {
                        self.skip_space();
                        return found_rbrace;
                    }
                }
                if !decl.is_empty() {
                    set.declarations.push(decl);
                }
                if !self.test(SEMICOLON) {
                    break;
                }
            }

            if !self.next_is(RBRACE) {
                return false;
            }
            self.skip_space();
            animation_rule.rule_sets.push(set);
        }

        if !self.next_is(RBRACE) {
            return false;
        }
        self.skip_space();

        true
    }

    pub fn parse_combinator(&mut self, relation: &mut Relation) -> bool {
        *relation = Relation::NoRelation;
        if self.lookup() == S {
            *relation = Relation::MatchNextSelectorIfAncestor;
            self.skip_space();
        } else {
            self.prev();
        }
        if self.test(PLUS) {
            *relation = Relation::MatchNextSelectorIfDirectAdjecent;
        } else if self.test(GREATER) {
            *relation = Relation::MatchNextSelectorIfParent;
        } else if self.test(TILDE) {
            *relation = Relation::MatchNextSelectorIfIndirectAdjecent;
        }
        self.skip_space();
        true
    }

    pub fn parse_property(&mut self, decl: &mut Declaration) -> bool {
        decl.property = self.lexem();
        decl.property_id = find_property(&decl.property);
        decl.inheritable = is_inheritable(decl.property_id);
        self.skip_space();
        true
    }

    /// Parser::parseRuleset (qcssparser.cpp:2685-2729), with its error recovery: a declaration
    /// that fails to parse is skipped to the next `;` if one comes before the rule's `}`,
    /// otherwise the rest of the rule is dropped.
    pub fn parse_ruleset(&mut self, style_rule: &mut StyleRule) -> bool {
        let mut sel = Selector::default();
        if !self.parse_selector(&mut sel) {
            return false;
        }
        style_rule.selectors.push(sel);

        while self.test(COMMA) {
            self.skip_space();
            let mut sel = Selector::default();
            if !self.parse_next_selector(&mut sel) {
                return false;
            }
            style_rule.selectors.push(sel);
        }

        self.skip_space();
        if !self.next_is(LBRACE) {
            return false;
        }
        let declaration_start = self.index;

        loop {
            self.skip_space();
            let mut decl = Declaration::default();
            let rewind = self.index;
            if !self.parse_next_declaration(&mut decl) {
                self.index = rewind;
                let found_semicolon = self.until(SEMICOLON, NONE);
                let semicolon_index = self.index;

                self.index = declaration_start;
                let found_rbrace = self.until(RBRACE, NONE);

                if found_semicolon && semicolon_index < self.index {
                    decl = Declaration::default();
                    self.index = semicolon_index - 1;
                } else {
                    self.skip_space();
                    return found_rbrace;
                }
            }
            if !decl.is_empty() {
                style_rule.declarations.push(decl);
            }
            if !self.test(SEMICOLON) {
                break;
            }
        }

        if !self.next_is(RBRACE) {
            return false;
        }
        self.skip_space();
        true
    }

    pub fn parse_selector(&mut self, sel: &mut Selector) -> bool {
        let mut basic_sel = BasicSelector::default();
        if !self.parse_simple_selector(&mut basic_sel) {
            return false;
        }
        while self.test_combinator() {
            if !self.parse_combinator(&mut basic_sel.relation_to_next) {
                return false;
            }

            if !self.test_simple_selector() {
                break;
            }
            sel.basic_selectors.push(basic_sel);

            basic_sel = BasicSelector::default();
            if !self.parse_simple_selector(&mut basic_sel) {
                return false;
            }
        }
        sel.basic_selectors.push(basic_sel);
        true
    }

    pub fn parse_simple_selector(&mut self, basic_sel: &mut BasicSelector) -> bool {
        let mut min_count = 0;
        if self.lookup_element_name() {
            if !self.parse_element_name(&mut basic_sel.element_name) {
                return false;
            }
        } else {
            self.prev();
            min_count = 1;
        }
        let mut count = 0;
        loop {
            let mut once_more = false;
            if self.test(HASH) {
                // chop off leading #
                let mut theid = self.lexem_u16();
                theid.remove(0);
                basic_sel.ids.push(to_string(&theid));
                once_more = true;
            } else if self.test_class() {
                once_more = true;
                let mut a = AttributeSelector {
                    name: "class".into(),
                    value: String::new(),
                    value_match_criterium: ValueMatchType::MatchIncludes,
                };
                if !self.parse_class(&mut a.value) {
                    return false;
                }
                basic_sel.attribute_selectors.push(a);
            } else if self.test_attrib() {
                once_more = true;
                let mut a = AttributeSelector::default();
                if !self.parse_attrib(&mut a) {
                    return false;
                }
                basic_sel.attribute_selectors.push(a);
            } else if self.test_pseudo() {
                once_more = true;
                let mut ps = Pseudo::default();
                if !self.parse_pseudo(&mut ps) {
                    return false;
                }
                basic_sel.pseudos.push(ps);
            }
            if once_more {
                count += 1;
            }
            if !once_more {
                break;
            }
        }
        count >= min_count
    }

    pub fn parse_class(&mut self, name: &mut String) -> bool {
        if !self.next_is(IDENT) {
            return false;
        }
        *name = self.lexem();
        true
    }

    pub fn parse_element_name(&mut self, name: &mut String) -> bool {
        match self.lookup() {
            STAR => name.clear(),
            IDENT => *name = self.lexem(),
            _ => return false,
        }
        true
    }

    pub fn parse_attrib(&mut self, attr: &mut AttributeSelector) -> bool {
        self.skip_space();
        if !self.next_is(IDENT) {
            return false;
        }
        attr.name = self.lexem();
        self.skip_space();

        if self.test(EQUAL) {
            attr.value_match_criterium = ValueMatchType::MatchEqual;
        } else if self.test(INCLUDES) {
            attr.value_match_criterium = ValueMatchType::MatchIncludes;
        } else if self.test(DASHMATCH) {
            attr.value_match_criterium = ValueMatchType::MatchDashMatch;
        } else if self.test(BEGINSWITH) {
            attr.value_match_criterium = ValueMatchType::MatchBeginsWith;
        } else if self.test(ENDSWITH) {
            attr.value_match_criterium = ValueMatchType::MatchEndsWith;
        } else if self.test(CONTAINS) {
            attr.value_match_criterium = ValueMatchType::MatchContains;
        } else {
            return self.next_is(RBRACKET);
        }

        self.skip_space();

        if !self.test(IDENT) && !self.test(STRING) {
            return false;
        }
        attr.value = self.unquoted_lexem();

        self.skip_space();
        self.next_is(RBRACKET)
    }

    pub fn parse_pseudo(&mut self, pseudo: &mut Pseudo) -> bool {
        let _ = self.test(COLON);
        pseudo.negated = self.test(EXCLAMATION_SYM);
        if self.test(IDENT) {
            pseudo.name = self.lexem();
            pseudo.type_ = find_known_value(&pseudo.name, &PSEUDOS).unwrap_or(0);
            return true;
        }
        if !self.next_is(FUNCTION) {
            return false;
        }
        let mut f = self.lexem_u16();
        // chop off trailing parenthesis
        f.pop();
        pseudo.function = to_string(&f);
        self.skip_space();
        if !self.test(IDENT) {
            return false;
        }
        pseudo.name = self.lexem();
        self.skip_space();
        self.next_is(RPAREN)
    }

    pub fn parse_next_declaration(&mut self, decl: &mut Declaration) -> bool {
        if !self.test_property() {
            return true; // not an error!
        }
        if !self.parse_property(decl) {
            return false;
        }
        if !self.next_is(COLON) {
            return false;
        }
        self.skip_space();
        if !self.parse_next_expr(&mut decl.values) {
            return false;
        }
        if self.test_prio() && !self.parse_prio(decl) {
            return false;
        }
        true
    }

    pub fn test_prio(&mut self) -> bool {
        let rewind = self.index;
        if !self.test(EXCLAMATION_SYM) {
            return false;
        }
        self.skip_space();
        if !self.test(IDENT) {
            self.index = rewind;
            return false;
        }
        if !eq_ci(&self.lexem_u16(), &utf16("important")) {
            self.index = rewind;
            return false;
        }
        true
    }

    pub fn parse_prio(&mut self, declaration: &mut Declaration) -> bool {
        declaration.important = true;
        self.skip_space();
        true
    }

    pub fn parse_expr(&mut self, values: &mut Vec<Value>) -> bool {
        let mut val = Value::default();
        if !self.parse_term(&mut val) {
            return false;
        }
        values.push(val);
        loop {
            let mut once_more = false;
            let mut val = Value::default();
            if !self.parse_next_operator(&mut val) {
                return false;
            }
            if val.type_ != ValueType::Unknown {
                values.push(val);
            }
            if self.test_term() {
                once_more = true;
                let mut val = Value::default();
                if !self.parse_term(&mut val) {
                    return false;
                }
                values.push(val);
            }
            if !once_more {
                break;
            }
        }
        true
    }

    pub fn test_term(&mut self) -> bool {
        self.test(PLUS)
            || self.test(MINUS)
            || self.test(NUMBER)
            || self.test(PERCENTAGE)
            || self.test(LENGTH)
            || self.test(STRING)
            || self.test(IDENT)
            || self.test_hex_color()
            || self.test_function()
    }

    /// Parser::parseTerm (qcssparser.cpp:2929-3003).
    pub fn parse_term(&mut self, value: &mut Value) -> bool {
        let mut s = self.lexem_u16();
        let mut have_unary = false;
        if self.lookup() == PLUS || self.lookup() == MINUS {
            have_unary = true;
            if !self.has_next() {
                return false;
            }
            self.next();
            s.extend(self.lexem_u16());
        }

        value.variant = Variant::String(to_string(&s));
        value.type_ = ValueType::String;
        match self.lookup() {
            NUMBER => {
                value.type_ = ValueType::Number;
                // QVariant::convert to double: the result of QString::toDouble, kept even
                // when it reports failure (only overflow can fail for a NUMBER token).
                value.variant = Variant::Double(to_double(&s).0);
            }
            PERCENTAGE => {
                value.type_ = ValueType::Percentage;
                s.pop(); // strip off %
                value.variant = Variant::String(to_string(&s));
            }
            LENGTH => {
                value.type_ = ValueType::Length;
            }
            STRING => {
                if have_unary {
                    return false;
                }
                value.type_ = ValueType::String;
                s.pop();
                if !s.is_empty() {
                    s.remove(0);
                }
                value.variant = Variant::String(to_string(&s));
            }
            IDENT => {
                if have_unary {
                    return false;
                }
                value.type_ = ValueType::Identifier;
                let theid = find_value(&to_string(&s)) as i32;
                if theid != 0 {
                    value.type_ = ValueType::KnownIdentifier;
                    value.variant = Variant::Int(theid);
                }
            }
            _ => {
                if have_unary {
                    return false;
                }
                self.prev();
                if self.test_hex_color() {
                    let mut col = Color::default();
                    if !self.parse_hex_color(&mut col) {
                        return false;
                    }
                    value.type_ = ValueType::Color;
                    value.variant = Variant::Color(col);
                } else if self.test_function() {
                    let mut name = String::new();
                    let mut args = String::new();
                    if !self.parse_function(&mut name, &mut args) {
                        return false;
                    }
                    if name == "url" {
                        value.type_ = ValueType::Uri;
                        remove_optional_quotes(&mut args);
                        // A relative url is prefixed with sourcePath, which is empty unless the
                        // parser read a file (not ported).
                        value.variant = Variant::String(args);
                    } else {
                        value.type_ = ValueType::Function;
                        value.variant = Variant::StringList(vec![name, args]);
                    }
                } else {
                    return self.record_error();
                }
                return true;
            }
        }
        self.skip_space();
        true
    }

    /// Parser::parseFunction (qcssparser.cpp:3005-3022): the arguments are the lexems of every
    /// symbol up to the matching `)`, whitespace and comments included.
    pub fn parse_function(&mut self, name: &mut String, args: &mut String) -> bool {
        let mut n = self.lexem_u16();
        n.pop();
        *name = to_string(&n);
        // until(RPAREN) needs FUNCTION token at index-1 to work properly
        let mut start = self.index;
        self.skip_space();
        std::mem::swap(&mut start, &mut self.index);
        if !self.until(RPAREN, NONE) {
            return false;
        }
        let mut a: Vec<u16> = utf16(args);
        for i in start..self.index - 1 {
            a.extend(self.symbols[i as usize].lexem(&self.text));
        }
        *args = to_string(&a);
        self.skip_space();
        true
    }

    pub fn parse_hex_color(&mut self, col: &mut Color) -> bool {
        *col = Color::from_string(&self.lexem_u16());
        if !col.is_valid() {
            return false;
        }
        self.skip_space();
        true
    }

    pub fn test_and_parse_uri(&mut self, uri: &mut String) -> bool {
        let rewind = self.index;
        if !self.test_function() {
            return false;
        }

        let mut name = String::new();
        let mut args = String::new();
        if !self.parse_function(&mut name, &mut args) {
            self.index = rewind;
            return false;
        }
        if !eq_ci(&utf16(&name), &utf16("url")) {
            self.index = rewind;
            return false;
        }
        *uri = args;
        remove_optional_quotes(uri);
        true
    }

    pub fn test_simple_selector(&mut self) -> bool {
        self.test_element_name() || self.test(HASH) || self.test_class() || self.test_attrib() || self.test_pseudo()
    }

    /// Parser::next(TokenType): consumes a symbol whatever it is, and records an error unless
    /// it was `t`.
    pub fn next_is(&mut self, t: TokenType) -> bool {
        if self.has_next() && self.next() == t {
            return true;
        }
        self.record_error()
    }

    pub fn test(&mut self, t: TokenType) -> bool {
        if self.index < 0 || self.index as usize >= self.symbols.len() {
            return false;
        }
        if self.symbols[self.index as usize].token == t {
            self.index += 1;
            return true;
        }
        false
    }

    pub fn unquoted_lexem(&self) -> String {
        let mut s = self.lexem_u16();
        if self.lookup() == STRING {
            s.pop();
            if !s.is_empty() {
                s.remove(0);
            }
        }
        to_string(&s)
    }

    pub fn lexem_until(&mut self, t: TokenType) -> String {
        let mut l = Vec::new();
        while self.has_next() && self.next() != t {
            l.extend(self.symbol().lexem(&self.text));
        }
        to_string(&l)
    }

    /// Parser::until (qcssparser.cpp:3099-3137): skips to `target` (or `target2`) at nesting
    /// level 0, counting the bracket the previous symbol opened.
    pub fn until(&mut self, target: TokenType, target2: TokenType) -> bool {
        let mut brace_count = 0;
        let mut brack_count = 0;
        let mut paren_count = 0;
        if self.index != 0 {
            match self.symbols[(self.index - 1) as usize].token {
                LBRACE => brace_count += 1,
                LBRACKET => brack_count += 1,
                FUNCTION | LPAREN => paren_count += 1,
                _ => {}
            }
        }
        while (self.index as usize) < self.symbols.len() {
            let t = self.symbols[self.index as usize].token;
            self.index += 1;
            match t {
                LBRACE => brace_count += 1,
                RBRACE => brace_count -= 1,
                LBRACKET => brack_count += 1,
                RBRACKET => brack_count -= 1,
                FUNCTION | LPAREN => paren_count += 1,
                RPAREN => paren_count -= 1,
                _ => {}
            }
            if (t == target || (target2 != NONE && t == target2)) && brace_count <= 0 && brack_count <= 0 && paren_count <= 0 {
                return true;
            }

            if brace_count < 0 || brack_count < 0 || paren_count < 0 {
                self.index -= 1;
                break;
            }
        }
        false
    }

    pub fn test_token_and_ends_with(&mut self, t: TokenType, s: &str) -> bool {
        if !self.test(t) {
            return false;
        }
        if !ends_with_ci(&self.lexem_u16(), s) {
            self.prev();
            return false;
        }
        true
    }

    // The inline helpers of qcssparser_p.h:792-843.

    pub fn test_ruleset(&mut self) -> bool {
        self.test_selector()
    }
    pub fn test_selector(&mut self) -> bool {
        self.test_simple_selector()
    }
    pub fn parse_next_selector(&mut self, sel: &mut Selector) -> bool {
        if !self.test_selector() {
            return self.record_error();
        }
        self.parse_selector(sel)
    }
    pub fn parse_next_simple_selector(&mut self, basic_sel: &mut BasicSelector) -> bool {
        if !self.test_simple_selector() {
            return self.record_error();
        }
        self.parse_simple_selector(basic_sel)
    }
    pub fn test_element_name(&mut self) -> bool {
        self.test(IDENT) || self.test(STAR)
    }
    pub fn test_class(&mut self) -> bool {
        self.test(DOT)
    }
    pub fn test_attrib(&mut self) -> bool {
        self.test(LBRACKET)
    }
    pub fn test_pseudo(&mut self) -> bool {
        self.test(COLON)
    }
    pub fn test_medium(&mut self) -> bool {
        self.test(IDENT)
    }
    pub fn parse_next_medium(&mut self, media: &mut Vec<String>) -> bool {
        if !self.test_medium() {
            return self.record_error();
        }
        self.parse_medium(media)
    }
    pub fn test_pseudo_page(&mut self) -> bool {
        self.test(COLON)
    }
    pub fn test_import(&mut self) -> bool {
        self.test_token_and_ends_with(ATKEYWORD_SYM, "import")
    }
    pub fn test_media(&mut self) -> bool {
        self.test_token_and_ends_with(ATKEYWORD_SYM, "media")
    }
    pub fn test_page(&mut self) -> bool {
        self.test_token_and_ends_with(ATKEYWORD_SYM, "page")
    }
    pub fn test_animation(&mut self) -> bool {
        self.test_token_and_ends_with(ATKEYWORD_SYM, "keyframes")
    }
    pub fn test_combinator(&mut self) -> bool {
        self.test(PLUS) || self.test(GREATER) || self.test(TILDE) || self.test(S)
    }
    pub fn test_property(&mut self) -> bool {
        self.test(IDENT)
    }
    pub fn test_expr(&mut self) -> bool {
        self.test_term()
    }
    pub fn parse_next_expr(&mut self, values: &mut Vec<Value>) -> bool {
        if !self.test_expr() {
            return self.record_error();
        }
        self.parse_expr(values)
    }
    pub fn test_hex_color(&mut self) -> bool {
        self.test(HASH)
    }
    pub fn test_function(&mut self) -> bool {
        self.test(FUNCTION)
    }
    pub fn parse_next_function(&mut self, name: &mut String, args: &mut String) -> bool {
        if !self.test_function() {
            return self.record_error();
        }
        self.parse_function(name, args)
    }
    pub fn lookup_element_name(&self) -> bool {
        self.lookup() == IDENT || self.lookup() == STAR
    }
    pub fn skip_space(&mut self) {
        while self.test(S) {}
    }
    pub fn has_next(&self) -> bool {
        self.index >= 0 && (self.index as usize) < self.symbols.len()
    }
    pub fn next(&mut self) -> TokenType {
        let t = self.symbols[self.index as usize].token;
        self.index += 1;
        t
    }
    pub fn prev(&mut self) {
        self.index -= 1;
    }
    pub fn symbol(&self) -> Symbol {
        self.symbols[(self.index - 1) as usize]
    }
    pub fn lexem(&self) -> String {
        to_string(&self.lexem_u16())
    }
    pub fn lexem_u16(&self) -> Vec<u16> {
        self.symbol().lexem(&self.text)
    }
    /// The token before `index`, NONE past the end. Qt reads symbols.at(-1) when index is 0,
    /// which no reachable path does.
    pub fn lookup(&self) -> TokenType {
        if self.index >= 1 && ((self.index - 1) as usize) < self.symbols.len() {
            self.symbols[(self.index - 1) as usize].token
        } else {
            NONE
        }
    }
    pub fn record_error(&mut self) -> bool {
        self.error_index = self.index;
        false
    }
}

/// removeOptionalQuotes (qcssparser.cpp:2485-2491): drops the first character and the last
/// one when the string starts with a quote, whatever the last one is.
fn remove_optional_quotes(s: &mut String) {
    let mut u = utf16(s);
    if u.first() != Some(&(b'\'' as u16)) && u.first() != Some(&(b'"' as u16)) {
        return;
    }
    u.remove(0);
    u.pop();
    *s = to_string(&u);
}
