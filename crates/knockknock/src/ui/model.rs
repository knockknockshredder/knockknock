//! From what the core knows to what is drawn: names, places, notes, numbers, and
//! the one list the selected presets make. Which things count once is decided by
//! the core's overlap; this module only shows it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use crate::core::run::RecoverableReason;
use crate::core::scan::{
    overlap, Detail, FailureReason, Folders, ItemScan, ListedBin, Share, State, Tally,
};

use crate::core::vault::{Item, Preset, PresetId};

use super::format;
use super::map::Square;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Browser {
    Chrome,
    Firefox,
    Edge,
    Brave,
    /// One without a mark of its own.
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Profile(Browser),
    Bin,
    Clipboard,
    Folder,
    File,
}

/// What the row says about an item before anything runs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Note {
    Refused(FailureReason),
    /// Part of it could not be counted.
    Partial(Tally),
    /// Counted as part of the folder of this name.
    Inside(String),
}

impl Note {
    pub fn text(&self) -> String {
        match self {
            Self::Refused(reason) => reason_text(*reason).to_owned(),
            Self::Partial(tally) if tally.unreadable > 0 => "Partly unreadable".to_owned(),
            Self::Partial(tally) if tally.too_deep > 0 => "Too deep in places".to_owned(),
            Self::Partial(_) => "Not all of it can be deleted".to_owned(),
            Self::Inside(folder) => format!("Inside {folder}"),
        }
    }

    /// Whether it belongs under "Check first".
    pub fn to_check(&self) -> bool {
        !matches!(self, Self::Inside(_))
    }
}

pub fn reason_text(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::NotFound => "Not found",
        FailureReason::PermissionDenied => "No permission",
        FailureReason::InUse => "In use",
        FailureReason::ReadOnlyFilesystem => "On a read-only drive",
        FailureReason::HardLink => "Has hard links",
        FailureReason::Link => "A link",
        FailureReason::Network => "On a network drive",
        FailureReason::ProtectedSystem => "System location",
        FailureReason::ProtectedMountRoot => "A whole drive",
        FailureReason::ProtectedHome => "Your home folder",
        FailureReason::AppFolder => "KnockKnock's own folder",
        FailureReason::OtherMount => "Inside another mounted drive",
        FailureReason::SpecialFile => "Special file",
        FailureReason::TooDeep => "Nested too deeply",
        FailureReason::Changed => "Changed during deletion",
        FailureReason::KindMismatch => "Not what was added",
        FailureReason::DuplicateTarget => "Listed twice",
        FailureReason::InvalidPath => "Not a usable path",
        FailureReason::UnsupportedMethod => "Method not supported",
        FailureReason::BrowserNotClosed => "Browser not closed",
        FailureReason::FolderNotEmpty => "Folder not empty",
        FailureReason::Io => "Read or write error",
    }
}

/// Why data may stay recoverable, after a colon.
pub fn recoverable_text(reason: RecoverableReason) -> &'static str {
    match reason {
        RecoverableReason::FilesystemNotInPlace => "the drive writes changes elsewhere",
        RecoverableReason::FilesystemUnknown => "unknown file system",
        RecoverableReason::SharedExtents => "it shares data with another file",
        RecoverableReason::Compressed => "compressed",
        RecoverableReason::Sparse => "sparse",
        RecoverableReason::DataJournaling => "the drive journals file data",
        RecoverableReason::StoredInMetadata => "stored in the file system's records",
        RecoverableReason::AllocationUnknown => "where it is stored is unknown",
        RecoverableReason::OverwriteIncomplete => "overwrite not finished",
        RecoverableReason::WriteCheckFailed => "write check failed",
        RecoverableReason::StreamOverwriteFailed => "an attached stream wasn't overwritten",
        RecoverableReason::RemovalNotConfirmed => "removal not confirmed",
        RecoverableReason::Encrypted => "encrypted",
        RecoverableReason::DownloadNoteInMetadata => "its download note stays behind",
        RecoverableReason::ChangedAfterOverwrite => "changed after it was overwritten",
        RecoverableReason::NotReadFromDrive => "couldn't be read back from the drive",
    }
}

fn browser(id: &str) -> (Browser, &str) {
    match id {
        "chrome" => (Browser::Chrome, "Google Chrome"),
        "firefox" => (Browser::Firefox, "Mozilla Firefox"),
        "edge" => (Browser::Edge, "Microsoft Edge"),
        "brave" => (Browser::Brave, "Brave"),
        "opera" => (Browser::Other, "Opera"),
        "vivaldi" => (Browser::Other, "Vivaldi"),
        "tor browser" => (Browser::Other, "Tor Browser"),
        "chromium" => (Browser::Other, "Chromium"),
        other => (Browser::Other, other),
    }
}

pub fn browser_name(id: &str) -> &str {
    browser(id).1
}

pub fn trash_name() -> &'static str {
    if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

/// The drives of the bins, as "C: and E:".
fn drives(bins: &[ListedBin]) -> String {
    let drives: Vec<&str> = bins.iter().map(|bin| bin.drive.as_str()).collect();
    match drives.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

fn last_part(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Which thing an item is, for looking up what was counted.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Path(String, u8),
    Profile(String, String),
    Trash,
    Clipboard,
}

pub fn key(item: &Item) -> Key {
    match item {
        Item::Path { path, kind } => Key::Path(path.clone(), *kind as u8),
        Item::BrowserProfile {
            browser_id,
            profile_path,
        } => Key::Profile(browser_id.clone(), profile_path.clone()),
        Item::RecycleBin => Key::Trash,
        Item::Clipboard => Key::Clipboard,
    }
}

/// What has been counted so far.
#[derive(Default)]
pub struct Scans(HashMap<Key, (ItemScan, bool)>);

impl Scans {
    /// Keeps the finished count of an item while it is counted again, so that
    /// numbers never drop back.
    pub fn put(&mut self, key: Key, result: ItemScan, done: bool) -> bool {
        if !done && self.done(&key) {
            return false;
        }
        self.0.insert(key, (result, done));
        true
    }

    pub fn forget(&mut self, key: &Key) {
        self.0.remove(key);
    }

    pub fn get(&self, key: &Key) -> Option<&ItemScan> {
        self.0.get(key).map(|(result, _)| result)
    }

    pub fn done(&self, key: &Key) -> bool {
        self.0.get(key).is_some_and(|(_, done)| *done)
    }

    /// Whether the item takes part in counting; an unknown one does.
    pub fn usable(&self, key: &Key) -> bool {
        !matches!(
            self.get(key).map(|result| result.state),
            Some(State::Missing | State::Refused(_))
        )
    }
}

/// A preset with what it holds on its own.
pub struct Shown {
    pub id: PresetId,
    pub name: String,
    pub items: Vec<Item>,
    pub keys: Vec<Key>,
    /// What counts when this preset is the only one selected.
    alone: Vec<Share>,
    pub files: u64,
    pub bytes: u64,
}

impl Shown {
    pub fn new(preset: Preset, scans: &Scans) -> Self {
        let keys: Vec<Key> = preset.items.iter().map(key).collect();
        let mut shown = Self {
            id: preset.id,
            name: preset.name,
            items: preset.items,
            keys,
            alone: Vec::new(),
            files: 0,
            bytes: 0,
        };
        shown.share(scans);
        shown
    }

    /// Asks the core again what counts once in this preset.
    pub fn share(&mut self, scans: &Scans) {
        let keys = &self.keys;
        self.alone = overlap(&[&self.items], |place| scans.usable(&keys[place.item]))
            .pop()
            .unwrap_or_default();
        self.sum(scans);
    }

    pub fn sum(&mut self, scans: &Scans) {
        (self.files, self.bytes) = (0, 0);
        for (share, key) in self.alone.iter().zip(&self.keys) {
            if *share == Share::Counts {
                if let Some(result) = scans.get(key) {
                    self.files += result.tally.files;
                    self.bytes = self.bytes.saturating_add(result.tally.bytes);
                }
            }
        }
    }

    /// The keys of items that stand for others, so that a change of what they
    /// are changes what counts.
    pub fn holders(&self, into: &mut HashSet<Key>) {
        for share in &self.alone {
            if let Share::SameAs(place) | Share::Inside(place) = share {
                into.insert(self.keys[place.item].clone());
            }
        }
    }
}

/// Browsers of which the presets name more than one profile. Only those
/// profiles need their folder in the name.
pub fn several_profiles(presets: &[Shown]) -> HashSet<String> {
    let mut seen: HashMap<&str, &str> = HashMap::new();
    let mut several = HashSet::new();
    for item in presets.iter().flat_map(|preset| &preset.items) {
        if let Item::BrowserProfile {
            browser_id,
            profile_path,
        } = item
        {
            if *seen.entry(browser_id).or_insert(profile_path) != profile_path {
                several.insert(browser_id.clone());
            }
        }
    }
    several
}

/// One row of the list: an item of a selected preset.
#[derive(Clone)]
pub struct Entry {
    /// Index of the preset, and of the item in it.
    pub preset: usize,
    pub item: usize,
    pub kind: Kind,
    pub name: String,
    pub place: String,
    /// What this row adds to the totals.
    pub files: u64,
    /// `None` until something measured it.
    pub bytes: Option<u64>,
    pub note: Option<Note>,
    /// What showing the content of a counted folder needs.
    pub folders: Option<Arc<Folders>>,
    pub bins: Option<Arc<Vec<ListedBin>>>,
    /// The folder that counts this item, if any.
    inside: Option<String>,
    /// Lower-case name and place, so typing in Find does not allocate per item.
    haystack: String,
}

impl Entry {
    pub fn new(
        preset: usize,
        index: usize,
        item: &Item,
        several: &HashSet<String>,
        inside: Option<String>,
    ) -> Self {
        let (kind, name, place) = match item {
            Item::Path { path, kind } => {
                let kind = match kind {
                    crate::core::vault::PathKind::Directory => Kind::Folder,
                    _ => Kind::File,
                };
                let place = Path::new(path)
                    .parent()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (kind, last_part(path), place)
            }
            Item::BrowserProfile {
                browser_id,
                profile_path,
            } => {
                let (mark, mut name) = {
                    let (mark, name) = browser(browser_id);
                    (mark, name.to_owned())
                };
                if several.contains(browser_id) {
                    name = format!("{name}, {}", last_part(profile_path));
                }
                (Kind::Profile(mark), name, "Browser profile".to_owned())
            }
            Item::RecycleBin => (Kind::Bin, trash_name().to_owned(), String::new()),
            Item::Clipboard => (Kind::Clipboard, "Clipboard".to_owned(), String::new()),
        };
        let haystack = format!("{name} {place}").to_lowercase();
        Self {
            preset,
            item: index,
            kind,
            name,
            place,
            files: 0,
            bytes: None,
            note: inside.clone().map(Note::Inside),
            folders: None,
            bins: None,
            inside,
            haystack,
        }
    }

    /// Takes over what was counted.
    pub fn counted(&mut self, result: &ItemScan, done: bool) {
        if self.inside.is_some() {
            return;
        }
        // The kind on disk, where there is one.
        if result.kind == crate::core::scan::Kind::Folder {
            self.kind = Kind::Folder;
        }
        self.files = result.tally.files;
        self.bytes = match result.state {
            // What it holds is never measured.
            State::Found | State::Partial if self.kind == Kind::Clipboard => None,
            State::Found | State::Partial => Some(result.tally.bytes),
            State::Missing | State::Refused(_) => None,
        };
        self.note = match result.state {
            State::Missing => Some(Note::Refused(FailureReason::NotFound)),
            State::Refused(reason) => Some(Note::Refused(reason)),
            // Only the final count says what is missing from it.
            State::Partial if done => Some(Note::Partial(result.tally)),
            State::Found | State::Partial => None,
        };
        match &result.detail {
            Detail::Folders(folders) => self.folders = Some(folders.clone()),
            Detail::Bins(bins) => {
                self.bins = Some(bins.clone());
                self.place = drives(bins);
                self.haystack = format!("{} {}", self.name, self.place).to_lowercase();
            }
            Detail::None => {}
        }
    }

    /// Whether the row has something to show below it: what was counted in a
    /// folder, a profile or the Trash.
    pub fn expands(&self) -> bool {
        if self.inside.is_some() {
            return false;
        }
        match self.kind {
            Kind::Folder => self.folders.is_some(),
            Kind::Profile(_) => self.bytes.is_some(),
            Kind::Bin => self.bins.is_some(),
            Kind::File | Kind::Clipboard => false,
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        self.haystack.contains(query)
    }

    pub fn to_check(&self) -> bool {
        self.note.as_ref().is_some_and(Note::to_check)
    }

    /// The counted things as the row writes them; nothing for a single file.
    pub fn count_text(&self) -> String {
        match self.kind {
            _ if self.inside.is_some() => String::new(),
            Kind::File | Kind::Clipboard => String::new(),
            _ if self.bytes.is_none() => String::new(),
            // An entry of the Trash may be a folder.
            Kind::Bin => format::plural(self.files, "item"),
            Kind::Folder | Kind::Profile(_) => format::files(self.files),
        }
    }

    pub fn size_text(&self) -> String {
        self.bytes.map(format::size).unwrap_or_default()
    }

    /// The full path, where the item has one.
    #[allow(dead_code)]
    pub fn path(&self) -> String {
        match self.kind {
            Kind::Profile(_) | Kind::Bin | Kind::Clipboard => self.name.clone(),
            Kind::Folder | Kind::File => Path::new(&self.place)
                .join(&self.name)
                .to_string_lossy()
                .into_owned(),
        }
    }
}

/// The entries one selected preset contributes.
pub struct Part {
    pub preset: usize,
    pub items: Range<usize>,
    pub files: u64,
    /// What the map draws for it: its files, and the clipboard as one.
    pub mapped: u64,
    pub bytes: u64,
}

/// The selected presets as one list, with everything counted once.
#[derive(Default, Clone)]
pub struct Selection {
    pub entries: Vec<Entry>,
    pub squares: Vec<Square>,
    /// What the map draws before each entry.
    before: Vec<u64>,
    pub parts: Vec<Part>,
    pub files: u64,
    pub bytes: u64,
    pub noted: u64,
    pub clipboard: bool,
    at: HashMap<Key, Vec<usize>>,
    /// The keys of items that stand for others.
    holders: HashSet<Key>,
}

impl Clone for Part {
    fn clone(&self) -> Self {
        Self {
            preset: self.preset,
            items: self.items.clone(),
            files: self.files,
            mapped: self.mapped,
            bytes: self.bytes,
        }
    }
}

impl Selection {
    pub fn new(presets: &[Shown], selected: &[usize], scans: &Scans) -> Self {
        let lists: Vec<&[Item]> = selected.iter().map(|&p| &*presets[p].items).collect();
        let shares = overlap(&lists, |place| {
            scans.usable(&presets[selected[place.preset]].keys[place.item])
        });
        let several = several_profiles(presets);
        let mut all = Self::default();
        for (&p, shares) in selected.iter().zip(&shares) {
            let start = all.entries.len();
            let preset = &presets[p];
            for (index, (item, share)) in preset.items.iter().zip(shares).enumerate() {
                let inside = match share {
                    Share::Counts => None,
                    Share::SameAs(place) => {
                        let holder = &presets[selected[place.preset]].keys[place.item];
                        all.holders.insert(holder.clone());
                        continue;
                    }
                    Share::Inside(place) => {
                        let holder = &presets[selected[place.preset]];
                        all.holders.insert(holder.keys[place.item].clone());
                        let folder = &holder.items[place.item];
                        Some(Entry::new(0, 0, folder, &several, None).name)
                    }
                };
                let key = &preset.keys[index];
                let mut entry = Entry::new(p, index, item, &several, inside);
                if let Some(result) = scans.get(key) {
                    entry.counted(result, scans.done(key));
                }
                all.at
                    .entry(key.clone())
                    .or_default()
                    .push(all.entries.len());
                all.entries.push(entry);
            }
            all.parts.push(Part {
                preset: p,
                items: start..all.entries.len(),
                files: 0,
                mapped: 0,
                bytes: 0,
            });
        }
        all.recount();
        all
    }

    pub fn entry(&self, i: usize) -> &Entry {
        &self.entries[i]
    }

    pub fn offsets(&self) -> &[u64] {
        &self.before
    }

    /// The entry that file number `n` of the whole selection belongs to.
    #[cfg(test)]
    pub fn item_of_file(&self, n: u64) -> usize {
        self.before.partition_point(|&b| b <= n).saturating_sub(1)
    }

    /// Whether something counts as part of this item.
    pub fn stands_for_others(&self, key: &Key) -> bool {
        self.holders.contains(key)
    }

    /// Takes over a new count of one item. [`Self::recount`] then adds up.
    pub fn counted(&mut self, key: &Key, result: &ItemScan, done: bool) {
        for &i in self.at.get(key).map_or(&[][..], Vec::as_slice) {
            self.entries[i].counted(result, done);
        }
    }

    pub fn recount(&mut self) {
        self.squares.clear();
        self.before.clear();
        (self.files, self.bytes, self.noted) = (0, 0, 0);
        let mut mapped = 0;
        self.clipboard = self
            .entries
            .iter()
            .any(|entry| entry.kind == Kind::Clipboard);
        for part in &mut self.parts {
            (part.files, part.bytes, part.mapped) = (0, 0, 0);
            for entry in &self.entries[part.items.clone()] {
                let drawn = match entry.kind {
                    Kind::Clipboard => 1,
                    _ => entry.files,
                };
                self.before.push(mapped + part.mapped);
                self.squares.push(Square {
                    files: drawn,
                    single_file: entry.kind == Kind::File,
                });
                part.files += entry.files;
                part.mapped += drawn;
                // A row inside a counted folder is already in its size.
                if entry.inside.is_none() {
                    part.bytes = part.bytes.saturating_add(entry.bytes.unwrap_or(0));
                }
                self.noted += u64::from(entry.to_check());
            }
            self.files += part.files;
            mapped += part.mapped;
            self.bytes = self.bytes.saturating_add(part.bytes);
        }
    }
}

/// The presets to check after the list of presets changed: those that were, else
/// the first. `cleared` says that the user had unchecked them all.
pub fn keep_selected(old: &[PresetId], cleared: bool, presets: &[Shown]) -> Vec<usize> {
    if cleared {
        return Vec::new();
    }
    let mut kept: Vec<usize> = (0..presets.len())
        .filter(|&p| old.contains(&presets[p].id))
        .collect();
    if kept.is_empty() && !presets.is_empty() {
        kept.push(0);
    }
    kept
}

#[cfg(test)]
mod tests;
