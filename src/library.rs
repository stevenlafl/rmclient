//! The local library as the app's entry loader sees it: one entry per `<uuid>.metadata` in the
//! library folder (populateEntries rejects other names), with the keys MetadataFile reads
//! (../../cloud/docs/api/sync.md, Per-document files).

use std::path::Path;

use serde_json::Value;

/// MetadataFile's type (FUN_14084dc60).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unknown,
    Document,
    Collection,
    Template,
}

impl Kind {
    pub fn parse(s: &str) -> Kind {
        match s {
            "DOC" | "document" | "DocumentType" => Kind::Document,
            "COL" | "collection" | "CollectionType" => Kind::Collection,
            "TemplateType" => Kind::Template,
            _ => Kind::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Parent collection id, "" for the top level, "trash" when trashed.
    pub parent: String,
    /// ms since epoch.
    pub last_modified: i64,
    pub created: i64,
    pub pinned: bool,
}

/// QString::toLongLong of the value's string form: anything else is 0.
fn ms(v: &Value) -> i64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

pub fn parse_metadata(id: &str, text: &[u8]) -> Option<Entry> {
    let v: Value = serde_json::from_slice(text).ok()?;
    v.as_object()?;
    Some(Entry {
        id: id.to_owned(),
        name: v["visibleName"].as_str().unwrap_or_default().to_owned(),
        kind: Kind::parse(v["type"].as_str().unwrap_or_default()),
        parent: v["parent"].as_str().unwrap_or_default().to_owned(),
        last_modified: ms(&v["lastModified"]),
        created: ms(&v["createdTime"]),
        pinned: v["pinned"].as_bool().unwrap_or(false),
    })
}

/// Every entry in the library folder; unreadable or malformed metadata is skipped with a log
/// line.
pub fn load(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for f in rd.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".metadata") else { continue };
        if uuid::Uuid::parse_str(id).is_err() {
            log::warn!("Invalid metadata name: {name}");
            continue;
        }
        match std::fs::read(f.path()).ok().and_then(|b| parse_metadata(id, &b)) {
            Some(e) => out.push(e),
            None => log::warn!("cannot read {name}"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_keys() {
        let e = parse_metadata(
            "x",
            br#"{"visibleName":"A","type":"CollectionType","parent":"trash","lastModified":"1700000000000","pinned":true}"#,
        )
        .unwrap();
        assert_eq!((e.kind, e.parent.as_str(), e.last_modified, e.pinned), (Kind::Collection, "trash", 1_700_000_000_000, true));
        // A number where a string is expected reads as 0, as toString().toLongLong does.
        let e = parse_metadata("x", br#"{"type":"DOC","lastModified":1700000000000}"#).unwrap();
        assert_eq!((e.kind, e.last_modified), (Kind::Document, 0));
        assert!(parse_metadata("x", b"[1]").is_none());
    }
}
