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
    // The delete keeps the line's value object, so the run goes out as a line block with no
    // value (FUN_1408ce450, the writer's kind from the object).
    assert_eq!((tomb.tag, tomb.version), (lines::tag::LINE_ITEM, 2));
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
        image: None,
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
        image: None,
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
    for a in action {
        stack.push(a, &mut s);
    }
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
    let (action, sel) = s.paste(layer, &clip, 0.5, (300.0, 300.0), &mut |_| anyhow::bail!("no images")).unwrap();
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

/// A blank page with one picture placed on its layer at (100, 200).
fn placed_page(dir: &std::path::Path, w: u32, h: u32) -> (PageScene, Id, Id, Persisted) {
    let mut s = PageScene::load(&crate::pageedit::blank_page_layout(&ME, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1), &ME).unwrap();
    let layer = s.current_layer().unwrap();
    // Opaque on the left half, clear on the right.
    let rgba = (0..w * h).flat_map(|i| [9, 9, 9, if i % w < w / 2 { 255 } else { 0 }]).collect();
    let pic = Picture { w, h, rgba, alpha: true };
    let p = place::persist(dir, "doc", "pg", &pic).unwrap();
    let clock = s.clock;
    let (_, sel) = s.place_image(layer, &p, (100.0, 200.0)).unwrap();
    assert_eq!(s.clock, clock + 4, "table entry, field 2, key, insert");
    (s, layer, sel[0].ids[0], p)
}

fn tmpdir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rmclient-sceneedit-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_placed_image_is_written_as_the_app_writes_it() {
    let dir = tmpdir("place");
    let (s, layer, id, p) = placed_page(&dir, 40, 20);
    let n = s.item(layer, id).unwrap();
    assert_eq!((n.tag, n.version, n.min_version), (lines::tag::IMAGE_ITEM, 2, 2));
    let img = n.image.as_ref().unwrap();
    let c = s.clock;
    assert_eq!((img.change.counter, img.key_ts.counter, id.counter), (c - 2, c - 1, c));
    assert_eq!(img.key, p.key);
    // Read back from the written page: the table entry and the item's vertices, centred.
    let f = File::read(&s.write()).unwrap();
    let table = f.blocks.iter().find(|b| b.tag == lines::tag::SCENE_IMAGES_TABLE).unwrap();
    assert_eq!((table.version, table.min_version), (3, 3));
    let BlockBody::Raw(t) = &table.body else { panic!() };
    assert_eq!(lines::images_table(t).unwrap(), vec![(p.key, p.name.clone())]);
    let (_, it) = f.items().find(|(_, i)| i.id == Some(id)).unwrap();
    let Some(ItemValue::Raw { kind: 7, bytes }) = it.value.as_ref().map(|v| &v.v) else { panic!() };
    let v = lines::ImageValue::read(bytes).unwrap();
    assert_eq!(v.verts, vec![[80.0, 190.0, 0.0, 0.0], [120.0, 190.0, 1.0, 0.0], [120.0, 210.0, 1.0, 1.0], [80.0, 210.0, 0.0, 1.0]]);
    assert_eq!(lines::image_ids(bytes).unwrap().2, None, "no move ID");
    // The app's store writer takes it unchanged.
    assert!(crate::lines::store::store_bytes(&s.write()).is_ok());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn images_are_selected_by_area_and_by_point() {
    let dir = tmpdir("select");
    let (s, layer, id, _) = placed_page(&dir, 40, 20);
    let one = vec![Selected { parent: layer, ids: vec![id] }];
    // The box (80, 190, 40, 20) meets a rect touching its last column.
    assert_eq!(s.select_area(layer, (119, 0, 10, 500), false, &[]), one);
    assert!(s.select_area(layer, (120, 0, 10, 500), false, &[]).is_empty());
    assert_eq!(s.bounds(&one), Some((80.0, 190.0, 40.0, 20.0)));
    assert!(!s.contains_stroke(&one));
    assert_eq!(s.rects_to_be_selected(layer, &one, None, place::IDENTITY), vec![(80, 190, 40, 20)]);
    assert_eq!(s.rects_to_be_selected(layer, &one, None, [1.0, 0.0, 0.0, 1.0, 10.0, 0.0]), vec![(90, 190, 40, 20)]);
    assert_eq!(s.rects_to_be_selected(layer, &[], Some((0, 0, 500, 500)), place::IDENTITY), vec![(80, 190, 40, 20)]);
    // The opaque half selects; the clear half and outside do not.
    let none = |_: &[u8; 16]| None;
    assert_eq!(s.select_image_at_point(layer, (85.0, 200.0), none), Some(one[0].clone()));
    assert_eq!(s.select_image_at_point(layer, (115.0, 200.0), none), None);
    assert_eq!(s.select_image_at_point(layer, (130.0, 200.0), none), None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_moved_image_keeps_its_key_and_gets_a_move_id() {
    let dir = tmpdir("move");
    let (mut s, layer, id, p) = placed_page(&dir, 40, 20);
    let before = s.item(layer, id).unwrap().image.clone().unwrap();
    let rot = [0.0, 1.0, -1.0, 0.0, 0.0, 0.0];
    let m = crate::images::place::mul(&crate::images::place::mul(&[1.0, 0.0, 0.0, 1.0, -100.0, -200.0], &rot), &[1.0, 0.0, 0.0, 1.0, 100.0, 200.0]);
    let (action, sel) = s.commit_transform(&[Selected { parent: layer, ids: vec![id] }], m).unwrap();
    let n = s.item(layer, sel[0].ids[0]).unwrap();
    let img = n.image.as_ref().unwrap();
    assert_eq!((img.key, img.key_ts, img.change), (p.key, before.key_ts, before.change));
    assert_eq!(img.move_id, Some(id));
    assert_eq!(s.bounds(&sel).map(|r| (r.0.round(), r.1.round(), r.2.round(), r.3.round())), Some((90.0, 180.0, 20.0, 40.0)));
    let f = File::read(&s.write()).unwrap();
    let (_, it) = f.items().find(|(_, i)| i.id == Some(sel[0].ids[0])).unwrap();
    let Some(ItemValue::Raw { bytes, .. }) = it.value.as_ref().map(|v| &v.v) else { panic!() };
    assert_eq!(lines::image_ids(bytes).unwrap().2, Some(id), "field 5");
    // Undo brings the original back with its key.
    let mut stack: Stack<PageScene> = Stack::new();
    for a in action {
        stack.push(a, &mut s);
    }
    stack.undo(&mut s);
    let back: Vec<&Node> = s.live(layer).filter(|n| n.image.is_some()).collect();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].image.as_ref().unwrap().key, p.key);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_pasted_image_is_stored_again_under_a_new_key() {
    let dir = tmpdir("paste");
    let (mut s, layer, id, p) = placed_page(&dir, 40, 20);
    let mut clip = s.clone_selected(&[Selected { parent: layer, ids: vec![id] }], 2.0);
    assert_eq!(clip[0].image.as_ref().unwrap().move_id, None);
    // Without its picture the item is dropped.
    clip[0].image.as_mut().unwrap().pic = None;
    assert!(s.paste(layer, &clip, 1.0, (0.0, 0.0), &mut |_| anyhow::bail!("unused")).is_none());
    fill_pictures(&mut clip, |_| Some(Arc::new(p.pic.clone())));
    let clock = s.clock;
    let mut stored = Vec::new();
    let (_, sel) = s
        .paste(layer, &clip, 0.5, (300.0, 400.0), &mut |pic| {
            let q = place::persist(&dir, "doc", "pg", pic)?;
            stored.push(q.name.clone());
            Ok(q)
        })
        .unwrap();
    assert_eq!(s.clock, clock + 2, "table entry, insert");
    let img = s.item(layer, sel[0].ids[0]).unwrap().image.clone().unwrap();
    assert_ne!(img.key, p.key);
    assert_eq!(s.bounds(&sel), Some((280.0, 390.0, 40.0, 20.0)), "scaled 2 then 0.5, centred");
    let table = lines::images_table(s.images_table().unwrap()).unwrap();
    assert_eq!(table.len(), 2);
    assert_eq!(table[1], (img.key, stored[0].clone()));
    assert!(dir.join("doc/pg").join(&stored[0]).is_file());
    std::fs::remove_dir_all(&dir).ok();
}

/// FUN_1408aa520 on a loaded scene: the same size (the constructor's, or a stamped one) changes
/// nothing; another size goes into lwwPaperSizeF with the next tick, and the page reads it.
#[test]
fn a_paper_size_stamps_a_loaded_scene_once() {
    let blank = crate::pageedit::blank_page_layout(&ME, "Layer 1", crate::pageedit::DEFAULT_PAPER, 1);
    let mut s = PageScene::load(&blank, &ME).unwrap();
    assert!(!s.set_paper_size(crate::pageedit::DEFAULT_PAPER));
    assert_eq!(s.write(), blank);
    assert!(s.set_paper_size((954.0, 1696.0)));
    let f = File::read(&s.write()).unwrap();
    let info = f.blocks.iter().find_map(|b| if let BlockBody::SceneInfo(i) = &b.body { Some(i.clone()) } else { None }).unwrap();
    assert_eq!(crate::scene::info_paper(&info), Some((954.0, 1696.0)));
    assert_eq!(info.lww_paper_size_f.unwrap().timestamp, Some(Id { author: 1, counter: 14 }));
    assert!(!s.set_paper_size((954.0, 1696.0)), "already that size");
    let fixture = fixture("Color_and_tool_v3.14.4.rm");
    let mut s = PageScene::load(&fixture, &ME).unwrap();
    let clock = s.clock;
    assert!(!s.set_paper_size((1620.0, 2160.0)), "the page's own lwwPaperSizeF");
    assert!(s.set_paper_size(crate::pageedit::DEFAULT_PAPER));
    assert_eq!(s.clock, clock + 1);
}

#[test]
fn deleted_runs_keep_their_block_type_and_split_tails_are_tombstones() {
    // Tablet 3.15: 1:239 (0x05, deleted) and 1:240 (0x08) join on load, and 1:241 splits the
    // run after 1:239. The second half has no value object and goes out as 0x08; the deleted
    // lines stay 0x05. Every item's tag and version comes back as the tablet wrote it.
    let bytes = fixture("More_color_highlight_shader_v3.15.4.2.rm");
    let s = PageScene::load(&bytes, &ME).unwrap();
    let tags = |f: &File| {
        let mut v: Vec<(Option<Id>, u8, u8, Option<u32>)> = f.items().map(|(b, i)| (i.id, b.tag, b.version, i.deleted_length)).collect();
        v.sort();
        v
    };
    let before = File::read(&bytes).unwrap();
    let after = File::read(&s.write()).unwrap();
    assert_eq!(tags(&after), tags(&before));
    let t240 = tags(&after).into_iter().find(|t| t.0 == Some(Id { author: 1, counter: 240 })).unwrap();
    assert_eq!(t240.1, lines::tag::TOMBSTONE_ITEM);
}

#[test]
fn a_reinsert_that_splits_a_deleted_run_leaves_a_tombstone_tail() {
    let bytes = fixture("Color_and_tool_v3.14.4.rm");
    let mut s = PageScene::load(&bytes, &ME).unwrap();
    let (layer, ids) = strokes(&s);
    let (a, b) = (ids[0], ids[1]);
    let ga = s.delete(layer, a).unwrap();
    s.delete(layer, b).unwrap();
    let run = s.seqs[&layer].iter().find(|n| n.holds(a)).unwrap().clone();
    if run.last() == a {
        return; // not joined on this page
    }
    s.reinsert(layer, &mut [ga]);
    let seq = &s.seqs[&layer];
    let tail = seq.iter().find(|n| n.id == Id { author: a.author, counter: a.counter + 1 }).unwrap();
    assert!(!tail.live());
    let blk = tail.to_block(layer);
    assert_eq!((blk.tag, blk.version, blk.min_version), (lines::tag::TOMBSTONE_ITEM, 1, 1));
    let head = seq.iter().find(|n| n.id == run.id).unwrap().to_block(layer);
    assert_eq!(head.tag, run.tag);
}

/// Group offsets (anchors.md): the edit's scene matches what scene.rs draws, a rect in scene
/// units selects the ink where it is drawn, the box is in scene units, and a commit's edit is
/// taken into the node's frame. Needs the app's fonts for the text layout.
#[test]
fn anchored_groups_select_and_commit_where_they_are_drawn() {
    let bytes = fixture("Normal_A_stroke_2_layers_v3.3.2.rm");
    let mut s = PageScene::load(&bytes, &ME).unwrap();
    if crate::text::fonts().is_none() {
        assert!(s.offsets().is_empty(), "no layout, no offsets");
        return;
    }
    let drawn = crate::scene::Scene::from_file(&File::read(&bytes).unwrap());
    let offs = s.offsets();
    assert!(!offs.is_empty());
    // A node holding a line, anchored somewhere off the origin.
    let (node, g) = offs.iter().map(|(n, g)| (*n, *g)).find(|(n, g)| g.0.abs() > 1.0 && s.live(*n).any(|x| line_of(x).is_some())).expect("an anchored node with ink");
    let mut seen = None;
    drawn.walk(&mut |v, o| {
        if let ItemValue::Line(_) = v {
            seen.get_or_insert(o);
        }
    });
    assert!(seen.is_some());
    let line = s.live(node).find(|x| line_of(x).is_some()).unwrap().clone();
    let r = item_rect(&line).unwrap();
    let layer = *s.layers().iter().find(|l| s.layer_nodes(**l).contains(&node)).unwrap();
    // The rect around the line where it is drawn (scene units) selects it ...
    let at = |x: f64, y: f64| (place::q_round(x) - 2, place::q_round(y) - 2, place::q_round(r.2) + 4, place::q_round(r.3) + 4);
    let sel = s.select_area(layer, at(r.0 + g.0, r.1 + g.1), false, &[]);
    assert!(sel.iter().any(|x| x.parent == node && x.ids.contains(&line.id)), "{sel:?}");
    // ... and the box is in scene units.
    let one = vec![Selected { parent: node, ids: vec![line.id] }];
    let b = s.bounds(&one).unwrap();
    assert!((b.0 - (r.0 + g.0)).abs() < 1e-9 && (b.1 - (r.1 + g.1)).abs() < 1e-9, "{b:?} {r:?} {g:?}");
    // A scale by 2 about the scene origin, in the node's frame; the copy is then re-anchored
    // (FUN_140975b10) and must be drawn where the edit put it.
    let tree_before = s.rest.len();
    let clock = s.clock;
    let (steps, now) = s.commit_transform(&one, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]).unwrap();
    assert!(steps.len() > 2, "the commit, the node's delete and the anchoring");
    assert!(s.item(node, line.id).is_none() && s.live(node).all(|x| x.id.counter <= clock), "the copy left its node");
    let to = now[0].parent;
    let id = now[0].ids[0];
    let fin = item_rect(s.item(to, id).unwrap()).unwrap();
    let go = s.offset(to);
    let cx = |r: RectF| (r.0 + r.2 * 0.5, r.1 + r.3 * 0.5);
    let (a, c) = (cx(r), cx(fin));
    let want = (2.0 * (a.0 + g.0), 2.0 * (a.1 + g.1));
    assert!((c.0 + go.0 - want.0).abs() < 0.5 && (c.1 + go.1 - want.1).abs() < 0.5, "{c:?} + {go:?} vs {want:?}");
    // One undo step puts the page back as it was drawn; redo brings the copy back.
    let mut stack: Stack<PageScene> = Stack::new();
    let mark = stack.mark();
    for a in steps {
        stack.push(a, &mut s);
    }
    stack.fold(mark);
    stack.undo(&mut s);
    // The group made for the copy is detached again (deleteNode: a move to 0:0).
    assert!(s.rest.len() > tree_before);
    if to.counter > clock {
        assert_eq!(s.parents_now().get(&to), Some(&Id::default()));
    }
    let back: Vec<RectF> = s.live(node).filter(|x| line_of(x).is_some()).filter_map(item_rect).collect();
    assert!(back.iter().any(|b| (b.0 - r.0).abs() < 1e-3 && (b.1 - r.1).abs() < 1e-3), "{back:?}");
    assert!(stack.redo(&mut s));
    let drawn: Vec<(f64, f64)> = s.offsets().iter().flat_map(|(n, o)| s.live(*n).filter(|x| line_of(x).is_some()).filter_map(item_rect).map(|b| (cx(b).0 + o.0, cx(b).1 + o.1)).collect::<Vec<_>>()).collect();
    assert!(drawn.iter().any(|d| (d.0 - want.0).abs() < 0.5 && (d.1 - want.1).abs() < 0.5), "{drawn:?}");
}

/// A rotation about the selection's centre in scene units: the drag preview of a line in an
/// anchored group turns it in place, where the commit puts it (Steven saw the preview swing
/// wide while the commit landed elsewhere).
#[test]
fn an_anchored_lines_preview_rotates_where_the_commit_puts_it() {
    let bytes = fixture("Normal_A_stroke_2_layers_v3.3.2.rm");
    let s0 = PageScene::load(&bytes, &ME).unwrap();
    if crate::text::fonts().is_none() {
        return;
    }
    let offs = s0.offsets();
    let (node, g) = offs.iter().map(|(n, g)| (*n, *g)).find(|(n, g)| g.0.abs() > 1.0 && s0.live(*n).any(|x| line_of(x).is_some())).expect("an anchored node with ink");
    let line = s0.live(node).find(|x| line_of(x).is_some()).unwrap().clone();
    let one = vec![Selected { parent: node, ids: vec![line.id] }];
    let b = s0.bounds(&one).unwrap();
    let c = (b.0 + b.2 / 2.0, b.1 + b.3 / 2.0);
    let (sn, co) = 30f64.to_radians().sin_cos();
    // About c: translate(-c), rotate, translate(c), as selection.rs about().
    let m = [co, sn, -sn, co, c.0 - c.0 * co + c.1 * sn, c.1 - c.0 * sn - c.1 * co];
    let cx = |r: RectF| (r.0 + r.2 * 0.5, r.1 + r.3 * 0.5);
    let mut p = PageScene::load(&bytes, &ME).unwrap();
    p.preview_transform(&one, m);
    let pv = cx(item_rect(p.item(node, line.id).unwrap()).unwrap());
    let pv = (pv.0 + g.0, pv.1 + g.1);
    let mut k = PageScene::load(&bytes, &ME).unwrap();
    let (_, now) = k.commit_transform(&one, m).unwrap();
    let (to, id) = (now[0].parent, now[0].ids[0]);
    let fin = cx(item_rect(k.item(to, id).unwrap()).unwrap());
    let go = k.offset(to);
    let fin = (fin.0 + go.0, fin.1 + go.1);
    assert!((fin.0 - pv.0).abs() < 0.5 && (fin.1 - pv.1).abs() < 0.5, "commit {fin:?} vs preview {pv:?}");
}

/// The selection conversion's paste on an empty text with ink below (ui/document.rs
/// paste_conversion): the strokes' delete, the placeholder lines written out with the ink's
/// initial anchoring (FUN_14094be00, each push its own entry as in the app) and the paste
/// merged onto the top entry, then all of it folded into one entry (the UX-FIX). The fold
/// changes only the grouping: the page written after the paste, after undoing everything and
/// after redoing everything is the same with one press as with the app's presses in a row.
/// Needs the app's fonts (the anchoring needs a layout).
#[test]
fn a_folded_conversion_paste_writes_what_the_presses_in_a_row_write() {
    if crate::text::paragraph_pitch().is_none() {
        eprintln!("skipped: no app fonts");
        return;
    }
    let run = |fold: bool| {
        let mut s = PageScene::load(&fixture("Color_and_tool_v3.14.4.rm"), &ME).unwrap();
        let before = s.write();
        let (layer, ids) = strokes(&s);
        let mut stack: Stack<PageScene> = Stack::new();
        let del = s.delete_selected(&[Selected { parent: layer, ids: ids[..ids.len() / 2].to_vec() }]).unwrap();
        stack.push(Box::new(del), &mut s);
        let mark = stack.mark() - 1;
        s.with_text(|t| {
            t.ensure_root();
            t.placeholder = 3;
        });
        for e in s.before_text_edit(0) {
            let m = stack.mark();
            for a in e {
                stack.push(a, &mut s);
            }
            stack.fold(m);
        }
        let (acts, _) = s.with_text(|t| t.paste(3, 0, &[(crate::textedit::ParagraphStyle::PARAGRAPH, "Buy milk".to_string())])).unwrap();
        stack.push_and_merge(Box::new(TextEdit::new(crate::textedit::Action::Group(acts))), &mut s);
        if fold {
            stack.fold(mark);
        }
        let done = s.write();
        assert_eq!(s.with_text(|t| String::from_utf16_lossy(&t.units())).unwrap(), "\n\n\nBuy milk");
        let mut presses = 0;
        while stack.undo(&mut s) {
            presses += 1;
        }
        let undone = s.write();
        assert_eq!(strokes(&s).1.len(), ids.len(), "the strokes back (undo reinserts them under new IDs)");
        assert_eq!(s.with_text(|t| t.len()).unwrap(), 0);
        while stack.redo(&mut s) {}
        (before, done, undone, s.write(), presses)
    };
    let (before, done, undone, redone, presses) = run(true);
    let app = run(false);
    assert_eq!(presses, 1, "one Undo");
    assert!(app.4 >= 3, "the app's presses: {}", app.4);
    assert_eq!(before, app.0);
    assert!(done == app.1, "the paste's bytes are the app's");
    assert!(undone == app.2, "one Undo writes what the app's Undos in a row write");
    assert!(redone == app.3, "one Redo writes what the app's Redos in a row write");
}
