use super::*;
use crate::core::review::{LeftOut, LeftOutReason};
use crate::core::run::{
    Cleanup, CleanupStatus, CleanupStepDto, End, FileFailureDto, ListUpdate, ReasonCountDto,
    RecoverableReason, RootResultDto, RootStatus, TargetKind, TrashEntry, TrashLeft, UnknownItem,
    WriteCheckOutcome,
};
use crate::core::scan::{EntryName, FailureReason};
use crate::core::vault::{Item, PathKind, SaveOutcome};

pub(in crate::ui) fn item_result() -> RootResultDto {
    RootResultDto {
        target_id: "t1".into(),
        requested_path: "C:/Users/x/Downloads/file.txt".into(),
        kind: TargetKind::File,
        status: RootStatus::Overwritten,
        root_removed: true,
        files_overwritten: 1,
        files_may_be_recoverable: 0,
        files_failed: 0,
        files_not_started: 0,
        directories_removed: 0,
        links_removed: 0,
        bytes_overwritten: 100,
        write_check: WriteCheckOutcome::NotRun,
        recoverable_reasons: Vec::new(),
        failures: Vec::new(),
        on_ssd: false,
    }
}

pub(in crate::ui) fn folder_result() -> RootResultDto {
    RootResultDto {
        target_id: "t2".into(),
        requested_path: "C:/Users/x/Downloads/folder".into(),
        kind: TargetKind::Directory,
        status: RootStatus::Overwritten,
        root_removed: true,
        files_overwritten: 10,
        files_may_be_recoverable: 0,
        files_failed: 0,
        files_not_started: 0,
        directories_removed: 2,
        links_removed: 0,
        bytes_overwritten: 1000,
        write_check: WriteCheckOutcome::NotRun,
        recoverable_reasons: Vec::new(),
        failures: Vec::new(),
        on_ssd: false,
    }
}

fn finished(end: End) -> Finished {
    Finished {
        end,
        stopped: false,
        left_out: Vec::new(),
        trash: Vec::new(),
        cleanup: Cleanup::NotRequested,
        list: ListUpdate::Unchanged,
        totals: None,
        retry: None,
    }
}

pub(in crate::ui) fn reported(items: Vec<RootResultDto>) -> Finished {
    finished(End::Reported {
        run_ids: vec!["run".into()],
        items,
    })
}

#[test]
fn all_overwritten() {
    let mut a = item_result();
    a.files_overwritten = 1;
    let mut b = folder_result();
    b.files_overwritten = 49;
    let report = Report::new(&reported(vec![a, b]), None);
    assert_eq!(report.heading, "Deleted");
    assert!(!report.alarm);
    assert_eq!(
        report.sub,
        "50 files overwritten. Write check not run. Old file names can stay in disk records."
    );
    assert_eq!(report.log_line, "Finished: 50 files overwritten");
    assert_eq!(report.files(Group::Overwritten), 50);
    assert_eq!(report.files(Group::NotDeleted), 0);
    assert_eq!(
        report.tabs(),
        vec![(Group::Overwritten, "Overwritten 50".into())]
    );
    assert_eq!(report.first_tab(), Some(Group::Overwritten));
    assert!(report.lines.iter().all(|l| l.group == Group::Overwritten));
}

#[test]
fn one_locked_file_in_a_folder() {
    let mut r = folder_result();
    r.status = RootStatus::Failed;
    r.root_removed = false;
    r.files_overwritten = 9;
    r.files_failed = 1;
    r.failures.push(FileFailureDto {
        path: "C:/Users/x/Downloads/folder/locked.txt".into(),
        reason: FailureReason::InUse,
        content_overwritten: false,
        detail: String::new(),
    });
    let report = Report::new(&reported(vec![r]), None);
    assert_eq!(report.heading, "1 file is still here");
    assert!(report.alarm);
    let not_deleted: Vec<_> = report
        .lines
        .iter()
        .filter(|l| l.group == Group::NotDeleted)
        .collect();
    assert_eq!(not_deleted.len(), 1);
    assert_eq!(not_deleted[0].name.as_ref(), "locked.txt");
    assert_eq!(
        not_deleted[0].folder.as_ref(),
        "C:/Users/x/Downloads/folder"
    );
    assert_eq!(not_deleted[0].note.as_ref(), "In use");
    assert!(report.lines.iter().any(|l| l.group == Group::Overwritten));
}

#[test]
fn folder_could_not_be_removed_but_no_file_failed() {
    let mut r = folder_result();
    r.status = RootStatus::Failed;
    r.root_removed = false;
    r.files_overwritten = 10;
    r.files_failed = 0;
    r.failures.clear();
    let report = Report::new(&reported(vec![r]), None);
    assert_eq!(report.heading, "Not everything was deleted");
    assert!(report.alarm);
    let not_deleted: Vec<_> = report
        .lines
        .iter()
        .filter(|l| l.group == Group::NotDeleted)
        .collect();
    assert_eq!(not_deleted.len(), 1);
    assert_eq!(not_deleted[0].note.as_ref(), "Not deleted");
    assert_eq!(not_deleted[0].name.as_ref(), "folder");
}

#[test]
fn stopped_in_the_middle_of_a_folder() {
    let mut r = folder_result();
    r.status = RootStatus::NotStarted;
    r.root_removed = false;
    r.files_overwritten = 49;
    r.files_not_started = 71;
    let mut f = reported(vec![r]);
    f.stopped = true;
    let report = Report::new(&f, None);
    assert_eq!(report.heading, "Stopped");
    assert!(report.alarm);
    assert_eq!(report.first_tab(), Some(Group::NotStarted));
    let not_started: Vec<_> = report
        .lines
        .iter()
        .filter(|l| l.group == Group::NotStarted)
        .collect();
    assert_eq!(not_started.len(), 1);
    assert_eq!(
        not_started[0].note.as_ref(),
        "Partly deleted, 71 files not started"
    );
    assert!(report.sub.contains("49 files overwritten"));
    assert!(report.sub.contains("71 not started"));
    assert!(report.log_line.starts_with("Stopped: "));
}

#[test]
fn only_may_be_recoverable() {
    let mut r = item_result();
    r.status = RootStatus::MayBeRecoverable;
    r.files_overwritten = 0;
    r.files_may_be_recoverable = 1;
    r.recoverable_reasons.push(ReasonCountDto {
        reason: RecoverableReason::FilesystemUnknown,
        count: 1,
    });
    let report = Report::new(&reported(vec![r]), None);
    assert_eq!(report.heading, "Deleted");
    assert!(!report.alarm);
    let rec: Vec<_> = report
        .lines
        .iter()
        .filter(|l| l.group == Group::MayBeRecoverable)
        .collect();
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].note.as_ref(), "Unknown file system");
}

#[test]
fn broke_with_unknown_items() {
    let unknown = vec![
        UnknownItem {
            target_id: "t1".into(),
            path: "C:/tmp/a.txt".into(),
        },
        UnknownItem {
            target_id: "t2".into(),
            path: "C:/tmp/b.txt".into(),
        },
    ];
    let f = finished(End::Broke {
        run_ids: vec!["run".into()],
        items: vec![],
        unknown,
    });
    let report = Report::new(&f, None);
    assert_eq!(report.heading, "Not everything was deleted");
    assert!(report.alarm);
    let not_deleted: Vec<_> = report
        .lines
        .iter()
        .filter(|l| l.group == Group::NotDeleted)
        .collect();
    assert_eq!(not_deleted.len(), 2);
    assert!(not_deleted
        .iter()
        .all(|l| l.note.as_ref() == "Unknown: may be partly overwritten"));
    assert_eq!(not_deleted[0].name.as_ref(), "a.txt");
}

/// The Trash as a whole: its path is empty.
fn whole_trash(status: RootStatus) -> RootResultDto {
    let mut whole = folder_result();
    whole.requested_path = String::new();
    whole.status = status;
    whole.root_removed = false;
    whole
}

#[test]
fn an_emptied_trash_is_reported_as_overwritten() {
    let report = Report::new(&reported(vec![whole_trash(RootStatus::Overwritten)]), None);

    assert_eq!(report.heading, "Deleted");
    assert_eq!(report.files(Group::Overwritten), 10);
    assert_eq!(report.lines.len(), 1);
    assert_eq!(report.lines[0].name.as_ref(), trash_name());
}

#[test]
fn what_stays_in_the_trash_is_listed_by_its_old_name_and_counted_once() {
    let mut whole = whole_trash(RootStatus::Failed);
    whole.files_overwritten = 9;
    whole.files_failed = 1;
    let mut kept = item_result();
    kept.requested_path = "C:/bin/$R1.jpg".into();
    kept.status = RootStatus::Failed;
    kept.root_removed = false;
    kept.files_overwritten = 0;
    kept.files_failed = 1;
    kept.failures = vec![FileFailureDto {
        path: kept.requested_path.clone(),
        reason: FailureReason::InUse,
        content_overwritten: false,
        detail: String::new(),
    }];
    whole.failures = kept.failures.clone();
    let mut finished = reported(vec![whole]);
    for left in [TrashLeft::Content, TrashLeft::Record] {
        finished.trash = vec![TrashEntry {
            name: Some(EntryName::Original("photo.jpg".into())),
            left,
            result: kept.clone(),
        }];
        let report = Report::new(&finished, None);

        assert_eq!(report.heading, "1 file is still here");
        assert_eq!(report.files(Group::Overwritten), 9);
        let shown: Vec<_> = report
            .lines
            .iter()
            .map(|l| (l.group, l.name.as_ref(), l.note.as_ref()))
            .collect();
        let note = match left {
            TrashLeft::Content => "In use",
            TrashLeft::Record => "Content gone, its old name stays",
        };
        assert_eq!(
            shown,
            [
                (Group::NotDeleted, "photo.jpg", note),
                (Group::Overwritten, trash_name(), "9 files overwritten"),
            ]
        );
    }
}

#[test]
fn a_trash_that_could_not_be_listed_is_not_deleted() {
    let mut whole = whole_trash(RootStatus::Failed);
    whole.files_overwritten = 0;
    whole.directories_removed = 0;
    whole.failures = vec![FileFailureDto {
        path: String::new(),
        reason: FailureReason::Io,
        content_overwritten: false,
        detail: String::new(),
    }];
    let report = Report::new(&reported(vec![whole]), None);

    assert_eq!(report.heading, "Not everything was deleted");
    assert_eq!(report.lines.len(), 1);
    assert_eq!(report.lines[0].name.as_ref(), trash_name());
}

#[test]
fn a_folder_not_looked_into_does_not_say_zero_files() {
    let mut folder = folder_result();
    folder.status = RootStatus::NotStarted;
    folder.files_overwritten = 0;
    folder.directories_removed = 0;
    let report = Report::new(&reported(vec![folder]), None);

    assert_eq!(report.lines[0].note.as_ref(), "Not started");
}

#[test]
fn empty_folder() {
    let mut r = folder_result();
    r.files_overwritten = 0;
    r.status = RootStatus::Overwritten;
    r.root_removed = true;
    r.directories_removed = 1;
    let report = Report::new(&reported(vec![r]), None);
    let over: Vec<_> = report
        .lines
        .iter()
        .filter(|l| l.group == Group::Overwritten)
        .collect();
    assert_eq!(over.len(), 1);
    assert_eq!(over[0].note.as_ref(), "Removed");
}

#[test]
fn singular_and_plural() {
    let mut one = item_result();
    one.files_failed = 1;
    one.files_overwritten = 0;
    one.status = RootStatus::Failed;
    one.failures.push(FileFailureDto {
        path: "C:/tmp/one.txt".into(),
        reason: FailureReason::PermissionDenied,
        content_overwritten: true,
        detail: String::new(),
    });
    let report = Report::new(&reported(vec![one]), None);
    assert_eq!(report.heading, "1 file is still here");
    let line = report
        .lines
        .iter()
        .find(|l| l.group == Group::NotDeleted)
        .unwrap();
    assert_eq!(line.note.as_ref(), "No permission, content already changed");

    let mut many = folder_result();
    many.files_may_be_recoverable = 12;
    many.status = RootStatus::MayBeRecoverable;
    many.files_overwritten = 0;
    many.root_removed = false;
    many.recoverable_reasons.push(ReasonCountDto {
        reason: RecoverableReason::Sparse,
        count: 12,
    });
    let report = Report::new(&reported(vec![many]), None);
    let line = report
        .lines
        .iter()
        .find(|l| l.group == Group::MayBeRecoverable)
        .unwrap();
    assert_eq!(line.note.as_ref(), "Sparse, 12 files");
}

#[test]
fn nothing_lost_failures_match_not_deleted_lines() {
    let mut r = folder_result();
    r.status = RootStatus::Failed;
    r.files_failed = 2;
    r.files_overwritten = 0;
    r.failures.push(FileFailureDto {
        path: "C:/tmp/a.txt".into(),
        reason: FailureReason::Io,
        content_overwritten: false,
        detail: String::new(),
    });
    r.failures.push(FileFailureDto {
        path: "C:/tmp/b.txt".into(),
        reason: FailureReason::Io,
        content_overwritten: false,
        detail: String::new(),
    });
    let failure_count = r.failures.len();
    let report = Report::new(&reported(vec![r]), None);
    let not_deleted = report
        .lines
        .iter()
        .filter(|l| l.group == Group::NotDeleted)
        .count();
    assert_eq!(not_deleted, failure_count);
}

#[test]
fn hundred_thousand_failures_fast() {
    let mut r = folder_result();
    r.status = RootStatus::Failed;
    r.files_failed = 100_000;
    r.files_overwritten = 0;
    r.root_removed = false;
    r.failures = (0..100_000)
        .map(|i| FileFailureDto {
            path: format!("C:/tmp/folder/file{i}.txt"),
            reason: FailureReason::Io,
            content_overwritten: false,
            detail: String::new(),
        })
        .collect();
    let f = reported(vec![r]);
    let started = std::time::Instant::now();
    let report = Report::new(&f, None);
    let took = started.elapsed();
    assert!(took.as_secs() < 2, "too slow: {took:?}");
    assert_eq!(
        report
            .lines
            .iter()
            .filter(|l| l.group == Group::NotDeleted)
            .count(),
        100_000
    );
}

#[test]
fn notes_include_left_out_cleanup_and_unsaved_list() {
    let mut f = reported(vec![item_result()]);
    f.left_out.push(LeftOut {
        item: Item::Path {
            path: "C:/tmp/gone.txt".into(),
            kind: PathKind::File,
        },
        reason: LeftOutReason::Removed,
    });
    f.cleanup = Cleanup::Steps(vec![CleanupStepDto {
        volume: "C".into(),
        status: CleanupStatus::Failed,
        detail: String::new(),
    }]);
    f.list = ListUpdate::Broke;
    let report = Report::new(&f, None);
    assert_eq!(report.notes.len(), 3);
    assert_eq!(
        report.notes[0].as_ref(),
        "Kept: C:/tmp/gone.txt (no longer in the presets)"
    );
    assert_eq!(report.notes[1].as_ref(), "Free space cleanup on C: failed");
    assert_eq!(
        report.notes[2].as_ref(),
        "The saved list was not updated. Deleted items may still be listed"
    );

    f.list = ListUpdate::Saved(SaveOutcome::Saved { old_erased: false });
    assert_eq!(Report::new(&f, None).notes[2].as_ref(), MAY_REMAIN);
    f.list = ListUpdate::Saved(SaveOutcome::Saved { old_erased: true });
    assert_eq!(Report::new(&f, None).notes.len(), 2);
}

/// "Cleaned" would claim more than the engine knows.
#[test]
fn free_space_cleanup_claims_only_what_was_confirmed() {
    let note = |status| {
        let mut f = reported(vec![item_result()]);
        f.cleanup = Cleanup::Steps(vec![CleanupStepDto {
            volume: "C".into(),
            status,
            detail: String::new(),
        }]);
        Report::new(&f, None).notes[0].to_string()
    };
    assert_eq!(
        note(CleanupStatus::Done),
        "Free space cleanup on C: trimmed"
    );
    assert_eq!(
        note(CleanupStatus::NotChecked),
        if cfg!(windows) {
            "Free space cleanup on C: requested, Windows does not report the result"
        } else {
            "Free space cleanup on C: requested, no result reported"
        }
    );
}

#[test]
fn the_summary_says_how_the_write_check_went() {
    use WriteCheckOutcome::{Failed, NotRun, Passed, PassedCached};
    let sub = |outcomes: &[WriteCheckOutcome]| {
        let items = outcomes.iter().map(|&write_check| RootResultDto {
            write_check,
            ..item_result()
        });
        Report::new(&reported(items.collect()), None).sub
    };
    let passed = "Write check passed, read from the drive.";
    // A file read back from memory only is not among the overwritten ones.
    let some_cached = "Write check passed for all overwritten files.";
    for (outcomes, text) in [
        (&[Passed, Passed][..], passed),
        (&[Passed, PassedCached], some_cached),
        (&[NotRun, NotRun], "Write check not run."),
        (&[PassedCached, NotRun], "Write check not run for some."),
        (&[Passed, NotRun, Failed], "Write check failed for some."),
    ] {
        let sub = sub(outcomes);
        assert!(sub.contains(text), "{sub}");
    }

    let mut failed = item_result();
    failed.status = RootStatus::Failed;
    failed.files_overwritten = 0;
    failed.files_failed = 1;
    let sub = Report::new(&reported(vec![failed]), None).sub;
    assert!(
        !sub.contains("Write check"),
        "nothing was overwritten: {sub}"
    );
}

#[test]
fn older_copies_on_an_ssd_are_named_only_for_an_overwritten_file() {
    let mut item = item_result();
    item.on_ssd = true;
    let sub = Report::new(&reported(vec![item.clone()]), None).sub;
    assert!(
        sub.ends_with("disk records, older copies on the SSD."),
        "{sub}"
    );
    item.files_overwritten = 0;
    item.files_may_be_recoverable = 1;
    item.status = RootStatus::MayBeRecoverable;
    let sub = Report::new(&reported(vec![item]), None).sub;
    assert!(!sub.contains("SSD"), "{sub}");
}

#[test]
fn every_reason_why_data_may_be_recoverable_is_named() {
    let reasons = [
        (RecoverableReason::Sparse, 2),
        (RecoverableReason::Compressed, 1),
    ];
    let notes = |mut item: RootResultDto| {
        item.status = RootStatus::MayBeRecoverable;
        item.files_overwritten = 0;
        item.files_may_be_recoverable = 2;
        item.recoverable_reasons
            .extend(reasons.map(|(reason, count)| ReasonCountDto { reason, count }));
        let report = Report::new(&reported(vec![item]), None);
        let notes = report.lines.iter().map(|line| line.note.to_string());
        notes.collect::<Vec<_>>()
    };
    assert_eq!(
        notes(folder_result()),
        ["Sparse, 2 items", "Compressed, 1 item"]
    );
    assert_eq!(notes(item_result()), ["Sparse, compressed"]);
}

#[test]
fn log_line_names_a_stayed_folder_that_is_not_a_file_count() {
    let mut folder = folder_result();
    folder.status = RootStatus::Failed;
    folder.root_removed = false;
    folder.files_overwritten = 0;
    folder.files_failed = 0;
    folder.files_may_be_recoverable = 0;
    folder.files_not_started = 0;
    folder.directories_removed = 0;
    folder.links_removed = 0;
    folder.bytes_overwritten = 0;
    folder.failures.clear();
    let report = Report::new(&reported(vec![folder]), None);
    assert_eq!(report.files(Group::NotDeleted), 0);
    assert!(report.has(Group::NotDeleted));
    assert!(
        report.log_line.contains("1 item not deleted"),
        "{}",
        report.log_line
    );
}

#[test]
fn failed_folder_and_trash_rows_keep_their_icons() {
    let mut folder = folder_result();
    folder.status = RootStatus::Failed;
    folder.root_removed = false;
    folder.files_overwritten = 0;
    folder.files_failed = 0;
    folder.failures.clear();
    let report = Report::new(&reported(vec![folder]), None);
    let line = report
        .lines
        .iter()
        .find(|l| l.group == Group::NotDeleted)
        .unwrap();
    assert_eq!(line.icon, "icons/folder.svg");

    let mut trash = item_result();
    trash.requested_path.clear();
    trash.kind = TargetKind::Directory;
    trash.status = RootStatus::Failed;
    trash.root_removed = false;
    trash.files_overwritten = 0;
    trash.files_failed = 0;
    let report = Report::new(&reported(vec![trash]), None);
    let line = report
        .lines
        .iter()
        .find(|l| l.group == Group::NotDeleted)
        .unwrap();
    assert_eq!(line.icon, "icons/trash.svg");
}

#[test]
fn a_folder_that_stayed_counts_beside_the_files_that_stayed() {
    let mut folder = folder_result();
    folder.status = RootStatus::Failed;
    folder.root_removed = false;
    folder.files_failed = 1;
    for path in ["C:/tmp/a.txt", "C:/tmp/sealed"] {
        folder.failures.push(FileFailureDto {
            path: path.into(),
            reason: FailureReason::InUse,
            content_overwritten: false,
            detail: String::new(),
        });
    }
    let report = Report::new(&reported(vec![folder]), None);
    assert_eq!(report.heading, "2 items are still here");
    assert!(report.log_line.ends_with("2 items not deleted"));
    assert_eq!(report.stayed(), 2);
}

#[test]
fn a_cleared_clipboard_alone_is_the_whole_result() {
    let report = Report::new(&reported(Vec::new()), Some(true));

    assert_eq!(report.heading, "Clipboard cleared");
    assert!(!report.alarm);
    // No file count, and nothing about old names or write checks.
    assert_eq!(report.sub, "");
    assert_eq!(report.log_line, "Finished: clipboard cleared");
    assert!(report.lines.is_empty() && report.notes.is_empty());
}

#[test]
fn a_clipboard_that_stayed_is_an_item_and_not_a_file() {
    let report = Report::new(&reported(Vec::new()), Some(false));

    assert_eq!(report.heading, "1 item is still here");
    assert!(report.alarm);
    assert_eq!(report.sub, "");
    assert_eq!(report.log_line, "Finished: clipboard not cleared");
    assert_eq!(
        report.tabs(),
        [(Group::NotDeleted, "Not deleted 1".to_owned())]
    );
    let line = &report.lines[0];
    assert_eq!(
        (line.group, line.name.as_ref(), line.note.as_ref()),
        (Group::NotDeleted, "Clipboard", "Couldn't be cleared")
    );
}

#[test]
fn a_cleared_clipboard_beside_files_is_one_note() {
    let report = Report::new(&reported(vec![item_result()]), Some(true));

    assert_eq!(report.heading, "Deleted");
    assert_eq!(report.notes, ["Clipboard cleared"]);
    assert_eq!(
        report.log_line,
        "Finished: 1 file overwritten, clipboard cleared"
    );
}

#[test]
fn a_clipboard_that_stayed_beside_overwritten_files_is_not_hidden() {
    let report = Report::new(&reported(vec![item_result()]), Some(false));

    assert_eq!(report.heading, "1 item is still here");
    assert!(report.alarm);
    assert!(
        report.sub.starts_with("1 file overwritten"),
        "{}",
        report.sub
    );
    assert_eq!(
        report.log_line,
        "Finished: 1 file overwritten, clipboard not cleared"
    );
}

#[test]
fn a_broken_off_run_still_says_what_became_of_the_clipboard() {
    let cleared = Report::broke_off(Some(true));
    assert_eq!(cleared.notes[1].as_ref(), "Clipboard cleared");

    let stayed = Report::broke_off(Some(false));
    assert_eq!(stayed.lines[0].name.as_ref(), "Clipboard");
    assert!(stayed.has(Group::NotDeleted));
}

#[test]
fn admin_rights_reasons() {
    use super::{admin_rights_log_line, admin_rights_reason};
    use crate::core::admin_helper::Unavailable;
    use crate::core::elevation;
    use crate::core::run::NoAdminRights;

    let cases = [
        (NoAdminRights::Declined, "Administrator rights not given"),
        (
            NoAdminRights::Unavailable(Unavailable::Account(
                elevation::Unavailable::AlreadyElevated,
            )),
            "This account can't get administrator rights",
        ),
        (
            NoAdminRights::Unavailable(Unavailable::NoPrompt),
            "Couldn't get administrator rights",
        ),
        (
            NoAdminRights::Unavailable(Unavailable::NoHelper),
            "Couldn't get administrator rights",
        ),
        (
            NoAdminRights::Unavailable(Unavailable::MemoryProgramsForbidden),
            "Couldn't get administrator rights",
        ),
        (
            NoAdminRights::Failed("boom".to_owned()),
            "Couldn't get administrator rights",
        ),
    ];
    for (reason, expected) in cases {
        assert_eq!(admin_rights_reason(&reason), expected);
    }
    assert_eq!(
        admin_rights_log_line(&NoAdminRights::Failed("boom".to_owned())),
        "Couldn't get administrator rights: boom"
    );
    assert_eq!(
        admin_rights_log_line(&NoAdminRights::Declined),
        "Administrator rights not given"
    );
}

#[test]
fn report_includes_admin_rights_note() {
    let report = Report::new(&reported(vec![item_result()]), None)
        .with_admin_rights_note(Some("Administrator rights not given".into()));
    assert!(report
        .notes
        .iter()
        .any(|note| note.as_ref() == "Administrator rights not given"));
}
