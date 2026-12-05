//! Library covers and page tiles: PageThumbnail.qml showing ThumbnailProvider's file
//! (docs/app/document.md 4.4, 8.4). A missing thumbnail is generated on a worker thread, as
//! missingThumbnailRequested schedules a GenerateThumbnail job (document-open.md section 6).

use crate::i18n::tr;
use crate::library::{Entry, FileType};
use eframe::egui::{self, TextureHandle};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::SystemTime;

/// A thumbnail to draw: library folder, document, page index, and the page's scene when the
/// open view holds it unstored.
type Job = (PathBuf, String, usize, Option<(String, Vec<u8>)>);

#[derive(Default)]
pub struct Covers {
    dir: Option<PathBuf>,
    tex: HashMap<PathBuf, (SystemTime, TextureHandle)>,
    queued: HashSet<(String, usize)>,
    tx: Option<mpsc::Sender<Job>>,
}

impl Covers {
    pub fn set_dir(&mut self, dir: Option<PathBuf>) {
        if self.dir != dir {
            self.dir = dir;
            self.tex.clear();
            self.queued.clear();
        }
    }

    /// The cover page (FUN_14065b430): coverPageNumber when at least 0, else
    /// Document::lastOpenedPage (library::current_page).
    pub fn cover_page(e: &Entry) -> usize {
        if e.cover_page_number < 0 { e.current_page.max(0) as usize } else { e.cover_page_number as usize }
    }

    /// PageThumbnail's errorOverlay condition: `document.loadError && !document.archived`
    /// (PageThumbnail.qml:98). A locked document passes no document, so it never has one.
    pub fn load_error(&self, e: &Entry) -> Option<crate::docload::LoadErrorType> {
        let d = self.dir.as_deref().filter(|_| !e.locked_by_password)?;
        crate::docload::load_error(d, &e.id).filter(|_| !crate::thumbs::archived(d, &e.id))
    }

    /// The thumbnail of `e`'s page `index`, if its file exists; queues it otherwise.
    pub fn page(&mut self, ctx: &egui::Context, e: &Entry, index: usize) -> Option<TextureHandle> {
        self.page_held(ctx, e, index, &crate::pageedit::Held::new())
    }

    /// `page` for the open document: a missing thumbnail is drawn from the view's held scene
    /// when it has one, as missingThumbnailRequested's GenerateThumbnail job renders the
    /// worker's page (processJob FUN_140566470 takes it through FUN_1405654e0 and loads only
    /// a page that is not Ready; document-open.md 6).
    pub fn page_held(&mut self, ctx: &egui::Context, e: &Entry, index: usize, held: &crate::pageedit::Held) -> Option<TextureHandle> {
        // A locked document has no cover: PageThumbnail gets a null document (pdf-password.md 4).
        if e.locked_by_password {
            return None;
        }
        let dir = self.dir.clone()?;
        let pid = e.page_ids.get(index).map(String::as_str);
        let Some(path) = crate::thumbs::existing(&dir, &e.id, index, pid, e.file_type == FileType::Ebook, e.index_thumbnails) else {
            // missingThumbnailRequested -> onMissingThumbnail (FUN_1404d3f10), which queues no
            // job for an archived document (Document +0x2cc, thumbs::archived).
            if index < e.page_ids.len().max(1) && !crate::thumbs::archived(&dir, &e.id) {
                let scene = pid.and_then(|p| held.get(p).map(|b| (p.to_string(), b.clone())));
                self.queue(ctx, &dir, &e.id, index, scene);
            }
            return None;
        };
        // The source URL carries the file's mtime, so a rewritten file reloads (8.4).
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
        if let Some((t, tex)) = self.tex.get(&path)
            && *t == mtime
        {
            return Some(tex.clone());
        }
        match crate::thumbs::load(&path) {
            Ok((w, h, rgba)) => {
                let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                let tex = ctx.load_texture(path.display().to_string(), img, egui::TextureOptions::LINEAR);
                self.tex.insert(path, (mtime, tex.clone()));
                Some(tex)
            }
            Err(e) => {
                log::warn!("thumbnail {}: {e:#}", path.display());
                None
            }
        }
    }

    /// After a page edit the indexes of `id` name other pages: forget what was queued.
    pub fn forget(&mut self, id: &str) {
        self.queued.retain(|(d, _)| d != id);
    }

    /// After a sync, whose onEntryUpdate steps may have removed thumbnails drawn in this
    /// session (thumbs::entry_updated): the app's scheduled set holds only jobs not yet run,
    /// so a removed file is requested again. rmclient keeps finished jobs in `queued`, so it
    /// forgets them all here.
    pub fn forget_all(&mut self) {
        self.queued.clear();
    }

    /// Draw page `index`'s thumbnail again (a deferred thumbnail flushed: requestDeferredCompleted
    /// or the worker's 30 s timer), from `scene` when the view still holds the page unstored.
    pub fn refresh(&mut self, ctx: &egui::Context, id: &str, index: usize, scene: Option<(String, Vec<u8>)>) {
        if let Some(dir) = self.dir.clone() {
            self.queued.remove(&(id.to_string(), index));
            self.queue(ctx, &dir, id, index, scene);
        }
    }

    fn queue(&mut self, ctx: &egui::Context, dir: &std::path::Path, id: &str, index: usize, scene: Option<(String, Vec<u8>)>) {
        // "Thumbnail job already scheduled for document {} page {}".
        if !self.queued.insert((id.to_string(), index)) {
            return;
        }
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("thumbnails".into())
                .spawn(move || {
                    for (dir, id, index, scene) in rx {
                        let mut doc = crate::scene::Doc::open(&dir, &id);
                        doc.pending.extend(scene);
                        if let Err(e) = crate::thumbs::generate(&doc, index) {
                            log::warn!("thumbnail for {id} page {index}: {e:#}");
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("thumbnail thread");
            tx
        });
        tx.send((dir.to_path_buf(), id.to_string(), index, scene)).ok();
    }
}

/// Draws a thumbnail into `r` the way PageThumbnail's Image does: PreserveAspectFit,
/// vertically centred.
pub fn paint(ui: &egui::Ui, r: egui::Rect, tex: &TextureHandle) {
    let ppp = ui.ctx().pixels_per_point();
    let req = ((r.width() * ppp).round() as usize, (r.height() * ppp).round() as usize);
    let [w, h] = tex.resolution();
    let (cw, ch) = crop(w, h, req);
    let s = (r.width() / cw as f32).min(r.height() / ch as f32);
    let size = egui::vec2(cw as f32 * s, ch as f32 * s);
    let rect = egui::Rect::from_center_size(r.center(), size);
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(cw as f32 / w as f32, ch as f32 / h as f32));
    ui.painter().image(tex.id(), rect, uv, egui::Color32::WHITE);
}

/// PageThumbnail's document load error overlay (PageThumbnail.qml:95-145): a white frame over
/// the thumbnail, the error icon (64 px on the grid, ContentEntriesGridItem.qml:277) above the
/// centre and the message (18 px) 36 px below it. errorIcon and errorMessage
/// (PageThumbnail.qml:30-42): for UnsupportedFormatVersion the `restore` icon and "Update
/// software to view", for any other error `warning_circle` and "Unable to view". The icons are
/// drawn as shapes (looks only).
pub fn error_overlay(ui: &egui::Ui, r: egui::Rect, t: crate::docload::LoadErrorType) {
    let p = ui.painter();
    p.rect_filled(r, 2.0, egui::Color32::WHITE);
    let size = 64.0f32.min(r.width() / 2.0);
    let c = egui::pos2(r.center().x, r.center().y - size / 2.0);
    let ink = super::pal().ink;
    let st = egui::Stroke::new(size / 16.0, ink);
    let text = if t == crate::docload::LoadErrorType::UnsupportedFormatVersion {
        // `restore`: an open circle turning back on itself, its arrowhead at the gap.
        let rad = size * 0.36;
        let pts: Vec<egui::Pos2> = (0..=40)
            .map(|i| {
                let a = std::f32::consts::PI * (-0.5 + 1.75 * i as f32 / 40.0);
                c + egui::vec2(a.cos(), a.sin()) * rad
            })
            .collect();
        p.add(egui::Shape::line(pts, st));
        let tip = c + egui::vec2(0.0, -rad);
        p.add(egui::Shape::convex_polygon(vec![tip + egui::vec2(-size * 0.14, -size * 0.12), tip + egui::vec2(-size * 0.14, size * 0.12), tip + egui::vec2(size * 0.02, 0.0)], ink, egui::Stroke::NONE));
        p.line_segment([c, c + egui::vec2(0.0, -rad * 0.5)], st);
        p.line_segment([c, c + egui::vec2(rad * 0.4, rad * 0.3)], st);
        tr("PageThumbnail", "Update software to view")
    } else {
        p.circle_stroke(c, size * 0.4, st);
        p.line_segment([c - egui::vec2(0.0, size * 0.2), c + egui::vec2(0.0, size * 0.06)], st);
        p.circle_filled(c + egui::vec2(0.0, size * 0.18), size / 28.0, ink);
        tr("PageThumbnail", "Unable to view")
    };
    p.text(egui::pos2(r.center().x, r.center().y + 36.0), egui::Align2::CENTER_TOP, text, egui::FontId::proportional(18.0), ink);
}

/// ThumbnailImageProvider::requestImage (FUN_140603df0): with a requested size (the Image's
/// sourceSize, its item size) and a portrait image (height > width), the requested size is
/// fitted inside the image keeping its aspect (QSize::scaled, KeepAspectRatio) and the image
/// is cut to that from the top-left (QImage::copy(0, 0, min, min)). Then it is scaled down
/// smoothly, keeping the aspect, if still larger than the requested size, and the Image fits
/// it (PreserveAspectFit, centred), which `paint` does. The mono branch (scaledToWidth, then
/// Format_Mono with MonoOnly) is never taken on desktop: no QML sets `monochrome`.
pub(crate) fn crop(w: usize, h: usize, req: (usize, usize)) -> (usize, usize) {
    if req.0 == 0 || req.1 == 0 || h <= w {
        return (w, h);
    }
    let (ow, oh) = crate::thumbs::scaled(req.0, req.1, w, h, false);
    (w.min(ow), h.min(oh))
}

#[cfg(test)]
mod tests {
    /// A sync can remove thumbnails this session drew, so their jobs must be asked again.
    #[test]
    fn a_sync_forgets_finished_thumbnail_jobs() {
        let mut c = super::Covers::default();
        c.queued.insert(("d".into(), 0));
        c.queued.insert(("e".into(), 1));
        c.forget_all();
        assert!(c.queued.is_empty());
    }

    /// requestImage's crop (FUN_140603df0): a square cell keeps the page's top square, a cell
    /// narrower than the page keeps its left part, a landscape image or no size keeps all.
    #[test]
    fn portrait_thumbnails_crop_from_the_top_left() {
        assert_eq!(super::crop(384, 512, (200, 200)), (384, 384));
        assert_eq!(super::crop(384, 512, (300, 500)), (307, 512));
        assert_eq!(super::crop(384, 512, (384, 512)), (384, 512));
        assert_eq!(super::crop(512, 384, (200, 200)), (512, 384));
        assert_eq!(super::crop(384, 512, (0, 200)), (384, 512));
    }
}
