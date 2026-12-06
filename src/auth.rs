//! Authentication: pairing, the user token and log out (docs/app/dialogs.md 2.7-2.12). One task
//! owns the device token and the user token, as the app's Authentication object does; the UI
//! sends it requests and gets events back. The Screen Share engine starts once a user token is
//! in hand and stops on log out.
//!
//! user/new, device/delete and the internet check run as the app's transactions do: sent from
//! here, answered later, while other requests go on. Their replies come back through `Inner`.
//! A logout does not cancel a pending user/new in the app (abortLogin covers only the
//! device-token request, +0x50); rmclient lets the request run but drops its reply (UX-FIX in
//! on_user_token_reply).

use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep_until};
use url::Url;

use crate::api::{Api, Cloud, DEVICE_DESC, LoginResult, Pairing, UserNewReply, UserToken};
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
    /// loggedInChanged after a login attempt, with loginResult and loginErrorMessage. `error` is
    /// None when a device token was stored, else the failure as the request saw it (api.rs
    /// Pairing::Failed detail).
    LoginFinished { result: LoginResult, message: String, error: Option<String> },
    /// userTokenErrorMessageReceived(body): a failed user/new reply with a non-empty body,
    /// emitted before the reply's other handling (FUN_14007e700).
    UserTokenErrorMessage(String),
    /// deviceMissingChanged.
    DeviceMissing(bool),
    /// A new user token, as UserInfo reads it on authTokenChanged (FUN_1400cf050 through
    /// Authentication's getter FUN_14007c390): only while a device token is held, since with
    /// none the getter is an error and UserInfo stays empty.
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

/// Replies to the requests auth sends without waiting.
enum Inner {
    /// The `webapp` host for user/new (fetchUserToken's lambda, FUN_14007eb10), and the host a
    /// discovery resolved, to cache.
    /// Each carries the session it was asked in (Auth::session).
    UserHost(u64, anyhow::Result<Url>, Option<String>),
    /// The user/new reply (the lambda FUN_140082de0: clear +0x5c, onUserTokenReplyFinished).
    UserReply(u64, anyhow::Result<UserNewReply>),
}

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
    /// +0x5c: a user/new request is in flight. Set when it is sent, cleared when its reply
    /// lands, and (UX-FIX, auth_logout) at logout.
    user_in_flight: bool,
    /// Counts logouts: a reply to a request asked before the last logout is dropped.
    session: u64,
    /// UserToken's timer: the refresh before expiry. clearUserToken stops it.
    refresh_at: Option<Instant>,
    /// tryRetry's QTimer::singleShot calls: each runs fetchUserToken once, and nothing stops
    /// them.
    retries: Vec<Instant>,
    /// AuthProvider's value (+0x20): Authentication's getter (FUN_14007c390) as it last read
    /// it, the token only while a device token is held. The engine and sync read it.
    tokens: tokio::sync::watch::Sender<Option<UserToken>>,
    /// Whether a device token is held, for the Manager's choice between parking a request and
    /// failing it (api.rs user_token).
    logged_in: tokio::sync::watch::Sender<bool>,
    /// Refresh requests from the engine (AuthProvider::refreshAuthToken).
    refresh_tx: UnboundedSender<()>,
    inner: UnboundedSender<Inner>,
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
    let (inner, mut inner_rx) = tokio::sync::mpsc::unbounded_channel();
    let logged_in = tokio::sync::watch::channel(api.device_token.is_some()).0;
    let mut a = Auth {
        cloud,
        profile,
        api,
        events,
        engine,
        engine_running: false,
        starting: false,
        refreshing: false,
        retry_count: 0,
        user_in_flight: false,
        session: 0,
        refresh_at: None,
        retries: Vec::new(),
        tokens: tokio::sync::watch::channel(None).0,
        logged_in,
        refresh_tx,
        inner,
    };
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
        None if a.api.device_token.is_some() => a.refresh_auth_token(),
        None => {}
    }
    loop {
        let wake = a.refresh_at.into_iter().chain(a.retries.iter().copied()).min();
        tokio::select! {
            r = requests.recv() => match r {
                Some(Request::Login(code)) => a.legacy_login(&code).await,
                Some(Request::RefreshToken) => a.refresh_auth_token(),
                Some(Request::Logout) => a.logout(),
                Some(Request::InternetCheck) => {
                    let (api, events) = (a.api.clone(), a.events.clone());
                    tokio::spawn(async move {
                        events.send(Event::InternetCheck(api.internet_check().await)).ok();
                    });
                }
                None => break,
            },
            Some(m) = inner_rx.recv() => match m {
                Inner::UserHost(session, r, webapp) => {
                    a.api.set_webapp(webapp);
                    if session == a.session {
                        a.on_user_token_host(r);
                    } else {
                        log::info!("Dropping a user token hostname asked before logout");
                    }
                }
                Inner::UserReply(session, r) => a.on_user_token_reply(session, r),
            },
            // AuthProvider invokes refreshAuthToken queued on Authentication (FUN_140073ea0,
            // the thunk at 0x140077968 jumps to vtable +0x70).
            Some(()) = refresh_rx.recv() => a.refresh_auth_token(),
            _ = async { sleep_until(wake.unwrap()).await }, if wake.is_some() => {
                let now = Instant::now();
                if a.refresh_at.is_some_and(|t| t <= now) {
                    a.refresh_at = None;
                } else if let Some(i) = a.retries.iter().position(|t| *t <= now) {
                    a.retries.remove(i);
                }
                a.fetch_user_token();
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
                // loggedInChanged: AuthProvider re-reads the getter (FUN_140075de0).
                self.publish();
                self.emit(Event::LoginFinished { result: LoginResult::Ok, message: String::new(), error: None });
                log::info!("New device token triggers a new user token");
                self.refresh_auth_token();
            }
            Pairing::Failed { result, message, detail } => self.emit(Event::LoginFinished { result, message, error: Some(detail) }),
        }
    }

    /// refreshAuthToken (FUN_14007c520).
    fn refresh_auth_token(&mut self) {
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
        self.fetch_user_token();
    }

    /// AuthProvider's slots (FUN_140075cd0 on authTokenChanged, FUN_140075de0 on
    /// loggedInChanged): read Authentication's getter (FUN_14007c390: error 1 without a device
    /// token, error 0 without a user token, else the token) and emit IAuthProvider's
    /// authTokenChanged only when it differs from the value held (FUN_140073fe0). Two errors of
    /// the same kind compare equal, so a user token stored with no device token reaches no one.
    fn publish(&mut self) {
        let held = self.api.device_token.is_some();
        self.logged_in.send_if_modified(|l| std::mem::replace(l, held) != held);
        let view = if held { self.api.user.clone() } else { None };
        self.tokens.send_if_modified(|t| {
            let changed = t.as_ref().map(|t| &t.raw) != view.as_ref().map(|t| &t.raw);
            if changed {
                *t = view.clone();
            }
            changed
        });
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
        // authTokenChanged: AuthProvider and UserInfo read the getter, which is an error while
        // no device token is held (a token stored without one, read at startup): then nothing
        // changes for them.
        self.publish();
        if self.api.device_token.is_none() {
            return;
        }
        self.emit(Event::UserToken(token.raw.clone()));
        if !self.engine_running {
            let mut api = self.api.clone().with_shared_token(self.tokens.subscribe(), self.refresh_tx.clone()).with_login_state(self.logged_in.subscribe());
            api.set_user_token(Some(token));
            (self.engine)(Some(api), self.starting);
            self.engine_running = true;
        }
    }

    /// clearUserToken (FUN_14007c270): when a token is held, the setting goes too, and
    /// UserToken's timer stops (FUN_14008a040). tryRetry's single shots are not stopped.
    fn clear_user_token(&mut self) {
        log::info!("Clearing user token");
        if self.profile.user_token.take().is_some()
            && let Err(e) = store::save(&self.cloud, &self.profile)
        {
            log::error!("cannot clear the stored user token: {e:#}");
        }
        self.api.set_user_token(None);
        self.refresh_at = None;
        self.publish();
    }

    /// fetchUserToken (FUN_14007e590): with no device token, stop; otherwise resolve `webapp`.
    fn fetch_user_token(&mut self) {
        if self.api.device_token.is_none() {
            log::debug!("need device token to create user token");
            return;
        }
        match self.api.cached_token_base() {
            Some(u) => self.on_user_token_host(Ok(u)),
            None => {
                let (mut api, tx, session) = (self.api.clone(), self.inner.clone(), self.session);
                tokio::spawn(async move {
                    let r = api.token_base().await;
                    tx.send(Inner::UserHost(session, r, api.webapp())).ok();
                });
            }
        }
    }

    /// onUserTokenHostNameReceived (FUN_14007eb10): a failed discovery retries; a request in
    /// flight (+0x5c) stops this one; otherwise POST user/new with the device token as it is
    /// now (FUN_14007c140).
    fn on_user_token_host(&mut self, r: anyhow::Result<Url>) {
        let base = match r {
            Ok(u) => u,
            Err(e) => {
                log::warn!("No hostname received for the user token request: {e:#}");
                return self.try_retry();
            }
        };
        log::info!("userTokenHostname received: {}", base.host_str().unwrap_or_default());
        if self.user_in_flight {
            log::warn!("User token request already in flight");
            return;
        }
        let device_token = self.api.device_token.clone().unwrap_or_default();
        log::info!("POSTing user/new request");
        self.user_in_flight = true;
        let (api, tx, session) = (self.api.clone(), self.inner.clone(), self.session);
        tokio::spawn(async move {
            let r = api.post_user_new(base, &device_token).await;
            tx.send(Inner::UserReply(session, r)).ok();
        });
    }

    /// The lambda FUN_140082de0 (clear +0x5c) and onUserTokenReplyFinished (FUN_14007e700).
    fn on_user_token_reply(&mut self, session: u64, reply: anyhow::Result<UserNewReply>) {
        // UX-FIX(FUN_140082de0, onUserTokenReplyFinished FUN_14007e700): the app handles a
        // user/new reply that lands after logout against the logged-out state: a 200 stores the
        // token again with no device token, and a 401/403 runs logout again, sending
        // device/delete with an empty bearer (or, after a new pairing, logs that session out and
        // deletes its device). We drop the reply, because it belongs to a session that is gone
        // (my decision, 2026-12-04: when the client sends is client logic; requests stay the app's).
        if session != self.session {
            log::info!("Dropping a user/new reply asked before logout");
            return;
        }
        self.user_in_flight = false;
        let reply = match reply {
            Ok(r) => r,
            Err(e) => {
                log::warn!("User token error: {e:#}");
                return self.try_retry();
            }
        };
        let UserNewReply { status, body, migrate, content_type } = reply;
        // UX-FIX(onUserTokenReplyFinished FUN_14007e700): the app logs out and deletes the
        // device on any 401/403, whoever sent it. We do so only when the reply is the cloud's
        // own error (api::cloud_error); a 401/403 from a proxy, captive portal or CDN rule is
        // handled as a network error (no status, no body: tryRetry), because unpairing on it
        // loses the pairing for nothing (my decision, 2026-12-04; ../cloud/docs/rmfakecloud-fork.md
        // has a CDN 403 on user/new unpairing tablets).
        // A body naming a missing tablet still sets deviceMissing first, as in the app.
        if matches!(status, 401 | 403) && !body.contains("You must connect a rM device") && !crate::api::cloud_error(&content_type, &body) {
            log::warn!("User token error: {status} not from the cloud ({content_type}), handled as a network error");
            return self.try_retry();
        }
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
        if !body.is_empty() {
            self.emit(Event::UserTokenErrorMessage(body.clone()));
        }
        if body.contains("You must connect a rM device") {
            self.emit(Event::DeviceMissing(true));
            self.refreshing = false;
        } else if status == 401 || status == 403 {
            // ILogout::logout on +0x10 (FUN_14007e700, vtable 0x140ffb798 slot 1): only
            // Authentication::logout, on the real cloud as on the bench. The library, the sync
            // helper and Screen Share stay, as loggedOutFromCloud has no handler (sync-cloud.md
            // row 12).
            log::info!("Device token timed out");
            self.auth_logout();
        } else {
            self.try_retry();
        }
    }

    /// UserToken's timer: refresh 5 minutes before expiry, or at once when closer than that.
    fn schedule_refresh(&mut self, t: &UserToken) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let left = Duration::from_secs(t.exp.saturating_sub(now).max(0) as u64);
        self.refresh_at = Some(Instant::now() + left.saturating_sub(REFRESH_AHEAD));
    }

    /// tryRetry (FUN_14007efe0).
    fn try_retry(&mut self) {
        if self.retry_count < RETRY_MS.len() {
            let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as u64 % 100;
            let ms = RETRY_MS[self.retry_count] + jitter;
            self.retry_count += 1;
            log::info!("Retrying fetching user token in {ms}, retry count: {}", self.retry_count);
            self.retries.push(Instant::now() + Duration::from_millis(ms));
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
    fn logout(&mut self) {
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
        self.auth_logout();
    }

    /// Authentication::logout (FUN_14007cde0): abortLogin (nothing to abort here: legacy_login
    /// awaits device/new), copy and clear the device token, clearUserToken, loggedInChanged,
    /// then device/delete with the copy as Bearer (onLogoutHostNameReceived FUN_14007e1d0).
    fn auth_logout(&mut self) {
        let old = self.api.device_token.take().unwrap_or_default();
        self.profile.device_token = None;
        if let Err(e) = store::save(&self.cloud, &self.profile) {
            log::error!("cannot clear the device token: {e:#}");
        }
        self.clear_user_token();
        // UX-FIX(authentication.cpp logout FUN_14007cde0, tryRetry FUN_14007efe0): the app's
        // logout leaves the refreshing flag (+0x1e9), the retry count, tryRetry's pending
        // single shots and the in-flight flag (+0x5c) of a pending user/new as they are. Left
        // set, the next pairing's refreshAuthToken says "Already refreshing user token" (or
        // its fetch "User token request already in flight") and no user token comes unless the
        // old reply clears it. We end the user-token fetch with the session: its reply is
        // dropped (on_user_token_reply), the flags reset and the retries cancelled.
        self.session += 1;
        self.user_in_flight = false;
        self.refreshing = false;
        self.retry_count = 0;
        self.retries.clear();
        self.emit(Event::LoggedOut);
        let mut api = self.api.clone();
        tokio::spawn(async move {
            match api.device_delete(&old).await {
                Ok(()) => log::info!("Logged out successfully"),
                Err(e) => log::warn!("{e:#}"),
            }
        });
    }
}
