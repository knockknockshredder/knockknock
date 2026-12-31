//! The way from what the user chose down to an item of a run that walks
//! nothing. A walk of the chosen folder enters no mount, so neither does this.

use super::{DirHandle, NodeIdentity, NodeKind, Place, Run};
use crate::shredder::errors::ShredError;
use crate::shredder::types::FailureReason;
use std::ffi::OsStr;
use std::path::Path;

impl Run<'_> {
    /// Open `folder`, which is `chosen` or lies in it, one name at a time from
    /// there. A path opened as a whole would cross a mount: a bind mount of the
    /// same filesystem looks like any other folder afterwards. The folders
    /// passed stay open until the parent is released.
    pub(super) fn open_below(
        &mut self,
        chosen: &Path,
        folder: &Path,
    ) -> Result<(DirHandle, NodeIdentity, Place), ShredError> {
        let (mut dir, mut identity, mut place) = self.open_by_path(chosen)?;
        for name in folder.strip_prefix(chosen).into_iter().flatten() {
            self.above.push(dir);
            (dir, identity, place) = match self.step_down(dir, identity, place, name) {
                Ok(child) => child,
                Err(error) => {
                    self.release_parent();
                    return Err(error);
                }
            };
        }
        Ok((dir, identity, place))
    }

    fn step_down(
        &self,
        parent: DirHandle,
        parent_identity: NodeIdentity,
        place: Place,
        name: &OsStr,
    ) -> Result<(DirHandle, NodeIdentity, Place), ShredError> {
        // Linux refuses any mount here.
        let node = self.io.inspect(&parent, name)?;
        let entered = self.io.identity(&node).and_then(|identity| {
            if identity.kind() != NodeKind::Directory {
                return Err(ShredError::refused(
                    FailureReason::Changed,
                    "a folder above the item is not a folder",
                ));
            }
            if identity.mount_id() != parent_identity.mount_id() {
                return Err(ShredError::refused(
                    FailureReason::OtherMount,
                    "mount crossing detected",
                ));
            }
            // With the system setting off only the program's folder and a
            // listed mount point are refused, also where the system cannot
            // refuse a mount itself.
            let place = self
                .protection
                .locations
                .check_child(
                    place,
                    (identity.mount_id(), identity.id()),
                    &self.io.reported_path(&node)?,
                    !self.io.has_stable_ids(&parent)?,
                    false,
                )
                .map_err(super::protected)?;
            Ok((self.io.open_directory(&node)?, identity, place))
        });
        if entered.is_err() {
            self.io.close(&node);
        }
        entered
    }
}
