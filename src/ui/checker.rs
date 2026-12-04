//! xofm::libs::syncinterface::Checker (checker.cpp), behind Settings, Cloud, Check sync
//! (docs/app/dialogs.md 4.5, docs/traces/dialogs-shell.md row 5).
//!
//! States (+0x80): 0 idle, 1 checking the internet, 2 waiting for sync, 3 syncing, 4 completed,
//! 5 error. `running` is 1, 2 or 3; `error` is 5. Sync statuses reach it in every state, so a
//! background run's failure alone puts the dialog into its error text.

/// CheckerStatus: text, icon (an `:/ark/icons` name) and detail.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub text: String,
    pub icon: &'static str,
    pub detail: String,
}

fn st(text: &str, icon: &'static str) -> Status {
    Status { text: text.into(), icon, detail: String::new() }
}

/// The statics of checker.cpp's initialisers (_global.c:5482-5641).
const NO_WIFI: &str = "You're not connected to Wi-Fi";
const NO_CLOUD: &str = "You're not connected to the cloud. Check if your app is paired to a reMarkable account.";
const NO_CLOUD_DEVICE: &str = "You're not connected to the cloud. Check if your paper tablet is paired to a reMarkable account.";
const UNABLE: &str = "Unable to sync. \nTry restarting if the problem persists";
const NOT_READY: &str = "Your content is not ready. \nTry restarting if the problem persists.";
const CHECKING: &str = "Checking internet connection...";
const WAITING: &str = "Waiting for sync";
const NOT_SYNCING: &str = "Not syncing.\nTry restarting if the problem persists";
const OFFLINE: &str = "Unable to connect to the Internet. \nCheck your network settings and try again.";
const OFFLINE_DEVICE: &str = "You're connected to Wi-Fi, but not the internet.\nCheck your Wi-Fi settings and try again.";
const SSL_TIME: &str = "There might be an issue with the date/time information on your device. Please check System time and try again";
const SSL_HANDSHAKE: &str = "Unable to establish a secure connection to our servers. Please try again, or connect to a different network";

/// The status table's long texts (FUN_140120d90, the second of each pair).
pub fn long_text(status: u8) -> &'static str {
    match status {
        0 => "Syncing...",
        1 => "Sync completed successfully.",
        2 => "Sync was aborted.",
        3 => "Failure during sync. Check your network and try again.",
        4 => "Failure during sync due to problems with storage. Contact support if the problem persists.",
        5 => "Unable to sync. Ensure the software is updated to the latest version to resume syncing.",
        6 => "Sync failure due to problems with the document library. Contact support if the problem persists.",
        7 => "Unable to sync due to authentication problems. Check pairing status in Account settings.",
        8 => "Unable to sync due to connectivity problems. Check your connection and try again.",
        // 9; the app asserts on anything outside 0-9 (FUN_140051e60).
        _ => "Unable to sync. Storage is full, try emptying the trash or deleting some notebooks.",
    }
}

/// The timer at +0xb8: 10 s, single shot.
const TIMEOUT: f64 = 10.0;

/// What startCheck's tests read, in its order.
pub struct Inputs {
    /// The http manager is Online (+0x120 == 2, FUN_14030ff60).
    pub online: bool,
    /// AuthProvider's user token is not empty (FUN_14036fe10).
    pub token: bool,
    /// DocumentSync has its sync helper (+0x28, FUN_140121ae0).
    pub sync: bool,
    /// The library backend is ready (vtable +0xc8, FUN_14048b170).
    pub library: bool,
}

/// What the owner must do after a call.
#[derive(Debug, PartialEq)]
pub enum Do {
    Nothing,
    /// An unauthenticated GET of `/discovery/v1/endpoints`.
    InternetCheck,
    /// Request a full sync (FUN_140120c20).
    RequestSync,
}

#[derive(Default)]
pub struct Checker {
    pub state: u8,
    pub status: Status,
    /// onDevice (+0x30); the desktop dialog sets it false before each start.
    pub on_device: bool,
    timer: Option<f64>,
}

impl Checker {
    pub fn running(&self) -> bool {
        matches!(self.state, 1..=3)
    }

    pub fn error(&self) -> bool {
        self.state == 5
    }

    /// setState (FUN_140152310).
    fn set(&mut self, state: u8, status: Status) {
        if self.state != state {
            log::info!("Changing state: {}->{}", self.state, state);
        }
        log::info!("Setting status text:{:?}, icon:{:?}, detail:{:?}", status.text, status.icon, status.detail);
        self.state = state;
        self.status = status;
    }

    /// startCheck (FUN_1401520c0).
    pub fn start(&mut self, i: &Inputs) -> Do {
        if self.running() {
            log::info!("start check called when running");
            return Do::Nothing;
        }
        self.timer = None;
        self.set(0, Status::default());
        let fail = if !i.online {
            Some(st(NO_WIFI, "wifi_x"))
        } else if !i.token {
            Some(st(if self.on_device { NO_CLOUD_DEVICE } else { NO_CLOUD }, "cloud_x"))
        } else if !i.sync {
            Some(st(UNABLE, "cloud_x"))
        } else if !i.library {
            Some(st(NOT_READY, "cloud_x"))
        } else {
            None
        };
        if let Some(s) = fail {
            self.set(5, s);
            return Do::Nothing;
        }
        // checkInternetConnection (FUN_140152bc0).
        self.set(1, st(CHECKING, "wifi_3"));
        Do::InternetCheck
    }

    /// The internet check's reply (FUN_140152d40): Ok when the reply has a status outside
    /// 400-599 (FUN_14030b3c0), else the reply's http::Error if it has one.
    pub fn internet_reply(&mut self, r: Result<(), Option<u8>>, now: f64) -> Do {
        match r {
            Ok(()) => {
                log::info!("Got ok reply from internet check");
                // FUN_1401525d0.
                self.set(2, st(WAITING, "cloud_download"));
                if self.timer.is_none() {
                    self.timer = Some(now + TIMEOUT);
                }
                Do::RequestSync
            }
            Err(e) => {
                // internetUnavailableStatus (FUN_140152950): the text changes, the detail stays
                // empty.
                let mut s = st(if self.on_device { OFFLINE_DEVICE } else { OFFLINE }, "wifi_x");
                match e {
                    Some(6) => s.text = SSL_TIME.into(),
                    Some(7) => s.text = SSL_HANDSHAKE.into(),
                    // `({:?})` of the http::Error: its name as an fmt debug string.
                    Some(c) => s.text.push_str(&format!("({:?})", crate::api::http_error_text(c))),
                    None => {}
                }
                self.set(5, s);
                Do::Nothing
            }
        }
    }

    /// syncStatusChanged (FUN_140152640), in any state.
    pub fn sync_status(&mut self, status: u8, detail: &str) {
        self.timer = None;
        match status {
            0 => self.set(3, st(long_text(0), "cloud_download")),
            1 => self.set(4, st(long_text(1), "checkmark")),
            s => self.set(5, Status { text: long_text(s).into(), icon: "cloud_x", detail: detail.into() }),
        }
    }

    /// updateSyncProgress (FUN_140152730) with progressCounts' state text, transferred and
    /// scheduled: only in state 3.
    pub fn progress(&mut self, state: &str, transferred: u32, scheduled: u32) {
        if self.state != 3 {
            return;
        }
        let mut s = st(long_text(0), "cloud_download");
        if scheduled > 0 {
            s.text = format!("{state} ({transferred} of {scheduled})");
        }
        self.set(3, s);
    }

    /// The timer's timeout (FUN_140151bf0).
    pub fn tick(&mut self, now: f64) {
        if self.timer.is_some_and(|t| now >= t) {
            self.timer = None;
            log::info!("Got timeout in state:{}", self.state);
            match self.state {
                2 => self.set(5, st(UNABLE, "cloud_x")),
                // Unreachable in the app too: entering state 3 stops the timer.
                3 => self.set(5, st(NOT_SYNCING, "cloud_x")),
                _ => {}
            }
        }
    }

    /// When the timer fires, for the UI's repaint.
    pub fn due(&self) -> Option<f64> {
        self.timer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Inputs = Inputs { online: true, token: true, sync: true, library: true };

    #[test]
    fn start_runs_the_tests_in_order() {
        let mut c = Checker::default();
        assert_eq!(c.start(&Inputs { online: false, token: false, sync: false, library: false }), Do::Nothing);
        assert_eq!((c.state, c.status.text.as_str(), c.status.icon), (5, NO_WIFI, "wifi_x"));
        assert!(c.error() && !c.running());
        c.start(&Inputs { online: true, token: false, sync: false, library: false });
        assert_eq!(c.status.text, NO_CLOUD);
        c.start(&Inputs { online: true, token: true, sync: false, library: false });
        assert_eq!(c.status.text, UNABLE);
        c.start(&Inputs { online: true, token: true, sync: true, library: false });
        assert_eq!(c.status.text, NOT_READY);
        assert_eq!(c.start(&ALL), Do::InternetCheck);
        assert_eq!((c.state, c.status.text.as_str(), c.status.icon), (1, CHECKING, "wifi_3"));
        assert_eq!(c.start(&ALL), Do::Nothing, "start check called when running");
    }

    #[test]
    fn internet_failures_change_the_text_only() {
        let mut c = Checker::default();
        c.start(&ALL);
        c.internet_reply(Err(Some(2)), 0.0);
        assert_eq!(c.status, Status { text: format!("{OFFLINE}(\"Host not found error\")"), icon: "wifi_x", detail: String::new() });
        c.start(&ALL);
        c.internet_reply(Err(Some(6)), 0.0);
        assert_eq!(c.status.text, SSL_TIME);
        c.start(&ALL);
        c.internet_reply(Err(Some(7)), 0.0);
        assert_eq!(c.status.text, SSL_HANDSHAKE);
        c.start(&ALL);
        c.internet_reply(Err(None), 0.0);
        assert_eq!(c.status.text, OFFLINE, "a 4xx or 5xx with no http::Error");
    }

    #[test]
    fn waiting_times_out_after_10_s_unless_a_status_arrives() {
        let mut c = Checker::default();
        c.start(&ALL);
        assert_eq!(c.internet_reply(Ok(()), 100.0), Do::RequestSync);
        assert_eq!((c.state, c.status.text.as_str()), (2, WAITING));
        c.tick(109.9);
        assert_eq!(c.state, 2);
        c.tick(110.0);
        assert_eq!((c.state, c.status.text.as_str(), c.status.icon), (5, UNABLE, "cloud_x"));

        c.start(&ALL);
        c.internet_reply(Ok(()), 200.0);
        c.sync_status(0, "");
        assert_eq!((c.state, c.status.text.as_str()), (3, "Syncing..."));
        c.progress("Syncing", 3, 5);
        assert_eq!(c.status.text, "Syncing (3 of 5)");
        c.progress("Syncing", 0, 0);
        assert_eq!(c.status.text, "Syncing...");
        c.tick(300.0);
        assert_eq!(c.state, 3, "entering state 3 stopped the timer");
        c.sync_status(1, "");
        assert_eq!((c.state, c.status.text.as_str(), c.status.icon), (4, "Sync completed successfully.", "checkmark"));
        c.progress("Syncing", 1, 2);
        assert_eq!(c.state, 4, "progress only in state 3");
    }

    #[test]
    fn a_background_failure_sets_the_error_with_its_detail() {
        let mut c = Checker::default();
        c.sync_status(8, "reqwest: timed out");
        assert!(c.error());
        assert_eq!(c.status, Status { text: long_text(8).into(), icon: "cloud_x", detail: "reqwest: timed out".into() });
    }
}
