use super::*;
use crate::lines::{BlockBody, File, Id};

const ME: [u8; 16] = [0x11; 16];

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/rm/{name}.rm", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

const LINE: (u8, u8, u8) = (lines::tag::LINE_ITEM, 2, 2);

fn blank() -> Page {
    Page::open(&crate::pageedit::blank_page(&ME, "Layer 1"), &ME, false).unwrap()
}

fn id(a: u16, c: u64) -> Id {
    Id { author: a, counter: c }
}

fn names(p: &Page) -> Vec<String> {
    p.layers().into_iter().map(|l| l.name).collect()
}

fn moves(f: &File) -> Vec<(Id, Id, u8, Id)> {
    f.blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::TreeMove(m) => Some((m.tree_id?, m.node_id?, m.is_update?, m.parent.as_ref()?.id?)),
            _ => None,
        })
        .collect()
}

fn current_stamp(f: &File) -> Option<(Id, Id)> {
    let s = info(f)?.current_layer.as_ref()?;
    Some((s.timestamp?, s.value?))
}

/// Live items under `parent`, in list order, as (id, value kind).
fn live_items(f: &File, parent: Id) -> Vec<Id> {
    sequence(f, parent).into_iter().map(|k| item(f, k)).filter(|i| live(i)).filter_map(|i| i.id).collect()
}

#[test]
fn a_blank_page_has_one_layer_and_its_clock_is_its_highest_id() {
    let p = blank();
    assert_eq!(p.layers(), vec![Layer { node: id(0, 11), name: "Layer 1".into(), visible: true }]);
    assert_eq!(p.current(), 0);
    // blank_page's highest ID is preferredLayout's stamp, 0:14; our author is index 1.
    assert_eq!((p.clock, p.author), (14, 1));
}

#[test]
fn add_layer_writes_the_node_its_move_its_label_its_group_item_and_the_current_layer() {
    let mut p = blank();
    assert!(p.add_layer());
    assert_eq!(names(&p), ["Layer 1", "Layer 2"]);
    let f = File::read(&p.bytes()).unwrap();
    // FUN_1408dfdb0: node 1:15 with its creation record, label 1:16, group item 1:17; then
    // setCurrentLayer(1) at 1:18.
    assert_eq!(moves(&f)[1], (id(1, 15), id(0, 0), 1, ROOT));
    let n = f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::TreeNode(n) if n.id == Some(id(1, 15)) => Some(n.clone()),
        _ => None,
    });
    let n = n.unwrap();
    assert_eq!(n.label.as_ref().unwrap().timestamp, Some(id(1, 16)));
    assert_eq!(n.visible.as_ref().unwrap().timestamp, Some(id(0, 0)));
    assert_eq!(live_items(&f, ROOT), [id(0, 13), id(1, 17)]);
    let g = f.items().find(|(_, i)| i.id == Some(id(1, 17))).unwrap().1;
    assert_eq!((g.left, g.right), (Some(id(0, 13)), Some(id(0, 0))));
    assert_eq!(current_stamp(&f), Some((id(1, 18), id(1, 15))));
    assert_eq!(current(&f), 1);
}

#[test]
fn a_sixth_layer_is_refused_and_names_skip_ones_taken() {
    let mut p = blank();
    assert!(p.set_name(0, "Layer 3"));
    for _ in 0..4 {
        assert!(p.add_layer());
    }
    // FUN_1408a88d0 counts up from count + 1 and skips a name already used.
    assert_eq!(names(&p), ["Layer 3", "Layer 2", "Layer 4", "Layer 5", "Layer 6"]);
    let before = p.clock;
    assert!(!p.add_layer());
    assert_eq!(p.clock, before, "init refuses before redo ticks");
}

#[test]
fn set_name_and_set_visible_tick_as_their_setters_do() {
    let mut p = blank();
    let c = p.clock;
    // Stamped (0:12) and equal: no tick.
    p.set_name(0, "Layer 1");
    assert_eq!(p.clock, c);
    p.set_name(0, "Notes");
    assert_eq!((p.clock, names(&p)), (c + 1, vec!["Notes".to_string()]));
    // Visible is stamped 0:0: the first set ticks even with the same value.
    p.set_visible(0, true);
    assert_eq!(p.clock, c + 2);
    p.set_visible(0, true);
    assert_eq!(p.clock, c + 2);
    p.set_visible(0, false);
    assert_eq!(p.clock, c + 3);
    assert!(!p.layers()[0].visible);
}

#[test]
fn set_current_always_ticks_and_the_flags_tick_only_on_change() {
    let mut p = blank();
    let c = p.clock;
    p.set_current(0);
    p.set_current(0);
    assert_eq!(p.clock, c + 2);
    p.set_background_visible(true);
    p.set_root_document_visible(true);
    assert_eq!(p.clock, c + 2);
    p.set_background_visible(false);
    p.set_root_document_visible(false);
    assert_eq!(p.clock, c + 4);
    let f = File::read(&p.bytes()).unwrap();
    assert!(!background_visible(&f) && !root_document_visible(&f));
    assert_eq!(info(&f).unwrap().background_visible.as_ref().unwrap().timestamp, Some(id(1, c + 3)));
}

/// A page with three layers, "Layer 1" holding the blank page's nothing, then a line each in
/// layers 2 and 3. Returns the page and the line item IDs.
fn three() -> (Page, Id, Id) {
    let mut p = blank();
    p.add_layer();
    p.add_layer();
    let ls = p.layers();
    let line = |tool| {
        ItemValue::Line(lines::Line {
            tool: Some(tool),
            color: Some(0),
            thickness_scale: Some(2.0),
            starting_length: Some(0.0),
            points: None,
            last_change_id: None,
            move_id: None,
            argb: None,
            source_id: None,
        })
    };
    let a = p.tick();
    p.insert(ls[1].node, None, a, line(2), LINE);
    let b = p.tick();
    p.insert(ls[2].node, None, b, line(2), LINE);
    (p, a, b)
}

#[test]
fn delete_layer_unlinks_the_node_tombstones_its_items_and_steps_the_current_layer() {
    let (mut p, _, b) = three();
    let ls = p.layers();
    assert_eq!(p.current(), 2);
    let c = p.clock;
    assert!(p.delete_layer(2));
    let f = File::read(&p.bytes()).unwrap();
    assert_eq!(names(&p), ["Layer 1", "Layer 2"]);
    // deleteNode: tick, move {node, parent 0:0, field 3 0}; current was the deleted top
    // layer, so setCurrentLayer(1) ticks next.
    assert!(moves(&f).contains(&(id(1, c + 1), ls[2].node, 0, id(0, 0))));
    assert_eq!(current_stamp(&f), Some((id(1, c + 2), ls[1].node)));
    assert_eq!(p.clock, c + 2, "deleting items does not tick");
    let t = f.items().find(|(_, i)| i.id == Some(b)).unwrap();
    assert_eq!((t.0.tag, t.1.deleted_length, t.1.value.is_none()), (lines::tag::TOMBSTONE_ITEM, Some(1), true));
    // The group item stays live in the root, unlinked.
    assert_eq!(live_items(&f, ROOT).len(), 3);
}

#[test]
fn deleting_a_layer_below_the_current_one_keeps_the_same_layer_current() {
    let (mut p, _, _) = three();
    let top = p.layers()[2].node;
    p.delete_layer(0);
    assert_eq!(p.layers()[p.current()].node, top);
}

#[test]
fn deleting_a_layer_above_the_current_one_does_not_touch_the_current_layer() {
    let (mut p, _, _) = three();
    p.set_current(0);
    let c = p.clock;
    p.delete_layer(1);
    assert_eq!((p.current(), p.clock), (0, c + 1));
}

#[test]
fn move_layer_reinserts_the_group_item_and_follows_the_current_layer() {
    let (mut p, _, _) = three();
    let ls = p.layers();
    // Bottom layer up one (moveLayer(0, 1)); the current (top) layer stays current.
    p.set_current(2);
    let c = p.clock;
    assert!(p.move_layer(0, 1));
    assert_eq!(p.layers().iter().map(|l| l.node).collect::<Vec<_>>(), [ls[1].node, ls[0].node, ls[2].node]);
    assert_eq!(p.current(), 2);
    // Old entry tombstoned without a tick, new group item one tick, setCurrentLayer one tick.
    assert_eq!(p.clock, c + 2);
    let f = File::read(&p.bytes()).unwrap();
    let g = f.items().find(|(_, i)| i.id == Some(id(1, c + 1))).unwrap().1;
    assert_eq!(group_node(g), Some(ls[0].node));
    // Moving the current layer makes its new index current.
    p.move_layer(2, 0);
    assert_eq!(p.layers()[0].node, ls[2].node);
    assert_eq!(p.current(), 0);
    assert!(!p.move_layer(0, 3), "dst past the end");
}

#[test]
fn merge_down_copies_the_items_into_the_layer_below_and_removes_the_layer() {
    let (mut p, a, b) = three();
    let ls = p.layers();
    let c = p.clock;
    assert!(p.merge_down(2));
    assert_eq!(p.layers().iter().map(|l| l.node).collect::<Vec<_>>(), [ls[0].node, ls[1].node]);
    let f = File::read(&p.bytes()).unwrap();
    // The copy is appended with a tick, the original deleted, deleteNode ticks, then
    // setCurrentLayer(1).
    assert_eq!(live_items(&f, ls[1].node), [a, id(1, c + 1)]);
    assert!(live_items(&f, ls[2].node).is_empty());
    assert!(moves(&f).contains(&(id(1, c + 2), ls[2].node, 0, id(0, 0))));
    assert_eq!(current_stamp(&f), Some((id(1, c + 3), ls[1].node)));
    let _ = b;
    assert!(!p.merge_down(0), "the bottom layer has nothing below");
}

#[test]
fn merge_down_drops_the_tools_append_refuses() {
    let (mut p, _, _) = three();
    let top = p.layers()[2].node;
    let k = p.tick();
    p.insert(
        top,
        None,
        k,
        ItemValue::Line(lines::Line { tool: Some(22), color: None, thickness_scale: None, starting_length: None, points: None, last_change_id: None, move_id: None, argb: None, source_id: None }),
        LINE,
    );
    let below = p.layers()[1].node;
    p.merge_down(2);
    let f = File::read(&p.bytes()).unwrap();
    assert_eq!(live_items(&f, below).len(), 2, "the MaskedEraser line is not copied");
}

#[test]
fn a_tablet_page_reads_its_layers_and_writes_back_unchanged() {
    for name in ["Normal_A_stroke_2_layers", "Normal_A_stroke_2_layers_v3.3.2", "Lines_v2_updated", "With_SceneInfo_Block", "test-crdt-ordering"] {
        let b = fixture(name);
        let f = File::read(&b).unwrap();
        // Open as the page's own author, from memory, so nothing changes but the order.
        let me = f.authors().next().map(|a| a.uuid).unwrap_or(ME);
        let mut p = Page::from_file(f.clone(), &me, false).unwrap();
        assert!(!p.layers().is_empty(), "{name}");
        assert_eq!(p.bytes(), b, "{name}: the tablet writes in the writer's order");
    }
}

#[test]
fn the_two_layer_fixture_lists_both_layers_and_the_clock_matches_the_next_tablet_save() {
    let p = Page::open(&fixture("Normal_A_stroke_2_layers"), &ME, false).unwrap();
    assert_eq!(names(&p), ["Layer 1", "Layer 2"]);
    // The tablet's next save of this page (_v3.2.2) starts at 39, so its clock read 38 or
    // more; every ID in the file is at most 31 except moves and stamps.
    let f = File::read(&fixture("Normal_A_stroke_2_layers_v3.2.2")).unwrap();
    assert!(clock(&f) >= p.clock);
    let lines = File::read(&fixture("Lines_v2")).unwrap();
    // Lines_v2 -> Lines_v2_updated: the first new ID is 25, one above Lines_v2's highest.
    assert_eq!(clock(&lines), 24);
}

#[test]
fn opening_registers_the_author_and_the_store_counts_the_load() {
    let b = fixture("Normal_A_stroke_2_layers");
    let f = File::read(&b).unwrap();
    let loads = |f: &File| {
        f.blocks.iter().find_map(|b| match &b.body {
            BlockBody::PageStats(s) => s.fields[0],
            _ => None,
        })
    };
    let max = f.authors().map(|a| a.index).max().unwrap();
    let mut p = Page::from_file(f.clone(), &ME, false).unwrap();
    assert_eq!(p.author, max + 1);
    let held = p.bytes();
    // The held scene keeps the file's loads; the store's writer adds one (lines::store).
    assert_eq!(loads(&File::read(&held).unwrap()), loads(&f));
    let out = File::read(&crate::lines::store::store_bytes(&held).unwrap()).unwrap();
    assert_eq!(loads(&out), loads(&f).map(|n| n + 1));
    assert!(out.authors().any(|a| a.uuid == ME && a.index == max + 1));
}

#[test]
fn edits_on_a_tablet_page_keep_its_blocks() {
    let b = fixture("Normal_A_stroke_2_layers_v3.3.2");
    let before = File::read(&b).unwrap();
    let mut p = Page::open(&b, &ME, false).unwrap();
    let n = p.layers().len();
    p.add_layer();
    p.set_name(n, "Mine");
    p.set_visible(0, false);
    let out = File::read(&p.bytes()).unwrap();
    for bl in &before.blocks {
        if matches!(bl.body, BlockBody::Item(_) | BlockBody::TreeMove(_) | BlockBody::RootText(_)) {
            assert!(out.blocks.contains(bl), "{bl:?}");
        }
    }
    let ls = layers(&out);
    assert_eq!(ls.len(), n + 1);
    assert_eq!(ls[n].name, "Mine");
    assert!(!ls[0].visible);
}

/// flush_stores reads the page file into the held scene before it writes
/// (read_file_into_held, clearDirtyAndUpdateIfNeeded). For a page the foldout took from that
/// same file, the read must give back the edit: nothing in the file is newer.
#[test]
fn the_store_sets_reread_of_the_page_file_keeps_the_edit() {
    let b = fixture("Normal_A_stroke_2_layers_v3.3.2");
    let mut p = Page::open(&b, &ME, false).unwrap();
    p.add_layer();
    p.set_name(2, "Mine");
    p.set_visible(0, false);
    p.move_layer(2, 0);
    p.delete_layer(1);
    let edited = p.bytes();
    let merged = crate::lines::merge::read_into(&edited, &b).unwrap();
    let (e, m) = (File::read(&edited).unwrap(), File::read(&merged).unwrap());
    assert_eq!(layers(&m), layers(&e));
    assert_eq!(current(&m), current(&e));
    let mut a = Page::from_file(m, &ME, false).unwrap();
    // The scene reader counts the read as one merge (PageStats field 2, lines::merge); nothing
    // else changes.
    assert_eq!(without_merges(&a.bytes()), without_merges(&edited), "the merge adds nothing");
}

/// The same re-read after a delete and a merge that leave joined deleted runs: no stroke of
/// the file comes back.
#[test]
fn the_reread_keeps_joined_deleted_runs_deleted() {
    let (mut p, _, _) = three();
    let top = p.layers()[2].node;
    let mid = p.layers()[1].node;
    for n in [top, top, mid, mid] {
        let k = p.tick();
        p.insert(n, None, k, ItemValue::Line(lines::Line { tool: Some(2), color: Some(0), thickness_scale: None, starting_length: None, points: None, last_change_id: None, move_id: None, argb: None, source_id: None }), LINE);
    }
    let disk = p.bytes();
    let mut p = Page::open(&disk, &ME, false).unwrap();
    p.delete_layer(2);
    p.merge_down(1);
    let edited = p.bytes();
    let e = File::read(&edited).unwrap();
    assert!(e.items().any(|(_, i)| i.deleted_length.unwrap_or(0) > 1), "a joined run");
    let merged = crate::lines::merge::read_into(&edited, &disk).unwrap();
    let mut a = Page::from_file(File::read(&merged).unwrap(), &ME, false).unwrap();
    assert_eq!(without_merges(&a.bytes()), without_merges(&edited));
}

/// Page bytes with PageStats' merge count cleared, to compare scenes across a read.
fn without_merges(b: &[u8]) -> Vec<u8> {
    let mut f = File::read(b).unwrap();
    for blk in &mut f.blocks {
        if let BlockBody::PageStats(p) = &mut blk.body {
            p.fields[1] = None;
        }
    }
    f.write()
}
