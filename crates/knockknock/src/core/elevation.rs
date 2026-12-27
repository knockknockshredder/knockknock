//! "Retry as admin": starts this program once more through the Windows
//! administrator prompt and lets this copy end.
//!
//! The new copy gets one fixed argument and nothing else: no result, selection,
//! PIN or consent. It asks for the PIN as at any start and deletes nothing
//! without a new review.
//!
//! This copy keeps the lock on the data folder until its process ends, so no two
//! copies ever work there: the new one waits for it, and after a declined prompt
//! there is nothing to take back.

#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use std::io;
use std::path::Path;

use super::run::{End, RootStatus, Runner};
use super::scan::FailureReason;
use super::vault::{RestartHoldError, SaveError, SaveOutcome};

/// Tells the new copy to wait for this one to end. It carries nothing, and all
/// that anyone else gains by passing it is that wait.
pub(super) const RESTARTED: &str = "--restarted-as-admin";

/// Built by a view only after the user has confirmed that the presets, which are
/// only in memory, are gone after the restart.
#[derive(Debug)]
pub struct PresetsLostConfirmed;

/// Why the restart is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// Only Windows has it.
    NotSupported,
    AlreadyElevated,
    /// No item of the run failed with permission denied.
    NothingDenied,
}

/// The new copy was started. Quit the app now: until the process ends, this copy
/// saves, deletes and recovers nothing.
#[derive(Debug, Clone, Copy)]
pub struct Started {
    /// How saving the presets went before the prompt.
    pub saved: Option<SaveOutcome>,
}

/// Nothing was started, and the app goes on.
#[derive(Debug, thiserror::Error)]
pub enum RestartError {
    #[error("not offered: {0:?}")]
    Unavailable(Unavailable),
    #[error("a run is active")]
    RunActive,
    /// A prompt is open, or a new copy was already started.
    #[error("a restart is under way")]
    Underway,
    #[error("the path of this program cannot be read")]
    Program(#[source] io::Error),
    #[error("the presets could not be saved")]
    Save(#[from] SaveError),
    #[error("the presets would be lost")]
    PresetsNotConfirmed,
    #[error("the administrator prompt was declined")]
    Declined,
    /// Technical text, not interface copy.
    #[error("cannot start with admin rights: {0}")]
    Failed(String),
}

impl From<RestartHoldError> for RestartError {
    fn from(error: RestartHoldError) -> Self {
        match error {
            RestartHoldError::Save(error) => Self::Save(error),
            RestartHoldError::WouldLose => Self::PresetsNotConfirmed,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum Answer {
    Started,
    Declined,
    Failed(String),
}

/// The operating system, so that no test opens a prompt.
pub(super) trait System: Send + Sync {
    /// Whether this copy has admin rights; `None` where the app cannot restart
    /// itself with them.
    fn elevated(&self) -> Option<bool>;

    /// Blocks while the prompt is open.
    fn run_as_admin(&self, program: &Path, argument: &str) -> Answer;
}

#[cfg(not(windows))]
struct Unsupported;

#[cfg(not(windows))]
impl System for Unsupported {
    fn elevated(&self) -> Option<bool> {
        None
    }

    fn run_as_admin(&self, _: &Path, _: &str) -> Answer {
        Answer::Failed("not supported".to_string())
    }
}

pub struct Elevation {
    runner: Runner,
    system: Box<dyn System>,
}

impl Elevation {
    pub fn new(runner: Runner) -> Self {
        #[cfg(windows)]
        let system = Box::new(windows::Windows);
        #[cfg(not(windows))]
        let system = Box::new(Unsupported);
        Self::with(runner, system)
    }

    pub(super) fn with(runner: Runner, system: Box<dyn System>) -> Self {
        Self { runner, system }
    }

    /// Whether to offer the restart, for the `end` of a finished run.
    pub fn offer(&self, end: &End) -> Result<(), Unavailable> {
        match self.system.elevated() {
            None => return Err(Unavailable::NotSupported),
            Some(true) => return Err(Unavailable::AlreadyElevated),
            Some(false) => {}
        }
        let (End::Reported { items, .. } | End::Broke { items, .. }) = end;
        let denied = items.iter().any(|item| {
            item.status == RootStatus::Failed
                && item
                    .failures
                    .iter()
                    .any(|failure| failure.reason == FailureReason::PermissionDenied)
        });
        denied.then_some(()).ok_or(Unavailable::NothingDenied)
    }

    /// Whether [`Self::restart`] needs [`PresetsLostConfirmed`].
    pub fn would_lose_presets(&self) -> bool {
        self.runner.presets().would_be_lost()
    }

    /// Only on the user's explicit request. It blocks while the prompt is open:
    /// call it off the interface thread.
    pub fn restart(
        &self,
        end: &End,
        lost: Option<PresetsLostConfirmed>,
    ) -> Result<Started, RestartError> {
        self.offer(end).map_err(RestartError::Unavailable)?;
        let program = std::env::current_exe().map_err(RestartError::Program)?;
        // Each guard gives way again on every return but the last.
        let restart = self.runner.hold_for_restart()?;
        let (_presets, saved) = self.runner.presets().hold_for_restart(lost.is_some())?;
        match self.system.run_as_admin(&program, RESTARTED) {
            Answer::Started => {
                // Before the presets are let go, so that nothing gets in between.
                restart.leave();
                Ok(Started { saved })
            }
            Answer::Declined => Err(RestartError::Declined),
            Answer::Failed(why) => Err(RestartError::Failed(why)),
        }
    }
}
