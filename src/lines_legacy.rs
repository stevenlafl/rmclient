//! `.rm` pages in the legacy versions 3, 4 and 5 (docs/app/lines-format.md, Legacy versions),
//! read as reMarkable.exe reads them: readSceneFile (FUN_1405b7890) accepts 3 to 6
//! (FUN_1405b7560), and FUN_140a067b0 sends 3 to 5 to readLegacyLines (FUN_140a7f790, one call
//! of readLegacyLine, FUN_140a804f0, per line), whose result FUN_140a817a0 puts into a version 6
//! scene. Points come out as version 2 points, converted as version 1 points are
//! (lines::Points::v2).

use anyhow::{Context, Result, bail, ensure};

use crate::lines::{MAGIC, MAX_POINTS, Point, Points};

/// The app's per-check bounds (the std::function checks passed to the field readers).
pub const MAX_LAYERS: i32 = 10;
pub const MAX_LINES: i32 = 0x1ffff;
/// Points across the page so far plus this line's must stay below this (FUN_140a804f0).
pub const MAX_PAGE_POINTS: u64 = 0x724924;

/// The Line enum's meta-object (0x140e8f640): Tool and Color must be keys of it.
const TOOLS: u32 = 25;
const COLORS: u32 = 18;

/// Tools FUN_1408c2cd0 leaves out of the scene: EraseSection, ClearPage, ZoomTool,
/// SelectionTool, MaskedEraser.
pub const DROPPED_TOOLS: [u32; 5] = [8, 9, 10, 11, 22];

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub tool: u32,
    pub color: u32,
    /// 8 bytes read as a little-endian f64 and checked `>= 0` (FUN_140a7da50). Some community
    /// write-ups read 4 unused bytes and an f32 here, which agrees only when the low 4 bytes
    /// are zero (both give 2.0 for every line in rmapi's samples).
    pub thickness_scale: f64,
    /// Version 5 only; 0.0 before that.
    pub starting_length: f32,
    pub points: Vec<Point>,
}

impl Line {
    /// Whether FUN_1408c2cd0 puts this line into the scene.
    pub fn kept(&self) -> bool {
        !DROPPED_TOOLS.contains(&self.tool)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub version: u32,
    /// Lines per layer, in file order. Version 3 lines with fewer than 3 points are already
    /// left out, as the app does ("invisible line ... is deliberately skipped").
    pub layers: Vec<Vec<Line>>,
    /// Bytes after the last layer; the app reads no further.
    pub trailing: usize,
}

impl Page {
    /// The layers as FUN_140a817a0 builds the scene: the lines it keeps, per layer. Layers past
    /// the scene's first get new, unnamed layer groups.
    pub fn scene_layers(&self) -> Vec<Vec<&Line>> {
        self.layers.iter().map(|l| l.iter().filter(|x| x.kept()).collect()).collect()
    }
}

/// The header's version when it is a legacy one (3, 4 or 5).
pub fn legacy_version(b: &[u8]) -> Option<u32> {
    let h = b.get(..43)?;
    if &h[..32] != MAGIC {
        return None;
    }
    let v: u32 = std::str::from_utf8(&h[32..]).ok()?.trim_end_matches(' ').parse().ok()?;
    (3..=5).contains(&v).then_some(v)
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl R<'_> {
    fn take(&mut self, n: usize, what: &str) -> Result<&[u8]> {
        let s = self.b.get(self.p..self.p + n).with_context(|| format!("{what} cut off at {}", self.p))?;
        self.p += n;
        Ok(s)
    }
    fn i32(&mut self, what: &str) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }
    fn f32(&mut self, what: &str) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }
    fn f64(&mut self, what: &str) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8, what)?.try_into().unwrap()))
    }
}

/// Reads a version 3, 4 or 5 page. Any failed check fails the whole page, as in the app.
pub fn read(b: &[u8]) -> Result<Page> {
    let Some(version) = legacy_version(b) else { bail!("not a version 3 to 5 lines file") };
    let mut r = R { b, p: 43 };
    let n_layers = r.i32("number of layers")?;
    ensure!((0..=MAX_LAYERS).contains(&n_layers), "Failed to read the number of layers ({n_layers})");
    let mut page_points = 0u64;
    let mut layers = Vec::with_capacity(n_layers as usize);
    for layer in 0..n_layers {
        let n_lines = r.i32("number of lines")?;
        ensure!(
            (0..=MAX_LINES).contains(&n_lines),
            "Failed to read the number of lines in layer {layer} ({n_lines})"
        );
        let mut lines = Vec::new();
        for i in 0..n_lines {
            let line = read_line(&mut r, version, page_points).with_context(|| format!("Failed to consume line #{i} (layer {layer})"))?;
            page_points += line.points.len() as u64;
            if version < 4 && line.points.len() < 3 {
                continue;
            }
            lines.push(line);
        }
        layers.push(lines);
    }
    Ok(Page { version, layers, trailing: b.len() - r.p })
}

fn read_line(r: &mut R, version: u32, page_points: u64) -> Result<Line> {
    let tool = r.i32("tool")? as u32;
    ensure!(tool < TOOLS, "Failed to read a valid line tool ({tool})");
    let color = r.i32("color")? as u32;
    ensure!(color < COLORS, "Failed to read a valid line color ({color})");
    let thickness_scale = r.f64("thickness")?;
    ensure!(thickness_scale >= 0.0, "Failed to read a valid thickness ({thickness_scale})");
    let starting_length = if version > 4 { r.f32("starting length")? } else { 0.0 };
    let n = r.i32("number of points")?;
    ensure!((0..=MAX_POINTS as i32).contains(&n), "Invalid number of points ({n})");
    ensure!(n as u64 + page_points < MAX_PAGE_POINTS, "too many points on the page");
    let raw = r.take(n as usize * 24, "points")?;
    let v1 = raw
        .chunks_exact(24)
        .map(|c| std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap())))
        .collect();
    Ok(Line { tool, color, thickness_scale, starting_length, points: Points::V1(v1).v2() })
}

/// The size migratePage (FUN_1405648a0) passes for a page: a notebook page 1404 x 1872, or
/// 1872 x 1404 in a landscape document; a page on a PDF page its scene size (PdfRenderer's slot
/// +0xb8, points x 227/72); an EPUB page 1404 x 1872 (EPubRenderer). Vertical when the width is
/// at most the height (lines-format.md, Legacy versions 3 to 5).
pub fn notebook_size(landscape: bool) -> (f64, f64) {
    if landscape { (1872.0, 1404.0) } else { (1404.0, 1872.0) }
}

/// The version 6 scene the app makes of a legacy page: the scene reset (FUN_1408a5060) leaves
/// layer 1 as node 0:11 and group item 0:13; FUN_140a817a0 appends each kept line to its layer
/// with the next clock ID, author 0, from 0:14 (left the previous item, right 0), and each
/// further layer takes a node then a group item (parent 0:1, empty label). migratePage then runs
/// migrateFromOrientation (FUN_1408a8490) with `size`: scale(1 / s), translate, and for a
/// Horizontal size a rotation by 90, taking one more ID, M; each line takes it through
/// FUN_140b3d4d0 (points mapped, thickness and width times sqrt|det|, direction kept) and M as
/// its last change ID (docs/traces/formats.md row 10). Built for drawing; the bytes the app
/// would write differ in block order, the authors table and SceneInfo (migrated_scene).
pub fn scene_file(page: &Page, size: (f64, f64), extra: &Extras) -> Result<crate::lines::File> {
    migrate(page, size, extra).map(|(f, _)| f)
}

/// scene_file and the clock it leaves: M's counter, the last ID the migration took.
fn migrate(page: &Page, size: (f64, f64), extra: &Extras) -> Result<(crate::lines::File, u64)> {
    use crate::lines::{Block, BlockBody, Group, Id, Item, ItemValue, Line as L, MoveParent, Sub, TreeMove, TreeNode};
    let horizontal = size.0 > size.1;
    let (rw, rh) = if horizontal { (1872.0, 1404.0) } else { (1404.0, 1872.0) };
    let s = if rw / rh <= size.0 / size.1 { rw / size.0 } else { rh / size.1 };
    let k = 1.0 / s;
    let map = |x: f64, y: f64| -> (f64, f64) {
        let (x, y) = (x * k, y * k);
        if horizontal {
            let y = y - size.0 * 0.5;
            (-y, x)
        } else {
            (x - size.0 * 0.5, y)
        }
    };
    let mut f = crate::lines::File::read(&crate::pageedit::blank_page(&[0; 16], "Layer 1"))?;
    let block = |tag: u8, version: u8, min_version: u8, body: BlockBody| Block { tag, version, min_version, extra_header: Vec::new(), body };
    let mut clock = 13u64;
    let mut tick = || {
        clock += 1;
        Id { author: 0, counter: clock }
    };
    let root = Id { author: 0, counter: 1 };
    // The line blocks, to stamp with M once every ID is taken.
    let mut pending = Vec::new();
    let mut last_group = Id { author: 0, counter: 13 };
    let mut nodes = Vec::new();
    for (n, lines) in page.scene_layers().into_iter().enumerate() {
        let layer = if n == 0 {
            Id { author: 0, counter: 11 }
        } else {
            let node = tick();
            f.blocks.push(block(0x01, 1, 1, BlockBody::TreeMove(TreeMove { tree_id: Some(node), node_id: Some(Id::default()), is_update: Some(1), parent: Some(MoveParent { id: Some(root), extra: vec![] }), extra: vec![] })));
            f.blocks.push(block(0x02, 2, 1, BlockBody::TreeNode(TreeNode { id: Some(node), label: None, visible: None, anchor_old: None, anchor_type_old: None, anchor_threshold_old: None, anchor_id: None, anchor_type: None, anchor_threshold: None, anchor_origin_x: None, extra: vec![] })));
            let g = tick();
            let item = Item { parent: Some(root), id: Some(g), left: Some(last_group), right: Some(Id::default()), deleted_length: None, value: Some(Sub { v: ItemValue::Group(Group { node_id: Some(node) }), extra: vec![] }), extra: vec![] };
            f.blocks.push(block(0x04, 1, 1, BlockBody::Item(item)));
            last_group = g;
            node
        };
        nodes.push(layer);
        let mut left = Id::default();
        for l in lines {
            let id = tick();
            pending.push(f.blocks.len());
            let points = l
                .points
                .iter()
                .map(|p| {
                    let (x, y) = map(f64::from(p.x), f64::from(p.y));
                    let width = (f32::from(p.width) * 0.25 * k as f32 * 4.0).round() as i32 as u16;
                    Point { x: x as f32, y: y as f32, width, ..*p }
                })
                .collect();
            let line = L {
                tool: Some(l.tool),
                color: Some(l.color),
                thickness_scale: Some(l.thickness_scale * k),
                starting_length: Some(l.starting_length),
                points: Some(Sub { v: Points::V2(points), extra: vec![] }),
                last_change_id: None,
                move_id: None,
                argb: (l.color == 9).then_some(0xff000000),
                source_id: None,
            };
            let item = Item { parent: Some(layer), id: Some(id), left: Some(left), right: Some(Id::default()), deleted_length: None, value: Some(Sub { v: ItemValue::Line(line), extra: vec![] }), extra: vec![] };
            f.blocks.push(block(0x05, 2, 2, BlockBody::Item(item)));
            left = id;
        }
    }
    // loadPage's page metadata step (FUN_1408a6e30): each layer after the first takes its name
    // from `<page>-metadata.json`, one tick each (layer 1 keeps "Layer 1", stamped at 0:12).
    for i in 1..extra.names.len().min(nodes.len()) {
        let ts = tick();
        if let Some(BlockBody::TreeNode(n)) = f.blocks.iter_mut().map(|b| &mut b.body).find(|b| matches!(b, BlockBody::TreeNode(n) if n.id == Some(nodes[i]))) {
            n.label = Some(crate::lines::Lww { timestamp: Some(ts), value: Some(Sub { v: crate::lines::Str { encoding: 1, bytes: extra.names[i].as_bytes().to_vec() }, extra: vec![] }), extra: vec![] });
        }
    }
    // Then the highlights (FUN_1405a61e0), mapped as the migration maps every item: each rect
    // through mapRect (FUN_1405a4e70, the bounding box of the mapped rect).
    let map_rect = |[x, y, w, h]: [f64; 4]| {
        let c = [map(x, y), map(x + w, y), map(x, y + h), map(x + w, y + h)];
        let (x0, x1) = c.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (y0, y1) = c.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.1), b.max(p.1)));
        [x0, y0, x1 - x0, y1 - y0]
    };
    let firsts: Vec<Id> = nodes
        .iter()
        .map(|n| {
            f.blocks
                .iter()
                .find_map(|b| match &b.body {
                    BlockBody::Item(it) if b.tag == 0x05 && it.parent == Some(*n) && it.left == Some(Id::default()) => it.id,
                    _ => None,
                })
                .unwrap_or_default()
        })
        .collect();
    for item in highlight_items(&extra.highlights, &nodes, &firsts, &mut tick, &map_rect) {
        f.blocks.push(block(0x03, 1, 1, BlockBody::Item(item)));
    }
    let m = tick();
    for i in pending {
        if let BlockBody::Item(Item { value: Some(Sub { v: ItemValue::Line(l), .. }), .. }) = &mut f.blocks[i].body {
            l.last_change_id = Some(m);
        }
    }
    Ok((f, m.counter))
}

/// What loadPage reads next to a legacy page before the migration (FUN_1405a7d40): the layer
/// names of `<id>/<page>-metadata.json` (`layers[].name`) and `<id>.highlights/<page>.json`.
#[derive(Default)]
pub struct Extras {
    pub names: Vec<String>,
    pub highlights: Option<serde_json::Value>,
}

impl Extras {
    /// Both files, each skipped when missing or unreadable ("Failed loading page metadata").
    /// The metadata read is capped at 10 MiB (0xa00000).
    pub fn read(dir: &std::path::Path, id: &str, page: &str) -> Extras {
        let json = |p: std::path::PathBuf| -> Option<serde_json::Value> {
            let b = std::fs::read(p).ok()?;
            serde_json::from_slice(&b).ok()
        };
        let meta = dir.join(id).join(format!("{page}-metadata.json"));
        let names = std::fs::metadata(&meta)
            .ok()
            .filter(|m| m.len() <= 0xa00000)
            .and_then(|_| json(meta))
            .and_then(|v| {
                v["layers"].as_array().map(|a| a.iter().map(|l| l["name"].as_str().unwrap_or_default().to_string()).collect())
            })
            .unwrap_or_default();
        let highlights = json(dir.join(format!("{id}.highlights")).join(format!("{page}.json")));
        Extras { names, highlights }
    }
}

/// QJsonValue::toInt(0): a whole number that fits an int, else 0.
fn to_int(v: &serde_json::Value) -> i32 {
    match v.as_f64() {
        Some(d) if d.fract() == 0.0 && d >= f64::from(i32::MIN) && d <= f64::from(i32::MAX) => d as i32,
        _ => 0,
    }
}

/// The highlights reader FUN_1405a61e0: `highlights` is one array per layer; an index at or
/// past the layer count logs "invalid layer number" and stops (earlier layers stay). Each
/// object gives a glyph range: color, start, length (toInt), text (toString), rects
/// ({x, y, width, height}, toDouble), ARGB 0xff000000 (0x1405a680f), no anchors. Highlight j
/// of a layer goes in at live index j (FUN_1408c8820): left the previous highlight, right the
/// layer's first line, one tick each.
fn highlight_items(
    json: &Option<serde_json::Value>,
    nodes: &[crate::lines::Id],
    firsts: &[crate::lines::Id],
    tick: &mut dyn FnMut() -> crate::lines::Id,
    map_rect: &dyn Fn([f64; 4]) -> [f64; 4],
) -> Vec<crate::lines::Item> {
    use crate::lines::{Glyph, Id, Item, ItemValue, Rects, Str, Sub};
    let mut out = Vec::new();
    let Some(layers) = json.as_ref().and_then(|v| v.get("highlights")).and_then(|v| v.as_array()) else { return out };
    for (i, layer) in layers.iter().enumerate() {
        if i >= nodes.len() {
            log::warn!("invalid layer number {i}");
            break;
        }
        let mut left = Id::default();
        for h in layer.as_array().into_iter().flatten() {
            let rects = h
                .get("rects")
                .and_then(|r| r.as_array())
                .into_iter()
                .flatten()
                .map(|r| {
                    let g = |k: &str| r.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    map_rect([g("x"), g("y"), g("width"), g("height")])
                })
                .collect();
            let int = |k: &str| h.get(k).map_or(0, to_int) as u32;
            let text = h.get("text").and_then(|v| v.as_str()).unwrap_or_default();
            let glyph = Glyph {
                start: Some(int("start")),
                length: Some(int("length")),
                color: Some(int("color")),
                text: Some(Sub { v: Str { encoding: 1, bytes: text.as_bytes().to_vec() }, extra: vec![] }),
                rects: Some(Sub { v: Rects(rects), extra: vec![] }),
                start_anchor: None,
                end_anchor: None,
                end_inclusive: None,
                argb: Some(0xff000000),
            };
            let id = tick();
            out.push(Item { parent: Some(nodes[i]), id: Some(id), left: Some(left), right: Some(firsts[i]), deleted_length: None, value: Some(Sub { v: ItemValue::Glyph(glyph), extra: vec![] }), extra: vec![] });
            left = id;
        }
    }
    out
}

/// A page with no `.rm` but a highlights file (loadLines status 1, version 5): the blank
/// scene, preferredLayout stamped at 0:14 (FUN_1408aab00), the highlights from 0:15 in layer
/// 0:11 with their rects as the file has them; no migration and no M. Inferred IDs (the
/// steps are observed, the ticks follow from them).
pub fn highlights_only(extra: &Extras) -> Result<Option<crate::lines::File>> {
    use crate::lines::{Block, BlockBody, Id};
    if extra.highlights.is_none() {
        return Ok(None);
    }
    let mut f = crate::lines::File::read(&crate::pageedit::blank_page(&[0; 16], "Layer 1"))?;
    let mut clock = 14u64;
    let mut tick = || {
        clock += 1;
        Id { author: 0, counter: clock }
    };
    let items = highlight_items(&extra.highlights, &[Id { author: 0, counter: 11 }], &[Id::default()], &mut tick, &|r| r);
    if items.is_empty() {
        return Ok(None);
    }
    for item in items {
        f.blocks.push(Block { tag: 0x03, version: 1, min_version: 1, extra_header: Vec::new(), body: BlockBody::Item(item) });
    }
    Ok(Some(f))
}

/// The whole-document `<id>.lines` headers legacydocument.cpp converts (0x140e9e6a8, 0x140e9e6d8):
/// version 1 and version 2 of the notebook format, which predates per-page files.
pub const NOTEBOOK_V1: &[u8; 43] = b"reMarkable lines with selections and layers";
pub const NOTEBOOK_V2: &[u8; 43] = b"reMarkable .lines file, version=2          ";
pub const MAX_PAGES: i32 = 5000;

#[derive(Debug, Clone, PartialEq)]
pub struct Notebook {
    pub version: u32,
    /// Per page, per layer, the lines.
    pub pages: Vec<Vec<Vec<Line>>>,
    pub trailing: usize,
}

/// Reads a whole-document `.lines` file as FUN_140bc6700 does. Version 2 points are 24 bytes and
/// convert like version 1 block points. Version 1 points are 20 bytes of raw pen input (x, y,
/// pressure, tilt x, tilt y), which the app runs through its stroke builder (Pen, below).
/// Counts are compared as signed: a negative page, layer or line count reads as none (the loops
/// are `0 < count`); a negative point count is refused here, where the app's behaviour was not
/// traced.
pub fn read_notebook(b: &[u8]) -> Result<Notebook> {
    let version = match b.get(..43) {
        Some(h) if h == NOTEBOOK_V1 => 1,
        Some(h) if h == NOTEBOOK_V2 => 2,
        _ => bail!("Invalid header in line file"),
    };
    let mut r = R { b, p: 43 };
    let n_pages = r.i32("page count")?;
    ensure!(n_pages <= MAX_PAGES, "Invalid file, too many pages ({n_pages})");
    let mut total = 0u64;
    let mut pages = Vec::new();
    for _ in 0..n_pages.max(0) {
        let n_layers = r.i32("layer count")?;
        ensure!(n_layers <= MAX_LAYERS, "Invalid number of layers ({n_layers})");
        let mut layers = Vec::new();
        for _ in 0..n_layers.max(0) {
            let n_lines = r.i32("line count")?;
            ensure!(n_lines <= MAX_LINES, "Invalid number of lines ({n_lines})");
            let mut lines = Vec::new();
            for _ in 0..n_lines.max(0) {
                let tool = r.i32("tool")? as u32;
                let color = r.i32("color")? as u32;
                // Read as f64, narrowed to f32 and widened back (cvtpd2ps, cvtps2pd at 0x140bc6e12).
                let thickness_scale = r.f64("thickness")? as f32 as f64;
                let n = r.i32("point count")?;
                ensure!((0..=MAX_POINTS as i32).contains(&n), "Invalid number of points ({n})");
                ensure!(n as u64 + total < MAX_PAGE_POINTS, "too many points");
                total += n as u64;
                let points = if version == 1 {
                    let raw = r.take(n as usize * 20, "points")?;
                    let mut pen = Pen::new(tool, thickness_scale);
                    for c in raw.chunks_exact(20) {
                        pen.add(std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap())));
                    }
                    pen.points
                } else {
                    let raw = r.take(n as usize * 24, "points")?;
                    let v1 = raw
                        .chunks_exact(24)
                        .map(|c| std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap())))
                        .collect();
                    Points::V1(v1).v2()
                };
                lines.push(Line { tool, color, thickness_scale, starting_length: 0.0, points });
            }
            layers.push(lines);
        }
        pages.push(layers);
    }
    Ok(Notebook { version, pages, trailing: b.len() - r.p })
}

/// The desktop app's stroke builder (FUN_140b40df0, and FUN_140b41680 for the version 2 tools),
/// as the notebook reader calls it: scale 1.0, both flags set, angle offset 0.0
/// (0x140bc6fa6). It turns raw pen samples into version 2 points.
///
/// The statics the builder reads from .data (0x14121d6b0 to 0x14121d6c0) keep their file
/// values, 1.0, 1.0, 4.5, 0.25 and 1.5: their only writer (0x140b41fd0) has no caller. Checked
/// byte for byte against the app's own builder run under Wine (tests/stroke_oracle.rs).
pub struct Pen {
    tool: u32,
    thickness: f64,
    started: bool,
    prev: [f32; 5],
    prev2: [f32; 5],
    pub points: Vec<Point>,
}

const SPEED_SCALE: f32 = 1.0; // 0x14121d6b0
const CALLI_MUL: f32 = 4.5; // 0x14121d6b8
const CALLI_ADD: f32 = 1.0; // 0x14121d6b4
const CALLI_KEEP: f32 = 0.25; // 0x14121d6bc
const CALLI_MIN: f32 = 1.5; // 0x14121d6c0

fn fuzzy_eq(a: f32, b: f32) -> bool {
    (a - b).abs() * 100000.0 <= a.abs().min(b.abs())
}

/// FUN_140b41f10: an angle into [0, 2π].
fn wrap(a: f32) -> f32 {
    use std::f32::consts::TAU;
    if a < 0.0 {
        a % TAU + TAU
    } else if a > TAU {
        a % TAU
    } else {
        a
    }
}

/// The condition of the app's `comiss b, a` then `cmovbe`/`jbe`: below or equal, or unordered
/// (comiss sets CF and ZF for NaN), so NaN takes the branch.
#[allow(clippy::nonminimal_bool, clippy::neg_cmp_op_on_partial_ord)] // `a <= b` differs for NaN
fn le(a: f32, b: f32) -> bool {
    !(a > b)
}

/// SSE maxss/minss semantics: `max(d, s)` is `d > s ? d : s`.
fn maxss(d: f32, s: f32) -> f32 {
    if d > s { d } else { s }
}
fn minss(d: f32, s: f32) -> f32 {
    if d < s { d } else { s }
}

/// FUN_140b40a30: distance from `c` to the line through `a` and `p`.
fn line_distance(p: [f32; 2], a: [f32; 2], c: [f32; 2]) -> f32 {
    let dx3 = (c[0] - a[0]) as f64;
    let dy6 = (c[1] - a[1]) as f64;
    if fuzzy_eq(p[0], a[0]) && fuzzy_eq(p[1], a[1]) {
        return (dy6 * dy6 + dx3 * dx3).sqrt() as f32;
    }
    let d2 = (p[0] - a[0]) as f64;
    let d4 = (p[1] - a[1]) as f64;
    let len = (d2 * d2 + d4 * d4).sqrt();
    if len.abs() * 1e12 <= 0.0 {
        return 0.0;
    }
    let proj = (d2 / len) * dx3 + (d4 / len) * dy6;
    let rem = (dy6 * dy6 + dx3 * dx3) - proj * proj;
    if rem < 0.0 { 0.0 } else { rem.sqrt() as f32 }
}

fn r16(x: f32) -> u16 {
    x.round() as i32 as u16
}
fn r8(x: f32) -> u8 {
    x.round() as i32 as u8
}

impl Pen {
    pub fn new(tool: u32, thickness: f64) -> Self {
        Pen { tool, thickness, started: false, prev: [0.0; 5], prev2: [0.0; 5], points: Vec::new() }
    }

    /// One raw sample: x, y, pressure, tilt x, tilt y.
    pub fn add(&mut self, s: [f32; 5]) {
        if !self.started {
            self.prev = s;
            self.prev2 = s;
            self.started = true;
        }
        let tool = self.tool;
        if tool < 0x18 && (0xb9e000u32 >> tool) & 1 != 0 {
            return self.add_v2(s);
        }
        if tool > 0x16 {
            return;
        }
        let [x, y, p, tx, ty] = s;
        let mut pressure = (p + self.prev[2]) * 0.5;
        if pressure > 1.0 {
            pressure = 1.0;
        }
        let dy = y - self.prev[1];
        let dx = x - self.prev[0];
        let mut dir = wrap(dy.atan2(dx)) + wrap((self.prev[1] - self.prev2[1]).atan2(self.prev[0] - self.prev2[0]));
        let tilt_angle = ty.atan2(tx);
        let tilt_mag = (tx.powf(2.0) + ty.powf(2.0)).sqrt();
        let tilt_pt = [tilt_angle.cos() + x, tilt_angle.sin() + y];
        let dist35 = line_distance([x, y], [self.prev[0], self.prev[1]], tilt_pt).powf(3.5);
        let seg_prev = ((self.prev[1] - self.prev2[1]).powi(2) + (self.prev[0] - self.prev2[0]).powi(2)).sqrt();
        let seg = (dx * dx + dy * dy).sqrt();
        let speed = (seg_prev + seg) * 1.0 * 0.5 * SPEED_SCALE;
        let mut t = self.thickness as f32;
        let mut width: f32;
        let mut trunc = (1..=4).contains(&tool) || tool == 7;
        match tool {
            0 | 12 => {
                let pr = maxss(0.25, pressure);
                let v = pr.powf(4.5) * 10.0 + tilt_mag.powf(4.0) * 5.0;
                width = maxss(2.0, v);
                pressure = pr;
            }
            1 => {
                let v = (tilt_mag.powf(4.0) - 0.5) * 20.0 * dist35;
                let lo = if le(1.5, v) { v } else { 1.5 };
                width = pressure * 1.5 + if le(v, 40.0) { lo } else { 40.0 };
                t /= 1.5;
                trunc = true;
            }
            2 => {
                if t > 1.0 {
                    t /= 1.35;
                } else if fuzzy_eq(t, 1.0) {
                    let lo = if le(0.7, pressure) { pressure } else { 0.7 };
                    pressure = if le(pressure, 1.0) { lo } else { 1.0 };
                }
                width = maxss(2.0, pressure * 3.0);
            }
            3 => {
                let a = ty.atan2(tx);
                let c = [a.cos() + x, a.sin() + y];
                let (aty, atx) = (ty.abs(), tx.abs());
                let k = pressure.powf(2.0) * 4.0;
                let kmax = if le(0.0, k) { k } else { 0.0 };
                let d = line_distance([x, y], [self.prev[0], self.prev[1]], c).powf(3.5) * 10.0;
                let m = minss(if le(aty, atx) { atx } else { aty }, 1.0).powf(6.0);
                let v = d * m + 2.5 + if le(k, 4.0) { kmax } else { 4.0 };
                let lo = if le(2.0, v) { v } else { 2.0 };
                width = if le(v, 20.0) { lo } else { 20.0 };
            }
            4 | 17 => width = 2.0,
            5 | 18 => {
                width = 30.0;
                t = 1.0;
            }
            6 | 22 => width = self.thickness as f32 * 10.0,
            7 => {
                if t > 1.0 {
                    t /= 1.35;
                }
                width = 3.0;
            }
            8 | 10 | 11 => {
                width = 2.0;
                t = 2.0;
            }
            _ => return,
        }
        dir *= 0.5;
        if trunc {
            width = (width as i32) as f32;
        }
        let w = maxss(width * t, 2.0);
        self.push(Point {
            x,
            y,
            speed: r16(speed * 4.0),
            width: r16(w * 4.0),
            direction: r8(dir * 255.0 / std::f32::consts::TAU),
            pressure: r8(pressure * 255.0),
        });
        self.prev2 = self.prev;
        self.prev = s;
    }

    /// FUN_140b41680: tools SharpPencilv2, Pencilv2, Ballpointv2, Markerv2, SolidPen,
    /// ReservedPen, Calligraphy and ShadingMarker.
    fn add_v2(&mut self, s: [f32; 5]) {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_3, PI, TAU};
        let [x, y, p, tx, ty] = s;
        let tilt = (tx.tan().powi(2) + ty.tan().powi(2)).sqrt().atan();
        let dx = x - self.prev[0];
        let dy = y - self.prev[1];
        let mut speed = (dx * dx + dy * dy).sqrt() * 1.0 * SPEED_SCALE;
        let a = dy.atan2(dx);
        let dir = if a < 0.0 { a % TAU + TAU } else if a > TAU { a % TAU } else { a };
        let t = self.thickness as f32;
        let mut pressure = p;
        let ramp = minss(1.0, tilt);
        let last = self.points.last().copied();
        let width = match self.tool {
            15 => maxss(2.0, p * 3.0) * if t > 1.0 { t / 1.35 } else { t },
            13 => {
                let s = if 0.0 > p {
                    0.0
                } else if p > 1.0 {
                    1.0
                } else {
                    (3.0 - (p + p)) * (p * p)
                };
                pressure = s * f32::from_bits(0x3e99999a) + f32::from_bits(0x3f333333);
                (if t > 1.0 { t / 1.35 } else { t }) * 4.0
            }
            14 => {
                let lo = std::f32::consts::FRAC_PI_6;
                let k = if lo > ramp {
                    0.0
                } else if ramp > f32::from_bits(0x3f75be0b) {
                    1.0
                } else {
                    (ramp - lo) / f32::from_bits(0x3edf66f2)
                };
                let v = k.powf(2.0);
                if let Some(l) = last {
                    pressure = p * f32::from_bits(0x3e4ccccc) + l.pressure as f32 / 255.0 * f32::from_bits(0x3f4ccccd);
                }
                (v * 15.0 + (pressure + 2.0)) * t
            }
            16 => (ramp * ramp) * (p * 0.5 + 0.5) * 10.0 + 2.5,
            19 | 20 => t + t,
            21 => {
                let off = (40.0 + 0.0) * PI / 180.0;
                let mut a = ty.sin().atan2(tx.sin());
                if 0.0 > a {
                    a += TAU;
                }
                let mut b = dir - a;
                if 0.0 > b {
                    b += TAU;
                }
                b -= FRAC_PI_2 - off;
                if 0.0 > b {
                    b += TAU;
                }
                if b > PI {
                    b += -TAU;
                }
                let v = maxss((FRAC_PI_3 - b.abs()) / FRAC_PI_3, 0.0);
                let v = maxss((v * p * CALLI_MUL + CALLI_ADD) * t, CALLI_MIN);
                match last {
                    Some(l) => l.width as f32 * 0.25 * (1.0 - CALLI_KEEP) + CALLI_KEEP * v,
                    None => v,
                }
            }
            23 => {
                let k = if 0.1 > p {
                    0.0
                } else if p > f32::from_bits(0x3e99999a) {
                    1.0
                } else {
                    (p - 0.1) / f32::from_bits(0x3e4cccce)
                };
                // FUN_140b3e5f0 for ShadingMarker: thickness * 10 * 1.0 + 2.0.
                let base = t * 10.0 * 1.0 + 2.0;
                if let Some(l) = last {
                    speed = speed * 0.1 + l.speed as f32 * 0.25 * f32::from_bits(0x3f666666);
                }
                base * ((1.0 - k) * f32::from_bits(0x3eaaaaab) + k)
            }
            _ => 0.0, // "bad tool type!"
        };
        let width = if self.tool == 16 { width * t } else { width };
        self.push(Point {
            x,
            y,
            speed: r16(speed * 4.0),
            width: r16(width * 4.0),
            direction: r8(dir * 255.0 / TAU),
            pressure: r8(pressure * 255.0),
        });
        self.prev2 = self.prev;
        self.prev = s;
    }

    /// FUN_140b3cf40: append, then while the first point has no width give the first two the
    /// third's speed, width, direction and pressure (each through the app's float round trip).
    fn push(&mut self, pt: Point) {
        use std::f32::consts::{PI, TAU};
        self.points.push(pt);
        if self.points.len() > 2 && self.points[0].width as f32 * 0.25 == 0.0 {
            let q = self.points[2];
            let speed = r16(q.speed as f32 * 0.25 * 4.0);
            let width = r16(q.width as f32 * 0.25 * 4.0);
            let d = q.direction as f32;
            let direction = r8((((d + d) * PI) / 255.0 * 255.0) / TAU);
            let pressure = r8(q.pressure as f32 / 255.0 * 255.0);
            for i in 0..2 {
                let o = &mut self.points[i];
                (o.speed, o.width, o.direction, o.pressure) = (speed, width, direction, pressure);
            }
        }
    }
}

/// The scene a page holds once a legacy `.rm` is loaded and initPage has run, in the held form
/// pageedit::store_lines writes through lines::store, and the clock it stands at (the next ID
/// the scene hands out is one above it). scene_file's migration, then setAuthor (FUN_1408a54e0
/// -> FUN_140a260a0, called by initPage FUN_140562980 with the legacy flag 0 after migratePage,
/// formats.md row 4): `author` takes index 1 of the author table, the tree's author becomes 1
/// (FUN_1408e5490), and the Conversion block becomes migration ID 1:1, `on_device`, migrated 1.
/// The scene reset (FUN_1408a5060) inside the legacy reader runs after
/// loadLinesForPageUnprotected stamps preferredLayout, so SceneInfo keeps the Scene
/// constructor's registers (preferredLayout -1 at 0:0); the store writer fills them in.
/// migrateFromOrientation (FUN_1408a8490) takes one tick and walks the tree with a lambda whose
/// call operator (FUN_1408a3720, vtable 0x140d65490 slot 2) passes the transform and M to each
/// node's items (vtable +0x58); it writes no paper register, and initPage's paper and layout follow-ups (FUN_1408aa7f0, FUN_1408aac00,
/// FUN_140570ed0) act only with a backing document page, so the paper stays the constructor's
/// 1404 x 1872, unstamped (observed).
///
/// `pdf_page`: the page sits on a page of a `pdf` document (the worker's file type, literal at
/// 0x140d52ed0; an EPUB drawn from its `<id>.pdf` does not count). The reset leaves
/// extendedContentRect null, so initPage stamps it (FUN_1408aa740, one tick at author 1) with
/// FUN_140555cf0 over the page rect (-W/2, 0, W, H) of `size` and the scene's content bounds
/// (extended_content_rect).
///
/// When it reaches disk: neither migratePage nor loadLinesForPageUnprotected adds the page to
/// the store set ("cleared dirty flag for page {}-{} during load", G:935990-936030), so the
/// version 6 file is written by the page's first store after an edit, and an unedited legacy
/// page stays legacy on disk (observed: no store request on the load path; the store set is
/// filled only by deferPage, document-open.md 4).
pub fn migrated_scene(page: &Page, size: (f64, f64), extra: &Extras, author: &[u8; 16], on_device: bool, pdf_page: bool) -> Result<(crate::lines::File, u64)> {
    use crate::lines::{Block, BlockBody, Id, Lww, SceneInfo, Sub};
    let (mut f, mut clock) = migrate(page, size, extra)?;
    set_author(&mut f, author, on_device, true);
    f.blocks.retain(|b| !matches!(b.body, BlockBody::SceneInfo(_)));
    if pdf_page {
        let content = crate::export::content_bounds(&crate::scene::Scene::from_file(&f));
        clock += 1;
        let rect = Lww { timestamp: Some(Id { author: 1, counter: clock }), value: Some(Sub { v: extended_content_rect(size, content), extra: vec![] }), extra: vec![] };
        let info = SceneInfo { current_layer: None, background_visible: None, root_document_visible: None, paper_size: None, extended_content_rect: Some(rect), paper_size_f: None, lww_paper_size_f: None, preferred_layout: None, extra: vec![] };
        f.blocks.push(Block { tag: crate::lines::tag::SCENE_INFO, version: 1, min_version: 0, extra_header: Vec::new(), body: BlockBody::SceneInfo(info) });
    }
    Ok((f, clock))
}

/// FUN_140555cf0, initPage's extendedContentRect for a PDF page, as (x, y, w, h): the page rect
/// R = (-W/2, 0, W, H) of `size`, D = max(R.h, R.w, 1404), R grown sideways by
/// (D - R.w) / 2 + 468 and up and down by (D - R.h) / 2 + 468; then, when the content bounds
/// `content` (scene +0x2c0 after FUN_1408ab350, as left, top, right, bottom) stick out sideways,
/// both sides grow by the larger overhang capped at R.w, and the top and bottom each by their
/// own overhang capped at R.h; floored and ceiled. An empty US Letter page gives
/// (-1717, -468, 3434, 3433). The content bounds are export::content_bounds (its line padding
/// is inferred there).
pub fn extended_content_rect(size: (f64, f64), content: Option<(f64, f64, f64, f64)>) -> [f64; 4] {
    let (w, h) = size;
    let d = h.max(w).max(1404.0);
    let mx = (d - w) * 0.5 + 468.0;
    let my = (d - h) * 0.5 + 468.0;
    let (mut l, mut r, mut t, mut b) = (-w / 2.0 - mx, w / 2.0 + mx, -my, h + my);
    // A scene with no items has a null rect, (0, 0, 0, 0), which never sticks out.
    let (cl, ct, cr, cb) = content.unwrap_or((0.0, 0.0, 0.0, 0.0));
    if !(l <= cl && cr <= r) {
        let grow = (cr - r).max(l - cl).min(w);
        l -= grow;
        r += grow;
    }
    if ct < t {
        t -= (t - ct).min(h);
    }
    if b < cb {
        b += (cb - b).min(h);
    }
    let (x, y) = (l.floor(), t.floor());
    [x, y, r.ceil() - x, b.ceil() - y]
}

/// setAuthor's writes on a fresh scene: our author at index 1 and Conversion 1:1, `on_device`,
/// `legacy` (FUN_140a260a0).
fn set_author(f: &mut crate::lines::File, author: &[u8; 16], on_device: bool, legacy: bool) {
    use crate::lines::{BlockBody, Id};
    for b in &mut f.blocks {
        match &mut b.body {
            BlockBody::Authors(a) => {
                for e in &mut a.entries {
                    e.uuid = *author;
                }
            }
            BlockBody::Conversion(c) => {
                c.id = Some(Id { author: 1, counter: 1 });
                c.is_device = Some(u8::from(on_device));
                c.field3 = Some(u8::from(legacy));
            }
            BlockBody::PageStats(p) => p.fields[0] = Some(0),
            _ => {}
        }
    }
}

/// One page of a whole-document notebook as FUN_140bc6700 builds it: a fresh scene
/// (FUN_140573830: layer 1 node 0:11, label at 0:12, group 0:13, author table empty, the
/// constructor's SceneInfo), each layer past the first a new layer (FUN_1408dfdb0: a node, then
/// its group item), each kept line appended with the next clock ID from 0:14 (FUN_1408c2cd0
/// drops the same tools as for a page) and the new line constructor's last change ID 0:1
/// (FUN_1405b59d0). No reset, no migration and no setAuthor, so the points stay where the file
/// has them and Conversion is the scene's start value: ID 0:0, not on device, migrated 1
/// (lines-format.md, Whole-document notebooks). The held form: loads 0.
pub fn notebook_page_file(layers: &[Vec<Line>]) -> Result<crate::lines::File> {
    use crate::lines::{Block, BlockBody, Group, Id, Item, ItemValue, Line as L, MoveParent, Sub, TreeMove, TreeNode};
    let mut f = crate::lines::File::read(&crate::pageedit::blank_scene_layout(&[0; 16], "Layer 1", crate::pageedit::DEFAULT_PAPER, 1))?;
    for b in &mut f.blocks {
        match &mut b.body {
            BlockBody::Authors(a) => a.entries.clear(),
            BlockBody::Conversion(c) => {
                c.id = Some(Id::default());
                c.is_device = Some(0);
                c.field3 = Some(1);
            }
            _ => {}
        }
    }
    f.blocks.retain(|b| !matches!(b.body, BlockBody::SceneInfo(_)));
    let block = |tag: u8, version: u8, min_version: u8, body: BlockBody| Block { tag, version, min_version, extra_header: Vec::new(), body };
    let mut clock = 13u64;
    let mut tick = || {
        clock += 1;
        Id { author: 0, counter: clock }
    };
    let root = Id { author: 0, counter: 1 };
    let mut last_group = Id { author: 0, counter: 13 };
    for (n, lines) in layers.iter().enumerate() {
        let layer = if n == 0 {
            Id { author: 0, counter: 11 }
        } else {
            let node = tick();
            f.blocks.push(block(0x01, 1, 1, BlockBody::TreeMove(TreeMove { tree_id: Some(node), node_id: Some(Id::default()), is_update: Some(1), parent: Some(MoveParent { id: Some(root), extra: vec![] }), extra: vec![] })));
            f.blocks.push(block(0x02, 2, 1, BlockBody::TreeNode(TreeNode { id: Some(node), label: None, visible: None, anchor_old: None, anchor_type_old: None, anchor_threshold_old: None, anchor_id: None, anchor_type: None, anchor_threshold: None, anchor_origin_x: None, extra: vec![] })));
            let g = tick();
            let item = Item { parent: Some(root), id: Some(g), left: Some(last_group), right: Some(Id::default()), deleted_length: None, value: Some(Sub { v: ItemValue::Group(Group { node_id: Some(node) }), extra: vec![] }), extra: vec![] };
            f.blocks.push(block(0x04, 1, 1, BlockBody::Item(item)));
            last_group = g;
            node
        };
        let mut left = Id::default();
        for l in lines.iter().filter(|l| l.kept()) {
            let id = tick();
            let line = L {
                tool: Some(l.tool),
                color: Some(l.color),
                thickness_scale: Some(l.thickness_scale),
                starting_length: Some(l.starting_length),
                points: Some(Sub { v: Points::V2(l.points.clone()), extra: vec![] }),
                last_change_id: Some(Id { author: 0, counter: 1 }),
                move_id: None,
                argb: (l.color == 9).then_some(0xff000000),
                source_id: None,
            };
            let item = Item { parent: Some(layer), id: Some(id), left: Some(left), right: Some(Id::default()), deleted_length: None, value: Some(Sub { v: ItemValue::Line(line), extra: vec![] }), extra: vec![] };
            f.blocks.push(block(0x05, 2, 2, BlockBody::Item(item)));
            left = id;
        }
    }
    Ok(f)
}

/// What the legacy notebook step of Document::loadAuxiliaryData did.
#[derive(Debug, Clone, PartialEq)]
pub enum NotebookConversion {
    /// No `<id>.lines`: nothing to do.
    None,
    /// Converted into `<id>/<n>.rm` from the file named.
    Converted(&'static str),
    /// Load error 1, LegacyLinesConversionFailed: this run's conversion failed (and
    /// `convertLegacyFailed` was written), or an earlier one had.
    Failed,
}

/// The legacy notebook step of Document::loadAuxiliaryData (formats.md row 10), run by every
/// entry load (library::load_entry_writes): with `convertLegacyFailed` set in `.metadata` it
/// logs "{} has already failed converting legacy lines before - skipping" and fails; with no
/// `<id>.lines` it does nothing; otherwise FUN_140bc6280 tries `<id>.lines`, `.lines.tmp` and
/// `.lines.backup` in turn through convertLines (FUN_140bc7e50), and when all fail sets
/// `convertLegacyFailed` (FUN_14084d3f0) and writes `.metadata` at once (FUN_140684920).
///
/// convertLines, observed: an earlier `<id>.tmp/` is removed ("Have already tried to convert
/// lines files, removing earlier attempt"); FUN_140bc6700 reads the file and stores each page
/// through storePage's writer as `<id>.tmp/<page index>.rm` (`"%1/%2.rm"` with the 0-based
/// index, QString::arg(qlonglong) at 0x140bc77f0); an existing `<id>/` is removed ("Have new
/// lines dir, deleting so we can convert again"), `<id>.tmp` is renamed to `<id>` ("Moved
/// converted lines to correct path"), then the three legacy files are removed. Not built: the
/// `.lock` file convertLines takes on the source (100 tries), which guards against the app's
/// own threads. The `.content` is not touched here: the next load gives the index-named files
/// page IDs (move_indexed_lines).
pub fn convert_notebook(dir: &std::path::Path, id: &str) -> NotebookConversion {
    let meta_path = dir.join(format!("{id}.metadata"));
    let mut meta: serde_json::Map<String, serde_json::Value> = std::fs::read(&meta_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    // MetadataFile reads the flag with toBool(false) (FUN_14084cf70).
    if meta.get("convertLegacyFailed").and_then(|v| v.as_bool()) == Some(true) {
        log::info!("{id} has already failed converting legacy lines before - skipping");
        return NotebookConversion::Failed;
    }
    if !dir.join(format!("{id}.lines")).is_file() {
        return NotebookConversion::None;
    }
    log::info!("We have the old lines file, attempting to load legacy lines");
    for (ext, done) in [(".lines", "Converted normal legacy line file"), (".lines.tmp", "Converted temp legacy line file"), (".lines.backup", "Converted backup legacy line file")] {
        match convert_lines(dir, id, ext) {
            Ok(()) => {
                log::info!("{done}");
                return NotebookConversion::Converted(ext);
            }
            Err(e) => log::warn!("{id}{ext}: {e:#}"),
        }
    }
    log::warn!("Unable to load legacy lines");
    // FUN_14084d720 writes the key only when set, and only for a document.
    meta.insert("convertLegacyFailed".into(), serde_json::Value::Bool(true));
    if let Err(e) = crate::library::edit::write_json(&meta_path, &meta) {
        log::warn!("{e:#}");
    }
    NotebookConversion::Failed
}

/// moveIndexedLinesToUuid (FUN_140662460, document.cpp), the step of Document::loadAuxiliaryData
/// (FUN_1406611a0) after the legacy notebook step, which gives the index-named pages a
/// conversion left page IDs. Called when `<id>.lines` did not exist before that step (the
/// check runs first, so the load that converts moves nothing and the next load does). Returns
/// whether it ran.
///
/// Observed: the indexes are the `<id>/` page files whose name before `.rm` is all digits,
/// read base 10 (FUN_140660cf0); it runs only when the document has no PageMap
/// (FUN_14065fdb0) and there is at least one. Per index i, `<id>/<i>.rm` moves (FileSystem
/// rename, slot 0x48) to `<id>/<p>.rm`, where p is the content's i-th page ID when there is one
/// and `<id>/<p>.rm` does not exist, else a new QUuid without braces (FUN_14084b930); a failed
/// move logs "Failed to move page from {} oto {}" and skips the index. Then the thumbnail
/// `<id>.thumbnails/<i>.png`, the page metadata `<id>/<i>-metadata.json` and the highlights
/// `<id>.highlights/<i>.json` are replaced onto p's names (slot 0x50, MoveFileExW), each failure
/// logged ("Failed to move page thumbnail from {} to {}", and so on: a missing file logs too).
/// The new IDs, by ascending index, then join the page list: when the list is shorter than the
/// index it is first grown to it with new IDs (FUN_14087aea0), then the ID is appended
/// (FUN_14087a730). The page count becomes the list's length (the larger of it and the old
/// count for a PDF or EPUB), setPageCount (FUN_140668240) grows the list to it, and
/// storeContentMetadataFile (FUN_140668cc0) writes `.content`.
///
/// rmclient covers the format 1 `.content` (its `pages`, which setContentMetadata FUN_1406669f0
/// grows to `pageCount` with new IDs when it is not empty), and writes `pages` and `pageCount`
/// into it, keeping the other keys (APPROX: fillContentFromDocument writes the document's full
/// key set). Not built: a format 2 `.content` with an empty `cPages`.
pub fn move_indexed_lines(dir: &std::path::Path, id: &str) -> Result<bool> {
    use serde_json::Value;
    let cp = dir.join(format!("{id}.content"));
    let mut content: serde_json::Map<String, Value> = match serde_json::from_slice(&std::fs::read(&cp)?)? {
        Value::Object(m) => m,
        _ => bail!("{id}.content is not an object"),
    };
    let format = content.get("formatVersion").and_then(Value::as_i64).unwrap_or(1);
    let page_map = content.get("cPages").and_then(|c| c.get("pages")).and_then(Value::as_array).is_some_and(|p| !p.is_empty());
    if format != 1 || page_map {
        return Ok(false);
    }
    let folder = dir.join(id);
    let mut indexes: Vec<u32> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| {
            let n = f.file_name().into_string().ok()?;
            let stem = n.strip_suffix(".rm")?;
            (!stem.is_empty() && stem.bytes().all(|c| c.is_ascii_digit())).then(|| stem.parse::<i32>().ok()).flatten().and_then(|i| u32::try_from(i).ok())
        })
        .collect();
    if indexes.is_empty() {
        return Ok(false);
    }
    indexes.sort_unstable();
    let new_id = || uuid::Uuid::new_v4().to_string();
    let mut pages: Vec<String> = content.get("pages").and_then(Value::as_array).map(|a| a.iter().map(|v| v.as_str().unwrap_or_default().to_owned()).collect()).unwrap_or_default();
    let page_count = content.get("pageCount").and_then(Value::as_i64).unwrap_or(0);
    if page_count >= 1 && !pages.is_empty() {
        while (pages.len() as i64) < page_count {
            pages.push(new_id());
        }
    }
    let mut added = std::collections::BTreeMap::new();
    let mut moved = 0;
    for i in indexes {
        let from = folder.join(format!("{i}.rm"));
        // An empty ID's path is empty (pageLinesPath FUN_140841920), so it counts as free and
        // the move to it fails.
        let reuse = pages.get(i as usize).filter(|p| p.is_empty() || !folder.join(format!("{p}.rm")).exists()).cloned();
        let p = reuse.clone().unwrap_or_else(new_id);
        let to = if p.is_empty() { std::path::PathBuf::new() } else { folder.join(format!("{p}.rm")) };
        if let Err(e) = if p.is_empty() { Err(std::io::Error::from(std::io::ErrorKind::NotFound)) } else { std::fs::rename(&from, &to) } {
            log::warn!("Failed to move page from {} oto {}: {e}", from.display(), to.display());
            continue;
        }
        moved += 1;
        for (what, from, to) in [
            ("thumbnail", dir.join(format!("{id}.thumbnails/{i}.png")), dir.join(format!("{id}.thumbnails/{p}.png"))),
            ("metadata", folder.join(format!("{i}-metadata.json")), folder.join(format!("{p}-metadata.json"))),
            ("highlight", dir.join(format!("{id}.highlights/{i}.json")), dir.join(format!("{id}.highlights/{p}.json"))),
        ] {
            // MoveFileExW(REPLACE_EXISTING | COPY_ALLOWED) fails on a missing source or a
            // directory target (FUN_1403c3550).
            if !from.is_file() || to.is_dir() || std::fs::rename(&from, &to).is_err() {
                log::warn!("Failed to move page {what} from {} to {}", from.display(), to.display());
            }
        }
        if reuse.is_none() {
            added.insert(i as usize, p);
        }
    }
    for (i, p) in added {
        while pages.len() < i {
            pages.push(new_id());
        }
        pages.push(p);
    }
    let file_type = content.get("fileType").and_then(Value::as_str).unwrap_or_default();
    let count = if matches!(file_type, "pdf" | "epub") { (pages.len() as i64).max(page_count) } else { pages.len() as i64 };
    while (pages.len() as i64) < count {
        pages.push(new_id());
    }
    content.insert("pages".into(), Value::Array(pages.into_iter().map(Value::String).collect()));
    content.insert("pageCount".into(), count.into());
    crate::library::edit::write_json(&cp, &content)?;
    log::info!("Finishing moving index lines {moved} in {id}");
    Ok(true)
}

fn convert_lines(dir: &std::path::Path, id: &str, ext: &str) -> Result<()> {
    let src = dir.join(format!("{id}{ext}"));
    ensure!(src.is_file(), "{} does not exist, can't convert", src.display());
    let tmp = dir.join(format!("{id}.tmp"));
    if tmp.exists() {
        log::info!("Have already tried to convert lines files, removing earlier attempt");
        std::fs::remove_dir_all(&tmp).context("Unable to remove earlier attempt at converting lines files")?;
    }
    let nb = read_notebook(&std::fs::read(&src)?).context("Failed to read legacy lines")?;
    std::fs::create_dir_all(&tmp).context("Failed to create output folder path")?;
    for (i, layers) in nb.pages.iter().enumerate() {
        let f = notebook_page_file(layers)?;
        let bytes = crate::lines::store::write(&f).context("Failed to store new lines file")?;
        std::fs::write(tmp.join(format!("{i}.rm")), bytes).context("Failed to store new lines file")?;
    }
    let out = dir.join(id);
    if out.exists() {
        log::info!("Have new lines dir, deleting so we can convert again");
        std::fs::remove_dir_all(&out).context("Failed to remove the new lines dir")?;
    }
    std::fs::rename(&tmp, &out).context("Failed to move new lines temporary directory to proper path")?;
    log::info!("Moved converted lines to correct path");
    for e in [".lines", ".lines.tmp", ".lines.backup"] {
        let p = dir.join(format!("{id}{e}"));
        if p.exists()
            && let Err(err) = std::fs::remove_file(&p)
        {
            log::warn!("Failed to remove legacy lines file: {}: {err}", p.display());
        }
    }
    Ok(())
}

/// A version 5 page of one layer holding `lines` ballpoint lines of two points each, for tests.
#[cfg(test)]
pub(crate) fn sample_v5(lines: usize) -> Vec<u8> {
    let mut b = format!("reMarkable .lines file, version={:<11}", 5).into_bytes();
    b.extend(1i32.to_le_bytes());
    b.extend((lines as i32).to_le_bytes());
    for n in 0..lines {
        b.extend(2i32.to_le_bytes());
        b.extend(0i32.to_le_bytes());
        b.extend(2.0f64.to_le_bytes());
        b.extend(0.0f32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        for i in 0..2 {
            for f in [700.0 + i as f32, 100.0 + n as f32 * 10.0, 1.0, 0.0, 3.0, 0.5] {
                b.extend(f.to_le_bytes());
            }
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(v: u32) -> Vec<u8> {
        format!("reMarkable .lines file, version={v:<11}").into_bytes()
    }

    fn line(b: &mut Vec<u8>, v: u32, tool: i32, points: usize) {
        b.extend(tool.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        b.extend(2.0f64.to_le_bytes());
        if v > 4 {
            b.extend(7.5f32.to_le_bytes());
        }
        b.extend((points as i32).to_le_bytes());
        for i in 0..points {
            for f in [i as f32, 2.0, 1.0, std::f32::consts::PI, 3.0, 0.5] {
                b.extend(f.to_le_bytes());
            }
        }
    }

    /// A legacy notebook page drawn as the app migrates it: dropped tools gone, layers in order,
    /// portrait x - 702, landscape rotated by 90 about the translated origin, width kept.
    #[test]
    fn a_notebook_page_is_drawn_as_migrated() {
        let mut b = header(5);
        b.extend(2i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        line(&mut b, 5, 15, 2);
        line(&mut b, 5, 9, 3);
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 2, 1);
        let page = read(&b).unwrap();
        let drawn = |landscape: bool| {
            let scene = crate::scene::Scene::from_file(&scene_file(&page, notebook_size(landscape), &Extras::default()).unwrap());
            let mut out = Vec::new();
            scene.walk(&mut |v, _| {
                if let crate::lines::ItemValue::Line(l) = v
                    && let Some(crate::lines::Sub { v: Points::V2(p), .. }) = &l.points
                {
                    out.push((l.tool.unwrap(), p.iter().map(|q| (q.x, q.y, q.width)).collect::<Vec<_>>()));
                }
            });
            out
        };
        let w = page.layers[0][0].points[0].width;
        assert_eq!(drawn(false), vec![(15, vec![(-702.0, 2.0, w), (-701.0, 2.0, w)]), (2, vec![(-702.0, 2.0, w)])]);
        assert_eq!(drawn(true), vec![(15, vec![(934.0, 0.0, w), (934.0, 1.0, w)]), (2, vec![(934.0, 0.0, w)])]);
    }

    /// On a US Letter PDF page (612 x 792 pt) the scale is 1404 / scene width and the origin moves
    /// to -W/2; lines take IDs 0:14 up, author 0, and M (the next ID) as their last change.
    #[test]
    fn a_pdf_page_scales_to_its_scene_size() {
        let mut b = header(5);
        b.extend(1i32.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 15, 2);
        let page = read(&b).unwrap();
        let size = (612.0 * crate::pdf::SCENE_PER_POINT, 792.0 * crate::pdf::SCENE_PER_POINT);
        let f = scene_file(&page, size, &Extras::default()).unwrap();
        let line = f
            .blocks
            .iter()
            .find_map(|b| match &b.body {
                crate::lines::BlockBody::Item(i) => match &i.value {
                    Some(crate::lines::Sub { v: crate::lines::ItemValue::Line(l), .. }) => Some((i.id, l.clone())),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        let id = |c| Some(crate::lines::Id { author: 0, counter: c });
        assert_eq!((line.0, line.1.last_change_id), (id(14), id(15).unwrap().into()));
        let k = size.0 / 1404.0;
        let Some(crate::lines::Sub { v: Points::V2(p), .. }) = &line.1.points else { panic!() };
        assert_eq!(p[0].x, (0.0 * k - size.0 / 2.0) as f32);
        assert_eq!(p[0].y, (2.0 * k) as f32);
        assert_eq!(line.1.thickness_scale, Some(2.0 * k));
    }

    /// loadPage's worked example: layer 1 lines A, B and layer 2 line C; the metadata names
    /// "L1", "L2"; highlights [[h1, h2], [h3]]. IDs 0:14 A, 0:15 B, 0:16 layer 2, 0:17 its
    /// group, 0:18 C, 0:19 "L2", 0:20 to 0:22 the highlights under each layer's lines, 0:23 M.
    #[test]
    fn layer_names_and_highlights_take_ids_before_m() {
        use crate::lines::{BlockBody, Id, ItemValue, Sub};
        let mut b = header(5);
        b.extend(2i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        line(&mut b, 5, 15, 2);
        line(&mut b, 5, 15, 2);
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 15, 2);
        let page = read(&b).unwrap();
        let h = |c: f64, x: f64| serde_json::json!({"color": c, "start": 3, "length": 4, "text": "ab", "rects": [{"x": x, "y": 100.0, "width": 50.0, "height": 20.0}]});
        let extra = Extras {
            names: vec!["L1".into(), "L2".into()],
            highlights: Some(serde_json::json!({"highlights": [[h(3.0, 702.0), h(3.5, 702.0)], [h(4.0, 702.0)], [h(5.0, 0.0)]]})),
        };
        let f = scene_file(&page, notebook_size(false), &extra).unwrap();
        let id = |c| Id { author: 0, counter: c };
        let label = f.blocks.iter().find_map(|b| match &b.body {
            BlockBody::TreeNode(n) if n.id == Some(id(16)) => n.label.as_ref().map(|l| (l.timestamp, String::from_utf8_lossy(&l.value.as_ref().unwrap().v.bytes).into_owned())),
            _ => None,
        });
        assert_eq!(label, Some((Some(id(19)), "L2".to_string())));
        let items: Vec<_> = f
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Item(i) => match &i.value {
                    Some(Sub { v: ItemValue::Line(l), .. }) => Some((b.tag, i.id.unwrap().counter, i.parent.unwrap().counter, i.left.unwrap().counter, i.right.unwrap().counter, l.last_change_id.map(|m| m.counter), None)),
                    Some(Sub { v: ItemValue::Glyph(g), .. }) => Some((b.tag, i.id.unwrap().counter, i.parent.unwrap().counter, i.left.unwrap().counter, i.right.unwrap().counter, None, Some((g.color, g.argb, g.rects.as_ref().unwrap().v.0.clone())))),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let r = vec![[0.0, 100.0, 50.0, 20.0]];
        assert_eq!(
            items,
            vec![
                (0x05, 14, 11, 0, 0, Some(23), None),
                (0x05, 15, 11, 14, 0, Some(23), None),
                (0x05, 18, 16, 0, 0, Some(23), None),
                (0x03, 20, 11, 0, 14, None, Some((Some(3), Some(0xff000000), r.clone()))),
                (0x03, 21, 11, 20, 14, None, Some((Some(0), Some(0xff000000), r.clone()))),
                (0x03, 22, 16, 0, 18, None, Some((Some(4), Some(0xff000000), r))),
            ]
        );
        // The scene orders each layer's highlights before its lines.
        let scene = crate::scene::Scene::from_file(&f);
        let mut order = Vec::new();
        scene.walk(&mut |v, _| match v {
            ItemValue::Glyph(g) => order.push(format!("h{}", g.color.unwrap())),
            ItemValue::Line(_) => order.push("line".into()),
            _ => {}
        });
        assert_eq!(order, ["h3", "h0", "line", "line", "h4", "line"]);
        // No `.rm`: the highlights alone, from 0:15 in layer 1, rects as the file has them.
        let only = highlights_only(&extra).unwrap().unwrap();
        let ids: Vec<_> = only.blocks.iter().filter_map(|b| match &b.body {
            BlockBody::Item(i) if b.tag == 0x03 => Some((i.id.unwrap().counter, i.parent.unwrap().counter)),
            _ => None,
        }).collect();
        assert_eq!(ids, vec![(15, 11), (16, 11)]);
    }

    #[test]
    fn reads_each_version_as_the_app() {
        for v in [3, 4, 5] {
            let mut b = header(v);
            b.extend(2i32.to_le_bytes());
            b.extend(2i32.to_le_bytes());
            line(&mut b, v, 15, 4);
            line(&mut b, v, 2, 2);
            b.extend(1i32.to_le_bytes());
            line(&mut b, v, 8, 3);
            let p = read(&b).unwrap();
            assert_eq!((p.version, p.trailing), (v, 0));
            let l = &p.layers[0][0];
            assert_eq!((l.tool, l.color, l.thickness_scale, l.starting_length), (15, 1, 2.0, if v == 5 { 7.5 } else { 0.0 }));
            assert_eq!(l.points[1], Point { x: 1.0, y: 2.0, speed: 4, width: 12, direction: 128, pressure: 128 });
            // Version 3 skips the 2-point line; the eraser-section line is read but not kept.
            assert_eq!(p.layers[0].len(), if v == 3 { 1 } else { 2 });
            assert_eq!(p.layers[1].len(), 1);
            assert!(p.scene_layers()[1].is_empty());
        }
    }

    #[test]
    fn checks_fail_the_page() {
        let mut b = header(5);
        b.extend(11i32.to_le_bytes());
        assert!(read(&b).is_err());
        let mut b = header(5);
        b.extend(1i32.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 25, 1);
        assert!(read(&b).is_err());
        assert!(read(&header(6)).is_err());
    }

    /// Real version 3 and 5 pages, when a checkout of rmapi (AGPL: its test files are read,
    /// never copied) is at RMAPI_DIR or /media/Data3/Packages/rmapi.
    #[test]
    fn reads_rmapi_samples() {
        let dir = std::env::var("RMAPI_DIR").unwrap_or_else(|_| "/media/Data3/Packages/rmapi".into());
        for (name, v) in [("test_v3.rm", 3), ("test_v5.rm", 5)] {
            let Ok(b) = std::fs::read(format!("{dir}/encoding/rm/{name}")) else {
                eprintln!("skipping {name}: no rmapi checkout");
                continue;
            };
            let p = read(&b).unwrap();
            assert_eq!((p.version, p.trailing), (v, 0), "{name}");
            let lines: usize = p.layers.iter().map(Vec::len).sum();
            assert!(lines > 0, "{name}");
            for l in p.layers.iter().flatten() {
                assert!(l.thickness_scale >= 0.0 && l.points.len() <= MAX_POINTS, "{name}: {l:?}");
            }
            eprintln!("{name}: {} layers, {lines} lines", p.layers.len());
        }
    }

    #[test]
    fn pen_follows_the_traced_rules() {
        let pts = |tool, samples: &[[f32; 5]]| {
            let mut p = Pen::new(tool, 2.0);
            samples.iter().for_each(|s| p.add(*s));
            p.points.iter().map(|q| (q.speed, q.width, q.direction, q.pressure)).collect::<Vec<_>>()
        };
        let s = [[0.0, 0.0, 0.5, 0.0, 0.0], [10.0, 0.0, 0.5, 0.0, 0.0], [10.0, 10.0, 0.5, 0.0, 0.0]];
        // Ballpoint: thickness 2 / 1.35, width max(2, 3p) truncated, at least 2; direction
        // averages this segment's angle and the previous one's; speed is half the two
        // segments' length (stored x4).
        assert_eq!(pts(2, &s), [(0, 12, 0, 128), (20, 12, 0, 128), (40, 12, 32, 128)]);
        // Eraser: thickness times 10, times the thickness again.
        assert_eq!(pts(6, &s[..1]), [(0, 160, 0, 128)]);
        // Highlighter: 30 with the thickness factor forced to 1.
        assert_eq!(pts(5, &s[..1]), [(0, 120, 0, 128)]);
        // ClearPage adds no points.
        assert!(pts(9, &s).is_empty());
        // SharpPencilv2 goes through FUN_140b41680: pressure smoothstep * 0.3 + 0.7, width
        // thickness / 1.35 * 4.
        assert_eq!(pts(13, &s[..1]), [(0, 24, 0, 217)]);
    }

    #[test]
    fn notebook_v2_reads_24_byte_points() {
        let mut b = NOTEBOOK_V2.to_vec();
        for v in [1i32, 1, 1, 2, 0] {
            b.extend(v.to_le_bytes());
        }
        b.extend(2.0f64.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        for f in [1.0f32, 2.0, 1.0, std::f32::consts::PI, 3.0, 0.5] {
            b.extend(f.to_le_bytes());
        }
        let n = read_notebook(&b).unwrap();
        assert_eq!((n.version, n.trailing), (2, 0));
        let l = &n.pages[0][0][0];
        assert_eq!((l.tool, l.color, l.thickness_scale), (2, 0, 2.0));
        assert_eq!(l.points, [Point { x: 1.0, y: 2.0, speed: 4, width: 12, direction: 128, pressure: 128 }]);
        let mut big = NOTEBOOK_V2.to_vec();
        big.extend(5001i32.to_le_bytes());
        assert!(read_notebook(&big).is_err());
    }

    /// A version 2 notebook of two pages: page 0 has two layers (a ballpoint line, an
    /// EraseSection line the scene drops, and a fineliner in layer 2), page 1 one empty layer.
    fn two_page_notebook() -> Vec<u8> {
        let mut b = NOTEBOOK_V2.to_vec();
        let line = |b: &mut Vec<u8>, tool: i32| {
            b.extend(tool.to_le_bytes());
            b.extend(0i32.to_le_bytes());
            b.extend(2.0f64.to_le_bytes());
            b.extend(1i32.to_le_bytes());
            for f in [1.0f32, 2.0, 1.0, std::f32::consts::PI, 3.0, 0.5] {
                b.extend(f.to_le_bytes());
            }
        };
        b.extend(2i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        b.extend(2i32.to_le_bytes());
        line(&mut b, 2);
        line(&mut b, 8);
        b.extend(1i32.to_le_bytes());
        line(&mut b, 4);
        b.extend(1i32.to_le_bytes());
        b.extend(0i32.to_le_bytes());
        b
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rmclient-legacy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// convertLines: `<id>/<index>.rm` per page, written by the app's writer from a scene with
    /// no authors, Conversion 0:0 / 0 / 1, lines from 0:14 with last change ID 0:1, points
    /// unmoved; an earlier `<id>/` replaced, the three legacy files removed.
    #[test]
    fn a_whole_notebook_becomes_index_named_pages() {
        let d = scratch("convert");
        let id = "D";
        std::fs::write(d.join("D.metadata"), br#"{"type": "DocumentType", "visibleName": "N"}"#).unwrap();
        std::fs::write(d.join("D.lines"), two_page_notebook()).unwrap();
        std::fs::write(d.join("D.lines.backup"), b"old").unwrap();
        std::fs::create_dir_all(d.join("D")).unwrap();
        std::fs::write(d.join("D/stale.rm"), b"x").unwrap();
        assert_eq!(convert_notebook(&d, id), NotebookConversion::Converted(".lines"));
        assert!(!d.join("D.lines").exists() && !d.join("D.lines.backup").exists() && !d.join("D.tmp").exists());
        assert!(!d.join("D/stale.rm").exists());
        let p0 = std::fs::read(d.join("D/0.rm")).unwrap();
        assert!(d.join("D/1.rm").is_file() && !d.join("D/2.rm").exists());
        let hx = hex::encode(&p0);
        // Uuid2Index: one 0 byte; Conversion 1f0000 2100 3101; PageStats loads 1.
        assert!(hx.starts_with(&format!("{}{}", hex::encode(b"reMarkable .lines file, version=6          "), "0100000000010109 00 0700000000010100 1f0000 2100 3101".replace(' ', ""))), "{hx}");
        let f = crate::lines::File::read(&p0).unwrap();
        let lines: Vec<_> = f
            .items()
            .filter_map(|(_, i)| match &i.value.as_ref()?.v {
                crate::lines::ItemValue::Line(l) => Some((i.parent.unwrap().counter, i.id.unwrap().counter, l.tool, l.last_change_id, l.points.as_ref().unwrap().v.v2()[0].x)),
                _ => None,
            })
            .collect();
        let one = Some(crate::lines::Id { author: 0, counter: 1 });
        // Line 0:14 in layer 0:11; layer 2 is node 0:15 with group 0:16, its line 0:17.
        assert_eq!(lines, [(11, 14, Some(2), one, 1.0), (15, 17, Some(4), one, 1.0)]);
        // Storing it again only adds a load.
        let again = crate::lines::store::store_bytes(&p0).unwrap();
        assert_eq!(again.len(), p0.len());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Every source fails: `convertLegacyFailed` goes into `.metadata` (sorted Indented JSON)
    /// and later loads skip the conversion with load error 1, the files left alone.
    #[test]
    fn a_failed_conversion_is_remembered() {
        let d = scratch("failed");
        std::fs::write(d.join("D.metadata"), br#"{"type": "DocumentType", "visibleName": "N"}"#).unwrap();
        std::fs::write(d.join("D.lines"), b"not a notebook").unwrap();
        std::fs::write(d.join("D.lines.tmp"), NOTEBOOK_V2).unwrap();
        assert_eq!(convert_notebook(&d, "D"), NotebookConversion::Failed);
        let m: serde_json::Value = serde_json::from_slice(&std::fs::read(d.join("D.metadata")).unwrap()).unwrap();
        assert_eq!(m["convertLegacyFailed"], true);
        assert!(d.join("D.lines").exists() && !d.join("D").exists());
        std::fs::write(d.join("D.lines"), two_page_notebook()).unwrap();
        assert_eq!(convert_notebook(&d, "D"), NotebookConversion::Failed);
        assert!(!d.join("D").exists());
        // No `.lines` and no flag: nothing.
        std::fs::write(d.join("E.metadata"), b"{}").unwrap();
        assert_eq!(convert_notebook(&d, "E"), NotebookConversion::None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// FUN_140555cf0 on a US Letter page: empty, (-1717, -468, 3434, 3433) as lines-format.md
    /// has it; ink past the left edge grows both sides by the overhang, ink below the bottom
    /// only the bottom, each capped at the page's size.
    #[test]
    fn the_extended_content_rect_follows_the_page_and_its_ink() {
        let letter = (612.0 * crate::pdf::SCENE_PER_POINT, 792.0 * crate::pdf::SCENE_PER_POINT);
        assert_eq!(extended_content_rect(letter, None), [-1717.0, -468.0, 3434.0, 3433.0]);
        assert_eq!(extended_content_rect(letter, Some((0.0, 0.0, 10.0, 10.0))), [-1717.0, -468.0, 3434.0, 3433.0]);
        // 100 past the left: both sides grow by 100.
        let (l, r) = (-1716.5 - 100.0, 0.0);
        assert_eq!(extended_content_rect(letter, Some((l, 0.0, r, 10.0))), [-1817.0, -468.0, 3634.0, 3433.0]);
        // Far below: the bottom grows by at most the page height.
        let h = letter.1;
        let [_, y, _, hh] = extended_content_rect(letter, Some((0.0, 0.0, 1.0, 1e6)));
        assert_eq!((y, hh), (-468.0, (h + 468.0 + h).ceil() + 468.0));
    }

    /// A legacy page on a PDF page: initPage stamps extendedContentRect at our author with the
    /// tick after M, so the clock stands one higher; the rect holds the migrated ink.
    #[test]
    fn a_migrated_pdf_page_stamps_its_extended_content_rect() {
        let mut b = header(5);
        b.extend(1i32.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 2, 2);
        let page = read(&b).unwrap();
        let size = (612.0 * crate::pdf::SCENE_PER_POINT, 792.0 * crate::pdf::SCENE_PER_POINT);
        let (f, clock) = migrated_scene(&page, size, &Extras::default(), &[0x44; 16], false, true).unwrap();
        assert_eq!(clock, 16);
        let rect = f.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::SceneInfo(s) => s.extended_content_rect.clone(),
            _ => None,
        });
        let rect = rect.expect("stamped");
        assert_eq!(rect.timestamp, Some(crate::lines::Id { author: 1, counter: 16 }));
        assert_eq!(rect.value.unwrap().v, [-1717.0, -468.0, 3434.0, 3433.0]);
        // Stored, the register goes out with its stamp; everything else is the constructor's.
        let out = crate::lines::store::write(&f).unwrap();
        let g = crate::lines::File::read(&out).unwrap();
        let info = g.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::SceneInfo(s) => Some(s.clone()),
            _ => None,
        });
        let info = info.unwrap();
        assert_eq!(info.extended_content_rect.and_then(|r| r.timestamp), Some(crate::lines::Id { author: 1, counter: 16 }));
        assert_eq!(info.preferred_layout.and_then(|p| p.timestamp), Some(crate::lines::Id::default()));
        // A notebook page takes no stamp.
        let (f, clock) = migrated_scene(&page, notebook_size(false), &Extras::default(), &[0x44; 16], false, false).unwrap();
        assert_eq!(clock, 15);
        assert!(!f.blocks.iter().any(|b| matches!(b.body, crate::lines::BlockBody::SceneInfo(_))));
    }

    /// moveIndexedLinesToUuid after a conversion: the load that converts leaves `<n>.rm`
    /// (library::load_entry_writes skips the step while `.lines` was there); the next one moves
    /// each page to an ID, reusing the content's ID at that index when its file is free, moves
    /// the page's thumbnail, metadata and highlights with it, and stores `pages` and
    /// `pageCount`.
    #[test]
    fn index_named_pages_move_to_page_ids() {
        let d = scratch("move");
        std::fs::write(d.join("D.metadata"), br#"{"type": "DocumentType", "visibleName": "N"}"#).unwrap();
        std::fs::write(d.join("D.content"), br#"{"fileType": "notebook", "formatVersion": 1, "pageCount": 0, "orientation": "portrait"}"#).unwrap();
        std::fs::write(d.join("D.lines"), two_page_notebook()).unwrap();
        crate::library::load_entry_writes(&d, [0; 16]);
        assert!(d.join("D/0.rm").is_file() && d.join("D/1.rm").is_file(), "the converting load moves nothing");
        std::fs::create_dir_all(d.join("D.thumbnails")).unwrap();
        std::fs::write(d.join("D.thumbnails/1.png"), b"png").unwrap();
        std::fs::write(d.join("D/0-metadata.json"), br#"{"layers": [{"name": "Layer 1"}]}"#).unwrap();
        let p1 = std::fs::read(d.join("D/1.rm")).unwrap();
        crate::library::load_entry_writes(&d, [0; 16]);
        let c: serde_json::Value = serde_json::from_slice(&std::fs::read(d.join("D.content")).unwrap()).unwrap();
        let pages: Vec<String> = c["pages"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_owned()).collect();
        assert_eq!((pages.len(), c["pageCount"].as_i64(), c["orientation"].as_str()), (2, Some(2), Some("portrait")));
        for p in &pages {
            assert!(uuid::Uuid::parse_str(p).is_ok() && p.len() == 36 && *p == p.to_lowercase(), "{p}");
        }
        assert!(!d.join("D/0.rm").exists() && !d.join("D/1.rm").exists());
        assert_eq!(std::fs::read(d.join(format!("D/{}.rm", pages[1]))).unwrap(), p1, "page order kept");
        assert!(d.join(format!("D.thumbnails/{}.png", pages[1])).is_file() && d.join(format!("D/{}-metadata.json", pages[0])).is_file());
        // Loading again finds no index-named pages.
        let before = std::fs::read(d.join("D.content")).unwrap();
        crate::library::load_entry_writes(&d, [0; 16]);
        assert_eq!(std::fs::read(d.join("D.content")).unwrap(), before);

        // The content's ID at an index is reused when its file is free; a taken one is not.
        std::fs::write(d.join("E.metadata"), br#"{"type": "DocumentType", "visibleName": "E"}"#).unwrap();
        std::fs::write(d.join("E.content"), br#"{"fileType": "notebook", "formatVersion": 1, "pageCount": 2, "pages": ["a", "b"]}"#).unwrap();
        std::fs::create_dir_all(d.join("E")).unwrap();
        for n in ["0.rm", "1.rm", "b.rm"] {
            std::fs::write(d.join("E").join(n), n).unwrap();
        }
        assert!(move_indexed_lines(&d, "E").unwrap());
        let c: serde_json::Value = serde_json::from_slice(&std::fs::read(d.join("E.content")).unwrap()).unwrap();
        let pages: Vec<&str> = c["pages"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
        assert_eq!((pages.len(), &pages[..2]), (3, &["a", "b"][..]));
        assert_eq!(std::fs::read(d.join("E/a.rm")).unwrap(), b"0.rm");
        assert_eq!(std::fs::read(d.join(format!("E/{}.rm", pages[2]))).unwrap(), b"1.rm");
        assert_eq!(c["pageCount"], 3);
        // A format 2 document with a PageMap is left alone.
        std::fs::write(d.join("E.content"), br#"{"formatVersion": 2, "cPages": {"pages": [{"id": "a"}]}}"#).unwrap();
        std::fs::write(d.join("E/2.rm"), b"x").unwrap();
        assert!(!move_indexed_lines(&d, "E").unwrap());
        assert!(d.join("E/2.rm").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A legacy page's scene after initPage, stored: our author at index 1, Conversion 1:1 not on
    /// device, migrated; the Scene constructor's SceneInfo (preferredLayout -1 at 0:0); lines at
    /// version 2, 2 with the migration's M as last change ID; loads 1.
    #[test]
    fn a_migrated_page_is_stored_as_version_6() {
        let mut b = header(5);
        b.extend(1i32.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 2, 2);
        let page = read(&b).unwrap();
        let author = [0x44; 16];
        let (f, clock) = migrated_scene(&page, notebook_size(false), &Extras::default(), &author, false, false).unwrap();
        assert_eq!(clock, 15, "M, the migration's tick");
        let out = crate::lines::store::write(&f).unwrap();
        let hx = hex::encode(&out);
        let head = format!("{}{}{}", "1900000000010109 01 0c13000000 10", hex::encode(author), "0100 0700000000010100 1f0101 2100 3101 190000000000010a 1401000000".replace(' ', ""));
        assert!(hx.starts_with(&format!("{}{}", hex::encode(b"reMarkable .lines file, version=6          "), head.replace(' ', ""))), "{hx}");
        // preferredLayout -1 at 0:0, as a sign-extended varint.
        assert!(hx.contains("9c01120000001f00002c0a000000ffffffffffffffffff01"), "{hx}");
        let g = crate::lines::File::read(&out).unwrap();
        let (b, l) = g.items().find_map(|(b, i)| match &i.value.as_ref()?.v {
            crate::lines::ItemValue::Line(l) => Some((b, l.clone())),
            _ => None,
        }).unwrap();
        assert_eq!((b.version, b.min_version), (2, 2));
        assert_eq!(l.last_change_id, Some(crate::lines::Id { author: 0, counter: 15 }));
    }
}
