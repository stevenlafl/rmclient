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
