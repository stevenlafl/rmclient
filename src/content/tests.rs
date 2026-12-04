use super::*;
use serde_json::json;
use std::path::PathBuf;

fn data(p: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(p)
}

#[test]
fn doubles_are_written_as_qt_writes_them() {
    let t = std::fs::read_to_string(data("qtjson/doubles.tsv")).unwrap();
    let mut n = 0;
    for l in t.lines().filter(|l| !l.starts_with('#')) {
        let (d, want) = l.split_once('\t').unwrap();
        let d: f64 = d.parse().unwrap();
        assert_eq!(qt_double(d), want, "{d:?}");
        n += 1;
    }
    assert!(n > 3000);
}

#[test]
fn documents_are_written_as_qt_writes_them() {
    for name in ["content", "nested"] {
        let v: Value = serde_json::from_slice(&std::fs::read(data(&format!("qtjson/{name}.in.json"))).unwrap()).unwrap();
        let want = std::fs::read(data(&format!("qtjson/{name}.qt.json"))).unwrap();
        assert_eq!(String::from_utf8(qt_json(&v)).unwrap(), String::from_utf8(want).unwrap(), "{name}");
    }
}

const U1: &str = "11111111-1111-4111-8111-111111111111";
const U2: &str = "22222222-2222-4222-8222-222222222222";
const U3: &str = "33333333-3333-4333-8333-333333333333";

fn reg(ts: &str, v: Value) -> Value {
    json!({"timestamp": ts, "value": v})
}

fn content(uuids: &[(&str, u16)], pages: Vec<Value>) -> Value {
    let u: Vec<Value> = uuids.iter().map(|(u, i)| json!({"first": u, "second": i})).collect();
    json!({
        "formatVersion": 2,
        "fileType": "notebook",
        "cPages": {"uuids": u, "pages": pages, "original": reg("0:0", json!(-1)), "lastOpened": reg("1:1", json!("p1"))},
    })
}

fn page(id: &str, idx: (&str, &str)) -> Value {
    json!({"id": id, "idx": reg(idx.0, json!(idx.1))})
}

fn merge(a: &Value, b: &Value) -> Value {
    let dir = Path::new("/nonexistent-rmclient-test");
    match resolve(&qt_json(a), &qt_json(b), dir, Preset::Theirs) {
        Resolution::Merged(m) => serde_json::from_slice(&m).unwrap(),
        r => panic!("{r:?}"),
    }
}

/// cPages with author indexes replaced by their UUIDs, pages keyed by id, so two merges can be
/// compared whatever numbering each gave the authors.
fn canonical(c: &Value) -> Value {
    let c = &c["cPages"];
    let authors: HashMap<u64, String> =
        c["uuids"].as_array().unwrap().iter().map(|u| (u["second"].as_u64().unwrap(), u["first"].as_str().unwrap().to_string())).collect();
    fn walk(v: &Value, a: &HashMap<u64, String>) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .map(|(k, v)| {
                        if k == "timestamp" {
                            let (x, n) = v.as_str().unwrap().split_once(':').unwrap();
                            let u = a.get(&x.parse().unwrap()).cloned().unwrap_or_default();
                            (k.clone(), json!(format!("{u}:{n}")))
                        } else {
                            (k.clone(), walk(v, a))
                        }
                    })
                    .collect(),
            ),
            Value::Array(x) => Value::Array(x.iter().map(|v| walk(v, a)).collect()),
            v => v.clone(),
        }
    }
    let pages: Map<String, Value> = c["pages"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap().to_string(), walk(p, &authors))).collect();
    let order: Vec<Value> = c["pages"].as_array().unwrap().iter().map(|p| p["id"].clone()).collect();
    let mut uu: Vec<&String> = authors.values().collect();
    uu.sort();
    json!({"pages": pages, "order": order, "authors": uu, "original": walk(&c["original"], &authors), "lastOpened": walk(&c["lastOpened"], &authors)})
}

#[test]
fn merging_a_file_with_itself_changes_nothing() {
    let a = content(&[(U1, 1), (U2, 2)], vec![page("p1", ("1:1", "ba")), page("p2", ("2:5", "bb")), page("p3", ("1:3", "bc"))]);
    let once = merge(&a, &a);
    assert_eq!(canonical(&once), canonical(&a));
    // What the merge writes is a fixed point, byte for byte.
    assert_eq!(qt_json(&merge(&once, &once)), qt_json(&once));
}

#[test]
fn merge_is_commutative_on_the_page_map() {
    let a = content(
        &[(U1, 1), (U2, 2)],
        vec![page("p1", ("1:1", "ba")), json!({"id": "p2", "idx": reg("1:2", json!("bb")), "template": reg("1:4", json!("Lined"))})],
    );
    // The other side numbers the same authors the other way round and adds an author.
    let b = content(
        &[(U2, 1), (U1, 2), (U3, 3)],
        vec![
            page("p1", ("2:1", "ba")),
            json!({"id": "p2", "idx": reg("2:2", json!("bb")), "template": reg("1:4", json!("Grid")), "deleted": reg("3:9", json!(1))}),
            page("p4", ("3:7", "bd")),
        ],
    );
    assert_eq!(canonical(&merge(&a, &b)), canonical(&merge(&b, &a)));
}

#[test]
fn an_ancestor_merged_with_its_descendant_gives_the_descendant() {
    let base = content(&[(U1, 1)], vec![page("p1", ("1:1", "ba")), page("p2", ("1:2", "bb"))]);
    let next = content(
        &[(U1, 1), (U2, 2)],
        vec![
            json!({"id": "p1", "idx": reg("2:10", json!("bc")), "template": reg("2:11", json!("Dots"))}),
            page("p2", ("1:2", "bb")),
            page("p3", ("2:12", "ba")),
        ],
    );
    let want = canonical(&merge(&next, &next));
    assert_eq!(canonical(&merge(&base, &next)), want);
    assert_eq!(canonical(&merge(&next, &base)), want);
}

#[test]
fn on_a_counter_tie_the_lower_uuid_wins() {
    let a = content(&[(U1, 1), (U2, 2)], vec![json!({"id": "p1", "idx": reg("1:1", json!("ba")), "template": reg("2:5", json!("from U2"))})]);
    let b = content(&[(U1, 1), (U2, 2)], vec![json!({"id": "p1", "idx": reg("1:1", json!("ba")), "template": reg("1:5", json!("from U1"))})]);
    for m in [merge(&a, &b), merge(&b, &a)] {
        assert_eq!(m["cPages"]["pages"][0]["template"]["value"], "from U1");
    }
}

#[test]
fn pages_are_written_in_idx_order_with_deleted_pages_last_by_id() {
    let c = content(
        &[(U1, 1)],
        vec![
            page("z", ("1:1", "bc")),
            json!({"id": "y", "idx": reg("1:2", json!("ba")), "deleted": reg("1:3", json!(1))}),
            page("x", ("1:4", "bb")),
            json!({"id": "w", "idx": reg("1:5", json!("bd")), "deleted": reg("1:6", json!(true))}),
            page("v", ("1:7", "bb")),
        ],
    );
    let m = merge(&c, &c);
    let ids: Vec<&str> = m["cPages"]["pages"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    // `deleted` reads as toInt(0) != 0 (FUN_140867bc0), so w's JSON `true` leaves it live,
    // ordered by its idx; only y is deleted.
    assert_eq!(ids, ["v", "x", "z", "w", "y"]);
    // deleted is written as an int (QJsonValue(int), FUN_14086aa50).
    assert_eq!(m["cPages"]["pages"][3]["deleted"]["value"], json!(0));
    assert_eq!(m["cPages"]["pages"][4]["deleted"]["value"], json!(1));
}

/// The register readers' fallbacks (FUN_140864c30 and the value readers): keys `1` and `2`
/// stand in for `timestamp` and `value`, toInt takes only whole int32 numbers, and a register
/// that is not an object reads as `{}`.
#[test]
fn registers_read_like_the_apps_json_readers() {
    let c = content(
        &[(U1, 1)],
        vec![
            json!({"id": "a", "idx": {"1": "1:1", "2": "ba"}, "deleted": {"1": "1:2", "2": 1}}),
            json!({"id": "b", "idx": reg("1:3", json!("bb")), "deleted": reg("1:4", json!(0.5))}),
            json!({"id": "c", "idx": reg("1:5", json!("bc")), "deleted": reg("1:6", json!(2147483648_i64))}),
            json!({"id": "d", "idx": reg("1:7", json!("bd")), "deleted": "yes", "redir": reg("1:8", json!(2.0))}),
        ],
    );
    let m = merge(&c, &c);
    let pages = m["cPages"]["pages"].as_array().unwrap();
    let ids: Vec<&str> = pages.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["b", "c", "d", "a"], "only a, through key 2, is deleted");
    assert_eq!(pages[2]["redir"]["value"], json!(2), "2.0 is a whole int32");
}

#[test]
fn registers_never_written_are_left_out_but_idx_original_and_last_opened_are_not() {
    let c = json!({"formatVersion": 2, "cPages": {"uuids": [{"first": U1, "second": 1}], "pages": [{"id": "p"}]}});
    let m = merge(&c, &c);
    let p = &m["cPages"]["pages"][0];
    assert_eq!(p, &json!({"id": "p", "idx": {"timestamp": "0:0", "value": ""}}));
    assert_eq!(m["cPages"]["original"], json!({"timestamp": "0:0", "value": -1}));
    assert_eq!(m["cPages"]["lastOpened"], json!({"timestamp": "0:0", "value": ""}));
}

#[test]
fn an_invalid_idx_keeps_its_letters() {
    assert_eq!(repair_idx("p", "bA1c".into()), "bc");
    assert_eq!(repair_idx("p", "12".into()), "a");
    assert_eq!(repair_idx("p", "".into()), "");
}

#[test]
fn unknown_keys_are_kept_and_theirs_win() {
    let mut a = content(&[(U1, 1)], vec![json!({"id": "p", "idx": reg("1:1", json!("ba")), "mine": 1, "both": "ours"})]);
    a["cPages"]["extraOurs"] = json!(true);
    let mut b = content(&[(U1, 1)], vec![json!({"id": "p", "idx": reg("1:1", json!("ba")), "both": "theirs"})]);
    b["cPages"]["deleted"] = json!(5);
    let m = merge(&a, &b);
    assert_eq!(m["cPages"]["extraOurs"], json!(true));
    assert!(m["cPages"].get("deleted").is_none());
    assert_eq!(m["cPages"]["pages"][0]["mine"], json!(1));
    assert_eq!(m["cPages"]["pages"][0]["both"], json!("theirs"));
}

#[test]
fn a_file_with_no_uuids_gets_the_twenty_default_authors() {
    let c = json!({"formatVersion": 2, "cPages": {"pages": [page("p", ("3:1", "ba"))]}});
    let m = merge(&c, &c);
    let u = m["cPages"]["uuids"].as_array().unwrap();
    assert_eq!(u.len(), 20);
    let three = u.iter().find(|e| e["second"] == 3).unwrap();
    assert_eq!(three["first"], DEFAULT_AUTHORS[2]);
}

#[test]
fn the_author_table_keeps_the_msvc_list_order() {
    let mut a = Authors::new();
    // Two UUIDs in one bucket and one in another: the second of the pair goes before the first.
    let mut same = Vec::new();
    let mut other = None;
    for n in 1u8..=255 {
        let mut u = [0u8; 16];
        u[0] = n;
        let b = fnv1a(&u) & 7;
        if b == fnv1a(&{
            let mut f = [0u8; 16];
            f[0] = 1;
            f
        }) & 7
        {
            same.push(u);
        } else if other.is_none() {
            other = Some(u);
        }
    }
    let other = other.unwrap();
    a.insert(same[0], 1);
    a.insert(other, 2);
    a.insert(same[1], 3);
    assert_eq!(a.list.iter().map(|e| e.1).collect::<Vec<_>>(), [3, 1, 2]);
    // Nine authors force a rehash to 64 buckets; every entry is kept and buckets stay together.
    for (i, u) in same[2..8].iter().enumerate() {
        a.insert(*u, 4 + i as u16);
    }
    assert_eq!(a.buckets, 64);
    assert_eq!(a.list.len(), 9);
    let bs: Vec<u64> = a.list.iter().map(|e| a.bucket(&e.0)).collect();
    for (i, b) in bs.iter().enumerate() {
        if let Some(j) = bs[..i].iter().rposition(|x| x == b) {
            assert!(bs[j..i].iter().all(|x| x == b), "bucket {b} split: {bs:?}");
        }
    }
}

#[test]
fn a_rehash_moves_each_node_to_the_front_of_its_bucket() {
    // Identity hash: 0 and 64 share bucket 0 of 8, so 64 goes in front of 0. The ninth insert
    // grows the table to 64 buckets; _Forced_rehash keeps 64 where it is (its bucket was
    // empty) and splices 0 in front of it.
    let (mut list, mut buckets) = (Vec::new(), 8usize);
    for k in [0u64, 64, 1, 2, 3, 4, 5, 6, 7] {
        msvc_insert(&mut list, &mut buckets, k, |k| *k);
    }
    assert_eq!(buckets, 64);
    assert_eq!(list, [0, 64, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn uuids_compare_in_string_order() {
    assert_eq!(uuid_text(&parse_uuid(U3).unwrap()), U3);
    assert!(parse_uuid(U1).unwrap() < parse_uuid(U2).unwrap());
    assert_eq!(parse_uuid("not-a-uuid"), None);
}

fn tags(v: &[(&str, u64)]) -> Vec<Tag> {
    v.iter().map(|(n, t)| Tag { name: n.to_string(), ts: *t, page: String::new() }).collect()
}

fn names(v: &[Tag]) -> Vec<(&str, u64)> {
    v.iter().map(|t| (t.name.as_str(), t.ts)).collect()
}

#[test]
fn tags_with_nothing_in_common_are_unioned_newest_first() {
    let m = merged_tags(tags(&[("a", 5), ("b", 1)]), tags(&[("b", 3), ("c", 2)]), false);
    assert_eq!(names(&m), [("a", 5), ("b", 3), ("c", 2)]);
}

#[test]
fn a_tag_removed_after_the_common_point_stays_removed() {
    // Both had a@2 and b@1; ours removed b.
    let m = merged_tags(tags(&[("a", 2)]), tags(&[("a", 2), ("b", 1)]), false);
    assert_eq!(names(&m), [("a", 2)]);
    // Theirs removed b.
    let m = merged_tags(tags(&[("a", 2), ("b", 1)]), tags(&[("a", 2)]), false);
    assert_eq!(names(&m), [("a", 2)]);
}

#[test]
fn a_tag_newer_than_the_common_point_is_kept() {
    let m = merged_tags(tags(&[("a", 1)]), tags(&[("b", 2), ("a", 1)]), false);
    assert_eq!(names(&m), [("b", 2), ("a", 1)]);
}

#[test]
fn equal_or_one_sided_tag_lists_come_back_unchanged() {
    let a = tags(&[("b", 1), ("a", 9)]);
    assert_eq!(merged_tags(a.clone(), vec![], false), a);
    assert_eq!(merged_tags(vec![], a.clone(), false), a);
    assert_eq!(names(&merged_tags(a.clone(), a.clone(), false)), [("a", 9), ("b", 1)]);
}

#[test]
fn page_tags_merge_per_page() {
    let t = |n: &str, ts: u64, p: &str| Tag { name: n.into(), ts, page: p.into() };
    let a = vec![t("x", 1, "p2"), t("y", 4, "p1"), t("lost", 1, "")];
    let b = vec![t("z", 3, "p1"), t("w", 2, "p3")];
    let m = merged_page_tags(a, b);
    let got: Vec<(&str, &str)> = m.iter().map(|t| (t.page.as_str(), t.name.as_str())).collect();
    assert_eq!(got, [("p1", "y"), ("p1", "z"), ("p2", "x"), ("p3", "w")]);
}

#[test]
fn tag_timestamps_are_written_as_doubles() {
    let v = tags_json(&tags(&[("a", 1_700_000_000_000)]));
    assert_eq!(String::from_utf8(qt_json(&v)).unwrap(), "[\n    {\n        \"name\": \"a\",\n        \"timestamp\": 1700000000000\n    }\n]\n");
}

fn scratch() -> PathBuf {
    let d = std::env::temp_dir().join(format!("rmclient-content-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_side_whose_pages_are_on_disk_wins() {
    let dir = scratch();
    std::fs::write(dir.join("p1.rm"), b"").unwrap();
    let ours = content(&[(U1, 1)], vec![page("p1", ("1:1", "ba"))]);
    let theirs = content(&[(U1, 1)], vec![page("p1", ("1:1", "ba")), page("p2", ("1:2", "bb"))]);
    assert_eq!(resolve(&qt_json(&ours), &qt_json(&theirs), &dir, Preset::Theirs), Resolution::Ours);
    assert_eq!(resolve(&qt_json(&theirs), &qt_json(&ours), &dir, Preset::Theirs), Resolution::Theirs);
    // A deleted page needs no file.
    let theirs_del = content(&[(U1, 1)], vec![page("p1", ("1:1", "ba")), json!({"id": "p2", "idx": reg("1:2", json!("bb")), "deleted": reg("1:3", json!(1))})]);
    assert!(matches!(resolve(&qt_json(&ours), &qt_json(&theirs_del), &dir, Preset::Theirs), Resolution::Merged(_)));
    // Neither matches: no resolution.
    let other = content(&[(U1, 1)], vec![page("p9", ("1:1", "ba"))]);
    assert_eq!(resolve(&qt_json(&other), &qt_json(&theirs), &dir, Preset::Theirs), Resolution::Unresolved);
    // PDF and EPUB skip the check.
    let mut pdf = theirs.clone();
    pdf["fileType"] = json!("pdf");
    assert!(matches!(resolve(&qt_json(&ours), &qt_json(&pdf), &dir, Preset::Theirs), Resolution::Merged(_)));
    std::fs::remove_file(dir.join("p1.rm")).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

#[test]
fn empty_files_and_two_non_v2_files_take_the_preset() {
    let dir = Path::new("/nonexistent-rmclient-test");
    let c = qt_json(&content(&[(U1, 1)], vec![]));
    assert_eq!(resolve(b"", &c, dir, Preset::Theirs), Resolution::Theirs);
    assert_eq!(resolve(&c, b"{}", dir, Preset::Ours), Resolution::Ours);
    let v1 = qt_json(&json!({"formatVersion": 1, "pages": ["p1"]}));
    let v3 = qt_json(&json!({"formatVersion": 3, "pages": ["p1"]}));
    let none = qt_json(&json!({"pages": ["p1"]}));
    assert_eq!(resolve(&v1, &v3, dir, Preset::Theirs), Resolution::Theirs);
    assert_eq!(resolve(&none, &v1, dir, Preset::Ours), Resolution::Ours);
}

#[test]
fn format_version_reads_as_qt_does() {
    let v = |j: Value| format_version(j.as_object().unwrap());
    assert_eq!(v(json!({})), 1);
    assert_eq!(v(json!({"formatVersion": 0})), 1);
    assert_eq!(v(json!({"formatVersion": -4})), 1);
    assert_eq!(v(json!({"formatVersion": "2"})), 1);
    assert_eq!(v(json!({"formatVersion": 2.5})), 1);
    assert_eq!(v(json!({"formatVersion": 2.0})), 2);
    assert_eq!(v(json!({"formatVersion": 3})), 3);
}

#[test]
fn appended_indexes_follow_the_app() {
    let seq: Vec<String> = std::iter::successors(Some("a".to_string()), |s| Some(idx_after(s))).skip(1).take(28).collect();
    assert_eq!(&seq[..3], ["ba", "bb", "bc"]);
    assert_eq!(&seq[24..28], ["by", "bz", "ca", "cb"]);
    assert_eq!(idx_after("mz"), "na");
    assert_eq!(idx_after("nz"), "oa");
    assert_eq!(idx_after("zy"), "zza");
    assert_eq!(idx_after("zz"), "zzaa");
    assert_eq!(idx_after(""), "aa");
    // Each key sorts after the one before it.
    let mut s = "a".to_string();
    for _ in 0..2000 {
        let n = idx_after(&s);
        assert!(n.as_bytes() > s.as_bytes(), "{s} -> {n}");
        s = n;
    }
}

#[test]
fn a_v1_file_converts_to_cpages() {
    let mut c = json!({
        "formatVersion": 1, "fileType": "pdf", "pageCount": 3, "zoomMode": "bestFit",
        "pages": ["p1", "p2", "p3"], "redirectionPageMap": [0, -1, 1], "originalPageCount": 2,
    });
    convert(c.as_object_mut().unwrap(), &["Blank".into(), "LS Grid".into()]);
    let r = |ts: &str, v: Value| reg(ts, v);
    let want = json!({
        "formatVersion": 2, "fileType": "pdf", "pageCount": 3, "zoomMode": "bestFit",
        "cPages": {
            "uuids": [{"first": DEFAULT_AUTHORS[0], "second": 1}],
            "pages": [
                {"id": "p1", "idx": r("1:2", json!("ba")), "template": r("1:2", json!("Blank")), "redir": r("1:2", json!(0))},
                {"id": "p2", "idx": r("1:2", json!("bb")), "template": r("1:2", json!("LS Grid"))},
                {"id": "p3", "idx": r("1:2", json!("bc")), "template": r("1:2", json!("Blank")), "redir": r("1:2", json!(1))},
            ],
            "original": r("1:1", json!(2)),
            "lastOpened": r("0:0", json!("")),
        },
    });
    assert_eq!(String::from_utf8(qt_json(&c)).unwrap(), String::from_utf8(qt_json(&want)).unwrap());
}

#[test]
fn conversion_edge_cases() {
    let redirs = |c: &Value| -> Vec<Option<i64>> {
        c["cPages"]["pages"].as_array().unwrap().iter().map(|p| p.get("redir").map(|r| r["value"].as_i64().unwrap())).collect()
    };
    // A map of the wrong length: each page points at its own index.
    let mut c = json!({"pages": ["a", "b", "c"], "redirectionPageMap": [0, 1], "originalPageCount": 3});
    convert(c.as_object_mut().unwrap(), &[]);
    assert_eq!(redirs(&c), [Some(0), Some(1), Some(2)]);
    // An entry out of range rejects the map, but `original` still takes the count.
    let mut c = json!({"pages": ["a", "b"], "redirectionPageMap": [0, 5], "originalPageCount": 2});
    convert(c.as_object_mut().unwrap(), &[]);
    assert_eq!(redirs(&c), [None, None]);
    assert_eq!(c["cPages"]["original"], reg("1:1", json!(2)));
    // No map: no redir, `original` stays unset, templates default to Blank.
    let mut c = json!({"pages": ["a", "a", "b"]});
    convert(c.as_object_mut().unwrap(), &["Grid".into()]);
    assert_eq!(redirs(&c), [None, None]);
    assert_eq!(c["pageCount"], json!(2));
    assert_eq!(c["cPages"]["original"], reg("0:0", json!(-1)));
    let t: Vec<&str> = c["cPages"]["pages"].as_array().unwrap().iter().map(|p| p["template"]["value"].as_str().unwrap()).collect();
    assert_eq!(t, ["Grid", "Blank"]);
    assert_eq!(templates("Grid\r\n  Lines \n\nDots\n"), ["Grid", "Lines"]);
}

#[test]
fn a_v1_side_is_converted_and_merged() {
    let root = scratch();
    let folder = root.join("doc");
    std::fs::create_dir_all(&folder).unwrap();
    for p in ["p1", "p2"] {
        std::fs::write(folder.join(format!("{p}.rm")), b"").unwrap();
    }
    std::fs::write(root.join("doc.pagedata"), "Grid\nLines\n").unwrap();
    let ours = json!({"formatVersion": 1, "fileType": "notebook", "pages": ["p1"]});
    let theirs = content(&[(DEFAULT_AUTHORS[0], 1)], vec![page("p1", ("1:2", "ba")), page("p2", ("1:3", "bb"))]);
    let m = match resolve(&qt_json(&ours), &qt_json(&theirs), &folder, Preset::Theirs) {
        Resolution::Merged(m) => serde_json::from_slice::<Value>(&m).unwrap(),
        r => panic!("{r:?}"),
    };
    let pages = m["cPages"]["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0]["template"], reg("1:2", json!("Grid")));
    assert_eq!(pages[1]["id"], json!("p2"));
    for f in ["doc/p1.rm", "doc/p2.rm", "doc.pagedata"] {
        std::fs::remove_file(root.join(f)).unwrap();
    }
    std::fs::remove_dir(&folder).unwrap();
    std::fs::remove_dir(&root).unwrap();
}

#[test]
fn the_merged_file_is_a_copy_of_the_preset_side_with_cpages_and_tags_replaced() {
    let mut a = content(&[(U1, 1)], vec![page("p1", ("1:1", "ba"))]);
    a["zoomScale"] = json!(2);
    a["tags"] = json!([{"name": "mine", "timestamp": 5}]);
    let mut b = a.clone();
    b["zoomScale"] = json!(3);
    b.as_object_mut().unwrap().remove("tags");
    let m = merge(&a, &b);
    assert_eq!(m["zoomScale"], json!(3));
    assert_eq!(m["tags"], json!([{"name": "mine", "timestamp": 5}]));
    assert!(m.get("pageTags").is_none());
}
