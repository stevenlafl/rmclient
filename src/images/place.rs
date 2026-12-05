//! Image items as the app holds them in memory (SceneImageItem: a rect and a QTransform, both
//! f64, docs/traces/images.md 1.1), their writer, their hit tests, and placing a new picture on
//! a page: the resource file and the item that names it (createPersistedSceneImageItem
//! FUN_14043c3c0, FUN_14094c420, compressIfNeeded FUN_140a4dce0; docs/traces/images.md 5).

use super::Geometry;
use crate::lines::{Id, ImageValue};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::sync::Arc;

/// QTransform's TransformationType, as `type()` classifies an affine matrix (qFuzzyIsNull,
/// |x| <= 1e-12): the type picks the arithmetic of map, mapRect and operator*.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
enum Tx {
    None,
    Translate,
    Scale,
    Rotate,
    Shear,
}

fn fuzzy_null(x: f64) -> bool {
    x.abs() <= 1e-12
}

fn kind(m: &Geometry) -> Tx {
    if !fuzzy_null(m[1]) || !fuzzy_null(m[2]) {
        return if fuzzy_null(m[0] * m[2] + m[1] * m[3]) { Tx::Rotate } else { Tx::Shear };
    }
    if !fuzzy_null(m[0] - 1.0) || !fuzzy_null(m[3] - 1.0) {
        return Tx::Scale;
    }
    if !fuzzy_null(m[4]) || !fuzzy_null(m[5]) {
        return Tx::Translate;
    }
    Tx::None
}

pub const IDENTITY: Geometry = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// QTransform::operator*: `a` then `b`, with Qt's per-type arithmetic.
pub fn mul(a: &Geometry, b: &Geometry) -> Geometry {
    let (ta, tb) = (kind(a), kind(b));
    if tb == Tx::None {
        return *a;
    }
    if ta == Tx::None {
        return *b;
    }
    match if ta > tb { ta } else { tb } {
        Tx::None => IDENTITY,
        Tx::Translate => [1.0, 0.0, 0.0, 1.0, a[4] + b[4], a[5] + b[5]],
        Tx::Scale => [a[0] * b[0], 0.0, 0.0, a[3] * b[3], a[4] * b[0] + b[4], a[5] * b[3] + b[5]],
        Tx::Rotate | Tx::Shear => [
            a[0] * b[0] + a[1] * b[2],
            a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2],
            a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4],
            a[4] * b[1] + a[5] * b[3] + b[5],
        ],
    }
}

/// QTransform::map(QPointF).
pub fn map(m: &Geometry, p: (f64, f64)) -> (f64, f64) {
    match kind(m) {
        Tx::None => p,
        Tx::Translate => (p.0 + m[4], p.1 + m[5]),
        Tx::Scale => (m[0] * p.0 + m[4], m[3] * p.1 + m[5]),
        _ => (m[0] * p.0 + m[2] * p.1 + m[4], m[1] * p.0 + m[3] * p.1 + m[5]),
    }
}

/// QTransform::mapRect(QRectF), as (x, y, w, h).
pub fn map_rect(m: &Geometry, r: [f64; 4]) -> [f64; 4] {
    match kind(m) {
        Tx::None => r,
        Tx::Translate => [r[0] + m[4], r[1] + m[5], r[2], r[3]],
        Tx::Scale => {
            let (mut x, mut y, mut w, mut h) = (m[0] * r[0] + m[4], m[3] * r[1] + m[5], m[0] * r[2], m[3] * r[3]);
            if w < 0.0 {
                w = -w;
                x -= w;
            }
            if h < 0.0 {
                h = -h;
                y -= h;
            }
            [x, y, w, h]
        }
        _ => {
            let pts = [(r[0], r[1]), (r[0] + r[2], r[1]), (r[0] + r[2], r[1] + r[3]), (r[0], r[1] + r[3])].map(|p| map(m, p));
            let (mut x0, mut y0, mut x1, mut y1) = (pts[0].0, pts[0].1, pts[0].0, pts[0].1);
            for p in &pts[1..] {
                (x0, y0, x1, y1) = (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1));
            }
            [x0, y0, x1 - x0, y1 - y0]
        }
    }
}

/// QTransform::inverted for an affine matrix (None when it is singular).
fn inverted(m: &Geometry) -> Option<Geometry> {
    match kind(m) {
        Tx::None => Some(IDENTITY),
        Tx::Translate => Some([1.0, 0.0, 0.0, 1.0, -m[4], -m[5]]),
        Tx::Scale => {
            if fuzzy_null(m[0]) || fuzzy_null(m[3]) {
                return None;
            }
            Some([1.0 / m[0], 0.0, 0.0, 1.0 / m[3], -m[4] / m[0], -m[5] / m[3]])
        }
        _ => {
            let det = m[0] * m[3] - m[1] * m[2];
            if fuzzy_null(det) {
                return None;
            }
            let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
            Some([a, b, c, d, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * d)])
        }
    }
}

/// A decoded picture: straight RGBA, and whether its QImage format would have an alpha
/// channel (QImage::hasAlphaChannel, which picks PNG or JPEG in compressIfNeeded).
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub alpha: bool,
}

impl Picture {
    /// QImage::loadFromData with the format taken from the data (Qt's readers decode PNG with
    /// an alpha channel or a tRNS chunk, and GIF, ICO and the like as ARGB32; JPEG as RGB32).
    /// `auto_transform` is QImageReader::setAutoTransform (EXIF orientation applied).
    pub fn decode(bytes: &[u8], auto_transform: bool) -> Result<Picture> {
        use image::ImageDecoder;
        let fmt = image::guess_format(bytes)?;
        let mut dec = image::ImageReader::with_format(std::io::Cursor::new(bytes), fmt).into_decoder()?;
        let orient = if auto_transform { dec.orientation().ok() } else { None };
        let alpha = dec.color_type().has_alpha();
        let mut img = image::DynamicImage::from_decoder(dec)?;
        if let Some(o) = orient {
            img.apply_orientation(o);
        }
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        ensure!(w > 0 && h > 0, "empty image");
        Ok(Picture { w, h, rgba: rgba.into_raw(), alpha })
    }

    /// A local file as QImageReader(path) reads it (insertImageFileAsSceneItem with
    /// autoTransform on, the clipboard's file URL path with it off).
    pub fn from_file(path: &Path, auto_transform: bool) -> Result<Picture> {
        Picture::decode(&std::fs::read(path).with_context(|| path.display().to_string())?, auto_transform)
    }

    fn image(&self) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.w, self.h, self.rgba.clone()).expect("sized")
    }

    /// Premultiplied, for drawing and the opaque test.
    pub fn pixmap(&self) -> Option<tiny_skia::Pixmap> {
        let mut data = self.rgba.clone();
        for px in data.chunks_exact_mut(4) {
            let a = u16::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
        tiny_skia::Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(self.w, self.h)?)
    }
}

/// QSize::scaled(3200 x 3200, KeepAspectRatio), FUN_140a4e5e0's bound, with integer division as
/// Qt does it.
fn fit(w: u32, h: u32) -> (u32, u32) {
    const MAX: u64 = 3200;
    if u64::from(w) <= MAX && u64::from(h) <= MAX {
        return (w, h);
    }
    let rw = MAX * u64::from(w) / u64::from(h);
    if rw <= MAX { (rw.max(1) as u32, MAX as u32) } else { (MAX as u32, (MAX * u64::from(h) / u64::from(w)).max(1) as u32) }
}

/// FUN_140a4e5e0: a picture over 3200 px on a side scaled down to fit, aspect kept
/// (QImage::scaled, SmoothTransformation). APPROX: a triangle filter stands in for Qt's smooth
/// scale.
fn bound(p: &Picture) -> Picture {
    let (w, h) = fit(p.w, p.h);
    if (w, h) == (p.w, p.h) {
        return p.clone();
    }
    let img = image::imageops::resize(&p.image(), w, h, image::imageops::FilterType::Triangle);
    Picture { w, h, rgba: img.into_raw(), alpha: p.alpha }
}

/// compressIfNeeded's limit: an encoding is taken when it is at most 3 MiB (`< 0x300001`).
const LIMIT: usize = 0x300000;
/// The JPEG qualities tried in turn (0x140d71880, five ints).
const QUALITIES: [u8; 5] = [90, 70, 50, 30, 20];

fn png(p: &Picture) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(&p.rgba, p.w, p.h, image::ExtendedColorType::Rgba8).ok()?;
    Some(out)
}

fn jpeg(rgb: &image::RgbImage, q: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(rgb).ok()?;
    Some(out)
}

use image::ImageEncoder;

/// The picture on white, as compressIfNeeded draws it into an RGB32 image filled with
/// Qt::white before the JPEG attempts (source-over).
fn on_white(p: &Picture) -> image::RgbImage {
    let mut out = image::RgbImage::new(p.w, p.h);
    for (o, s) in out.pixels_mut().zip(p.rgba.chunks_exact(4)) {
        let a = u32::from(s[3]);
        let c = |v: u8| ((u32::from(v) * a + 255 * (255 - a) + 127) / 255) as u8;
        *o = image::Rgb([c(s[0]), c(s[1]), c(s[2])]);
    }
    out
}

/// compressIfNeeded FUN_140a4dce0: the bounded picture as PNG when it has an alpha channel and
/// that PNG is at most 3 MiB ("png"); otherwise drawn on white and written as JPEG at 90, 70,
/// 50, 30 and 20 until one is at most 3 MiB, else the last attempt ("jpg"). None when nothing
/// was produced. APPROX (wire): the png and image crates stand in for Qt's libpng and libjpeg
/// writers, so the bytes, and the sizes the limit is tested on, differ from the app's.
pub fn compress(p: &Picture) -> Option<(Vec<u8>, &'static str)> {
    let p = bound(p);
    if p.alpha {
        if let Some(b) = png(&p).filter(|b| b.len() <= LIMIT) {
            log::debug!("compressIfNeeded: produced PNG {} bytes for image {} x {}", b.len(), p.w, p.h);
            return Some((b, "png"));
        }
    }
    let rgb = on_white(&p);
    let mut last = None;
    for (i, q) in QUALITIES.iter().enumerate() {
        if let Some(b) = jpeg(&rgb, *q) {
            if b.len() <= LIMIT {
                log::debug!("compressIfNeeded: produced JPEG (q={q}, iterations={}) {} bytes for image {} x {}", i + 1, b.len(), p.w, p.h);
                return Some((b, "jpg"));
            }
            last = Some(b);
        }
    }
    let b = last?;
    log::debug!("compressIfNeeded: tried {} JPEG quality levels without meeting size limit; returning last attempt", QUALITIES.len());
    Some((b, "jpg"))
}

/// FUN_140a4e6f0, the sanitize step: compressIfNeeded, then that encoding read back, with its
/// suffix. When nothing was produced or it does not decode, the bounded picture as is, "png".
pub fn sanitize(p: &Picture) -> (Picture, &'static str) {
    match compress(p).and_then(|(b, s)| Picture::decode(&b, false).ok().map(|d| (d, s))) {
        Some(x) => x,
        None => (bound(p), "png"),
    }
}

/// The resource file's bytes: QImage::save(buffer, suffix, -1), the sanitized picture encoded
/// again with the format's defaults (Qt's JPEG writer at quality 75). APPROX (wire): the
/// encoders are the png and image crates'.
fn save(p: &Picture, suffix: &str) -> Option<Vec<u8>> {
    match suffix {
        "png" => png(p),
        _ => jpeg(&on_white(p), 75),
    }
}

/// A random QUuid as the `.rm` stores it: QUuid::createUuid (version 4), its bytes in the
/// LittleEndian order every v6 UUID but the authors uses, which reverses all 16
/// (docs/app/lines-format.md, SceneImagesTable).
pub fn new_key() -> [u8; 16] {
    let mut b = *uuid::Uuid::new_v4().as_bytes();
    b.reverse();
    b
}

/// What FUN_14094c420 gives back: the table key, the stored file's name and the picture's size
/// as stored.
#[derive(Debug, Clone)]
pub struct Persisted {
    pub key: [u8; 16],
    pub name: String,
    pub size: (u32, u32),
    pub pic: Picture,
}

/// FUN_14094c420 up to the table: refuse a null picture ("Attempted to persist a null image"),
/// sanitize it, name it `<uuid>.<suffix>` (QUuid::createUuid, WithoutBraces), and store it
/// through persistResource FUN_1405b1c80 into `<library>/<doc>/<page>/<name>`: over 10 MiB is
/// refused, the folder is created, the page's stale resource marker
/// `<doc>/<page>.staleresources` set, then the file written. A second createUuid is the key.
/// The caller enters the key in the scene's table with a tick (FUN_140a277d0).
pub fn persist(library: &Path, doc: &str, page: &str, pic: &Picture) -> Result<Persisted> {
    ensure!(pic.w > 0 && pic.h > 0, "Attempted to persist a null image");
    let (clean, suffix) = sanitize(pic);
    let name = format!("{}.{suffix}", uuid::Uuid::new_v4().as_hyphenated());
    let bytes = save(&clean, suffix).context("Failed to persist image")?;
    if bytes.len() > 0xa0_0000 {
        bail!("Resource {name} in page {doc}/{page} is too large for saving");
    }
    let dir = super::resource_dir(library, doc, page);
    std::fs::create_dir_all(&dir).with_context(|| format!("Failed to create resource directory for page {doc}/{page}"))?;
    if !crate::pageedit::set_stale_marker(library, &format!("{doc}/{page}")) {
        bail!("Failed to set stale resource marker for page {doc}/{page}");
    }
    std::fs::write(dir.join(&name), &bytes).with_context(|| format!("Failed to save resource {name} in page {doc}/{page}"))?;
    Ok(Persisted { key: new_key(), name, size: (clean.w, clean.h), pic: clean })
}

/// A SceneImageItem's state (images.md 1.1): the key and its LWW change ID (+0x48, +0x58),
/// field 2 (+0xd0), the move ID (+0x20), the rect (+0x60) and transform (+0x80), and the
/// decoded picture its cache holds once loaded (+0xe0), which a clone carries along.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: [u8; 16],
    pub key_ts: Id,
    pub change: Id,
    pub move_id: Option<Id>,
    pub rect: [f64; 4],
    pub xf: Geometry,
    pub pic: Option<Arc<Picture>>,
}

impl Item {
    /// The reader FUN_1409a1b20: the unit square (-0.5, -0.5, 1, 1) under the transform the
    /// vertices give (FUN_1409a77e0). Fails as the reader does on a geometry it refuses.
    pub fn read(bytes: &[u8]) -> Result<Item> {
        let v = ImageValue::read(bytes)?;
        let xf = super::geometry(&v)?;
        let (key_ts, change, move_id) = crate::lines::image_ids(bytes)?;
        Ok(Item { key: v.key, key_ts, change, move_id, rect: [-0.5, -0.5, 1.0, 1.0], xf, pic: None })
    }

    /// createPersistedSceneImageItem's item: rect (-w/2, -h/2, w, h) in the stored picture's
    /// pixels, the identity transform.
    pub fn new(key: [u8; 16], key_ts: Id, change: Id, size: (u32, u32)) -> Item {
        let (w, h) = (f64::from(size.0), f64::from(size.1));
        Item { key, key_ts, change, move_id: None, rect: [-w * 0.5, -h * 0.5, w, h], xf: IDENTITY, pic: None }
    }

    /// FUN_1409a9720: the rect's corners top left, top right, bottom right, bottom left mapped
    /// by the transform, as f32, with u, v (0, 0), (1, 0), (1, 1), (0, 1).
    pub fn value(&self) -> ImageValue {
        let [x, y, w, h] = self.rect;
        let corners = [((x, y), (0.0, 0.0)), ((x + w, y), (1.0, 0.0)), ((x + w, y + h), (1.0, 1.0)), ((x, y + h), (0.0, 1.0))];
        let verts = corners
            .iter()
            .map(|(p, uv)| {
                let q = map(&self.xf, *p);
                [q.0 as f32, q.1 as f32, uv.0, uv.1]
            })
            .collect();
        ImageValue { key: self.key, verts, indices: vec![0, 1, 2, 2, 3, 0] }
    }

    /// The value as FUN_1409a52d0 writes it.
    pub fn bytes(&self) -> Vec<u8> {
        self.value().write_moved(self.key_ts, self.change, self.move_id)
    }

    /// boundingRect (slot +0x18): the transform's mapRect of the rect, as (x, y, w, h).
    pub fn bounds(&self) -> [f64; 4] {
        map_rect(&self.xf, self.rect)
    }

    /// Slot +0x58 (FUN_140438670): transform = transform * `m`; a non-zero `id` replaces field
    /// 2. Slot +0x48 (FUN_140449940) is the same with a translation and no ID.
    pub fn apply(&mut self, m: &Geometry, id: Option<Id>) {
        self.xf = mul(&self.xf, m);
        if let Some(id) = id.filter(|i| i.counter & 0xffff_ffff_ffff != 0) {
            self.change = id;
        }
    }

    /// contains (slot +0x30, FUN_14043bc80): the point through the inverse transform, then
    /// QRectF::contains (edges included).
    pub fn contains(&self, p: (f64, f64)) -> bool {
        let Some(inv) = inverted(&self.xf) else { return false };
        let q = map(&inv, p);
        let [x, y, w, h] = self.rect;
        let (l, r) = if w < 0.0 { (x + w, x) } else { (x, x + w) };
        let (t, b) = if h < 0.0 { (y + h, y) } else { (y, y + h) };
        q.0 >= l && q.0 <= r && q.1 >= t && q.1 <= b
    }

    /// FUN_140440b40, selectImageAtPoint's second test: the picture's pixel under the point
    /// (the inverse-mapped point's place in the rect, floored and clamped to the picture) is
    /// not fully transparent. `pic` is (width, height, 4-byte pixels with alpha last). An empty
    /// rect or no picture counts as a hit.
    pub fn opaque_at(&self, p: (f64, f64), pic: Option<(u32, u32, &[u8])>) -> bool {
        let [x, y, w, h] = self.rect;
        let Some((pw, ph, px)) = pic.filter(|q| w > 0.0 && h > 0.0 && q.0 > 0 && q.1 > 0) else { return true };
        let Some(inv) = inverted(&self.xf) else { return true };
        let q = map(&inv, p);
        let row = (((q.1 - y) / h) * f64::from(ph)).floor() as i64;
        let col = (((q.0 - x) / w) * f64::from(pw)).floor() as i64;
        let (row, col) = (row.min(i64::from(ph) - 1).max(0), col.min(i64::from(pw) - 1).max(0));
        px.get((row as usize * pw as usize + col as usize) * 4 + 3).is_none_or(|a| *a != 0)
    }

    /// intersects(QRegion) (slot +0x40, FUN_140442e80): the mapped rect, QRectF::toRect, meets
    /// the region's rect (QRect::intersects, inclusive integer edges).
    pub fn intersects(&self, r: (i64, i64, i64, i64)) -> bool {
        // The region of an empty rect is empty.
        if r.2 <= 0 || r.3 <= 0 {
            return false;
        }
        let (x, y, w, h) = to_rect(self.bounds());
        if w == 0 && h == 0 {
            return false;
        }
        // QRect::normalized, then rect_intersects.
        let (l1, r1) = if w < 0 { (x + w, x - 1) } else { (x, x + w - 1) };
        let (t1, b1) = if h < 0 { (y + h, y - 1) } else { (y, y + h - 1) };
        let (l2, t2, r2, b2) = (r.0, r.1, r.0 + r.2 - 1, r.1 + r.3 - 1);
        r1 >= l2 && l1 <= r2 && b1 >= t2 && t1 <= b2
    }
}

/// qRound for a double.
pub fn q_round(d: f64) -> i64 {
    if d >= 0.0 { (d + 0.5).floor() as i64 } else { (d - 0.5).ceil() as i64 }
}

/// QRectF::toRect (Qt 6): the corner rounded, the size rounded with half the corner's
/// rounding error added.
pub fn to_rect(r: [f64; 4]) -> (i64, i64, i64, i64) {
    let (nx, ny) = (q_round(r[0]), q_round(r[1]));
    (nx, ny, q_round(r[2] + (r[0] - nx as f64) / 2.0), q_round(r[3] + (r[1] - ny as f64) / 2.0))
}

#[cfg(test)]
mod tests;
