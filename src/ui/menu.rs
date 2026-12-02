//! The menu bar (qml/client/desktop/DesktopMenuBar.qml, document/DocumentMenu.qml;
//! docs/app/main.md section 5). Items, order and separators follow the QML; each item's text,
//! shortcut, visibility and enabled state come from its action (actions.rs).

use eframe::egui;

use super::actions::{self, A, Ctx};

/// Menu items that are not actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extra {
    WhatsNew,
    RestartTutorial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picked {
    Action(A),
    Extra(Extra),
}

/// What the Account and Help menus need beyond the action context.
pub struct Info<'a> {
    /// UserInfo.id is set.
    pub has_user: bool,
    pub name: &'a str,
    pub email: &'a str,
    /// " (" + getAccountTypeString() + ")" or "" when accountType is Undefined.
    pub account_type: &'a str,
    /// UserInfo.featureToggles.clientEdit
    pub client_edit: bool,
    pub onboarding_visible: bool,
    /// ScreenShareClient.active
    pub screen_share_active: bool,
}

enum Item {
    Act(A),
    /// MenuItem whose `visible` is overridden by the menu.
    ActIf(A, bool),
    Sep(bool),
}

/// A plain-Action item hides unless the menu sets `visible` (main.md 5.1, MenuItem.qml:13).
fn item(ui: &mut egui::Ui, c: &Ctx, a: A, visible: Option<bool>, picked: &mut Option<Picked>) {
    let pr = actions::props(a, c);
    if !visible.unwrap_or(pr.visible) {
        return;
    }
    let b = egui::Button::new(pr.text).shortcut_text(actions::shortcut_text(a, c));
    if ui.add_enabled(pr.enabled, b).clicked() {
        *picked = Some(Picked::Action(a));
        ui.close();
    }
}

fn items(ui: &mut egui::Ui, c: &Ctx, list: &[Item], picked: &mut Option<Picked>) {
    for i in list {
        match *i {
            Item::Act(a) => item(ui, c, a, None, picked),
            Item::ActIf(a, v) => item(ui, c, a, Some(v), picked),
            Item::Sep(true) => {
                ui.separator();
            }
            Item::Sep(false) => {}
        }
    }
}

pub fn bar(ui: &mut egui::Ui, c: &Ctx, info: &Info) -> Option<Picked> {
    use Item::*;
    let mut picked = None;
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("Document", |ui| {
            items(
                ui,
                c,
                &[
                    Act(A::OpenWindow),
                    Act(A::Export),
                    Sep(true),
                    Act(A::Bookmark),
                    Act(A::Rename),
                    ActIf(A::Restore, c.is_trash()),
                    Sep(true),
                    Act(A::Delete),
                    Sep(true),
                    Act(A::CreateCollection),
                    Act(A::CreateNew),
                    Act(A::CreateQuicksheet),
                    Act(A::ImportFiles),
                ],
                &mut picked,
            );
        });
        ui.menu_button("Edit", |ui| {
            let en = |a| actions::props(a, c).enabled;
            items(
                ui,
                c,
                &[
                    Act(A::Undo),
                    Act(A::Redo),
                    Sep(true),
                    Act(A::Cut),
                    Act(A::Copy),
                    Act(A::Paste),
                    ActIf(A::PasteWithoutFormatting, en(A::PasteWithoutFormatting)),
                    ActIf(A::ConvertSelectionToText, en(A::ConvertSelectionToText)),
                    ActIf(A::DeleteSelection, en(A::DeleteSelection)),
                    Sep(true),
                    Act(A::SelectAll),
                    Sep(actions::props(A::Bulletpoint, c).visible),
                    Act(A::Title),
                    Act(A::Subheading),
                    Act(A::Subheading2),
                    Act(A::Paragraph),
                    Act(A::Bulletpoint),
                    Act(A::NumberedList),
                    Act(A::Checkbox),
                    Sep(true),
                    Act(A::Bold),
                    Act(A::Italic),
                ],
                &mut picked,
            );
        });
        ui.menu_button("View", |ui| {
            items(
                ui,
                c,
                &[
                    // A plain Action, shown because the menu sets visible (not on macOS).
                    ActIf(A::FullScreen, true),
                    Act(A::HideTemplate),
                    Act(A::ZoomIn),
                    Act(A::ZoomOut),
                    Act(A::ZoomReset),
                    Act(A::FitToWidth),
                    Act(A::FitToHeight),
                ],
                &mut picked,
            );
        });
        ui.menu_button("Account", |ui| {
            if info.name != info.email {
                let t = if info.has_user { info.name } else { "Not signed in" };
                ui.add_enabled(false, egui::Button::new(t));
            }
            // Never empty because of the " " separator, so only UserInfo.id decides.
            if info.has_user {
                ui.add_enabled(false, egui::Button::new(format!("{} {}", info.email, info.account_type)));
            }
            item(ui, c, A::SignOut, None, &mut picked);
        });
        ui.menu_button("Help", |ui| {
            item(ui, c, A::About, None, &mut picked);
            item(ui, c, A::OpenSupportPage, None, &mut picked);
            if ui.button("What's new").clicked() {
                picked = Some(Picked::Extra(Extra::WhatsNew));
                ui.close();
            }
            if info.client_edit && !info.onboarding_visible && ui.button("Restart the tutorial").clicked() {
                picked = Some(Picked::Extra(Extra::RestartTutorial));
                ui.close();
            }
            item(ui, c, A::CheckForUpdates, None, &mut picked);
            let b = egui::Button::new("Join active Screen Share session");
            if ui.add_enabled(!info.screen_share_active, b).clicked() {
                picked = Some(Picked::Action(A::JoinScreenShare));
                ui.close();
            }
        });
    });
    picked
}
