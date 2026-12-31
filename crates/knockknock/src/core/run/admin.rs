//! The chosen files and folders that need administrator rights: the helper
//! deletes the files, the normal run goes over everything chosen, and the
//! helper removes the folders that are empty by then, over one connection. A
//! normal pass runs once more if that removed a folder.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use knockknock_engine::elevated::{HelperItem, HelperRequest, HelperSession, Prepared};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::policy::ProtectedLocations;
use knockknock_engine::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, RootResultDto, TargetKind,
};
use knockknock_engine::shredder::types::DeletionPolicy;
use knockknock_engine::shredder::ProgressReporter;

use super::merge::{merge, Held, Known, Passes};
use super::{Consents, RunEvent};
use crate::core::admin_helper::{StartError, Starter};
use crate::core::review::Run;

/// The normal deletion of some of the chosen roots.
pub(super) type Normal<'a> =
    dyn Fn(Vec<ExecuteRootRequest>, Arc<dyn ProgressReporter>) -> BatchRootResult + 'a;

/// What the helper is given: nothing without consent, and only what lies in an
/// item that goes now.
pub(super) fn taken(
    consents: Consents,
    admin: &[HelperItem],
    roots: &[ExecuteRootRequest],
) -> Vec<HelperItem> {
    if !consents.admin_rights {
        return Vec::new();
    }
    let chosen: HashSet<&str> = roots.iter().map(|root| root.target_id.as_str()).collect();
    admin
        .iter()
        .filter(|item| chosen.contains(item.target_id.as_str()))
        .cloned()
        .collect()
}

pub(super) struct Rights<'a> {
    pub starter: &'a dyn Starter,
    pub run: &'a Run,
    /// The data folder, which the helper is to leave alone as well.
    pub data: &'a Path,
    pub cancel: &'a CancellationToken,
    pub journal: &'a JournalStore,
    pub progress: Arc<dyn ProgressReporter>,
    pub events: &'a Sender<RunEvent>,
}

type Session = HelperSession<Box<dyn std::io::Read + Send>, Box<dyn std::io::Write + Send>>;

impl Rights<'_> {
    /// One result for each of `roots`, whatever became of the helper.
    pub fn delete(
        &self,
        items: Vec<HelperItem>,
        roots: &[ExecuteRootRequest],
        normal: &Normal<'_>,
    ) -> BatchRootResult {
        match self.connect(items.clone(), roots) {
            Some(session) => self.in_order(session, &items, roots, normal),
            None => normal(roots.to_vec(), self.progress.clone()),
        }
    }

    /// The helper, asked for once. `None` when there is none to ask anything.
    fn connect(&self, items: Vec<HelperItem>, roots: &[ExecuteRootRequest]) -> Option<Session> {
        let failed = |why| {
            let _ = self.events.send(RunEvent::WithoutAdminRights(why));
        };
        let request = request(
            self.run.policy,
            items,
            &self.run.protection.locations,
            self.data,
        );
        let chosen = roots
            .iter()
            .map(|root| (root.target_id.as_str(), Path::new(&root.path)))
            .collect();
        let prepared = match Prepared::within(request, &chosen) {
            Ok(prepared) => prepared,
            Err(error) => {
                failed(StartError::Failed(error.to_string()));
                return None;
            }
        };
        if self.cancel.is_cancelled() {
            return None;
        }
        let _ = self.events.send(RunEvent::WaitingForPermission);
        let channel = match self.starter.start(&prepared.argument()) {
            Ok(channel) => channel,
            Err(why) => {
                failed(why);
                return None;
            }
        };
        // A Stop while the prompt was open: the helper gets nothing, and ends
        // as the channel closes.
        if self.cancel.is_cancelled() {
            return None;
        }
        let session = HelperSession::connect(prepared, channel.reader, channel.writer);
        if let Some(why) = session.refusal() {
            failed(StartError::Failed(why.to_owned()));
            return None;
        }
        let _ = self.events.send(RunEvent::AdminRightsGiven);
        Some(session)
    }

    fn in_order(
        &self,
        mut session: Session,
        items: &[HelperItem],
        roots: &[ExecuteRootRequest],
        normal: &Normal<'_>,
    ) -> BatchRootResult {
        // A file's result is passed on once no later pass can change it.
        let held = Arc::new(Held::new(self.progress.clone()));
        let files = session.delete_files(self.journal, &*held, self.cancel);
        held.unanswered(session.unanswered());

        // A chosen file the helper deleted is not there to be looked at.
        let left: Vec<ExecuteRootRequest> = roots
            .iter()
            .filter(|root| !removed_by_helper(root, &files))
            .cloned()
            .collect();
        let first = (!left.is_empty()).then(|| normal(left, held.clone()));

        let folders = session.delete_folders(self.journal, &*held, self.cancel);
        let unanswered: HashSet<PathBuf> = session.unanswered().iter().cloned().collect();
        // The channel closes, which ends the helper.
        drop(session);
        let count =
            |of: fn(&RootResultDto) -> u64| files.roots.iter().chain(&folders.roots).map(of).sum();
        let _ = self.events.send(RunEvent::DeletedWithAdminRights {
            files: count(|result| result.files_overwritten + result.files_may_be_recoverable),
            folders: count(|result| result.directories_removed),
        });

        let removed_one = folders.roots.iter().any(|result| result.root_removed);
        // A pass that a Stop keeps from looking says nothing about anything.
        let second = (removed_one && !self.cancel.is_cancelled())
            .then(|| {
                let still: Vec<ExecuteRootRequest> = roots
                    .iter()
                    // What the helper removed stays out, also when another
                    // program made something of that name since.
                    .filter(|root| !removed_by_helper(root, &files))
                    .filter(|root| still_there(root, &first, &folders))
                    .cloned()
                    .collect();
                (!still.is_empty()).then(|| normal(still, held.clone()))
            })
            .flatten();

        let known = Known {
            folder_items: items
                .iter()
                .filter(|item| item.kind == TargetKind::Directory)
                .map(|item| item.path.clone())
                .collect(),
            unanswered,
            deleted: held.deleted(),
            failed_files: held.failed(),
        };
        let passes = Passes {
            files,
            first,
            folders,
            second,
        };
        let batch = merge(roots, passes, &known);
        held.flush();
        batch
    }
}

/// The homes and the program and data folders that detection on this computer
/// found go along. They only add to what the helper protects itself.
fn request(
    policy: DeletionPolicy,
    items: Vec<HelperItem>,
    locations: &ProtectedLocations,
    data: &Path,
) -> HelperRequest {
    let mut folders = locations.app.clone();
    folders.push(data.to_path_buf());
    HelperRequest {
        policy,
        items,
        homes: locations.home.clone(),
        folders,
    }
}

/// Whether the helper removed the chosen item itself.
fn removed_by_helper(root: &ExecuteRootRequest, results: &BatchRootResult) -> bool {
    results.roots.iter().any(|result| {
        result.root_removed && Path::new(&result.requested_path) == Path::new(&root.path)
    })
}

/// Whether there is anything left for another pass over `root`.
fn still_there(
    root: &ExecuteRootRequest,
    first: &Option<BatchRootResult>,
    folders: &BatchRootResult,
) -> bool {
    let removed = first
        .iter()
        .flat_map(|batch| &batch.roots)
        .any(|result| result.target_id == root.target_id && result.root_removed)
        || removed_by_helper(root, folders);
    !removed && Path::new(&root.path).symlink_metadata().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_names_the_homes_and_the_folders_that_stay() {
        let mut locations = ProtectedLocations::default();
        locations.home = vec!["home".into()];
        locations.app = vec!["program".into()];

        let request = request(
            DeletionPolicy::default(),
            Vec::new(),
            &locations,
            Path::new("data"),
        );

        assert_eq!(request.homes, [PathBuf::from("home")]);
        assert_eq!(
            request.folders,
            [PathBuf::from("program"), PathBuf::from("data")]
        );
    }
}
