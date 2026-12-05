//! rmsync's SyncReport (syncreport.cpp): messages collected during sync runs and POSTed to
//! /sync/reports/v1 at the end of a run that has any (docs/app/sync-reports.md,
//! docs/traces/sync-cloud.md row 1).
//!
//! One Reporter lives as long as the app's Synchronizer: the sync service keeps it across runs,
//! so the rate-limit history and the 410 switch-off last for the session.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// ErrorType (table 0x141015510) and InfoType (0x141015650): the message's `type` is
/// "syncerror:<name>" or "syncinfo:<name>".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Error(u8),
    Info(u8),
}

pub mod error {
    pub const SCHEMA_ERROR: u8 = 0;
    pub const REMOVE_WITHOUT_TOMBSTONE: u8 = 1;
    pub const UNABLE_TO_MOVE_IN_PLACE: u8 = 4;
    pub const IMMUTABLE_FILE_MODIFIED: u8 = 6;
    pub const IMMUTABLE_FILE_DELETED: u8 = 7;
    pub const DOWNLOAD_VERIFICATION_FAILURE: u8 = 10;
    pub const UNABLE_TO_LOAD_TREE: u8 = 13;
    pub const UNABLE_TO_SAVE_TREE: u8 = 14;
    pub const SCHEMA_DOWNGRADE: u8 = 15;
    pub const SCHEMA_HASH_MISMATCH: u8 = 16;
    pub const SCHEMA_MISSING: u8 = 17;
    pub const SCHEMA_MISMATCH_COUNT: u8 = 18;
    pub const SCHEMA_MISMATCH_SIZE: u8 = 19;
}

pub mod info {
    pub const SCHEMA_VERSION_UPGRADED: u8 = 0;
    pub const SCHEMA_VERSION_UPGRADE_FAILED: u8 = 1;
    pub const RANGE_REQUEST_ATTEMPTED: u8 = 4;
    pub const MISSING_TREE_FILE: u8 = 5;
    pub const STALE_RESOURCE_MARKER: u8 = 6;
    pub const SCHEMA_REUPLOAD: u8 = 7;
    pub const UNDELETE_REMOVAL_WITHOUT_TOMBSTONE: u8 = 8;
}

const ERROR_NAMES: [&str; 20] = [
    "SchemaError",
    "RemoveWithoutTombstone",
    "ShouldBeLocked",
    "UnableToOpenFile",
    "UnableToMoveInPlace",
    "UnableToSyncFs",
    "ImmutableFileModified",
    "ImmutableFileDeleted",
    "LocalTreeBuilderFindEntries",
    "LocalTreeBuilderProcessEntry",
    "DownloadVerificationFailure",
    "IntegrityCheckFailed",
    "UnableToRenameNonUUID",
    "UnableToLoadTree",
    "UnableToSaveTree",
    "SchemaDowngrade",
    "SchemaHashMismatch",
    "SchemaMissing",
    "SchemaMismatchCount",
    "SchemaMismatchSize",
];

const INFO_NAMES: [&str; 9] = [
    "SchemaVersionUpgraded",
    "SchemaVersionUpgradeFailed",
    "RestoreAfterFailedVerification",
    "RenamedNonUUID",
    "RangeRequestAttempted",
    "MissingTreeFile",
    "StaleResourceMarker",
    "SchemaReupload",
    "UndeleteRemovalWithoutTombstone",
];

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Kind::Error(n) => write!(f, "syncerror:{}", ERROR_NAMES.get(n as usize).copied().unwrap_or("")),
            Kind::Info(n) => write!(f, "syncinfo:{}", INFO_NAMES.get(n as usize).copied().unwrap_or("")),
        }
    }
}

/// One Msg: type, path, detail and currentMSecsSinceEpoch at the call site.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    pub kind: Kind,
    pub path: String,
    pub detail: String,
    pub time: i64,
}

/// Rate limiter config, set in the Synchronizer constructor FUN_1401c9dd0.
const MAX_PER_KEY: u32 = 3;
const MAX_KEYS: usize = 500;
const WINDOW: Duration = Duration::from_secs(3600);
const EXEMPT_PATHS: [&str; 2] = [".tree", "."];
const EXEMPT_KINDS: [Kind; 3] = [Kind::Error(error::SCHEMA_DOWNGRADE), Kind::Info(info::SCHEMA_VERSION_UPGRADED), Kind::Info(info::SCHEMA_VERSION_UPGRADE_FAILED)];
/// logReport's queue cap: 100 records (`0x18ff <` bytes of 0x40-byte records).
const MAX_QUEUED: usize = 100;

pub struct Reporter {
    /// The current run's ReportInfo, filled in as the run goes.
    pub info: ReportInfo,
    enabled: bool,
    queue: Vec<Msg>,
    /// (type, path) -> (count, first seen); the window is fixed from the first message.
    history: BTreeMap<(Kind, String), (u32, Instant)>,
}

impl Default for Reporter {
    fn default() -> Self {
        Reporter { info: ReportInfo::default(), enabled: true, queue: Vec::new(), history: BTreeMap::new() }
    }
}

/// ReportInfo, built in Synchronizer::cleanup FUN_1401ce620.
#[derive(Debug, Clone, Default)]
pub struct ReportInfo {
    pub loaded_generation: i64,
    pub current_generation: i64,
    pub last_sync_time: i64,
    pub loaded_tree_version: i64,
    pub schema_version: u32,
    /// The run's Status name ("Success", "NetworkError", ...).
    pub result: &'static str,
    pub minimal_sync: bool,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl Reporter {
    /// logReport FUN_140254650: disabled, then the rate check, then the 100-message cap.
    pub fn log(&mut self, kind: Kind, path: &str, detail: impl Into<String>) -> bool {
        self.log_at(kind, path, detail, Instant::now())
    }

    fn log_at(&mut self, kind: Kind, path: &str, detail: impl Into<String>, now: Instant) -> bool {
        let m = Msg { kind, path: path.to_owned(), detail: detail.into(), time: now_ms() };
        if !self.enabled {
            log::info!("Sync reporter is disabled, skipping log of {m:?}");
            return false;
        }
        if !self.allow(&m, now) {
            return false;
        }
        if self.queue.len() >= MAX_QUEUED {
            log::info!("Message limit reached, unable to log {m:?}");
            return false;
        }
        log::info!("log report {m:?}");
        self.queue.push(m);
        true
    }

    /// FUN_1402563c0: exempt kinds and paths pass uncounted; otherwise 3 per (type, path) in an
    /// hour from the first, at most 500 keys (the oldest dropped).
    fn allow(&mut self, m: &Msg, now: Instant) -> bool {
        if EXEMPT_KINDS.contains(&m.kind) || EXEMPT_PATHS.contains(&m.path.as_str()) {
            return true;
        }
        self.expire(now);
        let key = (m.kind, m.path.clone());
        match self.history.get_mut(&key) {
            None => {
                self.history.insert(key, (1, now));
                if self.history.len() > MAX_KEYS
                    && let Some(oldest) = self.history.iter().min_by_key(|(_, v)| v.1).map(|(k, _)| k.clone())
                {
                    log::info!("Rate limit report history size exceeded. Discaring entry [{}, {}]", oldest.0, oldest.1);
                    self.history.remove(&oldest);
                }
                true
            }
            Some((count, first)) => {
                *count += 1;
                if *count > MAX_PER_KEY {
                    log::info!(
                        "Rate limit reached for [{}, {}] ({} msg in last {}), unable to log {m:?}",
                        m.kind,
                        m.path,
                        count,
                        now.duration_since(*first).as_secs()
                    );
                    return false;
                }
                true
            }
        }
    }

    fn expire(&mut self, now: Instant) {
        self.history.retain(|k, v| {
            let keep = now.duration_since(v.1) < WINDOW;
            if !keep && v.0 > MAX_PER_KEY {
                log::info!("Rate limit expired for [{}, {}]", k.0, k.1);
            }
            keep
        });
    }

    /// sendReports FUN_1402549a0: the body for the queued messages, or None ("No error messages
    /// to send"). The queue is cleared here, before and whatever the reply.
    pub fn take_body(&mut self, info: &ReportInfo) -> Option<String> {
        if self.queue.is_empty() {
            log::info!("No error messages to send");
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        log::info!("Sending {} error messages with report id: {id}", self.queue.len());
        let messages: Vec<Value> = std::mem::take(&mut self.queue)
            .into_iter()
            .map(|m| json!({"type": m.kind.to_string(), "path": m.path, "detail": m.detail, "time": m.time}))
            .collect();
        self.expire(Instant::now());
        let body = json!({
            "id": id,
            "loadedGeneration": info.loaded_generation,
            "currentGeneration": info.current_generation,
            "lastSyncTime": info.last_sync_time,
            "loadedTreeVersion": info.loaded_tree_version,
            "schemaVersion": info.schema_version,
            "result": info.result,
            "minimalSync": info.minimal_sync,
            "messages": messages,
        });
        Some(String::from_utf8(crate::content::qt_json(&body)).expect("JSON is UTF-8"))
    }

    /// The reply lambda FUN_140255520: 410 turns reporting off for the session.
    pub fn reply(&mut self, status: Option<u16>) {
        match status {
            Some(200..=299) => log::info!("Report sent successfully"),
            Some(300..=399) => {}
            s => {
                log::warn!("Error when sending report:{s:?}");
                if s == Some(410) {
                    log::info!("Disabling sync reporting");
                    if self.enabled {
                        log::info!("Change enable state to false");
                    }
                    self.queue.clear();
                    self.enabled = false;
                }
            }
        }
    }

    pub fn queued(&self) -> &[Msg] {
        &self.queue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_exemptions_cap_and_410() {
        let mut r = Reporter::default();
        let t0 = Instant::now();
        let k = Kind::Error(error::IMMUTABLE_FILE_DELETED);
        for _ in 0..3 {
            assert!(r.log_at(k, "a/b/c", "x", t0));
        }
        assert!(!r.log_at(k, "a/b/c", "x", t0), "fourth for the same key in the hour");
        assert!(r.log_at(k, "a/b/d", "x", t0), "another path is another key");
        assert!(r.log_at(k, ".tree", "x", t0) && r.log_at(k, ".tree", "x", t0) && r.log_at(k, ".tree", "x", t0) && r.log_at(k, ".tree", "x", t0));
        let up = Kind::Info(info::SCHEMA_VERSION_UPGRADED);
        for _ in 0..5 {
            assert!(r.log_at(up, "x", "", t0), "exempt kind");
        }
        assert!(r.log_at(k, "a/b/c", "x", t0 + WINDOW), "the window is an hour from the first");
        assert_eq!(k.to_string(), "syncerror:ImmutableFileDeleted");
        assert_eq!(Kind::Info(info::RANGE_REQUEST_ATTEMPTED).to_string(), "syncinfo:RangeRequestAttempted");

        let mut r = Reporter::default();
        for i in 0..120 {
            r.log_at(k, &format!("p{i}"), "", t0);
        }
        assert_eq!(r.queued().len(), 100);
        let body = r.take_body(&ReportInfo { result: "Success", schema_version: 3, ..Default::default() }).unwrap();
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["messages"].as_array().unwrap().len(), 100);
        assert_eq!(v["result"], "Success");
        assert!(body.starts_with("{\n    \"currentGeneration\": 0,\n    \"id\": "), "Qt's indented form, keys sorted");
        assert!(r.take_body(&ReportInfo::default()).is_none(), "cleared once sent");
        r.reply(Some(410));
        assert!(!r.log_at(k, "q", "", t0), "off for the session after 410");
    }
}
