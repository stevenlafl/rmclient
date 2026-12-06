// SPDX-License-Identifier: LGPL-3.0-only
//! The app's fonts register under the names and metrics the oracle reports (appFontFamily and
//! appFontMetrics in its layout dump). Skips without the extracted qrc, whose fonts are
//! reMarkable's and never committed.
use qtext::font::Mode;
use qtext::fontdb::{FontDb, Platform};

fn qrc() -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted");
    let mut v: Vec<_> = std::fs::read_dir(root).ok()?.filter_map(|e| Some(e.ok()?.path().join("qrc"))).filter(|p| p.is_dir()).collect();
    v.sort();
    v.pop()
}

#[test]
fn app_font_metrics() {
    let Some(qrc) = qrc() else { return };
    for mode in [Mode::A, Mode::B] {
        let mut db = FontDb::app_fonts(&qrc, mode, Platform::Wine).unwrap();
        let e = db.engine_for(&FontDb::app_font()).unwrap();
        let e = db.engine(e);
        let (a, d) = (e.ascent().round().to_int(), e.descent().round().to_int());
        assert_eq!((a + d, a, d), (19, 15, 4), "{mode:?}");
    }
}
