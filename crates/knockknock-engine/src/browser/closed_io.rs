// crates/knockknock-engine/src/browser/closed_io.rs

//! Browser data is written only while its browser stays closed. The executor
//! asks `check_removable` before the first write to each file, so the check
//! sits there and the executor itself needs no knowledge of browsers.

use crate::shredder::errors::ShredError;
use crate::shredder::root_execution::{
    ChildName, DirHandle, NodeHandle, NodeIdentity, NodeKind, Removal, RenamedNode, SecureTreeIo,
};
use crate::shredder::types::{DeletionPolicy, FailureReason, RecoverableReason};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct ClosedIo<'a> {
    io: &'a dyn SecureTreeIo,
    closed: &'a (dyn Fn() -> bool + Send + Sync),
    stopped: AtomicBool,
}

impl<'a> ClosedIo<'a> {
    pub(super) fn new(
        io: &'a dyn SecureTreeIo,
        closed: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> Self {
        Self {
            io,
            closed,
            stopped: AtomicBool::new(false),
        }
    }

    /// Once the browser was not confirmed closed, the run stays stopped.
    fn require_closed(&self) -> Result<(), ShredError> {
        if !self.stopped.load(Ordering::Relaxed) && (self.closed)() {
            return Ok(());
        }
        self.stopped.store(true, Ordering::Relaxed);
        Err(ShredError::refused(
            FailureReason::BrowserNotClosed,
            "the browser runs again or it cannot be confirmed closed",
        ))
    }
}

impl SecureTreeIo for ClosedIo<'_> {
    fn check_removable(&self, parent: &DirHandle, node: &NodeHandle) -> Result<(), ShredError> {
        self.require_closed()?;
        self.io.check_removable(parent, node)
    }

    fn open_dir_nofollow(&self, path: &Path) -> Result<DirHandle, ShredError> {
        self.io.open_dir_nofollow(path)
    }
    // For a file `check_removable` has just asked; a folder has no such call.
    fn clear_read_only(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        if self.io.identity(node)?.kind() == NodeKind::Directory {
            self.require_closed()?;
        }
        self.io.clear_read_only(node)
    }
    // Putting a mode back must happen even when the browser runs again.
    fn restore_read_only(&self, node: &NodeHandle) -> Result<(), ShredError> {
        self.io.restore_read_only(node)
    }
    fn open_dir_for_check(&self, path: &Path) -> Result<DirHandle, ShredError> {
        self.io.open_dir_for_check(path)
    }
    fn ancestors(&self, dir: &DirHandle) -> Result<Vec<NodeIdentity>, ShredError> {
        self.io.ancestors(dir)
    }
    fn reported_path(&self, node: &NodeHandle) -> Result<PathBuf, ShredError> {
        self.io.reported_path(node)
    }
    fn enumerate(&self, dir: &DirHandle) -> Result<Vec<ChildName>, ShredError> {
        self.io.enumerate(dir)
    }
    fn inspect(&self, parent: &DirHandle, name: &OsStr) -> Result<NodeHandle, ShredError> {
        self.io.inspect(parent, name)
    }
    fn open_directory(&self, node: &NodeHandle) -> Result<DirHandle, ShredError> {
        self.io.open_directory(node)
    }
    fn identity(&self, node: &NodeHandle) -> Result<NodeIdentity, ShredError> {
        self.io.identity(node)
    }
    fn link_count(&self, node: &NodeHandle) -> Result<u64, ShredError> {
        self.io.link_count(node)
    }
    fn has_stable_ids(&self, dir: &DirHandle) -> Result<bool, ShredError> {
        self.io.has_stable_ids(dir)
    }
    fn volume_expectation(&self, dir: &DirHandle) -> Option<RecoverableReason> {
        self.io.volume_expectation(dir)
    }
    // Writing a folder's streams is a write like any other.
    fn overwrite_folder_streams(
        &self,
        dir: &DirHandle,
        policy: DeletionPolicy,
    ) -> Result<Option<RecoverableReason>, ShredError> {
        self.require_closed()?;
        self.io.overwrite_folder_streams(dir, policy)
    }
    fn read_only(&self, node: &NodeHandle) -> Result<std::fs::File, ShredError> {
        self.io.read_only(node)
    }
    fn is_reparse_file(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        self.io.is_reparse_file(node)
    }
    fn open_regular_for_shred(&self, node: &NodeHandle) -> Result<std::fs::File, ShredError> {
        self.io.open_regular_for_shred(node)
    }
    fn rename_noreplace(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
        new_name: &OsStr,
    ) -> Result<RenamedNode, ShredError> {
        self.io.rename_noreplace(parent, node, new_name)
    }
    fn unlink_leaf(&self, parent: &DirHandle, node: &NodeHandle) -> Result<Removal, ShredError> {
        self.io.unlink_leaf(parent, node)
    }
    fn remove_empty_dir(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<Removal, ShredError> {
        self.io.remove_empty_dir(parent, node)
    }
    fn sync_parent(&self, parent: &DirHandle) -> Result<(), ShredError> {
        self.io.sync_parent(parent)
    }
    fn close(&self, node: &NodeHandle) {
        self.io.close(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Only opens and inspects; nothing is written.
    #[test]
    fn a_file_is_refused_and_stays_refused_once_the_browser_is_not_closed() {
        let directory = tempfile::tempdir().expect("temporary directory");
        // macOS reaches its temporary directory through a link, which the
        // adapter refuses; on Windows the canonical form reads as a network path.
        let root = if cfg!(windows) {
            directory.path().to_path_buf()
        } else {
            std::fs::canonicalize(directory.path()).expect("real path")
        };
        std::fs::write(root.join("Cookies"), b"cookies").expect("write fixture");
        let adapter = crate::shredder::platform_adapter();
        let asked = AtomicUsize::new(0);
        // Closed, then running, then closed again.
        let closed = || asked.fetch_add(1, Ordering::Relaxed) != 1;
        let io = ClosedIo::new(adapter.as_ref(), &closed);
        let parent = io.open_dir_nofollow(&root).expect("open directory");
        let node = io.inspect(&parent, OsStr::new("Cookies")).expect("inspect");

        assert!(io.check_removable(&parent, &node).is_ok());
        for _ in 0..2 {
            let error = io.check_removable(&parent, &node).expect_err("must refuse");
            assert_eq!(error.failure_reason(), FailureReason::BrowserNotClosed);
        }
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        io.close(&node);
        io.close(&parent.as_node());
    }
}
