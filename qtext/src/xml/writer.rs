// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of QXmlStreamWriter from Qt 6.10.3 qtbase/src/corelib/serialization/qxmlstream.cpp
// (:3124-4332), writing to a QIODevice (the app's QBuffer) as UTF-8. Only the calls the app's
// chapter rewrite makes are here: writeCurrentToken and what it calls, and the two-argument
// writeStartElement with writeAttributes. Auto-formatting is off in the app and not ported.
// SPDX-License-Identifier: LGPL-3.0-only

use super::codec::{utf8_from_unicode, EncoderState};
use super::reader::{Attribute, TokenType, XmlStreamReader};
use super::tagstack::{NamespaceDeclaration, TagStack, XRef};

/// QXmlStreamWriter::Error
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriterError {
    None,
    IO,
    Encoding,
    InvalidCharacter,
    Custom,
}

/// QAnyStringView as the writer sees it: Latin-1 literals or UTF-16 strings.
enum Text<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

#[derive(Clone, Debug)]
pub struct XmlStreamWriter {
    ts: TagStack,
    out: Vec<u8>,
    in_start_element: bool,
    in_empty_element: bool,
    last_was_start_element: bool,
    wrote_something: bool,
    did_write_start_document: bool,
    did_write_any_token: bool,
    empty_namespace: NamespaceDeclaration,
    last_namespace_declaration: usize,
    error: WriterError,
    namespace_prefix_count: i32,
}

impl Default for XmlStreamWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl XmlStreamWriter {
    /// QXmlStreamWriter(QIODevice *) on a QBuffer opened WriteOnly.
    pub fn new() -> XmlStreamWriter {
        XmlStreamWriter {
            ts: TagStack::new(),
            out: Vec::new(),
            in_start_element: false,
            in_empty_element: false,
            last_was_start_element: false,
            wrote_something: false,
            did_write_start_document: false,
            did_write_any_token: false,
            empty_namespace: NamespaceDeclaration::default(),
            last_namespace_declaration: 1,
            error: WriterError::None,
            namespace_prefix_count: 0,
        }
    }

    /// The bytes written to the device.
    pub fn bytes(&self) -> &[u8] {
        &self.out
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.out
    }

    pub fn error(&self) -> WriterError {
        self.error
    }

    fn view(&self, r: XRef) -> Vec<u16> {
        self.ts.view(r).unwrap_or(&[]).to_vec()
    }

    /// write (qxmlstream.cpp:3215-3229) and doWriteToDevice (:3458-3490). stopWritingOnError is
    /// off; a QBuffer write does not fail.
    fn write(&mut self, s: Text) {
        match s {
            Text::Latin1(b) => {
                for &c in b {
                    if c < 0x80 {
                        self.out.push(c);
                    } else {
                        self.out.push(0xc0 | (c >> 6));
                        self.out.push(0x80 | (c & 0x3f));
                    }
                }
            }
            Text::Utf16(s) => {
                let mut state = EncoderState::default();
                for chunk in s.chunks(512) {
                    utf8_from_unicode(&mut self.out, chunk, &mut state);
                }
                if state.remaining_chars > 0 {
                    self.error = WriterError::Encoding;
                }
            }
        }
    }

    fn write_l(&mut self, s: &str) {
        self.write(Text::Latin1(s.as_bytes()));
    }

    fn write_u(&mut self, s: &[u16]) {
        self.write(Text::Utf16(s));
    }

    /// writeEscaped (qxmlstream.cpp:3231-3352), on a UTF-16 view.
    fn write_escaped(&mut self, s: &[u16], escape_whitespace: bool) {
        let mut escaped: Vec<u16> = Vec::with_capacity(s.len());
        let mut it = 0;
        let end = s.len();
        while it != end {
            let mut replacement: Option<&str> = None;
            let mark = it;
            while it != end {
                // QStringIterator::next(invalidValue)
                let mut next_it = it + 1;
                let c = s[it];
                let (value, encoding_error) = if (0xd800..0xdc00).contains(&c) {
                    if next_it < end && (0xdc00..0xe000).contains(&s[next_it]) {
                        let v = 0x10000 + (((c as u32) - 0xd800) << 10) + (s[next_it] as u32 - 0xdc00);
                        next_it += 1;
                        (v, false)
                    } else {
                        (0, true)
                    }
                } else if (0xdc00..0xe000).contains(&c) {
                    (0, true)
                } else {
                    (c as u32, false)
                };
                match value {
                    0x3c => replacement = Some("&lt;"),
                    0x3e => replacement = Some("&gt;"),
                    0x26 => replacement = Some("&amp;"),
                    0x22 => replacement = Some("&quot;"),
                    0x09 => {
                        if escape_whitespace {
                            replacement = Some("&#9;")
                        }
                    }
                    0x0a => {
                        if escape_whitespace {
                            replacement = Some("&#10;")
                        }
                    }
                    0x0d => {
                        if escape_whitespace {
                            replacement = Some("&#13;")
                        }
                    }
                    0x0b | 0x0c => {
                        self.error = WriterError::InvalidCharacter;
                        replacement = Some("");
                    }
                    v if v > 0x1f && v != 0xfffe && v != 0xffff => {}
                    _ => {
                        self.error = if encoding_error { WriterError::Encoding } else { WriterError::InvalidCharacter };
                        replacement = Some("");
                    }
                }
                if replacement.is_some() {
                    break;
                }
                it = next_it;
            }
            escaped.extend_from_slice(&s[mark..it]);
            if let Some(r) = replacement {
                escaped.extend(r.bytes().map(|b| b as u16));
            }
            if it != end {
                // one unit, even where the replaced character was a surrogate pair (it never is)
                it += 1;
            }
        }
        self.write_u(&escaped);
    }

    fn write_namespace_declaration(&mut self, nd: NamespaceDeclaration) {
        let prefix = self.view(nd.prefix);
        let uri = self.view(nd.namespace_uri);
        if prefix.is_empty() {
            self.write_l(" xmlns=\"");
            self.write_u(&uri);
            self.write_l("\"");
        } else {
            self.write_l(" xmlns:");
            self.write_u(&prefix);
            self.write_l("=\"");
            self.write_u(&uri);
            self.write_l("\"");
        }
        self.did_write_any_token = true;
    }

    /// finishStartElement (qxmlstream.cpp:3369-3388)
    fn finish_start_element(&mut self, contents: bool) -> bool {
        let had_something_written = self.wrote_something;
        self.wrote_something = contents;
        if !self.in_start_element {
            return had_something_written;
        }
        if self.in_empty_element {
            self.write_l("/>");
            let tag = self.ts.tag_stack_pop();
            self.last_namespace_declaration = tag.namespace_declarations_size;
            self.last_was_start_element = false;
        } else {
            self.write_l(">");
        }
        self.in_start_element = false;
        self.in_empty_element = false;
        self.last_namespace_declaration = self.ts.namespace_declarations.len();
        self.did_write_any_token = true;
        had_something_written
    }

    /// addExtraNamespace (qxmlstream.cpp:3390-3414), without the qWarnings.
    fn add_extra_namespace(&mut self, namespace_uri: &[u16], prefix: &[u16]) -> NamespaceDeclaration {
        let prefix = self.ts.add_to_string_storage(prefix);
        let namespace_uri = self.ts.add_to_string_storage(namespace_uri);
        let nd = NamespaceDeclaration { prefix, namespace_uri };
        self.ts.namespace_declarations.push(nd);
        nd
    }

    /// findNamespace (qxmlstream.cpp:3416-3446)
    fn find_namespace(&mut self, namespace_uri: &[u16], write_declaration: bool, no_default: bool) -> NamespaceDeclaration {
        for nd in self.ts.namespace_declarations.iter().rev() {
            if self.ts.view(nd.namespace_uri).unwrap_or(&[]) == namespace_uri && (!no_default || !nd.prefix.is_empty()) {
                return *nd;
            }
        }
        if namespace_uri.is_empty() {
            return self.empty_namespace;
        }
        self.ts.namespace_declarations.push(NamespaceDeclaration::default());
        let mut n = {
            self.namespace_prefix_count += 1;
            self.namespace_prefix_count
        };
        let s = loop {
            let s: Vec<u16> = format!("n{n}").encode_utf16().collect();
            n += 1;
            let decls = &self.ts.namespace_declarations;
            let mut j = decls.len() as isize - 2;
            while j >= 0 && self.ts.view(decls[j as usize].prefix).unwrap_or(&[]) != s.as_slice() {
                j -= 1;
            }
            if j < 0 {
                break s;
            }
        };
        let prefix = self.ts.add_to_string_storage(&s);
        let uri = self.ts.add_to_string_storage(namespace_uri);
        let nd = NamespaceDeclaration { prefix, namespace_uri: uri };
        *self.ts.namespace_declarations.last_mut().unwrap() = nd;
        if write_declaration {
            self.write_namespace_declaration(nd);
        }
        nd
    }

    /// writeAttribute(qualifiedName, value) (qxmlstream.cpp:3745-3756)
    pub fn write_attribute_qualified(&mut self, qualified_name: &[u16], value: &[u16]) {
        self.write_l(" ");
        self.write_u(qualified_name);
        self.write_l("=\"");
        self.write_escaped(value, true);
        self.write_l("\"");
        self.did_write_any_token = true;
    }

    /// writeAttribute(namespaceUri, name, value) (qxmlstream.cpp:3769-3785)
    pub fn write_attribute_ns(&mut self, namespace_uri: &[u16], name: &[u16], value: &[u16]) {
        let nd = self.find_namespace(namespace_uri, true, true);
        self.write_l(" ");
        let prefix = self.view(nd.prefix);
        if !prefix.is_empty() {
            self.write_u(&prefix);
            self.write_l(":");
        }
        self.write_u(name);
        self.write_l("=\"");
        self.write_escaped(value, true);
        self.write_l("\"");
        self.did_write_any_token = true;
    }

    /// writeAttribute(const QXmlStreamAttribute &)
    pub fn write_attribute(&mut self, a: &Attribute) {
        if a.namespace_uri().is_empty() {
            self.write_attribute_qualified(a.qualified_name(), a.value());
        } else {
            self.write_attribute_ns(a.namespace_uri(), a.name(), a.value());
        }
    }

    /// writeAttributes
    pub fn write_attributes(&mut self, attributes: &[Attribute]) {
        for a in attributes {
            self.write_attribute(a);
        }
    }

    /// writeCDATA (qxmlstream.cpp:3834-3851)
    pub fn write_cdata(&mut self, text: &[u16]) {
        self.finish_start_element(true);
        self.write_l("<![CDATA[");
        let mut text = text;
        let pat: [u16; 3] = [b']' as u16, b']' as u16, b'>' as u16];
        while !text.is_empty() {
            let Some(idx) = text.windows(3).position(|w| w == pat) else { break };
            self.write_u(&text[..idx]);
            self.write_l("]]]]><![CDATA[>");
            text = &text[idx + 3..];
        }
        self.write_u(text);
        self.write_l("]]>");
    }

    /// writeCharacters
    pub fn write_characters(&mut self, text: &[u16]) {
        self.finish_start_element(true);
        self.write_escaped(text, false);
    }

    /// writeComment
    pub fn write_comment(&mut self, text: &[u16]) {
        self.finish_start_element(false);
        self.write_l("<!--");
        self.write_u(text);
        self.write_l("-->");
        self.in_start_element = false;
        self.last_was_start_element = false;
    }

    /// writeDTD
    pub fn write_dtd(&mut self, dtd: &[u16]) {
        self.finish_start_element(true);
        self.write_u(dtd);
    }

    /// writeEndDocument (qxmlstream.cpp:3987-3994)
    pub fn write_end_document(&mut self) {
        while !self.ts.tag_stack.is_empty() {
            self.write_end_element();
        }
        if self.did_write_start_document || self.did_write_any_token {
            self.write_l("\n");
        }
    }

    /// writeEndElement (qxmlstream.cpp:4001-4031)
    pub fn write_end_element(&mut self) {
        if self.ts.tag_stack.is_empty() {
            return;
        }
        // shortcut: if nothing was written, close as empty tag
        if self.in_start_element && !self.in_empty_element {
            self.write_l("/>");
            self.last_was_start_element = false;
            self.in_start_element = false;
            let tag = self.ts.tag_stack_pop();
            self.last_namespace_declaration = tag.namespace_declarations_size;
            return;
        }
        self.finish_start_element(false);
        if self.ts.tag_stack.is_empty() {
            return;
        }
        self.last_was_start_element = false;
        let tag = self.ts.tag_stack_pop();
        self.last_namespace_declaration = tag.namespace_declarations_size;
        self.write_l("</");
        let prefix = self.view(tag.namespace_declaration.prefix);
        if !prefix.is_empty() {
            self.write_u(&prefix);
            self.write_l(":");
        }
        let name = self.view(tag.name);
        self.write_u(&name);
        self.write_l(">");
    }

    /// writeEntityReference
    pub fn write_entity_reference(&mut self, name: &[u16]) {
        self.finish_start_element(true);
        self.write_l("&");
        self.write_u(name);
        self.write_l(";");
    }

    /// writeProcessingInstruction; data None is a null QString.
    pub fn write_processing_instruction(&mut self, target: &[u16], data: Option<&[u16]>) {
        self.finish_start_element(false);
        self.write_l("<?");
        self.write_u(target);
        if let Some(data) = data {
            self.write_l(" ");
            self.write_u(data);
        }
        self.write_l("?>");
        self.did_write_any_token = true;
    }

    /// writeStartDocument()
    pub fn write_start_document(&mut self) {
        self.finish_start_element(false);
        self.write_l("<?xml version=\"");
        self.write_l("1.0");
        self.write_l("\" encoding=\"UTF-8");
        self.write_l("\"?>");
        self.did_write_start_document = true;
    }

    /// writeStartElement(qualifiedName)
    pub fn write_start_element(&mut self, qualified_name: &[u16]) {
        self.write_start_element_impl(&[], qualified_name, false);
    }

    /// writeStartElement(namespaceUri, name)
    pub fn write_start_element_ns(&mut self, namespace_uri: &[u16], name: &[u16]) {
        self.write_start_element_impl(namespace_uri, name, false);
    }

    /// QXmlStreamWriterPrivate::writeStartElement (qxmlstream.cpp:4244-4267)
    fn write_start_element_impl(&mut self, namespace_uri: &[u16], name: &[u16], omit_namespace_declarations: bool) {
        self.finish_start_element(false);
        self.ts.tag_stack_push();
        let name_ref = self.ts.add_to_string_storage(name);
        let nd = self.find_namespace(namespace_uri, false, false);
        {
            let tag = self.ts.tag_stack.last_mut().unwrap();
            tag.name = name_ref;
            tag.namespace_declaration = nd;
        }
        self.write_l("<");
        let prefix = self.view(nd.prefix);
        if !prefix.is_empty() {
            self.write_u(&prefix);
            self.write_l(":");
        }
        let name = self.view(name_ref);
        self.write_u(&name);
        self.in_start_element = true;
        self.last_was_start_element = true;
        if !omit_namespace_declarations {
            for i in self.last_namespace_declaration..self.ts.namespace_declarations.len() {
                let nd = self.ts.namespace_declarations[i];
                self.write_namespace_declaration(nd);
            }
        }
        self.ts.tag_stack.last_mut().unwrap().namespace_declarations_size = self.last_namespace_declaration;
        self.did_write_any_token = true;
    }

    /// writeCurrentToken (qxmlstream.cpp:4277-4332)
    pub fn write_current_token(&mut self, reader: &XmlStreamReader) {
        match reader.token_type() {
            TokenType::NoToken | TokenType::Invalid => {}
            TokenType::StartDocument => self.write_start_document(),
            TokenType::EndDocument => self.write_end_document(),
            TokenType::StartElement => {
                let mut extra = Vec::new();
                for (prefix, uri) in reader.namespace_declarations() {
                    extra.push(self.add_extra_namespace(uri.as_deref().unwrap_or(&[]), prefix.as_deref().unwrap_or(&[])));
                }
                self.write_start_element_impl(reader.namespace_uri().unwrap_or(&[]), reader.name().unwrap_or(&[]), true);
                for nd in extra {
                    self.write_namespace_declaration(nd);
                }
                self.write_attributes(reader.attributes());
            }
            TokenType::EndElement => self.write_end_element(),
            TokenType::Characters => {
                let text = reader.text().unwrap_or(&[]);
                if reader.is_cdata() {
                    self.write_cdata(text);
                } else {
                    self.write_characters(text);
                }
            }
            TokenType::Comment => self.write_comment(reader.text().unwrap_or(&[])),
            TokenType::DTD => self.write_dtd(reader.text().unwrap_or(&[])),
            TokenType::EntityReference => self.write_entity_reference(reader.name().unwrap_or(&[])),
            TokenType::ProcessingInstruction => {
                let t = reader.processing_instruction_target().unwrap_or(&[]).to_vec();
                self.write_processing_instruction(&t, reader.processing_instruction_data())
            }
        }
    }
}
