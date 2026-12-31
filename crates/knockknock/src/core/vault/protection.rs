//! Opening the presets, and what changes how they are protected.

use std::io;
use std::sync::Arc;

use super::payload::Decoded;
use super::store::{Access, PresetStore, SaveError, SaveOutcome, Session, Writer};
use super::VaultError;
use crate::core::pin::{
    self, Authorized, CheckError, CreateError, Erased, FileError, NoPinConfirmed, NotChanged, Pin,
    ResetBy, ResetError, Settled,
};

#[derive(Debug)]
pub struct Opened {
    /// `false`: parts of an older list or PIN file may remain on the drive.
    pub old_erased: bool,
    /// How saving went where opening had something to save: the list of 0.7.1 as
    /// a preset. After a failure it stays as it was until a save succeeds.
    pub upgrade: Option<Result<SaveOutcome, SaveError>>,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("already open")]
    AlreadyOpen,
    /// Two stores would save over each other.
    #[error("another store holds the saved list")]
    OtherStore,
    #[error("the PIN is needed")]
    PinRequired,
    #[error("this is not the PIN")]
    WrongPin,
    #[error(transparent)]
    Pin(#[from] CheckError),
    /// Nothing overwrites the saved list now.
    #[error(transparent)]
    List(#[from] VaultError),
}

#[derive(Debug, thiserror::Error)]
pub enum StartWithoutPinError {
    #[error("the choice was already made")]
    AlreadyChosen,
    /// Without a PIN it would be erased. Only a reset may do that here.
    #[error("there is a saved list")]
    SavedListExists,
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    List(#[from] VaultError),
    #[error("not stored")]
    NotStored(#[source] io::Error),
}

/// The PIN is on.
#[derive(Debug)]
pub struct TurnedOn {
    /// `false`: the PIN may not survive a power cut.
    pub durable: bool,
    /// How saving the presets went. After a failure they are still in memory.
    pub saved: Result<SaveOutcome, SaveError>,
}

#[derive(Debug, thiserror::Error)]
pub enum TurnOnError {
    /// Open the presets first, so that they are the ones that get saved.
    #[error("the presets are not open")]
    NotOpen,
    #[error("another store holds the saved list")]
    OtherStore,
    #[error("a run is active")]
    RunActive,
    #[error("a list from before could not be removed")]
    OldList(#[source] VaultError),
    /// A saved list without a PIN is there. It is opened from a locked app.
    #[error("a saved list without a stored PIN is in the way")]
    ListWithoutPin,
    #[error(transparent)]
    Create(#[from] CreateError),
    /// A saved list without a PIN did not open with this one, so no PIN was
    /// stored.
    #[error("the saved list was refused")]
    Refused(#[source] OpenError),
}

/// The new PIN is the one that counts.
#[derive(Debug)]
pub struct PinChanged {
    /// `false`: something failed after the change. The next check of the PIN
    /// finishes the rest.
    pub finished: bool,
    pub erased: Erased,
    /// How saving what was still unsaved went. A failure keeps the new PIN.
    pub saved: Result<SaveOutcome, SaveError>,
}

/// The old PIN still counts, unless this is [`NotChanged::Undecided`].
#[derive(Debug, thiserror::Error)]
pub enum ChangePinError {
    #[error("the presets are not open")]
    NotOpen,
    #[error("a run is active")]
    RunActive,
    #[error("this is not the current PIN")]
    WrongPin,
    #[error(transparent)]
    Pin(#[from] CheckError),
    #[error(transparent)]
    NotChanged(#[from] NotChanged),
}

/// The PIN is still on and the saved list is as it was.
#[derive(Debug, thiserror::Error)]
pub enum TurnOffError {
    #[error("the presets are not open")]
    NotOpen,
    #[error("a run is active")]
    RunActive,
    #[error(transparent)]
    Pin(#[from] CheckError),
    #[error("the PIN cannot be removed")]
    NotStored(#[source] io::Error),
    /// The list to erase cannot be restored or read.
    #[error(transparent)]
    List(#[from] VaultError),
}

impl PresetStore {
    /// Open the presets after the app start. Slow by design.
    pub fn open(&self, authorized: Authorized, pin: Option<Pin>) -> Result<Opened, OpenError> {
        let writer = self.write();
        if matches!(self.state().access, Access::Memory | Access::Saved(_)) {
            return Err(OpenError::AlreadyOpen);
        }
        self.0.pins.confirm(&writer.held, &authorized)?;
        match self.0.pins.settled(&writer.held)? {
            Settled::NeverChosen => Err(CheckError::NotChosen.into()),
            Settled::ListWithoutPin => Err(CheckError::ListWithoutPin.into()),
            Settled::Off => {
                let erased = pin::erase_list_after_off(&self.0.dir, &self.0.vault);
                self.state().open(Access::Memory, Vec::new());
                Ok(Opened {
                    old_erased: pin::erase_old_hashes(&self.0.dir) && erased.unwrap_or(false),
                    upgrade: None,
                })
            }
            Settled::On(hash) => {
                if !self.owns_list() {
                    return Err(OpenError::OtherStore);
                }
                let pin = pin.ok_or(OpenError::PinRequired)?;
                // Without a saved list nothing else would notice a wrong PIN.
                if !pin::matches(&pin, &hash).map_err(CheckError::from)? {
                    return Err(OpenError::WrongPin);
                }
                self.open_list(&writer, Session { pin, hash })
            }
        }
    }

    fn open_list(&self, writer: &Writer, session: Session) -> Result<Opened, OpenError> {
        // Refused until it is open, so that no way out of here allows a save.
        self.state().access = Access::Refused;
        let old_erased = pin::erase_old_hashes(&self.0.dir) & self.0.vault.recover()?;
        let loaded = self.0.vault.load(&session.pin)?;
        Ok(self.take_over(writer, session, loaded, old_erased))
    }

    fn take_over(
        &self,
        writer: &Writer,
        session: Session,
        loaded: Decoded,
        old_erased: bool,
    ) -> Opened {
        {
            let mut state = self.state();
            state.open(Access::Saved(Arc::new(session)), loaded.presets);
            if loaded.upgraded {
                state.revision += 1;
            }
        }
        Opened {
            old_erased,
            upgrade: loaded.upgraded.then(|| self.save_latest(writer)),
        }
    }

    /// Try `pin` on a saved list that has no stored PIN. A wrong one counts and
    /// waits like a wrong PIN anywhere else.
    fn try_list(&self, writer: &Writer, pin: &Pin) -> Result<Decoded, OpenError> {
        let vault = &self.0.vault;
        if !vault.exists()? {
            vault.recover()?;
        }
        // No try is counted for a list that no PIN could open.
        vault.salt()?;
        self.0.pins.attempt(&writer.held, || match vault.load(pin) {
            Ok(list) => Ok(Some(list)),
            Err(VaultError::CannotDecrypt) => Ok(None),
            Err(error) => Err(OpenError::List(error)),
        })
    }

    /// Turn the PIN on for a saved list that has none: only the PIN that opens
    /// the list is stored.
    fn turn_on_for_list(&self, writer: &Writer, pin: Pin) -> Result<TurnedOn, TurnOnError> {
        let loaded = self.try_list(writer, &pin).map_err(TurnOnError::Refused)?;
        let created = self.0.pins.create(&writer.held, &pin)?;
        let session = Session {
            pin,
            hash: created.hash,
        };
        let old_erased =
            pin::erase_old_hashes(&self.0.dir) & self.0.vault.recover().unwrap_or(false);
        let opened = self.take_over(writer, session, loaded, old_erased);
        Ok(TurnedOn {
            durable: created.durable,
            saved: opened
                .upgrade
                .unwrap_or(Ok(SaveOutcome::Saved { old_erased })),
        })
    }

    /// The first choice of a new user: no PIN, presets in memory only.
    pub fn start_without_pin(&self, _: NoPinConfirmed) -> Result<(), StartWithoutPinError> {
        let _writer = self.write();
        match self.0.pins.protection()? {
            pin::Protection::NeverChosen => {}
            pin::Protection::ListWithoutPin => return Err(StartWithoutPinError::SavedListExists),
            pin::Protection::Off | pin::Protection::On => {
                return Err(StartWithoutPinError::AlreadyChosen)
            }
        }
        if self.0.vault.has_files()? {
            return Err(StartWithoutPinError::SavedListExists);
        }
        pin::store_off(&self.0.dir).map_err(StartWithoutPinError::NotStored)?;
        self.state().open(Access::Memory, Vec::new());
        Ok(())
    }

    /// Set a PIN, at the first start or later. Slow by design.
    ///
    /// Without a saved list the PIN is stored and then the presets in memory are
    /// saved. A saved list without a PIN is restored and opened first, and the
    /// PIN is stored only if it opens it. The way past it without that PIN is
    /// [`Self::reset`].
    pub fn turn_on(&self, pin: Pin) -> Result<TurnedOn, TurnOnError> {
        let _no_run = self
            .0
            .dir
            .claim_pin_change()
            .ok_or(TurnOnError::RunActive)?;
        let writer = self.write();
        if !self.owns_list() {
            return Err(TurnOnError::OtherStore);
        }
        let locked = match self.state().access {
            Access::Memory => false,
            Access::Locked => true,
            Access::Saved(_) => return Err(CreateError::AlreadySet.into()),
            Access::Refused => return Err(TurnOnError::NotOpen),
        };
        match self.0.pins.protection().map_err(CreateError::from)? {
            pin::Protection::On => return Err(CreateError::AlreadySet.into()),
            // Open the presets first: the PIN is off.
            pin::Protection::Off if locked => return Err(TurnOnError::NotOpen),
            pin::Protection::ListWithoutPin if locked => {
                return self.turn_on_for_list(&writer, pin)
            }
            pin::Protection::ListWithoutPin => return Err(TurnOnError::ListWithoutPin),
            pin::Protection::Off | pin::Protection::NeverChosen => {}
        }
        // What is left from before belongs to a PIN that is gone. The new PIN
        // would not open it, and the app would refuse to start.
        pin::erase_list_after_off(&self.0.dir, &self.0.vault).map_err(TurnOnError::OldList)?;

        let created = self.0.pins.create(&writer.held, &pin)?;
        {
            let mut state = self.state();
            state.access = Access::Saved(Arc::new(Session {
                pin,
                hash: created.hash,
            }));
            state.revision += 1;
        }
        Ok(TurnedOn {
            durable: created.durable,
            saved: self.save_latest(&writer),
        })
    }

    /// Encrypt the saved list with a new PIN and make that the one PIN. Slow by
    /// design. `core/pin/change.rs` has the order of the steps.
    pub fn change_pin(
        &self,
        authorized: Authorized,
        current: &Pin,
        new: Pin,
    ) -> Result<PinChanged, ChangePinError> {
        let _no_run = self
            .0
            .dir
            .claim_pin_change()
            .ok_or(ChangePinError::RunActive)?;
        let writer = self.write();
        if !matches!(self.state().access, Access::Saved(_)) {
            return Err(ChangePinError::NotOpen);
        }
        self.0.pins.confirm(&writer.held, &authorized)?;
        let Settled::On(old_hash) = self.0.pins.settled(&writer.held)? else {
            return Err(ChangePinError::NotOpen);
        };
        if !pin::matches(current, &old_hash).map_err(CheckError::from)? {
            return Err(ChangePinError::WrongPin);
        }

        let (presets, revision) = {
            let state = self.state();
            (state.presets.list.clone(), state.revision)
        };
        let vault = &self.0.vault;
        let changed = pin::change(&self.0.dir, vault, &old_hash, &new, || {
            vault.save(&presets, &new)
        })?;
        {
            let mut state = self.state();
            state.access = Access::Saved(Arc::new(Session {
                pin: new,
                hash: changed.hash,
            }));
            if changed.list_saved {
                state.saved = revision;
            }
        }
        Ok(PinChanged {
            finished: changed.finished,
            erased: Erased {
                saved_list: changed.old_list_erased,
                pin: changed.old_hash_erased,
            },
            saved: self.save_latest(&writer),
        })
    }

    /// Turn the PIN off. The presets stay in memory until the app closes, and
    /// their saved copy is erased.
    ///
    /// In this order: restore an unfinished save; store "off"; replace the hash
    /// by the record that names the saved list; erase that list; remove the
    /// record. Stopping before the record leaves the PIN on with its list.
    /// Stopping after it leaves a list that the next opening erases.
    pub fn turn_off(
        &self,
        authorized: Authorized,
        _: NoPinConfirmed,
    ) -> Result<Erased, TurnOffError> {
        let _no_run = self
            .0
            .dir
            .claim_pin_change()
            .ok_or(TurnOffError::RunActive)?;
        let writer = self.write();
        if !matches!(self.state().access, Access::Saved(_)) {
            return Err(TurnOffError::NotOpen);
        }
        self.0.pins.confirm(&writer.held, &authorized)?;
        let vault = &self.0.vault;
        if !vault.exists()? {
            vault.recover()?;
        }
        let list = vault.fingerprint()?;
        let pin = pin::turn_off(&self.0.dir, list.as_deref()).map_err(TurnOffError::NotStored)?;
        self.state().access = Access::Memory;
        let saved_list =
            pin::erase_list_after_off(&self.0.dir, &self.0.vault).unwrap_or_else(|error| {
                eprintln!("vault: the saved list is still there: {error}");
                false
            });
        Ok(Erased { saved_list, pin })
    }

    /// Erase the saved list and the PIN and start over, in any state. No file
    /// that a preset names is touched.
    pub fn reset(&self, by: ResetBy) -> Result<Erased, ResetError> {
        let _no_run = self.0.dir.claim_pin_change().ok_or(ResetError::RunActive)?;
        let writer = self.write();
        if !self.owns_list() {
            return Err(ResetError::OtherStore);
        }
        if let ResetBy::Pin(authorized) = by {
            self.0
                .pins
                .confirm(&writer.held, &authorized)
                .map_err(ResetError::Refused)?;
        }
        let result = pin::reset(&self.0.dir, &self.0.vault);
        if !matches!(result, Err(ResetError::SavedList(_))) {
            self.state().open(Access::Locked, Vec::new());
        }
        result
    }
}
