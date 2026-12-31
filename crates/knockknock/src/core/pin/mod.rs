//! The PIN: what may be done without it, and the check that it was entered.

mod attempts;
mod change;
mod files;
mod removal;
mod secret;
mod state;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt, io};

use super::vault::VaultError;
use super::DataDir;

pub(super) use change::change;
pub use change::NotChanged;
pub use files::FileError;
pub(super) use removal::{erase_list_after_off, erase_old_hashes, reset, store_off, turn_off};
pub use removal::{Erased, ForgotPinConfirmed, NoPinConfirmed, ResetBy, ResetError};
pub use secret::{Pin, PinFormatError};
pub use state::Protection;

use state::Stored;

#[cfg(not(test))]
const COST: u32 = bcrypt::DEFAULT_COST;
/// Tests only, so that no build of the app can hash cheaply.
#[cfg(test)]
const COST: u32 = 4;

/// Held by whatever checks or sets a PIN or writes the saved list, so that tries
/// come one at a time and nothing settles a PIN change that is still running.
static CHECK: Mutex<()> = Mutex::new(());

pub(super) struct Exclusive(
    #[expect(dead_code, reason = "held, not read")] MutexGuard<'static, ()>,
);

pub(super) fn exclusive() -> Exclusive {
    Exclusive(lock(&CHECK))
}

fn lock(mutex: &'static Mutex<()>) -> MutexGuard<'static, ()> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Proof that the user may do what needs the PIN. Only this module makes one,
/// and it cannot be copied, so it stands for one successful check. It holds
/// only for the data folder and the stored PIN it was granted for.
#[must_use]
pub struct Authorized {
    dir: PathBuf,
    /// The hash of the PIN that was checked; `None` if the PIN was off.
    hash: Option<String>,
}

impl fmt::Debug for Authorized {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Authorized").finish_non_exhaustive()
    }
}

/// The result of creating a PIN.
#[derive(Debug)]
pub(super) struct Created {
    pub hash: String,
    /// `false`: the PIN is in place but may not survive a power cut.
    pub durable: bool,
}

/// The stored state with any interrupted PIN change finished.
pub(super) enum Settled {
    NeverChosen,
    Off,
    ListWithoutPin,
    /// The hash of the one PIN.
    On(String),
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("a PIN is already set")]
    AlreadySet,
    #[error(transparent)]
    File(#[from] FileError),
    #[error("not stored")]
    NotStored(#[source] io::Error),
    #[error("cannot hash the PIN")]
    Hash,
}

/// What a wrong PIN leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterWrong {
    TriesLeft(u32),
    Wait(Duration),
}

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error("no PIN has been chosen yet")]
    NotChosen,
    #[error("the PIN is needed")]
    PinRequired,
    /// There is a saved list and no PIN is stored for it.
    #[error("a saved list has no stored PIN")]
    ListWithoutPin,
    /// The [`Authorized`] is for another data folder or an earlier PIN.
    #[error("the PIN check no longer holds")]
    Outdated,
    #[error("wrong PIN")]
    Wrong(AfterWrong),
    /// Refused without checking or counting.
    #[error("waiting")]
    Waiting(Duration),
    /// An interrupted PIN change cannot be finished, because the saved list
    /// cannot be read. Until then no PIN is accepted.
    #[error("a PIN change is unfinished")]
    ChangeUnfinished(#[source] VaultError),
    #[error(transparent)]
    File(#[from] FileError),
    #[error("not stored")]
    NotStored(#[source] io::Error),
}

/// Seconds since 1970.
type Clock = fn() -> u64;

#[derive(Debug, Clone)]
pub struct PinStore {
    dir: DataDir,
    clock: Clock,
}

impl PinStore {
    pub fn new(dir: DataDir) -> Self {
        Self {
            dir,
            clock: system_time,
        }
    }

    #[cfg(test)]
    fn with_clock(dir: DataDir, clock: Clock) -> Self {
        Self { dir, clock }
    }

    /// The one gate for whatever needs the PIN. With the PIN off it is granted
    /// without one. Checking a PIN is slow by design.
    pub fn authorize(&self, pin: Option<&Pin>) -> Result<Authorized, CheckError> {
        let held = exclusive();
        match state::read(&self.dir)?.protection() {
            Protection::NeverChosen => return Err(CheckError::NotChosen),
            Protection::Off => return Ok(self.grant(None)),
            Protection::ListWithoutPin => return Err(CheckError::ListWithoutPin),
            Protection::On => {}
        }
        let pin = pin.ok_or(CheckError::PinRequired)?;
        if let Some(wait) = self.remaining_wait()? {
            return Err(CheckError::Waiting(wait));
        }
        let Settled::On(hash) = self.settled(&held)? else {
            return Err(CheckError::NotChosen);
        };
        self.attempt(&held, || {
            Ok::<_, CheckError>(matches(pin, &hash)?.then(|| self.grant(Some(hash.clone()))))
        })
    }

    /// Ask once more for the PIN that `granted` was given for, whatever is
    /// stored now; none if protection was off then. A wrong one counts and waits
    /// as anywhere.
    pub(in crate::core) fn check_again(
        &self,
        granted: &Authorized,
        pin: Option<&Pin>,
    ) -> Result<(), CheckError> {
        let Some(hash) = &granted.hash else {
            return Ok(());
        };
        let pin = pin.ok_or(CheckError::PinRequired)?;
        let held = exclusive();
        self.attempt(&held, || {
            Ok::<_, CheckError>(matches(pin, hash)?.then_some(()))
        })
    }

    fn grant(&self, hash: Option<String>) -> Authorized {
        Authorized {
            dir: self.dir.path().to_path_buf(),
            hash,
        }
    }

    /// Whether `authorized` was granted for this folder and for what is stored
    /// now. Whatever takes one asks this before it acts.
    pub(in crate::core) fn confirm(
        &self,
        held: &Exclusive,
        authorized: &Authorized,
    ) -> Result<(), CheckError> {
        if authorized.dir != self.dir.path() {
            return Err(CheckError::Outdated);
        }
        match (&authorized.hash, self.settled(held)?) {
            (None, Settled::Off) => Ok(()),
            (Some(granted), Settled::On(stored)) if *granted == stored => Ok(()),
            _ => Err(CheckError::Outdated),
        }
    }

    /// One counted try at what only the right PIN does, refused during a wait.
    /// `check` returns `None` for a wrong PIN.
    pub(in crate::core) fn attempt<T, E: From<CheckError>>(
        &self,
        _: &Exclusive,
        check: impl FnOnce() -> Result<Option<T>, E>,
    ) -> Result<T, E> {
        if let Some(wait) = self.remaining_wait()? {
            return Err(CheckError::Waiting(wait).into());
        }
        let if_wrong = attempts::count(&self.dir, (self.clock)())?;
        let Some(found) = check()? else {
            return Err(CheckError::Wrong(if_wrong).into());
        };
        attempts::reset(&self.dir).map_err(CheckError::NotStored)?;
        Ok(found)
    }

    /// The stored state, after finishing an interrupted PIN change.
    pub(super) fn settled(&self, _: &Exclusive) -> Result<Settled, CheckError> {
        Ok(match state::read(&self.dir)? {
            Stored::NeverChosen => Settled::NeverChosen,
            Stored::Off => Settled::Off,
            Stored::ListWithoutPin => Settled::ListWithoutPin,
            Stored::On(hash) => Settled::On(hash),
            Stored::Changing(record) => Settled::On(change::settle(&self.dir, record)?),
        })
    }

    /// How long tries are still refused, for a countdown.
    pub fn remaining_wait(&self) -> Result<Option<Duration>, CheckError> {
        attempts::waiting(&self.dir, (self.clock)())
    }

    /// Whether the app asks for a PIN. An error counts as on: nothing is
    /// authorized while it lasts.
    pub fn protection(&self) -> Result<Protection, FileError> {
        state::read(&self.dir).map(|stored| stored.protection())
    }

    /// Set the first PIN, which turns protection on. Slow by design.
    pub(super) fn create(&self, _: &Exclusive, pin: &Pin) -> Result<Created, CreateError> {
        if self.protection()? == Protection::On {
            return Err(CreateError::AlreadySet);
        }
        // With no PIN there is nothing to have guessed at. This comes first, so
        // that the new PIN never starts under an old wait.
        attempts::reset(&self.dir).map_err(CreateError::NotStored)?;
        let hash = hash(pin).ok_or(CreateError::Hash)?;
        // This one write turns protection on.
        let durable = match files::write(&self.dir, files::PIN, &change::alone(&hash)) {
            Ok(()) => true,
            // A write can fail with the file already in place, and then the PIN
            // is set, whatever the error says.
            Err(_) if is_stored(&self.dir, &hash) => false,
            Err(error) => return Err(CreateError::NotStored(error)),
        };
        // Only 0.7 still reads this beside a hash, so failing changes nothing.
        if let Err(error) = files::write(&self.dir, files::SWITCH, "1") {
            eprintln!("pin: cannot write {}: {error}", files::SWITCH);
        }
        Ok(Created { hash, durable })
    }
}

fn hash(pin: &Pin) -> Option<String> {
    bcrypt::hash(pin.digits(), COST).ok()
}

/// Without counting: for a PIN whose holder already has an [`Authorized`].
pub(super) fn matches(pin: &Pin, hash: &str) -> Result<bool, FileError> {
    bcrypt::verify(pin.digits(), hash).map_err(|_| FileError::Damaged(files::PIN))
}

fn is_stored(dir: &DataDir, hash: &str) -> bool {
    matches!(state::read(dir), Ok(Stored::On(stored)) if stored == hash)
}

fn system_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests;
