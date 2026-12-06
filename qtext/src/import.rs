// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QTextHtmlImporter (qtbase/src/gui/text/qtextdocumentfragment.cpp:432-1290)
// as QTextDocument::setHtml runs it (ImportToDocument), writing into a model of the piece table
// instead of a QTextCursor: a list of blocks, each with its block format, block char format and
// text fragments. Fragments with equal formats merge, as the piece table unites them; equality
// is Format's, which like Qt's is order sensitive.
// SPDX-License-Identifier: LGPL-3.0-only
//
// Lists are modelled as Qt keeps them: a list is a text object whose index a block format's
// ObjectIndex names, and a block is in the list while its format names it (QTextBlockGroup).
// A list whose last block leaves it is deleted (QTextBlockGroup::blockRemoved), and indices are
// never reused (QTextFormatCollection::createObjectIndex). An image is an object character whose
// format names a frame object (insertImage).
//
// The cursor is a block index, always at the end of its block: that is the only place the
// importer inserts. Tables need it, because insertTable makes every cell's block up front (one
// QTextBeginningOfFrame per cell, a QTextEndOfFrame after them) and the importer then moves into
// each cell to fill it, and a caption goes in before the table. Blocks carry stable ids standing
// in for Qt's fragment numbers, which the table grid holds. Tables that are text frames
// (-qt-table-type: frame) return Unsupported.

use crate::document::Block;
use crate::format::{prop, Format, Value};
use crate::html::{el, Display, Parser, Resources, WhiteSpace};
use crate::unicode::is_space;

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// A table the HTML makes a plain frame (-qt-table-type: frame).
    Table,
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
    /// Stands in for the fragment number of the block's separator.
    id: u32,
    /// The separator that starts the block (document::PARAGRAPH, BEGIN_FRAME, END_FRAME).
    sep: u16,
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
    /// Text objects by index: lists, and None for a deleted list or the root frame.
    pub objects: Vec<Option<Format>>,
}

/// QTextHtmlImporter::List.
struct List {
    format: Format,
    list_node: usize,
    /// The QPointer<QTextList>: the object index once created.
    list: Option<i32>,
}

/// A table's piece table state (QTextTablePrivate): its cells' separator ids in document order,
/// its end separator, and the grid of cell ids, row major.
struct TableData {
    cells: Vec<u32>,
    end: u32,
    n_rows: i32,
    n_cols: i32,
    grid: Vec<u32>,
}

/// QTextHtmlImporter::TableCellIterator.
#[derive(Clone, Copy)]
struct CellIter {
    /// The table's object index; None for no table (atEnd).
    table: Option<i32>,
    row: i32,
    column: i32,
}

/// QTextHtmlImporter::Table.
struct Table {
    current_row: i32,
    current_cell: CellIter,
    last_indent: i32,
}

/// QTextHtmlImporter::RowColSpanInfo.
#[derive(Clone, Copy, Default)]
struct Span {
    row: i32,
    col: i32,
    row_span: i32,
    col_span: i32,
}

/// QTextFormat::objectIndex: -1 unless the property holds an int.
fn object_index(f: &Format) -> i32 {
    match f.get(prop::OBJECT_INDEX) {
        Some(Value::Int(i)) => *i,
        _ => -1,
    }
}

/// QTextFormat::setObjectIndex.
fn set_object_index(f: &mut Format, i: i32) {
    if i == -1 {
        f.clear(prop::OBJECT_INDEX);
    } else {
        f.set_int(prop::OBJECT_INDEX, i);
    }
}

/// nextListStyle: disc to circle to square.
fn next_list_style(s: i32) -> i32 {
    use crate::html::list_style::*;
    if s == DISC {
        CIRCLE
    } else if s == CIRCLE {
        SQUARE
    } else {
        s
    }
}

struct Importer<'p, 'r> {
    p: &'p Parser<'r>,
    blocks: Vec<PBlock>,
    /// The cursor: at the end of this block.
    cur: usize,
    next_id: u32,
    tables: Vec<Table>,
    /// Table piece table state by object index.
    table_data: std::collections::HashMap<i32, TableData>,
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
    lists: Vec<List>,
    /// QTextDocumentPrivate's objects by index (objFormats' length is the next index).
    objects: Vec<Option<Format>>,
    /// Whether rootFrame() has run since clear(); it takes the next object index.
    root_frame_created: bool,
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
        blocks: vec![PBlock {
            id: 0,
            sep: crate::document::PARAGRAPH,
            format: Format::block(),
            char_format: Format::char(),
            text: vec![],
            frags: vec![],
        }],
        cur: 0,
        next_id: 1,
        tables: vec![],
        table_data: std::collections::HashMap::new(),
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
        lists: vec![],
        objects: vec![],
        root_frame_created: false,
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
            Block { text: b.text, format: b.format, char_format: b.char_format, ranges, sep: b.sep }
        })
        .collect();
    Ok(Imported { blocks, title: imp.title, root_frame_background: imp.root_frame_background, objects: imp.objects })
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

    // ---- the QTextCursor operations the importer uses, at the end of block `cur` ----

    fn last(&mut self) -> &mut PBlock {
        &mut self.blocks[self.cur]
    }
    fn cursor_block_format(&self) -> Format {
        self.blocks[self.cur].format.clone()
    }
    fn cursor_block_char_format(&self) -> Format {
        self.blocks[self.cur].char_format.clone()
    }
    /// QTextCursor::position.
    fn cursor_position(&self) -> usize {
        self.blocks[..=self.cur].iter().map(|b| b.text.len() + 1).sum::<usize>() - 1
    }
    /// QTextDocument::characterAt(position() - 1): the block's last character, or the separator
    /// that starts it.
    fn char_before_cursor(&self) -> u16 {
        let b = &self.blocks[self.cur];
        match b.text.last() {
            Some(&c) => c,
            None => b.sep,
        }
    }
    fn index_of_id(&self, id: u32) -> usize {
        self.blocks.iter().position(|b| b.id == id).expect("block id")
    }
    /// QTextCursor::charFormat with currentCharFormat unset: the format of the character
    /// before the cursor, or the block char format at the start of an empty block (the
    /// separator before it carries it).
    fn cursor_char_format(&self) -> Format {
        let b = &self.blocks[self.cur];
        let mut f = match b.frags.last() {
            Some((_, f)) => f.clone(),
            None => b.char_format.clone(),
        };
        f.clear(prop::OBJECT_INDEX);
        f
    }
    /// QTextDocumentPrivate::setBlockFormat on the cursor's block, with the group bookkeeping:
    /// a list the block leaves is deleted when no block is left in it.
    fn set_block_format(&mut self, f: Format) {
        let old = object_index(&self.last().format);
        let new = object_index(&f);
        self.last().format = f;
        if old != new && self.live_list(old) && !self.blocks.iter().any(|b| object_index(&b.format) == old) {
            self.objects[old as usize] = None;
        }
    }
    /// QTextCursor::mergeBlockFormat.
    fn merge_block_format(&mut self, modifier: &Format) {
        let mut f = self.cursor_block_format();
        f.merge(modifier);
        self.set_block_format(f);
    }
    /// Whether object index i names a list that still exists.
    fn live_list(&self, i: i32) -> bool {
        i >= 0 && self.objects.get(i as usize).is_some_and(|o| o.is_some())
    }
    /// QTextDocumentPrivate::rootFrame(): creating it takes an object index.
    fn root_frame(&mut self) {
        if !self.root_frame_created {
            self.root_frame_created = true;
            self.objects.push(None);
        }
    }
    /// QTextCursor::createList: a new list object, and the cursor's block joins it.
    fn create_list(&mut self, format: Format) -> i32 {
        let i = self.objects.len() as i32;
        self.objects.push(Some(format));
        let mut modifier = Format::block();
        set_object_index(&mut modifier, i);
        self.merge_block_format(&modifier);
        i
    }
    /// QTextCursor::setBlockCharFormat: ObjectIndex cleared, then SetFormatAndPreserveObjectIndices
    /// puts the separator's own index back (at the end), as a table cell's separator keeps it.
    fn set_block_char_format(&mut self, mut f: Format) {
        f.clear(prop::OBJECT_INDEX);
        let old = object_index(&self.last().char_format);
        if old != -1 {
            set_object_index(&mut f, old);
        }
        self.last().char_format = f;
    }
    /// QTextCursor::mergeBlockCharFormat.
    fn merge_block_char_format(&mut self, modifier: &Format) {
        let mut m = modifier.clone();
        m.clear(prop::OBJECT_INDEX);
        self.last().char_format.merge(&m);
    }
    /// QTextCursor::insertBlock: a new block after the cursor's, the cursor at its end.
    fn insert_block(&mut self, format: Format, mut char_format: Format) {
        char_format.clear(prop::OBJECT_INDEX);
        self.insert_separator(crate::document::PARAGRAPH, format, char_format);
    }
    /// QTextDocumentPrivate::insertBlock at the cursor, formats as given.
    fn insert_separator(&mut self, sep: u16, format: Format, char_format: Format) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.blocks.insert(self.cur + 1, PBlock { id, sep, format, char_format, text: vec![], frags: vec![] });
        self.cur += 1;
        id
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
                        self.root_frame();
                        self.root_frame_background = Some(bg.clone());
                        let mut cf = node.char_format.clone();
                        cf.clear(prop::BACKGROUND_BRUSH);
                        self.node_char_formats[self.current] = Some(cf);
                    }
                }
                self.compress = Ws::Remove;
            }
            el::OL | el::UL => {
                let mut style = node.list_style;
                if node.id == el::UL && !node.has_own_list_style && node.parent != 0 {
                    let mut n = Some(node.parent);
                    while let Some(i) = n {
                        let pn = self.p.at(i);
                        if pn.id == el::UL {
                            style = next_list_style(node.list_style);
                        }
                        n = if pn.parent != 0 { Some(pn.parent) } else { None };
                    }
                }
                // QTextListFormat(): indent 1, start 1; then the importer's setters.
                let mut f = Format { format_type: crate::format::format_type::LIST, props: vec![] };
                f.set_int(prop::LIST_INDENT, 1);
                f.set_int(prop::LIST_START, 1);
                f.set_int(prop::LIST_STYLE, style);
                if let Some(s) = &node.text_list_number_prefix {
                    f.set_str(prop::LIST_NUMBER_PREFIX, s);
                }
                if let Some(s) = &node.text_list_number_suffix {
                    f.set_str(prop::LIST_NUMBER_SUFFIX, s);
                }
                if node.list_start != 1 {
                    f.set_int(prop::LIST_START, node.list_start);
                }
                if node.has_css_list_indent {
                    self.indent += node.css_list_indent;
                    f.set_int(prop::LIST_INDENT, node.css_list_indent);
                } else {
                    self.indent += 1;
                    f.set_int(prop::LIST_INDENT, self.indent);
                }
                self.lists.push(List { format: f, list_node: self.current, list: None });
                self.compress = Ws::Remove;
                // Broken HTML, <ul>Text here<li>Foo: only text makes the list a block of its own.
                if crate::html::simplified_is_empty(&node.text) {
                    return Ok(Next::NextNode);
                }
            }
            el::TABLE => {
                let t = self.scan_table(self.current)?;
                self.tables.push(t);
                self.has_block = false;
                self.compress = Ws::Remove;
                return Ok(Next::NextNode);
            }
            el::TR => return Ok(Next::NextNode),
            el::IMG => {
                // QTextImageFormat(): ObjectType ImageObject (1).
                let mut f = Format::char();
                f.set_int(prop::OBJECT_TYPE, 1);
                f.set_str(prop::IMAGE_NAME, &node.image_name);
                if !node.text.is_empty() {
                    f.set_str(prop::IMAGE_TITLE, &String::from_utf16_lossy(&node.text));
                }
                if !node.image_alt.is_empty() {
                    f.set_str(prop::IMAGE_ALT_TEXT, &node.image_alt);
                }
                let cf = self.node_char_format(self.current).clone();
                f.merge(&cf);
                if node.image_width != -1.0 {
                    f.set_double(prop::IMAGE_WIDTH, node.image_width);
                }
                if node.image_height != -1.0 {
                    f.set_double(prop::IMAGE_HEIGHT, node.image_height);
                }
                // QTextCursor::insertImage(fmt, Position(cssFloat)): a frame object for the
                // image, whose index the char format carries; inserted as is (no ObjectIndex
                // clearing, unlike insertText).
                let mut ff = Format { format_type: crate::format::format_type::FRAME, props: vec![] };
                ff.set_int(prop::FRAME_BORDER_STYLE, 10);
                ff.set(prop::FRAME_BORDER_BRUSH, Value::Brush(crate::css_glue::DARK_GRAY));
                ff.set_int(prop::CSS_FLOAT, node.css_float);
                let i = self.objects.len() as i32;
                self.objects.push(Some(ff));
                set_object_index(&mut f, i);
                self.append_fragment(&[0xfffc], &f);
                // mergeCharFormat(charFormat) over the object character: ObjectIndex cleared
                // from the modifier, the rest merged into the fragment's format.
                let mut m = cf;
                m.clear(prop::OBJECT_INDEX);
                if let Some((_, last)) = self.last().frags.last_mut() {
                    last.merge(&m);
                }
                // That selection (movePosition with KeepAnchor, adjustCursor) calls frameAt, so
                // the root frame exists from here on, with the index after the first image's.
                self.root_frame();
                self.compress = Ws::Collapse;
                self.has_block = false;
                return Ok(Next::NextNode);
            }
            el::HR => {
                let mut bf = node.block_format.clone();
                bf.set_double(prop::BLOCK_TOP_MARGIN, self.p.top_margin(self.current) as f64);
                bf.set_double(prop::BLOCK_BOTTOM_MARGIN, self.p.bottom_margin(self.current) as f64);
                bf.set(prop::BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH, Value::Length(node.width.0, node.width.1));
                if self.has_block {
                    self.merge_block_format(&bf);
                } else {
                    self.append_block(bf, Format::char());
                }
                self.has_block = false;
                self.compress = Ws::Remove;
                return Ok(Next::NextNode);
            }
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
                el::OL | el::UL => {
                    if !self.lists.is_empty() {
                        self.lists.pop();
                        if node.has_css_list_indent {
                            self.indent -= node.css_list_indent;
                        } else {
                            self.indent -= 1;
                        }
                        block_tag_closed = true;
                    }
                }
                el::TR => {
                    if let Some(t) = self.tables.last_mut() {
                        t.current_row += 1;
                        let row = t.current_row;
                        // Broken HTML with rowspans but missing tr tags.
                        loop {
                            let c = self.tables.last().expect("table").current_cell;
                            if self.cell_iter_at_end(c) || c.row >= row {
                                break;
                            }
                            let next = self.cell_iter_next(c);
                            self.tables.last_mut().expect("table").current_cell = next;
                        }
                    }
                    block_tag_closed = true;
                }
                el::TABLE => {
                    if let Some(t) = self.tables.pop() {
                        self.indent = t.last_indent;
                        match self.tables.last() {
                            None => {
                                // doc->rootFrame()->lastCursorPosition(): the end of the document.
                                self.root_frame();
                                self.cur = self.blocks.len() - 1;
                            }
                            Some(outer) => {
                                let c = outer.current_cell;
                                if !self.cell_iter_at_end(c) {
                                    if let Some(id) = self.cell_at(c.table.expect("table"), c.row, c.column) {
                                        self.cur = self.cell_last_block(c.table.expect("table"), id);
                                    }
                                }
                            }
                        }
                        // No extra block after a table: it does not count as a closed block.
                        block_tag_closed = false;
                        self.compress = Ws::Remove;
                    }
                }
                el::TH | el::TD => {
                    if let Some(t) = self.tables.last() {
                        let next = self.cell_iter_next(t.current_cell);
                        self.tables.last_mut().expect("table").current_cell = next;
                    }
                    block_tag_closed = true;
                    self.compress = Ws::Remove;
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

        if node.is_table_cell() && !self.tables.is_empty() {
            let c = self.tables.last().expect("table").current_cell;
            if !self.cell_iter_at_end(c) {
                let t = c.table.expect("table");
                if let Some(id) = self.cell_at(t, c.row, c.column) {
                    self.set_cell_format(t, id, idx);
                    self.cur = self.index_of_id(id);
                }
            }
            self.has_block = true;
            self.compress = Ws::Remove;
            if let Some(bg) = self.node_char_format(idx).get(prop::BACKGROUND_BRUSH) {
                if crate::css_glue::brush_is_visible(bg) {
                    let mut m = Format::char();
                    m.set(prop::BACKGROUND_BRUSH, bg.clone());
                    self.merge_block_char_format(&m);
                }
            }
        }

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

        if node.id != el::LI
            && self.indent != 0
            && (self.lists.is_empty() || !self.has_block || {
                let l = self.lists.last().expect("list").list;
                !l.is_some_and(|i| self.live_list(i)) || object_index(&self.cursor_block_format()) != l.expect("list")
            })
        {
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

        // The li branch below reads the block format as it was built here.
        let block_top = block.double(prop::BLOCK_TOP_MARGIN);
        let block_for_list = block.clone();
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

        if node.id == el::LI && !self.lists.is_empty() {
            let live = self.lists.last().expect("list").list.filter(|&i| self.live_list(i));
            if let Some(i) = live {
                // QTextList::add: the block's format with the list's index (SetFormat).
                let mut f = self.cursor_block_format();
                set_object_index(&mut f, i);
                self.set_block_format(f);
            } else {
                let (f, list_node) = {
                    let l = self.lists.last().expect("list");
                    (l.format.clone(), l.list_node)
                };
                let i = self.create_list(f);
                self.lists.last_mut().expect("list").list = Some(i);
                let list_top = self.p.top_margin(list_node) as f64;
                if list_top > block_top {
                    let mut b = block_for_list;
                    b.set_double(prop::BLOCK_TOP_MARGIN, list_top);
                    self.merge_block_format(&b);
                }
            }
            if self.has_block {
                let mut f = Format::block();
                f.set_int(prop::BLOCK_INDENT, self.p.at(idx).block_format.int(prop::BLOCK_INDENT));
                self.merge_block_format(&f);
            }
        }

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

// ---- tables (qtextdocumentfragment.cpp scanTable, qtexttable.cpp) ----
impl<'p, 'r> Importer<'p, 'r> {
    /// QTextHtmlImporter::scanTable.
    fn scan_table(&mut self, table_node: usize) -> Result<Table, Unsupported> {
        let p = self.p;
        let mut columns = 0;
        let mut column_widths: Vec<(i32, f64)> = vec![];
        let mut header_rows = 0;
        let mut row_nodes = vec![];
        for &row in &p.at(table_node).children {
            match p.at(row).id {
                el::TR => row_nodes.push(row),
                el::THEAD | el::TBODY | el::TFOOT => {
                    for &r in &p.at(row).children {
                        if p.at(r).id == el::TR {
                            row_nodes.push(r);
                            if p.at(row).id == el::THEAD {
                                header_rows += 1;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut row_col_spans: Vec<Span> = vec![];
        let mut span_for_column: Vec<Span> = vec![];
        let mut effective_row = 0;
        for &row in &row_nodes {
            let mut cols_in_row = 0;
            for &cell in &p.at(row).children {
                let c = p.at(cell);
                if !c.is_table_cell() {
                    continue;
                }
                // Skip the columns spans from earlier rows cover.
                while (cols_in_row as usize) < span_for_column.len() {
                    let s = span_for_column[cols_in_row as usize];
                    if s.row + s.row_span > effective_row {
                        cols_in_row += s.col_span;
                    } else {
                        break;
                    }
                }
                let current_column = cols_in_row;
                cols_in_row += c.table_cell_col_span;
                let span = Span { row: effective_row, col: current_column, row_span: c.table_cell_row_span, col_span: c.table_cell_col_span };
                if span.col_span > 1 || span.row_span > 1 {
                    row_col_spans.push(span);
                }
                let n = column_widths.len().max(cols_in_row as usize);
                column_widths.resize(n, (0, 0.0));
                span_for_column.resize(n, Span::default());
                for i in current_column..current_column + c.table_cell_col_span {
                    let i = i as usize;
                    if column_widths[i].0 == 0 {
                        let mut w = c.width;
                        if c.table_cell_col_span > 1 && w.0 != 0 {
                            // QTextLength::value(100.): a percentage's value is the number itself.
                            w = (w.0, w.1 / c.table_cell_col_span as f64);
                        }
                        column_widths[i] = w;
                    }
                    span_for_column[i] = span;
                }
            }
            columns = columns.max(cols_in_row);
            effective_row += 1;
        }
        let rows = effective_row;
        let last_indent = self.indent;
        self.indent = 0;
        let none = Table { current_row: 0, current_cell: CellIter { table: None, row: 0, column: 0 }, last_indent };
        if rows == 0 || columns == 0 {
            return Ok(none);
        }
        let node = p.at(table_node);
        if node.is_text_frame {
            return Err(Unsupported::Table);
        }
        // QTextTableFormat(): QTextFrameFormat's border style and brush, then its own defaults.
        let mut fmt = Format { format_type: crate::format::format_type::FRAME, props: vec![] };
        fmt.set_int(prop::FRAME_BORDER_STYLE, 10);
        fmt.set(prop::FRAME_BORDER_BRUSH, Value::Brush(crate::css_glue::DARK_GRAY));
        fmt.set_int(prop::OBJECT_TYPE, 2);
        fmt.set_double(prop::TABLE_CELL_PADDING, 4.0);
        fmt.set_bool(prop::TABLE_BORDER_COLLAPSE, true);
        fmt.set_double(prop::FRAME_BORDER, 1.0);
        fmt.set_double(prop::TABLE_CELL_SPACING, node.table_cell_spacing);
        fmt.set_double(prop::TABLE_CELL_PADDING, node.table_cell_padding);
        if node.block_format.has(prop::BLOCK_ALIGNMENT) {
            fmt.set_int(prop::BLOCK_ALIGNMENT, node.block_format.int(prop::BLOCK_ALIGNMENT));
        }
        fmt.set_int(prop::TABLE_COLUMNS, if columns == 1 { 0 } else { columns });
        fmt.set(prop::TABLE_COLUMN_WIDTH_CONSTRAINTS, Value::Lengths(column_widths));
        fmt.set_int(prop::TABLE_HEADER_ROW_COUNT, header_rows);
        fmt.set_bool(prop::TABLE_BORDER_COLLAPSE, node.border_collapse);
        let (top, bottom) = (p.top_margin(table_node) as f64, p.bottom_margin(table_node) as f64);
        let left = (p.left_margin(table_node) + last_indent * 40) as f64;
        let right = p.right_margin(table_node) as f64;
        fmt.set_double(prop::FRAME_TOP_MARGIN, top);
        fmt.set_double(prop::FRAME_BOTTOM_MARGIN, bottom);
        fmt.set_double(prop::FRAME_LEFT_MARGIN, left);
        fmt.set_double(prop::FRAME_RIGHT_MARGIN, right);
        if fuzzy_compare(left, right) && fuzzy_compare(left, top) && fuzzy_compare(left, bottom) {
            fmt.set_double(prop::FRAME_MARGIN, left);
        }
        fmt.set_int(prop::FRAME_BORDER_STYLE, node.border_style);
        // QBrush(borderBrush): drawing needs its colour; a spec whose rgba() is not ported keeps
        // the bare brush, which drawing refuses.
        fmt.set(prop::FRAME_BORDER_BRUSH, node.border_brush.rgba8().map_or(Value::Other("QBrush".into()), Value::Brush));
        fmt.set_double(prop::FRAME_BORDER, node.table_border);
        fmt.set(prop::FRAME_WIDTH, Value::Length(node.width.0, node.width.1));
        fmt.set(prop::FRAME_HEIGHT, Value::Length(node.height.0, node.height.1));
        if node.block_format.has(prop::PAGE_BREAK_POLICY) {
            fmt.set_int(prop::PAGE_BREAK_POLICY, node.block_format.int(prop::PAGE_BREAK_POLICY));
        }
        if node.block_format.has(prop::LAYOUT_DIRECTION) {
            fmt.set_int(prop::LAYOUT_DIRECTION, node.block_format.int(prop::LAYOUT_DIRECTION));
        }
        if let Some(bg) = node.char_format.get(prop::BACKGROUND_BRUSH) {
            if crate::css_glue::brush_is_visible(bg) {
                fmt.set(prop::BACKGROUND_BRUSH, bg.clone());
            }
        }
        fmt.set_int(prop::CSS_FLOAT, node.css_float);

        // cursor.insertTable, then mergeCells per span; the cursor goes back to where the table
        // starts (for a caption).
        let t = self.create_table(rows, columns, fmt);
        for s in &row_col_spans {
            self.merge_cells(t, s.row, s.col, s.row_span, s.col_span);
        }
        Ok(Table { current_row: 0, current_cell: CellIter { table: Some(t), row: 0, column: 0 }, last_indent })
    }

    /// QTextTablePrivate::createTable at the cursor; the cursor stays where it was.
    fn create_table(&mut self, rows: i32, cols: i32, mut fmt: Format) -> i32 {
        fmt.set_int(prop::TABLE_COLUMNS, if cols == 1 { 0 } else { cols });
        let t = self.objects.len() as i32;
        self.objects.push(Some(fmt));
        let mut char_fmt = Format::char();
        set_object_index(&mut char_fmt, t);
        char_fmt.set_int(prop::OBJECT_TYPE, 3);
        let at = self.cur;
        let mut cells = vec![];
        for _ in 0..rows * cols {
            cells.push(self.insert_separator(crate::document::BEGIN_FRAME, Format::block(), char_fmt.clone()));
        }
        let end = self.insert_separator(crate::document::END_FRAME, Format::block(), char_fmt);
        self.cur = at;
        let grid = cells.clone();
        self.table_data.insert(t, TableData { cells, end, n_rows: rows, n_cols: cols, grid });
        t
    }

    /// QTextTable::cellAt(row, column): the cell's separator id, None when out of range.
    fn cell_at(&self, t: i32, row: i32, col: i32) -> Option<u32> {
        let d = &self.table_data[&t];
        if row < 0 || col < 0 || row >= d.n_rows || col >= d.n_cols {
            return None;
        }
        Some(d.grid[(row * d.n_cols + col) as usize])
    }

    /// QTextTableCell::row and column: where the cell sits first in the grid (cellIndices).
    fn cell_row_col(&self, t: i32, id: u32) -> (i32, i32) {
        let d = &self.table_data[&t];
        let k = d.grid.iter().position(|&g| g == id).expect("cell in grid") as i32;
        (k / d.n_cols, k % d.n_cols)
    }

    /// QTextCharFormat::tableCellRowSpan and tableCellColumnSpan of a cell (0 reads as 1).
    fn cell_spans(&self, id: u32) -> (i32, i32) {
        let f = &self.blocks[self.index_of_id(id)].char_format;
        let get = |p| match f.get(p) {
            Some(Value::Int(s)) if *s != 0 => *s,
            _ => 1,
        };
        (get(prop::TABLE_CELL_ROW_SPAN), get(prop::TABLE_CELL_COLUMN_SPAN))
    }

    fn set_spans(f: &mut Format, rows: i32, cols: i32) {
        for (p, v) in [(prop::TABLE_CELL_ROW_SPAN, rows), (prop::TABLE_CELL_COLUMN_SPAN, cols)] {
            if v <= 1 {
                f.clear(p);
            } else {
                f.set_int(p, v);
            }
        }
    }

    /// QTextTable::mergeCells, at import time, when every cell is still empty: the covered cells'
    /// separators go, and the first cell's format gets the spans.
    fn merge_cells(&mut self, t: i32, row: i32, column: i32, num_rows: i32, num_cols: i32) {
        let Some(cell) = self.cell_at(t, row, column) else { return };
        if self.cell_row_col(t, cell) != (row, column) {
            return;
        }
        let (row_span, col_span) = self.cell_spans(cell);
        let (n_rows, n_cols) = (self.table_data[&t].n_rows, self.table_data[&t].n_cols);
        let num_rows = num_rows.min(n_rows - row);
        let num_cols = num_cols.min(n_cols - column);
        if num_rows < row_span || num_cols < col_span {
            return;
        }
        for r in row..row + num_rows {
            if self.cell_at(t, r, column) == self.cell_at(t, r, column - 1) {
                return;
            }
            if self.cell_at(t, r, column + num_cols) == self.cell_at(t, r, column + num_cols - 1) {
                return;
            }
        }
        for c in column..column + num_cols {
            if self.cell_at(t, row, c) == self.cell_at(t, row - 1, c) {
                return;
            }
            if self.cell_at(t, row + num_rows, c) == self.cell_at(t, row + num_rows - 1, c) {
                return;
            }
        }
        for r in row..row + num_rows {
            let first_column = if r < row + row_span { column + col_span } else { column };
            for c in first_column..column + num_cols {
                let frag = self.table_data[&t].grid[(r * n_cols + c) as usize];
                if frag == cell {
                    continue;
                }
                let (crs, ccs) = self.cell_spans(frag);
                let d = self.table_data.get_mut(&t).expect("table");
                for i in r..r + crs {
                    for j in c..c + ccs {
                        d.grid[(i * n_cols + j) as usize] = cell;
                    }
                }
                d.cells.retain(|&x| x != frag);
                let k = self.index_of_id(frag);
                assert!(self.blocks[k].text.is_empty(), "mergeCells on a cell with content");
                self.blocks.remove(k);
                if self.cur >= k {
                    self.cur -= 1;
                }
            }
        }
        let k = self.index_of_id(cell);
        let mut fmt = self.blocks[k].char_format.clone();
        fmt.set_int(prop::OBJECT_TYPE, 3);
        Self::set_spans(&mut fmt, num_rows, num_cols);
        self.blocks[k].char_format = fmt;
    }

    fn cell_iter_at_end(&self, c: CellIter) -> bool {
        match c.table {
            None => true,
            Some(t) => c.row >= self.table_data[&t].n_rows,
        }
    }

    /// TableCellIterator::operator++.
    fn cell_iter_next(&self, mut c: CellIter) -> CellIter {
        if self.cell_iter_at_end(c) {
            return c;
        }
        let t = c.table.expect("table");
        let (n_rows, n_cols) = (self.table_data[&t].n_rows, self.table_data[&t].n_cols);
        loop {
            let Some(cell) = self.cell_at(t, c.row, c.column) else { break };
            c.column += self.cell_spans(cell).1;
            if c.column >= n_cols {
                c.column = 0;
                c.row += 1;
            }
            if !(c.row < n_rows && self.cell_at(t, c.row, c.column).map(|x| self.cell_row_col(t, x).0) != Some(c.row)) {
                break;
            }
        }
        c
    }

    /// QTextTableCell::lastCursorPosition: the end of the block before the next cell's separator
    /// (or the table's end).
    fn cell_last_block(&self, t: i32, id: u32) -> usize {
        let d = &self.table_data[&t];
        let k = d.cells.iter().position(|&x| x == id).expect("cell");
        let next = d.cells.get(k + 1).copied().unwrap_or(d.end);
        self.index_of_id(next) - 1
    }

    /// processBlockNode's table cell branch: paddings and CSS borders into the cell format, then
    /// QTextTableCell::setFormat (ObjectIndex cleared, the old spans kept, the index put back by
    /// SetFormatAndPreserveObjectIndices).
    fn set_cell_format(&mut self, _t: i32, id: u32, node: usize) {
        let k = self.index_of_id(id);
        let old = self.blocks[k].char_format.clone();
        let mut fmt = old.clone();
        fmt.set_int(prop::OBJECT_TYPE, 3);
        let n = self.p.at(node);
        // padding is by QTextHtmlParser::Margin (top, right, bottom, left); the setters go top,
        // bottom, left, right.
        for (pid, m) in prop::TABLE_CELL_PADDING_TBLR.iter().zip([0usize, 2, 3, 1]) {
            if n.padding[m] >= 0 {
                fmt.set_double(*pid, n.padding[m] as f64);
            }
        }
        // QCss::Edge order: top, right, bottom, left.
        let edges = [(0usize, 0usize), (1, 3), (2, 1), (3, 2)];
        for &(e, tblr) in &edges {
            if n.table_cell_border[e] > 0.0 {
                fmt.set_double(prop::TABLE_CELL_BORDER_TBLR[tblr], n.table_cell_border[e]);
            }
        }
        for &(e, tblr) in &edges {
            if n.table_cell_border_style[e] != 0 {
                fmt.set_int(prop::TABLE_CELL_BORDER_STYLE_TBLR[tblr], n.table_cell_border_style[e]);
            }
        }
        for &(e, tblr) in &edges {
            if let Some(c) = n.table_cell_border_brush[e] {
                fmt.set(prop::TABLE_CELL_BORDER_BRUSH_TBLR[tblr], c.map_or(Value::Other("QBrush".into()), Value::Brush));
            }
        }
        fmt.clear(prop::OBJECT_INDEX);
        fmt.set_int(prop::OBJECT_TYPE, 3);
        let (rs, cs) = self.cell_spans(id);
        Self::set_spans(&mut fmt, rs, cs);
        let oi = object_index(&old);
        if oi != -1 {
            set_object_index(&mut fmt, oi);
        }
        self.blocks[k].char_format = fmt;
    }
}

/// qFuzzyCompare for doubles (zero compares equal only to zero).
fn fuzzy_compare(a: f64, b: f64) -> bool {
    (a - b).abs() * 1e12 <= a.abs().min(b.abs())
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
