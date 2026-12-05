//! Editing a page's root text the way the app's SceneTextItem actions do: the CRDT text's
//! node list (SceneTextItem +0x58, its list at +0x108), the paragraph format map (+0x228) and
//! the scene's tree clock (docs/traces/text-mode.md, root-text-edit.md). Each edit returns an
//! [`Action`] describing what it did, the hook the scene undo stack connects to.

use crate::crdt::{self, Entry};
use crate::lines::{self, Format, FormatEntry, Id, RootText, Str, TextItem, TextValue};

/// One node of the CRDT text list, in text order: a string (format code 0), a marker (codes 1
/// to 7, one ID and no character), an inline object (-1, one U+FFFC), or a deleted run.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: Id,
    pub left: Id,
    pub right: Id,
    /// IDs the node spans: its string's UTF-16 length, 1 for a marker or object, the deleted
    /// length for a deleted run.
    pub len: u64,
    pub deleted: bool,
    pub code: i32,
    /// The live string's UTF-16 units (code 0), or the one U+FFFC of an object.
    pub units: Vec<u16>,
    /// The value as read, written back unchanged while the node keeps its whole run (a
    /// marker's string, an object's image key, the string's own encoding byte).
    orig: Option<TextValue>,
    tag: u64,
}

const NONE: Id = Id { author: 0, counter: 0 };

impl Node {
    fn last(&self) -> Id {
        Id { author: self.id.author, counter: self.id.counter + self.len - 1 }
    }

    /// Live characters the node holds.
    pub fn live(&self) -> usize {
        if self.deleted { 0 } else { self.units.len() }
    }

    fn value(&self) -> Option<TextValue> {
        if self.deleted {
            return None;
        }
        if let Some(v) = &self.orig {
            return Some(v.clone());
        }
        let text = if self.code == 0 { String::from_utf16_lossy(&self.units) } else { String::new() };
        Some(TextValue { text: Str { encoding: 1, bytes: text.into_bytes() }, format: (self.code != 0).then_some(self.code as u32), extra: Vec::new() })
    }
}

/// A page's root text open for editing.
#[derive(Clone, Debug)]
pub struct Editor {
    pub nodes: Vec<Node>,
    /// The format map in its list order, and its bucket count (an MSVC unordered_map,
    /// text.rs format_map_order).
    pub formats: Vec<FormatEntry>,
    buckets: usize,
    /// The scene's tree clock: the local author index and the last counter handed out
    /// (page-edits-open.md C, FUN_1408e4400 / FUN_1408e43e0).
    pub clock: Id,
    /// The rest of the RootText block, kept as read; None while the page has no root text.
    base: Option<RootText>,
    /// The page the text belongs to, for writing it back.
    page: Option<Page>,
}

/// The page around the root text.
#[derive(Clone, Debug)]
struct Page {
    file: lines::File,
    /// The scene's layout mode (scene +0x330, preferredLayout's value), for a new root text's
    /// width.
    mode: i32,
    /// PageStats loads as the scene holds it: the writer writes it plus one (lines-format.md,
    /// PageStats), so a file this view wrote (held) holds the value plus one already.
    loads: u32,
}

impl Editor {
    /// Opens `rt` with the scene clock `clock` (author index and the last counter used).
    pub fn from_root(rt: &RootText, uuid: &dyn Fn(u16) -> [u8; 16], clock: Id) -> Editor {
        let items: Vec<&TextItem> = rt.text.as_ref().and_then(|t| t.items.as_ref()).map(|i| i.items.iter().collect()).unwrap_or_default();
        let units_of = |it: &TextItem| -> Vec<u16> { it.value.as_ref().map(|v| v.text.text().encode_utf16().collect()).unwrap_or_default() };
        let code = |it: &TextItem| it.value.as_ref().and_then(|v| v.format).unwrap_or(0) as i32;
        let mut entries = Vec::new();
        let mut idx = Vec::new();
        for (i, it) in items.iter().enumerate() {
            let Some(id) = it.id else { continue };
            let del = u64::from(it.deleted_length.unwrap_or(0));
            let len = if del > 0 { del } else if code(it) == 0 { units_of(it).len() as u64 } else { 1 };
            if len == 0 {
                // FUN_140a79840 skips an item with no value and no deleted length.
                continue;
            }
            idx.push(i);
            entries.push(Entry { id, left: it.left.unwrap_or_default(), right: it.right.unwrap_or_default(), len, deleted: del > 0 });
        }
        // As text.rs Doc::from_root: ascending files integrate, others keep file order.
        let ascending = entries.windows(2).all(|w| !crdt::less_sort(w[1].id, w[0].id, uuid));
        let segs = if ascending {
            crdt::integrate_all(&entries, uuid)
        } else {
            entries.iter().enumerate().map(|(i, e)| crdt::Seg { entry: i, off: 0, len: e.len }).collect()
        };
        let mut nodes = Vec::new();
        for s in segs {
            let e = entries[s.entry];
            let it = items[idx[s.entry]];
            let c = code(it);
            let whole = s.off == 0 && s.len == e.len;
            let units = match (e.deleted, c) {
                (true, _) => Vec::new(),
                (false, 0) => units_of(it)[s.off as usize..(s.off + s.len) as usize].to_vec(),
                (false, -1) => vec![0xfffc],
                _ => Vec::new(),
            };
            let id = Id { author: e.id.author, counter: e.id.counter + s.off };
            // A split's second part has the split point as its left (crdt-sequence.md 9).
            let left = if s.off == 0 { e.left } else { Id { author: e.id.author, counter: id.counter - 1 } };
            nodes.push(Node { id, left, right: e.right, len: s.len, deleted: e.deleted, code: c, units, orig: if whole { it.value.clone() } else { None }, tag: it.tag });
        }
        let mut formats = Vec::new();
        let mut buckets = 8usize;
        let fmts = rt.text.as_ref().and_then(|t| t.formats.as_ref()).map(|f| f.entries.as_slice()).unwrap_or_default();
        for e in fmts {
            // try_emplace: a key's first entry stays.
            if formats.iter().any(|f: &FormatEntry| f.char_id == e.char_id) {
                continue;
            }
            crate::content::msvc_insert(&mut formats, &mut buckets, e.clone(), key_hash);
        }
        let mut base = rt.clone();
        if let Some(t) = base.text.as_mut() {
            if let Some(i) = t.items.as_mut() {
                i.items.clear();
            }
            if let Some(f) = t.formats.as_mut() {
                f.entries.clear();
            }
        }
        Editor { nodes, formats, buckets, clock, base: Some(base), page: None }
    }

    /// The RootText the writer (FUN_14091ff90) emits: the nodes in list order, the format map
    /// in its list order.
    pub fn to_root(&self) -> RootText {
        let mut rt = self.base.clone().unwrap_or_else(|| empty_root(width_for_mode(1)));
        let text = rt.text.get_or_insert_with(|| lines::Text { items: None, formats: None, extra: Vec::new() });
        let items = text.items.get_or_insert_with(|| lines::TextItems { items: Vec::new(), inner_extra: Vec::new(), extra: Vec::new() });
        items.items = self
            .nodes
            .iter()
            .map(|n| TextItem {
                tag: n.tag,
                id: Some(n.id),
                left: Some(n.left),
                right: Some(n.right),
                deleted_length: Some(if n.deleted { n.len as u32 } else { 0 }),
                value: n.value(),
                extra: Vec::new(),
            })
            .collect();
        let formats = text.formats.get_or_insert_with(|| lines::Formats { entries: Vec::new(), inner_extra: Vec::new(), extra: Vec::new() });
        formats.entries = self.formats.clone();
        rt
    }

    /// The live text in UTF-16 units.
    pub fn units(&self) -> Vec<u16> {
        self.nodes.iter().filter(|n| !n.deleted).flat_map(|n| n.units.iter().copied()).collect()
    }

    /// The live length (characterCount - 1).
    pub fn len(&self) -> usize {
        self.nodes.iter().map(Node::live).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// FUN_1408e43e0: one tick of the tree clock.
    fn tick(&mut self) -> Id {
        self.clock.counter += 1;
        self.clock
    }

    /// FUN_1408e4400: `n` consecutive IDs.
    fn take(&mut self, n: u64) -> (Id, Id) {
        let first = Id { author: self.clock.author, counter: self.clock.counter + 1 };
        self.clock.counter += n;
        (first, self.clock)
    }
}

/// The format map's hash: FNV-1a over `author << 48 | counter`, little endian.
fn key_hash(e: &FormatEntry) -> u64 {
    crate::content::fnv1a(&((u64::from(e.char_id.author) << 48) | e.char_id.counter).to_le_bytes())
}


/// FUN_1408a55f0's width for the scene's layout mode (+0x330): 0 gives 740, 2 gives 1152,
/// anything else 1872 x 0.5.
pub fn width_for_mode(mode: i32) -> f64 {
    crate::hwc::apply::width_for_mode(mode)
}

/// The root text FUN_1408a55f0 creates: block id 0:0, position (-w / 2, 234), width w, and the
/// width LWW stamped 0:2 (root-text-edit.md 3). No IDs taken.
fn empty_root(width: f64) -> RootText {
    RootText {
        id: Some(NONE),
        text: Some(lines::Text {
            items: Some(lines::TextItems { items: Vec::new(), inner_extra: Vec::new(), extra: Vec::new() }),
            formats: Some(lines::Formats { entries: Vec::new(), inner_extra: Vec::new(), extra: Vec::new() }),
            extra: Vec::new(),
        }),
        pos: Some(lines::Sub { v: [-width / 2.0, 234.0], extra: Vec::new() }),
        width: Some(width as f32),
        field5: Some(lines::Field5 { value: Some(lines::Lww { timestamp: Some(Id { author: 0, counter: 2 }), value: Some(width as f32), extra: Vec::new() }), extra: Vec::new() }),
        extra: Vec::new(),
    }
}

/// The scene's author table after a load (FUN_140a973a0, then setAuthor's getOrAdd
/// FUN_140a96510): the file's authors numbered 1..n in ascending file-index order, ours the
/// index of our UUID or n + 1. A file whose indexes are not already 1..n would be renumbered on
/// write; rmclient does not rewrite every ID, so it refuses to edit such a page.
fn our_author(f: &lines::File, author: &[u8; 16]) -> anyhow::Result<u16> {
    let mut idx: Vec<(u16, [u8; 16])> = f.authors().map(|a| (a.index, a.uuid)).filter(|a| a.0 != 0).collect();
    idx.sort();
    anyhow::ensure!(idx.iter().enumerate().all(|(i, a)| a.0 as usize == i + 1), "author indexes {:?} are not 1..n: the app renumbers them", idx.iter().map(|a| a.0).collect::<Vec<_>>());
    Ok(idx.iter().find(|a| a.1 == *author).map_or(idx.len() as u16 + 1, |a| a.0))
}

/// The tree clock's counter after the reader (docs/traces/text-mode.md A.1): the reset value 10
/// raised to every tree move ID, every node's ID and LWW timestamps, every scene item's last ID
/// and every root text item's last ID (deleted runs included). Not SceneInfo, the format map or
/// the root text width. For a scene this view holds (`held`, made by doAddPage or a
/// conversion, never read back), the clock is every tick it took, so SceneInfo and format
/// timestamps count too (preferredLayout's 0:14 on a fresh page).
fn clock_counter(f: &lines::File, held: bool) -> u64 {
    use lines::BlockBody as B;
    let mut c = 10u64;
    let mut up = |x: Option<Id>| {
        if let Some(x) = x {
            c = c.max(x.counter);
        }
    };
    for b in &f.blocks {
        match &b.body {
            B::TreeMove(m) => up(m.tree_id),
            B::TreeNode(n) => {
                up(n.id);
                up(n.label.as_ref().and_then(|l| l.timestamp));
                up(n.visible.as_ref().and_then(|l| l.timestamp));
                up(n.anchor_id.as_ref().and_then(|l| l.timestamp));
                up(n.anchor_type.as_ref().and_then(|l| l.timestamp));
                up(n.anchor_threshold.as_ref().and_then(|l| l.timestamp));
                up(n.anchor_origin_x.as_ref().and_then(|l| l.timestamp));
            }
            B::Item(i) => {
                if let Some(id) = i.id {
                    let n = u64::from(i.deleted_length.unwrap_or(0)).max(1);
                    up(Some(Id { author: id.author, counter: id.counter + n - 1 }));
                }
            }
            B::RootText(rt) => {
                for it in rt.text.as_ref().and_then(|t| t.items.as_ref()).map(|i| i.items.as_slice()).unwrap_or_default() {
                    let Some(id) = it.id else { continue };
                    let del = u64::from(it.deleted_length.unwrap_or(0));
                    let code = it.value.as_ref().and_then(|v| v.format).unwrap_or(0);
                    let len = if del > 0 { del } else if code == 0 { it.value.as_ref().map_or(0, |v| v.text.text().encode_utf16().count() as u64) } else { 1 };
                    up(Some(Id { author: id.author, counter: id.counter + len.max(1) - 1 }));
                }
                if held {
                    for e in rt.text.as_ref().and_then(|t| t.formats.as_ref()).map(|f| f.entries.as_slice()).unwrap_or_default() {
                        up(e.timestamp);
                    }
                }
            }
            B::SceneInfo(si) if held => {
                up(si.current_layer.as_ref().and_then(|l| l.timestamp));
                up(si.background_visible.as_ref().and_then(|l| l.timestamp));
                up(si.root_document_visible.as_ref().and_then(|l| l.timestamp));
                up(si.extended_content_rect.as_ref().and_then(|l| l.timestamp));
                up(si.lww_paper_size_f.as_ref().and_then(|l| l.timestamp));
                up(si.preferred_layout.as_ref().and_then(|l| l.timestamp));
            }
            _ => {}
        }
    }
    c
}

impl Editor {
    /// Opens a page's scene for text editing: `bytes` is its `.rm` (None: no file yet, which
    /// loads as the blank scene at layout mode 1), `held` whether the bytes are a scene this
    /// view holds unstored rather than a file read from disk.
    pub fn open_page(bytes: Option<&[u8]>, held: bool, author: &[u8; 16]) -> anyhow::Result<Editor> {
        let (bytes, held) = match bytes {
            Some(b) => (b.to_vec(), held),
            None => (crate::pageedit::blank_page_layout(author, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1), true),
        };
        anyhow::ensure!(crate::lines_legacy::legacy_version(&bytes).is_none(), "a legacy page is migrated by the store, not edited here");
        let file = lines::File::read(&bytes)?;
        let me = our_author(&file, author)?;
        let clock = Id { author: me, counter: clock_counter(&file, held) };
        let uuids: std::collections::HashMap<u16, [u8; 16]> = file.authors().map(|a| (a.index, a.uuid)).collect();
        let uuid = |a: u16| uuids.get(&a).copied().unwrap_or([0; 16]);
        let rt = file.blocks.iter().find_map(|b| match &b.body {
            lines::BlockBody::RootText(t) => Some(t.clone()),
            _ => None,
        });
        let mode = file
            .blocks
            .iter()
            .find_map(|b| match &b.body {
                lines::BlockBody::SceneInfo(si) => si.preferred_layout.as_ref().and_then(|l| l.value.as_ref()).map(|v| v.v.0 as i32),
                _ => None,
            })
            .unwrap_or(1);
        let stats = file.blocks.iter().find_map(|b| match &b.body {
            lines::BlockBody::PageStats(p) => p.fields[0],
            _ => None,
        });
        let loads = match stats {
            Some(n) if held => n.saturating_sub(1),
            Some(n) => n,
            None => 0,
        };
        let mut ed = match &rt {
            Some(rt) => Editor::from_root(rt, &uuid, clock),
            None => Editor { nodes: Vec::new(), formats: Vec::new(), buckets: 8, clock, base: None, page: None },
        };
        // Our UUID joins the table at its new index (getOrAdd) when the file lacks it.
        let mut file = file;
        if !file.authors().any(|a| a.uuid == *author) {
            for b in &mut file.blocks {
                if let lines::BlockBody::Authors(t) = &mut b.body {
                    t.entries.push(lines::Author { tag: 0x0c, uuid: *author, index: me, extra: Vec::new() });
                }
            }
        }
        ed.page = Some(Page { file, mode, loads });
        Ok(ed)
    }

    /// Whether the page has a root text (hasRootDocument).
    pub fn has_root(&self) -> bool {
        self.base.is_some()
    }

    /// The page's `.rm` with this text written in: RootText right after the SceneTreeMove
    /// blocks (FUN_140a094e0), and PageStats refreshed as FUN_1408a9050 does before a write
    /// (textChars = characterCount, textLines = the laid-out line count) with loads + 1.
    pub fn write_page(&self) -> anyhow::Result<Vec<u8>> {
        let page = self.page.as_ref().ok_or_else(|| anyhow::anyhow!("no page"))?;
        let mut f = page.file.clone();
        if self.has_root() {
            let rt = self.to_root();
            let body = lines::BlockBody::RootText(rt);
            match f.blocks.iter().position(|b| b.tag == lines::tag::ROOT_TEXT) {
                Some(i) => f.blocks[i].body = body,
                None => {
                    let at = f.blocks.iter().rposition(|b| b.tag == lines::tag::SCENE_TREE_MOVE).map_or(f.blocks.len(), |i| i + 1);
                    f.blocks.insert(at, lines::Block { tag: lines::tag::ROOT_TEXT, version: 1, min_version: 1, extra_header: Vec::new(), body });
                }
            }
        }
        let (chars, lines_n) = if self.has_root() {
            let d = self.doc();
            let n = match d.layout() {
                Some(l) => l.line_count() as u32,
                None => {
                    log::warn!("no app fonts: textLines counted as one per paragraph");
                    d.paragraph_count() as u32
                }
            };
            (Some(d.char_count() as u32 + 1), Some(n))
        } else {
            (None, None)
        };
        for b in &mut f.blocks {
            if let lines::BlockBody::PageStats(ps) = &mut b.body {
                ps.fields[0] = Some(page.loads + 1);
                if chars.is_some() {
                    ps.fields[2] = chars;
                    ps.fields[3] = lines_n;
                }
            }
        }
        Ok(f.write())
    }

    /// The text laid out for drawing and cursor positions (text.rs).
    pub fn doc(&self) -> crate::text::Doc {
        let rt = self.to_root();
        let uuids: std::collections::HashMap<u16, [u8; 16]> = self.page.as_ref().map(|p| p.file.authors().map(|a| (a.index, a.uuid)).collect()).unwrap_or_default();
        crate::text::Doc::from_root(&rt, &|a| uuids.get(&a).copied().unwrap_or([0; 16]))
    }
}


/// scene::ParagraphStyle as stored: a kind and its props (document-open.md 9). Kind 1 is the
/// plain style an absent key reads as (old code 0), kind 2 a text style (props byte 0 the
/// level, bits 8-11 an indent), kind 3 a list (indent | listKind << 4 | state << 8), kind 4
/// an image block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParagraphStyle {
    pub kind: u8,
    pub props: u32,
}

impl ParagraphStyle {
    /// FUN_1408b4ee0's styles for the menu's button types (docs/traces/text-mode.md B).
    pub const TITLE: ParagraphStyle = ParagraphStyle { kind: 2, props: 1 };
    pub const SUBHEADING2: ParagraphStyle = ParagraphStyle { kind: 2, props: 2 };
    pub const SUBHEADING: ParagraphStyle = ParagraphStyle { kind: 2, props: 3 };
    pub const PARAGRAPH: ParagraphStyle = ParagraphStyle { kind: 2, props: 0 };
    pub const BULLET: ParagraphStyle = ParagraphStyle { kind: 3, props: 0x000 };
    pub const CHECKBOX: ParagraphStyle = ParagraphStyle { kind: 3, props: 0x010 };
    pub const NUMBERED: ParagraphStyle = ParagraphStyle { kind: 3, props: 0x020 };
    /// An absent key (FUN_140ab1580): kind 1, old code 0.
    pub const PLAIN: ParagraphStyle = ParagraphStyle { kind: 1, props: 0 };

    /// FUN_140a92600: an old code's style.
    pub fn from_old(code: u8) -> ParagraphStyle {
        match code {
            1 => Self::PARAGRAPH,
            2 => Self::TITLE,
            3 => Self::SUBHEADING2,
            4..=11 => {
                let c = u32::from(code);
                let (kind, indent) = match code {
                    4 | 5 => (0, c - 4),
                    6..=9 => (1, u32::from(code >= 8)),
                    _ => (2, c - 10),
                };
                let state = u32::from(code == 7 || code == 9);
                ParagraphStyle { kind: 3, props: indent | kind << 4 | state << 8 }
            }
            12 => ParagraphStyle { kind: 4, props: 0 },
            _ => Self::PLAIN,
        }
    }

    /// The reader (FUN_140917460): field 2 zero means the old code in field 1.
    pub fn of(f: &Format) -> ParagraphStyle {
        match f.field2.unwrap_or(0) {
            0 => Self::from_old(f.style.unwrap_or(0)),
            kind => ParagraphStyle { kind, props: f.field3.unwrap_or(0) },
        }
    }

    fn is_list(self) -> bool {
        self.kind == 3
    }
    fn list_kind(self) -> u32 {
        (self.props >> 4) & 0xf
    }
    fn indent(self) -> u32 {
        self.props & 0xf
    }
    fn state(self) -> u32 {
        (self.props >> 8) & 7
    }

    /// FUN_140a93100: the old code the writer puts in field 1.
    fn old_code(self) -> u8 {
        match self.kind {
            2 => match self.props & 0xff {
                0 => 1,
                1 => 2,
                _ => 3,
            },
            3 => {
                let checked = self.state() == 1 || self.state() == 3;
                let ind = self.indent() > 0;
                match self.list_kind() {
                    1 => 6 + u8::from(checked) + 2 * u8::from(ind),
                    2 => 10 + u8::from(ind),
                    _ => 4 + u8::from(ind),
                }
            }
            4 => 12,
            _ => 0,
        }
    }

    /// The value the writer FUN_1409103b0 emits: field 1 the old code, fields 2 and 3 only when
    /// FUN_140a92b30 says the old code cannot carry the style (a list with indent != 0 or
    /// state > 1, a text style of level 3 or more). FUN_140a92b30 tests only the level byte of
    /// a text style, so a text style's indent (props bits 8-11) is not written when its level
    /// is below 3: the app drops it on save (observed, _global.c:1804578).
    pub fn format(self) -> Format {
        let fits = match self.kind {
            3 => self.indent() == 0 && self.state() <= 1,
            2 => (self.props & 0xff) < 3,
            _ => true,
        };
        Format { style: Some(self.old_code()), field2: (!fits).then_some(self.kind), field3: (!fits).then_some(self.props), extra: Vec::new() }
    }

    /// matchesButtonStyle (FUN_1408b6000): list buttons match their list kind at any indent or
    /// state; text buttons the level; Paragraph also the plain style.
    pub fn matches_button(self, button: ParagraphStyle) -> bool {
        match (self.kind, button.kind) {
            (3, 3) => self.list_kind() == button.list_kind(),
            (2, 2) => self.props & 0xff == button.props & 0xff,
            (1, 2) => button.props & 0xff == 0,
            _ => false,
        }
    }

    /// FUN_1408b5690: both lists of the same list kind.
    fn same_list(self, other: ParagraphStyle) -> bool {
        self.is_list() && other.is_list() && self.list_kind() == other.list_kind()
    }

    /// FUN_1408b5870: the indent cycles 0, 1, 2, 0; kind and state stay.
    fn next_indent(self) -> ParagraphStyle {
        let i = ((self.indent() + 1) % 3).min(2);
        ParagraphStyle { kind: 3, props: (self.props & !0xf) | i }
    }
}

/// CharacterStyle (QML TextFormatting.TextStyle): Bold 1, Italic 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharStyle {
    Bold,
    Italic,
}

impl CharStyle {
    /// The start and end marker codes (FUN_140941990 then root-text.md 2.2).
    fn codes(self) -> (i32, i32) {
        match self {
            CharStyle::Bold => (1, 2),
            CharStyle::Italic => (3, 4),
        }
    }
}

/// What one pushed text action did, the hook for the scene's undo stack (feat/selection):
/// one value per action the app pushes through FUN_1408f3c70. Undo and redo are themselves
/// CRDT edits (redo re-inserts with new IDs, root-text-edit.md 4.1); their writes
/// (FUN_140a4aed0, FUN_140a4b020 and the range action's undo) are not traced, so nothing here
/// replays them yet.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// SceneTextInsertAction: `text` at `pos`, IDs first..=last.
    Insert { pos: usize, first: Id, last: Id, text: String },
    /// A remove: the live units [pos, pos + len) deleted, their IDs.
    Remove { pos: usize, ids: Vec<Id>, text: String },
    /// SceneTextParagraphFormatAction (or the batch one): per paragraph key, the old and new
    /// style and the tick it took.
    Paragraph { changes: Vec<(Id, ParagraphStyle, ParagraphStyle, Id)> },
    /// SceneTextRangeFormatAction: the markers it inserted (add) or deleted (remove).
    Format { pos: usize, len: usize, style: CharStyle, add: bool, markers: Vec<Id> },
    /// Several actions pushed for one user step (typing's insert then its range format).
    Group(Vec<Action>),
}

/// FormatState counts (b, i, a), root-text.md 2.2.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct State([i32; 3]);

impl State {
    fn apply(&mut self, code: i32, sign: i32) {
        if (1..=6).contains(&code) {
            let k = ((code - 1) / 2) as usize;
            self.0[k] += if code % 2 == 1 { sign } else { -sign };
        }
    }
    fn on(self) -> (bool, bool) {
        (self.0[0] > 0, self.0[1] > 0)
    }
}

impl Editor {
    fn is_marker(n: &Node) -> bool {
        n.code != 0 && n.code != -1
    }

    /// FUN_140aa5cb0: the character node holding `pos` and the offset in it, with the
    /// FormatState of every marker before it; `pos` = the length gives the list end
    /// (nodes.len()) with every marker applied.
    fn locate(&self, pos: usize) -> (usize, usize, State) {
        let mut st = State::default();
        let mut acc = 0;
        for (i, n) in self.nodes.iter().enumerate() {
            if n.deleted {
                continue;
            }
            if Self::is_marker(n) {
                st.apply(n.code, 1);
                continue;
            }
            let l = n.units.len();
            if pos < acc + l {
                return (i, pos - acc, st);
            }
            acc += l;
        }
        (self.nodes.len(), 0, st)
    }

    /// FUN_14093fd50 / FUN_140940520: splits node `i` at offset `off`; the tail is a new node
    /// right after it, id = head + off, left = the head's last ID, right = the original right.
    fn split(&mut self, i: usize, off: usize) {
        let n = &mut self.nodes[i];
        let tail_units = if n.deleted { Vec::new() } else { n.units.split_off(off) };
        let tail = Node {
            id: Id { author: n.id.author, counter: n.id.counter + off as u64 },
            left: Id { author: n.id.author, counter: n.id.counter + off as u64 - 1 },
            right: n.right,
            len: n.len - off as u64,
            deleted: n.deleted,
            code: n.code,
            units: tail_units,
            orig: None,
            tag: n.tag,
        };
        n.len = off as u64;
        n.orig = None;
        self.nodes.insert(i + 1, tail);
    }

    /// FUN_140aae250: links a node before index `at` (splitting node `at` at `off` first);
    /// left = the last ID of the node before, right = the node's ID (0:0 at the end). A plain
    /// string concatenates onto the node before when FUN_14092e6d0 allows it. Returns where the
    /// node now is.
    fn link(&mut self, mut at: usize, off: usize, mut node: Node) -> usize {
        if off > 0 {
            self.split(at, off);
            at += 1;
        }
        node.left = if at > 0 { self.nodes[at - 1].last() } else { NONE };
        node.right = self.nodes.get(at).map_or(NONE, |n| n.id);
        if at > 0 && node.code == 0 && !node.deleted {
            let p = &mut self.nodes[at - 1];
            if !p.deleted && p.code == 0 && !p.units.is_empty() && p.id.author == node.id.author && p.last().counter + 1 == node.id.counter && p.right == node.right {
                p.units.extend(&node.units);
                p.len += node.len;
                p.orig = None;
                return at - 1;
            }
        }
        self.nodes.insert(at, node);
        at
    }

    /// FUN_140aa5a30: where text with the FormatState `want` goes at `pos`. When the state
    /// there differs and `pos` starts a node, walk back over the markers and deleted runs before
    /// it, undoing each marker, and insert before the first marker whose undo gives `want`.
    fn insert_spot(&self, pos: usize, want: (bool, bool)) -> (usize, usize) {
        let (i, off, st) = self.locate(pos);
        if st.on() == want || off != 0 {
            return (i, off);
        }
        let mut s = st;
        let mut j = i;
        while j > 0 {
            let n = &self.nodes[j - 1];
            if !(n.deleted || Self::is_marker(n)) {
                break;
            }
            if !n.deleted {
                s.apply(n.code, -1);
                if s.on() == want {
                    return (j - 1, 0);
                }
            }
            j -= 1;
        }
        (i, off)
    }

    /// The FormatState at the cursor as textStyles reads it (FUN_140930600): QTextCursor's
    /// charFormat, the character before `pos`, or the one after at the start of a non-empty
    /// paragraph.
    pub fn format_at(&self, pos: usize) -> (bool, bool) {
        let d = self.doc();
        let (_, start, end) = d.block_at(pos);
        let i = if pos == start && end > start { pos } else { pos.saturating_sub(1) };
        if pos == 0 && end == 0 {
            return (false, false);
        }
        d.fmt(i).unwrap_or((false, false))
    }

    /// FUN_1409412e0's "fully": the styles every non-separator character of [a, b) has.
    pub fn range_format(&self, a: usize, b: usize) -> (bool, bool) {
        let d = self.doc();
        let units = self.units();
        let (mut bold, mut italic, mut any) = (true, true, false);
        for i in a..b.min(units.len()) {
            if units[i] == u16::from(b'\n') {
                continue;
            }
            any = true;
            let (x, y) = d.fmt(i).unwrap_or((false, false));
            bold &= x;
            italic &= y;
        }
        if any { (bold, italic) } else { (false, false) }
    }

    /// The style of the paragraph holding `pos` (FUN_14093a330: its block's style).
    pub fn paragraph_style_at(&self, pos: usize) -> ParagraphStyle {
        let key = self.para_key(pos);
        self.style_of(key)
    }

    fn style_of(&self, key: Id) -> ParagraphStyle {
        self.formats.iter().find(|f| f.char_id == key).and_then(|f| f.format.as_ref()).map_or(ParagraphStyle::PLAIN, ParagraphStyle::of)
    }

    /// FUN_140aacb80: the paragraph key at `pos`, the ID of the "\n" before it, 0:0 in the
    /// first paragraph.
    fn para_key(&self, pos: usize) -> Id {
        let mut acc = 0;
        let mut key = NONE;
        for n in &self.nodes {
            if n.deleted || n.code != 0 {
                if !n.deleted && n.code == -1 {
                    acc += 1;
                }
                continue;
            }
            for (k, &u) in n.units.iter().enumerate() {
                if acc + k >= pos {
                    return key;
                }
                if u == u16::from(b'\n') {
                    key = Id { author: n.id.author, counter: n.id.counter + k as u64 };
                }
            }
            acc += n.units.len();
        }
        key
    }

    /// The start positions of the paragraphs from the one holding `a` to the one holding `b`
    /// (FUN_1409327f0).
    fn paragraph_starts(&self, a: usize, b: usize) -> Vec<usize> {
        let units = self.units();
        let mut out = Vec::new();
        let mut start = units[..a.min(units.len())].iter().rposition(|&u| u == u16::from(b'\n')).map_or(0, |i| i + 1);
        loop {
            out.push(start);
            match units[start..].iter().position(|&u| u == u16::from(b'\n')) {
                Some(k) if start + k + 1 <= b => start = start + k + 1,
                _ => break,
            }
        }
        out
    }

    /// FUN_140a442c0 for one change: one tick always; FUN_140ab0910 writes the entry unless
    /// it is already set, or the new style is the default and the key reads as plain (code 0).
    fn set_style(&mut self, key: Id, new: ParagraphStyle) -> (ParagraphStyle, Id) {
        let ts = self.tick();
        let cur = self.style_of(key);
        let absent_plain = cur.old_code() == 0;
        if cur != new && !(new == ParagraphStyle::PARAGRAPH && absent_plain) {
            let e = FormatEntry { char_id: key, timestamp: Some(ts), format: Some(new.format()) };
            match self.formats.iter_mut().find(|f| f.char_id == key) {
                Some(f) => *f = e,
                None => crate::content::msvc_insert(&mut self.formats, &mut self.buckets, e, key_hash),
            }
        }
        (cur, ts)
    }

    /// SceneTextParagraphFormatAction over the paragraphs [a, b] touches: init keeps the
    /// paragraphs whose style differs (with IndentHandling 0, a list over a list keeps the old
    /// indent), redo ticks and writes each. None when nothing differs (init fails).
    fn paragraph_action(&mut self, a: usize, b: usize, style: ParagraphStyle, keep_indent: bool) -> Option<Action> {
        self.paragraph_action_with(a, b, |old| {
            let mut new = style;
            if keep_indent && old.is_list() && new.is_list() {
                new.props = (new.props & !0xf) | old.indent();
            }
            new
        })
    }

    /// The paragraph action with each paragraph's new style computed from its own old one.
    fn paragraph_action_with(&mut self, a: usize, b: usize, f: impl Fn(ParagraphStyle) -> ParagraphStyle) -> Option<Action> {
        let mut changes = Vec::new();
        for p in self.paragraph_starts(a, b) {
            let key = self.para_key(p);
            let old = self.style_of(key);
            let new = f(old);
            if old != new {
                changes.push((key, new));
            }
        }
        if changes.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for (key, new) in changes {
            let (old, ts) = self.set_style(key, new);
            out.push((key, old, new, ts));
        }
        Some(Action::Paragraph { changes: out })
    }

    /// cycleParagraphStyle (FUN_14043ca20): on a list of the same list kind the indent cycles
    /// (IndentHandling 1), otherwise the style is set (IndentHandling 0). Without a selection
    /// nothing happens when the cursor's paragraph already has it.
    pub fn cycle_paragraph_style(&mut self, a: usize, b: usize, cursor: usize, button: ParagraphStyle) -> Option<Action> {
        let cur = self.paragraph_style_at(cursor.min(self.len()));
        let (style, keep) = if cur.same_list(button) { (cur.next_indent(), false) } else { (button, true) };
        if a == b && cur == style {
            return None;
        }
        self.paragraph_action(a, b, style, keep)
    }

    /// createRootDocument(Title) (FUN_1404341d0) when the page has none: the root text
    /// FUN_1408a55f0 makes, then the Title paragraph action run directly (not pushed): one
    /// tick and map[0:0] = Title. Returns whether it created one.
    pub fn ensure_root(&mut self) -> bool {
        if self.has_root() {
            return false;
        }
        let mode = self.page.as_ref().map_or(1, |p| p.mode);
        self.base = Some(empty_root(width_for_mode(mode)));
        self.set_style(NONE, ParagraphStyle::TITLE);
        true
    }

    /// focusRootDocument with no point: the cursor stays when it is already in the text,
    /// else FUN_1409311c0 puts it at the hit test two line pitches below the content, which
    /// for the text alone is its end (APPROX: the placeholder lines for ink below the text are
    /// not built).
    pub fn focus_position(&self) -> usize {
        self.len()
    }

    /// Typing (FUN_140952940): one SceneTextInsertAction with the FormatState `want`, placed by
    /// FUN_140aa5a30, then (FUN_14094b280) a range format per style the inserted text does not
    /// have, add when wanted.
    pub fn insert(&mut self, pos: usize, text: &str, want: (bool, bool)) -> Option<Action> {
        let s = crate::hwc::apply::normalise(text);
        let units: Vec<u16> = s.encode_utf16().collect();
        if units.is_empty() || pos > self.len() {
            return None;
        }
        let (at, off) = self.insert_spot(pos, want);
        let (first, last) = self.take(units.len() as u64);
        let node = Node { id: first, left: NONE, right: NONE, len: units.len() as u64, deleted: false, code: 0, units, orig: None, tag: 0x0c };
        self.link(at, off, node);
        let ins = Action::Insert { pos, first, last, text: s.clone() };
        let n = s.encode_utf16().count();
        let d = self.doc();
        let have = (0..n).fold((true, true), |acc, k| {
            let f = d.fmt(pos + k).unwrap_or((false, false));
            (acc.0 && f.0, acc.1 && f.1)
        });
        let have_any = (0..n).fold((false, false), |acc, k| {
            let f = d.fmt(pos + k).unwrap_or((false, false));
            (acc.0 || f.0, acc.1 || f.1)
        });
        let mut acts = vec![ins];
        for (style, w, all, any) in [(CharStyle::Bold, want.0, have.0, have_any.0), (CharStyle::Italic, want.1, have.1, have_any.1)] {
            if w && !all {
                acts.extend(self.range_add(pos, n, style));
            } else if !w && any {
                acts.extend(self.range_remove(pos, n, style));
            }
        }
        Some(if acts.len() == 1 { acts.pop().unwrap() } else { Action::Group(acts) })
    }

    fn marker(&mut self, code: i32) -> Node {
        let id = self.tick();
        Node { id, left: NONE, right: NONE, len: 1, deleted: false, code, units: Vec::new(), orig: None, tag: 0x0c }
    }

    /// FUN_140aaee30: wraps the stretches of [pos, pos + len) not yet in `style` in marker
    /// pairs, each marker one tick, start before the first unstyled character (after any
    /// markers or deleted runs before it), end right after the last.
    fn range_add(&mut self, pos: usize, len: usize, style: CharStyle) -> Option<Action> {
        let (sc, ec) = style.codes();
        let k = ((sc - 1) / 2) as usize;
        let (mut i, mut off, st) = self.locate(pos);
        if i >= self.nodes.len() || len == 0 {
            return None;
        }
        let mut count = st.0[k];
        let mut in_run = false;
        let mut p = pos;
        let end = pos + len;
        let mut markers = Vec::new();
        let mut last_char: Option<usize> = None;
        while p < end && i < self.nodes.len() {
            let n = &self.nodes[i];
            if n.deleted {
                i += 1;
                continue;
            }
            let marker = Self::is_marker(n);
            if count != 0 || in_run || marker {
                if !marker {
                    p += n.units.len() - off;
                    off = 0;
                    last_char = Some(i);
                } else if n.code == sc {
                    if count == 0 && in_run {
                        let m = self.marker(ec);
                        markers.push(m.id);
                        self.link(i, 0, m);
                        i += 1;
                        in_run = false;
                    }
                    count += 1;
                } else if n.code == ec {
                    count -= 1;
                }
                i += 1;
            } else {
                let m = self.marker(sc);
                markers.push(m.id);
                let at = self.link(i, off, m);
                i = at + 1;
                off = 0;
                in_run = true;
            }
        }
        if in_run {
            let m = self.marker(ec);
            markers.push(m.id);
            match last_char {
                Some(c) if p > end => {
                    let l = self.nodes[c].units.len();
                    self.link(c, l - (p - end), m);
                }
                _ => {
                    self.link(i, 0, m);
                }
            }
        }
        (!markers.is_empty()).then_some(Action::Format { pos, len, style, add: true, markers })
    }

    /// FUN_140ab4710, the range format's remove: every live marker pair of `style` covering
    /// part of [pos, pos + len) is deleted, and the styled parts outside the range get fresh
    /// pairs (root-text.md 2.2; its boundary comparisons were read only in outline).
    fn range_remove(&mut self, pos: usize, len: usize, style: CharStyle) -> Option<Action> {
        let _ = (pos, len, style);
        // Not built: the remove path's writes are not traced closely enough to send.
        log::info!("text: removing a character style is not built (FUN_140ab4710 untraced)");
        None
    }

    /// setTextStyle over a selection (FUN_140954a40): remove when every character already has
    /// the style, else add.
    pub fn toggle_char_style(&mut self, a: usize, b: usize, style: CharStyle) -> Option<Action> {
        let (bold, italic) = self.range_format(a, b);
        let full = match style {
            CharStyle::Bold => bold,
            CharStyle::Italic => italic,
        };
        if full { self.range_remove(a, b - a, style) } else { self.range_add(a, b - a, style) }
    }

    /// crdt::TextDocument::removeText (FUN_140ab8970, FUN_140ab92c0): the live characters of
    /// [a, b) are tombstoned (FUN_14093d670), splitting nodes at the range's edges; markers and
    /// deleted runs are skipped, so a styled run's marker pair stays live. No clock tick. A
    /// deletion that reaches a node's end joins a deleted run continuing its IDs.
    pub fn remove(&mut self, a: usize, b: usize) -> Option<Action> {
        let b = b.min(self.len());
        if a >= b {
            return None;
        }
        let (mut i, mut off, _) = self.locate(a);
        let mut left = b - a;
        let mut ids = Vec::new();
        let mut text = Vec::new();
        while left > 0 && i < self.nodes.len() {
            let n = &self.nodes[i];
            if n.deleted || Self::is_marker(n) {
                i += 1;
                continue;
            }
            let k = (n.units.len() - off).min(left);
            if off > 0 {
                self.split(i, off);
                i += 1;
            }
            if k < self.nodes[i].units.len() {
                self.split(i, k);
            }
            let n = &mut self.nodes[i];
            ids.extend((0..n.len).map(|j| Id { author: n.id.author, counter: n.id.counter + j }));
            text.extend(n.units.drain(..));
            n.deleted = true;
            n.orig = None;
            // FUN_14092e6d0 on the node after: a deleted run that continues these IDs.
            if let Some(next) = self.nodes.get(i + 1).cloned() {
                let n = &self.nodes[i];
                if next.deleted && next.id.author == n.id.author && next.id.counter == n.last().counter + 1 && next.left == n.last() && next.right == n.right {
                    self.nodes[i].len += next.len;
                    self.nodes.remove(i + 1);
                }
            }
            left -= k;
            off = 0;
            i += 1;
        }
        Some(Action::Remove { pos: a, ids, text: String::from_utf16_lossy(&text) })
    }

    /// setParagraphStyle(style) at the cursor or over a selection (FUN_140954780): without a
    /// selection nothing when the cursor's paragraph already has it; IndentHandling 1.
    pub fn set_paragraph_style(&mut self, a: usize, b: usize, style: ParagraphStyle) -> Option<Action> {
        if a == b && self.paragraph_style_at(a) == style {
            return None;
        }
        self.paragraph_action(a, b, style, false)
    }

    /// Whether Tab indents (FUN_140955000 via FUN_1408b5f90): a list, or a text style with an
    /// indent. APPROX: the selection case (a selection from a paragraph start to its last
    /// non-space character also indents) is not built.
    pub fn indents(&self, pos: usize) -> bool {
        let s = self.paragraph_style_at(pos);
        s.is_list() || (s.kind == 2 && (s.props >> 8) & 0xf > 0)
    }

    /// SceneTextParagraphIndentAction's style (FUN_140a452d0): indent + 1, at most 2 for a list
    /// and 3 otherwise; or indent - 1, and a paragraph already at indent 0 becomes Paragraph
    /// (FUN_1408b5aa0). Its write is inferred to be the paragraph action's (one tick and the
    /// map entry). The leading tabs it folds into the indent are not built.
    fn indented(s: ParagraphStyle, up: bool) -> ParagraphStyle {
        let (shift, max) = if s.is_list() { (0, 2) } else { (8, 3) };
        let cur = (s.props >> shift) & 0xf;
        let new = if up {
            (cur + 1).min(max)
        } else if cur == 0 {
            return ParagraphStyle::PARAGRAPH;
        } else {
            cur - 1
        };
        ParagraphStyle { kind: s.kind, props: (s.props & !(0xf << shift)) | new << shift }
    }

    /// indentParagraph on the paragraphs [a, b] touches, each from its own style
    /// (SceneTextParagraphIndentAction's per-paragraph FUN_140a452d0).
    pub fn indent(&mut self, a: usize, b: usize) -> Option<Action> {
        self.paragraph_action_with(a, b, |s| Self::indented(s, true))
    }

    /// unindentParagraph.
    pub fn unindent(&mut self, a: usize, b: usize) -> Option<Action> {
        self.paragraph_action_with(a, b, |s| Self::indented(s, false))
    }

    /// FUN_1408b5aa0 for Enter in an empty list item: one level out, or Paragraph at 0.
    pub fn outdented(s: ParagraphStyle) -> ParagraphStyle {
        if s.indent() > 0 { ParagraphStyle { kind: 3, props: s.props - 1 } } else { ParagraphStyle::PARAGRAPH }
    }

    /// A checkbox style made unchecked (FUN_1408b61c0(style, 0)); other styles unchanged.
    pub fn unchecked(s: ParagraphStyle) -> ParagraphStyle {
        if s.is_list() && s.list_kind() == 1 { ParagraphStyle { kind: 3, props: s.props & !(7 << 8) } } else { s }
    }

    pub fn is_list_style(s: ParagraphStyle) -> bool {
        s.is_list() && s.list_kind() <= 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> lines::File {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm").join(name);
        lines::File::read(&std::fs::read(p).unwrap()).unwrap()
    }

    fn root_of(f: &lines::File) -> RootText {
        f.blocks.iter().find_map(|b| match &b.body {
            lines::BlockBody::RootText(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap()
    }

    /// Opening a tablet page and writing it back with no edit gives its RootText again: the
    /// list order is the file's text order, split runs and the deleted run included.
    #[test]
    fn an_unedited_root_text_writes_back_as_read() {
        for name in ["Bold_Heading_Bullet_Normal.rm", "Normal_AB.rm", "Normal_A_stroke_2_layers_v3.3.2.rm"] {
            let f = fixture(name);
            let rt = root_of(&f);
            let uuids: std::collections::HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
            let ed = Editor::from_root(&rt, &|a| uuids.get(&a).copied().unwrap_or([0; 16]), Id::default());
            let back = ed.to_root();
            let a = rt.text.as_ref().unwrap();
            let b = back.text.as_ref().unwrap();
            let strip = |v: &[TextItem]| v.iter().map(|i| (i.id, i.left, i.right, i.deleted_length.unwrap_or(0), i.value.clone())).collect::<Vec<_>>();
            assert_eq!(strip(&a.items.as_ref().unwrap().items), strip(&b.items.as_ref().unwrap().items), "{name}");
        }
    }

    /// The clock after a load (docs/traces/text-mode.md A.1): the highest item, node and text
    /// counter; the tablet page's author 2 (2:60, nine units) gives 68, not its style's 2:69.
    #[test]
    fn the_clock_follows_the_readers_raises() {
        let f = fixture("Bold_Heading_Bullet_Normal.rm");
        assert_eq!(clock_counter(&f, false), 68);
        // A fresh page held by the view: preferredLayout's 0:14.
        let blank = lines::File::read(&crate::pageedit::blank_page(&[7; 16], "Layer 1")).unwrap();
        assert_eq!(clock_counter(&blank, true), 14);
        assert_eq!(clock_counter(&blank, false), 13);
    }

    /// Our author: the UUID's index, else the next one; the tablet at 1 gives us 2.
    #[test]
    fn our_author_is_added_after_the_files() {
        let f = fixture("Bold_Heading_Bullet_Normal.rm");
        assert_eq!(our_author(&f, &[9; 16]).unwrap(), 3);
        let first = f.authors().find(|a| a.index == 1).unwrap().uuid;
        assert_eq!(our_author(&f, &first).unwrap(), 1);
    }

    fn id(a: u16, c: u64) -> Id {
        Id { author: a, counter: c }
    }

    /// A fresh page in text mode: createRootDocument's Title takes 1:15 on map[0:0].
    fn fresh() -> Editor {
        let mut ed = Editor::open_page(None, true, &[7; 16]).unwrap();
        assert!(ed.ensure_root());
        ed
    }

    fn items(ed: &Editor) -> Vec<(Id, Id, Id, u32, Option<String>, i32)> {
        let rt = ed.to_root();
        rt.text.unwrap().items.unwrap().items.iter().map(|i| {
            let v = i.value.as_ref();
            (i.id.unwrap(), i.left.unwrap(), i.right.unwrap(), i.deleted_length.unwrap_or(0), v.map(|v| v.text.text().to_string()), v.and_then(|v| v.format).unwrap_or(0) as i32)
        }).collect()
    }

    #[test]
    fn a_fresh_page_gets_a_title_root() {
        let ed = fresh();
        assert_eq!(ed.formats.len(), 1);
        let e = &ed.formats[0];
        assert_eq!((e.char_id, e.timestamp), (NONE, Some(id(1, 15))));
        assert_eq!(ParagraphStyle::of(e.format.as_ref().unwrap()), ParagraphStyle::TITLE);
        assert_eq!(ed.format_at(0), (false, false));
        // Written back, the page holds the root text and reads as the same text.
        let again = Editor::open_page(Some(&ed.write_page().unwrap()), true, &[7; 16]).unwrap();
        assert!(again.has_root());
        assert_eq!(again.formats[0].char_id, NONE);
    }

    /// Typing concatenates onto the run before when the IDs follow (FUN_140aae250).
    #[test]
    fn typing_concatenates_one_run() {
        let mut ed = fresh();
        for (k, c) in ["a", "b", "c"].iter().enumerate() {
            ed.insert(k, c, (false, false)).unwrap();
        }
        assert_eq!(items(&ed), vec![(id(1, 16), NONE, NONE, 0, Some("abc".into()), 0)]);
        // In the middle: the run splits, the tail keeps the original right.
        ed.insert(1, "X", (false, false)).unwrap();
        assert_eq!(
            items(&ed),
            vec![
                (id(1, 16), NONE, NONE, 0, Some("a".into()), 0),
                (id(1, 19), id(1, 16), id(1, 17), 0, Some("X".into()), 0),
                (id(1, 17), id(1, 16), NONE, 0, Some("bc".into()), 0),
            ]
        );
    }

    /// docs/traces/text-mode.md B.3, the worked example: Bold toggled on empty text, then "ab".
    #[test]
    fn bold_typing_wraps_in_markers() {
        let mut ed = fresh();
        let c = 15;
        ed.insert(0, "a", (true, false)).unwrap();
        ed.insert(1, "b", (true, false)).unwrap();
        assert_eq!(
            items(&ed),
            vec![
                (id(1, c + 2), NONE, id(1, c + 1), 0, Some(String::new()), 1),
                (id(1, c + 1), NONE, NONE, 0, Some("a".into()), 0),
                (id(1, c + 4), id(1, c + 1), id(1, c + 3), 0, Some("b".into()), 0),
                (id(1, c + 3), id(1, c + 1), NONE, 0, Some(String::new()), 2),
            ]
        );
        assert_eq!(ed.format_at(2), (true, false));
    }

    /// A range add over plain text: start before, end after, one tick each.
    #[test]
    fn bold_over_a_selection() {
        let mut ed = fresh();
        ed.insert(0, "hello", (false, false)).unwrap();
        let a = ed.toggle_char_style(1, 3, CharStyle::Bold).unwrap();
        assert_eq!(a, Action::Format { pos: 1, len: 2, style: CharStyle::Bold, add: true, markers: vec![id(1, 21), id(1, 22)] });
        let t: Vec<_> = items(&ed).into_iter().map(|i| (i.4.unwrap_or_default(), i.5)).collect();
        assert_eq!(t, vec![("h".into(), 0), (String::new(), 1), ("el".into(), 0), (String::new(), 2), ("lo".into(), 0)]);
        assert_eq!(ed.range_format(1, 3), (true, false));
        assert_eq!(ed.range_format(0, 3), (false, false));
    }

    /// A remove tombstones without a tick; the tail of a split keeps left = its id - 1.
    #[test]
    fn remove_tombstones_the_range() {
        let mut ed = fresh();
        ed.insert(0, "hello", (false, false)).unwrap();
        let clock = ed.clock;
        let a = ed.remove(1, 3).unwrap();
        assert_eq!(ed.clock, clock);
        assert!(matches!(a, Action::Remove { pos: 1, ref text, .. } if text == "el"));
        assert_eq!(
            items(&ed),
            vec![
                (id(1, 16), NONE, NONE, 0, Some("h".into()), 0),
                (id(1, 17), id(1, 16), NONE, 2, None, 0),
                (id(1, 19), id(1, 18), NONE, 0, Some("lo".into()), 0),
            ]
        );
        // Deleting up to the run's end joins the deleted run after it.
        ed.remove(0, 1).unwrap();
        assert_eq!(items(&ed)[0], (id(1, 16), NONE, NONE, 3, None, 0));
        assert_eq!(String::from_utf16_lossy(&ed.units()), "lo");
    }

    /// cycleParagraphStyle: the key is the "\n" before the paragraph; a list again cycles the
    /// indent, which needs fields 2 and 3.
    #[test]
    fn bullet_cycles_its_indent() {
        let mut ed = fresh();
        ed.insert(0, "a\nb", (false, false)).unwrap();
        let nl = id(1, 17);
        ed.cycle_paragraph_style(3, 3, 3, ParagraphStyle::BULLET).unwrap();
        assert_eq!(ed.paragraph_style_at(3), ParagraphStyle::BULLET);
        assert_eq!(ed.paragraph_style_at(0), ParagraphStyle::TITLE);
        let e = ed.formats.iter().find(|f| f.char_id == nl).unwrap();
        assert_eq!(e.timestamp, Some(id(1, 19)));
        assert_eq!(e.format.as_ref().unwrap().style, Some(4));
        assert_eq!(e.format.as_ref().unwrap().field2, None);
        ed.cycle_paragraph_style(3, 3, 3, ParagraphStyle::BULLET).unwrap();
        let f = ed.formats.iter().find(|f| f.char_id == nl).unwrap().format.clone().unwrap();
        assert_eq!((f.style, f.field2, f.field3), (Some(5), Some(3), Some(1)));
        // A different list kind sets it and keeps the indent (IndentHandling 0).
        ed.cycle_paragraph_style(3, 3, 3, ParagraphStyle::NUMBERED).unwrap();
        assert_eq!(ed.paragraph_style_at(3), ParagraphStyle { kind: 3, props: 0x021 });
        // Paragraph on an absent key writes nothing but still ticks.
        let n = ed.formats.len();
        let before = ed.clock;
        ed.insert(3, "\nc", (false, false)).unwrap();
        let after = ed.clock;
        assert!(ed.set_paragraph_style(5, 5, ParagraphStyle::PARAGRAPH).is_some());
        assert_eq!(ed.formats.len(), n);
        assert_eq!(ed.clock.counter, after.counter + 1);
        assert!(after.counter > before.counter);
    }

    #[test]
    fn old_codes_round_trip() {
        for code in 1..=12u8 {
            let s = ParagraphStyle::from_old(code);
            assert_eq!(s.format().style, Some(code), "{code}");
            assert_eq!(ParagraphStyle::of(&s.format()), s, "{code}");
        }
        assert_eq!(ParagraphStyle::SUBHEADING.format().field3, Some(3));
        assert_eq!(Editor::outdented(ParagraphStyle { kind: 3, props: 0x011 }), ParagraphStyle { kind: 3, props: 0x010 });
        assert_eq!(Editor::outdented(ParagraphStyle::BULLET), ParagraphStyle::PARAGRAPH);
        assert_eq!(Editor::unchecked(ParagraphStyle { kind: 3, props: 0x111 }), ParagraphStyle { kind: 3, props: 0x011 });
    }
}
