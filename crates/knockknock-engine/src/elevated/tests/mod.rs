mod channel;
mod lying;
#[cfg(target_os = "linux")]
mod mounts;
mod round_trip;
mod wire;

use super::{identify, HelperItem, HelperRequest, ItemIdentity};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::types::{BatchRootResult, DeletionPolicy, RootResultDto, TargetKind};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

/// One direction of an in-memory pipe: a dropped end is the end of the channel.
pub(super) struct PipeReader {
    chunks: Receiver<Vec<u8>>,
    buffered: VecDeque<u8>,
}

pub(super) struct PipeWriter(Sender<Vec<u8>>);

pub(super) fn pipe() -> (PipeReader, PipeWriter) {
    let (sender, chunks) = channel();
    let reader = PipeReader {
        chunks,
        buffered: VecDeque::new(),
    };
    (reader, PipeWriter(sender))
}

impl Read for PipeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.buffered.is_empty() {
            match self.chunks.recv() {
                Ok(chunk) => self.buffered.extend(chunk),
                Err(_) => return Ok(0),
            }
        }
        self.buffered.read(buffer)
    }
}

impl Write for PipeWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0
            .send(buffer.to_vec())
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A temporary folder with a journal of its own.
pub(super) struct Sandbox {
    pub dir: tempfile::TempDir,
    pub journal: JournalStore,
}

impl Sandbox {
    pub(super) fn new() -> Self {
        let dir = crate::test_support::tempdir();
        let journal = JournalStore::at(dir.path().join("journal.json"));
        Self { dir, journal }
    }

    /// The folder as deletion sees it: without links or a verbatim prefix.
    pub(super) fn path(&self, name: &str) -> PathBuf {
        let root = crate::shredder::policy::without_verbatim_prefix(
            std::fs::canonicalize(self.dir.path()).unwrap(),
        );
        root.join(name)
    }

    pub(super) fn file(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, b"secret content").unwrap();
        path
    }

    pub(super) fn folder(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::create_dir(&path).unwrap();
        path
    }

    pub(super) fn records(&self) -> usize {
        self.journal.records().unwrap().len()
    }
}

/// An item as the review records it.
pub(super) fn item(path: &Path) -> HelperItem {
    let (kind, identity) = identify(path).unwrap();
    HelperItem {
        target_id: path.file_name().unwrap().to_string_lossy().into_owned(),
        path: path.to_path_buf(),
        kind,
        identity,
    }
}

/// An item that needs no file system.
pub(super) fn made_up(path: &str, kind: TargetKind) -> HelperItem {
    let root = if cfg!(windows) {
        r"C:\made-up"
    } else {
        "/made-up"
    };
    HelperItem {
        target_id: path.to_string(),
        path: Path::new(root).join(path),
        kind,
        identity: ItemIdentity { volume: 1, id: 2 },
    }
}

pub(super) fn request(items: Vec<HelperItem>) -> HelperRequest {
    HelperRequest {
        policy: DeletionPolicy::default(),
        items,
        homes: Vec::new(),
        folders: Vec::new(),
    }
}

pub(super) fn by_id<'a>(result: &'a BatchRootResult, id: &str) -> &'a RootResultDto {
    result
        .roots
        .iter()
        .find(|root| root.target_id == id)
        .unwrap_or_else(|| panic!("no result for {id}: {result:?}"))
}

pub(super) fn quiet() -> (NoopProgressReporter, CancellationToken) {
    (NoopProgressReporter, CancellationToken::new())
}

#[cfg(unix)]
#[test]
fn detection_protects_the_home_of_the_account_that_asked() {
    use crate::shredder::policy::ProtectedLocations;
    // Root has a home in every account database.
    let other = ProtectedLocations::detect_for(Some(0), &[], &[]).unwrap();
    let own = ProtectedLocations::detect().unwrap();
    // SAFETY: getuid takes no arguments and cannot fail.
    if unsafe { libc::getuid() } != 0 {
        assert_ne!(other.home, own.home);
    }
    let root_home = Path::new(if cfg!(target_os = "macos") {
        "/var/root"
    } else {
        "/root"
    });
    assert!(other.home.iter().any(|home| home == root_home));
}
