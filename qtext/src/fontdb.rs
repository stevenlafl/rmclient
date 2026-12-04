// QFont resolution for a char format (QTextFormatPrivate::recalcFont and resolveFont,
// qtextformat.cpp:288-400) and font matching over the application fonts the app registers, down
// to a font engine (QFontDatabasePrivate::findFont, QWindowsDirectWriteFontDatabase::fontEngine).
// SPDX-License-Identifier: LGPL-3.0-only
//
// Matching covers what the app's EPUB documents reach: application fonts only, family by name,
// then italic, then nearest weight (qfontdatabase.cpp match_style/bestFoundry). A family nobody
// registered would come from Windows' system fonts: Unsupported.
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
use std::collections::HashMap;
use std::sync::Arc;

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
    /// Qt would scale the font engine: letter or word spacing, capitalization.
    Spacing,
}

/// QWindowsFontDatabaseBase::familyForStyleHint(AnyStyle) (qwindowsfontdatabasebase.cpp:942-963).
pub const FALLBACK_FAMILY: &str = "Tahoma";

pub struct FontDb {
    pub mode: Mode,
    pub platform: Platform,
    faces: Vec<Registered>,
    engines: Vec<Engine>,
    cache: HashMap<(usize, u64, bool), usize>,
}

impl FontDb {
    pub fn new(mode: Mode, platform: Platform) -> FontDb {
        FontDb { mode, platform, faces: vec![], engines: vec![], cache: HashMap::new() }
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

    /// The Windows system fonts: every .ttf in `dir` (Windows' Fonts folder, or
    /// scripts/windows-fonts.sh's), sorted by file name, each face named as DWrite names it.
    pub fn add_system_dir(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        let mut files: Vec<_> = std::fs::read_dir(dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ttf")))
            .collect();
        files.sort();
        for f in files {
            self.add_file(&f)?;
        }
        Ok(())
    }

    /// QFontDatabase::addApplicationFont for a file: family, weight and style as DWrite reads them.
    pub fn add_file(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        let face = Face::new(std::fs::read(path)?).map_err(|e| std::io::Error::other(format!("{}: {e:?}", path.display())))?;
        self.faces.push(Registered { family: face.family.clone(), weight: face.weight, italic: face.italic, face: Arc::new(face) });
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
        if spec.capitalization != 0 || spec.letter_spacing.is_some() || spec.word_spacing != 0.0 {
            return Err(Unsupported::Spacing);
        }
        // QFontDatabasePrivate::load and findFont (qfontdatabase.cpp:2635-2905): the first family,
        // then the rest of the list as fallBackFamilies, then the DirectWrite fallbacks, whose
        // first installed entry is familyForStyleHint(AnyStyle), Tahoma: nothing in the HTML or
        // CSS import sets a style hint or fixed pitch (docs/epub-port.md 1.4). Tahoma is on every
        // Windows desktop, so the later fallbacks (extraTryFonts, every system family) are never
        // reached there; without it registered (no Windows fonts given) this is an error.
        let family = spec
            .families
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(FALLBACK_FAMILY))
            .find(|f| self.faces.iter().any(|r| r.family.eq_ignore_ascii_case(f)))
            .ok_or_else(|| Unsupported::Family(spec.families.clone()))?
            .to_string();
        let family = &family;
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

    /// The document's block char format font, resolved.
    pub fn block_font(&mut self, doc: &Document, char_format: &Format) -> Result<usize, Unsupported> {
        let spec = resolve_font(char_format, &doc.default_font);
        self.engine_for(&spec)
    }
}
