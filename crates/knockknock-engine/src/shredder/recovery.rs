//! Finishing deletions that were interrupted between the rename and the removal.
//!
//! A record only says where to look. What is found there is opened without
//! following links and checked like any other deletion before it is removed.
//! A record that cannot be acted on stays until the user discards it.

use crate::shredder::errors::{JournalError, ShredError};
use crate::shredder::journal::{self, JournalEntry, JournalNodeKind, JournalStore};
use crate::shredder::policy::Protection;
use crate::shredder::root_execution::{DirHandle, NodeHandle, NodeKind, Removal, SecureTreeIo};
use crate::shredder::types::FailureReason;
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Component;

/// The id of the entry that stands for a journal that cannot be read at all.
const WHOLE_JOURNAL: &str = "journal";

/// Why a record is still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnfinishedReason {
    /// The folder is not there, or another one is at its path: the drive may
    /// be unplugged.
    Unavailable,
    DifferentItem,
    /// Written by a version whose records cannot be checked.
    OldRecord,
    DamagedJournal,
    #[serde(untagged)]
    Failure(FailureReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnfinishedRecord {
    /// Opaque; only good for [`discard`].
    pub id: String,
    pub path: Option<String>,
    pub reason: UnfinishedReason,
}

/// What one recovery run did.
#[derive(Debug, Default)]
pub struct Recovered {
    /// Files removed. Nothing is known about their content.
    pub removed: u64,
    /// Removals that were tried and did not finish, by record.
    failed: Vec<(String, UnfinishedReason)>,
}

/// Remove every file a record still vouches for, and drop the records that are
/// done. One record never stops another.
pub fn recover(journal: &JournalStore, protection: &Protection) -> Recovered {
    recover_with(
        journal,
        protection,
        crate::shredder::platform_adapter().as_ref(),
    )
}

/// The records that are not going to finish on their own.
pub fn unfinished(
    journal: &JournalStore,
    protection: &Protection,
    recovered: &Recovered,
) -> Result<Vec<UnfinishedRecord>, JournalError> {
    unfinished_with(
        journal,
        protection,
        recovered,
        crate::shredder::platform_adapter().as_ref(),
    )
}

/// Drop one listed record. No file it names is touched.
pub fn discard(journal: &JournalStore, id: &str) -> Result<(), JournalError> {
    if id == WHOLE_JOURNAL {
        // Only a journal that cannot be read is erased as a whole.
        return match journal.records() {
            Err(JournalError::Decode { .. }) => journal.erase(),
            other => other.map(|_| ()),
        };
    }
    if let Some((occurrence, text)) = id.split_once(':') {
        if let Ok(occurrence) = occurrence.parse() {
            journal.remove_record(occurrence, text)?;
        }
    }
    Ok(())
}

pub(crate) fn recover_with(
    journal: &JournalStore,
    protection: &Protection,
    io: &dyn SecureTreeIo,
) -> Recovered {
    let mut recovered = Recovered::default();
    if let Err(error) = journal.erase_leftovers() {
        eprintln!(
            "an old journal copy could not be erased: {:?}",
            error.kind()
        );
    }
    // A journal that cannot be read is listed, not acted on.
    let Ok(records) = journal.records() else {
        return recovered;
    };
    let mut done = Vec::new();
    for record in records {
        let Ok(entry) = serde_json::from_str::<JournalEntry>(record.get()) else {
            continue;
        };
        let Ok(found) = examine(&entry, protection, io) else {
            continue;
        };
        match found.remove(io) {
            Ok(removed) => {
                recovered.removed += u64::from(removed);
                done.push(entry);
            }
            Err(error) => recovered.failed.push((
                record.get().to_string(),
                UnfinishedReason::Failure(error.failure_reason()),
            )),
        }
    }
    if let Err(error) = journal.clear_all(&done) {
        // The next start finds the names gone and drops the records.
        eprintln!("finished recovery records could not be cleared: {error}");
    }
    recovered
}

pub(crate) fn unfinished_with(
    journal: &JournalStore,
    protection: &Protection,
    recovered: &Recovered,
    io: &dyn SecureTreeIo,
) -> Result<Vec<UnfinishedRecord>, JournalError> {
    let records = match journal.records() {
        Ok(records) => records,
        Err(JournalError::Decode { .. }) => {
            return Ok(vec![UnfinishedRecord {
                id: WHOLE_JOURNAL.to_string(),
                path: None,
                reason: UnfinishedReason::DamagedJournal,
            }])
        }
        Err(error) => return Err(error),
    };
    let mut listed = Vec::new();
    // How many records with the same text came before each one.
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let failed: HashMap<&str, UnfinishedReason> = recovered
        .failed
        .iter()
        .map(|(text, reason)| (text.as_str(), *reason))
        .collect();
    for record in &records {
        let text = record.get();
        let count = seen.entry(text).or_default();
        let occurrence = *count;
        *count += 1;
        let entry = serde_json::from_str::<JournalEntry>(text).ok();
        let reason = match &entry {
            None => Some(UnfinishedReason::DamagedJournal),
            Some(entry) => failed
                .get(text)
                .copied()
                // One that would succeed belongs to a deletion that is
                // running, or finishes at the next start.
                .or_else(|| match examine(entry, protection, io) {
                    Ok(found) => {
                        found.close(io);
                        None
                    }
                    Err(reason) => Some(reason),
                }),
        };
        let Some(reason) = reason else {
            continue;
        };
        listed.push(UnfinishedRecord {
            id: format!("{occurrence}:{text}"),
            path: entry.and_then(|entry| shown_path(&entry)),
            reason,
        });
    }
    Ok(listed)
}

fn shown_path(entry: &JournalEntry) -> Option<String> {
    let path = match &entry.generated_basename {
        Some(name) => entry.trusted_parent_path.join(name),
        None => entry.renamed_path.clone(),
    };
    (!path.as_os_str().is_empty()).then(|| path.to_string_lossy().into_owned())
}

/// What a record leads to.
struct Found {
    parent: DirHandle,
    /// None when the name is gone.
    node: Option<NodeHandle>,
}

impl Found {
    fn close(&self, io: &dyn SecureTreeIo) {
        if let Some(node) = &self.node {
            io.close(node);
        }
        io.close(&self.parent.as_node());
    }

    /// Returns whether a file was removed. The removal, or the earlier one that
    /// left the name gone, is durable before this succeeds.
    fn remove(self, io: &dyn SecureTreeIo) -> Result<bool, ShredError> {
        let result = (|| {
            let removal = match &self.node {
                Some(node) => Some(io.unlink_leaf(&self.parent, node)?),
                None => None,
            };
            io.sync_parent(&self.parent)?;
            if removal == Some(Removal::Unconfirmed) {
                return Err(ShredError::refused(
                    FailureReason::Io,
                    "the removal was not confirmed",
                ));
            }
            Ok(removal.is_some())
        })();
        self.close(io);
        result
    }
}

/// Every check that must pass before a recorded file is removed. Nothing is
/// changed.
fn examine(
    entry: &JournalEntry,
    protection: &Protection,
    io: &dyn SecureTreeIo,
) -> Result<Found, UnfinishedReason> {
    let (Some(name), Some(parent_identity), Some(node_identity), Some(kind)) = (
        entry.generated_basename.as_deref(),
        entry.trusted_parent_identity,
        entry.node_identity,
        entry.node_kind,
    ) else {
        return Err(UnfinishedReason::OldRecord);
    };
    let name = OsStr::new(name);
    let number = journal::generated_number(name)
        .filter(|_| entry.is_identity_bound() && kind == JournalNodeKind::RegularFile)
        .ok_or(UnfinishedReason::OldRecord)?;
    let folder = &entry.trusted_parent_path;
    let failure = UnfinishedReason::Failure;
    if !folder.is_absolute()
        || folder
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(failure(FailureReason::InvalidPath));
    }
    if crate::shredder::validation::is_network_drive(folder) {
        return Err(failure(FailureReason::Network));
    }
    protection
        .locations
        .check_requested(&folder.join(name), protection.protect_system_files)
        .map_err(failure)?;

    let parent = io
        .open_dir_nofollow(folder)
        .map_err(|error| match error.failure_reason() {
            reason @ (FailureReason::Link
            | FailureReason::Network
            | FailureReason::PermissionDenied) => failure(reason),
            _ => UnfinishedReason::Unavailable,
        })?;
    let found = (|| {
        let io_failure = |error: ShredError| failure(error.failure_reason());
        let current_parent = io.identity(&parent.as_node()).map_err(io_failure)?;
        // Another folder can be at the path, such as that of another drive.
        if current_parent.id() != parent_identity.id {
            return Err(UnfinishedReason::Unavailable);
        }
        let ancestors: Vec<_> = io
            .ancestors(&parent)
            .map_err(io_failure)?
            .iter()
            .map(|identity| (identity.mount_id(), identity.id()))
            .collect();
        let place = protection.locations.enter(&ancestors).map_err(failure)?;
        let node = match io.inspect(&parent, name) {
            Ok(node) => node,
            // A name missing on another device says nothing about the file.
            Err(error) if error.failure_reason() == FailureReason::NotFound => {
                return if current_parent.mount_id() == parent_identity.mount_id {
                    Ok(None)
                } else {
                    Err(UnfinishedReason::Unavailable)
                };
            }
            Err(error) => return Err(io_failure(error)),
        };
        let checked = (|| {
            let identity = io.identity(&node).map_err(io_failure)?;
            if identity.kind() != NodeKind::RegularFile || identity.id() != node_identity.id {
                return Err(UnfinishedReason::DifferentItem);
            }
            if identity.mount_id() != current_parent.mount_id() {
                return Err(failure(FailureReason::OtherMount));
            }
            // Device numbers can change between starts. Without a random name,
            // as in version 0.6.0, the file id alone is not enough then.
            if identity.mount_id() != node_identity.mount_id && number == node_identity.id {
                return Err(UnfinishedReason::DifferentItem);
            }
            if !io.has_stable_ids(&parent).map_err(io_failure)? {
                return Err(UnfinishedReason::DifferentItem);
            }
            if io.link_count(&node).map_err(io_failure)? > 1 {
                return Err(failure(FailureReason::HardLink));
            }
            protection
                .locations
                .check_child(
                    place,
                    (identity.mount_id(), identity.id()),
                    &io.reported_path(&node).map_err(io_failure)?,
                    false,
                    protection.protect_system_files,
                )
                .map_err(failure)?;
            Ok(())
        })();
        match checked {
            Ok(()) => Ok(Some(node)),
            Err(reason) => {
                io.close(&node);
                Err(reason)
            }
        }
    })();
    match found {
        Ok(node) => Ok(Found { parent, node }),
        Err(reason) => {
            io.close(&parent.as_node());
            Err(reason)
        }
    }
}
