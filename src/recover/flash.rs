//! rm_recover's flash routine (FUN_1402ee720, cli/src/flash.rs; docs/app/recovery-flash.md
//! sections 1 to 5): one `uuu -m <usbpath> ...` process per step, a trace event after each, then
//! a wait for the tablet to come back in Linux mode.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};

use super::trace::{self, FLASH, Level, Tracer};
use super::usb::{self, Mode};

/// The 16-entry table (switch 0x1406b8b60): task name and the pieces after `-m <usbpath>`.
/// `@S/` is the scripts folder, `IMX` the -imx-boot file, `IMG` the image, `ACTION` the lock
/// action, `KEY` the SSH key.
pub const STEPS: [(&str, &[&str]); 16] = [
    ("SDPBoot", &["SDP:", "boot", "-f", "IMX"]),
    ("SDPSBoot", &["SDPS:", "boot", "-scanterm", "-f", "IMX", "-scanlimited", "0x800000"]),
    ("SDPVDelay", &["SDPV:", "delay", "1000"]),
    ("SDPVWRite", &["SDPV:", "write", "-f", "IMX", "-skipspl"]),
    ("SDPVJump", &["SDPV:", "jump"]),
    ("FuseBootCha", &["-b", "@S/fuse.uuu", "IMX"]),
    ("FBFactoryReset", &["FB:", "oem", "factory-reset"]),
    ("FBLockUnlock", &["FB:", "oem", "ACTION"]),
    ("FBWriteUBootA", &["-b", "@S/flash-imxbootx-fb.uuu", "IMX", "bootloader"]),
    ("FBWriteUBootB", &["-b", "@S/flash-imxbootx-fb.uuu", "IMX", "bootloader_b"]),
    ("FBFlashAll", &["-bmap", "-b", "@S/flash-all.uuu", "IMX", "IMG/*", "-raw2sparse"]),
    ("FBFlashAllCha", &["-bmap", "-b", "@S/flash-all-sdps.uuu", "IMX", "IMG/*", "-raw2sparse"]),
    ("FBFlashRootfsA", &["-dm", "-b", "@S/flash-rootfs.uuu", "root_a", "IMG/*", "-raw2sparse"]),
    ("FBFlashRootfsB", &["-dm", "-b", "@S/flash-rootfs.uuu", "root_b", "IMG/*", "-raw2sparse"]),
    ("FBReset", &["FB:", "acmd", "reset"]),
    ("FBSSHPubKey", &["-b", "@S/flash-ssh-authorized-keys.uuu", "KEY"]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Op 2: the whole eMMC from the .wic.
    Reset,
    /// Op 3: both bootloaders and both root partitions; the user partition stays.
    Restore,
}

impl Op {
    pub fn command(self) -> &'static str {
        match self {
            Op::Reset => "reset",
            Op::Restore => "restore",
        }
    }
}

/// The step list for an operation and processor family (switch 0x1406b8b38 for families 2, 4
/// and 5, 0x1406b8b4c for family 1). None where the routine refuses the device.
pub fn sequence(op: Op, family: u8) -> Option<&'static [u8]> {
    Some(match (op, family) {
        (Op::Restore, 2 | 4 | 5) => &[1, 8, 9, 12, 13, 7, 14],
        (Op::Reset, 2 | 4 | 5) => &[1, 8, 9, 11, 15, 7, 14],
        (Op::Restore, 1) => &[0, 3, 4, 8, 9, 12, 13, 7, 14],
        (Op::Reset, 1) => &[0, 3, 4, 8, 9, 10, 15, 7, 14],
        _ => return None,
    })
}

#[derive(Debug)]
pub enum FlashError {
    UnExpectedDeviceMode(String),
    NoDevice,
    UUUFailure(i32),
    DeviceNotRestarted(String),
    IO(std::io::Error),
}

pub struct Flash<'a> {
    pub op: Op,
    pub usbpath: String,
    pub uuu: PathBuf,
    pub scripts: PathBuf,
    pub imx: PathBuf,
    pub image: PathBuf,
    /// The SSH key for step 15; restore and reset pass none, so it is skipped.
    pub key: Option<PathBuf>,
    pub delay: Duration,
    /// Echo uuu's stdout (`uuu.stdout:`): the `-v` count is not 0 (Cli+0xb9, FUN_14014bb30).
    pub echo_stdout: bool,
    /// One second of the restart wait (shortened only by tests).
    pub second: Duration,
    pub tracer: &'a Tracer,
}

impl Flash<'_> {
    fn argv(&self, step: u8, action: &str) -> Vec<String> {
        let mut v = vec!["-m".to_string(), self.usbpath.clone()];
        let s = |p: &Path| p.to_string_lossy().into_owned();
        for piece in STEPS[step as usize].1 {
            v.push(match *piece {
                "IMX" => s(&self.imx),
                "IMG/*" => format!("{}/*", s(&self.image)),
                "ACTION" => action.to_string(),
                "KEY" => self.key.as_deref().map(s).unwrap_or_default(),
                p if p.starts_with("@S/") => s(&self.scripts.join(&p[3..])),
                p => p.to_string(),
            });
        }
        v
    }

    /// The routine from the mode check to the restart wait.
    pub async fn run(&self) -> Result<(), FlashError> {
        // The lookup by path again at the start (0x1402ef3bc); nothing there is NoDevice (r12d = 1
        // at 0x1402ef3c5, stored as the error's discriminant at 0x1402f39b6).
        let Some(dev) = usb::lookup(self.tracer, &self.usbpath) else { return Err(FlashError::NoDevice) };
        let family = match (dev.mode, dev.family) {
            (Mode::ImxSdp, Some(f)) if [1, 2, 4, 5].contains(&f) => f,
            (m, _) => return Err(FlashError::UnExpectedDeviceMode(m.name().into())),
        };
        let seq = sequence(self.op, family).expect("families 1, 2, 4 and 5 have sequences");
        // The lock action: restore and reset pass None, mapped to Reset, sent as `lock-reset`.
        let action = "lock-reset";
        let command = self.op.command();
        let run_start = Instant::now();
        for (i, &step) in seq.iter().enumerate() {
            if step == 15 && self.key.is_none() {
                continue;
            }
            if step == 7 {
                self.tracer.event(Level::Info, FLASH, &format!("Lock-unlock action: {action}"), &[]);
            }
            let start = Instant::now();
            let argv = self.argv(step, action);
            let code = self.uuu(&argv).await.map_err(FlashError::IO)?;
            if code != 0 {
                let msg = format!("uuu call failed for {argv:?} with code: {code}");
                if step == 9 {
                    self.tracer.event(Level::Info, FLASH, &msg, &[]);
                } else {
                    self.tracer.event(Level::Error, FLASH, &msg, &[]);
                    return Err(FlashError::UUUFailure(code));
                }
            }
            let progress = (i + 1) as f64 * 100.0 / seq.len() as f64;
            trace::print(&format!(
                "Command completed in {:.1}s, total {:.1}s [uuu {}]\n",
                start.elapsed().as_secs_f64(),
                run_start.elapsed().as_secs_f64(),
                argv.join(" ")
            ));
            self.tracer.event(
                Level::Info,
                FLASH,
                command,
                &[
                    ("command", json!(command)),
                    ("task", json!(STEPS[step as usize].0)),
                    ("progress", json!(progress)),
                    ("status", json!("PENDING")),
                    // FUN_14014c1b0: the operation's name.
                    ("flashmode_cmd", json!(command)),
                ],
            );
            tokio::time::sleep(self.delay).await;
        }
        self.wait_for_restart(command).await
    }

    /// Runs one uuu: stdin null, stdout and stderr piped, the working directory inherited.
    async fn uuu(&self, argv: &[String]) -> std::io::Result<i32> {
        let mut child = tokio::process::Command::new(&self.uuu)
            .args(argv)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut err = BufReader::new(child.stderr.take().unwrap()).lines();
        let (mut out_open, mut err_open) = (true, true);
        while out_open || err_open {
            tokio::select! {
                l = out.next_line(), if out_open => match l? {
                    Some(l) => {
                        if self.echo_stdout {
                            let l = clean_uuu_line(&l);
                            if !l.is_empty() {
                                trace::print(&format!("uuu.stdout: {l}\n"));
                            }
                        }
                    }
                    None => out_open = false,
                },
                l = err.next_line(), if err_open => match l? {
                    Some(l) => trace::print(&format!("uuu.stderr: {l}\n")),
                    None => err_open = false,
                },
            }
        }
        Ok(child.wait().await?.code().unwrap_or(-1))
    }

    /// Up to 55 s of dots, polling after 1, 3, 6 ... 55 s for a Linux-mode id at the same path.
    /// Each poll is the lookup by path (0x1402f3309), which prints "Waiting" while
    /// nothing is at the path (the interleaving with the dots is inferred).
    async fn wait_for_restart(&self, command: &str) -> Result<(), FlashError> {
        for n in 1..=10 {
            for _ in 0..n {
                tokio::time::sleep(self.second).await;
                trace::print(".");
            }
            let back = usb::lookup(self.tracer, &self.usbpath).is_some_and(|d| d.mode == Mode::Linux);
            if back {
                trace::print(".\n");
                trace::print("\nDevice has restarted, it seems like the recovery was successful!\n");
                self.tracer.event(
                    Level::Info,
                    FLASH,
                    command,
                    &[
                        ("command", json!(command)),
                        ("progress", json!(100.0)),
                        ("status", json!("OK")),
                        // The FlashArgs usbpath, recorded with record_str (0x140350ac0).
                        ("uuu_usbpath", json!(self.usbpath)),
                    ],
                );
                return Ok(());
            }
        }
        trace::print(".\n");
        // A clone of the FlashArgs' command name (args+0x58 through state+0x950, 0x1402f337f), the
        // String the 333 and 351 events carry as their message.
        Err(FlashError::DeviceNotRestarted(command.to_string()))
    }
}

/// FUN_14014bb30: control characters other than newline dropped, then the remains of uuu's
/// cursor codes (`[?25l`, `[?25h`, `[1F`) removed, then trimmed.
pub fn clean_uuu_line(l: &str) -> String {
    let s: String = l.chars().filter(|c| !c.is_control() || *c == '\n').collect();
    s.replace("[?25l", "").replace("[?25h", "").replace("[1F", "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequences_and_argv_follow_the_tables() {
        assert_eq!(sequence(Op::Restore, 4), Some(&[1u8, 8, 9, 12, 13, 7, 14][..]));
        assert_eq!(sequence(Op::Reset, 1), Some(&[0u8, 3, 4, 8, 9, 10, 15, 7, 14][..]));
        assert_eq!((sequence(Op::Restore, 0), sequence(Op::Reset, 3)), (None, None));
        let t = Tracer::new(true, 0);
        let f = Flash {
            op: Op::Restore,
            usbpath: "1:2".into(),
            uuu: "uuu".into(),
            scripts: "/a/uuu-scripts".into(),
            imx: "/a/x-imx-boot".into(),
            image: "/a/x.ext4.verity.gz".into(),
            key: None,
            delay: Duration::ZERO,
            echo_stdout: false,
            second: Duration::ZERO,
            tracer: &t,
        };
        assert_eq!(
            f.argv(12, "lock-reset"),
            ["-m", "1:2", "-dm", "-b", &Path::new("/a/uuu-scripts").join("flash-rootfs.uuu").to_string_lossy(), "root_a", "/a/x.ext4.verity.gz/*", "-raw2sparse"]
        );
        assert_eq!(f.argv(7, "lock-reset"), ["-m", "1:2", "FB:", "oem", "lock-reset"]);
        assert_eq!(clean_uuu_line("\u{1b}[?25l  Success 1 \u{1b}[1F"), "Success 1");
    }
}
