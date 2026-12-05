//! The app's colors (qml/client/Colors.qml and the constants the QML uses inline), in a light
//! and a dark variant.
//!
//! UX-FIX(qml/client/Colors.qml:1): the app has one fixed light palette and ignores the system
//! color scheme; we follow the system's light or dark theme (egui resolves it from the desktop
//! each frame) because Steven asked for it (2026-12-03): on a dark desktop the light-only UI
//! clashed, and egui's own widgets already went dark, leaving text fields and radio buttons
//! dark on dark. Light is the app's palette unchanged; dark is derived from it (Colors.dark and
//! dark2 as surfaces, the light tones as text). Paper (pages, thumbnails, covers) stays white
//! in both.

use eframe::egui::{Color32, Context, Theme};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Colors.light: window and sheet backgrounds.
    pub light: Color32,
    /// Colors.dark / gray1: text and icons.
    pub dark: Color32,
    /// Colors.gray2 (#6E635E, "Foreground 1"): secondary text and rules.
    pub gray2: Color32,
    /// Library gray3: selected rows, borders.
    pub gray3: Color32,
    /// Library gray4.
    pub gray4: Color32,
    /// Sheet gray6.
    pub gray6: Color32,
    pub divider: Color32,
    pub item_hover: Color32,
    pub item_down: Color32,
    pub item_selected: Color32,
    pub item_text: Color32,
    /// Ark's hover, active and selected icon and label fill (#211e1c; Toolbar and Button
    /// tokens), next to item_text's idle #2c2826.
    pub item_text_strong: Color32,
    /// The document view's toolbar gray (#d9d9d9).
    pub toolbar_gray: Color32,
    /// The document view's #f5f5f5 button face.
    pub button_face: Color32,
    /// White interface surfaces: cards, input fields.
    pub surface: Color32,
    /// Black interface text.
    pub ink: Color32,
    /// Colors.selectionToolBlue: the selection box over the page, which is paper white in
    /// both themes, so the same in both.
    pub selection_blue: Color32,
    /// The Basic style's scrollbar handle, mid #BDBDBD and dark (pressed) #353637
    /// (qquickbasictheme.cpp); Basic controls do not follow the app's theme, so the same in both.
    pub scrollbar_mid: Color32,
    pub scrollbar_dark: Color32,
    /// The onboarding's "Find more tips" link, `<font color=#111111>` (OnboardingClientEdit.qml:68).
    /// UX-FIX(OnboardingClientEdit.qml:68): the app keeps #111111 on a card that turns dark in
    /// dark mode, which hides the link; the dark theme takes the theme's text colour.
    pub onboarding_link: Color32,
    /// ArkTokens.ActionBar.primary: the selection's action bar, dark in both themes as in the
    /// app (container #423c38; button hover #4d4542, active #635954; icon and label idle
    /// #f9f6f1, hover and active #fcfbf8).
    pub action_bar: Color32,
    pub action_bar_hover: Color32,
    pub action_bar_down: Color32,
    pub action_bar_text: Color32,
    pub action_bar_text_strong: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const LIGHT: Palette = Palette {
    light: rgb(0xf9, 0xf6, 0xf1),
    dark: rgb(0x37, 0x32, 0x2f),
    gray2: rgb(0x6e, 0x63, 0x5e),
    gray3: rgb(0xe0, 0xda, 0xcc),
    gray4: rgb(0xec, 0xe6, 0xda),
    gray6: rgb(0xed, 0xe9, 0xe2),
    divider: rgb(0xd2, 0xca, 0xbc),
    item_hover: rgb(0xe7, 0xe1, 0xd5),
    item_down: rgb(0xd9, 0xd2, 0xc4),
    item_selected: rgb(0xe0, 0xda, 0xcc),
    item_text: rgb(0x2c, 0x28, 0x26),
    item_text_strong: rgb(0x21, 0x1e, 0x1c),
    toolbar_gray: rgb(0xd9, 0xd9, 0xd9),
    button_face: rgb(0xf5, 0xf5, 0xf5),
    surface: Color32::WHITE,
    ink: Color32::BLACK,
    selection_blue: rgb(0x35, 0xa7, 0xff),
    scrollbar_mid: rgb(0xbd, 0xbd, 0xbd),
    scrollbar_dark: rgb(0x35, 0x36, 0x37),
    onboarding_link: rgb(0x11, 0x11, 0x11),
    action_bar: rgb(0x42, 0x3c, 0x38),
    action_bar_hover: rgb(0x4d, 0x45, 0x42),
    action_bar_down: rgb(0x63, 0x59, 0x54),
    action_bar_text: rgb(0xf9, 0xf6, 0xf1),
    action_bar_text_strong: rgb(0xfc, 0xfb, 0xf8),
};

pub const DARK: Palette = Palette {
    light: rgb(0x2b, 0x27, 0x25),
    dark: rgb(0xed, 0xe9, 0xe2),
    gray2: rgb(0xb4, 0xab, 0xa5),
    gray3: rgb(0x4d, 0x45, 0x42),
    gray4: rgb(0x3f, 0x3a, 0x37),
    gray6: rgb(0x3a, 0x35, 0x32),
    divider: rgb(0x5a, 0x52, 0x4e),
    item_hover: rgb(0x3f, 0x3a, 0x37),
    item_down: rgb(0x55, 0x4d, 0x49),
    item_selected: rgb(0x4d, 0x45, 0x42),
    item_text: rgb(0xed, 0xe9, 0xe2),
    item_text_strong: rgb(0xf9, 0xf6, 0xf1),
    toolbar_gray: rgb(0x4d, 0x45, 0x42),
    button_face: rgb(0x37, 0x32, 0x2f),
    surface: rgb(0x37, 0x32, 0x2f),
    ink: rgb(0xf9, 0xf6, 0xf1),
    selection_blue: rgb(0x35, 0xa7, 0xff),
    scrollbar_mid: rgb(0xbd, 0xbd, 0xbd),
    scrollbar_dark: rgb(0x35, 0x36, 0x37),
    onboarding_link: rgb(0xf9, 0xf6, 0xf1),
    action_bar: rgb(0x42, 0x3c, 0x38),
    action_bar_hover: rgb(0x4d, 0x45, 0x42),
    action_bar_down: rgb(0x63, 0x59, 0x54),
    action_bar_text: rgb(0xf9, 0xf6, 0xf1),
    action_bar_text_strong: rgb(0xfc, 0xfb, 0xf8),
};

static IS_DARK: AtomicBool = AtomicBool::new(false);

/// Call at the start of every pass: picks the variant for the theme egui resolved.
pub fn follow(ctx: &Context) {
    IS_DARK.store(ctx.theme() == Theme::Dark, Ordering::Relaxed);
}

/// The palette for the current theme.
pub fn pal() -> Palette {
    if IS_DARK.load(Ordering::Relaxed) { DARK } else { LIGHT }
}

#[cfg(test)]
mod tests {
    /// A colour written into a UI file shows in one theme only (a light hover under light
    /// text in dark mode, seen 2026-12-04); UI colours come from the palette.
    #[test]
    fn ui_files_take_colours_from_the_palette() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
        for p in crate::i18n::rs_files(&dir) {
            if p.file_name().is_some_and(|n| n == "palette.rs") {
                continue;
            }
            let s = std::fs::read_to_string(&p).unwrap();
            for (i, l) in s.lines().enumerate() {
                assert!(!l.contains("from_rgb(0x") && !l.contains("from_hex("), "{}:{}: use pal()", p.display(), i + 1);
            }
        }
    }
}
