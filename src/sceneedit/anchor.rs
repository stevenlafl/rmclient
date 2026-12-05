//! The re-anchor after a commit on a page with root text (docs/traces/selection.md section 6):
//! FUN_140975b10 moves the committed copies out of their node and anchors each cluster of them
//! to a character of the root text (FUN_14096ca70, FUN_140971e20, FUN_140977bf0). Every step
//! the app pushes is returned as its own action, already applied; the caller folds them into
//! one undo step with the commit (FUN_1408f3920).

use super::cluster::{self, Shape};
use super::{line_of, translate, Node, PageScene, Selected, Swap, SwapItems};
use crate::lines::{self, Block, BlockBody, Id, ItemValue, Lww, MoveParent, Sub, TreeMove, TreeNode};
use crate::text::{Doc, Layout};

/// The anchor manager's threshold (manager +0x18), 35.748 scene units.
pub const THRESHOLD: f32 = 35.748_03;
/// An item wider and taller than this (0x140d6d0a8) always anchors Vertical (mode 2).
const BIG: f64 = 178.74015748031496;

pub type Step = Box<dyn crate::undo::Edit<PageScene>>;

/// The tree actions FUN_140977bf0 pushes, each already applied when pushed (the first redo
/// does nothing). Undo and later redos run the app's bodies:
/// - SceneCreateGroupActionCrdt: undo FUN_14095ee30 deleteNode (FUN_1408e03b0: a tick, a move
///   to 0:0, the group item left live); redo FUN_14095d470 with the node known, changeParent
///   (FUN_1408de730(node, layer, -1, 1)).
/// - SceneDeleteGroupActionCrdt: redo FUN_14095d580 deleteNode; undo FUN_14095eed0
///   changeParent(node, parent, -1, 1).
/// - SetAnchorIdAction: symmetric (undo slot FUN_14044a0c0 runs the redo FUN_1409773b0), the
///   ID it set swapped with the one it found each time.
///
/// changeParent here is layers.rs's shape: a new group item at the end of the parent (a tick),
/// then a tick and a move (field 3 1). APPROX(FUN_1408de730 tryRestore = 1): whether the
/// restore revives the node's old group item instead was not read.
pub enum TreeStep {
    CreateGroup { node: Id, layer: Id, first: bool },
    DeleteGroup { node: Id, parent: Id, first: bool },
    SetAnchorId { node: Id, id: Id, first: bool },
}

impl TreeStep {
    fn run(&mut self, s: &mut PageScene, undo: bool) {
        match self {
            TreeStep::CreateGroup { node, layer, .. } => {
                if undo {
                    s.delete_node(*node);
                } else {
                    s.change_parent(*node, *layer);
                }
            }
            TreeStep::DeleteGroup { node, parent, .. } => {
                if undo {
                    s.change_parent(*node, *parent);
                } else {
                    s.delete_node(*node);
                }
            }
            TreeStep::SetAnchorId { node, id, .. } => match s.text_layout() {
                Some((doc, lay)) => {
                    let t = Text { doc: &doc, lay: &lay };
                    *id = s.set_anchor_id(*node, *id, &t);
                }
                None => log::warn!("set-anchor-id: no text layout, {node} left as it is"),
            },
        }
    }

    fn first(&mut self) -> &mut bool {
        match self {
            TreeStep::CreateGroup { first, .. } | TreeStep::DeleteGroup { first, .. } | TreeStep::SetAnchorId { first, .. } => first,
        }
    }
}

impl crate::undo::Edit<PageScene> for TreeStep {
    fn redo(&mut self, s: &mut PageScene) {
        if std::mem::take(self.first()) {
            return;
        }
        self.run(s, false);
    }
    fn undo(&mut self, s: &mut PageScene) {
        self.run(s, true);
    }
    fn name(&self) -> &'static str {
        match self {
            TreeStep::CreateGroup { .. } => "create-group-crdt",
            TreeStep::DeleteGroup { .. } => "delete-group-crdt",
            TreeStep::SetAnchorId { .. } => "set-anchor-id",
        }
    }
}

/// The root text as the anchor manager reads it.
pub struct Text<'a> {
    pub doc: &'a Doc,
    pub lay: &'a Layout,
}

impl Text<'_> {
    /// FUN_14092e220: the text item's box.
    fn rect(&self) -> (f64, f64, f64, f64) {
        self.doc.item_rect(self.lay)
    }

    fn len(&self) -> i64 {
        self.doc.char_count() as i64
    }

    /// FUN_140974950: a point to a character index: above the text -1, below it the length,
    /// else FUN_14093a750's hit clamped to len - 1.
    fn index_at(&self, p: (f64, f64)) -> i64 {
        let (_, top, _, h) = self.rect();
        if p.1 < top {
            return -1;
        }
        if p.1 > top + h {
            return self.len();
        }
        (self.hit(p) as i64).min(self.len() - 1)
    }

    /// FUN_14093a750(text, x, y, 0): Qt's fuzzy hit test at y, and at half a line pitch above
    /// and below while those stay inside the document; the one whose caret (charPos) is
    /// nearest the point wins, the earlier probe on a tie.
    fn hit(&self, p: (f64, f64)) -> usize {
        let (_, top, _, h) = self.rect();
        let pitch = self.doc.line_pitch().unwrap_or(0.0);
        let probe = |y: f64| {
            let i = self.doc.hit_fuzzy(self.lay, p.0, y);
            let c = self.doc.caret_pos(self.lay, i as i64);
            (i, ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt())
        };
        let ly = p.1 - top;
        let mut best = probe(p.1);
        if ly - pitch * 0.5 > 0.0 {
            let c = probe(p.1 - pitch * 0.5);
            if c.1 < best.1 {
                best = c;
            }
        }
        if ly + pitch * 0.5 < h {
            let c = probe(p.1 + pitch * 0.5);
            if c.1 < best.1 {
                best = c;
            }
        }
        best.0
    }

    /// charPos (FUN_140934270) at the index clamped to [0, len - 1].
    fn pos(&self, i: i64) -> (f64, f64) {
        self.doc.char_pos(self.lay, i.min(self.len() - 1).max(0))
    }
}

/// FUN_1409741d0: whether an item meets the text's lines. Its rect grown up and down by a
/// third of the line pitch picks the first line (the index at its top left, at least 0);
/// the lines from there down to the grown rect's bottom are made to touch, the first raised
/// and the last lowered by 10. An image meets them when its own rect meets one; a line when
/// one of its points lies in a line rect its rect meets. No group offsets are added (the
/// item's own coordinates).
fn text_hit(t: &Text, n: &Node) -> bool {
    let Some(raw) = super::item_rect(n) else { return false };
    let v = t.doc.line_pitch().unwrap_or(0.0) / 3.0;
    let adj = (raw.0, raw.1 - v, raw.2, raw.3 + 2.0 * v);
    let idx = t.index_at((adj.0, adj.1)).max(0) as usize;
    let mut rects: Vec<(f64, f64, f64, f64)> = Vec::new();
    for r in t.doc.line_rects_from(t.lay, idx) {
        if r.1 > adj.1 + adj.3 {
            break;
        }
        rects.push(r);
    }
    for i in 1..rects.len() {
        let top = rects[i].1;
        rects[i - 1].3 = top - rects[i - 1].1;
    }
    if let Some(f) = rects.first_mut() {
        f.1 -= 10.0;
        f.3 += 10.0;
    }
    if let Some(l) = rects.last_mut() {
        l.3 += 10.0;
    }
    match line_of(n) {
        None => rects.iter().any(|r| cluster::intersects(*r, raw)),
        Some(_) => {
            let pts = cluster::gather(n);
            rects.iter().filter(|r| cluster::intersects(**r, raw)).any(|r| pts.iter().any(|p| cluster::contains(*r, *p)))
        }
    }
}

/// findGravity (FUN_140a58a30): the mean of every point of the items' leaves where they are
/// drawn, each weighted by max((100 - its distance outside the text's box widened by 50 each
/// side) / 100, 0.01) squared; the box's centre when nothing contributes.
fn gravity(leaves: &[(Node, (f64, f64))], body: (f64, f64, f64, f64)) -> (f64, f64) {
    let (l, r) = (body.0 - 50.0, body.0 + body.2 + 50.0);
    let (mut sw, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for (n, o) in leaves {
        for p in cluster::gather(n) {
            let (x, y) = (o.0 + p.0, o.1 + p.1);
            let out = if x < l { l - x } else if x > r { x - r } else { 0.0 };
            let w = ((100.0 - out) / 100.0f64).max(0.01).powi(2);
            sw += w;
            sx += w * x;
            sy += w * y;
        }
    }
    if sw > 0.0 {
        (sx / sw, sy / sw)
    } else {
        log::warn!("findGravity: no geometry contributed, items={}", leaves.len());
        (body.0 + body.2 / 2.0, body.1 + body.3 / 2.0)
    }
}

/// An item of the layer as the manager sees it, with the leaves of a group item.
struct LayerItem {
    node: Node,
    /// For a group item: its node.
    group: Option<Id>,
}

impl PageScene {
    fn tree_node_mut(&mut self, id: Id) -> Option<&mut TreeNode> {
        self.rest.iter_mut().find_map(|b| match &mut b.body {
            BlockBody::TreeNode(n) if n.id == Some(id) => Some(n),
            _ => None,
        })
    }

    /// Each node's parent by its latest move (layers::parents).
    pub(crate) fn parents_now(&self) -> std::collections::HashMap<Id, Id> {
        let f = lines::File { version_field: *b"6          ", blocks: self.rest.clone(), leftovers: Vec::new(), truncated_tail: Vec::new() };
        crate::layers::parents(&f)
    }

    /// A tree node's anchor and its own threshold (+0x190).
    pub(crate) fn node_anchor(&self, node: Id) -> Option<(crate::scene::Anchor, Option<f32>)> {
        self.rest.iter().find_map(|b| match &b.body {
            BlockBody::TreeNode(n) if n.id == Some(node) => crate::scene::anchor_of(n).map(|a| (a, node_threshold(n))),
            _ => None,
        })
    }

    /// The leaves under group node `node` drawn at `off` (ItemIterator FUN_140a32750: groups
    /// descended, each adding its node's offset).
    fn leaves(&self, node: Id, off: (f64, f64), offsets: &std::collections::HashMap<Id, (f64, f64)>, out: &mut Vec<(Node, (f64, f64))>) {
        let g = offsets.get(&node).copied().unwrap_or((0.0, 0.0));
        let at = (off.0 + g.0, off.1 + g.1);
        let kids: Vec<Node> = self.live(node).cloned().collect();
        for k in kids {
            match k.value.as_ref().map(|v| &v.v) {
                Some(ItemValue::Group(gr)) => {
                    if let Some(n) = gr.node_id {
                        self.leaves(n, at, offsets, out);
                    }
                }
                _ => out.push((k, at)),
            }
        }
    }

    /// The committed copies of `sel` re-anchored (FUN_140975b10). Returns the actions, already
    /// applied, and where the copies ended up.
    pub(super) fn reanchor(&mut self, sel: &Selected, t: &Text, steps: &mut Vec<Step>) -> Vec<Selected> {
        let node = sel.parent;
        let root = crate::scene::ROOT;
        let parent = self.parents_now().get(&node).copied().unwrap_or_default();
        let layer = if parent == root { node } else { parent };
        let g = self.offsets_in(t.doc, t.lay).get(&node).copied().unwrap_or((0.0, 0.0));
        // FUN_14096eaa0(selection, +offset, keep move): clones in scene units.
        let originals: Vec<Node> = sel.ids.iter().filter_map(|id| self.item(node, *id).cloned()).collect();
        let requests: Vec<Node> = originals.iter().map(|o| request_clone(o, g)).collect();
        // The selection is cleared (FUN_1408c46d0) and the originals deleted from the node.
        let deleted: Vec<Node> = sel.ids.iter().filter_map(|id| self.delete(node, *id)).collect();
        if deleted.is_empty() {
            return Vec::new();
        }
        steps.push(Box::new(SwapItems::new("scene-delete-items-crdt", vec![Swap { parent: node, deleted, inserted: Vec::new() }])));
        let refs: Vec<&Node> = requests.iter().collect();
        let groups = cluster::clusters(&refs, 0.0);
        log::debug!("reanchoring {} items in {} groups", requests.len(), groups.len());
        let mut out = Vec::new();
        for grp in groups {
            let items: Vec<Node> = grp.items.iter().map(|&i| requests[i].clone()).collect();
            out.extend(self.anchor(items, layer, false, t, steps));
        }
        out
    }

    /// FUN_14096ca70(manager, cluster, layer, mode, 0): `vertical` is mode 2 (the text-mode
    /// picture paste, FUN_140951040); mode 0 (`vertical` false) becomes 2 when an item is over
    /// 178.74 both ways. Mode 2 anchors Vertical with the manager's threshold (bl 0 at
    /// 0x14096cd23); otherwise bidirectional with threshold 0 when an item meets the text's
    /// lines (FUN_1409741d0). The items need not be in the layer: they are requests, added to
    /// the group FUN_140977bf0 picks.
    pub(super) fn anchor(&mut self, items: Vec<Node>, layer: Id, vertical: bool, t: &Text, steps: &mut Vec<Step>) -> Vec<Selected> {
        let big = vertical || items.iter().filter_map(super::item_rect).any(|r| r.2 > BIG && r.3 > BIG);
        let bl = !big && items.iter().any(|n| text_hit(t, n));
        let threshold = if bl { 0.0 } else { f64::from(THRESHOLD) };
        let (ov_items, ov_groups, rest) = self.overlaps(layer, &items, threshold, bl, t);
        let mut out = self.build(items, bl, layer, ov_items, ov_groups, t, steps);
        for r in rest {
            out.extend(self.build(Vec::new(), false, layer, r, Vec::new(), t, steps));
        }
        out
    }

    /// The layer's live items, with each group item's node.
    fn layer_items(&self, layer: Id) -> Vec<LayerItem> {
        self.live(layer)
            .map(|n| LayerItem {
                node: n.clone(),
                group: match n.value.as_ref().map(|v| &v.v) {
                    Some(ItemValue::Group(g)) => g.node_id,
                    _ => None,
                },
            })
            .collect()
    }

    /// FUN_140971e20(layer items, request, threshold, bl): the anchored groups of the layer
    /// near the request (type 1 when `bl`, else the others; each at the smaller of its own
    /// threshold and `threshold`); the layer's loose items clustered at `threshold`, those
    /// clusters near the request giving their items and the rest coming back as clusters.
    #[allow(clippy::type_complexity)]
    fn overlaps(&self, layer: Id, req: &[Node], threshold: f64, bl: bool, t: &Text) -> (Vec<Node>, Vec<Id>, Vec<Vec<Node>>) {
        let offsets = self.offsets_in(t.doc, t.lay);
        let items = self.layer_items(layer);
        let req_shapes: Vec<Shape> = req.iter().filter_map(Shape::item).collect();
        let mut groups = Vec::new();
        for it in &items {
            let Some(gn) = it.group else { continue };
            let a = self.rest.iter().find_map(|b| match &b.body {
                BlockBody::TreeNode(n) if n.id == Some(gn) => Some(n),
                _ => None,
            });
            let anchor = a.and_then(crate::scene::anchor_of);
            let Some(anchor) = anchor.filter(|a| a.kind != 0) else {
                log::warn!("non-anchor group detected, id={gn}. Ignoring...");
                continue;
            };
            if (anchor.kind == 1) != bl {
                continue;
            }
            let own = a.and_then(node_threshold).unwrap_or(0.0);
            let d = if threshold <= f64::from(own) { threshold } else { f64::from(own) };
            let mut leaves = Vec::new();
            self.leaves(gn, (0.0, 0.0), &offsets, &mut leaves);
            let refs: Vec<(&Node, (f64, f64))> = leaves.iter().map(|(n, o)| (n, *o)).collect();
            let Some(gs) = Shape::group(refs) else { continue };
            if req_shapes.iter().any(|r| cluster::near_shapes(&gs, r, d)) {
                groups.push(gn);
            }
        }
        let loose: Vec<&Node> = items.iter().filter(|i| i.group.is_none() && is_geometry(&i.node)).map(|i| &i.node).collect();
        let mut near_items = Vec::new();
        let mut rest = Vec::new();
        for c in cluster::clusters(&loose, threshold) {
            let ns: Vec<Node> = c.items.iter().map(|&i| loose[i].clone()).collect();
            if ns.iter().any(|a| req.iter().any(|b| cluster::near(a, b, threshold))) {
                near_items.extend(ns);
            } else {
                rest.push(ns);
            }
        }
        (near_items, groups, rest)
    }

    /// FUN_140977bf0(manager, request, bidirectional, layer, overlapping items, overlapping
    /// groups): the anchor index from the items' centre of gravity, then a new anchored group
    /// or the overlapping group with the most items re-anchored there; the overlapping loose
    /// items and the other groups' items move into it, the other groups are deleted, and the
    /// request is added last. Returns where the request items went.
    #[allow(clippy::too_many_arguments)]
    fn build(&mut self, mut req: Vec<Node>, bidir: bool, layer: Id, ov_items: Vec<Node>, ov_groups: Vec<Id>, t: &Text, steps: &mut Vec<Step>) -> Vec<Selected> {
        let offsets = self.offsets_in(t.doc, t.lay);
        let rect = t.rect();
        let mut all: Vec<(Node, (f64, f64))> = req.iter().chain(ov_items.iter()).map(|n| (n.clone(), (0.0, 0.0))).collect();
        for gn in &ov_groups {
            self.leaves(*gn, (0.0, 0.0), &offsets, &mut all);
        }
        let c = gravity(&all, rect);
        let idx = t.index_at(c);
        let p = t.pos(idx);
        let anchor_id = t.doc.id_at(idx);
        let node = if ov_groups.is_empty() {
            self.create_anchored(layer, anchor_id, p, bidir, steps)
        } else {
            // The group with the most live items; the first on a tie.
            let mut best = (-1i64, ov_groups[0]);
            for gn in &ov_groups {
                let n = self.live(*gn).count() as i64;
                if n > best.0 {
                    best = (n, *gn);
                }
            }
            let chosen = best.1;
            let old = self.set_anchor_id(chosen, anchor_id, t);
            steps.push(Box::new(TreeStep::SetAnchorId { node: chosen, id: old, first: true }));
            chosen
        };
        self.add_anchor(node);
        if !ov_items.is_empty() {
            let deleted: Vec<Node> = ov_items.iter().filter_map(|n| self.delete(layer, n.id)).collect();
            steps.push(Box::new(SwapItems::new("scene-delete-items-crdt", vec![Swap { parent: layer, deleted, inserted: Vec::new() }])));
            let clones: Vec<Node> = ov_items.iter().map(|o| request_clone(o, (-p.0, -p.1))).collect();
            let added = self.add_plain(node, clones);
            steps.push(Box::new(SwapItems::new("scene-add-items-crdt", vec![Swap { parent: node, deleted: Vec::new(), inserted: added }])));
        }
        for gn in ov_groups.iter().filter(|g| **g != node) {
            log::debug!("merging in existing group {gn}");
            let go = offsets.get(gn).copied().unwrap_or((0.0, 0.0));
            let kids: Vec<Node> = self.live(*gn).cloned().collect();
            let clones: Vec<Node> = kids.iter().map(|k| request_clone(k, (go.0 - p.0, go.1 - p.1))).collect();
            let added = self.add_plain(node, clones);
            steps.push(Box::new(SwapItems::new("scene-add-items-crdt", vec![Swap { parent: node, deleted: Vec::new(), inserted: added }])));
            let deleted: Vec<Node> = kids.iter().filter_map(|k| self.delete(*gn, k.id)).collect();
            steps.push(Box::new(SwapItems::new("scene-delete-items-crdt", vec![Swap { parent: *gn, deleted, inserted: Vec::new() }])));
            self.delete_node(*gn);
            steps.push(Box::new(TreeStep::DeleteGroup { node: *gn, parent: layer, first: true }));
        }
        for r in &mut req {
            translate(r, (-p.0, -p.1));
        }
        let added = self.add_plain(node, req);
        let ids: Vec<Id> = added.iter().map(|n| n.id).collect();
        steps.push(Box::new(SwapItems::new("scene-add-items-crdt", vec![Swap { parent: node, deleted: Vec::new(), inserted: added }])));
        if ids.is_empty() { Vec::new() } else { vec![Selected { parent: node, ids }] }
    }

    /// SceneAddItemsActionCrdt's first redo (FUN_14095b0a0): each item appended with a tick
    /// (FUN_1408c2bc0; eraser tools skipped), source IDs as they are.
    fn add_plain(&mut self, parent: Id, items: Vec<Node>) -> Vec<Node> {
        let mut out = Vec::new();
        for it in items {
            if super::never_inserted(&it.value) {
                continue;
            }
            let id = self.append(parent, it);
            out.push(self.seqs[&parent].iter().find(|n| n.id == id).cloned().expect("appended"));
        }
        out
    }

    /// SceneCreateGroupActionCrdt (redo FUN_14095d470 -> FUN_1408dfdb0(tree, layer, "", -1),
    /// layers.rs add_node's shapes), then on the new node: the anchor ID (FUN_1408cdd10, a
    /// tick), the offset P (memory), origin_x = (float)P.x stamped with the node's ID (no
    /// tick), the type 1 or 2 (FUN_1408cdd50, a tick) and the threshold 0 or 35.748
    /// (FUN_1408cddc0, a tick). Disassembly 0x140977ec4-0x14097803e.
    /// The anchor fields are set directly, not as actions, so no undo resets them.
    fn create_anchored(&mut self, layer: Id, anchor_id: Id, p: (f64, f64), bidir: bool, steps: &mut Vec<Step>) -> Id {
        let id = self.tick();
        self.rest.push(Block {
            tag: lines::tag::SCENE_TREE_MOVE,
            version: 1,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeMove(TreeMove { tree_id: Some(id), node_id: Some(Id::default()), is_update: Some(1), parent: Some(MoveParent { id: Some(layer), extra: Vec::new() }), extra: Vec::new() }),
        });
        self.rest.push(Block {
            tag: lines::tag::SCENE_TREE_NODE,
            version: 2,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeNode(TreeNode {
                id: Some(id),
                label: Some(Lww { timestamp: Some(Id::default()), value: Some(Sub { v: lines::Str { encoding: 1, bytes: Vec::new() }, extra: Vec::new() }), extra: Vec::new() }),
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
        let item = Node { value: Some(Sub { v: ItemValue::Group(lines::Group { node_id: Some(id) }), extra: Vec::new() }), ..Node::group_item() };
        self.append(layer, item);
        steps.push(Box::new(TreeStep::CreateGroup { node: id, layer, first: true }));
        let a = self.tick();
        let ty = self.tick();
        let th = self.tick();
        let n = self.tree_node_mut(id).expect("made");
        n.anchor_id = Some(Lww { timestamp: Some(a), value: Some(anchor_id), extra: Vec::new() });
        n.anchor_origin_x = Some(Lww { timestamp: Some(id), value: Some(p.0 as f32), extra: Vec::new() });
        n.anchor_type = Some(Lww { timestamp: Some(ty), value: Some(if bidir { 1 } else { 2 }), extra: Vec::new() });
        n.anchor_threshold = Some(Lww { timestamp: Some(th), value: Some(if bidir { 0.0 } else { THRESHOLD }), extra: Vec::new() });
        id
    }

    /// SetAnchorIdAction's redo (FUN_1409773b0): the anchor ID with a tick (A); the index it
    /// names (-1, the length, or its character) clamped and P its charPos; a second tick (B);
    /// when the node's offset differs from P (exactly), each live child moved in place by
    /// (offset - P) through slot +0x58 with change ID B (a line's last change ID); origin_x =
    /// (float)P.x stamped B. Returns the ID the node had (action +0x28, for the next run).
    /// RemoveAnchorAction (FUN_140974a00) touches only the manager's list.
    fn set_anchor_id(&mut self, node: Id, anchor_id: Id, t: &Text) -> Id {
        let off = self.offsets_in(t.doc, t.lay).get(&node).copied().unwrap_or((0.0, 0.0));
        let old = self.rest.iter().find_map(|b| match &b.body {
            BlockBody::TreeNode(n) if n.id == Some(node) => crate::scene::anchor_of(n).map(|a| a.id),
            _ => None,
        });
        let a = self.tick();
        let p = t.pos(t.doc.index_of(anchor_id).unwrap_or(-1));
        let b = self.tick();
        let (dx, dy) = (off.0 - p.0, off.1 - p.1);
        if dx != 0.0 || dy != 0.0 {
            let mut after: Vec<Node> = self.live(node).cloned().collect();
            for c in &mut after {
                super::transform(c, [1.0, 0.0, 0.0, 1.0, dx, dy]);
                set_change_id(c, b);
            }
            put_back(self, node, &after);
        }
        if let Some(n) = self.tree_node_mut(node) {
            n.anchor_id = Some(Lww { timestamp: Some(a), value: Some(anchor_id), extra: Vec::new() });
            n.anchor_origin_x = Some(Lww { timestamp: Some(b), value: Some(p.0 as f32), extra: Vec::new() });
        }
        old.unwrap_or_default()
    }

    /// AddAnchorAction's redo (FUN_140976cb0 -> FUN_140973170): the manager's list, and on a
    /// Reflow page (FUN_1408aa250 == 3) a Vertical anchor sets the preferred layout to Medium
    /// (FUN_1408aab00(scene, 1): a tick, the SceneInfo LWW). APPROX(0x1409731b9): the text's
    /// relayout that follows is not modelled; P was taken before it, as in the app.
    /// Its undo (FUN_14097a550) only leaves the manager's list, and a later redo finds the
    /// layout no longer Reflow, so it is no action here.
    fn add_anchor(&mut self, node: Id) {
        let ty = self.tree_node_mut(node).and_then(|n| crate::scene::anchor_of(n)).map(|a| a.kind);
        if crate::text::layout_of(self.rest.iter()) != 3 || ty != Some(2) {
            return;
        }
        let ts = self.tick();
        for b in &mut self.rest {
            if let BlockBody::SceneInfo(si) = &mut b.body {
                si.preferred_layout = Some(Lww { timestamp: Some(ts), value: Some(lines::Sub { v: lines::VarU(1), extra: Vec::new() }), extra: Vec::new() });
            }
        }
    }

    /// changeParent (FUN_1408de730(node, parent, -1)) as layers.rs writes it: a new group item
    /// at the end of `parent` (a tick), then a tick and a move with field 3 1.
    fn change_parent(&mut self, node: Id, parent: Id) {
        let item = Node { value: Some(Sub { v: ItemValue::Group(lines::Group { node_id: Some(node) }), extra: Vec::new() }), ..Node::group_item() };
        self.append(parent, item);
        let ts = self.tick();
        self.rest.push(Block {
            tag: lines::tag::SCENE_TREE_MOVE,
            version: 1,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeMove(TreeMove { tree_id: Some(ts), node_id: Some(node), is_update: Some(1), parent: Some(MoveParent { id: Some(parent), extra: Vec::new() }), extra: Vec::new() }),
        });
    }

    /// deleteNode (FUN_1408e03b0): a tick, a move of the node to 0:0; its group item stays.
    fn delete_node(&mut self, node: Id) {
        let ts = self.tick();
        self.rest.push(Block {
            tag: lines::tag::SCENE_TREE_MOVE,
            version: 1,
            min_version: 1,
            extra_header: Vec::new(),
            body: BlockBody::TreeMove(TreeMove { tree_id: Some(ts), node_id: Some(node), is_update: Some(0), parent: Some(MoveParent { id: Some(Id::default()), extra: Vec::new() }), extra: Vec::new() }),
        });
    }
}

/// The live nodes of `parent` replaced by these, by ID (an in-place change).
fn put_back(s: &mut PageScene, parent: Id, nodes: &[Node]) {
    if let Some(seq) = s.seqs.get_mut(&parent) {
        for n in nodes {
            if let Some(x) = seq.iter_mut().find(|x| x.live() && x.id == n.id) {
                *x = n.clone();
            }
        }
    }
}

/// FUN_14096eaa0 for one item: a copy with its ID cleared, moved by `d` (slot +0x48), its move
/// ID the original's, else the original's ID.
fn request_clone(o: &Node, d: (f64, f64)) -> Node {
    let mut c = o.clone();
    translate(&mut c, d);
    super::set_move_id(&mut c, o.id);
    c.id = Id::default();
    c
}

/// Slot +0x58's change ID: a line's last change ID (+0xa0); an image's field 2 (inferred).
fn set_change_id(n: &mut Node, id: Id) {
    if let Some(Sub { v: ItemValue::Line(l), .. }) = &mut n.value {
        l.last_change_id = Some(id);
    }
}

/// A line or an image: what the clustering takes (FUN_140a58e00 skips glyph ranges and, in
/// mode 1, groups).
fn is_geometry(n: &Node) -> bool {
    n.image.is_some() || line_of(n).is_some()
}

/// A node's own threshold (+0x190): the new form's LWW, else the old field read as a float
/// (inferred).
fn node_threshold(n: &TreeNode) -> Option<f32> {
    if n.anchor_old.is_some_and(|a| a != Id::default()) {
        return n.anchor_threshold_old.map(f32::from_bits);
    }
    n.anchor_threshold.as_ref().and_then(|l| l.value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> PageScene {
        let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Normal_A_stroke_2_layers_v3.3.2.rm")).unwrap();
        PageScene::load(&bytes, &[7; 16]).unwrap()
    }

    /// FUN_140974950 pinned on the fixture's text: above the box -1, below it the length, a
    /// point on a character's line at its left edge that character, and a point in the gap
    /// under a line the next line's start whatever its x.
    #[test]
    fn points_map_to_characters_as_the_app_maps_them() {
        let s = page();
        let Some((doc, lay)) = s.text_layout() else { return };
        let t = Text { doc: &doc, lay: &lay };
        let (x, top, w, h) = t.rect();
        assert_eq!(t.index_at((x + 10.0, top - 1.0)), -1);
        assert_eq!(t.index_at((x + 10.0, top + h + 1.0)), t.len());
        let len = t.len();
        assert!(len > 2);
        // A character's left edge, a little above its baseline: that character.
        let (cx, cy) = doc.char_pos(&lay, 1);
        assert_eq!(t.index_at((cx + 0.1, cy - 5.0)), 1);
        // Far right of the box on the first line: no further than the line's end.
        let i = t.index_at((x + w + 500.0, cy - 5.0));
        assert!((1..len).contains(&i), "{i}");
    }

    /// The tree node a new anchored group gets has the shape of the tablet's (node 1:20 of the
    /// fixture): the new anchor form with all four LWWs, origin_x stamped with the
    /// node's own ID, and this build's manager threshold for a Vertical group.
    #[test]
    fn a_new_anchored_group_is_written_like_the_tablets() {
        let mut s = page();
        let Some((doc, lay)) = s.text_layout() else { return };
        let layer = s.current_layer().unwrap();
        let theirs = s.rest.iter().find_map(|b| match &b.body {
            BlockBody::TreeNode(n) if n.id == Some(Id { author: 1, counter: 20 }) => Some((b.version, b.min_version, n.clone())),
            _ => None,
        });
        let Some((tv, tmin, theirs)) = theirs else { panic!("node 1:20") };
        let t = Text { doc: &doc, lay: &lay };
        let p = t.pos(0);
        let mut steps = Vec::new();
        let id = s.create_anchored(layer, doc.id_at(0), p, false, &mut steps);
        let (b, n) = s.rest.iter().find_map(|b| match &b.body {
            BlockBody::TreeNode(n) if n.id == Some(id) => Some((b, n)),
            _ => None,
        }).unwrap();
        // The fixture's 3.3.2 writer used version 1; this build writes 2 (layers.rs add_node).
        assert_eq!((b.version, b.min_version, tv, tmin), (2, 1, 1, 1));
        assert_eq!(n.anchor_origin_x.as_ref().and_then(|l| l.timestamp), Some(id));
        assert_eq!(
            (n.anchor_id.is_some(), n.anchor_type.is_some(), n.anchor_threshold.is_some(), n.anchor_origin_x.is_some(), n.anchor_old.is_some()),
            (theirs.anchor_id.is_some(), theirs.anchor_type.is_some(), theirs.anchor_threshold.is_some(), theirs.anchor_origin_x.is_some(), theirs.anchor_old.is_some())
        );
        // This build's manager threshold (0x420efdfc at _global.c:1612759); the 3.3.2 tablet
        // wrote 67.03 (anchors.md 2).
        assert_eq!(n.anchor_threshold.as_ref().and_then(|l| l.value).map(f32::to_bits), Some(0x420efdfc));
        assert_eq!(theirs.anchor_threshold.as_ref().and_then(|l| l.value).map(f32::to_bits), Some(0x42860e1c));
        // Ticks: node, group item, anchor ID, type, threshold.
        let ts = |l: &Option<Lww<u8>>| l.as_ref().and_then(|l| l.timestamp).unwrap().counter;
        assert_eq!(ts(&n.anchor_type), id.counter + 3);
        // The created group's undo detaches it with a tick and a move to 0:0.
        let clock = s.clock;
        let mut step = steps.pop().unwrap();
        step.redo(&mut s);
        assert_eq!(s.clock, clock, "the first redo does nothing");
        step.undo(&mut s);
        assert_eq!(s.clock, clock + 1);
        assert_eq!(s.parents_now().get(&id), Some(&Id::default()));
    }
}
