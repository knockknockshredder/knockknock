//! One result for a chosen item that several passes looked at, and one for each
//! of its files. Nothing here turns a failure into a success: a failure goes
//! only where a later pass, which looked at the same thing, found it done.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::root_execution::types::{BatchRootResult, ExecuteRootRequest};
use knockknock_engine::shredder::types::ShredResult;
use knockknock_engine::shredder::{FileStep, ProgressReporter};

use super::{
    add_up, blank, FileFailureDto, FileOutcome, RecoverableReason, RootResultDto, RootStatus,
    WriteCheckOutcome,
};
use crate::core::scan::FailureReason;

/// What each pass reported, in the order they ran.
pub(super) struct Passes {
    /// The helper, one result for each file it was given.
    pub files: BatchRootResult,
    /// The normal run.
    pub first: Option<BatchRootResult>,
    /// The helper, one result for each folder it was given.
    pub folders: BatchRootResult,
    /// The normal run again, over what was left.
    pub second: Option<BatchRootResult>,
}

/// What the passes found out beyond their results.
pub(super) struct Known {
    /// The folders the helper was given.
    pub folder_items: HashSet<PathBuf>,
    /// What the helper gave no believed answer for.
    pub unanswered: HashSet<PathBuf>,
    /// The files some pass reported as deleted.
    pub deleted: HashMap<PathBuf, FileOutcome>,
    /// The failures of these paths count as files.
    pub failed_files: HashSet<PathBuf>,
}

/// One result for each of `roots`.
pub(super) fn merge(
    roots: &[ExecuteRootRequest],
    passes: Passes,
    known: &Known,
) -> BatchRootResult {
    let Passes {
        files,
        first,
        folders,
        second,
    } = passes;
    let run_id = match first.as_ref().or(second.as_ref()) {
        Some(batch) => batch.run_id.clone(),
        None => files.run_id.clone(),
    };
    let mut helper: HashMap<String, Vec<RootResultDto>> = HashMap::new();
    for result in files.roots.into_iter().chain(folders.roots) {
        let of_root = helper.entry(result.target_id.clone()).or_default();
        of_root.push(result);
    }
    let by_id = |batch: Option<BatchRootResult>| -> HashMap<String, RootResultDto> {
        let results = batch.into_iter().flat_map(|batch| batch.roots);
        results
            .map(|result| (result.target_id.clone(), result))
            .collect()
    };
    let mut first = by_id(first);
    let mut second = by_id(second);
    let roots = roots
        .iter()
        .map(|root| {
            let id = &root.target_id;
            let helper = helper.remove(id).unwrap_or_default();
            one(root, first.remove(id), second.remove(id), helper, known)
        })
        .collect();
    BatchRootResult { run_id, roots }
}

fn one(
    root: &ExecuteRootRequest,
    first: Option<RootResultDto>,
    second: Option<RootResultDto>,
    helper: Vec<RootResultDto>,
    known: &Known,
) -> RootResultDto {
    let path = Path::new(&root.path);
    let removed_by_helper: HashSet<&Path> = helper
        .iter()
        .filter(|result| result.root_removed)
        .map(|result| Path::new(&result.requested_path))
        .collect();
    // What the last normal pass says, and what it did not get to.
    let looked_again = second.is_some();
    let (carried, carried_files) = match (&first, &second) {
        (Some(first), Some(second)) => {
            let (result, files) = carried(first, second, known);
            (Some(result), files)
        }
        _ => (None, 0),
    };
    let last = carried.as_ref().or(second.as_ref()).or(first.as_ref());
    let last_status = last.map(|result| result.status);
    let last_not_started = last.map(|result| result.files_not_started);
    let root_removed_by_helper = removed_by_helper.contains(path);
    let root_removed = root_removed_by_helper
        || first
            .iter()
            .chain(&second)
            .any(|result| result.root_removed);
    // A Stop can keep the last pass from looking again. Without it, only the
    // removed item itself shows that nothing keeps its folders any more.
    let settled = looked_again || root_removed;
    let Failures {
        lines,
        files,
        added_and_there,
    } = failures(last, settled, &helper, &removed_by_helper, known);
    let helper_not_started = helper.iter().map(|result| result.files_not_started).sum();

    let mut total = blank(
        &root.target_id,
        &root.path,
        RootStatus::Overwritten,
        root.kind,
    );
    add_up(&mut total, first.into_iter().chain(second).chain(helper));
    // A file without an answer is not counted as deleted, also when a normal
    // pass deleted it.
    for item in known
        .unanswered
        .iter()
        .filter(|item| item.starts_with(path))
    {
        let count = match known.deleted.get(item) {
            Some(FileOutcome::Overwritten) => &mut total.files_overwritten,
            Some(FileOutcome::MayBeRecoverable) => &mut total.files_may_be_recoverable,
            _ => continue,
        };
        *count = count.saturating_sub(1);
    }
    total.files_failed = files;
    // A stopped pass counts every file it left, also one that had failed
    // before and is listed as that.
    total.files_not_started = match last_not_started {
        Some(left) => left.saturating_sub(carried_files + added_and_there),
        None => helper_not_started,
    };
    total.failures = lines;
    total.root_removed = root_removed;

    let recoverable = total.files_may_be_recoverable > 0
        || !total.recoverable_reasons.is_empty()
        || matches!(
            total.write_check,
            WriteCheckOutcome::Failed | WriteCheckOutcome::PassedCached
        );
    let content = if recoverable {
        RootStatus::MayBeRecoverable
    } else {
        RootStatus::Overwritten
    };
    total.status = if !total.failures.is_empty() || total.files_failed > 0 {
        RootStatus::Failed
    } else {
        match last_status {
            // The helper removed the item itself after the normal pass failed
            // on it, so that pass no longer says how it ended.
            Some(_) if !looked_again && root_removed_by_helper => {
                if total.files_not_started > 0 {
                    RootStatus::NotStarted
                } else {
                    content
                }
            }
            Some(status) => status.max(content),
            // Only the helper had it, and neither removed it nor said why.
            None if total.files_not_started > 0 || !root_removed => RootStatus::NotStarted,
            None => content,
        }
    };
    total
}

/// `later` with the failures of `earlier` that it says nothing about, and how
/// many files those are. A pass that was stopped, or could not open a folder,
/// did not look at them again: they stay unless the entry is deleted or gone.
fn carried(earlier: &RootResultDto, later: &RootResultDto, known: &Known) -> (RootResultDto, u64) {
    let mut result = later.clone();
    let mut files = 0;
    if !later.root_removed {
        let named: HashSet<&str> = later
            .failures
            .iter()
            .map(|failure| failure.path.as_str())
            .collect();
        for failure in &earlier.failures {
            let path = Path::new(&failure.path);
            if named.contains(failure.path.as_str())
                || known.deleted.contains_key(path)
                || gone(path)
            {
                continue;
            }
            result.failures.push(failure.clone());
            files += u64::from(known.failed_files.contains(path));
        }
    }
    result.files_failed += files;
    (result, files)
}

/// What is still failed.
struct Failures {
    /// One for each path.
    lines: Vec<FileFailureDto>,
    /// How many files that is.
    files: u64,
    /// The files among them that only the helper listed and that are there.
    added_and_there: u64,
}

fn failures(
    last: Option<&RootResultDto>,
    settled: bool,
    helper: &[RootResultDto],
    removed_by_helper: &HashSet<&Path>,
    known: &Known,
) -> Failures {
    let last_failures = last.map_or(&[][..], |result| &result.failures);
    let last_removed_root = last.is_some_and(|result| result.root_removed);
    let names = |path: &Path| {
        last_failures
            .iter()
            .any(|failure| Path::new(&failure.path) == path)
    };
    let mut failures: Vec<FileFailureDto> = last_failures
        .iter()
        .filter(|failure| {
            let path = Path::new(&failure.path);
            // Without an answer, what the helper says stands. And a folder it
            // removed after the last pass is no reason any more, unless it is
            // all there is to say about an item that stays.
            let removed = known.folder_items.contains(path) && removed_by_helper.contains(path);
            !known.unanswered.contains(path) && !(settled && removed)
        })
        .cloned()
        .collect();
    let mut files_failed = last.map_or(0, |result| result.files_failed);
    let mut added_and_there = 0;
    for result in helper {
        let item = Path::new(&result.requested_path);
        let folder = known.folder_items.contains(item);
        let silent = known.unanswered.contains(item);
        for failure in &result.failures {
            // The item, or the name it was given before it was to be removed.
            let failed = Path::new(&failure.path);
            let superseded = if silent {
                folder && last_removed_root
            } else if folder {
                names(item)
                    || last_removed_root
                    || (failure.reason == FailureReason::NotFound && gone(item))
            } else {
                names(item) || names(failed) || known.deleted.contains_key(item)
            };
            if superseded {
                continue;
            }
            failures.push(failure.clone());
            // The normal pass may have failed on it too, and then has counted
            // it already.
            if !folder && !names(item) {
                files_failed += 1;
                added_and_there += u64::from(!gone(failed));
            }
        }
    }
    Failures {
        lines: failures,
        files: files_failed,
        added_and_there,
    }
}

fn gone(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

/// Passes on what the passes report, but for failed files, which wait until the
/// last pass has had its say.
pub(super) struct Held {
    progress: Arc<dyn ProgressReporter>,
    files: Mutex<Files>,
}

type Failed = (Option<RecoverableReason>, Option<FailureReason>);

#[derive(Default)]
struct Files {
    failed: BTreeMap<PathBuf, Failed>,
    deleted: HashMap<PathBuf, FileOutcome>,
    unanswered: HashSet<PathBuf>,
}

impl Held {
    pub fn new(progress: Arc<dyn ProgressReporter>) -> Self {
        Self {
            progress,
            files: Mutex::default(),
        }
    }

    fn files(&self) -> MutexGuard<'_, Files> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// These stay failed, whatever a later pass reports.
    pub fn unanswered(&self, paths: &[PathBuf]) {
        self.files().unanswered.extend(paths.iter().cloned());
    }

    pub fn deleted(&self) -> HashMap<PathBuf, FileOutcome> {
        self.files().deleted.clone()
    }

    pub fn failed(&self) -> HashSet<PathBuf> {
        self.files().failed.keys().cloned().collect()
    }

    /// Report the files that are still failed.
    pub fn flush(&self) {
        let failed = std::mem::take(&mut self.files().failed);
        for (path, (recoverable, failure)) in failed {
            self.progress
                .on_file_result(&path, FileOutcome::Failed, recoverable, failure);
        }
    }
}

impl ProgressReporter for Held {
    fn on_file_start(&self, path: &Path, file_size: u64) {
        self.progress.on_file_start(path, file_size);
    }

    fn on_step(&self, path: &Path, step: FileStep<'_>) {
        self.progress.on_step(path, step);
    }

    fn on_pass_start(&self, pass: u32, total_passes: u32) {
        self.progress.on_pass_start(pass, total_passes);
    }

    fn on_progress(&self, bytes_written: u64, total: u64) {
        self.progress.on_progress(bytes_written, total);
    }

    fn on_pass_complete(&self, pass: u32, total_passes: u32) {
        self.progress.on_pass_complete(pass, total_passes);
    }

    fn on_file_complete(&self, path: &Path, result: &ShredResult, total_passes: u32) {
        self.progress.on_file_complete(path, result, total_passes);
    }

    fn on_file_result(
        &self,
        path: &Path,
        outcome: FileOutcome,
        recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    ) {
        {
            let mut files = self.files();
            if outcome == FileOutcome::Failed {
                let line = (recoverable, failure);
                files.failed.insert(path.to_path_buf(), line);
                return;
            }
            files.deleted.insert(path.to_path_buf(), outcome);
            if files.unanswered.contains(path) {
                return;
            }
            files.failed.remove(path);
        }
        self.progress
            .on_file_result(path, outcome, recoverable, failure);
    }

    fn on_error(&self, path: &Path, error: &ShredError) {
        self.progress.on_error(path, error);
    }

    fn on_warning(&self, path: &Path, message: &str) {
        self.progress.on_warning(path, message);
    }
}
