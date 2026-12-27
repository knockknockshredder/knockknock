use std::path::{Path, PathBuf};

/// The folder that holds everything the app stores. It is passed to whatever
/// reads or writes there, so tests never touch the real one.
#[derive(Debug, Clone)]
pub struct DataDir(PathBuf);

/// The portable data folder cannot be found or created. The text is a technical
/// diagnostic, not interface copy.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct DataDirError(String);

impl DataDir {
    /// The real `KnockKnock-data` folder next to the app, created if absent.
    /// Only the app start calls this.
    pub fn portable() -> Result<Self, DataDirError> {
        knockknock_engine::paths::portable_data_dir()
            .map(Self)
            .map_err(DataDirError)
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}
