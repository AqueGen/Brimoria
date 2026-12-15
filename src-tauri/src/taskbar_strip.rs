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

pub(crate) fn light_taskbar() -> bool {
    false
}

pub(crate) fn strip_rect() -> Option<tauri::PhysicalRect<i32, u32>> {
    None
}

pub(crate) fn mark_rendered() {}
