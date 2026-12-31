//! Free-space cleanup. The engine's trim opens an administrator prompt, so what
//! a test gives the runner only notes what it was asked.

use std::sync::atomic::Ordering;

use knockknock_engine::cleanup::{CleanupRequest, CleanupStatus, CleanupStepDto, RunId, RunRecord};

use super::*;
use crate::core::run::cleanup::{system, Clean};

#[derive(Default)]
pub(super) struct FakeCleanup {
    /// The run ids of each call.
    asked: Vec<Vec<String>>,
    answer: Vec<CleanupStepDto>,
    on_call: Option<Box<dyn FnMut() + Send>>,
}

pub(super) fn stand_in(fake: &Arc<Mutex<FakeCleanup>>) -> Clean {
    let fake = fake.clone();
    Box::new(move |records, request| {
        assert_eq!(records.len(), request.run_ids.len());
        let act = {
            let mut fake = fake.lock().unwrap();
            fake.asked.push(request.run_ids);
            fake.on_call.take()
        };
        if let Some(mut act) = act {
            act();
        }
        fake.lock().unwrap().answer.clone()
    })
}

const CONSENT: Consents = Consents {
    free_space_cleanup: true,
    admin_rights: false,
};

fn step(volume: &str, status: CleanupStatus) -> CleanupStepDto {
    CleanupStepDto {
        volume: volume.to_string(),
        status,
        detail: format!("detail of {volume}"),
    }
}

/// A fixture whose reviews offer the cleanup and whose trim answers one step.
fn offering() -> Fixture {
    let fixture = Fixture::new();
    fixture.drives.trim_offered.store(true, Ordering::Relaxed);
    fixture.cleanup.lock().unwrap().answer = vec![step("C:", CleanupStatus::Failed)];
    fixture
}

fn consented(fixture: &Fixture) -> Vec<RunEvent> {
    let review = fixture.review();
    assert!(review.free_space_cleanup_offered());
    let (result, events) = fixture.start_with(&review, None, CONSENT);
    result.unwrap();
    events.try_iter().collect()
}

fn asked(fixture: &Fixture) -> Vec<Vec<String>> {
    fixture.cleanup.lock().unwrap().asked.clone()
}

fn run_ids(finished: &Finished) -> &[String] {
    let (End::Reported { run_ids, .. } | End::Broke { run_ids, .. }) = &finished.end;
    run_ids
}

fn starts(events: &[RunEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RunEvent::CleaningUp))
        .count()
}

#[test]
fn without_consent_nothing_is_trimmed_whatever_is_stored() {
    let fixture = offering();
    fixture.file("a.txt");
    fs::write(
        fixture.data("settings.json"),
        br#"{"free_space_cleanup": true, "freeSpaceCleanup": true}"#,
    )
    .unwrap();

    assert!(!Consents::default().free_space_cleanup);
    let events = fixture.run(&fixture.review(), None);

    assert!(asked(&fixture).is_empty());
    assert_eq!(starts(&events), 0);
    assert_eq!(finished(&events).cleanup, Cleanup::NotRequested);
}

#[test]
fn a_consent_the_review_did_not_offer_is_ignored() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    assert!(!review.free_space_cleanup_offered());
    // What the drives say afterwards does not count.
    fixture.drives.trim_offered.store(true, Ordering::Relaxed);

    let (result, events) = fixture.start_with(&review, None, CONSENT);

    result.unwrap();
    let events: Vec<_> = events.try_iter().collect();
    assert!(!file.exists());
    assert!(asked(&fixture).is_empty());
    assert_eq!(finished(&events).cleanup, Cleanup::NotRequested);
}

#[test]
fn it_runs_last_with_the_run_ids_of_every_phase_and_changes_no_result() {
    let fixture = offering();
    let linked = fixture.file("linked.txt");
    let profile = fixture.root.join("chrome/Default");
    fs::create_dir_all(&profile).unwrap();
    fs::write(profile.join("History"), b"history").unwrap();
    fixture.add(Item::BrowserProfile {
        browser_id: "chrome".to_string(),
        profile_path: profile.to_str().unwrap().to_string(),
    });
    let entry = fixture.root.join("trash/files/stored");
    fs::write(&entry, b"in the bin").unwrap();
    fixture.add(Item::RecycleBin);
    let review = fixture.review();
    // A failure in the first phase does not stop it.
    fs::hard_link(&linked, fixture.root.join("other-name.txt")).unwrap();

    let (result, events) = fixture.start_with(&review, None, CONSENT);
    result.unwrap();
    let events: Vec<_> = events.try_iter().collect();

    let finished = finished(&events);
    assert_eq!(run_ids(finished).len(), 3);
    assert_eq!(asked(&fixture), [run_ids(finished).to_vec()]);
    assert_eq!(starts(&events), 1);
    let start = events
        .iter()
        .position(|event| matches!(event, RunEvent::CleaningUp));
    let last_item = events
        .iter()
        .rposition(|event| matches!(event, RunEvent::Item(_)));
    assert!(last_item < start);
    assert_eq!(
        finished.cleanup,
        Cleanup::Steps(vec![step("C:", CleanupStatus::Failed)])
    );
    // The failed step stays its own: what was deleted is still deleted.
    let found = statuses(finished);
    assert_eq!(found[0], RootStatus::Failed);
    assert!(found[1..].iter().all(|status| deleted(*status)));
}

#[test]
fn the_next_run_names_only_its_own_run_ids() {
    let fixture = offering();
    fixture.file("a.txt");
    let first = consented(&fixture);
    fixture.file("b.txt");

    let second = consented(&fixture);

    let ids = |events: &[RunEvent]| run_ids(finished(events)).to_vec();
    assert_ne!(ids(&first), ids(&second));
    assert_eq!(asked(&fixture), [ids(&first), ids(&second)]);
}

#[test]
fn no_qualifying_drive_is_not_a_success() {
    let fixture = offering();
    fixture.cleanup.lock().unwrap().answer = Vec::new();
    fixture.file("a.txt");

    let events = consented(&fixture);

    assert_eq!(starts(&events), 1);
    assert_eq!(finished(&events).cleanup, Cleanup::NoDrive);
}

#[test]
fn a_run_of_which_nothing_was_recorded_trims_nothing() {
    let fixture = offering();
    fixture.file("a.txt");
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(|_, step| {
        assert_ne!(step, "remove", "a fault in the engine");
    }));

    let events = consented(&fixture);

    assert!(asked(&fixture).is_empty());
    assert_eq!(starts(&events), 0);
    assert_eq!(finished(&events).cleanup, Cleanup::NoDrive);
}

#[test]
fn it_still_runs_after_a_later_phase_panicked() {
    let fixture = offering();
    fixture.file("a.txt");
    fs::write(fixture.root.join("trash/files/stored"), b"in the bin").unwrap();
    fixture.add(Item::RecycleBin);
    fixture.trash.lock().unwrap().panic_on_delete = true;

    let events = consented(&fixture);

    let finished = finished(&events);
    assert!(matches!(finished.end, End::Broke { .. }));
    assert_eq!(asked(&fixture), [run_ids(finished).to_vec()]);
    assert_eq!(run_ids(finished).len(), 1);
}

#[test]
fn it_never_runs_after_a_stop() {
    let fixture = offering();
    fixture.file("a.txt");
    fixture.file("b.txt");
    let runner = fixture.runner.clone();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, _| {
        runner.stop(None).unwrap();
    }));

    let events = consented(&fixture);

    let finished = finished(&events);
    assert!(finished.stopped);
    assert!(!run_ids(finished).is_empty());
    assert!(asked(&fixture).is_empty());
    assert_eq!(starts(&events), 0);
    assert_eq!(finished.cleanup, Cleanup::Stopped);
}

#[test]
fn a_stop_during_it_is_accepted_and_leaves_the_deletion_complete() {
    let fixture = offering();
    let steps = vec![
        step("C:", CleanupStatus::Done),
        step("D:", CleanupStatus::NotStarted),
    ];
    fixture.cleanup.lock().unwrap().answer = steps.clone();
    fixture.file("a.txt");
    let runner = fixture.runner.clone();
    fixture.cleanup.lock().unwrap().on_call = Some(Box::new(move || {
        assert_eq!(runner.stop(None).unwrap(), Stopped::Requested);
    }));

    let events = consented(&fixture);

    assert!(events
        .iter()
        .any(|event| matches!(event, RunEvent::Stopping)));
    let finished = finished(&events);
    // The deletion was over before the Stop.
    assert!(!finished.stopped && finished.retry.is_none());
    assert_eq!(finished.cleanup, Cleanup::Steps(steps));
}

#[test]
fn a_panic_in_it_leaves_every_deletion_result_and_releases_the_run() {
    let fixture = offering();
    let file = fixture.file("a.txt");
    fixture.cleanup.lock().unwrap().on_call = Some(Box::new(|| panic!("a fault in the trim")));

    let events = consented(&fixture);

    let finished = finished(&events);
    assert_eq!(finished.cleanup, Cleanup::Broke);
    assert!(!file.exists() && finished.retry.is_none());
    assert!(statuses(finished).into_iter().all(deleted));
    fixture.cleanup.clear_poison();
    fixture.file("b.txt");
    reported(self::finished(&consented(&fixture)));
}

/// The real hand-over, with a record that names no drive, so that no prompt can
/// open: the engine must know every run it is asked about.
#[test]
fn the_engine_is_given_the_records_of_the_runs_it_is_asked_about() {
    let id = "a run that removed nothing".to_string();
    let record = RunRecord::new(RunId(id.clone()));

    let steps = system()(vec![record], CleanupRequest { run_ids: vec![id] });

    assert!(steps.is_empty(), "{steps:?}");
}
