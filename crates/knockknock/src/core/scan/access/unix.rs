//! Linux and macOS: compares what this user may do with each entry, and what
//! root could, with what the engine does there (`root_execution/unix.rs`):
//! it opens every folder on the way to read, opens a file to read and write
//! after giving its owner the write bit, and renames and unlinks it in its
//! folder.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use knockknock_engine::shredder::permissions;

use super::Judge;

const OWNER_WRITE: u32 = 0o200;
const STICKY: u32 = 0o1000;
const ROOT: u32 = 0;

/// What holds for the entries of one folder.
#[derive(Debug, Clone, Copy)]
pub(super) struct Folder {
    /// This user gets to the folder and can list it.
    reached: Option<bool>,
    /// This user may also rename and unlink in it.
    writes: Option<bool>,
    /// Root could too: the volume takes writes and no flag keeps the entries.
    root_writes: bool,
    sticky: bool,
    owner: u32,
    volume: u64,
}

fn both(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

pub(super) struct Unix {
    user: u32,
    /// The folders above a chosen item, asked once.
    passed: HashMap<PathBuf, Option<bool>>,
}

impl Unix {
    /// `None` for root, which needs no more.
    pub(super) fn of_this_user() -> Option<Self> {
        let user = permissions::effective_user();
        (user != ROOT).then(|| Self {
            user,
            passed: HashMap::new(),
        })
    }

    /// Whether the engine can open the folder on its way down.
    fn passes(&mut self, folder: &Path) -> Option<bool> {
        if let Some(&passes) = self.passed.get(folder) {
            return passes;
        }
        let passes = permissions::may(folder, true, false, true);
        self.passed.insert(folder.to_path_buf(), passes);
        passes
    }

    fn folder(
        &self,
        path: &Path,
        metadata: Option<Metadata>,
        reached: Option<bool>,
        deleted: bool,
    ) -> Folder {
        let Some(metadata) = metadata else {
            return Folder {
                reached: None,
                writes: None,
                root_writes: false,
                sticky: false,
                owner: ROOT,
                volume: 0,
            };
        };
        // The engine gives the owner of a folder it deletes the write bit.
        let made_writable =
            deleted && metadata.mode() & OWNER_WRITE == 0 && metadata.uid() == self.user;
        let writes = permissions::may(path, false, !made_writable, true);
        Folder {
            reached,
            writes: both(reached, writes),
            root_writes: permissions::read_only_volume(path) == Some(false)
                && permissions::locked(path) == Some(false),
            sticky: metadata.mode() & STICKY != 0,
            owner: metadata.uid(),
            volume: metadata.dev(),
        }
    }
}

impl Judge for Unix {
    type Folder = Folder;

    fn holder(&mut self, folder: &Path, _of_a_folder: bool) -> Folder {
        let mut reached = Some(true);
        for passed in folder.ancestors() {
            reached = both(reached, self.passes(passed));
        }
        let metadata = std::fs::symlink_metadata(folder).ok();
        self.folder(folder, metadata, reached, false)
    }

    fn enter(&mut self, folder: &Path, above: Folder) -> Folder {
        let metadata = std::fs::symlink_metadata(folder).ok();
        let reached = both(above.reached, permissions::may(folder, true, false, true));
        self.folder(folder, metadata, reached, true)
    }

    fn needs_admin(&self, path: &Path, holder: Folder) -> bool {
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            return false;
        };
        // What root could not remove through this engine either: a mounted
        // volume, a kept or hard-linked entry, a special file.
        if !holder.root_writes
            || metadata.dev() != holder.volume
            || permissions::locked(path) != Some(false)
        {
            return false;
        }
        let kind = metadata.file_type();
        let owner_writes = metadata.mode() & OWNER_WRITE != 0;
        let own = if kind.is_symlink() {
            Some(true)
        } else if kind.is_dir() {
            permissions::may(path, true, false, true)
        } else if kind.is_file() {
            // The engine refuses a file without the owner's write bit to
            // everyone but its owner, root included.
            if metadata.nlink() > 1
                || (!owner_writes && metadata.uid() != ROOT && metadata.uid() != self.user)
            {
                return false;
            }
            if owner_writes {
                permissions::may(path, true, true, false)
            } else if metadata.uid() == self.user {
                permissions::may(path, true, false, false)
            } else {
                Some(false)
            }
        } else {
            return false;
        };
        let sticky = holder.sticky && self.user != metadata.uid() && self.user != holder.owner;
        both(both(holder.writes, Some(!sticky)), own) == Some(false)
    }
}
