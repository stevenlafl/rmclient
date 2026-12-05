//! Image items on a page (scene item kind 7): geometry, loading and drawing as
//! docs/traces/images.md gives them (SceneImageItem paint FUN_1409a8d90, loader FUN_140a27e50).

pub mod clip;
pub mod place;

use crate::ink::{Canvas, Xform};
use crate::lines::ImageValue;
use anyhow::{Result, bail, ensure};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::{FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pattern, Pixmap, PixmapMut, Rect, SpreadMode, Stroke, Transform};

/// An item's placement: the unit square (-0.5, -0.5, 1, 1) under this transform, Qt's
/// QTransform m11, m12, m21, m22, dx, dy (x' = m11 x + m21 y + dx, y' = m12 x + m22 y + dy).
pub type Geometry = [f64; 6];

/// FUN_1409a77e0: the rect and transform from the vertices and indices (images.md 1.2).
pub fn geometry(v: &ImageValue) -> Result<Geometry> {
    const EPS: f32 = 0.01;
    ensure!(v.verts.len() == 4 && v.indices.len() == 6, "Expected 4 points and 2 triangles");
    // TL, TR, BR, BL by (u, v); a later vertex claiming the same corner wins.
    let mut slot = [None::<usize>; 4];
    let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    for (i, p) in v.verts.iter().enumerate() {
        if let Some(c) = corners.iter().position(|&(u, w)| (p[2] - u).abs() <= EPS && (p[3] - w).abs() <= EPS) {
            slot[c] = Some(i);
        }
    }
    let [Some(tl), Some(tr), Some(br), Some(bl)] = slot else {
        bail!("Points need to have text coordinates of (0, 0) (1, 0) (1, 1) and (0, 1)");
    };
    let tri = |s: &[u32]| {
        let mut t = [s[0], s[1], s[2]];
        t.sort();
        t
    };
    let sorted = |a: [usize; 3]| {
        let mut t = a.map(|x| x as u32);
        t.sort();
        t
    };
    let (t1, t2) = (tri(&v.indices[0..3]), tri(&v.indices[3..6]));
    let ok = |a: [u32; 3], b: [u32; 3]| (t1 == a && t2 == b) || (t1 == b && t2 == a);
    ensure!(
        ok(sorted([tl, tr, br]), sorted([tl, br, bl])) || ok(sorted([tl, tr, bl]), sorted([tr, br, bl])),
        "Provided triangles need to form a rectangle"
    );
    let xy = |i: usize| (v.verts[i][0], v.verts[i][1]);
    let (tl, tr, br, bl) = (xy(tl), xy(tr), xy(br), xy(bl));
    let a = (tr.0 - tl.0, tr.1 - tl.1);
    let b = (br.0 - tr.0, br.1 - tr.1);
    let d = (bl.0 - br.0 + a.0, bl.1 - br.1 + a.1);
    ensure!(d.0 * d.0 + d.1 * d.1 <= EPS, "Opposing sides are not equal and parallel");
    // FUN_1409a8480.
    let norm = |p: (f32, f32)| {
        let l = (p.0 * p.0 + p.1 * p.1).sqrt();
        if (l - 1.0).abs() <= 1e-5 {
            p
        } else if l.abs() <= 1e-5 {
            (0.0, 0.0)
        } else {
            (p.0 / l, p.1 / l)
        }
    };
    let (na, nb) = (norm(a), norm(b));
    ensure!((na.0 * nb.0 + na.1 * nb.1).abs() <= EPS, "The rectangle does not have right angles");
    let f = f64::from;
    Ok([f(a.0), f(a.1), f(b.0), f(b.1), f((br.0 + tl.0) * 0.5), f((br.1 + tl.1) * 0.5)])
}

/// A page's pictures: the table's names and the document folder they are read from, decoded
/// once each. A failure is not kept, so the next draw tries again (FUN_140a27e50).
#[derive(Default)]
pub struct Store {
    pub names: HashMap<[u8; 16], String>,
    pub dir: Option<PathBuf>,
    cache: Mutex<HashMap<[u8; 16], Arc<Pixmap>>>,
}

impl Store {
    pub fn new(names: HashMap<[u8; 16], String>) -> Store {
        Store { names, dir: None, cache: Default::default() }
    }

    /// The decoded picture, or None (the app logs "Dangling image reference:" or "Failed to
    /// load image").
    pub fn get(&self, key: &[u8; 16]) -> Option<Arc<Pixmap>> {
        if let Some(p) = self.cache.lock().unwrap().get(key) {
            return Some(p.clone());
        }
        let Some(name) = self.names.get(key) else {
            log::warn!("Dangling image reference: {}", uuid_text(key));
            return None;
        };
        let p = self.dir.as_ref().and_then(|d| match decode(&d.join(name)) {
            Ok(p) => Some(Arc::new(p)),
            Err(e) => {
                log::warn!("Failed to load image (id={name},err={e:#})");
                None
            }
        })?;
        self.cache.lock().unwrap().insert(*key, p.clone());
        Some(p)
    }
}

impl Store {
    /// FUN_140a3de80's lookup for an inline picture: the table entry ("Image description not
    /// found" without one, and nothing changes), then the shared loader (get).
    pub fn inline(&self, key: &[u8; 16]) -> Option<Arc<Pixmap>> {
        if !self.names.contains_key(key) {
            log::warn!("Image description not found");
            return None;
        }
        self.get(key)
    }
}

/// scene::utils::pruneImageTable FUN_140a30d10 as the writer FUN_140a094e0 runs it on its copy
/// of the table before writing it (G:1718828): the keys still referenced are those of the live
/// image items (kind 7, deleted length 0, FUN_1408c7e50) of every node the tree walk reaches
/// (FUN_1408d1670: live group items from the root down, visibility not checked; lambda_1
/// FUN_140a2f810) and the live inline objects of the root text (lambda_2 FUN_140a2f940 over
/// FUN_140aac020); every other entry is dropped (FUN_140a30390). The same pruned names are
/// what checkResourcesForPage counts as referenced (SceneResourcesAccessImpl slot +0x10,
/// FUN_1405b16d0 -> FUN_1408a4150), so a picture only an inline object uses keeps its file.
/// Returns the table body to write. Inferred: the walk follows a group item's node ID (the
/// app follows the item's node pointer, +0x50).
/// UX-FIX(FUN_140a30d10): app reads every item's key from memory, so it never meets an item it
/// cannot read; we keep the whole table when an image item's value or the table does not
/// parse, because pruning from a partial view would mark a picture still in use `.deleted`
/// and the worker's exit pass would delete it.
pub fn prune_table(f: &crate::lines::File, table: &[u8]) -> Vec<u8> {
    match referenced_keys(f).and_then(|keep| crate::lines::images_table_retain(table, &|k| keep.contains(k))) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("image table kept whole: {e:#}");
            table.to_vec()
        }
    }
}

/// The keys pruneImageTable keeps (prune_table).
fn referenced_keys(f: &crate::lines::File) -> Result<std::collections::HashSet<[u8; 16]>> {
    use crate::lines::{BlockBody, Id, ItemValue};
    let mut by_parent: HashMap<Id, Vec<&crate::lines::Item>> = HashMap::new();
    let mut root_text = None;
    for b in &f.blocks {
        match &b.body {
            BlockBody::Item(i) if i.deleted_length.unwrap_or(0) == 0 => {
                if let Some(p) = i.parent {
                    by_parent.entry(p).or_default().push(i);
                }
            }
            BlockBody::RootText(t) if root_text.is_none() => root_text = Some(t),
            _ => {}
        }
    }
    let mut keep = std::collections::HashSet::new();
    // The walk visits the nodes below the root, not the root itself.
    let mut todo: Vec<Id> = by_parent.get(&crate::scene::ROOT).into_iter().flatten().filter_map(|i| match i.value.as_ref().map(|v| &v.v) {
        Some(ItemValue::Group(g)) => g.node_id,
        _ => None,
    }).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some(n) = todo.pop() {
        if !seen.insert(n) {
            continue;
        }
        for i in by_parent.get(&n).into_iter().flatten() {
            match i.value.as_ref().map(|v| &v.v) {
                Some(ItemValue::Group(g)) => todo.extend(g.node_id),
                Some(ItemValue::Raw { kind: 7, bytes }) => {
                    let v = ImageValue::read(bytes)?;
                    if v.key == [0; 16] {
                        log::warn!("Null image references found");
                    }
                    keep.insert(v.key);
                }
                _ => {}
            }
        }
    }
    if let Some(rt) = root_text {
        let uuids: HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
        keep.extend(crate::text::Doc::from_root(rt, &|a| uuids.get(&a).copied().unwrap_or([0; 16])).image_keys());
    }
    Ok(keep)
}

/// The folder a page's pictures are read from and written to: resourceDirectoryPath
/// FUN_1408424c0, `<library>/<doc id>/<page id>` (SceneResourceIOManager, images.md 2.1).
pub fn resource_dir(library: &std::path::Path, doc: &str, page: &str) -> PathBuf {
    library.join(doc).join(page)
}

fn uuid_text(k: &[u8; 16]) -> String {
    k.iter().map(|b| format!("{b:02x}")).collect()
}

/// loadResource FUN_1405b1810 (a file over 10 MiB is refused, err 4), then
/// QImage::loadFromData with the name's suffix as the format: no scaling and no EXIF rotation
/// (QImageReader's autoTransform is off by default).
pub fn decode(path: &std::path::Path) -> Result<Pixmap> {
    ensure!(std::fs::metadata(path)?.len() <= 0xa0_0000, "4");
    let bytes = std::fs::read(path)?;
    let fmt = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("png") => image::ImageFormat::Png,
        Some("jpg" | "jpeg") => image::ImageFormat::Jpeg,
        other => bail!("no decoder for {other:?}"),
    };
    let img = image::load_from_memory_with_format(&bytes, fmt)?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut data = img.into_raw();
    // tiny-skia holds premultiplied RGBA.
    for px in data.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    let size = tiny_skia::IntSize::from_wh(w, h).ok_or_else(|| anyhow::anyhow!("empty image"))?;
    Pixmap::from_vec(data, size).ok_or_else(|| anyhow::anyhow!("bad image size"))
}

/// `:/images/missing_image.svg` rendered at its 48 x 48 into a transparent image, as the
/// function-local static in FUN_1409a8d90 does. None without the app's resources.
fn missing_icon() -> Option<&'static Pixmap> {
    static ICON: OnceLock<Option<Pixmap>> = OnceLock::new();
    ICON.get_or_init(|| crate::qsvg::image(&std::fs::read(crate::text::resources_dir()?.join("images/missing_image.svg")).ok()?)).as_ref()
}

/// An `:/ark/icons/<name>` icon drawn `px` square in `rgba`: the SVG through crate::qsvg at its
/// defaultSize scaled to fit and centred, as an Image with PreserveAspectFit draws it (cog is
/// 49 x 48), then every pixel given `rgba` at its own coverage (the icons are one colour, which
/// the theme replaces). None without the app's resources or for an SVG qsvg refuses.
pub fn ark_icon(name: &str, px: u32, rgba: [u8; 4]) -> Option<Pixmap> {
    let svg = crate::qsvg::load_file(&crate::text::resources_dir()?.join("ark/icons").join(name))?;
    let (w, h) = svg.default_size();
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let mut pm = Pixmap::new(px, px)?;
    let s = f64::from(px) / w.max(h);
    let target = ((f64::from(px) - w * s) / 2.0, (f64::from(px) - h * s) / 2.0, w * s, h * s);
    svg.render(&mut pm.as_mut(), Transform::identity(), Some(target));
    for p in pm.pixels_mut() {
        let a = (u16::from(p.alpha()) * u16::from(rgba[3]) + 127) / 255;
        let c = |v: u8| ((u16::from(v) * a + 127) / 255) as u8;
        *p = tiny_skia::PremultipliedColorU8::from_rgba(c(rgba[0]), c(rgba[1]), c(rgba[2]), a as u8)?;
    }
    Some(pm)
}

/// The writer's vertices (FUN_1409a9720) for a w x h picture centred at `c` and turned `deg`
/// degrees clockwise.
pub fn placed(key: [u8; 16], c: (f32, f32), w: f32, h: f32, deg: f32) -> ImageValue {
    let (s, co) = deg.to_radians().sin_cos();
    let p = |x: f32, y: f32| [c.0 + x * co - y * s, c.1 + x * s + y * co];
    let (tl, tr, br, bl) = (p(-w / 2.0, -h / 2.0), p(w / 2.0, -h / 2.0), p(w / 2.0, h / 2.0), p(-w / 2.0, h / 2.0));
    ImageValue {
        key,
        verts: vec![[tl[0], tl[1], 0.0, 0.0], [tr[0], tr[1], 1.0, 0.0], [br[0], br[1], 1.0, 1.0], [bl[0], bl[1], 0.0, 1.0]],
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

/// An empty page (crate::pageedit::blank_page) with a SceneImagesTable after SceneInfo and
/// the items at the end of the first layer, IDs from author 1. For tests and the screenshot
/// script (sceneedit::PageScene::place_image places a picture the app's way).
pub fn page_with(table: &[([u8; 16], String)], items: &[ImageValue]) -> Vec<u8> {
    use crate::lines::{Block, BlockBody, File, Id, Item, ItemValue, Sub};
    let mut f = File::read(&crate::pageedit::blank_page(&[0x22; 16], "Layer 1")).expect("blank page reads");
    let at = f.blocks.iter().position(|b| matches!(b.body, BlockBody::SceneInfo(_))).expect("SceneInfo") + 1;
    let table = crate::lines::write_images_table(table, Id { author: 1, counter: 20 });
    f.blocks.insert(at, Block { tag: crate::lines::tag::SCENE_IMAGES_TABLE, version: 3, min_version: 3, extra_header: vec![], body: BlockBody::Raw(table) });
    let mut left = Id::default();
    for (i, v) in items.iter().enumerate() {
        let id = Id { author: 1, counter: 30 + i as u64 * 2 };
        let ts = Id { author: 1, counter: 31 + i as u64 * 2 };
        let item = Item {
            parent: Some(Id { author: 0, counter: 11 }),
            id: Some(id),
            left: Some(left),
            right: Some(Id::default()),
            deleted_length: Some(0),
            value: Some(Sub { v: ItemValue::Raw { kind: 7, bytes: v.write(ts, ts) }, extra: vec![] }),
            extra: vec![],
        };
        left = id;
        f.blocks.push(Block { tag: crate::lines::tag::IMAGE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: BlockBody::Item(item) });
    }
    f.write()
}

/// A test page: a blank page with a SceneImagesTable holding `table` and a root text of
/// `items` (string, format code), typed in order by author 1 from counter 40, with each
/// paragraph format (index of the "\n" item whose newline keys it, old code). The items get
/// the shape SceneInlineImageInsertAction's FUN_140aae5a0 gives an inline picture: its string
/// is `QUuid::toString(WithBraces)` of the key and its code -1. Built with rmclient's own
/// writer: no page the app wrote with an inline picture is in the repo.
#[cfg(test)]
pub(crate) fn page_with_text(table: &[([u8; 16], String)], items: &[(&str, i32)], formats: &[(usize, u8)]) -> Vec<u8> {
    let mut f = crate::lines::File::read(&page_with(table, &[])).expect("page reads");
    add_root_text(&mut f, items, formats);
    f.write()
}

/// page_with_text's root text, added to `f` after its tree moves.
#[cfg(test)]
pub(crate) fn add_root_text(f: &mut crate::lines::File, items: &[(&str, i32)], formats: &[(usize, u8)]) {
    use crate::lines::{Block, BlockBody, FormatEntry, Formats, Id, RootText, Str, Sub, Text, TextItem, TextItems, TextValue};
    let mut c = 40u64;
    let mut left = Id::default();
    let mut out = Vec::new();
    let mut ends = Vec::new();
    for &(t, code) in items {
        let n = if code == 0 { t.encode_utf16().count() as u64 } else { 1 };
        let id = Id { author: 1, counter: c };
        out.push(TextItem {
            tag: 0x0c,
            id: Some(id),
            left: Some(left),
            right: Some(Id::default()),
            deleted_length: Some(0),
            value: Some(TextValue { text: Str { encoding: 1, bytes: t.as_bytes().to_vec() }, format: (code != 0).then_some(code as u32), extra: vec![] }),
            extra: vec![],
        });
        left = Id { author: 1, counter: c + n - 1 };
        ends.push(left);
        c += n;
    }
    let entries = formats
        .iter()
        .map(|&(i, code)| FormatEntry { char_id: ends[i], timestamp: Some(Id { author: 1, counter: 90 + i as u64 }), format: Some(crate::lines::Format { style: Some(code), field2: None, field3: None, extra: vec![] }) })
        .collect();
    let rt = RootText {
        id: Some(Id::default()),
        text: Some(Text { items: Some(TextItems { items: out, inner_extra: vec![], extra: vec![] }), formats: Some(Formats { entries, inner_extra: vec![], extra: vec![] }), extra: vec![] }),
        pos: Some(Sub { v: [-468.0, 234.0], extra: vec![] }),
        width: Some(936.0),
        field5: None,
        extra: vec![],
    };
    let at = f.blocks.iter().rposition(|b| b.tag == crate::lines::tag::SCENE_TREE_MOVE).map_or(f.blocks.len(), |i| i + 1);
    f.blocks.insert(at, Block { tag: crate::lines::tag::ROOT_TEXT, version: 1, min_version: 1, extra_header: vec![], body: BlockBody::RootText(rt) });
}

/// `QUuid::toString(WithBraces)` of a key held in stored order (the canonical bytes reversed):
/// the string FUN_140aae5a0 gives an inline object's item.
pub fn braced(key: &[u8; 16]) -> String {
    let mut c = *key;
    c.reverse();
    let h: String = c.iter().map(|b| format!("{b:02x}")).collect();
    format!("{{{}-{}-{}-{}-{}}}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// The item's bounding rect: the transform's mapRect of the unit rect (left, top, right,
/// bottom).
pub fn bounds(g: &Geometry) -> (f64, f64, f64, f64) {
    let pts = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| (g[0] * x + g[2] * y + g[4], g[1] * x + g[3] * y + g[5]));
    let f = |sel: fn(&(f64, f64)) -> f64, pick: fn(f64, f64) -> f64, init| pts.iter().map(sel).fold(init, pick);
    (f(|p| p.0, f64::min, f64::MAX), f(|p| p.1, f64::min, f64::MAX), f(|p| p.0, f64::max, f64::MIN), f(|p| p.1, f64::max, f64::MIN))
}

fn qt(g: &Geometry) -> Transform {
    Transform::from_row(g[0] as f32, g[1] as f32, g[2] as f32, g[3] as f32, g[4] as f32, g[5] as f32)
}

/// FUN_1409a8d90 onto `tile`: `item` then the scene-to-tile `xf` (anchor offset already in
/// it), smooth sampling, antialiased edges, opacity 1, source-over. Without a picture, the
/// placeholder (images.md 1.6).
pub fn draw(tile: &mut Canvas, xf: Xform, item: &Geometry, pic: Option<&Pixmap>) {
    let mut bytes: Vec<u8> = tile.px.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]).collect();
    {
        let Some(mut pm) = PixmapMut::from_bytes(&mut bytes, tile.w as u32, tile.h as u32) else { return };
        let world = Transform::from_row(xf.m11 as f32, 0.0, 0.0, xf.m22 as f32, xf.dx as f32, xf.dy as f32).pre_concat(qt(item));
        let unit = Rect::from_xywh(-0.5, -0.5, 1.0, 1.0).unwrap();
        match pic {
            Some(p) => image_rect(&mut pm, world, unit, p),
            None => placeholder(&mut pm, world, item),
        }
    }
    for (o, c) in tile.px.iter_mut().zip(bytes.chunks_exact(4)) {
        *o = 0xff000000 | u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
    }
}

/// QPainter::drawImage(QRectF, QImage): the whole picture stretched over `r`.
fn image_rect(pm: &mut PixmapMut, world: Transform, r: Rect, p: &Pixmap) {
    image_rect_aa(pm, world, r, p, true);
}

fn image_rect_aa(pm: &mut PixmapMut, world: Transform, r: Rect, p: &Pixmap, aa: bool) {
    let s = Transform::from_row(r.width() / p.width() as f32, 0.0, 0.0, r.height() / p.height() as f32, r.x(), r.y());
    let paint = Paint {
        shader: Pattern::new(p.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, s),
        anti_alias: aa,
        ..Default::default()
    };
    pm.fill_rect(r, &paint, world, None);
}

/// A root text inline picture (images.md 4) onto `tile`: QTextImageHandler::drawObject's
/// drawPixmap(rect, pixmap, pixmap.rect()) over the object rect (x, y, w, h) in scene units,
/// under the scene-to-tile `xf`. FUN_14093bb80 turns on SmoothPixmapTransform before the
/// layout draws and Antialiasing only afterwards for the list markers, so the picture is
/// filtered and its edges are not antialiased.
pub fn draw_inline(tile: &mut Canvas, xf: Xform, rect: (f64, f64, f64, f64), pic: &Pixmap) {
    let Some(r) = Rect::from_xywh(rect.0 as f32, rect.1 as f32, rect.2 as f32, rect.3 as f32) else { return };
    let mut bytes: Vec<u8> = tile.px.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]).collect();
    {
        let Some(mut pm) = PixmapMut::from_bytes(&mut bytes, tile.w as u32, tile.h as u32) else { return };
        let world = Transform::from_row(xf.m11 as f32, 0.0, 0.0, xf.m22 as f32, xf.dx as f32, xf.dy as f32);
        image_rect_aa(&mut pm, world, r, pic, false);
    }
    for (o, c) in tile.px.iter_mut().zip(bytes.chunks_exact(4)) {
        *o = 0xff000000 | u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
    }
}

/// An inline picture's rect (x, y, w, h) as an item geometry (the unit square mapped onto it),
/// for the exporters' image paths.
pub fn rect_geometry(r: (f64, f64, f64, f64)) -> Geometry {
    [r.2, 0.0, 0.0, r.3, r.0 + r.2 / 2.0, r.1 + r.3 / 2.0]
}

fn placeholder(pm: &mut PixmapMut, world: Transform, item: &Geometry) {
    // drawRects with a cosmetic 1-pixel black pen: the outline is mapped, then stroked in
    // device pixels.
    let mut pts = [tiny_skia::Point::from_xy(-0.5, -0.5), tiny_skia::Point::from_xy(0.5, -0.5), tiny_skia::Point::from_xy(0.5, 0.5), tiny_skia::Point::from_xy(-0.5, 0.5)];
    world.map_points(&mut pts);
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].x, pts[0].y);
    pts[1..].iter().for_each(|p| pb.line_to(p.x, p.y));
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(0, 0, 0, 255);
        paint.anti_alias = true;
        let st = Stroke { width: 1.0, line_cap: LineCap::Square, line_join: LineJoin::Bevel, ..Default::default() };
        pm.stroke_path(&path, &paint, &st, Transform::identity(), None);
    }
    let Some(icon) = missing_icon() else { return };
    // 48 x 48 scene units whatever the item's scale, shrunk to fit with its aspect kept.
    let (mut w, mut h) = (48.0 / item[0].hypot(item[1]), 48.0 / item[2].hypot(item[3]));
    if w > 1.0 || h > 1.0 {
        let k = (1.0 / w).min(1.0 / h);
        (w, h) = (w * k, h * k);
    }
    if let Some(r) = Rect::from_xywh((-w * 0.5) as f32, (-h * 0.5) as f32, w as f32, h as f32) {
        image_rect(pm, world, r, icon);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The writer's vertices (FUN_1409a9720) for a w x h rect at (x, y), unrotated.
    pub(crate) fn value(key: [u8; 16], x: f32, y: f32, w: f32, h: f32) -> ImageValue {
        ImageValue {
            key,
            verts: vec![[x, y, 0.0, 0.0], [x + w, y, 1.0, 0.0], [x + w, y + h, 1.0, 1.0], [x, y + h, 0.0, 1.0]],
            indices: vec![0, 1, 2, 2, 3, 0],
        }
    }

    #[test]
    fn geometry_follows_the_reader() {
        let g = geometry(&value([0; 16], 10.0, 20.0, 100.0, 50.0)).unwrap();
        assert_eq!(g, [100.0, 0.0, 0.0, 50.0, 60.0, 45.0]);
        // The other diagonal, triangles swapped: still a rectangle.
        let mut v = value([0; 16], 0.0, 0.0, 4.0, 4.0);
        v.indices = vec![1, 2, 3, 0, 1, 3];
        assert!(geometry(&v).is_ok());
        let err = |v: &ImageValue| geometry(v).unwrap_err().to_string();
        let mut v = value([0; 16], 0.0, 0.0, 4.0, 4.0);
        v.indices.pop();
        assert_eq!(err(&v), "Expected 4 points and 2 triangles");
        let mut v = value([0; 16], 0.0, 0.0, 4.0, 4.0);
        v.verts[1][2] = 0.5;
        assert!(err(&v).starts_with("Points need"));
        let mut v = value([0; 16], 0.0, 0.0, 4.0, 4.0);
        v.indices = vec![0, 1, 2, 0, 1, 3];
        assert_eq!(err(&v), "Provided triangles need to form a rectangle");
        let mut v = value([0; 16], 0.0, 0.0, 4.0, 4.0);
        v.verts[3][0] = 1.0;
        assert_eq!(err(&v), "Opposing sides are not equal and parallel");
        // A parallelogram with equal opposite sides but no right angle.
        let v = ImageValue { key: [0; 16], verts: vec![[0.0, 0.0, 0.0, 0.0], [4.0, 0.0, 1.0, 0.0], [5.0, 4.0, 1.0, 1.0], [1.0, 4.0, 0.0, 1.0]], indices: vec![0, 1, 2, 2, 3, 0] };
        assert_eq!(err(&v), "The rectangle does not have right angles");
    }

    #[test]
    fn value_and_table_round_trip() {
        let id = crate::lines::Id { author: 1, counter: 7 };
        let v = value([5; 16], 1.0, 2.0, 3.0, 4.0);
        assert_eq!(ImageValue::read(&v.write(id, id)).unwrap(), v);
        let t = vec![([5u8; 16], "abc.png".to_string())];
        assert_eq!(crate::lines::images_table(&crate::lines::write_images_table(&t, id)).unwrap(), t);
    }

    fn stored_table(bytes: &[u8]) -> Vec<[u8; 16]> {
        let f = crate::lines::File::read(&crate::lines::store::write(&crate::lines::File::read(bytes).unwrap()).unwrap()).unwrap();
        f.blocks
            .iter()
            .find_map(|b| match &b.body {
                crate::lines::BlockBody::Raw(t) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => Some(crate::lines::images_table(t).unwrap().into_iter().map(|e| e.0).collect()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// pruneImageTable in the writer: entries an image item or an inline object references
    /// stay, others go; a table the prune empties is still written (the writer tests
    /// FUN_140a27710's optional, G:1718828).
    #[test]
    fn the_store_drops_unreferenced_table_entries() {
        let (a, b, c) = ([0xa; 16], [0xb; 16], [0xc; 16]);
        let table: Vec<_> = [a, b, c].iter().map(|k| (*k, format!("{:02x}.png", k[0]))).collect();
        let mut f = crate::lines::File::read(&page_with(&table, &[value(a, 0.0, 0.0, 10.0, 10.0)])).unwrap();
        crate::images::add_root_text(&mut f, &[("x", 0), (&braced(&b), -1), ("y", 0)], &[]);
        assert_eq!(stored_table(&f.write()), [a, b]);
        // A deleted inline object does not keep its entry.
        if let Some(crate::lines::BlockBody::RootText(rt)) = f.blocks.iter_mut().map(|b| &mut b.body).find(|b| matches!(b, crate::lines::BlockBody::RootText(_))) {
            rt.text.as_mut().unwrap().items.as_mut().unwrap().items[1].deleted_length = Some(1);
        }
        assert_eq!(stored_table(&f.write()), [a]);
        // Nothing referenced: an empty table.
        let empty = crate::lines::File::read(&crate::lines::store::write(&crate::lines::File::read(&page_with(&table, &[])).unwrap()).unwrap()).unwrap();
        assert!(empty.blocks.iter().any(|b| b.tag == crate::lines::tag::SCENE_IMAGES_TABLE));
        assert_eq!(stored_table(&page_with(&table, &[])), Vec::<[u8; 16]>::new());
    }

    /// The prune works on what is written; the scene keeps its table, so undoing a delete after
    /// a store writes the entry again (the app prunes a copy, G:1718828).
    #[test]
    fn delete_store_undo_store_keeps_the_entry() {
        let a = [0xa; 16];
        let bytes = page_with(&[(a, "a.png".into())], &[value(a, 0.0, 0.0, 10.0, 10.0)]);
        let mut s = crate::sceneedit::PageScene::load(&bytes, &[0x22; 16]).unwrap();
        let (layer, id) = (crate::lines::Id { author: 0, counter: 11 }, crate::lines::Id { author: 1, counter: 30 });
        let gone = s.delete(layer, id).expect("the image item");
        assert!(stored_table(&s.write()).is_empty());
        s.reinsert(layer, &mut [gone]);
        assert_eq!(stored_table(&s.write()), [a]);
    }

    /// pasteText's SceneInlineImageInsertAction on a scene: tick A for the object, then B and
    /// C for the table entry, whose field 2 is the absent rect (FUN_1409fa190); the written
    /// page keeps the entry because the text references it, and the editor has the picture.
    #[test]
    fn a_pasted_inline_picture_enters_text_and_table() {
        let bytes = page_with_text(&[], &[("ab", 0)], &[]);
        let mut s = crate::sceneedit::PageScene::load(&bytes, &[0x22; 16]).unwrap();
        let pic = place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
        let p = place::Persisted { key: [5; 16], name: "x.png".into(), size: (2, 1), pic };
        let c0 = s.clock;
        assert!(s.insert_inline_image(1, &p).is_some());
        assert_eq!(s.clock, c0 + 3);
        let t = s.images_table().unwrap();
        assert_eq!(crate::lines::images_table(t).unwrap(), [([5; 16], "x.png".to_string())]);
        assert!(t.ends_with(&[0x2c, 2, 0, 0, 0, 0x11, 0]), "{t:02x?}");
        assert_eq!(stored_table(&s.write()), [[5; 16]]);
        let f = crate::lines::File::read(&s.write()).unwrap();
        let rt = f.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::RootText(rt) => Some(rt),
            _ => None,
        });
        let d = crate::text::Doc::from_root(rt.unwrap(), &|_| [0x22; 16]);
        assert_eq!(d.image_keys(), [[5; 16]]);
        assert!(s.with_text(|t| t.pictures.contains_key(&[5; 16])).unwrap());
    }

    /// A floating picture's table entry (persist FUN_14094c420 -> FUN_140a277d0, written by
    /// FUN_1409ec960) has the inline entry's shape: field 2 is always there, and differs only
    /// in its timestamp, which persist zeroes (0:0) where SceneInlineImageInsertAction ticks.
    /// place_image takes four ticks, none for the rect. No page the app or the tablet wrote
    /// with a picture is in the repo, so the bytes are built from the writer's calls.
    #[test]
    fn a_floating_picture_entry_has_the_inline_entry_shape() {
        fn sub(tag: u8, body: &[u8]) -> Vec<u8> {
            [&[tag][..], &(body.len() as u32).to_le_bytes(), body].concat()
        }
        // FUN_1409ec960's entry: key, field 1 (FUN_1409fa800: ID, string), field 2
        // (FUN_1409fa190: ID, the optional's flag 0).
        fn entry(key: [u8; 16], name_ts: u64, rect: &[u8]) -> Vec<u8> {
            let name = [&[0x1f, 1, name_ts as u8][..], &sub(0x2c, &[&[5u8, 1][..], b"x.png"].concat())].concat();
            let rect = [rect, &sub(0x2c, &[0x11, 0])].concat();
            sub(0x0c, &[&key[..], &sub(0x1c, &name), &sub(0x2c, &rect)].concat())
        }
        let pic = place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
        let p = place::Persisted { key: [5; 16], name: "x.png".into(), size: (2, 1), pic };
        let page = page_with_text(&[], &[("ab", 0)], &[]);
        let mut floating = crate::sceneedit::PageScene::load(&page, &[0x22; 16]).unwrap();
        let c0 = floating.clock;
        assert!(c0 < 0x70, "one-byte counters below");
        floating.place_image(crate::lines::Id { author: 0, counter: 11 }, &p, (0.0, 0.0)).unwrap();
        assert_eq!(floating.clock, c0 + 4, "table entry, field 2, key, insert");
        let want = sub(0x1c, &[&[1u8][..], &entry(p.key, c0 + 1, &[0x1f, 0, 0])].concat());
        assert_eq!(floating.images_table().unwrap(), want);
        let f = crate::lines::File::read(&floating.write()).unwrap();
        let stored = f.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::Raw(t) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => Some(t.clone()),
            _ => None,
        });
        assert_eq!(stored, Some(want), "as stored");
        // The inline path: object tick A, name B, rect C (FUN_140a46990). Its rect and flag
        // come from the action (FUN_14092fa60's last argument, pasteText's caller); rmclient
        // writes them absent, as a_pasted_inline_picture_enters_text_and_table asserts.
        let mut inline = crate::sceneedit::PageScene::load(&page, &[0x22; 16]).unwrap();
        inline.insert_inline_image(1, &p).unwrap();
        let want = sub(0x1c, &[&[1u8][..], &entry(p.key, c0 + 2, &[0x1f, 1, c0 as u8 + 3])].concat());
        assert_eq!(inline.images_table().unwrap(), want);
    }

    /// A paste into a checkbox tree leaves the checkbox manager nothing for the next edit
    /// (text-mode.md B.4.6). The room's newlines carry no format state and become Paragraph,
    /// so no record changes here; insert_image_in_text stages them through Editor::stage all
    /// the same, as the inline insert does.
    #[test]
    fn a_picture_pasted_in_a_checkbox_tree_leaves_no_upkeep_behind() {
        use crate::textedit::{Editor, ParagraphStyle};
        if crate::text::paragraph_pitch().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let cb = |indent: u32, st: u32| ParagraphStyle { kind: 3, props: indent | 1 << 4 | st << 8 };
        let mut ed = Editor::open_page(None, false, &[5; 16]).unwrap();
        assert!(ed.ensure_root());
        ed.insert(0, "Task\nsub", (false, false)).unwrap();
        ed.set_paragraph_style(0, 0, cb(0, 1)).unwrap();
        ed.set_paragraph_style(5, 5, cb(1, 3)).unwrap();
        let bytes = ed.write_page().unwrap();
        let layer = crate::sceneedit::PageScene::load(&bytes, &[0x22; 16]).unwrap().current_layer().unwrap();
        let pic = place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
        let p = place::Persisted { key: [5; 16], name: "x.png".into(), size: (2000, 1000), pic };
        for pos in [5, 8, 0] {
            let mut s = crate::sceneedit::PageScene::load(&bytes, &[0x22; 16]).unwrap();
            s.insert_image_in_text(layer, &p, pos).unwrap();
            assert!(s.with_text(|t| t.take_nested().is_empty() && t.flush_pending().is_none()).unwrap(), "pos {pos}: nothing left for the next edit");
            let styles = s.with_text(|t| t.paragraphs().into_iter().map(|p| p.1).filter(|st| st.kind == 3).collect::<Vec<_>>()).unwrap();
            assert_eq!(styles, [cb(0, 1), cb(1, 3)], "pos {pos}: the tree keeps its states");
        }
    }

    /// insertImageAsSceneItem in text mode (FUN_14042ca90): the picture scaled to the text
    /// width, its top 50 below the middle of a room of Paragraph newlines typed at the cursor
    /// (FUN_140a4ed10), anchored in mode 2 (FUN_14096ca70: a new Vertical group on a
    /// character of the room, the manager's threshold), the ticks in the app's order, the
    /// style after the room given back, the cursor after the newlines, and one undo step
    /// taking back the text, the item and the group. Needs the app's fonts.
    #[test]
    fn a_picture_pasted_in_text_mode_goes_into_a_room_below_the_cursor() {
        use crate::textedit::ParagraphStyle;
        let Some(pitch) = crate::text::paragraph_pitch() else {
            eprintln!("skipped: no app fonts");
            return;
        };
        let title = ParagraphStyle::from_old(2);
        // (text items, paragraph formats, cursor, text around the newlines, restored): the end
        // of "ab" (a block end); inside "ab" (one more newline, the last new paragraph holds
        // "b"); an empty text (the room less the empty block's height, one more newline at
        // the end, the first block kept); the start of a Title "cd" (its first new paragraph
        // takes the Title key, then "cd" gets Title back).
        let cases: [(&[(&str, i32)], &[(usize, u8)], usize, &str, bool); 4] = [
            (&[("ab\ncd", 0)], &[], 2, "ab|\ncd", false),
            (&[("ab\ncd", 0)], &[], 1, "a|b\ncd", false),
            (&[], &[], 0, "|", false),
            (&[("ab\n", 0), ("cd", 0)], &[(0, 2)], 3, "ab\n|cd", true),
        ];
        for (items, formats, pos, shape, restored) in cases {
            let pic = place::Picture { w: 2, h: 1, rgba: vec![255; 8], alpha: false };
            let p = place::Persisted { key: [5; 16], name: "x.png".into(), size: (2000, 1000), pic };
            let mut s = crate::sceneedit::PageScene::load(&page_with_text(&[], items, formats), &[0x22; 16]).unwrap();
            let layer = crate::lines::Id { author: 0, counter: 11 };
            let before = s.with_text(|t| t.doc()).unwrap();
            let lay = before.layout().unwrap();
            let (bt, bb) = before.block_y(&lay, pos).unwrap();
            let len = before.char_count();
            let (_, start, end) = before.block_at(pos);
            let width = before.width;
            let c0 = s.clock;
            let crate::sceneedit::TextImage { acts, steps, cursor, placed } = s.insert_image_in_text(layer, &p, pos).unwrap();
            let scale = ((if width > 0.0 { width } else { 740.0 }) / 2000.0).min(1.0);
            let (w, h) = (2000.0 * scale, 1000.0 * scale);
            let room = h + 88.0;
            let n = if start == end && pos == start {
                ((room - (bb - bt)) / pitch).ceil() as usize
            } else {
                ((room / pitch).ceil() as usize) + usize::from(pos != start && pos != end)
            };
            let count = n + usize::from(pos == len);
            let (head, tail) = shape.split_once('|').unwrap();
            let text = s.with_text(|t| String::from_utf16_lossy(&t.units())).unwrap();
            assert_eq!(text, format!("{head}{}{tail}", "\n".repeat(count)), "pos {pos}");
            assert_eq!(cursor, pos + count);
            // Table entry, field 2, key; the newlines' IDs; one tick per paragraph styled;
            // the restore's tick; then the group (node, group item, anchor ID, type,
            // threshold) and the item.
            let paras = (n as i64 + i64::from(pos == end) - i64::from(pos != start || start == end)).max(0) as u64;
            let room_end = c0 + 3 + count as u64 + paras + u64::from(restored);
            assert_eq!(placed.len(), 1);
            let node = placed[0].parent;
            assert_eq!(node.counter, room_end + 1, "pos {pos}: a new group");
            let item = s.item(node, placed[0].ids[0]).unwrap().clone();
            let img = item.image.as_ref().unwrap();
            assert_eq!((img.change.counter, img.key_ts.counter), (c0 + 2, c0 + 3));
            assert_eq!(item.id.counter, room_end + 6, "pos {pos}");
            assert_eq!(s.clock, item.id.counter);
            assert_eq!(s.live(layer).filter(|n| n.image.is_some()).count(), 0, "not in the layer itself");
            assert_eq!(acts.len(), 2 + usize::from(restored), "insert, paragraph styles, restore");
            let (a, th) = s.node_anchor(node).unwrap();
            assert_eq!((a.kind, th.map(f32::to_bits)), (2, Some(crate::sceneedit::anchor::THRESHOLD.to_bits())), "Vertical, the manager's threshold");
            // Anchored on a character of the room (the picture's centre of gravity is in it).
            let d = s.with_text(|t| t.doc()).unwrap();
            let at = d.index_of(a.id).unwrap();
            assert!((pos as i64..=(pos + count) as i64).contains(&at), "pos {pos}: anchored at {at}");
            // The scaled picture with its top at 0, moved down into the room's middle + 50.
            let r = s.bounds(&placed).unwrap();
            assert!((r.0 + w * 0.5).abs() < 1e-6 && (r.2 - w).abs() < 1e-6 && (r.3 - h).abs() < 1e-6, "pos {pos}: {r:?}");
            let d = s.with_text(|t| t.doc()).unwrap();
            let lay = d.layout().unwrap();
            let (t0, b0) = d.block_y(&lay, pos).unwrap();
            let above = if pos == start { t0 } else { b0 };
            let idx = pos + n + usize::from(pos == end);
            let gap = (d.block_y(&lay, idx).unwrap().0 - above - room).max(0.0);
            assert!((r.1 - (above + gap * 0.5 + 50.0)).abs() < 1e-6, "pos {pos}: {r:?} {above} {gap}");
            // As stored: the room's paragraphs are Paragraph, the text after it keeps Title.
            let back = crate::sceneedit::PageScene::load(&s.write(), &[0x22; 16]).unwrap();
            if restored {
                let mut back = back;
                let styles = back.with_text(|t| t.paragraphs()).unwrap();
                assert_eq!(styles.first().map(|x| x.1), Some(ParagraphStyle::PLAIN));
                assert_eq!(styles[1].1, ParagraphStyle::PARAGRAPH, "the Title key now Paragraph");
                assert_eq!(styles.last().unwrap(), &(idx, title));
            }
            // One undo step takes back the text and the item.
            let mut stack: crate::undo::Stack<crate::sceneedit::PageScene> = crate::undo::Stack::new();
            let m = stack.mark();
            for a in acts {
                stack.push(Box::new(crate::sceneedit::TextEdit::new(a)), &mut s);
            }
            for a in steps {
                stack.push(a, &mut s);
            }
            stack.fold(m);
            let written = s.write();
            stack.undo(&mut s);
            assert_eq!(s.with_text(|t| String::from_utf16_lossy(&t.units())).unwrap(), format!("{head}{tail}"));
            assert_eq!(s.live(node).count(), 0, "pos {pos}: the picture gone");
            assert_eq!(s.parents_now().get(&node), Some(&crate::lines::Id::default()), "pos {pos}: the group detached");
            // Redo puts the text, the group and the picture back.
            stack.redo(&mut s);
            assert_eq!(s.live(node).filter(|n| n.image.is_some()).count(), 1);
            assert_eq!(s.parents_now().get(&node), Some(&layer));
            assert!(written.len() <= s.write().len());
        }
    }

    /// A page whose text has an inline picture on disk: the scene lays it out and draws it
    /// (the view, thumbnails and exports go through RootText::draw or its images). Needs the
    /// app's fonts.
    #[test]
    fn the_scene_draws_a_loaded_inline_picture() {
        if crate::text::fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rmclient-inlineimg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let red = image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]));
        red.save(dir.join("r.png")).unwrap();
        let k = [7; 16];
        let bytes = page_with_text(&[(k, "r.png".into())], &[("a\n", 0), (&braced(&k), -1)], &[]);
        let f = crate::lines::File::read(&bytes).unwrap();
        let sc = crate::scene::Scene::from_file_at(&f, Some(dir.clone()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = sc.text.as_ref().expect("text");
        assert_eq!(rt.images.len(), 1);
        let (x, y, w, h) = rt.images[0].1;
        assert_eq!((w, h), (936.0, 468.0));
        let mut c = crate::ink::Canvas::new(1404, 1872, 0xffffffff);
        let xf = crate::ink::Xform { m11: 1.0, m22: 1.0, dx: 702.0, dy: 0.0 };
        rt.draw(&mut c, xf);
        let px = c.px[((y + h / 2.0) as usize) * 1404 + (x + 702.0 + w / 2.0) as usize];
        assert_eq!(px & 0xffffff, 0xff0000, "{px:08x}");
        // Without the folder the object is empty and nothing is drawn.
        assert!(crate::scene::Scene::from_file(&f).text.unwrap().images.is_empty());
    }

    /// An item the walk cannot read keeps the whole table (UX-FIX on prune_table).
    #[test]
    fn an_unreadable_image_item_keeps_the_table() {
        let (a, b) = ([0xa; 16], [0xb; 16]);
        let mut f = crate::lines::File::read(&page_with(&[(a, "a.png".into()), (b, "b.png".into())], &[value(a, 0.0, 0.0, 1.0, 1.0)])).unwrap();
        for blk in &mut f.blocks {
            if let crate::lines::BlockBody::Item(i) = &mut blk.body
                && let Some(crate::lines::Sub { v: crate::lines::ItemValue::Raw { kind: 7, bytes }, .. }) = &mut i.value
            {
                bytes.truncate(3);
            }
        }
        let t = f.blocks.iter().find_map(|b| match &b.body {
            crate::lines::BlockBody::Raw(t) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => Some(t.clone()),
            _ => None,
        });
        assert_eq!(prune_table(&f, &t.clone().unwrap()), t.unwrap());
    }

    #[test]
    fn draws_the_picture_over_its_rect() {
        let mut p = Pixmap::new(2, 2).unwrap();
        p.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let mut c = Canvas::new(40, 40, 0xffffff);
        let g = geometry(&value([0; 16], 10.0, 10.0, 20.0, 20.0)).unwrap();
        draw(&mut c, Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 }, &g, Some(&p));
        assert_eq!(c.px[20 * 40 + 20] & 0xffffff, 0xff0000);
        assert_eq!(c.px[5 * 40 + 5] & 0xffffff, 0xffffff);
        assert_eq!(c.px[35 * 40 + 35] & 0xffffff, 0xffffff);
    }

    #[test]
    fn missing_picture_draws_the_outline() {
        let mut c = Canvas::new(240, 240, 0xffffff);
        let g = geometry(&value([0; 16], 10.0, 10.0, 200.0, 200.0)).unwrap();
        draw(&mut c, Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 }, &g, None);
        // The cosmetic pen centred on x = 10 covers the pixel column 9.5..10.5 in halves.
        assert_ne!(c.px[110 * 240 + 10] & 0xffffff, 0xffffff);
        assert_eq!(c.px[110 * 240 + 40] & 0xffffff, 0xffffff, "inside stays clear away from the icon");
    }

    #[test]
    fn the_sidebar_icons_draw_and_the_cog_keeps_its_hole() {
        // Needs the app's resources (scripts/extract.sh); without them the sidebar has none.
        let Some(_) = crate::text::resources_dir() else { return };
        for name in ["my_files", "notebook", "document", "ebook", "star", "tag", "trashcan", "cog"] {
            let pm = ark_icon(name, 48, [0, 0, 0, 255]).unwrap_or_else(|| panic!("{name}"));
            assert!(pm.pixels().iter().any(|p| p.alpha() == 255), "{name} draws");
        }
        // cog: a 49 x 48 even-odd ring, so the centre of the gear is a hole.
        let pm = ark_icon("cog", 48, [0, 0, 0, 255]).unwrap();
        assert_eq!(pm.pixel(24, 24).unwrap().alpha(), 0);
    }

    #[test]
    fn the_apps_hwc_icon_draws_inside_its_square() {
        // Needs the app's resources (scripts/extract.sh), as the bar does; without them the
        // bar shows no icon.
        let Some(_) = crate::text::resources_dir() else { return };
        let pm = ark_icon("hwc", 24, [255, 255, 255, 255]).expect("hwc icon");
        let inked = pm.pixels().iter().filter(|p| p.alpha() > 128).count();
        assert!(inked > 40 && inked < 24 * 24 / 2, "{inked} pixels inked");
        assert!(ark_icon("no-such-icon", 24, [0; 4]).is_none());
    }
}
