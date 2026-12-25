//! Windows Recycle Bin read-only listing. Each user has a folder named after
//! their SID; every `$R...` entry in it is one deleted item:
//! <https://github.com/libyal/dtformats/blob/main/documentation/Windows%20Recycle.Bin%20file%20formats.asciidoc>

use super::{item_id, Listing, TrashBin, TrashReason};
use crate::browser::paths::is_link_metadata;
use std::io;
use std::path::Path;

fn map_io_error(error: io::Error) -> TrashReason {
    if error.kind() == io::ErrorKind::PermissionDenied {
        TrashReason::PermissionDenied
    } else {
        TrashReason::Io
    }
}

fn check_directory(path: &Path) -> Result<bool, TrashReason> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(map_io_error(error)),
        Ok(metadata) if is_link_metadata(&metadata) => Err(TrashReason::Link),
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(TrashReason::NotADirectory),
    }
}

/// Logical size of an entry. Links are never followed; a link counts as itself.
fn logical_size(path: &Path, metadata: &std::fs::Metadata) -> u64 {
    if is_link_metadata(metadata) || !metadata.is_dir() {
        return metadata.len();
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries.flatten().fold(0, |total, entry| {
        let path = entry.path();
        std::fs::symlink_metadata(&path).map_or(total, |metadata| {
            total.saturating_add(logical_size(&path, &metadata))
        })
    })
}

fn list_entries(bin: &Path, drive: &str) -> Listing {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(bin).map_err(map_io_error)? {
        let entry = entry.map_err(map_io_error)?;
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        if !matches!(name, [b'$', b'R' | b'r', ..]) {
            continue;
        }
        let path = entry.path();
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                entries.push((item_id(drive, name), logical_size(&path, &metadata)))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(map_io_error(error)),
        }
    }
    Ok(entries)
}

pub(super) fn scan_recycle_bin_root(root: &Path, sid: &str, drive: String) -> TrashBin {
    let recycle = root.join("$Recycle.Bin");
    let bin = recycle.join(sid);
    let listing = check_directory(&recycle).and_then(|exists| {
        if exists && check_directory(&bin)? {
            list_entries(&bin, &drive)
        } else {
            Ok(Vec::new())
        }
    });
    TrashBin::new(drive, listing)
}

#[cfg(windows)]
const DRIVE_REMOVABLE: u32 = 2;
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;
#[cfg(windows)]
const DRIVE_RAMDISK: u32 = 6;

#[cfg(windows)]
pub(super) fn scan_local_drives() -> Result<Vec<TrashBin>, TrashReason> {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let sid = current_user_sid().ok_or(TrashReason::Io)?;
    let mut bins = Vec::new();
    for letter in b'A'..=b'Z' {
        let root_text = format!("{}:\\", letter as char);
        let wide: Vec<u16> = root_text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string.
        let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
            let drive = format!("{}:", letter as char);
            bins.push(scan_recycle_bin_root(Path::new(&root_text), &sid, drive));
        }
    }
    Ok(bins)
}

#[cfg(windows)]
fn current_user_sid() -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{LocalFree, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process pseudo handle is always valid; `token`
    // receives the opened handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    if token.is_null() || token == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `token` came from OpenProcessToken and is owned here.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };

    let mut length = 0_u32;
    // SAFETY: a null buffer of length zero asks for the needed length.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut length,
        )
    };
    if length == 0 {
        return None;
    }
    // `u64` elements give the alignment `TOKEN_USER` needs.
    let mut buffer = vec![0_u64; (length as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `length` bytes long.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    };
    if read == 0 || buffer.is_empty() {
        return None;
    }
    // SAFETY: the buffer starts with a TOKEN_USER whose SID points into it.
    let sid = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() }.User.Sid;
    if sid.is_null() {
        return None;
    }
    let mut sid_string: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is valid for the token buffer; `sid_string` receives an
    // allocated NUL-terminated string.
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_string) } == 0 || sid_string.is_null() {
        return None;
    }
    let mut length = 0_usize;
    // SAFETY: the API returns a NUL-terminated UTF-16 string.
    while unsafe { *sid_string.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: the first `length` units are initialized and non-overlapping.
    let units = unsafe { std::slice::from_raw_parts(sid_string, length) };
    let text = OsString::from_wide(units).to_string_lossy().into_owned();
    // SAFETY: the string was allocated by ConvertSidToStringSidW and is freed
    // exactly once.
    unsafe {
        let _ = LocalFree(sid_string.cast());
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory")
    }

    fn make_bin(root: &Path, sid: &str) -> PathBuf {
        let bin = root.join("$Recycle.Bin").join(sid);
        fs::create_dir_all(&bin).unwrap();
        bin
    }

    fn scan(root: &Path, sid: &str) -> TrashBin {
        scan_recycle_bin_root(root, sid, "C:".to_string())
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
    fn lists_r_entries_only_and_ignores_other_users() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        fs::write(bin.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        fs::write(bin.join("$IABC.txt"), b"record").unwrap();
        fs::write(bin.join("$RABC.txt"), b"hello").unwrap();
        fs::write(bin.join("$IORPHAN.txt"), b"record").unwrap();
        fs::create_dir_all(bin.join("$RFOLDER/nested")).unwrap();
        fs::write(bin.join("$RFOLDER/nested/small.txt"), b"123").unwrap();

        let other = make_bin(root, "S-1-5-21-other");
        fs::write(other.join("$ROTHER.txt"), b"other user").unwrap();

        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.error, None);
        assert_eq!(result.drive, "C:");
        assert_eq!(
            result.items,
            [item_id("C:", b"$RABC.txt"), item_id("C:", b"$RFOLDER")]
        );
        assert_eq!(result.bytes, 8);

        // Another user's bin is not consulted even when the own bin is absent.
        let empty_root = temp.path().join("empty-root");
        let other = make_bin(&empty_root, "S-1-5-21-other");
        fs::write(other.join("$ROTHER.txt"), b"secret").unwrap();
        let result = scan(&empty_root, "S-1-5-21-own");
        assert_eq!(result.error, None);
        assert!(result.items.is_empty());
    }

    #[test]
    fn empty_bin_and_missing_bin_are_readable_and_empty() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        fs::write(bin.join("desktop.ini"), b"metadata").unwrap();
        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.error, None);
        assert!(result.items.is_empty());

        let result = scan(&temp.path().join("no-recycle-bin"), "S-1-5-21-own");
        assert_eq!(result.error, None);
        assert!(result.items.is_empty());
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
        let result = scan(&linked_root, "S-1-5-21-own");
        assert_eq!(result.error, Some(TrashReason::Link));
        assert!(result.items.is_empty());

        let linked_recycle_root = temp.path().join("linked-recycle");
        fs::create_dir(&linked_recycle_root).unwrap();
        make_dir_link(
            &outside.join("$Recycle.Bin"),
            &linked_recycle_root.join("$Recycle.Bin"),
        );
        let result = scan(&linked_recycle_root, "S-1-5-21-own");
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
        assert_eq!(result.error, None);
        assert_eq!(result.items.len(), 2);
        assert!(result.bytes < 1024 * 1024);
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let root = temp.path();
        fs::create_dir_all(root.join("$Recycle.Bin")).unwrap();
        fs::write(root.join("$Recycle.Bin/S-1-5-21-own"), b"file").unwrap();
        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.error, Some(TrashReason::NotADirectory));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked_root = temp.path().join("locked-root");
            let bin = make_bin(&locked_root, "S-1-5-21-own");
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o000)).unwrap();
            let result = scan(&locked_root, "S-1-5-21-own");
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
        assert_eq!(result.items, [item_id("C:", name.as_bytes())]);
        assert_eq!(result.bytes, 11);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_do_not_collide() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let temp = tempdir();
        let bin = make_bin(temp.path(), "S-1-5-21-own");
        for name in [&b"$Rbad-\xff"[..], &b"$Rbad-\xfe"[..]] {
            fs::write(bin.join(OsString::from_vec(name.to_vec())), b"data").unwrap();
        }
        let result = scan(temp.path(), "S-1-5-21-own");
        assert_eq!(
            result.items,
            [item_id("C:", b"$Rbad-\xfe"), item_id("C:", b"$Rbad-\xff")]
        );
    }
}
