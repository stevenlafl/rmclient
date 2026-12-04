//! Updates, as the app's WinSparkle 0.9.1 does them (docs/app/main.md open question 1 and
//! section 13, SparkleWindows row): a Sparkle appcast, an automatic check every 3600 s, and Help > Check for
//! updates running win_sparkle_check_update_with_ui_and_install. The rules below are
//! WinSparkle's (vslavik/winsparkle v0.9.1, src/updatechecker.cpp and src/appcast.cpp), written
//! here from reading it. The app's feed is reMarkable's
//! (`https://get-updates.cloud.remarkable.engineering/sparkle/<channel>/reMarkableWindows/appcast.xml`);
//! rmclient's is the appcast our release workflow publishes (Steven, 2026-12-02).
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
/// over an enclosure with no sparkle:os; ours are "linux-<arch>" and "linux".
const OS_GENERIC: &str = "linux";
fn os_arch() -> String {
    format!("linux-{}", std::env::consts::ARCH)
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
/// LastCheckTime and SkipThisVersion. Ours is $XDG_CONFIG_HOME/rmclient/updates.json.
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

/// Where downloads go: $XDG_CACHE_HOME/rmclient/updates (WinSparkle uses a temp folder).
pub fn download_dir() -> Result<PathBuf> {
    let base = std::env::var_os("RMCLIENT_CACHE_HOME")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("no HOME or XDG_CACHE_HOME")?;
    Ok(base.join("rmclient").join("updates"))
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
        assert_eq!(items.iter().map(|i| (i.title.as_str(), i.version.as_str(), i.download_url.as_str())).collect::<Vec<_>>(), [
            ("Two", "0.2.0", "https://x/arch.tar"),
            ("Legacy", "0.1.1", "https://x/old.tar")
        ]);
        assert_eq!((items[0].length, items[0].description.as_str()), (Some(7), "notes"));
    }

    #[test]
    fn next_check_waits_out_the_interval() {
        let s = State { last_check_time: Some(1000), skip_this_version: None };
        assert_eq!(until_next_check(&s, 1000), CHECK_INTERVAL);
        assert_eq!(until_next_check(&s, 1000 + 3600), Duration::ZERO);
        assert_eq!(until_next_check(&State::default(), 1_700_000_000), Duration::ZERO, "never checked: due now");
    }
}
