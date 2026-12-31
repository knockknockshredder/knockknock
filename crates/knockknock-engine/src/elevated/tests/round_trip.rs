//! App side and helper together, over in-memory pipes.

use super::{by_id, item, pipe, quiet, request, PipeReader, PipeWriter, Sandbox};
use crate::elevated::serve::{serve, serve_with};
use crate::elevated::{HelperRequest, HelperSession, Prepared};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::policy::ProtectedLocations;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::traits::{FileStep, ProgressReporter};
use crate::shredder::types::{
    BatchRootResult, FailureReason, FileOutcome, RecoverableReason, RootResultDto, RootStatus,
    ShredResult,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(super) type Session = HelperSession<PipeReader, PipeWriter>;

/// A helper with the real detection of this computer.
fn connect(request: HelperRequest) -> Session {
    connect_prepared(Prepared::new(request).unwrap())
}

pub(super) fn connect_prepared(prepared: Prepared) -> Session {
    connect_for(prepared, None)
}

/// A helper that was started for `user`, as pkexec tells it.
pub(super) fn connect_for(prepared: Prepared, user: Option<u32>) -> Session {
    let expected = prepared.digest;
    let (helper_reads, app_writes) = pipe();
    let (app_reads, helper_writes) = pipe();
    std::thread::spawn(move || serve(helper_reads, helper_writes, &expected, user));
    HelperSession::connect(prepared, app_reads, app_writes)
}

/// A helper whose system folders are `system`.
fn connect_protected(request: HelperRequest, system: PathBuf) -> Session {
    let prepared = Prepared::new(request).unwrap();
    let expected = prepared.digest;
    let (helper_reads, app_writes) = pipe();
    let (app_reads, helper_writes) = pipe();
    std::thread::spawn(move || {
        serve_with(helper_reads, helper_writes, &expected, |homes, folders| {
            ProtectedLocations {
                system: vec![system],
                ..ProtectedLocations::default()
            }
            .with_kept(homes, folders)
        })
    });
    HelperSession::connect(prepared, app_reads, app_writes)
}

/// A helper whose mount table lists `mounted`, for items chosen as `chosen`.
fn connect_mounted(items: &[&Path], chosen: &Path, mounted: PathBuf) -> Session {
    let request = request(items.iter().map(|path| item(path)).collect());
    let ids: Vec<String> = request
        .items
        .iter()
        .map(|item| item.target_id.clone())
        .collect();
    let chosen = ids.iter().map(|id| (id.as_str(), chosen)).collect();
    let prepared = Prepared::within(request, &chosen).unwrap();
    let expected = prepared.digest;
    let (helper_reads, app_writes) = pipe();
    let (app_reads, helper_writes) = pipe();
    std::thread::spawn(move || {
        serve_with(helper_reads, helper_writes, &expected, |homes, folders| {
            ProtectedLocations {
                mount_roots: vec![mounted],
                ..ProtectedLocations::default()
            }
            .with_kept(homes, folders)
        })
    });
    HelperSession::connect(prepared, app_reads, app_writes)
}

#[test]
fn nothing_behind_a_mount_inside_the_chosen_folder_is_deleted() {
    let sandbox = Sandbox::new();
    let chosen = sandbox.folder("chosen");
    let mounted = sandbox.folder("chosen/mounted");
    let inner = sandbox.folder("chosen/mounted/inner");
    let at_the_top = sandbox.file("chosen/mounted/at-the-top");
    let deeper = sandbox.file("chosen/mounted/inner/deeper");
    let empty = sandbox.folder("chosen/mounted/empty");
    let beside = sandbox.file("chosen/beside");
    let items = [&at_the_top, &deeper, &empty, &beside].map(PathBuf::as_path);
    let mut session = connect_mounted(&items, &chosen, mounted.clone());

    let files = delete_files(&mut session, &sandbox.journal);
    let folders = delete_folders(&mut session, &sandbox.journal);

    for id in ["at-the-top", "deeper"] {
        refused(by_id(&files, id), FailureReason::ProtectedMountRoot);
    }
    refused(by_id(&folders, "empty"), FailureReason::ProtectedMountRoot);
    assert!(by_id(&files, "beside").root_removed, "{files:?}");
    assert!(at_the_top.exists() && deeper.exists() && empty.exists() && inner.exists());
    assert!(!beside.exists());
}

/// A mount the user chose, or that lies above it, stops nothing.
#[test]
fn a_chosen_folder_that_is_a_mount_is_emptied() {
    let sandbox = Sandbox::new();
    let chosen = sandbox.folder("chosen");
    sandbox.folder("chosen/sub");
    let file = sandbox.file("chosen/sub/file");
    let mut session = connect_mounted(&[&file], &chosen, chosen.clone());

    let files = delete_files(&mut session, &sandbox.journal);

    assert!(files.roots[0].root_removed, "{files:?}");
    assert!(!file.exists());
}

fn delete_files(session: &mut Session, journal: &JournalStore) -> BatchRootResult {
    let (progress, cancel) = quiet();
    session.delete_files(journal, &progress, &cancel)
}

fn delete_folders(session: &mut Session, journal: &JournalStore) -> BatchRootResult {
    let (progress, cancel) = quiet();
    session.delete_folders(journal, &progress, &cancel)
}

fn refused(result: &RootResultDto, reason: FailureReason) {
    assert_eq!(result.status, RootStatus::Failed, "{result:?}");
    assert_eq!(result.failures[0].reason, reason, "{result:?}");
    assert!(!result.root_removed);
}

#[test]
fn files_then_emptied_folders_are_deleted_and_neighbours_stay() {
    let sandbox = Sandbox::new();
    let outer = sandbox.folder("outer");
    let inner = sandbox.folder("outer/inner");
    let first = sandbox.file("outer/inner/first");
    let second = sandbox.file("second");
    let neighbour = sandbox.file("neighbour");
    // The outer folder is listed first: the inner one still goes first.
    let items = [&outer, &inner, &first, &second].map(|path| item(path));
    let mut session = connect(request(items.to_vec()));

    let files = delete_files(&mut session, &sandbox.journal);
    assert_eq!(files.roots.len(), 2);
    for id in ["first", "second"] {
        let result = by_id(&files, id);
        assert!(result.root_removed, "{result:?}");
        assert!(result.status <= RootStatus::MayBeRecoverable, "{result:?}");
        assert_eq!(
            result.files_overwritten + result.files_may_be_recoverable,
            1
        );
        assert!(result.bytes_overwritten > 0);
    }
    assert!(!first.exists() && !second.exists() && outer.exists());

    let folders = delete_folders(&mut session, &sandbox.journal);
    assert_eq!(folders.roots.len(), 2);
    for id in ["outer", "inner"] {
        assert!(by_id(&folders, id).root_removed, "{folders:?}");
    }
    assert!(!outer.exists());
    assert_eq!(std::fs::read(&neighbour).unwrap(), b"secret content");
    assert_eq!(sandbox.records(), 0);
}

/// The app deletes the folders it may delete itself between the two batches.
#[test]
fn a_waiting_helper_keeps_no_folder_open() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("folder");
    let file = sandbox.file("folder/file");
    let mut session = connect(request(vec![item(&file)]));
    let files = delete_files(&mut session, &sandbox.journal);
    assert!(files.roots[0].root_removed, "{files:?}");
    std::fs::rename(&folder, sandbox.path("renamed")).unwrap();
    std::fs::remove_dir(sandbox.path("renamed")).unwrap();
    assert!(!sandbox.path("renamed").exists());
}

#[test]
fn a_folder_with_something_in_it_is_left_as_it_was() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("folder");
    let kept = sandbox.file("folder/kept");
    let mut session = connect(request(vec![item(&folder)]));
    let result = delete_folders(&mut session, &sandbox.journal);
    refused(&result.roots[0], FailureReason::FolderNotEmpty);
    assert_eq!(std::fs::read(&kept).unwrap(), b"secret content");
}

#[test]
fn an_item_replaced_after_the_review_is_refused() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("file");
    let folder = sandbox.folder("folder");
    let items = vec![item(&file), item(&folder)];
    // The reviewed ones still exist, so their numbers are not used again.
    std::fs::rename(&file, sandbox.path("moved")).unwrap();
    std::fs::rename(&folder, sandbox.path("moved-folder")).unwrap();
    let file = sandbox.file("file");
    sandbox.folder("folder");

    let mut session = connect(request(items));
    let files = delete_files(&mut session, &sandbox.journal);
    refused(&files.roots[0], FailureReason::Changed);
    let folders = delete_folders(&mut session, &sandbox.journal);
    refused(&folders.roots[0], FailureReason::Changed);
    assert_eq!(std::fs::read(&file).unwrap(), b"secret content");
    assert_eq!(
        std::fs::read(sandbox.path("moved")).unwrap(),
        b"secret content"
    );
    assert!(sandbox.path("folder").exists());
    assert_eq!(sandbox.records(), 0);
}

#[cfg(unix)]
#[test]
fn a_link_swapped_in_for_a_file_is_never_followed() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("file");
    let target = sandbox.file("target");
    let items = vec![item(&file)];
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&target, &file).unwrap();
    let mut session = connect(request(items));
    let result = delete_files(&mut session, &sandbox.journal);
    assert_eq!(result.roots[0].status, RootStatus::Failed);
    assert!(!result.roots[0].root_removed);
    assert_eq!(std::fs::read(&target).unwrap(), b"secret content");
    assert!(std::fs::symlink_metadata(&file).is_ok());
}

/// A junction needs no privilege, unlike a symbolic link.
#[cfg(windows)]
#[test]
fn a_junction_swapped_in_on_the_way_is_never_followed() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("folder");
    let file = sandbox.file("folder/file");
    let items = vec![item(&file)];
    let elsewhere = sandbox.path("elsewhere");
    std::fs::rename(&folder, &elsewhere).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&folder, &elsewhere])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let mut session = connect(request(items));
    let result = delete_files(&mut session, &sandbox.journal);
    refused(&result.roots[0], FailureReason::Link);
    assert_eq!(
        std::fs::read(elsewhere.join("file")).unwrap(),
        b"secret content"
    );
}

#[test]
fn what_the_helper_protects_stays_whatever_the_request_adds() {
    let sandbox = Sandbox::new();
    let system = sandbox.folder("system");
    sandbox.folder("system/home");
    let inside = sandbox.file("system/home/inside");
    let mut claimed = request(vec![item(&inside)]);
    // A home named by the app must not open the system folder around it.
    claimed.homes.push(sandbox.path("system/home"));
    let mut session = connect_protected(claimed, system);
    let result = delete_files(&mut session, &sandbox.journal);
    refused(&result.roots[0], FailureReason::ProtectedSystem);
    assert_eq!(std::fs::read(&inside).unwrap(), b"secret content");
}

#[test]
fn locations_the_app_adds_are_protected_too() {
    let sandbox = Sandbox::new();
    sandbox.folder("data");
    let home = sandbox.folder("home");
    let program = sandbox.file("data/store");
    let outside = sandbox.file("outside");
    let mut added = request(vec![item(&home), item(&program), item(&outside)]);
    added.homes.push(home.clone());
    added.folders.push(sandbox.path("data"));
    let mut session = connect(added);
    let files = delete_files(&mut session, &sandbox.journal);
    refused(by_id(&files, "store"), FailureReason::AppFolder);
    assert!(by_id(&files, "outside").root_removed);
    let folders = delete_folders(&mut session, &sandbox.journal);
    refused(&folders.roots[0], FailureReason::ProtectedHome);
    assert!(home.exists() && program.exists());
}

#[test]
fn a_record_the_app_cannot_store_leaves_the_file_untouched() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("file");
    // A folder where the journal belongs cannot be read or replaced.
    let journal = JournalStore::at(sandbox.folder("journal-folder"));
    let mut session = connect(request(vec![item(&file)]));
    let result = delete_files(&mut session, &journal);
    assert_eq!(result.roots[0].status, RootStatus::Failed, "{result:?}");
    assert!(!result.roots[0].root_removed);
    assert_eq!(std::fs::read(&file).unwrap(), b"secret content");
}

/// Keeps what the app is told, and can press Stop.
#[derive(Default)]
struct Watch {
    steps: Mutex<Vec<String>>,
    results: Mutex<Vec<(PathBuf, FileOutcome)>>,
    stop_at_first_step: Option<CancellationToken>,
}

impl ProgressReporter for Watch {
    fn on_file_start(&self, _path: &Path, _file_size: u64) {}
    fn on_step(&self, _path: &Path, step: FileStep<'_>) {
        if let Some(cancel) = &self.stop_at_first_step {
            cancel.cancel();
        }
        let name = format!("{step:?}");
        let name = name.split([' ', '{']).next().unwrap_or_default();
        self.steps.lock().unwrap().push(name.to_string());
    }
    fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
    fn on_progress(&self, _bytes_written: u64, _total: u64) {}
    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}
    fn on_file_result(
        &self,
        path: &Path,
        outcome: FileOutcome,
        _recoverable: Option<RecoverableReason>,
        _failure: Option<FailureReason>,
    ) {
        self.results
            .lock()
            .unwrap()
            .push((path.to_path_buf(), outcome));
    }
    fn on_error(&self, _path: &Path, _error: &crate::shredder::ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}

#[test]
fn progress_reaches_the_app() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("file");
    let watch = Watch::default();
    let mut session = connect(request(vec![item(&file)]));
    session.delete_files(&sandbox.journal, &watch, &CancellationToken::new());
    let steps = watch.steps.lock().unwrap();
    for step in ["Overwrite", "Rename", "Remove"] {
        assert!(steps.iter().any(|seen| seen == step), "{steps:?}");
    }
    let results = watch.results.lock().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, file);
    assert_ne!(results[0].1, FileOutcome::Failed);
}

#[test]
fn stop_finishes_the_current_file_and_starts_no_other() {
    let sandbox = Sandbox::new();
    let first = sandbox.file("first");
    let second = sandbox.file("second");
    let folder = sandbox.folder("folder");
    let cancel = CancellationToken::new();
    let watch = Watch {
        stop_at_first_step: Some(cancel.clone()),
        ..Watch::default()
    };
    let mut session = connect(request(vec![item(&first), item(&second), item(&folder)]));
    let files = session.delete_files(&sandbox.journal, &watch, &cancel);
    assert!(by_id(&files, "first").root_removed);
    let left = by_id(&files, "second");
    assert_eq!(left.status, RootStatus::NotStarted);
    assert_eq!(left.files_not_started, 1);
    let folders = session.delete_folders(&sandbox.journal, &watch, &cancel);
    assert_eq!(folders.roots[0].status, RootStatus::NotStarted);
    assert_eq!(std::fs::read(&second).unwrap(), b"secret content");
    assert!(folder.exists());
}

#[test]
fn a_refused_helper_fails_every_item_with_its_reason() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("file");
    let prepared = Prepared::new(request(vec![item(&file)])).unwrap();
    let (helper_reads, app_writes) = pipe();
    let (app_reads, helper_writes) = pipe();
    std::thread::spawn(move || {
        serve_with(helper_reads, helper_writes, &[0; 32], |_, _| {
            Ok(ProtectedLocations::default())
        })
    });
    let mut session = HelperSession::connect(prepared, app_reads, app_writes);
    let (progress, cancel) = (NoopProgressReporter, CancellationToken::new());
    let result = session.delete_files(&sandbox.journal, &progress, &cancel);
    refused(&result.roots[0], FailureReason::Io);
    assert!(result.roots[0].failures[0].detail.contains("hash"));
    assert!(file.exists());
}
