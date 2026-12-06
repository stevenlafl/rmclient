//! ENHANCEMENT: the installer download behind appres (the app makes no such request). Plain
//! GETs to downloads.remarkable.com with our updater's user agent (update::http,
//! `rmclient/<version>`): the app's own requests to that host are WinSparkle's, whose user agent
//! is not traced, and this download is ours, so it says so.
//!
//! Resumable: the file grows as `<dir>/<name>.part` and a retry asks for the rest with
//! `Range: bytes=<have>-`. A 206 must start where the file ends and give the expected total; a
//! 200 means the server sent it all again, so the file starts over; a 416 or a part longer
//! than the installer starts over too. Transient failures (connection, 5xx, 408, no response
//! or no bytes for Config::stall) retry with
//! doubling backoff; 429 and 503 wait for Retry-After when given. 404 and 410 are Error::Gone,
//! which sends appres to the feed fallback. The finished file must have the expected length,
//! and the pinned sha256 when there is one; a mismatch deletes it and downloads once more.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::AsyncWriteExt;

use super::Source;

#[derive(Debug)]
pub enum Error {
    /// The URL answered 404 or 410.
    Gone(String),
    Cancelled,
}

impl std::error::Error for Error {}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Gone(u) => write!(f, "{u} is gone"),
            Error::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// Timings and addresses; tests shorten the waits and point everything at a local server.
#[derive(Clone, Debug)]
pub struct Config {
    pub attempts: u32,
    pub first_backoff: Duration,
    pub max_wait: Duration,
    /// The installer tried first (Source::pinned).
    pub pinned: Source,
    pub feed_url: String,
    /// The only prefix an installer URL may have (super::HOST).
    pub host: String,
    /// No response or no bytes for this long counts as a dropped connection (retried).
    pub stall: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            attempts: 6,
            first_backoff: Duration::from_secs(2),
            max_wait: Duration::from_secs(300),
            pinned: Source::pinned(),
            feed_url: super::FALLBACK_FEED.into(),
            host: super::HOST.into(),
            stall: Duration::from_secs(60),
        }
    }
}

/// What one attempt ended with.
enum Attempt {
    Done,
    /// Try again after this long.
    Retry(Duration, anyhow::Error),
}

/// The feed's current build (only after the pinned URL is gone).
pub async fn feed(http: &reqwest::Client, url: &str, host: &str) -> Result<Source> {
    let r = http.get(url).send().await?.error_for_status()?;
    super::parse_feed(&r.text().await?, host)
}

/// Downloads `src` into `dir`, resuming a `.part` already there; returns the finished file.
pub async fn download(http: &reqwest::Client, src: &Source, dir: &Path, cfg: &Config, cancel: &AtomicBool, progress: &(dyn Fn(u64, u64) + Sync)) -> Result<PathBuf> {
    let (name, _) = super::installer_name(&src.url, &cfg.host)?;
    let name = name.as_str();
    tokio::fs::create_dir_all(dir).await?;
    let done = dir.join(name);
    let part = dir.join(format!("{name}.part"));
    // A finished file from a run that stopped before unpacking it.
    if tokio::fs::metadata(&done).await.is_ok_and(|m| m.len() == src.length) {
        if verify(&done, src).await? {
            return Ok(done);
        }
        tokio::fs::remove_file(&done).await.ok();
    }
    let mut rechecked = false;
    loop {
        fetch(http, src, &part, cfg, cancel, progress).await?;
        if verify(&part, src).await? {
            tokio::fs::rename(&part, &done).await?;
            return Ok(done);
        }
        tokio::fs::remove_file(&part).await.ok();
        if rechecked {
            bail!("{} does not have the expected sha256", src.url);
        }
        log::warn!("{} does not have the expected sha256; downloading it again", src.url);
        rechecked = true;
    }
}

async fn verify(p: &Path, src: &Source) -> Result<bool> {
    let len = tokio::fs::metadata(p).await?.len();
    if len != src.length {
        bail!("{} is {len} bytes, expected {}", p.display(), src.length);
    }
    let Some(want) = src.sha256.clone() else { return Ok(true) };
    let p = p.to_owned();
    let got = tokio::task::spawn_blocking(move || super::sha256_file(&p)).await??;
    Ok(got.eq_ignore_ascii_case(&want))
}

async fn fetch(http: &reqwest::Client, src: &Source, part: &Path, cfg: &Config, cancel: &AtomicBool, progress: &(dyn Fn(u64, u64) + Sync)) -> Result<()> {
    let mut backoff = cfg.first_backoff;
    let mut last = None;
    for n in 0..cfg.attempts {
        match attempt(http, src, part, cfg.stall, cancel, progress).await? {
            Attempt::Done => return Ok(()),
            Attempt::Retry(wait, e) => {
                let wait = wait.max(backoff).min(cfg.max_wait);
                log::warn!("downloading {} (try {} of {}): {e:#}; again in {}s", src.url, n + 1, cfg.attempts, wait.as_secs());
                last = Some(e);
                let until = tokio::time::Instant::now() + wait;
                while tokio::time::Instant::now() < until {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(Error::Cancelled.into());
                    }
                    tokio::time::sleep_until(until.min(tokio::time::Instant::now() + Duration::from_millis(200))).await;
                }
                backoff = (backoff * 2).min(cfg.max_wait);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("no attempts")).context(format!("downloading {}", src.url)))
}

fn retry_after(r: &reqwest::Response) -> Duration {
    r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok()).map_or(Duration::ZERO, Duration::from_secs)
}

/// `bytes <start>-<end>/<total>`.
fn content_range(r: &reqwest::Response) -> Option<(u64, u64)> {
    let v = r.headers().get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?;
    let (range, total) = v.strip_prefix("bytes ")?.split_once('/')?;
    Some((range.split_once('-')?.0.parse().ok()?, total.parse().ok()?))
}

/// Awaits `fut`, giving up with None after `stall`, and with Error::Cancelled as soon as
/// Cancel is pressed (checked every 200 ms), so a quiet connection never hangs the job.
async fn within<F: std::future::Future>(fut: F, stall: Duration, cancel: &AtomicBool) -> Result<Option<F::Output>> {
    let until = tokio::time::Instant::now() + stall;
    tokio::pin!(fut);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled.into());
        }
        let now = tokio::time::Instant::now();
        if now >= until {
            return Ok(None);
        }
        if let Ok(v) = tokio::time::timeout((until - now).min(Duration::from_millis(200)), &mut fut).await {
            return Ok(Some(v));
        }
    }
}

async fn attempt(http: &reqwest::Client, src: &Source, part: &Path, stall: Duration, cancel: &AtomicBool, progress: &(dyn Fn(u64, u64) + Sync)) -> Result<Attempt> {
    let mut have = tokio::fs::metadata(part).await.map_or(0, |m| m.len());
    if have > src.length {
        have = 0;
    }
    if have == src.length {
        return Ok(Attempt::Done);
    }
    progress(have, src.length);
    let mut req = http.get(&src.url);
    if have > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let r = match within(req.send(), stall, cancel).await? {
        Some(Ok(r)) => r,
        Some(Err(e)) => return Ok(Attempt::Retry(Duration::ZERO, e.into())),
        None => return Ok(Attempt::Retry(Duration::ZERO, anyhow!("no response in {}s", stall.as_secs()))),
    };
    let status = r.status().as_u16();
    let resume = match status {
        206 => match content_range(&r) {
            Some((start, total)) if start == have && total == src.length => true,
            other => {
                // Not the range asked for: drop what we have and start over.
                tokio::fs::remove_file(part).await.ok();
                return Ok(Attempt::Retry(Duration::ZERO, anyhow!("unexpected Content-Range {other:?} for bytes={have}-")));
            }
        },
        200 => false,
        416 => {
            tokio::fs::remove_file(part).await.ok();
            return Ok(Attempt::Retry(Duration::ZERO, anyhow!("416 for bytes={have}-")));
        }
        404 | 410 => return Err(Error::Gone(src.url.clone()).into()),
        429 | 503 => return Ok(Attempt::Retry(retry_after(&r), anyhow!("HTTP {status}"))),
        408 | 500..=599 => return Ok(Attempt::Retry(Duration::ZERO, anyhow!("HTTP {status}"))),
        _ => bail!("{} answered HTTP {status}", src.url),
    };
    if !resume {
        have = 0;
    }
    if status == 200
        && let Some(len) = r.content_length()
        && len != src.length
    {
        bail!("{} is {len} bytes, expected {}", src.url, src.length);
    }
    let mut f = if resume {
        tokio::fs::OpenOptions::new().append(true).open(part).await?
    } else {
        tokio::fs::File::create(part).await.with_context(|| format!("creating {}", part.display()))?
    };
    let mut r = r;
    progress(have, src.length);
    loop {
        let next = match within(r.chunk(), stall, cancel).await {
            Ok(n) => n,
            Err(e) => {
                f.flush().await?;
                return Err(e);
            }
        };
        let chunk = match next {
            Some(Ok(Some(c))) => c,
            Some(Ok(None)) => break,
            Some(Err(e)) => {
                f.flush().await?;
                return Ok(Attempt::Retry(Duration::ZERO, e.into()));
            }
            None => {
                f.flush().await?;
                return Ok(Attempt::Retry(Duration::ZERO, anyhow!("no data for {}s at {have} bytes", stall.as_secs())));
            }
        };
        have += chunk.len() as u64;
        if have > src.length {
            drop(f);
            tokio::fs::remove_file(part).await.ok();
            bail!("{} sent more than {} bytes", src.url, src.length);
        }
        f.write_all(&chunk).await?;
        progress(have, src.length);
    }
    f.flush().await?;
    if have < src.length {
        return Ok(Attempt::Retry(Duration::ZERO, anyhow!("connection closed at {have} of {} bytes", src.length)));
    }
    Ok(Attempt::Done)
}
