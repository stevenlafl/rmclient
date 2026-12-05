//! DocumentWorker::ensureDocumentRendererAvailable (FUN_140560130, documentworker.cpp) for what
//! sits around the renderers: the load type each caller passes, the document's load error
//! (Document +0x2c8, memory only), and the crash guard every EPUB document's renderer creation
//! runs (docs/traces/import.md section 4).
//!
//! Load types per caller (import.md section 4, observed): only SceneView's acquire
//! (setDocumentWrapper FUN_140457af0, behaviour 2) loads Unconditional; every other load is
//! NotIfPreviouslyFailed: a worker made by acquireDocumentWorker behaviour 0 (document tasks'
//! initWorker, import, PageSelection.setDocumentId, search), PasswordTask, export
//! (doExportDocument), the table of contents and every page job (thumbnails, tiles, lines).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

use crate::library::FileType;

/// DocumentWorker::DocumentLoadType.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadType {
    Unconditional = 0,
    NotIfPreviouslyFailed = 1,
}

/// DocumentIO::LoadErrorType (meta 0x140c98ce0). rmclient records LegacyLinesConversionFailed,
/// UnsupportedFormatVersion and CloudArchive (library::load_entry_writes), PotentiallyUnstable,
/// and Unspecified and MissingPdf (a renderer's failed initialize).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadErrorType {
    LegacyLinesConversionFailed = 1,
    UnsupportedFormatVersion = 2,
    MissingPdf = 3,
    CloudArchive = 4,
    PotentiallyUnstable = 5,
    Unspecified = 15,
}

impl LoadErrorType {
    /// QmlDocumentWrapper.loadErrorDescription (FUN_140661af0).
    pub fn description(self) -> &'static str {
        match self {
            LoadErrorType::LegacyLinesConversionFailed => "Unable to view document. File format is outdated.",
            LoadErrorType::UnsupportedFormatVersion => "There's a mismatch in format versions. Try updating your software.",
            LoadErrorType::MissingPdf => "Your PDF file seems to be missing. Try importing it again.",
            LoadErrorType::CloudArchive => "Document is archived.",
            LoadErrorType::PotentiallyUnstable | LoadErrorType::Unspecified => "Something seems to be wrong. Please try to restart.",
        }
    }
}

/// The highest `.content` formatVersion this build reads (FUN_1406cdad0 returns 2).
pub const SUPPORTED_FORMAT_VERSION: i64 = 2;

/// The document's format version as the content reader takes it (FUN_1406cefc0, document
/// +0x254): `formatVersion` through QJsonValue::toInt(0), so only a number with an integral
/// value in int range counts, raised to at least 1; with no key, 1 (FUN_1406cf2b0).
pub fn format_version(content: &serde_json::Value) -> i64 {
    match content.get("formatVersion") {
        None => 1,
        Some(v) => {
            let n = v.as_f64().filter(|f| f.fract() == 0.0 && *f >= f64::from(i32::MIN) && *f <= f64::from(i32::MAX)).map_or(0, |f| f as i64);
            n.max(1)
        }
    }
}

/// Document::loadAuxiliaryData's first test after the required files (Document.c:471-480,
/// FUN_140661180 region): a format version above SUPPORTED_FORMAT_VERSION is setLoadError(2)
/// UnsupportedFormatVersion, and the load stops there (no archive check, no legacy notebook
/// conversion). Its other branch, a version below 1 (setLoadError(15)), cannot come from the
/// reader, which raises every value to 1.
pub fn format_version_error(content: &serde_json::Value) -> Option<LoadErrorType> {
    (format_version(content) > SUPPORTED_FORMAT_VERSION).then_some(LoadErrorType::UnsupportedFormatVersion)
}

/// Why ensure gave no renderer.
#[derive(Debug)]
pub enum Failure {
    /// The document already failed and the load is NotIfPreviouslyFailed: the app returns
    /// false and emits nothing (0x14056019e).
    PreviouslyFailed,
    /// This load emitted documentError(type); the document now carries it.
    Error(LoadErrorType),
    /// The PDF needs a password this load did not have: the renderer's invalidPassword flag
    /// skips the error report, so nothing is recorded (pdf-password.md 2).
    InvalidPassword,
    /// The worker was interrupted while the renderer initialized (shut_down): the renderer's
    /// cancel flag (+0xa8, tested at 0x140561113) skips the error report, so nothing is
    /// recorded.
    Interrupted,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::PreviouslyFailed => write!(f, "no document renderer: the document failed to load before"),
            Failure::Error(t) => write!(f, "no document renderer: load error {t:?}"),
            Failure::InvalidPassword => write!(f, "no document renderer: incorrect password"),
            Failure::Interrupted => write!(f, "no document renderer: interrupted"),
        }
    }
}

impl std::error::Error for Failure {}

/// Each document's load error, by `<dir>/<id>`: Document +0x2c8, set by the worker's
/// documentError and cleared by loadingSucceeded (setLoadError(0)). A new worker's failed flag
/// is seeded from it (createWorker, FUN_14056f600), so here the flag is the error itself.
static ERRORS: LazyLock<Mutex<HashMap<PathBuf, LoadErrorType>>> = LazyLock::new(Default::default);

/// EPUB documents whose `<id>.pdf` renderer was initialised in this process. rmclient's PDF
/// renderer opens pages one at a time (scene::Doc), so this only records that the guarded
/// initialize ran, as epub::pages' cache does for the EPUB renderer.
static PDF_READY: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// The worker's lock around renderer construction ("failed to acquire lock during renderer
/// construction"). One for the process, so no load ever sees another's marker.
static ENSURE: Mutex<()> = Mutex::new(());

/// The interruption flag of each EPUB renderer initialize running now, by `<dir>/<id>`, and
/// the libraries shutting down. The flag is the worker's (DocumentWorker +0x4b0):
/// createRenderer (FUN_140557c40) points the renderer's +0xa8 at it and initialize the
/// context's +0x110, which rebuildIndex tests before each spine item. The worker raises it
/// (FUN_1408e5db0, "Interruption of %s requested") when it is destroyed (FUN_1405500f0), when
/// the Document drops it (FUN_14065f350: the Document's destructor, the library's purgeEntry
/// and FUN_1404ca160) and on setEpubLayout; not when the view closes, so a rebuild goes on
/// after the book is closed. rmclient raises it at shutdown only (shut_down).
static RUNNING: LazyLock<(Mutex<(HashMap<PathBuf, Arc<AtomicBool>>, HashSet<PathBuf>)>, Condvar)> = LazyLock::new(Default::default);

/// The app's workers interrupted as they are destroyed at shutdown: every running EPUB
/// initialize stops at its next spine item and returns, so its crash marker goes (guard), and
/// any that would start now is refused before it writes one. Returns once none runs. Kept per
/// library so one process can hold several (the tests).
pub fn shut_down(dir: &Path) {
    let (lock, cv) = &*RUNNING;
    let mut running = lock.lock().unwrap_or_else(|e| e.into_inner());
    running.1.insert(dir.to_path_buf());
    for (k, flag) in &running.0 {
        if k.starts_with(dir) {
            log::debug!("Interruption of {} requested", k.display());
            flag.store(true, Ordering::SeqCst);
        }
    }
    while running.0.keys().any(|k| k.starts_with(dir)) {
        running = cv.wait(running).unwrap_or_else(|e| e.into_inner());
    }
}

/// Whether an `ensure` of this load would initialize an EPUB's renderer: the book has none
/// yet, no `<id>.pdf`, and the load is not refused first (a recorded error or a crash marker on
/// a NotIfPreviouslyFailed load). That is the one load that takes seconds (a rebuild).
pub fn initializes(dir: &Path, id: &str, ft: FileType, load: LoadType) -> bool {
    ft == FileType::Ebook
        && !pdf_path(dir, id, "").is_file()
        && !crate::epub::pages::has_renderer(dir, id)
        && !(load == LoadType::NotIfPreviouslyFailed && (load_error(dir, id).is_some() || pdf_path(dir, id, ".temp").exists()))
}

fn key(dir: &Path, id: &str) -> PathBuf {
    dir.join(id)
}

/// The document's loadErrorType, None for LoadErrorType::None.
pub fn load_error(dir: &Path, id: &str) -> Option<LoadErrorType> {
    ERRORS.lock().unwrap_or_else(|e| e.into_inner()).get(&key(dir, id)).copied()
}

pub(crate) fn set_load_error(dir: &Path, id: &str, t: Option<LoadErrorType>) {
    let mut all = ERRORS.lock().unwrap_or_else(|e| e.into_inner());
    match t {
        Some(t) => all.insert(key(dir, id), t),
        None => all.remove(&key(dir, id)),
    };
}

/// `<dir>/<id>.pdf` plus `suffix` (the literals at 0x140c9e820 and 0x140c9e888).
fn pdf_path(dir: &Path, id: &str, suffix: &str) -> PathBuf {
    dir.join(format!("{id}.pdf{suffix}"))
}

/// The guard ensureDocumentRendererAvailable runs for an EPUB document before its renderer is
/// made (0x140560452-0x1405606ab, then 0x1405610a4), around `init`, the renderer's initialize:
/// 1. `<id>.pdf.backup` is removed when it and `<id>.pdf` both exist.
/// 2. A NotIfPreviouslyFailed load with `<id>.pdf.temp` present stops: Err, marker kept.
/// 3. Otherwise an empty `<id>.pdf.temp` is written, `init` runs, and the marker is removed
///    whatever `init` returned, so it survives only a crash inside `init`. Neither write nor
///    remove failing stops the load; both are only logged.
///
/// Both files are local only: sync's entry files and sizeInBytes name exact suffixes.
pub fn guard<T>(dir: &Path, id: &str, load: LoadType, init: impl FnOnce() -> T) -> Result<T, LoadErrorType> {
    let backup = pdf_path(dir, id, ".backup");
    if backup.exists() && pdf_path(dir, id, "").exists() {
        log::warn!("Found stale EPUB PDF backup, removing it: {}", backup.display());
        if std::fs::remove_file(&backup).is_err() {
            log::warn!("Failed to remove stale EPUB PDF backup");
        }
    }
    let marker = pdf_path(dir, id, ".temp");
    if load == LoadType::NotIfPreviouslyFailed && marker.exists() {
        return Err(LoadErrorType::PotentiallyUnstable);
    }
    if std::fs::write(&marker, b"").is_err() {
        log::error!("failed to write marker file {}", marker.display());
    }
    let r = init();
    if std::fs::remove_file(&marker).is_err() {
        log::error!("failed to remove marker file {}", marker.display());
    }
    Ok(r)
}

/// ensureDocumentRendererAvailable for document `id` of type `ft` (the worker's fileType):
/// Ok when the document has a renderer after it. A notebook's NotebookBackgroundRenderer has
/// nothing that can fail, so for a notebook only the failed-flag test applies. Renderers are
/// kept for the process (PDF_READY, epub::pages), where the app's die with the worker (APPROX:
/// a PDF whose file goes after its first load in a run gets no error 3). In the app's order:
/// - a renderer already made: Ok, and an Unconditional load emits loadingSucceeded, which
///   clears the load error;
/// - a document that failed before, on a NotIfPreviouslyFailed load: PreviouslyFailed;
/// - an EPUB: the guard, around the PdfRenderer's initialize when `<id>.pdf` exists (the
///   check at 0x14056071c) and the EPubRenderer's otherwise. A refused load sets error 5
///   (failed flag, errorOccurred, documentError(PotentiallyUnstable), 0x140560671);
/// - a PDF: the PdfRenderer's initialize (pdfium on `<id>.pdf` with `password`, the
///   renderer's +0x70), with no guard;
/// - a successful initialize clears the load error. One that fails on the password sets the
///   renderer's invalidPassword flag, which skips the error report (0x140561145): InvalidPassword,
///   nothing recorded. Any other failure drops the renderer, sets the failed flag and emits
///   errorOccurred, then documentError (0x14056113d-0x140561232): MissingPdf (3) when the
///   fileType is "pdf" and `<id>.pdf` does not exist, else Unspecified (15). So
///   NotIfPreviouslyFailed loads are refused until an Unconditional load succeeds. An EPUB
///   initialize the worker's interruption stopped (shut_down) is not reported: Interrupted.
pub fn ensure(dir: &Path, id: &str, ft: FileType, password: Option<&str>, load: LoadType) -> Result<(), Failure> {
    let epub = ft == FileType::Ebook;
    if !epub && ft != FileType::Pdf {
        // The failed-flag test (0x14056018e) comes before the renderer is chosen, so a
        // notebook with a load error (1, 2 or 4 from the entry load) is refused too; an
        // Unconditional load makes the renderer and clears the error.
        if load == LoadType::NotIfPreviouslyFailed && load_error(dir, id).is_some() {
            return Err(Failure::PreviouslyFailed);
        }
        if load == LoadType::Unconditional {
            set_load_error(dir, id, None);
        }
        return Ok(());
    }
    let pdf = pdf_path(dir, id, "");
    let by_pdf = !epub || pdf.is_file();
    let made = || if by_pdf { PDF_READY.lock().unwrap_or_else(|e| e.into_inner()).contains(&key(dir, id)) } else { crate::epub::pages::has_renderer(dir, id) };
    let ready = || {
        if load == LoadType::Unconditional {
            set_load_error(dir, id, None);
        }
        Ok(())
    };
    // Checked before the lock too, so a book already open never waits behind another book's
    // initialize on the thumbnail thread.
    if made() {
        return ready();
    }
    let _lock = ENSURE.lock().unwrap_or_else(|e| e.into_inner());
    if made() {
        return ready();
    }
    if load == LoadType::NotIfPreviouslyFailed && load_error(dir, id).is_some() {
        return Err(Failure::PreviouslyFailed);
    }
    let flag = Arc::new(AtomicBool::new(false));
    let init = || -> anyhow::Result<()> {
        if by_pdf {
            if epub {
                log::debug!("Creating PDF renderer for EPUB document");
            }
            let bytes = std::fs::read(&pdf)?;
            if let Err(e) = crate::pdf::import_info(&bytes, password) {
                return Err(if crate::pdf::is_password_error(&e) { anyhow::Error::new(Failure::InvalidPassword) } else { e });
            }
            PDF_READY.lock().unwrap_or_else(|e| e.into_inner()).insert(key(dir, id));
            Ok(())
        } else {
            crate::epub::pages::initialize(dir, id, &flag)
        }
    };
    // The EPUB renderer's interruption flag, registered before the guard writes its marker so
    // a shutdown either waits for this initialize or refuses it first.
    let (lock, cv) = &*RUNNING;
    let k = key(dir, id);
    let track = epub && !by_pdf;
    if track {
        let mut running = lock.lock().unwrap_or_else(|e| e.into_inner());
        if running.1.contains(dir) {
            return Err(Failure::Interrupted);
        }
        running.0.insert(k.clone(), flag.clone());
    }
    let r = if epub {
        let r = guard(dir, id, load, init);
        if track {
            lock.lock().unwrap_or_else(|e| e.into_inner()).0.remove(&k);
            cv.notify_all();
        }
        match r {
            Err(t) => {
                set_load_error(dir, id, Some(t));
                return Err(Failure::Error(t));
            }
            Ok(r) => r,
        }
    } else {
        init()
    };
    match r {
        Ok(()) => {
            set_load_error(dir, id, None);
            Ok(())
        }
        Err(e) if matches!(e.downcast_ref::<Failure>(), Some(Failure::InvalidPassword)) => Err(Failure::InvalidPassword),
        Err(e) if matches!(e.downcast_ref::<Failure>(), Some(Failure::Interrupted)) => Err(Failure::Interrupted),
        Err(e) => {
            log::warn!("document renderer initialize failed for {id}: {e:#}");
            let t = if ft == FileType::Pdf && !pdf.exists() { LoadErrorType::MissingPdf } else { LoadErrorType::Unspecified };
            set_load_error(dir, id, Some(t));
            Err(Failure::Error(t))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rmclient-docload-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The stale backup goes only when `<id>.pdf` is there too, and before the marker test, so
    /// a refused load still removes it.
    #[test]
    fn a_stale_backup_is_removed_only_beside_the_pdf() {
        let d = tempdir("backup");
        let backup = d.join("b.pdf.backup");
        std::fs::write(&backup, b"x").unwrap();
        assert_eq!(guard(&d, "b", LoadType::NotIfPreviouslyFailed, || 1), Ok(1));
        assert!(backup.exists(), "no <id>.pdf: the backup stays");
        std::fs::write(d.join("b.pdf"), b"%PDF").unwrap();
        std::fs::write(d.join("b.pdf.temp"), b"").unwrap();
        assert_eq!(guard(&d, "b", LoadType::NotIfPreviouslyFailed, || 1), Err(LoadErrorType::PotentiallyUnstable));
        assert!(!backup.exists(), "beside <id>.pdf the backup goes, even on a refused load");
        std::fs::remove_dir_all(&d).ok();
    }

    /// A marker left by a crash refuses a NotIfPreviouslyFailed load with error 5, keeps the
    /// marker, and records the error, which then refuses later such loads silently; an
    /// Unconditional load proceeds and clears it.
    #[test]
    fn a_left_marker_refuses_not_if_previously_failed_loads() {
        let d = tempdir("marker");
        let marker = d.join("m.pdf.temp");
        std::fs::write(&marker, b"").unwrap();
        let mut ran = false;
        assert_eq!(guard(&d, "m", LoadType::NotIfPreviouslyFailed, || ran = true), Err(LoadErrorType::PotentiallyUnstable));
        assert!(!ran && marker.exists());

        assert!(matches!(ensure(&d, "m", FileType::Ebook, None, LoadType::NotIfPreviouslyFailed), Err(Failure::Error(LoadErrorType::PotentiallyUnstable))));
        assert!(marker.exists());
        assert_eq!(load_error(&d, "m"), Some(LoadErrorType::PotentiallyUnstable));
        assert!(matches!(ensure(&d, "m", FileType::Ebook, None, LoadType::NotIfPreviouslyFailed), Err(Failure::PreviouslyFailed)));
        // A notebook has no guard and nothing to fail, but the failed-flag test comes first.
        assert!(ensure(&d, "nb", FileType::Notebook, None, LoadType::NotIfPreviouslyFailed).is_ok());
        assert!(matches!(ensure(&d, "m", FileType::Notebook, None, LoadType::NotIfPreviouslyFailed), Err(Failure::PreviouslyFailed)));

        // The force-open: the view's Unconditional load. With `<id>.pdf` the PdfRenderer is
        // made, the marker goes and the error clears.
        std::fs::write(d.join("m.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "m", FileType::Ebook, None, LoadType::Unconditional).unwrap();
        assert!(!marker.exists());
        assert_eq!(load_error(&d, "m"), None);
        // The renderer exists now: every load type gets it.
        ensure(&d, "m", FileType::Ebook, None, LoadType::NotIfPreviouslyFailed).unwrap();
        std::fs::remove_dir_all(&d).ok();
    }

    /// Without a marker every load type writes it, runs initialize with it present, and removes
    /// it after, also when initialize fails.
    #[test]
    fn the_marker_exists_only_during_initialize() {
        let d = tempdir("during");
        let marker = d.join("t.pdf.temp");
        for load in [LoadType::Unconditional, LoadType::NotIfPreviouslyFailed] {
            assert_eq!(guard(&d, "t", load, || marker.exists()), Ok(true));
            assert!(!marker.exists());
            let r = guard(&d, "t", load, || -> anyhow::Result<()> { anyhow::bail!("initialize failed") });
            assert!(r.unwrap().is_err());
            assert!(!marker.exists());
        }
        // A marker present on an Unconditional load is rewritten and removed the same way.
        std::fs::write(&marker, b"").unwrap();
        assert_eq!(guard(&d, "t", LoadType::Unconditional, || marker.exists()), Ok(true));
        assert!(!marker.exists());
        std::fs::remove_dir_all(&d).ok();
    }

    /// A PDF document's PdfRenderer initialize (0x14056113d-0x140561232): a missing `<id>.pdf`
    /// is MissingPdf, an unreadable one Unspecified, and a locked one without its password
    /// records nothing (invalidPassword). No crash marker is written for a PDF. An
    /// Unconditional load that succeeds clears the error; the renderer is then kept.
    #[test]
    fn a_pdfs_failed_initialize_is_missing_pdf_or_unspecified() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let d = tempdir("pdfinit");
        let pdf = FileType::Pdf;
        let r = ensure(&d, "gone", pdf, None, LoadType::NotIfPreviouslyFailed);
        assert!(matches!(r, Err(Failure::Error(LoadErrorType::MissingPdf))), "{r:?}");
        assert_eq!(load_error(&d, "gone"), Some(LoadErrorType::MissingPdf));
        assert!(matches!(ensure(&d, "gone", pdf, None, LoadType::NotIfPreviouslyFailed), Err(Failure::PreviouslyFailed)));
        assert!(!d.join("gone.pdf.temp").exists());

        std::fs::write(d.join("bad.pdf"), b"%PDF").unwrap();
        let r = ensure(&d, "bad", pdf, None, LoadType::NotIfPreviouslyFailed);
        assert!(matches!(r, Err(Failure::Error(LoadErrorType::Unspecified))), "{r:?}");
        std::fs::write(d.join("bad.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "bad", pdf, None, LoadType::Unconditional).unwrap();
        assert_eq!(load_error(&d, "bad"), None);
        ensure(&d, "bad", pdf, None, LoadType::NotIfPreviouslyFailed).unwrap();

        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/pdf/locked-secret.pdf"), d.join("lock.pdf")).unwrap();
        assert!(matches!(ensure(&d, "lock", pdf, None, LoadType::NotIfPreviouslyFailed), Err(Failure::InvalidPassword)));
        assert_eq!(load_error(&d, "lock"), None);
        ensure(&d, "lock", pdf, Some("secret"), LoadType::Unconditional).unwrap();
        std::fs::remove_dir_all(&d).ok();
    }

    /// A normal open of an EPUB document leaves no marker: a NotIfPreviouslyFailed load with
    /// nothing left over makes the renderer (here the PdfRenderer for `<id>.pdf`) and cleans
    /// up. A failing initialize (no book to read) also leaves none, and records error 15, which
    /// refuses NotIfPreviouslyFailed loads until an Unconditional load succeeds.
    #[test]
    fn a_normal_open_leaves_no_marker() {
        let d = tempdir("normal");
        std::fs::write(d.join("n.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "n", FileType::Ebook, None, LoadType::NotIfPreviouslyFailed).unwrap();
        assert!(!d.join("n.pdf.temp").exists());
        assert_eq!(load_error(&d, "n"), None);
        let r = ensure(&d, "x", FileType::Ebook, None, LoadType::NotIfPreviouslyFailed);
        assert!(matches!(r, Err(Failure::Error(LoadErrorType::Unspecified))), "{r:?}");
        assert!(!d.join("x.pdf.temp").exists());
        assert_eq!(load_error(&d, "x"), Some(LoadErrorType::Unspecified));
        assert!(matches!(ensure(&d, "x", FileType::Ebook, None, LoadType::NotIfPreviouslyFailed), Err(Failure::PreviouslyFailed)));
        // An Unconditional load runs initialize again: failing, the error stays.
        assert!(matches!(ensure(&d, "x", FileType::Ebook, None, LoadType::Unconditional), Err(Failure::Error(LoadErrorType::Unspecified))));
        // Once the book can be read, an Unconditional load succeeds and clears it.
        std::fs::write(d.join("x.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "x", FileType::Ebook, None, LoadType::Unconditional).unwrap();
        assert_eq!(load_error(&d, "x"), None);
        std::fs::remove_dir_all(&d).ok();
    }
}
