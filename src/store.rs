//! Our device identity, device token and user token, one file per cloud:
//! $XDG_CONFIG_HOME/rmclient/<profile>.json (default ~/.config).
//! RMCLIENT_CONFIG_HOME and RMCLIENT_DATA_HOME, when set, replace the XDG base folders for
//! rmclient alone: tests use them so the browser that xdg-open starts still sees the user's
//! own XDG settings (a test XDG_CONFIG_HOME made it fall back to the system default browser). The production profile holds a
//! real pairing with the user's account; bench profiles never mix with it.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::api::Cloud;

#[derive(Serialize, Deserialize)]
pub struct Profile {
    /// Generated once; the cloud addresses this client by it (sourceDeviceID, targetClientId).
    pub device_id: String,
    pub device_token: Option<String>,
    /// The last user token, as the app keeps it in QSettings `UserToken` (dialogs.md 2.2, 2.9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_token: Option<String>,
}

pub fn profile_name(cloud: &Cloud) -> String {
    match cloud {
        Cloud::Production => "production".into(),
        Cloud::Bench(u) => format!(
            "bench-{}-{}",
            u.host_str().unwrap_or("local"),
            u.port_or_known_default().unwrap_or(0)
        ),
    }
}

/// RMCLIENT_CONFIG_HOME, else $XDG_CONFIG_HOME, else ~/.config.
pub fn config_base() -> Result<PathBuf> {
    std::env::var_os("RMCLIENT_CONFIG_HOME")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("no HOME or XDG_CONFIG_HOME")
}

fn path(cloud: &Cloud) -> Result<PathBuf> {
    Ok(config_base()?.join("rmclient").join(format!("{}.json", profile_name(cloud))))
}

pub fn load(cloud: &Cloud) -> Result<Profile> {
    let p = path(cloud)?;
    match std::fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("reading {}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(Profile { device_id: uuid::Uuid::new_v4().to_string(), device_token: None, user_token: None })
        }
        Err(e) => Err(e.into()),
    }
}

pub fn save(cloud: &Cloud, p: &Profile) -> Result<()> {
    let path = path(cloud)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(p)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, &path)?;
    Ok(())
}

/// App settings the app keeps in QSettings, shared by every cloud profile:
/// $XDG_CONFIG_HOME/rmclient/settings.json, keyed by the app's setting names.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct Settings {
    /// Settings key 8 (getter FUN_14038abc0, setter FUN_14038ac40), a LibraryView.SortOrder.
    #[serde(rename = "HomeSortOrder", default)]
    pub home_sort_order: i64,
    /// "GridViewZoomFactor" (getter FUN_14038b270, setter FUN_14038b2f0), default 1.
    #[serde(rename = "GridViewZoomFactor", default = "one")]
    pub grid_zoom: f32,
    /// Settings.paperSize, key "PaperSize" (getter FUN_14038bce0, setter FUN_14038be20). Read it
    /// with `paper_size()`, which applies the getter's rule.
    #[serde(rename = "PaperSize", default, skip_serializing_if = "Option::is_none")]
    pub paper_size: Option<(u32, u32)>,
    /// User setting `Auth/automaticMigrate` (Authentication+0x190, a user Settings object): a
    /// user/new reply with `rm-migrate-auth-v2` sets it true while it is unset. Nothing that
    /// runs on desktop reads it (docs/traces/dialogs-shell.md row 1).
    #[serde(rename = "Auth/automaticMigrate", default, skip_serializing_if = "Option::is_none")]
    pub auth_automatic_migrate: Option<bool>,
    /// Settings.showInactiveWarning, key "ShowInactiveWarning" (getter FUN_14038b180, setter
    /// FUN_14038b200): whether "Cloud limit reached" shows (dialogs.md 3.10). Default true
    /// (getValue(ShowInactiveWarning, true), docs/traces/dialogs-shell.md row 4).
    #[serde(rename = "ShowInactiveWarning", default, skip_serializing_if = "Option::is_none")]
    pub show_inactive_warning: Option<bool>,
    /// rmclient's own key: the folder of Windows fonts EPUB pagination uses as the system fonts
    /// Qt falls back to on Windows (docs/epub-port.md 1.4). The app has no such setting; on
    /// Windows those fonts are simply installed.
    #[serde(rename = "rmclient/WindowsFontsFolder", default, skip_serializing_if = "Option::is_none")]
    pub windows_fonts: Option<String>,
    /// PlatformHelpers key 5 `LanguageCode`: the UI language LanguageSettings last activated
    /// (docs/traces/dialogs-shell.md row 3). Unset, startup uses the system locale's language.
    #[serde(rename = "LanguageCode", default, skip_serializing_if = "Option::is_none")]
    pub language_code: Option<String>,
    /// The legacy handwriting conversion key, read before `HandwritingConversion/Language` and
    /// removed by the setter (row 4). Read it with `handwriting_conversion_language()`.
    #[serde(rename = "LanguageHWR", default, skip_serializing_if = "Option::is_none")]
    pub language_hwr: Option<String>,
    /// Settings.handwritingConversionLanguage (getter FUN_14038b360, setter FUN_14038b4e0).
    #[serde(rename = "HandwritingConversion/Language", default, skip_serializing_if = "Option::is_none")]
    pub hwc_language: Option<String>,
    /// PlatformHelpers key 4 `WhatsNewVersionRead`: the What's new version last closed with its
    /// close icon or `Get started` (dialogs.md 3.6).
    #[serde(rename = "WhatsNewVersionRead", default, skip_serializing_if = "Option::is_none")]
    pub whats_new_version_read: Option<String>,
    /// Onboarding.clientEdit.completed: Settings.setRawValue("Onboarding", "ClientEdit"), stored
    /// as `Onboarding/ClientEdit` (OnboardingState.qml; ui/onboarding.rs). Unset reads false.
    #[serde(rename = "Onboarding/ClientEdit", default, skip_serializing_if = "Option::is_none")]
    pub onboarding_client_edit: Option<bool>,
    /// `Experimental/AnnotatePdfs` (PlatformApp FUN_1400a14f0 at 0x1400a179e, to the PDF
    /// exporter +0x2a1): PDF export writes highlights and, on PDF pages, ink as annotations.
    /// Unset (the default, an empty QVariant) is false; no UI sets it.
    #[serde(rename = "Experimental/AnnotatePdfs", default, skip_serializing_if = "Option::is_none")]
    pub annotate_pdfs: Option<bool>,
}

/// HandwritingLanguageModel::defaultCode (FUN_140399b80).
pub const HWC_DEFAULT: &str = "en_US";

/// The sizes the paperSize getter accepts, in its order (table 0x14102b900): reMarkable 1 and
/// 2, Paper Pro, Paper Pro Move.
pub const PAPER_SIZES: [(u32, u32); 3] = [(1404, 1872), (1620, 2160), (954, 1696)];

impl Settings {
    /// A stored size that is not one of PAPER_SIZES, or none, reads as 1404 x 1872.
    pub fn paper_size(&self) -> (u32, u32) {
        self.paper_size.filter(|p| PAPER_SIZES.contains(p)).unwrap_or(PAPER_SIZES[0])
    }

    /// The handwritingConversionLanguage getter (FUN_14038b360): `LanguageHWR` when the store
    /// has it, else `HandwritingConversion/Language`; a code `valid` rejects
    /// (HandwritingLanguageModel::validCode FUN_140399bf0, exact membership in its list), or
    /// none, gives `en_US`.
    pub fn handwriting_conversion_language(&self, valid: impl Fn(&str) -> bool) -> String {
        let v = if self.language_hwr.is_some() { &self.language_hwr } else { &self.hwc_language };
        v.as_deref().filter(|c| valid(c)).unwrap_or(HWC_DEFAULT).to_owned()
    }

    /// The setter (FUN_14038b4e0): remove `LanguageHWR`, write `HandwritingConversion/Language`
    /// as the code when valid, else `en_US`. It writes on every call, with no equal-value
    /// check. Returns whether the getter's value changed (the change signal).
    pub fn set_handwriting_conversion_language(&mut self, code: &str, valid: impl Fn(&str) -> bool) -> bool {
        let before = self.handwriting_conversion_language(&valid);
        self.language_hwr = None;
        self.hwc_language = Some(if valid(code) { code } else { HWC_DEFAULT }.to_owned());
        self.handwriting_conversion_language(&valid) != before
    }
}

fn one() -> f32 {
    1.0
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            home_sort_order: 0,
            grid_zoom: 1.0,
            paper_size: None,
            auth_automatic_migrate: None,
            show_inactive_warning: None,
            windows_fonts: None,
            language_code: None,
            language_hwr: None,
            hwc_language: None,
            whats_new_version_read: None,
            onboarding_client_edit: None,
            annotate_pdfs: None,
        }
    }
}

fn settings_path() -> Result<PathBuf> {
    Ok(config_base()?.join("rmclient").join("settings.json"))
}

// Unit tests never touch the user's settings.json: each test thread gets its own in-memory
// store, starting from the defaults.
#[cfg(test)]
thread_local! {
    static TEST_SETTINGS: std::cell::RefCell<Settings> = std::cell::RefCell::new(Settings::default());
}

/// Missing or unreadable settings give the defaults (logged), as QSettings does.
pub fn load_settings() -> Settings {
    #[cfg(test)]
    if true {
        return TEST_SETTINGS.with(|s| s.borrow().clone());
    }
    let Ok(p) = settings_path() else { return Settings::default() };
    match std::fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
            log::warn!("reading {}: {e}", p.display());
            Settings::default()
        }),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(s: &Settings) -> Result<()> {
    #[cfg(test)]
    if true {
        TEST_SETTINGS.with(|t| *t.borrow_mut() = s.clone());
        return Ok(());
    }
    let p = settings_path()?;
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(tmp, &p)?;
    Ok(())
}

/// Per-cloud data: $XDG_DATA_HOME/rmclient/<profile>/ (default ~/.local/share), holding the
/// synced library (xochitl's layout) and the sync tree.
pub fn data_dir(cloud: &Cloud) -> Result<PathBuf> {
    let base = std::env::var_os("RMCLIENT_DATA_HOME")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .context("no HOME or XDG_DATA_HOME")?;
    Ok(base.join("rmclient").join(profile_name(cloud)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_size_reads_like_the_getter() {
        let mut s = Settings::default();
        assert_eq!(s.paper_size(), (1404, 1872));
        s.paper_size = Some((954, 1696));
        assert_eq!(s.paper_size(), (954, 1696));
        s.paper_size = Some((1000, 1000));
        assert_eq!(s.paper_size(), (1404, 1872));
        // Unset optional keys stay out of the file, as with QSettings.
        let j = serde_json::to_value(Settings::default()).unwrap();
        assert!(j.get("PaperSize").is_none() && j.get("Auth/automaticMigrate").is_none());
        let back: Settings = serde_json::from_value(serde_json::json!({"PaperSize": [1620, 2160], "Auth/automaticMigrate": true})).unwrap();
        assert_eq!((back.paper_size(), back.auth_automatic_migrate), ((1620, 2160), Some(true)));
        let o: Settings = serde_json::from_value(serde_json::json!({"Onboarding/ClientEdit": true})).unwrap();
        assert_eq!(o.onboarding_client_edit, Some(true));
        assert!(j.get("Onboarding/ClientEdit").is_none());
    }

    /// Row 4: `LanguageHWR` wins while present, an invalid code reads as en_US, and the setter
    /// drops the legacy key, writes the new one (en_US for an invalid code) and reports a change.
    #[test]
    fn handwriting_language_reads_and_writes_like_the_app() {
        let valid = |c: &str| ["en_US", "de_DE", "fr_FR"].contains(&c);
        let mut s = Settings::default();
        assert_eq!(s.handwriting_conversion_language(valid), "en_US");
        s.hwc_language = Some("fr_FR".into());
        assert_eq!(s.handwriting_conversion_language(valid), "fr_FR");
        s.language_hwr = Some("de_DE".into());
        assert_eq!(s.handwriting_conversion_language(valid), "de_DE", "the legacy key is read first");
        s.language_hwr = Some("xx_XX".into());
        assert_eq!(s.handwriting_conversion_language(valid), "en_US", "an invalid legacy code is not skipped");
        assert!(s.set_handwriting_conversion_language("fr_FR", valid));
        assert_eq!((s.language_hwr.as_deref(), s.hwc_language.as_deref()), (None, Some("fr_FR")));
        assert!(!s.set_handwriting_conversion_language("fr_FR", valid), "same value: written, no change signal");
        assert!(s.set_handwriting_conversion_language("nope", valid));
        assert_eq!(s.hwc_language.as_deref(), Some("en_US"));
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!((j["HandwritingConversion/Language"].as_str(), j.get("LanguageHWR")), (Some("en_US"), None));
        let back: Settings = serde_json::from_value(serde_json::json!({"LanguageHWR": "de_DE"})).unwrap();
        assert_eq!(back.handwriting_conversion_language(valid), "de_DE");
    }

    /// Unit tests get a per-thread store, never the user's file.
    #[test]
    fn tests_never_touch_the_real_settings_file() {
        let mut s = load_settings();
        s.hwc_language = Some("de_DE".into());
        save_settings(&s).unwrap();
        assert_eq!(load_settings().hwc_language.as_deref(), Some("de_DE"));
        let other = std::thread::spawn(|| load_settings().hwc_language).join().unwrap();
        assert_eq!(other, None);
    }
}
