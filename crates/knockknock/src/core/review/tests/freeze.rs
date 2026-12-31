//! What a review holds.

use super::*;
use knockknock_engine::shredder::root_execution::types::TargetKind;

#[test]
fn each_thing_is_in_the_review_once_with_where_it_is_listed() {
    let fixture = Fixture::new();
    let shared = fixture.file("shared.txt");
    let outer = fixture.folder("outer");
    let inner = fixture.file("outer/inner.txt");
    let profile = fixture.profile("profile");
    let first = fixture.preset("first", &[inner.clone(), shared.clone(), profile.clone()]);
    let second = fixture.preset("second", &[outer.clone(), shared.clone(), profile.clone()]);

    let review = fixture.review(&[&first, &second]);

    assert_eq!(review.items().len(), 3);
    assert_eq!(entry(&review, &shared).presets(), [&first, &second]);
    assert_eq!(entry(&review, &profile).presets(), [&first, &second]);
    assert_eq!(entry(&review, &outer).covers(), [&inner]);
    assert_eq!(
        review.counts(),
        Counts {
            files: 1,
            folders: 1,
            profiles: 1,
            trash: 0,
            clipboard: false
        }
    );
    assert_eq!(review.blocker(), None);
    let asked = fixture.world().asked.clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].browsers[0].profile_paths, [path_of(&profile)]);

    let run = fixture.take(&review, &[&first, &second]).unwrap();
    assert_eq!(roots(&run), [path_of(&shared), path_of(&outer)]);
    assert_eq!(run.roots.roots[1].kind, TargetKind::Directory);
    assert_eq!(run.profiles.len(), 1);
    assert_eq!(run.profiles[0].profile_path, path_of(&profile));
    assert_eq!(run.profiles[0].browser_id, "chrome");
    assert_eq!(
        run.profiles[0].target_id,
        entry(&review, &profile).target_id()
    );
}

/// Profile cleanup deletes only some data, so it takes no selected file along.
#[test]
fn a_file_inside_a_selected_profile_is_an_item_of_its_own() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile");
    let inside = fixture.file("profile/notes.txt");
    let id = fixture.preset("one", &[profile, inside.clone()]);

    let review = fixture.review(&[&id]);

    assert_eq!(entry(&review, &inside).status(), Status::Included);
    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(roots(&run), [path_of(&inside)]);
}

#[test]
fn what_cannot_be_deleted_is_listed_with_its_reason_and_left_out_of_the_run() {
    let fixture = Fixture::new();
    let good = fixture.file("good.txt");
    let gone = fixture.missing("gone.txt");
    fixture.folder("turned");
    let turned = item(&fixture.root.join("turned"), PathKind::File);
    let unknown = Item::BrowserProfile {
        browser_id: "chrome".to_string(),
        profile_path: fixture.root.join("nobody").to_str().unwrap().to_string(),
    };
    let id = fixture.preset(
        "one",
        &[good.clone(), gone.clone(), turned.clone(), unknown.clone()],
    );

    let review = fixture.review(&[&id]);

    let refused = |item| entry(&review, item).status();
    assert_eq!(
        refused(&gone),
        Status::Excluded(Excluded::Refused(FailureReason::NotFound))
    );
    assert_eq!(
        refused(&turned),
        Status::Excluded(Excluded::Refused(FailureReason::KindMismatch))
    );
    assert_eq!(
        refused(&unknown),
        Status::Excluded(Excluded::Refused(FailureReason::NotFound))
    );
    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(roots(&run), [path_of(&good)]);
    assert!(run.profiles.is_empty());
}

#[test]
fn a_protected_location_is_not_part_of_the_run() {
    let fixture = Fixture::new();
    #[cfg(windows)]
    let system = item(Path::new(r"C:\Windows"), PathKind::Directory);
    #[cfg(not(windows))]
    let system = item(Path::new("/usr"), PathKind::Directory);
    let id = fixture.preset("one", std::slice::from_ref(&system));

    let review = fixture.review(&[&id]);

    assert_eq!(
        entry(&review, &system).status(),
        Status::Excluded(Excluded::Refused(FailureReason::ProtectedSystem))
    );
    assert_eq!(review.blocker(), Some(Blocker::NothingIncluded));
}

#[test]
fn an_empty_or_wholly_refused_selection_cannot_be_started() {
    let fixture = Fixture::new();
    let empty = fixture.preset("empty", &[]);
    let gone = fixture.preset("gone", &[fixture.missing("gone.txt")]);

    for (selected, blocker) in [
        (vec![], Blocker::NothingSelected),
        (vec![&empty], Blocker::NothingSelected),
        (vec![&gone], Blocker::NothingIncluded),
    ] {
        let review = fixture.review(&selected);
        assert_eq!(review.blocker(), Some(blocker));
        assert_eq!(
            fixture.take(&review, &selected).unwrap_err(),
            TakeError::NotStartable(blocker)
        );
    }
}

/// An old saved list may not know whether a path is a file or a folder; the
/// review settles it, and the run holds the engine to that.
#[test]
fn an_unknown_kind_is_frozen_as_what_is_on_disk() {
    let fixture = Fixture::new();
    fixture.file("legacy.txt");
    let legacy = item(&fixture.root.join("legacy.txt"), PathKind::UnknownLegacy);
    let id = fixture.preset("one", &[legacy]);

    let review = fixture.review(&[&id]);

    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(run.roots.roots[0].kind, TargetKind::File);
}

#[test]
fn method_and_write_check_are_those_of_the_review() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[fixture.file("a.txt")]);
    fixture
        .settings()
        .set_overwrite_method(DeletionMethod::LegacyThreePass)
        .unwrap();
    fixture
        .settings()
        .set_write_check(WriteCheck::Full)
        .unwrap();

    let review = fixture.review(&[&id]);
    assert_eq!(review.method(), DeletionMethod::LegacyThreePass);
    assert!(!review.legacy_replaced());
    fixture
        .settings()
        .set_overwrite_method(DeletionMethod::Automatic)
        .unwrap();
    fixture.settings().set_write_check(WriteCheck::Off).unwrap();

    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(run.policy.method, DeletionMethod::LegacyThreePass);
    assert_eq!(run.policy.write_check, WriteCheck::Full);
}

#[test]
fn legacy_three_pass_needs_every_selected_target_on_a_magnetic_drive() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let id = fixture.preset("files", &[file]);
    let profiles = fixture.preset("profiles", &[fixture.profile("flash-profile")]);
    let bins = fixture.preset("bins", &[Item::RecycleBin]);
    fixture.world().bins = Ok(vec![bin("flash-drive", &["1"])]);
    fixture
        .settings()
        .set_overwrite_method(DeletionMethod::LegacyThreePass)
        .unwrap();
    fixture.world().solid = Some("flash".to_string());

    let kept = fixture.review(&[&id]);
    assert_eq!(kept.method(), DeletionMethod::LegacyThreePass);
    for other in [&profiles, &bins] {
        let review = fixture.review(&[&id, other]);
        assert_eq!(review.method(), DeletionMethod::Automatic);
        assert!(review.legacy_replaced());
    }
    assert_eq!(
        fixture.settings().settings().overwrite_method,
        DeletionMethod::LegacyThreePass
    );
}

#[test]
fn the_bins_are_those_listed_at_the_review() {
    let fixture = Fixture::new();
    let trash = fixture.preset("one", &[Item::RecycleBin]);
    fixture.world().bins = Ok(vec![
        bin("C:", &["a", "b"]),
        TrashBin {
            drive: "D:".to_string(),
            error: Some(TrashReason::Io),
            items: Vec::new(),
            bytes: 0,
        },
    ]);

    let review = fixture.review(&[&trash]);
    assert_eq!(fixture.world().asked[0].bins[0].items, ["a", "b"]);
    assert_eq!(review.counts().trash, 2);
    assert_eq!(review.bins().len(), 2);
    fixture.world().bins = Ok(vec![bin("C:", &["a", "b", "later"])]);

    let run = fixture.take(&review, &[&trash]).unwrap();
    assert_eq!(run.bins.len(), 1);
    assert_eq!(run.bins[0].drive, "C:");
    assert_eq!(run.bins[0].items, ["a", "b"]);
    assert!(run.trash_target.is_some());
}

#[test]
fn an_empty_bin_is_said_and_one_that_cannot_be_listed_gives_no_review() {
    let fixture = Fixture::new();
    let trash = fixture.preset("one", &[Item::RecycleBin]);

    let review = fixture.review(&[&trash]);
    assert_eq!(
        entry(&review, &Item::RecycleBin).status(),
        Status::Excluded(Excluded::TrashEmpty)
    );
    assert_eq!(review.blocker(), Some(Blocker::NothingIncluded));

    fixture.world().bins = Err(TrashReason::PermissionDenied);
    assert_eq!(
        fixture.try_review(&[&trash]).unwrap_err(),
        ReviewError::Trash(TrashReason::PermissionDenied)
    );
}

#[test]
fn settings_or_presets_that_cannot_be_read_give_no_review() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[fixture.file("a.txt")]);
    let settings = fixture.root.join("data").join("settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, "{ broken").unwrap();
    assert_eq!(
        fixture.try_review(&[&id]).unwrap_err(),
        ReviewError::Settings
    );

    fs::remove_file(&settings).unwrap();
    let locked = Reviews::with(
        DataDir::new(fixture.root.join("data")),
        PresetStore::new(DataDir::new(fixture.root.join("data"))),
        stand_ins(&fixture.world),
    );
    assert_eq!(
        locked.request(Source::Presets(vec![id])).run().unwrap_err(),
        ReviewError::PresetsNotOpen
    );
}

#[test]
fn a_newer_review_makes_the_older_one_unusable_however_late_it_ends() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[fixture.file("a.txt")]);
    let source = || Source::Presets(vec![id.clone()]);

    let first = fixture.review(&[&id]);
    let slow = fixture.reviews.request(source());
    assert_eq!(fixture.take(&first, &[&id]).unwrap_err(), TakeError::Stale);
    let newest = fixture.reviews.request(source()).run().unwrap();
    assert_eq!(slow.run().unwrap_err(), ReviewError::Superseded);

    assert!(fixture.take(&newest, &[&id]).is_ok());
}

/// Listing it as left out would be untrue: it goes with the folder.
#[test]
fn an_item_of_the_wrong_kind_inside_a_chosen_folder_is_covered_by_it() {
    let fixture = Fixture::new();
    let outer = fixture.folder("outer");
    fixture.folder("outer/turned");
    let turned = item(&fixture.root.join("outer/turned"), PathKind::File);
    let id = fixture.preset("one", &[outer.clone(), turned.clone()]);

    let review = fixture.review(&[&id]);

    assert_eq!(review.items().len(), 1);
    assert_eq!(entry(&review, &outer).covers(), [&turned]);
}
