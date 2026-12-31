use std::path::Path;
use std::sync::Arc;

use super::paths;
use super::{LogBook, StepKind};
use crate::core::run::{
    Cleanup, End, FileOutcome, Finished, ListUpdate, RecoverableReason, RootResultDto, RunEvent,
    Step,
};
use crate::core::scan::FailureReason;
use crate::core::settings::PathDisplay;

fn arc(path: &str) -> Arc<Path> {
    Arc::from(Path::new(path))
}

fn step(path: &str, step: Step) -> RunEvent {
    RunEvent::Step {
        path: arc(path),
        step,
    }
}

fn progress(path: &str, pass: u32, passes: u32, done: u64, total: u64) -> RunEvent {
    RunEvent::Progress {
        path: arc(path),
        pass,
        passes,
        done,
        total,
    }
}

fn file(
    path: &str,
    outcome: FileOutcome,
    recoverable: Option<RecoverableReason>,
    failure: Option<FailureReason>,
) -> RunEvent {
    RunEvent::File {
        path: arc(path),
        outcome,
        recoverable,
        failure,
    }
}

fn finished(
    overwritten: u64,
    may_be_recoverable: u64,
    not_deleted: u64,
    not_started: u64,
    stopped: bool,
) -> Finished {
    use crate::core::run::{FileTotals, Tally, Totals, WriteCheckOutcome};
    Finished {
        end: End::Reported {
            run_ids: vec!["run".into()],
            items: Vec::<RootResultDto>::new(),
        },
        stopped,
        left_out: Vec::new(),
        trash: Vec::new(),
        cleanup: Cleanup::NotRequested,
        list: ListUpdate::Unchanged,
        totals: Some(Totals {
            items: Tally::default(),
            profiles: Tally::default(),
            trash: Tally::default(),
            files: FileTotals {
                not_deleted,
                not_started,
                may_be_recoverable,
                overwritten,
            },
            write_check: WriteCheckOutcome::NotRun,
        }),
        retry: None,
    }
}

fn finished_missing_totals() -> Finished {
    Finished {
        end: End::Reported {
            run_ids: vec!["run".into()],
            items: Vec::new(),
        },
        stopped: false,
        left_out: Vec::new(),
        trash: Vec::new(),
        cleanup: Cleanup::NotRequested,
        list: ListUpdate::Unchanged,
        totals: None,
        retry: None,
    }
}

fn file_lines(book: &LogBook) -> Vec<&super::FileLine> {
    (0..book.len())
        .filter_map(|i| match book.line(i) {
            Some(super::Line::File(f)) => Some(f),
            _ => None,
        })
        .collect()
}

fn plain_lines(book: &LogBook) -> Vec<&super::PlainLine> {
    (0..book.len())
        .filter_map(|i| match book.line(i) {
            Some(super::Line::Plain(p)) => Some(p),
            _ => None,
        })
        .collect()
}

#[test]
fn order_kept_with_interleaved_plain_lines() {
    let mut book = LogBook::new();
    book.say("hello");
    book.apply(&RunEvent::Started {
        files: 1,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.say("middle");
    book.apply(&file("C:/a.txt", FileOutcome::Overwritten, None, None));
    book.say("end");

    assert_eq!(book.len(), 5);
    match book.line(0).unwrap() {
        super::Line::Plain(p) => assert_eq!(p.render(PathDisplay::Full), "hello"),
        _ => panic!("expected plain"),
    }
    match book.line(1).unwrap() {
        super::Line::Plain(p) => assert_eq!(p.render(PathDisplay::Full), "Started: 1 file"),
        _ => panic!("expected plain"),
    }
    match book.line(2).unwrap() {
        super::Line::File(f) => assert_eq!(f.path.as_ref(), Path::new("C:/a.txt")),
        _ => panic!("expected file"),
    }
    match book.line(3).unwrap() {
        super::Line::Plain(p) => assert_eq!(p.render(PathDisplay::Full), "middle"),
        _ => panic!("expected plain"),
    }
    match book.line(4).unwrap() {
        super::Line::Plain(p) => assert_eq!(p.render(PathDisplay::Full), "end"),
        _ => panic!("expected plain"),
    }
}

#[test]
fn write_check_off_leaves_checking_empty() {
    let mut book = LogBook::new();
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&progress("C:/a.txt", 1, 1, 10, 10));
    book.apply(&step("C:/a.txt", Step::Renaming));
    book.apply(&step("C:/a.txt", Step::Removing));
    book.apply(&file("C:/a.txt", FileOutcome::Overwritten, None, None));

    let f = file_lines(&book).pop().unwrap();
    assert!(f.steps.has(StepKind::Overwriting));
    assert!(!f.steps.has(StepKind::Checking));
    assert!(f.steps.has(StepKind::Renaming));
    assert!(f.steps.has(StepKind::Removing));
    assert_eq!(f.outcome, Some(FileOutcome::Overwritten));
}

#[test]
fn failed_file_keeps_reason() {
    let mut book = LogBook::new();
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&file(
        "C:/a.txt",
        FileOutcome::Failed,
        None,
        Some(FailureReason::InUse),
    ));

    let f = file_lines(&book).pop().unwrap();
    assert_eq!(f.outcome, Some(FileOutcome::Failed));
    assert_eq!(f.failure, Some(FailureReason::InUse));
    assert_eq!(f.recoverable, None);
    assert!(f.current.is_none());
}

#[test]
fn file_without_steps_still_gets_line() {
    let mut book = LogBook::new();
    book.apply(&file(
        "C:/a.txt",
        FileOutcome::MayBeRecoverable,
        Some(RecoverableReason::FilesystemUnknown),
        None,
    ));

    let f = file_lines(&book).pop().unwrap();
    assert_eq!(f.number, 1);
    assert!(f.steps.is_empty());
    assert_eq!(f.current, None);
    assert_eq!(f.outcome, Some(FileOutcome::MayBeRecoverable));
    assert_eq!(f.recoverable, Some(RecoverableReason::FilesystemUnknown));
}

#[test]
fn two_open_files_interleaved() {
    let mut book = LogBook::new();
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&step("C:/b.txt", Step::Overwriting { size: 20 }));
    book.apply(&progress("C:/a.txt", 1, 1, 5, 10));
    book.apply(&progress("C:/b.txt", 1, 1, 7, 20));
    book.apply(&file("C:/b.txt", FileOutcome::Overwritten, None, None));
    book.apply(&file(
        "C:/a.txt",
        FileOutcome::Failed,
        None,
        Some(FailureReason::Io),
    ));

    let files = file_lines(&book);
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].path.as_ref(), Path::new("C:/a.txt"));
    assert_eq!(files[0].number, 1);
    assert_eq!(files[0].outcome, Some(FileOutcome::Failed));
    assert_eq!(files[0].bytes_done, 5);
    assert_eq!(files[1].path.as_ref(), Path::new("C:/b.txt"));
    assert_eq!(files[1].number, 2);
    assert_eq!(files[1].outcome, Some(FileOutcome::Overwritten));
    assert_eq!(files[1].bytes_done, 7);
}

#[test]
fn stop_and_finished_text() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Stopping);
    book.apply(&RunEvent::Finished(Box::new(finished(3, 0, 1, 2, true))));

    let plains = plain_lines(&book);
    assert_eq!(plains[0].render(PathDisplay::Full), "Stopping");
    assert_eq!(
        plains[1].render(PathDisplay::Full),
        "Stopped: 3 files overwritten, 1 file not deleted, 2 files not started"
    );
}

#[test]
fn the_result_of_the_report_replaces_the_closing_line_only() {
    let mut book = LogBook::new();
    book.say("Counted 3 files");
    book.apply(&RunEvent::Finished(Box::new(finished(3, 0, 0, 0, false))));
    book.say_result("Finished: 3 files overwritten, 1 item not deleted");
    let texts = |book: &LogBook| -> Vec<String> {
        plain_lines(book)
            .iter()
            .map(|line| line.render(PathDisplay::Full))
            .collect()
    };
    assert_eq!(
        texts(&book),
        [
            "Counted 3 files",
            "Finished: 3 files overwritten, 1 item not deleted"
        ]
    );

    let mut incomplete = finished(0, 0, 0, 0, false);
    incomplete.totals = None;
    book.apply(&RunEvent::Finished(Box::new(incomplete)));
    book.say_result("Finished: 0 files overwritten");
    assert_eq!(
        texts(&book)[2..],
        [
            "Finished, but the result is incomplete",
            "Finished: 0 files overwritten"
        ]
    );
}

#[test]
fn stopped_flag_resets_on_next_started() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Stopping);
    book.apply(&RunEvent::Finished(Box::new(finished(1, 0, 0, 1, true))));
    // next run
    book.apply(&RunEvent::Started {
        files: 1,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&file("C:/a.txt", FileOutcome::Overwritten, None, None));
    book.apply(&RunEvent::Finished(Box::new(finished(1, 0, 0, 0, false))));

    let plains = plain_lines(&book);
    let last = plains.last().unwrap().render(PathDisplay::Full);
    assert_eq!(last, "Finished: 1 file overwritten");
}

#[test]
fn finished_closes_open_lines() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Started {
        files: 1,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&progress("C:/a.txt", 1, 1, 5, 10));
    // interrupted: no File event
    book.apply(&RunEvent::Finished(Box::new(finished_missing_totals())));

    let files = file_lines(&book);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].outcome, None);
    assert_eq!(files[0].current, None);

    // next run same path must create a new line, not reuse the old one
    book.apply(&RunEvent::Started {
        files: 1,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&file("C:/a.txt", FileOutcome::Overwritten, None, None));

    let files = file_lines(&book);
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].outcome, None);
    assert_eq!(files[1].outcome, Some(FileOutcome::Overwritten));
    assert_eq!(files[1].number, 2);
}

#[test]
fn missing_totals_says_incomplete() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Finished(Box::new(finished_missing_totals())));
    let plains = plain_lines(&book);
    assert_eq!(
        plains[0].render(PathDisplay::Full),
        "Finished, but the result is incomplete"
    );
}

#[test]
fn same_path_twice_gets_new_line() {
    let mut book = LogBook::new();
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&file(
        "C:/a.txt",
        FileOutcome::Failed,
        None,
        Some(FailureReason::Io),
    ));
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    book.apply(&file("C:/a.txt", FileOutcome::Overwritten, None, None));

    let files = file_lines(&book);
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].number, 1);
    assert_eq!(files[0].outcome, Some(FileOutcome::Failed));
    assert_eq!(files[1].number, 2);
    assert_eq!(files[1].outcome, Some(FileOutcome::Overwritten));
}

#[test]
fn warning_hides_path_and_sanitizes_detail() {
    let mut book = LogBook::new();
    let path = "C:/Users/secret/name.txt";
    book.apply(&RunEvent::Warning {
        path: arc(path),
        detail: format!("failed to read {path} because locked"),
    });

    let plain = plain_lines(&book).pop().unwrap();
    let full = plain.render(PathDisplay::Full);
    assert!(full.contains(path));
    assert!(full.contains("because locked"));

    let numbered = plain.render(PathDisplay::Numbered);
    assert!(!numbered.contains("secret"));
    assert!(!numbered.contains("name.txt"));
    assert!(numbered.starts_with("An item"));

    let hidden = plain.render(PathDisplay::PartlyHidden);
    assert!(!hidden.contains("secret"));
    assert!(!hidden.contains("name.txt"));
    assert!(!hidden.contains(path));
}

#[test]
fn warning_uses_open_file_number_or_an_item() {
    let mut book = LogBook::new();
    // no open line for this path
    book.apply(&RunEvent::Warning {
        path: arc("C:/Users/secret/name.txt"),
        detail: "permission denied".to_owned(),
    });
    // open a file, then warn about it
    book.apply(&step("C:/other.txt", Step::Overwriting { size: 1 }));
    book.apply(&RunEvent::Warning {
        path: arc("C:/other.txt"),
        detail: "slow".to_owned(),
    });

    let plains = plain_lines(&book);
    let first = plains[0].render(PathDisplay::Numbered);
    assert!(first.starts_with("An item"));
    assert!(!first.contains("File_"));

    let second = plains[1].render(PathDisplay::Numbered);
    assert!(second.contains("File_1"));
    assert!(!second.contains("File_2"));
}

#[test]
fn warning_keeps_safe_detail_when_path_not_inside() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Warning {
        path: arc("C:/Users/secret/name.txt"),
        detail: "permission denied".to_owned(),
    });
    let plain = plain_lines(&book).pop().unwrap();
    let numbered = plain.render(PathDisplay::Numbered);
    assert!(numbered.contains("permission denied"));
    assert!(!numbered.contains("secret"));
}

#[test]
fn started_cleaning_and_finished_counts() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Started {
        files: 200,
        folders: 5,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&RunEvent::CleaningUp);
    book.apply(&RunEvent::Finished(Box::new(finished(
        12_656, 2, 3, 1, false,
    ))));
    let p = plain_lines(&book);
    assert_eq!(
        p[0].render(PathDisplay::Full),
        "Started: 200 files, 5 folders"
    );
    assert_eq!(p[1].render(PathDisplay::Full), "Cleaning free space");
    assert_eq!(
        p[2].render(PathDisplay::Full),
        "Finished: 12,656 files overwritten, 2 files may be recoverable, 3 files not deleted, 1 file not started"
    );
}

#[test]
fn progress_and_step_details_are_stored() {
    let mut book = LogBook::new();
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 100 }));
    book.apply(&progress("C:/a.txt", 2, 3, 40, 100));
    book.apply(&step(
        "C:/a.txt",
        Step::Checking {
            size: 100,
            sample: true,
        },
    ));

    let f = file_lines(&book).pop().unwrap();
    assert_eq!(f.current, Some(StepKind::Checking));
    assert_eq!(f.pass, 2);
    assert_eq!(f.passes, 3);
    assert_eq!(f.bytes_done, 40);
    assert_eq!(f.bytes_total, 100);
    assert_eq!(f.size, Some(100));
    assert!(f.steps.has(StepKind::Overwriting));
    assert!(f.steps.has(StepKind::Checking));
    assert!(!f.steps.has(StepKind::Renaming));
}

#[test]
fn access_len_line_last_files_clear() {
    let mut book = LogBook::new();
    for n in 1..=4 {
        let p = format!("C:/{n}.txt");
        book.apply(&step(&p, Step::Overwriting { size: 1 }));
        book.apply(&file(&p, FileOutcome::Overwritten, None, None));
    }
    assert_eq!(book.len(), 4);
    let n = book.line(0).unwrap();
    match n {
        super::Line::File(f) => assert_eq!(f.number, 1),
        _ => panic!("file"),
    }
    let last = book.last_files(3);
    assert_eq!(last.len(), 3);
    assert_eq!(last[0].number, 2);
    assert_eq!(last[1].number, 3);
    assert_eq!(last[2].number, 4);

    book.clear();
    assert_eq!(book.len(), 0);
    assert!(book.last_files(3).is_empty());
}

#[test]
fn path_display_all_modes_and_shapes() {
    let cases = [
        "C:/Users/secret/name.txt",
        "/home/user/secret/name.txt",
        "\\\\?\\C:\\very\\long\\path\\to\\secret.txt",
        "\\\\server\\share\\folder\\file.txt",
        "a.txt",
        "абвгдежзик.txt",
        "😀😀/secret/📄📄📄",
        "/",
        "C:\\",
    ];
    for raw in cases {
        let p = Path::new(raw);
        let full = paths::display(p, PathDisplay::Full, 7);
        assert_eq!(full, p.to_string_lossy());

        let numbered = paths::display(p, PathDisplay::Numbered, 7);
        assert_eq!(numbered, "File_7");
        assert!(!numbered.contains("secret"));
        assert!(!numbered.contains("name.txt"));

        let hidden = paths::display(p, PathDisplay::PartlyHidden, 7);
        let raw_s = p.to_string_lossy();
        if raw_s.chars().count() <= 8 {
            assert_eq!(hidden, "***");
        } else {
            assert!(hidden.contains("***"));
            assert!(!hidden.contains("secret"));
            // does not leak the middle
            assert!(hidden.len() < raw_s.len() + 10);
        }
    }
}

#[test]
fn hidden_detail_rejects_path_parts_case_and_other_paths() {
    let path = Path::new("C:/Users/Alice/secret/report.txt");
    // parent folder/user name leak
    assert!(
        paths::sanitize_detail("cannot open Alice folder", path, PathDisplay::Numbered, 1)
            .is_none()
    );
    // case-insensitive leak
    assert!(
        paths::sanitize_detail("cannot open SECRET file", path, PathDisplay::Numbered, 1).is_none()
    );
    // another path in detail
    assert!(paths::sanitize_detail(
        "renamed to D:\\temp\\other.txt",
        path,
        PathDisplay::Numbered,
        1
    )
    .is_none());
    // any slash/backslash
    assert!(paths::sanitize_detail("see a/b", path, PathDisplay::PartlyHidden, 1).is_none());
    // drive letter
    assert!(paths::sanitize_detail("on C: drive", path, PathDisplay::PartlyHidden, 1).is_none());
    // clean detail survives
    let ok =
        paths::sanitize_detail("permission denied", path, PathDisplay::PartlyHidden, 1).unwrap();
    assert_eq!(ok, "permission denied");
    // full path replaced then clean
    let ok = paths::sanitize_detail(
        "C:/Users/Alice/secret/report.txt: permission denied",
        path,
        PathDisplay::Numbered,
        1,
    )
    .unwrap();
    assert_eq!(ok, "File_1: permission denied");
}

#[test]
fn numbered_and_hidden_never_leak_in_warning_details() {
    let path = Path::new("/home/user/very/secret/name.txt");
    let detail = "io error on /home/user/very/secret/name.txt: denied";
    for mode in [PathDisplay::Numbered, PathDisplay::PartlyHidden] {
        let out = paths::sanitize_detail(detail, path, mode, 1);
        if let Some(out) = out {
            assert!(!out.contains("secret"));
            assert!(!out.contains("name.txt"));
            assert!(!out.contains("/home/user/very/secret/name.txt"));
        }
    }
    let safe = paths::sanitize_detail("plain error", path, PathDisplay::Numbered, 1).unwrap();
    assert_eq!(safe, "plain error");
}

#[test]
fn real_run_paths_match_file_lines() {
    use crate::core::computer::{Browser as ComputerBrowser, Computer, Profile, Running};
    use crate::core::pin::NoPinConfirmed;
    use crate::core::review::Source;
    use crate::core::run::Consents;
    use crate::core::test_dir::temp_dir;
    use crate::core::vault::{Item, PathKind, PresetStore};
    use crate::core::DataDir;
    use std::fs;

    let temp = temp_dir();
    let demo = temp.path().join("demo");
    fs::create_dir_all(&demo).unwrap();

    let single = demo.join("one.txt");
    fs::write(&single, "x").unwrap();

    let folder = demo.join("folder");
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::write(folder.join("sub").join("deep.txt"), "x").unwrap();
    fs::write(folder.join("top.txt"), "x").unwrap();

    let profile_path = demo.join("browser").join("Default");
    for part in ["Cache/data", "Cookies", "History"] {
        let p = profile_path.join(part);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "data").unwrap();
    }

    let browser = ComputerBrowser {
        id: "chrome".into(),
        profiles: vec![Profile {
            path: profile_path.clone(),
            running: Running::Closed,
        }],
    };
    let computer = Computer::standing_in(&demo, vec![browser], Vec::new()).unwrap();
    let dir = DataDir::new(demo.join("data"));
    let presets = PresetStore::new(dir.clone());
    presets.start_without_pin(NoPinConfirmed).unwrap();
    let (id, _) = presets.create("All").unwrap();
    let items = vec![
        Item::Path {
            path: single.to_string_lossy().into_owned(),
            kind: PathKind::File,
        },
        Item::Path {
            path: folder.to_string_lossy().into_owned(),
            kind: PathKind::Directory,
        },
        Item::BrowserProfile {
            browser_id: "chrome".into(),
            profile_path: profile_path.to_string_lossy().into_owned(),
        },
    ];
    let _ = presets.add(&id, items).unwrap();

    let (reviews, runner) = computer.core(&dir, &presets);
    let review = reviews
        .request(Source::Presets(vec![id.clone()]))
        .run()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    runner
        .confirm(
            review.id(),
            &[id],
            None,
            Consents {
                free_space_cleanup: false,
                admin_rights: false,
            },
            tx,
        )
        .unwrap();
    let events: Vec<RunEvent> = rx.into_iter().collect();

    let mut book = LogBook::new();
    for event in &events {
        book.apply(event);
    }

    let files = file_lines(&book);
    let file_events = events
        .iter()
        .filter(|e| matches!(e, RunEvent::File { .. }))
        .count();
    assert_eq!(files.len(), file_events);
    assert!(files.iter().all(|f| f.outcome.is_some()));
    assert!(files.len() >= 4);
    for (i, f) in files.iter().enumerate() {
        assert_eq!(f.number, i as u64 + 1);
    }
    assert!(files.iter().all(|f| f.outcome.is_some()));
    // one line per file, all finished
    assert!(files.len() >= 4); // 1 + 2 + profile files
                               // no leaked order issues: numbers are sequential
    for (i, f) in files.iter().enumerate() {
        assert_eq!(f.number, i as u64 + 1);
    }
}

#[test]
#[ignore = "measurement, no hard limit"]
fn million_files_memory_and_time() {
    use std::time::Instant;

    const FILES: u64 = 1_000_000;
    let mut book = LogBook::new();
    let before = private_bytes();
    let started = Instant::now();
    for n in 0..FILES {
        let path =
            format!("C:/Users/someone/Pictures/Archive of 2024/Holiday at the sea/IMG_{n:06}.jpeg");
        let p = arc(&path);
        book.apply(&RunEvent::Step {
            path: p.clone(),
            step: Step::Overwriting { size: 4096 },
        });
        book.apply(&RunEvent::Progress {
            path: p.clone(),
            pass: 1,
            passes: 1,
            done: 4096,
            total: 4096,
        });
        book.apply(&RunEvent::Step {
            path: p.clone(),
            step: Step::Checking {
                size: 4096,
                sample: true,
            },
        });
        book.apply(&RunEvent::Step {
            path: p.clone(),
            step: Step::Renaming,
        });
        book.apply(&RunEvent::Step {
            path: p.clone(),
            step: Step::Removing,
        });
        book.apply(&RunEvent::File {
            path: p,
            outcome: FileOutcome::Overwritten,
            recoverable: None,
            failure: None,
        });
    }
    let elapsed = started.elapsed();
    let grown = private_bytes().saturating_sub(before);
    let per_file = grown / FILES;
    eprintln!(
        "1M files: {elapsed:?}, total={grown} bytes, per_file~{per_file} bytes, lines={}",
        book.len()
    );
    assert_eq!(book.len() as u64, FILES);
    assert!(elapsed.as_secs() < 20, "too slow: {elapsed:?}");
    // 100 bytes overhead target is checked by report; do not hard-fail here.
}

fn private_bytes() -> u64 {
    let id = std::process::id();
    #[cfg(windows)]
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(Get-Process -Id {id}).PrivateMemorySize64"),
        ])
        .output()
        .unwrap()
        .stdout;
    #[cfg(not(windows))]
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &id.to_string()])
        .output()
        .unwrap()
        .stdout;
    let number: u64 = String::from_utf8_lossy(&out).trim().parse().unwrap();
    if cfg!(windows) {
        number
    } else {
        number * 1024
    }
}

#[test]
fn a_changed_setting_hides_names_in_old_plain_lines() {
    let mut log = LogBook::new();
    log.say_hiding(
        "Removed diary.txt from the preset",
        "Removed an item from the preset",
    );
    assert!(log.last_text(PathDisplay::Full).contains("diary.txt"));
    for mode in [PathDisplay::Numbered, PathDisplay::PartlyHidden] {
        assert_eq!(log.last_text(mode), "Removed an item from the preset");
    }
}

#[test]
fn working_index_tracks_overwrite_all_then_remove_all() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Started {
        files: 5,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    let names: Vec<String> = (1..=5).map(|n| format!("C:/f{n}.txt")).collect();

    // Overwrite/check all files first; no File results yet.
    for name in &names {
        book.apply(&step(name, Step::Overwriting { size: 10 }));
        assert_one_working(&book, name);
        book.apply(&progress(name, 1, 1, 10, 10));
        assert_one_working(&book, name);
        book.apply(&step(
            name,
            Step::Checking {
                size: 10,
                sample: true,
            },
        ));
        assert_one_working(&book, name);
    }

    let files = file_lines(&book);
    assert_eq!(files.len(), 5);
    assert!(files.iter().all(|f| f.outcome.is_none()));
    // Only the last file being checked is working.
    assert_one_working(&book, "C:/f5.txt");

    // Remove them together at the end: files come back for renaming/removing.
    for name in &names {
        book.apply(&step(name, Step::Removing));
        assert_one_working(&book, name);
        book.apply(&file(name, FileOutcome::Overwritten, None, None));
        assert_no_working(&book);
    }

    assert_no_working(&book);
    let files = file_lines(&book);
    assert!(files
        .iter()
        .all(|f| f.outcome == Some(FileOutcome::Overwritten)));
}

#[test]
fn finished_clears_working_and_new_run_resets() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::Started {
        files: 1,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    assert_one_working(&book, "C:/a.txt");

    book.apply(&RunEvent::Finished(Box::new(finished(0, 0, 0, 1, false))));
    assert_no_working(&book);

    // New run.
    book.apply(&RunEvent::Started {
        files: 1,
        folders: 0,
        profiles: 0,
        trash: 0,
        clipboard: false,
    });
    book.apply(&step("C:/b.txt", Step::Overwriting { size: 10 }));
    assert_one_working(&book, "C:/b.txt");
    let files = file_lines(&book);
    assert_eq!(files.last().unwrap().path.as_ref(), Path::new("C:/b.txt"));
}

#[test]
fn clear_resets_working_index() {
    let mut book = LogBook::new();
    book.apply(&step("C:/a.txt", Step::Overwriting { size: 10 }));
    assert_one_working(&book, "C:/a.txt");
    book.clear();
    assert_no_working(&book);
    assert!(book.is_empty());
}

#[test]
fn last_three_files_are_most_recently_worked_on_without_duplicates() {
    let mut book = LogBook::new();
    for n in 1..=5 {
        let name = format!("C:/f{n}.txt");
        book.apply(&step(&name, Step::Overwriting { size: 10 }));
    }
    let last = last_paths(&book);
    assert_eq!(last, vec!["f3.txt", "f4.txt", "f5.txt"]);

    // Files come back for removal; the working one must become last.
    book.apply(&step("C:/f2.txt", Step::Removing));
    let last = last_paths(&book);
    assert_eq!(last, vec!["f4.txt", "f5.txt", "f2.txt"]);

    // Working the same file again moves it to the end without duplicating.
    book.apply(&step("C:/f4.txt", Step::Removing));
    let last = last_paths(&book);
    assert_eq!(last, vec!["f5.txt", "f2.txt", "f4.txt"]);
}

#[test]
fn hidden_path_modes_still_render_file_paths() {
    let mut book = LogBook::new();
    book.apply(&step(
        "C:/Users/secret/Documents/diary.txt",
        Step::Overwriting { size: 10 },
    ));
    book.apply(&file(
        "C:/Users/secret/Documents/diary.txt",
        FileOutcome::Overwritten,
        None,
        None,
    ));
    let line = book.line(0).unwrap();
    match line {
        super::Line::File(file) => {
            let full = paths::display(&file.path, PathDisplay::Full, file.number);
            let numbered = paths::display(&file.path, PathDisplay::Numbered, file.number);
            let hidden = paths::display(&file.path, PathDisplay::PartlyHidden, file.number);
            assert!(full.contains("diary.txt"));
            assert_eq!(numbered, "File_1");
            assert!(!hidden.contains("secret"));
            assert!(!hidden.contains("diary.txt"));
            assert!(hidden.contains("***"));
        }
        _ => panic!("expected file line"),
    }
}

fn assert_one_working(book: &LogBook, path: &str) {
    let mut working = Vec::new();
    for i in 0..book.len() {
        if book.is_working(i) {
            working.push(i);
        }
    }
    assert_eq!(
        working.len(),
        1,
        "expected exactly one working line, got {working:?}"
    );
    match book.line(working[0]).unwrap() {
        super::Line::File(file) => assert_eq!(file.path.as_ref(), Path::new(path)),
        _ => panic!("working line must be a file line"),
    }
}

fn assert_no_working(book: &LogBook) {
    let working: Vec<usize> = (0..book.len()).filter(|&i| book.is_working(i)).collect();
    assert!(
        working.is_empty(),
        "expected no working line, got {working:?}"
    );
}

fn last_paths(book: &LogBook) -> Vec<String> {
    book.last_file_indexes()
        .iter()
        .filter_map(|&i| match book.line(i)? {
            super::Line::File(file) => Some(
                file.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn the_log_says_what_was_deleted_with_administrator_rights() {
    let mut book = LogBook::new();
    book.apply(&RunEvent::AdminRightsGiven);
    for (files, folders) in [(2, 1), (1, 0), (0, 3), (0, 0)] {
        book.apply(&RunEvent::DeletedWithAdminRights { files, folders });
    }
    let lines: Vec<String> = plain_lines(&book)
        .iter()
        .map(|line| line.render(PathDisplay::Full))
        .collect();
    assert_eq!(
        lines,
        [
            "Administrator rights given",
            "Deleted with administrator rights: 2 files, 1 folder",
            "Deleted with administrator rights: 1 file",
            "Deleted with administrator rights: 3 folders",
            "Deleted with administrator rights: 0 files",
        ]
    );
}

#[test]
fn waiting_for_permission_and_without_admin_rights_lines() {
    use crate::core::admin_helper::Unavailable;
    use crate::core::elevation;
    use crate::core::run::NoAdminRights;

    let mut book = LogBook::new();
    book.apply(&RunEvent::WaitingForPermission);
    book.apply(&RunEvent::WithoutAdminRights(NoAdminRights::Declined));
    let lines: Vec<String> = plain_lines(&book)
        .iter()
        .map(|line| line.render(PathDisplay::Full))
        .collect();
    assert_eq!(lines[0], "Waiting for your permission");
    assert_eq!(lines[1], "Administrator rights not given");

    let mut book = LogBook::new();
    book.apply(&RunEvent::WithoutAdminRights(NoAdminRights::Unavailable(
        Unavailable::Account(elevation::Unavailable::AlreadyElevated),
    )));
    assert_eq!(
        plain_lines(&book)[0].render(PathDisplay::Full),
        "This account can't get administrator rights"
    );

    let mut book = LogBook::new();
    book.apply(&RunEvent::WithoutAdminRights(NoAdminRights::Unavailable(
        Unavailable::NoPrompt,
    )));
    assert_eq!(
        plain_lines(&book)[0].render(PathDisplay::Full),
        "Couldn't get administrator rights"
    );

    let mut book = LogBook::new();
    book.apply(&RunEvent::WithoutAdminRights(NoAdminRights::Unavailable(
        Unavailable::NoHelper,
    )));
    assert_eq!(
        plain_lines(&book)[0].render(PathDisplay::Full),
        "Couldn't get administrator rights"
    );

    let mut book = LogBook::new();
    book.apply(&RunEvent::WithoutAdminRights(NoAdminRights::Unavailable(
        Unavailable::MemoryProgramsForbidden,
    )));
    assert_eq!(
        plain_lines(&book)[0].render(PathDisplay::Full),
        "Couldn't get administrator rights"
    );

    let mut book = LogBook::new();
    book.apply(&RunEvent::WithoutAdminRights(NoAdminRights::Failed(
        "boom".to_owned(),
    )));
    assert_eq!(
        plain_lines(&book)[0].render(PathDisplay::Full),
        "Couldn't get administrator rights: boom"
    );
}
