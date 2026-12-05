//! Images on pages through sync: a desktop places a picture on a page the tablet wrote, then
//! moves it, and a second desktop reads each state back from the bench. The edits are
//! rmclient::sceneedit's (what the document view's drop, paste and selection run), the picture
//! is stored by images::place::persist and the page by store_lines, as the store set does
//! (docs/traces/images.md 5).
use std::path::Path;

use rmclient::api::{Api, Cloud};
use rmclient::images::place::{self, Picture};
use rmclient::lines::{File, Id, ImageValue, ItemValue, images_table};
use rmclient::sceneedit::{PageScene, Selected};
use rmclient::sync::{Syncer, Transport, goog_hash};
use rmclient::undo::Stack;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

async fn paired(base: &url::Url, id: &str, desc: &str) -> Api {
    let c = reqwest::Client::new();
    let code: Value = c.post(base.join("/bench/v1/otc").unwrap()).send().await.unwrap().json().await.unwrap();
    let mut api = Api::new(Cloud::Bench(base.clone()), id.into(), None).unwrap();
    api.pair_as(code["code"].as_str().unwrap(), desc).await.unwrap();
    api.refresh_user_token().await.unwrap();
    api
}

/// The fake tablet's upload of one document, v3, as sync.rs's Writer does it.
async fn publish(base: &str, token: &str, id: &str, files: &[(String, Vec<u8>)]) {
    let c = reqwest::Client::new();
    let put = |hash: String, name: String, body: Vec<u8>| {
        let c = c.clone();
        async move {
            let r = c
                .put(format!("{base}/sync/v3/files/{hash}"))
                .bearer_auth(token)
                .header("rm-filename", &name)
                .header("x-goog-hash", goog_hash(&body))
                .body(body)
                .send()
                .await
                .unwrap();
            assert!(r.status().is_success(), "{name}: {}", r.status());
        }
    };
    let mut files: Vec<&(String, Vec<u8>)> = files.iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let (mut schema, mut raw, mut size) = (String::from("3\n"), Vec::new(), 0);
    for (name, body) in &files {
        let h = sha(body);
        put(h.clone(), name.clone(), body.clone()).await;
        schema.push_str(&format!("{h}:80000000:{name}:0:{}\n", body.len()));
        raw.extend(hex::decode(&h).unwrap());
        size += body.len();
    }
    let eh = sha(&raw);
    put(eh.clone(), format!("{id}.docSchema"), schema.clone().into_bytes()).await;
    let index = format!("3\n{eh}:80000000:{id}:{}:{size}\n", files.len());
    let root = sha(&hex::decode(&eh).unwrap());
    put(root.clone(), "root.docSchema".into(), index.into_bytes()).await;
    let r = c
        .put(format!("{base}/sync/v3/root"))
        .bearer_auth(token)
        .header("x-goog-hash", goog_hash(root.as_bytes()))
        .json(&json!({"hash": root, "generation": 0, "broadcast": true}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
}

/// The page's live images: item ID, value, move ID.
fn live_images(lib: &Path, rm: &str) -> Vec<(Id, ImageValue, Option<Id>)> {
    let f = File::read(&std::fs::read(lib.join(rm)).unwrap()).unwrap();
    f.items()
        .filter_map(|(_, i)| match i.value.as_ref().map(|v| &v.v) {
            Some(ItemValue::Raw { kind: 7, bytes }) => Some((i.id.unwrap(), ImageValue::read(bytes).unwrap(), rmclient::lines::image_ids(bytes).unwrap().2)),
            _ => None,
        })
        .collect()
}

fn table(lib: &Path, rm: &str) -> Vec<([u8; 16], String)> {
    let f = File::read(&std::fs::read(lib.join(rm)).unwrap()).unwrap();
    f.blocks
        .iter()
        .find_map(|b| match &b.body {
            rmclient::lines::BlockBody::Raw(t) if b.tag == rmclient::lines::tag::SCENE_IMAGES_TABLE => Some(images_table(t).unwrap()),
            _ => None,
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_placed_and_moved_image_syncs_intact_to_a_second_desktop() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/data/rm/Color_and_tool_v3.14.4.rm");
    let page = std::fs::read(&fixture).unwrap();
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet = paired(&base, "SERIAL-IMG", "remarkable").await;
    let token = tablet.user_token().await.unwrap();
    let desk = paired(&base, "desk-img", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("images-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let doc = "55555555-5555-4555-8555-555555555555";
    let pid = "p1";
    let rm = format!("{doc}/{pid}.rm");
    let meta = json!({"visibleName": "Pictures", "type": "DocumentType", "parent": "", "lastModified": "1764633600000", "createdTime": "1764633600000", "pinned": false});
    publish(
        base.as_str().trim_end_matches('/'),
        &token,
        doc,
        &[
            (format!("{doc}.content"), br#"{"fileType":"notebook","formatVersion":1,"pageCount":1,"pages":["p1"]}"#.to_vec()),
            (format!("{doc}.metadata"), meta.to_string().into_bytes()),
            (rm.clone(), page.clone()),
        ],
    )
    .await;
    a.run(&user).await.unwrap();

    // Place a 64 x 48 picture with a transparent band (stored as PNG) at (200, 300).
    let (w, h) = (64u32, 48u32);
    let rgba = (0..w * h).flat_map(|i| [(i % w * 4) as u8, (i / w * 5) as u8, 128, if i / w < 8 { 0 } else { 255 }]).collect();
    let pic = Picture { w, h, rgba, alpha: true };
    let author = [9u8; 16];
    let dir = a.library.clone();
    let lib = rmclient::pageedit::Library { dir: &dir, author };
    let mut scene = PageScene::load(&std::fs::read(a.library.join(&rm)).unwrap(), &author).unwrap();
    let layer = scene.current_layer().unwrap();
    let stored = place::persist(&a.library, doc, pid, &pic).unwrap();
    assert!(stored.name.ends_with(".png"));
    assert!(a.library.join(format!("{doc}/{pid}.staleresources")).exists());
    let mut stack: Stack<PageScene> = Stack::new();
    let (action, sel) = scene.place_image(layer, &stored, (200.0, 300.0)).unwrap();
    stack.push(Box::new(action), &mut scene);
    // A sync while the page is still held (before the store set flushes): the marker holds
    // the document back, and the new picture stays as it is.
    let res = format!("{doc}/{pid}/{}", stored.name);
    a.run(&user).await.unwrap();
    assert!(a.library.join(&res).is_file(), "the picture survives a sync before the store");
    for m in [".deleted", ".tombstone"] {
        assert!(!a.library.join(format!("{res}{m}")).exists(), "no {m} beside it");
    }
    rmclient::pageedit::store_lines(&lib, doc, &[(pid.into(), scene.write())]).unwrap();
    assert!(!a.library.join(format!("{doc}/{pid}.staleresources")).exists(), "the store clears the marker");
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 2 && o.hash_mismatches.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    assert_eq!(std::fs::read(b.library.join(&res)).unwrap(), std::fs::read(a.library.join(&res)).unwrap(), "the picture arrives byte for byte");
    assert_eq!(table(&b.library, &rm), vec![(stored.key, stored.name.clone())]);
    let got = live_images(&b.library, &rm);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, sel[0].ids[0]);
    assert_eq!(got[0].1.key, stored.key);
    assert_eq!(got[0].1.verts, vec![[168.0, 276.0, 0.0, 0.0], [232.0, 276.0, 1.0, 0.0], [232.0, 324.0, 1.0, 1.0], [168.0, 324.0, 0.0, 1.0]]);
    assert_eq!(rmclient::images::geometry(&got[0].1).unwrap(), [64.0, 0.0, 0.0, 48.0, 200.0, 300.0]);

    // Move it 100 right: a new item with the old one's ID as its move ID, same key and file.
    let (action, moved) = scene.commit_transform(&[Selected { parent: layer, ids: sel[0].ids.clone() }], [1.0, 0.0, 0.0, 1.0, 100.0, 0.0]).unwrap();
    for x in action {
        stack.push(x, &mut scene);
    }
    rmclient::pageedit::store_lines(&lib, doc, &[(pid.into(), scene.write())]).unwrap();
    a.run(&user).await.unwrap();
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    let got = live_images(&b.library, &rm);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].0, got[0].2), (moved[0].ids[0], Some(sel[0].ids[0])));
    assert_eq!(got[0].1.key, stored.key);
    assert_eq!(got[0].1.verts[0], [268.0, 276.0, 0.0, 0.0]);
    assert!(b.library.join(&res).is_file(), "the file stays referenced");
}
