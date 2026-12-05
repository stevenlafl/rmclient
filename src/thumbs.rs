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
/// `<pageId>.png`, else, when `index_fallback` (library::index_thumbnails), `<index>.png`
/// ("Falled back to index-based thumbnail"), and for an EPUB's first page `cover.png` when it
/// exists.
pub fn existing(dir: &Path, id: &str, index: usize, page_id: Option<&str>, epub: bool, index_fallback: bool) -> Option<PathBuf> {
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
    Some(f.join(format!("{index}.png"))).filter(|p| index_fallback && p.is_file())
}

/// QSize::scaled(target, mode) with integer arithmetic: KeepAspectRatio fits inside,
/// KeepAspectRatioByExpanding covers the target.
pub(crate) fn scaled(w: usize, h: usize, tw: usize, th: usize, expand: bool) -> (usize, usize) {
    if w == 0 || h == 0 {
        return (tw, th);
    }
    let rw = th * w / h;
    let use_height = if expand { rw >= tw } else { rw <= tw };
    if use_height { (rw.max(1), th) } else { (tw, (tw * h / w).max(1)) }
}

/// Draws page `index` and writes it as `<pageId>.png` through `<pageId>.tmp.png`
/// (doGenerateThumbnail FUN_14055d170, document-open.md section 6). A page with a template name
/// or content renders its scene at paper size (transposed for landscape) over its paper rect,
/// or the PDF or EPUB page when there is one, then scales smoothly with
/// KeepAspectRatioByExpanding; any other page is the source page's raster fitted into the
/// thumbnail size, or white. A loaded EPUB's pages all have the "Blank" template (its
/// `.pagedata` lines are empty, and the format 1 conversion gives those "Blank"), so they take
/// the scene branch: the book page drawn at paper size (epub::pages::render), then scaled. At
/// import the pages still have template "" and page 0 takes the direct branch instead.
/// APPROX: the
/// app renders the scene with antialiasing off and rmclient's ink renderer has only the
/// antialiased path; the smooth scale is a box filter. Root text bounds do not count as content
/// yet (no root text layout of its rect).
pub fn generate(doc: &scene::Doc, index: usize) -> Result<PathBuf> {
    // The GenerateThumbnail job first needs the document's renderer (processJob, job types
    // above 0xf: ensureDocumentRendererAvailable with NotIfPreviouslyFailed, 0x14056715a); with
    // none it logs "no document renderer!" and draws nothing, cover included. A failed
    // initialize is one of those: it also sets load error 15 (docload::ensure).
    if let Err(e) = crate::docload::ensure(&doc.dir, &doc.id, doc.file_type(), doc.password.as_deref(), crate::docload::LoadType::NotIfPreviouslyFailed) {
        anyhow::bail!("no document renderer! ({e})");
    }
    // A PDF's renderer is a PdfRenderer whose initialize fails when pdfium cannot load the file
    // (FPDF_ERR_PASSWORD without the password among them, pdf-password.md 2): the worker then
    // has no renderer, and the job draws nothing ("no document renderer!").
    if doc.is_pdf {
        let Some(b) = &doc.pdf else { anyhow::bail!("no document renderer! (no {}.pdf)", doc.id) };
        if let Err(e) = crate::pdf::import_info(b, doc.password.as_deref()) {
            anyhow::bail!("no document renderer! ({e:#})");
        }
    }
    // An EPUB's page 0 is the book's cover image when it has one; any failure is logged and the
    // page is drawn as usual (FUN_14055d170 before the branches, documentworker.cpp).
    if doc.is_epub && index == 0 {
        let cover = folder(&doc.dir, &doc.id).join("cover.png");
        match extract_cover(&doc.dir.join(format!("{}.epub", doc.id)), &cover) {
            Ok(()) => return Ok(cover),
            Err(e) => log::warn!("failed extracting cover: {e:#}"),
        }
    }
    let (pid, redir) = doc.pages.get(index).with_context(|| format!("no page {index}"))?;
    let (page, err) = doc.page(index);
    if let Some(e) = err {
        log::debug!("thumbnail of {} page {index}: {e}", doc.id);
    }
    let template = doc.templates.get(index).map(|t| t.strip_suffix(" variant").unwrap_or(t)).unwrap_or("");
    let content = page.scene.as_ref().and_then(crate::export::content_bounds).is_some();
    let landscape = crate::export::is_landscape(&doc.dir, &doc.id);
    // An EPUB page's source page through the renderer (renderToImage, slot 0x70) at `size`, with
    // no offset and the size as the target; None for the renderer's null image or no source page.
    let epub_page = |size: (u32, u32)| -> Result<Option<tiny_skia::Pixmap>> {
        match redir {
            Some(n) if *n >= 0 => crate::epub::pages::render(&doc.dir, &doc.id, i32::try_from(*n).unwrap_or(i32::MAX), size),
            _ => Ok(None),
        }
    };
    // An EPUB with `<id>.pdf` is drawn by the PdfRenderer, so after the cover it takes the PDF
    // branches below.
    let by_epub = doc.is_epub && doc.pdf.is_none();
    let out = if by_epub && (!template.is_empty() || content) {
        // The scene branch over the book's page. The scene's background is a
        // DocumentSceneAdaptor, whose render (FUN_140569760) asks the renderer for the request's
        // size with origin x scale as the offset and the renderer's page size x scale as the
        // target: here the paper-size image, offset 0, target 1404 x 1872 (scale = image width /
        // the 1404-wide note rect = 1; document-open.md section 6). begin draws it at (0, 0) over
        // white, then the template, root text and ink follow, and the image is scaled smoothly to
        // cover the thumbnail size. A landscape book page is not handled.
        anyhow::ensure!(!landscape, "EPUB page {index}: a landscape page is not drawn");
        let (pw, ph) = page.scene.as_ref().map(|s| s.paper()).unwrap_or(scene::DEFAULT_PAPER);
        let mut c = Canvas::new(pw as usize, ph as usize, 0xffffffff);
        if page.background_visible()
            && let Some(pm) = epub_page((pw as u32, ph as u32))?
        {
            for (y, row) in pm.data().chunks_exact(4 * pm.width() as usize).enumerate().take(c.h) {
                for (x, p) in row.chunks_exact(4).enumerate().take(c.w) {
                    c.px[y * c.w + x] = 0xff00_0000 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
                }
            }
        }
        let s = 1.0;
        page.draw_over(&mut c, Xform { m11: s, m22: s, dx: pw / 2.0 * s, dy: 0.0 });
        let (ow, oh) = scaled(c.w, c.h, WIDTH as usize, HEIGHT as usize, true);
        resize(&c, ow, oh)
    } else if by_epub {
        // The direct branch through the EPUB renderer: the page size (1404 x 1872) fitted into
        // the thumbnail size, drawn at that size with no offset (renderToImage, slot 0x70); the
        // source index is the page's redir, through the page data as for a PDF. A null image
        // or no source page gives white.
        let page_size = crate::epub::matcher::Page::DESKTOP;
        let (ow, oh) = scaled(page_size.width as usize, page_size.height as usize, WIDTH as usize, HEIGHT as usize, false);
        match epub_page((ow as u32, oh as u32))? {
            Some(pm) => {
                let px = pm.data().chunks_exact(4).map(|p| 0xff00_0000 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])).collect();
                Canvas { w: pm.width() as usize, h: pm.height() as usize, px, grid: (0, 0) }
            }
            None => Canvas::new(WIDTH as usize, HEIGHT as usize, 0xffffffff),
        }
    } else if !template.is_empty() || content {
        let (pw, ph) = page.scene.as_ref().map(|s| s.paper()).unwrap_or(scene::DEFAULT_PAPER);
        let (iw, ih) = if landscape { (ph, pw) } else { (pw, ph) };
        // The render rect: the primary content override (the PDF page) when set, else the
        // portrait paper for portrait (scene +0x334 read as the portrait flag, inferred), else
        // the landscape note rect.
        let (x, y, w) = match &page.pdf {
            Some(p) => (-p.scene_size().0 / 2.0, 0.0, p.scene_size().0),
            None if !landscape => (-pw / 2.0, 0.0, pw),
            None => (-ph / 2.0, 0.0, ph),
        };
        let s = iw / w;
        let mut c = Canvas::new(iw as usize, ih as usize, 0xffffffff);
        page.draw(&mut c, Xform { m11: s, m22: s, dx: -x * s, dy: -y * s })?;
        let (tw, th) = if iw > ih { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) };
        let (ow, oh) = scaled(c.w, c.h, tw as usize, th as usize, true);
        resize(&c, ow, oh)
    } else {
        // The source page through renderToImage, or white (a notebook's renderer gives none).
        match &page.pdf {
            Some(p) => {
                let (w, h) = p.scene_size();
                let (tw, th) = if w > h { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) };
                let (ow, oh) = scaled(w.round() as usize, h.round() as usize, tw as usize, th as usize, false);
                let mut c = Canvas::new(ow, oh, 0xffffffff);
                let s = ow as f64 / w;
                p.render_tile(&mut c, Xform { m11: s, m22: s, dx: w / 2.0 * s, dy: 0.0 })?;
                c
            }
            None => {
                let (tw, th) = if landscape { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) };
                Canvas::new(tw as usize, th as usize, 0xffffffff)
            }
        }
    };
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

/// EpubContext::extractAndStoreCoverArtwork (FUN_1406e5390, epubcontext.cpp): nothing to do
/// when `cover` exists; else the book is opened, its cover item decoded as QImage::fromData
/// would, and saved as PNG at the image's own size through `<cover>.tmp` and a rename.
/// An SVG cover (one the svg image plugin takes, gzip included) is the plugin's image,
/// crate::qsvg::image: defaultSize, transparent where nothing is drawn.
/// APPROX: XBM and XPM covers, which Qt's built-in readers decode, are not decoded here, so
/// such a book's page 0 is drawn instead; and JPEG goes through the image crate's decoder, not
/// Qt's libjpeg-turbo (Alice's cover: every channel within 4 levels).
pub fn extract_cover(epub: &Path, cover: &Path) -> Result<()> {
    use crate::epub::book;
    if cover.exists() {
        log::debug!("Thumbnail already exists at {}, skipping extraction", cover.display());
        return Ok(());
    }
    let bytes = std::fs::read(epub).with_context(|| format!("failed loading epub {}", epub.display()))?;
    let b = book::Archive::from_zip(&bytes)
        .and_then(|a| book::Book::open(a).map_err(anyhow::Error::msg))
        .with_context(|| format!("failed loading epub {}", epub.display()))?;
    let img = b
        .cover_bytes()
        .and_then(|d| {
            if crate::epub::imagesize::is_svg(d) {
                crate::qsvg::image(d).map(|pm| image::DynamicImage::ImageRgba8(crate::qsvg::to_rgba(&pm)))
            } else {
                image::load_from_memory(d).ok()
            }
        })
        .with_context(|| format!("got null cover image for {}", epub.display()))?
        .to_rgba8();
    let dir = cover.parent().context("cover path")?;
    std::fs::create_dir_all(dir).with_context(|| format!("failed creating thumbnail directory: {}", dir.display()))?;
    let mut tmp = cover.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    img.save_with_format(&tmp, image::ImageFormat::Png).with_context(|| format!("failed saving thumbnail image: {}", cover.display()))?;
    std::fs::rename(&tmp, cover).with_context(|| format!("rename {} {}", tmp.display(), cover.display()))?;
    log::info!("Extracted thumbnail from {} and saved to {}", epub.display(), cover.display());
    Ok(())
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

/// The page id in a path sync updated (FUN_140132fa0): `<36-char id>/` then a name ending in
/// `.rm` or `.json`, of which the 36 characters after the slash (QByteArrayView::mid(37, 36),
/// 0x140133056). Anything else has none: `.metadata`, `.content`, `.pagedata` and `.remote`
/// have their own flags, and every other file, `<id>.pdf` included, is a payload file.
pub fn updated_page_id(path: &str) -> Option<&str> {
    let b = path.as_bytes();
    if b.len() <= 36 || b[36] != b'/' || !(path.ends_with(".rm") || path.ends_with(".json")) {
        return None;
    }
    path.get(37..b.len().min(73))
}

/// Document +0x2cc, "archived": loadAuxiliaryData (FUN_1406611a0) sets it through
/// FUN_140669d10 from whether `<id>.cloudarchive` exists (FUN_140840890 on FUN_14083eb60's
/// suffix, 0x141013608). onMissingThumbnail queues nothing for an archived document, and
/// PageThumbnail shows no error overlay on one.
pub fn archived(dir: &Path, id: &str) -> bool {
    dir.join(format!("{id}.cloudarchive")).exists()
}

/// A document's visible pages, their templates, its cover page (FUN_14065b430) and whether it
/// is an EPUB, or None for a missing or non-document entry. The cover page is coverPageNumber
/// when at least 0, else Document::lastOpenedPage (library::current_page).
fn cover_of(dir: &Path, id: &str) -> Option<(Vec<String>, Vec<String>, usize, bool)> {
    let meta = std::fs::read(dir.join(format!("{id}.metadata"))).ok()?;
    let e = crate::library::parse_metadata(id, &meta)?;
    if e.kind != crate::library::Kind::Document {
        return None;
    }
    let content = std::fs::read(dir.join(format!("{id}.content"))).unwrap_or_default();
    let pagedata = std::fs::read_to_string(dir.join(format!("{id}.pagedata"))).unwrap_or_default();
    let c: serde_json::Value = serde_json::from_slice(&content).unwrap_or_default();
    let ids: Vec<String> = crate::content::pages(&content, &pagedata).into_iter().map(|(p, _)| p).collect();
    let templates = crate::content::page_templates(&content, &pagedata);
    let cover_number = c.get("coverPageNumber").map_or(-1, crate::library::qt_to_int_or_minus1);
    let cover = if cover_number < 0 { crate::library::current_page(&c, e.last_opened_page) } else { cover_number } as usize;
    let epub = crate::library::file_type(dir, id, c["fileType"].as_str().unwrap_or_default()) == crate::library::FileType::Ebook;
    Some((ids, templates, cover, epub))
}

/// coverPageInfo (FUN_1401330a0, "{}:{}"): the cover page's id and template, which sync's
/// onEntryUpdate reads before and after it reloads a document. Empty for no document.
pub fn cover_info(dir: &Path, id: &str) -> String {
    match cover_of(dir, id) {
        Some((ids, templates, cover, ..)) => format!("{}:{}", ids.get(cover).map_or("", String::as_str), templates.get(cover).map_or("", String::as_str)),
        None => String::new(),
    }
}

/// `<id>.thumbnails/<pageId>.png` goes for each of `pages`, on the worker ("removing
/// thumbnail: {}", "failed to remove: {}"; deleteThumbnails FUN_14065d680's lambda_4).
fn remove_page_thumbnails(dir: &Path, id: &str, pages: &[&String]) {
    for p in pages {
        let f = folder(dir, id).join(format!("{p}.png"));
        match std::fs::remove_file(&f) {
            Ok(()) => log::debug!("removing thumbnail: {}", f.display()),
            Err(_) => log::debug!("failed to remove: {}", f.display()),
        }
    }
}

/// FUN_14065e800 and onMissingThumbnail: the cover is asked for again when `changed`
/// (coverPageInfo differs) or when its file (FUN_140663650: `cover.png` for an EPUB's page 0
/// when it exists, else `<pageId>.png`, no index fallback) does not exist; an archived
/// document queues nothing.
fn cover_request(dir: &Path, id: &str, ids: &[String], cover: usize, epub: bool, changed: bool) -> bool {
    let path = if epub && cover == 0 && folder(dir, id).join("cover.png").exists() {
        Some(folder(dir, id).join("cover.png"))
    } else {
        ids.get(cover).filter(|p| !p.is_empty()).map(|p| folder(dir, id).join(format!("{p}.png")))
    };
    (changed || !path.is_some_and(|p| p.exists())) && !archived(dir, id)
}

/// The thumbnail steps of sync's onEntryUpdate (FUN_140135fe0) for a document that was in the
/// library before the run, once its downloads are in place and its conflicts resolved.
/// `updated` holds the page ids of the entry's updated paths (updated_page_id) and
/// `cover_before` the cover_info read before them.
/// - Document::updatedPages (FUN_140669d60): every updated page but the cover page (the filter
///   FUN_14063dd60 drops ids whose pageForId is the cover) loses `<id>.thumbnails/<pageId>.png`
///   (deleteThumbnails FUN_14065d680, mode 0, lambda_1 keeps all). If the cover page was among
///   them, its thumbnail is requested instead (missingThumbnailRequested, FUN_140679210).
/// - FUN_14065e800 (cover_request) with whether coverPageInfo changed.
///
/// No other path reaches thumbnails: a changed `<id>.pdf` is a payload file, whose flag only
/// reloads the entry from disk, so an EPUB's thumbnails drawn from the old PDF stay until one
/// of the above applies (docs/traces/document-open.md section 6).
/// Returns the cover page to redraw (onMissingThumbnail FUN_1404d3f10 queues a
/// GenerateThumbnailTask), None when there is none. A document locked by a password is not
/// skipped here: no C++ thumbnail path tests the flag, and its job draws nothing because the
/// PDF renderer does not load without the password (`generate`).
pub fn entry_updated(dir: &Path, id: &str, updated: &[String], cover_before: &str) -> Option<usize> {
    let (ids, _, cover, epub) = cover_of(dir, id)?;
    let mut request = false;
    if !updated.is_empty() {
        let mut set: Vec<&String> = updated.iter().collect();
        set.sort();
        set.dedup();
        let keep: Vec<&String> = set.iter().copied().filter(|p| ids.iter().position(|i| i == *p) != Some(cover)).collect();
        remove_page_thumbnails(dir, id, &keep);
        request |= keep.len() != set.len() && !archived(dir, id);
    }
    let changed = cover_info(dir, id) != cover_before;
    request |= cover_request(dir, id, &ids, cover, epub, changed);
    request.then_some(cover)
}

/// onPathsDeleted (DocumentSyncInterfaceHelper slot 4, FUN_140134f60) for one document, with
/// the paths a sync removed from it. The run collects every removed file and folder
/// (removeLocalFiles emits StateAction::pathDeleted, the Synchronizer gathers them at +0x380)
/// and emits pathsDeleted once, when the run finishes (FUN_1401ce620), so this runs after the
/// entry's own onEntryUpdate and against its new `.content`. Per entry:
/// - a removed `.metadata` means the entry went: onEntryUpdate drops it from the library
///   (+0x3b, FUN_14048b2d0) and touches no thumbnail;
/// - a removed page file (updated_page_id) adds its page id to the list deleteThumbnails
///   takes in mode 1 (call at 0x140136961), whose lambda_2 (FUN_140657350) keeps a page whose
///   index (pageForId FUN_140663450) is the cover page, so every other one loses
///   `<pageId>.png`;
/// - a page resource path `<id>/<page>/<file>` (FUN_14084c340) goes to Document vtable +0xc0,
///   not identified (resources are soft-deleted without pathDeleted, so this list is empty in
///   rmclient's runs);
/// - then FUN_14065e800 with coverPageInfo unchanged (nothing was reloaded).
///
/// Returns the cover page to redraw, as entry_updated does.
pub fn paths_deleted(dir: &Path, id: &str, removed: &[String]) -> Option<usize> {
    if removed.iter().any(|p| p.ends_with(".metadata")) {
        return None;
    }
    let (ids, _, cover, epub) = cover_of(dir, id)?;
    let mut set: Vec<&str> = removed.iter().filter_map(|p| updated_page_id(p)).collect();
    set.sort();
    set.dedup();
    let gone: Vec<String> = set.into_iter().filter(|p| ids.iter().position(|i| i == p) != Some(cover)).map(String::from).collect();
    remove_page_thumbnails(dir, id, &gone.iter().collect::<Vec<_>>());
    cover_request(dir, id, &ids, cover, epub, false).then_some(cover)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The index fallback follows FUN_14065fde0: closed for a document whose `pages` list has
    /// ids, open for one without (cPages only) or with an empty id.
    #[test]
    fn index_thumbnails_follow_the_pages_list() {
        use crate::library::index_thumbnails;
        use serde_json::json;
        assert!(!index_thumbnails(&json!({"pages": ["a", "b"]})));
        assert!(index_thumbnails(&json!({"cPages": {"pages": [{"id": "a"}]}})));
        assert!(index_thumbnails(&json!({"pages": []})));
        assert!(index_thumbnails(&json!({"pages": ["a", ""]})));
        assert!(index_thumbnails(&json!({"pages": ["a", 3]})), "a number's toString is empty");
        let dir = std::env::temp_dir().join(format!("rmclient-thumbs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(folder(&dir, "D")).unwrap();
        std::fs::write(folder(&dir, "D").join("0.png"), b"x").unwrap();
        assert!(existing(&dir, "D", 0, Some("p"), false, true).is_some());
        assert!(existing(&dir, "D", 0, Some("p"), false, false).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// FUN_140132fa0: only `<36-char id>/<36 chars>...(.rm|.json)` names a page.
    #[test]
    fn updated_paths_name_pages_as_the_app_reads_them() {
        let d = "11111111-1111-4111-8111-111111111111";
        let p = "22222222-2222-4222-8222-222222222222";
        assert_eq!(updated_page_id(&format!("{d}/{p}.rm")), Some(p));
        assert_eq!(updated_page_id(&format!("{d}/{p}-metadata.json")), Some(p));
        assert_eq!(updated_page_id(&format!("{d}/abc.rm")), Some("abc.rm"), "mid clamps a short name");
        assert_eq!(updated_page_id(&format!("{d}.pdf")), None, "a payload file");
        assert_eq!(updated_page_id(&format!("{d}.highlights/{p}.json")), None);
        assert_eq!(updated_page_id(&format!("{d}/{p}.png")), None);
        assert_eq!(updated_page_id("short/p.rm"), None);
    }

    /// onEntryUpdate's thumbnail steps (updatedPages, FUN_14065e800): updated pages other
    /// than the cover lose their thumbnails, the cover is redrawn when it was updated, its
    /// coverPageInfo changed or its file is missing, and a changed `<id>.pdf` alone touches
    /// nothing.
    #[test]
    fn sync_updates_drop_page_thumbnails_and_redraw_the_cover() {
        let t = std::env::temp_dir().join(format!("rmthumb-sync-{}", uuid::Uuid::new_v4()));
        let id = "33333333-3333-4333-8333-333333333333";
        std::fs::create_dir_all(folder(&t, id)).unwrap();
        let content = |extra: &str| {
            format!(
                r#"{{"fileType":"notebook","formatVersion":2{extra},"cPages":{{"lastOpened":{{"timestamp":"1:1","value":"p1"}},"pages":[{{"id":"p0","idx":{{"timestamp":"1:1","value":"ba"}}}},{{"id":"p1","idx":{{"timestamp":"1:2","value":"bb"}}}},{{"id":"p2","idx":{{"timestamp":"1:3","value":"bc"}}}}]}}}}"#
            )
        };
        // `.metadata` lastOpenedPage is not read for a format 2 document: the register is.
        std::fs::write(t.join(format!("{id}.metadata")), r#"{"visibleName":"N","type":"DocumentType","parent":"","lastOpenedPage":2}"#).unwrap();
        std::fs::write(t.join(format!("{id}.content")), content("")).unwrap();
        let thumb = |p: &str| folder(&t, id).join(format!("{p}.png"));
        let all = || for p in ["p0", "p1", "p2"] { std::fs::write(thumb(p), b"old").unwrap() };
        all();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let before = cover_info(&t, id);
        assert_eq!(before, "p1:", "the cPages lastOpened page is the cover");
        // The cover page among the updated ones: kept, and redrawn.
        assert_eq!(entry_updated(&t, id, &s(&["p0", "p1"]), &before), Some(1));
        assert!(!thumb("p0").exists() && thumb("p1").exists() && thumb("p2").exists());
        // Not among them, its file there, its info unchanged: nothing for the cover.
        all();
        assert_eq!(entry_updated(&t, id, &s(&["p2"]), &before), None);
        assert!(thumb("p0").exists() && thumb("p1").exists() && !thumb("p2").exists());
        // No pages updated (a `.content`, `.metadata` or payload file such as `<id>.pdf`).
        all();
        assert_eq!(entry_updated(&t, id, &[], &before), None);
        assert!(["p0", "p1", "p2"].iter().all(|p| std::fs::read(thumb(p)).unwrap() == b"old"));
        // The cover's file missing.
        std::fs::remove_file(thumb("p1")).unwrap();
        assert_eq!(entry_updated(&t, id, &[], &before), Some(1));
        // coverPageInfo changed (coverPageNumber now 0), the old file there.
        all();
        std::fs::write(t.join(format!("{id}.content")), content(r#","coverPageNumber":0"#)).unwrap();
        assert_eq!(entry_updated(&t, id, &[], &before), Some(0));
        // A locked document is not skipped here (its job finds no renderer instead).
        std::fs::write(t.join(format!("{id}.content")), content(r#","lockedByPassword":true"#)).unwrap();
        assert_eq!(entry_updated(&t, id, &s(&["p1"]), &before), Some(1));
        // An archived one removes the updated pages' thumbnails but queues no cover.
        all();
        std::fs::write(t.join(format!("{id}.content")), content("")).unwrap();
        std::fs::write(t.join(format!("{id}.cloudarchive")), b"").unwrap();
        std::fs::remove_file(thumb("p1")).unwrap();
        assert_eq!(entry_updated(&t, id, &s(&["p0", "p1"]), &before), None);
        assert!(!thumb("p0").exists());
        std::fs::remove_file(t.join(format!("{id}.cloudarchive"))).unwrap();
        // An EPUB whose `<id>.pdf` changed: its page 0 cover is `cover.png`, which exists, so
        // nothing is removed or redrawn.
        let e = "44444444-4444-4444-8444-444444444444";
        std::fs::create_dir_all(folder(&t, e)).unwrap();
        std::fs::write(t.join(format!("{e}.metadata")), r#"{"visibleName":"B","type":"DocumentType","parent":"","lastOpenedPage":0}"#).unwrap();
        std::fs::write(t.join(format!("{e}.content")), r#"{"fileType":"epub","formatVersion":2,"cPages":{"pages":[{"id":"q0","idx":{"timestamp":"1:1","value":"ba"},"redir":{"timestamp":"1:1","value":0}}]}}"#).unwrap();
        std::fs::write(t.join(format!("{e}.pdf")), b"new pdf").unwrap();
        std::fs::write(folder(&t, e).join("cover.png"), b"old").unwrap();
        std::fs::write(folder(&t, e).join("q0.png"), b"old").unwrap();
        let eb = cover_info(&t, e);
        assert_eq!(entry_updated(&t, e, &[], &eb), None);
        assert!(folder(&t, e).join("q0.png").exists() && folder(&t, e).join("cover.png").exists());
        std::fs::remove_dir_all(&t).ok();
    }

    /// FUN_14065b430 / FUN_140660ca0: coverPageNumber first; then, with cPages pages, the
    /// `lastOpened` register's page (0 when unset or not a live page); a format 1 document
    /// reads `.metadata` lastOpenedPage.
    #[test]
    fn the_cover_follows_the_cpages_register_then_the_metadata() {
        let t = std::env::temp_dir().join(format!("rmthumb-cover-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&t).unwrap();
        let id = "55555555-5555-4555-8555-555555555555";
        std::fs::write(t.join(format!("{id}.metadata")), r#"{"visibleName":"N","type":"DocumentType","parent":"","lastOpenedPage":2}"#).unwrap();
        let v2 = |reg: &str| {
            format!(r#"{{"fileType":"notebook","formatVersion":2,"cPages":{{{reg}"pages":[{{"id":"a","idx":{{"timestamp":"1:1","value":"ba"}}}},{{"id":"b","idx":{{"timestamp":"1:2","value":"bb"}}}},{{"id":"c","idx":{{"timestamp":"1:3","value":"bc"}},"deleted":{{"timestamp":"1:1","value":1}}}}]}}}}"#)
        };
        let cover = |content: String| {
            std::fs::write(t.join(format!("{id}.content")), content).unwrap();
            cover_info(&t, id)
        };
        assert_eq!(cover(v2(r#""lastOpened":{"timestamp":"1:4","value":"b"},"#)), "b:");
        assert_eq!(cover(v2("")), "a:", "an unset register reads -1, so page 0");
        assert_eq!(cover(v2(r#""lastOpened":{"timestamp":"1:4","value":"c"},"#)), "a:", "a deleted page is not found");
        assert_eq!(cover(v2(r#""lastOpened":{"timestamp":"2:0","value":"b"},"#)), "a:", "counter 0 is unset");
        let with_cover = v2(r#""lastOpened":{"timestamp":"1:4","value":"a"},"#).replacen(r#""formatVersion":2"#, r#""formatVersion":2,"coverPageNumber":1"#, 1);
        assert_eq!(cover(with_cover), "b:");
        assert_eq!(cover(r#"{"fileType":"notebook","formatVersion":1,"pages":["x","y","z"]}"#.into()), "z:Blank", "format 1: the metadata page");
        std::fs::remove_dir_all(&t).ok();
    }

    /// onPathsDeleted: page files the sync removed lose their thumbnails unless the page is
    /// the cover; a removed `.metadata` (the entry went) touches nothing; the cover is asked
    /// for when its file is missing.
    #[test]
    fn deleted_pages_drop_their_thumbnails_but_the_covers() {
        let t = std::env::temp_dir().join(format!("rmthumb-del-{}", uuid::Uuid::new_v4()));
        let id = "66666666-6666-4666-8666-666666666666";
        std::fs::create_dir_all(folder(&t, id)).unwrap();
        std::fs::write(t.join(format!("{id}.metadata")), r#"{"visibleName":"N","type":"DocumentType","parent":""}"#).unwrap();
        // After the run's own onEntryUpdate the `.content` no longer lists page g.
        std::fs::write(
            t.join(format!("{id}.content")),
            r#"{"fileType":"notebook","formatVersion":2,"cPages":{"lastOpened":{"timestamp":"1:1","value":"99999999-9999-4999-8999-99999999999k"},"pages":[{"id":"99999999-9999-4999-8999-99999999999k","idx":{"timestamp":"1:1","value":"ba"}}]}}"#,
        )
        .unwrap();
        // Page ids are 36 characters, as updated_page_id reads them.
        let (g, k) = ("99999999-9999-4999-8999-99999999999g", "99999999-9999-4999-8999-99999999999k");
        let thumb = |p: &str| folder(&t, id).join(format!("{p}.png"));
        for p in [g, k] {
            std::fs::write(thumb(p), b"old").unwrap();
        }
        let path = |p: &str| format!("{id}/{p}.rm");
        assert_eq!(paths_deleted(&t, id, &[format!("{id}.metadata"), path(g)]), None);
        assert!(thumb(g).exists(), "the entry went: nothing removed");
        assert_eq!(paths_deleted(&t, id, &[path(g), path(k), format!("{id}/{g}-metadata.json")]), None);
        assert!(!thumb(g).exists() && thumb(k).exists(), "the cover page keeps its thumbnail");
        std::fs::remove_file(thumb(k)).unwrap();
        assert_eq!(paths_deleted(&t, id, &[path(g)]), Some(0), "a missing cover is asked for");
        std::fs::write(t.join(format!("{id}.cloudarchive")), b"").unwrap();
        assert_eq!(paths_deleted(&t, id, &[path(g)]), None, "not for an archived document");
        std::fs::remove_dir_all(&t).ok();
    }

    /// The job for a PDF finds no renderer when pdfium cannot load the file without its
    /// password, so nothing is written; with the password it draws.
    #[test]
    fn a_locked_pdf_gets_no_thumbnail_without_its_password() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let t = std::env::temp_dir().join(format!("rmthumb-locked-{}", uuid::Uuid::new_v4()));
        let id = "77777777-7777-4777-8777-777777777777";
        std::fs::create_dir_all(&t).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf"), t.join(format!("{id}.pdf"))).unwrap();
        std::fs::write(t.join(format!("{id}.content")), r#"{"fileType":"pdf","lockedByPassword":true,"pages":["p"],"redirectionPageMap":[0],"originalPageCount":1}"#).unwrap();
        let mut doc = scene::Doc::open(&t, id);
        let e = generate(&doc, 0).unwrap_err().to_string();
        assert!(e.starts_with("no document renderer!"), "{e}");
        assert!(!folder(&t, id).join("p.png").exists());
        doc.password = Some("secret".into());
        assert!(generate(&doc, 0).is_ok());
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn qsize_scaled_modes() {
        assert_eq!(scaled(1404, 1872, 384, 512, true), (384, 512));
        // An A4 PDF page (1876 x 2653 scene units): expanding covers, fitting stays inside.
        assert_eq!(scaled(1876, 2653, 384, 512, true), (384, 543));
        assert_eq!(scaled(1876, 2653, 384, 512, false), (362, 512));
    }

    #[test]
    fn an_epub_page_0_thumbnail_is_its_cover_and_a_page_without_source_is_white() {
        use std::io::Write;
        // The EPUB renderer lays the book out with the app's fonts (extracted/, gitignored).
        if crate::text::resources_dir().is_none() {
            eprintln!("skipping: no app fonts");
            return;
        }
        let t = std::env::temp_dir().join(format!("rmcover-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let id = "22222222-2222-4222-8222-222222222222";
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(600, 900, image::Rgba([200, 10, 10, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(t.join(format!("{id}.epub"))).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            ("mimetype", &b"application/epub+zip"[..]),
            ("META-INF/container.xml", br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#),
            ("c.opf", br#"<?xml version="1.0"?><package><manifest><item id="i" href="img/c.png" media-type="image/png" properties="cover-image"/></manifest></package>"#),
            ("img/c.png", &png),
        ] {
            z.start_file(name, o).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
        std::fs::write(t.join(format!("{id}.content")), r#"{"fileType":"epub","pages":["p0","p1"]}"#).unwrap();
        let doc = scene::Doc::open(&t, id);
        let p = generate(&doc, 0).unwrap();
        assert_eq!(p, folder(&t, id).join("cover.png"));
        assert_eq!(existing(&t, id, 0, Some("p0"), true, true).as_deref(), Some(p.as_path()));
        let (w, h, px) = load(&p).unwrap();
        assert_eq!((w, h, &px[..4]), (600, 900, &[200, 10, 10, 255][..]));
        assert!(!folder(&t, id).join("cover.png.tmp").exists());
        // Page 1 has the "Blank" template the format 1 conversion gives, so the scene branch,
        // and no source page (no redirection map): white at the thumbnail size.
        let p1 = generate(&doc, 1).unwrap();
        assert_eq!(existing(&t, id, 1, Some("p1"), true, true).as_deref(), Some(p1.as_path()));
        let (w, h, px) = load(&p1).unwrap();
        assert_eq!((w, h), (384, 512));
        assert!(px.iter().all(|&b| b == 255));
        std::fs::remove_dir_all(&t).unwrap();
    }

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
        assert!(existing(&t, id, 0, Some("p1"), false, true).is_none());
        let p = generate(&doc, 0).unwrap();
        assert_eq!(existing(&t, id, 0, Some("p1"), false, true).as_deref(), Some(p.as_path()));
        let (w, h, px) = load(&p).unwrap();
        assert_eq!((w, h), (384, 512));
        assert!(px.chunks(4).any(|c| c[..3] != [255, 255, 255]), "ink drawn");
        assert!(!folder(&t, id).join("p1.tmp.png").exists());
        std::fs::remove_dir_all(&t).unwrap();
    }
}
