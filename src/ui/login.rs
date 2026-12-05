//! LoginWizard (qml/client/dialogs/LoginWizard.qml, TokenEntryDialog.qml; docs/app/dialogs.md
//! sections 2.3-2.10). It covers the main window while not logged in or while the account has
//! no tablet, one page at a time.

use eframe::egui::{self, Color32, Key, RichText, Vec2};

use super::pal;
use crate::api::LoginResult;
use crate::i18n::tr;

/// The production login page, `"https://" + NetworkClient.loginUrl + "#desktop"`
/// (dialogs.md 2.4).
pub const LOGIN_URL: &str = "https://my.remarkable.com#desktop";
/// Where every link in a help text goes; the handler ignores the href (dialogs.md 2.10).
pub const TROUBLESHOOTING_URL: &str = "https://support.remarkable.com/s/contactsupport/troubleshooting";

/// The SSL help contents; the app's `<p>` breaks are paragraphs here, and the support address
/// is the link (dialogs.md 2.8).
const SSL_TIME: &str = "There might be an issue with the date/time information on your device.\n\nPlease check System time and try logging in again.\n\nIf you still experience problems, contact support@remarkable.com";
const SSL_HANDSHAKE: &str = "The connection to our servers is not secure. Please try logging in again, or connect to a different Wi-Fi.";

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

    /// The deviceNotConnected page forces state missing_device when it becomes active.
    pub fn device_missing_changed(&mut self, logged_in: bool, missing: bool) {
        if logged_in && missing {
            self.page = Page::MissingDevice;
        }
    }

    /// signOutAction clears the code field (lines 133-138); LogoutConfirmDialog's accept sets
    /// the state to login, then intro.
    pub fn signed_out(&mut self) {
        self.code.clear();
        self.error.clear();
        self.page = Page::Intro;
    }

    /// handleErrorMessage (lines 41-73), after loggedInChanged with loginResult not Ok.
    /// `detail` is the failure as the request saw it (api.rs Pairing::Failed). Returns a toast
    /// to show for 8000 ms, if any.
    pub fn handle_error(&mut self, result: LoginResult, message: &str, detail: &str) -> Option<String> {
        let message = message.trim();
        match result {
            LoginResult::SslCertificateTimeError => {
                self.show_help("Unable to connect to our servers", SSL_TIME);
                None
            }
            LoginResult::SslHandshakeError => {
                self.show_help("Unable to connect to our servers", SSL_HANDSHAKE);
                None
            }
            _ if message.contains("You must connect a rM device") => {
                self.page = Page::Login;
                Some("You must pair a reMarkable paper\u{a0}tablet with your account.".into())
            }
            LoginResult::InvalidOneTimeCode => {
                self.show_help("Unable to verify account", COMMON_ISSUES);
                None
            }
            _ => {
                self.page = Page::Login;
                // UX-FIX(qml/client/dialogs/LoginWizard.qml:41-73, onDeviceTokenReceived
                // FUN_14007cfb0): a 409 leaves loginErrorMessage empty, so the app shows an empty
                // toast. We show the request's error instead (Steven, 2026-12-04), since an
                // empty bar tells the user nothing.
                Some(if message.is_empty() { detail.to_owned() } else { message.to_owned() })
            }
        }
    }

    /// A generic pairing failure: an HTTP error with a body, a 5xx, a transport error the app
    /// does not map (loginResult stays Ok, so loggedInChanged calls nothing).
    /// UX-FIX(qml/client/dialogs/LoginWizard.qml:123-131, onDeviceTokenReceived FUN_14007cfb0):
    /// the app never calls handleErrorMessage and stays on "Pairing your device." until it is
    /// quit. We toast the request's error for 8000 ms and go back to the code page, as its
    /// other failures do (Steven, 2026-12-04), so the user can try again.
    pub fn generic_failure(&mut self, detail: &str) -> String {
        self.page = Page::Login;
        detail.to_owned()
    }

    /// userTokenErrorMessageReceived(body), a failed user/new reply with a body.
    /// UX-FIX(qml/client/dialogs/LoginWizard.qml:140-146): the app calls handleErrorMessage,
    /// which ignores the body and reads the (empty) loginErrorMessage: an empty 8000 ms toast,
    /// and the state goes to `login` even when the wizard is hidden. We toast the reply's body
    /// and leave the page alone (Steven, 2026-12-04): moving a hidden wizard has no use, and on
    /// the missing-device page it would swap in the code page while logged in.
    pub fn user_token_error(&self, body: &str) -> String {
        body.trim().to_owned()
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
        ui.painter().rect_filled(r, 0.0, pal().light);
        match self.page {
            Page::Intro => {
                // The %1 is the untranslated "desktop app." (LoginWizard.qml:226).
                if option_page(
                    ui,
                    &tr("LoginWizard", "Working across devices"),
                    &tr("LoginWizard", "Log in to your account to access your files in the %1").replace("%1", "desktop app."),
                    None,
                    &tr("LoginWizard", "Log in"),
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
                    ui.label(RichText::new(tr("LoginWizard", "Pairing your device.")).size(20.0).strong().color(pal().dark));
                    ui.label(RichText::new(tr("LoginWizard", "Please wait...")).size(20.0).strong().color(pal().dark));
                    ui.add_space(10.0);
                    // Cosmetic: fills over 10 s and nothing happens when full (dialogs.md 2.6).
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(183.0, 4.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(0xd6, 0xd2, 0xcd));
                    let f = ((now - start) / 10.0).min(1.0) as f32;
                    let mut bar = rect;
                    bar.set_width(rect.width() * f);
                    ui.painter().rect_filled(bar, 4.0, pal().dark);
                    if f < 1.0 {
                        ui.ctx().request_repaint();
                    }
                });
            }
            Page::Help => {
                // The title is the app's source text with its <br> drawn as a line break. The
                // help contents are rewritten from the app's rich text, so they stay English.
                let title = tr("LoginWizard", &self.help_title.replace('\n', "<br>")).replace("<br>", "\n");
                match option_page(ui, &title, &self.help_content.clone(), Some("Contact support"), &tr("LoginWizard", "Log in"), Some(&tr("LoginWizard", "Back"))) {
                    Some(Button::Primary) => self.log_in(&mut out),
                    Some(Button::Secondary) => {
                        self.page = if logged_in { Page::MissingDevice } else { Page::Login };
                    }
                    // UX-FIX(LoginWizard.qml:41-73, dialogs.md 2.10): the app's help texts are rich
                    // text whose every link goes to the troubleshooting page; we draw plain text,
                    // so the link is a line of its own.
                    Some(Button::Link) => out.push(Out::OpenUrl(TROUBLESHOOTING_URL)),
                    None => {}
                }
            }
            Page::MissingDevice => {
                match option_page(
                    ui,
                    &tr("LoginWizard", "Account without paper tablet"),
                    &tr("LoginWizard", "You're logged in to the app, but it seems like your reMarkable isn't paired to this email address. Please try again or log in with a different account."),
                    Some(&tr("LoginWizard", "reMarkable is already paired")),
                    &tr("LoginWizard", "Log out"),
                    Some(&tr("LoginWizard", "Retry")),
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
            ui.label(RichText::new(tr("TokenEntryDialog", "Enter verification code")).size(20.0).color(pal().dark));
            ui.add_space(33.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.code)
                    .hint_text(tr("TokenEntryDialog", "Verification code"))
                    .desired_width(280.0)
                    .min_size(Vec2::new(280.0, 48.0 * 0.5 + 8.0)),
            );
            if std::mem::take(&mut self.focus_code) {
                field.request_focus();
            }
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if !self.error.is_empty() {
                ui.add_space(8.0);
                // errorText holds one of tokenConfirmed's qsTr texts, kept here as the source.
                ui.label(RichText::new(tr("LoginWizard", &self.error)).size(16.0).color(pal().dark));
            }
            ui.add_space(32.0);
            let enabled = !self.code.is_empty() && !waiting;
            let pair = ui.add_enabled(
                enabled,
                egui::Button::new(RichText::new(tr("TokenEntryDialog", "Pair the app")).size(15.0).color(pal().light))
                    .fill(pal().dark)
                    .min_size(Vec2::new(155.0, 32.0)),
            );
            if entered || pair.clicked() {
                self.confirm(out);
            }
            ui.add_space(32.0);
            if ui.link(RichText::new(tr("TokenEntryDialog", "Get a new code")).size(16.0).underline().color(pal().dark)).clicked() {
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
        ui.label(RichText::new(title).size(20.0).color(pal().dark));
        ui.add_space(17.0);
        ui.label(RichText::new(content).size(16.0).color(pal().dark));
        ui.add_space(32.0);
        ui.horizontal(|ui| {
            if let Some(s) = secondary
                && ui.add(egui::Button::new(RichText::new(s).size(15.0)).min_size(Vec2::new(109.0, 32.0))).clicked()
            {
                hit = Some(Button::Secondary);
            }
            let b = egui::Button::new(RichText::new(primary).size(15.0).color(pal().light)).fill(pal().dark).min_size(Vec2::new(109.0, 32.0));
            if ui.add(b).clicked() {
                hit = Some(Button::Primary);
            }
        });
        if let Some(l) = link {
            ui.add_space(32.0);
            if ui.link(RichText::new(l).size(16.0).underline().color(pal().dark)).clicked() {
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
    fn login_results_map_as_handle_error_message() {
        let mut w = Wizard::new(false);
        w.page = Page::Waiting;
        assert_eq!(w.handle_error(LoginResult::InvalidOneTimeCode, "", ""), None);
        assert_eq!((w.page, w.help_title.as_str()), (Page::Help, "Unable to verify account"));
        w.handle_error(LoginResult::SslHandshakeError, "", "");
        assert_eq!((w.page, w.help_content.as_str()), (Page::Help, SSL_HANDSHAKE));
        // The rM-device message wins over the result, and goes back to the code page.
        let t = w.handle_error(LoginResult::NetworkError, " You must connect a rM device ", "");
        assert_eq!((w.page, t.as_deref()), (Page::Login, Some("You must pair a reMarkable paper\u{a0}tablet with your account.")));
        // Other failures toast the trimmed message; UX-FIX: an empty one gives the request's error.
        assert_eq!(w.handle_error(LoginResult::NetworkError, "  Could not receive hostname: NetworkError \n", "x").as_deref(), Some("Could not receive hostname: NetworkError"));
        w.page = Page::Waiting;
        assert_eq!(w.handle_error(LoginResult::DeviceAlreadyConnected, "", "HTTP 409").as_deref(), Some("HTTP 409"));
        assert_eq!(w.page, Page::Login);
        // UX-FIX: a generic failure leaves the waiting page with the request's error.
        w.page = Page::Waiting;
        assert_eq!(w.generic_failure("HTTP 500: oops"), "HTTP 500: oops");
        assert_eq!(w.page, Page::Login);
        // UX-FIX: a user-token error toasts its body and moves no page.
        w.page = Page::MissingDevice;
        assert_eq!(w.user_token_error(" You must connect a rM device \n"), "You must connect a rM device");
        assert_eq!(w.page, Page::MissingDevice);
    }

    #[test]
    fn starts_on_missing_device_when_logged_in() {
        assert_eq!(Wizard::new(true).page, Page::MissingDevice);
        assert!(Wizard::active(true, true) && Wizard::active(false, false) && !Wizard::active(true, false));
    }
}
