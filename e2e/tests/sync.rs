//! Download-side sync against the bench: a fake tablet writes a v3 tree the way sync.md says
//! the clients do, then rmclient mirrors it, keeps up with changes and survives the bench's
//! faults (bad crc, 429 with Retry-After, a redirect to another host, a short body).
use std::collections::BTreeMap;
use std::path::Path;

use rmclient::api::{Api, Cloud};
use rmclient::sync::{Downloader, Transport, goog_hash};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// The fake tablet: uploads blobs, entry schemas, the root index and the root, v3.
struct Writer {
    c: reqwest::Client,
    base: String,
    token: String,
    generation: i64,
}

impl Writer {
    async fn put(&self, hash: &str, name: &str, body: &[u8]) {
        let r = self
            .c
            .put(format!("{}/sync/v3/files/{hash}", self.base))
            .bearer_auth(&self.token)
            .header("rm-filename", name)
            .header("x-goog-hash", goog_hash(body))
            .body(body.to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "{name}: {}", r.status());
    }

    /// Uploads every document and moves the root to the new index.
    async fn publish(&mut self, docs: &BTreeMap<String, Vec<(String, Vec<u8>)>>) -> String {
        let mut index = String::from("3\n");
        let mut index_hashes = Vec::new();
        for (id, files) in docs {
            let mut schema = String::from("3\n");
            let mut raw = Vec::new();
            let mut size = 0;
            for (name, body) in files {
                let h = sha(body);
                self.put(&h, name, body).await;
                schema.push_str(&format!("{h}:80000000:{name}:0:{}\n", body.len()));
                raw.extend(hex::decode(&h).unwrap());
                size += body.len();
            }
            let eh = sha(&raw);
            self.put(&eh, &format!("{id}.docSchema"), schema.as_bytes()).await;
            index.push_str(&format!("{eh}:80000000:{id}:{}:{size}\n", files.len()));
            index_hashes.extend(hex::decode(&eh).unwrap());
        }
        let root = sha(&index_hashes);
        self.put(&root, "root.docSchema", index.as_bytes()).await;
        let r = self
            .c
            .put(format!("{}/sync/v3/root", self.base))
            .bearer_auth(&self.token)
            .header("x-goog-hash", goog_hash(root.as_bytes()))
            .json(&json!({"hash": root, "generation": self.generation, "broadcast": true}))
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        self.generation = r.json::<Value>().await.unwrap()["generation"].as_i64().unwrap();
        root
    }
}

async fn paired(base: &url::Url, id: &str, desc: &str) -> Api {
    let c = reqwest::Client::new();
    let code: Value = c.post(base.join("/bench/v1/otc").unwrap()).send().await.unwrap().json().await.unwrap();
    let mut api = Api::new(Cloud::Bench(base.clone()), id.into(), None).unwrap();
    api.pair_as(code["code"].as_str().unwrap(), desc).await.unwrap();
    api.refresh_user_token().await.unwrap();
    api
}

fn meta(name: &str, kind: &str, parent: &str) -> Vec<u8> {
    json!({"visibleName": name, "type": kind, "parent": parent, "lastModified": "1764633600000", "createdTime": "1764633600000", "pinned": false})
        .to_string()
        .into_bytes()
}

fn read(lib: &Path, name: &str) -> Vec<u8> {
    std::fs::read(lib.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

#[tokio::test]
async fn download_mirrors_the_cloud() {
    let addr = rmbench::spawn("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-1", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-1", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    assert_eq!(user, "auth0|bench");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("sync-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut d = Downloader { t: Transport::new(desk.clone()).unwrap(), library: dir.join("library"), tree_file: dir.join("tree.json") };

    // A new account: nothing to fetch.
    let o = d.run(&user).await.unwrap();
    assert_eq!((o.root, o.files_fetched), (None, 0));

    let (doc, folder) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", folder)),
            (format!("{doc}/p1.rm"), b"page one".to_vec()),
        ],
    );
    docs.insert(folder.to_owned(), vec![(format!("{folder}.metadata"), meta("Folder", "CollectionType", ""))]);
    let root = w.publish(&docs).await;

    let o = d.run(&user).await.unwrap();
    assert_eq!((o.root.as_deref(), o.generation, o.entries_fetched, o.files_fetched), (Some(root.as_str()), 1, 2, 4));
    assert!(o.hash_mismatches.is_empty(), "{:?}", o.hash_mismatches);
    let lib = d.library.clone();
    assert_eq!(read(&lib, &format!("{doc}/p1.rm")), b"page one");
    let m: Value = serde_json::from_slice(&read(&lib, &format!("{folder}.metadata"))).unwrap();
    assert_eq!(m["visibleName"], "Folder");

    // Unchanged root: no file requests.
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.files_fetched, 0);

    // Change a page, drop the folder, add a document; and queue faults for the next run.
    let doc2 = "33333333-3333-4333-8333-333333333333";
    // Big enough that a transfer broken after 2000 bytes may resume (1024 bytes of progress).
    let edited: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    docs.get_mut(doc).unwrap()[2].1 = edited.clone();
    docs.remove(folder);
    docs.insert(doc2.to_owned(), vec![(format!("{doc2}.metadata"), meta("Second", "DocumentType", ""))]);
    w.publish(&docs).await;
    let c = reqwest::Client::new();
    let fault = |f: Value| c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&f).send();
    fault(json!({"path": "/sync/v4/root", "status": 429, "retryAfter": 1})).await.unwrap();
    // A bad crc on a blob is retried once; on a schema it fails the job (sync.md, x-goog-hash).
    let page = sha(&edited);
    fault(json!({"path": format!("/sync/v3/files/{page}"), "badCrc": true})).await.unwrap();
    fault(json!({"path": "/sync/v3/files/", "redirect": format!("http://localhost:{}", addr.port())})).await.unwrap();
    // Then the retried page comes back short and is resumed with a range request.
    fault(json!({"path": format!("/sync/v3/files/{page}"), "truncate": 2000})).await.unwrap();
    let mut d = Downloader { t: Transport::new(desk.clone()).unwrap(), library: lib.clone(), tree_file: dir.join("tree.json") };
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.generation, 2);
    assert_eq!(o.entries_removed, 1);
    assert!(o.hash_mismatches.is_empty());
    assert_eq!(read(&lib, &format!("{doc}/p1.rm")), edited);
    assert!(lib.join(format!("{doc2}.metadata")).exists());
    assert!(!lib.join(format!("{folder}.metadata")).exists(), "removed entry's files are gone");

    // The headers every sync request carries.
    let log: Vec<[String; 5]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    let ours: Vec<&[String; 5]> = log.iter().filter(|l| l[3] == d.t.sync_id).collect();
    assert!(!ours.is_empty());
    assert!(uuid_without_braces(&d.t.sync_id));
    assert!(ours.iter().all(|l| l[4] == "0"), "rm-batch-number 0");
    assert!(ours.iter().any(|l| l[1] == "/sync/v4/root" && l[2] == "roothash"));
    assert!(ours.iter().any(|l| l[2] == "root.docSchema"));
    assert!(ours.iter().any(|l| l[2] == format!("{doc}.docSchema")));
    let page_requests = ours.iter().filter(|l| l[2] == format!("{doc}/p1.rm")).count();
    assert_eq!(page_requests, 3, "bad crc, retry broken at 2000 bytes, range resume");
    let root_requests = ours.iter().filter(|l| l[1] == "/sync/v4/root").count();
    assert_eq!(root_requests, 2, "429 then the retry");

    // Another user's tree is not reused: the library is cleared and fetched again.
    let o = d.run("auth0|someone-else").await.unwrap();
    assert_eq!(o.entries_fetched, 2);

    // A break before 1024 bytes of progress is not resumed: the run fails, the next one works.
    let small = "55555555-5555-4555-8555-555555555555";
    docs.insert(small.to_owned(), vec![(format!("{small}/p.rm"), b"tiny page".to_vec())]);
    w.publish(&docs).await;
    fault(json!({"path": format!("/sync/v3/files/{}", sha(b"tiny page")), "truncate": 3})).await.unwrap();
    let e = d.run("auth0|someone-else").await.unwrap_err();
    assert!(format!("{e:#}").contains("Incomplete response with no more retries"), "{e:#}");
    let o = d.run("auth0|someone-else").await.unwrap();
    assert_eq!(read(&lib, &format!("{small}/p.rm")), b"tiny page");
    assert!(o.files_fetched >= 1);
    std::fs::remove_dir_all(&dir).ok();
}

fn uuid_without_braces(s: &str) -> bool {
    s.len() == 36 && !s.contains('{') && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// A tablet's broadcast root update reaches the desktop as SyncComplete on its notifications
/// socket; the engine forwards it and the sync task runs again.
#[tokio::test]
async fn sync_complete_triggers_a_sync() {
    use rmclient::engine::{self, Event};
    use rmclient::sync::service;
    let addr = rmbench::spawn("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-2", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-2", "desktop-windows").await;
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("sync-kick-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();

    let (ctx, crx) = tokio::sync::mpsc::unbounded_channel();
    let (etx, mut erx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(engine::run(desk.clone(), engine::SharedFb::default(), crx, etx));
    let (ktx, krx) = tokio::sync::mpsc::unbounded_channel();
    let (stx, mut srx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(service(desk.clone(), dir.clone(), krx, move |s| {
        stx.send(s).ok();
    }));
    let o = next_done(&mut srx).await;
    assert_eq!(o.root, None, "startup sync of an empty account");
    // Give the engine's socket time to connect before the broadcast.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let id = "44444444-4444-4444-8444-444444444444";
    let mut docs = BTreeMap::new();
    docs.insert(id.to_owned(), vec![(format!("{id}.metadata"), meta("From tablet", "DocumentType", ""))]);
    w.publish(&docs).await;
    let e = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(Event::SyncComplete) = erx.recv().await {
                return;
            }
        }
    })
    .await;
    assert!(e.is_ok(), "SyncComplete reached the engine");
    ktx.send(()).unwrap();
    let o = next_done(&mut srx).await;
    assert_eq!(o.entries_fetched, 1);
    let entries = rmclient::library::load(&dir.join("library"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "From tablet");
    ctx.send(engine::Cmd::Stop).ok();
    std::fs::remove_dir_all(&dir).ok();
}

async fn next_done(srx: &mut tokio::sync::mpsc::UnboundedReceiver<rmclient::sync::Status>) -> rmclient::sync::Outcome {
    use rmclient::sync::Status;
    let fut = async {
        loop {
            match srx.recv().await.unwrap() {
                Status::Done(o) => return o,
                Status::Failed(e) => panic!("{e}"),
                Status::Syncing => {}
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), fut).await.expect("sync run timed out")
}
