// src-tauri/src/commands/trash.rs

use crate::commands::shred::{obfuscation_mode, run_confirmed};
use knockknock_engine::shredder::logging::{obfuscate_path, LogObfuscation};
use knockknock_engine::shredder::root_execution::types::BatchRootResult;
use knockknock_engine::shredder::types::{DeletionMethod, DeletionPolicy, WriteCheck};
use knockknock_engine::trash::{delete, scan, BinSelection, TrashReason, TrashReport};
use std::path::Path;
use std::sync::{Arc, OnceLock};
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
    let obfuscation = obfuscation_mode(&log_obfuscation);
    let names = Arc::new(OnceLock::new());
    let found = Arc::clone(&names);
    let mut result = run_confirmed(
        app,
        log_obfuscation,
        protect_system_files,
        move |protection, progress, cancel, journal| {
            let (result, originals) = delete(&bins, policy, protection, progress, cancel, journal)
                .map_err(|reason| format!("The bins could not be listed: {reason:?}"))?;
            let _ = found.set(originals);
            Ok(result)
        },
    )
    .await?;
    // Only now: free-space cleanup has taken the real paths.
    if let Some(names) = names.get() {
        names.apply(&mut result);
    }
    mask_paths(&mut result, obfuscation);
    Ok(result)
}

/// The interface writes these paths into the log, so they follow the log
/// masking setting like the progress lines do.
fn mask_paths(result: &mut BatchRootResult, obfuscation: LogObfuscation) {
    let mut index = 0;
    for root in &mut result.roots {
        index += 1;
        root.requested_path = obfuscate_path(Path::new(&root.requested_path), obfuscation, index);
        for failure in &mut root.failures {
            failure.path = obfuscate_path(Path::new(&failure.path), obfuscation, index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knockknock_engine::shredder::root_execution::types::{
        FileFailureDto, RootResultDto, RootStatus, TargetKind,
    };
    use knockknock_engine::shredder::types::{FailureReason, WriteCheckOutcome};

    #[test]
    fn result_paths_are_masked_like_the_log() {
        let path = "C:\\Users\\u\\secret.txt".to_string();
        let mut result = BatchRootResult {
            run_id: "r".to_string(),
            roots: vec![RootResultDto {
                target_id: "C:|a".to_string(),
                requested_path: path.clone(),
                kind: TargetKind::File,
                status: RootStatus::Failed,
                root_removed: false,
                files_overwritten: 0,
                files_may_be_recoverable: 0,
                files_failed: 1,
                files_not_started: 0,
                directories_removed: 0,
                links_removed: 0,
                bytes_overwritten: 0,
                write_check: WriteCheckOutcome::NotRun,
                recoverable_reasons: Vec::new(),
                failures: vec![FileFailureDto {
                    path,
                    reason: FailureReason::InUse,
                    content_overwritten: false,
                    detail: String::new(),
                }],
                on_ssd: false,
            }],
        };

        mask_paths(&mut result, obfuscation_mode("numbered"));

        assert_eq!(result.roots[0].requested_path, "File_1");
        assert_eq!(result.roots[0].failures[0].path, "File_1");
    }
}
