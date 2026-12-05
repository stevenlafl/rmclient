//! A custom template synced from the bench: a fake tablet publishes a TemplateType entry (its
//! `.metadata` and `.template`), rmclient's sync mirrors it, and a page whose template register
//! is `<id>:p` draws it (docs/traces/templates.md 8.3). The template is one we wrote.
use std::collections::BTreeMap;

use rmclient::api::{Api, Cloud};
use rmclient::ink::{Canvas, Xform};
use rmclient::sync::{Syncer, Transport, goog_hash};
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

/// The tablet's upload of one v3 tree (as tests/sync.rs Writer::publish, one generation).
async fn publish(base: &str, token: &str, docs: &BTreeMap<String, Vec<(String, Vec<u8>)>>) {
    let c = reqwest::Client::new();
    let put = |hash: String, name: String, body: Vec<u8>| {
        let c = c.clone();
        async move {
            let r = c
                .put(format!("{base}/sync/v3/files/{hash}"))
                .bearer_auth(token)
                .header("rm-filename", name.as_str())
                .header("x-goog-hash", goog_hash(&body))
                .body(body)
                .send()
                .await
                .unwrap();
            assert!(r.status().is_success(), "{name}: {}", r.status());
        }
    };
    let mut index = String::from("3\n");
    let mut index_hashes = Vec::new();
    for (id, files) in docs {
        let mut files: Vec<&(String, Vec<u8>)> = files.iter().collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let (mut schema, mut raw, mut size) = (String::from("3\n"), Vec::new(), 0);
        for (name, body) in files.iter().map(|f| (&f.0, &f.1)) {
            let h = sha(body);
            put(h.clone(), name.clone(), body.clone()).await;
            schema.push_str(&format!("{h}:80000000:{name}:0:{}\n", body.len()));
            raw.extend(hex::decode(&h).unwrap());
            size += body.len();
        }
        let eh = sha(&raw);
        put(eh.clone(), format!("{id}.docSchema"), schema.clone().into_bytes()).await;
        index.push_str(&format!("{eh}:80000000:{id}:{}:{size}\n", files.len()));
        index_hashes.extend(hex::decode(&eh).unwrap());
    }
    let root = sha(&index_hashes);
    put(root.clone(), "root.docSchema".into(), index.into_bytes()).await;
    let cur = c.get(format!("{base}/sync/v4/root")).bearer_auth(token).send().await.unwrap();
    let generation = if cur.status().is_success() { cur.json::<Value>().await.unwrap()["generation"].as_i64().unwrap() } else { 0 };
    let r = c
        .put(format!("{base}/sync/v3/root"))
        .bearer_auth(token)
        .header("x-goog-hash", goog_hash(root.as_bytes()))
        .json(&json!({"hash": root, "generation": generation, "broadcast": true}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
}

/// One horizontal default-styled line across the template at y = 100: drawn in the
/// desktop's LightTheme pen, Qt::lightGray.
const TEMPLATE: &str = r#"{
    "name": "Bench Rule", "author": "rmclient tests", "templateVersion": "1.0.0",
    "formatVersion": 1, "categories": ["Lines"], "orientation": "portrait",
    "items": [{"type": "path", "data": ["M", 0, 100, "L", "templateWidth", 100]}]
}"#;

#[tokio::test]
async fn a_synced_template_document_draws_on_its_page() {
    let addr = rmclient_e2e::spawn_bench("127.0.0.1:0", rmbench::Config::default()).await.unwrap();
    let base = url::Url::parse(&format!("http://{addr}")).unwrap();
    let mut tablet = paired(&base, "SERIAL-T", "remarkable").await;
    let token = tablet.user_token().await.unwrap();
    let desk = paired(&base, "desk-t", "desktop-windows").await;
    let user = desk.user.as_ref().unwrap().user_id();

    let id = "77777777-7777-4777-8777-777777777777";
    let meta = json!({"visibleName": "Bench Rule", "type": "TemplateType", "parent": "", "lastModified": "1764633600000", "createdTime": "1764633600000", "pinned": false});
    let mut docs = BTreeMap::new();
    docs.insert(id.to_owned(), vec![(format!("{id}.metadata"), meta.to_string().into_bytes()), (format!("{id}.template"), TEMPLATE.as_bytes().to_vec())]);
    publish(base.as_str().trim_end_matches('/'), &token, &docs).await;

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("templates-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let lib = dir.join("library");
    let mut d = Syncer { t: Transport::new(desk.clone()).unwrap(), library: lib.clone(), tree_file: dir.join("tree.json"), reports: Default::default(), progress: Default::default() };
    let o = d.run(&user).await.unwrap();
    assert_eq!(o.files_fetched, 2, "{o:?}");
    assert_eq!(std::fs::read(lib.join(format!("{id}.template"))).unwrap(), TEMPLATE.as_bytes());

    // The library load hands the TemplateType entry to the templates (addCustomTemplate).
    let entries = rmclient::library::load(&lib);
    rmclient::template::sync_custom(&lib, &entries);
    assert!(rmclient::template::for_page(&format!("{id}:l"), (1404.0, 1872.0)).is_none(), "portrait only");
    let t = rmclient::template::for_page(&format!("{id}:p"), (1404.0, 1872.0)).expect("the custom template");
    // A tile over scene x -10..10, y 96..104: the line crosses it at y = 100.
    let mut tile = Canvas::new(20, 8, 0xffffffff);
    t.draw(&mut tile, Xform { m11: 1.0, m22: 1.0, dx: 10.0, dy: -96.0 }, (1404.0, 1872.0));
    let row = |y: usize| tile.px[y * 20..(y + 1) * 20].to_vec();
    assert!(row(4).iter().chain(row(3).iter()).any(|&p| p != 0xffffffff), "the line is drawn");
    assert!(row(0).iter().all(|&p| p == 0xffffffff) && row(7).iter().all(|&p| p == 0xffffffff));

    // The tablet drops the template: removeCustomTemplate, and the name draws nothing.
    docs.clear();
    publish(base.as_str().trim_end_matches('/'), &token, &docs).await;
    d.run(&user).await.unwrap();
    let entries = rmclient::library::load(&lib);
    rmclient::template::sync_custom(&lib, &entries);
    assert!(rmclient::template::for_page(&format!("{id}:p"), (1404.0, 1872.0)).is_none());
    std::fs::remove_dir_all(&dir).ok();
}
