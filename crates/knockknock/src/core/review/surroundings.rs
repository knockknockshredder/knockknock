//! What of this computer a review looks at, so that tests can put temporary
//! folders in its place.

use std::path::{Path, PathBuf};

use knockknock_engine::drive::{detect_drive_info, DriveType};
use knockknock_engine::shredder::review::{review_deletion, DeletionReview, ReviewRequest};

use crate::core::scan::{detected_profiles, Protection, TrashReason, TrashReport};

type Trash = Box<dyn Fn() -> Result<TrashReport, TrashReason> + Send + Sync>;
type Profiles = Box<dyn Fn(&str) -> Vec<PathBuf> + Send + Sync>;
type Magnetic = Box<dyn Fn(&Path) -> bool + Send + Sync>;
type Engine = Box<dyn Fn(&ReviewRequest, &Protection) -> DeletionReview + Send + Sync>;

pub(super) struct Surroundings {
    pub trash: Trash,
    /// The profile folders detection finds for a browser id.
    pub profiles: Profiles,
    /// Whether the path is on a drive known to be magnetic.
    pub magnetic: Magnetic,
    pub review: Engine,
}

impl Surroundings {
    pub fn system() -> Self {
        Self {
            trash: Box::new(knockknock_engine::trash::scan),
            profiles: Box::new(detected_profiles),
            magnetic: Box::new(is_magnetic),
            review: Box::new(review_deletion),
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
