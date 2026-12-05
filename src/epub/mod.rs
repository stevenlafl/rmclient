//! EPUB import as reMarkable's desktop app does it (src/epub in the app: epubcontext.cpp,
//! epubcontainer.cpp; docs/traces/epub.md): the app rewrites each book's stylesheets and XHTML
//! before Qt's QTextDocument lays them out, and client/qtext ports that Qt side.

pub mod book;
pub mod css;
pub mod dom;
pub mod draw;
pub mod embolden;
pub mod fallback;
pub mod imagesize;
pub mod index;
pub mod kzip;
pub mod load;
pub mod matcher;
pub mod pages;
pub mod path;
pub mod rebuild;
pub mod svg;
pub mod url;
pub mod xhtml;
