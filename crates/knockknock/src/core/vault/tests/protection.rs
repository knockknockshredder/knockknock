//! Opening, and turning the PIN on and off, and the reset.

use super::*;

fn reset(store: &PresetStore) -> Result<crate::core::pin::Erased, crate::core::pin::ResetError> {
    store.reset(ResetBy::ForgotPin(ForgotPinConfirmed))
}

/// Presets that were only in memory are gone after a restart, as the user was
/// told. Nothing else may be left of them.
fn assert_off_and_empty(f: &Fixture) {
    let store = PresetStore::new(f.dir());
    let opened = store.open(f.pins().authorize(None).unwrap(), None).unwrap();
    assert!(opened.old_erased);
    assert_eq!(store.mode(), Mode::MemoryOnly);
    assert!(store.presets().is_empty());
    assert_eq!(f.files(), [SWITCH]);
}

#[test]
fn opening_needs_the_right_pin_even_without_a_list() {
    let (f, store) = Fixture::with_list();
    let id = store.presets()[0].id.clone();
    store.remove(&id).unwrap().save().unwrap();
    assert!(!f.path(VAULT).exists());

    let again = store.open(f.authorize(PIN).unwrap(), Some(pin(PIN)));
    assert!(matches!(again, Err(OpenError::AlreadyOpen)));

    let store = PresetStore::new(f.dir());
    let none = store.open(f.authorize(PIN).unwrap(), None);
    assert!(matches!(none, Err(OpenError::PinRequired)));
    let other = store.open(f.authorize(PIN).unwrap(), Some(pin(NEW)));
    assert!(matches!(other, Err(OpenError::WrongPin)));
    assert_eq!(store.mode(), Mode::Locked);
}

#[test]
fn a_list_that_was_deleted_by_hand_opens_empty_and_keeps_the_rest() {
    let (f, _) = Fixture::with_list();
    fs::write(f.path("settings.json"), b"{}").unwrap();
    fs::remove_file(f.path(VAULT)).unwrap();

    assert!(f.unlocked(PIN).presets().is_empty());

    assert_eq!(f.protection(), Protection::On);
    assert_eq!(f.read("settings.json"), b"{}");
}

#[test]
fn a_list_that_cannot_be_read_can_be_opened_later() {
    let (f, _) = Fixture::with_list();
    fs::rename(f.path(VAULT), f.path("kept")).unwrap();
    fs::create_dir(f.path(VAULT)).unwrap();
    let store = PresetStore::new(f.dir());

    let failed = store.open(f.authorize(PIN).unwrap(), Some(pin(PIN)));

    assert!(matches!(failed, Err(OpenError::List(VaultError::Io(..)))));
    assert_eq!(store.mode(), Mode::Refused);
    fs::remove_dir(f.path(VAULT)).unwrap();
    fs::rename(f.path("kept"), f.path(VAULT)).unwrap();
    store
        .open(f.authorize(PIN).unwrap(), Some(pin(PIN)))
        .unwrap();
    assert_eq!(names(&store.presets()), ["first"]);
}

#[test]
fn without_a_pin_nothing_is_written() {
    let (f, store) = Fixture::without_pin();

    let saved = store.create("second").unwrap().1.save().unwrap();

    assert_eq!(saved, SaveOutcome::MemoryOnly);
    assert_eq!(store.mode(), Mode::MemoryOnly);
    assert!(!store.has_unsaved());
    assert_off_and_empty(&f);
}

#[test]
fn starting_without_a_pin_is_a_first_choice_only() {
    let (f, _) = Fixture::with_list();
    let store = PresetStore::new(f.dir());
    let refused = store.start_without_pin(NoPinConfirmed);
    assert!(matches!(refused, Err(StartWithoutPinError::AlreadyChosen)));

    // The PIN file is lost, the list is not.
    fs::remove_file(f.path(PIN_FILE)).unwrap();
    let refused = store.start_without_pin(NoPinConfirmed);
    assert!(matches!(
        refused,
        Err(StartWithoutPinError::SavedListExists)
    ));
    assert_eq!(f.protection(), Protection::NeverChosen);
    let refused = store.turn_on(pin(NEW));
    assert!(matches!(refused, Err(TurnOnError::Refused(_))));
    assert_eq!(store.mode(), Mode::Refused);

    fs::remove_file(f.path(PIN_FILE)).unwrap();
    let store = PresetStore::new(f.dir());
    store.turn_on(pin(PIN)).unwrap();
    assert_eq!(names(&store.presets()), ["first"], "the same PIN opens it");
}

#[test]
fn turning_on_saves_the_presets_in_memory() {
    let (f, store) = Fixture::without_pin();

    let on = store.turn_on(pin(PIN)).unwrap();

    assert!(on.durable && on.saved.is_ok());
    assert_eq!(store.mode(), Mode::Saved);
    assert_eq!(f.unlocked(PIN).presets(), store.presets());
    assert!(matches!(
        store.turn_on(pin(NEW)),
        Err(TurnOnError::Create(_))
    ));
}

#[test]
fn turning_on_that_cannot_save_keeps_the_presets_for_the_next_save() {
    let (f, store) = Fixture::without_pin();
    let fault = fail(Step::Write, VAULT);

    let on = store.turn_on(pin(PIN)).unwrap();

    assert!(on.saved.is_err());
    assert_eq!(f.protection(), Protection::On);
    assert!(store.has_unsaved());
    drop(fault);
    store.flush().unwrap();
    assert_eq!(names(&f.unlocked(PIN).presets()), ["first"]);
}

#[test]
fn turning_on_that_fails_stays_in_memory() {
    for step in [Step::Create, Step::Write, Step::Rename] {
        let (f, store) = Fixture::without_pin();
        let _fault = fail(step, PIN_FILE);

        assert!(store.turn_on(pin(PIN)).is_err());

        assert_eq!(store.mode(), Mode::MemoryOnly);
        assert_eq!(names(&store.presets()), ["first"]);
        assert_eq!(f.protection(), Protection::Off);
        assert!(!f.path(VAULT).exists());
    }
}

#[test]
fn turning_on_that_is_killed_leaves_off_or_a_pin_that_opens() {
    for stop_at in 0.. {
        let (f, store) = Fixture::without_pin();
        let guard = crash_at(stop_at);
        let _ = store.turn_on(pin(PIN));
        let killed = guard.interrupted();
        drop((guard, store));
        if !killed {
            assert_eq!(names(&f.unlocked(PIN).presets()), ["first"]);
            assert!(stop_at > 10, "{stop_at} steps");
            break;
        }
        match f.protection() {
            Protection::On => {
                let store = f.unlocked(PIN);
                let found = store.presets();
                assert!(found.is_empty() || names(&found) == ["first"]);
                add(&store, "works");
            }
            Protection::Off => assert_off_and_empty(&f),
            Protection::NeverChosen => panic!("step {stop_at}: the choice is lost"),
        }
    }
}

#[test]
fn turning_off_keeps_the_presets_in_memory_and_erases_the_rest() {
    let (f, store) = Fixture::with_list();
    let (list, hash) = (f.witness(VAULT), f.witness(PIN_FILE));
    fs::copy(f.path(PIN_FILE), f.path("pin.tmp")).unwrap();
    fs::copy(f.path(PIN_FILE), f.path(".pin.json.erase-1-2-3.tmp")).unwrap();

    let erased = store
        .turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed)
        .unwrap();

    assert!(erased.saved_list && erased.pin);
    assert!(list.is_overwritten() && hash.is_overwritten());
    assert_eq!(f.protection(), Protection::Off);
    assert_eq!(names(&store.presets()), ["first"]);
    assert_eq!(store.mode(), Mode::MemoryOnly);
    assert_off_and_empty(&f);
}

#[test]
fn turning_off_that_fails_changes_nothing() {
    for (step, file) in [
        (Step::Create, SWITCH),
        (Step::Write, SWITCH),
        (Step::Rename, SWITCH),
        (Step::SyncRename, SWITCH),
    ] {
        let (f, store) = Fixture::with_list();
        let fault = fail(step, file);

        let off = store.turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed);

        drop(fault);
        assert!(matches!(off, Err(TurnOffError::NotStored(_))));
        add(&store, "second");
        assert_eq!(names(&f.unlocked(PIN).presets()), ["first", "second"]);
    }
    let (f, store) = Fixture::with_list();
    let fault = fail_all(&[(Step::RenameErase, PIN_FILE), (Step::Remove, PIN_FILE)]);
    let off = store.turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed);
    drop(fault);
    assert!(matches!(off, Err(TurnOffError::NotStored(_))));
    assert_eq!(names(&f.unlocked(PIN).presets()), ["first"]);
}

#[test]
fn turning_off_reports_what_could_not_be_erased() {
    let (f, store) = Fixture::with_list();
    let fault = fail(Step::RenameErase, VAULT);
    let erased = store
        .turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed)
        .unwrap();
    drop(fault);
    assert!(!erased.saved_list && erased.pin);
    assert!(f.path(VAULT).exists());
    // The next opening finishes it.
    assert_off_and_empty(&f);

    let (f, store) = Fixture::with_list();
    let fault = fail(Step::RenameErase, PIN_FILE);
    let erased = store
        .turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed)
        .unwrap();
    drop(fault);
    assert!(erased.saved_list && !erased.pin);
    assert_eq!(f.protection(), Protection::Off);
}

/// If a power cut can bring the PIN back, its list must still be there.
#[test]
fn turning_off_keeps_the_saved_list_until_the_pin_is_surely_gone() {
    let (f, store) = Fixture::with_list();
    let hash = f.read(PIN_FILE);
    let authorized = f.authorize(PIN).unwrap();
    // The copy, then the hash: rename, sync. The second storing of "off" is
    // killed at its first step.
    let steps_to_hash_removed = 4 + 1;
    let guard = crash_at(steps_to_hash_removed);
    let _ = store.turn_off(authorized, NoPinConfirmed);
    drop(guard);

    assert_eq!(f.protection(), Protection::Off);
    assert!(f.path(VAULT).exists());
    fs::write(f.path(PIN_FILE), hash).unwrap();
    assert_eq!(names(&f.unlocked(PIN).presets()), ["first"]);
}

#[test]
fn turning_off_that_is_killed_never_loses_the_list_while_the_pin_is_on() {
    let steps = kill_everywhere(
        Fixture::with_list,
        |store, authorized| {
            let _ = store.turn_off(authorized, NoPinConfirmed);
        },
        |f, stop_at| match f.protection() {
            Protection::On => assert_eq!(names(&f.unlocked(PIN).presets()), ["first"]),
            Protection::Off => assert_off_and_empty(f),
            Protection::NeverChosen => panic!("step {stop_at}: the choice is lost"),
        },
    );
    // "off" (create, write, rename, sync), hash (rename, sync, overwrite,
    // remove), "off" again, list (rename, sync, overwrite, remove)
    assert_eq!(steps, 16);
}

#[test]
fn a_new_pin_is_not_blocked_by_a_list_that_turning_off_left() {
    let (f, store) = Fixture::with_list();
    let fault = fail(Step::RenameErase, VAULT);
    let _ = store
        .turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed)
        .unwrap();
    let blocked = store.turn_on(pin(NEW));
    assert!(matches!(blocked, Err(TurnOnError::OldList(_))));
    assert_eq!(f.protection(), Protection::Off);
    drop(fault);

    store.turn_on(pin(NEW)).unwrap();

    assert_eq!(names(&f.unlocked(NEW).presets()), ["first"]);
}

#[test]
fn a_reset_erases_list_and_pin_and_nothing_else() {
    for forgot in [true, false] {
        let (f, store) = Fixture::with_list();
        fs::write(f.path("mine.txt"), b"mine").unwrap();
        let id = store.presets()[0].id.clone();
        let mine = file_item(f.path("mine.txt").to_str().unwrap());
        store.add(&id, vec![mine]).unwrap().save().unwrap();
        let _ = f.authorize(NEW);
        let (list, hash) = (f.witness(VAULT), f.witness(PIN_FILE));

        let by = if forgot {
            ResetBy::ForgotPin(ForgotPinConfirmed)
        } else {
            ResetBy::Pin(f.authorize(PIN).unwrap())
        };
        let erased = store.reset(by).unwrap();

        assert!(erased.saved_list && erased.pin);
        assert!(list.is_overwritten() && hash.is_overwritten());
        assert_eq!(f.files(), ["mine.txt"]);
        assert_eq!(f.protection(), Protection::NeverChosen);
        assert_eq!(store.mode(), Mode::Locked);
        assert!(store.presets().is_empty());
        store.turn_on(pin(NEW)).unwrap();
        add(&store, "again");
        assert_eq!(names(&f.unlocked(NEW).presets()), ["again"]);
    }
}

#[test]
fn a_reset_works_without_a_pin_and_with_damaged_files() {
    let (f, store) = Fixture::without_pin();
    reset(&store).unwrap();
    assert_eq!(f.protection(), Protection::NeverChosen);

    let (f, _) = Fixture::with_list();
    for name in [PIN_FILE, VAULT, "lockout.json", SWITCH] {
        fs::write(f.path(name), b"damaged").unwrap();
    }
    // A copy that cannot be erased does not stop it.
    fs::create_dir(f.path("pin.tmp")).unwrap();
    let erased = reset(&PresetStore::new(f.dir())).unwrap();
    assert!(!erased.pin);
    assert_eq!(f.protection(), Protection::NeverChosen);
    assert_eq!(f.files(), ["pin.tmp"]);
}

#[test]
fn a_reset_that_cannot_remove_the_list_changes_nothing() {
    let (f, store) = Fixture::with_list();
    let fault = fail(Step::RenameErase, VAULT);
    let failed = reset(&store);
    drop(fault);

    assert!(matches!(
        failed,
        Err(crate::core::pin::ResetError::SavedList(_))
    ));
    add(&store, "second");
    assert_eq!(names(&f.unlocked(PIN).presets()), ["first", "second"]);
}

#[test]
fn a_reset_that_is_killed_can_be_repeated() {
    let steps = kill_everywhere(
        Fixture::with_list,
        |store, _| {
            let _ = reset(store);
        },
        |f, stop_at| {
            match f.protection() {
                Protection::On => {
                    let found = f.unlocked(PIN).presets();
                    // Only a kill before the list was renamed keeps it.
                    assert_eq!(found.len(), usize::from(stop_at == 0), "step {stop_at}");
                }
                Protection::NeverChosen => assert!(!f.path(VAULT).exists()),
                Protection::Off => panic!("step {stop_at}: nobody chose off"),
            }
            reset(&PresetStore::new(f.dir())).unwrap();
            assert_eq!(f.protection(), Protection::NeverChosen);
            assert!(f.files().is_empty(), "step {stop_at}: {:?}", f.files());
        },
    );
    // list (4), switch, hash (4), lockout
    assert_eq!(steps, 10);
}
