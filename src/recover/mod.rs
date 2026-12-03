//! A Linux equivalent of reMarkable's rm_recover.exe (docs/app/recovery.md section 4), the
//! tool DeviceRecovery runs. Never run it against Steven's tablet (../../CLAUDE.md).

pub mod app;
pub mod cli;
pub mod flash;
pub mod trace;
pub mod store;
pub mod usb;

/// rm_recover's Error (Debug names at 0x1406bf298, Display FUN_140158a60 through the jump table
/// at 0x1406200c8). main returns it: stderr `Error: <Debug>`, exit 1. Io carries std::io::Error
/// as the exe's does (Debug 0x140112980). The exe's Download payload is its own download error
/// enum and USBError's a USB-tree error enum (docs/app/recovery-flash.md section 5); which
/// variant each download failure builds is not fully traced, so rmclient carries the text.
#[derive(Debug)]
pub enum Error {
    NoDeviceInRecovery,
    MultipleDevicesInRecovery,
    DeadCode,
    BinaryDoesNotExist(String),
    SudoExitError(String, i32),
    BucketVersionNotFound,
    Io(std::io::Error),
    Download(String),
    Flash(flash::FlashError),
    FlashArg(String),
    USBError(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoDeviceInRecovery => f.write_str("No device in recovery mode detected"),
            Error::MultipleDevicesInRecovery => {
                f.write_str("Multiple devices in recovery mode detected, use usbpath argument to differentiate or disconnect!")
            }
            Error::DeadCode => f.write_str("Dead code, should never get here!"),
            Error::BinaryDoesNotExist(p) => write!(f, "target binary does not exist: {p}"),
            Error::SudoExitError(c, n) => write!(f, "sudo {c} returned an error code: {n}"),
            Error::BucketVersionNotFound => f.write_str("No match for version in bucket"),
            Error::Io(_) => f.write_str("input/output error"),
            Error::Download(_) => f.write_str("Dowload module error"),
            Error::Flash(_) => f.write_str("Flash issues"),
            Error::FlashArg(_) => f.write_str("Flash Args error"),
            Error::USBError(_) => f.write_str("USB error"),
        }
    }
}

impl std::error::Error for Error {}
