// src-tauri/src/shredder/mod.rs

pub mod cancel;
pub mod direct_read;
pub mod engine;
pub mod errors;
pub mod journal;
pub mod logging;
pub mod platform;
pub mod policy;
pub mod progress;
pub mod recovery;
pub mod review;
pub mod root_execution;
pub mod storage;
#[cfg(windows)]
pub mod streams;
pub mod traits;
pub mod types;
pub mod validation;
pub mod verification;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::Arc;

use crate::shredder::cancel::CancellationToken;
use crate::shredder::engine::OverwriteState;
use crate::shredder::journal::JournalStore;
use crate::shredder::root_execution::types::{BatchRootResult, ExecuteRootsRequest};
use crate::shredder::root_execution::{execute_roots as run_roots, SecureTreeIo};
use crate::shredder::storage::{OpenedForWrite, OverwriteExpectation};
use crate::shredder::types::{DeletionPolicy, RecoverableReason, WriteCheckOutcome};
#[cfg(windows)]
use std::os::windows::io::AsHandle;

pub use errors::ShredError;
pub use traits::ProgressReporter;
pub use types::ShredResult;

/// v2 policy-driven open-file shredder (M2/M3/M4/M6).
///
/// Owns the per-file destructive write lifecycle on top of the v2 engine:
/// identity/kind checks, the execution-time hard-link recheck against the
/// ALREADY-OPEN handle (never reopen by path — M6), the overwrite passes,
/// the final-state write check, the named streams and whether the storage kept
/// the content in place. No truncate (`set_len(0)`) exists in
/// this lifecycle (M4). Rename/unlink stay with the secure tree adapter.
///
/// Result contract (M2): `Err` means no byte was written (NotStarted —
/// target intact, the caller must NOT journal/rename); `Ok(Partial)` means
/// best-effort cleanup must run; `Ok(Completed)` proceeds regardless of the
/// write-check status (a failed check is surfaced via `write_check_status`
/// and an issue).
pub(crate) struct PolicyFileShredder {
    policy: DeletionPolicy,
    progress: Arc<dyn ProgressReporter>,
}

impl PolicyFileShredder {
    pub(crate) fn new(policy: DeletionPolicy, progress: Arc<dyn ProgressReporter>) -> Self {
        Self { policy, progress }
    }

    /// Emit the legacy-shaped completion event the progress reporter expects.
    /// `total_passes` is always `policy.total_passes()` (>= 1, never 0 —
    /// D8); `passes_completed` is the engine's count (0 for zero-length and
    /// NotStarted outcomes). Issues are NOT mirrored into the event: the
    /// legacy event shape has no issue field and errors flow through the
    /// structured result DTO.
    fn report_completion(
        &self,
        path: &std::path::Path,
        passes_completed: u32,
        bytes_shredded: u64,
    ) {
        self.progress.on_file_complete(
            path,
            &ShredResult {
                passes_completed,
                bytes_written: bytes_shredded,
            },
            self.policy.total_passes(),
        );
    }
}

/// Validate an execution-time hard-link count queried from an already-open
/// file handle. Query failures propagate so destructive writes fail closed.
pub(crate) fn validate_open_handle_link_count(
    path: &Path,
    link_count: Result<u64, ShredError>,
) -> Result<(), ShredError> {
    let count = link_count?;
    if count > 1 {
        return Err(ShredError::HardLinkBlocked {
            path: path.to_path_buf(),
            count,
        });
    }

    Ok(())
}

impl crate::shredder::root_execution::OpenFileShredder for PolicyFileShredder {
    fn shred_open_file(
        &self,
        opened: OpenedForWrite,
        identity: crate::shredder::root_execution::NodeIdentity,
        request: &crate::shredder::root_execution::FileShredRequest,
    ) -> Result<crate::shredder::root_execution::FileShredResult, ShredError> {
        use crate::shredder::root_execution::{FileShredResult, NodeKind};

        let (mut file, before) = opened.into_parts();

        // 1. Identity/kind checks: only already-open regular files.
        if identity.kind() != NodeKind::RegularFile {
            return Err(ShredError::ValidationFailed(
                "open-file shredder requires a regular-file identity".to_string(),
            ));
        }
        let metadata = file.metadata().map_err(|error| {
            ShredError::from_io_error(request.diagnostic_path().to_path_buf(), error)
        })?;
        if !metadata.file_type().is_file() {
            return Err(ShredError::ValidationFailed(
                "open-file shredder rejected a non-regular file handle".to_string(),
            ));
        }

        // 2. Execution-time hard-link recheck against the already-open handle
        // (M6). Preflight already blocks link counts > 1; this recheck covers
        // a link created between preflight and the overwrite without ever
        // reopening by path. A query error hard-blocks because it cannot prove
        // the already-open handle is not hard linked.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            validate_open_handle_link_count(
                request.diagnostic_path(),
                file.metadata()
                    .map(|metadata| metadata.nlink())
                    .map_err(|error| {
                        ShredError::from_io_error(request.diagnostic_path().to_path_buf(), error)
                    }),
            )?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            validate_open_handle_link_count(
                request.diagnostic_path(),
                windows_link_count(file.as_raw_handle()),
            )?;
        }

        // 3. Overwrite lifecycle: named streams → passes → sync → final write
        // check → the storage's answer.
        // Zero-length files get the vacuous Completed/NotRun outcome and
        // proceed straight to journal → rename → unlink (M4 lifecycle).
        let path = request.diagnostic_path();
        // Recorded when the file was opened for writing, and compared again
        // after the sync.
        let file_size = before.len();
        self.progress.on_file_start(path, file_size);
        #[cfg(windows)]
        let streams = streams::overwrite_named_streams(file.as_handle(), self.policy);
        #[cfg(windows)]
        let (stream_bytes, stream_check) = match &streams {
            Ok(streams) => (streams.bytes(), streams.write_check()),
            Err(failure) => (failure.bytes, failure.write_check),
        };
        #[cfg(not(windows))]
        let (stream_bytes, stream_check) = (0, WriteCheckOutcome::NotRun);
        let outcome = match engine::overwrite_file(
            &mut file,
            file_size,
            self.policy,
            self.progress.as_ref(),
            path,
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                // `Err` == NotStarted: no byte was written, the target is
                // intact, and the caller must NOT journal/rename (M2 rule 1).
                let result = FileShredResult {
                    overwrite_state: OverwriteState::NotStarted,
                    write_check_status: WriteCheckOutcome::NotRun,
                    bytes_shredded: stream_bytes,
                    issues: vec![error],
                    recoverable: Some(RecoverableReason::OverwriteIncomplete),
                };
                self.report_completion(path, 0, stream_bytes);
                return Ok(result);
            }
        };
        // Asked only when every pass was written and synced. The write check
        // reads after that sync and writes nothing.
        let main = if outcome.state == OverwriteState::Completed {
            before.after_sync(&file)
        } else {
            OverwriteExpectation::NotInPlace(RecoverableReason::OverwriteIncomplete)
        };
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut issues = outcome.issues;
        #[cfg(windows)]
        let reason = match streams {
            Ok(streams) => streams.confirm(file.as_handle(), main).reason(),
            Err(failure) => {
                issues.push(failure.error);
                main.reason()
                    .or(Some(RecoverableReason::StreamOverwriteFailed))
            }
        };
        #[cfg(not(windows))]
        let reason = main.reason();
        // Compared again: the file can have grown while the storage was asked.
        let recoverable = reason.or_else(|| {
            let unchanged = file.metadata().is_ok_and(|now| now.len() == file_size);
            (!unchanged).then_some(RecoverableReason::OverwriteIncomplete)
        });
        let result = FileShredResult {
            overwrite_state: outcome.state,
            write_check_status: outcome.write_check.max(stream_check),
            bytes_shredded: outcome.bytes_written + stream_bytes,
            issues,
            recoverable,
        };
        self.report_completion(path, outcome.passes_completed, result.bytes_shredded);
        Ok(result)
    }
}

/// Query the hard-link count of an already-open Windows handle for the M6
/// execution-time recheck. Never opens by path.
#[cfg(windows)]
fn windows_link_count(handle: std::os::windows::io::RawHandle) -> Result<u64, ShredError> {
    use std::mem::MaybeUninit;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: `information` is writable storage for the documented structure
    // and the handle is owned by the caller for the duration of the call.
    if unsafe { GetFileInformationByHandle(handle as _, information.as_mut_ptr()) } == 0 {
        return Err(ShredError::from_io_error(
            std::path::PathBuf::from("<open-handle>"),
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: GetFileInformationByHandle returned success and initialized the
    // complete structure.
    let information = unsafe { information.assume_init() };
    Ok(information.nNumberOfLinks as u64)
}

/// Build the platform's secure tree adapter. Only Windows and Unix adapters
/// exist; KnockKnock is a desktop-only application.
pub(crate) fn platform_adapter() -> Arc<dyn SecureTreeIo> {
    #[cfg(windows)]
    {
        Arc::new(crate::shredder::root_execution::windows::WindowsSecureTreeIo::new())
    }
    #[cfg(unix)]
    {
        Arc::new(crate::shredder::root_execution::unix::UnixSecureTreeIo::new())
    }
    #[cfg(not(any(windows, unix)))]
    {
        compile_error!("KnockKnock supports Windows, macOS, and Linux only");
    }
}

/// Core execution entry point without a progress UI: builds the platform
/// adapter, the policy-driven open-file shredder, and runs `execute_roots`
/// against the given policy, journal, and progress reporter.
pub fn execute_roots_core(
    request: ExecuteRootsRequest,
    policy: DeletionPolicy,
    protection: &policy::Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
) -> BatchRootResult {
    execute_roots_with_io(
        request,
        policy,
        protection,
        platform_adapter().as_ref(),
        progress,
        cancel,
        journal,
    )
}

/// `execute_roots_core` with the file system access chosen by the caller.
pub(crate) fn execute_roots_with_io(
    request: ExecuteRootsRequest,
    policy: DeletionPolicy,
    protection: &policy::Protection,
    io: &dyn SecureTreeIo,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
) -> BatchRootResult {
    let file_shredder = PolicyFileShredder::new(policy, Arc::clone(&progress));
    // M7 classifier: plain media detection per path. Per-volume memoization
    // lives in plan.rs (mount_id cache); the closure itself is the raw detect
    // so the cache key stays authoritative.
    let platform_io = crate::shredder::platform::create_platform_io();
    let classify = move |path: &std::path::Path| platform_io.detect_media_type(path);
    run_roots(
        request,
        policy,
        protection,
        io,
        &file_shredder,
        journal,
        progress.as_ref(),
        cancel,
        &classify,
    )
}

/// The cleanup record for a finished run. Only roots that removed something
/// enter it, and only their volumes can be offered for a trim.
pub fn cleanup_run(result: &BatchRootResult) -> crate::cleanup::RunRecord {
    let mut record = crate::cleanup::RunRecord::new(crate::cleanup::RunId(result.run_id.clone()));
    for root in &result.roots {
        let removed_something = root.root_removed
            || root.files_overwritten > 0
            || root.files_may_be_recoverable > 0
            || root.directories_removed > 0
            || root.links_removed > 0;
        if removed_something {
            record.add_removed(
                std::path::Path::new(&root.requested_path),
                root.files_may_be_recoverable > 0,
                root.on_ssd,
            );
        }
    }
    record
}

#[cfg(all(test, feature = "disposable-tests"))]
mod execute_roots_tests;
#[cfg(all(test, feature = "disposable-tests"))]
mod protection_tests;
