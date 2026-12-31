//! The one stored state, read from disk each time so that it cannot be stale.

use std::io;
use std::str::FromStr as _;

use serde_json::{json, Value};

use super::files::{self, FileError};
use crate::core::vault::{VaultFile, VAULT};
use crate::core::DataDir;

/// What turning the PIN off puts into `pin.json` in place of the hash, naming
/// the saved list that goes with it. 0.7.1 finds no hash there, as after its own
/// removal of the PIN, and writes its next PIN over it.
const ERASE_LIST: &str = "erase_list_sha256";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// First start: the user has not chosen yet.
    NeverChosen,
    Off,
    On,
    /// There is a saved list, no PIN is stored and no turning off asks to erase
    /// it. Only its PIN or a confirmed reset gets past this.
    ListWithoutPin,
}

/// What the files hold.
pub(super) enum Stored {
    NeverChosen,
    Off,
    ListWithoutPin,
    /// The hash of the one PIN.
    On(String),
    /// The record of a PIN change that stopped part way. Which of its two PINs
    /// is valid depends on the saved list.
    Changing(Value),
}

impl Stored {
    pub(super) fn protection(&self) -> Protection {
        match self {
            Self::NeverChosen => Protection::NeverChosen,
            Self::Off => Protection::Off,
            Self::ListWithoutPin => Protection::ListWithoutPin,
            Self::On(_) | Self::Changing(_) => Protection::On,
        }
    }
}

/// What `pin.json` holds.
pub(super) enum PinFile {
    Hash(String),
    Changing(Value),
    /// The PIN was turned off. The list of this digest is to be erased; there
    /// was none if it is `None`.
    TurnedOff(Option<Vec<u8>>),
}

/// The content of the record [`PinFile::TurnedOff`].
pub(super) fn turned_off(list: Option<&[u8]>) -> String {
    json!({ ERASE_LIST: list }).to_string()
}

pub(super) fn pin_file(dir: &DataDir) -> Result<Option<PinFile>, FileError> {
    let Some(text) = files::read(dir, files::PIN)? else {
        return Ok(None);
    };
    let damaged = FileError::Damaged(files::PIN);
    let Ok(Value::Object(config)) = serde_json::from_str(&text) else {
        return Err(damaged);
    };
    if !config.contains_key("pin_hash") && !config.contains_key("previous_pin_hash") {
        let list = config.get(ERASE_LIST).cloned();
        return match list.map(serde_json::from_value) {
            Some(Ok(list)) => Ok(Some(PinFile::TurnedOff(list))),
            _ => Err(damaged),
        };
    }
    let Some(Value::String(hash)) = config.get("pin_hash") else {
        return Err(damaged);
    };
    if config.contains_key("previous_pin_hash") {
        return Ok(Some(PinFile::Changing(Value::Object(config))));
    }
    if is_hash(hash) {
        Ok(Some(PinFile::Hash(hash.clone())))
    } else {
        Err(damaged)
    }
}

/// A hash means on, whatever the switch of 0.7 says. Without one, a saved list
/// stands unless turning off named it, and only then does the switch tell a user
/// who turned the PIN off from one who never chose.
pub(super) fn read(dir: &DataDir) -> Result<Stored, FileError> {
    let (without_list, to_erase) = match pin_file(dir)? {
        Some(PinFile::Hash(hash)) => return Ok(Stored::On(hash)),
        Some(PinFile::Changing(record)) => return Ok(Stored::Changing(record)),
        Some(PinFile::TurnedOff(list)) => (Stored::Off, list),
        None => {
            let switch = files::read(dir, files::SWITCH)?;
            let stored = match switch.as_deref().map(str::trim) {
                Some("0") => Stored::Off,
                // "1" is left by 0.7.1 stopping while it removed the PIN.
                None | Some("1") => Stored::NeverChosen,
                Some(_) => return Err(FileError::Damaged(files::SWITCH)),
            };
            (stored, None)
        }
    };
    let list = VaultFile::new(dir)
        .fingerprint()
        .map_err(|error| FileError::Unreadable(VAULT, io::Error::other(error)))?;
    Ok(match list {
        Some(list) if to_erase.as_ref() != Some(&list) => Stored::ListWithoutPin,
        _ => without_list,
    })
}

pub(super) fn is_hash(text: &str) -> bool {
    bcrypt::HashParts::from_str(text).is_ok()
}
