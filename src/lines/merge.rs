//! Reading a page file into a scene that already holds the page (docs/traces/document-open.md
//! 6): clearDirtyAndUpdateIfNeeded (FUN_140556a00) loads the file with loadPage FUN_1405a7d40,
//! which keeps the page's scene when it has one (FUN_140573830 creates one only when the page
//! has none, `cmp [rcx],0` at 0x140573845) and reads the file into it (readSceneFile
//! FUN_1405a82d0 -> FUN_1405b7890 -> FUN_140a02fb0 with the scene, 0x1405a7793). Nothing on that
//! path clears the scene, so its items are integrated with what it holds: the file's author
//! indexes go through Uuid2Index to the scene's authors, an item whose IDs the scene has seen is
//! not added again (FUN_1408d1f60, crdt-sequence.md 4), and the rest are added.
//!
//! Here the scene is the held page's bytes (`ours`) and the file is `theirs`. Inferred where the
//! app's code was not read: a deleted item in the file deletes the scene's live copy
//! (FUN_1408cf5b0), and an LWW field takes the value with the later timestamp, author UUID
//! breaking a tie. PageStats follow the reader's rule (taken while the scene's loads is 0, else
//! one more merge). Not built: two root texts (FUN_140ab1160): the held one stays and the file's
//! is logged and left out.

use super::*;
use anyhow::Result;

/// `ours` with `theirs` read into it, written as one page file.
pub fn read_into(ours: &[u8], theirs: &[u8]) -> Result<Vec<u8>> {
    let mut a = File::read(ours)?;
    let mut b = File::read(theirs)?;
    let uuids = remap_authors(&mut a, &mut b);
    let later = |x: Option<Id>, y: Option<Id>| match (x, y) {
        (Some(x), Some(y)) => (y.counter, uuids(y.author)) > (x.counter, uuids(x.author)),
        (None, Some(_)) => true,
        _ => false,
    };

    let mut new_nodes = Vec::new();
    let mut new_items = Vec::new();
    for blk in b.blocks {
        match blk.body {
            BlockBody::TreeNode(n) => {
                match a.blocks.iter_mut().find_map(|x| match &mut x.body {
                    BlockBody::TreeNode(m) if m.id == n.id => Some(m),
                    _ => None,
                }) {
                    Some(m) => {
                        lww(&mut m.label, n.label, later);
                        lww(&mut m.visible, n.visible, later);
                        lww(&mut m.anchor_id, n.anchor_id, later);
                        lww(&mut m.anchor_type, n.anchor_type, later);
                        lww(&mut m.anchor_threshold, n.anchor_threshold, later);
                        lww(&mut m.anchor_origin_x, n.anchor_origin_x, later);
                    }
                    None => new_nodes.push(Block { body: BlockBody::TreeNode(n), ..blk }),
                }
            }
            BlockBody::TreeMove(m) => {
                if !a.blocks.iter().any(|x| matches!(&x.body, BlockBody::TreeMove(o) if o.tree_id == m.tree_id && o.node_id == m.node_id)) {
                    new_nodes.push(Block { body: BlockBody::TreeMove(m), ..blk });
                }
            }
            BlockBody::SceneInfo(s) => {
                if let Some(o) = a.blocks.iter_mut().find_map(|x| match &mut x.body {
                    BlockBody::SceneInfo(o) => Some(o),
                    _ => None,
                }) {
                    lww(&mut o.current_layer, s.current_layer, later);
                    lww(&mut o.background_visible, s.background_visible, later);
                    lww(&mut o.root_document_visible, s.root_document_visible, later);
                    lww(&mut o.extended_content_rect, s.extended_content_rect, later);
                    lww(&mut o.lww_paper_size_f, s.lww_paper_size_f, later);
                    lww(&mut o.preferred_layout, s.preferred_layout, later);
                }
            }
            // An item is seen when any of its IDs is: a deleted run covers several IDs, and the
            // scene joins a deleted item into the deleted run before it when their IDs follow
            // on (FUN_1408ce450), so either side may hold as one run what the other holds as
            // several items. A deleted run in the file deletes every live item of the scene's
            // it covers.
            BlockBody::Item(i) => {
                let span = |x: &Item| x.id.map(|id| (id.author, id.counter, id.counter + u64::from(x.deleted_length.unwrap_or(0).max(1))));
                let deleted = i.deleted_length.unwrap_or(0) > 0;
                let mut covered = Vec::new();
                if let Some((au, s, e)) = span(&i) {
                    for x in &mut a.blocks {
                        let BlockBody::Item(o) = &mut x.body else { continue };
                        let Some((oa, os, oe)) = span(o) else { continue };
                        if o.parent != i.parent || oa != au || os >= e || s >= oe {
                            continue;
                        }
                        covered.push((os.max(s), oe.min(e)));
                        if deleted && o.deleted_length.unwrap_or(0) == 0 {
                            o.deleted_length = Some(1);
                            o.value = None;
                        }
                    }
                }
                match (covered.is_empty(), span(&i)) {
                    (true, _) | (_, None) => new_items.push(Block { body: BlockBody::Item(i), ..blk }),
                    // The IDs of the file's deleted run the scene has not seen are added as
                    // deleted runs of their own, each after the ID before it, so later items
                    // keep their origins.
                    (false, Some((au, s, e))) if deleted => {
                        covered.sort_unstable();
                        let mut at = s;
                        let mut gaps = Vec::new();
                        for (cs, ce) in covered.into_iter().chain([(e, e)]) {
                            if cs > at {
                                gaps.push((at, cs));
                            }
                            at = at.max(ce);
                        }
                        for (gs, ge) in gaps {
                            let left = if gs == s { i.left } else { Some(Id { author: au, counter: gs - 1 }) };
                            let part = Item { id: Some(Id { author: au, counter: gs }), left, deleted_length: Some((ge - gs) as u32), value: None, ..i.clone() };
                            new_items.push(Block { tag: tag::TOMBSTONE_ITEM, version: 1, min_version: 1, extra_header: Vec::new(), body: BlockBody::Item(part) });
                        }
                    }
                    _ => {}
                }
            }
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
            // The author table was merged above; the scene keeps its own migration info. A
            // block this build does not read cannot have its IDs mapped.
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

fn lww<T>(ours: &mut Option<Lww<T>>, theirs: Option<Lww<T>>, later: impl Fn(Option<Id>, Option<Id>) -> bool) {
    if let Some(t) = theirs
        && ours.as_ref().is_none_or(|o| later(o.timestamp, t.timestamp))
    {
        *ours = Some(t);
    }
}

/// Uuid2Index: maps `b`'s author indexes onto `a`'s table by UUID, adding the authors `a` lacks,
/// and rewrites every ID in `b`. Returns the merged table's index -> UUID lookup (index 0 and
/// unknown indexes read as nil).
fn remap_authors(a: &mut File, b: &mut File) -> impl Fn(u16) -> [u8; 16] + use<> {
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
    move |i| all.iter().find(|(j, _)| *j == i).map_or([0; 16], |(_, u)| *u)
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

    /// A deleted run in the file of which the scene holds only the first ID: the rest of the
    /// run is added as a deleted run, so an item placed after it keeps its left origin.
    #[test]
    fn the_unseen_part_of_a_deleted_run_is_added() {
        let tablet = fixture("Color_and_tool_v3.14.4.rm");
        let t = File::read(&tablet).unwrap();
        let (p, a) = lines(&t).into_iter().map(|(p, i)| (p, i.unwrap())).next().unwrap();
        let after = |b: &Block| matches!(&b.body, BlockBody::Item(i) if i.parent == p && i.id.is_some_and(|x| x.author == a.author && x.counter > a.counter && x.counter < a.counter + 3));
        let mut run = t.clone();
        run.blocks.retain(|b| !after(b));
        for b in &mut run.blocks {
            if let BlockBody::Item(i) = &mut b.body
                && i.parent == p
                && i.id == Some(a)
            {
                i.value = None;
                i.deleted_length = Some(3);
            }
        }
        // The held copy has the stroke at `a` but not the two IDs after it.
        let mut held = t.clone();
        held.blocks.retain(|b| !after(b));
        let merged = File::read(&read_into(&held.write(), &run.write()).unwrap()).unwrap();
        let rest = merged.items().find(|(_, i)| i.parent == p && i.id == Some(Id { counter: a.counter + 1, ..a })).expect("the run's tail").1;
        assert_eq!((rest.deleted_length, rest.left), (Some(2), Some(a)));
    }
}
