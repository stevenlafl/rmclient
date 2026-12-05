//! Handwriting conversion against the bench's canned reply: the exact request, the three tries
//! per task with the http Manager's own retries under each, the 401 requeue, the reply-to-error
//! table, NoTasks and NoText (docs/traces/handwriting.md section 3, docs/traces/dialogs-shell.md
//! row 11). The Manager's retry delays are shortened to 1 ms.
use rmclient::api::{Api, Cloud, Manager};
use rmclient::hwc::job::{ConvertError, Status, Task, run};
use rmclient::hwc::{Stroke, body, line_text};
use serde_json::{Value, json};

struct Bench {
    base: url::Url,
    c: reqwest::Client,
}

impl Bench {
    async fn new() -> (Bench, Api) {
        let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
        let base = url::Url::parse(&format!("http://{addr}")).unwrap();
        let c = reqwest::Client::new();
        let code: Value = c.post(base.join("/bench/v1/otc").unwrap()).send().await.unwrap().json().await.unwrap();
        let fast = std::sync::Arc::new(Manager::with_retry_base([1, 1, 1, 1]));
        let mut api = Api::new(Cloud::Bench(base.clone()), "desk-1".into(), None).unwrap().with_manager(fast);
        api.pair_as(code["code"].as_str().unwrap(), "desktop-windows").await.unwrap();
        api.refresh_user_token().await.unwrap();
        (Bench { base, c }, api)
    }

    async fn post(&self, path: &str, v: Value) {
        let r = self.c.post(self.base.join(path).unwrap()).json(&v).send().await.unwrap();
        assert!(r.status().is_success());
    }

    async fn log(&self) -> Vec<Value> {
        let v: Value = self.c.get(self.base.join("/bench/v1/convert/log").unwrap()).send().await.unwrap().json().await.unwrap();
        v.as_array().unwrap().clone()
    }
}

fn strokes() -> Vec<Stroke> {
    vec![Stroke { points: vec![(-100.5, 200.25), (-90.0, 210.0)] }, Stroke { points: vec![(0.0, 300.0), (12.3, 301.9)] }]
}

fn tasks(n: usize) -> Vec<Task> {
    (0..n).map(|page| Task { page, strokes: strokes() }).collect()
}

#[tokio::test]
async fn a_page_converts_with_the_apps_request() {
    let (b, mut api) = Bench::new().await;
    let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
    assert_eq!((out.status, out.error), (Status::Done, ConvertError::NoError));
    assert_eq!(out.plain_text(), "Hello world");
    assert_eq!(out.pages[&0].iter().map(line_text).collect::<Vec<_>>(), ["Hello world"]);
    let log = b.log().await;
    assert_eq!(log.len(), 1);
    let s = strokes();
    let refs: Vec<&Stroke> = s.iter().collect();
    assert_eq!(log[0], json!({"accept": "application/vnd.myscript.jiix", "contentType": "application/json", "body": body("en_US", &refs)}));
}

#[tokio::test]
async fn a_401_is_requeued_four_times_then_the_task_is_tried_again() {
    let (b, mut api) = Bench::new().await;
    b.post("/bench/v1/convert/fault", json!({"status": 401, "times": 5})).await;
    let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
    // Five 401s exhaust the first try (one send and four requeues); the second try succeeds.
    assert_eq!(out.status, Status::Done);
    assert_eq!(b.log().await.len(), 6);
}

#[tokio::test]
async fn three_failed_tries_end_the_job_and_later_tasks_are_never_sent() {
    let (b, mut api) = Bench::new().await;
    // A 408 is retried by the Manager 4 times under each of the three tries: 15 sends.
    b.post("/bench/v1/convert/fault", json!({"status": 408, "times": 15})).await;
    let out = run(&mut api, "en_US", tasks(2), true, |_| {}).await.unwrap();
    assert_eq!((out.status, out.error), (Status::Error, ConvertError::ServerError));
    assert_eq!(b.log().await.len(), 15);
}

#[tokio::test]
async fn the_manager_retries_a_408_under_one_try() {
    let (b, mut api) = Bench::new().await;
    b.post("/bench/v1/convert/fault", json!({"status": 408, "times": 4})).await;
    let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
    assert_eq!(out.status, Status::Done);
    assert_eq!(b.log().await.len(), 5);
}

#[tokio::test]
async fn reply_statuses_map_as_the_app_maps_them() {
    // 400 and 403 are not in shouldRetry's table: three sends. A 500 is: fifteen.
    for (status, want, sends) in [(400, ConvertError::AuthenticationError, 3), (500, ConvertError::Unknown, 15), (403, ConvertError::Unknown, 3)] {
        let (b, mut api) = Bench::new().await;
        b.post("/bench/v1/convert/fault", json!({"status": status, "times": 15})).await;
        let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
        assert_eq!((out.status, out.error), (Status::Error, want), "{status}");
        assert_eq!(b.log().await.len(), sends, "{status}");
    }
    let (b, mut api) = Bench::new().await;
    b.post("/bench/v1/convert/fault", json!({"status": 500, "times": 15})).await;
    let out = run(&mut api, "en_US", tasks(1), false, |_| {}).await.unwrap();
    assert_eq!(out.error, ConvertError::NetworkError, "offline turns any failure into NetworkError");
}

#[tokio::test]
async fn a_dropped_connection_is_retried() {
    let (b, mut api) = Bench::new().await;
    b.post("/bench/v1/convert/fault", json!({"drop": true, "times": 2})).await;
    let mut seen = Vec::new();
    let out = run(&mut api, "en_US", tasks(2), true, |n| seen.push(n)).await.unwrap();
    assert_eq!(out.status, Status::Done);
    assert_eq!(seen, [1, 2]);
    assert_eq!(b.log().await.len(), 4);
}

#[tokio::test]
async fn a_reply_that_breaks_off_after_its_status_is_unknown_not_a_network_error() {
    // The bench's drop sends a 200 status line, then fails the body: http::Error 5 with the
    // status dropped. The Manager retries it (no reader callback) 4 times under each try, and
    // the app's table gives Unknown after three tries.
    let (b, mut api) = Bench::new().await;
    b.post("/bench/v1/convert/fault", json!({"drop": true, "times": 15})).await;
    let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
    assert_eq!((out.status, out.error), (Status::Error, ConvertError::Unknown));
    assert_eq!(b.log().await.len(), 15);
}

#[tokio::test]
async fn no_tasks_and_no_text_are_errors() {
    let (b, mut api) = Bench::new().await;
    let out = run(&mut api, "en_US", Vec::new(), true, |_| {}).await.unwrap();
    assert_eq!((out.status, out.error), (Status::Error, ConvertError::NoTasks));
    assert!(b.log().await.is_empty());
    b.post("/bench/v1/convert/reply", json!({"elements": []})).await;
    let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
    assert_eq!((out.status, out.error), (Status::Error, ConvertError::NoText));
}

#[tokio::test]
async fn no_reply_at_all_is_a_network_error() {
    let (_b, mut api) = Bench::new().await;
    // A loopback port nobody listens on: the request fails with no HTTP status.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    api.cloud = Cloud::Bench(url::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap());
    let out = run(&mut api, "en_US", tasks(1), true, |_| {}).await.unwrap();
    assert_eq!((out.status, out.error), (Status::Error, ConvertError::NetworkError));
}
