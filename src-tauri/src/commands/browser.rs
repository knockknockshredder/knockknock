// src-tauri/src/commands/browser.rs

use crate::progress::TauriProgressReporter;
use knockknock_engine::browser;
use knockknock_engine::browser::types::*;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::logging::LogObfuscation;
use knockknock_engine::shredder::traits::ProgressReporter;
use std::sync::Arc;
use tauri::AppHandle;

#[tauri::command]
pub async fn detect_browsers() -> Result<Vec<DetectedBrowser>, String> {
    eprintln!("[detect_browsers command] called");
    let result = tokio::task::spawn_blocking(browser::detection::detect_browsers)
        .await
        .map_err(|e| format!("Detection panicked: {:?}", e))?;
    eprintln!(
        "[detect_browsers command] returning {} browsers",
        result.len()
    );
    Ok(result)
}

/// Tauri command wrapper around `shred_browser_core` (M8/M10-backend):
/// browser cleanup now feeds candidates into the secure root execution
/// pipeline (`execute_roots_core`) with the policy taken from the request.
#[tauri::command]
pub async fn shred_browser_data(
    app: AppHandle,
    request: BrowserShredRequest,
) -> Result<knockknock_engine::shredder::root_execution::types::BatchRootResult, String> {
    eprintln!(
        "[shred_browser_data] called for browser={}, profile={}",
        request.browser_name, request.profile_path
    );

    let cancel = knockknock_engine::shredder::cancel::get_global_token().ok_or_else(|| {
        "No active shred operation; call begin_shred_operation before shredding browser data."
            .to_string()
    })?;

    // A new run starts here, so any cleanup record from an older run is gone
    // before this run can fail or finish.
    knockknock_engine::cleanup::discard_run();

    let progress: Arc<dyn ProgressReporter> =
        Arc::new(TauriProgressReporter::new(app, LogObfuscation::None));
    let journal = JournalStore::portable().map_err(|error| error.to_string())?;

    tokio::task::spawn_blocking(move || {
        let protection = crate::commands::shred::protection()?;
        let result = browser::cleanup::shred_browser_core(
            request,
            &protection,
            progress,
            &cancel,
            &journal,
        )?;
        knockknock_engine::cleanup::store_run(knockknock_engine::shredder::cleanup_run(&result));
        Ok(result)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

/// Lightweight running-state check for already-known browsers/profiles.
///
/// No installed-browser discovery and no profile enumeration: only the
/// provided profile paths are inspected, using the same lock-file logic as
/// the destructive gate. A browser is reported running when any of its
/// known profiles is currently running. An uninspectable profile, unsupported
/// browser, or unknown browser ID is reported as `Unknown`, never as closed.
pub(crate) fn browser_running_states(requests: &[BrowserRunningCheck]) -> Vec<BrowserRunningState> {
    let mut states = Vec::with_capacity(requests.len());
    for request in requests {
        let mut state = BrowserRunningStatus::Closed;
        for profile_path in &request.profile_paths {
            let profile_state = browser::paths::browser_running_state(
                &request.browser_id,
                std::path::Path::new(profile_path),
            );
            state = match (state, profile_state) {
                (_, BrowserRunningStatus::Running) | (BrowserRunningStatus::Running, _) => {
                    BrowserRunningStatus::Running
                }
                (_, BrowserRunningStatus::Unknown) | (BrowserRunningStatus::Unknown, _) => {
                    BrowserRunningStatus::Unknown
                }
                _ => BrowserRunningStatus::Closed,
            };
            if state == BrowserRunningStatus::Running {
                break;
            }
        }
        if request.profile_paths.is_empty() {
            state = BrowserRunningStatus::Unknown;
        }
        states.push(BrowserRunningState {
            browser_id: request.browser_id.clone(),
            state,
        });
    }
    states
}

#[tauri::command]
pub async fn check_browser_running_states(
    requests: Vec<BrowserRunningCheck>,
) -> Result<Vec<BrowserRunningState>, String> {
    tokio::task::spawn_blocking(move || browser_running_states(&requests))
        .await
        .map_err(|e| format!("Task failed: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A fake browser profile on disk. `link_dir` (when created) points at
    /// `outside`, which is intentionally NOT part of the profile.
    fn profile_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().expect("temporary directory");
        let profile = tmp.path().join("profile");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&profile).expect("create profile");
        std::fs::create_dir_all(&outside).expect("create outside dir");
        (tmp, profile, outside)
    }

    fn write(path: &Path, content: &[u8]) {
        std::fs::write(path, content).expect("write fixture");
    }

    /// M9: profile discovery must not accept symlink/reparse profile
    /// directories.
    #[cfg(unix)]
    #[test]
    fn find_browser_profiles_skips_link_profiles() {
        use knockknock_engine::browser::paths::find_browser_profiles;

        let tmp = tempfile::tempdir().expect("temporary directory");
        let base = tmp.path().join("user-data");
        std::fs::create_dir_all(base.join("Default")).expect("create default profile");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("create elsewhere dir");
        std::os::unix::fs::symlink(&elsewhere, base.join("Profile 1")).expect("create symlink");

        let chrome = knockknock_engine::browser::paths::browser_by_id("chrome")
            .expect("Chrome browser configuration");
        let profiles = find_browser_profiles(&base, chrome);

        assert_eq!(profiles, vec![base.join("Default")]);
        drop(tmp);
    }

    #[test]
    fn tor_parent_lock_reports_running() {
        let (tmp, profile, _outside) = profile_fixture();
        #[cfg(not(windows))]
        write(&profile.join("parent.lock"), b"lock");
        #[cfg(windows)]
        let _lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(profile.join("parent.lock"))
                .expect("create exclusive Tor lock")
        };

        let states = browser_running_states(&[BrowserRunningCheck {
            browser_id: "tor browser".to_string(),
            profile_paths: vec![profile.to_string_lossy().into_owned()],
        }]);

        assert_eq!(
            states[0].state,
            BrowserRunningStatus::Running,
            "Tor parent.lock must block cleanup"
        );
        drop(tmp);
    }

    /// The lightweight running-state check inspects only the provided
    /// profile paths (no installed-browser discovery): a known profile with
    /// a lock file reports running, a known profile without one reports
    /// closed, and a missing profile is unknown rather than closed.
    #[test]
    fn running_state_check_uses_known_profile_paths() {
        let (tmp, running_profile, _outside) = profile_fixture();
        let closed_profile = tmp.path().join("closed-profile");
        std::fs::create_dir_all(&closed_profile).expect("create closed profile");
        #[cfg(not(windows))]
        write(&running_profile.join("SingletonLock"), b"lock");
        #[cfg(windows)]
        let _lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(running_profile.join("lockfile"))
                .expect("create exclusive Chromium lock")
        };

        let states = browser_running_states(&[
            BrowserRunningCheck {
                browser_id: "chrome".to_string(),
                profile_paths: vec![running_profile.to_string_lossy().into_owned()],
            },
            BrowserRunningCheck {
                browser_id: "firefox".to_string(),
                profile_paths: vec![closed_profile.to_string_lossy().into_owned()],
            },
            BrowserRunningCheck {
                browser_id: "edge".to_string(),
                profile_paths: vec![tmp.path().join("missing").to_string_lossy().into_owned()],
            },
        ]);

        assert_eq!(states.len(), 3);
        assert_eq!(states[0].browser_id, "chrome");
        assert_eq!(
            states[0].state,
            BrowserRunningStatus::Running,
            "chrome must be running (lock present)"
        );
        assert_eq!(states[1].browser_id, "firefox");
        assert_eq!(states[1].state, BrowserRunningStatus::Closed);
        assert_eq!(states[2].browser_id, "edge");
        assert_eq!(states[2].state, BrowserRunningStatus::Unknown);
        drop(tmp);
    }

    /// Fail-closed: a profile path that cannot be inspected as a browser
    /// profile (it is not a real directory) is unknown — never a silent
    /// "not running" that would weaken the safety gate.
    #[test]
    fn running_state_check_fails_loud_on_uninspectable_path() {
        let (tmp, _profile, _outside) = profile_fixture();
        let file_path = tmp.path().join("not-a-profile");
        write(&file_path, b"i am a file, not a profile");

        let states = browser_running_states(&[BrowserRunningCheck {
            browser_id: "chrome".to_string(),
            profile_paths: vec![file_path.to_string_lossy().into_owned()],
        }]);
        assert_eq!(states[0].state, BrowserRunningStatus::Unknown);
        drop(tmp);
    }

    /// Fail-closed: a profile path that is a filesystem link is unknown,
    /// never a silent "not running".
    #[cfg(unix)]
    #[test]
    fn running_state_check_rejects_link_profile() {
        let (tmp, profile, outside) = profile_fixture();
        std::os::unix::fs::symlink(&outside, profile.join("linked")).expect("create symlink");

        let states = browser_running_states(&[BrowserRunningCheck {
            browser_id: "chrome".to_string(),
            profile_paths: vec![profile.join("linked").to_string_lossy().into_owned()],
        }]);
        assert_eq!(states[0].state, BrowserRunningStatus::Unknown);
        drop(tmp);
    }
}
