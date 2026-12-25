//! The macOS Trash: `~/.Trash`, and `.Trashes/<uid>` on other volumes.
//! `.DS_Store` there holds what "Put Back" needs, the original names included.

use super::{entry, is_folder, names, Bin, Folder, Leftover, TrashReason};
#[cfg(target_os = "macos")]
use std::ffi::OsStr;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
pub(super) fn scan_local_trash() -> Result<Vec<Bin>, TrashReason> {
    let home = crate::shredder::policy::account_home().map_err(|_| TrashReason::Io)?;
    let uid = rustix::process::getuid().as_raw();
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

/// The name list is left while any item remains, since the system still needs
/// it for that item.
fn trash_folder(folder: &Path, owner: Option<u32>) -> Folder {
    let entries = names(folder, owner)?
        .into_iter()
        .filter(|(name, _)| name != ".DS_Store")
        .map(|(name, metadata)| entry("item", folder, &name, &metadata, None))
        .collect();
    let list = Leftover {
        path: folder.join(".DS_Store"),
        only_if_alone: true,
    };
    Ok((entries, vec![list]))
}

fn scan_home_trash(home: &Path) -> Bin {
    Bin::new("Home".to_string(), trash_folder(&home.join(".Trash"), None))
}

/// `.Trashes` can be entered but not listed (mode 1333), so the user's folder
/// in it is read by its path.
fn scan_volume_trash(mount: &Path, uid: u32) -> Option<Bin> {
    let trashes = mount.join(".Trashes");
    let listing = match is_folder(&trashes, None) {
        Ok(false) => return None,
        Ok(true) => trash_folder(&trashes.join(uid.to_string()), Some(uid)),
        Err(reason) => Err(reason),
    };
    Some(Bin::new(mount.to_string_lossy().into_owned(), listing))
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
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::PathBuf;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory")
    }

    fn current_uid() -> u32 {
        rustix::process::getuid().as_raw()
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

    fn item_names(bin: &Bin) -> Vec<&str> {
        let mut names: Vec<&str> = bin
            .listing
            .as_ref()
            .unwrap()
            .iter()
            .map(|entry| entry.path.file_name().unwrap().to_str().unwrap())
            .collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn the_name_list_is_not_an_item() {
        let temp = tempdir();
        let trash = temp.path().join(".Trash");
        fs::create_dir(&trash).unwrap();
        fs::write(trash.join(".DS_Store"), b"metadata").unwrap();

        let bin = scan_home_trash(temp.path());

        assert_eq!(bin.drive, "Home");
        assert!(item_names(&bin).is_empty());
        assert_eq!(bin.report().bytes, 0);
        assert_eq!(bin.leftovers[0].path, trash.join(".DS_Store"));
        assert!(bin.leftovers[0].only_if_alone);
    }

    #[test]
    fn lists_files_and_directories_with_stable_ids_and_sizes() {
        let temp = tempdir();
        let folder = temp.path().join(".Trash/folder");
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(temp.path().join(".Trash/note.txt"), b"hello").unwrap();
        fs::write(folder.join("nested/a.bin"), b"1234567").unwrap();
        fs::write(folder.join("b.bin"), b"abc").unwrap();

        let first = scan_home_trash(temp.path());

        assert_eq!(item_names(&first), ["folder", "note.txt"]);
        assert_eq!(first.report().bytes, 15);
        assert_eq!(first.report(), scan_home_trash(temp.path()).report());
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
        let bin = scan_home_trash(&linked_home).report();
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        // A link inside the bin: listed as the link itself, never followed.
        let home = temp.path().join("home");
        let trash = home.join(".Trash");
        fs::create_dir_all(trash.join("folder")).unwrap();
        symlink(&outside, trash.join("folder/secret-link")).unwrap();
        symlink(&outside, trash.join("top-link")).unwrap();
        let bin = scan_home_trash(&home).report();
        assert_eq!(bin.error, None);
        assert_eq!(bin.items.len(), 2);
        assert!(bin.bytes < 4096);
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        fs::write(temp.path().join(".Trash"), b"not a directory").unwrap();
        let bin = scan_home_trash(temp.path()).report();
        assert_eq!(bin.error, Some(TrashReason::NotADirectory));

        let home = temp.path().join("locked-home");
        let locked_trash = home.join(".Trash");
        fs::create_dir_all(&locked_trash).unwrap();
        fs::set_permissions(&locked_trash, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = RestoreMode {
            path: locked_trash,
            mode: 0o755,
        };
        let bin = scan_home_trash(&home).report();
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
        assert!(item_names(&bin).is_empty());

        let own = volume.join(".Trashes").join(uid.to_string());
        fs::create_dir(&own).unwrap();
        fs::write(own.join("mine.txt"), b"mine").unwrap();
        let bin = scan_volume_trash(&volume, uid).unwrap();
        assert_eq!(item_names(&bin), ["mine.txt"]);
        assert_eq!(bin.report().bytes, 4);
    }

    #[test]
    fn a_user_folder_owned_by_someone_else_is_unreadable() {
        let temp = tempdir();
        let (volume, _restore) = make_volume(&temp.path().join("volume"));
        // Named for another user, but owned by the one running the test.
        let uid = current_uid() + 1;
        fs::create_dir(volume.join(".Trashes").join(uid.to_string())).unwrap();

        let bin = scan_volume_trash(&volume, uid).unwrap().report();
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
        let bin = scan_volume_trash(&volume, uid).unwrap().report();
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let (linked, _restore) = make_volume(&temp.path().join("linked-volume"));
        symlink(&outside, linked.join(".Trashes").join(&name)).unwrap();
        let bin = scan_volume_trash(&linked, uid).unwrap().report();
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());
    }
}
