//! rm_recover's commands (the main async fn around FUN_140305ef1, cli/src/recovery.rs;
//! docs/app/recovery-flash.md sections 6 to 8, docs/app/recovery.md section 4).

use std::time::Duration;

use serde_json::json;

use super::{DownloadError, Error};

use super::cli::{Cli, Command};
use super::flash::{Flash, Op};
use super::store;
use super::trace::{self, Level, RECOVERY, Tracer};
use super::usb::{self, Detection};

pub async fn run(cli: Cli) -> Result<(), Error> {
    let tracer = Tracer::new(cli.trace_json, cli.verbose);
    tracer.event(Level::Debug, RECOVERY, &format!("Loaded config for: {}", store::host().name), &[]);
    match &cli.command {
        Command::CheckVersion => check_version().await,
        Command::DiscoverDevice => discover(&tracer, &cli),
        Command::Restore => recover(&tracer, &cli, Op::Restore).await,
        Command::Reset => recover(&tracer, &cli, Op::Reset).await,
        Command::Artifacts { clear } => {
            let dir = store::destination()?;
            if *clear {
                // FUN_14015ee40: the folder's name, then its entries removed and counted; the
                // folder stays and no listing is printed (captured under Wine). A read_dir
                // failure is Download(Io) (the Err stored as tag 0); that a failed removal is
                // too is inferred, as the decompile stops before it.
                trace::print(&format!("Artifacts dir: {}\n", dir.display()));
                let n = store::clear(&dir).map_err(|e| Error::Download(DownloadError::Io(e)))?;
                trace::print(&format!("Removed {n} things.\n"));
            } else {
                trace::print(&store::listing(&dir));
            }
            Ok(())
        }
        Command::CliMarkdown => {
            use clap::CommandFactory;
            trace::print(&format!("{}\n", Cli::command().render_long_help()));
            Ok(())
        }
    }
}

/// semver's parse and Debug (`Version { major: 1, minor: 14, patch: 2 }`); the exe links
/// semver 1.0.28 (its registry path in the binary), as rmclient does.
fn version_debug(v: &str) -> Option<(String, (u64, u64, u64), bool)> {
    let v = semver::Version::parse(v).ok()?;
    Some((format!("{v:?}"), (v.major, v.minor, v.patch), !v.pre.is_empty()))
}

/// check-version, as captured from rm_recover.exe under Wine (2026-12-02). A failed GET is
/// Download carrying FUN_1402fe110's variant (0x14030745e).
async fn check_version() -> Result<(), Error> {
    let latest = store::text("host/release-latest").await.map_err(Error::Download)?;
    let (ours_s, ours, ours_pre) = version_debug(store::VERSION).expect("VERSION parses");
    // An answer that does not parse is ErrorParsingMarker carrying it (0x1403082ff), not
    // BucketVersionNotFound, which nothing in the exe builds.
    let Some((latest_s, theirs, _)) = version_debug(&latest) else {
        return Err(Error::Download(DownloadError::ErrorParsingMarker(latest)));
    };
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

/// discover-device (docs/app/recovery-flash.md section 6, docs/traces/recovery-runtime.md Q3):
/// the events and texts, then Ok only for one device in boot ROM mode with family 1, 2, 4 or 5;
/// every FAIL returns its error, so the exit code is 1.
fn discover(t: &Tracer, cli: &Cli) -> Result<(), Error> {
    const COMMAND: &str = "discover-device";
    let result = |target: Option<(&str, &str)>| {
        let (usb_id, boot_mode) = target.unwrap_or(("UNKNOWN", "UNKNOWN"));
        let status = if target.is_some() { "OK" } else { "FAIL" };
        t.event(
            Level::Info,
            RECOVERY,
            COMMAND,
            &[("command", json!(COMMAND)), ("usb_id", json!(usb_id)), ("boot_mode", json!(boot_mode)), ("status", json!(status))],
        );
        trace::print(if target.is_some() {
            "\nDetected a device in recovery mode, status: OK\n"
        } else {
            "\nNo device in recovery mode detected, status: FAIL\n"
        });
        if target.is_some() { Ok(()) } else { Err(Error::NoDeviceInRecovery) }
    };
    // With --usbpath: the lookup by path (which prints "Waiting" when it finds nothing), then
    // recovery.rs:359 only, with no 405.
    if let Some(p) = cli.usbpath.as_deref() {
        let d = usb::lookup(t, p);
        return result(d.as_ref().and_then(usb::recovery_target));
    }
    let fail = |msg: &str| t.event(Level::Info, RECOVERY, msg, &[("command", json!(COMMAND)), ("status", json!("FAIL"))]);
    match usb::detect(usb::devices(), None) {
        Detection::NoDevice => {
            fail(&format!("{COMMAND}: no devices detected, connect and enter recovery mode"));
            trace::print("\nNo device detected, connect with usb-cable and push power button to enter recovery mode, status: FAIL\n");
            Err(Error::NoDeviceInRecovery)
        }
        Detection::Multiple(_) => {
            // The exe enumerates again before printing the list (0x140307d98).
            for d in &usb::devices() {
                trace::print(&usb::mode_line(d));
            }
            fail(&format!(
                "{COMMAND}: multiple devices detected, specify which device to recover by passing --usbpath <USBPATH> or disconnect the other devices"
            ));
            trace::print("\n\tMultiple devices detected, specify which device to recover by passing --usbpath <USBPATH> or disconnect other devices, status: FAIL\n");
            Err(Error::MultipleDevicesInRecovery)
        }
        Detection::One(d) => {
            let target = usb::recovery_target(&d);
            if target.is_none() {
                t.event(Level::Info, RECOVERY, &format!("{COMMAND}: possible device detected, but not in recovery mode"), &[]);
            }
            result(target)
        }
    }
}

/// restore and reset (recovery-runtime.md Q1): the scripts and uuu (FUN_1402f7190), then the
/// device check, version and images (FUN_1402f54f0), then the flash. There is no discover-style
/// detection and no artifacts listing.
async fn recover(t: &Tracer, cli: &Cli, op: Op) -> Result<(), Error> {
    let restore = op == Op::Restore;
    // FUN_1402f7190: the folder (Destination when none is writable, 0x1402f722a), the scripts,
    // then uuu; any failure is the "No uuu in path" one.
    let prepared = match store::destination() {
        Ok(dir) => {
            let scripts = store::install_scripts(t, &dir);
            store::uuu(t, cli.uuu.as_deref()).await.map(|u| (scripts, u))
        }
        Err(e) => Err(e),
    };
    let (scripts, uuu) = match prepared {
        Ok(x) => x,
        Err(e) => {
            // recovery.rs:473 (restore) logs INFO, 539 (reset) ERROR.
            t.event(if restore { Level::Info } else { Level::Error }, RECOVERY, &format!("No uuu in path error {e}"), &[]);
            store::print_pending();
            return Err(e);
        }
    };
    let (dev, image, imx) = match store::images(t, !restore, cli.usbpath.as_deref()).await {
        Ok(x) => x,
        Err(e) => {
            // recovery.rs:493 / 559: the message is the error's Display.
            t.event(Level::Error, RECOVERY, &e.to_string(), &[]);
            store::print_pending();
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
    flash.run().await.map_err(Error::Flash)
}

#[cfg(test)]
mod tests {
    #[test]
    fn family_debug_is_the_option_of_the_name() {
        assert_eq!(usb::family_debug(Some(4)), "Some(Chiappa)");
        assert_eq!(usb::family_debug(Some(0)), "Some(rM2)");
        assert_eq!(usb::family_debug(None), "None");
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
