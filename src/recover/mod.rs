//! A Linux equivalent of reMarkable's rm_recover.exe (docs/app/recovery.md section 4), the
//! tool DeviceRecovery runs. Never run it against Steven's tablet (../../CLAUDE.md).

pub mod app;
pub mod cli;
pub mod flash;
pub mod trace;
pub mod store;
pub mod usb;
