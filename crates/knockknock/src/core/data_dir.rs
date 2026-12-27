use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Only its lock matters; it stays empty and is never removed.
const LOCK_FILE: &str = "instance.lock";

/// The folder that holds everything the app stores. It is passed to whatever
/// reads or writes there, so tests never touch the real one.
#[derive(Debug, Clone)]
pub struct DataDir {
    path: PathBuf,
    /// Shared by the clones: the lock lasts until the last of them is gone.
    /// The system also drops it when the process dies.
    lock: Arc<Mutex<Option<File>>>,
}

/// Why the data folder cannot be used. The texts are technical diagnostics, not
/// interface copy.
#[derive(Debug, thiserror::Error)]
pub enum DataDirError {
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Lock(#[from] LockError),
}

/// Why this copy of the app may not work on the data folder.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another copy of the app uses the data folder")]
    InUse,
    /// Also where the file system has no locks: nothing then shows that this
    /// is the only copy, so it is treated like a second one.
    #[error("the data folder cannot be locked")]
    Unavailable(#[source] io::Error),
}

impl DataDir {
    /// The real `KnockKnock-data` folder next to the app, created if absent and
    /// locked. Only the app start calls this, so a second copy of the app gets
    /// no folder, and with it nothing to save, delete or recover with.
    pub fn portable() -> Result<Self, DataDirError> {
        let path =
            knockknock_engine::paths::portable_data_dir().map_err(DataDirError::Unavailable)?;
        let dir = Self::new(path);
        dir.lock()?;
        Ok(dir)
    }

    /// Not locked yet; a run locks it before anything else.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Arc::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take the folder for this copy of the app, or keep it if already taken.
    pub(in crate::core) fn lock(&self) -> Result<(), LockError> {
        let mut held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            fs::create_dir_all(&self.path).map_err(LockError::Unavailable)?;
            let file = File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.path.join(LOCK_FILE))
                .map_err(LockError::Unavailable)?;
            match file.try_lock() {
                Ok(()) => *held = Some(file),
                Err(TryLockError::WouldBlock) => return Err(LockError::InUse),
                Err(TryLockError::Error(error)) => return Err(LockError::Unavailable(error)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
