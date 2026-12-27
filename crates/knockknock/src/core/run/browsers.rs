//! The browser profiles of a run: closing, checking and deleting them, one
//! result each.
//!
//! Chosen files and folders that hold, or lie in, browser data are deleted here
//! too, one at a time, under the same rules.
//!
//! A browser is closed only if the review said it would be, once, and before the
//! first of its profiles. Which processes are its own, and whether it is closed,
//! only the engine decides.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use knockknock_engine::browser::cleanup::{profile_files, shred_closed_browser, QUIT_WAIT};
use knockknock_engine::browser::paths::browser_by_id;
use knockknock_engine::browser::process::{
    close_browser, closed_check, closed_check_while_deleting, CloseResult,
};
use knockknock_engine::browser::types::BrowserShredRequest;
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::root_execution::types::{
    ExecuteRootRequest, ExecuteRootsRequest, TargetKind,
};

use super::{
    add_up, blank, report, FileFailureDto, Halt, Phase, Removed, RootResultDto, RootStatus,
    RunEvent,
};
use crate::core::browser_data::{lies_below, system_folders, BrowserData, DataFolders};
use crate::core::review::{LeftOutReason, ProfileTarget, Run};
use crate::core::scan::{check_root, EntryKind, FailureReason, PROFILE_PARTS};

type Close = Box<dyn Fn(&str, &[PathBuf], &CancellationToken) -> CloseResult + Send + Sync>;
pub(super) type Closed = Box<
    dyn for<'a> Fn(&str, &'a [PathBuf]) -> Box<dyn Fn() -> bool + Send + Sync + 'a> + Send + Sync,
>;

/// What a run asks this computer about browsers, so that tests can make it up.
pub(super) struct Browsers {
    /// Ask the browser using these profiles to quit, and end it if it does not.
    pub close: Close,
    /// A check of whether the browser using these profiles is closed at the
    /// moment it is called. It asks and ends nothing.
    pub closed: Closed,
    /// The same, for a deletion that takes profile folders away as it goes.
    pub closed_while_deleting: Closed,
    /// The data folders of a browser.
    pub bases: DataFolders,
}

impl Browsers {
    pub fn system() -> Self {
        Self {
            close: Box::new(|browser, profiles, cancel| {
                close_browser(browser, profiles, QUIT_WAIT, cancel)
            }),
            closed: Box::new(|browser, profiles| Box::new(closed_check(browser, profiles))),
            closed_while_deleting: Box::new(|browser, profiles| {
                Box::new(closed_check_while_deleting(browser, profiles))
            }),
            bases: Box::new(system_folders),
        }
    }
}

/// A chosen file or folder that concerns browsers.
pub(super) struct Guarded {
    pub root: ExecuteRootRequest,
    pub browsers: Vec<BrowserData>,
}

impl Phase<'_> {
    /// Every profile of the run, and every chosen file or folder that concerns a
    /// browser, ends up in `items`, with an `Item` event, or in `run.left_out`.
    /// They are filled as it goes, so that a panic loses nothing that is known.
    pub fn delete(&self, run: &mut Run, items: &mut Vec<RootResultDto>, removed: &mut Removed) {
        let mut asked = HashSet::new();
        // What lies in a chosen profile goes before it, and the rest after: a
        // folder around a profile would leave the profile nothing to report.
        let (inside, around): (Vec<&Guarded>, Vec<&Guarded>) =
            self.guarded.iter().partition(|guarded| {
                run.profiles
                    .iter()
                    .any(|target| lies_below(&guarded.root.path, &target.profile_path))
            });
        for guarded in inside {
            self.chosen(run, guarded, &mut asked, items, removed);
        }
        for target in run.profiles.clone() {
            if self.halt(run, &target.holders).is_none() {
                self.close_once(run, &target.browser_id, &mut asked);
            }
            let result = match self.profile(run, &target, removed) {
                Ok(result) => result,
                Err(Halt::Stopped) => entry(&target, RootStatus::NotStarted),
                Err(Halt::Removed) => {
                    run.leave_out(&target.item(), LeftOutReason::Removed);
                    continue;
                }
            };
            let _ = self.events.send(RunEvent::Item(Box::new(result.clone())));
            items.push(result);
        }
        for guarded in around {
            self.chosen(run, guarded, &mut asked, items, removed);
        }
    }

    /// Delete a chosen file or folder that concerns browsers, while all of them
    /// are closed. As for the other files, the start of the run is the cut-off:
    /// only a Stop keeps it now.
    fn chosen(
        &self,
        run: &Run,
        guarded: &Guarded,
        asked: &mut HashSet<String>,
        items: &mut Vec<RootResultDto>,
        removed: &mut Removed,
    ) {
        let root = &guarded.root;
        let checks: Vec<_> = guarded
            .browsers
            .iter()
            .map(|browser| {
                let check = (self.browsers.closed_while_deleting)(browser.id, &browser.paths);
                (browser.id, check)
            })
            .collect();
        // Nothing is closed for what an unannounced browser keeps anyway.
        let kept = checks
            .iter()
            .any(|(id, closed)| !run.close.iter().any(|close| close == id) && !closed());
        if !kept && !self.cancel.is_cancelled() {
            for browser in &guarded.browsers {
                self.close_once(run, browser.id, asked);
            }
        }
        let closed = || checks.iter().all(|(_, closed)| closed());
        let refused = kept || !closed();
        let status = if self.cancel.is_cancelled() {
            RootStatus::NotStarted
        } else if refused {
            RootStatus::Failed
        } else {
            let request = ExecuteRootsRequest {
                roots: vec![root.clone()],
            };
            let batch = (self.engine)(
                request,
                run.policy,
                &run.protection,
                self.progress.clone(),
                self.cancel,
                self.journal,
                Some(&closed),
            );
            report(batch, self.events, items, removed);
            return;
        };
        let mut result = blank(&root.target_id, &root.path, status, root.kind);
        if status == RootStatus::Failed {
            result.failures.push(FileFailureDto {
                path: root.path.clone(),
                reason: FailureReason::BrowserNotClosed,
                content_overwritten: false,
                detail: "a browser whose data this holds is running or its state is unknown"
                    .to_string(),
            });
        }
        let _ = self.events.send(RunEvent::Item(Box::new(result.clone())));
        items.push(result);
    }

    /// Close a browser the review announced, before the first thing that needs
    /// it. How it went is not asked: each thing is checked on its own.
    fn close_once(&self, run: &Run, browser_id: &str, asked: &mut HashSet<String>) {
        if !run.close.iter().any(|close| close == browser_id)
            || !asked.insert(browser_id.to_string())
        {
            return;
        }
        let mut paths: Vec<PathBuf> = run
            .profiles
            .iter()
            .filter(|target| target.browser_id == browser_id)
            .filter(|target| self.reviews.still_holds(run, &target.holders))
            .map(|target| PathBuf::from(&target.profile_path))
            .collect();
        let chosen = self.guarded.iter().flat_map(|guarded| &guarded.browsers);
        for browser in chosen.filter(|browser| browser.id == browser_id) {
            for path in &browser.paths {
                if !paths.contains(path) {
                    paths.push(path.clone());
                }
            }
        }
        (self.browsers.close)(browser_id, &paths, self.cancel);
    }

    /// Check one profile and delete it. The checks of Stop and of the presets
    /// come last, after the slow ones.
    fn profile(
        &self,
        run: &Run,
        target: &ProfileTarget,
        removed: &mut Removed,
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
        if let Some(halt) = self.halt(run, &target.holders) {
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
                    removed.add(&batch);
                }
                combined(target, batch.roots)
            }
            Err(detail) => failed(target, FailureReason::Io, detail),
        })
    }
}

/// A result of a profile of which no file was touched.
pub(super) fn entry(target: &ProfileTarget, status: RootStatus) -> RootResultDto {
    // The folder of a profile stays, so it is never counted as removed.
    blank(
        &target.target_id,
        &target.profile_path,
        status,
        TargetKind::Directory,
    )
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
    add_up(&mut result, files);
    result
}
