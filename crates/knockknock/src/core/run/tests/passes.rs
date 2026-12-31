//! What becomes of the failures of an earlier pass when a later one did not get
//! to them, as after a Stop.

use super::super::merge::{merge, Known, Passes};
use super::*;
use crate::core::scan::FailureReason;

/// A chosen folder with files that are still there.
struct Left {
    folder: tempfile::TempDir,
    root: ExecuteRootRequest,
}

impl Left {
    fn with(files: &[&str]) -> Self {
        let folder = temp_dir();
        for name in files {
            fs::write(folder.path().join(name), b"content").unwrap();
        }
        let root = ExecuteRootRequest {
            target_id: "chosen".to_owned(),
            path: folder.path().to_string_lossy().into_owned(),
            kind: TargetKind::Directory,
        };
        Self { folder, root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// A pass over the chosen folder that failed on these.
    fn pass(&self, status: RootStatus, failed: &[&Path], files_failed: u64) -> RootResultDto {
        let failures = failed
            .iter()
            .map(|path| FileFailureDto {
                path: path.to_string_lossy().into_owned(),
                reason: FailureReason::PermissionDenied,
                content_overwritten: false,
                detail: "held".to_owned(),
            })
            .collect();
        RootResultDto {
            failures,
            files_failed,
            ..blank("chosen", &self.root.path, status, TargetKind::Directory)
        }
    }

    fn merged(
        &self,
        helper_files: Vec<RootResultDto>,
        first: RootResultDto,
        second: Option<RootResultDto>,
        known: Known,
    ) -> RootResultDto {
        let batch = |roots| BatchRootResult {
            run_id: "run".to_owned(),
            roots,
        };
        let passes = Passes {
            files: batch(helper_files),
            first: Some(batch(vec![first])),
            folders: batch(Vec::new()),
            second: second.map(|result| batch(vec![result])),
        };
        let mut merged = merge(std::slice::from_ref(&self.root), passes, &known);
        merged.roots.remove(0)
    }
}

/// What the passes found out: the files some pass failed on and those deleted.
fn known(failed: &[&Path], deleted: &[&Path]) -> Known {
    Known {
        folder_items: Default::default(),
        unanswered: Default::default(),
        deleted: deleted
            .iter()
            .map(|path| (path.to_path_buf(), FileOutcome::Overwritten))
            .collect(),
        failed_files: failed.iter().map(|path| path.to_path_buf()).collect(),
    }
}

fn failed(result: &RootResultDto) -> Vec<PathBuf> {
    let paths = result.failures.iter();
    paths.map(|failure| PathBuf::from(&failure.path)).collect()
}

#[test]
fn a_pass_stopped_before_it_got_to_a_failed_file_does_not_drop_the_failure() {
    let left = Left::with(&["a", "b"]);
    let (a, b) = (left.path("a"), left.path("b"));
    let first = left.pass(RootStatus::Failed, &[&a, &b], 2);
    let mut second = left.pass(RootStatus::NotStarted, &[], 0);
    second.files_not_started = 2;

    let result = left.merged(Vec::new(), first, Some(second), known(&[&a, &b], &[]));

    assert_eq!(result.status, RootStatus::Failed, "{result:?}");
    assert_eq!(failed(&result), [a, b]);
    assert_eq!(result.files_failed, 2);
}

#[test]
fn a_later_pass_that_cannot_open_the_chosen_folder_keeps_what_failed_in_it() {
    let left = Left::with(&["a"]);
    let (a, root) = (left.path("a"), PathBuf::from(&left.root.path));
    let first = left.pass(RootStatus::Failed, &[&a], 1);
    let second = left.pass(RootStatus::Failed, &[&root], 0);

    let result = left.merged(Vec::new(), first, Some(second), known(&[&a], &[]));

    assert_eq!(failed(&result), [root, a]);
    assert_eq!(result.files_failed, 1);
}

#[test]
fn a_failure_goes_once_the_entry_is_deleted_or_gone_and_is_listed_once() {
    let left = Left::with(&["deleted", "again"]);
    let (deleted, again, gone) = (
        left.path("deleted"),
        left.path("again"),
        left.path("removed-folder"),
    );
    let first = left.pass(RootStatus::Failed, &[&deleted, &again, &gone], 2);
    let second = left.pass(RootStatus::Failed, &[&again], 1);
    let known = known(&[&deleted, &again], &[&deleted]);

    let result = left.merged(Vec::new(), first, Some(second), known);

    assert_eq!(failed(&result), [again]);
    assert_eq!(result.files_failed, 1);
}

#[test]
fn a_failed_file_a_stopped_pass_did_not_reach_is_not_counted_as_not_started_too() {
    let left = Left::with(&["helper", "normal", "waiting"]);
    let (helper, normal) = (left.path("helper"), left.path("normal"));
    // The helper failed on one file, the first normal pass on another, and the
    // Stop came before the last pass got to either.
    let mut of_helper = left.pass(RootStatus::Failed, &[&helper], 1);
    of_helper.requested_path = helper.to_string_lossy().into_owned();
    of_helper.kind = TargetKind::File;
    let first = left.pass(RootStatus::Failed, &[&normal], 1);
    let mut second = left.pass(RootStatus::NotStarted, &[], 0);
    second.files_not_started = 3;
    let known = known(&[&helper, &normal], &[]);

    let result = left.merged(vec![of_helper], first, Some(second), known);

    assert_eq!(result.files_failed, 2, "{result:?}");
    assert_eq!(result.files_not_started, 1, "{result:?}");
}

/// The helper's failure can name the file by the name it was given.
#[test]
fn a_renamed_file_the_helper_and_a_normal_pass_failed_on_is_listed_once() {
    let renamed = ".knockknock-000000000000000000000000000000ab";
    let left = Left::with(&[renamed]);
    let (item, renamed) = (left.path("a"), left.path(renamed));
    let mut of_helper = left.pass(RootStatus::Failed, &[&renamed], 1);
    of_helper.requested_path = item.to_string_lossy().into_owned();
    of_helper.kind = TargetKind::File;
    let first = left.pass(RootStatus::Failed, &[&renamed], 1);

    let result = left.merged(vec![of_helper.clone()], first, None, known(&[&item], &[]));

    assert_eq!(failed(&result), std::slice::from_ref(&renamed));
    assert_eq!(result.files_failed, 1, "{result:?}");

    // A normal pass stopped before it got there counts it as left.
    let mut stopped = left.pass(RootStatus::NotStarted, &[], 0);
    stopped.files_not_started = 1;
    let result = left.merged(vec![of_helper], stopped, None, known(&[&item], &[]));
    assert_eq!(
        (result.files_failed, result.files_not_started),
        (1, 0),
        "{result:?}"
    );
}
