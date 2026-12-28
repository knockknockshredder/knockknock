use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use super::elevation::RESTARTED;

/// Only its lock matters; it stays empty and is never removed.
const LOCK_FILE: &str = "instance.lock";

/// How long a restarted copy waits for the one before it: what Windows gives a
/// program to end at shutdown (`WaitToKillAppTimeout`, 20 s by default). Only a
/// copy that hangs takes that long.
const RESTART_WAIT: Duration = Duration::from_secs(20);
/// A tenth of a second is not noticed by someone who waits.
const RETRY: Duration = Duration::from_millis(100);

/// Where this copy is with a restart.
const STAYING: u8 = 0;
/// The administrator prompt is open.
const ASKING: u8 = 1;
/// Another copy was started; this one is about to end.
const LEAVING: u8 = 2;

/// The folder that holds everything the app stores. It is passed to whatever
/// reads or writes there, so tests never touch the real one.
#[derive(Debug, Clone)]
pub struct DataDir {
    path: PathBuf,
    /// Shared by the clones: the lock lasts until the last of them is gone.
    /// The system also drops it when the process dies.
    lock: Arc<Mutex<Option<File>>>,
    /// Shared by the clones too.
    restart: Arc<AtomicU8>,
    /// What is under way in the folder. Shared by the clones, as the file lock
    /// is, so that two owners in one process cannot work side by side. Another
    /// [`DataDir`] of the same folder cannot take that lock.
    busy: Arc<Mutex<Busy>>,
}

#[derive(Debug, Default)]
struct Busy {
    run: bool,
    /// The changes of the PIN under way or waiting.
    pin_changes: usize,
    /// The one store that may write or erase the saved list.
    list: Weak<()>,
}

/// Why no run of the folder may begin.
pub(in crate::core) enum NoRun {
    RunActive,
    PinChanging,
}

/// The one run of the folder, until dropped.
pub(in crate::core) struct RunClaim(Arc<Mutex<Busy>>);

impl Drop for RunClaim {
    fn drop(&mut self) {
        busy(&self.0).run = false;
    }
}

/// Keeps every run from starting, until dropped.
pub(in crate::core) struct PinChangeClaim(Arc<Mutex<Busy>>);

impl Drop for PinChangeClaim {
    fn drop(&mut self) {
        busy(&self.0).pin_changes -= 1;
    }
}

fn busy(busy: &Mutex<Busy>) -> std::sync::MutexGuard<'_, Busy> {
    busy.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why the data folder cannot be used. The texts are technical diagnostics, not
/// interface copy.
#[derive(Debug, thiserror::Error)]
pub enum DataDirError {
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Lock(#[from] LockError),
}

/// Why this copy of the app may not work on the data folder.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another copy of the app uses the data folder")]
    InUse,
    /// Also where the file system has no locks: nothing then shows that this
    /// is the only copy, so it is treated like a second one.
    #[error("the data folder cannot be locked")]
    Unavailable(#[source] io::Error),
    #[error("the app is restarting with admin rights")]
    Restarting,
}

impl DataDir {
    /// The real `KnockKnock-data` folder next to the app, created if absent and
    /// locked. Only the app start calls this, so a second copy of the app gets
    /// no folder, and with it nothing to save, delete or recover with.
    pub fn portable() -> Result<Self, DataDirError> {
        let path =
            knockknock_engine::paths::portable_data_dir().map_err(DataDirError::Unavailable)?;
        let dir = Self::new(path);
        dir.lock_at_start(std::env::args_os().skip(1))?;
        // Off the start: the folder can hold thousands of small files. What is
        // left when the app closes first goes at the next start.
        let path = dir.path.clone();
        std::thread::spawn(move || remove_old_web_data(&path));
        Ok(dir)
    }

    /// Not locked yet; a run locks it before anything else.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Arc::default(),
            restart: Arc::default(),
            busy: Arc::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take the folder for this copy of the app, or keep it if already taken.
    pub(in crate::core) fn lock(&self) -> Result<(), LockError> {
        if self.is_restarting() {
            return Err(LockError::Restarting);
        }
        let mut held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            fs::create_dir_all(&self.path).map_err(LockError::Unavailable)?;
            let file = File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.path.join(LOCK_FILE))
                .map_err(LockError::Unavailable)?;
            match file.try_lock() {
                Ok(()) => *held = Some(file),
                Err(TryLockError::WouldBlock) => return Err(LockError::InUse),
                Err(TryLockError::Error(error)) => return Err(LockError::Unavailable(error)),
            }
        }
        Ok(())
    }

    /// [`Self::lock`] for the start of the app. A copy that was started to
    /// replace another one waits for that one to end.
    fn lock_at_start(&self, args: impl IntoIterator<Item = OsString>) -> Result<(), LockError> {
        let restarted = args.into_iter().any(|arg| arg == RESTARTED);
        self.lock_within(if restarted {
            RESTART_WAIT
        } else {
            Duration::ZERO
        })
    }

    /// Try again for `wait` while another holds it. A child process of the other
    /// copy can hold it for a moment longer: on Unix it has a copy of the open
    /// file until its own program starts.
    pub(in crate::core) fn lock_within(&self, wait: Duration) -> Result<(), LockError> {
        let started = Instant::now();
        loop {
            match self.lock() {
                Err(LockError::InUse) if started.elapsed() < wait => std::thread::sleep(RETRY),
                result => return result,
            }
        }
    }

    /// A run and a change of the PIN keep each other out, under one lock, so
    /// that neither can slip in between.
    pub(in crate::core) fn claim_run(&self) -> Result<RunClaim, NoRun> {
        let mut busy = busy(&self.busy);
        if busy.run {
            return Err(NoRun::RunActive);
        }
        if busy.pin_changes > 0 {
            return Err(NoRun::PinChanging);
        }
        busy.run = true;
        Ok(RunClaim(self.busy.clone()))
    }

    /// `None` while a run is under way. Changes queue among themselves at the
    /// store, so any number of them may hold one.
    pub(in crate::core) fn claim_pin_change(&self) -> Option<PinChangeClaim> {
        let mut busy = busy(&self.busy);
        if busy.run {
            return None;
        }
        busy.pin_changes += 1;
        Some(PinChangeClaim(self.busy.clone()))
    }

    /// Whether `owner` is, or now becomes, the one that may write or erase the
    /// saved list. It stays that until the last handle on `owner` is gone.
    pub(in crate::core) fn claim_list(&self, owner: &Arc<()>) -> bool {
        let mut busy = busy(&self.busy);
        match busy.list.upgrade() {
            Some(held) => Arc::ptr_eq(&held, owner),
            None => {
                busy.list = Arc::downgrade(owner);
                true
            }
        }
    }

    /// Whether a restart is asked for or done. Nothing new is begun then.
    pub(in crate::core) fn is_restarting(&self) -> bool {
        self.restart.load(Ordering::SeqCst) != STAYING
    }

    /// Asked by whatever changes a file in the folder, right before it does: a
    /// copy that another one is replacing changes nothing.
    pub(in crate::core) fn writable(&self) -> io::Result<()> {
        if self.restart.load(Ordering::SeqCst) == LEAVING {
            return Err(io::Error::other("the app is restarting"));
        }
        Ok(())
    }

    /// `None` when a restart is already under way.
    pub(in crate::core) fn begin_restart(&self) -> Option<Restart> {
        self.restart
            .compare_exchange(STAYING, ASKING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then(|| Restart(self.restart.clone()))
    }
}

/// A restart that is being asked for. Dropping it takes it back.
pub(in crate::core) struct Restart(Arc<AtomicU8>);

impl Restart {
    /// Another copy was started: from now on this one changes nothing.
    pub fn leave(self) {
        self.0.store(LEAVING, Ordering::SeqCst);
    }
}

impl Drop for Restart {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(ASKING, STAYING, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// The web interface of 0.7.1 and older kept its browser data here. Only a real
/// folder goes: a link in its place is left alone, and links inside are removed
/// without following them.
fn remove_old_web_data(data_dir: &Path) {
    let folder = data_dir.join("webview");
    if fs::symlink_metadata(&folder).is_ok_and(|found| found.is_dir()) {
        if let Err(error) = fs::remove_dir_all(&folder) {
            eprintln!("old web data: {error}");
        }
    }
}

#[cfg(test)]
mod tests;
