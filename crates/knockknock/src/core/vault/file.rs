//! `vault.json`: read, replaced, erased and tidied up as in 0.7.1.
//!
//! Content the file no longer holds is overwritten, not only unlinked. Without
//! presets there is no file, and a missing file loads as no presets.
//!
//! Writers hold `pin::exclusive()`, so that tidying up cannot take a temporary
//! file that a save is still using.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use knockknock_engine::erase::{self, EraseError, EraseSteps as _, ReplaceError};
use sha2::{Digest as _, Sha256};

use super::crypto::{self, Encrypted};
use super::payload::{self, Decoded, Preset};
use super::VaultError;
#[cfg(test)]
use crate::core::faults;
use crate::core::pin::Pin;
use crate::core::steps::{owner_only, prepare_dir, Steps};
use crate::core::DataDir;

pub(in crate::core) const VAULT: &str = "vault.json";
const STEPS: Steps = Steps(VAULT);

fn io_error(action: &'static str) -> impl Fn(io::Error) -> VaultError {
    move |error| VaultError::Io(action, error)
}

pub(in crate::core) struct VaultFile {
    path: PathBuf,
    dir: DataDir,
    /// Replaced content was left in free space without anyone being told, until
    /// the next successful save says so.
    unreported: AtomicBool,
}

impl VaultFile {
    pub fn new(dir: &DataDir) -> Self {
        Self {
            path: dir.path().join(VAULT),
            dir: dir.clone(),
            unreported: AtomicBool::new(false),
        }
    }

    pub fn exists(&self) -> Result<bool, VaultError> {
        self.path
            .try_exists()
            .map_err(io_error("look for the saved list"))
    }

    /// Whether there is a saved list or anything an interrupted step left of one.
    pub fn has_files(&self) -> Result<bool, VaultError> {
        match fs::symlink_metadata(&self.path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(!self.leftovers()?.is_empty())
            }
            Err(error) => Err(VaultError::Io("look for the saved list", error)),
        }
    }

    /// The digest of the saved list, or of the unfinished save that
    /// [`Self::recover`] would restore. `None` without either. Changes nothing.
    pub fn fingerprint(&self) -> Result<Option<Vec<u8>>, VaultError> {
        let mut path = self.path.clone();
        if !self.exists()? {
            let mut leftovers = self.leftovers()?;
            match self.newest_complete(&leftovers)? {
                Some(index) => path = leftovers.swap_remove(index),
                None => return Ok(None),
            }
        }
        let bytes = fs::read(path).map_err(io_error("read the saved list"))?;
        Ok(Some(Sha256::digest(bytes).to_vec()))
    }

    /// Fresh random bytes on every save, so it tells one saved list from another
    /// without the PIN. `None` without a saved list.
    pub fn salt(&self) -> Result<Option<Vec<u8>>, VaultError> {
        Ok(read(&self.path)?.map(|file| file.salt))
    }

    /// Make the saved list that is in place survive a power cut. `false` means
    /// an earlier one may still come back.
    pub fn sync(&self) -> bool {
        !self.path.exists() || STEPS.sync_rename(&self.path).is_ok()
    }

    pub fn load(&self, pin: &Pin) -> Result<Decoded, VaultError> {
        match read(&self.path)? {
            Some(file) => payload::decode(&crypto::decrypt(&file, pin)?),
            None => Ok(Decoded {
                presets: Vec::new(),
                upgraded: false,
            }),
        }
    }

    /// Replace the saved list. `Ok(false)` means it is saved but old content
    /// could not be erased.
    pub fn save(&self, presets: &[Preset], pin: &Pin) -> Result<bool, VaultError> {
        self.writable()?;
        let erased = if presets.is_empty() {
            self.clear()?
        } else {
            let file = crypto::encrypt(&payload::encode(presets)?, pin)?;
            self.replace(&serde_json::to_vec(&file).map_err(|_| VaultError::Encrypt)?)?
        };
        Ok(!self.unreported.swap(false, Ordering::Relaxed) && erased)
    }

    fn replace(&self, bytes: &[u8]) -> Result<bool, VaultError> {
        let (temporary, file) = self.create_temporary()?;
        if let Err(error) = write(file, &temporary, bytes) {
            return Err(discard(&temporary, "write the list", error));
        }

        let had_vault = self.path.exists();
        let replaced = erase::replace_file(&self.path, &STEPS, || {
            if !had_vault {
                return rename(&temporary, &self.path);
            }
            replace_existing(&temporary, &self.path).or_else(|error| {
                // Windows can fail after the old file is already gone.
                if self.path.exists() {
                    return Err(error);
                }
                rename(&temporary, &self.path).map_err(|_| error)
            })
        });
        match replaced {
            Ok(erased) => Ok(erased),
            // The temporary file may be the only copy of the list by now; the
            // next opening restores it.
            Err(ReplaceError::Replace(error)) if had_vault && !self.path.exists() => {
                Err(VaultError::Io("replace the list", error))
            }
            Err(ReplaceError::Replace(error)) => {
                Err(discard(&temporary, "replace the list", error))
            }
            Err(ReplaceError::NotDurable(error)) => {
                if had_vault {
                    self.unreported.store(true, Ordering::Relaxed);
                }
                Err(VaultError::NotDurable(error))
            }
        }
    }

    fn create_temporary(&self) -> Result<(PathBuf, File), VaultError> {
        let failed = io_error("create the temporary list");
        let parent = self.path.parent().unwrap_or(Path::new("."));
        prepare_dir(parent).map_err(&failed)?;
        // One writer per process and the time make the name unique, and
        // `create_new` refuses the file otherwise.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = parent.join(format!(".{VAULT}.{}.{nanos}.tmp", std::process::id()));
        create(&path).map(|file| (path, file)).map_err(failed)
    }

    /// Remove the saved list and erase its content. `Err` means it is still
    /// there, unchanged. `Ok(false)` means it is gone but may be recoverable.
    pub fn clear(&self) -> Result<bool, VaultError> {
        self.writable()?;
        let failed = io_error("remove the saved list");
        // Temporary files go first: once the list is gone, one of them could be
        // taken for an unfinished save. One that cannot be retired keeps the
        // list in place.
        let leftovers = erase::retire_leftovers(&self.path, &STEPS).map_err(&failed)?;
        let erased = erase_all(&leftovers);
        match erase::erase_file(&self.path, &STEPS) {
            Ok(()) => Ok(erased),
            Err(EraseError::Kept(error)) => Err(failed(error)),
            Err(EraseError::NotErased(_)) => Ok(false),
        }
    }

    /// Finish what an interrupted save or erase left behind. `Err` means a list
    /// waits to be restored and could not be.
    pub fn recover(&self) -> Result<bool, VaultError> {
        self.writable()?;
        let mut leftovers = self.leftovers()?;
        // A complete temporary file without a saved list is a save that stopped
        // before its rename: it may be the only copy.
        if !self.exists()? {
            if let Some(index) = self.newest_complete(&leftovers)? {
                rename(&leftovers[index], &self.path)
                    .map_err(io_error("restore an unfinished save"))?;
                leftovers.remove(index);
                if STEPS.sync_rename(&self.path).is_err() {
                    // Keep every other copy until the restored one is durable.
                    return Ok(false);
                }
            }
        }
        Ok(erase_all(&leftovers))
    }

    fn writable(&self) -> Result<(), VaultError> {
        self.dir
            .writable()
            .map_err(io_error("change the saved list"))
    }

    /// The newest temporary file that holds a complete list. An error means one
    /// cannot be read: it may be the list, so nothing may be erased.
    fn newest_complete(&self, leftovers: &[PathBuf]) -> Result<Option<usize>, VaultError> {
        let mut newest = None;
        for (index, path) in leftovers.iter().enumerate() {
            if erase::is_erase_name(path, &self.path) {
                continue;
            }
            match read(path) {
                Ok(Some(_)) => {
                    let modified = fs::metadata(path).and_then(|m| m.modified()).ok();
                    if newest.is_none_or(|(_, latest)| modified >= latest) {
                        newest = Some((index, modified));
                    }
                }
                // Half written.
                Ok(None) | Err(VaultError::Damaged) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(newest.map(|(index, _)| index))
    }

    fn leftovers(&self) -> Result<Vec<PathBuf>, VaultError> {
        erase::leftovers(&self.path).map_err(io_error("look for an unfinished save"))
    }
}

fn read(path: &Path) -> Result<Option<Encrypted>, VaultError> {
    match fs::read(path) {
        Ok(json) => serde_json::from_slice(&json)
            .map(Some)
            .map_err(|_| VaultError::Damaged),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(VaultError::Io("read the saved list", error)),
    }
}

fn erase_all(paths: &[PathBuf]) -> bool {
    let mut erased = true;
    for path in paths {
        erased &= erase::erase_leftover(path, &STEPS).is_ok();
    }
    erased
}

/// Erase the temporary file of a failed save and return the error to report.
fn discard(temporary: &Path, action: &'static str, error: io::Error) -> VaultError {
    let error = match erase::erase_leftover(temporary, &STEPS) {
        Ok(()) => error,
        // Only the kind: the engine's own text can name the file.
        Err(kept) => io::Error::other(format!("{error}; temporary file kept: {}", kept.kind())),
    };
    VaultError::Io(action, error)
}

fn create(path: &Path) -> io::Result<File> {
    fault!(Create, VAULT);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Takes the file, so that it is closed before anything replaces or erases it.
fn write(mut file: File, path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    faults::check_write(faults::Step::Write, VAULT, &mut file, bytes)?;
    file.write_all(bytes)?;
    owner_only(path, 0o600)?;
    fault!(Sync, VAULT);
    file.sync_all()
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fault!(Rename, VAULT);
    fs::rename(from, to)
}

fn replace_existing(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if faults::is_failing(faults::Step::LoseOld, VAULT) {
        fs::remove_file(to)?;
        return Err(io::Error::other("the old file is lost"));
    }
    fault!(Replace, VAULT);
    #[cfg(unix)]
    {
        fs::rename(from, to)
    }
    #[cfg(windows)]
    {
        replace_file_windows(from, to)
    }
}

#[cfg(windows)]
fn replace_file_windows(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both buffers end in NUL and live, unchanged, until the call
    // returns. ReplaceFileW allows the other three pointers to be null.
    let replaced = unsafe { ReplaceFileW(to.as_ptr(), from.as_ptr(), null(), 0, null(), null()) };
    if replaced == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
