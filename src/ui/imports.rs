//! DocumentImporter's queue and ImportProgress.qml (main.qml:448-458, docs/app/library.md 2.12,
//! docs/traces/library.md 5 and 11).
//!
//! The queue (observed): enqueue FUN_14049efd0 logs "enqueueing {}", refuses a url already
//! queued ("tried to enqueue same document twice"), appends the job, emits
//! `started(displayName, url)` (FUN_140487780) at once and runs checkQueue FUN_14049c7d0, which
//! starts one import at a time on a QtConcurrent runner (the job FUN_14049dd90). The completion
//! handler FUN_1404a0710 emits `failed(url)` (FUN_1404842c0) for a failed job and `finished(url)`
//! (FUN_1404842f0) for one that worked, whose document waits in a list; once no job runs and
//! the queue is empty, every waiting document is handed to the library (`imported`,
//! FUN_140484400, Library::onImported, docs/traces/import.md 6) together, then checkQueue runs
//! again. rmclient runs the job (library.rs edit::import_job) on a thread and, when the queue
//! drains, reloads the library and asks for an entry sync, which is what onImported's
//! storeChangesAndUpload ends in.
//!
//! Whether the duplicate check also sees the job that is running is not traced (the queue's
//! search FUN_140496b60 runs over +0x18; that checkQueue takes the job out of it is inferred).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc;

/// One import: the file, the folder it goes into and the `source` its options write
/// ("" for importFromUrls, "com.remarkable.windows" for handleDocumentAccepted).
#[derive(Debug, Clone)]
pub struct Job {
    pub file: PathBuf,
    pub parent: String,
    pub source: &'static str,
    /// importFromUrls (a drop): its failures get rmclient's toast (UX-FIX in ui/mod.rs).
    pub dropped: bool,
}

/// What a drained queue hands back: the jobs that failed, with the error.
#[derive(Debug, Default)]
pub struct Drained {
    pub imported: Vec<String>,
    pub failed: Vec<(Job, String)>,
}

#[derive(Default)]
pub struct Importer {
    queue: VecDeque<Job>,
    running: Option<(Job, mpsc::Receiver<Result<String, String>>)>,
    imported: Vec<String>,
    failed: Vec<(Job, String)>,
    pub progress: Progress,
}

impl Importer {
    /// enqueue: false when the file is already queued.
    pub fn enqueue(&mut self, job: Job, now: f64) -> bool {
        log::info!("enqueueing {}", job.file.display());
        if self.queue.iter().any(|j| j.file == job.file) {
            log::warn!("tried to enqueue same document twice");
            return false;
        }
        // visualName is "" on both desktop paths (docs/traces/library.md 5).
        self.progress.started(job.file.clone(), now);
        self.queue.push_back(job);
        true
    }

    /// Whether a job runs or waits.
    pub fn busy(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty()
    }

    /// checkQueue and the completion handler, once per frame: takes a finished job's result,
    /// starts the next job, and returns the drained queue's outcome once nothing is left.
    /// `block` waits for the running job (tests).
    pub fn poll(&mut self, dir: &std::path::Path, now: f64, block: bool) -> Option<Drained> {
        if let Some((job, rx)) = &self.running {
            // A thread that died without an answer (a panic) is a failure, as the app's
            // QFuture with no result is (FUN_1404a0710 tests the result pointer).
            let ended = || Err("the import thread ended".to_string());
            let r = if block {
                Some(rx.recv().unwrap_or_else(|_| ended()))
            } else {
                match rx.try_recv() {
                    Ok(r) => Some(r),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => Some(ended()),
                }
            };
            if let Some(r) = r {
                let job = job.clone();
                self.running = None;
                match r {
                    Ok(id) => {
                        self.progress.removed(&job.file, now);
                        self.imported.push(id);
                    }
                    Err(e) => {
                        log::warn!("Something went wrong when importing {}", job.file.display());
                        self.progress.removed(&job.file, now);
                        self.failed.push((job, e));
                    }
                }
            }
        }
        if self.running.is_none() {
            if let Some(job) = self.queue.pop_front() {
                let (tx, rx) = mpsc::channel();
                let (d, j) = (dir.to_owned(), job.clone());
                std::thread::spawn(move || {
                    let r = crate::library::edit::import_job(&d, &j.file, &j.parent, j.source).map_err(|e| format!("{e:#}"));
                    tx.send(r).ok();
                });
                self.running = Some((job, rx));
                if block {
                    return self.poll(dir, now, true);
                }
            } else if !self.imported.is_empty() || !self.failed.is_empty() {
                return Some(Drained { imported: std::mem::take(&mut self.imported), failed: std::mem::take(&mut self.failed) });
            }
        }
        None
    }
}

/// ImportProgress.qml: a dark bar along the window's bottom, "Importing (%1 of %2) documents"
/// and an RMProgressBar.
///
/// - started: the url joins importModel, totalFiles = max(totalFiles, count), and the 1000 ms
///   visibility timer starts (Timer.start() does nothing while it runs).
/// - finished / failed: the url leaves the model; with the model empty the visibility timer
///   stops and the 500 ms complete timer starts, which sets visible = count > 0 and
///   totalFiles = 0.
/// - The label and the bar bind to importModel and totalFiles, but addToModel pushes into the
///   array without reassigning it, so they are evaluated again only when totalFiles changes or
///   removeFromModel reassigns the array; `shown` keeps what the bindings last computed. The
///   count is |count - totalFiles|, the imports done.
/// - opacity goes to 1 the first time it shows and never back, so only `visible` matters.
#[derive(Debug, Default, Clone)]
pub struct Progress {
    model: Vec<PathBuf>,
    total: usize,
    pub visible: bool,
    show_at: Option<f64>,
    hide_at: Option<f64>,
    /// (progressValue(), totalFiles) as the bindings last read them.
    shown: (usize, usize),
}

impl Progress {
    fn rebind(&mut self) {
        self.shown = (self.model.len().abs_diff(self.total), self.total);
    }

    pub fn started(&mut self, url: PathBuf, now: f64) {
        self.model.push(url);
        let total = self.total.max(self.model.len());
        if total != self.total {
            self.total = total;
            self.rebind();
        }
        if self.show_at.is_none() {
            self.show_at = Some(now + 1.0);
        }
    }

    pub fn removed(&mut self, url: &PathBuf, now: f64) {
        self.model.retain(|u| u != url);
        self.rebind();
        // maybeFinish
        if self.model.is_empty() {
            self.show_at = None;
            if self.hide_at.is_none() {
                self.hide_at = Some(now + 0.5);
            }
        }
    }

    /// The two timers. Returns the next deadline, if any.
    pub fn tick(&mut self, now: f64) -> Option<f64> {
        if self.show_at.is_some_and(|t| now >= t) {
            self.show_at = None;
            self.visible = true;
        }
        if self.hide_at.is_some_and(|t| now >= t) {
            self.hide_at = None;
            self.visible = !self.model.is_empty();
            if self.total != 0 {
                self.total = 0;
                self.rebind();
            }
        }
        match (self.show_at, self.hide_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// makeTransferCountLabel: qsTr over a string already filled in, so never translated.
    pub fn label(&self) -> String {
        format!("Importing ({} of {}) documents", self.shown.0, self.shown.1)
    }

    /// progressValue() / totalFiles; NaN or infinite when totalFiles is 0.
    pub fn fraction(&self) -> f64 {
        self.shown.0 as f64 / self.shown.1 as f64
    }
}

/// The bar over the window's bottom 64 px (navigationHeaderBarHeight), from `left` (the sidebar's
/// width while the navigator shows) to the right edge, above the toasts (z: 1).
pub fn draw(ui: &eframe::egui::Ui, left: f32, p: &Progress) {
    use eframe::egui::{self, Align2, FontId, LayerId, Order, Rect, Vec2, pos2};
    if !p.visible {
        return;
    }
    let r = ui.max_rect();
    let pal = super::pal();
    let bar = Rect::from_min_max(pos2(r.left() + left, r.bottom() - 64.0), r.max);
    let painter = ui.ctx().layer_painter(LayerId::new(Order::Foreground, ui.scope_id().with("import-progress")));
    painter.rect_filled(bar, 0.0, pal.dark);
    // Row with contentMargin spacing from contentMargin: the import icon (iconSizeMedium, drawn
    // as an arrow into a tray, looks only), the label (fontSizeLarge), the bar (183 px).
    let icon = pos2(bar.left() + 16.0 + 12.0, bar.center().y);
    let st = egui::Stroke::new(2.0, pal.light);
    painter.line_segment([icon + Vec2::new(0.0, -9.0), icon + Vec2::new(0.0, 4.0)], st);
    painter.line_segment([icon + Vec2::new(-5.0, -1.0), icon + Vec2::new(0.0, 4.0)], st);
    painter.line_segment([icon + Vec2::new(5.0, -1.0), icon + Vec2::new(0.0, 4.0)], st);
    painter.line_segment([icon + Vec2::new(-9.0, 9.0), icon + Vec2::new(9.0, 9.0)], st);
    let text = painter.text(pos2(icon.x + 12.0 + 16.0, bar.center().y), Align2::LEFT_CENTER, p.label(), FontId::proportional(16.0), pal.light);
    // RMProgressBar: 4 px fill in light, its background dark on the dark bar. The width is
    // 183 * progress unclamped in the app; drawn clamped to the bar's 183 px.
    let f = p.fraction();
    let w = if f.is_finite() { (183.0 * f as f32).clamp(0.0, 183.0) } else if f > 0.0 { 183.0 } else { 0.0 };
    let fill = Rect::from_min_size(pos2(text.right() + 16.0, bar.center().y - 2.0), Vec2::new(w, 4.0));
    painter.rect_filled(fill, 2.0, pal.light);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_follows_import_progress_qml() {
        let mut p = Progress::default();
        let (a, b, c) = (PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c"));
        p.started(a.clone(), 0.0);
        p.started(b.clone(), 0.0);
        assert_eq!(p.label(), "Importing (0 of 2) documents");
        // Hidden for the first second.
        assert_eq!(p.tick(0.9), Some(1.0));
        assert!(!p.visible);
        p.tick(1.0);
        assert!(p.visible);
        p.removed(&a, 1.5);
        assert_eq!((p.label(), p.fraction()), ("Importing (1 of 2) documents".to_string(), 0.5));
        // A third file while one is left: totalFiles stays 2, so the label keeps its last value
        // (addToModel's push does not notify), though the model now holds two.
        p.started(c.clone(), 1.6);
        assert_eq!(p.label(), "Importing (1 of 2) documents");
        p.removed(&b, 2.0);
        assert_eq!(p.label(), "Importing (1 of 2) documents", "|1 - 2|");
        p.removed(&c, 2.5);
        assert_eq!(p.label(), "Importing (2 of 2) documents");
        // The complete timer hides it 500 ms after the model empties, and resets totalFiles.
        assert_eq!(p.tick(2.9), Some(3.0));
        assert!(p.visible);
        p.tick(3.0);
        assert!(!p.visible);
        assert_eq!(p.label(), "Importing (0 of 0) documents");
        assert!(p.fraction().is_nan());
    }

    #[test]
    fn imports_done_within_a_second_never_show_it() {
        let mut p = Progress::default();
        p.started(PathBuf::from("a"), 0.0);
        p.removed(&PathBuf::from("a"), 0.3);
        // The visibility timer stopped; the complete timer fires at 0.8.
        assert_eq!(p.tick(0.5), Some(0.8));
        p.tick(2.0);
        assert!(!p.visible);
    }

    #[test]
    fn a_new_import_inside_the_complete_timer_keeps_the_bar() {
        let mut p = Progress::default();
        p.started(PathBuf::from("a"), 0.0);
        p.tick(1.0);
        p.removed(&PathBuf::from("a"), 2.0);
        p.started(PathBuf::from("b"), 2.2);
        // The complete timer still fires: visible stays (one in the model), totalFiles 0, so
        // the label reads "1 of 0" and the bar is past full, as in the app.
        p.tick(2.5);
        assert!(p.visible);
        assert_eq!(p.label(), "Importing (1 of 0) documents");
        assert!(p.fraction().is_infinite());
    }

    #[test]
    fn the_queue_runs_one_job_at_a_time_and_refuses_duplicates() {
        let dir = std::env::temp_dir().join(format!("rmclient-importq-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let mut q = Importer::default();
        let job = |f: &str| Job { file: dir.join(f), parent: String::new(), source: "", dropped: true };
        assert!(q.enqueue(job("x.txt"), 0.0));
        assert!(!q.enqueue(job("x.txt"), 0.0), "same document twice");
        assert!(q.enqueue(job("y.txt"), 0.0));
        assert_eq!(q.progress.label(), "Importing (0 of 2) documents");
        let d = q.poll(&dir, 0.0, true).expect("drained");
        // No renderer for .txt: both fail; nothing reaches the library.
        assert!(d.imported.is_empty());
        assert_eq!(d.failed.iter().map(|f| f.0.file.file_name().unwrap().to_str().unwrap()).collect::<Vec<_>>(), ["x.txt", "y.txt"]);
        assert!(!q.busy());
        assert!(q.poll(&dir, 0.0, false).is_none());
        // Polled once a frame, as the app does: every result arrives once, none is taken for
        // a dead thread.
        for f in ["p.txt", "q.txt", "r.txt"] {
            q.enqueue(job(f), 0.0);
        }
        let start = std::time::Instant::now();
        let d = loop {
            if let Some(d) = q.poll(&dir, 0.0, false) {
                break d;
            }
            assert!(start.elapsed().as_secs() < 30, "the queue drains");
            std::thread::yield_now();
        };
        assert_eq!(d.failed.len(), 3);
        assert!(d.failed.iter().all(|(_, e)| e.contains("Failed to import document")), "{:?}", d.failed);
        std::fs::remove_dir_all(&dir).ok();
    }
}
