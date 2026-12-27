//! The PIN: what may be done without it, and the check that it was entered.

mod files;
mod secret;
mod state;

use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::DataDir;

pub use files::FileError;
pub use secret::{Pin, PinFormatError};
pub use state::Protection;

use state::Stored;

#[cfg(not(test))]
const COST: u32 = bcrypt::DEFAULT_COST;
/// Tests only, so that no build of the app can hash cheaply.
#[cfg(test)]
const COST: u32 = 4;

/// Held by whatever checks or sets a PIN, so that tries come one at a time.
static CHECK: Mutex<()> = Mutex::new(());

fn lock(mutex: &'static Mutex<()>) -> MutexGuard<'static, ()> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Proof that the user may do what needs the PIN. Only this module makes one,
/// and it cannot be copied, so it stands for one successful check.
#[derive(Debug)]
#[must_use]
pub struct Authorized(());

/// The result of creating a PIN.
#[derive(Debug)]
pub struct Created {
    pub authorized: Authorized,
    /// The PIN is in place but may not survive a power cut.
    pub durable: bool,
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

#[derive(Debug, Clone)]
pub struct PinStore {
    dir: DataDir,
}

impl PinStore {
    pub fn new(dir: DataDir) -> Self {
        Self { dir }
    }

    /// Whether the app asks for a PIN. An error counts as on: nothing is
    /// authorized while it lasts.
    pub fn protection(&self) -> Result<Protection, FileError> {
        state::read(&self.dir).map(|stored| stored.protection())
    }

    /// Set the first PIN, which turns protection on. Slow by design.
    pub fn create(&self, pin: &Pin) -> Result<Created, CreateError> {
        let _guard = lock(&CHECK);
        if matches!(state::read(&self.dir)?, Stored::On(_) | Stored::Changing) {
            return Err(CreateError::AlreadySet);
        }
        let hash = bcrypt::hash(pin.digits(), COST).map_err(|_| CreateError::Hash)?;
        // This one write turns protection on.
        let config = serde_json::json!({ "pin_hash": hash }).to_string();
        let durable = match files::write(&self.dir, files::PIN, &config) {
            Ok(()) => true,
            // A write can fail with the file already in place, and then the PIN
            // is set, whatever the error says.
            Err(error) => match state::read(&self.dir) {
                Ok(Stored::On(stored)) if stored == hash => false,
                _ => return Err(CreateError::NotStored(error)),
            },
        };
        // Only 0.7 still reads this beside a hash, so failing changes nothing.
        if let Err(error) = files::write(&self.dir, files::SWITCH, "1") {
            eprintln!("pin: cannot write {}: {error}", files::SWITCH);
        }
        Ok(Created {
            authorized: Authorized(()),
            durable,
        })
    }
}

#[cfg(test)]
mod tests;
