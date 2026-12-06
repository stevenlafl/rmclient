// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
//! Port of the parts of Qt 6.10.3's QXmlStreamReader and QXmlStreamWriter
//! (qtbase/src/corelib/serialization) that the app's EPUB chapter rewrite reaches
//! (FUN_140712990 and the img and svg helpers it calls). Strings are UTF-16 code units, as
//! QString is; Option distinguishes a null string from an empty one.
//! SPDX-License-Identifier: LGPL-3.0-only

pub mod codec;
pub mod reader;
mod tables;
mod tagstack;
mod utils;
pub mod writer;

pub use reader::{attribute_value, Attribute, Error, TokenType, XmlStreamReader};
pub use writer::{WriterError, XmlStreamWriter};
