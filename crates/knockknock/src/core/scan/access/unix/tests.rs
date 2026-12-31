//! On temporary folders whose modes each test sets and takes back. Root may do
//! anything, so run as root these tests find nothing to test.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::policy::{ProtectedLocations, Protection};
use knockknock_engine::shredder::progress::NoopProgressReporter;
use knockknock_engine::shredder::root_execution::types::{
    ExecuteRootRequest, ExecuteRootsRequest, TargetKind,
};
use knockknock_engine::shredder::types::DeletionPolicy;

use super::super::super::{count, CancellationToken, Places};
use super::super::{find, AdminFiles};
use super::*;
use crate::core::test_dir::temp_dir;
use crate::core::vault::{Item, PathKind};

/// A mode, taken back on drop.
struct Mode(PathBuf, Permissions);

impl Mode {
    fn set(path: &Path, mode: u32) -> Self {
        let before = std::fs::metadata(path).unwrap().permissions();
        std::fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
        Self(path.to_path_buf(), before)
    }
}

impl Drop for Mode {
    fn drop(&mut self) {
        // The engine may have deleted it.
        if self.0.exists() {
            std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }
}

fn write(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"keep").unwrap();
    path
}

fn item(path: &Path) -> Item {
    Item::Path {
        path: path.to_str().unwrap().to_owned(),
        kind: if path.is_dir() {
            PathKind::Directory
        } else {
            PathKind::File
        },
    }
}

fn check(unix: &mut Unix, items: &[Item], cancel: &CancellationToken) -> Option<AdminFiles> {
    let counted = count(
        items,
        &Places::standing_in(Vec::new()),
        &CancellationToken::new(),
    )
    .unwrap();
    find(unix, items, &counted, cancel)
}

/// `None` when the tests run as root.
fn needing(items: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let mut unix = Unix::of_this_user()?;
    let items: Vec<Item> = items.iter().map(|path| item(path)).collect();
    let found = check(&mut unix, &items, &CancellationToken::new()).unwrap();
    let paths = found.items.iter().flat_map(|item| &item.paths);
    Some(paths.cloned().collect())
}

#[test]
fn what_the_engine_can_make_writable_is_not_counted() {
    let folder = temp_dir();
    let plain = write(folder.path(), "chosen/plain.txt");
    let read_only = write(folder.path(), "chosen/inner/read-only.txt");
    let _file = Mode::set(&read_only, 0o444);
    let _inner = Mode::set(read_only.parent().unwrap(), 0o500);

    let Some(found) = needing(&[folder.path().join("chosen")]) else {
        return;
    };

    assert!(found.is_empty(), "{found:?}");
    assert_eq!(needing(&[plain]), Some(Vec::new()));
}

#[test]
fn a_file_that_cannot_be_read_or_written_is_counted() {
    let folder = temp_dir();
    let closed = write(folder.path(), "chosen/closed.txt");
    let write_only = write(folder.path(), "chosen/write-only.txt");
    write(folder.path(), "chosen/plain.txt");
    let _closed = Mode::set(&closed, 0o000);
    let _write_only = Mode::set(&write_only, 0o200);

    let Some(found) = needing(&[folder.path().join("chosen")]) else {
        return;
    };

    assert_eq!(found, [closed, write_only]);
}

#[test]
fn a_chosen_file_in_a_folder_that_takes_no_changes_is_counted() {
    let folder = temp_dir();
    let file = write(folder.path(), "held/a.txt");
    let _held = Mode::set(file.parent().unwrap(), 0o500);

    let Some(found) = needing(std::slice::from_ref(&file)) else {
        return;
    };

    assert_eq!(found, [file]);
}

#[test]
fn a_folder_that_cannot_be_listed_counts_as_one() {
    let folder = temp_dir();
    write(folder.path(), "chosen/closed/a.txt");
    write(folder.path(), "chosen/closed/b.txt");
    let closed = folder.path().join("chosen").join("closed");
    let _closed = Mode::set(&closed, 0o000);

    let Some(found) = needing(&[folder.path().join("chosen")]) else {
        return;
    };

    assert_eq!(found, [closed]);
}

#[test]
fn a_link_is_not_followed() {
    let folder = temp_dir();
    let outside = write(folder.path(), "outside/a.txt");
    let _outside = Mode::set(&outside, 0o000);
    let chosen = folder.path().join("chosen");
    std::fs::create_dir(&chosen).unwrap();
    std::os::unix::fs::symlink(outside.parent().unwrap(), chosen.join("link")).unwrap();

    let Some(found) = needing(&[chosen]) else {
        return;
    };

    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_hard_linked_file_is_refused_to_root_too() {
    let folder = temp_dir();
    let file = write(folder.path(), "chosen/a.txt");
    std::fs::hard_link(&file, folder.path().join("other-name")).unwrap();
    let _file = Mode::set(&file, 0o000);

    let Some(found) = needing(&[folder.path().join("chosen")]) else {
        return;
    };

    assert!(found.is_empty(), "{found:?}");
}

/// The owner can set this flag, and then root cannot delete the file either
/// through the engine.
#[cfg(target_os = "macos")]
#[test]
fn a_file_the_system_keeps_is_not_counted() {
    let folder = temp_dir();
    let file = write(folder.path(), "chosen/a.txt");
    let _file = Mode::set(&file, 0o000);
    let flag = |flags: &str| {
        let status = std::process::Command::new("/usr/bin/chflags")
            .arg(flags)
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
    };
    flag("uchg");

    let found = needing(&[folder.path().join("chosen")]);
    flag("nouchg");

    assert!(found.is_none_or(|found| found.is_empty()));
}

/// The engine itself, on the same permissions: what stays is what was counted.
#[test]
fn the_engine_leaves_exactly_what_is_counted() {
    let folder = temp_dir();
    let chosen = folder.path().join("chosen");
    let plain = write(folder.path(), "chosen/plain.txt");
    let read_only = write(folder.path(), "chosen/read-only.txt");
    let closed = write(folder.path(), "chosen/closed.txt");
    let write_only = write(folder.path(), "chosen/write-only.txt");
    let _read_only = Mode::set(&read_only, 0o444);
    // Counted ones stay, so their modes can be taken back.
    let _closed = Mode::set(&closed, 0o000);
    let _write_only = Mode::set(&write_only, 0o200);

    let Some(counted) = needing(std::slice::from_ref(&chosen)) else {
        return;
    };
    knockknock_engine::shredder::execute_roots_core(
        ExecuteRootsRequest {
            roots: vec![ExecuteRootRequest {
                target_id: "chosen".to_owned(),
                path: chosen.to_str().unwrap().to_owned(),
                kind: TargetKind::Directory,
            }],
        },
        DeletionPolicy::default(),
        &Protection {
            locations: ProtectedLocations::default(),
            protect_system_files: true,
        },
        Arc::new(NoopProgressReporter),
        &CancellationToken::new(),
        &JournalStore::at(folder.path().join("journal")),
    );

    for path in [&plain, &read_only, &closed, &write_only] {
        assert_eq!(path.exists(), counted.contains(path), "{}", path.display());
    }
}

#[test]
fn a_cancelled_check_finds_nothing() {
    let folder = temp_dir();
    write(folder.path(), "chosen/a.txt");
    let Some(mut unix) = Unix::of_this_user() else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();

    let found = check(&mut unix, &[item(&folder.path().join("chosen"))], &cancel);

    assert_eq!(found, None);
}
