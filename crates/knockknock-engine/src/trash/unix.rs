use super::{item_id, Listing, TrashReason};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{openat, statat, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::ffi::{CStr, OsStr, OsString};
use std::io;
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

/// Open a directory relative to `parent` without following a link at its final
/// component. `Ok(None)` means the directory does not exist.
pub(super) fn open_dir_at(
    parent: impl AsFd,
    name: impl AsRef<Path>,
) -> Result<Option<OwnedFd>, TrashReason> {
    open_dir_with(parent, name, OFlags::RDONLY)
}

/// `open_dir_at` with another access mode than reading.
pub(super) fn open_dir_with(
    parent: impl AsFd,
    name: impl AsRef<Path>,
    access: OFlags,
) -> Result<Option<OwnedFd>, TrashReason> {
    let (parent, name) = (parent.as_fd(), name.as_ref());
    let stat = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(error) if error == Errno::NOENT => return Ok(None),
        Err(error) => return Err(map_errno(error)),
    };
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Symlink => return Err(TrashReason::Link),
        FileType::Directory => {}
        _ => return Err(TrashReason::NotADirectory),
    }
    let flags = access | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(parent, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(error) if error == Errno::NOENT => Ok(None),
        Err(error) => Err(map_errno(error)),
    }
}

fn read_names(directory: &OwnedFd) -> Result<Vec<OsString>, TrashReason> {
    let mut reader = Dir::read_from(directory).map_err(map_errno)?;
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

/// The entries directly inside a trash folder, except the one named `skip`.
pub(super) fn list_entries(directory: &OwnedFd, id_prefix: &str, skip: Option<&str>) -> Listing {
    let mut entries = Vec::new();
    for name in read_names(directory)? {
        if skip.is_some_and(|skip| name == skip) {
            continue;
        }
        match statat(directory, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => entries.push((
                item_id(id_prefix, name.as_bytes()),
                logical_size(directory, &name, &stat),
            )),
            Err(error) if error == Errno::NOENT => {}
            Err(error) => return Err(map_errno(error)),
        }
    }
    Ok(entries)
}

/// Logical size of an entry. Links are never followed; a link counts as itself.
/// Holds one descriptor per level, so the descriptor limit bounds the depth.
fn logical_size(parent: &OwnedFd, name: &OsStr, stat: &Stat) -> u64 {
    if !is_directory(stat) {
        return u64::try_from(stat.st_size).unwrap_or(0);
    }
    let Ok(Some(directory)) = open_dir_at(parent, name) else {
        return 0;
    };
    let Ok(names) = read_names(&directory) else {
        return 0;
    };
    names.iter().fold(0, |total, name| {
        statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW).map_or(total, |stat| {
            total.saturating_add(logical_size(&directory, name, &stat))
        })
    })
}
