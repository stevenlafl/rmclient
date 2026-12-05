//! The app's page writer: writeSceneFileV6 (FUN_1405b9d80) calling FUN_140a094e0(file, scene,
//! 0x100000, 0x6400000), as storePage (FUN_1405a95e0, pageio.cpp) runs it when a changed page
//! is stored (docs/app/lines-format.md, Writing a page).
//!
//! `File::write` gives back the bytes a page was read from; this writes a page the way the app
//! writes the scene it holds: its block order, its block versions, every field its writers emit
//! (filled with the scene's defaults where the file had none), PageStats loads plus one, and
//! version 1 line points as version 2. The `File` passed in stands for the scene in memory, so a
//! page rmclient creates holds loads 0 until it is stored (pageedit::blank_scene_layout).
//!
//! Observed: the order, header versions and field rules cited at each step. Inferred, each
//! marked where it is used: defaults for fields a file left out, the QUuid ordering of authors,
//! and that the measure FUN_140920ab0 returns the RootText payload size.

use super::*;

/// FUN_140a094e0's third argument: the scratch buffer every block payload is serialised into.
pub const BUFFER: usize = 0x100000;
/// Its fourth: the most RootText may take before the whole write fails.
pub const ROOT_MAX: usize = 0x6400000;
/// writeSceneFileV6's limit on the points of a page's live lines, summed over every node: at
/// this many the page is refused before anything is written (FUN_1405b9d80, `0x724923 <`).
pub const POINTS_MAX: u64 = crate::lines_legacy::MAX_PAGE_POINTS;

/// Why writeSceneFileV6 failed: storePage then logs "Failed to store lines" and the page's file
/// is left as it was (FUN_1405a9080 writes a temporary file and renames it over the page only on
/// success). It returns 1 for too many points and 2 for the rest; storePage (FUN_1405a95e0)
/// turns 1 into 2 and 2 into 1, and storeLinesForPageUnprotected (FUN_140570230) gives the page
/// the status `(result == 2) + 5` (`status`).
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// "Too many points in total for: {} >= {}": the live lines' points reached POINTS_MAX
    /// (the running sum when they did).
    TooManyPoints(u64),
    /// "Failed to write root document in {} bytes (maximum allowed {} bytes)".
    RootTooLarge(usize),
    /// "Failed to write root document in {} bytes": the serialiser was in error state 2 after
    /// RootText, which an earlier block's dropped put also leaves when RootText fits the buffer.
    RootOverflow(usize),
    /// "Attempt to write an item of unknown type": a live item with no value (kind 0), or kind
    /// 4 or 5.
    UnknownItem(u8),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::TooManyPoints(n) => write!(f, "Too many points in total for: {n} >= {POINTS_MAX}"),
            Refused::RootTooLarge(n) => write!(f, "Failed to write root document in {n} bytes (maximum allowed {ROOT_MAX} bytes)"),
            Refused::RootOverflow(n) => write!(f, "Failed to write root document in {n} bytes"),
            Refused::UnknownItem(k) => write!(f, "Attempt to write an item of unknown type ({k})"),
        }
    }
}

impl std::error::Error for Refused {}

impl Refused {
    /// The Page::StatusCode storeLinesForPageUnprotected gives the page: TooLargeError for too
    /// many points, StorageError for any other refusal.
    pub fn status(&self) -> PageStatus {
        match self {
            Refused::TooManyPoints(_) => PageStatus::TooLargeError,
            _ => PageStatus::StorageError,
        }
    }
}

/// The Page::StatusCode values a refused store sets (document-open.md 5, moc enum
/// Page::StatusCode). The page's scene stays held, and PageErrorOverlay.qml shows over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageStatus {
    StorageError = 5,
    TooLargeError = 6,
}

/// writeSceneFileV6 with the app's limits.
pub fn write(f: &File) -> std::result::Result<Vec<u8>, Refused> {
    write_with(f, BUFFER, ROOT_MAX)
}

/// The stored form of page bytes held in memory (pageedit::store_lines).
pub fn store_bytes(held: &[u8]) -> Result<Vec<u8>> {
    let f = File::read(held)?;
    Ok(write(&f)?)
}

/// The writer with its two size arguments, for tests.
pub fn write_with(f: &File, buffer: usize, root_max: usize) -> std::result::Result<Vec<u8>, Refused> {
    write_limits(f, buffer, root_max, POINTS_MAX)
}

/// The writer with its size arguments and the point limit, for tests.
pub fn write_limits(f: &File, buffer: usize, root_max: usize, points_max: u64) -> std::result::Result<Vec<u8>, Refused> {
    // Uuid2Index (lines 175-190): the scene's author table, count then one sub-block each.
    let authors: Vec<([u8; 16], u16)> = match f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::Authors(a) => Some(a),
        _ => None,
    }) {
        Some(a) => a.entries.iter().map(|e| (e.uuid, e.index)).collect(),
        // "File missing uuidmap": the scene holds the twenty built-in authors (FUN_140a96db0).
        None => crate::content::DEFAULT_AUTHORS.iter().enumerate().map(|(i, s)| (*uuid::Uuid::parse_str(s).expect("uuid").as_bytes(), i as u16 + 1)).collect(),
    };
    let uuid_of = |a: u16| authors.iter().find(|x| x.1 == a).map_or([0; 16], |x| x.0);
    // FUN_140a98550: counter first, then the author's UUID (QUuid order, inferred to be the
    // bytes in string order).
    let key = |i: Option<Id>| {
        let i = i.unwrap_or_default();
        (i.counter, uuid_of(i.author))
    };
    let root = Id { author: 0, counter: 1 };
    let mut nodes: Vec<(&Block, &TreeNode)> = f
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::TreeNode(n) => Some((b, n)),
            _ => None,
        })
        .collect();
    nodes.sort_by_key(|(_, n)| (n.id != Some(root), key(n.id)));
    let items = node_items(f, &nodes, &uuid_of, &key);

    // FUN_1405b9d80 before the header: node by node, the live items of kind 3 (FUN_1408c7e50
    // with type 3), their points summed (FUN_140b3e780, the count held in memory, so the lines
    // node_items deleted do not count); at points_max the page is refused, nothing written.
    let mut total = 0u64;
    for it in &items {
        if let (0, Some(Sub { v: ItemValue::Line(l), .. })) = (it.item.deleted_length.unwrap_or(0), &it.item.value) {
            total += l.points.as_ref().map_or(0, |p| p.v.len()) as u64;
            if total >= points_max {
                log::warn!("Too many points in total for: {total} >= {points_max}");
                return Err(Refused::TooManyPoints(total));
            }
        }
    }

    let mut out = b"reMarkable .lines file, version=6          ".to_vec();
    let mut w = Wr { cap: Some(buffer), ..Wr::default() };
    // Each block: the header FUN_140a78ca0(tag, version, minVersion, extra 0, position), then
    // the buffer up to its position; the position goes back to 0, the error state stays.
    let emit = |out: &mut Vec<u8>, w: &mut Wr, tag: u8, version: u8, min: u8| {
        out.extend((w.v.len() as u32).to_le_bytes());
        out.extend([0, min, version, tag]);
        out.append(&mut w.v);
    };
    w.varint(authors.len() as u64);
    for (u, i) in &authors {
        w.tag(0, TSUB);
        w.sub_body(|w| {
            w.varint(16);
            w.bytes(u);
            w.u16(*i);
        });
    }
    emit(&mut out, &mut w, tag::UUID2INDEX, 1, 1);

    // Conversion, FUN_1409fb350: fields 1 to 3 always, then the kept bytes. A field the file
    // left out keeps the scene's start value, ID 0:0, not on device, migrated 1: the value the
    // whole-notebook conversion writes without setAuthor (`1f0000 2100 3101`) and the sync
    // conflict check starts from.
    let conv = f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::Conversion(c) => Some(c.clone()),
        _ => None,
    });
    let conv = conv.unwrap_or(Conversion { id: None, is_device: None, field3: None, extra: vec![] });
    conv.id.unwrap_or_default().write(&mut w, 1);
    conv.is_device.unwrap_or(0).write(&mut w, 2);
    conv.field3.unwrap_or(1).write(&mut w, 3);
    w.bytes(&conv.extra);
    emit(&mut out, &mut w, tag::CONVERSION, 1, 1);

    // PageStats: the scene reader (FUN_140a02fb0, case 10) reads a PageStats block while the
    // scene's loads is 0 and counts any other as a merge; the writer puts all five fields,
    // loads + 1 (scene +200 + 1, not stored back), then the kept bytes.
    let mut stats = [0u32; 5];
    let mut stats_extra = Vec::new();
    for b in &f.blocks {
        if let BlockBody::PageStats(p) = &b.body {
            if stats[0] == 0 {
                for (s, v) in stats.iter_mut().zip(p.fields) {
                    if let Some(v) = v {
                        *s = v;
                    }
                }
                stats_extra = p.extra.clone();
            } else {
                stats[1] = stats[1].wrapping_add(1);
            }
        }
    }
    stats[0] = stats[0].wrapping_add(1);
    for (i, s) in stats.iter().enumerate() {
        s.write(&mut w, i as u8 + 1);
    }
    w.bytes(&stats_extra);
    emit(&mut out, &mut w, tag::PAGE_STATS, 1, 0);

    // SceneInfo, FUN_1409f92f0: every field, from the scene's register or its constructor's
    // value (FUN_14089ed50, page-edits-open.md C) when the file had none.
    let info = f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::SceneInfo(s) => Some(s.clone()),
        _ => None,
    });
    write_scene_info(&mut w, info.as_ref());
    emit(&mut out, &mut w, tag::SCENE_INFO, 1, 0);

    // SceneImagesTable, version 3, 3, only when the scene has images (FUN_140a27710). rmclient
    // keeps the table's payload as read rather than re-serialising it (inferred equal), less
    // the entries pruneImageTable drops (images::prune_table), written even when the prune
    // empties it (G:1718828 tests the optional, not the size).
    if let Some(BlockBody::Raw(t)) = f.blocks.iter().find(|b| b.tag == tag::SCENE_IMAGES_TABLE).map(|b| &b.body)
        && !images_table(t).map(|x| x.is_empty()).unwrap_or(false)
    {
        w.bytes(&crate::images::prune_table(f, t));
        emit(&mut out, &mut w, tag::SCENE_IMAGES_TABLE, 3, 3);
    }

    // Every tree move in log order (kept sorted by ID, FUN_1408ddea0), FUN_1409faf50; header
    // as read (+0x18, +0x19), else 1, 1.
    let mut moves: Vec<(&Block, &TreeMove)> = f
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::TreeMove(m) => Some((b, m)),
            _ => None,
        })
        .collect();
    moves.sort_by_key(|(_, m)| key(m.tree_id));
    for (b, m) in moves {
        m.tree_id.unwrap_or_default().write(&mut w, 1);
        m.node_id.unwrap_or_default().write(&mut w, 2);
        m.is_update.unwrap_or(0).write(&mut w, 3);
        // Field 4 (FUN_1409fade0), left out when it writes nothing. Inferred: a move read
        // without it holds parent 0:0.
        let p = m.parent.clone().unwrap_or(MoveParent { id: None, extra: vec![] });
        w.sub(4, |w| {
            p.id.unwrap_or_default().write(w, 1);
            w.bytes(&p.extra);
        });
        w.bytes(&m.extra);
        let (v, mn) = if b.version != 0 { (b.version, b.min_version) } else { (1, 1) };
        emit(&mut out, &mut w, tag::SCENE_TREE_MOVE, v, mn);
    }

    // RootText, FUN_14091ff90, when the scene has one. The writer measures it first
    // (FUN_140920ab0): over root_max the write fails; over the buffer's capacity the buffer is
    // replaced by one of exactly that size, which clears error state 2 and stays for the rest
    // of the file. An error state after the write fails it.
    if let Some((b, rt)) = f.blocks.iter().find_map(|b| match &b.body {
        BlockBody::RootText(r) => Some((b, r)),
        _ => None,
    }) {
        let mut m = Wr::default();
        write_root_text(&mut m, rt);
        let size = m.v.len();
        if size > root_max {
            return Err(Refused::RootTooLarge(size));
        }
        if size > w.cap.unwrap_or(usize::MAX) {
            w.cap = Some(size);
            w.overflowed = false;
        }
        write_root_text(&mut w, rt);
        if w.overflowed {
            return Err(Refused::RootOverflow(w.cap.unwrap_or(0)));
        }
        let (v, mn) = if b.version != 0 { (b.version, b.min_version) } else { (1, 1) };
        emit(&mut out, &mut w, tag::ROOT_TEXT, v, mn);
    }

    // Every node, sorted with the root 0:1 first (FUN_1408e5520), FUN_1409fb4f0; version as
    // read (+0x248) else 2, minVersion as read but at least 1.
    for (b, n) in &nodes {
        write_node(&mut w, n);
        let v = if b.version != 0 { b.version } else { 2 };
        emit(&mut out, &mut w, tag::SCENE_TREE_NODE, v, b.min_version.max(1));
    }

    // Node by node, the items of its sequence sorted by item ID (FUN_1409de430 at 0x140a0a7ef),
    // tombstones among them (node_items).
    {
        for NodeItem { tag: btag, version: bversion, min_version: bmin, item: i } in &items {
            let (btag, bversion, bmin) = (*btag, *bversion, *bmin);
            // The kind: the reader makes the item object from the block's tag before reading
            // the envelope (FUN_140a00280 in FUN_140a02fb0's case 3, 4, 5, 8, 0xf, observed), so
            // an item without a value (a deleted one) keeps its block's type: a deleted line
            // read from tag 0x05 goes back out as 0x05 at its version, as the 3.15 tablet wrote
            // it (fixture More_color_highlight_shader_v3.15.4.2.rm), and only a tombstone read
            // from tag 0x08 is written as one. The value's kind when there is a value. A live
            // item with no value keeps the object the factory made, so it goes out with its
            // class's constructor values (write_item).
            let kind = match &i.value {
                Some(v) => match &v.v {
                    ItemValue::Glyph(_) => 1,
                    ItemValue::Group(_) => 2,
                    ItemValue::Line(_) => 3,
                    ItemValue::Raw { kind, .. } => *kind,
                },
                None => match btag {
                    tag::GLYPH_ITEM => 1,
                    tag::GROUP_ITEM => 2,
                    tag::LINE_ITEM => 3,
                    tag::TOMBSTONE_ITEM => 6,
                    tag::IMAGE_ITEM => 7,
                    _ => 0,
                },
            };
            let (tag, v, mn) = match kind {
                0 | 4 | 5 => return Err(Refused::UnknownItem(kind)),
                6 => (tag::TOMBSTONE_ITEM, 1, 1),
                1 | 2 | 3 | 7 => {
                    // vtable +0x60 and +0x68: the version and minVersion read, else the class's
                    // default; the line reader sets a version 1 line's version to 2 once its
                    // points are converted (0x140a21b9d region, `+0x28 = 2`).
                    let (dv, dm) = match kind {
                        1 | 2 => (1, 1),
                        _ => (2, 2),
                    };
                    let tag = [0, tag::GLYPH_ITEM, tag::GROUP_ITEM, tag::LINE_ITEM, 0, 0, 0, tag::IMAGE_ITEM][kind as usize];
                    match bversion {
                        0 => (tag, dv, dm),
                        1 if kind == 3 => (tag, 2, bmin),
                        v => (tag, v, bmin),
                    }
                }
                // FUN_140a0a861's default: nothing written for this item.
                _ => continue,
            };
            write_item(&mut w, i, kind);
            emit(&mut out, &mut w, tag, v, mn);
        }
    }

    // Then the blocks kept raw on read (scene +0x350, skipV6Block FUN_1409f6840 copies header,
    // extra header and payload), straight to the file in read order. Inferred: a payload cut
    // short at the end of the file is not among them (the reader stops there).
    for b in &f.blocks {
        if let BlockBody::Raw(p) = &b.body
            && b.tag != tag::SCENE_IMAGES_TABLE
        {
            out.extend((p.len() as u32).to_le_bytes());
            out.extend([b.extra_header.len() as u8, b.min_version, b.version, b.tag]);
            out.extend(&b.extra_header);
            out.extend(p);
        }
    }
    Ok(out)
}

/// An item as the writer takes it from a node's sequence, with the header of the block it was
/// read from (the reader's object kind, version and minVersion).
struct NodeItem {
    tag: u8,
    version: u8,
    min_version: u8,
    item: Item,
}

/// Each node's items in writer order: node by node as `nodes` gives them, each node's sorted by
/// item ID (`key`, FUN_140a98550). Items whose parent is no node are not in any sequence and are
/// left out.
///
/// A node holding a live line of tool 8, 9, 10, 11 or 22 (EraseSection, ClearPage, ZoomTool,
/// SelectionTool, MaskedEraser) is rebuilt as the reader leaves it: FUN_1408cab80 integrates each
/// item in block order and deletes such a line right after its own integrate (FUN_1408c5630 ->
/// FUN_1408ce450), joining it with a deleted run after it and then before it when FUN_1408c3e60
/// allows (crate::crdt::integrate_scene). Such a line goes out as a deleted item of its block's
/// type: FUN_1408ce450 sets only the deleted length (no store to the value slot, disassembly
/// 0x1408ce450-0x1408cec50; inferred that the change callback at list +0x58 it calls does not
/// drop the value either), and the writer takes the kind from the value object (0x140a0a8xx), as
/// the tablets' deleted lines in the rmscene fixtures go out as tag 0x05 without a value. The
/// other nodes are written from their blocks as they are (a scene rmclient holds is already in
/// its list form, sceneedit.rs).
fn node_items(f: &File, nodes: &[(&Block, &TreeNode)], uuid: &dyn Fn(u16) -> [u8; 16], key: &dyn Fn(Option<Id>) -> (u64, [u8; 16])) -> Vec<NodeItem> {
    let tool_line = |i: &Item| {
        i.deleted_length.unwrap_or(0) == 0 && matches!(i.value.as_ref().map(|v| &v.v), Some(ItemValue::Line(Line { tool: Some(8..=11 | 22), .. })))
    };
    for (_, i) in f.items() {
        if !nodes.iter().any(|(_, n)| n.id == i.parent) {
            log::warn!("store: item {} has no parent node {:?}, left out", i.id.unwrap_or_default(), i.parent);
        }
    }
    let mut out = Vec::new();
    for (_, n) in nodes {
        let read: Vec<(&Block, &Item)> = f.items().filter(|(_, i)| i.parent == n.id).collect();
        let mut node: Vec<NodeItem> = if read.iter().any(|(_, i)| tool_line(i)) {
            let entries: Vec<crate::crdt::Entry> = read
                .iter()
                .map(|(_, i)| {
                    let del = u64::from(i.deleted_length.unwrap_or(0));
                    crate::crdt::Entry { id: i.id.unwrap_or_default(), left: i.left.unwrap_or_default(), right: i.right.unwrap_or_default(), len: del.max(1), deleted: del > 0 }
                })
                .collect();
            let kill: Vec<bool> = read.iter().map(|(_, i)| tool_line(i)).collect();
            crate::crdt::integrate_scene(&entries, &kill, uuid)
                .into_iter()
                .map(|(s, deleted)| {
                    let (b, i) = read[s.entry];
                    let id0 = i.id.unwrap_or_default();
                    let id = Id { author: id0.author, counter: id0.counter + s.off };
                    // The second half of a split run: its left is the split point (FUN_1408d0930).
                    let left = if s.off > 0 { Some(Id { author: id0.author, counter: id.counter - 1 }) } else { i.left };
                    let item = Item {
                        id: Some(id),
                        left,
                        deleted_length: if deleted { Some(s.len as u32) } else { i.deleted_length },
                        value: if deleted { None } else { i.value.clone() },
                        extra: if s.off > 0 { Vec::new() } else { i.extra.clone() },
                        ..i.clone()
                    };
                    // A split's second half is a new node with no value object (FUN_1408d0ee0
                    // leaves +0x18 empty), so it goes out as a tombstone.
                    if s.off > 0 {
                        return NodeItem { tag: tag::TOMBSTONE_ITEM, version: 1, min_version: 1, item };
                    }
                    NodeItem { tag: b.tag, version: b.version, min_version: b.min_version, item }
                })
                .collect()
        } else {
            read.iter().map(|(b, i)| NodeItem { tag: b.tag, version: b.version, min_version: b.min_version, item: (*i).clone() }).collect()
        };
        node.sort_by_key(|x| key(x.item.id));
        out.extend(node);
    }
    out
}

fn lww_id(w: &mut Wr, idx: u8, l: Option<&Lww<Id>>, default: Id) {
    w.sub(idx, |w| {
        l.and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
        l.and_then(|l| l.value).unwrap_or(default).write(w, 2);
    });
}

fn lww_u8(w: &mut Wr, idx: u8, l: Option<&Lww<u8>>, default: u8) {
    w.sub(idx, |w| {
        l.and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
        l.and_then(|l| l.value).unwrap_or(default).write(w, 2);
    });
}

fn lww_f32(w: &mut Wr, idx: u8, l: Option<&Lww<f32>>) {
    w.sub(idx, |w| {
        l.and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
        l.and_then(|l| l.value).unwrap_or(0.0).write(w, 2);
    });
}

fn write_scene_info(w: &mut Wr, s: Option<&SceneInfo>) {
    // The scene's paper size: lwwPaperSizeF when its timestamp counter is set, else
    // paperSizeF, else paperSize, with the timestamp cleared; else the constructor's 1404 x 1872.
    let stamped = s.and_then(|s| s.lww_paper_size_f.as_ref()).and_then(|l| l.timestamp).filter(|t| t.counter & 0xffff_ffff_ffff != 0);
    let (pw, ph) = s.and_then(crate::scene::info_paper).unwrap_or((1404.0, 1872.0));
    lww_id(w, 1, s.and_then(|s| s.current_layer.as_ref()), Id::default());
    lww_u8(w, 2, s.and_then(|s| s.background_visible.as_ref()), 1);
    lww_u8(w, 3, s.and_then(|s| s.root_document_visible.as_ref()), 1);
    w.sub(5, |w| {
        w.u32(pw.round() as i32 as u32);
        w.u32(ph.round() as i32 as u32);
    });
    let rect = s.and_then(|s| s.extended_content_rect.as_ref());
    w.sub(6, |w| {
        rect.and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
        w.sub(2, |w| rect.and_then(|l| l.value.as_ref()).map_or([0.0; 4], |v| v.v).write_body(w));
    });
    w.sub(7, |w| [pw, ph].write_body(w));
    w.sub(8, |w| {
        stamped.unwrap_or_default().write(w, 1);
        w.sub(2, |w| [pw, ph].write_body(w));
    });
    // preferredLayout: the constructor's -1 at 0:0 when the file had none; FUN_1409faa00
    // writes the register's 64-bit value as a varint (inferred sign-extended).
    let pl = s.and_then(|s| s.preferred_layout.as_ref());
    w.sub(9, |w| {
        pl.and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
        w.sub(2, |w| w.varint(pl.and_then(|l| l.value.as_ref()).map_or(u64::MAX, |v| v.v.0)));
    });
    if let Some(s) = s {
        w.bytes(&s.extra);
    }
}

fn write_node(w: &mut Wr, n: &TreeNode) {
    n.id.unwrap_or_default().write(w, 1);
    // Field 2, the label (FUN_1409fa800): an empty string at 0:0 on a node that has none.
    w.sub(2, |w| {
        n.label.as_ref().and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
        let s = n.label.as_ref().and_then(|l| l.value.as_ref()).map_or(Str { encoding: 1, bytes: vec![] }, |v| v.v.clone());
        w.sub(2, |w| s.write_body(w));
    });
    lww_u8(w, 3, n.visible.as_ref(), 1);
    // The anchor goes out in the new form only, and only when its register's timestamp
    // counter is set (+0x178); the old fields 4 to 6 are never written.
    if n.anchor_id.as_ref().and_then(|l| l.timestamp).is_some_and(|t| t.counter & 0xffff_ffff_ffff != 0) {
        lww_id(w, 7, n.anchor_id.as_ref(), Id::default());
        lww_u8(w, 8, n.anchor_type.as_ref(), 0);
        lww_f32(w, 9, n.anchor_threshold.as_ref());
        lww_f32(w, 10, n.anchor_origin_x.as_ref());
    }
    w.bytes(&n.extra);
}

fn write_root_text(w: &mut Wr, rt: &RootText) {
    rt.id.unwrap_or_default().write(w, 1);
    if let Some(t) = &rt.text {
        w.sub(2, |w| t.write(w));
    }
    // Field 3: the position's 16 bytes, one memcpy.
    let pos = rt.pos.as_ref().map_or([0.0; 2], |p| p.v);
    w.sub(3, |w| {
        let mut b = pos[0].to_le_bytes().to_vec();
        b.extend(pos[1].to_le_bytes());
        w.bytes(&b);
    });
    rt.width.unwrap_or(0.0).write(w, 4);
    // Field 5: {1: {1 ts, 2 f32}} then the kept bytes. Inferred: a file without it holds the
    // width at 0:0.
    let f5 = rt.field5.as_ref();
    let lww = f5.and_then(|f| f.value.as_ref());
    w.sub(5, |w| {
        w.sub(1, |w| {
            lww.and_then(|l| l.timestamp).unwrap_or_default().write(w, 1);
            lww.and_then(|l| l.value).unwrap_or(rt.width.unwrap_or(0.0)).write(w, 2);
        });
        if let Some(f) = f5 {
            w.bytes(&f.extra);
        }
    });
    w.bytes(&rt.extra);
}

/// The item envelope FUN_1409f9a90 after field 1: fields 2 to 5 always, the value whenever the
/// item is live (and left out when it writes nothing), then the kept bytes.
///
/// The reader makes the value object from the block's tag before it reads the envelope
/// (FUN_140a00280), and the writer puts field 6 whenever the deleted length is 0 and that object
/// exists (it always does), through FUN_140a67180. So a live item whose block had no field 6
/// goes out with its class's constructor values (`kind` from the block's tag): a glyph
/// (FUN_1408af7b0) start and length 0xffffffff, colour 0, empty text and rects, ARGB 0xff000000;
/// a group (kind 2) node 0:0; a line (FUN_1409fdf20) tool 9, colour 0, thickness 1.0, starting
/// length 0, no points, last change 0:0 (ARGB 0xff000000 goes out only for colour 9). Not
/// worked out: the image item's constructor (FUN_1409fde70); rmclient writes no field 6 for it.
fn write_item(w: &mut Wr, i: &Item, kind: u8) {
    i.parent.unwrap_or_default().write(w, 1);
    i.id.unwrap_or_default().write(w, 2);
    i.left.unwrap_or_default().write(w, 3);
    i.right.unwrap_or_default().write(w, 4);
    let deleted = i.deleted_length.unwrap_or(0);
    deleted.write(w, 5);
    if deleted == 0 {
        match &i.value {
            Some(v) => w.sub(6, |w| {
                write_value(w, &v.v);
                w.bytes(&v.extra);
            }),
            None => {
                if let Some(v) = constructed(kind) {
                    w.sub(6, |w| write_value(w, &v));
                }
            }
        }
    }
    w.bytes(&i.extra);
}

/// The value object FUN_140a00280 makes for an item of `kind`, as its constructor leaves it
/// (write_item).
fn constructed(kind: u8) -> Option<ItemValue> {
    match kind {
        1 => Some(ItemValue::Glyph(Glyph { start: Some(u32::MAX), length: Some(u32::MAX), color: Some(0), text: None, rects: None, start_anchor: None, end_anchor: None, end_inclusive: None, argb: Some(0xff000000) })),
        2 => Some(ItemValue::Group(Group { node_id: Some(Id::default()) })),
        3 => Some(ItemValue::Line(Line {
            tool: Some(9),
            color: Some(0),
            thickness_scale: Some(1.0),
            starting_length: Some(0.0),
            points: None,
            last_change_id: Some(Id::default()),
            move_id: None,
            argb: Some(0xff000000),
            source_id: None,
        })),
        _ => None,
    }
}

fn write_value(w: &mut Wr, v: &ItemValue) {
    match v {
        // FUN_140a1c4c0: start and length only when unanchored, then color, text, rects, the
        // anchors when anchored, ARGB. A field the file left out keeps the constructor's value,
        // since the reader (FUN_140a19800) reads straight into the object FUN_1408af7b0 built:
        // start and length 0xffffffff (+0x58), colour 0, an empty string and rect list, ARGB
        // 0xff000000 (+0x64).
        ItemValue::Glyph(g) => {
            w.u8(1);
            let anchored = g.start_anchor.is_some_and(|a| a.counter & 0xffff_ffff_ffff != 0);
            if !anchored {
                g.start.unwrap_or(u32::MAX).write(w, 2);
                g.length.unwrap_or(u32::MAX).write(w, 3);
            }
            g.color.unwrap_or(0).write(w, 4);
            let text = g.text.as_ref().map_or(Str { encoding: 1, bytes: vec![] }, |t| t.v.clone());
            w.sub(5, |w| {
                text.write_body(w);
                if let Some(t) = &g.text {
                    w.bytes(&t.extra);
                }
            });
            w.sub(6, |w| {
                g.rects.as_ref().map_or(Rects(vec![]), |r| r.v.clone()).write_body(w);
                if let Some(r) = &g.rects {
                    w.bytes(&r.extra);
                }
            });
            if anchored {
                g.start_anchor.unwrap_or_default().write(w, 7);
                g.end_anchor.unwrap_or_default().write(w, 8);
                g.end_inclusive.unwrap_or(0).write(w, 9);
            }
            g.argb.unwrap_or(0xff000000).write(w, 10);
        }
        // Group (FUN_140a67180, kind 2): field 2, the node.
        ItemValue::Group(g) => {
            w.u8(2);
            g.node_id.unwrap_or_default().write(w, 2);
        }
        // Line, FUN_140a24bf0: fields 1 to 4 always; points as version 2, at most 30000, one
        // memcpy after a putFixed length; field 6 always; 7 and 9 when their counter is set; 8
        // only for colour 9 (ArgbCode). A field the file left out takes the line reader's
        // (FUN_140a20dd0) start value, its locals set at 0x140a20e4c-0x140a20e89: tool 0, colour
        // 0, thickness 1.0, starting length 0, last change 0:1, ARGB 0.
        ItemValue::Line(l) => {
            w.u8(3);
            l.tool.unwrap_or(0).write(w, 1);
            let color = l.color.unwrap_or(0);
            color.write(w, 2);
            l.thickness_scale.unwrap_or(1.0).write(w, 3);
            l.starting_length.unwrap_or(0.0).write(w, 4);
            let pts = l.points.as_ref().map(|p| p.v.v2()).unwrap_or_default();
            let mut b = Vec::with_capacity(pts.len().min(MAX_POINTS) * 14);
            for p in pts.iter().take(MAX_POINTS) {
                b.extend(p.x.to_le_bytes());
                b.extend(p.y.to_le_bytes());
                b.extend(p.speed.to_le_bytes());
                b.extend(p.width.to_le_bytes());
                b.push(p.direction);
                b.push(p.pressure);
            }
            w.tag(5, TSUB);
            for x in (b.len() as u32).to_le_bytes() {
                w.byte(x);
            }
            w.bytes(&b);
            l.last_change_id.unwrap_or(Id { author: 0, counter: 1 }).write(w, 6);
            if let Some(m) = l.move_id.filter(|m| m.counter & 0xffff_ffff_ffff != 0) {
                m.write(w, 7);
            }
            if color == 9 {
                l.argb.unwrap_or(0).write(w, 8);
            }
            if let Some(s) = l.source_id.filter(|s| s.counter & 0xffff_ffff_ffff != 0) {
                s.write(w, 9);
            }
            // The line's kept bytes (+0x30) are the points sub-block's and the value's; the
            // points' own extra has nowhere to go in the app's model (inferred dropped).
        }
        ItemValue::Raw { kind, bytes } => {
            w.u8(*kind);
            match (*kind == 7).then(|| failed_image(bytes)).flatten() {
                Some(b) => w.bytes(&b),
                None => w.bytes(bytes),
            }
        }
    }
}

/// An image value whose geometry the reader refused, as the writer emits the item it kept
/// (images.md 1.2, Geometry failure): FUN_1409a1b20 read field 1 into the object FUN_1409fde70
/// built (empty rect, identity transform, +0xd0 = 0), then a failed vertex parse
/// (FUN_1409a94b0) or geometry (FUN_1409a77e0) set the parser's error state and skipped field 5
/// and the kept bytes (FUN_140717e20 runs on the success path only). FUN_1409a52d0 then writes
/// field 1, field 2 = 0:0, the empty rect's four corners at (0, 0) with the fixed u, v
/// (FUN_1409a9720), the indices 0, 1, 2, 2, 3, 0, and no field 5 (zero). None when the value
/// reads and its geometry holds, or when field 1 itself does not read (left as read). Inferred:
/// a value missing field 3 or 4 fails the same way (an empty list gives "Expected 4 points and
/// 2 triangles").
fn failed_image(bytes: &[u8]) -> Option<Vec<u8>> {
    let (ts, key) = image_key(bytes).ok()?;
    if ImageValue::read(bytes).ok().is_some_and(|v| crate::images::geometry(&v).is_ok()) {
        return None;
    }
    let verts = vec![[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 1.0]];
    Some(ImageValue { key, verts, indices: vec![0, 1, 2, 2, 3, 0] }.write(ts, Id::default()))
}

#[cfg(test)]
mod tests;
