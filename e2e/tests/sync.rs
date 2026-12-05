//! Sync against the bench: a fake tablet writes a v3 tree the way sync.md says the clients do,
//! then rmclient mirrors it, keeps up with changes and survives the bench's faults (bad crc,
//! 429 with Retry-After, a redirect to another host, a short body), and uploads local edits
//! with ResolveTree's rules (upload, download, conflict, removal, a 412 restart).
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rmclient::api::{Api, Cloud};
use rmclient::sync::{Syncer, Transport, goog_hash};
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
        self.publish_with(docs, None).await
    }

    /// As publish, with the root line of `bad_size` one byte too large.
    async fn publish_with(&mut self, docs: &BTreeMap<String, Vec<(String, Vec<u8>)>>, bad_size: Option<&str>) -> String {
        self.publish_skewed(docs, bad_size, None).await
    }

    /// `bad_file`: that file's size in its entry schema is one byte too many, and so is the
    /// entry's size in the root, so only the per-file record is off.
    async fn publish_skewed(&mut self, docs: &BTreeMap<String, Vec<(String, Vec<u8>)>>, bad_size: Option<&str>, bad_file: Option<&str>) -> String {
        self.publish_full(docs, bad_size, bad_file, None).await
    }

    /// `foreign`: that entry's schema is stored and listed under the sha256 of its text, not the
    /// v3 hash of its children, as a writer that hashes differently would leave it.
    async fn publish_full(&mut self, docs: &BTreeMap<String, Vec<(String, Vec<u8>)>>, bad_size: Option<&str>, bad_file: Option<&str>, foreign: Option<&str>) -> String {
        // Someone else (rmclient) may have moved the root since.
        let cur = self.c.get(format!("{}/sync/v4/root", self.base)).bearer_auth(&self.token).send().await.unwrap();
        if cur.status().is_success() {
            self.generation = cur.json::<Value>().await.unwrap()["generation"].as_i64().unwrap();
        }
        let mut index = String::from("3\n");
        let mut index_hashes = Vec::new();
        for (id, files) in docs {
            let mut schema = String::from("3\n");
            let mut raw = Vec::new();
            let mut size = 0;
            // Name order, as every node keeps its children (the tablet's code is the app's).
            let mut files: Vec<&(String, Vec<u8>)> = files.iter().collect();
            files.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, body) in files.iter().map(|f| (&f.0, &f.1)) {
                let h = sha(body);
                self.put(&h, name, body).await;
                let len = body.len() + usize::from(bad_file == Some(name.as_str()));
                schema.push_str(&format!("{h}:80000000:{name}:0:{len}\n"));
                raw.extend(hex::decode(&h).unwrap());
                size += len;
            }
            let eh = if foreign == Some(id.as_str()) { sha(schema.as_bytes()) } else { sha(&raw) };
            self.put(&eh, &format!("{id}.docSchema"), schema.as_bytes()).await;
            let size = size + usize::from(bad_size == Some(id.as_str()));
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
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-1", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-1", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    assert_eq!(user, "auth0|bench");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("sync-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: dir.join("library"), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };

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
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: lib.clone(), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.generation, 2);
    assert_eq!(o.entries_removed, 1);
    assert!(o.hash_mismatches.is_empty());
    assert_eq!(read(&lib, &format!("{doc}/p1.rm")), edited);
    assert!(lib.join(format!("{doc2}.metadata")).exists());
    assert!(!lib.join(format!("{folder}.metadata")).exists(), "removed entry's files are gone");

    // The headers every sync request carries.
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    let ours: Vec<&[String; 6]> = log.iter().filter(|l| l[3] == d.t.sync_id).collect();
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
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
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
    tokio::spawn(service(desk.clone(), dir.clone(), Some(rmclient::sync::Request::default()), krx, move |s| {
        stx.send(s).ok();
    }));
    let (o, _) = next_done(&mut srx).await;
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
    ktx.send(rmclient::sync::Request::default()).unwrap();
    let (o, counts) = next_done(&mut srx).await;
    assert_eq!(o.entries_fetched, 1);
    // The service hands the run's progressCounts on before its end.
    assert_eq!(counts.last().map(|c| (c.transferred, c.scheduled)), Some((1, 1)), "{counts:?}");
    let entries = rmclient::library::load(&dir.join("library"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "From tablet");
    ctx.send(engine::Cmd::Stop).ok();
    std::fs::remove_dir_all(&dir).ok();
}

/// The next run's outcome, with the progressCounts sent during it.
async fn next_done(srx: &mut tokio::sync::mpsc::UnboundedReceiver<rmclient::sync::Status>) -> (rmclient::sync::Outcome, Vec<rmclient::sync::Counts>) {
    use rmclient::sync::Status;
    let fut = async {
        let mut counts = Vec::new();
        loop {
            match srx.recv().await.unwrap() {
                Status::Done(o) => return (o, counts),
                Status::Failed { detail, .. } => panic!("{detail}"),
                Status::Syncing => counts.clear(),
                Status::Progress(c) => counts.push(c),
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), fut).await.expect("sync run timed out")
}

/// Local edits go up and another desktop reads them back; ResolveTree's cases each once.
#[tokio::test]
async fn local_edits_upload() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-2", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-a", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("upload-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let mut a = syncer("a");
    let lib = a.library.clone();

    let doc = "11111111-1111-4111-8111-111111111111";
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")), (format!("{doc}/p1.rm"), b"page one".to_vec())],
    );
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded), (3, 0));

    // Upload: rename the document, add a page and a folder.
    let renamed = meta("Renamed", "DocumentType", "");
    std::fs::write(lib.join(format!("{doc}.metadata")), &renamed).unwrap();
    std::fs::write(lib.join(format!("{doc}/p2.rm")), b"page two").unwrap();
    let folder = "22222222-2222-4222-8222-222222222222";
    let fmeta = meta("New folder", "CollectionType", "");
    std::fs::write(lib.join(format!("{folder}.metadata")), &fmeta).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded, o.generation), (3, 2, 2), "{o:?}");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.files_fetched, o.generation), (0, 0, 2), "nothing left to do");

    // Another desktop reads it all back.
    let mut b = syncer("b");
    let o = b.run(&user).await.unwrap();
    assert!(o.hash_mismatches.is_empty(), "{:?}", o.hash_mismatches);
    assert_eq!(read(&b.library, &format!("{doc}.metadata")), renamed);
    assert_eq!(read(&b.library, &format!("{doc}/p2.rm")), b"page two");
    assert_eq!(read(&b.library, &format!("{folder}.metadata")), fmeta);

    // The root PUT's x-goog-hash is over the hash string (the bench rejects anything else), and
    // the blobs went up before the schemas, the schemas before the root.
    let c = reqwest::Client::new();
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    let puts: Vec<&[String; 6]> = log.iter().filter(|l| l[0] == "PUT" && l[3] == a.t.sync_id).collect();
    let pos = |n: &str| puts.iter().position(|l| l[2] == n).unwrap_or_else(|| panic!("no PUT of {n}"));
    assert!(pos(&format!("{doc}/p2.rm")) < pos(&format!("{doc}.docSchema")));
    assert!(pos(&format!("{doc}.docSchema")) < pos("root.docSchema"));
    assert!(puts.iter().any(|l| l[1] == "/sync/v3/root"));

    // Download: the tablet changes the page; A has not touched it.
    let mut docs = BTreeMap::new();
    let files = |m: Vec<u8>, p1: &[u8]| {
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()),
            (format!("{doc}.metadata"), m),
            (format!("{doc}/p1.rm"), p1.to_vec()),
            (format!("{doc}/p2.rm"), b"page two".to_vec()),
        ]
    };
    docs.insert(doc.to_owned(), files(renamed.clone(), b"page one, tablet"));
    docs.insert(folder.to_owned(), vec![(format!("{folder}.metadata"), fmeta.clone())]);
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded), (1, 0), "{o:?}");
    assert_eq!(read(&lib, &format!("{doc}/p1.rm")), b"page one, tablet");

    // Conflict: both sides rename. As in the app, the server's .metadata wins: it replaces
    // ours, nothing is uploaded, and the next run is clean.
    docs.insert(doc.to_owned(), files(meta("Tablet name", "DocumentType", ""), b"page one, tablet"));
    w.publish(&docs).await;
    let mine = meta("Desktop name", "DocumentType", "");
    std::fs::write(lib.join(format!("{doc}.metadata")), &mine).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.conflicts, vec![format!("{doc}.metadata")], "{o:?}");
    assert_eq!((o.files_uploaded, o.files_fetched), (0, 1));
    let tablet_name = meta("Tablet name", "DocumentType", "");
    assert_eq!(read(&lib, &format!("{doc}.metadata")), tablet_name);
    let o = a.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    assert_eq!(o.files_uploaded, 0);

    // A page the tablet drops while it renames stays dropped: the entry is live on both sides,
    // so the removal is not turned into an upload.
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Tablet name 2", "DocumentType", "")),
            (format!("{doc}/p1.rm"), b"page one, tablet".to_vec()),
        ],
    );
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.files_uploaded, 0, "{o:?}");
    assert!(!lib.join(format!("{doc}/p2.rm")).exists());
    let tablet_name = meta("Tablet name 2", "DocumentType", "");

    // A page both sides added with different content (no previous record): the app compares
    // the pages' migration IDs (src/pageconflict.rs). Both at 1:1, as pages usually are, gives
    // no resolution: ours stays, the server's copy is left beside it as p3.rm.remote, and the
    // tree records the server's hash, so the next run sees only a local change and uploads
    // ours. The .remote copy never goes up (findFilesInEntry takes .rm and .json only).
    let fixture = |name: &str| std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/data/rm").join(name)).unwrap();
    let (desktop_p3, tablet_p3) = (fixture("Lines_v2.rm"), fixture("Lines_v2_updated.rm"));
    let with_id = |page: &[u8], counter: u64| {
        let mut f = rmclient::lines::File::read(page).unwrap();
        for b in &mut f.blocks {
            if let rmclient::lines::BlockBody::Conversion(c) = &mut b.body {
                c.id = Some(rmclient::lines::Id { author: 1, counter });
            }
        }
        f.write()
    };
    let p3 = format!("{doc}/p3.rm");
    std::fs::write(lib.join(&p3), &desktop_p3).unwrap();
    docs.get_mut(doc).unwrap().push((p3.clone(), tablet_p3.clone()));
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded, o.sync_again), (vec![p3.clone()], 0, false), "{o:?}");
    assert_eq!(read(&lib, &p3), desktop_p3);
    assert_eq!(read(&lib, &format!("{p3}.remote")), tablet_p3);
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded), (vec![], 1), "{o:?}");
    let o = a.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty() && o.files_uploaded == 0, "{o:?}");
    let mut d = syncer("d");
    d.run(&user).await.unwrap();
    assert_eq!(read(&d.library, &p3), desktop_p3);
    assert!(!d.library.join(format!("{p3}.remote")).exists());

    // The tablet's copy with a newer migration ID wins over ours at 1:1: it replaces ours, the
    // earlier .remote goes, nothing goes up, and the next run is clean.
    let newer = with_id(&tablet_p3, 2);
    std::fs::write(lib.join(&p3), &tablet_p3).unwrap();
    docs.get_mut(doc).unwrap().last_mut().unwrap().1 = newer.clone();
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded), (vec![p3.clone()], 0), "{o:?}");
    assert_eq!(read(&lib, &p3), newer);
    assert!(!lib.join(format!("{p3}.remote")).exists(), "a resolved conflict leaves no .remote");
    assert!(a.run(&user).await.unwrap().conflicts.is_empty());

    // Ours with the newer migration ID wins: the run records the server's copy and asks for
    // another, which uploads ours; then it is clean, and another desktop reads our bytes.
    let ours = with_id(&desktop_p3, 3);
    std::fs::write(lib.join(&p3), &ours).unwrap();
    docs.get_mut(doc).unwrap().last_mut().unwrap().1 = tablet_p3.clone();
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded, o.sync_again), (vec![p3.clone()], 0, true), "{o:?}");
    assert_eq!(read(&lib, &p3), ours);
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded, o.sync_again), (vec![], 1, false), "{o:?}");
    let o = a.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty() && o.files_uploaded == 0, "{o:?}");
    d.run(&user).await.unwrap();
    assert_eq!(read(&d.library, &p3), ours);
    docs.get_mut(doc).unwrap().last_mut().unwrap().1 = ours;

    // A .content changed on both sides is merged as the app merges it (content.rs): the tablet
    // sets a page's template while the desktop moves the page. The merged file keeps both and
    // goes up in the run asked for next; then it is clean.
    let content = |template: (&str, &str), idx: (&str, &str)| {
        serde_json::to_vec(&serde_json::json!({
            "formatVersion": 2,
            "fileType": "notebook",
            "cPages": {
                "uuids": [{"first": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "second": 1}, {"first": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "second": 2}],
                "pages": [
                    {"id": "p1", "idx": {"timestamp": idx.0, "value": idx.1}, "template": {"timestamp": template.0, "value": template.1}},
                    {"id": "p3", "idx": {"timestamp": "1:2", "value": "bb"}},
                ],
            },
        }))
        .unwrap()
    };
    docs.get_mut(doc).unwrap()[0].1 = content(("1:3", "Blank"), ("1:1", "ba"));
    w.publish(&docs).await;
    assert!(a.run(&user).await.unwrap().conflicts.is_empty());
    docs.get_mut(doc).unwrap()[0].1 = content(("1:10", "Grid"), ("1:1", "ba"));
    w.publish(&docs).await;
    std::fs::write(lib.join(format!("{doc}.content")), content(("1:3", "Blank"), ("2:11", "bc"))).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded, o.sync_again), (vec![format!("{doc}.content")], 0, true), "{o:?}");
    let merged: serde_json::Value = serde_json::from_slice(&read(&lib, &format!("{doc}.content"))).unwrap();
    let p1 = merged["cPages"]["pages"].as_array().unwrap().iter().find(|p| p["id"] == "p1").unwrap().clone();
    assert_eq!((p1["template"]["value"].as_str(), p1["idx"]["value"].as_str()), (Some("Grid"), Some("bc")), "{merged}");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.conflicts.clone(), o.files_uploaded), (vec![], 1), "{o:?}");
    let o = a.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty() && o.files_uploaded == 0, "{o:?}");
    let mut m = syncer("m");
    m.run(&user).await.unwrap();
    assert_eq!(read(&m.library, &format!("{doc}.content")), read(&lib, &format!("{doc}.content")));
    docs.get_mut(doc).unwrap()[0].1 = read(&lib, &format!("{doc}.content"));

    // Resources: one under page p1 comes down; one with no page (no zz.rm) is removed locally
    // (handleResolution case 4 leaves no final hash). The entry is then ForDownload |
    // ForLocalRemove, so it is rehashed without the orphan, but neither marker starts a schema
    // job: markSchemaViolatingEntries rolls it back and marks it ForceSchemaUpload, and the next
    // run sends its schema without the orphan, so the server drops it. The run after is clean.
    // Resource names are `<uuid>.<ext>`: the app's listing keeps no other (FUN_1408426e0).
    let img = "0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png";
    let (owned, orphan) = (format!("{doc}/p1/{img}"), format!("{doc}/zz/{img}"));
    docs.get_mut(doc).unwrap().push((owned.clone(), b"image".to_vec()));
    docs.get_mut(doc).unwrap().push((orphan.clone(), b"stray".to_vec()));
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded, o.schema_rollbacks.clone()), (1, 0, 0, vec![doc.to_string()]), "{o:?}");
    assert_eq!(read(&lib, &owned), b"image");
    assert!(!lib.join(&orphan).exists());
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 1), "{o:?}");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded), (0, 0, 0), "{o:?}");
    m.run(&user).await.unwrap();
    assert_eq!(read(&m.library, &owned), b"image");
    assert!(!m.library.join(&orphan).exists());
    docs.get_mut(doc).unwrap().retain(|(n, _)| *n != orphan);

    // A file findFilesInEntry does not scan (not .rm or .json, not a resource): the first run
    // downloads it, the next finds it missing from the local tree and drops it on the server,
    // as the app does. The copy on disk stays.
    let notes = format!("{doc}/notes.txt");
    docs.get_mut(doc).unwrap().push((notes.clone(), b"notes".to_vec()));
    w.publish(&docs).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded), (1, 0, 0), "{o:?}");
    assert_eq!(read(&lib, &notes), b"notes");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded), (0, 0, 1), "{o:?}");
    assert_eq!(read(&lib, &notes), b"notes");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded), (0, 0, 0), "{o:?}");
    let mut n = syncer("n");
    n.run(&user).await.unwrap();
    assert!(!n.library.join(&notes).exists(), "the server no longer lists it");
    docs.get_mut(doc).unwrap().retain(|(n, _)| *n != notes);

    // An emptied library (tree kept) is not a delete: no tombstones, so it all comes back and
    // the root does not move.
    let before = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json::<Vec<[String; 6]>>().await.unwrap().len();
    for f in std::fs::read_dir(&lib).unwrap().flatten() {
        let p = f.path();
        if p.is_dir() { std::fs::remove_dir_all(&p).unwrap() } else { std::fs::remove_file(&p).unwrap() }
    }
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_removed), (0, 0), "{o:?}");
    assert_eq!(read(&lib, &format!("{doc}.metadata")), tablet_name);
    assert_eq!(read(&lib, &format!("{folder}.metadata")), fmeta);
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    assert!(!log[before..].iter().any(|l| l[0] == "PUT"), "no writes after an emptied library");

    // Removal: delete the folder with its tombstone, as the app's delete does, with a 412 on
    // the first root PUT (another device got there first); the run starts over and succeeds,
    // and the tombstone is cleared.
    std::fs::remove_file(lib.join(format!("{folder}.metadata"))).unwrap();
    std::fs::write(lib.join(format!("{folder}.tombstone")), b"").unwrap();
    c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&json!({"path": "/sync/v3/root", "status": 412})).send().await.unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_removed, 1, "{o:?}");
    assert!(!lib.join(format!("{folder}.tombstone")).exists(), "tombstone cleared");
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    let root_puts = log.iter().filter(|l| l[0] == "PUT" && l[1] == "/sync/v3/root").count();
    assert!(root_puts >= 3, "first upload, the 412, the retry: {root_puts}");

    // checkAuthentication (FUN_14031f620): a 401 requeues the request with a new user token,
    // counted with the retries, so the fifth 401 in a row fails it as http::Error 4.
    let root_gets = |log: &[[String; 6]]| log.iter().filter(|l| l[0] == "GET" && l[1] == "/sync/v4/root").count();
    let before = root_gets(&c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json::<Vec<[String; 6]>>().await.unwrap());
    c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&json!({"path": "/sync/v4/root", "status": 401})).send().await.unwrap();
    a.run(&user).await.unwrap();
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    assert_eq!(root_gets(&log) - before, 2, "the 401 and its requeue");
    let before = root_gets(&log);
    c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&json!({"path": "/sync/v4/root", "status": 401, "times": 5})).send().await.unwrap();
    let e = a.run(&user).await.unwrap_err();
    assert!(format!("{e:#}").contains("Token failure"), "{e:#}");
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    assert_eq!(root_gets(&log) - before, 5, "four requeues, then the failure");
    let o = b.run(&user).await.unwrap();
    assert!(o.entries_removed >= 1);
    assert!(!b.library.join(format!("{folder}.metadata")).exists());
    assert_eq!(read(&b.library, &format!("{doc}.metadata")), tablet_name);

    // Entry files are findFilesInEntry's: .highlights/ goes up, .thumbnails/ and .local do
    // not. A permanent delete through the library edits then removes all of it on the server.
    let hl = "33333333-3333-4333-8333-333333333333";
    std::fs::write(lib.join(format!("{hl}.metadata")), meta("Highlighted", "DocumentType", "")).unwrap();
    std::fs::write(lib.join(format!("{hl}.content")), br#"{"fileType":"pdf"}"#).unwrap();
    std::fs::write(lib.join(format!("{hl}.local")), b"local only").unwrap();
    for (d, f) in [("highlights", "h.json"), ("thumbnails", "t.png")] {
        std::fs::create_dir_all(lib.join(format!("{hl}.{d}"))).unwrap();
        std::fs::write(lib.join(format!("{hl}.{d}/{f}")), b"x").unwrap();
    }
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.files_uploaded, 3, "metadata, content, highlight: {o:?}");
    b.run(&user).await.unwrap();
    assert!(b.library.join(format!("{hl}.highlights/h.json")).is_file());
    assert!(!b.library.join(format!("{hl}.thumbnails")).exists() && !b.library.join(format!("{hl}.local")).exists());
    use rmclient::library::{edit, load};
    edit::trash(&lib, &[hl.to_string()]).unwrap();
    edit::delete(&lib, &load(&lib), &[hl.to_string()]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_removed, 1, "{o:?}");
    b.run(&user).await.unwrap();
    assert!(!b.library.join(format!("{hl}.metadata")).exists() && !b.library.join(format!("{hl}.highlights")).exists());

    // The cloud moves to schema version 4: checkSchemaMigration rewrites every entry both sides
    // have as v4 (no file changes), with a v4 root index; then it is clean, and another client
    // reads the v4 schemas back.
    c.post(base.join("/bench/v1/sync/schema").unwrap()).json(&json!({"version": 4})).send().await.unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 1), "{o:?}");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 0), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.hash_mismatches.is_empty() && o.files_uploaded == 0 && o.entries_uploaded == 0, "{o:?}");
    let t = rmclient::sync::Tree::load(&b.tree_file, &user).0;
    assert_eq!((t.root_version, t.entries[doc].version), (4, 4));
    assert_eq!(read(&b.library, &format!("{doc}.metadata")), tablet_name);
    std::fs::remove_dir_all(&tmp).ok();
}

/// Blobs the cloud lost are uploaded again from the library (RequestMissingHashes, sync.md):
/// one the root reply announces through hasMissingHashes and GET /sync/v3/missing, and one only
/// a logout run's check-files finds. Each goes up with rm-recovered-missing-hash, its entry's
/// schema with it.
#[tokio::test]
async fn lost_blobs_are_uploaded_again() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-1", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-1", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("lost-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: dir.join("library"), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };

    let doc = "44444444-4444-4444-8444-444444444444";
    let (page, content) = (b"page one".to_vec(), br#"{"fileType":"notebook"}"#.to_vec());
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![(format!("{doc}.content"), content.clone()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")), (format!("{doc}/p1.rm"), page.clone())],
    );
    w.publish(&docs).await;
    assert_eq!(d.run(&user).await.unwrap().files_fetched, 3);

    let c = reqwest::Client::new();
    let recovered = || async { c.get(base.join("/bench/v1/sync/recovered").unwrap()).send().await.unwrap().json::<Vec<String>>().await.unwrap() };
    c.post(base.join("/bench/v1/sync/drop").unwrap()).json(&json!({"hash": sha(&page)})).send().await.unwrap();
    let o = d.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (1, 1), "{o:?}");
    assert_eq!(recovered().await, vec![sha(&page)]);
    let o = d.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 0), "nothing missing now: {o:?}");

    // Lost without notice: an ordinary run cannot tell, the logout run asks check-files.
    c.post(base.join("/bench/v1/sync/drop").unwrap()).json(&json!({"hash": sha(&content), "announce": false})).send().await.unwrap();
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.files_uploaded, 0, "{o:?}");
    let o = d.run_with(&user, &rmclient::sync::Request { logout: true, entries: vec![] }).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (1, 1), "{o:?}");
    assert_eq!(recovered().await, vec![sha(&page), sha(&content)]);
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    assert_eq!(log.iter().filter(|l| l[1] == "/sync/v3/check-files").count(), 1, "one entry, one job");

    // An entry sync sends no check-files: reason Archive only goes with the archive set, which
    // nothing fills on desktop (sync-cloud.md row 3). A silently lost blob stays lost until
    // logout.
    let meta_body = read(&d.library, &format!("{doc}.metadata"));
    c.post(base.join("/bench/v1/sync/drop").unwrap()).json(&json!({"hash": sha(&meta_body), "announce": false})).send().await.unwrap();
    let other = "55555555-5555-4555-8555-555555555555";
    let o = d.run_with(&user, &rmclient::sync::Request { logout: false, entries: vec![other.into(), doc.into()] }).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 0), "{o:?}");
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    assert_eq!(log.iter().filter(|l| l[1] == "/sync/v3/check-files").count(), 1, "still only the logout run's");
    std::fs::remove_dir_all(&dir).ok();
}

/// rm-parent-hash goes on a document's blob uploads only in Limited mode (`sync:fox`), and a
/// token with no sync scope does not sync at all (sync-cloud.md row 2).
#[tokio::test(flavor = "multi_thread")]
async fn parent_hash_follows_the_sync_scope() {
    for (scopes, expect) in [("sync:fox", true), ("sync:tortoise", false)] {
        let cfg = rmbench::Config { scopes: scopes.into(), ..Default::default() };
        let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", cfg).await.unwrap();
        let base = url::Url::parse(&format!("http://{addr}")).unwrap();
        let mut tablet_api = paired(&base, "SERIAL-P", "remarkable").await;
        let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
        let desk = paired(&base, "desk-p", "desktop-windows").await;
        let user = desk.user.as_ref().unwrap().user_id();
        let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("parent-{scopes}-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
        let doc = "11111111-1111-4111-8111-111111111111";
        let mut docs = BTreeMap::new();
        docs.insert(doc.to_owned(), vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", ""))]);
        w.publish(&docs).await;
        a.run(&user).await.unwrap();
        std::fs::create_dir_all(a.library.join(doc)).unwrap();
        std::fs::write(a.library.join(format!("{doc}/p2.rm")), b"page two").unwrap();
        a.run(&user).await.unwrap();
        let log: Vec<[String; 6]> = reqwest::Client::new().get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
        let put = log.iter().find(|l| l[0] == "PUT" && l[2] == format!("{doc}/p2.rm")).expect("page uploaded");
        assert_eq!(!put[5].is_empty(), expect, "{scopes}: {put:?}");
        std::fs::remove_dir_all(&tmp).ok();
    }

    let cfg = rmbench::Config { scopes: "sync:default".into(), ..Default::default() };
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", cfg).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let desk = paired(&base, "desk-n", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("nosync-{}", std::process::id()));
    let mut a = Syncer { t: Transport::new(desk).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    assert!(a.run(&user).await.is_err(), "no sync scope, no sync");
    std::fs::remove_dir_all(&tmp).ok();
}

/// deletedImmutableAction (docs/traces/sync-cloud.md row 8): a synced document's .pdf gone
/// locally is removed on the server with None (the default), downloaded again with ReDownload,
/// and leaves the entry as it was with Rollback.
#[tokio::test]
async fn a_missing_pdf_follows_deleted_immutable_action() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-3", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-p", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("immutable-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let c = reqwest::Client::new();
    let set = |a: &'static str| {
        let (c, u) = (c.clone(), base.join("/bench/v1/sync/schema").unwrap());
        async move { c.post(u).json(&serde_json::json!({"deletedImmutableAction": a})).send().await.unwrap() }
    };
    let doc = "33333333-3333-4333-8333-333333333333";
    let pdf = format!("{doc}.pdf");
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![(format!("{doc}.content"), br#"{"fileType":"pdf"}"#.to_vec()), (format!("{doc}.metadata"), meta("Paper", "DocumentType", "")), (pdf.clone(), b"%PDF-1.7".to_vec())],
    );
    w.publish(&docs).await;

    // ReDownload (sent in any case): the file comes back, nothing goes up.
    set("redownload").await;
    let mut a = syncer("a");
    a.run(&user).await.unwrap();
    std::fs::remove_file(a.library.join(&pdf)).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(read(&a.library, &pdf), b"%PDF-1.7");
    assert_eq!((o.files_fetched, o.files_uploaded), (1, 0), "{o:?}");

    // Rollback: the entry keeps its previous record, so nothing moves and the file stays gone.
    set("Rollback").await;
    std::fs::remove_file(a.library.join(&pdf)).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(!a.library.join(&pdf).exists());
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded), (0, 0, 0), "{o:?}");

    // None: an ordinary local delete, so the server loses the pdf too.
    set("None").await;
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 1, "{o:?}");
    let mut b = syncer("b");
    b.run(&user).await.unwrap();
    assert!(!b.library.join(&pdf).exists());
    assert!(b.library.join(format!("{doc}.metadata")).exists());
}

/// onEntryUpdate's thumbnail steps (thumbs::entry_updated): downloaded pages lose their
/// thumbnails, the cover page's is redrawn, and an EPUB whose `<id>.pdf` alone changed keeps
/// the thumbnails drawn from the old PDF, as the app does (document-open.md section 6).
#[tokio::test]
async fn downloaded_pages_drop_thumbnails_and_a_new_pdf_does_not() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-T", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-t", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("thumbs-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: dir.join("library"), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (doc, book) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
    let (p0, p1) = ("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
    let page = |id: &str, idx: &str| json!({"id": id, "idx": {"timestamp": "1:2", "value": idx}, "template": {"timestamp": "1:2", "value": "Blank"}});
    let content = json!({"fileType": "notebook", "formatVersion": 2, "cPages": {"pages": [page(p0, "ba"), page(p1, "bb")]}}).to_string();
    let book_content = r#"{"fileType":"epub","formatVersion":2,"cPages":{"pages":[{"id":"q0","idx":{"timestamp":"1:2","value":"ba"},"redir":{"timestamp":"1:2","value":0}}]}}"#;
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), content.into_bytes()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/{p0}.rm"), b"page zero".to_vec()),
            (format!("{doc}/{p1}.rm"), b"page one".to_vec()),
        ],
    );
    docs.insert(
        book.to_owned(),
        vec![
            (format!("{book}.content"), book_content.as_bytes().to_vec()),
            (format!("{book}.metadata"), meta("Book", "DocumentType", "")),
            (format!("{book}.pdf"), b"%PDF-1.7 first render".to_vec()),
        ],
    );
    w.publish(&docs).await;
    d.run(&user).await.unwrap();

    // Thumbnails drawn before the tablet's next changes.
    let lib = d.library.clone();
    let thumb = |id: &str, name: &str| lib.join(format!("{id}.thumbnails")).join(name);
    for (id, name) in [(doc, format!("{p0}.png")), (doc, format!("{p1}.png")), (book, "cover.png".into()), (book, "q0.png".into())] {
        std::fs::create_dir_all(thumb(id, "")).unwrap();
        std::fs::write(thumb(id, &name), b"old").unwrap();
    }

    // Both pages change; the book's `<id>.pdf` is rendered again (a formatting change on the
    // tablet) and nothing else of it changes.
    docs.get_mut(doc).unwrap()[2].1 = b"page zero, edited".to_vec();
    docs.get_mut(doc).unwrap()[3].1 = b"page one, edited".to_vec();
    docs.get_mut(book).unwrap()[2].1 = b"%PDF-1.7 second render".to_vec();
    w.publish(&docs).await;
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.files_fetched, 3, "{o:?}");
    assert_eq!(read(&lib, &format!("{book}.pdf")), b"%PDF-1.7 second render");
    assert!(!thumb(doc, &format!("{p1}.png")).exists(), "an updated page's thumbnail goes");
    // The open view's reload list: the notebook with both pages; the book reached
    // onEntryUpdate with no page.
    let pages_of = |id: &str| o.updated.iter().find(|(e, _)| e == id).map(|(_, p)| { let mut p = p.clone(); p.sort(); p });
    assert_eq!(pages_of(doc), Some(vec![p0.to_string(), p1.to_string()]));
    assert_eq!(pages_of(book), Some(vec![]));
    assert!(!lib.join(format!("{doc}.dirty")).exists(), "onEntryUpdate removed the dirty token");
    // The cover page (no cPages lastOpened register: page 0) is redrawn in place, off the sync
    // task.
    let cover = thumb(doc, &format!("{p0}.png"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::fs::read(&cover).ok().as_deref() == Some(b"old".as_slice()) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(std::fs::read(&cover).unwrap().starts_with(b"\x89PNG"), "the cover is drawn again");
    assert_eq!(std::fs::read(thumb(book, "cover.png")).unwrap(), b"old", "a new pdf leaves the cover");
    assert_eq!(std::fs::read(thumb(book, "q0.png")).unwrap(), b"old", "and the page thumbnails");
    std::fs::remove_dir_all(&dir).ok();
}

/// onPathsDeleted: a page the tablet deleted loses its thumbnail when the run finishes,
/// the cover page's stays, and a page removed with the cover's file gone has the cover
/// drawn again.
#[tokio::test]
async fn deleted_pages_drop_their_thumbnails() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-TD", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-td", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("thumbs-del-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: dir.join("library"), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "33333333-3333-4333-8333-333333333333";
    let (p0, p1, p2) = ("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "cccccccc-cccc-4ccc-8ccc-cccccccccccc");
    let page = |id: &str, idx: &str| json!({"id": id, "idx": {"timestamp": "1:2", "value": idx}, "template": {"timestamp": "1:2", "value": "Blank"}});
    // The cover is the cPages lastOpened page, p1.
    let content = |pages: Vec<serde_json::Value>| json!({"fileType": "notebook", "formatVersion": 2, "cPages": {"lastOpened": {"timestamp": "1:3", "value": p1}, "pages": pages}}).to_string().into_bytes();
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), content(vec![page(p0, "ba"), page(p1, "bb"), page(p2, "bc")])),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/{p0}.rm"), b"page zero".to_vec()),
            (format!("{doc}/{p1}.rm"), b"page one".to_vec()),
            (format!("{doc}/{p2}.rm"), b"page two".to_vec()),
        ],
    );
    w.publish(&docs).await;
    d.run(&user).await.unwrap();
    let lib = d.library.clone();
    let thumb = |p: &str| lib.join(format!("{doc}.thumbnails")).join(format!("{p}.png"));
    std::fs::create_dir_all(lib.join(format!("{doc}.thumbnails"))).unwrap();
    for p in [p0, p1, p2] {
        std::fs::write(thumb(p), b"old").unwrap();
    }

    // The tablet deletes p2: its file goes from the entry and the content drops it.
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), content(vec![page(p0, "ba"), page(p1, "bb")])),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/{p0}.rm"), b"page zero".to_vec()),
            (format!("{doc}/{p1}.rm"), b"page one".to_vec()),
        ],
    );
    w.publish(&docs).await;
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.deleted, vec![(doc.to_string(), vec![format!("{doc}/{p2}.rm")])], "{o:?}");
    assert!(!lib.join(doc).join(format!("{p2}.rm")).exists());
    assert!(!thumb(p2).exists(), "the deleted page's thumbnail goes");
    assert_eq!(std::fs::read(thumb(p0)).unwrap(), b"old", "a page left alone keeps its thumbnail");
    assert_eq!(std::fs::read(thumb(p1)).unwrap(), b"old", "and so does the cover");
    std::fs::remove_dir_all(&dir).ok();
}

/// A conflicted page is an updated page (maybeTransfersFinished lists the node path beside its
/// `.remote` target): its thumbnail goes like a downloaded one's, and the open view reloads it.
#[tokio::test]
async fn a_conflicted_page_drops_its_thumbnail() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-TC", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-tc", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("thumbs-conf-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: dir.join("library"), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "44444444-4444-4444-8444-444444444444";
    let (p0, p1) = ("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
    let page = |id: &str, idx: &str| json!({"id": id, "idx": {"timestamp": "1:2", "value": idx}, "template": {"timestamp": "1:2", "value": "Blank"}});
    let content = json!({"fileType": "notebook", "formatVersion": 2, "cPages": {"pages": [page(p0, "ba"), page(p1, "bb")]}}).to_string();
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), content.into_bytes()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/{p0}.rm"), b"page zero".to_vec()),
        ],
    );
    w.publish(&docs).await;
    d.run(&user).await.unwrap();
    let lib = d.library.clone();
    let thumb = |p: &str| lib.join(format!("{doc}.thumbnails")).join(format!("{p}.png"));
    std::fs::create_dir_all(lib.join(format!("{doc}.thumbnails"))).unwrap();
    for p in [p0, p1] {
        std::fs::write(thumb(p), b"old").unwrap();
    }

    // Both sides write p1 with different content and no previous record: a conflict, left
    // unresolved at equal migration ids (ours stays, theirs lands as `.remote`).
    let fixture = |name: &str| std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/data/rm").join(name)).unwrap();
    let file = format!("{doc}/{p1}.rm");
    std::fs::write(lib.join(&file), fixture("Lines_v2.rm")).unwrap();
    docs.get_mut(doc).unwrap().push((file.clone(), fixture("Lines_v2_updated.rm")));
    w.publish(&docs).await;
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.conflicts, vec![file.clone()], "{o:?}");
    assert!(lib.join(format!("{file}.remote")).exists());
    assert_eq!(o.updated, vec![(doc.to_string(), vec![p1.to_string()])], "the open view's reload list");
    assert!(!thumb(p1).exists(), "the conflicted page's thumbnail goes");
    assert_eq!(std::fs::read(thumb(p0)).unwrap(), b"old", "the cover (page 0) is untouched");
    std::fs::remove_dir_all(&dir).ok();
}

/// checkSizeAndSetContentLengthRangeHeader (sync-cloud.md row 13): a redirect's
/// x-goog-content-length-range goes onto the redirected upload as received, one that does not
/// split into two parts is ignored, and a size outside the range refuses the redirect.
#[tokio::test]
async fn a_redirect_carries_its_content_length_range() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-G", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-g", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("range-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "66666666-6666-4666-8666-666666666666";
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", ""))]);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    std::fs::create_dir_all(a.library.join(doc)).unwrap();
    let c = reqwest::Client::new();
    let origin = format!("http://localhost:{}", addr.port());
    let fault = |f: Value| c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&f).send();
    let signed = || async { c.get(base.join("/bench/v1/sync/signed").unwrap()).send().await.unwrap().json::<Vec<String>>().await.unwrap() };
    for (n, (range, ok)) in [("0, 100000", true), ("abc", true), ("1,2", false)].into_iter().enumerate() {
        let body = format!("page {n} body");
        std::fs::write(a.library.join(format!("{doc}/p{n}.rm")), &body).unwrap();
        fault(json!({"path": format!("/sync/v3/files/{}", sha(body.as_bytes())), "redirect": origin, "range": range})).await.unwrap();
        let r = a.run(&user).await;
        assert_eq!(r.is_ok(), ok, "{range}: {r:?}");
        if !ok {
            assert!(format!("{:#}", r.unwrap_err()).contains("File size outside limits for upload"));
        }
    }
    assert_eq!(signed().await, ["0, 100000", ""], "as received; the invalid one is not sent");

    // An expired signature (FUN_14031f890): back to the original URL with auth, and the range
    // header the redirect set goes there too.
    let body = "page after expiry";
    std::fs::write(a.library.join(format!("{doc}/p9.rm")), body).unwrap();
    let h = sha(body.as_bytes());
    fault(json!({"path": format!("/sync/v3/files/{h}"), "redirect": origin, "range": "0, 100000"})).await.unwrap();
    fault(json!({"path": format!("/bench/v1/signed/sync/v3/files/{h}"), "expiredToken": true})).await.unwrap();
    a.run(&user).await.unwrap();
    let ranges: Vec<String> = c.get(base.join("/bench/v1/sync/ranges").unwrap()).send().await.unwrap().json().await.unwrap();
    assert_eq!(ranges.iter().filter(|r| *r == "0, 100000").count(), 1, "{ranges:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// beginEntry's stale resource check (sync-reports.md, StaleResourceMarker): a document with a
/// `.staleresources` file in its folder is rolled back, so a local change waits, and goes up
/// once the marker is gone.
#[tokio::test]
async fn a_stale_resource_marker_rolls_the_entry_back() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-S", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-s", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("stale-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "55555555-5555-4555-8555-555555555555";
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", ""))]);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    std::fs::create_dir_all(a.library.join(doc)).unwrap();
    std::fs::write(a.library.join(format!("{doc}/p2.rm")), b"page two").unwrap();
    std::fs::write(a.library.join(format!("{doc}/old.staleresources")), b"").unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 0), "{o:?}");
    let reports: Vec<serde_json::Value> = reqwest::Client::new().get(base.join("/bench/v1/sync/reports").unwrap()).send().await.unwrap().json().await.unwrap();
    let text = serde_json::to_string(&reports).unwrap();
    assert!(text.contains("Document has stale resources and will be rolled back"), "{text}");
    // The server did not change the entry, so the saved root rehashed from the saved records is
    // the server's, and the next run can reuse the saved tree.
    let root: Value = reqwest::Client::new().get(base.join("/sync/v4/root").unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().json().await.unwrap();
    let tree: Value = serde_json::from_slice(&std::fs::read(&a.tree_file).unwrap()).unwrap();
    assert_eq!(tree["root"], root["hash"]);

    std::fs::remove_file(a.library.join(format!("{doc}/old.staleresources"))).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 1, "{o:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// EntryLocker::tryLockChecked (FUN_14026eb70): an entry with `<id>.failure` beside its
/// `.metadata` is not locked, so beginEntry rolls it back: its local edit waits, with no report,
/// until the failure file goes.
#[tokio::test]
async fn a_failure_file_keeps_the_entry_unlocked() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-L", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-l", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("failure-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "56565656-5656-4565-8565-565656565656";
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", ""))]);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    std::fs::create_dir_all(a.library.join(doc)).unwrap();
    std::fs::write(a.library.join(format!("{doc}/p2.rm")), b"page two").unwrap();
    std::fs::write(a.library.join(format!("{doc}.failure")), "Entry has unresolved conflict").unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (0, 0), "{o:?}");

    std::fs::remove_file(a.library.join(format!("{doc}.failure"))).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.entries_uploaded), (1, 1), "{o:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// A rolled-back entry the tablet changed since the last run (FUN_1402ba7b0, FUN_140284790):
/// the root lists the server's new hash, the saved tree keeps the previous record and the saved
/// root is rehashed from it, so the run after the lock goes reads the server's record and
/// downloads the change. `failure` picks the lock (`.failure`) or the stale marker; `other_edit`
/// whether another entry's local edit makes the run upload a root.
async fn rollback_keeps_the_servers_change(tag: &str, failure: bool, other_edit: bool) {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, &format!("SERIAL-{tag}"), "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, &format!("desk-{tag}"), "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rollback-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (doc, other) = ("57575757-5757-4575-8575-575757575757", "58585858-5858-4585-8585-585858585858");
    let files = |name: &str| vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta(name, "DocumentType", ""))];
    let entry_hash = |f: &[(String, Vec<u8>)]| sha(&f.iter().flat_map(|(_, b)| hex::decode(sha(b)).unwrap()).collect::<Vec<u8>>());
    let (old, new) = (entry_hash(&files("Notes")), entry_hash(&files("Renamed")));
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), files("Notes"));
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other", "DocumentType", ""))]);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();

    // The tablet renames doc; locally doc is locked out of this run.
    docs.insert(doc.to_owned(), files("Renamed"));
    let tablet_root = w.publish(&docs).await;
    let marker = if failure { format!("{doc}.failure") } else { format!("{doc}/old.staleresources") };
    std::fs::create_dir_all(a.library.join(doc)).unwrap();
    std::fs::write(a.library.join(&marker), b"").unwrap();
    if other_edit {
        std::fs::write(a.library.join(format!("{other}.metadata")), meta("Other edited", "DocumentType", "")).unwrap();
    }
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.files_fetched, 0, "{tag}: doc is rolled back, nothing fetched: {o:?}");
    assert_eq!((o.files_uploaded, o.entries_uploaded), if other_edit { (1, 1) } else { (0, 0) }, "{tag}: {o:?}");
    let c = reqwest::Client::new();
    let root: Value = c.get(base.join("/sync/v4/root").unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().json().await.unwrap();
    let root = root["hash"].as_str().unwrap().to_owned();
    if other_edit {
        assert_ne!(root, tablet_root, "{tag}: a root went up");
    } else {
        assert_eq!(root, tablet_root, "{tag}: nothing to send, the tablet's root stays");
    }
    let listing = c.get(base.join(&format!("/sync/v3/files/{root}")).unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().text().await.unwrap();
    assert!(listing.lines().any(|l| l.starts_with(&format!("{new}:")) && l.contains(doc)), "{tag}: the root keeps the server's change: {listing}");
    assert!(!listing.contains(&old), "{tag}: {listing}");
    let tree: Value = serde_json::from_slice(&std::fs::read(&a.tree_file).unwrap()).unwrap();
    assert_eq!(tree["entries"][doc]["hash"], old.as_str(), "{tag}: the saved tree keeps the previous record");
    assert_ne!(tree["root"], root.as_str(), "{tag}: the saved root is the hash of the saved records");
    assert_eq!(read(&a.library, &format!("{doc}.metadata")), meta("Notes", "DocumentType", ""));

    // The lock goes: the next run reads doc's schema and downloads the rename.
    std::fs::remove_file(a.library.join(&marker)).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_fetched, o.files_uploaded, o.entries_uploaded), (1, 0, 0), "{tag}: {o:?}");
    assert_eq!(read(&a.library, &format!("{doc}.metadata")), meta("Renamed", "DocumentType", ""));
    let after: Value = c.get(base.join("/sync/v4/root").unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().json().await.unwrap();
    assert_eq!(after["hash"], root.as_str(), "{tag}: nothing left to send");
    std::fs::remove_dir_all(&tmp).ok();
}

#[tokio::test]
async fn a_locked_entry_keeps_the_servers_change_in_an_uploaded_root() {
    rollback_keeps_the_servers_change("RU", true, true).await;
}

#[tokio::test]
async fn a_stale_entry_keeps_the_servers_change_with_no_root_upload() {
    rollback_keeps_the_servers_change("RN", false, false).await;
}

/// onEntrySchemaMissing (docs/app/sync-reports.md, SchemaMissing): a 404 on an
/// entry schema reports SchemaMissing; with a previous record the entry goes up whole as a local
/// one (SchemaReupload) and the run goes on, without one the run fails.
#[tokio::test]
async fn a_missing_entry_schema_reuploads_or_fails() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-M", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-m", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("missing-schema-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "88888888-8888-4888-8888-888888888888";
    let files = |name: &str| vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta(name, "DocumentType", ""))];
    let entry_hash = |f: &[(String, Vec<u8>)]| sha(&f.iter().flat_map(|(_, b)| hex::decode(sha(b)).unwrap()).collect::<Vec<u8>>());
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), files("Notes"));
    w.publish(&docs).await;
    a.run(&user).await.unwrap();

    // The tablet renames it, and its new schema answers 404.
    docs.insert(doc.to_owned(), files("Renamed"));
    w.publish(&docs).await;
    let c = reqwest::Client::new();
    let fault = |f: Value| c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&f).send();
    fault(json!({"path": format!("/sync/v3/files/{}", entry_hash(&files("Renamed"))), "status": 404})).await.unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 1, "the local entry goes up whole: {o:?}");
    let reports: Vec<Value> = c.get(base.join("/bench/v1/sync/reports").unwrap()).send().await.unwrap().json().await.unwrap();
    let text = serde_json::to_string(&reports).unwrap();
    assert!(text.contains("syncerror:SchemaMissing") && text.contains("Forced reupload of schema (previous="), "{text}");

    // A new entry with no previous record: the run fails.
    let other = "99999999-9999-4999-8999-999999999999";
    let of = vec![(format!("{other}.metadata"), meta("Other", "DocumentType", ""))];
    docs.insert(other.to_owned(), of.clone());
    w.publish(&docs).await;
    fault(json!({"path": format!("/sync/v3/files/{}", entry_hash(&of)), "status": 404})).await.unwrap();
    assert!(a.run(&user).await.is_err());
    std::fs::remove_dir_all(&tmp).ok();
}

/// checkSchemaDownloadNeeded (ISSUES.md, Sync): a root line with the previous tree's hash but
/// another size marks the entry ForceSchemaUpload, so its schema and the root go up again with
/// the right size.
#[tokio::test]
async fn a_size_mismatch_forces_a_schema_upload() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-Z", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-z", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("size-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (doc, other) = ("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), vec![(format!("{doc}.metadata"), meta("Sized", "DocumentType", ""))]);
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other", "DocumentType", ""))]);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();

    // Another entry moves the root; doc's line keeps its hash with a wrong size.
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other 2", "DocumentType", ""))]);
    w.publish_with(&docs, Some(doc)).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 1, "doc's schema goes up again: {o:?}");
    let c = reqwest::Client::new();
    let root: Value = c.get(base.join("/sync/v4/root").unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().json().await.unwrap();
    let index = c.get(base.join(&format!("/sync/v3/files/{}", root["hash"].as_str().unwrap())).unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().text().await.unwrap();
    let size = meta("Sized", "DocumentType", "").len();
    assert!(index.lines().any(|l| l.contains(doc) && l.ends_with(&format!(":{size}"))), "{index}");
    // And it settles: the next run sends nothing.
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 0, "{o:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// markSchemaViolatingEntries (FUN_1402863d0): an entry whose server hash is not the one the
/// app's writer gives its files, with nothing to upload, is rolled back when the root goes up,
/// reported (SchemaMismatchCount on ".", SchemaHashMismatch on the entry) and marked
/// ForceSchemaUpload, so the next run sends its schema. The root that goes up lists it at the
/// server's hash and, unlike the app's (UX-FIX in sync.rs), is named by the hash of that listing.
#[tokio::test]
async fn a_foreign_entry_hash_is_rolled_back_then_reuploaded() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-V", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-v", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("violate-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (doc, other) = ("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee", "ffffffff-ffff-4fff-8fff-ffffffffffff");
    let file = format!("{doc}.metadata");
    let body = meta("Foreign", "DocumentType", "");
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), vec![(file.clone(), body.clone())]);
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other", "DocumentType", ""))]);
    let foreign = sha(format!("3\n{}:80000000:{file}:0:{}\n", sha(&body), body.len()).as_bytes());
    let ours = sha(&hex::decode(sha(&body)).unwrap());
    let c = reqwest::Client::new();
    let reports = || async {
        let r: Vec<Value> = reqwest::Client::new().get(base.join("/bench/v1/sync/reports").unwrap()).send().await.unwrap().json().await.unwrap();
        serde_json::to_string(&r).unwrap()
    };
    let token = w.token.clone();
    let index = || async {
        let root: Value = c.get(base.join("/sync/v4/root").unwrap()).bearer_auth(token.as_str()).send().await.unwrap().json().await.unwrap();
        let hash = root["hash"].as_str().unwrap().to_owned();
        let text = c.get(base.join(&format!("/sync/v3/files/{hash}")).unwrap()).bearer_auth(token.as_str()).send().await.unwrap().text().await.unwrap();
        (hash, text)
    };
    // Run 1 downloads the entry: exactly ForDownload takes the server's final, nothing to say.
    w.publish_full(&docs, None, None, Some(doc)).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.entries_uploaded, o.schema_rollbacks.len()), (0, 0), "{o:?}");
    assert!(!reports().await.contains("SchemaHashMismatch"));

    // Run 2: another entry moves the root; doc's file is Either, so its final is the local hash,
    // which is not the server's, and no schema job runs.
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other 2", "DocumentType", ""))]);
    w.publish_full(&docs, None, None, Some(doc)).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.entries_uploaded, o.files_uploaded, o.schema_rollbacks.clone()), (0, 0, vec![doc.to_string()]), "{o:?}");
    let text = reports().await;
    assert!(text.contains("SchemaMismatchCount") && text.contains("1 entry node(s) mismatch between server and final without schema upload"), "{text}");
    assert!(text.contains(&format!("final=SchemaVersion::hashOfHashesV3:{ours}, server=SchemaVersion::hashOfHashesV3:{foreign}")), "{text}");
    let (hash, listing) = index().await;
    assert!(listing.lines().any(|l| l.starts_with(&format!("{foreign}:")) && l.contains(doc)), "rolled back to the server's hash: {listing}");
    let raw: Vec<u8> = listing.lines().skip(1).filter(|l| !l.is_empty()).flat_map(|l| hex::decode(&l[..64]).unwrap()).collect();
    assert_eq!(hash, sha(&raw), "the root is named by the hash of its listing");
    let tree: Value = serde_json::from_slice(&std::fs::read(tmp.join("tree.json")).unwrap()).unwrap();
    assert_eq!(tree["entries"][doc]["force_schema"], true, "ForceSchemaUpload is saved");

    // Run 3: the saved mark sends the schema; the root lists our hash.
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.entries_uploaded, o.files_uploaded, o.schema_rollbacks.len()), (1, 0, 0), "{o:?}");
    let (_, listing) = index().await;
    assert!(listing.lines().any(|l| l.starts_with(&format!("{ours}:")) && l.contains(doc)), "{listing}");
    assert_eq!(reports().await.matches("SchemaHashMismatch").count(), text.matches("SchemaHashMismatch").count());
    let tree: Value = serde_json::from_slice(&std::fs::read(tmp.join("tree.json")).unwrap()).unwrap();
    assert!(tree["entries"][doc].get("force_schema").is_none(), "the mark is gone");

    // Run 4 settles.
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.entries_uploaded, o.schema_rollbacks.len()), (0, 0), "{o:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// handleResolution's size fix-up (FUN_1402b9210): a file whose hash matches the server's but
/// whose recorded size does not takes the size on disk, with SchemaMismatchSize, and its entry's
/// schema goes up again; the file does not.
#[tokio::test]
async fn a_file_size_mismatch_is_fixed_in_the_schema() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-F", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-f", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fsize-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (doc, other) = ("cccccccc-cccc-4ccc-8ccc-cccccccccccc", "dddddddd-dddd-4ddd-8ddd-dddddddddddd");
    let file = format!("{doc}.metadata");
    let body = meta("Sized", "DocumentType", "");
    let mut docs = BTreeMap::new();
    docs.insert(doc.to_owned(), vec![(file.clone(), body.clone())]);
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other", "DocumentType", ""))]);
    // Run 1 downloads the file: resolution Download, no fix.
    w.publish_skewed(&docs, None, Some(&file)).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 0, "{o:?}");
    // Run 2: another entry moves the root; the file is Either with sizes that differ.
    docs.insert(other.to_owned(), vec![(format!("{other}.metadata"), meta("Other 2", "DocumentType", ""))]);
    w.publish_skewed(&docs, None, Some(&file)).await;
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.entries_uploaded, o.files_uploaded), (1, 0), "the schema goes up, the file does not: {o:?}");
    let c = reqwest::Client::new();
    let reports: Vec<Value> = c.get(base.join("/bench/v1/sync/reports").unwrap()).send().await.unwrap().json().await.unwrap();
    let text = serde_json::to_string(&reports).unwrap();
    assert!(text.contains("SchemaMismatchSize") && text.contains(&format!("forced={}", body.len())), "{text}");
    let root: Value = c.get(base.join("/sync/v4/root").unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().json().await.unwrap();
    let index = c.get(base.join(&format!("/sync/v3/files/{}", root["hash"].as_str().unwrap())).unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().text().await.unwrap();
    let line = index.lines().find(|l| l.contains(doc)).unwrap().to_owned();
    let schema = c.get(base.join(&format!("/sync/v3/files/{}", line.split(':').next().unwrap())).unwrap()).bearer_auth(w.token.as_str()).send().await.unwrap().text().await.unwrap();
    assert!(schema.lines().any(|l| l.ends_with(&format!("{file}:0:{}", body.len()))), "{schema}");
    // And it settles.
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.entries_uploaded, 0, "{o:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// beginEntry's page-folder tombstones (../cloud/docs/api/sync.md, Tombstones): they stay out
/// of the tree; one for a resource the server lacks is deleted, one for a resource the server
/// has stays until that resource is removed.
#[tokio::test]
async fn page_folder_tombstones_follow_begin_entry() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-T", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-t", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("tomb-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "77777777-7777-4777-8777-777777777777";
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/p.rm"), b"page".to_vec()),
            (format!("{doc}/p/aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png"), b"image a".to_vec()),
            (format!("{doc}/p/bbbbbbbb-0a3e-4c47-9a36-3a1ae8a3a6d1.png"), b"image b".to_vec()),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    let lib = a.library.clone();
    let path = |n: &str| lib.join(format!("{doc}/p/{n}"));
    assert!(path("aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png").is_file() && path("bbbbbbbb-0a3e-4c47-9a36-3a1ae8a3a6d1.png").is_file());
    std::fs::write(path("cccccccc-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone"), b"").unwrap();
    std::fs::write(path("bbbbbbbb-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone"), b"").unwrap();
    std::fs::remove_file(path("aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png")).unwrap();
    std::fs::write(path("aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone"), b"").unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(!path("cccccccc-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone").exists(), "no server copy: deleted");
    assert!(path("bbbbbbbb-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone").exists(), "the server has b.png: kept");
    assert!(!path("aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone").exists(), "aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png removed on the server, its tombstone cleared");
    assert_eq!(o.files_uploaded, 0, "no tombstone goes up: {o:?}");
    let o = a.run(&user).await.unwrap();
    assert!(!path("aaaaaaaa-0a3e-4c47-9a36-3a1ae8a3a6d1.png").exists(), "not downloaded again: {o:?}");
    assert!(path("bbbbbbbb-0a3e-4c47-9a36-3a1ae8a3a6d1.png").is_file());
    std::fs::remove_dir_all(&tmp).ok();
}

/// The resource rules that follow the page (agent trace of checkImageDeletion FUN_1402b7780,
/// checkServerOverride and softDeleteEntryResources FUN_1402745d0; page-edits.md 10):
/// - an image deleted locally with no tombstone comes back, reports ImmutableFileDeleted and
///   marks its page stale, so later runs roll the document back;
/// - a page deleted locally (its .rm and folder gone, no tombstones) takes its images off the
///   server with it;
/// - an image the server dropped is soft-deleted: the file stays with a `.deleted` beside it
///   and drops out of the local tree.
#[tokio::test]
async fn resource_removals_follow_the_page() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-R", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-rr", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("resrm-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |n: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(n), tree_file: tmp.join(format!("{n}.json")), reports: Default::default(), progress: Default::default() };
    let c = reqwest::Client::new();
    let reports = || {
        let (c, u) = (c.clone(), base.join("/bench/v1/sync/reports").unwrap());
        async move { c.get(u).send().await.unwrap().json::<Vec<serde_json::Value>>().await.unwrap() }
    };
    let (d1, d2, d3) = ("51111111-1111-4111-8111-111111111111", "52222222-2222-4222-8222-222222222222", "53333333-3333-4333-8333-333333333333");
    let img = "0b5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png";
    let doc = |d: &str| {
        vec![
            (format!("{d}.content"), br#"{"fileType":"notebook"}"#.to_vec()),
            (format!("{d}.metadata"), meta(d, "DocumentType", "")),
            (format!("{d}/p.rm"), b"page".to_vec()),
            (format!("{d}/p/{img}"), b"image".to_vec()),
        ]
    };
    let mut docs = BTreeMap::new();
    for d in [d1, d2, d3] {
        docs.insert(d.to_owned(), doc(d));
    }
    w.publish(&docs).await;
    let mut a = syncer("a");
    a.run(&user).await.unwrap();
    let lib = a.library.clone();
    let res = |d: &str| lib.join(format!("{d}/p/{img}"));
    assert!([d1, d2, d3].iter().all(|d| res(d).is_file()));
    let before = reports().await.len();

    // d1: the image goes with no tombstone; d2: the whole page goes, as deletePageFiles leaves it.
    std::fs::remove_file(res(d1)).unwrap();
    std::fs::remove_file(lib.join(format!("{d2}/p.rm"))).unwrap();
    std::fs::remove_dir_all(lib.join(format!("{d2}/p"))).unwrap();
    a.run(&user).await.unwrap();
    assert_eq!(read(&lib, &format!("{d1}/p/{img}")), b"image", "downloaded again");
    assert!(lib.join(format!("{d1}/p.staleresources")).is_file(), "the page is marked stale");
    let r = reports().await;
    let msgs: Vec<&serde_json::Value> = r[before..].iter().flat_map(|x| x["body"]["messages"].as_array().unwrap()).collect();
    let deleted: Vec<_> = msgs.iter().filter(|m| m["type"] == "syncerror:ImmutableFileDeleted").map(|m| (m["path"].as_str().unwrap(), m["detail"].as_str().unwrap())).collect();
    let p1 = format!("{d1}/p/{img}");
    assert_eq!(deleted, vec![(p1.as_str(), "Resource deleted without tombstone")], "none for d2's image: {msgs:?}");
    assert!(!lib.join(format!("{d2}/p")).exists(), "d2's image not downloaded again");
    let mut m = syncer("m");
    m.run(&user).await.unwrap();
    assert!(!m.library.join(format!("{d2}/p.rm")).exists() && !m.library.join(format!("{d2}/p/{img}")).exists(), "the server dropped d2's page and image");
    assert!(m.library.join(format!("{d1}/p/{img}")).is_file());

    // d3: the server drops the image; ours is soft-deleted and the next run is clean.
    docs.get_mut(d3).unwrap().retain(|(n, _)| !n.ends_with(".png"));
    docs.remove(d2);
    w.publish(&docs).await;
    // d2 goes on the server: removeLocalFiles takes its folders and archive with it.
    for dir in ["thumbnails", "textconversion", "highlights"] {
        std::fs::create_dir_all(lib.join(format!("{d2}.{dir}"))).unwrap();
        std::fs::write(lib.join(format!("{d2}.{dir}/x")), b"x").unwrap();
    }
    std::fs::write(lib.join(format!("{d2}.cloudarchive")), b"x").unwrap();
    // d1 is still stale (only a library load clears the marker), so beginEntry stops before
    // it deletes a tombstone the server has no record of.
    let stray = format!("{d1}/p/1c5f5c3e-0a3e-4c47-9a36-3a1ae8a3a6d1.png.tombstone");
    std::fs::write(lib.join(&stray), b"").unwrap();
    a.run(&user).await.unwrap();
    for suffix in ["", ".thumbnails", ".textconversion", ".highlights", ".cloudarchive"] {
        assert!(!lib.join(format!("{d2}{suffix}")).exists(), "{d2}{suffix} is left");
    }
    assert!(lib.join(&stray).is_file(), "a stale document keeps its tombstones");
    assert_eq!(read(&lib, &format!("{d3}/p/{img}")), b"image", "the file stays");
    assert!(lib.join(format!("{d3}/p/{img}.deleted")).is_file());
    assert!(!lib.join(format!("{d3}/p.staleresources")).exists(), "the marker only brackets the writes");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.files_fetched), (0, 0), "{o:?}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// Sync reports (docs/app/sync-reports.md): the first run has no tree (MissingTreeFile), a
/// deleted immutable file reports its policy, the body carries the run's ReportInfo and no sync
/// headers, a run without messages sends nothing, and 410 stops reporting for the session.
#[tokio::test]
async fn sync_reports_follow_the_app() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-4", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-r", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("reports-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let c = reqwest::Client::new();
    let reports = || {
        let (c, u) = (c.clone(), base.join("/bench/v1/sync/reports").unwrap());
        async move { c.get(u).send().await.unwrap().json::<Vec<serde_json::Value>>().await.unwrap() }
    };
    c.post(base.join("/bench/v1/sync/schema").unwrap()).json(&serde_json::json!({"deletedImmutableAction": "ReDownload"})).send().await.unwrap();
    let doc = "44444444-4444-4444-8444-444444444444";
    let pdf = format!("{doc}.pdf");
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![(format!("{doc}.content"), br#"{"fileType":"pdf"}"#.to_vec()), (format!("{doc}.metadata"), meta("Paper", "DocumentType", "")), (pdf.clone(), b"%PDF-1.7".to_vec())],
    );
    w.publish(&docs).await;

    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    a.run(&user).await.unwrap();
    let r = reports().await;
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0]["contentType"], "application/json");
    let b = &r[0]["body"];
    assert_eq!(b["messages"][0]["type"], "syncinfo:MissingTreeFile");
    assert_eq!(b["messages"][0]["path"], ".tree");
    assert_eq!((b["result"].as_str(), b["minimalSync"].as_bool(), b["loadedGeneration"].as_i64()), (Some("Success"), Some(false), Some(0)));
    assert!(b["currentGeneration"].as_i64().unwrap() > 0 && b["schemaVersion"] == 3);
    let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    let post = log.iter().find(|l| l[1] == "/sync/reports/v1").unwrap();
    assert_eq!((post[3].as_str(), post[4].as_str()), ("", ""), "no rm-sync-id or rm-batch-number");

    // Nothing to report: nothing sent.
    a.run(&user).await.unwrap();
    assert_eq!(reports().await.len(), 1);

    // A synced pdf gone locally: ImmutableFileDeleted with the policy, and the tree's details.
    std::fs::remove_file(a.library.join(&pdf)).unwrap();
    a.run(&user).await.unwrap();
    let r = reports().await;
    assert_eq!(r.len(), 2, "{r:?}");
    let b = &r[1]["body"];
    assert_eq!(b["messages"][0]["type"], "syncerror:ImmutableFileDeleted");
    assert_eq!((b["messages"][0]["path"].as_str(), b["messages"][0]["detail"].as_str()), (Some(pdf.as_str()), Some("3")));
    assert!(b["loadedGeneration"].as_i64().unwrap() > 0 && b["lastSyncTime"].as_i64().unwrap() > 0 && b["loadedTreeVersion"] == 8, "{b}");

    // 410 turns reporting off for the session: the next message is never sent.
    c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&serde_json::json!({"path": "/sync/reports/v1", "status": 410})).send().await.unwrap();
    std::fs::remove_file(a.library.join(&pdf)).unwrap();
    std::fs::remove_file(&a.tree_file).unwrap();
    a.run(&user).await.unwrap();
    std::fs::remove_file(&a.tree_file).unwrap();
    a.run(&user).await.unwrap();
    assert_eq!(reports().await.len(), 2, "the 410 reply is not stored, and nothing follows it");

    // A fresh session: a bad checksum on the root schema fails the run and reports the root's
    // node id ".", then one on the pdf is retried and reports the file.
    let mut b = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("b/library"), tree_file: tmp.join("b/tree.json"), reports: Default::default(), progress: Default::default() };
    let fault = |path: String| {
        let (c, u) = (c.clone(), base.join("/bench/v1/sync/fault").unwrap());
        async move { c.post(u).json(&serde_json::json!({"path": path, "badCrc": true})).send().await.unwrap() }
    };
    fault("/sync/v3/files/".into()).await;
    assert!(b.run(&user).await.is_err());
    fault(format!("/sync/v3/files/{}", sha(b"%PDF-1.7"))).await;
    b.run(&user).await.unwrap();
    let r = reports().await;
    let msgs: Vec<&serde_json::Value> = r[2..].iter().flat_map(|x| x["body"]["messages"].as_array().unwrap()).collect();
    let dvf: Vec<(&str, &str)> = msgs
        .iter()
        .filter(|m| m["type"] == "syncerror:DownloadVerificationFailure")
        .map(|m| (m["path"].as_str().unwrap(), m["detail"].as_str().unwrap()))
        .collect();
    assert_eq!(dvf.len(), 2, "{msgs:?}");
    assert_eq!(dvf[0].0, ".");
    assert!(dvf[0].1.starts_with("error:ChecksumError msg:crc32c checksum mismatch"), "{dvf:?}");
    assert_eq!(dvf[1].0, pdf);
    assert!(dvf[1].1.starts_with("error:ChecksumError msg:Checksum error: "), "{dvf:?}");
    assert_eq!(r[2]["body"]["result"], "LibraryError");
}

/// The network task queue's limit (../cloud/docs/api/sync.md, Retries and rate limiting;
/// docs/traces/sync-cloud.md row 11): a root reply's maxNetworkJobs sets how many transfers run
/// at once, 16 by default; a rate-limited reply drops the session to 1 until a normal reply comes
/// after the hold, and a later maxNetworkJobs overrides it, as the app's handler writes the same
/// limit.
#[tokio::test]
async fn network_jobs_follow_the_root_reply() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-5", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-j", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("jobs-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let c = reqwest::Client::new();
    let post = |path: &'static str, body: serde_json::Value| {
        let (c, u) = (c.clone(), base.join(path).unwrap());
        async move { assert!(c.post(u).json(&body).send().await.unwrap().status().is_success()) }
    };
    let peak = || {
        let (c, u) = (c.clone(), base.join("/bench/v1/sync/peak").unwrap());
        async move { c.get(u).send().await.unwrap().json::<serde_json::Value>().await.unwrap()["peak"].as_u64().unwrap() }
    };
    // Each new document: 12 files, 10 of them pages.
    let mut docs = BTreeMap::new();
    let add = |docs: &mut BTreeMap<String, Vec<(String, Vec<u8>)>>, n: u8| {
        let doc = format!("{n}{n}{n}{n}{n}{n}{n}{n}-{n}{n}{n}{n}-4{n}{n}{n}-8{n}{n}{n}-{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}");
        let mut files = vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Pages", "DocumentType", ""))];
        files.extend((0..10).map(|i| (format!("{doc}/p{i}.rm"), format!("page {i} of {doc}").into_bytes())));
        docs.insert(doc, files);
    };
    add(&mut docs, 5);
    w.publish(&docs).await;
    post("/bench/v1/sync/fault", serde_json::json!({"path": "/sync/v3/files/", "delayMs": 200, "times": 10000})).await;
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };

    // No maxNetworkJobs: 16, so all 12 files of the entry at once.
    syncer("a0").run(&user).await.unwrap();
    assert_eq!(peak().await, 12);

    // maxNetworkJobs 3: never more than 3 at once.
    post("/bench/v1/sync/schema", serde_json::json!({"maxNetworkJobs": 3})).await;
    syncer("a1").run(&user).await.unwrap();
    assert_eq!(peak().await, 3);

    // Session a, with the key gone again: a 429 on the root (retried after its 2 s floor) enters
    // the rate-limited state, and the run's transfers go one at a time; so does the next run,
    // inside the hold.
    post("/bench/v1/sync/schema", serde_json::json!({"maxNetworkJobs": null})).await;
    let mut a = syncer("a");
    post("/bench/v1/sync/fault", serde_json::json!({"path": "/sync/v4/root", "status": 429, "retryAfter": 2})).await;
    a.run(&user).await.unwrap();
    assert_eq!(peak().await, 1);
    add(&mut docs, 6);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    assert_eq!(peak().await, 1);

    // A root reply's maxNetworkJobs writes the limit even inside the hold.
    post("/bench/v1/sync/schema", serde_json::json!({"maxNetworkJobs": 8})).await;
    add(&mut docs, 7);
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    assert_eq!(peak().await, 8);
    std::fs::remove_dir_all(&tmp).ok();
}

/// progressCounts (library.md 7): scheduled counts the entries a run changes, transferred the
/// entries whose transfers finished, progress reaches 1, and the throttled flag follows the
/// rate-limited state.
#[tokio::test]
async fn progress_counts_follow_the_app() {
    use rmclient::sync::{Counts, Progress};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-P", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-p", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("progress-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let seen: Arc<Mutex<Vec<Counts>>> = Arc::default();
    let s2 = seen.clone();
    let mut d = Syncer {
        t: Transport::new(desk.clone()).unwrap(),
        library: tmp.join("library"),
        tree_file: tmp.join("tree.json"),
        reports: Default::default(),
        progress: Progress::to(move |c| s2.lock().unwrap().push(c)),
    };
    let take = || std::mem::take(&mut *seen.lock().unwrap());

    let ids = [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        "33333333-3333-4333-8333-333333333333",
        "44444444-4444-4444-8444-444444444444",
        "55555555-5555-4555-8555-555555555555",
    ];
    let mut docs = BTreeMap::new();
    for (i, id) in ids.iter().enumerate() {
        docs.insert(id.to_string(), vec![(format!("{id}.metadata"), meta(&format!("Doc {i}"), "DocumentType", "")), (format!("{id}/p1.rm"), vec![b'x'; 100 * (i + 1)])]);
    }
    w.publish(&docs).await;
    d.run(&user).await.unwrap();
    let c = take();
    // The run's first action sets the phase (state "Syncing") before anything is counted.
    assert_eq!(c.first(), Some(&Counts::default()), "{c:?}");
    assert_eq!(c.get(1).map(|c| (c.transferred, c.scheduled)), Some((0, 5)), "{c:?}");
    let mut transferred: Vec<u32> = c.iter().map(|c| c.transferred).collect();
    transferred.dedup();
    assert_eq!(transferred, [0, 1, 2, 3, 4, 5], "one step per finished document");
    let last = *c.last().unwrap();
    assert_eq!((last.scheduled, last.progress, last.throttled), (5, 1.0, false));
    // The byte total covers the whole run from the start: progress only rises, and reaches 1
    // only with the last document.
    assert!(c.windows(2).all(|w| w[0].progress <= w[1].progress), "{c:?}");
    assert!(c.iter().filter(|c| c.transferred < 5).all(|c| c.progress < 1.0), "{c:?}");

    // Nothing changed: only the run's start is sent (changes only, as progressCountsChanged).
    d.run(&user).await.unwrap();
    assert_eq!(take(), [Counts::default()]);

    // A download, a removal on the server and a local delete: every scheduled entry finishes,
    // including the two with nothing to transfer.
    docs.get_mut(ids[0]).unwrap()[1].1 = b"changed".to_vec();
    docs.remove(ids[1]);
    w.publish(&docs).await;
    let lib = tmp.join("library");
    std::fs::remove_file(lib.join(format!("{}.metadata", ids[2]))).unwrap();
    std::fs::remove_dir_all(lib.join(ids[2])).unwrap();
    std::fs::write(lib.join(format!("{}.tombstone", ids[2])), b"").unwrap();
    d.run(&user).await.unwrap();
    let last = *take().last().unwrap();
    assert_eq!((last.transferred, last.scheduled, last.progress), (3, 3, 1.0), "{last:?}");

    // Two local edits upload; both finish together after the upload phase. A 429 on the root
    // puts the session into the rate-limited state, so the run is throttled.
    for id in &ids[3..] {
        std::fs::write(lib.join(format!("{id}/p1.rm")), b"edited").unwrap();
    }
    let c2 = reqwest::Client::new();
    c2.post(base.join("/bench/v1/sync/fault").unwrap()).json(&json!({"path": "/sync/v4/root", "status": 429, "retryAfter": 1})).send().await.unwrap();
    d.run(&user).await.unwrap();
    let c = take();
    let last = *c.last().unwrap();
    assert_eq!((last.transferred, last.scheduled, last.progress, last.throttled), (2, 2, 1.0, true), "{c:?}");
    assert!(c.iter().skip(1).all(|c| c.throttled), "throttled once the 429 came back: {c:?}");
}

/// A 402 on an entry's upload (docs/traces/inactive.md): the run goes on, the entry is rolled
/// back to the server's copy and marked INACTIVE in the saved tree. In Limited mode later runs
/// leave it alone; in Full mode the mark is cleared and the next run uploads it.
#[tokio::test(flavor = "multi_thread")]
async fn a_402_marks_the_entry_inactive() {
    for scopes in ["sync:fox", "sync:tortoise"] {
        let cfg = rmbench::Config { scopes: scopes.into(), ..Default::default() };
        let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", cfg).await.unwrap();
        let base = url::Url::parse(&format!("http://{addr}")).unwrap();
        let mut tablet_api = paired(&base, "SERIAL-I", "remarkable").await;
        let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
        let desk = paired(&base, "desk-i", "desktop-windows").await;
        let user = desk.user.as_ref().unwrap().user_id();
        let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("inactive-{scopes}-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
        let doc = "11111111-1111-4111-8111-111111111111";
        let mut docs = BTreeMap::new();
        docs.insert(doc.to_owned(), vec![(format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{doc}.metadata"), meta("Notes", "DocumentType", ""))]);
        w.publish(&docs).await;
        a.run(&user).await.unwrap();
        let root_before = a.run(&user).await.unwrap().root;
        std::fs::create_dir_all(a.library.join(doc)).unwrap();
        std::fs::write(a.library.join(format!("{doc}/p2.rm")), b"page two").unwrap();
        let hash = hex::encode(Sha256::digest(b"page two"));
        let c = reqwest::Client::new();
        c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&json!({"path": format!("/sync/v3/files/{hash}"), "status": 402})).send().await.unwrap();
        let out = a.run(&user).await.expect("a 402 does not fail the run");
        assert_eq!(out.root, root_before, "{scopes}: nothing left to upload, the root stays");
        let puts = |log: &[[String; 6]]| log.iter().filter(|l| l[0] == "PUT" && l[2] == format!("{doc}/p2.rm")).count();
        let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
        assert_eq!(puts(&log), 1, "{scopes}: one upload attempt");
        let after = log.iter().position(|l| l[0] == "PUT" && l[2] == format!("{doc}/p2.rm")).unwrap();
        assert!(!log[after..].iter().any(|l| l[0] == "PUT" && l[1] == "/sync/v3/root"), "{scopes}: no root upload: {log:?}");
        let tree: Value = serde_json::from_slice(&std::fs::read(&a.tree_file).unwrap()).unwrap();
        let next = a.run(&user).await.unwrap();
        let log: Vec<[String; 6]> = c.get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
        if scopes == "sync:fox" {
            assert_eq!(out.inactive, [doc], "Limited: listed as inactive");
            assert_eq!(tree["entries"][doc]["inactive"], true, "Limited: kept in the tree");
            assert_eq!(next.inactive, [doc]);
            assert_eq!(puts(&log), 1, "Limited: an inactive entry is not uploaded again");
        } else {
            assert!(out.inactive.is_empty(), "Full: the mark is cleared before the tree is saved");
            assert!(tree["entries"][doc].get("inactive").is_none());
            assert_eq!(puts(&log), 2, "Full: the next run uploads it");
        }
        std::fs::remove_dir_all(&tmp).ok();
    }
}

/// A 402 on an entry schema while the server tree is built (onEntrySchemaFailed ->
/// onNetworkJobFailed case 0xb, docs/traces/inactive.md 3.7): the run goes on, the other
/// entries sync, and that entry is rolled back and marked INACTIVE. A local edit to it then
/// leaves the root as the server's line. Limited keeps it out of later runs; Full clears the
/// mark, and the next run downloads the server's change.
#[tokio::test(flavor = "multi_thread")]
async fn a_402_on_an_entry_schema_marks_it_inactive() {
    for scopes in ["sync:fox", "sync:tortoise"] {
        let cfg = rmbench::Config { scopes: scopes.into(), ..Default::default() };
        let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", cfg).await.unwrap();
        let base = url::Url::parse(&format!("http://{addr}")).unwrap();
        let mut tablet_api = paired(&base, "SERIAL-S", "remarkable").await;
        let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
        let desk = paired(&base, "desk-s", "desktop-windows").await;
        let user = desk.user.as_ref().unwrap().user_id();
        let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("inactive-schema-{scopes}-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
        let (locked, other) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
        let mut docs = BTreeMap::new();
        for (id, name) in [(locked, "Locked"), (other, "Other")] {
            docs.insert(id.to_owned(), vec![(format!("{id}.content"), br#"{"fileType":"notebook"}"#.to_vec()), (format!("{id}.metadata"), meta(name, "DocumentType", ""))]);
        }
        w.publish(&docs).await;
        a.run(&user).await.unwrap();
        // The tablet changes both; the locked one's new schema answers 402.
        for id in [locked, other] {
            docs.get_mut(id).unwrap().push((format!("{id}/p1.rm"), format!("page of {id}").into_bytes()));
        }
        w.publish(&docs).await;
        let mut files: Vec<&(String, Vec<u8>)> = docs[locked].iter().collect();
        files.sort_by(|x, y| x.0.cmp(&y.0));
        let mut h = Sha256::new();
        for (_, body) in files {
            h.update(Sha256::digest(body));
        }
        let schema_hash = hex::encode(h.finalize());
        let c = reqwest::Client::new();
        c.post(base.join("/bench/v1/sync/fault").unwrap()).json(&json!({"path": format!("/sync/v3/files/{schema_hash}"), "status": 402})).send().await.unwrap();
        let out = a.run(&user).await.expect("a 402 on a schema does not fail the run");
        assert!(a.library.join(format!("{other}/p1.rm")).exists(), "{scopes}: the other entry syncs");
        assert!(!a.library.join(format!("{locked}/p1.rm")).exists(), "{scopes}: nothing of the 402 entry comes down");
        let tree: Value = serde_json::from_slice(&std::fs::read(&a.tree_file).unwrap()).unwrap();
        if scopes == "sync:fox" {
            assert_eq!(out.inactive, [locked], "Limited: listed as inactive");
            assert_eq!(tree["entries"][locked]["inactive"], true);
            // Still inactive: rolled back again with the schema readable, nothing downloaded.
            let next = a.run(&user).await.unwrap();
            assert_eq!(next.inactive, [locked]);
            assert!(!a.library.join(format!("{locked}/p1.rm")).exists(), "Limited: an inactive entry stays rolled back");
            // A local edit to the other entry goes up with the 402 entry's server line kept.
            std::fs::write(a.library.join(format!("{other}/p1.rm")), b"edited").unwrap();
            a.run(&user).await.unwrap();
            let root = c.get(base.join("/sync/v4/root").unwrap()).bearer_auth(w.token.clone()).send().await.unwrap().json::<Value>().await.unwrap();
            let index = c.get(base.join(&format!("/sync/v3/files/{}", root["hash"].as_str().unwrap())).unwrap()).bearer_auth(w.token.clone()).send().await.unwrap().text().await.unwrap();
            let line = index.lines().find(|l| l.contains(locked)).unwrap().to_owned();
            assert!(line.starts_with(&schema_hash), "the server's hash stays: {line}");
            let size: usize = docs[locked].iter().map(|f| f.1.len()).sum();
            assert_eq!(line.split(':').skip(3).collect::<Vec<_>>(), ["3".to_owned(), size.to_string()], "the server's count and size stay: {line}");
        } else {
            assert!(out.inactive.is_empty(), "Full: the mark is cleared before the tree is saved");
            assert!(tree["entries"][locked].get("inactive").is_none());
            a.run(&user).await.unwrap();
            assert!(a.library.join(format!("{locked}/p1.rm")).exists(), "Full: the next run downloads it");
        }
        std::fs::remove_dir_all(&tmp).ok();
    }
}

/// The token stored at startup builds the sync helper before XoApp+0x188 is set, so the app
/// requests no sync until the notifications connect; a login requests a full sync at once.
#[tokio::test]
async fn the_stored_token_waits_for_the_first_request() {
    use rmclient::sync::{Request, Status, service};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let desk = paired(&base, "desk-start", "desktop-windows").await;
    for (initial, label) in [(None, "startup"), (Some(Request::default()), "login")] {
        let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("start-{label}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let (kick, kicks) = tokio::sync::mpsc::unbounded_channel();
        let first = initial.is_none();
        let task = tokio::spawn(service(desk.clone(), dir, initial, kicks, move |s| {
            tx.send(matches!(s, Status::Done(_))).ok();
        }));
        let quiet = tokio::time::timeout(std::time::Duration::from_millis(500), seen.recv()).await;
        assert_eq!(quiet.is_err(), first, "{label}: a run before any request");
        if first {
            kick.send(Request::reconnect(None, std::time::Instant::now())).unwrap();
        }
        let done = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(d) = seen.recv().await {
                if d {
                    return true;
                }
            }
            false
        });
        assert!(done.await.unwrap(), "{label}: the run finished");
        task.abort();
    }
}

/// The document view's Add page (rmclient::pageedit::add_sized, what its "+" calls): the add's
/// own store lists the page in the uploaded `.content` with no `.rm` (doAddPage defers the
/// scene to the store set, page-edits-open.md B), and the store that writes it later
/// (store_lines, the timer's or close's flush) puts the `.rm` up on the following sync. A
/// second desktop reads both states back. The store timer and close driving store_lines are
/// covered in the client's ui tests.
#[tokio::test]
async fn an_added_page_syncs_and_its_page_file_follows_the_store() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-ADD", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-add", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("addpage-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let author = [7u8; 16];
    let doc = "33333333-3333-4333-8333-333333333333";
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/p1.rm"), rmclient::pageedit::blank_page(&author, "Layer 1")),
        ],
    );
    w.publish(&docs).await;
    assert_eq!(a.run(&user).await.unwrap().files_fetched, 3);
    let live = |lib: &Path| -> Vec<String> {
        let c: Value = serde_json::from_slice(&read(lib, &format!("{doc}.content"))).unwrap();
        let mut pages: Vec<(String, String)> = c["cPages"]["pages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p.get("deleted").is_none())
            .map(|p| (p["idx"]["value"].as_str().unwrap().to_owned(), p["id"].as_str().unwrap().to_owned()))
            .collect();
        pages.sort();
        pages.into_iter().map(|p| p.1).collect()
    };

    // Add page while viewing p1: a Blank page after it, its scene held.
    let dir = a.library.clone();
    let lib = rmclient::pageedit::Library { dir: &dir, author };
    let added = rmclient::pageedit::add_sized(&lib, doc, 1, rmclient::pageedit::DEFAULT_PAPER, &Default::default()).unwrap();
    let new = added.page.clone();
    let rm = format!("{doc}/{new}.rm");
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.files_uploaded, 2, "the .content and .metadata, no page file: {o:?}");
    b.run(&user).await.unwrap();
    assert_eq!(live(&b.library), ["p1".to_string(), new.clone()]);
    assert!(!b.library.join(&rm).exists(), "listed before its .rm exists");

    // The store set writes the held scene; the following sync uploads it.
    rmclient::pageedit::store_lines(&lib, doc, &[(new.clone(), added.bytes.clone())]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    // Stored through the app's writer: the held scene with one more load (lines::store).
    assert_eq!(read(&b.library, &rm), rmclient::lines::store::store_bytes(&added.bytes).unwrap());
    assert_eq!(live(&b.library), ["p1".to_string(), new.clone()]);

    // The page file went up only after the store, before that run's entry schema.
    let log: Vec<[String; 6]> = reqwest::Client::new().get(base.join("/bench/v1/sync/log").unwrap()).send().await.unwrap().json().await.unwrap();
    let puts: Vec<&[String; 6]> = log.iter().filter(|l| l[0] == "PUT" && l[3] == a.t.sync_id).collect();
    let page = puts.iter().position(|l| l[2] == rm).expect("the page file was uploaded");
    assert_eq!(puts.iter().filter(|l| l[2] == rm).count(), 1);
    let schemas: Vec<usize> = puts.iter().enumerate().filter(|(_, l)| l[2] == format!("{doc}.docSchema")).map(|(i, _)| i).collect();
    assert_eq!(schemas.len(), 2, "one entry schema per run");
    assert!(schemas[0] < page && page < schemas[1]);
}

/// Text mode on a tablet's page: the desktop types into the page's root text (createRootDocument
/// then its edits and a checkbox click, docs/traces/text-mode.md), the store set writes the scene, and a second
/// desktop reads back the same text, styles and CRDT items, with the tablet's items untouched
/// and our author added after the tablet's.
#[tokio::test]
async fn text_typed_in_text_mode_syncs_as_root_text() {
    use rmclient::textedit::{CharStyle, Editor, ParagraphStyle};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-TEXT", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-text", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("textmode-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let (tablet, me) = ([5u8; 16], [7u8; 16]);
    let doc = "44444444-4444-4444-8444-444444444444";
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/p1.rm"), rmclient::pageedit::blank_page(&tablet, "Layer 1")),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    let rm = format!("{doc}/p1.rm");

    // Text mode on: a Title root, then "Hi" typed, bold over "i", Enter, "x" as a bullet,
    // then a checkbox "c" with an indented one "d" under it, and a click on "c" (the batch
    // action writes c checked and d derived-checked, state 3 in fields 2 and 3).
    let mut ed = Editor::open_page(Some(&read(&a.library, &rm)), false, &me).unwrap();
    assert!(ed.ensure_root());
    ed.insert(0, "Hi", (false, false)).unwrap();
    ed.toggle_char_style(1, 2, CharStyle::Bold).unwrap();
    ed.insert(2, "\nx", (false, false)).unwrap();
    ed.cycle_paragraph_style(4, 4, 4, ParagraphStyle::BULLET).unwrap();
    let cb = |props: u32| ParagraphStyle { kind: 3, props };
    ed.insert(4, "\nc\nd", (false, false)).unwrap();
    ed.set_paragraph_style(5, 5, cb(0x010)).unwrap();
    ed.set_paragraph_style(7, 7, cb(0x011)).unwrap();
    ed.toggle_checkbox(5).unwrap();
    let bytes = ed.write_page().unwrap();
    let lib = rmclient::pageedit::Library { dir: &a.library, author: me };
    rmclient::pageedit::store_lines(&lib, doc, &[("p1".to_string(), bytes.clone())]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");

    let got = read(&b.library, &rm);
    let back = Editor::open_page(Some(&got), false, &me).unwrap();
    assert_eq!(String::from_utf16_lossy(&back.units()), "Hi\nx\nc\nd");
    assert_eq!(back.paragraph_style_at(0), ParagraphStyle::TITLE);
    assert_eq!(back.paragraph_style_at(4), ParagraphStyle::BULLET);
    assert_eq!((back.paragraph_style_at(5), back.paragraph_style_at(7)), (cb(0x110), cb(0x311)));
    assert_eq!((back.format_at(1), back.format_at(2)), ((false, false), (true, false)));
    assert_eq!(back.to_root(), ed.to_root());
    // The tablet stays author 1 and we join as 2: our items carry author 2.
    let f = rmclient::lines::File::read(&got).unwrap();
    let mut authors: Vec<(u16, [u8; 16])> = f.authors().map(|a| (a.index, a.uuid)).collect();
    authors.sort();
    assert_eq!(authors, vec![(1, tablet), (2, me)]);
    let items = ed.to_root().text.unwrap().items.unwrap().items;
    assert!(items.iter().all(|i| i.id.unwrap().author == 2), "{items:?}");
}

/// Text undo and bold removal on the wire (docs/traces/text-mode.md D, root-text.md 2.2): an
/// undone insert leaves its IDs deleted, a remove undone comes back under new IDs, and bold
/// taken off the middle of a run leaves two fresh pairs. A second desktop reads the same CRDT
/// items, text and formats back.
#[tokio::test]
async fn text_undo_and_bold_removal_sync_as_root_text() {
    use rmclient::textedit::{CharStyle, Editor};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-TUNDO", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-tundo", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("textundo-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let me = [7u8; 16];
    let doc = "45454545-4545-4545-8545-454545454545";
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/p1.rm"), rmclient::pageedit::blank_page(&[5u8; 16], "Layer 1")),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    let rm = format!("{doc}/p1.rm");

    let mut ed = Editor::open_page(Some(&read(&a.library, &rm)), false, &me).unwrap();
    assert!(ed.ensure_root());
    ed.insert(0, "Hello", (false, false)).unwrap();
    let mut extra = ed.insert(5, "!", (false, false)).unwrap();
    ed.undo(&mut extra);
    let mut cut = ed.remove(1, 3).unwrap();
    ed.undo(&mut cut);
    ed.toggle_char_style(0, 5, CharStyle::Bold).unwrap();
    ed.toggle_char_style(1, 3, CharStyle::Bold).unwrap();
    assert_eq!(String::from_utf16_lossy(&ed.units()), "Hello");
    let bytes = ed.write_page().unwrap();
    let lib = rmclient::pageedit::Library { dir: &a.library, author: me };
    rmclient::pageedit::store_lines(&lib, doc, &[("p1".to_string(), bytes)]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");

    let back = Editor::open_page(Some(&read(&b.library, &rm)), false, &me).unwrap();
    assert_eq!(String::from_utf16_lossy(&back.units()), "Hello");
    assert_eq!(back.to_root(), ed.to_root());
    let bold: Vec<bool> = (0..5).map(|k| back.doc().fmt(k).unwrap().0).collect();
    assert_eq!(bold, [true, false, false, true, true]);
    // The undone "!" stays as a deleted run; the re-inserted "el" took new IDs.
    let items = back.to_root().text.unwrap().items.unwrap().items;
    assert!(items.iter().any(|i| i.deleted_length == Some(1)), "{items:?}");
}

/// The page overview's Tag (PageOverview tagPopup.onAccepted -> setPageTags): the page tag goes
/// up with the document's `.content` and another desktop reads it back on the same page, which
/// is what its TagFilter and the card's tags show (library.rs tags_for_page).
#[tokio::test]
async fn page_tags_from_the_overview_sync() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-PTAG", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-ptag", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("pagetags-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let author = [7u8; 16];
    let doc = "44444444-4444-4444-8444-444444444444";
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":2,"pages":["p1","p2"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Notes", "DocumentType", "")),
            (format!("{doc}/p1.rm"), rmclient::pageedit::blank_page(&author, "Layer 1")),
            (format!("{doc}/p2.rm"), rmclient::pageedit::blank_page(&author, "Layer 1")),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    b.run(&user).await.unwrap();
    rmclient::library::edit::set_page_tags(&a.library, doc, &[1], &["Work".into()], &[]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert_eq!(o.files_uploaded, 2, "the .content and .metadata: {o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    let e = rmclient::library::load(&b.library).into_iter().find(|e| e.id == doc).unwrap();
    assert_eq!(rmclient::library::tags_for_page(&e, 1), ["Work"]);
    assert!(rmclient::library::tags_for_page(&e, 0).is_empty());
    assert_eq!(rmclient::library::document_page_tag_labels(&e), ["Work"]);
    let c: Value = serde_json::from_slice(&read(&b.library, &format!("{doc}.content"))).unwrap();
    assert_eq!(c["pageTags"][0]["pageId"], "p2");
}

/// loadAuxiliaryData's legacy notebook step on a document the tablet left as one `<id>.lines`
/// (lines_legacy::convert_notebook): the entry load writes `<id>/<n>.rm` through the app's
/// writer and removes the `.lines`, and the next sync uploads the pages. The server's `.lines`
/// then goes: findFilesInEntry never lists `.lines` in the local tree (sync.rs entry_files), so
/// sync's table removes the server's copy as for any file the tree no longer has. The next load
/// runs moveIndexedLinesToUuid (lines_legacy::move_indexed_lines): the pages take page IDs and
/// `.content` lists them, and the next sync carries that to another desktop.
#[tokio::test]
async fn a_legacy_notebook_is_converted_on_load_and_synced() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-L", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-l", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("legacy-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let mut a = Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join("library"), tree_file: tmp.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let doc = "88888888-8888-4888-8888-888888888888";
    // A version 2 notebook: two pages of one layer, one ballpoint line on the first.
    let mut lines = rmclient::lines_legacy::NOTEBOOK_V2.to_vec();
    for v in [2i32, 1, 1, 2, 0] {
        lines.extend(v.to_le_bytes());
    }
    lines.extend(2.0f64.to_le_bytes());
    lines.extend(1i32.to_le_bytes());
    for f in [100.0f32, 200.0, 1.0, 0.0, 3.0, 0.5] {
        lines.extend(f.to_le_bytes());
    }
    lines.extend(1i32.to_le_bytes());
    lines.extend(0i32.to_le_bytes());
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook"}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Old", "DocumentType", "")),
            (format!("{doc}.lines"), lines),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    let lib = a.library.clone();
    assert!(lib.join(format!("{doc}.lines")).is_file());
    rmclient::library::load_entry_writes(&lib, [0; 16]);
    assert!(!lib.join(format!("{doc}.lines")).exists());
    let p0 = read(&lib, &format!("{doc}/0.rm"));
    let p1 = read(&lib, &format!("{doc}/1.rm"));
    assert!(p0.starts_with(b"reMarkable .lines file, version=6          ") && p1.len() < p0.len());
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 2, "{o:?}");
    assert!(!lib.join(format!("{doc}.lines")).exists(), "the legacy file came back: {o:?}");
    let o = a.run(&user).await.unwrap();
    assert_eq!((o.files_uploaded, o.files_fetched), (0, 0), "{o:?}");
    // The server's entry no longer lists the `.lines`.
    let get = |path: String| {
        let (c, token) = (w.c.clone(), w.token.clone());
        async move { c.get(path).bearer_auth(token).send().await.unwrap().text().await.unwrap() }
    };
    let root: Value = serde_json::from_str(&get(format!("{}/sync/v4/root", w.base)).await).unwrap();
    let index = get(format!("{}/sync/v3/files/{}", w.base, root["hash"].as_str().unwrap())).await;
    let entry = index.lines().find(|l| l.split(':').nth(2) == Some(doc)).unwrap().split(':').next().unwrap().to_owned();
    let schema = get(format!("{}/sync/v3/files/{entry}", w.base)).await;
    assert!(schema.contains(&format!(":{doc}/0.rm:")) && !schema.contains(".lines"), "{schema}");
    // A second desktop sees the converted pages and no legacy file.
    let mut b = Syncer { t: Transport::new(paired(&base, "desk-l2", "desktop-windows").await).unwrap(), library: tmp.join("library2"), tree_file: tmp.join("tree2.json"), reports: Default::default(), progress: Default::default() };
    b.run(&user).await.unwrap();
    assert_eq!(read(&b.library, &format!("{doc}/0.rm")), p0);
    assert_eq!(read(&b.library, &format!("{doc}/1.rm")), p1);
    assert!(!b.library.join(format!("{doc}.lines")).exists());
    // The next load moves the pages to page IDs, in order, and `.content` lists them.
    rmclient::library::load_entry_writes(&lib, [0; 16]);
    let c: Value = serde_json::from_slice(&read(&lib, &format!("{doc}.content"))).unwrap();
    let pages: Vec<String> = c["pages"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_owned()).collect();
    assert_eq!((pages.len(), c["pageCount"].as_i64()), (2, Some(2)));
    assert!(!lib.join(format!("{doc}/0.rm")).exists());
    assert_eq!(read(&lib, &format!("{doc}/{}.rm", pages[0])), p0);
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 3 && o.conflicts.is_empty(), "{o:?}");
    b.run(&user).await.unwrap();
    assert!(!b.library.join(format!("{doc}/0.rm")).exists() && !b.library.join(format!("{doc}/1.rm")).exists());
    assert_eq!(read(&b.library, &format!("{doc}/{}.rm", pages[0])), p0);
    assert_eq!(read(&b.library, &format!("{doc}/{}.rm", pages[1])), p1);
    let c: Value = serde_json::from_slice(&read(&b.library, &format!("{doc}.content"))).unwrap();
    assert_eq!(c["pages"], Value::from(pages.clone()));
    // Loading again does nothing more.
    let before = read(&lib, &format!("{doc}.content"));
    rmclient::library::load_entry_writes(&lib, [0; 16]);
    assert_eq!(read(&lib, &format!("{doc}.content")), before);
    std::fs::remove_dir_all(&tmp).ok();
}

/// A version 5 page the tablet left, edited on a desktop (ISSUES.md, legacy pages): the view
/// opens it as the app's load leaves it (scene::Doc::held_legacy: the migration, then
/// initPage's setAuthor), a layer is added, and the store writes version 6. A second desktop
/// gets the app's version 6 page: our author at index 1, Conversion 1:1 migrated and not on
/// device, one load, the migrated line with M as its last change, and the new layer's IDs above
/// M.
#[tokio::test]
async fn a_version_5_page_edited_on_a_desktop_syncs_as_version_6() {
    use rmclient::lines::{BlockBody, File, Id, ItemValue};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-V5", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-v5", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("v5-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let author = [7u8; 16];
    let doc = "55555555-5555-4555-8555-555555555555";
    // One layer, one ballpoint line of two points.
    let mut v5 = format!("reMarkable .lines file, version={:<11}", 5).into_bytes();
    for v in [1i32, 1, 2, 0] {
        v5.extend(v.to_le_bytes());
    }
    v5.extend(2.0f64.to_le_bytes());
    v5.extend(0.0f32.to_le_bytes());
    v5.extend(2i32.to_le_bytes());
    for x in [700.0f32, 710.0] {
        for f in [x, 100.0, 1.0, 0.0, 3.0, 0.5] {
            v5.extend(f.to_le_bytes());
        }
    }
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Old page", "DocumentType", "")),
            (format!("{doc}/p1.rm"), v5.clone()),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    let rm = format!("{doc}/p1.rm");
    assert_eq!(read(&a.library, &rm), v5);

    let view = rmclient::scene::Doc::open(&a.library, doc);
    let (held, clock) = view.held_legacy(0, &v5, &author).unwrap();
    assert_eq!(clock, 15, "the line is 0:14, M 0:15");
    let mut page = rmclient::layers::Page::open(&held, &author, false).unwrap();
    page.raise_clock(clock);
    assert!(page.add_layer());
    let bytes = page.bytes();
    let dir = a.library.clone();
    let lib = rmclient::pageedit::Library { dir: &dir, author };
    rmclient::pageedit::store_lines(&lib, doc, &[("p1".into(), bytes.clone())]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty() && o.conflicts.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");

    let got = read(&b.library, &rm);
    assert!(got.starts_with(b"reMarkable .lines file, version=6          "));
    assert_eq!(got, rmclient::lines::store::store_bytes(&bytes).unwrap());
    let f = File::read(&got).unwrap();
    assert_eq!(f.authors().map(|a| (a.index, a.uuid)).collect::<Vec<_>>(), [(1, author)]);
    let header = f.blocks.iter().fold((None, None), |acc, bl| match &bl.body {
        BlockBody::Conversion(c) => (Some((c.id, c.is_device, c.field3)), acc.1),
        BlockBody::PageStats(s) => (acc.0, s.fields[0]),
        _ => acc,
    });
    assert_eq!(header, (Some((Some(Id { author: 1, counter: 1 }), Some(0), Some(1))), Some(1)));
    let id = |a, c| Id { author: a, counter: c };
    let line = f.items().find_map(|(_, i)| match &i.value.as_ref()?.v {
        ItemValue::Line(l) => Some((i.id, i.parent, l.last_change_id, l.points.as_ref().map(|p| p.v.v2()[0].x))),
        _ => None,
    });
    assert_eq!(line, Some((Some(id(0, 14)), Some(id(0, 11)), Some(id(0, 15)), Some(700.0 - 702.0))));
    let layers = rmclient::layers::layers(&f);
    assert_eq!(layers.iter().map(|l| l.node).collect::<Vec<_>>(), [id(0, 11), id(1, 16)]);
    std::fs::remove_dir_all(&tmp).ok();
}

/// A tablet page holding a ClearPage (tool 9) line, edited on a desktop: the reader deletes
/// such a line as it integrates it (crdt-sequence.md 1), so the store writes it as a deleted
/// line item (tag 0x05, no value) that has taken in the deleted run after it, and a second
/// desktop gets that page. The pen line before it stays live.
#[tokio::test]
async fn a_tool_line_from_the_tablet_is_stored_deleted_and_joined() {
    use rmclient::lines::{Block, BlockBody, File, Id, Item, ItemValue, Line, Point, Points, Sub, tag};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-TOOL", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-tool", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("toolline-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let tablet = [3u8; 16];
    let author = [7u8; 16];
    let doc = "66666666-6666-4666-8666-666666666666";
    let id = |c| Id { author: 1, counter: c };
    let line = |c: u64, left: u64, tool: u32, deleted: u32| {
        let l = Line {
            tool: Some(tool),
            color: Some(0),
            thickness_scale: Some(1.0),
            starting_length: Some(0.0),
            points: Some(Sub { v: Points::V2(vec![Point { x: 1.0, y: 2.0, speed: 3, width: 4, direction: 5, pressure: 6 }; 2]), extra: vec![] }),
            last_change_id: Some(id(c)),
            move_id: None,
            argb: None,
            source_id: None,
        };
        let item = Item {
            parent: Some(Id { author: 0, counter: 11 }),
            id: Some(id(c)),
            left: Some(if left == 0 { Id::default() } else { id(left) }),
            right: Some(Id::default()),
            deleted_length: Some(deleted),
            value: (deleted == 0).then(|| Sub { v: ItemValue::Line(l), extra: vec![] }),
            extra: vec![],
        };
        Block { tag: tag::LINE_ITEM, version: 2, min_version: 2, extra_header: vec![], body: BlockBody::Item(item) }
    };
    let mut f = File::read(&rmclient::pageedit::blank_scene_layout(&tablet, "Layer 1", rmclient::pageedit::DEFAULT_PAPER, 1)).unwrap();
    f.blocks.push(line(20, 0, 2, 0));
    f.blocks.push(line(21, 20, 9, 0));
    f.blocks.push(line(22, 21, 2, 1));
    let page = f.write();
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Tool line", "DocumentType", "")),
            (format!("{doc}/p1.rm"), page.clone()),
        ],
    );
    w.publish(&docs).await;
    a.run(&user).await.unwrap();
    let rm = format!("{doc}/p1.rm");
    assert_eq!(read(&a.library, &rm), page);

    let mut held = rmclient::layers::Page::open(&page, &author, false).unwrap();
    assert!(held.add_layer());
    let bytes = held.bytes();
    let dir = a.library.clone();
    let lib = rmclient::pageedit::Library { dir: &dir, author };
    let stored = rmclient::pageedit::store_lines(&lib, doc, &[("p1".into(), bytes.clone())]).unwrap();
    assert!(stored.refused.is_empty());
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty() && o.conflicts.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");

    let got = read(&b.library, &rm);
    assert_eq!(got, rmclient::lines::store::store_bytes(&bytes).unwrap());
    let f = File::read(&got).unwrap();
    let items: Vec<(u8, Option<Id>, Option<u32>, bool)> = f.items().filter(|(_, i)| i.parent == Some(Id { author: 0, counter: 11 })).map(|(bl, i)| (bl.tag, i.id, i.deleted_length, i.value.is_some())).collect();
    assert_eq!(items, [(tag::LINE_ITEM, Some(id(20)), Some(0), true), (tag::LINE_ITEM, Some(id(21)), Some(2), false)]);
    std::fs::remove_dir_all(&tmp).ok();
}

/// A page held on a desktop (migration 1:1, as a new desktop page) takes in a synced file whose
/// migration counter is higher: the integrator resets the held tree and root text before reading
/// the file and adopts its Conversion (FUN_140a7a4d0, selection.md 4), so the store a second
/// desktop gets is the tablet's tree with the tablet's Conversion. With the counters the other
/// way round the file is not read and the held layer is what syncs.
#[tokio::test]
async fn a_higher_migration_replaces_the_held_page() {
    use rmclient::lines::{BlockBody, File, Id};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-CONV", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-conv", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("conversion-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let author = [7u8; 16];
    let paper = rmclient::pageedit::DEFAULT_PAPER;
    let conv = |bytes: &[u8], counter: u64, migrated: u8| {
        let mut f = File::read(bytes).unwrap();
        for x in &mut f.blocks {
            if let BlockBody::Conversion(c) = &mut x.body {
                (c.id, c.field3) = (Some(Id { author: 1, counter }), Some(migrated));
            }
        }
        f.write()
    };
    let labels = |bytes: &[u8]| -> Vec<String> {
        File::read(bytes).unwrap().blocks.iter().filter_map(|x| match &x.body {
            BlockBody::TreeNode(n) => n.label.as_ref().and_then(|l| l.value.as_ref()).map(|v| v.v.text()),
            _ => None,
        }).filter(|l| !l.is_empty()).collect()
    };
    let counter = |bytes: &[u8]| File::read(bytes).unwrap().blocks.iter().find_map(|x| match &x.body {
        BlockBody::Conversion(c) => c.id.map(|i| i.counter),
        _ => None,
    });
    for (doc, theirs, wins) in [("77777777-7777-4777-8777-777777777771", 2, true), ("77777777-7777-4777-8777-777777777772", 0, false)] {
        // Counter 0 on the file side would read as "Other migration id empty"; the held page
        // at 2 against a file at 1 is the losing case.
        let (ours_c, ours_m, theirs_c) = if wins { (1, 0, theirs) } else { (2, 1, 1) };
        let page = conv(&rmclient::pageedit::blank_scene_layout(&[3u8; 16], "Tablet", paper, 1), theirs_c, 1);
        let mut docs = BTreeMap::new();
        docs.insert(
            doc.to_owned(),
            vec![
                (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
                (format!("{doc}.metadata"), meta("Migration", "DocumentType", "")),
                (format!("{doc}/p1.rm"), page.clone()),
            ],
        );
        w.publish(&docs).await;
        a.run(&user).await.unwrap();
        let rm = format!("{doc}/p1.rm");
        let file = read(&a.library, &rm);
        let held = conv(&rmclient::pageedit::blank_scene_layout(&author, "Mine", paper, 1), ours_c, ours_m);
        let merged = rmclient::lines::merge::read_into(&held, &file).unwrap();
        let dir = a.library.clone();
        let lib = rmclient::pageedit::Library { dir: &dir, author };
        let stored = rmclient::pageedit::store_lines(&lib, doc, &[("p1".into(), merged.clone())]).unwrap();
        assert!(stored.refused.is_empty());
        let o = a.run(&user).await.unwrap();
        assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty() && o.conflicts.is_empty(), "{o:?}");
        let o = b.run(&user).await.unwrap();
        assert!(o.conflicts.is_empty(), "{o:?}");
        let got = read(&b.library, &rm);
        assert_eq!(got, rmclient::lines::store::store_bytes(&merged).unwrap());
        if wins {
            assert_eq!(labels(&got), ["Tablet"], "the held layer went with the tree");
            assert_eq!(counter(&got), Some(theirs_c), "the tablet's Conversion adopted");
        } else {
            assert_eq!(labels(&got), ["Mine"], "the file was not read");
            assert_eq!(counter(&got), Some(ours_c));
        }
    }
    std::fs::remove_dir_all(&tmp).ok();
}

/// The layers foldout's edits on a page the tablet wrote (Normal_A_stroke_2_layers_v3.3.2, two
/// layers): a new layer, renamed, the bottom one hidden, the new one moved down, then the
/// second one merged into the first. The held scene is stored and synced; a second desktop
/// reads the page back with the layers as edited, every tablet block it did not edit intact
/// and every ID new (docs/traces/layers.md).
#[tokio::test]
async fn layer_edits_on_a_tablet_page_sync_to_another_desktop() {
    use rmclient::layers;
    use rmclient::lines::{BlockBody, File};
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet_api = paired(&base, "SERIAL-LAYERS", "remarkable").await;
    let mut w = Writer { c: reqwest::Client::new(), base: base.to_string().trim_end_matches('/').into(), token: tablet_api.user_token().await.unwrap(), generation: 0 };
    let desk = paired(&base, "desk-layers", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("layers-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let author = [7u8; 16];
    let doc = "44444444-4444-4444-8444-444444444444";
    let tablet = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/data/rm/Normal_A_stroke_2_layers_v3.3.2.rm")).unwrap();
    let mut docs = BTreeMap::new();
    docs.insert(
        doc.to_owned(),
        vec![
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta("Layers", "DocumentType", "")),
            (format!("{doc}/p1.rm"), tablet.clone()),
        ],
    );
    w.publish(&docs).await;
    assert_eq!(a.run(&user).await.unwrap().files_fetched, 3);
    let rm = format!("{doc}/p1.rm");
    assert_eq!(read(&a.library, &rm), tablet);

    // The foldout's ops, on the page read from disk (one load), as the shell applies them.
    let mut page = layers::Page::open(&read(&a.library, &rm), &author, false).unwrap();
    let before: Vec<String> = page.layers().into_iter().map(|l| l.name).collect();
    assert_eq!(before, ["Layer 1", "Layer 2"]);
    assert!(page.add_layer());
    assert!(page.set_name(2, "Desk"));
    assert!(page.set_visible(0, false));
    assert!(page.move_layer(2, 1));
    assert!(page.merge_down(2), "Layer 2, now on top, into Desk");
    let bytes = page.bytes();
    let dir = a.library.clone();
    let lib = rmclient::pageedit::Library { dir: &dir, author };
    rmclient::pageedit::store_lines(&lib, doc, &[("p1".into(), bytes.clone())]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty() && o.conflicts.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    let got = read(&b.library, &rm);
    // Stored through the app's writer, with its load (lines::store).
    assert_eq!(got, rmclient::lines::store::store_bytes(&bytes).unwrap());

    let f = File::read(&got).unwrap();
    let ls = layers::layers(&f);
    assert_eq!(ls.iter().map(|l| (l.name.as_str(), l.visible)).collect::<Vec<_>>(), [("Layer 1", false), ("Desk", true)]);
    assert_eq!(layers::current(&f), 1);
    // The tablet's moves are kept as written and its root text's content too (the app's writer
    // adds the fields a 3.3 file left out, lines::store); its items are kept or tombstoned.
    let old = File::read(&tablet).unwrap();
    for bl in &old.blocks {
        match &bl.body {
            BlockBody::TreeMove(_) => assert!(f.blocks.contains(bl), "{bl:?}"),
            BlockBody::RootText(r) => {
                let got = f.blocks.iter().find_map(|b| match &b.body {
                    BlockBody::RootText(g) => Some(g),
                    _ => None,
                });
                let got = got.expect("root text kept");
                assert_eq!((&got.id, &got.text, &got.pos, &got.width), (&r.id, &r.text, &r.pos, &r.width));
            }
            // A deleted run may have joined the run before it (FUN_1408ce450), so the ID is
            // looked up in the runs.
            BlockBody::Item(i) => {
                let id = i.id.unwrap();
                let held = f.items().any(|(_, j)| {
                    let (s, n) = (j.id.unwrap(), u64::from(j.deleted_length.unwrap_or(0).max(1)));
                    j.parent == i.parent && s.author == id.author && (s.counter..s.counter + n).contains(&id.counter)
                });
                assert!(held, "{i:?}");
            }
            _ => {}
        }
    }
    // Every ID the edits made is ours and above everything the tablet wrote.
    let ours = f.authors().find(|x| x.uuid == author).unwrap().index;
    let top = layers::clock(&old);
    for (_, i) in f.items() {
        if old.items().all(|(_, j)| j.id != i.id) {
            let id = i.id.unwrap();
            assert!(id.author == ours && id.counter > top, "{id}");
        }
    }
    // Layer 1 is hidden, so the second desktop draws only Desk, which holds Layer 2's strokes:
    // as many as the tablet's Layer 2 drew.
    let drawn = |f: &File| {
        let mut n = 0;
        rmclient::scene::Scene::from_file(f).walk(&mut |_, _| n += 1);
        n
    };
    let mut only2 = old.clone();
    for b in &mut only2.blocks {
        if let BlockBody::TreeNode(n) = &mut b.body
            && n.id == Some(layers::layers(&old)[0].node)
            && let Some(v) = n.visible.as_mut()
        {
            v.value = Some(0);
        }
    }
    assert!(drawn(&only2) > 0);
    assert_eq!(drawn(&f), drawn(&only2));
}
