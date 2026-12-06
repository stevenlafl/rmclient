// Copyright (C) 2016-2021 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// QFont resolution for a char format (QTextFormatPrivate::recalcFont and resolveFont,
// qtextformat.cpp:288-400) and font matching over the application fonts the app registers, down
// to a font engine (QFontDatabasePrivate::findFont, QWindowsDirectWriteFontDatabase::fontEngine).
// SPDX-License-Identifier: LGPL-3.0-only
//
// Matching covers what the app's EPUB documents reach: application fonts, and Windows system
// fonts from a folder (add_system_dir); family by name, then italic, then nearest weight
// (qfontdatabase.cpp match_style/bestFoundry). A list with no registered family goes to Tahoma
// (findFont step 4), and each text item's engine is a QFontEngineMulti whose fallback slots
// (multi_for, fallbacks_for_family) give glyph fallback (docs/epub-port.md section 1.4).
//
// Not Qt: a FontDb given FreeFonts (with_free) falls back to free fonts where the ported
// resolution would fail, because Windows has a font the registered ones lack: a stand-in for the
// family list, or a free font for a character no registered font has. It records what it
// substituted in a FreeReport for the caller.
//
// Variable fonts (docs/epub-port.md section 7): Qt passes each application font file through
// IDWriteFontSetBuilder1 (qwindowsfontdatabasebase.cpp:836-866), which on Windows lists a variable
// font's named instances as separate faces (inferred; Microsoft's page does not say). Wine lists
// one face per file ("Found 1 variations in font file" in the oracle's Qt log), so under Wine
// weight 700 gets the 400 face with DWrite's bold simulation. Platform::Wine reproduces that;
// Platform::Windows registers the named instances.

use crate::document::Document;
use crate::font::{Engine, Face, Mode};
use crate::format::{prop, Format, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// The QFont properties layout depends on.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub families: Vec<String>,
    /// QFont pixel size; -1 when the size is in points.
    pub pixel_size: i32,
    pub point_size: f64,
    pub weight: i32,
    pub italic: bool,
    /// QFont::Capitalization (0 MixedCase).
    pub capitalization: i32,
    pub letter_spacing: Option<(i32, f64)>,
    pub word_spacing: f64,
}

impl FontSpec {
    /// The app's document font: EB Garamond, 38 px, weight 400 (FUN_14070de10).
    pub fn app_document_font() -> FontSpec {
        FontSpec {
            families: vec!["EB Garamond".into()],
            pixel_size: 38,
            point_size: -1.0,
            weight: 400,
            italic: false,
            capitalization: 0,
            letter_spacing: None,
            word_spacing: 0.0,
        }
    }

    /// QFontPrivate::smallCapsFontPrivate (qfont.cpp:286-300): the same font at 70%, a point
    /// size scaled as is, a pixel size rounded to the nearest whole pixel.
    pub fn small_caps(&self) -> FontSpec {
        let mut f = self.clone();
        if self.point_size > 0.0 {
            f.point_size = self.point_size * 0.7;
        } else {
            f.pixel_size = (self.pixel_size * 7 + 5) / 10;
        }
        f
    }

    /// The pixel size the engine is built at. QFontDatabasePrivate::load converts points at the
    /// logical 96 dpi, to two decimals, then rounds to a whole pixel (qfontdatabase.cpp:2838-2841).
    pub fn engine_pixel_size(&self) -> f64 {
        if self.pixel_size > 0 {
            self.pixel_size as f64
        } else {
            let px = ((self.point_size * 96.0 / 72.0) * 100.0 + 0.5).floor() / 100.0;
            crate::css::qstring::q_round(px) as f64
        }
    }
}

/// recalcFont then resolveFont(defaultFont): what format.font() gives the layout.
pub fn resolve_font(f: &Format, default: &FontSpec) -> FontSpec {
    let mut s = default.clone();
    // recalcFont walks the properties in insertion order with QVariant's conversions, so a
    // later point or pixel size wins over an earlier one.
    for (id, v) in &f.props {
        match *id {
            prop::FONT_FAMILIES => {
                s.families = match v {
                    Value::StrList(l) => l.clone(),
                    Value::Str(x) => vec![x.clone()],
                    _ => vec![],
                }
            }
            // QFont::setPointSizeF and setPixelSize ignore sizes of 0 or less.
            prop::FONT_POINT_SIZE if v.to_real() > 0.0 => {
                s.point_size = v.to_real();
                s.pixel_size = -1;
            }
            prop::FONT_PIXEL_SIZE if v.to_int() > 0 => {
                s.pixel_size = v.to_int();
                s.point_size = -1.0;
            }
            prop::FONT_WEIGHT if v.to_int() >= 0 => s.weight = v.to_int(),
            prop::FONT_ITALIC => s.italic = v.to_bool(),
            prop::FONT_CAPITALIZATION => s.capitalization = v.to_int(),
            prop::FONT_WORD_SPACING => s.word_spacing = v.to_real(),
            _ => {}
        }
    }
    if f.has(prop::FONT_LETTER_SPACING) || f.has(prop::FONT_LETTER_SPACING_TYPE) {
        let t = f.get(prop::FONT_LETTER_SPACING_TYPE).map_or(0, |v| v.to_int());
        s.letter_spacing = Some((t, f.get(prop::FONT_LETTER_SPACING).map_or(0.0, |v| v.to_real())));
    }
    if f.has(prop::FONT_SIZE_ADJUSTMENT) {
        const SCALE: [f64; 7] = [0.7, 0.8, 1.0, 1.2, 1.5, 2.0, 2.4];
        let i = (f.int(prop::FONT_SIZE_ADJUSTMENT) + 3 - 1).clamp(0, 6) as usize;
        if default.pixel_size > 0 && default.point_size <= 0.0 {
            s.pixel_size = (SCALE[i] * default.pixel_size as f64).round() as i32;
            s.point_size = -1.0;
        } else {
            s.point_size = SCALE[i] * default.point_size;
            s.pixel_size = -1;
        }
    }
    s
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Platform {
    /// One face per file, bold by simulation (what the Wine oracle runs).
    #[default]
    Wine,
    /// Named instances of variable fonts as faces (inferred Windows behaviour). Not built yet.
    Windows,
}

struct Registered {
    family: String,
    weight: i32,
    italic: bool,
    face: Arc<Face>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// No registered family matches; Qt would look in the system fonts.
    Family(Vec<String>),
    Platform,
}

/// QWindowsFontDatabaseBase::familyForStyleHint(AnyStyle) (qwindowsfontdatabasebase.cpp:942-963).
pub const FALLBACK_FAMILY: &str = "Tahoma";

/// UX-FIX(QFontDatabasePrivate::findFont step 4, QFontEngineMulti::stringToCMap): the app always
/// has the Windows fonts its lists end on (Tahoma, Times New Roman, Arial, Courier New, Segoe UI
/// Symbol); rmclient may run without them, since Microsoft's fonts cannot be bundled, so a FontDb
/// given free fonts lays the text out in them instead of refusing it (my decision, 2026-12-04). They
/// are the last resort only: they are kept apart from the registered faces, never join Qt's
/// fallback lists or match a family a book names, and are reached only where the ported
/// resolution would fail, so a book whose text the registered fonts cover lays out exactly as
/// without them. A family list that matches nothing registered, Tahoma included, goes to the
/// stand-in for the first family in it that has one (stand_in), else to the sans in Tahoma's
/// place; a character no registered font has comes from the glyph fonts, after every slot Qt
/// would try, and one they lack too keeps the matched font's glyph 0, as Qt draws a character
/// no font has. Every use is recorded in the FontDb's FreeReport. Which fonts they are is the
/// caller's choice (client/src/epub/fallback.rs).
#[derive(Default)]
pub struct FreeFonts {
    families: Vec<FreeFamily>,
    /// Windows family names with the free family that stands in for each.
    stand_ins: Vec<(String, usize)>,
    sans: Option<usize>,
    glyphs: Vec<usize>,
}

struct FreeFamily {
    /// The name reports and logs use.
    label: String,
    faces: Vec<Registered>,
}

impl FreeFonts {
    /// Adds family `label` from font files' bytes (every face of each, matched by style as a
    /// registered family is); a label added before keeps its faces. Returns its handle.
    pub fn add_family(&mut self, label: &str, files: &[&[u8]]) -> std::io::Result<usize> {
        if let Some(i) = self.families.iter().position(|f| f.label == label) {
            return Ok(i);
        }
        let mut faces = Vec::new();
        for data in files {
            faces.extend(faces_of(Arc::from(*data), label)?);
        }
        if faces.is_empty() {
            return Err(std::io::Error::other(format!("{label}: no font files")));
        }
        self.families.push(FreeFamily { label: label.into(), faces });
        Ok(self.families.len() - 1)
    }

    /// Family `f` stands in for the Windows family `windows` (compared case-insensitively).
    pub fn stand_in(&mut self, windows: &str, f: usize) {
        self.stand_ins.push((windows.into(), f));
    }

    /// Family `f` is laid out in Tahoma's place.
    pub fn set_sans(&mut self, f: usize) {
        self.sans = Some(f);
    }

    /// Family `f` is tried, after those added before it, for a character no registered font has.
    pub fn add_glyphs(&mut self, f: usize) {
        if !self.glyphs.contains(&f) {
            self.glyphs.push(f);
        }
    }

    /// The labels of the glyph fonts, in the order they are tried.
    pub fn glyph_fonts(&self) -> Vec<&str> {
        self.glyphs.iter().map(|&g| self.families[g].label.as_str()).collect()
    }

    /// The free family a family list goes to when nothing in it, nor Tahoma, is registered.
    fn for_families(&self, families: &[String]) -> Option<usize> {
        families
            .iter()
            .find_map(|f| self.stand_ins.iter().find(|(w, _)| w.eq_ignore_ascii_case(f)).map(|&(_, g)| g))
            .or(self.sans)
    }
}

/// What a FontDb took from its FreeFonts. Every FontDb given the same report adds to it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FreeReport {
    /// Family lists that matched nothing registered, with the label of the free font each was
    /// laid out in.
    pub families: Vec<(Vec<String>, String)>,
    /// Characters no registered font has, with the label of the free font that gave each.
    pub glyphs: BTreeMap<u32, String>,
    /// Characters no font has, free ones included, drawn as the matched font's glyph 0.
    pub missing: BTreeSet<u32>,
}

impl FreeReport {
    pub fn is_empty(&self) -> bool {
        self.families.is_empty() && self.glyphs.is_empty() && self.missing.is_empty()
    }
}

/// Every face of a font file or collection, named as DWrite names it; `name` is for errors.
fn faces_of(data: Arc<[u8]>, name: &str) -> std::io::Result<Vec<Registered>> {
    let bad = |e: read_fonts::ReadError| std::io::Error::other(format!("{name}: {e:?}"));
    let mut out = Vec::new();
    for i in 0..Face::count(&data).map_err(bad)? {
        let face = Face::from_index(data.clone(), i).map_err(bad)?;
        out.push(Registered { family: face.family.clone(), weight: face.weight, italic: face.italic, face: Arc::new(face) });
    }
    Ok(out)
}

pub struct FontDb {
    pub mode: Mode,
    pub platform: Platform,
    /// Whether the registered fonts are all the system fonts there are. Qt gives a character no
    /// font has the matched font's glyph 0 (notdef); that is only Windows' answer if Windows has
    /// no other font, so by default such a character refuses the layout instead.
    pub complete: bool,
    faces: Vec<Registered>,
    engines: Vec<Engine>,
    cache: HashMap<(usize, u64, bool), usize>,
    multis: Vec<Multi>,
    multi_cache: HashMap<(usize, Vec<String>, u32, i32, bool), usize>,
    free: Option<Arc<FreeFonts>>,
    free_report: Arc<Mutex<FreeReport>>,
    /// Engines of free fonts by (family, face, pixel size, bold simulation).
    free_cache: HashMap<(usize, usize, u64, bool), usize>,
}

/// A QFontEngineMulti: the matched engine, then one slot per fallback family, each loaded the
/// first time a character needs it (qfontengine.cpp:1838-1981).
struct Multi {
    engine0: usize,
    spec: FontSpec,
    /// The QFont::Style the fallback lists are built for (see fallbacks_for_family).
    style: Option<bool>,
    /// request.fallBackFamilies: the rest of the CSS family list, not filtered.
    request_fallbacks: Vec<String>,
    /// The slot families: request_fallbacks then the platform fallbacks for the matched family,
    /// then the free glyph fonts (FreeFonts), which Qt does not have.
    slots: Vec<String>,
    /// How many of `slots` are Qt's.
    qt_slots: usize,
    /// Per slot: not loaded yet, a Box engine (None) or an engine.
    engines: Vec<Option<Option<usize>>>,
}

/// QWindowsFontDatabaseBase::extraTryFontsForFamily's other_tryFonts, the list for a user
/// locale that is not Chinese, Japanese or Korean (qwindowsfontdatabasebase.cpp:968-976). The
/// other lists are not ported: the user's locale is assumed to be none of those.
const OTHER_TRY_FONTS: [&str; 6] = ["Arial", "MS UI Gothic", "Gulim", "SimSun", "PMingLiU", "Arial Unicode MS"];

/// scriptForWritingSystem (qfontdatabase.cpp:358-393), as QChar::Script values.
const SCRIPT_FOR_WRITING_SYSTEM: [u8; 34] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 32, 38, 38, 38, 26, 3, 2, 30, 31, 66];

/// qt_writing_system_for_script, with fallbacksForFamily's mapping of "none" to Any (0).
pub fn writing_system_for_script(script: u8) -> u32 {
    SCRIPT_FOR_WRITING_SYSTEM.iter().position(|&s| s == script).unwrap_or(0) as u32
}

/// QString::compare(Qt::CaseInsensitive): UTF-16 code units compared after case folding.
fn compare_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    let fold = |s: &str| -> Vec<u16> {
        s.encode_utf16().map(|u| char::from_u32(u as u32).and_then(|c| c.to_lowercase().next()).map_or(u, |c| c as u32 as u16)).collect()
    };
    fold(a).cmp(&fold(b))
}

impl FontDb {
    pub fn new(mode: Mode, platform: Platform) -> FontDb {
        FontDb {
            mode,
            platform,
            complete: false,
            faces: vec![],
            engines: vec![],
            cache: HashMap::new(),
            multis: vec![],
            multi_cache: HashMap::new(),
            free: None,
            free_report: Default::default(),
            free_cache: HashMap::new(),
        }
    }

    /// This database with free fonts to fall back on where Windows would have Tahoma or a font
    /// for a character (FreeFonts), recording what it takes from them in `report`. Set before
    /// the first layout: a QFontEngineMulti made earlier has no free slots.
    pub fn with_free(mut self, fonts: Arc<FreeFonts>, report: Arc<Mutex<FreeReport>>) -> FontDb {
        self.free = Some(fonts);
        self.free_report = report;
        self
    }

    /// What this database has taken from its free fonts so far.
    pub fn free_report(&self) -> FreeReport {
        self.free_report.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// QFontDatabase::addApplicationFont for one face: family, weight and style from the file's
    /// OS/2 and name tables as DWrite reports them.
    pub fn add(&mut self, family: &str, weight: i32, italic: bool, data: Vec<u8>) -> Result<(), read_fonts::ReadError> {
        self.faces.push(Registered { family: family.into(), weight, italic, face: Arc::new(Face::new(data)?) });
        Ok(())
    }

    /// QFontDatabase::addApplicationFontFromData for a file's first face; returns its family,
    /// applicationFontFamilies(id)[0] (epub-svg-toc.md 5.2). A collection's later faces are not
    /// registered.
    pub fn add_data(&mut self, data: Vec<u8>) -> Result<String, read_fonts::ReadError> {
        let face = Face::new(data)?;
        let family = face.family.clone();
        self.faces.push(Registered { family: family.clone(), weight: face.weight, italic: face.italic, face: Arc::new(face) });
        Ok(family)
    }

    /// The Windows system fonts: every OpenType file (.ttf, .ttc, .otf, .otc) in `dir` (Windows' Fonts folder, or
    /// scripts/windows-fonts.sh's), sorted by file name, each face named as DWrite names it.
    pub fn add_system_dir(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        let mut files: Vec<_> = std::fs::read_dir(dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| ["ttf", "ttc", "otf", "otc"].iter().any(|x| e.eq_ignore_ascii_case(x))))
            .collect();
        files.sort();
        for f in files {
            self.add_file(&f)?;
        }
        Ok(())
    }

    /// QFontDatabase::addApplicationFont for a file: every face in it (a collection has
    /// several), each with family, weight and style as DWrite reads them.
    pub fn add_file(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        self.faces.extend(faces_of(std::fs::read(path)?.into(), &path.display().to_string())?);
        Ok(())
    }

    /// Every font the app registers, in its order: the qrc's UI fonts with reMarkable Sans
    /// Medium last (the app font comes from its family), the icon font, then the EPUB fonts,
    /// EB Garamond Italic and Regular (main, _global.c:46489-46497; the oracle's appFonts).
    pub fn app_fonts(qrc: &std::path::Path, mode: Mode, platform: Platform) -> std::io::Result<FontDb> {
        let mut db = FontDb::new(mode, platform);
        for f in [
            "reMarkableSerifSmall-Regular.ttf",
            "reMarkableSerifSmall-RegularItalic.ttf",
            "reMarkableSerifSmall-Bold.ttf",
            "reMarkableSerifSmall-BoldItalic.ttf",
            "reMarkableSans-Light.ttf",
            "reMarkableSans-Regular.ttf",
            "reMarkableSans-Bold.ttf",
            "reMarkableSans-BoldItalic.ttf",
            "reMarkableSans-ExtraBold.ttf",
            "reMarkableSans-ExtraBoldItalic.ttf",
            "reMarkableSans-RegularItalic.ttf",
            "reMarkableSans-Medium.ttf",
            "icomoon_clients.ttf",
            "fonts/EBGaramond-Italic-VariableFont_wght.ttf",
            "fonts/EBGaramond-VariableFont_wght.ttf",
        ] {
            db.add_file(&qrc.join(f))?;
        }
        Ok(db)
    }

    /// QGuiApplication::font(): QFont(family of reMarkable Sans Medium, -1, -1, false), which
    /// keeps the platform default size, 12 pt (16 px at 96 dpi), and Normal weight.
    pub fn app_font() -> FontSpec {
        FontSpec {
            families: vec!["reMarkable Sans".into()],
            pixel_size: -1,
            point_size: 12.0,
            weight: 400,
            italic: false,
            capitalization: 0,
            letter_spacing: None,
            word_spacing: 0.0,
        }
    }

    /// The engine index for a font: the first family that matches, then the closest style.
    pub fn engine_for(&mut self, spec: &FontSpec) -> Result<usize, Unsupported> {
        if self.platform != Platform::Wine {
            return Err(Unsupported::Platform);
        }
        // QFontDatabasePrivate::load and findFont (qfontdatabase.cpp:2635-2905): the first family,
        // then the rest of the list as fallBackFamilies, then the DirectWrite fallbacks, whose
        // first installed entry is familyForStyleHint(AnyStyle), Tahoma: nothing in the HTML or
        // CSS import sets a style hint or fixed pitch (docs/epub-port.md 1.4). Tahoma is on every
        // Windows desktop, so the later fallbacks (extraTryFonts, every system family) are never
        // reached there; without it registered (no Windows fonts given) a free font stands in
        // (FreeFonts, a UX-FIX), and without free fonts this is an error.
        let family = spec
            .families
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(FALLBACK_FAMILY))
            .find(|f| self.faces.iter().any(|r| r.family.eq_ignore_ascii_case(f)))
            .map(str::to_string);
        match family {
            Some(family) => self.single_engine(&family, spec),
            None => {
                let free = self.free.clone().ok_or_else(|| Unsupported::Family(spec.families.clone()))?;
                let group = free.for_families(&spec.families).ok_or_else(|| Unsupported::Family(spec.families.clone()))?;
                let mut report = self.free_report.lock().unwrap_or_else(|e| e.into_inner());
                if !report.families.iter().any(|(l, _)| *l == spec.families) {
                    report.families.push((spec.families.clone(), free.families[group].label.clone()));
                }
                drop(report);
                Ok(self.free_engine(group, spec))
            }
        }
    }

    /// single_engine for free family `group`: the closest style, the same way.
    fn free_engine(&mut self, group: usize, spec: &FontSpec) -> usize {
        let free = self.free.clone().expect("free fonts");
        let faces = &free.families[group].faces;
        let best = faces
            .iter()
            .enumerate()
            .min_by_key(|(_, r)| ((r.italic != spec.italic) as i32, (r.weight - spec.weight).abs()))
            .map(|(i, _)| i)
            .expect("a free family has faces");
        let r = &faces[best];
        let bold_sim = spec.weight >= 600 && r.weight < 600;
        let px = spec.engine_pixel_size();
        let key = (group, best, px.to_bits(), bold_sim);
        if let Some(&e) = self.free_cache.get(&key) {
            return e;
        }
        self.engines.push(Engine::with_simulation(r.face.clone(), px, self.mode, bold_sim));
        self.free_cache.insert(key, self.engines.len() - 1);
        self.engines.len() - 1
    }

    fn has_family(&self, family: &str) -> bool {
        self.faces.iter().any(|r| r.family.eq_ignore_ascii_case(family))
    }

    /// findFont for a registered family: the closest style, at the spec's size, with DWrite's
    /// bold simulation when a weight of 600 or more gets a lighter face.
    fn single_engine(&mut self, family: &str, spec: &FontSpec) -> Result<usize, Unsupported> {
        let best = self
            .faces
            .iter()
            .enumerate()
            .filter(|(_, r)| r.family.eq_ignore_ascii_case(family))
            .min_by_key(|(_, r)| ((r.italic != spec.italic) as i32, (r.weight - spec.weight).abs()))
            .map(|(i, _)| i)
            .expect("family matched");
        let r = &self.faces[best];
        // DemiBold = 600 (qwindowsdirectwritefontdatabase.cpp:342-347).
        let bold_sim = spec.weight >= 600 && r.weight < 600;
        let px = spec.engine_pixel_size();
        let key = (best, px.to_bits(), bold_sim);
        if let Some(&e) = self.cache.get(&key) {
            return Ok(e);
        }
        self.engines.push(Engine::with_simulation(r.face.clone(), px, self.mode, bold_sim));
        self.cache.insert(key, self.engines.len() - 1);
        Ok(self.engines.len() - 1)
    }

    pub fn engine(&self, i: usize) -> &Engine {
        &self.engines[i]
    }

    /// The registered family names in QFontDatabasePrivate's order: sorted case-insensitively
    /// (QFontDatabasePrivate::family's binary insertion), each with its writing systems (the
    /// union over its faces) and whether it has an italic and an upright face.
    pub fn families(&self) -> Vec<(String, u64, bool, bool)> {
        let mut out: Vec<(String, u64, bool, bool)> = Vec::new();
        for r in &self.faces {
            match out.iter_mut().find(|f| f.0.eq_ignore_ascii_case(&r.family)) {
                Some(f) => {
                    f.1 |= r.face.writing_systems;
                    f.2 |= r.italic;
                    f.3 |= !r.italic;
                }
                None => out.push((r.family.clone(), r.face.writing_systems, r.italic, !r.italic)),
            }
        }
        out.sort_by(|a, b| compare_case_insensitive(&a.0, &b.0));
        out
    }

    /// The static fallbacksForFamily (qfontdatabase.cpp:679-714) over
    /// QWindowsDirectWriteFontDatabase::fallbacksForFamily (qwindowsdirectwritefontdatabase.cpp:
    /// 393-407) with style hint AnyStyle: familyForStyleHint (Tahoma), extraTryFontsForFamily,
    /// then QPlatformFontDatabase::fallbacksForFamily (every family with the script's writing
    /// system, those with a face in the requested style first), keeping registered names only.
    /// familiesForScript adds a family for emoji only, which the itemizer refuses.
    /// `style` is QFont::Style: Some(false) StyleNormal, Some(true) StyleItalic, None
    /// StyleOblique, which no registered face has, so no family comes first.
    pub fn fallbacks_for_family(&self, family: &str, style: Option<bool>, script: u8) -> Vec<String> {
        let families = self.families();
        let mut list: Vec<String> = vec![FALLBACK_FAMILY.into()];
        let family_ws = families.iter().find(|f| f.0.eq_ignore_ascii_case(family)).map_or(0, |f| f.1);
        if family_ws & (1 << crate::font::ws::SYMBOL) == 0 {
            list.extend(OTHER_TRY_FONTS.iter().filter(|f| self.has_family(f)).map(|f| f.to_string()));
        }
        list.push("Segoe UI Emoji".into());
        list.push("Segoe UI Symbol".into());
        let ws = writing_system_for_script(script);
        let mut preferred = Vec::new();
        let mut other = Vec::new();
        for (name, w, has_italic, has_upright) in &families {
            if ws != 0 && w & (1 << ws) == 0 {
                continue;
            }
            // One entry per style; a name in both lists changes nothing, as the first match wins.
            match style {
                Some(italic) => {
                    if (italic && *has_italic) || (!italic && *has_upright) {
                        preferred.push(name.clone());
                    }
                    if (italic && *has_upright) || (!italic && *has_italic) {
                        other.push(name.clone());
                    }
                }
                None => other.push(name.clone()),
            }
        }
        list.extend(preferred);
        list.extend(other);
        list.retain(|f| self.has_family(f));
        list
    }

    /// QFontDatabasePrivate::loadEngine's QFontEngineMulti for a text item: the engine
    /// engine_for matched, with the item's script (the fallback list depends on its writing
    /// system). Item::font holds the returned id.
    pub fn multi_for(&mut self, spec: &FontSpec, script: u8) -> Result<usize, Unsupported> {
        // QFontPrivate::engineForScript loads Latin (and Unknown and Inherited) as Common, so
        // Latin text falls back over every family, symbol fonts included (qfont.cpp:246-247).
        let script = if script <= 3 { 2 } else { script };
        let engine0 = self.engine_for(spec)?;
        let request_fallbacks: Vec<String> = spec.families.iter().skip(1).cloned().collect();
        let ws = writing_system_for_script(script);
        let key = (engine0, request_fallbacks.clone(), ws, spec.weight, spec.italic);
        if let Some(&m) = self.multi_cache.get(&key) {
            return Ok(m);
        }
        let matched = self.engines[engine0].face.family.clone();
        // The style the list is built for. With fallBackFamilies, loadEngine passes the matched
        // face's database style. Without, the list is queried later from the multi engine's
        // fontDef, whose style initFontInfo took from the DWrite face (qwindowsfontengine
        // directwrite.cpp:1863-1870): the face's own, or Oblique when an italic request got an
        // upright face, which fontEngine then creates with DWRITE_FONT_SIMULATIONS_OBLIQUE
        // (qwindowsdirectwritefontdatabase.cpp:341-352; Wine marks such a face Oblique,
        // dlls/dwrite/font.c:4413-4414).
        let face_italic = self.engines[engine0].face.italic;
        let style = if !request_fallbacks.is_empty() || face_italic || !spec.italic { Some(face_italic) } else { None };
        let mut slots = request_fallbacks.clone();
        slots.extend(self.fallbacks_for_family(&matched, style, script));
        let qt_slots = slots.len();
        if let Some(free) = &self.free {
            slots.extend(free.glyph_fonts().into_iter().map(String::from));
        }
        let engines = vec![None; slots.len()];
        self.multis.push(Multi { engine0, spec: spec.clone(), style, request_fallbacks, slots, qt_slots, engines });
        self.multi_cache.insert(key, self.multis.len() - 1);
        Ok(self.multis.len() - 1)
    }

    /// QFontEngineMulti::engine(0).
    pub fn multi_engine0(&self, m: usize) -> usize {
        self.multis[m].engine0
    }

    /// The engine behind slot `at` (1-based, as the glyph's high byte), None for a Box engine.
    pub fn multi_engine(&self, m: usize, at: usize) -> Option<usize> {
        if at == 0 {
            return Some(self.multis[m].engine0);
        }
        self.multis[m].engines[at - 1].expect("slot loaded before use")
    }

    pub fn multi_slots(&self, m: usize) -> usize {
        self.multis[m].slots.len()
    }

    /// The slots Qt's QFontEngineMulti has; the rest are free glyph fonts (FreeFonts).
    pub fn multi_qt_slots(&self, m: usize) -> usize {
        self.multis[m].qt_slots
    }

    /// Records that `c` came from free glyph slot `at` of multi `m`.
    pub fn note_free_glyph(&self, m: usize, at: usize, c: u32) {
        let label = self.multis[m].slots[at - 1].clone();
        self.free_report.lock().unwrap_or_else(|e| e.into_inner()).glyphs.insert(c, label);
    }

    /// Whether this database has free fonts (with_free).
    pub fn has_free(&self) -> bool {
        self.free.is_some()
    }

    /// Records that no font, free ones included, has `c`.
    pub fn note_missing_glyph(&self, c: u32) {
        self.free_report.lock().unwrap_or_else(|e| e.into_inner()).missing.insert(c);
    }

    /// QFontEngineMulti::ensureEngineAt and loadEngine: findFont for the slot's family with
    /// NoFontMerging and Script_Common. A family nobody registered goes through findFont's step
    /// 4: the request's fallBackFamilies, then fallbacksForFamily for that name, first
    /// registered one; none gives a Box engine, which glyph lookup skips.
    pub fn ensure_multi_engine(&mut self, m: usize, at: usize) -> Result<Option<usize>, Unsupported> {
        if at == 0 {
            return Ok(Some(self.multis[m].engine0));
        }
        if let Some(e) = self.multis[m].engines[at - 1] {
            return Ok(e);
        }
        let spec = self.multis[m].spec.clone();
        if at > self.multis[m].qt_slots {
            let group = self.free.as_ref().expect("free slots come from free fonts").glyphs[at - 1 - self.multis[m].qt_slots];
            let e = Some(self.free_engine(group, &spec));
            self.multis[m].engines[at - 1] = Some(e);
            return Ok(e);
        }
        let name = self.multis[m].slots[at - 1].clone();
        let family = if self.has_family(&name) {
            Some(name)
        } else {
            let mut list = self.multis[m].request_fallbacks.clone();
            list.extend(self.fallbacks_for_family(&name, self.multis[m].style, 2));
            list.into_iter().find(|f| self.has_family(f))
        };
        let e = match family {
            Some(f) => Some(self.single_engine(&f, &spec)?),
            None => None,
        };
        self.multis[m].engines[at - 1] = Some(e);
        Ok(e)
    }

    /// The document's block char format font, resolved.
    pub fn block_font(&mut self, doc: &Document, char_format: &Format) -> Result<usize, Unsupported> {
        let spec = resolve_font(char_format, &doc.default_font);
        self.engine_for(&spec)
    }
}
