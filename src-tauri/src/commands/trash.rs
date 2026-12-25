// src-tauri/src/commands/trash.rs

use crate::commands::shred::run_confirmed;
use knockknock_engine::shredder::root_execution::types::BatchRootResult;
use knockknock_engine::shredder::types::{DeletionMethod, DeletionPolicy, WriteCheck};
use knockknock_engine::trash::{delete, scan, BinSelection, TrashReason, TrashReport};
use tauri::AppHandle;

/// Read-only listing of the current user's Recycle Bin / Trash.
#[tauri::command]
pub async fn get_trash_report() -> Result<TrashReport, TrashReason> {
    tokio::task::spawn_blocking(scan)
        .await
        .map_err(|_| TrashReason::Io)?
}

/// Deletes the confirmed bin items. Only ids cross from the interface; the
/// engine looks each of them up again.
#[tauri::command]
pub async fn shred_trash(
    app: AppHandle,
    bins: Vec<BinSelection>,
    method: DeletionMethod,
    write_check: WriteCheck,
    log_obfuscation: String,
    protect_system_files: bool,
) -> Result<BatchRootResult, String> {
    let policy = DeletionPolicy {
        method,
        write_check,
    };
    run_confirmed(
        app,
        log_obfuscation,
        protect_system_files,
        move |protection, progress, cancel, journal| {
            delete(&bins, policy, protection, progress, cancel, journal)
                .map_err(|reason| format!("The bins could not be listed: {reason:?}"))
        },
    )
    .await
}
