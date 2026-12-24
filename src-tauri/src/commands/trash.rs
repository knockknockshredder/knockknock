// src-tauri/src/commands/trash.rs

use knockknock_engine::trash::{scan, TrashReason, TrashReport};

/// Read-only listing of the current user's Recycle Bin / Trash.
#[tauri::command]
pub async fn get_trash_report() -> Result<TrashReport, TrashReason> {
    tokio::task::spawn_blocking(scan)
        .await
        .map_err(|_| TrashReason::Io)?
}
