//! DeviceRecovery (docs/app/recovery.md section 3): runs the recovery tool with `--trace-json`
//! and turns its tracing JSON lines into the progress, last task and results the Recovery
//! popup shows. The tool is reMarkable's rm_recover on Windows; ours is the `rm_recover` binary
//! built from src/recover, found beside rmclient by `tool_path()`.
//!
//! Never run a real recovery tool against Steven's tablet (../../CLAUDE.md).

use std::path::PathBuf;
use std::process::Stdio;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;

/// DeviceRecovery::Result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Outcome {
    UnexpectedMessage = 0,
    Ok = 1,
    Fail = 2,
    #[default]
    Pending = 3,
}

/// One parsed trace line (FUN_140bc4030): status, progress (-1 when absent), task ("" when
/// absent).
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    pub status: Outcome,
    pub progress: f64,
    pub task: String,
}

/// devicerecovery-json-parser.cpp: the text from the first `{` to the last `}` must be a JSON
/// object; Err carries the app's message. A missing `fields` or a `fields.command` other than
/// `command` (exact, case-sensitive) gives UnexpectedMessage.
pub fn parse_line(line: &str, command: &str) -> Result<Trace, &'static str> {
    if line.is_empty() {
        return Err("Object to parse is empty");
    }
    let (Some(a), Some(b)) = (line.find('{'), line.rfind('}')) else {
        return Err("Json trace message start and end char not found");
    };
    if b < a {
        return Err("Json trace message start and end char not found");
    }
    let v: Value = serde_json::from_str(&line[a..=b]).map_err(|_| "Error parsing Json document")?;
    let Some(obj) = v.as_object() else { return Err("Json document is not a Json object") };
    let mut t = Trace { status: Outcome::UnexpectedMessage, progress: -1.0, task: String::new() };
    let Some(fields) = obj.get("fields") else { return Ok(t) };
    // QJsonValue::toObject of a non-object is empty, so the command test then fails.
    let empty = serde_json::Map::new();
    let fields = fields.as_object().unwrap_or(&empty);
    if fields.get("command").and_then(Value::as_str) != Some(command) {
        return Ok(t);
    }
    t.status = match fields.get("status").and_then(Value::as_str) {
        Some("OK") => Outcome::Ok,
        Some("FAIL") => Outcome::Fail,
        _ => Outcome::Pending,
    };
    // QJsonValue::toDouble(default): non-numbers keep the default.
    if let Some(p) = fields.get("progress") {
        t.progress = p.as_f64().unwrap_or(-1.0);
    }
    if let Some(s) = fields.get("task") {
        t.task = s.as_str().unwrap_or_default().to_owned();
    }
    Ok(t)
}

/// What a run reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Trace(Trace),
    /// The process ended (or could not start): discoverDeviceFinished / recoveryFinished.
    Finished,
}

/// The app runs `applicationDirPath() + "/rm_recover.exe"`. Ours: `RMCLIENT_RECOVERY_TOOL`, or
/// `rm_recover` (`rm_recover.exe` on Windows) next to the rmclient binary, which in a macOS
/// app bundle is Contents/MacOS.
pub fn tool_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RMCLIENT_RECOVERY_TOOL") {
        return p.into();
    }
    let name = format!("rm_recover{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(&name))).unwrap_or_else(|| name.into())
}

/// The second argument: `discover-device`, `restore` (keep user data) or `reset`.
pub fn command(discover: bool, keep_user_data: bool) -> &'static str {
    match (discover, keep_user_data) {
        (true, _) => "discover-device",
        (false, true) => "restore",
        (false, false) => "reset",
    }
}

/// Run `tool --trace-json <command>` and report each line that parses and matches, then
/// Finished.
/// UX-FIX(devicerecovery process runner, docs/traces/recovery-usb.md row 7): the app reads
/// stdout only and parses each read as one chunk, so lines that arrive together are lost; we
/// read stdout and stderr line by line because a lost progress line leaves the page stale.
pub async fn run(tool: PathBuf, command: &'static str, events: UnboundedSender<Event>) {
    let mut cmd = Command::new(&tool);
    cmd.args(["--trace-json", command]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // QProcess on Windows starts a console program with CREATE_NO_WINDOW when the app has no
    // console (qprocess_win.cpp), so rm_recover runs without a console window of its own.
    #[cfg(windows)]
    // SAFETY: GetConsoleWindow takes nothing and only reads.
    if unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null() {
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let child = cmd.spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            let slot = if command == "discover-device" { "discoverDevice" } else { "startRecovery" };
            log::warn!("{slot}: Recovery process returned error value: {e} ({})", tool.display());
            events.send(Event::Finished).ok();
            return;
        }
    };
    let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    for r in [Box::new(out) as Box<dyn tokio::io::AsyncRead + Unpin + Send>, Box::new(err)] {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                tx.send(l).ok();
            }
        });
    }
    drop(tx);
    // devicerecovery.cpp's log lines: discoverDevice's lambda and handleRecoveryOutput.
    let slot = if command == "discover-device" { "discoverDevice" } else { "startRecovery" };
    while let Some(line) = rx.recv().await {
        log::info!("Recovery tool says: {line}");
        match parse_line(&line, command) {
            Ok(t) if t.status == Outcome::UnexpectedMessage => {
                log::warn!("{slot}: could not get status - unexpected message format")
            }
            Ok(t) => {
                events.send(Event::Trace(t)).ok();
            }
            Err(e) if slot == "discoverDevice" => log::warn!("discoverDevice: trace message not detected ({e})"),
            Err(e) => log::warn!("Could not parse recovery output - {e}"),
        }
    }
    match child.wait().await {
        Ok(s) => log::info!("{slot}: Recovery process returned success value: {s}"),
        Err(e) => log::warn!("{slot}: Recovery process returned error value: {e}"),
    }
    events.send(Event::Finished).ok();
}

/// DeviceRecovery's properties.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct State {
    pub progress: f64,
    pub last_task: String,
    pub discover_result: Outcome,
    pub recovery_result: Outcome,
}

impl State {
    /// discoverDevice / startRecovery before the process starts.
    pub fn start(&mut self, discover: bool) {
        // UX-FIX(devicerecovery.cpp FUN_140bc1d90, FUN_140bc2790): the app never resets the
        // results, so a run whose tool prints no status line keeps the previous run's OK: a
        // second discovery offers to flash a device that may be gone, and a second recovery
        // that dies early shows "Your reMarkable is recovered". We start each run Pending.
        if discover {
            self.discover_result = Outcome::Pending;
        } else {
            self.progress = 0.0;
            self.last_task.clear();
            self.recovery_result = Outcome::Pending;
        }
    }

    /// A matching trace line: lambda_2 of discoverDevice and handleRecoveryOutput.
    pub fn apply(&mut self, discover: bool, t: &Trace) {
        if discover {
            self.discover_result = t.status;
            return;
        }
        if t.progress >= 0.0 {
            self.progress = t.progress;
        }
        if !t.task.is_empty() {
            self.last_task = t.task.clone();
        }
        self.recovery_result = t.status;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(fields: &str) -> String {
        format!(r#"{{"timestamp":"2026-12-02T00:00:00Z","level":"INFO","fields":{fields},"target":"recovery_cli::recovery"}}"#)
    }

    #[test]
    fn statuses_and_command_match() {
        let ok = line(r#"{"message":"Detected a device in recovery mode","command":"discover-device","status":"OK"}"#);
        assert_eq!(parse_line(&ok, "discover-device").unwrap().status, Outcome::Ok);
        assert_eq!(parse_line(&ok, "restore").unwrap().status, Outcome::UnexpectedMessage);
        let fail = line(r#"{"command":"reset","status":"FAIL"}"#);
        assert_eq!(parse_line(&fail, "reset").unwrap().status, Outcome::Fail);
        let other = line(r#"{"command":"reset","status":"ok"}"#);
        assert_eq!(parse_line(&other, "reset").unwrap().status, Outcome::Pending, "case-sensitive");
        assert_eq!(parse_line(&line(r#"{"command":"reset"}"#), "reset").unwrap().status, Outcome::Pending);
        assert_eq!(parse_line(r#"{"level":"INFO"}"#, "reset").unwrap().status, Outcome::UnexpectedMessage);
    }

    #[test]
    fn progress_and_task() {
        let t = parse_line(&line(r#"{"command":"restore","progress":42.5,"task":"Flashing rootfs"}"#), "restore").unwrap();
        assert_eq!((t.progress, t.task.as_str()), (42.5, "Flashing rootfs"));
        let t = parse_line(&line(r#"{"command":"restore","progress":"x"}"#), "restore").unwrap();
        assert_eq!(t.progress, -1.0);
    }

    #[test]
    fn text_around_the_object_is_ignored() {
        let t = parse_line(&format!("uuu.stdout: {}  ", line(r#"{"command":"reset","status":"OK"}"#)), "reset").unwrap();
        assert_eq!(t.status, Outcome::Ok);
        assert_eq!(parse_line("no json here", "reset"), Err("Json trace message start and end char not found"));
        assert_eq!(parse_line("} {", "reset"), Err("Json trace message start and end char not found"));
        assert_eq!(parse_line("{not json}", "reset"), Err("Error parsing Json document"));
    }

    #[test]
    fn state_keeps_progress_and_task_unless_given() {
        let mut s = State::default();
        s.start(false);
        s.apply(false, &Trace { status: Outcome::Pending, progress: 10.0, task: "Download".into() });
        s.apply(false, &Trace { status: Outcome::Pending, progress: -1.0, task: String::new() });
        assert_eq!((s.progress, s.last_task.as_str()), (10.0, "Download"));
        s.apply(false, &Trace { status: Outcome::Ok, progress: 100.0, task: String::new() });
        assert_eq!(s.recovery_result, Outcome::Ok);
        // UX-FIX: the next run starts Pending, not with the previous OK.
        s.start(false);
        assert_eq!((s.recovery_result, s.progress), (Outcome::Pending, 0.0));
    }

    #[tokio::test]
    async fn a_missing_tool_finishes_without_a_result() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        run("/nonexistent/rm_recover".into(), "discover-device", tx).await;
        assert_eq!(rx.recv().await, Some(Event::Finished));
    }

    #[tokio::test]
    async fn a_fake_tool_reports_its_lines() {
        // A shell script standing in for the tool; it touches no device.
        let dir = std::env::temp_dir().join(format!("rmclient-recovery-{}", std::process::id()));
        let tool = crate::testutil::fake_program(
            &dir,
            "fake_recover",
            "#!/bin/sh\n[ \"$1\" = --trace-json ] || exit 2\necho 'starting'\necho '{\"fields\":{\"command\":\"'$2'\",\"progress\":50,\"task\":\"Flash\"}}'\necho '{\"fields\":{\"command\":\"'$2'\",\"status\":\"OK\"}}' >&2\n",
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        run(tool.clone(), "restore", tx).await;
        let mut got = Vec::new();
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(got.last(), Some(&Event::Finished));
        let traces: Vec<_> = got.iter().filter_map(|e| if let Event::Trace(t) = e { Some(t.clone()) } else { None }).collect();
        assert_eq!(traces.len(), 2);
        assert!(traces.iter().any(|t| t.progress == 50.0 && t.task == "Flash"));
        assert!(traces.iter().any(|t| t.status == Outcome::Ok));
    }
}
