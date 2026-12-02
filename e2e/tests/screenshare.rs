//! Client session against the bench and the simulated tablet, over real WebRTC on loopback.
use rmclient::session::{self, Event};
use rmclient_e2e::{Script, pair_on_bench, run_tablet};
use tokio::sync::mpsc;
use url::Url;

#[tokio::test(flavor = "multi_thread")]
async fn viewer_receives_the_tablet_picture() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = rmbench::spawn("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = Url::parse(&format!("http://{addr}")).unwrap();

    let tablet = pair_on_bench(&base, "SIM-SERIAL", "remarkable").await.unwrap();
    let mut viewer = pair_on_bench(&base, "viewer-uuid", "desktop-windows").await.unwrap();

    // Full Paper Pro Move size, so the first frame spans many DataChannel messages.
    let script = Script { width: 960, height: 1696, updates: 25, rotation: 90, cursor: (300, 400) };
    let tablet_task = tokio::spawn(run_tablet(tablet, script));
    // Let the room exist first; the session also handles waiting for it.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let fb = session::SharedFb::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(30), session::run(&mut viewer, fb.clone(), tx))
        .await
        .expect("session timed out")
        .expect("session failed");
    assert_eq!(ended, "tablet stopped sharing");

    let expected = tablet_task.await.unwrap().unwrap();
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    assert!(events.contains(&Event::Resized(960, 1696)), "{events:?}");
    assert!(events.contains(&Event::Rotation(90)));
    assert!(events.contains(&Event::Cursor(Some((300, 400)))));
    let updates = events.iter().filter(|e| matches!(e, Event::Updated(..))).count();
    assert_eq!(updates, 26, "one full frame plus 25 updates");

    let got = fb.lock().unwrap();
    let got = got.as_ref().unwrap();
    assert!(got.pixels == expected.pixels, "viewer picture differs from the tablet's");
}

#[tokio::test(flavor = "multi_thread")]
async fn viewer_waits_for_a_room() {
    let addr = rmbench::spawn("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = Url::parse(&format!("http://{addr}")).unwrap();
    let tablet = pair_on_bench(&base, "SIM-2", "remarkable").await.unwrap();
    let mut viewer = pair_on_bench(&base, "viewer-2", "desktop-windows").await.unwrap();

    let fb = session::SharedFb::default();
    let (tx, _rx) = mpsc::unbounded_channel();
    let view = tokio::spawn(async move { session::run(&mut viewer, fb, tx).await });
    // Viewer starts first and must pick up ScreenshareRoomCreated.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let script = Script { width: 64, height: 96, updates: 3, rotation: 0, cursor: (1, 1) };
    tokio::spawn(run_tablet(tablet, script));
    let ended = tokio::time::timeout(std::time::Duration::from_secs(20), view).await.unwrap().unwrap().unwrap();
    assert_eq!(ended, "tablet stopped sharing");
}

#[tokio::test(flavor = "multi_thread")]
async fn tablet_survives_a_viewer_leaving() {
    let addr = rmbench::spawn("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = Url::parse(&format!("http://{addr}")).unwrap();
    let tablet = pair_on_bench(&base, "SIM-3", "remarkable").await.unwrap();
    let script = Script { width: 64, height: 96, updates: 150, rotation: 0, cursor: (1, 1) };
    let tablet_task = tokio::spawn(run_tablet(tablet, script));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // First viewer takes one picture and drops its session mid-stream.
    let mut first = pair_on_bench(&base, "viewer-a", "desktop-windows").await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let fb = session::SharedFb::default();
    let a = tokio::spawn(async move { session::run(&mut first, fb, tx).await });
    while !matches!(rx.recv().await, Some(Event::Updated(..))) {}
    a.abort();

    // A second viewer still gets the stream to the end.
    let mut second = pair_on_bench(&base, "viewer-b", "desktop-windows").await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        session::run(&mut second, session::SharedFb::default(), tx),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(ended, "tablet stopped sharing");
    tablet_task.await.unwrap().expect("tablet must not fail when a viewer leaves");
}
