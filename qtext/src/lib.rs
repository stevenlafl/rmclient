// SPDX-License-Identifier: LGPL-3.0-only
//! qtext: the parts of Qt 6.10.3's text layout that decide where EPUB pages break, ported to
//! Rust so rmclient lays out a book exactly as the reMarkable desktop app does
//! (docs/epub-port.md). LGPL-3.0-only, because it is a line-by-line port of Qt's LGPL code;
//! see LICENSES/.

pub mod app;
pub mod bidi;
pub mod breaks;
pub mod css;
pub mod css_glue;
pub mod document;
pub mod fontdb;
pub mod format;
pub mod html;
mod html_tables;
pub mod import;
pub mod layout;
pub mod font;
pub mod fixed;
pub mod itemize;
pub mod line;
pub mod paint;
pub mod script_tags;
pub mod shape;
pub mod tailored;
pub mod unicode;
pub mod xml;
