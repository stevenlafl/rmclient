//! ENHANCEMENT(../tablet qml/device/view/documentview/FormatMenuVirtualKeyboard.qml,
//! TextSelectionMenu.qml; xochitl 3.29.1.0): the format bar. The Windows app has no such bar;
//! its text controls are TextFormattingMenu (ui/textmode.rs `menu`), the Edit menu's Format
//! entries and Ctrl+1..7, Ctrl+B and Ctrl+I, which all stay as they are. The bar offers what the
//! tablet offers above its keyboard (Tab, Undo, Redo, the compact paragraph-style button with
//! its foldout, Bullets, Numbered list, Checkboxes) plus Bold and Italic from the tablet's
//! floating text menu, so a user sees what the format supports. Its layout is ours. Every control
//! runs an existing path: the A:: actions (App::run, so the same enabled checks as the menu and
//! the shortcuts) and, for Tab, the Tab key's indentParagraph (docs/traces/text-mode.md C.2d; the
//! tablet's indentParagraph FUN_00d47bd0 makes the same tests, FUN_00d43a70). Icons are drawn
//! here with egui shapes, not taken from either app.

use super::actions::A;
use crate::textedit::ParagraphStyle;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

/// A control on the bar, left to right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ctl {
    /// indentParagraph (FormatMenuVirtualKeyboard.qml:62-71).
    Tab,
    Undo,
    Redo,
    /// The compact paragraph-style button: opens the foldout.
    Style,
    Bullets,
    Numbered,
    Checkboxes,
    Bold,
    Italic,
}

/// What a button shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon {
    Tab,
    Undo,
    Redo,
    /// Title: a large serif T.
    Title,
    /// Subheading 1: a smaller serif T.
    Subheading,
    /// Subheading 2: a sans T.
    Subheading2,
    /// Body text: a small t.
    Body,
    Bullets,
    Numbered,
    Checkboxes,
    Bold,
    Italic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Button {
    pub ctl: Ctl,
    pub icon: Icon,
    pub enabled: bool,
    /// Drawn inverted: the current paragraph's style, or bold or italic at the cursor.
    pub inverted: bool,
}

/// A foldout row: the action it runs, its label and icon, and whether it is the current style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub action: A,
    pub label: &'static str,
    pub icon: Icon,
    pub selected: bool,
}

/// The text styles of FormatMenuDelegate.qml's formattingOptions, in its order, with the
/// labels it gives them ("Subheading" + " 1" and " 2").
const TEXT_STYLES: [(ParagraphStyle, A, &str, Icon); 4] = [
    (ParagraphStyle::TITLE, A::Title, "Title", Icon::Title),
    (ParagraphStyle::SUBHEADING, A::Subheading, "Subheading 1", Icon::Subheading),
    (ParagraphStyle::SUBHEADING2, A::Subheading2, "Subheading 2", Icon::Subheading2),
    (ParagraphStyle::PARAGRAPH, A::Paragraph, "Body text", Icon::Body),
];

/// What the bar shows for the cursor's paragraph style, the bold and italic state (textStyles,
/// or textSelectionStyles with a selection: TextFormattingUtils.checkTextStyle) and the
/// stack's undoAvailable and redoAvailable.
pub fn buttons(style: Option<ParagraphStyle>, (bold, italic): (bool, bool), undo: bool, redo: bool) -> [Button; 9] {
    let lit = |b: ParagraphStyle| style.is_some_and(|s| s.matches_button(b));
    let current = TEXT_STYLES.iter().find(|t| lit(t.0));
    // UX-FIX(FormatMenuVirtualKeyboard.qml:119): on a paragraph no text style matches (a list
    // item, an image block) currentTextStyle is null and the tablet shows firstTextStyle's
    // icon, Title's serif T, so a list line looks like a title; we show the Body t, not
    // inverted, because no text style is current there.
    let (icon, inverted) = current.map_or((Icon::Body, false), |t| (t.3, true));
    let b = |ctl, icon, enabled, inverted| Button { ctl, icon, enabled, inverted };
    [
        b(Ctl::Tab, Icon::Tab, true, false),
        b(Ctl::Undo, Icon::Undo, undo, false),
        b(Ctl::Redo, Icon::Redo, redo, false),
        b(Ctl::Style, icon, true, inverted),
        b(Ctl::Bullets, Icon::Bullets, true, lit(ParagraphStyle::BULLET)),
        b(Ctl::Numbered, Icon::Numbered, true, lit(ParagraphStyle::NUMBERED)),
        b(Ctl::Checkboxes, Icon::Checkboxes, true, lit(ParagraphStyle::CHECKBOX)),
        // The tablet's TextSelectionMenu marks them `selected`: an icon-only
        // ContextualMenu.Button on Paper takes IconButtonSmall.primary_inverted, whose selected
        // state is a black fill with a white icon (ark controls/ContextualMenu.qml:44-58,
        // tokens/IconButtonSmall.qml), so inverted.
        b(Ctl::Bold, Icon::Bold, true, bold),
        b(Ctl::Italic, Icon::Italic, true, italic),
    ]
}

/// The foldout's rows (the formattingOptions with text), the current one selected
/// (isFormattingButtonSelected, FormatMenuVirtualKeyboard.qml:151-169).
pub fn rows(style: Option<ParagraphStyle>) -> [Row; 4] {
    TEXT_STYLES.map(|(s, action, label, icon)| Row { action, label, icon, selected: style.is_some_and(|c| c.matches_button(s)) })
}

/// The action a control runs; Tab and the style button have none (Tab is the Tab key's
/// indentParagraph, the style button only opens the foldout). The list buttons and the
/// foldout's rows are cycleParagraphStyle, as the tablet's are and as A::Bulletpoint and the
/// rest are here.
pub fn action(c: Ctl) -> Option<A> {
    Some(match c {
        Ctl::Undo => A::Undo,
        Ctl::Redo => A::Redo,
        Ctl::Bullets => A::Bulletpoint,
        Ctl::Numbered => A::NumberedList,
        Ctl::Checkboxes => A::Checkbox,
        Ctl::Bold => A::Bold,
        Ctl::Italic => A::Italic,
        Ctl::Tab | Ctl::Style => return None,
    })
}

/// A click on the bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    Tab,
    Act(A),
}

pub const BUTTON: f32 = 40.0;
const PAD: f32 = 4.0;
const GAP: f32 = 13.0;
pub const HEIGHT: f32 = BUTTON + 2.0 * PAD;
const ROW_W: f32 = 190.0;

/// The bar's own state, kept with text mode.
#[derive(Default)]
pub struct Bar {
    /// textStyleFoldoutOpen.
    pub foldout: bool,
    /// Last frame's button rects, and the foldout's rows when open, for the view's press test.
    pub rects: Vec<(Ctl, Rect)>,
    pub row_rects: Vec<(A, Rect)>,
}

impl Bar {
    /// Whether a press at `p` is the bar's: on a button or a row, or anywhere while the foldout
    /// is open (its overlay MouseArea fills the view and closes it, FormatMenuVirtualKeyboard.qml
    /// 142-148).
    pub fn over(&self, p: Pos2) -> bool {
        self.foldout || self.rects.iter().any(|(_, r)| r.contains(p)) || self.row_rects.iter().any(|(_, r)| r.contains(p))
    }

    /// The bar's width.
    pub fn width() -> f32 {
        9.0 * BUTTON + 3.0 * GAP + 2.0 * PAD
    }

    /// Draws the bar with its bottom-left at `at` and returns the click. The foldout opens
    /// above the style button.
    pub fn ui(&mut self, ui: &egui::Ui, at: Pos2, buttons: &[Button; 9], rows: &[Row; 4]) -> Option<Click> {
        let pal = super::pal();
        let panel = Rect::from_min_size(Pos2::new(at.x, at.y - HEIGHT), Vec2::new(Self::width(), HEIGHT));
        let p = ui.painter();
        p.rect(panel, 4.0, pal.button_face, Stroke::new(1.0, pal.toolbar_gray), egui::StrokeKind::Inside);
        self.rects.clear();
        let mut x = panel.min.x + PAD;
        let mut click = None;
        let mut style_rect = Rect::NOTHING;
        for (i, b) in buttons.iter().enumerate() {
            // Groups: Tab | Undo Redo | styles and lists | Bold Italic.
            if matches!(i, 1 | 3 | 7) {
                let sx = x + GAP / 2.0;
                p.line_segment([Pos2::new(sx, panel.min.y + 10.0), Pos2::new(sx, panel.max.y - 10.0)], Stroke::new(1.0, pal.toolbar_gray));
                x += GAP;
            }
            let r = Rect::from_min_size(Pos2::new(x, panel.min.y + PAD), Vec2::splat(BUTTON));
            x += BUTTON;
            self.rects.push((b.ctl, r));
            if b.ctl == Ctl::Style {
                style_rect = r;
            }
            let sense = if b.enabled { Sense::click() } else { Sense::hover() };
            let resp = ui.interact(r, ui.scope_id().with(("fmtbar", i)), sense);
            let open = b.ctl == Ctl::Style && self.foldout;
            let ink = cell(ui, r, &resp, b.enabled, b.inverted, open);
            paint_icon(ui.painter(), b.icon, r, ink);
            if b.enabled && resp.clicked() {
                click = match b.ctl {
                    Ctl::Style => {
                        self.foldout = !self.foldout;
                        None
                    }
                    Ctl::Tab => Some(Click::Tab),
                    c => action(c).map(Click::Act),
                };
            }
        }
        self.row_rects.clear();
        if self.foldout && click.is_none() {
            let h = rows.len() as f32 * BUTTON;
            let x0 = (style_rect.center().x - ROW_W / 2.0).max(panel.min.x);
            let fold = Rect::from_min_size(Pos2::new(x0, panel.min.y - 6.0 - h), Vec2::new(ROW_W, h));
            let p = ui.painter();
            p.rect(fold.expand(1.0), 4.0, pal.surface, Stroke::new(1.0, pal.toolbar_gray), egui::StrokeKind::Outside);
            for (k, row) in rows.iter().enumerate() {
                let r = Rect::from_min_size(Pos2::new(fold.min.x, fold.min.y + k as f32 * BUTTON), Vec2::new(ROW_W, BUTTON));
                self.row_rects.push((row.action, r));
                let resp = ui.interact(r, ui.scope_id().with(("fmtbar-row", k)), Sense::click());
                let ink = cell(ui, r, &resp, true, row.selected, false);
                paint_icon(ui.painter(), row.icon, Rect::from_min_size(r.min, Vec2::splat(BUTTON)), ink);
                ui.painter().text(Pos2::new(r.min.x + BUTTON + 4.0, r.center().y), egui::Align2::LEFT_CENTER, row.label, egui::FontId::proportional(15.0), ink);
                if resp.clicked() {
                    click = Some(Click::Act(row.action));
                }
            }
            // The overlay: a press anywhere else closes the foldout and does nothing more.
            let outside = ui.input(|i| i.pointer.primary_pressed() && i.pointer.interact_pos().is_some_and(|q| !fold.contains(q) && !style_rect.contains(q)));
            if outside {
                self.foldout = false;
            }
        }
        if matches!(click, Some(Click::Act(a)) if rows.iter().any(|r| r.action == a)) {
            self.foldout = false;
        }
        if click.is_some() && self.foldout {
            // Any other control closes it too (the tablet's overlay would have taken the press).
            self.foldout = false;
        }
        click
    }
}

/// A button's cell: the inverted fill, or the hover and press fills, and the icon colour.
pub fn cell(ui: &egui::Ui, r: Rect, resp: &egui::Response, enabled: bool, inverted: bool, open: bool) -> Color32 {
    let pal = super::pal();
    let p = ui.painter();
    if inverted {
        p.rect_filled(r, 3.0, if enabled && resp.is_pointer_button_down_on() { pal.dark } else { pal.ink });
        return pal.surface;
    }
    if !enabled {
        return pal.ink.gamma_multiply(0.35);
    }
    if resp.is_pointer_button_down_on() {
        p.rect_filled(r, 3.0, pal.gray3);
    } else if resp.hovered() || open {
        p.rect_filled(r, 3.0, pal.gray4);
    }
    pal.ink
}

/// Draws `icon` in a `BUTTON`-square cell `r` with egui shapes (no icon files).
pub fn paint_icon(p: &egui::Painter, icon: Icon, r: Rect, ink: Color32) {
    let s = r.width().min(r.height());
    let c = r.center();
    let at = |x: f32, y: f32| Pos2::new(c.x + x * s, c.y + y * s);
    let line = |a: Pos2, b: Pos2, w: f32| {
        p.line_segment([a, b], Stroke::new(w, ink));
    };
    let w = (s / 20.0).max(1.5);
    match icon {
        Icon::Tab => {
            line(at(-0.25, 0.0), at(0.15, 0.0), w);
            line(at(0.15, 0.0), at(0.03, -0.11), w);
            line(at(0.15, 0.0), at(0.03, 0.11), w);
            line(at(0.24, -0.17), at(0.24, 0.17), w);
        }
        Icon::Undo | Icon::Redo => {
            let flip = if icon == Icon::Redo { -1.0 } else { 1.0 };
            let (cx, cy, rad) = (0.02 * flip, 0.06, 0.2);
            // An arc over the top from the start end round to the other, the arrowhead at the
            // start pointing down.
            let pts: Vec<Pos2> = (0..=16)
                .map(|k| {
                    let t = std::f32::consts::PI * (1.0 - k as f32 / 16.0);
                    at(cx + flip * rad * t.cos(), cy - rad * t.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(w, ink)));
            // The arc starts at (cx - flip * rad, cy); the head points down below it.
            let tip = at(cx - flip * rad, cy + 0.07);
            line(tip, at(cx - flip * rad - flip * 0.09, cy - 0.02), w);
            line(tip, at(cx - flip * rad + flip * 0.08, cy - 0.03), w);
        }
        Icon::Title | Icon::Subheading => {
            let k = if icon == Icon::Title { 1.0 } else { 0.72 };
            serif_t(&line, &at, k, w * if icon == Icon::Title { 1.3 } else { 1.0 });
        }
        Icon::Subheading2 => {
            let (h, half) = (0.24, 0.17);
            line(at(-half, -h), at(half, -h), w * 1.3);
            line(at(0.0, -h), at(0.0, h), w * 1.3);
        }
        Icon::Body => {
            // A small t: a stem with a hook to the right at its foot and a short crossbar.
            let pts = vec![at(-0.03, -0.17), at(-0.03, 0.1), at(0.0, 0.15), at(0.06, 0.16), at(0.1, 0.13)];
            p.add(egui::Shape::line(pts, Stroke::new(w, ink)));
            line(at(-0.11, -0.06), at(0.08, -0.06), w);
        }
        Icon::Bullets | Icon::Numbered | Icon::Checkboxes => {
            for (k, y) in [-0.2f32, 0.0, 0.2].into_iter().enumerate() {
                line(at(-0.06, y), at(0.27, y), w);
                match icon {
                    Icon::Bullets => {
                        p.circle_filled(at(-0.19, y), s * 0.04, ink);
                    }
                    Icon::Numbered => {
                        p.text(at(-0.19, y), egui::Align2::CENTER_CENTER, ["1", "2", "3"][k], egui::FontId::proportional(s * 0.22), ink);
                    }
                    _ => {
                        let b = Rect::from_center_size(at(-0.19, y), Vec2::splat(s * 0.13));
                        p.rect_stroke(b, 1.0, Stroke::new(w * 0.8, ink), egui::StrokeKind::Inside);
                    }
                }
            }
        }
        Icon::Bold => {
            // A heavy B: the glyph drawn a few times, a fraction of a point apart.
            let font = egui::FontId::proportional(s * 0.55);
            for dx in [-0.6f32, 0.0, 0.6] {
                for dy in [-0.3f32, 0.3] {
                    p.text(c + Vec2::new(dx, dy), egui::Align2::CENTER_CENTER, "B", font.clone(), ink);
                }
            }
        }
        Icon::Italic => {
            line(at(0.07, -0.22), at(-0.07, 0.22), w * 1.2);
            line(at(-0.03, -0.22), at(0.17, -0.22), w);
            line(at(-0.17, 0.22), at(0.03, 0.22), w);
        }
    }
}

/// A serif T scaled by `k`: the crossbar with its two drops, the stem and its foot.
fn serif_t(line: &dyn Fn(Pos2, Pos2, f32), at: &dyn Fn(f32, f32) -> Pos2, k: f32, w: f32) {
    let (h, half) = (0.25 * k, 0.21 * k);
    line(at(-half, -h), at(half, -h), w);
    line(at(-half, -h), at(-half, -h + 0.08 * k), w * 0.8);
    line(at(half, -h), at(half, -h + 0.08 * k), w * 0.8);
    line(at(0.0, -h), at(0.0, h), w);
    line(at(-0.08 * k, h), at(0.08 * k, h), w * 0.8);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text paragraph lights the style button with its own icon; a list line shows the Body
    /// t, not inverted, and lights its list button (the UX-FIX for FormatMenuVirtualKeyboard.qml
    /// 119); bold and italic follow the state given; undo and redo follow the stack.
    #[test]
    fn the_buttons_follow_the_paragraph_and_the_stack() {
        let get = |b: &[Button; 9], c: Ctl| *b.iter().find(|x| x.ctl == c).unwrap();
        let title = buttons(Some(ParagraphStyle::TITLE), (false, false), false, false);
        assert_eq!(get(&title, Ctl::Style), Button { ctl: Ctl::Style, icon: Icon::Title, enabled: true, inverted: true });
        assert!(!get(&title, Ctl::Undo).enabled && !get(&title, Ctl::Redo).enabled);
        assert!(title.iter().filter(|b| b.inverted).count() == 1);
        for (s, icon) in [(ParagraphStyle::SUBHEADING, Icon::Subheading), (ParagraphStyle::SUBHEADING2, Icon::Subheading2), (ParagraphStyle::PARAGRAPH, Icon::Body), (ParagraphStyle::PLAIN, Icon::Body)] {
            let b = get(&buttons(Some(s), (false, false), true, false), Ctl::Style);
            assert_eq!((b.icon, b.inverted), (icon, true), "{s:?}");
        }
        let indented_check = ParagraphStyle { kind: 3, props: 0x111 };
        for (s, lit) in [(ParagraphStyle::BULLET, Ctl::Bullets), (ParagraphStyle::NUMBERED, Ctl::Numbered), (indented_check, Ctl::Checkboxes)] {
            let b = buttons(Some(s), (true, false), true, true);
            assert_eq!(get(&b, Ctl::Style), Button { ctl: Ctl::Style, icon: Icon::Body, enabled: true, inverted: false }, "{s:?}");
            let on: Vec<Ctl> = b.iter().filter(|x| x.inverted).map(|x| x.ctl).collect();
            assert_eq!(on, vec![lit, Ctl::Bold]);
            assert!(get(&b, Ctl::Undo).enabled && get(&b, Ctl::Redo).enabled);
        }
        let none = buttons(None, (false, true), false, false);
        assert_eq!((get(&none, Ctl::Style).icon, get(&none, Ctl::Style).inverted), (Icon::Body, false));
        assert!(get(&none, Ctl::Italic).inverted);
    }

    /// The foldout lists the four text styles in the tablet's order with its labels, the
    /// current one selected; each runs its action.
    #[test]
    fn the_foldout_lists_the_text_styles() {
        let r = rows(Some(ParagraphStyle::SUBHEADING));
        assert_eq!(r.map(|x| x.label), ["Title", "Subheading 1", "Subheading 2", "Body text"]);
        assert_eq!(r.map(|x| x.action), [A::Title, A::Subheading, A::Subheading2, A::Paragraph]);
        assert_eq!(r.map(|x| x.selected), [false, true, false, false]);
        assert!(rows(Some(ParagraphStyle::BULLET)).iter().all(|x| !x.selected));
        assert_eq!(action(Ctl::Bullets), Some(A::Bulletpoint));
        assert_eq!(action(Ctl::Tab), None);
    }
}
