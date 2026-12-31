//! The built program, spoken to over its own standard streams.
#![cfg(unix)]

use knockknock_engine::elevated::{identify, HelperItem, HelperRequest, HelperSession, Prepared};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::progress::NoopProgressReporter;
use knockknock_engine::shredder::types::{DeletionPolicy, RootStatus};
use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_knockknock-helper");

#[test]
fn without_one_hash_it_does_not_run_and_prints_nothing_to_stdout() {
    let hash = "0".repeat(64);
    let cases: [&[&str]; 4] = [&[], &["abc"], &[&hash, &hash], &["--help"]];
    for arguments in cases {
        let output = Command::new(PROGRAM)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
    }
}

#[test]
fn it_deletes_a_file_and_ends_when_the_channel_closes() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let file = dir.path().canonicalize().unwrap().join("file");
    std::fs::write(&file, b"secret content").unwrap();
    let (kind, identity) = identify(&file).unwrap();
    let prepared = Prepared::new(HelperRequest {
        policy: DeletionPolicy::default(),
        items: vec![HelperItem {
            target_id: "file".into(),
            path: file.clone(),
            kind,
            identity,
        }],
        homes: Vec::new(),
        folders: Vec::new(),
    })
    .unwrap();
    let mut helper = Command::new(PROGRAM)
        .arg(prepared.argument())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (reader, writer) = (helper.stdout.take().unwrap(), helper.stdin.take().unwrap());
    let mut session = HelperSession::connect(prepared, reader, writer);
    let result = session.delete_files(
        &JournalStore::at(dir.path().join("journal.json")),
        &NoopProgressReporter,
        &CancellationToken::new(),
    );
    assert!(
        result.roots[0].status <= RootStatus::MayBeRecoverable,
        "{result:?}"
    );
    assert!(!file.exists());
    drop(session);
    assert!(helper.wait().unwrap().success());
}
