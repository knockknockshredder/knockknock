//! The presets and their one saved copy, `vault.json`, encrypted with the PIN.
//!
//! - `crypto` and `file`: the encrypted file of 0.7.1 and its safe replacement.
//! - `payload`: what is encrypted, and reading the payload of 0.7.1.
//! - `presets`: the rules for presets, in memory.
//! - `store`: keeps presets and file together.
//! - `protection`: opening, and turning the PIN on, over and off.

mod crypto;
mod file;
mod payload;
mod presets;
mod protection;
mod store;

use std::io;

pub(super) use file::{VaultFile, VAULT};
pub use payload::{Item, PathKind, Preset, PresetId};
pub use presets::EditError;
pub use protection::{
    ChangePinError, OpenError, Opened, PinChanged, StartWithoutPinError, TurnOffError, TurnOnError,
    TurnedOn,
};
pub(in crate::core) use store::{Mark, RestartHoldError, Since};
pub use store::{Mode, PresetStore, SaveError, SaveOutcome, Unsaved};

/// A problem with the saved list. The text is technical and holds no path, name
/// or PIN.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("cannot {0}")]
    Io(&'static str, #[source] io::Error),
    /// The new content is in place but may not survive a power cut.
    #[error("saved, but not certain to survive a power cut")]
    NotDurable(#[source] io::Error),
    #[error("the PIN does not open the saved list, or the list is damaged")]
    CannotDecrypt,
    #[error("the saved list is damaged")]
    Damaged,
    /// Saved before 0.5.0.
    #[error("the saved list is of an old version that is no longer read")]
    TooOld,
    #[error("the saved list is of a newer version")]
    TooNew,
    #[error("cannot encrypt the list")]
    Encrypt,
}

#[cfg(test)]
mod tests;
