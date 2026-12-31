//! The one-time administrator helper: the reviewed items that need rights,
//! deleted by a second process through the usual execution path.
//!
//! This module works over any reader and writer. Starting a process with
//! rights is not part of it.

mod answer;
mod client;
mod serve;
mod wire;

#[cfg(test)]
mod tests;

pub use client::HelperSession;
pub use serve::{serve, ServeError};
pub use wire::{hash_argument, Prepared, RequestError, MAX_ITEMS, MAX_REQUEST_BYTES};

use crate::shredder::errors::ShredError;
use crate::shredder::root_execution::NodeKind;
use crate::shredder::types::{DeletionPolicy, FailureReason, TargetKind};
use std::path::{Path, PathBuf};

/// What the helper program writes before anything else, for a starter that has
/// no other way to know that it runs: a prompt may still be open.
pub const GREETING: &[u8] = b"knockknock-helper\n";

/// Which item was reviewed, whatever has its name later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemIdentity {
    pub volume: u64,
    pub id: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperItem {
    /// The app's own name for the item in its report. It is not sent.
    pub target_id: String,
    pub path: PathBuf,
    /// A file or a folder. A folder is removed only if it is empty.
    pub kind: TargetKind,
    pub identity: ItemIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRequest {
    pub policy: DeletionPolicy,
    pub items: Vec<HelperItem>,
    /// Homes that stay, with every folder above them. These two lists only add
    /// to what the helper protects itself.
    pub homes: Vec<PathBuf>,
    /// Folders that stay with everything in them: the program and its data.
    pub folders: Vec<PathBuf>,
}

/// The identity a review records for an item, read from an opened handle the
/// way deletion reads it.
pub fn identify(path: &Path) -> Result<(TargetKind, ItemIdentity), ShredError> {
    let invalid = || ShredError::refused(FailureReason::InvalidPath, "the path names no item");
    let parent = path.parent().ok_or_else(invalid)?;
    let name = path.file_name().ok_or_else(invalid)?;
    let io = crate::shredder::platform_adapter();
    let folder = io.open_dir_for_check(parent)?;
    let found = io.inspect_root(&folder, name).and_then(|node| {
        let identity = io.identity(&node);
        io.close(&node);
        identity
    });
    io.close(&folder.as_node());
    let identity = found?;
    let kind = match identity.kind() {
        NodeKind::RegularFile => TargetKind::File,
        NodeKind::Directory => TargetKind::Directory,
        NodeKind::Link => return Err(ShredError::refused(FailureReason::Link, "a link")),
        NodeKind::Special => {
            return Err(ShredError::refused(
                FailureReason::SpecialFile,
                "a special file",
            ))
        }
    };
    Ok((
        kind,
        ItemIdentity {
            volume: identity.mount_id(),
            id: identity.id(),
        },
    ))
}
