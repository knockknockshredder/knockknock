// src-tauri/src/browser/tests.rs

use crate::browser::detection::{detect_browsers, estimate_directory_size};
use crate::browser::paths::{
    find_browser_profiles, get_browser_base_paths, windows_base_paths_for_roots,
    BrowserRunningDetection, ProfileLayout, WindowsRootPreference, BROWSER_PATHS,
};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn test_browser_paths_table_is_populated() {
    // Sanity check: ensure the static table has the major browsers
    let names: Vec<&str> = BROWSER_PATHS.iter().map(|b| b.name).collect();
    assert!(names.contains(&"Chrome"));
    assert!(names.contains(&"Firefox"));
    assert!(names.contains(&"Edge"));
}

#[test]
fn test_get_browser_base_paths_returns_vec() {
    // For each browser, the function should at least not panic and return a Vec.
    // On platforms where the env var is missing, it should return an empty vec.
    for browser in BROWSER_PATHS {
        let paths = get_browser_base_paths(browser);
        // We don't assert on the content since it depends on the host environment.
        let _: Vec<PathBuf> = paths;
    }
}

#[test]
fn firefox_windows_root_preference_orders_appdata_first() {
    let local_root = TempDir::new().expect("local app data root");
    let roaming_root = TempDir::new().expect("app data root");
    let firefox = BROWSER_PATHS
        .iter()
        .find(|browser| browser.id == "firefox")
        .expect("Firefox browser configuration");

    assert_eq!(
        firefox.windows_root_preference,
        WindowsRootPreference::AppDataFirst
    );

    let roaming_base = roaming_root.path().join("Mozilla\\Firefox");
    let local_base = local_root.path().join("Mozilla\\Firefox");
    let base_paths =
        windows_base_paths_for_roots(firefox, Some(local_root.path()), Some(roaming_root.path()));

    assert_eq!(base_paths, vec![roaming_base.clone(), local_base.clone()]);

    let roaming_profile_root = match firefox.profile_layout {
        ProfileLayout::Direct => roaming_base,
        ProfileLayout::Subdirectory(directory) => roaming_base.join(directory),
    };
    let local_profile_root = match firefox.profile_layout {
        ProfileLayout::Direct => local_base,
        ProfileLayout::Subdirectory(directory) => local_base.join(directory),
    };
    let roaming_profile = roaming_profile_root.join("roaming.default-release");
    fs::create_dir_all(&roaming_profile).expect("create roaming Firefox profile");
    fs::create_dir_all(local_profile_root.join("local.default-release"))
        .expect("create local Firefox profile");

    let first_profile = base_paths
        .iter()
        .find_map(|base_path| find_browser_profiles(base_path, firefox).into_iter().next());
    assert_eq!(first_profile, Some(roaming_profile));
}

#[test]
fn chrome_windows_root_preference_orders_local_app_data_first() {
    let local_root = TempDir::new().expect("local app data root");
    let roaming_root = TempDir::new().expect("app data root");
    let chrome = BROWSER_PATHS
        .iter()
        .find(|browser| browser.id == "chrome")
        .expect("Chrome browser configuration");

    assert_eq!(
        chrome.windows_root_preference,
        WindowsRootPreference::LocalAppDataFirst
    );

    let base_paths =
        windows_base_paths_for_roots(chrome, Some(local_root.path()), Some(roaming_root.path()));

    assert_eq!(
        base_paths,
        vec![
            local_root.path().join("Google\\Chrome\\User Data"),
            roaming_root.path().join("Google\\Chrome\\User Data"),
            local_root.path().join("Google\\Chrome Beta\\User Data"),
            roaming_root.path().join("Google\\Chrome Beta\\User Data"),
            local_root.path().join("Google\\Chrome SxS\\User Data"),
            roaming_root.path().join("Google\\Chrome SxS\\User Data"),
        ]
    );
}

#[test]
fn test_detect_browsers_runs_without_panic() {
    // detect_browsers should never panic; it may return an empty vec.
    let _ = detect_browsers();
}

#[test]
fn unsupported_or_deferred_browsers_are_not_exposed() {
    let names: Vec<&str> = BROWSER_PATHS.iter().map(|browser| browser.name).collect();
    assert!(!names.contains(&"Internet Explorer"));
    assert!(!names.contains(&"Safari"));

    assert!(BROWSER_PATHS.iter().all(|browser| {
        matches!(
            browser.running_detection,
            BrowserRunningDetection::ChromiumUserData | BrowserRunningDetection::GeckoProfile
        )
    }));
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn firefox_profiles_are_discovered_under_profiles_directory() {
    let tmp = TempDir::new().expect("temporary directory");
    let base = tmp.path().join("Mozilla/Firefox");
    let profile = base.join("Profiles/abc.default-release");
    fs::create_dir_all(&profile).expect("create Firefox profile");

    let firefox = BROWSER_PATHS
        .iter()
        .find(|browser| browser.id == "firefox")
        .expect("Firefox browser configuration");
    assert!(matches!(
        firefox.profile_layout,
        ProfileLayout::Subdirectory("Profiles")
    ));
    let profiles = find_browser_profiles(&base, firefox);

    assert_eq!(profiles, vec![profile]);
}

#[cfg(target_os = "linux")]
#[test]
fn firefox_profiles_are_discovered_as_direct_children_on_linux() {
    let tmp = TempDir::new().expect("temporary directory");
    let base = tmp.path().join(".mozilla/firefox");
    let profile = base.join("abc.default-release");
    fs::create_dir_all(&profile).expect("create Firefox profile");

    let firefox = BROWSER_PATHS
        .iter()
        .find(|browser| browser.id == "firefox")
        .expect("Firefox browser configuration");
    assert!(matches!(firefox.profile_layout, ProfileLayout::Direct));
    let profiles = find_browser_profiles(&base, firefox);

    assert_eq!(profiles, vec![profile]);
}

#[test]
fn test_estimate_directory_size_counts_files() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();

    fs::write(dir.join("a.bin"), vec![0u8; 100]).unwrap();
    fs::write(dir.join("b.bin"), vec![0u8; 250]).unwrap();

    let nested = dir.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("c.bin"), vec![0u8; 500]).unwrap();

    let total = estimate_directory_size(dir);
    assert_eq!(total, 100 + 250 + 500);
}

#[test]
fn test_estimate_directory_size_empty_dir_is_zero() {
    let tmp = TempDir::new().unwrap();
    assert_eq!(estimate_directory_size(tmp.path()), 0);
}

#[test]
fn test_estimate_directory_size_nonexistent_is_zero() {
    let total = estimate_directory_size(std::path::Path::new("/nonexistent/zzz/yyy"));
    assert_eq!(total, 0);
}

#[cfg(unix)]
mod lock_state {
    use crate::browser::paths::browser_running_state;
    use crate::browser::types::BrowserRunningStatus::{self, Closed, Unknown};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    fn profile(root: &Path, relative: &str) -> PathBuf {
        let profile = root.join(relative);
        fs::create_dir_all(&profile).expect("create profile");
        profile
    }

    fn host() -> String {
        rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .into_owned()
    }

    fn chromium_with_lock(relative: &str, target: &str) -> BrowserRunningStatus {
        let tmp = TempDir::new().expect("temporary directory");
        let profile = profile(tmp.path(), relative);
        symlink(target, profile.join("SingletonLock")).expect("create lock link");
        browser_running_state("chrome", &profile)
    }

    /// Larger than any PID Linux or macOS hands out.
    const DEAD_PID: i32 = i32::MAX - 1;

    #[test]
    fn chromium_lock_of_a_gone_local_process_is_stale() {
        let target = format!("{}-{DEAD_PID}", host());
        assert_eq!(chromium_with_lock("Default", &target), Closed);
    }

    #[test]
    fn chromium_lock_of_a_living_process_that_is_not_recognized_is_unknown() {
        let target = format!("{}-{}", host(), std::process::id());
        assert_eq!(chromium_with_lock("Default", &target), Unknown);
    }

    #[test]
    fn chromium_lock_of_another_host_or_unparsable_is_unknown() {
        for target in [
            format!("elsewhere-{DEAD_PID}"),
            "no-pid-here".to_string(),
            "nodash".to_string(),
            format!("{}--5", host()),
        ] {
            assert_eq!(chromium_with_lock("Default", &target), Unknown, "{target}");
        }
    }

    #[test]
    fn chromium_lock_inside_flatpak_data_is_never_stale_by_pid() {
        let target = format!("{}-{DEAD_PID}", host());
        assert_eq!(
            chromium_with_lock(".var/app/org.example/config/Default", &target),
            Unknown
        );
    }

    fn gecko(files: &[&str], lock_link: Option<&str>) -> BrowserRunningStatus {
        let tmp = TempDir::new().expect("temporary directory");
        let profile = profile(tmp.path(), "abc.default");
        for name in files {
            fs::write(profile.join(name), b"").expect("write lock file");
        }
        if let Some(target) = lock_link {
            symlink(target, profile.join("lock")).expect("create lock link");
        }
        browser_running_state("firefox", &profile)
    }

    #[test]
    fn gecko_parentlock_left_after_exit_is_closed() {
        assert_eq!(gecko(&[".parentlock"], None), Closed);
        assert_eq!(gecko(&[".parentlock"], Some("127.0.0.1:+123")), Closed);
    }

    #[test]
    fn gecko_link_lock_without_fcntl_is_unknown() {
        assert_eq!(gecko(&[".parentlock"], Some("127.0.0.1:123")), Unknown);
        assert_eq!(gecko(&[], Some("127.0.0.1:+123")), Unknown);
    }
}

mod running_state {
    use crate::browser::paths::{browser_by_id, browser_running_state, find_browser_profiles};
    use crate::browser::types::BrowserRunningStatus::{Closed, Running, Unknown};
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    #[cfg(unix)]
    fn link_folder(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).expect("create link");
    }

    /// A junction needs no privilege, unlike a symbolic link.
    #[cfg(windows)]
    fn link_folder(target: &Path, link: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("run mklink");
        assert!(status.success());
    }

    #[test]
    fn a_link_is_neither_listed_as_a_profile_nor_taken_as_closed() {
        let temp = TempDir::new().expect("temporary directory");
        let base = temp.path().join("user-data");
        let elsewhere = temp.path().join("elsewhere");
        fs::create_dir_all(base.join("Default")).expect("create profile");
        fs::create_dir(&elsewhere).expect("create folder");
        link_folder(&elsewhere, &base.join("Profile 1"));

        let chrome = browser_by_id("chrome").expect("chrome");
        assert_eq!(
            find_browser_profiles(&base, chrome),
            vec![base.join("Default")]
        );
        assert_eq!(
            browser_running_state("chrome", &base.join("Profile 1")),
            Unknown
        );
    }

    #[test]
    fn a_profile_that_cannot_be_looked_at_is_unknown() {
        let temp = TempDir::new().expect("temporary directory");
        let file = temp.path().join("file");
        fs::write(&file, b"not a profile").expect("write file");
        for path in [file, temp.path().join("missing")] {
            assert_eq!(browser_running_state("chrome", &path), Unknown);
        }
    }

    /// Holds the lock as the running browser does, until dropped.
    fn lock(path: &Path) -> fs::File {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        options.open(path).expect("create lock")
    }

    #[test]
    fn a_browser_with_its_lock_is_running() {
        for (browser, name) in [
            (
                "chrome",
                if cfg!(windows) {
                    "lockfile"
                } else {
                    "SingletonLock"
                },
            ),
            ("tor browser", "parent.lock"),
        ] {
            let temp = TempDir::new().expect("temporary directory");
            let profile = temp.path().join("user-data").join("profile");
            fs::create_dir_all(&profile).expect("create profile");
            assert_eq!(browser_running_state(browser, &profile), Closed);

            let _lock = lock(&profile.join(name));

            assert_eq!(browser_running_state(browser, &profile), Running);
        }
    }
}
