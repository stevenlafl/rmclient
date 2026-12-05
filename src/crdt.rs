//! CRDT sequence order: the app's integrate (FUN_1408c95a0), as docs/traces/crdt-sequence.md
//! section 9 gives it. Scene items are integrated one at a time in block order; a deleted item
//! is a run of `deleted_length` IDs that stays in the list.

use crate::lines::{Id, Item};
use std::cmp::Ordering;
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Run {
    author: u16,
    ctr: u64,
    len: u64,
    left: Id,
    right: Id,
    deleted: bool,
    /// Index of the item this run came from, and the run's first ID's offset in it.
    item: usize,
    off: u64,
}

impl Run {
    fn holds(&self, x: Id) -> bool {
        self.author == x.author && self.ctr <= x.counter && x.counter < self.ctr + self.len
    }
    fn last(&self) -> Id {
        Id { author: self.author, counter: self.ctr + self.len - 1 }
    }
    fn id(&self) -> Id {
        Id { author: self.author, counter: self.ctr }
    }
}

fn none(x: Id) -> bool {
    x.counter == 0
}

struct Seq<'a> {
    runs: Vec<Run>,
    highest: HashMap<u16, u64>,
    uuid: &'a dyn Fn(u16) -> [u8; 16],
}

impl Seq<'_> {
    /// FUN_140a984f0: same author by counter, else by the authors' raw UUID bytes.
    fn less_tie(&self, a: Id, b: Id) -> bool {
        if a.author == b.author {
            a.counter < b.counter
        } else {
            (self.uuid)(a.author).cmp(&(self.uuid)(b.author)) == Ordering::Less
        }
    }

    fn find(&self, x: Id, from: usize) -> usize {
        (from..self.runs.len()).find(|&i| self.runs[i].holds(x)).unwrap_or(self.runs.len())
    }

    fn unseen(&self, x: Id) -> bool {
        self.highest.get(&x.author).is_none_or(|&h| x.counter > h)
    }

    fn integrate(&mut self, x: Run) {
        let end_marker = || self.runs.len();
        let id = x.id();
        if none(id) {
            return;
        }
        // FUN_1408d2f40: origins must be below the item's own counter (counters only).
        if (!none(x.left) && x.left.counter >= x.ctr) || (!none(x.right) && x.right.counter >= x.ctr) {
            log::debug!("Item: invalid origin for {id}");
            return;
        }
        let last = x.last().counter;
        let h = self.highest.entry(x.author).or_insert(0);
        let new = last.saturating_sub(*h).min(x.len);
        *h = (*h).max(last);
        if self.runs.is_empty() {
            self.runs.push(x);
            return;
        }
        if new < x.len && self.find(id, 0) != end_marker() {
            // Seen before and held: the merge path (FUN_1408d1f60); a file holds each ID once.
            return;
        }
        let end = self.runs.len();
        let mut l = if none(x.left) { end } else { self.find(x.left, 0) };
        let o;
        if l != end {
            let run = self.runs[l];
            if !none(x.right) && run.holds(x.right) && x.left.counter < run.last().counter {
                // Split L after X.left (FUN_1408d0930). The halves keep L's origins except that
                // the second's left is the split point (body not read; trace section 7).
                let cut = x.left.counter + 1 - run.ctr;
                let a = Run { len: cut, ..run };
                let b = Run { ctr: run.ctr + cut, len: run.len - cut, left: x.left, off: run.off + cut, ..run };
                self.runs[l] = a;
                self.runs.insert(l + 1, b);
            } else if run.deleted
                && x.deleted
                && run.last() == x.left
                && x.author == run.author
                && x.ctr == run.last().counter + 1
                && run.right == x.right
            {
                // FUN_1408d1800 / FUN_1408c3e60: a deleted run grows by the deleted item.
                self.runs[l].len += x.len;
                return;
            }
            o = l + 1;
        } else {
            l = 0;
            o = 0;
        }
        let end = self.runs.len();
        let r = if none(x.right) || self.unseen(x.right) { end } else { self.find(x.right, l) };
        let mut o = o;
        let mut pos = o;
        let mut scanning = false;
        loop {
            if !scanning {
                pos = o;
            }
            if o == r || o >= end {
                break;
            }
            let on = self.runs[o];
            let mut ol = if none(on.left) || self.unseen(on.left) { end } else { self.find(on.left, l) };
            if ol == end {
                ol = 0;
            }
            let or = if none(on.right) || self.unseen(on.right) { end } else { self.find(on.right, ol) };
            let or_valid = none(on.right) || or != end;
            if ol != l {
                if l > ol {
                    break;
                }
            } else if or == r {
                if or_valid && self.less_tie(id, on.id()) {
                    break;
                }
                scanning = false;
            } else if or != end && (r == end || r >= or) {
                scanning = true;
            } else {
                scanning = false;
            }
            o += 1;
        }
        self.runs.insert(pos, x);
    }
}

/// One sequence entry: its ID, origins, run length, and whether it is a deleted run.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub id: Id,
    pub left: Id,
    pub right: Id,
    pub len: u64,
    pub deleted: bool,
}

/// A piece of an entry in list order: entry index, offset of its first ID, length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub entry: usize,
    pub off: u64,
    pub len: u64,
}

/// Integrates `entries` one at a time in the given order (FUN_1408c95a0) and returns the list.
/// Runs split by later inserts come back as several segments.
pub fn integrate_all(entries: &[Entry], uuid: &dyn Fn(u16) -> [u8; 16]) -> Vec<Seg> {
    let mut s = Seq { runs: Vec::new(), highest: HashMap::new(), uuid };
    for (i, e) in entries.iter().enumerate() {
        s.integrate(Run {
            author: e.id.author,
            ctr: e.id.counter,
            len: e.len.max(1),
            left: e.left,
            right: e.right,
            deleted: e.deleted,
            item: i,
            off: 0,
        });
    }
    s.runs.into_iter().map(|r| Seg { entry: r.item, off: r.off, len: r.len }).collect()
}

/// `integrate_all` for a scene node (FUN_1408cab80): each entry is integrated in the given order,
/// and one whose `kill` is set (a line of tool 8, 9, 10, 11 or 22) is deleted right after its
/// own integrate (FUN_1408c5630 -> FUN_1408ce450, crdt-sequence.md 1 step 4), before the next
/// entry arrives. Each segment comes with whether it is a deleted run.
pub fn integrate_scene(entries: &[Entry], kill: &[bool], uuid: &dyn Fn(u16) -> [u8; 16]) -> Vec<(Seg, bool)> {
    let mut s = Seq { runs: Vec::new(), highest: HashMap::new(), uuid };
    for (i, e) in entries.iter().enumerate() {
        s.integrate(Run {
            author: e.id.author,
            ctr: e.id.counter,
            len: e.len.max(1),
            left: e.left,
            right: e.right,
            deleted: e.deleted,
            item: i,
            off: 0,
        });
        if kill.get(i).copied().unwrap_or(false) {
            s.delete_item(i);
        }
    }
    s.runs.into_iter().map(|r| (Seg { entry: r.item, off: r.off, len: r.len }, r.deleted)).collect()
}

impl Seq<'_> {
    /// FUN_1408ce450 on the live run entry `item` made: its deleted length becomes 1 (its own
    /// length), then it takes in the deleted run after it and is taken into the one before it,
    /// each when FUN_1408c3e60 allows. Nothing when the integrate dropped the entry ("Cannot
    /// find" in FUN_1408c5630's lookup).
    fn delete_item(&mut self, item: usize) {
        let Some(i) = self.runs.iter().position(|r| r.item == item && r.off == 0 && !r.deleted) else { return };
        self.runs[i].deleted = true;
        if i + 1 < self.runs.len() && self.runs[i + 1].deleted && concat(&self.runs[i], &self.runs[i + 1]) {
            self.runs[i].len += self.runs[i + 1].len;
            self.runs.remove(i + 1);
        }
        if i > 0 && self.runs[i - 1].deleted && concat(&self.runs[i - 1], &self.runs[i]) {
            self.runs[i - 1].len += self.runs[i].len;
            self.runs.remove(i);
        }
    }
}

/// FUN_1408c3e60: `b` continues `a` (a's last ID is b's left and b's counter follows on, same
/// author, same right, both pass the origin test FUN_1408d2f40, the total fits a u32, and the
/// same deletedness).
fn concat(a: &Run, b: &Run) -> bool {
    let valid = |r: &Run| r.ctr != 0 && (none(r.left) || r.left.counter < r.ctr) && (none(r.right) || r.right.counter < r.ctr);
    a.last() == b.left && a.author == b.author && a.last().counter + 1 == b.ctr && a.right == b.right && valid(a) && valid(b) && a.len + b.len < 1 << 32 && a.deleted == b.deleted
}

/// FUN_140a98550: counter first, then the authors' raw UUID bytes.
pub fn less_sort(a: Id, b: Id, uuid: &dyn Fn(u16) -> [u8; 16]) -> bool {
    if a.counter != b.counter {
        a.counter < b.counter
    } else {
        uuid(a.author) < uuid(b.author)
    }
}

/// The items of one parent in list order (tombstones included, each item once).
pub fn order(items: Vec<Item>, uuid: &dyn Fn(u16) -> [u8; 16]) -> Vec<Item> {
    let mut idx = Vec::new();
    let mut entries = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let Some(id) = it.id else { continue };
        let del = it.deleted_length.unwrap_or(0) as u64;
        idx.push(i);
        entries.push(Entry { id, left: it.left.unwrap_or_default(), right: it.right.unwrap_or_default(), len: del.max(1), deleted: del > 0 });
    }
    let mut items: Vec<Option<Item>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(items.len());
    for s in integrate_all(&entries, uuid) {
        // A joined or split run's item is emitted once, at its first segment.
        if let Some(it) = items[idx[s.entry]].take() {
            out.push(it);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(a: u16, c: u64, l: (u16, u64), r: (u16, u64), del: u32) -> Item {
        Item {
            parent: None,
            id: Some(Id { author: a, counter: c }),
            left: Some(Id { author: l.0, counter: l.1 }),
            right: Some(Id { author: r.0, counter: r.1 }),
            deleted_length: Some(del),
            value: None,
            extra: vec![],
        }
    }

    fn ids(v: &[Item]) -> Vec<String> {
        v.iter().map(|i| i.id.unwrap().to_string()).collect()
    }

    /// Author 2's UUID sorts below author 1's, as in test-crdt-ordering.rm.
    fn uuid(a: u16) -> [u8; 16] {
        match a {
            1 => [0xec; 16],
            2 => [0x9f; 16],
            _ => [0; 16],
        }
    }

    #[test]
    fn appends_in_order_and_ties_go_to_the_lower_uuid() {
        // A, then Z after A, then two concurrent inserts between A and Z in either order.
        let a = it(1, 16, (0, 0), (0, 0), 0);
        let z = it(1, 17, (1, 16), (0, 0), 0);
        let x = it(2, 18, (1, 16), (1, 17), 0);
        let y = it(1, 18, (1, 16), (1, 17), 0);
        for items in [vec![a.clone(), z.clone(), y.clone(), x.clone()], vec![a.clone(), z.clone(), x.clone(), y.clone()]] {
            assert_eq!(ids(&order(items, &uuid)), ["1:16", "2:18", "1:18", "1:17"]);
        }
        // Rights not yet present: no tie-break, block order (trace section 7).
        assert_eq!(ids(&order(vec![a, y, x, z], &uuid)), ["1:16", "1:18", "2:18", "1:17"]);
    }

    #[test]
    fn an_insert_inside_a_deleted_run_splits_it() {
        // Deleted 1:239 and 1:240 join into one run; 1:241 (left 1:239, right 1:240) goes
        // between them (More_color_highlight_shader_v3.15.4.2.rm, trace section 7).
        let a = it(1, 239, (0, 0), (0, 0), 1);
        let b = it(1, 240, (1, 239), (0, 0), 1);
        let c = it(1, 241, (1, 239), (1, 240), 0);
        let out = order(vec![a, b, c], &uuid);
        // The joined run's item is emitted once, at its first half.
        assert_eq!(ids(&out), ["1:239", "1:241"]);
    }

    #[test]
    fn invalid_origins_are_dropped() {
        let a = it(1, 5, (0, 0), (0, 0), 0);
        let bad = it(1, 6, (1, 9), (0, 0), 0);
        assert_eq!(ids(&order(vec![a, bad], &uuid)), ["1:5"]);
    }

    /// The trace's run over the 13 rmscene fixtures: every group comes out in block order,
    /// except the split in More_color_highlight_shader_v3.15.4.2.rm (1:241 before 1:240).
    #[test]
    fn fixtures_keep_block_order_but_one() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm");
        let mut moved = Vec::new();
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "rm") {
                continue;
            }
            let f = crate::lines::File::read(&std::fs::read(&p).unwrap()).unwrap();
            let uuids: HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
            let uuid = |a: u16| uuids.get(&a).copied().unwrap_or([0; 16]);
            let mut by: HashMap<Id, Vec<Item>> = HashMap::new();
            for (_, i) in f.items() {
                by.entry(i.parent.unwrap()).or_default().push(i.clone());
            }
            for (_, v) in by {
                let block: Vec<String> = ids(&v);
                let got = ids(&order(v, &uuid));
                if got != block {
                    moved.push((p.file_name().unwrap().to_string_lossy().into_owned(), got));
                }
            }
        }
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert_eq!(moved[0].0, "More_color_highlight_shader_v3.15.4.2.rm");
        let g = &moved[0].1;
        let at = |s: &str| g.iter().position(|x| x == s);
        assert!(at("1:241") < at("1:240") || at("1:240").is_none(), "{g:?}");
    }
}
