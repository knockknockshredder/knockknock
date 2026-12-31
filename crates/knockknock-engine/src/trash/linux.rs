//! freedesktop.org Trash specification 1.0 implementation for Linux:
//! <https://specifications.freedesktop.org/trash/latest/>
//! `files/NAME` is a trashed item and `info/NAME.trashinfo` is its record.

use super::{entry, is_folder, kind_of, names, Bin, Folder, Leftover, TrashReason};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::policy::{is_network_filesystem, Mount};
use rustix::fs::{accessat, Access, AtFlags, CWD};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
pub(super) fn scan_local_trash(cancel: &CancellationToken) -> Result<Vec<Bin>, TrashReason> {
    let home = crate::shredder::policy::account_home().map_err(|_| TrashReason::Io)?;
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let trash = home_trash_dir(xdg_data_home.as_deref(), &home);
    // A bind mount shows one folder at two places; it is listed once.
    let mut seen = HashSet::from_iter(identity(&trash));
    let mut bins = vec![scan_home_trash(&trash, cancel)];

    let uid = rustix::process::getuid().as_raw();
    let (_, table) = crate::shredder::policy::mounts().map_err(|_| TrashReason::Io)?;
    bins.extend(
        local_points(table)
            .iter()
            .filter_map(|point| scan_mount_trash(point, uid, &mut seen, cancel)),
    );
    Ok(bins)
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    std::fs::symlink_metadata(path)
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

/// Mount points to look for a bin on. An `autofs` entry is not one, since
/// looking there can mount a share, and a point with a network filesystem
/// mounted on it is left out whatever else is mounted there.
fn local_points(mounts: Vec<Mount>) -> Vec<PathBuf> {
    let mut points: BTreeSet<&Path> = mounts
        .iter()
        .filter(|mount| mount.filesystem != "autofs")
        .map(|mount| mount.point.as_path())
        .collect();
    for mount in &mounts {
        if is_network_filesystem(&mount.filesystem) {
            points.remove(mount.point.as_path());
        }
    }
    points.into_iter().map(Path::to_path_buf).collect()
}

fn home_trash_dir(xdg_data_home: Option<&Path>, home: &Path) -> PathBuf {
    match xdg_data_home {
        Some(path) if path.is_absolute() => path.join("Trash"),
        _ => home.join(".local/share/Trash"),
    }
}

/// One trash directory: `files`, `info` and the folder size cache, which
/// names the folders in it.
fn trash_dir(dir: &Path, scope: &str, owner: Option<u32>, cancel: &CancellationToken) -> Folder {
    if !is_folder(dir, owner)? {
        return Ok((Vec::new(), Vec::new()));
    }
    let files = dir.join("files");
    let info = dir.join("info");
    let contents = names(&files, None)?;
    let mut records: BTreeMap<OsString, _> = names(&info, None)?
        .into_iter()
        .filter(|(name, metadata)| {
            !metadata.is_dir() && name.as_encoded_bytes().ends_with(b".trashinfo")
        })
        .collect();
    let mut entries = Vec::new();
    for (name, metadata) in contents {
        let mut record_name = name.clone();
        record_name.push(".trashinfo");
        let record = records
            .remove(&record_name)
            .map(|metadata| (info.join(&record_name), kind_of(&metadata)));
        entries.push(entry(scope, &files, &name, &metadata, record, cancel));
    }
    // A record without content still holds the item's original name.
    let orphan_scope = format!("{scope}-record");
    for (name, metadata) in records {
        entries.push(entry(&orphan_scope, &info, &name, &metadata, None, cancel));
    }
    let sizes = Leftover {
        path: dir.join("directorysizes"),
        only_if_alone: false,
    };
    Ok((entries, vec![sizes]))
}

fn scan_home_trash(dir: &Path, cancel: &CancellationToken) -> Bin {
    Bin::new("Home".to_string(), trash_dir(dir, "home", None, cancel))
}

fn scan_mount_trash(
    topdir: &Path,
    uid: u32,
    seen: &mut HashSet<(u64, u64)>,
    cancel: &CancellationToken,
) -> Option<Bin> {
    // A mount point the user cannot enter, as most kernel and system mounts,
    // cannot hold a bin of theirs.
    if accessat(CWD, topdir, Access::EXEC_OK, AtFlags::empty()) == Err(Errno::ACCESS) {
        return None;
    }
    // A bind-mounted file can be a mount point, but it cannot hold a Trash.
    // If its kind cannot be determined, keep going and report the read error.
    match std::fs::symlink_metadata(topdir) {
        Ok(metadata) if !metadata.is_dir() => return None,
        Ok(_) | Err(_) => {}
    }
    let mut folders = Vec::new();
    let mut failed = None;
    match shared_dir(topdir, uid) {
        Ok(shared) => folders.extend(shared.map(|dir| ("shared", dir))),
        Err(reason) => failed = Some(reason),
    }
    let private = topdir.join(format!(".Trash-{uid}"));
    match std::fs::symlink_metadata(&private) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => folders.push(("private", private)),
    }
    folders.retain(|(_, dir)| identity(dir).is_none_or(|identity| seen.insert(identity)));
    if folders.is_empty() && failed.is_none() {
        return None;
    }
    let listing = match failed {
        Some(reason) => Err(reason),
        None => folders.iter().try_fold(
            (Vec::new(), Vec::new()),
            |(mut entries, mut leftovers), (scope, dir)| {
                let (found, lists) = trash_dir(dir, scope, Some(uid), cancel)?;
                entries.extend(found);
                leftovers.extend(lists);
                Ok((entries, leftovers))
            },
        ),
    };
    Some(Bin::new(topdir.to_string_lossy().into_owned(), listing))
}

/// `$topdir/.Trash/$uid`, if there. The specification says to ignore
/// `$topdir/.Trash` unless it is a real directory, not a link, with the sticky
/// bit set.
fn shared_dir(topdir: &Path, uid: u32) -> Result<Option<PathBuf>, TrashReason> {
    let root = topdir.join(".Trash");
    match std::fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.is_dir() && metadata.mode() & 0o1000 != 0 => {
            let own = root.join(uid.to_string());
            match std::fs::symlink_metadata(&own) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(super::io_reason(error)),
                Ok(_) => Ok(Some(own)),
            }
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(super::io_reason(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shredder::policy::parse_mountinfo;
    use crate::test_support::{tempdir, RestoreMode};
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn make_trash(trash: &Path) -> PathBuf {
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        trash.to_path_buf()
    }

    fn scan_home_trash(dir: &Path) -> Bin {
        super::scan_home_trash(dir, &CancellationToken::new())
    }

    fn scan_mount_trash(topdir: &Path, uid: u32, seen: &mut HashSet<(u64, u64)>) -> Option<Bin> {
        super::scan_mount_trash(topdir, uid, seen, &CancellationToken::new())
    }

    fn mount_trash(topdir: &Path, uid: u32) -> Option<Bin> {
        scan_mount_trash(topdir, uid, &mut HashSet::new())
    }

    /// Content and record of every entry, relative to `base`.
    fn contents(bin: &Bin, base: &Path) -> Vec<(String, Option<String>)> {
        let relative = |path: &Path| {
            path.strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        let mut contents: Vec<_> = bin
            .listing
            .as_ref()
            .unwrap()
            .iter()
            .map(|entry| {
                let record = entry.record.as_ref().map(|(path, _)| relative(path));
                (relative(&entry.path), record)
            })
            .collect();
        contents.sort();
        contents
    }

    fn pair(content: &str, record: Option<&str>) -> (String, Option<String>) {
        (content.to_string(), record.map(str::to_string))
    }

    #[test]
    fn home_trash_follows_xdg_data_home() {
        assert_eq!(
            home_trash_dir(Some(Path::new("/data/xdg")), Path::new("/home/u")),
            PathBuf::from("/data/xdg/Trash")
        );
        for unusable in [Some(Path::new("relative")), Some(Path::new("")), None] {
            assert_eq!(
                home_trash_dir(unusable, Path::new("/home/u")),
                PathBuf::from("/home/u/.local/share/Trash")
            );
        }
    }

    #[test]
    fn content_is_paired_with_its_record() {
        let temp = tempdir();
        let trash = make_trash(&temp.path().join("Trash"));
        fs::write(trash.join("files/note.txt"), b"hello").unwrap();
        fs::write(trash.join("info/note.txt.trashinfo"), b"record").unwrap();
        fs::create_dir(trash.join("files/folder")).unwrap();
        fs::write(trash.join("files/folder/a"), b"abc").unwrap();
        fs::write(trash.join("info/gone.trashinfo"), b"record").unwrap();
        fs::write(trash.join("info/unrelated"), b"not a record").unwrap();

        let bin = scan_home_trash(&trash);
        assert_eq!(
            contents(&bin, &trash),
            [
                pair("files/folder", None),
                pair("files/note.txt", Some("info/note.txt.trashinfo")),
                pair("info/gone.trashinfo", None),
            ]
        );
        assert_eq!(bin.report().bytes, 5 + 3 + 6);
        assert_eq!(bin.leftovers[0].path, trash.join("directorysizes"));
    }

    #[test]
    fn a_new_item_under_an_old_name_has_another_id() {
        let temp = tempdir();
        let trash = make_trash(&temp.path().join("Trash"));
        fs::write(trash.join("files/note.txt"), b"first").unwrap();
        let before = scan_home_trash(&trash).report();
        // Kept, so the new file cannot take over the inode.
        fs::rename(trash.join("files/note.txt"), temp.path().join("kept")).unwrap();
        fs::write(trash.join("files/note.txt"), b"other").unwrap();
        assert_ne!(scan_home_trash(&trash).report().items, before.items);
    }

    #[test]
    fn empty_and_missing_trash_are_readable_and_empty() {
        let temp = tempdir();
        let trash = make_trash(&temp.path().join("Trash"));
        for dir in [trash, temp.path().join("none")] {
            let bin = scan_home_trash(&dir).report();
            assert_eq!(bin.error, None);
            assert!(bin.items.is_empty());
        }
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let trash = temp.path().join("Trash");
        fs::write(&trash, b"file").unwrap();
        let bin = scan_home_trash(&trash).report();
        assert_eq!(bin.error, Some(TrashReason::NotADirectory));
        assert!(bin.items.is_empty());

        let locked = make_trash(&temp.path().join("locked"));
        set_mode(&locked, 0o000);
        let _restore = RestoreMode {
            path: locked.clone(),
            mode: 0o755,
        };
        let bin = scan_home_trash(&locked).report();
        assert_eq!(bin.error, Some(TrashReason::PermissionDenied));
    }

    #[test]
    fn links_as_bin_or_inside_are_never_followed() {
        let temp = tempdir();
        let outside = make_trash(&temp.path().join("outside/Trash"));
        fs::write(outside.join("files/outside.bin"), vec![1_u8; 1024 * 1024]).unwrap();

        let linked_trash = temp.path().join("linked");
        symlink(&outside, &linked_trash).unwrap();
        let bin = scan_home_trash(&linked_trash).report();
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let trash = make_trash(&temp.path().join("home/Trash"));
        fs::create_dir(trash.join("files/folder")).unwrap();
        symlink(
            outside.join("files/outside.bin"),
            trash.join("files/folder/big-link"),
        )
        .unwrap();
        symlink(&outside, trash.join("files/top-link")).unwrap();
        let bin = scan_home_trash(&trash).report();
        assert_eq!(bin.error, None);
        assert_eq!(bin.items.len(), 2);
        assert!(bin.bytes < 1024 * 1024);

        let files_link = temp.path().join("files-link");
        fs::create_dir(&files_link).unwrap();
        symlink(outside.join("files"), files_link.join("files")).unwrap();
        let bin = scan_home_trash(&files_link).report();
        assert_eq!(bin.error, Some(TrashReason::Link));
    }

    #[test]
    fn mount_trash_uses_private_fallback_and_ignores_other_users() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let mine = make_trash(&mount.join(format!(".Trash-{}", uid())));
        fs::write(mine.join("files/mine.txt"), b"mine").unwrap();
        let other = make_trash(&mount.join(format!(".Trash-{}", uid() + 1)));
        fs::write(other.join("files/other.txt"), b"other").unwrap();

        let bin = mount_trash(&mount, uid()).unwrap();
        assert_eq!(bin.drive, mount.to_string_lossy());
        assert_eq!(contents(&bin, &mine), [pair("files/mine.txt", None)]);
    }

    #[test]
    fn a_folder_of_another_owner_is_unreadable() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        // Named for another user, but owned by the one running the test.
        make_trash(&mount.join(format!(".Trash-{}", uid() + 1)));
        let bin = mount_trash(&mount, uid() + 1).unwrap().report();
        assert_eq!(bin.error, Some(TrashReason::Io));
    }

    #[test]
    fn a_sticky_shared_trash_is_listed_together_with_the_private_one() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let shared = mount.join(".Trash");
        let own = make_trash(&shared.join(uid().to_string()));
        fs::write(own.join("files/same.txt"), b"shared").unwrap();
        let other = make_trash(&shared.join((uid() + 1).to_string()));
        fs::write(other.join("files/other.txt"), b"other").unwrap();
        set_mode(&shared, 0o1777);
        let private = make_trash(&mount.join(format!(".Trash-{}", uid())));
        fs::write(private.join("files/same.txt"), b"priv").unwrap();

        let bin = mount_trash(&mount, uid()).unwrap();
        assert_eq!(bin.report().items.len(), 2);
        assert_eq!(bin.report().bytes, 10);
    }

    #[test]
    fn a_folder_seen_at_another_mount_point_is_listed_once() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        make_trash(&mount.join(format!(".Trash-{}", uid())));
        let mut seen = HashSet::new();
        assert!(scan_mount_trash(&mount, uid(), &mut seen).is_some());
        assert!(scan_mount_trash(&mount, uid(), &mut seen).is_none());
    }

    #[test]
    fn a_shared_trash_failing_the_checks_is_ignored_and_the_private_one_is_read() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        make_trash(&outside.join(uid().to_string()));
        fs::write(
            outside.join(uid().to_string()).join("files/outside.txt"),
            b"outside",
        )
        .unwrap();
        set_mode(&outside, 0o1777);

        let not_sticky = temp.path().join("not-sticky");
        let ignored = make_trash(&not_sticky.join(".Trash").join(uid().to_string()));
        fs::write(ignored.join("files/item.txt"), b"item").unwrap();
        set_mode(&not_sticky.join(".Trash"), 0o777);
        let linked = temp.path().join("linked");
        fs::create_dir(&linked).unwrap();
        symlink(&outside, linked.join(".Trash")).unwrap();
        let file = temp.path().join("file");
        fs::create_dir(&file).unwrap();
        fs::write(file.join(".Trash"), b"file").unwrap();

        for mount in [not_sticky, linked, file] {
            assert!(mount_trash(&mount, uid()).is_none(), "{mount:?}");

            let private = make_trash(&mount.join(format!(".Trash-{}", uid())));
            fs::write(private.join("files/mine.txt"), b"mine").unwrap();
            let bin = mount_trash(&mount, uid()).unwrap();
            assert_eq!(contents(&bin, &private), [pair("files/mine.txt", None)]);
        }
    }

    #[test]
    fn a_linked_user_folder_or_private_trash_is_unreadable() {
        let temp = tempdir();
        let outside = make_trash(&temp.path().join("outside"));

        let linked_uid = temp.path().join("linked-uid");
        fs::create_dir_all(linked_uid.join(".Trash")).unwrap();
        set_mode(&linked_uid.join(".Trash"), 0o1777);
        symlink(&outside, linked_uid.join(".Trash").join(uid().to_string())).unwrap();
        let linked_private = temp.path().join("linked-private");
        fs::create_dir(&linked_private).unwrap();
        symlink(&outside, linked_private.join(format!(".Trash-{}", uid()))).unwrap();

        for mount in [linked_uid, linked_private] {
            let bin = mount_trash(&mount, uid()).unwrap().report();
            assert_eq!(bin.error, Some(TrashReason::Link));
            assert!(bin.items.is_empty());
        }
    }

    #[test]
    fn only_a_mount_point_the_user_cannot_enter_is_left_out() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let bin = make_trash(&mount.join(format!(".Trash-{}", uid())));

        set_mode(&bin, 0o000);
        let _restore_bin = RestoreMode {
            path: bin,
            mode: 0o755,
        };
        let listed = mount_trash(&mount, uid()).unwrap().report();
        assert_eq!(listed.error, Some(TrashReason::PermissionDenied));

        set_mode(&mount, 0o600);
        let _restore_mount = RestoreMode {
            path: mount.clone(),
            mode: 0o755,
        };
        assert!(mount_trash(&mount, uid()).is_none());
    }

    #[test]
    fn autofs_and_points_with_a_network_mount_are_left_out() {
        let table: String = [
            ("/", "ext4"),
            ("/auto", "autofs"),
            ("/net", "nfs4"),
            ("/shadowed", "ext4"),
            ("/shadowed", "cifs"),
            ("/below", "fuse.sshfs"),
            ("/below", "ext4"),
            ("/on-demand", "autofs"),
            ("/on-demand", "ext4"),
        ]
        .iter()
        .map(|(point, kind)| format!("1 1 8:1 / {point} rw - {kind} source rw\n"))
        .collect();
        let mounts = parse_mountinfo(table.as_bytes()).unwrap();
        assert_eq!(
            local_points(mounts),
            [PathBuf::from("/"), PathBuf::from("/on-demand")]
        );
    }

    #[test]
    fn mount_without_trash_directories_is_skipped() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        fs::create_dir(&mount).unwrap();
        assert!(mount_trash(&mount, uid()).is_none());
    }

    #[test]
    fn a_mount_point_that_is_not_a_folder_is_left_out() {
        let temp = tempdir();
        let mount = temp.path().join("mount-file");
        fs::write(&mount, b"#!/bin/sh\n").unwrap();
        set_mode(&mount, 0o755);
        assert!(mount_trash(&mount, uid()).is_none());
    }
}
