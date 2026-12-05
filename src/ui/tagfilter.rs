//! TagFilter (qml/client/elements/TagFilter.qml), shared by the tags view (TagsView.qml:293)
//! and the page overview (PageOverview.qml:293): the tag pills in a Flow of at most 3 rows and
//! 50 tags until "View all" expands it, `_tagMap` (what the pills show as selected, changed at
//! once by a click) and `selectedTags` (what the views filter by), which follows `_tagMap` only
//! when the 100 ms `selectedFilter` timer (updateDelay) fires. canLongpress is false in both
//! views, so the press-and-hold edit mode is not built.

use super::pal;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Vec2};

/// updateDelay, in seconds.
pub const UPDATE_DELAY: f64 = 0.1;
/// maxTagsInFilter.
pub const MAX_TAGS: usize = 50;
/// Values.tagPillHeight.
const PILL_H: f32 = 27.0;
/// Values.baseMargin.
const MARGIN: f32 = 8.0;

#[derive(Debug, Default, Clone)]
pub struct TagFilter {
    /// `_tagMap` in the order its keys were first set: a toggle sets a tag to 1 or back to 0,
    /// and the key stays.
    map: Vec<(String, bool)>,
    /// `selectedTags`.
    pub selected: Vec<String>,
    /// `expanded` ("View all" / "View less").
    pub expanded: bool,
    /// When `selectedFilter` fires, if it is running.
    due: Option<f64>,
    /// reset() came from where there is no clock: the timer starts at the next tick.
    restart: bool,
}

/// Whether `k` is a JavaScript array index (a canonical integer below 2^32 - 1), which
/// Object.keys lists first, in ascending order, before the other keys in insertion order.
fn array_index(k: &str) -> Option<u64> {
    let canonical = !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) && (k == "0" || !k.starts_with('0'));
    k.parse::<u64>().ok().filter(|n| canonical && *n < u64::from(u32::MAX))
}

impl TagFilter {
    /// Whether the pill for `tag` shows as selected (`_tagMap[tag] === 1`).
    pub fn is_on(&self, tag: &str) -> bool {
        self.map.iter().any(|(t, on)| t == tag && *on)
    }

    /// `Object.keys(_tagMap).filter(x => _tagMap[x] === 1)`.
    fn keys(&self) -> Vec<String> {
        let mut index: Vec<(u64, &String)> = self.map.iter().filter(|(_, on)| *on).filter_map(|(t, _)| array_index(t).map(|n| (n, t))).collect();
        index.sort();
        let mut out: Vec<String> = index.into_iter().map(|(_, t)| t.clone()).collect();
        out.extend(self.map.iter().filter(|(t, on)| *on && array_index(t).is_none()).map(|(t, _)| t.clone()));
        out
    }

    /// A pill's onClicked: toggle the tag in `_tagMap` and restart the timer.
    pub fn toggle(&mut self, tag: &str, now: f64) {
        match self.map.iter_mut().find(|(t, _)| t == tag) {
            Some((_, on)) => *on = !*on,
            None => self.map.push((tag.to_owned(), true)),
        }
        self.due = Some(now + UPDATE_DELAY);
    }

    /// reset() (onVisibleChanged, and the tags view after its tag popup): `expanded` false,
    /// `_tagMap` emptied, and the timer restarted, so `selectedTags` empties 100 ms after the
    /// next frame.
    pub fn reset(&mut self) {
        self.expanded = false;
        self.map.clear();
        self.due = None;
        self.restart = true;
    }

    /// selectTags(tags): both at once, no timer.
    #[cfg(test)]
    pub fn select_tags(&mut self, tags: &[String]) {
        self.map = tags.iter().map(|t| (t.clone(), true)).collect();
        self.selected = tags.to_vec();
    }

    /// Runs the timer: true when `selectedTags` was just updated.
    pub fn tick(&mut self, now: f64) -> bool {
        if std::mem::take(&mut self.restart) {
            self.due = Some(now + UPDATE_DELAY);
        }
        match self.due {
            Some(t) if now >= t => {
                self.due = None;
                self.selected = self.keys();
                true
            }
            _ => false,
        }
    }

    /// The filter at `top_left`, `width` wide, for these tags (`tags`, in the view's order):
    /// TagPills in a Flow (spacing 20 * scale, padding 10 * scale) inside tagsContent, which is
    /// 20 * scale narrower; at most 50 tags and 3 rows (maxTagRows) until expanded. "View all"
    /// / "View less" sits at tagsContent's bottom right, baseMargin in, and shows when the rows
    /// overflow, when the last pill would sit under it (_viewAllOverlapsLastTag), past 50 tags,
    /// or while expanded; a pill under it is hidden (opacity 0). Returns the item's height,
    /// max(60 * scale, tagsContent). Values.scale is 0.5 on the desktop. APPROX: the height
    /// does not animate (Behavior on height, 140 ms OutCubic).
    pub fn ui(&mut self, ui: &mut egui::Ui, top_left: Pos2, width: f32, tags: &[String]) -> f32 {
        const SPACING: f32 = 10.0;
        const PAD: f32 = 5.0;
        let now = ui.input(|i| i.time);
        if self.tick(now) {
            ui.ctx().request_repaint();
        }
        if let Some(t) = self.due {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((t - now).max(0.0)));
        }
        let content_w = width - 10.0;
        let font = FontId::proportional(14.0);
        let shown = if self.expanded { tags } else { &tags[..tags.len().min(MAX_TAGS)] };
        let mut boxes = Vec::with_capacity(shown.len());
        let (mut x, mut y) = (PAD, PAD);
        for t in shown {
            let tw = ui.fonts_mut(|f| f.layout_no_wrap(t.clone(), font.clone(), pal().dark).size().x);
            // TagPill: the label at least 100 * scale wide, plus 50 * scale.
            let w = tw.max(50.0) + 25.0;
            if x > PAD && x + w > content_w - PAD {
                x = PAD;
                y += PILL_H + SPACING;
            }
            boxes.push(Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, PILL_H)));
            x += w + SPACING;
        }
        let implicit = if boxes.is_empty() { 2.0 * PAD } else { y + PILL_H + PAD };
        let max_rows = 3.0 * (PILL_H + SPACING);
        let flow_h = if self.expanded { implicit } else { implicit.min(max_rows) };
        let content_h = flow_h + if self.expanded { 30.0 } else { 0.0 };
        let height = content_h.max(30.0);
        let label = if self.expanded { "View less" } else { "View all" };
        let lw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), FontId::proportional(16.0), pal().dark).size().x);
        let button = Rect::from_min_max(
            Pos2::new(top_left.x + content_w - MARGIN - lw - 20.0, top_left.y + content_h - MARGIN - 24.0),
            Pos2::new(top_left.x + content_w - MARGIN, top_left.y + content_h - MARGIN),
        );
        let overlaps = |b: &Rect| top_left.x + b.max.x > button.min.x && top_left.y + b.max.y > button.min.y;
        let last_overlaps = !self.expanded && boxes.last().is_some_and(overlaps);
        let view_all = implicit > flow_h || last_overlaps || self.expanded || tags.len() > MAX_TAGS;
        let mut toggled = None;
        for (t, b) in shown.iter().zip(&boxes) {
            let r = b.translate(top_left.to_vec2());
            // Clipped below the third row, or under the button.
            if b.max.y > flow_h || overlaps(b) {
                continue;
            }
            let resp = ui.interact(r.expand(10.0), ui.scope_id().with(("tag-filter", t)), Sense::click());
            let on = self.is_on(t);
            let fill = if on || resp.is_pointer_button_down_on() { pal().dark } else if resp.hovered() { pal().gray3 } else { pal().gray4 };
            ui.painter().rect_filled(r, PILL_H / 2.0, fill);
            let text = if on { pal().light } else { pal().dark };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t, font.clone(), text);
            if resp.clicked() {
                toggled = Some(t.clone());
            }
        }
        if let Some(t) = toggled {
            self.toggle(&t, now);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(UPDATE_DELAY));
        }
        if view_all {
            let resp = ui.interact(button, ui.scope_id().with("tag-filter-view-all"), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(button, 4.0, pal().gray3);
            }
            let arrow = if self.expanded { "\u{25b4}" } else { "\u{25be}" };
            ui.painter().text(Pos2::new(button.min.x, button.center().y), Align2::LEFT_CENTER, label, FontId::proportional(16.0), pal().dark);
            ui.painter().text(Pos2::new(button.max.x, button.center().y), Align2::RIGHT_CENTER, arrow, FontId::proportional(16.0), pal().dark);
            if resp.clicked() {
                self.expanded = !self.expanded;
            }
        }
        height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click shows on the pill at once; selectedTags follows only when the 100 ms timer
    /// fires, and a second click restarts it.
    #[test]
    fn selected_tags_follow_the_pills_after_100_ms() {
        let mut f = TagFilter::default();
        f.toggle("a", 1.0);
        assert!(f.is_on("a"));
        assert!(f.selected.is_empty());
        assert!(!f.tick(1.05));
        f.toggle("b", 1.05);
        assert!(!f.tick(1.1), "restarted by the second click");
        assert!(f.tick(1.16));
        assert_eq!(f.selected, ["a", "b"]);
    }

    /// reset() unselects the pills at once and empties selectedTags 100 ms later.
    #[test]
    fn a_reset_empties_selected_tags_100_ms_later() {
        let mut f = TagFilter::default();
        f.select_tags(&["a".into()]);
        f.expanded = true;
        f.reset();
        assert!(!f.is_on("a") && !f.expanded);
        assert!(!f.tick(5.0));
        assert_eq!(f.selected, ["a"], "the views still filter for 100 ms");
        assert!(f.tick(5.1));
        assert!(f.selected.is_empty());
    }

    /// Object.keys order: a key toggled off and on keeps its first place, and array-index
    /// names come first in ascending order.
    #[test]
    fn selected_tags_keep_object_keys_order() {
        let mut f = TagFilter::default();
        for t in ["work", "10", "home", "2", "007"] {
            f.toggle(t, 0.0);
        }
        f.toggle("work", 0.0);
        f.toggle("work", 0.0);
        f.tick(1.0);
        assert_eq!(f.selected, ["2", "10", "work", "home", "007"]);
    }
}
