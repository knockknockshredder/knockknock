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
use crate::shredder::types::{
    DeletionMethod, DeletionPolicy, FailureReason, RecoverableReason, WriteCheck,
};
use crate::shredder::{ShredError, ShredResult};
use crate::test_support::tiny_file_status;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A real directory under the real home directory, removed on drop.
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

/// Every file is gone, and reported as the storage allows.
fn assert_deleted(root: &RootResultDto, files: u64) {
    assert_eq!(
        root.status,
        tiny_file_status(),
        "failures: {:?}",
        root.failures
    );
    assert!(root.root_removed);
    let (overwritten, may_be_recoverable) = if root.status == RootStatus::Overwritten {
        (files, 0)
    } else {
        (0, files)
    };
    assert_eq!(root.files_overwritten, overwritten);
    assert_eq!(root.files_may_be_recoverable, may_be_recoverable);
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
    std::fs::write(&read_only, b"delete read only").expect("read only");
    let mut permissions = std::fs::metadata(&read_only)
        .expect("metadata")
        .permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&read_only, permissions).expect("set read only");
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
    assert_eq!(directory.failures.len(), 2, "{:?}", directory.failures);
    assert_eq!(
        failure_of(directory, &root.join("hard-linked")),
        FailureReason::HardLink
    );
    assert_eq!(failure_of(directory, &blocked.path), blocked.reason);
    assert_eq!(result.roots[1].failures[0].reason, FailureReason::NotFound);
    assert_deleted(&result.roots[2], 1);
    assert!(!root.join("normal").exists());
    assert!(
        !read_only.exists(),
        "a read-only file owned by the user is cleared and deleted"
    );
    assert_eq!(std::fs::read(&outside).expect("outside"), b"keep outside");

    drop(blocked);
}

/// One entry that cannot be removed, kept that way until dropped.
struct Blocked {
    path: PathBuf,
    reason: FailureReason,
    #[cfg(windows)]
    _handle: std::fs::File,
}

/// A file protected by its immutable flag: the check before the overwrite
/// must leave the file's content alone.
#[cfg(unix)]
fn block_removal(root: &std::path::Path) -> Blocked {
    let path = root.join("blocked");
    std::fs::write(&path, b"keep blocked").expect("blocked");
    #[cfg(target_os = "linux")]
    {
        let status = std::process::Command::new("sudo")
            .args(["-n", "chattr", "+i"])
            .arg(&path)
            .status()
            .expect("run sudo chattr");
        assert!(status.success(), "chattr +i must protect the fixture");
    }
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("chflags")
            .arg("uchg")
            .arg(&path)
            .status()
            .expect("run chflags");
        assert!(status.success(), "chflags uchg must protect the fixture");
    }
    Blocked {
        path,
        reason: FailureReason::PermissionDenied,
    }
}

#[cfg(unix)]
impl Drop for Blocked {
    fn drop(&mut self) {
        assert_eq!(
            std::fs::read(&self.path).expect("blocked file stays"),
            b"keep blocked"
        );
        #[cfg(target_os = "linux")]
        {
            let _ = std::process::Command::new("sudo")
                .args(["-n", "chattr", "-i"])
                .arg(&self.path)
                .status();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("chflags")
                .arg("nouchg")
                .arg(&self.path)
                .status();
        }
    }
}

/// A file another handle holds without sharing delete access.
#[cfg(windows)]
fn block_removal(root: &std::path::Path) -> Blocked {
    let path = root.join("blocked");
    std::fs::write(&path, b"keep blocked").expect("blocked");
    let handle = hold_without_sharing_delete(&path);
    Blocked {
        path,
        reason: FailureReason::InUse,
        _handle: handle,
    }
}

/// Hold a file open without sharing delete access.
#[cfg(windows)]
fn hold_without_sharing_delete(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE.
        .share_mode(0x1 | 0x2)
        .open(path)
        .expect("hold the file open")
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

/// Set or clear the read-only mode or attribute of a fixture entry.
#[allow(clippy::permissions_set_readonly_false)]
fn set_read_only(path: &std::path::Path, read_only: bool) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_readonly(read_only);
    std::fs::set_permissions(path, permissions).expect("set read-only");
}

/// Read-only files and folders owned by the user are cleared on their verified
/// handle and deleted.
#[test]
fn read_only_files_and_folders_are_deleted() {
    let home = temp_home();
    let inner = home.inner();

    let file_root = inner.join("locked-root.txt");
    std::fs::write(&file_root, b"locked root data").expect("file root");
    set_read_only(&file_root, true);

    let dir_root = inner.join("dir-root");
    let locked_dir = dir_root.join("locked-dir");
    let locked_file = locked_dir.join("locked-child.txt");
    std::fs::create_dir_all(&locked_dir).expect("nested dir");
    std::fs::write(&locked_file, b"locked child data").expect("nested file");
    set_read_only(&locked_file, true);
    set_read_only(&locked_dir, true);

    let result = run(ExecuteRootsRequest {
        roots: vec![
            root_request("file", &file_root, TargetKind::File),
            root_request("dir", &dir_root, TargetKind::Directory),
        ],
    });

    assert_deleted(&result.roots[0], 1);
    assert!(!file_root.exists(), "read-only file root must be deleted");
    assert_deleted(&result.roots[1], 1);
    assert_eq!(result.roots[1].directories_removed, 2);
    assert!(
        !locked_file.exists(),
        "child of a read-only folder must be deleted"
    );
    assert!(!locked_dir.exists(), "read-only folder must be deleted");
    assert!(!dir_root.exists());
}

/// Whether `folder` was read-only as each file inside it got its result.
struct ReadOnlyAtResult {
    folder: PathBuf,
    read_only: std::sync::Mutex<Vec<bool>>,
}

impl ProgressReporter for ReadOnlyAtResult {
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
        let read_only = std::fs::metadata(&self.folder)
            .expect("metadata")
            .permissions()
            .readonly();
        self.read_only.lock().unwrap().push(read_only);
    }
}

/// Reads the change time of a file, after setting it first if one is given.
/// Windows advances it when an attribute changes.
#[cfg(windows)]
fn change_time(path: &std::path::Path, set: Option<i64>) -> i64 {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, SetFileInformationByHandle, FILE_BASIC_INFO,
        FILE_READ_ATTRIBUTES, FILE_WRITE_ATTRIBUTES,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .open(path)
        .expect("open for attributes");
    let handle = file.as_raw_handle() as HANDLE;
    let size = std::mem::size_of::<FILE_BASIC_INFO>() as u32;
    // SAFETY: all-zero is a valid FILE_BASIC_INFO, and zero fields are left
    // unchanged when it is set.
    let mut info = unsafe { std::mem::zeroed::<FILE_BASIC_INFO>() };
    if let Some(time) = set {
        info.ChangeTime = time;
        // SAFETY: `info` is readable for its size and the handle is open.
        let ok = unsafe {
            SetFileInformationByHandle(handle, FileBasicInfo, (&raw const info).cast(), size)
        };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    }
    // SAFETY: `info` is writable for its size and the handle is open.
    let ok = unsafe {
        GetFileInformationByHandleEx(handle, FileBasicInfo, (&raw mut info).cast(), size)
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    info.ChangeTime
}

/// A read-only folder that keeps a leftover child puts its mode back.
#[test]
fn a_read_only_folder_that_stays_keeps_its_read_only_state() {
    let home = temp_home();
    let inner = home.inner();
    let outside = inner.join("outside.txt");
    std::fs::write(&outside, b"keep outside").expect("outside");
    let root = inner.join("root");
    let locked_dir = root.join("locked-dir");
    std::fs::create_dir_all(&locked_dir).expect("nested dir");
    let linked = locked_dir.join("linked");
    std::fs::hard_link(&outside, &linked).expect("hard link");
    std::fs::write(locked_dir.join("removable"), b"goes").expect("removable");
    set_read_only(&locked_dir, true);

    // The mode is put back afterwards, so look while the folder is walked.
    let seen = Arc::new(ReadOnlyAtResult {
        folder: locked_dir.clone(),
        read_only: Default::default(),
    });
    let result = run_with_progress(
        ExecuteRootsRequest {
            roots: vec![root_request("dir", &root, TargetKind::Directory)],
        },
        seen.clone(),
    );
    assert_eq!(*seen.read_only.lock().unwrap(), [false, false]);

    assert_eq!(result.roots[0].status, RootStatus::Failed);
    assert!(!result.roots[0].root_removed);
    assert_eq!(
        failure_of(&result.roots[0], &linked),
        FailureReason::HardLink
    );
    assert!(linked.exists());
    assert!(
        std::fs::metadata(&locked_dir)
            .expect("metadata")
            .permissions()
            .readonly(),
        "the kept read-only folder keeps its mode"
    );

    set_read_only(&locked_dir, false);
}

/// A read-only file that cannot be removed keeps its read-only attribute.
#[cfg(windows)]
#[test]
fn a_read_only_file_that_cannot_be_removed_keeps_its_read_only_state() {
    let home = temp_home();
    let file = home.inner().join("locked.txt");
    std::fs::write(&file, b"keep locked").expect("locked file");
    set_read_only(&file, true);
    // An old value, so that any later attribute change shows.
    let before = change_time(&file, Some(1));
    let _held = hold_without_sharing_delete(&file);

    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("file", &file, TargetKind::File)],
    });
    assert!(
        change_time(&file, None) > before,
        "the attribute was never cleared and restored"
    );

    let root = &result.roots[0];
    assert_eq!(root.status, RootStatus::Failed);
    assert!(!root.root_removed);
    assert_eq!(failure_of(root, &file), FailureReason::InUse);
    assert_eq!(std::fs::read(&file).expect("file stays"), b"keep locked");
    assert!(
        std::fs::metadata(&file)
            .expect("metadata")
            .permissions()
            .readonly(),
        "the kept read-only file keeps its attribute"
    );
    drop(_held);
    set_read_only(&file, false);
}

/// A read-only file whose removal fails after the overwrite keeps its mode.
#[cfg(unix)]
#[test]
fn a_read_only_file_whose_removal_fails_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;

    /// Locks the folder once the content is overwritten, so the removal fails.
    struct LockFolder(PathBuf);
    impl ProgressReporter for LockFolder {
        fn on_file_start(&self, _: &std::path::Path, _: u64) {}
        fn on_pass_start(&self, _: u32, _: u32) {}
        fn on_progress(&self, _: u64, _: u64) {}
        fn on_pass_complete(&self, _: u32, _: u32) {}
        fn on_file_complete(&self, _: &std::path::Path, _: &ShredResult, _: u32) {
            std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o500))
                .expect("lock the folder");
        }
        fn on_error(&self, _: &std::path::Path, _: &ShredError) {}
        fn on_warning(&self, _: &std::path::Path, _: &str) {}
    }
    struct Unlock(PathBuf);
    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    let home = temp_home();
    let inner = home.inner();
    let file = inner.join("locked.txt");
    std::fs::write(&file, b"locked file data").expect("locked file");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).expect("read-only");
    let _unlock = Unlock(inner.clone());

    let result = run_with_progress(
        ExecuteRootsRequest {
            roots: vec![root_request("file", &file, TargetKind::File)],
        },
        Arc::new(LockFolder(inner)),
    );

    assert_eq!(result.roots[0].status, RootStatus::Failed);
    assert!(!result.roots[0].root_removed);
    assert_eq!(
        failure_of(&result.roots[0], &file),
        FailureReason::PermissionDenied
    );
    assert!(file.exists(), "the file whose removal failed stays");
    assert_eq!(
        std::fs::metadata(&file)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777,
        0o444,
        "the original read-only mode must be restored"
    );
}

// Whole volumes. A CI step prepares disposable ones and names them in the
// environment; these tests never run otherwise.

/// A folder or volume the CI step prepared. A system root is never one.
#[cfg(any(windows, target_os = "linux"))]
fn prepared(variable: &str) -> PathBuf {
    crate::test_support::require_disposable();
    let path = PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("{variable}")));
    assert!(
        path.parent().is_some() || cfg!(windows),
        "never a Unix system root"
    );
    #[cfg(windows)]
    assert!(!path
        .to_string_lossy()
        .to_ascii_uppercase()
        .starts_with(&std::env::var("SystemDrive").expect("system drive")));
    path
}

#[cfg(any(windows, target_os = "linux"))]
fn run_protection(
    path: &std::path::Path,
    kind: TargetKind,
    protect_system_files: bool,
) -> RootResultDto {
    let journal_directory = tempfile::tempdir().expect("temporary journal directory");
    let journal = JournalStore::at(journal_directory.path().join("journal.json"));
    let mut result = execute_roots_core(
        ExecuteRootsRequest {
            roots: vec![root_request("volume", path, kind)],
        },
        DeletionPolicy {
            method: DeletionMethod::Automatic,
            write_check: WriteCheck::Off,
        },
        &Protection {
            locations: ProtectedLocations::detect().expect("protected locations"),
            protect_system_files,
        },
        Arc::new(NoopProgressReporter),
        &CancellationToken::new(),
        &journal,
    );
    result.roots.remove(0)
}

#[cfg(windows)]
fn command(program: &str, arguments: &[&std::ffi::OsStr]) {
    let status = std::process::Command::new(program)
        .args(arguments)
        .status()
        .unwrap_or_else(|error| panic!("{program}: {error}"));
    assert!(status.success(), "{program}: {status}");
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "needs a disposable volume in KNOCKKNOCK_ROOT_VOLUME"]
fn on_a_disposable_volume_a_selected_root_loses_its_contents_and_stays() {
    let volume = prepared("KNOCKKNOCK_ROOT_VOLUME");
    let outside = tempfile::tempdir().expect("outside folder");
    std::fs::write(outside.path().join("keep.txt"), b"outside").expect("outside file");
    std::fs::create_dir(volume.join("folder")).expect("folder");
    let files = [
        volume.join("direct.txt"),
        volume.join("locked.txt"),
        volume.join("folder").join("inner.txt"),
    ];
    for file in &files {
        std::fs::write(file, b"delete me").expect("write fixture");
    }
    set_read_only(&files[1], true);
    let link = volume.join("link");
    // What the volume keeps closed to this process.
    #[cfg(target_os = "linux")]
    let closed = {
        std::os::unix::fs::symlink(outside.path(), &link).expect("link");
        volume.join("lost+found")
    };
    #[cfg(windows)]
    let closed = {
        command(
            "cmd",
            &[
                "/C".as_ref(),
                "mklink".as_ref(),
                "/J".as_ref(),
                link.as_os_str(),
                outside.path().as_os_str(),
            ],
        );
        let closed = volume.join("closed");
        std::fs::create_dir(&closed).expect("closed folder");
        command(
            "icacls",
            &[
                closed.as_os_str(),
                "/deny".as_ref(),
                "*S-1-1-0:(RD)".as_ref(),
            ],
        );
        closed
    };

    let refused = run_protection(&volume, TargetKind::Directory, true);
    assert_eq!(
        failure_of(&refused, &volume),
        FailureReason::ProtectedMountRoot
    );
    assert!(files.iter().all(|file| file.exists()), "nothing changed");

    let result = run_protection(&volume, TargetKind::Directory, false);

    println!("volume root result: {result:?}");
    assert!(!result.root_removed);
    assert!(volume.is_dir(), "the volume stays");
    assert!(files.iter().all(|file| !file.exists()), "contents deleted");
    assert!(!volume.join("folder").exists());
    assert!(std::fs::symlink_metadata(&link).is_err(), "link removed");
    assert_eq!(
        std::fs::read(outside.path().join("keep.txt")).expect("outside file"),
        b"outside"
    );
    assert_eq!(result.files_failed, 0);
    failure_of(&result, &closed);
    let system_folders =
        ["System Volume Information", "$RECYCLE.BIN"].map(|name| volume.join(name));
    for failure in &result.failures {
        let path = PathBuf::from(&failure.path);
        assert!(
            path == closed || system_folders.iter().any(|folder| path.starts_with(folder)),
            "unexpected failure: {failure:?}"
        );
    }
    assert!(
        result.recoverable_reasons.iter().all(|reason| reason.reason
            != crate::shredder::types::RecoverableReason::RemovalNotConfirmed),
        "{:?}",
        result.recoverable_reasons
    );
}

#[cfg(windows)]
#[test]
#[ignore = "needs a volume mounted in KNOCKKNOCK_MOUNT_HOLDER"]
fn on_a_disposable_volume_mounted_in_a_folder_the_parent_leaves_it() {
    let holder = prepared("KNOCKKNOCK_MOUNT_HOLDER");
    let letter = prepared("KNOCKKNOCK_MOUNTED_LETTER");
    let mounted = holder.join("mounted");
    let kept = letter.join("keep.txt");
    std::fs::write(&kept, b"on the mounted volume").expect("write fixture");

    for protect_system_files in [true, false] {
        let own = holder.join("own.txt");
        std::fs::write(&own, b"delete me").expect("write fixture");

        let result = run_protection(&holder, TargetKind::Directory, protect_system_files);

        assert_eq!(
            failure_of(&result, &mounted),
            FailureReason::ProtectedMountRoot
        );
        assert_eq!(result.failures.len(), 1, "{:?}", result.failures);
        assert!(!own.exists());
        assert!(mounted.join("keep.txt").exists(), "the mount stays");
        assert_eq!(
            std::fs::read(&kept).expect("mounted file"),
            b"on the mounted volume"
        );
    }
}

/// A `subst` letter, removed on drop.
#[cfg(windows)]
struct Subst(PathBuf, String);

#[cfg(windows)]
impl Subst {
    fn new(target: &std::path::Path) -> Self {
        let letter = (b'S'..=b'Z')
            .map(|letter| format!("{}:", letter as char))
            .find(|letter| !std::path::Path::new(&format!("{letter}\\")).exists())
            .expect("an unused drive letter");
        command("subst", &[letter.as_ref(), target.as_os_str()]);
        Subst(PathBuf::from(format!("{letter}\\")), letter)
    }
}

#[cfg(windows)]
impl Drop for Subst {
    fn drop(&mut self) {
        let _ = std::process::Command::new("subst")
            .args([&self.1, "/D"])
            .status();
    }
}

#[cfg(windows)]
#[test]
#[ignore = "creates a subst letter; disposable machines only"]
fn on_a_disposable_volume_letter_for_a_system_folder_is_refused() {
    crate::test_support::require_disposable();
    let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
    let name = format!("knockknock-subst-{}.txt", std::process::id());
    std::fs::write(system.join(&name), b"disposable").expect("write fixture");
    let letter = Subst::new(&system);

    // Only the disposable file and, with protection on, the letter itself.
    let file = run_protection(&letter.0.join(&name), TargetKind::File, true);
    let root = run_protection(&letter.0, TargetKind::Directory, true);
    let survived = system.join(&name).exists();
    let _ = std::fs::remove_file(system.join(&name));

    assert_eq!(
        failure_of(&file, &letter.0.join(&name)),
        FailureReason::ProtectedSystem
    );
    assert_eq!(
        failure_of(&root, &letter.0),
        FailureReason::ProtectedMountRoot
    );
    assert!(survived);
}

#[cfg(windows)]
#[test]
#[ignore = "creates a subst letter; disposable machines only"]
fn on_a_disposable_volume_letter_for_a_share_is_refused_as_network() {
    use crate::shredder::root_execution::{windows::WindowsSecureTreeIo, SecureTreeIo};

    crate::test_support::require_disposable();
    let folder = tempfile::tempdir().expect("shared folder");
    std::fs::write(folder.path().join("keep.txt"), b"keep").expect("write fixture");
    // The same folder through the administrative share of its drive.
    let local = folder.path().to_str().expect("unicode temporary path");
    let share = local.replacen(':', "$", 1);
    let letter = Subst::new(std::path::Path::new(&format!("\\\\localhost\\{share}")));
    let wide: Vec<u16> = letter
        .0
        .to_str()
        .expect("drive root")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: `wide` is NUL-terminated and the call only reads it.
    let drive_type =
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) };
    println!("subst share drive type: {drive_type}");

    let opened = WindowsSecureTreeIo::new()
        .open_dir_nofollow(&letter.0)
        .map(|_| ());
    let result = run_protection(&letter.0, TargetKind::Directory, false);

    assert_eq!(
        opened.map_err(|error| error.failure_reason()),
        Err(FailureReason::Network)
    );
    assert_eq!(failure_of(&result, &letter.0), FailureReason::Network);
    assert!(folder.path().join("keep.txt").exists());
}

#[cfg(windows)]
#[test]
#[ignore = "needs FAT32 and exFAT volumes in KNOCKKNOCK_FAT_DIRS"]
fn deletion_works_while_fat_volumes_are_mounted() {
    crate::test_support::require_disposable();
    let volumes = std::env::var("KNOCKKNOCK_FAT_DIRS").expect("KNOCKKNOCK_FAT_DIRS");

    let temporary = tempfile::tempdir().expect("folder on the system drive");
    let file = temporary.path().join("on-the-system-drive.txt");
    std::fs::write(&file, b"delete me").expect("write fixture");
    let result = run(ExecuteRootsRequest {
        roots: vec![root_request("system", &file, TargetKind::File)],
    });
    assert!(result.roots[0].failures.is_empty(), "{result:?}");
    assert!(!file.exists());

    for volume in volumes.split(';').map(PathBuf::from) {
        let file = volume.join("file.txt");
        let folder = volume.join("folder");
        let neighbour = volume.join("neighbour.txt");
        std::fs::create_dir(&folder).expect("folder");
        for path in [&file, &folder.join("inner.txt"), &neighbour] {
            std::fs::write(path, b"content").expect("write fixture");
        }

        let result = run(ExecuteRootsRequest {
            roots: vec![
                root_request("file", &file, TargetKind::File),
                root_request("folder", &folder, TargetKind::Directory),
            ],
        });

        assert!(
            result.roots.iter().all(|root| root.failures.is_empty()),
            "{result:?}"
        );
        assert!(!file.exists() && !folder.exists(), "{}", volume.display());
        assert_eq!(std::fs::read(&neighbour).expect("neighbour"), b"content");
    }
}

/// A file that is written again while the rest of its folder is overwritten
/// is removed, but its new content was never overwritten.
#[test]
fn a_file_written_after_its_overwrite_is_not_reported_overwritten() {
    /// Appends to the first file once the second one is started.
    struct WriteAgain(Mutex<Option<PathBuf>>);
    impl ProgressReporter for WriteAgain {
        fn on_file_start(&self, path: &std::path::Path, _: u64) {
            let mut first = self.0.lock().expect("first file");
            match first.as_ref() {
                None => *first = Some(path.to_path_buf()),
                Some(first) => std::fs::OpenOptions::new()
                    .append(true)
                    .open(first)
                    .and_then(|mut file| file.write_all(b"written again"))
                    .expect("write the waiting file"),
            }
        }
        fn on_pass_start(&self, _: u32, _: u32) {}
        fn on_progress(&self, _: u64, _: u64) {}
        fn on_pass_complete(&self, _: u32, _: u32) {}
        fn on_file_complete(&self, _: &std::path::Path, _: &ShredResult, _: u32) {}
        fn on_error(&self, _: &std::path::Path, _: &ShredError) {}
        fn on_warning(&self, _: &std::path::Path, _: &str) {}
    }

    let home = temp_home();
    let folder = home.inner().join("folder");
    std::fs::create_dir(&folder).expect("folder");
    for name in ["first.txt", "second.txt"] {
        std::fs::write(folder.join(name), b"original data").expect("fixture");
    }

    let result = run_with_progress(
        ExecuteRootsRequest {
            roots: vec![root_request("folder", &folder, TargetKind::Directory)],
        },
        Arc::new(WriteAgain(Mutex::new(None))),
    );

    let root = &result.roots[0];
    assert!(root.root_removed, "failures: {:?}", root.failures);
    let changed = root
        .recoverable_reasons
        .iter()
        .find(|entry| entry.reason == RecoverableReason::ChangedAfterOverwrite);
    assert_eq!(changed.map(|entry| entry.count), Some(1));
}

/// The writing handle is closed while a file waits for the rest of its
/// folder, so another program can then keep it from being removed.
#[cfg(windows)]
#[test]
fn a_waiting_file_opened_without_sharing_delete_stays_and_is_reported() {
    /// Holds the first file open once the second one is started.
    struct HoldFirst(Mutex<(Option<PathBuf>, Option<std::fs::File>)>);
    impl ProgressReporter for HoldFirst {
        fn on_file_start(&self, path: &std::path::Path, _: u64) {
            let mut state = self.0.lock().expect("state");
            match &state.0 {
                None => state.0 = Some(path.to_path_buf()),
                Some(first) => state.1 = Some(hold_without_sharing_delete(first)),
            }
        }
        fn on_pass_start(&self, _: u32, _: u32) {}
        fn on_progress(&self, _: u64, _: u64) {}
        fn on_pass_complete(&self, _: u32, _: u32) {}
        fn on_file_complete(&self, _: &std::path::Path, _: &ShredResult, _: u32) {}
        fn on_error(&self, _: &std::path::Path, _: &ShredError) {}
        fn on_warning(&self, _: &std::path::Path, _: &str) {}
    }

    let home = temp_home();
    let folder = home.inner().join("folder");
    std::fs::create_dir(&folder).expect("folder");
    let files = [folder.join("first.txt"), folder.join("second.txt")];
    for file in &files {
        std::fs::write(file, b"original data").expect("fixture");
    }
    let progress = Arc::new(HoldFirst(Mutex::new((None, None))));

    let result = run_with_progress(
        ExecuteRootsRequest {
            roots: vec![root_request("folder", &folder, TargetKind::Directory)],
        },
        progress.clone(),
    );

    let held = progress.0.lock().expect("state").0.clone().expect("a file");
    let root = &result.roots[0];
    assert_eq!(root.status, RootStatus::Failed);
    assert!(!root.root_removed);
    assert_eq!(root.files_failed, 1);
    assert_eq!(failure_of(root, &held), FailureReason::InUse);
    for file in &files {
        assert_eq!(file.exists(), *file == held, "{}", file.display());
    }
}
