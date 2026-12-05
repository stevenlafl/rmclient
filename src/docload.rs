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
use std::sync::{LazyLock, Mutex};

/// DocumentWorker::DocumentLoadType.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadType {
    Unconditional = 0,
    NotIfPreviouslyFailed = 1,
}

/// DocumentIO::LoadErrorType (meta 0x140c98ce0). rmclient records LegacyLinesConversionFailed
/// (library::load_entry_writes), PotentiallyUnstable and
/// Unspecified (an EPUB renderer's failed initialize).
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

/// Why ensure gave no renderer.
#[derive(Debug)]
pub enum Failure {
    /// The document already failed and the load is NotIfPreviouslyFailed: the app returns
    /// false and emits nothing (0x14056019e).
    PreviouslyFailed,
    /// This load emitted documentError(type); the document now carries it.
    Error(LoadErrorType),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::PreviouslyFailed => write!(f, "no document renderer: the document failed to load before"),
            Failure::Error(t) => write!(f, "no document renderer: load error {t:?}"),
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

/// ensureDocumentRendererAvailable for document `id`: Ok when the document has a renderer
/// after it. Only an EPUB does anything here; the other types' renderers have no guard and
/// rmclient opens them where they draw. For an EPUB, in the app's order:
/// - a renderer already made: Ok, and an Unconditional load emits loadingSucceeded, which
///   clears the load error;
/// - a document that failed before, on a NotIfPreviouslyFailed load: PreviouslyFailed;
/// - otherwise the guard, around the PdfRenderer's initialize when `<id>.pdf` exists (the
///   check at 0x14056071c) and the EPubRenderer's otherwise. A refused load sets error 5
///   (failed flag, errorOccurred, documentError(PotentiallyUnstable), 0x140560671); a
///   successful one clears the load error;
/// - an initialize that fails sets error 15 the same way (0x14056113d-0x140561232: the renderer
///   is dropped, the failed flag set, errorOccurred, then documentError(Unspecified); the
///   MissingPdf (3) branch there needs fileType "pdf", and the invalid-password flag is a PDF's),
///   so NotIfPreviouslyFailed loads are refused until an Unconditional load succeeds. The
///   renderer's cancel flag, which skips all of it, is never set on this path in rmclient.
pub fn ensure(dir: &Path, id: &str, epub: bool, load: LoadType) -> Result<(), Failure> {
    if !epub {
        return Ok(());
    }
    let pdf = pdf_path(dir, id, "");
    let by_pdf = pdf.is_file();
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
    let init = || -> anyhow::Result<()> {
        if by_pdf {
            log::debug!("Creating PDF renderer for EPUB document");
            let bytes = std::fs::read(&pdf)?;
            crate::pdf::import_info(&bytes, None)?;
            PDF_READY.lock().unwrap_or_else(|e| e.into_inner()).insert(key(dir, id));
            Ok(())
        } else {
            crate::epub::pages::initialize(dir, id)
        }
    };
    match guard(dir, id, load, init) {
        Err(t) => {
            set_load_error(dir, id, Some(t));
            Err(Failure::Error(t))
        }
        Ok(Ok(())) => {
            set_load_error(dir, id, None);
            Ok(())
        }
        Ok(Err(e)) => {
            log::warn!("document renderer initialize failed for {id}: {e:#}");
            set_load_error(dir, id, Some(LoadErrorType::Unspecified));
            Err(Failure::Error(LoadErrorType::Unspecified))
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

        assert!(matches!(ensure(&d, "m", true, LoadType::NotIfPreviouslyFailed), Err(Failure::Error(LoadErrorType::PotentiallyUnstable))));
        assert!(marker.exists());
        assert_eq!(load_error(&d, "m"), Some(LoadErrorType::PotentiallyUnstable));
        assert!(matches!(ensure(&d, "m", true, LoadType::NotIfPreviouslyFailed), Err(Failure::PreviouslyFailed)));
        // A PDF and a notebook have no guard.
        assert!(ensure(&d, "m", false, LoadType::NotIfPreviouslyFailed).is_ok());

        // The force-open: the view's Unconditional load. With `<id>.pdf` the PdfRenderer is
        // made, the marker goes and the error clears.
        std::fs::write(d.join("m.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "m", true, LoadType::Unconditional).unwrap();
        assert!(!marker.exists());
        assert_eq!(load_error(&d, "m"), None);
        // The renderer exists now: every load type gets it.
        ensure(&d, "m", true, LoadType::NotIfPreviouslyFailed).unwrap();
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

    /// A normal open of an EPUB document leaves no marker: a NotIfPreviouslyFailed load with
    /// nothing left over makes the renderer (here the PdfRenderer for `<id>.pdf`) and cleans
    /// up. A failing initialize (no book to read) also leaves none, and records error 15, which
    /// refuses NotIfPreviouslyFailed loads until an Unconditional load succeeds.
    #[test]
    fn a_normal_open_leaves_no_marker() {
        let d = tempdir("normal");
        std::fs::write(d.join("n.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "n", true, LoadType::NotIfPreviouslyFailed).unwrap();
        assert!(!d.join("n.pdf.temp").exists());
        assert_eq!(load_error(&d, "n"), None);
        let r = ensure(&d, "x", true, LoadType::NotIfPreviouslyFailed);
        assert!(matches!(r, Err(Failure::Error(LoadErrorType::Unspecified))), "{r:?}");
        assert!(!d.join("x.pdf.temp").exists());
        assert_eq!(load_error(&d, "x"), Some(LoadErrorType::Unspecified));
        assert!(matches!(ensure(&d, "x", true, LoadType::NotIfPreviouslyFailed), Err(Failure::PreviouslyFailed)));
        // An Unconditional load runs initialize again: failing, the error stays.
        assert!(matches!(ensure(&d, "x", true, LoadType::Unconditional), Err(Failure::Error(LoadErrorType::Unspecified))));
        // Once the book can be read, an Unconditional load succeeds and clears it.
        std::fs::write(d.join("x.pdf"), crate::pdf::tests::square_pdf()).unwrap();
        ensure(&d, "x", true, LoadType::Unconditional).unwrap();
        assert_eq!(load_error(&d, "x"), None);
        std::fs::remove_dir_all(&d).ok();
    }
}
