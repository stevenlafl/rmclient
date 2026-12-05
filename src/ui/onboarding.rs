//! The client-edit tutorial: Onboarding.qml's `clientEdit` state and the OnboardingClientEdit
//! overlay with its OnboardingDialog and three OnboardingPages (docs/app/main.md 7,
//! dialogs.md 3.12).
//!
//! When it shows (observed): DocumentView.open shows it when the opened document is a Notebook
//! and `ready` (UserInfo.featureToggles.clientEdit and not completed, DocumentView.qml:87-90),
//! and Help > `Restart the tutorial` (or the settings page's) shows it. show() runs
//! Onboarding.reset() first. Skip or Close (navDone) goes back to the first page, stores
//! completed = true and hides it. While it shows, ActionManager.active is false
//! (main.qml:108-109) and it eats every click (common/Background.qml).
//!
//! Storage: OnboardingState writes `completed` with Settings.setRawValue("Onboarding",
//! "ClientEdit") whenever it changes after load, and reads it with rawValue, which turns a
//! stored "true" / "false" string into a bool (FUN_1403933d0); unset reads as false
//! (OnboardingState.qml). rmclient keeps it as `Onboarding/ClientEdit` in settings.json.

use super::pal;
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, Vec2};

/// The pages: image, title, then the description paragraphs (OnboardingClientEdit.qml:10-76).
/// Rich text: `<b>` bold, `<a href>` a link; `&#xa0;` is a no-break space.
pub const PAGES: [(&str, &str, &[&str]); 3] = [
    (
        "Onboarding_1_Desktop_notetaking.svg",
        "Desktop note-taking",
        &["You can now use the app to type, edit, and create notes. Tap into the distraction-free qualities of writing on your paper\u{a0}tablet here."],
    ),
    (
        "Onboarding_2_Text_and_handwriting_combined.svg",
        "Text and handwriting combined",
        &["View and refine what you've written on your reMarkable, type out longer drafts, and copy and paste text from your other documents."],
    ),
    (
        "Onboarding_3_Sharing_and_organizing_notes.svg",
        "Sharing and organizing notes",
        &[
            "Create notebooks or quick sheets to capture ideas or sort them using <b>Pages</b>. Easily rearrange and share your content with others.",
            "<a href='https://remarkable.com/using-remarkable'><font color=#111111><b>Find more tips on Using reMarkable</b></font></a>",
        ],
    ),
];

/// What the overlay asks the shell for.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// A link in a page: PlatformHelpers.openUrl.
    OpenUrl(String),
}

#[derive(Default)]
pub struct Onboarding {
    /// OnboardingClientEdit.visible.
    pub visible: bool,
    /// Onboarding.clientEdit.completed.
    pub completed: bool,
    /// OnboardingDialog.currentPage.
    pub page: usize,
    /// Whether changes reach settings.json (off in unit tests, which must not touch the real
    /// config).
    save: bool,
    images: Vec<Option<egui::TextureHandle>>,
}

impl Onboarding {
    /// The state at start: `completed` as stored, not visible.
    pub fn load() -> Onboarding {
        if cfg!(test) {
            // As after the tutorial: the shell's tests open notebooks with actions live.
            return Onboarding { completed: true, ..Default::default() };
        }
        let completed = crate::store::load_settings().onboarding_client_edit.unwrap_or(false);
        Onboarding { completed, save: true, ..Default::default() }
    }

    /// `ready`: clientEdit is on and the tutorial was not completed.
    pub fn ready(&self, client_edit: bool) -> bool {
        client_edit && !self.completed
    }

    /// show(): Onboarding.reset() (completed = false), then visible.
    pub fn show(&mut self) {
        self.set_completed(false);
        self.visible = true;
    }

    /// navDone (onSkipped, onFinished): back to the first page, completed, hidden.
    fn done(&mut self) {
        self.page = 0;
        self.set_completed(true);
        self.visible = false;
    }

    /// onCompletedChanged: stored only when the value changes.
    fn set_completed(&mut self, v: bool) {
        if self.completed == v {
            return;
        }
        self.completed = v;
        if self.save {
            let mut s = crate::store::load_settings();
            s.onboarding_client_edit = Some(v);
            if let Err(e) = crate::store::save_settings(&s) {
                log::warn!("saving settings: {e:#}");
            }
        }
    }

    /// next(): the next page, or finished after the last.
    pub fn next(&mut self) {
        if self.page + 1 >= PAGES.len() {
            self.done();
        } else {
            self.page += 1;
        }
    }

    /// back(): the previous page, if any.
    pub fn back(&mut self) {
        self.page = self.page.saturating_sub(1);
    }

    /// skipped: navDone.
    pub fn skip(&mut self) {
        self.done();
    }

    /// primaryButtonText: `Close` on the last page, `Learn more` on the first, else `Next`.
    pub fn primary_text(&self) -> &'static str {
        if self.page == PAGES.len() - 1 {
            "Close"
        } else if self.page == 0 {
            "Learn more"
        } else {
            "Next"
        }
    }

    /// The overlay takes the focus while it shows (OnboardingClientEdit.qml:26-27), so keys never
    /// reach the view under it: Escape does not close the notebook behind the tutorial.
    /// UX-FIX(OnboardingDialog.qml): the app handles no keys here; Left and Right go back and
    /// forward (Right on the last page does not close it) and Escape skips, as a carousel does
    /// (Steven, 2026-12-05).
    pub fn take_keys(&mut self, ctx: &egui::Context) {
        if self.visible {
            let pressed = |k| ctx.input(|i| i.key_pressed(k));
            if pressed(egui::Key::ArrowLeft) {
                self.back();
            } else if pressed(egui::Key::ArrowRight) && self.page + 1 < PAGES.len() {
                self.next();
            } else if pressed(egui::Key::Escape) {
                self.skip();
            }
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_))));
        }
    }

    /// The overlay over the whole window (main.qml:515-519): black at 0.7, the 512 x 686
    /// dialog centred (1024 and 1372 x Values.scale 0.5). Every click lands here.
    pub fn ui(&mut self, ctx: &egui::Context) -> Vec<Out> {
        let mut out = Vec::new();
        if !self.visible {
            return out;
        }
        egui::Area::new(egui::Id::unique("onboarding-overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                let screen = ctx.content_rect();
                ui.set_min_size(screen.size());
                // Background: a full-window MouseArea that takes every click.
                ui.interact(screen, ui.scope_id().with("eat"), Sense::click_and_drag());
                ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha((0.7 * 255.0) as u8));
                self.dialog(ui, screen, &mut out);
            });
        out
    }

    fn dialog(&mut self, ui: &mut egui::Ui, screen: Rect, out: &mut Vec<Out>) {
        let r = Rect::from_center_size(screen.center(), Vec2::new(512.0, 686.0));
        let p = ui.painter().clone();
        // RaisedRectangleBorder: a dark 3D shadow 8 px down and right.
        p.rect_filled(r.translate(Vec2::splat(8.0)), 0.0, Color32::BLACK);
        // The body: Colors.light with a 1 px Colors.dark border.
        p.rect(r, 0.0, pal().light, Stroke::new(1.0, pal().dark), egui::StrokeKind::Inside);
        let last = self.page == PAGES.len() - 1;
        // Skip: Ark tertiary, 8 from the top right, hidden on the last page.
        let skip = Rect::from_min_size(Pos2::new(r.max.x - 8.0 - 80.0, r.min.y + 8.0), Vec2::new(80.0, 40.0));
        if !last && text_button(ui, skip, "Skip", Kind::Tertiary, None) {
            self.skip();
            return;
        }
        // Bottom: the 60 px page indicator strip, then the buttons (40 above, 215 wide, 16
        // apart, 2 px side margins).
        let strip = Rect::from_min_max(Pos2::new(r.min.x, r.max.y - 2.0 - 60.0), Pos2::new(r.max.x, r.max.y - 2.0));
        let mut go = None;
        for i in 0..PAGES.len() {
            // PageIndicator: radius 4, 16 apart, 2 px border, filled for the current page.
            let c = Pos2::new(strip.center().x + (i as f32 - 1.0) * (8.0 + 16.0), strip.center().y);
            // UX-FIX(OnboardingDialog.qml:160-167): the app's PageIndicator only shows the page;
            // each dot here is also a button to its page (Steven, 2026-12-05).
            let resp = ui.interact(Rect::from_center_size(c, Vec2::splat(20.0)), ui.scope_id().with(("onboarding-dot", i)), Sense::click());
            if resp.hovered() && i != self.page {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                p.circle_filled(c, 9.0, pal().gray4);
            }
            if i == self.page {
                p.circle_filled(c, 4.0, pal().dark);
            } else {
                p.circle_stroke(c, 3.0, Stroke::new(2.0, pal().dark));
            }
            if resp.on_hover_text(format!("Page {}", i + 1)).clicked() {
                go = Some(i);
            }
        }
        if let Some(i) = go {
            self.page = i;
            return;
        }
        // UX-FIX(OnboardingDialog.qml): side arrows, as a carousel has, outside the card on the
        // dimmed overlay (inside they would cover the text): back on the left from the second
        // page, forward on the right up to the last (Steven, 2026-12-05).
        let side = |x: f32| Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::splat(48.0));
        if self.page > 0 && icon_button(ui, side(r.min.x - 16.0 - 24.0), "chevron_left") {
            self.back();
            return;
        }
        if self.page + 1 < PAGES.len() && icon_button(ui, side(r.max.x + 8.0 + 16.0 + 24.0), "chevron_right") {
            self.next();
            return;
        }
        let by = strip.min.y - 40.0;
        let both = self.page != 0;
        let total = if both { 215.0 * 2.0 + 16.0 } else { 215.0 };
        let mut x = r.center().x - total / 2.0;
        if both {
            if text_button(ui, Rect::from_min_size(Pos2::new(x, by), Vec2::new(215.0, 40.0)), "Back", Kind::Secondary, Some("arrow_left")) {
                self.back();
                return;
            }
            x += 215.0 + 16.0;
        }
        // UX-FIX(OnboardingDialog.qml:140-146): "Learn more" is the app's Next; an arrow after it
        // (and after Next) says it moves on, where the label alone reads like a link
        // (Steven, 2026-12-05). Close has none.
        let arrow = (!last).then_some("arrow_right");
        if text_button(ui, Rect::from_min_size(Pos2::new(x, by), Vec2::new(215.0, 40.0)), self.primary_text(), Kind::Primary, arrow) {
            self.next();
            return;
        }
        // The page (OnboardingPage): 32 px side margins, 28 above the 200 px image, the title
        // 24 px bold gray1 28 below it on a 40 px line, then each paragraph 16 px + 16.
        let (image, title, paras) = PAGES[self.page];
        let left = r.min.x + 1.0 + 32.0;
        let width = r.width() - 2.0 - 64.0;
        let mut y = skip.max.y + 28.0;
        if let Some(t) = self.image(ui.ctx(), self.page, image) {
            let s = t.resolution_vec2();
            let h = 200.0;
            let w = s.x / s.y * h;
            let ir = Rect::from_min_size(Pos2::new(left + (width - w) / 2.0, y), Vec2::new(w, h));
            p.image(t.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        y += 200.0 + 28.0;
        let g = p.layout(title.into(), FontId::proportional(24.0), pal().dark, width);
        let gh = g.size().y.max(40.0);
        p.galley(Pos2::new(left, y + (40.0 - g.size().y).max(0.0) / 2.0), g, pal().dark);
        y += gh;
        for para in paras {
            let (text, link) = rich(para);
            let col = if link.is_some() { pal().onboarding_link } else { pal().dark };
            let g = p.layout(text, FontId::proportional(16.0), col, width);
            let gr = Rect::from_min_size(Pos2::new(left, y), g.size());
            if let Some(url) = link {
                p.line_segment([gr.left_bottom(), gr.right_bottom()], Stroke::new(1.0, col));
                let resp = ui.interact(gr, ui.scope_id().with(("onboarding-link", y as i32)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    out.push(Out::OpenUrl(url));
                }
            }
            y += g.size().y + 16.0;
            p.galley(gr.min, g, col);
        }
    }

    /// The page image from the app's resources (`qml/client/desktop/images/<name>` under
    /// crate::text::resources_dir), drawn 200 px high; none without them.
    fn image(&mut self, ctx: &egui::Context, page: usize, name: &str) -> Option<egui::TextureHandle> {
        if self.images.len() < PAGES.len() {
            self.images = (0..PAGES.len())
                .map(|i| {
                    let path = crate::text::resources_dir()?.join("qml/client/desktop/images").join(PAGES[i].0);
                    let svg = std::fs::read_to_string(path).ok()?;
                    let img = render_svg(&svg, (200.0 * ctx.pixels_per_point()) as u32)?;
                    Some(ctx.load_texture(format!("onboarding-{i}"), img, egui::TextureOptions::LINEAR))
                })
                .collect();
        }
        let _ = name;
        self.images[page].clone()
    }
}

/// The description's text and its link: the onboarding strings use only `<b>`, `<font>` and
/// one `<a href='...'>`, and `&#xa0;` (already a character in PAGES).
pub fn rich(s: &str) -> (String, Option<String>) {
    let link = s.split_once("href='").and_then(|(_, r)| r.split_once('\'')).map(|(u, _)| u.to_string());
    let mut text = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    (text, link)
}

#[derive(Clone, Copy)]
enum Kind {
    Primary,
    Secondary,
    Tertiary,
}

/// An Ark button: primary filled dark, secondary outlined, tertiary text only. `arrow`, an ark
/// icon, goes after the text (`arrow_right`) or before it (`arrow_left`).
fn text_button(ui: &mut egui::Ui, r: Rect, text: &str, kind: Kind, arrow: Option<&str>) -> bool {
    let resp = ui.interact(r, ui.scope_id().with(("onboarding-btn", text)), Sense::click());
    let p = ui.painter();
    let (fill, fg) = match kind {
        Kind::Primary => (pal().dark, pal().light),
        Kind::Secondary | Kind::Tertiary => (if resp.hovered() { pal().gray4 } else { Color32::TRANSPARENT }, pal().dark),
    };
    p.rect_filled(r, 4.0, fill);
    if let Kind::Secondary = kind {
        p.rect_stroke(r, 4.0, Stroke::new(1.0, pal().dark), egui::StrokeKind::Inside);
    }
    let Some(icon) = arrow else {
        p.text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(15.0), fg);
        return resp.clicked();
    };
    // Text and a 16 px icon 8 apart, centred together.
    let g = p.layout_no_wrap(text.into(), FontId::proportional(15.0), fg);
    let w = g.size().x + 8.0 + 16.0;
    let x0 = r.center().x - w / 2.0;
    let (tx, ix) = if icon == "arrow_left" { (x0 + 24.0, x0 + 8.0) } else { (x0, x0 + g.size().x + 8.0 + 8.0) };
    p.galley(Pos2::new(tx, r.center().y - g.size().y / 2.0), g, fg);
    super::icons::paint(ui, icon, Pos2::new(ix, r.center().y), 16.0, fg);
    resp.clicked()
}

/// A 48 px round button on the overlay: a 32 px ark icon in the card's colour, on a faint disc
/// that brightens on hover.
fn icon_button(ui: &mut egui::Ui, r: Rect, icon: &str) -> bool {
    let resp = ui.interact(r, ui.scope_id().with(("onboarding-side", icon)), Sense::click());
    let disc = if resp.hovered() { 0.3 } else { 0.12 };
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    ui.painter().circle_filled(r.center(), 24.0, pal().light.gamma_multiply(disc));
    super::icons::paint(ui, icon, r.center(), 32.0, pal().light);
    resp.clicked()
}

/// The onboarding SVGs (Illustrator exports: `path`, `polygon` and `rect` filled with the one
/// `.st0` class colour, #1D1D1B) drawn `h` px high, viewBox stretched to fit. Looks only; the
/// app draws them through QtSvg.
pub fn render_svg(svg: &str, h: u32) -> Option<egui::ColorImage> {
    let doc = roxmltree::Document::parse(svg).ok()?;
    let root = doc.root_element();
    let vb: Vec<f64> = root.attribute("viewBox")?.split([' ', ',']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    let [_, _, vw, vh] = vb[..] else { return None };
    let s = h as f64 / vh;
    let w = (vw * s).round() as u32;
    let mut pm = tiny_skia::Pixmap::new(w.max(1), h.max(1))?;
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(0x1d, 0x1d, 0x1b, 0xff);
    paint.anti_alias = true;
    let xf = tiny_skia::Transform::from_scale(s as f32, s as f32);
    for n in root.descendants().filter(|n| n.is_element()) {
        let bez = match n.tag_name().name() {
            "path" => kurbo::BezPath::from_svg(n.attribute("d")?).ok()?,
            "polygon" => {
                let v: Vec<f64> = n.attribute("points")?.split([' ', ',', '\n', '\t', '\r']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
                let mut b = kurbo::BezPath::new();
                for (i, c) in v.chunks_exact(2).enumerate() {
                    if i == 0 {
                        b.move_to((c[0], c[1]));
                    } else {
                        b.line_to((c[0], c[1]));
                    }
                }
                b.close_path();
                b
            }
            "rect" => {
                let f = |k: &str| n.attribute(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                kurbo::Shape::to_path(&kurbo::Rect::new(f("x"), f("y"), f("x") + f("width"), f("y") + f("height")), 0.1)
            }
            _ => continue,
        };
        let mut pb = tiny_skia::PathBuilder::new();
        for el in bez.elements() {
            use kurbo::PathEl::*;
            match *el {
                MoveTo(p) => pb.move_to(p.x as f32, p.y as f32),
                LineTo(p) => pb.line_to(p.x as f32, p.y as f32),
                QuadTo(a, p) => pb.quad_to(a.x as f32, a.y as f32, p.x as f32, p.y as f32),
                CurveTo(a, b, p) => pb.cubic_to(a.x as f32, a.y as f32, b.x as f32, b.y as f32, p.x as f32, p.y as f32),
                ClosePath => pb.close(),
            }
        }
        if let Some(path) = pb.finish() {
            pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, xf, None);
        }
    }
    // tiny-skia holds premultiplied RGBA.
    Some(egui::ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_show_and_done_follow_onboarding_client_edit() {
        assert!(!Onboarding::load().save, "unit tests never write settings.json");
        let mut o = Onboarding::default();
        assert!(!o.ready(false), "needs the clientEdit toggle");
        assert!(o.ready(true));
        o.show();
        assert!(o.visible && o.page == 0);
        assert_eq!(o.primary_text(), "Learn more");
        o.next();
        assert_eq!((o.page, o.primary_text()), (1, "Next"));
        o.next();
        assert_eq!((o.page, o.primary_text()), (2, "Close"));
        o.back();
        assert_eq!(o.page, 1);
        o.next();
        o.next();
        assert!(!o.visible && o.completed && o.page == 0, "Close is navDone");
        assert!(!o.ready(true), "a completed tutorial does not show on open");
        // Restart the tutorial: reset, then show.
        o.show();
        assert!(o.visible && !o.completed);
        o.next();
        o.skip();
        assert!(!o.visible && o.completed && o.page == 0, "Skip is navDone");
    }

    /// The UX-FIX navigation (Steven, 2026-12-05): Left and Right move between pages without
    /// closing on the last, Escape skips, a dot goes to its page, the side arrows go back and on.
    #[test]
    fn keys_dots_and_side_arrows_move_between_pages() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1270.0, 875.0));
        let frame = |o: &mut Onboarding, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            ctx.run_ui(input, |ui| {
                o.take_keys(ui.ctx());
                o.ui(ui.ctx());
            })
            .textures_delta
            .clear();
        };
        let key = |k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let click = |at: Pos2| {
            vec![
                vec![egui::Event::PointerMoved(at)],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
                vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            ]
        };
        let mut o = Onboarding::default();
        o.show();
        frame(&mut o, vec![]);
        frame(&mut o, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(o.page, 1);
        frame(&mut o, vec![key(egui::Key::ArrowRight)]);
        frame(&mut o, vec![key(egui::Key::ArrowRight)]);
        assert!(o.visible && o.page == 2, "Right on the last page does not close it");
        frame(&mut o, vec![key(egui::Key::ArrowLeft)]);
        assert_eq!(o.page, 1);
        // The dialog is 512 x 686, centred; the dots sit 32 px above its bottom, 24 apart.
        let r = Rect::from_center_size(screen.center(), Vec2::new(512.0, 686.0));
        for ev in click(Pos2::new(r.center().x - 24.0, r.max.y - 32.0)) {
            frame(&mut o, ev);
        }
        assert_eq!(o.page, 0, "the first dot");
        for ev in click(Pos2::new(r.max.x + 48.0, r.center().y)) {
            frame(&mut o, ev);
        }
        assert_eq!(o.page, 1, "the right arrow");
        for ev in click(Pos2::new(r.min.x - 40.0, r.center().y)) {
            frame(&mut o, ev);
        }
        assert_eq!(o.page, 0, "the left arrow");
        frame(&mut o, vec![key(egui::Key::Escape)]);
        assert!(!o.visible && o.completed, "Escape skips");
    }

    #[test]
    fn rich_text_keeps_the_words_and_the_link() {
        let (t, l) = rich(PAGES[2].2[0]);
        assert_eq!(t, "Create notebooks or quick sheets to capture ideas or sort them using Pages. Easily rearrange and share your content with others.");
        assert_eq!(l, None);
        let (t, l) = rich(PAGES[2].2[1]);
        assert_eq!(t, "Find more tips on Using reMarkable");
        assert_eq!(l.as_deref(), Some("https://remarkable.com/using-remarkable"));
    }

    #[test]
    fn renders_simple_svg_shapes() {
        let svg = r#"<svg viewBox="0 0 20 10"><style>.st0{fill:#1D1D1B;}</style><g><rect x="0" y="0" width="10" height="10" class="st0"/><path class="st0" d="M10,0h5v5h-5z"/><polygon class="st0" points="15,5 20,5 20,10 15,10"/></g></svg>"#;
        let img = render_svg(svg, 10).unwrap();
        assert_eq!(img.resolution(), [20, 10]);
        let px = |x: usize, y: usize| img.pixels()[y * 20 + x];
        assert_eq!(px(5, 5).a(), 255, "rect");
        assert_eq!(px(12, 2).a(), 255, "relative path");
        assert_eq!(px(17, 7).a(), 255, "polygon");
        assert_eq!(px(17, 2).a(), 0, "empty");
    }
}
