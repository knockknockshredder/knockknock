//! What of this computer a review looks at, so that tests can put temporary
//! folders in its place.

use std::path::{Path, PathBuf};

#[cfg(any(test, feature = "driver"))]
use knockknock_engine::browser::paths::browser_by_id;
use knockknock_engine::browser::process::has_running_processes;
use knockknock_engine::drive::{detect_drive_info, DriveType};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::review::{review_deletion, DeletionReview, ReviewRequest};
#[cfg(any(test, feature = "driver"))]
use knockknock_engine::shredder::review::{BlockedItem, BrowserToClose};

use crate::core::admin_helper;
use crate::core::browser_data::{system_folders, DataFolders};
#[cfg(any(test, feature = "driver"))]
use crate::core::computer::{Running as State, StandIns};
#[cfg(any(test, feature = "driver"))]
use crate::core::scan::FailureReason;
use crate::core::scan::{
    admin_files, detected_profiles, AdminFiles, ItemScan, ListedBin, Protection, TrashReason,
    TrashReport,
};
use crate::core::vault::Item;

type Trash = Box<dyn Fn() -> Result<TrashReport, TrashReason> + Send + Sync>;
type Listed = Box<dyn Fn() -> Result<Vec<ListedBin>, TrashReason> + Send + Sync>;
type Profiles = Box<dyn Fn(&str) -> Vec<PathBuf> + Send + Sync>;
type Magnetic = Box<dyn Fn(&Path) -> bool + Send + Sync>;
type Engine = Box<dyn Fn(&ReviewRequest, &Protection) -> DeletionReview + Send + Sync>;
type Running = Box<dyn Fn(&str, &[PathBuf]) -> bool + Send + Sync>;
type Admin =
    Box<dyn Fn(&[Item], &[ItemScan], &CancellationToken) -> Option<AdminFiles> + Send + Sync>;
type Helper = Box<dyn Fn() -> bool + Send + Sync>;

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
    /// Which of what the items delete needs administrator rights. `None` when
    /// cancelled.
    pub admin: Admin,
    /// Whether the administrator helper can be started. It opens no prompt.
    pub helper: Helper,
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
            admin: Box::new(admin_files),
            helper: Box::new(|| admin_helper::system().availability().is_ok()),
        }
    }
}

#[cfg(any(test, feature = "driver"))]
impl Surroundings {
    /// What a folder that stands in for this computer answers. Nothing here
    /// lists bins or processes of this computer.
    pub fn demo(stand_ins: &std::sync::Arc<StandIns>) -> Self {
        let (trash, listed, profiles) = (stand_ins.clone(), stand_ins.clone(), stand_ins.clone());
        let (engine, data, running) = (stand_ins.clone(), stand_ins.clone(), stand_ins.clone());
        let (admin, helper) = (stand_ins.clone(), stand_ins.clone());
        Self {
            trash: Box::new(move || {
                Ok(TrashReport {
                    bins: super::build::report(&trash.listing()),
                })
            }),
            listed: Box::new(move || Ok(listed.listing())),
            profiles: Box::new(move |browser| profiles.profiles(browser)),
            magnetic: Box::new(|_| false),
            review: Box::new(move |request, protection| {
                // The engine would list the real bins and processes, and judge
                // targets anywhere.
                let (inside, outside): (Vec<String>, Vec<String>) = request
                    .targets
                    .iter()
                    .cloned()
                    .partition(|path| engine.holds(path.as_ref()));
                let mut review = review_deletion(
                    &ReviewRequest {
                        targets: inside,
                        ..Default::default()
                    },
                    protection,
                );
                review
                    .blocked
                    .extend(outside.into_iter().map(|path| BlockedItem {
                        path,
                        reason: FailureReason::ProtectedSystem,
                    }));
                // Offered so that the consent can be tried: nothing is trimmed.
                review.cleanup.free_space = true;
                review.cleanup.restart_to_finish = false;
                review.browsers_to_close = request
                    .browsers
                    .iter()
                    .filter(|browser| engine.running(&browser.browser_id) == State::Open)
                    .filter_map(|browser| browser_by_id(&browser.browser_id))
                    .map(|browser| BrowserToClose {
                        browser_id: browser.id.to_owned(),
                        name: browser.name.to_owned(),
                    })
                    .collect();
                review
            }),
            data: Box::new(move |browser| data.data_folders(browser)),
            running: Box::new(move |browser, _| running.running(browser) == State::Open),
            admin: Box::new(move |_, _, _| Some(admin.admin_files())),
            // A folder has no administrator: there is nothing to start.
            helper: Box::new(move || helper.has_helper()),
        }
    }
}

/// What a test says about the drives below its temporary folders, and about
/// what in them needs administrator rights.
#[cfg(test)]
#[derive(Default)]
pub(in crate::core) struct Drives {
    pub magnetic: std::sync::atomic::AtomicBool,
    /// Whether a review offers free-space cleanup.
    pub trim_offered: std::sync::atomic::AtomicBool,
    pub admin: std::sync::Mutex<AdminFiles>,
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
            magnetic: Box::new({
                let drives = drives.clone();
                move |_| drives.magnetic.load(Relaxed)
            }),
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
            admin: Box::new(move |_, _, _| Some(drives.admin.lock().unwrap().clone())),
            helper: Box::new(|| true),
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
