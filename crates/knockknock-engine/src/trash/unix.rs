#![cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]

use super::TrashReason;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{fstat, openat, statat, AtFlags, Dir, FileType, Mode, OFlags, Stat, CWD};
use rustix::io::Errno;
use std::ffi::{CStr, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

pub(super) fn map_errno(error: Errno) -> TrashReason {
    if error == Errno::PERM || error == Errno::ACCESS {
        TrashReason::PermissionDenied
    } else if error == Errno::LOOP {
        TrashReason::Link
    } else if error == Errno::NOTDIR {
        TrashReason::NotADirectory
    } else {
        TrashReason::Io
    }
}

pub(super) fn map_io_error(error: &io::Error) -> TrashReason {
    if error.kind() == io::ErrorKind::PermissionDenied {
        TrashReason::PermissionDenied
    } else {
        TrashReason::Io
    }
}

pub(super) fn current_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// The home of this account, from the account database rather than `HOME`.
pub(super) fn account_home() -> io::Result<PathBuf> {
    // Grown until the entry fits, so the first size decides nothing.
    let mut buffer = vec![0u8; 1024];
    loop {
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        // SAFETY: the record, the buffer with its length and the result pointer
        // are all writable for the duration of the call.
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                record.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        // SAFETY: a non-null result points to the initialized record, whose
        // strings live in `buffer`.
        let home = unsafe { found.as_ref().map(|entry| CStr::from_ptr(entry.pw_dir)) };
        return match home {
            Some(home) if !home.is_empty() => Ok(PathBuf::from(OsStr::from_bytes(home.to_bytes()))),
            _ => Err(io::Error::other("the account database has no home folder")),
        };
    }
}

pub(super) fn is_directory(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::Directory
}

pub(super) fn is_symlink(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::Symlink
}

pub(super) fn is_regular_file(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
}

pub(super) fn has_sticky_bit(stat: &Stat) -> bool {
    stat.st_mode & 0o1000 != 0
}

pub(super) fn stat_size(stat: &Stat) -> u64 {
    u64::try_from(stat.st_size).unwrap_or(0)
}

pub(super) fn stat_blocks_bytes(stat: &Stat) -> u64 {
    u64::try_from(stat.st_blocks)
        .unwrap_or(0)
        .saturating_mul(512)
}

pub(super) fn name_bytes(name: &OsStr) -> Vec<u8> {
    name.as_bytes().to_vec()
}

/// Open a directory without following a link at its final component.
/// `Ok(None)` means the directory does not exist.
pub(super) fn open_dir_nofollow(path: &Path) -> Result<Option<OwnedFd>, TrashReason> {
    let stat = match statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(error) if error == Errno::NOENT => return Ok(None),
        Err(error) => return Err(map_errno(error)),
    };
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Symlink => return Err(TrashReason::Link),
        FileType::Directory => {}
        _ => return Err(TrashReason::NotADirectory),
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(error) if error == Errno::NOENT => Ok(None),
        Err(error) => Err(map_errno(error)),
    }
}

/// Open a child directory relative to an already-held directory without
/// following a link. `Ok(None)` means the child does not exist.
pub(super) fn open_dir_at(
    directory: &OwnedFd,
    name: &OsStr,
) -> Result<Option<OwnedFd>, TrashReason> {
    let stat = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(error) if error == Errno::NOENT => return Ok(None),
        Err(error) => return Err(map_errno(error)),
    };
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Symlink => return Err(TrashReason::Link),
        FileType::Directory => {}
        _ => return Err(TrashReason::NotADirectory),
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(directory, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(error) if error == Errno::NOENT => Ok(None),
        Err(error) => Err(map_errno(error)),
    }
}

pub(super) fn stat_at(directory: &OwnedFd, name: &OsStr) -> Result<Option<Stat>, TrashReason> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(error) if error == Errno::NOENT => Ok(None),
        Err(error) => Err(map_errno(error)),
    }
}

pub(super) fn read_dir_fd(directory: &OwnedFd) -> Result<Vec<OsString>, TrashReason> {
    let mut reader = Dir::read_from(directory.as_fd()).map_err(map_errno)?;
    let mut names = Vec::new();
    while let Some(entry) = reader.read() {
        let entry = entry.map_err(map_errno)?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(OsString::from_vec(bytes.to_vec()));
    }
    Ok(names)
}

/// Open a regular file relative to a held directory without following links.
/// Missing entries and non-regular entries (links, directories, devices) are
/// reported as `None`; an opened descriptor is always a regular file.
pub(super) fn open_regular_stream_at(
    directory: &OwnedFd,
    name: &OsStr,
) -> Result<Option<File>, TrashReason> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(directory, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(error) if error == Errno::NOENT => return Ok(None),
        Err(error) if error == Errno::LOOP => return Ok(None),
        Err(error) => return Err(map_errno(error)),
    };
    let stat = fstat(&fd).map_err(map_errno)?;
    if !is_regular_file(&stat) {
        return Ok(None);
    }
    Ok(Some(File::from(fd)))
}

pub(super) fn read_regular_at(
    directory: &OwnedFd,
    name: &OsStr,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, TrashReason> {
    let Some(file) = open_regular_stream_at(directory, name)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| map_io_error(&error))?;
    Ok(Some(bytes))
}
