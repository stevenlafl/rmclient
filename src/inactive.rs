//! The library's "excluded from sync" badge (Entry +0x88), docs/traces/inactive.md sections 2
//! and 4. UI state only: nothing is written or sent. In Limited mode (`sync:fox`) an entry is
//! badged when it has not been touched for SYNC_ACTIVE_PERIOD_MS, or when a sync run reports it
//! inactive (the cloud answered 402); in any other mode no entry is.

use crate::api::ProtocolFlag;
use crate::library::{Entry, Kind};
use std::collections::{HashMap, HashSet};

/// FUN_1401332b0: an integer environment value, negative read as 0.
fn env_ms(name: &str, default: i64) -> i64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(default).max(0)
}

pub struct Inactivity {
    /// SYNC_ACTIVE_PERIOD_MS, read once (helper constructor).
    period_ms: i64,
    flag: ProtocolFlag,
    /// UserInfo.createdAt, ms since the epoch.
    created_at: Option<i64>,
    excluded: HashSet<String>,
    /// When the refresh timer fires next (UI clock, seconds); None while it is stopped.
    next_refresh: Option<f64>,
}

impl Default for Inactivity {
    fn default() -> Self {
        Inactivity { period_ms: env_ms("SYNC_ACTIVE_PERIOD_MS", 4_320_000_000), flag: ProtocolFlag::None, created_at: None, excluded: HashSet::new(), next_refresh: None }
    }
}

impl Inactivity {
    pub fn is_excluded(&self, id: &str) -> bool {
        self.excluded.contains(id)
    }

    /// isInactiveAt FUN_140137470: only in Limited mode, `date < now - period`.
    fn inactive_at(&self, date_ms: i64, now_ms: i64) -> bool {
        self.flag == ProtocolFlag::Limited && date_ms < now_ms - self.period_ms
    }

    /// updateInactivity FUN_140137030 for one entry.
    fn update_one(&mut self, e: &Entry, times: &HashMap<&str, i64>, now_ms: i64) {
        if self.flag == ProtocolFlag::Limited {
            // Already excluded: the timestamp rule never makes it active again in Limited.
            if self.excluded.contains(&e.id) {
                return;
            }
            // An account younger than the period never gets the badge from timestamps.
            if let Some(c) = self.created_at
                && !self.inactive_at(c, now_ms)
            {
                return;
            }
        }
        let t = match e.kind {
            Kind::Collection => times.get(e.id.as_str()).copied().unwrap_or(e.last_modified),
            _ => e.last_modified.max(e.last_opened),
        };
        if self.inactive_at(t, now_ms) {
            self.excluded.insert(e.id.clone());
        } else {
            self.excluded.remove(&e.id);
        }
    }

    /// A folder's time (FUN_140697060): the max lastModified of the folder and everything under
    /// it; documents count by lastModified only here.
    fn folder_times(entries: &[Entry]) -> HashMap<&str, i64> {
        let mut t: HashMap<&str, i64> = HashMap::new();
        for e in entries {
            let mut id = e.id.as_str();
            let mut parent = e.parent.as_str();
            let v = e.last_modified;
            if e.kind == Kind::Collection {
                let x = t.entry(id).or_insert(v);
                *x = (*x).max(v);
            }
            // Walk up, raising each ancestor (guarded against cycles).
            for _ in 0..entries.len() {
                if parent.is_empty() || parent == id {
                    break;
                }
                let x = t.entry(parent).or_insert(v);
                *x = (*x).max(v);
                id = parent;
                parent = entries.iter().find(|p| p.id == parent).map_or("", |p| p.parent.as_str());
            }
        }
        t
    }

    /// updateEntriesInactive FUN_140136ec0: every entry ("updating inactive entries").
    pub fn update_all(&mut self, entries: &[Entry], now_ms: i64) {
        log::debug!("updating inactive entries");
        let times = Self::folder_times(entries);
        for e in entries {
            self.update_one(e, &times, now_ms);
        }
        let ids: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        self.excluded.retain(|id| ids.contains(id.as_str()));
    }

    /// requestProtocol FUN_140120350 into setProtocolFlag FUN_140137500. requestProtocol stores
    /// createdAt but calls the helper only when the flag changes, and never for None (the
    /// helper keeps its state). Returns true when a full sync should be requested (the old
    /// flag was Limited, 0x1401375f7).
    pub fn set_protocol(&mut self, flag: ProtocolFlag, created_at: Option<i64>, entries: &[Entry], now: f64, now_ms: i64) -> bool {
        if flag == self.flag || flag == ProtocolFlag::None {
            return false;
        }
        // The timer starts for Limited when it is not running; any other call stops it (so a
        // second Limited call with a new createdAt stops a running timer, as the app does).
        self.next_refresh = if flag == ProtocolFlag::Limited && self.next_refresh.is_none() { Some(now + Self::refresh_s()) } else { None };
        let old = self.flag;
        self.flag = flag;
        self.created_at = created_at;
        log::info!(" - set protocolFlag to {}", flag as i32);
        if old == ProtocolFlag::Limited || flag == ProtocolFlag::Limited {
            self.update_all(entries, now_ms);
        }
        old == ProtocolFlag::Limited
    }

    /// SYNC_REFRESH_INACTIVE_MS, read on each timer start.
    fn refresh_s() -> f64 {
        env_ms("SYNC_REFRESH_INACTIVE_MS", 3_600_000) as f64 / 1000.0
    }

    /// The refresh timer: runs the full pass when due. Returns the seconds until the next.
    pub fn tick(&mut self, entries: &[Entry], now: f64, now_ms: i64) -> Option<f64> {
        let due = self.next_refresh?;
        if now >= due {
            self.update_all(entries, now_ms);
            self.next_refresh = Some(now + Self::refresh_s());
        }
        self.next_refresh.map(|t| (t - now).max(0.0))
    }

    /// A finished run's inactive entries (FinishedAction): set, never cleared from here.
    pub fn finished(&mut self, ids: &[String]) {
        if self.flag == ProtocolFlag::Limited {
            self.excluded.extend(ids.iter().cloned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    fn entry(id: &str, kind: Kind, parent: &str, modified: i64, opened: i64) -> Entry {
        Entry {
            file_type: Default::default(),
            page_count: 0,
            last_opened_page: 0,
            current_page: 0,
            id: id.into(),
            name: id.into(),
            kind,
            parent: parent.into(),
            last_modified: modified,
            created: 0,
            last_opened: opened,
            size_bytes: 0,
            cover_page_number: -1,
            locked_by_password: false,
            pinned: false,
            tags: vec![],
            page_tags: vec![],
            page_ids: vec![],
            index_thumbnails: true,
        }
    }

    #[test]
    fn fifty_days_untouched_in_limited_mode() {
        let now = 1000 * DAY;
        let es = vec![
            entry("old", Kind::Document, "", now - 60 * DAY, now - 55 * DAY),
            entry("opened", Kind::Document, "", now - 60 * DAY, now - 10 * DAY),
            entry("f", Kind::Collection, "", now - 90 * DAY, 0),
            entry("inner", Kind::Document, "f", now - 5 * DAY, 0),
            entry("g", Kind::Collection, "", now - 90 * DAY, 0),
            entry("inner2", Kind::Document, "g", now - 80 * DAY, now),
        ];
        let mut a = Inactivity::default();
        assert!(!a.set_protocol(ProtocolFlag::Limited, Some(now - 400 * DAY), &es, 0.0, now));
        let ex = |a: &Inactivity| es.iter().filter(|e| a.is_excluded(&e.id)).map(|e| e.id.as_str()).collect::<Vec<_>>();
        // A folder counts its children's lastModified, not their lastOpened.
        assert_eq!(ex(&a), ["old", "g"]);
        // Opening does not clear the badge in Limited.
        let mut es2 = es.clone();
        es2[0].last_opened = now;
        a.update_all(&es2, now);
        assert!(a.is_excluded("old"));
        // A young account gets no badge from timestamps, but a run's 402 list still sets it.
        let mut y = Inactivity::default();
        y.set_protocol(ProtocolFlag::Limited, Some(now - 10 * DAY), &es, 0.0, now);
        assert!(ex(&y).is_empty());
        y.finished(&["opened".into()]);
        assert_eq!(ex(&y), ["opened"]);
        // Full mode clears everything and asks for a full sync.
        assert!(a.set_protocol(ProtocolFlag::Full, Some(now - 400 * DAY), &es, 0.0, now));
        assert!(ex(&a).is_empty());
    }

    #[test]
    fn the_refresh_timer_runs_hourly_in_limited_only() {
        let mut a = Inactivity::default();
        assert_eq!(a.tick(&[], 0.0, 0), None);
        a.set_protocol(ProtocolFlag::Limited, None, &[], 10.0, 0);
        assert_eq!(a.tick(&[], 10.0, 0), Some(3600.0));
        assert_eq!(a.tick(&[], 3610.0, 0), Some(3600.0));
        a.set_protocol(ProtocolFlag::Full, None, &[], 20.0, 0);
        assert_eq!(a.tick(&[], 5000.0, 0), None);
    }

    #[test]
    fn only_a_flag_change_to_a_sync_scope_reaches_the_helper() {
        let mut a = Inactivity::default();
        assert!(!a.set_protocol(ProtocolFlag::Limited, Some(1), &[], 0.0, 0));
        // A createdAt-only change and a change to None do nothing.
        assert!(!a.set_protocol(ProtocolFlag::Limited, Some(2), &[], 1.0, 0));
        assert_eq!(a.created_at, Some(1));
        assert!(!a.set_protocol(ProtocolFlag::None, None, &[], 2.0, 0));
        assert_eq!(a.flag, ProtocolFlag::Limited);
        assert!(a.set_protocol(ProtocolFlag::Full, Some(2), &[], 3.0, 0));
    }
}
