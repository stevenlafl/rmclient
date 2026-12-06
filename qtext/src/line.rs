// Copyright (C) 2016-2021 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/gui/text/qtextlayout.cpp: QTextLine::setLineWidth,
// setNumColumns and layout_helper (with LineBreakHelper and addNextCluster), and
// QScriptLine from qtextengine_p.h / qtextengine.cpp. SPDX-License-Identifier: LGPL-3.0-only
//
// The text engine is reduced to what layout_helper reads: the string, its char attributes,
// and items that are already itemized and shaped. Shaping, tab widths and inline-object
// placement come in through the Fonts trait.

use crate::breaks::CharAttributes;
use crate::fixed::{Fixed, FIXED_MAX};

/// QScriptAnalysis::Flags values that layout_helper tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Text,
    LineOrParagraphSeparator,
    Tab,
    Object,
}

/// QTextCharFormat::VerticalAlignment, for inline objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VAlign {
    #[default]
    Normal,
    Middle,
    Top,
    Bottom,
}

/// QScriptItem plus its slice of the shaped glyph layout and log clusters.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Start in the string, in UTF-16 units.
    pub position: usize,
    pub kind: ItemKind,
    /// Font engine identity (an index the Fonts trait understands).
    pub font: usize,
    /// The engine QTextEngine::fontEngine returns for this item when its one-entry cache
    /// (feCache) hits: `font`, except for a SmallCaps item. On a hit `font` there is still the
    /// layout's own QFont(), the application font, not the item's format font, so a hit gives
    /// the small caps of the application font (qtextengine.cpp:2423, 2462-2465, 2524-2527).
    pub cached_font: usize,
    pub ascent: Fixed,
    pub descent: Fixed,
    pub leading: Fixed,
    /// Width for objects (set by resizeInlineObject).
    pub width: Fixed,
    pub valign: VAlign,
    pub glyphs: Vec<u32>,
    pub advances: Vec<Fixed>,
    pub dont_print: Vec<bool>,
    pub cluster_start: Vec<bool>,
    /// QGlyphLayout::offsets (HarfBuzz x_offset, y_offset; y down), x rounded when the engine
    /// has no subpixel positions. Only drawing (getGlyphPositions) reads them.
    pub offsets: Vec<(Fixed, Fixed)>,
    /// logClusters for this item's characters: glyph index (within the item) per UTF-16 unit.
    pub log_clusters: Vec<u16>,
    /// QGlyphAttributes::justification per glyph (qt_getJustificationOpportunities): 0
    /// Prohibited, 1 Arabic_Space, 2 Character, 4 Space. Only drawing (justify) reads it.
    pub justification: Vec<u8>,
    /// QScriptAnalysis::bidiLevel. Only drawing (the line's visual order) reads it.
    pub bidi_level: u8,
}

/// QTextOption::WrapMode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapMode {
    NoWrap,
    WordWrap,
    ManualWrap,
    WrapAnywhere,
    WrapAtWordBoundaryOrAnywhere,
}

/// The parts of QTextOption layout_helper reads.
#[derive(Clone, Copy, Debug)]
pub struct TextOption {
    pub wrap: WrapMode,
    /// Alignment includes Left, Right, HCenter or Justify (the tab branch tests this).
    pub horizontally_aligned: bool,
    pub include_trailing_spaces: bool,
    pub show_line_and_paragraph_separators: bool,
}

impl Default for TextOption {
    /// QTextDocument's default: WrapAtWordBoundaryOrAnywhere, AlignLeft (from the block).
    fn default() -> Self {
        TextOption {
            wrap: WrapMode::WrapAtWordBoundaryOrAnywhere,
            horizontally_aligned: true,
            include_trailing_spaces: false,
            show_line_and_paragraph_separators: false,
        }
    }
}

/// What layout_helper asks of QFontEngine and the document layout.
pub trait Fonts {
    /// QFontEngine::getGlyphBearings right bearing.
    fn right_bearing(&self, font: usize, glyph: u32) -> f64;
    /// QFontEngine::minRightBearing.
    fn min_right_bearing(&self, font: usize) -> f64;
    fn average_char_width(&self, font: usize) -> Fixed;
    /// (ascent, descent, leading) of the block char format's font for Script_Common
    /// (QScriptLine::setDefaultHeight).
    fn default_height(&self) -> (Fixed, Fixed, Fixed);
    /// QTextEngine::calculateTabWidth.
    fn tab_width(&self, item: usize, x: Fixed) -> Fixed;
    /// QTextDocumentLayout::positionInlineObject (floats). `line_text_width` is
    /// QTextLine::naturalTextWidth of the line being laid out at that moment: Qt's layout_helper
    /// works on eng->lines[index] in place, so positionFloat sees the width committed so far.
    fn position_inline_object(&self, _item: usize, _line_text_width: Fixed) {}
}

/// QScriptLine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptLine {
    pub descent: Fixed,
    pub ascent: Fixed,
    pub leading: Fixed,
    pub x: Fixed,
    pub y: Fixed,
    pub width: Fixed,
    pub text_width: Fixed,
    pub text_advance: Fixed,
    pub from: usize,
    pub trailing_spaces: u16,
    pub length: i32,
    pub justified: bool,
    pub gridfitted: bool,
    pub has_trailing_spaces: bool,
    pub leading_included: bool,
}

impl ScriptLine {
    pub fn height(&self) -> Fixed {
        self.ascent + self.descent + if self.leading_included { self.leading.max(Fixed::ZERO) } else { Fixed::ZERO }
    }

    /// operator+=.
    fn add(&mut self, o: &ScriptLine) {
        self.leading = (self.leading + self.ascent).max(o.leading + o.ascent) - self.ascent.max(o.ascent);
        self.descent = self.descent.max(o.descent);
        self.ascent = self.ascent.max(o.ascent);
        self.text_width += o.text_width;
        self.length += o.length;
    }

    fn set_default_height(&mut self, fonts: &dyn Fonts) {
        let (a, d, l) = fonts.default_height();
        self.leading = (self.leading + self.ascent).max(l + a) - self.ascent.max(a);
        self.ascent = self.ascent.max(a);
        self.descent = self.descent.max(d);
    }
}

/// QTextEngine state that layout_helper reads and writes.
pub struct Engine<'a> {
    pub string: &'a [u16],
    pub attributes: &'a [CharAttributes],
    pub items: &'a mut [Item],
    pub option: TextOption,
    pub fonts: &'a dyn Fonts,
    /// True when the layout belongs to a QTextDocument block (QTextDocumentPrivate::get).
    pub in_document: bool,
    pub lines: Vec<ScriptLine>,
    pub min_width: Fixed,
    pub max_width: Fixed,
    pub current_max_width: Fixed,
    pub fe_cache: FontEngineCache,
}

/// QTextEngine::feCache as layout_helper sees it: the item the last fontEngine call was for, and
/// which items have been shaped in this layout. beginLayout's invalidate empties both. Shaping an
/// item calls fontEngine for it, so layout_helper's own call right after always hits.
#[derive(Clone, Debug, Default)]
pub struct FontEngineCache {
    last: Option<usize>,
    shaped: Vec<bool>,
}

impl FontEngineCache {
    /// layout_helper reaching `item`: shape it if it has no glyphs yet (objects never get any,
    /// and their shape calls no fontEngine), then fontEngine(current). Returns the engine.
    fn reach(&mut self, items: &[Item], item: usize) -> usize {
        if self.shaped.len() < items.len() {
            self.shaped.resize(items.len(), false);
        }
        let it = &items[item];
        if it.kind != ItemKind::Object && !self.shaped[item] {
            self.shaped[item] = true;
            self.last = Some(item);
        }
        let hit = self.last == Some(item);
        self.last = Some(item);
        if hit { it.cached_font } else { it.font }
    }
}

const RIGHT_BEARING_NOT_CALCULATED: Fixed = Fixed(64);

/// QChar::decompositionTag() == QChar::NoBreak: the <noBreak> decompositions in the UCD.
fn is_no_break(c: u16) -> bool {
    matches!(c, 0x00a0 | 0x0f0c | 0x2007 | 0x2011 | 0x202f)
}

struct Lbh {
    tmp: ScriptLine,
    space: ScriptLine,
    item: usize,
    glyph_count: i64,
    max_glyphs: i64,
    pos: usize,
    previous_glyph: u32,
    previous_glyph_font: usize,
    minw: Fixed,
    current_soft_hyphen_width: Fixed,
    commited_soft_hyphen_width: Fixed,
    right_bearing: Fixed,
    minimum_right_bearing: Fixed,
    font: Option<usize>,
    manual_wrap: bool,
    white_space_or_object: bool,
}

impl Lbh {
    fn calculate_new_width(&self, line: &ScriptLine) -> Fixed {
        line.text_width
            + self.tmp.text_width
            + self.space.text_width
            + if line.text_width > Fixed::ZERO { self.current_soft_hyphen_width } else { Fixed::ZERO }
            + self.negative_right_bearing()
    }

    fn negative_right_bearing(&self) -> Fixed {
        if self.right_bearing == RIGHT_BEARING_NOT_CALCULATED { Fixed::ZERO } else { self.right_bearing.abs() }
    }

    /// logClusters[currentPosition - 1]. Qt's logClusters spans the whole string and each item's
    /// entries are relative to that item's glyphs, so at an item's first position this reads the
    /// previous item's entry, which currentGlyph then indexes into the current item's glyphs.
    fn previous_log_cluster(&self, items: &[Item]) -> usize {
        let p = self.pos - 1;
        let k = items.partition_point(|it| it.position <= p) - 1;
        items[k].log_clusters[p - items[k].position] as usize
    }

    fn current_glyph(&self, items: &[Item]) -> u32 {
        items[self.item].glyphs[self.previous_log_cluster(items)]
    }

    fn save_current_glyph(&mut self, items: &[Item]) {
        self.previous_glyph = 0;
        if self.pos > 0 && self.previous_log_cluster(items) < items[self.item].glyphs.len() {
            self.previous_glyph = self.current_glyph(items);
            self.previous_glyph_font = self.font.unwrap_or(0);
        }
    }

    fn calc_right_bearing_for(&mut self, fonts: &dyn Fonts, font: usize, glyph: u32) {
        self.right_bearing = Fixed::from_real(fonts.right_bearing(font, glyph)).min(Fixed::ZERO);
    }

    fn calculate_right_bearing(&mut self, fonts: &dyn Fonts, items: &[Item]) {
        if self.pos == 0 {
            return;
        }
        let g = self.current_glyph(items);
        self.calc_right_bearing_for(fonts, self.font.unwrap_or(0), g);
    }

    fn calculate_right_bearing_for_previous_glyph(&mut self, fonts: &dyn Fonts) {
        if self.previous_glyph > 0 {
            self.calc_right_bearing_for(fonts, self.previous_glyph_font, self.previous_glyph);
        }
    }

    fn check_full_otherwise_extend(&mut self, line: &mut ScriptLine) -> bool {
        let new_width = self.calculate_new_width(line);
        if line.length != 0 && !self.manual_wrap && (new_width > line.width || self.glyph_count > self.max_glyphs) {
            return true;
        }
        let old = line.text_width;
        line.add(&self.tmp);
        line.text_width += self.space.text_width;
        line.length += self.space.length;
        self.tmp.text_width = Fixed::ZERO;
        self.tmp.length = 0;
        self.space.text_width = Fixed::ZERO;
        self.space.length = 0;
        if old != line.text_width || self.current_soft_hyphen_width > Fixed::ZERO {
            self.commited_soft_hyphen_width = self.current_soft_hyphen_width;
            self.current_soft_hyphen_width = Fixed::ZERO;
        }
        false
    }
}

/// addNextCluster. `pos` is a string position inside `it`.
fn add_next_cluster(pos: &mut usize, end: usize, line: &mut ScriptLine, glyph_count: &mut i64, it: &Item, cluster_width: Option<&mut Fixed>) {
    let lc = |p: usize| it.log_clusters[p - it.position] as usize;
    let mut glyph_position = lc(*pos);
    loop {
        *pos += 1;
        line.length += 1;
        if !(*pos < end && lc(*pos) == glyph_position) {
            break;
        }
    }
    let before = line.text_width;
    loop {
        if !it.dont_print[glyph_position] {
            line.text_width += it.advances[glyph_position];
        }
        glyph_position += 1;
        if !(glyph_position < it.glyphs.len() && !it.cluster_start[glyph_position]) {
            break;
        }
    }
    if let Some(w) = cluster_width {
        *w += line.text_width - before;
    }
    *glyph_count += 1;
}

impl Engine<'_> {
    /// QTextEngine::findItem: None (Qt's -1) past the end of the string.
    fn find_item(&self, pos: usize) -> Option<usize> {
        if pos >= self.string.len() {
            return None;
        }
        // Qt's binary search returns the last item whose position <= pos.
        let mut found = None;
        for (k, it) in self.items.iter().enumerate() {
            if it.position > pos {
                break;
            }
            found = Some(k);
        }
        found
    }

    /// QTextEngine::length(item).
    fn item_length(&self, item: usize) -> usize {
        let next = self.items.get(item + 1).map_or(self.string.len(), |n| n.position);
        next - self.items[item].position
    }

    /// QTextLayout::createLine. None where Qt returns an invalid QTextLine (end of text).
    pub fn create_line(&mut self) -> Option<usize> {
        let l = self.lines.len();
        if l > 0 && self.lines[l - 1].length < 0 {
            self.set_num_columns(l - 1, i32::MAX);
            if self.max_width > FIXED_MAX.div_int(2) {
                return None; // "QTextLayout: text too long, truncated."
            }
        }
        let from = match self.lines.last() {
            Some(p) => (p.from as i64 + p.length as i64 + p.trailing_spaces as i64) as usize,
            None => 0,
        };
        let strlen = self.string.len();
        if l > 0 && from >= strlen && (self.lines[l - 1].length == 0 || self.string[strlen - 1] != 0x2028) {
            return None;
        }
        self.lines.push(ScriptLine { from, length: -1, ..Default::default() });
        Some(l)
    }

    /// QTextLine::setLineWidth.
    pub fn set_line_width(&mut self, index: usize, width: f64) {
        let max = FIXED_MAX.to_real();
        let line = &mut self.lines[index];
        line.width = Fixed::from_real(width.clamp(0.0, max));
        if line.length != 0 && line.text_width <= line.width && line.from as i64 + line.length as i64 == self.string.len() as i64 {
            return;
        }
        line.length = 0;
        line.text_width = Fixed::ZERO;
        self.layout_helper(index, i32::MAX as i64);
    }

    /// QTextLine::setNumColumns(numColumns).
    pub fn set_num_columns(&mut self, index: usize, columns: i32) {
        let line = &mut self.lines[index];
        line.width = FIXED_MAX;
        line.length = 0;
        line.text_width = Fixed::ZERO;
        self.layout_helper(index, columns as i64);
    }

    fn layout_helper(&mut self, index: usize, max_glyphs: i64) {
        let mut line = self.lines[index];
        line.length = 0;
        line.trailing_spaces = 0;
        line.text_width = Fixed::ZERO;
        line.has_trailing_spaces = false;

        if self.items.is_empty() || line.from >= self.string.len() {
            line.set_default_height(self.fonts);
            self.lines[index] = line;
            return;
        }

        let mut lbh = Lbh {
            tmp: ScriptLine::default(),
            space: ScriptLine::default(),
            item: 0,
            glyph_count: 0,
            max_glyphs,
            pos: line.from,
            previous_glyph: 0,
            previous_glyph_font: 0,
            minw: Fixed::ZERO,
            current_soft_hyphen_width: Fixed::ZERO,
            commited_soft_hyphen_width: Fixed::ZERO,
            right_bearing: Fixed::ZERO,
            minimum_right_bearing: Fixed::ZERO,
            font: None,
            manual_wrap: false,
            white_space_or_object: true,
        };
        let wrap = self.option.wrap;
        let breakany = wrap == WrapMode::WrapAnywhere;
        let break_word_or_any = breakany || wrap == WrapMode::WrapAtWordBoundaryOrAnywhere;
        lbh.manual_wrap = wrap == WrapMode::ManualWrap || wrap == WrapMode::NoWrap;

        let mut item: Option<usize> = None;
        let mut new_item = self.find_item(line.from).expect("line.from inside the text");
        let attrs = self.attributes;
        let s = self.string;
        let fonts = self.fonts;
        let mut end = 0usize;

        let mut manually_wrapped = false;
        let mut has_inline_object = false;
        let mut reached_end_of_line = false;
        let mut max_inline_object_height = Fixed::ZERO;
        let include_trailing_spaces = self.option.include_trailing_spaces;
        let ws = |p: usize| attrs[p].white_space && !is_no_break(s[p]);

        'found: {
            while new_item < self.items.len() {
                lbh.right_bearing = RIGHT_BEARING_NOT_CALCULATED;
                if item != Some(new_item) {
                    item = Some(new_item);
                    lbh.item = new_item;
                    let cur = &self.items[new_item];
                    lbh.pos = line.from.max(cur.position);
                    end = cur.position + self.item_length(new_item);
                    let engine = self.fe_cache.reach(self.items, new_item);
                    if lbh.font != Some(engine) {
                        lbh.font = Some(engine);
                        lbh.minimum_right_bearing = Fixed::ZERO.min(Fixed::from_real(fonts.min_right_bearing(engine)));
                    }
                }
                let it = item.unwrap();
                let cur = &self.items[it];

                lbh.tmp.leading = (lbh.tmp.leading + lbh.tmp.ascent).max(cur.leading + cur.ascent) - lbh.tmp.ascent.max(cur.ascent);
                if cur.kind != ItemKind::Object {
                    lbh.tmp.ascent = lbh.tmp.ascent.max(cur.ascent);
                    lbh.tmp.descent = lbh.tmp.descent.max(cur.descent);
                }

                if cur.kind == ItemKind::Tab && self.option.horizontally_aligned {
                    lbh.white_space_or_object = true;
                    if lbh.check_full_otherwise_extend(&mut line) {
                        break 'found;
                    }
                    let x = line.x + line.text_width + lbh.tmp.text_width + lbh.space.text_width;
                    let tab_width = fonts.tab_width(it, x);
                    lbh.space.text_width += tab_width;
                    lbh.space.length += 1;
                    new_item = it + 1;
                    // fontEngine for the same item again: always a cache hit.
                    let average = fonts.average_char_width(cur.cached_font);
                    lbh.glyph_count += (tab_width / average).to_int() as i64;
                    if lbh.check_full_otherwise_extend(&mut line) {
                        break 'found;
                    }
                } else if cur.kind == ItemKind::LineOrParagraphSeparator {
                    lbh.white_space_or_object = true;
                    if line.length == 0 && lbh.tmp.length == 0 {
                        line.set_default_height(fonts);
                    }
                    if self.option.show_line_and_paragraph_separators {
                        if lbh.check_full_otherwise_extend(&mut line) {
                            break 'found;
                        }
                        add_next_cluster(&mut lbh.pos, end, &mut lbh.tmp, &mut lbh.glyph_count, cur, None);
                    } else {
                        lbh.tmp.length += 1;
                        lbh.calculate_right_bearing_for_previous_glyph(fonts);
                    }
                    line.add(&lbh.tmp);
                    manually_wrapped = true;
                    break 'found;
                } else if cur.kind == ItemKind::Object {
                    lbh.white_space_or_object = true;
                    lbh.tmp.length += 1;
                    if self.in_document {
                        fonts.position_inline_object(it, line.text_width);
                        if cur.valign != VAlign::Top && cur.valign != VAlign::Bottom {
                            lbh.tmp.ascent = lbh.tmp.ascent.max(cur.ascent);
                            lbh.tmp.descent = lbh.tmp.descent.max(cur.descent);
                        }
                    }
                    lbh.tmp.text_width += cur.width;
                    new_item = it + 1;
                    lbh.glyph_count += 1;
                    if lbh.check_full_otherwise_extend(&mut line) {
                        break 'found;
                    }
                    has_inline_object = true;
                    max_inline_object_height = max_inline_object_height.max(cur.ascent + cur.descent);
                } else if ws(lbh.pos) {
                    if lbh.pos > 0 && !attrs[lbh.pos - 1].white_space {
                        lbh.save_current_glyph(self.items);
                    }
                    lbh.white_space_or_object = true;
                    while lbh.pos < end && ws(lbh.pos) {
                        add_next_cluster(&mut lbh.pos, end, &mut lbh.space, &mut lbh.glyph_count, cur, None);
                    }
                } else {
                    if !lbh.manual_wrap && lbh.space.text_width > line.width {
                        break 'found;
                    }
                    lbh.white_space_or_object = false;
                    let mut sb_or_ws = false;
                    if lbh.pos == 0 || lbh.previous_glyph == 0 || include_trailing_spaces || !attrs[lbh.pos - 1].white_space {
                        lbh.save_current_glyph(self.items);
                    }
                    let mut accumulated = Fixed::ZERO;
                    loop {
                        add_next_cluster(&mut lbh.pos, end, &mut lbh.tmp, &mut lbh.glyph_count, cur, Some(&mut accumulated));
                        let breakable_space = lbh.pos < s.len() && ws(lbh.pos);
                        if lbh.pos >= s.len() || breakable_space || attrs[lbh.pos].line_break || lbh.tmp.text_width >= FIXED_MAX {
                            sb_or_ws = true;
                            break;
                        } else if attrs[lbh.pos].grapheme_boundary {
                            if break_word_or_any {
                                lbh.minw = accumulated.max(lbh.minw);
                                accumulated = Fixed::ZERO;
                            }
                            if breakany {
                                break;
                            }
                        }
                        if lbh.pos >= end {
                            break;
                        }
                    }
                    lbh.minw = accumulated.max(lbh.minw);

                    if lbh.pos > 0 && lbh.pos <= end && (lbh.pos == end || attrs[lbh.pos].line_break) && s[lbh.pos - 1] == 0x00ad {
                        lbh.current_soft_hyphen_width = cur.advances[cur.log_clusters[lbh.pos - 1 - cur.position] as usize];
                    }

                    if sb_or_ws || breakany {
                        let previous_right_bearing = lbh.right_bearing;
                        if lbh.calculate_new_width(&line) + lbh.minimum_right_bearing.abs() > line.width {
                            lbh.calculate_right_bearing(fonts, self.items);
                        }
                        if lbh.check_full_otherwise_extend(&mut line) {
                            if previous_right_bearing != RIGHT_BEARING_NOT_CALCULATED {
                                lbh.right_bearing = previous_right_bearing;
                            } else {
                                lbh.calculate_right_bearing_for_previous_glyph(fonts);
                            }
                            line.text_width += lbh.commited_soft_hyphen_width;
                            break 'found;
                        }
                    }
                    lbh.save_current_glyph(self.items);
                }
                if lbh.pos == end {
                    new_item = it + 1;
                }
            }
            reached_end_of_line = true;
            lbh.check_full_otherwise_extend(&mut line);
            line.text_width += lbh.commited_soft_hyphen_width;
        }

        // found:
        line.text_advance = line.text_width;
        if lbh.right_bearing == RIGHT_BEARING_NOT_CALCULATED && !lbh.white_space_or_object {
            lbh.calculate_right_bearing(fonts, self.items);
        }
        let text_width_without_bearing = line.text_width;
        line.text_width += lbh.negative_right_bearing();

        if line.length == 0 {
            line.add(&lbh.tmp);
        }

        if has_inline_object && self.in_document {
            if max_inline_object_height > line.ascent + line.descent {
                let to_add = (max_inline_object_height - line.ascent - line.descent).div_int(2);
                line.ascent += to_add;
                line.descent = max_inline_object_height - line.ascent;
            }
            let start_item = self.find_item(line.from).unwrap_or(0);
            let end_item = self.find_item(line.from + line.length as usize).unwrap_or(self.items.len());
            for cur in &mut self.items[start_item..end_item] {
                if cur.kind == ItemKind::Object {
                    let height = cur.ascent + cur.descent;
                    match cur.valign {
                        VAlign::Top => {
                            cur.ascent = line.ascent;
                            cur.descent = height - line.ascent;
                        }
                        VAlign::Middle => {
                            cur.ascent = (line.ascent + line.descent).div_int(2) - line.descent + height.div_int(2);
                            cur.descent = height - line.ascent;
                        }
                        VAlign::Bottom => {
                            cur.descent = line.descent;
                            cur.ascent = height - line.descent;
                        }
                        VAlign::Normal => {}
                    }
                }
            }
        }

        let trailing_space = if include_trailing_spaces { lbh.space.text_width } else { Fixed::ZERO };
        if self.option.wrap == WrapMode::WrapAtWordBoundaryOrAnywhere
            && ((lbh.max_glyphs != i32::MAX as i64 && lbh.glyph_count > lbh.max_glyphs)
                || (lbh.max_glyphs == i32::MAX as i64 && line.text_width > line.width - trailing_space))
        {
            self.lines[index] = line;
            self.option.wrap = WrapMode::WrapAnywhere;
            self.layout_helper(index, lbh.max_glyphs);
            self.option.wrap = WrapMode::WrapAtWordBoundaryOrAnywhere;
            return;
        }

        if lbh.manual_wrap {
            self.min_width = self.min_width.max(line.text_width);
            self.max_width = self.max_width.max(line.text_width);
        } else {
            self.min_width = self.min_width.max(lbh.minw);
            let actual = if manually_wrapped || reached_end_of_line { line.text_width } else { text_width_without_bearing };
            self.current_max_width = self.current_max_width.checked_add(actual).unwrap_or(FIXED_MAX);
            if !manually_wrapped {
                self.current_max_width = self.current_max_width.checked_add(lbh.space.text_width).unwrap_or(FIXED_MAX);
            }
            self.max_width = self.max_width.max(self.current_max_width);
            if manually_wrapped {
                self.current_max_width = Fixed::ZERO;
            }
        }

        line.text_width += trailing_space;
        if lbh.space.length != 0 {
            line.trailing_spaces = lbh.space.length as u16;
            line.has_trailing_spaces = true;
        }
        line.justified = false;
        line.gridfitted = false;
        self.lines[index] = line;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::breaks::{char_attributes, opt};

    /// Every character one glyph of a fixed advance; no bearings.
    struct Mono(Fixed);
    impl Fonts for Mono {
        fn right_bearing(&self, _: usize, _: u32) -> f64 {
            0.0
        }
        fn min_right_bearing(&self, _: usize) -> f64 {
            0.0
        }
        fn average_char_width(&self, _: usize) -> Fixed {
            self.0
        }
        fn default_height(&self) -> (Fixed, Fixed, Fixed) {
            (Fixed::from_int(10), Fixed::from_int(3), Fixed::ZERO)
        }
        fn tab_width(&self, _: usize, _: Fixed) -> Fixed {
            Fixed::from_int(80)
        }
    }

    fn item(s: &[u16], adv: Fixed) -> Item {
        let n = s.len();
        Item {
            position: 0,
            kind: ItemKind::Text,
            font: 0,
            cached_font: 0,
            ascent: Fixed::from_int(10),
            descent: Fixed::from_int(3),
            leading: Fixed::ZERO,
            width: Fixed::ZERO,
            valign: VAlign::Normal,
            glyphs: s.iter().map(|&c| c as u32).collect(),
            advances: vec![adv; n],
            dont_print: vec![false; n],
            offsets: vec![(Fixed::ZERO, Fixed::ZERO); n],
            cluster_start: vec![true; n],
            log_clusters: (0..n as u16).collect(),
            justification: vec![0; n],
            bidi_level: 0,
        }
    }

    fn wrap(text: &str, width: f64) -> Vec<(String, f64)> {
        let s: Vec<u16> = text.encode_utf16().collect();
        let a = char_attributes(&s, opt::TEXT_ENGINE);
        let mut items = vec![item(&s, Fixed::from_int(10))];
        let fonts = Mono(Fixed::from_int(10));
        let mut e = Engine {
            string: &s,
            attributes: &a,
            items: &mut items,
            option: TextOption::default(),
            fonts: &fonts,
            in_document: true,
            lines: vec![],
            min_width: Fixed::ZERO,
            max_width: Fixed::ZERO,
            current_max_width: Fixed::ZERO,
            fe_cache: Default::default(),
        };
        while let Some(k) = e.create_line() {
            e.set_line_width(k, width);
        }
        e.lines
            .iter()
            .map(|l| (String::from_utf16_lossy(&s[l.from..l.from + l.length as usize + l.trailing_spaces as usize]), l.text_width.to_real()))
            .collect()
    }

    #[test]
    fn wraps_at_spaces_and_trailing_space_is_not_counted() {
        assert_eq!(
            wrap("aaa bbb ccc", 75.0),
            [("aaa bbb ".into(), 70.0), ("ccc".into(), 30.0)],
            "the space after bbb hangs; textWidth leaves it out"
        );
    }

    #[test]
    fn a_word_wider_than_the_line_breaks_anywhere() {
        // WrapAtWordBoundaryOrAnywhere reruns with WrapAnywhere when the word alone overflows.
        assert_eq!(wrap("abcdefgh ij", 50.0), [("abcde".into(), 50.0), ("fgh ".into(), 30.0), ("ij".into(), 20.0)]);
    }

    #[test]
    fn breaks_after_hyphen_and_keeps_nbsp() {
        assert_eq!(wrap("well-known", 60.0), [("well-".into(), 50.0), ("known".into(), 50.0)]);
        assert_eq!(wrap("a\u{a0}b c", 35.0), [("a\u{a0}b ".into(), 30.0), ("c".into(), 10.0)]);
    }
}
