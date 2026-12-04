//! The QDomDocument the app's EPUB container code reads its XML files with
//! (QDomDocument::setContent(QIODevice *, ParseOptions), result ignored; docs/traces/epub.md 2.3,
//! epub-svg-toc.md 3.1), built over client/qtext's port of QXmlStreamReader as QDomParser does
//! (qtbase/src/xml/dom/qdomhelpers.cpp, Qt 6.10.3): the tree up to a reader error is kept,
//! whitespace-only text is dropped unless it is CDATA, an unresolved entity becomes an entity
//! reference node, and a non-space text outside the root ends the parse. With namespace
//! processing an element's and an attribute's name is the local part (createElementNS,
//! setAttributeNS), without it the qualified name. Only the queries the app makes are here.

use qtext::xml::{TokenType, XmlStreamReader};

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Document,
    Element { name: String, prefix: Option<String>, attributes: Vec<(String, String)> },
    Text(String),
    Cdata(String),
    Comment,
    Other,
}

#[derive(Debug, Clone)]
struct Node {
    kind: Kind,
    parent: usize,
    children: Vec<usize>,
}

/// A parsed document; nodes are indices, 0 the document node.
#[derive(Debug, Clone)]
pub struct Dom {
    nodes: Vec<Node>,
}

pub type NodeId = usize;

/// An element's name, prefix and attributes.
type ElementRef<'a> = (&'a str, &'a Option<String>, &'a [(String, String)]);

fn string(s: Option<&[u16]>) -> String {
    String::from_utf16_lossy(s.unwrap_or(&[]))
}

/// QChar::isSpace: \t to \r, space, U+0085, U+00A0 and the Unicode separators.
pub(crate) fn qt_is_space(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

fn split_qname(q: &str) -> (Option<String>, String) {
    match q.split_once(':') {
        Some((p, n)) => (Some(p.to_string()), n.to_string()),
        None => (None, q.to_string()),
    }
}

impl Dom {
    /// setContent with UseNamespaceProcessing when `namespaces` (the OPF), else options 0.
    pub fn parse(bytes: &[u8], namespaces: bool) -> Dom {
        let mut dom = Dom { nodes: vec![Node { kind: Kind::Document, parent: 0, children: Vec::new() }] };
        let mut r = XmlStreamReader::new(bytes);
        r.set_namespace_processing(namespaces);
        // parseProlog: up to the first token that is not the declaration, a DTD, a comment or a
        // processing instruction.
        loop {
            if r.at_end() {
                return dom;
            }
            r.read_next();
            if r.has_error() {
                return dom;
            }
            match r.token_type() {
                TokenType::StartDocument | TokenType::DTD | TokenType::ProcessingInstruction => {}
                TokenType::Comment => {
                    dom.append(0, Kind::Comment);
                }
                _ => break,
            }
        }
        // parseBody.
        let mut node = 0;
        while !r.at_end() && !r.has_error() {
            match r.token_type() {
                TokenType::StartElement => {
                    let qname = string(r.qualified_name());
                    let (prefix, local) = split_qname(&qname);
                    let name = if namespaces { local } else { qname };
                    let mut attributes: Vec<(String, String)> = Vec::new();
                    for a in r.attributes() {
                        let q = string(a.qualified_name.as_deref());
                        let key = if namespaces { split_qname(&q).1 } else { q };
                        let value = string(a.value.as_deref());
                        // setAttribute replaces a same-named one; setAttributeNS adds to a
                        // QMultiHash whose lookup returns the newest (approximated by keeping
                        // the last value under the key).
                        match attributes.iter_mut().find(|(k, _)| *k == key) {
                            Some(e) => e.1 = value,
                            None => attributes.push((key, value)),
                        }
                    }
                    let prefix = if namespaces { prefix } else { None };
                    node = dom.append(node, Kind::Element { name, prefix, attributes });
                }
                TokenType::EndElement => {
                    if node == 0 {
                        return dom;
                    }
                    node = dom.nodes[node].parent;
                }
                TokenType::Characters => {
                    let text = string(r.text());
                    let cdata = r.is_cdata();
                    if cdata || !(r.is_whitespace() || text.chars().all(qt_is_space)) {
                        if node == 0 {
                            return dom;
                        }
                        dom.append(node, if cdata { Kind::Cdata(text) } else { Kind::Text(text) });
                    }
                }
                TokenType::Comment => {
                    dom.append(node, Kind::Comment);
                }
                TokenType::ProcessingInstruction | TokenType::EntityReference => {
                    dom.append(node, Kind::Other);
                }
                _ => return dom,
            }
            r.read_next();
        }
        dom
    }

    fn append(&mut self, parent: usize, kind: Kind) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node { kind, parent, children: Vec::new() });
        self.nodes[parent].children.push(id);
        id
    }

    fn element(&self, n: NodeId) -> Option<ElementRef<'_>> {
        match &self.nodes[n].kind {
            Kind::Element { name, prefix, attributes } => Some((name, prefix, attributes)),
            _ => None,
        }
    }

    pub fn is_element(&self, n: NodeId) -> bool {
        self.element(n).is_some()
    }

    pub fn is_comment(&self, n: NodeId) -> bool {
        self.nodes[n].kind == Kind::Comment
    }

    /// documentElement().
    pub fn document_element(&self) -> Option<NodeId> {
        self.nodes[0].children.iter().copied().find(|&c| self.is_element(c))
    }

    /// tagName(): the local name with namespace processing, else the qualified name; empty
    /// for a node that is not an element (a null QDomElement).
    pub fn tag_name(&self, n: NodeId) -> &str {
        self.element(n).map_or("", |e| e.0)
    }

    /// prefix(): set only for an element made with namespace processing.
    pub fn prefix(&self, n: NodeId) -> Option<&str> {
        self.element(n).and_then(|e| e.1.as_deref())
    }

    /// attribute(name): None stands for the default null QString.
    pub fn attribute(&self, n: NodeId, name: &str) -> Option<&str> {
        self.element(n).and_then(|e| e.2.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()))
    }

    /// childNodes().
    pub fn children(&self, n: NodeId) -> &[NodeId] {
        &self.nodes[n].children
    }

    /// elementsByTagName(name) on `n`: its descendant elements with that tag name, in document
    /// order (QDomNodeListPrivate::forEachNode), `n` itself excluded.
    pub fn elements_by_tag_name(&self, n: NodeId, name: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.nodes[n].children.iter().rev().copied().collect();
        while let Some(c) = stack.pop() {
            if self.tag_name(c) == name && self.is_element(c) {
                out.push(c);
            }
            stack.extend(self.nodes[c].children.iter().rev());
        }
        out
    }

    /// firstChildElement(tagName): an empty name matches any element.
    pub fn first_child_element(&self, n: NodeId, name: &str) -> Option<NodeId> {
        self.nodes[n].children.iter().copied().find(|&c| self.is_element(c) && (name.is_empty() || self.tag_name(c) == name))
    }

    /// nextSiblingElement(tagName).
    pub fn next_sibling_element(&self, n: NodeId, name: &str) -> Option<NodeId> {
        if n == 0 {
            return None;
        }
        let sibs = &self.nodes[self.nodes[n].parent].children;
        let at = sibs.iter().position(|&s| s == n)?;
        sibs[at + 1..].iter().copied().find(|&c| self.is_element(c) && (name.is_empty() || self.tag_name(c) == name))
    }

    /// QDomElement::text(): the text and CDATA of every descendant, in order; never null for an
    /// element.
    pub fn text(&self, n: NodeId) -> String {
        let mut t = String::new();
        for &c in &self.nodes[n].children {
            match &self.nodes[c].kind {
                Kind::Text(s) | Kind::Cdata(s) => t.push_str(s),
                Kind::Element { .. } => t.push_str(&self.text(c)),
                _ => {}
            }
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_and_queries() {
        let d = Dom::parse(b"<?xml version=\"1.0\"?><!-- c --><package xmlns=\"x\" xmlns:dc=\"d\"><metadata><dc:title id=\"t\">A <b>B</b>\n</dc:title>\n  <meta name=\"n\" content=\"v\"/></metadata></package>", true);
        let root = d.document_element().unwrap();
        assert_eq!(d.tag_name(root), "package");
        let md = d.elements_by_tag_name(0, "metadata")[0];
        let kids: Vec<_> = d.children(md).to_vec();
        assert_eq!(kids.len(), 2, "whitespace-only text dropped");
        assert_eq!((d.tag_name(kids[0]), d.prefix(kids[0])), ("title", Some("dc")));
        // The "\n" after </b> is a text node of its own, whitespace only, so dropped.
        assert_eq!(d.text(kids[0]), "A B");
        assert_eq!(d.attribute(kids[1], "content"), Some("v"));
        assert_eq!(d.attribute(kids[1], "missing"), None);
    }

    #[test]
    fn partial_tree_on_error() {
        // An undeclared entity stops the parse; the items before it are kept.
        let d = Dom::parse(b"<package><manifest><item id=\"a\"/><item id=\"&nbsp;\"/><item id=\"c\"/></manifest></package>", true);
        let items = d.elements_by_tag_name(0, "item");
        assert_eq!(items.len(), 1);
        // Without namespace processing a prefixed tag keeps its prefix.
        let d = Dom::parse(b"<opf:package xmlns:opf=\"x\"><opf:item/></opf:package>", false);
        assert!(d.elements_by_tag_name(0, "item").is_empty());
        assert_eq!(d.elements_by_tag_name(0, "opf:item").len(), 1);
        let d = Dom::parse(b"<opf:package xmlns:opf=\"x\"><opf:item/></opf:package>", true);
        assert_eq!(d.elements_by_tag_name(0, "item").len(), 1);
    }
}
