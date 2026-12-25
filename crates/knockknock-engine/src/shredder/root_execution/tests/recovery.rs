use super::*;
use crate::shredder::journal::{
    generated_number, random_name, JournalEntry, JournalNodeIdentity, JournalNodeKind,
};
use crate::shredder::recovery::{
    discard, recover_with, unfinished_with, Recovered, UnfinishedReason, UnfinishedRecord,
};

const PARENT: u128 = 900;

/// A journal held in memory. Each replacement is noted among the file system
/// calls, so their order can be checked.
#[derive(Clone, Default)]
struct MemoryJournal {
    current: Arc<Mutex<Option<Vec<u8>>>>,
    temporary: Arc<Mutex<Option<Vec<u8>>>>,
    events: Option<Arc<Mutex<FakeEvents>>>,
}

impl MemoryJournal {
    fn store(&self) -> JournalStore {
        // Under a folder that does not exist, so that looking for leftovers of
        // interrupted writes touches nothing.
        JournalStore::with_io(
            home_child("knockknock-no-such-folder").join("journal.json"),
            Arc::new(self.clone()),
        )
    }

    fn set(&self, text: &str) {
        *self.current.lock().unwrap() = Some(text.as_bytes().to_vec());
    }

    fn text(&self) -> String {
        String::from_utf8(self.current.lock().unwrap().clone().unwrap_or_default()).unwrap()
    }
}

impl JournalIo for MemoryJournal {
    fn read(&self, _path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.current.lock().unwrap().clone())
    }

    fn write_temp(&self, _path: &Path, contents: &[u8]) -> std::io::Result<PathBuf> {
        *self.temporary.lock().unwrap() = Some(contents.to_vec());
        Ok(PathBuf::from("journal.tmp"))
    }

    fn sync(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }

    fn atomic_replace(&self, _temporary: &Path, _destination: &Path) -> std::io::Result<()> {
        *self.current.lock().unwrap() = self.temporary.lock().unwrap().take();
        if let Some(events) = &self.events {
            events.lock().unwrap().calls.push("journal".to_string());
        }
        Ok(())
    }

    fn delete(&self, _path: &Path) -> std::io::Result<()> {
        *self.current.lock().unwrap() = None;
        Ok(())
    }
}

fn folder() -> PathBuf {
    home_child("recovery-folder")
}

fn name(number: u128) -> String {
    format!(".knockknock-{number:032x}")
}

fn record(folder: &Path, name: &str, id: u128, device: u64) -> JournalEntry {
    JournalEntry::identity_bound(
        folder.to_path_buf(),
        JournalNodeIdentity::new(PARENT, device),
        name,
        JournalNodeIdentity::new(id, device),
        JournalNodeKind::RegularFile,
    )
}

fn journal_with(entries: &[JournalEntry]) -> MemoryJournal {
    let journal = MemoryJournal::default();
    for entry in entries {
        journal.store().append(entry.clone()).expect("append");
    }
    journal
}

/// The renamed file of `record(folder(), &name(0xabc), 5, 1)`.
fn renamed_file() -> FakeIo {
    FakeIo::new()
        .parent_id(folder(), PARENT)
        .root(folder().join(name(0xabc)), 1, regular(5))
}

fn protection(protect_system_files: bool) -> Protection {
    Protection {
        locations: ProtectedLocations::default(),
        protect_system_files,
    }
}

fn recover(journal: &MemoryJournal, io: &FakeIo) -> Recovered {
    recover_with(&journal.store(), &protection(true), io)
}

fn listed(journal: &MemoryJournal, io: &FakeIo, recovered: &Recovered) -> Vec<UnfinishedRecord> {
    unfinished_with(&journal.store(), &protection(true), recovered, io).expect("list")
}

fn reasons_of(records: &[UnfinishedRecord]) -> Vec<UnfinishedReason> {
    records.iter().map(|record| record.reason).collect()
}

fn records(journal: &MemoryJournal) -> Vec<JournalEntry> {
    journal.store().read().expect("journal read")
}

/// The record must stay, nothing may be removed, and the list says why.
fn assert_kept(entry: JournalEntry, io: FakeIo, reason: UnfinishedReason) {
    let journal = journal_with(std::slice::from_ref(&entry));
    let recovered = recover(&journal, &io);
    assert_eq!(recovered.removed, 0);
    assert_eq!(io.count("unlink"), 0);
    assert_eq!(records(&journal), vec![entry]);
    assert_eq!(reasons_of(&listed(&journal, &io, &recovered)), vec![reason]);
    assert_eq!(io.events().lock().unwrap().open_handles.len(), 0);
}

#[test]
fn a_crash_after_the_journal_write_drops_the_record_and_keeps_the_file() {
    // The file still has its own name; the generated one was never taken.
    let journal = journal_with(&[record(&folder(), &name(0xabc), 5, 1)]);
    let io = FakeIo::new()
        .parent_id(folder(), PARENT)
        .root(folder().join("letter"), 1, regular(5));

    let recovered = recover(&journal, &io);

    assert_eq!(recovered.removed, 0);
    assert_eq!(io.count("unlink"), 0);
    assert!(records(&journal).is_empty());
}

#[test]
fn a_crash_after_the_rename_removes_the_file_then_clears_the_record() {
    let mut journal = journal_with(&[record(&folder(), &name(0xabc), 5, 1)]);
    let io = renamed_file();
    journal.events = Some(io.events());

    let recovered = recover(&journal, &io);

    assert_eq!(recovered.removed, 1);
    assert!(records(&journal).is_empty());
    let events = io.events();
    let calls = events.lock().unwrap();
    let order: Vec<&str> = calls
        .calls
        .iter()
        .map(String::as_str)
        .filter(|call| ["unlink", "sync", "journal"].contains(call))
        .collect();
    assert_eq!(order, ["unlink", "sync", "journal"]);
    assert!(listed(&journal, &io, &recovered).is_empty());
}

#[test]
fn a_crash_after_the_unlink_syncs_the_folder_before_the_record_goes() {
    let journal = journal_with(&[record(&folder(), &name(0xabc), 5, 1)]);
    let io = FakeIo::new().parent_id(folder(), PARENT).fail_sync();

    let recovered = recover(&journal, &io);
    assert_eq!(records(&journal).len(), 1, "the removal is not durable yet");
    assert_eq!(recovered.removed, 0);

    let io = FakeIo::new().parent_id(folder(), PARENT);
    let recovered = recover(&journal, &io);
    assert_eq!(recovered.removed, 0, "nothing was removed by this run");
    assert_eq!(io.count("sync"), 1);
    assert!(records(&journal).is_empty());
}

#[test]
fn an_unfinished_removal_keeps_the_record_until_a_later_start() {
    for io in [
        renamed_file().fail_unlink(),
        renamed_file().fail_sync(),
        renamed_file().unconfirmed_removal(),
    ] {
        let journal = journal_with(&[record(&folder(), &name(0xabc), 5, 1)]);

        let recovered = recover(&journal, &io);

        assert_eq!(recovered.removed, 0);
        assert_eq!(records(&journal).len(), 1);
        assert_eq!(
            reasons_of(&listed(&journal, &io, &recovered)),
            vec![UnfinishedReason::Failure(FailureReason::Io)]
        );
    }
}

#[test]
fn one_bad_record_does_not_block_the_others() {
    let good = record(&folder(), &name(0xabc), 5, 1);
    let gone_folder = record(&home_child("recovery-unplugged"), &name(0xdef), 6, 1);
    let journal = journal_with(&[]);
    journal.set(&format!(
        "[{{\"operation\":\"something new\"}},{},{}]",
        serde_json::to_string(&gone_folder).unwrap(),
        serde_json::to_string(&good).unwrap(),
    ));
    let io =
        renamed_file().fail_open_dir(home_child("recovery-unplugged"), FailureReason::NotFound);

    let recovered = recover(&journal, &io);

    assert_eq!(recovered.removed, 1);
    let left = listed(&journal, &io, &recovered);
    assert_eq!(
        reasons_of(&left),
        vec![
            UnfinishedReason::DamagedJournal,
            UnfinishedReason::Unavailable
        ]
    );
    assert_eq!(left[0].path, None);
    assert_eq!(
        left[1].path,
        Some(
            home_child("recovery-unplugged")
                .join(name(0xdef))
                .to_string_lossy()
                .into_owned()
        )
    );
    assert!(journal.text().contains("something new"), "kept as written");
}

#[test]
fn a_damaged_journal_is_listed_and_only_discard_erases_it() {
    let journal = journal_with(&[]);
    journal.set("not a journal");
    let io = renamed_file();

    let recovered = recover(&journal, &io);
    let left = listed(&journal, &io, &recovered);

    assert_eq!(recovered.removed, 0);
    assert_eq!(reasons_of(&left), vec![UnfinishedReason::DamagedJournal]);
    assert_eq!(journal.text(), "not a journal");
    discard(&journal.store(), &left[0].id).expect("discard");
    assert!(listed(&journal, &io, &recovered).is_empty());
}

#[test]
fn an_unplugged_drive_keeps_the_record() {
    let entry = record(&folder(), &name(0xabc), 5, 1);
    // No folder at the path.
    assert_kept(
        entry.clone(),
        FakeIo::new().fail_open_dir(folder(), FailureReason::NotFound),
        UnfinishedReason::Unavailable,
    );
    // Another folder at the path, as of another drive with the same letter.
    assert_kept(
        entry.clone(),
        FakeIo::new().parent_id(folder(), PARENT + 1),
        UnfinishedReason::Unavailable,
    );
    // The same folder number on another device, without the file.
    assert_kept(
        entry,
        FakeIo::new()
            .parent_id(folder(), PARENT)
            .parent_mount(folder(), 2),
        UnfinishedReason::Unavailable,
    );
}

#[test]
fn a_different_item_at_the_name_is_never_removed() {
    for node in [regular(6), directory(5, Vec::new()), link(5)] {
        assert_kept(
            record(&folder(), &name(0xabc), 5, 1),
            FakeIo::new()
                .parent_id(folder(), PARENT)
                .root(folder().join(name(0xabc)), 1, node),
            UnfinishedReason::DifferentItem,
        );
    }
    assert_kept(
        record(&folder(), &name(0xabc), 5, 1),
        renamed_file().link_count(1, 2),
        UnfinishedReason::Failure(FailureReason::HardLink),
    );
}

#[test]
fn another_device_number_needs_a_random_name() {
    let on_device_2 = |number| {
        FakeIo::new()
            .parent_id(folder(), PARENT)
            .parent_mount(folder(), 2)
            .root(folder().join(name(number)), 1, regular_on(5, 2))
    };
    // Version 0.6.0 named the file after its id.
    assert_kept(
        record(&folder(), &name(5), 5, 1),
        on_device_2(5),
        UnfinishedReason::DifferentItem,
    );

    let journal = journal_with(&[record(&folder(), &name(0xabc), 5, 1)]);
    assert_eq!(recover(&journal, &on_device_2(0xabc)).removed, 1);
}

#[test]
fn only_names_of_the_generated_form_are_removed() {
    for other in [
        "letter",
        ".knockknock-generated",
        ".knockknock-0000000000000000000000000000000A",
        ".knockknock-000000000000000000000000000000001",
    ] {
        assert_kept(
            record(&folder(), other, 5, 1),
            FakeIo::new()
                .parent_id(folder(), PARENT)
                .root(folder().join(other), 1, regular(5)),
            UnfinishedReason::OldRecord,
        );
    }
    let journal = journal_with(&[]);
    journal.set(r#"[{"original_path_hash":"x","renamed_path":"/tmp/legacy","timestamp":1}]"#);
    let io = renamed_file();
    let recovered = recover(&journal, &io);
    assert_eq!(
        reasons_of(&listed(&journal, &io, &recovered)),
        vec![UnfinishedReason::OldRecord]
    );
}

#[test]
fn a_protected_location_is_checked_with_the_stored_setting() {
    let entry = record(&folder(), &name(0xabc), 5, 1);
    let protection = |protect_system_files| Protection {
        locations: recorded_locations(
            ProtectedLocations {
                system: vec![folder()],
                ..ProtectedLocations::default()
            },
            &[(folder(), PARENT as u64)],
        ),
        protect_system_files,
    };
    let journal = journal_with(&[entry]);
    let io = renamed_file();

    let kept = recover_with(&journal.store(), &protection(true), &io);
    assert_eq!(kept.removed, 0);
    assert_eq!(io.count("unlink"), 0);
    assert_eq!(
        reasons_of(
            &unfinished_with(&journal.store(), &protection(true), &kept, &io).expect("list")
        ),
        vec![UnfinishedReason::Failure(FailureReason::ProtectedSystem)]
    );

    let io = renamed_file();
    assert_eq!(
        recover_with(&journal.store(), &protection(false), &io).removed,
        1
    );
}

#[test]
fn a_file_directly_on_a_drive_recovers() {
    let drive = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
    let journal = journal_with(&[record(&drive, &name(0xabc), 5, 1)]);
    let io =
        FakeIo::new()
            .parent_id(drive.clone(), PARENT)
            .root(drive.join(name(0xabc)), 1, regular(5));

    assert_eq!(recover(&journal, &io).removed, 1);
    assert!(records(&journal).is_empty());
}

#[test]
fn identical_records_are_discarded_one_at_a_time() {
    let entry = record(&folder(), &name(0xabc), 5, 1);
    let journal = journal_with(&[entry.clone(), entry]);
    let io = FakeIo::new().fail_open_dir(folder(), FailureReason::NotFound);
    let recovered = recover(&journal, &io);
    let left = listed(&journal, &io, &recovered);
    assert_eq!(left.len(), 2);
    assert_ne!(left[0].id, left[1].id);

    discard(&journal.store(), &left[1].id).expect("discard");

    assert_eq!(records(&journal).len(), 1);
    assert_eq!(io.count("unlink"), 0, "discard removes no file");
}

/// A folder of two files, with the journal writes noted among the calls.
fn batch() -> (FakeIo, MemoryJournal, PathBuf) {
    let root = home_child("batch");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "a"), (3, "b")]))
        .add_node(2, regular(2))
        .add_node(3, regular(3));
    let journal = MemoryJournal {
        events: Some(io.events()),
        ..MemoryJournal::default()
    };
    (io, journal, root)
}

fn delete_folder(io: &FakeIo, journal: &MemoryJournal, root: &Path) -> BatchRootResult {
    run_with_journal(
        request(&[(root, TargetKind::Directory)]),
        io,
        &FakeShredder::new(),
        &journal.store(),
    )
}

#[test]
fn a_folder_takes_one_journal_write_two_syncs_and_one_clear() {
    let (io, journal, root) = batch();

    let result = delete_folder(&io, &journal, &root);

    assert_eq!(result.roots[0].files_overwritten, 2);
    let events = io.events();
    let events = events.lock().unwrap();
    let order: Vec<&str> = events
        .calls
        .iter()
        .map(String::as_str)
        .filter(|call| ["journal", "rename", "sync", "unlink", "remove_dir"].contains(call))
        .collect();
    assert_eq!(
        order,
        [
            "journal",
            "rename",
            "rename",
            "sync",
            "unlink",
            "unlink",
            "sync",
            "journal",
            "remove_dir",
            "sync"
        ]
    );
    assert!(records(&journal).is_empty());
}

#[test]
fn generated_names_are_random() {
    let (io, journal, root) = batch();

    delete_folder(&io, &journal, &root);

    let names: Vec<u128> = io
        .renames()
        .iter()
        .map(|(_, name)| generated_number(name).expect("generated form"))
        .collect();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
    assert!(!names.contains(&2) && !names.contains(&3), "{names:?}");
    assert_ne!(random_name(), random_name());
}

#[test]
fn a_damaged_journal_neither_blocks_nor_half_finishes_a_deletion() {
    let (io, journal, root) = batch();
    journal.set("not a journal");

    let (result, progress) = {
        let progress = RecordingProgress::default();
        let result = run_full(
            request(&[(&root, TargetKind::Directory)]),
            DeletionPolicy::default(),
            &io,
            &FakeShredder::new(),
            &journal.store(),
            &progress,
            &CancellationToken::new(),
            &automatic_classifier(),
        );
        (result, progress)
    };

    assert!(result.roots[0].root_removed);
    assert!(result.roots[0].failures.is_empty());
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 2);
    assert_eq!(progress.warnings.lock().unwrap().len(), 2);
    assert_eq!(journal.text(), "not a journal");
}

#[test]
fn a_file_swapped_after_the_overwrite_is_left_alone() {
    let (io, journal, root) = batch();
    // A link takes the name of "a" between its overwrite and its rename.
    let io = io.add_node(9, link(9)).replaced_after_first_look(2, 9);

    let result = delete_folder(&io, &journal, &root);

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.join("a"), FailureReason::Changed, true)]
    );
    assert_eq!(io.renames().len(), 1);
    assert_eq!(io.count("unlink"), 1);
    assert!(records(&journal).is_empty(), "nothing was renamed");
}

#[test]
fn only_a_file_left_at_its_generated_name_stays_recorded() {
    let (io, journal, root) = batch();
    let io = io.fail_unlink().fail_rollback();

    delete_folder(&io, &journal, &root);

    // The first rename succeeds, the second fails, and so does the rollback.
    let left = records(&journal);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].node_identity, Some(JournalNodeIdentity::new(2, 1)));
}

#[test]
fn reasons_serialize_as_the_codes_the_interface_knows() {
    let code = |reason| serde_json::to_string(&reason).expect("serialize");
    assert_eq!(code(UnfinishedReason::DifferentItem), "\"different_item\"");
    assert_eq!(
        code(UnfinishedReason::DamagedJournal),
        "\"damaged_journal\""
    );
    assert_eq!(
        code(UnfinishedReason::Failure(FailureReason::HardLink)),
        "\"hard_link\""
    );
}
