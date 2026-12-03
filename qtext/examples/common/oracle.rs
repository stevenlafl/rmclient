//! Shared by the comparison examples: reading the oracle's JSON dump and diffing a layout
//! against the oracle's.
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
        J::Object(o) => Value::Other(o.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string()),
        J::Null => Value::Other(String::new()),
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


/// Every table in the oracle's frame tree, depth first: (object index, format, cell first
/// positions, last position), the last being where its QTextEndOfFrame sits.
fn tables(f: &J, out: &mut Vec<(usize, Format, Vec<u64>, u64)>) {
    if let Some(cells) = f.get("cells") {
        let firsts = cells.as_array().unwrap().iter().map(|c| c["first"].as_u64().unwrap()).collect();
        out.push((f["object"].as_u64().unwrap() as usize, format(&f["format"]), firsts, f["last"].as_u64().unwrap()));
    }
    for k in f["children"].as_array().unwrap() {
        tables(k, out);
    }
}

/// The document the oracle built, as layout reads it.
pub fn load_doc(j: &J) -> Document {
    let mut tbl = vec![];
    tables(&j["rootFrame"], &mut tbl);
    Document {
        page_width: 1404.0,
        page_height: 1872.0,
        default_font: FontSpec::app_document_font(),
        root_frame: format(&j["rootFrame"]["format"]),
        indent_width: 40.0,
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
                    } else if tbl.iter().any(|t| t.3 + 1 == pos) {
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
            if qv != pv {
                bad += 1;
                if bad <= 8 {
                    println!("block {i} line {k}: qt {qv:?}\n{:>17}port {pv:?}", "");
                }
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
