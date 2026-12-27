//! What the screens that add things look at on this computer: the browsers, and
//! what lies inside a profile. A test or a demo puts its own browsers and bins
//! in their place, so that it never reads the real ones. Those stand in for
//! counting and showing only.

use std::path::{Path, PathBuf};

use knockknock_engine::browser::cleanup::profile_files;
use knockknock_engine::browser::paths::{browser_running_state, BROWSER_PATHS};
use knockknock_engine::browser::types::BrowserRunningStatus;

#[cfg(any(test, feature = "driver"))]
use super::scan::ListedBin;
use super::scan::{
    check_root, detected_profiles, protection, EntryKind, FailureReason, Places, PROFILE_PARTS,
};
use super::DataDir;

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

/// One per session.
#[derive(Clone, Default)]
pub struct Computer {
    /// Browsers and Trash in place of the real ones.
    #[cfg(any(test, feature = "driver"))]
    stand_ins: Option<std::sync::Arc<(Vec<Browser>, Vec<ListedBin>)>>,
}

impl Computer {
    /// Temporary folders in place of the browsers and of the Trash.
    #[cfg(any(test, feature = "driver"))]
    pub fn standing_in(browsers: Vec<Browser>, bins: Vec<ListedBin>) -> Self {
        Self {
            stand_ins: Some(std::sync::Arc::new((browsers, bins))),
        }
    }

    /// Looks at the disk and at lock files, so call it off the interface thread.
    pub fn browsers(&self) -> Vec<Browser> {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            return stand_ins.0.clone();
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

    /// Where one count looks. Build one for each count, so that it has the
    /// current protection setting.
    pub fn places(&self, dir: &DataDir) -> Result<Places, FailureReason> {
        #[cfg(any(test, feature = "driver"))]
        if let Some(stand_ins) = &self.stand_ins {
            let (browsers, bins) = stand_ins.as_ref();
            let profiles = browsers.iter().flat_map(|browser| {
                let paths = browser.profiles.iter().map(|profile| profile.path.clone());
                paths.map(|path| (browser.id.clone(), path))
            });
            return Places::with_stand_ins(dir, profiles.collect(), bins.clone());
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
