//! A demo computer reaches nothing outside its folder. The review is checked
//! for the stand-in bin before anything is started.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;

use super::{Browser, Computer, Profile, Running};
use crate::core::elevation::Unavailable;
use crate::core::pin::NoPinConfirmed;
use crate::core::review::{Excluded, Source, Status, TakeError};
use crate::core::run::{Cleanup, CleanupStatus, Consents, End, RunEvent, StartError};
use crate::core::scan::{FailureReason, ListedBin, ListedEntry};
use crate::core::test_dir::temp_dir;
use crate::core::vault::{Item, PathKind, PresetStore};
use crate::core::DataDir;

fn file(path: PathBuf) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "content").unwrap();
    path
}

fn path_item(path: &Path) -> Item {
    Item::Path {
        path: path.to_string_lossy().into_owned(),
        kind: PathKind::File,
    }
}

fn profile_item(path: &Path) -> Item {
    Item::BrowserProfile {
        browser_id: "chrome".into(),
        profile_path: path.to_string_lossy().into_owned(),
    }
}

fn chrome(path: &Path, running: Running) -> Browser {
    Browser {
        id: "chrome".into(),
        profiles: vec![Profile {
            path: path.to_path_buf(),
            running,
        }],
    }
}

fn bin(stored: &Path) -> Vec<ListedBin> {
    vec![ListedBin {
        drive: "Demo".into(),
        error: None,
        entries: vec![ListedEntry {
            id: "1".into(),
            stored: stored.to_path_buf(),
            record: None,
            folder: false,
            bytes: 7,
            unreadable: 0,
        }],
    }]
}

/// Temporary folders: `demo` is the demo folder, `outside` is not in it.
struct Fixture {
    _temp: tempfile::TempDir,
    demo: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = temp_dir();
        #[cfg(unix)]
        let root = temp.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = temp.path().to_path_buf();
        let (demo, outside) = (root.join("demo"), root.join("outside"));
        fs::create_dir_all(&demo).unwrap();
        fs::create_dir_all(&outside).unwrap();
        Self {
            _temp: temp,
            demo,
            outside,
        }
    }
}

#[test]
fn a_demo_run_deletes_only_inside_its_folder_and_asks_this_computer_nothing() {
    let fixture = Fixture::new();
    let inside = file(fixture.demo.join("files").join("inside.txt"));
    let neighbour = file(fixture.demo.join("files").join("neighbour.txt"));
    let outside = file(fixture.outside.join("outside.txt"));
    let profile = fixture.demo.join("browsers").join("Default");
    let history = file(profile.join("History"));
    let kept = fixture.outside.join("Default");
    let kept_history = file(kept.join("History"));
    let binned = file(fixture.demo.join("bin").join("old.txt"));
    let computer = Computer::standing_in(
        &fixture.demo,
        vec![chrome(&profile, Running::Open)],
        bin(&binned),
    )
    .unwrap();
    let dir = DataDir::new(fixture.demo.join("data"));
    let presets = PresetStore::new(dir.clone());
    presets.start_without_pin(NoPinConfirmed).unwrap();
    let (id, _) = presets.create("All").unwrap();
    let items = vec![
        path_item(&inside),
        path_item(&outside),
        profile_item(&profile),
        profile_item(&kept),
        Item::RecycleBin,
    ];
    let _ = presets.add(&id, items).unwrap();
    let (reviews, runner) = computer.core(&dir, &presets);

    let review = reviews
        .request(Source::Presets(vec![id.clone()]))
        .run()
        .unwrap();
    let drives: Vec<&str> = review.bins().iter().map(|bin| bin.drive.as_str()).collect();
    assert_eq!(drives, ["Demo"], "not the bins of this computer");
    let status = |wanted: &Item| {
        review
            .items()
            .iter()
            .find(|entry| entry.item() == wanted)
            .unwrap()
            .status()
    };
    assert_eq!(
        status(&path_item(&outside)),
        Status::Excluded(Excluded::Refused(FailureReason::ProtectedSystem))
    );
    assert!(matches!(status(&profile_item(&kept)), Status::Excluded(_)));
    assert_eq!(status(&path_item(&inside)), Status::Included);
    assert!(review.free_space_cleanup_offered());

    let (sender, events) = channel();
    let consents = Consents {
        free_space_cleanup: true,
        admin_rights: false,
    };
    runner
        .start(review.id(), &[id], None, consents, sender)
        .unwrap();

    assert!(!inside.exists() && !history.exists() && !binned.exists());
    for stays in [&neighbour, &outside, &kept_history] {
        assert_eq!(fs::read_to_string(stays).unwrap(), "content");
    }
    let Some(RunEvent::Finished(finished)) = events.try_iter().last() else {
        panic!("no end");
    };
    assert!(matches!(finished.end, End::Reported { .. }));
    let Cleanup::Steps(steps) = &finished.cleanup else {
        panic!("{:?}", finished.cleanup);
    };
    assert_eq!(steps[0].status, CleanupStatus::Unsupported);
    assert_eq!(
        computer.elevation(runner).offer(&finished.end),
        Err(Unavailable::NotSupported)
    );
}

#[test]
fn a_demo_computer_cannot_be_built_around_something_outside_its_folder() {
    let fixture = Fixture::new();
    let profile = fixture.outside.join("Default");
    fs::create_dir_all(&profile).unwrap();
    let binned = file(fixture.outside.join("old.txt"));
    let browsers = vec![chrome(&profile, Running::Closed)];
    assert!(Computer::standing_in(&fixture.demo, browsers, Vec::new()).is_err());
    assert!(Computer::standing_in(&fixture.demo, Vec::new(), bin(&binned)).is_err());
}

/// One file in one preset of a demo computer, reviewed.
fn reviewed(fixture: &Fixture) -> (PathBuf, PresetStore, crate::core::vault::PresetId, DataDir) {
    let inside = file(fixture.demo.join("files").join("inside.txt"));
    let dir = DataDir::new(fixture.demo.join("data"));
    let presets = PresetStore::new(dir.clone());
    presets.start_without_pin(NoPinConfirmed).unwrap();
    let (id, _) = presets.create("All").unwrap();
    let _ = presets.add(&id, vec![path_item(&inside)]).unwrap();
    (inside, presets, id, dir)
}

#[test]
fn a_confirmation_starts_nothing_once_the_presets_or_the_settings_differ() {
    for change in ["item", "setting", "selection", "cancel"] {
        let fixture = Fixture::new();
        let (inside, presets, id, dir) = reviewed(&fixture);
        let computer = Computer::standing_in(&fixture.demo, Vec::new(), Vec::new()).unwrap();
        let (reviews, runner) = computer.core(&dir, &presets);
        let review = reviews
            .request(Source::Presets(vec![id.clone()]))
            .run()
            .unwrap();
        let mut selected = vec![id.clone()];
        match change {
            "item" => {
                let added = file(fixture.demo.join("files").join("added.txt"));
                let _ = presets.add(&id, vec![path_item(&added)]).unwrap();
            }
            "setting" => {
                fs::write(dir.path().join("settings.json"), r#"{"write_check":"off"}"#).unwrap()
            }
            "selection" => {
                let (other, _) = presets.create("Other").unwrap();
                selected.push(other);
            }
            _ => reviews.discard(),
        }

        let (sender, events) = channel();
        let refused = runner
            .confirm(
                review.id(),
                &selected,
                None,
                Consents {
                    free_space_cleanup: false,
                    admin_rights: false,
                },
                sender,
            )
            .unwrap_err();

        let expected = if change == "cancel" {
            matches!(refused, StartError::Review(TakeError::Stale))
        } else {
            matches!(refused, StartError::Changed)
        };
        assert!(expected, "{change}: {refused:?}");
        assert!(events.try_iter().next().is_none(), "{change}");
        assert!(inside.exists(), "{change}");
    }
}

#[test]
fn a_confirmation_of_what_is_still_there_runs() {
    let fixture = Fixture::new();
    let (inside, presets, id, dir) = reviewed(&fixture);
    let computer = Computer::standing_in(&fixture.demo, Vec::new(), Vec::new()).unwrap();
    let (reviews, runner) = computer.core(&dir, &presets);
    let review = reviews
        .request(Source::Presets(vec![id.clone()]))
        .run()
        .unwrap();

    let (sender, events) = channel();
    let consents = Consents {
        free_space_cleanup: false,
        admin_rights: false,
    };
    runner
        .confirm(review.id(), &[id], None, consents, sender)
        .unwrap();

    assert!(!inside.exists());
    assert!(matches!(
        events.try_iter().last(),
        Some(RunEvent::Finished(_))
    ));
}
