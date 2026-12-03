//! Test tool: fills a bench account's library the way a tablet would, so rmclient's sync and
//! library grid have something to show. Pairs as a tablet, uploads a small v3 tree (a folder, a
//! notebook, a PDF inside the folder, an ebook, a favorite and a trashed document) and moves
//! the root with broadcast, so paired desktops get SyncComplete. Replaces whatever tree the
//! account had.
//!
//!   cargo run --release --bin seed-library [-- http://127.0.0.1:8085]
use anyhow::{Context, Result, ensure};
use rmclient::sync::goog_hash;
use rmclient_e2e::pair_on_bench;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn meta(name: &str, kind: &str, parent: &str, pinned: bool, age_min: i64) -> Vec<u8> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let t = (now - age_min * 60_000).to_string();
    json!({"visibleName": name, "type": kind, "parent": parent, "lastModified": t, "createdTime": t, "pinned": pinned})
        .to_string()
        .into_bytes()
}

fn content(file_type: &str, pages: i64) -> Vec<u8> {
    json!({"fileType": file_type, "pageCount": pages}).to_string().into_bytes()
}

#[tokio::main]
async fn main() -> Result<()> {
    let base = url::Url::parse(&std::env::args().nth(1).unwrap_or_else(|| "http://127.0.0.1:8085".into()))?;
    let mut api = pair_on_bench(&base, &format!("SEED-{}", std::process::id()), "remarkable").await?;
    api.refresh_user_token().await?;
    let token = api.user_token().await?;
    let c = reqwest::Client::new();
    let root_url = |p: &str| base.join(p).unwrap();

    let id = |n: u8| format!("{n:08x}-0000-4000-8000-{n:012x}");
    let (folder, notes, manual, novel, paper, old) = (id(1), id(2), id(3), id(4), id(5), id(6));
    let docs: Vec<(String, Vec<(String, Vec<u8>)>)> = vec![
        (folder.clone(), vec![(format!("{folder}.metadata"), meta("Meetings", "CollectionType", "", false, 60))]),
        (
            notes.clone(),
            vec![
                (format!("{notes}.content"), content("notebook", 3)),
                (format!("{notes}.metadata"), meta("Notes", "DocumentType", "", false, 5)),
                (format!("{notes}/p1.rm"), b"page one".to_vec()),
            ],
        ),
        (
            manual.clone(),
            vec![
                (format!("{manual}.content"), content("pdf", 12)),
                (format!("{manual}.metadata"), meta("Manual", "DocumentType", &folder, false, 30)),
                (format!("{manual}.pdf"), b"%PDF-1.4 bench placeholder".to_vec()),
            ],
        ),
        (
            novel.clone(),
            vec![
                (format!("{novel}.content"), content("epub", 200)),
                (format!("{novel}.metadata"), meta("Novel", "DocumentType", "", false, 120)),
                (format!("{novel}.epub"), b"bench placeholder epub".to_vec()),
            ],
        ),
        (
            paper.clone(),
            vec![
                (format!("{paper}.content"), content("pdf", 0)),
                (format!("{paper}.metadata"), meta("Pinned paper", "DocumentType", "", true, 15)),
                (format!("{paper}.pdf"), b"%PDF-1.4 another placeholder".to_vec()),
            ],
        ),
        (
            old.clone(),
            vec![
                (format!("{old}.content"), content("notebook", 1)),
                (format!("{old}.metadata"), meta("Old notes", "DocumentType", "trash", false, 600)),
            ],
        ),
    ];

    let put = |hash: String, name: String, body: Vec<u8>| {
        let (c, url, token) = (c.clone(), root_url(&format!("/sync/v3/files/{hash}")), token.clone());
        async move {
            let r = c.put(url).bearer_auth(&token).header("rm-filename", &name).header("x-goog-hash", goog_hash(&body)).body(body).send().await?;
            ensure!(r.status().is_success(), "{name}: {}", r.status());
            anyhow::Ok(())
        }
    };
    let mut index = String::from("3\n");
    let mut index_raw = Vec::new();
    for (eid, files) in &docs {
        let mut schema = String::from("3\n");
        let (mut raw, mut size) = (Vec::new(), 0);
        for (name, body) in files {
            let h = sha(body);
            put(h.clone(), name.clone(), body.clone()).await?;
            schema.push_str(&format!("{h}:80000000:{name}:0:{}\n", body.len()));
            raw.extend(hex::decode(&h)?);
            size += body.len();
        }
        let eh = sha(&raw);
        put(eh.clone(), format!("{eid}.docSchema"), schema.into_bytes()).await?;
        index.push_str(&format!("{eh}:80000000:{eid}:{}:{size}\n", files.len()));
        index_raw.extend(hex::decode(&eh)?);
    }
    let root = sha(&index_raw);
    put(root.clone(), "root.docSchema".into(), index.into_bytes()).await?;

    let cur = c.get(root_url("/sync/v4/root")).bearer_auth(&token).send().await?;
    let generation = if cur.status() == 404 { 0 } else { cur.json::<Value>().await?["generation"].as_i64().context("no generation")? };
    let r = c
        .put(root_url("/sync/v3/root"))
        .bearer_auth(&token)
        .header("x-goog-hash", goog_hash(root.as_bytes()))
        .json(&json!({"hash": root, "generation": generation, "broadcast": true}))
        .send()
        .await?;
    ensure!(r.status().is_success(), "root: {}", r.status());
    println!("seeded {} entries, root {root}, generation {}", docs.len(), r.json::<Value>().await?["generation"]);
    Ok(())
}
