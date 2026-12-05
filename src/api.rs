//! Cloud calls: host resolution, the legacy token flow, the screenshare room broker and the
//! notifications socket.
//!
//! Spec: ../../cloud/docs/api/{hosts,auth,screenshare,notifications}.md. Production follows the
//! official app: gateway `<tectonic>.tectonic.remarkable.com` (or internal.cloud when the token
//! has no tectonic), token calls on the discovery `webapp` host. Bench mode sends everything to
//! one base URL and refuses any other host, so a bench token's tectonic claim can never route a
//! request to the real cloud.

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const PRODUCTION_FALLBACK: &str = "internal.cloud.remarkable.com";
pub const TECTONIC_CLAIM: &str = "https://auth.remarkable.com/tectonic";
/// What the official Windows app sends as deviceDesc (docs/auth.md).
pub const DEVICE_DESC: &str = "desktop-windows";

#[derive(Clone, Debug)]
pub enum Cloud {
    Production,
    /// Base URL of a test bench, e.g. http://127.0.0.1:8085.
    Bench(Url),
}

/// rmsync::ProtocolFlag (names at 0x141003268).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolFlag {
    None = 0,
    Limited = 1,
    Full = 2,
}

#[derive(Clone, Debug)]
pub struct UserToken {
    pub raw: String,
    /// `exp` as QJsonValue::toInt reads it: a whole int32, else 0 (refresh at once).
    pub exp: i64,
    pub tectonic: Option<String>,
}

impl UserToken {
    /// Decode the JWT payload the way parseTimeinfo (FUN_140089bd0) does: no signature check.
    /// It fails only when the token has fewer than three parts, the payload is not JSON
    /// ("Could not parse UserToken as Json object"), or `iat` or `exp` is an explicit null. A
    /// missing, string or fractional `exp` reads as 0 (toInt), which means refresh at once.
    pub fn parse(raw: &str) -> Result<Self> {
        let raw = raw.trim().to_owned();
        let parts: Vec<&str> = raw.split('.').collect();
        ensure!(parts.len() >= 3, "user token is not a JWT");
        let claims: Value = serde_json::from_slice(&B64.decode(parts[1].trim_end_matches('='))?)?;
        ensure!(!claims["iat"].is_null() || claims.get("iat").is_none(), "user token iat is null");
        ensure!(!claims["exp"].is_null() || claims.get("exp").is_none(), "user token exp is null");
        let exp = crate::content::json_int(&claims["exp"]);
        let tectonic = [TECTONIC_CLAIM, "tectonic"]
            .iter()
            .find_map(|k| claims[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned));
        Ok(Self { raw, exp, tectonic })
    }

    /// UserInfo's fields from `auth0-profile` (tablet/docs/cloud-auth.md, parseUserToken):
    /// (Name, Email).
    pub fn profile(&self) -> (String, String) {
        let claims = self.raw.split('.').nth(1).and_then(|p| B64.decode(p.trim_end_matches('=')).ok());
        let v: Value = claims.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let p = &v["auth0-profile"];
        let get = |k: &str| p[k].as_str().unwrap_or_default().to_owned();
        (get("Name"), get("Email"))
    }

    /// UserInfo.createdAt: `auth0-profile.CreatedAt` (ISO 8601, UTC), ms since the epoch
    /// (docs/traces/inactive.md section 2; the desktop source is inferred from the tablet's).
    pub fn created_at_ms(&self) -> Option<i64> {
        let claims = self.raw.split('.').nth(1).and_then(|p| B64.decode(p.trim_end_matches('=')).ok());
        let v: Value = claims.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        parse_iso_utc(v["auth0-profile"]["CreatedAt"].as_str()?)
    }

    /// FeatureToggles.clientEdit (FUN_14036f0f0): the `scopes` claim, split on spaces with
    /// empty parts skipped, holds `docedit` (case-sensitive). It gates the editing UI.
    pub fn client_edit(&self) -> bool {
        let claims = self.raw.split('.').nth(1).and_then(|p| B64.decode(p.trim_end_matches('=')).ok());
        let v: Value = claims.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        v["scopes"].as_str().unwrap_or_default().split(' ').any(|s| s == "docedit")
    }

    /// rmsync::ProtocolFlag from the `scopes` claim (FeatureToggles FUN_14036ee80): the first
    /// scope containing `sync`, split on `:` into exactly two parts, gives Full for `tortoise`
    /// and Limited for `fox`; anything else is None, and with None the app builds no sync
    /// helper, so it never syncs (docs/traces/sync-cloud.md row 2).
    pub fn protocol_flag(&self) -> ProtocolFlag {
        let claims = self.raw.split('.').nth(1).and_then(|p| B64.decode(p.trim_end_matches('=')).ok());
        let v: Value = claims.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let scopes = v["scopes"].as_str().unwrap_or_default();
        let Some(scope) = scopes.split(' ').filter(|s| !s.is_empty()).find(|s| s.contains("sync")) else { return ProtocolFlag::None };
        match scope.split(':').collect::<Vec<_>>().as_slice() {
            [_, "tortoise"] => ProtocolFlag::Full,
            [_, "fox"] => ProtocolFlag::Limited,
            [_, _] => ProtocolFlag::None,
            _ => {
                log::warn!("Failed parsing scoped value: sync ({scope})");
                ProtocolFlag::None
            }
        }
    }

    /// auth0-profile.UserID: the user id the sync tree is keyed by.
    pub fn user_id(&self) -> String {
        let claims = self.raw.split('.').nth(1).and_then(|p| B64.decode(p.trim_end_matches('=')).ok());
        let v: Value = claims.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        v["auth0-profile"]["UserID"].as_str().unwrap_or_default().to_owned()
    }

    /// The app refreshes 37.5 s before exp.
    pub fn needs_refresh(&self) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
        now >= self.exp as f64 - 37.5
    }
}

pub struct Room {
    pub id: String,
    /// libdatachannel ICE server URLs built from the reply's iceServers.
    pub ice_servers: Vec<String>,
}

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    pub cloud: Cloud,
    pub device_id: String,
    pub device_token: Option<String>,
    pub user: Option<UserToken>,
    webapp: Option<String>,
    /// The one user token auth.rs keeps fresh (AuthProvider's value). When set, user_token()
    /// reads it instead of fetching its own.
    shared: Option<tokio::sync::watch::Receiver<Option<UserToken>>>,
    /// Whether auth.rs holds a device token: with none, Authentication's getter (FUN_14007c390)
    /// is error 1, else error 0 while no user token is held (user_token parks on 0).
    logged_in: Option<tokio::sync::watch::Receiver<bool>>,
    /// Asks auth.rs for a new user token (AuthProvider::refreshAuthToken, FUN_140073ea0).
    refresh: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    /// The http::Manager every request goes through; clones and the sync Transport built from
    /// this Api share it.
    pub(crate) manager: std::sync::Arc<Manager>,
}

/// One request through `manager`, in onTransactionResponse's order (FUN_1402f3cb0): wait for
/// the host, send, read the body, then shouldRetry (sync::retry_delay). Redirect mode 0, so a
/// 3xx comes back to the caller, which treats it as http::Error 3 (redirect_refused). Err is a
/// failure before any status, which is never retried.
pub(crate) async fn exchange(http: &reqwest::Client, manager: &Manager, build: impl Fn() -> reqwest::RequestBuilder) -> reqwest::Result<crate::sync::Reply> {
    let mut retries = 0u32;
    loop {
        let req = build().build()?;
        let url = req.url().clone();
        if retries == 0 {
            manager.admit(&url).await;
        }
        let mut r = http.execute(req).await?;
        let status = r.status().as_u16();
        let headers = r.headers().clone();
        let mut body = Vec::new();
        let mut incomplete = false;
        loop {
            match r.chunk().await {
                Ok(Some(c)) => body.extend_from_slice(&c),
                Ok(None) => break,
                Err(e) => {
                    log::warn!("Error during response receipt: {e}");
                    incomplete = true;
                    break;
                }
            }
        }
        let reply = crate::sync::Reply { status, headers, body, incomplete };
        if let Some((delay, _)) = crate::sync::retry_delay_with(manager.retry_base(), retries, false, &reply, false) {
            retries += 1;
            log::info!("{}: re-scheduling because of the response status={status} in {} ms", url.path(), delay.as_millis());
            manager.retry_after(&url, delay).await;
            continue;
        }
        return Ok(reply);
    }
}

/// The app's http::Manager state that outlives a request: the per-host entries (Manager +0x140,
/// keyed by QUrl::host alone) and the retry delays. Device, room, handwriting, discovery and
/// sync requests all go through http::Client::send (FUN_14030f700) into a Manager. The app
/// builds two (docs/traces/sync-cloud.md row 13): XoApp's, shared by everything, and
/// screenshare::ClientFacade's for the room broker (engine.rs `share`).
pub struct Manager {
    holds: std::sync::Mutex<std::collections::HashMap<String, Hold>>,
    retry_base_ms: [u64; 4],
    /// The retry timer's unit: whole seconds in the app; tests shorten it with the table.
    tick: std::time::Duration,
    /// The token timer (+0xe0, FUN_140301540): single-shot, 30 s, started by the first requeue
    /// and not restarted while it runs, so every waiter shares one window.
    token_deadline: std::sync::Mutex<Option<tokio::time::Instant>>,
}

/// A host's entry: the time it is held until (+0x28) and the spacing for the next new request
/// (+0x30, ms).
struct Hold {
    until: std::time::Instant,
    spacing_ms: u64,
}

impl Default for Manager {
    fn default() -> Self {
        Self { holds: Default::default(), retry_base_ms: crate::sync::RETRY_BASE_MS, tick: std::time::Duration::from_secs(1), token_deadline: Default::default() }
    }
}

/// `d` rounded up to a whole number of `unit`s.
fn ceil_to(d: std::time::Duration, unit: std::time::Duration) -> std::time::Duration {
    let (n, u) = (d.as_nanos(), unit.as_nanos());
    unit * n.div_ceil(u) as u32
}

impl Manager {
    /// A Manager with another retry table and a 1 ms retry timer unit (tests keep retries fast).
    pub fn with_retry_base(ms: [u64; 4]) -> Self {
        Self { holds: Default::default(), retry_base_ms: ms, tick: std::time::Duration::from_millis(1), token_deadline: Default::default() }
    }

    pub(crate) fn retry_base(&self) -> &[u64; 4] {
        &self.retry_base_ms
    }

    /// addTransaction (FUN_1402f3330) for a new request. A held host's request is scheduled at
    /// the hold plus the spacing, which then shrinks to 0.75 of itself (0x14102b6f0); when
    /// that time is less than 1 ms away the entry is dropped and the request goes now.
    pub(crate) async fn admit(&self, url: &Url) {
        let wait = {
            let mut holds = self.holds.lock().unwrap();
            let host = url.host_str().unwrap_or_default();
            let Some(h) = holds.get_mut(host) else { return };
            let until = h.until + std::time::Duration::from_millis(h.spacing_ms);
            h.spacing_ms = (h.spacing_ms as f32 * 0.75) as u64;
            let left = until.saturating_duration_since(std::time::Instant::now());
            let ms = ceil_to(left, std::time::Duration::from_millis(1));
            if ms.is_zero() {
                holds.remove(host);
                return;
            }
            h.until = until;
            ms
        };
        tokio::time::sleep(wait).await;
    }

    /// The retry reschedule (FUN_1402f4640): the host's hold becomes the later of it and now,
    /// plus `delay`, and its spacing `delay`. The transaction's own timer (executeLater
    /// FUN_14031e330) then fires after the time to that hold, rounded up to whole seconds, and
    /// executes it directly (findAndExecuteTransaction FUN_1402f4870), not through admit.
    pub(crate) async fn retry_after(&self, url: &Url, delay: std::time::Duration) {
        let wait = {
            let mut holds = self.holds.lock().unwrap();
            let now = std::time::Instant::now();
            let h = holds.entry(url.host_str().unwrap_or_default().to_owned()).or_insert(Hold { until: now, spacing_ms: 0 });
            h.until = h.until.max(now) + delay;
            h.spacing_ms = delay.as_millis() as u64;
            ceil_to(h.until - now, self.tick)
        };
        tokio::time::sleep(wait).await;
    }
}

/// The Windows app's User-Agent, byte for byte (docs/screenshare-ui.md section 10). Steven's
/// choice: send exactly what the app sends.
pub const USER_AGENT: &str = "desktop/3.29.0.1804 (windows 11 build 26100)";

pub fn user_agent() -> String {
    USER_AGENT.to_owned()
}

/// A JSON body as the app's requests carry one (http::Request::setJsonBody, FUN_140304960):
/// `content-type: application/json` and QJsonDocument::toJson(Indented), the format every call
/// rmclient makes passes (device/new 0x14007daa5, the room broker 0x14011b7b7).
fn json_body(rb: reqwest::RequestBuilder, body: &Value) -> reqwest::RequestBuilder {
    rb.header(reqwest::header::CONTENT_TYPE, "application/json").body(crate::content::qt_json(body))
}

/// The token calls' Authorization value: `"Bearer {}"` (FUN_14007fc40, FUN_140080420) set with
/// QNetworkRequest::setRawHeader (FUN_1403433a0), whose QHttpHeaders trims the value (qtbase
/// 6.10.3 qhttpheaders.cpp normalizedValue), so an empty token goes out as `Bearer`.
fn bearer(token: &str) -> String {
    format!("Bearer {token}").trim().to_owned()
}

impl Api {
    pub fn new(cloud: Cloud, device_id: String, device_token: Option<String>) -> Result<Self> {
        // Qt's own redirect policy is off (setRedirectPolicy(0), FUN_140329200); http's
        // handleRedirect decides, and these requests keep the Request default, mode 0.
        let http = reqwest::Client::builder().user_agent(user_agent()).redirect(reqwest::redirect::Policy::none()).build()?;
        Ok(Self { http, cloud, device_id, device_token, user: None, webapp: None, shared: None, logged_in: None, refresh: None, manager: Default::default() })
    }

    /// The client every Api request goes through (the app's user agent).
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Use another Manager (tests pass one with short retry delays).
    pub fn with_manager(mut self, m: std::sync::Arc<Manager>) -> Self {
        self.manager = m;
        self
    }

    /// One request through this Api's Manager (the free function `exchange`).
    pub(crate) async fn exchange(&self, build: impl Fn() -> reqwest::RequestBuilder) -> reqwest::Result<crate::sync::Reply> {
        exchange(&self.http, &self.manager, build).await
    }

    /// In bench mode, refuse anything but the bench's own host and port.
    pub fn check(&self, url: &Url) -> Result<()> {
        if let Cloud::Bench(base) = &self.cloud {
            ensure!(
                url.host_str() == base.host_str() && url.port_or_known_default() == base.port_or_known_default(),
                "bench mode refused a request to {url}"
            );
        }
        Ok(())
    }

    /// Gateway for rooms, discovery and notifications.
    pub fn gateway(&self) -> Url {
        match &self.cloud {
            Cloud::Bench(base) => base.clone(),
            Cloud::Production => {
                let host = match self.user.as_ref().and_then(|u| u.tectonic.as_deref()) {
                    Some(t) => format!("{t}.tectonic.remarkable.com"),
                    None => PRODUCTION_FALLBACK.to_owned(),
                };
                Url::parse(&format!("https://{host}")).unwrap()
            }
        }
    }

    pub fn notifications_url(&self) -> Url {
        let mut u = self.gateway();
        let scheme = if u.scheme() == "http" { "ws" } else { "wss" };
        u.set_scheme(scheme).unwrap();
        u.set_path("/notifications/ws/json/1");
        u
    }

    /// The token host without a request: the bench's base, or the `webapp` host once
    /// discovery has answered.
    pub(crate) fn cached_token_base(&self) -> Option<Url> {
        match &self.cloud {
            Cloud::Bench(base) => Some(base.clone()),
            Cloud::Production => self.webapp.as_ref().and_then(|h| Url::parse(&format!("https://{h}")).ok()),
        }
    }

    /// The discovery `webapp` host this Api has cached.
    pub(crate) fn webapp(&self) -> Option<String> {
        self.webapp.clone()
    }

    /// Keep a `webapp` host a clone resolved.
    pub(crate) fn set_webapp(&mut self, host: Option<String>) {
        if host.is_some() {
            self.webapp = host;
        }
    }

    pub(crate) async fn token_base(&mut self) -> Result<Url> {
        if let Cloud::Bench(base) = &self.cloud {
            return Ok(base.clone());
        }
        if self.webapp.is_none() {
            let mut u = self.gateway();
            u.set_path("/discovery/v1/endpoints");
            self.check(&u)?;
            let r = self.exchange(|| self.http.get(u.clone())).await?;
            ensure!(!r.incomplete, "{}", http_error_text(5));
            ensure!(!redirect_refused(r.status), "{}", http_error_text(3));
            ensure!(r.ok(), "discovery failed: {}", r.status);
            let v: Value = serde_json::from_slice(&r.body)?;
            let host = v["webapp"].as_str().context("discovery reply has no webapp host")?;
            self.webapp = Some(host.to_owned());
        }
        Ok(Url::parse(&format!("https://{}", self.webapp.as_ref().unwrap()))?)
    }

    /// The sync checker's internet check (checkInternetConnection FUN_140152bc0): an
    /// unauthenticated GET of the gateway's `/discovery/v1/endpoints`. Ok when the reply has a
    /// status outside 400-599 (FUN_14030b3c0); otherwise the reply's http::Error, None for a
    /// 4xx or 5xx, which carries none.
    pub async fn internet_check(&self) -> std::result::Result<(), Option<u8>> {
        let mut u = self.gateway();
        u.set_path("/discovery/v1/endpoints");
        if let Err(e) = self.check(&u) {
            log::warn!("{e:#}");
            return Err(Some(10));
        }
        match self.exchange(|| self.http.get(u.clone())).await {
            Ok(r) if r.incomplete => Err(Some(5)),
            Ok(r) if redirect_refused(r.status) => Err(Some(3)),
            Ok(r) if (400..600).contains(&r.status) => Err(None),
            Ok(_) => Ok(()),
            Err(e) => Err(Some(net_error(&e.into()))),
        }
    }

    /// Pair with a one-time code from the account page, as the Windows app. Returns the device
    /// token.
    pub async fn pair(&mut self, code: &str) -> Result<String> {
        self.pair_as(code, DEVICE_DESC).await
    }

    /// Pair with a given deviceDesc (the simulated tablet uses "remarkable").
    pub async fn pair_as(&mut self, code: &str, desc: &str) -> Result<String> {
        match self.device_new(code, desc).await {
            Pairing::Token(t) => Ok(t),
            Pairing::Failed { result, message, .. } => bail!("pairing failed: {result:?} {message}"),
        }
    }

    /// Authentication::legacyLogin from host resolution to onDeviceTokenReceived
    /// (docs/app/dialogs.md 2.7): POST device/new and classify the outcome as the app does.
    /// On success the token is also kept in `self.device_token`.
    pub async fn device_new(&mut self, code: &str, desc: &str) -> Pairing {
        let base = match self.token_base().await {
            Ok(u) => u,
            Err(e) => {
                log::warn!("No hostname received for device token request: {e:#}");
                let (result, name) = match net_error(&e) {
                    7 => (LoginResult::SslHandshakeError, "SslHandshakeError"),
                    6 => (LoginResult::SslCertificateTimeError, "SslCertificateTimeError"),
                    _ => (LoginResult::NetworkError, "NetworkError"),
                };
                return Pairing::Failed { result, message: format!("Could not receive hostname: {name}"), detail: format!("Could not receive hostname: {e:#}") };
            }
        };
        let mut u = base;
        u.set_path("/token/json/2/device/new");
        if let Err(e) = self.check(&u) {
            return Pairing::Failed { result: LoginResult::Ok, message: format!("{e:#}"), detail: format!("{e:#}") };
        }
        let body = json!({"deviceID": self.device_id, "deviceDesc": desc, "code": code, "secret": ""});
        let (status, text, err) = match self.exchange(|| json_body(self.http.post(u.clone()), &body)).await {
            // A failure after the status line is http::Error 5, and setNetworkError drops the
            // status (FUN_14030afb0, reply.cpp; sync-cloud.md row 13).
            Ok(r) if r.incomplete => (None, String::new(), Some(5)),
            Ok(r) if redirect_refused(r.status) => (None, String::new(), Some(3)),
            Ok(r) => (Some(r.status), r.text(), None),
            Err(e) => (None, String::new(), Some(net_error(&e.into()))),
        };
        if let (Some(st), None) = (status, err)
            && (200..300).contains(&st)
            && !text.is_empty()
        {
            let token = text.clone();
            self.device_token = Some(token.clone());
            return Pairing::Token(token);
        }
        log::warn!("Failed to fetch device token: {status:?}, {err:?}, {text}");
        // The app's order (disassembly 0x14007d007..0x14007d225).
        let result = if status == Some(409) {
            LoginResult::DeviceAlreadyConnected
        } else if text.to_lowercase().contains("invalid one-time-code") || err == Some(4) {
            LoginResult::InvalidOneTimeCode
        } else if err == Some(7) {
            LoginResult::SslHandshakeError
        } else if err == Some(6) {
            LoginResult::SslCertificateTimeError
        } else if err == Some(8) {
            LoginResult::NetworkError
        } else {
            LoginResult::Ok
        };
        // loginErrorMessage was cleared before the request; only the last two rows set it.
        let message = if result != LoginResult::Ok {
            String::new()
        } else if text.is_empty() || status.is_none_or(|s| s < 200) {
            http_error_text(err.unwrap_or(10)).to_owned()
        } else {
            simplified(&text)
        };
        let detail = match status {
            Some(s) if !simplified(&text).is_empty() => format!("HTTP {s}: {}", simplified(&text)),
            Some(s) if err.is_none() => format!("HTTP {s}"),
            _ => http_error_text(err.unwrap_or(10)).to_owned(),
        };
        Pairing::Failed { result, message, detail }
    }

    /// POST user/new with the device token as Bearer and no body (dialogs.md 2.9). Returns the
    /// HTTP status, the body and whether the reply carries `rm-migrate-auth-v2`; Err on a
    /// transport or discovery failure.
    pub async fn user_new(&mut self) -> Result<(u16, String, bool)> {
        let dt = self.device_token.clone().context("need device token to create user token")?;
        let base = self.token_base().await?;
        log::info!("POSTing user/new request");
        let r = self.post_user_new(base, &dt).await?;
        Ok((r.status, r.body, r.migrate))
    }

    /// The user/new request itself, on a resolved token host (onUserTokenHostNameReceived
    /// FUN_14007eb10 onwards): the bearer is the device token as the caller read it then.
    pub(crate) async fn post_user_new(&self, base: Url, device_token: &str) -> Result<UserNewReply> {
        let mut u = base;
        u.set_path("/token/json/2/user/new");
        self.check(&u)?;
        let auth = bearer(device_token);
        let r = self.exchange(|| self.http.post(u.clone()).header(reqwest::header::AUTHORIZATION, &auth)).await?;
        ensure!(!r.incomplete, "{}", http_error_text(5));
        ensure!(!redirect_refused(r.status), "{}", http_error_text(3));
        let migrate = r.headers.contains_key("rm-migrate-auth-v2");
        let content_type = r.headers.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        Ok(UserNewReply { status: r.status, body: r.text(), migrate, content_type })
    }

    /// Authentication::logout's server half (dialogs.md 2.12): POST device/delete with the old
    /// device token as Bearer and no body. The result changes nothing. The token may be empty:
    /// the logout a 401/403 on a user/new reply runs after an earlier logout copies an empty
    /// device token and sends it all the same (FUN_14007cde0, FUN_14007e1d0).
    pub async fn device_delete(&mut self, device_token: &str) -> Result<()> {
        let mut u = self.token_base().await.context("Unable to receive hostname and log out")?;
        u.set_path("/token/json/3/device/delete");
        self.check(&u)?;
        let auth = bearer(device_token);
        let r = self.exchange(|| self.http.post(u.clone()).header(reqwest::header::AUTHORIZATION, &auth)).await?;
        ensure!(!r.incomplete, "{}", http_error_text(5));
        ensure!(r.ok(), "Failed to logout: {}:{}", r.status, r.text());
        Ok(())
    }

    /// Install a user token fetched elsewhere (the login flow hands it to the engine's copy).
    pub fn set_user_token(&mut self, t: Option<UserToken>) {
        self.user = t;
    }

    /// Fetch a user token with the device token.
    pub async fn refresh_user_token(&mut self) -> Result<&UserToken> {
        let dt = self.device_token.clone().context("not paired: no device token")?;
        let mut u = self.token_base().await?;
        u.set_path("/token/json/2/user/new");
        self.check(&u)?;
        let r = self.exchange(|| self.http.post(u.clone()).bearer_auth(&dt)).await?;
        ensure!(!r.incomplete, "{}", http_error_text(5));
        let (status, text) = (r.status, r.text());
        // The CLI only reports a 401/403; the app's logout on it is in auth.rs.
        ensure!(!matches!(status, 401 | 403), "device token rejected ({status}); pair again");
        ensure!(r.ok(), "user token request failed: {status} {text}");
        self.user = Some(UserToken::parse(&text)?);
        Ok(self.user.as_ref().unwrap())
    }

    /// Read the user token from auth's channel from now on, and ask auth for a new one.
    pub fn with_shared_token(mut self, rx: tokio::sync::watch::Receiver<Option<UserToken>>, refresh: tokio::sync::mpsc::UnboundedSender<()>) -> Self {
        self.shared = Some(rx);
        self.refresh = Some(refresh);
        self
    }

    /// A receiver that wakes on each new user token from auth (authTokenChanged).
    pub fn token_changes(&self) -> Option<tokio::sync::watch::Receiver<Option<UserToken>>> {
        self.shared.clone()
    }

    /// AuthProvider::refreshAuthToken: queue Authentication::refreshAuthToken on auth's task.
    /// False when this Api has no auth task behind it (the command line).
    pub fn request_refresh(&self) -> bool {
        self.refresh.as_ref().is_some_and(|r| r.send(()).is_ok())
    }

    /// A token newer than the current one: with an auth task, requestTokenRefresh
    /// (FUN_1402f53c0) and wait for authTokenChanged, as a requeued transaction waits in state
    /// 1, until the Manager's token timer runs out (+0xe0, one 30 s window shared by every
    /// waiter); its tail FUN_140301540 fails them with http::Error 4, as does a token being
    /// cleared. Without an auth task, fetch it directly. Used by every 401 requeue (sync.rs
    /// exchange, hwc/job.rs send, room_call). APPROX: the app's sweep also fails authenticated
    /// requests in flight or in a retry delay; here only the waiters fail.
    pub async fn new_user_token(&mut self) -> Result<String> {
        if let Some(mut rx) = self.shared.clone() {
            // Marked seen before asking, so a token that arrives at once still wakes changed().
            rx.borrow_and_update();
            if !self.request_refresh() {
                self.refresh_user_token().await?;
                return Ok(self.user.as_ref().unwrap().raw.clone());
            }
            // Whether an arriving token stops the timer was not traced; a run-out window is
            // started afresh by the next requeue.
            let deadline = {
                let mut d = self.manager.token_deadline.lock().unwrap();
                let now = tokio::time::Instant::now();
                match *d {
                    Some(t) if t > now => t,
                    _ => *d.insert(now + std::time::Duration::from_secs(30)),
                }
            };
            let got = tokio::time::timeout_at(deadline, rx.changed()).await;
            let t = rx.borrow().clone();
            match (got, t) {
                (Ok(Ok(())), Some(t)) => {
                    self.user = Some(t.clone());
                    return Ok(t.raw);
                }
                _ => anyhow::bail!("{}", http_error_text(4)),
            }
        }
        self.refresh_user_token().await?;
        Ok(self.user.as_ref().unwrap().raw.clone())
    }

    /// The shared token as held, without parking: the notifications socket is not a Manager
    /// request and does not connect without one (checkIfShouldConnect FUN_1402ea3e0).
    fn held_token(&mut self) -> Result<String> {
        let rx = self.shared.as_ref().context("no shared token")?;
        let t = rx.borrow().clone().context("no user token (logged out or not fetched yet)")?;
        self.user = Some(t.clone());
        Ok(t.raw)
    }

    /// Mark whether auth.rs holds a device token (see `logged_in`).
    pub fn with_login_state(mut self, rx: tokio::sync::watch::Receiver<bool>) -> Self {
        self.logged_in = Some(rx);
        self
    }

    /// The bearer for a request through the Manager. With auth's shared token and none held,
    /// executeTransaction (FUN_1402f36b0) asks Authentication's getter (FUN_14007c390): error 0
    /// ("User token is empty", a device token is held) parks the request in state 1
    /// (FUN_14031f980) and calls requestTokenRefresh (FUN_1402f53c0, which starts the 30 s
    /// token timer), so it waits as a 401 requeue does; error 1 ("No device token, impossible
    /// to fetch user token") fails it at once.
    pub async fn user_token(&mut self) -> Result<String> {
        if let Some(rx) = &self.shared {
            let t = rx.borrow().clone();
            if let Some(t) = t {
                self.user = Some(t.clone());
                return Ok(t.raw);
            }
            if self.logged_in.as_ref().is_some_and(|l| *l.borrow()) {
                log::info!("Token has expired (User token is empty). Attempting refresh");
                return self.new_user_token().await;
            }
            log::info!("Token is unavailable (No device token, impossible to fetch user token). Failing transaction");
            anyhow::bail!("no user token (logged out or not fetched yet)");
        }
        if self.user.as_ref().is_none_or(UserToken::needs_refresh) {
            self.refresh_user_token().await?;
        }
        Ok(self.user.as_ref().unwrap().raw.clone())
    }

    /// RoomBroker's requests (FUN_14011b690) are built with auth mode 1 (the fifth argument of
    /// FUN_14030f670 at 0x14011b76c, Request +0x14), so a 401 is requeued with a new token
    /// (checkAuthentication FUN_14031f620) up to 4 times, then fails as http::Error 4.
    async fn room_call(&mut self, method: reqwest::Method, path: &str, body: Value) -> Result<Value> {
        let mut tok = self.user_token().await?;
        let mut u = self.gateway();
        u.set_path(&format!("/screenshare/v1{path}"));
        self.check(&u)?;
        let mut requeued = 0;
        let r = loop {
            let r = self.exchange(|| json_body(self.http.request(method.clone(), u.clone()).bearer_auth(&tok), &body)).await?;
            if r.status != 401 || r.incomplete {
                break r;
            }
            ensure!(requeued < 4, "{path}: {}", http_error_text(4));
            log::info!("{path}: Detected expired token. Requeue transaction and signalling for a new token");
            requeued += 1;
            tok = self.new_user_token().await?;
        };
        ensure!(!r.incomplete, "{path}: {}", http_error_text(5));
        let (status, text) = (r.status, r.text());
        if status == 404 {
            return Err(anyhow!(NotFound(text)));
        }
        ensure!(r.ok(), "{path}: {status} {text}");
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({})))
    }

    pub async fn join_active(&mut self) -> Result<Room> {
        let v = self.room_call(reqwest::Method::POST, "/rooms/join-active", json!({})).await?;
        let id = v["roomId"].as_str().filter(|s| !s.is_empty()).context("reply has no roomId")?.to_owned();
        let ice_servers = v["iceServers"].as_array().map(|a| a.iter().filter_map(ice_server_url).collect()).unwrap_or_default();
        Ok(Room { id, ice_servers })
    }

    pub async fn broadcast(&mut self, room: &str, payload: Value) -> Result<()> {
        self.room_call(reqwest::Method::POST, &format!("/rooms/{room}/messages/broadcast"), json!({"payload": payload})).await?;
        Ok(())
    }

    pub async fn direct(&mut self, room: &str, target: &str, payload: Value) -> Result<()> {
        let body = json!({"payload": payload, "targetClientId": target});
        self.room_call(reqwest::Method::POST, &format!("/rooms/{room}/messages/direct"), body).await?;
        Ok(())
    }

    /// Bench-only helper for tests: create a room as its owner (what the tablet does).
    pub async fn create_room(&mut self) -> Result<Room> {
        let v = self.room_call(reqwest::Method::POST, "/rooms", json!({})).await?;
        let id = v["roomId"].as_str().filter(|s| !s.is_empty()).context("reply has no roomId")?.to_owned();
        let ice_servers = v["iceServers"].as_array().map(|a| a.iter().filter_map(ice_server_url).collect()).unwrap_or_default();
        Ok(Room { id, ice_servers })
    }

    pub async fn keepalive(&mut self, room: &str) -> Result<()> {
        self.room_call(reqwest::Method::POST, &format!("/rooms/{room}/keepalive"), json!({})).await?;
        Ok(())
    }

    pub async fn delete_room(&mut self, room: &str) -> Result<()> {
        self.room_call(reqwest::Method::DELETE, &format!("/rooms/{room}"), json!({})).await?;
        Ok(())
    }

    /// Open the notifications socket with the same headers as the app.
    pub async fn connect_notifications(
        &mut self,
    ) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>> {
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};
        let tok = if self.shared.is_some() { self.held_token()? } else { self.user_token().await? };
        let u = self.notifications_url();
        self.check(&u)?;
        let mut req = u.as_str().into_client_request()?;
        req.headers_mut().insert("Authorization", HeaderValue::from_str(&format!("Bearer {tok}"))?);
        req.headers_mut().insert("User-Agent", HeaderValue::from_str(&user_agent())?);
        // TCP first, then TLS and the upgrade, as connect_async does, so that a failed TCP
        // connect can be told apart: Qt reports it state-first, which changes the app's retry
        // delay (engine.rs notifications).
        let host = u.host_str().unwrap_or_default().to_string();
        let port = u.port_or_known_default().unwrap_or(443);
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(TcpConnectFailed)?;
        let (ws, _) = tokio_tungstenite::client_async_tls(req, tcp).await?;
        Ok(ws)
    }
}

/// The notifications socket's TCP connect (name lookup included) failed.
#[derive(Debug)]
pub struct TcpConnectFailed(pub std::io::Error);

impl std::fmt::Display for TcpConnectFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for TcpConnectFailed {}

/// A user/new reply: status, body, whether it carries `rm-migrate-auth-v2`, and its
/// content-type (for cloud_error).
#[derive(Debug, Clone)]
pub struct UserNewReply {
    pub status: u16,
    pub body: String,
    pub migrate: bool,
    pub content_type: String,
}

/// Whether an error reply is the reMarkable cloud's own, by its body: the legacy token host
/// answers a bad device token with 401 text/plain `invalid Authorization header` (live probe of
/// webapp-prod.cloud.remarkable.engineering, 2026-12-04, junk and JWT-shaped bearers alike);
/// its other services answer JSON whose `type` is under `https://errors.cloud.remarkable.com/`
/// (application/problem+json, ../cloud/docs/rmfakecloud-fork.md) or v3's `{"message": ...}`.
/// An HTML page, an empty body or any other text is not (a proxy, a captive portal, a CDN
/// rule). The app does not ask (FUN_14007e700 logs out on any 401/403); see auth.rs.
pub fn cloud_error(content_type: &str, body: &str) -> bool {
    let ct = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let body = body.trim();
    if ct == "text/plain" {
        return body == "invalid Authorization header";
    }
    if ct == "application/json" || ct == "application/problem+json" {
        let Ok(v) = serde_json::from_str::<Value>(body) else { return false };
        return v["type"].as_str().is_some_and(|t| t.starts_with("https://errors.cloud.remarkable.com/")) || v["message"].is_string();
    }
    false
}

/// Authentication's LoginResult enum (dialogs.md 2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginResult {
    Ok = 0,
    DeviceAlreadyConnected = 1,
    InvalidOneTimeCode = 2,
    SslCertificateTimeError = 3,
    SslHandshakeError = 4,
    GenericError = 5,
    NetworkError = 6,
}

/// The outcome of device/new: a device token, or loginResult and loginErrorMessage as the app
/// leaves them, plus `detail`, the failure as the request saw it (status and body, or the
/// transport error), which the wizard shows where the app would show nothing (ui/login.rs).
#[derive(Debug, Clone, PartialEq)]
pub enum Pairing {
    Token(String),
    Failed { result: LoginResult, message: String, detail: String },
}

/// handleRedirect (FUN_14031ef20) for a request in the Request constructor's redirect mode 0
/// (FUN_1403041f0 zeroes +0x4c): any 3xx but 304 fails the reply with http::Error 3 and no
/// status. Only the sync blob, root hash and schema jobs set mode 2 (FUN_1403051a0), which
/// follows 302 and 303 (sync.rs). Observed in the disassembly; the decompile drops the mode 0
/// branch.
pub fn redirect_refused(status: u16) -> bool {
    (300..400).contains(&status) && status != 304
}

/// http::Error text (FUN_140309410).
pub fn http_error_text(code: u8) -> &'static str {
    match code {
        0 => "Operation cancelled (abort)",
        1 => "Partial download error",
        2 => "Host not found error",
        3 => "Redirection error",
        4 => "Token failure",
        5 => "Error during response receipt",
        6 => "SSL certificate time error",
        7 => "SSL handshake failed",
        8 => "Connecting timeout",
        9 => "Send failed",
        10 => "Unspecified network error",
        _ => "Unknown error!",
    }
}

/// The http::Error a transport failure corresponds to, by the Qt backend's map
/// (calculateReplyStatus FUN_140333fc0, docs/traces/sync-cloud.md row 13): host not found 2,
/// TLS with an expired or not-yet-valid certificate 6, other TLS 7, anything else 10.
/// reqwest's errors are matched to those classes by their text. A timeout is 10 too: the app's
/// timeouts are Qt's transfer timeout (QNetworkRequest::setTransferTimeout, _global.c:559030),
/// whose abort is a Qt error the map sends to 10 (row 13).
pub fn net_error(e: &anyhow::Error) -> u8 {
    let chain = format!("{e:#}").to_lowercase();
    if chain.contains("certificate") && (chain.contains("expired") || chain.contains("not valid yet") || chain.contains("notvalidyet")) {
        6
    } else if chain.contains("certificate") || chain.contains("tls") || chain.contains("handshake") {
        7
    } else if chain.contains("dns") || chain.contains("lookup") {
        2
    } else {
        10
    }
}

/// QString::simplified: trim, and collapse each run of whitespace to one space.
pub fn simplified(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug)]
pub struct NotFound(pub String);
impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not found: {}", self.0)
    }
}
impl std::error::Error for NotFound {}

/// `{"url": "turn:host:port", "username": u, "credential": c}` to libdatachannel's
/// `turn:u:c@host:port`. Entries without a url are skipped.
pub fn ice_server_url(v: &Value) -> Option<String> {
    let url = v["url"].as_str().filter(|s| !s.is_empty())?;
    let user = v["username"].as_str().unwrap_or_default();
    let cred = v["credential"].as_str().unwrap_or_default();
    if user.is_empty() {
        return Some(url.to_owned());
    }
    let (scheme, rest) = url.split_once(':')?;
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20");
    Some(format!("{scheme}:{}:{}@{rest}", enc(user), enc(cred)))
}

/// A parsed notification (notifications.md).
#[derive(Debug, Clone)]
pub struct Notification {
    pub event: String,
    pub room_id: Option<String>,
    pub source: Option<String>,
    pub data: Value,
}

impl Notification {
    pub fn parse(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let a = &v["message"]["attributes"];
        let event = a["event"].as_str()?.to_owned();
        // Qt's decoder is lenient: tolerate padding and stray characters.
        let data = v["message"]["data"]
            .as_str()
            .map(|d| d.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect::<String>())
            .and_then(|d| B64.decode(d).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        Some(Self {
            event,
            room_id: a["roomId"].as_str().map(str::to_owned),
            source: a["sourceDeviceID"].as_str().map(str::to_owned),
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Manager's token timer is one 30 s window: a requeue at 0 s and one at 20 s both fail
    /// with http::Error 4 at 30 s, and a cleared token fails a waiter at once.
    #[tokio::test(start_paused = true)]
    async fn requeues_share_one_token_window() {
        let (tx, rx) = tokio::sync::watch::channel(None);
        let (rtx, mut rrx) = tokio::sync::mpsc::unbounded_channel();
        let a = Api::new(Cloud::Bench(Url::parse("http://127.0.0.1:9").unwrap()), "d".into(), None).unwrap().with_shared_token(rx, rtx);
        let t0 = tokio::time::Instant::now();
        let mut a1 = a.clone();
        let first = tokio::spawn(async move { (a1.new_user_token().await, tokio::time::Instant::now()) });
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        let mut a2 = a.clone();
        let second = tokio::spawn(async move { (a2.new_user_token().await, tokio::time::Instant::now()) });
        for j in [first, second] {
            let (r, at) = j.await.unwrap();
            assert_eq!(r.unwrap_err().to_string(), http_error_text(4));
            assert_eq!(at - t0, std::time::Duration::from_secs(30));
        }
        assert_eq!((rrx.try_recv(), rrx.try_recv()), (Ok(()), Ok(())));
        // A clear (logout) while waiting fails at once.
        let mut a3 = a.clone();
        let third = tokio::spawn(async move { (a3.new_user_token().await, tokio::time::Instant::now()) });
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let t1 = tokio::time::Instant::now();
        tx.send_modify(|t| *t = None);
        let (r, at) = third.await.unwrap();
        assert!(r.is_err() && at == t1);
    }

    /// With no user token held, a request parks and asks for one while a device token is held
    /// (getter error 0), and fails at once without one (error 1), asking nothing.
    #[tokio::test(start_paused = true)]
    async fn a_request_without_a_user_token_parks_only_while_logged_in() {
        let (tx, rx) = tokio::sync::watch::channel(None);
        let (ltx, lrx) = tokio::sync::watch::channel(false);
        let (rtx, mut rrx) = tokio::sync::mpsc::unbounded_channel();
        let a = Api::new(Cloud::Bench(Url::parse("http://127.0.0.1:9").unwrap()), "d".into(), None).unwrap().with_shared_token(rx, rtx).with_login_state(lrx);
        assert!(a.clone().user_token().await.is_err());
        assert!(rrx.try_recv().is_err(), "no refresh asked without a device token");
        ltx.send(true).unwrap();
        let mut a1 = a.clone();
        let parked = tokio::spawn(async move { a1.user_token().await });
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        assert_eq!(rrx.try_recv(), Ok(()), "requestTokenRefresh");
        assert!(!parked.is_finished());
        let t = UserToken::parse(&jwt(json!({"exp": 100}))).unwrap();
        tx.send(Some(t.clone())).unwrap();
        assert_eq!(parked.await.unwrap().unwrap(), t.raw);
        // The notifications socket does not park: no token, no connect.
        tx.send(None).unwrap();
        assert!(a.clone().held_token().is_err());
    }

    /// The cloud's own error bodies, against what a proxy or portal sends.
    #[test]
    fn cloud_errors_are_told_from_proxies() {
        assert!(cloud_error("text/plain; charset=utf-8", "invalid Authorization header\n"));
        assert!(cloud_error("application/problem+json", r#"{"status":401,"title":"Missing authentication token","type":"https://errors.cloud.remarkable.com/auth/missing-token"}"#));
        assert!(cloud_error("application/json", r#"{"message":"missing authentication token"}"#));
        assert!(!cloud_error("text/html", "<html><body>Access denied</body></html>"));
        assert!(!cloud_error("text/plain", "Forbidden"));
        assert!(!cloud_error("", ""));
        assert!(!cloud_error("application/json", r#"{"type":"https://example.com/x"}"#));
    }

    /// The token calls' bearer goes through QHttpHeaders, which trims: an empty device token
    /// is sent as `Authorization: Bearer`.
    #[tokio::test]
    async fn an_empty_device_token_is_sent_as_a_bare_bearer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = c.read(&mut buf).await.unwrap();
            c.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await.unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let mut a = Api::new(Cloud::Bench(base), "d".into(), None).unwrap();
        a.device_delete("").await.unwrap();
        let head = server.await.unwrap();
        assert!(head.starts_with("POST /token/json/3/device/delete "), "{head}");
        assert!(head.contains("\r\nauthorization: Bearer\r\n"), "{head}");
        assert_eq!(bearer("tok"), "Bearer tok");
    }

    /// The sync checker's internet check: any status outside 400-599 passes; a 4xx or 5xx
    /// fails with no http::Error; no server is a transport error (10). (A 5xx is retried by the
    /// Manager first, sync-cloud.md row 13, so it is left out here.)
    #[tokio::test]
    async fn internet_check_reads_the_status_class() {
        async fn serve(status: &'static str) -> Url {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
            tokio::spawn(async move {
                let (mut c, _) = l.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = c.read(&mut buf).await.unwrap();
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                assert!(head.starts_with("GET /discovery/v1/endpoints "), "{head}");
                assert!(!head.to_lowercase().contains("authorization"), "unauthenticated: {head}");
                c.write_all(format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}").as_bytes()).await.unwrap();
            });
            url
        }
        for (status, want) in [("200 OK", Ok(())), ("304 Not Modified", Ok(())), ("404 Not Found", Err(None))] {
            let a = Api::new(Cloud::Bench(serve(status).await), "d".into(), None).unwrap();
            assert_eq!(a.internet_check().await, want, "{status}");
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
        drop(l);
        let a = Api::new(Cloud::Bench(dead), "d".into(), None).unwrap();
        assert_eq!(a.internet_check().await, Err(Some(10)));
    }

    /// FUN_140309410's switch, case by case.
    #[test]
    fn http_error_texts_match_the_app() {
        let app = [
            "Operation cancelled (abort)",
            "Partial download error",
            "Host not found error",
            "Redirection error",
            "Token failure",
            "Error during response receipt",
            "SSL certificate time error",
            "SSL handshake failed",
            "Connecting timeout",
            "Send failed",
            "Unspecified network error",
        ];
        for (i, t) in app.iter().enumerate() {
            assert_eq!(http_error_text(i as u8), *t);
        }
        assert_eq!(http_error_text(11), "Unknown error!");
    }

    fn jwt(claims: Value) -> String {
        format!("{}.{}.sig", B64.encode("{}"), B64.encode(claims.to_string()))
    }

    #[test]
    fn token_claims() {
        let t = UserToken::parse(&jwt(json!({"exp": 100, TECTONIC_CLAIM: "eu"}))).unwrap();
        assert_eq!((t.exp, t.tectonic.as_deref()), (100, Some("eu")));
        let t = UserToken::parse(&jwt(json!({"exp": 100, "tectonic": "us"}))).unwrap();
        assert_eq!(t.tectonic.as_deref(), Some("us"));
        // toInt: a string, a fraction or no exp at all reads as 0; only null fails.
        assert_eq!(UserToken::parse(&jwt(json!({"exp": "100"}))).unwrap().exp, 0);
        assert_eq!(UserToken::parse(&jwt(json!({"exp": 1.5}))).unwrap().exp, 0);
        assert_eq!(UserToken::parse(&jwt(json!({}))).unwrap().exp, 0);
        assert!(UserToken::parse(&jwt(json!({"exp": null}))).is_err());
        assert!(UserToken::parse(&jwt(json!({"exp": 100, "iat": null}))).is_err());
        assert!(UserToken::parse("opaque").is_err());
        assert!(UserToken::parse("a.!!notbase64json.c").is_err());
        let edit = |scopes: &str| UserToken::parse(&jwt(json!({"exp": 1, "scopes": scopes}))).unwrap().client_edit();
        assert!(edit("sync:fox docedit  hws"));
        assert!(!edit("DocEdit sync:fox"));
        assert!(!UserToken::parse(&jwt(json!({"exp": 1}))).unwrap().client_edit());
        let flag = |scopes: &str| UserToken::parse(&jwt(json!({"exp": 1, "scopes": scopes}))).unwrap().protocol_flag();
        assert_eq!(flag("docedit sync:tortoise"), ProtocolFlag::Full);
        assert_eq!(flag("sync:fox hws"), ProtocolFlag::Limited);
        assert_eq!(flag("sync:default sync:fox"), ProtocolFlag::None, "the first sync scope decides");
        assert_eq!(flag(""), ProtocolFlag::None);
        assert_eq!(flag("sync:fox:x"), ProtocolFlag::None);
    }

    #[test]
    fn production_hosts_follow_tectonic() {
        let mut a = Api::new(Cloud::Production, "d".into(), None).unwrap();
        assert_eq!(a.gateway().as_str(), "https://internal.cloud.remarkable.com/");
        a.user = Some(UserToken { raw: String::new(), exp: 0, tectonic: Some("eu".into()) });
        assert_eq!(a.gateway().as_str(), "https://eu.tectonic.remarkable.com/");
        assert_eq!(a.notifications_url().as_str(), "wss://eu.tectonic.remarkable.com/notifications/ws/json/1");
    }

    #[test]
    fn bench_ignores_tectonic_and_refuses_other_hosts() {
        let base = Url::parse("http://127.0.0.1:8085").unwrap();
        let mut a = Api::new(Cloud::Bench(base), "d".into(), None).unwrap();
        a.user = Some(UserToken { raw: String::new(), exp: 0, tectonic: Some("bench".into()) });
        assert_eq!(a.gateway().as_str(), "http://127.0.0.1:8085/");
        assert_eq!(a.notifications_url().as_str(), "ws://127.0.0.1:8085/notifications/ws/json/1");
        assert!(a.check(&a.notifications_url()).is_ok());
        assert!(a.check(&Url::parse("https://bench.tectonic.remarkable.com/x").unwrap()).is_err());
        assert!(a.check(&Url::parse("http://127.0.0.1:9999/x").unwrap()).is_err());
    }

    /// device/new goes out as the app sends it: Qt's indented JSON, keys sorted, with
    /// content-type application/json (bytes from PyQt6's QJsonDocument::toJson(Indented)).
    #[tokio::test]
    async fn a_timed_out_request_is_an_unspecified_network_error() {
        // Qt's transfer timeout aborts with a Qt error the app's map gives 10, not 8.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        let e = reqwest::Client::new().get(url).timeout(std::time::Duration::from_millis(100)).send().await.unwrap_err();
        assert!(e.is_timeout());
        assert_eq!(net_error(&e.into()), 10);
        drop(l);
    }

    /// A request in the default redirect mode does not follow a 302: the reply is http::Error 3
    /// with no status, so pairing shows "Redirection error" (FUN_14031ef20).
    #[tokio::test]
    async fn device_new_does_not_follow_a_redirect() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let base = Url::parse(&format!("http://{addr}")).unwrap();
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = c.read(&mut buf).unwrap();
            let reply = format!("HTTP/1.1 302 Found\r\nlocation: http://{addr}/again\r\ncontent-length: 0\r\n\r\n");
            c.write_all(reply.as_bytes()).unwrap();
            l.set_nonblocking(true).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            l.accept().is_ok()
        });
        let mut a = Api::new(Cloud::Bench(base), "d".into(), None).unwrap();
        let out = a.device_new("abcdefgh", "desktop-windows").await;
        assert!(matches!(&out, Pairing::Failed { result: LoginResult::Ok, message, .. } if message == "Redirection error"), "{out:?}");
        assert!(!server.join().unwrap(), "the client followed the redirect");
    }

    /// The retry timer runs in whole seconds: 500 ms waits 1 s, 3000 ms plus jitter 4 s.
    #[test]
    fn retry_waits_round_up_to_seconds() {
        let s = std::time::Duration::from_secs(1);
        assert_eq!(ceil_to(std::time::Duration::from_millis(500), s), s);
        assert_eq!(ceil_to(std::time::Duration::from_millis(3001), s), 4 * s);
        assert_eq!(ceil_to(std::time::Duration::from_secs(2), s), 2 * s);
    }

    /// device/new goes through the Manager: four 503s are retried, the fifth send succeeds;
    /// a 503 that keeps coming gives up after 5 sends with the 503.
    #[tokio::test]
    async fn api_requests_retry_like_the_manager() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let base = Url::parse(&format!("http://{addr}")).unwrap();
        let server = std::thread::spawn(move || {
            for k in 0..10 {
                let (mut c, _) = l.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = c.read(&mut buf).unwrap();
                let reply = if k == 4 { "HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\ntoken" } else { "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n" };
                c.write_all(reply.as_bytes()).unwrap();
            }
            // No 11th send.
            l.set_nonblocking(true).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            l.accept().is_err()
        });
        let fast = std::sync::Arc::new(Manager::with_retry_base([1, 1, 1, 1]));
        let mut a = Api::new(Cloud::Bench(base), "d".into(), None).unwrap().with_manager(fast);
        assert!(matches!(a.device_new("abcdefgh", "desktop-windows").await, Pairing::Token(t) if t == "token"));
        let out = a.device_new("abcdefgh", "desktop-windows").await;
        assert!(matches!(&out, Pairing::Failed { result: LoginResult::Ok, .. }), "{out:?}");
        assert!(server.join().unwrap(), "a sixth send after four retries");
    }

    #[tokio::test]
    async fn device_new_body_is_qt_indented_json() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = c.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).to_lowercase();
                if let Some(h) = text.find("\r\n\r\n") {
                    let len: usize = text[..h]
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .map_or(0, |v| v.trim().parse().unwrap());
                    if req.len() >= h + 4 + len {
                        break;
                    }
                }
            }
            c.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\ntok").unwrap();
            String::from_utf8(req).unwrap()
        });
        let mut a = Api::new(Cloud::Bench(base), "d".into(), None).unwrap();
        assert!(matches!(a.device_new("abcdefgh", "desktop-windows").await, Pairing::Token(t) if t == "tok"));
        let req = server.join().unwrap();
        let (head, body) = req.split_once("\r\n\r\n").unwrap();
        assert!(head.to_lowercase().contains("\r\ncontent-type: application/json"), "{head}");
        assert_eq!(
            body,
            "{\n    \"code\": \"abcdefgh\",\n    \"deviceDesc\": \"desktop-windows\",\n    \"deviceID\": \"d\",\n    \"secret\": \"\"\n}\n"
        );
    }

    #[test]
    fn ice_urls() {
        assert_eq!(ice_server_url(&json!({"url": "stun:s.example:3478"})).unwrap(), "stun:s.example:3478");
        assert_eq!(
            ice_server_url(&json!({"url": "turn:t.example:3478", "username": "u:1", "credential": "p@w"})).unwrap(),
            "turn:u%3A1:p%40w@t.example:3478"
        );
        assert!(ice_server_url(&json!({})).is_none());
    }

    #[test]
    fn notification_parse() {
        let data = B64.encode(r#"{"type":"request-offer"}"#);
        let n = Notification::parse(&format!(
            r#"{{"message":{{"attributes":{{"event":"ScreenshareMessage","sourceDeviceID":"T"}},"data":"{data}=="}}}}"#
        ))
        .unwrap();
        assert_eq!(n.event, "ScreenshareMessage");
        assert_eq!(n.source.as_deref(), Some("T"));
        assert_eq!(n.data["type"], "request-offer");
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.fff]Z` to ms since the epoch (UTC only, as the token carries it).
pub fn parse_iso_utc(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.split(':').map(|x| x.parse::<i64>());
    let (h, mi, sec) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let ms = if frac.is_empty() { 0 } else { format!("{:0<3}", &frac[..frac.len().min(3)]).parse::<i64>().ok()? };
    // Days from civil (proleptic Gregorian).
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms)
}

#[cfg(test)]
mod iso_tests {
    #[test]
    fn parses_created_at() {
        assert_eq!(super::parse_iso_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(super::parse_iso_utc("2026-01-01T00:00:00Z"), Some(1_767_225_600_000));
        assert_eq!(super::parse_iso_utc("2000-02-29T12:34:56.789Z"), Some(951_827_696_789));
        assert_eq!(super::parse_iso_utc("2026-01-01"), None);
    }
}
