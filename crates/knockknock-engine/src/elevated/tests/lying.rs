//! A helper that dies or says what did not happen.

use super::round_trip::Session;
use super::{made_up, pipe, request, Sandbox};
use crate::elevated::wire::{self, Outcome, Progress, Reply};
use crate::elevated::{HelperSession, Prepared};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::types::{
    BatchRootResult, FailureReason, RootStatus, TargetKind, WriteCheckOutcome,
};

/// A session with two files and a helper that only says `replies`, then ends.
fn scripted(replies: Vec<Reply>) -> Session {
    let prepared = Prepared::new(request(vec![
        made_up("a", TargetKind::File),
        made_up("b", TargetKind::File),
    ]))
    .unwrap();
    let (app_reads, mut helper_writes) = pipe();
    let (helper_reads, app_writes) = pipe();
    for reply in replies {
        wire::send(&mut helper_writes, &reply).unwrap();
    }
    drop(helper_writes);
    // The app can still write: only what it hears matters here.
    std::mem::forget(helper_reads);
    HelperSession::connect(prepared, app_reads, app_writes)
}

fn run(replies: Vec<Reply>) -> (BatchRootResult, usize) {
    let sandbox = Sandbox::new();
    let result = scripted(replies).delete_files(
        &sandbox.journal,
        &NoopProgressReporter,
        &CancellationToken::new(),
    );
    (result, sandbox.records())
}

fn success() -> Outcome {
    Outcome {
        status: RootStatus::Overwritten,
        root_removed: true,
        files_overwritten: 1,
        files_may_be_recoverable: 0,
        files_failed: 0,
        files_not_started: 0,
        directories_removed: 0,
        links_removed: 0,
        bytes_overwritten: 14,
        write_check: WriteCheckOutcome::Passed,
        reasons: Vec::new(),
        failures: Vec::new(),
        on_ssd: false,
    }
}

/// What a helper sends for a file it really removed.
fn genuine(item: u32) -> Vec<Reply> {
    vec![
        Reply::Progress(Progress::Complete {
            passes: 1,
            bytes: 14,
            total: 1,
        }),
        Reply::Progress(Progress::Remove),
        Reply::Done {
            item,
            outcome: success(),
        },
    ]
}

fn unanswered(result: &BatchRootResult, id: &str) {
    let root = super::by_id(result, id);
    assert_eq!(root.status, RootStatus::Failed, "{root:?}");
    assert!(!root.root_removed);
    assert_eq!(
        (
            root.files_overwritten,
            root.files_may_be_recoverable,
            root.files_failed
        ),
        (0, 0, 1)
    );
}

#[test]
fn a_helper_that_ends_before_during_or_after_an_item_loses_no_answer() {
    // Before the first answer.
    for replies in [vec![], vec![Reply::Ready]] {
        let (result, _) = run(replies);
        unanswered(&result, "a");
        unanswered(&result, "b");
    }
    // During the first item, with its record already stored.
    let name = ".knockknock-000000000000000000000000000000ab".to_string();
    let (result, records) = run(vec![
        Reply::Ready,
        Reply::Record {
            name,
            volume: 1,
            id: 9,
        },
        Reply::Progress(Progress::Remove),
    ]);
    unanswered(&result, "a");
    unanswered(&result, "b");
    assert_eq!(records, 1, "recovery still needs the record");
    // After the first item.
    let mut replies = vec![Reply::Ready];
    replies.extend(genuine(0));
    let (result, _) = run(replies);
    assert!(super::by_id(&result, "a").root_removed);
    unanswered(&result, "b");
}

#[test]
fn an_answer_the_messages_do_not_support_is_refused() {
    let done = |item, outcome| Reply::Done { item, outcome };
    let complete = || {
        Reply::Progress(Progress::Complete {
            passes: 1,
            bytes: 14,
            total: 1,
        })
    };
    let remove = || Reply::Progress(Progress::Remove);
    let cases: Vec<Vec<Reply>> = vec![
        // Another item than the one asked for.
        vec![complete(), remove(), done(1, success())],
        // Success without a removal, or without an overwrite.
        vec![complete(), done(0, success())],
        vec![remove(), done(0, success())],
        // Counts for more than the one item.
        vec![
            complete(),
            remove(),
            done(
                0,
                Outcome {
                    files_overwritten: 2,
                    ..success()
                },
            ),
        ],
        vec![
            complete(),
            remove(),
            done(
                0,
                Outcome {
                    links_removed: 1,
                    ..success()
                },
            ),
        ],
        // Better than its own details.
        vec![
            complete(),
            remove(),
            done(
                0,
                Outcome {
                    write_check: WriteCheckOutcome::Failed,
                    ..success()
                },
            ),
        ],
        vec![
            complete(),
            remove(),
            done(
                0,
                Outcome {
                    files_failed: 1,
                    ..success()
                },
            ),
        ],
        vec![
            complete(),
            remove(),
            done(
                0,
                Outcome {
                    root_removed: false,
                    ..success()
                },
            ),
        ],
        vec![done(
            0,
            Outcome {
                status: RootStatus::Failed,
                root_removed: false,
                files_overwritten: 0,
                ..success()
            },
        )],
        // A record for a name this program does not give.
        vec![Reply::Record {
            name: "notes.txt".to_string(),
            volume: 1,
            id: 9,
        }],
        // Forgetting a record that was never made.
        vec![Reply::Forget {
            name: "x".to_string(),
        }],
        vec![Reply::Ready],
    ];
    for (number, case) in cases.into_iter().enumerate() {
        let mut replies = vec![Reply::Ready];
        replies.extend(case);
        // What follows a refused answer is not believed either.
        replies.extend(genuine(1));
        let (result, records) = run(replies);
        for id in ["a", "b"] {
            let root = super::by_id(&result, id);
            assert_eq!(root.status, RootStatus::Failed, "case {number}: {root:?}");
            assert!(!root.root_removed, "case {number}");
        }
        assert_eq!(records, 0, "case {number}");
    }
}

#[test]
fn success_after_a_refused_record_is_not_believed() {
    let sandbox = Sandbox::new();
    let journal = crate::shredder::journal::JournalStore::at(sandbox.folder("blocked"));
    let mut replies = vec![
        Reply::Ready,
        Reply::Record {
            name: ".knockknock-000000000000000000000000000000ab".to_string(),
            volume: 1,
            id: 9,
        },
    ];
    replies.extend(genuine(0));
    let result =
        scripted(replies).delete_files(&journal, &NoopProgressReporter, &CancellationToken::new());
    unanswered(&result, "a");
}

#[test]
fn a_helper_that_did_not_take_the_request_is_known_before_anything_is_asked() {
    let refused = scripted(vec![Reply::Refused {
        why: "another request".into(),
    }]);
    assert_eq!(refused.refusal(), Some("another request"));
    assert!(scripted(vec![]).refusal().is_some());
    assert_eq!(scripted(vec![Reply::Ready]).refusal(), None);
}

#[test]
fn the_items_without_an_answer_are_named_and_the_answered_ones_are_not() {
    let sandbox = Sandbox::new();
    let mut replies = vec![Reply::Ready];
    replies.extend(genuine(0));
    let mut session = scripted(replies);
    let (progress, cancel) = (NoopProgressReporter, CancellationToken::new());
    assert!(session.unanswered().is_empty());

    session.delete_files(&sandbox.journal, &progress, &cancel);

    let second = made_up("b", TargetKind::File).path;
    assert_eq!(session.unanswered(), [second]);
}

/// A file whose removal and rename back both failed has another name now.
fn failed_under(path: &std::path::Path) -> Vec<Reply> {
    let outcome = Outcome {
        status: RootStatus::Failed,
        root_removed: false,
        files_overwritten: 0,
        files_failed: 1,
        failures: vec![wire::Failure {
            path: path.to_string_lossy().into_owned(),
            reason: FailureReason::Io,
            content_overwritten: true,
            detail: "it keeps the new name".to_string(),
        }],
        ..success()
    };
    vec![Reply::Ready, Reply::Done { item: 0, outcome }]
}

#[test]
fn a_failure_names_the_item_or_the_name_it_was_given_and_nothing_else() {
    let item = made_up("a", TargetKind::File).path;
    let renamed = item.with_file_name(".knockknock-000000000000000000000000000000ab");
    for path in [&item, &renamed] {
        let (result, _) = run(failed_under(path));
        let failure = &super::by_id(&result, "a").failures[0];
        assert_eq!(failure.path, path.to_string_lossy());
        assert!(failure.content_overwritten);
    }
    for path in [
        item.with_file_name("neighbour"),
        renamed
            .parent()
            .unwrap()
            .join("below")
            .join(renamed.file_name().unwrap()),
    ] {
        let (result, _) = run(failed_under(&path));
        unanswered(&result, "a");
        let failure = &super::by_id(&result, "a").failures[0];
        assert_eq!(failure.path, item.to_string_lossy(), "{path:?}");
    }
}
