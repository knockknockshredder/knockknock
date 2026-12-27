//! The one stored state, read from disk each time so that it cannot be stale.

use std::str::FromStr as _;

use serde_json::Value;

use super::files::{self, FileError};
use crate::core::DataDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// First start: the user has not chosen yet.
    NeverChosen,
    Off,
    On,
}

/// What the files hold.
pub(super) enum Stored {
    NeverChosen,
    Off,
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
            Self::On(_) | Self::Changing(_) => Protection::On,
        }
    }
}

/// A hash means on, whatever the switch of 0.7 says. Without one, the switch
/// tells a user who turned the PIN off from one who never chose.
pub(super) fn read(dir: &DataDir) -> Result<Stored, FileError> {
    let Some(text) = files::read(dir, files::PIN)? else {
        let switch = files::read(dir, files::SWITCH)?;
        return match switch.as_deref().map(str::trim) {
            Some("0") => Ok(Stored::Off),
            // "1" is left by 0.7.1 stopping while it removed the PIN.
            None | Some("1") => Ok(Stored::NeverChosen),
            Some(_) => Err(FileError::Damaged(files::SWITCH)),
        };
    };
    let damaged = FileError::Damaged(files::PIN);
    let Ok(Value::Object(config)) = serde_json::from_str(&text) else {
        return Err(damaged);
    };
    let Some(Value::String(hash)) = config.get("pin_hash") else {
        return Err(damaged);
    };
    if config.contains_key("previous_pin_hash") {
        return Ok(Stored::Changing(Value::Object(config)));
    }
    if is_hash(hash) {
        Ok(Stored::On(hash.clone()))
    } else {
        Err(damaged)
    }
}

pub(super) fn is_hash(text: &str) -> bool {
    bcrypt::HashParts::from_str(text).is_ok()
}
