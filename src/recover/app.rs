//! rm_recover's commands (the main async fn around FUN_140305ef1, cli/src/recovery.rs;
//! docs/app/recovery-flash.md sections 6 to 8, docs/app/recovery.md section 4).

use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::json;

use super::cli::{Cli, Command};
use super::flash::{Flash, Op};
use super::store;
use super::trace::{self, Level, RECOVERY, Tracer};
use super::usb::{self, Detection};

pub async fn run(cli: Cli) -> Result<()> {
    let tracer = Tracer::new(cli.trace_json, cli.verbose);
    tracer.event(Level::Debug, RECOVERY, "Loaded config for: Linux", &[]);
    match &cli.command {
        Command::CheckVersion => check_version().await,
        Command::DiscoverDevice => detect(&tracer, &cli, "discover-device").map(|_| ()),
        Command::Restore => recover(&tracer, &cli, Op::Restore).await,
        Command::Reset => recover(&tracer, &cli, Op::Reset).await,
        Command::Artifacts { clear } => {
            let dir = store::artifacts_dir()?;
            if *clear {
                store::clear(&dir)?;
            }
            trace::print(&store::listing(&dir));
            Ok(())
        }
        Command::CliMarkdown => {
            use clap::CommandFactory;
            trace::print(&format!("{}\n", Cli::command().render_long_help()));
            Ok(())
        }
    }
}

/// `Version { major: 1, minor: 14, patch: 2 }`, as the semver crate's Debug prints it.
/// Option<ProcessorFamily>'s derived Debug (0x14030ac80, inner FUN_140163f50).
fn family_debug(f: Option<u8>) -> String {
    const NAMES: [&str; 6] = ["rM2", "Imx8", "Imx93", "Ferrari", "Chiappa", "Tatsu"];
    match f.and_then(|n| NAMES.get(n as usize)) {
        Some(n) => format!("Some({n})"),
        None => "None".into(),
    }
}

fn version_debug(v: &str) -> Option<(String, (u64, u64, u64), bool)> {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let n: Vec<u64> = core.split('.').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [a, b, c] = n[..] else { return None };
    let pre_s = pre.map(|p| format!(", pre: Prerelease(\"{p}\")")).unwrap_or_default();
    Some((format!("Version {{ major: {a}, minor: {b}, patch: {c}{pre_s} }}"), (a, b, c), pre.is_some()))
}

/// check-version, as captured from rm_recover.exe under Wine (2026-12-02).
async fn check_version() -> Result<()> {
    let latest = store::text("host/release-latest").await?;
    let (ours_s, ours, ours_pre) = version_debug(store::VERSION).expect("VERSION parses");
    let Some((latest_s, theirs, _)) = version_debug(&latest) else { bail!("BucketVersionNotFound: {latest:?}") };
    let verdict = match (ours.cmp(&theirs), ours_pre) {
        (std::cmp::Ordering::Less, true) => "this version has changes based on a version older than the latest release",
        (std::cmp::Ordering::Equal, true) => "this version has changes compared to latest release",
        (std::cmp::Ordering::Greater, true) => "this version has changes based on a version newer than the latest release",
        (std::cmp::Ordering::Less, false) => "an update is available",
        (std::cmp::Ordering::Equal, false) => "this version is up-to-date",
        (std::cmp::Ordering::Greater, false) => "this version is newer than latest release",
    };
    trace::print(&format!(
        "Note that this tool uses semantic versioning, but opts out of the prerelease part, and uses conventional commit to define the next version\nThis version: \t{ours_s} \nLatest release: \t{latest_s}\n\t\t{verdict}\n"
    ));
    Ok(())
}

/// The detection every command does; Some(device) when it is one device in boot ROM mode.
fn detect(t: &Tracer, cli: &Cli, command: &str) -> Result<Option<usb::Device>> {
    let fail = |msg: &str| -> Result<Option<usb::Device>> {
        t.event(Level::Info, RECOVERY, msg, &[("command", json!(command)), ("status", json!("FAIL"))]);
        Ok(None)
    };
    let found = usb::detect(usb::devices(), cli.usbpath.as_deref());
    // With --usbpath the exe looks up that one path (FUN_140166c10) and reports it as found or
    // UNKNOWN / FAIL (recovery.rs:359), never as "no devices".
    let found = match (found, cli.usbpath.is_some()) {
        (Detection::NoDevice, true) => {
            t.event(
                Level::Info,
                RECOVERY,
                command,
                &[
                    ("command", json!(command)),
                    ("usb_id", json!("UNKNOWN")),
                    ("boot_mode", json!("UNKNOWN")),
                    ("status", json!("FAIL")),
                ],
            );
            trace::print("\nNo device in recovery mode detected, status: FAIL\n");
            return Ok(None);
        }
        (f, _) => f,
    };
    let one = match found {
        Detection::NoDevice => {
            fail(&format!("{command}: no devices detected, connect and enter recovery mode"))?;
            trace::print("\nNo device detected, connect with usb-cable and push power button to enter recovery mode, status: FAIL\n");
            return Ok(None);
        }
        Detection::Multiple(v) => {
            for d in &v {
                trace::print(&format!("Mode: {}, ProcessorFamily: {}, usb-path: {}\n", d.mode.debug_name(), family_debug(d.family), d.usbpath));
            }
            fail(&format!(
                "{command}: multiple devices detected, specify which device to recover by passing --usbpath <USBPATH> or disconnect the other devices"
            ))?;
            trace::print("\n\tMultiple devices detected, specify which device to recover by passing --usbpath <USBPATH> or disconnect other devices, status: FAIL\n");
            return Ok(None);
        }
        Detection::One(d) => d,
    };
    let target = usb::recovery_target(&one);
    if target.is_none() {
        t.event(Level::Info, RECOVERY, &format!("{command}: possible device detected, but not in recovery mode"), &[]);
    }
    let (usb_id, boot_mode) = target.unwrap_or(("UNKNOWN", "UNKNOWN"));
    let status = if target.is_some() { "OK" } else { "FAIL" };
    t.event(
        Level::Info,
        RECOVERY,
        command,
        &[
            ("command", json!(command)),
            ("usb_id", json!(usb_id)),
            ("boot_mode", json!(boot_mode)),
            ("status", json!(status)),
        ],
    );
    trace::print(if target.is_some() {
        "\nDetected a device in recovery mode, status: OK\n"
    } else {
        "\nNo device in recovery mode detected, status: FAIL\n"
    });
    Ok(target.map(|_| one))
}

async fn recover(t: &Tracer, cli: &Cli, op: Op) -> Result<()> {
    let command = op.command();
    let Some(dev) = detect(t, cli, command)? else { bail!("NoDeviceInRecovery") };
    let dir = store::artifacts_dir()?;
    let uuu = match store::uuu(t, cli.uuu.as_deref(), &dir).await {
        Ok(p) => p,
        Err(e) => {
            // Two copies in the source: recovery.rs:473 (restore) logs INFO, 539 (reset) ERROR.
            let level = if op == Op::Restore { Level::Info } else { Level::Error };
            t.event(level, RECOVERY, &format!("No uuu in path error {e:#}"), &[]);
            return Err(e);
        }
    };
    let scripts = store::install_scripts(t, &dir)?;
    trace::print(&store::listing(&dir));
    let product = dev.family.and_then(usb::product).expect("recovery targets have a family");
    let (image, imx) = match store::images(t, op == Op::Reset, product, &dir).await {
        Ok(x) => x,
        Err(e) => {
            t.event(Level::Error, RECOVERY, &format!("{e:#}"), &[]);
            return Err(e);
        }
    };
    let second = std::env::var("RM_RECOVER_SECOND_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(1000);
    let flash = Flash {
        op,
        usbpath: dev.usbpath.clone(),
        uuu,
        scripts,
        imx,
        image,
        key: None,
        delay: Duration::from_millis(cli.delay),
        echo_stdout: cli.verbose > 0,
        second: Duration::from_millis(second),
        tracer: t,
    };
    flash.run().await.map_err(|e| anyhow::anyhow!("Flash({e:?})"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn family_debug_is_the_option_of_the_name() {
        assert_eq!(super::family_debug(Some(4)), "Some(Chiappa)");
        assert_eq!(super::family_debug(Some(0)), "Some(rM2)");
        assert_eq!(super::family_debug(None), "None");
    }

    use super::*;

    #[test]
    fn versions_print_as_semver_debug() {
        assert_eq!(version_debug("1.14.2").unwrap().0, "Version { major: 1, minor: 14, patch: 2 }");
        assert_eq!(
            version_debug("1.14.1-runneradmin").unwrap().0,
            "Version { major: 1, minor: 14, patch: 1, pre: Prerelease(\"runneradmin\") }"
        );
        assert!(version_debug("x").is_none());
    }
}
