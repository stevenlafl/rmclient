//! The USB side of rm_recover's discover-device (docs/app/recovery.md section 4): which
//! connected devices are reMarkable tablets, and in which mode.
//!
//! rm_recover asks libusb; on Linux the same descriptors are in sysfs, which this reads
//! without opening any device. RM_RECOVER_SYSFS replaces /sys/bus/usb/devices so tests run
//! against a fake tree. Never point this tool at Steven's tablet (../../CLAUDE.md).

use std::path::{Path, PathBuf};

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
    /// `bus:port_chain` as --usbpath takes it, e.g. `1:2.3` (sysfs `1-2.3`).
    pub usbpath: String,
}

fn sysfs_root() -> PathBuf {
    std::env::var_os("RM_RECOVER_SYSFS").map_or_else(|| PathBuf::from("/sys/bus/usb/devices"), PathBuf::from)
}

fn hex_attr(dir: &Path, name: &str) -> Option<u16> {
    u16::from_str_radix(std::fs::read_to_string(dir.join(name)).ok()?.trim(), 16).ok()
}

/// Every connected device rm_recover knows, sorted by usbpath. Interfaces (`1-2:1.0`) and
/// root hubs (`usb1`) are skipped.
pub fn devices() -> Vec<Device> {
    let mut v: Vec<Device> = std::fs::read_dir(sysfs_root())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if name.contains(':') || !name.contains('-') {
                return None;
            }
            let dir = e.path();
            let (vid, pid) = (hex_attr(&dir, "idVendor")?, hex_attr(&dir, "idProduct")?);
            let mode = mode_of(vid, pid)?;
            let (bus, chain) = name.split_once('-')?;
            Some(Device { vid, pid, mode, usbpath: format!("{bus}:{chain}") })
        })
        .collect();
    v.sort_by(|a, b| a.usbpath.cmp(&b.usbpath));
    v
}

#[derive(Debug, PartialEq, Eq)]
pub enum Discovery {
    /// Exactly one device in a recovery mode (after the --usbpath filter).
    Found(Device),
    /// None of ours at all.
    NoDevice,
    /// Ours, but all running normally.
    NotInRecovery,
    Multiple,
}

/// discover-device's decision over `devices`, keeping only `usbpath` when given.
pub fn discover(devices: &[Device], usbpath: Option<&str>) -> Discovery {
    let ours: Vec<&Device> = devices.iter().filter(|d| usbpath.is_none_or(|p| d.usbpath == p)).collect();
    let recovery: Vec<&Device> = ours.iter().copied().filter(|d| d.mode.in_recovery()).collect();
    match (ours.len(), recovery.as_slice()) {
        (0, _) => Discovery::NoDevice,
        (_, []) => Discovery::NotInRecovery,
        (_, [d]) => Discovery::Found((*d).clone()),
        _ => Discovery::Multiple,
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
    }

    #[test]
    fn sysfs_scan_and_discovery() {
        let root = std::env::temp_dir().join(format!("rm-recover-sysfs-{}", std::process::id()));
        for (dir, vid, pid) in [("1-2", "04b3", "4010"), ("1-2:1.0", "04b3", "4010"), ("usb1", "1d6b", "0002"), ("3-1.4", "2edd", "0140"), ("2-1", "046d", "c52b")] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("idVendor"), format!("{vid}\n")).unwrap();
            std::fs::write(root.join(dir).join("idProduct"), format!("{pid}\n")).unwrap();
        }
        // SAFETY: only this test reads RM_RECOVER_SYSFS.
        unsafe { std::env::set_var("RM_RECOVER_SYSFS", &root) };
        let d = devices();
        unsafe { std::env::remove_var("RM_RECOVER_SYSFS") };
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(d.iter().map(|d| (d.usbpath.as_str(), d.mode)).collect::<Vec<_>>(), [("1:2", Mode::Linux), ("3:1.4", Mode::ImxSdp)]);
        assert!(matches!(discover(&d, None), Discovery::Found(ref x) if x.usbpath == "3:1.4"));
        assert_eq!(discover(&d, Some("1:2")), Discovery::NotInRecovery);
        assert_eq!(discover(&d, Some("9:9")), Discovery::NoDevice);
        assert_eq!(discover(&[], None), Discovery::NoDevice);
        let two = [d[1].clone(), Device { usbpath: "4:1".into(), ..d[1].clone() }];
        assert_eq!(discover(&two, None), Discovery::Multiple);
    }
}
