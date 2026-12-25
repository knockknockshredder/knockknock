use super::unix::{
    is_directory, name_bytes, open_dir_at, open_dir_nofollow, read_dir_fd, stat_at, stat_size,
};
use super::{hex_encode, TrashBin, TrashItem, TrashReason};
use rustix::fd::OwnedFd;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
pub(super) fn scan_local_trash() -> Result<Vec<TrashBin>, TrashReason> {
    let home = super::unix::account_home().map_err(|_| TrashReason::Io)?;
    let uid = super::unix::current_uid();
    let mut bins = vec![scan_home_trash(&home)];
    let mut mounts = local_mounts()?;
    mounts.sort();
    mounts.dedup();
    for mount in mounts {
        if let Some(bin) = scan_volume_trash(&mount, uid) {
            bins.push(bin);
        }
    }
    Ok(bins)
}

pub(super) fn scan_home_trash(home: &Path) -> TrashBin {
    let location = home.join(".Trash");
    scan_trash_directory("macos:home".to_string(), "Home".to_string(), location)
}

pub(super) fn scan_trash_directory(id: String, drive: String, location: PathBuf) -> TrashBin {
    let location_text = location.to_string_lossy().into_owned();
    match open_dir_nofollow(&location) {
        Ok(Some(directory)) => scan_open_trash_dir(id, drive, location, directory),
        Ok(None) => TrashBin::readable(id, drive, location_text, Vec::new()),
        Err(reason) => TrashBin::unreadable(id, drive, location_text, reason),
    }
}

pub(super) fn scan_volume_trash(mount: &Path, uid: u32) -> Option<TrashBin> {
    let drive = mount.to_string_lossy().into_owned();
    let id = format!("macos:volume:{drive}");
    let trash_root = mount.join(".Trashes");
    let location = trash_root.join(uid.to_string());
    let location_text = location.to_string_lossy().into_owned();
    let trashes = match open_dir_nofollow(&trash_root) {
        Ok(Some(directory)) => directory,
        Ok(None) => return None,
        Err(reason) => {
            return Some(TrashBin::unreadable(id, drive, location_text, reason));
        }
    };
    let uid_name = OsString::from(uid.to_string());
    match open_dir_at(&trashes, &uid_name) {
        Ok(Some(directory)) => Some(scan_open_trash_dir(id, drive, location, directory)),
        Ok(None) => Some(TrashBin::readable(id, drive, location_text, Vec::new())),
        Err(reason) => Some(TrashBin::unreadable(id, drive, location_text, reason)),
    }
}

fn scan_open_trash_dir(
    id: String,
    drive: String,
    location: PathBuf,
    directory: OwnedFd,
) -> TrashBin {
    let location_text = location.to_string_lossy().into_owned();
    let mut names = match read_dir_fd(&directory) {
        Ok(names) => names,
        Err(reason) => return TrashBin::unreadable(id, drive, location_text, reason),
    };
    names.sort_by_key(|name| name.as_bytes().to_vec());

    let mut items = Vec::new();
    for name in names {
        let bytes = name_bytes(&name);
        if bytes == b".DS_Store" {
            continue;
        }
        let stat = match stat_at(&directory, &name) {
            Ok(Some(stat)) => stat,
            Ok(None) => continue,
            Err(reason) => return TrashBin::unreadable(id, drive, location_text, reason),
        };
        let size = if is_directory(&stat) {
            directory_logical_size(&directory, &name)
        } else {
            stat_size(&stat)
        };
        items.push(TrashItem {
            id: format!("{id}:{}", hex_encode(&bytes)),
            content_path: location.join(&name).to_string_lossy().into_owned(),
            info_path: None,
            original_path: None,
            size,
        });
    }
    TrashBin::readable(id, drive, location_text, items)
}

/// Sum the logical sizes of the files in a trashed directory. Links are never
/// followed; the link entry itself counts as its own metadata size.
fn directory_logical_size(parent: &OwnedFd, name: &OsStr) -> u64 {
    let Ok(Some(directory)) = open_dir_at(parent, name) else {
        return 0;
    };
    let mut stack = vec![directory];
    let mut total = 0_u64;
    while let Some(directory) = stack.pop() {
        let Ok(names) = read_dir_fd(&directory) else {
            continue;
        };
        for name in names {
            let Ok(Some(stat)) = stat_at(&directory, &name) else {
                continue;
            };
            if is_directory(&stat) {
                if let Ok(Some(child)) = open_dir_at(&directory, &name) {
                    stack.push(child);
                }
            } else {
                total = total.saturating_add(stat_size(&stat));
            }
        }
    }
    total
}

/// Local mounted volumes. Network filesystems (`MNT_LOCAL` unset) are ignored.
/// See `getfsstat(2)` and `statfs(2)`.
#[cfg(target_os = "macos")]
fn local_mounts() -> Result<Vec<PathBuf>, TrashReason> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: a null buffer asks only for the number of filesystems.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(TrashReason::Io);
    }
    let count = count as usize;
    let mut list = Vec::<libc::statfs>::with_capacity(count);
    let size = libc::c_int::try_from(count * std::mem::size_of::<libc::statfs>())
        .map_err(|_| TrashReason::Io)?;
    // SAFETY: `list` has room for `size` bytes.
    let filled = unsafe { libc::getfsstat(list.as_mut_ptr(), size, libc::MNT_NOWAIT) };
    if filled < 0 {
        return Err(TrashReason::Io);
    }
    // SAFETY: the call initialized `filled` records, within the capacity.
    unsafe { list.set_len((filled as usize).min(count)) };
    Ok(list
        .iter()
        .filter(|entry| entry.f_flags & libc::MNT_LOCAL as u32 != 0)
        .map(|entry| {
            // SAFETY: the system NUL-terminates `f_mntonname`.
            let point = unsafe { CStr::from_ptr(entry.f_mntonname.as_ptr()) };
            PathBuf::from(OsStr::from_bytes(point.to_bytes()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trash::TrashBinState;
    use std::fs;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory")
    }

    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }

    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
        }
    }

    #[test]
    fn empty_trash_is_readable_and_empty() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::create_dir(&trash).unwrap();
        fs::write(trash.join(".DS_Store"), b"metadata").unwrap();

        let bin = scan_home_trash(temp.path());

        assert_eq!(bin.state, TrashBinState::Readable);
        assert!(bin.items.is_empty());
        assert_eq!(bin.bytes, 0);
        assert_eq!(bin.id, "macos:home");
    }

    #[test]
    fn lists_files_and_directories_with_stable_ids_and_sizes() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        let folder = trash.join("folder");
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(trash.join("note.txt"), b"hello").unwrap();
        fs::write(folder.join("nested/a.bin"), b"1234567").unwrap();
        fs::write(folder.join("b.bin"), b"abc").unwrap();

        let first = scan_home_trash(temp.path());
        let second = scan_home_trash(temp.path());

        assert_eq!(first.state, TrashBinState::Readable);
        assert_eq!(first.items.len(), 2);
        assert_eq!(first.bytes, 15);
        let note = first
            .items
            .iter()
            .find(|item| item.content_path.ends_with("note.txt"))
            .unwrap();
        assert_eq!(note.size, 5);
        assert_eq!(note.info_path, None);
        assert_eq!(note.original_path, None);
        assert_eq!(
            first
                .items
                .iter()
                .map(|item| (&item.id, item.size))
                .collect::<Vec<_>>(),
            second
                .items
                .iter()
                .map(|item| (&item.id, item.size))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_link_as_bin_or_inside_is_never_followed() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.bin"), vec![7_u8; 4096]).unwrap();

        // A link as the bin itself: unreadable, not empty and not followed.
        let linked_home = temp.path().join("linked-home");
        fs::create_dir(&linked_home).unwrap();
        symlink(&outside, linked_home.join(".Trash")).unwrap();
        let bin = scan_home_trash(&linked_home);
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        // A link inside the bin: listed as the link itself, never followed.
        let home = temp.path().join("home");
        let trash = home.join(".Trash");
        fs::create_dir_all(trash.join("folder")).unwrap();
        symlink(&outside, trash.join("folder/secret-link")).unwrap();
        symlink(&outside, trash.join("top-link")).unwrap();
        let bin = scan_home_trash(&home);
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 2);
        assert!(bin.bytes < 4096);
        assert!(bin
            .items
            .iter()
            .all(|item| item.content_path.contains(".Trash")));
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::write(&trash, b"not a directory").unwrap();
        let bin = scan_home_trash(temp.path());
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::NotADirectory));

        let home = temp.path().join("locked-home");
        let locked_trash = home.join(".Trash");
        fs::create_dir_all(&locked_trash).unwrap();
        fs::set_permissions(&locked_trash, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = RestoreMode {
            path: locked_trash,
            mode: 0o755,
        };
        let bin = scan_home_trash(&home);
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::PermissionDenied));
        assert!(bin.items.is_empty());
    }

    #[test]
    fn another_users_volume_trash_is_ignored() {
        let temp = tempdir();
        let volume = temp.path().join("volume");
        fs::create_dir_all(volume.join(".Trashes/502")).unwrap();
        fs::write(volume.join(".Trashes/502/other-user.txt"), b"other").unwrap();

        let bin = scan_volume_trash(&volume, 501).expect("volume has a trash directory");
        assert_eq!(bin.state, TrashBinState::Readable);
        assert!(bin.items.is_empty());
        assert_eq!(bin.bytes, 0);

        fs::create_dir_all(volume.join(".Trashes/501")).unwrap();
        fs::write(volume.join(".Trashes/501/mine.txt"), b"mine").unwrap();
        let bin = scan_volume_trash(&volume, 501).unwrap();
        assert_eq!(bin.items.len(), 1);
        assert_eq!(
            bin.items[0].content_path,
            volume.join(".Trashes/501/mine.txt").to_string_lossy()
        );
        assert_eq!(bin.items[0].original_path, None);
        assert_eq!(bin.items[0].info_path, None);
        assert_eq!(bin.items[0].size, 4);
    }

    #[test]
    fn volume_trash_missing_or_linked_is_handled_safely() {
        let temp = tempdir();
        let volume = temp.path().join("empty-volume");
        fs::create_dir(&volume).unwrap();
        assert!(scan_volume_trash(&volume, 501).is_none());

        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join("501")).unwrap();
        fs::write(outside.join("501/outside.txt"), b"outside").unwrap();
        symlink(&outside, volume.join(".Trashes")).unwrap();
        let bin = scan_volume_trash(&volume, 501).unwrap();
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let linked = temp.path().join("linked-volume");
        fs::create_dir_all(linked.join(".Trashes")).unwrap();
        symlink(&outside, linked.join(".Trashes/501")).unwrap();
        let bin = scan_volume_trash(&linked, 501).unwrap();
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
    }

    #[test]
    fn long_names_are_listed_with_stable_ids() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::create_dir(&trash).unwrap();
        let long_name = OsString::from("x".repeat(200));
        fs::write(trash.join(&long_name), b"ccc").unwrap();

        let bin = scan_home_trash(temp.path());
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 1);
        assert_eq!(bin.bytes, 3);
        let long = &bin.items[0];
        assert!(long.content_path.contains(&"x".repeat(200)));
        assert!(long
            .id
            .ends_with(&crate::trash::hex_encode("x".repeat(200).as_bytes())));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_are_listed_with_distinct_ids() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::create_dir(&trash).unwrap();
        let first_name = OsString::from_vec(b"bad-\xff".to_vec());
        let second_name = OsString::from_vec(b"bad-\xfe".to_vec());
        fs::write(trash.join(&first_name), b"a").unwrap();
        fs::write(trash.join(&second_name), b"bb").unwrap();

        let bin = scan_home_trash(temp.path());
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 2);
        let ids: std::collections::HashSet<&str> =
            bin.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        let ff_id = crate::trash::hex_encode(b"bad-\xff");
        let fe_id = crate::trash::hex_encode(b"bad-\xfe");
        assert!(bin
            .items
            .iter()
            .any(|item| item.id.ends_with(&ff_id) && item.size == 1));
        assert!(bin
            .items
            .iter()
            .any(|item| item.id.ends_with(&fe_id) && item.size == 2));
        assert_eq!(bin.bytes, 3);

        let report = crate::trash::build_report(vec![bin]);
        assert_eq!(report.totals.items, 2);
        assert_eq!(report.totals.bytes, 3);
    }
}
