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

use crate::browser::paths::is_link_metadata;
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::policy::Protection;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::root_execution::types::{BatchRootResult, ExecuteRootsRequest, TargetKind};
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::DeletionPolicy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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

/// Logical size of an entry. Links are never followed; a link counts as itself.
fn logical_size(path: &Path, metadata: &Metadata) -> u64 {
    if is_link_metadata(metadata) || !metadata.is_dir() {
        return metadata.len();
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries.flatten().fold(0, |total, entry| {
        let path = entry.path();
        std::fs::symlink_metadata(&path).map_or(total, |metadata| {
            total.saturating_add(logical_size(&path, &metadata))
        })
    })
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
) -> Entry {
    let path = folder.join(name);
    Entry {
        id: item_id(scope, name, metadata),
        size: logical_size(&path, metadata),
        kind: kind_of(metadata),
        path,
        record,
    }
}

/// The bins of the current user on every supported local drive/mount.
fn bins() -> Result<Vec<Bin>, TrashReason> {
    #[cfg(windows)]
    return windows::scan_local_drives();
    #[cfg(target_os = "macos")]
    return macos::scan_local_trash();
    #[cfg(target_os = "linux")]
    return linux::scan_local_trash();
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    return Ok(Vec::new());
}

/// List the current user's trash on every supported local drive/mount.
pub fn scan() -> Result<TrashReport, TrashReason> {
    Ok(TrashReport {
        bins: bins()?.iter().map(Bin::report).collect(),
    })
}

/// Original paths by where the items are stored now: read before a deletion
/// removes the records, and only ever used to word its result.
#[derive(Debug, Default)]
pub struct OriginalNames(HashMap<PathBuf, String>);

impl OriginalNames {
    fn read(bins: &[Bin]) -> Self {
        let entries = bins.iter().flat_map(|bin| bin.listing.iter().flatten());
        Self(
            entries
                .filter_map(|entry| match &entry.record {
                    Some((record, TargetKind::File)) => {
                        Some((entry.path.clone(), original_path(record)?))
                    }
                    _ => None,
                })
                .collect(),
        )
    }

    /// Rewords the paths of a finished run. Call it after everything that acts
    /// on those paths: a record can name any place.
    pub fn apply(&self, result: &mut BatchRootResult) {
        let reword = |text: &mut String| {
            let path = Path::new(text.as_str());
            let found = path
                .ancestors()
                .find_map(|stored| Some((self.0.get(stored)?, path.strip_prefix(stored).ok()?)));
            if let Some((original, rest)) = found {
                // Joining nothing would add a separator.
                *text = if rest.as_os_str().is_empty() {
                    original.clone()
                } else {
                    Path::new(original)
                        .join(rest)
                        .to_string_lossy()
                        .into_owned()
                };
            }
        };
        for root in &mut result.roots {
            reword(&mut root.requested_path);
            root.failures
                .iter_mut()
                .for_each(|failure| reword(&mut failure.path));
        }
    }
}

/// The original path in a Windows `$I` record. Version 1 is 544 bytes with 260
/// UTF-16 units; version 2 counts its units first. Format as in `windows.rs`.
fn original_path(record: &Path) -> Option<String> {
    let bytes = std::fs::read(record).ok()?;
    let name = match u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?) {
        1 if bytes.len() == 544 => &bytes[24..],
        2 => {
            let units = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?);
            Some(&bytes[28..]).filter(|name| name.len() as u64 == u64::from(units) * 2)?
        }
        _ => return None,
    };
    let units: Vec<u16> = name
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let end = units.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&units[..end])
        .ok()
        .filter(|path| !path.is_empty())
}

/// Where the selected items are now, links left out: they hold no data of
/// their own. For the review before a deletion.
pub(crate) fn selected_paths(selection: &[BinSelection]) -> Vec<PathBuf> {
    if selection.is_empty() {
        return Vec::new();
    }
    let bins = bins().unwrap_or_default();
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
/// item still directly inside the user's own bin is deleted. The names are for
/// wording the result.
pub fn delete(
    selection: &[BinSelection],
    policy: DeletionPolicy,
    protection: &Protection,
    progress: Arc<dyn ProgressReporter>,
    cancel: &CancellationToken,
    journal: &JournalStore,
) -> Result<(BatchRootResult, OriginalNames), TrashReason> {
    let bins = bins()?;
    let names = OriginalNames::read(&bins);
    let result = delete_from(
        &bins, selection, policy, protection, progress, cancel, journal,
    );
    Ok((result, names))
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
    use crate::shredder::root_execution::types::{FileFailureDto, RootResultDto};
    use crate::shredder::types::FailureReason;

    fn entry(id: &str, size: u64) -> Entry {
        Entry {
            id: id.to_string(),
            path: PathBuf::new(),
            record: None,
            kind: TargetKind::File,
            size,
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

    /// A `$I` record: version, size and time, then what the version holds.
    fn record(version: u64, path: &str) -> Vec<u8> {
        let mut units: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut bytes = version.to_le_bytes().to_vec();
        bytes.extend([0; 16]);
        if version == 2 {
            bytes.extend((units.len() as u32).to_le_bytes());
        } else {
            units.resize(260, 0);
        }
        bytes.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
        bytes
    }

    #[test]
    fn an_original_path_is_read_only_from_a_whole_record() {
        let temp = crate::test_support::tempdir();
        let file = temp.path().join("$Ix");
        let read = |bytes: &[u8]| {
            std::fs::write(&file, bytes).unwrap();
            original_path(&file)
        };
        let path = "C:\\Users\\u\\caf\u{e9}.txt";
        for version in [1, 2] {
            let bytes = record(version, path);
            assert_eq!(read(&bytes).as_deref(), Some(path), "version {version}");
            assert_eq!(read(&bytes[..bytes.len() - 2]), None);
            assert_eq!(read(&[bytes.as_slice(), &[0, 0]].concat()), None);
        }
        assert_eq!(read(&record(3, path)), None);
        assert_eq!(read(&record(2, "")), None);
        assert_eq!(read(b"[Trash Info]\nPath=/a\n"), None);
        assert_eq!(read(b""), None);
    }

    #[test]
    fn original_names_reword_an_item_and_what_is_inside_it() {
        let stored = Path::new("bin").join("$Rfolder");
        let inside = stored.join("inside").to_string_lossy().into_owned();
        let names = OriginalNames(HashMap::from([(stored.clone(), "docs".to_string())]));
        let failure = |path: &str| FileFailureDto {
            path: path.to_string(),
            reason: FailureReason::InUse,
            content_overwritten: false,
            detail: String::new(),
        };
        let mut result = BatchRootResult {
            run_id: "r".to_string(),
            roots: vec![RootResultDto {
                requested_path: stored.to_string_lossy().into_owned(),
                failures: vec![failure(&inside), failure("bin/$Ifolder")],
                ..delete::refused("C:|a", "", FailureReason::InUse, "")
            }],
        };

        names.apply(&mut result);

        let root = &result.roots[0];
        assert_eq!(root.requested_path, "docs");
        assert_eq!(
            root.failures[0].path,
            Path::new("docs").join("inside").to_string_lossy()
        );
        assert_eq!(root.failures[1].path, "bin/$Ifolder");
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
