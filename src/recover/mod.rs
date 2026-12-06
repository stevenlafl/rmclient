//! rmclient's rm_recover, for Linux, Windows and macOS: an equivalent of reMarkable's
//! rm_recover.exe (docs/app/recovery.md section 4), the tool DeviceRecovery runs. Never run it against Steven's tablet (../../CLAUDE.md).

pub mod app;
pub mod cli;
pub mod flash;
pub mod trace;
pub mod store;
pub mod usb;

/// rm_recover's Error (Debug names at 0x1406bf298, Display FUN_140158a60 through the jump table
/// at 0x1406200c8). main returns it: stderr `Error: <Debug>`, exit 1. Io carries std::io::Error
/// as the exe's does (Debug 0x140112980), and Download the download error enum below. USBError's
/// payload is a USB-tree error enum in the exe (docs/app/recovery-flash.md section 5) that
/// rmclient never raises, so it stays a String.
#[derive(Debug)]
pub enum Error {
    NoDeviceInRecovery,
    MultipleDevicesInRecovery,
    DeadCode,
    BinaryDoesNotExist(String),
    SudoExitError(String, i32),
    BucketVersionNotFound,
    Io(std::io::Error),
    Download(DownloadError),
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

/// The exe's download error enum (Debug 0x14034c530, jump table 0x1406bf470), in its order. Which
/// step builds which variant is in docs/app/recovery-flash.md section 5: Reqwest only for a
/// client that does not build, Anyhow for a failed request (its error's text), Destination when
/// no artifacts folder can be made, Other for a missing file name or body length, Stream for a
/// failed chunk, Io for the target file; ErrorParsingMarker for a check-version answer that is
/// not a version.
#[derive(Debug)]
pub enum DownloadError {
    Io(std::io::Error),
    Reqwest(reqwest::Error),
    Stream,
    Destination(String),
    ErrorParsingMarker(String),
    Other,
    Anyhow(String),
}
