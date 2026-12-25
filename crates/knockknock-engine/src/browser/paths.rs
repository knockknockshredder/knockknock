// src-tauri/src/browser/paths.rs

#[cfg(unix)]
use crate::browser::process;
use crate::browser::types::BrowserRunningStatus;
use std::path::{Path, PathBuf};

/// Whether `symlink_metadata` describes a filesystem link that destructive
/// traversal must never follow (M9): Unix symlinks, and Windows symlinks or
/// reparse-point directories (junctions). On Windows, `file_type().is_symlink()`
/// already reflects `FILE_ATTRIBUTE_REPARSE_POINT`, but the attribute is
/// checked explicitly so junction detection does not depend on that mapping.
pub(crate) fn is_link_metadata(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_type().is_symlink()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileLayout {
    Direct,
    // Firefox uses this layout on Windows and macOS; every platform compiles the shared enum.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Subdirectory(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsRootPreference {
    LocalAppDataFirst,
    AppDataFirst,
}

pub struct BrowserPath {
    pub id: &'static str,
    pub name: &'static str,
    pub windows_paths: &'static [&'static str],
    pub(crate) windows_root_preference: WindowsRootPreference,
    pub macos_paths: &'static [&'static str],
    pub linux_paths: &'static [&'static str],
    pub profile_glob: &'static str, // Glob pattern for profiles
    /// Layout of profile directories relative to the browser base.
    pub profile_layout: ProfileLayout,
    /// Every browser must declare an explicit running-state policy.
    pub running_detection: BrowserRunningDetection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserRunningDetection {
    ChromiumUserData,
    GeckoProfile,
}

// Safari support is intentionally deferred until its running-state policy is
// implemented. Do not expose Safari cleanup while its state cannot be
// confirmed safely.
pub const BROWSER_PATHS: &[BrowserPath] = &[
    BrowserPath {
        id: "chrome",
        name: "Chrome",
        windows_paths: &[
            "Google\\Chrome\\User Data",
            "Google\\Chrome Beta\\User Data",
            "Google\\Chrome SxS\\User Data", // Chrome Canary
        ],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["Google/Chrome"],
        linux_paths: &["google-chrome"],
        profile_glob: "Default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::ChromiumUserData,
    },
    BrowserPath {
        id: "firefox",
        name: "Firefox",
        windows_paths: &["Mozilla\\Firefox"],
        windows_root_preference: WindowsRootPreference::AppDataFirst,
        macos_paths: &["Firefox"],
        linux_paths: &[".mozilla/firefox"],
        profile_glob: "*.default*",
        #[cfg(target_os = "linux")]
        profile_layout: ProfileLayout::Direct,
        #[cfg(not(target_os = "linux"))]
        profile_layout: ProfileLayout::Subdirectory("Profiles"),
        running_detection: BrowserRunningDetection::GeckoProfile,
    },
    BrowserPath {
        id: "edge",
        name: "Edge",
        windows_paths: &[
            "Microsoft\\Edge\\User Data",
            "Microsoft\\Edge Beta\\User Data",
        ],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["Microsoft Edge"],
        linux_paths: &["microsoft-edge"],
        profile_glob: "Default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::ChromiumUserData,
    },
    BrowserPath {
        id: "brave",
        name: "Brave",
        windows_paths: &[
            "BraveSoftware\\Brave-Browser\\User Data",
            "BraveSoftware\\Brave-Browser-Beta\\User Data",
        ],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["BraveSoftware/Brave-Browser"],
        linux_paths: &["BraveSoftware/Brave-Browser"],
        profile_glob: "Default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::ChromiumUserData,
    },
    BrowserPath {
        id: "opera",
        name: "Opera",
        windows_paths: &[
            "Opera Software\\Opera Stable",
            "Opera Software\\Opera Next", // Opera Beta
        ],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["com.operasoftware.Opera"],
        linux_paths: &["opera"],
        profile_glob: "Default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::ChromiumUserData,
    },
    BrowserPath {
        id: "vivaldi",
        name: "Vivaldi",
        windows_paths: &["Vivaldi\\User Data"],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["Vivaldi"],
        linux_paths: &["vivaldi"],
        profile_glob: "Default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::ChromiumUserData,
    },
    BrowserPath {
        id: "tor browser",
        name: "Tor Browser",
        windows_paths: &["Tor Browser\\Browser\\TorBrowser\\Data\\Browser"],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["TorBrowser/Data/Browser"],
        linux_paths: &[".tor-browser"],
        profile_glob: "*.default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::GeckoProfile,
    },
    BrowserPath {
        id: "chromium",
        name: "Chromium",
        windows_paths: &["Chromium\\User Data"],
        windows_root_preference: WindowsRootPreference::LocalAppDataFirst,
        macos_paths: &["Chromium"],
        linux_paths: &["chromium"],
        profile_glob: "Default",
        profile_layout: ProfileLayout::Direct,
        running_detection: BrowserRunningDetection::ChromiumUserData,
    },
];

pub(crate) fn windows_base_paths_for_roots(
    browser: &BrowserPath,
    local_app_data: Option<&Path>,
    app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    for win_path in browser.windows_paths {
        let roots = match browser.windows_root_preference {
            WindowsRootPreference::LocalAppDataFirst => [local_app_data, app_data],
            WindowsRootPreference::AppDataFirst => [app_data, local_app_data],
        };

        for root in roots.into_iter().flatten() {
            paths.push(root.join(win_path));
        }
    }

    paths
}

pub fn get_browser_base_paths(browser: &BrowserPath) -> Vec<PathBuf> {
    // Windows: LOCALAPPDATA / APPDATA are only set on Windows.
    let local_app_data = std::env::var("LOCALAPPDATA").ok().map(PathBuf::from);
    let app_data = std::env::var("APPDATA").ok().map(PathBuf::from);
    let mut paths =
        windows_base_paths_for_roots(browser, local_app_data.as_deref(), app_data.as_deref());

    // macOS: paths are relative to ~/Library/Application Support.
    {
        if let Ok(home) = std::env::var("HOME") {
            for mac_path in browser.macos_paths {
                paths.push(
                    PathBuf::from(&home)
                        .join("Library/Application Support")
                        .join(mac_path),
                );
            }
        }
    }

    // Linux: dot-prefixed paths are HOME-relative; others are XDG_CONFIG_HOME-relative.
    {
        let config_home = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_default();
            format!("{}/.config", home)
        });

        for linux_path in browser.linux_paths {
            if linux_path.starts_with('.')
                || linux_path.starts_with("snap/")
                || linux_path.starts_with(".var/")
            {
                if let Ok(home) = std::env::var("HOME") {
                    paths.push(PathBuf::from(home).join(linux_path));
                }
            } else {
                paths.push(PathBuf::from(&config_home).join(linux_path));
            }
        }
    }

    paths
}

/// Find all profile directories for a browser
///
/// Discovery is non-destructive, so inspection failures here degrade to an
/// empty candidate set; the destructive collectors (commands/browser.rs) are
/// the fail-loud boundary. Profile entries that are symlinks or Windows
/// reparse points are never accepted as profiles (M9).
pub fn find_browser_profiles(base_path: &Path, browser: &BrowserPath) -> Vec<PathBuf> {
    let mut profiles = Vec::new();

    let profile_root = match browser.profile_layout {
        ProfileLayout::Direct => base_path.to_path_buf(),
        ProfileLayout::Subdirectory(directory) => base_path.join(directory),
    };

    let Ok(base_metadata) = std::fs::symlink_metadata(&profile_root) else {
        return profiles;
    };
    if !base_metadata.is_dir() || is_link_metadata(&base_metadata) {
        return profiles;
    }

    // Look for profile directories
    if let Ok(entries) = std::fs::read_dir(&profile_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_dir() || is_link_metadata(&metadata) {
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // Check if matches profile pattern
            if name == "Default"
                || name.starts_with("Profile ")
                || (browser.profile_glob.contains('*') && name.contains("default"))
            {
                profiles.push(path);
            }
        }
    }

    // If no profiles found, use base path itself
    if profiles.is_empty() && matches!(browser.profile_layout, ProfileLayout::Direct) {
        profiles.push(base_path.to_path_buf());
    }

    profiles
}

pub fn browser_by_id(id: &str) -> Option<&'static BrowserPath> {
    BROWSER_PATHS.iter().find(|browser| browser.id == id)
}

pub fn browser_running_state(browser_id: &str, profile_path: &Path) -> BrowserRunningStatus {
    let Some(browser) = browser_by_id(browser_id) else {
        return BrowserRunningStatus::Unknown;
    };
    browser.running_state(profile_path)
}

impl BrowserPath {
    pub fn running_state(&self, profile_path: &Path) -> BrowserRunningStatus {
        let metadata = match std::fs::symlink_metadata(profile_path) {
            Ok(metadata) => metadata,
            Err(_) => return BrowserRunningStatus::Unknown,
        };
        if !metadata.is_dir() || is_link_metadata(&metadata) {
            return BrowserRunningStatus::Unknown;
        }

        match self.running_detection {
            BrowserRunningDetection::ChromiumUserData => {
                chromium_running_state(self.id, profile_path)
            }
            BrowserRunningDetection::GeckoProfile => gecko_running_state(profile_path),
        }
    }
}

fn lock_candidate_present(path: &Path) -> Result<bool, std::io::Error> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// `Running` outranks `Unknown`, which outranks `Closed`.
pub(crate) fn combine(
    states: impl IntoIterator<Item = BrowserRunningStatus>,
) -> BrowserRunningStatus {
    let mut combined = BrowserRunningStatus::Closed;
    for state in states {
        match state {
            BrowserRunningStatus::Closed => {}
            BrowserRunningStatus::Running => return state,
            BrowserRunningStatus::Unknown => combined = state,
        }
    }
    combined
}

#[cfg(unix)]
fn host_name() -> Vec<u8> {
    rustix::system::uname().nodename().to_bytes().to_vec()
}

/// Chromium's `SingletonLock` links to `<host>-<pid>` and stays behind after a
/// crash. It is stale only if it was written here and that process is
/// gone. A living process that is not recognized may be a renamed browser.
#[cfg(unix)]
fn singleton_lock_state(browser_id: &str, lock: &Path) -> BrowserRunningStatus {
    let metadata = match std::fs::symlink_metadata(lock) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return BrowserRunningStatus::Closed
        }
        Err(_) => return BrowserRunningStatus::Unknown,
    };
    if !metadata.file_type().is_symlink() {
        return BrowserRunningStatus::Running;
    }
    // Flatpak has its own PID namespace: the recorded PID means nothing here.
    let flatpak = lock
        .components()
        .zip(lock.components().skip(1))
        .any(|(first, second)| first.as_os_str() == ".var" && second.as_os_str() == "app");
    if flatpak {
        return BrowserRunningStatus::Unknown;
    }
    let Ok(target) = std::fs::read_link(lock) else {
        return BrowserRunningStatus::Unknown;
    };
    let owner = target
        .to_str()
        .and_then(|target| target.rsplit_once('-'))
        .and_then(|(host, pid)| Some((host, pid.parse::<i32>().ok().filter(|pid| *pid > 0)?)));
    let Some((host, pid)) = owner else {
        return BrowserRunningStatus::Unknown;
    };
    // A host name ending in `-` means the PID was written with a minus sign.
    if host.as_bytes() != host_name() {
        return BrowserRunningStatus::Unknown;
    }
    match process::holder(pid) {
        process::Holder::Gone => BrowserRunningStatus::Closed,
        process::Holder::Unreadable => BrowserRunningStatus::Unknown,
        process::Holder::Executable(executable) => {
            let name = executable.file_name().and_then(|name| name.to_str());
            // Linux marks a replaced executable, which an update does.
            let name = name.map(|name| name.strip_suffix(" (deleted)").unwrap_or(name));
            if name.is_some_and(|name| process::executable_names(browser_id).contains(&name)) {
                BrowserRunningStatus::Running
            } else {
                // A reused PID or a renamed browser: nothing tells them apart.
                BrowserRunningStatus::Unknown
            }
        }
    }
}

/// Whether another process holds an `fcntl` lock on `path`; `None` if the file
/// does not exist. This process must not hold a lock on it itself.
#[cfg(unix)]
fn fcntl_lock_held(path: &Path) -> Result<Option<bool>, std::io::Error> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // SAFETY: `flock` is plain integers, so all zeroes is a valid value; the
    // zero start and length mean the whole file.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    // SAFETY: the descriptor is open and `lock` outlives the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some(lock.l_type != libc::F_UNLCK as libc::c_short))
}

/// Firefox and Tor hold an `fcntl` lock on `.parentlock` while running and
/// leave the file behind. The `lock` link is `<ip>:+<pid>` when that lock is
/// also held, so without the `+` the link itself is the only lock.
#[cfg(unix)]
fn parentlock_state(profile_path: &Path) -> BrowserRunningStatus {
    let held = match fcntl_lock_held(&profile_path.join(".parentlock")) {
        Ok(held) => held,
        Err(_) => return BrowserRunningStatus::Unknown,
    };
    if held == Some(true) {
        return BrowserRunningStatus::Running;
    }
    match std::fs::read_link(profile_path.join("lock")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BrowserRunningStatus::Closed,
        Ok(target) if held.is_some() && target.to_string_lossy().contains(":+") => {
            BrowserRunningStatus::Closed
        }
        _ => BrowserRunningStatus::Unknown,
    }
}

fn chromium_running_state(
    #[cfg_attr(windows, allow(unused_variables))] browser_id: &str,
    profile_path: &Path,
) -> BrowserRunningStatus {
    #[cfg(windows)]
    {
        let mut unknown = false;
        for directory in [Some(profile_path), profile_path.parent()]
            .into_iter()
            .flatten()
        {
            let lock_path = directory.join("lockfile");
            match lock_candidate_present(&lock_path) {
                Ok(false) => {}
                Ok(true) => match std::fs::OpenOptions::new().write(true).open(lock_path) {
                    Ok(_) => {}
                    Err(error) if error.raw_os_error() == Some(32) => {
                        return BrowserRunningStatus::Running;
                    }
                    Err(_) => unknown = true,
                },
                Err(_) => unknown = true,
            }
        }
        if unknown {
            BrowserRunningStatus::Unknown
        } else {
            BrowserRunningStatus::Closed
        }
    }

    #[cfg(unix)]
    {
        let directories = [profile_path, profile_path.parent().unwrap_or(profile_path)];
        combine(
            directories.map(|directory| {
                singleton_lock_state(browser_id, &directory.join("SingletonLock"))
            }),
        )
    }
}

fn gecko_running_state(profile_path: &Path) -> BrowserRunningStatus {
    #[cfg(windows)]
    {
        let lock_path = profile_path.join("parent.lock");
        match lock_candidate_present(&lock_path) {
            Ok(false) => BrowserRunningStatus::Closed,
            Ok(true) => match std::fs::OpenOptions::new().write(true).open(lock_path) {
                Ok(_) => BrowserRunningStatus::Closed,
                Err(error) if error.raw_os_error() == Some(32) => BrowserRunningStatus::Running,
                Err(_) => BrowserRunningStatus::Unknown,
            },
            Err(_) => BrowserRunningStatus::Unknown,
        }
    }

    #[cfg(unix)]
    {
        // `parent.lock` is the Windows lock; its presence here is unexplained.
        let windows_lock = match lock_candidate_present(&profile_path.join("parent.lock")) {
            Ok(false) => BrowserRunningStatus::Closed,
            Ok(true) => BrowserRunningStatus::Running,
            Err(_) => BrowserRunningStatus::Unknown,
        };
        combine([parentlock_state(profile_path), windows_lock])
    }
}
