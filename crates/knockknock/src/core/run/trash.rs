//! The Recycle Bin or Trash of a run: one item, and a line for each entry that
//! is not known to be gone for good.
//!
//! Only the entries listed at the review are asked for, and the engine looks
//! each of them up again. Their names are read before that: deleting an entry
//! takes its record with it.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::root_execution::types::{BatchRootResult, TargetKind};
use knockknock_engine::shredder::types::DeletionPolicy;
use knockknock_engine::shredder::ProgressReporter;
use knockknock_engine::trash::{delete, list, BinSelection};

use super::{
    add_up, blank, FileFailureDto, Halt, Phase, Removed, RootResultDto, RootStatus, RunEvent,
    Tally, TrashEntry, TrashLeft,
};
use crate::core::review::{LeftOutReason, Run};
use crate::core::scan::{trash_failure, EntryName, ListedBin, Protection, TrashReason};
use crate::core::vault::Item;

/// `Ok(None)` when cancelled.
type List =
    Box<dyn Fn(&CancellationToken) -> Result<Option<Vec<ListedBin>>, TrashReason> + Send + Sync>;
type Delete = Box<
    dyn Fn(
            &[BinSelection],
            DeletionPolicy,
            &Protection,
            Arc<dyn ProgressReporter>,
            &CancellationToken,
            &JournalStore,
        ) -> Result<BatchRootResult, TrashReason>
        + Send
        + Sync,
>;

/// What a run asks this computer about its bins, so that tests can make it up.
pub(super) struct Trash {
    pub list: List,
    pub delete: Delete,
}

impl Trash {
    pub fn system() -> Self {
        Self {
            list: Box::new(list),
            delete: Box::new(delete),
        }
    }
}

/// The result of the Trash of which nothing was touched. It has no path.
pub(super) fn item(target_id: &str, status: RootStatus) -> RootResultDto {
    // The bins stay, so it is never counted as removed.
    blank(target_id, "", status, TargetKind::Directory)
}

impl Phase<'_> {
    /// The Trash of the run, if it has one, ends up in `items`, with an `Item`
    /// event, or in `run.left_out`.
    pub fn delete_trash(
        &self,
        run: &mut Run,
        items: &mut Vec<RootResultDto>,
        removed: &mut Removed,
        entries: &mut Vec<TrashEntry>,
        tally: &mut Option<Tally>,
    ) {
        let Some(target_id) = run.trash_target.clone() else {
            return;
        };
        let result = match self.emptied(run, &target_id, removed, entries, tally) {
            Ok(result) => result,
            Err(Halt::Stopped) => item(&target_id, RootStatus::NotStarted),
            Err(Halt::Removed) => {
                run.leave_out(&Item::RecycleBin, LeftOutReason::Removed);
                return;
            }
        };
        let _ = self.events.send(RunEvent::Item(Box::new(result.clone())));
        items.push(result);
    }

    /// The checks of Stop and of the presets come last, after the slow listing.
    fn emptied(
        &self,
        run: &mut Run,
        target_id: &str,
        removed: &mut Removed,
        entries: &mut Vec<TrashEntry>,
        tally: &mut Option<Tally>,
    ) -> Result<RootResultDto, Halt> {
        if let Some(halt) = self.halt(run, &run.trash_holders) {
            return Err(halt);
        }
        let names = self.names(&run.bins);
        if let Some(halt) = self.halt(run, &run.trash_holders) {
            return Err(halt);
        }
        let mut names = match names {
            Ok(Some(names)) => names,
            // Only a Stop cuts the listing short.
            Ok(None) => return Err(Halt::Stopped),
            Err(reason) => return Ok(unlisted(target_id, reason)),
        };
        let batch = (self.trash.delete)(
            &run.bins,
            run.policy,
            &run.protection,
            self.progress.clone(),
            self.cancel,
            self.journal,
        );
        let batch = match batch {
            Ok(batch) => batch,
            Err(reason) => return Ok(unlisted(target_id, reason)),
        };
        if !batch.run_id.is_empty() {
            removed.add(&batch);
        }
        run.trash_unfinished = unfinished(&batch.roots);
        *tally = Some(Tally::of_entries(&batch.roots, reviewed(&run.bins)));
        let status = batch.roots.iter().map(|root| root.status).max();
        // Without a single report nothing is known to be deleted.
        let mut result = item(target_id, status.unwrap_or(RootStatus::Failed));
        let mut left: Vec<_> = batch
            .roots
            .iter()
            .filter(|root| root.status != RootStatus::Overwritten)
            .map(|root| TrashEntry {
                name: names.remove(&root.target_id),
                left: TrashLeft::of(root),
                result: root.clone(),
            })
            .collect();
        left.sort_by_key(|entry| Reverse(entry.result.status));
        entries.append(&mut left);
        add_up(&mut result, batch.roots);
        Ok(result)
    }

    /// The original names of the reviewed entries, by the id the deletion
    /// reports them by. `None` when stopped.
    fn names(
        &self,
        reviewed: &[BinSelection],
    ) -> Result<Option<HashMap<String, EntryName>>, TrashReason> {
        let Some(bins) = (self.trash.list)(self.cancel)? else {
            return Ok(None);
        };
        let mut names = HashMap::new();
        for bin in bins {
            let Some(selection) = reviewed
                .iter()
                .find(|selection| selection.drive == bin.drive)
            else {
                continue;
            };
            let wanted: HashSet<&String> = selection.items.iter().collect();
            for entry in bin
                .entries
                .iter()
                .filter(|entry| wanted.contains(&entry.id))
            {
                if self.cancel.is_cancelled() {
                    return Ok(None);
                }
                names.insert(format!("{}|{}", bin.drive, entry.id), entry.name());
            }
        }
        Ok(Some(names))
    }
}

/// How many entries of the bins a run takes.
pub(super) fn reviewed(bins: &[BinSelection]) -> usize {
    bins.iter().map(|bin| bin.items.len()).sum()
}

/// The Trash that could not be listed: nothing of it was deleted.
fn unlisted(target_id: &str, reason: TrashReason) -> RootResultDto {
    let mut result = item(target_id, RootStatus::Failed);
    result.failures.push(FileFailureDto {
        path: String::new(),
        reason: trash_failure(reason),
        content_overwritten: false,
        detail: "the Recycle Bin or Trash cannot be listed".to_string(),
    });
    result
}

/// The entries that failed or were not started. The engine reports each as
/// `{drive}|{id}`; an id holds no `|`.
fn unfinished(results: &[RootResultDto]) -> Vec<BinSelection> {
    let mut bins: Vec<BinSelection> = Vec::new();
    let left = results
        .iter()
        .filter(|result| matches!(result.status, RootStatus::Failed | RootStatus::NotStarted));
    for (drive, id) in left.filter_map(|result| result.target_id.rsplit_once('|')) {
        match bins.iter_mut().find(|bin| bin.drive == drive) {
            Some(bin) => bin.items.push(id.to_string()),
            None => bins.push(BinSelection {
                drive: drive.to_string(),
                items: vec![id.to_string()],
            }),
        }
    }
    bins
}
