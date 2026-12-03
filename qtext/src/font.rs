// The font engine the app gets on Windows: QWindowsFontEngineDirectWrite
// (qtbase/src/gui/text/windows/qwindowsfontenginedirectwrite.cpp) under QFontEngine's height
// metrics and bearings (qtbase/src/gui/text/qfontengine.cpp), Qt 6.10.3, reading the font's
// own tables the way DirectWrite reports them. SPDX-License-Identifier: LGPL-3.0-only
//
// Two modes (docs/epub-port.md section 2.2): B, any screen above 100% (DPR != 1, PreferNoHinting:
// design metrics in 26.6, the default); A, every screen at 100% (DPR 1, PreferFullHinting:
// GDI-compatible whole-pixel advances, rounded height metrics). Mode A's advances are
// APPROX: round(hmtx * px / upem), which is what Wine's DirectWrite gives; real Windows is
// unconfirmed (section 4.5).

use crate::fixed::Fixed;
use read_fonts::{FontRef, TableProvider, types::GlyphId};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// DPR 1: full hinting.
    A,
    /// DPR != 1: design metrics.
    #[default]
    B,
}

/// One font file's tables, parsed once.
pub struct Face {
    data: Arc<[u8]>,
    pub upem: u16,
    typo: (i16, i16, i16),
    win: (u16, u16),
    hhea: (i16, i16, i16),
    use_typo_metrics: bool,
    min_rsb: i16,
    x_avg_char_width: i16,
    /// The same file for harfrust (HB in Qt reads the face through the engine's table
    /// callbacks, which serve the file's own tables).
    pub hb: harfrust::Font,
}

impl Face {
    pub fn new(data: Vec<u8>) -> Result<Face, read_fonts::ReadError> {
        let data: Arc<[u8]> = data.into();
        let f = FontRef::new(&data)?;
        let os2 = f.os2()?;
        let hhea = f.hhea()?;
        let upem = f.head()?.units_per_em();
        Ok(Face {
            upem,
            typo: (os2.s_typo_ascender(), os2.s_typo_descender(), os2.s_typo_line_gap()),
            win: (os2.us_win_ascent(), os2.us_win_descent()),
            hhea: (hhea.ascender().to_i16(), hhea.descender().to_i16(), hhea.line_gap().to_i16()),
            use_typo_metrics: os2.fs_selection().bits() & 0x80 != 0,
            min_rsb: hhea.min_right_side_bearing().to_i16(),
            x_avg_char_width: os2.x_avg_char_width(),
            hb: harfrust::Font::new(harfrust::font::Blob::from(data.to_vec()), 0).ok_or(read_fonts::ReadError::MalformedData("harfrust"))?,
            data: data.clone(),
        })
    }

    pub fn font_ref(&self) -> FontRef<'_> {
        FontRef::new(&self.data).expect("parsed in new")
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// A QFontEngine for one face at one pixel size.
pub struct Engine {
    pub face: Arc<Face>,
    pub pixel_size: f64,
    pub mode: Mode,
    ascent: Fixed,
    descent: Fixed,
    leading: Fixed,
}

impl Engine {
    pub fn new(face: Arc<Face>, pixel_size: f64, mode: Mode) -> Engine {
        let mut e = Engine { face, pixel_size, mode, ascent: Fixed::ZERO, descent: Fixed::ZERO, leading: Fixed::ZERO };
        e.initialize_height_metrics();
        e
    }

    /// DESIGN_TO_LOGICAL.
    pub fn design_to_logical(&self, du: f64) -> Fixed {
        Fixed::from_real(du / self.face.upem as f64 * self.pixel_size)
    }

    /// QFontEngine::initializeHeightMetrics: hhea, then OS/2 overriding it, then rounding when
    /// the engine has no subpixel positions (mode A).
    fn initialize_height_metrics(&mut self) {
        let upem = self.face.upem as f64;
        let px = self.pixel_size;
        // processHheaTable
        let (a, d, l) = self.face.hhea;
        if !(a == 0 && d == 0) {
            self.ascent = Fixed::from_real(a as f64 * px / upem);
            self.descent = -Fixed::from_real(d as f64 * px / upem);
            self.leading = Fixed::from_real(l as f64 * px / upem);
        }
        // processOS2Table (fontDef.styleStrategy has no PreferTypoLineMetrics here)
        let (ta, td, tg) = self.face.typo;
        if self.face.use_typo_metrics {
            if !(ta == 0 && td == 0) {
                self.ascent = Fixed::from_real(ta as f64 * px / upem);
                self.descent = -Fixed::from_real(td as f64 * px / upem);
                self.leading = Fixed::from_real(tg as f64 * px / upem);
            }
        } else {
            let (wa, wd) = self.face.win;
            if !(wa == 0 && wd == 0) {
                self.ascent = Fixed::from_real(wa as f64 * px / upem);
                self.descent = Fixed::from_real(wd as f64 * px / upem);
                self.leading = Fixed::ZERO;
            }
        }
        if !self.supports_sub_pixel_positions() {
            let actual = self.ascent + self.descent + self.leading;
            self.ascent = self.ascent.round();
            self.descent = self.descent.round();
            self.leading = actual.round() - self.ascent - self.descent;
        }
    }

    /// determineHinting != PreferFullHinting (the font sets no hinting preference).
    pub fn supports_sub_pixel_positions(&self) -> bool {
        self.mode == Mode::B
    }

    pub fn ascent(&self) -> Fixed {
        self.ascent
    }
    pub fn descent(&self) -> Fixed {
        self.descent
    }
    pub fn leading(&self) -> Fixed {
        self.leading
    }

    /// glyphIndex (GetGlyphIndicesW): 0 when the font has no glyph.
    pub fn glyph_index(&self, ucs4: u32) -> u32 {
        let f = self.face.font_ref();
        f.cmap().ok().and_then(|c| c.map_codepoint(ucs4)).map_or(0, |g| g.to_u32())
    }

    fn design_advance(&self, glyph: u32) -> u16 {
        let f = self.face.font_ref();
        f.hmtx().ok().and_then(|h| h.advance(GlyphId::new(glyph))).unwrap_or(0)
    }

    /// recalcAdvances for one glyph, without DesignMetrics (the document never sets it).
    pub fn advance(&self, glyph: u32) -> Fixed {
        let du = self.design_advance(glyph) as f64;
        match self.mode {
            Mode::B => self.design_to_logical(du),
            // GetGdiCompatibleGlyphMetrics: APPROX, see the file header.
            Mode::A => Fixed::from_int((du * self.pixel_size / self.face.upem as f64).round() as i32),
        }
    }

    /// The glyf bounding box's xMax, design units (None for an empty glyph).
    fn x_max(&self, glyph: u32) -> Option<i16> {
        let f = self.face.font_ref();
        let glyf = f.glyf().ok()?;
        let loca = f.loca(None).ok()?;
        loca.get_glyf(GlyphId::new(glyph), &glyf).ok()?.map(|g| g.x_max())
    }

    /// getGlyphBearings' right bearing: boundingBox(glyph) from GetDesignGlyphMetrics, so the
    /// right side bearing (advance - xMax) in design units, through DESIGN_TO_LOGICAL.
    pub fn right_bearing(&self, glyph: u32) -> f64 {
        let adv = self.design_advance(glyph) as f64;
        match self.x_max(glyph) {
            Some(x) => self.design_to_logical(adv - x as f64).to_real(),
            None => self.design_to_logical(adv).to_real(),
        }
    }

    /// minRightBearing: hhea minRightSideBearing in pixels (not truncated).
    pub fn min_right_bearing(&self) -> f64 {
        let upem = self.face.upem as i32;
        if (self.face.min_rsb as i32).abs() < 4 * upem {
            self.face.min_rsb as f64 * self.pixel_size / upem as f64
        } else {
            0.0
        }
    }

    /// averageCharWidth: OS/2 xAvgCharWidth (QFontEngine default reads it; APPROX until traced
    /// for DirectWrite).
    pub fn average_char_width(&self) -> Fixed {
        self.design_to_logical(self.face.x_avg_char_width as f64)
    }
}
