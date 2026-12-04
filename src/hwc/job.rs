//! RecognitionJob and its queue (docs/traces/handwriting.md section 3) and RecognitionTask's
//! request and reply (docs/traces/dialogs-shell.md row 11).

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use super::{Line, Stroke, body, jiix_lines};
use crate::api::{Api, Cloud};

/// RecognitionJob::ConvertError.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertError {
    Unknown = 0,
    NoError = 1,
    NoTasks = 2,
    NoText = 3,
    NetworkError = 4,
    ServerError = 5,
    AuthenticationError = 6,
}

/// RecognitionJob::Status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Processing = 0,
    Done = 1,
    Error = 2,
}

/// One request: the page it came from and its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub page: usize,
    pub strokes: Vec<Stroke>,
}

/// A finished job: its status, error, and each page's recognised lines in task order.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub status: Status,
    pub error: ConvertError,
    pub pages: BTreeMap<usize, Vec<Line>>,
}

impl Outcome {
    /// plainText FUN_14017c480: every line's text, no separator.
    pub fn plain_text(&self) -> String {
        self.pages.values().flatten().map(super::line_text).collect()
    }
}

/// The request timeout (FUN_140304580 with 70000).
const TIMEOUT: Duration = Duration::from_secs(70);
/// A failing task is sent this many times in all (FUN_140185260).
const TRIES: u32 = 3;
/// checkAuthentication FUN_14031f620 requeues a 401 until its count reaches 4 (FUN_14031f770).
const REQUEUES: u32 = 4;

/// The project rule: nothing goes to /convert/v1/handwriting on the real cloud (and on to
/// MyScript) unless RMCLIENT_CLOUD_HWC=1 says so.
fn allowed(cloud: &Cloud) -> bool {
    match cloud {
        Cloud::Bench(_) => true,
        Cloud::Production => std::env::var("RMCLIENT_CLOUD_HWC").as_deref() == Ok("1"),
    }
}

/// What one send gave: a reply status and body, or a transport failure with its http::Error.
enum Sent {
    Reply(u16, String),
    /// http::Error 4: no token, or a 401 past the requeues.
    TokenFailure,
    Transport(u8),
}

/// FUN_1401a5120: a failed reply's ConvertError.
fn convert_error(s: &Sent) -> ConvertError {
    match s {
        Sent::Reply(400, _) => ConvertError::AuthenticationError,
        Sent::TokenFailure => ConvertError::AuthenticationError,
        Sent::Reply(408, _) => ConvertError::ServerError,
        Sent::Transport(10) => ConvertError::NetworkError,
        _ => ConvertError::Unknown,
    }
}

/// A new user token: through auth's task when there is one (waiting for it to arrive),
/// else fetched here.
async fn refresh(api: &mut Api) -> Result<()> {
    if let Some(mut rx) = api.token_changes() {
        // Marked seen before asking, so a token that arrives at once still wakes changed().
        rx.borrow_and_update();
        if !api.request_refresh() {
            return api.refresh_user_token().await.map(|_| ());
        }
        tokio::time::timeout(Duration::from_secs(30), rx.changed()).await.context("no new user token")??;
        return Ok(());
    }
    api.refresh_user_token().await.map(|_| ())
}

/// One task's request, with the transaction layer's 401 requeue.
async fn send(api: &mut Api, lang: &str, strokes: &[Stroke]) -> Sent {
    let refs: Vec<&Stroke> = strokes.iter().collect();
    let json = body(lang, &refs);
    let mut url = api.gateway();
    url.set_path("/convert/v1/handwriting");
    if let Err(e) = api.check(&url) {
        log::warn!("{e:#}");
        return Sent::Transport(10);
    }
    let mut requeued = 0;
    loop {
        let Ok(token) = api.user_token().await else { return Sent::TokenFailure };
        // The Manager retries under this (shouldRetry; traces/handwriting.md 3).
        let r = api
            .exchange(|| {
                api.http()
                    .post(url.clone())
                    .bearer_auth(&token)
                    .header("content-type", "application/json")
                    .header("accept", "application/vnd.myscript.jiix")
                    .timeout(TIMEOUT)
                    .body(json.clone())
            })
            .await;
        let r = match r {
            Ok(r) => r,
            Err(e) => return Sent::Transport(crate::api::net_error(&e.into())),
        };
        // After the status line any failure is http::Error 5, and setNetworkError drops the
        // status (FUN_14030afb0), so this is a transport failure, not a 2xx.
        if r.incomplete {
            log::warn!("handwriting reply broke off after status {}", r.status);
            return Sent::Transport(5);
        }
        let status = r.status;
        if status == 401 {
            if requeued >= REQUEUES {
                return Sent::TokenFailure;
            }
            log::info!("Detected expired token. Requeue transaction and signalling for a new token");
            requeued += 1;
            if refresh(api).await.is_err() {
                return Sent::TokenFailure;
            }
            continue;
        }
        if crate::api::redirect_refused(status) {
            return Sent::Transport(3);
        }
        return Sent::Reply(status, r.text());
    }
}

/// RecognitionJob::start through the queue's end. `online` is the http manager's state
/// (FUN_14030ff60); rmclient has no such check, so callers pass true. `progress` gets the
/// finished task count after each task.
pub async fn run(api: &mut Api, lang: &str, tasks: Vec<Task>, online: bool, mut progress: impl FnMut(usize)) -> Result<Outcome> {
    ensure!(allowed(&api.cloud), "handwriting conversion on the real cloud is off (RMCLIENT_CLOUD_HWC)");
    let mut out = Outcome { status: Status::Processing, error: ConvertError::NoError, pages: BTreeMap::new() };
    if tasks.is_empty() {
        out.status = Status::Error;
        out.error = ConvertError::NoTasks;
        return Ok(out);
    }
    for (done, task) in tasks.iter().enumerate() {
        let mut attempt = 0;
        let lines = loop {
            attempt += 1;
            let sent = send(api, lang, &task.strokes).await;
            let fail = match &sent {
                Sent::Reply(s, text) if (200..300).contains(s) => match serde_json::from_str(text) {
                    Ok(v) => break jiix_lines(&v),
                    // A body that is not JSON: fromJson(body, nullptr) gives a null document and
                    // nothing checks it, so no lines (FUN_1401a6940; traces/handwriting.md 4).
                    Err(_) => break Vec::new(),
                },
                other => convert_error(other),
            };
            if attempt < TRIES {
                log::warn!("Failed to convert page {} ({:?}), restarting task", task.page, fail);
                continue;
            }
            log::warn!("Failed to convert page {} after {} attempts: {:?}", task.page, attempt, fail);
            out.status = Status::Error;
            out.error = if online { fail } else { ConvertError::NetworkError };
            return Ok(out);
        };
        out.pages.entry(task.page).or_default().extend(lines);
        log::info!("{} task left, {} finished", tasks.len() - done - 1, done + 1);
        progress(done + 1);
    }
    log::info!("Queue finished");
    if out.plain_text().is_empty() {
        out.status = Status::Error;
        out.error = ConvertError::NoText;
        return Ok(out);
    }
    out.status = Status::Done;
    Ok(out)
}
