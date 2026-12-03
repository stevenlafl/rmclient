//! The client engine and the simulated tablet against a running rmfakecloud instead of the bench.
//! Skipped unless FAKECLOUD_URL is set; ../../../cloud/scripts/fakecloud-e2e.sh starts a fresh
//! server and runs it. Codes are minted here, one at a time, as scripts/fakecloud.sh code does:
//! rmfakecloud keeps one code per user, so a second code voids the first.
//!
//! The viewer starts before the tablet makes its room, so it can only join through the
//! ScreenshareRoomCreated notification. Upstream rmfakecloud never sends that event (its PR #520
//! adds it), so this fails on the published image and passes on our all-inclusive build.
use std::time::Duration;

use rmclient::api::{Api, Cloud};
use rmclient::engine::{self, Cmd, Event, SharedFb};
use rmclient_e2e::{Script, run_tablet};
use tokio::sync::mpsc::unbounded_channel;
use url::Url;

/// The test user ../../../cloud/scripts/fakecloud.sh creates; the first login makes it.
const USER: (&str, &str) = ("test@fakecloud.local", "fakecloud-test");

async fn pair(base: &Url, id: &str, desc: &str) -> Api {
    let http = reqwest::Client::new();
    let login = http
        .post(base.join("/ui/api/login").unwrap())
        .json(&serde_json::json!({"email": USER.0, "password": USER.1}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let cookie = login.headers()[reqwest::header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned();
    let code = http.get(base.join("/ui/api/newcode").unwrap()).header("Cookie", cookie).send().await.unwrap();
    let code = code.error_for_status().unwrap().text().await.unwrap().trim().trim_matches('"').to_owned();
    let mut api = Api::new(Cloud::Bench(base.clone()), id.into(), None).unwrap();
    api.device_token = Some(api.pair_as(&code, desc).await.unwrap());
    api
}

#[tokio::test(flavor = "multi_thread")]
async fn viewer_joins_a_room_made_after_it_started() {
    let Ok(url) = std::env::var("FAKECLOUD_URL") else {
        eprintln!("skipped: FAKECLOUD_URL not set");
        return;
    };
    let _ = env_logger::builder().is_test(true).try_init();
    let base = Url::parse(&url).unwrap();
    let pid = std::process::id();
    let tablet = pair(&base, &format!("SIM-{pid}"), "remarkable").await;
    let viewer = pair(&base, &format!("viewer-{pid}"), "desktop-windows").await;

    let (cmds, crx) = unbounded_channel();
    let (etx, mut events) = unbounded_channel();
    tokio::spawn(engine::run(viewer, SharedFb::default(), crx, etx));
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let script = Script { width: 64, height: 96, updates: 3, rotation: 0, cursor: (1, 1), ..Default::default() };
    tokio::spawn(run_tablet(tablet, script));
    let mut seen = Vec::new();
    let mut wait = async |secs, f: &dyn Fn(&Event) -> bool| {
        tokio::time::timeout(Duration::from_secs(secs), async {
            loop {
                let e = events.recv().await.expect("engine stopped");
                seen.push(e.clone());
                if f(&e) {
                    return e;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out; seen {seen:?}"))
    };
    wait(15, &|e| *e == Event::ServerAvailable).await;
    cmds.send(Cmd::Accept).unwrap();
    let end = wait(30, &|e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });
}
