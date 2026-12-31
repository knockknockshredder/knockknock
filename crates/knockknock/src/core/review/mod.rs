//! From the selected presets to a frozen review, and from the review to the
//! list a run may work on. Nothing is deleted or closed here.
//!
//! A view names presets and shows the [`Review`]. It cannot build or change one,
//! and [`Reviews::take`] is the only way to a run, so nothing that was not
//! reviewed can be deleted.
//!
//! - `admin`: what of a review needs administrator rights.
//! - `build`: reading what is selected now and freezing it.
//! - `take`: what of a frozen review may still run.
//! - `surroundings`: what of this computer a review looks at.

mod admin;
mod build;
mod surroundings;
mod take;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use knockknock_engine::elevated::HelperItem;
use knockknock_engine::shredder::review::BrowserToClose;
use knockknock_engine::shredder::types::DeletionPolicy;

#[cfg(any(test, feature = "driver"))]
use super::computer::StandIns;
use super::scan::{FailureReason, TrashBin, TrashReason};
use super::settings::{stored, Settings};
use super::vault::{Item, Mark, Preset, PresetId, PresetStore};
use super::{DataDir, DeletionMethod, WriteCheck};

pub use admin::Counted;
#[cfg(test)]
pub(in crate::core) use surroundings::Drives;
use surroundings::Surroundings;
pub use take::{LeftOut, LeftOutReason, Retry, TakeError};
pub(in crate::core) use take::{ProfileTarget, Run};

/// Names one review. It says nothing about its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewId(u64);

/// What a review is made of. It never carries paths, kinds or options.
pub enum Source {
    Presets(Vec<PresetId>),
    /// The items of a finished run that are still there.
    Retry(Retry),
}

/// Why there is no usable review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("a newer review was asked for")]
    Superseded,
    #[error("the presets are not open")]
    PresetsNotOpen,
    #[error("the settings cannot be read")]
    Settings,
    #[error("the protected locations cannot be read")]
    Protection(FailureReason),
    #[error("the Recycle Bin or Trash cannot be listed")]
    Trash(TrashReason),
}

/// Why an item of the review is not part of the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Excluded {
    Refused(FailureReason),
    /// There is nothing to delete in any bin that can be read.
    TrashEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Included,
    Excluded(Excluded),
}

/// Why a review cannot be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    NothingSelected,
    /// Every selected item is excluded.
    NothingIncluded,
}

/// One thing of the selection, once.
#[derive(Debug)]
pub struct ReviewItem {
    target_id: String,
    item: Item,
    /// Where it is listed, with the spelling and kind it has there.
    holders: Vec<(PresetId, Item)>,
    /// Selected items inside this one, which its deletion takes along.
    covered: Vec<(PresetId, Item)>,
    status: Status,
    forecast: Option<knockknock_engine::shredder::types::RecoverableReason>,
    protected: Option<FailureReason>,
    browser_data: Vec<&'static str>,
}

impl ReviewItem {
    /// What the run reports this item by.
    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// The kind of a path is the one found on disk at the review.
    pub fn item(&self) -> &Item {
        &self.item
    }

    pub fn presets(&self) -> Vec<&PresetId> {
        let mut found: Vec<&PresetId> = Vec::new();
        for (preset, _) in &self.holders {
            if !found.contains(&preset) {
                found.push(preset);
            }
        }
        found
    }

    pub fn covers(&self) -> Vec<&Item> {
        let mut found: Vec<&Item> = Vec::new();
        for (_, item) in &self.covered {
            if !found.contains(&item) {
                found.push(item);
            }
        }
        found
    }

    /// The browsers whose data this item holds or is part of. It is deleted
    /// only while each of them is confirmed closed.
    pub fn browser_data(&self) -> &[&'static str] {
        &self.browser_data
    }

    pub fn status(&self) -> Status {
        self.status
    }

    /// Why the data may stay recoverable; `None` when overwriting in place is
    /// expected, or nothing was forecast.
    pub fn forecast(&self) -> Option<knockknock_engine::shredder::types::RecoverableReason> {
        self.forecast
    }

    /// A protected location that will be deleted because protection is off. The
    /// confirmation has to name it.
    pub fn protected(&self) -> Option<FailureReason> {
        self.protected
    }
}

/// How many things of each sort a run would take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub files: usize,
    pub folders: usize,
    pub profiles: usize,
    /// Entries of the bins.
    pub trash: usize,
    pub clipboard: bool,
}

#[derive(Debug)]
struct Frozen {
    id: ReviewId,
    items: Vec<ReviewItem>,
    policy: DeletionPolicy,
    legacy_replaced: bool,
    protect_system_files: bool,
    bins: Vec<TrashBin>,
    /// What of the bins a run takes: the entries listed at the review.
    selection: Vec<knockknock_engine::trash::BinSelection>,
    trash_refused: Vec<(String, FailureReason)>,
    read_only: Vec<String>,
    browsers_to_close: Vec<BrowserToClose>,
    free_space: bool,
    restart_to_finish: bool,
    shadow_copies_possible: bool,
    blocker: Option<Blocker>,
    mark: Mark,
}

/// A frozen review to show.
#[derive(Debug)]
pub struct Review(Arc<Frozen>);

impl Review {
    pub fn id(&self) -> ReviewId {
        self.0.id
    }

    pub fn items(&self) -> &[ReviewItem] {
        &self.0.items
    }

    pub fn method(&self) -> DeletionMethod {
        self.0.policy.method
    }

    /// The stored method does not fit these drives, so Automatic is used.
    pub fn legacy_replaced(&self) -> bool {
        self.0.legacy_replaced
    }

    pub fn write_check(&self) -> WriteCheck {
        self.0.policy.write_check
    }

    pub fn protect_system_files(&self) -> bool {
        self.0.protect_system_files
    }

    /// The bins as they were listed, also those that could not be read.
    pub fn bins(&self) -> &[TrashBin] {
        &self.0.bins
    }

    /// Entries of the bins that deletion will refuse.
    pub fn trash_refused(&self) -> &[(String, FailureReason)] {
        &self.0.trash_refused
    }

    pub fn read_only(&self) -> &[String] {
        &self.0.read_only
    }

    /// The running browsers that a run closes first: those of the chosen
    /// profiles, and those whose data a chosen file or folder holds or lies in.
    /// [`ReviewItem::browser_data`] says which item needs which.
    pub fn browsers_to_close(&self) -> &[BrowserToClose] {
        &self.0.browsers_to_close
    }

    pub fn free_space_cleanup_offered(&self) -> bool {
        self.0.free_space
    }

    pub fn restart_to_finish(&self) -> bool {
        self.0.restart_to_finish
    }

    pub fn shadow_copies_possible(&self) -> bool {
        self.0.shadow_copies_possible
    }

    pub fn blocker(&self) -> Option<Blocker> {
        self.0.blocker
    }

    pub fn counts(&self) -> Counts {
        use super::vault::PathKind;
        let mut counts = Counts::default();
        for entry in &self.0.items {
            if entry.status != Status::Included {
                continue;
            }
            match entry.item {
                Item::Path {
                    kind: PathKind::Directory,
                    ..
                } => counts.folders += 1,
                Item::Path { .. } => counts.files += 1,
                Item::BrowserProfile { .. } => counts.profiles += 1,
                Item::RecycleBin => {
                    counts.trash = self.0.bins.iter().map(|bin| bin.items.len()).sum();
                }
                Item::Clipboard => counts.clipboard = true,
            }
        }
        counts
    }
}

#[derive(Default)]
struct Latest {
    /// The number of the last review asked for.
    asked: u64,
    ready: Option<Arc<Frozen>>,
    /// What the helper may be given for the ready review. Empty until counted.
    admin: Vec<HelperItem>,
    /// What the ready review was asked for, read before it was made.
    seen: Option<Seen>,
}

/// The presets and settings a confirmation was shown for.
#[derive(PartialEq)]
struct Seen {
    presets: Vec<Preset>,
    settings: Settings,
}

struct Shared {
    dir: DataDir,
    presets: PresetStore,
    surroundings: Surroundings,
    latest: Mutex<Latest>,
}

/// One per app; clones share the same review.
#[derive(Clone)]
pub struct Reviews(Arc<Shared>);

/// A review asked for and not yet made.
#[must_use = "the review is made by `run`"]
pub struct Pending {
    shared: Arc<Shared>,
    id: ReviewId,
    source: Source,
}

impl Reviews {
    /// Of this computer. The interface gets it from [`super::computer::Computer`].
    pub(in crate::core) fn new(dir: DataDir, presets: PresetStore) -> Self {
        Self::with(dir, presets, Surroundings::system())
    }

    fn with(dir: DataDir, presets: PresetStore, surroundings: Surroundings) -> Self {
        Self(Arc::new(Shared {
            dir,
            presets,
            surroundings,
            latest: Mutex::default(),
        }))
    }

    /// A folder in place of this computer.
    #[cfg(any(test, feature = "driver"))]
    pub(in crate::core) fn standing_in_folder(
        dir: DataDir,
        presets: PresetStore,
        stand_ins: &Arc<StandIns>,
    ) -> Self {
        Self::with(dir, presets, Surroundings::demo(stand_ins))
    }

    /// Temporary folders in place of the bins and the browser profiles.
    #[cfg(test)]
    pub(in crate::core) fn standing_in(
        dir: DataDir,
        presets: PresetStore,
        listed: impl Fn() -> Vec<super::scan::ListedBin> + Send + Sync + 'static,
        profiles: Vec<std::path::PathBuf>,
        open: impl Fn(&str) -> bool + Send + Sync + 'static,
        drives: Arc<Drives>,
    ) -> Self {
        let root = dir.path().parent().expect("a folder above").to_path_buf();
        Self::with(
            dir,
            presets,
            Surroundings::standing_in(root, listed, profiles, open, drives),
        )
    }

    /// Call it on the interface thread, so that reviews are numbered in the
    /// order they were asked for. From here on every earlier review is unusable.
    pub fn request(&self, source: Source) -> Pending {
        let mut latest = self.0.latest();
        latest.asked += 1;
        latest.ready = None;
        latest.admin = Vec::new();
        // There are no cleanup records to drop here: a run holds its own and
        // hands them over only to clean up, so that this cannot take them from
        // a run in progress.
        Pending {
            shared: self.0.clone(),
            id: ReviewId(latest.asked),
            source,
        }
    }
}

impl Pending {
    pub fn id(&self) -> ReviewId {
        self.id
    }

    /// Reads the drives, so call it off the interface thread.
    pub fn run(self) -> Result<Review, ReviewError> {
        // Read first, so that a change during the review counts as one.
        let seen = match &self.source {
            Source::Presets(selected) => self.shared.seen(selected),
            Source::Retry(retry) => {
                let held: Vec<PresetId> = retry.items.iter().map(|(id, _)| id.clone()).collect();
                self.shared.seen(&held)
            }
        };
        let built = build::build(&self.shared, self.id, self.source);
        let mut latest = self.shared.latest();
        if latest.asked != self.id.0 {
            return Err(ReviewError::Superseded);
        }
        let frozen = Arc::new(built?);
        latest.ready = Some(frozen.clone());
        latest.seen = seen;
        Ok(Review(frozen))
    }
}

impl Reviews {
    /// Drops the review and the one being made: neither can be started.
    pub fn discard(&self) {
        let mut latest = self.0.latest();
        latest.asked += 1;
        latest.ready = None;
        latest.admin = Vec::new();
    }

    /// Whether `selected` and the settings are still what review `id` was made
    /// of. `true` for a review that is not the ready one: `take` refuses it.
    pub(in crate::core) fn is_current(&self, id: ReviewId, selected: &[PresetId]) -> bool {
        let now = self.0.seen(selected);
        let latest = self.0.latest();
        if latest.ready.as_ref().is_none_or(|ready| ready.id != id) {
            return true;
        }
        now.is_some() && now == latest.seen
    }
}

impl Shared {
    /// `None` when the presets are closed or the settings cannot be read.
    fn seen(&self, selected: &[PresetId]) -> Option<Seen> {
        let mut presets = self.presets.snapshot()?.0;
        presets.retain(|preset| selected.contains(&preset.id));
        Some(Seen {
            presets,
            settings: stored(&self.dir).ok()?,
        })
    }

    fn latest(&self) -> MutexGuard<'_, Latest> {
        self.latest.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
