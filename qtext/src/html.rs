// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/gui/text/qtexthtmlparser.cpp and qtexthtmlparser_p.h: the HTML
// parser that QTextDocument::setHtml runs before QTextHtmlImporter (import.rs). It builds the
// same flat node list with parent and child indexes, element defaults (initializeProperties),
// attributes (applyAttributes) and the CSS cascade (css_glue.rs). Text is UTF-16, as in Qt.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Not ported: background images and foreground textures (they need the resource provider's
// pixmaps, and only paint), the Qt3 rich text mode beyond its flag.

use crate::format::{prop, Format, Value};
use crate::html_tables::{ENTITIES, WINDOWS_LATIN1_EXTENDED};
use crate::unicode::is_space;

/// QTextHTMLElements.
pub mod el {
    pub const UNKNOWN: i32 = -1;
    pub const QT: i32 = 0;
    pub const BODY: i32 = 1;
    pub const A: i32 = 2;
    pub const EM: i32 = 3;
    pub const I: i32 = 4;
    pub const BIG: i32 = 5;
    pub const SMALL: i32 = 6;
    pub const STRONG: i32 = 7;
    pub const B: i32 = 8;
    pub const CITE: i32 = 9;
    pub const ADDRESS: i32 = 10;
    pub const VAR: i32 = 11;
    pub const DFN: i32 = 12;
    pub const H1: i32 = 13;
    pub const H2: i32 = 14;
    pub const H3: i32 = 15;
    pub const H4: i32 = 16;
    pub const H5: i32 = 17;
    pub const H6: i32 = 18;
    pub const P: i32 = 19;
    pub const CENTER: i32 = 20;
    pub const FONT: i32 = 21;
    pub const UL: i32 = 22;
    pub const OL: i32 = 23;
    pub const LI: i32 = 24;
    pub const CODE: i32 = 25;
    pub const TT: i32 = 26;
    pub const KBD: i32 = 27;
    pub const SAMP: i32 = 28;
    pub const IMG: i32 = 29;
    pub const BR: i32 = 30;
    pub const HR: i32 = 31;
    pub const SUB: i32 = 32;
    pub const SUP: i32 = 33;
    pub const PRE: i32 = 34;
    pub const BLOCKQUOTE: i32 = 35;
    pub const HEAD: i32 = 36;
    pub const DIV: i32 = 37;
    pub const SPAN: i32 = 38;
    pub const DL: i32 = 39;
    pub const DT: i32 = 40;
    pub const DD: i32 = 41;
    pub const U: i32 = 42;
    pub const S: i32 = 43;
    pub const NOBR: i32 = 44;
    pub const TABLE: i32 = 45;
    pub const TR: i32 = 46;
    pub const TD: i32 = 47;
    pub const TH: i32 = 48;
    pub const THEAD: i32 = 49;
    pub const TBODY: i32 = 50;
    pub const TFOOT: i32 = 51;
    pub const CAPTION: i32 = 52;
    pub const HTML: i32 = 53;
    pub const STYLE: i32 = 54;
    pub const TITLE: i32 = 55;
    pub const META: i32 = 56;
    pub const LINK: i32 = 57;
    pub const SCRIPT: i32 = 58;
}

/// QTextHtmlElement::DisplayMode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    Table,
    None,
}

/// elements[] (qtexthtmlparser.cpp:355-415), sorted by name for the binary search.
static ELEMENTS: [(&str, i32, Display); 59] = [
    ("a", el::A, Display::Inline),
    ("address", el::ADDRESS, Display::Inline),
    ("b", el::B, Display::Inline),
    ("big", el::BIG, Display::Inline),
    ("blockquote", el::BLOCKQUOTE, Display::Block),
    ("body", el::BODY, Display::Block),
    ("br", el::BR, Display::Inline),
    ("caption", el::CAPTION, Display::Block),
    ("center", el::CENTER, Display::Block),
    ("cite", el::CITE, Display::Inline),
    ("code", el::CODE, Display::Inline),
    ("dd", el::DD, Display::Block),
    ("dfn", el::DFN, Display::Inline),
    ("div", el::DIV, Display::Block),
    ("dl", el::DL, Display::Block),
    ("dt", el::DT, Display::Block),
    ("em", el::EM, Display::Inline),
    ("font", el::FONT, Display::Inline),
    ("h1", el::H1, Display::Block),
    ("h2", el::H2, Display::Block),
    ("h3", el::H3, Display::Block),
    ("h4", el::H4, Display::Block),
    ("h5", el::H5, Display::Block),
    ("h6", el::H6, Display::Block),
    ("head", el::HEAD, Display::None),
    ("hr", el::HR, Display::Block),
    ("html", el::HTML, Display::Inline),
    ("i", el::I, Display::Inline),
    ("img", el::IMG, Display::Inline),
    ("kbd", el::KBD, Display::Inline),
    ("li", el::LI, Display::Block),
    ("link", el::LINK, Display::None),
    ("meta", el::META, Display::None),
    ("nobr", el::NOBR, Display::Inline),
    ("ol", el::OL, Display::Block),
    ("p", el::P, Display::Block),
    ("pre", el::PRE, Display::Block),
    ("qt", el::BODY, Display::Block), // deliberate mapping
    ("s", el::S, Display::Inline),
    ("samp", el::SAMP, Display::Inline),
    ("script", el::SCRIPT, Display::None),
    ("small", el::SMALL, Display::Inline),
    ("span", el::SPAN, Display::Inline),
    ("strong", el::STRONG, Display::Inline),
    ("style", el::STYLE, Display::None),
    ("sub", el::SUB, Display::Inline),
    ("sup", el::SUP, Display::Inline),
    ("table", el::TABLE, Display::Table),
    ("tbody", el::TBODY, Display::Table),
    ("td", el::TD, Display::Block),
    ("tfoot", el::TFOOT, Display::Table),
    ("th", el::TH, Display::Block),
    ("thead", el::THEAD, Display::Table),
    ("title", el::TITLE, Display::None),
    ("tr", el::TR, Display::Table),
    ("tt", el::TT, Display::Inline),
    ("u", el::U, Display::Inline),
    ("ul", el::UL, Display::Block),
    ("var", el::VAR, Display::Inline),
];

/// lookupElementHelper: an ordinal binary search, as Qt's std::lower_bound on Latin-1 names.
fn lookup_element(tag: &[u16]) -> Option<(i32, Display)> {
    let key: Vec<u16> = tag.to_vec();
    ELEMENTS
        .binary_search_by(|(name, _, _)| name.encode_utf16().cmp(key.iter().copied()))
        .ok()
        .map(|i| (ELEMENTS[i].1, ELEMENTS[i].2))
}

/// QTextHtmlParserNode::WhiteSpaceMode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Pre,
    NoWrap,
    PreWrap,
    PreLine,
    Undefined,
}

/// QTextListFormat::Style.
pub mod list_style {
    pub const DISC: i32 = -1;
    pub const CIRCLE: i32 = -2;
    pub const SQUARE: i32 = -3;
    pub const DECIMAL: i32 = -4;
    pub const LOWER_ALPHA: i32 = -5;
    pub const UPPER_ALPHA: i32 = -6;
    pub const LOWER_ROMAN: i32 = -7;
    pub const UPPER_ROMAN: i32 = -8;
    pub const UNDEFINED: i32 = 0;
}

/// QTextFrameFormat::Position.
pub mod float {
    pub const IN_FLOW: i32 = 0;
    pub const FLOAT_LEFT: i32 = 1;
    pub const FLOAT_RIGHT: i32 = 2;
}

pub const MARGIN_TOP: usize = 0;
pub const MARGIN_RIGHT: usize = 1;
pub const MARGIN_BOTTOM: usize = 2;
pub const MARGIN_LEFT: usize = 3;

/// QTextHtmlParserNode.
#[derive(Clone, Debug)]
pub struct Node {
    pub tag: String,
    pub text: Vec<u16>,
    /// key, value, key, value...
    pub attributes: Vec<String>,
    pub parent: usize,
    pub children: Vec<usize>,
    pub id: i32,
    pub char_format: Format,
    pub block_format: Format,
    pub css_float: i32,
    pub has_own_list_style: bool,
    pub has_own_line_height_type: bool,
    pub has_line_height_multiplier: bool,
    pub has_css_list_indent: bool,
    pub is_empty_paragraph: bool,
    pub is_text_frame: bool,
    pub is_root_frame: bool,
    pub display: Display,
    pub has_href: bool,
    pub list_style: i32,
    pub list_start: i32,
    pub text_list_number_prefix: Option<String>,
    pub text_list_number_suffix: Option<String>,
    pub image_name: String,
    pub image_alt: String,
    pub image_width: f64,
    pub image_height: f64,
    /// QTextLength (type, value).
    pub width: (i32, f64),
    pub height: (i32, f64),
    pub table_border: f64,
    /// QTextHtmlParserNode::borderBrush's colour (Qt::darkGray by default).
    pub border_brush: crate::css::Color,
    pub table_cell_row_span: i32,
    pub table_cell_col_span: i32,
    pub table_cell_spacing: f64,
    pub table_cell_padding: f64,
    pub border_collapse: bool,
    /// QTextFrameFormat::BorderStyle of a table (BorderStyle_Outset by default).
    pub border_style: i32,
    /// A td or th's CSS borders by QCss::Edge (top, right, bottom, left): width, frame border
    /// style, and whether the brush is not Qt::NoBrush.
    pub table_cell_border: [f64; 4],
    pub table_cell_border_style: [i32; 4],
    /// Each edge's border brush, when it has a style: its QRgb, or None for a colour spec whose
    /// rgba() is not ported.
    pub table_cell_border_brush: [Option<Option<u32>>; 4],
    pub user_state: i32,
    pub css_list_indent: i32,
    pub wsm: WhiteSpace,
    pub margin: [i32; 4],
    pub padding: [i32; 4],
}

impl Default for Node {
    fn default() -> Node {
        Node {
            tag: String::new(),
            text: Vec::new(),
            attributes: Vec::new(),
            parent: 0,
            children: Vec::new(),
            id: el::UNKNOWN,
            char_format: Format::char(),
            block_format: Format::block(),
            css_float: float::IN_FLOW,
            has_own_list_style: false,
            has_own_line_height_type: false,
            has_line_height_multiplier: false,
            has_css_list_indent: false,
            is_empty_paragraph: false,
            is_text_frame: false,
            is_root_frame: false,
            display: Display::Inline,
            has_href: false,
            list_style: list_style::UNDEFINED,
            list_start: 1,
            text_list_number_prefix: None,
            text_list_number_suffix: None,
            image_name: String::new(),
            image_alt: String::new(),
            image_width: -1.0,
            image_height: -1.0,
            width: (0, 0.0),
            height: (0, 0.0),
            table_border: 0.0,
            border_brush: crate::css::Color::from_rgb(128, 128, 128, 255),
            table_cell_row_span: 1,
            table_cell_col_span: 1,
            table_cell_spacing: 2.0,
            table_cell_padding: 0.0,
            border_collapse: false,
            border_style: 10,
            table_cell_border: [0.0; 4],
            table_cell_border_style: [0; 4],
            table_cell_border_brush: [None; 4],
            user_state: -1,
            css_list_indent: 0,
            wsm: WhiteSpace::Undefined,
            margin: [0; 4],
            padding: [0; 4],
        }
    }
}

impl Node {
    pub fn is_list_start(&self) -> bool {
        self.id == el::OL || self.id == el::UL
    }
    pub fn is_table_cell(&self) -> bool {
        self.id == el::TD || self.id == el::TH
    }
    pub fn is_block(&self) -> bool {
        self.display == Display::Block
    }
    fn is_not_self_nesting(&self) -> bool {
        self.id == el::P || self.id == el::LI
    }
    fn allowed_in_context(&self, parent_id: i32) -> bool {
        match self.id {
            el::DD | el::DT => parent_id == el::DL,
            el::TR => parent_id == el::TABLE || parent_id == el::THEAD || parent_id == el::TBODY || parent_id == el::TFOOT,
            el::TH | el::TD => parent_id == el::TR,
            el::THEAD | el::TBODY | el::TFOOT => parent_id == el::TABLE,
            el::CAPTION => parent_id == el::TABLE,
            el::BODY => parent_id != el::HEAD,
            _ => true,
        }
    }
    pub fn may_not_have_children(&self) -> bool {
        self.id == el::IMG || self.id == el::HR || self.id == el::BR || self.id == el::META
    }

    /// hasOnlyWhitespace.
    pub fn has_only_whitespace(&self) -> bool {
        self.text.iter().all(|&c| is_space(c as u32) && c != 0x2028)
    }

    /// The value of an attribute, as findAttribute does it (keys at even indexes).
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.chunks(2).find(|kv| kv.len() == 2 && kv[0] == name).map(|kv| kv[1].as_str())
    }
}

/// QString::simplified().isEmpty(): every UTF-16 unit is a QChar::isSpace.
pub fn simplified_is_empty(text: &[u16]) -> bool {
    text.iter().all(|&c| is_space(c as u32))
}

/// Loads `<link>` and `@import` style sheets: QTextDocument::resource(StyleSheetResource, url),
/// which the app overrides to serve its preprocessed CSS (epub.md 3.4).
pub trait Resources {
    fn style_sheet(&self, url: &str) -> Option<String>;
}

pub struct NoResources;
impl Resources for NoResources {
    fn style_sheet(&self, _url: &str) -> Option<String> {
        None
    }
}

/// QTextHtmlParser.
pub struct Parser<'r> {
    pub nodes: Vec<Node>,
    txt: Vec<u16>,
    pos: usize,
    pub text_edit_mode: bool,
    pub css: crate::css_glue::CssState,
    pub resources: &'r dyn Resources,
}

fn is_sp(c: u16) -> bool {
    is_space(c as u32)
}

/// QString::toLower for the ASCII tag and attribute names HTML uses; other letters through
/// Rust's lowercase mapping (APPROX for the few that Qt's tables map differently).
pub fn to_lower(s: &[u16]) -> String {
    String::from_utf16_lossy(s).to_lowercase()
}

impl<'r> Parser<'r> {
    pub fn new(resources: &'r dyn Resources, css: crate::css_glue::CssState) -> Parser<'r> {
        Parser { nodes: vec![], txt: vec![], pos: 0, text_edit_mode: false, css, resources }
    }

    pub fn at(&self, i: usize) -> &Node {
        &self.nodes[i]
    }
    pub fn count(&self) -> usize {
        self.nodes.len()
    }
    pub fn last(&self) -> usize {
        self.nodes.len() - 1
    }

    /// parse(text, resourceProvider).
    pub fn parse(&mut self, text: &[u16]) {
        self.nodes.clear();
        self.nodes.push(Node::default());
        self.txt = text.to_vec();
        self.pos = 0;
        self.text_edit_mode = false;
        self.parse_loop();
    }

    pub fn depth(&self, mut i: usize) -> i32 {
        let mut d = 0;
        while i != 0 {
            i = self.at(i).parent;
            d += 1;
        }
        d
    }

    pub fn margin(&self, mut i: usize, mar: usize) -> i32 {
        let mut m = 0;
        if mar == MARGIN_LEFT || mar == MARGIN_RIGHT {
            while i != 0 {
                let node = self.at(i);
                if !node.is_block() && node.id != el::TABLE {
                    break;
                }
                if node.is_table_cell() {
                    break;
                }
                m += node.margin[mar];
                i = node.parent;
            }
        }
        m
    }
    pub fn top_margin(&self, i: usize) -> i32 {
        if i == 0 { 0 } else { self.at(i).margin[MARGIN_TOP] }
    }
    pub fn bottom_margin(&self, i: usize) -> i32 {
        if i == 0 { 0 } else { self.at(i).margin[MARGIN_BOTTOM] }
    }
    pub fn left_margin(&self, i: usize) -> i32 {
        self.margin(i, MARGIN_LEFT)
    }
    pub fn right_margin(&self, i: usize) -> i32 {
        self.margin(i, MARGIN_RIGHT)
    }

    fn len(&self) -> usize {
        self.txt.len()
    }
    fn has_prefix(&self, c: u16, lookahead: usize) -> bool {
        self.pos + lookahead < self.len() && self.txt[self.pos + lookahead] == c
    }

    fn eat_space(&mut self) {
        while self.pos < self.len() && is_sp(self.txt[self.pos]) && self.txt[self.pos] != 0x2029 {
            self.pos += 1;
        }
    }

    /// newNode(parent).
    fn new_node(&mut self, parent: usize) -> usize {
        let last = self.last();
        let reuse = if self.nodes.len() == 1 {
            false
        } else if self.nodes[last].tag.is_empty() {
            if self.nodes[last].text.is_empty() {
                true
            } else if self.nodes[last].text.len() == 1 && is_sp(self.nodes[last].text[0]) {
                let mut last_sibling = self.count() - 2;
                while last_sibling != 0
                    && self.at(last_sibling).parent != self.nodes[last].parent
                    && self.at(last_sibling).display == Display::Inline
                {
                    last_sibling = self.at(last_sibling).parent;
                }
                self.at(last_sibling).display != Display::Inline
            } else {
                false
            }
        } else {
            false
        };
        if reuse {
            let n = &mut self.nodes[last];
            n.tag.clear();
            n.text.clear();
            n.id = el::UNKNOWN;
        } else {
            self.nodes.push(Node::default());
        }
        let l = self.last();
        self.nodes[l].parent = parent;
        l
    }

    fn parse_loop(&mut self) {
        while self.pos < self.len() {
            let c = self.txt[self.pos];
            self.pos += 1;
            if c == b'<' as u16 {
                self.parse_tag();
            } else if c == b'&' as u16 {
                let e = self.parse_entity();
                let l = self.last();
                self.nodes[l].text.extend(e);
            } else {
                let l = self.last();
                self.nodes[l].text.push(c);
            }
        }
    }

    /// parseTag, after "<".
    fn parse_tag(&mut self) {
        self.eat_space();
        if self.has_prefix(b'!' as u16, 0) {
            self.parse_exclamation_tag();
            let wsm = self.nodes[self.last()].wsm;
            if wsm != WhiteSpace::Pre && wsm != WhiteSpace::PreWrap && !self.text_edit_mode {
                self.eat_space();
            }
            return;
        }
        if self.has_prefix(b'/' as u16, 0) {
            if self.nodes[self.last()].id == el::STYLE {
                let text = String::from_utf16_lossy(&self.nodes[self.last()].text);
                crate::css_glue::add_inline_style_sheet(self, &text);
            }
            self.parse_close_tag();
            return;
        }
        let mut p = self.last();
        while p != 0 && self.at(p).tag.is_empty() {
            p = self.at(p).parent;
        }
        let n = self.new_node(p);
        let word = self.parse_word();
        self.nodes[n].tag = to_lower(&word);
        let tag16: Vec<u16> = self.nodes[n].tag.encode_utf16().collect();
        match lookup_element(&tag16) {
            Some((id, display)) => {
                self.nodes[n].id = id;
                self.nodes[n].display = display;
            }
            None => self.nodes[n].id = el::UNKNOWN,
        }
        self.nodes[n].attributes.clear();
        if self.pos < self.len() && is_sp(self.txt[self.pos]) {
            self.nodes[n].attributes = self.parse_attributes();
        }
        let n = self.resolve_parent();
        self.resolve_node();
        let decls = crate::css_glue::declarations_for_node(self, n);
        crate::css_glue::apply_css_declarations(self, n, &decls);
        let attrs = self.nodes[n].attributes.clone();
        self.apply_attributes(&attrs);

        let mut tag_closed = false;
        while self.pos < self.len() && self.txt[self.pos] != b'>' as u16 {
            if self.txt[self.pos] == b'/' as u16 {
                tag_closed = true;
            }
            self.pos += 1;
        }
        self.pos += 1;

        let node = &self.nodes[n];
        if (node.wsm == WhiteSpace::Pre || node.wsm == WhiteSpace::PreWrap || node.wsm == WhiteSpace::PreLine) && node.is_block() {
            if self.pos + 1 < self.len() && self.txt[self.pos] == b'\n' as u16 {
                self.pos += 1;
            }
        }
        if self.nodes[n].may_not_have_children() || tag_closed {
            let parent = self.nodes[n].parent;
            self.new_node(parent);
            self.resolve_node();
        }
    }

    /// parseCloseTag, at "/".
    fn parse_close_tag(&mut self) {
        self.pos += 1;
        let word = self.parse_word();
        let tag = to_lower(&word).trim().to_string();
        while self.pos < self.len() {
            let c = self.txt[self.pos];
            self.pos += 1;
            if c == b'>' as u16 {
                break;
            }
        }
        let mut p = self.last();
        if p > 0 && self.at(p - 1).tag == tag && self.at(p - 1).may_not_have_children() {
            p -= 1;
        }
        while p != 0 && self.at(p).tag != tag {
            p = self.at(p).parent;
        }
        if p == 0 {
            return;
        }
        let pn = self.at(p);
        if (pn.wsm == WhiteSpace::Pre || pn.wsm == WhiteSpace::PreWrap || pn.wsm == WhiteSpace::PreLine) && pn.is_block() {
            let l = self.last();
            if self.nodes[l].text.last() == Some(&(b'\n' as u16)) {
                self.nodes[l].text.pop();
            }
        }
        let parent = self.at(p).parent;
        self.new_node(parent);
        self.resolve_node();
    }

    fn parse_exclamation_tag(&mut self) {
        self.pos += 1;
        if self.has_prefix(b'-' as u16, 0) && self.has_prefix(b'-' as u16, 1) {
            self.pos += 2;
            let end = find(&self.txt, &[b'-' as u16, b'-' as u16, b'>' as u16], self.pos);
            self.pos = end.map_or(self.len(), |e| e + 3);
        } else {
            while self.pos < self.len() {
                let c = self.txt[self.pos];
                self.pos += 1;
                if c == b'>' as u16 {
                    break;
                }
            }
        }
    }

    /// parseEntity after "&": the replacement text, or "&" with the position restored.
    fn parse_entity(&mut self) -> Vec<u16> {
        let recover = self.pos;
        let mut entity_len = 0;
        let mut ok = true;
        while self.pos < self.len() {
            let c = self.txt[self.pos];
            self.pos += 1;
            if is_sp(c) || self.pos - recover > 9 {
                ok = false;
                break;
            }
            if c == b';' as u16 {
                break;
            }
            entity_len += 1;
        }
        if ok && entity_len > 0 {
            let entity = self.txt[recover..recover + entity_len].to_vec();
            if let Some(s) = parse_entity_name(&entity) {
                return s;
            }
        }
        self.pos = recover;
        vec![b'&' as u16]
    }

    /// parseWord: one word, possibly quoted.
    fn parse_word(&mut self) -> Vec<u16> {
        let mut word = Vec::new();
        if self.has_prefix(b'"' as u16, 0) {
            self.pos += 1;
            while self.pos < self.len() {
                let c = self.txt[self.pos];
                self.pos += 1;
                if c == b'"' as u16 {
                    break;
                } else if c == b'&' as u16 {
                    word.extend(self.parse_entity());
                } else {
                    word.push(c);
                }
            }
        } else if self.has_prefix(b'\'' as u16, 0) {
            self.pos += 1;
            while self.pos < self.len() {
                let c = self.txt[self.pos];
                self.pos += 1;
                if c == b'\'' as u16 && (self.txt.len() > 1 && self.txt[self.pos - 2] != b'\\' as u16) {
                    break;
                } else {
                    word.push(c);
                }
            }
        } else {
            while self.pos < self.len() {
                let c = self.txt[self.pos];
                self.pos += 1;
                if c == b'>' as u16
                    || (c == b'/' as u16 && self.has_prefix(b'>' as u16, 0))
                    || c == b'<' as u16
                    || c == b'=' as u16
                    || is_sp(c)
                {
                    self.pos -= 1;
                    break;
                }
                if c == b'&' as u16 {
                    word.extend(self.parse_entity());
                } else {
                    word.push(c);
                }
            }
        }
        word
    }

    /// resolveParent: returns the index of the new node, which is always the last.
    fn resolve_parent(&mut self) -> usize {
        let mut p = self.nodes[self.last()].parent;
        let id = self.nodes[self.last()].id;
        if id == el::TD {
            let mut n = p;
            while n != 0 && self.at(n).id != el::TR {
                n = self.at(n).parent;
            }
            if n == 0 {
                let last = self.nodes.pop().expect("node");
                let len = self.nodes.len();
                let table = Node { parent: p, id: el::TABLE, tag: "table".into(), children: vec![len + 1], ..Default::default() };
                let row = Node { parent: len, id: el::TR, tag: "tr".into(), ..Default::default() };
                self.nodes.push(table);
                self.nodes.push(row);
                self.nodes.push(last);
                p = self.nodes.len() - 2;
            }
        }
        if self.nodes[self.last()].id == el::TR {
            let mut n = p;
            while n != 0 && self.at(n).id != el::TABLE {
                n = self.at(n).parent;
            }
            if n == 0 {
                let last = self.nodes.pop().expect("node");
                let table = Node { parent: p, id: el::TABLE, tag: "table".into(), ..Default::default() };
                self.nodes.push(table);
                self.nodes.push(last);
                p = self.nodes.len() - 2;
            }
        }
        let node = self.last();
        if self.nodes[node].id == el::P {
            while p != 0 && !self.at(p).is_block() {
                p = self.at(p).parent;
            }
            if p == 0 || self.at(p).id != el::P {
                p = self.nodes[node].parent;
            }
        }
        if self.nodes[node].id == self.at(p).id && self.nodes[node].is_not_self_nesting() {
            p = self.at(p).parent;
        }
        while (p != 0 && !self.nodes[node].allowed_in_context(self.at(p).id)) || self.at(p).may_not_have_children() {
            p = self.at(p).parent;
        }
        self.nodes[node].parent = p;
        self.nodes[p].children.push(node);
        node
    }

    fn resolve_node(&mut self) {
        let n = self.last();
        let parent = self.nodes[n].parent;
        self.initialize_properties(n, parent);
    }

    fn is_nested_list(&self, n: usize) -> bool {
        if !self.at(n).is_list_start() {
            return false;
        }
        let mut p = self.at(n).parent;
        while p != 0 {
            if self.at(p).is_list_start() {
                return true;
            }
            p = self.at(p).parent;
        }
        false
    }

    /// initializeProperties.
    fn initialize_properties(&mut self, n: usize, parent: usize) {
        let par = self.nodes[parent].clone();
        let nested = self.is_nested_list(n);
        let node = &mut self.nodes[n];
        node.char_format = par.char_format.clone();
        if node.id == el::HTML {
            node.block_format.set_int(prop::LAYOUT_DIRECTION, 0);
        } else if par.block_format.has(prop::LAYOUT_DIRECTION) {
            node.block_format.set_int(prop::LAYOUT_DIRECTION, par.block_format.int(prop::LAYOUT_DIRECTION));
        }
        if par.display == Display::None {
            node.display = Display::None;
        }
        if par.id != el::TABLE || node.id == el::CAPTION {
            if par.block_format.has(prop::BLOCK_ALIGNMENT) {
                node.block_format.set_int(prop::BLOCK_ALIGNMENT, par.block_format.int(prop::BLOCK_ALIGNMENT));
            } else {
                node.block_format.clear(prop::BLOCK_ALIGNMENT);
            }
        }
        if (par.id != el::TR || !node.is_table_cell())
            && (node.display != Display::Inline || par.display != Display::Inline)
            && (par.id == el::BODY || node.display != Display::Block || par.display != Display::Block)
        {
            node.char_format.clear(prop::BACKGROUND_BRUSH);
        }
        node.list_style = par.list_style;
        node.char_format.clear(prop::ANCHOR_NAME);
        node.wsm = par.wsm;
        node.margin = [0; 4];
        node.css_float = float::IN_FLOW;
        node.padding = [-1; 4];
        let m = &mut node.margin;
        match node.id {
            el::A => {
                let has_href = node.attributes.chunks(2).any(|kv| kv.len() == 2 && kv[0].eq_ignore_ascii_case("href") && !kv[1].is_empty());
                if has_href {
                    node.has_href = true;
                }
                node.char_format.set_bool(prop::IS_ANCHOR, true);
            }
            el::BIG => node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, 1),
            el::SMALL => node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, -1),
            el::H1 => {
                node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, 3);
                (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (18, 12);
            }
            el::H2 => {
                node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, 2);
                (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (16, 12);
            }
            el::H3 => {
                node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, 1);
                (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (14, 12);
            }
            el::H4 => {
                node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, 0);
                (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (12, 12);
            }
            el::H5 => {
                node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, -1);
                (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (12, 4);
            }
            el::P => (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (12, 12),
            el::UL | el::OL => {
                if !nested {
                    (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (12, 12);
                }
            }
            el::BR => node.text = vec![0x2028],
            el::PRE => (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (12, 12),
            el::BLOCKQUOTE => {
                (m[MARGIN_TOP], m[MARGIN_BOTTOM], m[MARGIN_LEFT], m[MARGIN_RIGHT]) = (12, 12, 40, 40);
                node.block_format.set_int(prop::BLOCK_QUOTE_LEVEL, 1);
            }
            el::DL => (m[MARGIN_TOP], m[MARGIN_BOTTOM]) = (8, 8),
            el::DD => m[MARGIN_LEFT] = 30,
            _ => {}
        }
    }

    /// parseAttributes: key, value pairs; a key without "=" gets "1".
    fn parse_attributes(&mut self) -> Vec<String> {
        let mut attrs = Vec::new();
        while self.pos < self.len() {
            self.eat_space();
            if self.has_prefix(b'>' as u16, 0) || self.has_prefix(b'/' as u16, 0) {
                break;
            }
            let key = to_lower(&self.parse_word());
            let mut value = "1".to_string();
            if key.is_empty() {
                break;
            }
            self.eat_space();
            if self.has_prefix(b'=' as u16, 0) {
                self.pos += 1;
                self.eat_space();
                value = String::from_utf16_lossy(&self.parse_word());
            }
            if value.is_empty() {
                continue;
            }
            attrs.push(key);
            attrs.push(value);
        }
        attrs
    }

    /// applyAttributes, on the last node.
    fn apply_attributes(&mut self, attributes: &[String]) {
        let mut seen_qt3_richtext = false;
        let mut link_href = String::new();
        let mut link_type = String::new();
        if attributes.len() % 2 == 1 {
            return;
        }
        let n = self.last();
        for kv in attributes.chunks(2) {
            let key = kv[0].as_str();
            let mut value = kv[1].clone();
            let node = &mut self.nodes[n];
            match node.id {
                el::FONT => {
                    if key == "size" && !value.is_empty() {
                        let mut v = qt_to_int(&value).unwrap_or(0);
                        if !value.starts_with('+') && !value.starts_with('-') {
                            v -= 3;
                        }
                        node.char_format.set_int(prop::FONT_SIZE_ADJUSTMENT, v);
                    } else if key == "face" {
                        let families: Vec<String> = if value.contains(',') {
                            value.split(',').map(|f| f.trim().to_string()).collect()
                        } else {
                            vec![value.clone()]
                        };
                        node.char_format.set(prop::FONT_FAMILIES, Value::StrList(families));
                    } else if key == "color" {
                        node.char_format.set(prop::FOREGROUND_BRUSH, crate::css_glue::color_brush_from_string(&value));
                    }
                }
                el::OL | el::UL => {
                    if key == "type" {
                        node.has_own_list_style = true;
                        node.list_style = match value.as_str() {
                            "1" => list_style::DECIMAL,
                            "a" => list_style::LOWER_ALPHA,
                            "A" => list_style::UPPER_ALPHA,
                            "i" => list_style::LOWER_ROMAN,
                            "I" => list_style::UPPER_ROMAN,
                            _ => match value.to_lowercase().as_str() {
                                "square" => list_style::SQUARE,
                                "disc" => list_style::DISC,
                                "circle" => list_style::CIRCLE,
                                "none" => list_style::UNDEFINED,
                                _ => node.list_style,
                            },
                        };
                    } else if key == "start" {
                        if let Some(v) = qt_to_int(&value) {
                            node.list_start = v;
                        }
                    }
                }
                el::LI => {
                    if key == "class" {
                        if value == "unchecked" {
                            node.block_format.set_int(prop::BLOCK_MARKER, 1);
                        } else if value == "checked" {
                            node.block_format.set_int(prop::BLOCK_MARKER, 2);
                        }
                    }
                }
                el::A => {
                    if key == "href" {
                        node.char_format.set_str(prop::ANCHOR_HREF, &value);
                    } else if key == "name" {
                        node.char_format.set(prop::ANCHOR_NAME, Value::StrList(vec![value.clone()]));
                    }
                }
                el::IMG => {
                    if key == "src" || key == "source" {
                        node.image_name = value.clone();
                    } else if key == "width" {
                        node.image_width = -2.0;
                        if let Some(v) = qt_to_double(&value) {
                            node.image_width = v;
                        }
                    } else if key == "height" {
                        node.image_height = -2.0;
                        if let Some(v) = qt_to_double(&value) {
                            node.image_height = v;
                        }
                    } else if key == "alt" {
                        node.image_alt = value.clone();
                    } else if key == "title" {
                        node.text = value.encode_utf16().collect();
                    }
                }
                el::TR | el::BODY => {
                    if key == "bgcolor" {
                        node.char_format.set(prop::BACKGROUND_BRUSH, crate::css_glue::color_brush_from_string(&value));
                    }
                }
                el::TH | el::TD => {
                    if key == "width" {
                        set_width_attribute(&mut node.width, &value);
                    } else if key == "bgcolor" {
                        node.char_format.set(prop::BACKGROUND_BRUSH, crate::css_glue::color_brush_from_string(&value));
                    } else if key == "rowspan" {
                        if let Some(v) = qt_to_int(&value) {
                            node.table_cell_row_span = v.max(1);
                        }
                    } else if key == "colspan" {
                        if let Some(v) = qt_to_int(&value) {
                            node.table_cell_col_span = v.clamp(1, 20480);
                        }
                    }
                }
                el::TABLE => {
                    if key == "border" && node.table_border == 0.0 {
                        if let Some(v) = qt_to_double(&value) {
                            node.table_border = v;
                        }
                    } else if key == "bgcolor" {
                        node.char_format.set(prop::BACKGROUND_BRUSH, crate::css_glue::color_brush_from_string(&value));
                    } else if key == "bordercolor" {
                        let v: Vec<u16> = value.encode_utf16().collect();
                        node.border_brush = crate::css::Color::from_string(&v);
                    } else if key == "cellspacing" {
                        if let Some(v) = qt_to_double(&value) {
                            node.table_cell_spacing = v;
                        }
                    } else if key == "cellpadding" {
                        if let Some(v) = qt_to_double(&value) {
                            node.table_cell_padding = v;
                        }
                    } else if key == "width" {
                        set_width_attribute(&mut node.width, &value);
                    } else if key == "height" {
                        set_width_attribute(&mut node.height, &value);
                    }
                }
                el::META => {
                    if key == "name" && value == "qrichtext" {
                        seen_qt3_richtext = true;
                    }
                    if key == "content" && value == "1" && seen_qt3_richtext {
                        self.text_edit_mode = true;
                    }
                }
                el::HR => {
                    if key == "width" {
                        set_width_attribute(&mut node.width, &value);
                    }
                }
                el::LINK => {
                    if key == "href" {
                        link_href = value.clone();
                    } else if key == "type" {
                        link_type = value.clone();
                    }
                }
                el::PRE => {
                    if key == "class" && value.starts_with("language-") {
                        node.block_format.set_str(prop::BLOCK_CODE_LANGUAGE, &value[9..]);
                    }
                }
                _ => {}
            }

            if key == "style" {
                crate::css_glue::parse_style_attribute(self, n, &value);
            } else if key == "align" {
                value = value.to_lowercase();
                let node = &mut self.nodes[n];
                let mut alignment_set = true;
                match value.as_str() {
                    // Qt::AlignLeft | AlignAbsolute, AlignRight | AlignAbsolute, AlignHCenter,
                    // AlignJustify.
                    "left" => node.block_format.set_int(prop::BLOCK_ALIGNMENT, 0x1 | 0x10),
                    "right" => node.block_format.set_int(prop::BLOCK_ALIGNMENT, 0x2 | 0x10),
                    "center" => node.block_format.set_int(prop::BLOCK_ALIGNMENT, 0x4),
                    "justify" => node.block_format.set_int(prop::BLOCK_ALIGNMENT, 0x8),
                    _ => alignment_set = false,
                }
                if node.id == el::IMG {
                    if alignment_set {
                        let a = node.block_format.int(prop::BLOCK_ALIGNMENT);
                        if a & 0x1 != 0 {
                            node.css_float = float::FLOAT_LEFT;
                        } else if a & 0x2 != 0 {
                            node.css_float = float::FLOAT_RIGHT;
                        }
                    } else if value == "middle" {
                        node.char_format.set_int(prop::TEXT_VERTICAL_ALIGNMENT, 3);
                    } else if value == "top" {
                        node.char_format.set_int(prop::TEXT_VERTICAL_ALIGNMENT, 4);
                    }
                }
            } else if key == "valign" {
                value = value.to_lowercase();
                let node = &mut self.nodes[n];
                match value.as_str() {
                    "top" => node.char_format.set_int(prop::TEXT_VERTICAL_ALIGNMENT, 4),
                    "middle" => node.char_format.set_int(prop::TEXT_VERTICAL_ALIGNMENT, 3),
                    "bottom" => node.char_format.set_int(prop::TEXT_VERTICAL_ALIGNMENT, 5),
                    _ => {}
                }
            } else if key == "dir" {
                value = value.to_lowercase();
                let node = &mut self.nodes[n];
                if value == "ltr" {
                    node.block_format.set_int(prop::LAYOUT_DIRECTION, 0);
                } else if value == "rtl" {
                    node.block_format.set_int(prop::LAYOUT_DIRECTION, 1);
                }
            } else if key == "title" {
                self.nodes[n].char_format.set_str(prop::TEXT_TOOL_TIP, &value);
            } else if key == "id" {
                let node = &mut self.nodes[n];
                node.char_format.set_bool(prop::IS_ANCHOR, true);
                node.char_format.set(prop::ANCHOR_NAME, Value::StrList(vec![value.clone()]));
            }
        }
        if !link_href.is_empty() && link_type == "text/css" {
            crate::css_glue::import_style_sheet(self, &link_href);
        }
    }
}

/// QTextHtmlParser::parseEntity(QStringView): a named entity, or a decimal or hex numeric
/// reference (0x80-0x9f read as Windows-1252).
pub fn parse_entity_name(entity: &[u16]) -> Option<Vec<u16>> {
    if let Ok(i) = ENTITIES.binary_search_by(|(name, _)| name.encode_utf16().cmp(entity.iter().copied())) {
        return Some(vec![ENTITIES[i].1]);
    }
    if entity.len() > 1 && entity[0] == b'#' as u16 {
        let mut e = &entity[1..];
        let mut base = 10;
        if e[0] == b'x' as u16 || e[0] == b'X' as u16 {
            e = &e[1..];
            base = 16;
        }
        let s = String::from_utf16(e).ok()?;
        let mut uc = qt_to_uint(&s, base)?;
        if (0x80..0xa0).contains(&uc) {
            uc = WINDOWS_LATIN1_EXTENDED[(uc - 0x80) as usize] as u32;
        }
        // QChar::fromUcs4: a surrogate pair above the BMP.
        return Some(if uc >= 0x10000 {
            let v = uc - 0x10000;
            vec![0xd800 + (v >> 10) as u16, 0xdc00 + (v & 0x3ff) as u16]
        } else {
            vec![uc as u16]
        });
    }
    None
}

fn find(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// QString::toInt in the C locale: optional surrounding whitespace, optional sign, digits.
pub fn qt_to_int(s: &str) -> Option<i32> {
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    let v: i64 = t.parse().ok()?;
    i32::try_from(v).ok()
}

/// QString::toUInt(base).
fn qt_to_uint(s: &str, base: u32) -> Option<u32> {
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    let t = t.strip_prefix('+').unwrap_or(t);
    let t = if base == 16 { t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t) } else { t };
    if t.is_empty() {
        return None;
    }
    u32::from_str_radix(t, base).ok()
}

/// QString::toDouble in the C locale.
pub fn qt_to_double(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() || t.eq_ignore_ascii_case("inf") || t.eq_ignore_ascii_case("nan") || t.contains('_') {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// setWidthAttribute.
fn set_width_attribute(width: &mut (i32, f64), value: &str) {
    if let Some(v) = qt_to_double(value) {
        *width = (1, v);
    } else {
        let t = value.trim();
        if let Some(num) = t.strip_suffix('%') {
            if let Some(v) = qt_to_double(num) {
                *width = (2, v);
            }
        }
    }
}
