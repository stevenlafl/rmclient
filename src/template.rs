//! Page templates, drawn the way the app's SceneTemplateRenderer does (docs/traces/templates.md).
//!
//! A page's cPages `template` register names an entry of the template library
//! (template_lib.rs: the app's templates.json, imported zips, TemplateType documents); its
//! `.template` JSON is parsed once per paper size into an item tree (groups that tile, paths,
//! texts) with every expression evaluated at parse time, and drawn under the ink. The hexagon
//! and calligraphy names are drawn in code, an imported template's SVG through crate::qsvg (or
//! its PNG as a picture when it has no SVG). The
//! template files and fonts are the app's own and are read at run time from the extracted
//! resources (text.rs resources_dir), never committed.

use crate::ink::{Canvas, Xform};
use crate::template_lib::{Library, Source};
use crate::text::PaintFont;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Stroke, StrokeDash, Transform};

/// Qt::lightGray, the desktop's LightTheme pen colour (section 5).
const LIGHT_GRAY: u32 = 0xffc0c0c0;
/// physicalDpi on the desktop (FUN_140a0de10, 0x140d6f670).
const DPI: f64 = 226.0;

/// The parse spec (parser +0x10 .. +0x40): template size, paperRect, dpi.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub w: f64,
    pub h: f64,
    pub paper: (f64, f64, f64, f64),
}

impl Spec {
    /// Section 3: (pw, ph) is the scene's paper size; landscape templates swap it; paperRect is
    /// the landscape note rect whatever the orientation.
    pub fn new(paper: (f64, f64), landscape: bool) -> Spec {
        let (pw, ph) = paper;
        let (w, h) = if landscape { (ph, pw) } else { (pw, ph) };
        Spec { w, h, paper: (-ph / 2.0, 0.0, ph, pw) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    M(f64, f64),
    L(f64, f64),
    C(f64, f64, f64, f64, f64, f64),
    Z,
}

#[derive(Debug)]
enum Item {
    Group { b: (f64, f64, f64, f64), rows: i64, cols: i64, children: Vec<Item> },
    Path { segs: Vec<Seg>, stroke: u32, fill: u32, width: f64, aa: bool },
    Text { text: String, size: i32, color: u32, x: f64, y: f64, bold: bool, italic: bool, rot: f64 },
}

/// A parsed `.template`.
#[derive(Debug)]
pub struct Parsed {
    items: Vec<Item>,
    spec: Spec,
}

/// What a page draws as its template (the renderer's draw kind, section 1.2).
#[derive(Debug)]
pub enum Template {
    Custom(Parsed),
    Hexagon(u8),
    Calligraphy(u8),
    /// Kinds 3 (P_PngNonContinuous) and 11 (LS_PngNonContinuous): the picture drawn once.
    Png { img: Arc<tiny_skia::Pixmap>, landscape: bool },
    /// Kind 2, types 8 (P_SvgNonContinuous) and 9 (LS_SvgNonContinuous): the SVG drawn once.
    /// None for an SVG file QSvgRenderer does not take, which draws nothing.
    Svg { svg: Option<Arc<crate::qsvg::Svg>>, landscape: bool },
}

// ---------------------------------------------------------------------------------------------
// Expressions (section 2.5)

struct Ctx<'a> {
    spec: Spec,
    consts: HashMap<String, f64>,
    stack: Vec<(f64, f64, f64, f64)>,
    text_width: Option<f64>,
    _p: std::marker::PhantomData<&'a ()>,
}

struct Lex<'s> {
    s: &'s [u8],
    i: usize,
}

impl Lex<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, t: &str) -> bool {
        self.ws();
        if self.s[self.i..].starts_with(t.as_bytes()) {
            self.i += t.len();
            true
        } else {
            false
        }
    }
}

impl Ctx<'_> {
    fn lookup(&self, name: &str) -> Result<f64, String> {
        let s = self.spec;
        let parent = |k: usize| self.stack.last().map(|b| [b.2, b.3, b.0, b.1][k]);
        let v = match name {
            "templateWidth" => Some(s.w),
            "templateHeight" => Some(s.h),
            "parentWidth" => parent(0),
            "parentHeight" => parent(1),
            "parentX" => parent(2),
            "parentY" => parent(3),
            "physicalDpi" => Some(DPI),
            "pixelRatio" => Some(DPI / 227.0),
            "paperOriginX" => Some(s.w * 0.5 + s.paper.0),
            "paperOriginY" => Some(s.paper.1),
            "paperWidth" => Some(s.paper.2),
            "paperHeight" => Some(s.paper.3),
            "textWidth" => self.text_width,
            _ => None,
        };
        v.or_else(|| self.consts.get(name).copied()).ok_or_else(|| format!("unknown constant: '{name}'"))
    }

    /// FUN_140a8a760: a JSON number as is; a string parsed completely.
    fn value(&self, v: &Value) -> Result<f64, String> {
        match v {
            Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => self.eval(s).map_err(|e| format!("failed to parse expression '{s}': {e}")),
            _ => Err("expected number or expression".into()),
        }
    }

    fn eval(&self, s: &str) -> Result<f64, String> {
        let mut l = Lex { s: s.as_bytes(), i: 0 };
        let v = self.expr(&mut l)?;
        if l.peek().is_some() {
            return Err("illegal expression".into());
        }
        Ok(v)
    }

    fn expr(&self, l: &mut Lex) -> Result<f64, String> {
        let first = self.sum(l)?;
        if !matches!(l.peek(), Some(b'=' | b'!' | b'>' | b'<')) {
            return Ok(first);
        }
        let mut c = self.and_chain(l, first)?;
        while l.eat("||") {
            let s = self.sum(l)?;
            let d = self.and_chain(l, s)?;
            c = c || d;
        }
        if !l.eat("?") {
            return Err("missing '?' in ternary operator".into());
        }
        let a = self.sum(l)?;
        if !l.eat(":") {
            return Err("missing ':' in ternary operator".into());
        }
        let b = self.sum(l)?;
        Ok(if c { a } else { b })
    }

    fn and_chain(&self, l: &mut Lex, lhs: f64) -> Result<bool, String> {
        let mut c = self.compare(l, lhs)?;
        while l.eat("&&") {
            let s = self.sum(l)?;
            let d = self.compare(l, s)?;
            c = c && d;
        }
        Ok(c)
    }

    fn compare(&self, l: &mut Lex, lhs: f64) -> Result<bool, String> {
        if l.eat("==") {
            Ok(lhs == self.sum(l)?)
        } else if l.eat("!=") {
            Ok(lhs != self.sum(l)?)
        } else if l.eat(">") {
            Ok(lhs > self.sum(l)?)
        } else if l.eat("<") {
            Ok(lhs < self.sum(l)?)
        } else {
            Err("unsupported condition in operator".into())
        }
    }

    fn sum(&self, l: &mut Lex) -> Result<f64, String> {
        if matches!(l.peek(), Some(b'&' | b'|' | b'?' | b':')) {
            return Err("unexpected operator".into());
        }
        let mut v = self.term(l)?;
        loop {
            match l.peek() {
                Some(b'+') => {
                    l.i += 1;
                    v += self.term(l)?;
                }
                Some(b'-') => {
                    l.i += 1;
                    v -= self.term(l)?;
                }
                _ => return Ok(v),
            }
        }
    }

    fn term(&self, l: &mut Lex) -> Result<f64, String> {
        let mut v = self.unary(l)?;
        loop {
            match l.peek() {
                Some(b'*') => {
                    l.i += 1;
                    v *= self.unary(l)?;
                }
                Some(b'/') => {
                    l.i += 1;
                    let d = self.unary(l)?;
                    if d == 0.0 {
                        return Err("division by zero".into());
                    }
                    v /= d;
                }
                _ => return Ok(v),
            }
        }
    }

    fn unary(&self, l: &mut Lex) -> Result<f64, String> {
        match l.peek() {
            Some(b'+') => {
                l.i += 1;
                self.unary(l)
            }
            Some(b'-') => {
                l.i += 1;
                Ok(-self.unary(l)?)
            }
            Some(b'(') => {
                l.i += 1;
                let v = self.expr(l)?;
                if !l.eat(")") {
                    return Err("missing ')'".into());
                }
                Ok(v)
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let st = l.i;
                while l.i < l.s.len() && (l.s[l.i].is_ascii_alphanumeric() || l.s[l.i] == b'_') {
                    l.i += 1;
                }
                self.lookup(std::str::from_utf8(&l.s[st..l.i]).unwrap_or(""))
            }
            _ => {
                let st = l.i;
                let mut dots = 0;
                while l.i < l.s.len() && (l.s[l.i].is_ascii_digit() || l.s[l.i] == b'.') {
                    dots += usize::from(l.s[l.i] == b'.');
                    l.i += 1;
                }
                let t = std::str::from_utf8(&l.s[st..l.i]).unwrap_or("");
                if t.is_empty() || dots > 1 {
                    return Err("invalid number".into());
                }
                // strtod: "." alone reads 0.
                Ok(t.parse::<f64>().unwrap_or(0.0))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Parsing (sections 2.1 to 2.4)

/// FUN_140a8b580: `#RRGGBB` (alpha 0xff) or `#AARRGGBB` that fits a signed int.
fn color(v: Option<&Value>, absent: u32) -> Result<u32, String> {
    let s = match v {
        None => return Ok(absent),
        Some(Value::Null) => return Ok(0),
        Some(Value::String(s)) => s,
        Some(_) => return Err("invalid color, expected '#RRGGBB'-style string".into()),
    };
    let hex = s.strip_prefix('#').filter(|_| s.len() == 7 || s.len() == 9).ok_or("invalid color, expected '#RRGGBB'-style string")?;
    let n = i64::from_str_radix(hex, 16).ok().filter(|n| i32::try_from(*n).is_ok()).ok_or("invalid color; failed to convert from string")?;
    Ok(if s.len() == 7 { 0xff000000 | (n as u32 & 0xffffff) } else { n as u32 })
}

/// QJsonValue::toInt: integral doubles only, else 0.
fn to_int(v: Option<&Value>) -> i64 {
    v.and_then(Value::as_f64).filter(|f| f.fract() == 0.0 && f.abs() <= i32::MAX as f64).map_or(0, |f| f as i64)
}

fn bool_key(o: &Map<String, Value>, k: &str) -> Result<bool, String> {
    match o.get(k) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(v) => Err(format!("boolean value expected, got='{v}'")),
    }
}

impl Ctx<'_> {
    /// FUN_140a883b0: the repeat codes.
    fn repeat(&self, v: Option<&Value>, rows: bool) -> i64 {
        match v {
            Some(Value::Number(_)) => to_int(v),
            Some(Value::String(s)) => match (s.as_str(), rows) {
                ("infinite", _) => -1,
                ("up", true) => -2,
                ("down", true) => -3,
                ("left", false) => -4,
                ("right", false) => -5,
                _ => self.eval(s).map_or(0, |f| f as i64),
            },
            _ => 0,
        }
    }

    fn visible(&self, o: &Map<String, Value>) -> Result<bool, String> {
        match o.get("visible") {
            Some(Value::Bool(b)) => Ok(*b),
            Some(Value::String(s)) => Ok(self.eval(s).map_err(|e| format!("failed to parse expression '{s}': {e}"))?.abs() > 1e-5),
            _ => Ok(true),
        }
    }

    /// FUN_140a8c3d0. None for an invisible item.
    fn item(&mut self, v: &Value) -> Result<Option<Item>, String> {
        let o = v.as_object().ok_or("item is not an object")?;
        let id = o.get("id").and_then(Value::as_str).unwrap_or("");
        let r = match o.get("type").and_then(Value::as_str) {
            Some("group") => self.group(o),
            Some("path") => self.path(o),
            Some("text") => self.text(o),
            _ => Err("unknown item type".into()),
        };
        let it = r.map_err(|e| format!("[{}]:{id} {e}", o.get("type").and_then(Value::as_str).unwrap_or("")))?;
        Ok(if self.visible(o)? { Some(it) } else { None })
    }

    fn group(&mut self, o: &Map<String, Value>) -> Result<Item, String> {
        let rep = o.get("repeat").and_then(Value::as_object);
        let rows = rep.map_or(0, |r| self.repeat(r.get("rows"), true));
        let cols = rep.map_or(0, |r| self.repeat(r.get("columns"), false));
        let bb = o.get("boundingBox").and_then(Value::as_object).ok_or("missing or invalid bounds")?;
        let f = |k| bb.get(k).ok_or_else(|| "missing or invalid bounds".to_string()).and_then(|v| self.value(v));
        let b = (f("x")?, f("y")?, f("width")?, f("height")?);
        if !(b.2 > 0.0 && b.3 > 0.0) {
            return Err("missing or invalid bounds".into());
        }
        let ch = o.get("children").and_then(Value::as_array).filter(|a| !a.is_empty()).ok_or("missing or empty 'children' list")?;
        self.stack.push(b);
        let mut children = Vec::new();
        let r = (|| {
            for c in ch {
                if let Some(i) = self.item(c)? {
                    children.push(i);
                }
            }
            Ok::<(), String>(())
        })();
        self.stack.pop();
        r?;
        if children.is_empty() {
            return Err("missing or empty 'children' list".into());
        }
        Ok(Item::Group { b, rows, cols, children })
    }

    fn path(&mut self, o: &Map<String, Value>) -> Result<Item, String> {
        let data = o.get("data").and_then(Value::as_array).filter(|a| !a.is_empty()).ok_or("missing or empty 'data'")?;
        let mut segs = Vec::new();
        let mut cmd: Option<char> = None;
        let mut args: Vec<f64> = Vec::new();
        let mut flush = |cmd: Option<char>, args: &mut Vec<f64>| -> Result<(), String> {
            let Some(c) = cmd else { return Ok(()) };
            let (n, name) = match c {
                'M' => (2, "moveTo (M)"),
                'L' => (2, "lineTo (L)"),
                'C' => (6, "cubicTo (C)"),
                _ => (0, "close (Z)"),
            };
            if args.len() != n {
                return Err(format!("invalid {name} command, got {} arguments, expected {}", args.len(), if n == 0 { "none".into() } else { n.to_string() }));
            }
            let a = &args[..];
            segs.push(match c {
                'M' => Seg::M(a[0], a[1]),
                'L' => Seg::L(a[0], a[1]),
                'C' => Seg::C(a[0], a[1], a[2], a[3], a[4], a[5]),
                _ => Seg::Z,
            });
            args.clear();
            Ok(())
        };
        for v in data {
            match v.as_str() {
                Some(s @ ("M" | "L" | "C" | "Z")) => {
                    flush(cmd, &mut args)?;
                    cmd = s.chars().next();
                }
                _ => args.push(self.value(v)?),
            }
        }
        flush(cmd, &mut args)?;
        let stroke = color(o.get("strokeColor"), 0xff000000)?;
        let fill = color(o.get("fillColor"), 0)?;
        if stroke == 0 && fill == 0 {
            return Err("illegal combination of 'strokeColor' and 'fillColor', path is fully invisible".into());
        }
        let width = o.get("strokeWidth").and_then(Value::as_f64).unwrap_or(0.0);
        let aa = o.get("antialiasing").and_then(Value::as_bool).unwrap_or(true);
        Ok(Item::Path { segs, stroke, fill, width, aa })
    }

    fn text(&mut self, o: &Map<String, Value>) -> Result<Item, String> {
        let text = o.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("missing or empty 'text'")?.to_owned();
        let size = to_int(o.get("fontSize"));
        if size < 1 {
            return Err("invalid 'fontSize'".into());
        }
        let color = color(o.get("color"), 0xff000000)?;
        let (bold, italic) = (bool_key(o, "bold")?, bool_key(o, "italic")?);
        let rot = o.get("rotation").and_then(Value::as_f64).unwrap_or(0.0);
        if !(-360.0..=360.0).contains(&rot) {
            return Err("invalid 'rotate'".into());
        }
        let pos = o.get("position").and_then(Value::as_object).ok_or("missing 'position'")?;
        // textWidth: QFontMetrics(QFont with pixel size, weight, italic).boundingRect(text).width.
        self.text_width = text_width(&text, size as f64, bold, italic).map(f64::from);
        let r = (|| {
            let x = self.value(pos.get("x").ok_or("missing 'position'")?)?;
            let y = self.value(pos.get("y").ok_or("missing 'position'")?)?;
            Ok::<_, String>((x, y))
        })();
        self.text_width = None;
        let (x, y) = r?;
        Ok(Item::Text { text, size: size as i32, color, x, y, bold, italic, rot })
    }
}

/// FUN_140a8aa90.
pub fn parse(bytes: &[u8], spec: Spec) -> Result<Parsed, String> {
    if bytes.is_empty() {
        return Err("no input".into());
    }
    let doc: Value = serde_json::from_slice(bytes).map_err(|e| format!("json parse error: {e}"))?;
    let root = doc.as_object().ok_or("json parse error: not an object")?;
    if !root.get("formatVersion").is_some_and(|v| v.is_number() && to_int(Some(v)) == 1) {
        return Err("incompatible version".into());
    }
    let mut cx = Ctx { spec, consts: HashMap::new(), stack: Vec::new(), text_width: None, _p: Default::default() };
    if let Some(c) = root.get("constants") {
        for e in c.as_array().ok_or("'constants' is not an array")? {
            let o = e.as_object().filter(|o| o.len() == 1).ok_or("a constant must be an object with one key")?;
            let (k, v) = o.iter().next().unwrap();
            let f = cx.value(v)?;
            cx.consts.insert(k.clone(), f);
        }
    }
    let items = root.get("items").and_then(Value::as_array).ok_or("missing 'items' array")?;
    let mut out = Vec::new();
    for i in items {
        if let Some(i) = cx.item(i)? {
            out.push(i);
        }
    }
    Ok(Parsed { items: out, spec })
}

/// QFontMetrics::boundingRect(text).width(): qRound(advances - first ink glyph's left bearing -
/// last glyph's right bearing) (QWindowsFontEngineDirectWrite::boundingBox, unrounded design
/// advances).
fn text_width(text: &str, px: f64, bold: bool, italic: bool) -> Option<i32> {
    let f = PaintFont::get(font_file(bold, italic))?;
    let g = f.shape(text, px);
    let total: f64 = g.iter().map(|g| g.adv).sum();
    let lb = g.iter().find_map(|g| f.bounds(g.id, px).filter(|b| b.1 > b.0).map(|b| b.0)).unwrap_or(0.0);
    let rb = g.last().map_or(0.0, |l| f.bounds(l.id, px).map_or(0.0, |b| f.advance(l.id, px) - b.1));
    Some((total - lb - rb).round() as i32)
}

// ---------------------------------------------------------------------------------------------
// Which template a page draws (section 1)

fn templates_dir() -> Option<std::path::PathBuf> {
    Some(crate::text::resources_dir()?.join("templates"))
}

/// The app's Templates object (template_lib.rs): set up by `init` with rmclient's data folder,
/// else the built-in entries alone.
fn library() -> &'static Mutex<Library> {
    LIB.get_or_init(|| Mutex::new(Library::built_in(templates_dir())))
}

static LIB: OnceLock<Mutex<Library>> = OnceLock::new();

/// createTemplatesModel FUN_1404cdeb0: the Templates constructor with the roots under
/// `<data_dir>/../templates` (template_lib::roots), which empties the import root and unpacks
/// every zip of the custom root into it. Once per process; later calls do nothing.
pub fn init(data_dir: &std::path::Path) {
    let (custom, import) = crate::template_lib::roots(data_dir);
    let _ = LIB.set(Mutex::new(Library::new(templates_dir(), custom, import)));
}

/// The library's TemplateType entries as custom templates (addCustomTemplate,
/// removeCustomTemplate, updateCustomTemplate), after each load of the library folder `dir`.
pub fn sync_custom(dir: &std::path::Path, entries: &[crate::library::Entry]) {
    library().lock().unwrap().sync_custom(dir, entries);
}

/// The template for a page whose register holds `name`, on paper `paper` (FUN_1400a55c0,
/// FUN_140a0bf80). None draws nothing (Blank, unknown names, parse failures). Parsed
/// templates are cached by (name, spec) like the app's three-entry cache, without its limit.
pub fn for_page(name: &str, paper: (f64, f64)) -> Option<Arc<Template>> {
    let name = name.strip_suffix(" variant").unwrap_or(name);
    if name == "Blank" || name.is_empty() {
        return None;
    }
    // No entry: the spec holds the name alone, which can still be a coded type.
    let r = library().lock().unwrap().resolve(name);
    let landscape = r.as_ref().is_some_and(|r| r.landscape);
    let spec = Spec::new(paper, landscape);
    // The JSON source: the `.template` file, or the custom template's loader bytes.
    let (json, label): (Option<Vec<u8>>, String) = match r.as_ref().map(|r| &r.source) {
        Some(Source::Files { template: Some(t), .. }) => (std::fs::read(t).ok(), t.display().to_string()),
        Some(Source::Custom { id, file }) => {
            let b = crate::template_lib::read_template(file);
            if b.is_none() {
                log::warn!("Unable to retrieve template {id} with error:Template file missing");
            }
            (b, String::new())
        }
        _ => (None, String::new()),
    };
    type Cache = Mutex<HashMap<(String, [u64; 2], Option<Vec<u8>>), Option<Arc<Template>>>>;
    static C: OnceLock<Cache> = OnceLock::new();
    // UX-FIX(FUN_140a83fd0): the app keys a loader spec's parse by name and spec only, so a
    // re-synced custom `.template` keeps its old parse while cached; we key it by its bytes
    // too so the page shows the template the library holds.
    let custom = matches!(r.as_ref().map(|r| &r.source), Some(Source::Custom { .. }));
    let key = (name.to_owned(), [spec.w.to_bits(), spec.h.to_bits()], if custom { json.clone() } else { None });
    let mut c = C.get_or_init(Default::default).lock().unwrap();
    c.entry(key)
        .or_insert_with(|| {
            if let Some(bytes) = &json {
                match parse(bytes, spec) {
                    Ok(p) => return Some(Arc::new(Template::Custom(p))),
                    Err(e) => log::warn!("failed to parse template file: {label}. Error: {e}"),
                }
            }
            let coded = match name {
                "P Hexagon large" => Some(Template::Hexagon(1)),
                "P Hexagon medium" => Some(Template::Hexagon(2)),
                "P Hexagon small" => Some(Template::Hexagon(3)),
                "P Calligraphy large" => Some(Template::Calligraphy(4)),
                "P Calligraphy medium" => Some(Template::Calligraphy(5)),
                "LS Calligraphy large" => Some(Template::Calligraphy(6)),
                "LS Calligraphy medium" => Some(Template::Calligraphy(7)),
                _ => None,
            };
            if let Some(t) = coded {
                return Some(Arc::new(t));
            }
            // FUN_140a0e5b0: an existing SVG file makes the type 8 or 9 (kind 2), whether or not
            // QSvgRenderer::load(fileName) takes it; FUN_140a0bf80 loads the PNG only when the
            // renderer is not valid, but kind 2 draws the renderer alone (FUN_140a0d990), so an
            // invalid SVG draws nothing. Without an SVG, the PNG (kind 3).
            let Some(Source::Files { png, svg, .. }) = r.as_ref().map(|r| &r.source) else { return None };
            if let Some(svg) = svg {
                let s = crate::qsvg::load_file(svg).map(Arc::new);
                if s.is_none() {
                    log::warn!("template {name}: {} is not an SVG QSvgRenderer takes; nothing is drawn", svg.display());
                }
                return Some(Arc::new(Template::Svg { svg: s, landscape }));
            }
            let png = png.as_ref()?;
            match decode_png(png) {
                Some(img) => Some(Arc::new(Template::Png { img: Arc::new(img), landscape })),
                None => {
                    log::warn!("failed to load template image: {}", png.display());
                    None
                }
            }
        })
        .clone()
}

/// QImage(path): the picture as tiny-skia's premultiplied RGBA.
fn decode_png(path: &std::path::Path) -> Option<tiny_skia::Pixmap> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    tiny_skia::Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h)?)
}

// ---------------------------------------------------------------------------------------------
// Drawing (sections 3 to 6)

type Rect = (f64, f64, f64, f64); // x, y, w, h

fn intersect(a: Rect, b: Rect) -> Rect {
    let (l, t) = (a.0.max(b.0), a.1.max(b.1));
    let (r, btm) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    if r > l && btm > t { (l, t, r - l, btm - t) } else { (0.0, 0.0, 0.0, 0.0) }
}

/// One thing the template draws, in scene coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum Prim {
    /// A stroke: width in scene units (0 is QPen's one device pixel). `dash` is the cosmetic
    /// calligraphy pen: width and pattern in device pixels.
    Stroke { segs: Vec<Seg>, color: u32, width: f64, aa: bool, dash: bool },
    /// An odd-even fill (QPainterPath's default fill rule).
    Fill { segs: Vec<Seg>, color: u32, aa: bool },
    /// A text run with its baseline start at (x, y), rotated `rot` degrees about it, in the
    /// app's font `file` at pixel size `size`.
    Text { text: String, size: f64, color: u32, x: f64, y: f64, rot: f64, file: &'static str },
    /// A picture, unscaled, through `m` (tiny-skia's from_row order: sx, ky, kx, sy, tx, ty)
    /// into scene coordinates; no smooth pixmap transform, so nearest sampling.
    Image { img: Arc<tiny_skia::Pixmap>, m: [f64; 6] },
    /// QSvgRenderer::render(painter, target) with the painter at `m` (from_row order) into
    /// scene coordinates.
    Svg { svg: Arc<crate::qsvg::Svg>, m: [f64; 6], target: (f64, f64, f64, f64) },
}

fn moved(segs: &[Seg], dx: f64, dy: f64) -> Vec<Seg> {
    segs.iter()
        .map(|s| match *s {
            Seg::M(x, y) => Seg::M(x + dx, y + dy),
            Seg::L(x, y) => Seg::L(x + dx, y + dy),
            Seg::C(a, b, c, d, e, f) => Seg::C(a + dx, b + dy, c + dx, d + dy, e + dx, f + dy),
            Seg::Z => Seg::Z,
        })
        .collect()
}

impl Template {
    /// What the template draws over `clip` (scene coordinates), on paper `paper`, in drawing
    /// order (FUN_140a0c740 with the desktop's LightTheme, mode 1).
    pub fn prims(&self, clip: Rect, paper: (f64, f64)) -> Vec<Prim> {
        let mut out = Vec::new();
        match self {
            Template::Custom(t) => {
                // Template (0, 0) is scene (-templateWidth / 2, 0); the clip moves the other way.
                let w = t.spec.w;
                items(&mut out, &t.items, (-w / 2.0, 0.0), (clip.0 + w / 2.0, clip.1, clip.2, clip.3));
            }
            Template::Hexagon(t) => hexagons(&mut out, *t, paper, clip),
            Template::Calligraphy(t) => calligraphy(&mut out, *t, paper, clip),
            Template::Png { img, landscape } => {
                // Drawn only when the clip's top is within the portrait paper: its height for
                // portrait, its width for landscape (FUN_140a0c740, FUN_1408a8eb0).
                let limit = if *landscape { paper.0 } else { paper.1 };
                if clip.1 <= limit {
                    let m = if *landscape {
                        // rotate(90), translate(0, -paperRect.width / 2), drawImage at (0, 0).
                        [0.0, 1.0, -1.0, 0.0, paper.1 / 2.0, 0.0]
                    } else {
                        // drawImage at (-(imageWidth / 2), 0), integer division.
                        [1.0, 0.0, 0.0, 1.0, -f64::from(img.width() as i32 / 2), 0.0]
                    };
                    out.push(Prim::Image { img: img.clone(), m });
                }
            }
            Template::Svg { svg, landscape } => {
                // FUN_140a0d990, kind 2 (non-continuous): once, when the clip's top is within
                // the portrait paper (its width for type 9). One viewBox unit is one scene unit:
                // the target is the integer viewBox() size.
                let limit = if *landscape { paper.0 } else { paper.1 };
                if let Some(svg) = svg
                    && clip.1 <= limit
                {
                    let (_, _, w, h) = svg.view_box();
                    let (m, target) = if *landscape {
                        // rotate(90), translate(0, -(vbH / 2)) (integer division), then
                        // QRect(0, 0, vbW, vbH).
                        ([0.0, 1.0, -1.0, 0.0, f64::from(h / 2), 0.0], (0.0, 0.0, f64::from(w), f64::from(h)))
                    } else {
                        // QRect((int)(vbW * -0.5), 0, vbW, vbH) (-0.5 at 0x140d6d2b8).
                        ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], (f64::from((f64::from(w) * -0.5) as i32), 0.0, f64::from(w), f64::from(h)))
                    };
                    // APPROX: an empty target makes mapSourceToTarget use the device (tile) rect;
                    // such an SVG (a viewBox under half a unit) is not drawn here.
                    if w > 0 && h > 0 {
                        out.push(Prim::Svg { svg: svg.clone(), m, target });
                    }
                }
            }
        }
        out
    }

    /// Draws onto `tile` (scene to tile transform `xf`) after the paper and before root text
    /// and ink. `paper` is the page's paper size, the spec's source.
    pub fn draw(&self, tile: &mut Canvas, xf: Xform, paper: (f64, f64)) {
        let (x0, y0) = ((0.0 - xf.dx) / xf.m11, (0.0 - xf.dy) / xf.m22);
        let (x1, y1) = ((tile.w as f64 - xf.dx) / xf.m11, (tile.h as f64 - xf.dy) / xf.m22);
        let prims = self.prims((x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()), paper);
        raster(tile, xf, &prims);
    }
}

/// The scene::templates item tree (sections 2.2 and 4): `o` is the template frame's origin in
/// scene coordinates, `clip` the clip in that frame.
fn items(out: &mut Vec<Prim>, list: &[Item], o: (f64, f64), clip: Rect) {
    for it in list {
        match it {
            Item::Group { b, rows, cols, children } => {
                let (w, h) = (b.2, b.3);
                let (i0, i1) = match *cols {
                    c @ (-1 | -4 | -5) => {
                        let mut i0 = ((clip.0 - b.0) / w).floor() as i64;
                        let mut i1 = ((clip.0 + clip.2 - (b.0 + w)) / w).ceil() as i64;
                        if c == -5 {
                            i0 = i0.max(0);
                        }
                        if c == -4 {
                            i1 = i1.min(0);
                        }
                        (i0, i1)
                    }
                    c => (0, (c - 1).max(0)),
                };
                let (j0, j1) = match *rows {
                    r @ (-1 | -2 | -3) => {
                        let mut j0 = ((clip.1 - b.1) / h).floor() as i64;
                        let mut j1 = ((clip.1 + clip.3 - (b.1 + h)) / h).ceil() as i64;
                        if r == -3 {
                            j0 = j0.max(0);
                        }
                        if r == -2 {
                            j1 = j1.min(0);
                        }
                        (j0, j1)
                    }
                    r => (0, (r - 1).max(0)),
                };
                if j1 < j0 {
                    continue;
                }
                for j in j0..=j1 {
                    for i in i0..=i1 {
                        let (dx, dy) = (b.0 + i as f64 * w, b.1 + j as f64 * h);
                        let c = intersect((0.0, 0.0, w, h), (clip.0 - dx, clip.1 - dy, clip.2, clip.3));
                        items(out, children, (o.0 + dx, o.1 + dy), c);
                    }
                }
            }
            Item::Path { segs, stroke, fill, width, aa } => {
                let segs = moved(segs, o.0, o.1);
                if *width == 0.0 && *stroke == 0xff000000 && *fill == 0 {
                    // Default-styled, LightTheme: QPen(Qt::lightGray, 0.5, SquareCap, BevelJoin).
                    out.push(Prim::Stroke { segs, color: LIGHT_GRAY, width: 0.5, aa: *aa, dash: false });
                    continue;
                }
                if *fill != 0 {
                    out.push(Prim::Fill { segs: segs.clone(), color: *fill, aa: *aa });
                }
                if *stroke != 0 {
                    out.push(Prim::Stroke { segs, color: *stroke, width: *width, aa: *aa, dash: false });
                }
            }
            Item::Text { text, size, color, x, y, bold, italic, rot } => {
                out.push(Prim::Text { text: text.clone(), size: f64::from(*size), color: *color, x: x + o.0, y: y + o.1, rot: *rot, file: font_file(*bold, *italic) });
            }
        }
    }
}

/// Section 6 parameters: w, h, x0, y0 (FUN_140a0c450).
fn params(t: u8) -> (f64, f64, f64, f64) {
    match t {
        1 => (112.1, 194.4, -102.1, -147.4),
        2 => (87.8, 151.8, -30.0, -138.0),
        3 => (43.9, 75.9, -8.0, -55.2),
        4 => (72.0, 195.0, -50.5, 65.0),
        5 => (45.0, 157.5, -35.0, 99.0),
        6 => (72.0, 195.0, -105.0, 61.0),
        _ => (45.0, 159.0, 0.0, 64.0),
    }
}

/// paperRect: the landscape note rect (-ph/2, 0, ph, pw).
fn paper_rect(paper: (f64, f64)) -> Rect {
    (-paper.1 / 2.0, 0.0, paper.1, paper.0)
}

fn line(a: (f64, f64), b: (f64, f64), dash: bool) -> Prim {
    Prim::Stroke { segs: vec![Seg::M(a.0, a.1), Seg::L(b.0, b.1)], color: LIGHT_GRAY, width: 0.5, aa: true, dash }
}

/// Row range of the coded types: (int) casts as in FUN_140a0d340 and FUN_140a0cd40.
fn rows_of(c: Rect, h: f64, y0: f64, p: Rect, w: f64, x0: f64) -> (i64, i64, i64) {
    let j0 = (((c.1 - y0) / h) as i64).max(0);
    let j1 = (f64::from((c.1 + c.3 - y0) as i32) / h + 1.0) as i64;
    let n = (f64::from((p.2 - x0) as i32) / w) as i64;
    (j0, j1, n)
}

/// FUN_140a0d340.
fn hexagons(out: &mut Vec<Prim>, t: u8, paper: (f64, f64), c: Rect) {
    let (w, h, x0, y0) = params(t);
    let p = paper_rect(paper);
    let (j0, j1, n) = rows_of(c, h, y0, p, w, x0);
    let (hw, h6, h2, h23) = (w / 2.0, h / 6.0, h / 2.0, (h + h) / 3.0);
    for j in j0..=j1 {
        let y = j as f64 * h + y0;
        for i in 0..=n {
            let x = i as f64 * w + p.0 + x0;
            if !(c.0 - w < x && x <= c.0 + c.2) {
                continue;
            }
            out.push(line((x, y), (x + hw, y + h6), false));
            out.push(line((x + hw, y + h6), (x + hw, y + h2), false));
            out.push(line((x + hw, y + h6), (x + w, y), false));
            out.push(line((x, y + h23), (x + hw, y + h2), false));
            out.push(line((x + hw, y + h2), (x + w, y + h23), false));
            out.push(line((x + w, y + h23), (x + w, y + h), false));
        }
    }
}

/// FUN_140a0cd40.
fn calligraphy(out: &mut Vec<Prim>, t: u8, paper: (f64, f64), c: Rect) {
    let (w, h, x0, y0) = params(t);
    let p = paper_rect(paper);
    let (inset, slant, g) = match t {
        4 | 6 => (5.0, 0.0, 48.0),
        5 => (0.0, 12.0, 40.2),
        _ => (12.0, 12.0, 40.6),
    };
    let medium = matches!(t, 5 | 7);
    let left = if medium { p.0 } else { c.0 };
    let right = p.0 + p.2;
    let (j0, j1, n) = rows_of(c, h, y0, p, w, x0);
    for j in j0..=j1 {
        let y = j as f64 * h + y0;
        out.push(line((left + inset, y), (right, y), true));
        out.push(line((left + inset, y + g), (right, y + g), true));
        out.push(line((left + inset, y + 3.0 * g), (right, y + 3.0 * g), true));
        out.push(line((c.0, y + 2.0 * g), (right, y + 2.0 * g), false));
        let mut k = 0.0;
        for i in 0..=n {
            let mut x = i as f64 * w + p.0 + x0;
            if medium {
                if i >= 2 && i % 2 == 0 {
                    k += 1.0;
                }
                x -= k;
            } else if !(c.0 - 30.0 <= x && x <= c.0 + c.2) {
                continue;
            }
            out.push(line((x, y + 3.0 * g), (x + w + slant, y), false));
        }
    }
}

/// The font file for a template text's weight and style.
pub fn font_file(bold: bool, italic: bool) -> &'static str {
    match (bold, italic) {
        (false, false) => "reMarkableSans-Regular.ttf",
        (true, false) => "reMarkableSans-Bold.ttf",
        (false, true) => "reMarkableSans-RegularItalic.ttf",
        (true, true) => "reMarkableSans-BoldItalic.ttf",
    }
}

fn paint(argb: u32, aa: bool) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, (argb >> 24) as u8);
    p.anti_alias = aa;
    p
}

fn skia_path(segs: &[Seg], map: &dyn Fn(f64, f64) -> (f32, f32)) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    for s in segs {
        match *s {
            Seg::M(x, y) => {
                let p = map(x, y);
                pb.move_to(p.0, p.1);
            }
            Seg::L(x, y) => {
                let p = map(x, y);
                pb.line_to(p.0, p.1);
            }
            Seg::C(a, b, c, d, e, f) => {
                let (p, q, r) = (map(a, b), map(c, d), map(e, f));
                pb.cubic_to(p.0, p.1, q.0, q.1, r.0, r.1);
            }
            Seg::Z => pb.close(),
        }
    }
    pb.finish()
}

/// A shaped text run's glyph outlines, origin at the baseline start, y down.
pub fn text_path(text: &str, px: f64, file: &str) -> Option<tiny_skia::Path> {
    let f = PaintFont::get(file)?;
    let mut pb = PathBuilder::new();
    for g in f.shape(text, px) {
        let mut last: Option<(f32, f32)> = None;
        for c in f.outline(g.id, px) {
            let p = |p: ab_glyph::Point| ((g.x + f64::from(p.x)) as f32, (g.y + f64::from(p.y)) as f32);
            let (a, end) = match c {
                ab_glyph::OutlineCurve::Line(a, b) => (p(a), p(b)),
                ab_glyph::OutlineCurve::Quad(a, _, c) => (p(a), p(c)),
                ab_glyph::OutlineCurve::Cubic(a, _, _, d) => (p(a), p(d)),
            };
            if last.is_none_or(|l| (l.0 - a.0).abs() > 1e-4 || (l.1 - a.1).abs() > 1e-4) {
                if last.is_some() {
                    pb.close();
                }
                pb.move_to(a.0, a.1);
            }
            match c {
                ab_glyph::OutlineCurve::Line(..) => pb.line_to(end.0, end.1),
                ab_glyph::OutlineCurve::Quad(_, b, _) => pb.quad_to(p(b).0, p(b).1, end.0, end.1),
                ab_glyph::OutlineCurve::Cubic(_, b, c, _) => pb.cubic_to(p(b).0, p(b).1, p(c).0, p(c).1, end.0, end.1),
            }
            last = Some(end);
        }
        if last.is_some() {
            pb.close();
        }
    }
    pb.finish()
}

/// Rasterizes `prims` onto `tile` through `xf` (QPainter on the tile image).
pub fn raster(tile: &mut Canvas, xf: Xform, prims: &[Prim]) {
    if prims.is_empty() {
        return;
    }
    let mut bytes: Vec<u8> = tile.px.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]).collect();
    {
        let Some(mut pm) = tiny_skia::PixmapMut::from_bytes(&mut bytes, tile.w as u32, tile.h as u32) else { return };
        let tr = Transform::from_row(xf.m11 as f32, 0.0, 0.0, xf.m22 as f32, xf.dx as f32, xf.dy as f32);
        let scene = |x: f64, y: f64| (x as f32, y as f32);
        let device = |x: f64, y: f64| {
            let (u, v) = xf.map(x, y);
            (u as f32, v as f32)
        };
        for p in prims {
            match p {
                Prim::Stroke { segs, color, width, aa, dash } => {
                    let st = Stroke { width: *width as f32, line_cap: LineCap::Square, line_join: LineJoin::Bevel, ..Default::default() };
                    if *dash {
                        // Cosmetic: the [13, 17] pattern and the width are device pixels, so the
                        // line is mapped first and stroked untransformed.
                        let st = Stroke { dash: StrokeDash::new(vec![13.0, 17.0], 0.0), ..st };
                        if let Some(path) = skia_path(segs, &device) {
                            pm.stroke_path(&path, &paint(*color, *aa), &st, Transform::identity(), None);
                        }
                    } else if let Some(path) = skia_path(segs, &scene) {
                        pm.stroke_path(&path, &paint(*color, *aa), &st, tr, None);
                    }
                }
                Prim::Fill { segs, color, aa } => {
                    if let Some(path) = skia_path(segs, &scene) {
                        pm.fill_path(&path, &paint(*color, *aa), FillRule::EvenOdd, tr, None);
                    }
                }
                Prim::Text { text, size, color, x, y, rot, file } => {
                    if let Some(path) = text_path(text, *size, file) {
                        let t = tr.pre_translate(*x as f32, *y as f32).pre_concat(Transform::from_rotate(*rot as f32));
                        pm.fill_path(&path, &paint(*color, true), FillRule::Winding, t, None);
                    }
                }
                Prim::Image { img, m } => {
                    let t = tr.pre_concat(Transform::from_row(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32));
                    let p = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Nearest, ..Default::default() };
                    pm.draw_pixmap(0, 0, img.as_ref().as_ref(), &p, t, None);
                }
                Prim::Svg { svg, m, target } => {
                    let t = tr.pre_concat(Transform::from_row(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32));
                    svg.render(&mut pm, t, Some(*target));
                }
            }
        }
    }
    for (o, c) in tile.px.iter_mut().zip(bytes.chunks_exact(4)) {
        *o = 0xff000000 | u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx() -> Ctx<'static> {
        let mut c = Ctx { spec: Spec::new((1404.0, 1872.0), false), consts: HashMap::new(), stack: vec![(10.0, 20.0, 30.0, 40.0)], text_width: None, _p: Default::default() };
        c.consts.insert("a".into(), 2.0);
        c
    }

    #[test]
    fn expressions_follow_the_traced_grammar() {
        let c = cx();
        let ok = |s: &str| c.eval(s).unwrap();
        assert_eq!(ok("1 + 2 * 3"), 7.0);
        assert_eq!(ok("(1 + 2) * 3"), 9.0);
        assert_eq!(ok("-a * -3"), 6.0);
        assert_eq!(ok("10 - 4 - 3"), 3.0, "left associative");
        assert_eq!(ok(".5 + 1."), 1.5);
        assert_eq!(ok("templateWidth > 1000 ? 1 : 2"), 1.0);
        assert_eq!(ok("a == 2 && 1 < 0 || a != 3 ? parentWidth : parentX"), 30.0);
        assert_eq!(ok("paperOriginX"), -234.0);
        assert_eq!(ok("pixelRatio * 227"), 226.0);
        for bad in ["a > 1", "1 >= 0 ? 1 : 2", "1.2.3", "1 / 0", "nope", "_a", "1 +", "(1", "a > 1 ? 1 > 0 ? 2 : 3 : 4", "!a"] {
            assert!(c.eval(bad).is_err(), "{bad}");
        }
        assert_eq!(c.repeat(Some(&Value::from("down")), true), -3);
        assert_eq!(c.repeat(Some(&Value::from("down")), false), 0, "down is only a rows keyword");
        assert_eq!(c.repeat(Some(&Value::from("a * 2.7")), false), 5);
        assert_eq!(c.repeat(Some(&Value::from(-1)), false), -1);
    }

    #[test]
    fn colours_reject_alpha_from_0x80() {
        let c = |s: &str| color(Some(&Value::from(s)), 0);
        assert_eq!(c("#102030"), Ok(0xff102030));
        assert_eq!(c("#7f102030"), Ok(0x7f102030));
        assert_eq!(c("#00000000"), Ok(0));
        assert!(c("#80c0c0c0").is_err() && c("#ff000000").is_err() && c("102030").is_err() && c("#12345").is_err());
        assert_eq!(color(Some(&Value::Null), 0xff000000), Ok(0));
    }

    #[test]
    fn a_template_fails_whole() {
        let spec = Spec::new((1404.0, 1872.0), false);
        let t = |items: &str| parse(format!(r#"{{"formatVersion":1,"items":{items}}}"#).as_bytes(), spec);
        assert!(t(r#"[{"type":"path","data":["M",0,0,"L",1,1]}]"#).is_ok());
        assert!(t(r#"[{"type":"path","data":["M",0,0,"L",1,1,2,2]}]"#).is_err(), "no implicit repeats");
        assert!(t(r#"[{"type":"path","data":["M",0,0],"strokeColor":null}]"#).is_err(), "fully invisible");
        assert!(t(r#"[{"type":"group","boundingBox":{"x":0,"y":0,"width":1,"height":1},"children":[{"type":"path","visible":false,"data":["M",0,0]}]}]"#).is_err(), "all children invisible");
        assert!(t(r#"[{"type":"path","data":["M","parentWidth",0]}]"#).is_err(), "no parent at root");
        assert!(t(r#"[{"type":"path","visible":"1 - 1","data":["M",0,0]}]"#).unwrap().items.is_empty());
        assert!(parse(br#"{"formatVersion":2,"items":[]}"#, spec).is_err());
    }

    /// Every built-in template parses (needs the extracted resources; skipped without them).
    #[test]
    fn the_built_in_templates_parse() {
        let Some(dir) = templates_dir().filter(|d| d.is_dir()) else {
            eprintln!("skipped: no app resources");
            return;
        };
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "template") {
                for land in [false, true] {
                    parse(&std::fs::read(&p).unwrap(), Spec::new((1404.0, 1872.0), land)).unwrap_or_else(|err| panic!("{}: {err}", p.display()));
                }
                n += 1;
            }
        }
        assert_eq!(n, 65);
        assert!(for_page("P Lines small", (1404.0, 1872.0)).is_some());
        assert!(matches!(*for_page("P Hexagon small", (1404.0, 1872.0)).unwrap(), Template::Hexagon(3)));
        assert!(for_page("Blank", (1404.0, 1872.0)).is_none() && for_page("", (1404.0, 1872.0)).is_none());
    }

    /// P Lines small on the default paper: grey lines every 52 units from y = 0, across the
    /// landscape note width (templates.md section 3's worked example).
    #[test]
    fn lines_small_tiles_down_the_page() {
        let spec = Spec::new((1404.0, 1872.0), false);
        let t = parse(br#"{"formatVersion":1,"items":[{"type":"group","boundingBox":{"x":"templateWidth / 2 - templateHeight / 2","y":0,"width":"templateHeight","height":52},"repeat":{"rows":"down"},"children":[{"type":"path","data":["M",0,0,"L","parentWidth",0]}]}]}"#, spec).unwrap();
        let t = Template::Custom(t);
        // A tile of scene (-1000 .. 1000) x (0 .. 200) at scale 0.5.
        let mut c = Canvas::new(1000, 100, 0xffffffff);
        t.draw(&mut c, Xform { m11: 0.5, m22: 0.5, dx: 500.0, dy: 0.0 }, (1404.0, 1872.0));
        let px = |x: usize, y: usize| c.px[y * 1000 + x];
        assert_ne!(px(500, 26), 0xffffffff, "line at y = 52");
        assert_eq!(px(500, 13), 0xffffffff);
        assert_ne!(px(40, 26), 0xffffffff, "inside the landscape width (scene x -920)");
        assert_eq!(px(20, 26), 0xffffffff, "outside it (scene x -960)");
        assert!((px(500, 26) & 0xff) > 0xc0, "light grey, thinner than a pixel");
    }

    /// Kinds 3 and 11 (section 5): the PNG once, at (-(w / 2), 0) for portrait, rotated a
    /// quarter turn about x = ph / 2 for landscape, only on tiles whose top is on the paper.
    #[test]
    fn png_templates_draw_once_where_the_app_puts_them() {
        let mut pm = tiny_skia::Pixmap::new(5, 3).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let img = Arc::new(pm);
        let paper = (1404.0, 1872.0);
        let p = Template::Png { img: img.clone(), landscape: false };
        assert_eq!(p.prims((-10.0, 0.0, 20.0, 20.0), paper), vec![Prim::Image { img: img.clone(), m: [1.0, 0.0, 0.0, 1.0, -2.0, 0.0] }]);
        assert!(p.prims((0.0, 1873.0, 20.0, 20.0), paper).is_empty(), "below the paper");
        let l = Template::Png { img: img.clone(), landscape: true };
        assert_eq!(l.prims((0.0, 1404.0, 20.0, 20.0), paper).len(), 1);
        assert!(l.prims((0.0, 1405.0, 20.0, 20.0), paper).is_empty());
        // Rasterised: portrait covers scene x -2..3, y 0..3; landscape (v, u) -> (936 - v, u).
        let mut tile = Canvas::new(8, 8, 0xffffffff);
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 4.0, dy: 0.0 };
        p.draw(&mut tile, xf, paper);
        let at = |t: &Canvas, x: usize, y: usize| t.px[y * t.w + x];
        assert_eq!((at(&tile, 2, 0), at(&tile, 6, 2), at(&tile, 7, 0), at(&tile, 2, 3)), (0xffff0000, 0xffff0000, 0xffffffff, 0xffffffff));
        let mut tile = Canvas::new(8, 8, 0xffffffff);
        l.draw(&mut tile, Xform { m11: 1.0, m22: 1.0, dx: -930.0, dy: 0.0 }, paper);
        // Scene x 933..936 (tile 3..6), y 0..5.
        assert_eq!((at(&tile, 3, 0), at(&tile, 5, 4), at(&tile, 2, 0), at(&tile, 6, 0), at(&tile, 3, 5)), (0xffff0000, 0xffff0000, 0xffffffff, 0xffffffff, 0xffffffff));
    }
    /// Kind 2 (FUN_140a0d990): the SVG once onto QRect((int)(vbW * -0.5), 0, vbW, vbH) for
    /// portrait, rotated a quarter turn and moved up vbH / 2 for landscape, only on tiles whose
    /// top is on the paper; an SVG QSvgRenderer refuses draws nothing.
    #[test]
    fn svg_templates_draw_once_where_the_app_puts_them() {
        let svg = Arc::new(crate::qsvg::load(br##"<svg viewBox="0 0 2.5 1.5" width="500" height="300"><rect width="2.5" height="1.5" fill="#f00"/></svg>"##).unwrap());
        assert_eq!(svg.view_box(), (0, 0, 3, 2), "QRectF(0, 0, 2.5, 1.5).toRect()");
        let paper = (1404.0, 1872.0);
        let p = Template::Svg { svg: Some(svg.clone()), landscape: false };
        assert_eq!(p.prims((-10.0, 0.0, 20.0, 20.0), paper), vec![Prim::Svg { svg: svg.clone(), m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], target: (-1.0, 0.0, 3.0, 2.0) }]);
        assert!(p.prims((0.0, 1873.0, 20.0, 20.0), paper).is_empty(), "below the paper");
        let l = Template::Svg { svg: Some(svg.clone()), landscape: true };
        assert_eq!(l.prims((0.0, 1404.0, 20.0, 20.0), paper), vec![Prim::Svg { svg: svg.clone(), m: [0.0, 1.0, -1.0, 0.0, 1.0, 0.0], target: (0.0, 0.0, 3.0, 2.0) }]);
        assert!(Template::Svg { svg: None, landscape: false }.prims((0.0, 0.0, 20.0, 20.0), paper).is_empty());
        // Rasterised: portrait fills scene x -1..2, y 0..2 (the viewBox stretched onto it).
        let mut tile = Canvas::new(8, 8, 0xffffffff);
        p.draw(&mut tile, Xform { m11: 1.0, m22: 1.0, dx: 4.0, dy: 0.0 }, paper);
        let at = |t: &Canvas, x: usize, y: usize| t.px[y * t.w + x];
        assert_eq!((at(&tile, 3, 0), at(&tile, 5, 1), at(&tile, 2, 0), at(&tile, 6, 0), at(&tile, 3, 2)), (0xffff0000, 0xffff0000, 0xffffffff, 0xffffffff, 0xffffffff));
        // Landscape: (x, y) -> (1 - y, x), so scene x -1..1, y 0..3.
        let mut tile = Canvas::new(8, 8, 0xffffffff);
        l.draw(&mut tile, Xform { m11: 1.0, m22: 1.0, dx: 4.0, dy: 0.0 }, paper);
        assert_eq!((at(&tile, 3, 0), at(&tile, 4, 2), at(&tile, 2, 0), at(&tile, 5, 0), at(&tile, 3, 3)), (0xffff0000, 0xffff0000, 0xffffffff, 0xffffffff, 0xffffffff));
    }
}