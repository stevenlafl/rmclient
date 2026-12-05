use super::*;
use crate::undo::{Edit, Stack};

const ME: [u8; 16] = [7; 16];

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/").to_owned() + name).unwrap()
}

/// The layer holding the page's strokes and its live line IDs, in list order.
fn strokes(s: &PageScene) -> (Id, Vec<Id>) {
    let mut best = (Id::default(), Vec::new());
    for (p, seq) in &s.seqs {
        let ids: Vec<Id> = seq.iter().filter(|n| n.live() && matches!(n.value.as_ref().map(|v| &v.v), Some(ItemValue::Line(_)))).map(|n| n.id).collect();
        if ids.len() > best.1.len() {
            best = (*p, ids);
        }
    }
    best
}

#[test]
fn a_page_rmclient_wrote_writes_back_unchanged() {
    let blank = crate::pageedit::blank_page_layout(&ME, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1);
    let s = PageScene::load(&blank, &ME).unwrap();
    assert_eq!(s.author, 1);
    assert_eq!(s.clock, 13, "the layer's group item 0:13 is the highest ID");
    assert_eq!(s.write(), blank);
}

#[test]
fn loading_registers_our_author_and_keeps_every_item() {
    let bytes = fixture("Color_and_tool_v3.14.4.rm");
    let f = File::read(&bytes).unwrap();
    let before = f.authors().map(|a| a.index).max().unwrap();
    let s = PageScene::load(&bytes, &ME).unwrap();
    assert_eq!(s.author, before + 1, "a new author takes the next index");
    let back = File::read(&s.write()).unwrap();
    assert!(back.authors().any(|a| a.uuid == ME && a.index == before + 1));
    // The migration ID was set on the tablet; setAuthor leaves it.
    let conv = |f: &File| f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::Conversion(c) => Some(c.id),
        _ => None,
    });
    assert_eq!(conv(&back), conv(&f));
    let items = |f: &File| {
        let mut v: Vec<(Option<Id>, Option<Id>)> = f.items().map(|(_, i)| (i.parent, i.id)).collect();
        v.sort();
        v
    };
    assert_eq!(items(&back), items(&f));
    // Written once in the writer's order, it reads back to the same bytes.
    let again = PageScene::load(&s.write(), &ME).unwrap();
    assert_eq!(again.write(), s.write());
    let max = f.items().filter_map(|(_, i)| i.id).map(|i| i.counter).max().unwrap();
    assert!(s.clock >= max);
}

#[test]
fn deleting_neighbouring_strokes_joins_their_runs() {
    let bytes = fixture("Color_and_tool_v3.14.4.rm");
    let mut s = PageScene::load(&bytes, &ME).unwrap();
    let (layer, ids) = strokes(&s);
    assert!(ids.len() >= 3);
    let (a, b) = (ids[0], ids[1]);
    let joinable = {
        let seq = &s.seqs[&layer];
        let na = seq.iter().find(|n| n.id == a).unwrap();
        let nb = seq.iter().find(|n| n.id == b).unwrap();
        nb.left == a && b.counter == a.counter + 1 && na.right == nb.right
    };
    let clock = s.clock;
    s.delete(layer, a).unwrap();
    s.delete(layer, b).unwrap();
    assert_eq!(s.clock, clock, "a delete takes no ID");
    let seq = &s.seqs[&layer];
    let run = seq.iter().find(|n| n.id == a).unwrap();
    if joinable {
        assert_eq!(run.deleted, 2);
        assert!(!seq.iter().any(|n| n.id == b));
    }
    let f = File::read(&s.write()).unwrap();
    let tomb = f.blocks.iter().find(|bl| matches!(&bl.body, BlockBody::Item(i) if i.id == Some(a))).unwrap();
    assert_eq!((tomb.tag, tomb.version, tomb.min_version), (lines::tag::TOMBSTONE_ITEM, 1, 1));
    match &tomb.body {
        BlockBody::Item(i) => assert!(i.value.is_none() && i.deleted_length.unwrap() >= 1),
        _ => unreachable!(),
    }
    let drawn = crate::scene::Scene::from_file(&f);
    let mut n = 0;
    drawn.walk(&mut |v, _| n += matches!(v, ItemValue::Line(_)) as usize);
    let mut was = 0;
    crate::scene::Scene::from_file(&File::read(&bytes).unwrap()).walk(&mut |v, _| was += matches!(v, ItemValue::Line(_)) as usize);
    assert_eq!(n, was - 2);
}

#[test]
fn undo_reinserts_after_the_tombstone_with_new_ids_and_redo_deletes_them() {
    let bytes = fixture("Color_and_tool_v3.14.4.rm");
    let mut s = PageScene::load(&bytes, &ME).unwrap();
    let (layer, ids) = strokes(&s);
    let target = ids[1];
    let next_in_list = {
        let seq = &s.seqs[&layer];
        let i = seq.iter().position(|n| n.id == target).unwrap();
        seq.get(i + 1).map(|n| n.id)
    };
    let gone = s.delete(layer, target).unwrap();
    let mut stack: Stack<PageScene> = Stack::new();
    stack.push(Box::new(SwapItems::new("delete", vec![Swap { parent: layer, deleted: vec![gone.clone()], inserted: vec![] }])), &mut s);
    assert!(s.item(layer, target).is_none(), "the first redo changes nothing");
    let clock = s.clock;
    assert!(stack.undo(&mut s));
    // The original's right neighbour also has left == target; ours is the one with our author.
    let mine = s.author;
    let back: Vec<&Node> = s.live(layer).filter(|n| n.left == target && n.id.author == mine).collect();
    assert_eq!(back.len(), 1);
    let n = back[0];
    assert_eq!(n.id, Id { author: s.author, counter: clock + 1 });
    assert_eq!(n.right, next_in_list.unwrap_or_default());
    let line = |n: &Node| match n.value.as_ref().map(|v| &v.v) {
        Some(ItemValue::Line(l)) => l.clone(),
        _ => panic!("not a line"),
    };
    assert_eq!(line(n).move_id, Some(target));
    assert_eq!(line(n).points, line(&gone).points);
    // It sits right after the tombstone in the list.
    let seq = &s.seqs[&layer];
    let t = seq.iter().position(|x| x.holds(target)).unwrap();
    assert_eq!(seq[t + 1].id, n.id);
    let first_back = n.id;
    // Redo deletes the reinserted copy; a second undo takes another ID and keeps the first
    // move ID.
    assert!(stack.redo(&mut s));
    assert!(s.item(layer, first_back).is_none());
    assert!(stack.undo(&mut s));
    let again: Vec<&Node> = s.live(layer).filter(|n| n.left == first_back && n.id.author == mine).collect();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].id.counter, clock + 2);
    assert_eq!(line(again[0]).move_id, Some(target));
    // The written page draws the stroke again.
    let f = File::read(&s.write()).unwrap();
    assert!(f.items().any(|(_, i)| i.id == Some(again[0].id) && i.value.is_some()));
}

#[test]
fn a_reinsert_inside_a_longer_run_splits_it() {
    let mut s = PageScene::load(&crate::pageedit::blank_page_layout(&ME, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1), &ME).unwrap();
    let layer = Id { author: 0, counter: 11 };
    let line = |x: f32| Node {
        id: Id::default(),
        left: Id::default(),
        right: Id::default(),
        deleted: 0,
        value: Some(Sub {
            v: ItemValue::Line(lines::Line {
                tool: Some(15),
                color: Some(0),
                thickness_scale: Some(1.0),
                starting_length: Some(0.0),
                points: Some(Sub { v: lines::Points::V2(vec![lines::Point { x, y: 1.0, speed: 0, width: 8, direction: 0, pressure: 100 }]), extra: vec![] }),
                last_change_id: Some(Id { author: 0, counter: 1 }),
                move_id: None,
                argb: None,
                source_id: None,
            }),
            extra: vec![],
        }),
        extra: vec![],
        tag: lines::tag::LINE_ITEM,
        version: 2,
        min_version: 2,
    };
    let a = s.append(layer, line(1.0));
    let b = s.append(layer, line(2.0));
    let c = s.append(layer, line(3.0));
    assert_eq!((a.counter, b.counter, c.counter), (14, 15, 16));
    let gone: Vec<Node> = [a, b, c].iter().map(|i| s.delete(layer, *i).unwrap()).collect();
    let seq = &s.seqs[&layer];
    assert_eq!(seq.iter().filter(|n| !n.live()).map(|n| (n.id.counter, n.deleted)).collect::<Vec<_>>(), [(14, 3)]);
    // Only b comes back: the run splits after 1:15.
    let mut one = vec![gone[1].clone()];
    s.reinsert(layer, &mut one);
    let got: Vec<(u64, u32, u64, u64)> = s.seqs[&layer].iter().map(|n| (n.id.counter, n.deleted, n.left.counter, n.right.counter)).collect();
    assert_eq!(got, [(14, 2, 0, 0), (17, 0, 15, 16), (16, 1, 15, 0)]);
}

#[test]
fn transform_scales_points_widths_and_thickness() {
    let mut l = lines::Line {
        tool: Some(15),
        color: Some(0),
        thickness_scale: Some(2.0),
        starting_length: Some(0.0),
        points: Some(Sub { v: lines::Points::V2(vec![lines::Point { x: 10.0, y: 20.0, speed: 3, width: 8, direction: 9, pressure: 100 }]), extra: vec![] }),
        last_change_id: None,
        move_id: None,
        argb: None,
        source_id: None,
    };
    let mut moved = l.clone();
    transform_line(&mut moved, [1.0, 0.0, 0.0, 1.0, 5.0, -5.0]);
    let p = |l: &lines::Line| l.points.as_ref().unwrap().v.v2()[0];
    assert_eq!((p(&moved).x, p(&moved).y, p(&moved).width), (15.0, 15.0, 8));
    assert_eq!(moved.thickness_scale, Some(2.0));
    transform_line(&mut l, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
    assert_eq!((p(&l).x, p(&l).y, p(&l).width, p(&l).direction), (20.0, 40.0, 16, 9));
    assert_eq!(l.thickness_scale, Some(4.0));
}

#[test]
fn the_stack_reports_availability_for_scene_edits() {
    let mut s = PageScene::load(&fixture("Color_and_tool_v3.14.4.rm"), &ME).unwrap();
    let (layer, ids) = strokes(&s);
    let mut stack: Stack<PageScene> = Stack::new();
    let gone = s.delete(layer, ids[0]).unwrap();
    let mut a = SwapItems::new("delete", vec![Swap { parent: layer, deleted: vec![gone], inserted: vec![] }]);
    assert_eq!(a.name(), "delete");
    a.first = true;
    stack.push(Box::new(a), &mut s);
    assert_eq!(stack.take_changed(), Some((true, false)));
    stack.undo(&mut s);
    assert_eq!(stack.take_changed(), Some((false, true)));
}

/// A blank page with three pen lines in its layer, appended by us.
fn three_lines() -> (PageScene, Id, Vec<Id>) {
    let mut s = PageScene::load(&crate::pageedit::blank_page_layout(&ME, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1), &ME).unwrap();
    let layer = s.current_layer().unwrap();
    let mk = |x: f32, src: Option<Id>| Node {
        id: Id::default(),
        left: Id::default(),
        right: Id::default(),
        deleted: 0,
        value: Some(Sub {
            v: ItemValue::Line(lines::Line {
                tool: Some(15),
                color: Some(0),
                thickness_scale: Some(2.0),
                starting_length: Some(0.0),
                points: Some(Sub {
                    v: lines::Points::V2(vec![
                        lines::Point { x, y: 100.0, speed: 0, width: 8, direction: 0, pressure: 100 },
                        lines::Point { x: x + 10.0, y: 110.0, speed: 0, width: 8, direction: 0, pressure: 100 },
                    ]),
                    extra: vec![],
                }),
                last_change_id: Some(Id { author: 0, counter: 1 }),
                move_id: None,
                argb: None,
                source_id: src,
            }),
            extra: vec![],
        }),
        extra: vec![],
        tag: lines::tag::LINE_ITEM,
        version: 2,
        min_version: 2,
    };
    let src = Some(Id { author: 0, counter: 5 });
    let ids = vec![s.append(layer, mk(0.0, src)), s.append(layer, mk(100.0, src)), s.append(layer, mk(500.0, None))];
    (s, layer, ids)
}

#[test]
fn a_rect_selects_lines_with_a_point_inside_and_shift_toggles() {
    let (s, layer, ids) = three_lines();
    assert_eq!(layer, Id { author: 0, counter: 11 }, "Layer 1's node");
    let sel = s.select_area(layer, (-5, 90, 120, 30), false, &[]);
    assert_eq!(sel, [Selected { parent: layer, ids: vec![ids[0], ids[1]] }]);
    // Only the end point (110, 110) of the second line is inside: still selected.
    let sel2 = s.select_area(layer, (105, 105, 10, 10), false, &[]);
    assert_eq!(sel2[0].ids, [ids[1]]);
    // Toggle: hits flip, the rest stay.
    let t = s.select_area(layer, (95, 95, 20, 20), true, &sel);
    assert_eq!(t[0].ids, [ids[0]]);
    let t = s.select_area(layer, (495, 95, 20, 20), true, &sel);
    assert_eq!(t[0].ids, [ids[0], ids[1], ids[2]]);
    // The box includes half the pen width: tool 15 factor 2, thickness 2, so 0.5 * (4 + 2).
    let b = s.bounds(&sel).unwrap();
    assert_eq!(b, (-3.0, 97.0, 116.0, 16.0));
}

#[test]
fn a_commit_deletes_the_originals_and_adds_each_copy_twice() {
    let (mut s, layer, ids) = three_lines();
    let sel = vec![Selected { parent: layer, ids: vec![ids[0], ids[1]] }];
    let clock = s.clock;
    let (action, now) = s.commit_transform(&sel, [1.0, 0.0, 0.0, 1.0, 10.0, 0.0]).unwrap();
    // One shared source ID: 1 tick, 2 untransformed copies, 1 tick, 2 final copies.
    assert_eq!(s.clock, clock + 6);
    assert_eq!(now[0].ids, [Id { author: 1, counter: clock + 5 }, Id { author: 1, counter: clock + 6 }]);
    let live: Vec<Id> = s.live(layer).map(|n| n.id).collect();
    assert_eq!(live, [ids[2], now[0].ids[0], now[0].ids[1]]);
    let seq = &s.seqs[&layer];
    let runs: Vec<(u64, u32)> = seq.iter().filter(|n| !n.live()).map(|n| (n.id.counter, n.deleted)).collect();
    assert_eq!(runs, [(ids[0].counter, 2), (clock + 2, 2)], "the originals and the untransformed copies, each joined");
    let fin = s.item(layer, now[0].ids[0]).unwrap();
    let l = match &fin.value.as_ref().unwrap().v {
        ItemValue::Line(l) => l.clone(),
        _ => unreachable!(),
    };
    assert_eq!(l.move_id, Some(ids[0]));
    assert_eq!(l.source_id, Some(Id { author: 1, counter: clock + 4 }));
    assert_eq!(l.points.unwrap().v.v2()[0].x, 10.0);
    assert_eq!(fin.left, Id { author: 1, counter: clock + 3 }, "after the copies' tombstone run");
    // Undo puts the originals back (new IDs) and deletes the copies; redo the reverse.
    let mut stack: Stack<PageScene> = Stack::new();
    stack.push(Box::new(action), &mut s);
    stack.undo(&mut s);
    let xs: Vec<f32> = s.live(layer).filter_map(|n| match &n.value.as_ref()?.v {
        ItemValue::Line(l) => Some(l.points.as_ref()?.v.v2()[0].x),
        _ => None,
    }).collect();
    assert_eq!(xs, [0.0, 100.0, 500.0]);
    stack.redo(&mut s);
    assert_eq!(s.live(layer).count(), 3);
    assert!(s.live(layer).any(|n| matches!(&n.value.as_ref().unwrap().v, ItemValue::Line(l) if l.points.as_ref().unwrap().v.v2()[0].x == 110.0)));
}

#[test]
fn paste_centres_the_items_and_selects_them() {
    let (mut s, layer, ids) = three_lines();
    let clip = s.clone_selected(&[Selected { parent: layer, ids: vec![ids[0]] }], 2.0);
    let l = match &clip[0].value.as_ref().unwrap().v {
        ItemValue::Line(l) => l.clone(),
        _ => unreachable!(),
    };
    assert_eq!(l.move_id, None);
    assert_eq!(l.points.as_ref().unwrap().v.v2()[1].x, 20.0, "scaled by defaultScale");
    let clock = s.clock;
    let (action, sel) = s.paste(layer, &clip, 0.5, (300.0, 300.0)).unwrap();
    assert_eq!(s.clock, clock + 2, "one source ID, one item");
    let r = s.bounds(&sel).unwrap();
    assert!(((r.0 + r.2 / 2.0) - 300.0).abs() < 1e-3 && ((r.1 + r.3 / 2.0) - 300.0).abs() < 1e-3);
    assert_eq!(action.entries[0].deleted.len(), 0);
    let mut stack: Stack<PageScene> = Stack::new();
    stack.push(Box::new(action), &mut s);
    stack.undo(&mut s);
    assert_eq!(s.live(layer).count(), 3);
}

#[test]
fn paste_pos_keeps_the_box_on_the_page() {
    let (s, layer, ids) = three_lines();
    let items: Vec<Node> = ids.iter().map(|i| s.item(layer, *i).unwrap().clone()).collect();
    let r = items_rect(&items).unwrap();
    let bounds = (-702.0, 0.0, 1404.0, 1872.0);
    assert_eq!(paste_pos(&items, bounds, (0.0, 500.0), false), (0.0, 500.0));
    let p = paste_pos(&items, bounds, (-700.0, 5.0), false);
    assert!((p.0 - r.2 / 2.0 - -702.0).abs() < 1e-9 && (p.1 - r.3 / 2.0).abs() < 1e-9);
    // No bottom clamp.
    assert_eq!(paste_pos(&items, bounds, (0.0, 5000.0), false).1, 5000.0);
}

/// The writer text mode now uses (PageScene::write with the lent editor) gives the bytes
/// textedit's own page writer gives for the same edits: RootText placement, PageStats and the
/// author table (the tablet stays 1, we join after it).
#[test]
fn text_edits_write_the_same_through_the_scene() {
    let tablet_page = fixture("Bold_Heading_Bullet_Normal.rm");
    for (bytes, held) in [(crate::pageedit::blank_page(&[5; 16], "Layer 1"), false), (tablet_page, false)] {
        let edit = |ed: &mut crate::textedit::Editor| {
            ed.ensure_root();
            let n = ed.len();
            ed.insert(n, "\nHi there", (false, false)).unwrap();
            let n = ed.len();
            ed.toggle_char_style(n - 5, n, crate::textedit::CharStyle::Bold).unwrap();
            ed.toggle_char_style(n - 3, n - 1, crate::textedit::CharStyle::Bold).unwrap();
            let mut r = ed.remove(n - 2, n).unwrap();
            ed.undo(&mut r);
        };
        let mut ed = crate::textedit::Editor::open_page(Some(&bytes), held, &ME).unwrap();
        edit(&mut ed);
        let want = ed.write_page().unwrap();
        let mut s = PageScene::load_held(&bytes, &ME, held).unwrap();
        let mut t = s.lend_text().unwrap();
        assert_eq!(t.clock, ed_clock_before(&bytes, held), "one clock on open");
        edit(&mut t);
        s.return_text(t);
        assert_eq!(s.write(), want);
    }
}

fn ed_clock_before(bytes: &[u8], held: bool) -> Id {
    crate::textedit::Editor::open_page(Some(bytes), held, &ME).unwrap().clock
}
