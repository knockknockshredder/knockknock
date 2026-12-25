//! Reading a file back from the device instead of the OS cache.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// Reads of one open file that bypass the OS cache. Behaves like any
/// `Read + Seek`; the sector alignment the bypass demands stays inside.
///
/// This says nothing about the drive's own cache: no API proves that data left
/// it.
#[derive(Debug)]
pub struct DeviceReader {
    file: File,
    align: usize,
    buffer: Vec<u8>,
    /// Index of the first aligned byte of `buffer`.
    start: usize,
    position: u64,
}

/// Same size as the overwrite engine's I/O buffer.
const CHUNK: usize = 1024 * 1024;

/// A reader for `file`'s content that cannot be served from the OS cache, or
/// `None` where that cannot be had. Call after the content was synced. The
/// caller refuses network targets first.
pub fn open_for_device_read(file: &File) -> Option<DeviceReader> {
    let (uncached, align) = platform::reopen_uncached(file)?;
    let mut reader = DeviceReader::new(uncached, align);
    // Some filesystems accept the open and refuse the read.
    if reader.read(&mut [0u8]).is_err() {
        return None;
    }
    reader.rewind().ok()?;
    Some(reader)
}

impl DeviceReader {
    /// `align` is a power of two: the multiple that file offsets, lengths and
    /// the buffer address must all have.
    fn new(file: File, align: usize) -> Self {
        let buffer = vec![0u8; CHUNK.next_multiple_of(align) + align];
        let start = buffer.as_ptr().align_offset(align);
        Self {
            file,
            align,
            buffer,
            start,
            position: 0,
        }
    }
}

impl Read for DeviceReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let skip = (self.position % self.align as u64) as usize;
        let capacity = self.buffer.len() - self.align;
        let want = skip
            .saturating_add(out.len())
            .min(capacity)
            .next_multiple_of(self.align);
        self.file
            .seek(SeekFrom::Start(self.position - skip as u64))?;
        let block = &mut self.buffer[self.start..self.start + want];
        let got = self.file.read(block)?;
        let copied = got.saturating_sub(skip).min(out.len());
        if copied > 0 {
            out[..copied].copy_from_slice(&block[skip..skip + copied]);
        }
        self.position += copied as u64;
        Ok(copied)
    }
}

impl Seek for DeviceReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.file.metadata()?.len().checked_add_signed(delta),
        };
        self.position = target.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.position)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use rustix::fs::{AtFlags, StatxFlags};
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    pub(super) fn reopen_uncached(file: &File) -> Option<(File, usize)> {
        // Without STATX_DIOALIGN support (kernel 6.1+) some filesystems take
        // O_DIRECT and silently read through the cache.
        let stat = rustix::fs::statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::DIOALIGN).ok()?;
        if stat.stx_mask & StatxFlags::DIOALIGN.bits() == 0
            || stat.stx_dio_mem_align == 0
            || stat.stx_dio_offset_align == 0
        {
            return None;
        }
        let align = stat.stx_dio_mem_align.max(stat.stx_dio_offset_align) as usize;
        let uncached = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECT)
            .open(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .ok()?;
        align.is_power_of_two().then_some((uncached, align))
    }
}

#[cfg(windows)]
mod platform {
    use std::fs::File;
    use std::mem::{size_of, MaybeUninit};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FileStorageInfo, GetFileInformationByHandleEx, ReOpenFile, FILE_FLAG_NO_BUFFERING,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STORAGE_INFO,
    };

    pub(super) fn reopen_uncached(file: &File) -> Option<(File, usize)> {
        // Content in the MFT record, compressed or encrypted is served through
        // the cache even from an unbuffered handle.
        if !crate::shredder::storage::reads_reach_the_device(file) {
            return None;
        }
        let handle = file.as_raw_handle() as HANDLE;
        let mut info = MaybeUninit::<FILE_STORAGE_INFO>::zeroed();
        // SAFETY: `info` is writable storage of exactly the size passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileStorageInfo,
                info.as_mut_ptr().cast(),
                size_of::<FILE_STORAGE_INFO>() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: the query succeeded and filled the structure.
        let info = unsafe { info.assume_init() };
        let align = info
            .LogicalBytesPerSector
            .max(info.PhysicalBytesPerSectorForPerformance) as usize;
        if !align.is_power_of_two() {
            return None;
        }
        // SAFETY: the source handle is open for the duration of the call.
        let reopened = unsafe {
            ReOpenFile(
                handle,
                GENERIC_READ,
                // The caller's handle holds write and delete access.
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_NO_BUFFERING,
            )
        };
        if reopened == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: ReOpenFile returned a new handle whose ownership moves into
        // the File exactly once.
        let uncached = unsafe { File::from_raw_handle(reopened as RawHandle) };
        Some((uncached, align))
    }
}

/// `F_NOCACHE` is not documented to skip pages already in memory, so macOS has
/// no way to promise a device read.
#[cfg(target_os = "macos")]
mod platform {
    use std::fs::File;

    pub(super) fn reopen_uncached(_file: &File) -> Option<(File, usize)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn reads_any_range_through_aligned_requests() {
        let content = pattern(2 * CHUNK + 4097);
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&content).unwrap();
        let mut reader = DeviceReader::new(file, 4096);

        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert!(all == content);

        for (offset, len) in [
            (0, 1),
            (4095, 2),
            (CHUNK - 1, CHUNK + 2),
            (content.len() - 3, 3),
        ] {
            let mut out = vec![0u8; len];
            reader.seek(SeekFrom::Start(offset as u64)).unwrap();
            reader.read_exact(&mut out).unwrap();
            assert!(out == content[offset..offset + len], "{offset}+{len}");
        }

        assert_eq!(
            reader.seek(SeekFrom::End(-1)).unwrap(),
            content.len() as u64 - 1
        );
        assert_eq!(reader.read(&mut [0u8; 16]).unwrap(), 1);
        assert_eq!(reader.read(&mut [0u8; 16]).unwrap(), 0);
        assert_eq!(
            reader.seek(SeekFrom::Current(-2)).unwrap(),
            content.len() as u64 - 2
        );
        assert!(reader
            .seek(SeekFrom::End(-(content.len() as i64) - 1))
            .is_err());
    }

    #[cfg(all(feature = "disposable-tests", target_os = "linux"))]
    fn bypasses_the_cache(file: &File) -> bool {
        rustix::fs::fcntl_getfl(file)
            .unwrap()
            .contains(rustix::fs::OFlags::DIRECT)
    }

    /// The mode the I/O manager holds for the handle.
    #[cfg(all(feature = "disposable-tests", windows))]
    fn bypasses_the_cache(file: &File) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Wdk::Storage::FileSystem::{
            FileModeInformation, NtQueryInformationFile, FILE_MODE_INFORMATION,
            FILE_NO_INTERMEDIATE_BUFFERING,
        };
        let mut mode = FILE_MODE_INFORMATION { Mode: 0 };
        // SAFETY: all-zero is a valid IO_STATUS_BLOCK.
        let mut status = unsafe { std::mem::zeroed() };
        // SAFETY: the output is the structure this information class fills,
        // passed with its own size, and the handle is open.
        let result = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle() as _,
                &mut status,
                (&mut mode as *mut FILE_MODE_INFORMATION).cast(),
                std::mem::size_of::<FILE_MODE_INFORMATION>() as u32,
                FileModeInformation,
            )
        };
        assert!(result >= 0, "NTSTATUS {result:#x}");
        mode.Mode & FILE_NO_INTERMEDIATE_BUFFERING != 0
    }

    /// The test returns before asking on macOS.
    #[cfg(all(feature = "disposable-tests", target_os = "macos"))]
    fn bypasses_the_cache(_file: &File) -> bool {
        false
    }

    /// Needs a filesystem that offers the bypass, so it runs only on the
    /// disposable CI machines.
    #[cfg(feature = "disposable-tests")]
    #[test]
    fn a_corrupted_block_is_caught_through_the_device_reader() {
        crate::test_support::require_disposable();
        let content = pattern(CHUNK + 4097);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target");
        std::fs::write(&path, &content).unwrap();
        let mut file = File::options().read(true).write(true).open(&path).unwrap();
        file.sync_all().unwrap();

        let reader = open_for_device_read(&file);
        if cfg!(target_os = "macos") {
            assert!(reader.is_none(), "macOS cannot bypass the cache");
            return;
        }
        let mut reader = reader.expect("this filesystem offers uncached reads");
        let mut read_back = Vec::new();
        reader.read_to_end(&mut read_back).unwrap();
        assert!(read_back == content);

        // A cached reader would pass everything else here.
        assert!(bypasses_the_cache(&reader.file));
        assert!(!bypasses_the_cache(&file));
        for (offset, len) in [(1, 1), (4095, 2), (CHUNK - 1, 4098), (content.len() - 3, 3)] {
            let mut out = vec![0u8; len];
            reader.seek(SeekFrom::Start(offset as u64)).unwrap();
            reader.read_exact(&mut out).unwrap();
            assert!(out == content[offset..offset + len], "{offset}+{len}");
        }

        const BAD: usize = 8192;
        file.seek(SeekFrom::Start(BAD as u64)).unwrap();
        file.write_all(&[0xFF; 512]).unwrap();
        file.sync_all().unwrap();

        reader.rewind().unwrap();
        read_back.clear();
        reader.read_to_end(&mut read_back).unwrap();
        let first = read_back.iter().zip(&content).position(|(a, b)| a != b);
        // The pattern never contains 0xFF, so the first byte already differs.
        assert_eq!(first, Some(BAD));
    }
}
