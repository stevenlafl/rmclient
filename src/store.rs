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
#[derive(Serialize, Deserialize, Debug, PartialEq)]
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
    /// Onboarding.clientEdit.completed: Settings.setRawValue("Onboarding", "ClientEdit"), stored
    /// as `Onboarding/ClientEdit` (OnboardingState.qml; ui/onboarding.rs). Unset reads false.
    #[serde(rename = "Onboarding/ClientEdit", default, skip_serializing_if = "Option::is_none")]
    pub onboarding_client_edit: Option<bool>,
}

/// The sizes the paperSize getter accepts, in its order (table 0x14102b900): reMarkable 1 and
/// 2, Paper Pro, Paper Pro Move.
pub const PAPER_SIZES: [(u32, u32); 3] = [(1404, 1872), (1620, 2160), (954, 1696)];

impl Settings {
    /// A stored size that is not one of PAPER_SIZES, or none, reads as 1404 x 1872.
    pub fn paper_size(&self) -> (u32, u32) {
        self.paper_size.filter(|p| PAPER_SIZES.contains(p)).unwrap_or(PAPER_SIZES[0])
    }
}

fn one() -> f32 {
    1.0
}

impl Default for Settings {
    fn default() -> Self {
        Settings { home_sort_order: 0, grid_zoom: 1.0, paper_size: None, auth_automatic_migrate: None, show_inactive_warning: None, windows_fonts: None, onboarding_client_edit: None }
    }
}

fn settings_path() -> Result<PathBuf> {
    Ok(config_base()?.join("rmclient").join("settings.json"))
}

/// Missing or unreadable settings give the defaults (logged), as QSettings does.
pub fn load_settings() -> Settings {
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
}
