use super::plan::{
    ChildName, DirHandle, FileShredRequest, FileShredResult, NodeHandle, NodeIdentity, NodeKind,
    RenamedNode,
};
use super::{execute_roots, OpenFileShredder, Removal, SecureTreeIo};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::engine::OverwriteState;
use crate::shredder::errors::ShredError;
#[cfg(feature = "disposable-tests")]
use crate::shredder::journal::{JournalEntry, JournalNodeIdentity, JournalNodeKind};
use crate::shredder::journal::{JournalIo, JournalStore};
use crate::shredder::policy::{ProtectedLocations, Protection};
use crate::shredder::progress::NoopProgressReporter;
#[cfg(feature = "disposable-tests")]
use crate::shredder::storage::open_for_overwrite;
use crate::shredder::storage::OpenedForWrite;
use crate::shredder::traits::ProgressReporter;
use crate::shredder::types::{
    BatchRootResult, DeletionMethod, DeletionPolicy, ExecuteRootRequest, ExecuteRootsRequest,
    FailureReason, FileOutcome, MediaType, ReasonCountDto, RecoverableReason, RootResultDto,
    RootStatus, ShredResult, TargetKind, WriteCheck, WriteCheckOutcome,
};
#[cfg(feature = "disposable-tests")]
use crate::shredder::{validate_open_handle_link_count, PolicyFileShredder};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The steps reported for each item.
mod steps;

#[derive(Clone)]
struct FakeNode {
    identity: NodeIdentity,
    kind: NodeKind,
    children: Vec<(OsString, u64)>,
}

#[derive(Default)]
struct FakeEvents {
    calls: Vec<String>,
    rename_calls: usize,
    /// Every successful rename, by node.
    renames: Vec<(u64, OsString)>,
    open_handles: HashSet<u64>,
    most_open_handles: usize,
}

/// Parent directories opened by path get handles from here on.
const FIRST_PARENT_HANDLE: u64 = 1_000_000;

struct FakeIo {
    roots: HashMap<PathBuf, u64>,
    nodes: HashMap<u64, FakeNode>,
    parents: Mutex<Vec<PathBuf>>,
    link_counts: HashMap<u64, u64>,
    regular_file_size: Option<u64>,
    fail_enumerate: HashSet<u64>,
    fail_open: HashSet<u64>,
    blocked_removal: HashSet<u64>,
    read_only: HashSet<u64>,
    refuse_read_only: HashSet<u64>,
    changed_before_clearing: HashSet<u64>,
    cleared_read_only: Mutex<HashSet<u64>>,
    vanished: HashSet<u64>,
    fail_rename: bool,
    fail_rollback: bool,
    fail_unlink: bool,
    fail_sync: bool,
    unstable_ids: bool,
    unconfirmed: bool,
    unconfirmed_present: bool,
    expectation: Option<RecoverableReason>,
    /// Files that are reparse points but no links.
    reparse: HashSet<u64>,
    /// What overwriting a folder's streams leaves behind.
    folder_streams: Option<RecoverableReason>,
    /// The folders whose volume was asked for.
    volume_asked: Mutex<Vec<u64>>,
    media_by_path: HashMap<PathBuf, MediaType>,
    classify_error: bool,
    classify_calls: Arc<AtomicUsize>,
    cancel_token: Option<CancellationToken>,
    cancel_on_nth_event: Option<(String, usize)>,
    events: Arc<Mutex<FakeEvents>>,
    /// Where each inspected node was found.
    found: Mutex<HashMap<u64, PathBuf>>,
    /// Paths the system reports instead of where a node was found.
    reported: HashMap<u64, PathBuf>,
    /// Directories passed on the way to a parent, when not just the parent.
    passed: HashMap<PathBuf, Vec<NodeIdentity>>,
    /// Mount ID reported for a parent directory handle.
    parent_mounts: HashMap<PathBuf, u64>,
    fail_reported_path: HashSet<u64>,
    /// Nodes whose name was removed and must not be found again.
    removed: Mutex<HashSet<u64>>,
    /// The names renamed nodes have now.
    renamed: Mutex<HashMap<u64, OsString>>,
    /// Another node takes a node's name after the first look at it.
    replaced_by: HashMap<u64, u64>,
    looked_at: Mutex<HashSet<u64>>,
    /// File identifiers of parent directories, when not the handle number.
    parent_ids: HashMap<PathBuf, u128>,
    fail_open_dir: HashMap<PathBuf, FailureReason>,
    /// The content behind each node, so that its size and write time are real.
    content: Mutex<HashMap<u64, File>>,
    /// Another program writes into these files while they wait for removal.
    written_while_waiting: HashSet<u64>,
    /// The state of these files cannot be read once they wait for removal.
    unreadable_while_waiting: HashSet<u64>,
    /// These files are gone when they are looked for again.
    vanishing_while_waiting: HashSet<u64>,
    fail_rename_of: HashSet<u64>,
    fail_unlink_of: HashSet<u64>,
    /// The sync that fails, counted from 1.
    fail_sync_at: Option<usize>,
}

impl FakeIo {
    fn new() -> Self {
        Self {
            roots: HashMap::new(),
            nodes: HashMap::new(),
            parents: Mutex::new(Vec::new()),
            link_counts: HashMap::new(),
            regular_file_size: None,
            fail_enumerate: HashSet::new(),
            fail_open: HashSet::new(),
            blocked_removal: HashSet::new(),
            read_only: HashSet::new(),
            refuse_read_only: HashSet::new(),
            changed_before_clearing: HashSet::new(),
            cleared_read_only: Mutex::new(HashSet::new()),
            vanished: HashSet::new(),
            fail_rename: false,
            fail_rollback: false,
            fail_unlink: false,
            fail_sync: false,
            unstable_ids: false,
            unconfirmed: false,
            expectation: None,
            reparse: HashSet::new(),
            folder_streams: None,
            volume_asked: Mutex::new(Vec::new()),
            media_by_path: HashMap::new(),
            classify_error: false,
            classify_calls: Arc::new(AtomicUsize::new(0)),
            cancel_token: None,
            cancel_on_nth_event: None,
            events: Arc::new(Mutex::new(FakeEvents::default())),
            found: Mutex::new(HashMap::new()),
            reported: HashMap::new(),
            passed: HashMap::new(),
            parent_mounts: HashMap::new(),
            fail_reported_path: HashSet::new(),
            removed: Mutex::new(HashSet::new()),
            unconfirmed_present: false,
            renamed: Mutex::new(HashMap::new()),
            replaced_by: HashMap::new(),
            looked_at: Mutex::new(HashSet::new()),
            parent_ids: HashMap::new(),
            fail_open_dir: HashMap::new(),
            content: Mutex::new(HashMap::new()),
            written_while_waiting: HashSet::new(),
            unreadable_while_waiting: HashSet::new(),
            vanishing_while_waiting: HashSet::new(),
            fail_rename_of: HashSet::new(),
            fail_unlink_of: HashSet::new(),
            fail_sync_at: None,
        }
    }

    /// Cancel the operation when the `nth` occurrence of `event` is recorded
    /// (counted from 1).
    fn cancel_on_nth(mut self, event: &str, nth: usize, token: CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self.cancel_on_nth_event = Some((event.to_string(), nth));
        self
    }

    /// A selectable item at `path`.
    fn root(mut self, path: PathBuf, handle: u64, node: FakeNode) -> Self {
        self.roots.insert(path, handle);
        self.nodes.insert(handle, node);
        self
    }

    /// The file identifier of a parent directory opened by path.
    fn parent_id(mut self, path: PathBuf, id: u128) -> Self {
        self.parent_ids.insert(path, id);
        self
    }

    fn fail_open_dir(mut self, path: PathBuf, reason: FailureReason) -> Self {
        self.fail_open_dir.insert(path, reason);
        self
    }

    fn written_while_waiting(mut self, handle: u64) -> Self {
        self.written_while_waiting.insert(handle);
        self
    }

    fn unreadable_while_waiting(mut self, handle: u64) -> Self {
        self.unreadable_while_waiting.insert(handle);
        self
    }

    fn vanishing_while_waiting(mut self, handle: u64) -> Self {
        self.vanishing_while_waiting.insert(handle);
        self
    }

    fn fail_rename_of(mut self, handle: u64) -> Self {
        self.fail_rename_of.insert(handle);
        self
    }

    fn fail_unlink_of(mut self, handle: u64) -> Self {
        self.fail_unlink_of.insert(handle);
        self
    }

    fn fail_sync_at(mut self, nth: usize) -> Self {
        self.fail_sync_at = Some(nth);
        self
    }

    fn replaced_after_first_look(mut self, handle: u64, by: u64) -> Self {
        self.replaced_by.insert(handle, by);
        self
    }

    fn renames(&self) -> Vec<(u64, OsString)> {
        self.events.lock().unwrap().renames.clone()
    }

    fn name_of(&self, handle: u64, original: &OsStr) -> OsString {
        self.renamed
            .lock()
            .unwrap()
            .get(&handle)
            .cloned()
            .unwrap_or_else(|| original.to_os_string())
    }

    /// The mount ID of a parent directory opened by path.
    fn parent_mount(mut self, path: PathBuf, mount_id: u64) -> Self {
        self.parent_mounts.insert(path, mount_id);
        self
    }

    fn add_node(mut self, handle: u64, node: FakeNode) -> Self {
        self.nodes.insert(handle, node);
        self
    }

    /// Hard-link count for a node handle (default 1).
    fn link_count(mut self, handle: u64, count: u64) -> Self {
        self.link_counts.insert(handle, count);
        self
    }

    /// Byte length of the real temp file handed to the shredder (default 0).
    #[cfg_attr(not(feature = "disposable-tests"), allow(dead_code))]
    fn regular_file_size(mut self, size: u64) -> Self {
        self.regular_file_size = Some(size);
        self
    }

    /// Media type the fake classifier reports for a path (default Unknown).
    fn media(mut self, path: PathBuf, media: MediaType) -> Self {
        self.media_by_path.insert(path, media);
        self
    }

    fn classify_error(mut self) -> Self {
        self.classify_error = true;
        self
    }

    fn classifier(&self) -> impl Fn(&Path) -> Result<MediaType, ShredError> {
        let classify_calls = Arc::clone(&self.classify_calls);
        let media = self.media_by_path.clone();
        let classify_error = self.classify_error;
        move |path: &Path| {
            classify_calls.fetch_add(1, Ordering::SeqCst);
            if classify_error {
                return Err(ShredError::ValidationFailed(format!(
                    "injected classifier failure at {}",
                    path.display()
                )));
            }
            Ok(media.get(path).copied().unwrap_or(MediaType::Unknown))
        }
    }

    fn classify_calls(&self) -> usize {
        self.classify_calls.load(Ordering::SeqCst)
    }

    fn fail_directory(mut self, handle: u64) -> Self {
        self.fail_enumerate.insert(handle);
        self
    }

    fn fail_open(mut self, handle: u64) -> Self {
        self.fail_open.insert(handle);
        self
    }

    fn block_removal(mut self, handle: u64) -> Self {
        self.blocked_removal.insert(handle);
        self
    }

    /// An entry that starts read-only for its owner.
    fn read_only(mut self, handle: u64) -> Self {
        self.read_only.insert(handle);
        self
    }

    /// An entry whose read-only state cannot be changed (foreign owner,
    /// immutable flag or denied access).
    fn changed_before_clearing(mut self, handle: u64) -> Self {
        self.changed_before_clearing.insert(handle);
        self
    }

    fn refuse_read_only(mut self, handle: u64) -> Self {
        self.refuse_read_only.insert(handle);
        self
    }

    /// The entry is listed but gone when it is inspected.
    fn vanish(mut self, handle: u64) -> Self {
        self.vanished.insert(handle);
        self
    }

    fn fail_rename(mut self) -> Self {
        self.fail_rename = true;
        self
    }

    fn fail_unlink(mut self) -> Self {
        self.fail_unlink = true;
        self
    }

    fn fail_rollback(mut self) -> Self {
        self.fail_rollback = true;
        self
    }

    fn fail_sync(mut self) -> Self {
        self.fail_sync = true;
        self
    }

    fn unstable_ids(mut self) -> Self {
        self.unstable_ids = true;
        self
    }

    /// The removal is accepted but cannot be shown to be gone; the name is
    /// actually gone.
    fn unconfirmed_removal(mut self) -> Self {
        self.unconfirmed = true;
        self
    }

    /// The removal is accepted but cannot be shown to be gone; the entry is
    /// still there when its folder is removed next.
    fn unconfirmed_removal_keeps_name(mut self) -> Self {
        self.unconfirmed = true;
        self.unconfirmed_present = true;
        self
    }

    fn expectation(mut self, reason: RecoverableReason) -> Self {
        self.expectation = Some(reason);
        self
    }

    fn reparse_file(mut self, handle: u64) -> Self {
        self.reparse.insert(handle);
        self
    }

    fn folder_streams(mut self, reason: RecoverableReason) -> Self {
        self.folder_streams = Some(reason);
        self
    }

    fn record(&self, event: &str) {
        let mut events = self.events.lock().unwrap();
        if let Some((target, nth)) = &self.cancel_on_nth_event {
            if target == event
                && events.calls.iter().filter(|call| *call == event).count() + 1 == *nth
            {
                if let Some(token) = &self.cancel_token {
                    token.cancel();
                }
            }
        }
        events.calls.push(event.to_string());
    }

    fn get_node(&self, handle: &NodeHandle) -> Result<&FakeNode, ShredError> {
        self.nodes.get(&handle.id()).ok_or_else(|| {
            ShredError::ValidationFailed(format!("unknown fake node {}", handle.id()))
        })
    }

    fn events(&self) -> Arc<Mutex<FakeEvents>> {
        Arc::clone(&self.events)
    }

    fn count(&self, event: &str) -> usize {
        let events = self.events.lock().unwrap();
        events.calls.iter().filter(|call| *call == event).count()
    }

    /// Whether the entry started read-only and has not been made writable.
    fn still_read_only(&self, handle: u64) -> bool {
        self.read_only.contains(&handle)
            && !self.cleared_read_only.lock().unwrap().contains(&handle)
    }

    fn parent_path(&self, handle: u64) -> Option<PathBuf> {
        let index = handle.checked_sub(FIRST_PARENT_HANDLE)?;
        self.parents.lock().unwrap().get(index as usize).cloned()
    }
}

fn not_found() -> ShredError {
    ShredError::refused(FailureReason::NotFound, "no such fake entry")
}

impl SecureTreeIo for FakeIo {
    fn open_dir_nofollow(&self, path: &Path) -> Result<DirHandle, ShredError> {
        self.record(&format!("open_dir:{}", path.display()));
        if let Some(&reason) = self.fail_open_dir.get(path) {
            return Err(ShredError::refused(reason, "injected folder failure"));
        }
        // A filesystem root has no containing directory: opening it yields
        // the fixture node itself.
        if path.parent().is_none() {
            if let Some(&handle) = self.roots.get(path) {
                self.found
                    .lock()
                    .unwrap()
                    .insert(handle, path.to_path_buf());
                return Ok(DirHandle::new(handle));
            }
        }
        let mut parents = self.parents.lock().unwrap();
        parents.push(path.to_path_buf());
        Ok(DirHandle::new(
            FIRST_PARENT_HANDLE + parents.len() as u64 - 1,
        ))
    }

    fn ancestors(&self, dir: &DirHandle) -> Result<Vec<NodeIdentity>, ShredError> {
        match self
            .parent_path(dir.id())
            .and_then(|path| self.passed.get(&path))
        {
            Some(passed) => Ok(passed.clone()),
            None => Ok(vec![self.identity(&dir.as_node())?]),
        }
    }

    fn reported_path(&self, node: &NodeHandle) -> Result<PathBuf, ShredError> {
        if self.fail_reported_path.contains(&node.id()) {
            return Err(ShredError::refused(
                FailureReason::Io,
                "injected path failure",
            ));
        }
        self.reported
            .get(&node.id())
            .cloned()
            .or_else(|| self.found.lock().unwrap().get(&node.id()).cloned())
            .ok_or_else(not_found)
    }

    fn enumerate(&self, dir: &DirHandle) -> Result<Vec<ChildName>, ShredError> {
        self.record("enumerate");
        if self.fail_enumerate.contains(&dir.id()) {
            return Err(ShredError::ValidationFailed(
                "injected unreadable directory".to_string(),
            ));
        }
        self.get_node(&dir.as_node()).map(|node| {
            node.children
                .iter()
                .map(|(name, _)| ChildName::new(name.clone()))
                .collect()
        })
    }

    fn inspect(&self, parent: &DirHandle, name: &OsStr) -> Result<NodeHandle, ShredError> {
        self.record("inspect");
        let handle = match self.parent_path(parent.id()) {
            Some(path) => self.roots.get(&path.join(name)).copied(),
            None => self
                .get_node(&parent.as_node())?
                .children
                .iter()
                .find(|(child_name, handle)| self.name_of(*handle, child_name) == name)
                .map(|(_, handle)| *handle),
        }
        .map(|handle| {
            let again = !self.looked_at.lock().unwrap().insert(handle);
            if again && self.vanishing_while_waiting.contains(&handle) {
                self.removed.lock().unwrap().insert(handle);
            }
            match self.replaced_by.get(&handle) {
                Some(&by) if again => by,
                _ => handle,
            }
        })
        .filter(|handle| !self.vanished.contains(handle))
        .filter(|handle| !self.removed.lock().unwrap().contains(handle))
        .ok_or_else(not_found)?;
        let mut events = self.events.lock().unwrap();
        events.open_handles.insert(handle);
        events.most_open_handles = events.most_open_handles.max(events.open_handles.len());
        let folder = self
            .parent_path(parent.id())
            .or_else(|| self.found.lock().unwrap().get(&parent.id()).cloned())
            .unwrap_or_default();
        self.found.lock().unwrap().insert(handle, folder.join(name));
        Ok(NodeHandle::new(handle))
    }

    fn open_directory(&self, node: &NodeHandle) -> Result<DirHandle, ShredError> {
        Ok(node.as_dir())
    }

    fn identity(&self, node: &NodeHandle) -> Result<NodeIdentity, ShredError> {
        self.record("identity");
        if let Some(path) = self.parent_path(node.id()) {
            let id = self
                .parent_ids
                .get(&path)
                .copied()
                .unwrap_or_else(|| u128::from(node.id()));
            // A parent sits on the same volume as the items selected in it,
            // unless the fixture reports another volume.
            if let Some(&mount_id) = self.parent_mounts.get(&path) {
                return Ok(NodeIdentity::directory(id, mount_id));
            }
            let mount_id = self
                .roots
                .iter()
                .find(|(root, _)| root.parent() == Some(path.as_path()))
                .map_or(1, |(_, handle)| self.nodes[handle].identity.mount_id());
            return Ok(NodeIdentity::directory(id, mount_id));
        }
        Ok(self.get_node(node)?.identity)
    }

    fn link_count(&self, node: &NodeHandle) -> Result<u64, ShredError> {
        self.record("link_count");
        Ok(self.link_counts.get(&node.id()).copied().unwrap_or(1))
    }

    fn check_removable(&self, _parent: &DirHandle, node: &NodeHandle) -> Result<(), ShredError> {
        self.record("check_removable");
        if self.blocked_removal.contains(&node.id()) {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "injected removal block",
            ));
        }
        Ok(())
    }

    fn clear_read_only(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        self.record("clear_read_only");
        if self.changed_before_clearing.contains(&node.id()) {
            return Err(ShredError::refused(FailureReason::Changed, "injected swap"));
        }
        if self.refuse_read_only.contains(&node.id()) {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "injected read-only refusal",
            ));
        }
        if !self.read_only.contains(&node.id()) {
            return Ok(false);
        }
        Ok(self.cleared_read_only.lock().unwrap().insert(node.id()))
    }

    fn restore_read_only(&self, node: &NodeHandle) -> Result<(), ShredError> {
        self.record("restore_read_only");
        self.cleared_read_only.lock().unwrap().remove(&node.id());
        Ok(())
    }

    fn has_stable_ids(&self, _dir: &DirHandle) -> Result<bool, ShredError> {
        Ok(!self.unstable_ids)
    }

    fn volume_expectation(&self, dir: &DirHandle) -> Option<RecoverableReason> {
        self.volume_asked.lock().unwrap().push(dir.id());
        self.expectation
    }

    fn overwrite_folder_streams(
        &self,
        _dir: &DirHandle,
        _policy: DeletionPolicy,
    ) -> Result<Option<RecoverableReason>, ShredError> {
        self.record("folder_streams");
        Ok(self.folder_streams)
    }

    fn read_only(&self, node: &NodeHandle) -> Result<File, ShredError> {
        self.record("read_only");
        let fake = |error| ShredError::from_io_error(PathBuf::from("fake"), error);
        if self.unreadable_while_waiting.contains(&node.id())
            && self.renamed.lock().unwrap().contains_key(&node.id())
        {
            return Err(not_found());
        }
        let mut content = self.content.lock().unwrap();
        let file = match content.entry(node.id()) {
            Entry::Occupied(file) => file.into_mut(),
            Entry::Vacant(slot) => slot.insert(tempfile::tempfile().map_err(fake)?),
        };
        file.try_clone().map_err(fake)
    }

    fn is_reparse_file(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        Ok(self.reparse.contains(&node.id()))
    }

    fn open_regular_for_shred(&self, node: &NodeHandle) -> Result<File, ShredError> {
        self.record("open_regular");
        if self.fail_open.contains(&node.id()) {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "injected open failure",
            ));
        }
        if self.still_read_only(node.id()) {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "the read-only file cannot be opened for writing",
            ));
        }
        if self.get_node(node)?.kind != NodeKind::RegularFile {
            return Err(ShredError::ValidationFailed(
                "fake adapter opened a non-regular node".to_string(),
            ));
        }
        let file = tempfile::tempfile()
            .map_err(|error| ShredError::from_io_error(PathBuf::from("fake"), error))?;
        if let Some(size) = self.regular_file_size {
            file.set_len(size)
                .map_err(|error| ShredError::from_io_error(PathBuf::from("fake"), error))?;
        }
        Ok(file)
    }

    fn rename_noreplace(
        &self,
        _parent: &DirHandle,
        node: &NodeHandle,
        new_name: &OsStr,
    ) -> Result<RenamedNode, ShredError> {
        self.record("rename");
        let mut events = self.events.lock().unwrap();
        events.rename_calls += 1;
        if self.fail_rename
            || self.fail_rename_of.contains(&node.id())
            || (self.fail_rollback && events.rename_calls > 1)
        {
            return Err(ShredError::ValidationFailed(
                "injected rename failure".to_string(),
            ));
        }
        events.renames.push((node.id(), new_name.to_os_string()));
        // The rename comes after the file waited for the rest of its folder.
        if self.written_while_waiting.contains(&node.id()) {
            if let Some(file) = self.content.lock().unwrap().get_mut(&node.id()) {
                file.write_all(b"new content").expect("write the fake file");
            }
        }
        self.renamed
            .lock()
            .unwrap()
            .insert(node.id(), new_name.to_os_string());
        Ok(RenamedNode::new())
    }

    fn unlink_leaf(&self, _parent: &DirHandle, node: &NodeHandle) -> Result<Removal, ShredError> {
        self.record("unlink");
        if self.fail_unlink || self.fail_unlink_of.contains(&node.id()) {
            return Err(ShredError::ValidationFailed(
                "injected deletion failure".to_string(),
            ));
        }
        if !self.unconfirmed_present {
            self.removed.lock().unwrap().insert(node.id());
        }
        Ok(if self.unconfirmed {
            Removal::Unconfirmed
        } else {
            Removal::Confirmed
        })
    }

    fn remove_empty_dir(
        &self,
        _parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<Removal, ShredError> {
        self.record("remove_dir");
        if self.still_read_only(node.id()) {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "the read-only folder cannot be removed",
            ));
        }
        let children = self.get_node(node)?.children.clone();
        let leftovers = children.iter().any(|(_, handle)| {
            !self.vanished.contains(handle) && !self.removed.lock().unwrap().contains(handle)
        });
        if leftovers {
            return Err(ShredError::refused(
                FailureReason::FolderNotEmpty,
                "injected folder not empty",
            ));
        }
        self.removed.lock().unwrap().insert(node.id());
        Ok(Removal::Confirmed)
    }

    fn sync_parent(&self, _parent: &DirHandle) -> Result<(), ShredError> {
        self.record("sync");
        if self.fail_sync || self.fail_sync_at == Some(self.count("sync")) {
            return Err(ShredError::ValidationFailed(
                "injected parent sync failure".to_string(),
            ));
        }
        Ok(())
    }

    fn close(&self, node: &NodeHandle) {
        self.events.lock().unwrap().open_handles.remove(&node.id());
    }
}

/// Outcome a fake shredder reports for one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FakeShredOutcome {
    /// Completed overwrite with a passed write check (clean removal).
    Completed,
    /// Completed overwrite with a failed final write check: removal still
    /// proceeds, but the root must never be a clean Destroyed.
    CompletedCheckFailed,
    /// Partial overwrite after a real post-write I/O error: cleanup still
    /// proceeds and the original issue remains visible.
    PartialPostWriteError,
    /// Zero-length vacuous completion or Off write check: nothing to report.
    CompletedNoCheck,
    /// Overwrite that stopped before any byte was written (NotStarted
    /// semantics): the target stays intact and must not be renamed.
    NotStarted,
}

struct FakeShredder {
    calls: Arc<Mutex<Vec<FileShredRequest>>>,
    outcomes: Mutex<VecDeque<FakeShredOutcome>>,
    recoverable: Option<RecoverableReason>,
}

impl FakeShredder {
    fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            outcomes: Mutex::new(VecDeque::new()),
            recoverable: None,
        }
    }

    /// Every file answered with `outcome` (queue is consumed per call and
    /// defaults to `Completed` once exhausted).
    fn outcome(self, outcome: FakeShredOutcome) -> Self {
        self.outcomes.lock().unwrap().push_back(outcome);
        self
    }

    fn outcomes(self, outcomes: Vec<FakeShredOutcome>) -> Self {
        self.outcomes.lock().unwrap().extend(outcomes);
        self
    }

    /// Why every file's storage cannot be overwritten in place.
    fn storage(mut self, reason: RecoverableReason) -> Self {
        self.recoverable = Some(reason);
        self
    }

    fn next_outcome(&self) -> FakeShredOutcome {
        self.outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(FakeShredOutcome::Completed)
    }
}

impl OpenFileShredder for FakeShredder {
    fn shred_open_file(
        &self,
        _opened: OpenedForWrite,
        _identity: NodeIdentity,
        request: &FileShredRequest,
    ) -> Result<FileShredResult, ShredError> {
        self.calls.lock().unwrap().push(request.clone());
        let path = request.diagnostic_path().to_path_buf();
        match self.next_outcome() {
            FakeShredOutcome::Completed => Ok(FileShredResult {
                overwrite_state: OverwriteState::Completed,
                write_check_status: WriteCheckOutcome::Passed,
                bytes_shredded: 7,
                issues: Vec::new(),
                recoverable: self.recoverable,
            }),
            FakeShredOutcome::CompletedCheckFailed => Ok(FileShredResult {
                overwrite_state: OverwriteState::Completed,
                write_check_status: WriteCheckOutcome::Failed,
                bytes_shredded: 7,
                issues: vec![ShredError::WriteCheckFailed { path }],
                recoverable: self.recoverable,
            }),
            FakeShredOutcome::PartialPostWriteError => Ok(FileShredResult {
                overwrite_state: OverwriteState::Partial,
                write_check_status: WriteCheckOutcome::NotRun,
                bytes_shredded: 7,
                issues: vec![ShredError::IoError {
                    path,
                    kind: "injected_post_write".to_string(),
                    message: "injected post-write failure".to_string(),
                }],
                recoverable: self.recoverable,
            }),
            FakeShredOutcome::CompletedNoCheck => Ok(FileShredResult {
                overwrite_state: OverwriteState::Completed,
                write_check_status: WriteCheckOutcome::NotRun,
                bytes_shredded: 0,
                issues: Vec::new(),
                recoverable: self.recoverable,
            }),
            FakeShredOutcome::NotStarted => Ok(FileShredResult {
                overwrite_state: OverwriteState::NotStarted,
                write_check_status: WriteCheckOutcome::NotRun,
                bytes_shredded: 0,
                issues: vec![ShredError::refused(
                    FailureReason::PermissionDenied,
                    "injected not started",
                )],
                recoverable: self.recoverable,
            }),
        }
    }
}

/// An already open file, as the planner hands it to the shredder.
#[cfg(feature = "disposable-tests")]
fn opened(file: File) -> OpenedForWrite {
    let inspected = file.try_clone().expect("second handle");
    open_for_overwrite(&inspected, || Ok::<_, std::io::Error>(file), |error| error)
        .expect("record before write")
}

fn home_child(name: &str) -> PathBuf {
    std::env::home_dir().expect("home directory").join(name)
}

/// A temporary directory under the real home directory, removed on drop.
#[cfg(feature = "disposable-tests")]
struct TempHomeDir(PathBuf);

#[cfg(feature = "disposable-tests")]
impl TempHomeDir {
    fn new(label: &str) -> Self {
        let home = std::env::home_dir().expect("home directory");
        let unique = format!(
            ".knockknock-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        );
        let path = home.join(unique);
        std::fs::create_dir(&path).expect("create home fixture");
        TempHomeDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(feature = "disposable-tests")]
impl Drop for TempHomeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn root_request(id: &str, path: &Path, kind: TargetKind) -> ExecuteRootRequest {
    ExecuteRootRequest {
        target_id: id.to_string(),
        path: path.to_string_lossy().into_owned(),
        kind,
    }
}

fn regular(identity: u128) -> FakeNode {
    FakeNode {
        identity: NodeIdentity::regular(identity, 1),
        kind: NodeKind::RegularFile,
        children: Vec::new(),
    }
}

/// Regular file on an explicit mount id, for multi-volume fixtures (M7).
fn regular_on(identity: u128, mount_id: u64) -> FakeNode {
    FakeNode {
        identity: NodeIdentity::regular(identity, mount_id),
        kind: NodeKind::RegularFile,
        children: Vec::new(),
    }
}

fn directory(identity: u128, children: Vec<(u64, &str)>) -> FakeNode {
    FakeNode {
        identity: NodeIdentity::directory(identity, 1),
        kind: NodeKind::Directory,
        children: children
            .into_iter()
            .map(|(handle, name)| (OsString::from(name), handle))
            .collect(),
    }
}

/// Directory on an explicit mount id, for multi-volume fixtures (M7).
fn directory_on(identity: u128, mount_id: u64, children: Vec<(u64, &str)>) -> FakeNode {
    FakeNode {
        identity: NodeIdentity::directory(identity, mount_id),
        kind: NodeKind::Directory,
        children: children
            .into_iter()
            .map(|(handle, name)| (OsString::from(name), handle))
            .collect(),
    }
}

fn run(
    request: ExecuteRootsRequest,
    io: &dyn SecureTreeIo,
    shredder: &dyn OpenFileShredder,
) -> BatchRootResult {
    let progress = NoopProgressReporter;
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));
    let classify = |_path: &Path| -> Result<MediaType, ShredError> { Ok(MediaType::Unknown) };
    run_full(
        request,
        DeletionPolicy::default(),
        io,
        shredder,
        &journal,
        &progress,
        &CancellationToken::new(),
        &classify,
    )
}

/// Run a batch with the Legacy 3-pass policy (HDD-only, M7) and the given
/// classifier.
fn run_legacy(
    request: ExecuteRootsRequest,
    io: &dyn SecureTreeIo,
    shredder: &dyn OpenFileShredder,
    classify: &dyn Fn(&Path) -> Result<MediaType, ShredError>,
) -> BatchRootResult {
    let progress = NoopProgressReporter;
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));
    run_full(
        request,
        DeletionPolicy {
            method: DeletionMethod::LegacyThreePass,
            write_check: WriteCheck::Off,
        },
        io,
        shredder,
        &journal,
        &progress,
        &CancellationToken::new(),
        classify,
    )
}

fn run_with_journal(
    request: ExecuteRootsRequest,
    io: &dyn SecureTreeIo,
    shredder: &dyn OpenFileShredder,
    journal: &JournalStore,
) -> BatchRootResult {
    let progress = NoopProgressReporter;
    let classify = |_path: &Path| -> Result<MediaType, ShredError> { Ok(MediaType::Unknown) };
    run_full(
        request,
        DeletionPolicy::default(),
        io,
        shredder,
        journal,
        &progress,
        &CancellationToken::new(),
        &classify,
    )
}

/// Classifier for tests that do not care about the media type.
fn automatic_classifier() -> impl Fn(&Path) -> Result<MediaType, ShredError> {
    |_path: &Path| Ok(MediaType::Unknown)
}

/// Test harness wrapper over `execute_roots`; grew with the M7
/// `classify_media` callback.
#[allow(clippy::too_many_arguments)]
fn run_full(
    request: ExecuteRootsRequest,
    policy: DeletionPolicy,
    io: &dyn SecureTreeIo,
    shredder: &dyn OpenFileShredder,
    journal: &JournalStore,
    progress: &dyn ProgressReporter,
    cancel: &CancellationToken,
    classify: &dyn Fn(&Path) -> Result<MediaType, ShredError>,
) -> BatchRootResult {
    let protection = Protection {
        locations: ProtectedLocations::default(),
        protect_system_files: true,
    };
    execute_roots(
        request,
        policy,
        &protection,
        io,
        shredder,
        journal,
        progress,
        cancel,
        classify,
    )
}

struct FailingJournalIo {
    fail_write: bool,
    fail_sync: bool,
}

impl FailingJournalIo {
    fn write() -> Self {
        Self {
            fail_write: true,
            fail_sync: false,
        }
    }

    fn sync() -> Self {
        Self {
            fail_write: false,
            fail_sync: true,
        }
    }
}

impl JournalIo for FailingJournalIo {
    fn read(&self, _path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn write_temp(&self, _path: &Path, _contents: &[u8]) -> std::io::Result<PathBuf> {
        if self.fail_write {
            Err(std::io::Error::other("injected journal write failure"))
        } else {
            Ok(PathBuf::from("journal.tmp"))
        }
    }

    fn sync(&self, _path: &Path) -> std::io::Result<()> {
        if self.fail_sync {
            return Err(std::io::Error::other("injected journal sync failure"));
        }
        Ok(())
    }

    fn atomic_replace(&self, _temporary: &Path, _destination: &Path) -> std::io::Result<()> {
        Ok(())
    }

    fn delete(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct ClearFailState {
    current: Option<Vec<u8>>,
    temporary: Option<Vec<u8>>,
    syncs: usize,
    fail_sync_at: Option<usize>,
}

struct ClearFailJournalIo {
    state: Arc<Mutex<ClearFailState>>,
}

impl JournalIo for ClearFailJournalIo {
    fn read(&self, _path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.state.lock().unwrap().current.clone())
    }

    fn write_temp(&self, _path: &Path, contents: &[u8]) -> std::io::Result<PathBuf> {
        self.state.lock().unwrap().temporary = Some(contents.to_vec());
        Ok(PathBuf::from("journal.tmp"))
    }

    fn sync(&self, _path: &Path) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.syncs += 1;
        if state.fail_sync_at == Some(state.syncs) {
            return Err(std::io::Error::other("injected journal clear sync failure"));
        }
        Ok(())
    }

    fn atomic_replace(&self, _temporary: &Path, _destination: &Path) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.current = state.temporary.take();
        Ok(())
    }

    fn delete(&self, _path: &Path) -> std::io::Result<()> {
        self.state.lock().unwrap().temporary = None;
        Ok(())
    }
}

/// Journal IO that records every operation it performs while tracking the
/// journal contents like the real store, so tests can prove the append →
/// ... → clear lifecycle without depending on journal internals.
struct RecordingJournalState {
    ops: Vec<String>,
    current: Option<Vec<u8>>,
    temporary: Option<Vec<u8>>,
}

struct RecordingJournalIo {
    state: Arc<Mutex<RecordingJournalState>>,
}

impl RecordingJournalIo {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RecordingJournalState {
                ops: Vec::new(),
                current: None,
                temporary: None,
            })),
        }
    }

    fn ops(&self) -> Vec<String> {
        self.state.lock().unwrap().ops.clone()
    }
}

impl JournalIo for RecordingJournalIo {
    fn read(&self, _path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.state.lock().unwrap().current.clone())
    }

    fn write_temp(&self, _path: &Path, contents: &[u8]) -> std::io::Result<PathBuf> {
        let mut state = self.state.lock().unwrap();
        state.ops.push("write_temp".to_string());
        state.temporary = Some(contents.to_vec());
        Ok(PathBuf::from("journal.tmp"))
    }

    fn sync(&self, _path: &Path) -> std::io::Result<()> {
        self.state.lock().unwrap().ops.push("sync".to_string());
        Ok(())
    }

    fn atomic_replace(&self, _temporary: &Path, _destination: &Path) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.ops.push("atomic_replace".to_string());
        state.current = state.temporary.take();
        Ok(())
    }

    fn delete(&self, _path: &Path) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.ops.push("delete".to_string());
        state.temporary = None;
        Ok(())
    }
}

/// Progress reporter that records every call, for pass-local progress
/// invariant assertions (M5/D8).
#[derive(Default)]
struct RecordingProgress {
    file_starts: Mutex<Vec<u64>>,
    pass_starts: Mutex<Vec<(u32, u32)>>,
    pass_completes: Mutex<Vec<(u32, u32)>>,
    progress_events: Mutex<Vec<(u64, u64)>>,
    /// (path, bytes_written, passes_completed, total_passes)
    file_completes: Mutex<Vec<(PathBuf, u64, u32, u32)>>,
    results: Mutex<Vec<FileResult>>,
    warnings: Mutex<Vec<String>>,
}

type FileResult = (
    PathBuf,
    FileOutcome,
    Option<RecoverableReason>,
    Option<FailureReason>,
);

impl ProgressReporter for RecordingProgress {
    fn on_file_start(&self, _path: &Path, file_size: u64) {
        self.file_starts.lock().unwrap().push(file_size);
    }

    fn on_pass_start(&self, pass: u32, total_passes: u32) {
        self.pass_starts.lock().unwrap().push((pass, total_passes));
    }

    fn on_progress(&self, bytes_written: u64, total: u64) {
        self.progress_events
            .lock()
            .unwrap()
            .push((bytes_written, total));
    }

    fn on_pass_complete(&self, pass: u32, total_passes: u32) {
        self.pass_completes
            .lock()
            .unwrap()
            .push((pass, total_passes));
    }

    fn on_file_complete(&self, path: &Path, result: &ShredResult, total_passes: u32) {
        self.file_completes.lock().unwrap().push((
            path.to_path_buf(),
            result.bytes_written,
            result.passes_completed,
            total_passes,
        ));
    }

    fn on_error(&self, _path: &Path, _error: &ShredError) {}

    fn on_warning(&self, _path: &Path, message: &str) {
        self.warnings.lock().unwrap().push(message.to_string());
    }

    fn on_file_result(
        &self,
        path: &Path,
        outcome: FileOutcome,
        recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    ) {
        self.results
            .lock()
            .unwrap()
            .push((path.to_path_buf(), outcome, recoverable, failure));
    }
}

fn link(identity: u128) -> FakeNode {
    FakeNode {
        identity: NodeIdentity::link(identity, 1),
        kind: NodeKind::Link,
        children: Vec::new(),
    }
}

fn request(roots: &[(&Path, TargetKind)]) -> ExecuteRootsRequest {
    ExecuteRootsRequest {
        roots: roots
            .iter()
            .enumerate()
            .map(|(index, (path, kind))| root_request(&format!("root-{index}"), path, *kind))
            .collect(),
    }
}

/// Run with a recording reporter, an in-memory journal and a live cancel token.
fn run_recorded(
    request: ExecuteRootsRequest,
    io: &FakeIo,
    shredder: &FakeShredder,
    cancel: &CancellationToken,
) -> (BatchRootResult, RecordingProgress, RecordingJournalIo) {
    let progress = RecordingProgress::default();
    let journal_io = RecordingJournalIo::new();
    let journal = JournalStore::with_io(
        PathBuf::from("journal.json"),
        Arc::new(RecordingJournalIo {
            state: Arc::clone(&journal_io.state),
        }),
    );
    let result = run_full(
        request,
        DeletionPolicy::default(),
        io,
        shredder,
        &journal,
        &progress,
        cancel,
        &automatic_classifier(),
    );
    (result, progress, journal_io)
}

fn reasons(root: &RootResultDto) -> Vec<(RecoverableReason, u64)> {
    root.recoverable_reasons
        .iter()
        .map(|&ReasonCountDto { reason, count }| (reason, count))
        .collect()
}

fn failed(root: &RootResultDto) -> Vec<(PathBuf, FailureReason, bool)> {
    root.failures
        .iter()
        .map(|failure| {
            (
                PathBuf::from(&failure.path),
                failure.reason,
                failure.content_overwritten,
            )
        })
        .collect()
}

#[test]
fn rejects_unsafe_roots_before_opening_or_mutation() {
    let io = FakeIo::new();
    let shredder = FakeShredder::new();

    let root_path = if cfg!(windows) {
        Path::new(r"C:\")
    } else {
        Path::new("/")
    };
    let result = run(
        request(&[
            (Path::new("relative"), TargetKind::Directory),
            (root_path, TargetKind::Directory),
            (Path::new("/a/../b"), TargetKind::Directory),
        ]),
        &io,
        &shredder,
    );

    assert!(result
        .roots
        .iter()
        .all(|root| root.status == RootStatus::Failed && root.failures.len() == 1));
    assert_eq!(
        result.roots[0].failures[0].reason,
        FailureReason::InvalidPath
    );
    assert_eq!(
        result.roots[1].failures[0].reason,
        FailureReason::ProtectedMountRoot
    );
    assert_eq!(
        result.roots[2].failures[0].reason,
        FailureReason::InvalidPath
    );
    assert!(io.events().lock().unwrap().calls.is_empty());
}

#[test]
fn accepts_a_root_outside_home() {
    let root = if cfg!(windows) {
        PathBuf::from(r"C:\definitely\outside\home\file")
    } else {
        PathBuf::from("/definitely/outside/home/file")
    };
    let io = FakeIo::new().root(root.clone(), 1, regular(1));

    let result = run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert!(result.roots[0].root_removed);
    assert_eq!(io.count("unlink"), 1);
}

#[test]
fn one_failing_root_does_not_stop_the_others() {
    let missing = home_child("walk-missing");
    let unreadable = home_child("walk-unreadable");
    let good = home_child("walk-good");
    let io = FakeIo::new()
        .root(unreadable.clone(), 3, directory(3, vec![]))
        .fail_directory(3)
        .root(good.clone(), 1, directory(1, vec![(2, "file")]))
        .add_node(2, regular(2));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[
            (&missing, TargetKind::Directory),
            (&unreadable, TargetKind::Directory),
            (&good, TargetKind::Directory),
        ]),
        &io,
        &shredder,
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(missing, FailureReason::NotFound, false)]
    );
    assert_eq!(result.roots[1].status, RootStatus::Failed);
    assert_eq!(result.roots[2].status, RootStatus::Overwritten);
    assert!(result.roots[2].root_removed);
    assert_eq!(result.roots[2].files_overwritten, 1);
    assert_eq!(result.roots[2].directories_removed, 1);
    assert!(!result.run_id.is_empty());
}

#[test]
fn mixed_batch_deletes_everything_deletable_and_lists_the_rest() {
    let root = home_child("walk-mixed");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(
                1,
                vec![
                    (2, "normal"),
                    (3, "gone"),
                    (4, "read-only"),
                    (5, "linked"),
                    (6, "blocked"),
                    (7, "pipe"),
                    (8, "mounted"),
                    (9, "shortcut"),
                    (10, "last"),
                ],
            ),
        )
        .add_node(2, regular(2))
        .add_node(3, regular(3))
        .vanish(3)
        .add_node(4, regular(4))
        .fail_open(4)
        .add_node(5, regular(5))
        .link_count(5, 2)
        .add_node(6, regular(6))
        .block_removal(6)
        .add_node(
            7,
            FakeNode {
                identity: NodeIdentity::special(7, 1),
                kind: NodeKind::Special,
                children: Vec::new(),
            },
        )
        .add_node(8, directory_on(8, 2, vec![]))
        .add_node(9, link(9))
        .add_node(10, regular(10));
    let shredder = FakeShredder::new();

    let (result, progress, _) = run_recorded(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &shredder,
        &CancellationToken::new(),
    );

    let result = &result.roots[0];
    assert_eq!(result.status, RootStatus::Failed);
    assert!(!result.root_removed);
    assert_eq!(result.files_overwritten, 2);
    assert_eq!(result.links_removed, 1);
    assert_eq!(result.files_failed, 3);
    assert_eq!(
        failed(result),
        vec![
            (root.join("gone"), FailureReason::NotFound, false),
            (
                root.join("read-only"),
                FailureReason::PermissionDenied,
                false
            ),
            (root.join("linked"), FailureReason::HardLink, false),
            (root.join("blocked"), FailureReason::PermissionDenied, false),
            (root.join("pipe"), FailureReason::SpecialFile, false),
            (root.join("mounted"), FailureReason::OtherMount, false),
        ]
    );
    // The blocked file is refused before it is opened for writing, and the
    // folder with leftovers is neither removed nor listed itself.
    assert_eq!(io.count("open_regular"), 3);
    assert_eq!(io.count("remove_dir"), 0);
    assert_eq!(progress.results.lock().unwrap().len(), 5);
}

#[test]
fn a_vanished_file_does_not_keep_its_folder() {
    let root = home_child("walk-vanished");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "gone"), (3, "file")]),
        )
        .add_node(2, regular(2))
        .vanish(2)
        .add_node(3, regular(3));

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    assert!(result.roots[0].root_removed);
    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.join("gone"), FailureReason::NotFound, false)]
    );
}

#[test]
fn nested_roots_run_descendants_first_and_report_in_request_order() {
    let outer = home_child("walk-outer");
    let inner = outer.join("inner");
    let io = FakeIo::new()
        .root(
            outer.clone(),
            1,
            directory(1, vec![(2, "inner"), (3, "file")]),
        )
        .root(inner.clone(), 2, regular(2))
        // The nested root is left behind, as if its removal had failed.
        .block_removal(2)
        .add_node(3, regular(3));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[(&outer, TargetKind::Directory), (&inner, TargetKind::File)]),
        &io,
        &shredder,
    );

    assert_eq!(result.roots[0].target_id, "root-0");
    // The ancestor skips the handled root, takes over its status and adds no
    // failure of its own.
    assert_eq!(result.roots[0].status, RootStatus::Failed);
    assert!(result.roots[0].failures.is_empty());
    assert!(!result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_overwritten, 1);
    assert_eq!(result.roots[1].status, RootStatus::Failed);
    let shredded: Vec<PathBuf> = shredder
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|call| call.diagnostic_path().to_path_buf())
        .collect();
    assert_eq!(shredded, vec![outer.join("file")]);
    assert_eq!(io.count("check_removable"), 2);
}

#[test]
fn a_refused_nested_link_is_removed_by_its_folder_like_other_content() {
    let outer = home_child("walk-nested-link");
    let inner = outer.join("link");
    let io = FakeIo::new()
        .root(
            outer.clone(),
            1,
            directory(1, vec![(2, "link"), (3, "file")]),
        )
        .root(inner.clone(), 2, link(2))
        .add_node(3, regular(3));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[(&outer, TargetKind::Directory), (&inner, TargetKind::File)]),
        &io,
        &shredder,
    );

    assert_eq!(
        failed(&result.roots[1]),
        vec![(inner, FailureReason::Link, false)]
    );
    assert!(
        result.roots[0].failures.is_empty(),
        "{:?}",
        result.roots[0].failures
    );
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].links_removed, 1);
    assert_eq!(io.count("unlink"), 2);
}

#[test]
fn a_refused_nested_kind_mismatch_is_handled_by_its_folder() {
    let outer = home_child("walk-nested-mismatch");
    let inner = outer.join("thing");
    let io = FakeIo::new()
        .root(outer.clone(), 1, directory(1, vec![(2, "thing")]))
        .root(inner.clone(), 2, regular(2));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[
            (&outer, TargetKind::Directory),
            (&inner, TargetKind::Directory),
        ]),
        &io,
        &shredder,
    );

    assert_eq!(
        failed(&result.roots[1]),
        vec![(inner, FailureReason::KindMismatch, false)]
    );
    assert!(
        result.roots[0].failures.is_empty(),
        "{:?}",
        result.roots[0].failures
    );
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_overwritten, 1);
    assert_eq!(io.count("unlink"), 1);
}

#[test]
fn a_refused_nested_protected_item_is_refused_again_by_its_folder() {
    let outer = home_child("walk-nested-protected");
    let inner = outer.join("guarded");
    let io = FakeIo::new()
        .root(
            outer.clone(),
            1,
            directory(1, vec![(2, "guarded"), (3, "mine")]),
        )
        .root(inner.clone(), 2, regular(70))
        .add_node(3, regular(3));

    let result = run_protected(
        &io,
        request(&[(&outer, TargetKind::Directory), (&inner, TargetKind::File)]),
        system_identity(70),
        true,
    );

    assert_eq!(
        refusals(&result),
        [
            (inner.clone(), FailureReason::ProtectedSystem),
            (inner, FailureReason::ProtectedSystem),
        ]
    );
    assert_eq!(io.count("unlink"), 1, "only the unprotected sibling");
    assert!(!result.roots[0].root_removed);
}

#[test]
fn an_ancestor_takes_over_a_nested_root_that_is_gone() {
    let outer = home_child("walk-outer-gone");
    let inner = outer.join("inner");
    let io = FakeIo::new()
        .root(outer.clone(), 1, directory(1, vec![]))
        .root(inner.clone(), 2, regular(2));
    let shredder = FakeShredder::new().outcome(FakeShredOutcome::PartialPostWriteError);

    let result = run(
        request(&[(&outer, TargetKind::Directory), (&inner, TargetKind::File)]),
        &io,
        &shredder,
    );

    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
}

#[test]
fn the_same_path_twice_is_a_duplicate_target() {
    let root = home_child("walk-twice");
    let io = FakeIo::new().root(root.clone(), 1, regular(1));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[(&root, TargetKind::File), (&root, TargetKind::File)]),
        &io,
        &shredder,
    );

    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert_eq!(
        failed(&result.roots[1]),
        vec![(root, FailureReason::DuplicateTarget, false)]
    );
    assert_eq!(shredder.calls.lock().unwrap().len(), 1);
}

#[cfg(windows)]
#[test]
fn a_differently_cased_sibling_is_not_skipped_in_a_case_sensitive_folder() {
    let root = home_child("walk-case-siblings");
    let inner = root.join("File");
    let sibling = root.join("file");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "File"), (3, "file")]),
        )
        .root(inner.clone(), 2, regular(2))
        .add_node(3, regular(3));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[(&inner, TargetKind::File), (&root, TargetKind::Directory)]),
        &io,
        &shredder,
    );

    let shredded: Vec<PathBuf> = shredder
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|call| call.diagnostic_path().to_path_buf())
        .collect();
    assert!(shredded.contains(&sibling), "{shredded:?}");
    assert_eq!(io.count("unlink"), 2);
    assert!(result.roots[0].root_removed);
    assert!(!result.roots[1].root_removed);
}

#[cfg(windows)]
#[test]
fn a_walked_nested_root_typed_in_another_case_is_left_to_its_own_result() {
    let outer = home_child("walk-case-nested");
    let typed = outer.join("INNER");
    let io = FakeIo::new()
        .root(
            outer.clone(),
            1,
            directory(1, vec![(2, "Inner"), (3, "file")]),
        )
        .root(typed.clone(), 2, regular(2))
        .block_removal(2)
        .add_node(3, regular(3));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[(&outer, TargetKind::Directory), (&typed, TargetKind::File)]),
        &io,
        &shredder,
    );

    assert_eq!(
        failed(&result.roots[1]),
        vec![(typed, FailureReason::PermissionDenied, false)]
    );
    assert!(
        result.roots[0].failures.is_empty(),
        "{:?}",
        result.roots[0].failures
    );
    // The blocked nested root ran once, and the folder's own sibling once; the
    // old walk tried the blocked root a second time under its on-disk name.
    assert_eq!(io.count("check_removable"), 2);
    assert_eq!(io.count("unlink"), 1, "only the sibling file");
    assert!(!result.roots[0].root_removed);
}

#[cfg(windows)]
#[test]
fn two_spellings_of_one_item_are_not_both_reported_as_removed() {
    let parent = home_child("walk-case-spelling");
    let first = parent.join("File");
    let second = parent.join("FILE");
    let io = FakeIo::new()
        .root(first.clone(), 2, regular(2))
        .root(second.clone(), 2, regular(2));
    let shredder = FakeShredder::new();

    let result = run(
        request(&[(&first, TargetKind::File), (&second, TargetKind::File)]),
        &io,
        &shredder,
    );

    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert_eq!(
        failed(&result.roots[1]),
        vec![(second, FailureReason::NotFound, false)]
    );
    assert_eq!(shredder.calls.lock().unwrap().len(), 1);
}

#[test]
fn root_kinds_that_cannot_be_deleted_fail_with_their_reason() {
    let special = home_child("walk-special-root");
    let linked = home_child("walk-link-root");
    let mismatch = home_child("walk-mismatch-root");
    let mounted = home_child("walk-mounted-root");
    let io = FakeIo::new()
        .root(
            special.clone(),
            1,
            FakeNode {
                identity: NodeIdentity::special(1, 1),
                kind: NodeKind::Special,
                children: Vec::new(),
            },
        )
        .root(linked.clone(), 2, link(2))
        .root(mismatch.clone(), 3, regular(3));
    // A root on another volume than its parent is a mount point.
    let io = io
        .root(mounted.clone(), 4, directory_on(4, 2, vec![]))
        .add_node(4, directory_on(4, 2, vec![]));

    let result = run(
        request(&[
            (&special, TargetKind::UnknownLegacy),
            (&linked, TargetKind::UnknownLegacy),
            (&mismatch, TargetKind::Directory),
        ]),
        &io,
        &FakeShredder::new(),
    );

    let found: Vec<FailureReason> = result
        .roots
        .iter()
        .map(|root| root.failures[0].reason)
        .collect();
    assert_eq!(
        found,
        vec![
            FailureReason::SpecialFile,
            FailureReason::Link,
            FailureReason::KindMismatch,
        ]
    );
    assert_eq!(io.count("unlink"), 0);
}

#[test]
fn folders_deeper_than_the_limit_fail_and_their_siblings_are_deleted() {
    let root = home_child("walk-deep");
    let mut io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "level"), (100, "file")]),
        )
        .add_node(100, regular(100));
    // Handle n + 1 sits at depth n.
    for handle in 2..=52 {
        io = io.add_node(
            handle,
            directory(u128::from(handle), vec![(handle + 1, "level")]),
        );
    }
    io = io.add_node(53, regular(53));

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    let result = &result.roots[0];
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].reason, FailureReason::TooDeep);
    let too_deep = (0..50).fold(root.clone(), |path, _| path.join("level"));
    assert_eq!(PathBuf::from(&result.failures[0].path), too_deep);
    assert_eq!(result.files_overwritten, 1);
    assert_eq!(result.directories_removed, 0);
}

#[test]
fn only_as_many_handles_as_the_current_path_are_open() {
    let root = home_child("walk-many");
    let children: Vec<(u64, String)> = (10..1110).map(|n| (n, format!("file-{n}"))).collect();
    let mut io = FakeIo::new().root(
        root.clone(),
        1,
        directory(
            1,
            children
                .iter()
                .map(|(handle, name)| (*handle, name.as_str()))
                .collect(),
        ),
    );
    for (handle, _) in &children {
        io = io.add_node(*handle, regular(u128::from(*handle)));
    }

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(result.roots[0].files_overwritten, 1100);
    let events = io.events();
    let events = events.lock().unwrap();
    assert_eq!(events.most_open_handles, 2, "the folder and one file");
    assert!(events.open_handles.is_empty());
}

#[test]
fn consecutive_file_roots_share_one_opened_parent() {
    let parent = home_child("walk-shared-parent");
    let (first, second) = (parent.join("a"), parent.join("b"));
    let io = FakeIo::new()
        .root(first.clone(), 1, regular(1))
        .root(second.clone(), 2, regular(2));

    let result = run(
        request(&[(&first, TargetKind::File), (&second, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert!(result.roots.iter().all(|root| root.root_removed));
    assert_eq!(io.count(&format!("open_dir:{}", parent.display())), 1);
}

/// Two files in a folder root, then a second root.
fn two_roots(name: &str) -> (FakeIo, ExecuteRootsRequest) {
    let first = home_child(name);
    let second = home_child(&format!("{name}-later"));
    let io = FakeIo::new()
        .root(first.clone(), 1, directory(1, vec![(2, "a"), (3, "b")]))
        .add_node(2, regular(2))
        .add_node(3, regular(3))
        .root(second.clone(), 4, regular(4));
    let request = request(&[(&first, TargetKind::Directory), (&second, TargetKind::File)]);
    (io, request)
}

fn assert_every_file_failed_after_overwriting(result: &BatchRootResult) {
    for root in &result.roots {
        assert_eq!(root.status, RootStatus::Failed);
        assert!(!root.root_removed);
        assert!(root
            .failures
            .iter()
            .all(|failure| failure.content_overwritten));
    }
    assert_eq!(result.roots[0].files_failed, 2);
    assert_eq!(result.roots[1].files_failed, 1);
}

#[test]
fn a_failed_rename_leaves_later_files_and_roots_processed() {
    let (io, request) = two_roots("walk-rename");
    let io = io.fail_rename();

    let result = run(request, &io, &FakeShredder::new());

    assert_every_file_failed_after_overwriting(&result);
    assert_eq!(io.count("rename"), 3);
    assert_eq!(io.count("unlink"), 0);
}

#[test]
fn a_failed_delete_restores_the_name_and_goes_on() {
    let (io, request) = two_roots("walk-unlink");
    let io = io.fail_unlink();

    let (result, _, journal) = run_recorded(
        request,
        &io,
        &FakeShredder::new(),
        &CancellationToken::new(),
    );

    assert_every_file_failed_after_overwriting(&result);
    assert_eq!(io.count("unlink"), 3);
    assert_eq!(io.count("rename"), 6, "three renames and three rollbacks");
    assert!(journal.state.lock().unwrap().current.is_some());
}

#[test]
fn a_failed_rollback_is_reported() {
    let (io, request) = two_roots("walk-rollback");
    let io = io.fail_unlink().fail_rollback();

    let result = run(request, &io, &FakeShredder::new());

    let renamed = home_child("walk-rollback").join(&io.renames()[0].1);
    assert_eq!(
        failed(&result.roots[0]),
        vec![
            (renamed, FailureReason::Io, true),
            (
                home_child("walk-rollback").join("b"),
                FailureReason::Io,
                true
            ),
        ]
    );
    assert!(result.roots[0].failures[0]
        .detail
        .contains("rollback to original name failed"));
}

#[test]
fn a_failed_rename_sync_keeps_the_original_name_in_the_failure() {
    let (io, request) = two_roots("walk-sync");
    let io = io.fail_sync();

    let result = run(request, &io, &FakeShredder::new());

    assert_every_file_failed_after_overwriting(&result);
    assert_eq!(io.count("unlink"), 0);
    let first = home_child("walk-sync");
    assert_eq!(
        failed(&result.roots[0]),
        vec![
            (first.join("a"), FailureReason::Io, true),
            (first.join("b"), FailureReason::Io, true),
        ]
    );
    assert_eq!(
        failed(&result.roots[1]),
        vec![(home_child("walk-sync-later"), FailureReason::Io, true)]
    );
}

#[test]
fn a_journal_that_cannot_be_written_removes_under_the_original_name() {
    for journal_io in [FailingJournalIo::write(), FailingJournalIo::sync()] {
        let (io, request) = two_roots("walk-journal");
        let journal = JournalStore::with_io(PathBuf::from("journal.json"), Arc::new(journal_io));

        let result = run_with_journal(request, &io, &FakeShredder::new(), &journal);

        assert!(result.roots.iter().all(|root| root.root_removed));
        assert!(result.roots.iter().all(|root| root.failures.is_empty()));
        assert_eq!(io.count("open_regular"), 3);
        assert_eq!(io.count("rename"), 0);
        assert_eq!(io.count("unlink"), 3);
    }
}

#[test]
fn a_journal_that_cannot_be_cleared_is_a_warning() {
    let parent = home_child("walk-journal-clear");
    let root = parent.join("file");
    let io = FakeIo::new().root(root.clone(), 1, regular(1));
    // Each journal write syncs twice; the fourth sync belongs to the clear.
    let state = Arc::new(Mutex::new(ClearFailState {
        fail_sync_at: Some(4),
        ..ClearFailState::default()
    }));
    let journal = JournalStore::with_io(
        PathBuf::from("journal.json"),
        Arc::new(ClearFailJournalIo { state }),
    );
    let progress = RecordingProgress::default();

    let result = run_full(
        request(&[(&root, TargetKind::File)]),
        DeletionPolicy::default(),
        &io,
        &FakeShredder::new(),
        &journal,
        &progress,
        &CancellationToken::new(),
        &automatic_classifier(),
    );

    // The file is gone, so it is not listed as still there.
    assert!(result.roots[0].root_removed);
    assert!(result.roots[0].failures.is_empty());
    assert_eq!(progress.warnings.lock().unwrap().len(), 1);
    assert!(!journal.read().expect("journal read").is_empty());
}

#[test]
fn a_removal_that_cannot_be_synced_is_not_confirmed() {
    let parent = home_child("walk-late-sync");
    let root = parent.join("file");
    // Without stable identifiers the only sync is the one after the unlink.
    let io = FakeIo::new()
        .root(root.clone(), 1, regular(1))
        .unstable_ids()
        .fail_sync();

    let result = run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    assert_eq!(
        reasons(&result.roots[0]),
        vec![(RecoverableReason::RemovalNotConfirmed, 1)]
    );
}

#[test]
fn without_stable_ids_nothing_is_renamed_or_journaled() {
    let root = home_child("walk-fat");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "file")]))
        .add_node(2, regular(2))
        .unstable_ids();

    let (result, _, journal) = run_recorded(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
        &CancellationToken::new(),
    );

    assert!(result.roots[0].root_removed);
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 1);
    assert!(journal.ops().is_empty());
}

#[test]
fn a_leftover_generated_name_is_deleted_without_renaming() {
    let parent = home_child("walk-generated-name");
    let name = format!(".knockknock-{:032x}", 2u128);
    let root = parent.join(&name);
    let io = FakeIo::new().root(root.clone(), 2, regular(2));
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));

    let result = run_with_journal(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
        &journal,
    );

    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 1);
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert!(journal.read().expect("journal read").is_empty());
}

#[test]
fn a_name_that_may_still_exist_is_not_reported_removed() {
    let root = home_child("walk-unconfirmed");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "file")]))
        .add_node(2, regular(2))
        .unstable_ids()
        .unconfirmed_removal();

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    let result = &result.roots[0];
    assert!(result.root_removed);
    assert_eq!(result.status, RootStatus::MayBeRecoverable);
    assert_eq!(result.files_may_be_recoverable, 1);
    assert!(result.failures.is_empty());
    assert_eq!(io.count("remove_dir"), 1);
}

#[test]
fn an_unconfirmed_child_that_keeps_its_folder_reports_folder_not_empty() {
    let root = home_child("walk-unconfirmed-leftover");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "file")]))
        .add_node(2, regular(2))
        .unstable_ids()
        .unconfirmed_removal_keeps_name();

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    let result = &result.roots[0];
    assert!(!result.root_removed);
    assert_eq!(result.status, RootStatus::Failed);
    assert_eq!(result.files_may_be_recoverable, 1);
    assert_eq!(
        failed(result),
        vec![(root, FailureReason::FolderNotEmpty, false)]
    );
    assert_eq!(io.count("remove_dir"), 1);
    assert_eq!(
        reasons(result),
        vec![(RecoverableReason::RemovalNotConfirmed, 1)]
    );
}

#[test]
fn storage_that_is_not_in_place_counts_files_folders_and_links() {
    let root = home_child("walk-unknown-fs");
    let empty = home_child("walk-empty-folder");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "file"), (3, "link")]),
        )
        .add_node(2, regular(2))
        .add_node(3, link(3))
        .root(empty.clone(), 4, directory(4, vec![]))
        .expectation(RecoverableReason::FilesystemUnknown);
    let shredder = FakeShredder::new().storage(RecoverableReason::FilesystemUnknown);

    let (result, progress, _) = run_recorded(
        request(&[
            (&root, TargetKind::Directory),
            (&empty, TargetKind::Directory),
        ]),
        &io,
        &shredder,
        &CancellationToken::new(),
    );

    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    assert_eq!(
        reasons(&result.roots[0]),
        vec![(RecoverableReason::FilesystemUnknown, 3)]
    );
    // A root without files takes the status its filesystem allows.
    assert_eq!(result.roots[1].status, RootStatus::MayBeRecoverable);
    assert_eq!(
        *progress.results.lock().unwrap(),
        vec![(
            root.join("file"),
            FileOutcome::MayBeRecoverable,
            Some(RecoverableReason::FilesystemUnknown),
            None,
        )]
    );
}

#[test]
fn the_read_only_handle_is_taken_before_the_open_for_writing() {
    let root = home_child("walk-order");
    let io = FakeIo::new().root(root.clone(), 1, regular(1));

    run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    let events = io.events();
    let calls = &events.lock().unwrap().calls;
    let at = |event: &str| calls.iter().position(|call| call == event);
    assert!(at("read_only").is_some(), "{calls:?}");
    assert!(at("read_only") < at("open_regular"), "{calls:?}");
}

#[test]
fn a_reparse_file_that_is_no_link_is_unlinked_without_being_opened() {
    let root = home_child("walk-reparse");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "stub")]))
        .add_node(2, regular(2))
        .reparse_file(2);
    let shredder = FakeShredder::new();

    let (result, progress, _) = run_recorded(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &shredder,
        &CancellationToken::new(),
    );

    assert_eq!(io.count("open_regular"), 0);
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 1);
    assert!(shredder.calls.lock().unwrap().is_empty());
    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    assert_eq!(
        reasons(&result.roots[0]),
        vec![(RecoverableReason::AllocationUnknown, 1)]
    );
    assert_eq!(
        *progress.results.lock().unwrap(),
        vec![(
            root.join("stub"),
            FileOutcome::MayBeRecoverable,
            Some(RecoverableReason::AllocationUnknown),
            None,
        )]
    );
}

#[test]
fn folder_streams_are_overwritten_after_the_contents_and_their_answer_is_reported() {
    let root = home_child("walk-streams");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "inside")]))
        .add_node(2, regular(2))
        .folder_streams(RecoverableReason::StreamOverwriteFailed);

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    let events = io.events();
    let calls = &events.lock().unwrap().calls;
    let at = |event: &str| calls.iter().position(|call| call == event);
    assert!(at("unlink") < at("folder_streams"), "{calls:?}");
    assert!(at("folder_streams") < at("remove_dir"), "{calls:?}");
    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    assert_eq!(
        reasons(&result.roots[0]),
        vec![(RecoverableReason::StreamOverwriteFailed, 1)]
    );
}

#[test]
fn the_overwrite_result_decides_the_reason_and_the_write_check() {
    let root = home_child("walk-reasons");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "partial"), (3, "unchecked"), (4, "good")]),
        )
        .add_node(2, regular(2))
        .add_node(3, regular(3))
        .add_node(4, regular(4));
    let shredder = FakeShredder::new().outcomes(vec![
        FakeShredOutcome::PartialPostWriteError,
        FakeShredOutcome::CompletedCheckFailed,
        FakeShredOutcome::Completed,
    ]);
    let unchecked = home_child("walk-unchecked").join("file");
    let no_check_io = FakeIo::new().root(unchecked.clone(), 9, regular(9));
    let no_check = run(
        request(&[(&unchecked, TargetKind::File)]),
        &no_check_io,
        &FakeShredder::new().outcome(FakeShredOutcome::CompletedNoCheck),
    );
    assert_eq!(no_check.roots[0].write_check, WriteCheckOutcome::NotRun);
    assert_eq!(no_check.roots[0].status, RootStatus::Overwritten);

    let result = run(request(&[(&root, TargetKind::Directory)]), &io, &shredder);

    let result = &result.roots[0];
    assert!(result.root_removed);
    assert_eq!(result.status, RootStatus::MayBeRecoverable);
    assert_eq!(result.write_check, WriteCheckOutcome::Failed);
    assert_eq!(result.bytes_overwritten, 21);
    assert_eq!(result.files_overwritten, 1);
    assert_eq!(result.files_may_be_recoverable, 2);
    assert_eq!(
        reasons(result),
        vec![
            (RecoverableReason::OverwriteIncomplete, 1),
            (RecoverableReason::WriteCheckFailed, 1),
        ]
    );
}

#[test]
fn a_file_that_was_not_overwritten_is_left_alone() {
    let parent = home_child("walk-not-started");
    let root = parent.join("file");
    let io = FakeIo::new().root(root.clone(), 1, regular(1));
    let shredder = FakeShredder::new().outcome(FakeShredOutcome::NotStarted);

    let (result, progress, journal) = run_recorded(
        request(&[(&root, TargetKind::File)]),
        &io,
        &shredder,
        &CancellationToken::new(),
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.clone(), FailureReason::PermissionDenied, false)]
    );
    assert_eq!(result.roots[0].status, RootStatus::Failed);
    assert_eq!(result.roots[0].files_failed, 1);
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 0);
    assert_eq!(io.count("remove_dir"), 0);
    assert!(journal.ops().is_empty());
    assert_eq!(
        progress.results.lock().unwrap()[0],
        (
            root,
            FileOutcome::Failed,
            None,
            Some(FailureReason::PermissionDenied)
        )
    );
}

#[test]
fn stop_finishes_the_current_file_and_counts_the_rest() {
    let root = home_child("walk-stop");
    let later = home_child("walk-stop-later");
    let cancel = CancellationToken::new();
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "a"), (3, "b"), (4, "folder"), (6, "link")]),
        )
        .add_node(2, regular(2))
        .add_node(3, regular(3))
        .add_node(4, directory(4, vec![(5, "c")]))
        .add_node(5, regular(5))
        .add_node(6, link(6))
        .root(later.clone(), 7, regular(7))
        .cancel_on_nth("open_regular", 1, cancel.clone());
    let shredder = FakeShredder::new();

    let (result, _, journal) = run_recorded(
        request(&[(&root, TargetKind::Directory), (&later, TargetKind::File)]),
        &io,
        &shredder,
        &cancel,
    );

    let first = &result.roots[0];
    assert_eq!(first.status, RootStatus::NotStarted);
    assert_eq!(first.files_overwritten, 1);
    assert_eq!(first.files_not_started, 2);
    assert!(first.failures.is_empty());
    assert!(!first.root_removed);
    let second = &result.roots[1];
    assert_eq!(second.status, RootStatus::NotStarted);
    assert_eq!(second.files_not_started, 1);
    assert_eq!(io.count("open_regular"), 1);
    assert_eq!(io.count("unlink"), 1);
    assert_eq!(io.count("remove_dir"), 0);
    assert_eq!(
        journal
            .ops()
            .iter()
            .filter(|op| *op == "write_temp")
            .count(),
        2,
        "the active file appends and clears its record"
    );
}

#[test]
fn stop_after_the_last_file_leaves_its_folder() {
    let root = home_child("walk-stop-last");
    let cancel = CancellationToken::new();
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "only")]))
        .add_node(2, regular(2))
        .cancel_on_nth("open_regular", 1, cancel.clone());

    let (result, _, _) = run_recorded(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
        &cancel,
    );

    assert_eq!(result.roots[0].status, RootStatus::NotStarted);
    assert_eq!(result.roots[0].files_overwritten, 1);
    assert!(!result.roots[0].root_removed);
    assert_eq!(io.count("remove_dir"), 0);
}

#[test]
fn stop_before_the_run_changes_nothing() {
    let root = home_child("walk-stop-before");
    let empty = home_child("walk-stop-before-empty");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "a")]))
        .add_node(2, regular(2))
        .root(empty.clone(), 3, directory(3, vec![]));
    let cancel = CancellationToken::new();
    cancel.cancel();

    let (result, _, journal) = run_recorded(
        request(&[
            (&root, TargetKind::Directory),
            (&empty, TargetKind::Directory),
        ]),
        &io,
        &FakeShredder::new(),
        &cancel,
    );

    assert!(result
        .roots
        .iter()
        .all(|root| root.status == RootStatus::NotStarted && !root.root_removed));
    assert_eq!(result.roots[0].files_not_started, 1);
    assert_eq!(io.count("open_regular"), 0);
    assert_eq!(io.count("remove_dir"), 0);
    assert!(journal.ops().is_empty());
}

#[test]
fn a_hard_linked_file_root_is_not_opened_for_writing() {
    let parent = home_child("walk-hardlink");
    let root = parent.join("file");
    let io = FakeIo::new()
        .root(root.clone(), 1, regular(1))
        .link_count(1, 2);

    let result = run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root, FailureReason::HardLink, false)]
    );
    assert_eq!(io.count("open_regular"), 0);
}

fn legacy_roots() -> (FakeIo, ExecuteRootsRequest) {
    let ssd = home_child("walk-legacy-ssd").join("file");
    let hdd = home_child("walk-legacy-hdd").join("file");
    let io = FakeIo::new()
        .root(ssd.clone(), 1, regular_on(1, 1))
        .media(ssd.clone(), MediaType::Ssd)
        .root(hdd.clone(), 2, regular_on(2, 2))
        .media(hdd.clone(), MediaType::Hdd);
    let request = request(&[(&ssd, TargetKind::File), (&hdd, TargetKind::File)]);
    (io, request)
}

#[test]
fn legacy_on_an_ssd_fails_only_that_root() {
    let (io, request) = legacy_roots();
    let classify = io.classifier();

    let result = run_legacy(request, &io, &FakeShredder::new(), &classify);

    assert_eq!(
        result.roots[0].failures[0].reason,
        FailureReason::UnsupportedMethod
    );
    assert_eq!(result.roots[1].status, RootStatus::Overwritten);
    assert_eq!(io.count("open_regular"), 1);
    assert_eq!(io.classify_calls(), 2);
}

#[test]
fn legacy_fails_closed_when_the_media_cannot_be_classified() {
    let (io, request) = legacy_roots();
    let io = io.classify_error();
    let classify = io.classifier();

    let result = run_legacy(request, &io, &FakeShredder::new(), &classify);

    assert!(result.roots.iter().all(|root| {
        root.failures[0].reason == FailureReason::UnsupportedMethod
            && root.failures[0]
                .detail
                .contains("injected classifier failure")
    }));
    assert_eq!(io.count("open_regular"), 0);
}

#[test]
fn roots_on_one_volume_share_one_classification() {
    let first = home_child("walk-volume-a").join("file");
    let second = home_child("walk-volume-b").join("file");
    let io = FakeIo::new()
        .root(first.clone(), 1, regular(1))
        .media(first.clone(), MediaType::Hdd)
        .root(second.clone(), 2, regular(2))
        .media(second.clone(), MediaType::Hdd);
    let classify = io.classifier();

    let result = run_legacy(
        request(&[(&first, TargetKind::File), (&second, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
        &classify,
    );

    assert!(result.roots.iter().all(|root| root.root_removed));
    assert_eq!(io.classify_calls(), 1);
}

#[test]
fn a_link_root_is_classified_by_its_folder_not_by_its_target() {
    let folder = home_child("walk-link-media");
    let bin_link = folder.join("link");
    let file = folder.join("file");
    // What classifying the link's own path would report: the target's drive.
    let io = FakeIo::new()
        .root(bin_link.clone(), 1, link(1))
        .media(bin_link.clone(), MediaType::Ssd)
        .root(file.clone(), 2, regular(2))
        .media(file.clone(), MediaType::Hdd)
        .media(folder, MediaType::Hdd);
    let classify = io.classifier();

    let result = run_legacy(
        request(&[(&bin_link, TargetKind::BinLink), (&file, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
        &classify,
    );

    assert!(
        result.roots.iter().all(|root| root.root_removed),
        "{result:?}"
    );
}

#[test]
fn results_say_whether_the_root_is_on_an_ssd_and_classify_each_volume_once() {
    let (io, request) = legacy_roots();
    let classify = io.classifier();
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));

    let result = run_full(
        request,
        DeletionPolicy::default(),
        &io,
        &FakeShredder::new(),
        &journal,
        &NoopProgressReporter,
        &CancellationToken::new(),
        &classify,
    );

    assert!(result.roots[0].on_ssd);
    assert!(!result.roots[1].on_ssd);
    assert_eq!(io.classify_calls(), 2);
}

#[cfg(feature = "disposable-tests")]
#[test]
fn policy_file_shredder_rejects_directory_identity() {
    crate::test_support::require_disposable();
    let adapter =
        PolicyFileShredder::new(DeletionPolicy::default(), Arc::new(NoopProgressReporter));
    let request = FileShredRequest::new(home_child("task7-directory-handle"));
    let error = adapter
        .shred_open_file(
            opened(tempfile::tempfile().unwrap()),
            NodeIdentity::directory(1, 1),
            &request,
        )
        .expect_err("directory identity must be rejected");

    assert!(matches!(error, ShredError::ValidationFailed(_)));
}

/// The M6 execution-time recheck must refuse an already-open handle whose
/// link count grew past 1 (a link created after preflight), without ever
/// reopening by path, and must leave both names byte-for-byte untouched.
#[cfg(feature = "disposable-tests")]
#[test]
fn policy_file_shredder_rechecks_hard_links_on_open_handle() {
    crate::test_support::require_disposable();
    let fixture = TempHomeDir::new("openhandle");
    let target = fixture.path().join("target.txt");
    std::fs::write(&target, b"payload").expect("write fixture");
    let sibling = fixture.path().join("sibling.txt");
    if let Err(error) = std::fs::hard_link(&target, &sibling) {
        // Filesystems without hard-link support skip cleanly.
        eprintln!("skipping hard-link fixture: {error}");
        return;
    }

    let file = File::open(&target).expect("open target");
    let adapter =
        PolicyFileShredder::new(DeletionPolicy::default(), Arc::new(NoopProgressReporter));
    let request = FileShredRequest::new(target.clone());
    let error = adapter
        .shred_open_file(opened(file), NodeIdentity::regular(1, 1), &request)
        .expect_err("hard-linked open handle must be blocked");

    assert!(matches!(error, ShredError::HardLinkBlocked { .. }));
    assert_eq!(
        std::fs::read(&target).expect("target readable"),
        b"payload",
        "selected name must be untouched"
    );
    assert_eq!(
        std::fs::read(&sibling).expect("sibling readable"),
        b"payload",
        "sibling name must be untouched"
    );
}

#[cfg(feature = "disposable-tests")]
#[test]
fn open_handle_link_count_query_error_leaves_fixture_unchanged() {
    crate::test_support::require_disposable();
    let fixture = TempHomeDir::new("openhandle-query-error");
    let target = fixture.path().join("target.txt");
    std::fs::write(&target, b"payload").expect("write fixture");

    let error = validate_open_handle_link_count(
        &target,
        Err(ShredError::from_io_error(
            target.clone(),
            std::io::Error::other("injected open-handle link-count query failure"),
        )),
    )
    .expect_err("an open-handle link-count query error must block shredding");

    assert!(matches!(error, ShredError::IoError { .. }));
    assert_eq!(
        std::fs::read(&target).expect("target readable"),
        b"payload",
        "target must remain untouched when the recheck cannot complete"
    );
}

#[cfg(feature = "disposable-tests")]
#[test]
fn recovery_identity_mismatch_retains_record_and_target() {
    crate::test_support::require_disposable();
    let directory = tempfile::tempdir().expect("temporary directory");
    let folder = std::fs::canonicalize(directory.path()).expect("resolve");
    let folder = crate::shredder::policy::without_verbatim_prefix(folder);
    let name = ".knockknock-0123456789abcdef0123456789abcdef";
    let target = folder.join(name);
    std::fs::write(&target, b"preserve").expect("target write");
    let store = JournalStore::at(folder.join("journal.json"));
    let entry = JournalEntry::identity_bound(
        folder.clone(),
        JournalNodeIdentity::new(0, 0),
        name,
        JournalNodeIdentity::new(0, 0),
        JournalNodeKind::RegularFile,
    );
    store.append(entry).expect("journal append");
    let protection = Protection {
        locations: ProtectedLocations::default(),
        protect_system_files: true,
    };

    let recovered = crate::shredder::recovery::recover(&store, &protection);

    assert_eq!(recovered.removed, 0);
    assert!(target.exists());
    assert!(!store.read().expect("journal read").is_empty());
}

#[cfg(feature = "disposable-tests")]
#[test]
fn zero_length_file_root_removed_and_journaled() {
    crate::test_support::require_disposable();
    let parent = home_child("task25-zero-length");
    let root = parent.join("empty");
    let io = FakeIo::new()
        .root(parent.clone(), 1, directory(1, vec![]))
        .root(root.clone(), 2, regular(2));
    let journal_io = Arc::new(RecordingJournalIo::new());
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::with_io(
        directory.path().join("journal.json"),
        Arc::clone(&journal_io) as Arc<dyn JournalIo>,
    );
    let progress = Arc::new(RecordingProgress::default());
    let shredder = PolicyFileShredder::new(
        DeletionPolicy::default(),
        Arc::clone(&progress) as Arc<dyn ProgressReporter>,
    );

    let result = run_full(
        ExecuteRootsRequest {
            roots: vec![root_request("zero", &root, TargetKind::File)],
        },
        DeletionPolicy::default(),
        &io,
        &shredder,
        &journal,
        progress.as_ref(),
        &CancellationToken::new(),
        &automatic_classifier(),
    );

    // M4 zero-length lifecycle: journal → rename → unlink → sync → clear,
    // with the vacuous Completed/NotRun overwrite outcome.
    let root_result = &result.roots[0];
    assert_eq!(root_result.status, RootStatus::MayBeRecoverable);
    assert!(root_result.root_removed);
    assert_eq!(root_result.files_may_be_recoverable, 1);
    assert_eq!(root_result.write_check, WriteCheckOutcome::NotRun);
    let events = io.events();
    let events = events.lock().unwrap();
    assert!(events.calls.iter().any(|call| call == "rename"));
    assert!(events.calls.iter().any(|call| call == "unlink"));
    // The journal was appended and then cleared.
    let ops = journal_io.ops();
    // The journal lifecycle ran: append wrote the record and clear rewrote
    // the journal back to empty — both through the temp-file + atomic
    // replace dance (no `delete` op exists in the durable-rewrite path).
    assert!(
        ops.iter().filter(|op| *op == "write_temp").count() >= 2,
        "append and clear must each write a temporary journal record"
    );
    assert!(
        ops.iter().filter(|op| *op == "atomic_replace").count() >= 2,
        "append and clear must each atomically replace the journal"
    );
    // No pass or progress events for the vacuous overwrite (M5).
    assert!(progress.pass_starts.lock().unwrap().is_empty());
    assert!(progress.pass_completes.lock().unwrap().is_empty());
    assert!(progress.progress_events.lock().unwrap().is_empty());
}

#[cfg(feature = "disposable-tests")]
#[test]
fn zero_length_emits_no_pass_events_and_valid_completion() {
    crate::test_support::require_disposable();
    let parent = home_child("task25-zero-progress");
    let root = parent.join("empty");
    let io = FakeIo::new()
        .root(parent.clone(), 1, directory(1, vec![]))
        .root(root.clone(), 2, regular(2));
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));
    let progress = Arc::new(RecordingProgress::default());
    let shredder = PolicyFileShredder::new(
        DeletionPolicy::default(),
        Arc::clone(&progress) as Arc<dyn ProgressReporter>,
    );

    let result = run_full(
        ExecuteRootsRequest {
            roots: vec![root_request("zero", &root, TargetKind::File)],
        },
        DeletionPolicy::default(),
        &io,
        &shredder,
        &journal,
        progress.as_ref(),
        &CancellationToken::new(),
        &automatic_classifier(),
    );

    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    // The file lifecycle is announced, but no pass exists for zero-length.
    assert_eq!(*progress.file_starts.lock().unwrap(), vec![0]);
    assert!(progress.pass_starts.lock().unwrap().is_empty());
    assert!(progress.pass_completes.lock().unwrap().is_empty());
    assert!(progress.progress_events.lock().unwrap().is_empty());
    // Valid completion event: 0 passes completed, total_passes is the
    // policy's (>= 1, never 0 — D8).
    let completes = progress.file_completes.lock().unwrap();
    assert_eq!(completes.len(), 1);
    assert_eq!(completes[0].0, root);
    assert_eq!(completes[0].1, 0);
    assert_eq!(completes[0].2, 0);
    assert_eq!(completes[0].3, 1);
}

#[cfg(feature = "disposable-tests")]
#[test]
fn legacy_progress_never_exceeds_100_percent() {
    crate::test_support::require_disposable();
    let parent = home_child("task25-legacy-progress");
    let root = parent.join("file");
    let io = FakeIo::new()
        .root(parent.clone(), 1, directory(1, vec![]))
        .root(root.clone(), 2, regular(2))
        .regular_file_size(2 * 1024 * 1024)
        .media(root.clone(), MediaType::Hdd);
    let policy = DeletionPolicy {
        method: DeletionMethod::LegacyThreePass,
        write_check: WriteCheck::Off,
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));
    let progress = Arc::new(RecordingProgress::default());
    let shredder =
        PolicyFileShredder::new(policy, Arc::clone(&progress) as Arc<dyn ProgressReporter>);
    let classify = io.classifier();

    let result = run_full(
        ExecuteRootsRequest {
            roots: vec![root_request("legacy", &root, TargetKind::File)],
        },
        policy,
        &io,
        &shredder,
        &journal,
        progress.as_ref(),
        &CancellationToken::new(),
        &classify,
    );

    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    assert_eq!(result.roots[0].bytes_overwritten, 3 * 2 * 1024 * 1024);
    // Every pass event carries the full 3-pass total (M5).
    assert_eq!(
        *progress.pass_starts.lock().unwrap(),
        vec![(1, 3), (2, 3), (3, 3)]
    );
    assert_eq!(
        *progress.pass_completes.lock().unwrap(),
        vec![(1, 3), (2, 3), (3, 3)]
    );
    // Pass-local progress: every event is within [0, file_size] — a
    // interface percent computed from pass + pass-local bytes can never
    // exceed 100%.
    let events = progress.progress_events.lock().unwrap();
    assert!(!events.is_empty(), "2 MiB must produce progress events");
    for &(bytes, total) in events.iter() {
        assert!(bytes <= total, "progress {bytes} exceeds total {total}");
        assert_eq!(
            total,
            2 * 1024 * 1024,
            "pass-local total must equal the file size"
        );
    }
    // The completion event carries the policy pass total, never 0 (D8).
    let completes = progress.file_completes.lock().unwrap();
    assert_eq!(completes.len(), 1);
    assert_eq!(completes[0].0, root);
    assert_eq!(completes[0].1, 6 * 1024 * 1024);
    assert_eq!(completes[0].2, 3);
    assert_eq!(completes[0].3, 3);
}

#[cfg(feature = "disposable-tests")]
#[test]
fn automatic_progress_within_bounds() {
    crate::test_support::require_disposable();
    let parent = home_child("task25-automatic-progress");
    let root = parent.join("file");
    let io = FakeIo::new()
        .root(parent.clone(), 1, directory(1, vec![]))
        .root(root.clone(), 2, regular(2))
        .regular_file_size(2 * 1024 * 1024);
    let policy = DeletionPolicy {
        method: DeletionMethod::Automatic,
        write_check: WriteCheck::Off,
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));
    let progress = Arc::new(RecordingProgress::default());
    let shredder =
        PolicyFileShredder::new(policy, Arc::clone(&progress) as Arc<dyn ProgressReporter>);

    let result = run_full(
        ExecuteRootsRequest {
            roots: vec![root_request("automatic", &root, TargetKind::File)],
        },
        policy,
        &io,
        &shredder,
        &journal,
        progress.as_ref(),
        &CancellationToken::new(),
        &automatic_classifier(),
    );

    assert_eq!(result.roots[0].status, RootStatus::MayBeRecoverable);
    assert_eq!(*progress.pass_starts.lock().unwrap(), vec![(1, 1)]);
    assert_eq!(*progress.pass_completes.lock().unwrap(), vec![(1, 1)]);
    let events = progress.progress_events.lock().unwrap();
    assert!(!events.is_empty(), "2 MiB must produce progress events");
    for &(bytes, total) in events.iter() {
        assert!(bytes <= total, "progress {bytes} exceeds total {total}");
        assert_eq!(total, 2 * 1024 * 1024);
    }
    let completes = progress.file_completes.lock().unwrap();
    assert_eq!(completes[0].3, 1, "completion total_passes must be 1");
}

// --- Protection check in the execution path ---

/// Locations whose identities are given here, so that no path decides.
fn recorded_locations(
    locations: ProtectedLocations,
    identities: &[(PathBuf, u64)],
) -> ProtectedLocations {
    let identities: HashMap<PathBuf, u64> = identities.iter().cloned().collect();
    locations
        .record(Vec::new(), &[], &move |path: &Path| {
            identities
                .get(path)
                .map(|&number| (1, u128::from(number)))
                .ok_or_else(|| std::io::ErrorKind::NotFound.into())
        })
        .expect("record fake locations")
}

/// A system folder that no requested path mentions, known only by identity.
fn system_identity(number: u64) -> ProtectedLocations {
    let folder = home_child("fake-system");
    recorded_locations(
        ProtectedLocations {
            system: vec![folder.clone()],
            ..ProtectedLocations::default()
        },
        &[(folder, number)],
    )
}

fn run_protected(
    io: &FakeIo,
    request: ExecuteRootsRequest,
    locations: ProtectedLocations,
    protect_system_files: bool,
) -> BatchRootResult {
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));
    execute_roots(
        request,
        DeletionPolicy::default(),
        &Protection {
            locations,
            protect_system_files,
        },
        io,
        &FakeShredder::new(),
        &journal,
        &NoopProgressReporter,
        &CancellationToken::new(),
        &automatic_classifier(),
    )
}

fn refusals(result: &BatchRootResult) -> Vec<(PathBuf, FailureReason)> {
    result
        .roots
        .iter()
        .flat_map(|root| &root.failures)
        .map(|failure| (PathBuf::from(&failure.path), failure.reason))
        .collect()
}

fn assert_nothing_changed(io: &FakeIo) {
    for call in ["open_regular", "rename", "unlink", "remove_dir"] {
        assert_eq!(io.count(call), 0, "{call}");
    }
}

#[test]
fn a_protected_path_is_refused_before_anything_is_opened() {
    let system = home_child("fake-system");
    let file = system.join("tool");
    let io = FakeIo::new().root(file.clone(), 1, regular(1));
    let locations = ProtectedLocations {
        system: vec![system],
        ..ProtectedLocations::default()
    };

    let result = run_protected(&io, request(&[(&file, TargetKind::File)]), locations, true);

    assert_eq!(refusals(&result), [(file, FailureReason::ProtectedSystem)]);
    assert!(io.events().lock().unwrap().calls.is_empty());
}

#[test]
fn a_protected_identity_is_refused_wherever_the_walk_meets_it() {
    let folder = home_child("another-name");
    let file = folder.join("tool");

    // A directory passed on the way.
    let mut io = FakeIo::new().root(file.clone(), 1, regular(1));
    io.passed.insert(
        folder.clone(),
        vec![
            NodeIdentity::directory(70, 1),
            NodeIdentity::directory(71, 1),
        ],
    );
    let selected = request(&[(&file, TargetKind::File)]);
    let result = run_protected(&io, selected.clone(), system_identity(70), true);
    assert_eq!(
        refusals(&result),
        [(file.clone(), FailureReason::ProtectedSystem)]
    );
    assert_nothing_changed(&io);

    // The target itself.
    let io = FakeIo::new().root(file.clone(), 1, regular(72));
    let result = run_protected(&io, selected, system_identity(72), true);
    assert_eq!(refusals(&result), [(file, FailureReason::ProtectedSystem)]);
    assert_nothing_changed(&io);
}

#[test]
fn a_protected_directory_below_the_target_is_not_entered() {
    let root = home_child("selected");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "bound"), (3, "mine")]),
        )
        .add_node(2, directory(70, vec![(4, "tool")]))
        .add_node(3, regular(3))
        .add_node(4, regular(4));

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        system_identity(70),
        true,
    );

    assert_eq!(
        refusals(&result),
        [(root.join("bound"), FailureReason::ProtectedSystem)]
    );
    assert_eq!(io.count("enumerate"), 1, "only the selected folder");
    assert_eq!(io.count("unlink"), 1, "the file beside it");
    assert_eq!(io.count("remove_dir"), 0);
}

#[test]
fn a_mount_point_child_is_refused_with_protection_off() {
    let root = home_child("selected");
    let mounted = root.join("mounted");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "mounted"), (3, "mine")]),
        )
        .add_node(2, directory(2, vec![(4, "tool")]))
        .add_node(3, regular(3))
        .add_node(4, regular(4));
    let locations = ProtectedLocations {
        mount_roots: vec![mounted.clone()],
        ..ProtectedLocations::default()
    };

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        locations,
        false,
    );

    assert_eq!(
        refusals(&result),
        [(mounted, FailureReason::ProtectedMountRoot)]
    );
    assert_eq!(
        io.count("unlink"),
        1,
        "only the file beside the mount point"
    );
    assert_eq!(io.count("enumerate"), 1, "the mount point is not entered");
    assert_eq!(
        io.count("remove_dir"),
        0,
        "the folder keeps the mount point"
    );
}

#[test]
fn the_reported_path_of_a_handle_is_checked() {
    let system = home_child("fake-system");
    let root = home_child("selected");
    let locations = || ProtectedLocations {
        system: vec![system.clone()],
        ..ProtectedLocations::default()
    };

    let mut io = FakeIo::new().root(root.clone(), 1, regular(1));
    io.reported.insert(1, system.join("tool"));
    let selected = request(&[(&root, TargetKind::File)]);
    let result = run_protected(&io, selected, locations(), true);
    assert_eq!(
        refusals(&result),
        [(root.clone(), FailureReason::ProtectedSystem)]
    );
    assert_nothing_changed(&io);

    let mut io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "below")]))
        .add_node(2, regular(2));
    io.reported.insert(2, system.join("tool"));
    let selected = request(&[(&root, TargetKind::Directory)]);
    let result = run_protected(&io, selected, locations(), true);
    assert_eq!(
        refusals(&result),
        [(root.join("below"), FailureReason::ProtectedSystem)]
    );
    assert_nothing_changed(&io);
}

#[test]
fn an_unreadable_reported_path_refuses_the_item() {
    let root = home_child("selected");
    let mut io = FakeIo::new().root(root.clone(), 1, regular(1));
    io.fail_reported_path.insert(1);
    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::File)]),
        ProtectedLocations::default(),
        true,
    );
    assert_eq!(refusals(&result), [(root.clone(), FailureReason::Io)]);
    assert_nothing_changed(&io);

    let mut io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "below")]))
        .add_node(2, regular(2));
    io.fail_reported_path.insert(2);
    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        ProtectedLocations::default(),
        true,
    );
    assert_eq!(refusals(&result), [(root.join("below"), FailureReason::Io)]);
    assert_nothing_changed(&io);
}

#[test]
fn the_program_and_its_data_survive_deleting_the_folder_that_holds_them() {
    let root = home_child("tools");
    let program = root.join("kk");
    let data = root.join("KnockKnock-data");
    for protect_system_files in [true, false] {
        let io = FakeIo::new()
            .root(
                root.clone(),
                1,
                directory(1, vec![(2, "kk"), (3, "KnockKnock-data"), (4, "other")]),
            )
            .add_node(2, regular(2))
            .add_node(3, directory(3, vec![(5, "vault.json")]))
            .add_node(4, regular(4))
            .add_node(5, regular(5));
        let locations = ProtectedLocations {
            app: vec![program.clone(), data.clone()],
            ..ProtectedLocations::default()
        };

        let result = run_protected(
            &io,
            request(&[(&root, TargetKind::Directory)]),
            locations,
            protect_system_files,
        );

        assert_eq!(
            refusals(&result),
            [
                (program.clone(), FailureReason::AppFolder),
                (data.clone(), FailureReason::AppFolder),
            ]
        );
        assert_eq!(io.count("unlink"), 1, "the other file");
        assert_eq!(io.count("enumerate"), 1, "the data folder stays closed");
        assert_eq!(io.count("remove_dir"), 0);
    }
}

#[test]
fn the_program_known_by_identity_is_refused_with_protection_off() {
    let folder = home_child("another-name");
    let file = folder.join("kk");
    let program = home_child("fake-app");
    let mut io = FakeIo::new().root(file.clone(), 1, regular(1));
    io.passed
        .insert(folder, vec![NodeIdentity::directory(80, 1)]);
    let locations = recorded_locations(
        ProtectedLocations {
            app: vec![program.clone()],
            ..ProtectedLocations::default()
        },
        &[(program, 80)],
    );

    let result = run_protected(&io, request(&[(&file, TargetKind::File)]), locations, false);

    assert_eq!(refusals(&result), [(file, FailureReason::AppFolder)]);
    assert_nothing_changed(&io);
}

#[test]
fn protection_off_allows_a_system_location_in_the_execution_path() {
    let system = home_child("fake-system");
    let file = system.join("tool");
    let io = FakeIo::new().root(file.clone(), 1, regular(70));
    let locations = recorded_locations(
        ProtectedLocations {
            system: vec![system.clone()],
            ..ProtectedLocations::default()
        },
        &[(system, 70)],
    );

    let result = run_protected(&io, request(&[(&file, TargetKind::File)]), locations, false);

    assert_eq!(refusals(&result), []);
    assert_eq!(io.count("unlink"), 1);
}

#[test]
fn a_root_on_another_volume_follows_the_mount_root_rule() {
    let root = home_child("volume-root");
    let parent = root.parent().expect("parent").to_path_buf();
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory_on(1, 2, vec![(2, "inside"), (3, "folder")]),
        )
        .add_node(2, regular_on(2, 2))
        .add_node(3, directory_on(3, 2, vec![(4, "inner")]))
        .add_node(4, regular_on(4, 2))
        .parent_mount(parent, 1);

    // Protection on: refused as a mount root before anything is changed.
    let refused = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );
    assert_eq!(
        failed(&refused.roots[0]),
        vec![(root.clone(), FailureReason::ProtectedMountRoot, false)]
    );
    assert!(!refused.roots[0].root_removed);
    assert_nothing_changed(&io);

    // Protection off: the contents go, the mount root itself stays.
    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(refusals(&result), []);
    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert!(!result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_overwritten, 2);
    assert_eq!(result.roots[0].directories_removed, 1);
    assert_eq!(io.count("unlink"), 2);
    assert_eq!(io.count("remove_dir"), 1, "only the folder inside");
}

#[test]
fn a_mount_root_folder_is_asked_for_its_own_volume() {
    let root = home_child("volume-root");
    let parent = root.parent().expect("parent").to_path_buf();
    let io = FakeIo::new()
        .root(root.clone(), 1, directory_on(1, 2, vec![]))
        .parent_mount(parent, 1);

    run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(*io.volume_asked.lock().unwrap(), vec![1]);
}

#[test]
fn a_listed_mount_root_is_kept_even_when_the_volume_matches() {
    let root = home_child("bound-root");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "inside")]))
        .add_node(2, regular(2));
    let locations = recorded_locations(
        ProtectedLocations {
            mount_roots: vec![root.clone()],
            ..ProtectedLocations::default()
        },
        &[(root.clone(), 1)],
    );

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        locations,
        false,
    );

    assert_eq!(refusals(&result), []);
    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert!(!result.roots[0].root_removed);
    assert_eq!(io.count("unlink"), 1);
    assert_eq!(io.count("remove_dir"), 0, "the mount root itself stays");
}

#[test]
fn a_kept_mount_root_still_refuses_the_app_inside_it() {
    let root = home_child("volume-app-root");
    let parent = root.parent().expect("parent").to_path_buf();
    let app = home_child("fake-app");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory_on(1, 2, vec![(2, "app"), (3, "mine")]),
        )
        .add_node(2, directory_on(2, 2, vec![(4, "data")]))
        .add_node(3, regular_on(3, 2))
        .add_node(4, regular_on(4, 2))
        .parent_mount(parent, 1);
    let locations = ProtectedLocations {
        app: vec![app.clone()],
        ..ProtectedLocations::default()
    }
    .record(Vec::new(), &[], &|path: &Path| {
        if path == app {
            Ok((2, 2))
        } else {
            Err(std::io::ErrorKind::NotFound.into())
        }
    })
    .expect("record the fake app location");

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        locations,
        false,
    );

    assert_eq!(
        refusals(&result),
        [(root.join("app"), FailureReason::AppFolder)]
    );
    assert_eq!(io.count("unlink"), 1, "the file beside the app");
    assert_eq!(
        io.count("remove_dir"),
        0,
        "neither the app nor the kept root is removed"
    );
    assert!(!result.roots[0].root_removed);
    assert_eq!(result.roots[0].status, RootStatus::Failed);
}

#[test]
fn a_kept_file_mount_root_is_never_renamed_or_removed() {
    let root = home_child("volume-file-root");
    let parent = root.parent().expect("parent").to_path_buf();
    let io = FakeIo::new()
        .root(root.clone(), 1, regular_on(1, 2))
        .parent_mount(parent, 1);

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::File)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(io.count("open_regular"), 1, "the content is overwritten");
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 0);
    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.clone(), FailureReason::ProtectedMountRoot, true)]
    );
    assert!(!result.roots[0].root_removed);
    assert_eq!(result.roots[0].status, RootStatus::Failed);
}

fn volume_root() -> PathBuf {
    PathBuf::from(if cfg!(windows) { r"Q:\" } else { "/" })
}

/// A volume holding a file, a folder with a file and a folder the system
/// keeps closed.
fn volume(root: &Path) -> FakeIo {
    FakeIo::new()
        .root(
            root.to_path_buf(),
            1,
            directory(1, vec![(2, "closed"), (3, "folder"), (5, "mine")]),
        )
        .add_node(2, directory(2, Vec::new()))
        .add_node(3, directory(3, vec![(4, "inner")]))
        .add_node(4, regular(4))
        .add_node(5, regular(5))
}

#[test]
fn a_filesystem_root_with_protection_off_keeps_itself_and_loses_its_contents() {
    let root = volume_root();
    let io = volume(&root);

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(refusals(&result), []);
    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert!(!result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_overwritten, 2);
    assert_eq!(io.count("unlink"), 2);
    assert_eq!(io.count("remove_dir"), 2, "the folders, never the root");
    assert!(!io.removed.lock().unwrap().contains(&1));
}

#[test]
fn a_filesystem_root_is_kept_when_the_system_reports_another_folder_for_it() {
    // A `subst` letter is a root by name while its handle names a folder.
    let root = volume_root();
    let mut io = volume(&root);
    io.reported.insert(1, home_child("behind-the-letter"));

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(refusals(&result), []);
    assert!(!result.roots[0].root_removed);
    assert!(!io.removed.lock().unwrap().contains(&1));
}

#[test]
fn a_refused_item_on_a_volume_does_not_stop_the_others() {
    let root = volume_root();
    let io = volume(&root).fail_directory(2);

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::Directory)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(
        refusals(&result),
        [(root.join("closed"), FailureReason::Io)]
    );
    assert_eq!(result.roots[0].status, RootStatus::Failed);
    assert_eq!(result.roots[0].files_overwritten, 2);
}

#[test]
fn a_filesystem_root_selected_as_a_file_is_refused_unchanged() {
    let root = volume_root();
    let io = volume(&root);

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::File)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(
        refusals(&result),
        [(root.clone(), FailureReason::KindMismatch)]
    );
    assert_nothing_changed(&io);
}

#[test]
fn a_cancelled_filesystem_root_counts_its_files_as_not_started() {
    let root = volume_root();
    let cancel = CancellationToken::new();
    let io = volume(&root).cancel_on_nth("enumerate", 1, cancel.clone());
    let directory = tempfile::tempdir().expect("temporary directory");

    let result = execute_roots(
        request(&[(&root, TargetKind::Directory)]),
        DeletionPolicy::default(),
        &Protection {
            locations: ProtectedLocations::default(),
            protect_system_files: false,
        },
        &io,
        &FakeShredder::new(),
        &JournalStore::at(directory.path().join("journal.json")),
        &NoopProgressReporter,
        &cancel,
        &automatic_classifier(),
    );

    assert_eq!(refusals(&result), []);
    assert_eq!(result.roots[0].status, RootStatus::NotStarted);
    assert_eq!(result.roots[0].files_not_started, 2);
    assert_nothing_changed(&io);
}

#[test]
fn a_read_only_file_is_cleared_for_the_overwrite_and_removed() {
    let root = home_child("read-only-file");
    let io = FakeIo::new().root(root.clone(), 1, regular(1)).read_only(1);
    let shredder = FakeShredder::new();

    let result = run(request(&[(&root, TargetKind::File)]), &io, &shredder);

    assert_eq!(refusals(&result), []);
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].status, RootStatus::Overwritten);
    assert_eq!(io.count("clear_read_only"), 1);
    assert_eq!(io.count("open_regular"), 1);
    assert_eq!(
        io.count("restore_read_only"),
        0,
        "a removed file needs no restore"
    );
    assert!(!io.still_read_only(1));
}

#[test]
fn read_only_folders_are_cleared_for_their_contents_and_removed() {
    let root = home_child("read-only-folder");
    let io = FakeIo::new()
        .root(
            root.clone(),
            1,
            directory(1, vec![(2, "locked"), (3, "file")]),
        )
        .read_only(1)
        .add_node(2, directory(2, vec![(4, "inside")]))
        .read_only(2)
        .add_node(3, regular(3))
        .add_node(4, regular(4))
        .read_only(4);
    let shredder = FakeShredder::new();

    let result = run(request(&[(&root, TargetKind::Directory)]), &io, &shredder);

    assert_eq!(refusals(&result), []);
    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].directories_removed, 2);
    assert_eq!(result.roots[0].files_overwritten, 2);
    assert_eq!(io.count("restore_read_only"), 0);
    assert_eq!(io.count("remove_dir"), 2);
    assert!(!io.still_read_only(2));
    assert!(!io.still_read_only(4));
}

#[test]
fn a_read_only_file_that_stays_gets_its_read_only_state_back() {
    let root = home_child("read-only-kept-file");
    let io = FakeIo::new()
        .root(root.clone(), 1, regular(1))
        .read_only(1)
        .fail_unlink();

    let result = run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.clone(), FailureReason::Io, true)]
    );
    assert!(!result.roots[0].root_removed);
    assert_eq!(io.count("clear_read_only"), 1);
    assert_eq!(io.count("restore_read_only"), 1);
    assert!(io.still_read_only(1), "the original mode must be back");
}

#[test]
fn a_read_only_folder_that_stays_gets_its_read_only_state_back() {
    let root = home_child("read-only-kept-folder");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "locked")]))
        .read_only(2)
        .add_node(2, directory(2, vec![(4, "blocked")]))
        .add_node(4, regular(4))
        .block_removal(4);

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(
            root.join("locked").join("blocked"),
            FailureReason::PermissionDenied,
            false
        )]
    );
    assert!(!result.roots[0].root_removed);
    assert_eq!(io.count("clear_read_only"), 2);
    assert_eq!(io.count("restore_read_only"), 1);
    assert!(
        io.still_read_only(2),
        "the locked folder must be read-only again"
    );
    assert_eq!(io.count("remove_dir"), 0);
}

#[test]
fn a_file_whose_read_only_state_cannot_be_cleared_is_not_opened() {
    let root = home_child("immutable-file");
    let io = FakeIo::new()
        .root(root.clone(), 1, regular(1))
        .refuse_read_only(1);

    let result = run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.clone(), FailureReason::PermissionDenied, false)]
    );
    assert!(!result.roots[0].root_removed);
    assert_eq!(io.count("clear_read_only"), 1);
    assert_eq!(io.count("open_regular"), 0);
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 0);
    assert_eq!(io.count("restore_read_only"), 0);
}

/// The refusal concerns only the folder's own mode, which the removals inside
/// it may not need, so each of them decides.
#[test]
fn a_folder_that_may_not_be_made_writable_still_has_its_contents_deleted() {
    let root = home_child("foreign-folder");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "inside")]))
        .add_node(2, regular(2))
        .refuse_read_only(1);

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(failed(&result.roots[0]), vec![]);
    assert!(result.roots[0].root_removed);
    assert_eq!(io.count("unlink"), 1);
    assert_eq!(io.count("remove_dir"), 1);
    assert_eq!(io.count("restore_read_only"), 0);
}

#[test]
fn a_folder_that_changed_before_it_was_made_writable_is_not_entered() {
    let root = home_child("swapped-folder");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "inside")]))
        .add_node(2, regular(2))
        .changed_before_clearing(1);

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.clone(), FailureReason::Changed, false)]
    );
    assert_eq!(io.count("enumerate"), 0);
    assert_eq!(io.count("unlink"), 0);
    assert_eq!(io.count("remove_dir"), 0);
}

#[test]
fn a_read_only_file_mount_root_that_is_kept_gets_its_read_only_state_back() {
    let root = home_child("volume-read-only-file-root");
    let parent = root.parent().expect("parent").to_path_buf();
    let io = FakeIo::new()
        .root(root.clone(), 1, regular_on(1, 2))
        .read_only(1)
        .parent_mount(parent, 1);

    let result = run_protected(
        &io,
        request(&[(&root, TargetKind::File)]),
        ProtectedLocations::default(),
        false,
    );

    assert_eq!(
        failed(&result.roots[0]),
        vec![(root.clone(), FailureReason::ProtectedMountRoot, true)]
    );
    assert!(!result.roots[0].root_removed);
    assert_eq!(io.count("restore_read_only"), 1);
    assert!(io.still_read_only(1), "the kept mount root keeps its mode");
    assert_eq!(io.count("rename"), 0);
    assert_eq!(io.count("unlink"), 0);
}

/// Crash recovery and the batched removal it has to undo.
mod recovery;

#[test]
fn content_written_while_a_file_waits_is_never_reported_overwritten() {
    for unreadable in [false, true] {
        let root = home_child("changed-while-waiting");
        let io = FakeIo::new()
            .root(
                root.clone(),
                1,
                directory(1, vec![(2, "first"), (3, "second")]),
            )
            .add_node(2, regular(2))
            .add_node(3, regular(3));
        let io = if unreadable {
            io.unreadable_while_waiting(2)
        } else {
            io.written_while_waiting(2)
        };

        let result = run(
            request(&[(&root, TargetKind::Directory)]),
            &io,
            &FakeShredder::new(),
        );

        let outcome = &result.roots[0];
        assert!(outcome.root_removed, "{:?}", outcome.failures);
        assert_eq!(outcome.files_overwritten, 1);
        assert_eq!(outcome.files_may_be_recoverable, 1);
        assert_eq!(
            outcome.recoverable_reasons,
            [ReasonCountDto {
                reason: RecoverableReason::ChangedAfterOverwrite,
                count: 1
            }]
        );
    }
}

#[test]
fn content_written_into_a_selected_file_before_its_removal_is_not_reported_overwritten() {
    let root = home_child("changed-selected-file");
    let io = FakeIo::new()
        .root(root.clone(), 1, regular(1))
        .written_while_waiting(1);

    let result = run(
        request(&[(&root, TargetKind::File)]),
        &io,
        &FakeShredder::new(),
    );

    assert!(result.roots[0].root_removed);
    assert_eq!(result.roots[0].files_overwritten, 0);
    assert_eq!(result.roots[0].files_may_be_recoverable, 1);
}

/// A folder with `count` files, at handles 2 and up.
fn folder_of(root: &Path, count: u64) -> FakeIo {
    let names: Vec<String> = (2..count + 2)
        .map(|handle| format!("file-{handle}"))
        .collect();
    let children = (2..count + 2)
        .zip(&names)
        .map(|(handle, name)| (handle, name.as_str()))
        .collect();
    (2..count + 2).fold(
        FakeIo::new().root(root.to_path_buf(), 1, directory(1, children)),
        |io, handle| io.add_node(handle, regular(u128::from(handle))),
    )
}

#[test]
fn the_files_before_a_subfolder_are_removed_before_it_is_entered() {
    let root = home_child("flush-before-subfolder");
    let io = FakeIo::new()
        .root(root.clone(), 1, directory(1, vec![(2, "file"), (3, "sub")]))
        .add_node(2, regular(2))
        .add_node(3, directory(3, vec![(4, "inner")]))
        .add_node(4, regular(4));

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    assert!(result.roots[0].root_removed);
    let calls = io.events.lock().unwrap().calls.clone();
    let inner_opened = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| *call == "open_regular")
        .nth(1)
        .expect("the inner file is opened")
        .0;
    let first_unlink = calls.iter().position(|call| call == "unlink").unwrap();
    assert!(first_unlink < inner_opened, "{calls:?}");
}

#[test]
fn a_queued_file_that_vanished_is_reported_and_does_not_keep_its_folder() {
    let root = home_child("vanished-while-waiting");
    let io = folder_of(&root, 2).vanishing_while_waiting(2);

    let result = run(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
    );

    let outcome = &result.roots[0];
    assert!(outcome.root_removed, "{:?}", outcome.failures);
    assert_eq!(outcome.files_failed, 1);
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].reason, FailureReason::NotFound);
}

#[test]
fn a_stop_removes_the_files_already_overwritten_and_starts_no_other() {
    let root = home_child("stop-with-queued-files");
    let token = CancellationToken::new();
    let io = folder_of(&root, 4).cancel_on_nth("open_regular", 3, token.clone());
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));

    let result = run_full(
        request(&[(&root, TargetKind::Directory)]),
        DeletionPolicy::default(),
        &io,
        &FakeShredder::new(),
        &journal,
        &NoopProgressReporter,
        &token,
        &automatic_classifier(),
    );

    let outcome = &result.roots[0];
    assert_eq!(outcome.files_overwritten, 3);
    assert_eq!(outcome.files_not_started, 1);
    assert!(!outcome.root_removed);
    assert_eq!(io.count("unlink"), 3);
    assert!(journal.read().expect("journal").is_empty());
}

#[test]
fn one_file_that_cannot_be_renamed_or_removed_does_not_stop_its_batch() {
    let root = home_child("partial-batch");
    let io = folder_of(&root, 3).fail_rename_of(2).fail_unlink_of(3);
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));

    let result = run_with_journal(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
        &journal,
    );

    let outcome = &result.roots[0];
    assert_eq!(outcome.files_overwritten, 1);
    assert_eq!(outcome.files_failed, 2);
    assert!(!outcome.root_removed);
    // Both are back under their own names, so neither needs a record.
    assert!(journal.read().expect("journal").is_empty());
}

#[test]
fn an_unsynced_batch_removal_keeps_the_records_and_claims_nothing() {
    let root = home_child("batch-sync-failure");
    // The first sync follows the renames, the second the removals.
    let io = folder_of(&root, 3).fail_sync_at(2);
    let directory = tempfile::tempdir().expect("temporary directory");
    let journal = JournalStore::at(directory.path().join("journal.json"));

    let result = run_with_journal(
        request(&[(&root, TargetKind::Directory)]),
        &io,
        &FakeShredder::new(),
        &journal,
    );

    let outcome = &result.roots[0];
    assert_eq!(outcome.files_overwritten, 0);
    assert_eq!(outcome.files_may_be_recoverable, 3);
    assert_eq!(
        outcome.recoverable_reasons,
        [ReasonCountDto {
            reason: RecoverableReason::RemovalNotConfirmed,
            count: 3
        }]
    );
    assert_eq!(journal.read().expect("journal").len(), 3);
}
