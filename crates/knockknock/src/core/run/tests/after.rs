//! What happens after a run: the presets, what the interface keeps and counts.

use super::*;
use crate::core::review::{Excluded, Status};
use crate::core::vault::SaveOutcome;

/// What a preset holds now.
fn held(fixture: &Fixture, id: &PresetId) -> Vec<Item> {
    let presets = fixture.presets.presets();
    presets.into_iter().find(|p| p.id == *id).unwrap().items
}

fn other_preset(fixture: &Fixture, items: &[Item]) -> PresetId {
    let (id, _) = fixture.presets.create("other").unwrap();
    let _ = fixture.presets.add(&id, items.to_vec()).unwrap();
    id
}

#[test]
fn what_is_gone_leaves_every_preset_that_holds_it() {
    let fixture = Fixture::new();
    let gone = fixture.file("gone.txt");
    let linked = fixture.file("linked.txt");
    let folder = fixture.root.join("folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inside.txt"), b"inside").unwrap();
    fixture.add(item(&folder, PathKind::Directory));
    fixture.add(item(&folder.join("inside.txt"), PathKind::File));
    let missing = item(&fixture.root.join("never.txt"), PathKind::File);
    fixture.add(missing.clone());
    // Not selected for the run, but it holds the same things.
    let kept = item(&fixture.root.join("unrelated.txt"), PathKind::File);
    let other = other_preset(&fixture, &[item(&gone, PathKind::File), kept.clone()]);
    let review = fixture.review();
    fs::hard_link(&linked, fixture.root.join("other-name.txt")).unwrap();

    let events = fixture.run(&review, None);

    assert!(!gone.exists() && !folder.exists() && linked.exists());
    fixture.assert_neighbour();
    assert_eq!(
        held(&fixture, &fixture.id),
        [item(&linked, PathKind::File), missing]
    );
    assert_eq!(held(&fixture, &other), [kept]);
    let finished = finished(&events);
    assert!(matches!(
        finished.list,
        ListUpdate::Saved(SaveOutcome::MemoryOnly)
    ));
}

#[test]
fn the_trash_and_a_browser_profile_stay_chosen() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let profile = browsers::chrome(&fixture);
    let entry = trash::put(&fixture, "old");
    fixture.add(Item::RecycleBin);

    let events = fixture.run(&fixture.review(), None);

    assert!(!file.exists() && !entry.exists() && !profile.join("Cookies").exists());
    let finished = finished(&events);
    assert!(statuses(finished).into_iter().all(deleted));
    let held = held(&fixture, &fixture.id);
    assert_eq!(held.len(), 2);
    assert!(held.contains(&Item::RecycleBin));
    assert!(held
        .iter()
        .any(|item| matches!(item, Item::BrowserProfile { .. })));
}

#[test]
fn a_run_that_deletes_nothing_changes_no_preset() {
    let fixture = Fixture::new();
    let linked = fixture.file("linked.txt");
    let review = fixture.review();
    fs::hard_link(&linked, fixture.root.join("other-name.txt")).unwrap();

    let events = fixture.run(&review, None);

    assert!(matches!(finished(&events).list, ListUpdate::Unchanged));
    assert_eq!(held(&fixture, &fixture.id), [item(&linked, PathKind::File)]);
}

#[test]
fn a_save_that_fails_changes_no_result_and_is_made_up_later() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    fixture.presets.flush().unwrap();
    let fault = fail(FaultStep::Create, "vault.json");

    let events = fixture.run(&review, pin(PIN));

    assert!(!file.exists());
    let finished = finished(&events);
    assert!(statuses(finished).into_iter().all(deleted));
    assert!(finished.retry.is_none());
    assert!(matches!(finished.list, ListUpdate::NotSaved(_)));
    assert!(held(&fixture, &fixture.id).is_empty());
    assert!(fixture.presets.has_unsaved());
    drop(fault);
    fixture.presets.flush().unwrap();
    assert!(!fixture.presets.has_unsaved());
}

/// What a crash between a deletion and the save leaves behind.
#[test]
fn a_path_that_is_gone_shows_as_missing_and_is_no_error_of_the_run() {
    let fixture = Fixture::new();
    let gone = fixture.file("gone.txt");
    let kept = fixture.file("kept.txt");
    fs::remove_file(&gone).unwrap();

    let review = fixture.review();

    let missing = &review.items()[0];
    assert_eq!(missing.item(), &item(&gone, PathKind::File));
    assert_eq!(
        missing.status(),
        Status::Excluded(Excluded::Refused(FailureReason::NotFound))
    );
    let events = fixture.run(&review, None);
    let finished = finished(&events);
    assert_eq!(statuses(finished).len(), 1);
    assert!(deleted(statuses(finished)[0]) && !kept.exists());
    assert!(finished.retry.is_none() && finished.left_out.is_empty());
    assert_eq!(finished.totals.unwrap().items.not_deleted, 0);
}

#[test]
fn finished_rows_stay_and_the_same_path_added_again_is_a_new_item() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let review = fixture.review();

    let events = fixture.run(&review, None);

    // The review and the results are the interface's to keep.
    let row = &review.items()[0];
    assert_eq!(row.item(), &item(&file, PathKind::File));
    assert_eq!(reported(finished(&events))[0].target_id, row.target_id());
    fs::write(&file, b"new content").unwrap();
    fixture.add(item(&file, PathKind::File));
    let again = fixture.review();
    assert_eq!(again.items()[0].status(), Status::Included);
    fixture.run(&again, None);
    assert!(!file.exists());
}

#[test]
fn the_totals_are_those_of_the_results() {
    let fixture = Fixture::new();
    fixture.file("a.txt");
    let linked = fixture.file("linked.txt");
    let folder = fixture.root.join("folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("one"), b"one").unwrap();
    fs::write(folder.join("two"), b"two").unwrap();
    fixture.add(item(&folder, PathKind::Directory));
    browsers::chrome(&fixture);
    trash::put(&fixture, "old");
    let stuck = trash::put(&fixture, "stuck");
    fixture.add(Item::RecycleBin);
    let review = fixture.review();
    fs::hard_link(&linked, fixture.root.join("other-name.txt")).unwrap();
    fs::hard_link(&stuck, fixture.root.join("other-name-2")).unwrap();

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    let totals = finished.totals.unwrap();
    let ended = |tally: Tally| {
        assert_eq!(
            (tally.not_started, tally.stopped, tally.unconfirmed),
            (0, 0, 0)
        );
        (
            tally.not_deleted,
            tally.may_be_recoverable + tally.overwritten,
        )
    };
    assert_eq!(ended(totals.items), (1, 2));
    assert_eq!(ended(totals.profiles), (0, 1));
    assert_eq!(ended(totals.trash), (1, 1));
    // Nothing is called overwritten that is not reported so.
    let reported = reported(finished);
    let sum = |count: fn(&RootResultDto) -> u64| reported.iter().map(count).sum::<u64>();
    assert_eq!(totals.files.overwritten, sum(|item| item.files_overwritten));
    assert_eq!(
        totals.files.may_be_recoverable,
        sum(|item| item.files_may_be_recoverable)
    );
    assert_eq!(totals.files.not_deleted, 2);
    assert_eq!(totals.files.not_started, 0);
}

#[test]
fn what_broke_off_counts_as_not_deleted() {
    let fixture = Fixture::new();
    fixture.file("folder/first.txt");
    fixture.file("second.txt");
    trash::put(&fixture, "old");
    fixture.add(Item::RecycleBin);
    let review = fixture.review();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(|_, step| {
        assert_ne!(step, "remove", "a fault in the engine");
    }));

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    let totals = finished.totals.unwrap();
    assert_eq!(totals.items.not_deleted, 2);
    assert_eq!(
        totals.items.overwritten + totals.items.may_be_recoverable,
        0
    );
    // Nothing more was started after the fault.
    assert_eq!(totals.trash.not_started, 1);
    assert!(matches!(finished.list, ListUpdate::Unchanged));
    assert_eq!(held(&fixture, &fixture.id).len(), 3);
}

#[test]
fn a_trash_that_cannot_be_listed_counts_every_entry_as_not_deleted() {
    let fixture = Fixture::new();
    trash::put(&fixture, "one");
    trash::put(&fixture, "two");
    fixture.add(Item::RecycleBin);
    let review = fixture.review();
    fixture.trash.lock().unwrap().fail_listing();

    let events = fixture.run(&review, None);

    let totals = finished(&events).totals.unwrap();
    assert_eq!(totals.trash.not_deleted, 2);
    assert_eq!(totals.trash.overwritten, 0);
}

#[test]
fn a_record_that_stays_is_told_apart_from_content() {
    let fixture = Fixture::new();
    let entry = trash::put(&fixture, "old");
    fixture.add(Item::RecycleBin);
    let review = fixture.review();
    let record = fixture
        .root
        .join("trash")
        .join("info")
        .join("stored-old.trashinfo");
    let other = fixture.root.join("other-record");
    fs::hard_link(&record, &other).unwrap();

    let events = fixture.run(&review, None);

    assert!(!entry.exists() && record.exists());
    let Some(RunEvent::Finished(finished)) = events.into_iter().last() else {
        panic!("not finished");
    };
    assert_eq!(finished.trash.len(), 1);
    assert_eq!(finished.trash[0].left, TrashLeft::Record);
    assert_eq!(finished.trash[0].result.status, RootStatus::Failed);
    assert_eq!(finished.totals.unwrap().trash.not_deleted, 1);
    // The retry finds nothing to delete, so the type is what says what is left.
    let retry = finished.retry.expect("the Trash did not finish");
    let again = fixture.reviews.request(Source::Retry(retry)).run().unwrap();
    assert_eq!(
        again.items()[0].status(),
        Status::Excluded(Excluded::TrashEmpty)
    );
}

/// The file being deleted is finished; the Trash never begins.
#[test]
fn after_a_stop_the_bin_entries_count_as_not_started() {
    let fixture = Fixture::new();
    fixture.file("a.txt");
    trash::put(&fixture, "one");
    trash::put(&fixture, "two");
    fixture.add(Item::RecycleBin);
    let review = fixture.review();
    let runner = fixture.runner.clone();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, _| {
        runner.stop(None).unwrap();
    }));

    let events = fixture.run(&review, None);

    let totals = finished(&events).totals.unwrap();
    assert_eq!(totals.trash.not_started, 2);
    assert_eq!(totals.trash.not_deleted + totals.trash.overwritten, 0);
}

#[cfg(windows)]
#[test]
fn two_files_that_differ_only_in_case_are_both_deleted() {
    let fixture = Fixture::new();
    let temp = crate::core::test_dir::case_sensitive_dir();
    let [upper, lower] = ["A.txt", "a.txt"].map(|name| {
        let path = temp.path().join(name);
        fs::write(&path, name).unwrap();
        fixture.add(item(&path, PathKind::File));
        path
    });
    let review = fixture.review();

    let events = fixture.run(&review, None);

    assert!(!upper.exists() && !lower.exists());
    assert_eq!(finished(&events).totals.unwrap().items.not_deleted, 0);
    assert!(fixture.presets.presets()[0].items.is_empty());
}

/// The run must not miss under one name what it deleted under the other.
#[cfg(windows)]
#[test]
fn one_file_listed_with_two_spellings_is_deleted_once_without_a_failure() {
    let fixture = Fixture::new();
    let file = fixture.file("A.txt");
    fixture.add(item(&fixture.root.join("a.txt"), PathKind::File));
    let review = fixture.review();
    assert_eq!(review.items().len(), 1);

    let events = fixture.run(&review, None);

    assert!(!file.exists());
    let totals = finished(&events).totals.unwrap();
    assert_eq!(totals.items.not_deleted, 0);
    assert!(fixture.presets.presets()[0].items.is_empty());
    fixture.assert_neighbour();
}
