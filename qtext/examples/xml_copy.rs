// SPDX-License-Identifier: LGPL-3.0-only
// The oracle's xml mode (../scripts/qtext-oracle/qtext-oracle.cpp xmlMode) on qtext::xml: each
// stdin line is a document in hex; each stdout line is the same JSON the oracle prints, with
// "unsupported": true added where the document declares an encoding this port does not know.
// Run by scripts/compare-xml.sh.
use std::io::{BufRead, Write};

use qtext::xml::{TokenType, XmlStreamReader, XmlStreamWriter};

fn hex16(s: Option<&[u16]>) -> String {
    match s {
        None => "null".into(),
        Some(s) => {
            let mut o = String::with_capacity(s.len() * 4 + 2);
            o.push('"');
            for c in s {
                o.push_str(&format!("{c:04x}"));
            }
            o.push('"');
            o
        }
    }
}

fn is(s: Option<&[u16]>, ascii: &str) -> bool {
    let s = s.unwrap_or(&[]);
    s.len() == ascii.len() && s.iter().zip(ascii.bytes()).all(|(&a, b)| a == b as u16)
}

fn main() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let div: Vec<u16> = "div".encode_utf16().collect();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let raw: Vec<u8> = (0..line.len() / 2).map(|i| u8::from_str_radix(&line[2 * i..2 * i + 2], 16).unwrap()).collect();
        let mut r = XmlStreamReader::new(&raw);
        r.set_namespace_processing(false);
        let mut w = XmlStreamWriter::new();
        let mut toks = Vec::new();
        while !r.at_end() && r.error() as i32 == 0 {
            let t = r.read_next();
            let ns = r.namespace_uri().map(|v| v.to_vec());
            let mut s = format!(
                "[{}, {}, {}, {}, {}, {}",
                t as i32,
                hex16(r.qualified_name()),
                hex16(r.text()),
                hex16(r.name()),
                hex16(ns.as_deref()),
                r.is_cdata()
            );
            if t == TokenType::StartElement {
                let attrs: Vec<String> = r
                    .attributes()
                    .iter()
                    .map(|a| {
                        format!(
                            "[{}, {}, {}, {}, {}]",
                            hex16(a.qualified_name.as_deref()),
                            hex16(a.name.as_deref()),
                            hex16(a.namespace_uri.as_deref()),
                            hex16(a.value.as_deref()),
                            a.is_default
                        )
                    })
                    .collect();
                s.push_str(&format!(", [{}]", attrs.join(", ")));
            }
            s.push(']');
            toks.push(s);
            let ti = t as i32;
            if t == TokenType::StartElement && is(r.name(), "x-skip") {
                r.skip_current_element();
            } else if t == TokenType::StartElement && is(r.name(), "x-div") {
                w.write_start_element_ns(ns.as_deref().unwrap_or(&[]), &div);
                let attrs = r.attributes().to_vec();
                w.write_attributes(&attrs);
            } else if (2..=10).contains(&ti) {
                w.write_current_token(&r);
            }
        }
        let bytes: String = w.bytes().iter().map(|b| format!("{b:02x}")).collect();
        writeln!(
            out,
            "{{\"tokens\": [{}], \"error\": {}, \"errorString\": {}, \"line\": {}, \"column\": {}, \"atEnd\": {}, \"output\": \"{}\"{}}}",
            toks.join(", "),
            if r.unsupported() { 100 } else { r.error() as i32 },
            hex16(r.error_string()),
            r.line_number(),
            r.character_offset(),
            r.at_end(),
            bytes,
            if r.unsupported() { ", \"unsupported\": true" } else { "" }
        )
        .unwrap();
    }
}
