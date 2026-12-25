//! freedesktop.org Trash specification 1.0 implementation for Linux:
//! <https://specifications.freedesktop.org/trash/latest/>

use super::unix::{self, is_directory, list_entries, open_dir_at};
use super::{Listing, TrashBin, TrashReason};
use rustix::fd::OwnedFd;
use rustix::fs::{statat, AtFlags, CWD};
use rustix::io::Errno;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
pub(super) fn scan_local_trash() -> Result<Vec<TrashBin>, TrashReason> {
    let home = unix::account_home().map_err(|_| TrashReason::Io)?;
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let mut bins = vec![scan_home_trash(&home_trash_dir(
        xdg_data_home.as_deref(),
        &home,
    ))];

    let uid = unix::current_uid();
    let mut points: Vec<PathBuf> = mount_table()?
        .into_iter()
        .filter(|mount| !is_network_filesystem(&mount.filesystem))
        .map(|mount| mount.point)
        .collect();
    points.sort();
    points.dedup();
    bins.extend(
        points
            .iter()
            .filter_map(|point| scan_mount_trash(point, uid)),
    );
    Ok(bins)
}

pub(super) fn home_trash_dir(xdg_data_home: Option<&Path>, home: &Path) -> PathBuf {
    match xdg_data_home {
        Some(path) if path.is_absolute() => path.join("Trash"),
        _ => home.join(".local/share/Trash"),
    }
}

pub(super) fn scan_home_trash(trash_dir: &Path) -> TrashBin {
    let listing = list_trash(open_dir_at(CWD, trash_dir), "Home");
    TrashBin::new("Home".to_string(), listing)
}

pub(super) fn scan_mount_trash(topdir: &Path, uid: u32) -> Option<TrashBin> {
    let shared = open_shared_trash(topdir, uid);
    let private = open_dir_at(CWD, topdir.join(format!(".Trash-{uid}")));
    if matches!((&shared, &private), (Ok(None), Ok(None))) {
        return None;
    }
    let drive = topdir.to_string_lossy().into_owned();
    let listing = list_trash(shared, &format!("{drive}:shared")).and_then(|mut entries| {
        entries.extend(list_trash(private, &format!("{drive}:private"))?);
        Ok(entries)
    });
    Some(TrashBin::new(drive, listing))
}

/// `$topdir/.Trash/$uid`. The specification says to ignore `$topdir/.Trash`
/// unless it is a real directory, not a link, with the sticky bit set.
fn open_shared_trash(topdir: &Path, uid: u32) -> Result<Option<OwnedFd>, TrashReason> {
    let root = topdir.join(".Trash");
    match statat(CWD, &root, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if is_directory(&stat) && stat.st_mode & 0o1000 != 0 => {
            match open_dir_at(CWD, &root)? {
                Some(shared) => open_dir_at(&shared, uid.to_string()),
                None => Ok(None),
            }
        }
        Ok(_) => Ok(None),
        Err(error) if error == Errno::NOENT => Ok(None),
        Err(error) => Err(unix::map_errno(error)),
    }
}

/// Every entry in `$trash/files` is one trashed item.
fn list_trash(trash_dir: Result<Option<OwnedFd>, TrashReason>, id_prefix: &str) -> Listing {
    let Some(trash_dir) = trash_dir? else {
        return Ok(Vec::new());
    };
    match open_dir_at(&trash_dir, "files")? {
        Some(files) => list_entries(&files, id_prefix, None),
        None => Ok(Vec::new()),
    }
}

struct Mount {
    point: PathBuf,
    filesystem: String,
}

#[cfg(target_os = "linux")]
fn mount_table() -> Result<Vec<Mount>, TrashReason> {
    let table = std::fs::read("/proc/self/mountinfo").map_err(|_| TrashReason::Io)?;
    parse_mountinfo(&table).ok_or(TrashReason::Io)
}

/// `proc_pid_mountinfo(5)`: the mount point is field 5 and the filesystem
/// follows the `-` separator. Paths are escaped as `\ooo`.
fn parse_mountinfo(table: &[u8]) -> Option<Vec<Mount>> {
    let text = |field: &[u8]| String::from_utf8(field.to_vec()).ok();
    let path = |field: &[u8]| {
        let mut bytes = Vec::with_capacity(field.len());
        let mut rest = field;
        while let Some((&byte, after)) = rest.split_first() {
            if byte == b'\\' {
                let code = std::str::from_utf8(after.get(..3)?).ok()?;
                bytes.push(u8::from_str_radix(code, 8).ok()?);
                rest = &after[3..];
            } else {
                bytes.push(byte);
                rest = after;
            }
        }
        Some(PathBuf::from(OsString::from_vec(bytes)))
    };

    table
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&[u8]> = line.split(|&byte| byte == b' ').collect();
            let separator = fields.iter().position(|&field| field == b"-")?;
            Some(Mount {
                point: path(fields.get(4)?)?,
                filesystem: text(fields.get(separator + 1)?)?,
            })
        })
        .collect()
}

fn is_network_filesystem(kind: &str) -> bool {
    matches!(
        kind,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "ceph" | "9p" | "afs" | "ncpfs"
    ) || kind.starts_with("fuse")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trash::item_id;
    use std::fs;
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

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn make_home_trash(root: &Path) -> PathBuf {
        let trash = root.join("Trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        trash
    }

    #[test]
    fn home_trash_follows_xdg_data_home() {
        assert_eq!(
            home_trash_dir(Some(Path::new("/data/xdg")), Path::new("/home/u")),
            PathBuf::from("/data/xdg/Trash")
        );
        assert_eq!(
            home_trash_dir(Some(Path::new("relative")), Path::new("/home/u")),
            PathBuf::from("/home/u/.local/share/Trash")
        );
        assert_eq!(
            home_trash_dir(Some(Path::new("")), Path::new("/home/u")),
            PathBuf::from("/home/u/.local/share/Trash")
        );
        assert_eq!(
            home_trash_dir(None, Path::new("/home/u")),
            PathBuf::from("/home/u/.local/share/Trash")
        );
    }

    #[test]
    fn home_trash_lists_every_entry_in_files() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        fs::write(trash.join("files/note.txt"), b"hello").unwrap();
        fs::create_dir(trash.join("files/folder")).unwrap();
        fs::write(trash.join("files/folder/a"), b"abc").unwrap();

        let bin = scan_home_trash(&trash);
        assert_eq!(bin.error, None);
        assert_eq!(
            bin.items,
            [item_id("Home", b"folder"), item_id("Home", b"note.txt")]
        );
        assert_eq!(bin.bytes, 8);
    }

    #[test]
    fn empty_trash_is_readable_and_empty() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        let bin = scan_home_trash(&trash);
        assert_eq!(bin.error, None);
        assert!(bin.items.is_empty());
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let trash = temp.path().join("Trash");
        fs::write(&trash, b"file").unwrap();
        let bin = scan_home_trash(&trash);
        assert_eq!(bin.error, Some(TrashReason::NotADirectory));
        assert!(bin.items.is_empty());

        let locked = temp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        set_mode(&locked, 0o000);
        let _restore = RestoreMode {
            path: locked.clone(),
            mode: 0o755,
        };
        let bin = scan_home_trash(&locked);
        assert_eq!(bin.error, Some(TrashReason::PermissionDenied));
    }

    #[test]
    fn links_as_bin_or_inside_are_never_followed() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        let outside_trash = make_home_trash(&outside);
        fs::write(
            outside_trash.join("files/outside.bin"),
            vec![1_u8; 1024 * 1024],
        )
        .unwrap();

        let linked_trash = temp.path().join("linked");
        symlink(&outside_trash, &linked_trash).unwrap();
        let bin = scan_home_trash(&linked_trash);
        assert_eq!(bin.error, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let home = temp.path().join("home");
        let trash = make_home_trash(&home);
        fs::create_dir_all(trash.join("files/folder")).unwrap();
        symlink(
            outside_trash.join("files/outside.bin"),
            trash.join("files/folder/big-link"),
        )
        .unwrap();
        symlink(&outside_trash, trash.join("files/top-link")).unwrap();
        let bin = scan_home_trash(&trash);
        assert_eq!(bin.error, None);
        assert_eq!(bin.items.len(), 2);
        assert!(bin.bytes < 1024 * 1024);

        let files_link = temp.path().join("files-link");
        fs::create_dir(&files_link).unwrap();
        symlink(outside_trash.join("files"), files_link.join("files")).unwrap();
        let bin = scan_home_trash(&files_link);
        assert_eq!(bin.error, Some(TrashReason::Link));
    }

    #[test]
    fn mount_trash_uses_private_fallback_and_ignores_other_users() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        fs::create_dir_all(mount.join(".Trash-1000/files")).unwrap();
        fs::write(mount.join(".Trash-1000/files/mine.txt"), b"mine").unwrap();
        fs::create_dir_all(mount.join(".Trash-2000/files")).unwrap();
        fs::write(mount.join(".Trash-2000/files/other.txt"), b"other").unwrap();

        let bin = scan_mount_trash(&mount, 1000).unwrap();
        let drive = mount.to_string_lossy();
        assert_eq!(bin.error, None);
        assert_eq!(bin.drive, drive);
        assert_eq!(
            bin.items,
            [item_id(&format!("{drive}:private"), b"mine.txt")]
        );
        assert_eq!(bin.bytes, 4);
    }

    #[test]
    fn a_sticky_shared_trash_is_listed_together_with_the_private_one() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let shared = mount.join(".Trash");
        fs::create_dir_all(shared.join("1000/files")).unwrap();
        fs::write(shared.join("1000/files/same.txt"), b"shared").unwrap();
        fs::create_dir_all(shared.join("2000/files")).unwrap();
        fs::write(shared.join("2000/files/other.txt"), b"other").unwrap();
        set_mode(&shared, 0o1777);
        fs::create_dir_all(mount.join(".Trash-1000/files")).unwrap();
        fs::write(mount.join(".Trash-1000/files/same.txt"), b"priv").unwrap();

        let bin = scan_mount_trash(&mount, 1000).unwrap();
        let drive = mount.to_string_lossy();
        assert_eq!(bin.error, None);
        assert_eq!(
            bin.items,
            [
                item_id(&format!("{drive}:private"), b"same.txt"),
                item_id(&format!("{drive}:shared"), b"same.txt"),
            ]
        );
        assert_eq!(bin.bytes, 10);
    }

    #[test]
    fn a_shared_trash_failing_the_checks_is_ignored_and_the_private_one_is_read() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join("1000/files")).unwrap();
        fs::write(outside.join("1000/files/outside.txt"), b"outside").unwrap();
        set_mode(&outside, 0o1777);

        let not_sticky = temp.path().join("not-sticky");
        fs::create_dir_all(not_sticky.join(".Trash/1000/files")).unwrap();
        fs::write(not_sticky.join(".Trash/1000/files/item.txt"), b"item").unwrap();
        set_mode(&not_sticky.join(".Trash"), 0o777);
        let linked = temp.path().join("linked");
        fs::create_dir(&linked).unwrap();
        symlink(&outside, linked.join(".Trash")).unwrap();
        let file = temp.path().join("file");
        fs::create_dir(&file).unwrap();
        fs::write(file.join(".Trash"), b"file").unwrap();

        for mount in [not_sticky, linked, file] {
            assert_eq!(scan_mount_trash(&mount, 1000), None, "{mount:?}");

            fs::create_dir_all(mount.join(".Trash-1000/files")).unwrap();
            fs::write(mount.join(".Trash-1000/files/mine.txt"), b"mine").unwrap();
            let bin = scan_mount_trash(&mount, 1000).unwrap();
            let prefix = format!("{}:private", mount.to_string_lossy());
            assert_eq!(bin.error, None);
            assert_eq!(bin.items, [item_id(&prefix, b"mine.txt")]);
        }
    }

    #[test]
    fn a_linked_user_folder_or_private_trash_is_unreadable() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join("files")).unwrap();

        let linked_uid = temp.path().join("linked-uid");
        fs::create_dir_all(linked_uid.join(".Trash")).unwrap();
        set_mode(&linked_uid.join(".Trash"), 0o1777);
        symlink(&outside, linked_uid.join(".Trash/1000")).unwrap();
        let linked_private = temp.path().join("linked-private");
        fs::create_dir(&linked_private).unwrap();
        symlink(&outside, linked_private.join(".Trash-1000")).unwrap();

        for mount in [linked_uid, linked_private] {
            let bin = scan_mount_trash(&mount, 1000).unwrap();
            assert_eq!(bin.error, Some(TrashReason::Link));
            assert!(bin.items.is_empty());
        }
    }

    #[test]
    fn mount_without_trash_directories_is_skipped() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        fs::create_dir(&mount).unwrap();
        assert!(scan_mount_trash(&mount, 1000).is_none());
    }

    #[test]
    fn mountinfo_parses_escaped_paths_and_network_filesystems() {
        let table =
            b"36 35 98:0 / /mnt/a\\040b rw,noatime master:1 - ext4 /dev/root rw\n24 35 0:50 / /mnt/net rw - nfs4 server:/x rw\n";
        let mounts = parse_mountinfo(table).unwrap();
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].point, PathBuf::from("/mnt/a b"));
        assert_eq!(mounts[0].filesystem, "ext4");
        assert!(!is_network_filesystem(&mounts[0].filesystem));
        assert_eq!(mounts[1].filesystem, "nfs4");
        assert!(is_network_filesystem(&mounts[1].filesystem));
        assert!(is_network_filesystem("fuse.sshfs"));
        assert!(parse_mountinfo(b"36 35 98:0 / /mnt rw\n").is_none());
    }
}
