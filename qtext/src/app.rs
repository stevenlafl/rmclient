// The app's document pipeline around setHtml, from reMarkable.exe: the document setup
// (FUN_14070de10, _global.c:1206984) before and after setHtml, and the block pass
// (FUN_14070e1d0, _global.c:1207122) after it. Values are the desktop ones the oracle uses
// (scripts/qtext-oracle/qtext-oracle.cpp documentSetup and blockPass): text scale 1, no user
// font, line-height setting 0, side margins 125, top and bottom 0. The book's direction is
// Settings::direction, which the app derives from the book's language (FUN_1405e3e60).
// SPDX-License-Identifier: LGPL-3.0-only

use crate::document::{Block, Document};
use crate::fontdb::FontSpec;
use crate::format::{format_type, prop, Format, Value};
use crate::html::Resources;
use crate::import::{set_html, Unsupported};

pub const PAGE_WIDTH: f64 = 1404.0;
pub const PAGE_HEIGHT: f64 = 1872.0;

/// The settings the setup reads.
#[derive(Clone, Debug)]
pub struct Settings {
    pub text_scale: f64,
    /// Qt::LayoutDirection of the book: 0 left to right, 1 right to left.
    pub direction: i32,
    /// The justify setting: Qt::AlignJustify (8) or the start alignment.
    pub alignment: i32,
    pub side_margin: f64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { text_scale: 1.0, direction: 0, alignment: 8, side_margin: 125.0 }
    }
}

/// QString::number(v, 'g', 6), for the line-height in the default style sheet.
fn qt_number_g6(v: f64) -> String {
    let s = format!("{:.*e}", 5, v);
    let (mant, exp) = s.split_once('e').expect("exponent");
    let exp: i32 = exp.parse().expect("exponent");
    if (-5..6).contains(&exp) {
        let digits = (5 - exp).max(0) as usize;
        let f = format!("{:.*}", digits, v);
        if f.contains('.') { f.trim_end_matches('0').trim_end_matches('.').to_string() } else { f }
    } else {
        let m = mant.trim_end_matches('0').trim_end_matches('.');
        format!("{}e{}{:02}", m, if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// The default style sheet the setup installs (setDefaultStyleSheet).
pub fn default_style_sheet(_s: &Settings) -> String {
    // The line-height setting 0 gives L = 1.
    let num = qt_number_g6(1.0);
    format!("p {{ line-height: {num} }} h1, h2, h3 {{ margin-top: 2em; margin-bottom: 1em }} code {{font-family: 'Noto Sans Mono'}}")
}

/// The document's default font (setDefaultFont).
pub fn default_font(s: &Settings) -> FontSpec {
    let mut f = FontSpec::app_document_font();
    f.pixel_size = (s.text_scale * 38.0) as i32;
    f
}

/// The root frame format after the pipeline: QTextDocumentPrivate::rootFrame() creates it as a
/// default QTextFrameFormat plus setMargin(documentMargin) (Margin, then top, bottom, left, right), setHtml's clear()
/// recreates it the same way, the body's background goes on it, and the setup then sets the
/// side, top and bottom margins.
fn root_frame(s: &Settings, background: Option<Value>) -> Format {
    // QTextFrameFormat(): border style Outset (10), then a dark gray border brush.
    let mut f = Format { format_type: format_type::FRAME, props: vec![] };
    f.set_int(prop::FRAME_BORDER_STYLE, 10);
    f.set(prop::FRAME_BORDER_BRUSH, Value::Brush(crate::css_glue::DARK_GRAY));
    for id in [prop::FRAME_MARGIN, prop::FRAME_TOP_MARGIN, prop::FRAME_BOTTOM_MARGIN, prop::FRAME_LEFT_MARGIN, prop::FRAME_RIGHT_MARGIN] {
        f.set_double(id, 0.0);
    }
    if let Some(bg) = background {
        f.set(prop::BACKGROUND_BRUSH, bg);
    }
    f.set_double(prop::FRAME_LEFT_MARGIN, s.side_margin);
    f.set_double(prop::FRAME_RIGHT_MARGIN, s.side_margin);
    f.set_double(prop::FRAME_TOP_MARGIN, 0.0);
    f.set_double(prop::FRAME_BOTTOM_MARGIN, 0.0);
    f
}

/// The block pass: every block gets the book's direction, and blocks aligned to the start or
/// justified get the justify setting.
pub fn block_pass(blocks: &mut [Block], s: &Settings) {
    for b in blocks {
        let bf = &mut b.format;
        if bf.int(prop::LAYOUT_DIRECTION) != s.direction {
            bf.set_int(prop::LAYOUT_DIRECTION, s.direction);
        }
        // QTextBlockFormat::alignment: 0 reads as Qt::AlignLeft.
        let a = match bf.int(prop::BLOCK_ALIGNMENT) {
            0 => 1,
            a => a,
        };
        if (a == (s.direction == 1) as i32 + 1 || a == 8) && a != s.alignment {
            bf.set_int(prop::BLOCK_ALIGNMENT, s.alignment);
        }
    }
}

/// HTML in, the document the app lays out.
/// `metrics` measures CSS em and ex lengths: crate::css_glue::AppMetrics over the app's fonts.
pub fn build_document(html: &str, resources: &dyn Resources, s: &Settings, metrics: Box<dyn crate::css::FontMetrics>) -> Result<Document, Unsupported> {
    let default_font = default_font(s);
    let css = crate::css_glue::CssState::new(&default_style_sheet(s), metrics);
    let mut imported = set_html(html, resources, css)?;
    block_pass(&mut imported.blocks, s);
    Ok(Document {
        page_width: PAGE_WIDTH,
        page_height: PAGE_HEIGHT,
        default_font,
        root_frame: root_frame(s, imported.root_frame_background),
        blocks: imported.blocks,
        indent_width: 40.0,
        objects: imported.objects,
        image_sizes: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_g6() {
        assert_eq!(qt_number_g6(1.0), "1");
        assert_eq!(qt_number_g6(1.25), "1.25");
        assert_eq!(qt_number_g6(0.1), "0.1");
        assert_eq!(qt_number_g6(1.0 / 3.0), "0.333333");
    }
}
