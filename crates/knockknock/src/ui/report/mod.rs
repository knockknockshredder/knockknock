use std::path::Path;

use gpui_kit::SharedString;

use crate::core::review::LeftOutReason;
use crate::core::run::{
    Cleanup, CleanupStatus, End, Finished, ListUpdate, RootResultDto, RootStatus, TargetKind,
    TrashEntry, TrashLeft,
};
use crate::core::scan::EntryName;
use crate::core::vault::Item;

use super::format;
use super::model::{reason_text, recoverable_text, trash_name};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    NotDeleted,
    NotStarted,
    MayBeRecoverable,
    Overwritten,
}

const GROUPS: [Group; 4] = [
    Group::NotDeleted,
    Group::NotStarted,
    Group::MayBeRecoverable,
    Group::Overwritten,
];

impl Group {
    fn index(self) -> usize {
        match self {
            Group::NotDeleted => 0,
            Group::NotStarted => 1,
            Group::MayBeRecoverable => 2,
            Group::Overwritten => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Group::NotDeleted => "Not deleted",
            Group::NotStarted => "Not started",
            Group::MayBeRecoverable => "May be recoverable",
            Group::Overwritten => "Overwritten",
        }
    }
}

pub struct Line {
    pub group: Group,
    pub icon: &'static str,
    pub name: SharedString,
    pub folder: SharedString,
    pub note: SharedString,
    pub search: String,
}

pub(super) mod view;

pub struct Report {
    pub heading: String,
    pub alarm: bool,
    pub sub: String,
    pub log_line: String,
    pub notes: Vec<SharedString>,
    pub lines: Vec<Line>,
    counts: [u64; 4],
    /// How many of the lines each group has. The page asks in every frame.
    held: [usize; 4],
    pub stopped: bool,
}

impl Report {
    pub fn broke_off() -> Self {
        Self {
            heading: "Not everything was deleted".to_owned(),
            alarm: true,
            sub: String::new(),
            log_line: "Not everything was deleted".to_owned(),
            notes: vec!["The run broke off. What happened to the items is unknown".into()],
            lines: Vec::new(),
            counts: [0; 4],
            held: [0; 4],
            stopped: false,
        }
    }

    pub fn new(finished: &Finished) -> Self {
        let mut lines = Vec::new();
        let mut counts = [0u64; 4];
        let mut saw_broke = false;

        let (items, unknown) = match &finished.end {
            End::Reported { items, .. } => (items.as_slice(), &[][..]),
            End::Broke { items, unknown, .. } => {
                saw_broke = true;
                (items.as_slice(), unknown.as_slice())
            }
        };

        for item in unknown {
            let (name, folder) = split_path(&item.path);
            // The path of the Trash is empty.
            let (name, icon) = if name.is_empty() {
                (trash_name().to_owned(), "icons/trash.svg")
            } else {
                (name, "icons/file.svg")
            };
            let search = item.path.to_lowercase();
            lines.push(Line {
                group: Group::NotDeleted,
                icon,
                name: name.into(),
                folder: folder.into(),
                note: "Unknown: may be partly overwritten".into(),
                search,
            });
        }

        for result in items {
            count(result, &mut counts);
            if !result.requested_path.is_empty() {
                let (name, folder) = split_path(&result.requested_path);
                let search = result.requested_path.to_lowercase();
                let icon = result_icon(result.kind);
                push_result_lines(result, name, folder, search, icon, &mut lines);
                continue;
            }
            // The Trash as a whole. What is not gone for good is told entry by
            // entry when its deletion reported them.
            let first = lines.len();
            let name = trash_name().to_owned();
            let search = name.to_lowercase();
            push_result_lines(
                result,
                name,
                String::new(),
                search,
                "icons/trash.svg",
                &mut lines,
            );
            if !finished.trash.is_empty() {
                let whole = lines.split_off(first);
                lines.extend(whole.into_iter().filter(|l| l.group == Group::Overwritten));
            }
        }

        for entry in &finished.trash {
            let name = trash_entry_name(entry);
            let search = name.to_lowercase();
            let first = lines.len();
            // The names inside the bin mean nothing to the user.
            let mut result = entry.result.clone();
            for failure in &mut result.failures {
                failure.path.clear();
            }
            push_result_lines(
                &result,
                name,
                trash_name().to_owned(),
                search,
                "icons/trash.svg",
                &mut lines,
            );
            // Counted with the Trash as a whole.
            let mut own = lines.split_off(first);
            if entry.left == TrashLeft::Record {
                for line in own.iter_mut().filter(|l| l.group == Group::NotDeleted) {
                    line.note = match entry.name {
                        Some(_) => "Content gone, its old name stays".into(),
                        None => "Old names stay".into(),
                    };
                }
            }
            lines.extend(own.into_iter().filter(|l| l.group != Group::Overwritten));
        }

        lines.sort_by_key(|line| line.group.index());

        let notes = build_notes(finished);
        let stopped = finished.stopped;
        let mut held = [0; 4];
        for line in &lines {
            held[line.group.index()] += 1;
        }
        let has_not_deleted = held[Group::NotDeleted.index()] > 0;
        let has_not_started = held[Group::NotStarted.index()] > 0;
        let (heading, alarm) = heading(
            stopped,
            &counts,
            has_not_deleted,
            has_not_started,
            saw_broke,
            lines.is_empty(),
        );
        let sub = build_sub(&counts, stopped);
        let log_line = build_log_line(&counts, &held, stopped);

        Self {
            heading,
            alarm,
            sub,
            log_line,
            notes,
            lines,
            counts,
            held,
            stopped,
        }
    }

    pub fn files(&self, group: Group) -> u64 {
        self.counts[group.index()]
    }

    pub fn has(&self, group: Group) -> bool {
        self.held[group.index()] > 0
    }

    pub fn tabs(&self) -> Vec<(Group, String)> {
        let mut out = Vec::new();
        for group in GROUPS {
            if self.has(group) {
                let mut count = self.counts[group.index()];
                if group == Group::NotDeleted {
                    // A folder that stayed is a line here, but not a file.
                    count = count.max(self.held[group.index()] as u64);
                }
                let label = if count == 0 {
                    group.label().to_owned()
                } else {
                    format!("{} {}", group.label(), format::count(count))
                };
                out.push((group, label));
            }
        }
        out
    }

    pub fn first_tab(&self) -> Option<Group> {
        if self.stopped && self.has(Group::NotStarted) {
            return Some(Group::NotStarted);
        }
        if self.has(Group::NotDeleted) {
            return Some(Group::NotDeleted);
        }
        if self.has(Group::Overwritten) {
            return Some(Group::Overwritten);
        }
        GROUPS.into_iter().find(|&group| self.has(group))
    }
}

fn heading(
    stopped: bool,
    counts: &[u64; 4],
    has_not_deleted: bool,
    has_not_started: bool,
    saw_broke: bool,
    no_lines: bool,
) -> (String, bool) {
    if stopped {
        return ("Stopped".to_owned(), true);
    }
    let failed = counts[Group::NotDeleted.index()];
    if failed > 0 {
        let word = if failed == 1 { "file is" } else { "files are" };
        return (format!("{} {word} still here", format::count(failed)), true);
    }
    if has_not_deleted || saw_broke {
        return ("Not everything was deleted".to_owned(), true);
    }
    if has_not_started {
        return ("Not everything was deleted".to_owned(), true);
    }
    if no_lines {
        return ("Nothing was deleted".to_owned(), true);
    }
    ("Deleted".to_owned(), false)
}

fn build_sub(counts: &[u64; 4], stopped: bool) -> String {
    let overwritten = counts[Group::Overwritten.index()];
    let recoverable = counts[Group::MayBeRecoverable.index()];
    let not_deleted = counts[Group::NotDeleted.index()];
    let not_started = counts[Group::NotStarted.index()];
    let mut out = format!("{} overwritten", format::files(overwritten));
    if recoverable > 0 {
        out.push_str(&format!(
            ", {} may be recoverable",
            format::count(recoverable)
        ));
    }
    if stopped && not_deleted > 0 {
        out.push_str(&format!(", {} not deleted", format::count(not_deleted)));
    }
    if not_started > 0 {
        out.push_str(&format!(", {} not started", format::count(not_started)));
    }
    out.push_str(". Old file names can stay in disk records.");
    out
}

fn build_log_line(counts: &[u64; 4], held: &[usize; 4], stopped: bool) -> String {
    let overwritten = counts[Group::Overwritten.index()];
    let recoverable = counts[Group::MayBeRecoverable.index()];
    let not_deleted = counts[Group::NotDeleted.index()];
    let not_started = counts[Group::NotStarted.index()];
    let mut parts = Vec::new();
    parts.push(format!("{} overwritten", format::files(overwritten)));
    if recoverable > 0 {
        parts.push(format!("{} may be recoverable", format::count(recoverable)));
    }
    if not_deleted > 0 {
        parts.push(format!("{} not deleted", format::count(not_deleted)));
    } else {
        let held_not_deleted = held[Group::NotDeleted.index()];
        if held_not_deleted > 0 {
            parts.push(format!(
                "{} not deleted",
                format::plural(held_not_deleted as u64, "item")
            ));
        }
    }
    if not_started > 0 {
        parts.push(format!("{} not started", format::count(not_started)));
    }
    let prefix = if stopped { "Stopped" } else { "Finished" };
    format!("{prefix}: {}", parts.join(", "))
}

fn push_result_lines(
    result: &RootResultDto,
    name: String,
    folder: String,
    search: String,
    icon: &'static str,
    lines: &mut Vec<Line>,
) {
    let is_single_file = result.kind == TargetKind::File;
    let name_s: SharedString = name.into();
    let folder_s: SharedString = folder.into();

    // Not deleted: one per failure.
    for failure in &result.failures {
        let (failure_name, failure_folder, failure_search) = if failure.path.is_empty() {
            (name_s.clone(), folder_s.clone(), search.clone())
        } else {
            let (name, folder) = split_path(&failure.path);
            (name.into(), folder.into(), failure.path.to_lowercase())
        };
        let mut note = reason_text(failure.reason).to_owned();
        if failure.content_overwritten {
            note.push_str(", content already changed");
        }
        lines.push(Line {
            group: Group::NotDeleted,
            icon,
            name: failure_name,
            folder: failure_folder,
            note: note.into(),
            search: failure_search,
        });
    }
    if result.failures.is_empty()
        && (result.status == RootStatus::Failed || result.files_failed > 0)
    {
        lines.push(Line {
            group: Group::NotDeleted,
            icon,
            name: name_s.clone(),
            folder: folder_s.clone(),
            note: "Not deleted".into(),
            search: search.clone(),
        });
    }

    // Not started.
    if result.files_not_started > 0 || result.status == RootStatus::NotStarted {
        let already_gone = result.files_overwritten
            + result.files_may_be_recoverable
            + result.directories_removed
            + result.links_removed
            > 0;
        let what = if is_single_file || result.files_not_started == 0 {
            "not started".to_owned()
        } else {
            format!("{} not started", format::files(result.files_not_started))
        };
        let note = if already_gone {
            format!("Partly deleted, {what}")
        } else {
            capitalized(&what)
        };
        lines.push(Line {
            group: Group::NotStarted,
            icon,
            name: name_s.clone(),
            folder: folder_s.clone(),
            note: note.into(),
            search: search.clone(),
        });
    }

    // May be recoverable.
    if result.files_may_be_recoverable > 0 || result.status == RootStatus::MayBeRecoverable {
        let reason = result
            .recoverable_reasons
            .first()
            .map(|r| capitalized(recoverable_text(r.reason)))
            .unwrap_or_else(|| "May be recoverable".to_owned());
        let note = if is_single_file || result.files_may_be_recoverable == 0 {
            reason
        } else {
            format!(
                "{reason}, {}",
                format::files(result.files_may_be_recoverable)
            )
        };
        lines.push(Line {
            group: Group::MayBeRecoverable,
            icon,
            name: name_s.clone(),
            folder: folder_s.clone(),
            note: note.into(),
            search: search.clone(),
        });
    }

    // Overwritten.
    if result.files_overwritten > 0 || result.status == RootStatus::Overwritten {
        let note = if result.files_overwritten == 0 {
            "Removed".to_owned()
        } else if is_single_file {
            "Overwritten".to_owned()
        } else {
            format!("{} overwritten", format::files(result.files_overwritten))
        };
        lines.push(Line {
            group: Group::Overwritten,
            icon,
            name: name_s.clone(),
            folder: folder_s.clone(),
            note: note.into(),
            search: search.clone(),
        });
    }
}

/// Files, once per result and not per line.
fn count(result: &RootResultDto, counts: &mut [u64; 4]) {
    counts[Group::NotDeleted.index()] += result.files_failed;
    counts[Group::NotStarted.index()] += result.files_not_started;
    counts[Group::MayBeRecoverable.index()] += result.files_may_be_recoverable;
    counts[Group::Overwritten.index()] += result.files_overwritten;
}

fn split_path(path: &str) -> (String, String) {
    let p = Path::new(path);
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    let folder = p
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    (name, folder)
}

fn trash_entry_name(entry: &TrashEntry) -> String {
    match &entry.name {
        Some(EntryName::Original(name) | EntryName::InBin(name)) => {
            name.to_string_lossy().into_owned()
        }
        None => entry.result.requested_path.clone(),
    }
}

fn result_icon(kind: TargetKind) -> &'static str {
    match kind {
        TargetKind::Directory => "icons/folder.svg",
        TargetKind::File | TargetKind::Link | TargetKind::BinLink | TargetKind::UnknownLegacy => {
            "icons/file.svg"
        }
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::new();
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

fn build_notes(finished: &Finished) -> Vec<SharedString> {
    let mut notes: Vec<SharedString> = Vec::new();
    for left in &finished.left_out {
        let name = match &left.item {
            Item::Path { path, .. } => path,
            Item::BrowserProfile { profile_path, .. } => profile_path,
            Item::RecycleBin => trash_name(),
        };
        let why = match left.reason {
            LeftOutReason::Removed => "no longer in the presets",
            LeftOutReason::OuterRemoved => "its folder is no longer in the presets",
        };
        notes.push(format!("Kept: {name} ({why})").into());
    }
    match &finished.cleanup {
        Cleanup::NotRequested => {}
        Cleanup::Stopped => notes.push("Free space not cleaned: stopped".into()),
        Cleanup::NoDrive => notes.push("Free space: no drive to clean".into()),
        Cleanup::Broke => notes.push("Free space cleanup broke off".into()),
        Cleanup::Steps(steps) => {
            notes.extend(steps.iter().map(|step| {
                let status = match step.status {
                    CleanupStatus::Done => "cleaned",
                    CleanupStatus::NotChecked => "not checked",
                    CleanupStatus::Declined => "declined",
                    CleanupStatus::Unsupported => "not supported",
                    CleanupStatus::Failed => "failed",
                    CleanupStatus::NotStarted => "not started",
                };
                format!("Free space on {}: {status}", step.volume).into()
            }));
        }
    }
    if matches!(finished.list, ListUpdate::NotSaved(_) | ListUpdate::Broke) {
        notes.push("The saved list was not updated. Deleted items may still be listed".into());
    }
    notes
}

#[cfg(test)]
pub(super) mod tests;
