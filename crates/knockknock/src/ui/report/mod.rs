use std::path::Path;

use gpui_kit::SharedString;

use crate::core::review::LeftOutReason;
use crate::core::run::{
    Cleanup, CleanupStatus, End, Finished, ListUpdate, ReasonCountDto, RootResultDto, RootStatus,
    TargetKind, TrashEntry, TrashLeft, WriteCheckOutcome,
};
use crate::core::scan::EntryName;
use crate::core::vault::{Item, SaveOutcome};

use super::format;
use super::gate::submit::MAY_REMAIN;
use super::model::{reason_text, recoverable_text, trash_name};
use super::shell::copy;
use crate::core::run::NoAdminRights;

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
    /// Whether the clipboard was emptied; None when the run had none.
    pub clipboard: Option<bool>,
}

const FILE_VAULT_ON: &str =
    "FileVault is on: once the Mac is off, reading its drive takes a password or recovery key";
/// Apple: data deleted before FileVault was turned on can stay readable on some
/// Macs, so this promises only what is deleted later.
const FILE_VAULT_OFF: &str =
    "FileVault is off: turn it on to protect what you delete later on this Mac";

/// The short reason shown for a run that went on without administrator rights.
pub(in crate::ui) fn admin_rights_reason(reason: &NoAdminRights) -> &'static str {
    match reason {
        NoAdminRights::Declined => "Administrator rights not given",
        NoAdminRights::Unavailable(unavailable) => match unavailable {
            crate::core::admin_helper::Unavailable::Account(_) => {
                "This account can't get administrator rights"
            }
            crate::core::admin_helper::Unavailable::NoPrompt
            | crate::core::admin_helper::Unavailable::NoHelper
            | crate::core::admin_helper::Unavailable::MemoryProgramsForbidden => {
                "Couldn't get administrator rights"
            }
        },
        NoAdminRights::Failed(_) => "Couldn't get administrator rights",
    }
}

/// The log line: the reason, with technical detail for a failed start.
pub(in crate::ui) fn admin_rights_log_line(reason: &NoAdminRights) -> String {
    let text = admin_rights_reason(reason);
    match reason {
        NoAdminRights::Failed(detail) => {
            if detail.is_empty() {
                text.to_owned()
            } else {
                format!("{text}: {detail}")
            }
        }
        NoAdminRights::Declined | NoAdminRights::Unavailable(_) => text.to_owned(),
    }
}

impl Report {
    pub fn say_file_vault(&mut self, on: bool) {
        let note = if on { FILE_VAULT_ON } else { FILE_VAULT_OFF };
        self.notes.push(note.into());
    }

    pub fn with_admin_rights_note(mut self, note: Option<SharedString>) -> Self {
        if let Some(note) = note {
            self.notes.push(note);
        }
        self
    }

    /// `clipboard`: whether it was emptied, when the run held it.
    pub fn broke_off(clipboard: Option<bool>) -> Self {
        let mut report = Self {
            heading: "Not everything was deleted".to_owned(),
            alarm: true,
            sub: String::new(),
            log_line: "Not everything was deleted".to_owned(),
            notes: vec!["The run broke off. What happened to the items is unknown".into()],
            lines: Vec::new(),
            counts: [0; 4],
            held: [0; 4],
            stopped: false,
            clipboard,
        };
        match clipboard {
            Some(true) => report.notes.push(copy::CLIPBOARD_CLEARED.into()),
            Some(false) => report.add_lines(vec![clipboard_stayed()]),
            None => {}
        }
        report
    }

    fn add_lines(&mut self, lines: Vec<Line>) {
        for line in lines {
            self.held[line.group.index()] += 1;
            self.lines.push(line);
        }
        self.lines.sort_by_key(|line| line.group.index());
    }

    pub fn new(finished: &Finished, clipboard: Option<bool>) -> Self {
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

        // Nothing but the clipboard ran: there is no file to speak of.
        let only_clipboard =
            clipboard.is_some() && items.is_empty() && unknown.is_empty() && !saw_broke;
        let mut notes = build_notes(finished);
        let stopped = finished.stopped;
        let mut held = [0; 4];
        for line in &lines {
            held[line.group.index()] += 1;
        }
        let has_not_started = held[Group::NotStarted.index()] > 0;
        let not_deleted = held[Group::NotDeleted.index()] as u64;
        let (heading, alarm) = match clipboard {
            Some(true) if only_clipboard && !stopped => (copy::CLIPBOARD_CLEARED.to_owned(), false),
            // Not a file, so never counted as one.
            Some(false)
                if !stopped
                    && !saw_broke
                    && !has_not_started
                    && counts[Group::NotDeleted.index()] == 0
                    && not_deleted == 0 =>
            {
                ("1 item is still here".to_owned(), true)
            }
            _ => heading(
                stopped,
                &counts,
                not_deleted + u64::from(clipboard == Some(false)),
                has_not_started,
                saw_broke,
                lines.is_empty() && clipboard.is_none(),
            ),
        };
        let sub = if only_clipboard {
            String::new()
        } else {
            build_sub(&counts, stopped, items)
        };
        let log_line = build_log_line(&counts, &held, stopped, clipboard, only_clipboard);
        // A heading that already says it needs no note.
        if clipboard == Some(true) && heading != copy::CLIPBOARD_CLEARED {
            notes.push(copy::CLIPBOARD_CLEARED.into());
        }

        let mut report = Self {
            heading,
            alarm,
            sub,
            log_line,
            notes,
            lines: Vec::new(),
            counts,
            held: [0; 4],
            stopped,
            clipboard,
        };
        if clipboard == Some(false) {
            lines.push(clipboard_stayed());
        }
        report.add_lines(lines);
        report
    }

    /// Items that stayed, without the clipboard: it is no file.
    pub fn files_stayed(&self) -> u64 {
        let held = self.held[Group::NotDeleted.index()] as u64;
        let held = held - u64::from(self.clipboard == Some(false));
        held.max(self.files(Group::NotDeleted))
    }

    pub fn files(&self, group: Group) -> u64 {
        self.counts[group.index()]
    }

    /// Everything not deleted: a folder that stayed is a line, but not a file.
    pub fn stayed(&self) -> u64 {
        let held = self.held[Group::NotDeleted.index()] as u64;
        held.max(self.files(Group::NotDeleted))
    }

    pub fn has(&self, group: Group) -> bool {
        self.held[group.index()] > 0
    }

    pub fn tabs(&self) -> Vec<(Group, String)> {
        let mut out = Vec::new();
        for group in GROUPS {
            if self.has(group) {
                let count = match group {
                    Group::NotDeleted => self.stayed(),
                    _ => self.files(group),
                };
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
    held: u64,
    has_not_started: bool,
    saw_broke: bool,
    no_lines: bool,
) -> (String, bool) {
    if stopped {
        return ("Stopped".to_owned(), true);
    }
    let failed = counts[Group::NotDeleted.index()];
    // A folder that stayed is no file, and what it holds may be unknown.
    if failed > 0 && held > failed && !saw_broke {
        return (
            format!("{} items are still here", format::count(held)),
            true,
        );
    }
    if failed > 0 {
        let word = if failed == 1 { "file is" } else { "files are" };
        return (format!("{} {word} still here", format::count(failed)), true);
    }
    if held > 0 || saw_broke {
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

/// How the write check went for what counts as overwritten. The engine gives one
/// outcome for each item, the worst of its files.
fn check_text(items: &[RootResultDto]) -> Option<&'static str> {
    let outcomes = || {
        let overwritten = items.iter().filter(|item| item.files_overwritten > 0);
        overwritten.map(|item| item.write_check)
    };
    let any = |outcome| outcomes().any(|found| found == outcome);
    if any(WriteCheckOutcome::Failed) {
        Some("Write check failed for some")
    } else if any(WriteCheckOutcome::NotRun) {
        let none = outcomes().all(|found| found == WriteCheckOutcome::NotRun);
        Some(if none {
            "Write check not run"
        } else {
            "Write check not run for some"
        })
    } else if any(WriteCheckOutcome::PassedCached) {
        // The engine counts no file as overwritten that it could only read back
        // from memory, so that file is in another group of the report.
        Some("Write check passed for all overwritten files")
    } else {
        any(WriteCheckOutcome::Passed).then_some("Write check passed, read from the drive")
    }
}

fn build_sub(counts: &[u64; 4], stopped: bool, items: &[RootResultDto]) -> String {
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
    if let Some(check) = check_text(items) {
        out.push_str(". ");
        out.push_str(check);
    }
    out.push_str(". Old file names can stay in disk records");
    let on_ssd = |item: &RootResultDto| item.on_ssd && item.files_overwritten > 0;
    if items.iter().any(on_ssd) {
        out.push_str(", older copies on the SSD");
    }
    out.push('.');
    out
}

fn clipboard_stayed() -> Line {
    Line {
        group: Group::NotDeleted,
        icon: "icons/clipboard.svg",
        name: "Clipboard".into(),
        folder: "".into(),
        note: "Couldn't be cleared".into(),
        search: "clipboard".to_owned(),
    }
}

fn build_log_line(
    counts: &[u64; 4],
    held: &[usize; 4],
    stopped: bool,
    clipboard: Option<bool>,
    only_clipboard: bool,
) -> String {
    let overwritten = counts[Group::Overwritten.index()];
    let recoverable = counts[Group::MayBeRecoverable.index()];
    let not_deleted = counts[Group::NotDeleted.index()];
    let not_started = counts[Group::NotStarted.index()];
    let mut parts = Vec::new();
    if !only_clipboard {
        parts.push(format!("{} overwritten", format::files(overwritten)));
    }
    if recoverable > 0 {
        parts.push(format!("{} may be recoverable", format::count(recoverable)));
    }
    let held_not_deleted = held[Group::NotDeleted.index()] as u64;
    if held_not_deleted > not_deleted {
        let items = format::plural(held_not_deleted, "item");
        parts.push(format!("{items} not deleted"));
    } else if not_deleted > 0 {
        parts.push(format!("{} not deleted", format::count(not_deleted)));
    }
    if not_started > 0 {
        parts.push(format!("{} not started", format::count(not_started)));
    }
    if let Some(cleared) = clipboard {
        let what = if cleared { "cleared" } else { "not cleared" };
        parts.push(format!("clipboard {what}"));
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
        let reasons = &result.recoverable_reasons;
        let notes: Vec<String> = if is_single_file || reasons.len() < 2 {
            let all: Vec<&str> = reasons.iter().map(|r| recoverable_text(r.reason)).collect();
            let reason = if all.is_empty() {
                "May be recoverable".to_owned()
            } else {
                capitalized(&all.join(", "))
            };
            vec![if is_single_file || result.files_may_be_recoverable == 0 {
                reason
            } else {
                format!(
                    "{reason}, {}",
                    format::files(result.files_may_be_recoverable)
                )
            }]
        } else {
            // These also count folders and links.
            let line = |r: &ReasonCountDto| {
                let reason = capitalized(recoverable_text(r.reason));
                format!("{reason}, {}", format::plural(r.count, "item"))
            };
            reasons.iter().map(line).collect()
        };
        for note in notes {
            lines.push(Line {
                group: Group::MayBeRecoverable,
                icon,
                name: name_s.clone(),
                folder: folder_s.clone(),
                note: note.into(),
                search: search.clone(),
            });
        }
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
            Item::Clipboard => "Clipboard",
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
                    CleanupStatus::Done => "trimmed",
                    CleanupStatus::NotChecked if cfg!(windows) => {
                        "requested, Windows does not report the result"
                    }
                    CleanupStatus::NotChecked => "requested, no result reported",
                    CleanupStatus::Declined => "declined",
                    CleanupStatus::Unsupported => "not supported",
                    CleanupStatus::Failed => "failed",
                    CleanupStatus::NotStarted => "not started",
                };
                // A drive letter brings a colon of its own.
                let volume = step.volume.trim_end_matches(':');
                format!("Free space cleanup on {volume}: {status}").into()
            }));
        }
    }
    if matches!(finished.list, ListUpdate::NotSaved(_) | ListUpdate::Broke) {
        notes.push("The saved list was not updated. Deleted items may still be listed".into());
    }
    if let ListUpdate::Saved(SaveOutcome::Saved { old_erased: false }) = finished.list {
        notes.push(MAY_REMAIN.into());
    }
    notes
}

#[cfg(test)]
pub(super) mod tests;
