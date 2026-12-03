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

/// A rendered page: RGBA8, row-major, `width * height * 4` bytes.
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Page sizes in PDF points (1/72 inch), in page order.
pub fn page_sizes(bytes: &[u8]) -> Result<Vec<(f32, f32)>> {
    let doc = pdfium()?.load_pdf_from_byte_slice(bytes, None).context("open pdf")?;
    Ok(doc.pages().iter().map(|p| (p.width().value, p.height().value)).collect())
}

/// Draws page `index` at `width` pixels wide, keeping its aspect ratio. Form fields and
/// annotations are drawn, as the app's pages show them.
pub fn render_page(bytes: &[u8], index: usize, width: u32) -> Result<Raster> {
    let doc = pdfium()?.load_pdf_from_byte_slice(bytes, None).context("open pdf")?;
    let page = doc.pages().get(i32::try_from(index)?).with_context(|| format!("page {index}"))?;
    let cfg = PdfRenderConfig::new().set_target_width(width as Pixels).render_form_data(true).render_annotations(true);
    let bmp = page.render_with_config(&cfg).context("render page")?;
    Ok(Raster { width: bmp.width() as u32, height: bmp.height() as u32, rgba: bmp.as_rgba_bytes() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One 100 x 200 pt page with a black 50 x 50 square at the bottom left. The xref
    /// offsets are not exact; pdfium rebuilds them, as it does for any damaged file.
    fn square_pdf() -> Vec<u8> {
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
}
