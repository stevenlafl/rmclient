// The font engine the app gets on Windows: QWindowsFontEngineDirectWrite
// (qtbase/src/gui/text/windows/qwindowsfontenginedirectwrite.cpp) under QFontEngine's height
// metrics and bearings (qtbase/src/gui/text/qfontengine.cpp), Qt 6.10.3, reading the font's
// own tables the way DirectWrite reports them. SPDX-License-Identifier: LGPL-3.0-only
//
// Two modes (docs/epub-port.md section 2.2): B, any screen above 100% (DPR != 1, PreferNoHinting:
// design metrics in 26.6, the default); A, every screen at 100% (DPR 1, PreferFullHinting:
// GDI-compatible whole-pixel advances, rounded height metrics). Mode A's advances are Wine's
// DirectWrite: FreeType's hinted advance, which under the v40 interpreter's backward
// compatibility is the advance scaled and rounded in 26.6 (ft_hinted_advance). A font whose prep
// opts out with INSTCTRL selector 3 could move its advances by hinting; neither app font does.
// Real Windows is unconfirmed (section 4.5).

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
    /// DWRITE_FONT_METRICS.xHeight as Wine fills it: OS/2 sxHeight from version 2, else upem/2
    /// (proton-wine dlls/dwrite/opentype.c:2037-2076).
    pub x_height: i32,
    /// The family DWrite reports: WWS name (21) unless fsSelection says the typographic name is
    /// WWS-conformant, then typographic (16), then family (1) (opentype.c:2636-2692).
    pub family: String,
    /// OS/2 usWeightClass, and fsSelection italic or oblique.
    pub weight: i32,
    pub italic: bool,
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
        let sx = if os2.version() >= 2 { os2.sx_height().unwrap_or(0) as i32 } else { 0 };
        let fs = os2.fs_selection().bits();
        let mut weight = os2.us_weight_class() as i32;
        if weight <= 9 {
            weight *= 100;
        }
        Ok(Face {
            x_height: if sx == 0 { upem as i32 / 2 } else { sx },
            family: family_name(&f, fs & 0x100 == 0),
            weight,
            italic: fs & 0x1 != 0 || fs & 0x200 != 0,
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

/// One name-table string, Windows platform, preferring US English.
fn name_string(f: &FontRef, id: u16) -> Option<String> {
    let name = f.name().ok()?;
    let data = name.string_data();
    let recs: Vec<_> = name.name_record().iter().filter(|r| r.platform_id() == 3 && r.name_id().to_u16() == id).collect();
    let r = recs.iter().find(|r| r.language_id() == 0x409).or_else(|| recs.first())?;
    let s = r.string(data).ok()?;
    let s: String = s.chars().collect();
    if s.is_empty() { None } else { Some(s) }
}

fn family_name(f: &FontRef, try_wws: bool) -> String {
    let ids: &[u16] = if try_wws { &[21, 16, 1] } else { &[16, 1] };
    ids.iter().find_map(|&id| name_string(f, id)).unwrap_or_default()
}

/// FT_DivFix: (a << 16) / b, rounded, sign applied after (FreeType ftcalc.c).
fn ft_div_fix(a: i64, b: i64) -> i64 {
    let s = a.signum() * b.signum();
    let (a, b) = (a.abs(), b.abs());
    let q = if b > 0 { ((a << 16) + (b >> 1)) / b } else { 0x7FFF_FFFF };
    if s < 0 { -q } else { q }
}

/// FT_MulFix: (a * b) >> 16, rounded, sign applied after (FreeType ftcalc.c).
fn ft_mul_fix(a: i64, b: i64) -> i64 {
    let s = a.signum() * b.signum();
    let c = (a.abs() * b.abs() + 0x8000) >> 16;
    if s < 0 { -c } else { c }
}

/// FreeType's hinted advance in whole pixels for a TrueType glyph whose hints can't move it
/// horizontally (the v40 interpreter in backward compatibility mode, the default): the advance
/// scaled in 26.6 with x_scale = FT_DivFix(ppem * 64, upem) (tt_size_reset), then FT_PIX_ROUND.
/// The 26.6 step matters: 592 units at 38 ppem are 22.496 px but 1440/64 = 22.5 in 26.6, which
/// rounds to 23.
fn ft_hinted_advance(advance: i64, ppem: i64, upem: i64) -> i32 {
    let scaled = ft_mul_fix(advance, ft_div_fix(ppem * 64, upem));
    (((scaled + 32) & !63) >> 6) as i32
}

/// A QFontEngine for one face at one pixel size.
pub struct Engine {
    pub face: Arc<Face>,
    pub pixel_size: f64,
    pub mode: Mode,
    /// DWRITE_FONT_SIMULATIONS_BOLD, which Qt asks for when the weight is DemiBold or more and
    /// the face is lighter (qwindowsdirectwritefontdatabase.cpp:341-352).
    pub bold_simulation: bool,
    ascent: Fixed,
    descent: Fixed,
    leading: Fixed,
}

impl Engine {
    pub fn new(face: Arc<Face>, pixel_size: f64, mode: Mode) -> Engine {
        Engine::with_simulation(face, pixel_size, mode, false)
    }

    pub fn with_simulation(face: Arc<Face>, pixel_size: f64, mode: Mode, bold_simulation: bool) -> Engine {
        let mut e = Engine { face, pixel_size, mode, bold_simulation, ascent: Fixed::ZERO, descent: Fixed::ZERO, leading: Fixed::ZERO };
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
    /// QWindowsFontEngineDirectWrite::xHeight: DESIGN_TO_LOGICAL of the DWrite metric.
    pub fn x_height(&self) -> Fixed {
        self.design_to_logical(self.face.x_height as f64)
    }

    /// glyphIndex (GetGlyphIndicesW): 0 when the font has no glyph.
    pub fn glyph_index(&self, ucs4: u32) -> u32 {
        let f = self.face.font_ref();
        f.cmap().ok().and_then(|c| c.map_codepoint(ucs4)).map_or(0, |g| g.to_u32())
    }

    fn hmtx_advance(&self, glyph: u32) -> u16 {
        let f = self.face.font_ref();
        f.hmtx().ok().and_then(|h| h.advance(GlyphId::new(glyph))).unwrap_or(0)
    }

    /// The design advance DirectWrite reports. Bold simulation widens every glyph that has
    /// contours and an advance by (upem + 49) / 50 (Wine dlls/dwrite/freetype.c:229-233 and
    /// font.c:1280 fontface_get_horz_metric_adjustment; the oracle's widths agree).
    fn design_advance(&self, glyph: u32) -> u16 {
        let adv = self.hmtx_advance(glyph);
        if self.bold_simulation && adv != 0 && self.has_contours(glyph) {
            adv + (self.face.upem + 49) / 50
        } else {
            adv
        }
    }

    fn has_contours(&self, glyph: u32) -> bool {
        let f = self.face.font_ref();
        let (Ok(glyf), Ok(loca)) = (f.glyf(), f.loca(None)) else { return false };
        matches!(loca.get_glyf(GlyphId::new(glyph), &glyf), Ok(Some(_)))
    }

    /// recalcAdvances for one glyph, without DesignMetrics (the document never sets it).
    pub fn advance(&self, glyph: u32) -> Fixed {
        match self.mode {
            Mode::B => self.design_to_logical(self.design_advance(glyph) as f64),
            Mode::A => {
                // GetGdiCompatibleGlyphMetrics (Wine dlls/dwrite/font.c:1318-1322): the GDI pixel
                // advance back in design units, plus the bold adjustment, rounded with
                // round_metric in float. The pixel advance is FreeType's hinted advance
                // (dwrite/freetype.c get_glyph_advance, FT_Load_Glyph with default flags at an
                // integer ppem from FT_Set_Pixel_Sizes).
                let upem = self.face.upem;
                let size = self.pixel_size as f32;
                let gdi = ft_hinted_advance(self.hmtx_advance(glyph) as i64, self.pixel_size as i64, upem as i64);
                let contours = self.has_contours(glyph);
                let adj = if self.bold_simulation && contours { ((upem as u32 + 49) / 50) as f32 } else { 0.0 };
                let design = ((gdi * upem as i32) as f32 / size + adj + 0.5).floor() as i32;
                self.design_to_logical(design as f64)
            }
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
        // rightSideBearing is taken before the bold adjustment (freetype.c:221).
        let adv = self.hmtx_advance(glyph) as f64;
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

#[cfg(test)]
mod ft_tests {
    use super::ft_hinted_advance;

    #[test]
    fn hinted_advance_rounds_in_26_6() {
        // reMarkable Sans b, d, p, q, Y at 38 px: the oracle's natural widths are 23.
        assert_eq!(ft_hinted_advance(592, 38, 1000), 23);
        assert_eq!(ft_hinted_advance(546, 38, 1000), 21);
    }
}
