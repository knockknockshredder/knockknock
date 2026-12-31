//! Stop: the PIN, the moment, and which run it reaches.

use super::*;
use crate::core::pin::{ForgotPinConfirmed, PinStore, ResetBy, ResetError};
use crate::core::vault::{ChangePinError, TurnOffError, TurnOnError};

fn stopping(events: &[RunEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RunEvent::Stopping))
        .count()
}

/// Run the review, and call `act` while the engine waits at its start.
fn while_held(fixture: &Fixture, digits: Option<Pin>, act: impl FnOnce(&Runner)) -> Vec<RunEvent> {
    let review = fixture.review();
    let (wait, at_gate, open) = gate();
    *fixture.hooks.before.lock().unwrap() = Some(Box::new(wait));
    std::thread::scope(|scope| {
        let running = scope.spawn(|| fixture.run(&review, digits));
        // Owned here, so that a failed assertion opens the gate instead of
        // leaving the scope waiting for the run.
        let open = open;
        at_gate.recv_timeout(NEVER_REACHED).unwrap();
        act(&fixture.runner);
        open.send(()).unwrap();
        running.join().unwrap()
    })
}

#[test]
fn a_stop_before_the_first_deletion_deletes_nothing() {
    let fixture = Fixture::protected();
    let files = [fixture.file("a.txt"), fixture.file("folder/b.txt")];

    let events = while_held(&fixture, pin(PIN), |runner| {
        assert_eq!(runner.stop(pin(PIN)).unwrap(), Stopped::Requested);
        assert_eq!(runner.stop(pin(PIN)).unwrap(), Stopped::Requested);
    });

    assert_eq!(fs::read(&files[0]).unwrap(), b"a.txt");
    assert_eq!(fs::read(&files[1]).unwrap(), b"folder/b.txt");
    assert_eq!(stopping(&events), 1);
    let finished = finished(&events);
    assert!(finished.stopped && finished.retry.is_some());
    assert_eq!(statuses(finished), [RootStatus::NotStarted; 2]);
}

#[test]
fn a_stop_finishes_the_file_in_hand_and_leaves_the_rest() {
    let fixture = Fixture::new();
    let first = fixture.file("a.txt");
    let rest = [fixture.file("b.txt"), fixture.file("c.txt")];
    let review = fixture.review();
    let (mut wait, at_gate, open) = gate();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, _| wait()));

    let events = std::thread::scope(|scope| {
        let running = scope.spawn(|| fixture.run(&review, None));
        let open = open;
        at_gate.recv_timeout(NEVER_REACHED).unwrap();
        assert_eq!(fixture.runner.stop(None).unwrap(), Stopped::Requested);
        open.send(()).unwrap();
        running.join().unwrap()
    });

    assert!(!first.exists(), "what was being overwritten is finished");
    assert_eq!(fs::read(&rest[0]).unwrap(), b"b.txt");
    assert_eq!(fs::read(&rest[1]).unwrap(), b"c.txt");
    fixture.assert_neighbour();
    let finished = finished(&events);
    assert!(finished.stopped);
    let found = statuses(finished);
    assert_eq!(found[..2], [RootStatus::NotStarted; 2]);
    assert!(deleted(found[2]));
}

#[test]
fn a_stop_needs_the_pin_and_the_run_goes_on_without_it() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");

    let events = while_held(&fixture, pin(PIN), |runner| {
        assert!(matches!(runner.stop(None), Err(CheckError::PinRequired)));
        assert!(matches!(runner.stop(pin(WRONG)), Err(CheckError::Wrong(_))));
    });

    assert!(!file.exists());
    assert_eq!(stopping(&events), 0);
    assert!(!finished(&events).stopped);
}

#[test]
fn five_wrong_tries_make_a_stop_wait_too() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");

    while_held(&fixture, pin(PIN), |runner| {
        for _ in 0..5 {
            assert!(matches!(runner.stop(pin(WRONG)), Err(CheckError::Wrong(_))));
        }
        assert!(matches!(runner.stop(pin(PIN)), Err(CheckError::Waiting(_))));
    });

    assert!(!file.exists());
}

#[test]
fn a_stop_with_nothing_running_does_nothing() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");

    assert_eq!(fixture.runner.stop(None).unwrap(), Stopped::NothingRunning);
    fixture.run(&fixture.review(), pin(PIN));
    assert_eq!(
        fixture.runner.stop(pin(WRONG)).unwrap(),
        Stopped::NothingRunning
    );
    assert!(!file.exists());
}

/// A stop whose PIN check outlasts its run, which the public call cannot be
/// made to do on demand.
#[test]
fn a_late_stop_never_reaches_the_next_run() {
    let fixture = Fixture::new();
    fixture.file("a.txt");
    let mut first = None;
    while_held(&fixture, None, |runner| first = runner.active());
    let first = first.unwrap();
    assert_eq!(fixture.runner.cancel(first), Stopped::AlreadyFinished);

    let file = fixture.file("b.txt");
    let events = while_held(&fixture, None, |runner| {
        assert_eq!(runner.cancel(first), Stopped::AlreadyFinished);
    });

    assert!(!file.exists());
    assert!(!finished(&events).stopped);
}

/// Stop while the start is still at work, before the engine is called.
#[test]
fn a_stop_during_the_start_reaches_that_run() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let slot = fixture.runner.claim().unwrap();
    assert_eq!(fixture.runner.stop(None).unwrap(), Stopped::Requested);
    assert!(slot.cancel.is_cancelled());
    drop(slot);

    // The next run has its own token.
    fixture.run(&review, None);
    assert!(!file.exists());
}

#[test]
fn the_pin_cannot_be_changed_while_a_run_is_under_way() {
    let fixture = Fixture::protected();
    fixture.file("a.txt");
    let pins = PinStore::new(fixture.dir.clone());
    let proof = || pins.authorize(pin(PIN).as_ref()).unwrap();

    let events = while_held(&fixture, pin(PIN), |runner| {
        let presets = &fixture.presets;
        let reset = presets.reset(ResetBy::ForgotPin(ForgotPinConfirmed));
        assert!(matches!(reset, Err(ResetError::RunActive)));
        let reset = presets.reset(ResetBy::Pin(proof()));
        assert!(matches!(reset, Err(ResetError::RunActive)));
        let turned_on = presets.turn_on(pin(WRONG).unwrap());
        assert!(matches!(turned_on, Err(TurnOnError::RunActive)));
        let turned_off = presets.turn_off(proof(), NoPinConfirmed);
        assert!(matches!(turned_off, Err(TurnOffError::RunActive)));
        let changed = presets.change_pin(proof(), &pin(PIN).unwrap(), pin(WRONG).unwrap());
        assert!(matches!(changed, Err(ChangePinError::RunActive)));
        assert_eq!(runner.stop(pin(PIN)).unwrap(), Stopped::Requested);
    });

    assert!(finished(&events).stopped);
    // Free again once the run is over.
    assert!(fixture.presets.turn_off(proof(), NoPinConfirmed).is_ok());
}

#[test]
fn a_run_does_not_start_while_the_pin_is_being_changed() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let change = fixture.dir.claim_pin_change().unwrap();

    let (result, events) = fixture.start(&review, pin(PIN));

    assert!(matches!(result, Err(StartError::PinChanging)));
    assert!(events.try_recv().is_err() && file.exists());
    drop(change);
    fixture.run(&review, pin(PIN));
    assert!(!file.exists());
}

#[test]
fn stop_asks_for_the_pin_the_run_started_with() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let replaced = format!(r#"{{"pin_hash":"{}"}}"#, bcrypt::hash(WRONG, 4).unwrap());

    for stored in [replaced.as_str(), "damaged"] {
        let original = fs::read(fixture.data("pin.json")).unwrap();
        let events = while_held(&fixture, pin(PIN), |runner| {
            fs::write(fixture.data("pin.json"), stored).unwrap();
            assert!(matches!(runner.stop(None), Err(CheckError::PinRequired)));
            let other = runner.stop(pin(WRONG));
            assert!(matches!(other, Err(CheckError::Wrong(_))), "{other:?}");
            assert_eq!(runner.stop(pin(PIN)).unwrap(), Stopped::Requested);
        });
        assert!(finished(&events).stopped && file.exists());
        fs::write(fixture.data("pin.json"), original).unwrap();
    }
}

#[test]
fn a_run_started_without_protection_stops_without_a_pin() {
    let fixture = Fixture::new();
    fixture.file("a.txt");

    let events = while_held(&fixture, None, |runner| {
        fs::write(fixture.data("pin.json"), "damaged").unwrap();
        assert_eq!(runner.stop(None).unwrap(), Stopped::Requested);
    });

    assert!(finished(&events).stopped);
}
