//! The app's writer against the traced layout (docs/app/lines-format.md, Writing a page).

use super::*;
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm").join(name)).unwrap()
}

/// (tag, version, minVersion, payload) of every block.
fn blocks(b: &[u8]) -> Vec<(u8, u8, u8, Vec<u8>)> {
    let mut p = 43;
    let mut v = Vec::new();
    while p < b.len() {
        let n = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
        let e = b[p + 4] as usize;
        v.push((b[p + 7], b[p + 6], b[p + 5], b[p + 8 + e..p + 8 + e + n].to_vec()));
        p += 8 + e + n;
    }
    assert_eq!(p, b.len());
    v
}

fn loads(b: &[u8]) -> u32 {
    File::read(b)
        .unwrap()
        .blocks
        .iter()
        .find_map(|x| match &x.body {
            BlockBody::PageStats(p) => p.fields[0],
            _ => None,
        })
        .unwrap()
}

/// `b` with the first PageStats loads set to `n` (the only field a store changes on a page the
/// app wrote).
fn with_loads(b: &[u8], n: u32) -> Vec<u8> {
    let mut f = File::read(b).unwrap();
    for x in &mut f.blocks {
        if let BlockBody::PageStats(p) = &mut x.body {
            p.fields[0] = Some(n);
            break;
        }
    }
    f.write()
}

/// What the scene draws, in paint order, with points as the app holds them.
fn drawn(b: &[u8]) -> Vec<String> {
    let mut v = Vec::new();
    crate::scene::Scene::from_file(&File::read(b).unwrap()).walk(&mut |x, off| {
        v.push(match x {
            ItemValue::Line(l) => format!("{:?} {:?} {:?} {:?} {:?}", l.tool, l.color, l.thickness_scale, l.points.as_ref().map(|p| p.v.v2()), off),
            // A glyph read without field 10 holds the constructor's ARGB, which the writer
            // always writes. Inferred 0xff000000: every SceneGlyphRangeItem constructor call
            // that takes no ARGB passes it (the default argument; G:972612, 972712, 973015,
            // 973774), though the reader's own construction was not found.
            ItemValue::Glyph(g) => format!("{:?} {off:?}", Glyph { argb: g.argb.or(Some(0xff000000)), ..g.clone() }),
            other => format!("{other:?} {off:?}"),
        })
    });
    v
}

fn fixtures() -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm");
    let mut v: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "rm"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()))
        .collect();
    v.sort();
    v
}

/// The order FUN_140a094e0 emits: the four header blocks, the images table, moves, RootText,
/// nodes, then items. Every rmscene fixture stored this way reads back, and storing what was
/// stored only adds one load: the writer is a fixed point of its own output.
#[test]
fn every_fixture_stores_in_the_app_order_and_is_a_fixed_point() {
    for (name, b) in fixtures() {
        let out = write(&File::read(&b).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let tags: Vec<u8> = blocks(&out).iter().map(|x| x.0).collect();
        assert_eq!(tags[..4], [0x09, 0x00, 0x0a, 0x0d], "{name}");
        let rank = |t: u8| match t {
            0x09 | 0x00 | 0x0a | 0x0d => 0,
            0x0e => 1,
            0x01 => 2,
            0x07 => 3,
            0x02 => 4,
            0x03 | 0x04 | 0x05 | 0x08 | 0x0f => 5,
            _ => 6,
        };
        assert!(tags.windows(2).all(|w| rank(w[0]) <= rank(w[1])), "{name}: {tags:x?}");
        assert_eq!(loads(&out), loads(&b) + 1, "{name}");
        let again = write(&File::read(&out).unwrap()).unwrap();
        assert_eq!(again, with_loads(&out, loads(&out) + 1), "{name}");
        // The same strokes, text and layers as the scene the file read into.
        assert_eq!(drawn(&b), drawn(&out), "{name}");
    }
}

/// Pages the tablet wrote (rmscene's fixtures from tablet OS 3.14.4 and 3.15.4.2) come back
/// block for block but for loads and SceneInfo: those writers put SceneInfo fields 1 to 5
/// only, and 3.29's writes all nine, the stored ones first (observed in the files; that the
/// older writer is otherwise the same is inferred from every other block matching).
#[test]
fn a_page_the_tablet_wrote_comes_back_with_one_more_load() {
    for name in ["More_color_highlight_shader_v3.15.4.2.rm", "Color_and_tool_v3.14.4.rm"] {
        let b = fixture(name);
        let out = write(&File::read(&b).unwrap()).unwrap();
        let want = with_loads(&b, loads(&b) + 1);
        let (g, w) = (blocks(&out), blocks(&want));
        assert_eq!(g.len(), w.len(), "{name}");
        for (i, (x, y)) in g.iter().zip(&w).enumerate() {
            if x.0 == 0x0d {
                assert_eq!((x.0, x.1, x.2), (y.0, y.1, y.2), "{name}");
                assert!(x.3.starts_with(&y.3) && x.3.len() > y.3.len(), "{name}: SceneInfo");
                assert_eq!(x.3[y.3.len()], 0x6c, "{name}: field 6 follows");
            } else {
                assert_eq!(hex::encode(&x.3), hex::encode(&y.3), "{name}: block {i} (tag {:#x})", x.0);
                assert_eq!((x.0, x.1, x.2), (y.0, y.1, y.2), "{name}: block {i}");
            }
        }
    }
}

/// Block by block, in hex, so a failure names the block that differs.
fn same_blocks(got: &[u8], want: &[u8], name: &str) {
    let hx = |b: &[u8]| blocks(b).into_iter().map(|x| format!("{:02x} {},{} {}", x.0, x.1, x.2, hex::encode(&x.3))).collect::<Vec<_>>();
    let (g, w) = (hx(got), hx(want));
    for (i, (a, b)) in g.iter().zip(&w).enumerate() {
        assert_eq!(a, b, "{name}: block {i}");
    }
    assert_eq!(g.len(), w.len(), "{name}: block count");
    assert_eq!(got, want, "{name}");
}

/// The 3.29.1.0 page from Steven's tablet (gitignored; RM_SAMPLES points at another copy of
/// tests/data/samples). Skipped without it.
#[test]
fn the_tablet_3_29_page_comes_back_with_one_more_load() {
    let dir = std::env::var_os("RM_SAMPLES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/samples"));
    let Ok(f) = std::fs::File::open(dir.join("tablet-3.29.1.0/notebook.rmdoc")) else {
        eprintln!("skipped: no tablet-3.29.1.0 sample");
        return;
    };
    let mut z = zip::ZipArchive::new(f).unwrap();
    let name = z.file_names().find(|n| n.ends_with(".rm")).unwrap().to_string();
    let mut b = Vec::new();
    std::io::Read::read_to_end(&mut z.by_name(&name).unwrap(), &mut b).unwrap();
    let out = write(&File::read(&b).unwrap()).unwrap();
    same_blocks(&out, &with_loads(&b, loads(&b) + 1), "tablet-3.29.1.0");
}

/// Version 1 lines (tablet OS before 3.2): the reader converts the points and sets the item's
/// version to 2, keeping minVersion 1, so the store writes 14-byte points under version 2, min
/// 1, as rmscene's 3.2.2 fixture of the same notebook has them.
#[test]
fn version_1_points_are_stored_as_version_2() {
    let b = fixture("Normal_A_stroke_2_layers.rm");
    let src: Vec<_> = blocks(&b).into_iter().filter(|x| x.0 == 0x05).collect();
    assert!(src.iter().all(|x| (x.1, x.2) == (1, 1)));
    let out = write(&File::read(&b).unwrap()).unwrap();
    let lines: Vec<_> = blocks(&out).into_iter().filter(|x| x.0 == 0x05).collect();
    assert_eq!(lines.len(), src.len());
    assert!(lines.iter().all(|x| (x.1, x.2) == (2, 1)));
    let f = File::read(&out).unwrap();
    let pts = |f: &File| -> Vec<Vec<Point>> {
        f.items()
            .filter_map(|(_, i)| match &i.value.as_ref()?.v {
                ItemValue::Line(l) => Some(l.points.as_ref()?.v.v2()),
                _ => None,
            })
            .collect()
    };
    assert!(f.items().all(|(_, i)| !matches!(&i.value, Some(Sub { v: ItemValue::Line(Line { points: Some(Sub { v: Points::V1(_), .. }), .. }), .. }))));
    let mut a = pts(&File::read(&b).unwrap());
    let mut c = pts(&f);
    a.sort_by(|x, y| x.len().cmp(&y.len()));
    c.sort_by(|x, y| x.len().cmp(&y.len()));
    assert_eq!(a, c);
}

/// PageStats: the first block with loads 0 is read, every later one counts as a merge; the
/// writer puts loads + 1 and all five fields.
#[test]
fn page_stats_count_loads_and_merges() {
    let mut f = File::read(&crate::pageedit::blank_scene_layout(&[1; 16], "Layer 1", (1404.0, 1872.0), 1)).unwrap();
    let at = f.blocks.iter().position(|b| b.tag == tag::PAGE_STATS).unwrap();
    if let BlockBody::PageStats(p) = &mut f.blocks[at].body {
        p.fields = [Some(4), Some(2), None, Some(7), None];
    }
    let extra = f.blocks[at].clone();
    f.blocks.insert(at + 1, extra.clone());
    f.blocks.push(extra);
    let out = write(&f).unwrap();
    let ps = blocks(&out).into_iter().find(|x| x.0 == 0x0a).unwrap();
    assert_eq!((ps.1, ps.2), (1, 0));
    assert_eq!(hex::encode(ps.3), "1405000000 2404000000 3400000000 4407000000 5400000000".replace(' ', ""));
}

/// Items go out node by node in ID order (counter, then author UUID), not in file or sequence
/// order; kept-raw blocks go last with their own headers.
#[test]
fn items_go_out_by_node_in_id_order_and_raw_blocks_last() {
    let b = fixture("test-crdt-ordering.rm");
    let out = write(&File::read(&b).unwrap()).unwrap();
    let f = File::read(&out).unwrap();
    let mut seen: Vec<(Option<Id>, (u64, [u8; 16]))> = Vec::new();
    let uuid = |a: u16| f.authors().find(|x| x.index == a).map_or([0; 16], |x| x.uuid);
    for (_, i) in f.items() {
        seen.push((i.parent, (i.id.unwrap().counter, uuid(i.id.unwrap().author))));
    }
    for w in seen.windows(2) {
        if w[0].0 == w[1].0 {
            assert!(w[0].1 < w[1].1, "{seen:?}");
        }
    }
    let mut g = File::read(&b).unwrap();
    g.blocks.insert(4, Block { tag: 0x0b, version: 1, min_version: 0, extra_header: vec![9], body: BlockBody::Raw(vec![1, 2, 3]) });
    let out = write(&g).unwrap();
    assert!(out.ends_with(&[3, 0, 0, 0, 1, 0, 1, 0x0b, 9, 1, 2, 3]));
}

fn glyph_page(text_len: usize) -> File {
    let mut f = File::read(&crate::pageedit::blank_scene_layout(&[1; 16], "Layer 1", (1404.0, 1872.0), 1)).unwrap();
    let g = Glyph {
        start: Some(0),
        length: Some(1),
        color: Some(3),
        text: Some(Sub { v: Str { encoding: 1, bytes: vec![b'x'; text_len] }, extra: vec![] }),
        rects: Some(Sub { v: Rects(vec![]), extra: vec![] }),
        start_anchor: None,
        end_anchor: None,
        end_inclusive: None,
        argb: Some(0xff000000),
    };
    let item = Item {
        parent: Some(Id { author: 0, counter: 11 }),
        id: Some(Id { author: 1, counter: 14 }),
        left: Some(Id::default()),
        right: Some(Id::default()),
        deleted_length: Some(0),
        value: Some(Sub { v: ItemValue::Glyph(g), extra: vec![] }),
        extra: vec![],
    };
    f.blocks.push(Block { tag: tag::GLYPH_ITEM, version: 1, min_version: 1, extra_header: vec![], body: BlockBody::Item(item) });
    f
}

/// A block payload past the 1 MiB buffer: the put that would cross the end (here the glyph's
/// text, one memcpy) is dropped and the rest lands, the block's length being what landed. With
/// no RootText nothing checks the error state, so the write succeeds. Byte for byte at a 64-byte
/// buffer.
#[test]
fn a_put_past_the_buffer_is_dropped_and_the_rest_lands() {
    let f = glyph_page(100);
    let out = write_with(&f, 64, ROOT_MAX).unwrap();
    let g = blocks(&out).into_iter().find(|x| x.0 == 0x03).unwrap();
    // Envelope 1-5, value tag and length, kind, 2, 3, 4, the text's tag, length, varint 100 and
    // encoding; the 100 bytes dropped; rects (empty) and ARGB (field 10, a two-byte tag) still land.
    let want = concat!(
        "1f000b", "2f010e", "3f0000", "4f0000", "5400000000",
        "6c23000000", "01", "2400000000", "3401000000", "4403000000",
        "5c02000000", "6401",
        "6c01000000", "00",
        "a401000000ff",
    );
    assert_eq!(hex::encode(&g.3), want);
    // The same page at the app's 1 MiB keeps the text.
    let out = write(&f).unwrap();
    let g = blocks(&out).into_iter().find(|x| x.0 == 0x03).unwrap();
    assert_eq!(g.3.len(), 57 + 100);
}

fn with_root_text(mut f: File, chars: usize) -> File {
    let rt = RootText {
        id: Some(Id { author: 0, counter: 0 }),
        text: Some(Text {
            items: Some(TextItems {
                items: vec![TextItem {
                    tag: 0x0c,
                    id: Some(Id { author: 1, counter: 16 }),
                    left: Some(Id::default()),
                    right: Some(Id::default()),
                    deleted_length: Some(0),
                    value: Some(TextValue { text: Str { encoding: 1, bytes: vec![b'a'; chars] }, format: None, extra: vec![] }),
                    extra: vec![],
                }],
                inner_extra: vec![],
                extra: vec![],
            }),
            formats: None,
            extra: vec![],
        }),
        pos: Some(Sub { v: [-468.0, 234.0], extra: vec![] }),
        width: Some(936.0),
        field5: None,
        extra: vec![],
    };
    f.blocks.push(Block { tag: tag::ROOT_TEXT, version: 1, min_version: 1, extra_header: vec![], body: BlockBody::RootText(rt) });
    f
}

/// RootText over the cap fails the whole write ("Failed to write root document in {} bytes
/// (maximum allowed {} bytes)"); at the cap it is written. Run at a 1000-byte cap: the rule is
/// the size comparison, and a 100 MiB page is not needed to show it.
#[test]
fn root_text_over_the_cap_refuses_the_page() {
    let blank = || File::read(&crate::pageedit::blank_scene_layout(&[1; 16], "Layer 1", (1404.0, 1872.0), 1)).unwrap();
    let mut m = Wr::default();
    let f = with_root_text(blank(), 900);
    let BlockBody::RootText(rt) = &f.blocks.last().unwrap().body else { unreachable!() };
    write_root_text(&mut m, rt);
    let size = m.v.len();
    assert_eq!(write_with(&f, BUFFER, size - 1), Err(Refused::RootTooLarge(size)));
    let out = write_with(&f, BUFFER, size).unwrap();
    assert!(blocks(&out).iter().any(|x| x.0 == 0x07 && x.3.len() == size));
}

/// RootText larger than the buffer gets a buffer of its own size, which clears an earlier error
/// state and stays for the blocks after it; an error state left by an earlier block with a
/// RootText that fits fails the write.
#[test]
fn root_text_resizes_the_buffer_and_checks_the_error_state() {
    let page = glyph_page(100);
    // The glyph item comes after RootText: a 300-byte root text grows the 64-byte buffer to its
    // size, so the glyph's 157 bytes land whole.
    let out = write_with(&with_root_text(page.clone(), 250), 64, ROOT_MAX).unwrap();
    let g = blocks(&out).into_iter().find(|x| x.0 == 0x03).unwrap();
    assert_eq!(g.3.len(), 157);
    // An overflow before RootText (SceneInfo, well over 100 bytes, does not fit) with a root
    // text that fits the buffer exactly: the write fails.
    let one = with_root_text(page.clone(), 1);
    let BlockBody::RootText(rt) = &one.blocks.last().unwrap().body else { unreachable!() };
    let mut m = Wr::default();
    write_root_text(&mut m, rt);
    let size = m.v.len();
    assert!(size < 100, "{size}");
    assert_eq!(write_with(&one, size, ROOT_MAX), Err(Refused::RootOverflow(size)));
    // The same overflow with no root text: written, nothing checks the state.
    assert!(write_with(&page, 64, ROOT_MAX).is_ok());
}

/// A deleted item keeps its block's type (the reader makes the object from the tag): a deleted
/// glyph goes out as tag 0x03 at its version with no value, and one read from a tombstone block
/// as tag 0x08, version 1, 1. A value of kind 4 or 5 fails the write ("Attempt to write an item
/// of unknown type").
#[test]
fn tombstones_and_valueless_items() {
    let mut f = glyph_page(1);
    let BlockBody::Item(i) = &mut f.blocks.last_mut().unwrap().body else { unreachable!() };
    i.deleted_length = Some(1);
    i.value = None;
    let envelope = "1f000b2f010e3f00004f00005401000000".to_string();
    let out = write(&f).unwrap();
    let t = blocks(&out).into_iter().find(|x| x.0 == 0x03).unwrap();
    assert_eq!((t.1, t.2, hex::encode(&t.3)), (1, 1, envelope.clone()));
    let last = f.blocks.last_mut().unwrap();
    (last.tag, last.version, last.min_version) = (tag::TOMBSTONE_ITEM, 2, 2);
    let out = write(&f).unwrap();
    let t = blocks(&out).into_iter().find(|x| x.0 == 0x08).unwrap();
    assert_eq!((t.1, t.2, hex::encode(&t.3)), (1, 1, envelope));
    let BlockBody::Item(i) = &mut f.blocks.last_mut().unwrap().body else { unreachable!() };
    i.deleted_length = Some(0);
    i.value = Some(Sub { v: ItemValue::Raw { kind: 4, bytes: vec![] }, extra: vec![] });
    assert_eq!(write(&f), Err(Refused::UnknownItem(4)));
}

/// The item values the writer emits for what a block left out (store.rs write_value and
/// write_item): the line reader's start values for a line value missing fields 6 and 8, the
/// glyph constructor's start and length, and for a live item with no field 6 at all its class's
/// constructor values (FUN_1409fdf20 for a line, FUN_1408af7b0 for a glyph, node 0:0 for a
/// group).
#[test]
fn left_out_fields_take_the_app_defaults() {
    let value = |out: &[u8], id: u64| {
        File::read(out).unwrap().items().find_map(|(_, i)| (i.id.map(|x| x.counter) == Some(id)).then(|| i.value.clone().map(|v| v.v))).unwrap()
    };
    let mut f = glyph_page(1);
    let BlockBody::Item(i) = &mut f.blocks.last_mut().unwrap().body else { unreachable!() };
    let Some(Sub { v: ItemValue::Glyph(g), .. }) = &mut i.value else { unreachable!() };
    (g.start, g.length) = (None, None);
    let Some(ItemValue::Glyph(g)) = value(&write(&f).unwrap(), 14) else { panic!() };
    assert_eq!((g.start, g.length), (Some(u32::MAX), Some(u32::MAX)));

    let line = Line {
        tool: Some(17),
        color: Some(9),
        thickness_scale: Some(2.0),
        starting_length: Some(0.0),
        points: None,
        last_change_id: None,
        move_id: None,
        argb: None,
        source_id: None,
    };
    let item = |id: u64, value: Option<ItemValue>| Item {
        parent: Some(Id { author: 0, counter: 11 }),
        id: Some(Id { author: 1, counter: id }),
        left: Some(Id::default()),
        right: Some(Id::default()),
        deleted_length: Some(0),
        value: value.map(|v| Sub { v, extra: vec![] }),
        extra: vec![],
    };
    let mut f = glyph_page(1);
    f.blocks.push(Block { tag: tag::LINE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: BlockBody::Item(item(15, Some(ItemValue::Line(line)))) });
    for (id, t) in [(16, tag::LINE_ITEM), (17, tag::GLYPH_ITEM), (18, tag::GROUP_ITEM)] {
        f.blocks.push(Block { tag: t, version: 0, min_version: 0, extra_header: vec![], body: BlockBody::Item(item(id, None)) });
    }
    let out = write(&f).unwrap();
    let Some(ItemValue::Line(l)) = value(&out, 15) else { panic!() };
    assert_eq!((l.last_change_id, l.argb), (Some(Id { author: 0, counter: 1 }), Some(0)));
    let Some(ItemValue::Line(l)) = value(&out, 16) else { panic!() };
    assert_eq!((l.tool, l.color, l.thickness_scale, l.starting_length, l.last_change_id, l.argb), (Some(9), Some(0), Some(1.0), Some(0.0), Some(Id::default()), None));
    let Some(ItemValue::Glyph(g)) = value(&out, 17) else { panic!() };
    assert_eq!((g.start, g.length, g.color, g.argb), (Some(u32::MAX), Some(u32::MAX), Some(0), Some(0xff000000)));
    assert_eq!(g.text.map(|t| t.v.bytes), Some(vec![]));
    assert_eq!(value(&out, 18), Some(ItemValue::Group(Group { node_id: Some(Id::default()) })));
    // Read again, the constructed line is a ClearPage (tool 9) line, which the reader deletes
    // (node_items); from then on storing changes only the loads.
    let again = write(&File::read(&out).unwrap()).unwrap();
    let f16 = File::read(&again).unwrap();
    let (b, i) = f16.items().find(|(_, i)| i.id.map(|x| x.counter) == Some(16)).unwrap();
    assert_eq!((b.tag, b.version, i.deleted_length, i.value.is_none()), (tag::LINE_ITEM, 2, Some(1), true));
    assert_eq!(write(&File::read(&again).unwrap()).unwrap(), with_loads(&again, 3));
}

/// A line item of layer 0:11 with `n` points of tool `tool`, ID 1:`id` after 1:`left`.
fn line_block(id: u64, left: u64, tool: u32, n: usize, deleted: u32) -> Block {
    let p = Point { x: 1.0, y: 2.0, speed: 3, width: 4, direction: 5, pressure: 6 };
    let line = Line {
        tool: Some(tool),
        color: Some(0),
        thickness_scale: Some(1.0),
        starting_length: Some(0.0),
        points: Some(Sub { v: Points::V2(vec![p; n]), extra: vec![] }),
        last_change_id: Some(Id { author: 1, counter: id }),
        move_id: None,
        argb: None,
        source_id: None,
    };
    let item = Item {
        parent: Some(Id { author: 0, counter: 11 }),
        id: Some(Id { author: 1, counter: id }),
        left: Some(Id { author: if left == 0 { 0 } else { 1 }, counter: left }),
        right: Some(Id::default()),
        deleted_length: Some(deleted),
        value: (deleted == 0).then(|| Sub { v: ItemValue::Line(line), extra: vec![] }),
        extra: vec![],
    };
    Block { tag: tag::LINE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: BlockBody::Item(item) }
}

fn blank() -> File {
    File::read(&crate::pageedit::blank_scene_layout(&[1; 16], "Layer 1", (1404.0, 1872.0), 1)).unwrap()
}

/// writeSceneFileV6's point limit (FUN_1405b9d80): the live lines' points summed over the
/// nodes; at the limit the page is refused before anything is written, below it the page is
/// stored. Deleted lines, and lines of a tool the reader deletes (tool 8 here), do not count.
/// At the app's own limit (0x724924) the message is the app's.
#[test]
fn too_many_points_refuse_the_page() {
    let mut f = blank();
    f.blocks.push(line_block(20, 0, 2, 4, 0));
    f.blocks.push(line_block(21, 20, 2, 5, 0));
    assert_eq!(write_limits(&f, BUFFER, ROOT_MAX, 9), Err(Refused::TooManyPoints(9)));
    assert!(write_limits(&f, BUFFER, ROOT_MAX, 10).is_ok());
    // A deleted line and a tool 8 (EraseSection) line add nothing.
    f.blocks.push(line_block(22, 21, 2, 0, 1));
    f.blocks.push(line_block(23, 22, 8, 7, 0));
    assert!(write_limits(&f, BUFFER, ROOT_MAX, 10).is_ok());
    assert_eq!(Refused::TooManyPoints(9).status(), PageStatus::TooLargeError);
    assert_eq!(Refused::RootOverflow(1).status(), PageStatus::StorageError);
    assert_eq!(Refused::TooManyPoints(0x724924).to_string(), "Too many points in total for: 7489828 >= 7489828");
}

/// Lines of tools 8 to 11 and 22 are deleted as the reader integrates them (FUN_1408cab80 ->
/// FUN_1408c5630 -> FUN_1408ce450) and go out as deleted items of their block's type, joined
/// with a deleted run after them (the line's item takes it in) or before them (taken into it,
/// FUN_1408c3e60). Byte for byte: 1:20 live; 1:21 tool 9 then 1:22 deleted (joined into 1:21,
/// length 2); 1:23 live; a tombstone 1:24 then 1:25 tool 22 (joined into 1:24, length 2, tag
/// 0x08); 1:26 tool 10 after 1:20, which lands between live items, so nothing joins.
#[test]
fn tool_lines_are_stored_deleted_and_joined() {
    let mut f = blank();
    f.blocks.push(line_block(20, 0, 2, 1, 0));
    f.blocks.push(line_block(21, 20, 9, 1, 0));
    f.blocks.push(line_block(22, 21, 2, 0, 1));
    f.blocks.push(line_block(23, 22, 2, 1, 0));
    let mut t = line_block(24, 23, 2, 0, 1);
    t.tag = tag::TOMBSTONE_ITEM;
    (t.version, t.min_version) = (1, 1);
    f.blocks.push(t);
    f.blocks.push(line_block(25, 24, 22, 1, 0));
    f.blocks.push(line_block(26, 20, 10, 1, 0));
    let out = write(&f).unwrap();
    let items: Vec<(u8, u8, String)> = blocks(&out).into_iter().filter(|b| matches!(b.0, 0x05 | 0x08)).map(|b| (b.0, b.1, hex::encode(&b.3))).collect();
    let live = |id: u8, left: u8| {
        let mut w = Wr::default();
        write_item(&mut w, &match line_block(u64::from(id), u64::from(left), 2, 1, 0).body {
            BlockBody::Item(i) => i,
            _ => unreachable!(),
        }, 3);
        hex::encode(&w.v)
    };
    assert_eq!(
        items,
        [
            (0x05, 2, live(20, 0)),
            // 1:21, deleted, length 2, no value: parent 0:11, id 1:21, left 1:20, right 0:0.
            (0x05, 2, "1f000b2f01153f01144f00005402000000".to_string()),
            (0x05, 2, live(23, 22)),
            (0x08, 1, "1f000b2f01183f01174f00005402000000".to_string()),
            (0x05, 2, "1f000b2f011a3f01144f00005401000000".to_string()),
        ]
    );
    // Stored again, nothing changes but the loads.
    assert_eq!(write(&File::read(&out).unwrap()).unwrap(), with_loads(&out, 2));
}

/// An image whose geometry the reader refuses (three vertices here) goes out as the item the
/// app kept: field 1 as read, field 2 0:0, four vertices at (0, 0) with the fixed u, v, the
/// fixed indices, no field 5 and no kept bytes (images.md 1.2). A good image keeps its bytes.
#[test]
fn an_image_with_failed_geometry_is_stored_as_the_app_holds_it() {
    let key = [9u8; 16];
    let ts = Id { author: 1, counter: 30 };
    let good = crate::images::placed(key, (100.0, 100.0), 40.0, 20.0, 0.0);
    let mut bad = good.clone();
    bad.verts.pop();
    let mut raw = bad.write_moved(ts, Id { author: 1, counter: 31 }, Some(Id { author: 1, counter: 7 }));
    raw.extend([0x6c, 0, 0, 0, 0]);
    let item = |bytes: Vec<u8>| Item {
        parent: Some(Id { author: 0, counter: 11 }),
        id: Some(Id { author: 1, counter: 32 }),
        left: Some(Id::default()),
        right: Some(Id::default()),
        deleted_length: Some(0),
        value: Some(Sub { v: ItemValue::Raw { kind: 7, bytes }, extra: vec![] }),
        extra: vec![],
    };
    let value_of = |out: &[u8]| match File::read(out).unwrap().items().find(|(b, _)| b.tag == tag::IMAGE_ITEM).unwrap().1.value.clone().unwrap().v {
        ItemValue::Raw { bytes, .. } => bytes,
        _ => unreachable!(),
    };
    let mut f = blank();
    f.blocks.push(Block { tag: tag::IMAGE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: BlockBody::Item(item(raw)) });
    let got = value_of(&write(&f).unwrap());
    let mut want = Wr::default();
    want.sub(1, |w| {
        ts.write(w, 1);
        w.sub(2, |w| w.bytes(&key));
    });
    Id::default().write(&mut want, 2);
    want.sub(3, |w| {
        w.varint(16);
        for uv in [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
            [0.0, 0.0, uv[0], uv[1]].iter().for_each(|x| w.f32(*x));
        }
    });
    want.sub(4, |w| {
        w.varint(6);
        [0u32, 1, 2, 2, 3, 0].iter().for_each(|x| w.u32(*x));
    });
    assert_eq!(hex::encode(&got), hex::encode(&want.v));
    // Read back, it passes every check with a zero transform; a good image keeps its bytes.
    let v = ImageValue::read(&got).unwrap();
    assert!(crate::images::geometry(&v).is_ok());
    let fine = good.write(ts, Id { author: 1, counter: 31 });
    let mut f = blank();
    f.blocks.push(Block { tag: tag::IMAGE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: BlockBody::Item(item(fine.clone())) });
    assert_eq!(value_of(&write(&f).unwrap()), fine);
}
