use std::collections::HashMap;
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
    state: ItemState,
    saw_file: bool,
    has_result: bool,
    covered: bool,
}

impl ItemSlot {
    fn new(item: ProgressItem) -> Self {
        Self {
            path: item.path,
            kind: item.kind,
            total_files: item.files,
            counts: Counts::default(),
            state: ItemState::Waiting,
            saw_file: false,
            has_result: false,
            covered: item.covered,
        }
    }

    fn view(&self) -> ItemView {
        ItemView {
            kind: self.kind,
            total_files: self.total_files,
            counts: self.counts,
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

/// Progress of a real deletion, fed by run events.
#[derive(Debug)]
pub struct RunProgress {
    items: Vec<ItemSlot>,
    exact: HashMap<PathBuf, usize>,
    trash_index: Option<usize>,
    phase: Phase,
    current: Option<Current>,
    unplaced: Counts,
    total_files: u64,
    clean_end: bool,
}

impl RunProgress {
    pub fn new(items: impl IntoIterator<Item = ProgressItem>) -> Self {
        let items: Vec<ItemSlot> = items.into_iter().map(ItemSlot::new).collect();
        let mut exact = HashMap::new();
        let mut trash_index = None;
        let mut total_files = 0u64;
        for (index, item) in items.iter().enumerate() {
            if !item.covered {
                total_files += item.total_files;
            }
            match &item.path {
                Some(path) => {
                    if !item.covered {
                        exact.insert(path.clone(), index);
                    }
                }
                None => {
                    trash_index = Some(index);
                }
            }
        }
        Self {
            items,
            exact,
            trash_index,
            phase: Phase::Starting,
            current: None,
            unplaced: Counts::default(),
            total_files,
            clean_end: false,
        }
    }

    pub fn apply(&mut self, event: &RunEvent) {
        match event {
            RunEvent::Started { .. } => {
                self.phase = Phase::Deleting;
            }
            RunEvent::Step { path, step } => {
                self.phase_if_active();
                self.set_current(path.clone(), *step);
                self.mark_working_path(path);
            }
            RunEvent::Progress {
                path, done, total, ..
            } => {
                self.phase_if_active();
                self.set_progress(path.clone(), *done, *total);
                self.mark_working_path(path);
            }
            RunEvent::Warning { .. } => {}
            RunEvent::File { path, outcome, .. } => {
                self.phase_if_active();
                self.record_file(path, *outcome);
            }
            RunEvent::Item(result) => {
                self.phase_if_active();
                self.record_item(result);
            }
            RunEvent::Stopping => {
                self.phase = Phase::Stopping;
            }
            RunEvent::CleaningUp => {
                self.phase = Phase::CleaningUp;
            }
            RunEvent::Finished(finished) => {
                self.finish(finished);
            }
        }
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
        let items: u64 = self.items.iter().map(|item| item.counts.processed()).sum();
        items + self.unplaced.processed()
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
        let processed = self.processed();
        let ratio = (processed.saturating_mul(100)) / self.total_files;
        ratio.min(100) as u8
    }

    pub fn current(&self) -> Option<&Current> {
        self.current.as_ref()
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

    fn set_current(&mut self, path: Arc<Path>, step: Step) {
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
    }

    fn finish(&mut self, finished: &Finished) {
        self.phase = Phase::Over;
        self.current = None;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::run::{Cleanup, ListUpdate, RecoverableReason, UnknownItem};
    use crate::core::scan::FailureReason as ScanFailureReason;
    use std::time::Instant;

    fn item(path: &str, kind: Kind, files: u64) -> ProgressItem {
        ProgressItem {
            path: Some(PathBuf::from(path)),
            kind,
            files,
            covered: false,
        }
    }

    fn covered_item(path: &str, kind: Kind, files: u64) -> ProgressItem {
        ProgressItem {
            path: Some(PathBuf::from(path)),
            kind,
            files,
            covered: true,
        }
    }

    fn trash(files: u64) -> ProgressItem {
        ProgressItem {
            path: None,
            kind: Kind::Bin,
            files,
            covered: false,
        }
    }

    fn root(
        requested_path: &str,
        status: RootStatus,
        overwritten: u64,
        recoverable: u64,
        failed: u64,
        not_started: u64,
    ) -> RootResultDto {
        let status_str = match status {
            RootStatus::Overwritten => "overwritten",
            RootStatus::MayBeRecoverable => "may_be_recoverable",
            RootStatus::NotStarted => "not_started",
            RootStatus::Failed => "failed",
        };
        serde_json::from_value(serde_json::json!({
            "target_id": requested_path,
            "requested_path": requested_path,
            "kind": "file",
            "status": status_str,
            "root_removed": matches!(status, RootStatus::Overwritten | RootStatus::MayBeRecoverable),
            "files_overwritten": overwritten,
            "files_may_be_recoverable": recoverable,
            "files_failed": failed,
            "files_not_started": not_started,
            "directories_removed": 0,
            "links_removed": 0,
            "bytes_overwritten": 0,
            "write_check": "not_run",
            "recoverable_reasons": [],
            "failures": [],
            "on_ssd": false,
        }))
        .unwrap()
    }

    fn finished_reported(items: Vec<RootResultDto>, stopped: bool) -> Finished {
        Finished {
            end: End::Reported {
                run_ids: vec!["run".into()],
                items,
            },
            stopped,
            left_out: Vec::new(),
            trash: Vec::new(),
            cleanup: Cleanup::NotRequested,
            list: ListUpdate::Unchanged,
            totals: None,
            retry: None,
        }
    }

    fn finished_broke(items: Vec<RootResultDto>, unknown: Vec<UnknownItem>) -> Finished {
        Finished {
            end: End::Broke {
                run_ids: vec!["run".into()],
                items,
                unknown,
            },
            stopped: false,
            left_out: Vec::new(),
            trash: Vec::new(),
            cleanup: Cleanup::NotRequested,
            list: ListUpdate::Unchanged,
            totals: None,
            retry: None,
        }
    }

    fn file_event(path: &str, outcome: FileOutcome) -> RunEvent {
        RunEvent::File {
            path: Arc::from(Path::new(path)),
            outcome,
            recoverable: match outcome {
                FileOutcome::MayBeRecoverable => Some(RecoverableReason::FilesystemUnknown),
                FileOutcome::Overwritten | FileOutcome::Failed => None,
            },
            failure: match outcome {
                FileOutcome::Failed => Some(ScanFailureReason::Io),
                FileOutcome::Overwritten | FileOutcome::MayBeRecoverable => None,
            },
        }
    }

    #[test]
    fn files_arrive_in_other_order_than_list() {
        let mut p = RunProgress::new(vec![
            item("C:/a", Kind::Folder, 2),
            item("C:/b", Kind::Folder, 1),
        ]);
        p.apply(&RunEvent::Started {
            files: 3,
            folders: 2,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/b/one.txt", FileOutcome::Overwritten));
        p.apply(&file_event("C:/a/two.txt", FileOutcome::Overwritten));
        p.apply(&file_event("C:/a/three.txt", FileOutcome::Overwritten));

        let a = p.item(0).unwrap();
        let b = p.item(1).unwrap();
        assert_eq!(a.counts.overwritten, 2);
        assert_eq!(b.counts.overwritten, 1);
        assert_eq!(a.processed(), 2);
        assert_eq!(a.total_files, 2);
        assert_eq!(a.kind, Kind::Folder);
        assert_eq!(p.processed_in(0), 2);
        assert_eq!(p.processed_in(1), 1);
        assert_eq!(p.processed(), 3);
    }

    #[test]
    fn file_item_inside_folder_item_nearest_wins() {
        let mut p = RunProgress::new(vec![
            item("C:/root", Kind::Folder, 2),
            item("C:/root/inside.txt", Kind::File, 1),
        ]);
        p.apply(&RunEvent::Started {
            files: 2,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/root/inside.txt", FileOutcome::Overwritten));
        p.apply(&file_event("C:/root/other.txt", FileOutcome::Overwritten));

        let folder = p.item(0).unwrap();
        let file = p.item(1).unwrap();
        assert_eq!(folder.counts.overwritten, 1);
        assert_eq!(file.counts.overwritten, 1);
        assert_eq!(p.processed(), 2);
    }

    #[test]
    fn trash_entry_counts_go_to_trash_item() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::File, 1), trash(2)]);
        p.apply(&RunEvent::Started {
            files: 1,
            folders: 0,
            profiles: 0,
            trash: 2,
        });
        p.apply(&file_event(
            "C:/$Recycle.Bin/S-1-5-21/file1",
            FileOutcome::Overwritten,
        ));
        p.apply(&file_event(
            "C:/$Recycle.Bin/S-1-5-21/file2",
            FileOutcome::Failed,
        ));

        let t = p.item(1).unwrap();
        assert_eq!(t.counts.overwritten, 1);
        assert_eq!(t.counts.not_deleted, 1);
        assert_eq!(p.unplaced().processed(), 0);
    }

    #[test]
    fn unplaced_path_counted_separately_without_trash() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::File, 1)]);
        p.apply(&RunEvent::Started {
            files: 1,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event(
            "C:/other/mystery.txt",
            FileOutcome::Overwritten,
        ));

        assert_eq!(p.item(0).unwrap().counts.overwritten, 0);
        assert_eq!(p.unplaced().overwritten, 1);
        assert_eq!(p.processed(), 1);
    }

    #[test]
    fn failed_and_recoverable_file_outcomes_counted() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::Folder, 2)]);
        p.apply(&RunEvent::Started {
            files: 2,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/a/bad.txt", FileOutcome::Failed));
        p.apply(&file_event("C:/a/maybe.txt", FileOutcome::MayBeRecoverable));

        let a = p.item(0).unwrap();
        assert_eq!(a.counts.not_deleted, 1);
        assert_eq!(a.counts.may_be_recoverable, 1);
        assert_eq!(a.counts.overwritten, 0);
    }

    #[test]
    fn item_result_replaces_file_counts() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::Folder, 3)]);
        p.apply(&RunEvent::Started {
            files: 3,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/a/one.txt", FileOutcome::Overwritten));
        p.apply(&file_event("C:/a/two.txt", FileOutcome::Failed));
        // Engine reports final authoritative counts.
        p.apply(&RunEvent::Item(Box::new(root(
            "C:/a",
            RootStatus::Failed,
            1,
            0,
            1,
            1,
        ))));

        let a = p.item(0).unwrap();
        assert_eq!(
            a.counts,
            Counts {
                overwritten: 1,
                may_be_recoverable: 0,
                not_deleted: 1,
                not_started: 1
            }
        );
        assert_eq!(a.state, ItemState::Done(DoneState::NotDeleted));
    }

    #[test]
    fn stop_in_middle_of_folder() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::Folder, 3)]);
        p.apply(&RunEvent::Started {
            files: 3,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/a/one.txt", FileOutcome::Overwritten));
        p.apply(&RunEvent::Stopping);
        p.apply(&RunEvent::Item(Box::new(root(
            "C:/a",
            RootStatus::NotStarted,
            1,
            0,
            0,
            2,
        ))));
        p.apply(&RunEvent::Finished(Box::new(finished_reported(
            vec![root("C:/a", RootStatus::NotStarted, 1, 0, 0, 2)],
            true,
        ))));

        assert_eq!(p.phase(), Phase::Over);
        let a = p.item(0).unwrap();
        assert_eq!(a.counts.overwritten, 1);
        assert_eq!(a.counts.not_started, 2);
        assert_eq!(a.state, ItemState::Done(DoneState::NotStarted));
    }

    #[test]
    fn broke_end_marks_unknown_items() {
        let mut p = RunProgress::new(vec![
            item("C:/a", Kind::File, 1),
            item("C:/b", Kind::File, 1),
        ]);
        p.apply(&RunEvent::Started {
            files: 2,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        p.apply(&RunEvent::Item(Box::new(root(
            "C:/a",
            RootStatus::Overwritten,
            1,
            0,
            0,
            0,
        ))));
        p.apply(&RunEvent::Finished(Box::new(finished_broke(
            vec![root("C:/a", RootStatus::Overwritten, 1, 0, 0, 0)],
            vec![UnknownItem {
                target_id: "t".into(),
                path: "C:/b".into(),
            }],
        ))));

        assert_eq!(
            p.item(0).unwrap().state,
            ItemState::Done(DoneState::Overwritten)
        );
        let b = p.item(1).unwrap();
        assert_eq!(b.state, ItemState::Done(DoneState::Unknown));
        // no invented "deleted" state
        assert_ne!(b.state, ItemState::Done(DoneState::Overwritten));
    }

    #[test]
    fn percent_with_more_files_than_counted_and_zero() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::Folder, 2)]);
        p.apply(&RunEvent::Started {
            files: 2,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        assert_eq!(p.percent(), 0);
        p.apply(&file_event("C:/a/1", FileOutcome::Overwritten));
        p.apply(&file_event("C:/a/2", FileOutcome::Overwritten));
        p.apply(&file_event("C:/a/3", FileOutcome::Overwritten)); // more than counted
        assert_eq!(p.percent(), 99);
        p.apply(&RunEvent::Finished(Box::new(finished_reported(
            vec![root("C:/a", RootStatus::Overwritten, 3, 0, 0, 0)],
            false,
        ))));
        assert_eq!(p.percent(), 100);

        let mut zero = RunProgress::new(vec![item("C:/empty", Kind::Folder, 0)]);
        zero.apply(&RunEvent::Started {
            files: 0,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        assert_eq!(zero.percent(), 0);
        zero.apply(&RunEvent::Finished(Box::new(finished_reported(
            vec![root("C:/empty", RootStatus::Overwritten, 0, 0, 0, 0)],
            false,
        ))));
        assert_eq!(zero.percent(), 100);
    }

    #[test]
    fn covered_item_follows_outer_folder() {
        let mut p = RunProgress::new(vec![
            item("C:/root", Kind::Folder, 2),
            covered_item("C:/root/inside.txt", Kind::File, 1),
        ]);
        p.apply(&RunEvent::Started {
            files: 2,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/root/inside.txt", FileOutcome::Overwritten));
        p.apply(&file_event("C:/root/other.txt", FileOutcome::Overwritten));
        // covered item path not in lookup -> counted for outer folder, once
        assert_eq!(p.item(0).unwrap().counts.overwritten, 2);
        assert_eq!(p.item(1).unwrap().counts.overwritten, 0);
        assert_eq!(p.total(), 2);
        p.apply(&RunEvent::Item(Box::new(root(
            "C:/root",
            RootStatus::Overwritten,
            2,
            0,
            0,
            0,
        ))));
        p.apply(&RunEvent::Finished(Box::new(finished_reported(
            vec![root("C:/root", RootStatus::Overwritten, 2, 0, 0, 0)],
            false,
        ))));
        assert_eq!(
            p.item(1).unwrap().state,
            ItemState::Done(DoneState::Overwritten)
        );
    }

    #[test]
    fn case_difference_keeps_separate_counts() {
        let mut p = RunProgress::new(vec![
            item("C:/a/File.txt", Kind::File, 1),
            item("C:/a/file.txt", Kind::File, 1),
        ]);
        p.apply(&RunEvent::Started {
            files: 2,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        p.apply(&file_event("C:/a/File.txt", FileOutcome::Overwritten));
        p.apply(&file_event("C:/a/file.txt", FileOutcome::Failed));
        assert_eq!(p.item(0).unwrap().counts.overwritten, 1);
        assert_eq!(p.item(0).unwrap().counts.not_deleted, 0);
        assert_eq!(p.item(1).unwrap().counts.overwritten, 0);
        assert_eq!(p.item(1).unwrap().counts.not_deleted, 1);
    }

    #[test]
    fn not_started_files_are_not_processed() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::Folder, 10)]);
        p.apply(&RunEvent::Started {
            files: 10,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        for n in 0..3 {
            p.apply(&file_event(
                &format!("C:/a/{n}.txt"),
                FileOutcome::Overwritten,
            ));
        }
        p.apply(&RunEvent::Stopping);
        p.apply(&RunEvent::Item(Box::new(root(
            "C:/a",
            RootStatus::NotStarted,
            3,
            0,
            0,
            7,
        ))));
        assert_eq!(p.processed_in(0), 3);
        assert_eq!(p.processed(), 3);
        assert_eq!(p.percent(), 30);
        p.apply(&RunEvent::Finished(Box::new(finished_reported(
            vec![root("C:/a", RootStatus::NotStarted, 3, 0, 0, 7)],
            true,
        ))));
        let a = p.item(0).unwrap();
        assert_eq!(a.counts.not_started, 7);
        assert_eq!(p.processed_in(0), 3);
        assert_eq!(p.processed(), 3);
        assert_eq!(p.percent(), 30);
    }

    #[test]
    fn current_tracks_step_and_bytes() {
        let mut p = RunProgress::new(vec![item("C:/a", Kind::File, 1)]);
        assert_eq!(p.phase(), Phase::Starting);
        assert_eq!(p.items_len(), 1);
        assert_eq!(p.total(), 1);
        p.apply(&RunEvent::Started {
            files: 1,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        assert_eq!(p.phase(), Phase::Deleting);
        let path: Arc<Path> = Arc::from(Path::new("C:/a"));
        p.apply(&RunEvent::Step {
            path: path.clone(),
            step: Step::Overwriting { size: 10 },
        });
        let c = p.current().unwrap();
        assert_eq!(c.path.as_ref(), Path::new("C:/a"));
        assert_eq!(c.step, Step::Overwriting { size: 10 });
        assert_eq!(c.bytes_done, 0);
        p.apply(&RunEvent::Progress {
            path: path.clone(),
            pass: 1,
            passes: 1,
            done: 4,
            total: 10,
        });
        let c = p.current().unwrap();
        assert_eq!(c.bytes_done, 4);
        assert_eq!(c.bytes_total, 10);
        p.apply(&RunEvent::Finished(Box::new(finished_reported(
            vec![root("C:/a", RootStatus::Overwritten, 1, 0, 0, 0)],
            false,
        ))));
        assert_eq!(p.phase(), Phase::Over);
        assert!(p.current().is_none());
    }

    #[test]
    fn real_run_paths_match_items() {
        use crate::core::computer::{Browser as ComputerBrowser, Computer, Profile, Running};
        use crate::core::pin::NoPinConfirmed;
        use crate::core::review::Source;
        use crate::core::run::Consents;
        use crate::core::test_dir::temp_dir;
        use crate::core::vault::{Item, PathKind, PresetStore};
        use crate::core::DataDir;
        use std::fs;

        let temp = temp_dir();
        let demo = temp.path().join("demo");
        fs::create_dir_all(&demo).unwrap();

        let single = demo.join("one.txt");
        fs::write(&single, "x").unwrap();

        let folder = demo.join("folder");
        fs::create_dir_all(folder.join("sub")).unwrap();
        fs::write(folder.join("sub").join("deep.txt"), "x").unwrap();
        fs::write(folder.join("top.txt"), "x").unwrap();

        let profile_path = demo.join("browser").join("Default");
        for part in ["Cache/data", "Cookies", "History"] {
            let p = profile_path.join(part);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "data").unwrap();
        }

        let files_before: Vec<u64> = vec![1, 2, 3];
        let progress_items = vec![
            ProgressItem {
                path: Some(single.clone()),
                kind: Kind::File,
                files: 1,
                covered: false,
            },
            ProgressItem {
                path: Some(folder.clone()),
                kind: Kind::Folder,
                files: 2,
                covered: false,
            },
            ProgressItem {
                path: Some(profile_path.clone()),
                kind: Kind::Profile(crate::ui::model::Browser::Chrome),
                files: 3,
                covered: false,
            },
        ];

        let browser = ComputerBrowser {
            id: "chrome".into(),
            profiles: vec![Profile {
                path: profile_path.clone(),
                running: Running::Closed,
            }],
        };
        let computer = Computer::standing_in(&demo, vec![browser], Vec::new()).unwrap();
        let dir = DataDir::new(demo.join("data"));
        let presets = PresetStore::new(dir.clone());
        presets.start_without_pin(NoPinConfirmed).unwrap();
        let (id, _) = presets.create("All").unwrap();
        let items = vec![
            Item::Path {
                path: single.to_string_lossy().into_owned(),
                kind: PathKind::File,
            },
            Item::Path {
                path: folder.to_string_lossy().into_owned(),
                kind: PathKind::Directory,
            },
            Item::BrowserProfile {
                browser_id: "chrome".into(),
                profile_path: profile_path.to_string_lossy().into_owned(),
            },
        ];
        let _ = presets.add(&id, items).unwrap();

        let (reviews, runner) = computer.core(&dir, &presets);
        let review = reviews
            .request(Source::Presets(vec![id.clone()]))
            .run()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        runner
            .confirm(
                review.id(),
                &[id],
                None,
                Consents {
                    free_space_cleanup: false,
                },
                tx,
            )
            .unwrap();
        let events: Vec<RunEvent> = rx.into_iter().collect();

        let mut p = RunProgress::new(progress_items);
        for event in &events {
            p.apply(event);
        }

        let unplaced = p.unplaced();
        assert_eq!(
            unplaced.processed(),
            0,
            "unplaced: {unplaced:?}, events={events:?}"
        );
        for (i, before) in files_before.iter().enumerate() {
            let got = p.item(i).unwrap();
            assert_eq!(
                got.counts.processed(),
                *before,
                "item {i} mismatch: got={got:?} before={before} events={events:?}"
            );
        }
    }

    #[test]
    #[ignore = "measurement, no hard limit"]
    fn hundred_thousand_items_million_file_events() {
        let items: Vec<ProgressItem> = (0..100_000u32)
            .map(|n| ProgressItem {
                path: Some(PathBuf::from(format!("C:/root/item{n}"))),
                kind: Kind::File,
                files: 10,
                covered: false,
            })
            .collect();
        let mut p = RunProgress::new(items);
        p.apply(&RunEvent::Started {
            files: 1_000_000,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        let t = Instant::now();
        for i in 0..1_000_000u32 {
            let item = i % 100_000;
            let path = format!("C:/root/item{item}");
            let outcome = match i % 3 {
                0 => FileOutcome::Overwritten,
                1 => FileOutcome::MayBeRecoverable,
                _ => FileOutcome::Failed,
            };
            p.apply(&RunEvent::File {
                path: Arc::from(Path::new(&path)),
                outcome,
                recoverable: None,
                failure: None,
            });
        }
        let elapsed = t.elapsed();
        eprintln!(
            "100k items / 1M file events: {elapsed:?}, processed={}",
            p.processed()
        );
        assert_eq!(p.processed(), 1_000_000);
        assert_eq!(p.percent(), 99);
    }
}
