//! A page's scene held for editing: the CRDT sequences of its groups as the app keeps them in
//! memory, the local author and clock, the item edits the selection tool makes (delete,
//! reinsert, append), and the page file written back in the app's writer order
//! (docs/traces/selection.md). Addresses are reMarkable.exe 3.29.0.1804.
//!
//! Loading follows the reader: items are integrated per parent in block order
//! (crate::crdt, FUN_1408c95a0), so consecutive deleted runs join and a run another item lands
//! inside is split; initPage's setAuthor (FUN_1408a54e0) then registers this computer's author
//! UUID (FUN_140a96510: its index when the table has it, else the next index) and points the
//! tree clock at it (FUN_1408e5490), and the Conversion header's migration ID is set only when
//! it is still 0 (FUN_140a260a0). The clock's counter is the highest counter the reader saw:
//! item runs (FUN_1408e4220), tree moves (FUN_1408e4170) and the root text (FUN_1408e4600 from
//! FUN_140a794d0). Observed for those three; tree node IDs are included too (inferred, they are
//! taken from the same clock).
//!
//! Writing follows FUN_140a094e0 (docs/app/lines-format.md, block order): Uuid2Index,
//! Conversion, PageStats, SceneInfo, SceneImagesTable, every tree move sorted by ID, RootText,
//! every tree node sorted by ID (root first), then each node's items sorted by item ID with
//! FUN_140a98550, a deleted run as the block type of the item heading it with no value, or as
//! tag 0x08 version 1 when it has no value object (Node::to_block). Items keep the version they
//! were read with. APPROX: the header blocks and tree blocks are written from the fields as
//! read, not from the app's in-memory scene (the same bytes for a page the app wrote; a tablet page may
//! differ in fields the desktop writer adds or drops), and blocks this reader keeps raw (other
//! than the images table) are written after the items, where the app would not write them.

use crate::images::place::{self, Persisted, Picture};
use crate::lines::{self, Block, BlockBody, File, Id, Item, ItemValue, Sub};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::Arc;

/// A group item's block header (layers.rs add_node).
const GROUP_HEADER: (u8, u8, u8) = (lines::tag::GROUP_ITEM, 1, 1);

/// The item value kind of an image (SceneItemType 7).
pub const IMAGE_KIND: u8 = 7;

/// One node of a group's sequence: a live item, or a run of deleted IDs.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: Id,
    pub left: Id,
    pub right: Id,
    /// Deleted length: 0 for a live item, else the run's ID count.
    pub deleted: u32,
    pub value: Option<Sub<ItemValue>>,
    /// The item's bytes past its known fields, and its block header as read.
    pub extra: Vec<u8>,
    pub tag: u8,
    pub version: u8,
    pub min_version: u8,
    /// An image item's state as the app holds it (rect and transform in f64, IDs, the decoded
    /// picture), when its value reads; `value` holds its bytes, rewritten on each edit.
    pub image: Option<Box<place::Item>>,
}

impl Node {
    /// A live image item of `img` in the writer's form (block tag 0x0f, version 2, min 2,
    /// the value kind 7), with no ID yet.
    pub fn image(img: place::Item) -> Node {
        let mut n = Node {
            id: Id::default(),
            left: Id::default(),
            right: Id::default(),
            deleted: 0,
            value: None,
            extra: Vec::new(),
            tag: lines::tag::IMAGE_ITEM,
            version: 2,
            min_version: 2,
            image: Some(Box::new(img)),
        };
        n.sync_image();
        n
    }

    /// The image's value bytes written again from its state (FUN_1409a52d0).
    fn sync_image(&mut self) {
        if let Some(img) = &self.image {
            let extra = self.value.as_ref().map(|v| v.extra.clone()).unwrap_or_default();
            self.value = Some(Sub { v: ItemValue::Raw { kind: IMAGE_KIND, bytes: img.bytes() }, extra });
        }
    }

    /// The image item's state after `f`, its bytes rewritten.
    pub fn edit_image(&mut self, f: impl FnOnce(&mut place::Item)) {
        if let Some(img) = self.image.as_deref_mut() {
            f(img);
            self.sync_image();
        }
    }

    /// The run's last ID (FUN_1408c80c0).
    pub fn last(&self) -> Id {
        Id { author: self.id.author, counter: self.id.counter + u64::from(self.deleted.max(1)) - 1 }
    }
    fn holds(&self, x: Id) -> bool {
        self.id.author == x.author && self.id.counter <= x.counter && x.counter <= self.last().counter
    }
    pub fn live(&self) -> bool {
        self.deleted == 0
    }
    /// A group item (tag 0x04, version 1) with no value yet.
    fn group_item() -> Node {
        Node { id: Id::default(), left: Id::default(), right: Id::default(), deleted: 0, value: None, extra: Vec::new(), tag: GROUP_HEADER.0, version: GROUP_HEADER.1, min_version: GROUP_HEADER.2, image: None }
    }

    /// A deleted run of no value: the second half of a split run (FUN_1408d0ee0 builds it with
    /// the value slot +0x18 empty) is written as tag 0x08.
    fn tail_of(id: Id, left: Id, right: Id, deleted: u32) -> Node {
        Node { id, left, right, deleted, value: None, extra: Vec::new(), tag: lines::tag::TOMBSTONE_ITEM, version: 1, min_version: 1, image: None }
    }

    /// The item's block. The writer (FUN_140a094e0, 0x140a0a8xx) takes the kind from the item's
    /// value object and writes field 6 only for a live item. A delete (FUN_1408ce450) sets the
    /// deleted length and leaves the value object in place, and a join keeps the earlier run's
    /// object, so a deleted run goes out as the block type of the item that heads it (a deleted
    /// line as tag 0x05, as the tablets' pages hold them) with no value; only a run with no
    /// value object (read from tag 0x08, or a split tail) goes out as 0x08 version 1. A deleted
    /// line read as version 1 goes out as 2 (the line reader sets 2 once its points are
    /// converted, lines/store.rs).
    fn to_block(&self, parent: Id) -> Block {
        let (tag, version, min_version) = if self.live() {
            (self.tag, self.version, self.min_version)
        } else if self.tag == lines::tag::TOMBSTONE_ITEM {
            (lines::tag::TOMBSTONE_ITEM, 1, 1)
        } else if self.tag == lines::tag::LINE_ITEM && self.version == 1 {
            (self.tag, 2, self.min_version)
        } else {
            (self.tag, self.version, self.min_version)
        };
        let item = Item {
            parent: Some(parent),
            id: Some(self.id),
            left: Some(self.left),
            right: Some(self.right),
            deleted_length: Some(self.deleted),
            value: if self.live() { self.value.clone() } else { None },
            extra: self.extra.clone(),
        };
        Block { tag, version, min_version, extra_header: Vec::new(), body: BlockBody::Item(item) }
    }
}

/// The ID test FUN_1408d2f40 makes before an insert or a join: origins below the item's own
/// counter.
fn valid(n: &Node) -> bool {
    n.id.counter != 0 && (n.left.counter == 0 || n.left.counter < n.id.counter) && (n.right.counter == 0 || n.right.counter < n.id.counter)
}

/// FUN_1408c3e60: `b` continues `a` (a's last ID is b's left and b's counter follows on, same
/// author, same right, both valid, the total fits a u32, and both live or both deleted).
fn joins(a: &Node, b: &Node) -> bool {
    a.last() == b.left
        && a.id.author == b.id.author
        && a.last().counter + 1 == b.id.counter
        && a.right == b.right
        && valid(a)
        && valid(b)
        && u64::from(a.deleted.max(1)) + u64::from(b.deleted.max(1)) < 1 << 32
        && a.live() == b.live()
}

#[derive(Clone)]
pub struct PageScene {
    /// Every block but the items, in file order.
    rest: Vec<Block>,
    /// Each parent's sequence in list order.
    pub seqs: HashMap<Id, Vec<Node>>,
    /// Parents in the order they were first seen (for parents without a tree node block).
    parents: Vec<Id>,
    /// This computer's author index (scene +0x288).
    pub author: u16,
    /// The tree clock's counter (tree +0xc8): the one counter every scene edit, text included,
    /// takes its IDs from.
    pub clock: u64,
    uuids: HashMap<u16, [u8; 16]>,
    /// The root text open for editing (SceneTextItem at scene +0x278), None when the page's
    /// text cannot be edited (textedit refuses it). Text mode borrows it (lend_text).
    pub text: Option<crate::textedit::Editor>,
    /// The anchor manager's +0x38: FUN_14096e060 has built the initial anchors (once per
    /// manager, so once per scene held).
    anchors_built: bool,
}

impl PageScene {
    /// The page `bytes` as the worker holds it after loadPage and initPage, with `author` (the
    /// library's author UUID) registered.
    pub fn load(bytes: &[u8], author: &[u8; 16]) -> Result<PageScene> {
        Self::load_held(bytes, author, false)
    }

    /// `load` for bytes that are either a page file (`held` false) or a scene this view holds
    /// unstored, whose clock counts every tick it took (textedit::clock_counter).
    pub fn load_held(bytes: &[u8], author: &[u8; 16], held: bool) -> Result<PageScene> {
        let f = File::read(bytes)?;
        let floor = crate::textedit::clock_counter(&f, held);
        let text = match crate::textedit::Editor::open_page(Some(bytes), held, author) {
            Ok(t) => Some(t),
            Err(e) => {
                log::info!("root text not editable: {e:#}");
                None
            }
        };
        let uuids: HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
        let mut rest = Vec::new();
        let mut by_parent: HashMap<Id, Vec<(Block, Item)>> = HashMap::new();
        let mut parents = Vec::new();
        let mut clock = 0u64;
        for b in f.blocks {
            match &b.body {
                BlockBody::Item(i) => {
                    let Some(p) = i.parent else {
                        // The reader cannot place it either; it is not written back.
                        log::warn!("item {:?} without a parent dropped", i.id);
                        continue;
                    };
                    if !by_parent.contains_key(&p) {
                        parents.push(p);
                    }
                    let i = i.clone();
                    by_parent.entry(p).or_default().push((b, i));
                }
                BlockBody::TreeMove(m) => {
                    if let Some(t) = m.tree_id {
                        clock = clock.max(t.counter);
                    }
                    rest.push(b);
                }
                BlockBody::TreeNode(n) => {
                    if let Some(t) = n.id {
                        clock = clock.max(t.counter);
                    }
                    rest.push(b);
                }
                BlockBody::RootText(t) => {
                    if let Some(items) = t.text.as_ref().and_then(|x| x.items.as_ref()) {
                        for it in &items.items {
                            if let Some(id) = it.id {
                                let n = it.deleted_length.filter(|d| *d > 0).map(u64::from).unwrap_or_else(|| it.value.as_ref().map_or(1, |v| (v.text.text().encode_utf16().count() as u64).max(1)));
                                clock = clock.max(id.counter + n - 1);
                            }
                        }
                    }
                    rest.push(b);
                }
                _ => rest.push(b),
            }
        }
        let uuid = |a: u16| uuids.get(&a).copied().unwrap_or([0; 16]);
        let mut seqs = HashMap::new();
        for p in &parents {
            let items = by_parent.remove(p).unwrap_or_default();
            let entries: Vec<crate::crdt::Entry> = items
                .iter()
                .map(|(_, i)| {
                    let del = u64::from(i.deleted_length.unwrap_or(0));
                    crate::crdt::Entry { id: i.id.unwrap_or_default(), left: i.left.unwrap_or_default(), right: i.right.unwrap_or_default(), len: del.max(1), deleted: del > 0 }
                })
                .collect();
            let mut seq = Vec::new();
            for s in crate::crdt::integrate_all(&entries, &uuid) {
                let (b, i) = &items[s.entry];
                let id0 = i.id.unwrap_or_default();
                let id = Id { author: id0.author, counter: id0.counter + s.off };
                // The second half of a split run: its left is the split point (FUN_1408d0930).
                let left = if s.off > 0 { Id { author: id0.author, counter: id.counter - 1 } } else { i.left.unwrap_or_default() };
                let deleted = if entries[s.entry].deleted { s.len as u32 } else { 0 };
                clock = clock.max(id.counter + s.len - 1);
                if s.off > 0 {
                    seq.push(Node::tail_of(id, left, i.right.unwrap_or_default(), deleted));
                    continue;
                }
                seq.push(Node {
                    id,
                    left,
                    right: i.right.unwrap_or_default(),
                    deleted,
                    value: if deleted == 0 { i.value.clone() } else { None },
                    extra: i.extra.clone(),
                    tag: b.tag,
                    version: b.version,
                    min_version: b.min_version,
                    image: if deleted == 0 { image_of(i.value.as_ref()) } else { None },
                });
            }
            seqs.insert(*p, seq);
        }
        // The reader's raises (docs/traces/text-mode.md A.1): reset to 10, node LWW timestamps
        // included, and for a held scene every tick it took.
        let clock = clock.max(floor);
        let mut s = PageScene { rest, seqs, parents, author: 0, clock, uuids, text, anchors_built: false };
        s.set_author(author);
        Ok(s)
    }

    /// setAuthor (FUN_1408a54e0) as initPage calls it with onDevice 0 and argument 1.
    fn set_author(&mut self, uuid: &[u8; 16]) {
        let mut index = None;
        let mut has_table = false;
        for b in &mut self.rest {
            if let BlockBody::Authors(t) = &mut b.body {
                has_table = true;
                index = Some(match t.entries.iter().find(|e| &e.uuid == uuid) {
                    Some(e) => e.index,
                    None => {
                        let i = t.entries.iter().map(|e| e.index).max().unwrap_or(0) + 1;
                        t.entries.push(lines::Author { tag: 0x0c, uuid: *uuid, index: i, extra: Vec::new() });
                        i
                    }
                });
            }
        }
        if !has_table {
            // "File missing uuidmap": the writer still emits a table (inferred), ours at 1.
            let t = lines::Authors { entries: vec![lines::Author { tag: 0x0c, uuid: *uuid, index: 1, extra: Vec::new() }], extra: Vec::new() };
            self.rest.insert(0, Block { tag: lines::tag::UUID2INDEX, version: 1, min_version: 1, extra_header: Vec::new(), body: BlockBody::Authors(t) });
            index = Some(1);
        }
        let index = index.unwrap_or(1);
        self.author = index;
        self.uuids.insert(index, *uuid);
        for b in &mut self.rest {
            if let BlockBody::Conversion(c) = &mut b.body
                && c.id.is_none_or(|i| i.counter == 0)
            {
                c.id = Some(Id { author: index, counter: 1 });
                c.is_device = Some(0);
                c.field3 = Some(0);
            }
        }
    }

    fn uuid(&self, a: u16) -> [u8; 16] {
        self.uuids.get(&a).copied().unwrap_or([0; 16])
    }

    /// FUN_1408e43e0: the next ID of this computer's author.
    pub fn tick(&mut self) -> Id {
        self.clock += 1;
        Id { author: self.author, counter: self.clock }
    }

    /// FUN_1408aa520, the scene's paper size setter: nothing when `paper` equals the scene's
    /// size (qFuzzyCompare on each side; the size as the reader resolves it, else the
    /// constructor's 1404 x 1872), otherwise lwwPaperSizeF takes it with the next tick. False
    /// when nothing changed or the page has no SceneInfo block.
    pub fn set_paper_size(&mut self, paper: crate::pageedit::Paper) -> bool {
        let (w, h) = paper;
        let Some(i) = self.rest.iter().position(|b| matches!(b.body, BlockBody::SceneInfo(_))) else {
            log::warn!("no SceneInfo block to set the paper size in");
            return false;
        };
        let BlockBody::SceneInfo(info) = &self.rest[i].body else { unreachable!() };
        let (cw, ch) = crate::scene::info_paper(info).unwrap_or((1404.0, 1872.0));
        if crate::pageedit::same_paper((cw, ch), paper) {
            return false;
        }
        let t = self.tick();
        if let BlockBody::SceneInfo(info) = &mut self.rest[i].body {
            info.lww_paper_size_f = Some(lines::Lww { timestamp: Some(t), value: Some(Sub { v: [w, h], extra: Vec::new() }), extra: Vec::new() });
        }
        true
    }

    /// The live items of `parent` in list order.
    pub fn live(&self, parent: Id) -> impl Iterator<Item = &Node> {
        self.seqs.get(&parent).into_iter().flatten().filter(|n| n.live())
    }

    /// The live item `id` of `parent`.
    pub fn item(&self, parent: Id, id: Id) -> Option<&Node> {
        self.live(parent).find(|n| n.id == id)
    }

    /// Delete (FUN_1408ce450 through FUN_1408c5910's lookup): the live item `id` becomes a
    /// deleted run of one ID, which joins a deleted run after it and then one before it
    /// (FUN_1408c3e60). Takes no tick. Returns the item as it was ("Cannot find item:" when it
    /// is not live here).
    pub fn delete(&mut self, parent: Id, id: Id) -> Option<Node> {
        let seq = self.seqs.get_mut(&parent)?;
        let Some(i) = seq.iter().position(|n| n.live() && n.id == id) else {
            log::warn!("Cannot find item: {id}");
            return None;
        };
        let was = seq[i].clone();
        seq[i].deleted = 1;
        seq[i].value = None;
        seq[i].image = None;
        if i + 1 < seq.len() && !seq[i + 1].live() && joins(&seq[i], &seq[i + 1]) {
            seq[i].deleted += seq[i + 1].deleted;
            seq.remove(i + 1);
        }
        if i > 0 && !seq[i - 1].live() && joins(&seq[i - 1], &seq[i]) {
            seq[i - 1].deleted += seq[i].deleted;
            seq.remove(i);
        }
        Some(was)
    }

    /// Reinsert (FUN_1408cbd60, "Reinserting items:"): each item gets a new ID from the clock,
    /// its move ID set to its old ID unless it already has one, and goes in right after its
    /// old ID's place in the deleted run that holds it (the run split there when the ID is not
    /// its last, FUN_1408c81e0 with the split flag): left is the old ID, right the first ID of
    /// what follows (0:0 at the end). `items` are updated to their new IDs. An item whose old
    /// ID is not found is skipped (" can't find:").
    pub fn reinsert(&mut self, parent: Id, items: &mut [Node]) {
        for it in items.iter_mut() {
            let old = it.id;
            let Some(seq) = self.seqs.get(&parent) else { return };
            let Some(r) = seq.iter().position(|n| n.holds(old)) else {
                log::warn!(" can't find: {old}");
                continue;
            };
            set_move_id(it, old);
            let new = self.tick();
            let seq = self.seqs.get_mut(&parent).expect("held");
            let run = seq[r].clone();
            let at = if run.last() != old {
                // Split after `old`: the second half keeps the run's right, its left is `old`.
                let cut = (old.counter - run.id.counter + 1) as u32;
                let tail = Node::tail_of(Id { author: old.author, counter: old.counter + 1 }, old, run.right, run.deleted - cut);
                seq[r].deleted = cut;
                seq.insert(r + 1, tail);
                r + 1
            } else {
                r + 1
            };
            it.id = new;
            it.left = old;
            it.right = seq.get(at).map_or(Id::default(), |n| n.id);
            it.deleted = 0;
            seq.insert(at, it.clone());
        }
    }

    /// An insert at the end of `parent`'s sequence (left the last ID there, right 0:0) with a
    /// new ID. Returns the ID.
    pub fn append(&mut self, parent: Id, mut node: Node) -> Id {
        let id = self.tick();
        let seq = self.seqs.entry(parent).or_default();
        node.id = id;
        node.left = seq.last().map_or(Id::default(), |n| n.last());
        node.right = Id::default();
        node.deleted = 0;
        seq.push(node);
        if !self.parents.contains(&parent) {
            self.parents.push(parent);
        }
        id
    }

    /// Text mode borrows the root text editor, with the scene's clock.
    pub fn lend_text(&mut self) -> Option<crate::textedit::Editor> {
        let mut t = self.text.take()?;
        t.clock = Id { author: self.author, counter: self.clock };
        Some(t)
    }

    /// The editor back, and the ticks it took into the scene's clock.
    pub fn return_text(&mut self, t: crate::textedit::Editor) {
        self.clock = self.clock.max(t.clock.counter);
        self.text = Some(t);
    }

    /// `f` on the root text editor with the scene's clock (an undo or redo of a text action).
    pub fn with_text<R>(&mut self, f: impl FnOnce(&mut crate::textedit::Editor) -> R) -> Option<R> {
        let mut t = self.lend_text()?;
        let r = f(&mut t);
        self.return_text(t);
        Some(r)
    }

    /// The RootText block the writer emits: the edited text's when it changed, else the one
    /// read.
    fn root_text_blocks(&self) -> Vec<Block> {
        let read: Vec<Block> = self.rest.iter().filter(|b| matches!(b.body, BlockBody::RootText(_))).cloned().collect();
        match &self.text {
            Some(t) if t.edited && t.has_root() => {
                let body = BlockBody::RootText(t.to_root());
                match read.into_iter().next() {
                    Some(b) => vec![Block { body, ..b }],
                    None => vec![Block { tag: lines::tag::ROOT_TEXT, version: 1, min_version: 1, extra_header: Vec::new(), body }],
                }
            }
            _ => read,
        }
    }

    /// The page file as the writer (FUN_140a094e0) emits this scene.
    pub fn write(&self) -> Vec<u8> {
        let uuid = |a: u16| self.uuid(a);
        let key = |i: Id| (i.counter, uuid(i.author));
        let mut out = Vec::new();
        let header = [lines::tag::UUID2INDEX, lines::tag::CONVERSION, lines::tag::PAGE_STATS, lines::tag::SCENE_INFO, lines::tag::SCENE_IMAGES_TABLE];
        for t in header {
            out.extend(self.rest.iter().filter(|b| b.tag == t && !matches!(b.body, BlockBody::TreeMove(_) | BlockBody::TreeNode(_) | BlockBody::RootText(_))).cloned());
        }
        let mut moves: Vec<&Block> = self.rest.iter().filter(|b| matches!(b.body, BlockBody::TreeMove(_))).collect();
        moves.sort_by_key(|b| match &b.body {
            BlockBody::TreeMove(m) => key(m.tree_id.unwrap_or_default()),
            _ => unreachable!(),
        });
        out.extend(moves.into_iter().cloned());
        out.extend(self.root_text_blocks());
        let mut nodes: Vec<&Block> = self.rest.iter().filter(|b| matches!(b.body, BlockBody::TreeNode(_))).collect();
        let node_id = |b: &Block| match &b.body {
            BlockBody::TreeNode(n) => n.id.unwrap_or_default(),
            _ => unreachable!(),
        };
        // The root 0:1 first (FUN_1408e5520), then by ID.
        nodes.sort_by_key(|b| (node_id(b) != crate::scene::ROOT, key(node_id(b))));
        let mut order: Vec<Id> = nodes.iter().map(|b| node_id(b)).collect();
        out.extend(nodes.into_iter().cloned());
        let mut extra_parents: Vec<Id> = self.parents.iter().filter(|p| !order.contains(p)).copied().collect();
        extra_parents.sort_by_key(|p| key(*p));
        order.extend(extra_parents);
        for p in order {
            let Some(seq) = self.seqs.get(&p) else { continue };
            let mut items: Vec<&Node> = seq.iter().collect();
            items.sort_by_key(|n| key(n.id));
            out.extend(items.into_iter().map(|n| n.to_block(p)));
        }
        let known = [
            lines::tag::UUID2INDEX,
            lines::tag::CONVERSION,
            lines::tag::PAGE_STATS,
            lines::tag::SCENE_INFO,
            lines::tag::SCENE_IMAGES_TABLE,
        ];
        out.extend(self.rest.iter().filter(|b| !known.contains(&b.tag) && !matches!(b.body, BlockBody::TreeMove(_) | BlockBody::TreeNode(_) | BlockBody::RootText(_))).cloned());
        // FUN_1408a9050 before the write: textChars and textLines from the edited text.
        if let Some((chars, n)) = self.text.as_ref().filter(|t| t.edited).and_then(|t| t.stats()) {
            for b in &mut out {
                if let BlockBody::PageStats(ps) = &mut b.body {
                    ps.fields[2] = Some(chars);
                    ps.fields[3] = Some(n);
                }
            }
        }
        File { version_field: *b"6          ", blocks: out, leftovers: Vec::new(), truncated_tail: Vec::new() }.write()
    }

    /// The File view of the scene as written, for drawing.
    pub fn file(&self) -> Result<File> {
        File::read(&self.write()).context("re-reading the edited page")
    }

    /// The root text laid out as the anchor manager (scene +0x370) sees it: None when the page
    /// has no root text (the manager is made with it, FUN_1408a61f0) or the app's fonts are
    /// missing (no layout, so no anchor positions).
    pub fn text_layout(&self) -> Option<(crate::text::Doc, crate::text::Layout)> {
        let doc = match &self.text {
            Some(t) if t.has_root() => t.doc(),
            Some(_) => return None,
            None => {
                let rt = self.rest.iter().find_map(|b| match &b.body {
                    BlockBody::RootText(t) => Some(t),
                    _ => None,
                })?;
                // Inferred: a text the editor refused still anchors; its inline pictures are
                // not loaded here, so an object lays out at the no-handler size.
                crate::text::Doc::from_root(rt, &|a| self.uuid(a)).with_layout(crate::text::layout_of(self.rest.iter()))
            }
        };
        let lay = doc.layout()?;
        Some((doc, lay))
    }

    /// Each anchored group's offset (SceneTreeNode +0x1f0/+0x1f8) as scene.rs draws it.
    pub fn offsets(&self) -> HashMap<Id, (f64, f64)> {
        let Some((doc, lay)) = self.text_layout() else { return HashMap::new() };
        self.offsets_in(&doc, &lay)
    }

    fn offsets_in(&self, doc: &crate::text::Doc, lay: &crate::text::Layout) -> HashMap<Id, (f64, f64)> {
        self.rest
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::TreeNode(n) => {
                    let a = crate::scene::anchor_of(n)?;
                    Some((n.id?, crate::scene::anchor_offset(doc, lay, &a)?))
                }
                _ => None,
            })
            .collect()
    }

    /// Node `id`'s offset (0, 0 when it is not anchored).
    pub fn offset(&self, id: Id) -> (f64, f64) {
        self.offsets().get(&id).copied().unwrap_or((0.0, 0.0))
    }
}

/// The move ID (item +0x20): line field 7, image field 5. Other kinds keep theirs.
fn set_move_id(n: &mut Node, old: Id) {
    if let Some(Sub { v: ItemValue::Line(l), .. }) = &mut n.value
        && l.move_id.is_none_or(|m| m.counter == 0)
    {
        l.move_id = Some(old);
    }
    if n.image.as_ref().is_some_and(|i| i.move_id.is_none_or(|m| m.counter == 0)) {
        n.edit_image(|i| i.move_id = Some(old));
    }
}

/// An image value's state as the reader builds it; None when it does not read or its geometry
/// is refused (the item stays raw and is not drawn, images.md 1.3).
fn image_of(v: Option<&Sub<ItemValue>>) -> Option<Box<place::Item>> {
    match v.map(|v| &v.v) {
        Some(ItemValue::Raw { kind, bytes }) if *kind == IMAGE_KIND => place::Item::read(bytes).ok().map(Box::new),
        _ => None,
    }
}

/// FUN_140b3d4d0: a line through the affine transform `m` (x' = m[0] x + m[2] y + m[4],
/// y' = m[1] x + m[3] y + m[5]): every point mapped and, when `m` is more than a translation,
/// the thickness scale and each point's width times k = sqrt|det| (the width as
/// `(u16)(int)roundf(w * 0.25 * k * 4)`); direction, speed and pressure kept.
pub fn transform_line(l: &mut lines::Line, m: [f64; 6]) {
    let translate_only = m[0] == 1.0 && m[1] == 0.0 && m[2] == 0.0 && m[3] == 1.0;
    let k = (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
    let map = |x: f64, y: f64| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    match l.points.as_mut().map(|p| &mut p.v) {
        Some(lines::Points::V2(pts)) => {
            for q in pts.iter_mut() {
                let (nx, ny) = map(f64::from(q.x), f64::from(q.y));
                (q.x, q.y) = (nx as f32, ny as f32);
                if !translate_only {
                    q.width = (f32::from(q.width) * 0.25 * k as f32 * 4.0).round() as i32 as u16;
                }
            }
        }
        // A version 1 block keeps its float points (APPROX: the app holds them as version 2).
        Some(lines::Points::V1(pts)) => {
            for q in pts.iter_mut() {
                let (nx, ny) = map(f64::from(q[0]), f64::from(q[1]));
                (q[0], q[1]) = (nx as f32, ny as f32);
                if !translate_only {
                    q[4] *= k as f32;
                }
            }
        }
        None => {}
    }
    if !translate_only && let Some(t) = &mut l.thickness_scale {
        *t *= k;
    }
}

/// One group's part of a CRDT action (the 0x58-byte entry FUN_14095f520 walks): the items
/// the next apply reinserts (+0x08, "to delete" in the app's log, the items the forward edit
/// deleted) and the items it deletes (+0x20, "to insert", the ones the forward edit added).
#[derive(Debug, Clone)]
pub struct Swap {
    pub parent: Id,
    pub deleted: Vec<Node>,
    pub inserted: Vec<Node>,
}

/// SceneSwapItemsCrdt and the actions built on it (SceneDeleteAppendItemsCrdt,
/// SceneAddItemsActionCrdt; vtables share init FUN_14095c8b0, redo FUN_14095e690, undo
/// FUN_14095f520). The scene call that makes the action has already changed the scene, so the
/// first redo only refreshes the scene rect (FUN_1408ab350); every later redo and every undo
/// runs the same swap: delete `inserted` (FUN_1408c5910), reinsert `deleted` (FUN_1408cbd60,
/// new IDs), then exchange the two lists, so an undo's reinserted items are what the next redo
/// deletes.
pub struct SwapItems {
    pub name: &'static str,
    pub entries: Vec<Swap>,
    first: bool,
}

impl SwapItems {
    pub fn new(name: &'static str, entries: Vec<Swap>) -> SwapItems {
        SwapItems { name, entries, first: true }
    }

    fn apply(&mut self, s: &mut PageScene) {
        for e in &mut self.entries {
            for n in &e.inserted {
                s.delete(e.parent, n.id);
            }
            s.reinsert(e.parent, &mut e.deleted);
            std::mem::swap(&mut e.deleted, &mut e.inserted);
        }
    }
}

impl crate::undo::Edit<PageScene> for SwapItems {
    fn redo(&mut self, s: &mut PageScene) {
        if std::mem::take(&mut self.first) {
            return;
        }
        self.apply(s);
    }
    fn undo(&mut self, s: &mut PageScene) {
        self.apply(s);
    }
    fn name(&self) -> &'static str {
        self.name
    }
}

/// A text action on the scene's stack (docs/traces/text-mode.md D). Text mode already made the
/// edit, so the first redo does nothing; undo and later redos run the action's CRDT undo and
/// redo on the scene's root text with the scene's clock.
/// insert_image_in_text's result: the text actions and the anchoring's actions, all applied,
/// for one undo step (FUN_140951040's mark and fold, text first), where the text cursor goes,
/// and where the picture went.
pub struct TextImage {
    pub acts: Vec<crate::textedit::Action>,
    pub steps: Vec<anchor::Step>,
    pub cursor: usize,
    pub placed: Vec<Selected>,
}

pub struct TextEdit {
    pub action: crate::textedit::Action,
    first: bool,
}

impl TextEdit {
    pub fn new(action: crate::textedit::Action) -> TextEdit {
        TextEdit { action, first: true }
    }
}

impl crate::undo::Edit<PageScene> for TextEdit {
    fn redo(&mut self, s: &mut PageScene) {
        if std::mem::take(&mut self.first) {
            return;
        }
        s.with_text(|t| t.redo(&mut self.action));
    }
    fn undo(&mut self, s: &mut PageScene) {
        s.with_text(|t| t.undo(&mut self.action));
    }
    fn merge(&mut self, next: &mut Box<dyn crate::undo::Edit<PageScene>>) -> bool {
        let Some(n) = next.as_any().and_then(|a| a.downcast_mut::<TextEdit>()) else { return false };
        crate::textedit::merge(&mut self.action, &n.action)
    }
    fn name(&self) -> &'static str {
        match self.action {
            crate::textedit::Action::Insert { .. } => "insert text",
            crate::textedit::Action::Remove { dir: Some(_), .. } => "remove char",
            crate::textedit::Action::Remove { .. } => "remove text",
            crate::textedit::Action::Paragraph { .. } => "paragraph format",
            crate::textedit::Action::Format { .. } => "range format",
            crate::textedit::Action::Group(_) => "macro",
            crate::textedit::Action::InlineImage { .. } => "insert inline image",
        }
    }
    fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

/// A group node's selected items (one 0x80-byte record of the selection at scene +0x380: the
/// node's ID and its selected item IDs), in list order.
#[derive(Debug, Clone, PartialEq)]
pub struct Selected {
    pub parent: Id,
    pub ids: Vec<Id>,
}

/// A rect as (x, y, w, h) in scene units.
pub type RectF = (f64, f64, f64, f64);

pub fn unite(a: Option<RectF>, b: RectF) -> Option<RectF> {
    Some(match a {
        None => b,
        Some(a) => {
            let (x0, y0) = (a.0.min(b.0), a.1.min(b.1));
            let (x1, y1) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
            (x0, y0, x1 - x0, y1 - y0)
        }
    })
}

/// SceneLineItem::isSelectable (vtable 0x140ca3138 +0x28): a drawing tool (FUN_140b3e0e0) or
/// the old Eraser (6). EraseSection 8, ClearPage 9, ZoomTool 10, SelectionTool 11,
/// MaskedEraser 22 and 24 are not. Tool names from the enum table at 0x140e8e70a, taken to run
/// in order (inferred).
pub fn selectable(l: &lines::Line) -> bool {
    !matches!(l.tool.unwrap_or(0), 8 | 9 | 10 | 11 | 22 | 24..)
}

/// FUN_1408c2bc0 skips these tools: no insert and no tick.
fn never_inserted(v: &Option<Sub<ItemValue>>) -> bool {
    matches!(v.as_ref().map(|v| &v.v), Some(ItemValue::Line(l)) if matches!(l.tool, Some(8 | 9 | 10 | 11 | 22)))
}

/// A line's boundingRect (FUN_140b3d760): its points' box grown by half the tool width
/// (`tool_width` at scale 1) on each side. Per-point widths are not used. None with no points.
pub fn line_rect(l: &lines::Line) -> Option<RectF> {
    let pts = l.points.as_ref()?.v.v2();
    let first = pts.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x, first.y);
    for p in &pts {
        (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
    }
    let h = 0.5 * f64::from(tool_width(l, 1.0));
    let (x0, y0, x1, y1) = (f64::from(x0) - h, f64::from(y0) - h, f64::from(x1) + h, f64::from(y1) + h);
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// FUN_140b3e5f0(line, s), all in f32: (f32)thicknessScale * factor(tool) * s + 2. Tools 6 and
/// 22 take (f32)(thicknessScale * 10.0) as the factor (0x140b3e641), so the scale enters
/// twice; tools outside the table take 1.
pub fn tool_width(l: &lines::Line, s: f32) -> f32 {
    let ts = f64::from(l.thickness_scale.unwrap_or(0.0));
    let factor: f32 = match l.tool.unwrap_or(0) {
        0 | 1 => 50.0,
        2 | 15 | 19 | 20 => 2.0,
        3 | 16 => 20.0,
        4 | 7 | 8 | 11 | 17 => 3.0,
        5 | 18 => 30.0,
        6 | 22 => (ts * 10.0) as f32,
        10 | 23 => 10.0,
        12 => 15.0,
        13 => 4.0,
        14 => 18.0,
        21 => 6.0,
        _ => 1.0,
    };
    ts as f32 * factor * s + 2.0
}

/// FUN_140b3df90, the rect test addSelectionRect uses (vtable +0x40): any point, rounded to an
/// int, inside the region. The pen width is not used.
fn line_hits(l: &lines::Line, r: (i64, i64, i64, i64)) -> bool {
    let (x, y, w, h) = r;
    l.points.as_ref().is_some_and(|p| {
        p.v.v2().iter().any(|q| {
            let (px, py) = (q.x.round() as i64, q.y.round() as i64);
            px >= x && px < x + w && py >= y && py < y + h
        })
    })
}

fn line_of(n: &Node) -> Option<&lines::Line> {
    match n.value.as_ref().map(|v| &v.v) {
        Some(ItemValue::Line(l)) => Some(l),
        _ => None,
    }
}

impl PageScene {
    /// The scene's layers: the root's live group items, as their node IDs, in list order.
    pub fn layers(&self) -> Vec<Id> {
        self.live(crate::scene::ROOT)
            .filter_map(|n| match n.value.as_ref().map(|v| &v.v) {
                Some(ItemValue::Group(g)) => g.node_id,
                _ => None,
            })
            .collect()
    }

    /// currentLayer (scene +0x100 through FUN_1408a57a0): SceneInfo field 1's layer when the
    /// scene has it, else layer 0.
    pub fn current_layer(&self) -> Option<Id> {
        let layers = self.layers();
        let info = self.rest.iter().find_map(|b| match &b.body {
            BlockBody::SceneInfo(s) => s.current_layer.as_ref().and_then(|l| l.value),
            _ => None,
        });
        info.filter(|i| layers.contains(i)).or(layers.first().copied())
    }

    /// The nodes selectArea walks for `layer`: the layer's node and its child group nodes
    /// (FUN_1408c4350, the child set at +0x1d0), depth first.
    pub fn layer_nodes(&self, layer: Id) -> Vec<Id> {
        let mut out = vec![layer];
        let mut i = 0;
        while i < out.len() {
            let kids: Vec<Id> = self
                .live(out[i])
                .filter_map(|n| match n.value.as_ref().map(|v| &v.v) {
                    Some(ItemValue::Group(g)) => g.node_id,
                    _ => None,
                })
                .collect();
            out.extend(kids);
            i += 1;
        }
        out
    }

    /// Scene::selectArea (FUN_1409b2ab0) with kind 1 for a rect (addSelectionRect): per node,
    /// the selectable live items that meet `r` (FUN_1408c9250): a line with a point in it, an
    /// image whose mapped rect meets it (FUN_140442e80). Initial selection takes the hits;
    /// toggle flips each hit against `prev`. A node with nothing selected keeps what `prev` had
    /// there (FUN_1408cdb10 is not called for it). An anchored node's region is moved by minus
    /// its offset rounded to a point (FUN_1408c9250: QPointF::toPoint, QRegion::translate).
    pub fn select_area(&self, layer: Id, r: (i64, i64, i64, i64), toggle: bool, prev: &[Selected]) -> Vec<Selected> {
        let mut out = Vec::new();
        let offsets = self.offsets();
        for node in self.layer_nodes(layer) {
            let was: &[Id] = prev.iter().find(|s| s.parent == node).map_or(&[], |s| &s.ids);
            let r = shifted(r, offsets.get(&node), -1);
            let ids: Vec<Id> = self
                .live(node)
                .filter_map(|n| {
                    let hit = item_hits(n, r)?;
                    let on = if toggle { hit != was.contains(&n.id) } else { hit };
                    on.then_some(n.id)
                })
                .collect();
            if !ids.is_empty() {
                out.push(Selected { parent: node, ids });
            } else if !was.is_empty() {
                out.push(Selected { parent: node, ids: was.to_vec() });
            }
        }
        out
    }

    /// The union of the selected items' bounding rects (areaSelected's rect): per node the
    /// union (FUN_1408c3df0) moved by the node's offset (FUN_1408a7f50, QRectF::translated).
    pub fn bounds(&self, sel: &[Selected]) -> Option<RectF> {
        let offsets = self.offsets();
        let mut r = None;
        for s in sel {
            let mut n = None;
            for id in &s.ids {
                if let Some(b) = self.item(s.parent, *id).and_then(item_rect) {
                    n = unite(n, b);
                }
            }
            if let Some(b) = n {
                let (ox, oy) = offsets.get(&s.parent).copied().unwrap_or((0.0, 0.0));
                r = unite(r, (b.0 + ox, b.1 + oy, b.2, b.3));
            }
        }
        r
    }

    /// Whether the selection holds a line (the handler's containsStroke, which shows Convert to
    /// text; images alone hide it).
    pub fn contains_stroke(&self, sel: &[Selected]) -> bool {
        sel.iter().any(|s| s.ids.iter().any(|id| self.item(s.parent, *id).and_then(line_of).is_some()))
    }

    /// getLineBoundingRectsToBeSelected (FUN_14043f390): per node of the layer, its selected
    /// items, or with `area` the items selectArea would select there (the hits when the node has
    /// no selection, else each hit flipped against it, inferred from the set combination);
    /// each item's boundingRect as QRectF::toRect, moved by the node's offset rounded to a
    /// point (the area moved by minus it for the hits, FUN_1408c7f40). Without an area the
    /// selected items are taken through `pending`, the preview's edit (the app's scene holds
    /// the previewed items).
    pub fn rects_to_be_selected(&self, layer: Id, sel: &[Selected], area: Option<(i64, i64, i64, i64)>, pending: [f64; 6]) -> Vec<(i64, i64, i64, i64)> {
        let mut out = Vec::new();
        let offsets = self.offsets();
        for node in self.layer_nodes(layer) {
            let was: &[Id] = sel.iter().find(|s| s.parent == node).map_or(&[], |s| &s.ids);
            let g = offsets.get(&node);
            for n in self.live(node) {
                let on = match area {
                    None => was.contains(&n.id),
                    Some(r) => item_hits(n, shifted(r, g, -1)).is_some_and(|hit| if was.is_empty() { hit } else { hit != was.contains(&n.id) }),
                };
                if !on {
                    continue;
                }
                let r = if area.is_none() && pending != place::IDENTITY {
                    let mut c = n.clone();
                    transform(&mut c, in_frame(pending, g));
                    item_rect(&c)
                } else {
                    item_rect(n)
                };
                if let Some(b) = r {
                    out.push(shifted(place::to_rect([b.0, b.1, b.2, b.3]), g, 1));
                }
            }
        }
        out
    }

    /// selectImageAtPoint (FUN_140447760): the topmost live image of the layer's nodes (nodes
    /// last first, items last first, scene::itemselection::itemAt FUN_1409b1650) whose rect
    /// holds `p`, kept only when its picture is not transparent there (FUN_140440b40; no
    /// fallback to an image under it). `alpha` gives a key's picture as (w, h, pixels).
    pub fn select_image_at_point<'a>(&self, layer: Id, p: (f64, f64), alpha: impl Fn(&[u8; 16]) -> Option<(u32, u32, &'a [u8])>) -> Option<Selected> {
        for node in self.layer_nodes(layer).into_iter().rev() {
            let hit = self.live(node).collect::<Vec<_>>().into_iter().rev().find(|n| n.image.as_ref().is_some_and(|i| i.contains(p)));
            if let Some(n) = hit {
                let img = n.image.as_ref()?;
                let pic = img.pic.as_ref().map(|q| (q.w, q.h, &q.rgba[..]));
                let ok = match pic {
                    Some(q) => img.opaque_at(p, Some(q)),
                    None => img.opaque_at(p, alpha(&img.key)),
                };
                return ok.then(|| Selected { parent: node, ids: vec![n.id] });
            }
        }
        None
    }

    /// The SceneImagesTable body (tag 0x0e), when the scene has one.
    pub fn images_table(&self) -> Option<&[u8]> {
        self.rest.iter().find_map(|b| match &b.body {
            BlockBody::Raw(t) if b.tag == lines::tag::SCENE_IMAGES_TABLE => Some(&t[..]),
            _ => None,
        })
    }

    /// The root text's inline pictures read from `dir` (images::resource_dir), as the load
    /// replay's image callback loads them (FUN_140938d10 -> FUN_140a3de80, images.md 4).
    pub fn load_inline_pictures(&mut self, dir: std::path::PathBuf) {
        let names = self.images_table().and_then(|t| lines::images_table(t).ok()).unwrap_or_default();
        let mut store = crate::images::Store::new(names.into_iter().collect());
        store.dir = Some(dir);
        if let Some(t) = &mut self.text {
            for k in t.doc().image_keys() {
                if let Some(p) = store.inline(&k) {
                    t.pictures.insert(k, p);
                }
            }
        }
    }

    /// SceneInlineImageInsertAction's first redo (FUN_140a46990, built by FUN_14092fa60 in
    /// pasteText FUN_140952250): tick A and the object at `pos` in the root text, then ticks B
    /// (the entry's name) and C (its rect) and FUN_140a277d0 enters {name, B, no rect, C} under
    /// the persisted key. The picture joins the text's loaded pictures. Returns the action,
    /// already applied; the undo stack runs its CRDT undo and redo (FUN_140a4adf0); the table
    /// entry stays, as the app's undo leaves it (pruned at the next write if unreferenced).
    pub fn insert_inline_image(&mut self, pos: usize, p: &Persisted) -> Option<TextEdit> {
        let key = crate::images::braced(&p.key);
        let action = self.with_text(|t| t.insert_inline_image(pos, &key))??;
        let (b, c) = (self.tick(), self.tick());
        let body = match lines::images_table_add(self.images_table(), p.key, &p.name, b, c) {
            Ok(b) => b,
            Err(e) => {
                log::warn!("image table not updated: {e:#}");
                return None;
            }
        };
        match self.rest.iter_mut().find(|b| b.tag == lines::tag::SCENE_IMAGES_TABLE) {
            Some(blk) => blk.body = BlockBody::Raw(body),
            None => self.rest.push(Block { tag: lines::tag::SCENE_IMAGES_TABLE, version: 3, min_version: 3, extra_header: Vec::new(), body: BlockBody::Raw(body) }),
        }
        if let Some(t) = &mut self.text
            && let Some(pm) = p.pic.pixmap()
        {
            t.pictures.insert(p.key, Arc::new(pm));
        }
        Some(TextEdit::new(action))
    }

    /// FUN_140a277d0 with the one tick FUN_14094c420 takes for it: the persisted picture's key
    /// and file name entered in the table (a new table, version 3, when there is none), its rect
    /// LWW zeroed (timestamp 0:0, no rect; FUN_14094c420 takes no tick for it).
    fn add_image_entry(&mut self, p: &Persisted) -> Result<()> {
        let ts = self.tick();
        let body = lines::images_table_add(self.images_table(), p.key, &p.name, ts, Id::default())?;
        match self.rest.iter_mut().find(|b| b.tag == lines::tag::SCENE_IMAGES_TABLE) {
            Some(b) => b.body = BlockBody::Raw(body),
            None => self.rest.push(Block { tag: lines::tag::SCENE_IMAGES_TABLE, version: 3, min_version: 3, extra_header: Vec::new(), body: BlockBody::Raw(body) }),
        }
        Ok(())
    }

    /// createPersistedSceneImageItem (FUN_14043c3c0) for a picture `persist` has stored: the
    /// table entry (one tick), field 2 (a tick), the key's change ID (a tick), the rect
    /// (-w/2, -h/2, w, h) with the identity transform; then FUN_1404377b0 adds it to `layer`
    /// centred on `pos` and selects it (FUN_1409af310). Returns the action, already applied, and
    /// the selection.
    pub fn place_image(&mut self, layer: Id, p: &Persisted, pos: (f64, f64)) -> Result<(SwapItems, Vec<Selected>)> {
        self.add_image_entry(p)?;
        let change = self.tick();
        let key_ts = self.tick();
        let mut img = place::Item::new(p.key, key_ts, change, p.size);
        img.pic = Some(Arc::new(p.pic.clone()));
        self.add_and_select(layer, vec![Node::image(img)], pos).context("image not added")
    }

    /// insertImageAsSceneItem's scene-thread closure (FUN_14042ca90, images.md 5.1.1) for a
    /// picture `persist` stored, at text position `pos`: the table entry (a tick), then
    /// FUN_140950bd0's item: scale = min(1, root text width (+0x500, 740 when not above 0) /
    /// picture width) (FUN_140440ce0), field 2 and the key's change ID (two ticks), rect
    /// (-w/2, 0, w, h) at that scale, identity transform. FUN_140951040 then makes room in the
    /// text for h + 50 + 38 (Editor::make_room), moves the item down to the room's y + 50 and
    /// hands it to the anchor manager in mode 2 (FUN_14096ca70: Vertical, the manager's
    /// threshold), which adds it to a new group anchored to the character at its centre, or
    /// to the anchored group it overlaps (anchor.rs). None without a root text or without the
    /// app's fonts.
    pub fn insert_image_in_text(&mut self, layer: Id, p: &Persisted, pos: usize) -> Option<TextImage> {
        let width = self.with_text(|t| t.doc().width)?;
        crate::text::paragraph_pitch()?;
        if let Err(e) = self.add_image_entry(p) {
            log::warn!("image table not updated: {e:#}");
            return None;
        }
        let width = if width > 0.0 { width } else { 740.0 };
        let (pw, ph) = (f64::from(p.size.0), f64::from(p.size.1));
        let scale = if pw > 0.0 { (width / pw).min(1.0) } else { 1.0 };
        let (w, h) = (pw * scale, ph * scale);
        let change = self.tick();
        let key_ts = self.tick();
        let mut img = place::Item::new(p.key, key_ts, change, p.size);
        img.rect = [-w * 0.5, 0.0, w, h];
        img.pic = Some(Arc::new(p.pic.clone()));
        let mut node = Node::image(img);
        // The room's newlines are typed edits, so the checkbox manager may push while they run
        // and flush at the stack's changed(); both go into this paste's one entry
        // (Editor::stage), not onto the next edit's.
        let (acts, y, cursor) = self.with_text(|t| {
            let (room, y, cursor) = t.make_room(pos, h + 50.0 + 38.0)?;
            let mut acts = Vec::new();
            t.stage(&mut acts, Some(crate::textedit::Action::Group(room)));
            Some((acts, y, cursor))
        })??;
        translate(&mut node, (0.0, 50.0 + y));
        let mut steps: Vec<anchor::Step> = Vec::new();
        self.commit_placeholder(&mut steps);
        let placed = match self.text_layout() {
            Some((doc, lay)) => {
                let t = anchor::Text { doc: &doc, lay: &lay };
                self.anchor(vec![node], layer, true, &t, &mut steps)
            }
            None => {
                // APPROX(FUN_140951040): with no layout to anchor against (the fonts checked
                // above make this unreachable), the item goes to the layer as on a scene with
                // no anchor manager.
                log::warn!("no text layout: picture added to the layer unanchored");
                let added = self.add_items(layer, vec![node]);
                let ids = added.iter().map(|n| n.id).collect();
                steps.push(Box::new(SwapItems::new("scene-add-items-crdt", vec![Swap { parent: layer, deleted: Vec::new(), inserted: added }])));
                vec![Selected { parent: layer, ids }]
            }
        };
        Some(TextImage { acts, steps, cursor, placed })
    }

    /// FUN_1409af310: the items' united bounds centred on `pos` (vtable +0x48 on each), appended
    /// at the end of `layer`'s own node (FUN_1408c2ae0), one action, the new items selected.
    fn add_and_select(&mut self, layer: Id, mut items: Vec<Node>, pos: (f64, f64)) -> Option<(SwapItems, Vec<Selected>)> {
        let r = items_rect(&items)?;
        let off = (pos.0 - (r.0 + r.2 * 0.5), pos.1 - (r.1 + r.3 * 0.5));
        for it in &mut items {
            translate(it, off);
        }
        let added = self.add_items(layer, items);
        if added.is_empty() {
            return None;
        }
        let sel = vec![Selected { parent: layer, ids: added.iter().map(|n| n.id).collect() }];
        Some((SwapItems::new("scene-delete-append-items-crdt", vec![Swap { parent: layer, deleted: Vec::new(), inserted: added }]), sel))
    }

    /// The selection's clones as the selection record holds them (FUN_1409b2ab0,
    /// _global.c:1662625): copies with ID and parent cleared and the move ID set to the
    /// original's move ID, else its ID.
    fn clones(&self, s: &Selected) -> Vec<Node> {
        s.ids
            .iter()
            .filter_map(|id| self.item(s.parent, *id))
            .map(|n| {
                let mut c = n.clone();
                let old = c.id;
                set_move_id(&mut c, old);
                c.id = Id::default();
                c
            })
            .collect()
    }

    /// cloneSelectedItems (FUN_14043a060's sibling, handwriting-selection.md 1): copies of the
    /// selected items with move ID 0 (the copy constructor FUN_1405b5930), scaled by `scale`
    /// about the origin unless it is 1 (qFuzzyCompare).
    pub fn clone_selected(&self, sel: &[Selected], scale: f64) -> Vec<Node> {
        let mut out = Vec::new();
        for s in sel {
            for id in &s.ids {
                let Some(n) = self.item(s.parent, *id) else { continue };
                let mut c = n.clone();
                c.id = Id::default();
                if let Some(Sub { v: ItemValue::Line(l), .. }) = &mut c.value {
                    l.move_id = None;
                    if !fuzzy_one(scale) {
                        transform_line(l, [scale, 0.0, 0.0, scale, 0.0, 0.0]);
                    }
                }
                // The image copy constructor (FUN_1409a6510) zeroes the move ID; slot +0x58 with
                // ID 0 scales it.
                c.edit_image(|i| {
                    i.move_id = None;
                    if !fuzzy_one(scale) {
                        i.apply(&[scale, 0.0, 0.0, scale, 0.0, 0.0], None);
                    }
                });
                out.push(c);
            }
        }
        out
    }

    /// FUN_1408cb8d0: every distinct non-zero source ID among the lines gets a new ID from the
    /// clock, in the order first seen (inferred), so lines that shared one still do.
    fn remap_source_ids(&mut self, items: &mut [Node]) {
        let mut map: Vec<(Id, Id)> = Vec::new();
        for it in items.iter_mut() {
            if let Some(Sub { v: ItemValue::Line(l), .. }) = &mut it.value
                && let Some(old) = l.source_id.filter(|s| *s != Id::default())
            {
                let new = match map.iter().find(|(o, _)| *o == old) {
                    Some((_, n)) => *n,
                    None => {
                        self.clock += 1;
                        let n = Id { author: self.author, counter: self.clock };
                        map.push((old, n));
                        n
                    }
                };
                l.source_id = Some(new);
            }
        }
    }

    /// FUN_1408c2ae0: source IDs remapped, then each item appended (FUN_1408c2bc0: one tick,
    /// at the end of the node's list; the eraser tools are skipped). Returns the items with
    /// their new IDs.
    fn add_items(&mut self, parent: Id, mut items: Vec<Node>) -> Vec<Node> {
        self.remap_source_ids(&mut items);
        let mut out = Vec::new();
        for it in items {
            if never_inserted(&it.value) {
                continue;
            }
            let id = self.append(parent, it);
            out.push(self.seqs[&parent].iter().find(|n| n.id == id).cloned().expect("appended"));
        }
        out
    }

    /// deleteSelectedItems (scene side, _global.c ~1661070): each node's selected items deleted
    /// (FUN_1408c5d00), one entry per node. Returns the action, already applied.
    pub fn delete_selected(&mut self, sel: &[Selected]) -> Option<SwapItems> {
        let mut entries = Vec::new();
        for s in sel {
            let deleted: Vec<Node> = s.ids.iter().filter_map(|id| self.delete(s.parent, *id)).collect();
            if !deleted.is_empty() {
                entries.push(Swap { parent: s.parent, deleted, inserted: Vec::new() });
            }
        }
        (!entries.is_empty()).then(|| SwapItems::new("scene-delete-append-items-crdt", entries))
    }

    /// The selected items put through `m` in place, as the drag preview draws them. `m` is in
    /// scene units, so an item in an anchored group takes it in the group's frame, as
    /// commit_transform does.
    pub fn preview_transform(&mut self, sel: &[Selected], m: [f64; 6]) {
        let offsets = self.offsets();
        for s in sel {
            let m = in_frame(m, offsets.get(&s.parent));
            if let Some(seq) = self.seqs.get_mut(&s.parent) {
                for n in seq.iter_mut().filter(|n| s.ids.contains(&n.id)) {
                    transform(n, m);
                }
            }
        }
    }

    /// The pending transform's commit (FUN_1409b48a0 with FUN_1408c3570), per node: the
    /// originals deleted; the clones added untransformed (source IDs remapped, one tick each);
    /// those deleted again; then each clone transformed by `m` (FUN_140b3d4d0; the change ID
    /// stays) and added once more after a second remap. So each final copy costs two ticks and
    /// leaves a tombstone run of the untransformed copies before it. The edit is taken into the
    /// node's frame: T = translate(g) * m * translate(-g) with g the node's offset (0x1408c3590:
    /// QTransform::fromTranslate and operator*). Returns the action, already applied, and the
    /// new selection (the final copies).
    pub fn commit_transform(&mut self, sel: &[Selected], m: [f64; 6]) -> Option<(Vec<anchor::Step>, Vec<Selected>)> {
        let mut entries = Vec::new();
        let mut now = Vec::new();
        let offsets = self.offsets();
        for s in sel {
            let m = in_frame(m, offsets.get(&s.parent));
            let clones = self.clones(s);
            if clones.is_empty() {
                continue;
            }
            let deleted: Vec<Node> = s.ids.iter().filter_map(|id| self.delete(s.parent, *id)).collect();
            let first = self.add_items(s.parent, clones);
            let mut again: Vec<Node> = first.clone();
            self.remap_source_ids(&mut again);
            for n in &first {
                self.delete(s.parent, n.id);
            }
            let mut fin = Vec::new();
            for mut c in again {
                transform(&mut c, m);
                let id = self.append(s.parent, c);
                fin.push(self.seqs[&s.parent].iter().find(|n| n.id == id).cloned().expect("appended"));
            }
            now.push(Selected { parent: s.parent, ids: fin.iter().map(|n| n.id).collect() });
            entries.push(Swap { parent: s.parent, deleted, inserted: fin });
        }
        if entries.is_empty() {
            return None;
        }
        let mut steps: Vec<anchor::Step> = vec![Box::new(SwapItems::new("scene-delete-append-items-crdt", entries))];
        // The anchor manager exists with the root text (FUN_1408a61f0); its positions need the
        // layout. APPROX(0x1409b5159): without the app's fonts there is no layout, so the copies
        // stay where the commit put them and the page differs from the app's.
        let has_root = self.text.as_ref().map_or_else(|| self.rest.iter().any(|b| matches!(b.body, BlockBody::RootText(_))), |t| t.has_root());
        if has_root {
            // FUN_14096ca70 writes out placeholder lines first (the first cluster's call).
            self.commit_placeholder(&mut steps);
            match self.text_layout() {
                Some((doc, lay)) => {
                    let t = anchor::Text { doc: &doc, lay: &lay };
                    let mut placed = Vec::new();
                    for s in &now {
                        placed.extend(self.reanchor(s, &t, &mut steps));
                    }
                    // UX-FIX(FUN_140975b10): app clears the node selections (FUN_1408c46d0), so
                    // a Shift-toggle after a move no longer sees the moved items; we keep the
                    // re-anchored copies as the selection, as a page without text does.
                    now = placed;
                }
                None => log::warn!("no text layout (app fonts missing): selection not re-anchored"),
            }
        }
        Some((steps, now))
    }

    /// cloneAddAndSelectItems (FUN_14043a060, then FUN_1409af310 on the scene): the clipboard
    /// items scaled by `scale` about the origin (unless 1); each image's picture stored again
    /// through `persist` with a new file and key and a table entry (FUN_1409b1a90; the key's
    /// change ID and field 2 kept; one without a picture is dropped); then moved so their bounds
    /// centre on `pos` and added at the end of the layer's own node. Returns the action, already
    /// applied, and the selection of the new items.
    pub fn paste(&mut self, layer: Id, items: &[Node], scale: f64, pos: (f64, f64), persist: &mut dyn FnMut(&Picture) -> Result<Persisted>) -> Option<(SwapItems, Vec<Selected>)> {
        let mut out = Vec::new();
        for it in items {
            let mut it = it.clone();
            it.id = Id::default();
            if !fuzzy_one(scale) {
                transform(&mut it, [scale, 0.0, 0.0, scale, 0.0, 0.0]);
            }
            if let Some(img) = it.image.as_deref() {
                let Some(pic) = img.pic.clone() else {
                    log::warn!("dropping inserted image item, failed to load source image ref");
                    continue;
                };
                match persist(&pic).and_then(|p| self.add_image_entry(&p).map(|_| p)) {
                    Ok(p) => it.edit_image(|i| {
                        i.key = p.key;
                        i.pic = Some(Arc::new(p.pic));
                    }),
                    Err(e) => {
                        log::warn!("failed to persist image resource: {e:#}");
                        log::warn!("dropping inserted image item, failed to load source image ref");
                        continue;
                    }
                }
            }
            out.push(it);
        }
        self.add_and_select(layer, out, pos)
    }
}

/// A scene-space edit in a node's frame: translate(g) * m * translate(-g) (Qt order), g the
/// node's offset.
fn in_frame(m: [f64; 6], g: Option<&(f64, f64)>) -> [f64; 6] {
    let (gx, gy) = g.copied().unwrap_or((0.0, 0.0));
    place::mul(&place::mul(&[1.0, 0.0, 0.0, 1.0, gx, gy], &m), &[1.0, 0.0, 0.0, 1.0, -gx, -gy])
}

/// `r` moved by `sign` times the offset `g` rounded to a point (QPointF::toPoint).
fn shifted(r: (i64, i64, i64, i64), g: Option<&(f64, f64)>, sign: i64) -> (i64, i64, i64, i64) {
    match g {
        Some(&(x, y)) => (r.0 + sign * place::q_round(x), r.1 + sign * place::q_round(y), r.2, r.3),
        None => r,
    }
}

/// An item's boundingRect (slot +0x18): a line's (FUN_140b3d760), an image's mapped rect.
pub fn item_rect(n: &Node) -> Option<RectF> {
    if let Some(i) = &n.image {
        let b = i.bounds();
        return Some((b[0], b[1], b[2], b[3]));
    }
    line_of(n).and_then(line_rect)
}

/// The rect test of selectArea (slot +0x40) for a selectable item; None for one that is not
/// selectable. An image is (SceneImageItem's isSelectable, inferred true as for any image).
fn item_hits(n: &Node, r: (i64, i64, i64, i64)) -> Option<bool> {
    if let Some(i) = &n.image {
        return Some(i.intersects(r));
    }
    let l = line_of(n).filter(|l| selectable(l))?;
    Some(line_hits(l, r))
}

/// An item through the affine `m` (a then m): a line's points (FUN_140b3d4d0), an image's
/// transform (slot +0x58 with ID 0, field 2 kept).
pub fn transform(n: &mut Node, m: [f64; 6]) {
    if let Some(Sub { v: ItemValue::Line(l), .. }) = &mut n.value {
        transform_line(l, m);
    }
    n.edit_image(|i| i.apply(&m, None));
}

/// Slot +0x48: a line's float points moved in f32, `x + (float)dx` (FUN_1405b8440 ->
/// FUN_140b3ffd0: cvtpd2ps then addss), an image's transform times a translation
/// (FUN_140449940).
fn translate(n: &mut Node, off: (f64, f64)) {
    let (dx, dy) = (off.0 as f32, off.1 as f32);
    if let Some(Sub { v: ItemValue::Line(l), .. }) = &mut n.value {
        match l.points.as_mut().map(|p| &mut p.v) {
            Some(lines::Points::V2(pts)) => {
                for q in pts.iter_mut() {
                    (q.x, q.y) = (q.x + dx, q.y + dy);
                }
            }
            Some(lines::Points::V1(pts)) => {
                for q in pts.iter_mut() {
                    (q[0], q[1]) = (q[0] + dx, q[1] + dy);
                }
            }
            None => {}
        }
    }
    n.edit_image(|i| i.apply(&[1.0, 0.0, 0.0, 1.0, off.0, off.1], None));
}

/// The pictures of the image items, from `get` (a clone carries its decoded picture, as
/// FUN_1409a75b0 loads it before the copy).
pub fn fill_pictures(items: &mut [Node], get: impl Fn(&[u8; 16]) -> Option<Arc<Picture>>) {
    for n in items {
        if let Some(i) = n.image.as_deref_mut()
            && i.pic.is_none()
        {
            i.pic = get(&i.key);
        }
    }
}

/// qFuzzyCompare(s, 1): |s - 1| * 1e12 <= min(|s|, 1).
pub fn fuzzy_one(s: f64) -> bool {
    (s - 1.0).abs() * 1e12 <= s.abs().min(1.0)
}

/// getItemBoundingRect (FUN_14043f320): the union of the items' bounding rects.
pub fn items_rect(items: &[Node]) -> Option<RectF> {
    items.iter().filter_map(item_rect).fold(None, unite)
}

/// getSelectionPastePos (FUN_14043fb50): the centre point for a paste of `items` at `pos`,
/// moved so the pasted box stays inside `bounds` on the left, right and top (left wins; no
/// bottom clamp). `at_cursor` is the text cursor case, which first puts the box's top left on
/// `pos`.
pub fn paste_pos(items: &[Node], bounds: RectF, pos: (f64, f64), at_cursor: bool) -> (f64, f64) {
    let r = items_rect(items).unwrap_or_default();
    let mut p = pos;
    if at_cursor {
        p = (p.0 + r.2 * 0.5, p.1 + r.3 * 0.5);
    }
    let c = (p.0 - r.2 * 0.5, p.1 - r.3 * 0.5, r.2, r.3);
    let inside = c.0 >= bounds.0 && c.1 >= bounds.1 && c.0 + c.2 <= bounds.0 + bounds.2 && c.1 + c.3 <= bounds.1 + bounds.3;
    if inside {
        return p;
    }
    let dx = if c.0 < bounds.0 {
        bounds.0 - c.0
    } else if c.0 + c.2 > bounds.0 + bounds.2 {
        bounds.0 + bounds.2 - (c.0 + c.2)
    } else {
        0.0
    };
    let dy = if c.1 < bounds.1 { bounds.1 - c.1 } else { 0.0 };
    (p.0 + dx, p.1 + dy)
}

pub mod anchor;
pub mod cluster;

#[cfg(test)]
mod tests;
