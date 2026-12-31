//! Changing the PIN while a saved list is encrypted with it.
//!
//! 1. Both hashes and the salt of the list are stored as the record of a change.
//! 2. The list is replaced by one under the new PIN, with a new salt.
//! 3. The new hash is stored alone.
//!
//! Every save gives the list a new salt. So whenever this stops, the salt tells
//! which PIN opens the list, and that PIN is the one [`settle`] leaves.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::files::{self, FileError};
use super::state::is_hash;
use super::{hash, CheckError, Pin};
use crate::core::vault::{VaultError, VaultFile};
use crate::core::DataDir;

/// The names are those of 0.7.1.
#[derive(Serialize, Deserialize)]
struct Record {
    pin_hash: String,
    previous_pin_hash: String,
    previous_vault_salt: Vec<u8>,
}

/// The new PIN is in place.
pub(in crate::core) struct Changed {
    pub hash: String,
    /// `false`: something failed after the PIN had changed. The next check of
    /// the PIN finishes the rest.
    pub finished: bool,
    /// The list was stored under the new PIN by this change.
    pub list_saved: bool,
    pub old_list_erased: bool,
    pub old_hash_erased: bool,
}

/// The old PIN is still the one that counts, but for `Undecided`.
#[derive(Debug, thiserror::Error)]
pub enum NotChanged {
    #[error("cannot hash the PIN")]
    Hash,
    #[error("not stored")]
    NotStored(#[source] std::io::Error),
    #[error("the saved list cannot be stored under the new PIN")]
    List(#[from] VaultError),
    /// The change failed and the list cannot be read or restored now. Either PIN
    /// may be the one that opens it. No PIN is accepted until that is settled,
    /// which every check tries again.
    #[error("the change failed and it is not yet known which PIN counts")]
    Undecided(#[source] VaultError),
}

/// `rekey` stores the list under the new PIN and says whether the old content
/// was erased. It is called only if there is a saved list.
pub(in crate::core) fn change(
    dir: &DataDir,
    vault: &VaultFile,
    old_hash: &str,
    new: &Pin,
    rekey: impl FnOnce() -> Result<bool, VaultError>,
) -> Result<Changed, NotChanged> {
    let new_hash = hash(new).ok_or(NotChanged::Hash)?;
    // A save that stopped half way can have left the list as a temporary file
    // only. Without this it would stay under the old PIN.
    if !vault.exists()? {
        vault.recover()?;
    }
    let Some(salt) = vault.salt()? else {
        return change_without_list(dir, new_hash);
    };
    let record = Record {
        pin_hash: new_hash.clone(),
        previous_pin_hash: old_hash.to_string(),
        previous_vault_salt: salt,
    };
    // A record that fails to be written leaves the list as it is, so settling
    // brings the old PIN back.
    let text = json!(record).to_string();
    let record_replaced =
        files::replace_secret(dir, files::PIN, &text).map_err(NotChanged::NotStored)?;

    let changed = Changed {
        hash: new_hash,
        finished: false,
        list_saved: false,
        old_list_erased: false,
        old_hash_erased: false,
    };
    match rekey() {
        Ok(old_list_erased) => {
            let stored = files::replace_secret(dir, files::PIN, &alone(&changed.hash));
            Ok(Changed {
                finished: stored.is_ok(),
                list_saved: true,
                old_list_erased,
                old_hash_erased: record_replaced && stored.unwrap_or(false),
                ..changed
            })
        }
        // The new list may not survive a power cut, so the record stays.
        Err(VaultError::NotDurable(_)) => Ok(changed),
        Err(error) => {
            if let Err(error) = settle_record(dir, vault, &record) {
                eprintln!("pin: cannot settle a failed change yet: {error}");
            }
            // What is on disk decides, not whether writing it succeeded.
            match list_is_previous(vault, &record) {
                Ok(false) => Ok(changed),
                Ok(true) => Err(error.into()),
                Err(_) => Err(NotChanged::Undecided(error)),
            }
        }
    }
}

/// One write changes the PIN when nothing is encrypted with it.
fn change_without_list(dir: &DataDir, new_hash: String) -> Result<Changed, NotChanged> {
    let stored = files::replace_secret(dir, files::PIN, &alone(&new_hash));
    let (finished, old_hash_erased) = match stored {
        Ok(erased) => (true, erased),
        // A write can fail with the file already in place, and then the PIN has
        // changed, whatever the error says.
        Err(_) if super::is_stored(dir, &new_hash) => (false, false),
        Err(error) => return Err(NotChanged::NotStored(error)),
    };
    Ok(Changed {
        hash: new_hash,
        finished,
        list_saved: false,
        old_list_erased: true,
        old_hash_erased,
    })
}

/// Finish an interrupted change and return the hash of the PIN that opens the
/// list. An error leaves the change undecided and nobody gets in.
pub(super) fn settle(dir: &DataDir, record: Value) -> Result<String, CheckError> {
    let record: Record =
        serde_json::from_value(record).map_err(|_| FileError::Damaged(files::PIN))?;
    settle_record(dir, &VaultFile::new(dir), &record)
}

fn settle_record(dir: &DataDir, vault: &VaultFile, record: &Record) -> Result<String, CheckError> {
    let previous = list_is_previous(vault, record).map_err(CheckError::ChangeUnfinished)?;
    let hash = if previous {
        &record.previous_pin_hash
    } else {
        &record.pin_hash
    };
    if !is_hash(hash) {
        return Err(FileError::Damaged(files::PIN).into());
    }
    // The record stays until the new list is durable.
    if previous || vault.sync() {
        files::replace_secret(dir, files::PIN, &alone(hash)).map_err(CheckError::NotStored)?;
    }
    Ok(hash.clone())
}

/// Whether the saved list is still the one the previous PIN opens. An error
/// means the list cannot be read, so neither PIN can be chosen.
fn list_is_previous(vault: &VaultFile, record: &Record) -> Result<bool, VaultError> {
    if !vault.exists()? {
        // A replacement that stopped half way left only the temporary file.
        // Opening the list tidies up again and reports what it cannot erase.
        vault.recover()?;
    }
    match vault.salt() {
        Ok(salt) => Ok(salt.as_ref() == Some(&record.previous_vault_salt)),
        // Damaged: not the list the previous PIN opened.
        Err(VaultError::Damaged) => Ok(false),
        Err(error) => Err(error),
    }
}

/// What `pin.json` holds outside a change.
pub(super) fn alone(hash: &str) -> String {
    json!({ "pin_hash": hash }).to_string()
}
