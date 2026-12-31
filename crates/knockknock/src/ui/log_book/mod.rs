pub mod paths;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::core::run::{End, FileOutcome, Finished, RecoverableReason, RunEvent, Step};
use crate::core::scan::FailureReason;
use crate::core::settings::PathDisplay;

use super::format;

/// Which step the engine reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Overwriting,
    Checking,
    Renaming,
    Removing,
}

impl StepKind {
    fn bit(self) -> u8 {
        match self {
            Self::Overwriting => 1 << 0,
            Self::Checking => 1 << 1,
            Self::Renaming => 1 << 2,
            Self::Removing => 1 << 3,
        }
    }
}

impl From<&Step> for StepKind {
    fn from(step: &Step) -> Self {
        match step {
            Step::Overwriting { .. } => Self::Overwriting,
            Step::Checking { .. } => Self::Checking,
            Step::Renaming => Self::Renaming,
            Step::Removing => Self::Removing,
        }
    }
}

/// The steps that were really reported for one file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Steps(u8);

impl Steps {
    pub fn set(&mut self, kind: StepKind) {
        self.0 |= kind.bit();
    }

    pub fn has(self, kind: StepKind) -> bool {
        self.0 & kind.bit() != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// One file in the log.
#[derive(Debug, Clone)]
pub struct FileLine {
    pub number: u64,
    pub path: Arc<Path>,
    pub steps: Steps,
    pub current: Option<StepKind>,
    pub pass: u32,
    pub passes: u32,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub size: Option<u64>,
    pub outcome: Option<FileOutcome>,
    pub recoverable: Option<RecoverableReason>,
    pub failure: Option<FailureReason>,
}

impl FileLine {
    fn new(number: u64, path: Arc<Path>) -> Self {
        Self {
            number,
            path,
            steps: Steps::default(),
            current: None,
            pass: 0,
            passes: 0,
            bytes_done: 0,
            bytes_total: 0,
            size: None,
            outcome: None,
            recoverable: None,
            failure: None,
        }
    }

    fn apply_step(&mut self, step: &Step) {
        let kind = StepKind::from(step);
        self.steps.set(kind);
        self.current = Some(kind);
        match *step {
            Step::Overwriting { size } | Step::Checking { size, .. } => {
                self.size = Some(size);
            }
            Step::Renaming | Step::Removing => {}
        }
    }

    fn apply_progress(&mut self, pass: u32, passes: u32, done: u64, total: u64) {
        self.pass = pass;
        self.passes = passes;
        self.bytes_done = done;
        self.bytes_total = total;
    }

    fn finish(
        &mut self,
        outcome: FileOutcome,
        recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    ) {
        self.outcome = Some(outcome);
        self.recoverable = recoverable;
        self.failure = failure;
        self.current = None;
    }
}

/// A plain line in the log.
#[derive(Debug, Clone)]
pub struct PlainLine {
    pub at: String,
    pub kind: PlainKind,
}

#[derive(Debug, Clone)]
pub enum PlainKind {
    Text(String),
    /// Both forms are kept, so that a changed setting covers old lines too.
    Hiding {
        full: String,
        hidden: String,
    },
    Warning {
        path: Arc<Path>,
        detail: String,
        number: Option<u64>,
    },
}

impl PlainLine {
    pub fn render(&self, mode: PathDisplay) -> String {
        match &self.kind {
            PlainKind::Text(text) => text.clone(),
            PlainKind::Hiding { full, hidden } => match mode {
                PathDisplay::Full => full.clone(),
                PathDisplay::Numbered | PathDisplay::PartlyHidden => hidden.clone(),
            },
            PlainKind::Warning {
                path,
                detail,
                number,
            } => {
                let shown = match (mode, number) {
                    (PathDisplay::Numbered, None) => "An item".to_owned(),
                    (PathDisplay::Numbered, Some(n)) => paths::display(path, mode, *n),
                    _ => paths::display(path, mode, number.unwrap_or(0)),
                };
                let sanitize_number = number.unwrap_or(0);
                match paths::sanitize_detail(detail, path, mode, sanitize_number) {
                    Some(detail) if !detail.is_empty() => format!("{shown}: {detail}"),
                    _ => shown,
                }
            }
        }
    }
}

/// One line as the view sees it.
#[derive(Debug, Clone, Copy)]
pub enum Line<'a> {
    Plain(&'a PlainLine),
    File(&'a FileLine),
}

/// The log: plain lines and one line per file, in real order.
#[derive(Debug)]
pub struct LogBook {
    started: Instant,
    lines: Vec<Entry>,
    open: HashMap<PathBuf, usize>,
    // A lone Removing step may belong to a directory (no File event follows).
    // Keep it until a File event proves it was a file.
    pending_removal: HashMap<PathBuf, u64>,
    next_file_number: u64,
    stopped: bool,
    last_files: Vec<usize>,
    // The line being worked on now: the file of the latest Step or Progress.
    working: Option<usize>,
    // Where the run said it ended, until the report says it better.
    closing_line: Option<usize>,
}

#[derive(Debug)]
enum Entry {
    Plain(PlainLine),
    File(FileLine),
}

impl Default for LogBook {
    fn default() -> Self {
        Self::new()
    }
}

impl LogBook {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            lines: Vec::new(),
            open: HashMap::new(),
            pending_removal: HashMap::new(),
            next_file_number: 1,
            stopped: false,
            last_files: Vec::new(),
            working: None,
            closing_line: None,
        }
    }

    /// The line being worked on now.
    pub fn is_working(&self, index: usize) -> bool {
        self.working == Some(index)
    }

    pub fn apply(&mut self, event: &RunEvent) {
        match event {
            RunEvent::Started {
                files,
                folders,
                profiles,
                trash,
                clipboard,
            } => {
                self.working = None;
                self.pending_removal.clear();
                self.stopped = false;
                self.push_text(started_text(
                    *files, *folders, *profiles, *trash, *clipboard,
                ));
            }
            RunEvent::Step { path, step } => {
                if let Some(&index) = self.open.get(path.as_ref()) {
                    if let Entry::File(file) = &mut self.lines[index] {
                        file.apply_step(step);
                    }
                    self.mark_working(index);
                } else if matches!(step, Step::Removing) {
                    // A directory emits Removing with no File event; wait.
                    self.pending_removal.insert(path.as_ref().to_path_buf(), 0);
                } else {
                    let line = self.open_file_line(path.clone());
                    if let Entry::File(file) = &mut self.lines[line] {
                        file.apply_step(step);
                    }
                    self.mark_working(line);
                }
            }
            RunEvent::Progress {
                path,
                pass,
                passes,
                done,
                total,
            } => {
                let line = self.open_file_line(path.clone());
                if let Entry::File(file) = &mut self.lines[line] {
                    file.apply_progress(*pass, *passes, *done, *total);
                }
                self.mark_working(line);
            }
            RunEvent::Warning { path, detail } => {
                let number = self
                    .open
                    .get(path.as_ref())
                    .and_then(|&idx| match &self.lines[idx] {
                        Entry::File(file) => Some(file.number),
                        _ => None,
                    });
                self.push_plain(PlainKind::Warning {
                    path: path.clone(),
                    detail: detail.clone(),
                    number,
                });
            }
            RunEvent::File {
                path,
                outcome,
                recoverable,
                failure,
            } => {
                let line = self.file_line_for_finish(path.clone());
                if let Entry::File(file) = &mut self.lines[line] {
                    file.finish(*outcome, *recoverable, *failure);
                }
                self.open.remove(path.as_ref());
                if self.working == Some(line) {
                    self.working = None;
                }
            }
            RunEvent::Item(_) => {}
            RunEvent::Stopping => {
                self.stopped = true;
                self.push_text("Stopping".to_owned());
            }
            RunEvent::WaitingForPermission => {
                self.push_text("Waiting for your permission".to_owned());
            }
            RunEvent::WithoutAdminRights(reason) => {
                self.push_text(super::report::admin_rights_log_line(reason));
            }
            RunEvent::AdminRightsGiven => {
                self.push_text("Administrator rights given".to_owned());
            }
            RunEvent::DeletedWithAdminRights { files, folders } => {
                self.push_text(with_admin_rights_text(*files, *folders));
            }
            RunEvent::CleaningUp => {
                self.push_text("Cleaning free space".to_owned());
            }
            RunEvent::Finished(finished) => {
                self.pending_removal.clear();
                for index in self.open.values() {
                    if let Some(Entry::File(file)) = self.lines.get_mut(*index) {
                        file.current = None;
                    }
                }
                self.open.clear();
                self.working = None;
                self.push_text(finished_text(finished, self.stopped));
                // "The result is incomplete" is said nowhere else in the log.
                self.closing_line = finished.totals.and(self.lines.len().checked_sub(1));
            }
        }
    }

    /// A plain line with the current time.
    pub fn say(&mut self, text: impl AsRef<str>) {
        self.push_text(text.as_ref().to_owned());
    }

    /// The result as the report words it. It takes the place of the closing
    /// line of the run, which counts files only and misses folders.
    pub fn say_result(&mut self, text: &str) {
        if self.closing_line.take() == self.lines.len().checked_sub(1) {
            self.lines.pop();
        }
        self.say(text);
    }

    /// Compatibility for the simulated run.
    pub fn start_run(&mut self) {}

    /// A plain line that names something, and its form without the name.
    pub fn say_hiding(&mut self, full: impl Into<String>, hidden: impl Into<String>) {
        self.push_plain(PlainKind::Hiding {
            full: full.into(),
            hidden: hidden.into(),
        });
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line(&self, n: usize) -> Option<Line<'_>> {
        match self.lines.get(n)? {
            Entry::Plain(line) => Some(Line::Plain(line)),
            Entry::File(line) => Some(Line::File(line)),
        }
    }

    pub fn last_files(&self, n: usize) -> Vec<&FileLine> {
        let mut out: Vec<&FileLine> = self
            .lines
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::File(file) => Some(file),
                Entry::Plain(_) => None,
            })
            .take(n)
            .collect();
        out.reverse();
        out
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.open.clear();
        self.pending_removal.clear();
        self.last_files.clear();
        self.working = None;
        self.next_file_number = 1;
        self.stopped = false;
        self.closing_line = None;
        self.started = Instant::now();
    }

    fn open_file_line(&mut self, path: Arc<Path>) -> usize {
        if let Some(&index) = self.open.get(path.as_ref()) {
            return index;
        }
        let index = self.lines.len();
        let number = self.next_file_number;
        self.next_file_number += 1;
        let mut line = FileLine::new(number, path.clone());
        if self.pending_removal.remove(path.as_ref()).is_some() {
            line.apply_step(&Step::Removing);
        }
        self.lines.push(Entry::File(line));
        self.touch_file(index);
        self.open.insert(path.as_ref().to_path_buf(), index);
        index
    }

    fn file_line_for_finish(&mut self, path: Arc<Path>) -> usize {
        if let Some(&index) = self.open.get(path.as_ref()) {
            return index;
        }
        // A File event without any Step still gets a line.
        let index = self.lines.len();
        let number = self.next_file_number;
        self.next_file_number += 1;
        let mut line = FileLine::new(number, path.clone());
        if self.pending_removal.remove(path.as_ref()).is_some() {
            line.apply_step(&Step::Removing);
        }
        self.lines.push(Entry::File(line));
        self.touch_file(index);
        index
    }

    fn touch_file(&mut self, index: usize) {
        if let Some(pos) = self.last_files.iter().position(|&i| i == index) {
            self.last_files.remove(pos);
        }
        self.last_files.push(index);
        if self.last_files.len() > 3 {
            self.last_files.remove(0);
        }
    }

    fn mark_working(&mut self, index: usize) {
        self.working = Some(index);
        self.touch_file(index);
    }

    pub fn last_file_indexes(&self) -> &[usize] {
        &self.last_files
    }

    pub fn last_text(&self, mode: PathDisplay) -> String {
        match self.lines.last() {
            Some(Entry::Plain(line)) => line.render(mode),
            Some(Entry::File(file)) => paths::display(&file.path, mode, file.number),
            None => String::new(),
        }
    }

    fn push_text(&mut self, text: String) {
        self.push_plain(PlainKind::Text(text));
    }

    fn push_plain(&mut self, kind: PlainKind) {
        let seconds = self.started.elapsed().as_secs();
        let at = format!("{:02}:{:02}", seconds / 60, seconds % 60);
        self.lines.push(Entry::Plain(PlainLine { at, kind }));
    }
}

fn started_text(
    files: usize,
    folders: usize,
    profiles: usize,
    trash: usize,
    clipboard: bool,
) -> String {
    let mut parts = Vec::new();
    if files > 0 {
        parts.push(format::plural(files as u64, "file"));
    }
    if folders > 0 {
        parts.push(format::plural(folders as u64, "folder"));
    }
    if profiles > 0 {
        parts.push(format::plural(profiles as u64, "profile"));
    }
    if trash > 0 {
        parts.push(format!("{} bin entries", format::count(trash as u64)));
    }
    if clipboard {
        parts.push("clipboard".to_owned());
    }
    if parts.is_empty() {
        "Started".to_owned()
    } else {
        format!("Started: {}", parts.join(", "))
    }
}

fn with_admin_rights_text(files: u64, folders: u64) -> String {
    let mut parts = Vec::new();
    // A count of 0 files is said when there is nothing else to say.
    if files > 0 || folders == 0 {
        parts.push(format::files(files));
    }
    if folders > 0 {
        parts.push(format::plural(folders, "folder"));
    }
    format!("Deleted with administrator rights: {}", parts.join(", "))
}

fn finished_text(finished: &Finished, stopped: bool) -> String {
    let Some(totals) = finished.totals else {
        return "Finished, but the result is incomplete".to_owned();
    };
    let files = totals.files;
    let mut parts = Vec::new();
    if files.overwritten > 0 {
        parts.push(format!("{} overwritten", format::files(files.overwritten)));
    }
    if files.may_be_recoverable > 0 {
        parts.push(format!(
            "{} may be recoverable",
            format::files(files.may_be_recoverable)
        ));
    }
    if files.not_deleted > 0 {
        parts.push(format!("{} not deleted", format::files(files.not_deleted)));
    }
    if files.not_started > 0 {
        parts.push(format!("{} not started", format::files(files.not_started)));
    }
    let prefix = if stopped || finished.stopped {
        "Stopped"
    } else {
        "Finished"
    };
    if parts.is_empty() {
        // No file counts reported - but totals exist. Show a truthful summary.
        match &finished.end {
            End::Reported { .. } | End::Broke { .. } => prefix.to_owned(),
        }
    } else {
        format!("{prefix}: {}", parts.join(", "))
    }
}
