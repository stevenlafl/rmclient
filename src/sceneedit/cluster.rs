//! The anchor manager's geometry (docs/traces/selection.md section 6): how items are grouped
//! into clusters (FUN_140a58e00) and the "near" test between two items (FUN_140a57d70).
//! Items here are the scene's own (lines and images, no groups: the callers ask with mode 1,
//! which skips group items, and glyph ranges are always skipped), so each is its own single
//! leaf with offset (0, 0).

use super::{item_rect, line_of, tool_width, Node, RectF};


/// 1 cm at 227 dpi (0x140d71a90): items at least this wide or tall have no radius.
const SMALL: f64 = 89.37007874015748;
/// The point-pair distance floor (0x140cfd4e8).
const MIN_PAIR: f64 = 5.0;
/// More points than this skip the pairwise test (FUN_140a57d70).
const MANY: usize = 256;

/// Qt's QRectF as (x, y, w, h).
fn edges(r: RectF) -> (f64, f64, f64, f64) {
    let (l, rr) = if r.2 < 0.0 { (r.0 + r.2, r.0) } else { (r.0, r.0 + r.2) };
    let (t, b) = if r.3 < 0.0 { (r.1 + r.3, r.1) } else { (r.1, r.1 + r.3) };
    (l, t, rr, b)
}

/// QRectF::intersects (Qt 6): a rect with no width or height meets nothing; edges touching do
/// not count.
pub fn intersects(a: RectF, b: RectF) -> bool {
    let (l1, t1, r1, b1) = edges(a);
    let (l2, t2, r2, b2) = edges(b);
    if l1 == r1 || l2 == r2 || l1 >= r2 || l2 >= r1 {
        return false;
    }
    if t1 == b1 || t2 == b2 || t1 >= b2 || t2 >= b1 {
        return false;
    }
    true
}

/// QRectF::contains(QPointF) (Qt 6): edges included, an empty side contains nothing.
pub fn contains(r: RectF, p: (f64, f64)) -> bool {
    let (l, t, rr, b) = edges(r);
    l != rr && t != b && p.0 >= l && p.0 <= rr && p.1 >= t && p.1 <= b
}

/// QRectF::adjusted(-2d, -d, 2d, d), the reach FUN_140a57d70 gives an item (0x140a57e4c).
fn reach(r: RectF, d: f64) -> RectF {
    (r.0 - 2.0 * d, r.1 - d, r.2 + 4.0 * d, r.3 + 2.0 * d)
}

fn centre(r: RectF) -> (f64, f64) {
    (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0)
}

/// FUN_140a5a550: a line's stroke half-reach (FUN_140b3e5f0 at scale 1, times 0.25, in f32);
/// 0 for anything else.
fn stroke(n: &Node) -> f64 {
    match line_of(n) {
        Some(l) => f64::from(tool_width(l, 1.0) * 0.25),
        None => 0.0,
    }
}

/// FUN_140a5a1a0: an item under 1 cm both ways has a radius, the longer side over pi/2 plus
/// its stroke; a bigger one none.
pub fn radius(r: RectF, n: &Node) -> Option<f64> {
    if !(r.2 < SMALL) || !(r.3 < SMALL) {
        return None;
    }
    let m = if r.3 <= r.2 { r.2 } else { r.3 };
    Some(m / std::f64::consts::FRAC_PI_2 + stroke(n))
}

/// FUN_140a5a6a0: two discs are near when their centres are within (|dx / D| + 1) * d plus
/// both radii (horizontal gaps count double), or on top of each other.
pub fn pair(a: (f64, f64), ra: f64, b: (f64, f64), rb: f64, d: f64) -> bool {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let dist = (dy * dy + dx * dx).sqrt();
    dist < 1e-6 || dist < ((dx / dist).abs() + 1.0) * d + ra + rb
}

/// The point count FUN_140a57d70 compares with 256: a line's points, an image's 4.
fn count(n: &Node) -> usize {
    if n.image.is_some() {
        return 4;
    }
    line_of(n).and_then(|l| l.points.as_ref()).map_or(1, |p| p.v.v2().len())
}

/// gatherGeometry (FUN_140a59b90): a line's points as doubles; an image its bounding rect as a
/// closed five-point polygon (QPolygonF(QRectF)), none when the rect is empty.
pub(super) fn gather(n: &Node) -> Vec<(f64, f64)> {
    if n.image.is_some() {
        let Some(r) = item_rect(n).filter(|r| r.2 != 0.0 && r.3 != 0.0) else { return Vec::new() };
        let (x, y, w, h) = r;
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
    }
    line_of(n).and_then(|l| l.points.as_ref()).map(|p| p.v.v2().iter().map(|q| (f64::from(q.x), f64::from(q.y))).collect()).unwrap_or_default()
}

/// FUN_140a5a370: a polyline at least 10 long whose ends are closer than half its length.
fn closed(p: &[(f64, f64)]) -> bool {
    if p.len() < 2 {
        return false;
    }
    let len: f64 = p.windows(2).map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt()).sum();
    let (f, l) = (p[0], p[p.len() - 1]);
    len >= 10.0 && ((l.0 - f.0).powi(2) + (l.1 - f.1).powi(2)).sqrt() / len < 0.5
}

/// qFuzzyCompare for doubles.
fn fuzzy_eq(a: f64, b: f64) -> bool {
    (a - b).abs() * 1e12 <= a.abs().min(b.abs())
}

/// QPolygonF::containsPoint with Qt::WindingFill: the winding number of the polygon (closed
/// implicitly) about `pt`, horizontal edges ignored.
pub fn winding_contains(poly: &[(f64, f64)], pt: (f64, f64)) -> bool {
    let Some(&start) = poly.first() else { return false };
    let mut wn = 0i32;
    let mut edge = |p1: (f64, f64), p2: (f64, f64)| {
        let (mut x1, mut y1, mut x2, mut y2) = (p1.0, p1.1, p2.0, p2.1);
        if fuzzy_eq(y1, y2) {
            return;
        }
        let mut dir = 1;
        if y2 < y1 {
            std::mem::swap(&mut x1, &mut x2);
            std::mem::swap(&mut y1, &mut y2);
            dir = -1;
        }
        if pt.1 >= y1 && pt.1 < y2 {
            let x = x1 + ((x2 - x1) / (y2 - y1)) * (pt.1 - y1);
            if x <= pt.0 {
                wn += dir;
            }
        }
    };
    let mut last = start;
    for &e in &poly[1..] {
        edge(last, e);
        last = e;
    }
    if last != start {
        edge(last, start);
    }
    wn != 0
}

/// At least half (rounded down) of `pts` inside `poly`, with one hit at the least; the scan
/// stops once the rest cannot reach half (FUN_140a57d70).
fn majority_inside(poly: &[(f64, f64)], pts: &[(f64, f64)]) -> bool {
    let half = pts.len() / 2;
    let mut hits = 0;
    for (i, p) in pts.iter().enumerate() {
        if winding_contains(poly, *p) {
            hits += 1;
            if hits >= half {
                return true;
            }
        }
        if half - hits.min(half) > pts.len() - 1 - i {
            return false;
        }
    }
    false
}

/// An item as FUN_140a57d70 walks it (ItemIterator FUN_140a32750): its leaves, each with the
/// summed offsets of the anchored groups above it (a plain item is its own leaf at (0, 0)),
/// and its boundingRect.
pub struct Shape<'a> {
    pub rect: RectF,
    pub leaves: Vec<(&'a Node, (f64, f64))>,
}

impl<'a> Shape<'a> {
    pub fn item(n: &'a Node) -> Option<Shape<'a>> {
        Some(Shape { rect: item_rect(n)?, leaves: vec![(n, (0.0, 0.0))] })
    }

    /// A group item: its leaves, and as its rect the union of theirs where they are drawn
    /// (inferred: SceneGroupItem's boundingRect was not read).
    pub fn group(leaves: Vec<(&'a Node, (f64, f64))>) -> Option<Shape<'a>> {
        let mut r = None;
        for (n, o) in &leaves {
            if let Some(b) = item_rect(n) {
                r = super::unite(r, (b.0 + o.0, b.1 + o.1, b.2, b.3));
            }
        }
        Some(Shape { rect: r?, leaves })
    }
}

/// FUN_140a57d70(a, b, d): whether two items are near at distance `d`. Their rects must meet
/// once a's is grown by (2d, d); then each pair of leaves whose rects meet that way (`b`'s
/// leaves against a's leaf grown) decides or passes: two small leaves compare as discs; else,
/// with at most 256 points each, any point pair within max(5, d) (each point a disc of its
/// stroke) or either shape closed around half the other's points, and if none the next pair
/// is tried; a long stroke against a short one tests the short one's points against the long
/// one's grown rect; two long ones are near. Those last tests use the points without their
/// group offsets, as the app does (0x140a58681, 0x140a58753).
/// `ANCHORING_EXCLUDE_ERASER` (FUN_140a5a480) is not read: rmclient never sets it.
pub fn near_shapes(a: &Shape, b: &Shape, d: f64) -> bool {
    if !intersects(reach(a.rect, d), b.rect) {
        return false;
    }
    for &(la, oa) in &a.leaves {
        let Some(ra_rect) = item_rect(la).map(|r| (r.0 + oa.0, r.1 + oa.1, r.2, r.3)) else { continue };
        let ax = reach(ra_rect, d);
        if !intersects(ax, b.rect) {
            continue;
        }
        for &(lb, ob) in &b.leaves {
            let Some(rb_rect) = item_rect(lb).map(|r| (r.0 + ob.0, r.1 + ob.1, r.2, r.3)) else { continue };
            if !intersects(ax, rb_rect) {
                continue;
            }
            if let (Some(ra), Some(rb)) = (radius(ra_rect, la), radius(rb_rect, lb)) {
                return pair(centre(ra_rect), ra, centre(rb_rect), rb, d);
            }
            let (na, nb) = (count(la), count(lb));
            match (na <= MANY, nb <= MANY) {
                (true, true) => {
                    let (wa, wb) = (stroke(la), stroke(lb));
                    let (dx, dy) = (oa.0 - ob.0, oa.1 - ob.1);
                    let pa: Vec<(f64, f64)> = gather(la).into_iter().map(|p| (p.0 + dx, p.1 + dy)).collect();
                    let pb = gather(lb);
                    let dd = MIN_PAIR.max(d);
                    if pa.iter().any(|p| pb.iter().any(|q| pair(*p, wa, *q, wb, dd))) {
                        return true;
                    }
                    if (closed(&pa) && majority_inside(&pa, &pb)) || (closed(&pb) && majority_inside(&pb, &pa)) {
                        return true;
                    }
                }
                (true, false) => return gather(la).iter().any(|p| contains(reach(rb_rect, d), *p)),
                (false, false) => return true,
                (false, true) => return gather(lb).iter().any(|q| contains(ax, *q)),
            }
        }
    }
    false
}

/// `near_shapes` for two plain items.
pub fn near(a: &Node, b: &Node, d: f64) -> bool {
    match (Shape::item(a), Shape::item(b)) {
        (Some(a), Some(b)) => near_shapes(&a, &b, d),
        _ => false,
    }
}

/// One cluster entry (0x48 bytes in FUN_140a58e00).
struct Entry {
    item: usize,
    r: f64,
    c: (f64, f64),
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
}

struct Cluster {
    members: Vec<usize>,
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
}

impl Cluster {
    fn new() -> Cluster {
        Cluster { members: Vec::new(), top: f64::MAX, bottom: -f64::MAX, left: f64::MAX, right: -f64::MAX }
    }

    fn add(&mut self, k: usize, e: &Entry) {
        self.members.push(k);
        self.top = self.top.min(e.top);
        self.bottom = self.bottom.max(e.bottom);
        self.left = self.left.min(e.left);
        self.right = self.right.max(e.right);
    }
}

/// A group of items: their indexes into the input, ascending, and their united rect.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub items: Vec<usize>,
    pub rect: RectF,
}

/// FUN_140a58e00(items, d, mode 1): items sorted by their rect's bottom (stable; APPROX(0x140a55150):
/// above 32 items MSVC's introsort may reorder equal bottoms) join every cluster they are near:
/// the cluster's box grown by (2d, d) must meet theirs, then any member from the first whose
/// bottom is at least top - 2d, skipping those whose top is below bottom + d, is near (two
/// small items as discs at d, else `near`). None: a new cluster; one: it joins; more: the
/// later ones merge into the first, which is re-sorted by bottom, and it joins. Clusters come
/// out in the order made, each with its items in input order.
pub fn clusters(items: &[&Node], d: f64) -> Vec<Group> {
    let mut entries: Vec<Entry> = items
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let r = item_rect(n)?;
            let (l, t, rr, b) = (r.0, r.1, r.0 + r.2, r.1 + r.3);
            Some(Entry { item: i, r: radius(r, n).unwrap_or(0.0), c: centre(r), top: t, bottom: b, left: l, right: rr })
        })
        .collect();
    entries.sort_by(|a, b| a.bottom.partial_cmp(&b.bottom).unwrap_or(std::cmp::Ordering::Equal));
    let mut cs: Vec<Cluster> = Vec::new();
    for k in 0..entries.len() {
        let e = &entries[k];
        let mut hits = Vec::new();
        for (ci, c) in cs.iter().enumerate() {
            if !(c.top - d < e.bottom && e.top < c.bottom + d && c.left - 2.0 * d < e.right && e.left < c.right + 2.0 * d) {
                continue;
            }
            let from = c.members.partition_point(|&m| entries[m].bottom < e.top - 2.0 * d);
            for &m in &c.members[from..] {
                let m = &entries[m];
                if m.top > d + e.bottom {
                    continue;
                }
                let near_ = if e.r > 0.0 && m.r > 0.0 { pair(e.c, e.r, m.c, m.r, d) } else { near(items[e.item], items[m.item], d) };
                if near_ {
                    hits.push(ci);
                    break;
                }
            }
        }
        match hits.len() {
            0 => {
                let mut c = Cluster::new();
                c.add(k, &entries[k]);
                cs.push(c);
            }
            1 => cs[hits[0]].add(k, &entries[k]),
            _ => {
                let t = hits[0];
                for &h in hits[1..].iter().rev() {
                    let moved = std::mem::take(&mut cs[h].members);
                    for m in moved {
                        cs[t].add(m, &entries[m]);
                    }
                    cs.remove(h);
                }
                let mut ms = std::mem::take(&mut cs[t].members);
                ms.sort_by(|a, b| entries[*a].bottom.partial_cmp(&entries[*b].bottom).unwrap_or(std::cmp::Ordering::Equal));
                cs[t].members = ms;
                cs[t].add(k, &entries[k]);
            }
        }
    }
    cs.into_iter()
        .map(|c| {
            let mut items: Vec<usize> = c.members.iter().map(|&m| entries[m].item).collect();
            items.sort_unstable();
            Group { items, rect: (c.left, c.top, c.right - c.left, c.bottom - c.top) }
        })
        .collect()
}

#[cfg(test)]
mod tests;
