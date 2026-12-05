//! The client engine against the bench and the simulated tablet, over real WebRTC on loopback.
//! Each test plays the user: it answers the accept dialog by sending Cmd::Accept.
use std::sync::atomic::Ordering;
use std::time::Duration;

use rmclient::api::Api;
use rmclient::engine::{self, Cmd, Event, SharedFb};
use rmclient_e2e::{Script, pair_on_bench, run_tablet};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use url::Url;

struct Client {
    cmds: UnboundedSender<Cmd>,
    events: UnboundedReceiver<Event>,
    fb: SharedFb,
    seen: Vec<Event>,
}

fn start(api: Api) -> Client {
    let (cmds, crx) = unbounded_channel();
    let (etx, events) = unbounded_channel();
    let fb = SharedFb::default();
    tokio::spawn(engine::run(api, fb.clone(), crx, etx));
    Client { cmds, events, fb, seen: Vec::new() }
}

impl Client {
    /// Wait for an event matching `f`, keeping everything seen on the way.
    async fn wait(&mut self, secs: u64, f: impl Fn(&Event) -> bool) -> Event {
        tokio::time::timeout(Duration::from_secs(secs), async {
            loop {
                let e = self.events.recv().await.expect("engine stopped");
                self.seen.push(e.clone());
                if f(&e) {
                    return e;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out; seen {:?}", self.seen))
    }
    /// Wait for the accept dialog the way a person meets it: with the notifications socket up.
    /// The silent join at login runs beside the socket's first connect, and the app ties
    /// neither to the other (docs/screenshare-ui.md sections 3 and 9), so the dialog can come
    /// first. The tablet's offer comes back on that socket; an Accept sent before it connects
    /// loses the offer at the cloud, and the negotiation timer then ends the session without a
    /// word. Nobody clicks that fast, but a test does, so it waits for the socket too.
    async fn dialog(&mut self, secs: u64) {
        self.wait(secs, |e| *e == Event::ServerAvailable).await;
        if !self.seen.contains(&Event::NotificationsConnected) {
            self.wait(secs, |e| *e == Event::NotificationsConnected).await;
        }
    }
    fn send(&self, c: Cmd) {
        self.cmds.send(c).unwrap();
    }
}

async fn bench() -> Url {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    Url::parse(&format!("http://{addr}")).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn viewer_receives_the_tablet_picture() {
    let _ = env_logger::builder().is_test(true).try_init();
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-SERIAL", "remarkable").await.unwrap();
    let viewer = pair_on_bench(&base, "viewer-uuid", "desktop-windows").await.unwrap();

    // Full Paper Pro Move size, so the first frame spans many DataChannel messages.
    let script = Script { width: 960, height: 1696, updates: 25, rotation: 90, cursor: (300, 400), ..Default::default() };
    let room_ready = script.room.clone();
    let tablet_task = tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    // The room exists, so the silent join at login finds it.
    let mut c = start(viewer);
    c.dialog(10).await;
    c.send(Cmd::Accept);
    c.wait(10, |e| *e == Event::Active(true)).await;
    let end = c.wait(30, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });

    let expected = tablet_task.await.unwrap().unwrap();
    assert!(c.seen.contains(&Event::Resized(960, 1696)), "{:?}", c.seen);
    assert!(c.seen.contains(&Event::Rotation(90)));
    assert!(c.seen.contains(&Event::Cursor(Some((300, 400)))));
    let updates = c.seen.iter().filter(|e| matches!(e, Event::Updated(..))).count();
    assert_eq!(updates, 26, "one full frame plus 25 updates");
    let got = c.fb.lock().unwrap();
    assert!(got.as_ref().unwrap().pixels == expected.pixels, "viewer picture differs from the tablet's");
}

#[tokio::test(flavor = "multi_thread")]
async fn viewer_waits_for_a_room() {
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-2", "remarkable").await.unwrap();
    let viewer = pair_on_bench(&base, "viewer-2", "desktop-windows").await.unwrap();

    // Viewer starts first: the silent join finds nothing and shows nothing.
    let mut c = start(viewer);
    tokio::time::sleep(Duration::from_millis(500)).await;
    // NotificationsConnected goes to the sync task (main.rs), not to the user.
    c.seen = std::iter::from_fn(|| c.events.try_recv().ok()).collect();
    let shown: Vec<&Event> = c.seen.iter().filter(|e| **e != Event::NotificationsConnected).collect();
    assert!(shown.is_empty(), "a silent join must not report anything: {shown:?}");
    // The room reaches the viewer as ScreenshareRoomCreated, so its socket must be up first.
    if !c.seen.contains(&Event::NotificationsConnected) {
        c.wait(10, |e| *e == Event::NotificationsConnected).await;
    }

    let script = Script { width: 64, height: 96, updates: 3, rotation: 0, cursor: (1, 1), ..Default::default() };
    tokio::spawn(run_tablet(tablet, script));
    c.wait(10, |e| *e == Event::ServerAvailable).await;
    c.send(Cmd::Accept);
    let end = c.wait(20, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_reaches_the_tablet_before_accept() {
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-4", "remarkable").await.unwrap();
    let viewer = pair_on_bench(&base, "viewer-4", "desktop-windows").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 0, rotation: 0, cursor: (1, 1), ..Default::default() };
    let offers = script.offers.clone();
    let room_ready = script.room.clone();
    tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    let mut c = start(viewer);
    c.wait(10, |e| *e == Event::ServerAvailable).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(offers.load(Ordering::SeqCst), 0, "request-offer sent before Accept");

    // Cancel sends nothing either.
    c.send(Cmd::Decline);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(offers.load(Ordering::SeqCst), 0, "request-offer sent after Cancel");

    // The menu join asks again; Accept starts the session.
    c.send(Cmd::JoinActive);
    c.dialog(10).await;
    c.send(Cmd::Accept);
    c.wait(10, |e| *e == Event::Active(true)).await;
    assert_eq!(offers.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_viewer_stops_and_keeps_listening() {
    let _ = env_logger::builder().is_test(true).try_init();
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-5", "remarkable").await.unwrap();
    let viewer = pair_on_bench(&base, "viewer-5", "desktop-windows").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 0, rotation: 0, cursor: (1, 1), ..Default::default() };
    let room_ready = script.room.clone();
    tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    let mut c = start(viewer);
    c.dialog(10).await;
    c.send(Cmd::Accept);
    c.wait(10, |e| *e == Event::Active(true)).await;
    c.send(Cmd::Stop);
    let end = c.wait(10, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Canceled by app".into(), code: 0 });
    assert!(c.seen.contains(&Event::Active(false)));

    // Still running: the menu join reaches the same room again.
    c.send(Cmd::JoinActive);
    c.dialog(10).await;
    c.send(Cmd::Accept);
    c.wait(10, |e| *e == Event::Active(true)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn menu_join_without_a_room_reports_not_found() {
    let base = bench().await;
    let viewer = pair_on_bench(&base, "viewer-6", "desktop-windows").await.unwrap();
    let mut c = start(viewer);
    c.send(Cmd::JoinActive);
    c.wait(10, |e| *e == Event::RoomNotFound).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tablet_survives_a_viewer_leaving() {
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-3", "remarkable").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 150, rotation: 0, cursor: (1, 1), ..Default::default() };
    let room_ready = script.room.clone();
    let tablet_task = tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    // First viewer takes one picture and closes its viewer mid-stream.
    let mut a = start(pair_on_bench(&base, "viewer-a", "desktop-windows").await.unwrap());
    a.dialog(10).await;
    a.send(Cmd::Accept);
    a.wait(10, |e| matches!(e, Event::Updated(..))).await;
    a.send(Cmd::Stop);

    // A second viewer still gets the stream to the end.
    let mut b = start(pair_on_bench(&base, "viewer-b", "desktop-windows").await.unwrap());
    b.dialog(10).await;
    b.send(Cmd::Accept);
    let end = b.wait(20, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });
    tablet_task.await.unwrap().expect("tablet must not fail when a viewer leaves");
}

/// The app holds one connection: a further `screenshare` channel is closed at once
/// ("Another connection is already established"), and the first keeps the picture coming.
#[tokio::test(flavor = "multi_thread")]
async fn second_channel_is_refused_and_the_first_kept() {
    let _ = env_logger::builder().is_test(true).try_init();
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-SERIAL", "remarkable").await.unwrap();
    let viewer = pair_on_bench(&base, "viewer-uuid", "desktop-windows").await.unwrap();
    let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let script =
        Script { width: 200, height: 300, updates: 40, second_channel: Some(refused.clone()), ..Default::default() };
    let room_ready = script.room.clone();
    let tablet_task = tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    let mut c = start(viewer);
    c.dialog(10).await;
    c.send(Cmd::Accept);
    c.wait(10, |e| *e == Event::Active(true)).await;
    let end = c.wait(30, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });
    assert!(refused.load(Ordering::SeqCst), "the second channel was not closed");
    assert_eq!(c.seen.iter().filter(|e| **e == Event::Active(true)).count(), 1, "{:?}", c.seen);

    let expected = tablet_task.await.unwrap().unwrap();
    let updates = c.seen.iter().filter(|e| matches!(e, Event::Updated(..))).count();
    assert_eq!(updates, 41, "one full frame plus 40 updates");
    assert!(c.fb.lock().unwrap().as_ref().unwrap().pixels == expected.pixels);
}

/// The app's negotiation timeout ends the session silently (no channel, no window), but an
/// offer still answered afterwards opens the channel and goes live (onChannelOpened has no
/// state check, FUN_14005e2b0). A link slower than 10 s still gets its viewer, late.
#[tokio::test(flavor = "multi_thread")]
async fn a_channel_after_the_negotiation_timeout_still_goes_live() {
    let _ = env_logger::builder().is_test(true).try_init();
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-SERIAL", "remarkable").await.unwrap();
    let viewer = pair_on_bench(&base, "viewer-uuid", "desktop-windows").await.unwrap();
    let script = Script {
        width: 64,
        height: 96,
        updates: 3,
        offer_delay: Duration::from_secs(12),
        ..Default::default()
    };
    let room_ready = script.room.clone();
    let tablet_task = tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    let mut c = start(viewer);
    c.dialog(10).await;
    c.send(Cmd::Accept);
    let t = std::time::Instant::now();
    c.wait(25, |e| *e == Event::Active(true)).await;
    assert!(t.elapsed() >= Duration::from_secs(12), "went live before the delayed offer");
    assert!(!c.seen.iter().any(|e| matches!(e, Event::Disconnected { .. })), "{:?}", c.seen);
    let end = c.wait(20, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });
    let expected = tablet_task.await.unwrap().unwrap();
    assert!(c.fb.lock().unwrap().as_ref().unwrap().pixels == expected.pixels);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_user_token_deletes_the_held_room() {
    // initBroker on authTokenChanged: the old broker sends DELETE /rooms/{id} for its room.
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-9", "remarkable").await.unwrap();
    let mut viewer = pair_on_bench(&base, "viewer-9", "desktop-windows").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 0, rotation: 0, cursor: (1, 1), ..Default::default() };
    let room_ready = script.room.clone();
    tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    let token = viewer.refresh_user_token().await.unwrap().clone();
    let (tx, rx) = tokio::sync::watch::channel(Some(token.clone()));
    let (refresh, _r) = unbounded_channel();
    let mut probe = viewer.clone();
    let mut c = start(viewer.with_shared_token(rx, refresh));
    c.wait(10, |e| *e == Event::ServerAvailable).await;
    let room = probe.join_active().await.unwrap().id;
    assert!(probe.broadcast(&room, serde_json::json!({})).await.is_ok());

    // A member's DELETE leaves the room, so its broadcasts are refused from then on.
    tx.send_replace(Some(token));
    let mut left = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        // join_active would put the probe back in; broadcast only checks membership.
        if probe.broadcast(&room, serde_json::json!({})).await.is_err() {
            left = true;
            break;
        }
    }
    assert!(left, "the viewer is still a member after the token changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_room_call_requeues_a_401_with_a_new_token() {
    // RoomBroker requests carry auth mode 1, so checkAuthentication requeues a 401 after a
    // token refresh. The held token is a real one with its exp moved into the past, which the
    // bench refuses; the refresh hands over a fresh one.
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-10", "remarkable").await.unwrap();
    let mut viewer = pair_on_bench(&base, "viewer-10", "desktop-windows").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 0, rotation: 0, cursor: (1, 1), ..Default::default() };
    let room_ready = script.room.clone();
    tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");
    let fresh = viewer.refresh_user_token().await.unwrap().clone();
    let parts: Vec<&str> = fresh.raw.split('.').collect();
    let mut claims: serde_json::Value = serde_json::from_slice(&b64.decode(parts[1].trim_end_matches('=')).unwrap()).unwrap();
    claims["exp"] = 1.into();
    let stale = format!("{}.{}.{}", parts[0], b64.encode(claims.to_string()), parts[2]);
    let stale = rmclient::api::UserToken::parse(&stale).unwrap();
    let (tx, rx) = tokio::sync::watch::channel(Some(stale));
    let (refresh, mut asked) = unbounded_channel();
    let mut probe = viewer.clone().with_shared_token(rx, refresh);
    let auth = tokio::spawn(async move {
        let mut n = 0;
        while asked.recv().await.is_some() {
            n += 1;
            tx.send_replace(Some(fresh.clone()));
        }
        n
    });
    let j = probe.join_active().await;
    assert!(j.is_ok(), "joined after the requeue: {:#}", j.err().unwrap());
    drop(probe);
    assert_eq!(auth.await.unwrap(), 1, "one token refresh");
}

/// A loopback proxy in front of the bench that holds every notifications socket connect until
/// `until`, so the login join's dialog comes before the socket is up.
async fn slow_socket_proxy(bench: &Url, until: tokio::time::Instant) -> Url {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream = format!("{}:{}", bench.host_str().unwrap(), bench.port().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut down, _)) = listener.accept().await else { return };
            let upstream = upstream.clone();
            tokio::spawn(async move {
                let mut first = vec![0u8; 4096];
                let Ok(n) = down.read(&mut first).await else { return };
                first.truncate(n);
                if String::from_utf8_lossy(&first).contains("/notifications/") {
                    tokio::time::sleep_until(until).await;
                }
                let Ok(mut up) = tokio::net::TcpStream::connect(&upstream).await else { return };
                if tokio::io::AsyncWriteExt::write_all(&mut up, &first).await.is_err() {
                    return;
                }
                tokio::io::copy_bidirectional(&mut down, &mut up).await.ok();
            });
        }
    });
    Url::parse(&format!("http://{addr}")).unwrap()
}

/// UX-FIX (engine.rs start_negotiation): an Accept pressed before the notifications socket is
/// up holds its request-offer until the socket connects, so the tablet's offer reaches the
/// viewer and the session goes live, where the app's would end silently at the 10 s timer.
#[tokio::test(flavor = "multi_thread")]
async fn accept_before_the_notifications_socket_still_gets_the_session() {
    let _ = env_logger::builder().is_test(true).try_init();
    let base = bench().await;
    let tablet = pair_on_bench(&base, "SIM-11", "remarkable").await.unwrap();
    let paired = pair_on_bench(&base, "viewer-11", "desktop-windows").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 3, rotation: 0, cursor: (1, 1), ..Default::default() };
    let offers = script.offers.clone();
    let room_ready = script.room.clone();
    tokio::spawn(run_tablet(tablet, script));
    tokio::time::timeout(Duration::from_secs(10), room_ready.notified()).await.expect("the tablet made no room");

    let held = Duration::from_secs(4);
    let proxy = slow_socket_proxy(&base, tokio::time::Instant::now() + held).await;
    let viewer = Api::new(rmclient::api::Cloud::Bench(proxy), "viewer-11".into(), paired.device_token.clone()).unwrap();
    let mut c = start(viewer);
    c.wait(10, |e| *e == Event::ServerAvailable).await;
    assert!(!c.seen.contains(&Event::NotificationsConnected), "the socket must still be held: {:?}", c.seen);
    c.send(Cmd::Accept);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(offers.load(Ordering::SeqCst), 0, "request-offer went out before the socket was up");
    c.wait(10, |e| *e == Event::NotificationsConnected).await;
    c.wait(15, |e| *e == Event::Active(true)).await;
    assert_eq!(offers.load(Ordering::SeqCst), 1);
    let end = c.wait(20, |e| matches!(e, Event::Disconnected { .. })).await;
    assert_eq!(end, Event::Disconnected { reason: "Server is shutting down".into(), code: 1 });
}
