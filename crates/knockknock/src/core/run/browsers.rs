//! The browser profiles of a run: closing, checking and deleting them, one
//! result each.
//!
//! A browser is closed only if the review said it would be, once, and before the
//! first of its profiles. Which processes are its own, and whether it is closed,
//! only the engine decides.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use knockknock_engine::browser::cleanup::{profile_files, shred_closed_browser, QUIT_WAIT};
use knockknock_engine::browser::paths::{browser_by_id, get_browser_base_paths};
use knockknock_engine::browser::process::{close_browser, closed_check, CloseResult};
use knockknock_engine::browser::types::BrowserShredRequest;
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::cleanup_run;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::root_execution::types::TargetKind;
use knockknock_engine::shredder::ProgressReporter;

use super::{
    FileFailureDto, ReasonCountDto, RootResultDto, RootStatus, RunEvent, WriteCheckOutcome,
};
use crate::core::review::{LeftOutReason, ProfileTarget, Reviews, Run};
use crate::core::scan::{check_root, EntryKind, FailureReason, PROFILE_PARTS};

type Close = Box<dyn Fn(&str, &[PathBuf], &CancellationToken) -> CloseResult + Send + Sync>;
type Closed = Box<
    dyn for<'a> Fn(&str, &'a [PathBuf]) -> Box<dyn Fn() -> bool + Send + Sync + 'a> + Send + Sync,
>;
type Bases = Box<dyn Fn(&str) -> Vec<PathBuf> + Send + Sync>;

/// What a run asks this computer about browsers, so that tests can make it up.
pub(super) struct Browsers {
    /// Ask the browser using these profiles to quit, and end it if it does not.
    pub close: Close,
    /// A check of whether the browser using these profiles is closed at the
    /// moment it is called. It asks and ends nothing.
    pub closed: Closed,
    /// The data folders of a browser.
    pub bases: Bases,
}

impl Browsers {
    pub fn system() -> Self {
        Self {
            close: Box::new(|browser, profiles, cancel| {
                close_browser(browser, profiles, QUIT_WAIT, cancel)
            }),
            closed: Box::new(|browser, profiles| Box::new(closed_check(browser, profiles))),
            bases: Box::new(|browser| {
                browser_by_id(browser).map_or_else(Vec::new, get_browser_base_paths)
            }),
        }
    }
}

/// Why nothing more is done with a profile.
enum Halt {
    Stopped,
    /// No selected preset holds it any more.
    Removed,
}

pub(super) struct Phase<'a> {
    pub browsers: &'a Browsers,
    pub reviews: &'a Reviews,
    pub cancel: &'a CancellationToken,
    pub journal: &'a JournalStore,
    pub progress: Arc<dyn ProgressReporter>,
    pub events: &'a Sender<RunEvent>,
}

impl Phase<'_> {
    /// Every profile of the run ends up in `items`, with an `Item` event, or in
    /// `run.left_out`. They are filled as it goes, so that a panic loses
    /// nothing that is known.
    pub fn delete(&self, run: &mut Run, items: &mut Vec<RootResultDto>, run_ids: &mut Vec<String>) {
        let mut asked = HashSet::new();
        for target in run.profiles.clone() {
            if self.halt(run, &target).is_none()
                && run.close.contains(&target.browser_id)
                && asked.insert(target.browser_id.clone())
            {
                self.close(run, &target.browser_id);
            }
            let result = match self.profile(run, &target, run_ids) {
                Ok(result) => result,
                Err(Halt::Stopped) => entry(&target, RootStatus::NotStarted),
                Err(Halt::Removed) => {
                    run.leave_out(&target.item(), LeftOutReason::Removed);
                    continue;
                }
            };
            let _ = self.events.send(RunEvent::Item(result.clone()));
            items.push(result);
        }
    }

    fn halt(&self, run: &Run, target: &ProfileTarget) -> Option<Halt> {
        if self.cancel.is_cancelled() {
            Some(Halt::Stopped)
        } else if !self.reviews.still_holds(run, &target.holders) {
            Some(Halt::Removed)
        } else {
            None
        }
    }

    /// Close one browser for those of its profiles that are still to be deleted.
    /// How it went is not asked: each profile is checked on its own.
    fn close(&self, run: &Run, browser_id: &str) {
        let profiles: Vec<PathBuf> = run
            .profiles
            .iter()
            .filter(|target| target.browser_id == browser_id)
            .filter(|target| self.reviews.still_holds(run, &target.holders))
            .map(|target| PathBuf::from(&target.profile_path))
            .collect();
        (self.browsers.close)(browser_id, &profiles, self.cancel);
    }

    /// Check one profile and delete it. The checks of Stop and of the presets
    /// come last, after the slow ones.
    fn profile(
        &self,
        run: &Run,
        target: &ProfileTarget,
        run_ids: &mut Vec<String>,
    ) -> Result<RootResultDto, Halt> {
        let path = Path::new(&target.profile_path);
        let profiles = [path.to_path_buf()];
        let closed = (self.browsers.closed)(&target.browser_id, &profiles);
        let refused = match check_root(path, &run.protection) {
            Ok((_, EntryKind::Folder)) if !closed() => Some((
                FailureReason::BrowserNotClosed,
                "the browser is running or its state is unknown",
            )),
            // Deletion has no other way to say that nothing was there to do.
            Ok((_, EntryKind::Folder)) => profile_files(path, &PROFILE_PARTS)
                .is_ok_and(|files| files.is_empty())
                .then_some((FailureReason::NotFound, "no browser data files found")),
            Ok(_) => Some((FailureReason::KindMismatch, "not a folder")),
            Err(reason) => Some((reason, "the profile folder cannot be used")),
        };
        if let Some(halt) = self.halt(run, target) {
            return Err(halt);
        }
        if let Some((reason, detail)) = refused {
            return Ok(failed(target, reason, detail.to_string()));
        }
        let request = BrowserShredRequest {
            browser_id: target.browser_id.clone(),
            browser_name: browser_by_id(&target.browser_id)
                .map_or_else(String::new, |browser| browser.name.to_string()),
            profile_path: target.profile_path.clone(),
            data_types: PROFILE_PARTS.to_vec(),
            method: run.policy.method,
            write_check: run.policy.write_check,
        };
        let result = shred_closed_browser(
            request,
            &(self.browsers.bases)(&target.browser_id),
            &run.protection,
            self.progress.clone(),
            self.cancel,
            self.journal,
            &*closed,
        );
        Ok(match result {
            Ok(batch) => {
                // Empty when nothing ran.
                if !batch.run_id.is_empty() {
                    // Without a cleanup record only the free-space offer is
                    // lost.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        knockknock_engine::cleanup::store_run(cleanup_run(&batch));
                    }));
                    run_ids.push(batch.run_id);
                }
                combined(target, batch.roots)
            }
            Err(detail) => failed(target, FailureReason::Io, detail),
        })
    }
}

/// A result of a profile of which no file was touched.
pub(super) fn entry(target: &ProfileTarget, status: RootStatus) -> RootResultDto {
    RootResultDto {
        target_id: target.target_id.clone(),
        requested_path: target.profile_path.clone(),
        kind: TargetKind::Directory,
        status,
        // The folder of a profile stays.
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

fn failed(target: &ProfileTarget, reason: FailureReason, detail: String) -> RootResultDto {
    let mut result = entry(target, RootStatus::Failed);
    result.failures.push(FileFailureDto {
        path: target.profile_path.clone(),
        reason,
        content_overwritten: false,
        detail,
    });
    result
}

/// The engine reports each file of a profile; the run reports the profile, with
/// the worst of them.
fn combined(target: &ProfileTarget, files: Vec<RootResultDto>) -> RootResultDto {
    let status = files.iter().map(|file| file.status).max();
    // Without a single report nothing is known to be deleted.
    let mut result = entry(target, status.unwrap_or(RootStatus::Failed));
    let mut recoverable = BTreeMap::new();
    for file in files {
        result.files_overwritten += file.files_overwritten;
        result.files_may_be_recoverable += file.files_may_be_recoverable;
        result.files_failed += file.files_failed;
        result.files_not_started += file.files_not_started;
        result.bytes_overwritten += file.bytes_overwritten;
        result.write_check = result.write_check.max(file.write_check);
        result.on_ssd |= file.on_ssd;
        result.failures.extend(file.failures);
        for ReasonCountDto { reason, count } in file.recoverable_reasons {
            *recoverable.entry(reason).or_insert(0) += count;
        }
    }
    result.recoverable_reasons = recoverable
        .into_iter()
        .map(|(reason, count)| ReasonCountDto { reason, count })
        .collect();
    result
}
