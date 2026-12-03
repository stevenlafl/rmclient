//! The updater against a local appcast: WinSparkle's rules (crate::update) for newer, equal
//! and skipped versions, the manual check showing a skipped version anyway, LastCheckTime, and
//! the download with its length check. Nothing here reaches GitHub.
use std::sync::{Arc, Mutex};

use rmclient::update::{self, Checker, Found};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serves `/appcast.xml` and `/files/<name>` from shared state, one connection at a time.
async fn serve(state: Arc<Mutex<(String, Vec<u8>)>>) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let (xml, file) = state.lock().unwrap().clone();
            let (status, body) = match path.as_str() {
                "/appcast.xml" => ("200 OK", xml.into_bytes()),
                p if p.starts_with("/files/") => ("200 OK", file),
                _ => ("404 Not Found", Vec::new()),
            };
            let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            s.write_all(head.as_bytes()).await.unwrap();
            s.write_all(&body).await.unwrap();
        }
    });
    format!("http://{addr}")
}

fn appcast(base: &str, version: &str, length: usize) -> String {
    format!(
        r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle"><channel>
<item><title>rmclient {version}</title><sparkle:version>{version}</sparkle:version>
<description>What changed</description>
<enclosure url="{base}/files/rmclient-{version}.tar.gz" sparkle:os="linux" length="{length}"/></item>
<item><title>older</title><sparkle:version>0.0.1</sparkle:version>
<enclosure url="{base}/files/old.tar.gz" sparkle:os="linux"/></item>
</channel></rss>"#
    )
}

#[tokio::test]
async fn checks_skips_and_downloads_as_winsparkle() {
    let tmp = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("updates-{}", std::process::id()));
    // SAFETY: this file's only test sets these before anything reads them.
    unsafe {
        std::env::set_var("RMCLIENT_CONFIG_HOME", tmp.join("config"));
        std::env::set_var("RMCLIENT_CACHE_HOME", tmp.join("cache"));
    }
    let state = Arc::new(Mutex::new((String::new(), b"new build".to_vec())));
    let base = serve(state.clone()).await;
    let feed = format!("{base}/appcast.xml");
    let http = update::http().unwrap();

    // The same version as ours: up to date, and the check is recorded.
    state.lock().unwrap().0 = appcast(&base, update::BUILD_VERSION, 9);
    assert_eq!(update::check(&http, &feed, Checker::Periodic).await.unwrap(), Found::UpToDate);
    let st = update::load_state();
    assert!(st.last_check_time.is_some());
    assert_eq!(update::until_next_check(&st, st.last_check_time.unwrap()), update::CHECK_INTERVAL);

    // A newer one is offered, newest first whatever the feed order.
    state.lock().unwrap().0 = appcast(&base, "999.0.0", 9);
    let Found::Available(item) = update::check(&http, &feed, Checker::Periodic).await.unwrap() else { panic!("expected an update") };
    assert_eq!((item.version.as_str(), item.description.as_str()), ("999.0.0", "What changed"));

    // Skip this version: the hourly check stays quiet, the menu's still shows it.
    update::skip(&item).unwrap();
    assert_eq!(update::check(&http, &feed, Checker::Periodic).await.unwrap(), Found::UpToDate);
    assert!(matches!(update::check(&http, &feed, Checker::Manual).await.unwrap(), Found::Available(_)));

    // Download: progress reported, the file lands under its own name.
    let mut seen = Vec::new();
    let dir = update::download_dir().unwrap();
    let path = update::download(&http, &item, &dir, |got, total| seen.push((got, total))).await.unwrap();
    assert_eq!(path.file_name().unwrap(), "rmclient-999.0.0.tar.gz");
    assert_eq!(std::fs::read(&path).unwrap(), b"new build");
    assert_eq!(seen.last(), Some(&(9, Some(9))));

    // A length that does not match the appcast fails and leaves nothing behind.
    state.lock().unwrap().0 = appcast(&base, "1000.0.0", 5);
    let Found::Available(bad) = update::check(&http, &feed, Checker::Manual).await.unwrap() else { panic!() };
    assert!(update::download(&http, &bad, &dir, |_, _| {}).await.is_err());
    assert!(!dir.join("rmclient-1000.0.0.tar.gz").exists());
    std::fs::remove_dir_all(&tmp).ok();
}
