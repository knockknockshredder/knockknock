//! Which of the entries to be deleted this process may not delete by their
//! permissions, though the same user with administrator rights (root) could.
//!
//! It reads permissions only: nothing is opened for writing or deleting,
//! changed or locked, and no link is followed. Whatever cannot be read or
//! decided is not counted: the run says the truth about it. An entry that is
//! counted may still not be deleted.
//!
//! - `windows`, `unix`: what the engine needs for an entry on that system.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use knockknock_engine::browser::cleanup::profile_files;
use knockknock_engine::shredder::root_execution::MAX_DEPTH;

use super::{exact, CancellationToken, Detail, Folders, ItemScan, Kind, State, PROFILE_PARTS};
use crate::core::vault::Item;

/// The entries of one item that need administrator rights, folders and links
/// among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminItem {
    pub item: Item,
    pub paths: Vec<PathBuf>,
}

/// What a review found that needs administrator rights.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AdminFiles {
    /// Only the items that hold such entries.
    pub items: Vec<AdminItem>,
}

/// Threads that read permissions, one file at a time each. Measured on 20,000
/// files on Windows: 1.25 s with one, 0.2 s with 8, 0.15 s with 16.
const READERS: usize = 8;

/// What one system says about the folders and entries of a walk.
trait Judge: Sync {
    /// What the engine may do with the entries of one folder.
    type Folder: Copy + Send + Sync;

    /// The folder that holds a chosen file or folder.
    fn holder(&mut self, folder: &Path, of_a_folder: bool) -> Self::Folder;

    /// A folder that is itself deleted, with what holds of the one above it.
    fn enter(&mut self, folder: &Path, above: Self::Folder) -> Self::Folder;

    /// Whether `path` is one that only the administrator may remove, with what
    /// holds of the folder it is in.
    fn needs_admin(&self, path: &Path, holder: Self::Folder) -> bool;
}

/// Looks at everything the items delete; `counted` holds the scan of each, in
/// the same order. The bin and the clipboard are not looked at. Nothing is
/// found when this process already has the rights, or its user cannot get
/// them. `None` when cancelled.
pub(in crate::core) fn admin_files(
    items: &[Item],
    counted: &[ItemScan],
    cancel: &CancellationToken,
) -> Option<AdminFiles> {
    #[cfg(windows)]
    let judge = windows::Tokens::of_this_user().map(windows::Windows::new);
    #[cfg(unix)]
    let judge = unix::Unix::of_this_user();
    match judge {
        Some(mut judge) => find(&mut judge, items, counted, cancel),
        None => (!cancel.is_cancelled()).then(AdminFiles::default),
    }
}

/// One entry to judge.
struct Entry<F> {
    /// As the file system calls take it.
    path: PathBuf,
    /// As the item names it.
    shown: PathBuf,
    holder: F,
}

fn find<J: Judge>(
    judge: &mut J,
    items: &[Item],
    counted: &[ItemScan],
    cancel: &CancellationToken,
) -> Option<AdminFiles> {
    let mut seen = HashSet::new();
    let mut result = AdminFiles::default();
    for (item, scan) in items.iter().zip(counted) {
        if cancel.is_cancelled() {
            return None;
        }
        // Nothing else is deleted.
        if !matches!(scan.state, State::Found | State::Partial) {
            continue;
        }
        let mut entries = Vec::new();
        match item {
            Item::Path { path, .. } => match (scan.kind, &scan.detail) {
                (Kind::File, _) => file(judge, Path::new(path), &mut entries),
                (Kind::Folder, Detail::Folders(folders)) => {
                    tree(judge, Path::new(path), folders, cancel, &mut entries)?
                }
                _ => {}
            },
            Item::BrowserProfile { profile_path, .. } => {
                let files = profile_files(Path::new(profile_path), &PROFILE_PARTS);
                for path in files.unwrap_or_default() {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    file(judge, &path, &mut entries);
                }
            }
            Item::RecycleBin | Item::Clipboard => {}
        }
        let mut paths = judged(judge, &entries, cancel)?;
        paths.retain(|path| seen.insert(path.clone()));
        if !paths.is_empty() {
            paths.sort();
            let item = item.clone();
            result.items.push(AdminItem { item, paths });
        }
    }
    (!cancel.is_cancelled()).then_some(result)
}

/// The entries that need the administrator, read on [`READERS`] threads.
fn judged<J: Judge>(
    judge: &J,
    entries: &[Entry<J::Folder>],
    cancel: &CancellationToken,
) -> Option<Vec<PathBuf>> {
    let part = entries.len().div_ceil(READERS).max(1);
    let found = std::thread::scope(|scope| {
        let readers: Vec<_> = entries
            .chunks(part)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .take_while(|_| !cancel.is_cancelled())
                        .filter(|entry| judge.needs_admin(&entry.path, entry.holder))
                        .map(|entry| entry.shown.clone())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        readers
            .into_iter()
            .flat_map(|reader| {
                reader
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    (!cancel.is_cancelled()).then_some(found)
}

/// A file deleted by itself.
fn file<J: Judge>(judge: &mut J, path: &Path, entries: &mut Vec<Entry<J::Folder>>) {
    let file = exact(path);
    let Some(holder) = file.parent() else {
        return;
    };
    let holder = judge.holder(holder, false);
    entries.push(Entry {
        path: file,
        shown: path.to_path_buf(),
        holder,
    });
}

/// A chosen folder, and everything in the folders the scan went through, so no
/// link is followed. `None` when cancelled.
fn tree<J: Judge>(
    judge: &mut J,
    path: &Path,
    folders: &Folders,
    cancel: &CancellationToken,
    found: &mut Vec<Entry<J::Folder>>,
) -> Option<()> {
    let root = exact(path);
    // A drive or volume root that was chosen stays, so it has no holder.
    let chosen_in = root.parent().map(|parent| judge.holder(parent, true));
    if let Some(holder) = chosen_in {
        found.push(Entry {
            path: root.clone(),
            shown: path.to_path_buf(),
            holder,
        });
    }
    let mut entered: HashMap<&Path, J::Folder> = HashMap::new();
    // A folder sorts after the one holding it.
    let mut sorted: Vec<&PathBuf> = folders.paths().collect();
    sorted.sort();
    for folder in sorted {
        if cancel.is_cancelled() {
            return None;
        }
        let Ok(below) = folder.strip_prefix(&root) else {
            continue;
        };
        let above = if below.as_os_str().is_empty() {
            chosen_in.unwrap_or_else(|| judge.holder(folder, true))
        } else {
            match folder.parent().and_then(|parent| entered.get(parent)) {
                Some(&above) => above,
                None => continue,
            }
        };
        let holder = judge.enter(folder, above);
        entered.insert(folder, holder);
        // Deletion goes no deeper.
        if below.components().count() >= MAX_DEPTH {
            continue;
        }
        // What cannot be listed is the folder's own entry to count.
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        let shown = path.join(below);
        for entry in entries.flatten() {
            if cancel.is_cancelled() {
                return None;
            }
            found.push(Entry {
                path: entry.path(),
                shown: shown.join(entry.file_name()),
                holder,
            });
        }
    }
    Some(())
}
