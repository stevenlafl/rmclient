//! The layers foldout's edits to a page's scene (docs/traces/layers.md): SceneController's
//! addLayer, deleteLayer, moveLayer, mergeLayerDown, setLayerName, setLayerVisible,
//! setCurrentLayer, setBackgroundVisible and setRootDocumentVisible, each an action on the
//! scene's stack (FUN_1408f3c70: init, then redo), applied to the page's blocks the way the
//! app's CRDT tree writes them. Addresses are reMarkable.exe 3.29.0.1804.
//!
//! The page is a `lines::File`; an edit changes its blocks and `bytes` writes them in the
//! app's writer order (FUN_140a094e0, lines-format.md "Order"). IDs come from the scene's one
//! clock (tree +0xc8, `author << 48 | counter`), each tick FUN_1408e43e0.

use crate::crdt;
use crate::lines::{self, Block, BlockBody, File, Id, Item, ItemValue, Lww, MoveParent, Str, Sub, TreeMove, TreeNode};
use crate::scene::ROOT;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// The foldout's limit (LayersFoldout.qml newLayerRow `count >= 5`; add-layer-crdt::initialize
/// refuses a sixth, FUN_14095c080 `4 < count`).
pub const MAX_LAYERS: usize = 5;

/// A row of Scene::layerStates (FUN_1408a79a0, the lambda FUN_1408a36a0): name (node +0x140),
/// visible (+0x160) and node ID (+0x18).
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub node: Id,
    pub name: String,
    pub visible: bool,
}

/// Each node's parent by its latest SceneTreeMove (the move log applied in ID order, FUN_1408e0810).
/// A move's node is field 2, or field 1 when field 2 is zero (a node's creation record,
/// FUN_1408dd9f0, carries the node as its own ID). A parent of 0:0 is the deleted state
/// deleteNode FUN_1408e03b0 writes. Inferred: that the latest move by ID decides (the app's
/// cycle check FUN_1408e2ee0 is not modelled).
pub fn parents(f: &File) -> HashMap<Id, Id> {
    let uuid = uuids(f);
    let mut best: HashMap<Id, (Id, Id)> = HashMap::new();
    for b in &f.blocks {
        let BlockBody::TreeMove(m) = &b.body else { continue };
        let Some(id) = m.tree_id else { continue };
        let node = m.node_id.filter(|n| n.counter != 0).unwrap_or(id);
        let parent = m.parent.as_ref().and_then(|p| p.id).unwrap_or_default();
        match best.get(&node) {
            Some((prev, _)) if !crdt::less_sort(*prev, id, &uuid) => {}
            _ => {
                best.insert(node, (id, parent));
            }
        }
    }
    best.into_iter().map(|(n, (_, p))| (n, p)).collect()
}

/// Whether a group item under `parent` stands for its node: the node's parent is `parent`
/// (FUN_1408cad10 links a group item to the child only then; the walks FUN_1408d1670 and
/// FUN_1408c38d0 skip an unlinked one, item +0x50 null). A node with no move is taken as
/// attached where its group item is (inferred; every app-written node has a creation move).
pub fn attached(parents: &HashMap<Id, Id>, node: Id, parent: Id) -> bool {
    parents.get(&node).is_none_or(|p| *p == parent)
}

fn uuids(f: &File) -> impl Fn(u16) -> [u8; 16] + use<> {
    let t: HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
    move |a| t.get(&a).copied().unwrap_or([0; 16])
}

/// An item's last ID: its run covers `id .. id + max(1, deleted length) - 1`.
fn last_id(i: &Item) -> Id {
    let id = i.id.unwrap_or_default();
    Id { author: id.author, counter: id.counter + u64::from(i.deleted_length.unwrap_or(0).max(1)) - 1 }
}

fn live(i: &Item) -> bool {
    i.deleted_length.unwrap_or(0) == 0
}

fn group_node(i: &Item) -> Option<Id> {
    match i.value.as_ref().map(|v| &v.v) {
        Some(ItemValue::Group(g)) => g.node_id,
        _ => None,
    }
}

/// The block indexes of `parent`'s items in sequence order, tombstones included (crdt::order).
fn sequence(f: &File, parent: Id) -> Vec<usize> {
    let uuid = uuids(f);
    let mut at = HashMap::new();
    let mut items = Vec::new();
    for (k, b) in f.blocks.iter().enumerate() {
        if let BlockBody::Item(i) = &b.body
            && i.parent == Some(parent)
            && let Some(id) = i.id
        {
            at.insert(id, k);
            items.push(i.clone());
        }
    }
    crdt::order(items, &uuid).into_iter().filter_map(|i| at.get(&i.id?).copied()).collect()
}

fn item(f: &File, k: usize) -> &Item {
    match &f.blocks[k].body {
        BlockBody::Item(i) => i,
        _ => unreachable!("sequence gives item blocks"),
    }
}

fn item_mut(f: &mut File, k: usize) -> &mut Item {
    match &mut f.blocks[k].body {
        BlockBody::Item(i) => i,
        _ => unreachable!("sequence gives item blocks"),
    }
}

/// Scene::layerStates: the live group items of the root's sequence whose node is linked, in
/// sequence order (index 0 is the bottom layer).
pub fn layers(f: &File) -> Vec<Layer> {
    let par = parents(f);
    let nodes: HashMap<Id, &TreeNode> = f
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::TreeNode(n) => Some((n.id?, n)),
            _ => None,
        })
        .collect();
    sequence(f, ROOT)
        .into_iter()
        .map(|k| item(f, k))
        .filter(|i| live(i))
        .filter_map(group_node)
        .filter(|n| attached(&par, *n, ROOT))
        .map(|node| {
            let n = nodes.get(&node);
            Layer {
                node,
                name: n.and_then(|n| n.label.as_ref()).and_then(|l| l.value.as_ref()).map(|s| s.v.text()).unwrap_or_default(),
                visible: n.and_then(|n| n.visible.as_ref()).and_then(|l| l.value).is_none_or(|v| v != 0),
            }
        })
        .collect()
}

fn info(f: &File) -> Option<&lines::SceneInfo> {
    f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::SceneInfo(s) => Some(s),
        _ => None,
    })
}

/// Scene::currentLayer FUN_1408a57a0: the index of SceneInfo currentLayer's node, 0 when it
/// names no layer.
pub fn current(f: &File) -> usize {
    let id = info(f).and_then(|s| s.current_layer.as_ref()).and_then(|l| l.value).unwrap_or_default();
    layers(f).iter().position(|l| l.node == id).unwrap_or(0)
}

/// SceneInfo backgroundVisible (scene +0x110), true when absent (the constructor's default).
pub fn background_visible(f: &File) -> bool {
    info(f).and_then(|s| s.background_visible.as_ref()).and_then(|l| l.value).is_none_or(|v| v != 0)
}

/// SceneInfo rootDocumentVisible (scene +0x120), true when absent.
pub fn root_document_visible(f: &File) -> bool {
    info(f).and_then(|s| s.root_document_visible.as_ref()).and_then(|l| l.value).is_none_or(|v| v != 0)
}

/// SceneController rootDocumentLength: the root text's live characters (UTF-16 units).
pub fn root_document_length(f: &File) -> usize {
    f.blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::RootText(t) => t.text.as_ref().and_then(|x| x.items.as_ref()),
            _ => None,
        })
        .flat_map(|i| i.items.iter())
        .filter(|it| it.deleted_length.unwrap_or(0) == 0)
        .filter_map(|it| it.value.as_ref())
        .map(|v| v.text.text().encode_utf16().count())
        .sum()
}

/// A page's scene being edited, with its clock and the desktop's author index.
pub struct Page {
    pub file: File,
    clock: u64,
    author: u16,
    /// Blocks merged into others by this edit, removed when it ends.
    dead: HashSet<usize>,
}

impl Page {
    /// The scene as the worker holds it: `bytes` read, then initPage's setAuthor
    /// (FUN_1408a54e0) with `author` (the library's authorId). `loaded` says the bytes come from
    /// the page file rather than a scene held in memory: the writer writes PageStats loads as
    /// the stored value plus one (lines-format.md, PageStats), so a page taken from disk gets
    /// that increment once. `migrated` is a page read from a legacy file (Conversion field 3).
    pub fn open(bytes: &[u8], author: &[u8; 16], loaded: bool, migrated: bool) -> Result<Page> {
        Self::from_file(File::read(bytes)?, author, loaded, migrated)
    }

    pub fn from_file(mut file: File, author: &[u8; 16], loaded: bool, migrated: bool) -> Result<Page> {
        let index = set_author(&mut file, author, migrated);
        if loaded {
            for b in &mut file.blocks {
                if let BlockBody::PageStats(p) = &mut b.body {
                    p.fields[0] = Some(p.fields[0].unwrap_or(0).wrapping_add(1));
                }
            }
        }
        let clock = clock(&file);
        Ok(Page { file, clock, author: index, dead: HashSet::new() })
    }

    /// The page as the app's writer would store it.
    pub fn bytes(&mut self) -> Vec<u8> {
        self.end();
        canonical(&mut self.file);
        self.file.write()
    }

    /// FUN_1408e43e0: the next ID.
    fn tick(&mut self) -> Id {
        self.clock += 1;
        Id { author: self.author, counter: self.clock }
    }

    fn end(&mut self) {
        if self.dead.is_empty() {
            return;
        }
        let dead = std::mem::take(&mut self.dead);
        let mut k = 0;
        self.file.blocks.retain(|_| {
            k += 1;
            !dead.contains(&(k - 1))
        });
    }

    pub fn layers(&self) -> Vec<Layer> {
        layers(&self.file)
    }

    pub fn current(&self) -> usize {
        current(&self.file)
    }

    fn info_mut(&mut self) -> &mut lines::SceneInfo {
        if info(&self.file).is_none() {
            // APPROX: the app's writer (FUN_1409f92f0) writes every SceneInfo field; a page with
            // no SceneInfo block gets one holding only what the edit sets.
            let at = self.file.blocks.iter().rposition(|b| matches!(b.body, BlockBody::Authors(_) | BlockBody::Conversion(_) | BlockBody::PageStats(_))).map_or(0, |i| i + 1);
            let s = lines::SceneInfo {
                current_layer: None,
                background_visible: None,
                root_document_visible: None,
                paper_size: None,
                extended_content_rect: None,
                paper_size_f: None,
                lww_paper_size_f: None,
                preferred_layout: None,
                extra: Vec::new(),
            };
            self.file.blocks.insert(at, Block { tag: lines::tag::SCENE_INFO, version: 1, min_version: 0, extra_header: Vec::new(), body: BlockBody::SceneInfo(s) });
            self.dead = self.dead.iter().map(|&d| if d >= at { d + 1 } else { d }).collect();
        }
        self.file
            .blocks
            .iter_mut()
            .find_map(|b| match &mut b.body {
                BlockBody::SceneInfo(s) => Some(s),
                _ => None,
            })
            .expect("inserted above")
    }

    fn node_mut(&mut self, id: Id) -> Option<&mut TreeNode> {
        self.file.blocks.iter_mut().find_map(|b| match &mut b.body {
            BlockBody::TreeNode(n) if n.id == Some(id) => Some(n),
            _ => None,
        })
    }

    /// Scene::setCurrentLayer FUN_1408aa470: for an index below the layer count, a tick and
    /// currentLayer = that layer's node (0:0 for a negative index). It ticks even when the
    /// layer is already current.
    fn set_current_layer(&mut self, index: i64) {
        let ls = self.layers();
        if index >= ls.len() as i64 {
            return;
        }
        let node = if index < 0 { Id::default() } else { ls[index as usize].node };
        let ts = self.tick();
        self.info_mut().current_layer = Some(Lww { timestamp: Some(ts), value: Some(node), extra: Vec::new() });
    }

    /// SceneSetCurrentLayerAction (redo FUN_140958470).
    pub fn set_current(&mut self, index: usize) -> bool {
        self.set_current_layer(index as i64);
        true
    }

    /// SceneSetLayerNameActionCrdt (redo FUN_14095e1d0, setter FUN_1408cfac0): the label takes a
    /// tick unless it is stamped and already equal.
    pub fn set_name(&mut self, index: usize, name: &str) -> bool {
        let Some(l) = self.layers().get(index).cloned() else { return false };
        let same = self.node_mut(l.node).and_then(|n| n.label.as_ref()).is_some_and(|lw| {
            lw.timestamp.is_some_and(|t| t.counter != 0) && lw.value.as_ref().is_some_and(|s| s.v.text() == name)
        });
        if !same {
            let ts = self.tick();
            if let Some(n) = self.node_mut(l.node) {
                n.label = Some(label(ts, name));
            }
        }
        true
    }

    /// SceneSetLayerVisibleActionCrdt (redo FUN_14095e3d0, setter FUN_1408cfb60): a tick when
    /// the flag was never stamped or changes.
    pub fn set_visible(&mut self, index: usize, visible: bool) -> bool {
        let Some(l) = self.layers().get(index).cloned() else { return false };
        let stamp = self.node_mut(l.node).and_then(|n| n.visible.as_ref()).is_none_or(|lw| {
            lw.timestamp.is_none_or(|t| t.counter == 0) || lw.value.is_none_or(|v| (v != 0) != visible)
        });
        if stamp {
            let ts = self.tick();
            if let Some(n) = self.node_mut(l.node) {
                n.visible = Some(Lww { timestamp: Some(ts), value: Some(visible as u8), extra: Vec::new() });
            }
        }
        true
    }

    /// SceneSetBackgroundVisibleAction (redo FUN_1409583c0, setter FUN_1408aa340): a tick only
    /// when the value changes.
    pub fn set_background_visible(&mut self, v: bool) -> bool {
        if background_visible(&self.file) != v {
            let ts = self.tick();
            self.info_mut().background_visible = Some(Lww { timestamp: Some(ts), value: Some(v as u8), extra: Vec::new() });
        }
        true
    }

    /// SceneSetRootDocumentVisibleAction (redo FUN_14095e5e0, setter FUN_1408aad70): a tick only
    /// when the value changes.
    pub fn set_root_document_visible(&mut self, v: bool) -> bool {
        if root_document_visible(&self.file) != v {
            let ts = self.tick();
            self.info_mut().root_document_visible = Some(Lww { timestamp: Some(ts), value: Some(v as u8), extra: Vec::new() });
        }
        true
    }

    /// SceneAddLayerActionCrdt: init refuses a sixth layer (FUN_14095c080); redo
    /// (FUN_14095d320) names it with FUN_1408a88d0, adds it under the root (FUN_1408dfdb0) and
    /// makes it current.
    pub fn add_layer(&mut self) -> bool {
        let ls = self.layers();
        if ls.len() > MAX_LAYERS - 1 {
            log::debug!("add-layer-crdt::initialize: too many layers: {}", ls.len());
            return false;
        }
        // FUN_1408a88d0(-1): "Layer %1" from count + 1 up, the first no layer already has.
        let mut n = ls.len();
        let name = loop {
            n += 1;
            let s = format!("Layer {n}");
            if !ls.iter().any(|l| l.name == s) {
                break s;
            }
        };
        self.add_node(ROOT, &name);
        let count = self.layers().len() as i64;
        self.set_current_layer(count - 1);
        true
    }

    /// SceneTree FUN_1408dfdb0(parent, name, -1): the node ID is a tick; its creation move record
    /// (FUN_1408dd9f0: the node as the move's ID, field 2 0:0, field 3 1, the parent); the label
    /// stamped with a tick when the name is not empty (FUN_1408cfac0), visible true at 0:0; then
    /// a group item, a tick, at the end of the parent's sequence (FUN_1408c8820).
    fn add_node(&mut self, parent: Id, name: &str) -> Id {
        let id = self.tick();
        self.file.blocks.push(Block {
            tag: lines::tag::SCENE_TREE_MOVE,
            version: 1,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeMove(TreeMove { tree_id: Some(id), node_id: Some(Id::default()), is_update: Some(1), parent: Some(MoveParent { id: Some(parent), extra: Vec::new() }), extra: Vec::new() }),
        });
        let lbl = if name.is_empty() { label(Id::default(), "") } else { label(self.tick(), name) };
        self.file.blocks.push(Block {
            tag: lines::tag::SCENE_TREE_NODE,
            version: 2,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeNode(TreeNode {
                id: Some(id),
                label: Some(lbl),
                visible: Some(Lww { timestamp: Some(Id::default()), value: Some(1), extra: Vec::new() }),
                anchor_old: None,
                anchor_type_old: None,
                anchor_threshold_old: None,
                anchor_id: None,
                anchor_type: None,
                anchor_threshold: None,
                anchor_origin_x: None,
                extra: Vec::new(),
            }),
        });
        let ts = self.tick();
        self.insert(parent, None, ts, ItemValue::Group(lines::Group { node_id: Some(id) }), GROUP);
        id
    }

    /// Inserts an item with ID `id` into `parent`'s sequence before the entry `before` (None:
    /// at the end), FUN_1408c81e0: left is the last ID of the entry before it, tombstones
    /// included, right the entry's ID (0:0 at the end). `header` is the block's tag, version
    /// and minimum version.
    fn insert(&mut self, parent: Id, before: Option<usize>, id: Id, value: ItemValue, header: (u8, u8, u8)) {
        let seq: Vec<usize> = sequence(&self.file, parent).into_iter().filter(|k| !self.dead.contains(k)).collect();
        let pos = before.and_then(|b| seq.iter().position(|&k| k == b)).unwrap_or(seq.len());
        let left = pos.checked_sub(1).map(|p| last_id(item(&self.file, seq[p]))).unwrap_or_default();
        let right = before.filter(|_| pos < seq.len()).map(|b| item(&self.file, b).id.unwrap_or_default()).unwrap_or_default();
        self.file.blocks.push(Block {
            tag: header.0,
            version: header.1,
            min_version: header.2,
            extra_header: Vec::new(),
            body: BlockBody::Item(Item {
                parent: Some(parent),
                id: Some(id),
                left: Some(left),
                right: Some(right),
                deleted_length: Some(0),
                value: Some(Sub { v: value, extra: Vec::new() }),
                extra: Vec::new(),
            }),
        });
    }

    /// FUN_1408ce450 on a live entry: deleted length 1 and no value (written as a tombstone,
    /// tag 0x08, FUN_140a076f0), then joined with a deleted next entry and into a deleted
    /// previous one when the runs chain (FUN_1408c3e60: same author, the next counter follows
    /// on, its left is this run's last ID, same right). No tick.
    fn delete_item(&mut self, parent: Id, k: usize) {
        if !live(item(&self.file, k)) {
            return;
        }
        // The order is taken while the item is live: crdt::order emits a run that integrate
        // joins with the one before it only once, so a deleted item that chains would vanish
        // from it.
        let seq: Vec<usize> = sequence(&self.file, parent).into_iter().filter(|x| !self.dead.contains(x)).collect();
        {
            let b = &mut self.file.blocks[k];
            b.tag = lines::tag::TOMBSTONE_ITEM;
            b.version = 1;
            b.min_version = 1;
            let i = item_mut(&mut self.file, k);
            i.deleted_length = Some(1);
            i.value = None;
        }
        let Some(p) = seq.iter().position(|&x| x == k) else { return };
        let chains = |a: &Item, b: &Item| {
            let la = last_id(a);
            let bi = b.id.unwrap_or_default();
            !live(a) && !live(b) && bi.author == la.author && bi.counter == la.counter + 1 && b.left == Some(la) && a.right == b.right
        };
        let mut cur = k;
        if let Some(&n) = seq.get(p + 1)
            && chains(item(&self.file, cur), item(&self.file, n))
        {
            let add = item(&self.file, n).deleted_length.unwrap_or(1);
            let i = item_mut(&mut self.file, cur);
            i.deleted_length = Some(i.deleted_length.unwrap_or(1) + add);
            self.dead.insert(n);
        }
        if let Some(prev) = p.checked_sub(1).map(|q| seq[q])
            && chains(item(&self.file, prev), item(&self.file, cur))
        {
            let add = item(&self.file, cur).deleted_length.unwrap_or(1);
            let i = item_mut(&mut self.file, prev);
            i.deleted_length = Some(i.deleted_length.unwrap_or(1) + add);
            self.dead.insert(cur);
            cur = prev;
        }
        let _ = cur;
    }

    /// SceneTree deleteNode FUN_1408e03b0: a tick, and a move record for the node with parent
    /// 0:0 and field 3 0 (FUN_1408e0f40). The group item in the old parent stays as it is,
    /// unlinked.
    fn delete_node(&mut self, node: Id) {
        if node == ROOT {
            log::warn!("deleteNode: Can't delete root node {node}");
            return;
        }
        let ts = self.tick();
        self.file.blocks.push(Block {
            tag: lines::tag::SCENE_TREE_MOVE,
            version: 1,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeMove(TreeMove { tree_id: Some(ts), node_id: Some(node), is_update: Some(0), parent: Some(MoveParent { id: Some(Id::default()), extra: Vec::new() }), extra: Vec::new() }),
        });
    }

    /// createEraseItemsActions FUN_1409931c0 for `node`: its live items deleted
    /// (SceneDeleteItemsActionCrdt) and each linked child group erased the same way, then
    /// deleted (SceneDeleteGroupActionCrdt redo FUN_14095d580: deleteNode).
    fn erase(&mut self, node: Id) {
        let par = parents(&self.file);
        let seq = sequence(&self.file, node);
        let mut groups = Vec::new();
        for k in seq {
            let i = item(&self.file, k);
            if !live(i) {
                continue;
            }
            match group_node(i) {
                Some(g) if attached(&par, g, node) => groups.push(g),
                Some(_) => {}
                None => self.delete_item(node, k),
            }
        }
        for g in groups {
            self.erase(g);
            self.delete_node(g);
        }
    }

    /// deleteLayer's macro (lambda FUN_14042be20): SceneDeleteLayerActionCrdt, then the erase
    /// actions for the layer's items. The AddLayer the lambda appends when this is the only
    /// layer cannot come from the foldout (layerTrashEnabled is `count > 1`).
    pub fn delete_layer(&mut self, index: usize) -> bool {
        let ls = self.layers();
        let Some(l) = ls.get(index).cloned() else {
            log::warn!("delete-layer-crdt::initialize: invalid layer {index}");
            return false;
        };
        // Redo FUN_14095d620.
        let cur = self.current() as i64;
        self.delete_node(l.node);
        let idx = index as i64;
        let count = self.layers().len() as i64;
        if cur > idx || cur == count {
            self.set_current_layer(cur - 1);
        }
        self.erase(l.node);
        if ls.len() == 1 {
            // Unreachable from the foldout; FUN_14042be20 adds a layer back here.
            self.add_layer();
        }
        true
    }

    /// SceneMoveLayerActionCrdt: init checks `0 <= dst < count` (FUN_14095c6b0); redo
    /// (FUN_14095df40) works out where the current layer ends up, moves the node
    /// (changePosition FUN_1408df3c0 -> FUN_1408cde00) and makes that layer current.
    pub fn move_layer(&mut self, index: usize, dst: i64) -> bool {
        let ls = self.layers();
        if dst < 0 || dst >= ls.len() as i64 {
            log::warn!("move-layer-crdt::initialize: invalid dst index: {dst}");
            return false;
        }
        let Some(l) = ls.get(index).cloned() else { return false };
        let src = index as i64;
        let cur = self.current() as i64;
        let mut new_cur = dst;
        if cur != src {
            let c = if cur < src { cur } else { cur - 1 };
            new_cur = if c < dst { c } else { c + 1 };
        }
        self.change_position(ROOT, l.node, dst);
        self.set_current_layer(new_cur);
        true
    }

    /// FUN_1408cde00(parent, node, dst, 0): walks the parent's live entries counting the other
    /// linked groups (and any non-group item); the node's own group item stays only when it is
    /// already at `dst`, else it is deleted and a new group item (a tick) goes in before the
    /// first live entry met while the count equals `dst`, or at the end.
    fn change_position(&mut self, parent: Id, node: Id, dst: i64) {
        let par = parents(&self.file);
        let seq: Vec<usize> = sequence(&self.file, parent).into_iter().filter(|k| !self.dead.contains(k)).collect();
        let mut count = 0i64;
        let mut anchor = None;
        let mut kept = false;
        let mut doomed = Vec::new();
        for k in seq {
            let i = item(&self.file, k);
            if !live(i) {
                continue;
            }
            let g = group_node(i);
            if g == Some(node) {
                if kept || count != dst {
                    doomed.push(k);
                } else {
                    kept = true;
                }
                continue;
            }
            if anchor.is_none() && count == dst {
                anchor = Some(k);
            }
            if g.is_none_or(|g| attached(&par, g, parent)) {
                count += 1;
            }
        }
        for k in doomed {
            self.delete_item(parent, k);
        }
        if !kept {
            let ts = self.tick();
            self.insert(parent, anchor, ts, ItemValue::Group(lines::Group { node_id: Some(node) }), GROUP);
        }
    }

    /// SceneMergeLayerDownActionCrdt: init needs `1 <= index < count` (FUN_14095c330); redo
    /// (FUN_14095d840) moves each live item of the layer into the one below: a linked child
    /// group changes parent (FUN_1408de730), any other item is copied (the copy constructor
    /// clears a line's move ID, FUN_1405b5930) and appended (FUN_1408c2bc0, a tick each; lines
    /// of tools 8, 9, 10, 11 and 22 are refused and so dropped), then the originals are
    /// deleted, the layer's node deleted, and the current layer stepped down when it was at or
    /// above this one.
    pub fn merge_down(&mut self, index: usize) -> bool {
        let ls = self.layers();
        if index < 1 || index >= ls.len() {
            log::debug!("merge-layer-down-crdt::initialize: invalid layer: idx: {index}");
            return false;
        }
        let (src, dst) = (ls[index].node, ls[index - 1].node);
        let cur = self.current() as i64;
        let par = parents(&self.file);
        let mut originals = Vec::new();
        for k in sequence(&self.file, src) {
            let i = item(&self.file, k).clone();
            if !live(&i) {
                continue;
            }
            match group_node(&i) {
                Some(g) => {
                    if attached(&par, g, src) {
                        self.change_parent(g, dst);
                    }
                }
                None => {
                    originals.push(k);
                    let Some(mut v) = i.value.map(|v| v.v) else { continue };
                    if let ItemValue::Line(l) = &mut v {
                        if matches!(l.tool, Some(8 | 9 | 10 | 11 | 22)) {
                            continue;
                        }
                        l.move_id = l.move_id.map(|_| Id::default());
                    }
                    // The copy keeps the original's block header: the writer writes a block's
                    // version as read (lines-format.md), and a version 1 line's points are the
                    // 24-byte form.
                    let b = &self.file.blocks[k];
                    let header = (b.tag, b.version, b.min_version);
                    let ts = self.tick();
                    self.insert(dst, None, ts, v, header);
                }
            }
        }
        for k in originals {
            self.delete_item(src, k);
        }
        self.delete_node(src);
        if index as i64 <= cur {
            self.set_current_layer(cur - 1);
        }
        true
    }

    /// changeParent FUN_1408de730(node, parent, -1): a new group item at the end of the new
    /// parent (FUN_1408cde00, a tick), then a tick and a move record with field 3 1
    /// (FUN_1408e58c0). Inferred: the record's value is not written, as on creation records.
    fn change_parent(&mut self, node: Id, parent: Id) {
        self.change_position(parent, node, -1);
        let ts = self.tick();
        self.file.blocks.push(Block {
            tag: lines::tag::SCENE_TREE_MOVE,
            version: 1,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeMove(TreeMove { tree_id: Some(ts), node_id: Some(node), is_update: Some(1), parent: Some(MoveParent { id: Some(parent), extra: Vec::new() }), extra: Vec::new() }),
        });
    }
}

/// A new group item's block header (CrdtGroupItem, written as 1, 1).
const GROUP: (u8, u8, u8) = (lines::tag::GROUP_ITEM, 1, 1);

fn label(ts: Id, name: &str) -> Lww<Sub<Str>> {
    Lww { timestamp: Some(ts), value: Some(Sub { v: Str { encoding: 1, bytes: name.as_bytes().to_vec() }, extra: Vec::new() }), extra: Vec::new() }
}

/// setAuthor FUN_1408a54e0: the author's index in Uuid2Index (FUN_140a96510: the existing
/// entry, else the next index; inferred that the next is one above the highest read), and the
/// migration info when none is set (FUN_140a260a0: author:1, not on the device, migrated as
/// given).
fn set_author(f: &mut File, author: &[u8; 16], migrated: bool) -> u16 {
    if !f.blocks.iter().any(|b| matches!(b.body, BlockBody::Authors(_))) {
        f.blocks.insert(0, Block { tag: lines::tag::UUID2INDEX, version: 1, min_version: 1, extra_header: Vec::new(), body: BlockBody::Authors(lines::Authors { entries: Vec::new(), extra: Vec::new() }) });
    }
    let mut index = 0;
    for b in &mut f.blocks {
        if let BlockBody::Authors(t) = &mut b.body {
            index = match t.entries.iter().find(|e| &e.uuid == author) {
                Some(e) => e.index,
                None => {
                    let i = t.entries.iter().map(|e| e.index).max().unwrap_or(0) + 1;
                    t.entries.push(lines::Author { tag: 0x0c, uuid: *author, index: i, extra: Vec::new() });
                    i
                }
            };
        }
    }
    for b in &mut f.blocks {
        if let BlockBody::Conversion(c) = &mut b.body
            && c.id.is_none_or(|i| i.counter == 0)
        {
            c.id = Some(Id { author: index, counter: 1 });
            c.is_device = Some(0);
            c.field3 = Some(migrated as u8);
        }
    }
    index
}

/// The clock after the read: the highest counter of every ID the page holds (item runs to
/// their last ID, tree nodes and their LWW stamps, moves, SceneInfo stamps, root text). The
/// reader raises the tree's clock from nodes (FUN_1408e4220 with the node's highest ID,
/// FUN_1408c80c0, whose +0x38 is its sequence's highest counter), moves (FUN_1408e4170) and
/// the root text (FUN_140a794d0, text +0x178). Inferred as a whole from the tablet pairs
/// Lines_v2 -> Lines_v2_updated (highest item 24, next ID 25) and the two-layer series.
pub fn clock(f: &File) -> u64 {
    let mut m = 0u64;
    let mut id = |i: Option<Id>| {
        if let Some(i) = i {
            m = m.max(i.counter);
        }
    };
    for b in &f.blocks {
        match &b.body {
            BlockBody::SceneInfo(s) => {
                id(s.current_layer.as_ref().and_then(|l| l.timestamp));
                id(s.background_visible.as_ref().and_then(|l| l.timestamp));
                id(s.root_document_visible.as_ref().and_then(|l| l.timestamp));
                id(s.extended_content_rect.as_ref().and_then(|l| l.timestamp));
                id(s.lww_paper_size_f.as_ref().and_then(|l| l.timestamp));
                id(s.preferred_layout.as_ref().and_then(|l| l.timestamp));
            }
            BlockBody::TreeMove(t) => {
                id(t.tree_id);
                id(t.node_id);
            }
            BlockBody::TreeNode(n) => {
                id(n.id);
                id(n.label.as_ref().and_then(|l| l.timestamp));
                id(n.visible.as_ref().and_then(|l| l.timestamp));
                id(n.anchor_id.as_ref().and_then(|l| l.timestamp));
                id(n.anchor_type.as_ref().and_then(|l| l.timestamp));
                id(n.anchor_threshold.as_ref().and_then(|l| l.timestamp));
                id(n.anchor_origin_x.as_ref().and_then(|l| l.timestamp));
            }
            BlockBody::Item(i) => id(Some(last_id(i))),
            BlockBody::RootText(t) => {
                if let Some(items) = t.text.as_ref().and_then(|x| x.items.as_ref()) {
                    for it in &items.items {
                        let len = match (it.deleted_length.unwrap_or(0), &it.value) {
                            (d, _) if d > 0 => u64::from(d),
                            (_, Some(v)) if !v.text.bytes.is_empty() => v.text.text().encode_utf16().count() as u64,
                            _ => 1,
                        };
                        id(it.id.map(|i| Id { author: i.author, counter: i.counter + len - 1 }));
                    }
                }
                if let Some(fm) = t.text.as_ref().and_then(|x| x.formats.as_ref()) {
                    for e in &fm.entries {
                        id(e.timestamp);
                    }
                }
                id(t.field5.as_ref().and_then(|f| f.value.as_ref()).and_then(|l| l.timestamp));
            }
            _ => {}
        }
    }
    m
}

/// The writer's block order (FUN_140a094e0): Uuid2Index, Conversion, PageStats, SceneInfo,
/// the images table, every move sorted by ID, RootText, every node sorted by ID with the root
/// first, then each node's items sorted by ID, nodes in that order (FUN_140a98550 throughout:
/// counter, then author UUID). APPROX: blocks this build keeps raw (other than the images
/// table) and items whose parent has no node go last, in read order; the app drops the ones it
/// cannot read.
pub fn canonical(f: &mut File) {
    let uuid = uuids(f);
    let less = |a: Id, b: Id| {
        if crdt::less_sort(a, b, &uuid) {
            std::cmp::Ordering::Less
        } else if crdt::less_sort(b, a, &uuid) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    };
    let blocks = std::mem::take(&mut f.blocks);
    let mut head = Vec::new();
    let mut images = Vec::new();
    let mut moves = Vec::new();
    let mut text = Vec::new();
    let mut nodes = Vec::new();
    let mut items: HashMap<Id, Vec<Block>> = HashMap::new();
    let mut rest = Vec::new();
    let mut orphans = Vec::new();
    for b in blocks {
        match &b.body {
            BlockBody::Authors(_) | BlockBody::Conversion(_) | BlockBody::PageStats(_) | BlockBody::SceneInfo(_) => head.push(b),
            BlockBody::Raw(_) if b.tag == lines::tag::SCENE_IMAGES_TABLE => images.push(b),
            BlockBody::TreeMove(_) => moves.push(b),
            BlockBody::RootText(_) => text.push(b),
            BlockBody::TreeNode(_) => nodes.push(b),
            BlockBody::Item(i) => match i.parent {
                Some(p) => items.entry(p).or_default().push(b),
                None => orphans.push(b),
            },
            BlockBody::Raw(_) => rest.push(b),
        }
    }
    let rank = |b: &Block| match b.body {
        BlockBody::Authors(_) => 0,
        BlockBody::Conversion(_) => 1,
        BlockBody::PageStats(_) => 2,
        _ => 3,
    };
    head.sort_by_key(rank);
    let move_id = |b: &Block| match &b.body {
        BlockBody::TreeMove(m) => m.tree_id.unwrap_or_default(),
        _ => Id::default(),
    };
    moves.sort_by(|a, b| less(move_id(a), move_id(b)));
    let node_id = |b: &Block| match &b.body {
        BlockBody::TreeNode(n) => n.id.unwrap_or_default(),
        _ => Id::default(),
    };
    nodes.sort_by(|a, b| match (node_id(a) == ROOT, node_id(b) == ROOT) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => less(node_id(a), node_id(b)),
    });
    let item_id = |b: &Block| match &b.body {
        BlockBody::Item(i) => i.id.unwrap_or_default(),
        _ => Id::default(),
    };
    let mut out = head;
    out.extend(images);
    out.extend(moves);
    out.extend(text);
    let order: Vec<Id> = nodes.iter().map(node_id).collect();
    out.extend(nodes);
    for n in order {
        if let Some(mut v) = items.remove(&n) {
            v.sort_by(|a, b| less(item_id(a), item_id(b)));
            out.extend(v);
        }
    }
    let mut left: Vec<_> = items.into_values().flatten().collect();
    left.extend(orphans);
    out.extend(left);
    out.extend(rest);
    f.blocks = out;
}

#[cfg(test)]
mod tests;
