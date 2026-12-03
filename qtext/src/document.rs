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
    /// The document's text objects by object index (QTextDocument::object): the lists a block
    /// format's ObjectIndex points at. Frames other than the root are not modelled.
    pub objects: Vec<Option<Format>>,
}

impl Document {
    /// QTextDocument::objectForFormat: the object a format's ObjectIndex names, if any.
    pub fn object_for_format(&self, f: &Format) -> Option<&Format> {
        if !f.has(crate::format::prop::OBJECT_INDEX) {
            return None;
        }
        let i = f.int(crate::format::prop::OBJECT_INDEX);
        usize::try_from(i).ok().and_then(|i| self.objects.get(i)).and_then(|o| o.as_ref())
    }
}
