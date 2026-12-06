// SPDX-License-Identifier: LGPL-3.0-only
//! The free-font fallback (fontdb::FreeFonts, a UX-FIX): reached only where the resolution ported
//! from Qt would fail, recorded in the FreeReport, and never changing text the registered fonts
//! cover. Uses rmclient's embedded fonts (client/fonts/fallback, committed), so it runs anywhere.
use qtext::font::Mode;
use qtext::fontdb::{FontDb, FontSpec, FreeFonts, FreeReport, Platform, Unsupported};
use qtext::itemize::{itemize, ItemizeOptions};
use qtext::shape::{self, shape_text};
use std::sync::{Arc, Mutex};

fn font(name: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts/fallback").join(name)).unwrap()
}

/// Liberation Mono registered under its own name (no U+2713, no Tahoma).
fn registered() -> FontDb {
    let mut db = FontDb::new(Mode::B, Platform::Wine);
    db.add_data(font("LiberationMono-Regular.ttf")).unwrap();
    db
}

/// DejaVu Sans in Tahoma's place and for glyphs, Liberation Serif for Times New Roman.
fn free() -> Arc<FreeFonts> {
    let mut f = FreeFonts::default();
    let serif = f.add_family("Liberation Serif", &[&font("LiberationSerif-Regular.ttf"), &font("LiberationSerif-Bold.ttf")]).unwrap();
    let dejavu = f.add_family("DejaVu Sans", &[&font("DejaVuSans.ttf"), &font("DejaVuSans-Bold.ttf")]).unwrap();
    f.stand_in("Times New Roman", serif);
    f.set_sans(dejavu);
    f.add_glyphs(dejavu);
    Arc::new(f)
}

fn with_free(db: FontDb) -> (FontDb, Arc<Mutex<FreeReport>>) {
    let report: Arc<Mutex<FreeReport>> = Default::default();
    (db.with_free(free(), report.clone()), report)
}

fn spec(families: &[&str]) -> FontSpec {
    FontSpec { families: families.iter().map(|f| f.to_string()).collect(), ..FontSpec::app_document_font() }
}

/// Every item of `text` shaped in `families`: per item its glyph ids (slot in the high byte).
fn shape(db: &mut FontDb, families: &[&str], text: &str) -> Result<Vec<qtext::line::Item>, shape::Unsupported> {
    let s: Vec<u16> = text.encode_utf16().collect();
    let items = itemize(&s, &[], ItemizeOptions { object_handlers: true, ..Default::default() }).expect("itemize");
    let mut out = Vec::new();
    for (k, si) in items.iter().enumerate() {
        let end = items.get(k + 1).map_or(s.len(), |n| n.position);
        let m = db.multi_for(&spec(families), si.script).map_err(shape::Unsupported::Font)?;
        out.push(shape_text(&s, si, end - si.position, db, m, m, Default::default())?);
    }
    Ok(out)
}

fn mono() -> String {
    registered().families()[0].0.clone()
}

/// (a) A character no registered font has comes from the free glyph font, after Qt's slots.
#[test]
fn missing_glyph_from_free_font() {
    let fam = mono();
    let err = shape(&mut registered(), &[&fam], "a\u{2713}b").unwrap_err();
    assert!(matches!(err, shape::Unsupported::Fallback(1, _)), "{err:?}");
    let (mut db, report) = with_free(registered());
    let items = shape(&mut db, &[&fam], "a\u{2713}b").unwrap();
    let glyphs: Vec<u32> = items.iter().flat_map(|i| i.glyphs.clone()).collect();
    assert_eq!(glyphs.len(), 3);
    assert_eq!(glyphs[0] >> 24, 0);
    assert_eq!(glyphs[2] >> 24, 0);
    let slot = (glyphs[1] >> 24) as usize;
    assert!(slot > 0);
    let e = db.engine(db.multi_engine(0, slot).unwrap());
    assert_eq!(e.face.family, "DejaVu Sans");
    assert_eq!(glyphs[1] & 0xff_ffff, e.glyph_index(0x2713));
    let r = report.lock().unwrap().clone();
    assert_eq!(r.glyphs.into_iter().collect::<Vec<_>>(), [(0x2713, "DejaVu Sans".to_string())]);
    assert!(r.families.is_empty() && r.missing.is_empty());
}

/// (b) A family list with nothing registered and no Tahoma goes to the free sans, or to the
/// stand-in of a Windows family it names, and is reported.
#[test]
fn missing_tahoma_goes_to_free_font() {
    assert_eq!(registered().engine_for(&spec(&["Georgia", "serif"])), Err(Unsupported::Family(vec!["Georgia".into(), "serif".into()])));
    let (mut db, report) = with_free(registered());
    let e = db.engine_for(&spec(&["Georgia", "serif"])).unwrap();
    assert_eq!(db.engine(e).face.family, "DejaVu Sans");
    let e = db.engine_for(&spec(&["Georgia", "Times New Roman"])).unwrap();
    assert_eq!(db.engine(e).face.family, "Liberation Serif");
    // Bold picks the bold face, not a simulation.
    let e = db.engine_for(&FontSpec { weight: 700, ..spec(&["Times New Roman"]) }).unwrap();
    assert_eq!(db.engine(e).face.weight, 700);
    shape(&mut db, &["Georgia"], "text").unwrap();
    let r = report.lock().unwrap().clone();
    assert_eq!(
        r.families,
        [
            (vec!["Georgia".to_string(), "serif".to_string()], "DejaVu Sans".to_string()),
            (vec!["Georgia".to_string(), "Times New Roman".to_string()], "Liberation Serif".to_string()),
            (vec!["Times New Roman".to_string()], "Liberation Serif".to_string()),
            (vec!["Georgia".to_string()], "DejaVu Sans".to_string()),
        ]
    );
}

/// A character no font has, free ones included, keeps the matched font's glyph 0 and is
/// reported, instead of refusing the text.
#[test]
fn glyph_in_no_font_is_notdef() {
    let fam = mono();
    let (mut db, report) = with_free(registered());
    let items = shape(&mut db, &[&fam], "a\u{e000}").unwrap();
    let glyphs: Vec<u32> = items.iter().flat_map(|i| i.glyphs.clone()).collect();
    assert_eq!(glyphs[1], 0);
    assert_eq!(report.lock().unwrap().missing.iter().copied().collect::<Vec<_>>(), [0xe000]);
}

/// Text the registered fonts cover shapes identically with free fonts given, and reports nothing.
#[test]
fn covered_text_unchanged() {
    let fam = mono();
    let text = "Plain text, \u{5d0}\u{5d1} and digits 123.";
    let before = shape(&mut registered(), &[&fam], text).unwrap();
    let (mut db, report) = with_free(registered());
    assert_eq!(shape(&mut db, &[&fam], text).unwrap(), before);
    assert_eq!(*report.lock().unwrap(), FreeReport::default());
}
