//! NTFS named streams of one file or folder, overwritten in place before the
//! node is deleted. Every stream is opened relative to the node's own handle,
//! so no path is resolved again.

use crate::shredder::engine::{self, OverwriteState};
use crate::shredder::errors::ShredError;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::storage::{file_expectation, OverwriteExpectation};
use crate::shredder::types::{DeletionPolicy, RecoverableReason, WriteCheckOutcome};
use std::ffi::OsString;
use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, RawHandle};
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::NtOpenFile;
use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_HANDLE_EOF, ERROR_MORE_DATA, HANDLE, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileStreamInfo, GetFileInformationByHandleEx, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::{IO_STATUS_BLOCK, IO_STATUS_BLOCK_0};

const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Overwrite every named stream of `node` (a file or a folder) with `policy`.
///
/// Returns how many there were and whether all of them were overwritten in
/// place: `InPlace`, or the first reason against it. A stream that cannot be
/// overwritten or fails its write check is an error; the other streams are
/// still overwritten first. The main stream is not touched.
pub fn overwrite_named_streams(
    node: BorrowedHandle,
    policy: DeletionPolicy,
) -> Result<(u64, OverwriteExpectation), ShredError> {
    let names = named_streams(node)?;
    let mut expectation = OverwriteExpectation::InPlace;
    let mut failure = None;
    for name in &names {
        match overwrite_stream(node, name, policy) {
            Ok(found) => {
                if expectation == OverwriteExpectation::InPlace {
                    expectation = found;
                }
            }
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok((names.len() as u64, expectation)),
    }
}

fn overwrite_stream(
    node: BorrowedHandle,
    name: &[u16],
    policy: DeletionPolicy,
) -> Result<OverwriteExpectation, ShredError> {
    // Only for error messages; nothing is opened by this.
    let label = PathBuf::from(OsString::from_wide(name));
    let io_error = |error| ShredError::from_io_error(label.clone(), error);
    let mut stream = open_stream(node, name).map_err(io_error)?;
    let expectation = file_expectation(&stream);
    let size = stream.metadata().map_err(io_error)?.len();
    let mut outcome =
        engine::overwrite_file(&mut stream, size, policy, &NoopProgressReporter, &label)?;
    if outcome.state != OverwriteState::Completed
        || outcome.write_check == WriteCheckOutcome::Failed
    {
        return Err(outcome
            .issues
            .pop()
            .unwrap_or(ShredError::WriteCheckFailed { path: label }));
    }
    if stream.metadata().map_err(io_error)?.len() != size {
        return Ok(OverwriteExpectation::NotInPlace(
            RecoverableReason::OverwriteIncomplete,
        ));
    }
    Ok(expectation)
}

/// Full names (`:name:$DATA`) of the streams other than the main one.
fn named_streams(node: BorrowedHandle) -> Result<Vec<Vec<u16>>, ShredError> {
    let listing_error = |error| ShredError::from_io_error(PathBuf::from("<named streams>"), error);
    // u64 for the structure's alignment; the buffer grows until the list fits.
    let mut buffer = vec![0u64; 1024];
    loop {
        let bytes = std::mem::size_of_val(buffer.as_slice());
        // SAFETY: `buffer` is writable for `bytes` bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                node.as_raw_handle() as HANDLE,
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
            )
        };
        if ok != 0 {
            break;
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            // A folder without any stream.
            Some(ERROR_HANDLE_EOF) => return Ok(Vec::new()),
            Some(ERROR_MORE_DATA) => buffer.resize(buffer.len() * 2, 0),
            _ => return Err(listing_error(error)),
        }
    }
    parse_streams(&buffer)
        .ok_or_else(|| listing_error(std::io::Error::from(std::io::ErrorKind::InvalidData)))
}

/// Walk the `FILE_STREAM_INFO` chain: next-entry offset (u32), name length in
/// bytes (u32), size and allocation size (i64 each), then the name.
fn parse_streams(buffer: &[u64]) -> Option<Vec<Vec<u16>>> {
    const NAME: usize = 24;
    let bytes: Vec<u8> = buffer.iter().flat_map(|word| word.to_le_bytes()).collect();
    let field = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let main: Vec<u16> = "::$DATA".encode_utf16().collect();
    let mut names = Vec::new();
    let mut entry = 0usize;
    loop {
        let next = field(entry)? as usize;
        let length = field(entry + 4)? as usize;
        let name: Vec<u16> = bytes
            .get(entry + NAME..(entry + NAME).checked_add(length)?)?
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect();
        if name != main {
            names.push(name);
        }
        if next == 0 {
            return Some(names);
        }
        entry = entry.checked_add(next)?;
    }
}

fn open_stream(node: BorrowedHandle, name: &[u16]) -> std::io::Result<File> {
    let length = u16::try_from(name.len() * 2)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_ptr() as *mut u16,
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: node.as_raw_handle() as HANDLE,
        ObjectName: &unicode,
        Attributes: 0,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut handle: HANDLE = null_mut();
    let mut io_status = IO_STATUS_BLOCK {
        Anonymous: IO_STATUS_BLOCK_0 { Status: 0 },
        Information: 0,
    };
    // SAFETY: every pointer refers to a live local or to `name`, and the call
    // is synchronous. A name starting with `:` addresses a stream of the
    // RootDirectory object itself.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut io_status,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
        )
    };
    if status < 0 {
        // SAFETY: a pure status-code conversion.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(std::io::Error::from_raw_os_error(code as i32));
    }
    // SAFETY: NtOpenFile returned an owned handle that moves into the File
    // exactly once.
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `FILE_STREAM_INFO` chain as the kernel lays it out.
    fn listing(names: &[&str]) -> Vec<u64> {
        let mut buffer = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let units: Vec<u16> = name.encode_utf16().collect();
            let words = (24 + units.len() * 2).div_ceil(8);
            let next = if index + 1 == names.len() {
                0
            } else {
                words * 8
            };
            let mut entry = vec![0u8; words * 8];
            entry[0..4].copy_from_slice(&(next as u32).to_le_bytes());
            entry[4..8].copy_from_slice(&(units.len() as u32 * 2).to_le_bytes());
            for (i, unit) in units.iter().enumerate() {
                entry[24 + i * 2..26 + i * 2].copy_from_slice(&unit.to_le_bytes());
            }
            buffer.extend(
                entry
                    .chunks_exact(8)
                    .map(|word| u64::from_le_bytes(word.try_into().unwrap())),
            );
        }
        buffer
    }

    #[test]
    fn lists_every_stream_but_the_main_one() {
        let parsed = parse_streams(&listing(&["::$DATA", ":a:$DATA", ":second name:$DATA"]))
            .expect("well-formed listing");
        let parsed: Vec<String> = parsed
            .iter()
            .map(|name| String::from_utf16(name).unwrap())
            .collect();
        assert_eq!(parsed, [":a:$DATA", ":second name:$DATA"]);
    }

    #[test]
    fn a_listing_that_points_outside_the_buffer_is_refused() {
        let mut buffer = listing(&[":a:$DATA"]);
        buffer[0] |= 4096 << 32; // name length
        assert_eq!(parse_streams(&buffer), None);
    }
}

/// Real NTFS streams in a temporary directory on the disposable machine.
#[cfg(all(test, feature = "disposable-tests"))]
mod real_disk_tests {
    use super::*;
    use crate::shredder::types::{DeletionMethod, WriteCheck};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsHandle;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    const POLICY: DeletionPolicy = DeletionPolicy {
        method: DeletionMethod::Automatic,
        write_check: WriteCheck::Full,
    };
    const LARGE: usize = 1024 * 1024 + 1;

    fn stream(path: &Path, name: &str) -> PathBuf {
        let mut full = path.as_os_str().to_owned();
        full.push(format!(":{name}"));
        full.into()
    }

    /// Opens a file or a folder the way the engine holds a node.
    fn node(path: &Path) -> File {
        File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    }

    fn assert_overwritten(path: &Path, original: &[u8]) {
        let now = std::fs::read(path).unwrap();
        assert_eq!(now.len(), original.len(), "{}", path.display());
        assert!(now != original, "{}", path.display());
    }

    #[test]
    fn overwrites_the_named_streams_of_a_file_and_of_a_folder() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        let folder = dir.path().join("folder");
        std::fs::write(&file, b"main content").unwrap();
        std::fs::create_dir(&folder).unwrap();
        let large = vec![0x5A; LARGE];
        for path in [&file, &folder] {
            std::fs::write(stream(path, "large"), &large).unwrap();
            std::fs::write(stream(path, "second name"), &large).unwrap();
        }

        for path in [&file, &folder] {
            let outcome = overwrite_named_streams(node(path).as_handle(), POLICY).unwrap();
            assert_eq!(outcome, (2, OverwriteExpectation::InPlace));
            assert_overwritten(&stream(path, "large"), &large);
            assert_overwritten(&stream(path, "second name"), &large);
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"main content");
    }

    #[test]
    fn nodes_without_named_streams_report_none() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"main content").unwrap();

        for path in [file.as_path(), dir.path()] {
            assert_eq!(
                overwrite_named_streams(node(path).as_handle(), POLICY).unwrap(),
                (0, OverwriteExpectation::InPlace)
            );
        }
    }

    #[test]
    fn a_stream_small_enough_for_the_mft_is_not_in_place() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"main content").unwrap();
        std::fs::write(stream(&file, "small"), b"secret").unwrap();

        assert_eq!(
            overwrite_named_streams(node(&file).as_handle(), POLICY).unwrap(),
            (
                1,
                OverwriteExpectation::NotInPlace(RecoverableReason::StoredInMetadata)
            )
        );
        assert_overwritten(&stream(&file, "small"), b"secret");
    }

    #[test]
    fn a_locked_stream_is_an_error_and_the_others_are_still_overwritten() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"main content").unwrap();
        let large = vec![0x5A; LARGE];
        std::fs::write(stream(&file, "a-locked"), &large).unwrap();
        std::fs::write(stream(&file, "b-free"), &large).unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(stream(&file, "a-locked"))
            .unwrap();

        overwrite_named_streams(node(&file).as_handle(), POLICY)
            .expect_err("the locked stream cannot be overwritten");

        drop(lock);
        assert_eq!(std::fs::read(stream(&file, "a-locked")).unwrap(), large);
        assert_overwritten(&stream(&file, "b-free"), &large);
    }
}
