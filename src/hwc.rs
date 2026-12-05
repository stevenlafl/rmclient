//! Handwriting conversion ("Convert to text"): which lines go out, how a page is cut into
//! requests, the request body, and how the JIIX replies become formatted blocks. Each part
//! follows docs/traces/handwriting.md (sections named in the comments) and, for the request
//! and the error table, docs/traces/dialogs-shell.md row 11.

pub mod apply;
pub mod job;

use crate::lines::ItemValue;
use crate::scene::Scene;

/// A line as the recognizer holds it: its points in scene coordinates, group offsets applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub points: Vec<(f32, f32)>,
}

impl Stroke {
    /// QPolygonF::boundingRect's top and top + height (FUN_140b3fd90 with scale 1.0).
    fn y_extent(&self) -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for &(_, y) in &self.points {
            lo = lo.min(y as f64);
            hi = hi.max(y as f64);
        }
        if self.points.is_empty() {
            return (0.0, 0.0);
        }
        (lo, lo + (hi - lo))
    }
}

/// FUN_140b3e0e0: the tools that write.
fn writes(tool: u32) -> bool {
    matches!(tool, 0..=5 | 7 | 12..=21 | 23)
}

/// The page's lines a page job sends (section 1): live lines in visible groups with more than
/// one point, a writing tool, not White (2), not a highlighter (5, 18), not ShadingMarker (23),
/// translated by their group offset.
pub fn page_strokes(scene: &Scene) -> Vec<Stroke> {
    let mut out = Vec::new();
    scene.walk(&mut |v, (dx, dy)| {
        let ItemValue::Line(l) = v else { return };
        let Some(s) = line_stroke(l) else { return };
        // QTransform::fromTranslate(pos.x, pos.y) mapped over the float points.
        let points = s.points.iter().map(|p| ((p.0 as f64 + dx) as f32, (p.1 as f64 + dy) as f32)).collect();
        out.push(Stroke { points });
    });
    out
}

/// The line filter both jobs use (FUN_140179b60): more than one point, a writing tool, not
/// White (2), not a highlighter (5, 18), not ShadingMarker (23).
pub fn line_stroke(l: &crate::lines::Line) -> Option<Stroke> {
    let points = l.points.as_ref().map(|p| p.v.v2()).unwrap_or_default();
    let tool = l.tool.unwrap_or(0);
    let color = l.color.unwrap_or(0);
    if points.len() < 2 || !writes(tool) || color == 2 || tool == 5 || tool == 18 || tool == 23 {
        return None;
    }
    Some(Stroke { points: points.iter().map(|p| (p.x, p.y)).collect() })
}

/// The page height setupTasks cuts by (0x14102b780).
pub const PAGE_HEIGHT: f64 = 1872.0;
/// Key equality in the coverage map (0x14102b6e8, a float 1e-5 widened).
const EPS: f64 = 1e-5_f32 as f64;

/// The coverage map of FUN_140196680 and FUN_140196bd0: y keys compared with EPS, each holding
/// the running sum of +1 at a line's top and -1 at its bottom.
struct Coverage {
    keys: Vec<(f64, i32)>,
}

impl Coverage {
    fn new(range: (f64, f64), strokes: &[&Stroke]) -> Coverage {
        let mut c = Coverage { keys: Vec::new() };
        c.slot(range.0);
        c.slot(range.1);
        for s in strokes {
            let (top, bottom) = s.y_extent();
            let i = c.slot(top);
            c.keys[i].1 += 1;
            let i = c.slot(bottom);
            c.keys[i].1 -= 1;
        }
        let mut sum = 0;
        for k in &mut c.keys {
            k.1 += sum;
            sum = k.1;
        }
        c
    }

    /// lower_bound with the map's fuzzy less-than; a key not found within EPS is inserted.
    fn slot(&mut self, y: f64) -> usize {
        let i = self.lower_bound(y);
        if i == self.keys.len() || ((y - self.keys[i].0).abs() >= EPS && y < self.keys[i].0) {
            self.keys.insert(i, (y, 0));
        }
        i
    }

    /// The first key that is not less than `y` (within EPS counts as equal).
    fn lower_bound(&self, y: f64) -> usize {
        self.keys.iter().position(|&(k, _)| (k - y).abs() < EPS || y <= k).unwrap_or(self.keys.len())
    }

    /// The first key greater than `y` by EPS or more.
    fn upper_bound(&self, y: f64) -> usize {
        self.keys.iter().position(|&(k, _)| !((y - k).abs() < EPS || k <= y)).unwrap_or(self.keys.len())
    }

    /// FUN_140196cd0: every maximal run of non-zero sums, from its first key to the next key
    /// whose sum is 0.
    fn intervals(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.keys.len() {
            if self.keys[i].1 == 0 {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < self.keys.len() && self.keys[j].1 != 0 {
                j += 1;
            }
            // A run reaching the map's end cannot happen (every line's bottom brings the sum
            // back down); FUN_140198120's handling of it was not read.
            let Some(end) = self.keys.get(j) else { break };
            out.push((self.keys[i].0, end.0));
            i = j;
        }
        out
    }
}

/// FUN_140197da0 and FUN_140197e40: the line's y extent lies inside the range, no epsilon.
fn inside(s: &Stroke, r: (f64, f64)) -> bool {
    let (top, bottom) = s.y_extent();
    r.0 <= top && bottom <= r.1
}

/// FUN_140196fe0: cut a range taller than `max` where the fewest lines cross, between `min`
/// and `max` after the previous cut.
fn split(strokes: &[&Stroke], range: (f64, f64), min: f64, max: f64) -> Vec<(f64, f64)> {
    let cov = Coverage::new(range, strokes);
    let (mut start, b) = range;
    let mut out = Vec::new();
    while (b - start).abs() > min {
        let lb = cov.lower_bound(start + min);
        let ub = cov.upper_bound(start + max);
        let mut best = lb;
        let mut i = lb + 1;
        while i < ub {
            if (cov.keys[i].1 as u32) < (cov.keys[best].1 as u32) {
                best = i;
            }
            i += 1;
        }
        // lb is always a real key: the range's end is in the map and lies past start + min.
        let cut = cov.keys[best].0;
        out.push((start, cut));
        start = cut;
    }
    if (b - start).abs() != 0.0 {
        out.push((start, b));
    }
    out
}

/// FUN_140197620 with calculateRanges FUN_1401976e0 (section 2): the y ranges of one page's
/// tasks, and whether a range had to be split.
pub fn ranges(strokes: &[Stroke], range: (f64, f64), page_height: f64) -> (Vec<(f64, f64)>, bool) {
    let (min, max) = (page_height * 0.7, page_height * 1.3);
    let kept: Vec<&Stroke> = strokes.iter().filter(|s| inside(s, range)).collect();
    let intervals = Coverage::new(range, &kept).intervals();
    let mut out = Vec::new();
    let mut group: Vec<(f64, f64)> = Vec::new();
    let summed = |g: &[(f64, f64)]| g.iter().fold(0.0, |a, iv| a + (iv.1 - iv.0).abs());
    let span = |g: &[(f64, f64)]| (g.first().map_or(0.0, |f| f.0), g.last().map_or(0.0, |l| l.1));
    for iv in intervals {
        let total = (iv.1 - iv.0).abs() + summed(&group);
        if !(total < min || total <= max) {
            if summed(&group) > 0.0 {
                out.push(span(&group));
                group.clear();
            }
        }
        group.push(iv);
    }
    let last = span(&group);
    if (last.1 - last.0).abs() > 0.0 {
        out.push(last);
    }
    let mut was_split = false;
    let mut i = 0;
    while i < out.len() {
        let r = out[i];
        if (r.1 - r.0).abs() > max {
            let inner: Vec<&Stroke> = kept.iter().copied().filter(|s| inside(s, r)).collect();
            let pieces = split(&inner, r, min, max);
            out.splice(i..=i, pieces);
            was_split = true;
        }
        i += 1;
    }
    (out, was_split)
}

/// setupTasks FUN_14017c060: one task per range with every line wholly inside it; empty
/// tasks are dropped. Each task is the indexes of its lines in page order.
pub fn tasks(strokes: &[Stroke], range: (f64, f64)) -> Vec<Vec<usize>> {
    let (rs, _) = ranges(strokes, range, PAGE_HEIGHT);
    rs.iter()
        .map(|&r| (0..strokes.len()).filter(|&i| inside(&strokes[i], r)).collect::<Vec<_>>())
        .filter(|t| !t.is_empty())
        .collect()
}

/// The y range setupTasks slices for a page job: the scene's content bounding rect. Every kept
/// line lies inside the scene's bounds, so the lines' own extent gives the same tasks.
pub fn strokes_range(strokes: &[Stroke]) -> (f64, f64) {
    let mut r = (f64::INFINITY, f64::NEG_INFINITY);
    for s in strokes {
        let (t, b) = s.y_extent();
        r = (r.0.min(t), r.1.max(b));
    }
    if strokes.is_empty() { (0.0, 0.0) } else { r }
}

/// FUN_1401a52b0: the request body, compact with sorted keys as QJsonDocument writes it.
pub fn body(lang: &str, strokes: &[&Stroke]) -> String {
    let mut s = String::from(r#"{"configuration":{"export":{"jiix":{"strokes":false,"text":{"chars":false,"words":true}}},"lang":"#);
    s.push_str(&serde_json::to_string(lang).expect("string"));
    s.push_str(r#","raw-content":{"recognition":{"shape":false,"text":true}}},"contentType":"Raw Content","height":18720,"strokeGroups":[{"strokes":["#);
    for (i, st) in strokes.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let coord = |v: f32| ((v as f64 * 10.0) as i32).to_string();
        let xs: Vec<String> = st.points.iter().map(|p| coord(p.0)).collect();
        let ys: Vec<String> = st.points.iter().map(|p| coord(p.1)).collect();
        s.push_str(&format!(r#"{{"x":[{}],"y":[{}]}}"#, xs.join(","), ys.join(",")));
    }
    s.push_str(r#"]}],"width":14040,"xDPI":2280,"yDPI":2280}"#);
    s
}

/// A rect as QRectF holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn is_null(&self) -> bool {
        self.w == 0.0 && self.h == 0.0
    }

    /// QRectF::united (operator|).
    fn united(&self, r: &Rect) -> Rect {
        if self.is_null() {
            return *r;
        }
        if r.is_null() {
            return *self;
        }
        let (mut l, mut rt) = (self.x, self.x);
        if self.w < 0.0 { l += self.w } else { rt += self.w }
        if r.w < 0.0 { l = l.min(r.x + r.w) } else { rt = rt.max(r.x + r.w) }
        l = l.min(r.x);
        rt = rt.max(r.x);
        let (mut t, mut b) = (self.y, self.y);
        if self.h < 0.0 { t += self.h } else { b += self.h }
        if r.h < 0.0 { t = t.min(r.y + r.h) } else { b = b.max(r.y + r.h) }
        t = t.min(r.y);
        b = b.max(r.y);
        Rect { x: l, y: t, w: rt - l, h: b - t }
    }
}

/// A recognised word (FUN_14018de00): its rect in page pixels, its text, and whether a line
/// ends after it.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub rect: Rect,
    pub text: String,
    pub brk: bool,
}

pub type Line = Vec<Word>;

/// Millimetres per page pixel (0x14102b6e0, a float: 25.4 / 228).
const MM_PER_PX: f32 = 0.111_404_f32;

fn bbox(o: &serde_json::Value) -> Rect {
    let b = &o["bounding-box"];
    let d = MM_PER_PX as f64;
    let f = |k: &str| b.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0) / d;
    Rect { x: f("x"), y: f("y"), w: f("width"), h: f("height") }
}

/// FUN_14018f1b0: the app's introsort of the elements by y, ported step for step so that
/// equal y values come out in the app's order. Depth limit 2 x floor(log2 n); FUN_140191a60
/// partitions ranges of 17 or more, falling back to a heapsort at depth 0 (sift-down
/// FUN_140194760, swap FUN_140195200); then an insertion sort over the whole range (guarded
/// over the first 16, FUN_140193720, unguarded after), which is stable. Comparisons are the
/// raw f64 `<`, as the app's.
fn sort_by_y<T>(v: &mut [T], y: impl Fn(&T) -> f64 + Copy) {
    let n = v.len();
    if n == 0 {
        return;
    }
    let mut depth = 0;
    let mut k = n;
    while k != 1 {
        depth += 1;
        k >>= 1;
    }
    introsort_loop(v, depth * 2, y);
    for i in 1..n {
        let mut j = i;
        while j > 0 && y(&v[j]) < y(&v[j - 1]) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}

/// FUN_140191a60.
fn introsort_loop<T>(v: &mut [T], mut depth: usize, y: impl Fn(&T) -> f64 + Copy) {
    let mut last = v.len();
    while last >= 17 {
        let w = &mut v[..last];
        if depth == 0 {
            for s in (0..=(last - 2) / 2).rev() {
                sift_down(w, last, s, y);
            }
            let mut len = last;
            while len > 1 {
                w.swap(0, len - 1);
                len -= 1;
                sift_down(w, len, 0, y);
            }
            return;
        }
        // The pivot: median of the first, middle and last elements, ties as the app breaks them.
        let (a, b, c) = (y(&w[0]), y(&w[last / 2]), y(&w[last - 1]));
        let mut pivot = if b <= a {
            if c <= a {
                if c <= b { last / 2 } else { last - 1 }
            } else {
                0
            }
        } else if c <= b {
            if c <= a { 0 } else { last - 1 }
        } else {
            last / 2
        };
        let (mut lo, mut hi) = (0, last);
        loop {
            let pv = y(&w[pivot]);
            while y(&w[lo]) < pv {
                lo += 1;
            }
            let mut j = hi - 1;
            while pv < y(&w[j]) {
                j -= 1;
            }
            if j <= lo {
                break;
            }
            w.swap(lo, j);
            if pivot == lo {
                pivot = j;
            } else if pivot == j {
                pivot = lo;
            }
            lo += 1;
            hi = j;
        }
        depth -= 1;
        introsort_loop(&mut w[lo..], depth, y);
        last = lo;
    }
}

/// FUN_140194760: sift the element at `s` down a max-heap of `len` elements.
fn sift_down<T>(w: &mut [T], len: usize, s: usize, y: impl Fn(&T) -> f64) {
    if len < 2 || s > (len - 2) / 2 {
        return;
    }
    let pick = |w: &[T], c: usize| if c + 1 < len && y(&w[c]) < y(&w[c + 1]) { c + 1 } else { c };
    let mut child = pick(w, 2 * s + 1);
    let top = y(&w[s]);
    if !(top <= y(&w[child])) {
        return;
    }
    let mut hole = s;
    loop {
        w.swap(hole, child);
        hole = child;
        if (len - 2) / 2 < child {
            break;
        }
        child = pick(w, 2 * child + 1);
        if !(top <= y(&w[child])) {
            break;
        }
    }
}

/// FUN_14018e580 for one reply (section 4): its Text elements sorted by y, cut into lines.
pub fn jiix_lines(jiix: &serde_json::Value) -> Vec<Line> {
    let mut elements: Vec<(Rect, Vec<Word>)> = Vec::new();
    for e in jiix["elements"].as_array().map(|a| a.as_slice()).unwrap_or_default() {
        if e["type"].as_str() != Some("Text") {
            continue;
        }
        let mut words: Vec<Word> = Vec::new();
        for w in e["words"].as_array().map(|a| a.as_slice()).unwrap_or_default() {
            let label = w["label"].as_str().unwrap_or("");
            let (text, brk) = if label == "\n" {
                (w["reflow-label"].as_str().unwrap_or("").to_string(), true)
            } else {
                (label.to_string(), false)
            };
            let rect = if w.get("bounding-box").is_some() { bbox(w) } else { Rect::default() };
            words.push(Word { rect, text, brk });
        }
        if let Some(l) = words.last_mut() {
            l.brk = true;
        }
        elements.push((bbox(e), words));
    }
    sort_by_y(&mut elements, |e| e.0.y);
    let mut lines = Vec::new();
    let mut cur = Vec::new();
    for w in elements.into_iter().flat_map(|e| e.1) {
        let brk = w.brk;
        cur.push(w);
        if brk {
            lines.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// FUN_140179750: a line's words' texts concatenated.
pub fn line_text(l: &Line) -> String {
    l.iter().map(|w| w.text.as_str()).collect()
}

/// FUN_14019d8a0: the mean height of a line's words, summed in float.
fn line_height(l: &Line) -> f32 {
    let mut s = 0.0f32;
    for w in l {
        s = (s as f64 + w.rect.h) as f32;
    }
    s / l.len() as f32
}

/// The style a block gets, as the button Type the style builder takes (FUN_1408b4ee0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Paragraph = 2,
    Bullet = 3,
    Checkbox = 5,
    Heading = 12,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub lines: Vec<Line>,
}

/// PCRE2's `\s` without UCP, which QRegularExpression uses by default.
const WS: &str = r"[\t\n\x0B\x0C\r ]";

fn bullet_re() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(&format!(r"^(\*{WS}|•{WS}|°{WS}|◦{WS}|→{WS}|-{WS})")).expect("regex"))
}

fn checkbox_re() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(&format!(r"^(0{WS}|o{WS}|O{WS}|✓{WS}|☐{WS}|☑{WS}|☒{WS})")).expect("regex"))
}

fn is_bullet(l: &Line) -> bool {
    bullet_re().is_match(&line_text(l))
}

fn is_checkbox(l: &Line) -> bool {
    checkbox_re().is_match(&line_text(l))
}

impl Block {
    /// The block's text (section 5): its lines plus "\n", the marker removed from the start.
    pub fn text(&self) -> String {
        let mut s: String = self.lines.iter().map(line_text).collect();
        s.push('\n');
        match self.kind {
            Kind::Paragraph => s,
            Kind::Bullet | Kind::Heading => bullet_re().replace(&s, "").into_owned(),
            Kind::Checkbox => checkbox_re().replace(&s, "").into_owned(),
        }
    }
}

/// The page statistics FUN_14019f3a0 computes first.
struct Stats {
    mean: f64,
    sd: f64,
}

/// FUN_14019de90: a line's last word's rect if it has a size, else the one before it.
fn end_rect(l: &Line) -> Option<Rect> {
    let last = l.last()?;
    if 0.0 < last.rect.w && 0.0 < last.rect.h {
        return Some(last.rect);
    }
    if l.len() == 1 {
        return None;
    }
    Some(l[l.len() - 2].rect)
}

fn space() -> Word {
    Word { rect: Rect::default(), text: " ".into(), brk: false }
}

/// FUN_14019e040: rejoin line fragments that sit side by side, then order runs of lines that
/// start inside a line's extent by their first word's y.
fn merge(lines: &mut Vec<Line>, m: f64) {
    if lines.len() < 2 {
        return;
    }
    let mut i = 0;
    while i < lines.len() {
        let first = lines[i][0].rect;
        // FUN_14019df80: a later line ending just left of this line's start.
        let mut best = f64::MAX;
        let mut left = None;
        for (j, c) in lines.iter().enumerate().skip(i + 1) {
            let Some(e) = end_rect(c) else { continue };
            let d = first.x - (e.w + e.x);
            if 0.0 <= d && d < m && d < best && first.y < e.h + e.y && e.y < first.y + first.h {
                left = Some(j);
                best = d;
            }
        }
        if let Some(j) = left {
            // FUN_14019d9f0: C, a space unless C ends with one, then L.
            let c = lines.remove(j);
            let mut joined = c.clone();
            if c.last().map(|w| w.text.as_str()) != Some(" ") {
                joined.push(space());
            }
            joined.append(&mut lines[i]);
            lines[i] = joined;
            continue;
        }
        let Some(e) = end_rect(&lines[i]) else {
            i += 1;
            continue;
        };
        // FUN_14019def0: a later line starting just right of this line's end.
        let mut best = f64::MAX;
        let mut right = None;
        for (j, c) in lines.iter().enumerate().skip(i + 1) {
            let p = c[0].rect;
            let d = p.x - (e.w + e.x);
            if 0.0 <= d && d < m && d < best && e.y < p.y + p.h && p.y < e.y + e.h {
                right = Some(j);
                best = d;
            }
        }
        let Some(j) = right else {
            i += 1;
            continue;
        };
        let mut c = lines.remove(j);
        if lines[i].last().map(|w| w.text.as_str()) != Some(" ") {
            lines[i].push(space());
        }
        lines[i].append(&mut c);
    }
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        if let Some(e) = end_rect(&lines[i]) {
            while j < lines.len() && lines[j][0].rect.x <= e.w + e.x + m {
                j += 1;
            }
            lines[i..j].sort_by(|a, b| a[0].rect.y.partial_cmp(&b[0].rect.y).unwrap_or(std::cmp::Ordering::Equal));
        }
        i = j;
    }
}

/// FUN_14019e960 with FUN_14019e7a0 and FUN_14019e5f0: the new line sits further below the
/// block's last line than the block's mean line height.
fn gap_break(block: &[Line], line: &Line) -> bool {
    let Some(last) = block.last() else { return false };
    let mut a = 0.0f64;
    for l in block {
        a += line_height(l) as f64;
    }
    a /= block.len() as f64;
    let (mut count, mut sum) = (0.0f64, 0.0f64);
    for w in line.iter().filter(|w| !(0.0 >= w.rect.w) && !(0.0 >= w.rect.h)) {
        let w = w.rect;
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for u in last.iter().filter(|u| !(0.0 >= u.rect.w) && !(0.0 >= u.rect.h)) {
            let u = u.rect;
            if w.x > u.w + u.x + a || u.x - a > w.x + w.w {
                continue;
            }
            s = s + w.y - (u.h + u.y);
            c += 1.0;
        }
        count += c;
        sum += s;
    }
    count > 0.0 && sum / count > a
}

/// FUN_14019e3f0: the new line starts further right of the block's left edge than 0.12 of
/// its mean line width.
fn indent_break(block: &[Line], line: &Line) -> bool {
    if block.is_empty() {
        return false;
    }
    let n = block.len() as f64;
    let mut width = 0.0f64;
    let mut left = Rect::default();
    for l in block {
        let r = l.iter().fold(Rect::default(), |r, w| r.united(&w.rect));
        width += r.w / n;
        left = left.united(&l[0].rect);
    }
    (line[0].rect.x - left.x) / width > 0.12
}

fn heading_tall(st: &Stats, l: &Line) -> bool {
    st.sd * 1.9 + st.mean < line_height(l) as f64
}

fn accepts(kind: Kind, st: &Stats, block: &[Line], l: &Line) -> bool {
    if gap_break(block, l) || indent_break(block, l) {
        return false;
    }
    match kind {
        Kind::Paragraph | Kind::Bullet | Kind::Checkbox => !is_bullet(l) && !is_checkbox(l),
        Kind::Heading => !((is_bullet(l) || is_checkbox(l)) && heading_tall(st, l)),
    }
}

/// FUN_14019f3a0 (section 5): one page's lines as formatted blocks.
pub fn blocks(mut lines: Vec<Line>) -> Vec<Block> {
    lines.retain(|l| !l.is_empty());
    let n = lines.len() as f64;
    let mut mean = 0.0f32;
    for l in &lines {
        mean = (line_height(l) as f64 / n + mean as f64) as f32;
    }
    let mut var = 0.0f32;
    for l in &lines {
        var = ((line_height(l) as f64 - mean as f64).powi(2) / n + var as f64) as f32;
    }
    let st = Stats { mean: mean as f64, sd: var.sqrt() as f64 };
    merge(&mut lines, st.mean);
    let mut out: Vec<Block> = Vec::new();
    let mut cur: Option<Block> = None;
    for l in lines {
        if let Some(b) = &mut cur {
            if accepts(b.kind, &st, &b.lines, &l) {
                b.lines.push(l);
                continue;
            }
            out.push(cur.take().expect("block"));
        }
        let kind = if is_bullet(&l) {
            Kind::Bullet
        } else if is_checkbox(&l) {
            Kind::Checkbox
        } else if heading_tall(&st, &l) {
            Kind::Heading
        } else {
            Kind::Paragraph
        };
        cur = Some(Block { kind, lines: vec![l] });
    }
    out.extend(cur);
    out
}

#[cfg(test)]
mod tests;
