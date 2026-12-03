// Port of Qt 6.10.3 qtbase/src/gui/text/qtextdocumentlayout.cpp for a document whose root frame
// holds only blocks: QTextDocumentLayoutPrivate::layoutFrame (:2899-3063), layoutFlow
// (:3064-3394), getLineHeightParams (:3395) and layoutBlock (:3417-3600), QTextLayoutStruct
// (:85-123), and dynamicPageCount (:3962). SPDX-License-Identifier: LGPL-3.0-only
//
// The document has no paint device (docs/epub-port.md section 1.1), so every paintDevice()
// branch is dead and scaling is 1. Layout runs in one pass: Qt's lazy layout resumes from
// checkpoints with the same state, so the result is the same (section 1.2, inferred; the oracle
// comparisons check it).
//
// Refused rather than approximated: child frames (tables, floats), lists, tabs, inline objects,
// right-to-left blocks.

use crate::breaks::{init_char_attributes, opt};
use crate::document::{Block, Document};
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
    /// A block in a list, a tab or an inline object, at this block.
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockLayout {
    pub x: f64,
    pub y: f64,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocumentLayout {
    pub blocks: Vec<BlockLayout>,
    /// The root frame's height.
    pub height: f64,
    pub page_count: i32,
}

/// QTextLayoutStruct.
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
}

impl LayoutStruct {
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
}

impl Fonts for BlockFonts<'_> {
    fn right_bearing(&self, font: usize, glyph: u32) -> f64 {
        self.db.engine(font).right_bearing(glyph)
    }
    fn min_right_bearing(&self, font: usize) -> f64 {
        self.db.engine(font).min_right_bearing()
    }
    fn average_char_width(&self, font: usize) -> Fixed {
        self.db.engine(font).average_char_width()
    }
    fn default_height(&self) -> (Fixed, Fixed, Fixed) {
        let e = self.db.engine(self.block_engine);
        (e.ascent(), e.descent(), e.leading())
    }
    fn tab_width(&self, _item: usize, _x: Fixed) -> Fixed {
        unreachable!("tabs are refused before layout")
    }
}

/// Itemize and shape one block (QTextEngine::itemize, then shape per item).
/// Returns the shaped items and the (position, script) runs QTextEngine::attributes passes on.
fn shape_block(doc: &Document, b: &Block, db: &mut FontDb, index: usize) -> Result<(Vec<Item>, Vec<(usize, u8)>), Unsupported> {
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
    let script_items = itemize(s, &runs, ItemizeOptions { object_handlers: true, ..Default::default() }).map_err(Unsupported::Itemize)?;
    let mut items = Vec::with_capacity(script_items.len());
    for (k, si) in script_items.iter().enumerate() {
        let end = script_items.get(k + 1).map_or(s.len(), |n| n.position);
        match si.flags {
            Flags::Tab => return Err(Unsupported::Feature(index, "tab")),
            Flags::Object => {
                let f = b.ranges.iter().find(|(st, len, _)| si.position >= *st && si.position < st + len).map(|r| &r.2);
                let prev_lc = items.last().and_then(|it: &Item| it.log_clusters.last().copied()).unwrap_or(0);
                items.push(inline_object(doc, f, si.position, prev_lc).map_err(|w| Unsupported::Feature(index, w))?);
                continue;
            }
            _ => {}
        }
        // QTextEngine::format(si): the range holding the item's first position.
        let f = b.ranges.iter().find(|(st, len, _)| si.position >= *st && si.position < st + len).map(|r| &r.2);
        let spec = resolve_font(f.unwrap_or(&b.char_format), &doc.default_font);
        if f.is_some_and(|f| f.int(prop::TEXT_VERTICAL_ALIGNMENT) != 0) {
            return Err(Unsupported::Feature(index, "vertical alignment"));
        }
        let e = db.engine_for(&spec).map_err(Unsupported::Font)?;
        items.push(shape_text(s, si, end - si.position, db.engine(e), e).map_err(Unsupported::Shape)?);
    }
    Ok((items, script_items.iter().map(|si| (si.position, si.script)).collect()))
}

/// QTextEngine::shape for an object item: QTextDocumentLayout::resizeInlineObject with the image
/// handler's size. Only what an image with both width and height set needs (the app sets both on
/// every img, epub.md 3.5): the image is never decoded, its size is (qRound(w), qRound(h)), and
/// with the default vertical alignment its ascent is the height and its descent 0.
fn inline_object(doc: &Document, f: Option<&Format>, position: usize, prev_log_cluster: u16) -> Result<Item, &'static str> {
    let f = f.ok_or("object without a format")?;
    if f.int(prop::OBJECT_TYPE) != 1 {
        return Err("object other than an image");
    }
    if !f.has(prop::IMAGE_WIDTH) || !f.has(prop::IMAGE_HEIGHT) {
        return Err("image without width and height (needs decoding)");
    }
    if f.has(prop::IMAGE_MAX_WIDTH) {
        return Err("image max-width");
    }
    // The frame insertImage made for it: a float is laid out as a frame, not inline.
    if doc.object_for_format(f).is_some_and(|ff| ff.int(prop::CSS_FLOAT) != 0) {
        return Err("floating image");
    }
    if f.int(prop::TEXT_VERTICAL_ALIGNMENT) != 0 {
        return Err("image vertical alignment");
    }
    let w = crate::css::qstring::q_round(f.double(prop::IMAGE_WIDTH)) as f64;
    let h = crate::css::qstring::q_round(f.double(prop::IMAGE_HEIGHT)) as f64;
    Ok(Item {
        position,
        kind: ItemKind::Object,
        font: 0,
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
        cluster_start: vec![],
        log_clusters: vec![prev_log_cluster],
    })
}

/// QTextDocumentLayout::pageCount after the app's setup: the whole document laid out.
pub fn layout(doc: &Document, db: &mut FontDb) -> Result<DocumentLayout, Unsupported> {
    let ff = &doc.root_frame;
    // layoutFrame(root): width is the page width (QTextLength variable), height -1.
    let width = Fixed::from_real(doc.page_width.max(0.0));
    let tm = round_real(ff.frame_top_margin());
    let bm = round_real(ff.frame_bottom_margin());
    let lm = round_real(ff.frame_left_margin());
    let rm = round_real(ff.frame_right_margin());
    let border = round_real(ff.double(prop::FRAME_BORDER));
    let padding = round_real(ff.double(prop::FRAME_PADDING));
    let eff_top = tm + border + padding;
    let eff_bottom = bm + border + padding;
    let new_contents_width = width - (border + padding) - (border + padding) - lm - rm;
    let x_left = lm + border + padding;
    let mut ls = LayoutStruct {
        x_left,
        x_right: x_left + new_contents_width,
        frame_y: Fixed::ZERO,
        y: tm + border + padding,
        contents_width: Fixed::ZERO,
        page_height: Fixed::from_real(doc.page_height),
        page_bottom: Fixed::ZERO,
        page_top_margin: eff_top,
        page_bottom_margin: eff_bottom,
    };
    if ls.page_height < Fixed::ZERO {
        ls.page_height = FIXED_MAX;
    }
    let current_page = if ls.page_height == Fixed::ZERO { 0 } else { (ls.frame_y / ls.page_height).truncate() };
    ls.page_bottom = ls.page_height * Fixed::from_int(current_page + 1) - ls.page_bottom_margin;

    // layoutFlow over the blocks.
    let mut out = Vec::with_capacity(doc.blocks.len());
    let mut previous: Option<&Format> = None;
    for (i, b) in doc.blocks.iter().enumerate() {
        let bf = &b.format;
        if bf.page_break_policy() & page_break::ALWAYS_BEFORE != 0 {
            ls.new_page();
        }
        out.push(layout_block(doc, i, b, previous, &mut ls, db)?);
        if bf.page_break_policy() & page_break::ALWAYS_AFTER != 0 {
            ls.new_page();
        }
        previous = Some(bf);
    }

    let height = ls.y + border + padding + bm;
    let page_count = if doc.page_height < 0.0 { 1 } else { (height.to_real() / doc.page_height).ceil() as i32 };
    Ok(DocumentLayout { blocks: out, height: height.to_real(), page_count })
}

/// getLineHeightParams: (lineAdjustment, lineBreakHeight, lineHeight, lineBottom).
fn line_height_params(bf: &Format, l: &line::ScriptLine) -> (Fixed, Fixed, Fixed, Fixed) {
    let height = l.height().ceil().to_real();
    let (ascent, descent, leading) = (l.ascent.to_real(), l.descent.to_real(), l.leading.to_real());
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

fn layout_block(
    doc: &Document,
    index: usize,
    b: &Block,
    previous: Option<&Format>,
    ls: &mut LayoutStruct,
    db: &mut FontDb,
) -> Result<BlockLayout, Unsupported> {
    let bf = &b.format;
    if bf.int(prop::LAYOUT_DIRECTION) == 1 {
        return Err(Unsupported::Feature(index, "right-to-left block"));
    }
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
    let total_left = Fixed::from_real(bf.double(prop::BLOCK_LEFT_MARGIN)) + indent;
    let total_right = Fixed::from_real(bf.double(prop::BLOCK_RIGHT_MARGIN));
    let pos = (ls.x_left.to_real(), ls.y.to_real());

    let (mut items, script_runs) = shape_block(doc, b, db, index)?;
    let block_engine = db.block_font(doc, &b.char_format).map_err(Unsupported::Font)?;
    let fonts = BlockFonts { db, block_engine };
    let attrs = init_char_attributes(&b.text, &script_runs, opt::TEXT_ENGINE);
    let mut option = TextOption::default();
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
    };

    let cy = ls.y;
    let l = ls.x_left + total_left;
    let r = ls.x_right - total_right;
    let mut bottom = Fixed::ZERO;
    let mut first_line = true;
    let mut lines = Vec::new();
    while let Some(k) = e.create_line() {
        e.lines[k].leading_included = true;
        // floatMargins: no floats, so the frame's edges.
        let mut left = ls.x_left.max(l);
        let right = ls.x_right.min(r);
        let mut text_indent = Fixed::ZERO;
        if first_line {
            text_indent = Fixed::from_real(bf.double(prop::TEXT_INDENT));
            left = left + text_indent;
            first_line = false;
        }
        e.set_line_width(k, (right - left).to_real());
        let left = ls.x_left.max(l) + text_indent;
        if Fixed::from_real(e.lines[k].text_width.to_real()) > right - left {
            e.set_line_width(k, (right - left).to_real());
            if Fixed::from_real(e.lines[k].text_width.to_real()) > right - left {
                if have_word_or_any {
                    e.option.wrap = WrapMode::WrapAnywhere;
                }
                // findY with no floats leaves y where it is.
                let natural = e.lines[k].text_width.to_real();
                e.set_line_width(k, natural.max((right - left).to_real()));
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
        }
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
        });
        bottom = ls.y + line_bottom;
        ls.y = ls.y + line_height;
        ls.contents_width = ls.contents_width.max(Fixed::from_real(lx.to_real() + sl.text_width.to_real()) + total_right);
    }
    ls.y = ls.y.max(bottom);
    Ok(BlockLayout { x: pos.0, y: pos.1, lines })
}
