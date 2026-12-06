// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/gui/text/qtextdocumentlayout.cpp: QTextDocumentLayoutPrivate::
// layoutFrame (:2899-3063), layoutFlow (:3064-3394), getLineHeightParams (:3395) and layoutBlock
// (:3417-3600), QTextLayoutStruct (:85-123), dynamicPageCount (:3962), and for tables
// QTextTableData (:168-312), the cell edge helpers (:1235-1420), layoutCell (:2262-2350) and
// layoutTable (:2365-2836), with frameBoundingRect and blockBoundingRect (:4092-4139).
// SPDX-License-Identifier: LGPL-3.0-only
//
// The document has no paint device (docs/epub-port.md section 1.1), so every paintDevice()
// branch is dead and scaling is 1. Layout runs in one pass: Qt's lazy layout resumes from
// checkpoints with the same state, so the result is the same (section 1.2, inferred; the oracle
// comparisons check it).
//
// The document is a flat list of blocks (document.rs); frame_tree rebuilds the frame tree Qt's
// iterators walk from the separators that start each block. Refused rather than approximated:
// tabs, inline objects other than sized images, floats in a table, floating tables, right-to-left
// blocks.

use crate::breaks::{init_char_attributes, opt};
use crate::document::{Block, Document, BEGIN_FRAME, END_FRAME};
use crate::fixed::{Fixed, FIXED_MAX};
use crate::fontdb::{self, resolve_font, FontDb};
use crate::format::{page_break, prop, Format};
use crate::itemize::{itemize, Caps, Flags, ItemizeOptions};
use crate::line::{self, Fonts, Item, ItemKind, TextOption, VAlign, WrapMode};
use crate::shape::{self, shape_text};

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    Font(fontdb::Unsupported),
    Shape(shape::Unsupported),
    Itemize(crate::itemize::Unsupported),
    /// A tab or an inline object this port does not lay out, at this block.
    Feature(usize, &'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text_start: usize,
    /// QTextLine::textLength: length plus trailing spaces.
    pub text_length: usize,
    /// Absolute: the block's y plus the line's.
    pub y: f64,
    pub x: f64,
    pub height: f64,
    pub natural_text_width: f64,
    pub ascent: f64,
    pub descent: f64,
    pub leading: f64,
    /// QTextLine::width: what setLineWidth gave the line. Paint (alignLine) reads it.
    pub width: f64,
    /// The line's length without trailing spaces (QScriptLine::length), for justify.
    pub length: usize,
    /// QScriptLine::textAdvance, for right and centre alignment.
    pub text_advance: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockLayout {
    pub x: f64,
    pub y: f64,
    pub lines: Vec<Line>,
    /// QTextLayout::minimumWidth and maximumWidth after the last layout of the block.
    pub min_width: f64,
    pub max_width: f64,
    /// blockBoundingRect's top left: the position plus every enclosing cell's position.
    pub rect: (f64, f64),
    /// The block's shaped items as the last layout left them (positions in the block's text,
    /// glyphs, advances, font engines), for drawing. Layout reads nothing from here.
    pub items: Vec<crate::line::Item>,
    /// What drawListItem needs for a block in a list, measured with the block's char format
    /// font. Layout reads nothing from here.
    pub marker: Option<ListMarker>,
}

/// QTextDocumentLayoutPrivate::drawListItem's inputs (qtextdocumentlayout.cpp:2099-2235):
/// the list style, the block char format font's QFontMetrics (each an int: height,
/// lineSpacing, horizontalAdvance(' ')), and for a numbered style the item text as its own
/// QTextLayout shapes it, with that text's horizontalAdvance and its one line's ascent.
#[derive(Clone, Debug, PartialEq)]
pub struct ListMarker {
    /// QTextListFormat::Style (html::list_style).
    pub style: i32,
    pub height: i32,
    pub line_spacing: i32,
    pub space: i32,
    pub text_width: i32,
    pub ascent: Fixed,
    pub items: Vec<crate::line::Item>,
    /// QTextBlockFormat::marker(): 0 none, 1 unchecked, 2 checked (`<li class="checked">`).
    pub checkbox: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocumentLayout {
    pub blocks: Vec<BlockLayout>,
    /// Each table's frameBoundingRect, in document order.
    pub frames: Vec<FrameRect>,
    /// The root frame's floating images (QTextFrameData::floats, in the order positionFloat
    /// added them), each at its frameBoundingRect.
    pub floats: Vec<FloatRect>,
    /// What drawFrame and drawTableCell read of each table, in document order.
    pub tables: Vec<TableDraw>,
    /// Each block's (table, cell), None in the root frame.
    pub owners: Vec<Option<(usize, usize)>>,
    /// The root frame's height.
    pub height: f64,
    pub page_count: i32,
}

/// A table as drawFrame sees it (QTextFrameData and QTextTableData, qtextdocumentlayout.cpp),
/// lengths in the table's own coordinates. Layout reads nothing from here.
#[derive(Clone, Debug, PartialEq)]
pub struct TableDraw {
    pub object: i32,
    /// The (table index, cell index) whose flow holds it; None in the root frame.
    pub parent: Option<(usize, usize)>,
    pub format: Format,
    /// QTextFrameData::position, relative to the parent's flow, and size.
    pub position: (f64, f64),
    pub size: (f64, f64),
    pub top_margin: f64,
    pub bottom_margin: f64,
    pub left_margin: f64,
    pub right_margin: f64,
    pub border: f64,
    pub effective_top_margin: f64,
    pub effective_bottom_margin: f64,
    pub cell_spacing: f64,
    pub border_collapse: bool,
    pub header_height: f64,
    /// QTextTableData::drawGrid: border-collapse with a table border of at least 1.
    pub draw_grid: bool,
    pub rows: i32,
    pub cols: i32,
    /// cellAt(row, column) as an index into `cells`, row by row.
    pub grid: Vec<usize>,
    pub row_positions: Vec<f64>,
    /// Every cell once, in document order.
    pub cells: Vec<CellDraw>,
}

/// One cell: QTextTableData::cellRect, the paddings drawTableCell adds before drawing its flow,
/// and the cell's format.
#[derive(Clone, Debug, PartialEq)]
pub struct CellDraw {
    pub row: i32,
    pub col: i32,
    pub row_span: i32,
    pub col_span: i32,
    pub rect: (f64, f64, f64, f64),
    pub left_padding: f64,
    pub top_padding: f64,
    pub vertical_offset: f64,
    pub format: Format,
}

/// QTextLayoutStruct.
#[derive(Clone)]
struct LayoutStruct {
    x_left: Fixed,
    x_right: Fixed,
    frame_y: Fixed,
    y: Fixed,
    contents_width: Fixed,
    page_height: Fixed,
    page_bottom: Fixed,
    page_top_margin: Fixed,
    page_bottom_margin: Fixed,
    minimum_width: Fixed,
    maximum_width: Fixed,
    /// Laying out a table cell (layoutStruct->frame is a table).
    in_cell: bool,
    /// The root frame's QTextFrameData::floats, in the order positionFloat added them.
    floats: Vec<FloatFrame>,
    /// QTextLayoutStruct::pendingFloats: indexes into floats.
    pending_floats: Vec<usize>,
}

/// A floating image's frame (QTextFrameData): its object index, side, size and position.
#[derive(Clone, Copy, Debug)]
struct FloatInfo {
    object: i32,
    /// The block whose object character the float is (markFrames reads its position).
    block: usize,
    left: bool,
    width: Fixed,
    height: Fixed,
}

#[derive(Clone, Copy, Debug)]
struct FloatFrame {
    info: FloatInfo,
    x: Fixed,
    y: Fixed,
    layout_dirty: bool,
}

impl LayoutStruct {
    /// floatMargins: the frame's edges narrowed by every positioned float that spans y.
    fn float_margins(&self, y: Fixed) -> (Fixed, Fixed) {
        let (mut left, mut right) = (self.x_left, self.x_right);
        for f in &self.floats {
            if !f.layout_dirty && f.y <= y && f.y + f.info.height > y {
                if f.info.left {
                    left = left.max(f.x + f.info.width);
                } else {
                    right = right.min(f.x);
                }
            }
        }
        (left, right)
    }

    /// findY: the first y from y_from down where required_width fits beside the floats.
    fn find_y(&self, mut y_from: Fixed, required_width: Fixed) -> Fixed {
        let required_width = required_width.min(self.x_right - self.x_left);
        loop {
            let (left, right) = self.float_margins(y_from);
            if right - left >= required_width {
                break;
            }
            let mut new_y = FIXED_MAX;
            for f in &self.floats {
                if !f.layout_dirty && f.y <= y_from && f.y + f.info.height > y_from {
                    new_y = new_y.min(f.y + f.info.height);
                }
            }
            if new_y == FIXED_MAX {
                break;
            }
            y_from = new_y;
        }
        y_from
    }

    /// positionFloat. `current_line` is the text width of the line the float's character is in,
    /// when it is called from inside that line's layout.
    fn position_float(&mut self, info: FloatInfo, current_line: Option<Fixed>) {
        let k = match self.floats.iter().position(|f| f.info.object == info.object) {
            Some(k) => k,
            None => {
                self.floats.push(FloatFrame { info, x: Fixed::ZERO, y: Fixed::ZERO, layout_dirty: true });
                self.floats.len() - 1
            }
        };
        self.floats[k].layout_dirty = true;
        let mut y = self.y;
        if let Some(w) = current_line {
            let (left, right) = self.float_margins(y);
            if right - left < Fixed::from_real(w.to_real()) + info.width {
                self.pending_floats.push(k);
                return;
            }
        }
        let spans = y + self.frame_y + info.height > self.page_bottom;
        if spans && info.height <= self.page_height {
            self.new_page();
            y = self.y;
        }
        y = self.find_y(y, info.width);
        let (left, right) = self.float_margins(y);
        let f = &mut self.floats[k];
        f.x = if info.left { left } else { right - info.width };
        f.y = y;
        f.layout_dirty = false;
    }

    /// Runs the positionFloat calls positionInlineObject made during one setLineWidth.
    fn run_float_requests(&mut self, fonts: &BlockFonts) {
        for (info, w) in fonts.float_requests.borrow_mut().drain(..) {
            self.position_float(info, Some(w));
        }
    }
}

impl LayoutStruct {
    /// QTextLayoutStruct's constructor (maximumWidth QFIXED_MAX), with x_left and x_right.
    fn new(x_left: Fixed, x_right: Fixed) -> LayoutStruct {
        LayoutStruct {
            x_left,
            x_right,
            frame_y: Fixed::ZERO,
            y: Fixed::ZERO,
            contents_width: Fixed::ZERO,
            page_height: Fixed::ZERO,
            page_bottom: Fixed::ZERO,
            page_top_margin: Fixed::ZERO,
            page_bottom_margin: Fixed::ZERO,
            minimum_width: Fixed::ZERO,
            maximum_width: FIXED_MAX,
            in_cell: false,
            floats: vec![],
            pending_floats: vec![],
        }
    }
    fn current_page(&self) -> i32 {
        if self.page_height == Fixed::ZERO { 0 } else { (self.absolute_y() / self.page_height).truncate() }
    }
    fn absolute_y(&self) -> Fixed {
        self.frame_y + self.y
    }
    fn content_height(&self) -> Fixed {
        self.page_height - self.page_bottom_margin - self.page_top_margin
    }
    fn new_page(&mut self) {
        if self.page_height == FIXED_MAX {
            return;
        }
        self.page_bottom = self.page_bottom + self.page_height;
        self.y = self.y.max(self.page_bottom - self.page_height + self.page_bottom_margin + self.page_top_margin - self.frame_y);
    }
}

fn round_real(v: f64) -> Fixed {
    Fixed::from_real(v).round()
}

/// Fonts for one block's items: engine indexes into the FontDb.
struct BlockFonts<'a> {
    db: &'a FontDb,
    block_engine: usize,
    /// Per item: the float its object character stands for.
    floats: Vec<Option<FloatInfo>>,
    /// positionFloat calls positionInlineObject made, in order, with the line's text width.
    /// layout_helper reads nothing they change, so layoutBlock runs them when setLineWidth
    /// returns.
    float_requests: std::cell::RefCell<Vec<(FloatInfo, Fixed)>>,
}

impl Fonts for BlockFonts<'_> {
    // Item::font is a QFontEngineMulti: bearings come from the engine the glyph's high byte
    // names, the rest from engine 0 (qfontengine.cpp:2218-2222, 2398-2426).
    fn right_bearing(&self, font: usize, glyph: u32) -> f64 {
        let e = self.db.multi_engine(font, (glyph >> 24) as usize).expect("a glyph's engine is loaded");
        self.db.engine(e).right_bearing(glyph & 0x00ff_ffff)
    }
    fn min_right_bearing(&self, font: usize) -> f64 {
        self.db.engine(self.db.multi_engine0(font)).min_right_bearing()
    }
    fn average_char_width(&self, font: usize) -> Fixed {
        self.db.engine(self.db.multi_engine0(font)).average_char_width()
    }
    fn default_height(&self) -> (Fixed, Fixed, Fixed) {
        let e = self.db.engine(self.block_engine);
        (e.ascent(), e.descent(), e.leading())
    }
    fn tab_width(&self, _item: usize, _x: Fixed) -> Fixed {
        unreachable!("tabs are refused before layout")
    }
    fn position_inline_object(&self, item: usize, line_text_width: Fixed) {
        // An inline image has a width and returns here; a float's item has width 0.
        if let Some(info) = self.floats[item] {
            self.float_requests.borrow_mut().push((info, line_text_width));
        }
    }
}

/// QTextBlock::textDirection (qtextobject.cpp:1069-1110): the block format's direction, else
/// the document's default text option (Auto here), else the first strong character's. Qt scans
/// fragment by fragment, pairing surrogates only within one; the block text is scanned whole.
pub(crate) fn text_direction(b: &Block) -> bool {
    match b.format.int(prop::LAYOUT_DIRECTION) {
        0 => return false,
        1 => return true,
        _ => {}
    }
    let s = &b.text;
    let mut i = 0;
    while i < s.len() {
        let mut c = s[i] as u32;
        if crate::unicode::is_high_surrogate(c) && i + 1 < s.len() && crate::unicode::is_low_surrogate(s[i + 1] as u32) {
            i += 1;
            c = crate::unicode::surrogate_to_ucs4(c, s[i] as u32);
        }
        match crate::unicode::properties(c).direction {
            0 => return false,
            1 | 13 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Itemize and shape one block (QTextEngine::itemize, then shape per item).
/// Returns the shaped items and the (position, script) runs QTextEngine::attributes passes on.
#[allow(clippy::type_complexity)]
fn shape_block(doc: &Document, b: &Block, db: &mut FontDb, index: usize, rtl: bool) -> Result<(Vec<Item>, Vec<(usize, u8)>, Vec<Option<FloatInfo>>), Unsupported> {
    let s = &b.text;
    let default_caps = doc.default_font.capitalization;
    let caps_of = |f: &Format| {
        let c = if f.has(prop::FONT_CAPITALIZATION) { f.int(prop::FONT_CAPITALIZATION) } else { default_caps };
        match c {
            1 => Caps::AllUppercase,
            2 => Caps::AllLowercase,
            3 => Caps::SmallCaps,
            4 => Caps::Capitalize,
            _ => Caps::MixedCase,
        }
    };
    let runs: Vec<(usize, Caps)> = b.ranges.iter().map(|(_, len, f)| (*len, caps_of(f))).collect();
    // layoutBlock sets the layout's option.textDirection to the block's direction.
    let script_items = itemize(s, &runs, ItemizeOptions { object_handlers: true, rtl, ..Default::default() }).map_err(Unsupported::Itemize)?;
    let mut items = Vec::with_capacity(script_items.len());
    let mut floats = Vec::with_capacity(script_items.len());
    for (k, si) in script_items.iter().enumerate() {
        let end = script_items.get(k + 1).map_or(s.len(), |n| n.position);
        match si.flags {
            Flags::Tab => return Err(Unsupported::Feature(index, "tab")),
            Flags::Object => {
                let f = b.ranges.iter().find(|(st, len, _)| si.position >= *st && si.position < st + len).map(|r| &r.2);
                let prev_lc = items.last().and_then(|it: &Item| it.log_clusters.last().copied()).unwrap_or(0);
                let (mut item, mut float) = inline_object(doc, f, si.position, prev_lc).map_err(|w| Unsupported::Feature(index, w))?;
                if let Some(fl) = float.as_mut() {
                    fl.block = index;
                }
                // layout_helper reads the object item's font engine too (its minRightBearing).
                item.bidi_level = si.bidi_level;
                item.font = db.multi_for(&resolve_font(f.unwrap_or(&b.char_format), &doc.default_font), si.script).map_err(Unsupported::Font)?;
                item.cached_font = item.font;
                items.push(item);
                floats.push(float);
                continue;
            }
            _ => {}
        }
        // QTextEngine::format(si): the range holding the item's first position.
        let f = b.ranges.iter().find(|(st, len, _)| si.position >= *st && si.position < st + len).map(|r| &r.2);
        let spec = resolve_font(f.unwrap_or(&b.char_format), &doc.default_font);
        // Of the vertical alignments only superscript and subscript change text (QTextEngine
        // shrinks the font to two thirds); the others move inline objects only.
        if f.is_some_and(|f| matches!(f.int(prop::TEXT_VERTICAL_ALIGNMENT), 1 | 2)) {
            return Err(Unsupported::Feature(index, "superscript or subscript"));
        }
        let m = db.multi_for(&spec, si.script).map_err(Unsupported::Font)?;
        let shaping = if si.flags == Flags::SmallCaps { db.multi_for(&spec.small_caps(), si.script).map_err(Unsupported::Font)? } else { m };
        let mut item = shape_text(s, si, end - si.position, db, shaping, m, shape::Spacing::of(&spec)).map_err(Unsupported::Shape)?;
        if si.flags == Flags::SmallCaps {
            let c = db.multi_for(&FontDb::app_font().small_caps(), si.script).map_err(Unsupported::Font)?;
            // On a cache hit layout_helper measures this item's glyph ids in the application
            // font (Item::cached_font). An id that font lacks makes DirectWrite's design metrics
            // undefined (Wine's FT_Load_Glyph fails and leaves them uninitialised,
            // dlls/dwrite/freetype.c:207-240), and a fallback glyph would be looked up in the
            // application font's own fallback list; neither can be matched.
            let n = db.engine(db.multi_engine0(c)).face.num_glyphs();
            if item.glyphs.iter().any(|&g| g >> 24 != 0 || g >= n) {
                return Err(Unsupported::Feature(index, "small caps glyph outside the application font"));
            }
            item.cached_font = c;
        }
        items.push(item);
        floats.push(None);
    }
    Ok((items, script_items.iter().map(|si| (si.position, si.script)).collect(), floats))
}

/// QTextEngine::shape for an object item: QTextDocumentLayout::resizeInlineObject with the image
/// handler's size. Only what an image with both width and height set needs (the app sets both on
/// every img, epub.md 3.5): the image is never decoded, its size is (qRound(w), qRound(h)), and
/// with the default vertical alignment its ascent is the height and its descent 0. A floating
/// image's item is empty (inlineSize 0 x 0); its frame takes the size.
/// getSize (qtextimagehandler.cpp:79) with no paint device (the app sets none, so the scale
/// stays 1): max-width caps the width, a percentage of the page width less twice the document
/// margin (0 in the app, which is assumed here); a missing width or height comes from the
/// resource's size, first scaled down to the cap, keeping its ratio when the other is given.
fn image_size(doc: &Document, f: &Format) -> (i32, i32) {
    let q_round = crate::css::qstring::q_round;
    let (has_w, has_h) = (f.has(prop::IMAGE_WIDTH), f.has(prop::IMAGE_HEIGHT));
    let mut width = q_round(f.double(prop::IMAGE_WIDTH));
    let h = q_round(f.double(prop::IMAGE_HEIGHT));
    let mut max = i32::MAX;
    if f.has(prop::IMAGE_MAX_WIDTH) {
        let (t, v) = f.length(prop::IMAGE_MAX_WIDTH);
        // QTextLength::value(100) for a percentage, rawValue otherwise; stored into an int.
        max = if t == 2 { (doc.page_width * v / 100.0) as i32 } else { v as i32 };
        width = width.min(max);
    }
    let (mut w, mut hh) = (width, h);
    if !has_w || !has_h {
        let (mut sw, mut sh) = doc.image_sizes.get(&f.string(prop::IMAGE_NAME)).copied().unwrap_or((16.0, 16.0));
        if sw > max as f64 {
            sh = max as f64 * (sh / sw);
            sw = max as f64;
        }
        if !has_w {
            w = if has_h { max.min(q_round(h as f64 * (sw / sh))) } else { sw as i32 };
        }
        if !has_h {
            hh = if has_w { q_round(width as f64 * (sh / sw)) } else { sh as i32 };
        }
    }
    (w, hh)
}

fn inline_object(doc: &Document, f: Option<&Format>, position: usize, prev_log_cluster: u16) -> Result<(Item, Option<FloatInfo>), &'static str> {
    let f = f.ok_or("object without a format")?;
    if f.int(prop::OBJECT_TYPE) != 1 {
        return Err("object other than an image");
    }
    if f.int(prop::TEXT_VERTICAL_ALIGNMENT) != 0 {
        return Err("image vertical alignment");
    }
    let (w, h) = image_size(doc, f);
    let (w, h) = (w as f64, h as f64);
    // The frame insertImage made for it: InFlow (0), FloatLeft (1) or FloatRight (2).
    let position_kind = doc.object_for_format(f).map_or(0, |ff| ff.int(prop::CSS_FLOAT));
    let float = match position_kind {
        0 => None,
        1 | 2 => Some(FloatInfo {
            object: f.int(prop::OBJECT_INDEX),
            block: 0,
            left: position_kind == 1,
            width: Fixed::from_real(w),
            height: Fixed::from_real(h),
        }),
        _ => return Err("image frame position"),
    };
    // positionInlineObject treats any item of width 0 as a float, even an InFlow image.
    if float.is_none() && w == 0.0 {
        return Err("zero-width inline image");
    }
    let (w, h) = if float.is_some() { (0.0, 0.0) } else { (w, h) };
    let item = Item {
        position,
        kind: ItemKind::Object,
        font: 0,
        cached_font: 0,
        ascent: Fixed::from_real(h),
        descent: Fixed::ZERO,
        // QScriptItem's constructor sets leading to QFixed(-1), and resizeInlineObject never
        // writes it.
        leading: Fixed::from_real(-1.0),
        width: Fixed::from_real(w),
        valign: VAlign::Normal,
        glyphs: vec![],
        advances: vec![],
        dont_print: vec![],
        offsets: vec![],
        cluster_start: vec![],
        log_clusters: vec![prev_log_cluster],
        justification: vec![],
        bidi_level: 0,
    };
    Ok((item, float))
}

/// One child of a frame in document order, as QTextFrame::iterator yields them.
#[derive(Clone, Copy, Debug)]
enum Child {
    Block(usize),
    /// A table, by index into the layouter's tables.
    Table(usize),
}

/// A table cell: its place in the grid, its format (the char format of the QTextBeginningOfFrame
/// that starts it, which is also its first block's char format) and its contents.
struct Cell {
    row: i32,
    col: i32,
    row_span: i32,
    col_span: i32,
    format: Format,
    items: Vec<Child>,
}

/// A QTextTable: its format, the (table, cell) holding it if it is nested, and its grid as
/// QTextTablePrivate::update builds it (cells placed in document order at the next free slot).
struct Table {
    object: i32,
    format: Format,
    parent: Option<(usize, usize)>,
    cells: Vec<Cell>,
    rows: i32,
    cols: i32,
    grid: Vec<usize>,
}

/// The frame tree from the flat block list: a block that starts with QTextBeginningOfFrame opens
/// a cell (and its table, when the table is not the innermost one open), and a block that starts
/// with QTextEndOfFrame closes the table and is the next block of the flow around it.
/// Returns the root frame's children, the tables, and each block's (table, cell).
#[allow(clippy::type_complexity)]
fn frame_tree(doc: &Document) -> Result<(Vec<Child>, Vec<Table>, Vec<Option<(usize, usize)>>), Unsupported> {
    let mut root = vec![];
    let mut tables: Vec<Table> = vec![];
    let mut stack: Vec<usize> = vec![];
    let mut owners = Vec::with_capacity(doc.blocks.len());
    fn push(root: &mut Vec<Child>, tables: &mut [Table], owner: Option<(usize, usize)>, item: Child) {
        match owner {
            None => root.push(item),
            Some((t, c)) => tables[t].cells[c].items.push(item),
        }
    }
    for (i, b) in doc.blocks.iter().enumerate() {
        let object = b.char_format.int(prop::OBJECT_INDEX);
        match b.sep {
            BEGIN_FRAME => {
                if stack.last().is_none_or(|&t| tables[t].object != object) {
                    let format = doc.object_for_format(&b.char_format).cloned().ok_or(Unsupported::Feature(i, "cell of an unknown table"))?;
                    if format.int(prop::CSS_FLOAT) != 0 {
                        return Err(Unsupported::Feature(i, "floating table"));
                    }
                    let parent = stack.last().map(|&t| (t, tables[t].cells.len() - 1));
                    let t = tables.len();
                    tables.push(Table { object, format, parent, cells: vec![], rows: 0, cols: 0, grid: vec![] });
                    push(&mut root, &mut tables, parent, Child::Table(t));
                    stack.push(t);
                }
                let t = *stack.last().unwrap();
                tables[t].cells.push(Cell { row: 0, col: 0, row_span: 1, col_span: 1, format: b.char_format.clone(), items: vec![] });
            }
            END_FRAME => {
                if stack.pop().is_none_or(|t| tables[t].object != object) {
                    return Err(Unsupported::Feature(i, "end of a table that is not open"));
                }
            }
            _ => {}
        }
        let owner = stack.last().map(|&t| (t, tables[t].cells.len() - 1));
        push(&mut root, &mut tables, owner, Child::Block(i));
        owners.push(owner);
    }
    if !stack.is_empty() {
        return Err(Unsupported::Feature(doc.blocks.len() - 1, "table without an end"));
    }
    for t in &mut tables {
        // QTextTablePrivate::update.
        // QTextTableFormat::columns: 0 (as scanTable stores one column) reads as 1.
        let n_cols = t.format.int(prop::TABLE_COLUMNS).max(1);
        let mut n_rows = (t.cells.len() as i32 + n_cols - 1) / n_cols;
        let mut grid = vec![usize::MAX; (n_rows * n_cols) as usize];
        let mut cell = 0usize;
        for (k, c) in t.cells.iter_mut().enumerate() {
            let span = |id| match c.format.int(id) {
                0 => 1,
                s => s,
            };
            c.row_span = span(prop::TABLE_CELL_ROW_SPAN);
            c.col_span = span(prop::TABLE_CELL_COLUMN_SPAN);
            while cell < grid.len() && grid[cell] != usize::MAX {
                cell += 1;
            }
            c.row = cell as i32 / n_cols;
            c.col = cell as i32 % n_cols;
            if c.row + c.row_span > n_rows {
                n_rows = c.row + c.row_span;
                grid.resize((n_rows * n_cols) as usize, usize::MAX);
            }
            for ii in 0..c.row_span {
                for jj in 0..c.col_span {
                    grid[((c.row + ii) * n_cols + c.col + jj) as usize] = k;
                }
            }
        }
        if grid.contains(&usize::MAX) {
            return Err(Unsupported::Feature(0, "table grid with an empty slot"));
        }
        (t.rows, t.cols, t.grid) = (n_rows, n_cols, grid);
    }
    Ok((root, tables, owners))
}

/// QTextFrameData.
#[derive(Clone, Debug, Default)]
struct FrameData {
    position: (Fixed, Fixed),
    size: (Fixed, Fixed),
    top_margin: Fixed,
    bottom_margin: Fixed,
    left_margin: Fixed,
    right_margin: Fixed,
    border: Fixed,
    padding: Fixed,
    effective_top_margin: Fixed,
    effective_bottom_margin: Fixed,
    contents_width: Fixed,
    contents_height: Fixed,
    minimum_width: Fixed,
    maximum_width: Fixed,
}

/// QTextTableData.
#[derive(Clone, Debug, Default)]
struct TableData {
    fd: FrameData,
    cell_spacing: Fixed,
    cell_padding: Fixed,
    widths: Vec<Fixed>,
    heights: Vec<Fixed>,
    column_positions: Vec<Fixed>,
    row_positions: Vec<Fixed>,
    cell_vertical_offsets: Vec<Fixed>,
    effective_left_border: Fixed,
    effective_top_border: Fixed,
    effective_right_border: Fixed,
    effective_bottom_border: Fixed,
    border_cell: Fixed,
    border_collapse: bool,
    draw_grid: bool,
    /// QTextTableData::headerHeight: what repeated header rows take at a page's top.
    header_height: Fixed,
}

// QCss::Edge, and where each edge's property sits in format.rs's top, bottom, left, right arrays.
const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;
const TBLR: [usize; 4] = [0, 3, 1, 2];

fn adjacent_edge(e: usize) -> usize {
    (e + 2) % 4
}

/// QCheckPoint: where QTextDocumentLayout can resume laying out the root frame.
#[derive(Clone, Copy, Debug)]
struct CheckPoint {
    y: Fixed,
    frame_y: Fixed,
    position: i64,
    minimum_width: Fixed,
    maximum_width: Fixed,
    contents_width: Fixed,
}

/// The lazy layout state (QTextDocumentLayoutPrivate checkPoints, currentLazyLayoutPosition,
/// lazyLayoutStepSize) and the doLayout call in progress: its layoutFrom and whether the root
/// frame's layoutStruct has fullLayout.
struct Lazy {
    checkpoints: Vec<CheckPoint>,
    /// currentLazyLayoutPosition; -1 once the whole document is laid out.
    current: i64,
    step: i64,
    from: i64,
    full: bool,
}

struct Layouter<'a> {
    doc: &'a Document,
    /// Each block's QTextBlock::position, and each table's firstPosition.
    block_pos: Vec<i64>,
    table_pos: Vec<i64>,
    db: &'a mut FontDb,
    tables: Vec<Table>,
    td: Vec<TableData>,
    root: FrameData,
    /// Each block's layout from the last time it was laid out (cells are laid out several times).
    out: Vec<Option<BlockLayout>>,
    /// The document's default text option's wrap mode, which layoutTable switches to WrapAnywhere
    /// while it redoes a table that overflows.
    wrap: WrapMode,
}

impl Layouter<'_> {
    fn cell_at(&self, t: usize, row: i32, col: i32) -> usize {
        let tb = &self.tables[t];
        tb.grid[(row * tb.cols + col) as usize]
    }

    /// adjacentCell.
    fn adjacent_cell(&self, t: usize, cell: usize, edge: usize) -> Option<usize> {
        let c = &self.tables[t].cells[cell];
        let (dr, dc) = match edge {
            LEFT => (0, -1),
            RIGHT => (0, c.col_span),
            TOP => (-1, 0),
            _ => (c.row_span, 0),
        };
        let (row, col) = (c.row + dr, c.col + dc);
        let tb = &self.tables[t];
        if col < 0 || row < 0 || col >= tb.cols || row >= tb.rows {
            None
        } else {
            Some(self.cell_at(t, row, col))
        }
    }

    /// sharesAxis.
    fn shares_axis(&self, t: usize, cell: usize, edge: usize, other: usize, other_edge: usize) -> bool {
        let (c, o) = (&self.tables[t].cells[cell], &self.tables[t].cells[other]);
        match edge {
            TOP => c.row == o.row + if other_edge == BOTTOM { o.row_span } else { 0 },
            BOTTOM => c.row + c.row_span == o.row + if other_edge == TOP { 0 } else { o.row_span },
            LEFT => c.col == o.col + if other_edge == RIGHT { o.col_span } else { 0 },
            _ => c.col + c.col_span == o.col + if other_edge == LEFT { 0 } else { o.col_span },
        }
    }

    /// cellEdgeData's width (layout reads only the width).
    fn cell_edge_width(&self, t: usize, cell: Option<usize>, edge: usize) -> f64 {
        let Some(cell) = cell else { return 0.0 };
        let tb = &self.tables[t];
        let c = &tb.cells[cell];
        let i = TBLR[edge];
        if c.format.has(prop::TABLE_CELL_BORDER_STYLE_TBLR[i]) {
            match c.format.get(prop::TABLE_CELL_BORDER_TBLR[i]) {
                Some(v) => v.to_real(),
                None => 3.0,
            }
        } else if self.td[t].draw_grid {
            let outermost = (edge == LEFT && c.col == 0)
                || (edge == TOP && c.row == 0)
                || (edge == RIGHT && c.col + c.col_span >= tb.cols)
                || (edge == BOTTOM && c.row + c.row_span >= tb.rows);
            let border = tb.format.double(prop::FRAME_BORDER);
            if outermost && border > 1.0 { border } else { 1.0 }
        } else {
            0.0
        }
    }

    /// axisEdgeData's width: the widest of the cell's edge and the edges it meets.
    fn axis_edge_width(&self, t: usize, cell: usize, edge: usize) -> f64 {
        let mut w = self.cell_edge_width(t, Some(cell), edge);
        if !self.td[t].border_collapse {
            return w;
        }
        let ac = self.adjacent_cell(t, cell, edge);
        w = w.max(self.cell_edge_width(t, ac, adjacent_edge(edge)));
        if let Some(ac) = ac {
            let third = match edge {
                TOP | BOTTOM => !self.shares_axis(t, cell, LEFT, ac, LEFT),
                _ => !self.shares_axis(t, cell, TOP, ac, TOP),
            };
            if third {
                let c3 = self.adjacent_cell(t, ac, adjacent_edge(edge));
                w = w.max(self.cell_edge_width(t, c3, edge));
            }
        }
        w
    }

    /// paddingProperty.
    fn padding_property(&self, t: usize, cell: usize, edge: usize) -> Fixed {
        match self.tables[t].cells[cell].format.get(prop::TABLE_CELL_PADDING_TBLR[TBLR[edge]]) {
            None => self.td[t].cell_padding,
            Some(v) => Fixed::from_real(v.to_real()),
        }
    }

    /// topPadding, bottomPadding, leftPadding, rightPadding: the padding plus cellBorderWidth.
    fn padding(&self, t: usize, cell: usize, edge: usize) -> Fixed {
        let mut w = self.axis_edge_width(t, cell, edge);
        if self.td[t].border_collapse {
            w /= 2.0;
        }
        self.padding_property(t, cell, edge) + Fixed::from_real(w)
    }

    /// QTextTableData::cellPosition(table, cell).
    fn cell_position(&self, t: usize, cell: usize) -> (Fixed, Fixed) {
        let c = &self.tables[t].cells[cell];
        let td = &self.td[t];
        let offset = td.cell_vertical_offsets[(c.col + c.row * td.widths.len() as i32) as usize];
        (td.column_positions[c.col as usize] + self.padding(t, cell, LEFT), td.row_positions[c.row as usize] + offset + self.padding(t, cell, TOP))
    }

    /// The sum frameBoundingRect and blockBoundingRect make: each enclosing table's position plus
    /// the position of the cell the position is in.
    fn offset(&self, mut owner: Option<(usize, usize)>) -> (f64, f64) {
        let (mut x, mut y) = (0.0, 0.0);
        while let Some((t, c)) = owner {
            let (cx, cy) = self.cell_position(t, c);
            let p = self.td[t].fd.position;
            x += p.0.to_real() + cx.to_real();
            y += p.1.to_real() + cy.to_real();
            owner = self.tables[t].parent;
        }
        (x, y)
    }

    /// flowPosition.
    fn flow_position(&self, item: Option<&Child>) -> Fixed {
        match item {
            None => Fixed::ZERO,
            Some(Child::Table(t)) => self.td[*t].fd.position.1,
            Some(Child::Block(b)) => {
                let l = self.out[*b].as_ref().expect("laid out");
                Fixed::from_real(l.lines.first().map_or(l.y, |line| line.y))
            }
        }
    }

    /// layoutFlow. `width` is 0 for the root frame and the cell's width in a cell.
    fn item_pos(&self, item: Child) -> i64 {
        match item {
            Child::Block(i) => self.block_pos[i],
            Child::Table(t) => self.table_pos[t],
        }
    }

    /// layoutFlow. `lazy` is Some for the root frame, which keeps checkpoints, resumes from one
    /// and stops once a step's worth of the document is laid out (qtextdocumentlayout.cpp
    /// 3075-3150, 3365-3388).
    fn layout_flow(&mut self, items: &[Child], ls: &mut LayoutStruct, width: Fixed, mut lazy: Option<&mut Lazy>) -> Result<(), Unsupported> {
        let doc = self.doc;
        let mut previous: Option<Child> = None;
        let mut maximum_block_width = Fixed::ZERO;
        let mut start = 0;
        if let Some(lz) = lazy.as_deref_mut() {
            let mut redo = lz.full || lz.checkpoints.is_empty();
            if !redo {
                // lower_bound on positionInFrame, then the checkpoint before it.
                match lz.checkpoints.iter().position(|c| c.position >= lz.from) {
                    Some(mut k) => {
                        k = k.saturating_sub(1);
                        let c = lz.checkpoints[k];
                        ls.y = c.y;
                        ls.frame_y = c.frame_y;
                        ls.minimum_width = c.minimum_width;
                        ls.maximum_width = c.maximum_width;
                        ls.contents_width = c.contents_width;
                        if ls.page_height > Fixed::ZERO {
                            // currentPage divides with QFixed's rounding, so a y within 1/128 of a
                            // page above a page break counts as the next page.
                            ls.page_bottom = ls.page_height.mul_int(ls.current_page() + 1) - ls.page_bottom_margin;
                        }
                        // frameIteratorForTextPosition: the child that holds the position.
                        start = items.iter().rposition(|&it| self.item_pos(it) <= c.position).unwrap_or(0);
                        lz.checkpoints.truncate(k + 1);
                        if k != 0 && start > 0 {
                            previous = Some(items[start - 1]);
                        }
                    }
                    None => redo = true,
                }
            }
            if redo {
                lz.checkpoints.clear();
                lz.checkpoints.push(CheckPoint { y: ls.y, frame_y: ls.frame_y, position: 0, minimum_width: ls.minimum_width, maximum_width: ls.maximum_width, contents_width: ls.contents_width });
            }
        }
        let mut stopped = false;
        for (k, &item) in items.iter().enumerate().skip(start) {
            if ls.absolute_y() >= FIXED_MAX {
                break;
            }
            if let Some(lz) = lazy.as_deref_mut() {
                let doc_pos = self.item_pos(item);
                let last = lz.checkpoints.last().expect("a checkpoint");
                if (ls.y - last.y).abs() > Fixed::from_int(2000) {
                    let (left, right) = ls.float_margins(ls.y);
                    if left == ls.x_left && right == ls.x_right {
                        lz.checkpoints.push(CheckPoint { y: ls.y, frame_y: ls.frame_y, position: doc_pos, minimum_width: ls.minimum_width, maximum_width: ls.maximum_width, contents_width: ls.contents_width });
                        if lz.current != -1 && doc_pos > lz.current + lz.step {
                            stopped = true;
                            break;
                        }
                    }
                }
            }
            match item {
                Child::Table(t) => {
                    let fformat = self.tables[t].format.clone();
                    if fformat.page_break_policy() & page_break::ALWAYS_BEFORE != 0 {
                        ls.new_page();
                    }
                    let (mut left, mut right) = ls.float_margins(ls.y);
                    left = left.max(ls.x_left);
                    right = right.min(ls.x_right);
                    if right - left < self.td[t].fd.size.0 {
                        ls.y = ls.find_y(ls.y, self.td[t].fd.size.0);
                        (left, right) = ls.float_margins(ls.y);
                    }
                    let mut pos = (left, ls.y);
                    let align = fformat.int(prop::BLOCK_ALIGNMENT) & 0x1f;
                    self.td[t].fd.position = pos;
                    self.layout_child_table(t, width, ls.frame_y)?;
                    let absolute_child_pos = pos.1 + self.td[t].row_positions[0] + ls.frame_y;
                    // Drop the whole table to the next page if its first row is on the next page.
                    if absolute_child_pos > ls.page_bottom {
                        ls.new_page();
                        pos.1 = ls.y;
                        self.td[t].fd.position = pos;
                        self.layout_child_table(t, width, ls.frame_y)?;
                    }
                    let size = self.td[t].fd.size;
                    if right - left > size.0 {
                        if align & 0x2 != 0 {
                            pos.0 += ls.x_right - size.0;
                        } else if align & 0x4 != 0 {
                            pos.0 += (ls.x_right - size.0).div_int(2);
                        }
                    }
                    self.td[t].fd.position = pos;
                    ls.y += size.1;
                    let page = ls.current_page();
                    ls.page_bottom = ls.page_height.mul_int(page + 1) - ls.page_bottom_margin;
                    if fformat.page_break_policy() & page_break::ALWAYS_AFTER != 0 {
                        ls.new_page();
                    }
                    ls.minimum_width = ls.minimum_width.max(self.td[t].fd.minimum_width);
                    ls.maximum_width = ls.maximum_width.min(self.td[t].fd.maximum_width);
                }
                Child::Block(i) => {
                    let last = previous.filter(|_| k > 0);
                    let b = &doc.blocks[i];
                    let bf = &b.format;
                    if bf.page_break_policy() & page_break::ALWAYS_BEFORE != 0 {
                        ls.new_page();
                    }
                    let (orig_y, orig_page_bottom, orig_maximum_width) = (ls.y, ls.page_bottom, ls.maximum_width);
                    ls.maximum_width = Fixed::ZERO;
                    // Only a block counts as the previous block: after a table there is none.
                    let previous_format = match last {
                        Some(Child::Block(j)) => Some(&doc.blocks[j].format),
                        _ => None,
                    };
                    // A block before layoutFrom keeps its lines and is only moved, unless it would
                    // now cross a page boundary (layoutBlock's relayout condition).
                    let moved = match (lazy.as_deref(), &self.out[i]) {
                        (Some(lz), Some(old)) if !lz.full && self.block_pos[i] + b.text.len() as i64 + 1 <= lz.from => move_block(doc, b, previous_format, ls, old),
                        _ => None,
                    };
                    let mut l = match moved {
                        Some(l) => l,
                        None => layout_block(doc, i, b, previous_format, ls, self.db, self.wrap)?,
                    };
                    let next_is_table = matches!(items.get(k + 1), Some(Child::Table(_)));
                    if next_is_table && b.text.is_empty() && !bf.has(prop::BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH) && !bf.has(prop::BACKGROUND_BRUSH) {
                        // isEmptyBlockBeforeTable: hide it in the table's border.
                        let last_bottom = match last {
                            Some(Child::Block(j)) => doc.blocks[j].format.double(prop::BLOCK_BOTTOM_MARGIN),
                            _ => 0.0,
                        };
                        ls.y = orig_y + Fixed::from_real(last_bottom.max(bf.double(prop::BLOCK_TOP_MARGIN)));
                        ls.page_bottom = orig_page_bottom;
                    } else {
                        if let Some(Child::Table(t)) = last {
                            if b.text.is_empty() {
                                // isEmptyBlockAfterTable: hide it at the table's bottom right.
                                let fd = &self.td[t].fd;
                                let (_, rect_height) = bounding_rect_y(&l);
                                let new_y = (fd.position.1 + fd.size.1).to_real() - rect_height;
                                for line in &mut l.lines {
                                    line.y += new_y - l.y;
                                }
                                l.x = (fd.position.0 + fd.size.0).to_real();
                                l.y = new_y;
                                ls.y = orig_y;
                                ls.page_bottom = orig_page_bottom;
                            } else if b.text[0] == 0x2028 {
                                return Err(Unsupported::Feature(i, "line separator after a table"));
                            }
                        }
                        if bf.page_break_policy() & page_break::ALWAYS_AFTER != 0 {
                            ls.new_page();
                        }
                    }
                    self.out[i] = Some(l);
                    maximum_block_width = maximum_block_width.max(ls.maximum_width);
                    ls.maximum_width = orig_maximum_width;
                }
            }
            previous = Some(item);
        }
        if let Some(lz) = lazy {
            if stopped {
                lz.current = lz.checkpoints.last().expect("a checkpoint").position;
            } else {
                lz.current = -1;
                lz.checkpoints.push(CheckPoint { y: ls.y, frame_y: Fixed::ZERO, position: i64::MAX, minimum_width: ls.minimum_width, maximum_width: ls.maximum_width, contents_width: ls.contents_width });
            }
        }
        if ls.maximum_width == FIXED_MAX && maximum_block_width > Fixed::ZERO {
            ls.maximum_width = maximum_block_width;
        } else {
            ls.maximum_width = ls.maximum_width.max(maximum_block_width);
        }
        if !ls.in_cell {
            // A float at the bottom of the frame may make it taller.
            for f in &ls.floats {
                if !f.layout_dirty {
                    ls.y = ls.y.max(f.y + f.info.height);
                }
            }
        }
        Ok(())
    }

    /// layoutFlow's call of layoutFrame for a child table: in a cell (width != 0) the cell's width,
    /// otherwise the width and height the table's format gives against its parent.
    fn layout_child_table(&mut self, t: usize, width: Fixed, parent_y: Fixed) -> Result<(), Unsupported> {
        if width != Fixed::ZERO {
            return self.layout_table_frame(t, width, Fixed::from_int(-1), parent_y);
        }
        let pd = match self.tables[t].parent {
            None => &self.root,
            Some((p, _)) => &self.td[p].fd,
        };
        let f = &self.tables[t].format;
        let value = |(ty, v): (i32, f64), max: f64| match ty {
            1 => v,
            2 => v * max / 100.0,
            _ => max,
        };
        let maximum_width = pd.contents_width.to_real().max(0.0);
        let frame_width = Fixed::from_real(value(f.length(prop::FRAME_WIDTH), maximum_width));
        let maximum_height = pd.contents_height;
        let h = f.length(prop::FRAME_HEIGHT);
        let frame_height = if maximum_height != Fixed::from_int(-1) || h.0 != 2 {
            Fixed::from_real(value(h, maximum_height.to_real()))
        } else {
            Fixed::from_int(-1)
        };
        self.layout_table_frame(t, frame_width, frame_height, parent_y)
    }

    /// layoutFrame(f, from, to, frameWidth, frameHeight, parentY) for a table.
    fn layout_table_frame(&mut self, t: usize, frame_width: Fixed, frame_height: Fixed, parent_y: Fixed) -> Result<(), Unsupported> {
        let f = &self.tables[t].format;
        let (tm, bm) = (round_real(f.frame_top_margin()), round_real(f.frame_bottom_margin()));
        let (lm, rm) = (round_real(f.frame_left_margin()), round_real(f.frame_right_margin()));
        let border = round_real(f.double(prop::FRAME_BORDER));
        let padding = round_real(f.double(prop::FRAME_PADDING));
        let (mut eff_top, mut eff_bottom) = match self.tables[t].parent {
            None => (self.root.effective_top_margin, self.root.effective_bottom_margin),
            Some((p, _)) => {
                let pd = &self.td[p];
                let extra = pd.cell_spacing + pd.fd.border + pd.cell_padding;
                (pd.fd.effective_top_margin + extra, pd.fd.effective_bottom_margin + extra)
            }
        };
        // Qt adds the top margin to both.
        eff_top += tm + border + padding;
        eff_bottom += tm + border + padding;
        let fd = &mut self.td[t].fd;
        (fd.top_margin, fd.bottom_margin, fd.left_margin, fd.right_margin) = (tm, bm, lm, rm);
        (fd.border, fd.padding) = (border, padding);
        (fd.effective_top_margin, fd.effective_bottom_margin) = (eff_top, eff_bottom);
        fd.contents_width = frame_width - (border + padding).mul_int(2) - lm - rm;
        fd.contents_height = if frame_height != Fixed::from_int(-1) {
            frame_height - (border + padding).mul_int(2) - tm - bm
        } else {
            frame_height
        };
        self.layout_table(t, parent_y)
    }

    /// layoutCell: lays out the cell's flow at `width` and returns the layout struct.
    fn layout_cell(&mut self, t: usize, cell: usize, width: Fixed, absolute_table_y: Fixed, with_page_breaks: bool) -> Result<LayoutStruct, Unsupported> {
        let top_padding = self.padding(t, cell, TOP);
        let (row, col) = (self.tables[t].cells[cell].row, self.tables[t].cells[cell].col);
        let mut ls = LayoutStruct::new(Fixed::ZERO, width);
        ls.in_cell = true;
        if with_page_breaks {
            ls.frame_y = absolute_table_y + self.td[t].row_positions[row as usize] + top_padding;
        }
        ls.page_height = Fixed::from_real(self.doc.page_height);
        if ls.page_height < Fixed::ZERO || !with_page_breaks {
            ls.page_height = FIXED_MAX;
        }
        let current_page = ls.current_page();
        let td = &self.td[t];
        ls.page_top_margin = td.fd.effective_top_margin + td.cell_spacing + td.fd.border + self.padding_property(t, cell, TOP);
        let header_row_count = self.tables[t].format.int(prop::TABLE_HEADER_ROW_COUNT);
        if td.border_collapse && header_row_count > 0 {
            let h = self.cell_at(t, header_row_count - 1, col);
            ls.page_top_margin += Fixed::from_real(self.axis_edge_width(t, h, BOTTOM) / 2.0);
        }
        ls.page_bottom_margin = td.fd.effective_bottom_margin + td.cell_spacing + td.effective_bottom_border + self.padding(t, cell, BOTTOM);
        ls.page_bottom = ls.page_height.mul_int(current_page + 1) - ls.page_bottom_margin;
        let page_top = ls.page_height.mul_int(current_page) + ls.page_top_margin - ls.frame_y;
        ls.y = ls.y.max(page_top);
        let items = std::mem::take(&mut self.tables[t].cells[cell].items);
        let r = self.layout_flow(&items, &mut ls, width, None);
        self.tables[t].cells[cell].items = items;
        r?;
        Ok(ls)
    }

    /// layoutTable (qtextdocumentlayout.cpp:2365-2836).
    fn layout_table(&mut self, t: usize, parent_y: Fixed) -> Result<(), Unsupported> {
        let (rows, columns) = (self.tables[t].rows, self.tables[t].cols);
        let fmt = self.tables[t].format.clone();
        let mut constraints = match fmt.get(prop::TABLE_COLUMN_WIDTH_CONSTRAINTS) {
            Some(crate::format::Value::Lengths(v)) => v.clone(),
            _ => vec![],
        };
        constraints.resize(columns as usize, (0, 0.0));

        let collapse = fmt.bool(prop::TABLE_BORDER_COLLAPSE);
        {
            let td = &mut self.td[t];
            td.border_collapse = collapse;
            td.border_cell = if collapse { Fixed::ZERO } else { td.fd.border };
            td.cell_spacing = round_real(if collapse { 0.0 } else { fmt.double(prop::TABLE_CELL_SPACING) });
            td.draw_grid = collapse && fmt.double(prop::FRAME_BORDER) >= 1.0;
            let b = td.fd.border;
            (td.effective_top_border, td.effective_bottom_border, td.effective_left_border, td.effective_right_border) = (b, b, b, b);
        }
        if collapse {
            // The widest borders of the outermost cells.
            let mut outer = [0.0f64; 4];
            let widest = |cell: usize, edge: usize, outer: &mut [f64; 4]| {
                let w = self.cell_edge_width(t, Some(cell), edge);
                if w > outer[edge] {
                    outer[edge] = w;
                }
            };
            for r in 0..rows {
                if r == 0 {
                    for c in 0..columns {
                        widest(self.cell_at(t, r, c), TOP, &mut outer);
                    }
                }
                if r == rows - 1 {
                    for c in 0..columns {
                        widest(self.cell_at(t, r, c), BOTTOM, &mut outer);
                    }
                }
                widest(self.cell_at(t, r, 0), LEFT, &mut outer);
                widest(self.cell_at(t, r, columns - 1), RIGHT, &mut outer);
            }
            let td = &mut self.td[t];
            td.effective_top_border = round_real(outer[TOP] / 2.0);
            td.effective_bottom_border = round_real(outer[BOTTOM] / 2.0);
            td.effective_left_border = round_real(outer[LEFT] / 2.0);
            td.effective_right_border = round_real(outer[RIGHT] / 2.0);
        }
        self.td[t].cell_padding = Fixed::from_real(fmt.double(prop::TABLE_CELL_PADDING));
        let (left_margin, right_margin, top_margin) = {
            let td = &self.td[t];
            (
                td.fd.left_margin + td.fd.padding + td.effective_left_border,
                td.fd.right_margin + td.fd.padding + td.effective_right_border,
                td.fd.top_margin + td.fd.padding + td.effective_top_border,
            )
        };
        let absolute_table_y = parent_y + self.td[t].fd.position.1;
        let old_wrap = self.wrap;
        let cell_spacing = self.td[t].cell_spacing;
        let n = columns as usize;
        let (mut min_widths, mut max_widths);
        loop {
            // recalc_minmax_widths:
            let (border_cell, border) = (self.td[t].border_cell, self.td[t].fd.border);
            let mut remaining = self.td[t].fd.contents_width;
            remaining -= border_cell.mul_int(columns * 2);
            remaining -= cell_spacing.mul_int(columns - 1);
            remaining -= cell_spacing.mul_int(2);
            if collapse {
                remaining -= self.td[t].effective_left_border;
                remaining -= self.td[t].effective_right_border;
            }
            let initial_total_width = remaining;
            let mut widths = vec![Fixed::ZERO; n];
            min_widths = vec![Fixed::from_int(1); n];
            max_widths = vec![FIXED_MAX; n];
            for i in 0..columns {
                for row in 0..rows {
                    let cell = self.cell_at(t, row, i);
                    let (ccol, cspan) = (self.tables[t].cells[cell].col, self.tables[t].cells[cell].col_span);
                    if cspan > 1 && i != ccol {
                        continue;
                    }
                    let width_padding = self.padding(t, cell, LEFT) + self.padding(t, cell, RIGHT);
                    let ls = self.layout_cell(t, cell, FIXED_MAX, absolute_table_y, false)?;
                    let mut to_distribute = ls.minimum_width + width_padding;
                    for k in 0..cspan {
                        let col = (i + k) as usize;
                        let w = to_distribute.div_int(cspan - k);
                        min_widths[col] = min_widths[col].max(w).ceil();
                        to_distribute -= min_widths[col];
                        if to_distribute <= Fixed::ZERO {
                            break;
                        }
                    }
                    let mut max_w = max_widths[i as usize];
                    if ls.maximum_width != FIXED_MAX {
                        max_w = if max_w == FIXED_MAX { ls.maximum_width + width_padding } else { max_w.max(ls.maximum_width + width_padding) };
                    }
                    if max_w == FIXED_MAX {
                        continue;
                    }
                    max_w = max_w.ceil();
                    to_distribute = max_w;
                    for k in 0..cspan {
                        let col = (i + k) as usize;
                        let mut w = to_distribute.div_int(cspan - k);
                        if max_widths[col] != FIXED_MAX {
                            w = max_widths[col].max(w);
                        }
                        max_widths[col] = min_widths[col].max(w);
                        to_distribute -= max_widths[col];
                        if to_distribute <= Fixed::ZERO {
                            break;
                        }
                    }
                }
            }

            // Fixed widths, total percentage and variable columns.
            let mut total_percentage = Fixed::ZERO;
            let mut variable_cols = 0;
            let mut total_min_width = Fixed::ZERO;
            for i in 0..n {
                match constraints[i].0 {
                    1 => {
                        widths[i] = Fixed::from_real(constraints[i].1).max(min_widths[i]);
                        min_widths[i] = widths[i];
                        remaining -= widths[i];
                    }
                    2 => total_percentage += Fixed::from_real(constraints[i].1),
                    _ => {
                        variable_cols += 1;
                        widths[i] = min_widths[i];
                        remaining -= min_widths[i];
                    }
                }
                total_min_width += min_widths[i];
            }
            {
                let total_percentaged_width = (initial_total_width * total_percentage).div_int(100);
                let mut remaining_min_widths = total_min_width;
                for i in 0..n {
                    remaining_min_widths -= min_widths[i];
                    if constraints[i].0 == 2 {
                        let allotted = Fixed::from_real(constraints[i].1);
                        let percent_width = total_percentaged_width * allotted / total_percentage;
                        let max_width = remaining - remaining_min_widths;
                        widths[i] = if percent_width >= min_widths[i] && max_width > min_widths[i] {
                            min_widths[i].max(max_width.min(percent_width))
                        } else {
                            min_widths[i]
                        };
                        remaining -= widths[i];
                    }
                }
            }
            if variable_cols > 0 && remaining > Fixed::ZERO {
                let proper: Vec<usize> = (0..n).filter(|&i| constraints[i].0 == 0 && max_widths[i] != FIXED_MAX).collect();
                let mut last_remaining = remaining;
                while remaining > Fixed::ZERO {
                    for (k, &col) in proper.iter().enumerate() {
                        let cols_left = (proper.len() - k) as i32;
                        let w = (max_widths[col] - widths[col]).min(remaining.div_int(cols_left));
                        widths[col] += w;
                        remaining -= w;
                    }
                    if remaining == last_remaining {
                        break;
                    }
                    last_remaining = remaining;
                }
                if remaining > Fixed::ZERO && fmt.length(prop::FRAME_WIDTH).0 != 0 {
                    let per = remaining.div_int(variable_cols);
                    for col in 0..n {
                        if constraints[col].0 == 0 {
                            widths[col] += per;
                        }
                    }
                }
            }
            // Round the widths, carrying each rounding error to the next column.
            let mut error = Fixed::ZERO;
            for w in widths.iter_mut() {
                let orig = *w;
                *w = (*w - error).round();
                error = *w - orig;
            }
            let mut column_positions = vec![Fixed::ZERO; n];
            column_positions[0] = left_margin + cell_spacing + border;
            for i in 1..n {
                column_positions[i] = column_positions[i - 1] + widths[i - 1] + border_cell.mul_int(2) + cell_spacing;
            }
            let padding = self.td[t].fd.padding;
            let contents_width = column_positions[n - 1] + widths[n - 1] + padding + border + cell_spacing - left_margin;
            self.td[t].widths = widths;
            self.td[t].column_positions = column_positions;
            if self.wrap == WrapMode::WrapAtWordBoundaryOrAnywhere && contents_width > self.td[t].fd.contents_width {
                // The table overflows: redo it with WrapAnywhere.
                self.wrap = WrapMode::WrapAnywhere;
                continue;
            }
            self.td[t].fd.contents_width = contents_width;
            break;
        }
        self.wrap = old_wrap;

        let rows_u = rows as usize;
        {
            let td = &mut self.td[t];
            td.heights = vec![Fixed::ZERO; rows_u];
            td.row_positions = vec![Fixed::ZERO; rows_u];
            td.row_positions[0] = top_margin + cell_spacing + td.fd.border;
        }
        let mut have_row_spanned_cells = false;
        let mut cell_heights: Vec<Fixed> = vec![];
        let mut page_height = Fixed::from_real(self.doc.page_height);
        if page_height <= Fixed::ZERO {
            page_height = FIXED_MAX;
        }
        let mut height_to_distribute = vec![Fixed::ZERO; n];
        self.td[t].header_height = Fixed::ZERO;
        let header_row_count = fmt.int(prop::TABLE_HEADER_ROW_COUNT).min(rows - 1);
        let original_top_margin = self.td[t].fd.effective_top_margin;
        let mut has_dropped_table = false;
        let mut r = 0;
        'rows: while r < rows {
            let ru = r as usize;
            {
                let td = &mut self.td[t];
                if r > 0 {
                    td.row_positions[ru] = td.row_positions[ru - 1] + td.heights[ru - 1] + td.border_cell + cell_spacing + td.border_cell;
                }
            }
            let (eff_top, eff_bottom, border) = (self.td[t].fd.effective_top_margin, self.td[t].fd.effective_bottom_margin, self.td[t].fd.border);
            let table_start_page = (absolute_table_y / page_height).truncate();
            let current_page = ((self.td[t].row_positions[ru] + absolute_table_y) / page_height).truncate();
            let page_bottom = page_height.mul_int(current_page + 1) - eff_bottom - absolute_table_y - cell_spacing - border;
            let page_top = page_height.mul_int(current_page) + eff_top - absolute_table_y + cell_spacing + border;
            let next_page_top = page_top + page_height;
            {
                let rp = &mut self.td[t].row_positions;
                if rp[ru] > page_bottom {
                    rp[ru] = next_page_top;
                } else if rp[ru] < page_top {
                    rp[ru] = page_top;
                }
            }
            let mut drop_row_to_next_page = true;
            let cell_count_before_row = cell_heights.len();
            let mut drop_distance = Fixed::ZERO;
            loop {
                // relayout:
                let row_start_page = ((self.td[t].row_positions[ru] + absolute_table_y) / page_height).truncate();
                if r <= header_row_count && row_start_page > table_start_page && !has_dropped_table {
                    // A header row or the first row starts on the next page: drop the whole header.
                    self.td[t].row_positions[0] = next_page_top;
                    cell_heights.clear();
                    self.td[t].fd.effective_top_margin = original_top_margin;
                    has_dropped_table = true;
                    r = 0;
                    continue 'rows;
                }
                let mut row_cell_count = 0;
                for c in 0..columns {
                    let cell = self.cell_at(t, r, c);
                    let cl = &self.tables[t].cells[cell];
                    let (crow, ccol, rspan, cspan) = (cl.row, cl.col, cl.row_span, cl.col_span);
                    if cspan > 1 && ccol != c {
                        continue;
                    }
                    if rspan > 1 {
                        have_row_spanned_cells = true;
                        if crow != r {
                            // The last row gets all the remaining space.
                            if crow + rspan - 1 == r {
                                let h = &mut self.td[t].heights[ru];
                                *h = (*h).max(height_to_distribute[c as usize] - drop_distance).round();
                            }
                            continue;
                        }
                    }
                    let top_padding = self.padding(t, cell, TOP);
                    let bottom_padding = self.padding(t, cell, BOTTOM);
                    let width_padding = self.padding(t, cell, LEFT) + self.padding(t, cell, RIGHT);
                    row_cell_count += 1;
                    let td = &self.td[t];
                    let last = (c + cspan - 1) as usize;
                    let cell_width = td.column_positions[last] + td.widths[last] - td.column_positions[c as usize];
                    let ls = self.layout_cell(t, cell, cell_width - width_padding, absolute_table_y, true)?;
                    let height = (ls.y + bottom_padding + top_padding).round();
                    if rspan > 1 {
                        height_to_distribute[c as usize] = height + drop_distance;
                    } else {
                        let h = &mut self.td[t].heights[ru];
                        *h = (*h).max(height);
                    }
                    cell_heights.push(ls.y);
                    let first = self.tables[t].cells[cell].items.first().copied();
                    let child_pos = self.td[t].row_positions[ru] + top_padding + self.flow_position(first.as_ref());
                    if child_pos < page_bottom {
                        drop_row_to_next_page = false;
                    }
                }
                if row_cell_count > 0 && drop_row_to_next_page {
                    let td = &mut self.td[t];
                    drop_distance = next_page_top - td.row_positions[ru];
                    td.row_positions[ru] = next_page_top;
                    td.heights[ru] = Fixed::ZERO;
                    drop_row_to_next_page = false;
                    cell_heights.truncate(cell_count_before_row);
                    if r > header_row_count {
                        td.heights[ru - 1] = page_bottom - td.row_positions[ru - 1];
                    }
                    continue;
                }
                break;
            }
            let td = &mut self.td[t];
            if have_row_spanned_cells {
                let effective_height = td.heights[ru] + td.border_cell + cell_spacing + td.border_cell;
                for h in height_to_distribute.iter_mut() {
                    *h = (*h - effective_height - drop_distance).max(Fixed::ZERO);
                }
            }
            if r == header_row_count - 1 {
                let mut header_height = td.row_positions[ru] + td.heights[ru] - td.row_positions[0] + td.cell_spacing + td.border_cell.mul_int(2);
                header_height -= header_height.mul_int((header_height / page_height).truncate());
                td.header_height = header_height;
                td.fd.effective_top_margin += header_height;
            }
            r += 1;
        }
        self.td[t].fd.effective_top_margin = original_top_margin;

        // Vertical offsets for vertical alignment.
        let mut offsets = vec![Fixed::ZERO; rows_u * n];
        let mut cell_index = 0;
        for r in 0..rows {
            for c in 0..columns {
                let cell = self.cell_at(t, r, c);
                let cl = &self.tables[t].cells[cell];
                if cl.row != r || cl.col != c {
                    continue;
                }
                let td = &self.td[t];
                let last = (r + cl.row_span - 1) as usize;
                let available = td.row_positions[last] + td.heights[last] - td.row_positions[r as usize];
                let cell_height = cell_heights[cell_index] + self.padding(t, cell, TOP) + self.padding(t, cell, BOTTOM);
                cell_index += 1;
                let offset = match cl.format.int(prop::TEXT_VERTICAL_ALIGNMENT) {
                    3 => (available - cell_height).div_int(2),
                    5 => available - cell_height,
                    _ => Fixed::ZERO,
                };
                for rd in 0..cl.row_span {
                    for cd in 0..cl.col_span {
                        offsets[((c + cd) + (r + rd) * columns) as usize] = offset;
                    }
                }
            }
        }
        let td = &mut self.td[t];
        td.cell_vertical_offsets = offsets;
        let (bc2, border) = (td.border_cell.mul_int(2), td.fd.border);
        let mut minimum_width = td.column_positions[0];
        for w in &min_widths {
            minimum_width += *w + bc2 + cell_spacing;
        }
        minimum_width += right_margin - border;
        let mut maximum_width = td.column_positions[0];
        for w in &max_widths {
            if *w != FIXED_MAX {
                maximum_width += *w + bc2 + cell_spacing;
            }
        }
        maximum_width += right_margin - border;
        (td.fd.minimum_width, td.fd.maximum_width) = (minimum_width, maximum_width);
        // updateTableSize.
        let fd = &td.fd;
        let effective_top_margin = fd.top_margin + td.effective_top_border + fd.padding;
        let effective_bottom_margin = fd.bottom_margin + td.effective_bottom_border + fd.padding;
        let effective_left_margin = fd.left_margin + td.effective_left_border + fd.padding;
        let effective_right_margin = fd.right_margin + td.effective_right_border + fd.padding;
        let height = if fd.contents_height == Fixed::from_int(-1) {
            td.row_positions[rows_u - 1] + td.heights[rows_u - 1] + fd.padding + fd.border + cell_spacing + effective_bottom_margin
        } else {
            effective_top_margin + fd.contents_height + effective_bottom_margin
        };
        let width = effective_left_margin + fd.contents_width + effective_right_margin;
        td.fd.size = (width, height);
        Ok(())
    }
}

/// QTextLayout::boundingRect's y and height for a block's lines.
/// Line y is relative to the layout here; the maximum starts at 0, as Qt's QFixed does.
fn bounding_rect_y(l: &BlockLayout) -> (f64, f64) {
    let Some(first) = l.lines.first() else { return (0.0, 0.0) };
    let ymin = l.lines.iter().map(|x| x.y - l.y).fold(first.y - l.y, f64::min);
    let ymax = l.lines.iter().map(|x| x.y - l.y + x.height).fold(0.0, f64::max);
    (ymin, ymax - ymin)
}

/// A table's frameBoundingRect.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRect {
    pub object: i32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A floating image: the block holding its object character, its object index, and its
/// frame's rect in document coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct FloatRect {
    pub block: usize,
    pub object: i32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// QTextDocumentLayout::pageCount after the app's setup: the whole document laid out.
pub fn layout(doc: &Document, db: &mut FontDb) -> Result<DocumentLayout, Unsupported> {
    let (root_items, tables, owners) = frame_tree(doc)?;
    let n = tables.len();
    let mut block_pos = Vec::with_capacity(doc.blocks.len());
    let mut p = 0i64;
    for b in &doc.blocks {
        block_pos.push(p);
        p += b.text.len() as i64 + 1;
    }
    // A table's firstPosition is its first cell's first block: the first block inside it.
    let mut table_pos = vec![i64::MAX; n];
    for (i, owner) in owners.iter().enumerate() {
        let mut o = owner.map(|(t, _)| t);
        while let Some(t) = o {
            table_pos[t] = table_pos[t].min(block_pos[i]);
            o = tables[t].parent.map(|(pt, _)| pt);
        }
    }
    let mut lo = Layouter { doc, block_pos, table_pos, db, tables, td: vec![TableData::default(); n], root: FrameData::default(), out: vec![None; doc.blocks.len()], wrap: WrapMode::WrapAtWordBoundaryOrAnywhere };

    let ff = &doc.root_frame;
    // layoutFrame(root): width is the page width (QTextLength variable), height -1.
    let width = Fixed::from_real(doc.page_width.max(0.0));
    let tm = round_real(ff.frame_top_margin());
    let bm = round_real(ff.frame_bottom_margin());
    let lm = round_real(ff.frame_left_margin());
    let rm = round_real(ff.frame_right_margin());
    let border = round_real(ff.double(prop::FRAME_BORDER));
    let padding = round_real(ff.double(prop::FRAME_PADDING));
    let new_contents_width = width - (border + padding) - (border + padding) - lm - rm;
    lo.root.effective_top_margin = tm + border + padding;
    lo.root.effective_bottom_margin = bm + border + padding;
    lo.root.contents_width = new_contents_width;
    lo.root.contents_height = Fixed::from_int(-1);
    let x_left = lm + border + padding;
    let mut ls = LayoutStruct::new(x_left, x_left + new_contents_width);
    ls.y = tm + border + padding;
    ls.page_height = Fixed::from_real(doc.page_height);
    ls.page_top_margin = lo.root.effective_top_margin;
    ls.page_bottom_margin = lo.root.effective_bottom_margin;
    if ls.page_height < Fixed::ZERO {
        ls.page_height = FIXED_MAX;
    }
    let current_page = if ls.page_height == Fixed::ZERO { 0 } else { (ls.frame_y / ls.page_height).truncate() };
    ls.page_bottom = ls.page_height * Fixed::from_int(current_page + 1) - ls.page_bottom_margin;

    // The layout object is created at pageCount (the app calls nothing before it that makes one):
    // setLayout's documentChanged(0, 0, length) runs layoutStep, one step of 1000 positions, and
    // pageCount's ensureLayoutFinished then lays out the rest in steps of 2000, each doLayout
    // resuming from the checkpoint before the last (qtextdocumentlayout.cpp 3759-3800, 3991-4023).
    // Only the first call has fullLayout: the root frame's margins and width are unchanged after.
    let fresh = ls.clone();
    let mut lz = Lazy { checkpoints: vec![], current: 0, step: 1000, from: 0, full: true };
    let mut floats: Vec<FloatFrame> = vec![];
    for target in [1000, i64::MAX] {
        while lz.current != -1 && lz.current < target {
            lz.from = lz.current;
            ls = fresh.clone();
            // markFrames: float frames at or after layoutFrom are dirty until positioned again.
            for f in &mut floats {
                if lo.block_pos[f.info.block] >= lz.from {
                    f.layout_dirty = true;
                }
            }
            ls.floats = std::mem::take(&mut floats);
            lo.layout_flow(&root_items, &mut ls, Fixed::ZERO, Some(&mut lz))?;
            floats = std::mem::take(&mut ls.floats);
            lz.full = false;
        }
        lz.step = 2000;
    }
    ls.floats = floats;

    let height = ls.y + border + padding + bm;
    let page_count = if doc.page_height < 0.0 { 1 } else { (height.to_real() / doc.page_height).ceil() as i32 };
    let mut blocks: Vec<BlockLayout> = std::mem::take(&mut lo.out).into_iter().map(|b| b.expect("every block laid out")).collect();
    for (b, owner) in blocks.iter_mut().zip(&owners) {
        let (x, y) = lo.offset(*owner);
        b.rect = (b.x + x, b.y + y);
    }
    let frames = (0..n)
        .map(|t| {
            let (x, y) = lo.offset(Some((t, 0)));
            let size = lo.td[t].fd.size;
            FrameRect { object: lo.tables[t].object, x, y, width: size.0.to_real(), height: size.1.to_real() }
        })
        .collect();
    // Floats are refused inside table cells, so every one is the root frame's, whose position
    // is (0, 0).
    let floats = ls
        .floats
        .iter()
        .map(|f| FloatRect {
            block: f.info.block,
            object: f.info.object,
            x: f.x.to_real(),
            y: f.y.to_real(),
            width: f.info.width.to_real(),
            height: f.info.height.to_real(),
        })
        .collect();
    let tables = (0..n)
        .map(|t| {
            let (tb, td) = (&lo.tables[t], &lo.td[t]);
            let cells = tb
                .cells
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let (r, col, rs, cs) = (c.row as usize, c.col as usize, c.row_span as usize, c.col_span as usize);
                    let x = td.column_positions[col];
                    let y = td.row_positions[r];
                    let w = td.column_positions[col + cs - 1] + td.widths[col + cs - 1] - x;
                    let h = td.row_positions[r + rs - 1] + td.heights[r + rs - 1] - y;
                    CellDraw {
                        row: c.row,
                        col: c.col,
                        row_span: c.row_span,
                        col_span: c.col_span,
                        rect: (x.to_real(), y.to_real(), w.to_real(), h.to_real()),
                        left_padding: lo.padding(t, i, LEFT).to_real(),
                        top_padding: lo.padding(t, i, TOP).to_real(),
                        vertical_offset: td.cell_vertical_offsets[col + r * td.widths.len()].to_real(),
                        format: c.format.clone(),
                    }
                })
                .collect();
            let fd = &td.fd;
            TableDraw {
                object: tb.object,
                parent: tb.parent,
                format: tb.format.clone(),
                position: (fd.position.0.to_real(), fd.position.1.to_real()),
                size: (fd.size.0.to_real(), fd.size.1.to_real()),
                top_margin: fd.top_margin.to_real(),
                bottom_margin: fd.bottom_margin.to_real(),
                left_margin: fd.left_margin.to_real(),
                right_margin: fd.right_margin.to_real(),
                border: fd.border.to_real(),
                effective_top_margin: fd.effective_top_margin.to_real(),
                effective_bottom_margin: fd.effective_bottom_margin.to_real(),
                cell_spacing: td.cell_spacing.to_real(),
                border_collapse: td.border_collapse,
                header_height: td.header_height.to_real(),
                draw_grid: td.draw_grid,
                rows: tb.rows,
                cols: tb.cols,
                grid: tb.grid.clone(),
                row_positions: td.row_positions.iter().map(|v| v.to_real()).collect(),
                cells,
            }
        })
        .collect();
    Ok(DocumentLayout { blocks, frames, floats, tables, owners, height: height.to_real(), page_count })
}

/// getLineHeightParams: (lineAdjustment, lineBreakHeight, lineHeight, lineBottom).
fn line_height_params(bf: &Format, l: &line::ScriptLine) -> (Fixed, Fixed, Fixed, Fixed) {
    height_params(bf, l.height().ceil().to_real(), l.ascent.to_real(), l.descent.to_real(), l.leading.to_real())
}

/// getLineHeightParams on a line already laid out: its height (ceiled), ascent, descent, leading.
fn height_params(bf: &Format, height: f64, ascent: f64, descent: f64, leading: f64) -> (Fixed, Fixed, Fixed, Fixed) {
    let raw_height = (ascent + descent + leading).ceil();
    let line_height = Fixed::from_real(bf.line_height(raw_height, 1.0));
    let line_bottom = Fixed::from_real(bf.line_height(height, 1.0));
    match bf.int(prop::LINE_HEIGHT_TYPE) {
        crate::format::line_height::FIXED => {
            let adj = Fixed::from_real(ascent + leading.max(0.0)) - (line_height * Fixed::from_int(4)).div_int(5);
            (adj, line_bottom, line_height, line_bottom)
        }
        crate::format::line_height::MINIMUM => (Fixed::from_real(height) - line_height, line_bottom, line_height, line_bottom),
        _ => (Fixed::ZERO, Fixed::from_real(height), line_height, line_bottom),
    }
}

/// layoutBlock's other branch, for a block laid out in an earlier step that lies before
/// layoutFrom: its lines keep their breaks and x and are moved down the page, each checked once
/// against the page bottom (qtextdocumentlayout.cpp 3590-3611). None, with ls untouched, when
/// its old bounding rect would now cross the page bottom: Qt then lays it out again.
fn move_block(doc: &Document, b: &Block, previous: Option<&Format>, ls: &mut LayoutStruct, old: &BlockLayout) -> Option<BlockLayout> {
    let bf = &b.format;
    let orig_y = ls.y;
    if let Some(p) = previous {
        let margin = bf.double(prop::BLOCK_TOP_MARGIN).max(p.double(prop::BLOCK_BOTTOM_MARGIN));
        ls.y = ls.y + Fixed::from_real(margin);
    }
    // QTextLayout::boundingRect's height: line tops to line bottoms, a line's height being
    // ascent + descent + max(leading, 0) (leading is included in a document's layouts).
    let mut ymin = FIXED_MAX;
    let mut ymax = Fixed::ZERO - FIXED_MAX;
    for l in &old.lines {
        let y = Fixed::from_real(l.y - old.y);
        ymin = ymin.min(y);
        ymax = ymax.max(y + Fixed::from_real(l.ascent) + Fixed::from_real(l.descent) + Fixed::from_real(l.leading).max(Fixed::ZERO));
    }
    let height = if old.lines.is_empty() { Fixed::ZERO } else { ymax - ymin };
    if ls.page_height != FIXED_MAX && ls.absolute_y() + Fixed::from_real(height.to_real()) > ls.page_bottom {
        ls.y = orig_y;
        return None;
    }
    let mut indent = bf.int(prop::BLOCK_INDENT) as f64;
    if let Some(list) = doc.object_for_format(bf) {
        indent += list.int(prop::LIST_INDENT) as f64;
    }
    let indent = if indent == 0.0 { Fixed::ZERO } else { Fixed::from_real(indent * doc.indent_width) };
    let rtl = text_direction(b);
    let total_left = Fixed::from_real(bf.double(prop::BLOCK_LEFT_MARGIN)) + if rtl { Fixed::ZERO } else { indent };
    let total_right = Fixed::from_real(bf.double(prop::BLOCK_RIGHT_MARGIN)) + if rtl { indent } else { Fixed::ZERO };
    let pos = (ls.x_left.to_real(), ls.y.to_real());
    let mut bottom = Fixed::ZERO;
    let mut lines = Vec::with_capacity(old.lines.len());
    for l in &old.lines {
        ls.contents_width = ls.contents_width.max(Fixed::from_real(l.x + l.natural_text_width) + total_right);
        let (adj, break_height, line_height, line_bottom) = height_params(bf, l.height, l.ascent, l.descent, l.leading);
        let mut nl = l.clone();
        if ls.page_height != FIXED_MAX {
            if ls.absolute_y() + break_height > ls.page_bottom {
                ls.new_page();
            }
            nl.y = (ls.y - adj).to_real();
        } else {
            nl.y = pos.1 + (l.y - old.y);
        }
        lines.push(nl);
        bottom = ls.y + line_bottom;
        ls.y = ls.y + line_height;
    }
    ls.y = ls.y.max(bottom);
    let margins = total_left + total_right;
    ls.minimum_width = ls.minimum_width.max(Fixed::from_real(old.min_width) + margins);
    let max_w = Fixed::from_real(old.max_width) + margins;
    if max_w > Fixed::ZERO {
        ls.maximum_width = if ls.maximum_width == FIXED_MAX { max_w } else { ls.maximum_width.max(max_w) };
    }
    Some(BlockLayout { x: pos.0, y: pos.1, lines, min_width: old.min_width, max_width: old.max_width, rect: (0.0, 0.0), items: old.items.clone(), marker: old.marker.clone() })
}

fn layout_block(
    doc: &Document,
    index: usize,
    b: &Block,
    previous: Option<&Format>,
    ls: &mut LayoutStruct,
    db: &mut FontDb,
    wrap: WrapMode,
) -> Result<BlockLayout, Unsupported> {
    let bf = &b.format;
    if let Some(p) = previous {
        let margin = bf.double(prop::BLOCK_TOP_MARGIN).max(p.double(prop::BLOCK_BOTTOM_MARGIN));
        ls.y = ls.y + Fixed::from_real(margin);
    }
    // blockIndent: the block's indent plus its list's indent, in units of indentWidth.
    let mut indent = bf.int(prop::BLOCK_INDENT) as f64;
    if let Some(list) = doc.object_for_format(bf) {
        indent += list.int(prop::LIST_INDENT) as f64;
    }
    let indent = if indent == 0.0 { Fixed::ZERO } else { Fixed::from_real(indent * doc.indent_width) };
    // A right-to-left block takes its indent on the right (extraMargin is 0: the document's
    // default text option has no AddSpaceForLineAndParagraphSeparators).
    let rtl = text_direction(b);
    let total_left = Fixed::from_real(bf.double(prop::BLOCK_LEFT_MARGIN)) + if rtl { Fixed::ZERO } else { indent };
    let total_right = Fixed::from_real(bf.double(prop::BLOCK_RIGHT_MARGIN)) + if rtl { indent } else { Fixed::ZERO };
    let pos = (ls.x_left.to_real(), ls.y.to_real());

    let (mut items, script_runs, floats) = shape_block(doc, b, db, index, rtl)?;
    if ls.in_cell && floats.iter().any(Option::is_some) {
        return Err(Unsupported::Feature(index, "float in a table"));
    }
    let block_engine = db.block_font(doc, &b.char_format).map_err(Unsupported::Font)?;
    let fonts = BlockFonts { db, block_engine, floats, float_requests: Default::default() };
    let attrs = init_char_attributes(&b.text, &script_runs, opt::TEXT_ENGINE);
    let mut option = TextOption { wrap, ..TextOption::default() };
    if bf.bool(prop::BLOCK_NON_BREAKABLE_LINES) || doc.page_width < 0.0 {
        option.wrap = WrapMode::ManualWrap;
    }
    let have_word_or_any = option.wrap == WrapMode::WrapAtWordBoundaryOrAnywhere;
    let mut e = line::Engine {
        string: &b.text,
        attributes: &attrs,
        items: &mut items,
        option,
        fonts: &fonts,
        in_document: true,
        lines: vec![],
        min_width: Fixed::ZERO,
        max_width: Fixed::ZERO,
        current_max_width: Fixed::ZERO,
        fe_cache: Default::default(),
    };

    let cy = ls.y;
    let l = ls.x_left + total_left;
    let r = ls.x_right - total_right;
    let mut bottom = Fixed::ZERO;
    let mut first_line = true;
    let mut lines = Vec::new();
    while let Some(k) = e.create_line() {
        e.lines[k].leading_included = true;
        // text-indent comes off the start side: the left, or the right in a right-to-left block.
        let margins = |ls: &LayoutStruct, text_indent: Fixed| {
            let (left, right) = ls.float_margins(ls.y);
            if rtl { (left.max(l), right.min(r) - text_indent) } else { (left.max(l) + text_indent, right.min(r)) }
        };
        let mut text_indent = Fixed::ZERO;
        if first_line {
            text_indent = Fixed::from_real(bf.double(prop::TEXT_INDENT));
            first_line = false;
        }
        let (left, right) = margins(ls, text_indent);
        e.set_line_width(k, (right - left).to_real());
        ls.run_float_requests(&fonts);
        let (mut left, mut right) = margins(ls, text_indent);
        if Fixed::from_real(e.lines[k].text_width.to_real()) > right - left {
            // A float has been added in the meantime: redo.
            ls.pending_floats.clear();
            e.set_line_width(k, (right - left).to_real());
            ls.run_float_requests(&fonts);
            if Fixed::from_real(e.lines[k].text_width.to_real()) > right - left {
                if have_word_or_any {
                    e.option.wrap = WrapMode::WrapAnywhere;
                }
                ls.pending_floats.clear();
                // The line's minimum width is more than there is: below the floats.
                ls.y = ls.find_y(ls.y, Fixed::from_real(e.lines[k].text_width.to_real()));
                (left, right) = margins(ls, text_indent);
                let natural = e.lines[k].text_width.to_real();
                e.set_line_width(k, natural.max((right - left).to_real()));
                ls.run_float_requests(&fonts);
                if have_word_or_any {
                    e.option.wrap = WrapMode::WordWrap;
                }
            }
        }
        let (adj, break_height, line_height, line_bottom) = line_height_params(bf, &e.lines[k]);
        while ls.page_height > Fixed::ZERO && ls.absolute_y() + break_height > ls.page_bottom && ls.content_height() >= break_height {
            if ls.page_height == FIXED_MAX {
                ls.y = FIXED_MAX - ls.frame_y;
                break;
            }
            ls.new_page();
            (left, right) = margins(ls, text_indent);
        }
        let _ = right;
        let sl = &e.lines[k];
        let lx = Fixed::from_real((left - ls.x_left).to_real());
        let ly = Fixed::from_real((ls.y - cy - adj).to_real());
        lines.push(Line {
            text_start: sl.from,
            text_length: (sl.length + sl.trailing_spaces as i32) as usize,
            y: pos.1 + ly.to_real(),
            x: lx.to_real(),
            height: sl.height().ceil().to_real(),
            natural_text_width: sl.text_width.to_real(),
            ascent: sl.ascent.to_real(),
            descent: sl.descent.to_real(),
            leading: sl.leading.to_real(),
            width: sl.width.to_real(),
            length: sl.length.max(0) as usize,
            text_advance: sl.text_advance.to_real(),
        });
        bottom = ls.y + line_bottom;
        ls.y = ls.y + line_height;
        ls.contents_width = ls.contents_width.max(Fixed::from_real(lx.to_real() + sl.text_width.to_real()) + total_right);
        for f in std::mem::take(&mut ls.pending_floats) {
            let info = ls.floats[f].info;
            ls.position_float(info, None);
        }
    }
    ls.y = ls.y.max(bottom);
    // The widths of the frame's content, which size table columns.
    let margins = total_left + total_right;
    ls.minimum_width = ls.minimum_width.max(Fixed::from_real(e.min_width.to_real()) + margins);
    let max_w = Fixed::from_real(e.max_width.to_real()) + margins;
    if max_w > Fixed::ZERO {
        ls.maximum_width = if ls.maximum_width == FIXED_MAX { max_w } else { ls.maximum_width.max(max_w) };
    }
    let (min_width, max_width) = (e.min_width.to_real(), e.max_width.to_real());
    drop(e);
    let marker = list_marker(doc, index, b, db)?;
    Ok(BlockLayout { x: pos.0, y: pos.1, lines, min_width, max_width, rect: (0.0, 0.0), items, marker })
}

/// drawBlock calls drawListItem when the block's object is a list whose style is defined; the
/// block format's own ListStyle overrides the list's. Square, circle and disc need only the
/// metrics; the numbered styles get QTextList::itemText laid out in the char format's font.
fn list_marker(doc: &Document, index: usize, b: &Block, db: &mut FontDb) -> Result<Option<ListMarker>, Unsupported> {
    use crate::html::list_style as ls;
    let Some(list) = doc.object_for_format(&b.format) else { return Ok(None) };
    if list.format_type != crate::format::format_type::LIST || list.int(prop::LIST_STYLE) == ls::UNDEFINED {
        return Ok(None);
    }
    let style = if b.format.has(prop::LIST_STYLE) { b.format.int(prop::LIST_STYLE) } else { list.int(prop::LIST_STYLE) };
    if !(ls::UPPER_ROMAN..=ls::DISC).contains(&style) {
        return Ok(None);
    }
    let engine = db.block_font(doc, &b.char_format).map_err(Unsupported::Font)?;
    let e = db.engine(engine);
    let height = e.ascent().to_int() + e.descent().to_int();
    let line_spacing = e.leading().to_int() + height;
    let space = e.advance(e.glyph_index(0x20)).to_int();
    let checkbox = b.format.int(prop::BLOCK_MARKER);
    let mut marker = ListMarker { style, height, line_spacing, space, text_width: 0, ascent: Fixed::ZERO, items: Vec::new(), checkbox };
    if style <= ls::DECIMAL {
        let object = b.format.int(prop::OBJECT_INDEX);
        let item = doc.blocks[..index].iter().filter(|o| o.format.has(prop::OBJECT_INDEX) && o.format.int(prop::OBJECT_INDEX) == object).count() as i32 + 1;
        let text: Vec<u16> = item_text(list, style, item, text_direction(b)).encode_utf16().collect();
        let len = text.len();
        let fake = Block { text, format: Format::block(), char_format: b.char_format.clone(), ranges: vec![(0, len, b.char_format.clone())], sep: crate::document::PARAGRAPH };
        // drawListItem lays the text out in the block's direction (QTextOption::setTextDirection).
        let (items, _, _) = shape_block(doc, &fake, db, index, text_direction(b))?;
        let mut w = Fixed::ZERO;
        for it in &items {
            for g in 0..it.glyphs.len() {
                if !it.dont_print[g] {
                    w = w + it.advances[g];
                }
            }
            marker.ascent = marker.ascent.max(it.ascent);
        }
        marker.text_width = w.to_int();
        marker.items = items;
    }
    Ok(Some(marker))
}

/// QTextList::itemText (qtextlist.cpp:134-238).
fn item_text(list: &Format, style: i32, item: i32, rtl: bool) -> String {
    use crate::html::list_style as ls;
    let n = item + list.int(prop::LIST_START) - 1;
    let prefix = if list.has(prop::LIST_NUMBER_PREFIX) { list.string(prop::LIST_NUMBER_PREFIX) } else { String::new() };
    let suffix = if list.has(prop::LIST_NUMBER_SUFFIX) { list.string(prop::LIST_NUMBER_SUFFIX) } else { ".".to_string() };
    let result = match style {
        ls::LOWER_ALPHA | ls::UPPER_ALPHA if n >= 1 => {
            let base = if style == ls::UPPER_ALPHA { b'A' } else { b'a' };
            let mut r = Vec::new();
            let mut c = n;
            while c > 0 {
                c -= 1;
                r.insert(0, (base + (c % 26) as u8) as char);
                c /= 26;
            }
            r.into_iter().collect()
        }
        ls::LOWER_ROMAN | ls::UPPER_ROMAN if n >= 1 => {
            if n < 5000 {
                let sym: Vec<char> = if style == ls::LOWER_ROMAN { "iiivixxxlxcccdcmmmm" } else { "IIIVIXXXLXCCCDCMMMM" }.chars().collect();
                let c = [1, 4, 5, 9, 10, 40, 50, 90, 100, 400, 500, 900, 1000];
                let mut out = String::new();
                let mut m = n;
                for i in (0..13).rev() {
                    let q = m / c[i];
                    if q > 0 {
                        let start = i + (i + 3) / 4;
                        let digits = if i % 4 != 0 { if (i as i32 - 2) % 4 != 0 { 2 } else { 1 } } else { q as usize };
                        out.extend(&sym[start..start + digits]);
                    }
                    m %= c[i];
                }
                out
            } else {
                "?".to_string()
            }
        }
        _ => n.to_string(),
    };
    if rtl { format!("{suffix}{result}{prefix}") } else { format!("{prefix}{result}{suffix}") }
}
