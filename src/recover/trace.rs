//! rm_recover's tracing output. With `--trace-json` every event is one tracing-subscriber JSON
//! line on stdout, as captured from rm_recover.exe (docs/app/recovery.md section 4):
//!
//! `{"timestamp":"2026-12-02T23:46:31.695413Z","level":"DEBUG","fields":{"message":"..."},"target":"recovery_core::public_access"}`
//!
//! Fields keep the order of each event's metadata (docs/app/recovery-flash.md section 4).
//! Without `--trace-json` the line follows tracing's default text format (inferred: only the
//! JSON form was captured). Levels by `-v` count, measured under Wine
//! (scripts/rm-recover-sandbox.sh, 2026-12-03): the main fn's `v - 1 < 3 ? 2 - (v - 1) : WARN`
//! (0x140306004), so 1 INFO, 2 DEBUG, 3 TRACE, 0 and 4+ WARN; except that `--trace-json` with
//! no `-v` logs INFO, which is what lets the desktop app read the status lines. The help text's
//! "-v=DEBUG -vv=TRACE" is one step off.

use std::io::Write;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        }
    }
}

pub const RECOVERY: &str = "recovery_cli::recovery";
pub const FLASH: &str = "recovery_cli::flash";
pub const DOWNLOAD: &str = "recovery_core::download";
pub const PUBLIC_ACCESS: &str = "recovery_core::public_access";
pub const USB: &str = "recovery_core::usb";

#[derive(Debug, Clone, Copy)]
pub struct Tracer {
    pub json: bool,
    pub max: Level,
}

impl Tracer {
    pub fn new(json: bool, verbose: u8) -> Self {
        let max = match (json, verbose) {
            (true, 0) | (_, 1) => Level::Info,
            (_, 2) => Level::Debug,
            (_, 3) => Level::Trace,
            _ => Level::Warn,
        };
        Tracer { json, max }
    }

    /// One event: `message` first, then the other fields in order.
    pub fn event(&self, level: Level, target: &str, message: &str, fields: &[(&str, Value)]) {
        if level > self.max {
            return;
        }
        let line = self.line(level, target, message, fields, now_rfc3339());
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    fn line(&self, level: Level, target: &str, message: &str, fields: &[(&str, Value)], ts: String) -> String {
        if self.json {
            // Written by hand: serde_json's Map sorts keys, and tracing keeps them in order.
            let q = |s: &str| Value::String(s.into()).to_string();
            let mut f = format!("\"message\":{}", q(message));
            for (k, v) in fields {
                f.push_str(&format!(",{}:{v}", q(k)));
            }
            format!(
                "{{\"timestamp\":{},\"level\":{},\"fields\":{{{f}}},\"target\":{}}}",
                q(&ts),
                q(level.name()),
                q(target)
            )
        } else {
            let mut s = format!("{ts} {:>5} {target}: {message}", level.name());
            for (k, v) in fields {
                s.push_str(&format!(" {k}={v}"));
            }
            s
        }
    }
}

/// Prints to stdout and flushes, as the tool's `print!` lines are interleaved with events.
pub fn print(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// UTC now as tracing-subscriber writes it: microseconds and `Z`.
pub fn now_rfc3339() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    rfc3339(d.as_secs() as i64, d.subsec_micros())
}

fn rfc3339(secs: i64, micros: u32) -> String {
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{micros:06}Z", sod / 3600, sod / 60 % 60, sod % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_line_matches_the_captured_shape() {
        assert_eq!(rfc3339(1_764_719_191, 695413), "2025-12-02T23:46:31.695413Z");
        assert_eq!(rfc3339(0, 0), "1970-01-01T00:00:00.000000Z");
        assert_eq!(rfc3339(951_782_400, 1), "2000-02-29T00:00:00.000001Z");
        let t = Tracer::new(true, 0);
        let l = t.line(Level::Info, FLASH, "restore", &[("command", json!("restore")), ("progress", json!(50.0))], "T".into());
        assert_eq!(l, r#"{"timestamp":"T","level":"INFO","fields":{"message":"restore","command":"restore","progress":50.0},"target":"recovery_cli::flash"}"#);
        // Measured under Wine: (json, -v count) -> level.
        for (json, v, want) in [
            (true, 0, Level::Info),
            (false, 0, Level::Warn),
            (false, 1, Level::Info),
            (true, 2, Level::Debug),
            (false, 3, Level::Trace),
            (true, 4, Level::Warn),
            (false, 9, Level::Warn),
        ] {
            assert_eq!(Tracer::new(json, v).max, want, "json {json}, -v x{v}");
        }
    }
}
