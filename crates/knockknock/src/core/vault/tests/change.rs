//! Changing the PIN, and what is left when that stops part way.

use std::thread;
use std::time::Duration;

use super::*;
use crate::core::pin::NotChanged;
use crate::core::vault::crypto::tests::REAL_COST;

const LOCKOUT: &str = "lockout.json";
const TEMPORARY: &str = ".vault.json.1.2.tmp";

fn change(f: &Fixture, store: &PresetStore) -> Result<PinChanged, ChangePinError> {
    store.change_pin(f.authorize(PIN).unwrap(), &pin(PIN), pin(NEW))
}

/// A change that stopped right after its record was stored.
fn stopped_after_the_record() -> Fixture {
    let (f, store) = Fixture::with_list();
    let authorized = f.authorize(PIN).unwrap();
    // The record takes create, write, rename, sync and overwrite.
    let guard = crash_at(5);
    let _ = store.change_pin(authorized, &pin(PIN), pin(NEW));
    drop(guard);
    assert!(is_unfinished(&f));
    f
}

/// A change that stopped with the new list in place and the record still there.
fn stopped_after_the_list() -> Fixture {
    let (f, store) = Fixture::with_list();
    let authorized = f.authorize(PIN).unwrap();
    // The record, then the list: create, write, sync, replace, sync, overwrite.
    let guard = crash_at(11);
    let _ = store.change_pin(authorized, &pin(PIN), pin(NEW));
    drop(guard);
    assert!(is_unfinished(&f));
    f
}

fn is_unfinished(f: &Fixture) -> bool {
    String::from_utf8(f.read(PIN_FILE))
        .unwrap()
        .contains("previous")
}

#[test]
fn a_change_re_encrypts_the_list_and_erases_the_old_data() {
    let (f, store) = Fixture::with_list();
    let (list, hash) = (f.witness(VAULT), f.witness(PIN_FILE));
    fs::write(f.path("pin.tmp"), "{\"pin_ha").unwrap();

    let changed = change(&f, &store).unwrap();

    assert!(changed.finished && changed.saved.is_ok());
    assert!(changed.erased.saved_list && changed.erased.pin);
    assert!(list.is_overwritten() && hash.is_overwritten());
    f.assert_only(NEW, PIN, &["first"]);
    assert!(f.files().iter().all(|name| !name.ends_with(".tmp")));
    // The open store goes on with the new PIN.
    add(&store, "second");
    f.assert_only(NEW, PIN, &["first", "second"]);
}

#[test]
fn a_change_needs_the_current_pin() {
    let (f, store) = Fixture::with_list();

    let wrong = store.change_pin(f.authorize(PIN).unwrap(), &pin("333333"), pin(NEW));

    assert!(matches!(wrong, Err(ChangePinError::WrongPin)));
    f.assert_only(PIN, NEW, &["first"]);
}

#[test]
fn a_change_without_a_saved_list_is_one_write() {
    let empty = || {
        let f = Fixture::new();
        let store = PresetStore::new(f.dir());
        store.turn_on(pin(PIN)).unwrap();
        (f, store)
    };
    let steps = kill_everywhere(
        empty,
        |store, authorized| {
            let _ = store.change_pin(authorized, &pin(PIN), pin(NEW));
        },
        |f, _| {
            f.valid_pin();
        },
    );
    assert_eq!(steps, 5);

    let (f, store) = empty();
    let fault = fail(Step::SyncRename, PIN_FILE);
    let changed = change(&f, &store).unwrap();
    drop(fault);
    assert!(
        !changed.finished,
        "in place, but maybe not after a power cut"
    );
    f.assert_only(NEW, PIN, &[]);
}

#[test]
fn a_change_that_may_not_survive_a_power_cut_keeps_its_record() {
    let (f, store) = Fixture::with_list();
    let fault = fail(Step::SyncRename, VAULT);
    let changed = change(&f, &store).unwrap();
    assert!(!changed.finished);
    assert!(is_unfinished(&f));
    drop(fault);
    f.assert_only(NEW, PIN, &["first"]);
    assert!(!is_unfinished(&f));
}

#[test]
fn a_change_that_cannot_store_the_new_hash_still_takes_effect() {
    let (f, store) = Fixture::with_list();
    let authorized = f.authorize(PIN).unwrap();
    // The record takes 5 steps and the list 6; the new hash starts at 11.
    let guard = crash_at(11);
    let changed = store.change_pin(authorized, &pin(PIN), pin(NEW)).unwrap();
    drop(guard);
    assert!(!changed.finished);
    f.assert_only(NEW, PIN, &["first"]);
}

#[test]
fn a_change_that_is_killed_leaves_one_pin_and_it_opens_the_list() {
    let steps = kill_everywhere(
        Fixture::with_list,
        |store, authorized| {
            let _ = store.change_pin(authorized, &pin(PIN), pin(NEW));
        },
        |f, stop_at| {
            let valid = f.valid_pin();
            // Step 8 puts the new list in place.
            assert_eq!(valid, if stop_at <= 8 { PIN } else { NEW }, "{stop_at}");
            assert_eq!(names(&f.unlocked(valid).presets()), ["first"]);
            assert!(!is_unfinished(f));
        },
    );
    // record (5), list (6), new hash (5)
    assert_eq!(steps, 16);
}

/// The same with every step failing instead, after which the app goes on.
#[test]
fn a_change_with_a_failing_step_keeps_the_store_and_the_pin_together() {
    let steps = [
        (Step::Create, PIN_FILE),
        (Step::Write, PIN_FILE),
        (Step::Rename, PIN_FILE),
        (Step::SyncRename, PIN_FILE),
        (Step::Overwrite, PIN_FILE),
        (Step::Create, VAULT),
        (Step::Write, VAULT),
        (Step::Sync, VAULT),
        (Step::Replace, VAULT),
        (Step::SyncRename, VAULT),
        (Step::Overwrite, VAULT),
    ];
    for (step, file) in steps {
        let (f, store) = Fixture::with_list();
        let authorized = f.authorize(PIN).unwrap();
        let fault = fail(step, file);

        let result = store.change_pin(authorized, &pin(PIN), pin(NEW));

        drop(fault);
        let (right, wrong) = match &result {
            Ok(_) => (NEW, PIN),
            Err(_) => (PIN, NEW),
        };
        let may_succeed =
            matches!(step, Step::Overwrite) || (step, file) == (Step::SyncRename, VAULT);
        assert_eq!(result.is_ok(), may_succeed, "{step:?} {file}: {result:?}");
        if let Ok(changed) = result {
            assert!(!(changed.erased.pin && changed.erased.saved_list));
        }
        add(&store, "second");
        f.assert_only(right, wrong, &["first", "second"]);
    }
}

#[test]
fn unsaved_presets_go_along_with_the_change() {
    let (f, store) = Fixture::with_list();
    let _ = store.create("second").unwrap();
    change(&f, &store).unwrap();
    f.assert_only(NEW, PIN, &["first", "second"]);

    // Never saved so far: the PIN changes first, and saving can fail after it.
    let (f, store) = Fixture::without_pin();
    let fault = fail(Step::Create, VAULT);
    assert!(store.turn_on(pin(PIN)).unwrap().saved.is_err());
    let changed = change(&f, &store).unwrap();
    assert!(changed.saved.is_err());
    drop(fault);
    store.flush().unwrap();
    f.assert_only(NEW, PIN, &["first"]);
}

#[test]
fn a_list_damaged_after_opening_fails_the_change_and_keeps_the_pin() {
    let (f, store) = Fixture::with_list();
    fs::write(f.path(VAULT), b"damaged").unwrap();

    assert!(change(&f, &store).is_err());

    assert!(f.authorize(PIN).is_ok());
    assert!(!is_unfinished(&f));
}

/// Windows can lose the old file and leave the new one under its temporary name.
#[test]
fn a_change_that_leaves_only_a_temporary_list_keeps_the_new_pin() {
    let (f, store) = Fixture::with_list();
    let authorized = f.authorize(PIN).unwrap();
    let fault = fail_all(&[(Step::LoseOld, VAULT), (Step::Rename, VAULT)]);

    let failed = store.change_pin(authorized, &pin(PIN), pin(NEW));

    assert!(
        matches!(
            failed,
            Err(ChangePinError::NotChanged(NotChanged::Undecided(_)))
        ),
        "{failed:?}"
    );
    assert!(f.authorize(PIN).is_err() && f.authorize(NEW).is_err());
    assert!(store.create("late").unwrap().1.save().is_err());
    // A restart with the list still unreadable settles nothing and keeps it.
    drop(store);
    assert!(matches!(
        f.authorize(NEW),
        Err(CheckError::ChangeUnfinished(_))
    ));
    assert!(is_unfinished(&f));
    drop(fault);
    f.assert_only(NEW, PIN, &["first"]);
}

/// Both were written by the unchanged code of 0.7.1.
#[test]
fn a_change_that_0_7_1_left_unfinished_is_finished() {
    REAL_COST.set(true);
    for (list, right, wrong) in [
        (include_str!("0.7.1/vault.json"), PIN, NEW),
        (include_str!("0.7.1/vault-changed.json"), NEW, PIN),
    ] {
        let f = Fixture::new();
        fs::write(f.path(VAULT), list).unwrap();
        fs::write(f.path(PIN_FILE), include_str!("0.7.1/pin-changing.json")).unwrap();
        f.assert_only(right, wrong, &["Saved list"]);
    }
    REAL_COST.set(false);
}

#[test]
fn a_temporary_copy_decides_only_when_the_list_is_gone() {
    // A copy beside the old list is a save that never finished.
    let f = stopped_after_the_record();
    f.vault().save(&list("new"), &pin(NEW)).map(|_| ()).unwrap();
    let copy = f.read(VAULT);
    let f = stopped_after_the_record();
    fs::write(f.path(TEMPORARY), &copy).unwrap();
    f.assert_only(PIN, NEW, &["first"]);

    // Without the old list it is the only copy.
    let f = stopped_after_the_record();
    fs::remove_file(f.path(VAULT)).unwrap();
    fs::write(f.path(TEMPORARY), &copy).unwrap();
    f.assert_only(NEW, PIN, &["new"]);
}

#[test]
fn a_missing_or_damaged_list_does_not_keep_the_old_pin() {
    let f = stopped_after_the_record();
    fs::remove_file(f.path(VAULT)).unwrap();
    f.assert_only(NEW, PIN, &[]);

    let f = stopped_after_the_record();
    fs::write(f.path(VAULT), b"damaged").unwrap();
    assert_eq!(f.valid_pin(), NEW);
}

#[test]
fn an_unreadable_list_leaves_the_change_undecided() {
    let f = stopped_after_the_record();
    fs::rename(f.path(VAULT), f.path("kept")).unwrap();
    fs::create_dir(f.path(VAULT)).unwrap();
    let before = f.read(PIN_FILE);

    for digits in [PIN, NEW] {
        let result = f.authorize(digits);
        assert!(
            matches!(result, Err(CheckError::ChangeUnfinished(_))),
            "{result:?}"
        );
    }
    assert!(!f.path(LOCKOUT).exists(), "nothing was counted");
    assert_eq!(f.read(PIN_FILE), before);

    fs::remove_dir(f.path(VAULT)).unwrap();
    fs::rename(f.path("kept"), f.path(VAULT)).unwrap();
    f.assert_only(PIN, NEW, &["first"]);
}

#[test]
fn a_damaged_record_lets_nobody_in_and_is_kept() {
    for (field, value) in [
        ("previous_vault_salt", "not a salt"),
        ("previous_pin_hash", "not a hash"),
    ] {
        let f = stopped_after_the_record();
        let mut record: serde_json::Value = serde_json::from_slice(&f.read(PIN_FILE)).unwrap();
        record[field] = value.into();
        fs::write(f.path(PIN_FILE), record.to_string()).unwrap();

        for digits in [PIN, NEW] {
            assert!(matches!(f.authorize(digits), Err(CheckError::File(_))));
        }
        assert_eq!(f.protection(), Protection::On);
        assert_eq!(f.read(PIN_FILE), record.to_string().as_bytes());
    }
}

#[test]
fn a_settling_that_cannot_be_stored_lets_nobody_in_until_it_can() {
    for (f, right, wrong) in [
        (stopped_after_the_record(), PIN, NEW),
        (stopped_after_the_list(), NEW, PIN),
    ] {
        let fault = fail(Step::Write, PIN_FILE);
        for digits in [PIN, NEW] {
            assert!(matches!(f.authorize(digits), Err(CheckError::NotStored(_))));
        }
        drop(fault);
        f.assert_only(right, wrong, &["first"]);
    }
}

/// The new list may not be the one that is there after a power cut.
#[test]
fn a_list_that_cannot_be_synced_keeps_the_record() {
    let f = stopped_after_the_list();
    let fault = fail(Step::SyncRename, VAULT);

    assert!(f.authorize(NEW).is_ok());
    assert!(f.authorize(PIN).is_err());

    drop(fault);
    assert!(is_unfinished(&f));
    f.assert_only(NEW, PIN, &["first"]);
}

#[test]
fn tries_and_waits_count_during_an_unfinished_change() {
    let f = stopped_after_the_record();
    assert!(matches!(f.authorize(NEW), Err(CheckError::Wrong(_))));
    let count: serde_json::Value = serde_json::from_slice(&f.read(LOCKOUT)).unwrap();
    assert_eq!(count["failed_attempts"], 1);

    let f = stopped_after_the_record();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let until = now.as_secs() + 60;
    fs::write(
        f.path(LOCKOUT),
        format!(r#"{{"failed_attempts":5,"lockout_until_unix":{until}}}"#),
    )
    .unwrap();
    assert!(matches!(f.authorize(PIN), Err(CheckError::Waiting(_))));
    assert!(is_unfinished(&f), "a wait comes before settling");
}

#[test]
fn saving_settles_an_unfinished_change_first() {
    let (f, store) = Fixture::with_list();
    let record = stopped_after_the_record();
    // This store goes on while the record of its own failed change is there.
    let mut unfinished: serde_json::Value = serde_json::from_slice(&record.read(PIN_FILE)).unwrap();
    let own: serde_json::Value = serde_json::from_slice(&f.read(PIN_FILE)).unwrap();
    let list: serde_json::Value = serde_json::from_slice(&f.read(VAULT)).unwrap();
    unfinished["previous_pin_hash"] = own["pin_hash"].clone();
    unfinished["previous_vault_salt"] = list["salt"].clone();
    fs::write(f.path(PIN_FILE), unfinished.to_string()).unwrap();

    add(&store, "second");

    f.assert_only(PIN, NEW, &["first", "second"]);
}

#[test]
fn the_pin_can_go_during_an_unfinished_change() {
    let f = stopped_after_the_record();
    let store = f.unlocked(PIN);
    let _ = store
        .turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed)
        .unwrap();
    assert_eq!(f.protection(), Protection::Off);

    let f = stopped_after_the_record();
    let store = PresetStore::new(f.dir());
    store.reset(ResetBy::ForgotPin(ForgotPinConfirmed)).unwrap();
    assert!(f.files().is_empty());
}

#[test]
fn a_second_change_after_an_unfinished_one_takes_the_pin_that_counts() {
    for (f, right, wrong) in [
        (stopped_after_the_record(), PIN, NEW),
        (stopped_after_the_list(), NEW, PIN),
    ] {
        assert!(f.authorize(wrong).is_err());
        let store = f.unlocked(right);
        let authorized = f.authorize(right).unwrap();

        store
            .change_pin(authorized, &pin(right), pin("333333"))
            .unwrap();

        f.assert_only("333333", right, &["first"]);
    }
}

/// Whoever comes while a change runs must wait for it, not settle it half done.
#[test]
fn a_check_and_a_save_wait_for_a_running_change() {
    let (f, store) = Fixture::with_list();
    let running = store.write();
    let waiting = {
        let (dir, store) = (f.dir(), store.clone());
        [
            thread::spawn({
                let dir = dir.clone();
                move || PinStore::new(dir).authorize(Some(&pin(PIN))).is_ok()
            }),
            thread::spawn(move || store.create("second").unwrap().1.save().is_ok()),
        ]
    };
    // Time for them to get in the way if they can.
    thread::sleep(Duration::from_millis(300));
    assert!(waiting.iter().all(|thread| !thread.is_finished()));

    drop(running);

    assert!(waiting.into_iter().all(|thread| thread.join().unwrap()));
    f.assert_only(PIN, NEW, &["first", "second"]);
}

/// A save that lost the old list and could not rename the new one leaves only
/// the temporary file, under the PIN of then. That is still the saved list.
#[test]
fn a_change_restores_a_list_that_is_only_a_temporary_file_first() {
    let (f, store) = Fixture::with_list();
    let authorized = f.authorize(PIN).unwrap();
    let lost = fail_all(&[(Step::LoseOld, VAULT), (Step::Rename, VAULT)]);
    assert!(store.create("second").unwrap().1.save().is_err());
    drop(lost);
    assert!(!f.path(VAULT).exists());

    // The list cannot be restored: nothing changes.
    let fault = fail(Step::Rename, VAULT);
    let refused = store.change_pin(authorized, &pin(PIN), pin(NEW));
    drop(fault);
    assert!(
        matches!(
            refused,
            Err(ChangePinError::NotChanged(NotChanged::List(_)))
        ),
        "{refused:?}"
    );
    assert!(!is_unfinished(&f));

    // It can be restored, but the new one cannot be written.
    let fault = fail(Step::Create, VAULT);
    let failed = change(&f, &store);
    drop(fault);
    assert!(failed.is_err(), "{failed:?}");
    f.assert_only(PIN, NEW, &["first", "second"]);
}

/// What cannot be read may be the list.
#[test]
fn a_change_is_refused_while_a_temporary_list_cannot_be_read() {
    let (f, store) = Fixture::with_list();
    let authorized = f.authorize(PIN).unwrap();
    fs::remove_file(f.path(VAULT)).unwrap();
    fs::create_dir(f.path(TEMPORARY)).unwrap();
    let before = f.read(PIN_FILE);

    let refused = store.change_pin(authorized, &pin(PIN), pin(NEW));

    assert!(
        matches!(
            refused,
            Err(ChangePinError::NotChanged(NotChanged::List(_)))
        ),
        "{refused:?}"
    );
    assert_eq!(f.read(PIN_FILE), before);
}

#[test]
fn a_change_of_a_temporary_list_that_is_killed_leaves_one_pin_and_it_opens_the_list() {
    let temporary_only = || {
        let (f, store) = Fixture::with_list();
        let lost = fail_all(&[(Step::LoseOld, VAULT), (Step::Rename, VAULT)]);
        assert!(store.create("second").unwrap().1.save().is_err());
        drop(lost);
        (f, store)
    };
    let steps = kill_everywhere(
        temporary_only,
        |store, authorized| {
            let _ = store.change_pin(authorized, &pin(PIN), pin(NEW));
        },
        |f, stop_at| {
            let valid = f.valid_pin();
            assert_eq!(
                names(&f.unlocked(valid).presets()),
                ["first", "second"],
                "step {stop_at}"
            );
        },
    );
    assert!(steps > 16, "{steps}");
}
