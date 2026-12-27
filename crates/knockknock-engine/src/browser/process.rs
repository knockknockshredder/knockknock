// crates/knockknock-engine/src/browser/process.rs

//! Closing the selected browser before its data is touched.
//!
//! A process belongs to the browser only if its executable lies in the
//! installation that writes the selected profiles and the current user owns it.
//! A profile whose data directory is not known has no installation, so nothing
//! is ever ended for it.

use crate::browser::paths::{browser_by_id, combine, get_browser_base_paths, BrowserPath};
use crate::browser::types::BrowserRunningStatus;
use crate::shredder::cancel::CancellationToken;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
#[path = "process/linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "process/macos.rs"]
mod os;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod os;

#[cfg(windows)]
pub(crate) use os::current_user_sid;
#[cfg(unix)]
pub(crate) use os::{holder, Holder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseResult {
    /// Nothing of the browser was found and every profile lock is free.
    NotRunning,
    /// The browser exited after being asked.
    Closed,
    /// At least one process had to be ended.
    Forced,
    /// A process of the browser survived being ended.
    StillRunning,
    /// It cannot be confirmed that the profiles are unused.
    Unknown,
    /// Stopped by the user while a process of the browser was still running.
    Cancelled,
}

/// Time between two process listings. Two empty listings in a row mean the
/// browser did not start itself again in between.
const SCAN_INTERVAL: Duration = Duration::from_millis(500);

/// Ask the browser that uses `profiles` to quit, end it if it has not after
/// `wait`, and confirm it is gone. `wait` also bounds the time given to ended
/// processes to disappear. Once `cancel` is set nothing more is asked or ended.
pub fn close_browser(
    browser_id: &str,
    profiles: &[PathBuf],
    wait: Duration,
    cancel: &CancellationToken,
) -> CloseResult {
    let Some(browser) = browser_by_id(browser_id) else {
        return CloseResult::Unknown;
    };
    if profiles.is_empty() {
        return CloseResult::Unknown;
    }
    close_installations(
        &installations(browser, profiles),
        browser,
        profiles,
        wait,
        cancel,
    )
}

fn close_installations(
    directories: &[PathBuf],
    browser: &BrowserPath,
    profiles: &[PathBuf],
    wait: Duration,
    cancel: &CancellationToken,
) -> CloseResult {
    let mut system = Installed::new(directories, browser, profiles);
    close(&mut system, wait, cancel)
}

/// Whether `close_browser` would find processes to end. Uses the same
/// installation and current-user rules. Nothing is signalled or changed.
pub fn has_running_processes(browser_id: &str, profiles: &[PathBuf]) -> bool {
    let Some(browser) = browser_by_id(browser_id) else {
        return false;
    };
    if profiles.is_empty() {
        return false;
    }
    let mut system = Installed::new(&installations(browser, profiles), browser, profiles);
    has_processes(&mut system)
}

fn has_processes(system: &mut impl System) -> bool {
    system.scan().is_some_and(|running| !running.is_empty())
}

/// A check that the browser using `profiles` is closed at this moment. It never
/// asks or ends anything, and an unknown state counts as not closed. The first
/// call looks at every process, so a renamed program is still noticed; later
/// calls open only what the installation's file names allow.
pub fn closed_check<'a>(
    browser_id: &str,
    profiles: &'a [PathBuf],
) -> impl Fn() -> bool + Send + Sync + 'a {
    check(browser_id, profiles, false)
}

/// [`closed_check`] for a deletion that takes whole folders: a profile folder
/// that is gone holds no lock. Its processes are looked for all the same.
pub fn closed_check_while_deleting<'a>(
    browser_id: &str,
    profiles: &'a [PathBuf],
) -> impl Fn() -> bool + Send + Sync + 'a {
    check(browser_id, profiles, true)
}

fn check<'a>(
    browser_id: &str,
    profiles: &'a [PathBuf],
    gone_is_closed: bool,
) -> impl Fn() -> bool + Send + Sync + 'a {
    let browser = browser_by_id(browser_id);
    let directories = browser.map_or_else(Vec::new, |browser| installations(browser, profiles));
    let filter = os::Filter::of(&directories);
    let listed_all = AtomicBool::new(false);
    move || {
        browser.is_some_and(|browser| {
            let mut system = Installed::new(&directories, browser, profiles);
            system.gone_is_closed = gone_is_closed;
            if listed_all.swap(true, Ordering::Relaxed) {
                system.filter = Some(&filter);
            }
            is_closed(&mut system)
        })
    }
}

fn is_closed(system: &mut impl System) -> bool {
    system.scan().is_some_and(|running| running.is_empty())
        && system.locks() == BrowserRunningStatus::Closed
}

/// One process instance: PID and start time, so a reused PID is a new one.
type Instance = (u32, u64);

trait System {
    /// The browser's processes, or `None` if they cannot be listed.
    fn scan(&mut self) -> Option<Vec<Instance>>;
    /// Ask those of `unasked` that can be asked and return them.
    fn quit(&mut self, running: &[Instance], unasked: &[Instance]) -> Vec<Instance>;
    fn force(&mut self, running: &[Instance]);
    fn locks(&mut self) -> BrowserRunningStatus;
    fn pause(&mut self);
}

fn close(system: &mut impl System, wait: Duration, cancel: &CancellationToken) -> CloseResult {
    let mut asked = HashSet::new();
    let (mut found, mut forced, mut empty_scans) = (false, false, 0);
    let mut deadline = Instant::now() + wait;
    loop {
        let Some(running) = system.scan() else {
            return CloseResult::Unknown;
        };
        if running.is_empty() {
            empty_scans += 1;
            if empty_scans == 2 {
                return match system.locks() {
                    BrowserRunningStatus::Closed if forced => CloseResult::Forced,
                    BrowserRunningStatus::Closed if found => CloseResult::Closed,
                    BrowserRunningStatus::Closed => CloseResult::NotRunning,
                    _ => CloseResult::Unknown,
                };
            }
        } else {
            if cancel.is_cancelled() {
                return CloseResult::Cancelled;
            }
            found = true;
            empty_scans = 0;
            if Instant::now() >= deadline {
                if forced {
                    return CloseResult::StillRunning;
                }
                forced = true;
                deadline = Instant::now() + wait;
            }
            if forced {
                system.force(&running);
            } else {
                let unasked: Vec<Instance> = running
                    .iter()
                    .filter(|instance| !asked.contains(*instance))
                    .copied()
                    .collect();
                if !unasked.is_empty() {
                    asked.extend(system.quit(&running, &unasked));
                }
            }
        }
        system.pause();
    }
}

struct Installed<'a> {
    directories: Vec<PathBuf>,
    browser: &'a BrowserPath,
    profiles: &'a [PathBuf],
    processes: HashMap<Instance, os::Process>,
    /// `None` lists every process.
    filter: Option<&'a os::Filter>,
    gone_is_closed: bool,
}

impl<'a> Installed<'a> {
    fn new(directories: &[PathBuf], browser: &'a BrowserPath, profiles: &'a [PathBuf]) -> Self {
        Self {
            // An installation that is not there cannot own a process.
            directories: directories
                .iter()
                .filter_map(|directory| std::fs::canonicalize(directory).ok())
                .collect(),
            browser,
            profiles,
            processes: HashMap::new(),
            filter: None,
            gone_is_closed: false,
        }
    }
}

impl System for Installed<'_> {
    fn scan(&mut self) -> Option<Vec<Instance>> {
        if self.directories.is_empty() {
            return Some(Vec::new());
        }
        os::scan(&self.directories, &mut self.processes, self.filter)
    }

    fn quit(&mut self, running: &[Instance], unasked: &[Instance]) -> Vec<Instance> {
        os::quit(&self.processes, running, unasked)
    }

    fn force(&mut self, running: &[Instance]) {
        os::force(&self.processes, running);
    }

    fn locks(&mut self) -> BrowserRunningStatus {
        combine(
            self.profiles
                .iter()
                .filter(|profile| {
                    !(self.gone_is_closed
                        && std::fs::symlink_metadata(profile)
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound))
                })
                .map(|profile| self.browser.running_state(profile)),
        )
    }

    fn pause(&mut self) {
        std::thread::sleep(SCAN_INTERVAL);
    }
}

/// Whether `executable` lies inside one of the canonical `directories`. The
/// parent is resolved, not the file: an update can remove or rename a running
/// executable.
fn is_installed_in(executable: &Path, directories: &[PathBuf]) -> bool {
    let Some(parent) = executable.parent() else {
        return false;
    };
    let parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    directories
        .iter()
        .any(|directory| parent.starts_with(directory))
}

/// Installation directories that write any of `profiles`.
fn installations(browser: &BrowserPath, profiles: &[PathBuf]) -> Vec<PathBuf> {
    let bases = get_browser_base_paths(browser);
    known_installations(browser.id)
        .into_iter()
        .filter(|(data, _)| {
            bases
                .iter()
                .filter(|base| base.ends_with(data))
                .any(|base| profiles.iter().any(|profile| profile.starts_with(base)))
        })
        .flat_map(|(_, directories)| directories)
        .collect()
}

/// Per browser: each data directory from `BROWSER_PATHS` with the places its
/// vendor's installer puts the program. Anything installed elsewhere (portable,
/// Flatpak, Snap, AppImage, Store) is not recognised and is never ended.
#[cfg(windows)]
fn known_installations(browser_id: &str) -> Vec<(&'static str, Vec<PathBuf>)> {
    let under = |variables: &[&str], relative: &[&str]| -> Vec<PathBuf> {
        variables
            .iter()
            .filter_map(std::env::var_os)
            .flat_map(|root| {
                relative
                    .iter()
                    .map(move |path| PathBuf::from(&root).join(path))
            })
            .collect()
    };
    let any = |relative: &[&str]| {
        under(
            &["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"],
            relative,
        )
    };
    let programs = |relative: &[&str]| {
        let mut found = under(&["ProgramFiles", "ProgramFiles(x86)"], relative);
        let per_user: Vec<String> = relative
            .iter()
            .map(|path| format!("Programs\\{path}"))
            .collect();
        let per_user: Vec<&str> = per_user.iter().map(String::as_str).collect();
        found.extend(under(&["LOCALAPPDATA"], &per_user));
        found
    };
    match browser_id {
        "chrome" => vec![
            (
                "Google\\Chrome\\User Data",
                any(&["Google\\Chrome\\Application"]),
            ),
            (
                "Google\\Chrome Beta\\User Data",
                any(&["Google\\Chrome Beta\\Application"]),
            ),
            (
                "Google\\Chrome SxS\\User Data",
                any(&["Google\\Chrome SxS\\Application"]),
            ),
        ],
        // Every Firefox channel keeps its profiles in the same directory.
        "firefox" => vec![(
            "Mozilla\\Firefox",
            any(&[
                "Mozilla Firefox",
                "Firefox Developer Edition",
                "Firefox Nightly",
            ]),
        )],
        "edge" => vec![
            (
                "Microsoft\\Edge\\User Data",
                any(&["Microsoft\\Edge\\Application"]),
            ),
            (
                "Microsoft\\Edge Beta\\User Data",
                any(&["Microsoft\\Edge Beta\\Application"]),
            ),
        ],
        "brave" => vec![
            (
                "BraveSoftware\\Brave-Browser\\User Data",
                any(&["BraveSoftware\\Brave-Browser\\Application"]),
            ),
            (
                "BraveSoftware\\Brave-Browser-Beta\\User Data",
                any(&["BraveSoftware\\Brave-Browser-Beta\\Application"]),
            ),
        ],
        "opera" => vec![
            ("Opera Software\\Opera Stable", programs(&["Opera"])),
            ("Opera Software\\Opera Next", programs(&["Opera beta"])),
        ],
        "vivaldi" => vec![("Vivaldi\\User Data", any(&["Vivaldi\\Application"]))],
        // Tor Browser keeps its data inside its own folder.
        "tor browser" => vec![(
            "Tor Browser\\Browser\\TorBrowser\\Data\\Browser",
            under(&["LOCALAPPDATA"], &["Tor Browser\\Browser"]),
        )],
        "chromium" => vec![("Chromium\\User Data", any(&["Chromium\\Application"]))],
        _ => Vec::new(),
    }
}

#[cfg(target_os = "macos")]
fn known_installations(browser_id: &str) -> Vec<(&'static str, Vec<PathBuf>)> {
    let bundles = |names: &[&str]| -> Vec<PathBuf> {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        roots
            .iter()
            .flat_map(|root| {
                names
                    .iter()
                    .map(move |name| root.join(format!("{name}.app")))
            })
            .collect()
    };
    let (data, names): (&str, &[&str]) = match browser_id {
        "chrome" => ("Google/Chrome", &["Google Chrome"]),
        "firefox" => (
            "Firefox",
            &["Firefox", "Firefox Developer Edition", "Firefox Nightly"],
        ),
        "edge" => ("Microsoft Edge", &["Microsoft Edge"]),
        "brave" => ("BraveSoftware/Brave-Browser", &["Brave Browser"]),
        "opera" => ("com.operasoftware.Opera", &["Opera"]),
        "vivaldi" => ("Vivaldi", &["Vivaldi"]),
        "tor browser" => ("TorBrowser/Data/Browser", &["Tor Browser"]),
        "chromium" => ("Chromium", &["Chromium"]),
        _ => return Vec::new(),
    };
    vec![(data, bundles(names))]
}

#[cfg(target_os = "linux")]
fn known_installations(browser_id: &str) -> Vec<(&'static str, Vec<PathBuf>)> {
    let (data, directories): (&str, &[&str]) = match browser_id {
        "chrome" => ("google-chrome", &["/opt/google/chrome"]),
        "firefox" => (
            ".mozilla/firefox",
            &[
                "/usr/lib/firefox",
                "/usr/lib/firefox-esr",
                "/usr/lib64/firefox",
                "/opt/firefox",
            ],
        ),
        "edge" => ("microsoft-edge", &["/opt/microsoft/msedge"]),
        "brave" => ("BraveSoftware/Brave-Browser", &["/opt/brave.com/brave"]),
        "opera" => (
            "opera",
            &["/usr/lib/x86_64-linux-gnu/opera", "/usr/lib64/opera"],
        ),
        "vivaldi" => ("vivaldi", &["/opt/vivaldi"]),
        // Tor Browser is unpacked wherever the user likes.
        "chromium" => (
            "chromium",
            &[
                "/usr/lib/chromium",
                "/usr/lib/chromium-browser",
                "/usr/lib64/chromium",
                "/usr/lib64/chromium-browser",
            ],
        ),
        _ => return Vec::new(),
    };
    vec![(data, directories.iter().map(PathBuf::from).collect())]
}

/// File names a browser's main process can have, for deciding whether the
/// process named in a lock is still that browser.
#[cfg(unix)]
pub(crate) fn executable_names(browser_id: &str) -> &'static [&'static str] {
    match browser_id {
        "chrome" => &[
            "chrome",
            "Google Chrome",
            "Google Chrome Beta",
            "Google Chrome Canary",
        ],
        "edge" => &["msedge", "Microsoft Edge", "Microsoft Edge Beta"],
        "brave" => &["brave", "Brave Browser", "Brave Browser Beta"],
        "opera" => &["opera", "Opera"],
        "vivaldi" => &["vivaldi-bin", "Vivaldi"],
        "chromium" => &["chromium", "chromium-browser", "chrome", "Chromium"],
        _ => &[],
    }
}

#[cfg(all(test, feature = "disposable-tests"))]
#[path = "process/disposable_tests.rs"]
mod disposable_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const LONG: Duration = Duration::from_secs(3600);

    /// Scripted process lists; the last entry repeats.
    struct Fake {
        scans: VecDeque<Option<Vec<Instance>>>,
        locks: BrowserRunningStatus,
        asked: Vec<Instance>,
        forced: Vec<Instance>,
        /// Instances that cannot be asked at their first request.
        not_ready: Vec<Instance>,
        /// Stop, pressed while the first pause lasts this long.
        stop: Option<(CancellationToken, Duration)>,
    }

    impl Fake {
        fn new(scans: &[&[Instance]]) -> Self {
            Self {
                scans: scans.iter().map(|scan| Some(scan.to_vec())).collect(),
                locks: BrowserRunningStatus::Closed,
                asked: Vec::new(),
                forced: Vec::new(),
                not_ready: Vec::new(),
                stop: None,
            }
        }
    }

    impl System for Fake {
        fn scan(&mut self) -> Option<Vec<Instance>> {
            if self.scans.len() > 1 {
                self.scans.pop_front().expect("scripted scan")
            } else {
                self.scans[0].clone()
            }
        }
        fn quit(&mut self, _running: &[Instance], unasked: &[Instance]) -> Vec<Instance> {
            let mut reached = Vec::new();
            for instance in unasked {
                if let Some(index) = self.not_ready.iter().position(|other| other == instance) {
                    self.not_ready.remove(index);
                } else {
                    reached.push(*instance);
                }
            }
            self.asked.extend_from_slice(&reached);
            reached
        }
        fn force(&mut self, running: &[Instance]) {
            self.forced.extend_from_slice(running);
        }
        fn locks(&mut self) -> BrowserRunningStatus {
            self.locks
        }
        fn pause(&mut self) {
            if let Some((cancel, after)) = self.stop.take() {
                std::thread::sleep(after);
                cancel.cancel();
            }
        }
    }

    const A: Instance = (10, 1);
    const B: Instance = (11, 2);

    #[test]
    fn no_process_and_closed_locks_is_not_running() {
        let mut fake = Fake::new(&[&[]]);
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::NotRunning
        );
        assert!(fake.asked.is_empty() && fake.forced.is_empty());
    }

    #[test]
    fn no_process_but_a_held_lock_is_unknown() {
        for locks in [BrowserRunningStatus::Running, BrowserRunningStatus::Unknown] {
            let mut fake = Fake::new(&[&[]]);
            fake.locks = locks;
            assert_eq!(
                close(&mut fake, LONG, &CancellationToken::new()),
                CloseResult::Unknown
            );
        }
    }

    #[test]
    fn unlistable_processes_are_unknown() {
        let mut fake = Fake::new(&[&[]]);
        fake.scans = VecDeque::from([None]);
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::Unknown
        );
    }

    #[test]
    fn process_that_quits_is_closed_and_asked_once() {
        let mut fake = Fake::new(&[&[A], &[A], &[]]);
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::Closed
        );
        assert_eq!(fake.asked, [A]);
        assert!(fake.forced.is_empty());
    }

    #[test]
    fn restart_between_two_scans_is_caught_and_asked_again() {
        let mut fake = Fake::new(&[&[A], &[], &[B], &[]]);
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::Closed
        );
        assert_eq!(fake.asked, [A, B]);
    }

    #[test]
    fn a_process_that_could_not_be_asked_is_asked_again() {
        let mut fake = Fake::new(&[&[A], &[A], &[A], &[]]);
        fake.not_ready = vec![A];
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::Closed
        );
        assert_eq!(fake.asked, [A]);
    }

    #[test]
    fn a_reused_pid_is_a_new_instance() {
        let reused = (A.0, A.1 + 1);
        let mut fake = Fake::new(&[&[A], &[reused], &[]]);
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::Closed
        );
        assert_eq!(fake.asked, [A, reused]);
    }

    #[test]
    fn process_that_ignores_the_request_is_forced_after_the_wait() {
        let mut fake = Fake::new(&[&[A], &[]]);
        assert_eq!(
            close(&mut fake, Duration::ZERO, &CancellationToken::new()),
            CloseResult::Forced
        );
        assert_eq!(fake.forced, [A]);
    }

    #[test]
    fn process_that_survives_force_is_still_running() {
        let mut fake = Fake::new(&[&[A]]);
        assert_eq!(
            close(&mut fake, Duration::ZERO, &CancellationToken::new()),
            CloseResult::StillRunning
        );
    }

    #[test]
    fn closed_processes_with_a_held_lock_are_unknown() {
        let mut fake = Fake::new(&[&[A], &[]]);
        fake.locks = BrowserRunningStatus::Running;
        assert_eq!(
            close(&mut fake, LONG, &CancellationToken::new()),
            CloseResult::Unknown
        );
    }

    #[test]
    fn only_listed_processes_mean_a_browser_will_close() {
        let mut empty = Fake::new(&[&[]]);
        assert!(!has_processes(&mut empty));

        let mut unlistable = Fake::new(&[&[]]);
        unlistable.scans = VecDeque::from([None]);
        assert!(!has_processes(&mut unlistable));

        let mut running = Fake::new(&[&[A]]);
        assert!(has_processes(&mut running));
    }

    #[test]
    fn closed_means_no_process_and_free_locks_without_touching_anything() {
        assert!(is_closed(&mut Fake::new(&[&[]])));

        let mut running = Fake::new(&[&[A]]);
        assert!(!is_closed(&mut running));
        assert!(running.asked.is_empty() && running.forced.is_empty());

        let mut unlistable = Fake::new(&[&[]]);
        unlistable.scans = VecDeque::from([None]);
        assert!(!is_closed(&mut unlistable));

        for locks in [BrowserRunningStatus::Running, BrowserRunningStatus::Unknown] {
            let mut held = Fake::new(&[&[]]);
            held.locks = locks;
            assert!(!is_closed(&mut held));
        }
    }

    #[test]
    fn only_a_deletion_takes_a_missing_profile_for_closed() {
        let directory = tempfile::tempdir().expect("temporary directory");
        // Not in a data folder, so no process is listed.
        let profiles = [directory.path().join("gone")];

        assert!(!closed_check("chrome", &profiles)());
        assert!(closed_check_while_deleting("chrome", &profiles)());
    }

    #[cfg(windows)]
    #[test]
    fn a_held_lock_stops_the_filtered_check_with_no_matching_name() {
        use std::os::windows::fs::OpenOptionsExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        // Nothing is installed here, so no process name matches.
        let installation = [directory.path().to_path_buf()];
        let profiles = [directory.path().to_path_buf()];
        let chrome = browser_by_id("chrome").expect("Chrome configuration");
        let filter = os::Filter::of(&installation);
        let check = || {
            let mut system = Installed::new(&installation, chrome, &profiles);
            system.filter = Some(&filter);
            is_closed(&mut system)
        };
        assert!(check());
        let _lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(directory.path().join("lockfile"))
            .expect("create exclusive Chromium lock");
        assert!(!check());
    }

    #[test]
    fn stopped_before_the_request_asks_nothing() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let mut fake = Fake::new(&[&[A], &[]]);
        assert_eq!(close(&mut fake, LONG, &cancel), CloseResult::Cancelled);
        assert!(fake.asked.is_empty() && fake.forced.is_empty());
    }

    #[test]
    fn stopped_during_the_wait_ends_nothing() {
        // The second case stops as the wait runs out, just before forcing.
        for (wait, pause) in [
            (LONG, Duration::ZERO),
            (Duration::from_millis(200), Duration::from_millis(250)),
        ] {
            let cancel = CancellationToken::new();
            let mut fake = Fake::new(&[&[A], &[A], &[]]);
            fake.stop = Some((cancel.clone(), pause));
            assert_eq!(close(&mut fake, wait, &cancel), CloseResult::Cancelled);
            assert_eq!(fake.asked, [A]);
            assert!(fake.forced.is_empty());
        }
    }
}
