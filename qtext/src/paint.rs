//! Where QTextDocumentLayout::draw puts each glyph: the paint-side geometry Qt keeps out of
//! layout. For every line in a page band, QTextLine::draw_internal starts at the line's x plus
//! QTextEngine::alignLine (qtextengine.cpp:3542), which runs justify (:2578) first, and steps
//! each glyph by its effective advance (QGlyphLayout::effectiveAdvance: advance plus
//! justification space, zero when not printed). Positions are in document coordinates (page p starts at y = p * page height).
//!
//! Covered: text items in left-to-right blocks, right-to-left runs inside them included,
//! alignment left, right, centre and justify, and where images go: inline ones at the rect
//! QTextLine::draw_internal gives drawInlineObject, floats at their frame's rect, drawn by
//! drawFlow after the frame's blocks, and horizontal rules and list markers as drawBlock places
//! them. Refused (Unsupported) rather than drawn wrong:
//! right-to-left blocks and tabs. Each glyph carries its shaping offset (mark positioning), as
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
}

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
    Square(f64, f64, f64, f64),
    Circle(f64, f64, f64, f64),
    Disc(f64, f64, f64, f64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    RightToLeft(usize),
    Tab(usize),
}

/// What page `page`'s band shows: the glyph runs of every line that intersects it, in block and
/// line order, and its images, inline ones in line order and then the floats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub runs: Vec<Run>,
    pub images: Vec<Image>,
    pub rules: Vec<Rule>,
    pub bullets: Vec<Bullet>,
}

pub fn page(doc: &Document, layout: &DocumentLayout, page: i32) -> Result<Page, Unsupported> {
    let (top, bottom) = (page as f64 * doc.page_height, (page + 1) as f64 * doc.page_height);
    let mut out = Page::default();
    for (i, (b, bl)) in doc.blocks.iter().zip(&layout.blocks).enumerate() {
        for line in &bl.lines {
            let y = bl.rect.1 + (line.y - bl.y);
            if y + line.height <= top || y >= bottom {
                continue;
            }
            let (runs, images) = line_runs(doc, i, b, bl, line)?;
            out.runs.extend(runs);
            out.images.extend(images);
        }
        // drawBlock returns before anything when the block's rect misses the clip; otherwise the
        // list marker comes first (drawListItem), then the text, then the rule.
        let Some(r) = bounding_rect(bl) else { continue };
        if r.1 + r.3 < top || r.1 > bottom {
            continue;
        }
        if let Some(m) = &bl.marker {
            marker(i, b, bl, m, &mut out)?;
        }
        if b.format.has(prop::BLOCK_TRAILING_HORIZONTAL_RULER_WIDTH) {
            out.rules.push(rule(b, r));
        }
    }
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
        out.images.push(Image { name, rect: (f.x, f.y, f.width, f.height) });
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

/// qRound(double), as QPointF::toPoint uses it.
fn qround(d: f64) -> f64 {
    if d >= 0.0 { (d + 0.5).trunc() } else { (d - 0.5).trunc() }
}

/// drawListItem (qtextdocumentlayout.cpp:2099-2235) for a left-to-right block: pos is the
/// block's position rounded to whole pixels plus the first line's naturalTextRect top left,
/// also rounded; the marker is `size` wide, one space plus its width left of pos, centred on
/// the font height (integer halves where Qt has ints). A numbered marker's text is drawn with
/// its own layout at (r.left, pos.y), so its baseline is pos.y plus that line's ascent.
fn marker(index: usize, b: &crate::document::Block, bl: &BlockLayout, m: &crate::layout::ListMarker, out: &mut Page) -> Result<(), Unsupported> {
    use crate::html::list_style as ls;
    if crate::layout::text_direction(b) {
        return Err(Unsupported::RightToLeft(index));
    }
    let Some(line) = bl.lines.first() else { return Ok(()) };
    let space = justify(b, &bl.items, line);
    let tx = (Fixed::from_real(line.x) + align(b, line, space.is_some())).to_real();
    let ty = line.y - bl.y;
    let pos = (qround(bl.rect.0) + qround(tx), qround(bl.rect.1) + qround(ty));
    let (w, h) = if m.style <= ls::DECIMAL { (f64::from(m.text_width), f64::from(m.height)) } else {
        let w = f64::from(m.line_spacing / 3);
        (w, w)
    };
    let x = pos.0 - f64::from(m.space) - w;
    let y = pos.1 + f64::from(m.height / 2) - h / 2.0;
    match m.style {
        ls::SQUARE => out.bullets.push(Bullet::Square(x, y, w, h)),
        ls::CIRCLE => out.bullets.push(Bullet::Circle(x + 0.5, y + 0.5, w, h)),
        ls::DISC => out.bullets.push(Bullet::Disc(x, y, w, h)),
        _ => {
            let baseline = pos.1 + m.ascent.to_real();
            let mut px = Fixed::from_real(x);
            for it in &m.items {
                if it.kind != ItemKind::Text {
                    continue;
                }
                let mut glyphs = Vec::new();
                for g in 0..it.glyphs.len() {
                    if !it.dont_print[g] {
                        glyphs.push(placed(it, g, px, baseline));
                        px = px + it.advances[g];
                    }
                }
                if !glyphs.is_empty() {
                    out.runs.push(Run { block: index, font: it.font, glyphs });
                }
            }
        }
    }
    Ok(())
}

/// One line's runs and inline images (QTextLine::draw_internal for a left-to-right line).
pub fn line_runs(doc: &Document, index: usize, b: &crate::document::Block, bl: &BlockLayout, line: &Line) -> Result<(Vec<Run>, Vec<Image>), Unsupported> {
    if crate::layout::text_direction(b) {
        return Err(Unsupported::RightToLeft(index));
    }
    let items = &bl.items;
    let from = line.text_start;
    // Trailing spaces draw nothing, and QTextLine::glyphRuns leaves them out.
    let end = from + line.length;
    let space = justify(b, items, line);
    let mut x = Fixed::from_real(bl.rect.0 + line.x) + align(b, line, space.is_some());
    let baseline = bl.rect.1 + (line.y - bl.y) + line.ascent;
    let mut runs = Vec::new();
    let mut images = Vec::new();
    if line.length == 0 {
        return Ok((runs, images));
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
                    images.push(Image { name: f.string(prop::IMAGE_NAME), rect });
                }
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
        if it.kind == ItemKind::Text && !glyphs.is_empty() {
            runs.push(Run { block: index, font: it.font, glyphs });
        }
    }
    Ok((runs, images))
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

/// QTextEngine::alignLine for a left-to-right line: nothing once justify has run, else the
/// visual alignment's offset. The option's alignment is the block format's
/// (QTextDocumentLayout::layoutBlock via visualAlignment, a no-op for left to right).
fn align(b: &crate::document::Block, line: &Line, justified: bool) -> Fixed {
    if justified {
        return Fixed::ZERO;
    }
    let a = match b.format.int(prop::BLOCK_ALIGNMENT) {
        0 => 1,
        a => a,
    };
    let (w, adv) = (Fixed::from_real(line.width), Fixed::from_real(line.text_advance));
    if a & 2 != 0 {
        w - adv
    } else if a & 4 != 0 {
        (w - adv).div_int(2)
    } else {
        Fixed::ZERO
    }
}

/// QTextEngine::justify (qtextengine.cpp:2578-2766) for a left-to-right line with no kashida
/// points: per item, the extra space (space_18d6) each glyph gets. None when the line is not
/// justified (another alignment, the end of the paragraph, a line ended by a separator, or
/// nothing to justify), which leaves alignLine to align it; Some (possibly all zero) once it is,
/// which makes alignLine return 0.
fn justify(b: &crate::document::Block, items: &[Item], line: &Line) -> Option<Vec<Vec<Fixed>>> {
    let a = match b.format.int(prop::BLOCK_ALIGNMENT) {
        0 => 1,
        a => a,
    };
    if a & 0xf != 8 {
        return None;
    }
    let from = line.text_start;
    let end = from + line.text_length;
    if end == b.text.len() {
        return None;
    }
    if end > 0 && items[find_item(items, end - 1)].kind == ItemKind::LineOrParagraphSeparator {
        return None;
    }
    // Trailing white space off, then one more character: no justification after the last.
    let mut line_length = line.length as isize;
    while line_length > 0 && u::is_space(b.text[from + line_length as usize - 1] as u32) {
        line_length -= 1;
    }
    line_length -= 1;
    if line_length <= 0 {
        return None;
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
    // leadingSpaceWidth is 0 for a left-to-right line.
    let mut need = Fixed::from_real(line.width) - Fixed::from_real(line.natural_text_width);
    if need < Fixed::ZERO {
        return Some(space);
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
    Some(space)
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
