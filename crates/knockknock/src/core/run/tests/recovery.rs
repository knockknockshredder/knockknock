//! What an earlier start left part way. The leftover is made by a fault right
//! before a removal; "a restart" is a new runner on the same folder.

use super::*;

/// A file that was overwritten and renamed, and whose removal never came.
fn left_over(fixture: &Fixture) -> PathBuf {
    let file = fixture.file("folder/a.txt");
    let review = fixture.review();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(|_, step| {
        assert_ne!(step, "remove", "a fault in the engine");
    }));
    fixture.run(&review, None);
    fixture.hooks.step.clear_poison();
    *fixture.hooks.step.lock().unwrap() = None;
    let folder = file.parent().unwrap();
    let mut left = fs::read_dir(folder).unwrap();
    let renamed = left.next().unwrap().unwrap().path();
    assert!(left.next().is_none() && renamed != file);
    renamed
}

fn restarted(fixture: &Fixture) -> Runner {
    Runner::new(
        fixture.dir.clone(),
        fixture.presets.clone(),
        fixture.reviews.clone(),
    )
}

#[test]
fn recovery_removes_the_leftover_and_counts_it_once() {
    let fixture = Fixture::new();
    let renamed = left_over(&fixture);
    let runner = restarted(&fixture);

    let first = runner.unfinished().unwrap();

    assert!(!renamed.exists());
    assert_eq!((first.removed, first.records.len()), (1, 0));
    assert_eq!(runner.unfinished().unwrap().removed, 0);
    fixture.assert_neighbour();
}

#[test]
fn what_a_run_recovered_is_still_told() {
    let fixture = Fixture::new();
    left_over(&fixture);
    let runner = restarted(&fixture);
    let other = fixture.file("other.txt");
    let review = fixture.review();
    let (events, _received) = channel();
    let selected = [fixture.id.clone()];
    runner
        .start(review.id(), &selected, None, Consents::default(), events)
        .unwrap();
    assert!(!other.exists());

    assert_eq!(runner.unfinished().unwrap().removed, 1);
}

#[test]
fn a_record_that_cannot_finish_stays_until_it_is_discarded() {
    let fixture = Fixture::new();
    let renamed = left_over(&fixture);
    fs::hard_link(&renamed, fixture.root.join("other-name")).unwrap();
    let runner = restarted(&fixture);

    let listed = runner.unfinished().unwrap();

    assert_eq!(listed.removed, 0);
    let [record] = &listed.records[..] else {
        panic!("{listed:?}");
    };
    assert_eq!(record.path.as_deref(), renamed.to_str());
    assert_eq!(
        record.reason,
        UnfinishedReason::Failure(FailureReason::HardLink)
    );
    assert_eq!(runner.discard_unfinished(&record.id).unwrap(), []);
    assert!(renamed.exists(), "discarding deletes no file");
    assert_eq!(runner.unfinished().unwrap().records, []);
}

#[test]
fn a_record_is_not_discarded_while_a_run_is_active() {
    let fixture = Fixture::new();
    let renamed = left_over(&fixture);
    fs::hard_link(&renamed, fixture.root.join("other-name")).unwrap();
    let record = fixture.runner.unfinished().unwrap().records.remove(0);
    let file = fixture.file("b.txt");
    let review = fixture.review();
    let (wait, at_gate, open) = gate();
    *fixture.hooks.before.lock().unwrap() = Some(Box::new(wait));

    std::thread::scope(|scope| {
        let running = scope.spawn(|| fixture.run(&review, None));
        let open = open;
        at_gate.recv_timeout(NEVER_REACHED).unwrap();

        let refused = fixture.runner.discard_unfinished(&record.id);

        assert!(matches!(refused, Err(UnfinishedError::RunActive)));
        open.send(()).unwrap();
        finished(&running.join().unwrap());
    });
    assert!(!file.exists());
    assert_eq!(fixture.runner.unfinished().unwrap().records, [record]);
}

#[test]
fn a_damaged_journal_is_reported_and_only_a_discard_removes_it() {
    let fixture = Fixture::new();
    let journal = fixture.data(JOURNAL);
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    fs::write(&journal, b"not a journal").unwrap();

    let listed = fixture.runner.unfinished().unwrap();

    let [record] = &listed.records[..] else {
        panic!("{listed:?}");
    };
    assert_eq!(record.path, None);
    assert_eq!(record.reason, UnfinishedReason::DamagedJournal);
    assert_eq!(
        restarted(&fixture).unfinished().unwrap().records,
        listed.records
    );
    assert_eq!(fs::read(&journal).unwrap(), b"not a journal");
    assert_eq!(fixture.runner.discard_unfinished(&record.id).unwrap(), []);
    assert!(!journal.exists());
}

#[test]
fn a_second_copy_of_the_app_recovers_and_discards_nothing() {
    let fixture = Fixture::new();
    let renamed = left_over(&fixture);
    // The fixture's run holds the lock; a folder handle of its own stands for
    // another process.
    let other = DataDir::new(fixture.root.join("data"));
    let second = Runner::new(other, fixture.presets.clone(), fixture.reviews.clone());

    assert!(matches!(
        second.unfinished(),
        Err(UnfinishedError::Lock(LockError::InUse))
    ));
    assert!(matches!(
        second.discard_unfinished("journal"),
        Err(UnfinishedError::Lock(LockError::InUse))
    ));
    assert!(renamed.exists());
}
