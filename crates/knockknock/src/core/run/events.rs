//! What a run tells the interface, and how the engine's reports become that.
//!
//! Paths are the real ones. How they are shown is the interface's choice, and
//! nothing here writes them anywhere.

use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::types::ShredResult;
use knockknock_engine::shredder::{FileStep, ProgressReporter};

pub use knockknock_engine::shredder::root_execution::types::{
    FileFailureDto, ReasonCountDto, RootResultDto, RootStatus,
};
pub use knockknock_engine::shredder::types::{FileOutcome, RecoverableReason, WriteCheckOutcome};

use super::{Cleanup, ListUpdate, Totals};
pub use crate::core::admin_helper::StartError as NoAdminRights;
use crate::core::review::{LeftOut, Retry};
use crate::core::scan::{EntryName, FailureReason};

/// Byte progress is shown about ten times a second.
const PROGRESS_GAP: Duration = Duration::from_millis(100);

/// What the engine is starting to do to one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Overwriting { size: u64 },
    Checking { size: u64, sample: bool },
    Renaming,
    Removing,
}

/// In the order things happen. Only `Progress` is ever thinned out.
#[derive(Debug)]
pub enum RunEvent {
    /// The first event.
    Started {
        files: usize,
        folders: usize,
        profiles: usize,
        /// Entries of the bins.
        trash: usize,
        /// The run includes the clipboard, which the receiver has to empty now.
        clipboard: bool,
    },
    Step {
        path: Arc<Path>,
        step: Step,
    },
    /// Bytes of the pass that is being written.
    Progress {
        path: Arc<Path>,
        pass: u32,
        passes: u32,
        done: u64,
        total: u64,
    },
    /// Technical text from the engine for the log.
    Warning {
        path: Arc<Path>,
        detail: String,
    },
    /// The final result of one file.
    File {
        path: Arc<Path>,
        outcome: FileOutcome,
        recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    },
    /// The result of one selected item. The engine gives those of files and
    /// folders only when their whole deletion is over; a browser profile's
    /// follows as soon as that profile is done.
    Item(Box<RootResultDto>),
    /// An administrator prompt may be open. Nothing is deleted until it is
    /// answered.
    WaitingForPermission,
    /// The helper was not started, or took no request: what needs the rights is
    /// left to the normal run.
    WithoutAdminRights(NoAdminRights),
    /// The helper runs with administrator rights and took the request.
    AdminRightsGiven,
    /// The helper is done. Only what it confirmed is counted; the rest is
    /// among the results like any other failure.
    DeletedWithAdminRights {
        files: u64,
        folders: u64,
    },
    /// A Stop was accepted.
    Stopping,
    /// The deletion is over and the free-space cleanup begins. An
    /// administrator prompt may be waiting.
    CleaningUp,
    /// The last event, sent exactly once after `Started`.
    Finished(Box<Finished>),
}

#[derive(Debug)]
pub struct Finished {
    pub end: End,
    /// A Stop was accepted while the run was deleting.
    pub stopped: bool,
    /// What the review held and the run did not take.
    pub left_out: Vec<LeftOut>,
    /// The entries of the Trash not known to be gone for good: not deleted, or
    /// perhaps recoverable. The Trash itself is one item of `end`.
    pub trash: Vec<TrashEntry>,
    /// Apart from `end`: it never changes a deletion result.
    pub cleanup: Cleanup,
    /// What left the presets. Apart from `end` as well.
    pub list: ListUpdate,
    /// `None` when counting broke off; `end` still holds what is known.
    pub totals: Option<Totals>,
    /// A new review of what is not known to be deleted.
    pub retry: Option<Retry>,
}

/// The results of files, folders and browser profiles, told apart by their
/// target ids. Items are listed not deleted first, then may be recoverable,
/// then overwritten.
#[derive(Debug)]
pub enum End {
    Reported {
        /// What free-space cleanup knows the deletions of this run by.
        run_ids: Vec<String>,
        items: Vec<RootResultDto>,
    },
    /// Part of the deletion broke off without a report. Nothing is known about
    /// the `unknown` ones: any of them may be partly overwritten, gone or
    /// untouched. What `items` says of the others holds.
    Broke {
        run_ids: Vec<String>,
        items: Vec<RootResultDto>,
        unknown: Vec<UnknownItem>,
    },
}

/// One entry of the Trash, with its status and reasons.
#[derive(Debug, Clone)]
pub struct TrashEntry {
    /// `None` when it was no longer listed, and for a name list of a bin.
    pub name: Option<EntryName>,
    pub left: TrashLeft,
    /// The engine's result. Its paths are those in the bin.
    pub result: RootResultDto,
}

/// What of an entry is not gone for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashLeft {
    /// Its content: not deleted, or perhaps recoverable.
    Content,
    /// The content is gone. A record that holds the deleted name is not, so a
    /// new review of the Trash does not find the entry again.
    Record,
}

/// The `path` of the Trash is empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownItem {
    pub target_id: String,
    pub path: String,
}

/// The file the engine is writing.
#[derive(Default)]
struct Current {
    path: Option<Arc<Path>>,
    pass: u32,
    passes: u32,
    last_progress: Option<Instant>,
}

/// Turns the engine's reports into events. Sending never blocks, and a closed
/// receiver is ignored: the run does not depend on anyone listening.
///
/// The channel has no limit, so that no result is ever dropped. Byte progress
/// is bounded by time. What is left grows with the number of files, a few small
/// events each, as the engine's own results do.
pub(super) struct Reporter {
    events: Sender<RunEvent>,
    current: Mutex<Current>,
}

impl Reporter {
    pub fn new(events: Sender<RunEvent>) -> Self {
        Self {
            events,
            current: Mutex::default(),
        }
    }

    fn current(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One allocation for the events of a file that follow each other.
    fn path(&self, path: &Path) -> Arc<Path> {
        match &self.current().path {
            Some(current) if **current == *path => current.clone(),
            _ => path.into(),
        }
    }

    fn send(&self, event: RunEvent) {
        let _ = self.events.send(event);
    }
}

impl ProgressReporter for Reporter {
    fn on_file_start(&self, path: &Path, _file_size: u64) {
        let path = path.into();
        self.current().path = Some(path);
    }

    fn on_step(&self, path: &Path, step: FileStep<'_>) {
        let step = match step {
            FileStep::Overwrite { size } => Step::Overwriting { size },
            FileStep::Check { size, sample } => Step::Checking { size, sample },
            FileStep::Rename { .. } => Step::Renaming,
            FileStep::Remove => Step::Removing,
        };
        let path = self.path(path);
        self.send(RunEvent::Step { path, step });
    }

    fn on_pass_start(&self, pass: u32, total_passes: u32) {
        let mut current = self.current();
        current.pass = pass;
        current.passes = total_passes;
    }

    fn on_progress(&self, bytes_written: u64, total: u64) {
        let event = {
            let mut current = self.current();
            if current
                .last_progress
                .is_some_and(|last| last.elapsed() < PROGRESS_GAP)
            {
                return;
            }
            let Some(path) = current.path.clone() else {
                return;
            };
            current.last_progress = Some(Instant::now());
            RunEvent::Progress {
                path,
                pass: current.pass,
                passes: current.passes,
                done: bytes_written,
                total,
            }
        };
        self.send(event);
    }

    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}

    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}

    fn on_file_result(
        &self,
        path: &Path,
        outcome: FileOutcome,
        recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    ) {
        let path = self.path(path);
        self.send(RunEvent::File {
            path,
            outcome,
            recoverable,
            failure,
        });
    }

    fn on_error(&self, path: &Path, error: &ShredError) {
        self.on_warning(path, &error.to_string());
    }

    fn on_warning(&self, path: &Path, message: &str) {
        let path = self.path(path);
        self.send(RunEvent::Warning {
            path,
            detail: message.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn byte_progress_is_thinned_out_and_nothing_else() {
        let (events, received) = channel();
        let reporter = Reporter::new(events);
        let path = Path::new("file");
        reporter.on_file_start(path, 1000);
        reporter.on_pass_start(1, 3);
        let started = Instant::now();
        for done in 0..1000 {
            reporter.on_progress(done, 1000);
            reporter.on_file_result(path, FileOutcome::Overwritten, None, None);
        }
        let allowed = 1 + (started.elapsed().as_millis() / PROGRESS_GAP.as_millis()) as usize;

        let (progress, results): (Vec<_>, Vec<_>) = received
            .try_iter()
            .partition(|event| matches!(event, RunEvent::Progress { .. }));
        assert!((1..=allowed).contains(&progress.len()));
        assert!(matches!(
            progress[0],
            RunEvent::Progress {
                pass: 1,
                passes: 3,
                done: 0,
                total: 1000,
                ..
            }
        ));
        assert_eq!(results.len(), 1000);
    }

    /// Every waiting event takes the room of the largest one, and most are
    /// those of single files. Fails if a large one is not boxed.
    #[test]
    fn an_event_slot_stays_small() {
        assert!(std::mem::size_of::<RunEvent>() <= 64);
    }

    /// How much waits in the channel when nobody reads until the end. The
    /// events are those of a file that is overwritten, checked and removed.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn memory_of_an_unread_channel_with_100_000_files() {
        const FILES: usize = 100_000;
        let (events, received) = channel();
        let reporter = Reporter::new(events);
        let before = private_bytes();
        for number in 0..FILES {
            // About as long as a path of a user's file.
            let name = format!(
                "C:/Users/someone/Pictures/Archive of 2024/Holiday at the sea/IMG_{number:06}.jpeg"
            );
            let path = Path::new(&name);
            reporter.on_file_start(path, 4096);
            reporter.on_step(path, FileStep::Overwrite { size: 4096 });
            reporter.on_step(
                path,
                FileStep::Check {
                    size: 4096,
                    sample: true,
                },
            );
            reporter.on_step(
                path,
                FileStep::Rename {
                    to: std::ffi::OsStr::new("0123456789abcdef"),
                },
            );
            reporter.on_step(path, FileStep::Remove);
            reporter.on_file_result(path, FileOutcome::Overwritten, None, None);
        }
        let grown = private_bytes() - before;
        println!(
            "{FILES} files: {} MB, {} bytes an event slot",
            grown / 1_000_000,
            std::mem::size_of::<RunEvent>()
        );
        assert_eq!(received.try_iter().count(), 5 * FILES);
    }

    fn private_bytes() -> u64 {
        let id = std::process::id();
        #[cfg(windows)]
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {id}).PrivateMemorySize64"),
            ])
            .output()
            .unwrap()
            .stdout;
        #[cfg(not(windows))]
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &id.to_string()])
            .output()
            .unwrap()
            .stdout;
        let number: u64 = String::from_utf8_lossy(&out).trim().parse().unwrap();
        // `ps` counts in units of 1024 bytes.
        if cfg!(windows) {
            number
        } else {
            number * 1024
        }
    }
}
