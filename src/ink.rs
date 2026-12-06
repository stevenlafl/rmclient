//! Ink rasteriser: the app's stroke renderer as traced in docs/traces/ink-rendering.md
//! (sections 2 to 5; section numbers below refer to that file). One `Canvas` is one RGB32 tile
//! in the app; strokes are drawn into it with the scene-to-pixel transform `Xform`.
//!
//! Exact where the trace is: palette, which tool takes which pipeline, widths, joins and caps,
//! the coverage ramps, the noise textures and the blends. Looks-only approximations are marked
//! APPROX with what the app does instead; `grep -n APPROX` lists them, and ink-rendering.md
//! carries each one where its section is.

use crate::lines::{Line, Point};

/// Pixels as QImage RGB32 / ARGB32 hold them: 0xAARRGGBB.
#[derive(Clone)]
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    /// The offset from a canvas pixel to the app's target-image pixel, which phases the
    /// pixel-indexed textures (legacy masks, the Markerv2/Paintbrushv2 permutation, the
    /// MaskedEraser parity). On screen the app draws into 1024-px tiles anchored at scene
    /// (0, 0), so a view pixel p is tile pixel p + N, N the snapped view origin (view_origin);
    /// export and thumbnails render one image from its own top left, (0, 0).
    pub grid: (i64, i64),
}

impl Canvas {
    pub fn new(w: usize, h: usize, fill: u32) -> Canvas {
        Canvas { w, h, px: vec![fill; w * h], grid: (0, 0) }
    }

    /// Bytes in R, G, B, A order (for PNG and egui).
    pub fn rgba(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.px.len() * 4);
        for &p in &self.px {
            v.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]);
        }
        v
    }
}

/// The viewport's origin in pixels at scale `s` (FUN_1408e64b0), for a view `w` x `h` device
/// pixels centred on scene point `focal`: setFocalPoint first puts the focal point on a whole
/// pixel (round(f s) / s), then N = round(s (f - w 0.5 / s)), rounding half away from zero and
/// saturating. The scene-to-view transform is then x s - Nx (FUN_1408e6730).
pub fn view_origin(w: usize, h: usize, focal: (f64, f64), s: f64) -> (i64, i64) {
    let r = |v: f64| v.round() as i32 as i64;
    let f = |c: f64, n: usize| {
        let c = r(c * s) as f64 / s;
        r(s * (c - n as f64 * 0.5 / s))
    };
    (f(focal.0, w), f(focal.1, h))
}

/// Scene to pixel: x' = m11 x + dx, y' = m22 y + dy. The app's view transform has no rotation
/// or shear (docs/traces/document-open.md section 1 reads only m11, m22, dx, dy).
#[derive(Clone, Copy, Debug)]
pub struct Xform {
    pub m11: f64,
    pub m22: f64,
    pub dx: f64,
    pub dy: f64,
}

impl Xform {
    pub fn map(&self, x: f64, y: f64) -> (f64, f64) {
        (self.m11 * x + self.dx, self.m22 * y + self.dy)
    }
    /// S = sqrt(|det|) (StrokeRenderer +0xa0, FUN_140b0cb00).
    pub fn s(&self) -> f64 {
        (self.m11 * self.m22).abs().sqrt()
    }
}

/// The desktop palette, table 0x140c87410 (section 5).
pub const PALETTE: [u32; 17] = [
    0xff000000, 0xff909090, 0xffffffff, 0xffffed75, 0xffacff85, 0xfff29eff, 0xff304ae0, 0xffc23132,
    0x40000000, 0xff000000, 0xff91da71, 0xff74d2e8, 0xffc07fd2, 0xfffae719, 0xffbeeafe, 0xffffc38c,
    0xffc7c7c6,
];

/// The line's colour (FUN_140a1d3e0 / FUN_1409d24f0), not yet premultiplied.
pub fn line_color(tool: u32, color: u32, argb: u32) -> u32 {
    if (tool == 5 || tool == 18) && color == 0 {
        PALETTE[3]
    } else if color > 16 {
        0xff000000
    } else if color == 9 {
        argb
    } else {
        PALETTE[color as usize]
    }
}

/// FUN_1409d63b0: premultiply when alpha < 0xff.
fn premul(c: u32) -> u32 {
    let a = c >> 24;
    if a == 0xff {
        return c;
    }
    let m = |ch: u32| ch * a / 255;
    (a << 24) | (m((c >> 16) & 0xff) << 16) | (m((c >> 8) & 0xff) << 8) | m(c & 0xff)
}

fn div255(x: u32) -> u32 {
    (((x + 0x101) >> 8) + x) >> 8
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (3.0 - 2.0 * t) * t * t
}

/// The permutation at 0x140e8e1d0 (section 9; the exe stores it twice).
const PERM: [u8; 256] = [
    23, 125, 161, 52, 103, 117, 70, 37, 247, 101, 203, 169, 124, 126, 44, 123, 152, 238, 145, 45, 171, 114, 253, 10,
    192, 136, 4, 157, 249, 30, 35, 72, 175, 63, 77, 90, 181, 16, 96, 111, 133, 104, 75, 162, 93, 56, 66, 240, 8, 50,
    84, 229, 49, 210, 173, 239, 141, 1, 87, 18, 2, 198, 143, 57, 225, 160, 58, 217, 168, 206, 245, 204, 199, 6, 73,
    60, 20, 230, 211, 233, 94, 200, 88, 9, 74, 155, 33, 15, 219, 130, 226, 202, 83, 236, 42, 172, 165, 218, 55, 222,
    46, 107, 98, 154, 109, 67, 196, 178, 127, 158, 13, 243, 65, 79, 166, 248, 25, 224, 115, 80, 68, 51, 184, 128,
    232, 208, 151, 122, 26, 212, 105, 43, 179, 213, 235, 148, 146, 89, 14, 195, 28, 78, 112, 76, 250, 47, 24, 251,
    140, 108, 186, 190, 228, 170, 183, 139, 39, 188, 244, 246, 132, 48, 119, 144, 180, 138, 134, 193, 82, 182, 120,
    121, 86, 220, 209, 3, 91, 241, 149, 85, 205, 150, 113, 216, 31, 100, 41, 164, 177, 214, 153, 231, 38, 71, 185,
    174, 97, 201, 29, 95, 7, 92, 54, 254, 191, 118, 34, 221, 131, 11, 163, 99, 234, 81, 227, 147, 156, 176, 17, 142,
    69, 12, 110, 62, 27, 255, 0, 194, 59, 116, 242, 252, 19, 21, 187, 53, 207, 129, 64, 135, 61, 40, 167, 237, 102,
    223, 106, 159, 197, 189, 215, 137, 36, 32, 22, 5,
];

fn perm(i: i64) -> u32 {
    PERM[(i & 255) as usize] as u32
}

/// Bilinear value noise (section 4.3), the `>> 16` value, 0..254.
fn noise(x: f32, y: f32) -> u32 {
    let ix = x.floor();
    let iy = y.floor();
    let fx = ((x - ix) * 255.0) as u32;
    let fy = ((y - iy) * 255.0) as u32;
    let (ix, iy) = (ix as i64, iy as i64);
    let row0 = perm(iy) as i64;
    let row1 = perm(iy + 1) as i64;
    let n00 = perm(row0 + ix);
    let n10 = perm(row0 + ix + 1);
    let n01 = perm(row1 + ix);
    let n11 = perm(row1 + ix + 1);
    ((n00 * (255 - fx) + n10 * fx) * (255 - fy) + (n01 * (255 - fx) + n11 * fx) * fy) >> 16
}

/// The antialiased fills' edge ramp, d = |v1|, r the half width in pixels: r3 = r - 0.75, then
/// 0 below r3, 1 above r, else (d - r3) / (r - r3), all in f32. SolidAa 0x140b15c00-0x140b15c31
/// (0.75 at 0x14102b6f0), the highlighters 0x140b14e60-0x140b14e90 (0.75 from fill field +0,
/// set only by the constructor, 0x140b0d373 / 0x140b0d3b2), FillBallpointAA
/// 0x140b12c18-0x140b12c49. For r of at least 0.375 and below 2^21, r - 0.75 is exact in f32,
/// so the divisor equals 0.75 bit for bit.
fn edge_t(d: f32, r: f32) -> f32 {
    let r3 = r - 0.75;
    if r3 > d {
        0.0
    } else if d > r {
        1.0
    } else {
        (d - r3) / (r - r3)
    }
}

/// How a tool's line is drawn on desktop (section 2, antialiased 32-bit branch).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pipe {
    SolidAa,
    /// Highlighter (5, square cap) and Highlighterv2 (18, butt cap).
    Highlighter { square: bool },
    Ballpoint,
    Pencil,
    Shader,
    MaskedEraser,
    Markerv2,
    Paintbrushv2,
    Eraser,
    /// Paintbrush (0) with a color other than 1: QPainter segments (FUN_140b2cdf0).
    PaintbrushQt,
    /// Legacy painters (section 4.8): Pencil (1), Ballpoint (2, 24), Marker (3), SharpPencil (7).
    Legacy(Legacy),
    /// AntsPipeline (8, 10, 11): FillAnts, white and black dashes (section 4.8).
    Ants,
    /// ClearPage (9) and 25 and above: "unhandled tool".
    None,
}

pub fn pipe(tool: u32, color: u32) -> Pipe {
    match tool {
        0 if color == 1 => Pipe::SolidAa,
        0 => Pipe::PaintbrushQt,
        4 | 17 | 19 | 20 | 21 => Pipe::SolidAa,
        5 => Pipe::Highlighter { square: true },
        18 => Pipe::Highlighter { square: false },
        6 => Pipe::Eraser,
        8 | 10 | 11 => Pipe::Ants,
        12 => Pipe::Paintbrushv2,
        13 | 14 => Pipe::Pencil,
        15 => Pipe::Ballpoint,
        16 => Pipe::Markerv2,
        22 => Pipe::MaskedEraser,
        23 => Pipe::Shader,
        1 => Pipe::Legacy(Legacy::Pencil),
        2 | 24 => Pipe::Legacy(Legacy::Ballpoint),
        3 => Pipe::Legacy(Legacy::Marker),
        7 => Pipe::Legacy(Legacy::SharpPencil),
        _ => Pipe::None,
    }
}

/// The four legacy painters FUN_140b38240 dispatches to (section 4.8).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Legacy {
    /// renderPencil FUN_140b08d60.
    Pencil,
    /// renderBallPoint FUN_140b08130 (tools 2 and 24).
    Ballpoint,
    /// renderMarker FUN_140b08910.
    Marker,
    /// renderSharpPencil FUN_140b08540.
    SharpPencil,
}

/// The 16 legacy masks (FUN_140b2d940): `:/images/marker%d.png`, `pencil%d-light.png`,
/// `pencil%d.png`, `pencil%d-hard.png`, each 64 x 64 Grayscale8; a stroke paints where the byte
/// is 0. Read from the app's extracted resources; None without them.
fn legacy_masks() -> Option<&'static [[Vec<u8>; 4]; 4]> {
    static M: std::sync::OnceLock<Option<[[Vec<u8>; 4]; 4]>> = std::sync::OnceLock::new();
    M.get_or_init(|| {
        let dir = crate::text::resources_dir()?.join("images");
        let load = |name: String| -> Option<Vec<u8>> {
            let img = image::open(dir.join(&name)).map_err(|e| log::warn!("legacy mask {name}: {e}")).ok()?.into_luma8();
            (img.width() == 64 && img.height() == 64).then(|| img.into_raw())
        };
        let set = |f: &dyn Fn(usize) -> String| -> Option<[Vec<u8>; 4]> { Some([load(f(0))?, load(f(1))?, load(f(2))?, load(f(3))?]) };
        Some([
            set(&|k| format!("marker{k}.png"))?,
            set(&|k| format!("pencil{k}-light.png"))?,
            set(&|k| format!("pencil{k}.png"))?,
            set(&|k| format!("pencil{k}-hard.png"))?,
        ])
    })
    .as_ref()
}

/// Mask sets in legacy_masks.
const MARKER: usize = 0;
const PENCIL_LIGHT: usize = 1;
const PENCIL: usize = 2;
const PENCIL_HARD: usize = 3;

/// Which of the four masks a point uses: qHash((float)x + (float)y + 0.0f) & 3, seed 0, on the
/// point's scene coordinates (disassembly 0x140b08294-0x140b082e2; Qt 6.10 qhashfunctions.h).
fn mask_pick(x: f32, y: f32) -> usize {
    let f = x + y + 0.0;
    let mut k = f.to_bits() as u64;
    k ^= k >> 32;
    k = k.wrapping_mul(0xd6e8feb86659fd93);
    k ^= k >> 32;
    k = k.wrapping_mul(0xd6e8feb86659fd93);
    k ^= k >> 32;
    (k & 3) as usize
}

/// x86 cvttss2si: truncation, 0x80000000 for NaN and out of range.
fn cvttss2si(v: f32) -> i32 {
    if v.is_finite() && v > -2147483904.0 && v < 2147483648.0 { v as i32 } else { i32::MIN }
}

/// FillAnts' scan (FUN_140b16460): rows from floor(y0) + 0.5 (+ 1.5 when the fraction is at
/// least 0.5) while y <= the last row centre at or above y2 (floor(y2) + 0.5, or - 0.5 when the
/// fraction is below 0.5); columns (int)(xl + 0.5) to (int)(xr - 0.5) inclusive; v taken at the
/// first column centre and stepped by dv/dx only when `f` returns true (a written pixel).
/// APPROX: the edges and v are evaluated per row, not accumulated in f32 as the app does.
fn raster_ants(t: &[V; 3], w: usize, h: usize, mut f: impl FnMut(usize, usize, f32) -> bool) {
    let det = (t[1].x - t[0].x) * (t[2].y - t[0].y) - (t[2].x - t[0].x) * (t[1].y - t[0].y);
    if det == 0.0 || !det.is_finite() {
        return;
    }
    // The plane v = a x + b y + c.
    let a = ((t[1].v[0] - t[0].v[0]) * (t[2].y - t[0].y) - (t[2].v[0] - t[0].v[0]) * (t[1].y - t[0].y)) / det;
    let b = ((t[2].v[0] - t[0].v[0]) * (t[1].x - t[0].x) - (t[1].v[0] - t[0].v[0]) * (t[2].x - t[0].x)) / det;
    let c = t[0].v[0] - a * t[0].x - b * t[0].y;
    let ymin = t.iter().map(|v| v.y).fold(f32::INFINITY, f32::min);
    let ymax = t.iter().map(|v| v.y).fold(f32::NEG_INFINITY, f32::max);
    let mut yc = ymin.floor() + if ymin - ymin.floor() < 0.5 { 0.5 } else { 1.5 };
    let yend = ymax.floor() + if ymax - ymax.floor() >= 0.5 { 0.5 } else { -0.5 };
    while yc <= yend {
        if yc >= 0.0 && (yc as usize) < h {
            let mut xl = f32::INFINITY;
            let mut xr = f32::NEG_INFINITY;
            for i in 0..3 {
                let (p, q) = (t[i], t[(i + 1) % 3]);
                if (p.y <= yc && q.y >= yc) || (q.y <= yc && p.y >= yc) {
                    if p.y == q.y {
                        xl = xl.min(p.x.min(q.x));
                        xr = xr.max(p.x.max(q.x));
                    } else {
                        let x = p.x + (yc - p.y) / (q.y - p.y) * (q.x - p.x);
                        xl = xl.min(x);
                        xr = xr.max(x);
                    }
                }
            }
            if xl <= xr {
                let c0 = (xl + 0.5) as i64;
                let c1 = (xr - 0.5) as i64;
                let mut v = a * (c0 as f32 + 0.5 - xl) + (a * xl + b * yc + c);
                for x in c0..=c1 {
                    if x >= 0 && (x as usize) < w {
                        if f(x as usize, yc as usize, v) {
                            v += a;
                        }
                    }
                }
            }
        }
        yc += 1.0;
    }
}

/// The scan of the fills without varyings (section 4): the legacy painters' FUN_140b1f130, the
/// Eraser's FUN_140b1ed90 and the Rasterizer<FillShaderAA> / <FillMaskedEraser> virtuals
/// FUN_140b37640 / FUN_140b36340 (disassembly 0x140b37640-0x140b37893). Vertices sorted by y,
/// rows from floor(y0) + 0.5 (or 1.5 when the fraction is above 0.5) while row < y1, then while
/// row < y2, edges stepped per row in f32 with +0.5 folded in, columns [(int)xl, (int)xr).
/// The Shader and MaskedEraser sort with a three-compare network instead of FUN_140b3a400;
/// they differ only in which of two equal-y vertices comes first, which gives the same spans.
/// Calls `f(x, y)`.
fn raster_legacy(t: &[V; 3], w: usize, h: usize, mut f: impl FnMut(usize, usize)) {
    let mut v = [(t[0].x, t[0].y), (t[1].x, t[1].y), (t[2].x, t[2].y)];
    // FUN_140b3a400: swap on strictly greater.
    if v[0].1 > v[1].1 {
        v.swap(0, 1);
    }
    if v[1].1 > v[2].1 {
        v.swap(1, 2);
    }
    if v[0].1 > v[1].1 {
        v.swap(0, 1);
    }
    let [(x0, y0), (x1, y1), (x2, y2)] = v;
    if !(x0.is_finite() && x1.is_finite() && x2.is_finite() && y0.is_finite() && y2.is_finite()) {
        return;
    }
    let mut y = y0.floor() + if y0 - y0.floor() <= 0.5 { 0.5 } else { 1.5 };
    let mut span = |y: &mut f32, end: f32, mut xl: f32, mut xr: f32, sl: f32, sr: f32| {
        while *y < end {
            let c0 = xl as i32;
            let n = xr as i32 - c0;
            if n > 0 && *y >= 0.0 && (*y as usize) < h {
                for c in c0.max(0)..(c0 + n).min(w as i32) {
                    f(c as usize, *y as usize);
                }
            }
            xl += sl;
            xr += sr;
            *y += 1.0;
        }
    };
    let long = (x2 - x0) / (y2 - y0);
    if y0 != y1 {
        let short = (x1 - x0) / (y1 - y0);
        let xs = (y - y0) * short + x0 + 0.5;
        let xg = (y - y0) * long + x0 + 0.5;
        if long < short {
            span(&mut y, y1, xg, xs, long, short);
        } else {
            span(&mut y, y1, xs, xg, short, long);
        }
    }
    if y1 != y2 {
        let short = (x2 - x1) / (y2 - y1);
        let xs = x2 - (y2 - y) * short + 0.5;
        let xg = x2 - (y2 - y) * long + 0.5;
        if xg < xs {
            span(&mut y, y2, xg, xs, long, short);
        } else {
            span(&mut y, y2, xs, xg, short, long);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Join {
    Bevel,
    Round,
}

#[derive(Clone, Copy, PartialEq)]
enum Cap {
    Butt,
    Square,
    Round,
}

/// A tessellated vertex: pixel position and the four varyings (section 3, "Varyings").
#[derive(Clone, Copy, Debug)]
struct V {
    x: f32,
    y: f32,
    v: [f32; 4],
}

/// One fed point: pixel position, pixel width and the per-point values the pipeline writes
/// before the add.
#[derive(Clone, Copy)]
struct P {
    x: f32,
    y: f32,
    w: f32,
    /// Ballpoint: lo, hi; Shader: base, pres (both fill-object fields, so `Fill`). Pencil: the
    /// generator's threshold; Markerv2 / Paintbrushv2: T at tessellator +0x50 (both read when
    /// a point's record is made, so varyings).
    a: [f32; 2],
}

/// The fill object's per-point state at the time a triangle is emitted, read by the span for
/// every pixel: FillBallpointAA's lo, hi, r_aa (renderer +0x700, +0x6fc, +0x704; written
/// 0x140b333e9-0x140b333f9) or FillShaderAA's base, pres (pipeline +0x70, +0x74, written by
/// FUN_140b334d0; read 0x140b2f160-0x140b2f173), as the pipeline wrote them before the add.
type Fill = [f32; 3];

/// How the varyings are generated from (arc length, half width, side, point values).
#[derive(Clone, Copy, PartialEq)]
enum Vary {
    /// VaryingGenerator_AA (FUN_140b2cd30): (r, r side). Also stands for the VaryingNoop
    /// tessellators (Shader, MaskedEraser, Eraser, the legacy painters), whose fills read none.
    Aa,
    /// VaryingGenerator_WidthLength (FUN_140b2cda0) with (0.01f / S, 1): (len (0.01f / S), r side).
    WidthLength,
    /// VaryingGenerator_ThresholdAndWidth (FUN_140b2cd60; 0.02, 1.5): (len 0.02, r side 1.5,
    /// threshold, 1.5 r), the threshold being the generator's field when the record is made.
    ThresholdAndWidth,
    /// FUN_140b31390 / FUN_140b355b0 inline: (len lf, wf r side, T, wf r) with lf = 0.02f / S and
    /// wf = 1.5f / S as f32 (FUN_140b38780 / FUN_140b389a0) and T at tessellator +0x50.
    Legacy,
    /// VaryingGenerator_WidthLength (1 / first width, 0) for the ants: (len f0, 0).
    Ants { f0: f32 },
}

type Pt = (f32, f32);

/// A kept point as FUN_140b320f0 records it (tessellator +0x48, copied to +0x8c for the start
/// cap): position, width, running length and the two varyings v+ = gen(len, r, +1) and
/// v- = gen(len, r, -1).
#[derive(Clone, Copy)]
struct Rec {
    x: f32,
    y: f32,
    w: f32,
    vp: [f32; 4],
    vm: [f32; 4],
}

/// FUN_140b320f0's state between fed points: +0x68 (0 none, 1 one point, 2 a segment), the
/// previous kept point, the first one, the last segment's minus and plus edges (+0x6c, +0x7c),
/// the first segment's (+0xb0, +0xc0), whether the start cap has run (+0xd0) and the running
/// length (+0x44).
struct Quill {
    state: u8,
    prev: Rec,
    first: Rec,
    minus: [Pt; 2],
    plus: [Pt; 2],
    first_minus: [Pt; 2],
    first_plus: [Pt; 2],
    start_done: bool,
    len: f32,
}

impl Quill {
    fn new(len0: f32) -> Quill {
        let z = Rec { x: 0.0, y: 0.0, w: 0.0, vp: [0.0; 4], vm: [0.0; 4] };
        let e = [(0.0, 0.0); 2];
        Quill { state: 0, prev: z, first: z, minus: e, plus: e, first_minus: e, first_plus: e, start_done: false, len: len0 }
    }
}

struct Tess {
    vary: Vary,
    join: Join,
    cap: Cap,
    s: f32,
    /// Each triangle with the fill state it was emitted under.
    out: Vec<([V; 3], Fill)>,
    /// The current fill state (lo, hi, r_aa or base, pres) and tessellator +4, the last fed
    /// point's width.
    fill: Fill,
    wcur: f32,
}

/// The app's stroke tessellators are one template (section 3): FUN_140b320f0 (Varying2D:
/// SolidAa, highlighters, Ballpoint, ants), FUN_140b326a0 (Varying4D: Pencil), FUN_140b32cc0
/// (VaryingNoop: Shader, MaskedEraser), FUN_140b31390 (inline Varying4D: Markerv2,
/// Paintbrushv2), FUN_140b318b0 (Eraser) and FUN_140b31cd0 (the legacy painters' stack
/// tessellator). Same segment, join (FUN_140b30170 / 30590 / 30ba0 / 2f340 / 2fd60) and cap
/// (FUN_140b23b70 / 240c0 / 24610 / 22c60 / 231b0 / 23690) arithmetic; they differ in the
/// varyings and in how they are driven: `run` (the pipelines) or `run_painter` (the painters).
impl Tess {
    fn new(vary: Vary, join: Join, cap: Cap, s: f32) -> Tess {
        Tess { vary, join, cap, s, out: Vec::new(), fill: [0.0; 3], wcur: 0.0 }
    }

    fn vary_of(&self, len: f32, r: f32, side: f32, a: [f32; 2]) -> [f32; 4] {
        let s = self.s;
        match self.vary {
            Vary::Aa => [r, r * side, 0.0, 0.0],
            // The factory stores 0.01f / S (0x140b2b050-0x140b2b05c); the generator multiplies.
            Vary::WidthLength => [len * (0.01 / s), r * side, 0.0, 0.0],
            // FUN_140b2cd60: param_4 * param_5 * 1.5 and 1.5 * param_4.
            Vary::ThresholdAndWidth => [len * 0.02, r * side * 1.5, a[0], 1.5 * r],
            // 0x140b31612-0x140b31624 (and FUN_140b355b0): len * lf, wf * r, (-r) * wf.
            Vary::Legacy => {
                let (lf, wf) = (0.02 / s, 1.5 / s);
                [len * lf, wf * r * side, a[0], wf * r]
            }
            Vary::Ants { f0 } => [len * f0, 0.0, 0.0, 0.0],
        }
    }

    fn emit(&mut self, t: [V; 3]) {
        self.out.push((t, self.fill));
    }

    /// The pipelines' driver (section 3), as FUN_140b31300, FUN_140b33210, FUN_140b33270,
    /// FUN_140b33470, FUN_140b334d0 and FUN_140b33440 feed their tessellator: for every fed
    /// point, duplicates included, the fill state and tessellator +4 are set, the point is
    /// added, then the start cap gets its chance (FUN_140b2cb90 / 2cc10 / 2cca0). The finish is
    /// FUN_140b2c1d0 / 2c310 / 2c490. `len0` is S x starting length. APPROX: atan2f, cosf and
    /// sinf are Rust's (the platform libm), not the app's C runtime imports, so rim points can
    /// differ in the last bit.
    fn run(&mut self, pts: &[P], len0: f32) {
        let mut q = Quill::new(len0);
        for p in pts {
            self.fill = [p.a[0], p.a[1], p.w * 0.5];
            self.wcur = p.w;
            self.add_quill(&mut q, p);
            self.start_cap(&mut q);
        }
        self.finish(&mut q);
    }

    /// The painters' driver (FUN_140b09370, FUN_140b09660, renderEraserSolid FUN_140b37da0 and
    /// the legacy painters' sub-strokes): tessellator +4 (and T) set per point, the first point
    /// moved to (FUN_140b355b0, which records it as the add does at state 0), the rest added,
    /// then the finish (FUN_140b2be80 / 2c010 / 2c0f0). No start cap until the finish, so a
    /// closed stroke has no caps at all.
    fn run_painter(&mut self, pts: &[P], len0: f32) {
        let mut q = Quill::new(len0);
        for p in pts {
            self.fill = [p.a[0], p.a[1], p.w * 0.5];
            self.wcur = p.w;
            self.add_quill(&mut q, p);
        }
        self.finish(&mut q);
    }

    /// The finish, state 2 only: when the last kept point equals the first (closed), the first
    /// point is added again and skipped as equal, then the join between the last segment's end
    /// edges and the first segment's start corners, with the last point's record (pipelines
    /// 0x140b2c1e6-0x140b2c262). Otherwise the start cap (if not yet drawn) and the end cap.
    fn finish(&mut self, q: &mut Quill) {
        if q.state != 2 {
            return;
        }
        if q.prev.x == q.first.x && q.prev.y == q.first.y {
            let (m, pl, nm, np) = (q.minus, q.plus, q.first_minus[0], q.first_plus[0]);
            self.join_quill(q.prev, m, pl, nm, np);
        } else {
            self.start_cap(q);
            self.cap_quill(q.minus, q.plus, q.prev, false);
        }
    }

    /// FUN_140b320f0, add point (0x140b32107-0x140b325fe).
    fn add_quill(&mut self, q: &mut Quill, p: &P) {
        let r1 = self.wcur * 0.5;
        if q.state == 0 {
            q.prev = Rec { x: p.x, y: p.y, w: self.wcur, vp: self.vary_of(q.len, r1, 1.0, p.a), vm: self.vary_of(q.len, r1, -1.0, p.a) };
            q.first = q.prev;
            q.state = 1;
            return;
        }
        if q.prev.x == p.x && q.prev.y == p.y {
            return;
        }
        let (x0, y0, x1, y1) = (q.prev.x, q.prev.y, p.x, p.y);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let l = (dy * dy + dx * dx).sqrt();
        let r0 = q.prev.w * 0.5;
        let (ux, uy) = ((y0 - y1) / l, dx / l);
        let m0 = (x0 - r0 * ux, y0 - r0 * uy);
        let p0 = (x0 + r0 * ux, y0 + r0 * uy);
        let m1 = (x1 - r1 * ux, y1 - r1 * uy);
        let p1 = (x1 + r1 * ux, y1 + r1 * uy);
        if q.state == 2 {
            self.join_quill(q.prev, q.minus, q.plus, m0, p0);
        }
        q.len = l + q.len;
        let (vp1, vm1) = (self.vary_of(q.len, r1, 1.0, p.a), self.vary_of(q.len, r1, -1.0, p.a));
        // v+ (side +1.0, 0x140cfd4e0) on the minus corners P - r u, v- (-1.0, 0x140c88440) on
        // the plus corners: v1 is minus the signed offset along u.
        self.emit([vx(m0, q.prev.vp), vx(m1, vp1), vx(p0, q.prev.vm)]);
        self.emit([vx(p0, q.prev.vm), vx(m1, vp1), vx(p1, vm1)]);
        if q.state == 1 {
            (q.first_minus, q.first_plus) = ([m0, m1], [p0, p1]);
        }
        (q.minus, q.plus) = ([m0, m1], [p0, p1]);
        q.prev = Rec { x: x1, y: y1, w: self.wcur, vp: vp1, vm: vm1 };
        q.state = 2;
    }

    /// FUN_140b2cb90: once, after the first segment, from the first point's record.
    fn start_cap(&mut self, q: &mut Quill) {
        if !q.start_done && q.state == 2 {
            self.cap_quill(q.first_minus, q.first_plus, q.first, true);
            q.start_done = true;
        }
    }

    /// FUN_140b30170: the join at point c between the last segment's end edges (`minus`,
    /// `plus`) and the new segment's start corners `nm`, `np`. Every vertex carries c's v+ (the
    /// minus rim) or v-, and the radius is c's.
    fn join_quill(&mut self, c: Rec, minus: [Pt; 2], plus: [Pt; 2], nm: Pt, np: Pt) {
        use std::f64::consts::PI;
        let v = [c.vp, c.vm, c.vp, c.vm];
        if self.join == Join::Bevel {
            // Byte +0 = 0 (0x140b30195-0x140b30223).
            return self.quad([minus[1], nm], [plus[1], np], v, true);
        }
        let a1 = (minus[1].1 - c.y).atan2(minus[1].0 - c.x);
        let a2 = (nm.1 - c.y).atan2(nm.0 - c.x);
        let mut turn = a2 - a1;
        if -PI > turn as f64 {
            turn += std::f32::consts::TAU;
        } else if turn as f64 > PI {
            turn -= std::f32::consts::TAU;
        }
        // 0.1 pi as the double at 0x140e8ee58.
        if f64::from_bits(0x3fd4_1b2f_769c_f0e0) > turn.abs() as f64 {
            return self.quad([nm, minus[1]], [np, plus[1]], v, true);
        }
        let r = c.w * 0.5;
        let n = ((((r * turn) as f64) / PI).abs().ceil() as i32).min(30);
        let step = turn / n as f32;
        let mut th = step + a1;
        let (mut a, mut b) = (minus[1], plus[1]);
        for _ in 0..n.max(0) {
            let (cs, sn) = (th.cos() * r, th.sin() * r);
            let (an, bn) = ((c.x + cs, sn + c.y), (c.x - cs, c.y - sn));
            self.quad([a, an], [b, bn], v, true);
            (a, b) = (an, bn);
            th += step;
        }
    }

    /// FUN_140b3ac90: the quad between edges a and b as (a0, a1, b0) and (b0, a1, b1), each
    /// vertex with its own varying (va on a0, vc on a1, vb on b0, vd on b1). With `swap`, b's
    /// ends (and their varyings) are exchanged first when (a1 - a0) . (b1 - b0) < 0.
    fn quad(&mut self, a: [Pt; 2], b: [Pt; 2], [va, vb, vc, vd]: [[f32; 4]; 4], swap: bool) {
        let (mut b0, mut b1, mut vb, mut vd) = (b[0], b[1], vb, vd);
        if swap && 0.0 > (a[1].1 - a[0].1) * (b1.1 - b0.1) + (a[1].0 - a[0].0) * (b1.0 - b0.0) {
            (b0, b1, vb, vd) = (b1, b0, vd, vb);
        }
        self.emit([vx(a[0], va), vx(a[1], vc), vx(b0, vb)]);
        self.emit([vx(b0, vb), vx(a[1], vc), vx(b1, vd)]);
    }

    /// FUN_140b23b70: a cap from point record `rec` and the segment's minus and plus edges; at
    /// the start (flag 0) the edges are reversed and swapped, so side 1 is the plus corner.
    fn cap_quill(&mut self, minus: [Pt; 2], plus: [Pt; 2], rec: Rec, start: bool) {
        use std::f64::consts::PI;
        if 0.0 >= rec.w || self.cap == Cap::Butt {
            return;
        }
        let (e1, e2) = if start { ([plus[1], plus[0]], [minus[1], minus[0]]) } else { (minus, plus) };
        let (vp, vm) = (rec.vp, rec.vm);
        match self.cap {
            Cap::Round => {
                // Chord strips: side 1 turns by +step from its corner, side 2 by -step from the
                // opposite one, max(1, n / 2) times; for odd n the tip is left flat.
                let alpha = (e1[1].1 - rec.y).atan2(e1[1].0 - rec.x);
                let r = rec.w * 0.5;
                let n = ((((r as f64 * PI) as f32 as f64) / PI).abs().ceil() as i32).min(30);
                let steps = (n / 2).max(1);
                let step = (PI / n as f64) as f32;
                let (mut t1, mut t2) = (step + alpha, alpha + std::f32::consts::PI - step);
                let (mut s1, mut s2) = (e1[1], e2[1]);
                for _ in 0..steps {
                    let s1n = (t1.cos() * r + rec.x, t1.sin() * r + rec.y);
                    let s2n = (t2.cos() * r + rec.x, t2.sin() * r + rec.y);
                    self.emit([vx(s1, vp), vx(s1n, vp), vx(s2, vm)]);
                    self.emit([vx(s2, vm), vx(s1n, vp), vx(s2n, vm)]);
                    (t1, t2, s1, s2) = (t1 + step, t2 - step, s1n, s2n);
                }
            }
            Cap::Square => {
                // Each edge pushed on along its own direction by half tessellator +4, the last
                // fed point's width (0x140b23f3e-0x140b240aa).
                let r = self.wcur * 0.5;
                let push = |e: [Pt; 2]| {
                    let (dx, dy) = (e[1].0 - e[0].0, e[1].1 - e[0].1);
                    let l = (dy * dy + dx * dx).sqrt();
                    (dx / l * r + e[1].0, dy / l * r + e[1].1)
                };
                let (p1, p2) = (push(e1), push(e2));
                self.quad([e1[1], p1], [e2[1], p2], [vp, vm, vp, vm], false);
            }
            Cap::Butt => {}
        }
    }
}

fn vx(p: Pt, v: [f32; 4]) -> V {
    V { x: p.0, y: p.1, v }
}

/// Scan-converts a triangle the way the fills with varyings do (FUN_140b1c520 for SolidAa,
/// FUN_140b1ccd0 for Markerv2 / Paintbrushv2, the same shape): rows from floor(ymin) + 0.5, or
/// + 1.5 when the fraction is 0.5 or more, through the last centre at or above ymax; columns
/// (int)(xl + 0.5) to (int)(xr - 0.5); varyings interpolated linearly. Calls `f(x, y, v)`.
/// The fills without varyings scan with raster_legacy.
fn raster(t: &[V; 3], w: usize, h: usize, mut f: impl FnMut(usize, usize, [f32; 4])) {
    let det = (t[1].x - t[0].x) * (t[2].y - t[0].y) - (t[2].x - t[0].x) * (t[1].y - t[0].y);
    if det == 0.0 || !det.is_finite() {
        return;
    }
    let ymin = t.iter().map(|v| v.y).fold(f32::INFINITY, f32::min);
    let ymax = t.iter().map(|v| v.y).fold(f32::NEG_INFINITY, f32::max);
    let mut yc = ymin.floor() + if ymin - ymin.floor() >= 0.5 { 1.5 } else { 0.5 };
    while yc <= ymax {
        if yc >= 0.0 && (yc as usize) < h {
            // Span of the triangle on this row.
            let mut xl = f32::INFINITY;
            let mut xr = f32::NEG_INFINITY;
            for i in 0..3 {
                let (a, b) = (t[i], t[(i + 1) % 3]);
                if (a.y <= yc && b.y >= yc) || (b.y <= yc && a.y >= yc) {
                    if a.y == b.y {
                        xl = xl.min(a.x.min(b.x));
                        xr = xr.max(a.x.max(b.x));
                    } else {
                        let x = a.x + (yc - a.y) / (b.y - a.y) * (b.x - a.x);
                        xl = xl.min(x);
                        xr = xr.max(x);
                    }
                }
            }
            if xl <= xr {
                let x0 = ((xl + 0.5) as i64).max(0);
                let x1 = ((xr - 0.5) as i64).min(w as i64 - 1);
                for x in x0..=x1 {
                    let xc = x as f32 + 0.5;
                    let l1 = ((xc - t[0].x) * (t[2].y - t[0].y) - (t[2].x - t[0].x) * (yc - t[0].y)) / det;
                    let l2 = ((t[1].x - t[0].x) * (yc - t[0].y) - (xc - t[0].x) * (t[1].y - t[0].y)) / det;
                    let l0 = 1.0 - l1 - l2;
                    let mut v = [0.0; 4];
                    for k in 0..4 {
                        v[k] = l0 * t[0].v[k] + l1 * t[1].v[k] + l2 * t[2].v[k];
                    }
                    f(x as usize, yc as usize, v);
                }
            }
        }
        yc += 1.0;
    }
}

/// srcover with coverage c (section 4.1).
fn srcover(dst: &mut u32, col: u32, c: u32) {
    if c == 0 {
        return;
    }
    if col >> 24 == 0xff && c == 255 {
        *dst = col;
        return;
    }
    let a = (col >> 24) * c / 255;
    let d = *dst;
    let ch = |sh: u32| div255(((d >> sh) & 0xff) * (255 - a)) + ((col >> sh) & 0xff) * c / 255;
    let da = a + div255((d >> 24) * (255 - a));
    *dst = (da.min(255) << 24) | (ch(16).min(255) << 16) | (ch(8).min(255) << 8) | ch(0).min(255);
}

/// One batch of lines drawn together (consecutive lines sharing a non-zero field 9 ID share the
/// first line's pipeline, section 6), plus the per-batch highlighter coverage.
pub struct Renderer<'a> {
    pub canvas: &'a mut Canvas,
    pub xf: Xform,
    /// The pixels before the current group was drawn, for Eraser (6) (section 4.7).
    pub snapshot: Option<Vec<u32>>,
    /// Highlighter coverage (StrokeRenderer +0x138) and the original pixels, per batch.
    cov: std::collections::HashMap<usize, (u8, u32)>,
}

impl<'a> Renderer<'a> {
    pub fn new(canvas: &'a mut Canvas, xf: Xform) -> Renderer<'a> {
        Renderer { canvas, xf, snapshot: None, cov: Default::default() }
    }

    /// The batch flush (FUN_140b2bad0) clears the highlighter coverage.
    pub fn flush(&mut self) {
        self.cov.clear();
    }

    /// A glyph range (PDF text highlight) item, FUN_140a1dc00: CompositionMode_Darken (0x10),
    /// no pen, a brush of the highlighter colour (color 0 reads as 3, then the Highlighterv2
    /// lookup, disassembly 0x140a1dcb8-0x140a1dcf8; not premultiplied by the app, Qt does it),
    /// each scene rect drawn with drawRects. The grey-to-black/white pass under each rect runs
    /// only with render context +0xe0, RenderConfig +0x58, which the constructor zeroes
    /// (FUN_1403f7390) and no desktop writer was found for. APPROX: pixels whose centre lies
    /// The tile painter has Qt's default hints here (no Antialiasing: the renderer's painter is
    /// made without hints, FUN_140b2d820), so Qt's aliased drawRects keeps columns
    /// int(left + 0.5) ..= int(right - 0.5) (none when right < 0.5) and rows the same, and skips
    /// rects under 1/64 px (qpaintengine_raster.cpp, qrasterizer.cpp rasterizeLine). APPROX: Qt
    /// rebuilds the edges from the mapped mid-line, which can differ in the last float bit.
    pub fn glyph(&mut self, rects: &[[f64; 4]], color: u32, argb: u32) {
        self.flush();
        let col = premul(line_color(18, if color == 0 { 3 } else { color }, argb));
        for &[x, y, w, h] in rects {
            let (x0, y0) = self.xf.map(x, y);
            let (x1, y1) = self.xf.map(x + w, y + h);
            let (x0, x1) = (x0.min(x1), x0.max(x1));
            let (y0, y1) = (y0.min(y1), y0.max(y1));
            if x1 - x0 < 1.0 / 64.0 || y1 - y0 < 1.0 / 64.0 {
                continue;
            }
            let span = |a: f64, b: f64, n: usize| -> (usize, usize) {
                let lo = ((a + 0.5) as i64).max(0) as usize;
                let hi = if b < 0.5 { 0 } else { (((b - 0.5) as i64) + 1).clamp(0, n as i64) as usize };
                (lo, hi)
            };
            let (cx0, cx1) = span(x0, x1, self.canvas.w);
            let (cy0, cy1) = span(y0, y1, self.canvas.h);
            for py in cy0..cy1 {
                for px in cx0..cx1 {
                    let i = py * self.canvas.w + px;
                    self.canvas.px[i] = highlight(self.canvas.px[i], col, 255, false);
                }
            }
        }
    }

    /// Draws one line with the given tool and colour (the batch's first line's).
    pub fn line(&mut self, line: &Line, tool: u32, color: u32) {
        let Some(points) = line.points.as_ref().map(|p| p.v.v2()) else { return };
        if points.is_empty() {
            return;
        }
        let pipe = pipe(tool, color);
        if pipe == Pipe::None {
            return;
        }
        if pipe == Pipe::Ants {
            return self.ants_line(line, &points);
        }
        if let Pipe::Legacy(kind) = pipe {
            return self.legacy_line(&points, kind, line_color(tool, color, line.argb.unwrap_or(0xff000000)));
        }
        let col = premul(line_color(tool, color, line.argb.unwrap_or(0xff000000)));
        let s = self.xf.s() as f32;
        let legacy = matches!(pipe, Pipe::Markerv2 | Pipe::Paintbrushv2 | Pipe::Eraser | Pipe::PaintbrushQt);
        let pts: Vec<P> = points.iter().map(|q| self.feed(q, pipe, s, legacy)).collect();
        let (vary, join, cap) = match pipe {
            Pipe::Highlighter { square: true } => (Vary::Aa, Join::Bevel, Cap::Square),
            Pipe::Highlighter { square: false } => (Vary::Aa, Join::Bevel, Cap::Butt),
            Pipe::Ballpoint => (Vary::WidthLength, Join::Round, Cap::Round),
            Pipe::Pencil => (Vary::ThresholdAndWidth, Join::Round, Cap::Round),
            Pipe::Markerv2 | Pipe::Paintbrushv2 => (Vary::Legacy, Join::Round, Cap::Round),
            _ => (Vary::Aa, Join::Round, Cap::Round),
        };
        let mut t = Tess::new(vary, join, cap, s);
        // S x starting length: the pipelines' tessellator +0x44 (FUN_140b03c60), the painters'
        // +0x60 (FUN_140b38780 / FUN_140b389a0, mode 1).
        let len0 = s * line.starting_length.unwrap_or(0.0);
        if matches!(pipe, Pipe::Markerv2 | Pipe::Paintbrushv2 | Pipe::Eraser) {
            // FUN_140b2bdd0: drawing starts at the last of the points equal to the first.
            let Some(k) = painter_start(&points) else { return };
            t.run_painter(&pts[k..], len0);
        } else {
            // APPROX: Paintbrush (0) with a colour other than 1 is QPainter in the app
            // (FUN_140b2cdf0); it is tessellated here like SolidAa.
            t.run(&pts, len0);
        }
        // The span's Y scale, 1.0f / S (renderer +0x708, factory 0x140b2b0ce-0x140b2b0d2).
        let inv_s = 1.0 / s;
        let (w, h) = (self.canvas.w, self.canvas.h);
        let origin = self.xf.map(0.0, 0.0);
        match pipe {
            Pipe::Shader => {
                // Accumulate the per-pixel max, composite at the stroke's end (section 4.5).
                let mut acc: std::collections::HashMap<usize, u8> = Default::default();
                for (tri, fill) in &t.out {
                    // base and pres are the fill object's when the triangle was emitted
                    // (0x140b2f160-0x140b2f183): (int)(min(pres 0.3 + base, 1) 255).
                    let m = ((fill[1] * 0.3 + fill[0]).min(1.0) * 255.0) as i32 as u8;
                    // Rasterizer<FillShaderAA> FUN_140b37640, span FUN_140b2f0a0.
                    raster_legacy(tri, w, h, |x, y| {
                        let e = acc.entry(y * w + x).or_insert(0);
                        *e = (*e).max(m);
                    });
                }
                let normal = std::env::var_os("SHADING_NORMAL_BLEND").is_some_and(|v| !v.is_empty());
                // Page tiles, thumbnails and exports take the dithered composites (target +0x71
                // set, 0x140b2c649 / 0x140b2c6b8): a colour whose channels all equal its alpha
                // (0x140b2c5cc-0x140b2c5f5) adds, FUN_140b051a0; anything else multiplies,
                // FUN_140b055e0.
                let add = [16, 8, 0].iter().all(|&sh| (col >> sh) & 0xff == col >> 24);
                let grid = self.canvas.grid;
                for (i, m) in acc {
                    let dst = &mut self.canvas.px[i];
                    let d = *dst;
                    let da = d >> 24;
                    // The mask at the target image's pixel, both composites
                    // (P[((x + bx) & 255) + P[(y + by) & 255]] | 0xf0, bx, by the 32 x 32
                    // block's origin in the image).
                    let (x, y) = ((i % w) as i64 + grid.0, (i / w) as i64 + grid.1);
                    let mut m = m as u32 & (perm(perm(y) as i64 + (x & 255)) | 0xf0);
                    if add {
                        if m == 0 || col >> 24 == 0 {
                            continue;
                        }
                        let ch = |sh: u32| (((d >> sh) & 0xff) + ((col >> sh) & 0xff) * m / 255).min(255);
                        *dst = (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0);
                        continue;
                    }
                    if !normal && da != 0 {
                        let (r, g, b) = ((d >> 16) & 0xff, (d >> 8) & 0xff, d & 0xff);
                        let l = (150 * g + 29 * b + 76 * r) / da;
                        m = div255(l * m);
                    }
                    if m == 0 || col >> 24 == 0 {
                        continue;
                    }
                    let sa = (col >> 24) * m / 255;
                    let ch = |sh: u32| {
                        let dc = (d >> sh) & 0xff;
                        let sc = ((col >> sh) & 0xff) * m / 255;
                        div255(dc * (255 - sa) + sc * (255 - da + dc)).min(255)
                    };
                    let oa = (sa + da - div255(sa * da)).min(255);
                    *dst = (oa << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0);
                }
            }
            Pipe::MaskedEraser | Pipe::Eraser => {
                // No varyings: Rasterizer<FillMaskedEraser> FUN_140b36340 (span FUN_140b2e0f0)
                // and the Eraser's FUN_140b1ed90 (span FUN_140b2ef60) scan as raster_legacy.
                let grid = self.canvas.grid;
                let px = &mut self.canvas.px;
                let snapshot = self.snapshot.as_deref();
                for (tri, _) in &t.out {
                    raster_legacy(tri, w, h, |x, y| {
                        let i = y * w + x;
                        if pipe == Pipe::Eraser {
                            px[i] = snapshot.map(|s| s[i]).unwrap_or(0xffffffff);
                        } else if (x as i64 + grid.0 + y as i64 + grid.1) & 1 == 0 {
                            px[i] = 0xffffffff;
                        }
                    });
                }
            }
            _ => {
                let grid = self.canvas.grid;
                let px = &mut self.canvas.px;
                let cov = &mut self.cov;
                for (tri, fill) in &t.out {
                    raster(tri, w, h, |x, y, v| {
                        let i = y * w + x;
                        match pipe {
                            Pipe::SolidAa | Pipe::PaintbrushQt => {
                                let c = ((1.0 - edge_t(v[1].abs(), v[0])) * 255.0) as i32 as u32;
                                srcover(&mut px[i], col, c);
                            }
                            Pipe::Highlighter { .. } => {
                                let c = ((1.0 - edge_t(v[1].abs(), v[0])) * 255.0) as i32 as u32;
                                let m = (c * (col >> 24) / 255) as u8;
                                let e = cov.entry(i).or_insert((0, px[i]));
                                if m <= e.0 {
                                    return;
                                }
                                e.0 = m;
                                let orig = e.1;
                                px[i] = highlight(orig, col, c, color == 8);
                            }
                            Pipe::Ballpoint => {
                                // lo, hi and r_aa are the fill object's when the triangle was
                                // emitted, not varyings (span reads 0x140b12b9e-0x140b12c18).
                                let n = noise(v[0], v[1] * inv_s) as f32 / 255.0;
                                let [lo, hi, r_aa] = *fill;
                                let t1 = if lo > n { 0.0 } else if n > hi { 1.0 } else { (n - lo) / (hi - lo) };
                                let t2 = edge_t(v[1].abs(), r_aa);
                                let c = ((1.0 - t2) * (1.0 - t1) * 255.0) as i32 as u32;
                                srcover(&mut px[i], col, c);
                            }
                            Pipe::Pencil => {
                                let xp = x as f32 - origin.0 as f32;
                                let yp = y as f32 - origin.1 as f32;
                                let a = noise(xp, yp);
                                let b = noise(xp * 7.0, yp * 7.0);
                                let c = noise(xp * 3.0, yp * 3.0);
                                let d = noise(v[0], v[1]);
                                let n = (d >> 3) + (((b / 6) + (3 * c / 6) + (2 * a / 6)) * 7 >> 3);
                                let mut th = v[2];
                                if v[3] > 2.0 {
                                    let q = v[1].abs() / v[3];
                                    th *= if q < 0.5 { 1.0 } else if q > 1.0 { 0.0 } else { 1.0 - smoothstep((q - 0.5) * 2.0) };
                                }
                                if n as f32 <= th {
                                    px[i] = col;
                                }
                            }
                            Pipe::Markerv2 | Pipe::Paintbrushv2 => {
                                let d = noise(v[0], v[1]);
                                let n = (perm(perm(y as i64 + grid.1) as i64 + x as i64 + grid.0) + 3 * d) >> 2;
                                let q = v[1].abs() / v[3];
                                let e = if q < 0.5 { 0.0 } else if q > 1.0 { 1.0 } else { smoothstep((q - 0.5) * 2.0) };
                                if n as f32 <= (1.0 - e) * v[2] {
                                    px[i] = col | 0xff000000;
                                }
                            }
                            Pipe::Shader | Pipe::MaskedEraser | Pipe::Eraser | Pipe::Ants | Pipe::Legacy(_) | Pipe::None => {}
                        }
                    });
                }
            }
        }
    }

    /// A legacy painter (section 4.8). Each sub-stroke has one width, width_u16 x 0.25 x S with
    /// no +0.75, and one mask: Ballpoint and SharpPencil draw a capsule (round caps) per segment
    /// P[i-1] -> P[i]; Pencil and Marker draw P[i-2] -> P[i-1] -> P[i] (bevel join, no caps) for
    /// i from 2, so inner segments are drawn twice. Pixels are overwritten with the raw ARGB
    /// colour, no antialiasing and no premultiply, where the mask (tile pixel (x & 63, y & 63))
    /// is 0 or the mask is off. Without the app's masks nothing is drawn (no stand-ins).
    fn legacy_line(&mut self, points: &[Point], kind: Legacy, col: u32) {
        let Some(masks) = legacy_masks() else {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| log::warn!("no app images (rmclient downloads them on start; RMCLIENT_APP_RESOURCES or scripts/extract.sh in a checkout): legacy pen strokes are not drawn"));
            return;
        };
        let s = self.xf.s() as f32;
        let (w, h) = (self.canvas.w, self.canvas.h);
        // x S + dx in f32 (0x140b08319-0x140b0832d): the full map for the view's uniform scale.
        let (dx, dy) = (self.xf.dx as f32, self.xf.dy as f32);
        let map = |q: &Point| (q.x * s + dx, q.y * s + dy);
        let first = if matches!(kind, Legacy::Pencil | Legacy::Marker) { 2 } else { 1 };
        for i in first..points.len() {
            let q = &points[i];
            let p = q.pressure as f32 / 255.0;
            let k = mask_pick(q.x, q.y);
            let (set, on) = match kind {
                Legacy::Ballpoint => (MARKER, p < 0.8),
                Legacy::SharpPencil => (PENCIL_HARD, true),
                Legacy::Marker => (MARKER, q.speed as f32 * 0.25 > 10.0 || p < 0.9),
                Legacy::Pencil => (if p < 0.75 { PENCIL_LIGHT } else if p < 0.9 { PENCIL } else { PENCIL_HARD }, true),
            };
            let mask = &masks[set][k];
            let width = q.width as f32 * 0.25 * s;
            let pts: Vec<P> = points[i - first..=i]
                .iter()
                .map(|q| {
                    let (x, y) = map(q);
                    P { x, y, w: width, a: [0.0, 0.0] }
                })
                .collect();
            let cap = if first == 1 { Cap::Round } else { Cap::Butt };
            // moveTo, add, finish (FUN_140b357a0, FUN_140b31cd0, FUN_140b2c0f0). A closed
            // Pencil or Marker sub-stroke (P[i] = P[i-2]) gets the closing join, which is
            // exactly degenerate for one width and paints nothing.
            let mut t = Tess::new(Vary::Aa, Join::Bevel, cap, s);
            t.run_painter(&pts, 0.0);
            let grid = self.canvas.grid;
            let px = &mut self.canvas.px;
            for (tri, _) in &t.out {
                raster_legacy(tri, w, h, |x, y| {
                    let (gx, gy) = ((x as i64 + grid.0) & 63, (y as i64 + grid.1) & 63);
                    if !on || mask[(gy * 64 + gx) as usize] == 0 {
                        px[y * w + x] = col;
                    }
                });
            }
        }
    }

    /// AntsPipeline (section 4.8): round join and cap; each point's width is (1 / S) x
    /// (width_u16 x 0.25 x S + 0.75) pixels (FUN_140b03c60 case 6); the varying is arc length x
    /// 1 / first width (factory FUN_140b2ace0, 0x140b2b20f). FillAnts paints each pixel once per
    /// line, 0xffffffff or 0xff000000 (table 0x140e8ee40) by cvttss2si(v) & 1, v stepped only on
    /// written pixels (0x140b16830-0x140b1685e). The line's colour is not used.
    fn ants_line(&mut self, line: &Line, points: &[Point]) {
        let s = self.xf.s() as f32;
        let first_w = points.first().map_or(1.0, |q| q.width as f32 * 0.25);
        let f0 = 1.0 / first_w;
        let pts: Vec<P> = points
            .iter()
            .map(|q| {
                let (x, y) = self.xf.map(q.x as f64, q.y as f64);
                P { x: x as f32, y: y as f32, w: (1.0 / s) * (q.width as f32 * 0.25 * s + 0.75), a: [0.0, 0.0] }
            })
            .collect();
        let mut t = Tess::new(Vary::Ants { f0 }, Join::Round, Cap::Round, s);
        t.run(&pts, s * line.starting_length.unwrap_or(0.0));
        let (w, h) = (self.canvas.w, self.canvas.h);
        let mut done = vec![false; w * h];
        let px = &mut self.canvas.px;
        for (tri, _) in &t.out {
            raster_ants(tri, w, h, |x, y, v| {
                let i = y * w + x;
                if done[i] {
                    return false;
                }
                done[i] = true;
                px[i] = if cvttss2si(v) & 1 == 1 { 0xff000000 } else { 0xffffffff };
                true
            });
        }
    }

    /// The per-point feed (section 2.1 and 4.7).
    fn feed(&self, q: &Point, pipe: Pipe, s: f32, legacy: bool) -> P {
        let (x, y) = self.xf.map(q.x as f64, q.y as f64);
        let mut w = q.width as f32 * 0.25 * s + if legacy { 0.0 } else { 0.75 };
        let p = q.pressure as f32 / 255.0;
        let sp = q.speed as f32 * 0.25;
        let a = match pipe {
            // (p / 255) 165 + 35 (FUN_140b33470, 0x140b3348d-0x140b3349d; case 3 inline).
            Pipe::Pencil => [q.pressure as f32 / 255.0 * 165.0 + 35.0, 0.0],
            Pipe::Ballpoint => {
                let a = if p <= 0.7 { smoothstep(p / 0.7) } else { 1.0 };
                let b = if sp < 5.0 { 0.0 } else if sp <= 30.0 { smoothstep((sp - 5.0) / 25.0) } else { 1.0 };
                let v = ((255.0 - 50.0 * b) * (0.5 * a + 0.5)) as u32;
                let f = v as f32 / 255.0;
                [f - 0.1, f + 0.1]
            }
            Pipe::Shader => {
                let g = if sp < 2.0 { 0.0 } else if sp <= 10.0 { smoothstep((sp - 2.0) * 0.125) } else { 1.0 };
                let base = (1.0 - g) * 0.2 + 0.8;
                [base, p]
            }
            Pipe::Markerv2 => {
                let g = if sp < 3.0 { 0.0 } else if sp <= 100.0 { smoothstep((sp - 3.0) / 97.0) } else { 1.0 };
                [(1.0 - 0.4 * g) * 255.0, 0.0]
            }
            Pipe::Paintbrushv2 => {
                let g1 = if sp < 5.0 { 0.0 } else if sp <= 50.0 { smoothstep((sp - 5.0) / 45.0) } else { 1.0 };
                w *= 1.0 - 0.3 * g1;
                let a = smoothstep((p / 0.7).min(1.0));
                let g2 = if sp < 5.0 { 0.0 } else if sp <= 30.0 { smoothstep((sp - 5.0) / 25.0) } else { 1.0 };
                [(255.0 - 135.0 * g2) * a, 0.0]
            }
            _ => [0.0, 0.0],
        };
        P { x: x as f32, y: y as f32, w, a }
    }
}

/// FUN_140b2bdd0: the index of the first point whose scene x or y differs from point 0's, so
/// the painters start at the one before it (the last of the leading repeats, whose width and T
/// make the first record). None when every point equals the first: nothing is drawn.
fn painter_start(points: &[Point]) -> Option<usize> {
    let p0 = points.first()?;
    points.iter().skip(1).position(|q| q.x != p0.x || q.y != p0.y)
}

/// Composed highlighter blend from the original pixel (section 4.2).
fn highlight(dst: u32, col: u32, c: u32, srcover_mode: bool) -> u32 {
    let s = |sh: u32| ((col >> sh) & 0xff) * c / 255;
    let sa = s(24);
    let da = dst >> 24;
    if srcover_mode {
        let mut d = dst;
        srcover(&mut d, col, c);
        return d;
    }
    let ch = |sh: u32| {
        let sc = s(sh);
        let dc = (dst >> sh) & 0xff;
        div255((sc * da).min(dc * sa) + sc * (255 - da) + dc * (255 - sa)).min(255)
    };
    let oa = (sa + da - div255(sa * da)).min(255);
    (oa << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lines::{Points, Sub};

    fn line(tool: u32, color: u32, pts: &[(f32, f32)]) -> Line {
        Line {
            tool: Some(tool),
            color: Some(color),
            thickness_scale: Some(2.0),
            starting_length: Some(0.0),
            points: Some(Sub {
                v: Points::V2(
                    pts.iter()
                        .map(|&(x, y)| Point { x, y, speed: 40, width: 16, direction: 0, pressure: 200 })
                        .collect(),
                ),
                extra: vec![],
            }),
            last_change_id: None,
            move_id: None,
            argb: None,
            source_id: None,
        }
    }

    fn legacy(tool: u32, color: u32, argb: Option<u32>, pts: &[(f32, f32)], pressure: u8, width: u16) -> Line {
        let mut l = line(tool, color, pts);
        l.argb = argb;
        if let Some(Sub { v: Points::V2(p), .. }) = &mut l.points {
            for q in p {
                q.pressure = pressure;
                q.width = width;
            }
        }
        l
    }

    /// Aliased drawRects keeps pixel centres in (x0, x1]: 10.5..20.5 gives columns 11 to 20.
    #[test]
    fn glyph_rects_take_aliased_edges() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(40, 40, 0xffffffff);
        Renderer::new(&mut c, xf).glyph(&[[10.5, 10.5, 10.0, 10.0]], 3, 0);
        let row: Vec<bool> = (0..40).map(|x| c.px[15 * 40 + x] != 0xffffffff).collect();
        assert_eq!(row.iter().position(|&b| b), Some(11));
        assert_eq!(row.iter().rposition(|&b| b), Some(20));
        let col: Vec<bool> = (0..40).map(|y| c.px[y * 40 + 15] != 0xffffffff).collect();
        assert_eq!((col.iter().position(|&b| b), col.iter().rposition(|&b| b)), (Some(11), Some(20)));
    }

    /// A horizontal SelectionTool (11) line, width_u16 8 (first width 2) at S = 1: 2.75 px wide,
    /// white and black every 2 px of arc length from the start, white first.
    #[test]
    fn ants_dash_period() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(60, 20, 0xff808080);
        let mut l = line(11, 0, &[(10.0, 10.0), (50.0, 10.0)]);
        if let Some(Sub { v: Points::V2(p), .. }) = &mut l.points {
            p.iter_mut().for_each(|q| q.width = 8);
        }
        Renderer::new(&mut c, xf).line(&l, 11, 0);
        let row: Vec<u32> = (10..30).map(|x| c.px[10 * 60 + x]).collect();
        for (i, &p) in row.iter().enumerate() {
            assert_eq!(p, if (i / 2) % 2 == 0 { 0xffffffff } else { 0xff000000 }, "x = {} in {row:x?}", i + 10);
        }
        let col: Vec<bool> = (0..20).map(|y| c.px[y * 60 + 30] != 0xff808080).collect();
        // 8.625 to 11.375 holds the row centres 9.5 and 10.5.
        assert_eq!(col.iter().filter(|&&b| b).count(), 2, "{col:?}");
    }

    #[test]
    fn mask_pick_is_qhash_of_x_plus_y() {
        assert_eq!(mask_pick(100.0, 200.0), 1);
        assert_eq!(mask_pick(0.0, 0.0), 0);
        assert_eq!(mask_pick(512.25, 700.5), 0);
        assert_eq!(mask_pick(-3.0, 3.0), 0);
    }

    /// Ballpoint (2) at full pressure (mask off): a capsule of the end point's width, 40 x 0.25
    /// = 10 px, no +0.75 and no grey edge; Pencil (1) needs three points; the colour is written
    /// as is. Skips without the app's images.
    #[test]
    fn legacy_painters_follow_the_app() {
        if legacy_masks().is_none() {
            eprintln!("skipping: no app images");
            return;
        }
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(100, 100, 0xffffffff);
        Renderer::new(&mut c, xf).line(&legacy(2, 0, None, &[(10.0, 50.0), (90.0, 50.0)], 255, 40), 2, 0);
        let col: Vec<u32> = (40..60).map(|y| c.px[y * 100 + 50]).collect();
        assert!(col[5..15].iter().all(|&p| p == 0xff000000), "{col:x?}");
        assert!(col[..5].iter().chain(&col[15..]).all(|&p| p == 0xffffffff), "{col:x?}");
        assert!((91..96).any(|x| c.px[50 * 100 + x] == 0xff000000), "round cap past the end");

        let mut c = Canvas::new(100, 100, 0xffffffff);
        Renderer::new(&mut c, xf).line(&legacy(1, 0, None, &[(10.0, 50.0), (90.0, 50.0)], 255, 40), 1, 0);
        assert!(c.px.iter().all(|&p| p == 0xffffffff));

        let mut c = Canvas::new(100, 100, 0xffffffff);
        Renderer::new(&mut c, xf).line(&legacy(2, 9, Some(0x80ff0000), &[(10.0, 50.0), (90.0, 50.0)], 255, 40), 2, 9);
        assert_eq!(c.px[50 * 100 + 50], 0x80ff0000);
    }

    /// FUN_1408e64b0's origin: the focal point snapped to a whole pixel, then
    /// round(s (f - w 0.5 / s)) half away from zero.
    #[test]
    fn view_origin_rounds_like_the_app() {
        assert_eq!(view_origin(100, 50, (0.0, 0.0), 1.0), (-50, -25));
        assert_eq!(view_origin(101, 51, (0.0, 0.0), 1.0), (-51, -26), "-50.5 rounds away from zero");
        assert_eq!(view_origin(100, 100, (0.3, 0.7), 1.0), (-50, -49), "the focal point snaps first");
        assert_eq!(view_origin(100, 100, (10.0, 10.0), 2.0), (-30, -30));
        // 1.37 x 10 = 13.7 -> 14, then 1.37 (14 / 1.37 - 50 / 1.37) = -36.
        assert_eq!(view_origin(100, 100, (10.0, 10.0), 1.37), (-36, -36));
    }

    /// The legacy grain follows the app's target pixel, not the canvas's: a stroke drawn 37 px
    /// further left with the grid moved 37 px gives the same pixels shifted.
    #[test]
    fn legacy_mask_is_phased_by_the_grid() {
        if legacy_masks().is_none() {
            eprintln!("skipping: no app images");
            return;
        }
        let pts = [(60.0, 100.0), (100.0, 100.0), (140.0, 100.0)];
        let draw = |dx: f64, grid: (i64, i64)| {
            let mut c = Canvas::new(200, 200, 0xffffffff);
            c.grid = grid;
            Renderer::new(&mut c, Xform { m11: 1.0, m22: 1.0, dx, dy: 0.0 }).line(&legacy(1, 0, None, &pts, 0, 160), 1, 0);
            c
        };
        let (a, b) = (draw(0.0, (0, 0)), draw(-37.0, (37, 0)));
        for y in 0..200 {
            for x in 37..200 {
                assert_eq!(a.px[y * 200 + x], b.px[y * 200 + x - 37], "({x}, {y})");
            }
        }
        assert!(a.px.iter().any(|&p| p != 0xffffffff));
    }

    /// The fills without varyings scan like FUN_140b37640 / FUN_140b36340 / FUN_140b1ed90: a
    /// row whose centre lies exactly on the top edge is painted (fraction 0.5 takes + 0.5) and
    /// one on the bottom edge is not (row < y2). A 1-px band from y 9.5 to 10.5 paints row 9
    /// only; FUN_140b1c520's rule would paint row 10.
    #[test]
    fn no_varying_fills_scan_like_the_app() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        // Pipeline width 1 x 0.25 + 0.75 = 1; the Eraser's 4 x 0.25 (no + 0.75).
        for (tool, width, bg) in [(23, 1, 0xffffffff), (22, 1, 0xff000000), (6, 4, 0xff000000)] {
            let mut c = Canvas::new(40, 20, bg);
            let l = legacy(tool, 0, None, &[(5.0, 10.0), (35.0, 10.0)], 255, width);
            Renderer::new(&mut c, xf).line(&l, tool, 0);
            let painted = |y: usize| (19..23).any(|x| c.px[y * 40 + x] != bg);
            assert!(painted(9), "tool {tool}: row 9 untouched");
            assert!(!painted(10), "tool {tool}: row 10 painted");
        }
    }

    /// MaskedEraser (22) writes where the target pixel's x + y is even.
    #[test]
    fn masked_eraser_parity_uses_the_grid() {
        let mut c = Canvas::new(40, 20, 0xff000000);
        c.grid = (1, 0);
        Renderer::new(&mut c, Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 }).line(&line(22, 0, &[(5.0, 10.0), (35.0, 10.0)]), 22, 0);
        let row: Vec<bool> = (10..30).map(|x| c.px[10 * 40 + x] == 0xffffffff).collect();
        assert!(row.iter().enumerate().all(|(i, &w)| w == ((i + 10 + 1 + 10) % 2 == 0)), "{row:?}");
    }

    /// A legacy Pencil sub-stroke that ends on its start, [a, b, a], gets the closing join
    /// (FUN_140b2c0f0), whose corners pair up exactly for one width: its triangles have no area
    /// and the legacy rasteriser paints nothing for them.
    #[test]
    fn closed_legacy_substroke_join_paints_nothing() {
        let p = |x, y| P { x, y, w: 20.0, a: [0.0, 0.0] };
        let mut t = Tess::new(Vary::Aa, Join::Bevel, Cap::Butt, 1.0);
        t.run_painter(&[p(50.0, 100.0), p(150.0, 60.0), p(50.0, 100.0)], 0.0);
        // Segment, bevel join, segment, closing join.
        assert_eq!(t.out.len(), 2 + 2 + 2 + 2);
        for (tri, _) in &t.out[6..] {
            let area = (tri[1].x - tri[0].x) * (tri[2].y - tri[0].y) - (tri[2].x - tri[0].x) * (tri[1].y - tri[0].y);
            assert_eq!(area, 0.0, "{tri:?}");
            raster_legacy(tri, 200, 200, |x, y| panic!("painted ({x}, {y})"));
        }
    }

    /// Pencil (1) at pressure 0 paints exactly where pencil<k>-light is 0, k from the point.
    #[test]
    fn pencil_grain_follows_the_light_mask() {
        let Some(m) = legacy_masks() else {
            eprintln!("skipping: no app images");
            return;
        };
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(200, 200, 0xffffffff);
        let pts = [(20.0, 100.0), (100.0, 100.0), (180.0, 100.0)];
        Renderer::new(&mut c, xf).line(&legacy(1, 0, None, &pts, 0, 160), 1, 0);
        let mask = &m[PENCIL_LIGHT][mask_pick(180.0, 100.0)];
        for y in 90..110 {
            for x in 40..160 {
                let want = if mask[(y & 63) * 64 + (x & 63)] == 0 { 0xff000000 } else { 0xffffffff };
                assert_eq!(c.px[y * 200 + x], want, "({x}, {y})");
            }
        }
    }

    /// Rows 16 to 24 of one column of a Ballpointv2 (15) line (10, 20.25) -> (40, 20.25) at
    /// S = 1, black on white: P0 pressure 0, P1 pressure 255 (lo, hi 0.9, 1.1), speed 0.
    fn ballpoint_column(w: [u16; 2], col: usize) -> Vec<u32> {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(60, 40, 0xffffffff);
        let mut l = line(15, 0, &[(10.0, 20.25), (40.0, 20.25)]);
        if let Some(Sub { v: Points::V2(p), .. }) = &mut l.points {
            (p[0].width, p[0].pressure, p[0].speed) = (w[0], 0, 0);
            (p[1].width, p[1].pressure, p[1].speed) = (w[1], 255, 0);
        }
        Renderer::new(&mut c, xf).line(&l, 15, 0);
        (16..25).map(|y| c.px[y * 60 + col]).collect()
    }

    /// Ballpointv2 fills a segment with its end point's r_aa (FillBallpointAA +0x704, set before
    /// the point is added, 0x140b333e9), not a radius interpolated along the segment. Column 20:
    /// the trapezoid's half width is 3.675 there, the ramp runs 1.625 to 2.375 (r_aa of P1), and
    /// every noise value is below lo 0.9, so the column depends on r_aa alone.
    #[test]
    fn ballpoint_segment_uses_end_point_r_aa() {
        let col = ballpoint_column([32, 16], 20);
        assert_eq!(
            col,
            [0xffffffff, 0xffffffff, 0xff2b2b2b, 0xff000000, 0xff000000, 0xff000000, 0xffd5d5d5, 0xffffffff, 0xffffffff],
            "{col:x?}"
        );
    }

    /// The mirror case: P1 is the wide one (r_aa 4.375, ramp from 3.625), so near P0 the
    /// trapezoid's edge (half width 2.5417 at column 12) lies inside the ramp: full coverage up
    /// to an aliased edge.
    #[test]
    fn ballpoint_wider_end_point_leaves_an_aliased_edge() {
        let col = ballpoint_column([16, 32], 12);
        assert_eq!(
            col,
            [0xffffffff, 0xffffffff, 0xff000000, 0xff000000, 0xff000000, 0xff000000, 0xff000000, 0xffffffff, 0xffffffff],
            "{col:x?}"
        );
    }

    fn qp(x: f32, y: f32, w: f32, a: [f32; 2]) -> P {
        P { x, y, w, a }
    }

    /// FUN_140b320f0's feed order: the segment b -> c and the join at b carry c's fill, the start
    /// cap P1's (it runs right after the first segment), the end cap the last fed point's, here a
    /// duplicate that the tessellator skips. Round joins and caps (r0 4: 2 cap steps; joint r 3,
    /// a right angle: 2 join steps; end r 2: n = 3, 1 step).
    #[test]
    fn quill_fill_state_follows_the_feed_order() {
        let mut t = Tess::new(Vary::WidthLength, Join::Round, Cap::Round, 1.0);
        let pts = [
            qp(10.0, 20.0, 8.0, [0.1, 0.2]),
            qp(30.0, 20.0, 6.0, [0.3, 0.4]),
            qp(30.0, 40.0, 4.0, [0.5, 0.6]),
            qp(30.0, 40.0, 10.0, [0.7, 0.8]),
        ];
        t.run(&pts, 0.0);
        let mut runs: Vec<(Fill, usize)> = Vec::new();
        for (_, f) in &t.out {
            match runs.last_mut() {
                Some((g, n)) if g == f => *n += 1,
                _ => runs.push((*f, 1)),
            }
        }
        assert_eq!(runs, [([0.3, 0.4, 3.0], 2 + 4), ([0.5, 0.6, 2.0], 4 + 2), ([0.7, 0.8, 5.0], 2)]);
        // The join's vertices carry P1's varyings: (len 20 x 0.01, +-r 3).
        for (tri, _) in &t.out[6..10] {
            for v in tri {
                assert_eq!((v.v[0], v.v[1].abs()), (20.0 * 0.01f32, 3.0), "{tri:?}");
            }
        }
    }

    /// v1 is +r on the minus corner P - r u (v+ = gen(len, r, +1.0) at 0x140b324ce), and the
    /// start cap gives v+ to the plus corner P0 + r0 u, the opposite of the segment.
    #[test]
    fn quill_v1_signs_follow_the_app() {
        let mut t = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
        t.run(&[qp(10.0, 20.0, 8.0, [0.0; 2]), qp(30.0, 20.0, 8.0, [0.0; 2])], 0.0);
        // u = (0, 1): the minus corner of P0 is (10, 16).
        let seg = t.out[0].0;
        assert_eq!((seg[0].x, seg[0].y, seg[0].v[1]), (10.0, 16.0, 4.0));
        assert_eq!((seg[2].x, seg[2].y, seg[2].v[1]), (10.0, 24.0, -4.0));
        let cap = t.out[2].0;
        assert_eq!((cap[0].x, cap[0].y, cap[0].v[1]), (10.0, 24.0, 4.0));
        assert_eq!(cap[2].v[1], -4.0);
        // r 4: n = 5, 2 steps; the cap sweeps backwards from P0, out to a flat tip.
        let xs: Vec<f32> = t.out[2..6].iter().flat_map(|(t, _)| t.map(|v| v.x)).collect();
        assert!(xs.iter().all(|&x| x <= 10.0 + 1e-4), "{xs:?}");
        let tip = xs.iter().fold(f32::MAX, |a, &b| a.min(b));
        assert!((tip - (10.0 - 4.0 * (2.0 * std::f32::consts::PI / 5.0).sin())).abs() < 1e-4, "{tip}");
    }

    /// The round join's steps are quads from rim to rim through the joint (FUN_140b3ac90 after
    /// its swap): (A_j-1, A_j, B_j) with A on the circle at +r and B = 2 b - A at -r.
    #[test]
    fn quill_round_join_crosses_the_joint() {
        let mut t = Tess::new(Vary::Aa, Join::Round, Cap::Butt, 1.0);
        t.run(&[qp(10.0, 20.0, 10.0, [0.0; 2]), qp(30.0, 20.0, 10.0, [0.0; 2]), qp(30.0, 40.0, 10.0, [0.0; 2])], 0.0);
        // Segment, join (r 5, a right angle: n = ceil(2.5) = 3 steps of two), segment.
        assert_eq!(t.out.len(), 2 + 6 + 2);
        for (k, (tri, _)) in t.out[2..8].iter().enumerate() {
            let (a, b) = if k % 2 == 0 { (tri[1], tri[2]) } else { (tri[1], tri[0]) };
            assert!(((a.x - 30.0).hypot(a.y - 20.0) - 5.0).abs() < 1e-4, "{tri:?}");
            assert!((a.x + b.x - 60.0).abs() < 1e-4 && (a.y + b.y - 40.0).abs() < 1e-4, "{tri:?}");
            assert_eq!((a.v[1], b.v[1]), (5.0, -5.0));
        }
    }

    /// FUN_140b23b70's round cap: n = ceil(f32(r pi) / pi) (so an exact r of 1 or 2 rounds up),
    /// max(1, n / 2) steps of pi / n per side. n odd leaves a flat tip; n = 1 gives two
    /// degenerate triangles.
    #[test]
    fn quill_round_cap_steps() {
        let end_cap = |w: f32| {
            let mut t = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
            t.run(&[qp(10.0, 20.0, w, [0.0; 2]), qp(30.0, 20.0, w, [0.0; 2])], 0.0);
            let n = t.out.len();
            t.out[n - (n - 2) / 2..].iter().map(|(t, _)| *t).collect::<Vec<_>>()
        };
        let reach = |tris: &[[V; 3]]| tris.iter().flatten().map(|v| v.x).fold(f32::MIN, f32::max) - 30.0;
        let area = |t: &[V; 3]| ((t[1].x - t[0].x) * (t[2].y - t[0].y) - (t[2].x - t[0].x) * (t[1].y - t[0].y)).abs();
        // r 0.75: n = 1, one step of pi.
        let c = end_cap(1.5);
        assert_eq!(c.len(), 2);
        assert!(c.iter().all(|t| area(t) < 1e-5), "{c:?}");
        // r 1: f32(pi) > pi, so n = 2: one step of pi / 2 reaching the tip.
        let c = end_cap(2.0);
        assert_eq!(c.len(), 2);
        assert!((reach(&c) - 1.0).abs() < 1e-5);
        // r 2: n = 3, one step of pi / 3: flat at r sin(pi / 3).
        let c = end_cap(4.0);
        assert_eq!(c.len(), 2);
        assert!((reach(&c) - 2.0 * (std::f32::consts::PI / 3.0).sin()).abs() < 1e-5);
        // r 4.375: n = 5, 2 steps.
        assert_eq!(end_cap(8.75).len(), 4);
    }

    /// A stroke that ends on its first point still has the start cap (FUN_140b2cb90 runs after
    /// the first segment); the finish adds the closing join instead of the end cap.
    #[test]
    fn quill_closed_stroke_keeps_its_start_cap() {
        let mut t = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
        let p = |x, y| qp(x, y, 8.0, [0.0; 2]);
        t.run(&[p(10.0, 20.0), p(30.0, 20.0), p(20.0, 40.0), p(10.0, 20.0)], 0.0);
        let cap = t.out[2].0;
        assert_eq!((cap[0].x, cap[0].y), (10.0, 24.0), "the start cap follows the first segment");
        let mut open = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
        open.run(&[p(10.0, 20.0), p(30.0, 20.0), p(20.0, 40.0), p(10.0, 21.0)], 0.0);
        assert_eq!(open.out[2].0[0].y, 24.0, "the same start cap");
        // The closed stroke ends with the join at P0: rim-to-rim quads on its circle.
        for v in &t.out.last().unwrap().0 {
            assert!(((v.x - 10.0).hypot(v.y - 20.0) - 4.0).abs() < 1e-4, "{v:?}");
        }
        // The open one ends with its end cap at (10, 21).
        for v in &open.out.last().unwrap().0 {
            assert!((v.x - 10.0).hypot(v.y - 21.0) < 4.0 + 1e-4, "{v:?}");
        }
    }

    /// Join byte +0 = 0 (the highlighters): one quad, A = (prev minus end, new minus start),
    /// B = (prev plus end, new plus start); B pointing against A, the emitter swaps its ends.
    #[test]
    fn quill_bevel_join_is_one_crossing_quad() {
        let mut t = Tess::new(Vary::Aa, Join::Bevel, Cap::Butt, 1.0);
        t.run(&[qp(10.0, 20.0, 10.0, [0.0; 2]), qp(30.0, 20.0, 10.0, [0.0; 2]), qp(30.0, 40.0, 10.0, [0.0; 2])], 0.0);
        assert_eq!(t.out.len(), 2 + 2 + 2);
        let corners = |k: usize| t.out[k].0.map(|v| (v.x, v.y, v.v[1]));
        assert_eq!(corners(2), [(30.0, 15.0, 5.0), (35.0, 20.0, 5.0), (25.0, 20.0, -5.0)]);
        assert_eq!(corners(3), [(25.0, 20.0, -5.0), (35.0, 20.0, 5.0), (30.0, 25.0, -5.0)]);
    }

    /// The square cap (Highlighter 5) pushes each edge on by half tessellator +4, the last fed
    /// point's width: P1's for the start cap, a trailing duplicate's for the end cap.
    #[test]
    fn quill_square_cap_takes_the_current_width() {
        let mut t = Tess::new(Vary::Aa, Join::Bevel, Cap::Square, 1.0);
        t.run(&[qp(10.0, 20.0, 4.0, [0.0; 2]), qp(30.0, 20.0, 4.0, [0.0; 2]), qp(30.0, 20.0, 10.0, [0.0; 2])], 0.0);
        assert_eq!(t.out.len(), 2 + 2 + 2);
        let corners = |k: usize| t.out[k].0.map(|v| (v.x, v.y, v.v[1]));
        // Start: side 1 is the plus corner (10, 22), with v+.
        assert_eq!(corners(2), [(10.0, 22.0, 2.0), (8.0, 22.0, 2.0), (10.0, 18.0, -2.0)]);
        assert_eq!(corners(3), [(10.0, 18.0, -2.0), (8.0, 22.0, 2.0), (8.0, 18.0, -2.0)]);
        // End: pushed by 10 / 2, the record's own width (4) only sets the varyings.
        assert_eq!(corners(4), [(30.0, 18.0, 2.0), (35.0, 18.0, 2.0), (30.0, 22.0, -2.0)]);
        assert_eq!(corners(5), [(30.0, 22.0, -2.0), (35.0, 18.0, 2.0), (35.0, 22.0, -2.0)]);
    }

    /// The app's ramp divides by r - (r - 0.75); for the radii a stroke can have (width_px is at
    /// least 0.75, so r at least 0.375) that is 0.75 bit for bit.
    #[test]
    fn edge_ramp_divisor_is_exactly_0_75() {
        let mut r = 0.375f32;
        while r < 4096.0 {
            assert_eq!(r - (r - 0.75), 0.75, "r = {r}");
            for k in 0..8 {
                let d = r - 0.75 + 0.75 * k as f32 / 7.0;
                assert_eq!(edge_t(d, r), if d > r { 1.0 } else { ((d - (r - 0.75)) / 0.75).max(0.0) }, "r {r} d {d}");
            }
            r = r * 1.0371 + 0.001;
        }
    }

    /// FUN_140b326a0 bakes the generator's threshold into each record (FUN_140b2cd60 reads it
    /// when the point is added): a segment's P(k-1) corners carry P(k-1)'s, its Pk corners
    /// Pk's, the join at P(k-1) P(k-1)'s, each cap its point's. v1 = r side 1.5, v3 = 1.5 r.
    #[test]
    fn pencil_threshold_rides_each_record() {
        let mut t = Tess::new(Vary::ThresholdAndWidth, Join::Round, Cap::Round, 1.0);
        t.run(&[qp(10.0, 20.0, 8.0, [40.0, 0.0]), qp(30.0, 20.0, 8.0, [120.0, 0.0]), qp(30.0, 40.0, 8.0, [200.0, 0.0])], 0.0);
        let th = |k: usize| t.out[k].0.map(|v| v.v[2]);
        // Segment P0 -> P1: (m0, m1, p0), (p0, m1, p1).
        assert_eq!(th(0), [40.0, 120.0, 40.0]);
        assert_eq!(th(1), [40.0, 120.0, 120.0]);
        assert_eq!(t.out[0].0.map(|v| (v.v[1], v.v[3])), [(6.0, 6.0), (6.0, 6.0), (-6.0, 6.0)]);
        // Start cap (r 4: n = 5, 2 steps): P0's.
        assert!(t.out[2..6].iter().all(|(tri, _)| tri.iter().all(|v| v.v[2] == 40.0)));
        // Join at P1 (r 4, a right angle: f32(r turn) / pi rounds up past 2, so 3 steps), then
        // the segment P1 -> P2 and the end cap (2 steps).
        let j = t.out.len() - 2 - 4 - 2 - 4;
        assert_eq!(j, 6);
        assert!(t.out[6..6 + j].iter().all(|(tri, _)| tri.iter().all(|v| v.v[2] == 120.0)));
        assert_eq!(th(6 + j), [120.0, 200.0, 120.0]);
        // End cap: P2's.
        assert!(t.out[8 + j..].iter().all(|(tri, _)| tri.iter().all(|v| v.v[2] == 200.0)));
    }

    /// The pixel effect: a Pencilv2 (14) segment from pressure 0 (T 35) to 255 (T 200) fills
    /// little grain near its start and most of it near its end, where a threshold taken from
    /// the end point alone would fill both alike.
    #[test]
    fn pencil_threshold_ramps_along_a_segment() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(240, 40, 0xffffffff);
        let mut l = line(14, 0, &[(10.0, 20.0), (230.0, 20.0)]);
        if let Some(Sub { v: Points::V2(p), .. }) = &mut l.points {
            (p[0].pressure, p[1].pressure) = (0, 255);
            p.iter_mut().for_each(|q| q.width = 40);
        }
        Renderer::new(&mut c, xf).line(&l, 14, 0);
        let count = |x0: usize, x1: usize| (14..27).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| c.px[y * 240 + x] != 0xffffffff).count();
        let (near_start, near_end) = (count(12, 52), count(188, 228));
        assert!(near_start * 3 < near_end, "{near_start} vs {near_end}");
    }

    /// ShadingMarker (23) fills with the fill object's base and pres as they stand when a
    /// triangle is emitted: the start cap, emitted while P1 is added, takes P1's (m 255 here),
    /// not P0's (0.3 x 0 + 0.8: 204). Black on white, speed 50 (base 0.8).
    #[test]
    fn shader_start_cap_takes_the_second_point_state() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(80, 40, 0xffffffff);
        let mut l = line(23, 0, &[(20.0, 20.0), (60.0, 20.0)]);
        if let Some(Sub { v: Points::V2(p), .. }) = &mut l.points {
            (p[0].pressure, p[1].pressure) = (0, 255);
            p.iter_mut().for_each(|q| (q.width, q.speed) = (40, 200));
        }
        Renderer::new(&mut c, xf).line(&l, 23, 0);
        // m 255 masked by the dither (FUN_140b055e0), black on white: grey 255 - m.
        for x in [16usize, 40] {
            let m = 255 & (dither(x as i64, 20) | 0xf0);
            assert_eq!(c.px[20 * 80 + x], 0xff000000 | (255 - m) * 0x010101, "x {x}");
        }
    }

    /// P[((x & 255) + P[y & 255]], the 512-byte table at 0x140e8e1d0 indexed straight.
    fn dither(x: i64, y: i64) -> u32 {
        let p2: Vec<u8> = PERM.iter().chain(PERM.iter()).copied().collect();
        p2[(x & 255) as usize + p2[(y & 255) as usize] as usize] as u32
    }

    /// ShadingMarker's dithered composites (FUN_140b055e0 multiply, FUN_140b051a0 add): every
    /// painted pixel's coverage is masked with the permutation at its target-image pixel, so the
    /// canvas grid moves the pattern. Black on white multiplies to grey 255 - m; a grey whose
    /// channels equal its alpha (0x40404040) adds min(255, dst + 0x40 m / 255) to every channel.
    #[test]
    fn shader_composites_dither_at_the_target_pixel() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut l = line(23, 0, &[(10.0, 10.0), (50.0, 10.0)]);
        if let Some(Sub { v: Points::V2(p), .. }) = &mut l.points {
            p.iter_mut().for_each(|q| (q.width, q.speed, q.pressure) = (24, 200, 255));
        }
        for grid in [(0, 0), (3, -7), (1021, 300)] {
            // Colour 9 takes the line's ARGB; 0x40ffffff premultiplies to 0x40404040.
            for (argb, bg) in [(0xff000000u32, 0xffffffffu32), (0x40ffffff, 0xff808020)] {
                let mut c = Canvas::new(60, 20, bg);
                c.grid = grid;
                l.argb = Some(argb);
                Renderer::new(&mut c, xf).line(&l, 23, 9);
                let mut painted = 0;
                for y in 0..20 {
                    for x in 0..60 {
                        let got = c.px[y * 60 + x];
                        if got == bg {
                            continue;
                        }
                        painted += 1;
                        let m = 255 & (dither(x as i64 + grid.0, y as i64 + grid.1) | 0xf0);
                        let want = if argb == 0xff000000 {
                            0xff000000 | (255 - m) * 0x010101
                        } else {
                            let ch = |sh: u32| (((bg >> sh) & 0xff) + 0x40 * m / 255).min(255) << sh;
                            ch(24) | ch(16) | ch(8) | ch(0)
                        };
                        assert_eq!(got, want, "{argb:x} grid {grid:?} at ({x}, {y})");
                    }
                }
                assert!(painted > 100, "{painted}");
            }
        }
    }

    /// FUN_140b2bdd0: the painters start at the last of the points equal to the first.
    #[test]
    fn painter_start_skips_leading_repeats() {
        let pts = |v: &[(f32, f32)]| v.iter().map(|&(x, y)| Point { x, y, speed: 0, width: 0, direction: 0, pressure: 0 }).collect::<Vec<_>>();
        assert_eq!(painter_start(&pts(&[(1.0, 1.0), (1.0, 1.0), (1.0, 1.0), (2.0, 1.0)])), Some(2));
        assert_eq!(painter_start(&pts(&[(1.0, 1.0), (1.0, 2.0)])), Some(0));
        assert_eq!(painter_start(&pts(&[(1.0, 1.0), (1.0, 1.0)])), None);
        assert_eq!(painter_start(&pts(&[(1.0, 1.0)])), None);
        assert_eq!(painter_start(&[]), None);
    }

    /// FUN_140b31390's varyings at S = 3: (len lf, wf r side, T, wf r) with lf = 0.02f / 3 and
    /// wf = 1.5f / 3 as f32, the running length starting at S x starting length; T is each
    /// point's own (tessellator +0x50 when it was added).
    #[test]
    fn legacy_v2_varyings_follow_the_app() {
        let s = 3.0f32;
        let (lf, wf) = (0.02f32 / s, 1.5f32 / s);
        let mut t = Tess::new(Vary::Legacy, Join::Round, Cap::Round, s);
        t.run_painter(&[qp(10.0, 20.0, 6.0, [255.0, 0.0]), qp(40.0, 20.0, 10.0, [153.0, 0.0])], 7.5);
        let seg = t.out[0].0;
        assert_eq!(seg[0].v, [7.5 * lf, wf * 3.0, 255.0, wf * 3.0], "P0's minus corner");
        assert_eq!(seg[1].v, [(30.0 + 7.5) * lf, wf * 5.0, 153.0, wf * 5.0], "P1's minus corner");
        assert_eq!(seg[2].v, [7.5 * lf, -(wf * 3.0), 255.0, wf * 3.0], "P0's plus corner");
    }

    /// The painters (Markerv2, Paintbrushv2, Eraser, the legacy painters) draw no start cap
    /// until the finish (FUN_140b2be80: start cap FUN_140b2ca20, then end cap FUN_140b2c760), and
    /// a closed stroke gets the closing join and no caps at all.
    #[test]
    fn painter_caps_wait_for_the_finish() {
        let p = |x, y| qp(x, y, 8.0, [0.0; 2]);
        let mut t = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
        t.run_painter(&[p(10.0, 20.0), p(30.0, 20.0), p(30.0, 40.0)], 0.0);
        // Segment, join (3 steps, as above), segment, start cap (n 5: 2 steps), end cap.
        assert_eq!(t.out.len(), 2 + 6 + 2 + 4 + 4);
        assert_eq!((t.out[0].0[0].x, t.out[0].0[0].y), (10.0, 16.0), "the first segment comes first");
        assert_eq!((t.out[10].0[0].x, t.out[10].0[0].y), (10.0, 24.0), "the start cap after the last segment");
        let mut closed = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
        closed.run_painter(&[p(10.0, 20.0), p(30.0, 20.0), p(20.0, 40.0), p(10.0, 20.0)], 0.0);
        let mut pipe = Tess::new(Vary::Aa, Join::Round, Cap::Round, 1.0);
        pipe.run(&[p(10.0, 20.0), p(30.0, 20.0), p(20.0, 40.0), p(10.0, 20.0)], 0.0);
        assert_eq!(pipe.out.len() - closed.out.len(), 4, "only the pipeline keeps its start cap");
        for v in &closed.out.last().unwrap().0 {
            assert!(((v.x - 10.0).hypot(v.y - 20.0) - 4.0).abs() < 1e-4, "{v:?}");
        }
    }

    #[test]
    fn palette_lookup_follows_the_app() {
        assert_eq!(line_color(5, 0, 0), 0xffffed75);
        assert_eq!(line_color(18, 0, 0), 0xffffed75);
        assert_eq!(line_color(17, 0, 0), 0xff000000);
        assert_eq!(line_color(17, 6, 0), 0xff304ae0);
        assert_eq!(line_color(17, 9, 0xff123456), 0xff123456);
        assert_eq!(line_color(17, 17, 0x12345678), 0xff000000);
        assert_eq!(premul(0x40ffffff), 0x40404040);
    }

    #[test]
    fn a_fineliner_stroke_is_black_in_the_middle_and_white_outside() {
        let mut c = Canvas::new(100, 100, 0xffffffff);
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut r = Renderer::new(&mut c, xf);
        // width 16 -> 16 * 0.25 + 0.75 = 4.75 px wide.
        r.line(&line(17, 0, &[(10.0, 50.0), (90.0, 50.0)]), 17, 0);
        assert_eq!(c.px[50 * 100 + 50], 0xff000000);
        assert_eq!(c.px[40 * 100 + 50], 0xffffffff);
        // A single point draws nothing.
        let mut c2 = Canvas::new(20, 20, 0xffffffff);
        Renderer::new(&mut c2, xf).line(&line(17, 0, &[(10.0, 10.0)]), 17, 0);
        assert!(c2.px.iter().all(|&p| p == 0xffffffff));
    }

    #[test]
    fn highlighter_passes_in_one_batch_do_not_stack() {
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(100, 100, 0xffffffff);
        let mut r = Renderer::new(&mut c, xf);
        let l = line(18, 3, &[(10.0, 50.0), (90.0, 50.0)]);
        r.line(&l, 18, 3);
        let once = r.canvas.px[50 * 100 + 50];
        r.line(&l, 18, 3);
        assert_eq!(r.canvas.px[50 * 100 + 50], once);
        assert_eq!(once & 0xffffff, 0xffed75);
    }
}
