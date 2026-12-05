//! Links on a page (SceneLink, docs/app/main.md 10.1 Links and 10.2 Mouse): where they come
//! from, which one a point hits, and what activating one does.
//!
//! A SceneLink is a rect in scene units and a url string (+0x20). Its gadget properties
//! (FUN_1408ad1b0, observed): rect, url, `valid` = url is not empty, `index` = FUN_1405627d0.
//!
//! Sources, observed:
//! - PDF pages: PdfRenderer::extractLinks (FUN_14058a520, vtable slot 0xa0) runs FUN_14071dc50 over
//!   the page's link annotations, with the lambda FUN_140586170 making each SceneLink. The scene's
//!   DocumentSceneAdaptor (built in initPage FUN_140562980) calls it with the page's source index
//!   and ExtractPdfUrls = (worker +0x4ec == 0), which is 1 on desktop (+0x4ec is the tablet-only
//!   worker setting, docs/traces/import.md section 4; inferred there from its absence), so URI
//!   links are kept.
//! - EPUB books: EPubRenderer's slot 0xa0 is DocumentRenderer's default FUN_140574570, which
//!   returns an empty vector (vtable 0x140ca12f8 + 0xa0 = 0x140ca1398). A book has no links in
//!   the app, internal anchors and external URLs alike, even when drawn from `<id>.pdf`.
//! - Typed text: Scene::linkAt (FUN_1408a7ac0) falls back to the root text's links (scene
//!   +0x378, FUN_140987930), which is where `rmcheckbox://` links come from. Not built here
//!   (text mode).

use anyhow::{anyhow, Result};
use pdfium_render::prelude::*;

/// The constant FUN_14071fcb0 scales PDF points by: 227/72 as a float, widened (0x140d2a1b8).
pub const POINT_SCALE: f64 = 3.152777671813965;

#[derive(Debug, Clone, PartialEq)]
pub struct SceneLink {
    /// QRectF x, y, width, height in scene units, normalised (QTransform::mapRect).
    pub rect: (f64, f64, f64, f64),
    pub url: String,
}

/// What SceneLinkHandler::activate (FUN_1408ad560, method 3) emits for a link.
#[derive(Debug, Clone, PartialEq)]
pub enum Activation {
    /// openUrl(url): DocumentView calls PlatformHelpers.openUrl (QDesktopServices::openUrl).
    OpenUrl(String),
    /// goToPage(index): DocumentView skips the current page, else setCurrentPage(index).
    GoToPage(i32),
    /// toggleCheckbox(index): toggleCheckboxByIndex when canEditDocuments.
    ToggleCheckbox(i32),
    /// An empty url, or an `rm` link whose index does not parse: nothing.
    Nothing,
}

impl SceneLink {
    /// The `valid` property: the url is not empty.
    pub fn valid(&self) -> bool {
        !self.url.is_empty()
    }

    /// The `index` property, FUN_1405627d0: `^rm\w*\:\/\/index=(\d+)` matched against the url,
    /// the capture through QString::toInt; -1 when it does not match or overflows. So every URL
    /// link has index -1.
    pub fn index(&self) -> i32 {
        let rest = match self.url.strip_prefix("rm") {
            Some(r) => r,
            None => return -1,
        };
        // \w without UseUnicodePropertiesOption: ASCII letters, digits and '_'.
        let word = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        let Some(after) = rest[word..].strip_prefix("://index=") else { return -1 };
        let digits: &str = &after[..after.bytes().take_while(u8::is_ascii_digit).count()];
        digits.parse::<i32>().unwrap_or(-1)
    }

    /// FUN_140563300 / FUN_1408b0a10: QUrl(url).scheme() is `rminternal` / `rmcheckbox`.
    pub fn is_internal(&self) -> bool {
        scheme(&self.url).as_deref() == Some("rminternal")
    }
    pub fn is_checkbox(&self) -> bool {
        scheme(&self.url).as_deref() == Some("rmcheckbox")
    }

    /// SceneLinkHandler::activate (FUN_1408ad560 case 3): an empty url does nothing; a link that
    /// is neither internal nor a checkbox emits openUrl(url); otherwise the index (-1 does
    /// nothing) goes to goToPage or toggleCheckbox.
    pub fn activate(&self) -> Activation {
        if self.url.is_empty() {
            return Activation::Nothing;
        }
        let (internal, checkbox) = (self.is_internal(), self.is_checkbox());
        if !internal && !checkbox {
            return Activation::OpenUrl(self.url.clone());
        }
        match self.index() {
            -1 => Activation::Nothing,
            i if internal => Activation::GoToPage(i),
            i => Activation::ToggleCheckbox(i),
        }
    }

    /// QRectF::contains(QPointF): edges included.
    pub fn contains(&self, p: (f64, f64)) -> bool {
        let (x, y, w, h) = self.rect;
        p.0 >= x && p.0 <= x + w && p.1 >= y && p.1 <= y + h
    }
}

/// QUrl::scheme for the strings links hold: the part before the first ':' when it is a valid
/// scheme (a letter, then letters, digits, '+', '-', '.'), lowercased as QUrl stores it.
fn scheme(url: &str) -> Option<String> {
    let (s, _) = url.split_once(':')?;
    let mut b = s.bytes();
    if !b.next()?.is_ascii_alphabetic() || !b.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')) {
        return None;
    }
    Some(s.to_ascii_lowercase())
}

/// Scene::linkAt (FUN_1408a7ac0) over the adaptor's links: the first, in extraction order,
/// whose rect contains the point.
pub fn link_at(links: &[SceneLink], p: (f64, f64)) -> Option<&SceneLink> {
    links.iter().find(|l| l.contains(p))
}

/// DocumentSceneAdaptor's link mapping (FUN_14056e5d0), for a PDF or EPUB document
/// (FUN_140563770): an internal link's index is a source (PDF) page index, turned into the
/// document page whose source index it is, the first in page order (FUN_140568e60's list,
/// QList::indexOf FUN_1405451a0), and written back as `rminternal://index=%2`. A source page no
/// document page shows gives index -1, whose url then does not parse, so the link does
/// nothing. `redirect` is each document page's source index (None for a note page).
pub fn map_internal(link: SceneLink, redirect: &[Option<usize>]) -> SceneLink {
    if link.url.is_empty() || !link.is_internal() {
        return link;
    }
    let src = link.index();
    let to = redirect.iter().position(|r| r.is_some_and(|r| src >= 0 && r == src as usize)).map_or(-1, |i| i as i64);
    SceneLink { rect: link.rect, url: format!("rminternal://index={to}") }
}

/// FUN_14071fcb0: PDF user space to the page's scene frame, (0, 0) at the top left of the box
/// that is both the media and crop box, in POINT_SCALE units, for the page's /Rotate.
#[derive(Debug, Clone, Copy)]
pub struct PageXform {
    rotation: i32,
    /// The effective box: max of the lefts and bottoms, min of the rights and tops.
    l: f64,
    b: f64,
    r: f64,
    t: f64,
}

impl PageXform {
    /// `media` is None when FPDFPage_GetMediaBox fails: then (0, 0, w, h) with the page size
    /// (FPDF_GetPageWidth/Height, already rotated) turned back for /Rotate 90 and 270. `crop`
    /// None when FPDFPage_GetCropBox fails: the media box alone.
    pub fn new(rotation: i32, size: (f64, f64), media: Option<[f32; 4]>, crop: Option<[f32; 4]>) -> PageXform {
        let media = media.unwrap_or_else(|| {
            let (w, h) = if rotation & !2 == 0 { (size.0, size.1) } else { (size.1, size.0) };
            [0.0, 0.0, w as f32, h as f32]
        });
        let crop = crop.unwrap_or(media);
        // [left, bottom, right, top]; the app compares as floats.
        PageXform {
            rotation,
            l: media[0].max(crop[0]) as f64,
            b: media[1].max(crop[1]) as f64,
            r: media[2].min(crop[2]) as f64,
            t: media[3].min(crop[3]) as f64,
        }
    }

    /// QTransform scale(k), then per rotation scale(1, -1) or (-1, 1), rotate(270) or
    /// rotate(90), translate: the last applies to the point first. A rotation other than 0-3
    /// leaves only the scale (the function returns early).
    pub fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let k = POINT_SCALE;
        let (px, py) = match self.rotation {
            // translate(-l, -t), scale(1, -1)
            0 => (x - self.l, -(y - self.t)),
            // translate(-l, -b), rotate(270): (x, y) -> (y, -x), scale(1, -1)
            1 => {
                let (qx, qy) = (x - self.l, y - self.b);
                (qy, qx)
            }
            // translate(-r, -b), scale(-1, 1)
            2 => (-(x - self.r), y - self.b),
            // translate(-r, -t), rotate(90): (x, y) -> (-y, x), scale(1, -1)
            3 => {
                let (qx, qy) = (x - self.r, y - self.t);
                (-qy, -qx)
            }
            _ => (x, y),
        };
        (px * k, py * k)
    }

    /// QTransform::mapRect of QRectF(left, top, right - left, bottom - top) built from an
    /// FS_RECTF: the normalised bounding rect of the mapped corners.
    pub fn map_rect(&self, f: [f32; 4]) -> (f64, f64, f64, f64) {
        let (l, t, r, b) = (f[0] as f64, f[1] as f64, f[2] as f64, f[3] as f64);
        let pts = [self.map(l, t), self.map(r, t), self.map(l, b), self.map(r, b)];
        let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let y0 = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let x1 = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        let y1 = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        (x0, y0, x1 - x0, y1 - y0)
    }
}

/// PdfRenderer::extractLinks for source page `index` of `bytes` (FUN_14071dc50 and the lambda
/// FUN_140586170). Each link annotation in FPDFLink_Enumerate order:
/// - FPDFLink_GetDest not null (pdfium falls back to the link's GoTo action dest): its
///   FPDFDest_GetDestPageIndex, with the annotation rect, makes `rminternal://index=N`; when
///   the index is -1 the lambda takes its URL branch with no bytes, an empty url (a link that
///   is not `valid`). No rect, no link.
/// - Otherwise, with `urls`, an action of type 3 (PDFACTION_URI) whose FPDFAction_GetURIPath
///   length (with its NUL) is 1 to 0xfffe: the path read as UTF-8 up to the NUL.
///
/// Rects are mapped by PageXform, in the page's own frame (x from 0 at its left edge).
pub fn extract_pdf(bytes: &[u8], password: Option<&str>, index: usize, urls: bool) -> Result<Vec<SceneLink>> {
    let b = crate::pdf::pdfium()?.bindings();
    let mut out = Vec::new();
    // SAFETY: handles are closed before return; buffers outlive the calls that fill them.
    unsafe {
        let _guard = crate::pdf::load_lock();
        let doc = b.FPDF_LoadMemDocument(bytes, password);
        if doc.is_null() {
            return Err(anyhow!("document failed to load ({})", b.FPDF_GetLastError()));
        }
        drop(_guard);
        let page = b.FPDF_LoadPage(doc, i32::try_from(index)?);
        if page.is_null() {
            b.FPDF_CloseDocument(doc);
            return Err(anyhow!("page {index} failed to load"));
        }
        let rotation = b.FPDFPage_GetRotation(page);
        #[allow(deprecated)]
        let size = (b.FPDF_GetPageWidth(page), b.FPDF_GetPageHeight(page));
        let mut m = [0f32; 4];
        let media = (b.FPDFPage_GetMediaBox(page, &mut m[0], &mut m[1], &mut m[2], &mut m[3]) != 0).then_some(m);
        let mut c = [0f32; 4];
        let crop = (b.FPDFPage_GetCropBox(page, &mut c[0], &mut c[1], &mut c[2], &mut c[3]) != 0).then_some(c);
        let xf = PageXform::new(rotation, size, media, crop);
        let mut pos: i32 = 0;
        loop {
            let start = pos;
            let mut link = std::ptr::null_mut();
            if b.FPDFLink_Enumerate(page, &mut pos, &mut link) == 0 {
                break;
            }
            let rect = || {
                let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
                (b.FPDFLink_GetAnnotRect(link, &mut r) != 0).then(|| xf.map_rect([r.left, r.top, r.right, r.bottom]))
            };
            let dest = b.FPDFLink_GetDest(doc, link);
            if !dest.is_null() {
                let i = b.FPDFDest_GetDestPageIndex(doc, dest);
                if let Some(rect) = rect() {
                    let url = if i == -1 { String::new() } else { format!("rminternal://index={i}") };
                    out.push(SceneLink { rect, url });
                }
            } else if urls {
                let action = b.FPDFLink_GetAction(link);
                if !action.is_null() && b.FPDFAction_GetType(action) == 3 {
                    let n = b.FPDFAction_GetURIPath(doc, action, std::ptr::null_mut(), 0);
                    if (1..=0xfffe).contains(&n) {
                        let mut buf = vec![0u8; n as usize];
                        if b.FPDFAction_GetURIPath(doc, action, buf.as_mut_ptr() as *mut std::ffi::c_void, n) != 0
                            && let Some(rect) = rect()
                        {
                            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                            out.push(SceneLink { rect, url: String::from_utf8_lossy(&buf[..end]).into_owned() });
                        }
                    }
                }
            }
            // The app's loop condition: stop when the position did not move.
            if pos == start {
                break;
            }
        }
        b.FPDF_ClosePage(page);
        b.FPDF_CloseDocument(doc);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Two 200 x 100 pt pages. Page 0 holds, in order: a /Dest link to page 1 at (10 10 60 30),
    /// a GoTo action link to page 0 at (70 10 120 30), a URI link at (130 10 190 30) and a
    /// /Dest naming no page of the file at (10 50 60 90). `rotate` sets /Rotate on page 0.
    pub(crate) fn links_pdf(rotate: i32) -> Vec<u8> {
        let objs = [
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            "<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2>>".to_string(),
            format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Rotate {rotate}/Annots[5 0 R 6 0 R 7 0 R 8 0 R]>>"),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]>>".to_string(),
            "<</Type/Annot/Subtype/Link/Rect[10 10 60 30]/Dest[4 0 R/Fit]>>".to_string(),
            "<</Type/Annot/Subtype/Link/Rect[70 10 120 30]/A<</S/GoTo/D[3 0 R/Fit]>>>>".to_string(),
            "<</Type/Annot/Subtype/Link/Rect[130 10 190 30]/A<</S/URI/URI(https://example.com/a?b=1)>>>>".to_string(),
            "<</Type/Annot/Subtype/Link/Rect[10 50 60 90]/Dest[99 0 R/Fit]>>".to_string(),
        ];
        let mut s = String::from("%PDF-1.4\n");
        for (i, o) in objs.iter().enumerate() {
            s.push_str(&format!("{} 0 obj{o}endobj\n", i + 1));
        }
        s.push_str(&format!("trailer<</Root 1 0 R/Size {}>>\n%%EOF\n", objs.len() + 1));
        s.into_bytes()
    }

    #[test]
    fn index_and_kind_follow_the_apps_regex_and_schemes() {
        let l = |u: &str| SceneLink { rect: (0.0, 0.0, 1.0, 1.0), url: u.into() };
        assert_eq!(l("rminternal://index=12").index(), 12);
        assert_eq!(l("rmcheckbox://index=3").index(), 3);
        // ^rm\w*: any rm-word scheme parses, the internal and checkbox tests read the scheme.
        assert_eq!(l("rmfoo://index=4").index(), 4);
        assert_eq!(l("rminternal://index=-1").index(), -1);
        assert_eq!(l("rminternal://index=99999999999").index(), -1, "toInt overflows");
        assert_eq!(l("https://example.com").index(), -1);
        assert!(l("RMInternal://index=2").is_internal(), "QUrl lowercases the scheme");
        assert!(!l("rminternal").is_internal());
        assert!(!l("").valid() && l("x").valid());
    }

    #[test]
    fn activate_matches_the_link_handler() {
        let l = |u: &str| SceneLink { rect: (0.0, 0.0, 1.0, 1.0), url: u.into() };
        assert_eq!(l("rminternal://index=2").activate(), Activation::GoToPage(2));
        assert_eq!(l("rmcheckbox://index=5").activate(), Activation::ToggleCheckbox(5));
        assert_eq!(l("rminternal://index=-1").activate(), Activation::Nothing);
        assert_eq!(l("").activate(), Activation::Nothing);
        assert_eq!(l("mailto:a@b.c").activate(), Activation::OpenUrl("mailto:a@b.c".into()));
        // An rm-word scheme that is neither internal nor checkbox is a URL to the handler.
        assert_eq!(l("rmfoo://index=1").activate(), Activation::OpenUrl("rmfoo://index=1".into()));
    }

    #[test]
    fn internal_links_map_source_pages_to_document_pages() {
        let l = SceneLink { rect: (0.0, 0.0, 1.0, 1.0), url: "rminternal://index=1".into() };
        // A note page inserted before the PDF's page 1.
        let redirect = [Some(0), None, Some(1), Some(2)];
        assert_eq!(map_internal(l.clone(), &redirect).url, "rminternal://index=2");
        // Source page 1 deleted: index -1, which then does nothing.
        let gone = map_internal(l.clone(), &[Some(0), Some(2)]);
        assert_eq!(gone.url, "rminternal://index=-1");
        assert_eq!(gone.activate(), Activation::Nothing);
        let url = SceneLink { rect: l.rect, url: "https://x".into() };
        assert_eq!(map_internal(url.clone(), &redirect), url);
    }

    #[test]
    fn the_first_containing_link_wins_edges_included() {
        let a = SceneLink { rect: (0.0, 0.0, 10.0, 10.0), url: "a".into() };
        let b = SceneLink { rect: (5.0, 5.0, 10.0, 10.0), url: "b".into() };
        let v = [a, b];
        assert_eq!(link_at(&v, (7.0, 7.0)).unwrap().url, "a");
        assert_eq!(link_at(&v, (10.0, 10.0)).unwrap().url, "a");
        assert_eq!(link_at(&v, (12.0, 12.0)).unwrap().url, "b");
        assert!(link_at(&v, (16.0, 1.0)).is_none());
    }

    #[test]
    fn page_transform_follows_rotation() {
        let size = (200.0, 100.0);
        let x0 = PageXform::new(0, size, Some([0.0, 0.0, 200.0, 100.0]), None);
        let k = POINT_SCALE;
        // User (10, 30) top-left of a rect: 10 from the left, 70 from the top.
        assert_eq!(x0.map_rect([10.0, 30.0, 60.0, 10.0]), (10.0 * k, 70.0 * k, 50.0 * k, 20.0 * k));
        // Rotated 90 clockwise: the user top-left corner lands at the top right.
        let x1 = PageXform::new(1, (100.0, 200.0), Some([0.0, 0.0, 200.0, 100.0]), None);
        assert_eq!(x1.map(0.0, 100.0), (100.0 * k, 0.0));
        let x2 = PageXform::new(2, size, Some([0.0, 0.0, 200.0, 100.0]), None);
        assert_eq!(x2.map(0.0, 100.0), (200.0 * k, 100.0 * k));
        let x3 = PageXform::new(3, (100.0, 200.0), Some([0.0, 0.0, 200.0, 100.0]), None);
        assert_eq!(x3.map(0.0, 100.0), (0.0, 200.0 * k));
        // The crop box narrows the frame; a missing media box is the page size.
        let c = PageXform::new(0, size, Some([0.0, 0.0, 200.0, 100.0]), Some([20.0, 0.0, 180.0, 90.0]));
        assert_eq!(c.map(20.0, 90.0), (0.0, 0.0));
        let m = PageXform::new(1, (100.0, 200.0), None, None);
        assert_eq!(m.map(0.0, 100.0), (100.0 * k, 0.0), "media (0 0 200 100) from the rotated size");
    }

    #[test]
    fn extracts_pdf_links_with_the_apps_pdfium() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let pdf = links_pdf(0);
        let k = POINT_SCALE;
        let v = extract_pdf(&pdf, None, 0, true).unwrap();
        let urls: Vec<&str> = v.iter().map(|l| l.url.as_str()).collect();
        // The GoTo action's dest comes through FPDFLink_GetDest too; the dest naming no page
        // gives the empty url.
        assert_eq!(urls, ["rminternal://index=1", "rminternal://index=0", "https://example.com/a?b=1", ""]);
        assert_eq!(v[0].rect, (10.0 * k, 70.0 * k, 50.0 * k, 20.0 * k));
        // Without ExtractPdfUrls (the tablet) the URI link is dropped.
        let v = extract_pdf(&pdf, None, 0, false).unwrap();
        assert_eq!(v.len(), 3);
        assert!(extract_pdf(&pdf, None, 1, true).unwrap().is_empty());
    }

    /// The view moves rects left by half the page width (ui/document/viewbits.rs); that puts
    /// them on the page as Page::rect draws it, upright and rotated.
    #[test]
    fn shifted_rects_fall_on_the_drawn_page() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        for rotate in [0, 90] {
            let pdf = links_pdf(rotate);
            let (w, h) = crate::pdf::OpenPage::open(std::sync::Arc::new(pdf.clone()), 0, None).unwrap().scene_size();
            for l in extract_pdf(&pdf, None, 0, true).unwrap() {
                let (x, y, lw, lh) = l.rect;
                let x = x - w / 2.0;
                assert!(x >= -w / 2.0 - 1e-6 && x + lw <= w / 2.0 + 1e-6 && y >= -1e-6 && y + lh <= h + 1e-6, "rotate {rotate}: {:?} in {w} x {h}", l.rect);
            }
        }
    }
}
