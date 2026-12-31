//! A folder in place of this computer. Everything a test or a demo puts in the
//! place of browsers, the Trash, processes and administrator prompts answers
//! from here, and what it does not know it takes as unknown, never from the
//! system.

use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Browser, Running};
use crate::core::browser_data::lies_below;
use crate::core::elevation::{RestartError, System, Unavailable};
use crate::core::scan::{AdminFiles, ListedBin};

pub(in crate::core) struct StandIns {
    folder: PathBuf,
    browsers: Vec<Browser>,
    bins: Vec<ListedBin>,
    /// The browsers that a run has closed.
    closed: Mutex<BTreeSet<String>>,
    /// While a test holds it, a run waits before its first file.
    #[cfg(test)]
    pub hold: Mutex<()>,
    /// The administrator prompt, once a test asks for one.
    #[cfg(test)]
    pub prompt: Mutex<Option<std::sync::Arc<Prompt>>>,
    /// Whether FileVault is on. Unknown unless a test says so.
    pub file_vault: Mutex<Option<bool>>,
    /// What needs administrator rights. Nothing unless a test says so.
    pub admin_files: Mutex<AdminFiles>,
    /// Whether there is a helper to ask for. It declines every time.
    #[cfg(test)]
    pub helper: std::sync::atomic::AtomicBool,
}

impl StandIns {
    pub fn new(folder: &Path, browsers: Vec<Browser>, bins: Vec<ListedBin>) -> io::Result<Self> {
        let stand_ins = Self {
            folder: folder.to_path_buf(),
            browsers,
            bins,
            closed: Mutex::default(),
            #[cfg(test)]
            hold: Mutex::default(),
            #[cfg(test)]
            prompt: Mutex::default(),
            file_vault: Mutex::default(),
            admin_files: Mutex::default(),
            #[cfg(test)]
            helper: Default::default(),
        };
        let profiles = stand_ins.browsers.iter().flat_map(|browser| {
            let paths = browser.profiles.iter().map(|profile| &profile.path);
            paths.collect::<Vec<_>>()
        });
        let entries = stand_ins.bins.iter().flat_map(|bin| &bin.entries);
        let outside = profiles
            .chain(entries.map(|entry| &entry.stored))
            .find(|path| !stand_ins.holds(path));
        match outside {
            Some(path) => Err(io::Error::other(format!(
                "not inside the demo folder: {}",
                path.display()
            ))),
            None => Ok(stand_ins),
        }
    }

    /// Whether deleting `path` stays inside the folder: it lies below it as it
    /// really is, and says so without `..`.
    pub fn holds(&self, path: &Path) -> bool {
        let plain = path.is_absolute()
            && !path
                .components()
                .any(|part| matches!(part, Component::ParentDir));
        match (path.to_str(), self.folder.to_str()) {
            (Some(path), Some(folder)) => plain && lies_below(path, folder),
            _ => false,
        }
    }

    fn closed(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.closed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The browsers as they are now.
    pub fn browsers(&self) -> Vec<Browser> {
        let closed = self.closed();
        let mut browsers = self.browsers.clone();
        for browser in &mut browsers {
            if closed.contains(&browser.id) {
                for profile in &mut browser.profiles {
                    profile.running = Running::Closed;
                }
            }
        }
        browsers
    }

    /// Unknown also for a browser that does not stand here.
    pub fn running(&self, browser_id: &str) -> Running {
        let browsers = self.browsers();
        let Some(browser) = browsers.iter().find(|browser| browser.id == browser_id) else {
            return Running::Unknown;
        };
        let is = |running| {
            browser
                .profiles
                .iter()
                .any(|profile| profile.running == running)
        };
        if is(Running::Unknown) {
            Running::Unknown
        } else if is(Running::Open) {
            Running::Open
        } else {
            Running::Closed
        }
    }

    /// Closes an open browser. One whose state is unknown stays as it is.
    pub fn close(&self, browser_id: &str) {
        if self.running(browser_id) == Running::Open {
            self.closed().insert(browser_id.to_owned());
        }
    }

    /// What needs administrator rights here.
    pub fn admin_files(&self) -> AdminFiles {
        let found = self.admin_files.lock();
        found.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// A folder has no administrator. A stand-in that deleted with other rights
    /// than the demo's own would show nothing true.
    pub fn has_helper(&self) -> bool {
        #[cfg(test)]
        return self.helper.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(test))]
        false
    }

    pub fn profiles(&self, browser_id: &str) -> Vec<PathBuf> {
        self.browsers
            .iter()
            .filter(|browser| browser.id == browser_id)
            .flat_map(|browser| browser.profiles.iter().map(|profile| profile.path.clone()))
            .collect()
    }

    /// The folders the profiles lie in.
    pub fn data_folders(&self, browser_id: &str) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = self
            .profiles(browser_id)
            .iter()
            .filter_map(|profile| profile.parent().map(Path::to_path_buf))
            .filter(|folder| self.holds(folder))
            .collect();
        folders.dedup();
        folders
    }

    /// The bins with the entries that are still there.
    pub fn listing(&self) -> Vec<ListedBin> {
        let mut bins = self.bins.clone();
        for bin in &mut bins {
            bin.entries
                .retain(|entry| std::fs::symlink_metadata(&entry.stored).is_ok());
        }
        bins
    }
}

/// Stands where Windows would ask: it counts and gives the answer set here.
#[cfg(test)]
#[derive(Default)]
pub struct Prompt {
    pub asked: std::sync::atomic::AtomicUsize,
    /// `None` answers as if the user agreed.
    pub answer: Mutex<Option<RestartError>>,
}

#[cfg(test)]
impl System for std::sync::Arc<Prompt> {
    fn may_restart(&self) -> Result<(), Unavailable> {
        Ok(())
    }

    fn run_as_admin(&self, _: &Path, _: &str) -> Result<(), RestartError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        match answer.as_ref() {
            None => Ok(()),
            Some(RestartError::Declined) => Err(RestartError::Declined),
            Some(other) => Err(RestartError::Failed(other.to_string())),
        }
    }
}

/// A folder has no restart as administrator.
pub(super) struct NoRestart;

impl System for NoRestart {
    fn may_restart(&self) -> Result<(), Unavailable> {
        Err(Unavailable::NotSupported)
    }

    fn run_as_admin(&self, _: &Path, _: &str) -> Result<(), RestartError> {
        Err(RestartError::Failed("not supported".to_owned()))
    }
}
