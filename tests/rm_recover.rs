//! rm_recover end to end, entirely faked, on every OS: a sysfs-style device tree
//! (RM_RECOVER_SYSFS), a uuu shell script that logs its arguments and flips the fake device to
//! Linux mode on `FB: acmd reset` (run through Git's sh on Windows: rmclient::testutil), and a
//! local HTTP bucket (RM_RECOVER_BUCKET). Nothing reads real USB or the real bucket, and
//! nothing reaches Steven's tablet.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Rig {
    root: PathBuf,
    sysfs: PathBuf,
    bucket: String,
    tmp: PathBuf,
    uuu: PathBuf,
    log: PathBuf,
}

/// A bucket serving `dir`; each request's User-Agent is appended to `agents`.
fn serve(dir: PathBuf, agents: PathBuf) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            if r.read_line(&mut line).is_err() {
                continue;
            }
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().starts_with("user-agent:").then(|| h[11..].trim().to_string()) {
                    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&agents).unwrap();
                    let _ = writeln!(f, "{v}");
                }
            }
            let path = line.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
            let mut s = s;
            // `<object>.mode` bends the answer: `nolength` sends no Content-Length, `short` sends
            // one byte past the body, `drop` closes without an answer.
            let mode = std::fs::read_to_string(dir.join(format!("{path}.mode"))).unwrap_or_default();
            match std::fs::read(dir.join(&path)) {
                _ if mode.trim() == "drop" => {}
                Ok(b) if !path.contains("..") => {
                    let _ = match mode.trim() {
                        "nolength" => write!(s, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"),
                        "short" => write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len() + 1),
                        _ => write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()),
                    };
                    let _ = s.write_all(&b);
                }
                _ => {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
        }
    });
    format!("http://{addr}")
}

/// Writing a script and running one race on Linux: a child forked while another test's script
/// is open for writing holds that handle until it execs, and running the script meanwhile fails
/// with ETXTBSY ("text file busy"). Scripts are written under the write lock; children are
/// spawned under the read lock.
static SPAWN: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn put_exec(dir: &Path, name: &str, script: &str) -> PathBuf {
    let _w = SPAWN.write().unwrap_or_else(|e| e.into_inner());
    rmclient::testutil::fake_program(dir, name, script)
}

/// Where rm_recover's temp dir (std::env::temp_dir, so its artifacts folder) goes: TMPDIR on
/// Unix, TMP (then TEMP) on Windows.
fn temp_env(c: &mut Command, tmp: &Path) {
    c.env("TMPDIR", tmp).env("TMP", tmp).env("TEMP", tmp);
}

/// The error std gives for the same failed call on this OS, as rm_recover's Debug prints it.
fn os_error(r: std::io::Result<impl Sized>) -> String {
    format!("{:?}", r.err().expect("the call fails"))
}

fn put(p: &Path, b: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b).unwrap();
}

fn device(sysfs: &Path, name: &str, vid: &str, pid: &str) {
    put(&sysfs.join(name).join("idVendor"), format!("{vid}\n").as_bytes());
    put(&sysfs.join(name).join("idProduct"), format!("{pid}\n").as_bytes());
}

fn rig(tag: &str) -> Rig {
    let root = std::env::temp_dir().join(format!("rm_recover-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let sysfs = root.join("sys");
    std::fs::create_dir_all(&sysfs).unwrap();
    let b = root.join("bucket");
    put(&b.join("host/release-latest"), b"1.14.2\n");
    put(&b.join("device/release-latest"), b"3.28.0.172\n");
    let n = "remarkable-production-image-3.28.0.172-chiappa-public";
    for (suffix, body) in [(".ext4.verity.gz", "rootfs"), ("-imx-boot", "boot"), (".wic.zst", "wic"), (".wic.bmap", "bmap")] {
        put(&b.join(format!("device/3.28.0.172/public/chiappa/{n}/{n}{suffix}")), body.as_bytes());
    }
    let tmp = root.join("tmp");
    let log = root.join("uuu.log");
    let uuu = put_exec(
        &root,
        "uuu",
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\necho progress\necho note >&2\ncase \"$*\" in\n  *\"$FAIL_ON\"*) [ -n \"$FAIL_ON\" ] && exit 3;;\nesac\ncase \"$*\" in\n  *\"acmd reset\"*) echo 1040 > '{pid}';;\nesac\nexit 0\n",
            log = log.display(),
            pid = sysfs.join("3-1.4").join("idProduct").display()
        ),
    );
    Rig { bucket: serve(b, root.join("agents.log")), root, sysfs, tmp, uuu, log }
}

/// The rig's directory goes when the rig does, on a failed assert too.
impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Rig {
    fn run(&self, args: &[&str], fail_on: &str) -> (bool, String) {
        let (ok, out, _) = self.run_full(args, fail_on);
        (ok, out)
    }

    /// Exit status, stdout and stderr.
    fn run_full(&self, args: &[&str], fail_on: &str) -> (bool, String, String) {
        let _r = SPAWN.read().unwrap_or_else(|e| e.into_inner());
        let mut c = Command::new(env!("CARGO_BIN_EXE_rm_recover"));
        c.args(args).env("RM_RECOVER_SYSFS", &self.sysfs).env("RM_RECOVER_BUCKET", &self.bucket).env("RM_RECOVER_SECOND_MS", "1").env("FAIL_ON", fail_on).current_dir(&self.root);
        temp_env(&mut c, &self.tmp);
        let o = c.output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

fn json_lines(out: &str) -> Vec<serde_json::Value> {
    out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

#[test]
fn restore_runs_the_tatsu_family_sequence_and_waits_for_restart() {
    let r = rig("restore");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    device(&r.sysfs, "1-2", "1d6b", "0002");
    let uuu = r.uuu.to_string_lossy().into_owned();
    let (ok, out) = r.run(&["--trace-json", "--delay", "0", "--uuu", &uuu, "restore"], "bootloader_b");
    assert!(ok, "{out}");
    let data = r.tmp.join("reMarkable").join("data");
    let n = "remarkable-production-image-3.28.0.172-chiappa-public";
    let (img, imx, s) = (data.join(format!("{n}.ext4.verity.gz")), data.join(format!("{n}-imx-boot")), data.join("uuu-scripts"));
    let (fb, rootfs) = (s.join("flash-imxbootx-fb.uuu"), s.join("flash-rootfs.uuu"));
    let (img, imx, fb, rootfs) = (img.display(), imx.display(), fb.display(), rootfs.display());
    assert_eq!(
        r.calls(),
        [
            format!("-m 3:14 SDPS: boot -scanterm -f {imx} -scanlimited 0x800000"),
            format!("-m 3:14 -b {fb} {imx} bootloader"),
            format!("-m 3:14 -b {fb} {imx} bootloader_b"),
            format!("-m 3:14 -dm -b {rootfs} root_a {img}/* -raw2sparse"),
            format!("-m 3:14 -dm -b {rootfs} root_b {img}/* -raw2sparse"),
            "-m 3:14 FB: oem lock-reset".to_string(),
            "-m 3:14 FB: acmd reset".to_string(),
        ]
    );
    assert_eq!(std::fs::read(data.join(format!("{n}.ext4.verity.gz"))).unwrap(), b"rootfs");
    // Our own scripts are written out on first use.
    let ours = include_str!("../src/recover/uuu/flash-rootfs.uuu");
    assert_eq!(std::fs::read_to_string(data.join("uuu-scripts/flash-rootfs.uuu")).unwrap(), ours);
    // No discover-style detection and no artifacts listing in restore (recovery-runtime.md Q1),
    // and every file is downloaded again with the progress's last line.
    assert!(!out.contains("Detected a device") && !out.contains("Artifacts dir:"), "{out}");
    assert!(out.contains(&format!("Downloaded: 6 bytes to {img} in ")), "{out}");
    assert!(out.contains("uuu.stderr: note\n"));
    assert!(out.contains("Device has restarted, it seems like the recovery was successful!"));
    let ev = json_lines(&out);
    assert!(!ev.iter().any(|e| e["fields"]["usb_id"].is_string()));
    let steps: Vec<_> = ev.iter().filter(|e| e["fields"]["status"] == "PENDING").collect();
    assert_eq!(steps.len(), 7);
    assert_eq!(steps[0]["fields"]["task"], "SDPSBoot");
    assert_eq!(steps[6]["fields"]["progress"], 100.0);
    // Step 9 (the second bootloader) may fail: logged at INFO and the run goes on.
    assert!(ev.iter().any(|e| e["level"] == "INFO" && e["fields"]["message"].as_str().unwrap_or("").starts_with("uuu call failed")));
    let last = ev.last().unwrap();
    assert_eq!((&last["fields"]["status"], &last["fields"]["progress"]), (&"OK".into(), &100.0.into()));
    // The exe's own user agent on every request (pieces 0x1406b78c0, 0x14062260d).
    let agents = std::fs::read_to_string(r.root.join("agents.log")).unwrap();
    let ua = "rm_recover/1.14.1-runneradmin (Windows x86_64)";
    assert!(agents.lines().count() == 3 && agents.lines().all(|l| l == ua), "{agents}");
}

/// A tablet that never comes back in Linux mode: ten polls, then DeviceNotRestarted carrying the
/// command name (args+0x58, 0x1402f337f), not the usb path.
#[test]
fn restore_without_a_restart_is_device_not_restarted() {
    let r = rig("norestart");
    // The fake uuu flips 3-1.4 on `acmd reset`; a device at 3-2 stays in boot ROM mode.
    device(&r.sysfs, "3-2", "2edd", "0140");
    let uuu = r.uuu.to_string_lossy().into_owned();
    let (ok, out, err) = r.run_full(&["--delay", "0", "--uuu", &uuu, "restore"], "");
    assert!(!ok && err == "Error: Flash(DeviceNotRestarted(\"restore\"))\n", "{err}\n{out}");
    assert_eq!(r.calls().len(), 7);
    assert!(out.ends_with(&format!("{}.\n", ".".repeat(55))), "{out}");
}

#[test]
fn reset_downloads_the_disk_image_and_a_failed_step_stops_the_run() {
    let r = rig("reset");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    let uuu = r.uuu.to_string_lossy().into_owned();
    let (ok, out) = r.run(&["--trace-json", "--delay", "0", "--uuu", &uuu, "reset"], "flash-all-sdps");
    assert!(!ok, "{out}");
    let calls = r.calls();
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert!(calls[3].contains("-bmap -b") && calls[3].contains(".wic.zst/* -raw2sparse"));
    let n = "remarkable-production-image-3.28.0.172-chiappa-public";
    let bmap = r.tmp.join("reMarkable").join("data").join(format!("{n}.wic.bmap"));
    assert!(out.contains(&format!("bmap-download, Ok({bmap:?})\n")), "{out}");
    assert!(json_lines(&out).iter().any(|e| e["level"] == "ERROR"));
    assert!(!out.contains("Device has restarted"));
}

/// The exe prints the block map's download result and drops it (0x1402f6585 to 0x1402f6654):
/// a failed .wic.bmap is no error, its final line follows the print, and reset goes on to
/// -imx-boot and the flash.
#[test]
fn a_failed_block_map_is_printed_and_dropped() {
    let r = rig("bmapcut");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    let n = "remarkable-production-image-3.28.0.172-chiappa-public";
    let dir = format!("device/3.28.0.172/public/chiappa/{n}");
    put(&r.root.join(format!("bucket/{dir}/{n}.wic.bmap.mode")), b"short");
    let uuu = r.uuu.to_string_lossy().into_owned();
    let (ok, out) = r.run(&["--trace-json", "--delay", "0", "--uuu", &uuu, "reset"], "flash-all-sdps");
    assert!(!ok, "{out}");
    let data = r.tmp.join("reMarkable").join("data");
    let print = out.find("bmap-download, Err(Stream)\n").expect(&out);
    let last = out.find(&format!("Downloaded: 5 bytes to {}", data.join(format!("{n}.wic.bmap")).display())).expect(&out);
    let boot = out.find(&format!("Downloaded: 4 bytes to {}", data.join(format!("{n}-imx-boot")).display())).expect(&out);
    assert!(print < last && last < boot, "{out}");
    let calls = r.calls();
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert!(calls[3].contains("-bmap -b") && calls[3].contains(".wic.zst/* -raw2sparse"));
}

#[test]
fn discovery_refuses_what_is_not_one_device_in_boot_rom_mode() {
    let r = rig("discover");
    // Every FAIL is an error: exit 1 and the variant's Debug name on stderr (Q3).
    let (ok, out, err) = r.run_full(&["discover-device"], "");
    assert!(!ok && err == "Error: NoDeviceInRecovery\n", "{err}");
    assert!(out.contains("No device detected, connect with usb-cable and push power button to enter recovery mode, status: FAIL"));
    // A running tablet (Steven's, 04b3:4010) is found but not in recovery.
    device(&r.sysfs, "3-1", "04b3", "4010");
    let (ok, out) = r.run(&["--trace-json", "discover-device"], "");
    assert!(!ok && out.contains("possible device detected, but not in recovery mode"), "{out}");
    assert!(out.contains("No device in recovery mode detected, status: FAIL"));
    // restore: one device, not in boot ROM mode, fails in the image download's check, after
    // the scripts and uuu, with the error's Display as the message (recovery.rs:493).
    let (ok, out, err) = r.run_full(&["--trace-json", "--uuu", &r.uuu.to_string_lossy(), "restore"], "");
    assert!(!ok && r.calls().is_empty() && err == "Error: NoDeviceInRecovery\n", "{out}");
    let last = json_lines(&out).pop().unwrap();
    assert_eq!((&last["level"], &last["fields"]["message"]), (&"ERROR".into(), &"No device in recovery mode detected".into()));
    assert!(!out.contains("Waiting"), "the one device's path is found");
    device(&r.sysfs, "3-2", "2edd", "0150");
    let (ok, out, err) = r.run_full(&["discover-device"], "");
    assert!(out.contains("Mode: Linux, ProcessorFamily: None, usb-path: 3:1\nMode: ImxSdp, ProcessorFamily: Some(Tatsu), usb-path: 3:2\n"), "{out}");
    assert!(!ok && out.contains("Multiple devices detected") && err == "Error: MultipleDevicesInRecovery\n");
    let (ok, out) = r.run(&["--usbpath", "3:2", "discover-device"], "");
    assert!(ok && out.contains("Detected a device in recovery mode, status: OK"), "{out}");
    let (ok, out) = r.run(&["--trace-json", "--usbpath", "9:9", "discover-device"], "");
    assert!(!ok && out.starts_with("Waiting\n"), "{out}");
    assert!(out.contains("No device in recovery mode detected, status: FAIL") && out.contains(r#""usb_id":"UNKNOWN""#), "{out}");
    assert!(!out.contains("possible device detected"), "no 405 on the --usbpath branch");
    // restore among several: the Mode lines, then the one in boot ROM mode; two of them are
    // MultipleDevicesInRecovery.
    device(&r.sysfs, "3-3", "2edd", "0150");
    let (ok, out, err) = r.run_full(&["--trace-json", "--uuu", &r.uuu.to_string_lossy(), "restore"], "");
    assert!(!ok && err == "Error: MultipleDevicesInRecovery\n" && out.contains("usb-path: 3:3\n"), "{out}");
    assert_eq!(
        json_lines(&out).pop().unwrap()["fields"]["message"],
        "Multiple devices in recovery mode detected, use usbpath argument to differentiate or disconnect!"
    );
    let (ok, out) = r.run(&["--usbpath", "9:9", "--uuu", &r.uuu.to_string_lossy(), "restore"], "");
    assert!(!ok && out.contains("Waiting\n"), "{out}");
    put(&r.tmp.join("reMarkable/data/leftover.bin"), b"12345");
    let (_, out) = r.run(&["artifacts"], "");
    assert!(out.contains("Artifacts dir: ") && out.contains("F leftover.bin 5 bytes\n"), "{out}");
    // --clear prints the folder and how many entries it removed, keeping the folder, with no
    // listing (the uuu-scripts folder and leftover.bin here; --uuu kept uuu out of it).
    let (ok, out) = r.run(&["artifacts", "--clear"], "");
    let lines: Vec<&str> = out.lines().collect();
    assert!(ok && lines.len() == 2 && lines[0].starts_with("Artifacts dir: ") && lines[1] == "Removed 2 things.", "{out}");
    assert_eq!(std::fs::read_dir(r.tmp.join("reMarkable").join("data")).unwrap().count(), 0);
    let (_, out) = r.run(&["check-version"], "");
    assert!(out.contains("Latest release: \tVersion { major: 1, minor: 14, patch: 2 }\n\t\tthis version has changes based on a version older than the latest release"), "{out}");
}

/// rmclient's Recovery page (src/recovery.rs) driving this binary, through a wrapper that sets
/// the fakes, as the page runs `rm_recover --trace-json <command>`.
#[tokio::test]
#[allow(clippy::await_holding_lock)] // SPAWN, below
async fn the_recovery_page_reads_this_tool() {
    use rmclient::recovery::{Event, Outcome, State, run};
    let r = rig("page");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    #[cfg(unix)]
    let tool = put_exec(
        &r.root,
        "rm_recover",
        &format!(
            "#!/bin/sh\nexport RM_RECOVER_SYSFS='{}' RM_RECOVER_BUCKET='{}' RM_RECOVER_SECOND_MS=1 TMPDIR='{}'\nexec '{}' --uuu '{}' --delay 0 \"$@\"\n",
            r.sysfs.display(),
            r.bucket,
            r.tmp.display(),
            env!("CARGO_BIN_EXE_rm_recover"),
            r.uuu.display()
        ),
    );
    // The same wrapper as a batch file.
    #[cfg(windows)]
    let tool = {
        let p = r.root.join("rm_recover.cmd");
        let t = r.tmp.display();
        let body = format!(
            "@set RM_RECOVER_SYSFS={}\r\n@set RM_RECOVER_BUCKET={}\r\n@set RM_RECOVER_SECOND_MS=1\r\n@set TMP={t}\r\n@set TEMP={t}\r\n@\"{}\" --uuu \"{}\" --delay 0 %*\r\n",
            r.sysfs.display(),
            r.bucket,
            env!("CARGO_BIN_EXE_rm_recover"),
            r.uuu.display()
        );
        put(&p, body.as_bytes());
        p
    };
    let mut s = State::default();
    for (discover, command) in [(true, "discover-device"), (false, "restore")] {
        s.start(discover);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // Held across the await on purpose: run spawns inside, and this test's runtime is
        // single-threaded, so nothing else here waits on the lock.
        {
            let _spawning = SPAWN.read().unwrap_or_else(|e| e.into_inner());
            run(tool.clone(), command, tx).await;
        }
        while let Ok(Event::Trace(t)) = rx.try_recv() {
            s.apply(discover, &t);
        }
    }
    assert_eq!(s.discover_result, Outcome::Ok);
    assert_eq!((s.recovery_result, s.progress, s.last_task.as_str()), (Outcome::Ok, 100.0, "FBReset"));
    assert_eq!(r.calls().len(), 7);
}

/// No --uuu: the exe fetches host/<its own major.minor.patch>/<triple>-public/bin/uuu, and a
/// failed fetch is INFO under restore and ERROR under reset (recovery.rs:473 and 539).
#[test]
fn uuu_comes_from_the_exes_own_version() {
    let r = rig("uuufetch");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    let level = |out: &str| {
        json_lines(out)
            .into_iter()
            .find(|v| v["fields"]["message"].as_str().is_some_and(|m| m.starts_with("No uuu in path")))
            .map(|v| v["level"].as_str().unwrap().to_string())
    };
    // The status is not checked, so the fetch fails here on the missing length (Other).
    let host = rmclient::recover::store::host();
    let b = r.root.join("bucket").join(format!("host/1.14.1/{}-public/bin/{}", host.triple, host.uuu));
    put(&b, b"");
    let mode = b.with_file_name(format!("{}.mode", host.uuu));
    put(&mode, b"nolength");
    let (ok, out, err) = r.run_full(&["--trace-json", "--delay", "0", "restore"], "");
    assert!(!ok && err == "Error: Download(Other)\n", "{err}");
    assert_eq!(level(&out).as_deref(), Some("INFO"), "{out}");
    // A --uuu path that does not exist falls back to the bucket (Q5).
    let (_, out) = r.run(&["--trace-json", "--delay", "0", "--uuu", "/nonexistent/uuu", "restore"], "");
    assert_eq!(level(&out).as_deref(), Some("INFO"), "{out}");
    let (_, out) = r.run(&["--trace-json", "--delay", "0", "reset"], "");
    assert_eq!(level(&out).as_deref(), Some("ERROR"), "{out}");
    std::fs::remove_file(&mode).unwrap();
    put(&b, &std::fs::read(&r.uuu).unwrap());
    let (_, out, err) = r.run_full(&["--delay", "0", "restore"], "");
    if cfg!(windows) {
        // The fake is a batch file, which Windows will not start as uuu.exe; that it was
        // fetched and started shows in the failure to start it, with the error Windows gives
        // for that file (193 or 216, by Windows version).
        let fetched = r.tmp.join("reMarkable").join("data").join("uuu.exe");
        let code = std::process::Command::new(&fetched).spawn().unwrap_err().raw_os_error().unwrap();
        assert!(err.contains("Flash(IO(") && err.contains(&format!("code: {code}")), "{err}\n{out}");
    } else {
        assert!(!r.calls().is_empty(), "the fetched uuu ran: {out}");
    }
}

/// Each failing step of the download builds the exe's variant (docs/app/recovery-flash.md
/// section 5), printed as `Error: Download(<variant Debug>)`.
#[test]
fn download_failures_print_the_exes_variant() {
    let r = rig("dlerr");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    let uuu = r.uuu.to_string_lossy().into_owned();
    let args = ["--delay", "0", "--uuu", uuu.as_str(), "restore"];
    let n = "remarkable-production-image-3.28.0.172-chiappa-public";
    let obj = |suffix: &str| r.root.join("bucket").join(format!("device/3.28.0.172/public/chiappa/{n}/{n}{suffix}"));
    let mode = |suffix: &str, m: &[u8]| put(&obj(&format!("{suffix}.mode")), m);

    // A body that ends before its length: the chunk fails, Stream.
    mode(".ext4.verity.gz", b"short");
    let (ok, out, err) = r.run_full(&args, "");
    assert!(!ok && err == "Error: Download(Stream)\n", "{err}");
    // The progress task still prints its final line once the sender is dropped, with the total,
    // after the ERROR event (as observed under Wine).
    let last = format!("\rDownloaded: 7 bytes to {}", r.tmp.join("reMarkable").join("data").join(format!("{n}.ext4.verity.gz")).display());
    let after = |out: &str, last: &str| out.find("Dowload module error").is_some_and(|e| out.find(last).is_some_and(|l| l > e));
    assert!(after(&out, &last), "{out}");

    // No answer: the request fails, Anyhow with the reqwest error's Debug.
    mode(".ext4.verity.gz", b"drop");
    let (ok, _, err) = r.run_full(&args, "");
    let url = format!("{}/device/3.28.0.172/public/chiappa/{n}/{n}.ext4.verity.gz", r.bucket);
    assert!(!ok && err.starts_with(&format!("Error: Download(Anyhow(\"reqwest::Error {{ kind: Request, url: \\\"{url}\\\"")), "{err}");
    std::fs::remove_file(obj(".ext4.verity.gz.mode")).unwrap();

    // A folder where the target goes: creating the file fails, Io.
    let target = r.tmp.join("reMarkable").join("data").join(format!("{n}-imx-boot"));
    std::fs::create_dir_all(&target).unwrap();
    let (ok, out, err) = r.run_full(&args, "");
    assert!(!ok && err == format!("Error: Download(Io({}))\n", os_error(std::fs::File::create(&target))), "{err}");
    assert!(after(&out, &format!("\rDownloaded: 4 bytes to {}", target.display())), "{out}");
    std::fs::remove_dir(&target).unwrap();

    // A missing object is a 404, saved like any other (no status check), and the run goes on.
    std::fs::remove_file(obj("-imx-boot")).unwrap();
    let (ok, out, err) = r.run_full(&args, "");
    assert!(ok, "{err}\n{out}");
    assert_eq!(std::fs::metadata(&target).unwrap().len(), 0);
}

/// check-version's GET failing: Download carrying FUN_1402fe110's Anyhow, the error's Display.
#[test]
fn check_version_without_an_answer_is_download_anyhow() {
    let r = rig("cvdrop");
    put(&r.root.join("bucket/host/release-latest.mode"), b"drop");
    let (ok, _, err) = r.run_full(&["check-version"], "");
    assert!(!ok);
    assert_eq!(err, format!("Error: Download(Anyhow(\"error sending request for url ({}/host/release-latest)\"))\n", r.bucket));
}

/// No writable artifacts folder: the scripts step's FUN_140349e30 gives Destination, logged as
/// the uuu failure; the artifacts command gives the same error.
#[test]
fn no_writable_artifacts_folder_is_download_destination() {
    let r = rig("nodest");
    device(&r.sysfs, "3-1.4", "2edd", "0140");
    put(&r.tmp.join("reMarkable"), b"");
    put(&r.root.join("data"), b"");
    let want = "Error: Download(Destination(\"No writable paths to store artifacts in\"))\n";
    let (ok, out, err) = r.run_full(&["--trace-json", "--delay", "0", "restore"], "");
    assert!(!ok && err == want, "{err}");
    let ev = json_lines(&out);
    assert!(ev.iter().any(|e| e["level"] == "INFO" && e["fields"]["message"] == "No uuu in path error Dowload module error"), "{out}");
    let (ok, _, err) = r.run_full(&["artifacts"], "");
    assert!(!ok && err == want, "{err}");
}

/// The exe unwraps the uuu-scripts folder and each script write (download.rs:157 and 179), so
/// a file in the folder's place panics (exit 101).
#[test]
fn an_unwritable_scripts_folder_panics() {
    let r = rig("noscripts");
    put(&r.tmp.join("reMarkable/data/uuu-scripts"), b"");
    let _r = SPAWN.read().unwrap_or_else(|e| e.into_inner());
    let mut c = Command::new(env!("CARGO_BIN_EXE_rm_recover"));
    c.args(["--delay", "0", "restore"]).env("RM_RECOVER_SYSFS", &r.sysfs).env("RM_RECOVER_BUCKET", &r.bucket).current_dir(&r.root);
    temp_env(&mut c, &r.tmp);
    let o = c.output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(101), "{err}");
    let want = os_error(std::fs::create_dir(r.tmp.join("reMarkable/data/uuu-scripts")));
    assert!(err.contains(&format!("called `Result::unwrap()` on an `Err` value: {want}")) && want.contains("AlreadyExists"), "{err}");
}

/// A check-version answer that is not a version: ErrorParsingMarker carrying it (0x1403082ff).
#[test]
fn check_version_garbage_is_error_parsing_marker() {
    let r = rig("cvgarbage");
    put(&r.root.join("bucket/host/release-latest"), b"not a version\n");
    let (ok, _, err) = r.run_full(&["check-version"], "");
    assert!(!ok && err == "Error: Download(ErrorParsingMarker(\"not a version\"))\n", "{err}");
}
