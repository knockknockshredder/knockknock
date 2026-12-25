//! Removing and replacing the application's own small state files without
//! leaving their previous content in free space.
//!
//! Best effort: a copy-on-write filesystem, an SSD or a snapshot can keep old
//! blocks, so nothing here says the content is gone.
//!
//! For a file `state.json`, temporary copies are named `.state.json.*.tmp`.
//! A file that is being erased is first renamed to
//! `.state.json.erase-*.tmp`, so an interrupted erase never leaves a damaged
//! file at the real name.

use crate::shredder::engine::{overwrite_file, OverwriteState};
use crate::shredder::errors::ShredError;
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::{DeletionMethod, DeletionPolicy, WriteCheck};
use crate::shredder::ShredResult;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The filesystem operations, replaceable so tests can stop at any of them.
pub trait EraseSteps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    /// Make a finished rename durable. Nothing may be overwritten before this
    /// succeeds: after a power loss the old name could still lead to the
    /// overwritten content.
    fn sync_rename(&self, renamed: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            match renamed.parent() {
                Some(parent) => File::open(parent)?.sync_all(),
                None => Ok(()),
            }
        }
        // A folder cannot be synced like this on Windows. Flushing the renamed
        // file makes NTFS write its log, which holds the rename.
        #[cfg(not(unix))]
        {
            OpenOptions::new().write(true).open(renamed)?.sync_all()
        }
    }

    /// One pass of the deletion engine's overwrite over the open file, synced.
    fn overwrite(&self, file: &mut File, path: &Path) -> io::Result<()> {
        let length = file.metadata()?.len();
        let policy = DeletionPolicy {
            method: DeletionMethod::Automatic,
            write_check: WriteCheck::Off,
        };
        let outcome = overwrite_file(file, length, policy, &Silent, path)
            .map_err(|error| io::Error::other(error.to_string()))?;
        match outcome.issues.first() {
            None if outcome.state == OverwriteState::Completed => Ok(()),
            issue => Err(io::Error::other(
                issue.map_or_else(|| "overwrite incomplete".into(), ToString::to_string),
            )),
        }
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

pub struct FsSteps;

impl EraseSteps for FsSteps {}

#[derive(Debug)]
pub enum EraseError {
    /// The file is still at its name, unchanged.
    Kept(io::Error),
    /// The name is gone, but the content was not overwritten and removed.
    NotErased(io::Error),
}

/// Remove `path` and erase its content. A missing file is a success.
pub fn erase_file(path: &Path, steps: &(impl EraseSteps + ?Sized)) -> Result<(), EraseError> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(EraseError::Kept(error)),
    }
    let target = erase_name(path);
    steps.rename(path, &target).map_err(EraseError::Kept)?;
    steps.sync_rename(&target).map_err(EraseError::NotErased)?;
    erase_leftover(&target, steps).map_err(EraseError::NotErased)
}

/// Overwrite and remove a file that already has a temporary or erase name.
///
/// A link is removed without being written through, and reported.
pub fn erase_leftover(path: &Path, steps: &(impl EraseSteps + ?Sized)) -> io::Result<()> {
    let mut file = match open_in_place(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            if fs::symlink_metadata(path).is_ok_and(|entry| entry.is_symlink()) {
                steps.remove(path)?;
            }
            return Err(error);
        }
    };
    steps.overwrite(&mut file, path)?;
    drop(file);
    steps.remove(path)
}

#[derive(Debug)]
pub enum ReplaceError<E> {
    /// The replacement itself failed; nothing was overwritten.
    Replace(E),
    /// The new content is in place but may not survive a power loss, so the
    /// old content was not overwritten.
    NotDurable(io::Error),
}

/// Run `replace`, which must atomically move new content over `destination`,
/// then overwrite the old content through a handle opened beforehand.
///
/// `Ok(false)` means the new content is in place and the old content could not
/// be overwritten. An interruption between the replacement and the overwrite
/// leaves the old content in free space; no later run can reach it.
pub fn replace_file<E>(
    destination: &Path,
    steps: &(impl EraseSteps + ?Sized),
    replace: impl FnOnce() -> Result<(), E>,
) -> Result<bool, ReplaceError<E>> {
    let old = open_in_place(destination);
    replace().map_err(ReplaceError::Replace)?;
    steps
        .sync_rename(destination)
        .map_err(ReplaceError::NotDurable)?;
    Ok(match old {
        Ok(mut file) => steps.overwrite(&mut file, destination).is_ok(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    })
}

/// The temporary and erase files left for `path`.
pub fn leftovers(path: &Path) -> io::Result<Vec<PathBuf>> {
    let prefix = format!(".{}.", file_name(path));
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".tmp") {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Give every leftover for `path` an erase name, so that none can be restored,
/// make that durable and return them. `path` must not be removed if this
/// fails.
pub fn retire_leftovers(
    path: &Path,
    steps: &(impl EraseSteps + ?Sized),
) -> io::Result<Vec<PathBuf>> {
    let mut found = leftovers(path)?;
    for leftover in &mut found {
        if !is_erase_name(leftover, path) {
            let target = erase_name(path);
            steps.rename(leftover, &target)?;
            *leftover = target;
        }
    }
    if let Some(last) = found.last() {
        // One sync covers the renames. It goes through `path` where it exists,
        // because a leftover may be one that cannot be opened.
        steps.sync_rename(if path.exists() { path } else { last })?;
    }
    Ok(found)
}

/// Whether `leftover` holds content that was being removed, which must never
/// be restored.
pub fn is_erase_name(leftover: &Path, path: &Path) -> bool {
    file_name(leftover).starts_with(&format!(".{}.erase-", file_name(path)))
}

fn erase_name(path: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    // A rename replaces an existing file, and two names can be asked for within
    // one tick of the clock.
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    path.with_file_name(format!(
        ".{}.erase-{}-{nanos}-{}.tmp",
        file_name(path),
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Open a regular file for overwriting, never through a link.
fn open_in_place(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// Erasing the app's own files is not part of a run, so it reports no
/// progress.
struct Silent;

impl ProgressReporter for Silent {
    fn on_file_start(&self, _path: &Path, _file_size: u64) {}
    fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
    fn on_progress(&self, _bytes_written: u64, _total: u64) {}
    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}
    fn on_error(&self, _path: &Path, _error: &ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}
