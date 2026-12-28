// The results screen uses it next.
#![allow(dead_code)]

use std::path::Path;

use gpui_kit::SharedString;

use crate::core::run::{End, Finished, RootResultDto, RootStatus};
use crate::core::scan::EntryName;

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
    pub name: SharedString,
    pub folder: SharedString,
    pub note: SharedString,
    pub search: String,
}

pub struct Report {
    pub heading: String,
    pub alarm: bool,
    pub sub: String,
    pub log_line: String,
    pub notes: Vec<SharedString>,
    pub lines: Vec<Line>,
    counts: [u64; 4],
    pub stopped: bool,
}

impl Report {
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
            let search = item.path.to_lowercase();
            lines.push(Line {
                group: Group::NotDeleted,
                name: name.into(),
                folder: folder.into(),
                note: "Unknown: may be partly overwritten".into(),
                search,
            });
        }

        for result in items {
            if !result.requested_path.is_empty() {
                let (name, folder) = split_path(&result.requested_path);
                push_result_lines(
                    result,
                    name,
                    folder,
                    result.requested_path.to_lowercase(),
                    &mut lines,
                    &mut counts,
                );
            }
        }

        for entry in &finished.trash {
            let name = trash_entry_name(entry);
            let folder = trash_name().to_owned();
            let search = name.to_lowercase();
            push_result_lines(&entry.result, name, folder, search, &mut lines, &mut counts);
        }

        lines.sort_by_key(|line| line.group.index());

        let notes = build_notes(finished);
        let stopped = finished.stopped;
        let has_not_deleted = lines.iter().any(|line| line.group == Group::NotDeleted);
        let has_not_started = lines.iter().any(|line| line.group == Group::NotStarted);
        let heading = heading(
            stopped,
            &counts,
            has_not_deleted,
            has_not_started,
            saw_broke,
            lines.is_empty(),
        );
        // The spec gives the heading/alarm rules explicitly.
        let (heading, alarm) = heading;

        let sub = build_sub(&counts, stopped);
        let log_line = build_log_line(&counts, stopped);

        Self {
            heading,
            alarm,
            sub,
            log_line,
            notes,
            lines,
            counts,
            stopped,
        }
    }

    pub fn files(&self, group: Group) -> u64 {
        self.counts[group.index()]
    }

    pub fn tabs(&self) -> Vec<(Group, String)> {
        let mut out = Vec::new();
        for group in GROUPS {
            if self.lines.iter().any(|line| line.group == group) {
                let count = self.counts[group.index()];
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
        let has = |group: Group| self.lines.iter().any(|line| line.group == group);
        if self.stopped && has(Group::NotStarted) {
            return Some(Group::NotStarted);
        }
        if has(Group::NotDeleted) {
            return Some(Group::NotDeleted);
        }
        if has(Group::Overwritten) {
            return Some(Group::Overwritten);
        }
        GROUPS.into_iter().find(|&group| has(group))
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

fn build_log_line(counts: &[u64; 4], stopped: bool) -> String {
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
    lines: &mut Vec<Line>,
    counts: &mut [u64; 4],
) {
    let is_single_file = result.kind == crate::core::run::TargetKind::File;
    let name_s: SharedString = name.into();
    let folder_s: SharedString = folder.into();

    // Not deleted: one per failure.
    for failure in &result.failures {
        let (failure_name, failure_folder) = split_path(&failure.path);
        let mut note = reason_text(failure.reason).to_owned();
        if failure.content_overwritten {
            note.push_str(", content already changed");
        }
        lines.push(Line {
            group: Group::NotDeleted,
            name: failure_name.into(),
            folder: failure_folder.into(),
            note: note.into(),
            search: failure.path.to_lowercase(),
        });
    }
    if result.failures.is_empty()
        && (result.status == RootStatus::Failed || result.files_failed > 0)
    {
        lines.push(Line {
            group: Group::NotDeleted,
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
        let note = if already_gone {
            format!(
                "Partly deleted, {} not started",
                format::files(result.files_not_started)
            )
        } else if is_single_file {
            "Not started".to_owned()
        } else {
            format!("{} not started", format::files(result.files_not_started))
        };
        lines.push(Line {
            group: Group::NotStarted,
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
        let note = if is_single_file {
            reason
        } else {
            format!(
                "{reason}, {}",
                format::files(result.files_may_be_recoverable)
            )
        };
        lines.push(Line {
            group: Group::MayBeRecoverable,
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
            name: name_s.clone(),
            folder: folder_s.clone(),
            note: note.into(),
            search: search.clone(),
        });
    }

    // Counts are file counts summed over results (once per result, not per line).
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

fn trash_entry_name(entry: &crate::core::run::TrashEntry) -> String {
    match &entry.name {
        Some(EntryName::Original(name) | EntryName::InBin(name)) => {
            name.to_string_lossy().into_owned()
        }
        None => entry.result.requested_path.clone(),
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
        if let crate::core::vault::Item::Path { path, .. } = &left.item {
            notes.push(format!("Kept: {path} (no longer in the presets)").into());
        }
    }
    match &finished.cleanup {
        crate::core::run::Cleanup::NotRequested => {}
        crate::core::run::Cleanup::Stopped => notes.push("Free space not cleaned: stopped".into()),
        crate::core::run::Cleanup::NoDrive => notes.push("Free space: no drive to clean".into()),
        crate::core::run::Cleanup::Broke => notes.push("Free space cleanup broke off".into()),
        crate::core::run::Cleanup::Steps(steps) => {
            notes.extend(steps.iter().map(|step| {
                let status = match step.status {
                    crate::core::run::CleanupStatus::Done => "cleaned",
                    crate::core::run::CleanupStatus::NotChecked => "not checked",
                    crate::core::run::CleanupStatus::Declined => "declined",
                    crate::core::run::CleanupStatus::Unsupported => "not supported",
                    crate::core::run::CleanupStatus::Failed => "failed",
                    crate::core::run::CleanupStatus::NotStarted => "not started",
                };
                format!("Free space on {}: {status}", step.volume).into()
            }));
        }
    }
    if matches!(
        finished.list,
        crate::core::run::ListUpdate::NotSaved(_) | crate::core::run::ListUpdate::Broke
    ) {
        notes.push("The saved list was not updated. Deleted items may still be listed".into());
    }
    notes
}

#[cfg(test)]
mod tests;

