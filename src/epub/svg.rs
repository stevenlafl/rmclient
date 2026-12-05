//! The size of an inline SVG's image, FUN_140711990 (docs/traces/epub-svg-toc.md 1.6):
//! `QSvgRenderer(bytes).viewBox().size()` scaled into the image box with KeepAspectRatio, or the
//! box itself when that size is not valid. The viewBox rules are qtsvg 6.10.3's:
//! QSvgHandler::parse and startElement decide whether the renderer is valid
//! (qsvghandler.cpp:4108-4200), createSvgNode reads the root's width, height and viewBox
//! (qsvghandler.cpp:3484), QSvgUtils parses the numbers (qsvgutils.cpp). Not ported: the
//! content bounds a root without a usable viewBox or size falls back to, the use-cycle check
//! that invalidates a document, and gzip-compressed data.

//! The image FUN_140711990 makes of an inline SVG cut-out (docs/traces/epub-svg-toc.md 1.6):
//! `QSvgRenderer(bytes).viewBox().size()` scaled into the image box with KeepAspectRatio, or the
//! box itself when that size is not valid, then the SVG drawn into an unfilled RGB16 image of
//! that size. The renderer is crate::qsvg (QtSvg's validity, viewBox and content bounds).

use crate::qsvg::{parse_length, to_double, to_pixels};
use qtext::xml::{attribute_value, TokenType, XmlStreamReader};

/// QSize::scaled(box, Qt::KeepAspectRatio), qsize.cpp:190.
fn scaled(s: (i32, i32), b: (i32, i32)) -> (i32, i32) {
    if s.0 == 0 || s.1 == 0 {
        return b;
    }
    let rw = (b.1 as i64 * s.0 as i64 / s.1 as i64) as i32;
    if rw <= b.0 { (rw, b.1) } else { (b.0, (b.0 as i64 * s.1 as i64 / s.0 as i64) as i32) }
}

/// The image size FUN_140711990 gives the cached SVG `bytes` in the image box `b`
/// (1154 x 1857 on desktop). An invalid renderer's viewBox() is QRect(), 0 x 0, which scaled
/// leaves as the box.
pub fn image_size(bytes: &[u8], b: (i32, i32)) -> (i32, i32) {
    let Some(svg) = crate::qsvg::load(bytes) else { return b };
    let (_, _, w, h) = svg.view_box();
    if w >= 0 && h >= 0 { scaled((w, h), b) } else { b }
}

/// QSvgRenderer::defaultSize, the Size the qsvg image plugin answers for an `<img>` that is an
/// SVG file (QSvgIOHandler::option, qsvgiohandler.cpp): QSize() (-1, -1) for data the renderer
/// cannot load, else QSvgTinyDocument::size() (crate::qsvg::Svg::default_size).
pub fn default_size(bytes: &[u8]) -> (i32, i32) {
    crate::qsvg::load(bytes).map_or((-1, -1), |s| s.default_size())
}

/// FUN_140711990's image of the cut-out SVG `bytes` at size `s`: `QImage(s, Format_RGB16)`,
/// never filled, then `QSvgRenderer(bytes).render(&painter)`. Ported for what the books' cover
/// pages hold: a root whose only drawn children are `image` elements (title, desc and metadata
/// draw nothing), each with a `data:...;base64,` href, which the app's copier made of every
/// `xlink:href` (load.rs svg_image). Err for anything else.
///
/// The unfilled image is taken as black: inferred, not checked in the app, from Windows giving
/// an allocation over the heap's VirtualAlloc threshold (about 1 MB) fresh zeroed pages, so a
/// smaller image is Err.
///
/// Drawing, qtsvg and qtbase 6.10.3: QSvgTinyDocument::draw maps the viewBox onto the device
/// rect; the handler never calls setPreserveAspectRatio, so mapSourceToTarget takes its
/// stretch branch, translate(-vb.x * sx, -vb.y * sy) then scale(sx, sy) with s = device / vb
/// (qsvgtinydocument.cpp:429-481). initPainter sets Antialiasing and SmoothPixmapTransform.
/// QSvgImage::drawCommand is drawImage(bounds, image) (a zero width or height from the image);
/// QRasterPaintEngine::drawImage folds translate(bounds) and scale(bounds / image) into the
/// matrix, setupMatrix adds the 1/65536 delta and inverts, and fetchTransformedBilinearARGB32PM
/// samples with the simple-scale helper when the x step is at most 2: each row's two source
/// lines blended with 8-bit weights into an intermediate row, which intermediate_adder blends
/// across, edges clamped (qdrawhelper.cpp:1308, 1331, 1359, 2069). The result is stored to RGB16
/// by truncation and read back with qConvertRgb16To32's bit replication. APPROX: the decoded
/// pixels are the image crate's, not Qt's libjpeg and libpng plugins'.
pub fn render(bytes: &[u8], s: (i32, i32)) -> Result<image::RgbaImage, &'static str> {
    if (s.0 as i64) * (s.1 as i64) * 2 < 1 << 20 {
        return Err("an unfilled image small enough to come from reused heap");
    }
    match render_images(bytes, s) {
        Ok(img) => Ok(img),
        Err(why) => {
            log::debug!("inline SVG through the shared renderer: {why}");
            Ok(render_any(bytes, s))
        }
    }
}

/// Any other cut-out: crate::qsvg draws it over the device rect onto a transparent image, which
/// is then laid on the black (zeroed) RGB16 image and stored as RGB16 by truncation.
/// APPROX: Qt's raster engine blends each primitive into RGB16 as it goes; this blends in 8-bit
/// RGBA and stores once.
fn render_any(bytes: &[u8], s: (i32, i32)) -> image::RgbaImage {
    let mut img = image::RgbaImage::from_pixel(s.0 as u32, s.1 as u32, image::Rgba([0, 0, 0, 255]));
    let Some(svg) = crate::qsvg::load(bytes) else { return img };
    let Some(mut pm) = tiny_skia::Pixmap::new(s.0 as u32, s.1 as u32) else { return img };
    svg.render(&mut pm.as_mut(), tiny_skia::Transform::identity(), None);
    for (o, p) in img.pixels_mut().zip(pm.pixels()) {
        // Source over black: the premultiplied colour, then RGB16's 5-6-5 truncation widened.
        let (r5, g6, b5) = (u32::from(p.red()) >> 3, u32::from(p.green()) >> 2, u32::from(p.blue()) >> 3);
        *o = image::Rgba([((r5 << 3) | (r5 >> 2)) as u8, ((g6 << 2) | (g6 >> 4)) as u8, ((b5 << 3) | (b5 >> 2)) as u8, 255]);
    }
    img
}

/// The exact port for cut-outs whose only drawn children are images (every cover page in the
/// test books), as render's comment says; Err for anything else.
fn render_images(bytes: &[u8], s: (i32, i32)) -> Result<image::RgbaImage, &'static str> {
    use base64::Engine;
    if bytes.starts_with(b"\x1f\x8b") {
        return Err("gzip-compressed SVG");
    }
    let mut out = vec![0u16; s.0 as usize * s.1 as usize];
    let vb = crate::qsvg::load(bytes).map(|v| (v.view_box_f(), v.view_box_f().2 == 0.0 && v.view_box_f().3 == 0.0));
    let vb = match vb {
        Some((_, true)) => return Err("an empty viewBox"),
        Some((v, false)) => Some(v),
        None => None,
    };
    let mut images: Vec<((f64, f64, f64, f64), image::RgbaImage)> = Vec::new();
    if let Some(vb) = vb {
        let mut r = XmlStreamReader::new(bytes);
        r.set_namespace_processing(false);
        let mut depth = 0usize;
        let mut skip = 0usize;
        while !r.at_end() {
            match r.read_next() {
                TokenType::StartElement => {
                    depth += 1;
                    let name = String::from_utf16_lossy(r.name().unwrap_or(&[]));
                    if depth == 1 || skip > 0 {
                        continue;
                    }
                    match name.as_str() {
                        "title" | "desc" | "metadata" => skip = depth,
                        "image" => {
                            let a = r.attributes();
                            for at in a.iter() {
                                let n = String::from_utf16_lossy(at.qualified_name());
                                if !matches!(n.as_str(), "x" | "y" | "width" | "height" | "xlink:href" | "href" | "id" | "preserveAspectRatio") {
                                    return Err("an SVG image with styling or a transform");
                                }
                            }
                            let get = |n: &str| attribute_value(&a, n).unwrap_or(&[]).to_vec();
                            let mut href = String::from_utf16_lossy(&get("xlink:href"));
                            if href.is_empty() {
                                href = String::from_utf16_lossy(&get("href"));
                            }
                            let href = href.trim().to_string();
                            let (x, _) = to_double(&get("x"));
                            let (y, _) = to_double(&get("y"));
                            let (w, wu) = parse_length(&get("width"));
                            let (h, hu) = parse_length(&get("height"));
                            let (w, h) = (to_pixels(w, wu), to_pixels(h, hu));
                            if href.is_empty() || w <= 0.0 || h <= 0.0 {
                                continue;
                            }
                            let Some((head, data)) = href.split_once(',').filter(|_| href.starts_with("data:")) else {
                                return Err("an SVG image that is not a data URL");
                            };
                            if !head.ends_with(";base64") {
                                return Err("an SVG image data URL that is not base64");
                            }
                            let clean: String = data.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/').collect();
                            let raw = base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.as_bytes()).map_err(|_| "an SVG image data URL that does not decode")?;
                            if raw.is_empty() {
                                // QImage::fromData fails, then QImage(filename) does: no node.
                                continue;
                            }
                            let img = image::load_from_memory(&raw).map_err(|_| "an SVG image the port cannot decode")?;
                            // Qt's JPEG plugin gives RGB32 or Grayscale8; the generic simple-scale
                            // helper converts a gray row to ARGB32PM (g, g, g) and then blends as
                            // the ARGB32 one does (qdrawhelper.cpp:2170).
                            if !matches!(img.color(), image::ColorType::Rgb8 | image::ColorType::Rgba8 | image::ColorType::L8) {
                                return Err("an SVG image that is not 8-bit RGB, RGBA or gray");
                            }
                            let img = img.to_rgba8();
                            let (w, h) = (if w == 0.0 { img.width() as f64 } else { w }, if h == 0.0 { img.height() as f64 } else { h });
                            images.push(((x, y, w, h), img));
                        }
                        _ => return Err("an SVG that paints more than images"),
                    }
                }
                TokenType::EndElement => {
                    if skip == depth {
                        skip = 0;
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        if r.has_error() {
            images.clear();
        }
        let (sx, sy) = (s.0 as f64 / vb.2, s.1 as f64 / vb.3);
        for (b, img) in &images {
            draw_scaled(&mut out, s, img, *b, (-(vb.0 * sx), -(vb.1 * sy)), (sx, sy))?;
        }
    }
    let mut img = image::RgbaImage::new(s.0 as u32, s.1 as u32);
    for (p, c) in img.pixels_mut().zip(&out) {
        let c = u32::from(*c);
        let (r5, g6, b5) = ((c >> 11) & 31, (c >> 5) & 63, c & 31);
        *p = image::Rgba([((r5 << 3) | (r5 >> 2)) as u8, ((g6 << 2) | (g6 >> 4)) as u8, ((b5 << 3) | (b5 >> 2)) as u8, 255]);
    }
    Ok(img)
}

/// drawImage(bounds, img) on the RGB16 surface under translate(t) scale(k), as the doc
/// comment of render describes. Err for the bilinear paths not ported (an x step over 2).
fn draw_scaled(out: &mut [u16], s: (i32, i32), img: &image::RgbaImage, b: (f64, f64, f64, f64), t: (f64, f64), k: (f64, f64)) -> Result<(), &'static str> {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    // QTransform: translate(t) on identity, scale(k), translate(b.x, b.y), scale(b / image).
    let (mut m11, mut m22) = (k.0, k.1);
    let (mut dx, mut dy) = (t.0, t.1);
    dx += b.0 * m11;
    dy += b.1 * m22;
    m11 *= b.2 / iw as f64;
    m22 *= b.3 / ih as f64;
    // setupMatrix: delta * matrix, then the TxScale inverse.
    let (dx, dy) = ((1.0 / 65536.0) * m11 + dx, (1.0 / 65536.0) * m22 + dy);
    let (i11, i22) = (1.0 / m11, 1.0 / m22);
    let (idx, idy) = (-dx * i11, -dy * i22);
    let fdx = (i11 * 65536.0) as i32;
    if fdx.abs() > 2 * 65536 || fdx <= 0 {
        return Err("an SVG image scaled down more than 2x");
    }
    // The device rect drawImage fills: bounds mapped, whole pixels whose centres it covers.
    // APPROX: the antialiased fill's partial edge coverage is not ported; an edge off the pixel
    // grid is Err.
    let x0 = t.0 + b.0 * k.0;
    let y0 = t.1 + b.1 * k.1;
    let (x1, y1) = (x0 + b.2 * k.0, y0 + b.3 * k.1);
    let snap = |v: f64| {
        let r = v.round();
        ((v - r).abs() < 1e-6).then_some(r as i64)
    };
    let (Some(px0), Some(py0), Some(px1), Some(py1)) = (snap(x0), snap(y0), snap(x1), snap(y1)) else {
        return Err("an SVG image off the pixel grid");
    };
    let (px0, px1) = (px0.max(0), px1.min(i64::from(s.0)));
    let (py0, py1) = (py0.max(0), py1.min(i64::from(s.1)));
    let px = |x: i32, y: i32| -> u32 {
        let p = img.get_pixel(x as u32, y as u32).0;
        // ARGB32 premultiplied, as Qt converts an ARGB32 image before drawing.
        let a = u32::from(p[3]);
        let pm = |c: u8| (u32::from(c) * a + 127) / 255;
        (a << 24) | (pm(p[0]) << 16) | (pm(p[1]) << 8) | pm(p[2])
    };
    let bound = |v: i32, max: i32| if v < 0 { (0, 0) } else if v >= max - 1 { (max - 1, max - 1) } else { (v, v + 1) };
    for y in py0..py1 {
        let fy = ((i22 * (y as f64 + 0.5) + idy) * 65536.0) as i32 - 32768;
        let (ya, yb) = bound(fy >> 16, ih);
        let disty = ((fy & 0xffff) >> 8) as u32;
        let idisty = 256 - disty;
        let mut fx = ((i11 * (px0 as f64 + 0.5) + idx) * 65536.0) as i32 - 32768;
        let col = |x: i32| {
            let x = x.clamp(0, iw - 1);
            let (t, bt) = (px(x, ya), px(x, yb));
            let rb = (((t & 0xff00ff) * idisty + (bt & 0xff00ff) * disty) >> 8) & 0xff00ff;
            let ag = ((((t >> 8) & 0xff00ff) * idisty + ((bt >> 8) & 0xff00ff) * disty) >> 8) & 0xff00ff;
            (rb, ag)
        };
        for x in px0..px1 {
            let xi = fx >> 16;
            let distx = ((fx & 0xffff) >> 8) as u32;
            let idistx = 256 - distx;
            let (rb1, ag1) = col(xi);
            let (rb2, ag2) = col(xi + 1);
            let rb = (rb1 * idistx + rb2 * distx) & 0xff00ff00;
            let ag = (ag1 * idistx + ag2 * distx) & 0xff00ff00;
            let c = (rb >> 8) | ag;
            // SourceOver onto the black (zero) surface leaves the premultiplied colour; RGB16
            // store truncates.
            out[y as usize * s.0 as usize + x as usize] = (((c >> 3) & 0x001f) | ((c >> 5) & 0x07e0) | ((c >> 8) & 0xf800)) as u16;
            fx += fdx;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: (i32, i32) = (1154, 1857);

    #[test]
    fn render_images() {
        use base64::Engine;
        // A 2 x 1 PNG, red then blue, stretched to 1024 x 512 (1 MB of RGB16).
        let mut png = Vec::new();
        image::RgbaImage::from_fn(2, 1, |x, _| if x == 0 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) })
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&png);
        let svg = format!(r#"<svg viewBox="0 0 2 1"><title>t</title><image width="2" height="1" xlink:href="data:image/jpeg;base64,{data}"/></svg>"#);
        let img = render(svg.as_bytes(), (1024, 512)).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1023, 511).0, [0, 0, 255, 255]);
        let mid = img.get_pixel(512, 0).0;
        assert!(mid[0] > 100 && mid[2] > 100, "blended in the middle: {mid:?}");
        // A missing file inlines as an empty data URL: nothing drawn, black.
        let empty = r#"<svg viewBox="0 0 2 1"><image width="2" height="1" xlink:href="data:image/jpeg;base64,"/></svg>"#;
        assert_eq!(render(empty.as_bytes(), (1024, 512)).unwrap().get_pixel(5, 5).0, [0, 0, 0, 255]);
        // Anything else goes through the shared renderer: the rect fills the left half.
        let r = render(br##"<svg viewBox="0 0 2 1"><rect width="1" height="1" fill="#f00"/></svg>"##, (1024, 512)).unwrap();
        assert_eq!((r.get_pixel(100, 100).0, r.get_pixel(900, 100).0), ([255, 0, 0, 255], [0, 0, 0, 255]));
        assert!(render(br#"<svg viewBox="0 0 2 1"/>"#, (100, 100)).is_err(), "small enough for reused heap");
    }

    #[test]
    fn trace_examples() {
        let s = |svg: &str| image_size(svg.as_bytes(), BOX);
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"><rect/></svg>"#), (1154, 577));
        assert_eq!(s(r#"<svg viewBox="0 0 50 100"/>"#), (928, 1857));
        assert_eq!(s(r#"<svg width="200" height="100"/>"#), (1154, 577));
        assert_eq!(s(r#"<svg viewBox="0 0 10.6 10.4"/>"#), (1154, 1049));
        assert_eq!(s(r#"<svg viewBox="0,0, 2000 3000"/>"#), (1154, 1731));
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"><rect></svg>"#), BOX, "not well-formed");
        assert_eq!(s(r#"<svg viewBox="0 0 0 50"/>"#), BOX);
        // name() is the local part even without namespace processing, so a prefixed root counts.
        assert_eq!(s(r#"<svg:svg xmlns:svg="x" viewBox="0 0 1 1"/>"#), (1154, 1154));
        assert_eq!(s(r#"<html viewBox="0 0 1 1"/>"#), BOX, "root must be named svg");
        // A null viewBox and no size: the content's bounds.
        assert_eq!(s(r#"<svg viewBox="0 0 0 0"><rect width="5" height="10"/></svg>"#), (928, 1857));
        assert_eq!(s(r#"<svg width="10"><rect/></svg>"#), BOX, "no content: a 0 x 0 viewBox");
        // Trailing data after the root's end is not read.
        assert_eq!(s(r#"<svg viewBox="0 0 100 50"/><junk"#), (1154, 577));
        assert_eq!(default_size(br#"<svg width="30" height="40"/>"#), (30, 40));
        assert_eq!(default_size(b"<svg"), (-1, -1));
    }

    #[test]
    fn numbers() {
        assert_eq!(scaled((0, 5), BOX), BOX);
    }
}
