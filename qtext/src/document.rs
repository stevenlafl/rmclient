// The parts of a QTextDocument that layout reads: the root frame's format, and each block's
// text, block format, block char format and char format ranges (QTextBlock::textFormats, one
// range per run of equal format index). Built by the HTML importer, or loaded from the oracle's
// dump. SPDX-License-Identifier: LGPL-3.0-only

use crate::fontdb::FontSpec;
use crate::format::Format;

#[derive(Clone, Debug, Default)]
pub struct Block {
    /// QTextBlock::text(): UTF-16, without the block separator.
    pub text: Vec<u16>,
    pub format: Format,
    pub char_format: Format,
    /// (start, length, format), covering the text in order.
    pub ranges: Vec<(usize, usize, Format)>,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub page_width: f64,
    pub page_height: f64,
    /// QTextDocument::defaultFont.
    pub default_font: FontSpec,
    pub root_frame: Format,
    pub blocks: Vec<Block>,
    /// QTextDocument::indentWidth (40 by default).
    pub indent_width: f64,
}
