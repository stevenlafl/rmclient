//! Authentication against the bench: pairing from the wizard's code, the user token, the
//! engine switch, log out with device/delete, and the failure results the wizard maps.
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use rmclient::api::{Api, Cloud, LoginResult};
use rmclient::auth::{self, Event, Request};
use rmclient::store::{self, Profile};
use rmclient_e2e::pair_on_bench;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use url::Url;

/// Profiles go to a scratch config dir, never ~/.config.
fn config_dir() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("login-config");
        // SAFETY: set once, before any test thread reads the environment.
        unsafe { std::env::set_var("RMCLIENT_CONFIG_HOME", d) };
    });
}

async fn bench() -> Url {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    Url::parse(&format!("http://{addr}")).unwrap()
}

async fn otc(base: &Url) -> String {
    let v: serde_json::Value = reqwest::Client::new().post(base.join("/bench/v1/otc").unwrap()).send().await.unwrap().json().await.unwrap();
    v["code"].as_str().unwrap().to_owned()
}

struct Session {
    req: UnboundedSender<Request>,
    events: UnboundedReceiver<Event>,
    /// Every engine switch: true for a start, false for a stop.
    switches: Arc<Mutex<Vec<bool>>>,
    /// The Api the engine was last started with.
    engine_api: Arc<Mutex<Option<Api>>>,
}

fn start(base: &Url, profile: Profile) -> Session {
    config_dir();
    let (req, rrx) = unbounded_channel();
    let (etx, events) = unbounded_channel();
    let switches: Arc<Mutex<Vec<bool>>> = Arc::default();
    let engine_api: Arc<Mutex<Option<Api>>> = Arc::default();
    let (sw, ea) = (switches.clone(), engine_api.clone());
    tokio::spawn(auth::run(
        Cloud::Bench(base.clone()),
        profile,
        rrx,
        etx,
        Box::new(move |api: Option<Api>, _startup: bool| {
            sw.lock().unwrap().push(api.is_some());
            *ea.lock().unwrap() = api;
        }),
    ));
    Session { req, events, switches, engine_api }
}

impl Session {
    async fn next(&mut self) -> Event {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv()).await.expect("no event").expect("auth stopped")
    }
}

fn fresh(id: &str) -> Profile {
    Profile { device_id: id.into(), device_token: None, user_token: None }
}

#[tokio::test]
async fn login_pairs_gets_a_user_token_and_starts_the_engine() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-ok"));
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    assert_eq!(s.next().await, Event::LoginFinished { result: LoginResult::Ok, message: String::new(), error: None });
    assert_eq!(s.next().await, Event::DeviceMissing(false));
    let Event::UserToken(raw) = s.next().await else { panic!("no user token") };
    let t = rmclient::api::UserToken::parse(&raw).unwrap();
    assert_eq!(t.profile(), ("Bench".into(), "bench@localhost".into()));
    assert_eq!(*s.switches.lock().unwrap(), vec![true]);
    // The device token is stored for the next start.
    let p = store::load(&Cloud::Bench(base.clone())).unwrap();
    assert_eq!(p.device_id, "login-ok");
    assert!(p.device_token.is_some());
    assert_eq!(p.user_token.as_deref(), Some(raw.as_str()), "kept as QSettings UserToken");
}

#[tokio::test]
async fn a_stored_user_token_is_used_at_start_without_user_new() {
    let base = bench().await;
    let mut api = pair_on_bench(&base, "login-kept", "desktop-windows").await.unwrap();
    let (status, raw, _) = api.user_new().await.unwrap();
    assert_eq!(status, 200);
    let mut s = start(&base, Profile { device_id: "login-kept".into(), device_token: api.device_token.clone(), user_token: Some(raw.clone()) });
    // No user/new: only a fetch reports DeviceMissing(false) before the token.
    assert_eq!(s.next().await, Event::UserToken(raw));
    assert_eq!(*s.switches.lock().unwrap(), vec![true]);
    assert!(tokio::time::timeout(Duration::from_millis(300), s.events.recv()).await.is_err(), "nothing else at start");

    // The engine's notifications socket asks auth for a new token on an auth error
    // (AuthProvider::refreshAuthToken): auth runs refreshAuthToken, which fetches one.
    assert!(s.engine_api.lock().unwrap().as_ref().unwrap().request_refresh());
    assert_eq!(s.next().await, Event::DeviceMissing(false));
    assert!(matches!(s.next().await, Event::UserToken(_)));
    assert_eq!(*s.switches.lock().unwrap(), vec![true], "the engine keeps running");
}

#[tokio::test]
async fn a_stored_device_token_fetches_a_user_token_at_start() {
    let base = bench().await;
    let api = pair_on_bench(&base, "login-stored", "desktop-windows").await.unwrap();
    let mut s = start(&base, Profile { device_id: "login-stored".into(), device_token: api.device_token.clone(), user_token: None });
    assert_eq!(s.next().await, Event::DeviceMissing(false));
    assert!(matches!(s.next().await, Event::UserToken(_)));
    assert_eq!(*s.switches.lock().unwrap(), vec![true]);
}

#[tokio::test]
async fn a_wrong_code_is_invalid_one_time_code() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-wrong"));
    s.req.send(Request::Login("ABCDEFGH".into())).unwrap();
    let Event::LoginFinished { result, message, error } = s.next().await else { panic!() };
    assert_eq!((result, message.as_str()), (LoginResult::InvalidOneTimeCode, ""));
    assert!(error.is_some(), "a failure carries the request's error");
    assert!(s.switches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_already_paired_device_id_is_device_already_connected() {
    let base = bench().await;
    pair_on_bench(&base, "login-dup", "desktop-windows").await.unwrap();
    let mut s = start(&base, fresh("login-dup"));
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    // 409: the app leaves the message empty; the wizard's UX-FIX toasts the status instead.
    let Event::LoginFinished { result, message, error } = s.next().await else { panic!() };
    assert_eq!((result, message.as_str()), (LoginResult::DeviceAlreadyConnected, ""));
    assert!(error.as_deref().is_some_and(|e| e.starts_with("HTTP 409")), "{error:?}");
}

#[tokio::test]
async fn an_unreachable_cloud_is_a_hostname_network_error() {
    // Nothing listens on port 9 of loopback; bench mode skips discovery, so the POST fails.
    let base = Url::parse("http://127.0.0.1:9").unwrap();
    let mut s = start(&base, fresh("login-down"));
    s.req.send(Request::Login("ABCDEFGH".into())).unwrap();
    let Event::LoginFinished { result, message, error } = s.next().await else { panic!() };
    // Connection refused is no timeout: loginResult stays Ok and the message is the
    // http::Error text, which the app would leave the wizard hanging on (UX-FIX in the UI).
    assert_eq!((result, message.as_str()), (LoginResult::Ok, "Unspecified network error"));
    assert_eq!(error.as_deref(), Some("Unspecified network error"));
}

#[tokio::test]
async fn logout_clears_the_token_stops_the_engine_and_deletes_the_device() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-out"));
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    while !matches!(s.next().await, Event::UserToken(_)) {}
    let token = store::load(&Cloud::Bench(base.clone())).unwrap().device_token.unwrap();
    // A synced library: the app deletes it at logout and sends no sync (no logout sync on the
    // desktop; docs/traces/sync-cloud.md row 12).
    let data = store::data_dir(&Cloud::Bench(base.clone())).unwrap();
    std::fs::create_dir_all(data.join("library")).unwrap();
    std::fs::write(data.join("library/doc.metadata"), b"{}").unwrap();
    std::fs::write(data.join("tree.json"), b"{}").unwrap();

    s.req.send(Request::Logout).unwrap();
    assert_eq!(s.next().await, Event::LoggedOut);
    let log: Vec<[String; 6]> = reqwest::get(base.join("/bench/v1/sync/log").unwrap()).await.unwrap().json().await.unwrap();
    assert!(log.is_empty(), "logout sent sync requests: {log:?}");
    assert!(!data.join("tree.json").exists() && !data.join("library/doc.metadata").exists());
    assert_eq!(*s.switches.lock().unwrap(), vec![true, false]);
    let p = store::load(&Cloud::Bench(base.clone())).unwrap();
    assert_eq!((p.device_id.as_str(), p.device_token.is_none(), p.user_token.is_none()), ("login-out", true, true));
    // device/delete reached the bench: the old token no longer gets a user token.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut api = Api::new(Cloud::Bench(base.clone()), "login-out".into(), Some(token)).unwrap();
    assert_eq!(api.user_new().await.unwrap().0, 401);
}

/// A 401 on user/new runs only Authentication::logout (FUN_14007e700 through vtable 0x140ffb798
/// slot 1): the tokens go and device/delete is sent, but the library and tree.json stay and the
/// engine is not stopped, unlike a Logout.
#[tokio::test]
async fn a_rejected_device_token_logs_out_without_clearing_the_library() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-401"));
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    while !matches!(s.next().await, Event::UserToken(_)) {}
    drop(s);
    let token = store::load(&Cloud::Bench(base.clone())).unwrap().device_token.unwrap();
    let mut api = Api::new(Cloud::Bench(base.clone()), "login-401".into(), Some(token.clone())).unwrap();
    api.device_delete(&token).await.unwrap();
    let data = store::data_dir(&Cloud::Bench(base.clone())).unwrap();
    std::fs::create_dir_all(data.join("library")).unwrap();
    std::fs::write(data.join("library/doc.metadata"), b"{}").unwrap();
    std::fs::write(data.join("tree.json"), b"{}").unwrap();

    let p = Profile { device_id: "login-401".into(), device_token: Some(token), user_token: None };
    let mut s = start(&base, p);
    loop {
        if s.next().await == Event::LoggedOut {
            break;
        }
    }
    assert!(data.join("tree.json").exists() && data.join("library/doc.metadata").exists());
    assert!(!s.switches.lock().unwrap().contains(&false), "the engine was stopped");
    let p = store::load(&Cloud::Bench(base.clone())).unwrap();
    assert!(p.device_token.is_none() && p.user_token.is_none());
}

/// Hold the next user/new on the bench (rmbench's /bench/v1/token/hold): before the device
/// lookup, or after it (`afterLookup`, a late reply the request earned on arrival).
async fn hold_user_new(base: &Url, ms: u64, after_lookup: bool) {
    let body = serde_json::json!({"path": "/token/json/2/user/new", "delayMs": ms, "afterLookup": after_lookup});
    reqwest::Client::new().post(base.join("/bench/v1/token/hold").unwrap()).json(&body).send().await.unwrap();
}

/// The token calls the bench saw: (path, Authorization).
async fn token_log(base: &Url) -> Vec<(String, Option<String>)> {
    let v: Vec<serde_json::Value> = reqwest::get(base.join("/bench/v1/token/log").unwrap()).await.unwrap().json().await.unwrap();
    v.iter().map(|e| (e["path"].as_str().unwrap().to_owned(), e["authorization"].as_str().map(str::to_owned))).collect()
}

fn count(log: &[(String, Option<String>)], path: &str) -> usize {
    log.iter().filter(|(p, _)| p == path).count()
}

const USER_NEW: &str = "/token/json/2/user/new";
const DEVICE_DELETE: &str = "/token/json/3/device/delete";

/// user/new runs as a transaction: a logout while it is pending goes through at once. Its 200,
/// landing after the logout, is dropped (UX-FIX in auth.rs on_user_token_reply; the app would
/// store the token again): no event, nothing stored. The next pairing fetches its own token.
#[tokio::test]
async fn a_user_new_reply_after_logout_is_dropped() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-late"));
    // The hold is long and the bound loose so a loaded box (the logout's own device/delete
    // round trip took over 1 s there) cannot fail the test; it only shows the logout did not
    // wait for the held reply.
    hold_user_new(&base, 5000, true).await;
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    assert!(matches!(s.next().await, Event::LoginFinished { result: LoginResult::Ok, .. }));
    s.req.send(Request::Logout).unwrap();
    let t0 = std::time::Instant::now();
    assert_eq!(s.next().await, Event::LoggedOut);
    assert!(t0.elapsed() < Duration::from_millis(4000), "the logout waited for user/new");
    // Past the hold, so the late reply has landed and been dropped.
    let rest = Duration::from_millis(6000).saturating_sub(t0.elapsed());
    assert!(tokio::time::timeout(rest, s.events.recv()).await.is_err(), "the late reply reached the UI");
    let p = store::load(&Cloud::Bench(base.clone())).unwrap();
    assert!(p.device_token.is_none() && p.user_token.is_none(), "the late token was stored");
    assert!(s.switches.lock().unwrap().is_empty(), "no engine start");
    let log = token_log(&base).await;
    assert_eq!((count(&log, USER_NEW), count(&log, DEVICE_DELETE)), (1, 1), "{log:?}");

    // Pair again: the new session sends its own user/new and starts the engine.
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    assert!(matches!(s.next().await, Event::LoginFinished { result: LoginResult::Ok, .. }));
    assert_eq!(s.next().await, Event::DeviceMissing(false));
    assert!(matches!(s.next().await, Event::UserToken(_)));
    assert_eq!(*s.switches.lock().unwrap(), vec![true]);
    assert_eq!(count(&token_log(&base).await, USER_NEW), 2);
}

/// A 401 on a user/new that lands after logout is dropped too: no second logout and no second
/// device/delete (the app would send one with an empty bearer, or after a new pairing log that
/// session out). A new pairing made while the old request is still held keeps its session.
#[tokio::test]
async fn a_late_401_after_logout_is_dropped() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-late-401"));
    // Held before the device lookup: the logout's device/delete lands first, so the bench
    // answers the held request with the unknown-token 401.
    hold_user_new(&base, 2000, false).await;
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    assert!(matches!(s.next().await, Event::LoginFinished { result: LoginResult::Ok, .. }));
    s.req.send(Request::Logout).unwrap();
    assert_eq!(s.next().await, Event::LoggedOut);
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    assert!(matches!(s.next().await, Event::LoginFinished { result: LoginResult::Ok, .. }));
    let second = store::load(&Cloud::Bench(base.clone())).unwrap().device_token.unwrap();
    assert_eq!(s.next().await, Event::DeviceMissing(false));
    assert!(matches!(s.next().await, Event::UserToken(_)));
    // The old 401 lands about now.
    assert!(tokio::time::timeout(Duration::from_millis(2500), s.events.recv()).await.is_err(), "the late 401 reached the UI");
    let log = token_log(&base).await;
    assert_eq!((count(&log, USER_NEW), count(&log, DEVICE_DELETE)), (2, 1), "{log:?}");
    assert_eq!(store::load(&Cloud::Bench(base.clone())).unwrap().device_token, Some(second));
}

/// A 401/403 that is not the cloud's own error (an HTML page from a proxy or captive portal)
/// is handled as a network error: retried, no logout, no device/delete (UX-FIX in auth.rs; the
/// app unpairs on any 401/403). The retry 2 s later gets the token.
#[tokio::test]
async fn a_403_not_from_the_cloud_is_retried_not_a_logout() {
    let base = bench().await;
    let mut s = start(&base, fresh("login-proxy"));
    let body = serde_json::json!({"path": USER_NEW, "delayMs": 0, "status": 403, "contentType": "text/html", "body": "<html><body>Access denied</body></html>"});
    reqwest::Client::new().post(base.join("/bench/v1/token/hold").unwrap()).json(&body).send().await.unwrap();
    s.req.send(Request::Login(otc(&base).await)).unwrap();
    assert!(matches!(s.next().await, Event::LoginFinished { result: LoginResult::Ok, .. }));
    assert_eq!(s.next().await, Event::DeviceMissing(false));
    assert!(matches!(s.next().await, Event::UserToken(_)));
    let log = token_log(&base).await;
    assert_eq!((count(&log, USER_NEW), count(&log, DEVICE_DELETE)), (2, 0), "{log:?}");
    assert!(store::load(&Cloud::Bench(base.clone())).unwrap().device_token.is_some());
}
