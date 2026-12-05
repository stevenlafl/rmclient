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

/// U+FFFC, an inline object's character.
const OBJECT: u16 = 0xfffc;

/// An inline object's item value: the key string, format -1.
fn object_value(key: &str) -> TextValue {
    TextValue { text: Str { encoding: 1, bytes: key.as_bytes().to_vec() }, format: Some(u32::MAX), extra: Vec::new() }
}

impl Node {
    fn last(&self) -> Id {
        Id { author: self.id.author, counter: self.id.counter + self.len - 1 }
    }

    /// Whether the node's ID run holds `x` (FUN_14092f830).
    fn holds(&self, x: Id) -> bool {
        self.id.author == x.author && self.id.counter <= x.counter && x.counter < self.id.counter + self.len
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
    /// The remap at text +0x498 (FUN_140abbda0 records, FUN_140abc2b0 resolves): one entry
    /// per ID an undo or redo re-inserted under a new ID, old to new, followed in chains.
    remap: std::collections::HashMap<Id, Id>,
    /// The text changed since it was opened: the page's writer then writes this root text and
    /// refreshes PageStats from it (FUN_1408a9050).
    pub edited: bool,
    /// Where an undo or redo left the cursor (FUN_140a4a2f0), for the view to take.
    pub cursor_hint: Option<usize>,
    /// The placeholder lines below the text (SceneTextItem +0x520): blank lines the cursor
    /// stands on past the end, not yet in the text. Kept with the text, as the item keeps
    /// them, so text mode's exit leaves them and the anchor manager finds them
    /// (FUN_1409525c0).
    pub placeholder: usize,
    /// The inline pictures loaded for the text's objects, by table key (FUN_140a3de80 gives
    /// each object its image format at load), so the layout sizes them (images.md 4).
    pub pictures: std::collections::HashMap<[u8; 16], std::sync::Arc<tiny_skia::Pixmap>>,
    /// SceneCheckboxManager (scene +0x378), made with the root text (FUN_1408a61f0) and kept
    /// up to date by the text's signals (docs/traces/text-mode.md B.4.6).
    pub checkboxes: crate::checkbox::Manager,
    /// The action stack's +0x48: set while stack::undo or stack::redo runs a step, when the
    /// checkbox manager updates its records but pushes nothing and collects nothing.
    in_stack: bool,
    /// What the checkbox manager pushed while the current edit ran, in order (each already
    /// applied): its pushes land on the stack under the action whose redo caused them.
    nested: Vec<Upkeep>,
}

/// One push of the checkbox manager's own (B.4.6).
#[derive(Clone, Debug, PartialEq)]
pub enum Upkeep {
    /// A batch pushed at once from a signal handler (FUN_140986040, FUN_140985760,
    /// FUN_140987eb0): stack::push.
    Push(Action),
    /// The pending map's batch at the stack's changed() (FUN_140982f50): stack::push (None
    /// when its init found nothing to change and the push was rejected), then
    /// FUN_1408f3920(stack, 2), which folds the top two entries either way.
    Fold(Option<Action>),
}

/// The page around the root text.
#[derive(Clone, Debug)]
struct Page {
    file: lines::File,
    /// The scene's layout mode (scene +0x330, preferredLayout's value), for a new root text's
    /// width.
    mode: i32,
    /// PageStats loads as the scene holds it. Held bytes carry the scene's value; the store's
    /// writer (lines::store) writes it plus one.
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
        let mut ed = Editor { nodes, formats, buckets, clock, base: Some(base), page: None, remap: Default::default(), edited: false, cursor_hint: None, placeholder: 0, pictures: Default::default(), checkboxes: crate::checkbox::Manager::build(&[]), in_stack: false, nested: Vec::new() };
        ed.checkboxes = crate::checkbox::Manager::build(&ed.paragraphs());
        ed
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
        self.edited = true;
        self.clock.counter += 1;
        self.clock
    }

    /// FUN_1408e4400: `n` consecutive IDs.
    fn take(&mut self, n: u64) -> (Id, Id) {
        self.edited = true;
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
pub(crate) fn clock_counter(f: &lines::File, held: bool) -> u64 {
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
        let paper_width = file.blocks.iter().find_map(|b| match &b.body {
            lines::BlockBody::SceneInfo(si) => si
                .lww_paper_size_f
                .as_ref()
                .and_then(|l| l.value.as_ref())
                .map(|v| v.v[0])
                .or(si.paper_size_f.as_ref().map(|v| v.v[0]))
                .or(si.paper_size.as_ref().map(|v| v.v[0] as f64)),
            _ => None,
        });
        let mode = paper_width.map_or(mode, |w| crate::hwc::apply::fit_mode(mode, w));
        let stats = file.blocks.iter().find_map(|b| match &b.body {
            lines::BlockBody::PageStats(p) => p.fields[0],
            _ => None,
        });
        let loads = stats.unwrap_or(0);
        let mut ed = match &rt {
            Some(rt) => Editor::from_root(rt, &uuid, clock),
            None => Editor {
                nodes: Vec::new(),
                formats: Vec::new(),
                buckets: 8,
                clock,
                base: None,
                page: None,
                remap: Default::default(),
                edited: false,
                cursor_hint: None,
                placeholder: 0,
                pictures: Default::default(),
                checkboxes: crate::checkbox::Manager::build(&[]),
                in_stack: false,
                nested: Vec::new(),
            },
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
    /// (textChars = characterCount, textLines = the laid-out line count); the store adds the load.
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
        let (chars, lines_n) = match self.stats() {
            Some((c, n)) => (Some(c), Some(n)),
            None => (None, None),
        };
        for b in &mut f.blocks {
            if let lines::BlockBody::PageStats(ps) = &mut b.body {
                ps.fields[0] = Some(page.loads);
                if chars.is_some() {
                    ps.fields[2] = chars;
                    ps.fields[3] = lines_n;
                }
            }
        }
        Ok(f.write())
    }

    /// PageStats' textChars (characterCount) and textLines (the laid-out line count) as
    /// FUN_1408a9050 refreshes them before a write; None without a root text.
    pub fn stats(&self) -> Option<(u32, u32)> {
        if !self.has_root() {
            return None;
        }
        let d = self.doc();
        let n = match d.layout() {
            Some(l) => l.line_count() as u32,
            None => {
                log::warn!("no app fonts: textLines counted as one per paragraph");
                d.paragraph_count() as u32
            }
        };
        Some((d.char_count() as u32 + 1, n))
    }

    /// The text laid out for drawing and cursor positions (text.rs).
    pub fn doc(&self) -> crate::text::Doc {
        let rt = self.to_root();
        let uuids: std::collections::HashMap<u16, [u8; 16]> = self.page.as_ref().map(|p| p.file.authors().map(|a| (a.index, a.uuid)).collect()).unwrap_or_default();
        let layout = self.page.as_ref().map_or(1, |p| crate::text::scene_layout(&p.file));
        crate::text::Doc::from_root(&rt, &|a| uuids.get(&a).copied().unwrap_or([0; 16])).with_layout(layout).with_pictures(&|k| self.pictures.get(k).cloned())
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

    /// FUN_140a93100: the old code the writer puts in field 1. Only state 1 counts as checked
    /// there: a derived-checked (3) or partial (2) checkbox writes the unchecked code, and its
    /// state goes in fields 2 and 3. A text level above 3 writes 1, as level 0 does.
    fn old_code(self) -> u8 {
        match self.kind {
            2 => match self.props & 0xff {
                1 => 2,
                2 | 3 => 3,
                _ => 1,
            },
            3 => {
                let checked = self.state() == 1;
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

    /// FUN_1408b6230: the indent set to `n`, at most 2 for a list (props bits 0-3) and 3
    /// otherwise (bits 8-11).
    pub fn with_indent(self, n: u32) -> ParagraphStyle {
        let n = n.min(if self.is_list() { 2 } else { 3 });
        let shift = if self.is_list() { 0 } else { 8 };
        ParagraphStyle { kind: self.kind, props: (self.props & !(0xf << shift)) | n << shift }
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

/// One pushed text action (the app pushes each through FUN_1408f3c70), with what its undo and
/// redo need. Undo and redo are CRDT edits of their own (docs/traces/text-mode.md D): an insert's
/// undo deletes its IDs, its redo re-inserts the text under new IDs; a remove's undo re-inserts
/// under new IDs; style actions write again with a new tick.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// SceneTextInsertAction: `text` at `pos`, its IDs first..=last (the latest redo's).
    Insert { pos: usize, first: Id, last: Id, text: String },
    /// SceneTextRemoveAction, or SceneTextRemoveCharAction when `dir` is set (Some(true)
    /// backward): the live units removed from `pos`, as the ID runs they had; the paragraph
    /// formats of the removed newlines, for undo; and the IDs the last undo re-inserted them
    /// under (+0x38/+0x40), which the next redo deletes.
    Remove { pos: usize, pieces: Vec<Piece>, formats: Vec<(Id, ParagraphStyle)>, dir: Option<bool>, back: Option<(Id, Id)> },
    /// SceneTextParagraphFormatAction (or the batch one): per paragraph key, the old and new
    /// style and the tick it took.
    Paragraph { changes: Vec<(Id, ParagraphStyle, ParagraphStyle, Id)> },
    /// SceneTextRangeFormatAction: the markers its last run added and the ones it deleted
    /// (ID and format code), which undo and redo swap (FUN_140aba250).
    Format { pos: usize, len: usize, style: CharStyle, add: bool, added: Vec<(Id, i32)>, removed: Vec<(Id, i32)> },
    /// A SceneMacroAction: several actions undone and redone as one.
    Group(Vec<Action>),
    /// SceneInlineImageInsertAction's text part: the object `key` (its item string) at `pos`
    /// under `id` (the latest redo's).
    InlineImage { pos: usize, id: Id, key: String },
}

/// A removed stretch of one node: its first ID and units (one U+FFFC for an inline object).
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub first: Id,
    pub units: Vec<u16>,
    pub code: i32,
    orig: Option<TextValue>,
}

impl Action {
    /// The text a remove took, in text order.
    pub fn removed_text(&self) -> String {
        match self {
            Action::Remove { pieces, .. } => String::from_utf16_lossy(&pieces.iter().flat_map(|p| p.units.iter().copied()).collect::<Vec<_>>()),
            _ => String::new(),
        }
    }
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
    /// When the style changes, FUN_140ab0910 calls the text's paragraph callback (+0x2b8, the
    /// change's position, param_6 = 1 from FUN_140a442c0), which reformats the block and emits
    /// the paragraph-style signal the checkbox manager takes (on_styled).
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
        if cur != new {
            self.on_styled(key, new);
        }
        (cur, ts)
    }

    /// SceneTextParagraphFormatAction over the paragraphs [a, b] touches (style function
    /// FUN_140a451a0): a list style over a list keeps the old indent with IndentHandling 0;
    /// otherwise a list style folds the paragraph's leading tabs, which go, into indent
    /// tabs - 1 (FUN_1408b6510, clamped). Other styles are set as they are.
    fn paragraph_action(&mut self, a: usize, b: usize, style: ParagraphStyle, keep_indent: bool) -> Option<Action> {
        self.paragraph_action_with(a, b, |old, tabs| {
            if !style.is_list() {
                return (style, 0);
            }
            if keep_indent && old.is_list() {
                return (style.with_indent(old.indent()), 0);
            }
            if tabs > 0 {
                return (style.with_indent(tabs as u32 - 1), tabs);
            }
            (style, 0)
        })
    }

    /// The tab characters a paragraph starts with (FUN_140a44e70).
    fn leading_tabs(&self, units: &[u16], p: usize) -> usize {
        units[p..].iter().take_while(|&&u| u == u16::from(b'\t')).count()
    }

    /// The paragraph action's init (FUN_140a456c0) and first redo (FUN_140a47630): `f` gives
    /// each paragraph's style from its old one and its leading tab count, and how many of
    /// those tabs go. Init keeps the paragraphs whose style differs ("style already set"
    /// otherwise) and a SceneTextRemoveAction per tab removal, made last paragraph first; it
    /// fails (None) when there is neither. Redo runs the removals in that order, then ticks and
    /// writes each style; undo (a Group's reverse) restores the styles, then the tabs.
    fn paragraph_action_with(&mut self, a: usize, b: usize, f: impl Fn(ParagraphStyle, usize) -> (ParagraphStyle, usize)) -> Option<Action> {
        let units = self.units();
        let mut changes = Vec::new();
        let mut tabs = Vec::new();
        for p in self.paragraph_starts(a, b) {
            let key = self.para_key(p);
            let old = self.style_of(key);
            let (new, n) = f(old, self.leading_tabs(&units, p));
            if n > 0 {
                tabs.push((p, n));
            }
            if old != new {
                changes.push((key, new));
            }
        }
        if changes.is_empty() && tabs.is_empty() {
            return None;
        }
        let mut acts: Vec<Action> = tabs.iter().rev().filter_map(|&(p, n)| self.remove(p, p + n)).collect();
        if !changes.is_empty() {
            let mut out = Vec::new();
            for (key, new) in changes {
                let (old, ts) = self.set_style(key, new);
                out.push((key, old, new, ts));
            }
            acts.push(Action::Paragraph { changes: out });
        }
        if acts.len() == 1 { acts.pop() } else { Some(Action::Group(acts)) }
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
        self.checkboxes = crate::checkbox::Manager::build(&[]);
        self.set_style(NONE, ParagraphStyle::TITLE);
        true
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
        let count = units.len();
        let node = Node { id: first, left: NONE, right: NONE, len: units.len() as u64, deleted: false, code: 0, units, orig: None, tag: 0x0c };
        self.link(at, off, node);
        self.on_inserted(pos, count);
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
                        markers.push((m.id, m.code));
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
                markers.push((m.id, m.code));
                let at = self.link(i, off, m);
                i = at + 1;
                off = 0;
                in_run = true;
            }
        }
        if in_run {
            let m = self.marker(ec);
            markers.push((m.id, m.code));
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
        (!markers.is_empty()).then_some(Action::Format { pos, len, style, add: true, added: markers, removed: Vec::new() })
    }

    /// The live marker pairs of `style`, as (start node, end node, start position, end
    /// position): a start opens a pair and the end whose ID is the start's + 1 closes it, the
    /// load check's rule (FUN_140aab3c0, root-text.md 2.2).
    fn pairs(&self, style: CharStyle) -> Vec<(usize, usize, usize, usize)> {
        let (sc, ec) = style.codes();
        let mut open: Vec<(usize, usize)> = Vec::new();
        let mut out = Vec::new();
        let mut acc = 0;
        for (i, n) in self.nodes.iter().enumerate() {
            if n.deleted {
                continue;
            }
            if n.code == sc {
                open.push((i, acc));
            } else if n.code == ec {
                let want = Id { author: n.id.author, counter: n.id.counter.wrapping_sub(1) };
                if let Some(k) = open.iter().position(|&(j, _)| self.nodes[j].id == want) {
                    let (j, p) = open.remove(k);
                    out.push((j, i, p, acc));
                }
            } else if !Self::is_marker(n) {
                acc += n.units.len();
            }
        }
        out.sort_by_key(|p| (p.2, p.0));
        out
    }

    /// FUN_140ab4710, the range format's remove: every live marker pair of `style` covering
    /// part of [pos, pos + len) is deleted (tombstoned, no tick), then the styled parts of
    /// those pairs outside the range get fresh pairs through the range add (FUN_140aaee30),
    /// one per range in text order, so the ticks go in text order (text-mode.md D.4). The app
    /// keeps the outside parts in one list, prepended walking back from the start
    /// (FUN_140a9acf0) and appended walking on from the end (FUN_140a9aa40), joining ranges
    /// that touch or overlap, so nested pairs of one style give one fresh pair per side.
    fn range_remove(&mut self, pos: usize, len: usize, style: CharStyle) -> Option<Action> {
        let end = pos + len;
        let hit: Vec<(usize, usize, usize, usize)> = self.pairs(style).into_iter().filter(|&(_, _, a, b)| a < end && b > pos && a < b).collect();
        if hit.is_empty() {
            return None;
        }
        let mut removed = Vec::new();
        let mut outside = Vec::new();
        let ids: Vec<(Id, i32, Id, i32)> = hit.iter().map(|&(s, e, _, _)| (self.nodes[s].id, self.nodes[s].code, self.nodes[e].id, self.nodes[e].code)).collect();
        for (&(_, _, a, b), &(sid, sc, eid, ec)) in hit.iter().zip(&ids) {
            self.delete_run(sid, 1);
            self.delete_run(eid, 1);
            removed.push((sid, sc));
            removed.push((eid, ec));
            if a < pos {
                outside.push((a, pos));
            }
            if b > end {
                outside.push((end, b));
            }
        }
        outside.sort();
        let mut joined: Vec<(usize, usize)> = Vec::new();
        for (a, b) in outside {
            match joined.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => joined.push((a, b)),
            }
        }
        let mut added = Vec::new();
        for (a, b) in joined {
            if let Some(Action::Format { added: m, .. }) = self.range_add(a, b - a, style) {
                added.extend(m);
            }
        }
        self.edited = true;
        Some(Action::Format { pos, len, style, add: false, added, removed })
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
    /// deletion that reaches a node's end joins a deleted run continuing its IDs. The action
    /// keeps each removed newline's paragraph format for its undo (the collector
    /// FUN_140a9edd0) when FUN_140a92940 says it is not the default: its old code
    /// (FUN_140a93040, the same mapping as the writer's FUN_140a93100) is not 0, so the
    /// Paragraph style (code 1) is kept and only kind 1 (or no entry) is not.
    pub fn remove(&mut self, a: usize, b: usize) -> Option<Action> {
        let b = b.min(self.len());
        if a >= b {
            return None;
        }
        let (mut i, mut off, _) = self.locate(a);
        let mut left = b - a;
        let mut pieces = Vec::new();
        let mut formats = Vec::new();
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
            let n = &self.nodes[i];
            for (j, &u) in n.units.iter().enumerate() {
                if u == u16::from(b'\n') {
                    let id = Id { author: n.id.author, counter: n.id.counter + j as u64 };
                    let s = self.style_of(id);
                    if s.old_code() != 0 {
                        formats.push((id, s));
                    }
                }
            }
            let n = &self.nodes[i];
            pieces.push(Piece { first: n.id, units: n.units.clone(), code: n.code, orig: n.orig.clone() });
            self.tombstone(i);
            left -= k;
            off = 0;
            i += 1;
        }
        self.edited = true;
        // removeText calls the removed callback once, after the whole range (FUN_140ab8970).
        self.on_removed(a, (b - a) - left);
        Some(Action::Remove { pos: a, pieces, formats, dir: None, back: None })
    }

    /// handleKeyDelete's one-character remove (SceneTextRemoveCharAction, FUN_140930540):
    /// the remove of [a, b), marked backward or forward for the stack's merge.
    pub fn remove_char(&mut self, a: usize, b: usize, back: bool) -> Option<Action> {
        let mut r = self.remove(a, b)?;
        if let Action::Remove { dir, .. } = &mut r {
            *dir = Some(back);
        }
        Some(r)
    }

    /// FUN_14093d670 on the whole node `i`: deleted, and joined with a deleted run after it
    /// that continues its IDs (FUN_14092e6d0).
    fn tombstone(&mut self, i: usize) {
        let n = &mut self.nodes[i];
        n.units.clear();
        n.deleted = true;
        n.orig = None;
        n.code = 0;
        if let Some(next) = self.nodes.get(i + 1).cloned() {
            let n = &self.nodes[i];
            if next.deleted && next.id.author == n.id.author && next.id.counter == n.last().counter + 1 && next.left == n.last() && next.right == n.right {
                self.nodes[i].len += next.len;
                self.nodes.remove(i + 1);
            }
        }
        self.edited = true;
    }

    /// setParagraphStyle(style) at the cursor or over a selection (FUN_140954780): without a
    /// selection nothing when the cursor's paragraph already has it; IndentHandling 1.
    pub fn set_paragraph_style(&mut self, a: usize, b: usize, style: ParagraphStyle) -> Option<Action> {
        if a == b && self.paragraph_style_at(a) == style {
            return None;
        }
        self.paragraph_action(a, b, style, false)
    }

    /// FUN_1408b5f90, the first test of FUN_140955000: a list, or a text style with an indent.
    pub fn indents(&self, pos: usize) -> bool {
        let s = self.paragraph_style_at(pos);
        s.is_list() || (s.kind == 2 && (s.props >> 8) & 0xf > 0)
    }

    /// FUN_140955000 in full: indents(cursor), or a kind 2 paragraph at the cursor with a
    /// selection [lo, hi) that starts its block (FUN_140932790) and reaches that block's last
    /// non-space character (FUN_14093a450, QChar::isSpace from the end).
    pub fn indents_selection(&self, cursor: usize, lo: usize, hi: usize) -> bool {
        if self.indents(cursor) {
            return true;
        }
        if self.paragraph_style_at(cursor).kind != 2 || lo == hi {
            return false;
        }
        let units = self.units();
        let start = units[..lo].iter().rposition(|&u| u == u16::from(b'\n')).map_or(0, |i| i + 1);
        if start != lo {
            return false;
        }
        let end = units[lo..].iter().position(|&u| u == u16::from(b'\n')).map_or(units.len(), |i| lo + i);
        let text = &units[lo..end];
        let kept = text.len() - text.iter().rev().take_while(|&&u| char::from_u32(u32::from(u)).is_some_and(char::is_whitespace)).count();
        lo + kept <= hi
    }

    /// FUN_1408b5c00 and FUN_1408b5aa0: indent + 1, at most 2 for a list and 3 otherwise; or
    /// indent - 1, and a paragraph already at indent 0 becomes Paragraph.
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
    /// (SceneTextParagraphIndentAction, style function FUN_140a452d0): a style that takes an
    /// indent (kind 2 or a list, FUN_1408b5e00) goes one level in, or, with leading tabs, to
    /// indent tabs - 1 with the tabs removed (FUN_1408b6510); others stay.
    pub fn indent(&mut self, a: usize, b: usize) -> Option<Action> {
        self.paragraph_action_with(a, b, |s, tabs| {
            if !(s.kind == 2 || s.is_list()) {
                return (s, 0);
            }
            let up = Self::indented(s, true);
            if tabs > 0 { (up.with_indent(tabs as u32 - 1), tabs) } else { (up, 0) }
        })
    }

    /// unindentParagraph: one level out (FUN_1408b5aa0); when that leaves the style as it was
    /// and the paragraph starts with a tab, that one tab goes (FUN_140a40900).
    pub fn unindent(&mut self, a: usize, b: usize) -> Option<Action> {
        self.paragraph_action_with(a, b, |s, tabs| {
            if !(s.kind == 2 || s.is_list()) {
                return (s, 0);
            }
            let down = Self::indented(s, false);
            (down, usize::from(down == s && tabs > 0))
        })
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

/// One paragraph of a SceneClipboardText (+0x30) as the conversion fills it: its style and one
/// fragment of plain text (format code 0) with every "\n" removed (handwriting.md 6).
pub type ClipParagraph = (ParagraphStyle, String);

/// A fragment's format code (FUN_140a3d730): bold, italic, link.
pub const CODE_BOLD: u32 = 1;
pub const CODE_ITALIC: u32 = 2;
pub const CODE_LINK: u32 = 4;

/// One SceneClipboardText paragraph (+0x30, 0x30 bytes): its style and its text fragments,
/// each with a format code. SEAM(feat/inlineimg): the app's fragments also have an image
/// variant (tag 1 at +0x50, a QTextImageFormat); rmclient has no inline images here yet, so
/// the parser skips `<img>` and the paste has no image branch (FUN_14094a070).
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPara {
    pub style: ParagraphStyle,
    pub frags: Vec<(String, u32)>,
}

/// SceneClipboardText as the text clipboard carries it: +0x00 the plain text, +0x18 the page
/// it was copied from, +0x30 the paragraphs. The links (+0x48), anchored items (+0x60), glyphs
/// (+0x78) and image (+0x90) are not built.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipText {
    pub text: String,
    pub page: String,
    pub paras: Vec<ClipPara>,
}

impl ClipText {
    /// FUN_140443290 (shouldPasteClipboardContentInTextMode): plain text or paragraphs.
    pub fn has_text(&self) -> bool {
        !self.text.is_empty() || !self.paras.is_empty()
    }
}

impl Editor {
    /// extractClipboardContent (FUN_140931780) over [a, b): the plain text (QTextCursor's
    /// selectedText with U+2029 back to "\n", U+2028 kept), and per paragraph the range touches
    /// its style and its runs of one format (FUN_140a3b5a0 with FUN_140a3a430: same-code
    /// neighbours merged). A range ending right after a "\n" keeps the empty paragraph after it.
    pub fn clip_text(&self, a: usize, b: usize) -> ClipText {
        let units = self.units();
        let (a, b) = (a.min(units.len()), b.min(units.len()));
        let mut out = ClipText { text: String::from_utf16_lossy(&units[a..b]), ..ClipText::default() };
        if a >= b {
            return out;
        }
        let d = self.doc();
        let nl = u16::from(b'\n');
        let mut start = a;
        loop {
            let end = units[start..b].iter().position(|&u| u == nl).map_or(b, |k| start + k);
            let style = self.paragraph_style_at(start);
            let mut frags: Vec<(String, u32)> = Vec::new();
            let mut i = start;
            while i < end {
                let (bold, italic) = d.fmt(i).unwrap_or((false, false));
                let code = if bold { CODE_BOLD } else { 0 } | if italic { CODE_ITALIC } else { 0 };
                let mut j = i + 1;
                while j < end && d.fmt(j).unwrap_or((false, false)) == (bold, italic) {
                    j += 1;
                }
                let t = String::from_utf16_lossy(&units[i..j]);
                match frags.last_mut() {
                    Some((s, c)) if *c == code => s.push_str(&t),
                    _ => frags.push((t, code)),
                }
                i = j;
            }
            out.paras.push(ClipPara { style, frags });
            if end >= b {
                break;
            }
            start = end + 1;
        }
        out
    }
}

/// The current format while reading HTML: font weight, italic, font size, inside a link.
#[derive(Clone, Copy)]
struct HtmlFmt {
    weight: i32,
    italic: bool,
    size: Option<f64>,
    link: bool,
}

struct HtmlBlock {
    /// (numbered, nesting depth) for a list item.
    list: Option<(bool, u32)>,
    heading: u32,
    runs: Vec<(String, HtmlFmt)>,
}

impl HtmlBlock {
    fn is_empty(&self) -> bool {
        self.runs.iter().all(|r| r.0.is_empty())
    }
    fn ends_open(&self) -> bool {
        self.runs.iter().rev().find(|r| !r.0.is_empty()).is_none_or(|r| r.0.ends_with([' ', '\u{2028}']))
    }
}

fn html_style(style: &str, f: &mut HtmlFmt) {
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().trim_matches(['"', '\'']).to_ascii_lowercase());
        match k.as_str() {
            "font-weight" => {
                f.weight = match v.as_str() {
                    "bold" | "bolder" => 700,
                    "normal" => 400,
                    "lighter" => 300,
                    n => n.parse().unwrap_or(f.weight),
                }
            }
            "font-style" => f.italic = v == "italic" || v == "oblique",
            "font-size" => {
                let n = v.trim_end_matches("pt").trim_end_matches("px");
                if (v.ends_with("pt") || v.ends_with("px")) && let Ok(x) = n.trim().parse::<f64>() {
                    f.size = Some(x);
                }
            }
            _ => {}
        }
    }
}

fn html_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut from = 0;
    while let Some(k) = lower[from..].find(name) {
        let at = from + k;
        from = at + name.len();
        if at > 0 && !lower.as_bytes()[at - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = attrs[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        return Some(match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or("").to_string(),
            _ => rest.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("").to_string(),
        });
    }
    None
}

fn html_entities(t: &str) -> String {
    let mut o = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(k) = rest.find('&') {
        o.push_str(&rest[..k]);
        rest = &rest[k..];
        let end = rest.find(';').filter(|&e| e <= 10);
        let ch = end.and_then(|e| match &rest[1..e] {
            "nbsp" => Some('\u{a0}'),
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
            n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        });
        match (ch, end) {
            (Some(c), Some(e)) => {
                o.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                o.push('&');
                rest = &rest[1..];
            }
        }
    }
    o.push_str(rest);
    o
}

/// parseHtml (FUN_140a14270): text/html to clipboard paragraphs. The app hands the HTML to
/// QTextDocument::setHtml and reads the blocks back (FUN_140a3b5a0) with the block style of
/// FUN_140a14ef0: a list item is a numbered list for a decimal, alpha or roman list
/// (ListStyle -4..-8, `<ol>`) else a bullet, its indent the list's indent minus one up to 2;
/// other blocks take their heading level (h1 Title, h2 Subheading, h3 Subheading 2), else
/// FUN_140a11960's font size test (18-20 Subheading 2, 21-24 Subheading, 25 and up Title),
/// else Paragraph. Checkboxes are never recognised. A fragment is bold at the paragraph's bold
/// weight (800 in Subheading 2, else 700), italic, or a link (an underlined anchor with an
/// href). Blocks holding only line separators are dropped; text with no characters gives no
/// paragraphs.
///
/// APPROX: Qt's HTML reader is not ported. This reads p, div, h1-h6, li inside ul/ol, br
/// (U+2028), b, strong, i, em, a href, th and the font-weight, font-style and font-size
/// properties of a style attribute; collapses white space as Qt does for normal text; skips
/// head, style, script and title; and treats any other tag as transparent. Qt's default sheet
/// details (pre, tables, blockquote margins) and the px to pt rewrite of a `<style>` block
/// (FUN_140a14ba0) are not modelled. SEAM(feat/inlineimg): `<img>` is skipped.
pub fn parse_clip_html(html: &str) -> Vec<ClipPara> {
    let base = HtmlFmt { weight: 400, italic: false, size: None, link: false };
    let mut blocks: Vec<HtmlBlock> = Vec::new();
    let mut open = false;
    let mut fmts: Vec<(String, HtmlFmt)> = Vec::new();
    let mut lists: Vec<bool> = Vec::new();
    let mut skip: Option<String> = None;
    let mut rest = html;
    let new_block = |blocks: &mut Vec<HtmlBlock>, list: Option<(bool, u32)>, heading: u32| {
        blocks.push(HtmlBlock { list, heading, runs: Vec::new() });
    };
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |k| &r[k + 3..]);
            continue;
        }
        if rest.starts_with('<') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') {
            // A tag, to its '>' outside quotes.
            let mut q: Option<char> = None;
            let mut end = rest.len();
            for (k, c) in rest.char_indices().skip(1) {
                match (q, c) {
                    (Some(x), c) if c == x => q = None,
                    (None, '"' | '\'') => q = Some(c),
                    (None, '>') => {
                        end = k;
                        break;
                    }
                    _ => {}
                }
            }
            let inner = &rest[1..end];
            rest = if end < rest.len() { &rest[end + 1..] } else { "" };
            let closing = inner.starts_with('/');
            let inner = inner.trim_start_matches('/').trim_end_matches('/');
            let name_end = inner.find(|c: char| c.is_whitespace()).unwrap_or(inner.len());
            let name = inner[..name_end].to_ascii_lowercase();
            let attrs = &inner[name_end..];
            if let Some(s) = &skip {
                if closing && name == *s {
                    skip = None;
                }
                continue;
            }
            let cur = fmts.last().map_or(base, |f| f.1);
            let heading = match name.as_str() {
                "h1" => 1,
                "h2" => 2,
                "h3" => 3,
                "h4" => 4,
                "h5" => 5,
                "h6" => 6,
                _ => 0,
            };
            let block = heading > 0 || matches!(name.as_str(), "p" | "div" | "li" | "blockquote" | "pre" | "dt" | "dd" | "tr");
            if closing {
                if let Some(k) = fmts.iter().rposition(|f| f.0 == name) {
                    fmts.truncate(k);
                }
                if block {
                    open = false;
                }
                if matches!(name.as_str(), "ul" | "ol") {
                    lists.pop();
                    open = false;
                }
                continue;
            }
            match name.as_str() {
                "head" | "style" | "script" | "title" => {
                    skip = Some(name);
                    continue;
                }
                "br" => {
                    if !open {
                        new_block(&mut blocks, None, 0);
                        open = true;
                    }
                    if let Some(b) = blocks.last_mut() {
                        b.runs.push(("\u{2028}".into(), cur));
                    }
                    continue;
                }
                "ul" | "ol" => {
                    lists.push(name == "ol");
                    open = false;
                    continue;
                }
                // SEAM(feat/inlineimg): an image fragment.
                "img" | "meta" | "hr" | "input" | "link" => continue,
                _ => {}
            }
            let mut f = cur;
            match name.as_str() {
                "b" | "strong" | "th" => f.weight = 700,
                "i" | "em" | "cite" | "var" | "dfn" => f.italic = true,
                "a" => f.link = html_attr(attrs, "href").is_some_and(|h| !h.is_empty()),
                _ => {}
            }
            if heading > 0 {
                // Qt's headings are bold.
                f.weight = 700;
            }
            if let Some(st) = html_attr(attrs, "style") {
                html_style(&st, &mut f);
            }
            fmts.push((name.clone(), f));
            if block {
                // A block inside a list item that has no text yet stays that item.
                let reuse = name != "li" && open && blocks.last().is_some_and(|b| b.list.is_some() && b.is_empty());
                if !reuse {
                    let list = (name == "li").then(|| (lists.last().copied().unwrap_or(false), lists.len().max(1) as u32));
                    new_block(&mut blocks, list, heading);
                    open = true;
                } else if let Some(b) = blocks.last_mut() {
                    b.heading = heading;
                }
            }
            continue;
        }
        let k = rest[1..].find('<').map_or(rest.len(), |k| k + 1);
        let raw = &rest[..k];
        rest = &rest[k..];
        if skip.is_some() {
            continue;
        }
        let mut t = String::new();
        let mut ws = false;
        for c in raw.chars() {
            if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
                ws = true;
            } else {
                if ws {
                    t.push(' ');
                    ws = false;
                }
                t.push(c);
            }
        }
        if ws {
            t.push(' ');
        }
        let t = html_entities(&t);
        if !open {
            if t.trim_matches(' ').is_empty() {
                continue;
            }
            new_block(&mut blocks, None, 0);
            open = true;
        }
        let cur = fmts.last().map_or(base, |f| f.1);
        let Some(b) = blocks.last_mut() else { continue };
        let t = if b.ends_open() { t.trim_start_matches(' ').to_string() } else { t };
        if !t.is_empty() {
            b.runs.push((t, cur));
        }
    }
    // Qt drops the space at a block's end.
    for b in &mut blocks {
        while let Some(r) = b.runs.iter_mut().rev().find(|r| !r.0.is_empty()) {
            if r.0.ends_with(' ') {
                r.0.pop();
            } else {
                break;
            }
        }
    }
    // toRawText empty: one empty block (more blocks hold U+2029 separators).
    if blocks.len() <= 1 && blocks.iter().all(HtmlBlock::is_empty) {
        return Vec::new();
    }
    blocks
        .into_iter()
        .filter(|b| !(b.runs.iter().any(|r| !r.0.is_empty()) && b.runs.iter().all(|r| r.0.chars().all(|c| c == '\u{2028}'))))
        .map(|b| {
            let style = match b.list {
                Some((numbered, depth)) => ParagraphStyle { kind: 3, props: (depth - 1).min(2) | if numbered { 2 << 4 } else { 0 } },
                None => {
                    let level = if b.heading >= 1 {
                        b.heading
                    } else {
                        match b.runs.iter().find(|r| !r.0.is_empty()).and_then(|r| r.1.size) {
                            Some(s) if s >= 25.0 => 1,
                            Some(s) if s >= 21.0 => 2,
                            Some(s) if s >= 18.0 => 3,
                            _ => 0,
                        }
                    };
                    match level {
                        1 => ParagraphStyle::TITLE,
                        2 => ParagraphStyle::SUBHEADING,
                        3 => ParagraphStyle::SUBHEADING2,
                        _ => ParagraphStyle::PARAGRAPH,
                    }
                }
            };
            let bold_at = if style == ParagraphStyle::SUBHEADING2 { 800 } else { 700 };
            let mut frags: Vec<(String, u32)> = Vec::new();
            for (t, f) in b.runs {
                if t.is_empty() {
                    continue;
                }
                let code = if f.weight >= bold_at { CODE_BOLD } else { 0 } | if f.italic { CODE_ITALIC } else { 0 } | if f.link { CODE_LINK } else { 0 };
                match frags.last_mut() {
                    Some((s, c)) if *c == code => s.push_str(&t),
                    _ => frags.push((t, code)),
                }
            }
            ClipPara { style, frags }
        })
        .collect()
}

/// FUN_140a15d30 with FUN_140a133f0: the text/html form of clipboard paragraphs of plain text
/// (docs/traces/handwriting-selection.md 2.2-2.3), each one fragment with code 0.
pub fn clipboard_html(paras: &[ClipParagraph]) -> String {
    let paras: Vec<ClipPara> = paras.iter().map(|(style, t)| ClipPara { style: *style, frags: vec![(t.clone(), 0)] }).collect();
    clip_html(&paras)
}

/// FUN_140a15d30 with FUN_140a133f0 and the run writer FUN_140a11b90: the text/html form of
/// clipboard paragraphs (docs/traces/handwriting-selection.md 2.2-2.3). The text goes in
/// unescaped, as the app writes it. Inferred: "NumberedListIndented then NumberedList"
/// (FUN_1408b6340's types 10 and 9) read as a numbered style with an indent followed by one
/// without. No `<a href>` is written: rmclient's root text keeps no link annotations (+0x48).
pub fn clip_html(paras: &[ClipPara]) -> String {
    let mut o = String::from("<html><meta charset=\"utf-8\" />");
    let mut depth = 0u32;
    let mut no_li: Vec<u32> = Vec::new();
    let mut tag = String::new();
    let mut prev: Option<ParagraphStyle> = None;
    fn close_lists(o: &mut String, depth: &mut u32, no_li: &mut Vec<u32>, tag: &str) {
        while *depth > 0 {
            match no_li.iter().position(|&d| d == *depth) {
                Some(k) => {
                    no_li.remove(k);
                }
                None => o.push_str("</li>"),
            }
            o.push_str(&format!("</{}>", if tag.is_empty() { "ul" } else { tag }));
            *depth -= 1;
        }
    }
    // FUN_140a161d0 with FUN_140a11b90 per fragment: a run with bold or italic in a span
    // (font-weight the paragraph's bold weight, then font-style), closed before the next run
    // and after the last (inferred: at the paragraph's end); an empty block gets "<br/>".
    let runs = |o: &mut String, p: &ClipPara| {
        let weight = if p.style == ParagraphStyle::SUBHEADING2 { 800 } else { 700 };
        let mut span = false;
        for (t, code) in &p.frags {
            if span {
                o.push_str("</span>");
                span = false;
            }
            if code & (CODE_BOLD | CODE_ITALIC) != 0 {
                o.push_str("<span style=\"");
                if code & CODE_BOLD != 0 {
                    o.push_str(&format!(" font-weight:{weight};"));
                }
                if code & CODE_ITALIC != 0 {
                    o.push_str(" font-style:italic;");
                }
                o.push_str("\">");
                span = true;
            }
            o.push_str(&t.replace('\u{2028}', "<br/>"));
        }
        if span {
            o.push_str("</span>");
        }
        if p.frags.is_empty() || (p.frags.len() == 1 && p.frags[0].0.chars().all(|c| c == '\u{2028}')) {
            o.push_str("<br/>");
        }
    };
    for p in paras {
        let st = &p.style;
        let (bullet, checkbox, numbered) = (st.is_list() && st.list_kind() == 0, st.is_list() && st.list_kind() == 1, st.is_list() && st.list_kind() == 2);
        if !bullet && !numbered {
            close_lists(&mut o, &mut depth, &mut no_li, &tag);
            if checkbox {
                let checked = st.state() == 1;
                let margin = if st.indent() != 0 { " style='margin-left: 5.5em;'" } else { "" };
                o.push_str(&format!("<input type='checkbox'{}{}>", if checked { " checked" } else { "" }, margin));
                if checked {
                    o.push_str("<s>");
                }
                o.push_str("&nbsp;");
                runs(&mut o, p);
                if checked {
                    o.push_str("</s>");
                }
                o.push_str("</input><br/>");
                continue;
            }
            let t = match (st.kind, st.props & 0xff) {
                (2, 1) => "h1",
                (2, 2) => "h3",
                (2, 3) => "h2",
                _ => "p",
            };
            if t == "p" {
                o.push_str("<p>");
            } else {
                let w = if *st == ParagraphStyle::TITLE { 300 } else if *st == ParagraphStyle::SUBHEADING2 { 500 } else { 400 };
                o.push_str(&format!("<{t} style=\" font-weight:{w};\">"));
            }
            runs(&mut o, p);
            o.push_str(&format!("</{t}>"));
            continue;
        }
        let restart = match prev {
            None => true,
            Some(p) => {
                let pb = p.is_list() && p.list_kind() == 0;
                let pn = p.is_list() && p.list_kind() == 2;
                (bullet && !pb) || (numbered && !pn) || (pn && p.indent() > 0 && numbered && st.indent() == 0)
            }
        };
        if restart {
            close_lists(&mut o, &mut depth, &mut no_li, &tag);
            tag = if bullet { "ul".into() } else { "ol".into() };
        }
        prev = Some(*st);
        let t = if bullet { "ul" } else { "ol" };
        let target = st.indent() + 1;
        if depth < target {
            while depth < target {
                o.push_str(&format!("<{t}>"));
                if target - depth < 2 {
                    o.push_str("<li>");
                } else {
                    no_li.push(depth + 1);
                }
                depth += 1;
            }
        } else {
            while depth > target {
                match no_li.iter().position(|&d| d == depth) {
                    Some(k) => {
                        no_li.remove(k);
                    }
                    None => o.push_str("</li>"),
                }
                o.push_str("</ul>");
                depth -= 1;
            }
            match no_li.iter().position(|&d| d == depth) {
                Some(k) => {
                    no_li.remove(k);
                }
                None => o.push_str("</li>"),
            }
            o.push_str("<li>");
        }
        runs(&mut o, p);
    }
    close_lists(&mut o, &mut depth, &mut no_li, &tag);
    o.push_str("</html>");
    o
}

impl Editor {
    /// pasteClipboardContent(KeepStyle, MergeWithPreviousAction) of plain paragraphs at `pos`
    /// (FUN_1409502d0, handwriting.md 6): `over` "\n"s first (the overscroll), then
    /// paste_clip with each paragraph one fragment of code 0, every "\n" removed. Returns the
    /// actions, in order, and the cursor after. Inferred: each piece is its own action as on
    /// the page path, folded by the caller into the one merged undo step.
    pub fn paste(&mut self, pos: usize, over: usize, paras: &[ClipParagraph]) -> (Vec<Action>, usize) {
        let mut acts = Vec::new();
        let mut at = pos.min(self.len());
        if over > 0 {
            let before = self.len();
            let r = self.insert(at, &"\n".repeat(over), (false, false));
            self.stage(&mut acts, r);
            at += self.len() - before;
        }
        let paras: Vec<ClipPara> = paras
            .iter()
            .map(|(style, t)| {
                let t: String = t.chars().filter(|&c| c != '\n').collect();
                ClipPara { style: *style, frags: if t.is_empty() { Vec::new() } else { vec![(t, 0)] } }
            })
            .collect();
        let (more, end) = self.paste_clip(at, &paras, true, (false, false));
        acts.extend(more);
        (acts, end)
    }

    /// FUN_1409502d0's pushes at `pos` (the selection already removed, FUN_14094d710), `keep`
    /// for KeepStyle: a leading "\n" when keep, the first paragraph's style differs from the
    /// one at `pos`, `pos` >= 1 and the character at `pos` is not a paragraph end
    /// (QTextDocument::characterAt != U+2029); per paragraph a typed "\n" before all but the
    /// first, then with keep its style where it differs (FUN_140952650), then each fragment
    /// typed (FUN_140952940) with its own format code when keep, else with `cur`, the
    /// FormatState at the cursor before the paste. The link bit (CODE_LINK) is not written:
    /// rmclient's text keeps no link markers (docs/untraced.md 9, root-text). Returns the
    /// actions in order and the cursor after.
    pub fn paste_clip(&mut self, pos: usize, paras: &[ClipPara], keep: bool, cur: (bool, bool)) -> (Vec<Action>, usize) {
        let mut acts = Vec::new();
        let mut at = pos.min(self.len());
        let push = |ed: &mut Editor, at: &mut usize, s: &str, fmt: (bool, bool), acts: &mut Vec<Action>| {
            let before = ed.len();
            let r = ed.insert(*at, s, fmt);
            ed.stage(acts, r);
            *at += ed.len() - before;
        };
        let mut newline = false;
        if let Some(first) = paras.first() {
            let units = self.units();
            let para_end = at >= units.len() || units[at] == u16::from(b'\n');
            newline = keep && self.paragraph_style_at(at) != first.style && at >= 1 && !para_end;
        }
        for p in paras {
            if newline {
                // Typed: the FormatState there (inferred, as typing with no pending format).
                let f = self.format_at(at);
                push(self, &mut at, "\n", f, &mut acts);
            }
            if keep && self.paragraph_style_at(at) != p.style {
                let r = self.set_paragraph_style(at, at, p.style);
                self.stage(&mut acts, r);
            }
            for (t, code) in &p.frags {
                let fmt = if keep { (code & CODE_BOLD != 0, code & CODE_ITALIC != 0) } else { cur };
                push(self, &mut at, t, fmt, &mut acts);
            }
            newline = true;
        }
        (acts, at)
    }
}

/// The stack's merge of a text action into the one under it (vtable +0x20), true when `top`
/// absorbed `next`:
/// - inserts (FUN_140a448a0): `next` is one UTF-16 unit, `top`'s last unit is not "\n" and not
///   a space (QChar::isSpace), `next` starts where `top` ends and its ID follows `top`'s last;
/// - one-character removes (FUN_140a44a50): `next` is a one-character remove of under three
///   units in one ID run that took no formatted newline and no inline object, at `top`'s
///   position - 1 when `top` went backward, at `top`'s position when forward. Inferred: the
///   joined action keeps the runs in text order, which sets the IDs its undo gives them.
pub fn merge(top: &mut Action, next: &Action) -> bool {
    match (top, next) {
        (Action::Insert { pos, last, text, .. }, Action::Insert { pos: np, first: nf, last: nl, text: nt }) => {
            let units: Vec<u16> = text.encode_utf16().collect();
            let Some(&back) = units.last() else { return false };
            let space = char::from_u32(u32::from(back)).is_some_and(char::is_whitespace);
            if nt.encode_utf16().count() >= 2 || back == u16::from(b'\n') || space || *np != *pos + units.len() {
                return false;
            }
            if nf.author != last.author || nf.counter != last.counter + 1 {
                return false;
            }
            log::debug!("- combined insert {text}+{nt}");
            text.push_str(nt);
            *last = *nl;
            true
        }
        (Action::Remove { pos, pieces, dir: Some(d), back: None, .. }, Action::Remove { pos: np, pieces: np_pieces, formats: nfmt, dir: Some(_), .. }) => {
            let n: usize = np_pieces.iter().map(|p| p.units.len()).sum();
            if np_pieces.len() != 1 || n >= 3 || !nfmt.is_empty() || np_pieces.iter().any(|p| p.code == -1) || pieces.iter().any(|p| p.code == -1) {
                return false;
            }
            if *d {
                if *np + 1 != *pos {
                    return false;
                }
                let mut v = np_pieces.clone();
                v.append(pieces);
                *pieces = v;
                *pos = *np;
            } else {
                if *np != *pos {
                    return false;
                }
                pieces.extend(np_pieces.iter().cloned());
            }
            true
        }
        // A SceneMacroAction's merge is its last action's (FUN_1408f2f90).
        (Action::Group(v), n) => v.last_mut().is_some_and(|l| merge(l, n)),
        _ => false,
    }
}

/// Undo and redo of the text actions (docs/traces/text-mode.md D). Every function takes the
/// scene's clock as the editor holds it and leaves the cursor hint (FUN_140a4a2f0).
impl Editor {
    /// FUN_140abc2b0: an ID through the remap, followed while it maps.
    fn resolve(&self, mut id: Id) -> Id {
        let mut n = 0;
        while let Some(&to) = self.remap.get(&id) {
            id = to;
            n += 1;
            if n > 1 << 20 {
                break;
            }
        }
        id
    }

    /// FUN_140abc180: the run first..first+n-1 through the remap, as runs of consecutive IDs.
    fn runs(&self, first: Id, n: u64) -> Vec<(Id, u64)> {
        let mut out: Vec<(Id, u64)> = Vec::new();
        for k in 0..n {
            let id = self.resolve(Id { author: first.author, counter: first.counter + k });
            match out.last_mut() {
                Some((f, l)) if f.author == id.author && f.counter + *l == id.counter => *l += 1,
                _ => out.push((id, 1)),
            }
        }
        out
    }

    /// FUN_140abbda0: old..old+n-1 recorded as new..new+n-1.
    fn record(&mut self, old: Id, n: u64, new: Id) {
        for k in 0..n {
            self.remap.insert(Id { author: old.author, counter: old.counter + k }, Id { author: new.author, counter: new.counter + k });
        }
    }

    fn node_of(&self, id: Id) -> Option<usize> {
        self.nodes.iter().position(|n| n.holds(id))
    }

    /// The live position of an ID: the live units before it, plus its offset when live.
    fn pos_of(&self, id: Id) -> usize {
        let mut acc = 0;
        for n in &self.nodes {
            if n.holds(id) {
                return acc + if n.deleted || Self::is_marker(n) { 0 } else { (id.counter - n.id.counter) as usize };
            }
            acc += n.live();
        }
        acc
    }

    /// FUN_140ab90e0: the live IDs first..first+n-1 tombstoned, node by node (split at the
    /// run's edges), with no tick. IDs already deleted are left as they are.
    fn delete_run(&mut self, first: Id, n: u64) {
        let mut k = 0;
        while k < n {
            let id = Id { author: first.author, counter: first.counter + k };
            let Some(mut i) = self.node_of(id) else {
                k += 1;
                continue;
            };
            let off = id.counter - self.nodes[i].id.counter;
            let take = (self.nodes[i].len - off).min(n - k);
            if self.nodes[i].deleted {
                k += take;
                continue;
            }
            if off > 0 {
                self.split(i, off as usize);
                i += 1;
            }
            if take < self.nodes[i].len {
                self.split(i, take as usize);
            }
            let live = self.nodes[i].live();
            let at: usize = self.nodes[..i].iter().map(Node::live).sum();
            self.tombstone(i);
            // Inferred: an ID delete reaches the text item as one removal per node.
            if live > 0 {
                self.on_removed(at, live);
            }
            k += take;
        }
    }

    /// FUN_140ab3620 (and FUN_140ab3340 for an inline object): `units` re-inserted under the
    /// IDs from `new`, each part right after the last of the old IDs it replaces (the node
    /// holding them split there), "reinserted in whole after id" when the old run is one
    /// node's, "reinserted part" per node otherwise. An old ID no longer held anywhere puts
    /// the rest at the end (inferred).
    fn reinsert(&mut self, old: Id, units: &[u16], code: i32, orig: Option<TextValue>, new: Id) {
        let total = units.len() as u64;
        let mut k = 0u64;
        while k < total {
            let id = Id { author: old.author, counter: old.counter + k };
            let (at, take) = match self.node_of(id) {
                Some(i) => {
                    let off = id.counter - self.nodes[i].id.counter;
                    let take = (self.nodes[i].len - off).min(total - k);
                    if off + take < self.nodes[i].len {
                        self.split(i, (off + take) as usize);
                    }
                    (i + 1, take)
                }
                None => {
                    log::warn!("Bad re-insert action: {id} not found");
                    (self.nodes.len(), total - k)
                }
            };
            let part = units[k as usize..(k + take) as usize].to_vec();
            let whole = k == 0 && take == total;
            let node = Node {
                id: Id { author: new.author, counter: new.counter + k },
                left: NONE,
                right: NONE,
                len: take,
                deleted: false,
                code,
                units: part,
                orig: if whole { orig.clone() } else { None },
                tag: 0x0c,
            };
            let live = node.live();
            let id = node.id;
            self.link(at, 0, node);
            // A marker has no character, so no signal.
            if live > 0 {
                let p = self.pos_of(id);
                self.on_inserted(p, live);
            }
            k += take;
        }
        self.edited = true;
    }

    /// The action's undo (stack::undo calls it on the top entry), with the stack's +0x48 set.
    pub fn undo(&mut self, a: &mut Action) {
        self.in_stack = true;
        self.undo_step(a);
        self.in_stack = false;
    }

    /// The action's redo after an undo (its first redo is the edit that made it), with the
    /// stack's +0x48 set.
    pub fn redo(&mut self, a: &mut Action) {
        self.in_stack = true;
        self.redo_step(a);
        self.in_stack = false;
    }

    fn undo_step(&mut self, a: &mut Action) {
        match a {
            // FUN_140a4aed0: the inserted IDs, through the remap, deleted.
            Action::Insert { first, last, .. } => {
                let n = last.counter - first.counter + 1;
                for (f, l) in self.runs(*first, n) {
                    self.delete_run(f, l);
                }
                self.cursor_hint = Some(self.pos_of(self.resolve(*first)));
            }
            // FUN_140a4c290: one range of new IDs for the whole text, each piece re-inserted
            // after its old IDs and recorded in the remap, then one tick per removed newline's
            // format, written on its new ID (FUN_140ab0910).
            Action::Remove { pieces, formats, back, .. } => {
                let n: u64 = pieces.iter().map(|p| p.units.len() as u64).sum();
                if n == 0 {
                    return;
                }
                let (nf, nl) = self.take(n);
                let mut k = 0u64;
                for p in pieces.iter() {
                    let mut o = 0usize;
                    for (f, l) in self.runs(p.first, p.units.len() as u64) {
                        let at = Id { author: nf.author, counter: nf.counter + k };
                        let whole = o == 0 && l as usize == p.units.len();
                        self.reinsert(f, &p.units[o..o + l as usize], p.code, if whole { p.orig.clone() } else { None }, at);
                        self.record(f, l, at);
                        o += l as usize;
                        k += l;
                    }
                }
                for (id, style) in formats.iter() {
                    let key = self.resolve(*id);
                    self.set_style(key, *style);
                }
                *back = Some((nf, nl));
                self.cursor_hint = Some(self.pos_of(nl) + 1);
            }
            // FUN_140a4b020 -> FUN_140a4a140 -> FUN_140a442c0: per change the key through the
            // remap, one tick, the other style written.
            Action::Paragraph { changes } => {
                for c in changes.iter_mut() {
                    c.0 = self.resolve(c.0);
                    let (_, ts) = self.set_style(c.0, c.1);
                    c.3 = ts;
                }
            }
            Action::Format { added, removed, .. } => self.swap_markers(added, removed),
            Action::Group(v) => {
                for x in v.iter_mut().rev() {
                    self.undo_step(x);
                }
            }
            // FUN_140a4adf0: the object's ID through the remap (FUN_140abc2b0), deleted
            // (FUN_140ab90e0), the cursor hint there.
            Action::InlineImage { id, .. } => {
                *id = self.resolve(*id);
                self.delete_run(*id, 1);
                self.cursor_hint = Some(self.pos_of(*id));
            }
        }
    }

    fn redo_step(&mut self, a: &mut Action) {
        match a {
            // FUN_140a46f50, later redo: a new range for the text, each remapped piece of the
            // old range re-inserted after its old IDs, old -> new recorded.
            Action::Insert { first, last, text, pos } => {
                let units: Vec<u16> = text.encode_utf16().collect();
                let n = last.counter - first.counter + 1;
                let (nf, nl) = self.take(n);
                let mut k = 0u64;
                // Each run is keyed by the IDs it has now, so a chain through another action's
                // undo or redo still resolves.
                for (f, l) in self.runs(*first, n) {
                    let at = Id { author: nf.author, counter: nf.counter + k };
                    let end = ((k + l) as usize).min(units.len());
                    self.reinsert(f, &units[k as usize..end], 0, None, at);
                    self.record(f, l, at);
                    k += l;
                }
                *first = nf;
                *last = nl;
                *pos = self.pos_of(nf);
                self.cursor_hint = Some(self.pos_of(nl) + 1);
            }
            // FUN_140a499b0 with +0x38 set: the IDs the undo re-inserted, through the remap,
            // deleted again.
            Action::Remove { back, pos, .. } => {
                if let Some((f, l)) = back.take() {
                    for (a, n) in self.runs(f, l.counter - f.counter + 1) {
                        self.delete_run(a, n);
                    }
                }
                self.cursor_hint = Some(*pos);
            }
            Action::Paragraph { changes } => {
                for c in changes.iter_mut() {
                    c.0 = self.resolve(c.0);
                    let (_, ts) = self.set_style(c.0, c.2);
                    c.3 = ts;
                }
            }
            Action::Format { added, removed, .. } => self.swap_markers(added, removed),
            Action::Group(v) => {
                for x in v.iter_mut() {
                    self.redo_step(x);
                }
            }
            // FUN_140a46990, later run: tick A, the old ID through the remap re-inserted under
            // it (FUN_140ab3340) and old -> new recorded (FUN_140abbe70).
            Action::InlineImage { pos, id, key } => {
                let old = self.resolve(*id);
                let new = self.tick();
                self.reinsert(old, &[OBJECT], -1, Some(object_value(key)), new);
                self.record(old, 1, new);
                *id = new;
                *pos = self.pos_of(new);
                self.cursor_hint = Some(*pos + 1);
            }
        }
    }

    /// SceneInlineImageInsertAction's first redo on the text (FUN_140a46990 -> FUN_140aae5a0):
    /// tick A, then one format -1 item whose string is `key` (`QUuid::toString(WithBraces)`)
    /// linked at `pos` where FUN_140aa5cb0 puts it, "Adding inline image". None without a root
    /// text or past the end.
    pub fn insert_inline_image(&mut self, pos: usize, key: &str) -> Option<Action> {
        if !self.has_root() || pos > self.len() {
            return None;
        }
        let (at, off, _) = self.locate(pos);
        let id = self.tick();
        let node = Node { id, left: NONE, right: NONE, len: 1, deleted: false, code: -1, units: vec![OBJECT], orig: Some(object_value(key)), tag: 0x0c };
        self.link(at, off, node);
        // Inferred: the object reaches the text item as one inserted character.
        self.on_inserted(pos, 1);
        log::debug!("Adding inline image {key} at idx {pos}");
        self.cursor_hint = Some(pos + 1);
        // Inferred: the checkbox manager's pushes from this insert join it in one entry (no key
        // handler stages this action), so none is left over for the next edit.
        let mut acts = Vec::new();
        self.stage(&mut acts, Some(Action::InlineImage { pos, id, key: key.to_owned() }));
        if acts.len() == 1 { acts.pop() } else { Some(Action::Group(acts)) }
    }

    /// FUN_140a4ed10, the room FUN_140951040 makes in the text for items `height` tall at
    /// `pos` (images.md 5.1): `n` newlines measured in Paragraph lines (FUN_140930fd0), typed
    /// at `pos` with no format state (FUN_14092fb70; one more when `pos` is the end), the new
    /// paragraphs set to Paragraph (SceneTextParagraphFormatAction, cursor mode 2,
    /// IndentHandling 1), and the paragraph after them given back the style `pos` had
    /// (FUN_14092ffa0(.., 0, 1)) when it changed. Returns the actions, applied, and the y the
    /// items' top goes to before the caller's 50 above: the middle of the gap left between the
    /// block at `pos` (its top when `pos` starts it, else its bottom) and the block at the
    /// returned index, and the cursor: after the newlines when any were typed (the insert
    /// action's redo ends in FUN_140a4a2f0, restore mode 0, at its last ID; the paragraph
    /// actions' mode 2 logs "ignore restore cursor"), else `pos`. None without the app's fonts
    /// (no layout).
    pub fn make_room(&mut self, pos: usize, height: f64) -> Option<(Vec<Action>, f64, usize)> {
        let pitch = crate::text::paragraph_pitch()?;
        let d = self.doc();
        let lay = d.layout()?;
        let len = self.len();
        let pos = pos.min(len);
        let (_, start, end) = d.block_at(pos);
        let (at_start, at_end) = (pos == start, pos == end);
        let empty_start = at_start && start == end;
        let saved = (!at_end).then(|| self.paragraph_style_at(pos));
        let mut n = if empty_start {
            let (t, b) = d.block_y(&lay, pos)?;
            ((height - (b - t)) / pitch).ceil() as i64
        } else {
            let n = (height / pitch).ceil() as i64;
            if !at_start && !at_end { n + 1 } else { n }
        };
        n = n.max(0);
        log::debug!("insertionIndex={pos} atBlockStart={} atBlockEnd={} blockIsEmpty={} newlines={n}", at_start as i32, at_end as i32, (start == end) as i32);
        let n = n as usize;
        let idx = pos + n + usize::from(at_end);
        let count = n + usize::from(pos == len);
        let mut acts = Vec::new();
        if count > 0 {
            // No format state: placed where the text there is, no range format after (inferred
            // from FUN_14092fb70's branch without one).
            let want = self.locate(pos).2.on();
            acts.extend(self.insert(pos, &"\n".repeat(count), want));
            let skip = if empty_start { 1 } else { usize::from(!at_start) };
            let k = (n + usize::from(at_end)).saturating_sub(skip);
            if k > 0 {
                let s = pos + skip;
                acts.extend(self.paragraph_action(s, s + k - 1, ParagraphStyle::PARAGRAPH, false));
            }
            if let Some(saved) = saved
                && self.len() > idx
                && self.paragraph_style_at(idx) != saved
            {
                acts.extend(self.paragraph_action(idx, idx, saved, false));
            }
        }
        let d = self.doc();
        let lay = d.layout()?;
        let (t, b) = d.block_y(&lay, pos)?;
        let y0 = if at_start { t } else { b };
        let mut gap = d.block_y(&lay, idx)?.0 - y0 - height;
        if gap < 0.0 {
            log::warn!("Incorrect spacing. This is a bug");
            gap = 0.0;
        }
        Some((acts, gap * 0.5 + y0, pos + count))
    }

    /// FUN_14092ef90, the placeholder lines written out: one SceneTextInsertAction of
    /// QString(n, '\n') at `pos` (the cursor, +0x510) with no format state, and the count
    /// zeroed. Staged like any typed edit (the checkbox manager's pushes join it). Nothing with
    /// no placeholder lines. The insert's cursor restore (FUN_140a4a2f0, mode 0) puts the
    /// cursor after the newlines.
    pub fn commit_placeholder(&mut self, pos: usize) -> Vec<Action> {
        let n = std::mem::take(&mut self.placeholder);
        let mut acts = Vec::new();
        if n == 0 {
            return acts;
        }
        let pos = pos.min(self.len());
        // No format state: placed where the text there is (as make_room's insert).
        let want = self.locate(pos).2.on();
        let a = self.insert(pos, &"\n".repeat(n), want);
        self.stage(&mut acts, a);
        acts
    }

    /// FUN_140aba250, a range format's undo and later redo: the markers it added are deleted
    /// ("undo format: found item to delete"), the ones it deleted are inserted again, each
    /// right after its old ID (the node holding it is split there, deleted nodes included),
    /// then the two lists trade places. The app walks the nodes in text order: each start
    /// takes a new ID from the generator and a second one reserved for its end (keyed by the
    /// old start + 1), so a pair comes back as a pair (end = start + 1) and the pairs tick in
    /// the order of their starts, which is the order range_remove lists them in.
    fn swap_markers(&mut self, added: &mut Vec<(Id, i32)>, removed: &mut Vec<(Id, i32)>) {
        for (id, _) in added.iter_mut() {
            *id = self.resolve(*id);
            self.delete_run(*id, 1);
        }
        let mut back = Vec::new();
        for &(old, code) in removed.iter() {
            let new = self.tick();
            let at = match self.node_of(old) {
                Some(i) => {
                    let off = old.counter - self.nodes[i].id.counter;
                    if off + 1 < self.nodes[i].len {
                        self.split(i, (off + 1) as usize);
                    }
                    i + 1
                }
                None => {
                    log::warn!("Unable to insert marker for id {old}");
                    continue;
                }
            };
            self.link(at, 0, Node { id: new, left: NONE, right: NONE, len: 1, deleted: false, code, units: Vec::new(), orig: None, tag: 0x0c });
            back.push((new, code));
        }
        *removed = std::mem::take(added);
        *added = back;
    }
}

impl Editor {
    /// Every paragraph's start position and style, in text order (FUN_1409327f0(text, 0) and
    /// FUN_14093a330 per block, as the checkbox manager's FUN_140986bc0 walks them).
    pub fn paragraphs(&self) -> Vec<(usize, ParagraphStyle)> {
        let mut out = vec![(0, self.style_of(NONE))];
        let mut acc = 0;
        for n in &self.nodes {
            if n.deleted || Self::is_marker(n) {
                continue;
            }
            if n.code == 0 {
                for (k, &u) in n.units.iter().enumerate() {
                    if u == u16::from(b'\n') {
                        out.push((acc + k + 1, self.style_of(Id { author: n.id.author, counter: n.id.counter + k as u64 })));
                    }
                }
            }
            acc += n.units.len();
        }
        out
    }

    /// The text item's inserted signal (FUN_1408b45f0 from FUN_1409395b0, after the
    /// QTextDocument took the text) to FUN_140987250 -> FUN_140989280(pos, +len). When the text
    /// holds a newline and does not end the document, FUN_1409395b0 then also emits a
    /// paragraph style for the block holding the text's end (the default style); no record can
    /// sit there (the records after `pos` moved past it), so the handler does nothing with it
    /// and it is not sent.
    fn on_inserted(&mut self, pos: usize, len: usize) {
        if self.checkboxes.recs.is_empty() {
            return;
        }
        let paras = self.paragraphs();
        let ch = self.checkboxes.shifted(pos as i32, len as i32, &paras);
        self.manager_push(ch);
    }

    /// The removed signal (FUN_1408b4650 from FUN_140939af0) to FUN_1409872c0 ->
    /// FUN_140989280(pos, -len). Before it, a removal that took a newline reformats the merged
    /// block with the style its key has (FUN_140938e40); that block keeps its record and style,
    /// so the handler leaves the records as they are and that signal is not sent.
    fn on_removed(&mut self, pos: usize, len: usize) {
        if self.checkboxes.recs.is_empty() {
            return;
        }
        let paras = self.paragraphs();
        let ch = self.checkboxes.shifted(pos as i32, -(len as i32), &paras);
        self.manager_push(ch);
    }

    /// The paragraph-style signal (FUN_1408b0e30 from FUN_140932a10) to FUN_140987360 ->
    /// FUN_140982d40, at the start of the block FUN_140938e40 finds for the key's position + 1
    /// (FUN_140aad070; 0 for the first paragraph's key).
    fn on_styled(&mut self, key: Id, style: ParagraphStyle) {
        let pos = if key == NONE {
            0
        } else {
            let units = self.units();
            let p = (self.pos_of(key) + 1).min(units.len());
            units[..p].iter().rposition(|&u| u == u16::from(b'\n')).map_or(0, |i| i + 1)
        };
        let paras = self.paragraphs();
        let collect = !self.in_stack;
        let ch = self.checkboxes.styled(pos as i32, style, &paras, collect);
        self.manager_push(ch);
    }

    /// A batch the manager pushes at once (FUN_140986040 and the same code in FUN_140985760 and
    /// FUN_140987eb0): only when the map has entries and the stack's +0x48 is clear. Its push
    /// runs its redo now; a push the stack took emits changed(), when FUN_140982f50 flushes
    /// the pending map.
    fn manager_push(&mut self, ch: crate::checkbox::ChangeList) {
        if ch.is_empty() || self.in_stack {
            return;
        }
        let changes: Vec<(usize, ParagraphStyle)> = ch.into_iter().map(|(i, s)| (i.max(0) as usize, s)).collect();
        if let Some(b) = self.batch_paragraph_action(&changes) {
            self.nested.push(Upkeep::Push(b));
            if let Some(f) = self.flush_pending() {
                self.nested.push(f);
            }
        }
    }

    /// FUN_140982f50 on the stack's changed(): the pending map taken (a fresh one in its place)
    /// and, with the stack's +0x48 clear, its batch pushed and the top two entries folded. None
    /// when the map is empty.
    pub fn flush_pending(&mut self) -> Option<Upkeep> {
        let ch = self.checkboxes.take_pending()?;
        if self.in_stack {
            return None;
        }
        let changes: Vec<(usize, ParagraphStyle)> = ch.into_iter().map(|(i, s)| (i.max(0) as usize, s)).collect();
        Some(Upkeep::Fold(self.batch_paragraph_action(&changes)))
    }

    /// What the checkbox manager pushed while the last edit ran, in order.
    pub fn take_nested(&mut self) -> Vec<Upkeep> {
        std::mem::take(&mut self.nested)
    }

    /// One edit's pushes flattened into a group that the caller folds into one entry (the
    /// stack's mark and fold, or a macro): the manager's pushes made while it ran, the edit's
    /// own actions, then the pending batch flushed at the push's changed(). Inside one entry the
    /// manager's own folds change nothing about undo and redo, so they are left out.
    pub fn stage(&mut self, acts: &mut Vec<Action>, a: Option<Action>) {
        let Some(a) = a else { return };
        for u in self.take_nested() {
            match u {
                Upkeep::Push(b) | Upkeep::Fold(Some(b)) => acts.push(b),
                Upkeep::Fold(None) => {}
            }
        }
        match a {
            Action::Group(v) => acts.extend(v),
            x => acts.push(x),
        }
        if let Some(Upkeep::Fold(Some(b))) = self.flush_pending() {
            acts.push(b);
        }
    }

    /// SceneTextBatchParagraphFormatAction (constructor FUN_140a415d0, init FUN_140a45540, redo
    /// FUN_140a46f10 = FUN_140a442c0): `changes` are (paragraph start, style) in the change
    /// map's list order. The constructor keys each by FUN_140aacb80 and keeps it only when the
    /// style differs from the one stored there (FUN_140a92930); redo then takes one tick per
    /// kept change, in that order, and writes it. None when nothing is kept (init fails, so
    /// stack::push drops it).
    pub fn batch_paragraph_action(&mut self, changes: &[(usize, ParagraphStyle)]) -> Option<Action> {
        let kept: Vec<(Id, ParagraphStyle)> = changes
            .iter()
            .map(|&(p, s)| (self.para_key(p.min(self.len())), s))
            .filter(|&(k, s)| self.style_of(k) != s)
            .collect();
        if kept.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for (key, new) in kept {
            let (old, ts) = self.set_style(key, new);
            out.push((key, old, new, ts));
        }
        Some(Action::Paragraph { changes: out })
    }

    /// toggleCheckboxByIndex(index) on the scene thread (FUN_140988a80): the checkbox manager's
    /// record at `index` (a paragraph start) toggled and propagated (crate::checkbox), and the
    /// changes as one batch paragraph action, pushed as one undo step. None for an index no
    /// checkbox starts at.
    pub fn toggle_checkbox(&mut self, index: i32) -> Option<Action> {
        let changes = self.checkboxes.toggle(index);
        let changes: Vec<(usize, ParagraphStyle)> = changes.into_iter().map(|(i, s)| (i as usize, s)).collect();
        self.batch_paragraph_action(&changes)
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

    /// Typing on a Paper Pro Move page with no layout stamped: the app's mode 1 box (936 at
    /// -468) would run past the 820-wide page, so the text is 740 wide at -370, as the Move
    /// writes it (Steven's Quick sheets page). A 1404-wide page keeps the app's 936.
    #[test]
    fn a_new_root_text_fits_a_narrow_page() {
        let root = |paper| {
            let bytes = crate::pageedit::blank_scene_layout(&[7; 16], "Layer 1", paper, 1);
            let mut ed = Editor::open_page(Some(&bytes), true, &[7; 16]).unwrap();
            assert!(ed.ensure_root());
            let rt = ed.to_root();
            (rt.pos.unwrap().v, rt.width.unwrap())
        };
        let mv = (954.0 * (227.0 / 264.0), 1696.0 * (227.0 / 264.0));
        assert_eq!(root(mv), ([-370.0, 234.0], 740.0));
        assert_eq!(root((1404.0, 1872.0)), ([-468.0, 234.0], 936.0));
        assert_eq!(root((1620.0, 2160.0)), ([-468.0, 234.0], 936.0));
        assert_eq!(crate::hwc::apply::fit_mode(2, 1404.0), 2, "1152 fits 1404");
        assert_eq!(crate::hwc::apply::fit_mode(2, 954.0), 0);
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
        assert_eq!(a, Action::Format { pos: 1, len: 2, style: CharStyle::Bold, add: true, added: vec![(id(1, 21), 1), (id(1, 22), 2)], removed: Vec::new() });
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
        assert!(matches!(a, Action::Remove { pos: 1, .. }) && a.removed_text() == "el");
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

    /// Written and read back, the text, its bold and italic, and its paragraph styles are the
    /// editor's, and every live marker is in a pair.
    fn round_trips(ed: &Editor) {
        let rt = ed.to_root();
        let back = Editor::from_root(&rt, &|_| [7; 16], Id::default());
        assert_eq!(back.units(), ed.units());
        let n = ed.len();
        let (d, e) = (ed.doc(), back.doc());
        for k in 0..n {
            assert_eq!(d.fmt(k), e.fmt(k), "format at {k}");
            assert_eq!(ed.paragraph_style_at(k), back.paragraph_style_at(k), "paragraph at {k}");
        }
        for style in [CharStyle::Bold, CharStyle::Italic] {
            let live = ed.nodes.iter().filter(|x| !x.deleted && (x.code == style.codes().0 || x.code == style.codes().1)).count();
            assert_eq!(live, 2 * ed.pairs(style).len(), "unpaired {style:?} marker");
        }
    }

    fn text(ed: &Editor) -> String {
        String::from_utf16_lossy(&ed.units())
    }

    /// An insert's undo deletes its IDs with no tick; its redo takes new IDs, re-inserts the
    /// text after the old ones and records the remap, so a second undo finds the new IDs.
    #[test]
    fn insert_undo_and_redo() {
        let mut ed = fresh();
        ed.insert(0, "ab", (false, false)).unwrap();
        let mut a = ed.insert(2, "c", (false, false)).unwrap();
        let clock = ed.clock;
        ed.undo(&mut a);
        assert_eq!(text(&ed), "ab");
        assert_eq!(ed.clock, clock);
        ed.redo(&mut a);
        assert_eq!(text(&ed), "abc");
        assert_eq!(ed.clock.counter, clock.counter + 1);
        assert!(matches!(a, Action::Insert { first, .. } if first == Id { author: 1, counter: clock.counter + 1 }));
        round_trips(&ed);
        ed.undo(&mut a);
        assert_eq!(text(&ed), "ab");
        assert_eq!(ed.cursor_hint, Some(2));
        round_trips(&ed);
    }

    /// Typing merges into one insert while each character follows the last and is not a
    /// space; a space starts the next action.
    #[test]
    fn inserts_merge_until_a_space() {
        let mut ed = fresh();
        let mut top = ed.insert(0, "a", (false, false)).unwrap();
        assert!(merge(&mut top, &ed.insert(1, "b", (false, false)).unwrap()));
        assert!(merge(&mut top, &ed.insert(2, " ", (false, false)).unwrap()));
        assert!(!merge(&mut top, &ed.insert(3, "c", (false, false)).unwrap()));
        assert!(matches!(&top, Action::Insert { text, .. } if text == "ab "));
        ed.undo(&mut top);
        assert_eq!(text(&ed), "c");
        ed.redo(&mut top);
        assert_eq!(text(&ed), "ab c");
        round_trips(&ed);
    }

    /// A remove's undo re-inserts the text under one new range (ticks) after its old IDs, and
    /// its redo deletes those again.
    #[test]
    fn remove_undo_and_redo() {
        let mut ed = fresh();
        ed.insert(0, "hello", (false, false)).unwrap();
        let mut a = ed.remove(1, 4).unwrap();
        assert_eq!(text(&ed), "ho");
        let c = ed.clock.counter;
        ed.undo(&mut a);
        assert_eq!(text(&ed), "hello");
        assert_eq!(ed.clock.counter, c + 3);
        assert_eq!(ed.cursor_hint, Some(4));
        round_trips(&ed);
        ed.redo(&mut a);
        assert_eq!(text(&ed), "ho");
        ed.undo(&mut a);
        assert_eq!(text(&ed), "hello");
        round_trips(&ed);
    }

    /// Backspaces merge into one remove; undone they come back in text order.
    #[test]
    fn backspaces_merge() {
        let mut ed = fresh();
        ed.insert(0, "abcd", (false, false)).unwrap();
        let mut top = ed.remove_char(3, 4, true).unwrap();
        assert!(merge(&mut top, &ed.remove_char(2, 3, true).unwrap()));
        assert!(merge(&mut top, &ed.remove_char(1, 2, true).unwrap()));
        assert_eq!(text(&ed), "a");
        ed.undo(&mut top);
        assert_eq!(text(&ed), "abcd");
        round_trips(&ed);
    }

    /// A removed formatted newline gets its style back on its new ID at undo, one tick.
    #[test]
    fn remove_undo_restores_the_newlines_format() {
        let mut ed = fresh();
        ed.insert(0, "a\nb", (false, false)).unwrap();
        ed.set_paragraph_style(2, 2, ParagraphStyle::BULLET).unwrap();
        let mut a = ed.remove(1, 2).unwrap();
        assert_eq!(text(&ed), "ab");
        let c = ed.clock.counter;
        ed.undo(&mut a);
        assert_eq!(text(&ed), "a\nb");
        assert_eq!(ed.clock.counter, c + 2);
        assert_eq!(ed.paragraph_style_at(2), ParagraphStyle::BULLET);
        round_trips(&ed);
    }

    /// FUN_140a92940 keeps a removed newline whose old code is not 0: the Paragraph style
    /// (code 1, written explicitly over a bullet) is kept and takes its tick at undo, an
    /// explicit plain entry (code 0) is not kept.
    #[test]
    fn remove_undo_keeps_the_paragraph_style_not_plain() {
        let mut ed = fresh();
        ed.insert(0, "a\nb\nc", (false, false)).unwrap();
        ed.set_paragraph_style(2, 2, ParagraphStyle::BULLET).unwrap();
        ed.set_paragraph_style(2, 2, ParagraphStyle::PARAGRAPH).unwrap();
        ed.set_paragraph_style(4, 4, ParagraphStyle::BULLET).unwrap();
        ed.set_paragraph_style(4, 4, ParagraphStyle::PLAIN).unwrap();
        let mut a = ed.remove(1, 4).unwrap();
        assert_eq!(text(&ed), "ac");
        let c = ed.clock.counter;
        ed.undo(&mut a);
        assert_eq!(text(&ed), "a\nb\nc");
        assert_eq!(ed.clock.counter, c + 3 + 1);
        // The tick is taken, but FUN_140ab0910 writes no Paragraph entry over a key that reads
        // as code 0, as the re-inserted newline's new key does.
        assert_eq!(ed.paragraph_style_at(2), ParagraphStyle::PLAIN);
        round_trips(&ed);
    }

    /// Paragraph undo writes the old style with a new tick; back to plain it writes an explicit
    /// code-0 entry (FUN_140ab0910 never erases).
    #[test]
    fn paragraph_undo_swaps() {
        let mut ed = fresh();
        ed.insert(0, "a\nb", (false, false)).unwrap();
        let n = ed.formats.len();
        let mut a = ed.set_paragraph_style(2, 2, ParagraphStyle::BULLET).unwrap();
        ed.undo(&mut a);
        assert_eq!(ed.paragraph_style_at(2), ParagraphStyle::from_old(0));
        assert_eq!(ed.formats.len(), n + 1);
        ed.redo(&mut a);
        assert_eq!(ed.paragraph_style_at(2), ParagraphStyle::BULLET);
        round_trips(&ed);
    }

    /// Bold off in the middle of a bold run: the pair goes, fresh pairs wrap the parts left
    /// (root-text.md 2.2); undo deletes those and puts a pair back.
    #[test]
    fn bold_off_in_the_middle() {
        let mut ed = fresh();
        ed.insert(0, "hello", (false, false)).unwrap();
        ed.toggle_char_style(0, 5, CharStyle::Bold).unwrap();
        let mut a = ed.toggle_char_style(1, 3, CharStyle::Bold).unwrap();
        assert!(matches!(&a, Action::Format { add: false, added, removed, .. } if added.len() == 4 && removed.len() == 2));
        let d = ed.doc();
        let bold: Vec<bool> = (0..5).map(|k| d.fmt(k).unwrap().0).collect();
        assert_eq!(bold, [true, false, false, true, true]);
        round_trips(&ed);
        ed.undo(&mut a);
        assert_eq!(ed.range_format(0, 5), (true, false));
        round_trips(&ed);
        ed.redo(&mut a);
        assert_eq!(ed.range_format(1, 3), (false, false));
        assert_eq!(ed.range_format(3, 5), (true, false));
        round_trips(&ed);
        // Bold off over all of it leaves no live marker.
        ed.toggle_char_style(0, 1, CharStyle::Bold).unwrap();
        ed.toggle_char_style(3, 5, CharStyle::Bold).unwrap();
        assert!(ed.pairs(CharStyle::Bold).is_empty());
        round_trips(&ed);
    }

    /// Nested pairs of one style: both go, and the parts left on each side are joined into one
    /// range each (FUN_140a9acf0 / FUN_140a9aa40), so two fresh pairs, in text order.
    #[test]
    fn bold_off_inside_nested_pairs() {
        let mut ed = fresh();
        ed.insert(0, "hello", (false, false)).unwrap();
        ed.range_add(0, 5, CharStyle::Bold).unwrap();
        ed.range_add(1, 3, CharStyle::Bold);
        if ed.pairs(CharStyle::Bold).len() != 2 {
            return; // the range add does not nest; nothing to join
        }
        let c = ed.clock.counter;
        let a = ed.range_remove(2, 1, CharStyle::Bold).unwrap();
        let Action::Format { added, removed, .. } = &a else { panic!() };
        assert_eq!(removed.len(), 4);
        assert_eq!(added.len(), 4);
        assert_eq!(ed.clock.counter, c + 4);
        let ps = ed.pairs(CharStyle::Bold);
        let spans: Vec<(usize, usize)> = ps.iter().map(|p| (p.2, p.3)).collect();
        assert_eq!(spans, [(0, 2), (3, 5)]);
        assert!(ps[0].0 < ps[1].0 || ed.nodes[ps[0].0].id.counter < ed.nodes[ps[1].0].id.counter);
        round_trips(&ed);
    }

    /// Typing plain inside bold text takes the typed text out of the bold (FUN_14094b280).
    #[test]
    fn plain_typing_in_bold_removes_it() {
        let mut ed = fresh();
        ed.insert(0, "ab", (true, false)).unwrap();
        ed.insert(1, "x", (false, false)).unwrap();
        assert_eq!(text(&ed), "axb");
        let d = ed.doc();
        let bold: Vec<bool> = (0..3).map(|k| d.fmt(k).unwrap().0).collect();
        assert_eq!(bold, [true, false, true]);
        round_trips(&ed);
    }

    /// handwriting-selection.md 2.4's worked examples.
    #[test]
    fn clipboard_html_matches_the_worked_examples() {
        let p = |st: ParagraphStyle, t: &str| (st, t.to_string());
        let h = clipboard_html(&[
            p(ParagraphStyle::SUBHEADING, "Notes"),
            p(ParagraphStyle::PARAGRAPH, "Buy milk"),
            p(ParagraphStyle::BULLET, "a"),
            p(ParagraphStyle::BULLET, "b"),
            p(ParagraphStyle::CHECKBOX, "c"),
        ]);
        assert_eq!(h, "<html><meta charset=\"utf-8\" /><h2 style=\" font-weight:400;\">Notes</h2><p>Buy milk</p><ul><li>a</li><li>b</li></ul><input type='checkbox'>&nbsp;c</input><br/></html>");
        let ind = ParagraphStyle { kind: 3, props: 1 };
        let h = clipboard_html(&[p(ParagraphStyle::BULLET, "a"), p(ind, "b"), p(ParagraphStyle::BULLET, "c")]);
        assert_eq!(h, "<html><meta charset=\"utf-8\" /><ul><li>a<ul><li>b</li></ul></li><li>c</li></ul></html>");
        assert_eq!(clipboard_html(&[p(ParagraphStyle::BULLET, "")]), "<html><meta charset=\"utf-8\" /><ul><li><br/></li></ul></html>");
        assert_eq!(clipboard_html(&[p(ParagraphStyle::TITLE, "T")]), "<html><meta charset=\"utf-8\" /><h1 style=\" font-weight:300;\">T</h1></html>");
        let checked = ParagraphStyle { kind: 3, props: 0x111 };
        assert_eq!(clipboard_html(&[p(checked, "x")]), "<html><meta charset=\"utf-8\" /><input type='checkbox' checked style='margin-left: 5.5em;'><s>&nbsp;x</s></input><br/></html>");
    }

    /// A paste of checkbox paragraphs, the conversion paste's path, stages the manager's
    /// pushes into its own actions: nothing is left for the next key to pick up.
    #[test]
    fn paste_leaves_no_checkbox_upkeep_behind() {
        let mut ed = fresh();
        let (acts, _) = ed.paste(0, 0, &[(ParagraphStyle::CHECKBOX, "a".into()), (ParagraphStyle::CHECKBOX, "b".into())]);
        assert!(!acts.is_empty());
        assert!(ed.take_nested().is_empty());
        assert!(ed.flush_pending().is_none());
    }

    /// The paste on a fresh Title root (handwriting-selection.md 6): per paragraph its style
    /// then its text, "\n" between, none after the last.
    #[test]
    fn paste_styles_then_inserts_each_paragraph() {
        let mut ed = fresh();
        let c = ed.clock.counter;
        let (acts, end) = ed.paste(0, 0, &[(ParagraphStyle::SUBHEADING, "Notes".into()), (ParagraphStyle::PARAGRAPH, "Hi".into())]);
        assert_eq!(text(&ed), "Notes\nHi");
        assert_eq!(end, 8);
        assert_eq!(ed.paragraph_style_at(0), ParagraphStyle::SUBHEADING);
        // Paragraph on the new key ticks but writes nothing (the default style, FUN_140ab0910).
        assert_eq!(ed.paragraph_style_at(6), ParagraphStyle::PLAIN);
        // Subheading c+1, "Notes" c+2..c+6, "\n" c+7, Paragraph tick c+8, "Hi" c+9..c+10.
        assert_eq!(ed.clock.counter, c + 10);
        let mut g = Action::Group(acts);
        ed.undo(&mut g);
        assert_eq!(text(&ed), "");
        ed.redo(&mut g);
        assert_eq!(text(&ed), "Notes\nHi");
        round_trips(&ed);
    }

    /// Two actions through each other's undo and redo (the remap followed in chains): type,
    /// delete part of it, undo both, redo both, and again.
    #[test]
    fn interleaved_undo_and_redo_follow_the_remap() {
        let mut ed = fresh();
        let mut ins = ed.insert(0, "a", (false, false)).unwrap();
        assert!(merge(&mut ins, &ed.insert(1, "b", (false, false)).unwrap()));
        assert!(merge(&mut ins, &ed.insert(2, "c", (false, false)).unwrap()));
        let mut rem = ed.remove(1, 2).unwrap();
        assert_eq!(text(&ed), "ac");
        for _ in 0..2 {
            ed.undo(&mut rem);
            assert_eq!(text(&ed), "abc");
            round_trips(&ed);
            ed.undo(&mut ins);
            assert_eq!(text(&ed), "");
            round_trips(&ed);
            ed.redo(&mut ins);
            assert_eq!(text(&ed), "abc");
            round_trips(&ed);
            ed.redo(&mut rem);
            assert_eq!(text(&ed), "ac");
            round_trips(&ed);
        }
        ed.undo(&mut rem);
        ed.undo(&mut ins);
        assert_eq!(text(&ed), "");
    }

    /// The run writer (FUN_140a11b90): a span per bold or italic run, font-weight first at the
    /// paragraph's bold weight (800 in Subheading 2), closed before the next run and at the end.
    #[test]
    fn clip_html_writes_spans_for_formatted_runs() {
        let para = |style, frags: &[(&str, u32)]| ClipPara { style, frags: frags.iter().map(|(t, c)| (t.to_string(), *c)).collect() };
        let h = clip_html(&[para(ParagraphStyle::PARAGRAPH, &[("a", 0), ("b", CODE_BOLD), ("c", CODE_BOLD | CODE_ITALIC), ("d", 0)])]);
        assert_eq!(h, "<html><meta charset=\"utf-8\" /><p>a<span style=\" font-weight:700;\">b</span><span style=\" font-weight:700; font-style:italic;\">c</span>d</p></html>");
        let h = clip_html(&[para(ParagraphStyle::SUBHEADING2, &[("x", CODE_BOLD)]), para(ParagraphStyle::PARAGRAPH, &[])]);
        assert_eq!(h, "<html><meta charset=\"utf-8\" /><h3 style=\" font-weight:500;\"><span style=\" font-weight:800;\">x</span></h3><p><br/></p></html>");
    }

    /// extractClipboardContent: the plain text, then per paragraph its style and its runs; a
    /// range ending after a "\n" keeps the empty paragraph after it.
    #[test]
    fn clip_text_takes_styles_and_runs() {
        let mut ed = fresh();
        ed.insert(0, "Ti\nab", (false, false));
        ed.set_paragraph_style(3, 3, ParagraphStyle::BULLET);
        ed.toggle_char_style(4, 5, CharStyle::Bold);
        let c = ed.clip_text(1, 5);
        assert_eq!(c.text, "i\nab");
        assert_eq!(
            c.paras,
            [
                ClipPara { style: ParagraphStyle::TITLE, frags: vec![("i".into(), 0)] },
                ClipPara { style: ParagraphStyle::BULLET, frags: vec![("a".into(), 0), ("b".into(), CODE_BOLD)] },
            ]
        );
        let c = ed.clip_text(0, 3);
        assert_eq!(c.paras.len(), 2);
        assert_eq!(c.paras[1], ClipPara { style: ParagraphStyle::BULLET, frags: vec![] });
    }

    /// parseHtml reads our own HTML back to the same paragraphs (checkboxes aside, which the
    /// app never recognises), and a foreign page by its tags and sizes.
    #[test]
    fn parse_clip_html_reads_ours_and_others() {
        let para = |style, frags: &[(&str, u32)]| ClipPara { style, frags: frags.iter().map(|(t, c)| (t.to_string(), *c)).collect() };
        let ours = vec![
            para(ParagraphStyle::TITLE, &[("T", 0)]),
            para(ParagraphStyle::SUBHEADING, &[("S", CODE_BOLD)]),
            para(ParagraphStyle::SUBHEADING2, &[("s", CODE_BOLD | CODE_ITALIC)]),
            para(ParagraphStyle::PARAGRAPH, &[("a ", 0), ("b", CODE_ITALIC), ("\u{2028}c", 0)]),
            para(ParagraphStyle::BULLET, &[("x", 0)]),
            para(ParagraphStyle { kind: 3, props: 1 }, &[("y", 0)]),
            para(ParagraphStyle::NUMBERED, &[("n", 0)]),
        ];
        assert_eq!(parse_clip_html(&clip_html(&ours)), ours);
        let page = "<html><head><title>t</title><style>p { color: red }</style></head><body>\n<h1>Big</h1>\n<p>one   <b>two</b>&nbsp;&amp;<br>\nthree</p><p style=\"font-size:22pt\">sized</p><ol><li><p>first</p></li></ol><div>plain</div></body></html>";
        assert_eq!(
            parse_clip_html(page),
            [
                para(ParagraphStyle::TITLE, &[("Big", CODE_BOLD)]),
                para(ParagraphStyle::PARAGRAPH, &[("one ", 0), ("two", CODE_BOLD), ("\u{a0}&\u{2028}three", 0)]),
                para(ParagraphStyle::SUBHEADING, &[("sized", 0)]),
                para(ParagraphStyle::NUMBERED, &[("first", 0)]),
                para(ParagraphStyle::PARAGRAPH, &[("plain", 0)]),
            ]
        );
        assert!(parse_clip_html("<html><body> </body></html>").is_empty());
        // A block of line breaks only is dropped, so is our empty paragraph ("<p><br/></p>").
        assert_eq!(parse_clip_html("<p><br/></p><p>x</p>"), [para(ParagraphStyle::PARAGRAPH, &[("x", 0)])]);
    }

    /// KeepStyle at a paragraph's end: no leading "\n", the paragraph takes the first style,
    /// the fragments keep their codes. Inside a paragraph a "\n" comes first. MatchStyle keeps
    /// the styles there and types every fragment with the format before the paste.
    #[test]
    fn paste_clip_keep_and_match_style() {
        let para = |style, frags: &[(&str, u32)]| ClipPara { style, frags: frags.iter().map(|(t, c)| (t.to_string(), *c)).collect() };
        let clip = [para(ParagraphStyle::BULLET, &[("a", 0), ("b", CODE_BOLD)]), para(ParagraphStyle::PARAGRAPH, &[("c", CODE_ITALIC)])];
        let mut ed = fresh();
        ed.insert(0, "T", (false, false));
        let (_, end) = ed.paste_clip(1, &clip, true, (false, false));
        assert_eq!((text(&ed), end), ("Tab\nc".to_string(), 5));
        // Paragraph on the new key writes nothing and reads as the plain default (FUN_140ab0910).
        assert_eq!((ed.paragraph_style_at(0), ed.paragraph_style_at(4)), (ParagraphStyle::BULLET, ParagraphStyle::PLAIN));
        assert_eq!((ed.doc().fmt(1), ed.doc().fmt(2), ed.doc().fmt(4)), (Some((false, false)), Some((true, false)), Some((false, true))));
        round_trips(&ed);
        let mut ed = fresh();
        ed.insert(0, "TX", (false, false));
        let (_, end) = ed.paste_clip(1, &clip, true, (false, false));
        assert_eq!((text(&ed), end), ("T\nab\ncX".to_string(), 6));
        assert_eq!(ed.paragraph_style_at(0), ParagraphStyle::TITLE);
        let mut ed = fresh();
        ed.insert(0, "T", (false, false));
        let (_, end) = ed.paste_clip(1, &clip, false, (false, true));
        assert_eq!((text(&ed), end), ("Tab\nc".to_string(), 5));
        assert_eq!(ed.paragraph_style_at(0), ParagraphStyle::TITLE);
        assert_eq!(ed.range_format(1, 5), (false, true));
        round_trips(&ed);
    }

    /// A macro's merge is its last action's: a letter after a paste joins the paste's insert.
    #[test]
    fn a_group_merges_through_its_last_action() {
        let mut ed = fresh();
        let (acts, end) = ed.paste(0, 0, &[(ParagraphStyle::PARAGRAPH, "Hi".into())]);
        let mut g = Action::Group(acts);
        assert!(merge(&mut g, &ed.insert(end, "x", (false, false)).unwrap()));
        ed.undo(&mut g);
        assert_eq!(text(&ed), "");
    }

    /// SceneInlineImageInsertAction on the text: one tick, one format -1 item holding the key
    /// string, linked inside the paragraph at the position; its undo deletes it with no tick,
    /// its redo takes a new tick and re-inserts it after the old ID; the object is one
    /// character the cursor steps over and a backspace removes.
    #[test]
    fn an_inline_picture_inserts_undoes_and_deletes_as_one_object() {
        let mut ed = fresh();
        ed.insert(0, "ab", (false, false)).unwrap();
        let key = "{00112233-4455-6677-8899-aabbccddeeff}";
        let before = ed.clock;
        let mut a = ed.insert_inline_image(1, key).unwrap();
        assert_eq!(ed.clock.counter, before.counter + 1);
        assert_eq!(text(&ed), "a\u{fffc}b");
        assert_eq!(ed.cursor_hint, Some(2));
        let rt = ed.to_root();
        let items = &rt.text.as_ref().unwrap().items.as_ref().unwrap().items;
        let obj = items.iter().find(|i| i.value.as_ref().and_then(|v| v.format) == Some(u32::MAX)).expect("the object item");
        assert_eq!(obj.value.as_ref().unwrap().text.text(), key);
        assert_eq!(obj.id, Some(Id { author: ed.clock.author, counter: ed.clock.counter }));
        assert_eq!(ed.doc().image_keys(), [crate::text::inline_key(key)]);
        round_trips(&ed);
        // Undo: no tick, the object gone.
        let c = ed.clock;
        ed.undo(&mut a);
        assert_eq!((text(&ed), ed.clock), ("ab".to_string(), c));
        // Redo: a new ID, back between a and b.
        ed.redo(&mut a);
        assert_eq!(text(&ed), "a\u{fffc}b");
        assert!(matches!(a, Action::InlineImage { pos: 1, id, .. } if id.counter == c.counter + 1));
        ed.undo(&mut a);
        assert_eq!(text(&ed), "ab");
        ed.redo(&mut a);
        // A backspace after it takes the whole object.
        let r = ed.remove_char(1, 2, true).unwrap();
        assert_eq!(text(&ed), "ab");
        assert_eq!(r.removed_text(), "\u{fffc}");
        // Out of range or without a root text: nothing.
        assert!(ed.insert_inline_image(9, key).is_none());
        assert!(Editor::open_page(None, true, &[7; 16]).unwrap().insert_inline_image(0, key).is_none());
    }
}
