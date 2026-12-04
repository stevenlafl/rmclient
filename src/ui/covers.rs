//! Library covers and page tiles: PageThumbnail.qml showing ThumbnailProvider's file
//! (docs/app/document.md 4.4, 8.4). A missing thumbnail is generated on a worker thread, as
//! missingThumbnailRequested schedules a GenerateThumbnail job (document-open.md section 6).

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

    /// The cover page: coverPageNumber, or lastOpenedPage when it is below 0
    /// (ContentEntriesBase.qml:43-49).
    pub fn cover_page(e: &Entry) -> usize {
        let n = if e.cover_page_number < 0 { e.last_opened_page } else { e.cover_page_number };
        n.max(0) as usize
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
        let Some(path) = crate::thumbs::existing(&dir, &e.id, index, pid, e.file_type == FileType::Ebook) else {
            if index < e.page_ids.len().max(1) {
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
    let [w, h] = tex.resolution();
    let s = (r.width() / w as f32).min(r.height() / h as f32);
    let size = egui::vec2(w as f32 * s, h as f32 * s);
    let rect = egui::Rect::from_center_size(r.center(), size);
    ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
}
