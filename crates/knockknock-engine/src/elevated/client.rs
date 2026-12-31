//! The app's side of the channel. The helper is not trusted with more than it
//! has to say: the app builds the crash records itself, and a result counts
//! only as far as the messages before it support it.

use super::answer::{self, Seen};
use super::wire::{self, Command, Outcome, Progress, Reply};
use super::{HelperItem, Prepared};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::{
    self, JournalEntry, JournalNodeIdentity, JournalNodeKind, JournalStore,
};
use crate::shredder::root_execution::plan::new_run_id;
use crate::shredder::traits::{FileStep, ProgressReporter};
use crate::shredder::types::{
    BatchRootResult, FailureReason, FileFailureDto, FileOutcome, ReasonCountDto, RootResultDto,
    RootStatus, ShredResult, TargetKind, WriteCheckOutcome,
};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// One connection to a helper.
///
/// Delete the files, run the rest of the deletion, then delete the folders.
/// Dropping the session closes the channel, which ends the helper. Every read
/// ends when the helper does, as its end of the channel closes with it.
pub struct HelperSession<R, W> {
    reader: R,
    writer: W,
    items: Vec<HelperItem>,
    run_id: String,
    state: State,
    unanswered: Vec<PathBuf>,
}

enum State {
    Ready,
    /// The user's Stop was passed on; nothing more is asked for.
    Stopped,
    /// No further message is believed.
    Lost(String),
}

impl<R: Read, W: Write> HelperSession<R, W> {
    /// Send the request and wait until the helper has accepted it. A helper
    /// that does not is reported by every item of the results.
    pub fn connect(prepared: Prepared, mut reader: R, mut writer: W) -> Self {
        // A helper that refused may have closed its end before the whole
        // request was written; what it said is still read.
        let sent = wire::write_frame(&mut writer, &prepared.bytes, wire::MAX_REQUEST_BYTES);
        let state = match wire::receive::<Reply>(&mut reader) {
            Ok(Some(Reply::Ready)) => State::Ready,
            Ok(Some(Reply::Refused { why })) => State::Lost(why),
            Ok(Some(_)) => State::Lost("an unexpected message".into()),
            Ok(None) => State::Lost(match sent {
                Ok(()) => "the helper ended".into(),
                Err(error) => error.to_string(),
            }),
            Err(error) => State::Lost(error.to_string()),
        };
        Self {
            reader,
            writer,
            items: prepared.items,
            run_id: new_run_id(),
            state,
            unanswered: Vec::new(),
        }
    }

    /// Why nothing will be believed from here on. Right after `connect` it says
    /// that the helper took no request, so nothing was asked of it.
    pub fn refusal(&self) -> Option<&str> {
        match &self.state {
            State::Lost(why) => Some(why),
            State::Ready | State::Stopped => None,
        }
    }

    /// The paths of the items whose results say that no answer was believed.
    pub fn unanswered(&self) -> &[PathBuf] {
        &self.unanswered
    }

    /// Delete the files of the request.
    pub fn delete_files(
        &mut self,
        journal: &JournalStore,
        progress: &dyn ProgressReporter,
        cancel: &CancellationToken,
    ) -> BatchRootResult {
        let files = self.of_kind(TargetKind::File);
        self.delete(files, journal, progress, cancel)
    }

    /// Delete the folders of the request that are empty by now, inner ones
    /// first.
    pub fn delete_folders(
        &mut self,
        journal: &JournalStore,
        progress: &dyn ProgressReporter,
        cancel: &CancellationToken,
    ) -> BatchRootResult {
        let mut folders = self.of_kind(TargetKind::Directory);
        folders
            .sort_by_key(|&index| std::cmp::Reverse(self.items[index].path.components().count()));
        self.delete(folders, journal, progress, cancel)
    }

    fn of_kind(&self, kind: TargetKind) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&index| self.items[index].kind == kind)
            .collect()
    }

    fn delete(
        &mut self,
        items: Vec<usize>,
        journal: &JournalStore,
        progress: &dyn ProgressReporter,
        cancel: &CancellationToken,
    ) -> BatchRootResult {
        let roots = items
            .into_iter()
            .map(|index| self.one(index, journal, progress, cancel))
            .collect();
        BatchRootResult {
            run_id: self.run_id.clone(),
            roots,
        }
    }

    fn one(
        &mut self,
        index: usize,
        journal: &JournalStore,
        progress: &dyn ProgressReporter,
        cancel: &CancellationToken,
    ) -> RootResultDto {
        if matches!(self.state, State::Ready) && cancel.is_cancelled() {
            // A helper that is gone has stopped as well.
            let _ = wire::send(&mut self.writer, &Command::Stop);
            self.state = State::Stopped;
        }
        let answer = match &self.state {
            State::Stopped => return not_started(&self.items[index]),
            State::Lost(why) => Err(why.clone()),
            State::Ready => self.ask(index, journal, progress),
        };
        let item = &self.items[index];
        let result = match answer {
            Ok(outcome) => from_outcome(item, outcome),
            Err(why) => {
                self.unanswered.push(item.path.clone());
                let result = unanswered(item, &why);
                self.state = State::Lost(why);
                result
            }
        };
        if item.kind == TargetKind::File {
            report(&item.path, &result, progress);
        }
        result
    }

    /// Ask for one item and hear the helper out about it.
    fn ask(
        &mut self,
        index: usize,
        journal: &JournalStore,
        progress: &dyn ProgressReporter,
    ) -> Result<Outcome, String> {
        let item = &self.items[index];
        let number = u32::try_from(index).map_err(|_| "too many items".to_string())?;
        wire::send(&mut self.writer, &Command::Delete { item: number })
            .map_err(|error| error.to_string())?;
        let mut seen = Seen::default();
        let mut record: Option<JournalEntry> = None;
        loop {
            let reply = wire::receive::<Reply>(&mut self.reader)
                .map_err(|error| error.to_string())?
                .ok_or("the helper ended")?;
            match reply {
                Reply::Progress(step) => {
                    seen.completed |= matches!(step, Progress::Complete { .. });
                    seen.removing |= matches!(step, Progress::Remove);
                    forward(&item.path, step, progress);
                }
                Reply::Record { name, volume, id } if record.is_none() && !seen.record_refused => {
                    let entry = record_for(item, &name, JournalNodeIdentity::new(id, volume))?;
                    let stored = journal.append_all(std::slice::from_ref(&entry)).is_ok();
                    if stored {
                        record = Some(entry);
                    } else {
                        seen.record_refused = true;
                    }
                    wire::send(&mut self.writer, &Command::Recorded { stored })
                        .map_err(|error| error.to_string())?;
                }
                Reply::Forget { name }
                    if record.as_ref().is_some_and(|entry| {
                        entry.generated_basename.as_deref() == Some(name.as_str())
                    }) =>
                {
                    if let Some(entry) = record.take() {
                        if let Err(error) = journal.clear_all(&[entry]) {
                            progress.on_warning(&item.path, &error.to_string());
                        }
                    }
                }
                Reply::Done {
                    item: answered,
                    outcome,
                } if answered == number => {
                    answer::check(item.kind, &outcome, &seen)
                        .map_err(|why| format!("its answer was refused: {why}"))?;
                    return Ok(outcome);
                }
                Reply::Refused { why } => return Err(why),
                _ => return Err("its answer was refused: an unexpected message".into()),
            }
        }
    }
}

/// The crash record for a file of the request. Only the new name and the
/// folder's identity come from the helper, and only a name this program gives
/// is taken: recovery deletes what a record names.
fn record_for(
    item: &HelperItem,
    name: &str,
    folder: JournalNodeIdentity,
) -> Result<JournalEntry, String> {
    let parent = item.path.parent();
    match parent {
        Some(parent)
            if item.kind == TargetKind::File
                && journal::generated_number(OsStr::new(name)).is_some() =>
        {
            Ok(JournalEntry::identity_bound(
                parent.to_path_buf(),
                folder,
                name,
                JournalNodeIdentity::new(item.identity.id, item.identity.volume),
                JournalNodeKind::RegularFile,
            ))
        }
        _ => Err("its answer was refused: a record that does not fit the item".into()),
    }
}

fn forward(path: &Path, step: Progress, progress: &dyn ProgressReporter) {
    match step {
        Progress::Start { size } => progress.on_file_start(path, size),
        Progress::Overwrite { size } => progress.on_step(path, FileStep::Overwrite { size }),
        Progress::Check { size, sample } => {
            progress.on_step(path, FileStep::Check { size, sample })
        }
        Progress::Rename { to } => progress.on_step(
            path,
            FileStep::Rename {
                to: OsStr::new(&to),
            },
        ),
        Progress::Remove => progress.on_step(path, FileStep::Remove),
        Progress::PassStart { pass, total } => progress.on_pass_start(pass, total),
        Progress::Written { bytes, total } => progress.on_progress(bytes, total),
        Progress::PassDone { pass, total } => progress.on_pass_complete(pass, total),
        Progress::Complete {
            passes,
            bytes,
            total,
        } => progress.on_file_complete(
            path,
            &ShredResult {
                passes_completed: passes,
                bytes_written: bytes,
            },
            total,
        ),
        Progress::Warning { message } => progress.on_warning(path, &message),
    }
}

/// A file's result is reported only once the answer is accepted, so that
/// nothing is shown as deleted on the helper's word alone.
fn report(path: &Path, result: &RootResultDto, progress: &dyn ProgressReporter) {
    let reason = result.recoverable_reasons.first().map(|count| count.reason);
    let (outcome, reason, failure) = if let Some(failure) = result.failures.first() {
        (FileOutcome::Failed, None, Some(failure.reason))
    } else if result.files_may_be_recoverable > 0 {
        (FileOutcome::MayBeRecoverable, reason, None)
    } else if result.files_overwritten > 0 {
        (FileOutcome::Overwritten, None, None)
    } else {
        return;
    };
    progress.on_file_result(path, outcome, reason, failure);
}

/// A result that says nothing happened.
fn untouched(item: &HelperItem, status: RootStatus) -> RootResultDto {
    RootResultDto {
        target_id: item.target_id.clone(),
        requested_path: item.path.to_string_lossy().into_owned(),
        kind: item.kind,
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

fn not_started(item: &HelperItem) -> RootResultDto {
    RootResultDto {
        files_not_started: u64::from(item.kind == TargetKind::File),
        ..untouched(item, RootStatus::NotStarted)
    }
}

/// An item without a believed answer. It may or may not have been touched.
fn unanswered(item: &HelperItem, why: &str) -> RootResultDto {
    RootResultDto {
        files_failed: u64::from(item.kind == TargetKind::File),
        failures: vec![FileFailureDto {
            path: item.path.to_string_lossy().into_owned(),
            reason: FailureReason::Io,
            content_overwritten: false,
            detail: format!(
                "the administrator helper gave no answer for this item, so what happened to it is unknown: {why}"
            ),
        }],
        ..untouched(item, RootStatus::Failed)
    }
}

fn from_outcome(item: &HelperItem, outcome: Outcome) -> RootResultDto {
    let path = item.path.to_string_lossy().into_owned();
    RootResultDto {
        root_removed: outcome.root_removed,
        files_overwritten: outcome.files_overwritten,
        files_may_be_recoverable: outcome.files_may_be_recoverable,
        files_failed: outcome.files_failed,
        files_not_started: outcome.files_not_started,
        directories_removed: outcome.directories_removed,
        bytes_overwritten: outcome.bytes_overwritten,
        write_check: outcome.write_check,
        recoverable_reasons: outcome
            .reasons
            .into_iter()
            .map(|(reason, count)| ReasonCountDto { reason, count })
            .collect(),
        failures: outcome
            .failures
            .into_iter()
            .map(|failure| FileFailureDto {
                path: path.clone(),
                reason: failure.reason,
                content_overwritten: failure.content_overwritten,
                detail: failure.detail,
            })
            .collect(),
        on_ssd: outcome.on_ssd,
        ..untouched(item, outcome.status)
    }
}
