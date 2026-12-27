//! The checks before an item is added or counted: those of the engine's review,
//! in its order.

use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use knockknock_engine::browser::cleanup::profile_files;
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::policy::check_target;
use knockknock_engine::shredder::validation::is_network_drive;

use super::walk::{entry_kind, walk};
use super::{
    exact, io_reason, Detail, EntryKind, FailureReason, ItemScan, Kind, Places, Protection, State,
    Tally, TrashReason, PROFILE_PARTS,
};
use crate::core::vault::{Item, PathKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub path: PathBuf,
    pub reason: FailureReason,
}

/// Paths from a picker or a drop, as items to add or as refusals. Accepts what
/// 0.7.1 accepted. Opens every path, so call it off the interface thread.
pub fn check_paths(paths: &[PathBuf], protection: &Protection) -> (Vec<Item>, Vec<Refusal>) {
    let mut items = Vec::new();
    let mut refused = Vec::new();
    for path in paths {
        match accept(path, protection) {
            Ok(item) => items.push(item),
            Err(reason) => refused.push(Refusal {
                path: path.clone(),
                reason,
            }),
        }
    }
    (items, refused)
}

fn accept(path: &Path, protection: &Protection) -> Result<Item, FailureReason> {
    check_shape(path)?;
    // The saved list holds text; a name that is none would come back changed.
    let text = path.to_str().ok_or(FailureReason::InvalidPath)?;
    let metadata = entry_metadata(path)?;
    check_protection(path, protection)?;
    // A `.lnk` shortcut is ordinary file data and lands here as a file.
    let kind = if metadata.file_type().is_symlink() {
        return Err(FailureReason::Link);
    } else if metadata.is_file() {
        PathKind::File
    } else if metadata.is_dir() {
        PathKind::Directory
    } else {
        return Err(FailureReason::SpecialFile);
    };
    Ok(Item::Path {
        path: text.to_string(),
        kind,
    })
}

fn check_shape(path: &Path) -> Result<(), FailureReason> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        Err(FailureReason::InvalidPath)
    } else if is_network_drive(path) {
        Err(FailureReason::Network)
    } else {
        Ok(())
    }
}

/// Of the entry itself, never of the target of a link.
fn entry_metadata(path: &Path) -> Result<Metadata, FailureReason> {
    std::fs::symlink_metadata(exact(path)).map_err(|error| io_reason(&error))
}

fn check_protection(path: &Path, protection: &Protection) -> Result<(), FailureReason> {
    check_target(path, &protection.locations, protection.protect_system_files)
}

/// What deletion asks of a root before it walks it. The check for adding follows
/// links in the folders above; deletion refuses them.
pub(in crate::core) fn check_root(
    path: &Path,
    protection: &Protection,
) -> Result<(Metadata, EntryKind), FailureReason> {
    check_shape(path)?;
    let metadata = entry_metadata(path)?;
    let kind = entry_kind(&metadata);
    match kind {
        EntryKind::Link => return Err(FailureReason::Link),
        EntryKind::Other => return Err(FailureReason::SpecialFile),
        EntryKind::File | EntryKind::Folder => {}
    }
    check_protection(path, protection)?;
    for above in path.ancestors().skip(1) {
        if above.parent().is_some() && entry_kind(&entry_metadata(above)?) == EntryKind::Link {
            return Err(FailureReason::Link);
        }
    }
    Ok((metadata, kind))
}

fn state_of(reason: FailureReason) -> State {
    match reason {
        FailureReason::NotFound => State::Missing,
        reason => State::Refused(reason),
    }
}

/// `None` when cancelled.
pub(super) fn scan(
    item: &Item,
    places: &Places,
    cancel: &CancellationToken,
    progress: &mut dyn FnMut(ItemScan),
) -> Option<ItemScan> {
    if cancel.is_cancelled() {
        return None;
    }
    match item {
        Item::Path { path, kind } => scan_path(Path::new(path), *kind, places, cancel, progress),
        Item::BrowserProfile {
            browser_id,
            profile_path,
        } => {
            let path = Path::new(profile_path);
            let kind = Kind::BrowserProfile;
            if !(places.profiles)(browser_id)
                .iter()
                .any(|found| found == path)
            {
                return Some(ItemScan::new(kind, State::Missing));
            }
            match check_root(path, &places.protection) {
                Ok((_, EntryKind::Folder)) => Some(scan_profile(path)),
                Ok(_) => Some(ItemScan::new(
                    kind,
                    State::Refused(FailureReason::KindMismatch),
                )),
                Err(reason) => Some(ItemScan::new(kind, state_of(reason))),
            }
        }
        Item::RecycleBin => scan_trash(places, cancel),
    }
}

fn scan_path(
    path: &Path,
    saved: PathKind,
    places: &Places,
    cancel: &CancellationToken,
    progress: &mut dyn FnMut(ItemScan),
) -> Option<ItemScan> {
    let shown = match saved {
        PathKind::Directory => Kind::Folder,
        _ => Kind::File,
    };
    let (metadata, actual) = match check_root(path, &places.protection) {
        Ok(found) => found,
        Err(reason) => return Some(ItemScan::new(shown, state_of(reason))),
    };
    // Deletion takes an item only as what it was saved as.
    match (saved, actual) {
        (PathKind::File | PathKind::UnknownLegacy, EntryKind::File) => {
            let mut result = ItemScan::new(Kind::File, State::Found);
            result.tally.files = 1;
            result.tally.bytes = metadata.len();
            Some(result)
        }
        (PathKind::Directory | PathKind::UnknownLegacy, EntryKind::Folder) => {
            scan_folder(path, Kind::Folder, places, cancel, progress)
        }
        _ => Some(ItemScan::new(
            shown,
            State::Refused(FailureReason::KindMismatch),
        )),
    }
}

fn scan_folder(
    path: &Path,
    kind: Kind,
    places: &Places,
    cancel: &CancellationToken,
    progress: &mut dyn FnMut(ItemScan),
) -> Option<ItemScan> {
    let counted = |tally: Tally| {
        let state = if tally.is_partial() {
            State::Partial
        } else {
            State::Found
        };
        let mut result = ItemScan::new(kind, state);
        result.tally = tally;
        result
    };
    let (tally, folders) = walk(path, cancel, places.portion, &mut |tally| {
        progress(counted(tally))
    })?;
    let mut result = counted(tally);
    result.detail = Detail::Folders(Arc::new(folders));
    Some(result)
}

/// Only what deletion takes of a profile, listed by the engine itself. It is
/// not listed one level at a time: the other entries of the folder stay.
fn scan_profile(path: &Path) -> ItemScan {
    let kind = Kind::BrowserProfile;
    // Deletion takes none of a profile whose parts cannot all be listed.
    let Ok(files) = profile_files(path, &PROFILE_PARTS) else {
        return ItemScan::new(kind, State::Refused(FailureReason::Io));
    };
    let mut result = ItemScan::new(kind, State::Found);
    for file in files {
        // One that is gone meanwhile has nothing to delete.
        if let Ok(metadata) = std::fs::symlink_metadata(exact(&file)) {
            result.tally.files += 1;
            result.tally.bytes = result.tally.bytes.saturating_add(metadata.len());
        }
    }
    result
}

/// What the Trash is refused or fails with when it cannot be listed.
pub(in crate::core) fn trash_failure(reason: TrashReason) -> FailureReason {
    match reason {
        TrashReason::PermissionDenied => FailureReason::PermissionDenied,
        TrashReason::Link => FailureReason::Link,
        TrashReason::NotADirectory => FailureReason::KindMismatch,
        TrashReason::Io => FailureReason::Io,
    }
}

/// `None` when cancelled.
fn scan_trash(places: &Places, cancel: &CancellationToken) -> Option<ItemScan> {
    let bins = match (places.trash)(cancel) {
        Ok(bins) => bins?,
        Err(reason) => {
            let state = State::Refused(trash_failure(reason));
            return Some(ItemScan::new(Kind::Trash, state));
        }
    };
    let mut result = ItemScan::new(Kind::Trash, State::Found);
    for bin in &bins {
        result.tally.unreadable += u64::from(bin.error.is_some());
        for entry in &bin.entries {
            result.tally.files += 1;
            result.tally.bytes = result.tally.bytes.saturating_add(entry.bytes);
            result.tally.unreadable += entry.unreadable;
        }
    }
    if result.tally.is_partial() {
        result.state = State::Partial;
    }
    result.detail = Detail::Bins(Arc::new(bins));
    Some(result)
}
