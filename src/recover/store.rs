//! rm_recover's artifacts folder, bucket downloads and uuu scripts (docs/app/recovery-flash.md
//! section 7, docs/app/recovery.md, Downloads).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::{DownloadError, Error};
use super::trace::{self, DOWNLOAD, Level, PUBLIC_ACCESS, Tracer};
use super::usb;

/// The public bucket. RM_RECOVER_BUCKET replaces it, for tests against a local server.
pub fn bucket() -> String {
    std::env::var("RM_RECOVER_BUCKET").unwrap_or_else(|_| "https://device-recovery.cloud.remarkable.com".into())
}

/// The release of rm_recover.exe whose behaviour this copies, with a prerelease tag naming
/// rmclient, as reMarkable's own builds carry one (`1.14.1-runneradmin`).
pub const VERSION: &str = "1.14.1-rmclient";

/// FUN_14015e110: `<temp dir>/reMarkable/data`, else `<current dir>/data`, whichever can be
/// created first. std::env::temp_dir is $TMPDIR, else /tmp.
pub fn artifacts_dir() -> Result<PathBuf> {
    let mut c = vec![std::env::temp_dir().join("reMarkable").join("data")];
    if let Ok(d) = std::env::current_dir() {
        c.push(d.join("data"));
    }
    c.into_iter().find(|p| std::fs::create_dir_all(p).is_ok()).context("No writable paths to store artifacts in")
}

/// The artifacts folder as the exe's callers take it: a failure is Download(Destination) with
/// FUN_14015e110's message, whether through FUN_140349e30 (the scripts step at 0x1402f722a,
/// each download) or directly (artifacts, FUN_14015e900 and FUN_14015ee40, wrapped as Download
/// at 0x14030689e).
pub fn destination() -> Result<PathBuf, Error> {
    artifacts_dir().map_err(|e| Error::Download(DownloadError::Destination(e.to_string())))
}

/// The `Artifacts dir:` listing (FUN_14015e900): `{kind} {name} {size}` per entry, kind D, L
/// (symlink) or F, stable-sorted by size ascending, then `SUM:`; sizes in the `size` 0.5.0
/// crate's default Display, as the exe links it (docs/traces/recovery-usb.md row 4).
pub fn listing(dir: &Path) -> String {
    let mut s = format!("Artifacts dir: {}\n", dir.display());
    let mut rows: Vec<(&str, String, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = std::fs::symlink_metadata(e.path()).ok()?;
            let kind = if m.is_dir() { "D" } else if m.file_type().is_symlink() { "L" } else { "F" };
            // nFileSizeHigh:Low, which Windows reports as 0 for a directory.
            let len = if m.is_dir() { 0 } else { m.len() };
            Some((kind, e.file_name().to_string_lossy().into_owned(), len))
        })
        .collect();
    rows.sort_by_key(|r| r.2);
    let total: u64 = rows.iter().map(|r| r.2).sum();
    for (kind, name, len) in rows {
        s.push_str(&format!("{kind} {name} {}\n", size::Size::from_bytes(len)));
    }
    s.push_str(&format!("SUM: {}\n", size::Size::from_bytes(total)));
    s
}

/// `artifacts --clear`: delete everything in the artifacts folder, keeping the folder; returns
/// how many top-level entries went (the exe's `Removed {} things.`, seen under Wine:
/// docs/traces/captures/rm_recover-artifacts-clear.txt).
pub fn clear(dir: &Path) -> std::io::Result<usize> {
    let mut n = 0;
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() { std::fs::remove_dir_all(&p)? } else { std::fs::remove_file(&p)? }
        n += 1;
    }
    Ok(n)
}

/// `rm_recover/{} ({})` (pieces 0x1406b78c0, filled at 0x1402f907a from the callers' &version
/// and &display name). The exe's only host config is `Windows x86_64` (0x14062260d), so it sends
/// this on every bucket request; rmclient sends the same bytes, as the wire stays exact.
pub fn user_agent() -> &'static str {
    "rm_recover/1.14.1-runneradmin (Windows x86_64)"
}

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder().user_agent(user_agent()).build()
}

/// FUN_1402fe110: GET of a small text object, trimmed (`host/release-latest`,
/// `device/release-latest`). A client that does not build is Reqwest (0x1402fe2e7); a failed
/// request or body read is Anyhow holding the error's Display (0x140263390, at 0x1402fe72c and
/// 0x1402ff1b9). The status is not checked.
pub async fn text(path: &str) -> Result<String, DownloadError> {
    let any = |e: reqwest::Error| DownloadError::Anyhow(e.to_string());
    let r = client().map_err(DownloadError::Reqwest)?.get(format!("{}/{path}", bucket())).send().await.map_err(any)?;
    Ok(r.text().await.map_err(any)?.trim().to_string())
}

/// FUN_1402f8f50: GET an object into the artifacts folder, named as the object. Nothing is
/// reused: the GET comes first and the target is created (truncated) after it, every run
/// (docs/traces/recovery-runtime.md Q5). The status is not checked, so an error page is saved
/// like any object. Progress goes to stdout at most every 100 ms, then the `Downloaded:` line.
/// Each failure builds the variant the exe does (docs/app/recovery-flash.md section 5).
pub async fn download(tracer: &Tracer, path: &str) -> Result<PathBuf, DownloadError> {
    // 0x1402f913a.
    let c = client().map_err(DownloadError::Reqwest)?;
    // 0x1402f9709: the error's Debug (0x140263260) as text.
    let r = c.get(format!("{}/{path}", bucket())).send().await.map_err(|e| DownloadError::Anyhow(format!("{e:?}")))?;
    // public_access.rs:248 and 239.
    tracer.event(Level::Debug, PUBLIC_ACCESS, &format!("Download object response: {r:?}"), &[]);
    // Path::file_name (FUN_140433830), None is Other (0x1402f99d8).
    let name = Path::new(path).file_name().ok_or(DownloadError::Other)?.to_os_string();
    // FUN_140349e30 with no folder given: FUN_14015e110's, else Destination.
    let dir = artifacts_dir().map_err(|e| DownloadError::Destination(e.to_string()))?;
    let target = dir.join(&name);
    // The body's exact size hint, else Other (0x1402fa490).
    let total = r.content_length().ok_or(DownloadError::Other)?;
    let name = name.to_string_lossy();
    tracer.event(Level::Debug, PUBLIC_ACCESS, &format!("Need to download {}: {name}", size::Size::from_bytes(total)), &[]);
    let mut r = r;
    // From here the exe's progress task runs (spawned at 0x1402f9d24, its clock started by
    // FUN_140169b90). Every way out drops the watch sender (0x1402fbed3 on success, 0x1402fafef
    // on failure), and the task's changed() then fails, which is what prints the final line
    // (0x140168e68 to 0x140169452), so a failed create, chunk or write prints it too. Its size is
    // the total the task was built with (task+0x68), not the bytes received.
    let start = std::time::Instant::now();
    let mut got = 0u64;
    let res = body(&mut r, &target, total, &mut got).await;
    let last = format!(
        "{}Downloaded: {} to {} in {:.1} seconds\n",
        progress_clear(),
        size::Size::from_bytes(total),
        target.display(),
        start.elapsed().as_secs_f64()
    );
    match res {
        Ok(()) => trace::print(&last),
        // On failure the exe drops the task's JoinHandle and returns, and the detached task
        // prints after main's ERROR event: six runs out of six under Wine against a body cut
        // short (docs/app/recovery-flash.md section 7). print_pending puts it there.
        Err(e) => {
            *PENDING.lock().unwrap() = Some(last);
            return Err(e);
        }
    }
    Ok(target)
}

/// A failed download's final progress line, held until the caller has logged its ERROR event.
static PENDING: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Prints a failed download's final line, if one is waiting (after recovery.rs:473/539 or
/// 493/559, or after `bmap-download`, as the exe's detached progress task lands).
pub fn print_pending() {
    if let Some(l) = PENDING.lock().unwrap().take() {
        trace::print(&l);
    }
}

/// The target file and the body loop, with the ticks. Create and write failures are Io
/// (0x1402fa488, 0x1402fb28e, 0x1402fbcaf), a failed chunk Stream with its error dropped
/// (0x1402fb57a).
async fn body(r: &mut reqwest::Response, target: &Path, total: u64, got: &mut u64) -> Result<(), DownloadError> {
    let mut f = tokio::fs::File::create(target).await.map_err(DownloadError::Io)?;
    // The last print starts unset (nanos 1e9 at +0x58, FUN_140169b90), so the first chunk prints
    // at once; after that a tick needs more than 100 ms (0x140168fb7, `jbe` skips at exactly 100).
    let mut last: Option<std::time::Instant> = None;
    let mut avg = RunningAverage::new();
    while let Some(chunk) = r.chunk().await.map_err(|_| DownloadError::Stream)? {
        f.write_all(&chunk).await.map_err(DownloadError::Io)?;
        // The watch value grows only once the whole chunk is written (send_modify at
        // 0x1402fb2ad, after the write loop at 0x1402fb1c0), so a failed write is not counted.
        *got += chunk.len() as u64;
        let now = std::time::Instant::now();
        avg.insert(now, chunk.len() as u64);
        if last.is_none_or(|l| now.duration_since(l) > std::time::Duration::from_millis(100)) {
            last = Some(now);
            trace::print(&progress_line(*got, total.max(*got), avg.rate(now)));
        }
    }
    f.flush().await.map_err(DownloadError::Io)
}

/// One progress tick: the clearing, then `\rDownloaded <done> / <total> [<rate>/s]`, no newline.
fn progress_line(done: u64, total: u64, rate: u64) -> String {
    format!(
        "{}\rDownloaded {} / {} [{}/s]",
        progress_clear(),
        size::Size::from_bytes(done),
        size::Size::from_bytes(total),
        size::Size::from_bytes(rate)
    )
}

/// The download rate: bytes in a 3 s window of 16 buckets, divided by the window's width, as
/// the running-average 0.1.0 crate the exe links computes it (its measurement is the window's
/// sum over its duration). The window is RunningAverage::new(Duration::from_secs(3)): the
/// constructor FUN_140169b90 allocates 16 zeroed f64 buckets and takes the seconds from its third
/// argument, 3 at 0x14015f328 (docs/traces/recovery-runtime.md Q5).
struct RunningAverage {
    buckets: std::collections::VecDeque<u64>,
    /// When the front bucket opened; unset until the first insert, as in the crate.
    front: Option<std::time::Instant>,
}

impl RunningAverage {
    const WIDTH: std::time::Duration = std::time::Duration::from_secs(3);
    const BUCKETS: u32 = 16;

    fn new() -> Self {
        RunningAverage { buckets: std::iter::repeat_n(0, Self::BUCKETS as usize).collect(), front: None }
    }

    /// Moves the window to `now`: each whole bucket width since the front bucket opened starts a
    /// new empty bucket and drops the oldest.
    fn shift(&mut self, now: std::time::Instant) {
        let slot = Self::WIDTH / Self::BUCKETS;
        let mut left = Self::BUCKETS;
        let front = self.front.get_or_insert(now);
        while now.duration_since(*front) >= slot {
            if left == 0 {
                *front = now;
                break;
            }
            self.buckets.pop_back();
            self.buckets.push_front(0);
            *front += slot;
            left -= 1;
        }
    }

    fn insert(&mut self, now: std::time::Instant, n: u64) {
        self.shift(now);
        self.buckets[0] += n;
    }

    fn rate(&mut self, now: std::time::Instant) -> u64 {
        self.shift(now);
        (self.buckets.iter().sum::<u64>() as f64 / Self::WIDTH.as_secs_f64()) as u64
    }
}

/// The progress line's clearing (FUN_140168d00): `ESC[2K` when stdout is a terminal, then "\r"
/// right-aligned in 120 columns.
fn progress_clear() -> String {
    use std::io::IsTerminal;
    format!("{}{:>120}", if std::io::stdout().is_terminal() { "\x1b[2K" } else { "" }, "\r")
}

/// rm_recover's host config (`Loaded config for: Windows`; docs/app/recovery.md): the OS name
/// it logs, the target triple and the uuu file name in the bucket's uuu path. The exe has only
/// Windows' (`Windows`, `x86_64-pc-windows-msvc`, `uuu.exe`). Linux and macOS are ours: the
/// bucket holds `host/1.14.1/<arch>-unknown-linux-gnu-public/bin/uuu` and
/// `host/1.14.1/<arch>-apple-darwin-public/bin/uuu` (HEAD 200, 2026-12-05), so those are the
/// triples; the names `Linux` and `macOS` are inferred (no build of the tool for either was
/// read). Windows on ARM keeps the exe's x86_64 config: the bucket has no
/// aarch64-pc-windows-msvc uuu (HEAD 404, 2026-12-05), and Windows 11 on ARM runs the x64
/// uuu.exe under emulation (inferred; not run).
pub struct Host {
    pub name: &'static str,
    pub triple: String,
    pub uuu: &'static str,
}

pub fn host() -> Host {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "windows" => Host { name: "Windows", triple: "x86_64-pc-windows-msvc".into(), uuu: "uuu.exe" },
        "macos" => Host { name: "macOS", triple: format!("{arch}-apple-darwin"), uuu: "uuu" },
        _ => Host { name: "Linux", triple: format!("{arch}-unknown-linux-gnu"), uuu: "uuu" },
    }
}

/// uuu: `--uuu` when that path exists, else `host/<major.minor.patch of VERSION>/<triple>-
/// public/bin/<uuu>` (host) into the artifacts folder: the exe fetches its own version's uuu, with no
/// release-latest lookup (docs/traces/recovery-usb.md row 4; the 1.14.1 objects exist for
/// every host config).
/// A `--uuu` that does not exist falls back to the download (recovery-runtime.md Q5): the exe
/// probes it with std::fs::metadata (FUN_1404360f0) and drops the error, so any path whose
/// metadata reads, a directory included, counts.
pub async fn uuu(tracer: &Tracer, over: Option<&str>) -> Result<PathBuf, Error> {
    if let Some(p) = over.filter(|p| std::fs::metadata(p).is_ok()) {
        tracer.event(Level::Debug, trace::RECOVERY, &format!("Will use uuu from override: {p}"), &[]);
        return Ok(PathBuf::from(p));
    }
    let core = VERSION.split_once('-').map_or(VERSION, |(c, _)| c);
    let pre = VERSION.split_once('-').map(|(_, p)| format!(", pre: Prerelease(\"{p}\")")).unwrap_or_default();
    let [a, b, c]: [&str; 3] = core.split('.').collect::<Vec<_>>().try_into().expect("VERSION is major.minor.patch");
    // public_access.rs:58, the semver Version's Debug.
    tracer.event(Level::Debug, PUBLIC_ACCESS, &format!("version: Version {{ major: {a}, minor: {b}, patch: {c}{pre} }}"), &[]);
    let host = host();
    let path = format!("host/{a}.{b}.{c}/{}-public/bin/{}", host.triple, host.uuu);
    tracer.event(
        Level::Debug,
        PUBLIC_ACCESS,
        &format!("uuu to be downloaded from site: <{}> path: <{path}>", bucket()),
        &[],
    );
    let p = download(tracer, &path).await.map_err(Error::Download)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).map_err(Error::Io)?;
    }
    Ok(p)
}

/// The five scripts rm_recover.exe embeds (rust-embed table 0x140621740), by the names its steps
/// use. These are rmclient's own (src/recover/uuu, NOTICE), written to issue the same uuu
/// commands with the same positional arguments as reMarkable's; tests/uuu_scripts.rs checks
/// that against rm_recover.exe when it is extracted.
pub const SCRIPTS: [(&str, &str); 5] = [
    ("flash-all-sdps.uuu", include_str!("uuu/flash-all-sdps.uuu")),
    ("flash-all.uuu", include_str!("uuu/flash-all.uuu")),
    ("flash-imxbootx-fb.uuu", include_str!("uuu/flash-imxbootx-fb.uuu")),
    ("flash-rm2.uuu", include_str!("uuu/flash-rm2.uuu")),
    ("flash-rootfs.uuu", include_str!("uuu/flash-rootfs.uuu")),
];

/// FUN_1402f7190: each script into `<artifacts>/uuu-scripts`, skipped only when the file there
/// has the embedded script's SHA-256 (FUN_14015da60); a missing or changed file is rewritten
/// (download.rs:164, 170, 172: the hash as a `[u8; 32]` Debug list, paths Debug-quoted). The
/// logged hash is the SHA-256 of our script, where the exe logs its own.
pub fn install_scripts(tracer: &Tracer, dir: &Path) -> PathBuf {
    let target = dir.join("uuu-scripts");
    // The exe unwraps both the folder and each write (download.rs:157:52 and 179:14, panic
    // locations 0x1406b80a0 and 0x1406b81b8): a failure panics, exit 101.
    std::fs::create_dir_all(&target).unwrap();
    for (name, text) in SCRIPTS {
        let sum: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        tracer.event(Level::Debug, DOWNLOAD, &format!("Filename: {name} hash: {sum:?} target folder: {target:?}"), &[]);
        let t = target.join(name);
        if std::fs::read(&t).is_ok_and(|b| <[u8; 32]>::from(Sha256::digest(&b)) == sum) {
            tracer.event(Level::Debug, DOWNLOAD, &format!("target {t:?} exist, skipping extraction"), &[]);
            continue;
        }
        tracer.event(Level::Debug, DOWNLOAD, &format!("target {t:?} missing - here should we extract the uuu script file <{name}>..."), &[]);
        std::fs::write(&t, text).unwrap();
    }
    target
}

/// The image kind's files (FUN_1402f54f0): restore takes the root filesystem image, reset the
/// whole-disk image and its block map; both the -imx-boot bootloader.
pub fn image_files(reset: bool) -> &'static [&'static str] {
    if reset { &[".wic.zst", ".wic.bmap", "-imx-boot"] } else { &[".ext4.verity.gz", "-imx-boot"] }
}

pub fn image_path(version: &str, product: &str, suffix: &str) -> String {
    let n = format!("remarkable-production-image-{version}-{product}-public");
    format!("device/{version}/public/{product}/{n}/{n}{suffix}")
}

/// FUN_1402f54f0: the device check (docs/traces/recovery-runtime.md Q2), then the version
/// (`device/release-latest`), then the product's files. Returns the device, the image and the
/// imx-boot file. The exe takes the version from an Option first (future+0x618), but that is a
/// Restore/Reset field the subcommand parser always fills with None (FUN_140150870), with no
/// flag behind it, so the GET always happens.
pub async fn images(tracer: &Tracer, reset: bool, usbpath: Option<&str>) -> Result<(usb::Device, PathBuf, PathBuf), Error> {
    let dev = usb::recovery_device(tracer, usbpath)?;
    let product = dev.family.and_then(usb::product).ok_or(Error::NoDeviceInRecovery)?;
    // A failed GET is Download carrying FUN_1402fe110's variant (0x1402f618e).
    let version = text("device/release-latest").await.map_err(Error::Download)?;
    let mut got = Vec::new();
    for suffix in image_files(reset) {
        let p = download(tracer, &image_path(&version, product, suffix)).await;
        if *suffix == ".wic.bmap" {
            // 0x1402f6585 to 0x1402f6654: the exe prints the download's own Result with Debug
            // (0x14030add0: `Ok(<path Debug>)` or `Err(<variant>)`) and drops it either way, so
            // a failed block map is not an error and reset goes on to -imx-boot; uuu finds the
            // file by the image's name (-bmap, docs/app/recovery-flash.md section 7). The final line of a failed one lands after this print,
            // as it lands after the ERROR event elsewhere.
            trace::print(&format!("bmap-download, {p:?}\n"));
            print_pending();
            continue;
        }
        got.push(p.map_err(Error::Download)?);
    }
    let imx = got.pop().expect("-imx-boot is last");
    Ok((dev, got.swap_remove(0), imx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_tick_matches_the_capture() {
        // docs/traces/captures/rm_recover-vv-json-uuu-missing-restore-nodevice.txt, piped (no
        // ESC[2K): 119 spaces, \r, then the tick.
        let t0 = std::time::Instant::now();
        let mut a = RunningAverage::new();
        a.insert(t0, 16384);
        let rate = a.rate(t0 + std::time::Duration::from_millis(100));
        assert_eq!(progress_line(16384, 1347072, rate), format!("{}\r\rDownloaded 16.0 KiB / 1.28 MiB [5.33 KiB/s]", " ".repeat(119)));
        assert_eq!(a.rate(t0 + std::time::Duration::from_secs(4)), 0, "out of the window");
    }

    #[test]
    fn object_paths_match_the_bucket() {
        assert_eq!(
            image_path("3.28.0.172", "chiappa", "-imx-boot"),
            "device/3.28.0.172/public/chiappa/remarkable-production-image-3.28.0.172-chiappa-public/remarkable-production-image-3.28.0.172-chiappa-public-imx-boot"
        );
        assert_eq!(image_files(true), [".wic.zst", ".wic.bmap", "-imx-boot"]);
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    #[test]
    fn listing_and_script_check_follow_the_exe() {
        let dir = std::env::temp_dir().join(format!("rmclient-artifacts-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("uuu-scripts")).unwrap();
        std::fs::write(dir.join("big"), vec![0u8; 2150000]).unwrap();
        std::fs::write(dir.join("small"), b"abc").unwrap();
        let l = listing(&dir);
        eprintln!("{l}");
        let lines: Vec<&str> = l.lines().collect();
        assert_eq!(lines[1], "D uuu-scripts 0 bytes");
        assert_eq!(lines[2], "F small 3 bytes");
        assert_eq!(lines[3], "F big 2.05 MiB");
        assert_eq!(lines[4], "SUM: 2.05 MiB");

        let t = Tracer::new(false, 0);
        let s = install_scripts(&t, &dir);
        let p = s.join(SCRIPTS[0].0);
        std::fs::write(&p, b"changed").unwrap();
        install_scripts(&t, &dir);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), SCRIPTS[0].1, "a changed script is rewritten");
        std::fs::remove_dir_all(&dir).ok();
    }
}
