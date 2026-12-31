use super::{OpenFileShredder, Removal, SecureTreeIo};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::engine::OverwriteState;
use crate::shredder::errors::ShredError;
use crate::shredder::journal::{self, JournalEntry, JournalStore, RenameRecords};
use crate::shredder::policy::{Place, Protection};
use crate::shredder::storage;
use crate::shredder::traits::{FileStep, ProgressReporter};
use crate::shredder::types::{
    validate_storage_for_method, BatchRootResult, DeletionPolicy, ExecuteRootRequest,
    ExecuteRootsRequest, FailureReason, FileFailureDto, FileOutcome, MediaType, ReasonCountDto,
    RecoverableReason, RootResultDto, RootStatus, TargetKind, WriteCheckOutcome,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

pub const MAX_DEPTH: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DirHandle {
    id: u64,
}

impl DirHandle {
    pub(crate) fn new(id: u64) -> Self {
        Self { id }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn as_node(&self) -> NodeHandle {
        NodeHandle::new(self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NodeHandle {
    id: u64,
}

impl NodeHandle {
    pub(crate) fn new(id: u64) -> Self {
        Self { id }
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn as_dir(&self) -> DirHandle {
        DirHandle::new(self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildName(OsString);

impl ChildName {
    pub(crate) fn new(name: OsString) -> Self {
        Self(name)
    }

    pub(crate) fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NodeKind {
    RegularFile,
    Directory,
    Link,
    // Windows has no special files.
    #[cfg_attr(windows, allow(dead_code))]
    Special,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NodeIdentity {
    id: u128,
    mount_id: u64,
    kind: NodeKind,
}

impl NodeIdentity {
    pub(crate) fn new(id: u128, mount_id: u64, kind: NodeKind) -> Self {
        Self { id, mount_id, kind }
    }

    #[cfg(test)]
    pub(crate) fn regular(id: u128, mount_id: u64) -> Self {
        Self::new(id, mount_id, NodeKind::RegularFile)
    }

    #[cfg(test)]
    pub(crate) fn directory(id: u128, mount_id: u64) -> Self {
        Self::new(id, mount_id, NodeKind::Directory)
    }

    #[cfg(test)]
    pub(crate) fn link(id: u128, mount_id: u64) -> Self {
        Self::new(id, mount_id, NodeKind::Link)
    }

    #[cfg(test)]
    pub(crate) fn special(id: u128, mount_id: u64) -> Self {
        Self::new(id, mount_id, NodeKind::Special)
    }

    pub(crate) fn id(&self) -> u128 {
        self.id
    }

    pub(crate) fn mount_id(&self) -> u64 {
        self.mount_id
    }

    pub(crate) fn kind(&self) -> NodeKind {
        self.kind
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RenamedNode;

impl RenamedNode {
    pub(crate) fn new() -> Self {
        Self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileShredRequest {
    diagnostic_path: PathBuf,
}

impl FileShredRequest {
    pub(crate) fn new(diagnostic_path: PathBuf) -> Self {
        Self { diagnostic_path }
    }

    pub(crate) fn diagnostic_path(&self) -> &Path {
        &self.diagnostic_path
    }
}

/// Structured outcome of one file's overwrite.
///
/// `overwrite_state` is the authoritative decision field: `NotStarted` means
/// the target is intact (no journal/rename), `Partial` and `Completed` both
/// proceed to removal.
#[derive(Debug)]
pub(crate) struct FileShredResult {
    pub(crate) overwrite_state: OverwriteState,
    pub(crate) write_check_status: WriteCheckOutcome,
    pub(crate) bytes_shredded: u64,
    pub(crate) issues: Vec<ShredError>,
    /// Why this file's storage cannot be overwritten in place, if it cannot.
    pub(crate) recoverable: Option<RecoverableReason>,
}

// Grew with the M7 per-volume `classify_media` callback (the test wrapper
// `run_full` mirrors this signature).
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_roots(
    request: ExecuteRootsRequest,
    policy: DeletionPolicy,
    protection: &Protection,
    io: &dyn SecureTreeIo,
    file_shredder: &dyn OpenFileShredder,
    journal: &JournalStore,
    progress: &dyn ProgressReporter,
    cancel: &CancellationToken,
    classify_media: &dyn Fn(&Path) -> Result<MediaType, ShredError>,
) -> BatchRootResult {
    let roots = request.roots;
    let order = RootOrder::of(&roots);
    let mut run = Run {
        policy,
        protection,
        io,
        file_shredder,
        journal,
        progress,
        cancel,
        classify_media,
        media: HashMap::new(),
        parent: None,
        skip: HashSet::new(),
        skip_identities: HashSet::new(),
        exact: false,
        chosen: None,
        above: Vec::new(),
        expected: None,
    };
    let mut results: Vec<Option<RootResultDto>> = roots.iter().map(|_| None).collect();
    let mut walked: Vec<Option<NodeIdentity>> = vec![None; roots.len()];
    for &index in &order.run {
        let request = &roots[index];
        let mut tally = Tally::default();
        if order.duplicate[index] {
            run.fail_root(
                &mut tally,
                request,
                Path::new(&request.path),
                &ShredError::refused(FailureReason::DuplicateTarget, "the same path twice"),
            );
            results[index] = Some(tally.finish(request, false, false, None));
            continue;
        }
        // Roots selected inside this one that really ran are left alone by the
        // walk, which takes over their worst status. The path spelling and
        // the item identity both find them, so another case on a
        // case-insensitive folder does not make the walk try them again.
        run.skip = order.nested[index]
            .iter()
            .filter(|&&nested| walked[nested].is_some())
            .map(|&nested| order.keys[nested].clone())
            .collect();
        run.skip_identities = order.nested[index]
            .iter()
            .filter_map(|&nested| walked[nested])
            .collect();
        let inherited = order.nested[index]
            .iter()
            .filter_map(|&nested| results[nested].as_ref().map(|result| result.status))
            .max();
        let outcome = run.root(request, Path::new(&request.path), &mut tally);
        walked[index] = outcome.identity;
        results[index] =
            Some(tally.finish(request, outcome.root_removed, outcome.on_ssd, inherited));
    }
    run.release_parent();

    BatchRootResult {
        run_id: new_run_id(),
        roots: results.into_iter().flatten().collect(),
    }
}

mod below;

/// Deletes reviewed items one at a time: each only while it is still the item
/// with the expected identity, and a folder only when it is empty. Nothing is
/// walked, and a file is not written before its crash record is stored.
pub(crate) struct ExactRun<'a>(Run<'a>);

impl<'a> ExactRun<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        policy: DeletionPolicy,
        protection: &'a Protection,
        io: &'a dyn SecureTreeIo,
        file_shredder: &'a dyn OpenFileShredder,
        journal: &'a dyn RenameRecords,
        progress: &'a dyn ProgressReporter,
        cancel: &'a CancellationToken,
        classify_media: &'a dyn Fn(&Path) -> Result<MediaType, ShredError>,
    ) -> Self {
        Self(Run {
            policy,
            protection,
            io,
            file_shredder,
            journal,
            progress,
            cancel,
            classify_media,
            media: HashMap::new(),
            parent: None,
            skip: HashSet::new(),
            skip_identities: HashSet::new(),
            exact: true,
            chosen: None,
            above: Vec::new(),
            expected: None,
        })
    }

    /// `path` is what is opened; the request's own path only names the item in
    /// the result. `chosen` is what the user chose and `path` lies in; no mount
    /// below it is entered. `expected` is the item's volume and file number.
    pub(crate) fn delete(
        &mut self,
        request: &ExecuteRootRequest,
        path: &Path,
        chosen: &Path,
        expected: (u64, u128),
    ) -> RootResultDto {
        self.0.chosen = Some(chosen.to_path_buf());
        self.0.expected = Some(expected);
        let mut tally = Tally::default();
        let outcome = self.0.root(request, path, &mut tally);
        // Someone else may delete the folder next, and an open handle can keep
        // it there on Windows.
        self.0.release_parent();
        tally.finish(request, outcome.root_removed, outcome.on_ssd, None)
    }
}

/// An identifier for one run. It only tells runs apart, so a failed random
/// source leaves it zeroed instead of stopping the deletion.
pub(crate) fn new_run_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::getrandom(&mut bytes);
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

/// Exact path components for comparing selected roots. `OsString` keeps names
/// that are not Unicode apart.
type PathKey = Vec<OsString>;

fn path_key(path: &Path) -> PathKey {
    path.components()
        .map(|component| component.as_os_str().to_os_string())
        .collect()
}

/// Path components for ordering selected roots. On Windows the usual
/// filesystem ignores case, so a selected root still runs before the root that
/// contains it when the two were typed with different case. Deletion never uses
/// it to decide that two names are equal; the app uses it to count once.
pub fn folded_path_key(path: &Path) -> PathKey {
    path.components()
        .map(|component| {
            let part = component.as_os_str();
            if cfg!(windows) {
                part.to_ascii_lowercase()
            } else {
                part.to_os_string()
            }
        })
        .collect()
}

/// Which roots run when: a root selected inside another runs before it.
struct RootOrder {
    keys: Vec<PathKey>,
    duplicate: Vec<bool>,
    /// For each root, the roots whose nearest selected ancestor it is.
    nested: Vec<Vec<usize>>,
    run: Vec<usize>,
}

impl RootOrder {
    fn of(roots: &[ExecuteRootRequest]) -> Self {
        let keys: Vec<PathKey> = roots
            .iter()
            .map(|root| path_key(Path::new(&root.path)))
            .collect();
        let folded: Vec<PathKey> = roots
            .iter()
            .map(|root| folded_path_key(Path::new(&root.path)))
            .collect();
        let mut first: HashMap<&[OsString], usize> = HashMap::new();
        let duplicate: Vec<bool> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| *first.entry(key.as_slice()).or_insert(index) != index)
            .collect();
        let mut first_folded: HashMap<&[OsString], usize> = HashMap::new();
        for (index, key) in folded.iter().enumerate() {
            if !duplicate[index] {
                first_folded.entry(key.as_slice()).or_insert(index);
            }
        }
        let mut nested = vec![Vec::new(); roots.len()];
        let mut top = vec![true; roots.len()];
        for (index, key) in folded.iter().enumerate() {
            if duplicate[index] {
                continue;
            }
            let ancestor = (1..key.len())
                .rev()
                .find_map(|length| first_folded.get(&key[..length]));
            if let Some(&ancestor) = ancestor {
                nested[ancestor].push(index);
                top[index] = false;
            }
        }

        // Request order, except that nested roots come before their ancestor.
        // Consecutive roots otherwise stay consecutive, so they share one
        // opened parent.
        let mut run = Vec::with_capacity(roots.len());
        for index in (0..roots.len()).filter(|&index| top[index]) {
            Self::descendants_first(index, &nested, &mut run);
        }
        Self {
            keys,
            duplicate,
            nested,
            run,
        }
    }

    fn descendants_first(index: usize, nested: &[Vec<usize>], run: &mut Vec<usize>) {
        for &inner in &nested[index] {
            Self::descendants_first(inner, nested, run);
        }
        run.push(index);
    }
}

/// What one root's walk found.
#[derive(Default)]
struct Tally {
    files_overwritten: u64,
    files_may_be_recoverable: u64,
    files_failed: u64,
    files_not_started: u64,
    directories_removed: u64,
    links_removed: u64,
    bytes_overwritten: u64,
    write_check: Option<WriteCheckOutcome>,
    reasons: BTreeMap<RecoverableReason, u64>,
    failures: Vec<FileFailureDto>,
    /// Stop left something of this root untouched, files or not.
    stopped: bool,
}

impl Tally {
    fn fail(&mut self, path: &Path, error: &ShredError, content_overwritten: bool) {
        self.failures.push(FileFailureDto {
            path: path.to_string_lossy().into_owned(),
            reason: error.failure_reason(),
            content_overwritten,
            detail: error.to_string(),
        });
    }

    fn recoverable(&mut self, reason: Option<RecoverableReason>) {
        if let Some(reason) = reason {
            *self.reasons.entry(reason).or_default() += 1;
        }
    }

    fn finish(
        self,
        request: &ExecuteRootRequest,
        root_removed: bool,
        on_ssd: bool,
        inherited: Option<RootStatus>,
    ) -> RootResultDto {
        let own = if !self.failures.is_empty() {
            RootStatus::Failed
        } else if self.stopped || self.files_not_started > 0 {
            RootStatus::NotStarted
        } else if !self.reasons.is_empty() {
            RootStatus::MayBeRecoverable
        } else {
            RootStatus::Overwritten
        };
        RootResultDto {
            target_id: request.target_id.clone(),
            requested_path: request.path.clone(),
            kind: request.kind,
            status: inherited.map_or(own, |inherited| own.max(inherited)),
            root_removed,
            files_overwritten: self.files_overwritten,
            files_may_be_recoverable: self.files_may_be_recoverable,
            files_failed: self.files_failed,
            files_not_started: self.files_not_started,
            directories_removed: self.directories_removed,
            links_removed: self.links_removed,
            bytes_overwritten: self.bytes_overwritten,
            write_check: self.write_check.unwrap_or(WriteCheckOutcome::NotRun),
            recoverable_reasons: self
                .reasons
                .into_iter()
                .map(|(reason, count)| ReasonCountDto { reason, count })
                .collect(),
            failures: self.failures,
            on_ssd,
        }
    }
}

/// An inspected item and where it sits.
struct Item<'a> {
    parent: DirHandle,
    node: NodeHandle,
    identity: NodeIdentity,
    path: &'a Path,
    /// Directory depth below the root.
    depth: usize,
    /// False on FAT32 and exFAT: one handle is held to removal, nothing is
    /// renamed and no journal record is written.
    stable_ids: bool,
    /// What the volume allows for entries without content to overwrite.
    volume: Option<RecoverableReason>,
    /// Where its children are, for the protection check.
    place: Place,
    /// Where the item itself is.
    within: Place,
    /// A selected mount root the setting allows: its contents are deleted and
    /// its own entry stays.
    mount_root: bool,
}

/// The name is gone, and whether its removal was confirmed durable.
struct Removed {
    gone: bool,
    confirmed: bool,
    /// The content was not shown to be what the overwrite left.
    changed: bool,
}

/// Size and write time. Our own rename and restored read-only state leave both
/// alone, unlike the change time.
type ContentState = (u64, SystemTime);

/// Why an item was not removed, and the path its name has now.
struct FailedRemoval {
    path: PathBuf,
    error: ShredError,
    /// The file is durably at its original name, so its record says nothing.
    settled: bool,
}

/// The name a file gets before it is removed, and its crash record.
type Record = (OsString, JournalEntry);

/// An overwritten file that still has to be renamed and unlinked.
struct Queued {
    path: PathBuf,
    identity: NodeIdentity,
    /// What the overwrite left, None when it could not be read.
    state: Option<ContentState>,
    /// Where the file is, for the protection check.
    within: Place,
    /// The handle the file was overwritten through, when the file is removed
    /// before that handle is closed.
    held: Option<NodeHandle>,
    /// Its read-only state was cleared and comes back if the file stays.
    read_only: bool,
    overwritten: bool,
    /// Why the content may be recoverable even after a confirmed removal.
    reason: Option<RecoverableReason>,
    /// Stored before the overwrite, in an exact run.
    record: Option<Record>,
}

/// What one selected root's run established.
struct RootOutcome {
    root_removed: bool,
    /// The identity of the root's own item, None when it was refused before
    /// the walk handled it.
    identity: Option<NodeIdentity>,
    on_ssd: bool,
}

impl Removed {
    fn presence(&self) -> Presence {
        if self.gone {
            Presence::Gone
        } else {
            Presence::Unconfirmed
        }
    }
}

/// What the walk established about an item's name after handling it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
    /// The name is gone.
    Gone,
    /// The removal call accepted the item but did not confirm the name is gone.
    Unconfirmed,
    /// The item is still there.
    Left,
    /// The file is removed together with the others of its folder.
    Queued,
}

impl RootOutcome {
    fn not_walked() -> Self {
        Self {
            root_removed: false,
            identity: None,
            on_ssd: false,
        }
    }
}

struct Run<'a> {
    policy: DeletionPolicy,
    protection: &'a Protection,
    io: &'a dyn SecureTreeIo,
    file_shredder: &'a dyn OpenFileShredder,
    journal: &'a dyn RenameRecords,
    progress: &'a dyn ProgressReporter,
    cancel: &'a CancellationToken,
    classify_media: &'a dyn Fn(&Path) -> Result<MediaType, ShredError>,
    media: HashMap<u64, MediaType>,
    /// The last root's parent, kept so that consecutive file roots of one
    /// folder open it once.
    parent: Option<(PathBuf, DirHandle, NodeIdentity, Place)>,
    /// Roots selected inside the current one, by requested path.
    skip: HashSet<PathKey>,
    /// The same roots by item identity, for another spelling of the name.
    skip_identities: HashSet<NodeIdentity>,
    /// Only the selected items themselves, as in [`ExactRun`].
    exact: bool,
    /// What the user chose and the current root lies in, for an [`ExactRun`].
    chosen: Option<PathBuf>,
    /// The folders opened on the way from there to `parent`.
    above: Vec<DirHandle>,
    /// The identity the current root must have.
    expected: Option<(u64, u128)>,
}

impl Run<'_> {
    fn release_parent(&mut self) {
        if let Some((_, handle, ..)) = self.parent.take() {
            self.io.close(&handle.as_node());
        }
        for handle in self.above.drain(..).rev() {
            self.io.close(&handle.as_node());
        }
    }

    /// Open the folder that holds a root and check every directory passed on
    /// the way.
    fn open_parent(&mut self, path: &Path) -> Result<(DirHandle, NodeIdentity, Place), ShredError> {
        if let Some((cached, handle, identity, place)) = &self.parent {
            if cached == path {
                return Ok((*handle, *identity, *place));
            }
        }
        self.release_parent();
        let (handle, identity, place) = match self.chosen.clone() {
            Some(chosen) if path.starts_with(&chosen) => self.open_below(&chosen, path)?,
            _ => self.open_by_path(path)?,
        };
        self.parent = Some((path.to_path_buf(), handle, identity, place));
        Ok((handle, identity, place))
    }

    fn open_by_path(&self, path: &Path) -> Result<(DirHandle, NodeIdentity, Place), ShredError> {
        let handle = self.io.open_dir_nofollow(path)?;
        let identity = match self.io.identity(&handle.as_node()) {
            Ok(identity) if identity.kind() == NodeKind::Directory => identity,
            other => {
                self.io.close(&handle.as_node());
                other?;
                return Err(ShredError::refused(
                    FailureReason::Changed,
                    "file root parent is not a directory",
                ));
            }
        };
        let place = match self.enter(&handle) {
            Ok(place) => place,
            Err(error) => {
                self.io.close(&handle.as_node());
                return Err(error);
            }
        };
        Ok((handle, identity, place))
    }

    fn enter(&self, dir: &DirHandle) -> Result<Place, ShredError> {
        let ancestors: Vec<_> = self
            .io
            .ancestors(dir)?
            .iter()
            .map(|identity| (identity.mount_id(), identity.id()))
            .collect();
        self.protection
            .locations
            .enter(&ancestors)
            .map_err(protected)
    }

    /// The protection check on the handle deletion is about to use. Returns
    /// where the children of the item are.
    fn check_protection(
        &self,
        node: &NodeHandle,
        identity: NodeIdentity,
        place: Place,
        stable_ids: bool,
    ) -> Result<Place, ShredError> {
        self.protection
            .locations
            .check_child(
                place,
                (identity.mount_id(), identity.id()),
                &self.io.reported_path(node)?,
                !stable_ids,
                self.protection.protect_system_files,
            )
            .map_err(protected)
    }

    fn fail_root(
        &self,
        tally: &mut Tally,
        request: &ExecuteRootRequest,
        path: &Path,
        error: &ShredError,
    ) {
        if request.kind == TargetKind::File {
            self.fail_file(tally, path, error, false);
        } else {
            tally.fail(path, error, false);
        }
    }

    fn fail_file(&self, tally: &mut Tally, path: &Path, error: &ShredError, overwritten: bool) {
        tally.files_failed += 1;
        tally.fail(path, error, overwritten);
        self.progress.on_file_result(
            path,
            FileOutcome::Failed,
            None,
            Some(error.failure_reason()),
        );
    }

    /// Open, check and delete one selected root.
    fn root(
        &mut self,
        request: &ExecuteRootRequest,
        path: &Path,
        tally: &mut Tally,
    ) -> RootOutcome {
        if let Err(error) = validate_root_path(path, self.protection) {
            self.fail_root(tally, request, path, &error);
            return RootOutcome::not_walked();
        }
        // A filesystem root has no containing directory: it is opened itself
        // and, being a mount root, never renamed or removed.
        let (parent_path, name) = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => (parent, Some(name)),
            _ => (path, None),
        };
        let (parent, parent_identity, place) = match self.open_parent(parent_path) {
            Ok(parent) => parent,
            Err(_) if self.cancel.is_cancelled() => {
                tally.stopped = true;
                return RootOutcome::not_walked();
            }
            Err(error) => {
                self.fail_root(tally, request, path, &error);
                return RootOutcome::not_walked();
            }
        };
        // Walking a filesystem root counts what a cancellation leaves.
        if let (true, Some(name)) = (self.cancel.is_cancelled(), name) {
            tally.stopped = true;
            tally.files_not_started += if self.exact {
                u64::from(request.kind == TargetKind::File)
            } else {
                self.count(parent, parent_identity.mount_id(), name, path, 0)
            };
            return RootOutcome::not_walked();
        }

        // An item inside what was chosen is opened as the walk of a chosen
        // folder opens its children: not into a mount.
        let below = self
            .chosen
            .as_ref()
            .is_some_and(|chosen| parent_path.starts_with(chosen));
        let inspected = match name {
            Some(name) if below => self.io.inspect(&parent, name),
            Some(name) => self.io.inspect_root(&parent, name),
            None => Ok(parent.as_node()),
        };
        let node = match inspected {
            Ok(node) => node,
            Err(error) => {
                self.fail_root(tally, request, path, &error);
                return RootOutcome::not_walked();
            }
        };
        let within = place;
        let checked = self.check_root(
            request,
            path,
            &node,
            parent,
            parent_identity,
            place,
            name.is_none(),
        );
        let outcome = match checked {
            Ok((identity, on_ssd, stable_ids, place, mount_root)) => {
                // A mounted volume's root is not on the volume of the folder
                // that holds it.
                let folder = if mount_root && identity.kind() == NodeKind::Directory {
                    node.as_dir()
                } else {
                    parent
                };
                let volume = self.io.volume_expectation(&folder);
                let gone = self.item(
                    &Item {
                        parent,
                        node,
                        identity,
                        path,
                        depth: 0,
                        stable_ids,
                        volume,
                        place,
                        within,
                        mount_root,
                    },
                    None,
                    tally,
                ) == Presence::Gone;
                RootOutcome {
                    root_removed: gone,
                    identity: Some(identity),
                    on_ssd,
                }
            }
            Err(error) => {
                self.fail_root(tally, request, path, &error);
                RootOutcome::not_walked()
            }
        };
        // The handle of a filesystem root is the cached parent's.
        if name.is_some() {
            self.io.close(&node);
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn check_root(
        &mut self,
        request: &ExecuteRootRequest,
        path: &Path,
        node: &NodeHandle,
        parent: DirHandle,
        parent_identity: NodeIdentity,
        place: Place,
        filesystem_root: bool,
    ) -> Result<(NodeIdentity, bool, bool, Place, bool), ShredError> {
        let identity = self.io.identity(node)?;
        // On the handle every later step uses or is compared with.
        if self
            .expected
            .is_some_and(|expected| expected != (identity.mount_id(), identity.id()))
        {
            return Err(ShredError::refused(
                FailureReason::Changed,
                "not the item that was reviewed",
            ));
        }
        validate_root_kind(request.kind, identity.kind())?;
        let mount_crossing = filesystem_root || identity.mount_id() != parent_identity.mount_id();
        let stable_ids = self.io.has_stable_ids(&parent)?;
        // A mount root the setting allows keeps its own entry while its
        // contents are deleted.
        let (place, mount_root) = self
            .protection
            .locations
            .check_root(
                place,
                (identity.mount_id(), identity.id()),
                &self.io.reported_path(node)?,
                !stable_ids,
                self.protection.protect_system_files,
                mount_crossing,
            )
            .map_err(protected)?;
        // Classifying a link would follow it, possibly to another volume, and
        // the answer counts for the whole volume it is on.
        let media_at = match identity.kind() {
            NodeKind::Link => path.parent().unwrap_or(path),
            _ => path,
        };
        let on_ssd = self.check_media(path, media_at, identity.mount_id())?;
        Ok((identity, on_ssd, stable_ids, place, mount_root))
    }

    /// One classification per volume. The legacy 3-pass method needs a
    /// confirmed HDD and fails closed; otherwise media only labels the result.
    fn check_media(
        &mut self,
        path: &Path,
        media_at: &Path,
        mount_id: u64,
    ) -> Result<bool, ShredError> {
        let media = match self.media.get(&mount_id) {
            Some(media) => *media,
            None => {
                let media = match (self.classify_media)(media_at) {
                    Ok(media) => media,
                    Err(error) if self.policy.requires_hdd() => {
                        return Err(ShredError::refused(
                            FailureReason::UnsupportedMethod,
                            error.to_string(),
                        ))
                    }
                    Err(_) => MediaType::Unknown,
                };
                self.media.insert(mount_id, media);
                media
            }
        };
        if self.policy.requires_hdd() {
            // The pure rule reports an empty path; re-raise it with the root
            // path so the structured error points at the real target (M11).
            if let Err(ShredError::UnsupportedStorageForMethod { method, media, .. }) =
                validate_storage_for_method(self.policy.method, media)
            {
                return Err(ShredError::UnsupportedStorageForMethod {
                    path: path.to_path_buf(),
                    method,
                    media,
                });
            }
        }
        Ok(media == MediaType::Ssd)
    }

    /// Delete one inspected item. Returns what is known about its name
    /// afterwards.
    fn item(
        &self,
        item: &Item<'_>,
        queue: Option<&mut Vec<Queued>>,
        tally: &mut Tally,
    ) -> Presence {
        match item.identity.kind() {
            NodeKind::RegularFile => self.file(item, queue, tally),
            NodeKind::Directory => self.directory(item, tally),
            NodeKind::Link => self.link(item, tally),
            NodeKind::Special => {
                tally.fail(
                    item.path,
                    &ShredError::refused(
                        FailureReason::SpecialFile,
                        "special files are not safe execution targets",
                    ),
                    false,
                );
                Presence::Left
            }
        }
    }

    fn link(&self, item: &Item<'_>, tally: &mut Tally) -> Presence {
        self.progress.on_step(item.path, FileStep::Remove);
        match self.io.unlink_leaf(&item.parent, &item.node) {
            Ok(removal) => {
                let presence = self.settle(item, removal, tally);
                tally.links_removed += u64::from(presence == Presence::Gone);
                presence
            }
            Err(error) => {
                tally.fail(item.path, &error, false);
                Presence::Left
            }
        }
    }

    /// Note why a removed folder or link may be recoverable. Returns what is
    /// known about its name.
    fn settle(&self, item: &Item<'_>, removal: Removal, tally: &mut Tally) -> Presence {
        let removed = self.confirm(&item.parent, removal);
        tally.recoverable(if removed.confirmed {
            item.volume
        } else {
            Some(RecoverableReason::RemovalNotConfirmed)
        });
        removed.presence()
    }

    fn confirm(&self, parent: &DirHandle, removal: Removal) -> Removed {
        removed(removal, self.io.sync_parent(parent).is_ok(), false)
    }

    fn directory(&self, item: &Item<'_>, tally: &mut Tally) -> Presence {
        if item.depth >= MAX_DEPTH {
            tally.fail(
                item.path,
                &ShredError::refused(
                    FailureReason::TooDeep,
                    format!("directory depth limit ({MAX_DEPTH}) exceeded"),
                ),
                false,
            );
            return Presence::Left;
        }
        let read_only = match self.io.clear_read_only(&item.node) {
            Ok(cleared) => cleared,
            // The refusal concerns the folder's own mode, which the removals
            // inside it may not need; each of them decides.
            Err(error) if error.failure_reason() == FailureReason::PermissionDenied => false,
            Err(error) => {
                tally.fail(item.path, &error, false);
                return Presence::Left;
            }
        };
        let presence = self.directory_contents(item, tally);
        if presence == Presence::Left && read_only {
            if let Err(error) = self.io.restore_read_only(&item.node) {
                tally.fail(item.path, &error, false);
            }
        }
        presence
    }

    fn directory_contents(&self, item: &Item<'_>, tally: &mut Tally) -> Presence {
        let (dir, names) = match self.list(&item.node) {
            Ok(listed) => listed,
            Err(error) => {
                tally.fail(item.path, &error, false);
                return Presence::Left;
            }
        };

        if self.exact && !names.is_empty() {
            tally.fail(
                item.path,
                &ShredError::refused(FailureReason::FolderNotEmpty, "the folder is not empty"),
                false,
            );
            return Presence::Left;
        }

        let mut leftovers = false;
        // One journal write and two folder syncs serve all of its files.
        let mut queue = Vec::new();
        for name in names {
            let name = name.as_os_str();
            let path = item.path.join(name);
            if !self.skip.is_empty() && self.skip.contains(&path_key(&path)) {
                leftovers = true;
                continue;
            }
            if self.cancel.is_cancelled() {
                tally.stopped = true;
                tally.files_not_started +=
                    self.count(dir, item.identity.mount_id(), name, &path, item.depth + 1);
                leftovers = true;
                continue;
            }
            leftovers |= self.child(item, dir, name, &path, &mut queue, tally) == Presence::Left;
        }
        // A Stop finishes what was already overwritten.
        leftovers |= self.remove_queued(dir, &queue, tally) == Presence::Left;

        // Its children already say why a folder stays; no extra line.
        if leftovers {
            return Presence::Left;
        }
        if self.cancel.is_cancelled() {
            tally.stopped = true;
            return Presence::Left;
        }
        match self.io.overwrite_folder_streams(&dir, self.policy) {
            Ok(reason) => tally.recoverable(reason),
            Err(error) => {
                tally.fail(item.path, &error, false);
                return Presence::Left;
            }
        }
        if item.mount_root {
            // A selected mount root stays in place; its contents are deleted.
            return Presence::Left;
        }
        self.progress.on_step(item.path, FileStep::Remove);
        match self.io.remove_empty_dir(&item.parent, &item.node) {
            Ok(removal) => {
                let presence = self.settle(item, removal, tally);
                tally.directories_removed += u64::from(presence == Presence::Gone);
                presence
            }
            Err(error) => {
                tally.fail(item.path, &error, false);
                Presence::Left
            }
        }
    }

    fn list(&self, node: &NodeHandle) -> Result<(DirHandle, Vec<ChildName>), ShredError> {
        let dir = self.io.open_directory(node)?;
        Ok((dir, self.io.enumerate(&dir)?))
    }

    /// Inspect and delete one directory entry. Returns what is known about
    /// its name afterwards.
    fn child(
        &self,
        directory: &Item<'_>,
        dir: DirHandle,
        name: &OsStr,
        path: &Path,
        queue: &mut Vec<Queued>,
        tally: &mut Tally,
    ) -> Presence {
        let node = match validate_child_name(name).and_then(|()| self.io.inspect(&dir, name)) {
            Ok(node) => node,
            Err(error) => {
                tally.fail(path, &error, false);
                // A vanished entry does not keep its folder.
                return if error.failure_reason() == FailureReason::NotFound {
                    Presence::Gone
                } else {
                    Presence::Left
                };
            }
        };
        let presence = match self.io.identity(&node) {
            Ok(identity) if self.skip_identities.contains(&identity) => Presence::Left,
            Ok(identity) if identity.mount_id() == directory.identity.mount_id() => {
                match self.check_protection(&node, identity, directory.place, directory.stable_ids)
                {
                    Ok(place) => {
                        // A crash or Stop inside a subfolder must not leave
                        // the files before it overwritten and still named.
                        let mut flushed = Presence::Gone;
                        if identity.kind() == NodeKind::Directory {
                            flushed = self.remove_queued(dir, queue, tally);
                            queue.clear();
                        }
                        let presence = self.item(
                            &Item {
                                parent: dir,
                                node,
                                identity,
                                path,
                                depth: directory.depth + 1,
                                stable_ids: directory.stable_ids,
                                volume: directory.volume,
                                place,
                                within: directory.place,
                                mount_root: false,
                            },
                            Some(queue),
                            tally,
                        );
                        // A file that stayed keeps the folder, as this entry
                        // would.
                        if flushed == Presence::Left {
                            Presence::Left
                        } else {
                            presence
                        }
                    }
                    Err(error) => {
                        if identity.kind() == NodeKind::RegularFile {
                            self.fail_file(tally, path, &error, false);
                        } else {
                            tally.fail(path, &error, false);
                        }
                        if error.failure_reason() == FailureReason::NotFound {
                            Presence::Gone
                        } else {
                            Presence::Left
                        }
                    }
                }
            }
            Ok(_) => {
                tally.fail(
                    path,
                    &ShredError::refused(FailureReason::OtherMount, "mount crossing detected"),
                    false,
                );
                Presence::Left
            }
            Err(error) => {
                tally.fail(path, &error, false);
                Presence::Left
            }
        };
        self.io.close(&node);
        presence
    }

    /// Count the files under one entry without changing anything.
    fn count(
        &self,
        parent: DirHandle,
        mount_id: u64,
        name: &OsStr,
        path: &Path,
        depth: usize,
    ) -> u64 {
        if !self.skip.is_empty() && self.skip.contains(&path_key(path)) {
            return 0;
        }
        let Ok(node) = self.io.inspect(&parent, name) else {
            return 0;
        };
        let files = match self.io.identity(&node) {
            Ok(identity) if self.skip_identities.contains(&identity) => 0,
            Ok(identity) if identity.mount_id() != mount_id => 0,
            Ok(identity) if identity.kind() == NodeKind::RegularFile => 1,
            Ok(identity) if identity.kind() == NodeKind::Directory && depth < MAX_DEPTH => {
                self.list(&node).map_or(0, |(dir, names)| {
                    names
                        .iter()
                        .map(|child| {
                            let child = child.as_os_str();
                            self.count(dir, mount_id, child, &path.join(child), depth + 1)
                        })
                        .sum()
                })
            }
            _ => 0,
        };
        self.io.close(&node);
        files
    }

    /// Overwrite one file, then remove it or queue it for removal. Every way
    /// out but queuing reports its outcome.
    fn file(
        &self,
        item: &Item<'_>,
        queue: Option<&mut Vec<Queued>>,
        tally: &mut Tally,
    ) -> Presence {
        // Shredding one name of a hard-linked file would leave the data
        // reachable through the others. A failed query fails closed.
        let count = match self.io.link_count(&item.node) {
            Ok(count) => count,
            Err(error) => {
                self.fail_file(tally, item.path, &error, false);
                return Presence::Left;
            }
        };
        if count > 1 {
            let error = ShredError::HardLinkBlocked {
                path: item.path.to_path_buf(),
                count,
            };
            self.fail_file(tally, item.path, &error, false);
            return Presence::Left;
        }
        if let Err(error) = self.io.check_removable(&item.parent, &item.node) {
            self.fail_file(tally, item.path, &error, false);
            return Presence::Left;
        }
        let mut record = match self.reserve_record(item) {
            Ok(record) => record,
            Err(error) => {
                self.fail_file(tally, item.path, &error, false);
                return Presence::Left;
            }
        };
        let presence = self.overwrite_file(item, queue, tally, &mut record);
        // Never used: the file kept its name.
        if let Some((_, entry)) = record {
            if let Err(error) = self.journal.clear_all(&[entry]) {
                self.progress.on_warning(item.path, &error.to_string());
            }
        }
        presence
    }

    /// In an exact run the record is stored before the first byte is written,
    /// so that a file whose record is not accepted stays untouched. A name that
    /// is no text fits no record and is handled as in any run.
    fn reserve_record(&self, item: &Item<'_>) -> Result<Option<Record>, ShredError> {
        let folder = item.path.parent().unwrap_or(item.path);
        if !self.exact || !item.stable_ids || folder.to_str().is_none() {
            return Ok(None);
        }
        self.record_names(item.parent, folder, &[(item.path, item.identity)])
            .map(|mut records| records.pop())
            .map_err(|why| ShredError::refused(FailureReason::Io, why))
    }

    /// The rest of [`Run::file`], once nothing refuses the file up front.
    fn overwrite_file(
        &self,
        item: &Item<'_>,
        queue: Option<&mut Vec<Queued>>,
        tally: &mut Tally,
        record: &mut Option<Record>,
    ) -> Presence {
        let read_only = match self.io.clear_read_only(&item.node) {
            Ok(cleared) => cleared,
            Err(error) => {
                self.fail_file(tally, item.path, &error, false);
                return Presence::Left;
            }
        };
        match self.io.is_reparse_file(&item.node) {
            Ok(false) => {}
            // Writing through such a file could fetch or expand its content,
            // so only its name is removed and nothing is claimed about it.
            Ok(true) => {
                let reason = Some(RecoverableReason::AllocationUnknown);
                return self.unlink_held(item, tally, read_only, false, reason);
            }
            Err(error) => {
                return self.fail_restored(tally, item, read_only, item.path, error, false);
            }
        }
        let result = match self.shred_file(item) {
            Ok(result) => result,
            Err(error) => {
                return self.fail_restored(tally, item, read_only, item.path, error, false);
            }
        };
        tally.bytes_overwritten += result.bytes_shredded;
        let overwritten = result.bytes_shredded > 0;
        if result.overwrite_state == OverwriteState::NotStarted {
            let error = result.issues.into_iter().next().unwrap_or_else(|| {
                ShredError::refused(FailureReason::Io, "the overwrite did not start")
            });
            // Named streams can have been written although the content was not.
            return self.fail_restored(tally, item, read_only, item.path, error, overwritten);
        }
        tally.write_check = tally.write_check.max(Some(result.write_check_status));
        if item.mount_root {
            // Never rename or remove a selected mount root: its content is
            // overwritten in place and the entry itself stays.
            let error = ShredError::refused(
                FailureReason::ProtectedMountRoot,
                "the selected mount root stays in place",
            );
            return self.fail_restored(tally, item, read_only, item.path, error, overwritten);
        }
        let reason = if result.overwrite_state == OverwriteState::Partial {
            Some(RecoverableReason::OverwriteIncomplete)
        } else if result.write_check_status == WriteCheckOutcome::Failed {
            Some(RecoverableReason::WriteCheckFailed)
        } else {
            result.recoverable
        };
        if !item.stable_ids {
            return self.unlink_held(item, tally, read_only, overwritten, reason);
        }
        let mut queued = Queued {
            path: item.path.to_path_buf(),
            identity: item.identity,
            state: None,
            within: item.within,
            held: None,
            read_only,
            overwritten,
            reason,
            record: record.take(),
        };
        match queue {
            // Restoring a read-only state needs the handle that cleared it.
            Some(queue) if !read_only => {
                // Windows can set the write time as late as the close of the
                // handle that wrote, so the state is read on a new one.
                self.io.close(&item.node);
                let name = item.path.file_name().unwrap_or_default();
                queued.state = self
                    .on_same_file(item.parent, &queued, name, |node| self.content_state(node))
                    .ok();
                queue.push(queued);
                Presence::Queued
            }
            _ => {
                queued.state = self.content_state(&item.node).ok();
                queued.held = Some(item.node);
                self.remove_queued(item.parent, std::slice::from_ref(&queued), tally)
            }
        }
    }

    /// Unlink the verified handle under its own name, without a journal
    /// record: a reparse file, or any file without stable identifiers.
    fn unlink_held(
        &self,
        item: &Item<'_>,
        tally: &mut Tally,
        read_only: bool,
        overwritten: bool,
        reason: Option<RecoverableReason>,
    ) -> Presence {
        self.progress.on_step(item.path, FileStep::Remove);
        let removal = match self.io.unlink_leaf(&item.parent, &item.node) {
            Ok(removal) => removal,
            Err(error) => {
                return self.fail_restored(tally, item, read_only, item.path, error, overwritten);
            }
        };
        let removed = self.confirm(&item.parent, removal);
        let reason = if removed.confirmed {
            reason
        } else {
            Some(RecoverableReason::RemovalNotConfirmed)
        };
        self.record_file(item.path, tally, reason);
        removed.presence()
    }

    /// Count and report one removed file.
    fn record_file(&self, path: &Path, tally: &mut Tally, reason: Option<RecoverableReason>) {
        let outcome = match reason {
            None => {
                tally.files_overwritten += 1;
                FileOutcome::Overwritten
            }
            Some(_) => {
                tally.files_may_be_recoverable += 1;
                FileOutcome::MayBeRecoverable
            }
        };
        tally.recoverable(reason);
        self.progress.on_file_result(path, outcome, reason, None);
    }

    /// Put a cleared read-only state back when the item stays, then report
    /// the failure; a restore failure is part of the reported error.
    fn fail_restored(
        &self,
        tally: &mut Tally,
        item: &Item<'_>,
        cleared: bool,
        path: &Path,
        error: ShredError,
        overwritten: bool,
    ) -> Presence {
        let error = self.restored_error(cleared.then_some(&item.node), error);
        self.fail_file(tally, path, &error, overwritten);
        Presence::Left
    }

    fn restored_error(&self, cleared: Option<&NodeHandle>, error: ShredError) -> ShredError {
        let Some(node) = cleared else {
            return error;
        };
        match self.io.restore_read_only(node) {
            Ok(()) => error,
            Err(restore) => ShredError::refused(
                error.failure_reason(),
                format!("{error}; the original read-only state could not be restored: {restore}"),
            ),
        }
    }

    /// Open the verified object for writing and shred its content. An error
    /// here leaves the content untouched.
    fn shred_file(&self, item: &Item<'_>) -> Result<FileShredResult, ShredError> {
        // Taken before anything is opened for writing, which can change how
        // the file is stored.
        let read_only = self.io.read_only(&item.node)?;
        let opened = storage::open_for_overwrite(
            &read_only,
            || self.io.open_regular_for_shred(&item.node),
            |error| ShredError::from_io_error(item.path.to_path_buf(), error),
        )?;
        self.file_shredder.shred_open_file(
            opened,
            item.identity,
            &FileShredRequest::new(item.path.to_path_buf()),
        )
    }

    /// Remove the overwritten files of one folder and report each of them.
    /// Returns whether one of them stays, or could not be confirmed gone.
    fn remove_queued(&self, parent: DirHandle, files: &[Queued], tally: &mut Tally) -> Presence {
        let Some(first) = files.first() else {
            return Presence::Gone;
        };
        let folder = first.path.parent().unwrap_or(&first.path);
        let reserved: Option<Vec<Record>> = files.iter().map(|file| file.record.clone()).collect();
        let records = reserved.map_or_else(
            || {
                let named: Vec<_> = files
                    .iter()
                    .map(|file| (file.path.as_path(), file.identity))
                    .collect();
                self.record_names(parent, folder, &named)
            },
            Ok,
        );
        let outcomes = match records {
            Ok(records) => self.unlink_recorded(parent, files, &records),
            Err(why) => self.unlink_unrecorded(parent, files, &why),
        };
        let mut presence = Presence::Gone;
        for (file, outcome) in files.iter().zip(outcomes) {
            match outcome {
                Ok(removed) => {
                    let reason = if !removed.confirmed {
                        Some(RecoverableReason::RemovalNotConfirmed)
                    } else if removed.changed {
                        Some(RecoverableReason::ChangedAfterOverwrite)
                    } else {
                        file.reason
                    };
                    self.record_file(&file.path, tally, reason);
                    if presence == Presence::Gone {
                        presence = removed.presence();
                    }
                }
                Err(failure) => {
                    let cleared = file.held.as_ref().filter(|_| file.read_only);
                    let error = self.restored_error(cleared, failure.error);
                    self.fail_file(tally, &failure.path, &error, file.overwritten);
                    // As in `child`, a vanished file does not keep its folder.
                    if file.held.is_some() || error.failure_reason() != FailureReason::NotFound {
                        presence = Presence::Left;
                    }
                }
            }
        }
        presence
    }

    /// Choose a name for every file and make the records durable, before any
    /// of them is renamed.
    fn record_names(
        &self,
        parent: DirHandle,
        folder: &Path,
        files: &[(&Path, NodeIdentity)],
    ) -> Result<Vec<Record>, String> {
        let parent_identity = self
            .io
            .identity(&parent.as_node())
            .map_err(|error| error.to_string())?;
        let records = files
            .iter()
            .map(|&(path, identity)| {
                // A leftover from an earlier run already has its generated name.
                let name = path
                    .file_name()
                    .filter(|name| journal::generated_number(name).is_some())
                    .map(OsStr::to_os_string)
                    .or_else(journal::random_name)
                    .ok_or_else(|| "the system gave no random name".to_string())?;
                let entry = JournalEntry::for_root_rename(
                    folder,
                    parent_identity,
                    &name,
                    identity,
                    identity.kind(),
                )
                .map_err(|error| error.to_string())?;
                Ok((name, entry))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let entries: Vec<_> = records.iter().map(|(_, entry)| entry.clone()).collect();
        self.journal
            .append_all(&entries)
            .map_err(|error| error.to_string())?;
        Ok(records)
    }

    /// An unusable journal must not leave an overwritten file behind, so the
    /// file is removed under its own name.
    fn unlink_unrecorded(
        &self,
        parent: DirHandle,
        files: &[Queued],
        why: &str,
    ) -> Vec<Result<Removed, FailedRemoval>> {
        let removals: Vec<_> = files
            .iter()
            .map(|file| {
                self.progress.on_warning(
                    &file.path,
                    &format!("removed without hiding its name: {why}"),
                );
                let name = file.path.file_name().unwrap_or_default();
                self.unlink_overwritten(parent, file, name)
            })
            .collect();
        let synced = self.io.sync_parent(&parent).is_ok();
        files
            .iter()
            .zip(removals)
            .map(|(file, removal)| {
                removal
                    .map(|(removal, changed)| removed(removal, synced, changed))
                    .map_err(|error| FailedRemoval {
                        path: file.path.clone(),
                        error,
                        settled: true,
                    })
            })
            .collect()
    }

    /// rename all -> sync -> unlink all -> sync -> clear. The records are
    /// already durable.
    fn unlink_recorded(
        &self,
        parent: DirHandle,
        files: &[Queued],
        records: &[(OsString, JournalEntry)],
    ) -> Vec<Result<Removed, FailedRemoval>> {
        let mut failures: Vec<Option<FailedRemoval>> = files
            .iter()
            .zip(records)
            .map(|(file, (name, _))| {
                let original = file.path.file_name().unwrap_or_default();
                if original == name.as_os_str() {
                    return None;
                }
                self.on_file(parent, file, original, |node| {
                    self.progress
                        .on_step(&file.path, FileStep::Rename { to: name });
                    self.io.rename_noreplace(&parent, node, name)
                })
                .err()
                .map(|error| FailedRemoval {
                    path: file.path.clone(),
                    error,
                    settled: true,
                })
            })
            .collect();
        if let Err(sync) = self.io.sync_parent(&parent) {
            for ((file, (name, _)), failure) in files.iter().zip(records).zip(&mut failures) {
                if failure.is_none() {
                    let error = ShredError::refused(sync.failure_reason(), sync.to_string());
                    *failure = Some(self.roll_back(
                        parent,
                        file,
                        name,
                        error,
                        "rename durability sync failed",
                    ));
                }
            }
        }
        let removals: Vec<Result<(Removal, bool), FailedRemoval>> = files
            .iter()
            .zip(records)
            .zip(failures)
            .map(|((file, (name, _)), failure)| {
                if let Some(failure) = failure {
                    return Err(failure);
                }
                self.unlink_overwritten(parent, file, name)
                    .map_err(|error| self.roll_back(parent, file, name, error, "deletion failed"))
            })
            .collect();
        let synced = removals.iter().all(Result::is_err) || self.io.sync_parent(&parent).is_ok();
        let outcomes: Vec<Result<Removed, FailedRemoval>> = removals
            .into_iter()
            .map(|removal| removal.map(|(removal, changed)| removed(removal, synced, changed)))
            .collect();

        // A file that is gone, or back at its own name, needs no record. Any
        // other one stays recorded for recovery.
        let done: Vec<_> = records
            .iter()
            .zip(&outcomes)
            .filter(|(_, outcome)| match outcome {
                Ok(removed) => removed.confirmed,
                Err(failure) => failure.settled,
            })
            .map(|((_, entry), _)| entry.clone())
            .collect();
        if let Err(error) = self.journal.clear_all(&done) {
            self.progress.on_warning(&files[0].path, &error.to_string());
        }
        outcomes
    }

    /// Unlink a file that was overwritten earlier. Also says whether its
    /// content may have changed since.
    fn unlink_overwritten(
        &self,
        parent: DirHandle,
        file: &Queued,
        name: &OsStr,
    ) -> Result<(Removal, bool), ShredError> {
        self.on_file(parent, file, name, |node| {
            let unchanged = file.state.is_some() && self.content_state(node).ok() == file.state;
            self.progress.on_step(&file.path, FileStep::Remove);
            Ok((self.io.unlink_leaf(&parent, node)?, !unchanged))
        })
    }

    fn content_state(&self, node: &NodeHandle) -> Result<ContentState, ShredError> {
        let metadata = self.io.read_only(node)?.metadata();
        metadata
            .and_then(|metadata| Ok((metadata.len(), metadata.modified()?)))
            .map_err(|error| ShredError::refused(FailureReason::Io, error.to_string()))
    }

    /// Run `act` on a handle to the file at `name`, after checking there that
    /// it is still the overwritten file and may still be removed.
    fn on_file<T>(
        &self,
        parent: DirHandle,
        file: &Queued,
        name: &OsStr,
        act: impl FnOnce(&NodeHandle) -> Result<T, ShredError>,
    ) -> Result<T, ShredError> {
        self.on_same_file(parent, file, name, |node| {
            self.check_protection(node, file.identity, file.within, true)?;
            act(node)
        })
    }

    fn on_same_file<T>(
        &self,
        parent: DirHandle,
        file: &Queued,
        name: &OsStr,
        act: impl FnOnce(&NodeHandle) -> Result<T, ShredError>,
    ) -> Result<T, ShredError> {
        let node = match file.held {
            Some(node) => node,
            None => self.io.inspect(&parent, name)?,
        };
        let result = self.io.identity(&node).and_then(|identity| {
            if identity == file.identity {
                act(&node)
            } else {
                Err(ShredError::refused(
                    FailureReason::Changed,
                    "another file has this name now",
                ))
            }
        });
        if file.held.is_none() {
            self.io.close(&node);
        }
        result
    }

    /// Put the original name back after the removal of a renamed file failed.
    /// A failed rollback rename leaves the file at the generated name.
    fn roll_back(
        &self,
        parent: DirHandle,
        file: &Queued,
        renamed: &OsStr,
        error: ShredError,
        what: &str,
    ) -> FailedRemoval {
        let original = file.path.file_name().unwrap_or_default();
        if original == renamed {
            return FailedRemoval {
                path: file.path.clone(),
                error,
                settled: true,
            };
        }
        let restored = self.on_same_file(parent, file, renamed, |node| {
            self.progress
                .on_step(&file.path, FileStep::Rename { to: original });
            self.io.rename_noreplace(&parent, node, original)
        });
        match restored {
            Ok(_) => match self.io.sync_parent(&parent) {
                Ok(()) => FailedRemoval {
                    path: file.path.clone(),
                    error,
                    settled: true,
                },
                Err(sync_error) => FailedRemoval {
                    path: file.path.clone(),
                    error: ShredError::refused(
                        error.failure_reason(),
                        format!(
                            "{what}: {error}; the original name was restored but its parent sync failed: {sync_error}"
                        ),
                    ),
                    settled: false,
                },
            },
            Err(rollback_error) => FailedRemoval {
                path: file.path.with_file_name(renamed),
                error: ShredError::refused(
                    error.failure_reason(),
                    format!("{what}: {error}; rollback to original name failed: {rollback_error}"),
                ),
                settled: false,
            },
        }
    }
}

fn removed(removal: Removal, synced: bool, changed: bool) -> Removed {
    let gone = removal == Removal::Confirmed;
    Removed {
        gone,
        confirmed: gone && synced,
        changed,
    }
}

fn protected(reason: FailureReason) -> ShredError {
    ShredError::refused(reason, "protected location")
}

fn validate_root_path(path: &Path, protection: &Protection) -> Result<(), ShredError> {
    if !path.is_absolute() {
        return Err(ShredError::refused(
            FailureReason::InvalidPath,
            "relative paths are not safe execution roots",
        ));
    }
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(ShredError::refused(
            FailureReason::InvalidPath,
            "parent traversal is not safe for execution roots",
        ));
    }
    if crate::shredder::validation::is_network_drive(path) {
        return Err(ShredError::NetworkDrive(path.to_path_buf()));
    }
    // By name, before anything is opened: the same rules also run on the
    // opened handles in the execution path.
    protection
        .locations
        .check_requested(path, protection.protect_system_files)
        .map_err(protected)?;
    Ok(())
}

fn validate_root_kind(requested: TargetKind, actual: NodeKind) -> Result<(), ShredError> {
    // A link that is itself a bin item: the link is removed, never followed.
    if requested == TargetKind::BinLink && actual == NodeKind::Link {
        return Ok(());
    }
    if matches!(actual, NodeKind::Link | NodeKind::Special) {
        let reason = if actual == NodeKind::Link {
            FailureReason::Link
        } else {
            FailureReason::SpecialFile
        };
        return Err(ShredError::refused(
            reason,
            "links and special files are not safe execution roots",
        ));
    }

    let valid = match requested {
        TargetKind::File => actual == NodeKind::RegularFile,
        TargetKind::Directory => actual == NodeKind::Directory,
        TargetKind::Link | TargetKind::BinLink => false,
        TargetKind::UnknownLegacy => true,
    };
    if valid {
        Ok(())
    } else {
        Err(ShredError::refused(
            FailureReason::KindMismatch,
            "execution root kind does not match the opened node",
        ))
    }
}

fn validate_child_name(name: &OsStr) -> Result<(), ShredError> {
    let path = Path::new(name);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(ShredError::ValidationFailed(
            "adapter returned an unsafe child name".to_string(),
        )),
    }
}

#[cfg(test)]
mod root_kind_tests {
    use super::*;

    #[test]
    fn a_link_is_a_root_only_as_a_bin_item() {
        assert!(validate_root_kind(TargetKind::BinLink, NodeKind::Link).is_ok());
        for requested in [
            TargetKind::File,
            TargetKind::Directory,
            TargetKind::Link,
            TargetKind::UnknownLegacy,
        ] {
            assert!(validate_root_kind(requested, NodeKind::Link).is_err());
        }
        // What was a link when it was listed and is not now is left alone.
        for actual in [
            NodeKind::RegularFile,
            NodeKind::Directory,
            NodeKind::Special,
        ] {
            assert!(validate_root_kind(TargetKind::BinLink, actual).is_err());
        }
    }
}
