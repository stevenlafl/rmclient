//! The selection tool's edits through sync: a desktop deletes a stroke the tablet wrote, then
//! undoes it, and a second desktop reads each state back from the bench. The edits are
//! rmclient::sceneedit's (what the document view's Delete and Undo run) and the page is
//! written by store_lines, as the store set does (docs/traces/selection.md).
use std::path::Path;

use rmclient::api::{Api, Cloud};
use rmclient::lines::{BlockBody, File, Id, ItemValue};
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

/// The page's live lines in the file: item ID and move ID.
fn live_lines(lib: &Path, rm: &str) -> Vec<(Id, Option<Id>)> {
    let f = File::read(&std::fs::read(lib.join(rm)).unwrap()).unwrap();
    f.items()
        .filter_map(|(_, i)| match i.value.as_ref().map(|v| &v.v) {
            Some(ItemValue::Line(l)) => Some((i.id.unwrap(), l.move_id)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_deleted_stroke_syncs_as_a_tombstone_and_its_undo_as_a_new_item() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/data/rm/Color_and_tool_v3.14.4.rm");
    let page = std::fs::read(&fixture).unwrap();
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet = paired(&base, "SERIAL-SEL", "remarkable").await;
    let token = tablet.user_token().await.unwrap();
    let desk = paired(&base, "desk-sel", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();
    let tmp = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("selection-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    let syncer = |name: &str| Syncer { t: Transport::new(desk.clone()).unwrap(), library: tmp.join(name).join("library"), tree_file: tmp.join(name).join("tree.json"), reports: Default::default(), progress: Default::default() };
    let (mut a, mut b) = (syncer("a"), syncer("b"));
    let doc = "44444444-4444-4444-8444-444444444444";
    let rm = format!("{doc}/p1.rm");
    let meta = json!({"visibleName": "Strokes", "type": "DocumentType", "parent": "", "lastModified": "1764633600000", "createdTime": "1764633600000", "pinned": false});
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
    let before = live_lines(&a.library, &rm);

    // Select one stroke and press Delete.
    let author = [9u8; 16];
    let dir = a.library.clone();
    let lib = rmclient::pageedit::Library { dir: &dir, author };
    let mut scene = PageScene::load(&std::fs::read(a.library.join(&rm)).unwrap(), &author).unwrap();
    let layer = scene.current_layer().unwrap();
    let target = scene.live(layer).find(|n| matches!(n.value.as_ref().map(|v| &v.v), Some(ItemValue::Line(_)))).unwrap().id;
    let mut stack: Stack<PageScene> = Stack::new();
    let action = scene.delete_selected(&[Selected { parent: layer, ids: vec![target] }]).unwrap();
    stack.push(Box::new(action), &mut scene);
    rmclient::pageedit::store_lines(&lib, doc, &[("p1".into(), scene.write())]).unwrap();
    let o = a.run(&user).await.unwrap();
    assert!(o.files_uploaded >= 1 && o.hash_mismatches.is_empty(), "{o:?}");
    let o = b.run(&user).await.unwrap();
    assert!(o.conflicts.is_empty(), "{o:?}");
    let got = File::read(&std::fs::read(b.library.join(&rm)).unwrap()).unwrap();
    let holds = |i: &rmclient::lines::Item| {
        let (id, n) = (i.id.unwrap(), u64::from(i.deleted_length.unwrap_or(0).max(1)));
        id.author == target.author && id.counter <= target.counter && target.counter < id.counter + n
    };
    let tomb = got.blocks.iter().find(|bl| matches!(&bl.body, BlockBody::Item(i) if i.value.is_none() && holds(i)));
    // A deleted line keeps its block type (0x05 with no value) unless a run before it took it in.
    let heads = |bl: &rmclient::lines::Block| matches!(&bl.body, BlockBody::Item(i) if i.id == Some(target));
    assert!(tomb.is_some_and(|t| !heads(t) || t.tag == rmclient::lines::tag::LINE_ITEM), "the stroke is deleted, as a line block");
    assert!(got.authors().any(|x| x.uuid == author), "our author joined the table");
    let after = live_lines(&b.library, &rm);
    assert_eq!(after.len(), before.len() - 1);

    // Undo: the stroke comes back under a new ID of ours, its move ID the old ID.
    assert!(stack.undo(&mut scene));
    rmclient::pageedit::store_lines(&lib, doc, &[("p1".into(), scene.write())]).unwrap();
    a.run(&user).await.unwrap();
    b.run(&user).await.unwrap();
    let back = live_lines(&b.library, &rm);
    assert_eq!(back.len(), before.len());
    let ours = scene.author;
    assert!(back.iter().any(|(id, mv)| id.author == ours && *mv == Some(target)), "{back:?}");
}
