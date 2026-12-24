// crates/knockknock-engine/src/shredder/execute_roots_tests.rs

use super::execute_roots_core;
use super::policy::{ProtectedLocations, Protection};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, ExecuteRootsRequest, RootResultDto, RootStatus, TargetKind,
};
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::{DeletionMethod, DeletionPolicy, FailureReason, WriteCheck};
use std::path::PathBuf;
use std::sync::Arc;

/// A real directory under the real home directory (root execution refuses
/// roots outside the home directory), removed on drop.
///
/// The fixture lives at depth 5 under home (`home/.knockknock-task11-*/
/// inner/`): the Windows adapter opens the parent-of-parent of a file root
/// with DELETE access, and sessions where the shell holds the profile
/// directory without FILE_SHARE_DELETE reject that open with
/// STATUS_SHARING_VIOLATION. A child-of-home directory at depth 2 avoids
/// ever mutation-opening the profile directory itself.
struct TempHome(PathBuf);

impl TempHome {
    /// The depth-5 fixture directory (see the struct doc comment).
    fn inner(&self) -> PathBuf {
        self.0.join("inner")
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_home() -> TempHome {
    crate::test_support::require_disposable();
    let home = std::env::home_dir().expect("home directory");
    let unique = format!(
        ".knockknock-task11-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    );
    let unique_dir = home.join(unique);
    std::fs::create_dir_all(unique_dir.join("inner")).expect("create temp home child");
    TempHome(unique_dir)
}

fn root_request(id: &str, path: &std::path::Path, kind: TargetKind) -> ExecuteRootRequest {
    ExecuteRootRequest {
        target_id: id.to_string(),
        path: path.to_string_lossy().into_owned(),
        kind,
    }
}

fn run(request: ExecuteRootsRequest) -> BatchRootResult {
    run_with_progress(request, Arc::new(NoopProgressReporter))
}

fn run_with_progress(
    request: ExecuteRootsRequest,
    progress: Arc<dyn ProgressReporter>,
) -> BatchRootResult {
    let journal_directory = tempfile::tempdir().expect("temporary journal directory");
    let journal = JournalStore::at(journal_directory.path().join("journal.json"));
    execute_roots_core(
        request,
        DeletionPolicy {
            method: DeletionMethod::Automatic,
            write_check: WriteCheck::Off,
        },
        &Protection {
            locations: ProtectedLocations::detect().expect("protected locations"),
            protect_system_files: true,
        },
        progress,
        &CancellationToken::new(),
        &journal,
    )
}

/// Every file is gone. Until storage facts are wired in, none may be reported
/// as overwritten.
fn assert_deleted(root: &RootResultDto, files: u64) {
    assert_eq!(
        root.status,
        RootStatus::MayBeRecoverable,
        "failures: {:?}",
        root.failures
    );
    assert!(root.root_removed);
    assert_eq!(root.files_overwritten, 0);
    assert_eq!(root.files_may_be_recoverable, files);
}

fn failure_of(root: &RootResultDto, path: &std::path::Path) -> FailureReason {
    root.failures
        .iter()
        .find(|failure| std::path::Path::new(&failure.path) == path)
        .unwrap_or_else(|| panic!("no failure for {}: {:?}", path.display(), root.failures))
        .reason
}

#[test]
/// A real file root destroyed through the real platform adapter.
///
/// Incident note (ORACLE-2 SHOULD-FIX 2, deviation 6): a transient
/// NTSTATUS 0xC0000056 (STATUS_DELETE_PENDING) was observed ONCE on the
/// randomized rename in a parallel (non-gate) run of this test; it has
/// never reproduced serially or since, and is suspected to be antivirus
/// interference with the short-lived renamed file. If it reappears,
/// treat it as environmental rather than a lifecycle regression.
fn execute_roots_core_destroys_a_file_root_on_the_real_adapter() {
    let home = temp_home();
    let file = home.inner().join("secret.txt");
    std::fs::write(&file, b"top secret data").expect("write fixture");

    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("file-1", &file, TargetKind::File)],
    });

    assert_eq!(result.roots.len(), 1);
    assert_eq!(result.roots[0].target_id, "file-1");
    assert_deleted(&result.roots[0], 1);
    assert!(
        !file.exists(),
        "destroyed file root must be removed from disk"
    );
}

#[test]
fn execute_roots_core_destroys_a_directory_root_on_the_real_adapter() {
    let home = temp_home();
    let root_dir = home.inner().join("rootdir");
    std::fs::create_dir(&root_dir).expect("create root directory");
    let child = root_dir.join("nested.txt");
    std::fs::write(&child, b"nested data").expect("write fixture");

    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("dir-1", &root_dir, TargetKind::Directory)],
    });

    assert_eq!(result.roots.len(), 1);
    assert_eq!(result.roots[0].target_id, "dir-1");
    assert_deleted(&result.roots[0], 1);
    assert_eq!(result.roots[0].directories_removed, 1);
    assert!(!child.exists(), "nested file must be removed");
    assert!(!root_dir.exists(), "directory root must be removed");
}

#[test]
fn execute_roots_core_blocks_missing_and_kind_mismatched_roots_without_mutation() {
    let home = temp_home();
    let missing = home.inner().join("missing.txt");
    let file = home.inner().join("real.txt");
    std::fs::write(&file, b"keep this data").expect("write fixture");

    let result = run(ExecuteRootsRequest {
        roots: vec![
            root_request("missing", &missing, TargetKind::File),
            root_request("mismatch", &file, TargetKind::Directory),
        ],
    });

    assert_eq!(result.roots.len(), 2);
    assert!(result
        .roots
        .iter()
        .all(|root| root.status == RootStatus::Failed));
    assert!(result.roots.iter().all(|root| !root.root_removed));
    assert_eq!(result.roots[0].failures[0].reason, FailureReason::NotFound);
    assert_eq!(
        result.roots[1].failures[0].reason,
        FailureReason::KindMismatch
    );
    assert_eq!(
        std::fs::read(&file).expect("file must remain readable"),
        b"keep this data"
    );
    assert!(!missing.exists());
}

/// Everything deletable in a mixed batch is deleted; the rest stays, listed
/// with its reason and with its content untouched.
#[test]
fn a_mixed_batch_deletes_everything_deletable_and_lists_the_rest() {
    let home = temp_home();
    let inner = home.inner();
    let root = inner.join("rootdir");
    std::fs::create_dir(&root).expect("root directory");
    std::fs::write(root.join("normal"), b"delete me").expect("normal");
    let outside = inner.join("outside");
    std::fs::write(&outside, b"keep outside").expect("outside");
    std::fs::hard_link(&outside, root.join("hard-linked")).expect("hard link");
    let read_only = root.join("read-only");
    std::fs::write(&read_only, b"keep read only").expect("read only");
    let mut permissions = std::fs::metadata(&read_only)
        .expect("metadata")
        .permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&read_only, permissions.clone()).expect("set read only");
    let blocked = block_removal(&root);
    let other = inner.join("other.txt");
    std::fs::write(&other, b"other root").expect("other root");

    let result = run(ExecuteRootsRequest {
        roots: vec![
            root_request("dir", &root, TargetKind::Directory),
            root_request("missing", &inner.join("missing"), TargetKind::File),
            root_request("other", &other, TargetKind::File),
        ],
    });

    let directory = &result.roots[0];
    assert_eq!(directory.status, RootStatus::Failed);
    assert!(!directory.root_removed);
    assert_eq!(directory.failures.len(), 3, "{:?}", directory.failures);
    assert_eq!(
        failure_of(directory, &root.join("hard-linked")),
        FailureReason::HardLink
    );
    assert_eq!(
        failure_of(directory, &read_only),
        FailureReason::PermissionDenied
    );
    assert_eq!(failure_of(directory, &blocked.path), blocked.reason);
    assert_eq!(result.roots[1].failures[0].reason, FailureReason::NotFound);
    assert_deleted(&result.roots[2], 1);
    assert!(!root.join("normal").exists());
    assert_eq!(
        std::fs::read(&read_only).expect("read only"),
        b"keep read only"
    );
    assert_eq!(std::fs::read(&outside).expect("outside"), b"keep outside");

    drop(blocked);
    // Clearing the attribute lets the fixture be removed on Windows.
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&read_only, permissions).expect("restore permissions");
}

/// One entry that cannot be removed, kept that way until dropped.
struct Blocked {
    path: PathBuf,
    reason: FailureReason,
    #[cfg(unix)]
    directory: PathBuf,
    #[cfg(windows)]
    _handle: std::fs::File,
}

/// A directory without write permission: the check before the overwrite must
/// leave the file's content alone.
#[cfg(unix)]
fn block_removal(root: &std::path::Path) -> Blocked {
    use std::os::unix::fs::PermissionsExt;

    let directory = root.join("locked");
    std::fs::create_dir(&directory).expect("locked directory");
    let path = directory.join("blocked");
    std::fs::write(&path, b"keep blocked").expect("blocked");
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o500))
        .expect("lock directory");
    Blocked {
        path,
        reason: FailureReason::PermissionDenied,
        directory,
    }
}

#[cfg(unix)]
impl Drop for Blocked {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;

        assert_eq!(
            std::fs::read(&self.path).expect("blocked file stays"),
            b"keep blocked"
        );
        let _ = std::fs::set_permissions(&self.directory, std::fs::Permissions::from_mode(0o700));
    }
}

/// A file another handle holds without sharing delete access.
#[cfg(windows)]
fn block_removal(root: &std::path::Path) -> Blocked {
    use std::os::windows::fs::OpenOptionsExt;

    let path = root.join("blocked");
    std::fs::write(&path, b"keep blocked").expect("blocked");
    let handle = std::fs::OpenOptions::new()
        .read(true)
        // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE.
        .share_mode(0x1 | 0x2)
        .open(&path)
        .expect("hold the file open");
    Blocked {
        path,
        reason: FailureReason::InUse,
        _handle: handle,
    }
}

/// Links are removed as links and a FIFO cannot hang the run.
#[cfg(unix)]
#[test]
fn links_are_removed_without_following_and_special_files_stay() {
    use std::os::unix::ffi::OsStrExt;

    let home = temp_home();
    let inner = home.inner();
    let outside = inner.join("outside");
    std::fs::write(&outside, b"keep outside").expect("outside");
    let root = inner.join("rootdir");
    std::fs::create_dir(&root).expect("root directory");
    std::os::unix::fs::symlink(&outside, root.join("link")).expect("link");
    let fifo = root.join("fifo");
    let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).expect("fifo name");
    // SAFETY: `fifo_name` is NUL-terminated and lives for the call.
    assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);

    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("dir", &root, TargetKind::Directory)],
    });

    let directory = &result.roots[0];
    assert_eq!(directory.links_removed, 1);
    assert_eq!(directory.failures.len(), 1, "{:?}", directory.failures);
    assert_eq!(failure_of(directory, &fifo), FailureReason::SpecialFile);
    assert_eq!(std::fs::read(&outside).expect("outside"), b"keep outside");
}

#[test]
fn long_paths_and_names_that_are_not_unicode_are_deleted() {
    let home = temp_home();
    let root = home.inner().join("rootdir");
    let mut deep = root.clone();
    for _ in 0..4 {
        deep.push("n".repeat(80));
    }
    std::fs::create_dir_all(&deep).expect("deep directory");
    std::fs::write(deep.join("file"), b"deep").expect("deep file");
    // APFS refuses names that are not UTF-8.
    let files = 1 + u64::from(cfg!(any(target_os = "linux", windows)));
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"not-utf8-\xff");
        std::fs::write(root.join(name), b"bytes").expect("non UTF-8 file");
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let name = std::ffi::OsString::from_wide(&[u16::from(b'a'), 0xD800]);
        std::fs::write(root.join(name), b"wide").expect("unpaired surrogate file");
    }

    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("dir", &root, TargetKind::Directory)],
    });

    assert_deleted(&result.roots[0], files);
    assert!(!root.exists());
}

/// More files than the process may hold open.
const MANY_FILES: u64 = 1100;

fn many_files(home: &TempHome) -> PathBuf {
    let root = home.inner().join("many");
    std::fs::create_dir(&root).expect("root directory");
    for index in 0..MANY_FILES {
        std::fs::write(root.join(format!("file-{index}")), b"data").expect("fixture file");
    }
    root
}

#[cfg(unix)]
#[test]
fn a_folder_with_more_files_than_the_open_file_limit_is_deleted() {
    /// Restores the process limit even when the test fails.
    struct Limit(libc::rlimit);
    impl Drop for Limit {
        fn drop(&mut self) {
            // SAFETY: the pointer refers to a valid rlimit for the call.
            unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &self.0) };
        }
    }

    let home = temp_home();
    let root = many_files(&home);
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: the pointer refers to writable rlimit storage.
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
        0
    );
    let lowered = libc::rlimit {
        rlim_cur: 256,
        rlim_max: limit.rlim_max,
    };
    let restore = Limit(limit);
    // SAFETY: the pointer refers to a valid rlimit for the call.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &lowered) }, 0);

    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("many", &root, TargetKind::Directory)],
    });
    drop(restore);

    assert_deleted(&result.roots[0], MANY_FILES);
    assert!(!root.exists());
}

#[cfg(windows)]
#[test]
fn the_handle_count_does_not_grow_with_the_file_count() {
    #[derive(Default)]
    struct HandleSampler(std::sync::Mutex<Vec<u32>>);
    impl ProgressReporter for HandleSampler {
        fn on_file_start(&self, _path: &std::path::Path, _size: u64) {}
        fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
        fn on_progress(&self, _bytes_written: u64, _total: u64) {}
        fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
        fn on_file_complete(
            &self,
            _path: &std::path::Path,
            _result: &crate::shredder::types::ShredResult,
            _total_passes: u32,
        ) {
        }
        fn on_error(&self, _path: &std::path::Path, _error: &crate::shredder::errors::ShredError) {}
        fn on_warning(&self, _path: &std::path::Path, _message: &str) {}
        fn on_file_result(
            &self,
            _path: &std::path::Path,
            _outcome: crate::shredder::types::FileOutcome,
            _recoverable: Option<crate::shredder::types::RecoverableReason>,
            _failure: Option<FailureReason>,
        ) {
            let mut count = 0;
            // SAFETY: the pseudo handle is always valid and `count` is writable.
            let ok = unsafe {
                windows_sys::Win32::System::Threading::GetProcessHandleCount(
                    windows_sys::Win32::System::Threading::GetCurrentProcess(),
                    &mut count,
                )
            };
            assert_ne!(ok, 0);
            self.0.lock().expect("samples").push(count);
        }
    }

    let home = temp_home();
    let root = many_files(&home);
    let sampler = Arc::new(HandleSampler::default());

    let result = run_with_progress(
        ExecuteRootsRequest {
            roots: vec![root_request("many", &root, TargetKind::Directory)],
        },
        sampler.clone(),
    );

    assert_deleted(&result.roots[0], MANY_FILES);
    let samples = sampler.0.lock().expect("samples");
    let first = samples[0];
    let highest = samples.iter().copied().max().expect("a sample per file");
    // A kept handle per file would add over a thousand; the slack covers
    // unrelated handles of the test process.
    assert!(
        highest < first + 100,
        "handle count grew from {first} to {highest}"
    );
}
