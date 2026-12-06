//! rm_recover's command line, as `rm_recover.exe --help` and each subcommand's `--help` print it
//! (captured under Wine, docs/app/recovery.md section 4).

use clap::{Parser, Subcommand};

/// The line `--help` ends with. UX-FIX(rm_recover.exe --help, docs/app/recovery.md section 4):
/// the exe prints no such line; we add it because this is not reMarkable's tool, though it keeps
/// the name rmclient's Recovery page runs (docs/publishing.md 1). `about` and `--version` stay
/// the exe's.
pub const NOT_OFFICIAL: &str = "rm_recover here is rmclient's independent reimplementation of reMarkable's recovery tool, not made by or affiliated with reMarkable AS.";

#[derive(Parser, Debug)]
#[command(name = "recovery-tools", version = super::store::VERSION, about = "Recovery Application for restoring device functionality", after_help = NOT_OFFICIAL)]
pub struct Cli {
    /// Be more verbose. (-v=DEBUG -vv=TRACE)
    #[arg(short = 'v', action = clap::ArgAction::Count)]
    pub verbose: u8,
    /// Use json output for tracing
    #[arg(long)]
    pub trace_json: bool,
    /// Override path to uuu tool to use
    #[arg(long)]
    pub uuu: Option<String>,
    /// Filter on usb bus:port_chain to use
    #[arg(long)]
    pub usbpath: Option<String>,
    /// milliseconds Delay/sleep between uuu invocations
    #[arg(long, default_value_t = 5000)]
    pub delay: u64,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum Command {
    /// Cli version check
    CheckVersion,
    /// Test usb tree to see if we detect a target device for recovery
    DiscoverDevice,
    /// Recover device by reflashing sw
    Restore,
    /// Recover device by reflashing sw and recreating user partition
    Reset,
    /// List downloaded artifacts
    Artifacts {
        /// Delete everything in the Artifacts Directory
        #[arg(long)]
        clear: bool,
    },
    /// Hidden cli document generation option
    #[command(hide = true)]
    CliMarkdown,
}

impl Command {
    /// The `command` field of its trace lines, which DeviceRecovery matches.
    pub fn name(&self) -> &'static str {
        match self {
            Command::CheckVersion => "check-version",
            Command::DiscoverDevice => "discover-device",
            Command::Restore => "restore",
            Command::Reset => "reset",
            Command::Artifacts { .. } => "artifacts",
            Command::CliMarkdown => "cli-markdown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn arguments_parse_as_the_app_passes_them() {
        let c = Cli::parse_from(["rm_recover", "--trace-json", "discover-device"]);
        assert!(c.trace_json && c.command == Command::DiscoverDevice && c.delay == 5000);
        let c = Cli::parse_from(["rm_recover", "-vv", "--usbpath", "1:2", "--delay", "10", "restore"]);
        assert_eq!((c.verbose, c.usbpath.as_deref(), c.delay, c.command.name()), (2, Some("1:2"), 10, "restore"));
        assert_eq!(Cli::parse_from(["rm_recover", "artifacts", "--clear"]).command, Command::Artifacts { clear: true });
        let help = Cli::command().render_help().to_string();
        for line in [
            "Recovery Application for restoring device functionality",
            "Test usb tree to see if we detect a target device for recovery",
            "Recover device by reflashing sw and recreating user partition",
            "milliseconds Delay/sleep between uuu invocations [default: 5000]",
        ] {
            assert!(help.contains(line), "{line}\n{help}");
        }
        assert!(!help.contains("cli-markdown"));
        assert!(help.trim_end().ends_with(NOT_OFFICIAL), "{help}");
    }
}
