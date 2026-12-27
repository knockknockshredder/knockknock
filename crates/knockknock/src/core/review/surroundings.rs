//! What of this computer a review looks at, so that tests can put temporary
//! folders in its place.

use std::path::{Path, PathBuf};

use knockknock_engine::browser::process::has_running_processes;
use knockknock_engine::drive::{detect_drive_info, DriveType};
use knockknock_engine::shredder::cancel::CancellationToken;
#[cfg(test)]
use knockknock_engine::shredder::review::BrowserToClose;
use knockknock_engine::shredder::review::{review_deletion, DeletionReview, ReviewRequest};

use crate::core::browser_data::{system_folders, DataFolders};
use crate::core::scan::{detected_profiles, ListedBin, Protection, TrashReason, TrashReport};

type Trash = Box<dyn Fn() -> Result<TrashReport, TrashReason> + Send + Sync>;
type Listed = Box<dyn Fn() -> Result<Vec<ListedBin>, TrashReason> + Send + Sync>;
type Profiles = Box<dyn Fn(&str) -> Vec<PathBuf> + Send + Sync>;
type Magnetic = Box<dyn Fn(&Path) -> bool + Send + Sync>;
type Engine = Box<dyn Fn(&ReviewRequest, &Protection) -> DeletionReview + Send + Sync>;
type Running = Box<dyn Fn(&str, &[PathBuf]) -> bool + Send + Sync>;

pub(super) struct Surroundings {
    pub trash: Trash,
    /// The bins entry by entry, for a retry, which takes only some of them.
    pub listed: Listed,
    /// The profile folders detection finds for a browser id.
    pub profiles: Profiles,
    /// Whether the path is on a drive known to be magnetic.
    pub magnetic: Magnetic,
    pub review: Engine,
    pub data: DataFolders,
    /// Whether closing the browser using these folders would find processes.
    pub running: Running,
}

impl Surroundings {
    pub fn system() -> Self {
        Self {
            trash: Box::new(knockknock_engine::trash::scan),
            listed: Box::new(|| {
                // A review is not cancelled.
                knockknock_engine::trash::list(&CancellationToken::new())
                    .map(Option::unwrap_or_default)
            }),
            profiles: Box::new(detected_profiles),
            magnetic: Box::new(is_magnetic),
            review: Box::new(review_deletion),
            data: Box::new(system_folders),
            running: Box::new(has_running_processes),
        }
    }
}

/// What a test says about the drives below its temporary folders.
#[cfg(test)]
#[derive(Default)]
pub(in crate::core) struct Drives {
    pub magnetic: std::sync::atomic::AtomicBool,
    /// Whether a review offers free-space cleanup.
    pub trim_offered: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl Surroundings {
    pub fn standing_in(
        root: PathBuf,
        listed: impl Fn() -> Vec<ListedBin> + Send + Sync + 'static,
        profiles: Vec<PathBuf>,
        open: impl Fn(&str) -> bool + Send + Sync + 'static,
        drives: std::sync::Arc<Drives>,
    ) -> Self {
        use std::sync::atomic::Ordering::Relaxed;
        let offers = drives.clone();
        let open = std::sync::Arc::new(open);
        let running = open.clone();
        let listed = std::sync::Arc::new(listed);
        let again = listed.clone();
        Self {
            trash: Box::new(move || {
                Ok(TrashReport {
                    bins: super::build::report(&listed()),
                })
            }),
            listed: Box::new(move || Ok(again())),
            profiles: Box::new(move |_| profiles.clone()),
            magnetic: Box::new(move |_| drives.magnetic.load(Relaxed)),
            // The engine would list the real bins to find the entries, and the
            // real processes to find open browsers.
            review: Box::new(move |request, protection| {
                let without = ReviewRequest {
                    bins: Vec::new(),
                    browsers: Vec::new(),
                    ..request.clone()
                };
                let mut review = review_deletion(&without, protection);
                // Not what the drive of the temporary folder can do.
                review.cleanup.free_space = offers.trim_offered.load(Relaxed);
                review.browsers_to_close = request
                    .browsers
                    .iter()
                    .filter(|browser| open(&browser.browser_id))
                    .map(|browser| BrowserToClose {
                        browser_id: browser.browser_id.clone(),
                        name: browser.browser_id.clone(),
                    })
                    .collect();
                review
            }),
            data: Box::new(move |browser| vec![root.join(browser), root.join("far").join(browser)]),
            running: Box::new(move |browser, _| running(browser)),
        }
    }
}

/// A drive that cannot be classified is not magnetic.
fn is_magnetic(path: &Path) -> bool {
    matches!(
        detect_drive_info(path).map(|info| info.drive_type),
        Ok(DriveType::Hdd | DriveType::UsbHdd)
    )
}
