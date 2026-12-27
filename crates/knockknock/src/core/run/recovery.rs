//! Deletions an earlier start of the app left part way. Recovery runs once per
//! start and before any run. It removes what a record still vouches for; what
//! it cannot finish stays listed until the user discards the record.

use std::sync::{MutexGuard, PoisonError};

use knockknock_engine::shredder::errors::JournalError;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::policy::ProtectedLocations;
use knockknock_engine::shredder::recovery::{self, Recovered};

pub use knockknock_engine::shredder::recovery::{UnfinishedReason, UnfinishedRecord};

use super::{Runner, JOURNAL};
use crate::core::scan::{FailureReason, Protection};
use crate::core::settings::stored_protect_system_files;
use crate::core::LockError;

/// What is left of earlier deletions.
#[derive(Debug, PartialEq, Eq)]
pub struct Unfinished {
    /// Files recovery removed, given once. Nothing is known about their content,
    /// so they may be recoverable.
    pub removed: u64,
    /// A damaged journal is one record without a path.
    pub records: Vec<UnfinishedRecord>,
}

#[derive(Debug, thiserror::Error)]
pub enum UnfinishedError {
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error("the protected locations cannot be read")]
    Protection(FailureReason),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error("a run is active")]
    RunActive,
}

impl Runner {
    /// Finish what can be finished and list the rest. Call it once the app has
    /// started, off the interface thread: it reads and deletes files.
    pub fn unfinished(&self) -> Result<Unfinished, UnfinishedError> {
        self.0.dir.lock()?;
        let journal = self.journal();
        self.finish_recovery(&journal)
            .map_err(UnfinishedError::Protection)?;
        let mut recovered = self.recovered();
        let recovered = recovered.get_or_insert_with(Recovered::default);
        let records = self.listed(&journal, recovered)?;
        // Taken only once the whole answer is there, so it is not lost.
        Ok(Unfinished {
            removed: std::mem::take(&mut recovered.removed),
            records,
        })
    }

    /// Drop one listed record. No file it names is deleted. Gives the records
    /// that remain.
    pub fn discard_unfinished(&self, id: &str) -> Result<Vec<UnfinishedRecord>, UnfinishedError> {
        self.0.dir.lock()?;
        let journal = self.journal();
        self.finish_recovery(&journal)
            .map_err(UnfinishedError::Protection)?;
        let mut recovered = self.recovered();
        let recovered = recovered.get_or_insert_with(Recovered::default);
        {
            // Held for the write, so that no run begins while it is made.
            let state = self.state();
            if state.active.is_some() {
                return Err(UnfinishedError::RunActive);
            }
            recovery::discard(&journal, id)?;
        }
        self.listed(&journal, recovered)
    }

    /// Once per app start, before anything else is deleted. Whoever asks while
    /// it is under way waits for it.
    pub(super) fn finish_recovery(&self, journal: &JournalStore) -> Result<(), FailureReason> {
        let mut recovered = self.recovered();
        if recovered.is_none() {
            *recovered = Some(recovery::recover(journal, &self.protection()?));
        }
        Ok(())
    }

    pub(super) fn journal(&self) -> JournalStore {
        JournalStore::at(self.0.dir.path().join(JOURNAL))
    }

    fn listed(
        &self,
        journal: &JournalStore,
        recovered: &Recovered,
    ) -> Result<Vec<UnfinishedRecord>, UnfinishedError> {
        let protection = self.protection().map_err(UnfinishedError::Protection)?;
        Ok(recovery::unfinished(journal, &protection, recovered)?)
    }

    pub(super) fn recovered(&self) -> MutexGuard<'_, Option<Recovered>> {
        self.0
            .recovery
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn protection(&self) -> Result<Protection, FailureReason> {
        Ok(Protection {
            locations: ProtectedLocations::detect().map_err(|error| error.failure_reason())?,
            protect_system_files: stored_protect_system_files(&self.0.dir),
        })
    }
}
