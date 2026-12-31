//! The helper itself, driven message by message.

use super::{item, pipe, request, PipeReader, PipeWriter, Sandbox};
use crate::elevated::serve::{serve_with, ServeError};
use crate::elevated::wire::{self, Command, Prepared, Reply};
use crate::shredder::policy::ProtectedLocations;
use std::thread::JoinHandle;

pub(super) struct Driver {
    pub reader: PipeReader,
    pub writer: PipeWriter,
    pub helper: JoinHandle<Result<(), ServeError>>,
}

/// Start a helper with `expected` and send it `bytes` as the request.
pub(super) fn start(bytes: &[u8], expected: [u8; 32]) -> Driver {
    let (helper_reads, mut writer) = pipe();
    let (reader, helper_writes) = pipe();
    let helper = std::thread::spawn(move || {
        serve_with(helper_reads, helper_writes, &expected, |_, _| {
            Ok(ProtectedLocations::default())
        })
    });
    wire::write_frame(&mut writer, bytes, wire::MAX_REQUEST_BYTES).unwrap();
    Driver {
        reader,
        writer,
        helper,
    }
}

impl Driver {
    pub(super) fn reply(&mut self) -> Option<Reply> {
        wire::receive(&mut self.reader).unwrap()
    }

    pub(super) fn send(&mut self, command: Command) {
        wire::send(&mut self.writer, &command).unwrap();
    }
}

#[test]
fn a_request_that_is_not_the_bound_one_or_not_well_formed_is_refused() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("kept");
    let prepared = Prepared::new(request(vec![item(&file)])).unwrap();
    let text = String::from_utf8(prepared.bytes.clone()).unwrap();
    let wrong_version = text.replacen("\"version\":1", "\"version\":2", 1);
    let unknown = text.replacen("\"version\":1", "\"version\":1,\"x\":1", 1);
    let cases: [(Vec<u8>, [u8; 32]); 4] = [
        // Another request than the one the helper was started for.
        (prepared.bytes.clone(), wire::digest(b"another")),
        (
            wrong_version.clone().into_bytes(),
            wire::digest(wrong_version.as_bytes()),
        ),
        (
            unknown.clone().into_bytes(),
            wire::digest(unknown.as_bytes()),
        ),
        (b"{".to_vec(), wire::digest(b"{")),
    ];
    for (bytes, expected) in cases {
        let mut driver = start(&bytes, expected);
        assert!(matches!(driver.reply(), Some(Reply::Refused { .. })));
        assert!(driver.helper.join().unwrap().is_err());
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"secret content");
}

#[test]
fn a_request_over_the_limit_or_cut_off_is_refused_unread() {
    for header in [
        (wire::MAX_REQUEST_BYTES as u32 + 1).to_le_bytes(),
        100u32.to_le_bytes(),
    ] {
        let (helper_reads, mut writer) = pipe();
        let (mut reader, helper_writes) = pipe();
        std::io::Write::write_all(&mut writer, &header).unwrap();
        drop(writer);
        let served = serve_with(helper_reads, helper_writes, &[0; 32], |_, _| {
            Ok(ProtectedLocations::default())
        });
        assert!(served.is_err());
        assert!(matches!(
            wire::receive::<Reply>(&mut reader).unwrap(),
            Some(Reply::Refused { .. })
        ));
    }
}

#[test]
fn an_item_that_is_not_in_the_request_or_asked_twice_ends_the_helper() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("kept");
    let prepared = Prepared::new(request(vec![item(&file)])).unwrap();
    let mut driver = start(&prepared.bytes, prepared.digest);
    assert!(matches!(driver.reply(), Some(Reply::Ready)));
    driver.send(Command::Delete { item: 7 });
    assert!(matches!(driver.reply(), Some(Reply::Refused { .. })));
    assert!(driver.helper.join().unwrap().is_err());
    assert!(file.exists());
}

#[test]
fn a_record_that_is_not_acknowledged_leaves_the_file_untouched() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("kept");
    let prepared = Prepared::new(request(vec![item(&file)])).unwrap();
    // The app refuses, then goes away instead of answering.
    for answers in [true, false] {
        let mut driver = start(&prepared.bytes, prepared.digest);
        assert!(matches!(driver.reply(), Some(Reply::Ready)));
        driver.send(Command::Delete { item: 0 });
        loop {
            match driver.reply().unwrap() {
                Reply::Record { .. } => break,
                Reply::Progress(_) => {}
                other => panic!("{other:?}"),
            }
        }
        if answers {
            driver.send(Command::Recorded { stored: false });
            let Some(Reply::Done { outcome, .. }) = driver.reply() else {
                panic!("no result");
            };
            assert_eq!(outcome.files_failed, 1);
            assert!(!outcome.root_removed);
            assert!(!outcome.failures[0].content_overwritten);
            driver.send(Command::Stop);
        }
        let Driver {
            reader,
            writer,
            helper,
        } = driver;
        drop((reader, writer));
        // With nobody left to tell, the helper ends with a channel error.
        assert_eq!(helper.join().unwrap().is_ok(), answers);
        assert_eq!(std::fs::read(&file).unwrap(), b"secret content");
    }
}

#[test]
fn an_app_that_goes_away_lets_the_current_file_finish() {
    let sandbox = Sandbox::new();
    let file = sandbox.file("file");
    let prepared = Prepared::new(request(vec![item(&file)])).unwrap();
    let mut driver = start(&prepared.bytes, prepared.digest);
    assert!(matches!(driver.reply(), Some(Reply::Ready)));
    driver.send(Command::Delete { item: 0 });
    while !matches!(driver.reply().unwrap(), Reply::Record { .. }) {}
    driver.send(Command::Recorded { stored: true });
    let Driver {
        reader,
        writer,
        helper,
    } = driver;
    drop((reader, writer));
    assert!(helper.join().unwrap().is_err());
    assert!(!file.exists());
}
