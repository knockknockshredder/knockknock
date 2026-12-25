//! What the engine may report for storage cases, end to end.
//!
//! These overwrite and delete for real, so they run on disposable CI machines
//! only. A failed `fsync` cannot be provoked from outside; the engine's own
//! tests cover it.

#![cfg(all(feature = "disposable-tests", any(windows, target_os = "linux")))]

use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::execute_roots_core;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::policy::{ProtectedLocations, Protection};
use knockknock_engine::shredder::root_execution::types::{
    ExecuteRootRequest, ExecuteRootsRequest, RootResultDto, RootStatus, TargetKind,
};
use knockknock_engine::shredder::types::{DeletionPolicy, RecoverableReason};
use knockknock_engine::shredder::{ProgressReporter, ShredResult};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Larger than any MFT record and not a whole number of blocks.
const LEN: usize = 1024 * 1024 + 1;

type Action = Box<dyn FnOnce() + Send>;

/// Changes the file while the engine is working on it.
#[derive(Default)]
struct During {
    at_start: Mutex<Option<Action>>,
    at_progress: Mutex<Option<Action>>,
}

fn run_once(action: &Mutex<Option<Action>>) {
    if let Some(action) = action.lock().unwrap().take() {
        action();
    }
}

impl ProgressReporter for During {
    fn on_file_start(&self, _path: &Path, _size: u64) {
        run_once(&self.at_start);
    }
    fn on_pass_start(&self, _pass: u32, _total: u32) {}
    fn on_progress(&self, _written: u64, _total: u64) {
        run_once(&self.at_progress);
    }
    fn on_pass_complete(&self, _pass: u32, _total: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total: u32) {}
    fn on_error(&self, _path: &Path, _error: &ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}

fn delete(path: &Path, during: During) -> RootResultDto {
    delete_root(path, TargetKind::File, during)
}

fn delete_root(path: &Path, kind: TargetKind, during: During) -> RootResultDto {
    assert_eq!(
        std::env::var("KNOCKKNOCK_DISPOSABLE").as_deref(),
        Ok("1"),
        "destructive tests run on a disposable machine only"
    );
    let journal_dir = tempfile::tempdir().unwrap();
    let request = ExecuteRootsRequest {
        roots: vec![ExecuteRootRequest {
            target_id: "case".to_string(),
            path: path.to_string_lossy().into_owned(),
            kind,
        }],
    };
    let protection = Protection {
        locations: ProtectedLocations::detect().unwrap(),
        protect_system_files: true,
    };
    let mut result = execute_roots_core(
        request,
        DeletionPolicy::default(),
        &protection,
        Arc::new(during),
        &CancellationToken::new(),
        &JournalStore::at(journal_dir.path().join("journal.json")),
    );
    result.roots.remove(0)
}

fn target(content: usize) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("target");
    fs::write(&path, vec![0x5A; content]).unwrap();
    (dir, path)
}

fn assert_recoverable(result: &RootResultDto, reason: RecoverableReason) {
    assert_eq!(result.status, RootStatus::MayBeRecoverable, "{result:?}");
    assert!(
        result
            .recoverable_reasons
            .iter()
            .any(|entry| entry.reason == reason),
        "{result:?}"
    );
}

/// The control for every other case: without it they would all pass on an
/// engine that never says "overwritten".
#[test]
fn a_plain_file_is_overwritten() {
    let (_dir, path) = target(LEN);
    let result = delete(&path, During::default());
    assert_eq!(result.status, RootStatus::Overwritten, "{result:?}");
}

/// The growth stays inside the last block, so no block layout shows it.
#[test]
fn a_file_that_grows_during_the_run_is_not_overwritten() {
    let (_dir, path) = target(LEN);
    let grow = path.clone();
    let during = During::default();
    *during.at_start.lock().unwrap() = Some(Box::new(move || {
        let mut file = File::options().append(true).open(grow).unwrap();
        file.write_all(b"x").unwrap();
    }));
    let result = delete(&path, during);
    assert_recoverable(&result, RecoverableReason::OverwriteIncomplete);
}

#[test]
fn a_file_that_grew_after_it_was_selected_is_covered_fully() {
    let (_dir, path) = target(4096);
    let mut file = File::options().append(true).open(&path).unwrap();
    file.write_all(&vec![0x5A; LEN]).unwrap();
    drop(file);
    let result = delete(&path, During::default());
    assert_eq!(result.status, RootStatus::Overwritten, "{result:?}");
    assert_eq!(result.bytes_overwritten, 4096 + LEN as u64);
}

/// Making it writable must not count against the in-place answer.
#[test]
fn a_read_only_file_is_overwritten() {
    let (_dir, path) = target(LEN);
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();
    let result = delete(&path, During::default());
    assert_eq!(result.status, RootStatus::Overwritten, "{result:?}");
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    /// Needs `scripts/storage-images.sh`, which sets `KNOCKKNOCK_IMAGES`.
    #[test]
    #[ignore = "needs scripts/storage-images.sh"]
    fn an_xfs_reflink_copy_is_not_overwritten() {
        let images =
            std::env::var_os("KNOCKKNOCK_IMAGES").expect("run scripts/storage-images.sh first");
        let dir = tempfile::tempdir_in(Path::new(&images).join("xfs")).unwrap();
        let (original, clone) = (dir.path().join("original"), dir.path().join("clone"));
        fs::write(&original, vec![0x5A; LEN]).unwrap();
        let copy = std::process::Command::new("cp")
            .arg("--reflink=always")
            .arg(&original)
            .arg(&clone)
            .status()
            .unwrap();
        assert!(copy.success());
        let result = delete(&original, During::default());
        assert_recoverable(&result, RecoverableReason::SharedExtents);
    }
}

#[cfg(windows)]
mod ntfs {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::LockFile;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    fn run_tool(program: &str, args: &[&str], path: &Path) {
        let output = std::process::Command::new(program)
            .args(args)
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn case(content: usize, prepare: impl FnOnce(&Path), reason: RecoverableReason) {
        let (_dir, path) = target(content);
        prepare(&path);
        assert_recoverable(&delete(&path, During::default()), reason);
    }

    #[test]
    fn a_wof_compressed_file_is_compressed() {
        case(
            LEN,
            |path| run_tool("compact", &["/c", "/exe:lzx"], path),
            RecoverableReason::Compressed,
        );
    }

    #[test]
    fn a_compressed_file_is_compressed() {
        case(
            LEN,
            |path| run_tool("compact", &["/c"], path),
            RecoverableReason::Compressed,
        );
    }

    #[test]
    fn a_sparse_file_is_sparse() {
        case(
            LEN,
            |path| run_tool("fsutil", &["sparse", "setflag"], path),
            RecoverableReason::Sparse,
        );
    }

    #[test]
    fn a_file_in_the_mft_record_is_stored_in_metadata() {
        case(100, |_| {}, RecoverableReason::StoredInMetadata);
    }

    fn mark_reparse(path: &Path) {
        let file = File::options().write(true).open(path).unwrap();
        // REPARSE_GUID_DATA_BUFFER without data: tag, two lengths, GUID.
        let mut input = [0u8; 24];
        input[0..4].copy_from_slice(&0x0000_0042u32.to_le_bytes());
        input[8..].copy_from_slice(&[0x5A; 16]);
        let mut returned = 0u32;
        // SAFETY: the input is readable for its length, there is no output
        // and the call is synchronous.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as HANDLE,
                FSCTL_SET_REPARSE_POINT,
                input.as_ptr().cast(),
                input.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    }

    /// A reparse point that is no link, as deduplication and cloud providers
    /// leave it. Another vendor's tag needs no privilege.
    #[test]
    fn a_reparse_file_that_is_no_link_is_never_overwritten() {
        let (_dir, path) = target(LEN);
        mark_reparse(&path);
        let result = delete(&path, During::default());
        assert_recoverable(&result, RecoverableReason::AllocationUnknown);
        assert_eq!(result.bytes_overwritten, 0, "{result:?}");
        assert!(!path.exists());
    }

    #[test]
    fn a_reparse_file_in_a_folder_is_unlinked_and_may_be_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("marked");
        fs::write(&path, vec![0x5A; LEN]).unwrap();
        mark_reparse(&path);
        let result = delete_root(&folder, TargetKind::Directory, During::default());
        assert_recoverable(&result, RecoverableReason::AllocationUnknown);
        assert_eq!(result.bytes_overwritten, 0, "{result:?}");
        assert!(!folder.exists());
    }

    /// A locked range makes the pass fail part of the way through.
    #[test]
    fn a_failed_pass_is_never_overwritten() {
        let (_dir, path) = target(4 * LEN);
        let lock = File::open(&path).unwrap();
        // SAFETY: the handle is open; the range is inside the file.
        let locked = unsafe {
            LockFile(
                lock.as_raw_handle() as HANDLE,
                2 * LEN as u32,
                0,
                LEN as u32,
                0,
            )
        };
        assert_ne!(locked, 0, "{}", std::io::Error::last_os_error());
        let result = delete(&path, During::default());
        assert_ne!(result.status, RootStatus::Overwritten, "{result:?}");
        assert_eq!(result.files_overwritten, 0, "{result:?}");
    }

    fn folder_with_stream(stream: &str, content: usize) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), vec![0x5A; LEN]).unwrap();
        let name = format!("{}:{stream}", folder.display());
        fs::write(name, vec![0x5A; content]).unwrap();
        (dir, folder)
    }

    #[test]
    fn a_folder_with_a_large_stream_is_overwritten() {
        let (_dir, folder) = folder_with_stream("large", LEN);
        let result = delete_root(&folder, TargetKind::Directory, During::default());
        assert_eq!(result.status, RootStatus::Overwritten, "{result:?}");
        assert!(!folder.exists());
    }

    #[test]
    fn a_folder_stream_in_the_mft_record_is_stored_in_metadata() {
        let (_dir, folder) = folder_with_stream("small", 100);
        let result = delete_root(&folder, TargetKind::Directory, During::default());
        assert_recoverable(&result, RecoverableReason::StoredInMetadata);
        assert!(!folder.exists());
    }

    #[test]
    fn a_file_with_a_large_stream_is_overwritten() {
        let (_dir, path) = target(LEN);
        fs::write(format!("{}:large", path.display()), vec![0x5A; LEN]).unwrap();
        let result = delete(&path, During::default());
        assert_eq!(result.status, RootStatus::Overwritten, "{result:?}");
        assert_eq!(result.bytes_overwritten, 2 * LEN as u64);
    }

    #[test]
    fn a_stream_added_during_the_run_is_not_overwritten() {
        let (_dir, path) = target(LEN);
        let added = format!("{}:late", path.display());
        let during = During::default();
        *during.at_progress.lock().unwrap() =
            Some(Box::new(move || fs::write(added, b"late data").unwrap()));
        let result = delete(&path, during);
        assert_recoverable(&result, RecoverableReason::OverwriteIncomplete);
    }
}
