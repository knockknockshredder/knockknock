//! What the confirmation says, made from the review and a fresh count of what
//! it holds. It states what the core reports and decides nothing.

use std::collections::{HashMap, HashSet};

use std::sync::Arc;

use super::super::format;
use super::super::model::{browser_name, reason_text, recoverable_text, trash_name};
use crate::core::computer::{Browser, Running};
use crate::core::review::{Excluded, Review, ReviewItem, Status};
use crate::core::scan::{AdminFiles, FailureReason, ItemScan, ListedEntry, TrashReason};
use crate::core::vault::{Item, PathKind, PresetId};

/// One line of the dialog: a number, what it counts, and what a click shows.
#[derive(Debug)]
pub struct Line {
    pub number: Option<u64>,
    pub text: String,
    pub details: Details,
}

#[derive(Debug)]
pub enum Details {
    None,
    Text(Vec<String>),
    /// Entries of the bins by drive. A name is read only when it is shown.
    Trash(Arc<Vec<(String, ListedEntry)>>),
}

impl Details {
    pub fn len(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Text(lines) => lines.len(),
            Self::Trash(entries) => entries.len(),
        }
    }
}

#[derive(Debug)]
pub struct Summary {
    pub review: Review,
    pub pin_needed: bool,
    pub title: String,
    pub subtitle: String,
    /// What the delete button says; `None` when nothing can be deleted.
    pub button: Option<String>,
    pub lines: Vec<Line>,
    /// Files of each included item, in the order of the review.
    pub files: Vec<u64>,
    /// How many of the admin-rights items a consent covers.
    pub admin_covered: usize,
    /// How many items need administrator rights in total.
    pub admin_total: usize,
}

/// What was found out for a review, off the interface thread.
pub struct Facts {
    pub review: Review,
    /// One for each included item, in the order of the review.
    pub counted: Vec<ItemScan>,
    pub admin: AdminFiles,
    pub covered: usize,
    pub browsers: Vec<Browser>,
    pub pin_needed: bool,
    /// The names of the selected presets.
    pub presets: Vec<(PresetId, String)>,
}

pub fn included(review: &Review) -> impl Iterator<Item = &ReviewItem> {
    review
        .items()
        .iter()
        .filter(|entry| entry.status() == Status::Included)
}

fn shown(item: &Item) -> String {
    match item {
        Item::Path { path, .. } => path.clone(),
        Item::BrowserProfile {
            browser_id,
            profile_path,
        } => format!("{}: {profile_path}", browser_name(browser_id)),
        Item::RecycleBin => trash_name().to_owned(),
        Item::Clipboard => "Clipboard".to_owned(),
    }
}

fn names(ids: &[&str]) -> String {
    let names: Vec<&str> = ids.iter().map(|id| browser_name(id)).collect();
    names.join(", ")
}

fn line(number: impl Into<Option<u64>>, text: impl Into<String>, details: Details) -> Line {
    Line {
        number: number.into(),
        text: text.into(),
        details,
    }
}

/// "1 item", "3 items" in a line whose number stands apart.
fn word(n: u64, one: &str, many: &str) -> String {
    (if n == 1 { one } else { many }).to_owned()
}

fn trash_reason(reason: TrashReason) -> &'static str {
    match reason {
        TrashReason::Link => "Location is a link",
        TrashReason::NotADirectory => "Location is not a folder",
        TrashReason::PermissionDenied => "Access denied",
        TrashReason::Io => "Could not read location",
    }
}

#[derive(Default)]
struct Total {
    files: u64,
    bytes: u64,
}

pub fn summary(facts: Facts) -> Summary {
    let Facts {
        review,
        counted,
        admin,
        covered,
        browsers,
        pin_needed,
        presets,
    } = facts;
    let items: Vec<&ReviewItem> = included(&review).collect();

    let listed: HashSet<(&str, &str)> = review
        .bins()
        .iter()
        .flat_map(|bin| bin.items.iter().map(|id| (bin.drive.as_str(), id.as_str())))
        .collect();
    let mut entries: Vec<(String, ListedEntry)> = Vec::new();
    let mut total = Total::default();
    let mut by_preset: HashMap<&PresetId, u64> = HashMap::new();
    let mut files_of: Vec<u64> = Vec::with_capacity(items.len());
    let mut partial: Vec<String> = Vec::new();
    for (entry, scan) in items.iter().zip(&counted) {
        let files = if *entry.item() == Item::RecycleBin {
            if let crate::core::scan::Detail::Bins(bins) = &scan.detail {
                for bin in bins.iter() {
                    let reviewed = bin
                        .entries
                        .iter()
                        .filter(|found| listed.contains(&(bin.drive.as_str(), found.id.as_str())));
                    entries.extend(reviewed.map(|found| (bin.drive.clone(), found.clone())));
                }
            }
            total.bytes += review.bins().iter().map(|bin| bin.bytes).sum::<u64>();
            listed.len() as u64
        } else {
            total.bytes = total.bytes.saturating_add(scan.tally.bytes);
            if scan.tally.is_partial() {
                partial.push(partial_line(entry.item(), scan));
            }
            scan.tally.files
        };
        total.files += files;
        files_of.push(files);
        if let Some(preset) = entry.presets().first() {
            *by_preset.entry(preset).or_default() += files;
        }
    }

    let mut lines = Vec::new();
    if presets.len() > 1 {
        for (id, name) in &presets {
            let files = by_preset.get(id).copied().unwrap_or(0);
            let text = format!("{} in {name}", word(files, "file", "files"));
            lines.push(line(files, text, Details::None));
        }
    }
    browser_lines(&review, &items, &browsers, &mut lines);
    if !review.read_only().is_empty() {
        let n = review.read_only().len() as u64;
        lines.push(line(
            n,
            word(
                n,
                "read-only file will be deleted too",
                "read-only files will be deleted too",
            ),
            Details::Text(review.read_only().to_vec()),
        ));
    }
    admin_line(&admin, &mut lines);
    let protected: Vec<String> = items
        .iter()
        .filter_map(|entry| {
            let reason = entry.protected()?;
            Some(format!("{}: {}", reason_text(reason), shown(entry.item())))
        })
        .collect();
    if !protected.is_empty() {
        let n = protected.len() as u64;
        lines.push(line(
            n,
            word(
                n,
                "system location will be deleted",
                "system locations will be deleted",
            ),
            Details::Text(protected),
        ));
    }
    forecast_lines(&items, &files_of, &mut lines);
    let refused: Vec<String> = review
        .items()
        .iter()
        .filter_map(|entry| {
            let why = match entry.status() {
                Status::Included => return None,
                Status::Excluded(Excluded::Refused(FailureReason::NotFound)) => "Not found",
                Status::Excluded(Excluded::Refused(reason)) => reason_text(reason),
                Status::Excluded(Excluded::TrashEmpty) => "Empty",
            };
            Some(format!("{why}: {}", shown(entry.item())))
        })
        .collect();
    if !refused.is_empty() {
        let n = refused.len() as u64;
        let text = word(n, "item won't be deleted", "items won't be deleted");
        lines.push(line(n, text, Details::Text(refused)));
    }
    if !partial.is_empty() {
        let n = partial.len() as u64;
        let text = word(
            n,
            "item couldn't be read completely",
            "items couldn't be read completely",
        );
        lines.push(line(n, text, Details::Text(partial)));
    }
    trash_lines(&review, entries, &mut lines);
    let clipboard = review.counts().clipboard;
    if clipboard {
        let text = "Clipboard, not its history or synced copies";
        lines.push(line(None, text, Details::None));
    }
    if review.shadow_copies_possible() {
        let text = "Windows shadow copies may keep older versions";
        lines.push(line(None, text, Details::None));
    }
    if review.legacy_replaced() {
        let text = "Uses Automatic: the saved method doesn't fit these drives";
        lines.push(line(None, text, Details::None));
    }
    if review.restart_to_finish() {
        let text = "A restart may be needed to finish";
        lines.push(line(None, text, Details::None));
    }

    let size = format::size(total.bytes);
    let what = if total.files == 0 {
        format::plural(items.len() as u64, "item")
    } else {
        format::files(total.files)
    };
    let sources: Vec<&str> = presets.iter().map(|(_, name)| name.as_str()).collect();
    let sources = match sources.as_slice() {
        [one] => (*one).to_owned(),
        _ => format::plural(sources.len() as u64, "preset"),
    };
    let blocked = review.blocker().is_some();
    let (title, subtitle, button) = if blocked {
        ("Nothing to delete".to_owned(), sources, None)
    } else {
        // Of the clipboard alone no size is known.
        let size = if clipboard && items.len() == 1 {
            String::new()
        } else {
            format!(", {size}")
        };
        let subtitle = format!(
            "{sources}, {}{size}. This can't be undone.",
            format::plural(items.len() as u64, "item")
        );
        (
            format!("Delete {what}?"),
            subtitle,
            Some(format!("Delete {what}")),
        )
    };
    let admin_total = admin
        .items
        .iter()
        .map(|item| item.paths.len())
        .sum::<usize>();
    Summary {
        review,
        pin_needed,
        title,
        subtitle,
        button,
        lines,
        files: files_of,
        admin_covered: covered,
        admin_total,
    }
}

fn admin_line(admin: &AdminFiles, lines: &mut Vec<Line>) {
    let paths: Vec<String> = admin
        .items
        .iter()
        .flat_map(|item| &item.paths)
        .map(|path| path.display().to_string())
        .collect();
    if !paths.is_empty() {
        let n = paths.len() as u64;
        let text = word(
            n,
            "item needs administrator rights",
            "items need administrator rights",
        );
        lines.push(line(n, text, Details::Text(paths)));
    }
}

fn partial_line(item: &Item, scan: &ItemScan) -> String {
    let tally = &scan.tally;
    let mut why = Vec::new();
    if tally.unreadable > 0 {
        why.push(format!("{} unreadable", format::count(tally.unreadable)));
    }
    if tally.too_deep > 0 {
        why.push(format!("{} too deep", format::count(tally.too_deep)));
    }
    if tally.refused > 0 {
        why.push(format!("{} refused", format::count(tally.refused)));
    }
    format!("{}: {}", why.join(", "), shown(item))
}

fn browser_lines(
    review: &Review,
    items: &[&ReviewItem],
    browsers: &[Browser],
    lines: &mut Vec<Line>,
) {
    let closing = review.browsers_to_close();
    // What a chosen file or folder needs closed, and the note for profiles.
    let needs: Vec<String> = items
        .iter()
        .filter(|entry| !entry.browser_data().is_empty())
        .map(|entry| {
            let browsers = names(entry.browser_data());
            format!("Needs {browsers} closed: {}", shown(entry.item()))
        })
        .collect();
    if !closing.is_empty() {
        let n = closing.len() as u64;
        let all: Vec<&str> = closing
            .iter()
            .map(|browser| match browser.browser_id.as_str() {
                "firefox" => "Mozilla Firefox (all editions)",
                id => browser_name(id),
            })
            .collect();
        let text = format!(
            "{} will close completely: {}",
            word(n, "open browser", "open browsers"),
            all.join(", ")
        );
        let mut details = vec!["Their other profiles close too".to_owned()];
        details.extend(needs);
        lines.push(line(n, text, Details::Text(details)));
    } else if !needs.is_empty() {
        let n = needs.len() as u64;
        let text = word(n, "item holds browser data", "items hold browser data");
        lines.push(line(n, text, Details::Text(needs)));
    }

    let mut concerned: Vec<&str> = Vec::new();
    let mut profiles = 0;
    for entry in items {
        if let Item::BrowserProfile { browser_id, .. } = entry.item() {
            profiles += 1;
            concerned.push(browser_id);
        }
        concerned.extend(entry.browser_data());
    }
    let unknown: Vec<&str> = browsers
        .iter()
        .filter(|browser| {
            concerned.contains(&browser.id.as_str())
                && browser
                    .profiles
                    .iter()
                    .any(|profile| profile.running == Running::Unknown)
        })
        .map(|browser| browser.id.as_str())
        .collect();
    if !unknown.is_empty() {
        let text = format!("Can't confirm closed: {}. Its data stays", names(&unknown));
        lines.push(line(unknown.len() as u64, text, Details::None));
    }
    if profiles > 0 {
        let text = word(profiles, "browser profile", "browser profiles")
            + ": synced copies and accounts stay";
        lines.push(line(profiles, text, Details::None));
    }
}

/// The review's forecast, one line for each reason.
fn forecast_lines(items: &[&ReviewItem], files_of: &[u64], lines: &mut Vec<Line>) {
    let mut reasons: Vec<(_, u64, bool, Vec<String>)> = Vec::new();
    let mut folders = false;
    let mut paths = 0;
    for (entry, &files) in items.iter().zip(files_of) {
        let Item::Path { kind, .. } = entry.item() else {
            continue;
        };
        paths += 1;
        // A folder is judged by its drive only.
        let folder = *kind == PathKind::Directory;
        folders |= folder;
        let Some(reason) = entry.forecast() else {
            continue;
        };
        let place = match reasons.iter().position(|found| found.0 == reason) {
            Some(place) => place,
            None => {
                reasons.push((reason, 0, false, Vec::new()));
                reasons.len() - 1
            }
        };
        reasons[place].1 += files;
        reasons[place].2 |= folder;
        reasons[place].3.push(shown(entry.item()));
    }
    if reasons.is_empty() && paths > 0 {
        let note = if folders {
            "Folders were checked by their drive only"
        } else {
            "Each file was checked"
        };
        lines.push(line(
            None,
            "Overwrite in place expected",
            Details::Text(vec![note.to_owned()]),
        ));
    }
    for (reason, files, at_least, paths) in reasons {
        let start = if at_least { "At least: " } else { "" };
        let text = format!(
            "{start}{} may stay recoverable: {}",
            word(files, "file", "files"),
            recoverable_text(reason)
        );
        lines.push(line(files, text, Details::Text(paths)));
    }
}

fn trash_lines(review: &Review, entries: Vec<(String, ListedEntry)>, lines: &mut Vec<Line>) {
    let bin = trash_name();
    if !entries.is_empty() {
        let n = entries.len() as u64;
        let text = format!("{} in the {bin}", word(n, "entry", "entries"));
        lines.push(line(n, text, Details::Trash(Arc::new(entries))));
    }
    let refused: Vec<String> = review
        .trash_refused()
        .iter()
        .map(|(entry, reason)| format!("{entry}: {}", reason_text(*reason)))
        .collect();
    if !refused.is_empty() {
        let n = refused.len() as u64;
        let text = format!("{} stay in the {bin}", word(n, "entry", "entries"));
        lines.push(line(n, text, Details::Text(refused)));
    }
    let unreadable: Vec<String> = review
        .bins()
        .iter()
        .filter_map(|bin| Some(format!("{}: {}", bin.drive, trash_reason(bin.error?))))
        .collect();
    if !unreadable.is_empty() {
        let n = unreadable.len() as u64;
        let text = format!(
            "{} couldn't be read. What is there stays",
            word(n, "drive", "drives")
        );
        lines.push(line(n, text, Details::Text(unreadable)));
    }
}
