//! What's new (qml/client/dialogs/WhatsNewDialog.qml; docs/app/dialogs.md 3.6,
//! docs/traces/dialogs-shell.md row 6). The text is the app's own `:/misc/whatsnew_desktop.json`,
//! read at run time from the extracted resources (text.rs resources_dir), never committed.

use std::path::Path;

use eframe::egui::{self, Color32, Key, Sense, Vec2, text::LayoutJob};

use super::pal;
use crate::i18n::tr;

/// whatsNewJson's file, relative to the resources root (the QStringView at 0x140e9f138).
pub const JSON_PATH: &str = "misc/whatsnew_desktop.json";
/// FUN_1403c2af0's size cap in whatsNewJson (0xa00000).
const MAX_SIZE: u64 = 0xa0_0000;

/// PlatformApp::whatsNewJson (FUN_14003d5f0): the file's top-level object. A missing, empty or
/// oversized file logs `Cannot read WhatsNew JSON file`, one that does not parse to an object
/// `Cannot parse WhatsNew JSON data`; both give an empty object.
pub fn read_json(resources: Option<&Path>) -> serde_json::Map<String, serde_json::Value> {
    let bytes = resources.map(|r| r.join(JSON_PATH)).and_then(|p| {
        let n = std::fs::metadata(&p).ok()?.len();
        if n > MAX_SIZE { None } else { std::fs::read(&p).ok() }
    });
    let Some(b) = bytes.filter(|b| !b.is_empty()) else {
        log::warn!("Cannot read WhatsNew JSON file \":/{JSON_PATH}\"");
        return Default::default();
    };
    match serde_json::from_slice::<serde_json::Value>(&b) {
        Ok(serde_json::Value::Object(o)) => o,
        _ => {
            log::warn!("Cannot parse WhatsNew JSON data");
            Default::default()
        }
    }
}

/// PlatformApp::shouldShowWhatsNew (FUN_14003d3d0): `read` is the stored
/// `WhatsNewVersionRead` (default `0.0`). When it splits on `.` into exactly two parts, show only
/// if `version` is greater as a plain UTF-16 string comparison; otherwise show.
pub fn should_show(read: Option<&str>, version: &str) -> bool {
    let read = read.unwrap_or("0.0");
    log::warn!("Read version: \"{read}\"");
    if read.split('.').count() != 2 {
        return true;
    }
    version.encode_utf16().cmp(read.encode_utf16()) == std::cmp::Ordering::Greater
}

/// The dialog's state after onWhatsNewJsonChanged.
#[derive(Debug, Clone, PartialEq)]
pub struct WhatsNew {
    /// whatsNewVersion: the JSON's `version`, else the property's own default `0.0.0`.
    pub version: String,
    pub title: String,
    /// whatsNewRepeater.model: the `list` items, rich text.
    pub list: Vec<String>,
    pub subtext: String,
    pub image: String,
    pub show_first_time: bool,
    /// getStartedButton.visible: set only by the automatic show.
    pub get_started: bool,
}

impl Default for WhatsNew {
    fn default() -> Self {
        WhatsNew::from_json(&Default::default())
    }
}

fn text_of(o: &serde_json::Map<String, serde_json::Value>, k: &str) -> Option<String> {
    o.get(k).and_then(|v| v.as_str()).map(str::to_owned)
}

impl WhatsNew {
    /// onWhatsNewJsonChanged (lines 25-38) without its show. A missing `version` leaves
    /// whatsNewVersion at `0.0.0` (inferred: QML refuses to assign undefined to a string
    /// property and keeps the old value).
    pub fn from_json(o: &serde_json::Map<String, serde_json::Value>) -> Self {
        let list = o.get("list").and_then(|l| l.as_array()).map(|a| a.iter().map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).collect()).unwrap_or_default();
        WhatsNew {
            version: text_of(o, "version").unwrap_or_else(|| "0.0.0".into()),
            title: text_of(o, "title").unwrap_or_default(),
            list,
            subtext: text_of(o, "subtext").unwrap_or_default(),
            image: text_of(o, "image").unwrap_or_default(),
            show_first_time: o.get("showFirstTime").and_then(|v| v.as_bool()).unwrap_or(false),
            get_started: false,
        }
    }

    /// The automatic show: `showFirstTime && shouldShowWhatsNew(version)` makes Get started
    /// visible and shows the dialog. Returns whether to show.
    pub fn auto_show(&mut self, read: Option<&str>) -> bool {
        if self.show_first_time && should_show(read, &self.version) {
            self.get_started = true;
            return true;
        }
        false
    }

    /// markWhatsNewAsRead: the version to store as `WhatsNewVersionRead`, when there is one.
    pub fn read_marker(&self) -> Option<&str> {
        (!self.version.is_empty()).then_some(self.version.as_str())
    }
}

/// How the dialog closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    /// The close icon or Get started: markWhatsNewAsRead, then hide.
    Read,
    /// A click on the backdrop or Escape: hide only, so it shows again next start.
    Hide,
}

/// A piece of a list item after its markup: text, bold, and the link it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub link: Option<String>,
}

/// The subset of Qt's rich text the JSON uses: `<br>` breaks the line, `<b>`/`<strong>` bolds,
/// `<a href>` links, entities decode; other tags are dropped. APPROX: Qt's RichText layout is
/// not reproduced, and egui has no bold face here, so bold runs are drawn in the strong colour
/// at a slightly larger size.
pub fn runs(html: &str) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let (mut bold, mut link) = (0usize, None::<String>);
    let push = |out: &mut Vec<Run>, t: &str, bold: usize, link: &Option<String>| {
        if t.is_empty() {
            return;
        }
        let t = decode(t);
        match out.last_mut() {
            Some(r) if r.bold == (bold > 0) && r.link == *link => r.text.push_str(&t),
            _ => out.push(Run { text: t, bold: bold > 0, link: link.clone() }),
        }
    };
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        push(&mut out, &rest[..i], bold, &link);
        let Some(j) = rest[i..].find('>') else {
            push(&mut out, &rest[i..], bold, &link);
            rest = "";
            break;
        };
        let tag = rest[i + 1..i + j].trim();
        let lower = tag.to_ascii_lowercase();
        let name = lower.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let closing = lower.starts_with('/');
        match name {
            "br" => push(&mut out, "\n", bold, &link),
            "b" | "strong" => bold = if closing { bold.saturating_sub(1) } else { bold + 1 },
            "a" if closing => link = None,
            "a" => link = href(tag),
            "p" if closing => push(&mut out, "\n", bold, &link),
            _ => {}
        }
        rest = &rest[i + j + 1..];
    }
    push(&mut out, rest, bold, &link);
    out
}

fn href(tag: &str) -> Option<String> {
    let i = tag.to_ascii_lowercase().find("href")?;
    let after = tag[i + 4..].trim_start().strip_prefix('=')?.trim_start();
    let (q, body) = after.split_at(1);
    match q {
        "\"" | "'" => body.split(q).next().map(decode),
        _ => after.split_whitespace().next().map(decode),
    }
}

fn decode(s: &str) -> String {
    s.replace("&nbsp;", "\u{a0}").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// Draws the dialog over `ui`'s rect (dimmed backdrop #88000000, a card with the title,
/// the items, subtext and Get started, and the close button at the top right). Links in the
/// items open in the browser (`OpenUrl`).
pub fn ui(ui: &mut egui::Ui, w: &WhatsNew, open_url: &mut Option<String>) -> Option<Close> {
    let r = ui.max_rect();
    let backdrop = ui.interact(r, ui.scope_id().with("whatsnew-backdrop"), Sense::click());
    ui.painter().rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 0x88));
    let mut res = None;
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        res = Some(Close::Hide);
    }
    // The card: at most the window minus 200 each way; its content column is 400 wide plus
    // dialogPadding 100 (Values.scale 0.5, dialogs.md 1.2).
    let card = egui::Rect::from_center_size(r.center(), Vec2::new((r.width() - 200.0).clamp(200.0, 500.0), (r.height() - 200.0).max(200.0)));
    ui.painter().rect_filled(card, 8.0, pal().surface);
    let inside = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| card.contains(p));
    if backdrop.clicked() && !inside {
        res = Some(Close::Hide);
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink2(Vec2::new(50.0, 40.0))), |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 16.0;
            let title = |ui: &mut egui::Ui, t: &str| ui.label(egui::RichText::new(t).size(24.0).color(pal().dark));
            // `Update %1`: the app has no translation of it, so it stays as written.
            if !w.version.is_empty() {
                title(ui, &format!("Update {}", w.version));
            }
            if !w.title.is_empty() {
                title(ui, &w.title);
            }
            let bullet = w.list.len() > 1;
            for item in &w.list {
                rich(ui, &format!("{}{item}", if bullet { "\u{2022} " } else { "" }), pal().dark, open_url);
            }
            if !w.subtext.is_empty() {
                ui.add_space(15.0);
                rich(ui, &w.subtext, pal().dark, open_url);
            }
            if !w.image.is_empty() {
                // The JSON's image is a qrc URL the app draws 600 wide; none ships in 3.29.
                log::info!("what's new: image {} is not drawn", w.image);
            }
            if w.get_started {
                let b = egui::Button::new(egui::RichText::new(tr("WhatsNewDialog", "Get started")).color(pal().light)).fill(pal().dark).min_size(Vec2::new(100.0, 50.0));
                if ui.add(b).clicked() {
                    res = Some(Close::Read);
                }
            }
        });
    });
    // closeButton: Ark IconButton primary_inverted with x_medium, at the card's top right.
    let close = egui::Rect::from_min_size(egui::pos2(card.right() - 44.0, card.top() + 4.0), Vec2::splat(40.0));
    let resp = ui.interact(close, ui.scope_id().with("whatsnew-close"), Sense::click());
    ui.painter().rect_filled(close, 20.0, if resp.hovered() { pal().gray3 } else { pal().gray6 });
    let c = close.center();
    for d in [Vec2::new(8.0, 8.0), Vec2::new(8.0, -8.0)] {
        ui.painter().line_segment([c - d, c + d], egui::Stroke::new(2.0, pal().dark));
    }
    if resp.clicked() {
        res = Some(Close::Read);
    }
    res
}

/// One rich-text item: a wrapped label of its runs, then a link button per link (egui labels
/// have no clickable spans).
fn rich(ui: &mut egui::Ui, html: &str, color: Color32, open_url: &mut Option<String>) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width().min(400.0);
    let rs = runs(html);
    for r in &rs {
        let size = if r.bold { 17.0 } else { 16.0 };
        let mut f = egui::TextFormat::simple(egui::FontId::proportional(size), if r.bold { pal().ink } else { color });
        f.line_height = Some(size * 1.4);
        if r.link.is_some() {
            f.underline = egui::Stroke::new(1.0, color);
        }
        job.append(&r.text, 0.0, f);
    }
    ui.label(job);
    let mut seen = Vec::new();
    for r in rs {
        if let Some(l) = r.link
            && !seen.contains(&l)
        {
            if ui.link(r.text.trim()).clicked() {
                *open_url = Some(l.clone());
            }
            seen.push(l);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_show_compares_like_the_app() {
        assert!(should_show(None, "3.29"), "unset reads as 0.0");
        assert!(!should_show(Some("3.29"), "3.29"));
        assert!(should_show(Some("3.28"), "3.29"));
        assert!(!should_show(Some("3.30"), "3.29"));
        // A string compare, not a version compare.
        assert!(!should_show(Some("3.9"), "3.29"));
        assert!(should_show(Some("3.29"), "3.29.1"));
        // Not two parts: always show.
        assert!(should_show(Some("3.29.1"), "3.29"));
        assert!(should_show(Some(""), "3.29"));
    }

    #[test]
    fn the_json_fills_the_dialog() {
        let o = serde_json::json!({"version": "9.1", "showFirstTime": true, "image": "", "title": "T", "list": ["<b>A</b> one", "two"], "subtext": "s"});
        let mut w = WhatsNew::from_json(o.as_object().unwrap());
        assert_eq!((w.version.as_str(), w.title.as_str(), w.list.len(), w.subtext.as_str(), w.get_started), ("9.1", "T", 2, "s", false));
        assert!(!w.auto_show(Some("9.1")), "already read");
        assert!(!w.get_started);
        assert!(w.auto_show(Some("9.0")));
        assert!(w.get_started, "Get started shows only after the automatic show");
        assert_eq!(w.read_marker(), Some("9.1"));
        // showFirstTime false never shows by itself.
        let o = serde_json::json!({"version": "9.1", "showFirstTime": false, "list": []});
        assert!(!WhatsNew::from_json(o.as_object().unwrap()).auto_show(None));
        // An empty object (the file missing): version stays 0.0.0, nothing shows by itself.
        let mut empty = WhatsNew::default();
        assert_eq!((empty.version.as_str(), empty.list.len()), ("0.0.0", 0));
        assert!(!empty.auto_show(None));
    }

    #[test]
    fn read_json_logs_and_degrades() {
        assert!(read_json(None).is_empty());
        let d = std::env::temp_dir().join(format!("rmclient-whatsnew-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        std::fs::create_dir_all(d.join("misc")).unwrap();
        std::fs::write(d.join(JSON_PATH), "[1, 2]").unwrap();
        assert!(read_json(Some(&d)).is_empty(), "not an object");
        std::fs::write(d.join(JSON_PATH), r#"{"version": "1.2", "list": ["x"]}"#).unwrap();
        assert_eq!(read_json(Some(&d))["version"], "1.2");
        std::fs::remove_dir_all(&d).ok();
    }

    /// The app's own file, when extracted: it parses, and the 3.29 dialog would show itself.
    #[test]
    fn the_apps_file_parses() {
        let Some(res) = crate::text::resources_dir() else { return };
        let mut w = WhatsNew::from_json(&read_json(Some(&res)));
        assert!(!w.version.is_empty() && w.version != "0.0.0" && !w.list.is_empty(), "{w:?}");
        assert!(w.auto_show(None));
    }

    #[test]
    fn markup_becomes_runs() {
        let r = runs("<br><b>Bold</b><br><br>Text &amp; <a href=\"https://x.y/z\">link</a>.");
        assert_eq!(r[0], Run { text: "\n".into(), bold: false, link: None });
        assert_eq!(r[1], Run { text: "Bold".into(), bold: true, link: None });
        assert_eq!(r[2], Run { text: "\n\nText & ".into(), bold: false, link: None });
        assert_eq!(r[3], Run { text: "link".into(), bold: false, link: Some("https://x.y/z".into()) });
        assert_eq!(r[4].text, ".");
    }
}
