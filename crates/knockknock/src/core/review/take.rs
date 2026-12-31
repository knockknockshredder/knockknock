//! What of a frozen review may still run.

use knockknock_engine::elevated::HelperItem;
use knockknock_engine::shredder::policy::ProtectedLocations;
use knockknock_engine::shredder::root_execution::types::{ExecuteRootRequest, ExecuteRootsRequest};
use knockknock_engine::shredder::types::DeletionPolicy;
use knockknock_engine::trash::BinSelection;

use super::{Blocker, ReviewId, Reviews, Status};
use crate::core::scan::{protection_from, FailureReason, Protection};
use crate::core::settings::stored_protect_system_files;
use crate::core::vault::{Item, Mark, PresetId, Since};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOutReason {
    /// Taken out of its presets, or its preset removed or deselected.
    Removed,
    /// It was to go with a folder that is now left alone.
    OuterRemoved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub item: Item,
    pub reason: LeftOutReason,
}

/// Why the review gives no run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TakeError {
    #[error("the review was replaced or already used")]
    Stale,
    #[error("the review cannot be started")]
    NotStartable(Blocker),
    #[error("the presets are not open, or were opened again")]
    PresetsNotOpen,
    #[error("the protected locations cannot be read")]
    Protection(FailureReason),
    #[error("nothing of the review is left to delete")]
    NothingLeft,
}

#[derive(Debug, Clone)]
pub(in crate::core) struct ProfileTarget {
    pub target_id: String,
    pub browser_id: String,
    pub profile_path: String,
    /// Where it was listed at the review.
    pub holders: Vec<(PresetId, Item)>,
}

impl ProfileTarget {
    pub fn item(&self) -> Item {
        Item::BrowserProfile {
            browser_id: self.browser_id.clone(),
            profile_path: self.profile_path.clone(),
        }
    }
}

/// Everything a run may work on. There is no other source for it.
#[derive(Debug)]
pub(in crate::core) struct Run {
    pub roots: ExecuteRootsRequest,
    pub profiles: Vec<ProfileTarget>,
    pub bins: Vec<BinSelection>,
    /// The target id of the Trash item, when bins are part of the run.
    pub trash_target: Option<String>,
    /// Where the Trash was listed at the review.
    pub trash_holders: Vec<(PresetId, Item)>,
    /// The reviewed entries not known to be deleted: all of them until the
    /// deletion reports.
    pub trash_unfinished: Vec<BinSelection>,
    /// The interface empties it once it hears that the run has started. It has
    /// no result here, so it is never retried and stays in its presets.
    pub clipboard: bool,
    pub policy: DeletionPolicy,
    pub free_space_offered: bool,
    pub protection: Protection,
    pub left_out: Vec<LeftOut>,
    /// The browsers the review said would be closed.
    pub close: Vec<String>,
    /// What needs administrator rights and the helper may be given, as counted
    /// for this review.
    pub admin: Vec<HelperItem>,
    listed: Vec<(String, Vec<(PresetId, Item)>)>,
    mark: Mark,
    selected: Vec<PresetId>,
}

/// The items of a finished run that are to be reviewed again. Only the core
/// makes it.
#[derive(Debug, Clone)]
pub struct Retry {
    pub(super) items: Vec<(PresetId, Item)>,
    /// Of the Trash, only these entries are reviewed again.
    pub(super) bins: Vec<BinSelection>,
}

impl Run {
    pub fn leave_out(&mut self, item: &Item, reason: LeftOutReason) {
        let left = LeftOut {
            item: item.clone(),
            reason,
        };
        if !self.left_out.contains(&left) {
            self.left_out.push(left);
        }
    }

    /// The paths the deletion of this target takes: its own, and those of the
    /// selected items inside it.
    pub fn paths<'a>(&'a self, target_id: &'a str) -> impl Iterator<Item = &'a str> {
        self.listed
            .iter()
            .filter(move |(target, _)| target == target_id)
            .flat_map(|(_, items)| items)
            .filter_map(|(_, item)| match item {
                Item::Path { path, .. } => Some(path.as_str()),
                _ => None,
            })
    }

    /// `unfinished`: the target ids that failed or were not started.
    pub fn retry(&self, unfinished: &[&str]) -> Retry {
        let items = self
            .listed
            .iter()
            .filter(|(target, _)| unfinished.contains(&target.as_str()))
            .flat_map(|(_, items)| items.iter().cloned())
            .collect();
        let bins = match &self.trash_target {
            Some(target) if unfinished.contains(&target.as_str()) => self.trash_unfinished.clone(),
            _ => Vec::new(),
        };
        Retry { items, bins }
    }
}

/// Whether a selected preset still holds what it held at the review. The one
/// test of that, before a run and during it.
fn holds(now: &Since, selected: &[PresetId], (preset, item): &(PresetId, Item)) -> bool {
    selected.contains(preset) && now.still_holds(preset, item)
}

impl Reviews {
    /// Whether one of these still holds what the run took from them.
    pub(in crate::core) fn still_holds(&self, run: &Run, holders: &[(PresetId, Item)]) -> bool {
        self.0
            .presets
            .since(run.mark)
            .is_some_and(|now| holders.iter().any(|held| holds(&now, &run.selected, held)))
    }

    /// The last check before execution, so call it at the last moment. A review
    /// works once, also when this refuses. `selected` are the presets selected
    /// now; they can only take items out of the run.
    pub(in crate::core) fn take(
        &self,
        id: ReviewId,
        selected: &[PresetId],
    ) -> Result<Run, TakeError> {
        let (frozen, admin) = {
            let mut latest = self.0.latest();
            let frozen = latest
                .ready
                .take_if(|review| review.id == id)
                .ok_or(TakeError::Stale)?;
            (frozen, std::mem::take(&mut latest.admin))
        };
        if let Some(blocker) = frozen.blocker {
            return Err(TakeError::NotStartable(blocker));
        }
        let now = self
            .0
            .presets
            .since(frozen.mark)
            .ok_or(TakeError::PresetsNotOpen)?;
        let holds = |held: &(PresetId, Item)| holds(&now, selected, held);
        let mut run = Run {
            roots: ExecuteRootsRequest { roots: Vec::new() },
            profiles: Vec::new(),
            bins: Vec::new(),
            trash_target: None,
            trash_holders: Vec::new(),
            trash_unfinished: Vec::new(),
            clipboard: false,
            policy: frozen.policy,
            free_space_offered: frozen.free_space,
            protection: protection_from(
                ProtectedLocations::detect,
                frozen.protect_system_files || stored_protect_system_files(&self.0.dir),
            )
            .map_err(TakeError::Protection)?,
            left_out: Vec::new(),
            close: frozen
                .browsers_to_close
                .iter()
                .map(|browser| browser.browser_id.clone())
                .collect(),
            admin,
            listed: Vec::new(),
            mark: frozen.mark,
            selected: selected.to_vec(),
        };
        for entry in &frozen.items {
            if entry.status != Status::Included {
                continue;
            }
            if !entry.holders.iter().any(holds) {
                run.leave_out(&entry.item, LeftOutReason::Removed);
                // Not reviewed on their own, so they are not run on their own.
                for (_, item) in entry.covered.iter().filter(|covered| holds(covered)) {
                    run.leave_out(item, LeftOutReason::OuterRemoved);
                }
                continue;
            }
            let target_id = entry.target_id.clone();
            match &entry.item {
                Item::Path { path, kind } => run.roots.roots.push(ExecuteRootRequest {
                    target_id: target_id.clone(),
                    path: path.clone(),
                    kind: (*kind).into(),
                }),
                Item::BrowserProfile {
                    browser_id,
                    profile_path,
                } => run.profiles.push(ProfileTarget {
                    target_id: target_id.clone(),
                    browser_id: browser_id.clone(),
                    profile_path: profile_path.clone(),
                    holders: entry.holders.clone(),
                }),
                Item::RecycleBin => {
                    run.bins = frozen.selection.clone();
                    run.trash_target = Some(target_id.clone());
                    run.trash_holders = entry.holders.clone();
                    run.trash_unfinished = run.bins.clone();
                }
                Item::Clipboard => {
                    run.clipboard = true;
                    continue;
                }
            }
            let listed = entry.holders.iter().chain(&entry.covered).cloned();
            run.listed.push((target_id, listed.collect()));
        }
        if run.listed.is_empty() && !run.clipboard {
            return Err(TakeError::NothingLeft);
        }
        Ok(run)
    }
}
