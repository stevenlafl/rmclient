//! The USB side of rm_recover's discover-device (docs/app/recovery.md section 4): which
//! connected devices are reMarkable tablets, and in which mode.
//!
//! rm_recover asks libusb through rusb, and so does this, on every OS: each device's ids from
//! its cached device descriptor, its bus number and its port numbers, without opening it.
//! The usb path it hands to `uuu -m` is built from those, and uuu (libusb too) matches it
//! against its own listing, so it must be libusb's numbering on every OS.
//! RM_RECOVER_SYSFS names a fake sysfs-style tree (`<bus>-<port>.<port>/idVendor`,
//! `idProduct`) that replaces the listing, so tests run without USB on every OS. Never point
//! this tool at Steven's tablet (../../CLAUDE.md).

use std::path::Path;

/// The mode names packed after the host config in rm_recover (0 Linux .. 3 IMX IPL/SDP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    /// Running normally: "possible device detected, but not in recovery mode".
    Linux = 0,
    UBootFb = 1,
    UBootSpl = 2,
    ImxSdp = 3,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Linux => "Linux",
            Mode::UBootFb => "U-Boot FB",
            Mode::UBootSpl => "U-Boot SPL",
            Mode::ImxSdp => "IMX IPL/SDP",
        }
    }

    pub fn in_recovery(self) -> bool {
        self != Mode::Linux
    }

    /// The enum's Debug names (rm_recover's "Mode: ..." listing, string run at 0x1406b71a0).
    pub fn debug_name(self) -> &'static str {
        match self {
            Mode::Linux => "Linux",
            Mode::UBootFb => "UBootFB",
            Mode::UBootSpl => "SplSdp",
            Mode::ImxSdp => "ImxSdp",
        }
    }
}

/// The processor family byte (table 0x140622f70, docs/app/recovery-flash.md section 2); None is
/// family 6, an id of ours with no family (a running tablet, or NXP's SPL and fastboot ids).
pub fn family_of(vid: u16, pid: u16) -> Option<u8> {
    match (vid, pid) {
        (0x0525, 0xa4a5) => Some(0),
        (0x1fc9, 0x0134) => Some(1),
        (0x1fc9, 0x014e) => Some(2),
        (0x2edd, 0x0131 | 0x0132 | 0x1030..=0x1032) => Some(3),
        (0x2edd, 0x0140..=0x0142 | 0x1040..=0x1042) => Some(4),
        (0x2edd, 0x0150..=0x0152 | 0x1050..=0x1052) => Some(5),
        _ => None,
    }
}

/// The image product for a family (byte list 0x30201030100 at 0x1402f5a87, names from
/// FUN_140161170).
pub fn product(family: u8) -> Option<&'static str> {
    ["rm2", "ferrari", "tatsu", "ferrari", "chiappa", "tatsu"].get(family as usize).copied()
}

/// FUN_14016aee0 and the kind-to-mode bytes at 0x140622f88 (recovery.md, USB IDs).
pub fn mode_of(vid: u16, pid: u16) -> Option<Mode> {
    use Mode::*;
    Some(match (vid, pid) {
        (0x04b3, 0x4010) => Linux,
        (0x1fc9, 0x0151) => UBootSpl,
        (0x1fc9, 0x0152) => UBootFb,
        (0x0525, 0xa4a5) => ImxSdp,
        (0x1fc9, 0x0134) | (0x1fc9, 0x014e) => ImxSdp,
        (0x2edd, 0x0140 | 0x0150) => ImxSdp,
        (0x2edd, 0x0131 | 0x0141 | 0x0151) => UBootSpl,
        (0x2edd, 0x0132 | 0x0142 | 0x0152) => UBootFb,
        (0x2edd, 0x1030..=0x1032 | 0x1040..=0x1042 | 0x1050..=0x1052) => Linux,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub vid: u16,
    pub pid: u16,
    pub mode: Mode,
    pub family: Option<u8>,
    /// The path rm_recover passes to `uuu -m` and --usbpath takes: libusb's bus number, `:`,
    /// then each port number in decimal with no separator (FUN_140164f70 and its fold
    /// FUN_14015f840), which is uuu's own get_device_path (libuuu/usbhotplug.cpp). Sysfs
    /// `3-1.4` is `3:14`.
    pub usbpath: String,
}

fn hex_attr(dir: &Path, name: &str) -> Option<u16> {
    u16::from_str_radix(std::fs::read_to_string(dir.join(name)).ok()?.trim(), 16).ok()
}

/// The fake tree: every `<bus>-<ports>` folder with idVendor and idProduct. Interfaces
/// (`1-2:1.0`) and root hubs (`usb1`) are skipped, as on Linux's /sys/bus/usb/devices.
fn fake_listing(root: &Path) -> Vec<(u16, u16, u8, Vec<u8>)> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if name.contains(':') || !name.contains('-') {
                return None;
            }
            let dir = e.path();
            let (bus, chain) = name.split_once('-')?;
            let ports = chain.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<u8>>>()?;
            Some((hex_attr(&dir, "idVendor")?, hex_attr(&dir, "idProduct")?, bus.parse().ok()?, ports))
        })
        .collect()
}

/// libusb's listing (FUN_140165bb0 opens the context and unwraps it): vendor, product, bus and
/// port numbers of every device. A device whose descriptor or ports cannot be read is left out.
fn libusb_listing() -> Vec<(u16, u16, u8, Vec<u8>)> {
    rusb::devices()
        .unwrap()
        .iter()
        .filter_map(|d| {
            let desc = d.device_descriptor().ok()?;
            Some((desc.vendor_id(), desc.product_id(), d.bus_number(), d.port_numbers().ok()?))
        })
        .collect()
}

/// The usb path: the bus, `:`, then each port number in decimal with no separator.
pub fn usbpath(bus: u8, ports: &[u8]) -> String {
    format!("{bus}:{}", ports.iter().map(u8::to_string).collect::<String>())
}

/// Every connected device rm_recover knows, sorted by usbpath.
pub fn devices() -> Vec<Device> {
    let listing = match std::env::var_os("RM_RECOVER_SYSFS") {
        Some(root) => fake_listing(Path::new(&root)),
        None => libusb_listing(),
    };
    let mut v: Vec<Device> = listing
        .into_iter()
        .filter_map(|(vid, pid, bus, ports)| {
            let mode = mode_of(vid, pid)?;
            Some(Device { vid, pid, mode, family: family_of(vid, pid), usbpath: usbpath(bus, &ports) })
        })
        .collect();
    v.sort_by(|a, b| a.usbpath.cmp(&b.usbpath));
    v
}

#[derive(Debug, PartialEq, Eq)]
pub enum Detection {
    NoDevice,
    /// More than one device of ours, in any mode (FUN_140166710 lists them all).
    Multiple(Vec<Device>),
    One(Device),
}

/// The detection every command starts with (docs/app/recovery-flash.md section 6). With
/// `usbpath` only that path is looked at (FUN_140166c10).
pub fn detect(devices: Vec<Device>, usbpath: Option<&str>) -> Detection {
    let mut v: Vec<Device> = devices.into_iter().filter(|d| usbpath.is_none_or(|p| d.usbpath == p)).collect();
    match v.len() {
        0 => Detection::NoDevice,
        1 => Detection::One(v.remove(0)),
        _ => Detection::Multiple(v),
    }
}

/// Option<ProcessorFamily>'s derived Debug (0x14030ac80, inner FUN_140163f50).
pub fn family_debug(f: Option<u8>) -> String {
    const NAMES: [&str; 6] = ["rM2", "Imx8", "Imx93", "Ferrari", "Chiappa", "Tatsu"];
    match f.and_then(|n| NAMES.get(n as usize)) {
        Some(n) => format!("Some({n})"),
        None => "None".into(),
    }
}

/// The `Mode: .., ProcessorFamily: .., usb-path: ..` line printed for each of several devices.
pub fn mode_line(d: &Device) -> String {
    format!("Mode: {}, ProcessorFamily: {}, usb-path: {}\n", d.mode.debug_name(), family_debug(d.family), d.usbpath)
}

/// FUN_140166c10, the lookup by usb path: one pass over the devices for an exact match. Not
/// found prints `Waiting` to stdout and returns at once (no wait). Found logs DEBUG usb.rs:480
/// with the ids in decimal (recorded as Debug, so JSON strings; inferred from
/// tracing-subscriber's JSON visitor).
pub fn lookup(tracer: &super::trace::Tracer, usbpath: &str) -> Option<Device> {
    let Some(d) = devices().into_iter().find(|d| d.usbpath == usbpath) else {
        super::trace::print("Waiting\n");
        return None;
    };
    tracer.event(
        super::trace::Level::Debug,
        super::trace::USB,
        "Found USB device by enumeration",
        &[("usb_vendor_id", serde_json::json!(d.vid.to_string())), ("usb_product_id", serde_json::json!(d.pid.to_string()))],
    );
    Some(d)
}

/// The device check restore and reset make inside the image download (FUN_1402f54f0,
/// docs/traces/recovery-runtime.md Q2). Without --usbpath: none is NoDeviceInRecovery; one is
/// looked up by its path, whatever its mode; several print a Mode line each and the one in boot
/// ROM mode is taken (more than one is MultipleDevicesInRecovery, none looks up an empty path,
/// which finds nothing). The device found must be in boot ROM mode with a family; families 0
/// and 3 pass here where discover-device reports them FAIL.
pub fn recovery_device(tracer: &super::trace::Tracer, usbpath: Option<&str>) -> Result<Device, super::Error> {
    use super::Error;
    let path = match usbpath {
        Some(p) => p.to_string(),
        None => {
            let all = devices();
            match all.len() {
                0 => return Err(Error::NoDeviceInRecovery),
                1 => all[0].usbpath.clone(),
                _ => {
                    let mut sdp = Vec::new();
                    for d in &all {
                        super::trace::print(&mode_line(d));
                        if d.mode == Mode::ImxSdp {
                            sdp.push(d.usbpath.clone());
                        }
                    }
                    if sdp.len() > 1 {
                        return Err(Error::MultipleDevicesInRecovery);
                    }
                    sdp.pop().unwrap_or_default()
                }
            }
        }
    };
    match lookup(tracer, &path) {
        Some(d) if d.mode == Mode::ImxSdp && d.family.is_some() => Ok(d),
        _ => Err(Error::NoDeviceInRecovery),
    }
}

/// The detection result's usb_id and boot_mode: `imx93`/`IPL` for boot ROM mode with family 2,
/// 4 or 5, `imx8`/`IPL` with family 1, else None (`UNKNOWN`, status FAIL).
pub fn recovery_target(d: &Device) -> Option<(&'static str, &'static str)> {
    match (d.mode, d.family) {
        (Mode::ImxSdp, Some(2 | 4 | 5)) => Some(("imx93", "IPL")),
        (Mode::ImxSdp, Some(1)) => Some(("imx8", "IPL")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_follow_the_id_table() {
        assert_eq!(mode_of(0x04b3, 0x4010), Some(Mode::Linux));
        assert_eq!(mode_of(0x2edd, 0x0141), Some(Mode::UBootSpl));
        assert_eq!(mode_of(0x2edd, 0x0152), Some(Mode::UBootFb));
        assert_eq!(mode_of(0x0525, 0xa4a5), Some(Mode::ImxSdp));
        assert_eq!(mode_of(0x2edd, 0x1051), Some(Mode::Linux));
        assert_eq!(mode_of(0x1d6b, 0x0002), None);
        assert_eq!((family_of(0x04b3, 0x4010), family_of(0x2edd, 0x0140), family_of(0x1fc9, 0x0134)), (None, Some(4), Some(1)));
        assert_eq!((product(4), product(1), product(2), product(6)), (Some("chiappa"), Some("ferrari"), Some("tatsu"), None));
    }

    #[test]
    fn fake_tree_scan_and_discovery() {
        let root = std::env::temp_dir().join(format!("rm-recover-sysfs-{}", std::process::id()));
        // An interface folder (1-2:1.0) is skipped; Windows allows no ':' in a name, so there
        // the tree has none.
        let tree = [("1-2", "04b3", "4010"), ("1-2:1.0", "04b3", "4010"), ("usb1", "1d6b", "0002"), ("3-1.4", "2edd", "0140"), ("2-1", "046d", "c52b")];
        for (dir, vid, pid) in tree.into_iter().filter(|(d, ..)| cfg!(unix) || !d.contains(':')) {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("idVendor"), format!("{vid}\n")).unwrap();
            std::fs::write(root.join(dir).join("idProduct"), format!("{pid}\n")).unwrap();
        }
        // SAFETY: only this test reads RM_RECOVER_SYSFS.
        unsafe { std::env::set_var("RM_RECOVER_SYSFS", &root) };
        let d = devices();
        unsafe { std::env::remove_var("RM_RECOVER_SYSFS") };
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(d.iter().map(|d| (d.usbpath.as_str(), d.mode)).collect::<Vec<_>>(), [("1:2", Mode::Linux), ("3:14", Mode::ImxSdp)]);
        assert_eq!(detect(d.clone(), None), Detection::Multiple(d.clone()));
        assert_eq!(detect(d.clone(), Some("3:14")), Detection::One(d[1].clone()));
        assert_eq!(detect(d.clone(), Some("9:9")), Detection::NoDevice);
        assert_eq!(recovery_target(&d[1]), Some(("imx93", "IPL")));
        assert_eq!(recovery_target(&d[0]), None);
        assert_eq!((usbpath(3, &[1, 4]), usbpath(1, &[12]), usbpath(2, &[])), ("3:14".into(), "1:12".into(), "2:".into()));
    }
}
