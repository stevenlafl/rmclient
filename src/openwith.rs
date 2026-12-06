//! "Open with": FileImporterWindows (meta-object 0x140ff3320, docs/traces/import.md section 10).
//!
//! The app is one instance: main (FUN_1400373d0) makes FileImporterWindows, which takes the
//! named mutex "reMarkableWindowsClient" (CreateMutexA, FUN_140096e70). When it already exists
//! (ERROR_ALREADY_EXISTS) the new process writes its arguments after argv[0], each followed by
//! ';', to the setting `FileImported` (HKCU\Software\remarkable\desktop, FUN_1400968c0 ->
//! FUN_140096b60) and exits 0 without a window. Otherwise it starts, writes its own arguments
//! there the same way when it has any, and polls the setting every 1000 ms (FUN_140096830 ->
//! FUN_140096950): split on ';' skipping empty parts, each one emitted as
//! PlatformHelpers.documentAccepted(QUrl::fromLocalFile(path), "", "", false, false), so it is
//! imported into My files with `source` "com.remarkable.windows" (library.rs
//! edit::document_accepted); then the setting is written back empty. A second process overwrites
//! the value rather than adding to it, and one started with no arguments writes it empty.
//!
//! On Linux the mutex is an exclusive lock on `instance.lock` and the setting is the file
//! `FileImported`, both in the profile's data folder, and the paths come from the command line
//! (the desktop entry's `%F`, scripts/install-desktop.sh).

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const FILE_IMPORTED: &str = "FileImported";

/// The first process holds the lock for its life.
pub struct Instance {
    _lock: File,
}

pub enum Start {
    /// This process runs the app.
    First(Instance),
    /// Another process runs it and has been handed the files; exit 0.
    Handed,
}

/// FileImporterWindows at startup, for the arguments after the program name.
pub fn start(dir: &Path, args: &[String]) -> Result<Start> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let lock = File::options().create(true).truncate(false).write(true).open(dir.join("instance.lock")).context("instance lock")?;
    let first = match lock.try_lock() {
        Ok(()) => true,
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(std::fs::TryLockError::Error(e)) => return Err(e).context("instance lock"),
    };
    // The running app is handed every invocation's arguments, even none; the first process
    // writes them only when it has some (`1 < arguments().size()`, 0x1400377a8).
    if !first || !args.is_empty() {
        write(dir, args)?;
    }
    Ok(if first { Start::First(Instance { _lock: lock }) } else { Start::Handed })
}

/// FUN_1400968c0: each argument followed by ';'.
/// UX-FIX(FUN_1400968c0): the app writes each argument as given; we make a relative path
/// absolute first because `rmclient FILE` from a shell hands it to a process with another
/// working directory (Explorer and the desktop entry's `%F` always pass absolute paths).
fn write(dir: &Path, args: &[String]) -> Result<()> {
    let v: String = args
        .iter()
        .map(|a| std::path::absolute(a).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| a.clone()))
        .map(|a| format!("{a};"))
        .collect();
    std::fs::write(dir.join(FILE_IMPORTED), v).context("writing FileImported")
}

/// One poll (FUN_140096950): the files waiting, and the setting cleared when there were any.
pub fn take(dir: &Path) -> Vec<PathBuf> {
    let path = dir.join(FILE_IMPORTED);
    let v = std::fs::read_to_string(&path).unwrap_or_default();
    if v.is_empty() {
        return Vec::new();
    }
    let files = v.split(';').filter(|p| !p.is_empty()).map(PathBuf::from).collect();
    if let Err(e) = std::fs::write(&path, "") {
        log::warn!("cannot clear {}: {e}", path.display());
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_process_hands_its_files_to_the_first() {
        let d = std::env::temp_dir().join(format!("rmclient-openwith-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        // Absolute on this OS: "/a/x.pdf" is drive-relative on Windows.
        let abs = |p: &str| std::path::absolute(p).unwrap();
        let first = start(&d, &["/a/x.pdf".into()]).unwrap();
        assert!(matches!(first, Start::First(_)));
        assert_eq!(std::fs::read_to_string(d.join(FILE_IMPORTED)).unwrap(), format!("{};", abs("/a/x.pdf").display()));
        // A second process overwrites the value, as the app's does, and exits.
        assert!(matches!(start(&d, &["/b/y.epub".into(), "/c/z.rmdoc".into()]).unwrap(), Start::Handed));
        assert_eq!(take(&d), vec![abs("/b/y.epub"), abs("/c/z.rmdoc")]);
        assert_eq!(std::fs::read_to_string(d.join(FILE_IMPORTED)).unwrap(), "");
        assert!(take(&d).is_empty());
        // A relative path is handed over absolute (UX-FIX in write).
        assert!(matches!(start(&d, &["rel.pdf".into()]).unwrap(), Start::Handed));
        assert_eq!(take(&d), vec![std::env::current_dir().unwrap().join("rel.pdf")]);
        // One with no arguments still writes (empty) and exits.
        std::fs::write(d.join(FILE_IMPORTED), "/q.pdf;").unwrap();
        assert!(matches!(start(&d, &[]).unwrap(), Start::Handed));
        assert!(take(&d).is_empty());
        drop(first);
        // Once the first is gone, the next process runs the app.
        assert!(matches!(start(&d, &[]).unwrap(), Start::First(_)));
        std::fs::remove_dir_all(&d).ok();
    }
}
