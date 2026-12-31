//! Chosen files and folders that hold, or lie in, the data of a browser. The
//! data folders are `chrome` and `firefox` below the temporary folder, or below
//! its folder `far`.

use super::*;

/// A profile with two files, not chosen by itself.
fn profile(fixture: &Fixture, name: &str) -> PathBuf {
    let path = fixture.root.join(name);
    fs::create_dir_all(path.join("Cache")).unwrap();
    for part in ["Cache/data", "Bookmarks"] {
        fs::write(path.join(part), part).unwrap();
    }
    path
}

fn folder(fixture: &Fixture, name: &str) -> PathBuf {
    let path = fixture.root.join(name);
    fixture.add(item(&path, PathKind::Directory));
    path
}

fn choose_profile(fixture: &Fixture, path: &Path) {
    fixture.add(Item::BrowserProfile {
        browser_id: "chrome".into(),
        profile_path: path.to_str().unwrap().into(),
    });
}

fn announced(review: &Review) -> Vec<&str> {
    let browsers = review.browsers_to_close().iter();
    browsers
        .map(|browser| browser.browser_id.as_str())
        .collect()
}

/// The browsers the review names for the item of this path.
fn needed_for<'a>(review: &'a Review, path: &Path) -> &'a [&'static str] {
    let path = path.to_str().unwrap();
    review
        .items()
        .iter()
        .find(|entry| matches!(entry.item(), Item::Path { path: p, .. } if p == path))
        .expect("no such item")
        .browser_data()
}

fn result_at<'a>(events: &'a [RunEvent], path: &Path) -> &'a RootResultDto {
    reported(finished(events))
        .iter()
        .find(|item| item.requested_path == path.to_str().unwrap())
        .expect("no result")
}

/// Untouched, and said why.
fn assert_refused(events: &[RunEvent], path: &Path) {
    let result = result_at(events, path);
    assert_eq!(result.status, RootStatus::Failed);
    let reasons: Vec<_> = result.failures.iter().map(|f| f.reason).collect();
    assert_eq!(reasons, [FailureReason::BrowserNotClosed]);
    assert_eq!(
        result.files_overwritten + result.files_may_be_recoverable,
        0
    );
}

/// Note whether Chrome was open at any step on a file below `below`.
fn watch_open(fixture: &Fixture, below: PathBuf) -> Arc<Mutex<bool>> {
    let browsers = fixture.browsers.clone();
    let touched = Arc::new(Mutex::new(false));
    let seen = touched.clone();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |path, _| {
        if path.starts_with(&below) && browsers.lock().unwrap().open.contains("chrome") {
            *seen.lock().unwrap() = true;
        }
    }));
    touched
}

#[test]
fn a_folder_of_browser_data_is_announced_and_deleted_after_closing() {
    let fixture = Fixture::new();
    let inside = profile(&fixture, "chrome/Default");
    let chosen = folder(&fixture, "chrome");
    fixture.browsers().open.insert("chrome");
    let touched = watch_open(&fixture, chosen.clone());

    let review = fixture.review();
    assert_eq!(announced(&review), ["chrome"]);
    assert_eq!(needed_for(&review, &chosen), ["chrome"]);
    let events = fixture.run(&review, None);

    assert!(
        !*touched.lock().unwrap(),
        "touched while the browser was open"
    );
    assert!(!inside.exists() && !chosen.exists());
    assert_eq!(fixture.browsers().asked_to_close.len(), 1);
    assert!(deleted(result_at(&events, &chosen).status));
}

#[test]
fn a_folder_and_a_profile_inside_it_are_both_reported_truly() {
    let fixture = Fixture::new();
    let inside = profile(&fixture, "chrome/Default");
    let chosen = folder(&fixture, "chrome");
    choose_profile(&fixture, &inside);
    fixture.browsers().open.insert("chrome");
    let touched = watch_open(&fixture, chosen.clone());

    let review = fixture.review();
    let events = fixture.run(&review, None);

    assert!(
        !*touched.lock().unwrap(),
        "touched while the browser was open"
    );
    assert!(!chosen.exists());
    assert_eq!(statuses(finished(&events)).len(), 2);
    for status in statuses(finished(&events)) {
        assert!(deleted(status), "{:?}", reported(finished(&events)));
    }
    assert_eq!(fixture.browsers().asked_to_close.len(), 1);
}

#[test]
fn a_browser_that_stays_open_keeps_its_folder_and_the_rest_is_deleted() {
    let fixture = Fixture::new();
    let inside = profile(&fixture, "chrome/Default");
    let chosen = folder(&fixture, "chrome");
    let other = fixture.file("a.txt");
    {
        let mut browsers = fixture.browsers();
        browsers.open.insert("chrome");
        browsers.refuses_to_close = true;
    }

    let review = fixture.review();
    let events = fixture.run(&review, None);

    assert_refused(&events, &chosen);
    assert!(inside.join("Cache/data").exists() && !other.exists());
    fixture.assert_neighbour();
}

#[test]
fn a_browser_that_was_not_announced_keeps_its_data() {
    for unknown in [false, true] {
        let fixture = Fixture::new();
        let inside = profile(&fixture, "chrome/Default");
        let file = inside.join("Bookmarks");
        fixture.add(item(&file, PathKind::File));
        let review = fixture.review();
        assert_eq!(announced(&review), [""; 0]);
        assert_eq!(needed_for(&review, &file), ["chrome"]);
        if unknown {
            fixture.browsers().unknown.insert("chrome");
        } else {
            fixture.browsers().open.insert("chrome");
        }

        let events = fixture.run(&review, None);

        assert_refused(&events, &file);
        assert_eq!(fs::read(&file).unwrap(), b"Bookmarks");
        assert!(fixture.browsers().asked_to_close.is_empty());
    }
}

#[test]
fn a_browser_opened_part_way_keeps_the_rest_of_its_folder() {
    let fixture = Fixture::new();
    profile(&fixture, "chrome/Default");
    let chosen = folder(&fixture, "chrome");
    let review = fixture.review();
    let browsers = fixture.browsers.clone();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, step| {
        if step == "remove" {
            browsers.lock().unwrap().open.insert("chrome");
        }
    }));

    let events = fixture.run(&review, None);

    assert_eq!(result_at(&events, &chosen).status, RootStatus::Failed);
    assert_eq!(walk_files(&chosen), 1, "only the file in hand is gone");
}

fn walk_files(folder: &Path) -> usize {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| if path.is_dir() { walk_files(&path) } else { 1 })
        .sum()
}

#[test]
fn a_folder_far_above_needs_every_browser_in_it() {
    let fixture = Fixture::new();
    profile(&fixture, "far/chrome/Default");
    profile(&fixture, "far/firefox/a.default");
    let chosen = folder(&fixture, "far");
    fixture.browsers().open.insert("chrome");
    fixture.browsers().unknown.insert("firefox");

    let review = fixture.review();
    assert_eq!(needed_for(&review, &chosen), ["chrome", "firefox"]);
    let events = fixture.run(&review, None);

    assert_refused(&events, &chosen);
    assert_eq!(walk_files(&chosen), 4);
    // Closing Chrome would have been for nothing.
    assert!(fixture.browsers().asked_to_close.is_empty());

    fixture.browsers().unknown.clear();
    fixture.browsers().open.insert("firefox");
    let review = fixture.review();
    assert_eq!(announced(&review), ["chrome", "firefox"]);
    fixture.run(&review, None);
    assert!(!chosen.exists());
}

#[test]
fn a_file_inside_a_chosen_profile_and_the_profile_are_both_deleted() {
    let fixture = Fixture::new();
    let inside = profile(&fixture, "chrome/Default");
    let file = inside.join("Bookmarks");
    fixture.add(item(&file, PathKind::File));
    choose_profile(&fixture, &inside);

    let review = fixture.review();
    let events = fixture.run(&review, None);

    for status in statuses(finished(&events)) {
        assert!(deleted(status), "{:?}", reported(finished(&events)));
    }
    assert!(!file.exists() && !inside.join("Cache/data").exists());
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn another_spelling_of_a_data_folder_is_still_that_folder() {
    let fixture = Fixture::new();
    profile(&fixture, "chrome/Default");
    let spelled = folder(&fixture, "CHROME");

    let review = fixture.review();

    assert_eq!(needed_for(&review, &spelled), ["chrome"]);
}

#[test]
fn a_folder_beside_the_browsers_needs_none() {
    let fixture = Fixture::new();
    profile(&fixture, "chrome/Default");
    let beside = profile(&fixture, "chrome-notes");
    let chosen = folder(&fixture, "chrome-notes");
    fixture.browsers().open.insert("chrome");

    let review = fixture.review();
    assert_eq!(needed_for(&review, &chosen), [""; 0]);
    fixture.run(&review, None);

    assert!(!beside.exists());
}

/// The check of the running app, which looks at the profile folders that the
/// deletion itself takes away. No process is listed for temporary folders.
#[test]
fn the_real_check_does_not_stop_over_a_folder_that_is_already_deleted() {
    let mut fixture = Fixture::new();
    profile(&fixture, "chrome/Default");
    profile(&fixture, "chrome/Profile 1");
    let chosen = folder(&fixture, "chrome");
    let mut browsers = stand_ins(&fixture.browsers, fixture.root.clone());
    browsers.closed_while_deleting = Browsers::system().closed_while_deleting;
    fixture.runner = Runner::with(
        fixture.dir.clone(),
        fixture.presets.clone(),
        fixture.reviews.clone(),
        tapped(&fixture.hooks),
        browsers,
        trash::stand_in(&fixture.trash, &fixture.hooks),
        Prompts {
            clean: cleanup::stand_in(&fixture.cleanup),
            helper: admin::stand_in(&fixture.helper),
        },
    );
    let review = fixture.review();

    let events = fixture.run(&review, None);

    assert!(!chosen.exists(), "{:?}", reported(finished(&events)));
}
