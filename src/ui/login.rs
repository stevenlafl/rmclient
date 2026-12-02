//! LoginWizard (qml/client/dialogs/LoginWizard.qml, TokenEntryDialog.qml; docs/app/dialogs.md
//! sections 2.3-2.10). It covers the main window while not logged in or while the account has
//! no tablet, one page at a time.

use eframe::egui::{self, Color32, Key, RichText, Vec2};

use super::{DARK, LIGHT};

/// The production login page, `"https://" + NetworkClient.loginUrl + "#desktop"`
/// (dialogs.md 2.4).
pub const LOGIN_URL: &str = "https://my.remarkable.com#desktop";
/// Where every link in a help text goes; the handler ignores the href (dialogs.md 2.10).
pub const TROUBLESHOOTING_URL: &str = "https://support.remarkable.com/s/contactsupport/troubleshooting";

const COMMON_ISSUES: &str = "When logging in, make sure to use the same email and password as on your\u{a0}reMarkable\u{a0}account. You'll find the correct address in Settings > General on your paper tablet.\n\nPlease contact support if this doesn't work.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Intro,
    Login,
    Waiting,
    Help,
    MissingDevice,
}

/// What the wizard asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    OpenUrl(&'static str),
    /// Authentication.legacyLogin(code), the code exactly as typed.
    Login(String),
    /// Authentication.refreshAuthToken() (the Retry button).
    RefreshToken,
    /// actions.signOutAction (the missing-device page's Log out).
    SignOut,
}

pub struct Wizard {
    pub page: Page,
    pub code: String,
    pub error: String,
    help_title: String,
    help_content: String,
    focus_code: bool,
    waiting_since: Option<f64>,
}

impl Wizard {
    /// Initial state: `Authentication.loggedIn ? "missing_device" : "intro"` (line 79).
    pub fn new(logged_in: bool) -> Self {
        Self {
            page: if logged_in { Page::MissingDevice } else { Page::Intro },
            code: String::new(),
            error: String::new(),
            help_title: String::new(),
            help_content: String::new(),
            focus_code: false,
            waiting_since: None,
        }
    }

    /// `active: !Authentication.loggedIn || Authentication.deviceMissing` (line 13).
    pub fn active(logged_in: bool, device_missing: bool) -> bool {
        !logged_in || device_missing
    }

    /// handleErrorMessage for an InvalidOneTimeCode result (lines 41-73).
    pub fn show_help(&mut self, title: &str, content: &str) {
        self.help_title = title.into();
        self.help_content = content.into();
        self.page = Page::Help;
    }

    fn log_in(&mut self, out: &mut Vec<Out>) {
        self.code.clear();
        self.page = Page::Login;
        self.focus_code = true;
        out.push(Out::OpenUrl(LOGIN_URL));
    }

    /// tokenConfirmed (LoginWizard.qml:81-121), desktop branch.
    fn confirm(&mut self, out: &mut Vec<Out>) {
        let code = self.code.clone();
        let err = if code.chars().count() > 8 {
            Some("Verification code is too long")
        } else if code.chars().count() < 8 {
            Some("Verification code is too short")
        } else if !has_eight_letters(&code) {
            Some("Verification code should not contain any spaces or numbers.")
        } else {
            None
        };
        match err {
            Some(e) => {
                log::warn!("Login verification code validation failed: {e}");
                self.error = e.into();
            }
            None => {
                self.page = Page::Waiting;
                self.waiting_since = None;
                self.error.clear();
                out.push(Out::Login(code));
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, logged_in: bool) -> Vec<Out> {
        let mut out = Vec::new();
        let r = ui.max_rect();
        ui.painter().rect_filled(r, 0.0, LIGHT);
        match self.page {
            Page::Intro => {
                if option_page(
                    ui,
                    "Working across devices",
                    "Log in to your account to access your files in the desktop app.",
                    None,
                    "Log in",
                    None,
                ) == Some(Button::Primary)
                {
                    self.log_in(&mut out);
                }
            }
            Page::Login => self.code_page(ui, &mut out),
            Page::Waiting => {
                let now = ui.input(|i| i.time);
                let start = *self.waiting_since.get_or_insert(now);
                column(ui, 280.0, |ui| {
                    ui.label(RichText::new("Pairing your device.").size(20.0).strong().color(DARK));
                    ui.label(RichText::new("Please wait...").size(20.0).strong().color(DARK));
                    ui.add_space(10.0);
                    // Cosmetic: fills over 10 s and nothing happens when full (dialogs.md 2.6).
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(183.0, 4.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(0xd6, 0xd2, 0xcd));
                    let f = ((now - start) / 10.0).min(1.0) as f32;
                    let mut bar = rect;
                    bar.set_width(rect.width() * f);
                    ui.painter().rect_filled(bar, 4.0, DARK);
                    if f < 1.0 {
                        ui.ctx().request_repaint();
                    }
                });
            }
            Page::Help => {
                match option_page(ui, &self.help_title.clone(), &self.help_content.clone(), None, "Log in", Some("Back")) {
                    Some(Button::Primary) => self.log_in(&mut out),
                    Some(Button::Secondary) => {
                        self.page = if logged_in { Page::MissingDevice } else { Page::Login };
                    }
                    Some(Button::Link) => out.push(Out::OpenUrl(TROUBLESHOOTING_URL)),
                    None => {}
                }
            }
            Page::MissingDevice => {
                match option_page(
                    ui,
                    "Account without paper tablet",
                    "You're logged in to the app, but it seems like your reMarkable isn't paired to this email address. Please try again or log in with a different account.",
                    Some("reMarkable is already paired"),
                    "Log out",
                    Some("Retry"),
                ) {
                    Some(Button::Primary) => {
                        out.push(Out::SignOut);
                        self.error.clear();
                    }
                    Some(Button::Secondary) => out.push(Out::RefreshToken),
                    Some(Button::Link) => {
                        self.show_help("My device is already paired.\nWhy can't I see it?", COMMON_ISSUES)
                    }
                    None => {}
                }
            }
        }
        out
    }

    /// TokenEntryDialog. Escape is disabled on this page (line 27).
    fn code_page(&mut self, ui: &mut egui::Ui, out: &mut Vec<Out>) {
        let waiting = self.page == Page::Waiting;
        column(ui, 280.0, |ui| {
            ui.add_space(32.0);
            ui.label(RichText::new("Enter verification code").size(20.0).color(DARK));
            ui.add_space(33.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.code)
                    .hint_text("Verification code")
                    .desired_width(280.0)
                    .min_size(Vec2::new(280.0, 48.0 * 0.5 + 8.0)),
            );
            if std::mem::take(&mut self.focus_code) {
                field.request_focus();
            }
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if !self.error.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(&self.error).size(16.0).color(DARK));
            }
            ui.add_space(32.0);
            let enabled = !self.code.is_empty() && !waiting;
            let pair = ui.add_enabled(
                enabled,
                egui::Button::new(RichText::new("Pair the app").size(15.0).color(LIGHT))
                    .fill(DARK)
                    .min_size(Vec2::new(155.0, 32.0)),
            );
            if entered || pair.clicked() {
                self.confirm(out);
            }
            ui.add_space(32.0);
            if ui.link(RichText::new("Get a new code").size(16.0).underline().color(DARK)).clicked() {
                self.code.clear();
                out.push(Out::OpenUrl(LOGIN_URL));
            }
        });
    }
}

/// `/[A-Za-z]{8}/`: some run of 8 ASCII letters.
fn has_eight_letters(s: &str) -> bool {
    let mut run = 0;
    for c in s.chars() {
        run = if c.is_ascii_alphabetic() { run + 1 } else { 0 };
        if run >= 8 {
            return true;
        }
    }
    false
}

#[derive(Debug, PartialEq)]
enum Button {
    Primary,
    Secondary,
    Link,
}

/// OptionDialog, portrait layout (dialogs.md 1.5): title, text, secondary then primary button,
/// optional underlined link line under them. The illustration is not drawn yet.
fn option_page(
    ui: &mut egui::Ui,
    title: &str,
    content: &str,
    link: Option<&str>,
    primary: &str,
    secondary: Option<&str>,
) -> Option<Button> {
    let mut hit = None;
    column(ui, 446.0, |ui| {
        ui.add_space(60.0);
        ui.label(RichText::new(title).size(20.0).color(DARK));
        ui.add_space(17.0);
        ui.label(RichText::new(content).size(16.0).color(DARK));
        ui.add_space(32.0);
        ui.horizontal(|ui| {
            if let Some(s) = secondary
                && ui.add(egui::Button::new(RichText::new(s).size(15.0)).min_size(Vec2::new(109.0, 32.0))).clicked()
            {
                hit = Some(Button::Secondary);
            }
            let b = egui::Button::new(RichText::new(primary).size(15.0).color(LIGHT)).fill(DARK).min_size(Vec2::new(109.0, 32.0));
            if ui.add(b).clicked() {
                hit = Some(Button::Primary);
            }
        });
        if let Some(l) = link {
            ui.add_space(32.0);
            if ui.link(RichText::new(l).size(16.0).underline().color(DARK)).clicked() {
                hit = Some(Button::Link);
            }
        }
    });
    hit
}

/// A centred column of the given width, as the wizard pages lay out.
fn column(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    let r = ui.max_rect();
    let inner = egui::Rect::from_min_size(egui::pos2(r.center().x - width / 2.0, r.top() + r.height() * 0.15), Vec2::new(width, r.height() * 0.8));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical(add);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(code: &str) -> (Page, String, Vec<Out>) {
        let mut w = Wizard::new(false);
        w.page = Page::Login;
        w.code = code.into();
        let mut out = Vec::new();
        w.confirm(&mut out);
        (w.page, w.error, out)
    }

    #[test]
    fn code_checks_in_the_apps_order() {
        assert_eq!(check("abcdefghi").1, "Verification code is too long");
        assert_eq!(check("abc").1, "Verification code is too short");
        assert_eq!(check("abcd efg").1, "Verification code should not contain any spaces or numbers.");
        assert_eq!(check("abcd1efg").1, "Verification code should not contain any spaces or numbers.");
        // Passed as typed: no trimming, no case change.
        assert_eq!(check("AbCdEfGh"), (Page::Waiting, String::new(), vec![Out::Login("AbCdEfGh".into())]));
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        assert_eq!(check("abcdefgé").1, "Verification code should not contain any spaces or numbers.");
    }

    #[test]
    fn starts_on_missing_device_when_logged_in() {
        assert_eq!(Wizard::new(true).page, Page::MissingDevice);
        assert!(Wizard::active(true, true) && Wizard::active(false, false) && !Wizard::active(true, false));
    }
}
