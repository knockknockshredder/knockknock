//! The presets in memory and their saved copy.
//!
//! An edit changes the memory at once and counts as one revision. Saving is
//! slow, runs off the interface thread and always writes the latest revision.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::file::VaultFile;
use super::payload::{Item, Preset, PresetId};
use super::presets::{is_same, EditError, Presets};
use super::VaultError;
use crate::core::pin::{self, CheckError, Exclusive, Pin, PinStore, Settled};
use crate::core::DataDir;

/// What happens to the presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Not opened yet.
    Locked,
    /// The PIN is off: nothing is written, and closing the app loses them.
    MemoryOnly,
    /// Every change is to be saved, encrypted with the PIN.
    Saved,
    /// The saved list could not be opened. Nothing overwrites it; it can be
    /// opened again, or the app reset.
    Refused,
}

/// The presets are as safe as the mode allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved {
        /// `false`: parts of an older list may remain on the drive.
        old_erased: bool,
    },
    MemoryOnly,
}

/// The change stays in memory and the next save includes it.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("the presets are not open")]
    NotOpen,
    /// The stored PIN is not the one the presets were opened with, so saving
    /// would make a list that the PIN does not open.
    #[error("the stored PIN is another one")]
    OtherPin,
    #[error(transparent)]
    Pin(#[from] CheckError),
    #[error(transparent)]
    List(#[from] VaultError),
}

/// A change that is only in memory until [`Unsaved::save`] has run. Any later
/// save includes it too.
#[must_use = "the change is only in memory until it is saved"]
pub struct Unsaved(PresetStore);

impl Unsaved {
    /// Slow by design: call it off the interface thread.
    pub fn save(self) -> Result<SaveOutcome, SaveError> {
        self.0.flush()
    }
}

/// The list as a restart found it, kept that way.
pub(in crate::core) struct RestartHold<'a> {
    _writer: Writer<'a>,
}

#[derive(Debug, thiserror::Error)]
pub(in crate::core) enum RestartHoldError {
    #[error(transparent)]
    Save(#[from] SaveError),
    #[error("the presets would be lost")]
    WouldLose,
}

/// The PIN that encrypts the list, and its stored hash.
pub(super) struct Session {
    pub pin: Pin,
    pub hash: String,
}

pub(super) enum Access {
    Locked,
    Refused,
    Memory,
    Saved(Arc<Session>),
}

pub(super) struct State {
    pub access: Access,
    pub presets: Presets,
    pub revision: u64,
    /// How often the presets were replaced as a whole.
    pub opened: u64,
    /// The latest revision that is saved.
    pub saved: u64,
}

impl State {
    /// Take over what was read from the saved list.
    pub fn open(&mut self, access: Access, presets: Vec<Preset>) {
        self.access = access;
        self.presets = Presets {
            list: presets,
            removed: Vec::new(),
        };
        self.opened += 1;
        self.saved = self.revision;
    }
}

pub(super) struct Shared {
    pub dir: DataDir,
    pub pins: PinStore,
    pub vault: VaultFile,
    writer: Mutex<()>,
    state: Mutex<State>,
    /// Names this store to [`DataDir::claim_list`].
    owner: Arc<()>,
}

/// Held by whatever writes the list or changes the PIN, for its whole run.
pub(super) struct Writer<'a> {
    /// Dropped before the wider lock.
    pub held: Exclusive,
    _writer: MutexGuard<'a, ()>,
}

/// A moment in the life of the open presets.
#[derive(Debug, Clone, Copy)]
pub(in crate::core) struct Mark {
    opened: u64,
    removed: usize,
}

pub(in crate::core) struct Since {
    presets: Vec<Preset>,
    removed: Vec<(PresetId, Item)>,
}

impl Since {
    /// Whether the preset holds exactly this item and it was never taken out in
    /// between.
    pub fn still_holds(&self, preset: &PresetId, item: &Item) -> bool {
        self.presets
            .iter()
            .any(|now| now.id == *preset && now.items.contains(item))
            && !self
                .removed
                .iter()
                .any(|(from, gone)| from == preset && is_same(gone, item))
    }
}

/// One per app; clones share the same presets.
#[derive(Clone)]
pub struct PresetStore(pub(super) Arc<Shared>);

impl PresetStore {
    pub fn new(dir: DataDir) -> Self {
        Self(Arc::new(Shared {
            pins: PinStore::new(dir.clone()),
            vault: VaultFile::new(&dir),
            dir,
            writer: Mutex::new(()),
            state: Mutex::new(State {
                access: Access::Locked,
                presets: Presets::default(),
                revision: 0,
                saved: 0,
                opened: 0,
            }),
            owner: Arc::default(),
        }))
    }

    /// Whether this is the one store that may write or erase the saved list of
    /// its data folder.
    pub(super) fn owns_list(&self) -> bool {
        self.0.dir.claim_list(&self.0.owner)
    }

    pub fn mode(&self) -> Mode {
        match self.state().access {
            Access::Locked => Mode::Locked,
            Access::Refused => Mode::Refused,
            Access::Memory => Mode::MemoryOnly,
            Access::Saved(_) => Mode::Saved,
        }
    }

    pub fn presets(&self) -> Vec<Preset> {
        self.state().presets.list.clone()
    }

    /// Whether a change waits to be saved. Never so without a PIN.
    pub fn has_unsaved(&self) -> bool {
        let state = self.state();
        matches!(state.access, Access::Saved(_)) && state.saved != state.revision
    }

    /// The open presets as they are now, or `None` when they are not open.
    pub(in crate::core) fn snapshot(&self) -> Option<(Vec<Preset>, Mark)> {
        let state = self.state();
        matches!(state.access, Access::Memory | Access::Saved(_)).then(|| {
            let mark = Mark {
                opened: state.opened,
                removed: state.presets.removed.len(),
            };
            (state.presets.list.clone(), mark)
        })
    }

    /// The presets now and what was taken out of them since `mark`. `None` when
    /// they are not open, or were opened or reset since.
    pub(in crate::core) fn since(&self, mark: Mark) -> Option<Since> {
        let state = self.state();
        let open = matches!(state.access, Access::Memory | Access::Saved(_));
        (open && state.opened == mark.opened).then(|| Since {
            presets: state.presets.list.clone(),
            removed: state.presets.removed[mark.removed..].to_vec(),
        })
    }

    pub fn create(&self, name: &str) -> Result<(PresetId, Unsaved), EditError> {
        self.edit(|presets| presets.create(name))
    }

    pub fn rename(&self, id: &PresetId, name: &str) -> Result<Unsaved, EditError> {
        self.edit(|presets| presets.rename(id, name)).map(|e| e.1)
    }

    /// Forgets the preset. The files in it are not touched.
    pub fn remove(&self, id: &PresetId) -> Result<Unsaved, EditError> {
        self.edit(|presets| presets.remove(id)).map(|e| e.1)
    }

    pub fn add(&self, id: &PresetId, items: Vec<Item>) -> Result<Unsaved, EditError> {
        self.edit(|presets| presets.add(id, items)).map(|e| e.1)
    }

    /// Takes items out of the preset. The files themselves are not touched.
    pub fn remove_items(&self, id: &PresetId, items: &[Item]) -> Result<Unsaved, EditError> {
        self.edit(|presets| presets.remove_items(id, items))
            .map(|e| e.1)
    }

    fn edit<T>(
        &self,
        change: impl FnOnce(&mut Presets) -> Result<T, EditError>,
    ) -> Result<(T, Unsaved), EditError> {
        let mut state = self.state();
        // Asked under the lock of the state: what a restart saves or counts as
        // lost holds every edit that got in.
        if self.0.dir.is_restarting() {
            return Err(EditError::Restarting);
        }
        if !matches!(state.access, Access::Memory | Access::Saved(_)) {
            return Err(EditError::NotOpen);
        }
        let result = change(&mut state.presets)?;
        state.revision += 1;
        Ok((result, Unsaved(self.clone())))
    }

    /// Whether a restart loses presets: without a PIN they are only in memory.
    pub(in crate::core) fn would_be_lost(&self) -> bool {
        let state = self.state();
        matches!(state.access, Access::Memory) && !state.presets.list.is_empty()
    }

    /// Saves what is open, and keeps anything from saving or from changing the
    /// protection until the result is dropped. Edits are refused already.
    /// Without a saved list there is nothing to save and nothing to report.
    pub(in crate::core) fn hold_for_restart(
        &self,
        loss_confirmed: bool,
    ) -> Result<(RestartHold<'_>, Option<SaveOutcome>), RestartHoldError> {
        let writer = self.write();
        let saved = match self.mode() {
            Mode::Saved => Some(self.save_latest(&writer)?),
            Mode::MemoryOnly if !loss_confirmed && self.would_be_lost() => {
                return Err(RestartHoldError::WouldLose)
            }
            Mode::MemoryOnly | Mode::Locked | Mode::Refused => None,
        };
        Ok((RestartHold { _writer: writer }, saved))
    }

    /// Returns once every change made before the call is saved, or fails. Slow
    /// by design: call it off the interface thread.
    pub fn flush(&self) -> Result<SaveOutcome, SaveError> {
        self.save_latest(&self.write())
    }

    /// What is written is read only here, with the writer's lock held, so an
    /// older state can never follow a newer one.
    pub(super) fn save_latest(&self, writer: &Writer) -> Result<SaveOutcome, SaveError> {
        let (session, presets, revision) = {
            let state = self.state();
            let session = match &state.access {
                Access::Saved(session) => session.clone(),
                Access::Memory => return Ok(SaveOutcome::MemoryOnly),
                Access::Locked | Access::Refused => return Err(SaveError::NotOpen),
            };
            if state.saved == state.revision {
                return Ok(SaveOutcome::Saved { old_erased: true });
            }
            (session, state.presets.list.clone(), state.revision)
        };
        // An interrupted PIN change is finished first: a save gives the list a
        // new salt, which the settling relies on.
        match self.0.pins.settled(&writer.held)? {
            Settled::On(hash) if hash == session.hash => {}
            _ => return Err(SaveError::OtherPin),
        }
        let old_erased = self.0.vault.save(&presets, &session.pin)?;
        self.state().saved = revision;
        Ok(SaveOutcome::Saved { old_erased })
    }

    pub(super) fn write(&self) -> Writer<'_> {
        let writer = self.0.writer.lock().unwrap_or_else(PoisonError::into_inner);
        Writer {
            held: pin::exclusive(),
            _writer: writer,
        }
    }

    pub(super) fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
