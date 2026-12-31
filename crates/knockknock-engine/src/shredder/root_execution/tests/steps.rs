//! What a reporter hears about each item, in order.
//!
//! The deletion runs on the fake file system; the overwrite is the real one, on
//! the fake's temporary files.

use super::*;
use crate::shredder::traits::FileStep;
use crate::shredder::PolicyFileShredder;

const SIZE: u64 = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Start(u64),
    Overwrite(u64),
    Check { size: u64, sample: bool },
    Rename,
    RenameBack,
    Remove,
    Result(FileOutcome, Option<FailureReason>),
}
use Heard::{Overwrite, Remove, Rename, RenameBack, Start};

const DONE: Heard = Heard::Result(FileOutcome::Overwritten, None);
const FAILED: Heard = Heard::Result(FileOutcome::Failed, Some(FailureReason::Io));
const FULL: Heard = Heard::Check {
    size: SIZE,
    sample: false,
};

/// Items by their name, in the order heard.
#[derive(Default)]
struct Recorder {
    heard: Mutex<Vec<(String, Heard)>>,
    cancel_on_overwrite: Option<CancellationToken>,
}

impl Recorder {
    fn push(&self, path: &Path, heard: Heard) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.heard.lock().unwrap().push((name, heard));
    }

    fn all(&self) -> Vec<(String, Heard)> {
        self.heard.lock().unwrap().clone()
    }

    fn of(&self, name: &str) -> Vec<Heard> {
        self.all()
            .into_iter()
            .filter(|(item, _)| item == name)
            .map(|(_, heard)| heard)
            .collect()
    }
}

impl ProgressReporter for Recorder {
    fn on_file_start(&self, path: &Path, file_size: u64) {
        self.push(path, Start(file_size));
    }
    fn on_step(&self, path: &Path, step: FileStep<'_>) {
        let heard = match step {
            FileStep::Overwrite { size } => {
                if let Some(cancel) = &self.cancel_on_overwrite {
                    cancel.cancel();
                }
                Overwrite(size)
            }
            FileStep::Check { size, sample } => Heard::Check { size, sample },
            FileStep::Rename { to } if Some(to) == path.file_name() => RenameBack,
            FileStep::Rename { .. } => Rename,
            FileStep::Remove => Remove,
        };
        self.push(path, heard);
    }
    fn on_file_result(
        &self,
        path: &Path,
        outcome: FileOutcome,
        _recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    ) {
        // The fake's temporary files cannot show what storage would answer.
        let outcome = match outcome {
            FileOutcome::MayBeRecoverable => FileOutcome::Overwritten,
            other => other,
        };
        self.push(path, Heard::Result(outcome, failure));
    }
    fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
    fn on_progress(&self, _bytes_written: u64, _total: u64) {}
    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}
    fn on_error(&self, _path: &Path, _error: &ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}

fn policy(write_check: WriteCheck) -> DeletionPolicy {
    DeletionPolicy {
        method: DeletionMethod::Automatic,
        write_check,
    }
}

fn delete(
    io: &FakeIo,
    root: &Path,
    kind: TargetKind,
    write_check: WriteCheck,
    recorder: Recorder,
    cancel: &CancellationToken,
) -> Arc<Recorder> {
    let recorder = Arc::new(recorder);
    let shredder = PolicyFileShredder::new(policy(write_check), recorder.clone());
    let journal = JournalStore::with_io(
        PathBuf::from("journal.json"),
        Arc::new(RecordingJournalIo::new()),
    );
    run_full(
        request(&[(root, kind)]),
        policy(write_check),
        io,
        &shredder,
        &journal,
        recorder.as_ref(),
        cancel,
        &automatic_classifier(),
    );
    recorder
}

/// One selected file, `size` bytes long, on `io`.
fn delete_file(
    size: u64,
    write_check: WriteCheck,
    io: impl FnOnce(FakeIo) -> FakeIo,
) -> Vec<Heard> {
    let root = home_child("steps-file");
    let fake = FakeIo::new()
        .root(root.clone(), 1, regular(1))
        .regular_file_size(size);
    delete(
        &io(fake),
        &root,
        TargetKind::File,
        write_check,
        Recorder::default(),
        &CancellationToken::new(),
    )
    .of("steps-file")
}

#[test]
fn a_file_reports_each_step_and_one_result() {
    let check = |sample| Heard::Check { size: SIZE, sample };
    for (write_check, read_back) in [
        (WriteCheck::Off, None),
        (WriteCheck::Spot, Some(check(true))),
        (WriteCheck::Full, Some(check(false))),
    ] {
        let mut expected = vec![Start(SIZE), Overwrite(SIZE)];
        expected.extend(read_back);
        expected.extend([Rename, Remove, DONE]);
        assert_eq!(
            delete_file(SIZE, write_check, |io| io),
            expected,
            "{write_check:?}"
        );
    }
}

#[test]
fn a_step_that_does_not_happen_is_not_reported() {
    // Nothing to write or to read back.
    assert_eq!(
        delete_file(0, WriteCheck::Full, |io| io),
        [Start(0), Rename, Remove, DONE]
    );
    // Without stable identifiers the name is not changed first.
    assert_eq!(
        delete_file(SIZE, WriteCheck::Off, FakeIo::unstable_ids),
        [Start(SIZE), Overwrite(SIZE), Remove, DONE]
    );
    // A reparse file is removed without being opened for writing.
    assert_eq!(
        delete_file(SIZE, WriteCheck::Full, |io| io.reparse_file(1)),
        [Remove, DONE]
    );
    // A refused file is never started.
    assert_eq!(
        delete_file(SIZE, WriteCheck::Full, |io| io.link_count(1, 2)),
        [Heard::Result(
            FileOutcome::Failed,
            Some(FailureReason::HardLink)
        )]
    );
}

#[test]
fn a_failed_rename_and_a_failed_removal_end_in_one_failed_result() {
    assert_eq!(
        delete_file(SIZE, WriteCheck::Full, FakeIo::fail_rename),
        [Start(SIZE), Overwrite(SIZE), FULL, Rename, FAILED]
    );
    assert_eq!(
        delete_file(SIZE, WriteCheck::Full, FakeIo::fail_unlink),
        [
            Start(SIZE),
            Overwrite(SIZE),
            FULL,
            Rename,
            Remove,
            RenameBack,
            FAILED
        ]
    );
}

/// Without write access every write fails.
#[test]
fn an_overwrite_that_fails_is_started_and_never_checked() {
    let dir = crate::test_support::tempdir();
    let path = dir.path().join("target");
    std::fs::write(&path, b"content").unwrap();
    let recorder = Recorder::default();
    let result = crate::shredder::engine::overwrite_file(
        &mut File::open(&path).unwrap(),
        7,
        policy(WriteCheck::Full),
        &recorder,
        &path,
    );
    assert!(result.is_err());
    assert_eq!(recorder.of("target"), [Overwrite(7)]);
}

/// Three files in `root`.
fn folder(root: &Path) -> FakeIo {
    let files = vec![(2, "a"), (3, "b"), (4, "c")];
    FakeIo::new()
        .root(root.to_path_buf(), 1, directory(1, files))
        .add_node(2, regular(2))
        .add_node(3, regular(3))
        .add_node(4, regular(4))
        .regular_file_size(SIZE)
}

#[test]
fn the_files_of_a_folder_are_overwritten_first_and_removed_together() {
    let root = home_child("steps-folder");
    let recorder = delete(
        &folder(&root).link_count(4, 2),
        &root,
        TargetKind::Directory,
        WriteCheck::Off,
        Recorder::default(),
        &CancellationToken::new(),
    );

    let hard_link = Heard::Result(FileOutcome::Failed, Some(FailureReason::HardLink));
    let expected = [
        ("a", Start(SIZE)),
        ("a", Overwrite(SIZE)),
        ("b", Start(SIZE)),
        ("b", Overwrite(SIZE)),
        ("c", hard_link),
        ("a", Rename),
        ("b", Rename),
        ("a", Remove),
        ("b", Remove),
        ("a", DONE),
        ("b", DONE),
    ]
    .map(|(name, heard)| (name.to_string(), heard));
    // The folder keeps the hard link, so nothing is reported for it.
    assert_eq!(recorder.all(), expected);

    let recorder = delete(
        &folder(&root),
        &root,
        TargetKind::Directory,
        WriteCheck::Off,
        Recorder::default(),
        &CancellationToken::new(),
    );
    for name in ["a", "b", "c"] {
        assert_eq!(
            recorder.of(name),
            [Start(SIZE), Overwrite(SIZE), Rename, Remove, DONE]
        );
    }
    // A folder has one step and no start or result of its own.
    assert_eq!(recorder.of("steps-folder"), [Remove]);
}

#[test]
fn stop_during_an_overwrite_finishes_that_file_and_starts_no_other() {
    let root = home_child("steps-stop");
    let cancel = CancellationToken::new();
    let recorder = Recorder {
        cancel_on_overwrite: Some(cancel.clone()),
        ..Recorder::default()
    };
    let recorder = delete(
        &folder(&root),
        &root,
        TargetKind::Directory,
        WriteCheck::Full,
        recorder,
        &cancel,
    );

    let expected = [Start(SIZE), Overwrite(SIZE), FULL, Rename, Remove, DONE]
        .map(|heard| ("a".to_string(), heard));
    assert_eq!(recorder.all(), expected);
}

/// Real NTFS streams on a temporary file, which is overwritten and not removed.
#[cfg(windows)]
#[test]
fn the_named_streams_of_a_file_report_their_steps_under_its_path() {
    let dir = crate::test_support::tempdir();
    let path = dir.path().join("target");
    std::fs::write(&path, vec![0x5A; SIZE as usize]).unwrap();
    std::fs::write(dir.path().join("target:note"), [0x5A; 100]).unwrap();
    let recorder = Arc::new(Recorder::default());
    let write = || File::options().read(true).write(true).open(&path);
    let opened =
        crate::shredder::storage::open_for_overwrite(&File::open(&path).unwrap(), write, |error| {
            error
        })
        .unwrap();

    PolicyFileShredder::new(policy(WriteCheck::Full), recorder.clone())
        .shred_open_file(
            opened,
            NodeIdentity::regular(1, 1),
            &FileShredRequest::new(path.clone()),
        )
        .unwrap();

    let note = Heard::Check {
        size: 100,
        sample: false,
    };
    assert_eq!(
        recorder.all(),
        [Start(SIZE), Overwrite(100), note, Overwrite(SIZE), FULL]
            .map(|heard| ("target".to_string(), heard))
    );
}
