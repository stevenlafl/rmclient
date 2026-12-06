//! UX-FIX(QFontDatabasePrivate::findFont step 4, QFontEngineMulti::stringToCMap; docs/epub-port.md
//! section 1.4): app lays a book out with the fonts Windows ships, which it always has; we may
//! run without them, since Microsoft's fonts cannot be bundled, so we fall back on free fonts
//! compiled into rmclient instead of failing the import or the chapter, and warn that the pages
//! may differ (my decision, 2026-12-04). They are the last resort only: the app's fonts and the
//! Windows fonts folder (the Windows fonts setting) always win, and the free fonts are reached
//! only where the resolution ported from Qt would fail (qtext::fontdb::FreeFonts), so a book
//! that lays out with registered fonts lays out exactly as before.
//!
//! The fonts (client/fonts/fallback, scripts/fallback-fonts.sh):
//! - Liberation Serif, Sans and Mono 2.1.5 (SIL OFL 1.1) stand in for Times New Roman, Arial and
//!   Courier New, with which they are metric-compatible, when a family list names one of those
//!   (`pre` and `tt` name Courier New, the system fixed font). Qt on Windows maps no CSS
//!   generic name to them (familyForStyleHint is only reached with a style hint, which CSS
//!   never sets), so `serif`, `sans-serif` and `monospace` go where Qt sends them, Tahoma.
//!   All four styles each, so no style is synthesised.
//! - Liberation Sans also stands in for Tahoma, the end of every list Qt resolves, generic names
//!   included: the target is still Windows' page count, and of the free fonts its widths are
//!   the closest to Tahoma's (98.5% of Tahoma's advance on 20 KB of English text, where DejaVu
//!   Sans is 112.9% and Liberation Serif 89.9%; I chose it, 2026-12-04). Tahoma has no
//!   italic, so Qt on Windows slants its regular; here the italic is Liberation Sans Italic.
//! - DejaVu Sans 2.37 (Bitstream Vera licence) gives a character no registered font has, after
//!   Liberation Sans (U+2713, which Windows takes from Segoe UI Symbol): of the widely used free
//!   sans faces it covers the most of Unicode (5,918 characters, symbols and dingbats
//!   included). Regular and bold.

use qtext::fontdb::{FreeFonts, FreeReport};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};

macro_rules! font {
    ($f:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/fallback/", $f)).as_slice()
    };
}

/// Every embedded font file, for the SVG renderer's font database (crate::qsvg).
pub fn files() -> [&'static [u8]; 14] {
    [
        font!("LiberationSerif-Regular.ttf"),
        font!("LiberationSerif-Bold.ttf"),
        font!("LiberationSerif-Italic.ttf"),
        font!("LiberationSerif-BoldItalic.ttf"),
        font!("LiberationSans-Regular.ttf"),
        font!("LiberationSans-Bold.ttf"),
        font!("LiberationSans-Italic.ttf"),
        font!("LiberationSans-BoldItalic.ttf"),
        font!("LiberationMono-Regular.ttf"),
        font!("LiberationMono-Bold.ttf"),
        font!("LiberationMono-Italic.ttf"),
        font!("LiberationMono-BoldItalic.ttf"),
        font!("DejaVuSans.ttf"),
        font!("DejaVuSans-Bold.ttf"),
    ]
}

/// The free fonts, set up as the module comment says.
pub fn embedded() -> std::io::Result<FreeFonts> {
    let mut f = FreeFonts::default();
    let serif = f.add_family(
        "Liberation Serif",
        &[font!("LiberationSerif-Regular.ttf"), font!("LiberationSerif-Bold.ttf"), font!("LiberationSerif-Italic.ttf"), font!("LiberationSerif-BoldItalic.ttf")],
    )?;
    let sans = f.add_family(
        "Liberation Sans",
        &[font!("LiberationSans-Regular.ttf"), font!("LiberationSans-Bold.ttf"), font!("LiberationSans-Italic.ttf"), font!("LiberationSans-BoldItalic.ttf")],
    )?;
    let mono = f.add_family(
        "Liberation Mono",
        &[font!("LiberationMono-Regular.ttf"), font!("LiberationMono-Bold.ttf"), font!("LiberationMono-Italic.ttf"), font!("LiberationMono-BoldItalic.ttf")],
    )?;
    let dejavu = f.add_family("DejaVu Sans", &[font!("DejaVuSans.ttf"), font!("DejaVuSans-Bold.ttf")])?;
    f.stand_in("Times New Roman", serif);
    f.stand_in("Arial", sans);
    f.stand_in("Courier New", mono);
    f.set_sans(sans);
    f.add_glyphs(sans);
    f.add_glyphs(dejavu);
    Ok(f)
}

static FONTS: LazyLock<Arc<FreeFonts>> = LazyLock::new(|| Arc::new(embedded().expect("the embedded fallback fonts parse")));

/// The free fonts, parsed once per process.
pub fn fonts() -> Arc<FreeFonts> {
    FONTS.clone()
}

/// Per document id, what has been logged; a document in here has had its notice.
static SEEN: LazyLock<Mutex<HashMap<String, FreeReport>>> = LazyLock::new(Default::default);
/// Notices not shown yet.
static PENDING: LazyLock<Mutex<VecDeque<String>>> = LazyLock::new(Default::default);

/// The notice for a book that used the free fonts. `windows_fonts` is whether a Windows fonts
/// folder is in use; the pointer to the setting is left out where there is no such setting
/// (Windows, store::WINDOWS_FONTS_SETTING).
pub fn notice_text(name: &str, windows_fonts: bool) -> String {
    let mut t = format!("\"{name}\" uses fonts this computer doesn't have, so its pages may differ from the Windows app");
    if !windows_fonts && crate::store::WINDOWS_FONTS_SETTING {
        t.push_str(". Set Windows fonts in Settings to a copy of the Windows fonts for a closer match");
    }
    t
}

/// What `report` says document `id` (`name` for the user) took from the free fonts: anything
/// new is logged as a warning, and the first time in this session the document used any, its
/// notice is queued for the UI (take_notice). Import, the renderer's rebuild and each fragment
/// laid out for drawing all report, so a book shows one notice however it gets laid out.
pub fn report(id: &str, name: &str, report: &FreeReport, windows_fonts: bool) {
    if report.is_empty() {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let first = !seen.contains_key(id);
    let old = seen.entry(id.to_string()).or_default();
    for (families, font) in &report.families {
        if !old.families.iter().any(|(f, _)| f == families) {
            log::warn!("{name}: no installed font for {families:?}; laid out in {font} (embedded fallback)");
        }
    }
    for (c, font) in &report.glyphs {
        if !old.glyphs.contains_key(c) {
            log::warn!("{name}: U+{c:04X} is in no installed font; taken from {font} (embedded fallback)");
        }
    }
    for c in &report.missing {
        if !old.missing.contains(c) {
            log::warn!("{name}: U+{c:04X} is in no font, embedded ones included; drawn as the font's missing glyph");
        }
    }
    *old = report.clone();
    if first {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).push_back(notice_text(name, windows_fonts));
    }
}

/// The next fallback notice for the UI to show, oldest first.
pub fn take_notice() -> Option<String> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_parse() {
        let f = embedded().unwrap();
        assert_eq!(f.glyph_fonts(), ["Liberation Sans", "DejaVu Sans"]);
    }

    #[test]
    fn one_notice_per_document() {
        let mut r = FreeReport::default();
        report("fallback-test-doc", "Book", &r, true);
        r.glyphs.insert(0x2713, "DejaVu Sans".into());
        report("fallback-test-doc", "Book", &r, false);
        r.families.push((vec!["Georgia".into()], "DejaVu Sans".into()));
        report("fallback-test-doc", "Book", &r, false);
        let mine: Vec<String> = std::iter::from_fn(take_notice).filter(|n| n.starts_with("\"Book\"")).collect();
        assert_eq!(mine, [notice_text("Book", false)]);
        assert_eq!(mine[0].contains("Set Windows fonts in Settings"), !cfg!(windows), "no such setting on Windows");
        assert!(!notice_text("Book", true).contains("Settings"));
    }
}
