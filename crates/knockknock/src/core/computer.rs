//! The computer a session works on, chosen here and nowhere else: this one, or
//! the folder of a test or a demo. What reads or changes the computer beyond the
//! data folder comes from a [`Computer`]: the browsers, the review, the run and
//! the restart as administrator.
//!
//! - `stand_ins`: the folder of a test or a demo and what stands in it for this
//!   computer's browsers, Trash, processes, drives and cleanup.

#[cfg(any(target_os = "macos", test))]
mod file_vault;
#[cfg(any(test, feature = "driver"))]
mod stand_ins;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use knockknock_engine::browser::cleanup::profile_files;
use knockknock_engine::browser::paths::{browser_running_state, BROWSER_PATHS};
use knockknock_engine::browser::types::BrowserRunningStatus;

use super::elevation::Elevation;
use super::review::Reviews;
use super::run::Runner;
#[cfg(any(test, feature = "driver"))]
use super::scan::ListedBin;
use super::scan::{
    admin_files, check_root, detected_profiles, protection, AdminFiles, CancellationToken,
    EntryKind, FailureReason, ItemScan, Places, PROFILE_PARTS,
};
use super::vault::{Item, PresetStore};
use super::DataDir;
#[cfg(test)]
pub use stand_ins::Prompt;
#[cfg(any(test, feature = "driver"))]
pub(in crate::core) use stand_ins::StandIns;

/// Whether the browser using a profile runs. It is closed only if that is sure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Running {
    Closed,
    Open,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub path: PathBuf,
    pub running: Running,
}

/// A browser with profiles on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browser {
    pub id: String,
    pub profiles: Vec<Profile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileFile {
    /// Relative to the profile.
    pub name: String,
    pub bytes: u64,
}

/// One per session. There is no default: who builds a session says which
/// computer it works on.
#[derive(Clone)]
pub struct Computer {
    /// A folder in place of this computer.
    #[cfg(any(test, feature = "driver"))]
    stand_ins: Option<std::sync::Arc<StandIns>>,
}

impl Computer {
    pub fn system() -> Self {
        Self {
            #[cfg(any(test, feature = "driver"))]
            stand_ins: None,
        }
    }

    /// `folder` in place of this computer, with these browsers and bins in it.
    /// Nothing outside it is deleted, and nothing of this computer is asked to
    /// close, list, trim or restart. Fails if a profile or a bin entry is not
    /// inside.
    #[cfg(any(test, feature = "driver"))]
    pub fn standing_in(
        folder: &Path,
        browsers: Vec<Browser>,
        bins: Vec<ListedBin>,
    ) -> std::io::Result<Self> {
        let stand_ins = StandIns::new(folder, browsers, bins)?;
        Ok(Self {
            stand_ins: Some(std::sync::Arc::new(stand_ins)),
        })
    }

    /// Whether a folder stands in for this computer.
    #[cfg(all(feature = "driver", not(test)))]
    pub fn is_stand_in(&self) -> bool {
        self.stand_ins.is_some()
    }

    /// Makes a run of this stand-in computer wait before its first file.
    #[cfg(test)]
    pub fn hold_runs(&self) -> std::sync::MutexGuard<'_, ()> {
        let stand_ins = self.stand_ins.as_ref().expect("a stand-in computer");
        stand_ins
            .hold
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Lets this stand-in computer offer the restart, with a prompt that opens
    /// nothing.
    #[cfg(test)]
    pub fn stand_in_prompt(&self) -> std::sync::Arc<Prompt> {
        let stand_ins = self.stand_ins.as_ref().expect("a stand-in computer");
        let mut prompt = stand_ins
            .prompt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prompt.get_or_insert_default().clone()
    }

    /// Has this stand-in computer say that FileVault is on or off.
    #[cfg(test)]
    pub fn set_file_vault(&self, on: bool) {
        let stand_ins = self.stand_ins.as_ref().expect("a stand-in computer");
        *stand_ins
            .file_vault
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(on);
    }

    #[cfg(test)]
    fn prompt(&self) -> Option<std::sync::Arc<Prompt>> {
        let stand_ins = self.stand_ins.as_ref()?;
        let prompt = stand_ins.prompt.lock();
        prompt
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Has this stand-in computer say that these need administrator rights.
    #[cfg(test)]
    pub fn set_admin_files(&self, found: AdminFiles) {
        let stand_ins = self.stand_ins.as_ref().expect("a stand-in computer");
        *stand_ins
            .admin_files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = found;
    }

    /// The review and the run of this computer.
    pub fn core(&self, dir: &DataDir, presets: &PresetStore) -> (Reviews, Runner) {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            let reviews = Reviews::standing_in_folder(dir.clone(), presets.clone(), stand_ins);
            let runner =
                Runner::standing_in_folder(dir.clone(), presets.clone(), &reviews, stand_ins);
            return (reviews, runner);
        }
        let reviews = Reviews::new(dir.clone(), presets.clone());
        let runner = Runner::new(dir.clone(), presets.clone(), reviews.clone());
        (reviews, runner)
    }

    /// The restart as administrator, which a folder does not have.
    pub fn elevation(&self, runner: Runner) -> Elevation {
        #[cfg(test)]
        if let Some(prompt) = self.prompt() {
            return Elevation::with(runner, Box::new(prompt));
        }
        #[cfg(any(test, feature = "driver"))]
        if self.stand_ins.is_some() {
            return Elevation::with(runner, Box::new(stand_ins::NoRestart));
        }
        Elevation::new(runner)
    }

    /// Looks at the disk and at lock files, so call it off the interface thread.
    pub fn browsers(&self) -> Vec<Browser> {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            return stand_ins.browsers();
        }
        BROWSER_PATHS
            .iter()
            .filter_map(|browser| {
                let profiles: Vec<Profile> = detected_profiles(browser.id)
                    .into_iter()
                    .map(|path| Profile {
                        running: match browser_running_state(browser.id, &path) {
                            BrowserRunningStatus::Closed => Running::Closed,
                            BrowserRunningStatus::Running => Running::Open,
                            BrowserRunningStatus::Unknown => Running::Unknown,
                        },
                        path,
                    })
                    .collect();
                (!profiles.is_empty()).then(|| Browser {
                    id: browser.id.to_owned(),
                    profiles,
                })
            })
            .collect()
    }

    /// Whether FileVault is on, if any of `deleted` was on this Mac's own drive.
    /// It starts a program, so call it off the interface thread.
    pub fn file_vault(&self, deleted: &[PathBuf]) -> Option<bool> {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            let state = stand_ins.file_vault.lock();
            return *state.unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        #[cfg(target_os = "macos")]
        return file_vault::state(deleted);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = deleted;
            None
        }
    }

    /// Which of what the items delete needs administrator rights; `counted`
    /// holds the scan of each. `None` when cancelled. Reads the permissions of
    /// every entry, so call it off the interface thread. A folder has none
    /// unless a test says so.
    pub fn admin_files(
        &self,
        items: &[Item],
        counted: &[ItemScan],
        cancel: &CancellationToken,
    ) -> Option<AdminFiles> {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            let found = stand_ins.admin_files.lock();
            return Some(
                found
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            );
        }
        admin_files(items, counted, cancel)
    }

    /// Where one count looks. Build one for each count, so that it has the
    /// current protection setting.
    pub fn places(&self, dir: &DataDir) -> Result<Places, FailureReason> {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            let profiles = stand_ins.browsers().into_iter().flat_map(|browser| {
                let paths = browser.profiles.into_iter().map(|profile| profile.path);
                paths.map(move |path| (browser.id.clone(), path))
            });
            return Places::with_stand_ins(dir, profiles.collect(), stand_ins.listing());
        }
        Places::system(dir)
    }
}

/// The files of a profile that deletion takes, by name; the rest of the folder
/// stays. Reads names and metadata only.
pub fn profile_contents(dir: &DataDir, profile: &Path) -> Result<Vec<ProfileFile>, FailureReason> {
    let (_, kind) = check_root(profile, &protection(dir)?)?;
    if kind != EntryKind::Folder {
        return Err(FailureReason::KindMismatch);
    }
    let files = profile_files(profile, &PROFILE_PARTS).map_err(|_| FailureReason::Io)?;
    let mut found: Vec<ProfileFile> = files
        .into_iter()
        .filter_map(|file| {
            // One that is gone meanwhile has nothing to delete.
            let metadata = std::fs::symlink_metadata(&file).ok()?;
            let name = file.strip_prefix(profile).unwrap_or(&file);
            Some(ProfileFile {
                name: name.to_string_lossy().into_owned(),
                bytes: metadata.len(),
            })
        })
        .collect();
    found.sort_by_cached_key(|file| file.name.to_lowercase());
    Ok(found)
}
