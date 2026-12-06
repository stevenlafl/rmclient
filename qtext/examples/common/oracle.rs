// SPDX-License-Identifier: LGPL-3.0-only
//! Shared by the comparison examples: reading the oracle's JSON dump and diffing a layout
//! against the oracle's.
// Each example includes this file and uses part of it.
#![allow(dead_code)]
use qtext::document::{Block, Document};
use qtext::fontdb::FontSpec;
use qtext::format::{Format, Value};
use qtext::layout::DocumentLayout;
use serde_json::Value as J;

pub fn value(v: &J) -> Value {
    match v {
        J::Number(n) if n.is_i64() => Value::Int(n.as_i64().unwrap() as i32),
        J::Number(n) => Value::Double(n.as_f64().unwrap()),
        J::Bool(b) => Value::Bool(*b),
        J::String(s) => Value::Str(s.clone()),
        J::Array(a) if a.iter().all(|x| x.is_string()) => Value::StrList(a.iter().map(|x| x.as_str().unwrap().to_string()).collect()),
        J::Array(a) => Value::Lengths(a.iter().map(|x| (x["lengthType"].as_i64().unwrap() as i32, x["value"].as_f64().unwrap())).collect()),
        J::Object(o) if o.contains_key("lengthType") => Value::Length(o["lengthType"].as_i64().unwrap() as i32, o["value"].as_f64().unwrap()),
        J::Object(o) if o.contains_key("argb") => color(o),
        J::Object(o) => Value::Other(o.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string()),
        J::Null => Value::Other(String::new()),
    }
}

/// A QBrush or QColor as the oracle dumps it, the way the importer stores one: a solid brush or a
/// colour with an RGB spec is Value::Brush of its QRgb (each channel qt_div_257, as QColor::red
/// reads it); an invalid colour is INVALID_COLOR; anything else keeps its type name.
fn color(o: &serde_json::Map<String, J>) -> Value {
    let ty = o["type"].as_str().unwrap_or("");
    let (style, spec) = (o["style"].as_i64().unwrap_or(-1), o["spec"].as_i64().unwrap_or(-1));
    let ch: Vec<u32> = o["argb"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u32).collect();
    let div257 = |x: u32| (x - (x >> 8) + 0x80) >> 8;
    let rgb = || Value::Brush(div257(ch[0]) << 24 | div257(ch[1]) << 16 | div257(ch[2]) << 8 | div257(ch[3]));
    match (ty, style, spec) {
        ("QBrush", 1, 1) => rgb(),
        ("QColor", _, 1) => rgb(),
        ("QColor", _, 0) => Value::Other(qtext::css_glue::INVALID_COLOR.into()),
        _ => Value::Other(ty.to_string()),
    }
}

pub fn format(j: &J) -> Format {
    let mut f = Format { format_type: j["formatType"].as_i64().unwrap_or(0) as i32, ..Default::default() };
    for (k, v) in j.as_object().unwrap() {
        if let Some(h) = k.strip_prefix("0x") {
            f.set(u32::from_str_radix(h, 16).unwrap(), value(v));
        }
    }
    f
}


/// Every child frame in the oracle's frame tree (tables and image frames), depth first: (object
/// index, format, cell first positions, last position), the last being where a table's
/// QTextEndOfFrame sits. An image frame has no cells.
fn frames(f: &J, out: &mut Vec<(usize, Format, Vec<u64>, u64)>) {
    for k in f["children"].as_array().unwrap() {
        let firsts = k.get("cells").map_or(vec![], |c| c.as_array().unwrap().iter().map(|c| c["first"].as_u64().unwrap()).collect());
        out.push((k["object"].as_u64().unwrap() as usize, format(&k["format"]), firsts, k["last"].as_u64().unwrap()));
        frames(k, out);
    }
}

/// Every table's (object, frameBoundingRect), depth first.
fn frame_rects(f: &J, out: &mut Vec<(i64, f64, f64, f64, f64)>) {
    if f.get("rows").is_some() {
        let r = &f["rect"];
        let v = |k: &str| r[k].as_f64().unwrap();
        out.push((f["object"].as_i64().unwrap(), v("x"), v("y"), v("width"), v("height")));
    }
    for k in f["children"].as_array().unwrap() {
        frame_rects(k, out);
    }
}

/// The document the oracle built, as layout reads it.
pub fn load_doc(j: &J) -> Document {
    let mut tbl = vec![];
    frames(&j["rootFrame"], &mut tbl);
    Document {
        page_width: 1404.0,
        page_height: 1872.0,
        default_font: FontSpec::app_document_font(),
        root_frame: format(&j["rootFrame"]["format"]),
        indent_width: 40.0,
        image_sizes: Default::default(),
        objects: {
            let mut v: Vec<Option<Format>> = vec![];
            for b in j["blocks"].as_array().unwrap() {
                if let Some(o) = b.get("object") {
                    let i = o["index"].as_u64().unwrap() as usize;
                    if v.len() <= i {
                        v.resize(i + 1, None);
                    }
                    v[i] = Some(format(&o["format"]));
                }
            }
            for (i, f, _, _) in &tbl {
                if v.len() <= *i {
                    v.resize(i + 1, None);
                }
                v[*i] = Some(f.clone());
            }
            v
        },
        blocks: j["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| Block {
                text: b["text"].as_str().unwrap().encode_utf16().collect(),
                format: format(&b["format"]),
                char_format: format(&b["charFormat"]),
                ranges: b["ranges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| (r["start"].as_u64().unwrap() as usize, r["length"].as_u64().unwrap() as usize, format(&r["format"])))
                    .collect(),
                sep: {
                    let pos = b["position"].as_u64().unwrap();
                    if tbl.iter().any(|t| t.2.contains(&pos)) {
                        qtext::document::BEGIN_FRAME
                    } else if tbl.iter().any(|t| !t.2.is_empty() && t.3 + 1 == pos) {
                        qtext::document::END_FRAME
                    } else {
                        qtext::document::PARAGRAPH
                    }
                },
            })
            .collect(),
    }
}

/// Diffs every block position and line, prints a summary, and returns whether all matched.
pub fn diff_layout(j: &J, l: &DocumentLayout) -> bool {
    let blocks = j["blocks"].as_array().unwrap();
    let mut bad = 0;
    let mut lines = 0;
    let qt_pages = j["pageCount"].as_i64().unwrap() as i32;
    for (i, (q, p)) in blocks.iter().zip(&l.blocks).enumerate() {
        let (qx, qy) = (q["x"].as_f64().unwrap(), q["y"].as_f64().unwrap());
        if (qx, qy) != (p.x, p.y) {
            bad += 1;
            if bad <= 8 {
                println!("block {i}: qt at ({qx}, {qy}), port at ({}, {})", p.x, p.y);
            }
        }
        if let Some(r) = q.get("rect") {
            let qr = (r["x"].as_f64().unwrap(), r["y"].as_f64().unwrap());
            if qr != p.rect {
                bad += 1;
                if bad <= 8 {
                    println!("block {i}: qt rect at {qr:?}, port at {:?}", p.rect);
                }
            }
        }
        let qw = (q["minimumWidth"].as_f64(), q["maximumWidth"].as_f64());
        if qw.0.is_some() && qw != (Some(p.min_width), Some(p.max_width)) {
            bad += 1;
            if bad <= 8 {
                println!("block {i}: qt min/max width {qw:?}, port ({}, {})", p.min_width, p.max_width);
            }
        }
        let ql = q["lines"].as_array().unwrap();
        if ql.len() != p.lines.len() {
            bad += 1;
            println!("block {i}: qt {} lines, port {}", ql.len(), p.lines.len());
        }
        for (k, (qline, pl)) in ql.iter().zip(&p.lines).enumerate() {
            lines += 1;
            let qv = [
                qline["textStart"].as_f64().unwrap(),
                qline["textLength"].as_f64().unwrap(),
                qline["y"].as_f64().unwrap(),
                qline["height"].as_f64().unwrap(),
                qline["naturalTextWidth"].as_f64().unwrap(),
                qline["ascent"].as_f64().unwrap(),
                qline["descent"].as_f64().unwrap(),
                qline["leading"].as_f64().unwrap(),
            ];
            let pv = [pl.text_start as f64, pl.text_length as f64, pl.y, pl.height, pl.natural_text_width, pl.ascent, pl.descent, pl.leading];
            // QTextLine::x, in dumps that have it: where text-indent and the indent went.
            let x_differs = qline.get("x").and_then(J::as_f64).is_some_and(|x| x != pl.x);
            if x_differs {
                bad += 1;
                if bad <= 8 {
                    println!("block {i} line {k}: qt x {}, port x {}", qline["x"], pl.x);
                }
            }
            if qv != pv {
                bad += 1;
                if bad <= 8 {
                    println!("block {i} line {k}: qt {qv:?}\n{:>17}port {pv:?}", "");
                }
            }
        }
    }
    let mut qt_frames = vec![];
    frame_rects(&j["rootFrame"], &mut qt_frames);
    if qt_frames.len() != l.frames.len() {
        bad += 1;
        println!("qt {} tables, port {}", qt_frames.len(), l.frames.len());
    }
    for (q, p) in qt_frames.iter().zip(&l.frames) {
        let pv = (p.object as i64, p.x, p.y, p.width, p.height);
        if *q != pv {
            bad += 1;
            if bad <= 16 {
                println!("table (object, x, y, width, height): qt {q:?}, port {pv:?}");
            }
        }
    }
    println!(
        "{} blocks, {lines} lines, pages qt {qt_pages} port {}: {bad} differ",
        blocks.len(),
        l.page_count
    );
    bad == 0 && qt_pages == l.page_count && blocks.len() == l.blocks.len()
}

/// A format as the oracle dumps it: properties by id. The root frame's ObjectIndex is left out:
/// the oracle dumps it after layout created the frame, the port models only list indices.
pub fn normal(f: &Format) -> (i32, Vec<(u32, qtext::format::Value)>) {
    let mut p: Vec<_> = f.props.iter().filter(|(k, _)| !(*k == 0 && f.format_type == qtext::format::format_type::FRAME)).cloned().collect();
    p.sort_by_key(|(k, _)| *k);
    (f.format_type, p)
}

pub fn show(f: &Format) -> String {
    let (t, p) = normal(f);
    let mut s = format!("type {t}");
    for (k, v) in p {
        s += &format!(" {k:#x}={v:?}");
    }
    s
}

/// Diffs the document the port built against the one Qt built (root frame format, and each
/// block's text, separator, block format, block char format, ranges, and the list or table
/// object its formats name), printing the first 12 differences; returns how many there were.
pub fn diff_model(qt: &Document, port: &Document) -> usize {
    let mut bad = 0;
    let mut report = |what: String| {
        bad += 1;
        if bad <= 12 {
            println!("{what}");
        }
    };
    if normal(&qt.root_frame) != normal(&port.root_frame) {
        report(format!("root frame:\n  qt   {}\n  port {}", show(&qt.root_frame), show(&port.root_frame)));
    }
    if qt.blocks.len() != port.blocks.len() {
        report(format!("blocks: qt {}, port {}", qt.blocks.len(), port.blocks.len()));
    }
    for (i, (q, p)) in qt.blocks.iter().zip(&port.blocks).enumerate() {
        if q.text != p.text {
            report(format!(
                "block {i} text:\n  qt   {:?}\n  port {:?}",
                String::from_utf16_lossy(&q.text),
                String::from_utf16_lossy(&p.text)
            ));
        }
        if normal(&q.format) != normal(&p.format) {
            report(format!("block {i} format:\n  qt   {}\n  port {}", show(&q.format), show(&p.format)));
        }
        if normal(&q.char_format) != normal(&p.char_format) {
            report(format!("block {i} char format:\n  qt   {}\n  port {}", show(&q.char_format), show(&p.char_format)));
        }
        let qo = qt.object_for_format(&q.format).map(normal);
        let po = port.object_for_format(&p.format).map(normal);
        if qo != po {
            report(format!("block {i} list object:\n  qt   {qo:?}\n  port {po:?}"));
        }
        if q.sep != p.sep {
            report(format!("block {i} separator: qt {:#x}, port {:#x}", q.sep, p.sep));
        }
        let qt_t = qt.object_for_format(&q.char_format).map(normal);
        let port_t = port.object_for_format(&p.char_format).map(normal);
        if qt_t != port_t {
            report(format!("block {i} table object:\n  qt   {qt_t:?}\n  port {port_t:?}"));
        }
        let qr: Vec<_> = q.ranges.iter().map(|(s, l, f)| (*s, *l, normal(f))).collect();
        let pr: Vec<_> = p.ranges.iter().map(|(s, l, f)| (*s, *l, normal(f))).collect();
        if qr != pr {
            let mut s = format!("block {i} ranges:");
            for (s0, l, f) in &q.ranges {
                s += &format!("\n  qt   {s0}+{l} {}", show(f));
            }
            for (s0, l, f) in &p.ranges {
                s += &format!("\n  port {s0}+{l} {}", show(f));
            }
            report(s);
        }
    }
    bad
}

/// Each line's glyphs (id, x, y) as QTextLine::glyphRuns gives them, in dumps made with
/// QTEXT_ORACLE_GLYPHS=1, against qtext::paint. Qt's positions are in the layout's coordinates
/// (no QTextLayout::position), so the port's are taken relative to the block's bounding rect.
/// Both sides are compared as sets of positioned glyphs.
/// Lines the port refuses to draw are counted apart. None when the dump has no glyphs.
pub fn diff_glyphs(j: &J, doc: &Document, l: &DocumentLayout) -> Option<bool> {
    let blocks = j["blocks"].as_array().unwrap();
    let (mut lines, mut bad, mut refused) = (0, 0, 0);
    for (i, ((q, b), bl)) in blocks.iter().zip(&doc.blocks).zip(&l.blocks).enumerate() {
        for (k, (ql, pl)) in q["lines"].as_array().unwrap().iter().zip(&bl.lines).enumerate() {
            let mut qg: Vec<(u32, f64, f64)> = vec![];
            for r in ql["runs"].as_array().unwrap() {
                for g in r.get("g")?.as_array().unwrap() {
                    let g = g.as_array().unwrap();
                    qg.push((g[0].as_u64().unwrap() as u32, g[1].as_f64().unwrap(), g[2].as_f64().unwrap()));
                }
            }
            lines += 1;
            let runs = match qtext::paint::line_runs(doc, i, b, bl, pl) {
                Ok(p) => p.runs,
                Err(_) => {
                    refused += 1;
                    continue;
                }
            };
            let pg: Vec<(u32, f64, f64)> =
                runs.iter().flat_map(|r| r.glyphs.iter()).map(|g| (g.id & 0xff_ffff, g.x - bl.rect.0, g.y - bl.rect.1)).collect();
            // Drawing needs where each glyph lands, not the order Qt lists runs in (a
            // right-to-left run lists its glyphs logically, with falling x).
            let key = |a: &(u32, f64, f64), b: &(u32, f64, f64)| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)).then(a.0.cmp(&b.0));
            let (mut pg, mut qg) = (pg, qg);
            pg.sort_by(key);
            qg.sort_by(key);
            if std::env::var("QTEXT_GLYPH_LINE").is_ok_and(|v| v == format!("{i}:{k}")) {
                println!("text {:?}", String::from_utf16_lossy(&b.text[pl.text_start..pl.text_start + pl.text_length]));
                for n in 0..pg.len().max(qg.len()) {
                    println!("  {n:3} qt {:?} port {:?}", qg.get(n), pg.get(n));
                }
            }
            if pg != qg {
                bad += 1;
                if bad <= 8 {
                    let at = pg.iter().zip(&qg).position(|(a, b)| a != b).unwrap_or(pg.len().min(qg.len()));
                    println!(
                        "block {i} line {k}: {} glyphs qt, {} port; first difference at {at}: qt {:?}, port {:?}",
                        qg.len(),
                        pg.len(),
                        qg.get(at),
                        pg.get(at)
                    );
                }
            }
        }
    }
    println!("glyphs: {lines} lines, {refused} not drawn, {bad} differ");
    Some(bad == 0)
}
