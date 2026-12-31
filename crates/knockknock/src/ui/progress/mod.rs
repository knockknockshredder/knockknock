use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::core::run::{
    End, FileOutcome, Finished, RootResultDto, RootStatus, RunEvent, Step, UnknownItem,
};
use crate::ui::model::Kind;

/// One selected item to track.
#[derive(Debug, Clone)]
pub struct ProgressItem {
    pub path: Option<PathBuf>,
    pub kind: Kind,
    pub files: u64,
    /// Lies inside another selected item and is counted by that item.
    pub covered: bool,
}

/// Where a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Deleting,
    Stopping,
    CleaningUp,
    Over,
}

/// What is known about one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    Waiting,
    Working,
    Done(DoneState),
}

/// The end state of one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoneState {
    Overwritten,
    MayBeRecoverable,
    NotDeleted,
    NotStarted,
    /// Of the clipboard: emptied, which is nothing overwritten.
    Cleared,
    /// The run broke off before this item reported.
    Unknown,
}

/// Counts for one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub overwritten: u64,
    pub may_be_recoverable: u64,
    pub not_deleted: u64,
    pub not_started: u64,
}

impl Counts {
    fn from_result(result: &RootResultDto) -> Self {
        Self {
            overwritten: result.files_overwritten,
            may_be_recoverable: result.files_may_be_recoverable,
            not_deleted: result.files_failed,
            not_started: result.files_not_started,
        }
    }

    fn processed(self) -> u64 {
        self.overwritten + self.may_be_recoverable + self.not_deleted
    }
}

/// A snapshot of one item.
#[derive(Debug, Clone, Copy)]
pub struct ItemView {
    pub kind: Kind,
    pub total_files: u64,
    pub counts: Counts,
    pub awaiting: u64,
    pub state: ItemState,
}

impl ItemView {
    pub fn processed(&self) -> u64 {
        self.counts.processed()
    }
}

/// The file being worked on now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub path: Arc<Path>,
    pub step: Step,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

#[derive(Debug, Clone)]
struct ItemSlot {
    path: Option<PathBuf>,
    kind: Kind,
    total_files: u64,
    counts: Counts,
    awaiting: u64,
    state: ItemState,
    saw_file: bool,
    has_result: bool,
    covered: bool,
    /// Not part of this run (kept from a previous run for display only).
    excluded: bool,
    /// Files the runs before this new try deleted.
    before: Counts,
}

impl ItemSlot {
    fn new(item: ProgressItem) -> Self {
        Self {
            path: item.path,
            kind: item.kind,
            total_files: item.files,
            counts: Counts::default(),
            awaiting: 0,
            state: ItemState::Waiting,
            saw_file: false,
            has_result: false,
            covered: item.covered,
            excluded: false,
            before: Counts::default(),
        }
    }

    fn view(&self) -> ItemView {
        ItemView {
            kind: self.kind,
            total_files: self.before.processed() + self.total_files,
            counts: Counts {
                overwritten: self.before.overwritten + self.counts.overwritten,
                may_be_recoverable: self.before.may_be_recoverable + self.counts.may_be_recoverable,
                ..self.counts
            },
            awaiting: self.awaiting,
            state: self.state,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lookup {
    Item(usize),
    Trash,
    Unplaced,
}

/// What a new try takes up again, with the files still there. None is the Trash.
pub type Again = HashMap<Option<PathBuf>, u64>;

/// Progress of a real deletion, fed by run events.
#[derive(Debug)]
pub struct RunProgress {
    items: Vec<ItemSlot>,
    exact: HashMap<PathBuf, usize>,
    trash_index: Option<usize>,
    phase: Phase,
    current: Option<Current>,
    /// Files overwritten/checked but not yet reported with a File result.
    awaiting: HashSet<Arc<Path>>,
    unplaced: Counts,
    unplaced_awaiting: u64,
    total_files: u64,
    clean_end: bool,
    waiting_for_permission: bool,
}

impl RunProgress {
    pub fn new(items: impl IntoIterator<Item = ProgressItem>) -> Self {
        Self::of(items.into_iter().map(ItemSlot::new).collect())
    }

    /// For a new try: an item outside it keeps the end it had and does not
    /// count. Matched by path, as the presets may have changed since.
    pub fn again(items: impl IntoIterator<Item = ProgressItem>, again: &Again, old: &Self) -> Self {
        // The clipboard and the Trash both have no path.
        let ended: HashMap<_, _> = old
            .items
            .iter()
            .filter(|slot| !slot.covered)
            .map(|slot| ((slot.kind == Kind::Clipboard, &slot.path), slot))
            .collect();
        let slot = |mut item: ProgressItem| {
            let clipboard = item.kind == Kind::Clipboard;
            let path = item.path.clone();
            let ended = ended.get(&(clipboard, &path));
            // Never part of a new try.
            if let Some(&files) = again.get(&item.path).filter(|_| !clipboard) {
                item.files = files;
                let mut slot = ItemSlot::new(item);
                if let Some(ended) = ended {
                    let counts = ended.view().counts;
                    slot.before.overwritten = counts.overwritten;
                    slot.before.may_be_recoverable = counts.may_be_recoverable;
                }
                return slot;
            }
            let mut slot = ItemSlot::new(item);
            slot.excluded = true;
            if let Some(ended) = ended {
                slot.before = ended.before;
                slot.counts = ended.counts;
                slot.state = ended.state;
                slot.has_result = ended.has_result;
            }
            slot
        };
        Self::of(items.into_iter().map(slot).collect())
    }

    fn of(items: Vec<ItemSlot>) -> Self {
        let mut exact = HashMap::new();
        let mut trash_index = None;
        let mut total_files = 0u64;
        for (index, item) in items.iter().enumerate() {
            if !item.covered && !item.excluded {
                total_files += item.total_files;
            }
            match &item.path {
                // It has no path either, and is not the Trash.
                None if item.kind == Kind::Clipboard => {}
                Some(path) => {
                    if !item.covered && !item.excluded {
                        exact.insert(path.clone(), index);
                    }
                }
                None => {
                    if !item.excluded {
                        trash_index = Some(index);
                    }
                }
            }
        }
        Self {
            items,
            exact,
            trash_index,
            phase: Phase::Starting,
            current: None,
            awaiting: HashSet::new(),
            unplaced: Counts::default(),
            unplaced_awaiting: 0,
            total_files,
            clean_end: false,
            waiting_for_permission: false,
        }
    }

    pub fn apply(&mut self, event: &RunEvent) {
        match event {
            RunEvent::Started { .. } => {
                self.waiting_for_permission = false;
                self.phase = Phase::Deleting;
            }
            RunEvent::Step { path, step } => {
                self.waiting_for_permission = false;
                self.phase_if_active();
                self.set_current(path.clone(), *step);
                self.mark_working_path(path);
            }
            RunEvent::Progress {
                path, done, total, ..
            } => {
                self.waiting_for_permission = false;
                self.phase_if_active();
                self.set_progress(path.clone(), *done, *total);
                self.mark_working_path(path);
            }
            RunEvent::Warning { .. } => {}
            RunEvent::File { path, outcome, .. } => {
                self.waiting_for_permission = false;
                self.phase_if_active();
                self.record_file(path, *outcome);
            }
            RunEvent::Item(result) => {
                self.waiting_for_permission = false;
                self.phase_if_active();
                self.record_item(result);
            }
            RunEvent::Stopping => {
                self.waiting_for_permission = false;
                self.phase = Phase::Stopping;
            }
            RunEvent::WaitingForPermission => {
                self.waiting_for_permission = true;
            }
            RunEvent::WithoutAdminRights(_) | RunEvent::AdminRightsGiven => {
                self.waiting_for_permission = false;
            }
            RunEvent::DeletedWithAdminRights { .. } => {}
            RunEvent::CleaningUp => {
                self.waiting_for_permission = false;
                self.phase = Phase::CleaningUp;
            }
            RunEvent::Finished(finished) => {
                self.waiting_for_permission = false;
                self.finish(finished);
            }
        }
    }

    pub fn waiting_for_permission(&self) -> bool {
        self.waiting_for_permission
    }

    /// What became of the clipboard, which the interface empties itself.
    pub fn clipboard_done(&mut self, cleared: bool) {
        for item in &mut self.items {
            if item.kind == Kind::Clipboard {
                item.state = ItemState::Done(if cleared {
                    DoneState::Cleared
                } else {
                    DoneState::NotDeleted
                });
                item.has_result = true;
            }
        }
    }

    /// Whether the run holds the clipboard and no file to count.
    pub fn no_files_but_clipboard(&self) -> bool {
        let clipboard = |item: &ItemSlot| item.kind == Kind::Clipboard && !item.excluded;
        self.total_files == 0 && self.items.iter().any(clipboard)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn item(&self, index: usize) -> Option<ItemView> {
        self.items.get(index).map(ItemSlot::view)
    }

    pub fn items_len(&self) -> usize {
        self.items.len()
    }

    pub fn processed(&self) -> u64 {
        let items: u64 = self
            .items
            .iter()
            .filter(|item| !item.excluded)
            .map(|item| item.counts.processed())
            .sum();
        items + self.unplaced.processed()
    }

    pub fn gone_over(&self) -> u64 {
        let items: u64 = self
            .items
            .iter()
            .filter(|item| !item.excluded)
            .map(|item| item.counts.processed() + item.awaiting)
            .sum();
        items + self.unplaced.processed() + self.unplaced_awaiting
    }

    pub fn total(&self) -> u64 {
        self.total_files
    }

    pub fn percent(&self) -> u8 {
        if matches!(self.phase, Phase::Over) && self.clean_end {
            return 100;
        }
        let raw = self.raw_percent();
        if matches!(self.phase, Phase::Over) {
            raw
        } else {
            raw.min(99)
        }
    }

    fn raw_percent(&self) -> u8 {
        if self.total_files == 0 {
            return 0;
        }
        let processed = self.gone_over();
        let ratio = (processed.saturating_mul(100)) / self.total_files;
        ratio.min(100) as u8
    }

    pub fn current(&self) -> Option<&Current> {
        self.current.as_ref()
    }

    /// The step of the current file when it belongs to this item.
    pub fn current_step_for(&self, index: usize) -> Option<Step> {
        let current = self.current.as_ref()?;
        match self.lookup(current.path.as_ref()) {
            Lookup::Item(owner) if owner == index => Some(current.step),
            _ => None,
        }
    }

    /// The item currently being worked on, if any.
    pub fn working_item(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        match self.lookup(current.path.as_ref()) {
            Lookup::Item(index) => Some(index),
            _ => None,
        }
    }

    pub fn processed_in(&self, index: usize) -> u64 {
        self.items
            .get(index)
            .map(|item| item.counts.processed())
            .unwrap_or(0)
    }

    pub fn unplaced(&self) -> Counts {
        self.unplaced
    }

    fn phase_if_active(&mut self) {
        if matches!(self.phase, Phase::Starting) {
            self.phase = Phase::Deleting;
        }
    }

    fn is_awaiting_step(step: Step) -> bool {
        matches!(step, Step::Overwriting { .. } | Step::Checking { .. })
    }

    fn make_awaiting(&mut self, path: Arc<Path>) {
        if self.awaiting.contains(&path) {
            return;
        }
        let lookup = self.lookup(path.as_ref());
        match lookup {
            Lookup::Item(index) => {
                let item = &mut self.items[index];
                if item.has_result {
                    return;
                }
                item.awaiting += 1;
                self.awaiting.insert(path);
            }
            Lookup::Trash => {
                if let Some(index) = self.trash_index {
                    let item = &mut self.items[index];
                    if item.has_result {
                        return;
                    }
                    item.awaiting += 1;
                    self.awaiting.insert(path);
                } else {
                    self.unplaced_awaiting += 1;
                    self.awaiting.insert(path);
                }
            }
            Lookup::Unplaced => {
                self.unplaced_awaiting += 1;
                self.awaiting.insert(path);
            }
        }
    }

    fn take_awaiting(&mut self, path: &Path) {
        if !self.awaiting.remove(path) {
            return;
        }
        match self.lookup(path) {
            Lookup::Item(index) => {
                let item = &mut self.items[index];
                if !item.has_result {
                    item.awaiting = item.awaiting.saturating_sub(1);
                }
            }
            Lookup::Trash => {
                if let Some(index) = self.trash_index {
                    let item = &mut self.items[index];
                    if !item.has_result {
                        item.awaiting = item.awaiting.saturating_sub(1);
                    }
                } else {
                    self.unplaced_awaiting = self.unplaced_awaiting.saturating_sub(1);
                }
            }
            Lookup::Unplaced => {
                self.unplaced_awaiting = self.unplaced_awaiting.saturating_sub(1);
            }
        }
    }

    fn note_current_before(&mut self, path: &Path, next_step: Option<Step>) {
        let Some(current) = self.current.clone() else {
            return;
        };
        if !Self::is_awaiting_step(current.step) {
            return;
        }
        let same_path = current.path.as_ref() == path;
        let should_await = if same_path {
            matches!(next_step, Some(Step::Renaming | Step::Removing))
        } else {
            true
        };
        if should_await {
            self.make_awaiting(current.path);
        }
    }

    fn set_current(&mut self, path: Arc<Path>, step: Step) {
        self.note_current_before(path.as_ref(), Some(step));
        self.current = Some(Current {
            path,
            step,
            bytes_done: 0,
            bytes_total: 0,
        });
    }

    fn set_progress(&mut self, path: Arc<Path>, done: u64, total: u64) {
        match &mut self.current {
            Some(current) if current.path.as_ref() == path.as_ref() => {
                current.bytes_done = done;
                current.bytes_total = total;
            }
            _ => {
                self.note_current_before(path.as_ref(), Some(Step::Overwriting { size: total }));
                self.current = Some(Current {
                    path,
                    // Progress implies an overwrite is happening.
                    step: Step::Overwriting { size: total },
                    bytes_done: done,
                    bytes_total: total,
                });
            }
        }
    }

    fn mark_working_path(&mut self, path: &Path) {
        if let Lookup::Item(index) = self.lookup(path) {
            let item = &mut self.items[index];
            if !item.has_result && matches!(item.state, ItemState::Waiting) {
                item.state = ItemState::Working;
            }
        }
    }

    fn record_file(&mut self, path: &Path, outcome: FileOutcome) {
        if self
            .current
            .as_ref()
            .is_some_and(|current| current.path.as_ref() == path)
        {
            self.current = None;
        }
        self.take_awaiting(path);
        match self.lookup(path) {
            Lookup::Item(index) => {
                let item = &mut self.items[index];
                item.saw_file = true;
                if !item.has_result {
                    apply_outcome(&mut item.counts, outcome);
                    item.state = ItemState::Working;
                }
            }
            Lookup::Trash => {
                if let Some(index) = self.trash_index {
                    let item = &mut self.items[index];
                    item.saw_file = true;
                    if !item.has_result {
                        apply_outcome(&mut item.counts, outcome);
                        item.state = ItemState::Working;
                    }
                } else {
                    apply_outcome(&mut self.unplaced, outcome);
                }
            }
            Lookup::Unplaced => {
                apply_outcome(&mut self.unplaced, outcome);
            }
        }
    }

    fn record_item(&mut self, result: &RootResultDto) {
        let index = if result.requested_path.is_empty() {
            self.trash_index
        } else {
            self.exact.get(Path::new(&result.requested_path)).copied()
        };
        let Some(index) = index else {
            return;
        };
        let item = &mut self.items[index];
        item.counts = Counts::from_result(result);
        item.state = ItemState::Done(done_from_status(result.status));
        item.has_result = true;
        item.awaiting = 0;
    }

    fn finish(&mut self, finished: &Finished) {
        self.phase = Phase::Over;
        self.current = None;
        self.awaiting.clear();
        self.unplaced_awaiting = 0;
        for item in &mut self.items {
            item.awaiting = 0;
        }
        let broke = matches!(&finished.end, End::Broke { .. });
        self.clean_end = !finished.stopped && !broke;
        let unknown = match &finished.end {
            End::Reported { .. } => &[][..],
            End::Broke { unknown, .. } => unknown.as_slice(),
        };
        let unknown_empty = unknown.iter().any(|item| item.path.is_empty());
        for (index, item) in self.items.iter_mut().enumerate() {
            if item.has_result || item.covered {
                continue;
            }
            let is_unknown = is_unknown_item(
                item,
                index == self.trash_index.unwrap_or(usize::MAX),
                unknown,
                unknown_empty,
            );
            if is_unknown {
                // Counts stay as observed; status is unknown because the run broke off.
                item.state = ItemState::Done(DoneState::Unknown);
            } else {
                // No result reported: nothing is known to have been deleted.
                let processed = item.counts.processed();
                if processed < item.total_files {
                    item.counts.not_started += item.total_files - processed;
                }
                item.state = ItemState::Done(DoneState::NotStarted);
            }
            item.has_result = true;
        }
        let states: Vec<ItemState> = self.items.iter().map(|item| item.state).collect();
        for index in 0..self.items.len() {
            let item = &self.items[index];
            if item.has_result || !item.covered {
                continue;
            }
            let state = item
                .path
                .as_deref()
                .and_then(|path| match self.lookup(path) {
                    Lookup::Item(owner) => Some(states[owner]),
                    Lookup::Trash | Lookup::Unplaced => None,
                })
                .unwrap_or(ItemState::Done(DoneState::NotStarted));
            let item = &mut self.items[index];
            item.state = state;
            item.has_result = true;
        }
    }

    fn lookup(&self, path: &Path) -> Lookup {
        if let Some(&index) = self.exact.get(path) {
            return Lookup::Item(index);
        }
        // Nearest folder above that is an item: walk ancestors from parent upward.
        for ancestor in path.ancestors().skip(1) {
            if let Some(&index) = self.exact.get(ancestor) {
                return Lookup::Item(index);
            }
        }
        if self.trash_index.is_some() {
            Lookup::Trash
        } else {
            Lookup::Unplaced
        }
    }
}

fn is_unknown_item(
    item: &ItemSlot,
    is_trash: bool,
    unknown: &[UnknownItem],
    unknown_empty: bool,
) -> bool {
    if is_trash && unknown_empty {
        return true;
    }
    let Some(path) = &item.path else {
        return false;
    };
    unknown
        .iter()
        .any(|entry| !entry.path.is_empty() && Path::new(&entry.path) == path.as_path())
}

fn done_from_status(status: RootStatus) -> DoneState {
    match status {
        RootStatus::Overwritten => DoneState::Overwritten,
        RootStatus::MayBeRecoverable => DoneState::MayBeRecoverable,
        RootStatus::NotStarted => DoneState::NotStarted,
        RootStatus::Failed => DoneState::NotDeleted,
    }
}

fn apply_outcome(counts: &mut Counts, outcome: FileOutcome) {
    match outcome {
        FileOutcome::Overwritten => counts.overwritten += 1,
        FileOutcome::MayBeRecoverable => counts.may_be_recoverable += 1,
        FileOutcome::Failed => counts.not_deleted += 1,
    }
}

impl From<&ItemView> for crate::ui::map::Fate {
    fn from(v: &ItemView) -> Self {
        // The clipboard has no files; the map draws it as one.
        let uncounted = v.counts == Counts::default();
        match v.state {
            ItemState::Done(DoneState::Cleared) => {
                return Self {
                    overwritten: 1,
                    ..Self::default()
                }
            }
            ItemState::Done(DoneState::NotDeleted) if uncounted => {
                return Self {
                    not_deleted: 1,
                    ..Self::default()
                }
            }
            _ => {}
        }
        Self {
            overwritten: v.counts.overwritten,
            may_be_recoverable: v.counts.may_be_recoverable,
            not_deleted: v.counts.not_deleted,
            awaiting: v.awaiting,
            working: matches!(v.state, ItemState::Working),
        }
    }
}

#[cfg(test)]
mod tests;
