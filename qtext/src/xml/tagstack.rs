// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/corelib/serialization/qxmlstream_p.h: XmlStringRef and
// QXmlStreamPrivateTagStack, which the reader and the writer share.
// SPDX-License-Identifier: LGPL-3.0-only

/// The string an XmlStringRef points into. Null is a default-constructed XmlStringRef.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Src {
    #[default]
    Null,
    /// QXmlStreamReaderPrivate::textBuffer
    Text,
    /// QXmlStreamPrivateTagStack::tagStackStringStorage
    Tags,
    /// QXmlStreamReaderPrivate::unresolvedEntity
    Unresolved,
}

/// XmlStringRef (qxmlstream_p.h:34-114): a position and length in one of the owner's strings,
/// read when the view is taken, as Qt's QStringView over m_string->data() is.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct XRef {
    pub src: Src,
    pub pos: isize,
    pub len: isize,
}

impl XRef {
    pub fn new(src: Src, pos: isize, len: isize) -> XRef {
        XRef { src, pos, len }
    }
    pub fn is_null(&self) -> bool {
        self.src == Src::Null
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// A slice of buf for pos and len, empty where Qt would read outside the string (an assert in a
/// debug Qt).
pub(crate) fn slice(buf: &[u16], pos: isize, len: isize) -> &[u16] {
    if pos < 0 || len <= 0 {
        return &buf[0..0];
    }
    let start = (pos as usize).min(buf.len());
    let end = (pos as usize).saturating_add(len as usize).min(buf.len());
    &buf[start..end]
}

/// QStringView equality: content only, so a null view equals an empty one.
pub(crate) fn eq(a: Option<&[u16]>, b: Option<&[u16]>) -> bool {
    a.unwrap_or(&[]) == b.unwrap_or(&[])
}

pub(crate) fn eq_str(a: Option<&[u16]>, b: &str) -> bool {
    let a = a.unwrap_or(&[]);
    a.len() == b.len() && a.iter().zip(b.bytes()).all(|(&x, y)| x == y as u16)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NamespaceDeclaration {
    pub prefix: XRef,
    pub namespace_uri: XRef,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tag {
    pub name: XRef,
    pub qualified_name: XRef,
    pub namespace_declaration: NamespaceDeclaration,
    pub tag_stack_string_storage_size: usize,
    pub namespace_declarations_size: usize,
}

/// QXmlStreamPrivateTagStack (qxmlstream_p.h:175-227, constructor qxmlstream.cpp:965-975).
#[derive(Clone, Debug)]
pub(crate) struct TagStack {
    pub namespace_declarations: Vec<NamespaceDeclaration>,
    pub storage: Vec<u16>,
    pub storage_size: usize,
    pub initial_storage_size: usize,
    pub tags_done: bool,
    pub tag_stack: Vec<Tag>,
}

impl TagStack {
    pub fn new() -> TagStack {
        let mut t = TagStack {
            namespace_declarations: Vec::new(),
            storage: Vec::with_capacity(32),
            storage_size: 0,
            initial_storage_size: 0,
            tags_done: false,
            tag_stack: Vec::with_capacity(16),
        };
        let prefix = t.add_to_string_storage(&units("xml"));
        let namespace_uri = t.add_to_string_storage(&units("http://www.w3.org/XML/1998/namespace"));
        t.namespace_declarations.push(NamespaceDeclaration { prefix, namespace_uri });
        t.initial_storage_size = t.storage_size;
        t
    }

    pub fn view(&self, r: XRef) -> Option<&[u16]> {
        match r.src {
            Src::Null => None,
            Src::Tags => Some(slice(&self.storage, r.pos, r.len)),
            _ => unreachable!("a tag stack reference into another string"),
        }
    }

    /// addToStringStorage
    pub fn add_to_string_storage(&mut self, s: &[u16]) -> XRef {
        let pos = self.storage_size;
        if pos != self.storage.len() {
            self.storage.resize(pos, 0);
        }
        self.storage.extend_from_slice(s);
        let sz = self.storage.len() - pos;
        self.storage_size += sz;
        XRef::new(Src::Tags, pos as isize, sz as isize)
    }

    /// tagStack_pop. Qt reads past the stack when it is empty; this returns a default tag.
    pub fn tag_stack_pop(&mut self) -> Tag {
        let tag = self.tag_stack.pop().unwrap_or_default();
        self.storage_size = tag.tag_stack_string_storage_size;
        self.namespace_declarations.truncate(tag.namespace_declarations_size);
        self.tags_done = self.tag_stack.is_empty();
        tag
    }

    /// tagStack_push
    pub fn tag_stack_push(&mut self) -> &mut Tag {
        self.tag_stack.push(Tag {
            tag_stack_string_storage_size: self.storage_size,
            namespace_declarations_size: self.namespace_declarations.len(),
            ..Tag::default()
        });
        self.tag_stack.last_mut().unwrap()
    }
}

pub(crate) fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
