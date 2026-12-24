// src-tauri/src/commands/settings.rs
//
// Portable settings persistence replacing browser localStorage.
// Reads/writes settings.json in the portable data directory.
// Uses atomic write (temp file → rename) to prevent corruption on crash.
// Saves are serialized via Mutex to prevent concurrent rename races.
// Falls back to defaults if file doesn't exist or is corrupted.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Serializes concurrent `save_settings` calls so the .tmp rename
/// sequence is atomic across calls. Without this, two concurrent
/// saves can race on the shared `.tmp` path and corrupt the file.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

fn protect_system_files_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub auto_clear_log: bool,
    pub log_obfuscation: String, // "none" | "numbered" | "partial_mask"
    pub left_sidebar_width: f64,
    pub right_sidebar_width: f64,
    #[serde(default = "protect_system_files_default")]
    pub protect_system_files: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auto_clear_log: false,
            log_obfuscation: "none".into(),
            left_sidebar_width: 33.33,
            right_sidebar_width: 33.33,
            protect_system_files: true,
        }
    }
}

fn settings_path() -> Result<PathBuf, String> {
    Ok(knockknock_engine::paths::portable_data_dir()?.join("settings.json"))
}

fn load_settings(path: &Path) -> Result<AppSettings, String> {
    if !path.exists() {
        return Ok(AppSettings::default());
    }

    let data =
        std::fs::read_to_string(path).map_err(|e| format!("Failed to read settings: {e}"))?;

    match serde_json::from_str(&data) {
        Ok(s) => Ok(s),
        Err(e) => {
            // Corrupted file - return defaults so the app always starts.
            // The corrupted file will be overwritten on next save.
            eprintln!("[KnockKnock] Corrupted settings.json, using defaults: {e}");
            Ok(AppSettings::default())
        }
    }
}

/// The stored protection value for execution. A missing, corrupt or unreadable
/// file keeps protection on; only a readable stored `false` turns it off.
fn stored_protect_system_files(path: &Path) -> bool {
    load_settings(path).map_or(true, |settings| settings.protect_system_files)
}

pub(crate) fn protect_system_files() -> bool {
    settings_path().map_or(true, |path| stored_protect_system_files(&path))
}

#[tauri::command]
pub fn get_settings() -> Result<AppSettings, String> {
    let path = settings_path()?;
    load_settings(&path)
}

#[tauri::command]
pub fn save_settings(settings: AppSettings) -> Result<(), String> {
    let _guard = SAVE_LOCK
        .lock()
        .map_err(|e| format!("Settings save lock poisoned: {e}"))?;

    let path = settings_path()?;
    let json = serde_json::to_string_pretty(&settings)
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;

    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);

    let mut file =
        std::fs::File::create(&tmp).map_err(|e| format!("Failed to create settings tmp: {e}"))?;
    file.write_all(json.as_bytes())
        .map_err(|e| format!("Failed to write settings: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("Failed to fsync settings: {e}"))?;
    drop(file);

    // Rust 1.86+ uses FILE_RENAME_FLAG_POSIX_SEMANTICS on Windows,
    // making std::fs::rename atomic. The MSRV in Cargo.toml guarantees
    // this, so no explicit remove_file fallback is needed.
    std::fs::rename(&tmp, &path).map_err(|e| format!("Failed to save settings: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_0_6_0_settings_load_unchanged() {
        let json = r#"{
            "auto_clear_log": true,
            "log_obfuscation": "numbered",
            "left_sidebar_width": 21.5,
            "right_sidebar_width": 7.25
        }"#;

        let settings: AppSettings = serde_json::from_str(json).expect("v0.6.0 settings");

        assert!(settings.auto_clear_log);
        assert_eq!(settings.log_obfuscation, "numbered");
        assert_eq!(settings.left_sidebar_width, 21.5);
        assert_eq!(settings.right_sidebar_width, 7.25);
        assert!(settings.protect_system_files);
    }

    #[test]
    fn one_missing_field_keeps_the_others() {
        let json = r#"{
            "auto_clear_log": true,
            "log_obfuscation": "partial_mask",
            "right_sidebar_width": 12.5,
            "protect_system_files": false
        }"#;

        let settings: AppSettings = serde_json::from_str(json).expect("partial settings");

        assert!(settings.auto_clear_log);
        assert_eq!(settings.log_obfuscation, "partial_mask");
        assert_eq!(settings.left_sidebar_width, 33.33);
        assert_eq!(settings.right_sidebar_width, 12.5);
        assert!(!settings.protect_system_files);
    }

    #[test]
    fn unreadable_settings_keep_protection_on() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("settings.json");

        assert!(stored_protect_system_files(&path), "missing file");
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).expect("write unreadable settings");
        assert!(stored_protect_system_files(&path), "unreadable file");
        std::fs::write(&path, b"{ not json").expect("write corrupt settings");
        assert!(stored_protect_system_files(&path), "corrupt file");
        std::fs::write(&path, r#"{"protect_system_files": false}"#).expect("write off setting");
        assert!(!stored_protect_system_files(&path), "stored off setting");
    }
}
