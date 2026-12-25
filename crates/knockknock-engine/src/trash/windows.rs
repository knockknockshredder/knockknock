//! Windows Recycle Bin `$I`/`$R` parsing and read-only listing.
//!
//! Layout references:
//! - location and per-user SID directory:
//!   <https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shqueryrecyclebinw>
//!   and the libyal Windows Recycle.Bin file format specification.
//! - `$I` v1/v2 fields:
//!   <https://github.com/libyal/dtformats/blob/main/documentation/Windows%20Recycle.Bin%20file%20formats.asciidoc>
//! - extended path limit (32,767 UTF-16 units):
//!   <https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation>

use super::{hex_encode, TrashBin, TrashItem, TrashReason};
use crate::browser::paths::is_link_metadata;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Fixed header: version (8), original size (8), deletion FILETIME (8).
const HEADER_LEN: usize = 24;
/// Version 1 has a fixed 260 UTF-16 unit (520 byte) path field.
const V1_PATH_UNITS: usize = 260;
/// Extended-length Windows paths are at most 32,767 characters plus a
/// terminating NUL, as documented by Microsoft.
const MAX_PATH_UNITS: usize = 32_768;
/// Header, version 2 length field, and the longest possible path.
const MAX_I_BYTES: usize = HEADER_LEN + 4 + MAX_PATH_UNITS * 2;

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedI {
    pub original_path: String,
    pub size: u64,
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn decode_utf16_until_nul(bytes: &[u8]) -> (String, bool) {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut had_nul = false;
    for pair in bytes.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            had_nul = true;
            break;
        }
        units.push(unit);
    }
    (String::from_utf16_lossy(&units), had_nul)
}

/// Parse the bounded bytes of a `$I` record. Untrusted input never panics;
/// any truncated, unknown or overlong record returns `None`.
pub(super) fn parse_i_file(data: &[u8]) -> Option<ParsedI> {
    if data.len() < HEADER_LEN {
        return None;
    }
    let version = read_u64(data, 0)?;
    let size = read_u64(data, 8)?;
    let _deleted_at = read_u64(data, 16)?;

    let original_path = match version {
        1 => {
            let end = (HEADER_LEN + V1_PATH_UNITS * 2).min(data.len());
            let field = data.get(HEADER_LEN..end)?;
            let (path, had_nul) = decode_utf16_until_nul(field);
            if !had_nul || path.is_empty() {
                return None;
            }
            path
        }
        2 => {
            let chars = read_u32(data, HEADER_LEN)? as usize;
            if chars == 0 || chars > MAX_PATH_UNITS {
                return None;
            }
            let start = HEADER_LEN + 4;
            let bytes = chars.checked_mul(2)?;
            let end = start.checked_add(bytes)?;
            if end > MAX_I_BYTES {
                return None;
            }
            let field = data.get(start..end)?;
            let (path, _) = decode_utf16_until_nul(field);
            if path.is_empty() {
                return None;
            }
            path
        }
        _ => return None,
    };
    Some(ParsedI {
        original_path,
        size,
    })
}

fn map_io_error(error: &io::Error) -> TrashReason {
    if error.kind() == io::ErrorKind::PermissionDenied {
        TrashReason::PermissionDenied
    } else {
        TrashReason::Io
    }
}

fn check_directory(path: &Path) -> Result<bool, TrashReason> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(map_io_error(&error)),
        Ok(metadata) if is_link_metadata(&metadata) => Err(TrashReason::Link),
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(TrashReason::NotADirectory),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Info,
    Content,
}

#[cfg(unix)]
fn classify_entry_name(name: &OsStr) -> Option<(EntryKind, Vec<u8>)> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = name.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'$' {
        return None;
    }
    let kind = match bytes[1] {
        b'i' | b'I' => EntryKind::Info,
        b'r' | b'R' => EntryKind::Content,
        _ => return None,
    };
    let key = bytes[2..]
        .iter()
        .map(|byte| byte.to_ascii_lowercase())
        .collect();
    Some((kind, key))
}

#[cfg(windows)]
fn classify_entry_name(name: &OsStr) -> Option<(EntryKind, Vec<u8>)> {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = name.encode_wide().collect();
    if units.len() < 2 || units[0] != u16::from(b'$') {
        return None;
    }
    let kind = match units[1] {
        0x49 | 0x69 => EntryKind::Info,
        0x52 | 0x72 => EntryKind::Content,
        _ => return None,
    };
    let mut key = Vec::with_capacity((units.len() - 2) * 2);
    for &unit in &units[2..] {
        let lower = if (0x41..=0x5a).contains(&unit) {
            unit + 0x20
        } else {
            unit
        };
        key.extend_from_slice(&lower.to_le_bytes());
    }
    Some((kind, key))
}

fn desktop_ini(name: &OsStr) -> bool {
    name.to_string_lossy().eq_ignore_ascii_case("desktop.ini")
}

fn read_i_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file: File = options.open(path)?;
    let metadata = file.metadata()?;
    if is_link_metadata(&metadata) || !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular $I file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_I_BYTES as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

struct Candidate {
    path: PathBuf,
    key: Vec<u8>,
    is_regular: bool,
    is_dir: bool,
    is_link: bool,
    len: u64,
}

fn size_no_follow(path: &Path, is_dir: bool, is_link: bool, len: u64) -> u64 {
    if is_link || !is_dir {
        return len;
    }
    let mut total = 0_u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&child) else {
                continue;
            };
            if is_link_metadata(&metadata) {
                total = total.saturating_add(metadata.len());
            } else if metadata.is_dir() {
                stack.push(child);
            } else {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn scan_entries(bin: &Path, bin_id: &str) -> Result<Vec<TrashItem>, TrashReason> {
    let mut candidates = Vec::new();
    let entries = std::fs::read_dir(bin).map_err(|error| map_io_error(&error))?;
    for entry in entries {
        let entry = entry.map_err(|error| map_io_error(&error))?;
        let name = entry.file_name();
        if desktop_ini(&name) {
            continue;
        }
        let Some((kind, key)) = classify_entry_name(&name) else {
            continue;
        };
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(map_io_error(&error)),
        };
        let is_link = is_link_metadata(&metadata);
        candidates.push((
            kind,
            Candidate {
                path,
                key,
                is_regular: metadata.file_type().is_file() && !is_link,
                is_dir: metadata.is_dir() && !is_link,
                is_link,
                len: metadata.len(),
            },
        ));
    }
    candidates.sort_by(|(_, left), (_, right)| {
        left.key
            .cmp(&right.key)
            .then_with(|| left.path.cmp(&right.path))
    });

    let mut info_entries = BTreeMap::new();
    let mut content_entries = BTreeMap::new();
    for (kind, candidate) in candidates {
        match kind {
            EntryKind::Info => {
                info_entries
                    .entry(candidate.key.clone())
                    .or_insert(candidate);
            }
            EntryKind::Content => {
                content_entries
                    .entry(candidate.key.clone())
                    .or_insert(candidate);
            }
        }
    }

    let mut items = Vec::new();
    for (key, content) in content_entries {
        let info = info_entries.get(&key);
        let info_path = info.and_then(|entry| {
            entry
                .is_regular
                .then(|| entry.path.to_string_lossy().into_owned())
        });
        let parsed = match info {
            Some(entry) if entry.is_regular => read_i_file(&entry.path)
                .ok()
                .and_then(|bytes| parse_i_file(&bytes)),
            _ => None,
        };
        let (original_path, size) = match parsed {
            Some(parsed) => (
                (!parsed.original_path.is_empty()).then_some(parsed.original_path),
                parsed.size,
            ),
            None => (
                None,
                size_no_follow(&content.path, content.is_dir, content.is_link, content.len),
            ),
        };
        items.push(TrashItem {
            id: format!("{bin_id}:{}", hex_encode(&key)),
            content_path: content.path.to_string_lossy().into_owned(),
            info_path,
            original_path,
            size,
        });
    }
    Ok(items)
}

pub(super) fn scan_recycle_bin_root(root: &Path, sid: &str, bin_id: &str, drive: &str) -> TrashBin {
    let recycle = root.join("$Recycle.Bin");
    let bin = recycle.join(sid);
    let location = bin.to_string_lossy().into_owned();
    match check_directory(&recycle) {
        Ok(false) => {
            return TrashBin::readable(bin_id.to_string(), drive.to_string(), location, Vec::new())
        }
        Err(reason) => {
            return TrashBin::unreadable(bin_id.to_string(), drive.to_string(), location, reason)
        }
        Ok(true) => {}
    }
    match check_directory(&bin) {
        Ok(false) => {
            return TrashBin::readable(bin_id.to_string(), drive.to_string(), location, Vec::new())
        }
        Err(reason) => {
            return TrashBin::unreadable(bin_id.to_string(), drive.to_string(), location, reason)
        }
        Ok(true) => {}
    }
    match scan_entries(&bin, bin_id) {
        Ok(items) => TrashBin::readable(bin_id.to_string(), drive.to_string(), location, items),
        Err(reason) => {
            TrashBin::unreadable(bin_id.to_string(), drive.to_string(), location, reason)
        }
    }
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
            let bin_id = format!("windows:{drive}");
            bins.push(scan_recycle_bin_root(
                Path::new(&root_text),
                &sid,
                &bin_id,
                &drive,
            ));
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
    use crate::trash::{build_report, TrashBinState};
    use std::fs;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory")
    }

    fn utf16_bytes(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect()
    }

    fn i_v1(size: u64, path: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1_u64.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        let mut field = utf16_bytes(path);
        field.extend_from_slice(&0_u16.to_le_bytes());
        field.resize(260 * 2, 0);
        bytes.extend_from_slice(&field);
        bytes
    }

    fn i_v2(size: u64, path: &str, include_nul: bool) -> Vec<u8> {
        let mut units: Vec<u16> = path.encode_utf16().collect();
        if include_nul {
            units.push(0);
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2_u64.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    fn make_bin(root: &Path, sid: &str) -> PathBuf {
        let bin = root.join("$Recycle.Bin").join(sid);
        fs::create_dir_all(&bin).unwrap();
        bin
    }

    fn scan(root: &Path, sid: &str) -> TrashBin {
        scan_recycle_bin_root(root, sid, "windows:C:", "C:")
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
    fn parses_v1_and_v2_i_files() {
        let v1 = parse_i_file(&i_v1(1234, "C:\\Users\\u\\old.txt")).unwrap();
        assert_eq!(v1.size, 1234);
        assert_eq!(v1.original_path, "C:\\Users\\u\\old.txt");

        let v2 = parse_i_file(&i_v2(99, "C:\\Users\\u\\new.txt", true)).unwrap();
        assert_eq!(v2.size, 99);
        assert_eq!(v2.original_path, "C:\\Users\\u\\new.txt");

        let without_nul = parse_i_file(&i_v2(7, "C:\\no-nul", false)).unwrap();
        assert_eq!(without_nul.original_path, "C:\\no-nul");

        let unicode = parse_i_file(&i_v2(5, "C:\\caf\u{e9}\\😀.txt", true)).unwrap();
        assert_eq!(unicode.original_path, "C:\\caf\u{e9}\\😀.txt");
    }

    #[test]
    fn rejects_broken_i_files_without_panicking() {
        assert!(parse_i_file(&[]).is_none());
        assert!(parse_i_file(&[0_u8; 23]).is_none());

        let mut wrong_version = i_v1(1, "C:\\a");
        wrong_version[..8].copy_from_slice(&3_u64.to_le_bytes());
        assert!(parse_i_file(&wrong_version).is_none());

        let mut truncated_v1 = i_v1(1, "C:\\a");
        truncated_v1.truncate(30);
        assert!(parse_i_file(&truncated_v1).is_none());

        let mut v2 = i_v2(1, "C:\\a", true);
        v2[HEADER_LEN..HEADER_LEN + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_i_file(&v2).is_none());

        let mut short_v2 = i_v2(1, "C:\\a", true);
        short_v2[HEADER_LEN..HEADER_LEN + 4].copy_from_slice(&100_u32.to_le_bytes());
        assert!(parse_i_file(&short_v2).is_none());

        let mut empty_v1 = i_v1(1, "C:\\a");
        empty_v1[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&0_u16.to_le_bytes());
        assert!(parse_i_file(&empty_v1).is_none());
    }

    #[test]
    fn parses_a_very_long_v2_path_and_bounds_the_record() {
        let long_path = format!("C:\\{}", "a".repeat(1000));
        let parsed = parse_i_file(&i_v2(42, &long_path, true)).unwrap();
        assert_eq!(parsed.original_path, long_path);
        assert_eq!(parsed.size, 42);

        let max_path = format!("C:\\{}", "b".repeat(MAX_PATH_UNITS - 4));
        let data = i_v2(1, &max_path, true);
        assert_eq!(data.len(), MAX_I_BYTES);
        assert_eq!(parse_i_file(&data).unwrap().original_path, max_path);
    }

    #[test]
    fn lists_pairs_and_ignores_desktop_ini_and_other_users() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        fs::write(bin.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        fs::write(bin.join("$IABC.txt"), i_v1(5, "C:\\Users\\u\\a.txt")).unwrap();
        fs::write(bin.join("$RABC.txt"), b"hello").unwrap();
        fs::write(bin.join("$RNOINFO.bin"), b"abc").unwrap();
        fs::write(bin.join("$IBROKEN.txt"), b"garbage").unwrap();
        fs::write(bin.join("$RBROKEN.txt"), b"1234").unwrap();
        fs::write(bin.join("$IORPHAN.txt"), i_v1(1, "C:\\orphan")).unwrap();

        let other = make_bin(root, "S-1-5-21-other");
        fs::write(other.join("$IOTHER.txt"), i_v1(9, "C:\\other.txt")).unwrap();
        fs::write(other.join("$ROTHER.txt"), b"other user").unwrap();

        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert_eq!(result.id, "windows:C:");
        assert_eq!(result.drive, "C:");
        assert_eq!(result.items.len(), 3);
        assert_eq!(result.bytes, 5 + 3 + 4);
        assert!(result
            .items
            .iter()
            .all(|item| !item.content_path.contains("OTHER")));

        let paired = result
            .items
            .iter()
            .find(|item| item.content_path.ends_with("$RABC.txt"))
            .unwrap();
        assert_eq!(paired.original_path.as_deref(), Some("C:\\Users\\u\\a.txt"));
        assert_eq!(paired.size, 5);
        assert!(paired.info_path.as_deref().unwrap().ends_with("$IABC.txt"));

        let missing = result
            .items
            .iter()
            .find(|item| item.content_path.ends_with("$RNOINFO.bin"))
            .unwrap();
        assert_eq!(missing.original_path, None);
        assert_eq!(missing.info_path, None);
        assert_eq!(missing.size, 3);

        let broken = result
            .items
            .iter()
            .find(|item| item.content_path.ends_with("$RBROKEN.txt"))
            .unwrap();
        assert_eq!(broken.original_path, None);
        assert!(broken.info_path.is_some());
        assert_eq!(broken.size, 4);

        // Another user's bin is not consulted even when the own bin is absent.
        let empty_root = temp.path().join("empty-root");
        let other = make_bin(&empty_root, "S-1-5-21-other");
        fs::write(other.join("$ROTHER.txt"), b"secret").unwrap();
        let result = scan(&empty_root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert!(result.items.is_empty());
    }

    #[test]
    fn empty_bin_and_missing_bin_are_readable_and_empty() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        fs::write(bin.join("desktop.ini"), b"metadata").unwrap();
        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert!(result.items.is_empty());
        assert_eq!(result.bytes, 0);

        let missing = temp.path().join("no-recycle-bin");
        let result = scan(&missing, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert!(result.items.is_empty());
    }

    #[test]
    fn links_are_not_followed_as_bin_or_inside() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        let outside_bin = make_bin(&outside, "S-1-5-21-own");
        fs::write(outside_bin.join("$ISECRET.txt"), i_v1(4, "C:\\secret")).unwrap();
        fs::write(outside_bin.join("$RSECRET.txt"), b"secret").unwrap();

        let linked_root = temp.path().join("linked-root");
        fs::create_dir_all(linked_root.join("$Recycle.Bin")).unwrap();
        make_dir_link(&outside_bin, &linked_root.join("$Recycle.Bin/S-1-5-21-own"));
        let result = scan(&linked_root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Unreadable);
        assert_eq!(result.reason, Some(TrashReason::Link));
        assert!(result.items.is_empty());

        let linked_recycle_root = temp.path().join("linked-recycle");
        fs::create_dir(&linked_recycle_root).unwrap();
        make_dir_link(
            &outside.join("$Recycle.Bin"),
            &linked_recycle_root.join("$Recycle.Bin"),
        );
        let result = scan(&linked_recycle_root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Unreadable);
        assert_eq!(result.reason, Some(TrashReason::Link));

        let root = temp.path().join("root");
        let bin = make_bin(&root, "S-1-5-21-own");
        let secret = temp.path().join("secret.bin");
        fs::write(&secret, vec![9_u8; 1024 * 1024]).unwrap();
        make_file_link(&secret, &bin.join("$RLINK.bin"));
        let linked_info = temp.path().join("secret.i");
        fs::write(&linked_info, i_v1(1024 * 1024, "C:\\linked")).unwrap();
        make_file_link(&linked_info, &bin.join("$ILINK.bin"));
        let result = scan(&root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].original_path, None);
        assert_eq!(result.items[0].info_path, None);
        assert!(result.items[0].size < 1024 * 1024);
    }

    #[test]
    fn a_broken_i_file_does_not_hide_its_r_content() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("big.bin"), vec![1_u8; 1024 * 1024]).unwrap();

        let folder = bin.join("$RFOLDER");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("small.txt"), b"123").unwrap();
        make_file_link(&outside.join("big.bin"), &folder.join("link-to-big"));
        fs::write(bin.join("$IFOLDER"), b"broken").unwrap();

        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].original_path, None);
        assert!(result.items[0].size < 1024 * 1024);
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let root = temp.path();
        fs::create_dir_all(root.join("$Recycle.Bin")).unwrap();
        fs::write(root.join("$Recycle.Bin/S-1-5-21-own"), b"file").unwrap();
        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Unreadable);
        assert_eq!(result.reason, Some(TrashReason::NotADirectory));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked_root = temp.path().join("locked-root");
            let bin = make_bin(&locked_root, "S-1-5-21-own");
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o000)).unwrap();
            let result = scan(&locked_root, "S-1-5-21-own");
            let _ = fs::set_permissions(&bin, fs::Permissions::from_mode(0o755));
            assert_eq!(result.state, TrashBinState::Unreadable);
            assert_eq!(result.reason, Some(TrashReason::PermissionDenied));
            assert!(result.items.is_empty());
        }
    }

    #[test]
    fn long_names_are_listed_and_totals_are_computed() {
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        let name = format!("{}.txt", "x".repeat(200));
        let long_path = format!("C:\\Users\\u\\{name}");
        fs::write(bin.join(format!("$I{name}")), i_v1(11, &long_path)).unwrap();
        fs::write(bin.join(format!("$R{name}")), b"12345678901").unwrap();
        fs::write(bin.join("$ISHORT"), i_v2(3, "C:\\s", true)).unwrap();
        fs::write(bin.join("$RSHORT"), b"abc").unwrap();

        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert_eq!(result.items.len(), 2);
        let long = result
            .items
            .iter()
            .find(|item| item.original_path.as_deref() == Some(long_path.as_str()))
            .unwrap();
        assert_eq!(long.size, 11);
        let report = build_report(vec![result]);
        assert_eq!(report.totals.items, 2);
        assert_eq!(report.totals.bytes, 14);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_pair_without_colliding() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let temp = tempdir();
        let root = temp.path();
        let bin = make_bin(root, "S-1-5-21-own");
        for suffix in [&b"bad-\xff"[..], &b"bad-\xfe"[..]] {
            let mut info_name = b"$I".to_vec();
            info_name.extend_from_slice(suffix);
            let mut content_name = b"$R".to_vec();
            content_name.extend_from_slice(suffix);
            fs::write(bin.join(OsString::from_vec(info_name)), i_v1(1, "C:\\x")).unwrap();
            fs::write(bin.join(OsString::from_vec(content_name)), b"data").unwrap();
        }
        let result = scan(root, "S-1-5-21-own");
        assert_eq!(result.state, TrashBinState::Readable);
        assert_eq!(result.items.len(), 2);
        let ids: std::collections::HashSet<&str> =
            result.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        assert!(result
            .items
            .iter()
            .all(|item| item.original_path.as_deref() == Some("C:\\x")));
    }
}
