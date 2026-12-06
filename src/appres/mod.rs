//! ENHANCEMENT (Steven, 2026-12-06): the app's own resources on a machine with no checkout.
//! reMarkable.exe carries its fonts, templates, translations, icons and the rest as Qt
//! resources; rmclient reads the same files (text.rs resources_dir) but may not ship them, as
//! they are reMarkable's. So on first start rmclient downloads reMarkable's own Windows
//! installer from downloads.remarkable.com and unpacks the resources on this machine, the way
//! scripts/extract.sh and scripts/qrc-extract.py do in a checkout: carve the Qt Installer
//! Framework's 7z archives out of the installer, decode reMarkable.exe from the one holding it,
//! and write its resource tree. Nothing runs the exe; it is all Rust, on every OS. The app has
//! no such step.
//!
//! Layout, under the data base (store::data_base; ~/.local/share on Linux, %LOCALAPPDATA% on
//! Windows, ~/Library/Application Support on macOS):
//! `rmclient/app-resources/<version>/qrc/` is the tree extracted/<version>/qrc holds (with
//! the same manifest.tsv), `<version>/installed.json` records where it came from, and
//! `download/` holds the installer while it downloads (`<name>.part`, resumed with HTTP Range).
//! The installer is deleted once its resources are in place; a failed unpack keeps it so Retry
//! does not fetch it again.

pub mod fetch;
pub(crate) mod qrc;

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The installer the parity work was checked against (scripts/installers.sha256). Pinned:
/// the hash proves the download is that exact file, and reMarkable keeps old builds
/// downloadable (3.15.0.894 still answered 200 on 2026-12-06).
pub const PINNED: Pinned = Pinned {
    version: "3.29.0.1804",
    url: "https://downloads.remarkable.com/desktop/production/win/reMarkable-3.29.0.1804-win64.exe",
    length: 100_005_368,
    sha256: "8ea2b5ee68004f0c02ee52ca2ad2bed2786899b40c514425a003c7d9ab0358aa",
};

/// Only when the pinned URL is gone (404 or 410): the static update feed, which lists just the
/// current build, with a length and no signature (scripts/fetch.sh reads the same file).
pub const FALLBACK_FEED: &str = "https://downloads.remarkable.com/sparkle/reMarkableWindows/Prod/appcast.xml";

#[derive(Clone, Copy, Debug)]
pub struct Pinned {
    pub version: &'static str,
    pub url: &'static str,
    pub length: u64,
    pub sha256: &'static str,
}

/// One installer to fetch: the pinned one, or the feed's current build (no hash).
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub version: String,
    pub url: String,
    pub length: u64,
    pub sha256: Option<String>,
}

impl Source {
    pub fn pinned() -> Source {
        Source { version: PINNED.version.into(), url: PINNED.url.into(), length: PINNED.length, sha256: Some(PINNED.sha256.into()) }
    }

}

/// Where installers may come from.
pub const HOST: &str = "https://downloads.remarkable.com/";

/// `<host>.../reMarkable-<version>-win64.exe` gives (file name, version); anything else is
/// refused, as scripts/fetch.sh refuses an unexpected enclosure.
pub fn installer_name(url: &str, host: &str) -> Result<(String, String)> {
    let rest = url.strip_prefix(host).ok_or_else(|| anyhow!("unexpected installer URL {url}"))?;
    let name = rest.rsplit('/').next().unwrap_or_default();
    let version = name.strip_prefix("reMarkable-").and_then(|n| n.strip_suffix("-win64.exe")).unwrap_or_default();
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') || version.starts_with('.') {
        bail!("unexpected installer URL {url}");
    }
    Ok((name.to_owned(), version.to_owned()))
}

/// The feed's first enclosure, as scripts/fetch.sh reads it.
pub fn parse_feed(xml: &str, host: &str) -> Result<Source> {
    let doc = roxmltree::Document::parse(xml).context("the update feed is not XML")?;
    let e = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "enclosure").context("no enclosure in the update feed")?;
    let url = e.attribute("url").context("enclosure has no url")?.to_owned();
    let length = e.attribute("length").and_then(|l| l.parse().ok()).context("enclosure has no length")?;
    let (_, version) = installer_name(&url, host)?;
    Ok(Source { version, url, length, sha256: None })
}

/// What installed.json records beside qrc/.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Marker {
    pub version: String,
    pub url: String,
    pub sha256: String,
    /// The sha256 matched the pin; false for the feed fallback (length checked only).
    pub verified: bool,
    pub files: usize,
}

/// RMCLIENT_APP_RESOURCES_FETCH=0 turns the first-start download off (tests, packagers who
/// put the resources in place themselves).
pub fn fetch_enabled() -> bool {
    std::env::var_os("RMCLIENT_APP_RESOURCES_FETCH").is_none_or(|v| v != "0")
}

/// `<data base>/rmclient/app-resources`.
pub fn root() -> Result<PathBuf> {
    Ok(crate::store::data_base()?.join("rmclient").join("app-resources"))
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|x| x.parse().unwrap_or(0)).collect()
}

/// The installed qrc/ under `root`: the pinned version's when present, else the newest with
/// a marker. A folder with no marker is never used.
pub fn installed_in(root: &Path) -> Option<PathBuf> {
    let ok = |v: &str| root.join(v).join("installed.json").is_file() && root.join(v).join("qrc").is_dir();
    if ok(PINNED.version) {
        return Some(root.join(PINNED.version).join("qrc"));
    }
    let mut v: Vec<String> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && n.chars().all(|c| c.is_ascii_digit() || c == '.') && ok(n))
        .collect();
    v.sort_by_key(|n| version_key(n));
    v.pop().map(|n| root.join(n).join("qrc"))
}

/// installed_in over this user's root.
pub fn installed() -> Option<PathBuf> {
    installed_in(&root().ok()?)
}

/// Where unpacking is: reported to the UI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Download { got: u64, total: u64 },
    Unpack,
}

/// The whole first-start job into `root`: reuse a complete install, else download (resuming),
/// verify, unpack and put the tree in place. Returns the qrc/ folder.
pub async fn ensure(http: &reqwest::Client, root: &Path, cfg: &fetch::Config, cancel: &std::sync::atomic::AtomicBool, progress: &(dyn Fn(Step) + Sync)) -> Result<PathBuf> {
    if let Some(q) = installed_in(root) {
        return Ok(q);
    }
    let dl = root.join("download");
    let pinned = cfg.pinned.clone();
    let (src, path) = match fetch::download(http, &pinned, &dl, cfg, cancel, &|got, total| progress(Step::Download { got, total })).await {
        Ok(p) => (pinned, p),
        Err(e) if matches!(e.downcast_ref::<fetch::Error>(), Some(fetch::Error::Gone(_))) => {
            log::warn!("{e:#}; trying the current build from {FALLBACK_FEED}");
            let src = fetch::feed(http, &cfg.feed_url, &cfg.host).await?;
            let p = fetch::download(http, &src, &dl, cfg, cancel, &|got, total| progress(Step::Download { got, total })).await?;
            log::warn!("installer {} is not the pinned build: its length matches the feed but nothing verifies its content", src.url);
            (src, p)
        }
        Err(e) => return Err(e),
    };
    progress(Step::Unpack);
    let (root2, path2) = (root.to_owned(), path.clone());
    let qrc = tokio::task::spawn_blocking(move || install(&path2, &src, &root2)).await??;
    std::fs::remove_file(&path).ok();
    Ok(qrc)
}

/// Unpacks an installer already on disk into `root/<version>/qrc` through a temp folder and
/// one rename, with installed.json written before the rename, so a folder that exists is
/// always complete.
pub fn install(installer: &Path, src: &Source, root: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    // Leftovers of an earlier run that stopped part way; one under an hour old may be another
    // rmclient's (a second profile) still at work.
    let stale = |e: &std::fs::DirEntry| e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|age| age.as_secs() > 3600);
    for e in std::fs::read_dir(root)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with(".tmp-") && (n.ends_with(&format!("-{}", std::process::id())) || stale(&e)) {
            std::fs::remove_dir_all(e.path()).ok();
        }
    }
    let exe = read_remarkable_exe(installer)?;
    let tmp = root.join(format!(".tmp-{}-{}", src.version, std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let r = (|| -> Result<PathBuf> {
        let files = qrc::extract(&exe, &tmp.join("qrc"))?;
        let marker = Marker { version: src.version.clone(), url: src.url.clone(), sha256: sha256_file(installer)?, verified: src.sha256.is_some(), files };
        std::fs::write(tmp.join("installed.json"), serde_json::to_vec_pretty(&marker)?)?;
        let dest = root.join(&src.version);
        // A version folder with no marker is not ours to keep (installed_in never uses one).
        if dest.is_dir() && !dest.join("installed.json").is_file() {
            std::fs::remove_dir_all(&dest)?;
        }
        if let Err(e) = std::fs::rename(&tmp, &dest) {
            // Another rmclient (a second profile) put the same version in place first.
            if dest.join("installed.json").is_file() {
                std::fs::remove_dir_all(&tmp).ok();
                return Ok(dest.join("qrc"));
            }
            return Err(anyhow::Error::from(e).context(format!("moving the resources into {}", dest.display())));
        }
        Ok(dest.join("qrc"))
    })();
    if r.is_err() {
        std::fs::remove_dir_all(&tmp).ok();
    }
    r
}

pub fn sha256_file(p: &Path) -> Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

const SIG: [u8; 6] = [b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c];

/// Every offset of the 7z signature in the file (scripts/carve_7z.py), read in chunks.
pub fn signatures(f: &mut std::fs::File) -> Result<Vec<u64>> {
    f.seek(SeekFrom::Start(0))?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut carry: Vec<u8> = Vec::new();
    let mut pos = 0u64; // file offset of carry[0]
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&buf[..n]);
        for (i, w) in carry.windows(SIG.len()).enumerate() {
            if w == SIG {
                out.push(pos + i as u64);
            }
        }
        let keep = carry.len().min(SIG.len() - 1);
        let drop = carry.len() - keep;
        carry.drain(..drop);
        pos += drop as u64;
    }
    out.dedup();
    Ok(out)
}

/// A window of a file from `start` to its end, as a file of its own: what one carved part is
/// to the 7z reader (trailing bytes after an archive are ignored).
struct Window {
    f: std::fs::File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.len.saturating_sub(self.pos);
        let n = (buf.len() as u64).min(left) as usize;
        if n == 0 {
            return Ok(0);
        }
        self.f.seek(SeekFrom::Start(self.start + self.pos))?;
        let n = self.f.read(&mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if p < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

/// reMarkable.exe from the first carved archive that lists it. A signature that does not open
/// as an archive (part00 is Qt's MIME database; any hit inside compressed data) is skipped.
pub fn read_remarkable_exe(installer: &Path) -> Result<Vec<u8>> {
    let mut f = std::fs::File::open(installer).with_context(|| format!("opening {}", installer.display()))?;
    let total = f.metadata()?.len();
    let offs = signatures(&mut f)?;
    if offs.is_empty() {
        bail!("no 7z archives in {}", installer.display());
    }
    for off in offs {
        let w = Window { f: f.try_clone()?, start: off, len: total - off, pos: 0 };
        let Ok(mut ar) = sevenz_rust2::ArchiveReader::new(w, sevenz_rust2::Password::empty()) else { continue };
        if !ar.archive().files.iter().any(|e| e.name() == "reMarkable.exe") {
            continue;
        }
        log::info!("reMarkable.exe is in the archive at offset {off}");
        return ar.read_file("reMarkable.exe").map_err(|e| anyhow!("decoding reMarkable.exe: {e}"));
    }
    bail!("no archive in {} holds reMarkable.exe", installer.display())
}

#[cfg(test)]
mod tests;
