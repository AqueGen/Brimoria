use tauri::AppHandle;

use crate::general_settings::Preferences;

#[cfg(windows)]
pub(crate) fn taskbar_supported() -> bool {
    windows_version::OsVersion::current().build >= 22000
}

#[cfg(not(windows))]
pub(crate) fn taskbar_supported() -> bool {
    false
}

pub(crate) fn apply(_app: &AppHandle, _prefs: &Preferences) {}
