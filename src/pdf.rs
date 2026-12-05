//! PDF pages through pdfium, the engine reMarkable.exe draws PDFs with. The app ships
//! pdfium.dll 134.0.6996.0, which is bblanchon/pdfium-binaries chromium/6996; rmclient loads
//! the Linux build of that same release at runtime (scripts/fetch-pdfium.sh).
//!
//! The library is looked for beside the executable first (how a release ships it), then in
//! the vendor folder the fetch script fills (how a checkout runs it).

use anyhow::{anyhow, Context, Result};
use pdfium_render::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Where libpdfium is looked for, in order.
pub fn library_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.push(Pdfium::pdfium_platform_library_name_at_path(&dir));
    }
    // A checkout's own builds also look where scripts/fetch-pdfium.sh unpacks it: lib/ on
    // Linux and macOS, bin/ on Windows. Release builds do not, so they carry no build path.
    if cfg!(debug_assertions) {
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            a => a,
        };
        let sub = if cfg!(windows) { "bin" } else { "lib" };
        let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("vendor/pdfium/{}-{arch}/{sub}", std::env::consts::OS));
        v.push(Pdfium::pdfium_platform_library_name_at_path(&vendor));
    }
    v
}

static PDFIUM: OnceLock<std::result::Result<Pdfium, String>> = OnceLock::new();

/// Held from a document load to its FPDF_GetLastError. The thread_safe feature locks each call
/// on its own, and pdfium's last error is process-wide, so without this a load on another
/// thread (an export, a render, a password retry) can change the code read in between: a
/// broken file was then taken for a locked one ("incorrect password") and imported.
static LOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn load_lock() -> std::sync::MutexGuard<'static, ()> {
    LOAD.lock().unwrap_or_else(|e| e.into_inner())
}

/// The process-wide pdfium, loaded on first use. pdfium is initialised once per process.
pub fn pdfium() -> Result<&'static Pdfium> {
    PDFIUM
        .get_or_init(|| {
            let mut tried = Vec::new();
            for p in library_candidates() {
                if !p.exists() {
                    tried.push(format!("{} (missing)", p.display()));
                    continue;
                }
                match Pdfium::bind_to_library(&p) {
                    Ok(b) => return Ok(Pdfium::new(b)),
                    Err(e) => tried.push(format!("{}: {e}", p.display())),
                }
            }
            Err(format!("pdfium not loaded; tried {}", tried.join(", ")))
        })
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

/// PdfRenderer::chapters (FUN_140589cb0, in-process path) through the outline walker
/// FUN_14071f050 and its callback FUN_140588140 (docs/traces/toc.md 2.6, 2.7): every
/// bookmark in pre-order, document order, with its depth (0 at the top). Observed: the title is
/// FPDFBookmark_GetTitle's UTF-16 bytes halved, less the terminator, floored at 0, through
/// QString::fromUtf16 (lenient on lone surrogates, as String::from_utf16_lossy); the page is
/// FPDFDest_GetDestPageIndex of FPDFBookmark_GetDest with no NULL check, so a bookmark without
/// a destination is kept (page -1, inferred from pdfium); nothing is filtered or trimmed; href
/// is empty. Not built: the out-of-process path (+0x1d8), whose IPC encoding was not traced.
pub fn chapters(bytes: &[u8], password: Option<&str>) -> Result<Vec<crate::toc::Chapter>> {
    let b = pdfium()?.bindings();
    let mut out = Vec::new();
    // SAFETY: the document is closed before returning; bookmark handles live as long as it.
    unsafe {
        let doc = {
            let _guard = load_lock();
            let doc = b.FPDF_LoadMemDocument(bytes, password);
            if doc.is_null() {
                return Err(match b.FPDF_GetLastError() {
                    4 => anyhow!("incorrect password"),
                    e => anyhow!("unknown error {e}"),
                });
            }
            doc
        };
        // UX-FIX(FUN_14071f050): app walks /First and /Next with no visited set, so an outline
        // with a loop may hang its worker (unverified: pdfium may break the loop itself); we
        // skip a bookmark already reported, which leaves every outline without a loop
        // unchanged. Nothing reaches the cloud or the tablet.
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<(pdfium_render::prelude::FPDF_BOOKMARK, i32)> = Vec::new();
        let mut node = std::ptr::null_mut();
        let mut depth = -1;
        loop {
            if let Some((n, d)) = stack.pop() {
                (node, depth) = (n, d);
                if !seen.insert(node as usize) {
                    if stack.is_empty() {
                        break;
                    }
                    continue;
                }
                let dest = b.FPDFBookmark_GetDest(doc, node);
                let page = b.FPDFDest_GetDestPageIndex(doc, dest);
                let n = b.FPDFBookmark_GetTitle(node, std::ptr::null_mut(), 0) as usize;
                let mut buf = vec![0u16; n / 2];
                if n > 0 {
                    b.FPDFBookmark_GetTitle(node, buf.as_mut_ptr().cast(), (n & !1) as _);
                }
                buf.truncate((n / 2).saturating_sub(1));
                out.push(crate::toc::Chapter { title: String::from_utf16_lossy(&buf), href: String::new(), page, level: depth });
            }
            let mut kids = Vec::new();
            let mut k = b.FPDFBookmark_GetFirstChild(doc, node);
            while !k.is_null() && !seen.contains(&(k as usize)) && !kids.contains(&k) {
                kids.push(k);
                k = b.FPDFBookmark_GetNextSibling(doc, k);
            }
            stack.extend(kids.into_iter().rev().map(|k| (k, depth + 1)));
            if stack.is_empty() {
                break;
            }
        }
        b.FPDF_CloseDocument(doc);
    }
    Ok(out)
}

/// What PdfRenderer::initialize learns at import (docs/traces/import.md section 5).
#[derive(Debug, PartialEq)]
pub struct ImportInfo {
    pub pages: usize,
    /// FPDF_GetMetaText("Title") / ("Author"), empty when absent.
    pub title: String,
    pub author: String,
    /// FUN_14071ece0 over the first 256 pages: true only when every one has h <= w.
    pub landscape: bool,
}

/// Whether a load error is pdfium's FPDF_ERR_PASSWORD (the "incorrect password" the loaders
/// here give for error 4).
pub fn is_password_error(e: &anyhow::Error) -> bool {
    e.to_string() == "incorrect password"
}

/// Opens `bytes` (no password at import). Err("incorrect password") is the app's result 2 (the
/// import keeps the document, locked); any other error is result 3.
pub fn import_info(bytes: &[u8], password: Option<&str>) -> Result<ImportInfo> {
    let b = pdfium()?.bindings();
    // SAFETY: the document is closed before returning; pages are closed after each read.
    unsafe {
        let _guard = load_lock();
        let doc = b.FPDF_LoadMemDocument(bytes, password);
        if doc.is_null() {
            return Err(match b.FPDF_GetLastError() {
                4 => anyhow!("incorrect password"),
                e => anyhow!("unknown error {e}"),
            });
        }
        let pages = b.FPDF_GetPageCount(doc).max(0) as usize;
        let meta = |tag: &str| {
            let n = b.FPDF_GetMetaText(doc, tag, std::ptr::null_mut(), 0) as usize;
            if n <= 2 {
                return String::new();
            }
            let mut buf = vec![0u16; n / 2];
            b.FPDF_GetMetaText(doc, tag, buf.as_mut_ptr() as *mut std::ffi::c_void, n as _);
            // UTF-16LE with a trailing NUL, which is dropped.
            while buf.last() == Some(&0) {
                buf.pop();
            }
            String::from_utf16_lossy(&buf)
        };
        let (title, author) = (meta("Title"), meta("Author"));
        let (mut portrait, mut landscape) = (0, 0);
        for i in 0..pages.min(256) {
            let page = b.FPDF_LoadPage(doc, i as i32);
            if page.is_null() {
                continue;
            }
            #[allow(deprecated)]
            let (w, h) = (b.FPDF_GetPageWidth(page), b.FPDF_GetPageHeight(page));
            b.FPDF_ClosePage(page);
            if h > w { portrait += 1 } else { landscape += 1 }
        }
        b.FPDF_CloseDocument(doc);
        Ok(ImportInfo { pages, title, author, landscape: landscape > 0 && portrait == 0 })
    }
}

/// A rendered page: RGBA8, row-major, `width * height * 4` bytes.
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Page sizes in PDF points (1/72 inch), in page order.
pub fn page_sizes(bytes: &[u8]) -> Result<Vec<(f32, f32)>> {
    let doc = {
        let _guard = load_lock();
        pdfium()?.load_pdf_from_byte_slice(bytes, None).context("open pdf")?
    };
    Ok(doc.pages().iter().map(|p| (p.width().value, p.height().value)).collect())
}

/// Draws page `index` at `width` pixels wide, keeping its aspect ratio, through the app's tile
/// path (OpenPage::render_tile).
pub fn render_page(bytes: &[u8], index: usize, width: u32) -> Result<Raster> {
    let page = OpenPage::open(std::sync::Arc::new(bytes.to_vec()), index, None)?;
    let (w, h) = page.scene_size();
    let s = width as f64 / w;
    let height = (h * s).round() as u32;
    let mut tile = crate::ink::Canvas::new(width as usize, height as usize, 0xffffffff);
    page.render_tile(&mut tile, crate::ink::Xform { m11: s, m22: s, dx: w / 2.0 * s, dy: 0.0 })?;
    Ok(Raster { width, height, rgba: tile.rgba() })
}

/// The app's PDF scale: scene units per PDF point (0x140d28e98, docs/traces/document-open.md
/// section 2). Not the community's 226.
pub const SCENE_PER_POINT: f64 = 227.0 / 72.0;

/// A page held open for tile renders. The app keeps one document and one page cached
/// (cacheDocument_locked, cachePage_locked); this holds one of each.
pub struct OpenPage {
    doc: pdfium_render::prelude::FPDF_DOCUMENT,
    page: pdfium_render::prelude::FPDF_PAGE,
    _bytes: std::sync::Arc<Vec<u8>>,
    /// FPDF_GetPageWidth / Height, in points.
    pub width_pt: f64,
    pub height_pt: f64,
}

// The handles are used from one thread at a time (the viewer's render calls).
unsafe impl Send for OpenPage {}

impl OpenPage {
    pub fn open(bytes: std::sync::Arc<Vec<u8>>, index: usize, password: Option<&str>) -> Result<OpenPage> {
        let b = pdfium()?.bindings();
        // SAFETY: the bytes outlive the document (held in `_bytes`); handles are closed in Drop.
        unsafe {
            let _guard = load_lock();
            let doc = b.FPDF_LoadMemDocument(&bytes, password);
            if doc.is_null() {
                // FPDF_ERR_PASSWORD (4) gives the app's result 2, anything else 3.
                return Err(match b.FPDF_GetLastError() {
                    4 => anyhow!("incorrect password"),
                    e => anyhow!("unknown error {e}"),
                });
            }
            let page = b.FPDF_LoadPage(doc, i32::try_from(index)?);
            if page.is_null() {
                b.FPDF_CloseDocument(doc);
                return Err(anyhow!("page {index} failed to load"));
            }
            #[allow(deprecated)]
            let (width_pt, height_pt) = (b.FPDF_GetPageWidth(page), b.FPDF_GetPageHeight(page));
            Ok(OpenPage { doc, page, _bytes: bytes, width_pt, height_pt })
        }
    }

    /// The page's scene size: points x 227/72 (FUN_14071f740). It sits at QRectF(-W/2, 0, W, H).
    pub fn scene_size(&self) -> (f64, f64) {
        (self.width_pt * SCENE_PER_POINT, self.height_pt * SCENE_PER_POINT)
    }

    /// Draws the page into an RGB32 tile the way FUN_140720840 does: the tile is filled white,
    /// pdfium draws straight into its memory as BGRx with FPDF_RenderPageBitmap, rotate 0,
    /// flags FPDF_ANNOT | FPDF_NO_NATIVETEXT, at the page's top-left mapped through `xf`. No
    /// form-fill environment, so form fields show only their appearance streams.
    pub fn render_tile(&self, tile: &mut crate::ink::Canvas, xf: crate::ink::Xform) -> Result<()> {
        let (w, h) = self.scene_size();
        let (pw, ph) = (self.width_pt, self.height_pt);
        // T, O as DocumentSceneAdaptor's render builds them (FUN_140569760), with the image's
        // origin at the target's top left, then the sub-rectangle mapping.
        let (tw, th) = (w * xf.m11, h * xf.m22);
        let (ox, oy) = (w / 2.0 * xf.m11 - xf.dx, -xf.dy);
        let k = if tw / th <= pw / ph { tw / pw } else { th / ph };
        let round = |v: f64| v.round() as i32; // half away from zero, as the app's round()
        let (sx, sy) = (round(-ox), round(-oy));
        let (zx, zy) = (round(pw * k - ox) - sx, round(ph * k - oy) - sy);
        tile.px.fill(0xffffffff);
        let b = pdfium()?.bindings();
        // SAFETY: the bitmap wraps tile.px, which lives through the call; stride is w * 4.
        unsafe {
            let bmp = b.FPDFBitmap_CreateEx(
                tile.w as i32,
                tile.h as i32,
                3, // FPDFBitmap_BGRx
                tile.px.as_mut_ptr() as *mut std::ffi::c_void,
                (tile.w * 4) as i32,
            );
            if bmp.is_null() {
                return Err(anyhow!("FPDFBitmap_CreateEx failed"));
            }
            b.FPDF_RenderPageBitmap(bmp, self.page, sx, sy, zx, zy, 0, 0x01 | 0x04);
            b.FPDFBitmap_Destroy(bmp);
        }
        // RGB32 ignores the x byte; keep it opaque for our blends.
        for p in &mut tile.px {
            *p |= 0xff000000;
        }
        Ok(())
    }
}

/// One match on a PDF page: one rect per line it spans, in the renderer's page space (scene
/// units from the page's top left), each with the baseline y its line was checked against.
pub type PdfHit = Vec<((f64, f64, f64, f64), f64)>;

/// The page-to-scene transform FUN_14071fcb0 builds for search: the media box clipped by the
/// crop box (each side the inner of the two; with no media box, (0, 0, W, H) with W and H
/// swapped for 90 and 270), scaled by 227/72 as a float (0x140d2a1b8, 3.152777671813965),
/// y flipped, and turned by the page's /Rotate. Maps PDF user space (y up) to the page's
/// top-left origin.
#[derive(Clone, Copy, Debug)]
struct PageXform {
    rot: i32,
    l: f64,
    b: f64,
    r: f64,
    t: f64,
}

const SEARCH_K: f64 = 3.152777671813965;

impl PageXform {
    fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let (px, py) = match self.rot {
            1 => (y - self.b, x - self.l),
            2 => (self.r - x, y - self.b),
            3 => (self.t - y, self.r - x),
            _ => (x - self.l, self.t - y),
        };
        (px * SEARCH_K, py * SEARCH_K)
    }

    /// QTransform::mapRect: the box around the four mapped corners.
    fn map_rect(&self, (l, t, r, b): (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
        let pts = [self.map(l, t), self.map(r, t), self.map(l, b), self.map(r, b)];
        let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let x1 = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        let y0 = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let y1 = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        (x0, y0, x1 - x0, y1 - y0)
    }
}

/// A PDF held open for in-document search (DocumentSearchController's renderer, PdfRenderer).
/// One document serves every page of a whole-document search.
pub struct SearchDoc {
    doc: pdfium_render::prelude::FPDF_DOCUMENT,
    _bytes: std::sync::Arc<Vec<u8>>,
}

// Used from one thread at a time, as OpenPage.
unsafe impl Send for SearchDoc {}

impl SearchDoc {
    pub fn open(bytes: std::sync::Arc<Vec<u8>>, password: Option<&str>) -> Result<SearchDoc> {
        let b = pdfium()?.bindings();
        // SAFETY: the bytes outlive the document (held in `_bytes`); closed in Drop.
        unsafe {
            let _guard = load_lock();
            let doc = b.FPDF_LoadMemDocument(&bytes, password);
            if doc.is_null() {
                return Err(match b.FPDF_GetLastError() {
                    4 => anyhow!("incorrect password"),
                    e => anyhow!("unknown error {e}"),
                });
            }
            Ok(SearchDoc { doc, _bytes: bytes })
        }
    }

    /// PdfRenderer::search (FUN_14058c9f0) over PdfInternal::search (FUN_1407220a0) for page
    /// `index`, observed: FPDFText_FindStart(text page, term, flags 0, start 0), so pdfium's own
    /// case-insensitive, not whole-word match; then FindNext, GetSchResultIndex and
    /// GetSchCount. Each matched character's box (FPDFText_GetCharBox) and origin
    /// (GetCharOrigin; a character missing either is skipped) feed lambda_2 (FUN_14071b9b0):
    /// characters whose line key (origin y for /Rotate 0 and 180, origin x otherwise) equals the
    /// previous one's are united; a new key flushes the line's rect, mapped by the page
    /// transform, with its baseline (the mapped origin's y), kept only when that baseline lies
    /// in [0, page height]. The renderer's callback (FUN_140586c10) starts a new hit on a
    /// match's first kept rect. The hits are sorted by their first rect's baseline, then x
    /// (FUN_14058cec0). Inferred: the flushed line's baseline comes from the origin of its own
    /// last character (the decompile garbles which point is mapped).
    pub fn search(&self, index: usize, term: &str) -> Result<Vec<PdfHit>> {
        let b = pdfium()?.bindings();
        let mut hits: Vec<PdfHit> = Vec::new();
        // SAFETY: every handle is closed before returning; `wide` outlives FindStart's search.
        unsafe {
            let page = b.FPDF_LoadPage(self.doc, i32::try_from(index)?);
            if page.is_null() {
                return Err(anyhow!("page {index} failed to load"));
            }
            let tp = b.FPDFText_LoadPage(page);
            if tp.is_null() {
                b.FPDF_ClosePage(page);
                return Ok(hits);
            }
            let wide: Vec<u16> = term.encode_utf16().chain(std::iter::once(0)).collect();
            let sch = b.FPDFText_FindStart(tp, wide.as_ptr(), 0, 0);
            if !sch.is_null() {
                #[allow(deprecated)]
                let (w, h) = (b.FPDF_GetPageWidth(page), b.FPDF_GetPageHeight(page));
                let height = h * SCENE_PER_POINT;
                let rot = b.FPDFPage_GetRotation(page);
                let (mut ml, mut mb, mut mr, mut mt) = (0f32, 0f32, 0f32, 0f32);
                if b.FPDFPage_GetMediaBox(page, &mut ml, &mut mb, &mut mr, &mut mt) == 0 {
                    let (pw, ph) = if rot & !2 == 0 { (w, h) } else { (h, w) };
                    (ml, mb, mr, mt) = (0.0, 0.0, pw as f32, ph as f32);
                }
                let (mut cl, mut cb, mut cr, mut ct) = (ml, mb, mr, mt);
                if b.FPDFPage_GetCropBox(page, &mut cl, &mut cb, &mut cr, &mut ct) == 0 {
                    (cl, cb, cr, ct) = (ml, mb, mr, mt);
                }
                let xf = PageXform { rot, l: f64::from(ml.max(cl)), b: f64::from(mb.max(cb)), r: f64::from(mr.min(cr)), t: f64::from(mt.min(ct)) };
                let mut current: PdfHit = Vec::new();
                while b.FPDFText_FindNext(sch) != 0 {
                    let at = b.FPDFText_GetSchResultIndex(sch);
                    if at < 0 {
                        break;
                    }
                    let count = b.FPDFText_GetSchCount(sch);
                    let mut first = true;
                    let mut emit = |rect: (f64, f64, f64, f64), origin: (f64, f64)| {
                        let base = xf.map(origin.0, origin.1).1;
                        if (0.0..=height).contains(&base) {
                            if first && !current.is_empty() {
                                hits.push(std::mem::take(&mut current));
                            }
                            current.push((xf.map_rect(rect), base));
                            first = false;
                        }
                    };
                    // The line being built: its united box (left, top, right, bottom in PDF
                    // space, None while null), the last origin and its line key.
                    let mut acc: Option<(f64, f64, f64, f64)> = None;
                    let mut last: Option<((f64, f64), f64)> = None;
                    for c in at..at + count {
                        let (mut l, mut r, mut bo, mut t) = (0.0, 0.0, 0.0, 0.0);
                        if b.FPDFText_GetCharBox(tp, c, &mut l, &mut r, &mut bo, &mut t) == 0 {
                            continue;
                        }
                        let (mut ox, mut oy) = (0.0, 0.0);
                        if b.FPDFText_GetCharOrigin(tp, c, &mut ox, &mut oy) == 0 {
                            continue;
                        }
                        // QRectF(left, top, right - left, bottom - top): null when both
                        // sides are 0, which QRectF::united skips.
                        let bx = (l.min(r), bo.min(t), l.max(r), bo.max(t));
                        let null = r - l == 0.0 && bo - t == 0.0;
                        let key = if rot & !2 == 0 { oy } else { ox };
                        match last {
                            Some((o, k)) if k != key => {
                                if let Some(a) = acc {
                                    emit(a, o);
                                }
                                acc = if null { None } else { Some(bx) };
                            }
                            _ => {
                                if !null {
                                    acc = Some(match acc {
                                        None => bx,
                                        Some(a) => (a.0.min(bx.0), a.1.min(bx.1), a.2.max(bx.2), a.3.max(bx.3)),
                                    });
                                }
                            }
                        }
                        last = Some(((ox, oy), key));
                    }
                    if let (Some(a), Some((o, _))) = (acc, last) {
                        emit(a, o);
                    }
                }
                if !current.is_empty() {
                    hits.push(current);
                }
                b.FPDFText_FindClose(sch);
            }
            b.FPDFText_ClosePage(tp);
            b.FPDF_ClosePage(page);
        }
        // FUN_14058cec0: by the first rect's baseline, then its x. A stable sort keeps equal
        // keys in find order (the app's sort is not stable; equal keys mean the same spot).
        hits.sort_by(|a, b| {
            let (ka, kb) = ((a[0].1, a[0].0.0), (b[0].1, b[0].0.0));
            ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(hits)
    }
}

impl Drop for SearchDoc {
    fn drop(&mut self) {
        if let Ok(p) = pdfium() {
            // SAFETY: the handle came from this pdfium and is closed once.
            unsafe { p.bindings().FPDF_CloseDocument(self.doc) }
        }
    }
}

impl Drop for OpenPage {
    fn drop(&mut self) {
        if let Ok(p) = pdfium() {
            let b = p.bindings();
            // SAFETY: both handles came from this pdfium and are closed once.
            unsafe {
                b.FPDF_ClosePage(self.page);
                b.FPDF_CloseDocument(self.doc);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One 100 x 200 pt page with a black 50 x 50 square at the bottom left. The xref
    /// offsets are not exact; pdfium rebuilds them, as it does for any damaged file.
    pub(crate) fn square_pdf() -> Vec<u8> {
        let content = "0 0 0 rg 0 0 50 50 re f";
        format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]/Contents 4 0 R>>endobj\n\
             4 0 obj<</Length {}>>stream\n{content}\nendstream endobj\n\
             trailer<</Root 1 0 R/Size 5>>\n%%EOF\n",
            content.len()
        )
        .into_bytes()
    }

    /// One page with "Hello World" in 24 pt Helvetica, upright as the page is shown, from (20,
    /// 100) on an unrotated page; `page` adds keys to the page dictionary (/Rotate, /CropBox).
    pub(crate) fn text_pdf(page: &str) -> Vec<u8> {
        let tm = match page {
            p if p.contains("/Rotate 90") => "0 1 -1 0 100 20",
            p if p.contains("/Rotate 180") => "-1 0 0 -1 180 100",
            p if p.contains("/Rotate 270") => "0 -1 1 0 100 180",
            _ => "1 0 0 1 20 100",
        };
        let content = format!("BT /F1 24 Tf {tm} Tm (Hello World) Tj ET");
        format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]{page}/Resources<</Font<</F1 5 0 R>>>>/Contents 4 0 R>>endobj\n\
             4 0 obj<</Length {}>>stream\n{content}\nendstream endobj\n\
             5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n\
             trailer<</Root 1 0 R/Size 6>>\n%%EOF\n",
            content.len()
        )
        .into_bytes()
    }

    /// The search rects land on the drawn glyphs: each hit's rect, in the page's own space, must
    /// hold the dark pixels of its word as render_tile draws them, for an upright, a rotated and
    /// a cropped page (the FUN_14071fcb0 port). The text reads upright on each rotated page; the
    /// app groups a line by origin x on /Rotate 90 and 270, so text running across the rotation
    /// gives one rect per character, as in the app.
    #[test]
    fn search_rects_cover_the_drawn_words() {
        pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        for extra in ["", "/Rotate 90", "/Rotate 180", "/Rotate 270", "/CropBox[10 60 190 160]"] {
            let pdf = std::sync::Arc::new(text_pdf(extra));
            let page = OpenPage::open(pdf.clone(), 0, None).unwrap();
            let (w, h) = page.scene_size();
            let (cw, ch) = (w.round() as usize, h.round() as usize);
            let mut tile = crate::ink::Canvas::new(cw, ch, 0xffffffff);
            page.render_tile(&mut tile, crate::ink::Xform { m11: 1.0, m22: 1.0, dx: w / 2.0, dy: 0.0 }).unwrap();
            let dark = |x: usize, y: usize| tile.px[y * cw + x] & 0xff < 0x80;
            let all = (0..ch).flat_map(|y| (0..cw).map(move |x| (x, y))).filter(|&(x, y)| dark(x, y)).count();
            let doc = SearchDoc::open(pdf, None).unwrap();
            let mut inside = 0;
            for term in ["hello", "WORLD"] {
                let hits = doc.search(0, term).unwrap();
                assert_eq!(hits.len(), 1, "{extra}: {term}");
                assert_eq!(hits[0].len(), 1, "{extra}: one line");
                let ((x, y, rw, rh), base) = hits[0][0];
                assert!((0.0..=h).contains(&base), "{extra}: baseline {base}");
                let (x0, y0) = ((x - 2.0).max(0.0) as usize, (y - 2.0).max(0.0) as usize);
                let (x1, y1) = (((x + rw + 2.0) as usize).min(cw), ((y + rh + 2.0) as usize).min(ch));
                let n = (y0..y1).flat_map(|py| (x0..x1).map(move |px| (px, py))).filter(|&(px, py)| dark(px, py)).count();
                assert!(n > 100, "{extra}: {term} rect {:?} holds {n} dark pixels", (x, y, rw, rh));
                inside += n;
            }
            // The two rects hold every drawn glyph pixel.
            assert!(inside * 100 >= all * 98, "{extra}: {inside} of {all} dark pixels inside the hits");
        }
    }

    #[test]
    fn renders_a_page_with_the_apps_pdfium() {
        // No skip: without the library this fails, saying to run scripts/fetch-pdfium.sh.
        pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let pdf = square_pdf();
        assert_eq!(page_sizes(&pdf).unwrap(), vec![(100.0, 200.0)]);
        let r = render_page(&pdf, 0, 100).unwrap();
        assert_eq!((r.width, r.height), (100, 200));
        let px = |x: u32, y: u32| &r.rgba[((y * r.width + x) * 4) as usize..][..4];
        assert_eq!(px(10, 190), [0, 0, 0, 255], "square drawn at the bottom left");
        assert_eq!(px(90, 10), [255, 255, 255, 255], "rest of the page white");
    }

    /// An outline of three bookmarks: "One" (page 2) with child "Kid" (no destination) and
    /// "Two" (page 0, an empty title), plus a /Next loop back to "One".
    pub(crate) fn outlined_pdf(looped: bool) -> Vec<u8> {
        let next2 = if looped { "/Next 5 0 R" } else { "" };
        let objs = [
            "<</Type/Catalog/Pages 2 0 R/Outlines 4 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R 8 0 R 9 0 R]/Count 3>>".to_owned(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]>>".to_owned(),
            "<</Type/Outlines/First 5 0 R/Last 6 0 R/Count 2>>".to_owned(),
            "<</Title(One)/Parent 4 0 R/Next 6 0 R/First 7 0 R/Last 7 0 R/Count 1/Dest[9 0 R/Fit]>>".to_owned(),
            format!("<</Title()/Parent 4 0 R/Prev 5 0 R/Dest[3 0 R/Fit]{next2}>>"),
            "<</Title<FEFF004B00690064>/Parent 5 0 R>>".to_owned(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]>>".to_owned(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]>>".to_owned(),
        ];
        let mut b = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(b.len());
            b.extend(format!("{} 0 obj{o}endobj\n", i + 1).bytes());
        }
        let x = b.len();
        b.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offs {
            b.extend(format!("{o:010} 00000 n \n").bytes());
        }
        b.extend(format!("trailer<</Root 1 0 R/Size {}>>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).bytes());
        b
    }

    #[test]
    fn bookmarks_come_out_in_pre_order_with_their_depth() {
        pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let ch = |t: &str, page, level| crate::toc::Chapter { title: t.into(), href: String::new(), page, level };
        let want = vec![ch("One", 2, 0), ch("Kid", -1, 1), ch("", 0, 0)];
        assert_eq!(chapters(&outlined_pdf(false), None).unwrap(), want);
        // A loop ends instead of hanging; the list is the same.
        assert_eq!(chapters(&outlined_pdf(true), None).unwrap(), want);
        assert!(chapters(&square_pdf(), None).unwrap().is_empty());
    }

    #[test]
    fn a_locked_pdf_opens_only_with_its_password() {
        // locked-secret.pdf: a one-page PDF encrypted by `mutool clean -E aes-128 -U secret`.
        pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let b = std::sync::Arc::new(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf")).unwrap());
        for pw in [None, Some("wrong")] {
            let e = OpenPage::open(b.clone(), 0, pw).err().expect("no password should fail");
            assert_eq!(e.to_string(), "incorrect password");
        }
        assert!(OpenPage::open(b, 0, Some("secret")).is_ok());
    }

    #[test]
    fn a_broken_file_is_never_taken_for_a_locked_one_while_another_thread_loads() {
        // pdfium's last error is process-wide: without the load lock, the locked file's
        // FPDF_ERR_PASSWORD on one thread was read for the broken file on the other.
        pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let locked = std::sync::Arc::new(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf")).unwrap());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let other = {
            let (locked, stop) = (locked.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = OpenPage::open(locked.clone(), 0, None);
                }
            })
        };
        let mut wrong = 0;
        for _ in 0..300 {
            if import_info(b"%PDF", None).err().is_some_and(|e| e.to_string() == "incorrect password") {
                wrong += 1;
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        other.join().unwrap();
        assert_eq!(wrong, 0, "a broken file read as locked {wrong} times in 300");
    }
}
