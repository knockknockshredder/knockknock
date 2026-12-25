use super::unix::{list_entries, map_errno, open_dir_at, open_dir_with};
use super::{Listing, TrashBin, TrashReason};
use rustix::fd::OwnedFd;
use rustix::fs::{fstat, OFlags, CWD};
#[cfg(target_os = "macos")]
use std::ffi::OsStr;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

/// Holds a folder to open names below it, without needing to list it. The
/// tests also run on Linux, where this is `O_PATH`.
#[cfg(target_os = "macos")]
const SEARCH_ONLY: libc::c_int = libc::O_SEARCH;
#[cfg(not(target_os = "macos"))]
const SEARCH_ONLY: libc::c_int = libc::O_PATH;

#[cfg(target_os = "macos")]
pub(super) fn scan_local_trash() -> Result<Vec<TrashBin>, TrashReason> {
    let home = super::unix::account_home().map_err(|_| TrashReason::Io)?;
    let uid = super::unix::current_uid();
    let mut bins = vec![scan_home_trash(&home)];
    let mut mounts = local_mounts()?;
    mounts.sort();
    mounts.dedup();
    bins.extend(
        mounts
            .iter()
            .filter_map(|mount| scan_volume_trash(mount, uid)),
    );
    Ok(bins)
}

fn list(directory: Result<Option<OwnedFd>, TrashReason>, drive: &str) -> Listing {
    match directory? {
        Some(directory) => list_entries(&directory, drive, Some(".DS_Store")),
        None => Ok(Vec::new()),
    }
}

fn open_own_dir(trashes: &OwnedFd, uid: u32) -> Result<Option<OwnedFd>, TrashReason> {
    let Some(own) = open_dir_at(trashes, uid.to_string())? else {
        return Ok(None);
    };
    if fstat(&own).map_err(map_errno)?.st_uid != uid {
        return Err(TrashReason::Io);
    }
    Ok(Some(own))
}

pub(super) fn scan_home_trash(home: &Path) -> TrashBin {
    let listing = list(open_dir_at(CWD, home.join(".Trash")), "Home");
    TrashBin::new("Home".to_string(), listing)
}

pub(super) fn scan_volume_trash(mount: &Path, uid: u32) -> Option<TrashBin> {
    let drive = mount.to_string_lossy().into_owned();
    // `.Trashes` can be entered but not listed (mode 1333).
    let search = OFlags::from_bits_retain(SEARCH_ONLY as u32);
    let listing = match open_dir_with(CWD, mount.join(".Trashes"), search) {
        Ok(Some(trashes)) => list(open_own_dir(&trashes, uid), &drive),
        Ok(None) => return None,
        Err(reason) => Err(reason),
    };
    Some(TrashBin::new(drive, listing))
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
    use crate::trash::item_id;
    use crate::trash::unix::current_uid;
    use std::ffi::OsString;
    use std::fs;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::PathBuf;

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

        assert_eq!(bin.error, None);
        assert!(bin.items.is_empty());
        assert_eq!(bin.bytes, 0);
        assert_eq!(bin.drive, "Home");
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

        assert_eq!(first.error, None);
        assert_eq!(
            first.items,
            [item_id("Home", b"folder"), item_id("Home", b"note.txt")]
        );
        assert_eq!(first.bytes, 15);
        assert_eq!(first, scan_home_trash(temp.path()));
    }

    #[test]
    fn a_folder_with_more_subfolders_than_open_files_is_fully_counted() {
        let temp = tempdir();
        let folder = temp.path().join(".Trash/wide");
        for index in 0..1100 {
            let child = folder.join(index.to_string());
            fs::create_dir_all(&child).unwrap();
            fs::write(child.join("f"), b"1").unwrap();
        }
        assert_eq!(scan_home_trash(temp.path()).bytes, 1100);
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
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        // A link inside the bin: listed as the link itself, never followed.
        let home = temp.path().join("home");
        let trash = home.join(".Trash");
        fs::create_dir_all(trash.join("folder")).unwrap();
        symlink(&outside, trash.join("folder/secret-link")).unwrap();
        symlink(&outside, trash.join("top-link")).unwrap();
        let bin = scan_home_trash(&home);
        assert_eq!(bin.error, None);
        assert_eq!(bin.items.len(), 2);
        assert!(bin.bytes < 4096);
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        fs::write(temp.path().join(".Trash"), b"not a directory").unwrap();
        let bin = scan_home_trash(temp.path());
        assert_eq!(bin.error, Some(TrashReason::NotADirectory));

        let home = temp.path().join("locked-home");
        let locked_trash = home.join(".Trash");
        fs::create_dir_all(&locked_trash).unwrap();
        fs::set_permissions(&locked_trash, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = RestoreMode {
            path: locked_trash,
            mode: 0o755,
        };
        let bin = scan_home_trash(&home);
        assert_eq!(bin.error, Some(TrashReason::PermissionDenied));
        assert!(bin.items.is_empty());
    }

    /// A volume with `.Trashes` as macOS makes it: enter, but not list.
    fn make_volume(root: &Path) -> (PathBuf, RestoreMode) {
        let trashes = root.join(".Trashes");
        fs::create_dir_all(&trashes).unwrap();
        fs::set_permissions(&trashes, fs::Permissions::from_mode(0o1333)).unwrap();
        let restore = RestoreMode {
            path: trashes,
            mode: 0o755,
        };
        (root.to_path_buf(), restore)
    }

    #[test]
    fn own_folder_is_read_in_a_trashes_that_cannot_be_listed() {
        let temp = tempdir();
        let (volume, _restore) = make_volume(&temp.path().join("volume"));
        let uid = current_uid();
        let other = volume.join(".Trashes").join((uid + 1).to_string());
        fs::create_dir(&other).unwrap();
        fs::write(other.join("other-user.txt"), b"other").unwrap();
        assert!(fs::read_dir(volume.join(".Trashes")).is_err());

        let bin = scan_volume_trash(&volume, uid).expect("volume has a trash directory");
        assert_eq!(bin.error, None);
        assert!(bin.items.is_empty());

        let own = volume.join(".Trashes").join(uid.to_string());
        fs::create_dir(&own).unwrap();
        fs::write(own.join("mine.txt"), b"mine").unwrap();
        let bin = scan_volume_trash(&volume, uid).unwrap();
        assert_eq!(bin.error, None);
        assert_eq!(bin.items, [item_id(&volume.to_string_lossy(), b"mine.txt")]);
        assert_eq!(bin.bytes, 4);
    }

    #[test]
    fn a_user_folder_owned_by_someone_else_is_unreadable() {
        let temp = tempdir();
        let (volume, _restore) = make_volume(&temp.path().join("volume"));
        // Named for another user, but owned by the one running the test.
        let uid = current_uid() + 1;
        fs::create_dir(volume.join(".Trashes").join(uid.to_string())).unwrap();

        let bin = scan_volume_trash(&volume, uid).unwrap();
        assert_eq!(bin.error, Some(TrashReason::Io));
    }

    #[test]
    fn volume_trash_missing_or_linked_is_handled_safely() {
        let temp = tempdir();
        let uid = current_uid();
        let name = uid.to_string();
        let volume = temp.path().join("empty-volume");
        fs::create_dir(&volume).unwrap();
        assert!(scan_volume_trash(&volume, uid).is_none());

        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join(&name)).unwrap();
        fs::write(outside.join(&name).join("outside.txt"), b"outside").unwrap();
        symlink(&outside, volume.join(".Trashes")).unwrap();
        let bin = scan_volume_trash(&volume, uid).unwrap();
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let (linked, _restore) = make_volume(&temp.path().join("linked-volume"));
        symlink(&outside, linked.join(".Trashes").join(&name)).unwrap();
        let bin = scan_volume_trash(&linked, uid).unwrap();
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());
    }

    #[test]
    fn long_names_are_listed_with_stable_ids() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::create_dir(&trash).unwrap();
        let long_name = OsString::from("x".repeat(200));
        fs::write(trash.join(&long_name), b"ccc").unwrap();

        let bin = scan_home_trash(temp.path());
        assert_eq!(bin.error, None);
        assert_eq!(bin.items, [item_id("Home", "x".repeat(200).as_bytes())]);
        assert_eq!(bin.bytes, 3);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_are_listed_with_distinct_ids() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::create_dir(&trash).unwrap();
        fs::write(trash.join(OsString::from_vec(b"bad-\xff".to_vec())), b"a").unwrap();
        fs::write(trash.join(OsString::from_vec(b"bad-\xfe".to_vec())), b"bb").unwrap();

        let bin = scan_home_trash(temp.path());
        assert_eq!(bin.error, None);
        assert_eq!(
            bin.items,
            [item_id("Home", b"bad-\xfe"), item_id("Home", b"bad-\xff")]
        );
        assert_eq!(bin.bytes, 3);
    }
}
