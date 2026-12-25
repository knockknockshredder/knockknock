// src-tauri/src/commands/vault.rs
//
// Tauri commands that expose the vault over IPC. All commands operate on
// the user's pending shred targets. The PIN is passed
// per-call and never persisted by the frontend.

use crate::vault::storage::{EraseWarning, VaultLoadDto, VaultStore};
use crate::{pin, vault};
use knockknock_engine::shredder::root_execution::types::VaultTarget;

#[tauri::command]
pub async fn save_vault(
    targets: Vec<VaultTarget>,
    pin: String,
) -> Result<Option<EraseWarning>, String> {
    tokio::task::spawn_blocking(move || {
        pin::with_pin_settled(|| {
            let store = VaultStore::production().map_err(String::from)?;
            store.save_v2(&targets, &pin).map_err(String::from)
        })
    })
    .await
    .map_err(|e| format!("Task panicked: {:?}", e))?
}

#[tauri::command]
pub async fn load_vault(pin: String) -> Result<VaultLoadDto, String> {
    tokio::task::spawn_blocking(move || {
        let store = VaultStore::production().map_err(String::from)?;
        store.load(&pin).map_err(String::from)
    })
    .await
    .map_err(|e| format!("Task panicked: {:?}", e))?
}

#[tauri::command]
pub async fn clear_vault(current_pin: String) -> Result<Option<EraseWarning>, String> {
    tokio::task::spawn_blocking(move || {
        if pin::has_pin() && !pin::verify_pin(&current_pin)? {
            return Err("PIN is incorrect".to_string());
        }
        vault::storage::clear()
    })
    .await
    .map_err(|e| format!("Task panicked: {:?}", e))?
}

/// Run before the saved list is read: restores or erases what an interrupted
/// save or erase left behind.
#[tauri::command]
pub async fn recover_vault() -> Result<Option<EraseWarning>, String> {
    tokio::task::spawn_blocking(|| {
        let store = VaultStore::production().map_err(String::from)?;
        store.recover().map_err(String::from)
    })
    .await
    .map_err(|e| format!("Task panicked: {:?}", e))?
}

#[tauri::command]
pub fn vault_exists() -> bool {
    vault::storage::exists()
}
