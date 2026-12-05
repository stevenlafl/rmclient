//! The template library: the app's Templates object (templates.cpp, docs/traces/templates.md
//! 1.1 and 8). Three roots: the built-in resources (`:/templates/`, read from the extracted
//! qrc), `<AppLocalData>/../templates/custom/` where zipped templates are dropped, and
//! `.../import/` where they are unpacked at every start. Plus the custom templates: library
//! documents of TemplateType, whose `<id>.template` is read each time a page draws one.
//!
//! The entries are kept in the app's sorted order (FUN_1406c0e40), which is the order the
//! page lookup takes the first match in and the order writeIndex writes.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One library entry (0xb0 bytes in the app; templates.md 8, the layout table).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    pub name: String,
    pub icon_code: String,
    pub categories: Vec<String>,
    pub landscape: bool,
    pub filename: String,
    /// The local file the entry's URL names (+0x70).
    pub url: PathBuf,
    pub supported_screens: Vec<String>,
    /// The custom template's document id (+0x90); None for built-in and imported entries.
    pub custom: Option<String>,
    /// The document's `new` flag (+0xa8).
    pub new: bool,
    /// +0xa9: FUN_14069f3a0, the entry's parent (FUN_140683710: the metadata `parent`, or a
    /// fixed value for an orphan) equal to DAT_1412581e8, the static "trash" (FUN_140028590).
    pub hidden: bool,
}

/// What the page's template spec holds once the name is resolved (FUN_1400a55c0).
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// png = URL, svg = `D/B.svg`, template = `D/B.template`, each kept only if it exists.
    Files { png: Option<PathBuf>, svg: Option<PathBuf>, template: Option<PathBuf> },
    /// getCustomTemplateFunction(id): the bytes of `<library>/<id>.template`, read per call.
    Custom { id: String, file: PathBuf },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub landscape: bool,
    pub source: Source,
}

#[derive(Debug, Clone)]
struct CustomDoc {
    /// FUN_1406819c0 of the document, used by the sort for two new custom templates: the
    /// metadata's createdTime (MetadataFile +0x20, FUN_14084ced0).
    stamp: i64,
}

#[derive(Debug)]
pub struct Library {
    /// `:/templates/` (Templates +0x10), the extracted qrc's templates folder.
    pub qrc: Option<PathBuf>,
    /// `<AppLocalData>/../templates/custom/` (+0x28).
    pub custom_root: PathBuf,
    /// `<AppLocalData>/../templates/import/` (+0x40).
    pub import_root: PathBuf,
    pub entries: Vec<Entry>,
    /// Templates +0x70: custom template id to its document.
    customs: HashMap<String, CustomDoc>,
    /// TemplateType entries in the last library load (to find the ones that are gone).
    seen: HashSet<String>,
}

/// The roots for rmclient's per-profile data folder (store::data_dir): the app's
/// AppLocalDataLocation is that folder, so `../templates` sits beside the profiles
/// (templates.md 8.5, an inferred mapping: on Linux Qt gives AppDataLocation and
/// AppLocalDataLocation the same folder).
pub fn roots(data_dir: &Path) -> (PathBuf, PathBuf) {
    let base = data_dir.parent().unwrap_or(data_dir).join("templates");
    (base.join("custom"), base.join("import"))
}

/// QFileInfo::baseName: the file name up to its first dot.
fn base_name(p: &Path) -> String {
    let f = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    f.split('.').next().unwrap_or_default().to_owned()
}

fn strings(v: Option<&Value>) -> Vec<String> {
    // QJsonValue::toArray, then toString of each (a non-string element reads "").
    v.and_then(Value::as_array).into_iter().flatten().map(|e| e.as_str().unwrap_or_default().to_owned()).collect()
}

/// FUN_1406c9ab0(object, strict): the keys, sorted, with `landscape` and `supportedScreens`
/// removed, must be exactly the required set (templates.md 8.4).
pub fn keys_ok(o: &Map<String, Value>, strict: bool) -> bool {
    let mut keys: Vec<&str> = o.keys().map(String::as_str).filter(|k| *k != "landscape" && *k != "supportedScreens").collect();
    keys.sort_unstable();
    let want: &[&str] = if strict { &["categories", "iconCode", "name"] } else { &["categories", "filename", "iconCode", "name"] };
    if keys == want {
        return true;
    }
    log::warn!("Incorrect keys in template definition: QList({})", keys.iter().map(|k| format!("{k:?}")).collect::<Vec<_>>().join(", "));
    false
}

/// QtPrivate::compareStrings, case sensitive: UTF-16 code unit order.
fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

impl Library {
    /// The Templates constructor (FUN_1406bee90): initialize, then zippedTemplatesInit.
    pub fn new(qrc: Option<PathBuf>, custom_root: PathBuf, import_root: PathBuf) -> Library {
        let mut l = Library { qrc, custom_root, import_root, entries: Vec::new(), customs: HashMap::new(), seen: HashSet::new() };
        l.initialize();
        l.zipped_init();
        l
    }

    /// The built-in entries only, with no roots touched (for callers with no data folder).
    pub fn built_in(qrc: Option<PathBuf>) -> Library {
        let mut l = Library { qrc, custom_root: PathBuf::new(), import_root: PathBuf::new(), entries: Vec::new(), customs: HashMap::new(), seen: HashSet::new() };
        l.append_built_ins();
        l
    }

    /// initialize FUN_1406c6020.
    fn initialize(&mut self) {
        if self.import_root.exists() && std::fs::remove_dir_all(&self.import_root).is_err() {
            log::warn!("Failed to clear templates import directory at {}", self.import_root.display());
        }
        if std::fs::create_dir_all(&self.import_root).is_err() {
            log::warn!("Failed to create templates import directory at {}", self.import_root.display());
        }
        self.append_built_ins();
    }

    fn append_built_ins(&mut self) {
        let bytes = self.qrc.as_ref().and_then(|d| std::fs::read(d.join("templates.json")).ok()).unwrap_or_default();
        if bytes.is_empty() {
            log::warn!("Failed to read template file");
            return;
        }
        let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let list = v.get("templates").and_then(Value::as_array).cloned().unwrap_or_default();
        if list.is_empty() {
            log::warn!("Failed to parse JSON template config");
            return;
        }
        for e in &list {
            self.append(e, None);
        }
    }

    /// The comparator FUN_1406c0e40: true when `a` goes before `b` (templates.md 8.2).
    fn before(&self, a: &Entry, b: &Entry) -> bool {
        let (ab, bb) = (a.name == "Blank", b.name == "Blank");
        if ab != bb {
            return ab;
        }
        if a.new != b.new {
            return a.new;
        }
        if a.new {
            let stamp = |e: &Entry| e.custom.as_ref().and_then(|id| self.customs.get(id)).map(|d| d.stamp);
            if let (Some(x), Some(y)) = (stamp(a), stamp(b))
                && x != y
            {
                return x > y;
            }
        }
        if a.name == b.name {
            if a.landscape != b.landscape {
                return !a.landscape;
            }
            return utf16_cmp(&a.filename, &b.filename).is_lt();
        }
        utf16_cmp(&a.name, &b.name).is_lt()
    }

    /// The insert position: the lower bound of the binary search appendTemplate and
    /// addCustomTemplate run (it moves right while the comparator puts the middle entry first).
    fn insert_sorted(&mut self, e: Entry) {
        let i = self.entries.partition_point(|x| self.before(x, &e));
        self.entries.insert(i, e);
    }

    /// std::sort FUN_1406b60c0 under the comparator. The app's introsort is not stable; this
    /// is, which differs only for entries the comparator holds equal (same name, landscape
    /// and filename, which the replace rule keeps out).
    fn resort(&mut self) {
        let mut v = std::mem::take(&mut self.entries);
        v.sort_by(|a, b| if self.before(a, b) { std::cmp::Ordering::Less } else if self.before(b, a) { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal });
        self.entries = v;
    }

    /// appendTemplate FUN_1406c3550(json, path): false when refused.
    pub fn append(&mut self, json: &Value, path: Option<PathBuf>) -> bool {
        let Some(o) = json.as_object() else {
            log::warn!("Entry is not an object");
            return false;
        };
        if !keys_ok(o, false) {
            return false;
        }
        let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let filename = s("filename");
        // The URL lambda: the given path, else `:/templates/<filename>.png` (FUN_1406c77e0).
        let url = path.unwrap_or_else(|| self.qrc.clone().unwrap_or_default().join(format!("{filename}.png")));
        let e = Entry {
            name: s("name"),
            icon_code: s("iconCode"),
            categories: strings(o.get("categories")),
            landscape: o.get("landscape").and_then(Value::as_bool).unwrap_or(false),
            filename,
            url,
            supported_screens: strings(o.get("supportedScreens")),
            ..Default::default()
        };
        let mut hit = None;
        for (i, x) in self.entries.iter().enumerate() {
            if x.filename.is_empty() {
                log::warn!("Introspection error: No filename field in entry: {}", x.name);
            } else if x.filename == e.filename && x.landscape == e.landscape {
                hit = Some(i);
                break;
            }
        }
        match hit {
            // Overwritten in place, then the vector is sorted again (FUN_1406b60c0, call
            // at 0x1406c3894), since the new name may sort elsewhere.
            Some(i) => {
                self.entries[i] = e;
                self.resort();
            }
            None => self.insert_sorted(e),
        }
        true
    }

    /// zippedTemplatesInit FUN_1406ca990 and importZippedTemplates FUN_1406c5f50.
    fn zipped_init(&mut self) {
        if std::fs::create_dir_all(&self.custom_root).is_err() {
            log::warn!("Failed to create templates zipped load directory at {}", self.custom_root.display());
        }
        // FileSystem slot 0xb0 (FUN_1403c06b0) with flag 1: QDir(path).entryInfoList({},
        // Files | NoDotAndDotDot, NoSort), names only. Qt's Files takes symlinks to files too
        // (NoSymLinks is not set) and, without Hidden, leaves out hidden files (on Unix, a name
        // starting with "."); without System, a broken symlink is left out. NoSort is the
        // directory's own order, so sorting by name stands in for NTFS's (APPROX).
        let mut names: Vec<String> = std::fs::read_dir(&self.custom_root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| std::fs::metadata(f.path()).is_ok_and(|m| m.is_file()))
            .map(|f| f.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        names.sort();
        if names.is_empty() {
            return;
        }
        for n in &names {
            self.import_zipped(&self.custom_root.join(n));
        }
        self.write_index();
    }

    /// importZippedTemplate FUN_1406c5470: false when the template was not imported.
    pub fn import_zipped(&mut self, zip: &Path) -> bool {
        let tmp = match tempdir() {
            Some(t) => t,
            None => {
                log::warn!("Failed to create temp dir to unzip templates");
                return false;
            }
        };
        let ok = self.import_from(zip, &tmp);
        if let Err(e) = std::fs::remove_dir_all(&tmp) {
            log::warn!("{}: {e}", tmp.display());
        }
        ok
    }

    fn import_from(&mut self, zip: &Path, tmp: &Path) -> bool {
        // FUN_1406c95f0: KZip on the file, open(ReadOnly), directory()->copyTo(tmp, true).
        let root = match std::fs::read(zip).map_err(|e| e.to_string()).and_then(|b| crate::epub::kzip::open(&b)) {
            Ok(r) => r,
            Err(_) => {
                log::warn!("Could not open file  {:?}", zip.to_string_lossy());
                return false;
            }
        };
        if crate::epub::kzip::copy_to(&root, tmp).is_err() {
            log::warn!("Failed to unzip");
            return false;
        }
        let (manifest, png, svg) = (tmp.join("manifest.json"), tmp.join("image.png"), tmp.join("image.svg"));
        if !manifest.is_file() || !png.is_file() {
            log::warn!("JSON and/or PNG file not found");
            return false;
        }
        let bytes = std::fs::read(&manifest).unwrap_or_default();
        let mut o = match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(o)) => o,
            // QJsonDocument::fromJson of an array is not null, but its object() is empty and
            // so fails the key check below.
            Ok(_) => Map::new(),
            Err(e) => {
                log::warn!("Invalid JSON: {e:?} at byte {}", e.column());
                return false;
            }
        };
        if !keys_ok(&o, true) {
            log::warn!("Incorrectly formatted JSON");
            return false;
        }
        let Some(name) = o.get("name").and_then(Value::as_str).map(str::to_owned) else {
            log::warn!("Incorrectly formatted JSON");
            return false;
        };
        o.insert("filename".into(), Value::String(name.clone()));
        // `<import>` + "/" + name; the root keeps the app's trailing "/" out, so one slash.
        let dest_png = self.import_root.join(format!("{name}.png"));
        let dest_svg = self.import_root.join(format!("{name}.svg"));
        if dest_png.exists() && std::fs::remove_file(&dest_png).is_err() {
            log::warn!("Unable to remove existing PNG at {}", dest_png.display());
        }
        if std::fs::copy(&png, &dest_png).is_err() {
            log::warn!("Unable to copy PNG");
            return false;
        }
        if svg.is_file() {
            if dest_svg.exists() && std::fs::remove_file(&dest_svg).is_err() {
                log::warn!("Unable to remove existing SVG at {}", dest_svg.display());
            }
            if std::fs::copy(&svg, &dest_svg).is_err() {
                log::warn!("Unable to copy SVG");
                return false;
            }
        }
        log::info!("Imported template: {name:?}");
        self.append(&Value::Object(o), Some(dest_png));
        true
    }

    /// writeIndex FUN_1406ca4e0: every entry, in vector order, as QJsonDocument Indented.
    pub fn write_index(&self) {
        let list: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                serde_json::json!({
                    "categories": e.categories,
                    "filename": e.filename,
                    "iconCode": e.icon_code,
                    "name": e.name,
                })
            })
            .collect();
        let doc = serde_json::json!({ "templates": list });
        let path = self.import_root.join("templates.json");
        if std::fs::write(&path, qt_indented(&doc)).is_err() {
            log::warn!("Unable to write templates JSON document");
        }
    }

    /// The page lookup FUN_1406c9160 and the spec FUN_1400a55c0 builds from it. None: no entry
    /// with that filename (the spec then holds only the name).
    pub fn resolve(&self, name: &str) -> Option<Resolved> {
        let e = self.entries.iter().find(|e| e.filename == name)?;
        let source = match &e.custom {
            Some(id) => Source::Custom { id: id.clone(), file: e.url.clone() },
            None => {
                // D = QFileInfo::absolutePath, B = QFileInfo::baseName.
                let dir = e.url.parent().map(Path::to_path_buf).unwrap_or_default();
                let b = base_name(&e.url);
                let keep = |p: PathBuf| p.is_file().then_some(p);
                Source::Files { png: keep(e.url.clone()), svg: keep(dir.join(format!("{b}.svg"))), template: keep(dir.join(format!("{b}.template"))) }
            }
        };
        Some(Resolved { landscape: e.landscape, source })
    }

    /// addCustomTemplate FUN_1406c2b40 for each TemplateType entry the library has not seen,
    /// removeCustomTemplate FUN_1406c83b0 for each one that is gone, and updateCustomTemplate
    /// FUN_1406c97d0 (new and hidden flags only) for the rest. `entries` is the library as
    /// loaded from `dir`.
    pub fn sync_custom(&mut self, dir: &Path, entries: &[crate::library::Entry]) {
        let now: HashMap<&str, &crate::library::Entry> =
            entries.iter().filter(|e| e.kind == crate::library::Kind::Template).map(|e| (e.id.as_str(), e)).collect();
        let gone: Vec<String> = self.seen.iter().filter(|id| !now.contains_key(id.as_str())).cloned().collect();
        for id in gone {
            self.seen.remove(&id);
            self.remove_custom(&id);
        }
        let mut ids: Vec<&str> = now.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let e = now[id];
            let (new, hidden) = (metadata_new(dir, id), e.parent == "trash");
            self.seen.insert(id.to_owned());
            // UX-FIX(FUN_1404d36b0): the app adds a custom template once; we retry one that
            // did not load, as below.
            // The app runs addCustomTemplate once, when the library inserts the entry
            // (FUN_1404d36b0, from Metadata::postload FUN_1404d3a60 and the insert slot at
            // 0x1404d4566), after its files are in place. rmclient reads the library from disk,
            // possibly mid-sync, so an entry whose template did not load is tried again at the
            // next load (inferred equivalent; it logs "Template properties are invalid" each
            // time until its `.template` is valid).
            if self.customs.contains_key(id) {
                self.update_custom(id, new, hidden);
            } else {
                self.add_custom(dir, id, e.created, new, hidden);
            }
        }
    }

    fn add_custom(&mut self, dir: &Path, id: &str, stamp: i64, new: bool, hidden: bool) {
        let file = dir.join(format!("{id}.template"));
        let Some(t) = load_custom(&file) else {
            log::warn!("Template properties are invalid");
            return;
        };
        if self.customs.contains_key(id) {
            log::warn!("Custom template {id} already exists");
            return;
        }
        self.customs.insert(id.to_owned(), CustomDoc { stamp });
        // createEntries FUN_1406c4100: orientation != 1 portrait, != 0 landscape.
        let mut add = Vec::new();
        if t.orientation != 1 {
            add.push(false);
        }
        if t.orientation != 0 {
            add.push(true);
        }
        for landscape in add {
            let e = Entry {
                name: t.name.clone(),
                icon_code: String::new(),
                categories: t.categories.clone(),
                landscape,
                filename: format!("{id}{}", if landscape { ":l" } else { ":p" }),
                url: file.clone(),
                supported_screens: t.supported_screens.clone(),
                custom: Some(id.to_owned()),
                new,
                hidden,
            };
            self.insert_sorted(e);
        }
        log::debug!("Added custom template {id}");
    }

    fn update_custom(&mut self, id: &str, new: bool, hidden: bool) {
        let mut changed = false;
        for e in self.entries.iter_mut().filter(|e| e.custom.as_deref() == Some(id)) {
            if e.new != new || e.hidden != hidden {
                (e.new, e.hidden) = (new, hidden);
                changed = true;
            }
        }
        if changed {
            // std::sort FUN_1406b60c0 after a change, as in appendTemplate.
            self.resort();
        }
    }

    fn remove_custom(&mut self, id: &str) {
        if self.customs.remove(id).is_none() {
            log::debug!("Custom template {id} not found");
            return;
        }
        self.entries.retain(|e| e.custom.as_deref() != Some(id));
        log::info!("Removed custom template {id}");
    }
}

/// The `.metadata` `new` key (MetadataFile +0x64).
fn metadata_new(dir: &Path, id: &str) -> bool {
    std::fs::read(dir.join(format!("{id}.metadata")))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("new").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// The fields loadTemplate FUN_14069f490 reads through FUN_1408820e0.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomFields {
    pub name: String,
    pub author: String,
    pub template_version: String,
    pub format_version: i64,
    /// "landscape" 1, "portrait" 0, anything else 2.
    pub orientation: u8,
    pub categories: Vec<String>,
    pub supported_screens: Vec<String>,
}

/// loadTemplate, then createEntries' validity test: None when the file is missing, empty, not
/// JSON, or name, author or templateVersion is empty, formatVersion is not above 0, or there
/// is no category.
pub fn load_custom(file: &Path) -> Option<CustomFields> {
    let bytes = read_template(file)?;
    if bytes.is_empty() {
        log::warn!("No content in: {}", file.display());
        return None;
    }
    let v: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("invalid json: {e}");
            return None;
        }
    };
    let o = v.as_object().cloned().unwrap_or_default();
    let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    // QJsonValue::toInt(0): a double with an integral value converts, anything else is 0.
    let format_version = o.get("formatVersion").and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))).unwrap_or(0);
    let only_strings = |k: &str| -> Vec<String> { o.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(|e| e.as_str().map(str::to_owned)).collect() };
    let f = CustomFields {
        name: s("name"),
        author: s("author"),
        template_version: s("templateVersion"),
        format_version,
        orientation: match s("orientation").as_str() {
            "landscape" => 1,
            "portrait" => 0,
            _ => 2,
        },
        categories: only_strings("categories"),
        supported_screens: only_strings("supportedScreens"),
    };
    let ok = !f.name.is_empty() && !f.author.is_empty() && !f.template_version.is_empty() && f.format_version > 0 && !f.categories.is_empty();
    ok.then_some(f)
}

/// FUN_14069fa10: the `.template` bytes, at most 0xa00000 of them; None ("Template file
/// missing") when the file is not there.
pub fn read_template(file: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(_) => {
            log::warn!("Template file missing: {}", file.display());
            return None;
        }
    };
    let mut out = Vec::new();
    f.take(0xa0_0000).read_to_end(&mut out).ok()?;
    Some(out)
}

/// A fresh folder for one unzip: QTemporaryDir, in TempLocation.
fn tempdir() -> Option<PathBuf> {
    let parent = std::env::temp_dir();
    for n in 0..1000u32 {
        let p = parent.join(format!("rmclient-templates-{}-{n}", std::process::id()));
        if std::fs::create_dir(&p).is_ok() {
            return Some(p);
        }
    }
    None
}

/// QJsonDocument::toJson(Indented) (qjsonwriter.cpp, Qt 6.10.3): 4-space indents, `": "`,
/// `",\n"` between members, an empty container as the opening bracket, a newline, the indent
/// and the closing one, and a final newline after the top-level object.
pub fn qt_indented(v: &Value) -> Vec<u8> {
    fn esc(s: &str, out: &mut String) {
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u00{:02x}", c as u32)),
                c => out.push(c),
            }
        }
    }
    fn value(v: &Value, indent: usize, out: &mut String) {
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::String(s) => {
                out.push('"');
                esc(s, out);
                out.push('"');
            }
            Value::Array(a) => {
                out.push_str("[\n");
                let pad = " ".repeat(4 * (indent + 1));
                for (i, e) in a.iter().enumerate() {
                    out.push_str(&pad);
                    value(e, indent + 1, out);
                    out.push_str(if i + 1 == a.len() { "\n" } else { ",\n" });
                }
                out.push_str(&" ".repeat(4 * indent));
                out.push(']');
            }
            Value::Object(o) => {
                out.push_str("{\n");
                let pad = " ".repeat(4 * (indent + 1));
                // QJsonObject keeps its keys sorted.
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort_by(|a, b| utf16_cmp(a, b));
                for (i, k) in keys.iter().enumerate() {
                    out.push_str(&pad);
                    out.push('"');
                    esc(k, out);
                    out.push_str("\": ");
                    value(&o[k.as_str()], indent + 1, out);
                    out.push_str(if i + 1 == keys.len() { "\n" } else { ",\n" });
                }
                out.push_str(&" ".repeat(4 * indent));
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    value(v, 0, &mut out);
    if v.is_object() {
        out.push('\n');
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::kzip::tests::zip;

    /// A fresh folder per test: `<tmp>/rmclient-tlib-<name>-<pid>`, emptied first.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rmclient-tlib-{name}-{}", std::process::id()));
        if d.exists() {
            std::fs::remove_dir_all(&d).unwrap();
        }
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Our own stand-in for the qrc's templates.json: four entries, one landscape twin.
    fn qrc(d: &Path) -> PathBuf {
        let q = d.join("qrc");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(
            q.join("templates.json"),
            br#"{"templates": [
                {"name": "Lines", "filename": "T Lines", "iconCode": "a", "categories": ["Lines"]},
                {"name": "Blank", "filename": "Blank", "iconCode": "b", "categories": ["Creative"]},
                {"name": "Dots", "filename": "T Dots", "iconCode": "c", "landscape": true, "categories": ["Grids"]},
                {"name": "Dots", "filename": "T Dots", "iconCode": "c", "categories": ["Grids"]},
                {"name": "Bad", "filename": "T Bad", "iconCode": "d", "categories": [], "author": "x"}
            ]}"#,
        )
        .unwrap();
        q
    }

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut e = png::Encoder::new(&mut out, w, h);
            e.set_color(png::ColorType::Rgba);
            let mut wr = e.write_header().unwrap();
            wr.write_image_data(&vec![0x80; (w * h * 4) as usize]).unwrap();
        }
        out
    }

    fn template_zip(manifest: &str, svg: bool) -> Vec<u8> {
        let png = png_bytes(4, 2);
        let mut e: Vec<(&[u8], &[u8], u16)> = vec![(b"manifest.json", manifest.as_bytes(), 8), (b"image.png", &png, 0)];
        if svg {
            e.push((b"image.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", 8));
        }
        zip(&e)
    }

    #[test]
    fn the_key_check_wants_exact_sets() {
        let o = |s: &str| serde_json::from_str::<Value>(s).unwrap().as_object().unwrap().clone();
        assert!(keys_ok(&o(r#"{"name":"a","iconCode":"b","categories":[]}"#), true));
        assert!(keys_ok(&o(r#"{"name":"a","iconCode":"b","categories":[],"landscape":true,"supportedScreens":[]}"#), true));
        // importZippedTemplate adds filename itself: a manifest carrying it fails.
        assert!(!keys_ok(&o(r#"{"name":"a","filename":"a","iconCode":"b","categories":[]}"#), true));
        assert!(!keys_ok(&o(r#"{"name":"a","categories":[]}"#), true));
        assert!(keys_ok(&o(r#"{"name":"a","filename":"a","iconCode":"b","categories":[]}"#), false));
        assert!(!keys_ok(&o(r#"{"name":"a","filename":"a","iconCode":"b","categories":[],"author":"x"}"#), false));
    }

    #[test]
    fn built_ins_sort_blank_first_and_portrait_before_landscape() {
        let d = scratch("sort");
        let l = Library::built_in(Some(qrc(&d)));
        let got: Vec<(&str, bool)> = l.entries.iter().map(|e| (e.filename.as_str(), e.landscape)).collect();
        // "Bad" carries an extra key and is refused.
        assert_eq!(got, [("Blank", false), ("T Dots", false), ("T Dots", true), ("T Lines", false)]);
        let r = l.resolve("T Dots").unwrap();
        assert!(!r.landscape, "the first match is the portrait twin");
        assert_eq!(l.entries[3].url, d.join("qrc").join("T Lines.png"));
        assert!(l.resolve("T Bad").is_none());
    }

    #[test]
    fn a_zip_is_imported_into_the_import_root() {
        let d = scratch("import");
        let (custom, import) = (d.join("templates/custom"), d.join("templates/import"));
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join("mine.zip"), template_zip(r#"{"name":"My Grid.v2","iconCode":"e9fe","categories":["Mine"],"landscape":false}"#, true)).unwrap();
        // A stale file in the import root goes at start.
        std::fs::create_dir_all(&import).unwrap();
        std::fs::write(import.join("stale.png"), b"x").unwrap();
        let l = Library::new(Some(qrc(&d)), custom.clone(), import.clone());
        assert!(!import.join("stale.png").exists());
        assert!(import.join("My Grid.v2.png").is_file() && import.join("My Grid.v2.svg").is_file());
        assert!(custom.join("mine.zip").is_file(), "the zip stays");
        let e = l.entries.iter().find(|e| e.filename == "My Grid.v2").unwrap();
        assert_eq!((e.name.as_str(), e.icon_code.as_str(), e.url.clone()), ("My Grid.v2", "e9fe", import.join("My Grid.v2.png")));
        // baseName stops at the first dot, so the SVG beside it is not found.
        let r = l.resolve("My Grid.v2").unwrap();
        assert_eq!(r.source, Source::Files { png: Some(import.join("My Grid.v2.png")), svg: None, template: None });
        // writeIndex: every entry, sorted, Qt's indented JSON.
        let idx = std::fs::read_to_string(import.join("templates.json")).unwrap();
        let v: Value = serde_json::from_str(&idx).unwrap();
        let names: Vec<&str> = v["templates"].as_array().unwrap().iter().map(|e| e["filename"].as_str().unwrap()).collect();
        assert_eq!(names, ["Blank", "T Dots", "T Dots", "T Lines", "My Grid.v2"]);
        assert!(idx.starts_with("{\n    \"templates\": [\n        {\n            \"categories\": [\n                \"Creative\"\n            ],\n            \"filename\": \"Blank\",\n"), "{idx}");
        assert!(idx.ends_with("        }\n    ]\n}\n"));
    }

    #[test]
    fn a_zip_named_like_a_built_in_replaces_it() {
        let d = scratch("replace");
        let (custom, import) = (d.join("t/custom"), d.join("t/import"));
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join("a.zip"), template_zip(r#"{"name":"T Lines","iconCode":"z","categories":["X"]}"#, false)).unwrap();
        let l = Library::new(Some(qrc(&d)), custom, import.clone());
        let hits: Vec<&Entry> = l.entries.iter().filter(|e| e.filename == "T Lines").collect();
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].icon_code.as_str(), hits[0].url.clone()), ("z", import.join("T Lines.png")));
        // A landscape twin is a different entry: the portrait one stays.
        let (custom2, import2) = (d.join("u/custom"), d.join("u/import"));
        std::fs::create_dir_all(&custom2).unwrap();
        std::fs::write(custom2.join("a.zip"), template_zip(r#"{"name":"T Lines","iconCode":"z","categories":["X"],"landscape":true}"#, false)).unwrap();
        let l = Library::new(Some(qrc(&d)), custom2, import2);
        assert_eq!(l.entries.iter().filter(|e| e.filename == "T Lines").count(), 2);
        // The replaced entry takes the zip's name and is sorted again: "Zed" was last, its
        // replacement "A Zed" comes right after Blank.
        let q = d.join("q2");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(q.join("templates.json"), br#"{"templates": [
            {"name": "Blank", "filename": "Blank", "iconCode": "b", "categories": ["X"]},
            {"name": "Lines", "filename": "T Lines", "iconCode": "a", "categories": ["X"]},
            {"name": "Zed", "filename": "A Zed", "iconCode": "c", "categories": ["X"]}
        ]}"#).unwrap();
        let (custom3, import3) = (d.join("v/custom"), d.join("v/import"));
        std::fs::create_dir_all(&custom3).unwrap();
        std::fs::write(custom3.join("a.zip"), template_zip(r#"{"name":"A Zed","iconCode":"z","categories":["X"]}"#, false)).unwrap();
        let l = Library::new(Some(q), custom3, import3);
        let got: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(got, ["Blank", "A Zed", "Lines"]);
    }

    #[test]
    fn bad_zips_are_refused_and_no_zips_write_no_index() {
        let d = scratch("refuse");
        let (custom, import) = (d.join("t/custom"), d.join("t/import"));
        let l = Library::new(Some(qrc(&d)), custom.clone(), import.clone());
        assert!(custom.is_dir() && import.is_dir());
        assert!(!import.join("templates.json").exists(), "no zips, no writeIndex");
        assert_eq!(l.entries.len(), 4);
        // A manifest with filename, a manifest with no PNG, a file that is not a zip: none
        // imported, but writeIndex still runs.
        std::fs::write(custom.join("1.zip"), template_zip(r#"{"name":"A","filename":"A","iconCode":"z","categories":["X"]}"#, false)).unwrap();
        std::fs::write(custom.join("2.zip"), zip(&[(b"manifest.json", br#"{"name":"B","iconCode":"z","categories":["X"]}"#, 0)])).unwrap();
        std::fs::write(custom.join("3.zip"), b"not a zip").unwrap();
        std::fs::write(custom.join("4.zip"), template_zip(r#"{"name":5,"iconCode":"z","categories":["X"]}"#, false)).unwrap();
        let l = Library::new(Some(qrc(&d)), custom, import.clone());
        assert_eq!(l.entries.len(), 4);
        assert!(import.join("templates.json").is_file());
    }

    fn custom_doc(dir: &Path, id: &str, template: &str, parent: &str) -> crate::library::Entry {
        std::fs::write(dir.join(format!("{id}.metadata")), format!(r#"{{"type":"TemplateType","visibleName":"t","parent":"{parent}","lastModified":"5","new":false}}"#)).unwrap();
        std::fs::write(dir.join(format!("{id}.template")), template).unwrap();
        crate::library::parse_metadata(id, &std::fs::read(dir.join(format!("{id}.metadata"))).unwrap()).unwrap()
    }

    const TPL: &str = r#"{"name":"Ruled","author":"us","templateVersion":"1.0.0","formatVersion":1,"categories":["Lines"],"orientation":"portrait","items":[]}"#;

    #[test]
    fn template_documents_become_custom_entries() {
        let d = scratch("custom");
        let lib = d.join("library");
        std::fs::create_dir_all(&lib).unwrap();
        let mut l = Library::built_in(Some(qrc(&d)));
        let a = custom_doc(&lib, "aaaa", TPL, "");
        let b = custom_doc(&lib, "bbbb", &TPL.replace("portrait", "both").replace("Ruled", "Both"), "trash");
        let c = custom_doc(&lib, "cccc", &TPL.replace(r#""author":"us","#, ""), "");
        l.sync_custom(&lib, &[a.clone(), b.clone(), c.clone()]);
        let names: Vec<&str> = l.entries.iter().map(|e| e.filename.as_str()).collect();
        assert_eq!(names, ["Blank", "bbbb:p", "bbbb:l", "T Dots", "T Dots", "T Lines", "aaaa:p"]);
        assert!(l.entries.iter().filter(|e| e.custom.as_deref() == Some("bbbb")).all(|e| e.hidden));
        let r = l.resolve("aaaa:p").unwrap();
        assert_eq!(r, Resolved { landscape: false, source: Source::Custom { id: "aaaa".into(), file: lib.join("aaaa.template") } });
        assert!(l.resolve("aaaa:l").is_none() && l.resolve("cccc:p").is_none());
        // An entry whose template did not load is tried again at the next load.
        std::fs::write(lib.join("cccc.template"), TPL.replace("Ruled", "Later")).unwrap();
        l.sync_custom(&lib, &[a.clone(), b.clone(), c.clone()]);
        assert!(l.resolve("cccc:p").is_some());
        // Gone from the library: removed.
        l.sync_custom(&lib, &[a]);
        assert!(l.resolve("bbbb:p").is_none() && l.resolve("aaaa:p").is_some());
    }

    /// Two new custom templates: the later createdTime goes first (FUN_1406819c0 is
    /// MetadataFile +0x20), whatever their lastModified says.
    #[test]
    fn new_custom_templates_sort_by_created_time() {
        let d = scratch("created");
        let lib = d.join("library");
        std::fs::create_dir_all(&lib).unwrap();
        let mut l = Library::built_in(Some(qrc(&d)));
        let doc = |id: &str, created: &str, modified: &str| {
            std::fs::write(lib.join(format!("{id}.metadata")), format!(r#"{{"type":"TemplateType","visibleName":"t","parent":"","createdTime":"{created}","lastModified":"{modified}","new":true}}"#)).unwrap();
            std::fs::write(lib.join(format!("{id}.template")), TPL).unwrap();
            crate::library::parse_metadata(id, &std::fs::read(lib.join(format!("{id}.metadata"))).unwrap()).unwrap()
        };
        let a = doc("aaaa", "100", "900");
        let b = doc("bbbb", "200", "800");
        l.sync_custom(&lib, &[a, b]);
        let names: Vec<&str> = l.entries.iter().map(|e| e.filename.as_str()).collect();
        assert_eq!(&names[..3], ["Blank", "bbbb:p", "aaaa:p"]);
    }

    /// The zipped template listing (FileSystem slot 0xb0, flag 1) skips hidden files.
    #[test]
    fn hidden_zips_are_not_listed() {
        let d = scratch("hiddenzip");
        let (custom, import) = (d.join("t/custom"), d.join("t/import"));
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join(".a.zip"), template_zip(r#"{"name":"A","iconCode":"z","categories":["X"]}"#, false)).unwrap();
        let l = Library::new(Some(qrc(&d)), custom, import.clone());
        assert_eq!(l.entries.len(), 4);
        assert!(!import.join("templates.json").exists());
    }

    /// The example the Templates editor design would write (agent-reports/templates.md): it
    /// parses at the three paper sizes in both orientations, passes createEntries' checks,
    /// carries a PNG icon, keeps under loadTemplate's 0xa00000-byte cap, and is already in
    /// QJsonDocument's indented form.
    #[test]
    fn the_editor_example_template_loads_and_parses() {
        let bytes = include_bytes!("../tests/data/templates/ruled-margin.template");
        for paper in [(1404.0, 1872.0), (1620.0, 2160.0), (820.27, 1458.26)] {
            for landscape in [false, true] {
                crate::template::parse(bytes, crate::template::Spec::new(paper, landscape)).unwrap_or_else(|e| panic!("{paper:?} {landscape}: {e}"));
            }
        }
        let d = scratch("example");
        let f = d.join("x.template");
        std::fs::write(&f, bytes).unwrap();
        let c = load_custom(&f).expect("createEntries accepts it");
        assert_eq!((c.name.as_str(), c.orientation, c.categories.as_slice()), ("Ruled with margin", 0, &["Lines".to_owned()][..]));
        assert!(c.supported_screens.is_empty(), "no supportedScreens: listed as supported on every paper size");
        let v: Value = serde_json::from_slice(bytes).unwrap();
        use base64::Engine;
        let icon = base64::engine::general_purpose::STANDARD.decode(v["iconData"].as_str().unwrap()).unwrap();
        assert!(icon.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(bytes.len() < 0xa0_0000);
        assert_eq!(qt_indented(&v), bytes.to_vec());
    }

    #[test]
    fn qt_indented_matches_qjsonwriter() {
        let v = serde_json::json!({"b": [], "a": {"x": "q\"\n\u{1}"}, "c": [1, true]});
        let s = String::from_utf8(qt_indented(&v)).unwrap();
        assert_eq!(s, "{\n    \"a\": {\n        \"x\": \"q\\\"\\n\\u0001\"\n    },\n    \"b\": [\n    ],\n    \"c\": [\n        1,\n        true\n    ]\n}\n");
    }

    #[test]
    fn the_roots_sit_beside_the_profiles() {
        let (c, i) = roots(Path::new("/x/rmclient/bench-127.0.0.1-8085"));
        assert_eq!((c, i), (PathBuf::from("/x/rmclient/templates/custom"), PathBuf::from("/x/rmclient/templates/import")));
    }
}
