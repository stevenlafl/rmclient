//! Updates, as the app's WinSparkle 0.9.1 does them (docs/app/main.md open question 1 and
//! section 13, SparkleWindows row): a Sparkle appcast, an automatic check every 3600 s, and Help > Check for
//! updates running win_sparkle_check_update_with_ui_and_install. The rules below are
//! WinSparkle's (vslavik/winsparkle v0.9.1, src/updatechecker.cpp and src/appcast.cpp), written
//! here from reading it. The app's feed is reMarkable's
//! (`https://get-updates.cloud.remarkable.engineering/sparkle/<channel>/reMarkableWindows/appcast.xml`);
//! rmclient's is the appcast our release workflow publishes (my decision, 2026-12-02).
//!
//! The feed URL comes from RMCLIENT_UPDATE_FEED, at run time (tests) or at build time (the
//! release workflow sets it). A build without one has no updater: Check for updates shows and
//! does nothing, which is the app's branch for canUpdateThroughSparkle() false.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// win_sparkle_set_update_check_interval(0xe10) in SparkleWindows' init (FUN_14004fbe0).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(3600);

/// Our build version, compared with each item's sparkle:version (the app passes its build
/// number "1804.0" to win_sparkle_set_app_build_version).
pub const BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The enclosure markers for this machine: WinSparkle takes "windows-<arch>" over "windows"
/// over an enclosure with no sparkle:os. Ours are Rust's OS and architecture names, the same
/// scheme on every OS: "<os>-x86_64" or "<os>-aarch64", then "<os>" for linux, windows and
/// macos (scripts/appcast.sh writes them).
const OS_GENERIC: &str = std::env::consts::OS;
fn os_arch() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

pub fn feed_url() -> Option<String> {
    std::env::var("RMCLIENT_UPDATE_FEED").ok().or_else(|| option_env!("RMCLIENT_UPDATE_FEED").map(str::to_owned)).filter(|u| !u.is_empty())
}

/// One appcast `<item>` that applies to this machine.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub title: String,
    pub version: String,
    pub short_version: String,
    pub description: String,
    pub release_notes_url: String,
    pub web_url: String,
    pub download_url: String,
    pub length: Option<u64>,
}

impl Item {
    /// The version shown to people: shortVersionString, else version.
    pub fn shown_version(&self) -> &str {
        if self.short_version.is_empty() { &self.version } else { &self.short_version }
    }
}

const SPARKLE_NS: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";

/// Appcast::Load: every `<item>` with a version and a download (or a web link) whose
/// enclosures include one for this machine, in feed order.
pub fn parse_appcast(xml: &str) -> Result<Vec<Item>> {
    let doc = roxmltree::Document::parse(xml).context("appcast is not XML")?;
    let sp = |n: roxmltree::Node, name: &str| n.attribute((SPARKLE_NS, name)).map(str::to_owned);
    let text = |n: roxmltree::Node, ns: Option<&str>, name: &str| {
        n.children()
            .find(|c| c.is_element() && c.tag_name().name() == name && c.tag_name().namespace() == ns)
            .map(|c| c.text().unwrap_or("").trim().to_owned())
    };
    let mut items = Vec::new();
    for it in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "item") {
        let mut item = Item {
            title: text(it, None, "title").unwrap_or_default(),
            version: text(it, Some(SPARKLE_NS), "version").unwrap_or_default(),
            short_version: text(it, Some(SPARKLE_NS), "shortVersionString").unwrap_or_default(),
            description: text(it, None, "description").unwrap_or_default(),
            release_notes_url: text(it, Some(SPARKLE_NS), "releaseNotesLink").unwrap_or_default(),
            web_url: text(it, None, "link").unwrap_or_default(),
            download_url: String::new(),
            length: None,
        };
        let enclosures: Vec<_> = it.children().filter(|c| c.is_element() && c.tag_name().name() == "enclosure").collect();
        if !enclosures.is_empty() {
            let os = |e: &roxmltree::Node| sp(*e, "os").unwrap_or_default();
            let compatible: Vec<_> = enclosures.iter().filter(|e| matches!(os(e).as_str(), "") || os(e) == OS_GENERIC || os(e) == os_arch()).collect();
            let best = compatible
                .iter()
                .find(|e| os(e) == os_arch())
                .or_else(|| compatible.iter().find(|e| os(e) == OS_GENERIC))
                .or_else(|| compatible.first());
            let Some(e) = best.filter(|e| e.attribute("url").is_some_and(|u| !u.is_empty())) else { continue };
            item.download_url = e.attribute("url").unwrap().to_owned();
            item.length = e.attribute("length").and_then(|l| l.parse().ok());
            // Legacy syntax: the version on the enclosure.
            if item.version.is_empty() {
                item.version = sp(**e, "version").unwrap_or_default();
            }
            if item.short_version.is_empty() {
                item.short_version = sp(**e, "shortVersionString").unwrap_or_default();
            }
        }
        if !item.version.is_empty() && (!item.download_url.is_empty() || !item.web_url.is_empty()) {
            items.push(item);
        }
    }
    Ok(items)
}

#[derive(Clone, Copy, PartialEq)]
enum CharType {
    Period,
    Number,
    String,
}

fn classify(c: char) -> CharType {
    match c {
        '.' => CharType::Period,
        '0'..='9' => CharType::Number,
        _ => CharType::String,
    }
}

/// Runs of digits, runs of other characters, and each period on its own.
fn split_version(v: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut prev = None;
    for c in v.chars() {
        let t = classify(c);
        match parts.last_mut() {
            Some(last) if prev == Some(t) && t != CharType::Period => last.push(c),
            _ => parts.push(c.to_string()),
        }
        prev = Some(t);
    }
    parts
}

/// UpdateChecker::CompareVersions: 1.2.0 > 1.2rc1, 1.5 > 1.5b3, 1.5.1 > 1.5.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (pa, pb) = (split_version(a), split_version(b));
    let first = |s: &str| classify(s.chars().next().unwrap());
    let num = |s: &str| s.parse::<i64>().unwrap_or(0);
    for (x, y) in pa.iter().zip(&pb) {
        let (tx, ty) = (first(x), first(y));
        if tx == ty {
            let o = match tx {
                CharType::String => x.cmp(y),
                CharType::Number => num(x).cmp(&num(y)),
                CharType::Period => Ordering::Equal,
            };
            if o != Ordering::Equal {
                return o;
            }
        } else if tx != CharType::String && ty == CharType::String {
            return Ordering::Greater;
        } else if tx == CharType::String && ty != CharType::String {
            return Ordering::Less;
        } else {
            return if tx == CharType::Number { Ordering::Greater } else { Ordering::Less };
        }
    }
    let n = pa.len().min(pb.len());
    let (longer_is_a, missing) = match pa.len().cmp(&pb.len()) {
        Ordering::Equal => return Ordering::Equal,
        Ordering::Greater => (true, first(&pa[n])),
        Ordering::Less => (false, first(&pb[n])),
    };
    // A trailing string part makes the longer one older (1.5b3 < 1.5); anything else newer.
    let longer = if missing == CharType::String { Ordering::Less } else { Ordering::Greater };
    if longer_is_a { longer } else { longer.reverse() }
}

/// What WinSparkle keeps in its registry key (HKCU\Software\remarkable\reMarkable\WinSparkle):
/// LastCheckTime and SkipThisVersion. Ours is `<config base>/rmclient/updates.json`
/// (store::config_base).
#[derive(Default, Serialize, Deserialize, Debug, PartialEq)]
pub struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_this_version: Option<String>,
}

fn state_path() -> Result<PathBuf> {
    Ok(crate::store::config_base()?.join("rmclient").join("updates.json"))
}

pub fn load_state() -> State {
    state_path().ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_state(s: &State) -> Result<()> {
    let p = state_path()?;
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// PeriodicUpdateChecker::Run: how long until the next automatic check.
pub fn until_next_check(s: &State, now: i64) -> Duration {
    let next = s.last_check_time.unwrap_or(0) + CHECK_INTERVAL.as_secs() as i64;
    Duration::from_secs(next.saturating_sub(now).max(0) as u64)
}

#[derive(Debug, PartialEq)]
pub enum Found {
    UpToDate,
    Available(Item),
}

/// Which checker runs: the hourly one honours "Skip this version"; the menu's
/// (ManualUpdateChecker) shows a skipped version anyway.
#[derive(Clone, Copy, PartialEq)]
pub enum Checker {
    Periodic,
    Manual,
}

pub fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent(format!("rmclient/{BUILD_VERSION}")).build()?)
}

/// UpdateChecker::PerformUpdateCheck.
pub async fn check(http: &reqwest::Client, feed: &str, checker: Checker) -> Result<Found> {
    if !feed.starts_with("https://") {
        log::warn!("*** USING INSECURE URL: appcast feed from {feed} ***");
    }
    let r = http.get(feed).send().await?.error_for_status()?;
    let mut items = parse_appcast(&r.text().await?)?;
    if items.is_empty() {
        return Ok(Found::UpToDate);
    }
    items.sort_by(|a, b| compare_versions(&b.version, &a.version));
    let newest = items.swap_remove(0);
    let mut st = load_state();
    st.last_check_time = Some(now());
    save_state(&st)?;
    if compare_versions(BUILD_VERSION, &newest.version) != Ordering::Less {
        return Ok(Found::UpToDate);
    }
    if checker == Checker::Periodic && st.skip_this_version.as_deref() == Some(newest.version.as_str()) {
        return Ok(Found::UpToDate);
    }
    Ok(Found::Available(newest))
}

/// "Skip this version": SkipThisVersion = the item's version.
pub fn skip(item: &Item) -> Result<()> {
    let mut st = load_state();
    st.skip_this_version = Some(item.version.clone());
    save_state(&st)
}

/// Where downloads go: `<cache base>/rmclient/updates` (store::cache_base; ~/.cache on Linux).
/// WinSparkle uses a temp folder.
pub fn download_dir() -> Result<PathBuf> {
    Ok(crate::store::cache_base()?.join("rmclient").join("updates"))
}

/// UpdateDownloader: fetch the enclosure into `dir`, reporting (received, total) as it goes.
/// The app sets no signing key (it imports no win_sparkle_set_*_pub_pem), so WinSparkle checks
/// nothing beyond the transfer; rmclient also checks the enclosure's length when given.
pub async fn download(http: &reqwest::Client, item: &Item, dir: &Path, mut progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf> {
    use tokio::io::AsyncWriteExt;
    if !item.download_url.starts_with("https://") {
        log::warn!("*** USING INSECURE URL: update file from {} ***", item.download_url);
    }
    let mut r = http.get(&item.download_url).send().await?.error_for_status()?;
    let total = r.content_length().or(item.length);
    let name = url::Url::parse(&item.download_url)?
        .path_segments()
        .and_then(|mut s| s.next_back().map(str::to_owned))
        .filter(|n| !n.is_empty() && !n.starts_with('.'))
        .context("update URL has no file name")?;
    tokio::fs::create_dir_all(dir).await?;
    let path = dir.join(&name);
    let tmp = dir.join(format!(".{name}.part"));
    let mut f = tokio::fs::File::create(&tmp).await?;
    let mut got = 0u64;
    progress(0, total);
    while let Some(chunk) = r.chunk().await? {
        f.write_all(&chunk).await?;
        got += chunk.len() as u64;
        progress(got, total);
    }
    f.flush().await?;
    drop(f);
    if let Some(len) = item.length
        && len != got
    {
        tokio::fs::remove_file(&tmp).await.ok();
        bail!("update file is {got} bytes, the appcast says {len}");
    }
    tokio::fs::rename(&tmp, &path).await?;
    Ok(path)
}

/// The folder a package unpacks over, from the running executable `exe`: its own folder on
/// Linux and Windows (the tarball and the zip hold the files with no folder), and on macOS the
/// app bundle that holds it (`<app>.app/Contents/MacOS/rmclient`; the zip holds rmclient.app).
pub fn install_target(exe: &Path, os: &str) -> Result<PathBuf> {
    if os == "macos" {
        let app = exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app") && exe.parent().is_some_and(|m| m.ends_with("Contents/MacOS")));
        return app.map(Path::to_path_buf).with_context(|| format!("{} is not inside an app bundle", exe.display()));
    }
    exe.parent().map(Path::to_path_buf).context("the executable has no folder")
}

/// What our Install update does in place of WinSparkle's ShellExecuteEx of the installer: the
/// downloaded package (`package`, this OS's enclosure) is unpacked beside the running install
/// and replaces it, file by file on Linux and Windows, as a whole app bundle on macOS. The
/// caller then quits and starts the executable again (`exe`'s path, unchanged).
/// - A running executable or a loaded library can be replaced on Linux and macOS by a rename
///   over it. Windows refuses to overwrite or delete them but allows a rename, so each old file
///   is first renamed to `<name>.old`; remove_leftovers deletes those on the next start.
/// - The unpacking happens in `.rmclient-update` beside the target, so every rename stays on
///   one file system and a failed unpack leaves the install untouched.
pub fn install(package: &Path, exe: &Path, os: &str) -> Result<()> {
    let target = install_target(exe, os)?;
    let parent = if os == "macos" { target.parent().context("app bundle has no folder")? } else { &target };
    let stage = parent.join(".rmclient-update");
    if stage.exists() {
        std::fs::remove_dir_all(&stage).with_context(|| format!("removing {}", stage.display()))?;
    }
    std::fs::create_dir_all(&stage)?;
    let r = (|| {
        unpack(package, &stage)?;
        if os == "macos" {
            let app = stage.join("rmclient.app");
            anyhow::ensure!(app.join("Contents/MacOS/rmclient").is_file(), "{} holds no rmclient.app", package.display());
            let old = parent.join(".rmclient-old.app");
            if old.exists() {
                std::fs::remove_dir_all(&old)?;
            }
            std::fs::rename(&target, &old).with_context(|| format!("moving {} aside", target.display()))?;
            if let Err(e) = std::fs::rename(&app, &target) {
                std::fs::rename(&old, &target).ok();
                return Err(e).with_context(|| format!("moving the new app to {}", target.display()));
            }
            std::fs::remove_dir_all(&old).ok();
            return Ok(());
        }
        let exe_name = exe.file_name().context("the executable has no name")?;
        anyhow::ensure!(stage.join(exe_name).is_file(), "{} holds no {}", package.display(), Path::new(exe_name).display());
        for e in std::fs::read_dir(&stage)? {
            let e = e?;
            let dest = target.join(e.file_name());
            if os == "windows" && dest.exists() {
                let mut old = e.file_name();
                old.push(".old");
                let old = target.join(old);
                // Left by an earlier install whose process still runs: then the rename below
                // fails and says so.
                std::fs::remove_file(&old).ok();
                std::fs::rename(&dest, &old).with_context(|| format!("moving {} aside", dest.display()))?;
            }
            std::fs::rename(e.path(), &dest).with_context(|| format!("replacing {}", dest.display()))?;
        }
        Ok(())
    })();
    std::fs::remove_dir_all(&stage).ok();
    r
}

/// The `.old` files a Windows install renamed aside (install), deleted once their process is
/// gone. Nothing to do on Linux and macOS.
pub fn remove_leftovers(exe: &Path, os: &str) {
    if os != "windows" {
        return;
    }
    let Some(dir) = exe.parent() else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().ends_with(".old") && e.path().is_file() {
            std::fs::remove_file(e.path()).ok();
        }
    }
}

/// A `.tar.gz` (Linux) through the system's tar, or a `.zip` (Windows, macOS) through the zip
/// crate, keeping Unix modes.
fn unpack(package: &Path, into: &Path) -> Result<()> {
    let name = package.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.ends_with(".tar.gz") {
        let st = std::process::Command::new("tar").arg("-xzf").arg(package).arg("-C").arg(into).status().context("running tar")?;
        anyhow::ensure!(st.success(), "tar could not unpack {name}: {st}");
        return Ok(());
    }
    anyhow::ensure!(name.ends_with(".zip"), "{name} is not a package this updater knows");
    let mut z = zip::ZipArchive::new(std::fs::File::open(package)?).with_context(|| format!("reading {name}"))?;
    for i in 0..z.len() {
        let mut f = z.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { bail!("{name} has an entry outside its folder: {}", f.name()) };
        let out = into.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut w = std::fs::File::create(&out)?;
        std::io::copy(&mut f, &mut w)?;
        #[cfg(unix)]
        if let Some(mode) = f.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o7777))?;
        }
    }
    Ok(())
}

/// The executable to start once the app has quit, set by a finished install.
static RELAUNCH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

pub fn request_relaunch(exe: PathBuf) {
    *RELAUNCH.lock().unwrap_or_else(|e| e.into_inner()) = Some(exe);
}

pub fn take_relaunch() -> Option<PathBuf> {
    RELAUNCH.lock().unwrap_or_else(|e| e.into_inner()).take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_winsparkle() {
        use Ordering::*;
        for (a, b, o) in [
            ("1.2.0", "1.2rc1", Greater),
            ("1.5", "1.5b3", Greater),
            ("1.5.1", "1.5", Greater),
            ("0.1.0", "0.1.0", Equal),
            ("0.10.0", "0.9.9", Greater),
            ("1.0a", "1.0b", Less),
            ("1..2", "1.1", Less),
        ] {
            assert_eq!(compare_versions(a, b), o, "{a} vs {b}");
            assert_eq!(compare_versions(b, a), o.reverse(), "{b} vs {a}");
        }
    }

    #[test]
    fn appcast_items_and_enclosures() {
        let arch = os_arch();
        let xml = format!(
            r#"<rss version="2.0" xmlns:sparkle="{SPARKLE_NS}"><channel>
            <item><title>Two</title><sparkle:version>0.2.0</sparkle:version>
              <description>notes</description>
              <enclosure url="https://x/any.tar" sparkle:os="linux" length="5"/>
              <enclosure url="https://x/arch.tar" sparkle:os="{arch}" length="7"/>
              <enclosure url="https://x/win.exe" sparkle:os="windows"/></item>
            <item><title>Win only</title><sparkle:version>9.0</sparkle:version>
              <enclosure url="https://x/win.exe" sparkle:os="windows"/></item>
            <item><title>Legacy</title><enclosure url="https://x/old.tar" sparkle:version="0.1.1"/></item>
            <item><title>No version</title><enclosure url="https://x/n.tar"/></item>
            </channel></rss>"#
        );
        let items = parse_appcast(&xml).unwrap();
        // "Win only" has an enclosure only Windows takes.
        let win_only = cfg!(windows).then_some(("Win only", "9.0", "https://x/win.exe"));
        assert_eq!(items.iter().map(|i| (i.title.as_str(), i.version.as_str(), i.download_url.as_str())).collect::<Vec<_>>(), [
            Some(("Two", "0.2.0", "https://x/arch.tar")),
            win_only,
            Some(("Legacy", "0.1.1", "https://x/old.tar")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>());
        assert_eq!((items[0].length, items[0].description.as_str()), (Some(7), "notes"));
    }

    /// The release appcast (scripts/appcast.sh): one item per package, and each OS takes its
    /// own.
    #[test]
    fn each_os_takes_its_own_package() {
        let item = |os: &str, file: &str| {
            format!(r#"<item><title>rmclient 0.2.0</title><sparkle:version>0.2.0</sparkle:version><enclosure url="https://x/v0.2.0/{file}" sparkle:os="{os}" length="1" type="application/zip"/></item>"#)
        };
        let items: String = [
            ("linux-x86_64", "rmclient-0.2.0-linux-x64.tar.gz"),
            ("linux-aarch64", "rmclient-0.2.0-linux-arm64.tar.gz"),
            ("windows-x86_64", "rmclient-0.2.0-windows-x64.zip"),
            ("windows-aarch64", "rmclient-0.2.0-windows-arm64.zip"),
            ("macos-x86_64", "rmclient-0.2.0-macos-x64.zip"),
            ("macos-aarch64", "rmclient-0.2.0-macos-arm64.zip"),
        ]
        .iter()
        .map(|(os, file)| item(os, file))
        .collect();
        let xml = format!(r#"<rss version="2.0" xmlns:sparkle="{SPARKLE_NS}"><channel>{items}</channel></rss>"#);
        let items = parse_appcast(&xml).unwrap();
        let want = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Some("linux-x64.tar.gz"),
            ("windows", "x86_64") => Some("windows-x64.zip"),
            ("macos", "aarch64") => Some("macos-arm64.zip"),
            ("macos", "x86_64") => Some("macos-x64.zip"),
            ("linux", "aarch64") => Some("linux-arm64.tar.gz"),
            ("windows", "aarch64") => Some("windows-arm64.zip"),
            _ => None,
        };
        assert_eq!(items.iter().map(|i| i.download_url.rsplit_once("0.2.0-").unwrap().1).collect::<Vec<_>>(), want.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn next_check_waits_out_the_interval() {
        let s = State { last_check_time: Some(1000), skip_this_version: None };
        assert_eq!(until_next_check(&s, 1000), CHECK_INTERVAL);
        assert_eq!(until_next_check(&s, 1000 + 3600), Duration::ZERO);
        assert_eq!(until_next_check(&State::default(), 1_700_000_000), Duration::ZERO, "never checked: due now");
    }

    fn zip_of(path: &Path, files: &[(&str, &[u8], u32)]) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, body, mode) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default().unix_permissions(*mode)).unwrap();
            std::io::Write::write_all(&mut z, body).unwrap();
        }
        z.finish().unwrap();
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rmclient-update-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn install_targets_per_os() {
        let exe = Path::new("/opt/rm/rmclient");
        assert_eq!(install_target(exe, "linux").unwrap(), Path::new("/opt/rm"));
        assert_eq!(install_target(Path::new("C:/rm/rmclient.exe"), "windows").unwrap(), Path::new("C:/rm"));
        assert_eq!(install_target(Path::new("/Applications/rmclient.app/Contents/MacOS/rmclient"), "macos").unwrap(), Path::new("/Applications/rmclient.app"));
        assert!(install_target(exe, "macos").is_err(), "not in a bundle");
    }

    /// Windows: the running files are renamed aside, the new ones take their names, and the
    /// next start deletes the old ones. Linux renames over them.
    #[test]
    fn a_zip_replaces_the_files_beside_the_executable() {
        for os in ["windows", "linux"] {
            let d = scratch(os);
            let root = d.join("rm");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("rmclient.exe"), "old exe").unwrap();
            std::fs::write(root.join("pdfium.dll"), "old dll").unwrap();
            std::fs::write(root.join("mine.txt"), "kept").unwrap();
            let pkg = d.join("rmclient-0.2.0-windows-x64.zip");
            zip_of(&pkg, &[("rmclient.exe", b"new exe", 0o755), ("pdfium.dll", b"new dll", 0o644), ("rm_recover.exe", b"tool", 0o755)]);
            let exe = root.join("rmclient.exe");
            install(&pkg, &exe, os).unwrap();
            let read = |n: &str| std::fs::read_to_string(root.join(n)).ok();
            assert_eq!((read("rmclient.exe"), read("pdfium.dll"), read("rm_recover.exe"), read("mine.txt")), (Some("new exe".into()), Some("new dll".into()), Some("tool".into()), Some("kept".into())));
            let old = if os == "windows" { (Some("old exe".into()), Some("old dll".into())) } else { (None, None) };
            assert_eq!((read("rmclient.exe.old"), read("pdfium.dll.old")), old, "{os}");
            assert!(!root.join(".rmclient-update").exists());
            remove_leftovers(&exe, os);
            assert_eq!((read("rmclient.exe.old"), read("mine.txt")), (None, Some("kept".into())));
            std::fs::remove_dir_all(&d).ok();
        }
    }

    #[test]
    fn a_package_without_the_executable_changes_nothing() {
        let d = scratch("missing");
        std::fs::write(d.join("rmclient"), "old").unwrap();
        let pkg = d.join("p.zip");
        zip_of(&pkg, &[("other", b"x", 0o644)]);
        assert!(install(&pkg, &d.join("rmclient"), "linux").is_err());
        assert_eq!(std::fs::read_to_string(d.join("rmclient")).unwrap(), "old");
        assert!(!d.join("other").exists() && !d.join(".rmclient-update").exists());
        let evil = d.join("evil.zip");
        zip_of(&evil, &[("../escaped", b"x", 0o644)]);
        assert!(install(&evil, &d.join("rmclient"), "linux").is_err());
        assert!(!d.parent().unwrap().join("escaped").exists());
        std::fs::remove_dir_all(&d).ok();
    }

    /// macOS: the whole bundle is swapped, under the running bundle's own name.
    #[test]
    fn a_zip_replaces_the_app_bundle() {
        let d = scratch("macos");
        let app = d.join("My rmclient.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/rmclient"), "old").unwrap();
        std::fs::write(app.join("Contents/MacOS/stale"), "gone").unwrap();
        let pkg = d.join("rmclient-0.2.0-macos-arm64.zip");
        zip_of(&pkg, &[("rmclient.app/Contents/MacOS/rmclient", b"new", 0o755), ("rmclient.app/Contents/MacOS/libpdfium.dylib", b"lib", 0o644), ("rmclient.app/Contents/Info.plist", b"plist", 0o644)]);
        install(&pkg, &app.join("Contents/MacOS/rmclient"), "macos").unwrap();
        assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/rmclient")).unwrap(), "new");
        assert!(app.join("Contents/MacOS/libpdfium.dylib").is_file() && !app.join("Contents/MacOS/stale").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(app.join("Contents/MacOS/rmclient")).unwrap().permissions().mode() & 0o777, 0o755);
        }
        let names: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "only the app and the package are left: {names:?}");
        std::fs::remove_dir_all(&d).ok();
    }

    /// The Linux tarball, unpacked by the system's tar.
    #[test]
    fn a_tarball_replaces_the_files_beside_the_executable() {
        let d = scratch("tar");
        let (src, root) = (d.join("src"), d.join("rm"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(src.join("rmclient"), "new").unwrap();
        std::fs::write(root.join("rmclient"), "old").unwrap();
        let pkg = d.join("rmclient-0.2.0-linux-x64.tar.gz");
        assert!(std::process::Command::new("tar").arg("-czf").arg(&pkg).arg("-C").arg(&src).arg("rmclient").status().unwrap().success());
        install(&pkg, &root.join("rmclient"), "linux").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("rmclient")).unwrap(), "new");
        std::fs::remove_dir_all(&d).ok();
    }
}
