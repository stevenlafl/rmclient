//! Page thumbnails: `<id>.thumbnails/<pageId>.png` next to the document, as the app's
//! DocumentWorker writes them (docs/traces/document-open.md section 6). They stay local; sync
//! never sends them (ISSUES.md, Sync).

use crate::ink::{Canvas, Xform};
use crate::scene;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The worker's default size (FUN_1400af750): height 512, width (int)(512 / (1872 / 1404)).
pub const WIDTH: u32 = 384;
pub const HEIGHT: u32 = 512;

pub fn folder(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.thumbnails"))
}

/// The thumbnail to show for page `index` (FUN_1406696a0, pageThumbnailPath FUN_140841b60):
/// `<pageId>.png`, else `<index>.png` ("Falled back to index-based thumbnail"; the app also
/// checks a Document flag, FUN_14065fde0, not traced), and for an EPUB's first page
/// `cover.png` when it exists.
pub fn existing(dir: &Path, id: &str, index: usize, page_id: Option<&str>, epub: bool) -> Option<PathBuf> {
    let f = folder(dir, id);
    if epub && index == 0 {
        let c = f.join("cover.png");
        if c.is_file() {
            return Some(c);
        }
    }
    if let Some(p) = page_id.map(|p| f.join(format!("{p}.png"))).filter(|p| p.is_file()) {
        return Some(p);
    }
    Some(f.join(format!("{index}.png"))).filter(|p| p.is_file())
}

/// Draws page `index` at the thumbnail width and writes it as `<pageId>.png` through
/// `<pageId>.tmp.png` (doGenerateThumbnail). The page's rect (the paper, or the PDF page) is
/// scaled to the width, then to 384 x 512, transposed for a landscape page; QImage::scaled
/// with its default IgnoreAspectRatio is inferred from a skim of the branch, which was not read.
pub fn generate(doc: &scene::Doc, index: usize) -> Result<PathBuf> {
    let (pid, _) = doc.pages.get(index).with_context(|| format!("no page {index}"))?;
    let (page, err) = doc.page(index);
    if let Some(e) = err {
        log::debug!("thumbnail of {} page {index}: {e}", doc.id);
    }
    let (x, y, w, h) = page.rect();
    let (tw, th) = if w > h { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) };
    let s = tw as f64 / w;
    let rh = ((h * s).round() as usize).max(1);
    let mut c = Canvas::new(tw as usize, rh, 0xffffffff);
    page.draw(&mut c, Xform { m11: s, m22: s, dx: -x * s, dy: -y * s })?;
    let out = resize(&c, tw as usize, th as usize);
    let f = folder(&doc.dir, &doc.id);
    std::fs::create_dir_all(&f).with_context(|| format!("Failed to create thumbnail directory {} for page={index}", f.display()))?;
    let tmp = f.join(format!("{pid}.tmp.png"));
    let fin = f.join(format!("{pid}.png"));
    {
        let file = std::io::BufWriter::new(std::fs::File::create(&tmp).context("Failed to write temporary thumbnail")?);
        let mut e = png::Encoder::new(file, out.w as u32, out.h as u32);
        e.set_color(png::ColorType::Rgba);
        e.write_header()?.write_image_data(&out.rgba())?;
    }
    std::fs::rename(&tmp, &fin).context("Failed to move thumbnail into place")?;
    Ok(fin)
}

/// Box-filtered resize (APPROX: Qt's smooth scaling differs in detail).
fn resize(c: &Canvas, w: usize, h: usize) -> Canvas {
    if c.w == w && c.h == h {
        return c.clone();
    }
    let mut o = Canvas::new(w, h, 0xffffffff);
    for oy in 0..h {
        let y0 = oy * c.h / h;
        let y1 = ((oy + 1) * c.h / h).max(y0 + 1).min(c.h);
        for ox in 0..w {
            let x0 = ox * c.w / w;
            let x1 = ((ox + 1) * c.w / w).max(x0 + 1).min(c.w);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = c.px[y * c.w + x];
                    r += (p >> 16) & 0xff;
                    g += (p >> 8) & 0xff;
                    b += p & 0xff;
                    n += 1;
                }
            }
            let n = n.max(1);
            o.px[oy * w + ox] = 0xff000000 | (r / n) << 16 | (g / n) << 8 | (b / n);
        }
    }
    o
}

/// Decodes a thumbnail PNG to RGBA.
pub fn load(path: &Path) -> Result<(usize, usize, Vec<u8>)> {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    let mut r = dec.read_info()?;
    let mut buf = vec![0; r.output_buffer_size().context("png size")?];
    let info = r.next_frame(&mut buf)?;
    buf.truncate(info.buffer_size());
    let (w, h) = (info.width as usize, info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Indexed => anyhow::bail!("indexed png"),
    };
    Ok((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notebook_page_thumbnail_is_384_by_512_and_found_by_page_id() {
        let t = std::env::temp_dir().join(format!("rmthumb-{}", std::process::id()));
        let id = "11111111-1111-4111-8111-111111111111";
        std::fs::create_dir_all(t.join(id)).unwrap();
        std::fs::write(
            t.join(format!("{id}.content")),
            r#"{"fileType":"notebook","formatVersion":2,"cPages":{"pages":[{"id":"p1","idx":{"timestamp":"1:2","value":"ba"}}],"uuids":[{"first":"03d838ed-7925-4b6a-bf45-6ba222c966bd","second":1}]}}"#,
        )
        .unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Color_and_tool_v3.14.4.rm"), t.join(id).join("p1.rm")).unwrap();
        let doc = scene::Doc::open(&t, id);
        assert!(existing(&t, id, 0, Some("p1"), false).is_none());
        let p = generate(&doc, 0).unwrap();
        assert_eq!(existing(&t, id, 0, Some("p1"), false).as_deref(), Some(p.as_path()));
        let (w, h, px) = load(&p).unwrap();
        assert_eq!((w, h), (384, 512));
        assert!(px.chunks(4).any(|c| c[..3] != [255, 255, 255]), "ink drawn");
        assert!(!folder(&t, id).join("p1.tmp.png").exists());
        std::fs::remove_dir_all(&t).unwrap();
    }
}
