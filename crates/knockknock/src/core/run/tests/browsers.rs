//! Browser profiles in a run. The profiles are temporary folders and which
//! browser is open is made up; collecting, checking and deleting are real.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use super::*;
use crate::core::settings::SettingsStore;
use crate::core::{DeletionMethod, WriteCheck};

const PARTS: [&str; 3] = ["Cache/data", "Cookies", "History"];
const KEPT: [&str; 3] = ["Bookmarks", "Extensions/extension", "Local Storage/leveldb"];

/// A profile of the preset, with files that deleting it takes and files that
/// stay.
fn profile(fixture: &Fixture, browser: &str, name: &str) -> PathBuf {
    let path = fixture.root.join(name);
    for part in PARTS.iter().chain(&KEPT) {
        let file = path.join(part);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, format!("{name}: {part}")).unwrap();
    }
    fixture.add(profile_item(browser, &path));
    path
}

fn profile_item(browser: &str, path: &Path) -> Item {
    Item::BrowserProfile {
        browser_id: browser.to_string(),
        profile_path: path.to_str().unwrap().to_string(),
    }
}

pub(super) fn chrome(fixture: &Fixture) -> PathBuf {
    profile(fixture, "chrome", "chrome/Default")
}

fn second_chrome(fixture: &Fixture) -> PathBuf {
    profile(fixture, "chrome", "chrome/Profile 1")
}

fn firefox(fixture: &Fixture) -> PathBuf {
    profile(fixture, "firefox", "firefox/a.default")
}

/// Every file below `folder` with its content.
fn contents(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(contents(&path));
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

/// The parts are gone and everything else is as it was.
fn assert_cleaned(path: &Path, before: &BTreeMap<PathBuf, Vec<u8>>) {
    let mut expected = before.clone();
    for part in PARTS {
        assert!(expected.remove(&path.join(part)).is_some());
    }
    assert_eq!(contents(path), expected);
}

fn result_of<'a>(finished: &'a Finished, path: &Path) -> &'a RootResultDto {
    let items = match &finished.end {
        End::Reported { items, .. } | End::Broke { items, .. } => items,
    };
    let path = path.to_str().unwrap();
    items
        .iter()
        .find(|item| item.requested_path == path)
        .unwrap_or_else(|| panic!("no result for {path}: {items:?}"))
}

fn reasons(item: &RootResultDto) -> Vec<FailureReason> {
    item.failures.iter().map(|failure| failure.reason).collect()
}

/// Refused before a file of it was touched.
fn assert_left_alone(finished: &Finished, path: &Path, before: &BTreeMap<PathBuf, Vec<u8>>) {
    let item = result_of(finished, path);
    assert_eq!(item.status, RootStatus::Failed);
    assert_eq!(reasons(item), [FailureReason::BrowserNotClosed]);
    assert_eq!(&contents(path), before);
}

fn assert_not_started(finished: &Finished, path: &Path, before: &BTreeMap<PathBuf, Vec<u8>>) {
    let item = result_of(finished, path);
    assert_eq!(item.status, RootStatus::NotStarted);
    assert!(item.failures.is_empty());
    assert_eq!(&contents(path), before);
}

/// Call `act` at the `nth` step of this name.
fn at_step(
    fixture: &Fixture,
    name: &'static str,
    nth: usize,
    mut act: impl FnMut() + Send + 'static,
) {
    let mut seen = 0;
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, step| {
        if step == name {
            seen += 1;
            if seen == nth {
                act();
            }
        }
    }));
}

/// Call `act` after the `nth` look at whether a browser is closed. Of the
/// first profile, which has three files, the fourth is before its last file.
fn after_check(fixture: &Fixture, nth: usize, mut act: impl FnMut() + Send + 'static) {
    fixture.browsers().on_check = Some(Box::new(move |check| {
        if check == nth {
            act();
        }
    }));
}

#[test]
fn profiles_are_deleted_after_the_files_and_only_of_the_chosen_parts() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let cleaned = chrome(&fixture);
    let other = fixture.root.join("chrome/Profile 1");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("History"), b"not selected").unwrap();
    let before = contents(&cleaned);
    let review = fixture.review();
    assert_eq!(review.counts().profiles, 1);

    let events = fixture.run(&review, None);

    assert!(!file.exists());
    assert_cleaned(&cleaned, &before);
    assert_eq!(fs::read(other.join("History")).unwrap(), b"not selected");
    fixture.assert_neighbour();
    assert!(matches!(
        events[0],
        RunEvent::Started {
            files: 1,
            folders: 0,
            profiles: 1,
            trash: 0,
            clipboard: false,
        }
    ));
    let order: Vec<bool> = events
        .iter()
        .filter_map(|event| match event {
            RunEvent::File { path, .. } => Some(path.starts_with(&cleaned)),
            _ => None,
        })
        .collect();
    assert_eq!(order, [false, true, true, true]);
    let finished = finished(&events);
    let End::Reported { run_ids, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert_eq!(run_ids.len(), 2);
    let result = result_of(finished, &cleaned);
    assert!(deleted(result.status));
    assert_eq!(
        result.files_overwritten + result.files_may_be_recoverable,
        3
    );
    assert!(!result.root_removed, "the profile folder stays");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RunEvent::Item(_)))
            .count(),
        2
    );
    assert!(finished.retry.is_none() && !finished.stopped);
    assert!(fixture.browsers().asked_to_close.is_empty());
}

/// What the scan says would be deleted is what a run removes.
#[test]
fn the_count_of_a_profile_is_what_a_run_removes() {
    let fixture = Fixture::new();
    let path = chrome(&fixture);
    fs::write(path.join("Login Data"), b"passwords").unwrap();
    fs::create_dir_all(path.join("Network")).unwrap();
    fs::write(path.join("Network/Cookies"), b"more").unwrap();
    let before = contents(&path);
    let (sender, received) = channel();
    let item = profile_item("chrome", &path);
    let mut scanner = Scanner::default();
    let _ = scanner.start(
        vec![item],
        Places::standing_in(vec![path.clone()]),
        move |update| sender.send(update.event).unwrap(),
    );
    let tally = received
        .iter()
        .find_map(|event| match event {
            Event::Item {
                result, done: true, ..
            } => Some(result.tally),
            _ => None,
        })
        .unwrap();

    let events = fixture.run(&fixture.review(), None);

    let after = contents(&path);
    let removed: Vec<_> = before
        .iter()
        .filter(|(file, _)| !after.contains_key(*file))
        .collect();
    assert_eq!(tally.files, removed.len() as u64);
    assert_eq!(
        tally.bytes,
        removed
            .iter()
            .map(|(_, content)| content.len() as u64)
            .sum::<u64>()
    );
    let result = result_of(finished(&events), &path);
    assert_eq!(
        result.files_overwritten + result.files_may_be_recoverable,
        tally.files
    );
}

#[test]
fn an_announced_browser_is_closed_once_for_all_its_profiles() {
    let fixture = Fixture::new();
    let paths = [chrome(&fixture), second_chrome(&fixture)];
    let closed = firefox(&fixture);
    let before = paths.clone().map(|path| contents(&path));
    fixture.browsers().open.insert("chrome");
    let review = fixture.review();
    assert_eq!(review.browsers_to_close().len(), 1);

    let events = fixture.run(&review, None);

    assert_cleaned(&paths[0], &before[0]);
    assert_cleaned(&paths[1], &before[1]);
    assert!(deleted(result_of(finished(&events), &closed).status));
    assert_eq!(
        fixture.browsers().asked_to_close,
        [("chrome".to_string(), paths.to_vec())]
    );
}

#[test]
fn a_browser_opened_after_the_review_is_not_closed() {
    let fixture = Fixture::new();
    let open = chrome(&fixture);
    let other = firefox(&fixture);
    let (before, other_before) = (contents(&open), contents(&other));
    let review = fixture.review();
    fixture.browsers().open.insert("chrome");

    let events = fixture.run(&review, None);

    assert!(fixture.browsers().asked_to_close.is_empty());
    let finished = finished(&events);
    assert_left_alone(finished, &open, &before);
    assert_cleaned(&other, &other_before);
    fixture.assert_neighbour();
    assert!(finished.retry.is_some());
}

/// The processes cannot be listed: nothing is announced, and nothing is known
/// to be closed.
#[test]
fn a_browser_in_an_unknown_state_is_neither_closed_nor_touched() {
    let fixture = Fixture::new();
    let unknown = chrome(&fixture);
    let before = contents(&unknown);
    fixture.browsers().unknown.insert("chrome");
    let review = fixture.review();

    let events = fixture.run(&review, None);

    assert!(fixture.browsers().asked_to_close.is_empty());
    assert_left_alone(finished(&events), &unknown, &before);
}

#[test]
fn a_browser_that_does_not_close_keeps_its_data_and_the_others_go_on() {
    let fixture = Fixture::new();
    let stays = [chrome(&fixture), second_chrome(&fixture)];
    let other = firefox(&fixture);
    let before = stays.clone().map(|path| contents(&path));
    let other_before = contents(&other);
    fixture.browsers().open.insert("chrome");
    fixture.browsers().refuses_to_close = true;

    let events = fixture.run(&fixture.review(), None);

    let finished = finished(&events);
    assert_left_alone(finished, &stays[0], &before[0]);
    assert_left_alone(finished, &stays[1], &before[1]);
    assert_cleaned(&other, &other_before);
    assert_eq!(fixture.browsers().asked_to_close.len(), 1);
}

#[test]
fn a_browser_opened_between_two_profiles_keeps_the_second() {
    let fixture = Fixture::new();
    let first = chrome(&fixture);
    let second = second_chrome(&fixture);
    let (before, second_before) = (contents(&first), contents(&second));
    fixture.browsers().open.insert("chrome");
    let review = fixture.review();
    let browsers = fixture.browsers.clone();
    after_check(&fixture, 1 + PARTS.len(), move || {
        browsers.lock().unwrap().open.insert("chrome");
    });

    let events = fixture.run(&review, None);

    assert_cleaned(&first, &before);
    assert_left_alone(finished(&events), &second, &second_before);
    assert_eq!(
        fixture.browsers().asked_to_close.len(),
        1,
        "not closed again"
    );
}

#[test]
fn a_browser_opened_while_its_profile_is_deleted_keeps_the_rest() {
    let fixture = Fixture::new();
    let path = chrome(&fixture);
    let before = contents(&path);
    let review = fixture.review();
    let browsers = fixture.browsers.clone();
    after_check(&fixture, 2, move || {
        browsers.lock().unwrap().open.insert("chrome");
    });

    let events = fixture.run(&review, None);

    let item = result_of(finished(&events), &path);
    assert_eq!(item.status, RootStatus::Failed);
    assert_eq!(reasons(item), [FailureReason::BrowserNotClosed; 2]);
    assert_eq!(item.files_overwritten + item.files_may_be_recoverable, 1);
    assert_eq!(contents(&path).len(), before.len() - 1);
}

#[test]
fn a_stop_during_the_files_leaves_every_profile_and_closes_nothing() {
    let fixture = Fixture::new();
    fixture.file("a.txt");
    let path = chrome(&fixture);
    let before = contents(&path);
    fixture.browsers().open.insert("chrome");
    let review = fixture.review();
    let runner = fixture.runner.clone();
    at_step(&fixture, "remove", 1, move || {
        runner.stop(None).unwrap();
    });

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    assert!(finished.stopped && finished.retry.is_some());
    assert_not_started(finished, &path, &before);
    assert!(fixture.browsers().asked_to_close.is_empty());
}

#[test]
fn a_stop_while_a_browser_closes_leaves_its_profiles() {
    let fixture = Fixture::new();
    let path = chrome(&fixture);
    let before = contents(&path);
    fixture.browsers().open.insert("chrome");
    let review = fixture.review();
    let runner = fixture.runner.clone();
    fixture.browsers().on_close = Some(Box::new(move || {
        runner.stop(None).unwrap();
    }));

    let events = fixture.run(&review, None);

    assert_not_started(finished(&events), &path, &before);
}

#[test]
fn a_stop_after_a_profile_leaves_the_rest_and_closes_no_more() {
    let fixture = Fixture::new();
    let first = chrome(&fixture);
    let second = second_chrome(&fixture);
    let other = firefox(&fixture);
    let before = contents(&first);
    let (second_before, other_before) = (contents(&second), contents(&other));
    fixture.browsers().open.extend(["chrome", "firefox"]);
    let review = fixture.review();
    let runner = fixture.runner.clone();
    after_check(&fixture, 1 + PARTS.len(), move || {
        runner.stop(None).unwrap();
    });

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    assert_cleaned(&first, &before);
    assert_not_started(finished, &second, &second_before);
    assert_not_started(finished, &other, &other_before);
    let asked = fixture.browsers().asked_to_close.clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "chrome");
}

#[test]
fn a_profile_taken_out_during_the_run_is_left_alone_and_named() {
    let fixture = Fixture::new();
    fixture.file("a.txt");
    let kept = chrome(&fixture);
    let taken = firefox(&fixture);
    let (before, taken_before) = (contents(&kept), contents(&taken));
    fixture.browsers().open.insert("firefox");
    let review = fixture.review();
    let (presets, id) = (fixture.presets.clone(), fixture.id.clone());
    let item = profile_item("firefox", &taken);
    let removed = item.clone();
    at_step(&fixture, "remove", 1, move || {
        let _ = presets
            .remove_items(&id, std::slice::from_ref(&removed))
            .unwrap();
    });

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    assert_cleaned(&kept, &before);
    assert_eq!(contents(&taken), taken_before);
    assert_eq!(finished.left_out.len(), 1);
    assert_eq!(finished.left_out[0].item, item);
    assert!(finished.retry.is_none());
    assert!(fixture.browsers().asked_to_close.is_empty());
}

#[test]
fn a_profile_taken_out_while_its_browser_closes_is_left_alone() {
    let fixture = Fixture::new();
    let taken = chrome(&fixture);
    let before = contents(&taken);
    fixture.browsers().open.insert("chrome");
    let review = fixture.review();
    let (presets, id) = (fixture.presets.clone(), fixture.id.clone());
    let item = profile_item("chrome", &taken);
    fixture.browsers().on_close = Some(Box::new(move || {
        let _ = presets
            .remove_items(&id, std::slice::from_ref(&item))
            .unwrap();
    }));

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    assert_eq!(contents(&taken), before);
    assert_eq!(finished.left_out.len(), 1);
}

#[test]
fn a_part_that_fails_is_named_and_the_other_profiles_go_on() {
    let fixture = Fixture::new();
    let failing = chrome(&fixture);
    let other = firefox(&fixture);
    let (before, other_before) = (contents(&failing), contents(&other));
    fs::hard_link(failing.join("Cookies"), fixture.root.join("other-name")).unwrap();

    let events = fixture.run(&fixture.review(), None);

    let finished = finished(&events);
    let item = result_of(finished, &failing);
    assert_eq!(item.status, RootStatus::Failed);
    assert_eq!(reasons(item), [FailureReason::HardLink]);
    assert_eq!(
        item.failures[0].path,
        failing.join("Cookies").to_str().unwrap()
    );
    assert_eq!(item.files_overwritten + item.files_may_be_recoverable, 2);
    assert_eq!(
        fs::read(failing.join("Cookies")).unwrap(),
        before[&failing.join("Cookies")]
    );
    assert_cleaned(&other, &other_before);
    let retry = finished.retry.as_ref().unwrap();
    let retried = format!("{retry:?}");
    assert!(retried.contains("chrome") && !retried.contains("firefox"));
}

#[test]
fn a_profile_with_nothing_to_delete_or_gone_is_not_reported_as_deleted() {
    let fixture = Fixture::new();
    let empty = chrome(&fixture);
    for part in PARTS {
        fs::remove_file(empty.join(part)).unwrap();
    }
    let gone = firefox(&fixture);
    let before = contents(&empty);
    let review = fixture.review();
    fs::remove_dir_all(&gone).unwrap();

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    for path in [&empty, &gone] {
        let item = result_of(finished, path);
        assert_eq!(item.status, RootStatus::Failed);
        assert_eq!(reasons(item), [FailureReason::NotFound]);
    }
    assert_eq!(contents(&empty), before);
}

#[test]
fn what_is_tried_again_is_what_failed_or_was_not_started() {
    let fixture = Fixture::new();
    let done = firefox(&fixture);
    let failed = chrome(&fixture);
    let review = fixture.review();
    fixture.browsers().open.insert("chrome");

    let events = fixture.run(&review, None);

    let End::Reported { items, .. } = &finished(&events).end else {
        panic!("{events:?}");
    };
    assert_eq!(items[0].requested_path, failed.to_str().unwrap());
    let retry = format!("{:?}", finished(&events).retry);
    assert!(retry.contains("chrome") && !retry.contains("firefox"));
    assert!(!done.join("History").exists());

    fixture.browsers().open.clear();
    let again = Source::Retry(retry_of(events));
    let review = fixture.reviews.request(again).run().unwrap();
    assert_eq!(review.counts().profiles, 1);
    fixture.run(&review, None);
    assert!(!failed.join("History").exists());
}

fn retry_of(events: Vec<RunEvent>) -> crate::core::review::Retry {
    match events.into_iter().last() {
        Some(RunEvent::Finished(finished)) => finished.retry.unwrap(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_panic_among_the_profiles_keeps_what_is_known() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let done = chrome(&fixture);
    let broken = firefox(&fixture);
    let never = second_chrome(&fixture);
    let (before, broken_before) = (contents(&done), contents(&broken));
    fixture.browsers().open.insert("firefox");
    let review = fixture.review();
    fixture.browsers().on_close = Some(Box::new(|| panic!("a fault while closing")));

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    let End::Broke { items, unknown, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert_eq!(items.len(), 2);
    assert!(!file.exists());
    assert_cleaned(&done, &before);
    let paths: Vec<&str> = unknown.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(paths, [broken.to_str().unwrap(), never.to_str().unwrap()]);
    assert_eq!(contents(&broken), broken_before);
    assert!(finished.retry.is_some());
}

/// After a fault in the file deletion nothing else is started.
#[test]
fn a_panic_among_the_files_leaves_the_profiles_not_started() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let path = chrome(&fixture);
    let before = contents(&path);
    fixture.browsers().open.insert("chrome");
    let review = fixture.review();
    at_step(&fixture, "remove", 1, || panic!("a fault in the engine"));

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    let End::Broke { unknown, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].path, file.to_str().unwrap());
    assert_not_started(finished, &path, &before);
    assert!(fixture.browsers().asked_to_close.is_empty());
}

#[test]
fn the_reviewed_write_check_reaches_a_profile() {
    let fixture = Fixture::new();
    let mut settings = SettingsStore::load(fixture.dir.clone());
    settings.set_write_check(WriteCheck::Full).unwrap();
    chrome(&fixture);
    let review = fixture.review();
    // Changed after the review: the run keeps what was reviewed.
    settings.set_write_check(WriteCheck::Off).unwrap();

    let events = fixture.run(&review, None);

    let checks: Vec<bool> = events
        .iter()
        .filter_map(|event| match event {
            RunEvent::Step {
                step: Step::Checking { sample, .. },
                ..
            } => Some(*sample),
            _ => None,
        })
        .collect();
    assert_eq!(checks, [false; PARTS.len()]);
}

/// Three passes exist only on a magnetic disk. Elsewhere the engine refuses
/// them, which shows as well that the method arrived.
#[test]
fn the_reviewed_method_reaches_a_profile() {
    let fixture = Fixture::new();
    fixture.drives.magnetic.store(true, Ordering::Relaxed);
    let mut settings = SettingsStore::load(fixture.dir.clone());
    settings
        .set_overwrite_method(DeletionMethod::LegacyThreePass)
        .unwrap();
    let path = chrome(&fixture);
    // Large enough for the engine to report progress, which names the passes.
    fs::write(path.join("History"), vec![7; 2 * 1024 * 1024]).unwrap();
    let review = fixture.review();
    settings
        .set_overwrite_method(DeletionMethod::Automatic)
        .unwrap();

    let events = fixture.run(&review, None);

    let three_passes = events
        .iter()
        .any(|event| matches!(event, RunEvent::Progress { passes: 3, .. }));
    let refused =
        reasons(result_of(finished(&events), &path)).contains(&FailureReason::UnsupportedMethod);
    assert!(three_passes || refused, "{events:?}");
}
