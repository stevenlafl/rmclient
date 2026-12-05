//! Reading a page file into a scene that already holds the page (docs/traces/document-open.md
//! 6): clearDirtyAndUpdateIfNeeded (FUN_140556a00) loads the file with loadPage FUN_1405a7d40,
//! which keeps the page's scene when it has one (FUN_140573830 creates one only when the page
//! has none, `cmp [rcx],0` at 0x140573845) and reads the file into it (readSceneFile
//! FUN_1405a82d0 -> FUN_1405b7890 -> FUN_140a02fb0 with the scene, 0x1405a7793). Nothing on that
//! path clears the scene, so its items are integrated with what it holds: the file's author
//! indexes go through Uuid2Index to the scene's authors, an item whose IDs the scene has seen is
//! not added again (FUN_1408d1f60, crdt-sequence.md 4), and the rest are added.
//!
//! Here the scene is the held page's bytes (`ours`) and the file is `theirs`. A file item whose
//! first ID the scene holds goes through FUN_1408d1f60: a deleted one deletes the live items of
//! its range (FUN_1408cf5b0) and puts its unseen tail on the run holding the highest seen ID. A
//! live item with a move ID the scene already holds deletes the older copy (FUN_1408e1cf0). LWW
//! fields take the file's value unless its timestamp is older (FUN_140a985b0). PageStats follow
//! the reader's rule (taken while the scene's loads is 0, else one more merge). Not built: two
//! root texts (FUN_140a79a20 -> FUN_140ab1160, docs/traces/crdt-sequence.md 5): the held one
//! stays and the file's is logged and left out (APPROX(0x140ab1160)).
//!
//! Before any block past the header, the reader compares the scene's Conversion with the file's
//! (FUN_140a7a4d0 -> FUN_140a26550, `conversion_rule`): the scene may win outright (the file is
//! not read), or the file may win (the scene's tree and root text dropped first), and the scene
//! takes the file's Conversion when it is the higher.

use super::*;
use anyhow::Result;

/// What FUN_140a26550 leaves in the integrator's four flags (+9 to +0xc) for a scene's Conversion
/// against a file's, and whether the scene takes the file's Conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Integrate {
    /// +9: the file's RootText is merged (FUN_140a79a20).
    pub root_text: bool,
    /// +0xa: the file's tree moves are applied (FUN_140a79a00).
    pub moves: bool,
    /// +0xb: the scene's root text is dropped first (FUN_1408a5310), and its undo stack cleared.
    pub drop_root_text: bool,
    /// +0xc: the scene's tree is reset first (FUN_1408dfa80), and its undo stack cleared.
    pub reset_tree: bool,
    /// The scene's Conversion becomes the file's (the tail of FUN_140a26550).
    pub adopt: bool,
}

impl Integrate {
    /// All four flags clear: FUN_140a7a4d0 returns 0 and the reader reads none of the file's
    /// blocks after its header.
    pub fn nothing(&self) -> bool {
        !(self.root_text || self.moves || self.drop_root_text || self.reset_tree)
    }
}

/// FUN_140a26550(ours, flags, theirs), observed (_global.c 1736619-1736700). The migration ID's
/// 48-bit counter decides, then the "less" of FUN_140a26050(a, b): when the two on-device bytes
/// differ, a's on-device byte (disassembly 0x140a26054-0x140a26090: `movzx eax, [rcx+0x10]`,
/// `jne` to the `ret`), else a's author UUID below b's (FUN_140a977d0). A field the block left out
/// takes lines::store's start value (ID 0:0, not on device, migrated); inferred, since what
/// the file reader leaves in a MigrationInfo for a missing field was not read.
pub fn conversion_rule(ours: &Conversion, theirs: &Conversion, uuid: &dyn Fn(u16) -> [u8; 16]) -> Integrate {
    let id = |c: &Conversion| c.id.unwrap_or_default();
    let ctr = |c: &Conversion| id(c).counter & 0xffff_ffff_ffff;
    let device = |c: &Conversion| c.is_device.unwrap_or(0) != 0;
    let migrated = |c: &Conversion| c.field3.unwrap_or(1) != 0;
    let less = |a: &Conversion, b: &Conversion| if device(a) != device(b) { device(a) } else { uuid(id(a).author) < uuid(id(b).author) };
    let (oc, tc) = (ctr(ours), ctr(theirs));
    let mut r = Integrate { root_text: true, moves: true, drop_root_text: false, reset_tree: false, adopt: false };
    'rule: {
        if oc == 0 || id(ours) == id(theirs) {
            break 'rule;
        }
        if tc == 0 {
            log::warn!("Other migration id empty");
            break 'rule;
        }
        if oc < 2 {
            let compare = !migrated(ours) && tc > 1;
            if !compare {
                if !migrated(ours) && !migrated(theirs) {
                    break 'rule;
                }
                if tc < 2 {
                    // Both at 1 and either page migrated: theirs "less" lets its moves apply and
                    // resets our tree.
                    let l = less(theirs, ours);
                    (r.moves, r.reset_tree) = (l, l);
                    break 'rule;
                }
            }
        }
        if tc < oc || (oc == tc && less(ours, theirs)) {
            (r.root_text, r.moves) = (false, false);
        } else {
            (r.drop_root_text, r.reset_tree) = (true, true);
        }
    }
    r.adopt = tc > oc || (tc == oc && if device(theirs) == device(ours) { uuid(id(theirs).author) < uuid(id(ours).author) } else { device(theirs) });
    r
}

/// `ours` with `theirs` read into it, written as one page file.
pub fn read_into(ours: &[u8], theirs: &[u8]) -> Result<Vec<u8>> {
    let mut a = File::read(ours)?;
    let mut b = File::read(theirs)?;
    let (uuids, map) = remap_authors(&mut a, &mut b);
    let remap = |id: &mut Id| {
        if let Some(&n) = map.get(&id.author) {
            id.author = n;
        }
    };
    // FUN_140a7a4d0, once the reader has the file's Uuid2Index and Conversion (FUN_140a02290).
    let conv = |f: &File| {
        f.blocks.iter().find_map(|x| match &x.body {
            BlockBody::Conversion(c) => Some(c.clone()),
            _ => None,
        })
    };
    let start = Conversion { id: None, is_device: None, field3: None, extra: vec![] };
    let theirs_conv = conv(&b);
    let rule = conversion_rule(&conv(&a).unwrap_or(start.clone()), theirs_conv.as_ref().unwrap_or(&start), &uuids);
    if rule.nothing() {
        // The reader logs "Nothing to integrate - abort" and returns its success value (1,
        // _global.c 1715484-1715488). Its header read (FUN_140a02290) has already put the
        // file's authors into the scene's table, so they stay.
        log::info!("Nothing to integrate - abort");
        return Ok(a.write());
    }
    // Scene +0x340 ("untouched since reset") also resets the tree; a held page has pushed an
    // action, which clears it (selection.md 4), so only +0xc applies here. FUN_1408dfa80 drops
    // every node with its items, the parent map and the move log, sets the clock to 10 and makes
    // a fresh root, whose registers at 0:0 any of the file's root node takes over (inferred);
    // FUN_1408de5a0 then rebuilds move info from what is left. The undo stack clears
    // (FUN_1408f2ee0); rmclient's view drops a page's history whenever its held bytes change.
    if rule.reset_tree {
        a.blocks.retain(|x| !matches!(x.body, BlockBody::TreeNode(_) | BlockBody::TreeMove(_) | BlockBody::Item(_)));
    }
    if rule.drop_root_text {
        a.blocks.retain(|x| !matches!(x.body, BlockBody::RootText(_)));
    }
    if rule.adopt
        && let Some(t) = theirs_conv
    {
        match a.blocks.iter_mut().find(|x| matches!(x.body, BlockBody::Conversion(_))) {
            Some(x) => x.body = BlockBody::Conversion(t),
            None => {
                let at = a.blocks.iter().position(|x| matches!(x.body, BlockBody::Authors(_))).map_or(0, |i| i + 1);
                a.blocks.insert(at, Block { tag: tag::CONVERSION, version: 1, min_version: 1, extra_header: Vec::new(), body: BlockBody::Conversion(t) });
            }
        }
    }
    // FUN_140a985b0(a, b), "a is older": the lower 48-bit counter, or on equal counters b's
    // author UUID below a's (FUN_140a977d0 called with b first, disassembly 0x140a985da-
    // 0x140a985f9). Every LWW merge takes the file's value unless older(theirs, ours).
    let older = |a: Id, b: Id| {
        let (x, y) = (a.counter & 0xffff_ffff_ffff, b.counter & 0xffff_ffff_ffff);
        if x != y { x < y } else { uuids(b.author) < uuids(a.author) }
    };
    // The tree's move-ID map (scene tree, FUN_1408d7720 / FUN_1408d5320): each live item with
    // a move ID, by that ID, as the scene's load put them.
    let mut moves: std::collections::HashMap<Id, (Option<Id>, Id)> = Default::default();
    for (_, i) in a.items() {
        if let (Some(m), Some(id), 0) = (move_of(i), i.id, i.deleted_length.unwrap_or(0)) {
            moves.entry(m).or_insert((i.parent, id));
        }
    }

    let mut new_nodes = Vec::new();
    let mut new_items: Vec<Block> = Vec::new();
    for blk in b.blocks {
        match blk.body {
            // Tree nodes, moves, items, SceneInfo and the images table are read only with the
            // integrator's +0xa set (FUN_140a79d20, FUN_140a79a00, FUN_140a79840, FUN_140a79d40,
            // FUN_140a79810 each test it first and return success).
            BlockBody::TreeNode(_) | BlockBody::TreeMove(_) | BlockBody::Item(_) | BlockBody::SceneInfo(_) if !rule.moves => {}
            BlockBody::Raw(_) if blk.tag == tag::SCENE_IMAGES_TABLE && !rule.moves => {}
            // FUN_1408e4220: a node the scene lacks is added, one it holds is merged field by
            // field (FUN_1408cb700): the label, visibility, anchor ID, anchor type and threshold.
            // The anchor origin x (+0x1a0) is not among them: the held node keeps its own.
            BlockBody::TreeNode(n) => {
                match a.blocks.iter_mut().find_map(|x| match &mut x.body {
                    BlockBody::TreeNode(m) if m.id == n.id => Some(m),
                    _ => None,
                }) {
                    Some(m) => {
                        lww(&mut m.label, n.label, &older);
                        lww(&mut m.visible, n.visible, &older);
                        lww(&mut m.anchor_id, n.anchor_id, &older);
                        lww(&mut m.anchor_type, n.anchor_type, &older);
                        lww(&mut m.anchor_threshold, n.anchor_threshold, &older);
                    }
                    None => new_nodes.push(Block { body: BlockBody::TreeNode(n), ..blk }),
                }
            }
            BlockBody::TreeMove(m) => {
                if !a.blocks.iter().any(|x| matches!(&x.body, BlockBody::TreeMove(o) if o.tree_id == m.tree_id && o.node_id == m.node_id)) {
                    new_nodes.push(Block { body: BlockBody::TreeMove(m), ..blk });
                }
            }
            // FUN_140a79eb0: the six LWW fields, each by the same rule.
            BlockBody::SceneInfo(s) => {
                if let Some(o) = a.blocks.iter_mut().find_map(|x| match &mut x.body {
                    BlockBody::SceneInfo(o) => Some(o),
                    _ => None,
                }) {
                    lww(&mut o.current_layer, s.current_layer, &older);
                    lww(&mut o.background_visible, s.background_visible, &older);
                    lww(&mut o.root_document_visible, s.root_document_visible, &older);
                    lww(&mut o.extended_content_rect, s.extended_content_rect, &older);
                    lww(&mut o.lww_paper_size_f, s.lww_paper_size_f, &older);
                    lww(&mut o.preferred_layout, s.preferred_layout, &older);
                }
            }
            BlockBody::Raw(body) if blk.tag == tag::SCENE_IMAGES_TABLE => {
                let at = a.blocks.iter().position(|x| x.tag == tag::SCENE_IMAGES_TABLE && matches!(x.body, BlockBody::Raw(_)));
                let ours = at.and_then(|k| match &a.blocks[k].body {
                    BlockBody::Raw(t) => Some(t.clone()),
                    _ => None,
                });
                match images_table_merge(ours.as_deref(), &body, &|id| remap(id), &older) {
                    Ok(t) => match at {
                        Some(k) => a.blocks[k].body = BlockBody::Raw(t),
                        None => new_nodes.push(Block { body: BlockBody::Raw(t), ..blk }),
                    },
                    Err(e) => log::warn!("reading a page into a held scene: images table: {e:#}"),
                }
            }
            BlockBody::Item(i) => {
                if let Some(pushed) = integrate_item(&mut a.blocks, &mut new_items, i, &Block { body: BlockBody::Raw(Vec::new()), extra_header: blk.extra_header.clone(), ..blk }, &uuids) {
                    dedupe_move(&mut a.blocks, &mut new_items, pushed, &mut moves, &older);
                }
            }
            BlockBody::RootText(_) if !rule.root_text => {}
            BlockBody::RootText(t) => {
                if a.blocks.iter().any(|x| matches!(x.body, BlockBody::RootText(_))) {
                    log::warn!("reading a page into a held scene: both hold root text, the file's is not merged");
                } else {
                    new_items.push(Block { body: BlockBody::RootText(t), ..blk });
                }
            }
            // The scene reader's PageStats rule (FUN_140a02fb0, case 10): while the scene's
            // loads is 0 (a page made here and not stored yet) it takes the file's stats, else
            // it counts a merge (lines::store applies the same rule when writing).
            BlockBody::PageStats(p) => match a.blocks.iter_mut().find_map(|x| match &mut x.body {
                BlockBody::PageStats(o) => Some(o),
                _ => None,
            }) {
                Some(o) if o.fields[0].unwrap_or(0) == 0 => *o = p,
                Some(o) => o.fields[1] = Some(o.fields[1].unwrap_or(0).wrapping_add(1)),
                None => new_nodes.push(Block { body: BlockBody::PageStats(p), ..blk }),
            },
            // The author table was merged above, the migration info taken above. A block this
            // build does not read cannot have its IDs mapped.
            BlockBody::Authors(_) | BlockBody::Conversion(_) => {}
            BlockBody::Raw(_) => log::warn!("reading a page into a held scene: block tag {:#x} not read, left out", blk.tag),
        }
    }
    // Tree nodes and moves before the items that name them as parents.
    let at = a.blocks.iter().rposition(|x| matches!(x.body, BlockBody::TreeNode(_) | BlockBody::TreeMove(_) | BlockBody::SceneInfo(_))).map_or(a.blocks.len(), |i| i + 1);
    a.blocks.splice(at..at, new_nodes);
    a.blocks.extend(new_items);
    Ok(a.write())
}

/// One LWW field read into the scene (FUN_1408cb2c0, FUN_1408cb320, FUN_1408cb380 and the
/// inline ones of FUN_1408cb700 and FUN_140a79eb0): when the timestamps or the values differ,
/// the file's value and timestamp are taken unless older(theirs, ours). A field the block left
/// out is the reader's start value, timestamp 0:0.
fn lww<T: PartialEq>(ours: &mut Option<Lww<T>>, theirs: Option<Lww<T>>, older: &dyn Fn(Id, Id) -> bool) {
    let Some(t) = theirs else { return };
    let take = match ours.as_ref() {
        None => true,
        Some(o) => {
            let (ot, tt) = (o.timestamp.unwrap_or_default(), t.timestamp.unwrap_or_default());
            (ot != tt || o.value != t.value) && !older(tt, ot)
        }
    };
    if take {
        *ours = Some(t);
    }
}

/// The item value's move ID (value +0x20): a line's field 7, an image's field 5.
fn move_of(i: &Item) -> Option<Id> {
    let m = match i.value.as_ref().map(|v| &v.v) {
        Some(ItemValue::Line(l)) => l.move_id,
        Some(ItemValue::Raw { kind: 7, bytes }) => image_ids(bytes).ok().and_then(|x| x.2),
        _ => None,
    };
    m.filter(|m| m.counter & 0xffff_ffff_ffff != 0)
}

/// The items of `parent` across the scene's blocks and the file's items added so far, which is
/// the node's list the app integrates into.
fn pool<'a>(held: &'a mut [Block], added: &'a mut [Block], parent: Option<Id>) -> Vec<&'a mut Item> {
    held.iter_mut()
        .chain(added.iter_mut())
        .filter_map(|x| match &mut x.body {
            BlockBody::Item(i) if i.parent == parent => Some(i),
            _ => None,
        })
        .collect()
}

fn run_len(i: &Item) -> u64 {
    u64::from(i.deleted_length.unwrap_or(0).max(1))
}

fn holds(i: &Item, x: Id) -> bool {
    i.id.is_some_and(|id| id.author == x.author && id.counter <= x.counter && x.counter < id.counter + run_len(i))
}

/// FUN_1408ce450 with offset 0 and length 1 on a live item: its deleted length becomes 1. The
/// value object stays in memory, but the writer writes field 6 only for a live item.
fn tombstone(i: &mut Item) {
    i.deleted_length = Some(1);
    i.value = None;
}

/// One file item into the node's list (FUN_1408c95a0's seen test, then FUN_1408d1f60 for an item
/// whose first ID the list holds, crdt-sequence.md 2 step 5 and 4). Returns the item's index
/// among `added` when it went in as a new item.
fn integrate_item(held: &mut [Block], added: &mut Vec<Block>, i: Item, blk: &Block, uuids: &dyn Fn(u16) -> [u8; 16]) -> Option<usize> {
    let push = |added: &mut Vec<Block>, i: Item| {
        added.push(Block { tag: blk.tag, version: blk.version, min_version: blk.min_version, extra_header: blk.extra_header.clone(), body: BlockBody::Item(i) });
        Some(added.len() - 1)
    };
    let Some(id) = i.id else { return push(added, i) };
    let len = run_len(&i);
    let last = id.counter + len - 1;
    let mut items = pool(held, added, i.parent);
    // FUN_1408d2ec0: the per-author highest counter (container +0x100) against the item's last.
    let highest = items.iter().filter(|o| o.id.is_some_and(|x| x.author == id.author)).map(|o| o.id.unwrap().counter + run_len(o) - 1).max();
    let unseen = highest.map_or(len, |h| last.saturating_sub(h).min(len));
    if unseen == len {
        drop(items);
        return push(added, i);
    }
    // FUN_1408c7b80: the node holding the item's ID. Not held ("couldn't find"): a new item.
    let Some(h) = items.iter().position(|o| holds(o, id)) else {
        drop(items);
        return push(added, i);
    };
    let deleted = i.deleted_length.unwrap_or(0);
    if deleted == 0 {
        // A live scene item is one ID, so it is all seen: "we've seen item".
        return None;
    }
    let hd = items[h].deleted_length.unwrap_or(0);
    if hd != 0 && last <= items[h].id.unwrap().counter + u64::from(hd) - 1 {
        // "- already deleted, nothing to do."
        return None;
    }
    // FUN_1408cf5b0 on [id, last - unseen]: walking the list from the holder, each node of the
    // item's author inside the range counts its deleted length, or is deleted (FUN_1408ce450,
    // one ID) when live; the walk stops once the count reaches the range's length, so a deleted
    // run reaching outside the range can end it early (as the app does).
    let end = last - unseen;
    let want = end - id.counter + 1;
    let entries: Vec<crate::crdt::Entry> = items
        .iter()
        .map(|o| {
            let d = u64::from(o.deleted_length.unwrap_or(0));
            crate::crdt::Entry { id: o.id.unwrap_or_default(), left: o.left.unwrap_or_default(), right: o.right.unwrap_or_default(), len: d.max(1), deleted: d > 0 }
        })
        .collect();
    let segs = crate::crdt::integrate_all(&entries, uuids);
    let start = segs.iter().position(|s| s.entry == h && { let c = entries[h].id.counter + s.off; c <= id.counter && id.counter < c + s.len }).unwrap_or(0);
    let mut count = 0u64;
    for s in &segs[start..] {
        if count >= want {
            break;
        }
        let e = entries[s.entry];
        let first = e.id.counter + s.off;
        if e.id.author != id.author || first > end || first + s.len - 1 < id.counter {
            continue;
        }
        if items[s.entry].deleted_length.unwrap_or(0) != 0 {
            count += s.len;
        } else {
            tombstone(items[s.entry]);
            count += 1;
        }
    }
    // "-- unseen deleted length: N to be put on last item": the node holding the range's end
    // (the highest ID seen) grows by the unseen tail.
    if unseen > 0
        && let Some(t) = items.iter_mut().find(|o| holds(o, Id { author: id.author, counter: end }))
    {
        t.deleted_length = Some(t.deleted_length.unwrap_or(0) + unseen as u32);
        t.value = None;
    }
    None
}

/// FUN_1408e1cf0 after an integrate ("found move in integrate"): a live item with a move ID
/// the tree's map holds for another item deletes the older of the two (FUN_140a985b0 with the
/// new item's ID first): the previous one ("delete previous", FUN_1408c5630 on its parent) unless
/// the new one is older ("delete incomming"). The first item with a move ID enters the map.
fn dedupe_move(held: &mut [Block], added: &mut [Block], at: usize, moves: &mut std::collections::HashMap<Id, (Option<Id>, Id)>, older: &dyn Fn(Id, Id) -> bool) {
    let BlockBody::Item(i) = &added[at].body else { return };
    let (Some(m), Some(id), 0) = (move_of(i), i.id, i.deleted_length.unwrap_or(0)) else { return };
    let parent = i.parent;
    match moves.get(&m).copied() {
        None => {
            moves.insert(m, (parent, id));
        }
        Some((pp, pid)) if pp == parent && pid == id => {}
        Some((pp, pid)) => {
            if !older(id, pid) {
                if let Some(prev) = pool(held, added, pp).into_iter().find(|o| o.id == Some(pid) && o.deleted_length.unwrap_or(0) == 0) {
                    tombstone(prev);
                }
                moves.insert(m, (parent, id));
            } else if let BlockBody::Item(i) = &mut added[at].body {
                tombstone(i);
            }
        }
    }
}

/// Uuid2Index: maps `b`'s author indexes onto `a`'s table by UUID, adding the authors `a` lacks,
/// and rewrites every ID in `b`. Returns the merged table's index -> UUID lookup (index 0 and
/// unknown indexes read as nil).
fn remap_authors(a: &mut File, b: &mut File) -> (impl Fn(u16) -> [u8; 16] + use<>, std::collections::HashMap<u16, u16>) {
    let theirs: Vec<Author> = b.authors().cloned().collect();
    let table = a.blocks.iter_mut().find_map(|x| match &mut x.body {
        BlockBody::Authors(t) => Some(t),
        _ => None,
    });
    let mut map = std::collections::HashMap::new();
    let mut all: Vec<(u16, [u8; 16])>;
    match table {
        Some(t) => {
            for au in &theirs {
                let idx = match t.entries.iter().find(|e| e.uuid == au.uuid) {
                    Some(e) => e.index,
                    None => {
                        let idx = t.entries.iter().map(|e| e.index).max().unwrap_or(0) + 1;
                        t.entries.push(Author { index: idx, ..au.clone() });
                        idx
                    }
                };
                map.insert(au.index, idx);
            }
            all = t.entries.iter().map(|e| (e.index, e.uuid)).collect();
        }
        None => {
            all = theirs.iter().map(|e| (e.index, e.uuid)).collect();
            if let Some(blk) = b.blocks.iter().find(|x| matches!(x.body, BlockBody::Authors(_))) {
                a.blocks.insert(0, blk.clone());
            }
        }
    }
    let f = |id: &mut Id| {
        if let Some(&n) = map.get(&id.author) {
            id.author = n;
        }
    };
    for blk in &mut b.blocks {
        visit_ids(&mut blk.body, &f);
    }
    all.sort();
    (move |i| all.iter().find(|(j, _)| *j == i).map_or([0; 16], |(_, u)| *u), map)
}

fn visit_ids(body: &mut BlockBody, f: &dyn Fn(&mut Id)) {
    let o = |x: &mut Option<Id>| {
        if let Some(i) = x {
            f(i)
        }
    };
    fn ts<T>(x: &mut Option<Lww<T>>, f: &dyn Fn(&mut Id)) {
        if let Some(Lww { timestamp: Some(t), .. }) = x {
            f(t)
        }
    }
    match body {
        BlockBody::SceneInfo(s) => {
            if let Some(l) = &mut s.current_layer {
                o(&mut l.value);
            }
            ts(&mut s.current_layer, f);
            ts(&mut s.background_visible, f);
            ts(&mut s.root_document_visible, f);
            ts(&mut s.extended_content_rect, f);
            ts(&mut s.lww_paper_size_f, f);
            ts(&mut s.preferred_layout, f);
        }
        BlockBody::TreeMove(m) => {
            o(&mut m.tree_id);
            o(&mut m.node_id);
            if let Some(p) = &mut m.parent {
                o(&mut p.id);
            }
        }
        BlockBody::TreeNode(n) => {
            o(&mut n.id);
            o(&mut n.anchor_old);
            if let Some(l) = &mut n.anchor_id {
                o(&mut l.value);
            }
            ts(&mut n.label, f);
            ts(&mut n.visible, f);
            ts(&mut n.anchor_id, f);
            ts(&mut n.anchor_type, f);
            ts(&mut n.anchor_threshold, f);
            ts(&mut n.anchor_origin_x, f);
        }
        BlockBody::Item(i) => {
            o(&mut i.parent);
            o(&mut i.id);
            o(&mut i.left);
            o(&mut i.right);
            match i.value.as_mut().map(|v| &mut v.v) {
                Some(ItemValue::Line(l)) => {
                    o(&mut l.last_change_id);
                    o(&mut l.move_id);
                    o(&mut l.source_id);
                }
                Some(ItemValue::Group(g)) => o(&mut g.node_id),
                Some(ItemValue::Glyph(g)) => {
                    o(&mut g.start_anchor);
                    o(&mut g.end_anchor);
                }
                // An image value's field 1 timestamp, field 2 and field 5 (image_ids), written
                // back in the writer's form only when an author index changes.
                Some(ItemValue::Raw { kind: 7, bytes }) => {
                    if let (Ok(v), Ok((ts, change, mv))) = (ImageValue::read(bytes), image_ids(bytes)) {
                        let (mut t2, mut c2, mut m2) = (ts, change, mv);
                        f(&mut t2);
                        f(&mut c2);
                        if let Some(m) = m2.as_mut() {
                            f(m);
                        }
                        if (t2, c2, m2) != (ts, change, mv) {
                            *bytes = v.write_moved(t2, c2, m2);
                        }
                    }
                }
                Some(ItemValue::Raw { .. }) | None => {}
            }
        }
        BlockBody::RootText(t) => {
            o(&mut t.id);
            if let Some(text) = &mut t.text {
                if let Some(items) = &mut text.items {
                    for it in &mut items.items {
                        o(&mut it.id);
                        o(&mut it.left);
                        o(&mut it.right);
                    }
                }
                if let Some(fm) = &mut text.formats {
                    for e in &mut fm.entries {
                        f(&mut e.char_id);
                        o(&mut e.timestamp);
                    }
                }
            }
            if let Some(f5) = &mut t.field5 {
                ts(&mut f5.value, f);
            }
        }
        BlockBody::Conversion(c) => o(&mut c.id),
        BlockBody::Authors(_) | BlockBody::PageStats(_) | BlockBody::Raw(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/").to_owned() + name).unwrap()
    }

    fn lines(f: &File) -> Vec<(Option<Id>, Option<Id>)> {
        f.items().filter(|(_, i)| matches!(i.value.as_ref().map(|v| &v.v), Some(ItemValue::Line(_)))).map(|(_, i)| (i.parent, i.id)).collect()
    }

    /// A held layout with the tablet's page read into it keeps its own blocks and gains every
    /// stroke, the tablet's author mapped to a new index of the held table by UUID.
    #[test]
    fn a_file_read_into_a_held_page_adds_its_strokes() {
        let me = [7u8; 16];
        let held = crate::pageedit::blank_scene_layout(&me, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1);
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let t = File::read(&tablet).unwrap();
        let merged = File::read(&read_into(&held, &tablet).unwrap()).unwrap();
        let theirs = lines(&t);
        assert!(!theirs.is_empty());
        assert_eq!(lines(&merged).len(), theirs.len(), "every stroke, once");
        let table: Vec<_> = merged.authors().map(|a| (a.index, a.uuid)).collect();
        assert!(table.contains(&(1, me)), "the held author keeps its index: {table:?}");
        let tab = t.authors().next().unwrap();
        let mapped = table.iter().find(|(_, u)| *u == tab.uuid).unwrap().0;
        assert_ne!(mapped, 1);
        assert!(lines(&merged).iter().all(|(_, id)| id.unwrap().author == mapped || id.unwrap().author == 0));
        assert!(crate::scene::Scene::from_file(&merged).has_bounds(), "the strokes draw");
        // Reading the same file again adds nothing.
        let again = File::read(&read_into(&merged.write(), &tablet).unwrap()).unwrap();
        assert_eq!(lines(&again).len(), theirs.len());
    }

    /// PageStats as the scene reader takes them: a page made here and not stored (loads 0)
    /// takes the file's stats, so the store writes the file's loads plus one; a scene that has
    /// loads counts the file as one merge.
    #[test]
    fn page_stats_follow_the_reader() {
        let me = [7u8; 16];
        let held = crate::pageedit::blank_scene_layout(&me, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1);
        let mut t = File::read(&fixture("Color_and_tool_v3.14.4.rm")).unwrap();
        for b in &mut t.blocks {
            if let BlockBody::PageStats(p) = &mut b.body {
                p.fields = [Some(3), Some(2), Some(0), Some(0), Some(0)];
            }
        }
        let stats = |b: &[u8]| {
            File::read(b).unwrap().blocks.iter().find_map(|x| match &x.body {
                BlockBody::PageStats(p) => Some(p.fields),
                _ => None,
            })
        };
        let merged = read_into(&held, &t.write()).unwrap();
        assert_eq!(stats(&super::super::store::store_bytes(&merged).unwrap()).unwrap()[..2], [Some(4), Some(2)]);
        let again = read_into(&merged, &t.write()).unwrap();
        assert_eq!(stats(&again).unwrap()[..2], [Some(3), Some(3)]);
    }

    /// A deleted item in the file deletes the held scene's live copy.
    #[test]
    fn a_deletion_in_the_file_deletes_the_held_item() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let mut t = File::read(&tablet).unwrap();
        let first = t.blocks.iter_mut().find_map(|b| match &mut b.body {
            BlockBody::Item(i) if matches!(i.value.as_ref().map(|v| &v.v), Some(ItemValue::Line(_))) => Some(i),
            _ => None,
        }).unwrap();
        first.value = None;
        first.deleted_length = Some(1);
        let merged = File::read(&read_into(&tablet, &t.write()).unwrap()).unwrap();
        assert_eq!(lines(&merged).len(), lines(&File::read(&tablet).unwrap()).len() - 1);
    }

    /// A deleted run covering several IDs: a file's run deletes each held item inside it, and a
    /// held run keeps the file's items inside it from coming back.
    #[test]
    fn deleted_runs_cover_every_id_in_them() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let t = File::read(&tablet).unwrap();
        // Two strokes of one layer whose IDs follow on.
        let ids: Vec<(Option<Id>, Id)> = lines(&t).into_iter().map(|(p, i)| (p, i.unwrap())).collect();
        let (p, a) = *ids.iter().find(|(p, a)| ids.iter().any(|(q, b)| q == p && b.author == a.author && b.counter == a.counter + 1)).expect("two strokes in a row");
        let mut run = t.clone();
        run.blocks.retain(|b| !matches!(&b.body, BlockBody::Item(i) if i.parent == p && i.id == Some(Id { counter: a.counter + 1, ..a })));
        for b in &mut run.blocks {
            if let BlockBody::Item(i) = &mut b.body
                && i.parent == p
                && i.id == Some(a)
            {
                i.value = None;
                i.deleted_length = Some(2);
            }
        }
        let gone = |f: &File| !lines(f).iter().any(|(q, i)| *q == p && (*i == Some(a) || *i == Some(Id { counter: a.counter + 1, ..a })));
        let merged = File::read(&read_into(&tablet, &run.write()).unwrap()).unwrap();
        assert!(gone(&merged), "the file's run deletes both held strokes");
        assert_eq!(lines(&merged).len(), ids.len() - 2);
        let merged = File::read(&read_into(&run.write(), &tablet).unwrap()).unwrap();
        assert!(gone(&merged), "the held run keeps both strokes deleted");
    }

    /// The stroke of `p` with the highest counter of its author, and that author's strokes.
    fn last_stroke(t: &File) -> (Option<Id>, Id) {
        let all: Vec<(Option<Id>, Id)> = lines(t).into_iter().map(|(p, i)| (p, i.unwrap())).collect();
        let (p, a) = all[0];
        let top = all.iter().filter(|(q, i)| *q == p && i.author == a.author).max_by_key(|(_, i)| i.counter).unwrap();
        let higher = t.items().any(|(_, i)| i.parent == p && i.id.is_some_and(|x| x.author == top.1.author && x.counter > top.1.counter));
        assert!(!higher, "the stroke is its author's last ID in the layer");
        *top
    }

    fn set_deleted(f: &mut File, p: Option<Id>, a: Id, n: u32) {
        for b in &mut f.blocks {
            if let BlockBody::Item(i) = &mut b.body
                && i.parent == p
                && i.id == Some(a)
            {
                i.value = None;
                i.deleted_length = Some(n);
            }
        }
    }

    /// FUN_1408d1f60: a deleted run in the file whose IDs past the scene's highest are unseen
    /// deletes the held item and puts the unseen count on it ("-- unseen deleted length: N to
    /// be put on last item"): one run, no new item after it.
    #[test]
    fn the_unseen_tail_of_a_deleted_run_extends_the_held_run() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let t = File::read(&tablet).unwrap();
        let (p, a) = last_stroke(&t);
        let mut run = t.clone();
        set_deleted(&mut run, p, a, 3);
        let merged = File::read(&read_into(&tablet, &run.write()).unwrap()).unwrap();
        let got = merged.items().find(|(_, i)| i.parent == p && i.id == Some(a)).unwrap().1;
        assert_eq!((got.deleted_length, got.value.is_none()), (Some(3), true));
        assert!(!merged.items().any(|(_, i)| i.parent == p && i.id.is_some_and(|x| x.author == a.author && x.counter > a.counter)));
    }

    /// IDs inside a deleted run that the scene has seen (below its highest counter) but whose
    /// node it does not hold get nothing: FUN_1408cf5b0 only deletes what the list holds.
    #[test]
    fn seen_ids_the_list_lacks_get_no_item() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let t = File::read(&tablet).unwrap();
        let (p, a) = lines(&t).into_iter().map(|(p, i)| (p, i.unwrap())).next().unwrap();
        let after = |b: &Block| matches!(&b.body, BlockBody::Item(i) if i.parent == p && i.id.is_some_and(|x| x.author == a.author && x.counter > a.counter && x.counter < a.counter + 3));
        let mut run = t.clone();
        run.blocks.retain(|b| !after(b));
        set_deleted(&mut run, p, a, 3);
        let mut held = t.clone();
        held.blocks.retain(|b| !after(b));
        assert!(held.items().any(|(_, i)| i.parent == p && i.id.is_some_and(|x| x.author == a.author && x.counter > a.counter + 2)), "the scene has seen past the run");
        let merged = File::read(&read_into(&held.write(), &run.write()).unwrap()).unwrap();
        assert_eq!(merged.items().find(|(_, i)| i.parent == p && i.id == Some(a)).unwrap().1.deleted_length, Some(1));
        assert!(!merged.items().any(|(_, i)| after(&Block { tag: 0, version: 0, min_version: 0, extra_header: vec![], body: BlockBody::Item(i.clone()) })));
    }

    /// FUN_140a985b0 through the LWW merge: a later counter wins; at equal counters the lower
    /// author UUID wins; equal timestamps with different values take the file's.
    #[test]
    fn lww_takes_the_file_unless_it_is_older() {
        let uuid = |a: u16| [a as u8; 16];
        let older = |a: Id, b: Id| if a.counter != b.counter { a.counter < b.counter } else { uuid(b.author) < uuid(a.author) };
        let l = |a: u16, c: u64, v: u8| Some(Lww { timestamp: Some(Id { author: a, counter: c }), value: Some(v), extra: vec![] });
        let run = |o: Option<Lww<u8>>, t: Option<Lww<u8>>| {
            let mut o = o;
            lww(&mut o, t, &older);
            o.unwrap().value.unwrap()
        };
        assert_eq!(run(l(1, 5, 0), l(2, 6, 1)), 1);
        assert_eq!(run(l(1, 6, 0), l(2, 5, 1)), 0);
        assert_eq!(run(l(2, 5, 0), l(1, 5, 1)), 1, "the lower UUID wins a tie");
        assert_eq!(run(l(1, 5, 0), l(2, 5, 1)), 0);
        assert_eq!(run(l(1, 5, 0), l(1, 5, 1)), 1, "same timestamp, other value: the file's");
    }

    /// With the integrator's +0xa clear (both migrations at 1, ours migrated, theirs not
    /// "less"), the file's tree, items and SceneInfo are not read.
    #[test]
    fn items_need_the_moves_flag() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let set = |b: &[u8], id: Id, migrated: u8| {
            let mut f = File::read(b).unwrap();
            for x in &mut f.blocks {
                if let BlockBody::Conversion(c) = &mut x.body {
                    (c.id, c.is_device, c.field3) = (Some(id), Some(0), Some(migrated));
                }
            }
            f.write()
        };
        let tab = File::read(&tablet).unwrap().authors().next().unwrap().clone();
        assert!(tab.uuid > [1; 16]);
        let held = set(&blank_page(&[1; 16]), Id { author: 1, counter: 1 }, 1);
        let file = set(&tablet, Id { author: tab.index, counter: 1 }, 0);
        let got = File::read(&read_into(&held, &file).unwrap()).unwrap();
        assert!(lines(&got).is_empty());
        // With our UUID above theirs the file is "less": its moves apply and our tree resets.
        let held = set(&blank_page(&[0xff; 16]), Id { author: 1, counter: 1 }, 1);
        let got = File::read(&read_into(&held, &file).unwrap()).unwrap();
        assert_eq!(lines(&got).len(), lines(&File::read(&tablet).unwrap()).len());
    }

    /// "found move in integrate": a new live item whose move ID the scene's map holds for
    /// another item deletes the older one.
    #[test]
    fn a_second_item_with_a_move_id_deletes_the_older() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let mut held = File::read(&tablet).unwrap();
        let (p, a) = last_stroke(&held);
        let mv = Id { author: a.author, counter: 1 };
        let mut copy = None;
        for b in &mut held.blocks {
            if let BlockBody::Item(i) = &mut b.body
                && i.parent == p
                && i.id == Some(a)
            {
                if let Some(Sub { v: ItemValue::Line(l), .. }) = i.value.as_mut() {
                    l.move_id = Some(mv);
                }
                copy = Some(b.clone());
            }
        }
        let mut file = held.clone();
        let mut c = copy.unwrap();
        let b = Id { counter: a.counter + 10, ..a };
        if let BlockBody::Item(i) = &mut c.body {
            (i.id, i.left, i.right) = (Some(b), Some(a), Some(Id::default()));
        }
        file.blocks.push(c.clone());
        let merged = File::read(&read_into(&held.write(), &file.write()).unwrap()).unwrap();
        let get = |x: Id| merged.items().find(|(_, i)| i.parent == p && i.id == Some(x)).unwrap().1.deleted_length.unwrap_or(0);
        assert_eq!((get(a), get(b)), (1, 0), "the newer copy stays");
        // The file's copy older than the held one: the incoming one goes.
        let mut held2 = held.clone();
        held2.blocks.push(c);
        set_deleted(&mut held2, p, a, 1);
        let back = File::read(&tablet).unwrap();
        let mut f2 = back.clone();
        for blk in &mut f2.blocks {
            if let BlockBody::Item(i) = &mut blk.body
                && i.parent == p
                && i.id == Some(a)
                && let Some(Sub { v: ItemValue::Line(l), .. }) = i.value.as_mut()
            {
                l.move_id = Some(mv);
            }
        }
        // Held already holds `a` (deleted) so the file's `a` is seen: only a fresh ID tests it.
        let d = Id { counter: a.counter + 5, ..a };
        let mut extra = None;
        for blk in &f2.blocks {
            if let BlockBody::Item(i) = &blk.body
                && i.parent == p
                && i.id == Some(a)
            {
                let mut x = blk.clone();
                if let BlockBody::Item(j) = &mut x.body {
                    (j.id, j.left, j.right) = (Some(d), Some(a), Some(Id::default()));
                }
                extra = Some(x);
            }
        }
        f2.blocks.push(extra.unwrap());
        let merged = File::read(&read_into(&held2.write(), &f2.write()).unwrap()).unwrap();
        let get = |x: Id| merged.items().find(|(_, i)| i.parent == p && i.id == Some(x)).unwrap().1.deleted_length.unwrap_or(0);
        assert_eq!((get(b), get(d)), (0, 1), "the incoming older copy is deleted");
    }

    /// FUN_140a286a0: a key the scene lacks is added; a held key takes the file's name only
    /// when the file's timestamp is not older.
    #[test]
    fn the_images_table_merges_by_key() {
        let k1 = [1u8; 16];
        let k2 = [2u8; 16];
        let ours = images_table_add(None, k1, "a.png", Id { author: 1, counter: 5 }, Id::default()).unwrap();
        let theirs = images_table_add(None, k1, "b.png", Id { author: 1, counter: 6 }, Id::default()).unwrap();
        let theirs = images_table_add(Some(&theirs), k2, "c.png", Id { author: 1, counter: 7 }, Id::default()).unwrap();
        let older = |a: Id, b: Id| a.counter < b.counter;
        let got = images_table(&images_table_merge(Some(&ours), &theirs, &|_| {}, &older).unwrap()).unwrap();
        assert_eq!(got, vec![(k1, "b.png".to_string()), (k2, "c.png".to_string())]);
        let stale = images_table_add(None, k1, "z.png", Id { author: 1, counter: 4 }, Id::default()).unwrap();
        let got = images_table(&images_table_merge(Some(&ours), &stale, &|_| {}, &older).unwrap()).unwrap();
        assert_eq!(got, vec![(k1, "a.png".to_string())]);
        assert_eq!(images_table_merge(Some(&ours), &ours, &|_| {}, &older).unwrap(), ours, "nothing changed, same bytes");
    }

    /// FUN_140a26550's branches. Author 1's UUID sorts below author 2's.
    #[test]
    fn conversion_rule_follows_the_integrator() {
        let uuid = |a: u16| [a as u8; 16];
        let c = |a: u16, n: u64, device: u8, migrated: u8| Conversion { id: Some(Id { author: a, counter: n }), is_device: Some(device), field3: Some(migrated), extra: vec![] };
        // (root_text, moves, drop_root_text, reset_tree, adopt)
        let r = |o: Conversion, t: Conversion| {
            let x = conversion_rule(&o, &t, &uuid);
            (x.root_text, x.moves, x.drop_root_text, x.reset_tree, x.adopt)
        };
        let merge = (true, true, false, false, false);
        let theirs_win = (true, true, true, true, true);
        let ours_win = (false, false, false, false, false);
        // Ours empty: merge and take theirs; equal; theirs empty.
        assert_eq!(r(c(0, 0, 0, 1), c(2, 1, 0, 0)), (true, true, false, false, true));
        assert_eq!(r(c(1, 1, 0, 0), c(1, 1, 0, 0)), merge);
        assert_eq!(r(c(1, 1, 0, 0), c(2, 0, 0, 0)), merge);
        // Both at 1, neither migrated: a plain merge, the lower UUID's ID kept.
        assert_eq!(r(c(1, 1, 0, 0), c(2, 1, 0, 0)), merge);
        assert_eq!(r(c(2, 1, 0, 0), c(1, 1, 0, 0)), (true, true, false, false, true));
        // Both at 1, one migrated: theirs "less" (lower UUID, or on device when ours is not)
        // applies its moves and resets our tree; else their moves are left out.
        assert_eq!(r(c(1, 1, 0, 1), c(2, 1, 0, 0)), (true, false, false, false, false));
        assert_eq!(r(c(2, 1, 0, 1), c(1, 1, 0, 0)), (true, true, false, true, true));
        assert_eq!(r(c(1, 1, 0, 0), c(2, 1, 1, 1)), (true, true, false, true, true));
        assert_eq!(r(c(2, 1, 1, 1), c(1, 1, 0, 0)), (true, false, false, false, false));
        // A higher counter wins; at equal counters above 1, the "less" one.
        assert_eq!(r(c(1, 2, 0, 1), c(2, 1, 0, 1)), ours_win);
        assert_eq!(r(c(1, 1, 0, 0), c(2, 2, 0, 1)), theirs_win);
        assert_eq!(r(c(1, 2, 0, 1), c(2, 2, 0, 1)), ours_win);
        assert_eq!(r(c(2, 2, 0, 1), c(1, 2, 0, 1)), theirs_win);
        assert_eq!(r(c(1, 2, 0, 1), c(2, 2, 1, 1)), theirs_win);
    }

    /// The file's migration wins: the held page's tree and root text go before the file is read,
    /// and the held page takes the file's Conversion. The held page's wins outright: the file is
    /// not read at all.
    #[test]
    fn a_winning_migration_resets_the_held_page_or_skips_the_file() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let set = |b: &[u8], id: Id, migrated: u8| {
            let mut f = File::read(b).unwrap();
            for x in &mut f.blocks {
                if let BlockBody::Conversion(c) = &mut x.body {
                    (c.id, c.is_device, c.field3) = (Some(id), Some(0), Some(migrated));
                }
            }
            f.write()
        };
        let me = [7u8; 16];
        let held = crate::pageedit::blank_scene_layout(&me, "Mine", crate::pageedit::DEFAULT_PAPER, 1);
        let held = File::read(&read_into(&held, &tablet).unwrap()).unwrap().write();
        let theirs_n = lines(&File::read(&tablet).unwrap()).len();
        assert_eq!(lines(&File::read(&held).unwrap()).len(), theirs_n);
        let tab = File::read(&tablet).unwrap().authors().next().unwrap().index;
        // Held at 1:2 (our author is 1 in the blank layout); a file at a higher counter wins.
        let mine = set(&held, Id { author: 1, counter: 2 }, 1);
        let file = set(&tablet, Id { author: tab, counter: 3 }, 1);
        let merged = File::read(&read_into(&mine, &file).unwrap()).unwrap();
        let nodes: Vec<_> = merged.blocks.iter().filter_map(|x| match &x.body {
            BlockBody::TreeNode(n) => n.label.as_ref().and_then(|l| l.value.as_ref()).map(|v| v.v.text()),
            _ => None,
        }).collect();
        assert!(!nodes.contains(&"Mine".to_string()), "our layer went with the tree: {nodes:?}");
        assert_eq!(lines(&merged).len(), theirs_n);
        let conv = merged.blocks.iter().find_map(|x| match &x.body {
            BlockBody::Conversion(c) => c.id,
            _ => None,
        });
        assert_eq!(conv.map(|i| i.counter), Some(3), "the held page takes the file's Conversion");
        // A file at a lower counter is not read; its authors still join the table.
        let file = set(&tablet, Id { author: tab, counter: 1 }, 1);
        let mine = set(&blank_page(&me), Id { author: 1, counter: 2 }, 1);
        let got = File::read(&read_into(&mine, &file).unwrap()).unwrap();
        let tab_uuid = File::read(&tablet).unwrap().authors().next().unwrap().uuid;
        assert!(got.authors().any(|a| a.uuid == tab_uuid));
        let strip = |f: &File| f.blocks.iter().filter(|x| !matches!(x.body, BlockBody::Authors(_))).cloned().collect::<Vec<_>>();
        assert_eq!(strip(&got), strip(&File::read(&mine).unwrap()));
    }

    /// The held page's root text: dropped when the file wins (+0xb), kept when only its tree is
    /// reset (both counters 1, ours migrated, theirs on device: less(theirs, ours)).
    #[test]
    fn root_text_goes_only_when_the_file_wins() {
        let set = |b: &[u8], id: Id, device: u8, migrated: u8| {
            let mut f = File::read(b).unwrap();
            for x in &mut f.blocks {
                if let BlockBody::Conversion(c) = &mut x.body {
                    (c.id, c.is_device, c.field3) = (Some(id), Some(device), Some(migrated));
                }
            }
            f.write()
        };
        let has_text = |b: &[u8]| File::read(b).unwrap().blocks.iter().any(|x| matches!(x.body, BlockBody::RootText(_)));
        let held = fixture("Normal_A_stroke_2_layers_v3.3.2.rm");
        let file = fixture("Color_and_tool_v3.14.4.rm");
        assert!(has_text(&held) && !has_text(&file));
        let a1 = File::read(&held).unwrap().authors().next().unwrap().index;
        let b1 = File::read(&file).unwrap().authors().next().unwrap().index;
        let theirs_n = lines(&File::read(&file).unwrap()).len();
        // The file wins: tree and root text go.
        let got = read_into(&set(&held, Id { author: a1, counter: 2 }, 0, 1), &set(&file, Id { author: b1, counter: 3 }, 0, 1)).unwrap();
        assert!(!has_text(&got));
        assert_eq!(lines(&File::read(&got).unwrap()).len(), theirs_n);
        // Only the tree resets: the root text stays, the held lines go.
        let got = read_into(&set(&held, Id { author: a1, counter: 1 }, 0, 1), &set(&file, Id { author: b1, counter: 1 }, 1, 0)).unwrap();
        assert!(has_text(&got));
        assert_eq!(lines(&File::read(&got).unwrap()).len(), theirs_n);
    }

    fn blank_page(me: &[u8; 16]) -> Vec<u8> {
        crate::pageedit::blank_scene_layout(me, "Mine", crate::pageedit::DEFAULT_PAPER, 1)
    }
}
