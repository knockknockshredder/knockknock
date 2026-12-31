pub(crate) mod plan;
pub mod types;
#[cfg(unix)]
pub(crate) mod unix;
#[cfg(windows)]
pub mod windows;

pub(crate) use plan::{
    execute_roots, ChildName, DirHandle, ExactRun, FileShredRequest, FileShredResult, NodeHandle,
    NodeIdentity, NodeKind, RenamedNode,
};
pub use plan::{folded_path_key, MAX_DEPTH};

/// What a removal call could establish about the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Removal {
    Confirmed,
    /// The removal was accepted but the name could not be shown to be gone.
    // Only a filesystem without POSIX delete leaves this open, on Windows.
    #[cfg_attr(not(windows), allow(dead_code))]
    Unconfirmed,
}

pub(crate) trait SecureTreeIo: Send + Sync {
    /// Open a directory, component by component without following links, to
    /// host the removal of its entries.
    fn open_dir_nofollow(
        &self,
        path: &std::path::Path,
    ) -> Result<DirHandle, crate::shredder::ShredError>;
    /// Open a directory only to check what is in it, asking for no right that
    /// deletion needs.
    fn open_dir_for_check(
        &self,
        path: &std::path::Path,
    ) -> Result<DirHandle, crate::shredder::ShredError> {
        self.open_dir_nofollow(path)
    }
    /// The identities of every directory passed to reach an opened one, from
    /// the volume root to itself.
    fn ancestors(&self, dir: &DirHandle) -> Result<Vec<NodeIdentity>, crate::shredder::ShredError>;
    /// The path the system reports for the handle of an inspected item.
    fn reported_path(
        &self,
        node: &NodeHandle,
    ) -> Result<std::path::PathBuf, crate::shredder::ShredError>;
    fn enumerate(&self, dir: &DirHandle) -> Result<Vec<ChildName>, crate::shredder::ShredError>;
    /// Open one entry to identify it, without write access and without
    /// blocking on a FIFO.
    fn inspect(
        &self,
        parent: &DirHandle,
        name: &std::ffi::OsStr,
    ) -> Result<NodeHandle, crate::shredder::ShredError>;
    /// Open a selected entry to identify it. Unlike a child met inside the
    /// selection, it may enter a mount point from its containing directory.
    fn inspect_root(
        &self,
        parent: &DirHandle,
        name: &std::ffi::OsStr,
    ) -> Result<NodeHandle, crate::shredder::ShredError> {
        self.inspect(parent, name)
    }
    /// Clear the read-only mode or attribute of a file or folder, on its
    /// verified handle. Returns whether it was changed and must be restored if
    /// the entry stays. Unix changes only an entry this user owns; Windows does
    /// not check the owner, only the access rights. A refused change fails with
    /// `PermissionDenied` and leaves the entry unchanged.
    fn clear_read_only(&self, node: &NodeHandle) -> Result<bool, crate::shredder::ShredError>;
    /// Put back the mode or attribute `clear_read_only` changed when the entry
    /// stays in place.
    fn restore_read_only(&self, node: &NodeHandle) -> Result<(), crate::shredder::ShredError>;
    /// Give an inspected directory the access that listing and removing it
    /// needs, on the same verified object.
    fn open_directory(&self, node: &NodeHandle) -> Result<DirHandle, crate::shredder::ShredError>;
    fn identity(&self, node: &NodeHandle) -> Result<NodeIdentity, crate::shredder::ShredError>;
    /// Hard-link count of the node behind the retained handle (M6).
    /// Only regular files are queried; a query error fails closed.
    fn link_count(&self, node: &NodeHandle) -> Result<u64, crate::shredder::ShredError>;
    /// Refuse, before any byte is written, a file whose removal cannot work.
    /// The answer can be outdated by the time of removal.
    fn check_removable(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<(), crate::shredder::ShredError>;
    /// False where file identifiers do not survive a rename or a close
    /// (FAT32, exFAT).
    fn has_stable_ids(&self, dir: &DirHandle) -> Result<bool, crate::shredder::ShredError>;
    /// What the volume of this folder allows for entries that have no content
    /// to overwrite.
    fn volume_expectation(
        &self,
        dir: &DirHandle,
    ) -> Option<crate::shredder::types::RecoverableReason>;
    /// Overwrite the named streams of a folder, after its contents are gone and
    /// just before it is removed. Returns why they may stay recoverable.
    fn overwrite_folder_streams(
        &self,
        dir: &DirHandle,
        policy: crate::shredder::types::DeletionPolicy,
    ) -> Result<Option<crate::shredder::types::RecoverableReason>, crate::shredder::ShredError>;
    /// A second handle on the inspected object, without write access.
    fn read_only(&self, node: &NodeHandle) -> Result<std::fs::File, crate::shredder::ShredError>;
    /// Whether the file is a reparse point that is no link, as deduplication
    /// and cloud providers leave it. Such a file is never opened for writing.
    fn is_reparse_file(&self, node: &NodeHandle) -> Result<bool, crate::shredder::ShredError>;
    /// Write and delete access on the inspected object; the handle it returns
    /// and the one that later removes the file are the same.
    fn open_regular_for_shred(
        &self,
        node: &NodeHandle,
    ) -> Result<std::fs::File, crate::shredder::ShredError>;
    fn rename_noreplace(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
        new_name: &std::ffi::OsStr,
    ) -> Result<RenamedNode, crate::shredder::ShredError>;
    fn unlink_leaf(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<Removal, crate::shredder::ShredError>;
    fn remove_empty_dir(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<Removal, crate::shredder::ShredError>;
    fn sync_parent(&self, parent: &DirHandle) -> Result<(), crate::shredder::ShredError>;
    /// Release the handle. Closing an unknown or removed one does nothing.
    fn close(&self, node: &NodeHandle);
}

pub(crate) trait OpenFileShredder: Send + Sync {
    fn shred_open_file(
        &self,
        opened: crate::shredder::storage::OpenedForWrite,
        identity: NodeIdentity,
        request: &FileShredRequest,
    ) -> Result<FileShredResult, crate::shredder::ShredError>;
}

#[cfg(test)]
mod tests;
