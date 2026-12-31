//! The only way to start a deletion and to stop one.
//!
//! - `admin`: files and folders that need administrator rights.
//! - `browsers`: the browser profiles of a run.
//! - `cleanup`: the free-space cleanup at the end of a run.
//! - `events`: what a run tells the interface.
//! - `merge`: one result for an item that several passes looked at.
//! - `outcome`: what leaves the presets after a run, and its totals.
//! - `recovery`: what an earlier start left part way.
//! - `trash`: the Recycle Bin or Trash of a run.
//!
//! A chosen file or folder that holds, or lies in, the data of a browser waits
//! and goes with the profiles.
//!
//! One run at a time. It takes its items from a frozen review and nowhere else,
//! and asks for the PIN itself, whatever a view does. Files and folders go
//! first, then the browser profiles, then the Trash, then, with consent, the
//! free-space cleanup. What is gone leaves the presets right after the files
//! and folders.

mod admin;
mod browsers;
mod cleanup;
#[cfg(any(test, feature = "driver"))]
mod demo;
mod events;
mod merge;
mod outcome;
mod recovery;
#[cfg(test)]
mod tests;
mod trash;

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use knockknock_engine::browser::cleanup::execute_roots_while_closed;
use knockknock_engine::shredder::cancel::{begin_global_operation, CancellationToken};
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::recovery::Recovered;
pub use knockknock_engine::shredder::root_execution::types::TargetKind;
use knockknock_engine::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, ExecuteRootsRequest,
};
use knockknock_engine::shredder::types::DeletionPolicy;
use knockknock_engine::shredder::{execute_roots_core, ProgressReporter};

pub use cleanup::{Cleanup, CleanupStatus, CleanupStepDto, Consents};
pub use events::*;
pub use outcome::{FileTotals, ListUpdate, Tally, Totals};
pub use recovery::{Unfinished, UnfinishedError, UnfinishedReason, UnfinishedRecord};

use browsers::{Browsers, Guarded};
use cleanup::{Clean, Removed};
use trash::Trash;

use super::admin_helper::{self, Starter};
use super::browser_data;
use super::data_dir::{NoRun, Restart, RunClaim};
use super::elevation::RestartError;
use super::pin::{Authorized, CheckError, Pin, PinStore};
use super::review::{ReviewId, Reviews, Run, TakeError};
use super::scan::{FailureReason, Protection};
use super::vault::{Item, PresetId, PresetStore, SaveError};
use super::{DataDir, LockError};

/// The crash record, under the name every version has used.
const JOURNAL: &str = ".knockknock-journal.json";

/// Why nothing was started. Nothing of the selection was touched.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("a run is active")]
    RunActive,
    #[error("the PIN is being changed")]
    PinChanging,
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Pin(#[from] CheckError),
    #[error("the presets could not be saved")]
    Save(#[from] SaveError),
    #[error("the protected locations cannot be read")]
    Protection(FailureReason),
    /// The selected presets or the settings are not those of the review.
    #[error("the presets or settings changed since the review")]
    Changed,
    /// A refusal by the review itself uses the review up.
    #[error(transparent)]
    Review(#[from] TakeError),
}

/// What a Stop did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// What is being deleted is finished, the rest is not started.
    Requested,
    NothingRunning,
    /// The run it was meant for ended while the PIN was checked.
    AlreadyFinished,
}

type Engine = Box<
    dyn Fn(
            ExecuteRootsRequest,
            DeletionPolicy,
            &Protection,
            Arc<dyn ProgressReporter>,
            &CancellationToken,
            &JournalStore,
            // `Some` for what concerns a browser: asked before each file.
            Option<&(dyn Fn() -> bool + Send + Sync)>,
        ) -> BatchRootResult
        + Send
        + Sync,
>;

/// The engine as it is.
fn system_engine() -> Engine {
    Box::new(
        |request, policy, protection, progress, cancel, journal, closed| match closed {
            Some(closed) => execute_roots_while_closed(
                request, policy, protection, progress, cancel, journal, closed,
            ),
            None => execute_roots_core(request, policy, protection, progress, cancel, journal),
        },
    )
}

/// What of a run can open an administrator prompt: never the real ones in a
/// test or a demo.
struct Prompts {
    clean: Clean,
    helper: Box<dyn Starter>,
}

struct Active {
    run: u64,
    /// Kept from every other run of the data folder.
    _claim: RunClaim,
    cancel: CancellationToken,
    /// The check the run started with, which a Stop is held against. It holds
    /// the hash of that PIN, not the PIN. `None` until the check is done.
    started_with: Option<Arc<Authorized>>,
    /// Set once `Started` is sent, so that nothing comes before it.
    events: Option<Sender<RunEvent>>,
}

#[derive(Default)]
struct State {
    runs: u64,
    active: Option<Active>,
}

struct Shared {
    dir: DataDir,
    pins: PinStore,
    presets: PresetStore,
    reviews: Reviews,
    engine: Engine,
    browsers: Browsers,
    trash: Trash,
    clean: Clean,
    helper: Box<dyn Starter>,
    /// What the one recovery of this app start did.
    recovery: Mutex<Option<Recovered>>,
    state: Mutex<State>,
}

/// One per app; clones share the same run.
#[derive(Clone)]
pub struct Runner(Arc<Shared>);

/// The claim on the one run, released when dropped.
struct Slot<'a> {
    runner: &'a Runner,
    run: u64,
    /// This run's own token: no Stop for another run can set it.
    cancel: CancellationToken,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut state = self.runner.state();
        if state.active.as_ref().is_some_and(|a| a.run == self.run) {
            state.active = None;
        }
    }
}

impl Runner {
    /// Of this computer. The interface gets it from [`super::computer::Computer`].
    pub(in crate::core) fn new(dir: DataDir, presets: PresetStore, reviews: Reviews) -> Self {
        let trash = Trash::system();
        let browsers = Browsers::system();
        let prompts = Prompts {
            clean: cleanup::system(),
            helper: admin_helper::system(),
        };
        Self::with(
            dir,
            presets,
            reviews,
            system_engine(),
            browsers,
            trash,
            prompts,
        )
    }

    fn with(
        dir: DataDir,
        presets: PresetStore,
        reviews: Reviews,
        engine: Engine,
        browsers: Browsers,
        trash: Trash,
        prompts: Prompts,
    ) -> Self {
        Self(Arc::new(Shared {
            pins: PinStore::new(dir.clone()),
            dir,
            presets,
            reviews,
            engine,
            browsers,
            trash,
            clean: prompts.clean,
            helper: prompts.helper,
            recovery: Mutex::default(),
            state: Mutex::default(),
        }))
    }

    /// What a confirmation dialog starts: as [`Runner::start`], but nothing
    /// starts when the selected presets or the settings are no longer what the
    /// review showed.
    pub fn confirm(
        &self,
        review: ReviewId,
        selected: &[PresetId],
        pin: Option<Pin>,
        consents: Consents,
        events: Sender<RunEvent>,
    ) -> Result<(), StartError> {
        self.begin(review, selected, pin, consents, events, true)
    }

    /// Delete what the review holds and the presets selected now still hold.
    /// Returns when the run is over, so call it off the interface thread. An
    /// error means that no run began; otherwise `events` got `Started` and, last,
    /// `Finished`. `consents` are those given in the confirmation of this
    /// review.
    ///
    /// The start is the cut-off for files and folders: an item removed from a
    /// preset while files are already being deleted is still deleted. The
    /// interface locks presets during a run.
    #[cfg(test)]
    pub(in crate::core) fn start(
        &self,
        review: ReviewId,
        selected: &[PresetId],
        pin: Option<Pin>,
        consents: Consents,
        events: Sender<RunEvent>,
    ) -> Result<(), StartError> {
        self.begin(review, selected, pin, consents, events, false)
    }

    fn begin(
        &self,
        review: ReviewId,
        selected: &[PresetId],
        pin: Option<Pin>,
        consents: Consents,
        events: Sender<RunEvent>,
        unchanged: bool,
    ) -> Result<(), StartError> {
        let shared = &*self.0;
        // The token exists from here on, so a Stop during the checks below is
        // not lost.
        let slot = self.claim()?;
        shared.dir.lock()?;
        let proof = shared.pins.authorize(pin.as_ref())?;
        // The PIN does not outlive the check.
        drop(pin);
        if let Some(active) = self.state().active.as_mut() {
            active.started_with = Some(Arc::new(proof));
        }
        shared.presets.flush()?;
        let journal = self.journal();
        self.finish_recovery(&journal)
            .map_err(StartError::Protection)?;
        if unchanged && !shared.reviews.is_current(review, selected) {
            return Err(StartError::Changed);
        }
        // Last before the first deletion, so that these see the latest presets.
        let run = shared.reviews.take(review, selected)?;
        self.execute(&slot, run, consents, &journal, events);
        Ok(())
    }

    /// Stop the active run. If protection was on when it started, this takes
    /// the PIN of that moment, with the same counted tries and waits as
    /// anywhere, whatever is stored by now; the run goes on meanwhile.
    /// Checking it is slow, so call this off the interface thread.
    pub fn stop(&self, pin: Option<Pin>) -> Result<Stopped, CheckError> {
        let Some(run) = self.active() else {
            return Ok(Stopped::NothingRunning);
        };
        let started_with = self
            .state()
            .active
            .as_ref()
            .filter(|active| active.run == run)
            .and_then(|active| active.started_with.clone());
        match started_with {
            Some(proof) => self.0.pins.check_again(&proof, pin.as_ref())?,
            // Still starting. The stored PIN cannot be changed meanwhile.
            None => drop(self.0.pins.authorize(pin.as_ref())?),
        }
        Ok(self.cancel(run))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn claim(&self) -> Result<Slot<'_>, StartError> {
        let mut state = self.state();
        if state.active.is_some() {
            return Err(StartError::RunActive);
        }
        if self.0.dir.is_restarting() {
            return Err(LockError::Restarting.into());
        }
        // Before the token: a refused run must not replace the running one's.
        let claim = self.0.dir.claim_run().map_err(|refused| match refused {
            NoRun::RunActive => StartError::RunActive,
            NoRun::PinChanging => StartError::PinChanging,
        })?;
        state.runs += 1;
        // The engine's free-space cleanup reads this one.
        let cancel = begin_global_operation();
        state.active = Some(Active {
            run: state.runs,
            _claim: claim,
            cancel: cancel.clone(),
            started_with: None,
            events: None,
        });
        Ok(Slot {
            runner: self,
            run: state.runs,
            cancel,
        })
    }

    /// Keeps any run from starting until the result is dropped.
    pub(super) fn hold_for_restart(&self) -> Result<Restart, RestartError> {
        // Under the lock of `claim`, so that no run begins in between.
        let state = self.state();
        if state.active.is_some() {
            return Err(RestartError::RunActive);
        }
        self.0.dir.begin_restart().ok_or(RestartError::Underway)
    }

    pub(super) fn presets(&self) -> &PresetStore {
        &self.0.presets
    }

    fn active(&self) -> Option<u64> {
        self.state().active.as_ref().map(|active| active.run)
    }

    fn cancel(&self, run: u64) -> Stopped {
        let state = self.state();
        match &state.active {
            Some(active) if active.run == run => {
                if !active.cancel.is_cancelled() {
                    active.cancel.cancel();
                    if let Some(events) = &active.events {
                        let _ = events.send(RunEvent::Stopping);
                    }
                }
                Stopped::Requested
            }
            _ => Stopped::AlreadyFinished,
        }
    }

    /// Nothing returns early from here: `Started` is always followed by
    /// `Finished`.
    fn execute(
        &self,
        slot: &Slot<'_>,
        mut run: Run,
        consents: Consents,
        journal: &JournalStore,
        events: Sender<RunEvent>,
    ) {
        // Chosen files and folders that concern a browser wait until it is closed.
        let data = browser_data::Browsers::find(&*self.0.browsers.bases);
        let mut guarded = Vec::new();
        let mut plain = Vec::new();
        for root in &run.roots.roots {
            let browsers = data.concerned_by(Path::new(&root.path));
            if browsers.is_empty() {
                plain.push(root.clone());
            } else {
                guarded.push(Guarded {
                    root: root.clone(),
                    browsers: browsers.into_iter().cloned().collect(),
                });
            }
        }
        self.announce(&run, &events);
        let reporter: Arc<dyn ProgressReporter> = Arc::new(Reporter::new(events.clone()));
        let mut items = Vec::new();
        let mut removed = Removed::default();
        let mut unknown = Vec::new();
        if !plain.is_empty() {
            let done = unpanicked(|| {
                let normal = |roots, progress| {
                    (self.0.engine)(
                        ExecuteRootsRequest { roots },
                        run.policy,
                        &run.protection,
                        progress,
                        &slot.cancel,
                        journal,
                        None,
                    )
                };
                let admin = admin::taken(consents, &run.admin, &plain);
                let batch = if admin.is_empty() {
                    normal(plain.clone(), reporter.clone())
                } else {
                    admin::Rights {
                        starter: &*self.0.helper,
                        run: &run,
                        data: self.0.dir.path(),
                        cancel: &slot.cancel,
                        journal,
                        progress: reporter.clone(),
                        events: &events,
                    }
                    .delete(admin, &plain, &normal)
                };
                report(batch, &events, &mut items, &mut removed);
            });
            if done.is_none() {
                unknown = broke(&plain);
            }
        }
        // Before the browsers and the Trash, so that as little time as possible
        // lies between a deletion and the saved list that no longer has it.
        let saved = |run: &Run, items: &[RootResultDto]| {
            unpanicked(|| outcome::drop_removed(&self.0.presets, run, items))
                .unwrap_or(ListUpdate::Broke)
        };
        let mut list = saved(&run, &items);
        let mut entries = Vec::new();
        let mut trash_tally = None;
        let phase = Phase {
            browsers: &self.0.browsers,
            engine: &self.0.engine,
            guarded: &guarded,
            trash: &self.0.trash,
            reviews: &self.0.reviews,
            cancel: &slot.cancel,
            journal,
            progress: reporter,
            events: &events,
        };
        if unknown.is_empty() {
            let done = unpanicked(|| phase.delete(&mut run, &mut items, &mut removed));
            if done.is_none() {
                unknown = unreported(&run, &guarded, &items);
            }
        } else {
            // After a fault nothing more is started.
            let profiles = run
                .profiles
                .iter()
                .map(|target| browsers::entry(target, RootStatus::NotStarted));
            let chosen = guarded.iter().map(|guarded| {
                let root = &guarded.root;
                let status = RootStatus::NotStarted;
                blank(&root.target_id, &root.path, status, root.kind)
            });
            for result in profiles.chain(chosen) {
                let _ = events.send(RunEvent::Item(Box::new(result.clone())));
                items.push(result);
            }
        }
        // Again, for the files and folders that waited for a browser.
        if !guarded.is_empty() {
            match saved(&run, &items) {
                ListUpdate::Unchanged => {}
                update => list = update,
            }
        }
        if unknown.is_empty() {
            let done = unpanicked(|| {
                phase.delete_trash(
                    &mut run,
                    &mut items,
                    &mut removed,
                    &mut entries,
                    &mut trash_tally,
                )
            });
            if let (None, Some(target)) = (done, &run.trash_target) {
                unknown.push(UnknownItem {
                    target_id: target.clone(),
                    path: String::new(),
                });
            }
        } else if let Some(target) = &run.trash_target {
            // After a fault nothing more is started.
            let result = trash::item(target, RootStatus::NotStarted);
            let _ = events.send(RunEvent::Item(Box::new(result.clone())));
            items.push(result);
        }
        // A Stop from here on is one of the cleanup: the deletion is over.
        // Elevation (2j2) joins before this, after its own look at `slot.cancel`.
        let stopped = slot.cancel.is_cancelled();

        // Stable, so items of one status keep their order.
        items.sort_by_key(|item| Reverse(item.status));
        let unfinished: Vec<&str> = items
            .iter()
            .filter(|item| matches!(item.status, RootStatus::Failed | RootStatus::NotStarted))
            .map(|item| item.target_id.as_str())
            .chain(unknown.iter().map(|item| item.target_id.as_str()))
            .collect();
        // `Finished` has to arrive, so what only describes the results may fail.
        let retry = (!unfinished.is_empty())
            .then(|| unpanicked(|| run.retry(&unfinished)))
            .flatten();
        let totals = unpanicked(|| Totals::of(&run, &items, &unknown, trash_tally));
        let consented = consents.free_space_cleanup && run.free_space_offered;
        let (run_ids, cleanup) = removed.trim(&self.0.clean, consented, &slot.cancel, &events);
        let end = if unknown.is_empty() {
            End::Reported { run_ids, items }
        } else {
            End::Broke {
                run_ids,
                items,
                unknown,
            }
        };

        // Under the lock, so that no `Stopping` can follow `Finished`.
        let mut state = self.state();
        state.active = None;
        let _ = events.send(RunEvent::Finished(Box::new(Finished {
            end,
            stopped,
            left_out: run.left_out,
            trash: entries,
            cleanup,
            list,
            totals,
            retry,
        })));
    }

    fn announce(&self, run: &Run, events: &Sender<RunEvent>) {
        let roots = &run.roots.roots;
        let folders = roots
            .iter()
            .filter(|root| root.kind == TargetKind::Directory)
            .count();
        let mut state = self.state();
        let _ = events.send(RunEvent::Started {
            files: roots.len() - folders,
            folders,
            profiles: run.profiles.len(),
            trash: run.bins.iter().map(|bin| bin.items.len()).sum(),
            clipboard: run.clipboard,
        });
        if let Some(active) = state.active.as_mut() {
            if active.cancel.is_cancelled() {
                let _ = events.send(RunEvent::Stopping);
            }
            active.events = Some(events.clone());
        }
    }
}

/// `None` when it panicked. A run goes on, so that `Finished` always arrives.
fn unpanicked<T>(part: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(part)).ok()
}

/// Why nothing more is done with an item.
enum Halt {
    Stopped,
    /// No selected preset holds it any more.
    Removed,
}

/// What the deletions after the files and folders work with.
struct Phase<'a> {
    browsers: &'a Browsers,
    engine: &'a Engine,
    /// The chosen files and folders that concern a browser.
    guarded: &'a [Guarded],
    trash: &'a Trash,
    reviews: &'a Reviews,
    cancel: &'a CancellationToken,
    journal: &'a JournalStore,
    progress: Arc<dyn ProgressReporter>,
    events: &'a Sender<RunEvent>,
}

impl Phase<'_> {
    fn halt(&self, run: &Run, holders: &[(PresetId, Item)]) -> Option<Halt> {
        if self.cancel.is_cancelled() {
            Some(Halt::Stopped)
        } else if !self.reviews.still_holds(run, holders) {
            Some(Halt::Removed)
        } else {
            None
        }
    }
}

/// A result of which no file was touched.
fn blank(target_id: &str, path: &str, status: RootStatus, kind: TargetKind) -> RootResultDto {
    RootResultDto {
        target_id: target_id.to_string(),
        requested_path: path.to_string(),
        kind,
        status,
        root_removed: false,
        files_overwritten: 0,
        files_may_be_recoverable: 0,
        files_failed: 0,
        files_not_started: 0,
        directories_removed: 0,
        links_removed: 0,
        bytes_overwritten: 0,
        write_check: WriteCheckOutcome::NotRun,
        recoverable_reasons: Vec::new(),
        failures: Vec::new(),
        on_ssd: false,
    }
}

/// Add the counts and failures of the parts of an item to it. The status is the
/// caller's.
fn add_up(total: &mut RootResultDto, parts: impl IntoIterator<Item = RootResultDto>) {
    let mut recoverable = BTreeMap::new();
    for part in parts {
        total.files_overwritten += part.files_overwritten;
        total.files_may_be_recoverable += part.files_may_be_recoverable;
        total.files_failed += part.files_failed;
        total.files_not_started += part.files_not_started;
        total.directories_removed += part.directories_removed;
        total.links_removed += part.links_removed;
        total.bytes_overwritten += part.bytes_overwritten;
        total.write_check = total.write_check.max(part.write_check);
        total.on_ssd |= part.on_ssd;
        total.failures.extend(part.failures);
        for ReasonCountDto { reason, count } in part.recoverable_reasons {
            *recoverable.entry(reason).or_insert(0) += count;
        }
    }
    total.recoverable_reasons = recoverable
        .into_iter()
        .map(|(reason, count)| ReasonCountDto { reason, count })
        .collect();
}

/// Pass the engine's report on as it is.
fn report(
    mut batch: BatchRootResult,
    events: &Sender<RunEvent>,
    items: &mut Vec<RootResultDto>,
    removed: &mut Removed,
) {
    removed.add(&batch);
    // Stable, so items of one status keep their order.
    batch.roots.sort_by_key(|root| Reverse(root.status));
    for root in &batch.roots {
        let _ = events.send(RunEvent::Item(Box::new(root.clone())));
    }
    items.append(&mut batch.roots);
}

/// The files and folders of a deletion that broke off.
fn broke(roots: &[ExecuteRootRequest]) -> Vec<UnknownItem> {
    roots
        .iter()
        .map(|root| UnknownItem {
            target_id: root.target_id.clone(),
            path: root.path.clone(),
        })
        .collect()
}

/// What has no result when the deletion after the plain files and folders broke
/// off. A profile that was left out is known not to have been touched.
fn unreported(run: &Run, guarded: &[Guarded], items: &[RootResultDto]) -> Vec<UnknownItem> {
    let reported = |id: &str| items.iter().any(|item| item.target_id == id);
    let chosen = guarded
        .iter()
        .filter(|guarded| !reported(&guarded.root.target_id))
        .map(|guarded| UnknownItem {
            target_id: guarded.root.target_id.clone(),
            path: guarded.root.path.clone(),
        });
    run.profiles
        .iter()
        .filter(|target| !reported(&target.target_id))
        .filter(|target| {
            let item = target.item();
            !run.left_out.iter().any(|left| left.item == item)
        })
        .map(|target| UnknownItem {
            target_id: target.target_id.clone(),
            path: target.profile_path.clone(),
        })
        .chain(chosen)
        .collect()
}
