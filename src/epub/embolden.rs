//! DirectWrite's bold simulation as the Wine oracle draws it: proton-wine dlls/dwrite/
//! freetype.c:425-431 emboldens the hinted outline with FT_Outline_EmboldenXY(outline,
//! FT_MulDiv(emsize, 64, 24), 0), x only, before the glyph is rasterised or returned as an
//! outline. The arithmetic below is FreeType 2.14.2's (src/base/ftoutln.c FT_Outline_EmboldenXY
//! and FT_Outline_Get_Orientation, src/base/ftcalc.c FT_Vector_NormLen, FT_MulFix, FT_MulDiv;
//! the version the system libfreetype6 that Wine loads is), ported under the FreeType Project
//! License. Windows most likely draws the variable font's real Bold instance instead
//! (docs/epub-port.md section 2.1); this follows the layout, which is Wine's (fontdb.rs
//! Platform::Wine).
//!
//! FreeType moves the outline's own points, off-curve controls included. skrifa gives the hinted
//! outline only as a path, with an on-curve point inserted between two quadratic controls, so
//! the points are rebuilt from it: an on-curve point that sits exactly at the 26.6 midpoint of
//! the controls on either side, (a + b) / 2 truncated as FreeType and skrifa compute it, is
//! taken as implied. APPROX: a real point at exactly that spot is dropped too, and then moves
//! as a midpoint does rather than along its own bisector.

/// A raw outline in 26.6 pixels, y up: each point with its kind, and each contour's last index.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Outline {
    pub points: Vec<(i64, i64)>,
    pub tags: Vec<Tag>,
    pub contours: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tag {
    On,
    Conic,
    Cubic,
}

/// Collects skrifa's path (pixels, y up) into raw points.
#[derive(Default)]
pub struct RawPen {
    pub outline: Outline,
    start: usize,
}

fn fx(v: f32) -> i64 {
    (f64::from(v) * 64.0).round() as i64
}

impl RawPen {
    fn push(&mut self, x: f32, y: f32, t: Tag) {
        self.outline.points.push((fx(x), fx(y)));
        self.outline.tags.push(t);
    }

    /// The outline with the implied midpoints taken out again.
    pub fn finish(self) -> Outline {
        let o = self.outline;
        let mut out = Outline::default();
        let mut first = 0;
        for &last in &o.contours {
            let n = last + 1 - first;
            let at = |i: usize| first + i % n;
            for i in 0..n {
                let (p, t) = (o.points[at(i)], o.tags[at(i)]);
                if t == Tag::On && n > 2 {
                    let (a, b) = (at(i + n - 1), at(i + 1));
                    if o.tags[a] == Tag::Conic && o.tags[b] == Tag::Conic {
                        let m = ((o.points[a].0 + o.points[b].0) / 2, (o.points[a].1 + o.points[b].1) / 2);
                        if m == p {
                            continue;
                        }
                    }
                }
                out.points.push(p);
                out.tags.push(t);
            }
            if out.points.len() > out.contours.last().map_or(0, |&l| l + 1) {
                out.contours.push(out.points.len() - 1);
            }
            first = last + 1;
        }
        out
    }
}

impl skrifa::outline::OutlinePen for RawPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.outline.points.len();
        self.push(x, y, Tag::On);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.push(x, y, Tag::On);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.push(cx0, cy0, Tag::Conic);
        self.push(x, y, Tag::On);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.push(cx0, cy0, Tag::Cubic);
        self.push(cx1, cy1, Tag::Cubic);
        self.push(x, y, Tag::On);
    }
    fn close(&mut self) {
        let o = &mut self.outline;
        // The path returns to its start; the outline does not repeat it.
        if o.points.len() > self.start + 1 && o.points.last() == o.points.get(self.start) && o.tags.last() == Some(&Tag::On) {
            o.points.pop();
            o.tags.pop();
        }
        if o.points.len() > self.start {
            o.contours.push(o.points.len() - 1);
        }
    }
}

fn mul_fix(a: i64, b: i64) -> i64 {
    let ab = a.wrapping_mul(b);
    ab.wrapping_add(0x8000 + (ab >> 63)) >> 16
}

fn mul_div(a: i64, b: i64, c: i64) -> i64 {
    let s = a.signum() * b.signum() * c.signum();
    let (a, b, c) = (a.unsigned_abs(), b.unsigned_abs(), c.unsigned_abs());
    let d = if c > 0 { (a * b + (c >> 1)) / c } else { 0x7FFF_FFFF } as i64;
    if s < 0 { d.wrapping_neg() } else { d }
}

/// FT_Vector_NormLen: normalises `v` to 16.16 and returns its length.
fn norm_len(v: &mut (i64, i64)) -> i64 {
    let (x_, y_) = (v.0 as i32, v.1 as i32);
    let (mut x, sx) = if x_ < 0 { (0u32.wrapping_sub(x_ as u32), -1i64) } else { (x_ as u32, 1) };
    let (mut y, sy) = if y_ < 0 { (0u32.wrapping_sub(y_ as u32), -1i64) } else { (y_ as u32, 1) };
    if x == 0 {
        if y > 0 {
            v.1 = sy * 0x10000;
        }
        return i64::from(y);
    } else if y == 0 {
        if x > 0 {
            v.0 = sx * 0x10000;
        }
        return i64::from(x);
    }
    let est = |x: u32, y: u32| if x > y { x.wrapping_add(y >> 1) } else { y.wrapping_add(x >> 1) };
    let mut l = est(x, y);
    let mut shift = 31 - (31 - l.leading_zeros() as i32);
    shift -= 15 + i32::from(l >= (0xAAAA_AAAAu32 >> shift));
    if shift > 0 {
        x <<= shift;
        y <<= shift;
        l = est(x, y);
    } else {
        x >>= -shift;
        y >>= -shift;
        l >>= -shift;
    }
    let mut b: i32 = 0x10000 - l as i32;
    let (xi, yi) = (x as i32, y as i32);
    let (mut u, mut w);
    loop {
        u = xi.wrapping_add(xi.wrapping_mul(b) >> 16) as u32;
        w = yi.wrapping_add(yi.wrapping_mul(b) >> 16) as u32;
        let mut z = (u.wrapping_mul(u).wrapping_add(w.wrapping_mul(w)) as i32).wrapping_neg() / 0x200;
        z = z.wrapping_mul((0x10000 + b) >> 8) / 0x10000;
        b += z;
        if z <= 0 {
            break;
        }
    }
    v.0 = if sx < 0 { -i64::from(u) } else { i64::from(u) };
    v.1 = if sy < 0 { -i64::from(w) } else { i64::from(w) };
    let mut l = (0x10000i32.wrapping_add((u.wrapping_mul(x).wrapping_add(w.wrapping_mul(y)) as i32) / 0x10000)) as u32;
    if shift > 0 {
        l = (l + (1 << (shift - 1))) >> shift;
    } else {
        l <<= -shift;
    }
    i64::from(l)
}

#[derive(PartialEq)]
enum Orientation {
    TrueType,
    PostScript,
    None,
}

fn orientation(o: &Outline) -> Orientation {
    if o.points.is_empty() {
        return Orientation::TrueType;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for &(x, y) in &o.points {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    if x0 == x1 || y0 == y1 {
        return Orientation::None;
    }
    if x0 < -0x100_0000 || y0 < -0x100_0000 || x1 > 0x100_0000 || y1 > 0x100_0000 {
        return Orientation::None;
    }
    let msb = |v: u32| 31 - v.leading_zeros() as i32;
    let xshift = (msb((x1.unsigned_abs() | x0.unsigned_abs()) as u32) - 14).max(0);
    let yshift = (msb((y1 - y0) as u32) - 14).max(0);
    let mut area: i64 = 0;
    let mut first = 0;
    for &last in &o.contours {
        let mut prev = (o.points[last].0 >> xshift, o.points[last].1 >> yshift);
        for p in &o.points[first..=last] {
            let cur = (p.0 >> xshift, p.1 >> yshift);
            area = area.wrapping_add((cur.1 - prev.1).wrapping_mul(cur.0 + prev.0));
            prev = cur;
        }
        first = last + 1;
    }
    match area.cmp(&0) {
        std::cmp::Ordering::Greater => Orientation::PostScript,
        std::cmp::Ordering::Less => Orientation::TrueType,
        std::cmp::Ordering::Equal => Orientation::None,
    }
}

/// FT_Outline_EmboldenXY.
pub fn embolden_xy(o: &mut Outline, xstrength: i64, ystrength: i64) {
    let (xs, ys) = (xstrength / 2, ystrength / 2);
    if xs == 0 && ys == 0 {
        return;
    }
    let orient = orientation(o);
    if orient == Orientation::None {
        return;
    }
    let tt = orient == Orientation::TrueType;
    let pts = &mut o.points;
    let mut first = 0usize;
    for &last in &o.contours {
        let next = |j: usize| if j < last { j + 1 } else { first };
        let (mut in_, mut anchor) = ((0i64, 0i64), (0i64, 0i64));
        let (mut l_in, mut l_anchor) = (0i64, 0i64);
        let (mut i, mut j, mut k): (usize, usize, Option<usize>) = (last, first, None);
        while j != i && Some(i) != k {
            let (out, l_out);
            if Some(j) != k {
                let mut v = (pts[j].0 - pts[i].0, pts[j].1 - pts[i].1);
                let l = norm_len(&mut v);
                if l == 0 {
                    j = next(j);
                    continue;
                }
                (out, l_out) = (v, l);
            } else {
                (out, l_out) = (anchor, l_anchor);
            }
            if l_in != 0 {
                if k.is_none() {
                    k = Some(i);
                    anchor = in_;
                    l_anchor = l_in;
                }
                let mut d = mul_fix(in_.0, out.0) + mul_fix(in_.1, out.1);
                let mut shift = (0i64, 0i64);
                // Shift only if the turn is less than about 160 degrees.
                if d > -0xF000 {
                    d += 0x10000;
                    shift = (in_.1 + out.1, in_.0 + out.0);
                    if tt {
                        shift.0 = -shift.0;
                    } else {
                        shift.1 = -shift.1;
                    }
                    let mut q = mul_fix(out.0, in_.1) - mul_fix(out.1, in_.0);
                    if tt {
                        q = -q;
                    }
                    let l = l_in.min(l_out);
                    shift.0 = if mul_fix(xs, q) <= mul_fix(l, d) { mul_div(shift.0, xs, d) } else { mul_div(shift.0, l, q) };
                    shift.1 = if mul_fix(ys, q) <= mul_fix(l, d) { mul_div(shift.1, ys, d) } else { mul_div(shift.1, l, q) };
                }
                while i != j {
                    pts[i].0 += xs + shift.0;
                    pts[i].1 += ys + shift.1;
                    i = next(i);
                }
            } else {
                i = j;
            }
            in_ = out;
            l_in = l_out;
            j = next(j);
        }
        first = last + 1;
    }
}

/// Wine's strength for an emsize: FT_MulDiv(emsize, 1 << 6, 24), the float emsize converted to
/// FT_Long (truncated).
pub fn strength(emsize: f64) -> i64 {
    mul_div(emsize as i64, 64, 24)
}

/// The outline as a tiny-skia path in pixels, y down, decomposed as FT_Outline_Decompose does
/// (a contour starting off-curve starts at the last point if that is on-curve, else at the
/// truncated midpoint; consecutive conic controls get truncated midpoints).
pub fn to_path(o: &Outline) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    let p = |v: (i64, i64)| (v.0 as f32 / 64.0, -(v.1 as f32) / 64.0);
    let mid = |a: (i64, i64), b: (i64, i64)| ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
    let mut first = 0;
    for &last in &o.contours {
        let n = last + 1 - first;
        let pt = |i: usize| o.points[first + i];
        let tg = |i: usize| o.tags[first + i];
        let (start, mut i, end) = if tg(0) == Tag::On {
            (pt(0), 1, n)
        } else if tg(n - 1) == Tag::On {
            (pt(n - 1), 0, n - 1)
        } else {
            (mid(pt(0), pt(n - 1)), 0, n)
        };
        let s = p(start);
        pb.move_to(s.0, s.1);
        while i < end {
            match tg(i) {
                Tag::On => {
                    let q = p(pt(i));
                    pb.line_to(q.0, q.1);
                    i += 1;
                }
                Tag::Conic => {
                    let c = pt(i);
                    let (to, step) = if i + 1 < end {
                        if tg(i + 1) == Tag::On { (pt(i + 1), 2) } else { (mid(c, pt(i + 1)), 1) }
                    } else {
                        (start, 1)
                    };
                    let (c, to) = (p(c), p(to));
                    pb.quad_to(c.0, c.1, to.0, to.1);
                    i += step;
                }
                Tag::Cubic => {
                    let (c1, c2) = (p(pt(i)), p(pt((i + 1).min(n - 1))));
                    let to = if i + 2 < end { pt(i + 2) } else { start };
                    let to = p(to);
                    pb.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
                    i += 3;
                }
            }
        }
        pb.close();
        first = last + 1;
    }
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_len_matches_freetype_on_simple_vectors() {
        let mut v = (0, -128);
        assert_eq!(norm_len(&mut v), 128);
        assert_eq!(v, (0, -0x10000));
        let mut v = (192, 256);
        assert_eq!(norm_len(&mut v), 320);
        assert!((v.0 - 39322).abs() <= 2 && (v.1 - 52429).abs() <= 2, "{v:?}");
    }

    /// A TrueType square (clockwise, y up) 10 px wide emboldened by 1 px: x grows by the whole
    /// strength, the left edge stays, y is untouched.
    #[test]
    fn a_clockwise_square_grows_to_the_right_by_the_strength() {
        let s = 640;
        let mut o = Outline { points: vec![(0, 0), (0, s), (s, s), (s, 0)], tags: vec![Tag::On; 4], contours: vec![3] };
        embolden_xy(&mut o, 64, 0);
        assert_eq!(o.points, vec![(0, 0), (0, s), (s + 64, s), (s + 64, 0)]);
    }

    #[test]
    fn implied_midpoints_are_taken_out_and_real_points_kept() {
        let mut pen = RawPen::default();
        use skrifa::outline::OutlinePen as _;
        pen.move_to(0.0, 0.0);
        pen.quad_to(0.0, 1.0, 0.5, 1.0);
        pen.quad_to(1.0, 1.0, 1.0, 0.0);
        pen.line_to(0.0, 0.0);
        pen.close();
        let o = pen.finish();
        assert_eq!(o.tags, vec![Tag::On, Tag::Conic, Tag::Conic, Tag::On]);
        assert_eq!(o.points, vec![(0, 0), (0, 64), (64, 64), (64, 0)]);
        assert_eq!(o.contours, vec![3]);
    }
}
