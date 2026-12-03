//! Checks against rmscene's fixtures (tests/data/rm, MIT, see its NOTICE): every file reads with
//! nothing left over, writes back byte for byte, and decodes to the same values rmscene reports
//! (the .oracle.json dumps from scripts/rm-oracle.py).

use super::*;
use serde_json::{Value, json};
use std::path::PathBuf;

fn fixtures() -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm");
    let mut v: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "rm"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    v.sort();
    assert!(v.len() >= 13, "fixtures missing from {}", dir.display());
    v
}

#[test]
fn reads_every_fixture_with_nothing_left_over() {
    for (name, b) in fixtures() {
        let f = File::read(&b).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert!(
            f.leftovers.is_empty(),
            "{name}: bytes past the known fields at {:?}",
            f.leftovers
        );
        let raw: Vec<u8> = f
            .blocks
            .iter()
            .filter(|b| matches!(b.body, BlockBody::Raw(_)))
            .map(|b| b.tag)
            .collect();
        assert!(
            raw.iter().all(|&t| t == tag::TEXT_ITEM),
            "{name}: kept raw: {raw:?}"
        );
    }
}

#[test]
fn writes_every_fixture_back_byte_for_byte() {
    for (name, b) in fixtures() {
        let f = File::read(&b).unwrap();
        let out = f.write();
        if out != b {
            let at = out
                .iter()
                .zip(&b)
                .position(|(x, y)| x != y)
                .unwrap_or(out.len().min(b.len()));
            panic!(
                "{name}: differs at byte {at} (lengths {} and {})",
                out.len(),
                b.len()
            );
        }
    }
}

fn id(i: &Option<Id>) -> Value {
    i.map_or(Value::Null, |i| json!(i.to_string()))
}

fn lww<T>(l: &Option<Lww<T>>, f: impl Fn(&T) -> Value) -> Value {
    match l {
        None => Value::Null,
        Some(l) => json!([id(&l.timestamp), l.value.as_ref().map_or(Value::Null, f)]),
    }
}

fn boolv(x: &u8) -> Value {
    json!(*x != 0)
}

fn point(p: &Point) -> Value {
    json!([p.x, p.y, p.speed, p.direction, p.width, p.pressure])
}

/// The same shape scripts/rm-oracle.py writes, from our model. Where rmscene fills a default
/// for an absent field, the default is filled here too, and noted.
fn dump(f: &File) -> Vec<Value> {
    let mut v = Vec::new();
    for b in &f.blocks {
        v.push(match &b.body {
            BlockBody::Authors(a) => {
                let m: serde_json::Map<_, _> =
                    // rmscene reads the bytes little-endian (uuid.UUID(bytes_le=...)); the file holds
                    // them in string order (Author::uuid), so compare in rmscene's form.
                    a.entries.iter().map(|e| (e.index.to_string(), json!(uuid::Uuid::from_bytes_le(e.uuid).to_string()))).collect();
                json!({"kind": "authors", "authors": m})
            }
            BlockBody::Conversion(c) => {
                json!({"kind": "conversion", "id": id(&c.id), "is_device": c.is_device.is_some_and(|x| x != 0)})
            }
            BlockBody::PageStats(p) => {
                json!({"kind": "pagestats", "stats": p.fields.iter().map(|x| x.unwrap_or(0)).collect::<Vec<_>>()})
            }
            BlockBody::SceneInfo(s) => json!({
                "kind": "sceneinfo",
                "current_layer": lww(&s.current_layer, |i| json!(i.to_string())),
                "background_visible": lww(&s.background_visible, boolv),
                "root_document_visible": lww(&s.root_document_visible, boolv),
                "paper_size": s.paper_size.as_ref().map_or(Value::Null, |p| json!(p.v)),
            }),
            BlockBody::TreeMove(m) => json!({
                "kind": "treemove", "tree": id(&m.tree_id), "node": id(&m.node_id),
                "is_update": m.is_update.is_some_and(|x| x != 0),
                "parent": id(&m.parent.as_ref().and_then(|p| p.id)),
            }),
            BlockBody::TreeNode(n) => json!({
                "kind": "treenode", "id": id(&n.id),
                // rmscene's defaults when absent: label (0:0, ""), visible (0:0, true).
                "label": n.label.as_ref().map_or(json!(["0:0", ""]), |_| lww(&n.label, |s| json!(s.v.text()))),
                "visible": n.visible.as_ref().map_or(json!(["0:0", true]), |_| lww(&n.visible, boolv)),
                "anchor_id": lww(&n.anchor_id, |i| json!(i.to_string())),
                "anchor_type": lww(&n.anchor_type, |x| json!(x)),
                "anchor_threshold": lww(&n.anchor_threshold, |x| json!(x)),
                "anchor_origin_x": lww(&n.anchor_origin_x, |x| json!(x)),
            }),
            BlockBody::Item(i) => {
                let value = match i.value.as_ref().map(|v| &v.v) {
                    Some(ItemValue::Line(l)) => {
                        let pts = l.points.as_ref().map(|p| p.v.v2()).unwrap_or_default();
                        json!({"line": {
                            "tool": l.tool, "color": l.color, "thickness": l.thickness_scale,
                            "start": l.starting_length, "n": pts.len(),
                            "first": pts.first().map_or(Value::Null, point),
                            "last": pts.last().map_or(Value::Null, point),
                            "move_id": id(&l.move_id),
                        }})
                    }
                    Some(ItemValue::Group(g)) => json!({"group": id(&g.node_id)}),
                    Some(ItemValue::Glyph(g)) => json!({"glyph": {
                        "start": g.start, "length": g.length, "color": g.color,
                        "text": g.text.as_ref().map(|s| s.v.text()),
                        "rects": g.rects.as_ref().map_or(json!([]), |r| json!(r.v.0)),
                    }}),
                    _ => Value::Null,
                };
                json!({
                    "kind": "item", "tag": b.tag, "parent": id(&i.parent), "id": id(&i.id),
                    "left": id(&i.left), "right": id(&i.right), "deleted": i.deleted_length.unwrap_or(0),
                    "value": value,
                })
            }
            BlockBody::RootText(t) => {
                let text = t.text.as_ref();
                let items: Vec<Value> = text
                    .and_then(|t| t.items.as_ref())
                    .map(|t| {
                        t.items
                            .iter()
                            .map(|i| {
                                let value = match &i.value {
                                    Some(TextValue { format: Some(c), .. }) => json!(c),
                                    Some(v) => json!(v.text.text()),
                                    None => json!(""),
                                };
                                json!([id(&i.id), id(&i.left), id(&i.right), i.deleted_length.unwrap_or(0), value])
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let styles: serde_json::Map<_, _> = text
                    .and_then(|t| t.formats.as_ref())
                    .map(|f| {
                        f.entries
                            .iter()
                            .map(|e| {
                                let style = e.format.as_ref().and_then(|f| f.style);
                                (e.char_id.to_string(), json!([id(&e.timestamp), style]))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                json!({
                    "kind": "roottext", "id": id(&t.id),
                    "pos": t.pos.as_ref().map_or(Value::Null, |p| json!(p.v)),
                    "width": t.width, "items": items, "styles": styles,
                })
            }
            BlockBody::Raw(_) => json!({"kind": "raw", "tag": b.tag}),
        });
    }
    v
}

/// Equal, with floats compared to a relative 1e-6 (rmscene widens f32 to Python floats).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (x - y).abs() <= 1e-6 * x.abs().max(y.abs()).max(1.0)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn decodes_the_same_values_as_rmscene() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm");
    for (name, b) in fixtures() {
        let oracle_path = dir.join(name.replace(".rm", ".oracle.json"));
        let mut oracle: Vec<Value> =
            serde_json::from_slice(&std::fs::read(&oracle_path).unwrap()).unwrap();
        // rmscene scales version 1 points but does not round them (scene_stream.py:366-372);
        // the app rounds into the version 2 integers (FUN_140a20dd0), as we do.
        for o in &mut oracle {
            for end in ["first", "last"] {
                if let Some(Value::Array(p)) = o.pointer_mut(&format!("/value/line/{end}")) {
                    for x in p.iter_mut().skip(2) {
                        *x = json!(x.as_f64().unwrap().round() as i64);
                    }
                }
            }
        }
        let ours = dump(&File::read(&b).unwrap());
        assert_eq!(ours.len(), oracle.len(), "{name}: block count");
        for (i, (o, r)) in ours.iter().zip(&oracle).enumerate() {
            assert!(same(o, r), "{name} block {i}:\n ours   {o}\n rmscene {r}");
        }
    }
}

#[test]
fn version_one_points_convert_as_the_app_does() {
    let p = Points::V1(vec![[1.0, 2.0, 0.5, std::f32::consts::PI, 2.25, 0.5]]);
    let q = p.v2()[0];
    assert_eq!(
        (q.speed, q.width, q.direction, q.pressure),
        (2, 9, 128, 128)
    );
    // roundf is half away from zero (99.555 is 100, not 99), and the narrowing wraps:
    // pressure 2.0 is 510, which a u8 holds as 254; a negative direction wraps too.
    let p = Points::V1(vec![[0.0, 0.0, -0.125, -0.1, 0.375, 2.0]]);
    let q = p.v2()[0];
    assert_eq!(
        (q.speed, q.width, q.direction, q.pressure),
        (65535, 2, 252, 254)
    );
}

#[test]
fn version_rule_keeps_or_refuses_newer_blocks() {
    let base = &fixtures()
        .into_iter()
        .find(|(n, _)| n == "Normal_AB.rm")
        .unwrap()
        .1;
    let with = |tag: u8, version: u8, min: u8| {
        let mut b = base.clone();
        b.extend_from_slice(&[3, 0, 0, 0, 0, min, version, tag, 0xaa, 0xbb, 0xcc]);
        File::read(&b)
    };
    // Unknown tag, minVersion 0: kept raw and written back.
    let f = with(0x20, 1, 0).unwrap();
    assert!(matches!(f.blocks.last().unwrap().body, BlockBody::Raw(_)));
    assert_eq!(f.write().len(), base.len() + 11);
    // Unknown tag, minVersion 1: the file does not load.
    assert!(with(0x20, 1, 1).is_err());
    // A newer PageStats goes to its reader whatever its minVersion up to 1: only tags whose
    // check value is 0 are ever kept raw. The reader fails on the made-up payload.
    assert!(with(tag::PAGE_STATS, 5, 1).is_err());
    assert!(with(tag::PAGE_STATS, 5, 0).is_err());
    // A newer PageStats with minVersion 2: refused before reading.
    let e = with(tag::PAGE_STATS, 5, 2).unwrap_err();
    assert!(format!("{e:#}").contains("higher version"), "{e:#}");
}

#[test]
fn a_cut_off_last_block_loads_only_when_optional_and_is_kept() {
    let base = &fixtures()
        .into_iter()
        .find(|(n, _)| n == "Normal_AB.rm")
        .unwrap()
        .1;
    let cut = |min: u8| {
        let mut b = base.clone();
        // Says 9 payload bytes, has 2.
        b.extend_from_slice(&[9, 0, 0, 0, 0, min, 1, tag::PAGE_STATS, 0x1c, 0x01]);
        b
    };
    let b = cut(0);
    let f = File::read(&b).unwrap();
    assert_eq!(f.truncated_tail.len(), 10);
    assert_eq!(f.write(), b);
    assert!(File::read(&cut(1)).is_err());
}

#[test]
fn extra_header_bytes_are_skipped_and_kept() {
    let base = &fixtures()
        .into_iter()
        .find(|(n, _)| n == "Normal_AB.rm")
        .unwrap()
        .1;
    let mut b = base.clone();
    // A PageStats with two extra header bytes before an empty payload.
    b.extend_from_slice(&[0, 0, 0, 0, 2, 0, 1, tag::PAGE_STATS, 0x11, 0x22]);
    let f = File::read(&b).unwrap();
    assert_eq!(f.blocks.last().unwrap().extra_header, vec![0x11, 0x22]);
    assert_eq!(f.write(), b);
}
