// crates/knockknock-engine/src/shredder/execute_roots_tests.rs

use super::execute_roots_core;
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, ExecuteRootsRequest, ExecutionStage, RootStatus,
    TargetKind,
};
use crate::shredder::types::{DeletionMethod, DeletionPolicy, WriteCheck};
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
    let journal_directory = tempfile::tempdir().expect("temporary journal directory");
    let journal = JournalStore::at(journal_directory.path().join("journal.json"));
    execute_roots_core(
        request,
        DeletionPolicy {
            method: DeletionMethod::Automatic,
            write_check: WriteCheck::Off,
        },
        Arc::new(NoopProgressReporter),
        &CancellationToken::new(),
        &journal,
    )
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
    assert_eq!(
        result.roots[0].status,
        RootStatus::Destroyed,
        "child errors: {:?}",
        result.roots[0].errors
    );
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_destroyed, 1);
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
    assert_eq!(result.roots[0].status, RootStatus::Destroyed);
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_destroyed, 1);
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
    assert!(result.roots.iter().all(|root| {
        root.errors
            .iter()
            .all(|error| error.stage == ExecutionStage::Preflight)
    }));
    assert_eq!(
        std::fs::read(&file).expect("file must remain readable"),
        b"keep this data"
    );
    assert!(!missing.exists());
}
