//! NTFS named streams of one file or folder, overwritten in place before the
//! node is deleted. Every stream is opened relative to the node's own handle,
//! so no path is resolved again.

use crate::shredder::engine::{self, OverwriteOutcome, OverwriteState};
use crate::shredder::errors::ShredError;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::storage::{
    lacks_named_streams, record_before_write, Backing, OverwriteExpectation,
};
use crate::shredder::traits::{FileStep, ProgressReporter};
use crate::shredder::types::{DeletionPolicy, RecoverableReason, ShredResult, WriteCheckOutcome};
use std::ffi::OsString;
use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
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

/// A named stream's full name (`:name:$DATA`) and size.
type Listed = (Vec<u16>, u64);

/// The named streams of one node, after they were overwritten. The answer for
/// them is only available from [`Self::confirm`].
#[derive(Debug)]
#[must_use]
pub struct OverwrittenStreams {
    listed: Vec<Listed>,
    expectation: OverwriteExpectation,
    bytes: u64,
    write_check: WriteCheckOutcome,
}

/// Not every named stream could be overwritten.
#[derive(Debug)]
pub struct StreamFailure {
    pub error: ShredError,
    /// What was written all the same, into any stream of the node.
    pub bytes: u64,
    /// The worst write check of all streams; `Failed` only if one really failed.
    pub write_check: WriteCheckOutcome,
}

impl StreamFailure {
    /// A failure before anything was written or checked.
    fn unwritten(error: ShredError) -> Self {
        Self {
            error,
            bytes: 0,
            write_check: WriteCheckOutcome::NotRun,
        }
    }
}

/// One overwritten stream, or the sum of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Written {
    bytes: u64,
    write_check: WriteCheckOutcome,
}

impl OverwrittenStreams {
    /// How many there were.
    pub fn count(&self) -> u64 {
        self.listed.len() as u64
    }

    /// How many bytes the passes wrote into them.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The worst of the write checks of all streams.
    pub fn write_check(&self) -> WriteCheckOutcome {
        self.write_check
    }

    /// The answer for the node and its streams. Call it just before the node is
    /// removed. `main` is the answer for the main content, or the volume's
    /// answer for a folder; any answer but `InPlace` comes back unchanged.
    ///
    /// A stream that was added, removed, renamed or resized since the overwrite
    /// is [`RecoverableReason::OverwriteIncomplete`].
    pub fn confirm(self, node: BorrowedHandle, main: OverwriteExpectation) -> OverwriteExpectation {
        use OverwriteExpectation::{InPlace, NotInPlace};
        if main != InPlace {
            return main;
        }
        match list_streams(node) {
            Ok(now) if now == self.listed => self.expectation,
            Ok(_) => NotInPlace(RecoverableReason::OverwriteIncomplete),
            Err(_) => NotInPlace(RecoverableReason::AllocationUnknown),
        }
    }
}

/// Overwrite every named stream of `node` (a file or a folder) with `policy`.
///
/// A stream that cannot be overwritten or fails its write check is a failure;
/// the other streams are still overwritten first. The main stream is not
/// touched.
///
/// The caller refuses network targets, and inspects the main file through
/// `storage::open_for_overwrite` before this: opening the file or a stream
/// for writing may change how the file is stored.
pub fn overwrite_named_streams(
    node: BorrowedHandle,
    policy: DeletionPolicy,
) -> Result<OverwrittenStreams, StreamFailure> {
    overwrite_named_streams_reporting(node, policy, &NoopProgressReporter, Path::new(""))
}

/// [`overwrite_named_streams`], reporting the steps of every stream as steps of
/// the file at `path`.
pub(crate) fn overwrite_named_streams_reporting(
    node: BorrowedHandle,
    policy: DeletionPolicy,
    progress: &dyn ProgressReporter,
    path: &Path,
) -> Result<OverwrittenStreams, StreamFailure> {
    let progress = StepsOf { progress, path };
    let listed = list_streams(node).map_err(StreamFailure::unwritten)?;
    let mut found = Vec::new();
    let all = total(listed.iter().map(|(name, _)| {
        overwrite_stream(node, name, policy, &progress).map(|(expectation, written)| {
            found.push((name.as_slice(), expectation));
            written
        })
    }))?;
    let expectation = combine(&found);
    Ok(OverwrittenStreams {
        listed,
        expectation,
        bytes: all.bytes,
        write_check: all.write_check,
    })
}

/// Passes on the steps only, under the path of the node that has the stream.
/// Its passes and byte counts would read as those of the main content.
struct StepsOf<'a> {
    progress: &'a dyn ProgressReporter,
    path: &'a Path,
}

impl ProgressReporter for StepsOf<'_> {
    fn on_step(&self, _stream: &Path, step: FileStep<'_>) {
        self.progress.on_step(self.path, step);
    }
    fn on_file_start(&self, _path: &Path, _file_size: u64) {}
    fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
    fn on_progress(&self, _bytes_written: u64, _total: u64) {}
    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}
    fn on_error(&self, _path: &Path, _error: &ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}

/// Add up the streams. Every one is tried; the first failure is returned, with
/// the bytes and the worst write check of all of them.
fn total(
    streams: impl Iterator<Item = Result<Written, StreamFailure>>,
) -> Result<Written, StreamFailure> {
    let mut all = Written {
        bytes: 0,
        write_check: WriteCheckOutcome::NotRun,
    };
    let mut failure = None;
    for stream in streams {
        match stream {
            Ok(written) => {
                all.bytes += written.bytes;
                all.write_check = all.write_check.max(written.write_check);
            }
            Err(StreamFailure {
                error,
                bytes,
                write_check,
            }) => {
                all.bytes += bytes;
                all.write_check = all.write_check.max(write_check);
                failure = failure.or(Some(error));
            }
        }
    }
    match failure {
        Some(error) => Err(StreamFailure {
            error,
            bytes: all.bytes,
            write_check: all.write_check,
        }),
        None => Ok(all),
    }
}

/// One answer for all streams: `InPlace`, or the first reason against it. The
/// "downloaded from" note that browsers attach is small enough to live in the
/// MFT record; it gets its own reason, which any other reason outranks.
fn combine(found: &[(&[u16], OverwriteExpectation)]) -> OverwriteExpectation {
    use OverwriteExpectation::{InPlace, NotInPlace};
    let mut answer = InPlace;
    for &(name, expectation) in found {
        match expectation {
            InPlace => {}
            NotInPlace(RecoverableReason::StoredInMetadata)
                if String::from_utf16_lossy(name)
                    .eq_ignore_ascii_case(":Zone.Identifier:$DATA") =>
            {
                answer = NotInPlace(RecoverableReason::DownloadNoteInMetadata);
            }
            other => return other,
        }
    }
    answer
}

/// The named streams as they are now, in a fixed order.
fn list_streams(node: BorrowedHandle) -> Result<Vec<Listed>, ShredError> {
    // Such a volume (FAT, exFAT) has none and may fail the listing query.
    if lacks_named_streams(node) {
        return Ok(Vec::new());
    }
    let mut streams = named_streams(node)?;
    streams.sort();
    Ok(streams)
}

fn overwrite_stream(
    node: BorrowedHandle,
    name: &[u16],
    policy: DeletionPolicy,
    progress: &dyn ProgressReporter,
) -> Result<(OverwriteExpectation, Written), StreamFailure> {
    // Only for error messages; nothing is opened by this.
    let label = PathBuf::from(OsString::from_wide(name));
    let io_error =
        |error| StreamFailure::unwritten(ShredError::from_io_error(label.clone(), error));
    let mut stream = open_stream(node, name).map_err(io_error)?;
    let before = record_before_write(&stream, Backing::named_stream()).map_err(io_error)?;
    let outcome = engine::overwrite_file(&mut stream, before.len(), policy, progress, &label)
        .map_err(StreamFailure::unwritten)?;
    let written = judge(outcome, label)?;
    Ok((before.after_sync(&stream), written))
}

/// A stream counts as overwritten only when every pass was written and synced
/// and the write check did not fail.
fn judge(mut outcome: OverwriteOutcome, label: PathBuf) -> Result<Written, StreamFailure> {
    if outcome.state != OverwriteState::Completed
        || outcome.write_check == WriteCheckOutcome::Failed
    {
        return Err(StreamFailure {
            error: outcome
                .issues
                .pop()
                .unwrap_or(ShredError::WriteCheckFailed { path: label }),
            bytes: outcome.bytes_written,
            write_check: outcome.write_check,
        });
    }
    Ok(Written {
        bytes: outcome.bytes_written,
        write_check: outcome.write_check,
    })
}

/// The streams other than the main one.
fn named_streams(node: BorrowedHandle) -> Result<Vec<Listed>, ShredError> {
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
fn parse_streams(buffer: &[u64]) -> Option<Vec<Listed>> {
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
        let size = u64::from_le_bytes(bytes.get(entry + 8..entry + 16)?.try_into().ok()?);
        if name != main {
            names.push((name, size));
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
            entry[8..16].copy_from_slice(&(index as u64 + 10).to_le_bytes());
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
        let parsed: Vec<(String, u64)> = parsed
            .iter()
            .map(|(name, size)| (String::from_utf16(name).unwrap(), *size))
            .collect();
        assert_eq!(
            parsed,
            [
                (":a:$DATA".to_string(), 11),
                (":second name:$DATA".to_string(), 12)
            ]
        );
    }

    #[test]
    fn a_listing_that_points_outside_the_buffer_is_refused() {
        let mut buffer = listing(&[":a:$DATA"]);
        buffer[0] |= 4096 << 32; // name length
        assert_eq!(parse_streams(&buffer), None);
    }

    fn not_in_place(reason: RecoverableReason) -> OverwriteExpectation {
        OverwriteExpectation::NotInPlace(reason)
    }

    #[test]
    fn a_small_download_note_has_its_own_reason_which_others_outrank() {
        let name = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
        let note = name(":Zone.Identifier:$DATA");
        let other_case = name(":zone.identifier:$DATA");
        let secret = name(":secret:$DATA");
        let small = not_in_place(RecoverableReason::StoredInMetadata);
        let in_place = OverwriteExpectation::InPlace;
        let download_note = not_in_place(RecoverableReason::DownloadNoteInMetadata);
        let compressed = not_in_place(RecoverableReason::Compressed);
        for (found, expected) in [
            (vec![], in_place),
            (vec![(&secret, in_place)], in_place),
            (vec![(&note, small), (&secret, in_place)], download_note),
            (vec![(&other_case, small)], download_note),
            (vec![(&note, small), (&secret, small)], small),
            (vec![(&secret, compressed), (&note, small)], compressed),
            // Only a note that stayed in the record is the small one.
            (vec![(&note, compressed)], compressed),
        ] {
            let found: Vec<_> = found
                .iter()
                .map(|(name, expectation)| (name.as_slice(), *expectation))
                .collect();
            assert_eq!(combine(&found), expected, "{found:?}");
        }
    }

    fn outcome(state: OverwriteState, write_check: WriteCheckOutcome) -> OverwriteOutcome {
        OverwriteOutcome {
            state,
            bytes_written: 7,
            passes_completed: 1,
            write_check,
            issues: Vec::new(),
        }
    }

    #[test]
    fn a_stream_that_was_not_fully_written_or_checked_is_a_failure() {
        use WriteCheckOutcome::{Failed, NotRun, Passed, PassedCached};
        let judged = |state, check| judge(outcome(state, check), PathBuf::from("s"));
        for (state, check) in [
            (OverwriteState::Completed, Failed),
            (OverwriteState::Partial, NotRun),
        ] {
            let failure = judged(state, check).expect_err("not overwritten");
            assert_eq!(
                (failure.bytes, failure.write_check),
                (7, check),
                "{state:?}"
            );
        }
        for check in [NotRun, Passed, PassedCached] {
            let written = judged(OverwriteState::Completed, check).expect("overwritten");
            assert_eq!((written.bytes, written.write_check), (7, check));
        }
    }

    #[test]
    fn a_failure_keeps_the_bytes_of_every_stream() {
        let written = |bytes| {
            Ok(Written {
                bytes,
                write_check: WriteCheckOutcome::Passed,
            })
        };
        let failed = |bytes| {
            Err(StreamFailure {
                error: ShredError::WriteCheckFailed {
                    path: PathBuf::from("s"),
                },
                bytes,
                write_check: WriteCheckOutcome::NotRun,
            })
        };
        let failure =
            total([written(1), failed(2), written(4)].into_iter()).expect_err("one stream failed");
        assert_eq!(failure.bytes, 7);
    }

    #[test]
    fn one_cached_write_check_makes_all_streams_cached() {
        use WriteCheckOutcome::{Passed, PassedCached};
        let streams = [PassedCached, Passed].map(|write_check| {
            Ok(Written {
                bytes: 1,
                write_check,
            })
        });
        let all = total(streams.into_iter()).expect("no failure");
        assert_eq!(all.write_check, PassedCached);
    }

    #[test]
    fn a_failure_keeps_the_worst_write_check_of_every_stream() {
        use WriteCheckOutcome::{Failed, NotRun, PassedCached};
        let written = || {
            Ok(Written {
                bytes: 1,
                write_check: PassedCached,
            })
        };
        let failed = |write_check| {
            Err(StreamFailure {
                error: ShredError::WriteCheckFailed {
                    path: PathBuf::from("s"),
                },
                bytes: 1,
                write_check,
            })
        };
        let worst = |streams: [Result<Written, StreamFailure>; 2]| {
            total(streams.into_iter())
                .expect_err("one stream failed")
                .write_check
        };
        assert_eq!(worst([failed(NotRun), written()]), PassedCached);
        assert_eq!(worst([written(), failed(Failed)]), Failed);
        // The first failure gives the error, not the write check.
        assert_eq!(worst([failed(NotRun), failed(Failed)]), Failed);
    }

    fn open_node(path: &std::path::Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    }

    /// Nothing is overwritten here: the streams are listed, then changed.
    #[test]
    fn a_stream_set_that_changed_is_not_in_place() {
        use std::os::windows::io::AsHandle;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, b"main content").unwrap();
        let stream = |name: &str| format!("{}:{name}", path.display());
        std::fs::write(stream("first"), b"12345").unwrap();
        let node = open_node(&path);
        let overwritten = || OverwrittenStreams {
            listed: list_streams(node.as_handle()).unwrap(),
            expectation: OverwriteExpectation::InPlace,
            bytes: 0,
            write_check: WriteCheckOutcome::NotRun,
        };
        let incomplete = not_in_place(RecoverableReason::OverwriteIncomplete);
        let confirm = |streams: OverwrittenStreams| {
            streams.confirm(node.as_handle(), OverwriteExpectation::InPlace)
        };

        let before = overwritten();
        assert_eq!(before.count(), 1);
        assert_eq!(confirm(before), OverwriteExpectation::InPlace);

        // Added.
        let before = overwritten();
        std::fs::write(stream("second"), b"x").unwrap();
        assert_eq!(confirm(before), incomplete);

        // Renamed: the same number and sizes of streams.
        let before = overwritten();
        std::fs::remove_file(stream("second")).unwrap();
        std::fs::write(stream("third"), b"x").unwrap();
        assert_eq!(confirm(before), incomplete);

        // Grown.
        let before = overwritten();
        std::fs::write(stream("first"), b"123456").unwrap();
        assert_eq!(confirm(before), incomplete);

        // The main content's reason wins over anything about the streams.
        let before = overwritten();
        std::fs::write(stream("fourth"), b"x").unwrap();
        assert_eq!(
            before.confirm(
                node.as_handle(),
                not_in_place(RecoverableReason::Compressed)
            ),
            not_in_place(RecoverableReason::Compressed)
        );
    }
}

/// Real NTFS streams in a temporary directory on the disposable machine.
#[cfg(all(test, feature = "disposable-tests"))]
mod real_disk_tests {
    use super::*;
    use crate::shredder::types::{DeletionMethod, RecoverableReason, WriteCheck};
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

    /// How many streams were overwritten, and the answer when nothing changed
    /// them since.
    fn overwrite(path: &Path) -> (u64, OverwriteExpectation) {
        let node = node(path);
        let streams = overwrite_named_streams(node.as_handle(), POLICY).unwrap();
        (
            streams.count(),
            streams.confirm(node.as_handle(), OverwriteExpectation::InPlace),
        )
    }

    /// The new data is random, so one run can leave a byte equal to the old
    /// one by chance. A position that stays equal in every one of these runs
    /// was never written.
    const RUNS: usize = 5;

    /// Writes `original` to every stream, lets `overwrite` run, and requires
    /// every byte of every stream to have changed in some run.
    fn assert_no_byte_survives(streams: &[PathBuf], original: &[u8], mut overwrite: impl FnMut()) {
        let mut survived = vec![vec![true; original.len()]; streams.len()];
        for _ in 0..RUNS {
            for path in streams {
                std::fs::write(path, original).unwrap();
            }
            overwrite();
            for (path, survived) in streams.iter().zip(&mut survived) {
                let now = std::fs::read(path).unwrap();
                assert_eq!(now.len(), original.len(), "{}", path.display());
                for ((survived, new), old) in survived.iter_mut().zip(&now).zip(original) {
                    *survived &= new == old;
                }
            }
        }
        for (path, survived) in streams.iter().zip(survived) {
            let first = survived.iter().position(|&survived| survived);
            assert_eq!(first, None, "old data left in {}", path.display());
        }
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
            let streams = [stream(path, "large"), stream(path, "second name")];
            assert_no_byte_survives(&streams, &large, || {
                assert_eq!(overwrite(path), (2, OverwriteExpectation::InPlace));
            });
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
            assert_eq!(overwrite(path), (0, OverwriteExpectation::InPlace));
        }
    }

    #[test]
    fn a_stream_small_enough_for_the_mft_is_not_in_place() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"main content").unwrap();

        assert_no_byte_survives(&[stream(&file, "small")], b"secret", || {
            assert_eq!(
                overwrite(&file),
                (
                    1,
                    OverwriteExpectation::NotInPlace(RecoverableReason::StoredInMetadata)
                )
            );
        });
    }

    #[test]
    fn a_small_download_note_is_reported_as_such() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"main content").unwrap();
        std::fs::write(
            stream(&file, "Zone.Identifier"),
            b"[ZoneTransfer]\r\nZoneId=3\r\n",
        )
        .unwrap();

        assert_eq!(
            overwrite(&file),
            (
                1,
                OverwriteExpectation::NotInPlace(RecoverableReason::DownloadNoteInMetadata)
            )
        );
    }

    #[test]
    fn a_locked_stream_is_an_error_and_the_others_are_still_overwritten() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"main content").unwrap();
        let large = vec![0x5A; LARGE];
        std::fs::write(stream(&file, "a-locked"), &large).unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(stream(&file, "a-locked"))
            .unwrap();

        assert_no_byte_survives(&[stream(&file, "b-free")], &large, || {
            overwrite_named_streams(node(&file).as_handle(), POLICY)
                .expect_err("the locked stream cannot be overwritten");
        });

        drop(lock);
        assert_eq!(std::fs::read(stream(&file, "a-locked")).unwrap(), large);
    }

    /// `KNOCKKNOCK_FAT_DIRS` lists the roots of the FAT32 and exFAT volumes
    /// that CI creates on disk images.
    #[test]
    #[ignore = "needs FAT volumes on disk images"]
    fn a_volume_without_streams_has_none_to_overwrite() {
        crate::test_support::require_disposable();
        let roots = std::env::var("KNOCKKNOCK_FAT_DIRS").expect("KNOCKKNOCK_FAT_DIRS");
        for root in roots.split(';') {
            let dir = tempfile::tempdir_in(root).unwrap();
            let file = dir.path().join("file");
            std::fs::write(&file, b"main content").unwrap();

            for path in [file.as_path(), dir.path()] {
                let node = node(path);
                let listing = named_streams(node.as_handle());
                println!("{}: FileStreamInfo: {listing:?}", path.display());
                assert_eq!(overwrite(path), (0, OverwriteExpectation::InPlace));
            }
        }
    }
}
