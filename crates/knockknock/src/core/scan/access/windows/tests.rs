//! On temporary folders whose permissions each test sets and takes back. The
//! administrator is stood in for, so that the tests also run where this process
//! has no linked token, except for the one that needs the real one.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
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

/// This process's own token, with an administrator that may do anything.
struct StandIn {
    own: OwnedHandle,
    asked: AtomicU32,
}

impl StandIn {
    fn new() -> Self {
        let mut primary: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handle of this process is always valid, and
        // `primary` is writable.
        let opened = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut primary,
            )
        };
        assert_ne!(opened, 0);
        // SAFETY: opened above and owned by nothing else.
        let primary = unsafe { OwnedHandle::from_raw_handle(primary as _) };
        Self {
            own: impersonation(&primary).expect("impersonation token"),
            asked: AtomicU32::new(0),
        }
    }
}

impl Grants for &StandIn {
    fn granted(&self, descriptor: &[u32]) -> Granted {
        self.asked.fetch_add(1, Ordering::Relaxed);
        [granted_to(&self.own, descriptor), Some(FILE_ALL_ACCESS)]
    }
}

fn icacls(path: &Path, args: &[&str]) {
    let status = Command::new("icacls")
        .arg(path)
        .args(args)
        .stdout(Stdio::null())
        .status()
        .expect("run icacls");
    assert!(status.success(), "icacls {args:?}");
}

fn user() -> String {
    std::env::var("USERNAME").expect("user name")
}

/// A folder in which the user, and no one else, has full rights.
fn own_folder() -> tempfile::TempDir {
    let folder = temp_dir();
    let all = format!("{}:(OI)(CI)F", user());
    icacls(folder.path(), &["/inheritance:r", "/grant:r", &all]);
    folder
}

/// A deny entry for the user, taken back on drop.
struct Denied(PathBuf);

impl Denied {
    fn new(path: &Path, rights: &str) -> Self {
        icacls(path, &["/deny", &format!("{}:{rights}", user())]);
        Self(path.to_path_buf())
    }
}

impl Drop for Denied {
    fn drop(&mut self) {
        // One that a deletion took is gone with its entry.
        if self.0.exists() {
            icacls(&self.0, &["/remove:d", &user()]);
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

fn check(grants: impl Grants, items: &[Item], profiles: Vec<PathBuf>) -> AdminFiles {
    let cancel = CancellationToken::new();
    let counted = count(items, &Places::standing_in(profiles), &cancel).expect("counted");
    find(&mut Windows::new(grants), items, &counted, &cancel).expect("not cancelled")
}

fn paths(found: &AdminFiles) -> Vec<PathBuf> {
    let paths = found.items.iter().flat_map(|item| &item.paths);
    paths.cloned().collect()
}

/// With the stand-in administrator.
fn needing(items: &[PathBuf]) -> Vec<PathBuf> {
    let items: Vec<Item> = items.iter().map(|path| item(path)).collect();
    paths(&check(&StandIn::new(), &items, Vec::new()))
}

#[test]
fn files_the_user_may_delete_are_not_counted_read_only_ones_neither() {
    let folder = own_folder();
    let plain = write(folder.path(), "chosen/plain.txt");
    let read_only = write(folder.path(), "chosen/read-only.txt");
    let mut permissions = std::fs::metadata(&read_only).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&read_only, permissions.clone()).unwrap();

    assert!(needing(&[folder.path().join("chosen")]).is_empty());
    assert!(needing(&[plain, read_only.clone()]).is_empty());

    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&read_only, permissions).unwrap();
}

#[test]
fn a_file_that_may_not_be_written_is_counted_under_its_item() {
    let folder = own_folder();
    let kept = write(folder.path(), "chosen/deep/kept.txt");
    write(folder.path(), "chosen/plain.txt");
    let alone = write(folder.path(), "alone.txt");
    let _kept = Denied::new(&kept, "(WD)");
    let _alone = Denied::new(&alone, "(WD)");

    let items = [item(&folder.path().join("chosen")), item(&alone)];
    let found = check(&StandIn::new(), &items, Vec::new());

    let expected = [(&items[0], &kept), (&items[1], &alone)];
    assert_eq!(found.items.len(), 2, "{found:?}");
    for (found, (item, path)) in found.items.iter().zip(expected) {
        assert_eq!(&found.item, item);
        assert_eq!(found.paths, std::slice::from_ref(path));
    }
}

#[test]
fn delete_is_needed_only_where_the_folder_does_not_grant_it() {
    let folder = own_folder();
    let file = write(folder.path(), "files/a.txt");
    let _file = Denied::new(&file, "(DE)");
    // The folder grants FILE_DELETE_CHILD.
    assert!(needing(std::slice::from_ref(&file)).is_empty());

    let _holder = Denied::new(file.parent().unwrap(), "(DC)");
    assert_eq!(needing(std::slice::from_ref(&file)), [file]);
}

#[test]
fn a_folder_that_takes_no_names_holds_what_needs_the_administrator() {
    let folder = own_folder();
    let file = write(folder.path(), "chosen/held/a.txt");
    let held = file.parent().unwrap().to_path_buf();
    let _held = Denied::new(&held, "(WD)");

    // Its files cannot be renamed in it, and it cannot be opened for that.
    assert_eq!(
        needing(&[folder.path().join("chosen")]),
        [held.clone(), file.clone()]
    );
    // A chosen file in it, and the folder chosen by itself.
    assert_eq!(
        needing(std::slice::from_ref(&file)),
        std::slice::from_ref(&file)
    );
    assert_eq!(needing(std::slice::from_ref(&held)), [held, file]);
}

#[test]
fn a_folder_that_cannot_be_listed_counts_as_one() {
    let folder = own_folder();
    let a = write(folder.path(), "chosen/closed/a.txt");
    let b = write(folder.path(), "chosen/closed/b.txt");
    let closed = folder.path().join("chosen").join("closed");
    let _closed = Denied::new(&closed, "(RD)");

    let found = needing(&[folder.path().join("chosen")]);
    // An elevated process whose backup privilege is on, as on the CI machine,
    // lists the folder all the same and so knows of the files.
    if std::fs::read_dir(&closed).is_ok() {
        assert_eq!(found, [closed, a, b]);
    } else {
        assert_eq!(found, [closed]);
    }
}

#[test]
fn what_the_administrator_may_not_either_is_not_counted() {
    let folder = own_folder();
    let file = write(folder.path(), "files/a.txt");
    let _file = Denied::new(&file, "(WD)");
    struct Alike(StandIn);
    impl Grants for Alike {
        fn granted(&self, descriptor: &[u32]) -> Granted {
            [granted_to(&self.0.own, descriptor); 2]
        }
    }

    let items = [item(&file)];
    assert!(paths(&check(Alike(StandIn::new()), &items, Vec::new())).is_empty());
}

#[test]
fn a_link_is_not_followed() {
    let folder = own_folder();
    let outside = write(folder.path(), "outside/a.txt");
    let _outside = Denied::new(&outside, "(WD)");
    let chosen = folder.path().join("chosen");
    std::fs::create_dir(&chosen).unwrap();
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(chosen.join("link"))
        .arg(outside.parent().unwrap())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(made.success(), "a junction");

    assert!(needing(&[chosen]).is_empty());
}

#[test]
fn what_a_browser_profile_deletes_is_looked_at() {
    let folder = own_folder();
    let history = write(folder.path(), "profile/History");
    let other = write(folder.path(), "profile/Bookmarks");
    let _history = Denied::new(&history, "(WD)");
    let _other = Denied::new(&other, "(WD)");
    let profile = folder.path().join("profile");
    let items = [Item::BrowserProfile {
        browser_id: "chrome".to_owned(),
        profile_path: profile.to_str().unwrap().to_owned(),
    }];

    let found = check(&StandIn::new(), &items, vec![profile]);

    assert_eq!(paths(&found), [history]);
}

#[test]
fn files_with_the_same_permissions_are_asked_about_once() {
    let folder = own_folder();
    for n in 0..20 {
        write(folder.path(), &format!("chosen/{n}.txt"));
    }
    let standing = StandIn::new();

    check(
        &standing,
        &[item(&folder.path().join("chosen"))],
        Vec::new(),
    );

    // Each kind of permissions once, not each of the entries.
    let asked = standing.asked.load(Ordering::Relaxed);
    assert!(asked < 10, "{asked}");
}

#[test]
fn a_cancelled_check_finds_nothing() {
    let folder = own_folder();
    write(folder.path(), "chosen/a.txt");
    let items = [item(&folder.path().join("chosen"))];
    let cancel = CancellationToken::new();
    let counted = count(&items, &Places::standing_in(Vec::new()), &cancel).unwrap();
    cancel.cancel();

    let standing = StandIn::new();
    let found = find(&mut Windows::new(&standing), &items, &counted, &cancel);

    assert_eq!(found, None);
    assert_eq!(standing.asked.load(Ordering::Relaxed), 0);
}

/// The engine itself, on the same permissions: what stays is what was counted.
#[test]
fn the_engine_leaves_exactly_what_is_counted() {
    let folder = own_folder();
    let chosen = folder.path().join("chosen");
    let plain = write(&chosen, "plain.txt");
    let read_only = write(&chosen, "read-only.txt");
    let mut permissions = std::fs::metadata(&read_only).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&read_only, permissions).unwrap();
    let delete_denied = write(&chosen, "delete-denied.txt");
    let write_denied = write(&chosen, "write-denied.txt");
    let in_held = write(&chosen, "held/a.txt");
    let held = chosen.join("held");
    let _delete = Denied::new(&delete_denied, "(DE)");
    let _write = Denied::new(&write_denied, "(WD)");
    let _held = Denied::new(&held, "(WD)");

    let counted = needing(std::slice::from_ref(&chosen));
    let journal = folder.path().join("journal");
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
        &JournalStore::at(journal),
    );

    for path in [
        &plain,
        &read_only,
        &delete_denied,
        &write_denied,
        &held,
        &in_held,
    ] {
        assert_eq!(path.exists(), counted.contains(path), "{}", path.display());
    }
    assert_eq!(counted, [held, in_held, write_denied]);
}

/// Only a limited administrator has the second token. Elevated, or without
/// one, nothing is looked for.
#[test]
fn the_real_tokens_tell_what_only_the_administrator_may_delete() {
    let folder = temp_dir();
    let kept = write(folder.path(), "chosen/kept.txt");
    write(folder.path(), "chosen/plain.txt");
    let Some(tokens) = Tokens::of_this_user() else {
        eprintln!("skipped: this process has no linked administrator token");
        return;
    };
    icacls(
        &kept,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-32-544:F",
            "*S-1-5-32-545:RX",
        ],
    );

    let found = check(tokens, &[item(&folder.path().join("chosen"))], Vec::new());

    // The user still owns it and may give itself the rights back.
    icacls(&kept, &["/reset"]);
    assert_eq!(paths(&found), [kept]);
}

/// Run by hand: `cargo test -p knockknock --release the_time -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn the_time_of_the_check_on_many_small_files() {
    let folder = temp_dir();
    for n in 0..20_000 {
        write(folder.path(), &format!("chosen/{}/{n}.txt", n / 500));
    }
    let items = [item(&folder.path().join("chosen"))];
    let cancel = CancellationToken::new();
    for _ in 0..3 {
        let start = std::time::Instant::now();
        let counted = count(&items, &Places::standing_in(Vec::new()), &cancel).unwrap();
        let count_only = start.elapsed();
        let standing = StandIn::new();
        let start = std::time::Instant::now();
        find(&mut Windows::new(&standing), &items, &counted, &cancel).unwrap();
        eprintln!(
            "count {count_only:?}, check {:?}, {} AccessCheck calls",
            start.elapsed(),
            standing.asked.load(Ordering::Relaxed)
        );
    }
}
