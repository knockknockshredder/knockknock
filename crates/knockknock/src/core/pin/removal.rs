//! Turning the PIN off and resetting the app.

use std::io;

use super::files;
use super::Authorized;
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
    #[error("the saved list cannot be removed")]
    SavedList(#[source] VaultError),
    /// The saved list is gone, the PIN is not. Resetting again goes on.
    #[error("the PIN cannot be removed")]
    Pin(#[source] io::Error),
}

/// Store that the user wants no PIN. While a hash is stored this changes
/// nothing: the hash alone means on.
pub(in crate::core) fn store_off(dir: &DataDir) -> io::Result<()> {
    files::write(dir, files::SWITCH, "0")
}

/// Turn the PIN off: first the stored "off", then the hash. Stopping between
/// the two leaves the PIN on and the saved list as it was. `Err` means the PIN
/// is still on; `Ok(false)` that the old hash could not be erased.
pub(in crate::core) fn turn_off(dir: &DataDir) -> io::Result<bool> {
    store_off(dir)?;
    files::erase(dir, files::PIN)
}

/// Erase copies of old hashes that an interrupted step left, at an app start.
pub(in crate::core) fn erase_old_hashes(dir: &DataDir) -> bool {
    files::erase_copies(dir, files::PIN)
}

/// Erase the list that was saved before the PIN was turned off. `Err` means it
/// is still there.
///
/// It goes only once the removal of the hash is certain to survive a power cut.
/// Otherwise the app could come back with the PIN on and the list gone. Storing
/// "off" once more makes sure of it: a synced rename makes the earlier ones in
/// the folder durable too.
pub(in crate::core) fn erase_list_after_off(
    dir: &DataDir,
    vault: &VaultFile,
) -> Result<bool, VaultError> {
    if !vault.has_files()? {
        return Ok(true);
    }
    store_off(dir).map_err(|error| VaultError::Io("make the PIN's removal durable", error))?;
    vault.clear()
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
