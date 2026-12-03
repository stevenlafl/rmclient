// Port of Qt 6.10.3 QTextHtmlImporter (qtbase/src/gui/text/qtextdocumentfragment.cpp:432-1290)
// as QTextDocument::setHtml runs it (ImportToDocument), writing into a model of the piece table
// instead of a QTextCursor: a list of blocks, each with its block format, block char format and
// text fragments. Fragments with equal formats merge, as the piece table unites them; equality
// is Format's, which like Qt's is order sensitive.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Lists, tables, images and horizontal rules return Unsupported: layout doesn't handle them yet
// (docs/epub-port.md phases 2-4).

use crate::document::Block;
use crate::format::{prop, Format, Value};
use crate::html::{el, Display, Parser, Resources, WhiteSpace};
use crate::unicode::is_space;

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    List,
    Table,
    Image,
    HorizontalRule,
    /// A CSS construct the port doesn't model (css_glue).
    Css(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ws {
    Preserve,
    Remove,
    Collapse,
}

#[derive(PartialEq, Eq)]
enum Next {
    CurrentNode,
    NextNode,
    NextSibling,
}

/// One block of the piece table model.
#[derive(Clone, Debug)]
struct PBlock {
    format: Format,
    char_format: Format,
    text: Vec<u16>,
    /// (length, format), adjacent formats never equal.
    frags: Vec<(usize, Format)>,
}

/// The document setHtml leaves: blocks plus what the importer changes elsewhere.
#[derive(Debug)]
pub struct Imported {
    pub blocks: Vec<Block>,
    pub title: Option<String>,
    /// The body's background, which the importer moves onto the root frame format.
    pub root_frame_background: Option<Value>,
}

struct Importer<'p, 'r> {
    p: &'p Parser<'r>,
    blocks: Vec<PBlock>,
    /// QTextCursorPrivate::currentCharFormat; nothing the supported subset does sets it.
    indent: i32,
    heading_level: i32,
    compress: Ws,
    wsm: WhiteSpace,
    has_block: bool,
    force_block_merging: bool,
    block_tag_closed: bool,
    named_anchors: Vec<String>,
    current: usize,
    title: Option<String>,
    root_frame_background: Option<Value>,
    /// The body's charFormat with its background cleared (processSpecialNodes const_casts it).
    node_char_formats: Vec<Option<Format>>,
}

/// QTextHtmlImporter's constructor plus import(): parse `html` and build the document.
pub fn set_html(html: &str, resources: &dyn Resources, css: crate::css_glue::CssState) -> Result<Imported, Unsupported> {
    let mut html: Vec<u16> = html.encode_utf16().collect();
    let start_marker: Vec<u16> = "<!--StartFragment-->".encode_utf16().collect();
    if let Some(start) = index_of(&html, &start_marker) {
        let qt3: Vec<u16> = "<meta name=\"qrichtext\" content=\"1\" />".encode_utf16().collect();
        let has_qt3 = index_of(&html, &qt3).is_some();
        let end_marker: Vec<u16> = "<!--EndFragment-->".encode_utf16().collect();
        let end = index_of(&html, &end_marker);
        html = match end {
            Some(e) if start < e => html[start..e].to_vec(),
            _ => html[start..].to_vec(),
        };
        if has_qt3 {
            let mut h = qt3;
            h.extend(html);
            html = h;
        }
    }
    let mut parser = Parser::new(resources, css);
    parser.parse(&html);
    if let Some(u) = parser.css.unsupported.take() {
        return Err(Unsupported::Css(u));
    }
    let mut imp = Importer {
        p: &parser,
        blocks: vec![PBlock { format: Format::block(), char_format: Format::char(), text: vec![], frags: vec![] }],
        indent: 0,
        heading_level: 0,
        compress: Ws::Preserve,
        wsm: WhiteSpace::Normal,
        has_block: true,
        force_block_merging: false,
        block_tag_closed: false,
        named_anchors: vec![],
        current: 0,
        title: None,
        root_frame_background: None,
        node_char_formats: vec![None; parser.count()],
    };
    imp.import()?;
    let blocks = imp
        .blocks
        .into_iter()
        .map(|b| {
            let mut ranges = Vec::new();
            let mut start = 0;
            for (len, f) in b.frags {
                ranges.push((start, len, f));
                start += len;
            }
            Block { text: b.text, format: b.format, char_format: b.char_format, ranges }
        })
        .collect();
    Ok(Imported { blocks, title: imp.title, root_frame_background: imp.root_frame_background })
}

fn index_of(hay: &[u16], needle: &[u16]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// QChar::isSpace for a code point.
fn is_space32(c: u32) -> bool {
    is_space(c)
}

impl<'p, 'r> Importer<'p, 'r> {
    fn node_char_format(&self, i: usize) -> &Format {
        self.node_char_formats[i].as_ref().unwrap_or(&self.p.at(i).char_format)
    }

    // ---- the QTextCursor operations the importer uses, at the end of the document ----

    fn last(&mut self) -> &mut PBlock {
        self.blocks.last_mut().expect("block")
    }
    fn cursor_block_format(&self) -> Format {
        self.blocks.last().expect("block").format.clone()
    }
    fn cursor_block_char_format(&self) -> Format {
        self.blocks.last().expect("block").char_format.clone()
    }
    /// QTextCursor::position at the end of the document.
    fn cursor_position(&self) -> usize {
        self.blocks.iter().map(|b| b.text.len() + 1).sum::<usize>() - 1
    }
    /// QTextDocument::characterAt(position() - 1).
    fn char_before_cursor(&self) -> u16 {
        let b = self.blocks.last().expect("block");
        match b.text.last() {
            Some(&c) => c,
            None => 0x2029,
        }
    }
    /// QTextCursor::charFormat with currentCharFormat unset: the format of the character
    /// before the cursor, or the block char format at the start of an empty block (the
    /// separator before it carries it).
    fn cursor_char_format(&self) -> Format {
        let b = self.blocks.last().expect("block");
        match b.frags.last() {
            Some((_, f)) => f.clone(),
            None => b.char_format.clone(),
        }
    }
    fn set_block_format(&mut self, f: Format) {
        self.last().format = f;
    }
    fn set_block_char_format(&mut self, mut f: Format) {
        f.clear(prop::OBJECT_INDEX);
        self.last().char_format = f;
    }
    fn insert_block(&mut self, format: Format, mut char_format: Format) {
        char_format.clear(prop::OBJECT_INDEX);
        self.blocks.push(PBlock { format, char_format, text: vec![], frags: vec![] });
    }
    fn append_fragment(&mut self, text: &[u16], format: &Format) {
        if text.is_empty() {
            return;
        }
        let b = self.last();
        b.text.extend_from_slice(text);
        match b.frags.last_mut() {
            Some((len, f)) if f == format => *len += text.len(),
            _ => b.frags.push((text.len(), format.clone())),
        }
    }
    /// QTextCursor::insertText(text, format).
    fn insert_text(&mut self, text: &[u16], format: &Format) {
        let mut format = format.clone();
        format.clear(prop::OBJECT_INDEX);
        if text.is_empty() {
            return;
        }
        let block_fmt = self.cursor_block_format();
        let mut block_start = 0;
        let mut i = 0;
        while i < text.len() {
            let block_end = i;
            let mut ch = text[i];
            if ch == b'\r' as u16 && i + 1 < text.len() && text[i + 1] == b'\n' as u16 {
                i += 1;
                ch = text[i];
            }
            // \n, ParagraphSeparator, QTextBeginningOfFrame, QTextEndOfFrame, \r.
            if ch == b'\n' as u16 || ch == 0x2029 || ch == 0xfdd0 || ch == 0xfdd1 || ch == b'\r' as u16 {
                if block_end > block_start {
                    self.append_fragment(&text[block_start..block_end], &format);
                }
                self.insert_block(block_fmt.clone(), format.clone());
                block_start = i + 1;
            }
            i += 1;
        }
        if block_start < text.len() {
            self.append_fragment(&text[block_start..], &format);
        }
    }

    // ---- QTextHtmlImporter ----

    fn import(&mut self) -> Result<(), Unsupported> {
        self.has_block = true;
        self.force_block_merging = false;
        self.compress = Ws::Remove;
        self.block_tag_closed = false;
        let mut idx = 0;
        while idx < self.p.count() {
            self.current = idx;
            let node = self.p.at(idx);
            self.wsm = if self.p.text_edit_mode { WhiteSpace::PreWrap } else { node.wsm };

            if idx > 0 && node.parent != idx - 1 {
                let last_closed = self.close_tag();
                self.block_tag_closed = self.block_tag_closed || last_closed;
                if self.block_tag_closed && !node.is_block() && node.id != el::UNKNOWN {
                    self.has_block = false;
                } else if self.block_tag_closed && self.has_block {
                    let mut block_format = node.block_format.clone();
                    block_format.set_int(prop::BLOCK_INDENT, self.indent);
                    let old = self.cursor_block_format();
                    if old.has(prop::PAGE_BREAK_POLICY) {
                        let mut page_break = old.page_break_policy();
                        if page_break == crate::format::page_break::ALWAYS_AFTER {
                            page_break = crate::format::page_break::ALWAYS_BEFORE;
                        }
                        block_format.set_int(prop::PAGE_BREAK_POLICY, page_break);
                    }
                    self.set_block_format(block_format);
                }
            }

            if node.display == Display::None {
                if node.id == el::TITLE {
                    self.title = Some(String::from_utf16_lossy(&node.text));
                }
                idx += 1;
                continue;
            }

            if self.process_special_nodes()? == Next::NextNode {
                idx += 1;
                continue;
            }

            let node = self.p.at(idx);
            if self.block_tag_closed
                && !self.has_block
                && !node.is_block()
                && !node.text.is_empty()
                && !node.has_only_whitespace()
                && node.display == Display::Inline
            {
                let mut block = node.block_format.clone();
                block.set_int(prop::BLOCK_INDENT, self.indent);
                let cf = self.node_char_format(idx).clone();
                self.append_block(block, cf);
                self.block_tag_closed = false;
                self.has_block = true;
            }

            if node.is_block() {
                match self.process_block_node() {
                    Next::NextNode => {
                        idx += 1;
                        continue;
                    }
                    Next::NextSibling => {
                        idx += self.p.at(idx).children.len() + 1;
                        continue;
                    }
                    Next::CurrentNode => {}
                }
            }

            let cf = self.node_char_format(idx);
            if cf.bool(prop::IS_ANCHOR) {
                if let Some(Value::StrList(names)) = cf.get(prop::ANCHOR_NAME) {
                    if let Some(first) = names.first() {
                        self.named_anchors.push(first.clone());
                    }
                }
            }

            if self.append_node_text() {
                self.has_block = false;
            }
            idx += 1;
        }
        Ok(())
    }

    fn append_node_text(&mut self) -> bool {
        let initial = self.cursor_position();
        let mut format = self.node_char_format(self.current).clone();
        if self.wsm == WhiteSpace::Pre || self.wsm == WhiteSpace::PreWrap {
            self.compress = Ws::Preserve;
        }
        let text = self.p.at(self.current).text.clone();
        let text_edit = self.p.text_edit_mode;
        let mut to_insert: Vec<u16> = Vec::with_capacity(text.len());
        for ch in char::decode_utf16(text.iter().copied()) {
            // QStringIterator yields U+FFFD for a lone surrogate.
            let mut ch = ch.map(|c| c as u32).unwrap_or(0xfffd);
            if is_space32(ch) && ch != 0xa0 && ch != 0x2029 {
                if self.wsm == WhiteSpace::PreLine && (ch == b'\n' as u32 || ch == b'\r' as u32) {
                    self.compress = Ws::Preserve;
                }
                if self.compress == Ws::Collapse {
                    self.compress = Ws::Remove;
                } else if self.compress == Ws::Remove {
                    continue;
                }
                if self.wsm == WhiteSpace::Pre || text_edit {
                    if ch == b'\n' as u32 {
                        if text_edit {
                            continue;
                        }
                    } else if ch == b'\r' as u32 {
                        continue;
                    }
                } else if self.wsm != WhiteSpace::PreWrap {
                    self.compress = Ws::Remove;
                    if self.wsm == WhiteSpace::PreLine && (ch == b'\n' as u32 || ch == b'\r' as u32) {
                    } else if self.wsm == WhiteSpace::NoWrap {
                        ch = 0xa0;
                    } else {
                        ch = b' ' as u32;
                    }
                }
            } else {
                self.compress = Ws::Preserve;
            }

            if ch == b'\n' as u32 || ch == 0x2029 {
                if !to_insert.is_empty() {
                    if self.wsm == WhiteSpace::PreLine && to_insert.last() == Some(&(b' ' as u16)) {
                        to_insert.pop();
                    }
                    self.insert_text(&to_insert, &format);
                    to_insert.clear();
                }
                let fmt = self.cursor_block_format();
                if fmt.has(prop::BLOCK_BOTTOM_MARGIN) {
                    let mut tmp = fmt.clone();
                    tmp.clear(prop::BLOCK_BOTTOM_MARGIN);
                    self.set_block_format(tmp);
                }
                let mut fmt = fmt;
                fmt.clear(prop::BLOCK_TOP_MARGIN);
                let cf = self.cursor_char_format();
                self.append_block(fmt, cf);
            } else if !self.named_anchors.is_empty() {
                if !to_insert.is_empty() {
                    self.insert_text(&to_insert, &format);
                    to_insert.clear();
                }
                format.set_bool(prop::IS_ANCHOR, true);
                format.set(prop::ANCHOR_NAME, Value::StrList(std::mem::take(&mut self.named_anchors)));
                self.insert_text(&ucs4_to_utf16(ch), &format);
                format.clear(prop::IS_ANCHOR);
                format.clear(prop::ANCHOR_NAME);
            } else {
                to_insert.extend(ucs4_to_utf16(ch));
            }
        }
        if !to_insert.is_empty() {
            self.insert_text(&to_insert, &format);
        }
        self.cursor_position() != initial
    }

    fn process_special_nodes(&mut self) -> Result<Next, Unsupported> {
        let node = self.p.at(self.current);
        match node.id {
            el::BODY => {
                if let Some(bg) = node.char_format.get(prop::BACKGROUND_BRUSH) {
                    if crate::css_glue::brush_is_visible(bg) {
                        self.root_frame_background = Some(bg.clone());
                        let mut cf = node.char_format.clone();
                        cf.clear(prop::BACKGROUND_BRUSH);
                        self.node_char_formats[self.current] = Some(cf);
                    }
                }
                self.compress = Ws::Remove;
            }
            el::OL | el::UL => return Err(Unsupported::List),
            el::TABLE | el::TR => return Err(Unsupported::Table),
            el::IMG => return Err(Unsupported::Image),
            el::HR => return Err(Unsupported::HorizontalRule),
            el::H1 => self.heading_level = 1,
            el::H2 => self.heading_level = 2,
            el::H3 => self.heading_level = 3,
            el::H4 => self.heading_level = 4,
            el::H5 => self.heading_level = 5,
            el::H6 => self.heading_level = 6,
            _ => {}
        }
        Ok(Next::CurrentNode)
    }

    /// closeTag: true if a block tag was closed.
    fn close_tag(&mut self) -> bool {
        let mut closed = self.current - 1;
        let end_depth = self.p.depth(self.current) - 1;
        let mut depth = self.p.depth(self.current - 1);
        let mut block_tag_closed = false;
        while depth > end_depth {
            let node = self.p.at(closed);
            match node.id {
                // Tables and lists never get this far (process_special_nodes refuses them).
                el::TR | el::TH | el::TD => {
                    block_tag_closed = true;
                    if node.id != el::TR {
                        self.compress = Ws::Remove;
                    }
                }
                el::BR => self.compress = Ws::Remove,
                el::DIV => {
                    if self.cursor_position() > 0 {
                        let cur = self.char_before_cursor();
                        if !node.children.is_empty() && cur != 0x2028 {
                            block_tag_closed = true;
                        }
                    }
                }
                el::H1 | el::H2 | el::H3 | el::H4 | el::H5 | el::H6 => {
                    self.heading_level = 0;
                    block_tag_closed = true;
                }
                _ => {
                    if node.is_block() {
                        block_tag_closed = true;
                    }
                }
            }
            closed = node.parent;
            depth -= 1;
        }
        block_tag_closed
    }

    fn process_block_node(&mut self) -> Next {
        let idx = self.current;
        let node = self.p.at(idx);
        let mut block = Format::block();
        let mut char_fmt = Format::char();
        let mut modified_block = true;
        let mut modified_char = true;

        if self.has_block {
            block = self.cursor_block_format();
            char_fmt = self.cursor_block_char_format();
            modified_block = false;
            modified_char = false;
        }

        // collapse
        let tm = self.p.top_margin(idx) as f64;
        if tm > block.double(prop::BLOCK_TOP_MARGIN) {
            block.set_double(prop::BLOCK_TOP_MARGIN, tm);
            modified_block = true;
        }

        let mut bottom_margin = self.p.bottom_margin(idx);
        let parent = if node.parent != 0 { Some(self.p.at(node.parent)) } else { None };
        if (node.id == el::LI || node.id == el::DT || node.id == el::DD)
            && parent.is_some_and(|pn| (pn.is_list_start() || pn.id == el::DL) && pn.children.last() == Some(&idx))
        {
            bottom_margin = bottom_margin.max(self.p.bottom_margin(node.parent));
        }
        if block.double(prop::BLOCK_BOTTOM_MARGIN) != bottom_margin as f64 {
            block.set_double(prop::BLOCK_BOTTOM_MARGIN, bottom_margin as f64);
            modified_block = true;
        }

        let lm = self.p.left_margin(idx) as f64;
        let rm = self.p.right_margin(idx) as f64;
        if block.double(prop::BLOCK_LEFT_MARGIN) != lm {
            block.set_double(prop::BLOCK_LEFT_MARGIN, lm);
            modified_block = true;
        }
        if block.double(prop::BLOCK_RIGHT_MARGIN) != rm {
            block.set_double(prop::BLOCK_RIGHT_MARGIN, rm);
            modified_block = true;
        }

        // Lists are refused, so lists.isEmpty() holds.
        if node.id != el::LI && self.indent != 0 {
            block.set_int(prop::BLOCK_INDENT, self.indent);
            modified_block = true;
        }

        if self.heading_level != 0 {
            block.set_int(prop::HEADING_LEVEL, self.heading_level);
            modified_block = true;
        }

        if node.block_format.property_count() > 0 {
            modified_block = true;
            block.merge(&node.block_format);
        }

        let node_cf = self.node_char_format(idx).clone();
        if node_cf.property_count() > 0 {
            modified_char = true;
            char_fmt.merge(&node_cf);
        }

        if self.wsm == WhiteSpace::Pre || self.wsm == WhiteSpace::NoWrap {
            block.set_bool(prop::BLOCK_NON_BREAKABLE_LINES, true);
            modified_block = true;
        }

        if let Some(bg) = node_cf.get(prop::BACKGROUND_BRUSH) {
            if crate::css_glue::brush_is_visible(bg) && !node.is_table_cell() {
                block.set(prop::BACKGROUND_BRUSH, bg.clone());
                modified_block = true;
            }
        }

        if self.has_block && (!node.is_empty_paragraph || self.force_block_merging) {
            if modified_block {
                self.set_block_format(block);
            }
            if modified_char {
                self.set_block_char_format(char_fmt);
            }
        } else if idx == 1 && self.cursor_position() == 0 && node.is_empty_paragraph {
            self.set_block_format(block);
            self.set_block_char_format(char_fmt);
        } else {
            self.append_block(block, char_fmt);
        }

        // userState lives on the block, outside the formats; nothing here reads it.

        self.force_block_merging = node.id == el::BODY || node.id == el::HTML;

        if node.is_empty_paragraph {
            self.has_block = false;
            return Next::NextSibling;
        }
        self.has_block = true;
        self.block_tag_closed = false;
        Next::CurrentNode
    }

    fn append_block(&mut self, format: Format, mut char_fmt: Format) {
        if !self.named_anchors.is_empty() {
            char_fmt.set_bool(prop::IS_ANCHOR, true);
            char_fmt.set(prop::ANCHOR_NAME, Value::StrList(std::mem::take(&mut self.named_anchors)));
        }
        self.insert_block(format, char_fmt);
        if self.wsm != WhiteSpace::Pre && self.wsm != WhiteSpace::PreWrap {
            self.compress = Ws::Remove;
        }
    }
}

fn ucs4_to_utf16(c: u32) -> Vec<u16> {
    match char::from_u32(c) {
        Some(ch) => {
            let mut b = [0u16; 2];
            ch.encode_utf16(&mut b).to_vec()
        }
        None => vec![c as u16],
    }
}
