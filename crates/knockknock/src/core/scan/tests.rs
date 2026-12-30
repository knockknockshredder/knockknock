//! Everything here is in temporary folders. No test looks at the real Trash or
//! at a real browser profile: both are passed in.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

use super::*;
#[cfg(windows)]
use crate::core::test_dir::case_sensitive_dir;
use crate::core::test_dir::temp_dir;
use crate::core::vault::PathKind;

struct Temp {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn temp() -> Temp {
    let dir = temp_dir();
    let root = dir.path().to_path_buf();
    Temp { _dir: dir, root }
}

fn write(path: &Path, size: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![0; size]).unwrap();
}

fn unprotected() -> Protection {
    Protection {
        locations: ProtectedLocations::default(),
        protect_system_files: true,
    }
}

fn places() -> Places {
    Places {
        protection: unprotected(),
        profiles: Box::new(|_| Vec::new()),
        trash: Box::new(|_| Ok(Some(Vec::new()))),
        portion: PORTION,
    }
}

fn item(path: &Path, kind: PathKind) -> Item {
    Item::Path {
        path: path.to_str().unwrap().to_string(),
        kind,
    }
}

fn folder(path: &Path) -> Item {
    item(path, PathKind::Directory)
}

fn file(path: &Path) -> Item {
    item(path, PathKind::File)
}

fn scan_one(item: &Item, places: &Places) -> ItemScan {
    let mut checks = item::Checks::new(&places.protection);
    let cancel = CancellationToken::new();
    item::scan(item, places, &mut checks, &cancel, &mut |_| {}).unwrap()
}

fn tally(files: u64, bytes: u64) -> Tally {
    Tally {
        files,
        bytes,
        ..Tally::default()
    }
}

fn folders(scan: &ItemScan) -> &Folders {
    match &scan.detail {
        Detail::Folders(folders) => folders,
        other => panic!("no folders: {other:?}"),
    }
}

#[cfg(windows)]
fn link_folder(target: &Path, link: &Path) {
    // A junction needs no privilege, unlike a symbolic link.
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
fn link_folder(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn a_folder_is_counted_and_listed_level_by_level() {
    let temp = temp();
    let root = temp.root.join("root");
    write(&root.join("b.txt"), 3);
    write(&root.join("A.txt"), 5);
    write(&root.join("sub/c.txt"), 7);
    write(&root.join("sub/deeper/d.txt"), 11);
    fs::create_dir(root.join("empty")).unwrap();

    let scan = scan_one(&folder(&root), &places());

    assert_eq!(scan.kind, Kind::Folder);
    assert_eq!(scan.state, State::Found);
    assert_eq!(scan.tally, tally(4, 26));
    let top = children(&root, folders(&scan)).unwrap();
    let listed: Vec<_> = top
        .children
        .iter()
        .map(|child| (child.name.to_str().unwrap(), child.kind, child.tally))
        .collect();
    assert_eq!(
        listed,
        [
            ("empty", EntryKind::Folder, Some(tally(0, 0))),
            ("sub", EntryKind::Folder, Some(tally(2, 18))),
            ("A.txt", EntryKind::File, Some(tally(1, 5))),
            ("b.txt", EntryKind::File, Some(tally(1, 3))),
        ]
    );
    let below = children(&top.children[1].path, folders(&scan)).unwrap();
    assert_eq!(below.children[0].tally, Some(tally(1, 11)));
}

#[test]
fn a_file_is_counted_and_a_changed_kind_or_a_missing_item_is_said() {
    let temp = temp();
    let path = temp.root.join("one.bin");
    write(&path, 9);

    assert_eq!(scan_one(&file(&path), &places()).tally, tally(1, 9));
    assert_eq!(
        scan_one(&folder(&path), &places()).state,
        State::Refused(FailureReason::KindMismatch)
    );
    for gone in [temp.root.join("gone"), temp.root.join("gone/below")] {
        assert_eq!(scan_one(&file(&gone), &places()).state, State::Missing);
    }
}

#[test]
fn a_link_is_counted_as_itself_and_never_followed() {
    let temp = temp();
    let outside = temp.root.join("outside");
    write(&outside.join("secret.txt"), 100);
    let root = temp.root.join("root");
    write(&root.join("own.txt"), 2);
    let link = root.join("link");
    link_folder(&outside, &link);

    let scan = scan_one(&folder(&root), &places());

    assert_eq!(
        scan.tally,
        Tally {
            links: 1,
            ..tally(1, 2)
        }
    );
    assert_eq!(children(&link, folders(&scan)), Err(FailureReason::Link));
    let refused = State::Refused(FailureReason::Link);
    assert_eq!(scan_one(&folder(&link), &places()).state, refused);
    // Deletion refuses a link above the item too.
    assert_eq!(
        scan_one(&file(&link.join("secret.txt")), &places()).state,
        refused
    );
    let (added, rejected) = check_paths(&[link], &unprotected());
    assert!(added.is_empty());
    assert_eq!(rejected[0].reason, FailureReason::Link);
}

#[test]
fn an_unreadable_folder_is_not_shown_as_empty() {
    let temp = temp();
    let root = temp.root.join("root");
    write(&root.join("seen.txt"), 1);
    let closed = root.join("closed");
    write(&closed.join("hidden.txt"), 50);
    let allow = deny_listing(&closed);
    if fs::read_dir(&closed).is_ok() {
        allow();
        eprintln!("skipped: this account reads the folder anyway");
        return;
    }

    let scan = scan_one(&folder(&root), &places());
    let whole = scan_one(&folder(&closed), &places());
    let listed = children(&root, folders(&scan));
    let inside = children(&closed, folders(&scan));
    allow();

    let gap = Tally {
        unreadable: 1,
        ..Tally::default()
    };
    assert_eq!(scan.state, State::Partial);
    assert_eq!(
        scan.tally,
        Tally {
            unreadable: 1,
            ..tally(1, 1)
        }
    );
    if cfg!(target_os = "macos") {
        // The protection check opens a folder there, as deletion does.
        assert_eq!(whole.state, State::Refused(FailureReason::PermissionDenied));
        assert_eq!(whole.tally, Tally::default());
    } else {
        assert_eq!(whole.state, State::Partial);
        assert_eq!(whole.tally, gap);
    }
    assert_eq!(listed.unwrap().children[0].tally, Some(gap));
    assert_eq!(inside, Err(FailureReason::PermissionDenied));
}

#[cfg(unix)]
fn deny_listing(folder: &Path) -> impl FnOnce() + '_ {
    use std::os::unix::fs::PermissionsExt;
    let set = move |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    set(0o000);
    move || set(0o700)
}

#[cfg(windows)]
fn deny_listing(folder: &Path) -> impl FnOnce() + '_ {
    let icacls = move |args: &[&str]| {
        let status = std::process::Command::new("icacls")
            .arg(folder)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    };
    // Everyone may not list this folder of the test's own.
    icacls(&["/deny", "*S-1-1-0:(RD)"]);
    move || icacls(&["/remove:d", "*S-1-1-0"])
}

#[test]
fn folders_deeper_than_deletion_goes_are_said() {
    let temp = temp();
    let root = temp.root.join("root");
    // The root is level 0; the engine refuses a folder at level 50.
    let mut deepest = exact(&root);
    for _ in 0..50 {
        deepest.push("d");
    }
    write(&deepest.join("f"), 4);

    let scan = scan_one(&folder(&root), &places());

    assert_eq!(scan.state, State::Partial);
    assert_eq!(
        scan.tally,
        Tally {
            too_deep: 1,
            ..Tally::default()
        }
    );
}

#[cfg(windows)]
#[test]
fn a_name_with_a_trailing_dot_is_not_read_as_another_folder() {
    let temp = temp();
    let root = temp.root.join("root");
    write(&root.join("a/short.txt"), 1);
    write(&exact(&root).join("a.").join("long.txt"), 20);

    assert_eq!(scan_one(&folder(&root), &places()).tally, tally(2, 21));
    fs::remove_dir_all(exact(&root)).unwrap();
}

#[test]
fn added_paths_are_checked_as_0_7_1_checked_them() {
    let temp = temp();
    let dir = temp.root.join("dir");
    let plain = dir.join("plain.txt");
    write(&plain, 1);
    // A shortcut is file data, whatever it points at.
    let shortcut = dir.join("shortcut.lnk");
    write(&shortcut, 1);
    let system = temp.root.join("system");
    write(&system.join("kept"), 1);
    let mut protection = unprotected();
    protection.locations.system = vec![system.clone()];
    let paths = [
        plain.clone(),
        dir.clone(),
        shortcut.clone(),
        PathBuf::from("relative"),
        dir.join("../dir"),
        temp.root.join("gone"),
        system.join("kept"),
    ];

    let (added, refused) = check_paths(&paths, &protection);

    assert_eq!(added, [file(&plain), folder(&dir), file(&shortcut)]);
    let reasons: Vec<_> = refused.iter().map(|refusal| refusal.reason).collect();
    assert_eq!(
        reasons,
        [
            FailureReason::InvalidPath,
            FailureReason::InvalidPath,
            FailureReason::NotFound,
            FailureReason::ProtectedSystem,
        ]
    );
    let places = Places {
        protection,
        ..places()
    };
    assert_eq!(
        scan_one(&folder(&system), &places).state,
        State::Refused(FailureReason::ProtectedSystem)
    );
}

#[test]
fn a_profile_is_counted_only_when_detection_finds_it() {
    let temp = temp();
    let profile = temp.root.join("Default");
    write(&profile.join("Cookies"), 6);
    let found = profile.clone();
    let places = Places {
        profiles: Box::new(move |browser| match browser {
            "chrome" => vec![found.clone()],
            _ => Vec::new(),
        }),
        ..places()
    };
    let item = |browser: &str, path: &Path| Item::BrowserProfile {
        browser_id: browser.to_string(),
        profile_path: path.to_str().unwrap().to_string(),
    };

    let scan = scan_one(&item("chrome", &profile), &places);
    assert_eq!(scan.kind, Kind::BrowserProfile);
    assert_eq!(scan.tally, tally(1, 6));
    for unknown in [
        item("brave", &profile),
        item("chrome", &temp.root.join("Profile 1")),
    ] {
        assert_eq!(scan_one(&unknown, &places).state, State::Missing);
    }
}

#[test]
fn a_profile_counts_only_what_deleting_it_takes() {
    let temp = temp();
    let profile = temp.root.join("Default");
    for (name, size) in [
        ("Cookies", 6),
        ("Network/Cookies", 1),
        ("History", 7),
        ("Login Data", 2),
        ("Cache/data", 3),
        ("Code Cache/js/data", 4),
        // Not among the chosen parts.
        ("Extensions/extension", 100),
        ("Bookmarks", 100),
        ("Local Storage/leveldb", 100),
    ] {
        write(&profile.join(name), size);
    }
    let found = profile.clone();
    let places = Places {
        profiles: Box::new(move |_| vec![found.clone()]),
        ..places()
    };

    let scan = scan_one(&profile_item(&profile), &places);

    assert_eq!(scan.state, State::Found);
    assert_eq!(scan.tally, tally(6, 23));
    // The entries of the folder are not what would be deleted.
    assert!(matches!(scan.detail, Detail::None));
}

fn profile_item(path: &Path) -> Item {
    Item::BrowserProfile {
        browser_id: "chrome".to_string(),
        profile_path: path.to_str().unwrap().to_string(),
    }
}

fn bin_entry(id: &str, bytes: u64, unreadable: u64) -> ListedEntry {
    ListedEntry {
        id: id.to_string(),
        stored: PathBuf::from(id),
        record: None,
        folder: false,
        bytes,
        unreadable,
    }
}

fn listed_bin(drive: &str, error: Option<TrashReason>, entries: Vec<ListedEntry>) -> ListedBin {
    ListedBin {
        drive: drive.to_string(),
        error,
        entries,
    }
}

fn places_with_bins(bins: Vec<ListedBin>) -> Places {
    Places {
        trash: Box::new(move |_| Ok(Some(bins.clone()))),
        ..places()
    }
}

#[test]
fn the_trash_is_counted_by_drive_and_an_unreadable_bin_is_said() {
    let places = places_with_bins(vec![
        listed_bin(
            "C:",
            None,
            vec![bin_entry("a", 10, 0), bin_entry("b", 20, 0)],
        ),
        listed_bin("D:", Some(TrashReason::PermissionDenied), Vec::new()),
    ]);

    let scan = scan_one(&Item::RecycleBin, &places);

    assert_eq!(scan.state, State::Partial);
    assert_eq!(
        scan.tally,
        Tally {
            unreadable: 1,
            ..tally(2, 30)
        }
    );
    assert!(matches!(scan.detail, Detail::Bins(bins) if bins.len() == 2));
}

#[test]
fn what_cannot_be_read_inside_an_entry_of_the_trash_is_said() {
    let places = places_with_bins(vec![listed_bin("C:", None, vec![bin_entry("a", 10, 3)])]);

    let scan = scan_one(&Item::RecycleBin, &places);

    assert_eq!(scan.state, State::Partial);
    assert_eq!(
        scan.tally,
        Tally {
            unreadable: 3,
            ..tally(1, 10)
        }
    );
}

#[test]
fn a_trash_that_cannot_be_listed_is_not_shown_as_empty() {
    for (reason, shown) in [
        (
            TrashReason::PermissionDenied,
            FailureReason::PermissionDenied,
        ),
        (TrashReason::Link, FailureReason::Link),
        (TrashReason::NotADirectory, FailureReason::KindMismatch),
        (TrashReason::Io, FailureReason::Io),
    ] {
        let places = Places {
            trash: Box::new(move |_| Err(reason)),
            ..places()
        };
        let scan = scan_one(&Item::RecycleBin, &places);
        assert_eq!(scan.state, State::Refused(shown));
    }
}

#[test]
fn a_cancelled_sizing_of_the_trash_ends_the_scan() {
    let (trash_asked, asked) = mpsc::channel();
    let places = Places {
        trash: Box::new(move |cancel| {
            trash_asked.send(()).unwrap();
            while !cancel.is_cancelled() {
                std::thread::yield_now();
            }
            Ok(None)
        }),
        ..places()
    };
    let (sender, receiver) = mpsc::channel();
    let mut scanner = Scanner::default();

    scanner.start(vec![Item::RecycleBin], places, move |update| {
        sender.send(update).unwrap();
    });
    asked.recv_timeout(Duration::from_secs(30)).unwrap();
    scanner.cancel();

    let updates = run(&receiver);
    assert_eq!(updates.len(), 1);
    assert!(matches!(
        updates[0].event,
        Event::Finished { cancelled: true }
    ));
}

fn run(receiver: &mpsc::Receiver<Update>) -> Vec<Update> {
    let mut updates = Vec::new();
    loop {
        let update = receiver.recv().unwrap();
        let last = matches!(update.event, Event::Finished { .. });
        updates.push(update);
        if last {
            return updates;
        }
    }
}

/// Places whose Trash answers only when the test says so, to hold a scan.
fn held() -> (Places, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, waiting) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let places = Places {
        trash: Box::new(move |_| {
            entered.send(()).unwrap();
            gate.recv().unwrap();
            Ok(Some(Vec::new()))
        }),
        ..places()
    };
    (places, waiting, release)
}

#[test]
fn results_arrive_in_portions() {
    let temp = temp();
    for name in ["a", "b", "c"] {
        write(&temp.root.join("root").join(name), 1);
    }
    let places = Places {
        portion: Duration::ZERO,
        ..places()
    };
    let (send, receiver) = mpsc::channel();
    let mut scanner = Scanner::default();

    scanner.start(
        vec![folder(&temp.root.join("root"))],
        places,
        move |update| send.send(update).unwrap(),
    );

    let counts: Vec<_> = run(&receiver)
        .into_iter()
        .filter_map(|update| match update.event {
            Event::Item { result, done, .. } => Some((result.tally.files, done)),
            Event::Finished { cancelled } => {
                assert!(!cancelled);
                None
            }
        })
        .collect();
    assert_eq!(counts, [(1, false), (2, false), (3, false), (3, true)]);
}

#[test]
fn a_cancelled_scan_stops_and_counts_nothing_further() {
    let temp = temp();
    let (places, waiting, release) = held();
    let (send, receiver) = mpsc::channel();
    let mut scanner = Scanner::default();
    scanner.start(
        vec![Item::RecycleBin, folder(&temp.root)],
        places,
        move |update| send.send(update).unwrap(),
    );
    waiting.recv().unwrap();

    scanner.cancel();
    release.send(()).unwrap();

    let updates = run(&receiver);
    assert!(matches!(
        updates[..],
        [Update {
            event: Event::Finished { cancelled: true },
            ..
        }]
    ));
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    write(&temp.root.join("f"), 1);
    assert!(walk::walk(&temp.root, &cancelled, PORTION, &mut |_| {}).is_none());
}

#[test]
fn updates_of_an_older_scan_are_recognised() {
    let (places_of_old, waiting, release) = held();
    let (send, receiver) = mpsc::channel();
    let mut scanner = Scanner::default();
    let old_send = send.clone();
    let old = scanner.start(vec![Item::RecycleBin], places_of_old, move |update| {
        old_send.send(update).unwrap()
    });
    waiting.recv().unwrap();

    let new = scanner.start(Vec::new(), places(), move |update| {
        send.send(update).unwrap()
    });
    assert_eq!(run(&receiver)[0].scan, new);
    release.send(()).unwrap();
    let late = run(&receiver);

    assert!(late.iter().all(|update| update.scan == old));
    assert!(!scanner.is_current(old));
    assert!(scanner.is_current(new));
}

/// Prints how long a folder of 100,000 files takes; no limit is asserted, as
/// machines differ.
#[test]
#[ignore = "writes 100,000 files; run with --ignored --nocapture"]
fn a_folder_of_100_000_files() {
    let temp = temp();
    let root = temp.root.join("root");
    fs::create_dir(&root).unwrap();
    for number in 0..100_000 {
        fs::File::create(root.join(format!("{number:06}"))).unwrap();
    }

    let start = Instant::now();
    let scan = scan_one(&folder(&root), &places());
    let counted = start.elapsed();
    let start = Instant::now();
    let listing = children(&root, folders(&scan)).unwrap();
    let listed = start.elapsed();

    assert_eq!(scan.tally.files, 100_000);
    assert_eq!(listing.children.len(), 100_000);
    eprintln!("counted in {counted:?}, listed in {listed:?}");
}

fn shares(presets: &[&[Item]]) -> Vec<Vec<Share>> {
    overlap(presets, |_| true)
}

fn at(preset: usize, item: usize) -> Place {
    Place { preset, item }
}

#[test]
fn each_thing_counts_once() {
    let base = std::env::temp_dir();
    let a = base.join("a");
    let inner = file(&a.join("sub/x"));
    let profile = Item::BrowserProfile {
        browser_id: "chrome".to_string(),
        profile_path: a.join("Default").to_str().unwrap().to_string(),
    };
    let first = [
        inner.clone(),
        folder(&a.join("sub")),
        Item::RecycleBin,
        file(&base.join("ab")),
        profile.clone(),
    ];
    // The outer folder comes last and still takes what is inside it.
    let second = [
        Item::RecycleBin,
        folder(&a),
        file(&base.join("ab")),
        profile,
    ];
    let outer = at(1, 1);

    assert_eq!(
        shares(&[&first, &second]),
        [
            vec![
                Share::Inside(outer),
                Share::Inside(outer),
                Share::Counts,
                Share::Counts,
                Share::Inside(outer),
            ],
            vec![
                Share::SameAs(at(0, 2)),
                Share::Counts,
                Share::SameAs(at(0, 3)),
                Share::Inside(outer),
            ],
        ]
    );
    // Outer listed first.
    assert_eq!(
        shares(&[&[folder(&a)], &[inner]]),
        [vec![Share::Counts], vec![Share::Inside(at(0, 0))]]
    );
}

#[test]
fn an_item_the_scan_refused_takes_no_other_count() {
    let a = std::env::temp_dir().join("a");
    let presets: [&[Item]; 2] = [&[folder(&a), file(&a.join("x"))], &[folder(&a)]];

    assert_eq!(
        overlap(&presets, |place| place != at(0, 0)),
        [
            vec![Share::SameAs(at(1, 0)), Share::Inside(at(1, 0))],
            vec![Share::Counts],
        ]
    );
    assert_eq!(
        overlap(&presets, |place| place == at(0, 1))[0][1],
        Share::Counts
    );
}

/// One folder and a file in it, typed with three spellings.
#[test]
fn spellings_that_name_one_entry_count_once_on_windows() {
    let temp = temp();
    let base = &temp.root;
    fs::create_dir(base.join("Case")).unwrap();
    fs::write(base.join("Case/x"), b"x").unwrap();
    let items = [
        folder(&base.join("Case")),
        folder(&base.join("case")),
        file(&base.join("CASE/x")),
    ];
    let expected = if cfg!(windows) {
        [
            Share::Counts,
            Share::SameAs(at(0, 0)),
            Share::Inside(at(0, 0)),
        ]
    } else {
        [Share::Counts; 3]
    };

    assert_eq!(shares(&[&items])[0], expected);
}

/// Nothing there to show that they are one, so they are two.
#[test]
fn spellings_that_cannot_be_read_count_on_their_own() {
    let temp = temp();
    let items = [
        folder(&temp.root.join("Gone")),
        folder(&temp.root.join("gone")),
        file(&temp.root.join("GONE/x")),
    ];

    assert_eq!(shares(&[&items])[0], [Share::Counts; 3]);
}

#[cfg(windows)]
#[test]
fn names_that_differ_in_case_in_a_case_sensitive_folder_are_two() {
    let temp = case_sensitive_dir();
    let base = temp.path();
    fs::write(base.join("A.txt"), b"one").unwrap();
    fs::write(base.join("a.txt"), b"two").unwrap();
    fs::create_dir(base.join("Dir")).unwrap();
    fs::create_dir(base.join("dir")).unwrap();
    fs::write(base.join("dir/x"), b"x").unwrap();
    let items = [
        file(&base.join("A.txt")),
        file(&base.join("a.txt")),
        folder(&base.join("Dir")),
        file(&base.join("dir/x")),
    ];

    assert_eq!(shares(&[&items])[0], [Share::Counts; 4]);
}

#[test]
fn a_profile_neither_takes_what_is_inside_it_nor_stands_for_its_folder() {
    let path = std::env::temp_dir().join("Default");
    let presets: [&[Item]; 1] = [&[
        profile_item(&path),
        file(&path.join("History")),
        folder(&path),
        profile_item(&path),
    ]];

    assert_eq!(
        shares(&presets),
        [vec![
            Share::Counts,
            Share::Inside(at(0, 2)),
            Share::Counts,
            Share::SameAs(at(0, 0)),
        ]]
    );
    assert_eq!(
        shares(&[&[profile_item(&path), file(&path.join("History"))]]),
        [vec![Share::Counts, Share::Counts]]
    );
}

/// One scan reuses what items of a folder share. Each folder still gets its own
/// verdict, whatever was looked at before it.
#[test]
fn items_of_different_folders_are_each_judged_in_one_scan() {
    let temp = temp();
    let real = temp.root.join("real");
    fs::create_dir_all(real.join("inner")).unwrap();
    fs::write(real.join("inner/x"), b"x").unwrap();
    fs::write(real.join("inner/y"), b"y").unwrap();
    let linked = temp.root.join("linked");
    link_folder(&real, &linked);
    let items = [
        file(&real.join("inner/x")),
        file(&linked.join("inner/x")),
        file(&real.join("inner/y")),
        file(&linked.join("inner/y")),
        file(&temp.root.join("nowhere/x")),
        file(&real.join("inner/x")),
    ];

    let (send, receiver) = mpsc::channel();
    let mut scanner = Scanner::default();
    scanner.start(items.to_vec(), places(), move |update| {
        send.send(update).unwrap()
    });
    let states: Vec<State> = run(&receiver)
        .into_iter()
        .filter_map(|update| match update.event {
            Event::Item { result, done, .. } if done => Some(result.state),
            _ => None,
        })
        .collect();

    let refused = State::Refused(FailureReason::Link);
    assert_eq!(
        states,
        [
            State::Found,
            refused,
            State::Found,
            refused,
            State::Missing,
            State::Found
        ]
    );
}

/// Prints how long items chosen one by one take to be checked and counted.
#[test]
#[ignore = "a measurement, not a check"]
fn many_items_chosen_one_by_one() {
    const FILES: usize = 2_000;
    let temp = temp();
    let paths: Vec<PathBuf> = (0..FILES)
        .map(|number| {
            let path = temp.root.join(format!("{number:06}"));
            fs::write(&path, b"x").unwrap();
            path
        })
        .collect();

    let start = Instant::now();
    let (items, refused) = check_paths(&paths, &places().protection);
    let checked = start.elapsed();
    assert!(refused.is_empty() && items.len() == FILES);

    let (send, receiver) = mpsc::channel();
    let start = Instant::now();
    let mut scanner = Scanner::default();
    scanner.start(items, places(), move |update| send.send(update).unwrap());
    run(&receiver);
    let counted = start.elapsed();

    eprintln!("{FILES} items: checked in {checked:?}, counted in {counted:?}");
}

#[test]
fn a_failed_detection_refuses_protection() {
    let failed = || Err(ShredError::PermissionDenied("system".into()));
    assert!(protection_from(failed, false).is_err());
}

#[test]
fn the_folder_the_app_runs_from_is_refused() {
    let temp = temp();
    let protection = protection(&DataDir::new(&temp.root)).unwrap();
    let app = std::env::current_exe().unwrap();

    let (added, refused) = check_paths(&[app], &protection);

    assert_eq!(added, []);
    assert_eq!(refused[0].reason, FailureReason::AppFolder);
}

#[cfg(windows)]
#[test]
fn a_network_path_is_refused() {
    let share = PathBuf::from(r"\\server\share\root");

    let (added, refused) = check_paths(&[share], &unprotected());

    assert_eq!(added, []);
    assert_eq!(refused[0].reason, FailureReason::Network);
}

/// Its content is never read, so nothing is said about how much it holds.
#[test]
fn a_clipboard_is_found_with_nothing_counted() {
    let scan = scan_one(&Item::Clipboard, &places());

    assert_eq!(scan.state, State::Found);
    assert_eq!(scan.tally, tally(0, 0));
}

#[test]
fn the_clipboard_of_two_presets_counts_once() {
    let items = [Item::Clipboard];

    assert_eq!(
        shares(&[&items, &items]),
        [vec![Share::Counts], vec![Share::SameAs(at(0, 0))]]
    );
}

#[test]
fn names_are_found_at_every_level_and_not_behind_a_link() {
    let temp = temp();
    let outside = temp.root.join("outside");
    write(&outside.join("invoice secret.txt"), 100);
    let root = temp.root.join("root");
    write(&root.join("Invoice.pdf"), 3);
    write(&root.join("notes.txt"), 5);
    write(&root.join("old/invoices/march.pdf"), 7);
    link_folder(&outside, &root.join("link"));
    let scan = scan_one(&folder(&root), &places());

    let found = find(&root, folders(&scan), "invoice", &CancellationToken::new()).unwrap();

    let found: Vec<_> = found
        .iter()
        .map(|found| (found.name.to_str().unwrap(), &*found.place, found.tally))
        .collect();
    assert_eq!(
        found,
        [
            ("Invoice.pdf", Path::new(""), Some(tally(1, 3))),
            ("invoices", Path::new("old"), Some(tally(1, 7))),
        ]
    );

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(find(&root, folders(&scan), "invoice", &cancelled), None);
}
