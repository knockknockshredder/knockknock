// src-tauri/src/commands/shred.rs

use crate::progress::TauriProgressReporter;
use knockknock_engine::cleanup::{CleanupRequest, CleanupStepDto};
use knockknock_engine::drive::{self, DriveInfo};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::logging::LogObfuscation;
use knockknock_engine::shredder::policy::{check_target, ProtectedLocations, Protection};
use knockknock_engine::shredder::review::{DeletionReview, ReviewRequest};
use knockknock_engine::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootsRequest, TargetKind,
};
use knockknock_engine::shredder::traits::ProgressReporter;
use knockknock_engine::shredder::types::*;
use knockknock_engine::shredder::validation::{
    classify_path, is_network_drive, validate_path, PathClassification,
};
use std::sync::{Arc, Mutex, PoisonError};
use tauri::AppHandle;

#[tauri::command]
pub async fn execute_roots(
    app: AppHandle,
    request: ExecuteRootsRequest,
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
            Ok(knockknock_engine::shredder::execute_roots_core(
                request, policy, protection, progress, cancel, journal,
            ))
        },
    )
    .await
}

pub(crate) fn obfuscation_mode(setting: &str) -> LogObfuscation {
    match setting {
        "numbered" => LogObfuscation::Numbered,
        "partial_mask" => LogObfuscation::PartialMask,
        _ => LogObfuscation::None,
    }
}

/// What every confirmed run shares: its Stop, its progress, its crash record,
/// the protection it was confirmed with and its free-space cleanup record.
pub(crate) async fn run_confirmed(
    app: AppHandle,
    log_obfuscation: String,
    protect_system_files: bool,
    run: impl FnOnce(
            &Protection,
            Arc<dyn ProgressReporter>,
            &CancellationToken,
            &JournalStore,
        ) -> Result<BatchRootResult, String>
        + Send
        + 'static,
) -> Result<BatchRootResult, String> {
    let cancel = knockknock_engine::shredder::cancel::get_global_token().ok_or_else(|| {
        "No active shred operation; call begin_shred_operation before executing roots.".to_string()
    })?;

    let obfuscation = obfuscation_mode(&log_obfuscation);
    let progress: Arc<dyn ProgressReporter> =
        Arc::new(TauriProgressReporter::new(app, obfuscation));
    let journal = JournalStore::portable().map_err(|error| error.to_string())?;

    tokio::task::spawn_blocking(move || {
        crate::commands::recovery::finish_recovery();
        let protection = run_protection(protect_system_files)?;
        let result = run(&protection, progress, &cancel, &journal)?;
        knockknock_engine::cleanup::store_run(knockknock_engine::shredder::cleanup_run(&result));
        Ok(result)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

/// The stored setting as it was when the confirmed run began.
static RUN_PROTECT: Mutex<Option<bool>> = Mutex::new(None);

fn record_run_protection() {
    *RUN_PROTECT.lock().unwrap_or_else(PoisonError::into_inner) =
        Some(crate::commands::settings::protect_system_files());
}

/// What a confirmed run may not delete. `reviewed` is what the confirmation
/// showed; it can only make the run stricter than the stored setting.
pub(crate) fn run_protection(reviewed: bool) -> Result<Protection, String> {
    let stored = RUN_PROTECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ok_or("No active shred operation; call begin_shred_operation first.")?;
    Ok(Protection {
        locations: ProtectedLocations::detect().map_err(|error| error.to_string())?,
        protect_system_files: stored || reviewed,
    })
}

/// What a review or a target check reports as protected. The stored setting
/// decides whether system locations, mount roots and the home stay protected.
pub(crate) fn protection() -> Result<Protection, String> {
    protection_from(ProtectedLocations::detect)
}

fn protection_from(
    detect: impl FnOnce() -> Result<ProtectedLocations, ShredError>,
) -> Result<Protection, String> {
    Ok(Protection {
        locations: detect().map_err(|error| error.to_string())?,
        protect_system_files: crate::commands::settings::protect_system_files(),
    })
}

/// What a deletion would do before anything on disk changes.
#[tauri::command]
pub async fn review_deletion(request: ReviewRequest) -> Result<DeletionReview, String> {
    tokio::task::spawn_blocking(move || {
        // Every confirmation starts with a review, so records from older
        // confirmations can no longer be cleaned up.
        knockknock_engine::cleanup::discard_runs();
        let protection = protection()?;
        Ok(knockknock_engine::shredder::review::review_deletion(
            &request,
            &protection,
        ))
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

/// Runs the optional free-space cleanup the user explicitly asked for. Volumes
/// come from the in-memory run record, never from caller paths.
#[tauri::command]
pub async fn run_cleanup(request: CleanupRequest) -> Result<Vec<CleanupStepDto>, String> {
    tokio::task::spawn_blocking(move || knockknock_engine::cleanup::run_cleanup(request))
        .await
        .map_err(|e| format!("Task failed: {}", e))
}

#[tauri::command]
pub fn cancel_shred() {
    knockknock_engine::shredder::cancel::cancel_global();
}

#[tauri::command]
pub fn begin_shred_operation() {
    record_run_protection();
    knockknock_engine::shredder::cancel::begin_global_operation();
}

#[tauri::command]
pub fn is_shred_operation_cancelled() -> bool {
    knockknock_engine::shredder::cancel::is_global_operation_cancelled()
}

/// Re-launch the current executable with administrator privileges.
///
/// On Windows, this invokes `ShellExecuteW` with the `runas` verb, which
/// triggers the standard UAC elevation prompt. On a successful elevation
/// request the current process exits so the elevated instance can replace
/// it. On any failure (user cancelled UAC, no admin token available, etc.)
/// an error string is returned to the frontend.
///
/// On non-Windows platforms, returns an "unsupported" error so the UI can
/// hide the elevation control.
#[tauri::command]
pub fn request_elevation() -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let exe = std::env::current_exe()
            .map_err(|e| format!("Cannot determine executable path: {}", e))?;

        let exe_wide: Vec<u16> = exe
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let verb: Vec<u16> = "runas\0".encode_utf16().collect();

        // ShellExecuteW returns an HINSTANCE. Values > 32 indicate success;
        // values <= 32 are predefined error codes (SE_ERR_*).
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                exe_wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };

        if (result as isize) > 32 {
            // Exit the non-elevated instance so the elevated one takes over.
            std::process::exit(0);
        } else {
            Err(format!(
                "Elevation request failed (ShellExecuteW returned {})",
                result as isize
            ))
        }
    }

    #[cfg(not(windows))]
    {
        Err("Elevation is not supported on this platform".to_string())
    }
}

/// Collect metadata for a single file path.
///
/// `kind` is the classification surfaced to the frontend (see
/// `FileMetadata`). `is_shortcut` and `shortcut_target` are populated only
/// when the caller passed a non-`Normal` classification. Normal files pass
/// `false, None`.
fn collect_file_metadata(
    path: &std::path::Path,
    path_str: &str,
    kind: TargetKind,
    is_shortcut: bool,
    shortcut_target: Option<String>,
) -> Option<FileMetadata> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return None,
    };

    if !metadata.file_type().is_file() {
        return None;
    }

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    Some(FileMetadata {
        path: path_str.to_string(),
        name,
        size: metadata.len(),
        kind,
        is_shortcut,
        shortcut_target,
    })
}

#[tauri::command]
pub fn validate_paths(paths: Vec<String>) -> Result<(Vec<FileMetadata>, Vec<RefusedPath>), String> {
    validate_paths_with(paths, protection())
}

fn validate_paths_with(
    paths: Vec<String>,
    protection: Result<Protection, String>,
) -> Result<(Vec<FileMetadata>, Vec<RefusedPath>), String> {
    let mut valid = Vec::new();
    let mut refused = Vec::new();
    let protection = protection?;
    let mut refuse = |path: &str, reason: FailureReason| {
        refused.push(RefusedPath {
            path: path.to_string(),
            reason,
        });
    };
    for path_str in paths {
        let path = std::path::Path::new(&path_str);
        if path.as_os_str().is_empty()
            || !path.is_absolute()
            || path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            refuse(&path_str, FailureReason::InvalidPath);
            continue;
        }
        if is_network_drive(path) {
            refuse(&path_str, FailureReason::Network);
            continue;
        }

        // Classify via the same logic the shredder uses, so the metadata
        // surfaced to the UI matches what the shredder will see. Every
        // refusal is returned with its path and stable reason code.
        let classification = match classify_path(path) {
            Ok(c) => c,
            Err(error) => {
                refuse(&path_str, error.failure_reason());
                continue;
            }
        };
        if let Err(reason) =
            check_target(path, &protection.locations, protection.protect_system_files)
        {
            refuse(&path_str, reason);
            continue;
        }

        match classification {
            PathClassification::Shortcut { target } => {
                // Surface the shortcut with its resolved target. Link policy:
                // `.lnk` shell shortcuts are ordinary file data (kind `File`),
                // while real filesystem links (Unix symlinks, NTFS symlinks,
                // junctions) stay non-executable (kind `Link`). The frontend
                // uses `is_shortcut` to render the warning badge and
                // `shortcut_target` for the tooltip.
                let kind = match std::fs::symlink_metadata(path) {
                    Ok(meta) if meta.file_type().is_symlink() => TargetKind::Link,
                    Ok(_) => TargetKind::File,
                    Err(error) => {
                        refuse(
                            &path_str,
                            ShredError::from_io_error(path.to_path_buf(), error).failure_reason(),
                        );
                        continue;
                    }
                };
                if kind == TargetKind::Link {
                    refuse(&path_str, FailureReason::Link);
                    continue;
                }
                if let Some(meta) = collect_file_metadata(
                    path,
                    &path_str,
                    kind,
                    true,
                    Some(target.to_string_lossy().to_string()),
                ) {
                    valid.push(meta);
                } else {
                    refuse(&path_str, FailureReason::NotFound);
                }
            }
            PathClassification::Normal => {
                // `Normal` covers both files and directories. Files become
                // shred candidates; a selected directory root is preserved as
                // a single `Directory` record so the frontend can render it as
                // a folder. Recursion happens only inside `execute_roots` with
                // the trusted adapters.
                let sym_meta = match std::fs::symlink_metadata(path) {
                    Ok(m) => m,
                    Err(error) => {
                        refuse(
                            &path_str,
                            ShredError::from_io_error(path.to_path_buf(), error).failure_reason(),
                        );
                        continue;
                    }
                };

                if sym_meta.file_type().is_file() {
                    if let Some(meta) =
                        collect_file_metadata(path, &path_str, TargetKind::File, false, None)
                    {
                        valid.push(meta);
                    } else {
                        refuse(&path_str, FailureReason::NotFound);
                    }
                } else if sym_meta.file_type().is_dir() {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "unknown".to_string());
                    valid.push(FileMetadata {
                        path: path_str,
                        name,
                        size: sym_meta.len(),
                        kind: TargetKind::Directory,
                        is_shortcut: false,
                        shortcut_target: None,
                    });
                } else {
                    refuse(&path_str, FailureReason::SpecialFile);
                }
            }
        }
    }
    Ok((valid, refused))
}

fn target_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
}

fn metadata_for_target(
    target: &VaultTarget,
    kind: TargetKind,
    availability: TargetAvailability,
    reason: Option<String>,
    size: u64,
) -> TargetMetadataDto {
    let path = std::path::Path::new(&target.path);
    TargetMetadataDto {
        path: target.path.clone(),
        kind,
        availability,
        reason,
        name: target_name(path),
        size,
    }
}

fn actual_target_kind(metadata: &std::fs::Metadata) -> Option<TargetKind> {
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        Some(TargetKind::Link)
    } else if file_type.is_file() {
        Some(TargetKind::File)
    } else if file_type.is_dir() {
        Some(TargetKind::Directory)
    } else {
        None
    }
}

fn protection_message(path: &std::path::Path, reason: FailureReason) -> String {
    match reason {
        FailureReason::ProtectedSystem => ShredError::SystemFile(path.to_path_buf()).to_string(),
        FailureReason::ProtectedMountRoot => "Drive roots cannot be deleted".to_string(),
        FailureReason::ProtectedHome => "The home folder cannot be deleted".to_string(),
        FailureReason::AppFolder => "KnockKnock and its data cannot be deleted".to_string(),
        _ => "Cannot inspect target".to_string(),
    }
}

fn validate_target(
    target: &VaultTarget,
    protection: &Result<Protection, String>,
) -> TargetMetadataDto {
    let path = std::path::Path::new(&target.path);
    if target.path.trim().is_empty() {
        return metadata_for_target(
            target,
            target.kind,
            TargetAvailability::Blocked,
            Some("Target path is empty".to_string()),
            0,
        );
    }

    if !path.is_absolute() {
        return metadata_for_target(
            target,
            target.kind,
            TargetAvailability::Blocked,
            Some("Relative paths are not safe execution roots".to_string()),
            0,
        );
    }

    if is_network_drive(path) {
        return metadata_for_target(
            target,
            target.kind,
            TargetAvailability::Blocked,
            Some("Network roots are not safe execution roots".to_string()),
            0,
        );
    }

    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return match target.kind {
                TargetKind::UnknownLegacy => metadata_for_target(
                    target,
                    TargetKind::UnknownLegacy,
                    TargetAvailability::Blocked,
                    Some("Legacy target is missing".to_string()),
                    0,
                ),
                known_kind => {
                    metadata_for_target(target, known_kind, TargetAvailability::Missing, None, 0)
                }
            };
        }
        Err(error) => {
            return metadata_for_target(
                target,
                target.kind,
                TargetAvailability::Blocked,
                Some(format!("Cannot inspect target: {error}")),
                0,
            );
        }
    };

    let size = metadata.len();
    let Some(actual_kind) = actual_target_kind(&metadata) else {
        return metadata_for_target(
            target,
            target.kind,
            TargetAvailability::Blocked,
            Some("Target is not a regular file, directory, or link".to_string()),
            size,
        );
    };

    let refused = validate_path(path, false)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            let protection = protection.as_ref().map_err(Clone::clone)?;
            check_target(path, &protection.locations, protection.protect_system_files)
                .map_err(|reason| protection_message(path, reason))
        });
    if let Err(message) = refused {
        return metadata_for_target(
            target,
            if target.kind == TargetKind::UnknownLegacy {
                actual_kind
            } else {
                target.kind
            },
            TargetAvailability::Blocked,
            Some(message),
            size,
        );
    }

    if actual_kind == TargetKind::Link {
        return metadata_for_target(
            target,
            if target.kind == TargetKind::UnknownLegacy {
                actual_kind
            } else {
                target.kind
            },
            TargetAvailability::Blocked,
            Some("Symbolic links are not safe execution roots".to_string()),
            size,
        );
    }

    match target.kind {
        TargetKind::UnknownLegacy => {
            metadata_for_target(target, actual_kind, TargetAvailability::Ready, None, size)
        }
        expected_kind if expected_kind == actual_kind => {
            metadata_for_target(target, expected_kind, TargetAvailability::Ready, None, size)
        }
        expected_kind => metadata_for_target(
            target,
            expected_kind,
            TargetAvailability::Blocked,
            Some(format!(
                "Target kind mismatch: expected {:?}, found {:?}",
                expected_kind, actual_kind
            )),
            size,
        ),
    }
}

#[tauri::command]
pub fn validate_targets(targets: Vec<VaultTarget>) -> Result<Vec<TargetMetadataDto>, String> {
    // A failed detection blocks every target that is there.
    let protection = protection();
    Ok(targets
        .iter()
        .map(|target| validate_target(target, &protection))
        .collect())
}

/// Open a multi-select file dialog that returns raw `.lnk` paths without
/// resolving shortcut targets.
///
/// The bug being fixed: `@tauri-apps/plugin-dialog` invokes the standard
/// `IFileOpenDialog` without `FOS_NODEREFERENCELINKS`, so when a user picks a
/// `.lnk` file, the OS resolves it to the target `.exe` and the backend
/// shreds the wrong file. This command calls `IFileOpenDialog` directly with
/// the flag set, so the returned paths are the link files themselves.
///
/// Drag-drop already passes raw paths (no resolution), so this command is
/// only used by the explicit "Add Files" button on Windows.
#[cfg(windows)]
#[tauri::command]
pub fn open_files_windows() -> Result<Vec<String>, String> {
    run_windows_picker(knockknock_engine::shredder::root_execution::windows::file_picker_options())
}

#[cfg(not(windows))]
#[tauri::command]
pub fn open_files_windows() -> Result<Vec<String>, String> {
    Err("This command is only available on Windows".to_string())
}

#[cfg(windows)]
#[tauri::command]
pub fn open_folders_windows() -> Result<Vec<String>, String> {
    run_windows_picker(
        knockknock_engine::shredder::root_execution::windows::folder_picker_options(),
    )
}

#[cfg(not(windows))]
#[tauri::command]
pub fn open_folders_windows() -> Result<Vec<String>, String> {
    Err("This command is only available on Windows".to_string())
}

#[cfg(windows)]
fn run_windows_picker(options: u32) -> Result<Vec<String>, String> {
    let thread = std::thread::Builder::new()
        .name("knockknock-file-picker".to_string())
        .spawn(move || run_windows_picker_sta(options))
        .map_err(|error| format!("Failed to start file picker STA thread: {error}"))?;
    thread
        .join()
        .map_err(|_| "File picker STA thread panicked".to_string())?
}

/// Keep what is picked out of the Windows recent-files list.
#[cfg(windows)]
fn unrecorded(options: u32) -> u32 {
    options | windows::Win32::UI::Shell::FOS_DONTADDTORECENT.0
}

#[cfg(windows)]
fn run_windows_picker_sta(options: u32) -> Result<Vec<String>, String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FILEOPENDIALOGOPTIONS, SIGDN,
    };

    // SAFETY: this function runs only on the dedicated picker thread, which has
    // no other COM apartment. The matching CoUninitialize is below.
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if initialized.0 < 0 {
        return Err(format!(
            "Failed to initialize picker STA: 0x{:08X}",
            initialized.0 as u32
        ));
    }

    let result = unsafe {
        (|| -> Result<Vec<String>, String> {
            // CoCreateInstance returns a COM pointer; bind it to the
            // IFileOpenDialog interface so we can use the high-level methods.
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("Failed to create file dialog: {}", e))?;

            dialog
                .SetOptions(FILEOPENDIALOGOPTIONS(unrecorded(options)))
                .map_err(|e| format!("Failed to set dialog options: {}", e))?;

            // `None` here means no parent HWND â€” fine for a modeless top-level
            // dialog. Tauri commands run on their own thread and we do not have
            // access to the window handle here.
            dialog
                .Show(None)
                .map_err(|e| format!("Failed to show dialog: {}", e))?;

            let results = dialog
                .GetResults()
                .map_err(|e| format!("Failed to get dialog results: {}", e))?;
            let count = results
                .GetCount()
                .map_err(|e| format!("Failed to get result count: {}", e))?;
            let mut paths = Vec::with_capacity(count as usize);

            for i in 0..count {
                let item = results
                    .GetItemAt(i)
                    .map_err(|e| format!("Failed to get item at index {}: {}", i, e))?;
                // SIGDN_FILESYSPATH (= 0x80058000) returns the filesystem path
                // verbatim. The spec example showed `GetDisplayName(0)` which is
                // SIGDN_NORMALDISPLAY â€” that returns a human-friendly display
                // name like "Notepad.lnk", NOT a filesystem path. We need the
                // path so the shredder receives the raw `.lnk` file, not its
                // display label. SIGDN_FILESYSPATH is the correct constant.
                let display_name = item
                    .GetDisplayName(SIGDN(0x80058000u32 as i32))
                    .map_err(|e| format!("Failed to get display name for item {}: {}", i, e))?;
                // PWSTR -> String. `to_string()` is unsafe (reads the raw wide
                // pointer); in windows-rs 0.59 it returns `Result<String,
                // windows_core::Error>`. We are already inside an unsafe block
                // for COM, so this is the right scope.
                let path_str = display_name
                    .to_string()
                    .map_err(|e| format!("Failed to convert display name for item {}: {}", i, e))?;
                paths.push(path_str);
            }

            Ok(paths)
        })()
    };

    // SAFETY: the preceding CoInitializeEx succeeded on this same thread.
    unsafe { CoUninitialize() };
    result
}

/// Detect drive info for a single path.
#[tauri::command]
pub fn get_drive_info(path: String) -> Result<DriveInfo, String> {
    drive::detect_drive_info(std::path::Path::new(&path))
}

/// Detect drive info for every unique drive represented by the given paths.
///
/// Returns one `DriveInfo` per distinct drive key (e.g. `"C:"`, `"D:"`),
/// preserving first-seen order.
#[tauri::command]
pub fn get_all_drive_info(paths: Vec<String>) -> Result<Vec<DriveInfo>, String> {
    let mut drives: Vec<DriveInfo> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for path_str in paths {
        let path = std::path::Path::new(&path_str);
        let info = drive::detect_drive_info(path)?;
        if seen.insert(info.drive_letter.clone()) {
            drives.push(info);
        }
    }

    Ok(drives)
}

#[cfg(test)]
mod tests {
    use super::{
        protection_from, validate_paths, validate_paths_with, validate_target, validate_targets,
    };
    use knockknock_engine::shredder::errors::ShredError;
    use knockknock_engine::shredder::policy::{ProtectedLocations, Protection};
    use knockknock_engine::shredder::root_execution::types::{
        TargetAvailability, TargetKind, VaultTarget,
    };
    use knockknock_engine::shredder::types::{FailureReason, RefusedPath};
    use std::path::{Path, PathBuf};

    #[cfg(windows)]
    #[test]
    fn pickers_do_not_add_to_recent_files() {
        use knockknock_engine::shredder::root_execution::windows::{
            file_picker_options, folder_picker_options,
        };
        for options in [file_picker_options(), folder_picker_options()] {
            let set = super::unrecorded(options);
            assert_eq!(set, options | 0x0200_0000);
        }
    }

    /// Restores the test executable's `settings.json` when dropped, so a
    /// failing assertion cannot leave a stored setting behind.
    struct SettingsFile {
        path: PathBuf,
        previous: Option<Vec<u8>>,
    }

    impl SettingsFile {
        fn replace(path: &Path, content: Option<&[u8]>) -> Self {
            let previous = std::fs::read(path).ok();
            match content {
                Some(bytes) => std::fs::write(path, bytes).expect("write test settings"),
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
            Self {
                path: path.to_path_buf(),
                previous,
            }
        }
    }

    impl Drop for SettingsFile {
        fn drop(&mut self) {
            match &self.previous {
                Some(bytes) => {
                    let _ = std::fs::write(&self.path, bytes);
                }
                None => {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
        }
    }

    fn settings_file() -> PathBuf {
        knockknock_engine::paths::portable_data_dir()
            .expect("portable data directory")
            .join("settings.json")
    }

    #[test]
    fn protection_reads_the_stored_setting() {
        let path = settings_file();
        assert!(
            std::env::var_os("APPIMAGE").is_none(),
            "unset APPIMAGE before running this test"
        );

        {
            let _guard = SettingsFile::replace(&path, Some(br#"{"protect_system_files":false}"#));
            assert!(
                !super::protection()
                    .expect("protection")
                    .protect_system_files
            );
        }
        {
            let _guard = SettingsFile::replace(&path, Some(&[0xff, 0xfe]));
            assert!(
                super::protection()
                    .expect("protection")
                    .protect_system_files,
                "an unreadable settings file keeps protection on"
            );
        }
    }

    #[test]
    fn a_run_is_protected_as_strictly_as_stored_or_reviewed() {
        let path = settings_file();
        let json = |protect: bool| format!(r#"{{"protect_system_files":{protect}}}"#);
        for stored in [false, true] {
            let _guard = SettingsFile::replace(&path, Some(json(stored).as_bytes()));
            super::record_run_protection();
            // A later change belongs to the next confirmation.
            std::fs::write(&path, json(!stored)).expect("change settings");
            for reviewed in [false, true] {
                assert_eq!(
                    super::run_protection(reviewed)
                        .expect("protection")
                        .protect_system_files,
                    stored || reviewed,
                    "stored={stored} reviewed={reviewed}"
                );
            }
        }
    }

    #[test]
    fn validate_paths_returns_refused_targets_with_reason_codes() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory");
        let missing = temp.path().join("missing.txt");
        let program = std::env::current_exe().expect("current executable");

        let (valid, refused) = validate_paths(vec![
            "relative.txt".to_string(),
            missing.to_string_lossy().into_owned(),
            program.to_string_lossy().into_owned(),
        ])
        .expect("validate paths command");

        assert!(valid.is_empty(), "{valid:?}");
        assert_eq!(
            refused,
            vec![
                RefusedPath {
                    path: "relative.txt".to_string(),
                    reason: FailureReason::InvalidPath,
                },
                RefusedPath {
                    path: missing.to_string_lossy().into_owned(),
                    reason: FailureReason::NotFound,
                },
                RefusedPath {
                    path: program.to_string_lossy().into_owned(),
                    reason: FailureReason::AppFolder,
                },
            ]
        );
    }

    #[test]
    fn a_failed_detection_refuses_protection() {
        let error = protection_from(|| {
            Err(ShredError::Refused {
                reason: FailureReason::Io,
                detail: "injected detection failure".to_string(),
            })
        })
        .expect_err("a failed detection must refuse protection");

        assert!(error.contains("injected detection failure"), "{error}");
    }

    #[test]
    fn validate_paths_refuses_a_failed_detection() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory");
        let file = temp.path().join("file.txt");
        std::fs::write(&file, b"data").expect("write fixture");

        let error = validate_paths_with(
            vec![file.to_string_lossy().into_owned()],
            Err("protected locations could not be determined".to_string()),
        )
        .expect_err("a failed detection must block validation");

        assert_eq!(error, "protected locations could not be determined");
    }

    #[test]
    fn a_failed_detection_blocks_targets_that_exist() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory");
        let file = temp.path().join("file.txt");
        std::fs::write(&file, b"data").expect("write fixture");
        let target = VaultTarget {
            path: file.to_string_lossy().into_owned(),
            kind: TargetKind::File,
        };
        let protection: Result<Protection, String> =
            Err("protected locations could not be determined".to_string());

        let metadata = validate_target(&target, &protection);

        assert_eq!(metadata.availability, TargetAvailability::Blocked);
        assert_eq!(
            metadata.reason.as_deref(),
            Some("protected locations could not be determined")
        );
    }

    #[test]
    fn validate_paths_leaves_out_paths_the_protection_check_refuses() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory");
        let protected_dir = temp.path().join("protected");
        std::fs::create_dir(&protected_dir).expect("create protected directory");
        let refused = protected_dir.join("file.txt");
        std::fs::write(&refused, b"protected").expect("write protected fixture");
        let allowed = temp.path().join("allowed.txt");
        std::fs::write(&allowed, b"allowed").expect("write allowed fixture");
        let mut locations = ProtectedLocations::default();
        locations.system = vec![protected_dir];
        let protection = Protection {
            locations,
            protect_system_files: true,
        };

        let (valid, refusals) = validate_paths_with(
            vec![
                refused.to_string_lossy().into_owned(),
                allowed.to_string_lossy().into_owned(),
            ],
            Ok(protection),
        )
        .expect("validate paths");

        assert_eq!(
            refusals,
            vec![RefusedPath {
                path: refused.to_string_lossy().into_owned(),
                reason: FailureReason::ProtectedSystem,
            }]
        );
        let paths: Vec<&str> = valid.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(paths, vec![allowed.to_string_lossy().as_ref()]);
    }

    #[test]
    fn validate_targets_command_returns_one_record_per_target() {
        let targets = vec![
            VaultTarget {
                path: "relative-file".to_string(),
                kind: TargetKind::File,
            },
            VaultTarget {
                path: "relative-directory".to_string(),
                kind: TargetKind::Directory,
            },
            VaultTarget {
                path: "relative-link".to_string(),
                kind: TargetKind::Link,
            },
        ];

        let metadata = validate_targets(targets.clone()).expect("validate target command");

        assert_eq!(metadata.len(), targets.len());
        assert_eq!(
            metadata
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            targets
                .iter()
                .map(|target| target.path.as_str())
                .collect::<Vec<_>>()
        );
        assert!(metadata
            .iter()
            .all(|entry| entry.availability == TargetAvailability::Blocked));
    }

    #[test]
    fn validate_paths_preserves_directory_roots_without_flattening() {
        // Not the system temp folder: on macOS that is a protected location.
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory");
        let dir = temp.path().join("folder");
        std::fs::create_dir(&dir).expect("create directory");
        std::fs::write(dir.join("nested.txt"), b"nested").expect("write nested fixture");
        std::fs::write(dir.join("deep.txt"), b"deep").expect("write deep fixture");
        let file = temp.path().join("file.txt");
        std::fs::write(&file, b"data").expect("write file fixture");

        let (valid, errors) = validate_paths(vec![
            dir.to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
        ])
        .expect("validate paths command");

        assert!(
            errors.is_empty(),
            "unexpected validation errors: {errors:?}"
        );
        assert_eq!(
            valid.len(),
            2,
            "a selected directory must yield one root record, not its files"
        );

        let dir_meta = valid
            .iter()
            .find(|entry| entry.path == dir.to_string_lossy().as_ref())
            .expect("directory root record");
        assert_eq!(dir_meta.kind, TargetKind::Directory);
        assert_eq!(dir_meta.name, "folder");
        assert!(!dir_meta.is_shortcut);
        assert!(dir_meta.shortcut_target.is_none());

        let file_meta = valid
            .iter()
            .find(|entry| entry.path == file.to_string_lossy().as_ref())
            .expect("file record");
        assert_eq!(file_meta.kind, TargetKind::File);
        assert_eq!(file_meta.size, 4);
    }
}
