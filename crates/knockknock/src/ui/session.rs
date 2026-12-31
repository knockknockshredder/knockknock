//! The one owner of the core's objects, and which screen the app starts with.

use crate::core::computer::Computer;
use crate::core::pin::{FileError, PinStore, Protection};
use crate::core::review::Reviews;
use crate::core::run::{Runner, Unfinished, UnfinishedError};
use crate::core::scan::Scanner;
use crate::core::vault::{Mode, PresetStore};
use crate::core::{DataDir, DataDirError, LockError};

/// Why the window can show nothing of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    AlreadyRunning,
    Restarting,
    CannotLock,
    NoDataFolder,
    PinUnreadable,
    PinDamaged,
    ListUnreadable,
    PresetsUnavailable,
}

impl Failure {
    pub fn text(self) -> &'static str {
        match self {
            Self::AlreadyRunning => "KnockKnock is already running",
            Self::Restarting => "KnockKnock is restarting",
            Self::CannotLock => {
                "The data folder can't be locked. Move KnockKnock to a writable folder"
            }
            Self::NoDataFolder => {
                "The data folder can't be created. Move KnockKnock to a writable folder"
            }
            Self::PinUnreadable => "The PIN file can't be read",
            Self::PinDamaged => "The PIN file is damaged",
            Self::ListUnreadable => "The saved list can't be read",
            Self::PresetsUnavailable => "The presets can't be opened",
        }
    }
}

impl From<DataDirError> for Failure {
    fn from(error: DataDirError) -> Self {
        match error {
            DataDirError::Unavailable(_) => Self::NoDataFolder,
            DataDirError::Lock(LockError::InUse) => Self::AlreadyRunning,
            DataDirError::Lock(LockError::Unavailable(_)) => Self::CannotLock,
            DataDirError::Lock(LockError::Restarting) => Self::Restarting,
        }
    }
}

/// The saved list, as the core names it in its errors.
const VAULT_FILE: &str = "vault.json";

/// What the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Still finding out. Nothing is shown.
    Opening,
    Failed(Failure),
    FirstStart,
    Locked,
    /// A saved list without a stored PIN.
    ListWithoutPin,
    Open,
}

/// The core objects of this copy of the app. The scanner stays with the
/// interface thread; the rest are handles that share their state.
pub struct Session {
    pub dir: DataDir,
    pub pins: PinStore,
    pub presets: PresetStore,
    pub reviews: Reviews,
    pub runner: Runner,
    pub scanner: Scanner,
    /// The browsers, or what a demo puts in their place.
    pub computer: Computer,
    /// What the recovery of this app start did, for the screen of stage 3f.
    #[allow(dead_code)]
    pub unfinished: Option<Result<Unfinished, UnfinishedError>>,
}

impl Session {
    /// On this computer.
    pub fn new(dir: DataDir) -> Self {
        Self::on(dir, Computer::system())
    }

    /// On `computer`: what looks beyond the data folder or deletes comes from
    /// there.
    pub fn on(dir: DataDir, computer: Computer) -> Self {
        let presets = PresetStore::new(dir.clone());
        let (reviews, runner) = computer.core(&dir, &presets);
        Self {
            pins: PinStore::new(dir.clone()),
            reviews,
            runner,
            scanner: Scanner::default(),
            computer,
            presets,
            dir,
            unfinished: None,
        }
    }
}

/// Which screen the stored state asks for, opening the presets where no PIN is
/// needed. Reads and writes the data folder, so call it off the interface
/// thread.
pub fn gate(pins: &PinStore, presets: &PresetStore) -> Gate {
    if matches!(presets.mode(), Mode::MemoryOnly | Mode::Saved) {
        return Gate::Open;
    }
    match pins.protection() {
        Err(FileError::Damaged(_)) => Gate::Failed(Failure::PinDamaged),
        Err(FileError::Unreadable(file, _)) if file == VAULT_FILE => {
            Gate::Failed(Failure::ListUnreadable)
        }
        Err(FileError::Unreadable(..)) => Gate::Failed(Failure::PinUnreadable),
        Ok(Protection::NeverChosen) => Gate::FirstStart,
        Ok(Protection::On) => Gate::Locked,
        Ok(Protection::ListWithoutPin) => Gate::ListWithoutPin,
        Ok(Protection::Off) => {
            let opened = pins
                .authorize(None)
                .is_ok_and(|proof| presets.open(proof, None).is_ok());
            if opened {
                Gate::Open
            } else {
                Gate::Failed(Failure::PresetsUnavailable)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::pin::NoPinConfirmed;

    fn gate_of(dir: &DataDir) -> Gate {
        let session = Session::new(dir.clone());
        gate(&session.pins, &session.presets)
    }

    #[test]
    fn a_data_folder_that_cannot_be_used_says_what_to_do() {
        for failure in [Failure::NoDataFolder, Failure::CannotLock] {
            assert!(failure
                .text()
                .contains("Move KnockKnock to a writable folder"));
        }
    }

    #[test]
    fn the_stored_state_decides_the_screen() {
        let temp = tempfile::tempdir().unwrap();
        let dir = DataDir::new(temp.path());
        assert_eq!(gate_of(&dir), Gate::FirstStart);

        let first = Session::new(dir.clone());
        first.presets.start_without_pin(NoPinConfirmed).unwrap();
        assert_eq!(gate_of(&dir), Gate::Open);

        std::fs::write(temp.path().join("pin.json"), "not json").unwrap();
        assert_eq!(gate_of(&dir), Gate::Failed(Failure::PinDamaged));
    }

    #[test]
    fn a_folder_in_use_is_a_second_copy() {
        let busy = DataDirError::Lock(LockError::InUse);
        assert_eq!(Failure::from(busy), Failure::AlreadyRunning);
    }
}
