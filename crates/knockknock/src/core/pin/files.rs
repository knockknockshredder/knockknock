//! The three files of 0.7 and how they are read and written.

use std::fs;
use std::io::{self, Write as _};
use std::path::PathBuf;

use knockknock_engine::erase::{self, EraseError, EraseSteps as _, ReplaceError};

#[cfg(test)]
use crate::core::faults;
use crate::core::steps::{owner_only, prepare_dir, Steps};
use crate::core::DataDir;

/// `{"pin_hash": …}`, plus the previous hash and the list's salt while a PIN
/// change is unfinished. While turning off has not finished erasing, the record
/// of that instead.
pub const PIN: &str = "pin.json";
/// "0" is the stored choice of no PIN. A stored hash overrides the file, and "0"
/// alone never allows a saved list to be erased: it can stand beside a live PIN.
pub const SWITCH: &str = "pin_enabled";
/// The count of wrong tries and the current wait.
pub const LOCKOUT: &str = "lockout.json";

/// The file's text, or `None` if there is no such file.
pub fn read(dir: &DataDir, name: &'static str) -> Result<Option<String>, FileError> {
    match fs::read_to_string(dir.path().join(name)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Err(FileError::Damaged(name)),
        Err(error) => Err(FileError::Unreadable(name, error)),
    }
}

/// Writes beside the file, syncs, renames over it and syncs the rename, so that
/// a power cut leaves the old or the new content. Only the owner may read it.
/// A failure may leave the new content in place.
pub fn write(dir: &DataDir, name: &'static str, content: &str) -> io::Result<()> {
    let tmp = write_beside(dir, name, content)?;
    let path = dir.path().join(name);
    fault!(Rename, name);
    fs::rename(&tmp, &path)?;
    Steps(name).sync_rename(&path)
}

/// [`write`], and then overwrite the old content. `false` means that this last
/// part failed.
pub fn replace_secret(dir: &DataDir, name: &'static str, content: &str) -> io::Result<bool> {
    let tmp = write_beside(dir, name, content)?;
    let path = dir.path().join(name);
    erase::replace_file(&path, &Steps(name), || {
        fault!(Rename, name);
        fs::rename(&tmp, &path)
    })
    .map_err(|error| match error {
        ReplaceError::Replace(error) | ReplaceError::NotDurable(error) => error,
    })
}

fn write_beside(dir: &DataDir, name: &'static str, content: &str) -> io::Result<PathBuf> {
    dir.writable()?;
    prepare_dir(dir.path())?;
    let tmp = temporary(dir, name);
    fault!(Create, name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    // A temporary file left over from before keeps its old permissions.
    owner_only(&tmp, 0o600)?;
    #[cfg(test)]
    faults::check_write(faults::Step::Write, name, &mut file, content.as_bytes())?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    Ok(tmp)
}

/// Erases what interrupted writes and removals left, but not the file itself.
pub fn erase_copies(dir: &DataDir, name: &'static str) -> bool {
    if dir.writable().is_err() {
        return false;
    }
    let (mut copies, mut erased) = match erase::leftovers(&dir.path().join(name)) {
        Ok(copies) => (copies, true),
        Err(_) => (Vec::new(), false),
    };
    copies.push(temporary(dir, name));
    for copy in copies {
        erased &= erase::erase_leftover(&copy, &Steps(name)).is_ok();
    }
    erased
}

fn temporary(dir: &DataDir, name: &str) -> PathBuf {
    dir.path().join(name).with_extension("tmp")
}

/// Removes a file and overwrites it and every copy that an interrupted write or
/// removal left. `false` means the file is gone but some content may remain.
pub fn erase(dir: &DataDir, name: &'static str) -> io::Result<bool> {
    dir.writable()?;
    let erased = erase_copies(dir, name);
    match erase::erase_file(&dir.path().join(name), &Steps(name)) {
        Ok(()) => Ok(erased),
        Err(EraseError::NotErased(_)) => Ok(false),
        // It could not even be renamed: unlink it at least.
        Err(EraseError::Kept(_)) => remove(dir, name).map(|()| false),
    }
}

/// Removes a file; a missing one is a success.
pub fn remove(dir: &DataDir, name: &'static str) -> io::Result<()> {
    dir.writable()?;
    fault!(Remove, name);
    match fs::remove_file(dir.path().join(name)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{0}: cannot be read")]
    Unreadable(&'static str, #[source] std::io::Error),
    #[error("{0}: damaged")]
    Damaged(&'static str),
}
