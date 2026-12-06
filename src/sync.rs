//! Sync 1.5, download side (../../cloud/docs/api/sync.md): read the root pointer, walk the hash
//! tree, fetch what changed into a local library in xochitl's layout (`<uuid>.metadata`,
//! `<uuid>/<page>.rm`, ...), and remember the tree for the next run.
//!
//! Local changes are resolved against the server's and the previous tree's with ResolveTree's
//! rules and uploaded, as the app does; RMCLIENT_CLOUD_WRITES=0 holds uploads back on the
//! production cloud (`writes_allowed`). No sync report is sent.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::content;
use crate::pageconflict;

use crate::api::{ProtocolFlag, Api, Cloud};

pub const ERROR_PREFIX: &str = "https://errors.cloud.remarkable.com/";
const EMPTY_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// transaction.cpp shouldRetry's status table (0x141020360).
const RETRY_STATUS: [u16; 7] = [408, 425, 429, 500, 502, 503, 504];
/// Retry-After above this is not retried (shouldRetry); FUN_14031ceb0 floors it at 2.
const RETRY_AFTER_MAX: u64 = 180;
/// shouldRetry stops once the transaction's count (+0x180) reaches 4 (FUN_14031f770).
const MAX_RETRIES: u32 = 4;
/// FUN_14031c600's base delays for retries 1 to 4 (0x140ff55f0), in ms.
pub(crate) const RETRY_BASE_MS: [u64; 4] = [500, 3000, 10000, 30000];
/// handleRedirect FUN_14031ef20 pushes each Location onto a list that starts empty and follows
/// only while the list holds at most 4 (cmp $0x4 at 0x14031f0c1), so the 5th redirect fails.
const MAX_REDIRECTS: u32 = 4;

/// NetworkJob::requestFailed's ErrorCode for a failed reply (sync.md, Errors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    UpdateRequired(Option<String>),
    InactiveEntry,
    MissingFile,
    RootHashGenerationMismatch,
    RequestNetwork(u16),
    Checksum,
    HashMismatch,
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SyncError {}

pub struct Reply {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: Vec<u8>,
    /// The body broke off mid-read (http::Error 5, "Error during response receipt"); `body`
    /// holds what arrived.
    pub incomplete: bool,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as text (QString::fromUtf8).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The error id: the reply's JSON `type` with the 36-character prefix stripped.
    pub fn error_id(&self) -> Option<String> {
        let v: Value = serde_json::from_slice(&self.body).ok()?;
        v["type"].as_str()?.strip_prefix(ERROR_PREFIX).map(str::to_owned)
    }

    fn error(&self) -> SyncError {
        if self.error_id().as_deref() == Some("update-required") {
            let v: Value = serde_json::from_slice(&self.body).unwrap_or_default();
            return SyncError::UpdateRequired(v["minVersion"].as_str().map(str::to_owned));
        }
        match self.status {
            402 => SyncError::InactiveEntry,
            404 => SyncError::MissingFile,
            412 => SyncError::RootHashGenerationMismatch,
            s => SyncError::RequestNetwork(s),
        }
    }
}

/// `x-goog-hash` check (FUN_140235dd0): the header's `crc32c=` or `md5=` part must match the
/// body; with neither the reply fails ("No verification found").
pub fn verify_goog_hash(headers: &reqwest::header::HeaderMap, body: &[u8]) -> Result<(), SyncError> {
    // Storage may send crc32c and md5 as separate header lines; look at all of them.
    let parts: Vec<String> = headers
        .get_all("x-goog-hash")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|h| h.split(',').map(|p| p.trim().to_owned()).collect::<Vec<_>>())
        .collect();
    let crc = parts.iter().find_map(|p| p.strip_prefix("crc32c="));
    if let Some(c) = crc {
        return if c == STANDARD.encode(crc32c::crc32c(body).to_be_bytes()) { Ok(()) } else { Err(SyncError::Checksum) };
    }
    if let Some(m) = parts.iter().find_map(|p| p.strip_prefix("md5=")) {
        use md5::Digest as _;
        return if m == STANDARD.encode(md5::Md5::digest(body)) { Ok(()) } else { Err(SyncError::Checksum) };
    }
    log::warn!("No verification found");
    Err(SyncError::Checksum)
}

/// The checksum verifier's message (sync-helpers.cpp): "No verification found" without a
/// usable header, else a crc32c mismatch line. The mismatch wording is approximate.
pub fn checksum_text(headers: &reqwest::header::HeaderMap, body: &[u8]) -> String {
    let parts: Vec<String> = headers.get_all("x-goog-hash").iter().filter_map(|v| v.to_str().ok()).flat_map(|h| h.split(',').map(|p| p.trim().to_owned()).collect::<Vec<_>>()).collect();
    let expected = parts.iter().find_map(|p| p.strip_prefix("crc32c=")).and_then(|c| STANDARD.decode(c).ok()).and_then(|b| <[u8; 4]>::try_from(b).ok());
    match expected {
        Some(e) => format!("crc32c checksum mismatch: actual=0x{:08x} != expected=0x{:08x} ({} byte(s))", crc32c::crc32c(body), u32::from_be_bytes(e), body.len()),
        None if parts.iter().any(|p| p.starts_with("md5=")) => "md5 checksum mismatch".into(),
        None => "No verification found".into(),
    }
}

pub fn goog_hash(body: &[u8]) -> String {
    format!("crc32c={}", STANDARD.encode(crc32c::crc32c(body).to_be_bytes()))
}

/// The Synchronizer's network settings that outlive a run (../cloud/docs/api/sync.md, Retries
/// and rate limiting, and the root reply's keys; docs/traces/sync-cloud.md row 11): the network
/// task queue's limit, HTTP/2 and the rate-limited state. The app has one Synchronizer per
/// process, so the sync service uses session(); tests make their own.
pub struct Session {
    /// The queue's concurrency limit (queue+0x18): set by a root reply's maxNetworkJobs, 1 on
    /// entering the rate-limited state, the settings value (16) on leaving it.
    limit: std::sync::atomic::AtomicUsize,
    /// Jobs running now, against the limit; woken when one ends or the limit changes.
    running: std::sync::Mutex<usize>,
    wake: tokio::sync::Notify,
    /// disableHTTP2: set and cleared only by a root reply that sends the key.
    http2_off: std::sync::atomic::AtomicBool,
    /// The rate-limited state's deadline (sync+0x448, set while +0x450 is on).
    limited_until: std::sync::Mutex<Option<std::time::Instant>>,
}

/// The process's Session.
pub fn session() -> std::sync::Arc<Session> {
    static S: std::sync::OnceLock<std::sync::Arc<Session>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default).clone()
}

impl Default for Session {
    fn default() -> Self {
        Self { limit: DEFAULT_JOBS.into(), running: 0.into(), wake: tokio::sync::Notify::new(), http2_off: false.into(), limited_until: None.into() }
    }
}

/// The settings value for the queue's limit (settings+0x14) and the cap on maxNetworkJobs.
const DEFAULT_JOBS: usize = 16;
const MAX_JOBS: usize = 64;
/// How long the rate-limited state lasts after the last rate-limited reply (Synchronizer
/// settings +0x20, sync+0x3c0: 180 from the constructor, replaced by setSettings FUN_1401cf0d0).
const RATE_LIMIT_HOLD: Duration = Duration::from_secs(180);

/// A running job's slot in the queue; frees it when dropped.
pub struct Slot<'a>(&'a Session);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.running.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.wake.notify_waiters();
    }
}

impl Session {
    /// Whether the rate-limited state is on (+0x450), which DocumentProgress shows as
    /// "Syncing (throttled)" (FUN_140204fa0, called from the rateLimited handler).
    pub fn throttled(&self) -> bool {
        self.limited_until.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The queue's limit now.
    pub fn jobs(&self) -> usize {
        self.limit.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn set_limit(&self, n: usize) {
        self.limit.store(n, std::sync::atomic::Ordering::Relaxed);
        self.wake.notify_waiters();
    }

    /// Waits until fewer jobs run than the limit, as the dispatcher (FUN_140515ca0) starts a
    /// queued task only then; a lower limit stops new starts but lets running jobs finish.
    pub async fn slot(&self) -> Slot<'_> {
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            {
                let mut n = self.running.lock().unwrap_or_else(|e| e.into_inner());
                if *n < self.jobs().max(1) {
                    *n += 1;
                    return Slot(self);
                }
            }
            woken.await;
        }
    }

    /// The Synchronizer's rateLimited handler (FUN_1401cc390), run on every reply: a
    /// rate-limited one enters the state (limit 1) or pushes its deadline out; a normal one past
    /// the deadline leaves it and restores the settings value.
    fn note_reply(&self, status: u16, headers: &reqwest::header::HeaderMap) {
        let limited = rate_limited(status, headers);
        let now = std::time::Instant::now();
        let mut until = self.limited_until.lock().unwrap_or_else(|e| e.into_inner());
        match (*until, limited) {
            (None, true) => {
                self.set_limit(1);
                *until = Some(now + RATE_LIMIT_HOLD);
                log::info!("Entering rate limited state");
            }
            (Some(_), true) => *until = Some(now + RATE_LIMIT_HOLD),
            (Some(t), false) if now > t => {
                self.set_limit(DEFAULT_JOBS);
                *until = None;
                log::info!("Exiting rate limited state");
            }
            _ => {}
        }
    }

    /// The root reply's maxNetworkJobs (> 0, at most 64), written to the queue's limit even in
    /// the rate-limited state, and disableHTTP2 (onServerRootHashAvailable FUN_140208330).
    /// Returns whether the HTTP/2 setting changed.
    fn apply_root_settings(&self, v: &Value) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if let Some(n) = v["maxNetworkJobs"].as_i64().filter(|n| *n > 0) {
            let n = (n as usize).min(MAX_JOBS);
            log::info!("Cloud requested max number of network jobs:{n}");
            self.set_limit(n);
        }
        let Some(off) = v["disableHTTP2"].as_bool() else { return false };
        log::info!("{}", if off { "Sever requested to disable HTTP/2" } else { "Sever requested to allow HTTP/2" });
        let changed = self.http2_off.swap(off, Relaxed) != off;
        if changed {
            log::info!("HTTP client has changed HTTP version, clearing connection cache");
        }
        changed
    }

    /// The sync HTTP client: Qt's redirect policy off (handleRedirect does it, FUN_140329200),
    /// idle connections kept 5 s (ConnectionCacheExpiryTimeoutSecondsAttribute on every
    /// request), and HTTP/2 offered over TLS as Qt 6 does by default, unless the cloud said
    /// disableHTTP2 (QNetworkRequest::Http2AllowedAttribute false).
    fn http_client(&self) -> Result<reqwest::Client> {
        let mut b = reqwest::Client::builder()
            .user_agent(crate::api::user_agent())
            .redirect(reqwest::redirect::Policy::none())
            .pool_idle_timeout(Duration::from_secs(5));
        if self.http2_off.load(std::sync::atomic::Ordering::Relaxed) {
            b = b.http1_only();
        }
        Ok(b.build()?)
    }
}

/// shouldRetry (FUN_14031daf0) for a reply with a status: the delay before re-sending, or
/// None. `retries` is the count so far (reset by each followed redirect), `reader` whether the
/// request streams its body to a reader (only blob downloads), `redirected` whether an
/// authenticated request was redirected (ExpiredToken goes back to the original URL then).
/// Returns the delay and whether it is the ExpiredToken case. docs/traces/sync-cloud.md row 13.
pub fn retry_delay(retries: u32, reader: bool, reply: &Reply, redirected: bool) -> Option<(Duration, bool)> {
    retry_delay_with(&RETRY_BASE_MS, retries, reader, reply, redirected)
}

/// retry_delay with a given base table (tests shorten it).
pub(crate) fn retry_delay_with(base: &[u64; 4], retries: u32, reader: bool, reply: &Reply, redirected: bool) -> Option<(Duration, bool)> {
    if retries >= MAX_RETRIES {
        return None;
    }
    let table = || Duration::from_millis(retry_base(base, retries + 1, jitter()));
    if reply.incomplete {
        // "Failure during successful response, retry" unless a reader takes the body.
        return (!reader).then(|| (table(), false));
    }
    if reply.ok() {
        return None;
    }
    match reply.headers.get("retry-after").map(|v| v.as_bytes()).filter(|v| !v.is_empty()) {
        Some(v) => match std::str::from_utf8(v).ok().and_then(|s| s.trim().parse::<i32>().ok()) {
            Some(n) => {
                let n = (n.max(2)) as u64;
                (n <= RETRY_AFTER_MAX).then(|| (Duration::from_secs(n), false))
            }
            // Present but not a number: retried with the table delay, whatever the status.
            None => Some((table(), false)),
        },
        None if RETRY_STATUS.contains(&reply.status) => Some((table(), false)),
        None => {
            let expired = reply.status == 400 && redirected && reply.body.windows(25).any(|w| w == b"<Code>ExpiredToken</Code>");
            expired.then(|| (table(), true))
        }
    }
}

/// FUN_14031c600: retry n's base plus up to 10% of it, `r` in [0, 1).
fn retry_base(table: &[u64; 4], n: u32, r: f64) -> u64 {
    let base = table[(n.max(1) as usize - 1).min(3)];
    base + (r * 0.1 * base as f64) as u64
}

/// A random number in [0, 1) (QRandomGenerator64::global in the app).
fn jitter() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    let x = std::collections::hash_map::RandomState::new().build_hasher().finish();
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// Redirect mode 2 (FUN_1403051a0) is set only by Upload/Download BlobJob, RootHashJob and
/// SchemaJob: the blob and schema files and the root hash. CheckMissingFilesJob
/// (/sync/v3/check-files), DownloadMissingHashesJob (/sync/v3/missing) and the sync report keep
/// mode 0, so any redirect but 304 fails them (api::redirect_refused).
fn follows_redirects(path: &str) -> bool {
    path.starts_with("/sync/v3/files/") || path == "/sync/v4/root" || path == "/sync/v3/root"
}

/// FUN_1401f3430: a reply is rate limited on 429, or when x-ratelimit-remaining /
/// x-ratelimit-limit is below 0.2.
pub fn rate_limited(status: u16, headers: &reqwest::header::HeaderMap) -> bool {
    let num = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<f64>().ok());
    status == 429 || matches!((num("x-ratelimit-remaining"), num("x-ratelimit-limit")), (Some(r), Some(l)) if l > 0.0 && r / l < 0.2)
}

/// Requests for one sync run: the common headers, the redirect mode of each job
/// (follows_redirects) and the retry rules.
pub struct Transport {
    http: reqwest::Client,
    /// Which cloud: fixed for the Transport's life.
    cloud: Cloud,
    /// The Api whose user token is refreshed and read; behind a lock so requests can run at
    /// once.
    auth: tokio::sync::Mutex<Api>,
    /// The sync service's network settings.
    pub session: std::sync::Arc<Session>,
    /// The Api's http::Manager: host holds and the retry table.
    manager: std::sync::Arc<crate::api::Manager>,
    /// rm-sync-id: a fresh QUuid per run, WithoutBraces (setupBatch FUN_1401cb8f0 passes 1).
    pub sync_id: String,
    /// rm-batch-number: 0 for the first batch (setupBatch creates the id when it is 0).
    pub batch: u32,
}

/// One request's fixed parts, as the job built it.
struct Req<'a> {
    method: &'a Method,
    token: &'a str,
    filename: Option<&'a str>,
    extra: &'a [(&'a str, String)],
    body: Option<&'a [u8]>,
    /// Redirect mode 2.
    follow: bool,
    /// A reader callback takes the body (DownloadBlobJob).
    reader: bool,
}

impl Transport {
    /// A Transport with a fresh Session.
    pub fn new(api: Api) -> Result<Self> {
        Self::with_session(api, Default::default())
    }

    pub fn with_session(api: Api, session: std::sync::Arc<Session>) -> Result<Self> {
        Ok(Self { http: session.http_client()?, cloud: api.cloud.clone(), manager: api.manager.clone(), auth: tokio::sync::Mutex::new(api), session, sync_id: uuid::Uuid::new_v4().to_string(), batch: 0 })
    }

    /// A new client after disableHTTP2 changed, which also drops the connection cache, as the
    /// app clears it.
    fn renew_http(&mut self) -> Result<()> {
        self.http = self.session.http_client()?;
        Ok(())
    }

    /// Bench mode follows redirects only to loopback hosts, so a bench can never send this
    /// client to the real cloud.
    fn allowed(&self, u: &Url) -> Result<()> {
        if let Cloud::Bench(_) = self.cloud {
            let host = u.host_str().unwrap_or_default();
            ensure!(matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1"), "bench mode refused a redirect to {u}");
        }
        Ok(())
    }

    pub async fn send(&self, method: Method, path: &str, filename: Option<&str>, extra: &[(&str, String)], body: Option<Vec<u8>>) -> Result<Reply> {
        self.send_with(method, path, filename, extra, body, false).await
    }

    /// `reader`: the request streams its body to a reader callback, as only DownloadBlobJob
    /// does, so a body that breaks off is not retried here (the caller resumes it).
    pub async fn send_with(&self, method: Method, path: &str, filename: Option<&str>, extra: &[(&str, String)], body: Option<Vec<u8>>, reader: bool) -> Result<Reply> {
        ensure!(path.starts_with('/'), "path must start with /");
        ensure!(method == Method::GET || writes_allowed(&self.cloud), "cloud writes are off (RMCLIENT_CLOUD_WRITES=0): refused {method} {path}");
        // The gateway host comes from the user token (its tectonic claim), so both are read
        // from the same, refreshed Api.
        let (token, mut base) = {
            let mut api = self.auth.lock().await;
            let token = api.user_token().await?;
            (token, api.gateway())
        };
        base.set_path(path);
        self.auth.lock().await.check(&base)?;
        let req = Req { method: &method, token: &token, filename, extra, body: body.as_deref(), follow: follows_redirects(path), reader };
        self.exchange(&req, base, path).await
    }

    /// SyncReport's POST /sync/reports/v1 (sendReports FUN_1402549a0): the bearer token and
    /// `content-type: application/json` only; the request is not built through the sync jobs'
    /// FUN_1401f3d70, so no rm-sync-id or rm-batch-number. Returns the status, None on a
    /// transport error.
    pub async fn post_report(&self, body: String) -> Option<u16> {
        if !writes_allowed(&self.cloud) {
            log::info!("sync report not sent: cloud writes are off (RMCLIENT_CLOUD_WRITES=0)");
            return None;
        }
        let mut api = self.auth.lock().await;
        let token = api.user_token().await.ok()?;
        let mut url = api.gateway();
        url.set_path("/sync/reports/v1");
        api.check(&url).ok()?;
        // http::Client::send (FUN_1402549a0, syncreport.cpp), so the Manager retries it.
        let r = crate::api::exchange(&self.http, &self.manager, || self.http.post(url.clone()).bearer_auth(&token).header("content-type", "application/json").body(body.clone())).await;
        // Redirect mode 0: a refused 3xx is http::Error 3 with no status.
        r.ok().map(|r| r.status).filter(|s| !crate::api::redirect_refused(*s))
    }

    /// onTransactionResponse (FUN_1402f3cb0) for one request: send, then shouldRetry, then
    /// handleRedirect by the job's mode, then the reply. A retry re-sends the request as it
    /// stands (the redirected URL, auth dropped if the host changed); each followed redirect
    /// resets the retry count.
    async fn exchange(&self, req: &Req<'_>, mut url: Url, path: &str) -> Result<Reply> {
        let mut auth = true;
        let mut range: Option<String> = None;
        let mut redirects = 0u32;
        let mut retries = 0u32;
        let mut token = req.token.to_owned();
        // handleRedirect keeps the first URL of an authenticated request (+0x160).
        let mut original: Option<Url> = None;
        // addTransaction admits the request once; retries and redirects execute it directly.
        self.manager.admit(&url).await;
        loop {
            let mut rb = self
                .http
                .request(req.method.clone(), url.clone())
                .header("rm-sync-id", &self.sync_id)
                .header("rm-batch-number", self.batch.to_string());
            if let Some(f) = req.filename {
                rb = rb.header("rm-filename", f);
            }
            for (k, v) in req.extra {
                rb = rb.header(*k, v);
            }
            if let Some(r) = &range {
                rb = rb.header("x-goog-content-length-range", r.as_str());
            }
            if auth {
                rb = rb.bearer_auth(&token);
            }
            if let Some(b) = req.body {
                rb = rb.body(b.to_vec());
            }
            // No HTTP status: shouldRetry never retries it.
            let r = rb.send().await?;
            let status = r.status().as_u16();
            let headers = r.headers().clone();
            let mut r = r;
            let mut body = Vec::new();
            let mut incomplete = false;
            loop {
                match r.chunk().await {
                    Ok(Some(c)) => body.extend_from_slice(&c),
                    Ok(None) => break,
                    Err(e) => {
                        log::warn!("Error during response receipt: {e}");
                        incomplete = true;
                        break;
                    }
                }
            }
            let reply = Reply { status, headers, body, incomplete };
            self.session.note_reply(reply.status, &reply.headers);
            if let Some((delay, expired)) = retry_delay_with(self.manager.retry_base(), retries, req.reader, &reply, original.is_some()) {
                if expired && let Some(o) = original.take() {
                    // FUN_14031f890: back to the URL before the redirects, with auth (request
                    // +0x14 = 1). Header 28 stays: x-goog-content-length-range set by the redirect
                    // goes to the original URL too.
                    url = o;
                    auth = true;
                }
                retries += 1;
                log::info!("{path}: re-scheduling because of the response status={status} in {} ms", delay.as_millis());
                self.manager.retry_after(&url, delay).await;
                continue;
            }
            // checkAuthentication (FUN_14031f620, transaction.cpp), asked when shouldRetry said
            // no: a 401 on an authenticated request (auth mode 1) counts as a retry (+0x180),
            // waits for a new token (state 1, requestTokenRefresh) and is sent again with it;
            // once the count is at 4 it finishes as http::Error 4 instead.
            if status == 401 && auth {
                ensure!(retries < MAX_RETRIES, "{}", crate::api::http_error_text(4));
                log::info!("{path}: Detected expired token. Requeue transaction and signalling for a new token");
                retries += 1;
                token = self.auth.lock().await.new_user_token().await?;
                continue;
            }
            if req.follow && (status == 302 || status == 303) {
                // A missing Location or a malformed target returns 1 (retry) while the count
                // is under 4, else 2 (http::Error 3).
                let malformed = |what: String| -> Result<()> {
                    ensure!(retries < MAX_RETRIES, "{what}");
                    log::warn!("{what}");
                    Ok(())
                };
                let loc = reply.headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or_default();
                if loc.is_empty() {
                    malformed("Redirection response with missing or empty Location header".into())?;
                    retries += 1;
                    self.manager.retry_after(&url, Duration::from_millis(retry_base(self.manager.retry_base(), retries, jitter()))).await;
                    continue;
                }
                redirects += 1;
                ensure!(redirects <= MAX_REDIRECTS, "Maximum number of redirections ({MAX_REDIRECTS}) exceeded");
                let next = match url.join(loc) {
                    Ok(n) if n.host_str().is_some_and(|h| !h.is_empty()) && !n.path().is_empty() => n,
                    _ => {
                        malformed(format!("Illegal redirection url {loc}"))?;
                        retries += 1;
                        self.manager.retry_after(&url, Duration::from_millis(retry_base(self.manager.retry_base(), retries, jitter()))).await;
                        continue;
                    }
                };
                ensure!(!(url.scheme() == "https" && next.scheme() != "https"), "Illegal redirection url {next}");
                self.allowed(&next)?;
                // checkSizeAndSetContentLengthRangeHeader (FUN_14031cfa0): an empty header passes;
                // one that does not split on ',' into exactly two parts is logged and passes
                // unchanged; otherwise each part is QByteArray::toULongLong (0 when it does not
                // parse), a known body size must lie within them or the redirect is refused, and
                // the header value is copied as received onto the redirected request.
                if let Some(v) = reply.headers.get("x-goog-content-length-range").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()) {
                    let parts: Vec<&str> = v.split(',').collect();
                    if let [lo, hi] = parts[..] {
                        let n = |s: &str| s.trim().parse::<u64>().unwrap_or(0);
                        let (lo, hi) = (n(lo), n(hi));
                        if let Some(b) = req.body {
                            ensure!((lo..=hi).contains(&(b.len() as u64)), "File size outside limits for upload:, file size={}, limit={v}", b.len());
                        }
                        range = Some(v.to_owned());
                    } else {
                        log::warn!("Received invalid xGoogContentLengthRange header: {v}");
                    }
                }
                if original.is_none() && auth {
                    original = Some(url.clone());
                }
                if next.host_str() != url.host_str() || next.port_or_known_default() != url.port_or_known_default() {
                    log::debug!("Remove authorization for request");
                    auth = false;
                }
                url = next;
                retries = 0;
                continue;
            }
            ensure!(!crate::api::redirect_refused(status), "redirect status {status} is not followed");
            return Ok(reply);
        }
    }
}

/// A schema line: hash, hints, name, child count, size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Child {
    pub hash: String,
    pub hints: u32,
    pub name: String,
    pub subfiles: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub version: u32,
    /// v4 preamble: (hints, id, count, total size).
    pub preamble: Option<(u32, String, u64, u64)>,
    pub children: Vec<Child>,
}

fn valid_hash(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// parseSchemaLineV3 / parseDescriptionV4 + parseSchemaLineV4 (sync.md, schema text).
pub fn parse_schema(text: &str) -> Result<Schema> {
    let mut lines = text.lines();
    let version: u32 = lines.next().context("empty schema")?.trim().parse().context("bad schema version")?;
    let mut s = Schema { version, preamble: None, children: Vec::new() };
    match version {
        3 => {
            for (i, l) in lines.enumerate().filter(|(_, l)| !l.is_empty()) {
                let f: Vec<&str> = l.split(':').collect();
                ensure!(f.len() >= 3, "Improper number of fields ({} < 3 (required)) at line {}", f.len(), i + 2);
                ensure!(valid_hash(f[0]), "Schema line has wrong hash field");
                let mode = u32::from_str_radix(f[1], 16).map_err(|_| anyhow!(" - wrong mode at line {}", i + 2))?;
                ensure!(!f[2].is_empty(), "Empty path in schema line");
                let size = if f.len() >= 5 { f[4].parse().context("bad size")? } else { 0 };
                // Only the top bit of the mode is kept; field 4 is not read.
                let subfiles = f.get(3).and_then(|n| n.parse().ok()).unwrap_or(0);
                s.children.push(Child { hash: f[0].to_ascii_lowercase(), hints: mode & 0x8000_0000, name: f[2].into(), subfiles, size });
            }
        }
        4 => {
            let p: Vec<&str> = lines.next().context("v4 schema without preamble")?.split(':').collect();
            ensure!(p.len() == 4, "v4 preamble needs 4 fields");
            let id = p[1].to_owned();
            ensure!(id == "." || uuid::Uuid::parse_str(&id).is_ok(), "bad v4 schema id {id}");
            let count: u64 = p[2].parse()?;
            ensure!(count > 0, "Empty schema (v4)");
            s.preamble = Some((u32::from_str_radix(p[0], 16)?, id, count, p[3].parse()?));
            for l in lines.filter(|l| !l.is_empty()) {
                let f: Vec<&str> = l.split(':').collect();
                ensure!(f.len() == 5, "v4 schema line needs 5 fields");
                ensure!(valid_hash(f[0]), "Schema line has wrong hash field");
                ensure!(!f[2].is_empty(), "Empty path in schema line");
                s.children.push(Child {
                    hash: f[0].to_ascii_lowercase(),
                    hints: u32::from_str_radix(f[1], 16)?,
                    name: f[2].into(),
                    subfiles: f[3].parse()?,
                    size: f[4].parse()?,
                });
            }
        }
        v => bail!("unsupported schema version {v}"),
    }
    Ok(s)
}

/// The node hash (FUN_140297cf0..): v3 hashes the children's raw hashes in order, skipping the
/// empty hash; v4 hashes the schema text.
pub fn node_hash(s: &Schema, text: &str) -> String {
    let mut h = Sha256::new();
    if s.version >= 4 {
        h.update(text.as_bytes());
    } else {
        for c in s.children.iter().filter(|c| c.hash != EMPTY_HASH) {
            h.update(hex::decode(&c.hash).unwrap_or_default());
        }
    }
    hex::encode(h.finalize())
}

/// A file as a tree records it.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileRec {
    pub name: String,
    pub hash: String,
    pub size: u64,
    #[serde(default)]
    pub hints: u32,
}

/// An entry (document or folder) as a tree records it.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// The entry schema's hash; empty when the record matches no schema on the server, so the
    /// schema is fetched again.
    pub hash: String,
    /// The schema version the entry was read or written with.
    pub version: u32,
    #[serde(default)]
    pub hints: u32,
    /// The schema's children, in schema order.
    pub files: Vec<FileRec>,
    /// The INACTIVE marker (0x40, docs/traces/inactive.md): set when the cloud answers 402 for
    /// one of the entry's requests, kept in the saved tree, cleared only by a run outside
    /// Limited mode.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inactive: bool,
    /// ForceSchemaUpload (0x8000) as the saved tree keeps it (SerializationLoadMask 0x82c0):
    /// set by markSchemaViolatingEntries (FUN_1402863d0) on an entry it rolled back, so the next
    /// run rehashes the entry's files and uploads its schema. Any other rollback clears it
    /// (FUN_1402ba7b0, FUN_140232100's setMarkers), and so does a schema job (createSchemaJob
    /// FUN_140276f20).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_schema: bool,
}

impl Entry {
    fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    fn get(&self, name: &str) -> Option<&FileRec> {
        self.files.iter().find(|f| f.name == name)
    }
}

pub const TREE_VERSION: u32 = 2;

/// The tree kept between runs (the app's `.tree` is its own binary format; ours is JSON). It
/// carries the user id, as the app's does, so another user's tree is never reused.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tree {
    #[serde(default)]
    pub version: u32,
    pub user: String,
    pub generation: i64,
    pub root: Option<String>,
    #[serde(default)]
    pub root_version: u32,
    /// The root index's entries, in its order.
    #[serde(default)]
    pub order: Vec<String>,
    pub entries: BTreeMap<String, Entry>,
    /// Local file hashes by name, with the size and modification time they were taken at, so
    /// unchanged files are not hashed again.
    #[serde(default)]
    pub cache: BTreeMap<String, (u64, i128, String)>,
    /// The cloud's deletedImmutableAction (Synchronizer settings +0x1c), kept across runs.
    #[serde(default)]
    pub deleted_immutable_action: u8,
    /// The tree metadata's lastSyncTimestamp: ms since the epoch when the run's batch started
    /// (setupBatch's currentMSecsSinceEpoch at synchronizer +0xe0, saved by saveTree).
    #[serde(default)]
    pub last_sync: i64,
}

impl Tree {
    /// The saved tree for this user, and whether there was one. A tree for another user, or from
    /// an older rmclient, counts as none.
    /// The saved tree, or a fresh one with the reason the saved one was not used: the load
    /// error LoadPreviousTree reports. The app's loadMetadata (FUN_1401ad460, state-tree.cpp)
    /// fails with "Different user id; {} != {}" (saved, current) and "Unsupported tree version
    /// {}", so both are load errors there too; a file that does not parse gives serde's text.
    pub fn load(path: &Path, user: &str) -> (Tree, Result<(), String>) {
        let fresh = Tree { version: TREE_VERSION, user: user.into(), ..Default::default() };
        let t = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice::<Tree>(&b).map_err(|e| e.to_string()),
            Err(e) => return (fresh, Err(e.to_string())),
        };
        match t {
            Ok(t) if t.user == user && t.version == TREE_VERSION => (t, Ok(())),
            Ok(t) if t.user != user => {
                log::warn!("Different user id; {} != {user}", t.user);
                (fresh, Err(format!("Different user id; {} != {user}", t.user)))
            }
            Ok(t) => {
                log::info!("tree from an older rmclient, starting over");
                (fresh, Err(format!("Unsupported tree version {}", t.version)))
            }
            Err(e) => (fresh, Err(e)),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        ensure!(!self.user.is_empty(), "Refusing to create .tree without user id");
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    /// SavePreviousTree's tail after a run that rolled an entry back (FUN_140284790): the
    /// root's final becomes the hash of its children's finals as saved (parentNodeHash
    /// FUN_140297cf0, hash type 3, at the root's own version; stored at
    /// 0x14028489f-0x1402848e3), not the root that went up or the server's. A rolled-back
    /// record the server has moved past then makes the next run's root comparison
    /// (FUN_140247b00, server +0x40 against previous +0xc0) fail, so the index is read again
    /// and the entry's schema fetched. Children with no hash are skipped, as parentNodeHash
    /// does ("Node {}: hash type={:s} is empty. Skipping").
    fn rehash_root(&mut self, hints: u32) {
        let v = self.root_version;
        let lines: Vec<Child> = self
            .entries
            .iter()
            .filter(|(_, e)| !e.hash.is_empty())
            .map(|(id, e)| Child { hash: e.hash.clone(), hints: if v >= 4 { e.hints } else { 0x8000_0000 }, name: id.clone(), subfiles: e.files.len() as u64, size: e.size() })
            .collect();
        self.root = Some(node(v, ".", hints, lines).1);
    }
}

/// ResolveTree's per-file resolution (resolve-tree-helper.cpp FUN_1402b9dc0; sync.md,
/// Resolution), from the server, local and previous hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Res {
    Gone = 0,
    Upload = 1,
    Download = 2,
    Either = 3,
    RemoveLocally = 4,
    RemoveOnServer = 5,
    Conflict = 6,
}

pub fn resolve(server: Option<&str>, local: Option<&str>, prev: Option<&str>) -> Res {
    match (server, local, prev) {
        (Some(s), Some(l), Some(p)) => {
            if s == l {
                Res::Either
            } else if s == p {
                Res::Upload
            } else if l == p {
                Res::Download
            } else {
                Res::Conflict
            }
        }
        (Some(s), Some(l), None) => {
            if s == l {
                Res::Either
            } else {
                Res::Conflict
            }
        }
        (Some(s), None, Some(p)) => {
            if s == p {
                Res::RemoveOnServer
            } else {
                Res::Download
            }
        }
        (None, Some(l), Some(p)) => {
            if l == p {
                Res::RemoveLocally
            } else {
                Res::Upload
            }
        }
        (Some(_), None, None) => Res::Download,
        (None, Some(_), None) => Res::Upload,
        (None, None, _) => Res::Gone,
    }
}

/// sha256 of empty content (DAT_140ff4880).
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// isResource (FUN_1402c8f70 -> FUN_14081b4f0): a file path with exactly two slashes.
fn is_resource(name: &str) -> bool {
    name.matches('/').count() == 2
}

/// The local tombstone of a file or entry: `<path>.tombstone` (tombstoneResourcePath
/// FUN_140843110; for an entry, `<id>.tombstone` beside its .metadata).
fn tombstone_name(name: &str) -> String {
    format!("{name}.tombstone")
}

/// One file's resolution: FUN_1402b9100 (rules FUN_1402b9dc0, then adjustResourceResolution
/// FUN_1402b7930 for resources). `page` is the last `.rm` before the file in the entry's
/// child order (FUN_1402b8e70 passes it along) and `page_res` that page's resolution in this
/// run: handleResolution has already marked its node (case 5 ForServerRemove 8, Download
/// ForDownload 2, Conflict 0x20), since `x.rm` sorts before `x/...`.
pub fn resolve_file(name: &str, page: Option<&str>, server: Option<&str>, local: Option<&str>, prev: Option<&str>, tombstone: bool, page_res: Option<Res>) -> Res {
    resolve_full(name, page, server, local, prev, tombstone, page_res).res
}

/// A resolution with what adjustResourceResolution reported and whether checkImageDeletion
/// set the page's stale resource marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    pub res: Res,
    /// The report's type and detail, path the resource (lines 85/95/105, and 64).
    pub report: Option<(u8, &'static str)>,
    /// checkImageDeletion fired: `<page minus .rm>.staleresources` is to be written.
    pub stale_page: bool,
}

pub fn resolve_full(name: &str, page: Option<&str>, server: Option<&str>, local: Option<&str>, prev: Option<&str>, tombstone: bool, page_res: Option<Res>) -> Resolved {
    use crate::sync_report::error::{IMMUTABLE_FILE_DELETED, IMMUTABLE_FILE_MODIFIED};
    let plain = |res| Resolved { res, report: None, stale_page: false };
    // FUN_1402b7d30: when both sides have the file and exactly one copy is empty, the non-empty
    // copy wins, for .metadata, .content and .rm.
    if let (Some(s), Some(l)) = (server, local)
        && (s == EMPTY_SHA) != (l == EMPTY_SHA)
        && [".metadata", ".content", ".rm"].iter().any(|x| name.ends_with(x))
    {
        return plain(if l == EMPTY_SHA { Res::Download } else { Res::Upload });
    }
    let r = resolve(server, local, prev);
    if !is_resource(name) {
        return plain(r);
    }
    let rep = |res, t, d| Resolved { res, report: Some((t, d)), stale_page: false };
    match r {
        Res::Conflict => {
            log::error!("Resource {name} is marked as conflict, indicating a corrupt file, re-download from server");
            return rep(Res::Download, IMMUTABLE_FILE_MODIFIED, "Resource modified locally and on server");
        }
        Res::Upload if server.is_some() => {
            log::warn!("Resource {name} has changed locally, resolution changed: Local -> Server");
            return rep(Res::Download, IMMUTABLE_FILE_MODIFIED, "Resource modified locally");
        }
        Res::Download if local.is_some() => {
            log::warn!("Resource {name} has changed on server, resolution changed: Server -> Local");
            return rep(Res::Upload, IMMUTABLE_FILE_MODIFIED, "Resource modified on server");
        }
        _ => {}
    }
    // Any other resolution needs a page: the resource's path must start with the page's minus
    // ".rm" (chopped(3), no slash added), else it is removed locally.
    if !page.and_then(|p| p.strip_suffix(".rm")).is_some_and(|p| name.starts_with(p)) {
        log::error!("Resource {name} does not belong to any page!");
        return plain(Res::RemoveLocally);
    }
    // checkImageDeletion FUN_1402b7780 (0x1402b77aa-0x1402b780e): RemoveOnServer, the page not
    // marked ForServerRemove, and no tombstone.
    let image = r == Res::RemoveOnServer && page_res != Some(Res::RemoveOnServer) && !tombstone;
    // checkServerOverride FUN_1402b75a0: a page marked ForDownload or Conflict (0x22) wins.
    // Its third case, an Either resource with `.deleted`, needs a local hash, which a
    // soft-deleted file no longer has (entry_files), so it is left out.
    let server_wins = matches!(page_res, Some(Res::Download | Res::Conflict));
    let over = match r {
        Res::RemoveOnServer if server_wins => {
            log::debug!("Server wins for resource {name}, resolution changed: RemoveServer -> Server");
            Some(Res::Download)
        }
        Res::Upload if server_wins => {
            log::debug!("Server wins for resource {name}, resolution changed: Local -> RemoveLocal");
            Some(Res::RemoveLocally)
        }
        _ => None,
    };
    if image {
        log::warn!("Resource {name} is deleted locally, but without tombstone marker, resolution changed: RemoveServer -> Server");
        return Resolved { res: Res::Download, report: Some((IMMUTABLE_FILE_DELETED, "Resource deleted without tombstone")), stale_page: true };
    }
    plain(over.unwrap_or(r))
}

/// What overrideRemoveOfEntry needs to know about one file.
pub struct FileSides {
    pub server: bool,
    pub local: bool,
}

/// overrideRemoveOfEntry (FUN_1402b8a60), for an entry with a previous record that one side no
/// longer has (no server entry, or no local .metadata):
/// - undeleteEntryWithoutTombstone (FUN_1402b8460): a local removal without `<id>.tombstone`
///   is not trusted; the entry is downloaded again ("Entry {} is deleted locally, but no
///   tombstone marker found. Will try to un-delete entry with {} files").
/// - deleteEntryWithMetafileOnly (FUN_1402b8920): when the entry has several files and only its
///   `.metadata` would keep a final hash, that goes too ("Only metadata of document left due to
///   conflict: {}, removing"): removed locally if it was to be uploaded, else on the server.
/// - a removal on one side while the other still has files keeps the entry whole: "Resolver got
///   local remove for entry {}, but not all files were removed. Uploading instead", and the
///   server-side mirror, "... Downloading instead".
///
/// docs/traces/sync-cloud.md row 7. Returns the file count when the entry is un-deleted, for
/// the syncinfo:UndeleteRemovalWithoutTombstone report.
pub fn override_entry(id: &str, prev: bool, server_entry: bool, local_entry: bool, tombstone: bool, sides: &[FileSides], res: &mut [(String, Res)]) -> Option<usize> {
    if !prev || (server_entry && local_entry) {
        return None;
    }
    if !tombstone && res.iter().any(|(_, r)| *r == Res::RemoveOnServer) {
        let n = sides.iter().filter(|f| f.server).count();
        log::info!("Entry {id} is deleted locally, but no tombstone marker found. Will try to un-delete entry with {n} files");
        for (_, r) in res.iter_mut() {
            if *r == Res::RemoveOnServer {
                *r = Res::Download;
            }
        }
        return Some(n);
    }
    // FUN_1401e99c0(entry, 3): files with a final hash, i.e. kept by their resolution.
    let kept: Vec<usize> = (0..res.len()).filter(|&i| matches!(res[i].1, Res::Upload | Res::Download | Res::Either | Res::Conflict)).collect();
    if kept.is_empty() {
        return None;
    }
    let on_server = sides.iter().filter(|f| f.server).count();
    let on_local = sides.iter().filter(|f| f.local).count();
    if on_server > 0 && on_local > 0 {
        return None;
    }
    if kept.len() == 1 && res.len() > 1 && res[kept[0]].0 == format!("{id}.metadata") {
        log::info!("Only metadata of document left due to conflict: {id}, removing");
        let r = &mut res[kept[0]].1;
        *r = if *r == Res::Upload { Res::RemoveLocally } else { Res::RemoveOnServer };
        return None;
    }
    if on_server == 0 && on_local > 0 {
        log::info!("Resolver got local remove for entry {id}, but not all files were removed. Uploading instead");
        for (_, r) in res.iter_mut() {
            if *r == Res::RemoveLocally {
                *r = Res::Upload;
            }
        }
    } else if on_server > 0 && on_local == 0 {
        log::info!("Resolver got server remove for entry {id}, but all files were not removed. Downloading instead");
        for (_, r) in res.iter_mut() {
            if *r == Res::RemoveOnServer {
                *r = Res::Download;
            }
        }
    }
    None
}

/// Schema text for a node (v3 writer FUN_140291810, createSchemaV4 FUN_1402915b0). `id` is "."
/// for the root index.
pub fn schema_text(version: u32, id: &str, hints: u32, children: &[Child]) -> String {
    let mut t = String::new();
    if version >= 4 {
        let total: u64 = children.iter().map(|c| c.size).sum();
        t.push_str(&format!("4\n{hints:x}:{id}:{}:{total}\n", children.len()));
        for c in children {
            t.push_str(&format!("{}:{:x}:{}:{}:{}\n", c.hash, c.hints, c.name, c.subfiles, c.size));
        }
    } else {
        // The top bit marks a directory entry: set on root index lines, 0 on an entry's file
        // lines (docs/traces/sync-cloud.md row 10).
        let bit = if id == "." { "80000000" } else { "0" };
        t.push_str("3\n");
        for c in children {
            t.push_str(&format!("{}:{bit}:{}:{}:{}\n", c.hash, c.name, c.subfiles, c.size));
        }
    }
    t
}

/// Text and hash of a node with these children.
fn node(version: u32, id: &str, hints: u32, children: Vec<Child>) -> (String, String) {
    let text = schema_text(version, id, hints, &children);
    let s = Schema { version: if version >= 4 { 4 } else { 3 }, preamble: None, children };
    let hash = node_hash(&s, &text);
    (text, hash)
}

fn file_children(files: &[FileRec]) -> Vec<Child> {
    files.iter().map(|f| Child { hash: f.hash.clone(), hints: f.hints, name: f.name.clone(), subfiles: 0, size: f.size }).collect()
}

/// Cloud writes (uploads and root updates) are on, as in the app. RMCLIENT_CLOUD_WRITES=0 turns
/// them off on the production cloud, for development against a real account; the bench and
/// rmfakecloud always allow them.
pub fn writes_allowed(cloud: &Cloud) -> bool {
    match cloud {
        Cloud::Bench(_) => true,
        _ => std::env::var("RMCLIENT_CLOUD_WRITES").as_deref() != Ok("0"),
    }
}

/// A schema file name must stay inside the library.
fn safe_name(name: &str) -> Result<()> {
    let p = Path::new(name);
    ensure!(
        !name.is_empty() && !name.contains('\\') && p.components().all(|c| matches!(c, std::path::Component::Normal(_))),
        "unsafe file name in schema: {name}"
    );
    Ok(())
}

/// The cover thumbnail a sync step asked for (missingThumbnailRequested ->
/// GenerateThumbnailTask), drawn off the sync task.
fn redraw_cover(library: &Path, id: &str, cover: usize) {
    let (lib, id) = (library.to_path_buf(), id.to_string());
    tokio::task::spawn_blocking(move || {
        if let Err(e) = crate::thumbs::generate(&crate::scene::Doc::open(&lib, &id), cover) {
            log::warn!("thumbnail of {id} page {cover}: {e:#}");
        }
    });
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("no parent")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".rmclient-{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Outcome {
    pub generation: i64,
    pub root: Option<String>,
    pub entries_fetched: usize,
    pub files_fetched: usize,
    pub entries_removed: usize,
    pub entries_uploaded: usize,
    pub files_uploaded: usize,
    /// Files changed on both sides. Any file but a .rm or .content takes the server's copy; those
    /// two run the app's resolvers (content.rs, pageconflict.rs). Whatever the choice, this run
    /// records the server's copy and uploads nothing for the file (sync.md, Resolution).
    pub conflicts: Vec<String>,
    /// A conflict resolved to Ours or a merge: the local file now differs from the server's,
    /// and the app asks for another sync at once (onEntryUpdate calls FUN_140137620), which
    /// uploads it.
    pub sync_again: bool,
    /// Local changes that wait because cloud writes are off.
    pub writes_skipped: bool,
    /// Schemas whose text does not hash to the hash they were fetched by (logged, not fatal).
    pub hash_mismatches: Vec<String>,
    /// The entries whose resolved conflict asked for that run (requestEntrySync's ids).
    pub again_entries: Vec<String>,
    /// Entries that are inactive at the end of a Limited run (FinishedAction's list): the
    /// library shows them as excluded from sync.
    pub inactive: Vec<String>,
    /// The documents already in the library that reached onEntryUpdate, each with the page
    /// ids of its updated paths (thumbs::updated_page_id): the pages an open view reloads
    /// (Document::updatedPages -> requestUpdatePages, docs/traces/document-open.md 6).
    pub updated: Vec<(String, Vec<String>)>,
    /// The files this run removed locally, by entry: removeLocalFiles' pathDeleted, which the
    /// app gathers and hands to onPathsDeleted when the run finishes (thumbs::paths_deleted).
    pub deleted: Vec<(String, Vec<String>)>,
    /// Entries markSchemaViolatingEntries rolled back this run (SchemaHashMismatch); their
    /// schema goes up on the next run.
    pub schema_rollbacks: Vec<String>,
}

/// A sync request, as the app's DocumentSyncInterfaceHelper builds one (requestEntrySync
/// FUN_140137620): no entry ids for a full sync, or the ids of the entries that changed, which
/// gather while no full sync is pending (+0xb8). A logout request sets `logout` (request+0x30).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Request {
    pub logout: bool,
    pub entries: Vec<String>,
}

impl Request {
    /// Folds a later request into a pending one: a full sync absorbs entry ids.
    pub fn merge(&mut self, other: Request) {
        self.logout |= other.logout;
        if self.entries.is_empty() || other.entries.is_empty() {
            self.entries.clear();
        } else {
            for id in other.entries {
                if !self.entries.contains(&id) {
                    self.entries.push(id);
                }
            }
        }
    }
}

impl Request {
    /// updateNotificationReceived (SyncComplete) -> FUN_140136c30: requestEntrySync with an
    /// empty id, so an entry sync whose set holds "" (no check-files, minimalSync), not a full
    /// sync.
    pub fn sync_complete() -> Request {
        Request { logout: false, entries: vec![String::new()] }
    }

    /// Notifications::connected -> FUN_140136c80 ("Reconnect sync, last successful at {}"): an
    /// entry sync with an empty id when the last successful run ended under 2 h ago
    /// (71999999999 ticks of 100 ns, at 0x140136dee), else requestSync, a full sync.
    pub fn reconnect(last_success: Option<std::time::Instant>, now: std::time::Instant) -> Request {
        match last_success {
            Some(t) if now.saturating_duration_since(t) < Duration::from_secs(7200) => Request::sync_complete(),
            _ => Request::default(),
        }
    }
}

/// The helper's last successful sync time (+0x50, set flag +0x58), kept by onSyncStatusChanged
/// (FUN_1401381d0): status 0 (Syncing) leaves it, 1 (Success) records now, any other clears it.
#[derive(Debug, Default, Clone, Copy)]
pub struct LastSuccess(pub Option<std::time::Instant>);

impl LastSuccess {
    pub fn status(&mut self, status: u8, now: std::time::Instant) {
        match status {
            0 => {}
            1 => self.0 = Some(now),
            _ => self.0 = None,
        }
    }
}

/// Files whose conflicts have a resolver that can do other than take the server's copy (XoApp
/// registers types 2, .rm, and 3, .content; FUN_140132750 gives the type). The .metadata
/// resolver (type 4) only acts on a preset of Ours, which sync never sets.
fn crdt_merged(name: &str) -> bool {
    name.ends_with(".rm") || name.ends_with(".content")
}

/// A local file changed between hashing and upload.
#[derive(Debug)]
struct ChangedDuringSync(String);

impl std::fmt::Display for ChangedDuringSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} changed during sync", self.0)
    }
}

impl std::error::Error for ChangedDuringSync {}

/// One sync run over a library folder (sync.md, Sync run).
/// rm-parent-hash for an entry's blob uploads (createFileUpload FUN_1402773c0, sync.md PUT
/// /sync/v3/files): the entry schema's hash on the server (node slot 2, +0x40), when the server
/// has the entry and the local `.metadata` reads as a document (metadataFileIsDocument
/// FUN_140272fe0: the metadata reader's type 1). The caller also checks the two other
/// conditions: the protocol flag is Limited (`sync:fox`; the sync context's virtual +0x28 is
/// m_sync.protocolFlag(), docs/traces/sync-cloud.md row 2), and the entry has no
/// MissingUpstream mark.
fn parent_hash(library: &Path, id: &str, server: Option<&Entry>) -> Option<String> {
    let s = server.filter(|e| !e.hash.is_empty())?;
    let meta = std::fs::read(library.join(format!("{id}.metadata"))).ok()?;
    let v: Value = serde_json::from_slice(&meta).ok()?;
    let kind = crate::library::Kind::parse(v.get("type").and_then(Value::as_str).unwrap_or(""));
    (kind == crate::library::Kind::Document).then(|| s.hash.clone())
}

pub struct Syncer {
    pub t: Transport,
    pub library: PathBuf,
    pub tree_file: PathBuf,
    /// The session's SyncReport; the sync service hands the same one to every run.
    pub reports: crate::sync_report::Reporter,
    /// progressCounts for the library's sync bar.
    pub progress: Progress,
}

/// DocumentSyncInterface's progressCounts (docs/traces/library.md 7): documents whose transfers
/// finished, documents scheduled, the throttled flag (the Synchronizer's rate-limited state),
/// and progress in 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub transferred: u32,
    pub scheduled: u32,
    pub throttled: bool,
    pub progress: f64,
}

/// DocumentProgress for one run: the counts, and the bytes behind `progress`, which
/// onJobScheduled (FUN_140204220) totals as transfer jobs are scheduled and onProgress
/// (FUN_140204850) advances. The app's progress is (byte fraction + batch index) / batch count
/// (docs/traces/library.md 7); rmclient has one batch, so it is bytes done / bytes scheduled,
/// clamped, and it advances as each job ends, where the app counts bytes as they arrive.
#[derive(Default)]
pub struct Progress {
    /// Where the counts go: the sync service's status.
    pub sink: Option<std::sync::Arc<dyn Fn(Counts) + Send + Sync>>,
    c: Counts,
    total: u64,
    done: u64,
    /// The counts last sent: like progressCountsChanged, a send happens only on a change.
    sent: Option<Counts>,
}

impl Progress {
    /// Counts sent to `sink` as they change.
    pub fn to(sink: impl Fn(Counts) + Send + Sync + 'static) -> Progress {
        Progress { sink: Some(std::sync::Arc::new(sink)), ..Default::default() }
    }

    fn reset(&mut self) {
        (self.c, self.total, self.done, self.sent) = (Counts::default(), 0, 0, None);
    }

    /// onDocumentTransfersFinished (FUN_140204030): one more document done; scheduled is
    /// raised to at least transferred.
    fn finish(&mut self, n: u32, throttled: bool) {
        if n > 0 {
            self.c.transferred += n;
            self.c.scheduled = self.c.scheduled.max(self.c.transferred);
            self.emit(throttled);
        }
    }

    fn emit(&mut self, throttled: bool) {
        self.c.throttled = throttled;
        self.c.progress = if self.total == 0 { 0.0 } else { (self.done as f64 / self.total as f64).clamp(0.0, 1.0) };
        if self.sent == Some(self.c) {
            return;
        }
        self.sent = Some(self.c);
        if let Some(f) = &self.sink {
            f(self.c);
        }
    }
}

/// The server's tree as one run sees it.
struct ServerTree {
    generation: i64,
    root: Option<String>,
    /// The root reply's schemaVersion.
    schema: u32,
    root_version: u32,
    root_hints: u32,
    order: Vec<String>,
    entries: BTreeMap<String, Entry>,
    /// The root reply's hasMissingHashes: the run asks GET /sync/v3/missing.
    has_missing: bool,
    /// The root reply's deletedImmutableAction, when it carries one.
    deleted_immutable_action: Option<u8>,
    /// Entries whose schema got 404 with a previous record: onEntrySchemaMissing reset their
    /// previous and server hashes, so they are neither in `order` nor taken from the previous
    /// tree, and go up whole as local entries.
    forced: BTreeSet<String>,
    /// Entries marked ForceSchemaUpload (0x8000) by checkSchemaDownloadNeeded: the root line
    /// has the previous tree's hash but another size. Their files are rehashed and their
    /// schema goes up again, and with it the root.
    force_schema: BTreeSet<String>,
    /// Entries whose schema GET answered 402: their root index line as the server listed it.
    /// The entry is in `entries` with that hash and no files, and the run rolls it back and
    /// marks it INACTIVE; a root that goes up lists this line for it.
    inactive_lines: BTreeMap<String, Child>,
}

/// deletedImmutableAction by name, case-insensitive (root reply parser FUN_1402b2020, table
/// 0x141011bc0): what the run does when a synced document's .pdf or .epub is missing locally
/// (checkFileIntegrity FUN_14025eef0, docs/traces/sync-cloud.md row 8).
pub fn deleted_immutable_action(name: &str) -> Option<u8> {
    ["none", "failentry", "rollback", "redownload"].iter().position(|n| n.eq_ignore_ascii_case(name)).map(|i| i as u8)
}

/// Report messages a job raised, logged by the Syncer once the job is done.
type Reports = Vec<(crate::sync_report::Kind, String, String)>;

async fn fetch_schema(t: &Transport, hash: &str, filename: &str, rep: &mut Reports, mismatches: &mut Vec<String>) -> Result<Schema> {
    let r = t.send(Method::GET, &format!("/sync/v3/files/{hash}"), Some(filename), &[], None).await?;
    if !r.ok() {
        return Err(r.error().into());
    }
    if let Err(e) = verify_goog_hash(&r.headers, &r.body) {
        // blobFailedIntegrityCheck on a DownloadSchemaJob (build-server-tree.cpp:223), path
        // the node id: the entry id, or "." for the root (the root's id in the hash tree,
        // as the schema writer names it; inferred).
        let node = filename.strip_suffix(".docSchema").map_or(filename, |n| if n == "root" { "." } else { n });
        rep.push((
            crate::sync_report::Kind::Error(crate::sync_report::error::DOWNLOAD_VERIFICATION_FAILURE),
            (node).to_string(),
            format!("error:ChecksumError msg:{}", checksum_text(&r.headers, &r.body)),
        ));
        return Err(e.into());
    }
    let text = String::from_utf8(r.body).context("schema is not UTF-8")?;
    let s = parse_schema(&text).with_context(|| format!("parsing {filename}"))?;
    let got = node_hash(&s, &text);
    if got != hash {
        log::warn!("{filename}: schema hashes to {got}, fetched as {hash}");
        mismatches.push(filename.to_owned());
    }
    Ok(s)
}

/// Entry schemas by (hash, entry id), each holding a queue slot while it runs (Session::slot),
/// results in the given order.
async fn fetch_schemas(t: &Transport, wanted: Vec<(String, String)>) -> Vec<(Result<Schema>, Reports, Vec<String>)> {
    use futures_util::StreamExt;
    futures_util::stream::iter(wanted.into_iter().map(|(hash, name)| async move {
        let (mut rep, mut mm) = (Reports::new(), Vec::new());
        let _slot = t.session.slot().await;
        let r = fetch_schema(t, &hash, &format!("{name}.docSchema"), &mut rep, &mut mm).await;
        (r, rep, mm)
    }))
    .buffered(MAX_JOBS)
    .collect()
    .await
}

/// PUT /sync/v3/files/{hash} (UploadBlobJob, UploadSchemaJob): x-goog-hash over the body,
/// and the content-type the request's body setter adds: a schema's text body
/// `text/plain; charset=UTF-8` (FUN_1403048e0), a blob's file body
/// `application/octet-stream` (FUN_140304aa0). A blob may carry rm-parent-hash (see
/// parent_hash); the job adds it after rm-filename (FUN_1402e4180).
async fn put_file(t: &Transport, hash: &str, name: &str, body: Vec<u8>, parent: Option<&str>, recovered: bool) -> Result<()> {
    let ct = if name.ends_with(".docSchema") { "text/plain; charset=UTF-8" } else { "application/octet-stream" };
    let mut extra = vec![("x-goog-hash", goog_hash(&body)), ("content-type", ct.to_owned())];
    if let Some(p) = parent {
        extra.push(("rm-parent-hash", p.to_owned()));
    }
    if recovered {
        extra.push(("rm-recovered-missing-hash", "true".to_owned()));
    }
    let r = t.send(Method::PUT, &format!("/sync/v3/files/{hash}"), Some(name), &extra, Some(body)).await?;
    if !r.ok() {
        if String::from_utf8_lossy(&r.body).contains("invalid checksum") {
            log::warn!("Cloud rejected upload of {name}: invalid checksum");
        }
        return Err(r.error().into());
    }
    Ok(())
}


/// One PUT: (hash, name, body, rm-parent-hash, recovered).
type Put = (String, String, Vec<u8>, Option<String>, bool);

/// PUTs, each holding a queue slot while it
/// runs; the first error in order fails the batch.
/// put_files with each file's result, in the given order.
async fn put_files_each(t: &Transport, files: Vec<Put>) -> Vec<Result<()>> {
    use futures_util::StreamExt;
    futures_util::stream::iter(
        files.into_iter().map(|(hash, name, body, parent, recovered)| async move {
            let _slot = t.session.slot().await;
            put_file(t, &hash, &name, body, parent.as_deref(), recovered).await
        }),
    )
    .buffered(MAX_JOBS)
    .collect()
    .await
}

/// The entry a file or schema name belongs to: `<id>.ext`, `<id>/page.rm`, `<id>.docSchema`.
fn entry_of(name: &str) -> &str {
    name.split(['.', '/']).next().unwrap_or(name)
}

fn is_inactive_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<SyncError>() == Some(&SyncError::InactiveEntry)
}

/// The record a rolled-back inactive entry keeps in the saved tree: the previous one, or, for
/// an entry never synced before, an empty one (no files, no hash) so a later run downloads it
/// rather than reading the absent local files as removals.
fn inactive_record(p: Option<&Entry>, s: Option<&Entry>) -> Entry {
    match p {
        Some(p) => Entry { inactive: true, force_schema: false, ..p.clone() },
        None => Entry { hash: String::new(), version: s.map_or(3, |e| e.version), hints: s.map_or(0, |e| e.hints), files: Vec::new(), inactive: true, force_schema: false },
    }
}

/// The record a rolled-back entry keeps in the saved tree: SavePreviousTree's Rollback branch
/// (FUN_140284790 -> FUN_140284ba0) copies previous into final, for an entry never synced
/// before an empty one. The resolver's rollback (FUN_1402ba7b0) unmarks ForceSchemaUpload.
fn rollback_record(p: Option<&Entry>, s: Option<&Entry>) -> Entry {
    Entry { inactive: false, ..inactive_record(p, s) }
}

/// A Rollback entry (0x100) through the resolver and SavePreviousTree: FUN_1402ba7b0 sets final
/// := server on the entry and its files and resolves none of them, so the root lists the
/// server's record (none when the server has no entry); FUN_140284ba0 puts the previous hashes
/// back for the saved tree, which records `rec` whether or not a root goes up.
fn roll_back(id: &str, s: Option<&Entry>, rec: Option<Entry>, final_entries: &mut Vec<(String, Entry)>, tree_entries: &mut Vec<(String, Entry)>, kept_entries: &mut Vec<(String, Entry)>) {
    if let Some(e) = s {
        final_entries.push((id.to_owned(), e.clone()));
    }
    if let Some(r) = rec {
        tree_entries.push((id.to_owned(), r.clone()));
        kept_entries.push((id.to_owned(), r));
    }
}

/// SchemaVersion as magic_enum names it in "{}::{}" (FUN_1401b5050, names table 0x14100a520).
fn schema_version_name(v: u32) -> &'static str {
    if v >= 4 { "SchemaVersion::hashOfSchemaV4" } else { "SchemaVersion::hashOfHashesV3" }
}

/// An entry markSchemaViolatingEntries rolls back: its final record before the rollback, the
/// server's, the previous one, and its local hash, for the log and the reports.
struct Violation {
    id: String,
    fin: Entry,
    server: Entry,
    prev: Option<Entry>,
    local: String,
}

/// Blobs, each holding a queue slot while it runs, results in the given order.
async fn fetch_blobs(t: &Transport, cs: Vec<Child>) -> Vec<(Result<Vec<u8>>, Reports)> {
    use futures_util::StreamExt;
    futures_util::stream::iter(cs.into_iter().map(|c| async move {
        let mut rep = Reports::new();
        let _slot = t.session.slot().await;
        let r = fetch_blob(t, &c, &mut rep).await;
        (r, rep)
    }))
    .buffered(MAX_JOBS)
    .collect()
    .await
}

/// DownloadBlobJob: crc32c on the reply, sha256 of the file against its hash; a checksum
/// mismatch is retried once, a hash mismatch once with rm-sha256-mismatch. A body that
/// breaks off is resumed with `range: bytes=N-` (tryRangeDownload FUN_1402c6750) when the
/// reply had `accept-ranges: bytes`, fewer than 5 attempts were made, fewer bytes than the
/// schema size arrived, and at least 1024 more than at the last resume; the parts are
/// appended to one file and x-goog-hash is checked over the whole (FUN_1402363a0 on the file).
async fn fetch_blob(t: &Transport, c: &Child, rep: &mut Reports) -> Result<Vec<u8>> {
    let path = format!("/sync/v3/files/{}", c.hash);
    let mut mismatch: Option<String> = None;
    let mut crc_retry = false;
    loop {
        let extra: Vec<(&str, String)> = mismatch.iter().map(|m| ("rm-sha256-mismatch", m.clone())).collect();
        let mut r = t.send_with(Method::GET, &path, Some(&c.name), &extra, None, true).await?;
        if !r.ok() {
            return Err(r.error().into());
        }
        let mut data = std::mem::take(&mut r.body);
        let (mut attempts, mut last) = (0u32, 0u64);
        while r.incomplete {
            let ranges = r.headers.get("accept-ranges").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("bytes"));
            let got = data.len() as u64;
            log::info!("Received {got}/{} bytes", c.size);
            if !(ranges && attempts < 5 && got < c.size && last + 1024 <= got) {
                // The failure path (FUN_1402c4840) reports a range attempt when bytes had
                // arrived; the ErrorCode it names is inferred.
                if got > 0 {
                    range_report(rep, c, "DownloadError", attempts, got);
                }
                bail!("Incomplete response with no more retries");
            }
            last = got;
            attempts += 1;
            r = t.send_with(Method::GET, &path, Some(&c.name), &[("range", format!("bytes={got}-"))], None, true).await?;
            if !r.ok() {
                return Err(r.error().into());
            }
            data.append(&mut r.body);
        }
        if verify_goog_hash(&r.headers, &data).is_err() {
            // DownloadBlobJob::requestSucceeded emits blobFailedIntegrityCheck(4) at each
            // failed check (transfers-and-removal.cpp:775). Its "{:?}" is the checksum
            // verifier's error; rmclient's own text stands in for it.
            rep.push((
                crate::sync_report::Kind::Error(crate::sync_report::error::DOWNLOAD_VERIFICATION_FAILURE),
                c.name.clone(),
                format!("error:ChecksumError msg:Checksum error: {:?} for {}", checksum_text(&r.headers, &data), c.name),
            ));
            if crc_retry {
                return Err(SyncError::Checksum.into());
            }
            log::warn!("Payload checksum mismatch for {}, retries=0", c.name);
            crc_retry = true;
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let got = hex::encode(Sha256::digest(&data));
        if got != c.hash {
            // validateHashAndClose: HashMismatchError, "expected={}, actual={}".
            rep.push((
                crate::sync_report::Kind::Error(crate::sync_report::error::DOWNLOAD_VERIFICATION_FAILURE),
                c.name.clone(),
                format!("error:HashMismatchError msg:expected={}, actual={got}", c.hash),
            ));
            if mismatch.is_some() {
                log::warn!("Failed validating hash of {}: {got}", c.name);
                return Err(SyncError::HashMismatch.into());
            }
            mismatch = Some(got);
            continue;
        }
        // rangeRequestAttempted from requestSucceeded when the download was resumed.
        if attempts > 0 {
            range_report(rep, c, "success", attempts, data.len() as u64);
        }
        return Ok(data);
    }
}


/// RangeRequestAttempted: "result:{}, attempts:{}, downloaded:{}, total:{}" (format_as
/// FUN_1402c6980), path the file.
fn range_report(rep: &mut Reports, c: &Child, result: &str, attempts: u32, downloaded: u64) {
    rep.push((
        crate::sync_report::Kind::Info(crate::sync_report::info::RANGE_REQUEST_ATTEMPTED),
        c.name.clone(),
        format!("result:{result}, attempts:{attempts}, downloaded:{downloaded}, total:{}", c.size),
    ));
}

impl Syncer {
    async fn root(&mut self) -> Result<Option<(String, i64, u32, bool, Option<u8>)>> {
        let r = self.t.send(Method::GET, "/sync/v4/root", Some("roothash"), &[], None).await?;
        if r.status == 404 && r.error_id().as_deref() == Some("sync/root-not-found") {
            return Ok(None);
        }
        if !r.ok() {
            return Err(r.error().into());
        }
        verify_goog_hash(&r.headers, &r.body).map_err(|_| anyhow!("Checksum failed validating roothash"))?;
        let v: Value = serde_json::from_slice(&r.body)?;
        let generation = match &v["generation"] {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.parse().ok(),
            Value::Null => bail!("Missing generation key"),
            _ => None,
        };
        let generation = generation.filter(|g| *g >= 1).ok_or_else(|| anyhow!("Invalid generation value '{}' in download root hash", v["generation"]))?;
        let hash = v["hash"].as_str().filter(|h| valid_hash(h)).context("Missing hash key")?.to_ascii_lowercase();
        let schema = v["schemaVersion"].as_u64().filter(|s| (1..=4).contains(s)).unwrap_or(3) as u32;
        let has_missing = v["hasMissingHashes"].as_bool().unwrap_or(false);
        let dia = v["deletedImmutableAction"].as_str().and_then(deleted_immutable_action);
        if self.t.session.apply_root_settings(&v) {
            self.t.renew_http()?;
        }
        Ok(Some((hash, generation, schema, has_missing, dia)))
    }

    async fn schema(&mut self, hash: &str, filename: &str, out: &mut Outcome) -> Result<Schema> {
        let mut rep = Reports::new();
        let r = fetch_schema(&self.t, hash, filename, &mut rep, &mut out.hash_mismatches).await;
        self.log_reports(rep);
        r
    }

    /// A blob fetched ahead by fetch_blobs.
    fn take_blob(&mut self, pre: &mut BTreeMap<String, Result<Vec<u8>>>, name: &str) -> Result<Vec<u8>> {
        pre.remove(name).expect("prefetched with its entry")
    }

    fn log_reports(&mut self, rep: Reports) {
        for (k, p, d) in rep {
            self.reports.log(k, &p, d);
        }
    }

    /// The server tree: from the saved tree when the root has not moved, else the root index and
    /// every entry schema whose hash changed.
    async fn server_tree(&mut self, prev: &Tree, out: &mut Outcome) -> Result<ServerTree> {
        let Some((root, generation, schema, has_missing, dia)) = self.root().await? else {
            log::info!("new account: no root yet");
            return Ok(ServerTree { generation: 0, root: None, schema: 3, root_version: 3, root_hints: 0, order: Vec::new(), entries: BTreeMap::new(), has_missing: false, deleted_immutable_action: None, forced: BTreeSet::new(), force_schema: BTreeSet::new(), inactive_lines: BTreeMap::new() });
        };
        out.generation = generation;
        out.root = Some(root.clone());
        // BuildServerTree's root step (FUN_140245c50): the index is read when any entry carries
        // ForceSync or ForceSchemaUpload (0x8080, FUN_140245c40), else only when the server root
        // differs from the saved one (FUN_140247b00: its size check is constant false, 0x140247b29,
        // and the saved version is at least 3). Otherwise the saved tree is the server's
        // (FUN_14024aa60). A rolled-back record matches the server's only when the saved root
        // does: after a rollback the saved root is rehashed from the saved records
        // (Tree::rehash_root). rmclient also reads the index when a record has no hash.
        if prev.root.as_deref() == Some(&root) && prev.entries.values().all(|e| !e.hash.is_empty() && !e.force_schema) {
            let entries = prev.entries.iter().map(|(id, e)| (id.clone(), Entry { force_schema: false, ..e.clone() })).collect();
            return Ok(ServerTree { generation, root: Some(root), schema, root_version: prev.root_version, root_hints: 0, order: prev.order.clone(), entries, has_missing, deleted_immutable_action: dia, forced: BTreeSet::new(), force_schema: BTreeSet::new(), inactive_lines: BTreeMap::new() });
        }
        let index = self.schema(&root, "root.docSchema", out).await?;
        let mut t = ServerTree {
            generation,
            root: Some(root),
            schema,
            root_version: index.version,
            root_hints: index.preamble.as_ref().map_or(0, |p| p.0),
            order: Vec::new(),
            entries: BTreeMap::new(),
            has_missing,
            deleted_immutable_action: dia,
            forced: BTreeSet::new(),
            force_schema: BTreeSet::new(),
            inactive_lines: BTreeMap::new(),
        };
        for e in &index.children {
            uuid::Uuid::parse_str(&e.name).with_context(|| format!("root index entry {} is not a uuid", e.name))?;
        }
        // The entry schemas that changed, fetched up to the job limit at once (the network
        // task queue's concurrency, maxNetworkJobs), then taken in index order.
        // checkSchemaDownloadNeeded (FUN_140247ea0, build-server-tree.cpp): the previous record
        // stands in for the server's (FUN_14024ae90) only when the hashes match, the sizes
        // match and the previous record's version is at least 3; otherwise the schema is
        // fetched. Matching hashes with another size also mark the node ForceSchemaUpload
        // ("Matching hashes, but mismatched size for node={}").
        let reuse = |e: &Child| prev.entries.get(&e.name).is_some_and(|p| p.hash == e.hash && p.size() == e.size && p.version >= 3);
        let mut wanted: Vec<(String, String)> = Vec::new();
        for e in &index.children {
            if let Some(p) = prev.entries.get(&e.name).filter(|p| p.hash == e.hash && p.size() != e.size) {
                log::warn!("Matching hashes, but mismatched size for node={} (server {}, previous {})", e.name, e.size, p.size());
                t.force_schema.insert(e.name.clone());
            }
            if !reuse(e) {
                wanted.push((e.hash.clone(), e.name.clone()));
            }
        }
        let results = fetch_schemas(&self.t, wanted.clone()).await;
        let mut fetched: BTreeMap<String, Result<Schema>> = BTreeMap::new();
        for ((_, name), (r, rep, mm)) in wanted.into_iter().zip(results) {
            self.log_reports(rep);
            out.hash_mismatches.extend(mm);
            fetched.insert(name, r);
        }
        for e in &index.children {
            if let Some(p) = prev.entries.get(&e.name).filter(|_| reuse(e)) {
                t.order.push(e.name.clone());
                t.entries.insert(e.name.clone(), Entry { hints: e.hints, inactive: false, force_schema: false, ..p.clone() });
                continue;
            }
            let s = match fetched.remove(&e.name).expect("fetched above") {
                Ok(s) => s,
                // onEntrySchemaFailed (FUN_1402469a0): MissingFileError (7, a 404) goes to
                // onEntrySchemaMissing (FUN_140246450), which reports SchemaMissing with
                // "previous={}, server={}". With a previous record (and no IgnorePreviousHash,
                // which rmclient never sets) it clears the entry's and its files' previous and
                // server hashes, reports SchemaReupload "Forced reupload of schema (...)", and
                // the run goes on; without one it logs the rollback and fails the run through
                // onNetworkJobFailed, as every other schema error does.
                Err(err) if matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MissingFile)) => {
                    use crate::sync_report::{Kind, error, info};
                    log::warn!("Missing schema for {}", e.name);
                    let pv = prev.entries.get(&e.name).map(|p| p.hash.clone()).filter(|h| !h.is_empty());
                    // An unset previous hash prints as "" (inferred: the formatter's output for
                    // an unset hash was not read).
                    let detail = format!("previous={}, server={}", pv.as_deref().unwrap_or(""), e.hash);
                    self.reports.log(Kind::Error(error::SCHEMA_MISSING), &e.name, detail.clone());
                    if pv.is_none() {
                        log::warn!("Schema not found for {}, but node does NOT exist in previous. Rollback", e.name);
                        return Err(err);
                    }
                    log::info!("Schema not found for {}, reset prev && server hash to force upload", e.name);
                    self.reports.log(Kind::Info(info::SCHEMA_REUPLOAD), &e.name, format!("Forced reupload of schema ({detail})"));
                    t.forced.insert(e.name.clone());
                    continue;
                }
                // Any other error goes to onNetworkJobFailed (FUN_140203920). ErrorCode 11, a
                // 402 (InactiveEntryEncountered), does not stop the run: case 0xb calls
                // releaseEntryLock (FUN_140231f20), which finds the entry not locked yet (only
                // the local tree builder's beginEntry locks) and only logs, then marks the node
                // 0x40, and FUN_1402497a0 takes the job off the pending schema set. The node
                // keeps the index line's hash, and its files keep only their previous hashes.
                // rmclient rolls the entry back and marks it INACTIVE in the run below, in
                // either mode (docs/traces/inactive.md 3.7; UX-FIX in Full, see there).
                Err(err) if is_inactive_error(&err) => {
                    log::info!("Inactive entry encountered for '{}.docSchema'", e.name);
                    t.order.push(e.name.clone());
                    let version = prev.entries.get(&e.name).map_or(3, |p| p.version);
                    t.entries.insert(e.name.clone(), Entry { hash: e.hash.clone(), version, hints: e.hints, files: Vec::new(), inactive: false, force_schema: false });
                    t.inactive_lines.insert(e.name.clone(), e.clone());
                    continue;
                }
                Err(err) => return Err(err),
            };
            t.order.push(e.name.clone());
            let mut files = Vec::new();
            for f in &s.children {
                safe_name(&f.name)?;
                files.push(FileRec { name: f.name.clone(), hash: f.hash.clone(), size: f.size, hints: f.hints });
            }
            t.entries.insert(e.name.clone(), Entry { hash: e.hash.clone(), version: s.version, hints: e.hints, files, inactive: false, force_schema: false });
        }
        Ok(t)
    }

    /// RequestMissingHashes (state 4; request-missing-hashes.cpp FUN_1401f77f0): hashes the
    /// server says it lacks. GET /sync/v3/missing when the root reply had hasMissingHashes
    /// (DownloadMissingHashesJob FUN_1402b0460), and POST /sync/v3/check-files on a logout run
    /// for every server entry with reason Logout ("Logout request - checking {} entries"). Only
    /// LogoutHandler::checkReadyForLogout asks for a logout run, and the desktop never calls it
    /// (docs/traces/sync-cloud.md row 12), so rmclient keeps this for the shared engine only.
    /// Reason Archive goes only to the request's archive set (+0x20), which on desktop nothing
    /// fills (Library::requestEntryLocality has no caller), so an entry sync sends none
    /// (docs/traces/sync-cloud.md row 3). Per
    /// entry (addCheckMissingHashJobsForEntry FUN_1401f7ed0, FUN_1401fa740) `files` is the
    /// entry schema's server hash, then each of its files' server hashes, in jobs of at most
    /// 500 (FUN_1402af670: a job holding 500 is sent and a new one started); `filename` is the
    /// entry id. Both replies need x-goog-hash.
    async fn missing_hashes(&mut self, server: &ServerTree, req: &Request) -> Result<BTreeSet<String>> {
        let mut missing = BTreeSet::new();
        if server.has_missing {
            let r = self.t.send(Method::GET, "/sync/v3/missing", None, &[], None).await?;
            if !r.ok() {
                return Err(r.error().into());
            }
            verify_goog_hash(&r.headers, &r.body)?;
            let v: Value = serde_json::from_slice(&r.body)?;
            missing.extend(v["hashes"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_ascii_lowercase));
        }
        let (ids, reason) = if req.logout {
            log::info!("Logout request - checking {} entries", server.order.len());
            (server.order.clone(), "Logout")
        } else {
            (Vec::new(), "Archive")
        };
        {
            for id in &ids {
                let Some(e) = server.entries.get(id) else {
                    log::info!("Entry {id} not in server - nothing to check");
                    continue;
                };
                let hashes: Vec<&str> = std::iter::once(e.hash.as_str()).chain(e.files.iter().map(|f| f.hash.as_str())).filter(|h| !h.is_empty()).collect();
                for files in hashes.chunks(500) {
                    let body = crate::content::qt_json(&serde_json::json!({"files": files, "filename": id, "reason": reason}));
                    let ct = [("content-type", "application/json".to_owned())];
                    let r = self.t.send(Method::POST, "/sync/v3/check-files", None, &ct, Some(body)).await?;
                    if !r.ok() {
                        return Err(r.error().into());
                    }
                    verify_goog_hash(&r.headers, &r.body)?;
                    let v: Value = serde_json::from_slice(&r.body)?;
                    missing.extend(v["missingFiles"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_ascii_lowercase));
                }
            }
        }
        Ok(missing)
    }

    /// The local hash of a library file, or None if it does not exist.
    fn local_hash(&self, cache: &mut BTreeMap<String, (u64, i128, String)>, name: &str) -> Result<Option<(String, u64)>> {
        safe_name(name)?;
        let p = self.library.join(name);
        let Ok(m) = std::fs::metadata(&p) else {
            cache.remove(name);
            return Ok(None);
        };
        if !m.is_file() {
            return Ok(None);
        }
        let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i128);
        if let Some((size, t, h)) = cache.get(name)
            && *size == m.len()
            && *t == mtime
        {
            return Ok(Some((h.clone(), *size)));
        }
        let h = hex::encode(Sha256::digest(std::fs::read(&p)?));
        cache.insert(name.to_owned(), (m.len(), mtime, h.clone()));
        Ok(Some((h, m.len())))
    }

    fn entry_files(&self, id: &str) -> Vec<String> {
        entry_files(&self.library, id)
    }

    /// Entries that exist only locally: `<uuid>.metadata` files the trees do not know.
    fn local_only(&self, known: &BTreeMap<&str, ()>) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.library)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.file_name().to_str()?.strip_suffix(".metadata").map(str::to_owned))
            .filter(|id| uuid::Uuid::parse_str(id).is_ok() && !known.contains_key(id.as_str()))
            .collect();
        v.sort();
        v
    }

    /// One run. Retries from the start when another device moved the root first (412,
    /// "Root Hash Upload failed, requesting resync").
    pub async fn run(&mut self, user: &str) -> Result<Outcome> {
        self.run_with(user, &Request::default()).await
    }

    /// A run for a request: entry ids or the logout flag change only which check-files go out
    /// (missing_hashes). The app syncs only the requested entries; rmclient runs in full.
    pub async fn run_with(&mut self, user: &str, req: &Request) -> Result<Outcome> {
        let r = self.run_retrying(user, req).await;
        // Synchronizer::cleanup (FUN_1401ce620) calls sendReports after every run.
        self.reports.info.result = status_name(&r);
        let info = self.reports.info.clone();
        if let Some(body) = self.reports.take_body(&info) {
            let status = self.t.post_report(body).await;
            self.reports.reply(status);
        }
        r
    }

    async fn run_retrying(&mut self, user: &str, req: &Request) -> Result<Outcome> {
        let mut tries = 0;
        loop {
            match self.run_once(user, req).await {
                Err(e) if tries < 3 && e.downcast_ref::<SyncError>() == Some(&SyncError::RootHashGenerationMismatch) => {
                    log::info!("Root Hash Upload failed, requesting resync");
                    tries += 1;
                }
                Err(e) if tries < 3 && e.downcast_ref::<ChangedDuringSync>().is_some() => {
                    log::info!("{e}, starting over");
                    tries += 1;
                }
                r => return r,
            }
        }
    }

    async fn run_once(&mut self, user: &str, req: &Request) -> Result<Outcome> {
        let flag = self.t.auth.lock().await.user.as_ref().map_or(ProtocolFlag::None, crate::api::UserToken::protocol_flag);
        // No helper exists for None: the app never syncs ("m_config.protocolFlag !=
        // ProtocolFlag::None").
        ensure!(flag != ProtocolFlag::None, "no sync protocol in the user token's scopes");
        // setupBatch (FUN_1401cb8f0): the batch's start time, which SavePreviousTree writes as
        // the tree's lastSyncTimestamp (synchronizer +0xe0, sync-reports.md).
        let batch_start = crate::sync_report::now_ms();
        // gentree LoadPreviousTreeAction, the run's first action, sets the sync phase to 1, so
        // progressCounts.state reads "Syncing" from here on.
        self.progress.reset();
        self.progress.emit(self.t.session.throttled());
        let (mut prev, loaded) = Tree::load(&self.tree_file, user);
        let had_tree = loaded.is_ok();
        // LoadPreviousTree (FUN_140280eb0): a failed load reports MissingTreeFile when there is
        // no file, else UnableToLoadTree, with "{}" of the load error (rmclient's own text).
        if let Err(e) = &loaded {
            use crate::sync_report::{Kind, error, info};
            let kind = if self.tree_file.exists() { Kind::Error(error::UNABLE_TO_LOAD_TREE) } else { Kind::Info(info::MISSING_TREE_FILE) };
            self.reports.log(kind, ".tree", e.clone());
        }
        // ReportInfo's snapshot of the previous tree (FUN_1401c9170). loadedTreeVersion is the
        // app's .tree format version, 8 (state-tree.cpp); rmclient's own tree stands in for it.
        self.reports.info = crate::sync_report::ReportInfo {
            loaded_generation: if had_tree { prev.generation } else { 0 },
            last_sync_time: if had_tree { prev.last_sync } else { 0 },
            loaded_tree_version: if had_tree { 8 } else { 0 },
            schema_version: 3,
            minimal_sync: !req.entries.is_empty(),
            ..Default::default()
        };
        if !had_tree {
            // cleanupFilesystem: a library with no tree for this user is someone else's.
            clear_library(&self.library)?;
        }
        std::fs::create_dir_all(&self.library)?;
        let mut out = Outcome::default();
        let mut server = self.server_tree(&prev, &mut out).await?;
        // The saved tree's ForceSchemaUpload marks (markSchemaViolatingEntries in an earlier
        // run) join checkSchemaDownloadNeeded's: the entry's files are rehashed and its schema
        // goes up (FUN_1402cf690, the 0x8009 gate in TransfersAndRemoval FUN_140274ab0).
        for (id, e) in &prev.entries {
            if e.force_schema {
                server.force_schema.insert(id.clone());
            }
        }
        let server = server;
        let missing = self.missing_hashes(&server, req).await?;
        let client_version = server.schema.max(3);
        self.reports.info.schema_version = client_version;

        // Every entry the server, the previous tree or the library knows; the root index is
        // sorted by id when it is written (docs/traces/sync-cloud.md rows 5 and 6).
        let mut ids: Vec<String> = server.order.clone();
        ids.extend(prev.order.iter().filter(|i| !server.entries.contains_key(*i)).cloned());
        let known: BTreeMap<&str, ()> = ids.iter().map(|i| (i.as_str(), ())).collect();
        let local_new = self.local_only(&known);
        ids.extend(local_new);

        let mut cache = std::mem::take(&mut prev.cache);
        // onServerRootHashAvailable (FUN_140208330): a value in the root reply replaces the
        // stored one; None until the cloud sends one.
        let dia = match server.deleted_immutable_action {
            Some(v) if v != prev.deleted_immutable_action => {
                log::info!("cloud signalled deletedImmutableAction change: {} -> {v}", prev.deleted_immutable_action);
                v
            }
            _ => prev.deleted_immutable_action,
        };
        let mut final_entries: Vec<(String, Entry)> = Vec::new();
        // final_entries as the tree records them after an upload (conflicts marked, see below).
        let mut tree_entries: Vec<(String, Entry)> = Vec::new();
        // Tombstones of removals this run sends to the server, cleared once the root moved
        // (removeTombstones FUN_140283ea0, "Removing tombstone for {}").
        let mut tombstones: Vec<String> = Vec::new();
        let mut kept_entries: Vec<(String, Entry)> = Vec::new();
        // Each upload with the rm-parent-hash it carries and whether it recovers a hash the
        // server lacks (rm-recovered-missing-hash).
        let mut uploads: Vec<(FileRec, Option<String>, bool)> = Vec::new();
        let mut schema_uploads: Vec<(String, String, String, bool)> = Vec::new();
        // Entries whose final hash differs from the server's with no schema upload this run:
        // markSchemaViolatingEntries rolls them back when the root goes up.
        let mut violations: Vec<Violation> = Vec::new();
        // Any entry marked Rollback this run: SavePreviousTree then rehashes the saved root
        // (Tree::rehash_root).
        let mut rolled_back = false;
        // progressCounts.scheduled (FUN_140273f80): the entries this run changes on either
        // side, counted before the transfers. The app counts entries with a file marked for
        // upload or download, or whose final hash differs from the server's; rmclient counts
        // entries whose server hash moved or whose local files differ from the last run, which
        // is the same set except where resolution ends in no change (a rollback, a conflict
        // resolved to the server's copy with nothing to fetch).
        // The app schedules every transfer job of the run before any finishes, so its byte total
        // is the whole run's from the start. rmclient estimates each entry's bytes here (a file
        // whose server and local hashes differ: an upload when only the local side moved since
        // the last run, else a download) and swaps in the real figure when the transfer starts.
        // Outside Limited mode an entry still marked INACTIVE has its files hashed again rather
        // than taken from the saved hashes (docs/traces/inactive.md, Full mode).
        if flag != ProtocolFlag::Limited {
            for id in ids.iter().filter(|id| prev.entries.get(*id).is_some_and(|e| e.inactive)) {
                for n in self.entry_files(id) {
                    cache.remove(&n);
                }
            }
        }
        // FUN_1402cf690 (local tree builder): "Entry {} is marked ForceSchemaUpload, file {} will
        // be rehashed".
        for id in &server.force_schema {
            for n in self.entry_files(id) {
                log::info!("Entry {id} is marked ForceSchemaUpload, file {n} will be rehashed");
                cache.remove(&n);
            }
        }
        let mut changed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut est_down: BTreeMap<String, u64> = BTreeMap::new();
        let mut est_up = 0u64;
        for id in &ids {
            let (s, p) = (server.entries.get(id), if server.forced.contains(id) { None } else { prev.entries.get(id) });
            let server_moved = s.map(|e| e.hash.as_str()) != p.map(|e| e.hash.as_str());
            let mut local: BTreeMap<String, (String, u64)> = BTreeMap::new();
            for n in self.entry_files(id) {
                if let Some(h) = self.local_hash(&mut cache, &n)? {
                    local.insert(n, h);
                }
            }
            let before: BTreeMap<&str, &str> = p.map(|e| e.files.iter().map(|f| (f.name.as_str(), f.hash.as_str())).collect()).unwrap_or_default();
            let local_moved = local.len() != before.len() || local.iter().any(|(n, (h, _))| before.get(n.as_str()) != Some(&h.as_str()));
            if !(server_moved || local_moved) {
                continue;
            }
            changed.insert(id.clone());
            for (n, (h, size)) in &local {
                let sv = s.and_then(|e| e.get(n)).map(|f| f.hash.as_str());
                if sv != Some(h.as_str()) && sv == before.get(n.as_str()).copied() {
                    est_up += size;
                }
            }
            if let Some(e) = s {
                let down: u64 = e.files.iter().filter(|f| local.get(&f.name).map(|l| l.0.as_str()) != Some(f.hash.as_str()) && before.get(f.name.as_str()) != Some(&f.hash.as_str())).map(|f| f.size).sum();
                est_down.insert(id.clone(), down);
            }
        }
        self.progress.total = est_down.values().sum::<u64>() + est_up;
        self.progress.c.scheduled = changed.len() as u32;
        self.progress.emit(self.t.session.throttled());
        // Each scheduled entry counts toward `transferred` once, when its turn below ends (its
        // downloads done, or a removal or rollback with nothing to fetch), or for entries with
        // uploads after the upload phase.
        let mut upload_entries = 0u32;
        for id in &ids {
            let uploads_before = uploads.len();
            let s = server.entries.get(id);
            let p = if server.forced.contains(id) { None } else { prev.entries.get(id) };
            // Its schema answered 402 in BuildServerTree (server_tree): the node is marked 0x40
            // and keeps the index line's hash, with no server hash on any file. The root keeps
            // the server's line, the saved tree the previous record, marked INACTIVE (cleared at
            // save outside Limited, as for any 402). In Limited the app's local tree step rolls
            // it back too (isInactive, FUN_14025d730), so this is the app's behaviour.
            // UX-FIX(FUN_1402469a0): in Full the app's local builder visits the entry as usual
            // and each file resolves against an empty server side: unchanged ones are removed
            // locally (rule 4), changed and new ones uploaded (rule 1, whose blob PUT the cloud
            // presumably answers 402 again), and an entry left all ForLocalRemove takes the
            // server's line (FUN_1402ba890), so the next run reuses that record and never
            // fetches the schema again: a 402 on a schema GET deletes the document's files
            // here. rmclient rolls back instead, so the files stay and the next run asks for
            // the schema again, a GET the app sends whenever a line changes.
            if server.inactive_lines.contains_key(id) {
                log::info!(" - entry {id} answered 402 on its schema, rolled back and marked inactive");
                roll_back(id, s, Some(inactive_record(p, s)), &mut final_entries, &mut tree_entries, &mut kept_entries);
                rolled_back = true;
                if changed.remove(id) {
                    self.progress.finish(1, self.t.session.throttled());
                }
                continue;
            }
            // beginEntry (local-tree-builder.cpp FUN_1402d0490): an entry whose folder holds a
            // `*.staleresources` file (FUN_140840700, regular files only) is not locked, reports
            // syncinfo:StaleResourceMarker and is marked Rollback (0x100), so the root lists the
            // server's record and the saved tree the previous one (roll_back). The app reports it
            // while building the local tree, before any resolution report; rmclient reports it
            // here, in entry order. It is the first test of beginEntry (0x1402d05d7, before the
            // lock and the tombstone deletion), so a stale document keeps its resource
            // tombstones. Whether the app tests inactivity before or after it was not traced.
            if has_stale_resources(&self.library, id) {
                log::info!("uuid {id} has stale resources - skip locking");
                self.reports.log(crate::sync_report::Kind::Info(crate::sync_report::info::STALE_RESOURCE_MARKER), id, "Document has stale resources and will be rolled back".to_string());
                roll_back(id, s, (p.is_some() || s.is_some()).then(|| rollback_record(p, s)), &mut final_entries, &mut tree_entries, &mut kept_entries);
                rolled_back = true;
                if changed.remove(id) {
                    self.progress.finish(1, self.t.session.throttled());
                }
                continue;
            }
            // beginEntry's lock (the local tree builder's lock callback, FUN_140269710 ->
            // EntryLocker::tryLockChecked FUN_14026eb70, entry-locker.cpp): an entry with both
            // `<id>.failure` (FUN_140840b10, suffix 0x140c96070) and `<id>.metadata` is not
            // locked ("document {} has failure, not locking", warning), and an entry beginEntry
            // cannot lock is marked Rollback (0x1402d0b8d) with no report, as the stale one
            // above. The library load writes `.failure` for an entry with a `.remote` conflict
            // copy (library.rs). rmclient has no lock files, so the rest of tryLockChecked (the
            // `<id>.lock` QLockFile, the lock count) has no counterpart.
            if self.library.join(format!("{id}.failure")).exists() && self.library.join(format!("{id}.metadata")).exists() {
                log::warn!("document {id} has failure, not locking");
                roll_back(id, s, (p.is_some() || s.is_some()).then(|| rollback_record(p, s)), &mut final_entries, &mut tree_entries, &mut kept_entries);
                rolled_back = true;
                if changed.remove(id) {
                    self.progress.finish(1, self.t.session.throttled());
                }
                continue;
            }
            // Names in schema order: the server's, then the previous tree's, then files the
            // entry has locally that neither lists.
            let scanned = self.entry_files(id);
            // beginEntry (FUN_1402d0490): findResourcesForPage lists each page's `*.tombstone`
            // files with its resources (FUN_1408406c0, concatenated by FUN_1402d5c00); none
            // goes into the local tree, and one whose resource the entry's node has no server
            // record of (no such child, or +0x40 unset) is deleted.
            for res in resource_tombstones(&self.library, id) {
                if !s.is_some_and(|e| e.files.iter().any(|f| f.name == res)) {
                    let t = tombstone_name(&res);
                    log::info!("Delete tombstone marker {t}");
                    if let Err(e) = std::fs::remove_file(self.library.join(&t)) {
                        log::warn!("Failed to remove tombstone marker {t:?}: {e}");
                    }
                }
            }
            let mut names: Vec<String> = Vec::new();
            for e in [s, p].into_iter().flatten() {
                for f in &e.files {
                    if !names.contains(&f.name) {
                        names.push(f.name.clone());
                    }
                }
            }
            for extra in &scanned {
                if !names.contains(extra) {
                    names.push(extra.clone());
                }
            }
            // The app's local tree holds only what findFilesInEntry finds, so a file outside the
            // scan counts as absent locally even when it is on disk: once the previous tree has
            // it, it is removed on the server, or downloaded again if it is a resource.
            let mut local: BTreeMap<String, (String, u64)> = BTreeMap::new();
            for n in names.iter().filter(|n| scanned.contains(n)) {
                if let Some(h) = self.local_hash(&mut cache, n)? {
                    local.insert(n.clone(), h);
                }
            }
            let entry_tomb = self.library.join(tombstone_name(id)).is_file();
            // MissingUpstream (0x800): the server nodes whose hash the cloud says it lacks
            // (FUN_1401f9370, " - found missing hash in server entry {}"). An entry with the mark
            // on itself or a file sends no rm-parent-hash (FUN_1401e9b30).
            let entry_missing = s.is_some_and(|e| missing.contains(&e.hash));
            let any_missing = entry_missing || s.is_some_and(|e| e.files.iter().any(|f| missing.contains(&f.hash)));
            if entry_missing {
                log::info!(" - found missing hash in server entry {id}.docSchema");
            }
            let parent = if any_missing || flag != ProtocolFlag::Limited { None } else { parent_hash(&self.library, id, s) };
            // Node::isInactive (FUN_1401e9af0): Limited, INACTIVE, and no MissingUpstream. The
            // local tree step marks such an entry Rollback: the root keeps the server's hash,
            // nothing is transferred, and the saved tree keeps the previous record.
            if flag == ProtocolFlag::Limited && p.is_some_and(|e| e.inactive) && !any_missing {
                log::info!(" - entry {id} is inactive, rolled back");
                roll_back(id, s, Some(inactive_record(p, s)), &mut final_entries, &mut tree_entries, &mut kept_entries);
                rolled_back = true;
                if changed.remove(id) {
                    self.progress.finish(1, self.t.session.throttled());
                }
                continue;
            }
            let mut recover = entry_missing;
            let local_entry = local.contains_key(&format!("{id}.metadata"));
            // checkFileIntegrity (FUN_14025eef0): the entry's .pdf or .epub, synced before, is
            // gone locally while the entry is still there. Each value first reports
            // syncerror:ImmutableFileDeleted with the policy number as the detail.
            let missing_immutable = if local_entry {
                p.into_iter().flat_map(|e| &e.files).map(|f| &f.name).find(|n| (n.ends_with(".pdf") || n.ends_with(".epub")) && !n.contains('/') && !local.contains_key(*n)).cloned()
            } else {
                None
            };
            let mut force_download: Option<String> = None;
            if let Some(f) = &missing_immutable {
                self.reports.log(crate::sync_report::Kind::Error(crate::sync_report::error::IMMUTABLE_FILE_DELETED), f, dia.to_string());
                match dia {
                    1 | 2 => {
                        // 1 FailEntry: " - failing entry since file {} is missing", error
                        // "Missing file:{}" for the entry; that the rest of the run goes on and
                        // the entry is left as the server has it is inferred. 2 Rollback: the
                        // entry is marked 0x100, so the root lists the server's record and the
                        // saved tree the previous one (roll_back).
                        if dia == 1 {
                            log::info!(" - failing entry since file {f} is missing");
                            if let Some(e) = s {
                                final_entries.push((id.clone(), e.clone()));
                                tree_entries.push((id.clone(), e.clone()));
                                kept_entries.push((id.clone(), e.clone()));
                            }
                        } else {
                            log::info!(" - rollback entry due to missing file:{f}");
                            roll_back(id, s, (p.is_some() || s.is_some()).then(|| rollback_record(p, s)), &mut final_entries, &mut tree_entries, &mut kept_entries);
                            rolled_back = true;
                        }
                        if changed.remove(id) {
                            self.progress.finish(1, self.t.session.throttled());
                        }
                        continue;
                    }
                    3 => {
                        log::info!(" - force download of missing file:{f}");
                        force_download = Some(f.clone());
                    }
                    _ => {}
                }
            }
            // Each file's page: the last .rm before it in name order. The app takes the last .rm
            // before it in the node's child order, and every child, from either side, is
            // inserted by a lower_bound on its name (FUN_14029d780, FUN_14029d960;
            // ../cloud/docs/api/sync.md, Child order), so that is name order.
            let pages: BTreeMap<&str, Option<&str>> = {
                let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
                sorted.sort_unstable();
                let mut last = None;
                sorted
                    .into_iter()
                    .map(|n| {
                        let page = last;
                        if n.ends_with(".rm") {
                            last = Some(n);
                        }
                        (n, page)
                    })
                    .collect()
            };
            let mut resource_reports: Vec<(u8, String, &str)> = Vec::new();
            let mut stale_pages: Vec<&str> = Vec::new();
            let resolve_one = |n: &str| {
                let tomb = self.library.join(tombstone_name(n)).is_file();
                let (sv, lv, pv) = (s.and_then(|e| e.get(n)).map(|f| f.hash.as_str()), local.get(n).map(|l| l.0.as_str()), p.and_then(|e| e.get(n)).map(|f| f.hash.as_str()));
                (tomb, sv, lv, pv)
            };
            // Each page's own resolution, which its resources read (page node flags).
            let page_res: BTreeMap<&str, Res> = names
                .iter()
                .filter(|n| n.ends_with(".rm"))
                .map(|n| {
                    let (tomb, sv, lv, pv) = resolve_one(n);
                    (n.as_str(), resolve_full(n, pages[n.as_str()], sv, lv, pv, tomb, None).res)
                })
                .collect();
            let mut res: Vec<(String, Res)> = names
                .iter()
                .map(|n| {
                    let (tomb, sv, lv, pv) = resolve_one(n);
                    let page = pages[n.as_str()];
                    let r = resolve_full(n, page, sv, lv, pv, tomb, page.and_then(|p| page_res.get(p).copied()));
                    if let Some(rep) = r.report {
                        resource_reports.push((rep.0, n.clone(), rep.1));
                    }
                    if r.stale_page && let Some(p) = page {
                        stale_pages.push(p);
                    }
                    (n.clone(), r.res)
                })
                .collect();
            // checkImageDeletion writes the page's marker before its report (0x1402b7896); no
            // sync step clears it, so the entry rolls back on later runs until the library-load
            // cleanup (page-edits.md 10).
            for p in stale_pages {
                crate::pageedit::set_stale_marker(&self.library, p.strip_suffix(".rm").unwrap_or(p));
            }
            for (kind, n, detail) in resource_reports {
                self.reports.log(crate::sync_report::Kind::Error(kind), &n, detail);
            }
            let sides: Vec<FileSides> = names
                .iter()
                .map(|n| FileSides { server: s.is_some_and(|e| e.get(n).is_some()), local: local.contains_key(n) })
                .collect();
            // FUN_1402b7ce0: a file marked ForceDownload (0x2000) that the server has is
            // downloaded, whatever the hashes say.
            if let Some(f) = &force_download
                && s.is_some_and(|e| e.get(f).is_some())
                && let Some((_, r)) = res.iter_mut().find(|(n, _)| n == f)
            {
                *r = Res::Download;
            }
            if let Some(n) = override_entry(id, p.is_some(), s.is_some(), local_entry, entry_tomb, &sides, &mut res) {
                // undeleteEntryWithoutTombstone FUN_1402b8460 (resolve-tree-helper.cpp:311).
                self.reports.log(crate::sync_report::Kind::Info(crate::sync_report::info::UNDELETE_REMOVAL_WITHOUT_TOMBSTONE), id, format!("entry has {n} files to download"));
            }
            for (n, r) in &res {
                if *r == Res::RemoveOnServer {
                    if n.ends_with(".metadata") && !entry_tomb {
                        log::warn!("Deleting {n} without a tombstone {}", tombstone_name(id));
                    }
                    let t = if n.ends_with(".metadata") { tombstone_name(id) } else { tombstone_name(n) };
                    tombstones.push(t);
                }
            }

            // One slot per file, in schema order, for the entry's files after this run and for
            // what the server holds after this run's downloads (the tree when nothing is
            // uploaded).
            let mut final_slots: Vec<Option<FileRec>> = vec![None; res.len()];
            let mut server_slots: Vec<Option<FileRec>> = vec![None; res.len()];
            // A .content conflict is resolved after the entry's other files, so the page check
            // sees this run's .rm downloads (the app resolves conflicts once every transfer of
            // the entry is in place, docs/traces/sync-cloud.md row 4).
            let content_conflict = |i: &usize| res[*i].1 == Res::Conflict && res[*i].0.ends_with(".content");
            let mut order: Vec<usize> = (0..res.len()).filter(|i| !content_conflict(i)).collect();
            order.extend((0..res.len()).filter(content_conflict));
            // The entry's downloads, fetched up to the job limit at once, then used in order. The
            // app's queue spans the whole run; rmclient's spans one entry.
            let need: Vec<Child> = order
                .iter()
                .filter(|&&i| matches!(res[i].1, Res::Download | Res::Conflict))
                .filter_map(|&i| s.and_then(|e| e.get(&res[i].0)))
                .map(|f| Child { hash: f.hash.clone(), hints: f.hints, name: f.name.clone(), subfiles: 0, size: f.size })
                .collect();
            // Every job's report messages are logged as it ends, even when an earlier file's
            // failure ends the run before its blob is used.
            let mut prefetched: BTreeMap<String, Result<Vec<u8>>> = BTreeMap::new();
            self.progress.total = self.progress.total - est_down.remove(id).unwrap_or(0) + need.iter().map(|c| c.size).sum::<u64>();
            for (c, (r, rep)) in need.iter().zip(fetch_blobs(&self.t, need.clone()).await) {
                self.log_reports(rep);
                if r.is_ok() {
                    self.progress.done += c.size;
                }
                prefetched.insert(c.name.clone(), r);
            }
            // A 402 on one of the entry's downloads (ErrorCode 11, onNetworkJobFailed case 0xb):
            // the entry's lock is released, it is rolled back and marked INACTIVE, and the run
            // goes on with no report.
            if prefetched.values().any(|r| r.as_ref().is_err_and(is_inactive_error)) {
                log::info!(" - entry {id} answered 402, rolled back and marked inactive");
                roll_back(id, s, Some(inactive_record(p, s)), &mut final_entries, &mut tree_entries, &mut kept_entries);
                rolled_back = true;
                if changed.remove(id) {
                    self.progress.finish(1, self.t.session.throttled());
                }
                continue;
            }
            // removeLocalFiles (FUN_1402740a0) runs before the entry's transfers: resources go
            // through softDeleteEntryResources, in name order.
            let soft: Vec<&str> = res.iter().filter(|(n, r)| *r == Res::RemoveLocally && is_resource(n)).map(|(n, _)| n.as_str()).collect();
            if !soft.is_empty() {
                let gone = soft_delete_entry_resources(&self.library, id, &soft);
                if !gone.is_empty() {
                    match out.deleted.iter_mut().find(|(e, _)| e == id) {
                        Some((_, v)) => v.extend(gone),
                        None => out.deleted.push((id.clone(), gone)),
                    }
                }
            }
            // removeLocalFiles' tail: when nothing in the entry keeps a final hash (handleResolution
            // sets one for Upload, Download, Either and Conflict only; inferred mapping), the
            // directory table at 0x141013620 goes, recursively, then `<id>.cloudarchive`.
            if res.iter().any(|(_, r)| *r == Res::RemoveLocally) && res.iter().all(|(_, r)| matches!(r, Res::RemoveLocally | Res::RemoveOnServer | Res::Gone)) {
                remove_entry_dirs(&self.library, id);
            }
            // onEntryUpdate reads the cover page's coverPageInfo before it reloads a document
            // that was already in the library (FUN_140135fe0, call at 0x140136563).
            let cover_before = local_entry.then(|| crate::thumbs::cover_info(&self.library, id));
            // The files' markers as handleResolution (FUN_1402b9210) sets them, ORed into the
            // entry within PropagationMask 0x807f (FUN_1402b8e70): ForUpload 1, ForDownload 2,
            // ForLocalRemove 4, ForServerRemove 8, Conflict 0x22, the size fix-up 0x8010.
            let mut marks: u32 = 0;
            for i in order {
                let (n, r) = &res[i];
                let sf = s.and_then(|e| e.get(n));
                let pf = p.and_then(|e| e.get(n));
                let lf = local.get(n).map(|(h, size)| FileRec { name: n.clone(), hash: h.clone(), size: *size, hints: sf.or(pf).map_or(0, |f| f.hints) });
                let (final_slot, server_slot) = (&mut final_slots[i], &mut server_slots[i]);
                match r {
                    Res::Gone => {}
                    Res::Either => {
                        // A missing server hash whose local copy is the same file is marked
                        // ForUpload, with its entry (FUN_14025c640, FUN_140262f00), and goes up
                        // again with rm-recovered-missing-hash.
                        if let (Some(f), Some(l)) = (sf, &lf)
                            && missing.contains(&f.hash)
                            && l.hash == f.hash
                        {
                            log::info!(" - found missing hash in server entry {n}");
                            uploads.push((l.clone(), None, true));
                            recover = true;
                            marks |= 1;
                        }
                        *final_slot = sf.cloned();
                        *server_slot = sf.cloned();
                        // handleResolution (FUN_1402b9210, gate FUN_1402b9160): for Either the
                        // final record is the local one; when its hash equals the server's but
                        // the sizes differ, the size on disk wins (the server's when it reads
                        // 0), the file is marked 0x8010 and so its entry's schema goes up with
                        // that size. The file itself is not sent.
                        if let (Some(f), Some(l)) = (sf, &lf)
                            && l.hash == f.hash
                            && l.size != f.size
                        {
                            let disk = std::fs::metadata(self.library.join(n)).map_or(0, |m| m.len());
                            let forced = if disk == 0 {
                                log::warn!("Cannot retrieve local file size for file {n:?}. Using serverHash value");
                                f.size
                            } else {
                                disk
                            };
                            log::warn!("File {n}, final={}=={}==server={} (resolution=3), but file size differs! Size set to {forced}", l.hash, l.hash, f.hash);
                            self.reports.log(
                                crate::sync_report::Kind::Error(crate::sync_report::error::SCHEMA_MISMATCH_SIZE),
                                n,
                                format!("finalHash size differs from local/server for same hash (sizes: final={}, local={}, server={}, forced={forced}; hash={})", l.size, l.size, f.size, f.hash),
                            );
                            *final_slot = Some(FileRec { size: forced, ..l.clone() });
                            marks |= 0x8010;
                        }
                    }
                    Res::Upload => {
                        let f = lf.clone().unwrap();
                        log::info!(" - resolve: upload needed: {n}");
                        marks |= 1;
                        uploads.push((f.clone(), parent.clone(), sf.is_some_and(|f| missing.contains(&f.hash))));
                        *final_slot = Some(f);
                        *server_slot = sf.cloned();
                    }
                    // A conflict on a file with no CRDT merge: the app downloads the server's copy
                    // as <file>.remote and resolves with choice 2, Theirs (onEntryUpdate
                    // FUN_140135fe0 at 1401362b6); the .metadata resolver (metadata-resolver.cpp,
                    // FUN_140131b90) keeps any choice but Ours, and processSyncConflict moves
                    // the .remote copy over the local file. So the server's copy wins.
                    Res::Conflict if !crdt_merged(n) => {
                        let f = sf.cloned().unwrap();
                        log::warn!(" - resolve: conflict in file: {n}, taking the server's copy");
                        marks |= 0x22;
                        out.conflicts.push(n.clone());
                        let data = self.take_blob(&mut prefetched, &f.name)?;
                        write_atomic(&self.library.join(n), &data)?;
                        cache.remove(n);
                        out.files_fetched += 1;
                        *final_slot = Some(f.clone());
                        *server_slot = Some(f);
                    }
                    Res::Download => {
                        let f = sf.cloned().unwrap();
                        log::info!(" - resolve: download needed: {n}");
                        marks |= 2;
                        let data = self.take_blob(&mut prefetched, &f.name)?;
                        write_atomic(&self.library.join(n), &data)?;
                        cache.remove(n);
                        out.files_fetched += 1;
                        *final_slot = Some(f.clone());
                        *server_slot = Some(f);
                    }
                    Res::RemoveLocally => {
                        log::info!(" - resolve: remove locally: {n}");
                        marks |= 4;
                        // A resource was soft-deleted above. Another file is removed; a failure
                        // is logged and the run goes on (transfers-and-removal.cpp:272).
                        if !is_resource(n) {
                            match remove_file(&self.library, n) {
                                Err(e) => log::warn!("Failed to remove file: {n}: {e:#}"),
                                // pathDeleted (FUN_1401c03c0) follows each removal.
                                Ok(()) => match out.deleted.iter_mut().find(|(e, _)| e == id) {
                                    Some((_, v)) => v.push(n.clone()),
                                    None => out.deleted.push((id.clone(), vec![n.clone()])),
                                },
                            }
                        }
                        cache.remove(n);
                        // handleResolution case 4 only marks ForLocalRemove: no final hash, so
                        // the entry's next schema leaves the file out. The server holds it until
                        // then (a resource with no page can still be on the server).
                        *server_slot = sf.cloned();
                    }
                    Res::RemoveOnServer => {
                        log::info!(" - resolve: remove on server: {n}");
                        marks |= 8;
                        *server_slot = sf.cloned();
                    }
                    Res::Conflict => {
                        log::warn!(" - resolve: conflict in file: {n}");
                        marks |= 0x22;
                        out.conflicts.push(n.clone());
                        let f = sf.cloned().unwrap();
                        // The app downloads their copy and runs the type's resolver with choice
                        // 2 preset: resolveContent for .content, the migration ID check for .rm
                        // (docs/app/content-merge.md).
                        let theirs = self.take_blob(&mut prefetched, &f.name)?;
                        out.files_fetched += 1;
                        let ours = std::fs::read(self.library.join(n))?;
                        let r = if n.ends_with(".content") {
                            content::resolve(&ours, &theirs, &self.library.join(id), content::Preset::Theirs)
                        } else {
                            pageconflict::resolve(&ours, &theirs, content::Preset::Theirs)
                        };
                        // Choices 1, 2 and 3 leave no `.remote` (processSyncConflict moves or
                        // removes it), so drop one an earlier choice 0 left.
                        if !matches!(r, content::Resolution::Unresolved) {
                            match std::fs::remove_file(self.library.join(format!("{n}.remote"))) {
                                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                                _ => {}
                            }
                        }
                        match r {
                            content::Resolution::Theirs => {
                                log::info!("Resolved choice=2 for {n}");
                                write_atomic(&self.library.join(n), &theirs)?;
                                cache.remove(n);
                                *final_slot = Some(f.clone());
                                *server_slot = Some(f);
                            }
                            // Choices 1 and 3: the node's final hash is the server's here too, so
                            // this run uploads nothing for the file; the tree records the
                            // server's hash, and the run the app asks for next uploads ours.
                            content::Resolution::Ours => {
                                log::info!("Resolved choice=1 for {n}");
                                out.sync_again = true;
                                out.again_entries.push(id.clone());
                                *final_slot = Some(f.clone());
                                *server_slot = Some(f);
                            }
                            content::Resolution::Merged(m) => {
                                log::info!("Resolved choice=3 for {n}");
                                write_atomic(&self.library.join(n), &m)?;
                                cache.remove(n);
                                out.sync_again = true;
                                out.again_entries.push(id.clone());
                                *final_slot = Some(f.clone());
                                *server_slot = Some(f);
                            }
                            other => {
                                // Choice 0, "Got a resolved conflict without a resolution":
                                // usual for .rm, whose migration IDs are mostly both 1:1.
                                // processSyncConflict leaves the downloaded copy as
                                // `<file>.remote` and the local file as it is. The node's final
                                // hash is the server's (handleResolution), the saved tree records
                                // final (FUN_1401ad9a0), and the loader drops the Conflict mark
                                // (SerializationLoadMask 0x82c0, FUN_1401a9e40), so the next run
                                // sees only a local change and uploads ours.
                                // entry_files never takes the .remote copy (.rm and .json only).
                                log::warn!(" - {n} not resolved: {other:?}");
                                write_atomic(&self.library.join(format!("{n}.remote")), &theirs)?;
                                *final_slot = Some(f.clone());
                                *server_slot = Some(f);
                            }
                        }
                    }
                }
            }
            // maybeTransfersFinished writes the `<id>.dirty` token once an entry's downloads are in
            // place (FUN_1402387a0, call at 0x14027686a, an empty file), and onEntryUpdate removes it
            // ("Failed removing dirty token for {}"): a worker store in between reads the page
            // files into its held scenes first (clearDirtyAndUpdateIfNeeded FUN_140556a00).
            let downloaded = res.iter().any(|(_, r)| matches!(r, Res::Download | Res::Conflict));
            let token = self.library.join(format!("{id}.dirty"));
            if downloaded && let Err(e) = std::fs::write(&token, b"") {
                log::warn!("Failed writing dirty token for {id}: {e}");
            }
            // documentFinished -> processUpdatedPaths -> onEntryUpdate (docs/traces/sync-cloud.md
            // row 4): with every download in place and the conflicts resolved, the updated
            // pages' thumbnails go and the cover is redrawn when needed (thumbs::entry_updated).
            // The redraw is the worker's GenerateThumbnail job, so it runs off this task. The
            // updated paths are the entry's finished downloads, each with its node's path too
            // when the download went elsewhere (maybeTransfersFinished, FUN_14021b8b0's record):
            // a conflict's copy lands as `<file>.remote` and `<file>` is listed beside it, so a
            // conflicted page is an updated page. An entry with no download gets an empty list,
            // which processUpdatedPaths skips.
            if let Some(before) = &cover_before
                && res.iter().any(|(_, r)| matches!(r, Res::Download | Res::Conflict))
            {
                let pages: Vec<String> = res
                    .iter()
                    .filter(|(_, r)| matches!(r, Res::Download | Res::Conflict))
                    .filter_map(|(n, _)| crate::thumbs::updated_page_id(n).map(String::from))
                    .collect();
                if let Some(cover) = crate::thumbs::entry_updated(&self.library, id, &pages, before) {
                    redraw_cover(&self.library, id, cover);
                }
                out.updated.push((id.clone(), pages));
            }
            if downloaded && token.exists() && std::fs::remove_file(&token).is_err() {
                log::warn!("Failed removing dirty token for {id}");
            }
            // onDocumentTransfersFinished (FUN_140204030): an entry's transfers are done; one with
            // uploads finishes after the upload phase.
            if changed.remove(id) {
                if uploads.len() > uploads_before {
                    upload_entries += 1;
                } else {
                    self.progress.finish(1, self.t.session.throttled());
                }
            }
            let final_files: Vec<FileRec> = final_slots.into_iter().flatten().collect();
            let server_files: Vec<FileRec> = server_slots.into_iter().flatten().collect();
            if s.is_some() && res.iter().any(|(_, r)| *r == Res::Download) {
                out.entries_fetched += 1;
            }
            let read_version = s.or(p).map_or(3, |e| e.version);
            let hints = s.or(p).map_or(0, |e| e.hints);
            if !server_files.is_empty() {
                let mut e = s.cloned().unwrap_or_default();
                e.files = server_files;
                kept_entries.push((id.clone(), e));
            }
            if final_files.is_empty() {
                if s.is_some() || p.is_some() {
                    out.entries_removed += 1;
                }
                continue;
            }
            // checkSchemaMigration (FUN_1402b8c40; ResolveTreeAction builds the resolver with
            // +0x18 = 0, so it always runs): an entry on both sides whose server schema version
            // is not the run's (the local tree hashes at the run's version) is marked ForUpload
            // and Rehash, so its schema is written again ("Force upload").
            let migrate = local_entry && s.is_some_and(|s| s.version != client_version);
            if migrate {
                log::info!("Entry={id} local version {client_version} != server version {}. Force upload", s.map_or(0, |s| s.version));
            }
            // The entry's markers: its own (a saved or root-line ForceSchemaUpload 0x8000, a
            // missing schema blob's ForUpload) ORed with its files'. FUN_1402ba890 then sets its
            // final hash: exactly ForDownload (2) or ForLocalRemove (4) takes the server's;
            // none, ForUpload or ForServerRemove alone (0, 1, 8) take the local hash; anything
            // else is Rehash, the hash of the children's finals. Both of the last two are the
            // app's writer over the files in name order (every node keeps its children sorted,
            // ../cloud/docs/api/sync.md, Child order). checkSchemaMigration's ForUpload | Rehash
            // comes after (0x1402b8f..), so a migrated entry is rehashed.
            let own = (if server.force_schema.contains(id) { 0x8000 } else { 0 }) | u32::from(recover);
            let marks = marks | own;
            let version = client_version.max(read_version);
            let mut sorted = final_files.clone();
            sorted.sort_by(|a, b| a.name.cmp(&b.name));
            let (text, hash) = node(version, id, hints, file_children(&sorted));
            let takes_server = !migrate && (marks == 2 || marks == 4);
            // The 0x8009 gate (ForceSchemaUpload, ForServerRemove, ForUpload; TransfersAndRemoval
            // FUN_140274ab0) starts the entry's schema job; a new entry always has uploads.
            let schema_job = migrate || marks & 0x8009 != 0 || s.is_none();
            let e = match s {
                Some(sv) if !schema_job && (takes_server || hash == sv.hash) && sv.files == final_files => sv.clone(),
                // final != server with no schema job: UpdateServerRootSchema's scan
                // (0x1402857f0) collects it for markSchemaViolatingEntries, which runs when the
                // root goes up. Until then the entry's final record stands.
                Some(sv) if !schema_job && !takes_server && hash != sv.hash => {
                    let mut lf: Vec<FileRec> = local.iter().map(|(n, (h, size))| FileRec { name: n.clone(), hash: h.clone(), size: *size, hints: 0 }).collect();
                    lf.sort_by(|a, b| a.name.cmp(&b.name));
                    let fin = Entry { hash, version, hints, files: sorted, inactive: false, force_schema: false };
                    violations.push(Violation { id: id.clone(), fin: fin.clone(), server: sv.clone(), prev: p.cloned(), local: node(client_version, id, hints, file_children(&lf)).1 });
                    fin
                }
                // Otherwise the schema goes up. A final hash equal to the server's with other
                // sizes is the resolver tail's 0x8010 (0x1402b9004-0x1402b9032). APPROX: an
                // entry that is exactly ForLocalRemove whose files differ from the server's (a
                // resource with no page that the server still holds) keeps the server's final
                // in the app and sends nothing; rmclient uploads its schema.
                _ => {
                    schema_uploads.push((format!("{id}.docSchema"), hash.clone(), text, entry_missing));
                    Entry { hash, version, hints, files: sorted, inactive: false, force_schema: false }
                }
            };
            final_entries.push((id.clone(), e.clone()));
            tree_entries.push((id.clone(), e));
        }

        // Estimates for entries that fetched nothing (a rollback, a removal) leave the total.
        self.progress.total -= std::mem::take(&mut est_down).into_values().sum::<u64>();

        // The root index: every node keeps its children sorted by name in byte order (one
        // lower_bound find-or-create path, docs/traces/sync-cloud.md rows 5 and 6).
        final_entries.sort_by(|a, b| a.0.cmp(&b.0));
        // An entry whose schema answered 402 has no files in the server tree; its line is the
        // index's own (inferred: the app's node keeps the line's size and writes it back).
        let inactive_lines = &server.inactive_lines;
        let root_lines_of = |final_entries: &[(String, Entry)]| -> Vec<Child> {
            final_entries
                .iter()
                .map(|(id, e)| match inactive_lines.get(id).filter(|l| l.hash == e.hash) {
                    Some(l) => Child { hash: e.hash.clone(), hints: e.hints, name: id.clone(), subfiles: l.subfiles, size: l.size },
                    None => Child { hash: e.hash.clone(), hints: e.hints, name: id.clone(), subfiles: e.files.len() as u64, size: e.size() },
                })
                .collect()
        };
        let mut lines: Vec<Child> = root_lines_of(&final_entries);
        let server_lines: Vec<(String, String)> = server.order.iter().map(|id| (id.clone(), server.entries[id].hash.clone())).collect();
        let final_lines: Vec<(String, String)> = lines.iter().map(|c| (c.name.clone(), c.hash.clone())).collect();
        let root_changed = final_lines != server_lines || !schema_uploads.is_empty();
        out.entries_uploaded = schema_uploads.len();
        out.files_uploaded = uploads.len();

        let mut next = Tree {
            version: TREE_VERSION,
            user: user.into(),
            deleted_immutable_action: dia,
            generation: server.generation,
            root: server.root.clone(),
            root_version: server.root_version,
            order: kept_entries.iter().map(|(id, _)| id.clone()).collect(),
            entries: kept_entries.into_iter().collect(),
            cache: BTreeMap::new(),
            last_sync: 0,
        };
        if !root_changed || !writes_allowed(&self.t.cloud) {
            // No upload phase: its estimate leaves the total too.
            self.progress.total -= std::mem::take(&mut est_up);
        }
        if root_changed {
            if !writes_allowed(&self.t.cloud) {
                log::warn!("cloud writes are off (RMCLIENT_CLOUD_WRITES=0): {} files and {} entries wait for upload", uploads.len(), schema_uploads.len());
                out.writes_skipped = true;
                // rmclient's gate, not the app's: the entries are done for this run.
                self.progress.finish(std::mem::take(&mut upload_entries), self.t.session.throttled());
            } else {
                // Blobs, then entry schemas, then the root index, then the root (sync.md, the
                // order a server can rely on). Entries with a conflict carry the server's hash
                // for the file, so their schema is the server's own and needs no upload.
                // Each phase runs up to the job limit at once (maxNetworkJobs).
                let mut blobs = Vec::new();
                for (f, parent, recovered) in &uploads {
                    let body = std::fs::read(self.library.join(&f.name))?;
                    // Edited since it was hashed: start over rather than send new bytes under
                    // the old hash.
                    ensure!(hex::encode(Sha256::digest(&body)) == f.hash, ChangedDuringSync(f.name.clone()));
                    blobs.push((f.hash.clone(), f.name.clone(), body, parent.clone(), *recovered));
                }
                let bytes: u64 = blobs.iter().map(|b| b.2.len() as u64).sum();
                self.progress.total = self.progress.total - std::mem::take(&mut est_up) + bytes;
                self.progress.emit(self.t.session.throttled());
                let names: Vec<String> = blobs.iter().map(|b| b.1.clone()).collect();
                let results = put_files_each(&self.t, blobs).await;
                let mut inactive_now = std::collections::BTreeSet::new();
                for (name, r) in names.iter().zip(results) {
                    match r {
                        Ok(()) => {}
                        Err(e) if is_inactive_error(&e) => {
                            inactive_now.insert(entry_of(name).to_string());
                        }
                        Err(e) => return Err(e),
                    }
                }
                self.progress.done += bytes;
                self.progress.finish(std::mem::take(&mut upload_entries), self.t.session.throttled());
                schema_uploads.retain(|(name, ..)| !inactive_now.contains(entry_of(name)));
                let names: Vec<String> = schema_uploads.iter().map(|u| u.0.clone()).collect();
                let results = put_files_each(&self.t, schema_uploads.iter().map(|(name, hash, text, recovered)| (hash.clone(), name.clone(), text.clone().into_bytes(), None, *recovered)).collect()).await;
                for (name, r) in names.iter().zip(results) {
                    match r {
                        Ok(()) => {}
                        Err(e) if is_inactive_error(&e) => {
                            inactive_now.insert(entry_of(name).to_string());
                        }
                        Err(e) => return Err(e),
                    }
                }
                // 402 on an upload: those entries are rolled back to the server's hash in the
                // root and keep their previous record, marked INACTIVE.
                rolled_back |= !inactive_now.is_empty();
                for id in &inactive_now {
                    log::info!(" - entry {id} answered 402, rolled back and marked inactive");
                    let (sv, pv) = (server.entries.get(id), prev.entries.get(id));
                    final_entries.retain(|(i, _)| i != id);
                    if let Some(e) = sv {
                        final_entries.push((id.clone(), e.clone()));
                    }
                    for (i, e) in tree_entries.iter_mut() {
                        if i == id {
                            *e = inactive_record(pv, sv);
                        }
                    }
                }
                final_entries.sort_by(|a, b| a.0.cmp(&b.0));
                lines = root_lines_of(&final_entries);
                // Every change rolled back by 402s: the root is the server's, nothing to send.
                let unchanged: Vec<(String, String)> = lines.iter().map(|c| (c.name.clone(), c.hash.clone())).collect();
                if unchanged == server_lines && schema_uploads.is_empty() {
                    next.order = tree_entries.iter().map(|(id, _)| id.clone()).collect();
                    next.entries = tree_entries.into_iter().collect();
                    next.cache = cache;
                    return self.finish_run(next, flag, out, batch_start, rolled_back.then_some(server.root_hints));
                }
                let root_version = client_version.max(server.root_version);
                let root_line = |c: &Child| Child { hints: if root_version >= 4 { c.hints } else { 0x8000_0000 }, ..c.clone() };
                let root_lines: Vec<Child> = lines.iter().map(root_line).collect();
                let (mut text, mut root_hash) = node(root_version, ".", server.root_hints, root_lines);
                // UpdateServerRootSchemaAction::execute (FUN_140285290) computes the root hash
                // first (0x1402853d8, on Rehash), then markSchemaViolatingEntries rolls the
                // collected entries back, then writes the root text from the children's finals
                // as they now stand (FUN_1401e78e0 at 0x140285ec2).
                // UX-FIX(FUN_140285290): app uploads that text under the root hash computed before
                // the rollback (r9 = &root.final into FUN_140286aa0 at 0x140285f40; the rollback's
                // Rehash mark on the root is never acted on), so the root blob's name does not
                // match its listing; we rehash the root after the rollback because a root whose
                // hash does not cover its listing is a client bug, and the requests stay ones the
                // app sends (my decision, 2026-12-04).
                if !violations.is_empty() {
                    rolled_back = true;
                    self.mark_schema_violating_entries(&violations, &mut final_entries, &mut tree_entries, &mut out);
                    let lines = root_lines_of(&final_entries);
                    (text, root_hash) = node(root_version, ".", server.root_hints, lines.iter().map(root_line).collect());
                }
                put_file(&self.t, &root_hash, "root.docSchema", text.into_bytes(), None, false).await?;
                let generation = self.put_root(&root_hash, server.generation).await?;
                log::info!(" - uploaded new root hash {root_hash}, got generation {generation}");
                for t in &tombstones {
                    if self.library.join(t).is_file() {
                        log::info!("Removing tombstone for {t}");
                        remove_file(&self.library, t)?;
                    }
                }
                out.generation = generation;
                out.root = Some(root_hash.clone());
                next = Tree {
                    version: TREE_VERSION,
                    user: user.into(),
                    deleted_immutable_action: dia,
                    generation,
                    root: Some(root_hash),
                    root_version,
                    order: tree_entries.iter().map(|(id, _)| id.clone()).collect(),
                    entries: tree_entries.into_iter().collect(),
                    cache: BTreeMap::new(),
                    last_sync: 0,
                };
            }
        }
        next.cache = cache;
        self.finish_run(next, flag, out, batch_start, rolled_back.then_some(server.root_hints))
    }

    /// SavePreviousTree and Finished: clear INACTIVE outside Limited mode, rehash the saved root
    /// when the run rolled an entry back (`rehash`, the root index's hints; Tree::rehash_root),
    /// save the tree, and list the entries left inactive (FinishedAction's list for the
    /// library). The paths the run removed go to onPathsDeleted here (pathsDeleted, emitted as
    /// the run finishes, FUN_1401ce620).
    fn finish_run(&mut self, mut next: Tree, flag: ProtocolFlag, mut out: Outcome, batch_start: i64, rehash: Option<u32>) -> Result<Outcome> {
        for (id, removed) in &out.deleted {
            if let Some(cover) = crate::thumbs::paths_deleted(&self.library, id, removed) {
                redraw_cover(&self.library, id, cover);
            }
        }
        if flag != ProtocolFlag::Limited {
            for e in next.entries.values_mut() {
                e.inactive = false;
            }
        }
        out.inactive = next.entries.iter().filter(|(_, e)| e.inactive).map(|(id, _)| id.clone()).collect();
        if let Some(hints) = rehash {
            next.rehash_root(hints);
        }
        next.last_sync = batch_start;
        if let Err(e) = next.save(&self.tree_file) {
            // saveTree FUN_140284250: UnableToSaveTree with the error ("Failed to move to final
            // location" when the rename fails; rmclient's write_atomic error text otherwise).
            self.reports.log(crate::sync_report::Kind::Error(crate::sync_report::error::UNABLE_TO_SAVE_TREE), ".tree", format!("{e:#}"));
            return Err(e);
        }
        self.reports.info.current_generation = out.generation;
        Ok(out)
    }

    /// markSchemaViolatingEntries (FUN_1402863d0, update-server-root-schema.cpp), for the entries
    /// UpdateServerRootSchemaAction::execute collected (final != server, final not empty, not
    /// SchemaUploaded 0x4000): a warning and SchemaMismatchCount on ".", then per entry a warning,
    /// SchemaHashMismatch on its id, the rollback FUN_140232100 (every child's final and the
    /// entry's := server; the saved tree keeps the previous record, SavePreviousTree's Rollback
    /// branch) and ForceSchemaUpload, which the saved tree carries to the next run.
    /// The app walks an unordered_map keyed by id; rmclient goes in id order (APPROX for more
    /// than one entry). abortArchivingForEntry (FUN_140231d60) has nothing to abort on the
    /// desktop, which never archives (docs/traces/sync-cloud.md row 3).
    fn mark_schema_violating_entries(&mut self, violations: &[Violation], final_entries: &mut [(String, Entry)], tree_entries: &mut [(String, Entry)], out: &mut Outcome) {
        use crate::sync_report::{Kind, error};
        let n = violations.len();
        log::warn!("Refusing schema upload: {n} entry/ies yield different final hash than expected");
        self.reports.log(Kind::Error(error::SCHEMA_MISMATCH_COUNT), ".", format!("{n} entry node(s) mismatch between server and final without schema upload"));
        for v in violations {
            // The app prints the four whole hash records; rmclient prints their hashes.
            let prev = v.prev.as_ref().map_or("", |e| e.hash.as_str());
            log::warn!("Hash mismatch for entry {}: prev={prev}, server={}, local={}, final={}", v.id, v.server.hash, v.local, v.fin.hash);
            self.reports.log(
                Kind::Error(error::SCHEMA_HASH_MISMATCH),
                &v.id,
                format!("final={}:{}, server={}:{}", schema_version_name(v.fin.version), v.fin.hash, schema_version_name(v.server.version), v.server.hash),
            );
            for (id, e) in final_entries.iter_mut() {
                if *id == v.id {
                    *e = v.server.clone();
                }
            }
            for (id, e) in tree_entries.iter_mut() {
                if *id == v.id {
                    *e = Entry { force_schema: true, ..rollback_record(v.prev.as_ref(), Some(&v.server)) };
                }
            }
            out.schema_rollbacks.push(v.id.clone());
        }
    }

    /// PUT /sync/v3/root (UploadRootHashJob): compare-and-swap on the generation, broadcast on
    /// the final batch (one batch here); x-goog-hash over the 64-character hash.
    async fn put_root(&mut self, hash: &str, generation: i64) -> Result<i64> {
        // Indented, as setJsonBody's caller in UploadRootHashJob passes (0x1402e7391).
        let body = crate::content::qt_json(&serde_json::json!({"hash": hash, "generation": generation, "broadcast": true}));
        let extra = [("x-goog-hash", goog_hash(hash.as_bytes())), ("content-type", "application/json".to_owned())];
        let r = self.t.send(Method::PUT, "/sync/v3/root", Some("roothash"), &extra, Some(body)).await?;
        if !r.ok() {
            return Err(r.error().into());
        }
        let v: Value = serde_json::from_slice(&r.body)?;
        let g = match &v["generation"] {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        };
        g.context("root reply without generation")
    }
}

/// Removes a library file and any directories it leaves empty.
fn remove_file(library: &Path, name: &str) -> Result<()> {
    safe_name(name)?;
    let p = library.join(name);
    match std::fs::remove_file(&p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut dir = p.parent();
    while let Some(d) = dir.filter(|d| *d != library) {
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
    Ok(())
}

/// cleanupFilesystem (FUN_1404cb5d0): rename the library to `<path>.trashed`, delete that,
/// create the folder again.
pub fn clear_library(library: &Path) -> Result<()> {
    if !library.exists() {
        return Ok(());
    }
    let trashed = PathBuf::from(format!("{}.trashed", library.display()));
    if trashed.exists() {
        std::fs::remove_dir_all(&trashed).with_context(|| format!("Failed to remove existing trashed library path {}", trashed.display()))?;
    }
    std::fs::rename(library, &trashed).with_context(|| format!("Failed to rename library path {}", library.display()))?;
    std::fs::remove_dir_all(&trashed)?;
    std::fs::create_dir_all(library).with_context(|| format!("Failed to create library path {}, it may already exist and be a file", library.display()))?;
    Ok(())
}

/// The run's rmsync::Status name for the report's `result` (onNetworkJobFailed FUN_140203920,
/// ../cloud/docs/api/sync.md). Inferred where rmclient fails a run the app would fail per entry:
/// checksum, hash and missing-file errors give LibraryError; a 412 still failing after the
/// retries gives CommunicationError.
pub fn status_name(r: &Result<Outcome>) -> &'static str {
    let Err(e) = r else { return "Success" };
    if let Some(s) = e.downcast_ref::<SyncError>() {
        return match s {
            SyncError::UpdateRequired(_) => "UpdateRequired",
            SyncError::RequestNetwork(_) | SyncError::RootHashGenerationMismatch => "CommunicationError",
            SyncError::InactiveEntry | SyncError::MissingFile | SyncError::Checksum | SyncError::HashMismatch => "LibraryError",
        };
    }
    if e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some()) {
        "NetworkError"
    } else if e.chain().any(|c| c.downcast_ref::<std::io::Error>().is_some()) {
        "DiskError"
    } else {
        "LibraryError"
    }
}

/// What the sync task reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Syncing,
    /// progressCounts changed during a run.
    Progress(Counts),
    Done(Outcome),
    /// The run's rmsync::Status (status_code) and syncStatusChanged's detail. The app's detail
    /// is the reason its highest failure was set with (setFailure FUN_1401ce2c0, +0x3d8);
    /// rmclient's is its own error text (APPROX).
    Failed { status: u8, detail: String },
}

/// rmsync::Status's value for a name (the table at 0x141005ce0, docs/traces/library.md 7).
pub fn status_code(name: &str) -> u8 {
    const NAMES: [&str; 10] = ["Syncing", "Success", "Aborted", "CommunicationError", "DiskError", "UpdateRequired", "LibraryError", "AuthenticationError", "NetworkError", "DiskFull"];
    NAMES.iter().position(|n| *n == name).unwrap_or(6) as u8
}

/// The app's sync driver, download side: `initial` is the request the helper's creation makes
/// (a full sync after a login, none for the token stored at startup), then a run on each kick
/// (SyncComplete, notifications connect, edits), a kick during a run queued once ("Delay
/// request while syncing", then "Sync again: pending request").
pub async fn service(mut api: Api, dir: PathBuf, initial: Option<Request>, mut kicks: tokio::sync::mpsc::UnboundedReceiver<Request>, status: impl Fn(Status) + Send + Sync + 'static) {
    let status = std::sync::Arc::new(status);
    let mut tokens = api.token_changes();
    let mut req = match initial {
        Some(r) => r,
        None => {
            let Some(first) = kicks.recv().await else { return };
            gather(first, &mut kicks).await
        }
    };
    // The Synchronizer's SyncReport lives for the session: one reporter for every run.
    let mut reports = crate::sync_report::Reporter::default();
    let session = session();
    loop {
        if api.user_token().await.is_ok() && api.user.as_ref().map(crate::api::UserToken::protocol_flag) == Some(ProtocolFlag::None) {
            // requestProtocol (FUN_140120350) returns before building the helper: no runs and
            // no status until a token with a sync scope arrives.
            log::info!(" - set protocolFlag to 0: not syncing");
            let changed = async {
                match tokens.as_mut() {
                    Some(rx) => rx.changed().await.is_ok(),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                next = kicks.recv() => match next {
                    Some(n) => req.merge(n),
                    None => return,
                },
                // A token with a sync scope makes requestProtocol build the helper
                // (FUN_1401208f0), whose syncProtocolChanged requests a full sync.
                true = changed => req.merge(Request::default()),
            }
            continue;
        }
        status(Status::Syncing);
        let r = async {
            api.user_token().await?;
            let user = api.user.as_ref().map(crate::api::UserToken::user_id).unwrap_or_default();
            ensure!(!user.is_empty(), "No user id set, aborting sync execute");
            let mut d = Syncer { t: Transport::with_session(api.clone(), session.clone())?, library: dir.join("library"), tree_file: dir.join("tree.json"), reports: std::mem::take(&mut reports), progress: Progress::to({
                let status = status.clone();
                move |c| status(Status::Progress(c))
            }) };
            let r = d.run_with(&user, &req).await;
            reports = d.reports;
            r
        }
        .await;
        let again = match &r {
            Ok(o) if o.sync_again => Some(Request { logout: false, entries: o.again_entries.clone() }),
            _ => None,
        };
        let code = status_code(status_name(&r));
        match r {
            Ok(o) => {
                log::info!(
                    "sync done: generation {}, {} entries and {} files fetched, {} removed, {} entries and {} files uploaded",
                    o.generation, o.entries_fetched, o.files_fetched, o.entries_removed, o.entries_uploaded, o.files_uploaded
                );
                status(Status::Done(o));
            }
            Err(e) => {
                log::warn!("sync failed: {e:#}");
                status(Status::Failed { status: code, detail: format!("{e:#}") });
            }
        }
        // A resolved conflict asks for an entry sync at once (onEntryUpdate, FUN_140137620).
        // Otherwise wait for the next request; those that came in during the run fold into one.
        if let Some(a) = again {
            req = gather(a, &mut kicks).await;
            continue;
        }
        // Requests that came in during the run: their timer has run out by now, so the next
        // run starts at once with all of them.
        if let Ok(next) = kicks.try_recv() {
            req = next;
            while let Ok(more) = kicks.try_recv() {
                req.merge(more);
            }
            continue;
        }
        let Some(next) = kicks.recv().await else { return };
        req = gather(next, &mut kicks).await;
    }
}

/// The helper's single-shot QTimer (helper+0x60, FUN_140136bb0): a request starts it with
/// 100 ms, or 10 ms once a full sync is pending (+0xb8), and a later request restarts it only
/// when that would end it sooner. Requests that come in meanwhile join the run.
async fn gather(mut req: Request, kicks: &mut tokio::sync::mpsc::UnboundedReceiver<Request>) -> Request {
    let wait = |r: &Request| std::time::Duration::from_millis(if r.entries.is_empty() { 10 } else { 100 });
    let mut deadline = tokio::time::Instant::now() + wait(&req);
    while let Ok(Some(more)) = tokio::time::timeout_at(deadline, kicks.recv()).await {
        req.merge(more);
        deadline = deadline.min(tokio::time::Instant::now() + wait(&req));
    }
    req
}

#[cfg(test)]
mod gather_tests {
    use super::{Request, gather};

    #[tokio::test(start_paused = true)]
    async fn requests_within_100_ms_join_one_run() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let one = |id: &str| Request { logout: false, entries: vec![id.into()] };
        let t0 = tokio::time::Instant::now();
        let sender = tokio::spawn({
            let tx = tx.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                tx.send(Request { logout: false, entries: vec!["b".into()] }).unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                tx.send(Request { logout: false, entries: vec!["c".into()] }).unwrap();
            }
        });
        let r = gather(one("a"), &mut rx).await;
        assert_eq!(r.entries, ["a", "b"], "c came 120 ms after the first");
        assert_eq!(t0.elapsed().as_millis(), 100, "the deadline does not move later");
        sender.await.unwrap();
        // A full sync request pulls the run in to 10 ms after it.
        // ("c" is still queued from above; keep a sender so the channel stays open.)
        assert_eq!(rx.recv().await.unwrap().entries, ["c"]);
        let t0 = tokio::time::Instant::now();
        let tx2 = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            tx.send(Request::default()).unwrap();
        });
        let r = gather(Request { logout: false, entries: vec!["c".into()] }, &mut rx).await;
        assert!(r.entries.is_empty());
        assert_eq!(t0.elapsed().as_millis(), 30);
        drop(tx2);
    }
}


/// hasStaleResources FUN_140840700: a regular file named `*.staleresources` in `<id>/`
/// (pageedit.rs delete_page_files writes them).
fn has_stale_resources(library: &Path, id: &str) -> bool {
    std::fs::read_dir(library.join(id))
        .into_iter()
        .flatten()
        .flatten()
        .any(|f| f.file_type().is_ok_and(|t| t.is_file()) && f.file_name().to_str().is_some_and(|n| n.ends_with(".staleresources")))
}

/// The resources with a tombstone in a page folder, `<id>/<page>/<name>` without the suffix:
/// findResourcesForPage's tombstone listing (FUN_1408406c0, `*.tombstone` in
/// resourceDirectoryPath), for each page with a `.rm` in `<id>/`. Same listing rules as
/// entry_files: regular files, no name starting with ".".
fn resource_tombstones(library: &Path, id: &str) -> Vec<String> {
    let names = |rel: &str| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(library.join(rel))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|f| f.file_name().to_str().map(str::to_owned))
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        v
    };
    let mut v = Vec::new();
    for page in names(id).iter().filter_map(|n| n.strip_suffix(".rm")) {
        let dir = format!("{id}/{page}");
        v.extend(names(&dir).iter().filter_map(|n| n.strip_suffix(".tombstone")).map(|n| format!("{dir}/{n}")));
    }
    v
}

/// removeLocalFiles' directory removal (FUN_1402740a0, table 0x141013620).
fn remove_entry_dirs(library: &Path, id: &str) {
    if safe_name(id).is_err() || id.contains('/') {
        return;
    }
    log::debug!(" - deleting local directories: {id}");
    for suffix in ["", ".thumbnails", ".textconversion", ".highlights"] {
        log::debug!("removing directory: {id}{suffix}");
        match std::fs::remove_dir_all(library.join(format!("{id}{suffix}"))) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => log::warn!("Failed to remove directory: {id}{suffix}"),
        }
    }
    let archive = library.join(format!("{id}.cloudarchive"));
    if archive.exists()
        && let Err(e) = std::fs::remove_file(&archive)
    {
        log::warn!("Failed to remove cloud archive file: {}: {e}", archive.display());
    }
}

/// softDeleteEntryResources FUN_1402745d0 (from removeLocalFiles): each resource keeps its
/// file and gets an empty `<name>.deleted` (setDeletedMarker FUN_14084bed0), so the local
/// listing drops it (entry_files). Each page's writes are bracketed by its stale resource
/// marker, set when absent and cleared after only if set here; failures are logged and passed
/// over. The library-load cleanup later deletes or restores what the page's `.rm` does not or
/// does reference (page-edits.md 10).
/// Returns the resource paths it handled, each a pathDeleted.
fn soft_delete_entry_resources(library: &Path, id: &str, names: &[&str]) -> Vec<String> {
    // pathDeleted (signal 7, 0x1402748ec) for each resource handled, whether or not its
    // marker could be written.
    let mut deleted = Vec::new();
    let clear = |page: &str| {
        log::debug!("clear stale resource marker for page: {page}");
        let m = library.join(id).join(format!("{page}.staleresources"));
        if let Err(e) = std::fs::remove_file(&m)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::error!("Failed to clear stale resource marker for path {}: {e}", m.display());
        }
    };
    let mut cur: Option<&str> = None;
    let mut had = false;
    for &n in names {
        // FUN_14084c340: exactly two slashes, non-empty parts, the doc being this entry.
        let parts: Vec<&str> = n.split('/').collect();
        let [doc, page, file] = parts[..] else {
            log::warn!("Invalid resource path: {n} for entry {id}");
            continue;
        };
        if doc.is_empty() || file.is_empty() || doc != id || safe_name(n).is_err() {
            log::warn!("Invalid resource path: {n} for entry {id}");
            continue;
        }
        if cur != Some(page) {
            if let Some(c) = cur
                && !had
            {
                clear(c);
            }
            cur = Some(page);
            had = library.join(id).join(format!("{page}.staleresources")).exists();
            if !had {
                log::debug!("set stale resource marker for page: {page}");
                crate::pageedit::set_stale_marker(library, &format!("{id}/{page}"));
            }
            log::debug!("Soft-deleting resources for page: {page}");
        }
        log::debug!("- soft-deleting resource file: {n}");
        let d = library.join(format!("{n}.deleted"));
        if !d.exists()
            && let Err(e) = std::fs::write(&d, b"")
        {
            log::error!("Failed to set deleted marker for {}: {e}", d.display());
        }
        deleted.push(n.to_owned());
    }
    if let Some(c) = cur
        && !had
    {
        clear(c);
    }
    deleted
}

/// An entry's local files, as findFilesInEntry (FUN_1402d3510) gathers them, sorted by
/// name: `<id>.<ext>` beside the entry, the `.rm` and `.json` files in its folders, and each
/// page's resources.
pub(crate) fn entry_files(library: &Path, id: &str) -> Vec<String> {
    // findFilesInEntry (local-tree-builder.cpp FUN_1402d3510): the suffix table at
    // 0x14101bbb0 without .local and .epubindex, then the directories `<id>`,
    // `<id>.textconversion`, `<id>.highlights` (the table at 0x141013620 without
    // .thumbnails), listed through FileSystem::hasAnyFileExtension with {".rm", ".json"}
    // (0x14101bc40). For a `.rm`, findResourcesForPage (FUN_1402d19b0) adds the files in
    // resourceDirectoryPath, `<id>/<page id>` (entry-files.cpp, "{}/{}"), through
    // FUN_1408403c0, concatenated with its `*.tombstone` files
    // (FUN_1408406c0), which beginEntry keeps out of the tree (resource_tombstones). Both listings are FileSystem vtable +0xb8
    // (FUN_1403c0010, a one-level directory_iterator) with flags 1: regular files only
    // (FUN_1403c08d0; directories, symlinks and junctions are left out), and without flag 4
    // a name starting with "." is skipped (FUN_1403bf110), which also hides rmclient's temp
    // files. Tombstones are left out too: they never upload (../cloud/docs/api/sync.md).
    const FILES: [&str; 7] = [".content", ".pagedata", ".metadata", ".pdf", ".epub", ".crdt", ".template"];
    const DIRS: [&str; 3] = ["", ".textconversion", ".highlights"];
    let files_in = |rel: &str| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(library.join(rel))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|f| f.file_name().to_str().map(str::to_owned))
            .filter(|n| !n.starts_with('.') && !n.ends_with(".tombstone"))
            .collect();
        v.sort();
        v
    };
    let mut v: Vec<String> = FILES.iter().map(|s| format!("{id}{s}")).filter(|n| library.join(n).is_file()).collect();
    for d in DIRS {
        let rel = format!("{id}{d}");
        for n in files_in(&rel).into_iter().filter(|n| n.ends_with(".rm") || n.ends_with(".json")) {
            if let Some(page) = n.strip_suffix(".rm") {
                // A page's resources (FUN_1408403c0 -> FUN_14083d1e0): `<uuid>.<ext>` names only,
                // the last `.` at 36 (FUN_1408426e0), and none with a `.deleted` marker
                // (findResourcesForPage's filter FUN_1402d2880).
                let res = format!("{id}/{page}");
                v.extend(
                    files_in(&res)
                        .into_iter()
                        .filter(|r| r.rfind('.') == Some(36) && crate::content::parse_uuid(&r[..36]).is_some())
                        .filter(|r| !library.join(&res).join(format!("{r}.deleted")).exists())
                        .map(|r| format!("{res}/{r}")),
                );
            }
            v.push(format!("{rel}/{n}"));
        }
    }
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// A local server answering each request with `f(index, path)` (one request per
    /// connection), and a Transport on it with the retry table shortened to 1 ms.
    async fn scripted(f: impl Fn(usize, &str) -> String + Send + Sync + 'static) -> (Transport, std::sync::Arc<AtomicUsize>, Url) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let n = count.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else { return };
                let k = n.fetch_add(1, SeqCst);
                let mut buf = [0u8; 4096];
                let got = c.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..got]);
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                let _ = c.write_all(f(k, &path).as_bytes()).await;
            }
        });
        let base = Url::parse(&format!("http://{addr}")).unwrap();
        let mut api = Api::new(crate::api::Cloud::Bench(base.clone()), "d".into(), None).unwrap();
        api.set_user_token(Some(crate::api::UserToken { raw: "t".into(), exp: i32::MAX as i64, tectonic: None }));
        let api = api.with_manager(std::sync::Arc::new(crate::api::Manager::with_retry_base([1, 1, 1, 1])));
        (Transport::new(api).unwrap(), count, base)
    }

    fn http(status: &str, headers: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{headers}content-length: 0\r\nconnection: close\r\n\r\n")
    }

    /// shouldRetry in the loop: 4 retries, 5 sends; a followed redirect resets the count; a
    /// 302 without Location is retried while the count allows, then fails.
    #[tokio::test]
    async fn exchange_retries_like_the_app() {
        let (t, n, _) = scripted(|_, _| http("503 Service Unavailable", "")).await;
        let r = t.send(Method::GET, "/sync/v3/files/a", None, &[], None).await.unwrap();
        assert_eq!((r.status, n.load(SeqCst)), (503, 5));

        // One 302, then 503s: the redirect resets the count, so 1 + 5 sends.
        let me = std::sync::Arc::new(std::sync::OnceLock::<Url>::new());
        let m = me.clone();
        let (t, n, base) = scripted(move |k, _| match k {
            0 => http("302 Found", &format!("location: {}sync/v3/files/b2\r\n", m.get().unwrap())),
            _ => http("503 Service Unavailable", ""),
        })
        .await;
        me.set(base).unwrap();
        let r = t.send(Method::GET, "/sync/v3/files/b", None, &[], None).await.unwrap();
        assert_eq!((r.status, n.load(SeqCst)), (503, 6));

        let (t, n, _) = scripted(|_, _| http("302 Found", "")).await;
        let Err(e) = t.send(Method::GET, "/sync/v3/files/c", None, &[], None).await else { panic!("no Location was followed") };
        assert!(format!("{e:#}").contains("missing or empty Location"), "{e:#}");
        assert_eq!(n.load(SeqCst), 5);

        // A broken-off body is retried, except for a reader request (blob downloads).
        let (t, n, _) = scripted(|_, _| "HTTP/1.1 200 OK\r\ncontent-length: 100\r\nconnection: close\r\n\r\nshort".into()).await;
        let r = t.send(Method::GET, "/sync/v3/files/d", None, &[], None).await.unwrap();
        assert!(r.incomplete);
        assert_eq!(n.load(SeqCst), 5);
        n.store(0, SeqCst);
        let r = t.send_with(Method::GET, "/sync/v3/files/d", None, &[], None, true).await.unwrap();
        assert!(r.incomplete);
        assert_eq!(n.load(SeqCst), 1);
    }

    /// Retries stack the host's hold (FUN_1402f4640); a new request goes at the hold plus the
    /// spacing, which shrinks to 0.75 of itself each time (addTransaction FUN_1402f3330).
    #[tokio::test]
    async fn a_held_host_spaces_new_requests() {
        let (t, _, base) = scripted(|_, _| http("200 OK", "")).await;
        let start = std::time::Instant::now();
        t.manager.retry_after(&base, Duration::from_millis(100)).await;
        t.manager.retry_after(&base, Duration::from_millis(100)).await;
        // Held until about 200 ms; the next request goes at that plus 100 ms.
        t.send(Method::GET, "/sync/v3/files/e", None, &[], None).await.unwrap();
        let first = start.elapsed();
        assert!(first >= Duration::from_millis(300), "{first:?}");
        // Then at 300 + 75 ms.
        t.send(Method::GET, "/sync/v3/files/e", None, &[], None).await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(375), "{:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_millis(600), "{:?}", start.elapsed());
    }

    /// handleRedirect follows 4 redirects; the 5th 302 fails the request.
    #[tokio::test]
    async fn the_fifth_redirect_fails() {
        let addr = std::sync::Arc::new(std::sync::OnceLock::<Url>::new());
        let a = addr.clone();
        let (t, count, base) = scripted(move |k, _| http("302 Found", &format!("location: {}sync/v3/files/hop{k}\r\n", a.get().unwrap()))).await;
        addr.set(base).unwrap();
        let Err(e) = t.send(Method::GET, "/sync/v3/files/abc", None, &[], None).await else { panic!("a 5th redirect was followed") };
        assert!(format!("{e:#}").contains("Maximum number of redirections"), "{e:#}");
        assert_eq!(count.load(SeqCst), 5);
        // check-files keeps mode 0: the first 302 already fails it.
        count.store(0, SeqCst);
        assert!(t.send(Method::GET, "/sync/v3/missing", None, &[], None).await.is_err());
        assert_eq!(count.load(SeqCst), 1);
    }

    #[test]
    fn retry_delay_follows_should_retry() {
        let reply = |status: u16, ra: Option<&str>, body: &[u8], incomplete: bool| {
            let mut headers = reqwest::header::HeaderMap::new();
            if let Some(v) = ra {
                headers.insert("retry-after", v.parse().unwrap());
            }
            Reply { status, headers, body: body.to_vec(), incomplete }
        };
        let ms = |d: Option<(Duration, bool)>| d.map(|(d, _)| d.as_millis() as u64);
        // The table, retries 1 to 4, each base plus up to 10%.
        for (n, base) in [(0, 500), (1, 3000), (2, 10000), (3, 30000)] {
            let d = ms(retry_delay(n, false, &reply(503, None, b"", false), false)).unwrap();
            assert!((base..base + base / 10).contains(&d), "retry {n}: {d}");
        }
        // The 5th retry is not sent.
        assert_eq!(retry_delay(4, false, &reply(503, None, b"", false), false), None);
        // Not in the table, no Retry-After: no retry; success never.
        assert_eq!(retry_delay(0, false, &reply(404, None, b"", false), false), None);
        assert_eq!(retry_delay(0, false, &reply(200, Some("5"), b"", false), false), None);
        // Retry-After on any failing status, floored at 2, over 180 refused.
        assert_eq!(ms(retry_delay(0, false, &reply(404, Some("1"), b"", false), false)), Some(2000));
        assert_eq!(ms(retry_delay(0, false, &reply(503, Some("180"), b"", false), false)), Some(180000));
        assert_eq!(retry_delay(0, false, &reply(503, Some("181"), b"", false), false), None);
        // A Retry-After that is not a number: retried with the table delay.
        assert!(ms(retry_delay(0, false, &reply(404, Some("soon"), b"", false), false)).is_some_and(|d| (500..550).contains(&d)));
        // An empty Retry-After is no header: a 404 then is not retried.
        assert_eq!(retry_delay(0, false, &reply(404, Some(""), b"", false), false), None);
        assert!(ms(retry_delay(0, false, &reply(503, Some(" 7 "), b"", false), false)) == Some(7000));
        // A body that breaks off after the status: retried unless a reader takes it.
        assert!(retry_delay(0, false, &reply(200, None, b"", true), false).is_some());
        assert_eq!(retry_delay(0, true, &reply(200, None, b"", true), false), None);
        // ExpiredToken on a redirected authenticated request.
        let expired = reply(400, None, b"<Error><Code>ExpiredToken</Code></Error>", false);
        assert!(matches!(retry_delay(0, false, &expired, true), Some((_, true))));
        assert_eq!(retry_delay(0, false, &expired, false), None);
    }

    use super::*;

    #[test]
    fn session_limits_follow_the_app() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let s = Session::default();
        assert_eq!(s.jobs(), 16);
        assert!(!s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": 0})));
        assert_eq!(s.jobs(), 16, "0 is ignored");
        s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": -3}));
        assert_eq!(s.jobs(), 16, "negative is ignored");
        s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": 500}));
        assert_eq!(s.jobs(), 64, "clamped");
        s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": 5}));
        assert_eq!(s.jobs(), 5);
        s.apply_root_settings(&serde_json::json!({}));
        assert_eq!(s.jobs(), 5, "kept when the key is absent");

        // disableHTTP2: a change only when the value moves; absent keeps it.
        assert!(s.apply_root_settings(&serde_json::json!({"disableHTTP2": true})));
        assert!(!s.apply_root_settings(&serde_json::json!({"disableHTTP2": true})));
        assert!(!s.apply_root_settings(&serde_json::json!({})));
        assert!(s.apply_root_settings(&serde_json::json!({"disableHTTP2": false})));

        // Rate limited: 429, or remaining/limit below 0.2.
        let h = |r: &str, l: &str| {
            let mut m = HeaderMap::new();
            m.insert("x-ratelimit-remaining", HeaderValue::from_str(r).unwrap());
            m.insert("x-ratelimit-limit", HeaderValue::from_str(l).unwrap());
            m
        };
        assert!(rate_limited(429, &HeaderMap::new()));
        assert!(!rate_limited(200, &HeaderMap::new()));
        assert!(rate_limited(200, &h("19", "100")));
        assert!(!rate_limited(200, &h("20", "100")));
        assert!(!rate_limited(200, &h("5", "0")), "no limit, no ratio");

        // Entering drops the limit to 1; a normal reply inside the hold keeps it; a root reply's
        // maxNetworkJobs still writes it; the first normal reply past the deadline restores the
        // settings value, not the cloud's.
        s.note_reply(200, &h("1", "100"));
        assert_eq!(s.jobs(), 1);
        s.note_reply(200, &HeaderMap::new());
        assert_eq!(s.jobs(), 1);
        s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": 4}));
        assert_eq!(s.jobs(), 4);
        s.note_reply(429, &HeaderMap::new());
        assert_eq!(s.jobs(), 4, "already limited: only the deadline moves");
        *s.limited_until.lock().unwrap() = Some(std::time::Instant::now() - Duration::from_millis(1));
        assert_eq!(s.jobs(), 4, "no timer: a reply ends the state");
        s.note_reply(200, &HeaderMap::new());
        assert_eq!(s.jobs(), 16);
        assert!(s.limited_until.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn slots_follow_the_limit() {
        let s = Session::default();
        s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": 2}));
        let (a, b) = (s.slot().await, s.slot().await);
        let third = tokio::time::timeout(Duration::from_millis(50), s.slot()).await;
        assert!(third.is_err(), "the limit holds the third");
        drop(a);
        let c = tokio::time::timeout(Duration::from_millis(50), s.slot()).await.expect("a freed slot");
        // Raising the limit wakes a waiter without any job ending.
        let waiter = s.slot();
        tokio::pin!(waiter);
        assert!(tokio::time::timeout(Duration::from_millis(20), waiter.as_mut()).await.is_err());
        s.apply_root_settings(&serde_json::json!({"maxNetworkJobs": 3}));
        tokio::time::timeout(Duration::from_millis(50), waiter).await.expect("woken by the new limit");
        drop((b, c));
    }

    fn h(s: &str) -> String {
        hex::encode(Sha256::digest(s.as_bytes()))
    }

    #[test]
    fn v3_schema_and_hash() {
        let (a, b) = (h("a"), h("b"));
        let text = format!("3\n{a}:80000000:x.metadata:0:1\n{b}:0:x/p.rm:0:1\n");
        let s = parse_schema(&text).unwrap();
        assert_eq!(s.children.len(), 2);
        assert_eq!(s.children[1].name, "x/p.rm");
        let mut want = Sha256::new();
        want.update(hex::decode(&a).unwrap());
        want.update(hex::decode(&b).unwrap());
        assert_eq!(node_hash(&s, &text), hex::encode(want.finalize()));
        // Three fields are enough; size then 0.
        let s = parse_schema(&format!("3\n{a}:0:n\n")).unwrap();
        assert_eq!(s.children[0].size, 0);
        assert!(parse_schema(&format!("3\n{a}:zz:n:0:1\n")).is_err());
        assert!(parse_schema(&format!("3\n{a}:0::0:1\n")).is_err());
        assert!(parse_schema("3\nnothex:0:n:0:1\n").is_err());
    }

    #[test]
    fn v4_schema_and_hash() {
        let id = "11111111-2222-3333-4444-555555555555";
        let text = format!("4\n0:{id}:1:5\n{}:0:{id}.metadata:0:5\n", h("hello"));
        let s = parse_schema(&text).unwrap();
        assert_eq!(s.preamble.as_ref().unwrap().1, id);
        assert_eq!(node_hash(&s, &text), h(&text));
        assert!(parse_schema(&format!("4\n0:{id}:0:0\n")).is_err(), "Empty schema (v4)");
        assert!(parse_schema(&format!("4\n0:notauuid:1:5\n{}:0:a:0:5\n", h("x"))).is_err());
    }

    #[test]
    fn goog_hash_rules() {
        let mut hm = reqwest::header::HeaderMap::new();
        assert_eq!(verify_goog_hash(&hm, b"x"), Err(SyncError::Checksum), "no verification found");
        hm.insert("x-goog-hash", goog_hash(b"x").parse().unwrap());
        assert!(verify_goog_hash(&hm, b"x").is_ok());
        assert!(verify_goog_hash(&hm, b"y").is_err());
        hm.insert("x-goog-hash", format!("md5=abc, {}", goog_hash(b"x")).parse().unwrap());
        assert!(verify_goog_hash(&hm, b"x").is_ok());
        let mut two = reqwest::header::HeaderMap::new();
        two.append("x-goog-hash", "md5=abc".parse().unwrap());
        two.append("x-goog-hash", goog_hash(b"x").parse().unwrap());
        assert!(verify_goog_hash(&two, b"x").is_ok(), "crc32c on a second header line");
        use md5::Digest as _;
        let mut m = reqwest::header::HeaderMap::new();
        m.insert("x-goog-hash", format!("md5={}", STANDARD.encode(md5::Md5::digest(b"x"))).parse().unwrap());
        assert!(verify_goog_hash(&m, b"x").is_ok(), "md5 alone verifies");
        assert!(verify_goog_hash(&m, b"y").is_err());
    }

    #[test]
    fn names_stay_in_the_library() {
        assert!(safe_name("a/b.rm").is_ok());
        for bad in ["", "../x", "/etc/passwd", "a/../../x", "a\\b"] {
            assert!(safe_name(bad).is_err(), "{bad}");
        }
    }

    /// ForceSchemaUpload outlives the run in the saved tree (SerializationLoadMask 0x82c0) and
    /// is left out when unset; a rollback record never carries it or INACTIVE.
    #[test]
    fn force_schema_upload_is_saved_and_rollbacks_clear_it() {
        let e = Entry { hash: h("e"), version: 3, hints: 0, files: vec![], inactive: false, force_schema: true };
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["force_schema"], true);
        assert_eq!(serde_json::from_value::<Entry>(j).unwrap(), e);
        let plain = Entry { force_schema: false, ..e.clone() };
        assert!(serde_json::to_value(&plain).unwrap().get("force_schema").is_none());
        let r = rollback_record(Some(&Entry { inactive: true, ..e.clone() }), None);
        assert!(!r.force_schema && !r.inactive && r.hash == e.hash);
        let fresh = rollback_record(None, Some(&e));
        assert!(fresh.hash.is_empty() && fresh.files.is_empty() && !fresh.force_schema);
        assert_eq!(schema_version_name(3), "SchemaVersion::hashOfHashesV3");
        assert_eq!(schema_version_name(4), "SchemaVersion::hashOfSchemaV4");
    }

    /// softDeleteEntryResources keeps each resource with a `.deleted` marker inside its page's
    /// stale bracket and reports every valid path as deleted (pathDeleted); an invalid one is
    /// skipped.
    #[test]
    fn soft_delete_keeps_files_and_reports_paths() {
        let dir = std::env::temp_dir().join(format!("rmclient-soft-{}", uuid::Uuid::new_v4()));
        let res = "d/p/0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png";
        std::fs::create_dir_all(dir.join("d/p")).unwrap();
        std::fs::write(dir.join(res), b"x").unwrap();
        let gone = soft_delete_entry_resources(&dir, "d", &[res, "other/p/x.png"]);
        assert_eq!(gone, vec![res.to_string()]);
        assert!(dir.join(res).exists() && dir.join(format!("{res}.deleted")).exists());
        assert!(!dir.join("d/p.staleresources").exists(), "the bracket's marker is cleared");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tree_is_per_user() {
        let dir = std::env::temp_dir().join(format!("rmclient-tree-{}", std::process::id()));
        let f = dir.join("tree.json");
        let mut t = Tree { version: TREE_VERSION, user: "u1".into(), generation: 3, root: Some(h("r")), ..Default::default() };
        t.entries.insert("e".into(), Entry { hash: h("e"), version: 3, hints: 0, files: vec![FileRec { name: "e.metadata".into(), hash: h("m"), size: 2, hints: 0 }], inactive: false, force_schema: false });
        t.save(&f).unwrap();
        assert_eq!(Tree::load(&f, "u1"), (t.clone(), Ok(())));
        assert_eq!(Tree::load(&f, "u2").0, Tree { version: TREE_VERSION, user: "u2".into(), ..Default::default() });
        assert!(Tree::load(&f, "u2").1.is_err());
        // A tree from the download-only rmclient (no version) counts as none.
        std::fs::write(&f, br#"{"user":"u1","generation":1,"root":null,"entries":{}}"#).unwrap();
        assert!(Tree::load(&f, "u1").1.is_err());
        assert!(Tree::default().save(&f).is_err(), "no user id");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn entry_files_take_pages_json_and_resources() {
        let lib = std::env::temp_dir().join(format!("rmclient-entry-{}", std::process::id()));
        let id = "e";
        for f in [
            "e.metadata", "e.content", "e.local", "e.epubindex", "e.other",
            "e/p.rm", "e/p.rm.remote", "e/p.rm.tombstone", "e/q.json", "e/notes.txt",
            "e/p/img.png", "e/p/0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png", "e/p/1c6f6d4f-1b4f-4d58-8b47-4b2bf9b4b7e2.png", "e/p/1c6f6d4f-1b4f-4d58-8b47-4b2bf9b4b7e2.png.deleted", "e/p/0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone",
            "e/x/stray.png", "e/p/deeper/a.png", "e/.hidden.rm", "e/p/.img.png",
            "e.highlights/p.json", "e.highlights/p.json.remote", "e.textconversion/p.json",
            "e.thumbnails/p.png",
        ] {
            std::fs::create_dir_all(lib.join(f).parent().unwrap()).unwrap();
            std::fs::write(lib.join(f), b"x").unwrap();
        }
        assert_eq!(
            entry_files(&lib, id),
            // Only `<uuid>.<ext>` resources, and none marked `.deleted`.
            ["e.content", "e.highlights/p.json", "e.metadata", "e.textconversion/p.json", "e/p.rm", "e/p/0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png", "e/q.json"]
        );
        std::fs::remove_dir_all(&lib).ok();
    }

    #[test]
    fn resolution_table() {
        use Res::*;
        let (a, b, c) = (Some("a"), Some("b"), Some("c"));
        let cases = [
            ((a, a, b), Either),
            ((a, b, a), Upload),
            ((b, a, a), Download),
            ((a, b, c), Conflict),
            ((a, a, None), Either),
            ((a, b, None), Conflict),
            ((a, None, a), RemoveOnServer),
            ((a, None, b), Download),
            ((None, a, a), RemoveLocally),
            ((None, a, b), Upload),
            ((a, None, None), Download),
            ((None, a, None), Upload),
            ((None, None, a), Gone),
        ];
        for ((s, l, p), r) in cases {
            assert_eq!(resolve(s, l, p), r, "{s:?} {l:?} {p:?}");
        }
    }

    fn sides(v: &[(bool, bool, bool)]) -> Vec<FileSides> {
        v.iter().map(|&(server, local, _prev)| FileSides { server, local }).collect()
    }

    #[test]
    fn entry_overrides() {
        let r = |v: &[Res]| v.iter().enumerate().map(|(i, r)| (i.to_string(), *r)).collect::<Vec<_>>();
        // Gone locally without a tombstone: undeleted.
        let mut x = r(&[Res::RemoveOnServer, Res::RemoveOnServer]);
        override_entry("e", true, true, false, false, &sides(&[(true, false, true), (true, false, true)]), &mut x);
        assert!(x.iter().all(|(_, r)| *r == Res::Download));
        // With the tombstone it goes.
        let mut x = r(&[Res::RemoveOnServer, Res::RemoveOnServer]);
        override_entry("e", true, true, false, true, &sides(&[(true, false, true), (true, false, true)]), &mut x);
        assert!(x.iter().all(|(_, r)| *r == Res::RemoveOnServer));
        // Live on both sides: a page removed on the server stays removed.
        let mut x = r(&[Res::Download, Res::RemoveLocally]);
        override_entry("e", true, true, true, false, &sides(&[(true, true, true), (false, true, true)]), &mut x);
        assert_eq!(x[1].1, Res::RemoveLocally);
        // Removed on the server while local files changed: uploaded instead.
        let mut x = r(&[Res::Upload, Res::RemoveLocally]);
        override_entry("e", true, false, true, false, &sides(&[(false, true, true), (false, true, true)]), &mut x);
        assert_eq!(x[1].1, Res::Upload);
        // deleteEntryWithMetafileOnly: removed on the server, only a renamed .metadata left to
        // upload: it is removed locally instead, and the entry is gone.
        let named = |v: &[(&str, Res)]| v.iter().map(|(n, r)| (n.to_string(), *r)).collect::<Vec<_>>();
        let mut x = named(&[("e.metadata", Res::Upload), ("e.content", Res::RemoveLocally)]);
        override_entry("e", true, false, true, true, &sides(&[(false, true, true), (false, true, true)]), &mut x);
        assert_eq!(x[0].1, Res::RemoveLocally);
        assert_eq!(x[1].1, Res::RemoveLocally);
        // The same with a page kept as well: the step 4 rule, uploaded instead.
        let mut x = named(&[("e.metadata", Res::Upload), ("e/p.rm", Res::Upload), ("e.content", Res::RemoveLocally)]);
        override_entry("e", true, false, true, true, &sides(&[(false, true, true), (false, true, true), (false, true, true)]), &mut x);
        assert_eq!(x[2].1, Res::Upload);
        // Mirror: deleted locally (with tombstone), only the server's .metadata to download.
        let mut x = named(&[("e.metadata", Res::Download), ("e.content", Res::RemoveOnServer)]);
        override_entry("e", true, true, false, true, &sides(&[(true, false, true), (true, false, true)]), &mut x);
        assert_eq!(x[0].1, Res::RemoveOnServer);
        // New entries are never overridden.
        let mut x = r(&[Res::RemoveOnServer]);
        override_entry("e", false, true, false, false, &sides(&[(true, false, false)]), &mut x);
        assert_eq!(x[0].1, Res::RemoveOnServer);
    }

    #[test]
    fn file_rules() {
        let (a, e) = (Some("a"), Some(EMPTY_SHA));
        // An empty copy loses to a non-empty one.
        assert_eq!(resolve_file("x.metadata", None, a, e, a, false, None), Res::Download);
        assert_eq!(resolve_file("x/p.rm", None, e, a, None, false, None), Res::Upload);
        assert_eq!(resolve_file("x.pdf", None, e, a, Some(EMPTY_SHA), false, None), Res::Upload, "plain table for other files");
        // Resources (two slashes) are not edited in place.
        assert_eq!(resolve_file("x/r/i.png", Some("x/r.rm"), a, Some("b"), a, false, None), Res::Download);
        assert_eq!(resolve_file("x/r/i.png", Some("x/r.rm"), a, None, a, false, None), Res::Download, "no tombstone");
        assert_eq!(resolve_file("x/r/i.png", Some("x/r.rm"), a, None, a, true, None), Res::RemoveOnServer);
        assert_eq!(resolve_file("x/p.rm", None, a, None, a, false, None), Res::RemoveOnServer, "pages need no tombstone");
        // A resource must follow its page: otherwise it is removed locally, whatever else
        // changed, except the three adjustments that come first.
        assert_eq!(resolve_file("x/r/i.png", None, a, a, a, false, None), Res::RemoveLocally);
        assert_eq!(resolve_file("x/r/i.png", Some("x/q.rm"), None, a, None, false, None), Res::RemoveLocally, "new local, no page");
        assert_eq!(resolve_file("x/r/i.png", Some("x/q.rm"), a, Some("b"), a, false, None), Res::Download, "changed locally comes first");
        assert_eq!(resolve_file("x/r2/i.png", Some("x/r.rm"), a, a, a, false, None), Res::Either, "a bare prefix, no slash");
        assert_eq!(resolve_file("x/r/i.png", Some("x/r.rm"), a, a, a, false, None), Res::Either);
        // The resolver's reports follow the adjusted resolution of a resource only.
        let rr = |n: &str, l: Option<&str>, t: bool| resolve_full(n, Some("x/r.rm"), a, l, a, t, None).report;
        assert_eq!(rr("x/r/i.png", None, false), Some((crate::sync_report::error::IMMUTABLE_FILE_DELETED, "Resource deleted without tombstone")));
        assert_eq!(rr("x/r/i.png", None, true), None, "a tombstone makes it a real delete");
        assert_eq!(rr("x/r/i.png", Some("b"), false), Some((crate::sync_report::error::IMMUTABLE_FILE_MODIFIED, "Resource modified locally")));
        assert_eq!(resolve_full("x/p.rm", None, a, None, a, false, None).report, None, "pages are not resources");
        assert!(resolve_full("x/r/i.png", Some("x/r.rm"), a, None, a, false, None).stale_page, "checkImageDeletion marks the page");
        // The page's own resolution (its node's markers): a page removed on the server takes its
        // resources with it; a page the server wins (Download or Conflict) overrides them.
        let on = |page: Res, l: Option<&str>, sv: Option<&str>| resolve_full("x/r/i.png", Some("x/r.rm"), sv, l, a, false, Some(page));
        assert_eq!(on(Res::RemoveOnServer, None, a), Resolved { res: Res::RemoveOnServer, report: None, stale_page: false });
        assert_eq!(on(Res::Download, None, a), Resolved { res: Res::Download, report: Some((crate::sync_report::error::IMMUTABLE_FILE_DELETED, "Resource deleted without tombstone")), stale_page: true }, "checkImageDeletion wins");
        assert_eq!(resolve_full("x/r/i.png", Some("x/r.rm"), a, None, a, true, Some(Res::Download)), Resolved { res: Res::Download, report: None, stale_page: false }, "server wins, no report");
        let new_local = |page| resolve_full("x/r/i.png", Some("x/r.rm"), None, a, None, false, page).res;
        assert_eq!(new_local(Some(Res::Conflict)), Res::RemoveLocally, "server wins: Local -> RemoveLocal");
        assert_eq!(new_local(Some(Res::Either)), Res::Upload);
    }

    #[test]
    fn written_schemas_parse_and_hash() {
        let kids = vec![Child { hash: h("x"), hints: 0, name: "e.metadata".into(), subfiles: 0, size: 5 }];
        for v in [3, 4] {
            let (text, hash) = node(v, "00000001-0000-4000-8000-000000000001", 0, kids.clone());
            let s = parse_schema(&text).unwrap();
            assert_eq!(s.children.len(), 1);
            assert_eq!(node_hash(&s, &text), hash);
        }
    }

    /// What the upload requests look like on the wire: each PUT's content-type as the app's
    /// body setters add it, and the root body in Qt's indented JSON.
    #[test]
    fn upload_requests_carry_the_apps_content_types_and_json() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = url::Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..3 {
                let (mut c, _) = l.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                let (head, body) = loop {
                    let n = c.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).into_owned();
                    if let Some(h) = text.find("\r\n\r\n") {
                        let len: usize = text[..h]
                            .lines()
                            .find_map(|l| l.to_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse().unwrap()))
                            .unwrap_or(0);
                        if req.len() >= h + 4 + len {
                            break (text[..h].to_lowercase(), text[h + 4..].to_string());
                        }
                    }
                };
                let reply = r#"{"generation":2}"#;
                write!(c, "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{reply}", reply.len()).unwrap();
                seen.push((head, body));
            }
            seen
        });
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut api = Api::new(Cloud::Bench(base), "dev".into(), None).unwrap();
        api.user = Some(crate::api::UserToken { raw: "t".into(), exp: i64::MAX / 2, tectonic: None });
        let dir = std::env::temp_dir();
        let mut d = Syncer { t: Transport::new(api).unwrap(), library: dir.clone(), tree_file: dir.join("unused.json"), reports: Default::default(), progress: Default::default() };
        rt.block_on(async {
            put_file(&d.t, &h("s"), "x.docSchema", b"3\n".to_vec(), None, false).await.unwrap();
            put_file(&d.t, &h("b"), "x/p.rm", b"bytes".to_vec(), Some(&h("e")), false).await.unwrap();
            assert_eq!(d.put_root(&h("r"), 1).await.unwrap(), 2);
        });
        let seen = server.join().unwrap();
        assert!(seen[0].0.contains("\r\ncontent-type: text/plain; charset=utf-8\r\n"), "{}", seen[0].0);
        assert!(seen[1].0.contains("\r\ncontent-type: application/octet-stream\r\n"), "{}", seen[1].0);
        assert!(seen[1].0.contains(&format!("\r\nrm-parent-hash: {}\r\n", h("e"))), "{}", seen[1].0);
        assert!(!seen[0].0.contains("rm-parent-hash"), "{}", seen[0].0);
        assert!(seen[2].0.contains("\r\ncontent-type: application/json\r\n"), "{}", seen[2].0);
        assert_eq!(seen[2].1, format!("{{\n    \"broadcast\": true,\n    \"generation\": 1,\n    \"hash\": \"{}\"\n}}\n", h("r")));
    }

    #[test]
    fn notifications_request_entry_syncs_like_the_helper() {
        use std::time::{Duration, Instant};
        assert_eq!(Request::sync_complete().entries, [""], "an entry sync, not a full one");
        let now = Instant::now() + Duration::from_secs(10_000);
        assert_eq!(Request::reconnect(None, now), Request::default(), "no success yet: full");
        assert_eq!(Request::reconnect(Some(now - Duration::from_secs(7199)), now), Request::sync_complete());
        assert_eq!(Request::reconnect(Some(now - Duration::from_secs(7200)), now), Request::default());
        let mut l = LastSuccess::default();
        l.status(1, now);
        l.status(0, now + Duration::from_secs(5));
        assert_eq!(l.0, Some(now), "Syncing keeps it");
        l.status(8, now);
        assert_eq!(l.0, None, "a failure clears it");
    }

    #[test]
    fn requests_merge_like_request_entry_sync() {
        let ids = |v: &[&str]| Request { logout: false, entries: v.iter().map(|s| s.to_string()).collect() };
        let mut r = ids(&["a"]);
        r.merge(ids(&["b", "a"]));
        assert_eq!(r, ids(&["a", "b"]));
        r.merge(Request::default());
        assert_eq!(r, Request::default(), "a full sync absorbs the ids");
        r.merge(ids(&["c"]));
        assert_eq!(r, Request::default(), "and stays full");
    }

    #[test]
    fn parent_hash_is_the_server_schema_of_a_document() {
        let dir = std::env::temp_dir().join(format!("rmclient-parent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = |hash: &str| Entry { hash: hash.into(), version: 3, hints: 0, files: vec![], inactive: false, force_schema: false };
        std::fs::write(dir.join("d.metadata"), br#"{"type":"DocumentType","visibleName":"x"}"#).unwrap();
        std::fs::write(dir.join("c.metadata"), br#"{"type":"CollectionType","visibleName":"x"}"#).unwrap();
        assert_eq!(parent_hash(&dir, "d", Some(&e(&h("s")))), Some(h("s")));
        assert_eq!(parent_hash(&dir, "d", None), None, "not on the server");
        assert_eq!(parent_hash(&dir, "d", Some(&e(""))), None, "no server schema");
        assert_eq!(parent_hash(&dir, "c", Some(&e(&h("s")))), None, "a folder");
        assert_eq!(parent_hash(&dir, "gone", Some(&e(&h("s")))), None, "no local metadata");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn send_refuses_production_writes_before_any_request() {
        let _guard = WRITES_VAR.lock().unwrap();
        // SAFETY: the tests that touch this variable hold WRITES_VAR.
        unsafe { std::env::set_var("RMCLIENT_CLOUD_WRITES", "0") };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // No token: if the guard did not come first, this would fail later on the token or
        // the network instead, with another message.
        let api = Api::new(Cloud::Production, "dev".into(), None).unwrap();
        let t = Transport::new(api).unwrap();
        let Err(e) = rt.block_on(t.send(Method::PUT, "/sync/v3/root", Some("roothash"), &[], Some(b"{}".to_vec()))) else { panic!("PUT went out") };
        assert!(format!("{e:#}").contains("cloud writes are off"), "{e:#}");
        unsafe { std::env::remove_var("RMCLIENT_CLOUD_WRITES") };
    }

    static WRITES_VAR: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn production_writes_are_on_unless_switched_off() {
        let _guard = WRITES_VAR.lock().unwrap();
        // SAFETY: the tests that touch this variable hold WRITES_VAR.
        unsafe { std::env::remove_var("RMCLIENT_CLOUD_WRITES") };
        assert!(writes_allowed(&Cloud::Production), "on by default, as in the app");
        unsafe { std::env::set_var("RMCLIENT_CLOUD_WRITES", "1") };
        assert!(writes_allowed(&Cloud::Production));
        unsafe { std::env::set_var("RMCLIENT_CLOUD_WRITES", "0") };
        assert!(!writes_allowed(&Cloud::Production));
        assert!(writes_allowed(&Cloud::Bench(url::Url::parse("http://127.0.0.1:8085").unwrap())));
        unsafe { std::env::remove_var("RMCLIENT_CLOUD_WRITES") };
    }
}
