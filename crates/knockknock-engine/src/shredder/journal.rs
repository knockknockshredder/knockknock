use crate::erase::{self, FsSteps, ReplaceError};
pub use crate::shredder::errors::JournalError;
use serde::{Deserialize, Serialize};
use serde_json::value::{to_raw_value, RawValue};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const NAME_PREFIX: &str = ".knockknock-";

/// Stores for the same file are made where they are needed; this keeps their
/// read-modify-write cycles from losing each other's records.
static JOURNAL_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum JournalOperation {
    RootFileRename,
    #[default]
    LegacyPathOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalNodeKind {
    RegularFile,
    Directory,
    Link,
    Special,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JournalNodeIdentity {
    pub id: u128,
    pub mount_id: u64,
}

impl JournalNodeIdentity {
    pub const fn new(id: u128, mount_id: u64) -> Self {
        Self { id, mount_id }
    }
}

/// Durable cleanup record. `renamed_path` is diagnostic only and is never used
/// as an execution input. Recovery reconstructs an operational child name from
/// `trusted_parent_path` and `generated_basename` after identity validation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JournalEntry {
    #[serde(default)]
    pub operation: JournalOperation,
    #[serde(default)]
    pub trusted_parent_path: PathBuf,
    #[serde(default)]
    pub trusted_parent_identity: Option<JournalNodeIdentity>,
    #[serde(default)]
    pub generated_basename: Option<String>,
    #[serde(default)]
    pub node_identity: Option<JournalNodeIdentity>,
    #[serde(default)]
    pub node_kind: Option<JournalNodeKind>,
    #[serde(default)]
    pub original_path_hash: Option<String>,
    #[serde(default)]
    pub renamed_path: PathBuf,
    #[serde(default)]
    pub timestamp: u64,
}

impl JournalEntry {
    pub fn identity_bound(
        trusted_parent_path: PathBuf,
        trusted_parent_identity: JournalNodeIdentity,
        generated_basename: impl Into<String>,
        node_identity: JournalNodeIdentity,
        node_kind: JournalNodeKind,
    ) -> Self {
        let generated_basename = generated_basename.into();
        Self {
            operation: JournalOperation::RootFileRename,
            renamed_path: trusted_parent_path.join(&generated_basename),
            trusted_parent_path,
            trusted_parent_identity: Some(trusted_parent_identity),
            generated_basename: Some(generated_basename),
            node_identity: Some(node_identity),
            node_kind: Some(node_kind),
            original_path_hash: None,
            timestamp: now_secs(),
        }
    }

    pub(crate) fn for_root_rename(
        parent_path: &Path,
        parent_identity: crate::shredder::root_execution::NodeIdentity,
        generated_basename: &OsStr,
        node_identity: crate::shredder::root_execution::NodeIdentity,
        node_kind: crate::shredder::root_execution::NodeKind,
    ) -> Result<Self, JournalError> {
        let basename =
            generated_basename
                .to_str()
                .ok_or_else(|| JournalError::IdentityMismatch {
                    path: parent_path.to_path_buf(),
                    reason: "generated basename is not valid UTF-8".to_string(),
                })?;
        Ok(Self::identity_bound(
            parent_path.to_path_buf(),
            JournalNodeIdentity::new(parent_identity.id(), parent_identity.mount_id()),
            basename,
            JournalNodeIdentity::new(node_identity.id(), node_identity.mount_id()),
            match node_kind {
                crate::shredder::root_execution::NodeKind::RegularFile => {
                    JournalNodeKind::RegularFile
                }
                crate::shredder::root_execution::NodeKind::Directory => JournalNodeKind::Directory,
                crate::shredder::root_execution::NodeKind::Link => JournalNodeKind::Link,
                crate::shredder::root_execution::NodeKind::Special => JournalNodeKind::Special,
            },
        ))
    }

    pub(crate) fn is_identity_bound(&self) -> bool {
        self.operation == JournalOperation::RootFileRename
            && self.trusted_parent_identity.is_some()
            && self.generated_basename.is_some()
            && self.node_identity.is_some()
            && self.node_kind.is_some()
            && valid_basename(self.generated_basename.as_deref().unwrap_or_default())
    }
}

pub trait JournalIo: Send + Sync {
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>>;
    fn write_temp(&self, path: &Path, contents: &[u8]) -> io::Result<PathBuf>;
    fn sync(&self, path: &Path) -> io::Result<()>;
    fn atomic_replace(&self, temporary: &Path, destination: &Path) -> io::Result<()>;
    fn delete(&self, path: &Path) -> io::Result<()>;
}

struct FsJournalIo;

impl JournalIo for FsJournalIo {
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn write_temp(&self, path: &Path, contents: &[u8]) -> io::Result<PathBuf> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // The name `erase::leftovers` finds, so an interrupted write is erased
        // at the next start.
        let mut name = OsString::from(".");
        name.push(path.file_name().unwrap_or_default());
        name.push(".new.tmp");
        let temporary = path.with_file_name(name);
        erase::erase_leftover(&temporary, &FsSteps)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // On Unix the journal is created owner-only (0o600) AT CREATION so the
        // rename below carries the mode to the final journal without a
        // world-readable window; `create_new` is already set, so there is no
        // symlink-follow risk. On Windows the KnockKnock data directory ACLs
        // restrict access to the owning user (documented in Phase 5).
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        file.flush()?;
        Ok(temporary)
    }

    fn sync(&self, path: &Path) -> io::Result<()> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?
            .sync_all()
    }

    /// Records hold file names, so the replaced content is overwritten.
    fn atomic_replace(&self, temporary: &Path, destination: &Path) -> io::Result<()> {
        match erase::replace_file(destination, &FsSteps, || {
            std::fs::rename(temporary, destination)
        }) {
            Ok(true) => Ok(()),
            Ok(false) => {
                eprintln!("the previous journal content could not be overwritten");
                Ok(())
            }
            Err(ReplaceError::Replace(error) | ReplaceError::NotDurable(error)) => Err(error),
        }
    }

    fn delete(&self, path: &Path) -> io::Result<()> {
        erase::erase_file(path, &FsSteps).map_err(|error| match error {
            erase::EraseError::Kept(error) | erase::EraseError::NotErased(error) => error,
        })
    }
}

/// Where the records of a rename are kept while it is under way.
pub(crate) trait RenameRecords {
    /// Make every record durable. Nothing may be renamed on an error.
    fn append_all(&self, added: &[JournalEntry]) -> Result<(), JournalError>;
    fn clear_all(&self, cleared: &[JournalEntry]) -> Result<(), JournalError>;
}

impl RenameRecords for JournalStore {
    fn append_all(&self, added: &[JournalEntry]) -> Result<(), JournalError> {
        JournalStore::append_all(self, added)
    }

    fn clear_all(&self, cleared: &[JournalEntry]) -> Result<(), JournalError> {
        JournalStore::clear_all(self, cleared)
    }
}

pub struct JournalStore {
    path: PathBuf,
    io: Arc<dyn JournalIo>,
}

impl JournalStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            io: Arc::new(FsJournalIo),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_io(path: impl Into<PathBuf>, io: Arc<dyn JournalIo>) -> Self {
        Self {
            path: path.into(),
            io,
        }
    }

    pub fn portable() -> Result<Self, JournalError> {
        journal_path()
            .map(Self::at)
            .map_err(|message| JournalError::Io {
                operation: "resolve journal path",
                path: PathBuf::new(),
                message,
            })
    }

    #[cfg(test)]
    pub(crate) fn append(&self, entry: JournalEntry) -> Result<(), JournalError> {
        self.append_all(std::slice::from_ref(&entry))
    }

    /// Make every record durable in one write. Nothing is written on an error.
    pub(crate) fn append_all(&self, added: &[JournalEntry]) -> Result<(), JournalError> {
        if let Some(entry) = added.iter().find(|entry| !entry.is_identity_bound()) {
            return Err(JournalError::LegacyRecord {
                path: entry.renamed_path.clone(),
            });
        }
        let _lock = lock();
        let previous = self.load()?;
        let mut records = previous.clone();
        for entry in added {
            records.push(
                to_raw_value(entry).map_err(|error| JournalError::Serialize(error.to_string()))?,
            );
        }
        self.write_entries(&records, &previous)
    }

    /// The records that can be decoded; any other one is an error.
    #[cfg(test)]
    pub(crate) fn read(&self) -> Result<Vec<JournalEntry>, JournalError> {
        self.load()?
            .iter()
            .map(|record| serde_json::from_str(record.get()).map_err(|error| self.decode(error)))
            .collect()
    }

    /// Every record as written, so that one that cannot be decoded is kept and
    /// does not hide the others.
    pub(crate) fn records(&self) -> Result<Vec<Box<RawValue>>, JournalError> {
        let _lock = lock();
        self.load()
    }

    #[cfg(test)]
    pub(crate) fn clear(&self, entry: &JournalEntry) -> Result<(), JournalError> {
        self.clear_all(std::slice::from_ref(entry))
    }

    /// Remove one record for each entry in one write. An entry without a record
    /// is already cleared.
    pub(crate) fn clear_all(&self, cleared: &[JournalEntry]) -> Result<(), JournalError> {
        let _lock = lock();
        let previous = self.load()?;
        // Counted by value, so that a large folder is cleared in one pass.
        let mut pending: HashMap<&JournalEntry, usize> = HashMap::new();
        for entry in cleared {
            *pending.entry(entry).or_default() += 1;
        }
        let mut records = previous.clone();
        records.retain(|record| {
            let Ok(known) = serde_json::from_str::<JournalEntry>(record.get()) else {
                return true;
            };
            match pending.get_mut(&known) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            }
        });
        if records.len() == previous.len() {
            return Ok(());
        }
        self.write_entries(&records, &previous)
    }

    /// Remove the `occurrence`th record written exactly as `text`. Says whether
    /// there was one.
    pub(crate) fn remove_record(
        &self,
        occurrence: usize,
        text: &str,
    ) -> Result<bool, JournalError> {
        let _lock = lock();
        let previous = self.load()?;
        let Some((index, _)) = previous
            .iter()
            .enumerate()
            .filter(|(_, record)| record.get() == text)
            .nth(occurrence)
        else {
            return Ok(false);
        };
        let mut records = previous.clone();
        records.remove(index);
        self.write_entries(&records, &previous)?;
        Ok(true)
    }

    /// Erase the whole journal. Only for one that cannot be read.
    pub(crate) fn erase(&self) -> Result<(), JournalError> {
        let _lock = lock();
        self.io
            .delete(&self.path)
            .map_err(|error| io_error("erase journal", &self.path, error))
    }

    /// Erase what interrupted writes left behind. It is never read: a record
    /// only counts once it is in the journal itself.
    pub(crate) fn erase_leftovers(&self) -> io::Result<()> {
        let _lock = lock();
        let mut found = erase::leftovers(&self.path)?;
        // The temporary name of version 0.6.0 and earlier.
        found.push(self.path.with_extension("tmp"));
        let mut result = Ok(());
        for leftover in found {
            result = result.and(erase::erase_leftover(&leftover, &FsSteps));
        }
        result
    }

    fn load(&self) -> Result<Vec<Box<RawValue>>, JournalError> {
        let Some(bytes) = self
            .io
            .read(&self.path)
            .map_err(|error| io_error("read", &self.path, error))?
        else {
            return Ok(Vec::new());
        };
        serde_json::from_slice(&bytes).map_err(|error| self.decode(error))
    }

    fn decode(&self, error: serde_json::Error) -> JournalError {
        JournalError::Decode {
            path: self.path.clone(),
            message: error.to_string(),
        }
    }

    fn write_entries(
        &self,
        entries: &[Box<RawValue>],
        previous: &[Box<RawValue>],
    ) -> Result<(), JournalError> {
        match self.write_entries_once(entries) {
            Err(
                error @ JournalError::Io {
                    operation: "sync journal",
                    ..
                },
            ) => match self.write_entries_once(previous) {
                Ok(()) => Err(error),
                Err(rollback_error) => Err(JournalError::Io {
                    operation: "restore journal after sync failure",
                    path: self.path.clone(),
                    message: format!("{error}; restore failed: {rollback_error}"),
                }),
            },
            result => result,
        }
    }

    fn write_entries_once(&self, entries: &[Box<RawValue>]) -> Result<(), JournalError> {
        let json = serde_json::to_vec_pretty(entries)
            .map_err(|error| JournalError::Serialize(error.to_string()))?;
        let temporary = self
            .io
            .write_temp(&self.path, &json)
            .map_err(|error| io_error("write temporary journal", &self.path, error))?;
        if let Err(error) = self.io.sync(&temporary) {
            return Err(self.cleanup_after_failure(
                temporary,
                io_error("sync temporary journal", &self.path, error),
            ));
        }
        if let Err(error) = self.io.atomic_replace(&temporary, &self.path) {
            return Err(self.cleanup_after_failure(
                temporary,
                io_error("atomically replace journal", &self.path, error),
            ));
        }
        self.io
            .sync(&self.path)
            .map_err(|error| io_error("sync journal", &self.path, error))
    }

    fn cleanup_after_failure(&self, temporary: PathBuf, error: JournalError) -> JournalError {
        match self.io.delete(&temporary) {
            Ok(()) => error,
            Err(cleanup_error) => JournalError::Io {
                operation: "clean up temporary journal",
                path: temporary,
                message: format!("{error}; cleanup failed: {cleanup_error}"),
            },
        }
    }
}

fn io_error(operation: &'static str, path: &Path, error: io::Error) -> JournalError {
    JournalError::Io {
        operation,
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

fn journal_path() -> Result<PathBuf, String> {
    Ok(crate::paths::portable_data_dir()?.join(".knockknock-journal.json"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn valid_basename(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn lock() -> MutexGuard<'static, ()> {
    // The lock guards a file, which an interrupted holder cannot leave half
    // written: it is only ever replaced whole.
    JOURNAL_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new name that says nothing about the file, or None when the system gives
/// no random bytes.
pub(crate) fn random_name() -> Option<OsString> {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).ok()?;
    Some(format!("{NAME_PREFIX}{:032x}", u128::from_be_bytes(bytes)).into())
}

/// The number in a name of exactly the form this application gives a file it is
/// about to delete.
pub(crate) fn generated_number(name: &OsStr) -> Option<u128> {
    let digits = name.to_str()?.strip_prefix(NAME_PREFIX)?;
    let exact = digits.len() == 32
        && digits
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    exact
        .then(|| u128::from_str_radix(digits, 16).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{
        JournalEntry, JournalError, JournalIo, JournalNodeIdentity, JournalNodeKind, JournalStore,
    };
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Faults {
        fail_write: bool,
        fail_sync: bool,
        fail_replace: bool,
        fail_delete: bool,
    }

    struct FakeJournalIo {
        faults: Arc<Mutex<Faults>>,
    }

    #[derive(Default)]
    struct RecordingState {
        current: Option<Vec<u8>>,
        temporary: Option<Vec<u8>>,
        syncs: usize,
        fail_sync_at: Option<usize>,
    }

    struct RecordingJournalIo {
        state: Arc<Mutex<RecordingState>>,
    }

    impl JournalIo for FakeJournalIo {
        fn read(&self, _path: &Path) -> io::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn write_temp(&self, _path: &Path, _contents: &[u8]) -> io::Result<PathBuf> {
            if self.faults.lock().unwrap().fail_write {
                return Err(io::Error::other("injected journal write failure"));
            }
            Ok(PathBuf::from("journal.tmp"))
        }

        fn sync(&self, _path: &Path) -> io::Result<()> {
            if self.faults.lock().unwrap().fail_sync {
                return Err(io::Error::other("injected journal sync failure"));
            }
            Ok(())
        }

        fn atomic_replace(&self, _temporary: &Path, _destination: &Path) -> io::Result<()> {
            if self.faults.lock().unwrap().fail_replace {
                return Err(io::Error::other("injected journal replacement failure"));
            }
            Ok(())
        }

        fn delete(&self, _path: &Path) -> io::Result<()> {
            if self.faults.lock().unwrap().fail_delete {
                return Err(io::Error::other("injected journal cleanup failure"));
            }
            Ok(())
        }
    }

    impl JournalIo for RecordingJournalIo {
        fn read(&self, _path: &Path) -> io::Result<Option<Vec<u8>>> {
            Ok(self.state.lock().unwrap().current.clone())
        }

        fn write_temp(&self, _path: &Path, contents: &[u8]) -> io::Result<PathBuf> {
            self.state.lock().unwrap().temporary = Some(contents.to_vec());
            Ok(PathBuf::from("journal.tmp"))
        }

        fn sync(&self, _path: &Path) -> io::Result<()> {
            let mut state = self.state.lock().unwrap();
            state.syncs += 1;
            if state.fail_sync_at == Some(state.syncs) {
                return Err(io::Error::other("injected journal sync failure"));
            }
            Ok(())
        }

        fn atomic_replace(&self, _temporary: &Path, _destination: &Path) -> io::Result<()> {
            let mut state = self.state.lock().unwrap();
            state.current = state.temporary.take();
            Ok(())
        }

        fn delete(&self, _path: &Path) -> io::Result<()> {
            self.state.lock().unwrap().temporary = None;
            Ok(())
        }
    }

    fn entry() -> JournalEntry {
        JournalEntry::identity_bound(
            PathBuf::from("/tmp/trusted-parent"),
            JournalNodeIdentity::new(10, 20),
            ".knockknock-generated",
            JournalNodeIdentity::new(30, 40),
            JournalNodeKind::RegularFile,
        )
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn temporary_store_round_trips_identity_bound_entries() {
        crate::test_support::require_disposable();
        let directory = tempfile::tempdir().expect("temporary directory");
        let store = JournalStore::at(directory.path().join("journal.json"));
        let expected = entry();

        store.append(expected.clone()).expect("journal append");

        let entries = store.read().expect("journal read");
        assert_eq!(entries, vec![expected]);
    }

    #[cfg(feature = "disposable-tests")]
    #[cfg(unix)]
    #[test]
    fn journal_files_are_created_owner_only() {
        crate::test_support::require_disposable();
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let journal_path = directory.path().join(".journal.json");
        let store = JournalStore::at(&journal_path);

        store.append(entry()).expect("journal append");

        let mode = std::fs::metadata(&journal_path)
            .expect("journal metadata")
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o077,
            0,
            "journal must not be group- or world-accessible"
        );
        assert!(
            !journal_path.with_extension("tmp").exists(),
            "temporary journal must not remain after the write"
        );
    }

    #[test]
    fn journal_write_fault_is_returned_and_does_not_create_a_record() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let faults = Arc::new(Mutex::new(Faults {
            fail_write: true,
            ..Faults::default()
        }));
        let store = JournalStore::with_io(
            directory.path().join("journal.json"),
            Arc::new(FakeJournalIo {
                faults: Arc::clone(&faults),
            }),
        );

        let error = store.append(entry()).expect_err("write fault must fail");
        assert!(matches!(error, JournalError::Io { .. }));
    }

    #[test]
    fn clearing_removes_one_record_for_each_entry_and_keeps_what_it_cannot_decode() {
        let state = Arc::new(Mutex::new(RecordingState::default()));
        let first = entry();
        let mut second = first.clone();
        second.generated_basename = Some(".knockknock-other".to_string());
        let mut unrecorded = first.clone();
        unrecorded.generated_basename = Some(".knockknock-unrecorded".to_string());
        state.lock().unwrap().current = Some(
            serde_json::to_vec(&serde_json::json!([
                &first, "damaged", &first, &second, &second
            ]))
            .expect("journal"),
        );
        let store = JournalStore::with_io(
            "journal.json",
            Arc::new(RecordingJournalIo {
                state: Arc::clone(&state),
            }),
        );

        store
            .clear_all(&[second.clone(), first.clone(), second.clone(), unrecorded])
            .expect("clear");

        let kept: Vec<_> = store
            .records()
            .expect("records")
            .iter()
            .map(|record| serde_json::from_str::<serde_json::Value>(record.get()).unwrap())
            .collect();
        assert_eq!(
            kept,
            [
                serde_json::json!("damaged"),
                serde_json::to_value(&first).unwrap()
            ]
        );
    }

    #[test]
    fn clear_sync_fault_is_returned_and_record_remains_recoverable() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let state = Arc::new(Mutex::new(RecordingState {
            fail_sync_at: Some(4),
            ..RecordingState::default()
        }));
        let store = JournalStore::with_io(
            directory.path().join("journal.json"),
            Arc::new(RecordingJournalIo {
                state: Arc::clone(&state),
            }),
        );
        let expected = entry();
        store.append(expected.clone()).expect("journal append");

        let error = store
            .clear(&expected)
            .expect_err("clear sync fault must fail");
        assert!(matches!(error, JournalError::Io { .. }));
        assert_eq!(store.read().expect("journal read"), vec![expected]);
    }

    #[cfg(feature = "disposable-tests")]
    fn recover_and_list(
        store: &JournalStore,
    ) -> (u64, Vec<crate::shredder::recovery::UnfinishedReason>) {
        use crate::shredder::recovery::{recover, unfinished};
        let protection = crate::shredder::policy::Protection {
            locations: Default::default(),
            protect_system_files: true,
        };
        let recovered = recover(store, &protection);
        let listed = unfinished(store, &protection, &recovered).expect("list");
        (
            recovered.removed,
            listed.iter().map(|record| record.reason).collect(),
        )
    }

    /// The identities the platform adapter reports for a folder and a file in it.
    #[cfg(feature = "disposable-tests")]
    fn identities(folder: &Path, name: &str) -> (JournalNodeIdentity, JournalNodeIdentity) {
        let io = crate::shredder::platform_adapter();
        let dir = io.open_dir_nofollow(folder).expect("open folder");
        let node = io.inspect(&dir, name.as_ref()).expect("inspect");
        let of = |node| {
            let identity = io.identity(node).expect("identity");
            JournalNodeIdentity::new(identity.id(), identity.mount_id())
        };
        let found = (of(&dir.as_node()), of(&node));
        io.close(&node);
        io.close(&dir.as_node());
        found
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn legacy_path_only_records_are_retained_and_reported() {
        crate::test_support::require_disposable();
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("journal.json");
        std::fs::write(
            &path,
            r#"[{"original_path_hash":"legacy","renamed_path":"/tmp/legacy","timestamp":1}]"#,
        )
        .expect("legacy journal write");
        let store = JournalStore::at(&path);

        let (removed, listed) = recover_and_list(&store);

        assert_eq!(removed, 0);
        assert_eq!(
            listed,
            [crate::shredder::recovery::UnfinishedReason::OldRecord]
        );
        assert!(!store.read().expect("legacy record remains").is_empty());
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn matching_identity_recovery_deletes_target_and_clears_record() {
        crate::test_support::require_disposable();
        let directory = tempfile::tempdir().expect("temporary directory");
        // The system's own spelling: macOS reaches its temporary folders
        // through a link, which recovery does not follow.
        let folder = std::fs::canonicalize(directory.path()).expect("resolve");
        let folder = crate::shredder::policy::without_verbatim_prefix(folder);
        let name = ".knockknock-0123456789abcdef0123456789abcdef";
        let target = folder.join(name);
        std::fs::write(&target, b"destroy").expect("target write");
        let (parent_identity, target_identity) = identities(&folder, name);
        let journal_path = folder.join("journal.json");
        std::fs::write(folder.join(".journal.json.new.tmp"), b"old records")
            .expect("leftover write");
        let store = JournalStore::at(&journal_path);
        store
            .append(JournalEntry::identity_bound(
                folder.clone(),
                parent_identity,
                name,
                target_identity,
                JournalNodeKind::RegularFile,
            ))
            .expect("journal append");

        assert_eq!(recover_and_list(&store), (1, Vec::new()));
        assert!(!target.exists());
        assert!(store.read().expect("journal read").is_empty());
        assert_eq!(
            std::fs::read_dir(&folder).expect("list").count(),
            1,
            "only the journal remains"
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn unsafe_recovery_parent_is_rejected_without_mutating_target() {
        crate::test_support::require_disposable();
        use crate::shredder::recovery::UnfinishedReason;
        use crate::shredder::types::FailureReason;
        #[cfg(windows)]
        let filesystem_root = PathBuf::from(r"C:\");
        #[cfg(not(windows))]
        let filesystem_root = PathBuf::from("/");
        let name = ".knockknock-0123456789abcdef0123456789abcdef";

        // A filesystem root is a valid parent, but it is not the recorded one.
        for (parent, reason) in [
            (
                PathBuf::from("relative-parent"),
                UnfinishedReason::Failure(FailureReason::InvalidPath),
            ),
            (filesystem_root, UnfinishedReason::Unavailable),
        ] {
            let directory = tempfile::tempdir().expect("temporary directory");
            let target = directory.path().join(name);
            std::fs::write(&target, b"preserve").expect("target write");
            let store = JournalStore::at(directory.path().join("journal.json"));
            store
                .append(JournalEntry::identity_bound(
                    parent,
                    JournalNodeIdentity::new(1, 1),
                    name,
                    JournalNodeIdentity::new(2, 2),
                    JournalNodeKind::RegularFile,
                ))
                .expect("journal append");

            assert_eq!(recover_and_list(&store), (0, vec![reason]));
            assert!(target.exists());
            assert!(!store.read().expect("journal read").is_empty());
        }
    }
}
