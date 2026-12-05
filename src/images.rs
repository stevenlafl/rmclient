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
use tiny_skia::{FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pattern, Pixmap, PixmapMut, Rect, SpreadMode, Stroke, Transform};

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
    ICON.get_or_init(|| {
        let svg = std::fs::read_to_string(crate::text::resources_dir()?.join("images/missing_image.svg")).ok()?;
        let d = svg.split(" d=\"").nth(1)?.split('"').next()?;
        let path = svg_path(d)?;
        let mut pm = Pixmap::new(48, 48)?;
        let mut paint = Paint::default();
        paint.set_color_rgba8(0, 0, 0, 255);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        Some(pm)
    })
    .as_ref()
}

/// An `:/ark/icons/<name>` icon (filled paths with absolute commands, nonzero or `evenodd`)
/// drawn `px` square in `rgba`, its width x height kept in proportion and centred, as an Image
/// with PreserveAspectFit draws it (cog is 49 x 48). None without the app's resources or for
/// another shape.
pub fn ark_icon(name: &str, px: u32, rgba: [u8; 4]) -> Option<Pixmap> {
    let svg = std::fs::read_to_string(crate::text::resources_dir()?.join("ark/icons").join(name)).ok()?;
    let attr = |tag: &str, key: &str| -> Option<f32> { tag.split(&format!(" {key}=\"")).nth(1)?.split('"').next()?.parse().ok() };
    let head = svg.split('>').next()?;
    let (w, h) = (attr(head, "width").unwrap_or(48.0), attr(head, "height").unwrap_or(48.0));
    let mut pm = Pixmap::new(px, px)?;
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    paint.anti_alias = true;
    let s = px as f32 / w.max(h);
    let t = Transform::from_row(s, 0.0, 0.0, s, (px as f32 - w * s) / 2.0, (px as f32 - h * s) / 2.0);
    for el in svg.split("<path").skip(1) {
        let el = el.split('>').next()?;
        let path = svg_path(el.split(" d=\"").nth(1)?.split('"').next()?)?;
        let rule = if el.contains("fill-rule=\"evenodd\"") { FillRule::EvenOdd } else { FillRule::Winding };
        pm.fill_path(&path, &paint, rule, t, None);
    }
    Some(pm)
}

/// SVG path data with absolute M, L, H, V, C and Z (all missing_image.svg uses).
fn svg_path(d: &str) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let mut toks = Vec::new();
    let mut num = String::new();
    let flush = |num: &mut String, toks: &mut Vec<Result<f32, char>>| {
        if !num.is_empty() {
            toks.push(Ok(num.parse().unwrap_or(0.0)));
            num.clear();
        }
    };
    for c in d.chars() {
        match c {
            'A'..='Z' | 'a'..='z' => {
                flush(&mut num, &mut toks);
                toks.push(Err(c));
            }
            '-' if !num.is_empty() && !num.ends_with('e') => {
                flush(&mut num, &mut toks);
                num.push(c);
            }
            '.' if num.contains('.') => {
                flush(&mut num, &mut toks);
                num.push(c);
            }
            ' ' | ',' | '\n' | '\t' => flush(&mut num, &mut toks),
            _ => num.push(c),
        }
    }
    flush(&mut num, &mut toks);
    let (mut cmd, mut i, mut cur) = ('M', 0, (0.0f32, 0.0f32));
    let n = |i: &mut usize| -> Option<f32> {
        let v = toks.get(*i)?.ok()?;
        *i += 1;
        Some(v)
    };
    while i < toks.len() {
        if let Err(c) = toks[i] {
            cmd = c;
            i += 1;
            if c == 'Z' || c == 'z' {
                pb.close();
                continue;
            }
        }
        match cmd {
            'M' => {
                cur = (n(&mut i)?, n(&mut i)?);
                pb.move_to(cur.0, cur.1);
                cmd = 'L';
            }
            'L' => {
                cur = (n(&mut i)?, n(&mut i)?);
                pb.line_to(cur.0, cur.1);
            }
            'H' => {
                cur.0 = n(&mut i)?;
                pb.line_to(cur.0, cur.1);
            }
            'V' => {
                cur.1 = n(&mut i)?;
                pb.line_to(cur.0, cur.1);
            }
            'C' => {
                let (a, b, c, d, e, f) = (n(&mut i)?, n(&mut i)?, n(&mut i)?, n(&mut i)?, n(&mut i)?, n(&mut i)?);
                pb.cubic_to(a, b, c, d, e, f);
                cur = (e, f);
            }
            _ => return None,
        }
    }
    pb.finish()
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
/// script; placing images in the app's own way is not built.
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
    let s = Transform::from_row(r.width() / p.width() as f32, 0.0, 0.0, r.height() / p.height() as f32, r.x(), r.y());
    let paint = Paint {
        shader: Pattern::new(p.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, s),
        anti_alias: true,
        ..Default::default()
    };
    pm.fill_rect(r, &paint, world, None);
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
    fn svg_path_parses_the_icon_commands() {
        let p = svg_path("M44.9785 42.8574L42.8574 44.9785L3 5.12109ZM6 12.3594V26.083H14C1 2 3 4 5 6Z").unwrap();
        let b = p.bounds();
        assert_eq!((b.left(), b.top()), (1.0, 2.0));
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
