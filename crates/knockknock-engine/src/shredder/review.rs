//! What a deletion would do before anything is changed.

use crate::browser::paths::{browser_by_id, is_link_metadata};
use crate::cleanup::{cleanup_offer, CleanupOffer, RunId, RunRecord};
use crate::shredder::errors::ShredError;
use crate::shredder::policy::{classify_target, Protection, TargetCheck};
use crate::shredder::storage;
use crate::shredder::types::{FailureReason, RecoverableReason};
use crate::shredder::validation::{classify_path, is_network_drive, PathClassification};
use crate::trash::BinSelection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewRequest {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub browsers: Vec<ReviewBrowser>,
    #[serde(default)]
    pub bins: Vec<BinSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewBrowser {
    pub browser_id: String,
    #[serde(default)]
    pub profile_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedItem {
    pub path: String,
    pub reason: FailureReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedItem {
    pub path: String,
    pub reason: FailureReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserToClose {
    pub browser_id: String,
    pub name: String,
}

/// What is expected for one item that will be deleted. A forecast from before
/// anything is opened for writing, not a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForecastItem {
    pub path: String,
    /// Judged by its volume only; the files inside were not looked at.
    pub folder: bool,
    /// Why the data may stay recoverable; `None` when overwriting in place is
    /// expected.
    pub reason: Option<RecoverableReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeletionReview {
    pub read_only: Vec<String>,
    pub protected: Vec<ProtectedItem>,
    pub blocked: Vec<BlockedItem>,
    pub browsers_to_close: Vec<BrowserToClose>,
    pub cleanup: CleanupOffer,
    /// The stored protection value this review actually used.
    pub protect_system_files: bool,
    pub forecast: Vec<ForecastItem>,
    /// A selected item is on NTFS, where shadow copies may keep older versions.
    pub shadow_copies_possible: bool,
}

pub fn review_deletion(request: &ReviewRequest, protection: &Protection) -> DeletionReview {
    let bin_items = crate::trash::selected_paths(&request.bins);
    review_with(request, &bin_items, protection)
}

/// `review_deletion` with the selected bin items already looked up.
fn review_with(
    request: &ReviewRequest,
    bin_items: &[PathBuf],
    protection: &Protection,
) -> DeletionReview {
    let mut review = DeletionReview {
        read_only: Vec::new(),
        protected: Vec::new(),
        blocked: Vec::new(),
        browsers_to_close: Vec::new(),
        cleanup: CleanupOffer {
            free_space: false,
            restart_to_finish: false,
        },
        protect_system_files: protection.protect_system_files,
        forecast: Vec::new(),
        shadow_copies_possible: false,
    };
    let mut record = RunRecord::new(RunId(String::new()));
    let mut targets = TargetCheck::new(&protection.locations, protection.protect_system_files);
    for path in &request.targets {
        review_target(path, protection, &mut targets, &mut review, &mut record);
    }
    for path in bin_items {
        review_target(
            &path.to_string_lossy(),
            protection,
            &mut targets,
            &mut review,
            &mut record,
        );
    }
    let mut listed = HashSet::new();
    for browser in &request.browsers {
        if !listed.insert(browser.browser_id.as_str()) {
            continue;
        }
        let Some(known) = browser_by_id(&browser.browser_id) else {
            continue;
        };
        let profiles: Vec<PathBuf> = browser.profile_paths.iter().map(PathBuf::from).collect();
        for profile in &profiles {
            if std::fs::symlink_metadata(profile)
                .is_ok_and(|metadata| metadata.is_dir() && !is_link_metadata(&metadata))
            {
                record.add_removed(profile, true, false);
            }
        }
        if crate::browser::process::has_running_processes(known.id, &profiles) {
            review.browsers_to_close.push(BrowserToClose {
                browser_id: known.id.to_string(),
                name: known.name.to_string(),
            });
        }
    }
    review.cleanup = cleanup_offer(&record);
    review
}

fn is_protected_reason(reason: FailureReason) -> bool {
    matches!(
        reason,
        FailureReason::ProtectedSystem
            | FailureReason::ProtectedMountRoot
            | FailureReason::ProtectedHome
    )
}

fn review_target(
    path_str: &str,
    protection: &Protection,
    targets: &mut TargetCheck,
    review: &mut DeletionReview,
    record: &mut RunRecord,
) {
    let path = Path::new(path_str);
    let blocked = |reason| BlockedItem {
        path: path_str.to_string(),
        reason,
    };
    if path.as_os_str().is_empty()
        || !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
    {
        review.blocked.push(blocked(FailureReason::InvalidPath));
        return;
    }
    if is_network_drive(path) {
        review.blocked.push(blocked(FailureReason::Network));
        return;
    }
    let classification = match classify_path(path) {
        Ok(classification) => classification,
        Err(error) => {
            review.blocked.push(blocked(error.failure_reason()));
            return;
        }
    };
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            review.blocked.push(blocked(
                ShredError::from_io_error(path.to_path_buf(), error).failure_reason(),
            ));
            return;
        }
    };
    // A reparse file that is no link (deduplication, cloud) can be deleted; a
    // folder with a reparse point is refused like a link.
    if metadata.file_type().is_symlink() || (!metadata.is_file() && is_link_metadata(&metadata)) {
        review.blocked.push(blocked(FailureReason::Link));
        return;
    }
    // A `.lnk` shortcut is ordinary file data. Only real filesystem links
    // are refused above.
    if matches!(classification, PathClassification::Shortcut { .. }) && !metadata.is_file() {
        review.blocked.push(blocked(FailureReason::Link));
        return;
    }
    if !metadata.is_file() && !metadata.is_dir() {
        review.blocked.push(blocked(FailureReason::SpecialFile));
        return;
    }

    match targets.check(path) {
        Err(reason) if is_protected_reason(reason) => {
            review.protected.push(ProtectedItem {
                path: path_str.to_string(),
                reason,
            });
            return;
        }
        Err(reason) => {
            review.blocked.push(blocked(reason));
            return;
        }
        Ok(()) => {}
    }
    if let Some(reason) =
        classify_target(path, &protection.locations).filter(|&reason| is_protected_reason(reason))
    {
        // Protection is off, so the location will be deleted; the confirmation
        // still has to name it.
        review.protected.push(ProtectedItem {
            path: path_str.to_string(),
            reason,
        });
    }

    record.add_removed(path, true, false);
    let folder = metadata.is_dir();
    let (reason, ntfs) = forecast_item(path, folder);
    review.shadow_copies_possible |= ntfs;
    review.forecast.push(ForecastItem {
        path: path_str.to_string(),
        folder,
        reason,
    });
    if metadata.is_file() {
        if is_read_only(&metadata) {
            review.read_only.push(path_str.to_string());
        }
    } else {
        collect_read_only(path, &mut review.read_only);
    }
}

/// An item that cannot be looked at is never forecast as overwritten.
fn forecast_item(path: &Path, folder: bool) -> (Option<RecoverableReason>, bool) {
    match open_to_inspect(path) {
        Ok(node) => storage::forecast(&node, folder),
        Err(_) => (Some(RecoverableReason::AllocationUnknown), false),
    }
}

/// A read-only handle on the item itself, never on the target of a link.
fn open_to_inspect(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        // Backup semantics is what lets a folder be opened.
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(path)
}

fn is_read_only(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        metadata.permissions().readonly()
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.uid() == rustix::process::geteuid().as_raw() && metadata.mode() & 0o200 == 0
    }
}

fn collect_read_only(directory: &Path, read_only: &mut Vec<String>) {
    let mut stack = vec![directory.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_link_metadata(&metadata) {
                continue;
            }
            if metadata.is_file() {
                if is_read_only(&metadata) {
                    read_only.push(path.to_string_lossy().into_owned());
                }
            } else if metadata.is_dir() {
                stack.push(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{cleanup_offer, RunId, RunRecord};
    use crate::shredder::policy::ProtectedLocations;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn locations(system: Vec<PathBuf>) -> ProtectedLocations {
        ProtectedLocations {
            system,
            ..ProtectedLocations::default()
        }
        .recorded()
        .expect("record the fake protected locations")
    }

    fn protection(system: Vec<PathBuf>, protect_system_files: bool) -> Protection {
        Protection {
            locations: locations(system),
            protect_system_files,
        }
    }

    fn request(targets: Vec<String>) -> ReviewRequest {
        ReviewRequest {
            targets,
            browsers: Vec::new(),
            bins: Vec::new(),
        }
    }

    fn path_string(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn every_item_to_be_deleted_is_forecast() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let file = temp.path().join("file.txt");
        std::fs::write(&file, b"data").expect("write file");
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).expect("create folder");
        std::fs::write(folder.join("inside.txt"), b"data").expect("write inside");
        let missing = temp.path().join("missing");

        let review = review_deletion(
            &request(vec![
                path_string(&file),
                path_string(&folder),
                path_string(&missing),
            ]),
            &protection(Vec::new(), true),
        );

        let listed: Vec<_> = review
            .forecast
            .iter()
            .map(|item| (item.path.clone(), item.folder))
            .collect();
        assert_eq!(
            listed,
            [(path_string(&file), false), (path_string(&folder), true)]
        );
    }

    #[test]
    fn an_item_that_cannot_be_opened_is_forecast_as_unknown() {
        let temp = tempfile::tempdir().expect("temporary directory");

        assert_eq!(
            forecast_item(&temp.path().join("gone"), false),
            (Some(RecoverableReason::AllocationUnknown), false)
        );
    }

    /// Deduplication and cloud providers leave such files. They can be
    /// deleted; nothing promises that their content is overwritten.
    #[cfg(windows)]
    #[test]
    fn a_reparse_file_that_is_no_link_can_be_selected() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let file = temp.path().join("marked.bin");
        std::fs::write(&file, [0x5A; 5000]).expect("write file");
        crate::test_support::mark_as_reparse_point(&file);

        let review = review_deletion(
            &request(vec![path_string(&file)]),
            &protection(Vec::new(), true),
        );

        assert!(review.blocked.is_empty(), "{review:?}");
        assert_eq!(
            review.forecast[0].reason,
            Some(RecoverableReason::AllocationUnknown)
        );
    }

    /// Small NTFS files live in the file record; whatever else the volume says,
    /// such a file is not forecast as overwritten.
    #[cfg(windows)]
    #[test]
    fn a_tiny_file_is_not_forecast_as_overwritten() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let file = temp.path().join("tiny.txt");
        std::fs::write(&file, b"data").expect("write file");

        let review = review_deletion(
            &request(vec![path_string(&file)]),
            &protection(Vec::new(), true),
        );

        assert!(review.forecast[0].reason.is_some(), "{review:?}");
    }

    #[test]
    fn protected_items_use_the_shared_check_and_are_named_even_when_protection_is_off() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let guarded = temp.path().join("guarded");
        std::fs::create_dir_all(&guarded).expect("create guarded folder");
        let protected_file = guarded.join("inside.txt");
        std::fs::write(&protected_file, b"keep").expect("write protected file");
        let mut permissions = std::fs::metadata(&protected_file)
            .expect("protected metadata")
            .permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&protected_file, permissions.clone()).expect("set read-only");
        let mine = temp.path().join("mine.txt");
        std::fs::write(&mine, b"mine").expect("write normal file");

        let request = request(vec![path_string(&protected_file), path_string(&mine)]);

        // Protection on: refused, and named as protected.
        let review = review_deletion(&request, &protection(vec![guarded.clone()], true));
        assert_eq!(
            review.protected,
            vec![ProtectedItem {
                path: path_string(&protected_file),
                reason: FailureReason::ProtectedSystem,
            }]
        );
        assert!(review.blocked.is_empty(), "{:?}", review.blocked);
        assert!(
            !review.read_only.contains(&path_string(&protected_file)),
            "a refused item is not reviewed for deletion: {:?}",
            review.read_only
        );

        // Stored protection off: the item will be deleted and is still named.
        let review = review_deletion(&request, &protection(vec![guarded], false));
        assert_eq!(
            review.protected,
            vec![ProtectedItem {
                path: path_string(&protected_file),
                reason: FailureReason::ProtectedSystem,
            }]
        );
        assert!(review.blocked.is_empty(), "{:?}", review.blocked);
        assert!(
            review.read_only.contains(&path_string(&protected_file)),
            "an allowed protected item is reviewed like any other: {:?}",
            review.read_only
        );

        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&protected_file, permissions).expect("restore permissions");
    }

    #[test]
    fn review_reports_the_protection_mode_it_used() {
        let with_protection = review_deletion(&request(Vec::new()), &protection(Vec::new(), true));
        assert!(with_protection.protect_system_files);

        let without_protection =
            review_deletion(&request(Vec::new()), &protection(Vec::new(), false));
        assert!(!without_protection.protect_system_files);
    }

    #[test]
    fn the_app_folder_is_blocked_even_when_protection_is_off() {
        let program = std::env::current_exe().expect("current executable");

        let review = review_deletion(
            &request(vec![path_string(&program)]),
            &Protection {
                locations: ProtectedLocations::detect().expect("protected locations"),
                protect_system_files: false,
            },
        );

        assert!(review.protected.is_empty(), "{:?}", review.protected);
        assert_eq!(
            review.blocked,
            vec![BlockedItem {
                path: path_string(&program),
                reason: FailureReason::AppFolder,
            }]
        );
    }

    #[test]
    fn blocks_paths_with_stable_reasons() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let missing = temp.path().join("missing.txt");
        let program = std::env::current_exe().expect("current executable");

        let review = review_deletion(
            &request(vec![
                "relative.txt".to_string(),
                path_string(&missing),
                path_string(&program),
            ]),
            &Protection {
                locations: ProtectedLocations::detect().expect("protected locations"),
                protect_system_files: true,
            },
        );

        assert_eq!(
            review.blocked,
            vec![
                BlockedItem {
                    path: "relative.txt".to_string(),
                    reason: FailureReason::InvalidPath,
                },
                BlockedItem {
                    path: path_string(&missing),
                    reason: FailureReason::NotFound,
                },
                BlockedItem {
                    path: path_string(&program),
                    reason: FailureReason::AppFolder,
                },
            ]
        );
    }

    fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(directory) = stack.pop() {
            let entries = std::fs::read_dir(&directory).expect("read directory");
            for entry in entries {
                let path = entry.expect("directory entry").path();
                let metadata = std::fs::symlink_metadata(&path).expect("metadata");
                if metadata.is_dir() {
                    stack.push(path);
                } else if metadata.is_file() {
                    let content = std::fs::read(&path).expect("read file");
                    files.insert(path, content);
                }
            }
        }
        files
    }

    #[test]
    fn review_leaves_the_selected_tree_byte_identical_and_lists_read_only_files() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let folder = temp.path().join("selected");
        let nested = folder.join("nested");
        std::fs::create_dir_all(&nested).expect("create folders");
        let normal = folder.join("normal.txt");
        let read_only = nested.join("read-only.txt");
        std::fs::write(&normal, b"normal content").expect("write normal file");
        std::fs::write(&read_only, b"read only content").expect("write read-only file");
        let mut permissions = std::fs::metadata(&read_only)
            .expect("read-only metadata")
            .permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&read_only, permissions.clone()).expect("set read-only");

        let before = snapshot(&folder);
        let review = review_deletion(
            &request(vec![path_string(&folder)]),
            &protection(Vec::new(), true),
        );
        let after = snapshot(&folder);

        assert_eq!(after, before, "review must not change the selected tree");
        assert!(
            review.read_only.contains(&path_string(&read_only)),
            "{:?}",
            review.read_only
        );
        assert!(!review.read_only.contains(&path_string(&normal)));

        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&read_only, permissions).expect("restore permissions");
    }

    #[test]
    fn bin_items_get_the_checks_that_files_get() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let guarded = temp.path().join("guarded");
        std::fs::create_dir_all(&guarded).expect("create guarded folder");
        let protected_item = guarded.join("protected.txt");
        std::fs::write(&protected_item, b"keep").expect("write protected file");
        let read_only = temp.path().join("read-only.txt");
        std::fs::write(&read_only, b"data").expect("write read-only file");
        let mut permissions = std::fs::metadata(&read_only)
            .expect("read-only metadata")
            .permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&read_only, permissions.clone()).expect("set read-only");

        let review = review_with(
            &request(Vec::new()),
            &[protected_item.clone(), read_only.clone()],
            &protection(vec![guarded], true),
        );

        assert_eq!(review.read_only, [path_string(&read_only)]);
        let protected: Vec<_> = review.protected.iter().map(|item| &item.path).collect();
        assert_eq!(protected, [&path_string(&protected_item)]);

        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&read_only, permissions).expect("restore permissions");
    }

    #[test]
    fn cleanup_is_offered_from_the_allowed_targets_only() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let allowed = temp.path().join("allowed.txt");
        std::fs::write(&allowed, b"data").expect("write allowed file");
        let guarded = temp.path().join("guarded");
        std::fs::create_dir_all(&guarded).expect("create guarded folder");
        let protected_file = guarded.join("protected.txt");
        std::fs::write(&protected_file, b"keep").expect("write protected file");

        let review = review_deletion(
            &request(vec![path_string(&allowed), path_string(&protected_file)]),
            &protection(vec![guarded.clone()], true),
        );
        let mut record = RunRecord::new(RunId(String::new()));
        record.add_removed(&allowed, true, false);
        assert_eq!(review.cleanup, cleanup_offer(&record));

        let review = review_deletion(
            &request(vec![path_string(&protected_file)]),
            &protection(vec![guarded], true),
        );
        assert_eq!(
            review.cleanup,
            CleanupOffer {
                free_space: false,
                restart_to_finish: false,
            }
        );
    }

    #[test]
    fn browser_only_review_offers_cleanup_for_its_profile() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let profile = temp.path().join("Default");
        std::fs::create_dir_all(&profile).expect("create profile folder");
        let mut request = request(Vec::new());
        request.browsers = vec![ReviewBrowser {
            browser_id: "chrome".to_string(),
            profile_paths: vec![path_string(&profile)],
        }];

        let review = review_deletion(&request, &protection(Vec::new(), true));

        let mut expected = RunRecord::new(RunId(String::new()));
        expected.add_removed(&profile, true, false);
        assert_eq!(review.cleanup, cleanup_offer(&expected));
    }

    #[test]
    fn no_browser_process_is_listed_for_closing() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let profile = temp.path().join("Default");
        std::fs::create_dir_all(&profile).expect("create profile folder");
        let mut request = request(Vec::new());
        request.browsers = vec![
            ReviewBrowser {
                browser_id: "chrome".to_string(),
                profile_paths: vec![path_string(&profile)],
            },
            ReviewBrowser {
                browser_id: "not a browser".to_string(),
                profile_paths: vec![path_string(&profile)],
            },
        ];

        let review = review_deletion(&request, &protection(Vec::new(), true));

        assert!(
            review.browsers_to_close.is_empty(),
            "{:?}",
            review.browsers_to_close
        );
    }
}
