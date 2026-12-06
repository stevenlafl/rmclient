// Copyright (C) 2016-2021 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// SPDX-License-Identifier: LGPL-3.0-only
//! Where QTextDocumentLayout::draw puts each glyph: the paint-side geometry Qt keeps out of
//! layout. For every line in a page band, QTextLine::draw_internal starts at the line's x plus
//! QTextEngine::alignLine (qtextengine.cpp:3542), which runs justify (:2578) first, and steps
//! each glyph by its effective advance (QGlyphLayout::effectiveAdvance: advance plus
//! justification space, zero when not printed). Positions are in document coordinates (page p starts at y = p * page height).
//!
//! Covered: text items in blocks of either direction, with their bidi runs, alignment left,
//! right, centre and justify (visualAlignment's swap for a right-to-left block), and where
//! images go: inline ones at the rect
//! QTextLine::draw_internal gives drawInlineObject, floats at their frame's rect, drawn by
//! drawFlow after the frame's blocks, and horizontal rules and list markers as drawBlock places
//! them. Refused (Unsupported) rather than drawn wrong:
//! tabs. Each glyph carries its shaping offset (mark positioning), as
//! getGlyphPositions adds it.

use crate::document::Document;
use crate::fixed::Fixed;
use crate::format::prop;
use crate::layout::{BlockLayout, DocumentLayout, Line};
use crate::line::{Item, ItemKind};
use crate::unicode as u;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    /// The glyph id as shaping left it: engine index in the top byte within the item's font.
    pub id: u32,
    /// Pen position of the glyph's origin, on the baseline.
    pub x: f64,
    pub y: f64,
}

/// One item's glyphs on one line, all in that item's font (a multi-engine index).
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub block: usize,
    pub font: usize,
    pub glyphs: Vec<Glyph>,
    /// The pen's colour as QRgb: the item's foreground brush (setPen(QPen(brush, 0)),
    /// qtextlayout.cpp:2254-2261), else the paint context's Text, which the app sets black.
    pub color: u32,
}

/// What drawTextItemDecoration (qpainter.cpp:6001-6098) is called with for one glyph run of one
/// font engine (drawTextItem splits a multi-engine item by engine, qpainter.cpp:6216-6296): the
/// run's pen position on the baseline, its width (the effective advances), and the format's
/// decorations. draw_internal delays them (enableDelayDecorations, qtextlayout.cpp:2682) and
/// draws the line's lot after its text: decoration_lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoration {
    pub font: usize,
    /// The multi engine's sub-engine (the glyphs' high byte).
    pub engine: usize,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    /// QTextCharFormat::UnderlineStyle: 0 none, 1 single, 2 dash, 3 dot, 4 dash dot, 5 dash dot
    /// dot, 6 wave.
    pub underline: i32,
    pub strike_out: bool,
    pub overline: bool,
    pub color: u32,
    /// QTextCharFormat::underlineColor when valid: underline, strike-out and overline take it.
    pub underline_color: Option<u32>,
}

/// One line drawTextItemDecoration draws: QLineF((x1, y), (x2, y)) with a flat-capped pen
/// `width` wide (not cosmetic), in document coordinates. `style` is the pen's Qt::PenStyle: the
/// underline style for an underline (1 solid, 2 dash, 3 dot, 4 dash dot, 5 dash dot dot), solid
/// for a strike-out or overline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecorationLine {
    pub x1: f64,
    pub x2: f64,
    pub y: f64,
    pub width: f64,
    pub color: u32,
    pub style: i32,
}

/// A wave underline as drawTextItemDecoration draws it at once, not delayed (qpainter.cpp:
/// 6028-6043): generateWavyPixmap's tile (qpainter.cpp:5949-6000), a path of quadratic
/// half-waves `half_period` long and `radius` high from y = 0, stroked antialiased with a
/// square-capped pen of `pen_width`, centred in a transparent `tile_width` x `tile_height`
/// pixmap; then fillRect of (x, y, width, height) with that pixmap as the brush, its origin at
/// (0, y). In document coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub half_period: f64,
    pub radius: f64,
    pub tile_width: i32,
    pub tile_height: i32,
    pub pen_width: f64,
    pub color: u32,
}

impl Decoration {
    /// The underline, strike-out and overline for the font engine `fe` on a painter that
    /// `antialiased` says has Antialiasing (drawTextItem turns it on for a scaled painter,
    /// qpainter.cpp:6176-6206). Without it, the underline pen is the rounded thickness, at least
    /// 1. The underline sits ceil(underlinePosition) plus half the pen below the baseline, kept
    /// within the descent when the position is.
    pub fn lines(&self, fe: &crate::font::Engine, antialiased: bool) -> [Option<DecorationLine>; 3] {
        let lt = fe.line_thickness();
        let (x1, x2) = (self.x.floor(), (self.x + self.width).floor());
        let deco = self.underline_color.unwrap_or(self.color);
        let mut out = [None; 3];
        if (1..=5).contains(&self.underline) {
            let width = if antialiased { lt.to_real() } else { lt.round().max(Fixed::from_int(1)).to_real() };
            let half = width / 2.0;
            let offset = fe.underline_position().to_real();
            let descent = fe.descent().to_real();
            let mut adjusted = offset.ceil() + half;
            if offset <= descent {
                adjusted = adjusted.min(descent - half);
            }
            out[0] = Some(DecorationLine { x1, x2, y: self.y + adjusted, width, color: deco, style: self.underline });
        }
        let ascent = fe.ascent().to_real();
        if self.strike_out {
            out[1] = Some(DecorationLine { x1, x2, y: self.y - ascent / 3.0, width: lt.to_real(), color: deco, style: 1 });
        }
        if self.overline {
            out[2] = Some(DecorationLine { x1, x2, y: self.y - ascent, width: lt.to_real(), color: deco, style: 1 });
        }
        out
    }

    /// The wave underline for the font engine `fe`, if this run has one: the radius is the
    /// underline position or the pen width, whichever is larger, at most half of descent - 1, at
    /// least 1; the tile half a period of 1.618 radii (at least 2), as wide as whole periods
    /// covering 100 pixels, as high as the radius floored to a half, twice; the pen the line
    /// thickness, at most 0.8 of that radius. It is drawn one pixel below the baseline, as high
    /// as the tile or floor(descent - 1), whichever is less.
    pub fn wave(&self, fe: &crate::font::Engine) -> Option<Wave> {
        if self.underline != 6 {
            return None;
        }
        let pen = fe.line_thickness().to_real();
        let max_height = fe.descent().to_real() - 1.0;
        let max_radius = fe.underline_position().to_real().max(pen).min(max_height / 2.0);
        let base = max_radius.max(1.0);
        let half_period = (base * 1.61803399).max(2.0);
        let tile_width = ((100.0 / (2.0 * half_period)).ceil() * (2.0 * half_period)) as i32;
        let radius = (base * 2.0).floor() / 2.0;
        let tile_height = (radius * 2.0) as i32;
        let height = f64::from(tile_height.min(max_height.floor() as i32));
        let color = self.underline_color.unwrap_or(self.color);
        Some(Wave { x: self.x, y: self.y + 1.0, width: self.width.ceil(), height, half_period, radius, tile_width, tile_height, pen_width: pen.min(0.8 * radius), color })
    }
}

/// QTextEngine::drawDecorations for one line (qtextengine.cpp:3828-3891): its underlines, run
/// by run, with adjustUnderlines giving each stretch of touching underlines (one's x2 equal to
/// the next one's x1, qFuzzyCompare) the lowest position and widest pen of the stretch, then the
/// strike-outs, then the overlines. `engine` gives a decoration's font engine.
pub fn decoration_lines<'a>(line: &[Decoration], engine: impl Fn(&Decoration) -> Option<&'a crate::font::Engine>, antialiased: bool) -> Vec<DecorationLine> {
    let mut lists: [Vec<DecorationLine>; 3] = Default::default();
    for d in line {
        let Some(fe) = engine(d) else { continue };
        for (k, l) in d.lines(fe, antialiased).into_iter().enumerate() {
            lists[k].extend(l);
        }
    }
    adjust_underlines(&mut lists[0]);
    lists.into_iter().flatten().collect()
}

/// QTextEngine::adjustUnderlines: each stretch of underlines where one's x2 meets the next
/// one's x1 (qFuzzyCompare) takes the stretch's lowest y and widest pen.
fn adjust_underlines(u: &mut [DecorationLine]) {
    let fuzzy = |p1: f64, p2: f64| (p1 - p2).abs() * 1_000_000_000_000.0 <= p1.abs().min(p2.abs());
    let mut start = 0;
    while start < u.len() {
        let (mut y, mut width, mut last_end) = (u[start].y, u[start].width, u[start].x1);
        let mut end = start;
        while end < u.len() && fuzzy(last_end, u[end].x1) {
            y = y.max(u[end].y);
            width = width.max(u[end].width);
            last_end = u[end].x2;
            end += 1;
        }
        // An x1 no comparison matches (NaN) starts its own stretch, as in Qt.
        end = end.max(start + 1);
        for l in &mut u[start..end] {
            l.y = y;
            l.width = width;
        }
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(x1: f64, x2: f64, y: f64, width: f64) -> DecorationLine {
        DecorationLine { x1, x2, y, width, color: BLACK, style: 1 }
    }

    #[test]
    fn touching_underlines_share_the_lowest_position_and_widest_pen() {
        // Two runs that meet at 20 (a font change mid-word), then a gap, then one alone.
        let mut u = [line(10.0, 20.0, 5.0, 1.0), line(20.0, 30.0, 6.5, 2.0), line(31.0, 40.0, 4.0, 1.0)];
        adjust_underlines(&mut u);
        assert_eq!(u, [line(10.0, 20.0, 6.5, 2.0), line(20.0, 30.0, 6.5, 2.0), line(31.0, 40.0, 4.0, 1.0)]);
        // An underline starting at 0 matches only an exact 0 (qFuzzyCompare's relative test).
        let mut u = [line(0.0, 0.0, 1.0, 1.0), line(0.0, 5.0, 2.0, 1.0)];
        adjust_underlines(&mut u);
        assert_eq!(u[0].y, 2.0);
    }

    #[test]
    fn lighter_follows_qcolor() {
        // Grey: value x 1.5. Saturated red: the overflow comes off the saturation.
        assert_eq!(lighter(0xff80_8080), 0xffc0_c0c0);
        assert_eq!(lighter(0xffff_0000), 0xffff_7f7f);
        assert_eq!(lighter(0x8020_4060) >> 24, 0x80);
    }

    #[test]
    fn text_style_reads_colour_and_decorations() {
        use crate::format::{Format, Value};
        let mut f = Format::char();
        assert_eq!(text_style(0, Some(&f)), Ok((BLACK, 0, false, false, None)));
        f.set(prop::FOREGROUND_BRUSH, Value::Brush(0xff0a141e));
        f.set_bool(prop::FONT_UNDERLINE, true);
        f.set_bool(prop::FONT_STRIKE_OUT, true);
        assert_eq!(text_style(0, Some(&f)), Ok((0xff0a141e, 1, true, false, None)));
        // TextUnderlineStyle wins over FontUnderline; every style but spell-check is drawn.
        f.set_int(prop::TEXT_UNDERLINE_STYLE, 0);
        assert_eq!(text_style(0, Some(&f)).unwrap().1, 0);
        f.set_int(prop::TEXT_UNDERLINE_STYLE, 6);
        assert_eq!(text_style(0, Some(&f)).unwrap().1, 6);
        f.set_int(prop::TEXT_UNDERLINE_STYLE, 7);
        assert!(text_style(0, Some(&f)).is_err());
        f.set_int(prop::TEXT_UNDERLINE_STYLE, 1);
        f.set(prop::TEXT_UNDERLINE_COLOR, Value::Other(crate::css_glue::INVALID_COLOR.into()));
        assert_eq!(text_style(0, Some(&f)).unwrap().4, None);
        f.set(prop::FOREGROUND_BRUSH, Value::Other("QBrush".into()));
        assert!(text_style(0, Some(&f)).is_err());
        // A translucent colour is drawn (draw.rs blends it as alphamapblend_generic does).
        f.set(prop::FOREGROUND_BRUSH, Value::Brush(0x800a141e));
        assert_eq!(text_style(0, Some(&f)).unwrap().0, 0x800a141e);
    }
}

/// The pen colour and decorations of text in format `f` (initWithScriptItem,
/// qtextengine.cpp:3928-3942: TextUnderlineStyle when set, else the FontUnderline flag).
/// A format's foreground as the pen draws it: its solid brush's colour, else the palette's
/// text colour (black).
fn foreground(index: usize, f: &crate::format::Format) -> Result<u32, Unsupported> {
    use crate::format::Value;
    match f.get(prop::FOREGROUND_BRUSH) {
        None => Ok(BLACK),
        Some(Value::Brush(c)) => Ok(*c),
        Some(_) => Err(Unsupported::Text(index, "a text brush without a solid colour")),
    }
}

/// A format's text colour, underline style (QTextCharFormat::underlineStyle: the property, or
/// single for fontUnderline), strike-out, overline and valid underline colour. Refused: the
/// spell-check underline, which takes the platform theme's style (qpainter.cpp:6020-6026) and
/// which no HTML or CSS the parser reads produces.
fn text_style(index: usize, f: Option<&crate::format::Format>) -> Result<(u32, i32, bool, bool, Option<u32>), Unsupported> {
    use crate::format::Value;
    let Some(f) = f else { return Ok((BLACK, 0, false, false, None)) };
    let color = foreground(index, f)?;
    let underline = if f.has(prop::TEXT_UNDERLINE_STYLE) {
        match f.int(prop::TEXT_UNDERLINE_STYLE) {
            s @ 0..=6 => s,
            _ => return Err(Unsupported::Text(index, "the spell-check underline")),
        }
    } else {
        i32::from(f.bool(prop::FONT_UNDERLINE))
    };
    let underline_color = match f.get(prop::TEXT_UNDERLINE_COLOR) {
        None => None,
        Some(Value::Brush(c)) => Some(*c),
        Some(Value::Other(t)) if t == crate::css_glue::INVALID_COLOR => None,
        Some(_) => return Err(Unsupported::Text(index, "an underline colour")),
    };
    Ok((color, underline, f.bool(prop::FONT_STRIKE_OUT), f.bool(prop::FONT_OVERLINE), underline_color))
}

const BLACK: u32 = 0xff00_0000;

/// An image to draw: QTextImageFormat::name (the resource it loads) stretched over the rect,
/// in document coordinates (x, y, width, height).
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub name: String,
    pub rect: (f64, f64, f64, f64),
}

/// A horizontal rule (`<hr>`): drawBlock's QLineF((x1, y), (x2, y)), in document coordinates,
/// drawn with a width-1 pen in the palette's inactive WindowText (or the block's background
/// colour, not kept here).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub x1: f64,
    pub x2: f64,
    pub y: f64,
}

/// A list bullet (drawListItem, qtextdocumentlayout.cpp:2220-2232) in document coordinates:
/// a square filled, a circle stroked with a cosmetic pen (its rect moved by half a pixel), a
/// disc filled, all antialiased. Numbered markers come out as glyph runs instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bullet {
    /// (x, y, width, height, colour): drawListItem's pen, the block char format's foreground.
    Square(f64, f64, f64, f64, u32),
    Circle(f64, f64, f64, f64, u32),
    Disc(f64, f64, f64, f64, u32),
    /// A checkbox marker (drawListItem, qtextdocumentlayout.cpp:2167-2196): the outer rect
    /// (x, y, width, height) stroked with a cosmetic pen and no brush, after, when checked, the
    /// inner rect's two diagonals with a 2 px square-capped pen; both antialiased.
    Check { outer: (f64, f64, f64, f64), cross: Option<(f64, f64, f64, f64)>, color: u32 },
}

/// A rectangle drawBorder fills through qDrawEdge, `QPainter::drawRect` with no pen and a
/// solid brush on a painter with Antialiasing set: (x, y, width, height) in document
/// coordinates and the colour as QRgb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    pub rect: (f64, f64, f64, f64),
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    Tab(usize),
    /// A table decoration not ported, at this table index.
    Table(usize, &'static str),
    /// A text style not ported, in this block.
    Text(usize, &'static str),
}

/// One thing to paint, as an index into its Page vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Fill(usize),
    Background(usize),
    Run(usize),
    Image(usize),
    Bullet(usize),
    Rule(usize),
    /// One line's decorations, drawn after its text (drawDecorations).
    Decorations(usize),
    /// A run's wave underline, drawn right after its glyphs.
    Wave(usize),
    /// A dotted or dashed table border edge.
    Line(usize),
}

/// What page `page`'s band shows, and `order`, the order the painter draws it in: the root
/// frame's background, each table's decoration and cell borders and backgrounds (drawFrame
/// draws a table before the blocks in its cells; nothing else on the page overlaps them), then
/// block by block its background, list marker, lines (each line's character backgrounds, its
/// items, its decorations) and rule, then the floats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub runs: Vec<Run>,
    pub images: Vec<Image>,
    pub rules: Vec<Rule>,
    pub bullets: Vec<Bullet>,
    /// Table borders.
    pub fills: Vec<Fill>,
    /// Backgrounds: QPainter::fillRect with a solid brush on a painter without Antialiasing.
    pub backgrounds: Vec<Fill>,
    /// Each line's underlines, strike-outs and overlines, in item order.
    pub decorations: Vec<Vec<Decoration>>,
    /// Runs with a wave underline (Decoration::wave).
    pub waves: Vec<Decoration>,
    /// Dotted and dashed table border edges.
    pub lines: Vec<BorderLine>,
    pub order: Vec<Op>,
}

/// One edge qDrawEdge strokes for a dotted or dashed border (qcssutil.cpp:197-206): QLineF(a, b)
/// with qPenFromStyle's pen, `width` wide, flat-capped, of Qt::PenStyle `style` (2 dash, 3 dot,
/// 4 dash dot, 5 dash dot dot), on the antialiased painter drawBorder and drawTableCellBorder
/// set up. In document coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderLine {
    pub a: (f64, f64),
    pub b: (f64, f64),
    pub width: f64,
    pub style: i32,
    pub color: u32,
}

impl Page {
    fn fill(&mut self, f: Fill) {
        self.order.push(Op::Fill(self.fills.len()));
        self.fills.push(f);
    }
    fn background(&mut self, f: Fill) {
        self.order.push(Op::Background(self.backgrounds.len()));
        self.backgrounds.push(f);
    }
    fn run(&mut self, r: Run) {
        self.order.push(Op::Run(self.runs.len()));
        self.runs.push(r);
    }
    fn image(&mut self, i: Image) {
        self.order.push(Op::Image(self.images.len()));
        self.images.push(i);
    }
    fn bullet(&mut self, b: Bullet) {
        self.order.push(Op::Bullet(self.bullets.len()));
        self.bullets.push(b);
    }
    fn rule(&mut self, r: Rule) {
        self.order.push(Op::Rule(self.rules.len()));
        self.rules.push(r);
    }
    fn wave(&mut self, d: Decoration) {
        self.order.push(Op::Wave(self.waves.len()));
        self.waves.push(d);
    }
    fn line(&mut self, l: BorderLine) {
        self.order.push(Op::Line(self.lines.len()));
        self.lines.push(l);
    }
    fn decorations(&mut self, d: Vec<Decoration>) {
        if !d.is_empty() {
            self.order.push(Op::Decorations(self.decorations.len()));
            self.decorations.push(d);
        }
    }

    /// `o` painted after what is already here.
    fn append(&mut self, o: Page) {
        let (f, bg, r, i, bu, ru, d) = (self.fills.len(), self.backgrounds.len(), self.runs.len(), self.images.len(), self.bullets.len(), self.rules.len(), self.decorations.len());
        let (wv, ln) = (self.waves.len(), self.lines.len());
        self.order.extend(o.order.iter().map(|op| match *op {
            Op::Fill(k) => Op::Fill(k + f),
            Op::Background(k) => Op::Background(k + bg),
            Op::Run(k) => Op::Run(k + r),
            Op::Image(k) => Op::Image(k + i),
            Op::Bullet(k) => Op::Bullet(k + bu),
            Op::Rule(k) => Op::Rule(k + ru),
            Op::Decorations(k) => Op::Decorations(k + d),
            Op::Wave(k) => Op::Wave(k + wv),
            Op::Line(k) => Op::Line(k + ln),
        }));
        self.fills.extend(o.fills);
        self.backgrounds.extend(o.backgrounds);
        self.runs.extend(o.runs);
        self.images.extend(o.images);
        self.bullets.extend(o.bullets);
        self.rules.extend(o.rules);
        self.decorations.extend(o.decorations);
        self.waves.extend(o.waves);
        self.lines.extend(o.lines);
    }
}

/// A background brush's colour: None for no brush, Err for one the port cannot paint.
fn background_color(f: &crate::format::Format, what: &'static str, err: impl Fn(&'static str) -> Unsupported) -> Result<Option<u32>, Unsupported> {
    match f.get(prop::BACKGROUND_BRUSH) {
        None => Ok(None),
        Some(crate::format::Value::Brush(c)) => Ok(Some(*c)),
        Some(_) => Err(err(what)),
    }
}

pub fn page(doc: &Document, layout: &DocumentLayout, page: i32) -> Result<Page, Unsupported> {
    let (top, bottom) = (page as f64 * doc.page_height, (page + 1) as f64 * doc.page_height);
    let mut out = Page::default();
    // drawFrameDecoration for the root frame: its background over the whole clip.
    if let Some(c) = background_color(&doc.root_frame, "a page background without a solid colour", |w| Unsupported::Text(0, w))? {
        out.background(Fill { rect: (0.0, top, doc.page_width, doc.page_height), color: c });
    }
    let offsets = table_offsets(layout);
    flow(doc, layout, &offsets, None, top, bottom, &mut out)?;
    // drawFlow draws every float of the frame, whatever the clip; the image's edge clips it.
    for f in &layout.floats {
        if f.y + f.height <= top || f.y >= bottom {
            continue;
        }
        let name = doc.blocks[f.block]
            .ranges
            .iter()
            .find(|r| r.2.int(prop::OBJECT_TYPE) == 1 && r.2.int(prop::OBJECT_INDEX) == f.object)
            .map(|r| r.2.string(prop::IMAGE_NAME))
            .unwrap_or_default();
        out.image(Image { name, rect: (f.x, f.y, f.width, f.height) });
    }
    Ok(out)
}

/// The block rect drawBlock tests against the clip: QTextLayout::boundingRect (the lines'
/// union, each line max(width, natural width) wide and its height rounded up) at the block's
/// position, as (x, y, width, height). None for a block with no lines.
fn bounding_rect(bl: &BlockLayout) -> Option<(f64, f64, f64, f64)> {
    let first = bl.lines.first()?;
    let (mut xmin, mut ymin) = (Fixed::from_real(first.x), Fixed::from_real(first.y - bl.y));
    let (mut xmax, mut ymax) = (Fixed::ZERO, Fixed::ZERO);
    for l in &bl.lines {
        let (x, y) = (Fixed::from_real(l.x), Fixed::from_real(l.y - bl.y));
        xmin = xmin.min(x);
        ymin = ymin.min(y);
        let w = Fixed::from_real(l.width).max(Fixed::from_real(l.natural_text_width));
        xmax = xmax.max(x + w);
        ymax = ymax.max(y + Fixed::from_real(l.height).ceil());
    }
    Some((bl.rect.0 + xmin.to_real(), bl.rect.1 + ymin.to_real(), (xmax - xmin).to_real(), (ymax - ymin).to_real()))
}

/// QTextDocumentLayoutPrivate::drawBlock's rule (qtextdocumentlayout.cpp:2080-2092): centred in
/// the block rect, QTextLength::value(r.width()) long, at r's bottom, or its middle for an empty
/// block.
fn rule(b: &crate::document::Block, (rx, ry, rw, rh): (f64, f64, f64, f64)) -> Rule {
    let (t, v) = b.format.length(prop::BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH);
    let width = match t {
        1 => v,
        2 => v * rw / 100.0,
        _ => rw,
    };
    let y = if b.text.is_empty() { ry + rh / 2.0 } else { ry + rh };
    let mid = rx + rw / 2.0;
    Rule { x1: mid - width / 2.0, x2: mid + width / 2.0, y }
}

/// Block `index` as drawBlock draws it, moved down by `dy` (a repeated header row's shift): the
/// glyph runs and inline images of its lines that meet the band, then, when its rect meets the
/// band, its list marker and rule.
fn block(doc: &Document, layout: &DocumentLayout, i: usize, dy: f64, top: f64, bottom: f64, out: &mut Page) -> Result<(), Unsupported> {
    let (b, bl) = (&doc.blocks[i], &layout.blocks[i]);
    let mut part = Page::default();
    // drawBlock returns before anything when the block's rect misses the clip; otherwise its
    // background (not for a rule, whose background colour is not kept), the list marker
    // (drawListItem), the text, then the rule.
    let hit = bounding_rect(bl).filter(|r| !(r.1 + dy + r.3 < top || r.1 + dy > bottom));
    if let Some(r) = hit {
        if !b.format.has(prop::BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH)
            && let Some(c) = background_color(&b.format, "a block background without a solid colour", |w| Unsupported::Text(i, w))?
        {
            part.background(Fill { rect: r, color: c });
        }
        if let Some(m) = &bl.marker {
            marker(i, b, bl, m, &mut part)?;
        }
    }
    for line in &bl.lines {
        let y = bl.rect.1 + (line.y - bl.y) + dy;
        if y + line.height <= top || y >= bottom {
            continue;
        }
        part.append(line_runs(doc, i, b, bl, line)?);
    }
    if let Some(r) = hit
        && b.format.has(prop::BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH)
    {
        part.rule(rule(b, r));
    }
    if dy != 0.0 {
        for r in &mut part.runs {
            for g in &mut r.glyphs {
                g.y += dy;
            }
        }
        for im in &mut part.images {
            im.rect.1 += dy;
        }
        for r in &mut part.rules {
            r.y += dy;
        }
        for bg in &mut part.backgrounds {
            bg.rect.1 += dy;
        }
        for d in part.decorations.iter_mut().flatten() {
            d.y += dy;
        }
        for bu in &mut part.bullets {
            match bu {
                Bullet::Square(_, y, _, _, _) | Bullet::Circle(_, y, _, _, _) | Bullet::Disc(_, y, _, _, _) => *y += dy,
                Bullet::Check { outer, cross, .. } => {
                    outer.1 += dy;
                    if let Some(c) = cross {
                        c.1 += dy;
                    }
                }
            }
        }
    }
    out.append(part);
    Ok(())
}

/// drawFrame's offset for each table: `off = (offset + position).toPoint()`, offset being the
/// root frame's (0, 0) or, for a nested table, drawTableCell's cellPos in its parent
/// (qtextdocumentlayout.cpp:1056, 1904-1906). Parents come before children in document order.
fn table_offsets(layout: &DocumentLayout) -> Vec<(f64, f64)> {
    let mut off: Vec<(f64, f64)> = Vec::with_capacity(layout.tables.len());
    for t in &layout.tables {
        let base = match t.parent {
            None => (0.0, 0.0),
            Some((pt, ci)) => {
                let c = &layout.tables[pt].cells[ci];
                let o = off[pt];
                (c.rect.0 + o.0 + c.left_padding, c.rect.1 + o.1 + c.top_padding + c.vertical_offset)
            }
        };
        off.push((qround(base.0 + t.position.0), qround(base.1 + t.position.1)));
    }
    off
}

/// QRectF::toRect (qrect.h): x and y rounded, the size rounded so the far edge moves least.
fn to_rect((x, y, w, h): (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let (nx, ny) = (qround(x), qround(y));
    (nx, ny, qround(w + (x - nx) / 2.0), qround(h + (y - ny) / 2.0))
}

/// QColor::lighter(150) (qcolor.cpp:2806-2831): the colour to HSV (toHsv, :2182-2227, in
/// float), the value times 1.5 (an overflow taken off the saturation), back to RGB (toRgb's Hsv
/// case, :2046-2103, in float, qRound as x + copysign(0.5, x) truncated), each 16-bit channel
/// then to 8 bits as QRgba64::toArgb32 does. Alpha is kept.
fn lighter(color: u32) -> u32 {
    let widen = |c: u32| c * 0x101;
    let (r, g, b) = (widen((color >> 16) & 0xff), widen((color >> 8) & 0xff), widen(color & 0xff));
    let qr = |f: f32| (f + 0.5f32.copysign(f)) as i32;
    let (min, max) = (r.min(g).min(b), r.max(g).max(b));
    let (mut hue, mut sat) = (u32::from(u16::MAX), 0i64);
    if max != min {
        let chroma = (max - min) as f32;
        sat = i64::from(qr(chroma / max as f32 * 65535.0));
        let h = if max == r {
            let h = (g as f32 - b as f32) / chroma;
            if h < 0.0 { h + 6.0 } else { h }
        } else if max == g {
            2.0 + (b as f32 - r as f32) / chroma
        } else {
            4.0 + (r as f32 - g as f32) / chroma
        };
        hue = qr(h * 6000.0) as u32;
    }
    let mut v = 150 * max / 100;
    if v > 0xffff {
        sat = (sat - i64::from(v - 0xffff)).max(0);
        v = 0xffff;
    }
    let (r, g, b) = if sat == 0 || hue == 0xffff {
        (v, v, v)
    } else {
        let h = if hue == 36000 { 0.0 } else { hue as f32 / 6000.0 };
        let s = sat as f32 / 65535.0;
        let v = v as f32 / 65535.0;
        let i = h as i32;
        let f = h - i as f32;
        let p = v * (1.0 - s);
        let c = |x: f32| qr(x * 65535.0) as u32;
        if i & 1 == 1 {
            let q = v * (1.0 - s * f);
            match i {
                1 => (c(q), c(v), c(p)),
                3 => (c(p), c(q), c(v)),
                _ => (c(v), c(p), c(q)),
            }
        } else {
            let t = v * (1.0 - s * (1.0 - f));
            match i {
                0 => (c(v), c(t), c(p)),
                2 => (c(p), c(v), c(t)),
                _ => (c(t), c(p), c(v)),
            }
        }
    };
    let to8 = |c: u32| ((c + 128) - ((c + 128) >> 8)) >> 8;
    (color & 0xff00_0000) | (to8(r) << 16) | (to8(g) << 8) | to8(b)
}

// QCss::Edge.
const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;
// Where each QCss::Edge's cell border property sits in format.rs's top, bottom, left, right arrays.
const TBLR: [usize; 4] = [0, 3, 1, 2];

/// qDrawEdge (qcssutil.cpp:149-275) with no corner widths (both callers pass 0), by
/// QTextFrameFormat::BorderStyle (QCss's minus one); `width` is the edge's height for the top
/// and bottom, its width for the sides. None draws nothing. Solid fills the edge's rect; inset
/// and outset lighten the bottom and right, or the top and left, edges first. Double, unless 2
/// or thinner (then solid), is two solid edges qRound(width / 3) thick at the edge's two sides.
/// Groove is an inset half qRound(width / 2) thick on the outer side and an outset rest on the
/// inner side, ridge the other way round. Dotted, dashed, dot-dash and dot-dot-dash stroke one
/// line with qPenFromStyle's flat-capped pen, `width` wide (a 1-wide dashed edge dotted):
/// along the edge's top or left side ending a pixel short when width is 1, else through its
/// middle, shortened by width / 2 at each end.
fn q_draw_edge(t: usize, (x1, y1, x2, y2): (f64, f64, f64, f64), edge: usize, style: i32, color: u32, out: &mut Page) -> Result<(), Unsupported> {
    const NONE: i32 = 0;
    const DOTTED: i32 = 1;
    const DASHED: i32 = 2;
    const SOLID: i32 = 3;
    const DOUBLE: i32 = 4;
    const DOT_DASH: i32 = 5;
    const DOT_DOT_DASH: i32 = 6;
    const GROOVE: i32 = 7;
    const RIDGE: i32 = 8;
    const INSET: i32 = 9;
    const OUTSET: i32 = 10;
    let horizontal = edge == TOP || edge == BOTTOM;
    let width = if horizontal { y2 - y1 } else { x2 - x1 };
    let style = if style == DOUBLE && width <= 2.0 { SOLID } else { style };
    match style {
        NONE => Ok(()),
        SOLID | INSET | OUTSET => {
            let light = (style == OUTSET && (edge == TOP || edge == LEFT)) || (style == INSET && (edge == BOTTOM || edge == RIGHT));
            let c = if light { lighter(color) } else { color };
            // drawRects normalizes and skips an empty rect.
            let (rx, ry, rw, rh) = (x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs());
            if rw > 0.0 && rh > 0.0 {
                out.fill(Fill { rect: (rx, ry, rw, rh), color: c });
            }
            Ok(())
        }
        DOTTED | DASHED | DOT_DASH | DOT_DOT_DASH => {
            // qPenFromStyle: Qt::DotLine 3, DashLine 2, DashDotLine 4, DashDotDotLine 5.
            let pen = match style {
                DOTTED => 3,
                DASHED if width == 1.0 => 3,
                DASHED => 2,
                DOT_DASH => 4,
                _ => 5,
            };
            let (a, b) = if width == 1.0 {
                ((x1, y1), (x2 - 1.0, y2 - 1.0))
            } else if horizontal {
                ((x1 + width / 2.0, (y1 + y2) / 2.0), (x2 - width / 2.0, (y1 + y2) / 2.0))
            } else {
                (((x1 + x2) / 2.0, y1 + width / 2.0), ((x1 + x2) / 2.0, y2 - width / 2.0))
            };
            out.line(BorderLine { a, b, width, style: pen, color });
            Ok(())
        }
        DOUBLE => {
            let w = qround(width / 3.0);
            let (first, second) = match edge {
                TOP => ((x1, y1, x2, y1 + w), (x1, y2 - w, x2, y2)),
                LEFT => ((x1, y1, x1 + w, y2), (x2 - w, y1, x2, y2)),
                BOTTOM => ((x1, y1, x2, y1 + w), (x1, y2 - w, x2, y2)),
                _ => ((x2 - w, y1, x2, y2), (x1, y1, x1 + w, y2)),
            };
            q_draw_edge(t, first, edge, SOLID, color, out)?;
            q_draw_edge(t, second, edge, SOLID, color, out)
        }
        GROOVE | RIDGE => {
            let (s1, s2) = if style == GROOVE { (INSET, OUTSET) } else { (OUTSET, INSET) };
            let w = qround(width / 2.0);
            let (first, second) = match edge {
                TOP => ((x1, y1, x2, y1 + w), (x1, y1 + w, x2, y2)),
                BOTTOM => ((x1, y1 + w, x2, y2), (x1, y1, x2, y1 + w)),
                LEFT => ((x1, y1, x1 + w, y2), (x1 + w, y1, x2, y2)),
                _ => ((x1 + w, y1, x2, y2), (x1, y1, x1 + w, y2)),
            };
            q_draw_edge(t, first, edge, s1, color, out)?;
            q_draw_edge(t, second, edge, s2, color, out)
        }
        _ => Err(Unsupported::Table(t, "an unknown border style")),
    }
}

/// QTextDocumentLayoutPrivate::drawBorder (qtextdocumentlayout.cpp:860-933): per page the rect
/// covers (BorderPaginator, clipped to that page's margins when it spans pages), qDrawEdge for
/// the left, top, right and bottom edges, `border` thick (q_draw_edge). `style` is
/// QTextFrameFormat::BorderStyle.
#[allow(clippy::too_many_arguments)]
fn draw_border(doc: &Document, t: usize, rect: (f64, f64, f64, f64), top_margin: f64, bottom_margin: f64, border: f64, color: u32, style: i32, out: &mut Page) -> Result<(), Unsupported> {
    if style == 0 {
        return Ok(());
    }
    let ph = doc.page_height;
    let (top_page, bottom_page) = if ph > 0.0 { ((rect.1 / ph) as i32, ((rect.1 + rect.3 + border) / ph) as i32) } else { (0, 0) };
    for page in top_page..=bottom_page {
        let (x, mut y, w, mut h) = to_rect(rect);
        if top_page != bottom_page {
            let (mut t0, mut b0) = (y, y + h);
            t0 = t0.max(page as f64 * ph + top_margin - border);
            b0 = b0.min((page + 1) as f64 * ph - bottom_margin);
            if b0 <= t0 {
                continue;
            }
            (y, h) = (t0, b0 - t0);
        }
        if !(w > 0.0 && h > 0.0) {
            continue;
        }
        let (l, tp, r, bt) = (x, y, x + w, y + h);
        // (edge, x1, y1, x2, y2) in drawBorder's order: left, top, right, bottom.
        for (edge, x1, y1, x2, y2) in [(LEFT, l, tp, l + border, bt + border), (TOP, l + border, tp, r + border, tp + border), (RIGHT, r, tp + border, r + border, bt), (BOTTOM, l + border, bt, r + border, bt + border)] {
            q_draw_edge(t, (x1, y1, x2, y2), edge, style, color, out)?;
        }
    }
    Ok(())
}

/// EdgeData (qtextdocumentlayout.cpp:127-160): an edge's width, the cell it belongs to, which
/// edge, and its class (0 invalid, 1 none, 2 grid, 3 table border, 4 explicit), ordered by
/// width, then class, then top below bottom and left below right.
#[derive(Clone, Copy, Debug)]
struct EdgeData {
    width: f64,
    cell: Option<usize>,
    edge: usize,
    class: u8,
}

const INVALID_EDGE: EdgeData = EdgeData { width: 0.0, cell: None, edge: 4, class: 0 };

fn edge_lt(a: &EdgeData, b: &EdgeData) -> bool {
    if a.width != b.width {
        return a.width < b.width;
    }
    if a.class != b.class {
        return a.class < b.class;
    }
    (a.edge == TOP && b.edge == BOTTOM) || (a.edge == LEFT && b.edge == RIGHT)
}

fn edge_max(a: EdgeData, b: EdgeData) -> EdgeData {
    if edge_lt(&a, &b) { b } else { a }
}

fn adjacent_edge(e: usize) -> usize {
    (e + 2) % 4
}

fn vertical(e: usize) -> bool {
    e % 2 > 0
}

/// One table's cells as drawTableCellBorder walks them.
struct Cells<'a> {
    ti: usize,
    t: &'a crate::layout::TableDraw,
}

impl Cells<'_> {
    fn cell(&self, i: usize) -> &crate::layout::CellDraw {
        &self.t.cells[i]
    }

    fn at(&self, row: i32, col: i32) -> usize {
        self.t.grid[(row * self.t.cols + col) as usize]
    }

    /// adjacentCell.
    fn adjacent(&self, i: usize, edge: usize) -> Option<usize> {
        let c = self.cell(i);
        let (dr, dc) = match edge {
            LEFT => (0, -1),
            RIGHT => (0, c.col_span),
            TOP => (-1, 0),
            _ => (c.row_span, 0),
        };
        let (row, col) = (c.row + dr, c.col + dc);
        (col >= 0 && row >= 0 && col < self.t.cols && row < self.t.rows).then(|| self.at(row, col))
    }

    /// sharesAxis.
    fn shares_axis(&self, i: usize, edge: usize, j: usize, competing: usize) -> bool {
        let (c, o) = (self.cell(i), self.cell(j));
        match edge {
            TOP => c.row == o.row + if competing == BOTTOM { o.row_span } else { 0 },
            BOTTOM => c.row + c.row_span == o.row + if competing == TOP { 0 } else { o.row_span },
            LEFT => c.col == o.col + if competing == RIGHT { o.col_span } else { 0 },
            _ => c.col + c.col_span == o.col + if competing == LEFT { 0 } else { o.col_span },
        }
    }

    /// cellEdgeData.
    fn cell_edge(&self, i: Option<usize>, edge: usize) -> EdgeData {
        let Some(i) = i else { return INVALID_EDGE };
        let c = self.cell(i);
        let f = &c.format;
        if f.has(prop::TABLE_CELL_BORDER_STYLE_TBLR[TBLR[edge]]) {
            let p = prop::TABLE_CELL_BORDER_TBLR[TBLR[edge]];
            let width = f.get(p).map_or(3.0, |v| v.to_real());
            EdgeData { width, cell: Some(i), edge, class: 4 }
        } else if self.t.draw_grid {
            let outermost = (edge == LEFT && c.col == 0) || (edge == TOP && c.row == 0) || (edge == RIGHT && c.col + c.col_span >= self.t.cols) || (edge == BOTTOM && c.row + c.row_span >= self.t.rows);
            let border = self.t.format.double(prop::FRAME_BORDER);
            if outermost && border > 1.0 {
                return EdgeData { width: border, cell: Some(i), edge, class: 3 };
            }
            EdgeData { width: 1.0, cell: Some(i), edge, class: 2 }
        } else {
            EdgeData { width: 0.0, cell: Some(i), edge, class: 1 }
        }
    }

    /// axisEdgeData.
    fn axis_edge(&self, i: usize, edge: usize) -> EdgeData {
        let mut r = self.cell_edge(Some(i), edge);
        if !self.t.border_collapse {
            return r;
        }
        let ac = self.adjacent(i, edge);
        r = edge_max(r, self.cell_edge(ac, adjacent_edge(edge)));
        if let Some(ac) = ac {
            let must = if edge == TOP || edge == BOTTOM { !self.shares_axis(i, LEFT, ac, LEFT) } else { !self.shares_axis(i, TOP, ac, TOP) };
            if must {
                r = edge_max(r, self.cell_edge(self.adjacent(ac, adjacent_edge(edge)), edge));
            }
        }
        r
    }

    /// checkJoinedEdge.
    fn check_joined(&self, i: usize, competing: usize, ed: &EdgeData, could_continue: bool, max_comp: &mut EdgeData, max_orth: Option<&mut EdgeData>) {
        let c = self.axis_edge(i, competing);
        if edge_lt(ed, &c) {
            *max_comp = c;
        } else if c.width == ed.width && ((((ed.edge == competing) || ed.edge == adjacent_edge(competing)) && could_continue) || (!vertical(ed.edge) && vertical(competing))) {
            *max_comp = c;
        }
        if let Some(mo) = max_orth
            && c.width > mo.width
        {
            *mo = c;
        }
    }

    /// prioritizedEdgeAnchorOffset.
    fn anchor_offset(&self, i: usize, ed: &EdgeData, orth: usize, could_continue: bool, ignore_above: bool) -> f64 {
        let (mut max_comp, mut max_orth) = (INVALID_EDGE, INVALID_EDGE);
        self.check_joined(i, orth, ed, false, &mut max_comp, Some(&mut max_orth));
        if self.t.border_collapse {
            if (!vertical(ed.edge) || !ignore_above)
                && let Some(cc) = self.adjacent(i, orth)
            {
                self.check_joined(cc, ed.edge, ed, could_continue, &mut max_comp, None);
            }
            if (ed.edge != TOP || !ignore_above)
                && let Some(cc) = self.adjacent(i, ed.edge)
                && self.shares_axis(i, orth, cc, orth)
            {
                self.check_joined(cc, orth, ed, false, &mut max_comp, Some(&mut max_orth));
            }
        }
        let priority = edge_lt(&max_comp, ed);
        if self.t.border_collapse {
            let o = max_orth.width / 2.0;
            if priority { -o } else { o }
        } else if priority {
            0.0
        } else {
            max_orth.width
        }
    }

    /// The brush colour of a cell edge's QBrush property: black when there is none.
    fn edge_brush(&self, f: &crate::format::Format, p: u32) -> Result<u32, Unsupported> {
        match f.get(p) {
            None => Ok(0xff00_0000),
            Some(crate::format::Value::Brush(c)) => Ok(*c),
            Some(_) => Err(Unsupported::Table(self.ti, "a cell border brush without a colour")),
        }
    }

    /// drawCellBorder (qtextdocumentlayout.cpp:1557-1695) for one edge of cell `i` in
    /// `br` (x, y, width, height).
    #[allow(clippy::too_many_arguments)]
    fn draw_cell_border(&self, i: usize, br: (f64, f64, f64, f64), edge: usize, force_header_row: i32, adjust_top: bool, adjust_bottom: bool, ignore_above: bool, out: &mut Page) -> Result<(), Unsupported> {
        let ed = self.axis_edge(i, edge);
        if ed.width == 0.0 {
            return Ok(());
        }
        let owner = ed.cell.expect("an edge with a width has a cell");
        let f = &self.cell(owner).format;
        let (style, color) = if ed.class != 4 && self.t.draw_grid {
            let c = match self.t.format.get(prop::FRAME_BORDER_BRUSH) {
                Some(crate::format::Value::Brush(c)) => *c,
                _ => return Err(Unsupported::Table(self.ti, "a border brush without a colour")),
            };
            (self.t.format.int(prop::FRAME_BORDER_STYLE), c)
        } else {
            let k = TBLR[ed.edge];
            (f.int(prop::TABLE_CELL_BORDER_STYLE_TBLR[k]), self.edge_brush(f, prop::TABLE_CELL_BORDER_BRUSH_TBLR[k])?)
        };
        if style == 0 {
            return Ok(());
        }
        let header = if force_header_row != -1 { self.at(force_header_row, self.cell(i).col) } else { i };
        let (x, y, w, h) = br;
        let (mut wh, mut wv) = (0.0, 0.0);
        let (mut p1, mut p2);
        match edge {
            TOP => {
                wv = ed.width;
                p1 = (x + self.anchor_offset(i, &ed, LEFT, false, ignore_above).floor(), y);
                p2 = (x + w - self.anchor_offset(i, &ed, RIGHT, true, ignore_above).ceil(), y);
            }
            BOTTOM => {
                wv = ed.width;
                p1 = (x + self.anchor_offset(i, &ed, LEFT, false, false).floor(), y + h - wv);
                p2 = (x + w - self.anchor_offset(i, &ed, RIGHT, true, false).ceil(), y + h - wv);
            }
            _ => {
                wh = ed.width;
                let left = if edge == LEFT { x } else { x + w - wh };
                let top_anchor = if force_header_row != -1 { BOTTOM } else { TOP };
                p1 = (left, y + if adjust_top { self.anchor_offset(header, &ed, top_anchor, false, ignore_above).floor() } else { 0.0 });
                p2 = (left, y + h + if adjust_bottom { -self.anchor_offset(i, &ed, BOTTOM, true, false).ceil() } else { 0.0 });
            }
        }
        if self.t.border_collapse {
            let o = ed.width / 2.0;
            let d = match edge {
                TOP => (0.0, -o.ceil()),
                BOTTOM => (0.0, o.floor()),
                LEFT => (-o.ceil(), 0.0),
                _ => (o.floor(), 0.0),
            };
            p1 = (p1.0 + d.0, p1.1 + d.1);
            p2 = (p2.0 + d.0, p2.1 + d.1);
        }
        q_draw_edge(self.ti, (p1.0, p1.1, p2.0 + wh, p2.1 + wv), edge, style, color, out)
    }

    /// drawTableCellBorder (qtextdocumentlayout.cpp:1697-1791): cell `i` at `cr` on every page it
    /// spans, its top and bottom edges suppressed and its side anchors left alone where a page
    /// break cuts the row.
    fn table_cell_border(&self, doc: &Document, i: usize, cr: (f64, f64, f64, f64), out: &mut Page) -> Result<(), Unsupported> {
        let t = self.t;
        let c = self.cell(i);
        let ph = doc.page_height;
        let mut top_after = t.effective_top_margin + t.cell_spacing + t.border;
        let bottom_margin = t.effective_bottom_margin + t.cell_spacing + t.border;
        let hrc = t.format.int(prop::TABLE_HEADER_ROW_COUNT);
        if hrc.min(t.rows - 1) > 0 && c.row >= hrc.min(t.rows - 1) {
            top_after += t.header_height;
        }
        let pages = |r: (f64, f64, f64, f64)| if ph > 0.0 { ((r.1 / ph) as i32, ((r.1 + r.3) / ph) as i32) } else { (0, 0) };
        let (tp, bp) = pages(cr);
        let offset = cr.1 - t.row_positions[c.row as usize];
        let rect_of = |j: usize| {
            let r = self.cell(j).rect;
            (r.0, r.1 + offset, r.2, r.3)
        };
        let last_header_row = hrc - 1;
        let has_header = hrc > 0;
        let is_header = c.row < hrc;
        let is_first = c.row == last_header_row + 1;
        let is_last = c.row + c.row_span >= t.rows;
        for page in tp..=bp {
            let (x, mut y, w, mut h) = to_rect(cr);
            if tp != bp {
                let t0 = y.max(page as f64 * ph + top_after);
                let b0 = (y + h).min((page + 1) as f64 * ph - bottom_margin);
                if b0 <= t0 {
                    continue;
                }
                (y, h) = (t0, b0 - t0);
            }
            if !(w > 0.0 && h > 0.0) {
                continue;
            }
            let prev_on_prev = !is_first && !is_header && self.adjacent(i, TOP).is_some_and(|j| pages(rect_of(j)).1 < page);
            let next_on_next = !is_last && self.adjacent(i, BOTTOM).is_some_and(|j| pages(rect_of(j)).0 > page);
            let (starts, ends) = (page == tp, page == bp);
            let starts_top = !has_header && starts && prev_on_prev;
            let starts_below_header = has_header && starts && prev_on_prev;
            let collapse = t.border_collapse;
            let suppress_top = if collapse { !is_header && (!starts || starts_below_header) } else { !starts };
            let suppress_bottom = if collapse { !is_header && (!ends || next_on_next) } else { !ends };
            let no_adjust_top = if collapse { !has_header && !starts } else { !starts };
            let r = (x, y, w, h);
            if !suppress_top {
                self.draw_cell_border(i, r, TOP, -1, true, true, starts_top, out)?;
            }
            let fhr = if suppress_top { last_header_row } else { -1 };
            self.draw_cell_border(i, r, LEFT, fhr, !no_adjust_top, !suppress_bottom, starts_top, out)?;
            self.draw_cell_border(i, r, RIGHT, fhr, !no_adjust_top, !suppress_bottom, starts_top, out)?;
            if !suppress_bottom {
                self.draw_cell_border(i, r, BOTTOM, -1, true, true, false, out)?;
            }
        }
        Ok(())
    }

    /// cellClipTest's rect: grown by half the collapsed edges, or by the table border.
    fn clip_rect(&self, i: usize, (x, y, w, h): (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
        if self.t.border_collapse {
            let (l, tp, r, b) = (self.axis_edge(i, LEFT).width / 2.0, self.axis_edge(i, TOP).width / 2.0, self.axis_edge(i, RIGHT).width / 2.0, self.axis_edge(i, BOTTOM).width / 2.0);
            (x - l, y - tp, w + l + r, h + tp + b)
        } else {
            let b = self.t.border;
            (x - b, y - b, w + 2.0 * b, h + 2.0 * b)
        }
    }
}

/// The borders drawFrame and drawTableCell paint for the tables that meet the band [top,
/// bottom) (qtextdocumentlayout.cpp:1043-1172, 1793-1916): without border-collapse,
/// drawFrameDecoration's border around the frame (margins inside, `border` thick) and, for a
/// cell that sets no border of its own, a 1 px border in the opposite style (inset for outset,
/// ridge for groove), both in the table's border brush; then drawTableCellBorder for a cell
/// with its own borders, or every cell of a collapsed table with a border. Cells are those of
/// the rows the clip reaches that pass cellClipTest. Header rows are drawn again, borders and
/// text, at the top of each later page the table reaches. Refused: border styles other than
/// solid, inset and outset (a double border 2 px or less is solid), a brush without a colour,
/// and repeated headers of a nested table.
/// QTextDocumentLayoutPrivate::drawFlow for the root frame (owner None) or one table cell: its
/// blocks and child tables in document order, each table drawn whole (drawFrame, drawTableCell
/// with the cell's own flow) before the content after it. A table's place is its first block.
fn flow(doc: &Document, layout: &DocumentLayout, offsets: &[(f64, f64)], owner: Option<(usize, usize)>, top: f64, bottom: f64, page: &mut Page) -> Result<(), Unsupported> {
    enum Item {
        Block(usize),
        Table(usize),
    }
    let mut items: Vec<(usize, Item)> = (0..doc.blocks.len()).filter(|&b| layout.owners[b] == owner).map(|b| (b, Item::Block(b))).collect();
    for (ti, t) in layout.tables.iter().enumerate() {
        if t.parent == owner {
            let first = layout.owners.iter().position(|o| o.is_some_and(|(x, _)| x == ti)).unwrap_or(usize::MAX);
            items.push((first, Item::Table(ti)));
        }
    }
    items.sort_by_key(|(k, item)| (*k, matches!(item, Item::Block(_))));
    for (_, item) in items {
        match item {
            Item::Block(b) => block(doc, layout, b, 0.0, top, bottom, page)?,
            Item::Table(ti) => table(doc, layout, offsets, ti, top, bottom, page)?,
        }
    }
    Ok(())
}

/// drawFrame for table ti: its decoration, then each cell the clip reaches (drawTableCell).
fn table(doc: &Document, layout: &DocumentLayout, offsets: &[(f64, f64)], ti: usize, top: f64, bottom: f64, page: &mut Page) -> Result<(), Unsupported> {
    let ph = if doc.page_height > 0.0 { doc.page_height } else { f64::MAX };
    let (t, off) = (&layout.tables[ti], &offsets[ti]);
    {
        if off.1 > bottom || off.1 + t.size.1 < top || off.0 > doc.page_width || off.0 + t.size.0 < 0.0 {
            return Ok(());
        }
        let cells = Cells { ti, t };
        let style = t.format.int(prop::FRAME_BORDER_STYLE);
        let border = t.border;
        let table_brush = || match t.format.get(prop::FRAME_BORDER_BRUSH) {
            Some(crate::format::Value::Brush(c)) => Ok(*c),
            _ => Err(Unsupported::Table(ti, "a border brush without a colour")),
        };
        // absYPos, for the pages the table covers.
        let abs_y = {
            let mut y = t.position.1;
            let mut p = t.parent;
            while let Some((pt, _)) = p {
                y += layout.tables[pt].position.1;
                p = layout.tables[pt].parent;
            }
            y
        };
        let header_rows = t.format.int(prop::TABLE_HEADER_ROW_COUNT).min(t.rows - 1);
        let (start_page, end_page) = ((abs_y / ph) as i32, ((abs_y + t.size.1) / ph) as i32);
        // drawFrameDecoration, without border-collapse: the background inside the margins and
        // border, then the border.
        if !t.border_collapse
            && let Some(c) = background_color(&t.format, "a table background without a solid colour", |w| Unsupported::Table(ti, w))?
        {
            let (lm, rm, tm, bm) = (t.left_margin, t.right_margin, t.top_margin, t.bottom_margin);
            page.background(Fill { rect: (off.0 + lm + border, off.1 + tm + border, t.size.0 - lm - rm - 2.0 * border, t.size.1 - tm - bm - 2.0 * border), color: c });
        }
        if !t.border_collapse && border != 0.0 {
            let (lm, rm, tm, bm) = (t.left_margin, t.right_margin, t.top_margin, t.bottom_margin);
            let w = t.size.0 - 2.0 * border - lm - rm;
            let h = t.size.1 - 2.0 * border - tm - bm;
            draw_border(doc, ti, (off.0 + lm, off.1 + tm, w + border, h + border), t.effective_top_margin, t.effective_bottom_margin, border, table_brush()?, style, page)?;
        }
        let cell_style = match style {
            9 => 10,
            10 => 9,
            7 => 8,
            8 => 7,
            s => s,
        };
        let bottom_margin = t.effective_bottom_margin + t.cell_spacing + border;
        let visible = |i: usize, r: (f64, f64, f64, f64)| {
            let (x, y, w, h) = cells.clip_rect(i, r);
            w > 0.0 && h > 0.0 && x < doc.page_width && x + w > 0.0 && y < bottom && y + h > top
        };
        // drawTableCell's borders for cell i at r.
        let draw_cell = |i: usize, r: (f64, f64, f64, f64), out: &mut Page| -> Result<(), Unsupported> {
            let c = cells.cell(i);
            let configured = prop::TABLE_CELL_BORDER_TBLR.iter().any(|&p| c.format.has(p));
            let mut top_margin = t.effective_top_margin + t.cell_spacing + border;
            if c.row >= header_rows {
                top_margin += t.header_height;
            }
            if !t.border_collapse && border != 0.0 && !configured {
                draw_border(doc, ti, (r.0 - 1.0, r.1 - 1.0, r.2 + 1.0, r.3 + 1.0), top_margin, bottom_margin, 1.0, table_brush()?, cell_style, out)?;
            }
            // The cell's background, cut to each page's margins and the clip when the cell
            // spans pages (qtextdocumentlayout.cpp:1864-1893).
            if let Some(col) = background_color(&c.format, "a cell background without a solid colour", |w| Unsupported::Table(ti, w))? {
                let pages = |v: f64| if doc.page_height > 0.0 { (v / doc.page_height) as i32 } else { 0 };
                let (tp, bp) = (pages(r.1), pages(r.1 + r.3));
                if tp == bp {
                    out.background(Fill { rect: r, color: col });
                } else {
                    for pg in tp..=bp {
                        let (x, y, w, h) = to_rect(r);
                        let t0 = (f64::from(pg) * doc.page_height + top_margin).max(top);
                        let b0 = (f64::from(pg + 1) * doc.page_height - bottom_margin).min(bottom);
                        let (ny, nb) = (y.max(t0), (y + h).min(b0));
                        if nb > ny {
                            out.background(Fill { rect: (x, ny, w, nb - ny), color: col });
                        }
                    }
                }
            }
            if configured || (t.border_collapse && border != 0.0) {
                cells.table_cell_border(doc, i, r, out)?;
            }
            Ok(())
        };
        let mut anchors: Vec<usize> = (0..t.cells.len()).collect();
        anchors.sort_by_key(|&i| (t.cells[i].row, t.cells[i].col));
        // The repeated header rows, on the page being drawn when it is a later page of the table.
        let here = (top / ph).round() as i32;
        if header_rows > 0 && here > start_page && here <= end_page {
            if t.parent.is_some() {
                return Err(Unsupported::Table(ti, "repeated header rows of a nested table"));
            }
            let page_top = f64::from(here) * ph + t.effective_top_margin + t.cell_spacing + border;
            let header_offset = page_top - t.row_positions[0];
            for &i in anchors.iter().filter(|&&i| t.cells[i].row < header_rows) {
                let c = &t.cells[i];
                let r = (c.rect.0 + off.0, c.rect.1 + header_offset, c.rect.2, c.rect.3);
                if !visible(i, r) {
                    continue;
                }
                draw_cell(i, r, page)?;
                if layout.tables.iter().any(|n| n.parent == Some((ti, i))) {
                    return Err(Unsupported::Table(ti, "a table inside a repeated header cell"));
                }
                let dy = header_offset - off.1;
                for b in (0..doc.blocks.len()).filter(|&b| layout.owners[b] == Some((ti, i))) {
                    block(doc, layout, b, dy, top, bottom, page)?;
                }
            }
        }
        // The rows the clip reaches (QFixed comparisons of the row positions).
        let fx = |v: f64| (v * 64.0).round() as i64;
        let rows: Vec<i64> = t.row_positions.iter().map(|&v| fx(v)).collect();
        let lo = rows.partition_point(|&v| v < fx(top - off.1));
        let mut first_row = if lo != rows.len() && lo != 0 { lo as i32 - 1 } else { 0 };
        let hi = rows.partition_point(|&v| v <= fx(bottom - off.1));
        let last_row = if hi != rows.len() { hi as i32 + 1 } else { t.rows };
        for col in 0..t.cols {
            first_row = first_row.min(t.cells[cells.at(first_row, col)].row);
        }
        for &i in &anchors {
            let c = &t.cells[i];
            if c.row < first_row || c.row >= last_row {
                continue;
            }
            let r = (c.rect.0 + off.0, c.rect.1 + off.1, c.rect.2, c.rect.3);
            if visible(i, r) {
                draw_cell(i, r, page)?;
                flow(doc, layout, offsets, Some((ti, i)), top, bottom, page)?;
            }
        }
    }
    Ok(())
}

/// qRound(double), as QPointF::toPoint uses it.
fn qround(d: f64) -> f64 {
    if d >= 0.0 { (d + 0.5).trunc() } else { (d - 0.5).trunc() }
}

/// drawListItem (qtextdocumentlayout.cpp:2099-2235): pos is the block's position rounded to
/// whole pixels plus the first line's naturalTextRect top left, also rounded (plus its width
/// right to left); the marker is `size` wide, one space plus its width left of pos (one space
/// right of it, right to left), centred on the font height (integer halves where Qt has ints).
/// It is drawn with the block char format's foreground, else the palette's text colour. A numbered marker's text is drawn with
/// its own layout at (r.left, pos.y), so its baseline is pos.y plus that line's ascent.
fn marker(index: usize, b: &crate::document::Block, bl: &BlockLayout, m: &crate::layout::ListMarker, out: &mut Page) -> Result<(), Unsupported> {
    use crate::html::list_style as ls;
    let rtl = crate::layout::text_direction(b);
    let Some(line) = bl.lines.first() else { return Ok(()) };
    let space = justify(index, b, &bl.items, line)?;
    let tx = (Fixed::from_real(line.x) + align(b, line, space.is_some())).to_real();
    let ty = line.y - bl.y;
    let mut pos = (qround(bl.rect.0) + qround(tx), qround(bl.rect.1) + qround(ty));
    // Right to left the marker goes right of the first line's natural text rect.
    if rtl {
        pos.0 += line.natural_text_width;
    }
    let (w, h) = if m.style <= ls::DECIMAL { (f64::from(m.text_width), f64::from(m.height)) } else {
        let w = f64::from(m.line_spacing / 3);
        (w, w)
    };
    let mut x = if rtl { pos.0 + f64::from(m.space) } else { pos.0 - f64::from(m.space) - w };
    let y = pos.1 + f64::from(m.height / 2) - h / 2.0;
    let color = foreground(index, &b.char_format)?;
    // A checkbox: r moves left by lineSpacing / 6 (an int), the box is r grown by that much on
    // every side, and the bullet is not drawn; a numbered item's text moves with r.
    if m.checkbox != 0 {
        let adj = f64::from(m.line_spacing / 6);
        x -= adj;
        let cross = (m.checkbox == 2).then_some((x, y, w, h));
        out.bullet(Bullet::Check { outer: (x - adj, y - adj, w + 2.0 * adj, h + 2.0 * adj), cross, color });
    }
    match m.style {
        ls::SQUARE | ls::CIRCLE | ls::DISC if m.checkbox != 0 => {}
        ls::SQUARE => out.bullet(Bullet::Square(x, y, w, h, color)),
        ls::CIRCLE => out.bullet(Bullet::Circle(x + 0.5, y + 0.5, w, h, color)),
        ls::DISC => out.bullet(Bullet::Disc(x, y, w, h, color)),
        _ => {
            // Its own QTextLayout with AlignLeft | AlignAbsolute in the block's direction: items
            // in visual order from r.left, a right-to-left item's glyphs placed from its right.
            let baseline = pos.1 + m.ascent.to_real();
            let mut px = Fixed::from_real(x);
            let levels: Vec<u8> = m.items.iter().map(|it| it.bidi_level).collect();
            for v in visual_order(&levels) {
                let it = &m.items[v];
                if it.kind != ItemKind::Text {
                    continue;
                }
                let mut glyphs = Vec::new();
                let shown: Vec<usize> = (0..it.glyphs.len()).filter(|&g| !it.dont_print[g]).collect();
                if it.bidi_level % 2 == 1 {
                    let total = shown.iter().fold(Fixed::ZERO, |w, &g| w + it.advances[g]);
                    let mut xpos = px + total;
                    for &g in &shown {
                        xpos = xpos - it.advances[g];
                        glyphs.push(placed(it, g, xpos, baseline));
                    }
                    px = px + total;
                } else {
                    for &g in &shown {
                        glyphs.push(placed(it, g, px, baseline));
                        px = px + it.advances[g];
                    }
                }
                if !glyphs.is_empty() {
                    out.run(Run { block: index, font: it.font, glyphs, color });
                }
            }
        }
    }
    Ok(())
}

/// One line as QTextLine::draw_internal paints it: every item's character background
/// (fillRect of the item's x and width by the line's top and height, toAlignedRect), then the
/// items, glyph runs and inline images, then the decorations.
pub fn line_runs(doc: &Document, index: usize, b: &crate::document::Block, bl: &BlockLayout, line: &Line) -> Result<Page, Unsupported> {
    let items = &bl.items;
    let from = line.text_start;
    // Trailing spaces draw nothing, and QTextLine::glyphRuns leaves them out.
    let end = from + line.length;
    let space = justify(index, b, items, line)?;
    let mut x = Fixed::from_real(bl.rect.0 + line.x) + align(b, line, space.is_some());
    let baseline = bl.rect.1 + (line.y - bl.y) + line.ascent;
    let mut runs = Vec::new();
    let mut images = Vec::new();
    let mut decorations = Vec::new();
    let mut waves = Vec::new();
    let mut backgrounds = Vec::new();
    // Runs, images and wave underlines in item order, as indexes into their vectors.
    enum Out {
        Run(usize),
        Image(usize),
        Wave(usize),
    }
    let mut items_out: Vec<Out> = Vec::new();
    let line_top = bl.rect.1 + (line.y - bl.y);
    let mut char_background = |f: Option<&crate::format::Format>, x0: Fixed, x1: Fixed| -> Result<(), Unsupported> {
        if let Some(f) = f
            && let Some(c) = background_color(f, "a text background without a solid colour", |w| Unsupported::Text(index, w))?
        {
            let (l, r) = (x0.to_real().floor(), x1.to_real().ceil());
            // draw_internal's `line` is the QScriptLine, whose height() is not ceiled (unlike
            // QTextLine::height): ascent + descent + leading, leadingIncluded being set for
            // every document line (layout_block).
            let (t, bt) = (line_top.floor(), (line_top + line.ascent + line.descent + line.leading.max(0.0)).ceil());
            backgrounds.push(Fill { rect: (l, t, r - l, bt - t), color: c });
        }
        Ok(())
    };
    if line.length == 0 {
        return Ok(Page::default());
    }
    // QTextLineItemIterator: the items from the line's first to the one holding its last
    // character (trailing spaces excluded), in visual order.
    let first = find_item(items, from);
    let last = find_item(items, end - 1);
    let levels: Vec<u8> = items[first..=last].iter().map(|it| it.bidi_level).collect();
    for v in visual_order(&levels) {
        let k = first + v;
        let it = &items[k];
        let len = items.get(k + 1).map_or(b.text.len(), |n| n.position) - it.position;
        let (s, e) = (it.position.max(from), (it.position + len).min(end));
        match it.kind {
            ItemKind::Object => {
                // QTextLineItemIterator::next gives an object its width; draw_internal puts it at
                // (x, baseline - ascent) with the item's height (only the default vertical
                // alignment gets through layout). drawInlineObject skips a float's character.
                let f = b.ranges.iter().find(|(st, len, _)| it.position >= *st && it.position < st + len).map(|r| &r.2);
                let float = f.and_then(|f| doc.object_for_format(f)).is_some_and(|ff| ff.int(prop::CSS_FLOAT) != 0);
                if !float && let Some(f) = f {
                    let rect = (x.to_real(), baseline - it.ascent.to_real(), it.width.to_real(), (it.ascent + it.descent).to_real());
                    items_out.push(Out::Image(images.len()));
                    images.push(Image { name: f.string(prop::IMAGE_NAME), rect });
                }
                char_background(f, x, x + it.width)?;
                x = x + it.width;
                continue;
            }
            ItemKind::Tab => return Err(Unsupported::Tab(index)),
            ItemKind::LineOrParagraphSeparator | ItemKind::Text => {}
        }
        if s >= e {
            continue;
        }
        let (gs, ge) = glyph_range(it, len, s - it.position, e - it.position);
        let format = b.ranges.iter().find(|(st, len, _)| it.position >= *st && it.position < st + len).map(|r| &r.2);
        let (color, underline, strike_out, overline, underline_color) = if it.kind == ItemKind::Text { text_style(index, format)? } else { (BLACK, 0, false, false, None) };
        let start_x = x;
        // QTextLineItemIterator::next: a soft hyphen that ends the line is shown (shaping gave
        // it the hyphen's glyph and advance, qtextengine.cpp:1335).
        let shown = (it.position + len >= end && b.text[end - 1] == 0xad && ge > gs).then_some(ge - 1);
        let printed = |g: usize| !it.dont_print[g] || shown == Some(g);
        let just = |g: usize| space.as_ref().map_or(Fixed::ZERO, |v| v[k].get(g).copied().unwrap_or(Fixed::ZERO));
        let mut glyphs = Vec::with_capacity(ge - gs);
        if it.bidi_level % 2 == 1 {
            // QFontEngine::getGlyphPositions with RightToLeft (qfontengine.cpp:279-341): glyphs
            // are stored in logical order; start from the run's whole width (advances and
            // justification), step back by a glyph's advance, place it, then step back by its
            // justification, so a glyph's own justification space lands on its left.
            let total = (gs..ge).filter(|&g| printed(g)).fold(Fixed::ZERO, |w, g| w + it.advances[g] + just(g));
            let mut xpos = x + total;
            for g in (gs..ge).filter(|&g| printed(g)) {
                xpos = xpos - it.advances[g];
                glyphs.push(placed(it, g, xpos, baseline));
                xpos = xpos - just(g);
            }
            x = x + total;
        } else {
            for g in (gs..ge).filter(|&g| printed(g)) {
                glyphs.push(placed(it, g, x, baseline));
                x = x + it.advances[g] + just(g);
            }
        }
        let wave_from = decorations.len();
        if it.kind == ItemKind::Text && (underline != 0 || strike_out || overline) && ge > gs {
            // drawTextItem's split by engine (the glyphs' high byte), each part as wide as its
            // effective advances, laid out from the run's left or, right to left, its right.
            let rtl = it.bidi_level % 2 == 1;
            let mut px = if rtl { x } else { start_x };
            let mut g = gs;
            while g < ge {
                let which = it.glyphs[g] >> 24;
                let mut w = Fixed::ZERO;
                let mut end = g;
                while end < ge && it.glyphs[end] >> 24 == which {
                    if printed(end) {
                        w = w + it.advances[end] + just(end);
                    }
                    end += 1;
                }
                if rtl {
                    px = px - w;
                }
                decorations.push(Decoration { font: it.font, engine: which as usize, x: px.to_real(), y: baseline, width: w.to_real(), underline, strike_out, overline, color, underline_color });
                if !rtl {
                    px = px + w;
                }
                g = end;
            }
        }
        char_background(format, start_x, x)?;
        if it.kind == ItemKind::Text && !glyphs.is_empty() {
            items_out.push(Out::Run(runs.len()));
            runs.push(Run { block: index, font: it.font, glyphs, color });
        }
        if underline == 6 {
            // drawTextItem draws a wave right after the glyphs of each engine's part.
            for d in &decorations[wave_from..] {
                items_out.push(Out::Wave(waves.len()));
                waves.push(d.clone());
            }
        }
    }
    let mut out = Page::default();
    for bg in backgrounds {
        out.background(bg);
    }
    let (mut runs, mut images) = (runs.into_iter().map(Some).collect::<Vec<_>>(), images.into_iter().map(Some).collect::<Vec<_>>());
    for o in items_out {
        match o {
            Out::Image(k) => out.image(images[k].take().expect("each image once")),
            Out::Run(k) => out.run(runs[k].take().expect("each run once")),
            Out::Wave(k) => out.wave(waves[k].clone()),
        }
    }
    out.decorations(decorations);
    Ok(out)
}

/// A glyph at pen position x on the baseline, moved by its shaping offset (getGlyphPositions:
/// xpos + offsets[i].x, ypos + offsets[i].y; qfontengine.cpp:299-300, 351-352).
fn placed(it: &Item, g: usize, x: Fixed, baseline: f64) -> Glyph {
    let (dx, dy) = it.offsets[g];
    Glyph { id: it.glyphs[g], x: (x + dx).to_real(), y: baseline + dy.to_real() }
}

/// The glyphs of characters [s, e) of an item (logClusters; a cluster belongs to the character
/// that starts it).
fn glyph_range(it: &Item, len: usize, s: usize, e: usize) -> (usize, usize) {
    let gs = it.log_clusters.get(s).map_or(it.glyphs.len(), |&g| g as usize);
    let ge = if e >= len { it.glyphs.len() } else { it.log_clusters[e] as usize };
    (gs, ge.max(gs))
}

/// The option's alignment layoutBlock sets: the block format's (Qt::AlignLeft when it has none,
/// the document's default option), through QGuiApplicationPrivate::visualAlignment, which
/// swaps left and right for a right-to-left block unless it is absolute and marks it absolute
/// (qtextdocumentlayout.cpp:3464-3468, qguiapplication_p.h:176-186).
fn visual_alignment(b: &crate::document::Block) -> i32 {
    let mut a = if b.format.has(prop::BLOCK_ALIGNMENT) { b.format.int(prop::BLOCK_ALIGNMENT) } else { 1 };
    if a & 0x1f == 0 {
        a |= 1;
    }
    if a & 0x10 == 0 && a & 3 != 0 {
        if crate::layout::text_direction(b) {
            a ^= 3;
        }
        a |= 0x10;
    }
    a
}

/// QTextEngine::alignLine (qtextengine.cpp:3542-3557): nothing once justify has run, else the
/// visual alignment's offset; a justified block's unjustified line aligns right when the block
/// is right to left.
fn align(b: &crate::document::Block, line: &Line, justified: bool) -> Fixed {
    if justified {
        return Fixed::ZERO;
    }
    let mut a = visual_alignment(b);
    if a & 8 != 0 && crate::layout::text_direction(b) {
        a = 2;
    }
    let (w, adv) = (Fixed::from_real(line.width), Fixed::from_real(line.text_advance));
    if a & 2 != 0 {
        w - adv
    } else if a & 4 != 0 {
        (w - adv).div_int(2)
    } else {
        Fixed::ZERO
    }
}

/// QTextEngine::justify (qtextengine.cpp:2578-2766) for a line with no kashida points: per item, the extra space (space_18d6) each glyph gets. None when the line is not
/// justified (another alignment, the end of the paragraph, a line ended by a separator, or
/// nothing to justify), which leaves alignLine to align it; Some (possibly all zero) once it is,
/// which makes alignLine return 0.
fn justify(index: usize, b: &crate::document::Block, items: &[Item], line: &Line) -> Result<Option<Vec<Vec<Fixed>>>, Unsupported> {
    if visual_alignment(b) & 0x1f != 8 {
        return Ok(None);
    }
    let from = line.text_start;
    let end = from + line.text_length;
    if end == b.text.len() {
        return Ok(None);
    }
    if end > 0 && items[find_item(items, end - 1)].kind == ItemKind::LineOrParagraphSeparator {
        return Ok(None);
    }
    // Trailing white space off, then one more character: no justification after the last.
    let mut line_length = line.length as isize;
    while line_length > 0 && u::is_space(b.text[from + line_length as usize - 1] as u32) {
        line_length -= 1;
    }
    line_length -= 1;
    if line_length <= 0 {
        return Ok(None);
    }
    let line_length = line_length as usize;
    let first = find_item(items, from);
    let last = find_item(items, from + line_length - 1);
    let mut points: Vec<(usize, usize, u8)> = Vec::new();
    let mut max_justify = 0u8;
    for k in first..=last {
        let it = &items[k];
        let len = items.get(k + 1).map_or(b.text.len(), |n| n.position) - it.position;
        let s = from.saturating_sub(it.position);
        let e = (from + line_length).saturating_sub(it.position).min(len);
        if it.glyphs.is_empty() {
            continue;
        }
        let gs = it.log_clusters[s] as usize;
        let ge = if e == len { it.glyphs.len() } else { it.log_clusters[e] as usize };
        for g in gs..ge {
            let j = it.justification.get(g).copied().unwrap_or(0);
            if j != 0 {
                points.push((k, g, j));
                max_justify = max_justify.max(j);
            }
        }
    }
    let mut space: Vec<Vec<Fixed>> = items.iter().map(|it| vec![Fixed::ZERO; it.glyphs.len()]).collect();
    // leadingSpaceWidth (qtextengine.cpp:3532-3540): a right-to-left line's trailing spaces,
    // QTextEngine::width of them (printed advances).
    let mut leading = Fixed::ZERO;
    if crate::layout::text_direction(b) && line.text_length > line.length {
        let (ts, te) = (from + line.length, from + line.text_length);
        for k in find_item(items, ts)..=find_item(items, te - 1) {
            let it = &items[k];
            let len = items.get(k + 1).map_or(b.text.len(), |n| n.position) - it.position;
            match it.kind {
                ItemKind::Object => leading = leading + it.width,
                ItemKind::Tab => return Err(Unsupported::Tab(index)),
                _ => {
                    let (gs, ge) = glyph_range(it, len, ts.max(it.position) - it.position, te.min(it.position + len) - it.position);
                    for g in gs..ge {
                        if !it.dont_print[g] {
                            leading = leading + it.advances[g];
                        }
                    }
                }
            }
        }
    }
    let mut need = Fixed::from_real(line.width) - Fixed::from_real(line.natural_text_width) - leading;
    if need < Fixed::ZERO {
        return Ok(Some(space));
    }
    let mut ty = max_justify.min(4);
    while need != Fixed::ZERO && ty > 0 {
        let mut n = points.iter().filter(|p| p.2 == ty).count() as i32;
        if n > 0 {
            for &(k, g, j) in &points {
                if j == ty {
                    let add = need.div_int(n);
                    space[k][g] = add;
                    need = need - add;
                    n -= 1;
                }
            }
        }
        ty -= 1;
    }
    Ok(Some(space))
}

/// QTextEngine::bidiReorder (qtextengine.cpp:1141): rule L2 over the items' levels. Element v
/// of the result is the logical index of the v-th item from the left.
fn visual_order(levels: &[u8]) -> Vec<usize> {
    let n = levels.len();
    let mut order: Vec<usize> = (0..n).collect();
    if n == 0 {
        return order;
    }
    let mut high = *levels.iter().max().unwrap();
    let mut low = *levels.iter().min().unwrap();
    if low % 2 == 0 {
        low += 1;
    }
    let count = n - 1;
    while high >= low {
        let mut i = 0;
        while i < count {
            while i < count && levels[i] < high {
                i += 1;
            }
            let start = i;
            while i <= count && levels[i] >= high {
                i += 1;
            }
            let end = i - 1;
            if start != end {
                order[start..=end].reverse();
            }
            i += 1;
        }
        high -= 1;
    }
    order
}

/// QTextEngine::findItem: the last item starting at or before `pos`.
fn find_item(items: &[Item], pos: usize) -> usize {
    items.iter().rposition(|it| it.position <= pos).unwrap_or(0)
}
