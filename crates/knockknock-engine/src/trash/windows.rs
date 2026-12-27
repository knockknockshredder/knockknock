//! Windows Recycle Bin. Each user has a folder named after their SID; `$R...`
//! is a deleted item and `$I...` with the same rest of the name is its record:
//! <https://github.com/libyal/dtformats/blob/main/documentation/Windows%20Recycle.Bin%20file%20formats.asciidoc>
//! Anything else there, `desktop.ini` included, belongs to the system.

use super::{entry, is_folder, kind_of, names, Bin, Folder};
use crate::shredder::cancel::CancellationToken;
use std::collections::BTreeMap;
use std::path::Path;

fn own_folder(recycle: &Path, sid: &str, cancel: &CancellationToken) -> Folder {
    let mut entries = Vec::new();
    let own = recycle.join(sid);
    if is_folder(recycle, None)? {
        let mut contents = Vec::new();
        let mut records = BTreeMap::new();
        for (name, metadata) in names(&own, None)? {
            match name.as_encoded_bytes() {
                [b'$', b'R' | b'r', ..] => contents.push((name, metadata)),
                [b'$', b'I' | b'i', rest @ ..] if !metadata.is_dir() => {
                    records.insert(rest.to_vec(), (name, metadata));
                }
                _ => {}
            }
        }
        for (name, metadata) in contents {
            let record = records
                .remove(&name.as_encoded_bytes()[2..])
                .map(|(name, metadata)| (own.join(name), kind_of(&metadata)));
            entries.push(entry("item", &own, &name, &metadata, record, cancel));
        }
        // A record without content still holds the item's original name.
        for (name, metadata) in records.into_values() {
            entries.push(entry("record", &own, &name, &metadata, None, cancel));
        }
    }
    Ok((entries, Vec::new()))
}

pub(super) fn scan_recycle_bin_root(
    root: &Path,
    sid: &str,
    drive: String,
    cancel: &CancellationToken,
) -> Bin {
    Bin::new(drive, own_folder(&root.join("$Recycle.Bin"), sid, cancel))
}

#[cfg(windows)]
const DRIVE_REMOVABLE: u32 = 2;
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;
#[cfg(windows)]
const DRIVE_RAMDISK: u32 = 6;

#[cfg(windows)]
pub(super) fn scan_local_drives(
    cancel: &CancellationToken,
) -> Result<Vec<Bin>, super::TrashReason> {
    use windows_sys::Win32::Foundation::ERROR_NOT_READY;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let sid = crate::browser::process::current_user_sid().ok_or(super::TrashReason::Io)?;
    let mut bins = Vec::new();
    for letter in b'A'..=b'Z' {
        let root_text = format!("{}:\\", letter as char);
        let wide: Vec<u16> = root_text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string.
        let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
        // A drive without a medium, such as an empty card reader, has no bin.
        let no_medium = || {
            std::fs::symlink_metadata(&root_text)
                .is_err_and(|error| error.raw_os_error() == Some(ERROR_NOT_READY as i32))
        };
        if matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) && !no_medium() {
            let drive = format!("{}:", letter as char);
            let root = Path::new(&root_text);
            bins.push(scan_recycle_bin_root(root, &sid, drive, cancel));
        }
    }
    Ok(bins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shredder::root_execution::types::TargetKind;
    use crate::test_support::tempdir;
    use crate::trash::{Entry, TrashReason};
    use std::fs;
    use std::path::PathBuf;

    fn make_bin(root: &Path, sid: &str) -> PathBuf {
        let bin = root.join("$Recycle.Bin").join(sid);
        fs::create_dir_all(&bin).unwrap();
        bin
    }

    fn scan(root: &Path, sid: &str) -> Bin {
        scan_recycle_bin_root(root, sid, "C:".to_string(), &CancellationToken::new())
    }

    fn entries(bin: &Bin) -> Vec<&Entry> {
        let mut entries: Vec<&Entry> = bin.listing.as_ref().unwrap().iter().collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        entries
    }

    fn file_name(path: &Path) -> &str {
        path.file_name().unwrap().to_str().unwrap()
    }

    fn contents(bin: &Bin) -> Vec<(&str, Option<&str>)> {
        entries(bin)
            .into_iter()
            .map(|entry| {
                let record = entry.record.as_ref().map(|(path, _)| file_name(path));
                (file_name(&entry.path), record)
            })
            .collect()
    }

    fn make_dir_link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    }

    fn make_file_link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }

    #[test]
    fn content_is_paired_with_its_record_and_the_bin_keeps_its_own_files() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        fs::write(bin.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        fs::write(bin.join("$IABC.txt"), b"record").unwrap();
        fs::write(bin.join("$RABC.txt"), b"hello").unwrap();
        fs::write(bin.join("$IORPHAN.txt"), b"record").unwrap();
        fs::create_dir_all(bin.join("$RFOLDER/nested")).unwrap();
        fs::write(bin.join("$RFOLDER/nested/small.txt"), b"123").unwrap();

        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.drive, "C:");
        assert_eq!(
            contents(&result),
            [
                ("$IORPHAN.txt", None),
                ("$RABC.txt", Some("$IABC.txt")),
                ("$RFOLDER", None),
            ]
        );
        assert_eq!(result.report().bytes, 6 + 5 + 3);
    }

    #[test]
    fn another_users_bin_is_never_looked_at() {
        let temp = tempdir();
        let other = make_bin(temp.path(), "S-1-5-21-other");
        fs::write(other.join("$ROTHER.txt"), b"secret").unwrap();
        assert!(entries(&scan(temp.path(), "S-1-5-21-own")).is_empty());

        let own = make_bin(temp.path(), "S-1-5-21-own");
        fs::write(own.join("$RMINE.txt"), b"mine").unwrap();
        assert_eq!(
            contents(&scan(temp.path(), "S-1-5-21-own")),
            [("$RMINE.txt", None)]
        );
    }

    #[test]
    fn empty_bin_and_missing_bin_are_readable_and_empty() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        fs::write(bin.join("desktop.ini"), b"metadata").unwrap();
        assert!(entries(&scan(root, "S-1-5-21-own")).is_empty());
        let missing = temp.path().join("no-recycle-bin");
        assert!(entries(&scan(&missing, "S-1-5-21-own")).is_empty());
    }

    #[test]
    fn links_are_not_followed_as_bin_or_inside() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        let outside_bin = make_bin(&outside, "S-1-5-21-own");
        fs::write(outside_bin.join("$RSECRET.txt"), b"secret").unwrap();

        let linked_root = temp.path().join("linked-root");
        fs::create_dir_all(linked_root.join("$Recycle.Bin")).unwrap();
        make_dir_link(&outside_bin, &linked_root.join("$Recycle.Bin/S-1-5-21-own"));
        let result = scan(&linked_root, "S-1-5-21-own").report();
        assert_eq!(result.error, Some(TrashReason::Link));
        assert!(result.items.is_empty());

        let linked_recycle_root = temp.path().join("linked-recycle");
        fs::create_dir(&linked_recycle_root).unwrap();
        make_dir_link(
            &outside.join("$Recycle.Bin"),
            &linked_recycle_root.join("$Recycle.Bin"),
        );
        let result = scan(&linked_recycle_root, "S-1-5-21-own").report();
        assert_eq!(result.error, Some(TrashReason::Link));

        let root = temp.path().join("root");
        let bin = make_bin(&root, "S-1-5-21-own");
        let secret = temp.path().join("secret.bin");
        fs::write(&secret, vec![9_u8; 1024 * 1024]).unwrap();
        make_file_link(&secret, &bin.join("$RLINK.bin"));
        fs::create_dir(bin.join("$RFOLDER")).unwrap();
        make_dir_link(&outside, &bin.join("$RFOLDER/link"));
        make_file_link(&secret, &bin.join("$RFOLDER/big-link"));
        let result = scan(&root, "S-1-5-21-own");
        let kinds: Vec<_> = entries(&result).iter().map(|entry| entry.kind).collect();
        assert_eq!(kinds, [TargetKind::Directory, TargetKind::BinLink]);
        assert!(result.report().bytes < 1024 * 1024);
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let root = temp.path();
        fs::create_dir_all(root.join("$Recycle.Bin")).unwrap();
        fs::write(root.join("$Recycle.Bin/S-1-5-21-own"), b"file").unwrap();
        let result = scan(root, "S-1-5-21-own").report();
        assert_eq!(result.error, Some(TrashReason::NotADirectory));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked_root = temp.path().join("locked-root");
            let bin = make_bin(&locked_root, "S-1-5-21-own");
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o000)).unwrap();
            let result = scan(&locked_root, "S-1-5-21-own").report();
            let _ = fs::set_permissions(&bin, fs::Permissions::from_mode(0o755));
            assert_eq!(result.error, Some(TrashReason::PermissionDenied));
            assert!(result.items.is_empty());
        }
    }

    #[test]
    fn long_names_are_listed() {
        let temp = tempdir();
        let bin = make_bin(temp.path(), "S-1-5-21-own");
        let name = format!("$R{}.txt", "x".repeat(200));
        fs::write(bin.join(&name), b"12345678901").unwrap();

        let result = scan(temp.path(), "S-1-5-21-own");
        assert_eq!(contents(&result), [(name.as_str(), None)]);
        assert_eq!(result.report().bytes, 11);
    }
}
