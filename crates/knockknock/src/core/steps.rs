//! What the PIN files and the saved list share for writing and erasing.

use std::fs::{self, File};
use std::io;
use std::path::Path;

use knockknock_engine::erase::{EraseSteps, FsSteps};

/// The engine's erase steps for the named file, which tests can make fail.
pub(super) struct Steps(pub(super) &'static str);

impl EraseSteps for Steps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(test)]
        if from.extension().is_some_and(|extension| extension == "tmp") {
            fault!(RenameLeftover, self.0);
        } else {
            fault!(RenameErase, self.0);
        }
        FsSteps.rename(from, to)
    }

    fn sync_rename(&self, renamed: &Path) -> io::Result<()> {
        fault!(SyncRename, self.0);
        FsSteps.sync_rename(renamed)
    }

    fn overwrite(&self, file: &mut File, path: &Path) -> io::Result<()> {
        #[cfg(test)]
        {
            let noise = vec![0xAA; file.metadata()?.len() as usize];
            super::faults::check_write(super::faults::Step::Overwrite, self.0, file, &noise)?;
        }
        FsSteps.overwrite(file, path)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fault!(Remove, self.0);
        FsSteps.remove(path)
    }
}

/// Create the data folder if needed and keep other users out.
pub(super) fn prepare_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    owner_only(dir, 0o700)
}

/// Windows limits files in a user's folders to that user already.
#[cfg_attr(not(unix), allow(unused_variables))]
pub(super) fn owner_only(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}
