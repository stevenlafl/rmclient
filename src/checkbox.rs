//! The scene's checkbox manager (SceneCheckboxManager, scene +0x378, built with the root text
//! by FUN_1408a61f0): one record per checkbox paragraph, its parent in the indent tree, the
//! box's hit rect for Scene::linkAt, and toggleCheckboxByIndex's propagation of checked states
//! up and down that tree (docs/traces/text-mode.md B.4).
//!
//! States (props bits 8-10 of a list kind 1 style): 0 unchecked, 1 checked by the user, 2
//! partly checked, 3 checked because its parent is (or all of its items are).
//!
//! Records here are rebuilt from the text for each use. The app keeps them up to date as the
//! text changes (FUN_140989280, FUN_140982d40, FUN_140985760, FUN_140987eb0); inferred: its
//! incremental updates leave the same records a rebuild gives. Those handlers also push
//! derived states of their own after structural edits, which rmclient does not build (B.4).

use crate::content::{fnv1a, msvc_insert};
use crate::links::SceneLink;
use crate::text;
use crate::textedit::ParagraphStyle;

/// The hit rect around a box (FUN_140986bc0, FUN_140988d90): from the paragraph's
/// blockBoundingRect top-left, left 5 (0x140cfd4e8) plus indentWidth per indent level, up 10
/// (0x14102b758), 60 x 60 (0x14102b760).
const HIT_LEFT: f64 = 5.0;
const HIT_UP: f64 = 10.0;
const HIT_SIZE: f64 = 60.0;
/// QTextDocument::indentWidth, set to 48 (0x140d6b388) in the text item's constructor.
const INDENT_WIDTH: f64 = 48.0;

fn kind_of_list(s: ParagraphStyle) -> u32 {
    (s.props >> 4) & 0xf
}

fn state(s: ParagraphStyle) -> u32 {
    (s.props >> 8) & 7
}

/// FUN_1408b61c0: the state bits replaced.
fn with_state(s: ParagraphStyle, st: u32) -> ParagraphStyle {
    ParagraphStyle { kind: s.kind, props: (s.props & !0x700) | (st & 7) << 8 }
}

/// FUN_1408b5cf0: a list of kind 1.
pub fn is_checkbox(s: ParagraphStyle) -> bool {
    s.kind == 3 && kind_of_list(s) == 1
}

/// FUN_1408b5e30: a list of kind 0, 1 or 2.
fn is_list(s: ParagraphStyle) -> bool {
    s.kind == 3 && kind_of_list(s) <= 2
}

/// FUN_1408b5c80: a list's indent (props bits 0-3), else bits 8-11.
fn indent(s: ParagraphStyle) -> u32 {
    if is_list(s) { s.props & 0xf } else { (s.props >> 8) & 0xf }
}

/// FUN_1408b5d20: a checkbox in state 1 or 3.
fn checked(s: ParagraphStyle) -> bool {
    is_checkbox(s) && matches!(state(s), 1 | 3)
}

/// FUN_1408b5d90: state 1, whatever the kind.
fn explicit(s: ParagraphStyle) -> bool {
    state(s) == 1
}

/// FUN_1408b5dc0: a checkbox in state 3.
fn derived(s: ParagraphStyle) -> bool {
    is_checkbox(s) && state(s) == 3
}

/// FUN_1408b5ef0: a checkbox in state 2.
fn partial(s: ParagraphStyle) -> bool {
    is_checkbox(s) && state(s) == 2
}

/// FUN_1408b5710: a checkbox in state 1 or 3 becomes 0, any other checkbox 1; other styles
/// stay.
pub fn toggled(s: ParagraphStyle) -> ParagraphStyle {
    if !is_checkbox(s) {
        return s;
    }
    with_state(s, if matches!(state(s), 1 | 3) { 0 } else { 1 })
}

/// A record (0x38 bytes): +0 index (the paragraph's start position), +4 the parent's index or
/// -1, +8 the hit rect (kept separately, `links`), +0x28 the style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Record {
    pub index: i32,
    pub parent: i32,
    pub style: ParagraphStyle,
}

/// FUN_140986bc0 without the rects: every checkbox paragraph in text order, then each one's
/// parent (FUN_140a5b340). `paragraphs` is every paragraph's (start, style).
pub fn records(paragraphs: &[(usize, ParagraphStyle)]) -> Vec<Record> {
    let mut out: Vec<Record> = paragraphs.iter().filter(|p| is_checkbox(p.1)).map(|&(p, s)| Record { index: p as i32, parent: -1, style: s }).collect();
    // lambda_2 of the constructor (FUN_140983f50): the paragraphs between two positions, both
    // ends excluded, hold one that is not a checkbox.
    let separated = |a: i32, b: i32| paragraphs.iter().any(|&(p, s)| (p as i32) > a && (p as i32) < b && !is_checkbox(s));
    for i in 0..out.len() {
        out[i].parent = parent_of(&out, i, &separated);
    }
    out
}

/// FUN_140a5b340: no parent at indent 0 or for the first record. Otherwise, when the record
/// before is not separated from this one, the nearest earlier record with a smaller indent;
/// only that one pair is tested for a gap.
fn parent_of(recs: &[Record], i: usize, separated: &dyn Fn(i32, i32) -> bool) -> i32 {
    let own = indent(recs[i].style);
    if own == 0 || i == 0 || separated(recs[i - 1].index, recs[i].index) {
        return -1;
    }
    recs[..i].iter().rev().find(|r| indent(r.style) < own).map_or(-1, |r| r.index)
}

/// The change map (an MSVC unordered_map<int, ParagraphStyle>, 8 buckets, max load 1.0) in its
/// list order: FUN_14097f430 inserts a new key before the first node of its bucket.
struct Changes {
    list: Vec<(i32, ParagraphStyle)>,
    buckets: usize,
}

impl Changes {
    fn new() -> Changes {
        Changes { list: Vec::new(), buckets: 8 }
    }

    fn get(&self, index: i32) -> Option<ParagraphStyle> {
        self.list.iter().find(|e| e.0 == index).map(|e| e.1)
    }

    /// operator[] then assignment: an existing key keeps its place.
    fn set(&mut self, index: i32, s: ParagraphStyle) {
        match self.list.iter_mut().find(|e| e.0 == index) {
            Some(e) => e.1 = s,
            None => msvc_insert(&mut self.list, &mut self.buckets, (index, s), |e| fnv1a(&e.0.to_le_bytes())),
        }
    }
}

/// The manager's walks over its records (FUN_140a5bb40 and helpers), with the change map.
struct Walk<'a> {
    recs: &'a [Record],
    changes: Changes,
}

impl Walk<'_> {
    /// FUN_140a5b5f0: the change map's style for a record, else the record's own.
    fn effective(&self, i: usize) -> ParagraphStyle {
        self.changes.get(self.recs[i].index).unwrap_or(self.recs[i].style)
    }

    /// Binary search for the record whose index is `index` (lower bound, then equality).
    fn find(&self, index: i32) -> Option<usize> {
        let k = self.recs.partition_point(|r| r.index < index);
        (k < self.recs.len() && self.recs[k].index == index).then_some(k)
    }

    /// FUN_140a5b4b0 (and the same loop at the top of FUN_140a5bb40): the records after `i`
    /// up to the first that has no parent or an indent not above `i`'s.
    fn descendants(&self, i: usize) -> std::ops::Range<usize> {
        let own = indent(self.recs[i].style);
        let mut end = i + 1;
        while end < self.recs.len() && self.recs[end].parent != -1 && indent(self.recs[end].style) > own {
            end += 1;
        }
        i + 1..end
    }

    /// FUN_140a5b9e0: writes `s` for record `i` unless it is explicitly checked and `s` is a
    /// derived check, or the style is already `s`.
    fn write(&mut self, i: usize, s: ParagraphStyle) {
        let cur = self.effective(i);
        if explicit(cur) && derived(s) {
            return;
        }
        if cur != s {
            self.changes.set(self.recs[i].index, s);
        }
    }

    /// FUN_140a5b100: the state record `i` takes from the records under it. With none, a
    /// partial one becomes unchecked, and a derived check stays only under an explicitly
    /// checked ancestor. With some (every record in the deeper run, not only direct
    /// children): all checked gives 1 when `explicit_all` is set, else 3; any checked or
    /// partial gives 2; else 0.
    fn derive(&self, i: usize, explicit_all: bool) -> ParagraphStyle {
        let cur = self.effective(i);
        let d = self.descendants(i);
        if d.is_empty() {
            if !partial(cur) {
                if !derived(cur) {
                    return cur;
                }
                let mut a = self.recs[i].parent;
                while a != -1 {
                    let Some(k) = self.find(a) else { break };
                    if explicit(self.effective(k)) {
                        return cur;
                    }
                    a = self.recs[k].parent;
                }
            }
            return with_state(cur, 0);
        }
        let n = d.len();
        let (mut on, mut part) = (0, 0);
        for k in d {
            let s = self.effective(k);
            if checked(s) {
                on += 1;
            } else if partial(s) {
                part += 1;
            }
        }
        if on == n {
            return with_state(cur, if explicit_all { 1 } else { 3 });
        }
        if on > 0 || part > 0 {
            return with_state(cur, 2);
        }
        with_state(cur, 0)
    }

    /// FUN_140a5c190: record `i` takes its derived state through the write rule.
    fn rederive(&mut self, i: usize) {
        let s = self.derive(i, false);
        self.write(i, s);
    }

    /// FUN_140a5bb40(record, changes, up).
    fn propagate(&mut self, i: usize, up: bool) {
        let me = self.recs[i].index;
        let d = self.descendants(i);
        let eff = self.effective(i);
        if checked(eff) {
            // Every direct child not explicitly checked becomes derived-checked, and so on down.
            for k in d {
                if self.recs[k].parent != me {
                    continue;
                }
                let c = self.effective(k);
                if !explicit(c) {
                    self.write(k, with_state(c, 3));
                    self.propagate(k, false);
                }
            }
        } else {
            // A derived check under an unchecked record goes, and each such child is derived
            // again from its own children.
            let mut any = false;
            for k in d {
                if self.recs[k].parent != me {
                    continue;
                }
                let c = self.effective(k);
                if derived(c) {
                    self.write(k, with_state(c, 0));
                    self.propagate(k, false);
                    self.rederive(k);
                    any = true;
                }
            }
            if any || partial(eff) {
                self.rederive(i);
            }
        }
        // Upwards: the parent derived from its records; when that changes it is written and,
        // only when the parent has a parent of its own, the walk goes on from it (observed:
        // 0x140a5bdec tests the parent's +4 before the call).
        if !up || self.recs[i].parent == -1 {
            return;
        }
        let Some(p) = self.find(self.recs[i].parent) else { return };
        let pi = self.recs[p].index;
        // The flag is "parent index == this index" (0x140a5bda8), never true for a parent.
        let d = self.derive(p, pi == me);
        if self.effective(p) != d && pi != me {
            self.write(p, d);
            if self.recs[p].parent != -1 {
                self.propagate(p, up);
            }
        }
    }
}

/// toggleCheckboxByIndex on the manager (FUN_140988a80): the record at `index` takes its
/// toggled style (FUN_1408b5710 on the record's own style), FUN_140a5bb40 runs from it with up
/// set, and the change map comes back in its list order (the order the batch action ticks).
/// Empty when no record has that index.
pub fn toggle(recs: &[Record], index: i32) -> Vec<(i32, ParagraphStyle)> {
    if index == -1 {
        return Vec::new();
    }
    let mut w = Walk { recs, changes: Changes::new() };
    let Some(i) = w.find(index) else { return Vec::new() };
    w.changes.set(index, toggled(recs[i].style));
    w.propagate(i, true);
    w.changes.list
}

/// The paragraph style a text::Para reads as (FUN_140917460 then FUN_140a92600).
fn style_of_para(p: Option<text::Para>) -> ParagraphStyle {
    match p {
        Some(text::Para::Old(c)) => ParagraphStyle::from_old(c),
        Some(text::Para::New { kind, props }) => ParagraphStyle { kind, props },
        None => ParagraphStyle::PLAIN,
    }
}

/// The records' links for Scene::linkAt (FUN_140987930): in record order, the hit rect and
/// `rmcheckbox://index=<index>`. The rect is FUN_140939f10's block rect (the layout's
/// blockBoundingRect translated to the text origin) moved by the hit offsets.
pub fn links(doc: &text::Doc, lay: &text::Layout) -> Vec<SceneLink> {
    doc.block_origins(lay)
        .into_iter()
        .filter_map(|(start, para, (x, y))| {
            let s = style_of_para(para);
            is_checkbox(s).then(|| SceneLink {
                rect: (x - HIT_LEFT + INDENT_WIDTH * f64::from(indent(s)), y - HIT_UP, HIT_SIZE, HIT_SIZE),
                url: format!("rmcheckbox://index={start}"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNCHECKED: ParagraphStyle = ParagraphStyle::CHECKBOX;

    fn cb(indent: u32, st: u32) -> ParagraphStyle {
        ParagraphStyle { kind: 3, props: indent | 1 << 4 | st << 8 }
    }

    /// Paragraph starts 0, 10, 20, ... with these styles.
    fn paras(styles: &[ParagraphStyle]) -> Vec<(usize, ParagraphStyle)> {
        styles.iter().enumerate().map(|(i, &s)| (i * 10, s)).collect()
    }

    fn states(changes: &[(i32, ParagraphStyle)]) -> Vec<(i32, u32)> {
        changes.iter().map(|&(i, s)| (i, state(s))).collect()
    }

    #[test]
    fn predicates_follow_the_state_bits() {
        assert_eq!(toggled(cb(0, 0)), cb(0, 1));
        assert_eq!(toggled(cb(1, 3)), cb(1, 0));
        assert_eq!(toggled(cb(2, 2)), cb(2, 1));
        assert_eq!(toggled(ParagraphStyle::BULLET), ParagraphStyle::BULLET);
        assert!(checked(cb(0, 3)) && !checked(cb(0, 2)) && derived(cb(0, 3)) && partial(cb(0, 2)));
        // FUN_1408b5d90 does not look at the kind.
        assert!(explicit(ParagraphStyle { kind: 3, props: 0x100 }));
        assert_eq!(indent(cb(2, 1)), 2);
        assert_eq!(indent(ParagraphStyle { kind: 2, props: 0x300 }), 3);
    }

    #[test]
    fn parents_are_the_nearest_shallower_record_unless_a_gap_comes_first() {
        let p = paras(&[cb(0, 0), cb(1, 0), cb(2, 0), cb(1, 0), ParagraphStyle::PARAGRAPH, cb(1, 0), cb(0, 0), cb(2, 0), cb(1, 0)]);
        let r = records(&p);
        let got: Vec<(i32, i32)> = r.iter().map(|r| (r.index, r.parent)).collect();
        assert_eq!(
            got,
            [
                (0, -1),
                (10, 0),
                (20, 10),
                (30, 0),
                // The paragraph at 40 separates 50 from 30: no parent.
                (50, -1),
                (60, -1),
                (70, 60),
                // Only the pair 70/80 is tested for a gap, so the walk passes 70 (indent 2)
                // and stops at 60.
                (80, 60),
            ]
        );
        // A gap only before the shallower record does not stop the walk: 20 (indent 2) after
        // a paragraph has no parent, but 30 (indent 1) right after it finds 0 across the gap.
        let r = records(&paras(&[cb(0, 0), ParagraphStyle::PARAGRAPH, cb(2, 0), cb(1, 0)]));
        assert_eq!(r.iter().map(|r| r.parent).collect::<Vec<_>>(), [-1, -1, 0]);
    }

    #[test]
    fn checking_a_parent_checks_its_tree_as_derived() {
        // 0 [ ] parent; 10 [ ] child; 20 [ ] grandchild; 30 [x] child (explicit).
        let r = records(&paras(&[cb(0, 0), cb(1, 0), cb(2, 0), cb(1, 1)]));
        // The clicked record first; 10 and 20 become 3; 30 keeps its explicit 1.
        assert_eq!(states(&toggle(&r, 0)), [(0, 1), (10, 3), (20, 3)]);
        // Unchecking it clears the derived ones and leaves the explicit one, so the parent
        // ends partial (its entry keeps its place in the map).
        let r = records(&paras(&[cb(0, 1), cb(1, 3), cb(2, 3), cb(1, 1)]));
        assert_eq!(states(&toggle(&r, 0)), [(0, 2), (10, 0), (20, 0)]);
        // An explicitly checked child is not walked into: its own child stays unchecked.
        let r = records(&paras(&[cb(0, 0), cb(1, 1), cb(2, 0)]));
        assert_eq!(states(&toggle(&r, 0)), [(0, 1)]);
    }

    #[test]
    fn a_child_moves_its_parent_to_partial_then_derived_checked() {
        let r = records(&paras(&[cb(0, 0), cb(1, 0), cb(1, 0)]));
        assert_eq!(states(&toggle(&r, 10)), [(10, 1), (0, 2)]);
        let r = records(&paras(&[cb(0, 2), cb(1, 1), cb(1, 0)]));
        // All children checked: the parent is derived-checked (3), never explicit.
        let mut got = states(&toggle(&r, 20));
        got.sort();
        assert_eq!(got, [(0, 3), (20, 1)]);
    }

    #[test]
    fn unchecking_a_derived_child_unchecks_an_explicit_parent() {
        let r = records(&paras(&[cb(0, 1), cb(1, 3)]));
        assert_eq!(states(&toggle(&r, 10)), [(10, 0), (0, 0)]);
    }

    #[test]
    fn the_upward_walk_goes_on_only_from_a_parent_with_a_parent() {
        // Three levels: unchecking the grandchild makes the middle record unchecked (written)
        // and, the middle having a parent, the walk goes on to the top, which 30's derived
        // check leaves partial.
        let r = records(&paras(&[cb(0, 1), cb(1, 3), cb(2, 3), cb(1, 3)]));
        let ch = toggle(&r, 20);
        assert_eq!(states(&ch), [(20, 0), (10, 0), (0, 2)]);
        // Two levels: the top-level parent is written but not walked from, so its other
        // derived child (20) keeps state 3 although the parent is now partial.
        let r = records(&paras(&[cb(0, 1), cb(1, 3), cb(1, 3)]));
        let ch = toggle(&r, 10);
        assert_eq!(states(&ch), [(10, 0), (0, 2)]);
    }

    #[test]
    fn change_map_order_is_the_hash_tables() {
        // FNV-1a of the little-endian index, 8 buckets: a new key goes before the first key of
        // its bucket, so the list is not in text order.
        let mut c = Changes::new();
        for i in [0, 10, 20, 30, 40] {
            c.set(i, UNCHECKED);
        }
        // Buckets 5, 7, 1, 3 and 5: 40 joins 0's bucket ahead of it.
        let order: Vec<i32> = c.list.iter().map(|e| e.0).collect();
        assert_eq!(order, [40, 0, 10, 20, 30]);
        // Re-setting a key keeps its place.
        c.set(0, cb(0, 1));
        assert_eq!(c.list[1], (0, cb(0, 1)));
    }

    /// A text of a 39-character checkbox and an indented one below it (starts 0 and 40).
    fn two_boxes() -> crate::textedit::Editor {
        let mut ed = crate::textedit::Editor::open_page(None, true, &[7; 16]).unwrap();
        assert!(ed.ensure_root());
        ed.insert(0, &format!("{}\ny", "x".repeat(39)), (false, false)).unwrap();
        ed.set_paragraph_style(0, 0, cb(0, 0)).unwrap();
        ed.set_paragraph_style(40, 40, cb(1, 0)).unwrap();
        ed
    }

    #[test]
    fn a_toggle_is_one_batch_ticked_in_map_order() {
        use crate::lines::Id;
        use crate::textedit::Action;
        let mut ed = two_boxes();
        assert_eq!(ed.paragraphs(), [(0, cb(0, 0)), (40, cb(1, 0))]);
        let c = ed.clock;
        let mut a = ed.toggle_checkbox(0).unwrap();
        let Action::Paragraph { changes } = &a else { panic!("{a:?}") };
        // 40 shares 0's bucket and went in after it, so it is ahead in the list and ticks first.
        assert_eq!(changes.len(), 2);
        let (k40, k0) = (changes[0].0, changes[1].0);
        assert_eq!(k0, Id::default());
        assert_ne!(k40, Id::default());
        assert_eq!((changes[0].2, changes[1].2), (cb(1, 3), cb(0, 1)));
        assert_eq!((changes[0].3.counter, changes[1].3.counter), (c.counter + 1, c.counter + 2));
        // State 1 fits the old code (7); state 3 writes unchecked-indented 8 plus fields 2/3.
        let f = |k: Id| ed.formats.iter().find(|e| e.char_id == k).and_then(|e| e.format.clone()).unwrap();
        assert_eq!((f(k0).style, f(k0).field2, f(k0).field3), (Some(7), None, None));
        assert_eq!((f(k40).style, f(k40).field2, f(k40).field3), (Some(8), Some(3), Some(0x311)));
        // One undo puts both back.
        ed.undo(&mut a);
        assert_eq!(ed.paragraphs(), [(0, cb(0, 0)), (40, cb(1, 0))]);
        // The child alone: the parent becomes derived-checked. The parent's entry went into
        // the child's bucket after it, so now the parent ticks first.
        let a = ed.toggle_checkbox(40).unwrap();
        let Action::Paragraph { changes } = &a else { panic!("{a:?}") };
        assert_eq!(changes.iter().map(|c| c.2).collect::<Vec<_>>(), [cb(0, 3), cb(1, 1)]);
        assert!(ed.toggle_checkbox(5).is_none(), "no checkbox starts there");
    }

    #[test]
    fn hit_rects_sit_around_the_painted_boxes() {
        let ed = two_boxes();
        let doc = ed.doc();
        let Some(lay) = doc.layout() else { return };
        let l = links(&doc, &lay);
        let o = doc.block_origins(&lay);
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].url.as_str(), l[1].url.as_str()), ("rmcheckbox://index=0", "rmcheckbox://index=40"));
        for (k, link) in l.iter().enumerate() {
            let (x, y) = o[k].2;
            let i = 48.0 * k as f64;
            assert_eq!(link.rect, (x - 5.0 + i, y - 10.0, 60.0, 60.0));
            // The 40 x 40 box prims paints at (R.left + I, R.top - 2) lies inside.
            assert!(link.contains((x + i, y - 2.0)) && link.contains((x + i + 40.0, y + 38.0)));
            assert_eq!(link.activate(), crate::links::Activation::ToggleCheckbox(if k == 0 { 0 } else { 40 }));
        }
    }

    #[test]
    fn unknown_index_does_nothing() {
        let r = records(&paras(&[cb(0, 0)]));
        assert!(toggle(&r, 5).is_empty());
        assert!(toggle(&r, -1).is_empty());
    }
}
