//! Free-space cleanup (TRIM), the last thing a run does, and only with consent.
//!
//! The engine opens an administrator prompt for it, so the call is injected.
//! It takes no deletion result and returns none: nothing here can change what a
//! deletion reported.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::Sender;

use knockknock_engine::cleanup::{run_cleanup, store_run, CleanupRequest, RunRecord};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::cleanup_run;
use knockknock_engine::shredder::root_execution::types::BatchRootResult;

pub use knockknock_engine::cleanup::{CleanupStatus, CleanupStepDto};

use super::RunEvent;

/// What the user agreed to beyond the deletion, in this confirmation. No stored
/// setting fills it, and each counts only if the review offered it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Consents {
    pub free_space_cleanup: bool,
    /// Delete what needs administrator rights with them.
    pub admin_rights: bool,
}

/// What became of the free-space cleanup of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cleanup {
    /// Not agreed to, or the review did not offer it.
    NotRequested,
    /// A Stop came first, so nothing was trimmed.
    Stopped,
    /// Nothing was recorded that a drive here can be trimmed for.
    NoDrive,
    /// One entry for each volume, as the engine reports it.
    Steps(Vec<CleanupStepDto>),
    /// It broke off without a report.
    Broke,
}

pub(super) type Clean =
    Box<dyn Fn(Vec<RunRecord>, CleanupRequest) -> Vec<CleanupStepDto> + Send + Sync>;

/// The engine gets the records only now, so that nothing that happens during the
/// deletion, such as a new review, can drop them. It blocks while an
/// administrator prompt is open.
pub(super) fn system() -> Clean {
    Box::new(|records, request| {
        records.into_iter().for_each(store_run);
        run_cleanup(request)
    })
}

/// What the deletions of one run removed.
#[derive(Default)]
pub(super) struct Removed {
    pub run_ids: Vec<String>,
    /// Those of `run_ids` that have a record. The engine refuses a request
    /// that names any other.
    records: Vec<(String, RunRecord)>,
}

impl Removed {
    pub fn add(&mut self, batch: &BatchRootResult) {
        // Without a cleanup record only the free-space offer is lost.
        if let Ok(record) = catch_unwind(AssertUnwindSafe(|| cleanup_run(batch))) {
            self.records.push((batch.run_id.clone(), record));
        }
        self.run_ids.push(batch.run_id.clone());
    }

    /// Call it after the last deletion. The engine itself looks for a Stop
    /// before each volume.
    pub fn trim(
        self,
        clean: &Clean,
        consented: bool,
        cancel: &CancellationToken,
        events: &Sender<RunEvent>,
    ) -> (Vec<String>, Cleanup) {
        let outcome = if !consented {
            Cleanup::NotRequested
        } else if cancel.is_cancelled() {
            Cleanup::Stopped
        } else if self.records.is_empty() {
            Cleanup::NoDrive
        } else {
            let (run_ids, records) = self.records.into_iter().unzip();
            let _ = events.send(RunEvent::CleaningUp);
            match catch_unwind(AssertUnwindSafe(|| {
                clean(records, CleanupRequest { run_ids })
            })) {
                Ok(steps) if steps.is_empty() => Cleanup::NoDrive,
                Ok(steps) => Cleanup::Steps(steps),
                Err(_) => Cleanup::Broke,
            }
        };
        (self.run_ids, outcome)
    }
}
