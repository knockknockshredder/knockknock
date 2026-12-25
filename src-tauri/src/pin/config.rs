// src-tauri/src/pin/config.rs

use knockknock_engine::erase::{self, EraseError, EraseSteps, FsSteps, ReplaceError};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn write_synced_tmp(path: &Path, content: &str) -> Result<PathBuf, String> {
    let tmp = path.with_extension("tmp");
    fs::File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(content.as_bytes())?;
            file.sync_all()
        })
        .map_err(|e| format!("Failed to write {}: {}", tmp.display(), e))?;
    set_owner_only(&tmp)?;
    Ok(tmp)
}

/// Atomic file write: write to `<path>.tmp`, sync it, rename it over `path`
/// and sync the rename, so that a power cut leaves the old or the new content.
fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    let tmp = write_synced_tmp(path, content)?;
    fs::rename(&tmp, path).map_err(|e| format!("Failed to rename {}: {}", path.display(), e))?;
    FsSteps
        .sync_rename(path)
        .map_err(|e| format!("Failed to sync {}: {}", path.display(), e))
}

struct PinSteps;

impl EraseSteps for PinSteps {
    #[cfg(test)]
    fn sync_rename(&self, renamed: &Path) -> std::io::Result<()> {
        if faults::PIN_SYNC_FAILS.get() {
            return Err(std::io::Error::other("injected sync failure"));
        }
        FsSteps.sync_rename(renamed)
    }
}

/// [`atomic_write`], and the replaced content, which holds a PIN hash, is then
/// overwritten, best effort.
fn replace_secret(path: &Path, content: &str) -> Result<(), String> {
    let tmp = write_synced_tmp(path, content)?;
    match erase::replace_file(path, &PinSteps, || fs::rename(&tmp, path)) {
        Ok(overwritten) => {
            if !overwritten {
                eprintln!("[KnockKnock] the previous PIN config could not be overwritten");
            }
            Ok(())
        }
        Err(ReplaceError::Replace(e)) => Err(format!("Failed to rename {}: {}", path.display(), e)),
        Err(ReplaceError::NotDurable(e)) => {
            Err(format!("Failed to sync {}: {}", path.display(), e))
        }
    }
}

#[cfg(test)]
pub(crate) mod faults {
    use std::cell::Cell;

    thread_local! {
        /// The rename of `pin.json` happens, syncing it fails.
        pub static PIN_SYNC_FAILS: Cell<bool> = const { Cell::new(false) };
        /// Syncing the saved list fails.
        pub static LIST_SYNC_FAILS: Cell<bool> = const { Cell::new(false) };
    }
}

// --- Permission helpers ---
//
// All sensitive files live under <config_dir>/KnockKnock/. On Unix we tighten
// the directory to 0o700 (owner-only traversable) and every file to 0o600
// (owner-only readable/writable). On Windows the default ACL for files
// inside a user profile directory already restricts access to the owning
// user, so these are no-ops there.

#[cfg(unix)]
pub(crate) fn set_owner_only(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Failed to stat {}: {}", path.display(), e))?;
    let mut perms = meta.permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(path, perms)
        .map_err(|e| format!("Failed to chmod 0o600 {}: {}", path.display(), e))
}

#[cfg(not(unix))]
pub(crate) fn set_owner_only(_path: &Path) -> Result<(), String> {
    // Windows: default ACL is owner-only for files in user profile dirs.
    // Future: explicit ACL hardening if multi-user scenarios arise.
    Ok(())
}

#[cfg(unix)]
pub(crate) fn set_owner_only_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Failed to stat {}: {}", path.display(), e))?;
    let mut perms = meta.permissions();
    perms.set_mode(0o700);
    std::fs::set_permissions(path, perms)
        .map_err(|e| format!("Failed to chmod 0o700 {}: {}", path.display(), e))
}

#[cfg(not(unix))]
pub(crate) fn set_owner_only_dir(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn set_owner_only_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {}", e))?;
        set_owner_only_dir(parent)?;
    }
    Ok(())
}

fn get_config_path() -> PathBuf {
    let mut path =
        knockknock_engine::paths::portable_data_dir().unwrap_or_else(|_| PathBuf::from("."));
    path.push("pin.json");
    path
}

fn get_lockout_path() -> PathBuf {
    let mut path =
        knockknock_engine::paths::portable_data_dir().unwrap_or_else(|_| PathBuf::from("."));
    path.push("lockout.json");
    path
}

/// A PIN change whose saved list may not be re-encrypted yet. The salt of the
/// list under the previous PIN tells whether it has been.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinChange {
    /// The new hash, under the same key as without a change.
    pub pin_hash: String,
    pub previous_pin_hash: String,
    pub previous_vault_salt: Vec<u8>,
}

fn write_pin_config(config: serde_json::Value) -> Result<(), String> {
    let path = get_config_path();
    set_owner_only_parent(&path)?;
    replace_secret(&path, &config.to_string())
}

pub fn save_pin_hash(hash: &str) -> Result<(), String> {
    write_pin_config(serde_json::json!({ "pin_hash": hash }))
}

pub fn save_pin_change(change: &PinChange) -> Result<(), String> {
    write_pin_config(
        serde_json::to_value(change)
            .map_err(|e| format!("Failed to serialize PIN config: {}", e))?,
    )
}

/// The unfinished PIN change, if one is recorded. A record that cannot be read
/// in full is an error.
pub fn load_pin_change() -> Result<Option<PinChange>, String> {
    let Some(config) = read_pin_config(&get_config_path())? else {
        return Ok(None);
    };
    if config.get("previous_pin_hash").is_none() {
        return Ok(None);
    }
    serde_json::from_value(config)
        .map(Some)
        .map_err(|e| format!("Failed to parse PIN config: {}", e))
}

pub fn load_pin_hash() -> Result<Option<String>, String> {
    load_pin_hash_at(&get_config_path())
}

fn load_pin_hash_at(path: &Path) -> Result<Option<String>, String> {
    Ok(read_pin_config(path)?.and_then(|config| config["pin_hash"].as_str().map(str::to_string)))
}

fn read_pin_config(path: &Path) -> Result<Option<serde_json::Value>, String> {
    if !path.exists() {
        return Ok(None);
    }

    let content =
        fs::read_to_string(path).map_err(|e| format!("Failed to read PIN config: {}", e))?;

    serde_json::from_str(&content)
        .map(Some)
        .map_err(|e| format!("Failed to parse PIN config: {}", e))
}

/// Remove the PIN hash, erasing it and any copy an interrupted write or
/// removal left, best effort.
pub fn remove_pin_hash() -> Result<(), String> {
    let path = get_config_path();
    let mut copies = erase::leftovers(&path).unwrap_or_default();
    copies.push(path.with_extension("tmp"));
    for copy in copies {
        if let Err(e) = erase::erase_leftover(&copy, &FsSteps) {
            eprintln!("[KnockKnock] a PIN config copy could not be erased: {e}");
        }
    }
    match erase::erase_file(&path, &FsSteps) {
        Ok(()) => Ok(()),
        Err(EraseError::NotErased(e)) => {
            eprintln!("[KnockKnock] the PIN config could not be erased: {e}");
            Ok(())
        }
        // It could not even be renamed: unlink it at least.
        Err(EraseError::Kept(_)) => {
            fs::remove_file(&path).map_err(|e| format!("Failed to remove PIN config: {}", e))
        }
    }
}

/// Persisted lockout state. Survives app restarts so attackers cannot simply
/// relaunch the app to reset failed-attempt counters.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LockoutState {
    pub failed_attempts: u32,
    pub lockout_until_unix: Option<u64>,
}

pub fn save_lockout_state(state: &LockoutState) -> Result<(), String> {
    let path = get_lockout_path();
    set_owner_only_parent(&path)?;
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("Failed to serialize lockout state: {}", e))?;
    atomic_write(&path, &json)?;
    Ok(())
}

pub fn load_lockout_state() -> Result<LockoutState, String> {
    load_lockout_state_at(&get_lockout_path())
}

fn load_lockout_state_at(path: &Path) -> Result<LockoutState, String> {
    if !path.exists() {
        return Ok(LockoutState::default());
    }

    let content =
        fs::read_to_string(path).map_err(|e| format!("Failed to read lockout state: {}", e))?;

    let state: LockoutState = serde_json::from_str(&content)
        .map_err(|e| format!("Failed to parse lockout state: {}", e))?;

    Ok(state)
}

/// `true` only if the lockout file exists and is parseable but the file's
/// content is empty / corrupt / not a valid `LockoutState`. Used by the
/// startup path to decide whether to refuse to start (tampering signal).
pub fn lockout_file_is_corrupt() -> bool {
    let path = get_lockout_path();
    if !path.exists() {
        return false;
    }
    let Ok(content) = fs::read_to_string(&path) else {
        return true;
    };
    serde_json::from_str::<LockoutState>(&content).is_err()
}

pub fn clear_lockout_state() -> Result<(), String> {
    let path = get_lockout_path();
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Failed to remove lockout state: {}", e))?;
    }
    Ok(())
}

// --- PIN enabled flag (separate from PIN hash existence) ---

fn get_enabled_path() -> PathBuf {
    let mut path =
        knockknock_engine::paths::portable_data_dir().unwrap_or_else(|_| PathBuf::from("."));
    path.push("pin_enabled");
    path
}

pub fn save_pin_enabled(enabled: bool) -> Result<(), String> {
    let path = get_enabled_path();
    set_owner_only_parent(&path)?;
    let value = if enabled { "1" } else { "0" };
    atomic_write(&path, value)?;
    Ok(())
}

pub fn load_pin_enabled() -> Result<bool, String> {
    load_pin_enabled_at(&get_enabled_path())
}

fn load_pin_enabled_at(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false); // never been set → not enabled
    }
    fs::read_to_string(path)
        .map(|s| s.trim() == "1")
        .map_err(|e| format!("Failed to read PIN enabled state: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_v0_6_0_pin_files_unchanged() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let pin = temp.path().join("pin.json");
        let lockout = temp.path().join("lockout.json");
        let enabled = temp.path().join("pin_enabled");

        let pin_fixture =
            r#"{"pin_hash":"$2b$12$abcdefghijklmnopqrstuuJ0m7K3xLQ5g5z7o1Z3b1G1j1j1j1j1j1j1j1"}"#;
        let lockout_fixture =
            "{\n  \"failed_attempts\": 3,\n  \"lockout_until_unix\": 1767225600\n}";
        fs::write(&pin, pin_fixture).expect("write pin fixture");
        fs::write(&lockout, lockout_fixture).expect("write lockout fixture");
        fs::write(&enabled, "1").expect("write pin_enabled fixture");

        assert_eq!(
            load_pin_hash_at(&pin).expect("load v0.6.0 pin.json"),
            Some("$2b$12$abcdefghijklmnopqrstuuJ0m7K3xLQ5g5z7o1Z3b1G1j1j1j1j1j1j1j1".to_string())
        );
        let state = load_lockout_state_at(&lockout).expect("load v0.6.0 lockout.json");
        assert_eq!(state.failed_attempts, 3);
        assert_eq!(state.lockout_until_unix, Some(1_767_225_600));
        assert!(load_pin_enabled_at(&enabled).expect("load v0.6.0 pin_enabled"));
        assert_eq!(fs::read_to_string(&pin).unwrap(), pin_fixture);
        assert_eq!(fs::read_to_string(&lockout).unwrap(), lockout_fixture);
        assert_eq!(fs::read_to_string(&enabled).unwrap(), "1");
    }
}
