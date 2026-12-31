//! What follows from the results of a run: what leaves the presets, and the
//! numbers the interface shows.

use std::collections::HashSet;

use knockknock_engine::shredder::root_execution::types::{RootResultDto, RootStatus, TargetKind};
use knockknock_engine::shredder::types::{RecoverableReason, WriteCheckOutcome};

use super::{trash, TrashLeft, UnknownItem};
use crate::core::review::Run;
use crate::core::vault::{Item, PresetStore, SaveError, SaveOutcome};

/// What a run did to the presets. It never changes a deletion result.
#[derive(Debug)]
pub enum ListUpdate {
    /// Nothing that a preset holds was deleted.
    Unchanged,
    Saved(SaveOutcome),
    /// The deleted items are out of the presets in memory only, and the next
    /// save includes that. Until then the saved list still holds them.
    NotSaved(SaveError),
    /// It broke off without a report: the presets, in memory or saved, may
    /// still hold what was deleted.
    Broke,
}

/// Take what is really gone out of every preset that holds it, and save. A
/// browser profile and the Trash are choices that stay, not paths that
/// disappear: only paths ever leave.
pub(super) fn drop_removed(
    presets: &PresetStore,
    run: &Run,
    results: &[RootResultDto],
) -> ListUpdate {
    let gone: HashSet<&str> = results
        .iter()
        .filter(|result| {
            result.root_removed
                && matches!(
                    result.status,
                    RootStatus::Overwritten | RootStatus::MayBeRecoverable
                )
        })
        .flat_map(|result| run.paths(&result.target_id))
        .collect();
    let mut changed = false;
    for preset in presets.presets() {
        let items: Vec<Item> = preset
            .items
            .into_iter()
            .filter(|item| matches!(item, Item::Path { path, .. } if gone.contains(path.as_str())))
            .collect();
        // The only refusal possible during a run is for a preset that is not
        // there any more, which holds nothing.
        if !items.is_empty() {
            changed |= presets.remove_items(&preset.id, &items).is_ok();
        }
    }
    if !changed {
        return ListUpdate::Unchanged;
    }
    match presets.flush() {
        Ok(saved) => ListUpdate::Saved(saved),
        Err(error) => ListUpdate::NotSaved(error),
    }
}

/// How many of one sort ended how, worst first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Failed, or nothing is known because the deletion broke off.
    pub not_deleted: usize,
    pub not_started: usize,
    /// A Stop came while it was being deleted.
    pub stopped: usize,
    /// Reported without a failure, but its removal was not confirmed.
    pub unconfirmed: usize,
    pub may_be_recoverable: usize,
    pub overwritten: usize,
    /// Links of the Trash. They hold no data, so nothing was overwritten.
    pub links_removed: usize,
}

/// The files inside the items of a run, as the engine counted them. An item of
/// which nothing is known, or that was never looked into, adds none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileTotals {
    pub not_deleted: u64,
    pub not_started: u64,
    pub may_be_recoverable: u64,
    pub overwritten: u64,
}

/// The numbers of a finished run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    /// Selected files and folders.
    pub items: Tally,
    pub profiles: Tally,
    /// Entries of the bins.
    pub trash: Tally,
    pub files: FileTotals,
    /// The worst of all items.
    pub write_check: WriteCheckOutcome,
}

impl Default for Totals {
    fn default() -> Self {
        Self {
            items: Tally::default(),
            profiles: Tally::default(),
            trash: Tally::default(),
            files: FileTotals::default(),
            write_check: WriteCheckOutcome::NotRun,
        }
    }
}

impl Totals {
    /// `entries` is the count of the bin entries, when their deletion reported.
    pub(super) fn of(
        run: &Run,
        results: &[RootResultDto],
        unknown: &[UnknownItem],
        entries: Option<Tally>,
    ) -> Self {
        let mut totals = Self {
            trash: entries.unwrap_or_default(),
            ..Self::default()
        };
        let is_trash = |id: &str| run.trash_target.as_deref() == Some(id);
        let is_profile = |id: &str| run.profiles.iter().any(|target| target.target_id == id);
        for result in results {
            totals.files.not_deleted += result.files_failed;
            totals.files.not_started += result.files_not_started;
            totals.files.may_be_recoverable += result.files_may_be_recoverable;
            totals.files.overwritten += result.files_overwritten;
            totals.write_check = totals.write_check.max(result.write_check);
            let id = result.target_id.as_str();
            if is_trash(id) {
                // Without a report on its entries, all share its fate.
                if entries.is_none() {
                    let count = trash::reviewed(&run.bins);
                    match result.status {
                        RootStatus::NotStarted => totals.trash.not_started = count,
                        _ => totals.trash.not_deleted = count,
                    }
                }
            } else if is_profile(id) {
                // The folder of a profile stays.
                totals.profiles.count(result, false);
            } else {
                totals.items.count(result, true);
            }
        }
        for item in unknown {
            if is_trash(&item.target_id) {
                totals.trash = Tally {
                    not_deleted: trash::reviewed(&run.bins),
                    ..Tally::default()
                };
            } else if is_profile(&item.target_id) {
                totals.profiles.not_deleted += 1;
            } else {
                totals.items.not_deleted += 1;
            }
        }
        totals
    }
}

impl Tally {
    /// `removes`: whether the item itself goes when it is deleted.
    fn count(&mut self, result: &RootResultDto, removes: bool) {
        let processed = [
            result.files_overwritten,
            result.files_may_be_recoverable,
            result.files_failed,
            result.directories_removed,
            result.links_removed,
            result.bytes_overwritten,
        ]
        .iter()
        .any(|count| *count > 0);
        // The folder of a profile stays, so only the reason tells that a
        // removal inside it was not confirmed.
        let unconfirmed = if removes {
            !result.root_removed
        } else {
            result
                .recoverable_reasons
                .iter()
                .any(|count| count.reason == RecoverableReason::RemovalNotConfirmed)
        };
        let slot = match result.status {
            RootStatus::Failed => &mut self.not_deleted,
            RootStatus::NotStarted if processed => &mut self.stopped,
            RootStatus::NotStarted => &mut self.not_started,
            _ if unconfirmed => &mut self.unconfirmed,
            RootStatus::MayBeRecoverable => &mut self.may_be_recoverable,
            RootStatus::Overwritten => &mut self.overwritten,
        };
        *slot += 1;
    }

    /// The `reviewed` entries of the bins, from the engine's report on them.
    pub(super) fn of_entries(results: &[RootResultDto], reviewed: usize) -> Self {
        let mut tally = Self::default();
        let mut seen = HashSet::new();
        // The engine names an entry `{drive}|{id}`; anything else is a name list.
        for result in results
            .iter()
            .filter(|result| result.target_id.contains('|') && seen.insert(&result.target_id))
        {
            if result.kind == TargetKind::BinLink
                && result.root_removed
                && result.status <= RootStatus::MayBeRecoverable
            {
                tally.links_removed += 1;
            } else {
                tally.count(result, true);
            }
        }
        // An entry still in the bin is not deleted, whatever its status says,
        // and neither is one without a report.
        tally.not_deleted += std::mem::take(&mut tally.unconfirmed);
        tally.not_deleted += reviewed.saturating_sub(seen.len());
        tally
    }
}

impl TrashLeft {
    pub(super) fn of(result: &RootResultDto) -> Self {
        // Content that is gone fails only through its record.
        let record = !result.target_id.contains('|')
            || (result.root_removed && result.status == RootStatus::Failed);
        if record {
            Self::Record
        } else {
            Self::Content
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::run::{blank, ReasonCountDto};

    fn result(id: &str, status: RootStatus, removed: bool) -> RootResultDto {
        let mut result = blank(id, "", status, TargetKind::File);
        result.root_removed = removed;
        result
    }

    #[test]
    fn a_count_never_says_more_than_the_status() {
        let mut stopped = result("", RootStatus::NotStarted, false);
        stopped.files_overwritten = 1;
        let mut tally = Tally::default();
        for one in [
            stopped,
            result("", RootStatus::NotStarted, false),
            result("", RootStatus::Failed, true),
            result("", RootStatus::Overwritten, false),
            result("", RootStatus::MayBeRecoverable, true),
            result("", RootStatus::Overwritten, true),
        ] {
            tally.count(&one, true);
        }

        assert_eq!(
            tally,
            Tally {
                not_deleted: 1,
                not_started: 1,
                stopped: 1,
                unconfirmed: 1,
                may_be_recoverable: 1,
                overwritten: 1,
                links_removed: 0,
            }
        );
    }

    /// The folder of a profile stays, so only the reason tells that a file in
    /// it may not be gone.
    #[test]
    fn an_unconfirmed_removal_in_a_profile_is_not_counted_as_removed() {
        let mut profile = result("", RootStatus::MayBeRecoverable, false);
        profile.recoverable_reasons = vec![ReasonCountDto {
            reason: RecoverableReason::RemovalNotConfirmed,
            count: 1,
        }];
        let mut tally = Tally::default();

        tally.count(&profile, false);

        assert_eq!((tally.unconfirmed, tally.may_be_recoverable), (1, 0));
    }

    #[test]
    fn a_bin_entry_is_counted_once_and_only_when_it_is_gone() {
        let mut link = result("C:|link", RootStatus::Overwritten, true);
        link.kind = TargetKind::BinLink;
        let results = [
            link,
            result("C:|kept", RootStatus::Overwritten, false),
            result("C:|gone", RootStatus::Overwritten, true),
            result("C:|gone", RootStatus::Failed, false),
            result("a name list", RootStatus::Failed, false),
        ];

        let tally = Tally::of_entries(&results, 4);

        assert_eq!(
            tally,
            Tally {
                // The one still there, and the one without a report.
                not_deleted: 2,
                overwritten: 1,
                links_removed: 1,
                ..Tally::default()
            }
        );
    }

    #[test]
    fn what_is_left_of_an_entry_is_told_apart() {
        let left = |id, status, removed| TrashLeft::of(&result(id, status, removed));

        assert_eq!(left("C:|a", RootStatus::Failed, true), TrashLeft::Record);
        assert_eq!(left("list", RootStatus::Failed, false), TrashLeft::Record);
        assert_eq!(left("C:|a", RootStatus::Failed, false), TrashLeft::Content);
        assert_eq!(
            left("C:|a", RootStatus::MayBeRecoverable, true),
            TrashLeft::Content
        );
    }
}
