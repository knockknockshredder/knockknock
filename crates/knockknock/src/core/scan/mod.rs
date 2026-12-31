//! What is inside the items of presets. Reads names and metadata only, never
//! file content, and changes nothing.
//!
//! The engine's deletion walk is private and tied to deletion, so `walk` reads
//! folders itself, by the same rules for links and depth.
//!
//! - `access`: which entries need administrator rights to be deleted.
//! - `item`: the checks before an item is added or scanned.
//! - `walk`: counting a folder, and listing one level of it.
//! - `overlap`: which items are counted when several presets are selected.

mod access;
mod item;
mod overlap;
mod walk;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use knockknock_engine::browser::paths::{browser_by_id, find_browser_profiles};
use knockknock_engine::browser::types::BrowserDataType;
pub use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::policy::ProtectedLocations;

use super::settings::stored_protect_system_files;
use super::vault::Item;
use super::DataDir;

pub(in crate::core) use access::admin_files;
pub use access::{AdminFiles, AdminItem};
pub(in crate::core) use item::check_root;
pub(in crate::core) use item::trash_failure;
pub use item::{check_paths, Refusal};
pub use knockknock_engine::shredder::policy::Protection;
pub use knockknock_engine::shredder::types::FailureReason;
pub use knockknock_engine::trash::{
    EntryName, ListedBin, ListedEntry, TrashBin, TrashReason, TrashReport,
};
pub use overlap::{overlap, Place, Share};
pub use walk::{children, find, Child, EntryKind, Folders, Listing, Match};

/// How often a long count reports where it is: 0.1 s is about the longest wait
/// that still feels immediate (Nielsen, Usability Engineering, 1993).
const PORTION: Duration = Duration::from_millis(100);

/// What the protection check needs, with the stored setting as it is now.
/// Without it nothing may be added or scanned.
pub fn protection(dir: &DataDir) -> Result<Protection, FailureReason> {
    protection_from(ProtectedLocations::detect, stored_protect_system_files(dir))
}

/// Every [`Protection`] is made here, so a failed detection refuses everywhere.
pub(in crate::core) fn protection_from(
    detect: impl FnOnce() -> Result<ProtectedLocations, ShredError>,
    protect_system_files: bool,
) -> Result<Protection, FailureReason> {
    Ok(Protection {
        locations: detect().map_err(|error| error.failure_reason())?,
        protect_system_files,
    })
}

type Profiles = Box<dyn Fn(&str) -> Vec<PathBuf> + Send>;
/// `Ok(None)` when cancelled.
type Trash = Box<dyn Fn(&CancellationToken) -> Result<Option<Vec<ListedBin>>, TrashReason> + Send>;

/// Where one scan looks.
pub struct Places {
    protection: Protection,
    /// The profile folders detection finds for a browser id.
    profiles: Profiles,
    trash: Trash,
    portion: Duration,
}

impl Places {
    /// This computer. Build one for each scan, so that it has the current
    /// protection setting.
    pub fn system(dir: &DataDir) -> Result<Self, FailureReason> {
        Ok(Self {
            protection: protection(dir)?,
            profiles: Box::new(detected_profiles),
            trash: Box::new(knockknock_engine::trash::list),
            portion: PORTION,
        })
    }
}

#[cfg(any(test, feature = "driver"))]
impl Places {
    /// For a test or the demo: these profiles by browser id and these bins in
    /// place of the computer's, with its protection rules.
    pub(in crate::core) fn with_stand_ins(
        dir: &DataDir,
        profiles: Vec<(String, PathBuf)>,
        bins: Vec<ListedBin>,
    ) -> Result<Self, FailureReason> {
        Ok(Self {
            protection: protection(dir)?,
            profiles: Box::new(move |browser| {
                profiles
                    .iter()
                    .filter(|(id, _)| id == browser)
                    .map(|(_, path)| path.clone())
                    .collect()
            }),
            trash: Box::new(move |_| Ok(Some(bins.clone()))),
            portion: PORTION,
        })
    }
}

/// What is deleted of a browser profile: what 0.7.1 deletes of one, which
/// offers no choice.
pub(in crate::core) const PROFILE_PARTS: [BrowserDataType; 4] = [
    BrowserDataType::Cache,
    BrowserDataType::Cookies,
    BrowserDataType::History,
    BrowserDataType::Passwords,
];

#[cfg(test)]
impl Places {
    /// Temporary folders in place of the browser profiles, and no bins.
    pub(in crate::core) fn standing_in(profiles: Vec<PathBuf>) -> Self {
        Self {
            protection: Protection {
                locations: ProtectedLocations::default(),
                protect_system_files: true,
            },
            profiles: Box::new(move |_| profiles.clone()),
            trash: Box::new(|_| Ok(Some(Vec::new()))),
            portion: PORTION,
        }
    }
}

/// The profiles `detect_browsers` lists, without its size estimate.
pub(in crate::core) fn detected_profiles(browser_id: &str) -> Vec<PathBuf> {
    let Some(browser) = browser_by_id(browser_id) else {
        return Vec::new();
    };
    knockknock_engine::browser::paths::get_browser_base_paths(browser)
        .iter()
        .find(|base| base.exists())
        .map(|base| find_browser_profiles(base, browser))
        .unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    BrowserProfile,
    Trash,
    Clipboard,
}

/// What would be deleted. Folders themselves are not counted. Of a browser
/// profile, only the files of the parts that are deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// For the Trash, its entries: a deleted folder is one.
    pub files: u64,
    pub bytes: u64,
    /// Links and reparse points, removed themselves and never followed.
    pub links: u64,
    /// Folders and entries that could not be read. What they hold is unknown.
    pub unreadable: u64,
    /// Folders deeper than deletion goes.
    pub too_deep: u64,
    /// Special files and other mounted volumes, which deletion refuses.
    pub refused: u64,
}

impl Tally {
    /// Whether something is missing from the count.
    pub fn is_partial(&self) -> bool {
        self.unreadable + self.too_deep + self.refused > 0
    }

    fn add(&mut self, other: &Self) {
        self.files += other.files;
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.links += other.links;
        self.unreadable += other.unreadable;
        self.too_deep += other.too_deep;
        self.refused += other.refused;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Found,
    Missing,
    /// Deletion would not take this item.
    Refused(FailureReason),
    /// The tally says what is missing from it.
    Partial,
}

/// What expanding the row of a scanned item needs.
#[derive(Debug, Clone, Default)]
pub enum Detail {
    #[default]
    None,
    /// The count of every folder inside, for [`children`].
    Folders(Arc<Folders>),
    /// The Trash by drive with its entries, one level. Ask an entry for its
    /// name only when it is shown: that reads a file.
    Bins(Arc<Vec<ListedBin>>),
}

#[derive(Debug, Clone)]
pub struct ItemScan {
    pub kind: Kind,
    pub state: State,
    pub tally: Tally,
    pub detail: Detail,
}

impl ItemScan {
    fn new(kind: Kind, state: State) -> Self {
        Self {
            kind,
            state,
            tally: Tally::default(),
            detail: Detail::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanId(u64);

#[derive(Debug)]
pub struct Update {
    pub scan: ScanId,
    pub event: Event,
}

#[derive(Debug)]
pub enum Event {
    /// The item at this index of the started list. Until `done`, the tally is
    /// what has been counted so far.
    Item {
        index: usize,
        result: ItemScan,
        done: bool,
    },
    /// The last update of a scan. After a cancel, items without a `done` update
    /// were not counted.
    Finished { cancelled: bool },
}

/// Runs one scan at a time.
#[derive(Default)]
pub struct Scanner {
    latest: u64,
    cancel: CancellationToken,
}

impl Scanner {
    /// Counts the items on a new thread and cancels the scan before. `send` is
    /// called on that thread.
    pub fn start(
        &mut self,
        items: Vec<Item>,
        places: Places,
        mut send: impl FnMut(Update) + Send + 'static,
    ) -> ScanId {
        self.cancel();
        self.latest += 1;
        self.cancel = CancellationToken::new();
        let id = ScanId(self.latest);
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            scan(&items, &places, &cancel, &mut |event| {
                send(Update { scan: id, event })
            });
        });
        id
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether an update belongs to the newest scan. An older one may still
    /// send after a newer one has started.
    pub fn is_current(&self, scan: ScanId) -> bool {
        scan.0 == self.latest
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Counts on the calling thread, one result for each item. `None` when
/// cancelled.
pub fn count(items: &[Item], places: &Places, cancel: &CancellationToken) -> Option<Vec<ItemScan>> {
    let mut found = Vec::with_capacity(items.len());
    scan(items, places, cancel, &mut |event| {
        if let Event::Item {
            result, done: true, ..
        } = event
        {
            found.push(result);
        }
    });
    (found.len() == items.len()).then_some(found)
}

fn scan(items: &[Item], places: &Places, cancel: &CancellationToken, send: &mut dyn FnMut(Event)) {
    let mut checks = item::Checks::new(&places.protection);
    for (index, item) in items.iter().enumerate() {
        let mut report = |result, done| {
            send(Event::Item {
                index,
                result,
                done,
            })
        };
        match item::scan(item, places, &mut checks, cancel, &mut |partial| {
            report(partial, false)
        }) {
            Some(result) if !cancel.is_cancelled() => report(result, true),
            _ => break,
        }
    }
    send(Event::Finished {
        cancelled: cancel.is_cancelled(),
    });
}

/// What the engine says for the same error when it looks at a path.
fn io_reason(error: &std::io::Error) -> FailureReason {
    match error.kind() {
        std::io::ErrorKind::NotFound => FailureReason::NotFound,
        std::io::ErrorKind::PermissionDenied => FailureReason::PermissionDenied,
        _ => FailureReason::Io,
    }
}

/// The path as the file system calls must get it to take every name as it is:
/// Windows otherwise drops a trailing dot or space and opens another entry.
fn exact(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            if matches!(prefix.kind(), Prefix::Disk(_)) {
                let mut verbatim = std::ffi::OsString::from(r"\\?\");
                verbatim.push(path.components().collect::<PathBuf>());
                return verbatim.into();
            }
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests;
