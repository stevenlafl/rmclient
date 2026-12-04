//! Authentication: pairing, the user token and log out (docs/app/dialogs.md 2.7-2.12). One task
//! owns the device token and the user token, as the app's Authentication object does; the UI
//! sends it requests and gets events back. The Screen Share engine starts once a user token is
//! in hand and stops on log out.

use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep_until};

use crate::api::{Api, Cloud, DEVICE_DESC, LoginResult, Pairing, UserToken};
use crate::store::{self, Profile};

/// What the UI asks of Authentication.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// legacyLogin(code).
    Login(String),
    /// refreshAuthToken().
    RefreshToken,
    /// PlatformApp.logout() (the Screen Share stop is part of stopping the engine).
    Logout,
    /// The sync checker's internet check (Api::internet_check).
    InternetCheck,
}

/// What Authentication tells the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// loggedInChanged after a login attempt, with loginResult and loginErrorMessage. A device
    /// token was stored when the result is Ok and the message is empty.
    LoginFinished { result: LoginResult, message: String },
    /// deviceMissingChanged.
    DeviceMissing(bool),
    /// A new user token (UserInfo reads its claims).
    UserToken(String),
    /// loggedInChanged on log out, asked for or after a 401/403 on user/new.
    LoggedOut,
    /// The internet check's reply.
    InternetCheck(Result<(), Option<u8>>),
}

/// Starts (Some) or stops (None) the Screen Share engine and the sync service. The flag is
/// true when the start comes from the token stored at startup: the app then requests no sync
/// of its own (XoApp::onSyncProtocolChanged returns until XoApp+0x188 is set at 0x14009bf28),
/// and the first run waits for the notifications connect.
pub type EngineSwitch = Box<dyn FnMut(Option<Api>, bool) + Send>;

/// tryRetry bases (table at 0x1412225c8), in ms.
const RETRY_MS: [u64; 5] = [2000, 4000, 8000, 32000, 64000];
/// UserToken schedules the refresh 5 minutes before expiry.
const REFRESH_AHEAD: Duration = Duration::from_secs(300);

struct Auth {
    cloud: Cloud,
    profile: Profile,
    api: Api,
    events: UnboundedSender<Event>,
    engine: EngineSwitch,
    engine_running: bool,
    /// Setting the token stored at startup (see EngineSwitch).
    starting: bool,
    /// +0x1e9: a user-token fetch is under way (including its retries).
    refreshing: bool,
    /// +0x1f0, not reset on success (dialogs.md 2.9).
    retry_count: usize,
    /// When the next fetchUserToken runs: a retry or the refresh before expiry.
    next_fetch: Option<Instant>,
    /// The shared user token (the app's one UserToken): the engine and sync read it.
    tokens: tokio::sync::watch::Sender<Option<UserToken>>,
    /// Refresh requests from the engine (AuthProvider::refreshAuthToken).
    refresh_tx: tokio::sync::mpsc::UnboundedSender<()>,
}

pub async fn run(cloud: Cloud, profile: Profile, mut requests: UnboundedReceiver<Request>, events: UnboundedSender<Event>, engine: EngineSwitch) {
    let api = match Api::new(cloud.clone(), profile.device_id.clone(), profile.device_token.clone()) {
        Ok(a) => a,
        Err(e) => {
            log::error!("cannot build the HTTP client: {e:#}");
            return;
        }
    };
    let (refresh_tx, mut refresh_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut a = Auth { cloud, profile, api, events, engine, engine_running: false, starting: false, refreshing: false, retry_count: 0, next_fetch: None, tokens: tokio::sync::watch::channel(None).0, refresh_tx };
    // The constructor reads QSettings `UserToken` and sets it (FUN_14007c630, setUserToken
    // FUN_140089710); setDeviceId (FUN_14007c0c0) then fetches one only when none was stored.
    // A stored token that is close to expiry is refreshed at once by its timer.
    let stored = a.profile.user_token.clone().and_then(|raw| UserToken::parse(&raw).ok());
    match stored {
        Some(t) => {
            a.starting = true;
            a.set_user_token(t);
            a.starting = false;
        }
        None if a.api.device_token.is_some() => a.refresh_auth_token().await,
        None => {}
    }
    loop {
        let wake = a.next_fetch;
        tokio::select! {
            r = requests.recv() => match r {
                Some(Request::Login(code)) => a.legacy_login(&code).await,
                Some(Request::RefreshToken) => a.refresh_auth_token().await,
                Some(Request::Logout) => a.logout().await,
                Some(Request::InternetCheck) => {
                    let r = a.api.internet_check().await;
                    a.events.send(Event::InternetCheck(r)).ok();
                }
                None => break,
            },
            // AuthProvider invokes refreshAuthToken queued on Authentication (FUN_140073ea0,
            // the thunk at 0x140077968 jumps to vtable +0x70).
            Some(()) = refresh_rx.recv() => {
                a.refresh_auth_token().await;
            }
            _ = async { sleep_until(wake.unwrap()).await }, if wake.is_some() => {
                a.next_fetch = None;
                a.fetch_user_token().await;
            }
        }
    }
    if a.engine_running {
        (a.engine)(None, false);
    }
}

impl Auth {
    fn emit(&self, e: Event) {
        self.events.send(e).ok();
    }

    async fn legacy_login(&mut self, code: &str) {
        match self.api.device_new(code, DEVICE_DESC).await {
            Pairing::Token(t) => {
                log::info!("Received device token! {}...", t.chars().take(8).collect::<String>());
                self.profile.device_token = Some(t);
                if let Err(e) = store::save(&self.cloud, &self.profile) {
                    log::error!("cannot store the device token: {e:#}");
                }
                self.emit(Event::LoginFinished { result: LoginResult::Ok, message: String::new() });
                log::info!("New device token triggers a new user token");
                self.refresh_auth_token().await;
            }
            Pairing::Failed { result, message } => self.emit(Event::LoginFinished { result, message }),
        }
    }

    /// refreshAuthToken (FUN_14007c520).
    async fn refresh_auth_token(&mut self) {
        if self.api.device_token.is_none() {
            log::warn!("Can't fetch a user token without a device token");
            self.clear_user_token();
            return;
        }
        if self.refreshing {
            log::info!("Already refreshing user token");
            return;
        }
        log::info!("Requesting user token");
        self.refreshing = true;
        self.fetch_user_token().await;
    }

    /// FUN_14007c630: save QSettings `UserToken`, then UserToken::setUserToken (parse the
    /// expiry, arm the refresh) and authTokenChanged, which starts the engine the first time.
    fn set_user_token(&mut self, token: UserToken) {
        if self.profile.user_token.as_deref() != Some(token.raw.as_str()) {
            self.profile.user_token = Some(token.raw.clone());
            if let Err(e) = store::save(&self.cloud, &self.profile) {
                log::error!("cannot store the user token: {e:#}");
            }
        }
        self.schedule_refresh(&token);
        self.api.set_user_token(Some(token.clone()));
        // AuthProvider (FUN_140075cd0) re-reads the token and emits IAuthProvider's
        // authTokenChanged only when it differs from the one it holds (+0x20), though
        // setUserToken signals even for the same token.
        self.tokens.send_if_modified(|t| {
            let changed = t.as_ref().map(|t| &t.raw) != Some(&token.raw);
            if changed {
                *t = Some(token.clone());
            }
            changed
        });
        self.emit(Event::UserToken(token.raw.clone()));
        if !self.engine_running {
            let mut api = self.api.clone().with_shared_token(self.tokens.subscribe(), self.refresh_tx.clone());
            api.set_user_token(Some(token));
            (self.engine)(Some(api), self.starting);
            self.engine_running = true;
        }
    }

    /// clearUserToken (FUN_14007c270): when a token is held, the setting goes too.
    fn clear_user_token(&mut self) {
        log::info!("Clearing user token");
        if self.profile.user_token.take().is_some()
            && let Err(e) = store::save(&self.cloud, &self.profile)
        {
            log::error!("cannot clear the stored user token: {e:#}");
        }
        self.api.set_user_token(None);
        self.tokens.send_if_modified(|t| t.take().is_some());
        self.next_fetch = None;
    }

    /// fetchUserToken and onUserTokenReplyFinished (FUN_14007e590, FUN_14007e700).
    async fn fetch_user_token(&mut self) {
        let reply = match self.api.user_new().await {
            Ok(r) => r,
            Err(e) => {
                log::warn!("User token error: {e:#}");
                return self.try_retry();
            }
        };
        let (status, body, migrate) = reply;
        if (200..300).contains(&status) {
            let token = match UserToken::parse(&body) {
                Ok(t) => t,
                Err(e) => {
                    // Authentication stores the new string (FUN_14007c630), then setUserToken
                    // (FUN_140089710) does nothing when parseTimeinfo fails: no token switch, no
                    // timer, no retry.
                    log::warn!("Could not parse UserToken: {e:#}");
                    self.profile.user_token = Some(body.trim().to_owned());
                    if let Err(e) = store::save(&self.cloud, &self.profile) {
                        log::error!("cannot store the user token: {e:#}");
                    }
                    self.refreshing = false;
                    return;
                }
            };
            log::info!("got new usertoken: {}...", body.chars().take(8).collect::<String>());
            if migrate {
                log::info!("Detected migration to auth v2");
                // State 2 (unset) becomes State 0: Auth/automaticMigrate = true, stored.
                let mut st = store::load_settings();
                if st.auth_automatic_migrate.is_none() {
                    st.auth_automatic_migrate = Some(true);
                    log::info!("Setting Auth/automaticMigrate to true");
                    if let Err(e) = store::save_settings(&st) {
                        log::warn!("saving settings: {e:#}");
                    }
                }
            }
            self.refreshing = false;
            self.emit(Event::DeviceMissing(false));
            self.set_user_token(token);
            return;
        }
        log::warn!("User token error: {status}, {body}");
        if body.contains("You must connect a rM device") {
            self.emit(Event::DeviceMissing(true));
            self.refreshing = false;
        } else if (status == 401 || status == 403) && matches!(self.cloud, Cloud::Production) {
            // The app logs out here, which sends device/delete. On the real cloud that changes
            // the account without a click, so it waits for Steven's go-ahead (ISSUES.md).
            log::warn!("Device token rejected ({status}); the app would log out and delete this device. Not done on the real cloud.");
            self.refreshing = false;
        } else if status == 401 || status == 403 {
            // ILogout::logout on +0x10 (FUN_14007e700, vtable 0x140ffb798 slot 1): only
            // Authentication::logout. The library, the sync helper and Screen Share stay, as
            // loggedOutFromCloud has no handler (sync-cloud.md row 12).
            log::info!("Device token timed out");
            self.auth_logout().await;
            self.refreshing = false;
        } else {
            self.try_retry();
        }
    }

    /// UserToken's timer: refresh 5 minutes before expiry, or at once when closer than that.
    fn schedule_refresh(&mut self, t: &UserToken) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let left = Duration::from_secs(t.exp.saturating_sub(now).max(0) as u64);
        self.next_fetch = Some(Instant::now() + left.saturating_sub(REFRESH_AHEAD));
    }

    /// tryRetry (FUN_14007efe0).
    fn try_retry(&mut self) {
        if self.retry_count < RETRY_MS.len() {
            let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as u64 % 100;
            let ms = RETRY_MS[self.retry_count] + jitter;
            self.retry_count += 1;
            log::info!("Retrying fetching user token in {ms}, retry count: {}", self.retry_count);
            self.next_fetch = Some(Instant::now() + Duration::from_millis(ms));
        } else {
            self.refreshing = false;
            self.retry_count = 0;
            log::warn!("Exhausted retries for fetching user token");
        }
    }

    /// PlatformApp::logout down to Authentication::logout (dialogs.md 2.12;
    /// docs/traces/sync-cloud.md row 12): stop sync and Screen Share, clear the library (memory
    /// and files), then the tokens and device/delete. No logout sync: the desktop never calls
    /// LogoutHandler::checkReadyForLogout, the only way to request one.
    async fn logout(&mut self) {
        log::info!("Logout requested");
        if self.engine_running {
            (self.engine)(None, false);
            self.engine_running = false;
        }
        // Step 5, Metadata::clear, ends in cleanupFilesystem (FUN_1404cb5d0): the library folder
        // goes now, at logout, before Authentication::logout.
        match store::data_dir(&self.cloud) {
            Ok(dir) => {
                if let Err(e) = crate::sync::clear_library(&dir.join("library")) {
                    log::warn!("{e:#}");
                }
                std::fs::remove_file(dir.join("tree.json")).ok();
            }
            Err(e) => log::warn!("{e:#}"),
        }
        self.auth_logout().await;
    }

    /// Authentication::logout (FUN_14007cde0): the tokens, loggedInChanged and device/delete.
    async fn auth_logout(&mut self) {
        let old = self.api.device_token.take();
        self.profile.device_token = None;
        if let Err(e) = store::save(&self.cloud, &self.profile) {
            log::error!("cannot clear the device token: {e:#}");
        }
        self.clear_user_token();
        // UX-FIX(authentication.cpp logout FUN_14007cde0, tryRetry FUN_14007efe0): the app's
        // logout leaves the refreshing flag (+0x1e9) set when it happens during a retry
        // backoff; the pending retry then finds no device token and stops without clearing
        // it, so after the next pairing refreshAuthToken says "Already refreshing user
        // token" and no user token ever comes. We end the refresh with the session.
        self.refreshing = false;
        self.retry_count = 0;
        self.emit(Event::LoggedOut);
        if let Some(t) = old {
            match self.api.device_delete(&t).await {
                Ok(()) => log::info!("Logged out successfully"),
                Err(e) => log::warn!("{e:#}"),
            }
        }
    }
}
