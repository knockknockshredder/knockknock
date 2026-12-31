//! Counting a folder and listing one level of it, on names and metadata.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use knockknock_engine::browser::paths::is_link_metadata;
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::root_execution::MAX_DEPTH;

use super::{exact, io_reason, FailureReason, Tally};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    Folder,
    File,
    Link,
    /// A socket, a pipe or a device.
    Other,
}

/// As the engine sees it: a folder with any reparse point is a link, a file with
/// one only if it stands for another name (not deduplicated or cloud files).
pub(super) fn entry_kind(metadata: &Metadata) -> EntryKind {
    if metadata.file_type().is_symlink() || (!metadata.is_file() && is_link_metadata(metadata)) {
        EntryKind::Link
    } else if metadata.is_dir() {
        EntryKind::Folder
    } else if metadata.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

/// The count of each folder a walk went through.
#[derive(Debug, Default)]
pub struct Folders(HashMap<PathBuf, Tally>);

impl Folders {
    /// The folders, each as the walk read it.
    pub(super) fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.0.keys()
    }
}

#[cfg(unix)]
fn volume(metadata: &Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(metadata)
}

/// Windows mounts a volume into a folder as a reparse point, seen as a link.
#[cfg(not(unix))]
fn volume(_: &Metadata) -> u64 {
    0
}

/// The count of one entry that is not a folder of the same volume.
fn leaf(kind: EntryKind, metadata: &Metadata) -> Tally {
    let mut tally = Tally::default();
    match kind {
        EntryKind::File => {
            tally.files = 1;
            tally.bytes = metadata.len();
        }
        EntryKind::Link => tally.links = 1,
        EntryKind::Other => tally.refused = 1,
        EntryKind::Folder => {}
    }
    tally
}

/// Counts everything below `root`, which the caller has checked. `progress` gets
/// the count so far about once per `portion`. `None` when cancelled.
pub(super) fn walk(
    root: &Path,
    cancel: &CancellationToken,
    portion: Duration,
    progress: &mut dyn FnMut(Tally),
) -> Option<(Tally, Folders)> {
    struct Folder {
        path: PathBuf,
        parent: usize,
        depth: usize,
        tally: Tally,
    }
    let root = exact(root);
    let root_volume = std::fs::symlink_metadata(&root)
        .map(|metadata| volume(&metadata))
        .ok();
    let mut folders = vec![Folder {
        path: root,
        parent: 0,
        depth: 0,
        tally: Tally::default(),
    }];
    let mut so_far = Tally::default();
    let mut sent = Instant::now();
    let mut next = 0;
    // A list instead of recursion: every folder comes after the one holding it.
    while next < folders.len() {
        let depth = folders[next].depth;
        let mut own = Tally::default();
        if depth >= MAX_DEPTH {
            own.too_deep = 1;
            so_far.add(&own);
        } else {
            match std::fs::read_dir(&folders[next].path) {
                Ok(entries) => {
                    for entry in entries {
                        if cancel.is_cancelled() {
                            return None;
                        }
                        let found = entry.and_then(|entry| Ok((entry.metadata()?, entry.path())));
                        let (metadata, path) = match found {
                            Ok(found) => found,
                            // Gone since it was listed: nothing to delete.
                            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                            Err(_) => {
                                own.unreadable += 1;
                                so_far.unreadable += 1;
                                continue;
                            }
                        };
                        let kind = entry_kind(&metadata);
                        let other_volume = kind != EntryKind::Link
                            && root_volume.is_some_and(|root| root != volume(&metadata));
                        if kind == EntryKind::Folder && !other_volume {
                            folders.push(Folder {
                                path,
                                parent: next,
                                depth: depth + 1,
                                tally: Tally::default(),
                            });
                        } else {
                            let kind = if other_volume { EntryKind::Other } else { kind };
                            let tally = leaf(kind, &metadata);
                            own.add(&tally);
                            so_far.add(&tally);
                        }
                        if sent.elapsed() >= portion {
                            progress(so_far);
                            sent = Instant::now();
                        }
                    }
                }
                Err(error) if next > 0 && error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => {
                    own.unreadable += 1;
                    so_far.unreadable += 1;
                }
            }
        }
        folders[next].tally.add(&own);
        next += 1;
    }
    for index in (1..folders.len()).rev() {
        let tally = folders[index].tally;
        let parent = folders[index].parent;
        folders[parent].tally.add(&tally);
    }
    let total = folders[0].tally;
    let known = folders
        .into_iter()
        .map(|folder| (folder.path, folder.tally))
        .collect();
    Some((total, Folders(known)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub name: OsString,
    pub path: PathBuf,
    pub kind: EntryKind,
    /// `None` for a folder the scan did not count.
    pub tally: Option<Tally>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// Folders first, then by name.
    pub children: Vec<Child>,
    /// Entries that could not be read and are not in the list.
    pub unreadable: u64,
}

/// One level of a scanned folder or browser profile, with the counts the scan
/// found. An error means the folder cannot be shown, never that it is empty.
pub fn children(folder: &Path, known: &Folders) -> Result<Listing, FailureReason> {
    let exact_folder = exact(folder);
    let denied = |error| io_reason(&error);
    match entry_kind(&std::fs::symlink_metadata(&exact_folder).map_err(denied)?) {
        EntryKind::Folder => {}
        EntryKind::Link => return Err(FailureReason::Link),
        EntryKind::File | EntryKind::Other => return Err(FailureReason::KindMismatch),
    }
    let mut listing = Listing::default();
    for entry in std::fs::read_dir(&exact_folder).map_err(denied)? {
        let found = entry.and_then(|entry| Ok((entry.metadata()?, entry.file_name())));
        let (metadata, name) = match found {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                listing.unreadable += 1;
                continue;
            }
        };
        let kind = entry_kind(&metadata);
        let tally = match kind {
            EntryKind::Folder => known.0.get(&exact_folder.join(&name)).copied(),
            kind => Some(leaf(kind, &metadata)),
        };
        listing.children.push(Child {
            path: folder.join(&name),
            name,
            kind,
            tally,
        });
    }
    listing.children.sort_by_cached_key(|child| {
        (
            child.kind != EntryKind::Folder,
            child.name.to_string_lossy().to_lowercase(),
            child.name.clone(),
        )
    });
    Ok(listing)
}

/// An entry whose name holds what was searched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub name: OsString,
    /// The folder it is in, seen from the searched one. Empty for its top level.
    pub place: PathBuf,
    pub kind: EntryKind,
    pub tally: Option<Tally>,
}

/// Every entry below a scanned folder whose name holds `query`, which is in
/// lower case, sorted by place and name. Only folders the scan went through are
/// read, so no link is followed. A folder that cannot be read is left out: its
/// item already says so. `None` when cancelled.
pub fn find(
    folder: &Path,
    known: &Folders,
    query: &str,
    cancel: &CancellationToken,
) -> Option<Vec<Match>> {
    let root = exact(folder);
    let mut matches = Vec::new();
    for path in known.0.keys() {
        if cancel.is_cancelled() {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(path) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.is_cancelled() {
                return None;
            }
            let name = entry.file_name();
            if !name.to_string_lossy().to_lowercase().contains(query) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let kind = entry_kind(&metadata);
            let tally = match kind {
                EntryKind::Folder => known.0.get(&path.join(&name)).copied(),
                kind => Some(leaf(kind, &metadata)),
            };
            matches.push(Match {
                name,
                place: path.strip_prefix(&root).unwrap_or(path).to_path_buf(),
                kind,
                tally,
            });
        }
    }
    matches.sort_by(|a, b| (&a.place, &a.name).cmp(&(&b.place, &b.name)));
    Some(matches)
}
