//! The rules for presets, and saving them.

use super::*;

fn bin_and(path: &str) -> Vec<Item> {
    vec![Item::RecycleBin, file_item(path)]
}

#[test]
fn names_are_trimmed_not_empty_and_unique() {
    let (_f, store) = Fixture::without_pin();
    let (id, _) = store.create("  Work \n").unwrap();

    assert_eq!(names(&store.presets()), ["first", "Work"]);
    for name in ["", " \t"] {
        assert!(matches!(store.create(name), Err(EditError::NameEmpty)));
        assert!(matches!(store.rename(&id, name), Err(EditError::NameEmpty)));
    }
    for name in ["first", " FIRST "] {
        assert!(matches!(store.create(name), Err(EditError::NameTaken)));
        assert!(matches!(store.rename(&id, name), Err(EditError::NameTaken)));
    }
    // Its own name is not taken.
    let _ = store.rename(&id, "work").unwrap();
    assert_eq!(names(&store.presets()), ["first", "work"]);
    assert_eq!(store.presets()[1].id, id);
}

#[test]
fn an_item_is_kept_once_per_preset() {
    let (_f, store) = Fixture::without_pin();
    let first = store.presets()[0].id.clone();
    let (second, _) = store.create("second").unwrap();

    let mut twice = bin_and("a");
    twice.extend(bin_and("a"));
    let _ = store.add(&first, twice).unwrap();
    let _ = store.add(&first, bin_and("a")).unwrap();
    let _ = store.add(&second, bin_and("a")).unwrap();

    for preset in store.presets() {
        assert_eq!(preset.items, bin_and("a"));
    }

    // The path has become a folder since.
    let folder = Item::Path {
        path: "a".into(),
        kind: PathKind::Directory,
    };
    let _ = store.add(&first, vec![folder.clone()]).unwrap();
    assert_eq!(store.presets()[0].items, [Item::RecycleBin, folder]);
}

#[test]
fn removing_forgets_items_and_presets_but_touches_no_file() {
    let (f, store) = Fixture::with_list();
    fs::write(f.path("mine.txt"), b"mine").unwrap();
    let mine = file_item(f.path("mine.txt").to_str().unwrap());
    let id = store.presets()[0].id.clone();
    let _ = store
        .add(&id, vec![mine.clone(), Item::RecycleBin])
        .unwrap();

    let _ = store
        .remove_items(&id, std::slice::from_ref(&mine))
        .unwrap();
    assert_eq!(store.presets()[0].items, [Item::RecycleBin]);
    let _ = store.add(&id, vec![mine]).unwrap();
    store.remove(&id).unwrap().save().unwrap();

    assert!(store.presets().is_empty());
    assert!(matches!(store.remove(&id), Err(EditError::NoSuchPreset)));
    assert_eq!(f.read("mine.txt"), b"mine");
    assert!(!f.path(VAULT).exists());
}

#[test]
fn a_change_is_saved_and_there_after_a_restart() {
    let (f, store) = Fixture::with_list();
    let id = store.presets()[0].id.clone();

    let unsaved = store.add(&id, bin_and("a")).unwrap();
    assert!(store.has_unsaved());
    unsaved.save().unwrap();

    assert!(!store.has_unsaved());
    assert_eq!(f.unlocked(PIN).presets(), store.presets());
}

#[test]
fn saving_without_a_change_writes_nothing() {
    let (f, store) = Fixture::with_list();
    let before = f.read(VAULT);
    store.flush().unwrap();
    assert_eq!(f.read(VAULT), before);
}

#[test]
fn a_failed_save_keeps_the_change_for_the_next_one() {
    for step in [
        Step::Create,
        Step::Write,
        Step::Sync,
        Step::Replace,
        Step::SyncRename,
    ] {
        let (f, store) = Fixture::with_list();
        let fault = fail(step, VAULT);

        let failed = store.create("second").unwrap().1.save();

        assert!(matches!(failed, Err(SaveError::List(_))), "{step:?}");
        assert!(store.flush().is_err(), "{step:?}");
        assert!(store.has_unsaved());
        assert_eq!(names(&store.presets()), ["first", "second"]);
        drop(fault);
        add(&store, "third");
        assert!(!store.has_unsaved());
        let saved = f.unlocked(PIN).presets();
        assert_eq!(names(&saved), ["first", "second", "third"], "{step:?}");
    }
}

/// Saves run in any order and at once; each must return only when its own
/// change is on disk, and none may bring an older state back.
#[test]
fn saves_at_the_same_time_never_lose_a_change() {
    let (f, store) = Fixture::with_list();
    let before = store.clone();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (f, store) = (&f, store.clone());
            scope.spawn(move || {
                let name = format!("preset {n}");
                store.create(&name).unwrap().1.save().unwrap();
                let saved = f.vault().load(&pin(PIN)).unwrap().presets;
                assert!(names(&saved).contains(&name.as_str()));
            });
        }
    });
    assert!(!store.has_unsaved());
    assert_eq!(before.presets().len(), 9);
    assert_eq!(f.unlocked(PIN).presets(), store.presets());
}

#[test]
fn nothing_is_open_before_opening() {
    let (f, _) = Fixture::with_list();
    let store = PresetStore::new(f.dir());
    let before = f.read(VAULT);

    assert_eq!(store.mode(), Mode::Locked);
    assert!(matches!(store.create("x"), Err(EditError::NotOpen)));
    assert!(matches!(store.flush(), Err(SaveError::NotOpen)));
    assert_eq!(f.read(VAULT), before);
}

/// Otherwise the list would be saved under a PIN that the app does not accept.
#[test]
fn a_save_needs_the_pin_that_is_stored() {
    let (f, store) = Fixture::with_list();
    let other = f.unlocked(PIN);
    other
        .change_pin(f.authorize(PIN).unwrap(), &pin(PIN), pin(NEW))
        .unwrap();
    let before = f.read(VAULT);

    let late = store.create("late").unwrap().1.save();

    assert!(matches!(late, Err(SaveError::OtherPin)), "{late:?}");
    assert_eq!(f.read(VAULT), before);

    other.reset(ResetBy::ForgotPin(ForgotPinConfirmed)).unwrap();
    assert!(matches!(store.flush(), Err(SaveError::OtherPin)));
    assert!(f.files().is_empty());
}

/// Prints how long a large selection takes to be added and taken out again.
#[test]
#[ignore = "a measurement, not a check"]
fn many_items_at_once() {
    let (_f, store) = Fixture::without_pin();
    let id = store.presets()[0].id.clone();
    let items: Vec<Item> = (0..100_000)
        .map(|number| file_item(&format!("C:/Users/someone/Pictures/IMG_{number:06}.jpeg")))
        .collect();

    let start = std::time::Instant::now();
    let _ = store.add(&id, items.clone()).unwrap();
    let added = start.elapsed();
    let start = std::time::Instant::now();
    let _ = store.remove_items(&id, &items).unwrap();
    let removed = start.elapsed();

    assert!(store.presets()[0].items.is_empty());
    eprintln!("100,000 items: added in {added:?}, removed in {removed:?}");
}
