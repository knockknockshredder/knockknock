//! Turning the PIN off and resetting the app.

use std::io;

use super::files;
use super::state::{self, PinFile};
use super::{Authorized, CheckError};
use crate::core::vault::{VaultError, VaultFile};
use crate::core::DataDir;

/// Built by a view only after the user has confirmed that presets will be kept
/// in memory only and are gone when the app closes.
#[derive(Debug)]
pub struct NoPinConfirmed;

/// Built by a view only after the user has confirmed that the saved list and the
/// PIN are erased for good.
#[derive(Debug)]
pub struct ForgotPinConfirmed;

/// What entitles to a reset.
#[derive(Debug)]
pub enum ResetBy {
    Pin(Authorized),
    ForgotPin(ForgotPinConfirmed),
}

/// What of the app's own old data could be overwritten and removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Erased {
    pub saved_list: bool,
    pub pin: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ResetError {
    /// Nothing changed.
    #[error("another store holds the saved list")]
    OtherStore,
    /// Nothing changed.
    #[error("a run is active")]
    RunActive,
    /// Nothing changed.
    #[error("the saved list cannot be removed")]
    SavedList(#[source] VaultError),
    /// Nothing changed.
    #[error("the PIN check is refused")]
    Refused(#[source] CheckError),
    /// The saved list is gone, the PIN is not. Resetting again goes on.
    #[error("the PIN cannot be removed")]
    Pin(#[source] io::Error),
}

/// Store that the user wants no PIN. While a hash is stored this changes
/// nothing: the hash alone means on.
pub(in crate::core) fn store_off(dir: &DataDir) -> io::Result<()> {
    files::write(dir, files::SWITCH, "0")
}

/// Turn the PIN off. The stored "off" comes first and changes nothing while a
/// hash is stored. Then one write puts the record that names `list`, the saved
/// list to erase, in place of the hash. `Err` means the PIN is still on;
/// `Ok(false)` that the old hash could not be erased.
pub(in crate::core) fn turn_off(dir: &DataDir, list: Option<&[u8]>) -> io::Result<bool> {
    store_off(dir)?;
    match files::replace_secret(dir, files::PIN, &state::turned_off(list)) {
        Ok(overwritten) => Ok(files::erase_copies(dir, files::PIN) && overwritten),
        // A write can fail with the file already in place, and then the PIN is
        // off, whatever the error says.
        Err(error) => match state::pin_file(dir) {
            Ok(Some(PinFile::TurnedOff(_))) => {
                files::erase_copies(dir, files::PIN);
                Ok(false)
            }
            _ => Err(error),
        },
    }
}

/// Erase copies of old hashes that an interrupted step left, at an app start.
pub(in crate::core) fn erase_old_hashes(dir: &DataDir) -> bool {
    files::erase_copies(dir, files::PIN)
}

/// Erase the saved list that turning off named, and then the record. A list it
/// did not name is left alone. Without any list, erase what is left of one.
/// `Err` means the list is still there; `Ok(false)` that it is kept or may be
/// recoverable.
///
/// The list goes only once the removal of the hash is certain to survive a power
/// cut. Otherwise the app could come back with the PIN on and the list gone.
/// Storing the record once more makes sure of it.
pub(in crate::core) fn erase_list_after_off(
    dir: &DataDir,
    vault: &VaultFile,
) -> Result<bool, VaultError> {
    let failed = |action| move |error: io::Error| VaultError::Io(action, error);
    let found = state::pin_file(dir)
        .map_err(|error| failed("read what turning off left")(io::Error::other(error)))?;
    let record = match found {
        None => None,
        Some(PinFile::TurnedOff(list)) => Some(list),
        // A PIN is stored: nothing was turned off.
        Some(PinFile::Hash(_) | PinFile::Changing(_)) => return Ok(false),
    };
    if let Some(list) = vault.fingerprint()? {
        if record.as_ref().and_then(Option::as_ref) != Some(&list) {
            return Ok(false);
        }
    }
    let mut erased = true;
    if vault.has_files()? {
        if let Some(list) = &record {
            files::write(dir, files::PIN, &state::turned_off(list.as_deref()))
                .map_err(failed("make the PIN's removal durable"))?;
        }
        erased = vault.clear()?;
    }
    // A list that could come back keeps the record, to be erased again.
    if record.is_some() && erased {
        if let Err(error) = files::erase(dir, files::PIN) {
            eprintln!("pin: cannot remove what turning off left: {error}");
        }
    }
    Ok(erased)
}

/// Erase the saved list and all PIN data. The list goes first: without it the
/// PIN protects nothing. The hash goes after the switch, so that at no point a
/// leftover switch says "off". The lockout goes last.
pub(in crate::core) fn reset(dir: &DataDir, vault: &VaultFile) -> Result<Erased, ResetError> {
    let saved_list = vault.clear().map_err(ResetError::SavedList)?;
    files::remove(dir, files::SWITCH).map_err(ResetError::Pin)?;
    let pin = files::erase(dir, files::PIN).map_err(ResetError::Pin)?;
    files::remove(dir, files::LOCKOUT).map_err(ResetError::Pin)?;
    Ok(Erased { saved_list, pin })
}
