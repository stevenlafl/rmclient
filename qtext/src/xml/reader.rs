// Copyright (C) 2016-2020 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of QXmlStreamReader from Qt 6.10.3 qtbase/src/corelib/serialization: qxmlstream.cpp (the
// reader), qxmlstream_p.h (QXmlStreamReaderPrivate) and qxmlstreamparser_p.h (parse(), which
// qlalr generates from qxmlstream.g; its tables are in tables.rs). The reader reads from a
// QBuffer over the document's bytes, as the app's reader does (FUN_140712990), so it decodes in
// 8192-byte chunks (getChar_helper). Not ported: addData and the QByteArray and QString
// constructors (the chunk decoder), the entity resolver, readElementText, readRawInnerData,
// and the notation and entity declaration lists.
// SPDX-License-Identifier: LGPL-3.0-only

use std::collections::HashMap;

use super::codec::{encoding_for_data, Decoder, Encoding, Lookup};
use super::tables::*;
use super::tagstack::{eq, eq_str, slice, units, NamespaceDeclaration, Src, TagStack, XRef};
use super::utils::{fast_determine_name_char, is_enc_name, is_nc_name, is_public_id, simplified, NOT_NAME};

/// QXmlStreamReader::TokenType
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenType {
    NoToken = 0,
    Invalid,
    StartDocument,
    EndDocument,
    StartElement,
    EndElement,
    Characters,
    Comment,
    DTD,
    EntityReference,
    ProcessingInstruction,
}

/// QXmlStreamReader::Error, plus Unsupported: the document declares an encoding the app's Qt
/// would hand to ICU and this port does not know (codec.rs), so what Qt does is not known here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoError = 0,
    UnexpectedElementError,
    CustomError,
    NotWellFormedError,
    PrematureEndOfDocumentError,
    Unsupported = 100,
}

const STREAM_EOF: u32 = !0u32;

/// QXmlStreamAttribute. The strings are copied when the tag is resolved; Qt shares the text
/// buffer's data with them, which comes to the same thing. None is a null string.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attribute {
    pub name: Option<Vec<u16>>,
    pub namespace_uri: Option<Vec<u16>>,
    pub qualified_name: Option<Vec<u16>>,
    pub value: Option<Vec<u16>>,
    pub is_default: bool,
}

impl Attribute {
    pub fn name(&self) -> &[u16] {
        self.name.as_deref().unwrap_or(&[])
    }
    pub fn namespace_uri(&self) -> &[u16] {
        self.namespace_uri.as_deref().unwrap_or(&[])
    }
    pub fn qualified_name(&self) -> &[u16] {
        self.qualified_name.as_deref().unwrap_or(&[])
    }
    pub fn value(&self) -> &[u16] {
        self.value.as_deref().unwrap_or(&[])
    }
}

/// QXmlStreamAttributes::value(qualifiedName)
pub fn attribute_value<'a>(attributes: &'a [Attribute], qualified_name: &str) -> Option<&'a [u16]> {
    attributes.iter().find(|a| eq_str(Some(a.qualified_name()), qualified_name)).map(|a| a.value())
}

/// The QBuffer the app reads from, opened ReadOnly.
#[derive(Clone, Debug)]
struct Device {
    data: Vec<u8>,
    pos: usize,
}

impl Device {
    fn read(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.data.len() - self.pos);
        out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        n
    }
    fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }
}

#[derive(Clone, Debug)]
struct Entity {
    name: Vec<u16>,
    value: Option<Vec<u16>>,
    external: bool,
    unparsed: bool,
    literal: bool,
    has_been_parsed: bool,
    is_currently_referenced: bool,
}

impl Entity {
    fn new(name: Vec<u16>, value: Option<Vec<u16>>) -> Entity {
        Entity { name, value, external: false, unparsed: false, literal: false, has_been_parsed: false, is_currently_referenced: false }
    }
    fn create_literal(name: &str, value: &str) -> Entity {
        let mut e = Entity::new(units(name), Some(units(value)));
        e.literal = true;
        e.has_been_parsed = true;
        e
    }
    fn value(&self) -> &[u16] {
        self.value.as_deref().unwrap_or(&[])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    General,
    Parameter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum XmlContext {
    Prolog,
    Body,
}

/// Value, one parser stack entry (qxmlstream_p.h:432-437).
#[derive(Clone, Copy, Debug, Default)]
struct Value {
    pos: isize,
    len: isize,
    prefix: i16,
    c: u16,
}

#[derive(Clone, Copy, Debug, Default)]
struct StackAttribute {
    key: Value,
    value: Value,
}

#[derive(Clone, Copy, Debug, Default)]
struct DtdAttribute {
    tag_name: XRef,
    attribute_qualified_name: XRef,
    attribute_prefix: XRef,
    attribute_name: XRef,
    default_value: XRef,
    is_cdata: bool,
    is_namespace_attribute: bool,
}

#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)] // kept as Qt keeps notationDeclarations; nothing here reads them
struct NotationDeclaration {
    name: XRef,
    public_id: XRef,
    system_id: XRef,
}

#[derive(Clone, Copy, Debug, Default)]
struct EntityDeclaration {
    name: XRef,
    notation_name: XRef,
    public_id: XRef,
    system_id: XRef,
    value: XRef,
    parameter: bool,
    external: bool,
}

/// QXmlStreamReaderPrivate
#[derive(Clone, Debug)]
struct Private {
    ts: TagStack,
    device: Option<Device>,
    raw_read_buffer: Vec<u8>,
    nbytesread: usize,
    read_buffer: Vec<u16>,
    read_buffer_pos: usize,
    put_stack: Vec<u32>,
    entity_hash: HashMap<Vec<u16>, Entity>,
    parameter_entity_hash: HashMap<Vec<u16>, Entity>,
    entity_reference_stack: Vec<(Which, Vec<u16>)>,
    entity_expansion_limit: i32,
    entity_length: i32,
    decoder: Decoder,
    chunk_decoder: Decoder,
    at_end: bool,
    current_context: XmlContext,
    found_dtd: bool,
    type_: TokenType,
    error: Error,
    error_string: Option<Vec<u16>>,
    unresolved_entity: Vec<u16>,
    line_number: i64,
    last_line_start: i64,
    character_offset: i64,
    attributes: Vec<Attribute>,
    scan_dtd: bool,
    last_attribute_value: XRef,
    last_attribute_is_cdata: bool,
    dtd_attributes: Vec<DtdAttribute>,
    notation_declarations: Vec<NotationDeclaration>,
    entity_declarations: Vec<EntityDeclaration>,
    text: XRef,
    prefix: XRef,
    namespace_uri: XRef,
    qualified_name: XRef,
    name: XRef,
    processing_instruction_target: XRef,
    processing_instruction_data: XRef,
    dtd_name: XRef,
    dtd_public_id: XRef,
    dtd_system_id: XRef,
    document_version: XRef,
    document_encoding: XRef,
    is_empty_element: bool,
    is_whitespace: bool,
    is_cdata: bool,
    standalone: bool,
    has_checked_start_document: bool,
    normalize_literals: bool,
    has_seen_tag: bool,
    in_parse_entity: bool,
    reference_to_unparsed_entity_detected: bool,
    reference_to_parameter_entity_detected: bool,
    has_external_dtd_subset: bool,
    lock_encoding: bool,
    namespace_processing: bool,
    has_standalone: bool,
    resume_reduction: i32,
    tos: usize,
    stack_size: usize,
    sym_stack: Vec<Value>,
    state_stack: Vec<i32>,
    text_buffer: Vec<u16>,
    attribute_stack: Vec<StackAttribute>,
    token: i16,
    token_char: u32,
    entity_parser: Option<Box<Private>>,
}

fn tr(s: &str) -> Vec<u16> {
    units(s)
}

/// QString::arg for templates with one %1 (and an optional %2 left for a later arg).
fn arg(template: &str, a: &[u16]) -> Vec<u16> {
    arg2_impl(&units(template), Some(a), None)
}

fn arg2(template: &[u16], a: &[u16], b: &[u16]) -> Vec<u16> {
    arg2_impl(template, Some(a), Some(b))
}

/// Replaces the lowest-numbered %n escape (and, with b, the next one) in one pass over the
/// template, as QString::arg does. The templates here only use %1 and %2.
fn arg2_impl(t: &[u16], a: Option<&[u16]>, b: Option<&[u16]>) -> Vec<u16> {
    let pct = b'%' as u16;
    let mut lowest = 10u16;
    let mut next = 10u16;
    for w in t.windows(2) {
        if w[0] == pct && (b'1' as u16..=b'9' as u16).contains(&w[1]) {
            let n = w[1] - b'0' as u16;
            if n < lowest {
                next = lowest;
                lowest = n;
            } else if n > lowest && n < next {
                next = n;
            }
        }
    }
    let mut out = Vec::with_capacity(t.len() + 16);
    let mut i = 0;
    while i < t.len() {
        if t[i] == pct && i + 1 < t.len() && (b'1' as u16..=b'9' as u16).contains(&t[i + 1]) {
            let n = t[i + 1] - b'0' as u16;
            if n == lowest {
                out.extend_from_slice(a.unwrap());
                i += 2;
                continue;
            }
            if n == next && b.is_some() {
                out.extend_from_slice(b.unwrap());
                i += 2;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

fn latin1(s: Option<&str>) -> Vec<u16> {
    s.map(units).unwrap_or_default()
}

fn t_action(state: i32, token: i32) -> i32 {
    let yyn = ACTION_INDEX[state as usize] as i32 + token;
    if yyn < 0 || ACTION_CHECK[yyn as usize] as i32 != token {
        return -(ACTION_DEFAULT[state as usize] as i32);
    }
    ACTION_INFO[yyn as usize] as i32
}

fn nt_action(state: i32, nt: i32) -> i32 {
    let yyn = ACTION_INDEX[(GOTO_INDEX_OFFSET + state) as usize] as i32 + nt;
    if yyn < 0 || ACTION_CHECK[(GOTO_CHECK_OFFSET + yyn) as usize] as i32 != nt {
        return GOTO_DEFAULT[nt as usize] as i32;
    }
    ACTION_INFO[(GOTO_INFO_OFFSET + yyn) as usize] as i32
}

fn spell(t: i16) -> Option<&'static str> {
    SPELL[t as usize]
}

impl Private {
    /// QXmlStreamReaderPrivate::QXmlStreamReaderPrivate (qxmlstream.cpp:979-1001)
    fn new(device: Option<Device>) -> Private {
        let mut d = Private {
            ts: TagStack::new(),
            device,
            raw_read_buffer: Vec::new(),
            nbytesread: 0,
            read_buffer: Vec::new(),
            read_buffer_pos: 0,
            put_stack: Vec::new(),
            entity_hash: HashMap::new(),
            parameter_entity_hash: HashMap::new(),
            entity_reference_stack: Vec::new(),
            entity_expansion_limit: 4096,
            entity_length: 0,
            decoder: Decoder::default(),
            chunk_decoder: Decoder::default(),
            at_end: false,
            current_context: XmlContext::Prolog,
            found_dtd: false,
            type_: TokenType::NoToken,
            error: Error::NoError,
            error_string: None,
            unresolved_entity: Vec::new(),
            line_number: 0,
            last_line_start: 0,
            character_offset: 0,
            attributes: Vec::new(),
            scan_dtd: false,
            last_attribute_value: XRef::default(),
            last_attribute_is_cdata: false,
            dtd_attributes: Vec::new(),
            notation_declarations: Vec::new(),
            entity_declarations: Vec::new(),
            text: XRef::default(),
            prefix: XRef::default(),
            namespace_uri: XRef::default(),
            qualified_name: XRef::default(),
            name: XRef::default(),
            processing_instruction_target: XRef::default(),
            processing_instruction_data: XRef::default(),
            dtd_name: XRef::default(),
            dtd_public_id: XRef::default(),
            dtd_system_id: XRef::default(),
            document_version: XRef::default(),
            document_encoding: XRef::default(),
            is_empty_element: false,
            is_whitespace: true,
            is_cdata: false,
            standalone: false,
            has_checked_start_document: false,
            normalize_literals: false,
            has_seen_tag: false,
            in_parse_entity: false,
            reference_to_unparsed_entity_detected: false,
            reference_to_parameter_entity_detected: false,
            has_external_dtd_subset: false,
            lock_encoding: false,
            namespace_processing: true,
            has_standalone: false,
            resume_reduction: 0,
            tos: 0,
            stack_size: 64,
            sym_stack: Vec::new(),
            state_stack: Vec::new(),
            text_buffer: Vec::new(),
            attribute_stack: Vec::new(),
            token: -1,
            token_char: 0,
            entity_parser: None,
        };
        d.reallocate_stack();
        d.init();
        for (n, v) in [("lt", "<"), ("gt", ">"), ("amp", "&"), ("apos", "'"), ("quot", "\"")] {
            let e = Entity::create_literal(n, v);
            d.entity_hash.insert(e.name.clone(), e);
        }
        d
    }

    /// init (qxmlstream.cpp:1003-1053)
    fn init(&mut self) {
        self.scan_dtd = false;
        self.last_attribute_is_cdata = false;
        self.token = -1;
        self.token_char = 0;
        self.is_empty_element = false;
        self.is_whitespace = true;
        self.is_cdata = false;
        self.standalone = false;
        self.has_standalone = false;
        self.tos = 0;
        self.resume_reduction = 0;
        self.state_stack[0] = 0;
        self.tos = 1;
        self.state_stack[1] = 0;
        self.put_stack.clear();
        self.text_buffer.clear();
        self.ts.tag_stack.clear();
        self.ts.tags_done = false;
        self.attributes.clear();
        self.line_number = 0;
        self.last_line_start = 0;
        self.character_offset = 0;
        self.read_buffer_pos = 0;
        self.nbytesread = 0;
        self.decoder = Decoder::default();
        self.attribute_stack.clear();
        self.entity_parser = None;
        self.has_checked_start_document = false;
        self.normalize_literals = false;
        self.has_seen_tag = false;
        self.at_end = false;
        self.in_parse_entity = false;
        self.reference_to_unparsed_entity_detected = false;
        self.reference_to_parameter_entity_detected = false;
        self.has_external_dtd_subset = false;
        self.lock_encoding = false;
        self.namespace_processing = true;
        self.raw_read_buffer.clear();
        self.chunk_decoder = Decoder::default();
        self.read_buffer.clear();
        self.ts.storage_size = self.ts.initial_storage_size;
        self.type_ = TokenType::NoToken;
        self.error = Error::NoError;
        self.current_context = XmlContext::Prolog;
        self.found_dtd = false;
    }

    fn reallocate_stack(&mut self) {
        self.stack_size <<= 1;
        self.sym_stack.resize(self.stack_size, Value::default());
        self.state_stack.resize(self.stack_size, 0);
    }

    // --- views -------------------------------------------------------------------------------

    fn view(&self, r: XRef) -> Option<&[u16]> {
        match r.src {
            Src::Null => None,
            Src::Text => Some(slice(&self.text_buffer, r.pos, r.len)),
            Src::Tags => self.ts.view(r),
            Src::Unresolved => Some(slice(&self.unresolved_entity, r.pos, r.len)),
        }
    }

    fn owned(&self, r: XRef) -> Option<Vec<u16>> {
        self.view(r).map(|v| v.to_vec())
    }

    fn sym(&mut self, index: usize) -> &mut Value {
        &mut self.sym_stack[self.tos + index - 1]
    }
    fn symv(&self, index: usize) -> Value {
        self.sym_stack[self.tos + index - 1]
    }
    fn sym_string(&self, index: usize) -> XRef {
        self.sym_string_v(self.symv(index))
    }
    fn sym_string_v(&self, s: Value) -> XRef {
        XRef::new(Src::Text, s.pos + s.prefix as isize, s.len - s.prefix as isize)
    }
    fn sym_string_off(&self, index: usize, offset: isize) -> XRef {
        let s = self.symv(index);
        XRef::new(Src::Text, s.pos + s.prefix as isize + offset, s.len - s.prefix as isize - offset)
    }
    fn sym_name(&self, index: usize) -> XRef {
        self.sym_name_v(self.symv(index))
    }
    fn sym_name_v(&self, s: Value) -> XRef {
        XRef::new(Src::Text, s.pos, s.len)
    }
    fn sym_prefix(&self, index: usize) -> XRef {
        self.sym_prefix_v(self.symv(index))
    }
    fn sym_prefix_v(&self, s: Value) -> XRef {
        if s.prefix != 0 {
            XRef::new(Src::Text, s.pos, s.prefix as isize - 1)
        } else {
            XRef::default()
        }
    }
    /// symView: the name without its prefix.
    fn sym_view(&self, index: usize) -> Vec<u16> {
        let s = self.symv(index);
        let v = slice(&self.text_buffer, s.pos, s.len);
        let p = (s.prefix.max(0) as usize).min(v.len());
        v[p..].to_vec()
    }
    fn clear_sym(&mut self) {
        let n = self.text_buffer.len() as isize;
        let v = self.sym(1);
        v.pos = n;
        v.len = 0;
    }

    fn clear_text_buffer(&mut self) {
        if !self.scan_dtd {
            self.text_buffer.clear();
        }
    }

    fn chop_text_buffer(&mut self, n: isize) {
        let n = n.max(0) as usize;
        let len = self.text_buffer.len();
        self.text_buffer.truncate(len.saturating_sub(n));
    }

    fn add_to_string_storage(&mut self, r: XRef) -> XRef {
        let s = self.view(r).map(|v| v.to_vec()).unwrap_or_default();
        self.ts.add_to_string_storage(&s)
    }

    fn set_type(&mut self, t: TokenType) {
        if self.type_ != TokenType::Invalid {
            self.type_ = t;
        }
    }

    fn entities_must_be_declared(&self) -> bool {
        !self.in_parse_entity
            && (self.standalone
                || (!self.reference_to_unparsed_entity_detected
                    && !self.reference_to_parameter_entity_detected
                    && !self.has_external_dtd_subset))
    }

    // --- input -------------------------------------------------------------------------------

    /// filterCarriageReturn (qxmlstream.cpp:1100-1115)
    fn filter_carriage_return(&mut self) -> u32 {
        let peekc = self.peek_char();
        if peekc == '\n' as u32 {
            if !self.put_stack.is_empty() {
                self.put_stack.pop();
            } else {
                self.read_buffer_pos += 1;
            }
            return peekc;
        }
        if peekc == STREAM_EOF {
            self.put_char('\r' as u32);
            return 0;
        }
        '\n' as u32
    }

    /// getChar (qxmlstream.cpp:1121-1134)
    fn get_char(&mut self) -> u32 {
        if !self.put_stack.is_empty() {
            if self.at_end {
                STREAM_EOF
            } else {
                self.put_stack.pop().unwrap()
            }
        } else if self.read_buffer_pos < self.read_buffer.len() {
            let c = self.read_buffer[self.read_buffer_pos];
            self.read_buffer_pos += 1;
            c as u32
        } else {
            self.get_char_helper()
        }
    }

    /// peekChar (qxmlstream.cpp:1136-1149)
    fn peek_char(&mut self) -> u32 {
        if let Some(&c) = self.put_stack.last() {
            c
        } else if self.read_buffer_pos < self.read_buffer.len() {
            self.read_buffer[self.read_buffer_pos] as u32
        } else {
            let c = self.get_char_helper();
            if c != STREAM_EOF {
                self.read_buffer_pos -= 1;
            }
            c
        }
    }

    fn put_char(&mut self, c: u32) {
        self.put_stack.push(c);
    }

    fn inject_token(&mut self, t: i16) {
        self.put_char((t as u32) << 16);
    }

    /// putString(s, from)
    fn put_string(&mut self, s: &[u16]) {
        self.put_stack.extend(s.iter().rev().map(|&c| c as u32));
    }
    fn put_text_buffer_from(&mut self, from: usize) {
        let s = self.text_buffer[from.min(self.text_buffer.len())..].to_vec();
        self.put_string(&s);
    }
    fn put_string_literal(&mut self, s: &[u16]) {
        self.put_stack.extend(s.iter().rev().map(|&c| ((LETTER as u32) << 16) | c as u32));
    }
    fn put_replacement(&mut self, s: &[u16]) {
        self.put_stack.extend(s.iter().rev().map(|&c| {
            if c == '\n' as u16 || c == '\r' as u16 {
                ((LETTER as u32) << 16) | c as u32
            } else {
                c as u32
            }
        }));
    }
    fn put_replacement_in_attribute_value(&mut self, s: &[u16]) {
        self.put_stack.extend(s.iter().rev().map(|&c| {
            if c == '&' as u16 || c == ';' as u16 {
                c as u32
            } else if c == '\n' as u16 || c == '\r' as u16 {
                ' ' as u32
            } else {
                ((LETTER as u32) << 16) | c as u32
            }
        }));
    }

    /// getChar_helper (qxmlstream.cpp:1674-1766), the device branch; without a device (the entity
    /// parser) dataInfo is always empty.
    fn get_char_helper(&mut self) -> u32 {
        const BUFFER_SIZE: usize = 8192;
        self.character_offset += self.read_buffer_pos as i64;
        self.read_buffer_pos = 0;
        if !self.read_buffer.is_empty() {
            self.read_buffer.clear();
        }
        if self.decoder.is_valid() {
            self.nbytesread = 0;
        }
        if let Some(dev) = self.device.as_mut() {
            self.raw_read_buffer.resize(BUFFER_SIZE, 0);
            let n = dev.read(&mut self.raw_read_buffer[self.nbytesread..BUFFER_SIZE]);
            self.nbytesread += n;
            if self.nbytesread == 0 {
                self.at_end = true;
                return STREAM_EOF;
            }
            if !self.try_decode_with_global_decoder() {
                return STREAM_EOF;
            }
        } else {
            self.at_end = true;
            return STREAM_EOF;
        }
        if self.read_buffer_pos < self.read_buffer.len() {
            let c = self.read_buffer[self.read_buffer_pos];
            self.read_buffer_pos += 1;
            return c as u32;
        }
        self.at_end = true;
        STREAM_EOF
    }

    fn try_decode_with_global_decoder(&mut self) -> bool {
        if !self.decoder.is_valid() {
            // Need 4 bytes: three for BOM (EF BB BF) plus one for the UTF-8 codec
            if self.nbytesread < 4 {
                self.at_end = true;
                return false;
            }
            let encoding = encoding_for_data(&self.raw_read_buffer, '<' as u16).unwrap_or(Encoding::Utf8);
            self.decoder = Decoder::new(encoding);
        }
        self.read_buffer = self.decoder.decode(&self.raw_read_buffer[..self.nbytesread]);
        if self.lock_encoding && self.decoder.has_error() {
            self.read_buffer.clear();
            return false;
        }
        true
    }

    // --- scanners ----------------------------------------------------------------------------

    /// scanUntil (qxmlstream.cpp:1163-1209)
    fn scan_until(&mut self, s: &[u8], token_to_inject: i16) -> bool {
        let pos = self.text_buffer.len();
        let old_line_number = self.line_number;
        loop {
            let mut c = self.get_char();
            if c == STREAM_EOF {
                break;
            }
            match c {
                0x0d | 0x0a | 0x09 => {
                    let mut lf = c == 0x0a;
                    let mut skip = false;
                    if c == 0x0d {
                        c = self.filter_carriage_return();
                        if c == 0 {
                            skip = true;
                        } else {
                            lf = true;
                        }
                    }
                    if !skip {
                        if lf {
                            self.line_number += 1;
                            self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                        }
                        self.text_buffer.push(c as u16);
                        continue;
                    }
                }
                _ => {
                    if c < 0x20 || (c > 0xfffd && c < 0x10000) || c > 0x10ffff {
                        self.raise_well_formed_error(tr("Invalid XML character."));
                        self.line_number = old_line_number;
                        return false;
                    }
                    self.text_buffer.push(c as u16);
                }
            }
            if c == s[0] as u32 {
                if s.len() == 1 {
                    if token_to_inject >= 0 {
                        self.inject_token(token_to_inject);
                    }
                    return true;
                } else if self.scan_string(&s[1..], token_to_inject, false) {
                    return true;
                }
            }
        }
        self.put_text_buffer_from(pos);
        self.text_buffer.truncate(pos);
        self.line_number = old_line_number;
        false
    }

    /// scanString (qxmlstream.cpp:1211-1239)
    fn scan_string(&mut self, s: &[u8], token_to_inject: i16, require_space: bool) -> bool {
        let mut n = 0;
        while n < s.len() {
            let c = self.get_char();
            if c != s[n] as u32 {
                if c != STREAM_EOF {
                    self.put_char(c);
                }
                while n > 0 {
                    n -= 1;
                    self.put_char(s[n] as u32);
                }
                return false;
            }
            n += 1;
        }
        self.text_buffer.extend(s.iter().map(|&b| b as u16));
        if require_space {
            let sp = self.fast_scan_space();
            if sp == 0 || self.at_end {
                let pos = self.text_buffer.len() - n - sp;
                self.put_text_buffer_from(pos);
                self.text_buffer.truncate(pos);
                return false;
            }
        }
        if token_to_inject >= 0 {
            self.inject_token(token_to_inject);
        }
        true
    }

    fn scan_spell(&mut self, t: i16, require_space: bool) -> bool {
        self.scan_string(spell(t).unwrap().as_bytes(), t, require_space)
    }

    fn scan_after_langle_bang(&mut self) -> bool {
        match self.peek_char() {
            0x5b => self.scan_spell(CDATA_START, false),
            0x44 => self.scan_spell(DOCTYPE, true),
            0x41 => self.scan_spell(ATTLIST, true),
            0x4e => self.scan_spell(NOTATION, true),
            0x45 => {
                if self.scan_spell(ELEMENT, true) {
                    return true;
                }
                self.scan_spell(ENTITY, true)
            }
            _ => false,
        }
    }

    fn scan_public_or_system(&mut self) -> bool {
        match self.peek_char() {
            0x53 => self.scan_spell(SYSTEM, true),
            0x50 => self.scan_spell(PUBLIC, true),
            _ => false,
        }
    }

    fn scan_ndata(&mut self) -> bool {
        if self.fast_scan_space() != 0 {
            if self.scan_spell(NDATA, true) {
                return true;
            }
            self.put_char(' ' as u32);
        }
        false
    }

    fn scan_after_default_decl(&mut self) -> bool {
        match self.peek_char() {
            0x52 => self.scan_spell(REQUIRED, false),
            0x49 => self.scan_spell(IMPLIED, false),
            0x46 => self.scan_spell(FIXED, false),
            _ => false,
        }
    }

    fn scan_att_type(&mut self) -> bool {
        match self.peek_char() {
            0x43 => self.scan_spell(CDATA, true),
            0x49 => {
                if self.scan_spell(ID, true) {
                    return true;
                }
                if self.scan_spell(IDREF, true) {
                    return true;
                }
                self.scan_spell(IDREFS, true)
            }
            0x45 => {
                if self.scan_spell(ENTITY, true) {
                    return true;
                }
                self.scan_spell(ENTITIES, true)
            }
            0x4e => {
                if self.scan_spell(NOTATION, true) {
                    return true;
                }
                if self.scan_spell(NMTOKEN, true) {
                    return true;
                }
                self.scan_spell(NMTOKENS, true)
            }
            _ => false,
        }
    }

    /// fastScanLiteralContent (qxmlstream.cpp:1340-1388)
    fn fast_scan_literal_content(&mut self) -> isize {
        let mut n = 0;
        loop {
            let mut c = self.get_char();
            if c == STREAM_EOF {
                break;
            }
            match c as u16 {
                0xfffe | 0xffff | 0 => {
                    self.put_char(c);
                    return n;
                }
                0x0d | 0x0a | 0x20 | 0x09 => {
                    let cu = c as u16;
                    if cu == 0x0d {
                        if self.filter_carriage_return() == 0 {
                            return n;
                        }
                    }
                    if cu == 0x0d || cu == 0x0a {
                        self.line_number += 1;
                        self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                    }
                    if self.normalize_literals {
                        self.text_buffer.push(' ' as u16);
                    } else {
                        // QChar(c) of the character read (a '\r' stays '\r')
                        self.text_buffer.push(c as u16);
                    }
                    n += 1;
                }
                0x26 | 0x3c | 0x22 | 0x27 if c & 0xff0000 == 0 => {
                    self.put_char(c);
                    return n;
                }
                _ => {
                    if c < 0x20 {
                        self.put_char(c);
                        return n;
                    }
                    self.text_buffer.push(c as u16);
                    n += 1;
                }
            }
            let _ = &mut c;
        }
        n
    }

    /// fastScanSpace (qxmlstream.cpp:1390-1415)
    fn fast_scan_space(&mut self) -> usize {
        let mut n = 0;
        loop {
            let mut c = self.get_char();
            if c == STREAM_EOF {
                break;
            }
            match c {
                0x0d | 0x0a | 0x20 | 0x09 => {
                    if c == 0x0d {
                        c = self.filter_carriage_return();
                        if c == 0 {
                            return n;
                        }
                        self.line_number += 1;
                        self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                    } else if c == 0x0a {
                        self.line_number += 1;
                        self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                    }
                    self.text_buffer.push(c as u16);
                    n += 1;
                }
                _ => {
                    self.put_char(c);
                    return n;
                }
            }
        }
        n
    }

    /// fastScanContentCharList (qxmlstream.cpp:1423-1485)
    fn fast_scan_content_char_list(&mut self) -> isize {
        let mut n = 0;
        loop {
            let mut c = self.get_char();
            if c == STREAM_EOF {
                break;
            }
            match c as u16 {
                0xfffe | 0xffff | 0 => {
                    self.put_char(c);
                    return n;
                }
                0x5d => {
                    self.is_whitespace = false;
                    let pos = self.text_buffer.len();
                    self.text_buffer.push(c as u16);
                    n += 1;
                    loop {
                        c = self.get_char();
                        if c != ']' as u32 {
                            break;
                        }
                        self.text_buffer.push(c as u16);
                        n += 1;
                    }
                    if c == STREAM_EOF {
                        self.put_text_buffer_from(pos);
                        self.text_buffer.truncate(pos);
                    } else if c == '>' as u32 && self.text_buffer[self.text_buffer.len() - 2] == ']' as u16 {
                        self.raise_well_formed_error(tr("Sequence ']]>' not allowed in content."));
                    } else {
                        self.put_char(c);
                        continue;
                    }
                    return n;
                }
                0x0d | 0x0a | 0x20 | 0x09 => {
                    let cu = c as u16;
                    if cu == 0x0d {
                        c = self.filter_carriage_return();
                        if c == 0 {
                            return n;
                        }
                    }
                    if cu == 0x0d || cu == 0x0a {
                        self.line_number += 1;
                        self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                    }
                    self.text_buffer.push(c as u16);
                    n += 1;
                }
                0x26 | 0x3c if c & 0xff0000 == 0 => {
                    self.put_char(c);
                    return n;
                }
                _ => {
                    if c < 0x20 {
                        self.put_char(c);
                        return n;
                    }
                    self.is_whitespace = false;
                    self.text_buffer.push(c as u16);
                    n += 1;
                }
            }
        }
        n
    }

    /// fastScanName (qxmlstream.cpp:1488-1557). val is the symbol whose prefix it records.
    fn fast_scan_name(&mut self, mut val: Option<&mut Value>) -> Option<isize> {
        let mut n: isize = 0;
        loop {
            let c = self.get_char();
            if c == STREAM_EOF {
                break;
            }
            if n >= 4096 {
                self.raise_name_prefix_too_long_error();
                return None;
            }
            match c {
                0x0a | 0x20 | 0x09 | 0x0d | 0x26 | 0x23 | 0x27 | 0x22 | 0x3c | 0x3e | 0x5b | 0x5d | 0x3d | 0x25 | 0x2f
                | 0x3b | 0x3f | 0x21 | 0x5e | 0x7c | 0x2c | 0x28 | 0x29 | 0x2b | 0x2a => {
                    self.put_char(c);
                    if let Some(v) = val.as_deref_mut() {
                        if v.prefix as isize == n + 1 {
                            v.prefix = 0;
                            self.put_char(':' as u32);
                            n -= 1;
                        }
                    }
                    return Some(n);
                }
                0x3a => {
                    if let Some(v) = val.as_deref_mut() {
                        if v.prefix == 0 {
                            v.prefix = (n + 2) as i16;
                        } else {
                            self.put_char(c);
                            return Some(n);
                        }
                    } else {
                        self.put_char(c);
                        return Some(n);
                    }
                    self.text_buffer.push(c as u16);
                    n += 1;
                }
                _ => {
                    self.text_buffer.push(c as u16);
                    n += 1;
                }
            }
        }
        if let Some(v) = val {
            v.prefix = 0;
        }
        let pos = self.text_buffer.len() - n as usize;
        self.put_text_buffer_from(pos);
        self.text_buffer.truncate(pos);
        Some(0)
    }

    /// fastScanNMTOKEN (qxmlstream.cpp:1610-1629)
    fn fast_scan_nmtoken(&mut self) -> isize {
        let mut n = 0;
        loop {
            let c = self.get_char();
            if c == STREAM_EOF {
                break;
            }
            if fast_determine_name_char(c as u16) == NOT_NAME {
                self.put_char(c);
                return n;
            }
            n += 1;
            self.text_buffer.push(c as u16);
        }
        let pos = self.text_buffer.len() - n as usize;
        self.put_text_buffer_from(pos);
        self.text_buffer.truncate(pos);
        n
    }

    // --- errors ------------------------------------------------------------------------------

    /// raiseError (qxmlstream.cpp:2064-2076)
    fn raise_error(&mut self, error: Error, message: Option<Vec<u16>>) {
        self.error = error;
        self.error_string = message;
        if self.error_string.is_none() {
            if error == Error::PrematureEndOfDocumentError {
                self.error_string = Some(tr("Premature end of document."));
            } else if error == Error::CustomError {
                self.error_string = Some(tr("Invalid document."));
            }
        }
        self.type_ = TokenType::Invalid;
    }

    fn raise_well_formed_error(&mut self, message: Vec<u16>) {
        self.raise_error(Error::NotWellFormedError, Some(message));
    }

    fn raise_name_prefix_too_long_error(&mut self) {
        self.raise_error(
            Error::NotWellFormedError,
            Some(tr("Length of XML attribute name exceeds implementation limits (4KiB characters).")),
        );
    }

    /// parseError (qxmlstream.cpp:2091-2140)
    fn parse_error(&mut self) {
        if self.token == EOF_SYMBOL {
            self.raise_error(Error::PrematureEndOfDocumentError, None);
            return;
        }
        const NMAX: usize = 4;
        let ers = self.state_stack[self.tos];
        let mut expected = [0i16; NMAX];
        let mut nexpected = 0;
        if self.token != XML_ERROR {
            for tk in 0..TERMINAL_COUNT {
                let k = t_action(ers, tk);
                if k <= 0 {
                    continue;
                }
                if spell(tk as i16).is_some() && nexpected < NMAX {
                    expected[nexpected] = tk as i16;
                    nexpected += 1;
                }
            }
        }
        let message = if nexpected != 0 && nexpected < NMAX {
            let mut exp_str = arg("'%1'", &latin1(spell(expected[0])));
            if nexpected == 2 {
                exp_str = arg2(&tr("%1 or '%2'"), &exp_str, &latin1(spell(expected[1])));
            } else if nexpected > 2 {
                let mut s = 1;
                while s < nexpected - 1 {
                    exp_str = arg2(&tr("%1, '%2'"), &exp_str, &latin1(spell(expected[s])));
                    s += 1;
                }
                exp_str = arg2(&tr("%1, or '%2'"), &exp_str, &latin1(spell(expected[s])));
            }
            arg2(&tr("Expected %1, but got '%2'."), &exp_str, &latin1(spell(self.token)))
        } else {
            arg("Unexpected '%1'.", &latin1(spell(self.token)))
        };
        self.raise_well_formed_error(message);
    }

    /// resume (qxmlstream.cpp:2142-2146)
    fn resume(&mut self, rule: i32) {
        self.resume_reduction = rule;
        if self.error == Error::NoError {
            self.raise_error(Error::PrematureEndOfDocumentError, None);
        }
    }

    // --- tags, entities ----------------------------------------------------------------------

    /// namespaceForPrefix (qxmlstream.cpp:1768-1782)
    fn namespace_for_prefix(&mut self, prefix: &[u16]) -> XRef {
        for d in self.ts.namespace_declarations.iter().rev() {
            if eq(self.ts.view(d.prefix), Some(prefix)) {
                return d.namespace_uri;
            }
        }
        if self.namespace_processing && !prefix.is_empty() {
            self.raise_well_formed_error(arg("Namespace prefix '%1' not declared", prefix));
        }
        XRef::default()
    }

    /// resolveTag (qxmlstream.cpp:1787-1889)
    fn resolve_tag(&mut self) {
        self.resolve_tag_inner();
        self.attribute_stack.clear();
    }

    fn resolve_tag_inner(&mut self) {
        let n = self.attribute_stack.len();
        let xmlns_ns = "http://www.w3.org/2000/xmlns/";
        let xml_ns = "http://www.w3.org/XML/1998/namespace";

        if self.namespace_processing {
            for k in 0..self.dtd_attributes.len() {
                let da = self.dtd_attributes[k];
                if !da.is_namespace_attribute
                    || da.default_value.is_null()
                    || !eq(self.view(da.tag_name), self.view(self.qualified_name))
                    || da.attribute_qualified_name.is_null()
                {
                    continue;
                }
                let mut i = 0;
                while i < n && !eq(self.view(self.sym_name_v(self.attribute_stack[i].key)), self.view(da.attribute_qualified_name)) {
                    i += 1;
                }
                if i != n {
                    continue;
                }
                if da.attribute_prefix.is_empty() && eq_str(self.view(da.attribute_name), "xmlns") {
                    let mut decl = NamespaceDeclaration::default();
                    let ns = da.default_value;
                    if eq_str(self.view(ns), xmlns_ns) || eq_str(self.view(ns), xml_ns) {
                        self.raise_well_formed_error(tr("Illegal namespace declaration."));
                    } else {
                        decl.namespace_uri = ns;
                    }
                    self.ts.namespace_declarations.push(decl);
                } else if eq_str(self.view(da.attribute_prefix), "xmlns") {
                    let namespace_prefix = da.attribute_name;
                    let namespace_uri = da.default_value;
                    let p = self.view(namespace_prefix);
                    let u = self.view(namespace_uri);
                    if (eq_str(p, "xml") ^ eq_str(u, xml_ns)) || eq_str(u, xmlns_ns) || u.unwrap_or(&[]).is_empty() || eq_str(p, "xmlns") {
                        self.raise_well_formed_error(tr("Illegal namespace declaration."));
                    }
                    self.ts.namespace_declarations.push(NamespaceDeclaration { prefix: namespace_prefix, namespace_uri });
                }
            }
        }

        let prefix = self.view(self.prefix).unwrap_or(&[]).to_vec();
        let ns = self.namespace_for_prefix(&prefix);
        self.namespace_uri = ns;
        if let Some(top) = self.ts.tag_stack.last_mut() {
            top.namespace_declaration.namespace_uri = ns;
        }

        self.attributes.resize(n, Attribute::default());
        for i in 0..n {
            let attrib = self.attribute_stack[i];
            let prefix = self.view(self.sym_prefix_v(attrib.key)).map(|v| v.to_vec());
            let name = self.owned(self.sym_string_v(attrib.key));
            let qualified_name = self.owned(self.sym_name_v(attrib.key));
            let value = self.owned(self.sym_string_v(attrib.value));
            {
                let a = &mut self.attributes[i];
                a.name = name;
                a.qualified_name = qualified_name;
                a.value = value;
            }
            if let Some(p) = prefix.filter(|p| !p.is_empty()) {
                let uri = self.namespace_for_prefix(&p);
                let uri = self.owned(uri);
                self.attributes[i].namespace_uri = uri;
            }
            for j in 0..i {
                let (aj, ai) = (&self.attributes[j], &self.attributes[i]);
                if aj.name() == ai.name()
                    && aj.namespace_uri() == ai.namespace_uri()
                    && (self.namespace_processing || aj.qualified_name() == ai.qualified_name())
                {
                    let qn = ai.qualified_name().to_vec();
                    self.raise_well_formed_error(arg("Attribute '%1' redefined.", &qn));
                    return;
                }
            }
        }

        for k in 0..self.dtd_attributes.len() {
            let da = self.dtd_attributes[k];
            if da.is_namespace_attribute
                || da.default_value.is_null()
                || !eq(self.view(da.tag_name), self.view(self.qualified_name))
                || da.attribute_qualified_name.is_null()
            {
                continue;
            }
            let mut i = 0;
            while i < n && !eq(self.view(self.sym_name_v(self.attribute_stack[i].key)), self.view(da.attribute_qualified_name)) {
                i += 1;
            }
            if i != n {
                continue;
            }
            let mut attribute = Attribute {
                name: self.owned(da.attribute_name),
                qualified_name: self.owned(da.attribute_qualified_name),
                value: self.owned(da.default_value),
                ..Attribute::default()
            };
            if !da.attribute_prefix.is_empty() {
                let p = self.view(da.attribute_prefix).unwrap_or(&[]).to_vec();
                let uri = self.namespace_for_prefix(&p);
                attribute.namespace_uri = self.owned(uri);
            }
            attribute.is_default = true;
            self.attributes.push(attribute);
        }
    }

    /// resolveCharRef (qxmlstream.cpp:1930-1944)
    fn resolve_char_ref(&self, symbol_index: usize) -> u32 {
        let (digits, base) = if self.symv(symbol_index).c == 'x' as u16 {
            (self.view(self.sym_string_off(symbol_index, 1)).unwrap_or(&[]).to_vec(), 16)
        } else {
            (self.view(self.sym_string(symbol_index)).unwrap_or(&[]).to_vec(), 10)
        };
        let Some(s) = to_uint(&digits, base) else { return 0 };
        let ok = s == 0x9 || s == 0xa || s == 0xd || (0x20..=0xd7ff).contains(&s) || (0xe000..=0xfffd).contains(&s) || (0x10000..=0x10ffff).contains(&s);
        if ok { s } else { 0 }
    }

    /// checkPublicLiteral (qxmlstream.cpp:1947-1970)
    fn check_public_literal(&mut self, public_id: XRef) {
        let data = self.view(public_id).unwrap_or(&[]).to_vec();
        let mut c: u8 = 0;
        let mut i = data.len() as isize - 1;
        while i >= 0 {
            let u = data[i as usize];
            if u < 256 {
                c = u as u8;
                if b" \n\r-()+,./:=?;!*#@$_%'\"".contains(&c) || c.is_ascii_alphanumeric() {
                    i -= 1;
                    continue;
                }
            }
            break;
        }
        if i >= 0 {
            self.raise_well_formed_error(arg("Unexpected character '%1' in public id literal.", &[c as u16]));
        }
    }

    /// checkStartDocument (qxmlstream.cpp:1977-1990)
    fn check_start_document(&mut self) -> bool {
        self.has_checked_start_document = true;
        if self.scan_spell(XML, true) {
            return true;
        }
        self.type_ = TokenType::StartDocument;
        if self.at_end {
            self.has_checked_start_document = false;
            self.raise_error(Error::PrematureEndOfDocumentError, None);
        }
        false
    }

    /// startDocument (qxmlstream.cpp:1992-2061)
    fn start_document(&mut self) {
        let mut err: Option<Vec<u16>> = None;
        let version = self.view(self.document_version);
        if !eq_str(version, "1.0") {
            if version.unwrap_or(&[]).contains(&(' ' as u16)) {
                err = Some(tr("Invalid XML version string."));
            } else {
                err = Some(tr("Unsupported XML version."));
            }
        }
        let n = self.attribute_stack.len();
        let mut i = 0;
        while err.is_none() && i < n {
            let attrib = self.attribute_stack[i];
            let prefix = self.view(self.sym_prefix_v(attrib.key)).unwrap_or(&[]).to_vec();
            let key = self.view(self.sym_string_v(attrib.key)).unwrap_or(&[]).to_vec();
            let value_ref = self.sym_string_v(attrib.value);
            let value = self.view(value_ref).unwrap_or(&[]).to_vec();
            if prefix.is_empty() && eq_str(Some(&key), "encoding") {
                self.document_encoding = value_ref;
                if self.has_standalone {
                    err = Some(tr("The standalone pseudo attribute must appear after the encoding."));
                }
                if !is_enc_name(&value) {
                    err = Some(arg("%1 is an invalid encoding name.", &value));
                } else if !self.lock_encoding {
                    match Decoder::for_name(&value) {
                        Lookup::Unsupported => {
                            self.raise_error(Error::Unsupported, Some(arg("Encoding %1 is not supported by this port", &value)));
                            self.attribute_stack.clear();
                            return;
                        }
                        Lookup::Decoder(d) => self.decoder = d,
                    }
                    if !self.decoder.is_valid() {
                        if !self.chunk_decoder.is_valid() || self.chunk_decoder.has_error() {
                            err = Some(arg("Encoding %1 is unsupported", &value));
                        } else {
                            self.decoder = Decoder::new(Encoding::Utf8);
                        }
                    } else if !self.raw_read_buffer.is_empty() && self.nbytesread != 0 {
                        let buf = self.decoder.decode(&self.raw_read_buffer[..self.nbytesread]);
                        if !self.decoder.has_error() {
                            self.read_buffer = buf;
                        }
                    }
                }
            } else if prefix.is_empty() && eq_str(Some(&key), "standalone") {
                self.has_standalone = true;
                if eq_str(Some(&value), "yes") {
                    self.standalone = true;
                } else if eq_str(Some(&value), "no") {
                    self.standalone = false;
                } else {
                    err = Some(tr("Standalone accepts only yes or no."));
                }
            } else {
                let t = arg("Invalid attribute in XML declaration: %1 = %2", &key);
                err = Some(arg2_impl(&t, Some(&value), None));
            }
            i += 1;
        }
        if let Some(e) = err {
            self.raise_well_formed_error(e);
        }
        self.attribute_stack.clear();
    }

    /// referenceEntity (qxmlstream_p.h:291-310)
    fn reference_entity(&mut self, which: Which, key: &[u16]) -> bool {
        let hash = match which {
            Which::General => &mut self.entity_hash,
            Which::Parameter => &mut self.parameter_entity_hash,
        };
        let entity = hash.get_mut(key).unwrap();
        if entity.is_currently_referenced {
            self.raise_well_formed_error(tr("Self-referencing entity detected."));
            return false;
        }
        self.entity_length += entity.value().len() as i32 - entity.name.len() as i32 - 2;
        if self.entity_length > self.entity_expansion_limit {
            self.raise_well_formed_error(tr("Entity expands to more characters than the entity expansion limit."));
            return false;
        }
        entity.is_currently_referenced = true;
        let name = entity.name.clone();
        self.entity_reference_stack.push((which, name));
        self.inject_token(ENTITY_DONE);
        true
    }

    /// parseEntity (qxmlstream.cpp:1059-1079)
    fn parse_entity(&mut self, value: &[u16]) {
        if value.is_empty() {
            return;
        }
        let mut ep = match self.entity_parser.take() {
            None => Box::new(Private::new(None)),
            Some(mut ep) => {
                ep.init();
                ep
            }
        };
        ep.in_parse_entity = true;
        ep.read_buffer = value.to_vec();
        ep.inject_token(PARSE_ENTITY);
        while !ep.at_end && ep.type_ != TokenType::Invalid {
            ep.parse();
        }
        let bad = ep.type_ == TokenType::Invalid || !ep.ts.tag_stack.is_empty();
        self.entity_parser = Some(ep);
        if bad {
            self.raise_well_formed_error(tr("Invalid entity value."));
        }
    }

    // --- the parser --------------------------------------------------------------------------

    /// parse() (qxmlstreamparser_p.h:44-1000)
    fn parse(&mut self) -> bool {
        // cleanup currently reported token
        match self.type_ {
            TokenType::StartElement => {
                self.name = XRef::default();
                self.prefix = XRef::default();
                self.qualified_name = XRef::default();
                self.namespace_uri = XRef::default();
                self.attributes.clear();
                if self.is_empty_element {
                    self.set_type(TokenType::EndElement);
                    let tag = self.ts.tag_stack_pop();
                    self.namespace_uri = tag.namespace_declaration.namespace_uri;
                    self.prefix = tag.namespace_declaration.prefix;
                    self.name = tag.name;
                    self.qualified_name = tag.qualified_name;
                    self.is_empty_element = false;
                    return true;
                }
                self.clear_text_buffer();
            }
            TokenType::EndElement => {
                self.name = XRef::default();
                self.prefix = XRef::default();
                self.qualified_name = XRef::default();
                self.namespace_uri = XRef::default();
                self.clear_text_buffer();
            }
            TokenType::DTD | TokenType::Comment | TokenType::Characters => {
                if self.type_ == TokenType::DTD {
                    self.dtd_name = XRef::default();
                    self.dtd_public_id = XRef::default();
                    self.dtd_system_id = XRef::default();
                }
                self.is_cdata = false;
                self.is_whitespace = true;
                self.text = XRef::default();
                self.clear_text_buffer();
            }
            TokenType::EntityReference => {
                self.text = XRef::default();
                self.name = XRef::default();
                self.clear_text_buffer();
            }
            TokenType::ProcessingInstruction => {
                self.processing_instruction_target = XRef::default();
                self.processing_instruction_data = XRef::default();
                self.clear_text_buffer();
            }
            TokenType::NoToken | TokenType::Invalid => {}
            TokenType::StartDocument => {
                self.lock_encoding = true;
                self.document_version = XRef::default();
                self.document_encoding = XRef::default();
                if self.decoder.is_valid() && self.decoder.has_error() {
                    self.raise_well_formed_error(tr("Encountered incorrectly encoded content."));
                    self.read_buffer.clear();
                    return false;
                }
                self.clear_text_buffer();
            }
            TokenType::EndDocument => self.clear_text_buffer(),
        }

        self.set_type(TokenType::NoToken);

        // the main parse loop
        let mut act: i32;
        let mut pending: Option<i32> = None;
        if self.resume_reduction != 0 {
            act = self.state_stack[self.tos - 1];
            pending = Some(self.resume_reduction);
            self.resume_reduction = 0;
        } else {
            act = self.state_stack[self.tos];
        }

        loop {
            let r: i32;
            if let Some(rr) = pending.take() {
                r = rr;
            } else {
                if self.token == -1 && -TERMINAL_COUNT != ACTION_INDEX[act as usize] as i32 {
                    let cu = self.get_char();
                    self.token = NOTOKEN;
                    self.token_char = if cu == STREAM_EOF { cu } else { cu as u16 as u32 };
                    if cu != STREAM_EOF && cu & 0xff0000 != 0 {
                        self.token = (cu >> 16) as i16;
                    } else {
                        let mut eof = false;
                        match self.token_char {
                            0xfffe | 0xffff => self.token = XML_ERROR,
                            0x0d => {
                                self.token = SPACE;
                                if cu == 0x0d {
                                    self.token_char = self.filter_carriage_return();
                                    if self.token_char != 0 {
                                        self.line_number += 1;
                                        self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                                    } else {
                                        eof = true;
                                    }
                                }
                            }
                            STREAM_EOF => eof = true,
                            0x0a => {
                                self.line_number += 1;
                                self.last_line_start = self.character_offset + self.read_buffer_pos as i64;
                                self.token = SPACE;
                            }
                            0x20 | 0x09 => self.token = SPACE,
                            0x26 => self.token = AMPERSAND,
                            0x23 => self.token = HASH,
                            0x27 => self.token = QUOTE,
                            0x22 => self.token = DBLQUOTE,
                            0x3c => self.token = LANGLE,
                            0x3e => self.token = RANGLE,
                            0x5b => self.token = LBRACK,
                            0x5d => self.token = RBRACK,
                            0x28 => self.token = LPAREN,
                            0x29 => self.token = RPAREN,
                            0x7c => self.token = PIPE,
                            0x3d => self.token = EQ,
                            0x25 => self.token = PERCENT,
                            0x2f => self.token = SLASH,
                            0x3a => self.token = COLON,
                            0x3b => self.token = SEMICOLON,
                            0x2c => self.token = COMMA,
                            0x2d => self.token = DASH,
                            0x2b => self.token = PLUS,
                            0x2a => self.token = STAR,
                            0x2e => self.token = DOT,
                            0x3f => self.token = QUESTIONMARK,
                            0x21 => self.token = BANG,
                            0x30..=0x39 => self.token = DIGIT,
                            _ => self.token = if cu < 0x20 { NOTOKEN } else { LETTER },
                        }
                        if eof {
                            self.token = EOF_SYMBOL;
                            if !self.ts.tags_done && !self.in_parse_entity {
                                let a = t_action(act, self.token as i32);
                                if a < 0 {
                                    self.raise_error(Error::PrematureEndOfDocumentError, None);
                                    return false;
                                }
                            }
                        }
                    }
                }

                act = t_action(act, self.token as i32);
                if act == ACCEPT_STATE {
                    // reset the parser in case someone resumes (process instructions can follow a valid document)
                    self.tos = 0;
                    self.state_stack[0] = 0;
                    self.tos = 1;
                    self.state_stack[1] = 0;
                    return true;
                } else if act > 0 {
                    self.tos += 1;
                    if self.tos >= self.stack_size - 1 {
                        self.reallocate_stack();
                    }
                    let pos = self.text_buffer.len() as isize;
                    self.sym_stack[self.tos] = Value { c: self.token_char as u16, pos, prefix: 0, len: 1 };
                    if self.token_char != 0 {
                        self.text_buffer.push(self.token_char as u16);
                    }
                    self.state_stack[self.tos] = act;
                    self.token = -1;
                    continue;
                } else if act < 0 {
                    r = -act - 1;
                    self.tos -= RHS[r as usize] as usize;
                    act = self.state_stack[self.tos];
                    self.tos += 1;
                } else {
                    self.parse_error();
                    break;
                }
            }

            // ResumeReduction:
            match self.reduce(r) {
                Flow::Continue => {}
                Flow::Return(b) => return b,
            }
            act = nt_action(act, LHS[r as usize] as i32 - TERMINAL_COUNT);
            self.state_stack[self.tos] = act;
            if self.type_ != TokenType::NoToken {
                return true;
            }
        }
        false
    }

    /// The rule actions of parse() (qxmlstreamparser_p.h:310-990).
    fn reduce(&mut self, r: i32) -> Flow {
        let xml_ns = "http://www.w3.org/XML/1998/namespace";
        let xmlns_ns = "http://www.w3.org/2000/xmlns/";
        match r {
            0 => self.set_type(TokenType::EndDocument),
            1 => {
                if self.type_ != TokenType::Invalid {
                    if self.has_seen_tag || self.in_parse_entity {
                        self.set_type(TokenType::EndDocument);
                    } else {
                        self.raise_error(Error::NotWellFormedError, Some(tr("Start tag expected.")));
                        // reset the parser
                        self.tos = 0;
                        self.state_stack[0] = 0;
                        self.tos = 1;
                        self.state_stack[1] = 0;
                        return Flow::Return(false);
                    }
                }
            }
            10 => {
                if let Some((which, name)) = self.entity_reference_stack.pop() {
                    let hash = match which {
                        Which::General => &mut self.entity_hash,
                        Which::Parameter => &mut self.parameter_entity_hash,
                    };
                    if let Some(e) = hash.get_mut(&name) {
                        e.is_currently_referenced = false;
                    }
                }
                if self.entity_reference_stack.is_empty() {
                    self.entity_length = 0;
                }
                self.clear_sym();
            }
            11 => {
                if !self.scan_spell(VERSION, false) && self.at_end {
                    self.resume(11);
                    return Flow::Return(false);
                }
            }
            12 => {
                self.set_type(TokenType::StartDocument);
                self.document_version = self.sym_string(6);
                self.start_document();
            }
            13 => {
                self.has_external_dtd_subset = true;
                self.dtd_system_id = self.sym_string(2);
            }
            14 => {
                let p = self.sym_string(2);
                self.check_public_literal(p);
                self.dtd_public_id = self.sym_string(2);
                self.dtd_system_id = self.sym_string(4);
                self.has_external_dtd_subset = true;
            }
            16 => {
                if !self.scan_public_or_system() && self.at_end {
                    self.resume(16);
                    return Flow::Return(false);
                }
                self.dtd_name = self.sym_string(3);
            }
            17 | 18 | 19 | 20 => {
                if r == 17 || r == 18 {
                    self.dtd_name = self.sym_string(3);
                }
                self.set_type(TokenType::DTD);
                self.text = XRef::new(Src::Text, 0, self.text_buffer.len() as isize);
            }
            21 => self.scan_dtd = true,
            22 => self.scan_dtd = false,
            37 => {
                if !self.scan_spell(EMPTY, false) && !self.scan_spell(ANY, false) && self.at_end {
                    self.resume(37);
                    return Flow::Return(false);
                }
            }
            43 => {
                if !self.scan_spell(PCDATA, false) && self.at_end {
                    self.resume(43);
                    return Flow::Return(false);
                }
            }
            68 => self.last_attribute_is_cdata = true,
            78 => {
                if !self.scan_after_default_decl() && self.at_end {
                    self.resume(78);
                    return Flow::Return(false);
                }
            }
            83 => {
                *self.sym(1) = self.symv(2);
                self.last_attribute_value = XRef::default();
                self.last_attribute_is_cdata = false;
                if !self.scan_att_type() && self.at_end {
                    self.resume(83);
                    return Flow::Return(false);
                }
            }
            84 => {
                let is_cdata = self.last_attribute_is_cdata;
                let attribute_prefix = self.add_to_string_storage(self.sym_prefix(1));
                let attribute_name = self.add_to_string_storage(self.sym_string(1));
                let attribute_qualified_name = self.add_to_string_storage(self.sym_name(1));
                let is_namespace_attribute = eq_str(self.view(attribute_prefix), "xmlns")
                    || (attribute_prefix.is_empty() && eq_str(self.view(attribute_name), "xmlns"));
                let default_value = if self.last_attribute_value.is_null() {
                    XRef::default()
                } else if is_cdata {
                    self.add_to_string_storage(self.last_attribute_value)
                } else {
                    let s = simplified(self.view(self.last_attribute_value).unwrap_or(&[]));
                    self.ts.add_to_string_storage(&s)
                };
                self.dtd_attributes.push(DtdAttribute {
                    tag_name: XRef::default(),
                    attribute_qualified_name,
                    attribute_prefix,
                    attribute_name,
                    default_value,
                    is_cdata,
                    is_namespace_attribute,
                });
            }
            88 => 'case: {
                if self.reference_to_unparsed_entity_detected && !self.standalone {
                    break 'case;
                }
                let mut n = self.dtd_attributes.len();
                let tag_name = self.add_to_string_storage(self.sym_name(3));
                while n > 0 {
                    n -= 1;
                    if !self.dtd_attributes[n].tag_name.is_null() {
                        break;
                    }
                    self.dtd_attributes[n].tag_name = tag_name;
                    for i in 0..n {
                        let di = self.dtd_attributes[i];
                        if (di.tag_name.is_null() || eq(self.view(di.tag_name), self.view(tag_name)))
                            && eq(self.view(di.attribute_qualified_name), self.view(self.dtd_attributes[n].attribute_qualified_name))
                        {
                            self.dtd_attributes[n].attribute_qualified_name = XRef::default(); // redefined, delete it
                            break;
                        }
                    }
                }
            }
            89 | 90 => {
                if !self.scan_public_or_system() && self.at_end {
                    self.resume(r);
                    return Flow::Return(false);
                }
                let mut ed = EntityDeclaration::default();
                if r == 89 {
                    ed.name = self.sym_string(3);
                } else {
                    ed.name = self.sym_string(5);
                    ed.parameter = true;
                }
                self.entity_declarations.push(ed);
            }
            91 | 92 => {
                if !self.scan_ndata() && self.at_end {
                    self.resume(r);
                    return Flow::Return(false);
                }
                if r == 91 {
                    let s = self.sym_string(3);
                    if let Some(ed) = self.entity_declarations.last_mut() {
                        ed.system_id = s;
                        ed.external = true;
                    }
                } else {
                    let p = self.sym_string(3);
                    let s = self.sym_string(5);
                    if let Some(ed) = self.entity_declarations.last_mut() {
                        ed.public_id = p;
                    }
                    self.check_public_literal(p);
                    if let Some(ed) = self.entity_declarations.last_mut() {
                        ed.system_id = s;
                        ed.external = true;
                    }
                }
            }
            93 | 94 | 95 => 'case: {
                if r == 93 {
                    let s = self.sym_string(3);
                    let parameter = match self.entity_declarations.last_mut() {
                        Some(ed) => {
                            ed.notation_name = s;
                            ed.parameter
                        }
                        None => false,
                    };
                    if parameter {
                        self.raise_well_formed_error(tr("NDATA in parameter entity declaration."));
                    }
                }
                if self.reference_to_unparsed_entity_detected && !self.standalone {
                    self.entity_declarations.pop();
                    break 'case;
                }
                let v = self.sym_string(2);
                let Some(ed) = self.entity_declarations.last_mut() else { break 'case };
                if !ed.external {
                    ed.value = v;
                }
                let ed = *ed;
                let name = self.view(ed.name).unwrap_or(&[]).to_vec();
                let value = self.owned(ed.value);
                let hash = if ed.parameter { &mut self.parameter_entity_hash } else { &mut self.entity_hash };
                if !hash.contains_key(&name) {
                    let mut entity = Entity::new(name.clone(), value);
                    entity.unparsed = !ed.notation_name.is_null();
                    entity.external = ed.external;
                    hash.insert(name, entity);
                }
            }
            96 => {
                self.set_type(TokenType::ProcessingInstruction);
                let s4 = self.symv(4);
                let pos = s4.pos + s4.len;
                self.processing_instruction_target = self.sym_string(3);
                if self.scan_until(b"?>", -1) {
                    self.processing_instruction_data = XRef::new(Src::Text, pos, self.text_buffer.len() as isize - pos - 2);
                    let target = self.view(self.processing_instruction_target).unwrap_or(&[]).to_vec();
                    if eq_ci_xml(&target) {
                        self.raise_well_formed_error(tr("XML declaration not at start of document."));
                    } else if !is_nc_name(&target) {
                        self.raise_well_formed_error(arg("%1 is an invalid processing instruction name.", &target));
                    }
                } else if self.type_ != TokenType::Invalid {
                    self.resume(96);
                    return Flow::Return(false);
                }
            }
            97 => {
                self.set_type(TokenType::ProcessingInstruction);
                self.processing_instruction_target = self.sym_string(3);
                let target = self.view(self.processing_instruction_target).unwrap_or(&[]).to_vec();
                if eq_ci_xml(&target) {
                    self.raise_well_formed_error(tr("Invalid processing instruction name."));
                }
            }
            98 => {
                if !self.scan_after_langle_bang() && self.at_end {
                    self.resume(98);
                    return Flow::Return(false);
                }
            }
            99 => {
                if !self.scan_until(b"--", -1) {
                    self.resume(99);
                    return Flow::Return(false);
                }
            }
            100 => {
                self.set_type(TokenType::Comment);
                let pos = self.symv(1).pos + 4;
                self.text = XRef::new(Src::Text, pos, self.text_buffer.len() as isize - pos - 3);
            }
            101 => {
                self.set_type(TokenType::Characters);
                self.is_cdata = true;
                self.is_whitespace = false;
                let pos = self.symv(2).pos;
                if self.scan_until(b"]]>", -1) {
                    self.text = XRef::new(Src::Text, pos, self.text_buffer.len() as isize - pos - 3);
                } else {
                    self.resume(101);
                    return Flow::Return(false);
                }
            }
            102 => {
                if !self.scan_public_or_system() && self.at_end {
                    self.resume(102);
                    return Flow::Return(false);
                }
                let name = self.sym_string(3);
                self.notation_declarations.push(NotationDeclaration { name, ..NotationDeclaration::default() });
            }
            103 => {
                let s = self.sym_string(3);
                if let Some(nd) = self.notation_declarations.last_mut() {
                    nd.system_id = s;
                    nd.public_id = XRef::default();
                }
            }
            104 => {
                let p = self.sym_string(3);
                if let Some(nd) = self.notation_declarations.last_mut() {
                    nd.system_id = XRef::default();
                    nd.public_id = p;
                }
                self.check_public_literal(p);
            }
            105 => {
                let p = self.sym_string(3);
                let s = self.sym_string(5);
                if let Some(nd) = self.notation_declarations.last_mut() {
                    nd.public_id = p;
                }
                self.check_public_literal(p);
                if let Some(nd) = self.notation_declarations.last_mut() {
                    nd.system_id = s;
                }
            }
            129 | 130 => {
                if r == 129 {
                    self.is_whitespace = false;
                }
                let n = self.fast_scan_content_char_list();
                self.sym(1).len += n;
                if self.at_end && !self.in_parse_entity {
                    self.resume(130);
                    return Flow::Return(false);
                }
            }
            139 => {
                if !self.text_buffer.is_empty() {
                    self.set_type(TokenType::Characters);
                    self.text = XRef::new(Src::Text, 0, self.text_buffer.len() as isize);
                }
            }
            140 | 141 | 176 | 177 | 213 | 214 => self.clear_sym(),
            142 | 143 | 178 | 179 => *self.sym(1) = self.symv(2),
            144..=147 | 180..=183 | 217..=220 | 247 | 248 => {
                let l = self.symv(2).len;
                self.sym(1).len += l;
            }
            173 => {
                if self.normalize_literals {
                    if let Some(last) = self.text_buffer.last_mut() {
                        *last = ' ' as u16;
                    }
                }
            }
            174 => {
                let n = self.fast_scan_literal_content();
                self.sym(1).len += n;
                if self.at_end {
                    self.resume(174);
                    return Flow::Return(false);
                }
            }
            175 => {
                let s = self.view(self.sym_string(1)).unwrap_or(&[]).to_vec();
                if !is_public_id(&s) {
                    self.raise_well_formed_error(arg("%1 is an invalid PUBLIC identifier.", &s));
                    self.resume(175);
                    return Flow::Return(false);
                }
            }
            215 | 216 => {
                *self.sym(1) = self.symv(2);
                self.last_attribute_value = self.sym_string(1);
            }
            229 => self.rule_attribute(xml_ns, xmlns_ns),
            235 => {
                self.normalize_literals = true;
                let p = self.add_to_string_storage(self.sym_prefix(2));
                let n = self.add_to_string_storage(self.sym_string(2));
                let q = self.add_to_string_storage(self.sym_name(2));
                let tag = self.ts.tag_stack_push();
                tag.namespace_declaration.prefix = p;
                tag.name = n;
                tag.qualified_name = q;
                self.prefix = p;
                self.name = n;
                self.qualified_name = q;
                let pv = self.view(p).unwrap_or(&[]).to_vec();
                let nv = self.view(n).unwrap_or(&[]).to_vec();
                if (!pv.is_empty() && !is_nc_name(&pv)) || !is_nc_name(&nv) {
                    self.raise_well_formed_error(tr("Invalid XML name."));
                }
            }
            236 | 237 => {
                if r == 236 {
                    self.is_empty_element = true;
                }
                self.set_type(TokenType::StartElement);
                self.resolve_tag();
                if self.ts.tag_stack.len() == 1 && self.has_seen_tag && !self.in_parse_entity {
                    self.raise_well_formed_error(tr("Extra content at end of document."));
                }
                self.has_seen_tag = true;
            }
            238 => {
                self.set_type(TokenType::EndElement);
                let tag = self.ts.tag_stack_pop();
                self.namespace_uri = tag.namespace_declaration.namespace_uri;
                self.prefix = tag.namespace_declaration.prefix;
                self.name = tag.name;
                self.qualified_name = tag.qualified_name;
                if !eq(self.view(self.qualified_name), self.view(self.sym_name(3))) {
                    self.raise_well_formed_error(tr("Opening and ending tag mismatch."));
                }
            }
            239 => {
                if self.entities_must_be_declared() {
                    let e = self.unresolved_entity.clone();
                    self.raise_well_formed_error(arg("Entity '%1' not declared.", &e));
                } else {
                    self.set_type(TokenType::EntityReference);
                    self.name = XRef::new(Src::Unresolved, 0, self.unresolved_entity.len() as isize);
                }
            }
            240 => 'case: {
                let l2 = self.symv(2).len;
                self.sym(1).len += l2 + 1;
                let reference = self.sym_view(2);
                if let Some(entity) = self.entity_hash.get(&reference) {
                    if entity.unparsed {
                        self.raise_well_formed_error(arg("Reference to unparsed entity '%1'.", &reference));
                    } else {
                        if !entity.has_been_parsed {
                            let v = entity.value().to_vec();
                            self.parse_entity(&v);
                            self.entity_hash.get_mut(&reference).unwrap().has_been_parsed = true;
                        }
                        let entity = &self.entity_hash[&reference];
                        let (literal, value) = (entity.literal, entity.value().to_vec());
                        if literal {
                            self.put_string_literal(&value);
                        } else if self.reference_entity(Which::General, &reference) {
                            self.put_replacement(&value);
                        }
                        self.chop_text_buffer(2 + self.symv(2).len);
                        self.clear_sym();
                    }
                    break 'case;
                }
                self.inject_token(UNRESOLVED_ENTITY);
                self.unresolved_entity = self.view(self.sym_string(2)).unwrap_or(&[]).to_vec();
                self.chop_text_buffer(2 + self.symv(2).len);
                self.clear_sym();
            }
            241 => {
                let l2 = self.symv(2).len;
                self.sym(1).len += l2 + 1;
                let reference = self.sym_view(2);
                if let Some(entity) = self.parameter_entity_hash.get(&reference) {
                    self.reference_to_parameter_entity_detected = true;
                    if entity.unparsed || entity.external {
                        self.reference_to_unparsed_entity_detected = true;
                    } else {
                        let value = entity.value().to_vec();
                        if self.reference_entity(Which::Parameter, &reference) {
                            self.put_string(&value);
                        }
                        self.chop_text_buffer(2 + self.symv(2).len);
                        self.clear_sym();
                    }
                } else if self.entities_must_be_declared() {
                    let s = self.view(self.sym_string(2)).unwrap_or(&[]).to_vec();
                    self.raise_well_formed_error(arg("Entity '%1' not declared.", &s));
                }
            }
            242 => {
                let l2 = self.symv(2).len;
                self.sym(1).len += l2 + 1;
            }
            243 => 'case: {
                let l2 = self.symv(2).len;
                self.sym(1).len += l2 + 1;
                let reference = self.sym_view(2);
                if let Some(entity) = self.entity_hash.get(&reference) {
                    if entity.unparsed || entity.value.is_none() {
                        self.raise_well_formed_error(arg("Reference to external entity '%1' in attribute value.", &reference));
                        break 'case;
                    }
                    if !entity.has_been_parsed {
                        let v = entity.value().to_vec();
                        self.parse_entity(&v);
                        self.entity_hash.get_mut(&reference).unwrap().has_been_parsed = true;
                    }
                    let entity = &self.entity_hash[&reference];
                    let (literal, value) = (entity.literal, entity.value().to_vec());
                    if literal {
                        self.put_string_literal(&value);
                    } else if self.reference_entity(Which::General, &reference) {
                        self.put_replacement_in_attribute_value(&value);
                    }
                    self.chop_text_buffer(2 + self.symv(2).len);
                    self.clear_sym();
                    break 'case;
                }
                if self.entities_must_be_declared() {
                    self.raise_well_formed_error(arg("Entity '%1' not declared.", &reference));
                }
            }
            244 => {
                let s = self.resolve_char_ref(3);
                if s != 0 {
                    let mut u = Vec::with_capacity(2);
                    if s >= 0x10000 {
                        u.push(((s >> 10) + 0xd7c0) as u16);
                        u.push((s % 0x400 + 0xdc00) as u16);
                    } else {
                        u.push(s as u16);
                    }
                    self.put_string_literal(&u);
                    self.chop_text_buffer(3 + self.symv(3).len);
                    self.clear_sym();
                } else {
                    self.raise_well_formed_error(tr("Invalid character reference."));
                }
            }
            259 => {
                let n = self.fast_scan_space() as isize;
                self.sym(1).len += n;
                if self.at_end {
                    self.resume(259);
                    return Flow::Return(false);
                }
            }
            262 => {
                let mut val = self.symv(1);
                let res = self.fast_scan_name(Some(&mut val));
                match res {
                    Some(n) => val.len += n,
                    None => {
                        *self.sym(1) = val;
                        return Flow::Return(false);
                    }
                }
                *self.sym(1) = val;
                if self.at_end {
                    self.resume(262);
                    return Flow::Return(false);
                }
            }
            263 => {
                match self.fast_scan_name(None) {
                    Some(n) => self.sym(1).len += n,
                    None => return Flow::Return(false),
                }
                if self.at_end {
                    self.resume(263);
                    return Flow::Return(false);
                }
            }
            264..=268 => {
                let n = self.fast_scan_nmtoken();
                self.sym(1).len += n;
                if self.at_end {
                    self.resume(268);
                    return Flow::Return(false);
                }
            }
            _ => {}
        }
        Flow::Continue
    }

    /// Rule 229, an attribute (qxmlstreamparser_p.h:717-784).
    fn rule_attribute(&mut self, xml_ns: &str, xmlns_ns: &str) {
        let prfx = self.sym_prefix(1);
        let prfx_v = self.view(prfx).unwrap_or(&[]).to_vec();
        if prfx_v.is_empty() && eq_str(self.view(self.sym_string(1)), "xmlns") && self.namespace_processing {
            let mut decl = NamespaceDeclaration::default();
            let ns = self.sym_string(5);
            if eq_str(self.view(ns), xmlns_ns) || eq_str(self.view(ns), xml_ns) {
                self.raise_well_formed_error(tr("Illegal namespace declaration."));
            } else {
                decl.namespace_uri = self.add_to_string_storage(ns);
            }
            self.ts.namespace_declarations.push(decl);
            return;
        }
        let mut attribute = StackAttribute { key: self.symv(1), value: self.symv(5) };
        let attribute_qualified_name = self.view(self.sym_name(1)).unwrap_or(&[]).to_vec();
        let qn = self.view(self.qualified_name).unwrap_or(&[]).to_vec();
        let mut normalize = false;
        for da in &self.dtd_attributes {
            if !da.is_cdata && eq(self.view(da.tag_name), Some(&qn)) && eq(self.view(da.attribute_qualified_name), Some(&attribute_qualified_name)) {
                normalize = true;
                break;
            }
        }
        if normalize {
            // normalize attribute value (simplify and trim)
            let pos = self.text_buffer.len();
            let mut n: usize = 0;
            let mut was_space = true;
            for i in 0..attribute.value.len.max(0) as usize {
                let c = self.text_buffer[attribute.value.pos as usize + i];
                if c == ' ' as u16 {
                    if was_space {
                        continue;
                    }
                    was_space = true;
                } else {
                    was_space = false;
                }
                self.text_buffer.push(c);
                n += 1;
            }
            if was_space {
                while n != 0 && self.text_buffer[pos + n - 1] == ' ' as u16 {
                    n -= 1;
                }
            }
            attribute.value.pos = pos as isize;
            attribute.value.len = n as isize;
        }
        self.attribute_stack.push(attribute);
        if eq_str(Some(&prfx_v), "xmlns") && self.namespace_processing {
            let namespace_prefix = self.sym_string_v(attribute.key);
            let namespace_uri = self.sym_string_v(attribute.value);
            self.attribute_stack.pop();
            let p = self.view(namespace_prefix);
            let u = self.view(namespace_uri);
            if (eq_str(p, "xml") ^ eq_str(u, xml_ns)) || eq_str(u, xmlns_ns) || u.unwrap_or(&[]).is_empty() || eq_str(p, "xmlns") {
                self.raise_well_formed_error(tr("Illegal namespace declaration."));
            }
            let prefix = self.add_to_string_storage(namespace_prefix);
            let namespace_uri = self.add_to_string_storage(namespace_uri);
            self.ts.namespace_declarations.push(NamespaceDeclaration { prefix, namespace_uri });
        }
    }

    // --- tokens ------------------------------------------------------------------------------

    /// isValidToken (qxmlstream.cpp:4376-4390)
    fn is_valid_token(&mut self, t: TokenType) -> bool {
        if t == TokenType::Invalid || t == TokenType::NoToken {
            return false;
        }
        let result = is_token_allowed_in_context(t, self.current_context);
        if result || self.current_context == XmlContext::Body {
            return result;
        }
        self.current_context = XmlContext::Body;
        is_token_allowed_in_context(t, self.current_context)
    }

    /// checkToken (qxmlstream.cpp:4397-4426)
    fn check_token(&mut self) {
        let context = self.current_context;
        let ok = self.is_valid_token(self.type_);
        if self.error != Error::NoError {
            return;
        }
        if !ok {
            let t = arg2(&tr("Unexpected token type %1 in %2."), &tr(token_string(self.type_)), &tr(context_string(context)));
            self.raise_error(Error::UnexpectedElementError, Some(t));
            return;
        }
        if self.type_ != TokenType::DTD {
            return;
        }
        if self.found_dtd {
            self.raise_error(Error::UnexpectedElementError, Some(arg("Found second DTD token in %1.", &tr(context_string(context)))));
        } else {
            self.found_dtd = true;
        }
    }
}

enum Flow {
    Continue,
    Return(bool),
}

/// processingInstructionTarget.compare("xml", Qt::CaseInsensitive) == 0 (Latin-1 case folding
/// on a Latin-1 needle: only ASCII letters can match).
fn eq_ci_xml(s: &[u16]) -> bool {
    s.len() == 3 && s.iter().zip(b"xml").all(|(&c, &x)| c < 128 && (c as u8).to_ascii_lowercase() == x)
}

/// QStringView::toUInt(&ok, base) (qstring.cpp:7766-7785 through qstrntoull,
/// qlocale_tools.cpp:422-438, and checkParsed, qlocale.cpp:4909-4925): Latin-1 conversion,
/// leading ASCII space, a 0x prefix in base 16, std::from_chars, trailing space, then the uint
/// range.
fn to_uint(s: &[u16], base: u32) -> Option<u32> {
    let b: Vec<u8> = s.iter().map(|&c| if c > 0xff { b'?' } else { c as u8 }).collect();
    let is_space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let mut p = 0;
    while p < b.len() && is_space(b[p]) {
        p += 1;
    }
    if p >= b.len() || b[p] == b'-' {
        return None;
    }
    if b[p] == b'+' {
        p += 1;
    }
    // scanPrefix with a fixed base
    if p < b.len() && b[p] == b'0' && p + 1 < b.len() && matches!(b[p + 1], b'x' | b'X') && base == 16 {
        p += 2;
    }
    if p >= b.len() {
        return None;
    }
    let start = p;
    let mut v: u64 = 0;
    while p < b.len() {
        let d = match b[p] {
            c @ b'0'..=b'9' => (c - b'0') as u32,
            c @ b'a'..=b'z' => (c - b'a') as u32 + 10,
            c @ b'A'..=b'Z' => (c - b'A') as u32 + 10,
            _ => break,
        };
        if d >= base {
            break;
        }
        v = v.checked_mul(base as u64)?.checked_add(d as u64)?;
        p += 1;
    }
    if p == start {
        return None;
    }
    let mut used = p;
    if used < b.len() && b[used] != 0 {
        while used < b.len() && is_space(b[used]) {
            used += 1;
        }
    }
    if used < b.len() && b[used] != 0 {
        return None;
    }
    u32::try_from(v).ok()
}

fn is_token_allowed_in_context(t: TokenType, ctxt: XmlContext) -> bool {
    match t {
        TokenType::StartDocument | TokenType::DTD => ctxt == XmlContext::Prolog,
        TokenType::StartElement | TokenType::EndElement | TokenType::Characters | TokenType::EntityReference | TokenType::EndDocument => {
            ctxt == XmlContext::Body
        }
        TokenType::Comment | TokenType::ProcessingInstruction => true,
        TokenType::NoToken | TokenType::Invalid => false,
    }
}

fn token_string(t: TokenType) -> &'static str {
    [
        "NoToken",
        "Invalid",
        "StartDocument",
        "EndDocument",
        "StartElement",
        "EndElement",
        "Characters",
        "Comment",
        "DTD",
        "EntityReference",
        "ProcessingInstruction",
    ][t as usize]
}

fn context_string(c: XmlContext) -> &'static str {
    match c {
        XmlContext::Prolog => "Prolog",
        XmlContext::Body => "Body",
    }
}

/// QXmlStreamReader over a QBuffer opened ReadOnly on `data`.
#[derive(Clone, Debug)]
pub struct XmlStreamReader {
    d: Private,
}

impl XmlStreamReader {
    /// QXmlStreamReader(QIODevice *) on a QBuffer over data.
    pub fn new(data: &[u8]) -> XmlStreamReader {
        XmlStreamReader { d: Private::new(Some(Device { data: data.to_vec(), pos: 0 })) }
    }

    pub fn set_namespace_processing(&mut self, enable: bool) {
        self.d.namespace_processing = enable;
    }

    pub fn namespace_processing(&self) -> bool {
        self.d.namespace_processing
    }

    /// atEnd (qxmlstream.cpp:669-681)
    pub fn at_end(&self) -> bool {
        let d = &self.d;
        if d.at_end
            && ((d.type_ == TokenType::Invalid && d.error == Error::PrematureEndOfDocumentError) || d.type_ == TokenType::EndDocument)
        {
            return d.device.as_ref().map_or(true, |dev| dev.at_end());
        }
        d.at_end || d.type_ == TokenType::Invalid
    }

    /// readNext (qxmlstream.cpp:702-723)
    pub fn read_next(&mut self) -> TokenType {
        let d = &mut self.d;
        if d.type_ != TokenType::Invalid {
            if !d.has_checked_start_document && !d.check_start_document() {
                return d.type_; // synthetic StartDocument or error
            }
            d.parse();
            if d.at_end && d.type_ != TokenType::EndDocument && d.type_ != TokenType::Invalid {
                d.raise_error(Error::PrematureEndOfDocumentError, None);
            } else if !d.at_end && d.type_ == TokenType::EndDocument {
                d.raise_well_formed_error(tr("Extra content at end of document."));
            }
        } else if d.error == Error::PrematureEndOfDocumentError {
            // resume error
            d.type_ = TokenType::NoToken;
            d.at_end = false;
            d.token = -1;
            return self.read_next();
        }
        self.d.check_token();
        self.d.type_
    }

    pub fn token_type(&self) -> TokenType {
        self.d.type_
    }

    pub fn token_string(&self) -> &'static str {
        token_string(self.d.type_)
    }

    /// skipCurrentElement (qxmlstream.cpp:781-790)
    pub fn skip_current_element(&mut self) {
        let mut depth = 1;
        while depth != 0 && self.read_next() != TokenType::Invalid {
            if self.is_end_element() {
                depth -= 1;
            } else if self.is_start_element() {
                depth += 1;
            }
        }
    }

    pub fn is_start_element(&self) -> bool {
        self.d.type_ == TokenType::StartElement
    }
    pub fn is_end_element(&self) -> bool {
        self.d.type_ == TokenType::EndElement
    }

    /// isWhitespace
    pub fn is_whitespace(&self) -> bool {
        self.d.type_ == TokenType::Characters && self.d.is_whitespace
    }

    /// isCDATA
    pub fn is_cdata(&self) -> bool {
        self.d.type_ == TokenType::Characters && self.d.is_cdata
    }

    pub fn error(&self) -> Error {
        if self.d.type_ == TokenType::Invalid {
            self.d.error
        } else {
            Error::NoError
        }
    }

    pub fn has_error(&self) -> bool {
        self.error() != Error::NoError
    }

    /// errorString; None is a null QString.
    pub fn error_string(&self) -> Option<&[u16]> {
        if self.d.type_ == TokenType::Invalid {
            self.d.error_string.as_deref()
        } else {
            None
        }
    }

    pub fn line_number(&self) -> i64 {
        self.d.line_number + 1
    }

    pub fn column_number(&self) -> i64 {
        self.d.character_offset - self.d.last_line_start + self.d.read_buffer_pos as i64
    }

    pub fn character_offset(&self) -> i64 {
        self.d.character_offset + self.d.read_buffer_pos as i64
    }

    pub fn text(&self) -> Option<&[u16]> {
        self.d.view(self.d.text)
    }
    pub fn name(&self) -> Option<&[u16]> {
        self.d.view(self.d.name)
    }
    pub fn namespace_uri(&self) -> Option<&[u16]> {
        self.d.view(self.d.namespace_uri)
    }
    pub fn qualified_name(&self) -> Option<&[u16]> {
        self.d.view(self.d.qualified_name)
    }
    pub fn prefix(&self) -> Option<&[u16]> {
        self.d.view(self.d.prefix)
    }
    pub fn processing_instruction_target(&self) -> Option<&[u16]> {
        self.d.view(self.d.processing_instruction_target)
    }
    pub fn processing_instruction_data(&self) -> Option<&[u16]> {
        self.d.view(self.d.processing_instruction_data)
    }
    pub fn document_version(&self) -> Option<&[u16]> {
        if self.d.type_ == TokenType::StartDocument { self.d.view(self.d.document_version) } else { None }
    }
    pub fn document_encoding(&self) -> Option<&[u16]> {
        if self.d.type_ == TokenType::StartDocument { self.d.view(self.d.document_encoding) } else { None }
    }
    pub fn dtd_name(&self) -> Option<&[u16]> {
        if self.d.type_ == TokenType::DTD { self.d.view(self.d.dtd_name) } else { None }
    }
    pub fn dtd_public_id(&self) -> Option<&[u16]> {
        if self.d.type_ == TokenType::DTD { self.d.view(self.d.dtd_public_id) } else { None }
    }
    pub fn dtd_system_id(&self) -> Option<&[u16]> {
        if self.d.type_ == TokenType::DTD { self.d.view(self.d.dtd_system_id) } else { None }
    }
    pub fn is_standalone_document(&self) -> bool {
        self.d.standalone
    }

    /// attributes()
    pub fn attributes(&self) -> &[Attribute] {
        &self.d.attributes
    }

    /// namespaceDeclarations() (qxmlstream.cpp:2308-2314 and resolvePublicNamespaces), as
    /// (prefix, namespaceUri) pairs.
    pub fn namespace_declarations(&self) -> Vec<(Option<Vec<u16>>, Option<Vec<u16>>)> {
        if self.d.type_ != TokenType::StartElement {
            return Vec::new();
        }
        let Some(tag) = self.d.ts.tag_stack.last() else { return Vec::new() };
        let decls = &self.d.ts.namespace_declarations;
        decls[tag.namespace_declarations_size.min(decls.len())..]
            .iter()
            .map(|nd: &NamespaceDeclaration| (self.d.ts.view(nd.prefix).map(|v| v.to_vec()), self.d.ts.view(nd.namespace_uri).map(|v| v.to_vec())))
            .collect()
    }

    /// The encoding name this port could not decode, when error() is Unsupported.
    pub fn unsupported(&self) -> bool {
        self.d.error == Error::Unsupported
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_uint_cases() {
        let u = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(to_uint(&u("65"), 10), Some(65));
        assert_eq!(to_uint(&u("0x41"), 16), Some(0x41));
        assert_eq!(to_uint(&u("41"), 16), Some(0x41));
        assert_eq!(to_uint(&u("0x41"), 10), None);
        assert_eq!(to_uint(&u(""), 16), None);
        assert_eq!(to_uint(&u("0x"), 16), None);
        assert_eq!(to_uint(&u("4294967296"), 10), None);
        assert_eq!(to_uint(&u("4294967295"), 10), Some(u32::MAX));
    }

    #[test]
    fn arg_replaces_lowest() {
        let r = arg2(&units("%1 or '%2'"), &units("'a'"), &units("%"));
        assert_eq!(String::from_utf16(&r).unwrap(), "'a' or '%'");
        let t = arg("Invalid attribute in XML declaration: %1 = %2", &units("k"));
        let r = arg2_impl(&t, Some(&units("v%1")), None);
        assert_eq!(String::from_utf16(&r).unwrap(), "Invalid attribute in XML declaration: k = v%1");
    }
}
