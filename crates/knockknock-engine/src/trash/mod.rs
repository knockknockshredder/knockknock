//! The current user's recycle bin / trash: listing it and deleting from it.
//!
//! The scanners take their locations as parameters so tests never touch a
//! real trash directory. Folders are checked by name here; the engine checks
//! them again on open handles before it changes anything.

#[cfg(any(windows, test))]
mod windows;

#[cfg(all(unix, any(target_os = "macos", test)))]
mod macos;

#[cfg(all(unix, any(target_os = "linux", test)))]
mod linux;

mod delete;
mod listing;

pub use listing::{item_key, list, EntryName, ListedBin, ListedEntry};

use crate::browser::paths::is_link_metadata;
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::policy::Protection;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::root_execution::types::{BatchRootResult, ExecuteRootsRequest, TargetKind};
use crate::shredder::root_execution::MAX_DEPTH;
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::DeletionPolicy;
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrashReport {
    pub bins: Vec<TrashBin>,
}

/// The current user's trash on one drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrashBin {
    pub drive: String,
    /// Why the bin could not be read. An unreadable bin lists nothing, so this
    /// is what tells it apart from an empty one.
    pub error: Option<TrashReason>,
    /// Ids by which `delete` finds these entries again by listing.
    pub items: Vec<String>,
    /// Logical size of everything in `items`.
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashReason {
    PermissionDenied,
    Link,
    NotADirectory,
    Io,
}

/// What was confirmed for deletion: ids only, never paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinSelection {
    pub drive: String,
    pub items: Vec<String>,
}

/// One item of a bin, as listed just now.
#[derive(Debug)]
struct Entry {
    id: String,
    path: PathBuf,
    /// Where the system noted the item's original name, if it did.
    record: Option<(PathBuf, TargetKind)>,
    kind: TargetKind,
    /// Logical size of the content.
    size: u64,
    /// What inside could not be read and is not in `size`.
    unreadable: u64,
}

/// A file of the bin itself that holds names of items in it.
#[derive(Debug)]
struct Leftover {
    path: PathBuf,
    /// Whether the system still needs it while anything else is in the folder.
    only_if_alone: bool,
}

impl Leftover {
    fn is_due(&self) -> bool {
        if std::fs::symlink_metadata(&self.path).is_err() {
            return false;
        }
        if !self.only_if_alone {
            return true;
        }
        let Some(Ok(entries)) = self.path.parent().map(std::fs::read_dir) else {
            return false;
        };
        entries
            .into_iter()
            .all(|entry| entry.is_ok_and(|entry| entry.path() == self.path))
    }
}

#[derive(Debug)]
struct Bin {
    drive: String,
    listing: Result<Vec<Entry>, TrashReason>,
    leftovers: Vec<Leftover>,
}

/// The entries and name lists of one folder of a bin.
type Folder = Result<(Vec<Entry>, Vec<Leftover>), TrashReason>;

impl Bin {
    fn new(drive: String, folder: Folder) -> Self {
        let (listing, leftovers) = match folder {
            Ok((entries, leftovers)) => (Ok(entries), leftovers),
            Err(reason) => (Err(reason), Vec::new()),
        };
        Self {
            drive,
            listing,
            leftovers,
        }
    }

    fn report(&self) -> TrashBin {
        let (entries, error) = match &self.listing {
            Ok(entries) => (entries.as_slice(), None),
            Err(reason) => (&[][..], Some(*reason)),
        };
        let mut items: Vec<String> = entries.iter().map(|entry| entry.id.clone()).collect();
        items.sort();
        TrashBin {
            drive: self.drive.clone(),
            error,
            items,
            bytes: entries
                .iter()
                .fold(0, |total, entry| total.saturating_add(entry.size)),
        }
    }
}

fn io_reason(error: io::Error) -> TrashReason {
    if error.kind() == io::ErrorKind::PermissionDenied {
        TrashReason::PermissionDenied
    } else {
        TrashReason::Io
    }
}

/// Whether `path` is a real folder, not a link to one; `false` when nothing is
/// there. With `owner`, the folder must belong to that user.
fn is_folder(path: &Path, owner: Option<u32>) -> Result<bool, TrashReason> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_reason(error)),
    };
    if is_link_metadata(&metadata) {
        return Err(TrashReason::Link);
    }
    if !metadata.is_dir() {
        return Err(TrashReason::NotADirectory);
    }
    #[cfg(unix)]
    if owner.is_some_and(|uid| std::os::unix::fs::MetadataExt::uid(&metadata) != uid) {
        return Err(TrashReason::Io);
    }
    #[cfg(not(unix))]
    let _ = owner;
    Ok(true)
}

/// What a real folder holds; nothing when it is not there.
fn names(folder: &Path, owner: Option<u32>) -> Result<Vec<(OsString, Metadata)>, TrashReason> {
    if !is_folder(folder, owner)? {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(io_reason)? {
        let name = entry.map_err(io_reason)?.file_name();
        match std::fs::symlink_metadata(folder.join(&name)) {
            Ok(metadata) => names.push((name, metadata)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_reason(error)),
        }
    }
    Ok(names)
}

/// What the engine is told an entry is. A reparse file that is no link
/// (deduplication, cloud) is an ordinary file.
fn kind_of(metadata: &Metadata) -> TargetKind {
    if metadata.file_type().is_symlink() || (!metadata.is_file() && is_link_metadata(metadata)) {
        TargetKind::BinLink
    } else if metadata.is_dir() {
        TargetKind::Directory
    } else {
        TargetKind::File
    }
}

/// Logical size of an entry, and how much inside it could not be read. Links
/// are never followed; a link counts as itself. A cancel cuts the walk short.
/// A folder deeper than the engine goes counts as unreadable, not as empty.
fn logical_size(path: &Path, metadata: &Metadata, cancel: &CancellationToken) -> (u64, u64) {
    if cancel.is_cancelled() {
        return (0, 0);
    }
    if is_link_metadata(metadata) || !metadata.is_dir() {
        return (metadata.len(), 0);
    }
    // What is gone meanwhile holds nothing.
    let missed = |error: io::Error| u64::from(error.kind() != io::ErrorKind::NotFound);
    let (mut bytes, mut unreadable) = (0_u64, 0);
    // A list instead of recursion: a deep tree must not overflow the stack.
    let mut folders = vec![(path.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        if depth >= MAX_DEPTH {
            unreadable += 1;
            continue;
        }
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) => {
                unreadable += missed(error);
                continue;
            }
        };
        for entry in entries {
            if cancel.is_cancelled() {
                return (bytes, unreadable);
            }
            let found = entry.and_then(|entry| {
                let path = entry.path();
                Ok((std::fs::symlink_metadata(&path)?, path))
            });
            match found {
                Ok((metadata, path)) if !is_link_metadata(&metadata) && metadata.is_dir() => {
                    folders.push((path, depth + 1));
                }
                Ok((metadata, _)) => bytes = bytes.saturating_add(metadata.len()),
                Err(error) => unreadable += missed(error),
            }
        }
    }
    (bytes, unreadable)
}

/// The id of an entry: a later listing finds it again only if it is the same
/// item. Names are reused in a Unix trash, so there the id names the node too.
fn item_id(scope: &str, name: &OsStr, metadata: &Metadata) -> String {
    #[cfg(unix)]
    let node = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}.{}.{}",
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    };
    #[cfg(not(unix))]
    let node = {
        let _ = metadata;
        String::new()
    };
    let name: String = name
        .as_encoded_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{scope}:{node}:{name}")
}

fn entry(
    scope: &str,
    folder: &Path,
    name: &OsStr,
    metadata: &Metadata,
    record: Option<(PathBuf, TargetKind)>,
    cancel: &CancellationToken,
) -> Entry {
    let path = folder.join(name);
    let (size, unreadable) = logical_size(&path, metadata, cancel);
    Entry {
        id: item_id(scope, name, metadata),
        size,
        unreadable,
        kind: kind_of(metadata),
        path,
        record,
    }
}

/// The bins of the current user on every supported local drive/mount.
fn bins(cancel: &CancellationToken) -> Result<Vec<Bin>, TrashReason> {
    #[cfg(windows)]
    return windows::scan_local_drives(cancel);
    #[cfg(target_os = "macos")]
    return macos::scan_local_trash(cancel);
    #[cfg(target_os = "linux")]
    return linux::scan_local_trash(cancel);
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = cancel;
        Ok(Vec::new())
    }
}

/// List the current user's trash on every supported local drive/mount.
pub fn scan() -> Result<TrashReport, TrashReason> {
    Ok(TrashReport {
        bins: bins(&CancellationToken::new())?
            .iter()
            .map(Bin::report)
            .collect(),
    })
}

/// Where the selected items are now, links left out: they hold no data of
/// their own. For the review before a deletion.
pub(crate) fn selected_paths(selection: &[BinSelection]) -> Vec<PathBuf> {
    if selection.is_empty() {
        return Vec::new();
    }
    let bins = bins(&CancellationToken::new()).unwrap_or_default();
    selection
        .iter()
        .flat_map(|selected| {
            bins.iter()
                .filter(|bin| bin.drive == selected.drive)
                .flat_map(|bin| bin.listing.iter().flatten())
                .filter(|entry| {
                    entry.kind != TargetKind::BinLink && selected.items.contains(&entry.id)
                })
                .map(|entry| entry.path.clone())
        })
        .collect()
}

/// Deletes the selected items. Everything is looked up again first, so only an
/// item still directly inside the user's own bin is deleted.
pub fn delete(
    selection: &[BinSelection],
    policy: DeletionPolicy,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
) -> Result<BatchRootResult, TrashReason> {
    Ok(delete_from(
        // Not the run's token: a Stop is for the deletion, which reports it.
        &bins(&CancellationToken::new())?,
        selection,
        policy,
        protection,
        progress,
        cancel,
        journal,
    ))
}

/// `delete` with the bins chosen by the caller.
fn delete_from(
    bins: &[Bin],
    selection: &[BinSelection],
    policy: DeletionPolicy,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
) -> BatchRootResult {
    delete::delete_listed(bins, selection, &mut |stage, roots| {
        let records_cancel = CancellationToken::new();
        let (progress, cancel) = match stage {
            delete::Stage::Content => (Arc::clone(&progress), cancel),
            delete::Stage::Records => (
                Arc::new(NoopProgressReporter) as Arc<dyn ProgressReporter>,
                &records_cancel,
            ),
        };
        crate::shredder::execute_roots_core(
            ExecuteRootsRequest { roots },
            policy,
            protection,
            progress,
            cancel,
            journal,
        )
    })
}
#[cfg(all(test, feature = "disposable-tests"))]
mod delete_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, size: u64) -> Entry {
        Entry {
            id: id.to_string(),
            path: PathBuf::new(),
            record: None,
            kind: TargetKind::File,
            size,
            unreadable: 0,
        }
    }

    #[test]
    fn a_bin_totals_its_entries_and_an_unreadable_one_lists_nothing() {
        let bin = Bin::new(
            "A".to_string(),
            Ok((vec![entry("b", u64::MAX), entry("a", 1)], Vec::new())),
        )
        .report();
        assert_eq!(bin.items, ["a", "b"]);
        assert_eq!(bin.bytes, u64::MAX);

        let bin = Bin::new("B".to_string(), Err(TrashReason::PermissionDenied)).report();
        assert_eq!(bin.error, Some(TrashReason::PermissionDenied));
        assert!(bin.items.is_empty());
    }

    #[test]
    fn what_lies_deeper_than_the_engine_goes_is_unreadable_not_empty() {
        let bin = tempfile::tempdir().unwrap();
        let mut folder = bin.path().join("item");
        std::fs::create_dir(&folder).unwrap();
        for _ in 0..MAX_DEPTH {
            std::fs::write(folder.join("f"), [0; 1]).unwrap();
            folder.push("d");
            std::fs::create_dir(&folder).unwrap();
        }
        std::fs::write(folder.join("too-deep"), [0; 100]).unwrap();
        let item = bin.path().join("item");
        let metadata = std::fs::symlink_metadata(&item).unwrap();

        let found = logical_size(&item, &metadata, &CancellationToken::new());

        assert_eq!(found, (MAX_DEPTH as u64, 1));
    }

    #[test]
    fn serializes_reasons_as_stable_snake_case_codes() {
        assert_eq!(
            serde_json::to_string(&TrashReason::PermissionDenied).unwrap(),
            "\"permission_denied\""
        );
        assert_eq!(
            serde_json::to_string(&TrashReason::NotADirectory).unwrap(),
            "\"not_a_directory\""
        );
    }

    #[test]
    fn a_bin_link_cannot_come_from_the_interface() {
        assert!(serde_json::from_str::<TargetKind>("\"bin_link\"").is_err());
    }
}
