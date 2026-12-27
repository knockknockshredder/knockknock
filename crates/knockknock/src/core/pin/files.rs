//! The three files of 0.7 and how they are read and written.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use knockknock_engine::erase::{EraseSteps as _, FsSteps};

use crate::core::DataDir;

macro_rules! fault {
    ($step:ident, $file:expr) => {
        #[cfg(test)]
        faults::check(faults::Step::$step, $file)?;
    };
}

/// `{"pin_hash": …}`, plus the previous hash and the list's salt while a PIN
/// change is unfinished.
pub const PIN: &str = "pin.json";
/// "0" is the stored choice of no PIN. A stored hash overrides the file.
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

/// A failure may leave the new content in place. Writes beside the file, syncs, renames over it and syncs the rename, so that
/// a power cut leaves the old or the new content. Only the owner may read it.
pub fn write(dir: &DataDir, name: &'static str, content: &str) -> io::Result<()> {
    fs::create_dir_all(dir.path())?;
    owner_only(dir.path(), 0o700)?;
    let path = dir.path().join(name);
    let tmp = path.with_extension("tmp");

    fault!(Write, name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    // A temporary file left over from before keeps its old permissions.
    owner_only(&tmp, 0o600)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);

    fault!(Rename, name);
    fs::rename(&tmp, &path)?;
    fault!(SyncRename, name);
    FsSteps.sync_rename(&path)
}

/// Removes a file; a missing one is a success.
pub fn remove(dir: &DataDir, name: &'static str) -> io::Result<()> {
    fault!(Remove, name);
    match fs::remove_file(dir.path().join(name)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Windows limits files in a user's folders to that user already.
#[cfg_attr(not(unix), allow(unused_variables))]
fn owner_only(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{0}: cannot be read")]
    Unreadable(&'static str, #[source] std::io::Error),
    #[error("{0}: damaged")]
    Damaged(&'static str),
}

#[cfg(test)]
pub(super) mod faults {
    use std::cell::Cell;

    /// The steps of a write or removal that a test can make fail.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Step {
        /// Writing and syncing the temporary file.
        Write,
        Rename,
        /// Making the rename durable; the new content is already in place.
        SyncRename,
        Remove,
    }

    thread_local! {
        static FAIL: Cell<Option<(Step, &'static str)>> = const { Cell::new(None) };
    }

    /// Fail `step` of `file` on this thread until the guard is dropped.
    pub fn fail(step: Step, file: &'static str) -> Guard {
        FAIL.set(Some((step, file)));
        Guard
    }

    pub fn check(step: Step, file: &str) -> std::io::Result<()> {
        match FAIL.get() {
            Some((failing, name)) if failing == step && name == file => {
                Err(std::io::Error::other("injected failure"))
            }
            _ => Ok(()),
        }
    }

    pub struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            FAIL.set(None);
        }
    }
}
