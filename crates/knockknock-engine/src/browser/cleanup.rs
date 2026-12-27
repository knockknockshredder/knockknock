// crates/knockknock-engine/src/browser/cleanup.rs

use crate::browser;
use crate::browser::closed_io::ClosedIo;
use crate::browser::process::{close_browser, closed_check, CloseResult};
use crate::browser::types::*;
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::policy::Protection;
use crate::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, ExecuteRootsRequest, FileFailureDto, RootResultDto,
    RootStatus, TargetKind,
};
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::DeletionPolicy;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long a browser may take to quit before it is ended. On hosted CI
/// runners, freshly started browsers that honoured the request were gone within
/// 5.1 s, and this is about twice that. A browser may ignore it, as Firefox on
/// Windows once did, and is then ended.
pub const QUIT_WAIT: Duration = Duration::from_secs(10);

fn still_running(browser_name: &str) -> String {
    format!("Browser {browser_name} is currently running. Close it before deleting browser data.")
}

/// What a close that did not succeed means for the cleanup; `None` lets it go on.
fn close_refusal(
    closing: CloseResult,
    request: &BrowserShredRequest,
    profile_path: &Path,
) -> Result<Option<BatchRootResult>, String> {
    match closing {
        CloseResult::Cancelled => Ok(Some(stopped_browser_profile_result(request))),
        CloseResult::NotRunning | CloseResult::Closed | CloseResult::Forced => Ok(None),
        CloseResult::StillRunning => Err(still_running(&request.browser_name)),
        CloseResult::Unknown => {
            // A held lock names the reason better than "unknown".
            Err(
                match browser::paths::browser_running_state(&request.browser_id, profile_path) {
                    BrowserRunningStatus::Running => still_running(&request.browser_name),
                    _ => format!(
                        "Could not confirm that {} is closed. Browser data deletion is unavailable.",
                        request.browser_name
                    ),
                },
            )
        }
    }
}

/// Only a profile in the named browser's own data folders is cleaned: the close
/// and lock checks say nothing about any other folder.
fn is_below(profile: &Path, bases: &[PathBuf]) -> bool {
    !profile
        .components()
        .any(|part| part == Component::ParentDir)
        && bases.iter().any(|base| profile.starts_with(base))
}

/// Cleanup core without the Tauri `AppHandle` (testable without a Tauri runtime).
///
/// Pipeline (Task 3.3):
/// 1. profile exists AND is a real directory, not a filesystem link;
/// 2. close the selected browser and confirm it — fail-closed, no override;
/// 3. collect candidates (Result-propagating, no-follow — M9);
/// 4. feed candidates into the root executor as File roots with the request's
///    `DeletionPolicy`, confirming before each that the browser is still closed;
/// 5. return the structured `BatchRootResult`.
pub fn shred_browser_core(
    request: BrowserShredRequest,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
) -> Result<BatchRootResult, String> {
    let profiles = [PathBuf::from(&request.profile_path)];
    let closed = closed_check(&request.browser_id, &profiles);
    let bases = browser::paths::browser_by_id(&request.browser_id)
        .map(browser::paths::get_browser_base_paths);
    shred_while_closed(
        request,
        bases.as_deref(),
        protection,
        progress,
        cancel,
        journal,
        &closed,
    )
}

fn shred_while_closed(
    request: BrowserShredRequest,
    // `None` for an unknown browser, which is never confirmed closed.
    bases: Option<&[PathBuf]>,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
    closed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<BatchRootResult, String> {
    if let Some(refusal) = check_profile(&request, bases)? {
        return Ok(refusal);
    }
    let profile_path = PathBuf::from(&request.profile_path);

    // Safety gate: close the selected browser. There is no override — if it
    // cannot be confirmed closed, its data is not touched.
    let closing = close_browser(
        &request.browser_id,
        std::slice::from_ref(&profile_path),
        QUIT_WAIT,
        cancel,
    );
    if let Some(result) = close_refusal(closing, &request, &profile_path)? {
        return Ok(result);
    }

    delete_while_closed(request, protection, progress, cancel, journal, closed)
}

/// `shred_browser_core` for a caller that does the closing itself, or must not
/// close anything: no process is asked or ended. `closed` is asked before each
/// file is written, and once it says no nothing more is touched. `bases` are
/// the browser's data folders; a profile outside them is refused.
pub fn shred_closed_browser(
    request: BrowserShredRequest,
    bases: &[PathBuf],
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
    closed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<BatchRootResult, String> {
    if let Some(refusal) = check_profile(&request, Some(bases))? {
        return Ok(refusal);
    }
    delete_while_closed(request, protection, progress, cancel, journal, closed)
}

/// The profile must exist, be a real directory and lie in the browser's data
/// folders; `Some` is the refusal.
fn check_profile(
    request: &BrowserShredRequest,
    bases: Option<&[PathBuf]>,
) -> Result<Option<BatchRootResult>, String> {
    let profile_path = PathBuf::from(&request.profile_path);

    // A profile path that is a filesystem link (Unix symlink / Windows reparse
    // point) would let cleanup escape the selected profile — refuse it (M9).
    let profile_metadata = std::fs::symlink_metadata(&profile_path).map_err(|error| {
        format!(
            "Profile path does not exist or cannot be inspected: {} ({error})",
            request.profile_path
        )
    })?;
    if browser::paths::is_link_metadata(&profile_metadata) {
        return Err("Profile path is a filesystem link; cleanup is blocked".to_string());
    }
    if !profile_metadata.is_dir() {
        return Err(format!(
            "Profile path is not a directory: {}",
            request.profile_path
        ));
    }

    if bases.is_some_and(|bases| !is_below(&profile_path, bases)) {
        let failure = FileFailureDto {
            path: request.profile_path.clone(),
            reason: crate::shredder::types::FailureReason::InvalidPath,
            content_overwritten: false,
            detail: format!("not in a data folder of {}", request.browser_id),
        };
        return Ok(Some(browser_profile_result(
            request,
            RootStatus::Failed,
            vec![failure],
        )));
    }
    Ok(None)
}

fn delete_while_closed(
    request: BrowserShredRequest,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
    closed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<BatchRootResult, String> {
    let profile_path = PathBuf::from(&request.profile_path);

    // Collect files to shred based on selected data types. Collection failures
    // are surfaced, never silently swallowed (M9).
    let mut files_to_shred = match collect(&profile_path, &request.data_types) {
        Ok(files) => files,
        Err(error) => return browser_collection_error_result(&request, error),
    };
    if files_to_shred.is_empty() {
        return Err("No browser data files found to shred".to_string());
    }
    lock_file_last(&mut files_to_shred);

    eprintln!(
        "[shred_browser_data] found {} files to shred",
        files_to_shred.len()
    );

    // Secure root execution with the request's policy. Each candidate is
    // an independent File root (the batch layer owns per-file lifecycles,
    // journaling, and rename/unlink through the trusted adapters).
    let roots = files_to_shred
        .iter()
        .enumerate()
        .map(|(index, path)| ExecuteRootRequest {
            target_id: format!("browser-{index}"),
            path: path.to_string_lossy().into_owned(),
            kind: TargetKind::File,
        })
        .collect();
    let policy = DeletionPolicy {
        method: request.method,
        write_check: request.write_check,
    };
    Ok(execute_roots_while_closed(
        ExecuteRootsRequest { roots },
        policy,
        protection,
        progress,
        cancel,
        journal,
        closed,
    ))
}

/// `execute_roots_core` for targets that hold, or are part of, a browser's data.
/// `closed` is asked before each file is written, and once it says no nothing
/// more is written.
pub fn execute_roots_while_closed(
    request: ExecuteRootsRequest,
    policy: DeletionPolicy,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
    closed: &(dyn Fn() -> bool + Send + Sync),
) -> BatchRootResult {
    let adapter = crate::shredder::platform_adapter();
    crate::shredder::execute_roots_with_io(
        request,
        policy,
        protection,
        &ClosedIo::new(adapter.as_ref(), closed),
        progress,
        cancel,
        journal,
    )
}

/// Firefox's lock state can be unreadable once `.parentlock` is gone, which
/// would stop the run, so it goes after everything else.
fn lock_file_last(files: &mut [PathBuf]) {
    files.sort_by_key(|file| file.file_name() == Some(std::ffi::OsStr::new(".parentlock")));
}

/// The files deleting these data types from a profile takes, for a caller that
/// counts before it deletes.
pub fn profile_files(
    profile_path: &Path,
    data_types: &[BrowserDataType],
) -> Result<Vec<PathBuf>, String> {
    collect(profile_path, data_types).map_err(|error| error.into_shred_error().to_string())
}

fn collect(
    profile_path: &Path,
    data_types: &[BrowserDataType],
) -> Result<Vec<PathBuf>, BrowserCollectionError> {
    let mut files = Vec::new();
    for data_type in data_types {
        collect_browser_data_files(profile_path, data_type, &mut files)?;
    }
    Ok(files)
}

/// Collect files for a specific browser data type into `files`.
///
/// Returns a fixed-path inspection failure separately so the command can
/// preserve its structured context over IPC. Other collection failures remain
/// command errors. Collection skips filesystem-link/reparse entries it directly
/// inspects and rejects linked profile roots. Before mutation, collected
/// candidates go through the secure handle-relative root executor, which
/// enforces component-level no-follow confinement.
fn collect_browser_data_files(
    profile_path: &std::path::Path,
    data_type: &BrowserDataType,
    files: &mut Vec<PathBuf>,
) -> Result<(), BrowserCollectionError> {
    match data_type {
        BrowserDataType::Cache => {
            let cache_dirs = ["Cache", "cache2", "Code Cache", "GPUCache", "OfflineCache"];
            for dir in &cache_dirs {
                let cache_path = profile_path.join(dir);
                if is_dir_nofollow(&cache_path).map_err(BrowserCollectionError::fixed_path)? {
                    collect_files_recursive_nofollow(&cache_path, files)
                        .map_err(BrowserCollectionError::other)?;
                }
            }
        }
        BrowserDataType::Cookies => {
            let cookie_files = [
                "Cookies",
                "cookies.sqlite",
                "cookies.txt",
                "Network/Cookies",
                "Cookies-journal",
            ];
            for name in &cookie_files {
                let path = profile_path.join(name);
                if is_regular_file_nofollow(&path).map_err(BrowserCollectionError::fixed_path)? {
                    files.push(path);
                }
            }
        }
        BrowserDataType::History => {
            let history_files = [
                "History",
                "History-journal",
                "places.sqlite",
                "places.sqlite-wal",
                "places.sqlite-shm",
                "Favicons",
            ];
            for name in &history_files {
                let path = profile_path.join(name);
                if is_regular_file_nofollow(&path).map_err(BrowserCollectionError::fixed_path)? {
                    files.push(path);
                }
            }
        }
        BrowserDataType::Passwords => {
            let password_files = [
                "Login Data",
                "Login Data-journal",
                "logins.json",
                "signons.sqlite",
                "key4.db",
            ];
            for name in &password_files {
                let path = profile_path.join(name);
                if is_regular_file_nofollow(&path).map_err(BrowserCollectionError::fixed_path)? {
                    files.push(path);
                }
            }
        }
        BrowserDataType::Extensions => {
            let ext_path = profile_path.join("Extensions");
            if is_dir_nofollow(&ext_path).map_err(BrowserCollectionError::fixed_path)? {
                collect_files_recursive_nofollow(&ext_path, files)
                    .map_err(BrowserCollectionError::other)?;
            }
        }
        BrowserDataType::Profile => {
            // Shred entire profile (except Extensions which are re-downloadable)
            collect_files_recursive_excluding_nofollow(profile_path, files, &["Extensions"])
                .map_err(BrowserCollectionError::other)?;
        }
    }

    Ok(())
}

enum BrowserCollectionError {
    FixedPath { path: PathBuf, detail: String },
    Other(crate::shredder::ShredError),
}

impl BrowserCollectionError {
    fn fixed_path(error: crate::shredder::ShredError) -> Self {
        match error {
            crate::shredder::ShredError::BrowserCollectionFailed { path, detail } => {
                Self::FixedPath { path, detail }
            }
            error => Self::Other(error),
        }
    }

    fn other(error: crate::shredder::ShredError) -> Self {
        Self::Other(error)
    }

    fn into_shred_error(self) -> crate::shredder::ShredError {
        match self {
            Self::FixedPath { path, detail } => {
                crate::shredder::ShredError::BrowserCollectionFailed { path, detail }
            }
            Self::Other(error) => error,
        }
    }
}

fn browser_collection_error_result(
    request: &BrowserShredRequest,
    error: BrowserCollectionError,
) -> Result<BatchRootResult, String> {
    match error {
        BrowserCollectionError::FixedPath { path, detail } => {
            Ok(failed_browser_profile_result(request, path, detail))
        }
        error => Err(error.into_shred_error().to_string()),
    }
}

fn failed_browser_profile_result(
    request: &BrowserShredRequest,
    path: PathBuf,
    detail: String,
) -> BatchRootResult {
    let failure = FileFailureDto {
        path: path.to_string_lossy().into_owned(),
        reason: crate::shredder::types::FailureReason::Io,
        content_overwritten: false,
        detail: format!(
            "browser data collection failed at {}: {detail}",
            path.display()
        ),
    };
    browser_profile_result(request, RootStatus::Failed, vec![failure])
}

/// Stop was pressed while the browser was being closed: nothing was collected.
fn stopped_browser_profile_result(request: &BrowserShredRequest) -> BatchRootResult {
    browser_profile_result(request, RootStatus::NotStarted, Vec::new())
}

/// The one-entry result for a profile whose files were never started.
fn browser_profile_result(
    request: &BrowserShredRequest,
    status: RootStatus,
    failures: Vec<FileFailureDto>,
) -> BatchRootResult {
    BatchRootResult {
        // Nothing ran, so there is no run to refer back to.
        run_id: String::new(),
        roots: vec![RootResultDto {
            target_id: "browser-profile".to_string(),
            requested_path: request.profile_path.clone(),
            kind: TargetKind::Directory,
            status,
            root_removed: false,
            files_overwritten: 0,
            files_may_be_recoverable: 0,
            files_failed: 0,
            files_not_started: 0,
            directories_removed: 0,
            links_removed: 0,
            bytes_overwritten: 0,
            write_check: crate::shredder::types::WriteCheckOutcome::NotRun,
            recoverable_reasons: Vec::new(),
            failures,
            on_ssd: false,
        }],
    }
}

/// Non-followed existence check for directory starts: the path exists,
/// is a real directory, and is not a filesystem link.
fn is_dir_nofollow(path: &std::path::Path) -> Result<bool, crate::shredder::ShredError> {
    let Some(metadata) = fixed_metadata_from_result(path, std::fs::symlink_metadata(path))? else {
        return Ok(false);
    };
    if browser::paths::is_link_metadata(&metadata) {
        return Ok(false);
    }
    Ok(metadata.is_dir())
}

/// Non-followed regular-file check for the fixed file-name patterns
/// (Cookies/History/Passwords). A symlink pointing at a real file is NOT a
/// collection candidate (M9).
fn is_regular_file_nofollow(path: &std::path::Path) -> Result<bool, crate::shredder::ShredError> {
    let Some(metadata) = fixed_metadata_from_result(path, std::fs::symlink_metadata(path))? else {
        return Ok(false);
    };
    if browser::paths::is_link_metadata(&metadata) {
        return Ok(false);
    }
    Ok(metadata.file_type().is_file())
}

fn fixed_metadata_from_result(
    path: &std::path::Path,
    metadata_result: Result<std::fs::Metadata, std::io::Error>,
) -> Result<Option<std::fs::Metadata>, crate::shredder::ShredError> {
    match metadata_result {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(collection_error(path, &error)),
    }
}

/// Recursively collect regular files from a directory without following any
/// filesystem link (M9).
///
/// Rules:
/// - `read_dir` failure, `DirEntry` error, or metadata inspection failure →
///   `Err(BrowserCollectionFailed)` — never a silent skip;
/// - Unix symlink / Windows reparse point (junction) → skipped, never
///   recursed into;
/// - normal nested directory → recursed into;
/// - regular file → collected.
///
/// A root that does not exist yields an empty collection (callers gate the
/// root with `is_dir_nofollow`).
fn collect_files_recursive_nofollow(
    dir: &std::path::Path,
    files: &mut Vec<PathBuf>,
) -> Result<(), crate::shredder::ShredError> {
    let root_metadata = match std::fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(collection_error(dir, &error));
        }
    };
    if browser::paths::is_link_metadata(&root_metadata) {
        return Ok(());
    }
    if !root_metadata.is_dir() {
        return Ok(());
    }

    let entries = std::fs::read_dir(dir).map_err(|error| collection_error(dir, &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| collection_error(dir, &error))?;
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            // Entry vanished between enumeration and inspection — a benign
            // race with the browser; treat it as absent.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(collection_error(&path, &error)),
        };
        if browser::paths::is_link_metadata(&metadata) {
            continue;
        }
        if metadata.file_type().is_file() {
            files.push(path);
        } else if metadata.is_dir() {
            collect_files_recursive_nofollow(&path, files)?;
        }
    }

    Ok(())
}

/// Recursively collect files excluding specified directories, with the same
/// no-follow and fail-loud rules as `collect_files_recursive_nofollow`.
fn collect_files_recursive_excluding_nofollow(
    dir: &std::path::Path,
    files: &mut Vec<PathBuf>,
    exclude_dirs: &[&str],
) -> Result<(), crate::shredder::ShredError> {
    let root_metadata = match std::fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(collection_error(dir, &error));
        }
    };
    if browser::paths::is_link_metadata(&root_metadata) {
        return Ok(());
    }
    if !root_metadata.is_dir() {
        return Ok(());
    }

    let entries = std::fs::read_dir(dir).map_err(|error| collection_error(dir, &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| collection_error(dir, &error))?;
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(collection_error(&path, &error)),
        };
        if browser::paths::is_link_metadata(&metadata) {
            continue;
        }
        if metadata.file_type().is_file() {
            files.push(path);
        } else if metadata.is_dir() {
            let dir_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if !exclude_dirs.contains(&dir_name.as_str()) {
                collect_files_recursive_excluding_nofollow(&path, files, exclude_dirs)?;
            }
        }
    }

    Ok(())
}

fn collection_error(path: &std::path::Path, error: &std::io::Error) -> crate::shredder::ShredError {
    crate::shredder::ShredError::BrowserCollectionFailed {
        path: path.to_path_buf(),
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "disposable-tests")]
    use crate::shredder::cancel::CancellationToken;
    #[cfg(feature = "disposable-tests")]
    use crate::shredder::journal::JournalStore;
    #[cfg(feature = "disposable-tests")]
    use crate::shredder::policy::ProtectedLocations;
    #[cfg(feature = "disposable-tests")]
    use crate::shredder::progress::NoopProgressReporter;
    use crate::shredder::types::{DeletionMethod, WriteCheck};
    #[cfg(feature = "disposable-tests")]
    use crate::test_support::tiny_file_status;
    use std::path::Path;

    /// Collects the given data types from `profile_path` into a sorted list.
    fn collected(
        profile_path: &Path,
        data_types: &[BrowserDataType],
    ) -> Result<Vec<PathBuf>, String> {
        let mut files = profile_files(profile_path, data_types)?;
        files.sort();
        Ok(files)
    }

    /// A fake browser profile on disk. `link_dir` (when created) points at
    /// `outside`, which is intentionally NOT part of the profile.
    fn profile_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().expect("temporary directory");
        let profile = tmp.path().join("profile");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&profile).expect("create profile");
        std::fs::create_dir_all(&outside).expect("create outside dir");
        (tmp, profile, outside)
    }

    fn write(path: &Path, content: &[u8]) {
        std::fs::write(path, content).expect("write fixture");
    }

    #[test]
    fn collector_processes_nested_directories_and_skips_extensions() {
        let (tmp, profile, _outside) = profile_fixture();
        write(&profile.join("real.txt"), b"real");
        std::fs::create_dir_all(profile.join("sub/deeper")).expect("create nested dirs");
        write(&profile.join("sub/nested.txt"), b"nested");
        write(&profile.join("sub/deeper/deep.txt"), b"deep");
        std::fs::create_dir(profile.join("Extensions")).expect("create extensions dir");
        write(&profile.join("Extensions/extension.txt"), b"extension");

        let files = collected(&profile, &[BrowserDataType::Profile]).expect("collect");

        let expected = [
            profile.join("real.txt"),
            profile.join("sub/deeper/deep.txt"),
            profile.join("sub/nested.txt"),
        ];
        let mut expected = expected.to_vec();
        expected.sort();
        assert_eq!(files, expected);
        drop(tmp);
    }

    /// No data type is selected, so nothing could be deleted even without the
    /// refusal.
    #[test]
    fn a_profile_outside_the_browsers_data_folders_is_refused() {
        let (_tmp, profile, _outside) = profile_fixture();
        let journal_directory = tempfile::tempdir().expect("temporary journal directory");
        let result = shred_browser_core(
            request(&profile, Vec::new()),
            &Protection {
                locations: crate::shredder::policy::ProtectedLocations::detect()
                    .expect("protected locations"),
                protect_system_files: true,
            },
            Arc::new(crate::shredder::progress::NoopProgressReporter),
            &crate::shredder::cancel::CancellationToken::new(),
            &crate::shredder::journal::JournalStore::at(
                journal_directory.path().join("journal.json"),
            ),
        )
        .expect("a structured refusal");

        assert_eq!(result.roots[0].status, RootStatus::Failed);
        assert_eq!(
            result.roots[0].failures[0].reason,
            crate::shredder::types::FailureReason::InvalidPath
        );
    }

    #[test]
    fn every_detected_profile_is_below_its_base_folder() {
        for browser in browser::paths::BROWSER_PATHS {
            let tmp = tempfile::tempdir().expect("temporary directory");
            let base = tmp.path().join("base");
            for name in ["Default", "Profile 1", "Profiles/abc.default"] {
                std::fs::create_dir_all(base.join(name)).expect("create profile");
            }
            let bases = [base.clone()];
            let found = browser::paths::find_browser_profiles(&base, browser);
            assert!(!found.is_empty(), "{}", browser.id);
            for profile in found {
                assert!(is_below(&profile, &bases), "{}: {profile:?}", browser.id);
            }
            assert!(!is_below(tmp.path(), &bases));
            assert!(!is_below(&base.join("../elsewhere"), &bases));
            assert!(!is_below(&tmp.path().join("base-2"), &bases));
        }
    }

    /// No process is involved: the caller says the browser is not closed, so
    /// nothing may be written.
    #[test]
    fn a_profile_cleaned_without_closing_keeps_its_files_unless_confirmed_closed() {
        let (tmp, profile, _outside) = profile_fixture();
        // macOS reaches its temporary directory through a link.
        let profile = if cfg!(windows) {
            profile
        } else {
            std::fs::canonicalize(&profile).expect("real path")
        };
        write(&profile.join("Cookies"), b"cookies");
        let journal_directory = tempfile::tempdir().expect("temporary journal directory");
        let journal = crate::shredder::journal::JournalStore::at(
            journal_directory.path().join("journal.json"),
        );
        let bases = [profile.parent().expect("profile parent").to_path_buf()];

        let result = shred_closed_browser(
            request(&profile, vec![BrowserDataType::Cookies]),
            &bases,
            &Protection {
                locations: Default::default(),
                protect_system_files: true,
            },
            Arc::new(crate::shredder::progress::NoopProgressReporter),
            &crate::shredder::cancel::CancellationToken::new(),
            &journal,
            &|| false,
        )
        .expect("a structured refusal");

        assert_eq!(result.roots[0].status, RootStatus::Failed);
        assert_eq!(
            result.roots[0].failures[0].reason,
            crate::shredder::types::FailureReason::BrowserNotClosed
        );
        assert_eq!(
            std::fs::read(profile.join("Cookies")).expect("still there"),
            b"cookies"
        );
        drop(tmp);
    }

    #[test]
    fn the_files_of_a_profile_are_those_of_the_chosen_parts() {
        let (_tmp, profile, _outside) = profile_fixture();
        std::fs::create_dir_all(profile.join("Cache")).expect("cache");
        std::fs::create_dir_all(profile.join("Extensions")).expect("extensions");
        for name in [
            "Cache/data",
            "Cookies",
            "History",
            "Extensions/x",
            "Bookmarks",
        ] {
            write(&profile.join(name), b"x");
        }

        let mut files = profile_files(
            &profile,
            &[BrowserDataType::Cache, BrowserDataType::Cookies],
        )
        .expect("collect");
        files.sort();

        assert_eq!(files, [profile.join("Cache/data"), profile.join("Cookies")]);
    }

    #[test]
    fn the_firefox_lock_file_goes_last() {
        let mut files: Vec<PathBuf> = ["p/.parentlock", "p/a", "p/sub/b", "p/z"]
            .map(PathBuf::from)
            .to_vec();
        lock_file_last(&mut files);
        let expected = ["p/a", "p/sub/b", "p/z", "p/.parentlock"].map(PathBuf::from);
        assert_eq!(files, expected);
    }

    #[test]
    fn stop_during_the_close_reports_the_profile_as_not_started() {
        let request = request(Path::new("profile"), Vec::new());
        let result = close_refusal(CloseResult::Cancelled, &request, Path::new("profile"))
            .expect("Stop is not an error")
            .expect("nothing is collected");
        assert_eq!(result.roots[0].status, RootStatus::NotStarted);
        assert!(result.roots[0].failures.is_empty());

        let closed = close_refusal(CloseResult::Closed, &request, Path::new("profile"));
        assert!(closed.expect("no error").is_none());
    }

    #[test]
    fn fixed_candidate_missing_is_absent() {
        let (tmp, profile, _outside) = profile_fixture();
        let missing = profile.join("Cookies");

        assert!(
            !is_regular_file_nofollow(&missing).expect("inspect missing fixed candidate"),
            "a missing fixed candidate must be treated as absent"
        );
        drop(tmp);
    }

    #[test]
    fn fixed_candidates_with_real_type_mismatches_are_absent() {
        let (tmp, profile, _outside) = profile_fixture();
        let directory = profile.join("Cookies");
        let file = profile.join("Cache");
        std::fs::create_dir(&directory).expect("create fixed-name directory");
        write(&file, b"not a directory");

        assert!(
            !is_regular_file_nofollow(&directory).expect("inspect fixed-name directory"),
            "a directory is not a fixed file candidate"
        );
        assert!(
            !is_dir_nofollow(&file).expect("inspect fixed-name file"),
            "a file is not a fixed directory candidate"
        );
        drop(tmp);
    }

    #[test]
    fn fixed_candidate_metadata_error_is_propagated() {
        let (tmp, profile, _outside) = profile_fixture();
        let readable_candidate = profile.join("Cookies");
        let path = profile.join("cookies.sqlite");
        write(&readable_candidate, b"readable cookies");

        let error = fixed_metadata_from_result(
            &path,
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected metadata failure",
            )),
        )
        .expect_err("metadata failure must surface");

        let result = browser_collection_error_result(
            &request(&profile, vec![BrowserDataType::Cookies]),
            BrowserCollectionError::fixed_path(error),
        )
        .expect("fixed-path error must be reported in-band");

        assert_eq!(result.roots.len(), 1);
        let root = &result.roots[0];
        assert_eq!(root.status, RootStatus::Failed);
        assert_eq!(root.requested_path, profile.to_string_lossy());
        assert_eq!(root.failures.len(), 1);
        let collection_error = &root.failures[0];
        assert_eq!(collection_error.path, path.to_string_lossy());
        assert_eq!(
            collection_error.reason,
            crate::shredder::types::FailureReason::Io
        );
        assert!(!collection_error.content_overwritten);
        assert!(collection_error
            .detail
            .contains("injected metadata failure"));
        assert_eq!(
            std::fs::read(&readable_candidate).expect("readable candidate remains"),
            b"readable cookies"
        );
        drop(tmp);
    }

    /// M9: a symlink directory inside the profile must not be traversed, and
    /// its target content must not be collected.
    #[cfg(unix)]
    #[test]
    fn collector_never_escapes_profile_through_link_dirs() {
        let (tmp, profile, outside) = profile_fixture();
        write(&profile.join("real.txt"), b"real");
        write(&outside.join("secret.txt"), b"secret payload");
        std::os::unix::fs::symlink(&outside, profile.join("link_dir")).expect("create symlink");

        let files = collected(&profile, &[BrowserDataType::Profile]).expect("collect");

        assert_eq!(files, vec![profile.join("real.txt")]);
        assert!(
            profile.join("link_dir").symlink_metadata().is_ok(),
            "the link itself must remain"
        );
        assert_eq!(
            std::fs::read(outside.join("secret.txt")).expect("outside readable"),
            b"secret payload",
            "the link target must be untouched"
        );
        drop(tmp);
    }

    /// M9: an unreadable directory inside the profile surfaces as a
    /// `BrowserCollectionFailed` error — never a silent skip.
    #[cfg(unix)]
    #[test]
    fn collector_surfaces_inspection_errors_instead_of_skipping() {
        use std::os::unix::fs::PermissionsExt;

        let (tmp, profile, _outside) = profile_fixture();
        write(&profile.join("readable.txt"), b"readable");
        let locked = profile.join("locked");
        std::fs::create_dir(&locked).expect("create locked dir");
        write(&locked.join("inside.txt"), b"inside");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 0");

        let error = collected(&profile, &[BrowserDataType::Profile]).expect_err("must fail");
        assert!(
            error.contains("browser data collection failed"),
            "unexpected error: {error}"
        );

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
            .expect("restore permissions");
        drop(tmp);
    }

    /// M9: fixed file-name patterns (Cookies/History/Passwords) require a
    /// non-followed regular file — a symlink pointing at a real file is not
    /// a candidate.
    #[cfg(unix)]
    #[test]
    fn collector_requires_non_link_regular_files_for_pattern_names() {
        let (tmp, profile, outside) = profile_fixture();
        write(&profile.join("Cookies"), b"real cookies");
        std::fs::create_dir_all(profile.join("Network")).expect("create network dir");
        write(&profile.join("Network/Cookies"), b"network cookies");
        write(&outside.join("secret.txt"), b"secret payload");
        let linked_candidate = profile.join("cookies.txt");
        std::os::unix::fs::symlink(outside.join("secret.txt"), &linked_candidate)
            .expect("create file symlink");

        assert!(
            !is_regular_file_nofollow(&linked_candidate).expect("inspect fixed-name symlink"),
            "the fixed-name symlink must be skipped"
        );

        let files = collected(&profile, &[BrowserDataType::Cookies]).expect("collect");

        let mut expected = vec![profile.join("Cookies"), profile.join("Network/Cookies")];
        expected.sort();
        assert_eq!(
            files, expected,
            "the cookies.txt symlink must not be collected"
        );
        assert_eq!(
            std::fs::read(outside.join("secret.txt")).expect("outside readable"),
            b"secret payload",
            "the link target must be untouched"
        );
        drop(tmp);
    }

    // --- Command-level destructive tests (Task 3.3) ---------------------
    //
    // Destructive fixtures live under a `.knockknock-browser-*` child of the
    // real home directory and are removed on drop (same pattern as the engine
    // root-execution tests).

    #[cfg(feature = "disposable-tests")]
    struct TempHome(PathBuf);

    #[cfg(feature = "disposable-tests")]
    impl TempHome {
        fn profile(&self) -> PathBuf {
            self.0.join("profile")
        }
    }

    #[cfg(feature = "disposable-tests")]
    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(feature = "disposable-tests")]
    fn temp_home() -> TempHome {
        crate::test_support::require_disposable();
        let home = std::env::home_dir().expect("home directory");
        let unique = format!(
            ".knockknock-browser-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        );
        let unique_dir = home.join(unique);
        std::fs::create_dir_all(unique_dir.join("profile")).expect("create fixture profile");
        TempHome(unique_dir)
    }

    fn request(profile_path: &Path, data_types: Vec<BrowserDataType>) -> BrowserShredRequest {
        BrowserShredRequest {
            browser_id: "chrome".to_string(),
            browser_name: "TestBrowser".to_string(),
            profile_path: profile_path.to_string_lossy().into_owned(),
            data_types,
            method: DeletionMethod::Automatic,
            write_check: WriteCheck::Off,
        }
    }

    #[cfg(feature = "disposable-tests")]
    fn run(request: BrowserShredRequest) -> Result<BatchRootResult, String> {
        let journal_directory = tempfile::tempdir().expect("temporary journal directory");
        let journal = JournalStore::at(journal_directory.path().join("journal.json"));
        let protection = Protection {
            locations: ProtectedLocations::detect().expect("protected locations"),
            protect_system_files: true,
        };
        let profiles = [PathBuf::from(&request.profile_path)];
        let closed = closed_check(&request.browser_id, &profiles);
        let bases = [profiles[0].parent().expect("profile parent").to_path_buf()];
        shred_while_closed(
            request,
            Some(&bases),
            &protection,
            Arc::new(NoopProgressReporter),
            &CancellationToken::new(),
            &journal,
            &closed,
        )
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn browser_cleanup_processes_nested_directories() {
        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("top.txt"), b"top");
        std::fs::create_dir_all(profile.join("a/b")).expect("create nested dirs");
        write(&profile.join("a/b/deep.txt"), b"deep");

        let result =
            run(request(&profile, vec![BrowserDataType::Profile])).expect("cleanup must succeed");

        assert_eq!(result.roots.len(), 2);
        assert!(result
            .roots
            .iter()
            .all(|root| root.status == tiny_file_status()));
        assert!(
            !profile.join("top.txt").exists(),
            "top file must be removed"
        );
        assert!(
            !profile.join("a/b/deep.txt").exists(),
            "nested file must be removed"
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn browser_non_target_neighbor_unchanged() {
        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("Cookies"), b"cookies payload");
        write(&profile.join("neighbor.txt"), b"neighbor payload");

        let result =
            run(request(&profile, vec![BrowserDataType::Cookies])).expect("cleanup must succeed");

        assert_eq!(result.roots.len(), 1);
        assert_eq!(result.roots[0].status, tiny_file_status());
        assert!(!profile.join("Cookies").exists(), "Cookies must be removed");
        assert_eq!(
            std::fs::read(profile.join("neighbor.txt")).expect("neighbor readable"),
            b"neighbor payload",
            "non-target neighbor must be byte-for-byte unchanged"
        );
    }

    /// M9: cleanup must never escape the profile through a link directory —
    /// the link is skipped, the outside target is byte-for-byte untouched.
    #[cfg(feature = "disposable-tests")]
    #[cfg(unix)]
    #[test]
    fn browser_cleanup_never_escapes_profile_through_links() {
        let home = temp_home();
        let profile = home.profile();
        let outside = home.0.join("outside");
        std::fs::create_dir(&outside).expect("create outside dir");
        write(&profile.join("real.txt"), b"real payload");
        write(&outside.join("secret.txt"), b"secret payload");
        std::os::unix::fs::symlink(&outside, profile.join("link_dir")).expect("create symlink");

        let result =
            run(request(&profile, vec![BrowserDataType::Profile])).expect("cleanup must succeed");

        assert_eq!(result.roots.len(), 1, "the link must not be collected");
        assert_eq!(result.roots[0].status, tiny_file_status());
        assert!(
            !profile.join("real.txt").exists(),
            "real file must be removed"
        );
        assert!(
            profile.join("link_dir").symlink_metadata().is_ok(),
            "the link itself must remain"
        );
        assert_eq!(
            std::fs::read(outside.join("secret.txt")).expect("outside readable"),
            b"secret payload",
            "the link target must be byte-for-byte unchanged"
        );
    }

    /// M9: an unreadable profile subdirectory fails the cleanup with an
    /// explicit error instead of silently shredding the readable subset.
    #[cfg(feature = "disposable-tests")]
    #[cfg(unix)]
    #[test]
    fn browser_inspection_error_is_surfaced_not_skipped() {
        use std::os::unix::fs::PermissionsExt;

        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("readable.txt"), b"readable");
        let locked = profile.join("locked");
        std::fs::create_dir(&locked).expect("create locked dir");
        write(&locked.join("inside.txt"), b"inside");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 0");

        let error =
            run(request(&profile, vec![BrowserDataType::Profile])).expect_err("cleanup must fail");
        assert!(
            error.contains("browser data collection failed"),
            "unexpected error: {error}"
        );
        assert!(
            profile.join("readable.txt").exists(),
            "nothing may be shredded when collection fails"
        );

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
            .expect("restore permissions");
    }

    /// M9: a profile path that is itself a link is rejected before any
    /// collection or mutation.
    #[cfg(feature = "disposable-tests")]
    #[cfg(unix)]
    #[test]
    fn browser_profile_that_is_a_link_is_rejected() {
        let home = temp_home();
        let real_profile = home.profile();
        write(&real_profile.join("data.txt"), b"data");
        let link_profile = home.0.join("profile-link");
        std::os::unix::fs::symlink(&real_profile, &link_profile).expect("create symlink");

        let error = run(request(&link_profile, vec![BrowserDataType::Profile]))
            .expect_err("cleanup must be blocked");
        assert!(
            error.contains("filesystem link; cleanup is blocked"),
            "unexpected error: {error}"
        );
        assert_eq!(
            std::fs::read(real_profile.join("data.txt")).expect("data readable"),
            b"data",
            "nothing may be shredded through the link"
        );
    }

    /// Running-state safety gate: a running browser (lock file present)
    /// always blocks cleanup. There is no request flag or consent field
    /// that bypasses this — the DELETE confirmation never means "delete
    /// browser data while the browser is running".
    #[cfg(feature = "disposable-tests")]
    #[test]
    fn browser_running_always_blocks_cleanup() {
        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("Cookies"), b"cookies payload");
        #[cfg(not(windows))]
        write(&profile.join("SingletonLock"), b"lock");
        #[cfg(windows)]
        let _lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(profile.join("lockfile"))
                .expect("create exclusive Chromium lock")
        };

        let error =
            run(request(&profile, vec![BrowserDataType::Cookies])).expect_err("must reject");
        assert!(
            error.contains("is currently running"),
            "unexpected error: {error}"
        );
        assert!(
            profile.join("Cookies").exists(),
            "nothing may be shredded while the browser is running"
        );
    }

    /// The running-state gate must not block a profile that is actually
    /// closed: the lightweight check reports it closed and cleanup proceeds.
    #[cfg(feature = "disposable-tests")]
    #[test]
    fn closed_browser_profile_remains_eligible_for_cleanup() {
        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("Cookies"), b"cookies payload");

        assert_eq!(
            browser::paths::browser_running_state("chrome", &profile),
            BrowserRunningStatus::Closed,
            "profile without a lock file must report closed"
        );

        let result = run(request(&profile, vec![BrowserDataType::Cookies]))
            .expect("cleanup must succeed for a closed browser");
        assert_eq!(result.roots.len(), 1);
        assert_eq!(result.roots[0].status, tiny_file_status());
        assert!(!profile.join("Cookies").exists(), "Cookies must be removed");
    }

    /// Runs a cleanup of two files and calls `change` before the `at`th check,
    /// which then looks at the real processes and locks.
    #[cfg(feature = "disposable-tests")]
    fn changed_mid_run(at: usize, change: impl Fn(&Path) + Send + Sync) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("Cookies"), b"cookies payload");
        write(&profile.join("History"), b"history payload");
        let profiles = [profile.clone()];
        let real = closed_check("chrome", &profiles);
        let asked = AtomicUsize::new(0);
        let closed = || {
            if asked.fetch_add(1, Ordering::Relaxed) + 1 == at {
                change(&profile);
            }
            real()
        };
        let journal_directory = tempfile::tempdir().expect("temporary journal directory");
        let journal = JournalStore::at(journal_directory.path().join("journal.json"));

        let result = shred_while_closed(
            request(
                &profile,
                vec![BrowserDataType::Cookies, BrowserDataType::History],
            ),
            Some(std::slice::from_ref(&home.0)),
            &Protection {
                locations: ProtectedLocations::detect().expect("protected locations"),
                protect_system_files: true,
            },
            Arc::new(NoopProgressReporter),
            &CancellationToken::new(),
            &journal,
            &closed,
        )
        .expect("every file has a result");

        assert_eq!(result.roots.len(), 2);
        let done = at - 1;
        for (index, (root, content)) in result
            .roots
            .iter()
            .zip([&b"cookies payload"[..], b"history payload"])
            .enumerate()
        {
            let path = Path::new(&root.requested_path);
            if index < done {
                assert_eq!(root.status, tiny_file_status());
                assert!(!path.exists(), "a file done before the change stays done");
            } else {
                assert_eq!(root.status, RootStatus::Failed);
                assert_eq!(
                    root.failures[0].reason,
                    crate::shredder::types::FailureReason::BrowserNotClosed
                );
                assert_eq!(std::fs::read(path).expect("left in place"), content);
            }
        }
    }

    /// Takes the lock a running Chromium holds in `profile`.
    #[cfg(feature = "disposable-tests")]
    fn start_browser(profile: &Path, held: &std::sync::Mutex<Vec<std::fs::File>>) {
        #[cfg(unix)]
        {
            let _ = held;
            write(&profile.join("SingletonLock"), b"lock");
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let lock = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(profile.join("lockfile"))
                .expect("create exclusive Chromium lock");
            held.lock().expect("lock holder").push(lock);
        }
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn a_browser_restarted_after_collection_leaves_every_file() {
        let held = std::sync::Mutex::new(Vec::new());
        changed_mid_run(1, |profile| start_browser(profile, &held));
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn a_browser_restarted_between_files_leaves_the_rest() {
        let held = std::sync::Mutex::new(Vec::new());
        changed_mid_run(2, |profile| start_browser(profile, &held));
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn an_unknown_browser_state_mid_run_leaves_the_rest() {
        changed_mid_run(2, |profile| {
            // A lock written on another host, or one that cannot be opened.
            #[cfg(unix)]
            std::os::unix::fs::symlink("another-host-1", profile.join("SingletonLock"))
                .expect("create foreign lock");
            #[cfg(windows)]
            std::fs::create_dir(profile.join("lockfile")).expect("create unreadable lock");
            assert_eq!(
                browser::paths::browser_running_state("chrome", profile),
                BrowserRunningStatus::Unknown
            );
        });
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn unknown_browser_identifier_blocks_cleanup() {
        let home = temp_home();
        let profile = home.profile();
        write(&profile.join("Cookies"), b"cookies payload");
        let mut browser_request = request(&profile, vec![BrowserDataType::Cookies]);
        browser_request.browser_id = "unrecognized-browser".to_string();

        let error = run(browser_request).expect_err("unknown browser must be blocked");

        assert!(
            error.contains("Could not confirm that TestBrowser is closed"),
            "unexpected error: {error}"
        );
        assert!(
            profile.join("Cookies").exists(),
            "nothing may be shredded for an unrecognized browser"
        );
    }
}
