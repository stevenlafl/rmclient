//! Sync 1.5, download side (../../cloud/docs/api/sync.md): read the root pointer, walk the hash
//! tree, fetch what changed into a local library in xochitl's layout (`<uuid>.metadata`,
//! `<uuid>/<page>.rm`, ...), and remember the tree for the next run.
//!
//! Slice 1 is download only: the library is a mirror, server wins, nothing is uploaded and no
//! sync report is sent. Uploads (and with them any request that changes the cloud) come later
//! behind their own switch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::api::{Api, Cloud};

pub const ERROR_PREFIX: &str = "https://errors.cloud.remarkable.com/";
const EMPTY_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// transaction.cpp shouldRetry's status table (0x141020360).
const RETRY_STATUS: [u16; 7] = [408, 425, 429, 500, 502, 503, 504];
/// Retry-After above this is not retried (FUN_14031ceb0); below 2 counts as 2.
const RETRY_AFTER_MAX: u64 = 180;
/// Inferred: the app's per-request attempt limit and its delay without Retry-After were not
/// traced (the request carries a retry policy at +0x48, not a count).
const MAX_RETRIES: u32 = 3;
/// handleRedirect FUN_14031ef20.
const MAX_REDIRECTS: u32 = 5;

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
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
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

pub fn goog_hash(body: &[u8]) -> String {
    format!("crc32c={}", STANDARD.encode(crc32c::crc32c(body).to_be_bytes()))
}

/// Requests for one sync run: the common headers, redirect mode 2 and the retry rules.
pub struct Transport {
    http: reqwest::Client,
    api: Api,
    /// rm-sync-id: a fresh QUuid per run, WithoutBraces (setupBatch FUN_1401cb8f0 passes 1).
    pub sync_id: String,
    /// rm-batch-number: 0 for the first batch (setupBatch creates the id when it is 0).
    pub batch: u32,
}

impl Transport {
    pub fn new(api: Api) -> Result<Self> {
        // Qt's own redirect policy is off; handleRedirect does it (FUN_140329200).
        let http = reqwest::Client::builder()
            .user_agent(crate::api::user_agent())
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http, api, sync_id: uuid::Uuid::new_v4().to_string(), batch: 0 })
    }

    /// Bench mode follows redirects only to loopback hosts, so a bench can never send this
    /// client to the real cloud.
    fn allowed(&self, u: &Url) -> Result<()> {
        if let Cloud::Bench(_) = self.api.cloud {
            let host = u.host_str().unwrap_or_default();
            ensure!(matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1"), "bench mode refused a redirect to {u}");
        }
        Ok(())
    }

    pub async fn send(&mut self, method: Method, path: &str, filename: Option<&str>, extra: &[(&str, String)], body: Option<Vec<u8>>) -> Result<Reply> {
        ensure!(path.starts_with('/'), "path must start with /");
        let token = self.api.user_token().await?;
        let mut base = self.api.gateway();
        base.set_path(path);
        self.api.check(&base)?;
        let mut attempt = 0;
        loop {
            let reply = self.send_once(&method, base.clone(), &token, filename, extra, body.as_deref()).await?;
            if RETRY_STATUS.contains(&reply.status) && attempt < MAX_RETRIES {
                let after = reply.headers.get("retry-after").and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok());
                let wait = match after {
                    Some(s) if s > RETRY_AFTER_MAX => {
                        log::warn!("{path}: Retry-After: {s} exceeds max value {RETRY_AFTER_MAX}, no retrying");
                        return Ok(reply);
                    }
                    Some(s) => s.max(2),
                    None => 2u64 << attempt,
                };
                log::info!("{path}: re-scheduling because of the response status={} in {wait}s", reply.status);
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(wait)).await;
                continue;
            }
            return Ok(reply);
        }
    }

    async fn send_once(&self, method: &Method, mut url: Url, token: &str, filename: Option<&str>, extra: &[(&str, String)], body: Option<&[u8]>) -> Result<Reply> {
        let mut auth = true;
        let mut range: Option<(u64, u64)> = None;
        for redirects in 0..=MAX_REDIRECTS {
            let mut rb = self
                .http
                .request(method.clone(), url.clone())
                .header("rm-sync-id", &self.sync_id)
                .header("rm-batch-number", self.batch.to_string());
            if let Some(f) = filename {
                rb = rb.header("rm-filename", f);
            }
            for (k, v) in extra {
                rb = rb.header(*k, v);
            }
            if let Some((lo, hi)) = range {
                rb = rb.header("x-goog-content-length-range", format!("{lo},{hi}"));
            }
            if auth {
                rb = rb.bearer_auth(token);
            }
            if let Some(b) = body {
                rb = rb.body(b.to_vec());
            }
            let r = rb.send().await?;
            let status = r.status().as_u16();
            if status == 302 || status == 303 {
                ensure!(redirects < MAX_REDIRECTS, "Maximum number of redirections ({MAX_REDIRECTS}) exceeded");
                let loc = r.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or_default();
                ensure!(!loc.is_empty(), "Redirection response with missing or empty Location header");
                let next = url.join(loc).map_err(|_| anyhow!("Illegal redirection url {loc}"))?;
                ensure!(next.host_str().is_some() && !next.path().is_empty(), "Illegal redirection url {next}");
                ensure!(!(url.scheme() == "https" && next.scheme() != "https"), "Illegal redirection url {next}");
                self.allowed(&next)?;
                if let Some(v) = r.headers().get("x-goog-content-length-range").and_then(|v| v.to_str().ok()) {
                    let (lo, hi) = v.split_once(',').context("bad x-goog-content-length-range")?;
                    let (lo, hi): (u64, u64) = (lo.trim().parse()?, hi.trim().parse()?);
                    if let Some(b) = body {
                        ensure!((lo..=hi).contains(&(b.len() as u64)), "upload size {} outside {lo},{hi}", b.len());
                    }
                    range = Some((lo, hi));
                }
                if next.host_str() != url.host_str() || next.port_or_known_default() != url.port_or_known_default() {
                    log::debug!("Remove authorization for request");
                    auth = false;
                }
                url = next;
                continue;
            }
            ensure!(!(300..400).contains(&status) || status == 304, "redirect status {status} is not followed");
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
            return Ok(Reply { status, headers, body, incomplete });
        }
        unreachable!()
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

/// The tree kept between runs (the app's `.tree` is its own binary format; ours is JSON). It
/// carries the user id, as the app's does, so another user's tree is never reused.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tree {
    pub user: String,
    pub generation: i64,
    pub root: Option<String>,
    /// entry uuid -> its schema hash and files (name -> hash).
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub hash: String,
    pub files: BTreeMap<String, String>,
}

impl Tree {
    pub fn load(path: &Path, user: &str) -> Tree {
        let t: Option<Tree> = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok());
        match t {
            Some(t) if t.user == user => t,
            Some(t) => {
                log::warn!("Different user id; {} != {user}", t.user);
                Tree { user: user.into(), ..Default::default() }
            }
            None => Tree { user: user.into(), ..Default::default() },
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        ensure!(!self.user.is_empty(), "Refusing to create .tree without user id");
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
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

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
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
    /// Schemas whose text does not hash to the hash they were fetched by (logged, not fatal).
    pub hash_mismatches: Vec<String>,
}

pub struct Downloader {
    pub t: Transport,
    pub library: PathBuf,
    pub tree_file: PathBuf,
}

impl Downloader {
    async fn root(&mut self) -> Result<Option<(String, i64, u32)>> {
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
        Ok(Some((hash, generation, schema)))
    }

    async fn schema(&mut self, hash: &str, filename: &str, out: &mut Outcome) -> Result<Schema> {
        let r = self.t.send(Method::GET, &format!("/sync/v3/files/{hash}"), Some(filename), &[], None).await?;
        if !r.ok() {
            return Err(r.error().into());
        }
        verify_goog_hash(&r.headers, &r.body)?;
        let text = String::from_utf8(r.body).context("schema is not UTF-8")?;
        let s = parse_schema(&text).with_context(|| format!("parsing {filename}"))?;
        let got = node_hash(&s, &text);
        if got != hash {
            log::warn!("{filename}: schema hashes to {got}, fetched as {hash}");
            out.hash_mismatches.push(filename.to_owned());
        }
        Ok(s)
    }

    /// DownloadBlobJob: crc32c on the reply, sha256 of the file against its hash; a checksum
    /// mismatch is retried once, a hash mismatch once with rm-sha256-mismatch. A body that
    /// breaks off is resumed with `range: bytes=N-` (tryRangeDownload FUN_1402c6750) when the
    /// reply had `accept-ranges: bytes`, fewer than 5 attempts were made, fewer bytes than the
    /// schema size arrived, and at least 1024 more than at the last resume; the parts are
    /// appended to one file and x-goog-hash is checked over the whole (FUN_1402363a0 on the file).
    async fn blob(&mut self, c: &Child) -> Result<Vec<u8>> {
        let path = format!("/sync/v3/files/{}", c.hash);
        let mut mismatch: Option<String> = None;
        let mut crc_retry = false;
        loop {
            let extra: Vec<(&str, String)> = mismatch.iter().map(|m| ("rm-sha256-mismatch", m.clone())).collect();
            let mut r = self.t.send(Method::GET, &path, Some(&c.name), &extra, None).await?;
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
                    bail!("Incomplete response with no more retries");
                }
                last = got;
                attempts += 1;
                r = self.t.send(Method::GET, &path, Some(&c.name), &[("range", format!("bytes={got}-"))], None).await?;
                if !r.ok() {
                    return Err(r.error().into());
                }
                data.append(&mut r.body);
            }
            if verify_goog_hash(&r.headers, &data).is_err() {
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
                if mismatch.is_some() {
                    log::warn!("Failed validating hash of {}: {got}", c.name);
                    return Err(SyncError::HashMismatch.into());
                }
                mismatch = Some(got);
                continue;
            }
            return Ok(data);
        }
    }

    /// One download-only run.
    pub async fn run(&mut self, user: &str) -> Result<Outcome> {
        let mut prev = Tree::load(&self.tree_file, user);
        if prev.entries.is_empty() && prev.root.is_none() {
            // The app clears a leftover library from another user or install
            // (cleanupFilesystem): here, only when there is no tree for this user.
            clear_library(&self.library)?;
        }
        std::fs::create_dir_all(&self.library)?;
        let mut out = Outcome::default();
        let Some((root, generation, _schema)) = self.root().await? else {
            log::info!("new account: no root yet");
            for (id, e) in std::mem::take(&mut prev.entries) {
                self.remove_entry(&id, &e)?;
                out.entries_removed += 1;
            }
            prev.root = None;
            prev.generation = 0;
            prev.save(&self.tree_file)?;
            return Ok(out);
        };
        out.generation = generation;
        out.root = Some(root.clone());
        if prev.root.as_deref() == Some(&root) {
            log::info!("root unchanged ({root}, generation {generation})");
            prev.generation = generation;
            prev.save(&self.tree_file)?;
            return Ok(out);
        }
        let index = self.schema(&root, "root.docSchema", &mut out).await?;
        let mut next = Tree { user: user.into(), generation, root: Some(root), entries: BTreeMap::new() };
        for e in &index.children {
            uuid::Uuid::parse_str(&e.name).with_context(|| format!("root index entry {} is not a uuid", e.name))?;
            if let Some(p) = prev.entries.get(&e.name).filter(|p| p.hash == e.hash) {
                next.entries.insert(e.name.clone(), p.clone());
                continue;
            }
            let s = self.schema(&e.hash, &format!("{}.docSchema", e.name), &mut out).await?;
            let old = prev.entries.get(&e.name).cloned().unwrap_or_default();
            let mut files = BTreeMap::new();
            for f in &s.children {
                safe_name(&f.name)?;
                let local = self.library.join(&f.name);
                if old.files.get(&f.name) != Some(&f.hash) || !local.exists() {
                    let data = self.blob(f).await?;
                    write_atomic(&local, &data)?;
                    out.files_fetched += 1;
                }
                files.insert(f.name.clone(), f.hash.clone());
            }
            for name in old.files.keys().filter(|n| !files.contains_key(*n)) {
                remove_file(&self.library, name)?;
            }
            next.entries.insert(e.name.clone(), Entry { hash: e.hash.clone(), files });
            out.entries_fetched += 1;
        }
        for (id, e) in prev.entries.iter().filter(|(id, _)| !next.entries.contains_key(*id)) {
            self.remove_entry(id, e)?;
            out.entries_removed += 1;
        }
        next.save(&self.tree_file)?;
        Ok(out)
    }

    fn remove_entry(&self, id: &str, e: &Entry) -> Result<()> {
        log::info!(" - resolve: remove locally: {id}");
        for name in e.files.keys() {
            remove_file(&self.library, name)?;
        }
        Ok(())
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

/// What the sync task reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Syncing,
    Done(Outcome),
    Failed(String),
}

/// The app's sync driver, download side: a full sync at start (login and startup request one),
/// another on each kick (SyncComplete), a kick during a run queued once ("Delay request while
/// syncing", then "Sync again: pending request").
pub async fn service(mut api: Api, dir: PathBuf, mut kicks: tokio::sync::mpsc::UnboundedReceiver<()>, status: impl Fn(Status) + Send) {
    loop {
        status(Status::Syncing);
        let r = async {
            api.user_token().await?;
            let user = api.user.as_ref().map(crate::api::UserToken::user_id).unwrap_or_default();
            ensure!(!user.is_empty(), "No user id set, aborting sync execute");
            let mut d = Downloader { t: Transport::new(api.clone())?, library: dir.join("library"), tree_file: dir.join("tree.json") };
            d.run(&user).await
        }
        .await;
        match r {
            Ok(o) => {
                log::info!("sync done: generation {}, {} entries and {} files fetched, {} removed", o.generation, o.entries_fetched, o.files_fetched, o.entries_removed);
                status(Status::Done(o));
            }
            Err(e) => {
                log::warn!("sync failed: {e:#}");
                status(Status::Failed(format!("{e:#}")));
            }
        }
        // Wait for the next request; any that came in during the run count as one.
        if kicks.recv().await.is_none() {
            return;
        }
        while kicks.try_recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn tree_is_per_user() {
        let dir = std::env::temp_dir().join(format!("rmclient-tree-{}", std::process::id()));
        let f = dir.join("tree.json");
        let mut t = Tree { user: "u1".into(), generation: 3, root: Some(h("r")), ..Default::default() };
        t.entries.insert("e".into(), Entry { hash: h("e"), files: BTreeMap::new() });
        t.save(&f).unwrap();
        assert_eq!(Tree::load(&f, "u1"), t);
        assert_eq!(Tree::load(&f, "u2"), Tree { user: "u2".into(), ..Default::default() });
        assert!(Tree::default().save(&f).is_err(), "no user id");
        std::fs::remove_dir_all(&dir).ok();
    }
}
