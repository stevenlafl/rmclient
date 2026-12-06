// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// The parts of a QTextDocument that layout reads: the root frame's format, and each block's
// text, block format, block char format and char format ranges (QTextBlock::textFormats, one
// range per run of equal format index). Built by the HTML importer, or loaded from the oracle's
// dump. SPDX-License-Identifier: LGPL-3.0-only
//
// Blocks stay a flat list, as in Qt's piece table. A table is the separators that start its
// blocks: each cell's first block starts with QTextBeginningOfFrame (U+FDD0) and the block after
// the table with QTextEndOfFrame (U+FDD1), and both carry a char format whose ObjectIndex names
// the table (QTextTablePrivate::createTable). The frame tree and the cell grid are derived from
// that, as QTextDocumentPrivate::scan_frames and QTextTablePrivate::update derive them.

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
    /// The separator that starts the block: U+2029, or U+FDD0 / U+FDD1 for a frame's start and
    /// end (BEGIN_FRAME, END_FRAME). char_format is that separator's format.
    pub sep: u16,
}

pub const PARAGRAPH: u16 = 0x2029;
pub const BEGIN_FRAME: u16 = 0xfdd0;
pub const END_FRAME: u16 = 0xfdd1;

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
    /// The document's text objects by object index (QTextDocument::object): lists, tables (by
    /// their table format) and image frames; None for a deleted list or the root frame.
    pub objects: Vec<Option<Format>>,
    /// The deviceIndependentSize of each image resource the document could load, by the image
    /// format's name (QTextImageHandler's getAs, qtextimagehandler.cpp:55). A name missing here
    /// is an image Qt could not load: it shows the 16 x 16 file-16.png fallback.
    pub image_sizes: std::collections::HashMap<String, (f64, f64)>,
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
