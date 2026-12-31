use super::*;
use crate::core::pin::NoPinConfirmed;
use crate::core::scan::{Kind as ScanKind, Tally};
use crate::core::vault::{PathKind, PresetStore};
use crate::core::DataDir;

fn path(parts: &[&str]) -> String {
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    parts
        .iter()
        .fold(std::path::PathBuf::from(root), |path, part| path.join(part))
        .to_string_lossy()
        .into_owned()
}

fn file(parts: &[&str]) -> Item {
    Item::Path {
        path: path(parts),
        kind: PathKind::File,
    }
}

fn folder(parts: &[&str]) -> Item {
    Item::Path {
        path: path(parts),
        kind: PathKind::Directory,
    }
}

/// Presets as the store makes them, without a PIN.
fn presets(lists: &[(&str, Vec<Item>)]) -> Vec<Preset> {
    let dir = tempfile::tempdir().unwrap();
    let store = PresetStore::new(DataDir::new(dir.path()));
    store.start_without_pin(NoPinConfirmed).unwrap();
    for (name, items) in lists {
        let (id, _) = store.create(name).unwrap();
        let _ = store.add(&id, items.clone()).unwrap();
    }
    store.presets()
}

fn found(kind: ScanKind, files: u64, bytes: u64) -> ItemScan {
    ItemScan {
        kind,
        state: State::Found,
        tally: Tally {
            files,
            bytes,
            ..Tally::default()
        },
        detail: Detail::None,
    }
}

fn shown(lists: &[(&str, Vec<Item>)], scans: &Scans) -> Vec<Shown> {
    presets(lists)
        .into_iter()
        .map(|preset| Shown::new(preset, scans))
        .collect()
}

#[test]
fn items_read_as_names_places_counts_and_sizes() {
    let lists = [(
        "A",
        vec![
            folder(&["home", "Photos"]),
            file(&["home", "letter.txt"]),
            Item::BrowserProfile {
                browser_id: "chrome".into(),
                profile_path: path(&["chrome", "Default"]),
            },
            Item::BrowserProfile {
                browser_id: "chrome".into(),
                profile_path: path(&["chrome", "Profile 1"]),
            },
            Item::BrowserProfile {
                browser_id: "brave".into(),
                profile_path: path(&["brave", "Default"]),
            },
            Item::RecycleBin,
        ],
    )];
    let mut scans = Scans::default();
    let results = [
        found(ScanKind::Folder, 2870, 9_100_000_000),
        found(ScanKind::File, 1, 80_000),
        found(ScanKind::BrowserProfile, 1, 1_000_000),
        found(ScanKind::BrowserProfile, 2, 1_000_000),
        found(ScanKind::BrowserProfile, 3, 274_000_000),
        found(ScanKind::Trash, 1, 5),
    ];
    for (item, result) in lists[0].1.iter().zip(results) {
        scans.put(key(item), result, true);
    }
    let presets = shown(&lists, &scans);
    let selection = Selection::new(&presets, &[0], &scans);
    let rows: Vec<(&str, &str, String, String)> = selection
        .entries
        .iter()
        .map(|e| (&*e.name, &*e.place, e.count_text(), e.size_text()))
        .collect();
    let home = path(&["home"]);
    let trash = trash_name();
    assert_eq!(
        rows,
        [
            ("Photos", &*home, "2,870 files".into(), "9.1 GB".into()),
            ("letter.txt", &*home, String::new(), "80 KB".into()),
            (
                "Google Chrome, Default",
                "Browser profile",
                "1 file".into(),
                "1 MB".into()
            ),
            (
                "Google Chrome, Profile 1",
                "Browser profile",
                "2 files".into(),
                "1 MB".into()
            ),
            (
                "Brave",
                "Browser profile",
                "3 files".into(),
                "274 MB".into()
            ),
            (trash, "", "1 item".into(), "1 KB".into()),
        ]
    );
    assert_eq!((selection.files, presets[0].files), (2878, 2878));
}

#[test]
fn missing_refused_and_partly_read_items_say_so() {
    let lists = [(
        "A",
        vec![
            file(&["a", "gone"]),
            folder(&["a", "refused"]),
            folder(&["a", "partly"]),
        ],
    )];
    let mut scans = Scans::default();
    scans.put(
        key(&lists[0].1[0]),
        ItemScan {
            state: State::Missing,
            ..found(ScanKind::File, 0, 0)
        },
        true,
    );
    scans.put(
        key(&lists[0].1[1]),
        ItemScan {
            state: State::Refused(FailureReason::Link),
            ..found(ScanKind::Folder, 0, 0)
        },
        true,
    );
    let mut partly = found(ScanKind::Folder, 4, 2_000_000);
    partly.state = State::Partial;
    partly.tally.unreadable = 1;
    scans.put(key(&lists[0].1[2]), partly, true);
    let presets = shown(&lists, &scans);
    let selection = Selection::new(&presets, &[0], &scans);
    let notes: Vec<String> = selection
        .entries
        .iter()
        .map(|e| e.note.as_ref().map(Note::text).unwrap_or_default())
        .collect();
    assert_eq!(notes, ["Not found", "A link", "Partly unreadable"]);
    assert_eq!((selection.noted, selection.files), (3, 4));
    assert_eq!(selection.entry(0).size_text(), "");
}

#[test]
fn a_shared_item_counts_once_and_one_inside_a_folder_names_the_folder() {
    let lists = [
        ("A", vec![folder(&["a", "Photos"]), file(&["a", "x"])]),
        ("B", vec![file(&["a", "x"]), file(&["a", "Photos", "y"])]),
    ];
    let mut scans = Scans::default();
    scans.put(key(&lists[0].1[0]), found(ScanKind::Folder, 10, 100), true);
    scans.put(key(&lists[0].1[1]), found(ScanKind::File, 1, 7), true);
    scans.put(key(&lists[1].1[1]), found(ScanKind::File, 1, 5), true);
    let presets = shown(&lists, &scans);
    let selection = Selection::new(&presets, &[0, 1], &scans);
    assert_eq!(selection.entries.len(), 3);
    assert_eq!((selection.files, selection.bytes), (11, 107));
    assert_eq!(
        selection.entry(2).note.as_ref().map(Note::text),
        Some("Inside Photos".into())
    );
    assert!(!selection.entry(2).to_check());
    assert!(selection.stands_for_others(&key(&lists[0].1[0])));
    // Alone, the second preset counts both of its files.
    assert_eq!((presets[1].files, presets[1].bytes), (2, 12));
}

#[test]
fn a_finished_count_never_drops_back_while_counting_again() {
    let item = key(&file(&["a"]));
    let mut scans = Scans::default();
    assert!(scans.put(item.clone(), found(ScanKind::Folder, 9, 9), true));
    assert!(!scans.put(item.clone(), found(ScanKind::Folder, 1, 1), false));
    assert_eq!(scans.get(&item).unwrap().tally.files, 9);
}

#[test]
fn file_numbers_map_back_to_their_entry() {
    let lists = [("A", vec![folder(&["a"]), folder(&["b"]), folder(&["c"])])];
    let mut scans = Scans::default();
    for (item, files) in lists[0].1.iter().zip([3, 0, 2]) {
        scans.put(key(item), found(ScanKind::Folder, files, 0), true);
    }
    let presets = shown(&lists, &scans);
    let selection = Selection::new(&presets, &[0], &scans);
    let found: Vec<usize> = (0..5).map(|n| selection.item_of_file(n)).collect();
    assert_eq!(found, [0, 0, 0, 2, 2]);
}

#[test]
fn the_checked_presets_stay_checked_by_identity() {
    let lists = [("A", Vec::new()), ("B", Vec::new())];
    let presets = shown(&lists, &Scans::default());
    let b = presets[1].id.clone();
    assert_eq!(
        keep_selected(std::slice::from_ref(&b), false, &presets),
        [1]
    );
    assert_eq!(keep_selected(&[], false, &presets), [0]);
    assert!(keep_selected(&[], true, &presets).is_empty());
}

#[test]
fn a_clipboard_row_says_no_amount_and_does_not_expand() {
    let several = std::collections::HashSet::new();
    let mut entry = Entry::new(0, 0, &Item::Clipboard, &several, None);

    entry.counted(&found(ScanKind::Clipboard, 0, 0), true);

    assert_eq!(entry.name, "Clipboard");
    assert_eq!((entry.place.as_str(), entry.files), ("", 0));
    assert_eq!((entry.count_text(), entry.size_text()), Default::default());
    assert!(!entry.expands() && !entry.to_check());
}

#[test]
fn the_map_draws_the_clipboard_as_one_square_that_is_no_file() {
    use super::super::map;
    let mut all = Selection::default();
    let several = std::collections::HashSet::new();
    let mut held = Entry::new(0, 1, &Item::RecycleBin, &several, None);
    held.files = 3;
    all.entries = vec![Entry::new(0, 0, &Item::Clipboard, &several, None), held];
    all.parts = vec![Part {
        preset: 0,
        items: 0..2,
        files: 0,
        mapped: 0,
        bytes: 0,
    }];

    all.recount();

    assert_eq!(
        (all.files, all.parts[0].files, all.parts[0].mapped),
        (3, 3, 4)
    );
    assert_eq!(all.offsets(), [0, 1]);
    let layout = map::layout(
        &all.squares,
        std::slice::from_ref(&all.parts[0].items),
        400.,
        150.,
        false,
    );
    assert_eq!(layout.cells.len(), 4);
    assert_eq!((layout.cells[0].item, layout.cells[1].item), (0, 1));
}
