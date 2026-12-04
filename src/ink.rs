//! Ink rasteriser: the app's stroke renderer as traced in docs/traces/ink-rendering.md
//! (sections 2 to 5; section numbers below refer to that file). One `Canvas` is one RGB32 tile
//! in the app; strokes are drawn into it with the scene-to-pixel transform `Xform`.
//!
//! Exact where the trace is: palette, which tool takes which pipeline, widths, joins and caps,
//! the coverage ramps, the noise textures and the blends. Looks-only approximations are marked
//! APPROX with what the app does instead; docs/app/document.md lists them as open.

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

/// Edge coverage of the antialiased fills: d = |v1|, r = half width in pixels.
fn edge_t(d: f32, r: f32) -> f32 {
    if d < r - 0.75 {
        0.0
    } else if d > r {
        1.0
    } else {
        (d - (r - 0.75)) / 0.75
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

/// The legacy rasteriser FUN_140b1f130 (section 4.8): vertices sorted by y, rows from
/// floor(y0) + 0.5 (or 1.5 when the fraction is above 0.5), edges stepped per row in f32 with
/// +0.5 folded in, columns [(int)xl, (int)xr). Calls `f(x, y)`.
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

/// A tessellated vertex: pixel position, the four varyings (section 3, "Varyings") and the
/// half width r (FillBallpointAA keeps r_aa per point, rasteriser +0x704).
#[derive(Clone, Copy, Debug)]
struct V {
    x: f32,
    y: f32,
    v: [f32; 5],
}

/// One fed point: pixel position, pixel width and the per-point values the fill reads.
#[derive(Clone, Copy)]
struct P {
    x: f32,
    y: f32,
    w: f32,
    /// Pencil: threshold. Ballpoint: lo, hi. Shader: m. Legacy: T.
    a: [f32; 2],
}

/// How the varyings are generated from (arc length, half width, side, point values).
#[derive(Clone, Copy, PartialEq)]
enum Vary {
    /// VaryingGenerator_AA: (r, r side).
    Aa,
    /// VaryingGenerator_WidthLength (0.01 / S, 1): (len 0.01 / S, r side), plus lo, hi.
    WidthLength,
    /// VaryingGenerator_ThresholdAndWidth (0.02, 1.5): (len 0.02, 1.5 r side, threshold, 1.5 r).
    ThresholdAndWidth,
    /// Legacy tessellator: (len 0.02 / S, 1.5 / S r side, T, 1.5 / S r).
    Legacy,
    /// VaryingGenerator_WidthLength (1 / first width, 0) for the ants: (len f0, 0).
    Ants { f0: f32 },
}

struct Tess {
    vary: Vary,
    join: Join,
    cap: Cap,
    s: f32,
    out: Vec<[V; 3]>,
    /// A stroke ending on its first point gets a join there. The legacy finish's closing join
    /// (FUN_140b2c0f0) runs between the same edges and is exactly degenerate for one width, so
    /// the legacy painters leave it out.
    close: bool,
}

impl Tess {
    fn vert(&self, x: f32, y: f32, len: f32, r: f32, side: f32, a: [f32; 2]) -> V {
        let s = self.s;
        let v = match self.vary {
            Vary::Aa => [r, r * side, a[0], a[1], r],
            Vary::WidthLength => [len * 0.01 / s, r * side, a[0], a[1], r],
            Vary::ThresholdAndWidth => [len * 0.02, 1.5 * r * side, a[0], 1.5 * r, r],
            Vary::Legacy => [len * 0.02 / s, 1.5 / s * r * side, a[0], 1.5 / s * r, r],
            Vary::Ants { f0 } => [len * f0, 0.0, 0.0, 0.0, r],
        };
        V { x, y, v }
    }

    /// Triangles for a polyline (section 3). `len0` is S x starting length.
    fn run(&mut self, pts: &[P], len0: f32) {
        let mut p: Vec<P> = Vec::with_capacity(pts.len());
        for q in pts {
            if p.last().is_some_and(|l: &P| l.x == q.x && l.y == q.y) {
                continue;
            }
            p.push(*q);
        }
        if p.len() < 2 {
            return;
        }
        let closed = p.len() > 2 && p[0].x == p[p.len() - 1].x && p[0].y == p[p.len() - 1].y;
        let mut len = len0;
        let mut lens = vec![len0];
        for i in 1..p.len() {
            len += ((p[i].x - p[i - 1].x).hypot(p[i].y - p[i - 1].y)).max(0.0);
            lens.push(len);
        }
        for i in 1..p.len() {
            let (a, b) = (p[i - 1], p[i]);
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let l = dx.hypot(dy);
            let (ux, uy) = (-dy / l, dx / l);
            let (ra, rb) = (a.w / 2.0, b.w / 2.0);
            // A segment carries its end point's values (FillBallpointAA is set before the add).
            let am = self.vert(a.x - ra * ux, a.y - ra * uy, lens[i - 1], ra, -1.0, b.a);
            let ap = self.vert(a.x + ra * ux, a.y + ra * uy, lens[i - 1], ra, 1.0, b.a);
            let bm = self.vert(b.x - rb * ux, b.y - rb * uy, lens[i], rb, -1.0, b.a);
            let bp = self.vert(b.x + rb * ux, b.y + rb * uy, lens[i], rb, 1.0, b.a);
            self.out.push([am, bm, ap]);
            self.out.push([ap, bm, bp]);
            if i + 1 < p.len() {
                self.join(a, b, p[i + 1], lens[i]);
            }
        }
        if closed {
            if self.close {
                self.join(p[p.len() - 2], p[0], p[1], lens[0]);
            }
        } else if p[0].w > 0.0 {
            self.cap(p[1], p[0], lens[0], true);
            self.cap(p[p.len() - 2], p[p.len() - 1], lens[p.len() - 1], false);
        }
    }

    /// Join at b between segments a->b and b->c.
    fn join(&mut self, a: P, b: P, c: P, len: f32) {
        let r = b.w / 2.0;
        let n1 = (-(b.y - a.y), b.x - a.x);
        let n2 = (-(c.y - b.y), c.x - b.x);
        let a1 = n1.1.atan2(n1.0);
        let a2 = n2.1.atan2(n2.0);
        let mut turn = a2 - a1;
        while turn > std::f32::consts::PI {
            turn -= 2.0 * std::f32::consts::PI;
        }
        while turn < -std::f32::consts::PI {
            turn += 2.0 * std::f32::consts::PI;
        }
        let centre = self.vert(b.x, b.y, len, r, 0.0, b.a);
        // The outer side of the turn is the one the edges open on.
        let side = if turn > 0.0 { -1.0 } else { 1.0 };
        let base = if side > 0.0 { a1 } else { a1 + std::f32::consts::PI };
        let rim = |t: &Tess, ang: f32| t.vert(b.x + r * ang.cos(), b.y + r * ang.sin(), len, r, 1.0, b.a);
        let fan = self.join == Join::Round && turn.abs() >= 0.1 * std::f32::consts::PI;
        let n = if fan { ((r * turn.abs() / std::f32::consts::PI).ceil() as i32).clamp(1, 30) } else { 1 };
        let _ = side;
        for k in 0..n {
            let t0 = base + turn * k as f32 / n as f32;
            let t1 = base + turn * (k + 1) as f32 / n as f32;
            let tri = [centre, rim(self, t0), rim(self, t1)];
            self.out.push(tri);
        }
    }

    /// Cap at `end`, the segment coming from `from`.
    fn cap(&mut self, from: P, end: P, len: f32, start: bool) {
        let r = end.w / 2.0;
        if r <= 0.0 || self.cap == Cap::Butt {
            return;
        }
        let (dx, dy) = (end.x - from.x, end.y - from.y);
        let l = dx.hypot(dy);
        let (tx, ty) = (dx / l, dy / l);
        let (ux, uy) = (-ty, tx);
        let _ = start;
        match self.cap {
            Cap::Square => {
                let m = self.vert(end.x - r * ux, end.y - r * uy, len, r, -1.0, end.a);
                let p = self.vert(end.x + r * ux, end.y + r * uy, len, r, 1.0, end.a);
                let m2 = self.vert(end.x - r * ux + r * tx, end.y - r * uy + r * ty, len, r, -1.0, end.a);
                let p2 = self.vert(end.x + r * ux + r * tx, end.y + r * uy + r * ty, len, r, 1.0, end.a);
                self.out.push([m, m2, p]);
                self.out.push([p, m2, p2]);
            }
            Cap::Round => {
                let n = ((r.ceil() as i32).min(30) / 2).max(1) * 2;
                let centre = self.vert(end.x, end.y, len, r, 0.0, end.a);
                let a0 = uy.atan2(ux);
                for k in 0..n {
                    // Half disc from +u through +t to -u.
                    let t0 = a0 - std::f32::consts::PI * k as f32 / n as f32;
                    let t1 = a0 - std::f32::consts::PI * (k + 1) as f32 / n as f32;
                    let rim = |t: f32| self.vert(end.x + r * t.cos(), end.y + r * t.sin(), len, r, 1.0, end.a);
                    let tri = [centre, rim(t0), rim(t1)];
                    self.out.push(tri);
                }
            }
            Cap::Butt => {}
        }
    }
}

/// Scan-converts a triangle (FUN_140b1c520): rows at pixel centres, columns
/// (int)(xl + 0.5) to (int)(xr - 0.5), varyings interpolated linearly. Calls `f(x, y, v)`.
fn raster(t: &[V; 3], w: usize, h: usize, mut f: impl FnMut(usize, usize, [f32; 5])) {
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
                    let mut v = [0.0; 5];
                    for k in 0..5 {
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
        let mut t = Tess { vary, join, cap, s, out: Vec::new(), close: true };
        t.run(&pts, s * line.starting_length.unwrap_or(0.0));
        let (w, h) = (self.canvas.w, self.canvas.h);
        let origin = self.xf.map(0.0, 0.0);
        match pipe {
            Pipe::Shader => {
                // Accumulate the per-pixel max, composite at the stroke's end (section 4.5).
                let mut acc: std::collections::HashMap<usize, u8> = Default::default();
                for tri in &t.out {
                    raster(tri, w, h, |x, y, v| {
                        let m = (v[2].min(1.0) * 255.0) as i32 as u8;
                        let e = acc.entry(y * w + x).or_insert(0);
                        *e = (*e).max(m);
                    });
                }
                let normal = std::env::var_os("SHADING_NORMAL_BLEND").is_some_and(|v| !v.is_empty());
                for (i, m) in acc {
                    let dst = &mut self.canvas.px[i];
                    let d = *dst;
                    let da = d >> 24;
                    let mut m = m as u32;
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
            _ => {
                let grid = self.canvas.grid;
                let px = &mut self.canvas.px;
                let snapshot = self.snapshot.as_deref();
                let cov = &mut self.cov;
                for tri in &t.out {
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
                                let n = noise(v[0], v[1] / s) as f32 / 255.0;
                                let (lo, hi) = (v[2], v[3]);
                                let t1 = if n < lo { 0.0 } else if n > hi { 1.0 } else { (n - lo) / (hi - lo) };
                                let t2 = edge_t(v[1].abs(), v[4]);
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
                            Pipe::MaskedEraser => {
                                if (x as i64 + grid.0 + y as i64 + grid.1) & 1 == 0 {
                                    px[i] = 0xffffffff;
                                }
                            }
                            Pipe::Eraser => {
                                px[i] = snapshot.map(|s| s[i]).unwrap_or(0xffffffff);
                            }
                            Pipe::Shader | Pipe::Ants | Pipe::Legacy(_) | Pipe::None => {}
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
            WARNED.call_once(|| log::warn!("no app images (run scripts/extract.sh or set RMCLIENT_APP_RESOURCES): legacy pen strokes are not drawn"));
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
            let mut t = Tess { vary: Vary::Aa, join: Join::Bevel, cap, s, out: Vec::new(), close: false };
            t.run(&pts, 0.0);
            let grid = self.canvas.grid;
            let px = &mut self.canvas.px;
            for tri in &t.out {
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
        let mut t = Tess { vary: Vary::Ants { f0 }, join: Join::Round, cap: Cap::Round, s, out: Vec::new(), close: true };
        t.run(&pts, s * line.starting_length.unwrap_or(0.0));
        let (w, h) = (self.canvas.w, self.canvas.h);
        let mut done = vec![false; w * h];
        let px = &mut self.canvas.px;
        for tri in &t.out {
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
            Pipe::Pencil => [35.0 + 165.0 * q.pressure as f32 / 255.0, 0.0],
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
                [0.0, p * 0.3 + base]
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
        // The shader's value rides in varying 2 (Vary::Aa puts a[0], a[1] in v2, v3).
        let a = if pipe == Pipe::Shader { [a[1], 0.0] } else { a };
        P { x: x as f32, y: y as f32, w, a }
    }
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

    /// MaskedEraser (22) writes where the target pixel's x + y is even.
    #[test]
    fn masked_eraser_parity_uses_the_grid() {
        let mut c = Canvas::new(40, 20, 0xff000000);
        c.grid = (1, 0);
        Renderer::new(&mut c, Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 }).line(&line(22, 0, &[(5.0, 10.0), (35.0, 10.0)]), 22, 0);
        let row: Vec<bool> = (10..30).map(|x| c.px[10 * 40 + x] == 0xffffffff).collect();
        assert!(row.iter().enumerate().all(|(i, &w)| w == ((i + 10 + 1 + 10) % 2 == 0)), "{row:?}");
    }

    /// A legacy Pencil sub-stroke that ends on its start draws no closing join: [a, b, a] paints
    /// what the two segments paint.
    #[test]
    fn closed_legacy_substroke_adds_nothing() {
        if legacy_masks().is_none() {
            eprintln!("skipping: no app images");
            return;
        }
        let xf = Xform { m11: 1.0, m22: 1.0, dx: 0.0, dy: 0.0 };
        let mut c = Canvas::new(200, 200, 0xffffffff);
        Renderer::new(&mut c, xf).line(&legacy(1, 0, None, &[(50.0, 100.0), (150.0, 60.0), (50.0, 100.0)], 255, 80), 1, 0);
        let mut t = Tess { vary: Vary::Aa, join: Join::Bevel, cap: Cap::Butt, s: 1.0, out: Vec::new(), close: false };
        let p = |x, y| P { x, y, w: 20.0, a: [0.0, 0.0] };
        t.run(&[p(50.0, 100.0), p(150.0, 60.0), p(50.0, 100.0)], 0.0);
        let open = t.out.len();
        t.close = true;
        t.out.clear();
        t.run(&[p(50.0, 100.0), p(150.0, 60.0), p(50.0, 100.0)], 0.0);
        assert!(t.out.len() > open, "the pipeline stroke closes with a join");
        assert!(c.px.iter().any(|&p| p != 0xffffffff));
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
