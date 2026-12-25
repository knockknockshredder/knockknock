// crates/knockknock-engine/src/browser/process/disposable_tests.rs

//! Tests that start and end real processes: stand-ins and the machine's own
//! browsers. They only run on a disposable machine.

use super::*;
use crate::test_support::require_disposable;
use std::io::Write;
use std::process::{Child, Command};

const STAND_IN: &str = "KNOCKKNOCK_STAND_IN";
const STARTED: &str = "KNOCKKNOCK_STAND_IN_STARTED";
const LOCK: &str = "KNOCKKNOCK_STAND_IN_LOCK";
/// Long enough for any close below, short enough for a failed test to leave
/// nothing behind.
const STAND_IN_LIFETIME: Duration = Duration::from_secs(60);

fn stand_in_command(executable: &Path, mode: &str, started: &Path) -> Command {
    let mut command = Command::new(executable);
    command
        .args([
            "--exact",
            "browser::process::disposable_tests::stand_in",
            "--ignored",
            "--nocapture",
        ])
        .env(STAND_IN, mode)
        .env(STARTED, started);
    command
}

/// The body of a stand-in process: this test binary copied under another name.
// The restarted copy outlives its parent on purpose, so nothing here waits for it.
#[allow(clippy::zombie_processes)]
#[test]
#[ignore = "only runs as a stand-in process"]
fn stand_in() {
    let Ok(mode) = std::env::var(STAND_IN) else {
        return;
    };
    let started = PathBuf::from(std::env::var_os(STARTED).expect("start file"));
    let _lock = std::env::var_os(LOCK).map(|path| take_lock(Path::new(&path)));
    let announce = || {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&started)
            .expect("open start file");
        writeln!(file, "{}", std::process::id()).expect("announce stand-in");
    };
    let quit_requested = wait_for_quit(&mode, announce);
    if quit_requested && mode == "restart" {
        let executable = std::env::current_exe().expect("own path");
        stand_in_command(&executable, "quits", &started)
            .spawn()
            .expect("restart stand-in");
    }
}

#[cfg(unix)]
fn take_lock(path: &Path) -> std::fs::File {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .expect("open lock file");
    // SAFETY: all zeroes is a valid `flock` meaning the whole file.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as libc::c_short;
    // SAFETY: the descriptor is open and `lock` outlives the call.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) };
    assert_eq!(result, 0, "lock: {}", std::io::Error::last_os_error());
    file
}

#[cfg(windows)]
fn take_lock(path: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(path)
        .expect("open lock file")
}

/// `quits` and `restart` honour a quit request; `stubborn` ignores it.
/// Returns whether a request arrived before the lifetime ran out.
#[cfg(unix)]
fn wait_for_quit(mode: &str, announce: impl Fn()) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static REQUESTED: AtomicBool = AtomicBool::new(false);
    extern "C" fn request(_: libc::c_int) {
        REQUESTED.store(true, Ordering::SeqCst);
    }
    let handler = if mode == "stubborn" {
        libc::SIG_IGN
    } else {
        request as extern "C" fn(libc::c_int) as libc::sighandler_t
    };
    // SAFETY: the handler only stores to an atomic.
    unsafe { libc::signal(libc::SIGTERM, handler) };
    announce();
    let started = Instant::now();
    while started.elapsed() < STAND_IN_LIFETIME {
        if REQUESTED.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A real visible window, so the close request is the one a browser gets.
#[cfg(windows)]
fn wait_for_quit(mode: &str, announce: impl Fn()) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WM_CLOSE, WS_VISIBLE,
    };
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (class, title) = (wide("STATIC"), wide("KnockKnock stand-in"));
    // SAFETY: the strings are NUL-terminated and outlive the call; every other
    // pointer argument may be null.
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_VISIBLE,
            0,
            0,
            100,
            100,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!window.is_null(), "{}", std::io::Error::last_os_error());
    announce();
    let started = Instant::now();
    // SAFETY: `MSG` is plain data.
    let mut message: MSG = unsafe { std::mem::zeroed() };
    while started.elapsed() < STAND_IN_LIFETIME {
        // SAFETY: `message` is valid for writes.
        while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if message.message != WM_CLOSE {
                // SAFETY: the message was just received.
                unsafe { DispatchMessageW(&message) };
            } else if mode != "stubborn" {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A temporary "installation" and a same-named copy elsewhere.
struct Machine {
    directory: tempfile::TempDir,
    children: Vec<Child>,
}

impl Machine {
    fn new() -> Self {
        require_disposable();
        let directory = tempfile::tempdir().expect("temporary directory");
        let own = std::env::current_exe().expect("own path");
        for folder in ["installation", "elsewhere", "profile"] {
            std::fs::create_dir(directory.path().join(folder)).expect("create folder");
        }
        for folder in ["installation", "elsewhere"] {
            std::fs::copy(&own, directory.path().join(folder).join(Self::name()))
                .expect("copy stand-in");
        }
        Self {
            directory,
            children: Vec::new(),
        }
    }

    fn name() -> &'static str {
        if cfg!(windows) {
            "chrome.exe"
        } else {
            "chrome"
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.directory.path().join(relative)
    }

    /// Start a stand-in from `folder` and wait until it is ready.
    fn start(&mut self, folder: &str, mode: &str, lock: Option<&Path>) -> usize {
        let started = self.path(&format!("{folder}.started"));
        let mut command = stand_in_command(&self.path(folder).join(Self::name()), mode, &started);
        if let Some(lock) = lock {
            command.env(LOCK, lock);
        }
        self.children.push(command.spawn().expect("start stand-in"));
        wait_until("the stand-in is ready", || !self.pids(folder).is_empty());
        self.children.len() - 1
    }

    fn pids(&self, folder: &str) -> Vec<u32> {
        std::fs::read_to_string(self.path(&format!("{folder}.started")))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    }

    fn close(&self, wait: Duration) -> CloseResult {
        close_installations(
            &[self.path("installation")],
            browser_by_id("chrome").expect("Chrome configuration"),
            &[self.path("profile")],
            wait,
            &CancellationToken::new(),
        )
    }

    fn is_running(&mut self, child: usize) -> bool {
        self.children[child]
            .try_wait()
            .expect("query stand-in")
            .is_none()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < STAND_IN_LIFETIME,
            "timed out until {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn only_the_installed_copy_is_closed() {
    let mut machine = Machine::new();
    let installed = machine.start("installation", "quits", None);
    let other = machine.start("elsewhere", "quits", None);

    assert_eq!(machine.close(Duration::from_secs(20)), CloseResult::Closed);

    assert!(!machine.is_running(installed), "the browser must be gone");
    assert!(
        machine.is_running(other),
        "a program of the same name elsewhere must survive"
    );
}

#[test]
fn a_browser_that_ignores_the_request_is_forced() {
    let mut machine = Machine::new();
    let installed = machine.start("installation", "stubborn", None);

    assert_eq!(machine.close(Duration::from_secs(2)), CloseResult::Forced);

    assert!(!machine.is_running(installed));
}

#[test]
fn a_browser_that_restarts_itself_is_caught() {
    let mut machine = Machine::new();
    machine.start("installation", "restart", None);

    let result = machine.close(Duration::from_secs(20));

    assert_eq!(
        machine.pids("installation").len(),
        2,
        "it must have restarted"
    );
    assert_eq!(result, CloseResult::Closed);
    // Nothing of the installation is left to close.
    assert_eq!(
        machine.close(Duration::from_secs(20)),
        CloseResult::NotRunning
    );
}

#[test]
fn a_held_lock_without_a_recognised_process_is_unknown() {
    let mut machine = Machine::new();
    let profile = machine.path("profile");
    let lock = profile.join(if cfg!(windows) {
        "parent.lock"
    } else {
        ".parentlock"
    });
    let holder = machine.start("elsewhere", "quits", Some(&lock));
    let firefox = browser_by_id("firefox").expect("Firefox configuration");
    assert_eq!(
        firefox.running_state(&profile),
        BrowserRunningStatus::Running
    );

    assert_eq!(
        close_browser(
            "firefox",
            std::slice::from_ref(&profile),
            Duration::from_secs(2),
            &CancellationToken::new()
        ),
        CloseResult::Unknown
    );

    assert!(machine.is_running(holder), "it must not be ended");
}

/// The process that started a browser may not have collected its exit yet.
#[cfg(unix)]
#[test]
fn a_lock_of_an_exited_process_that_is_not_reaped_is_stale() {
    require_disposable();
    let profile = tempfile::tempdir().expect("temporary directory");
    let mut child = Command::new("true").spawn().expect("start process");
    let target = format!(
        "{}-{}",
        rustix::system::uname().nodename().to_string_lossy(),
        child.id()
    );
    std::os::unix::fs::symlink(target, profile.path().join("SingletonLock"))
        .expect("create lock link");
    let chrome = browser_by_id("chrome").expect("Chrome configuration");

    wait_until("the exited process no longer holds the lock", || {
        chrome.running_state(profile.path()) == BrowserRunningStatus::Closed
    });

    child.wait().expect("reap process");
}

/// Ends a browser the test started if the test fails.
struct Launched(Child);

impl Drop for Launched {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The browsers installed on this machine, closed for real. This checks the
/// installation and lock tables against the vendors' programs and measures how
/// long quitting takes.
#[test]
fn installed_browsers_are_closed() {
    require_disposable();
    // Three starts per browser show the spread of one machine.
    const RUNS: usize = 3;
    let suffix = std::env::consts::EXE_SUFFIX;
    for (id, executable) in [
        ("chrome", ["chrome", "Contents/MacOS/Google Chrome"]),
        ("edge", ["msedge", "Contents/MacOS/Microsoft Edge"]),
        ("firefox", ["firefox", "Contents/MacOS/firefox"]),
    ] {
        let executable = if cfg!(target_os = "macos") {
            executable[1].to_string()
        } else {
            format!("{}{suffix}", executable[0])
        };
        let browser = browser_by_id(id).expect("browser configuration");
        let installed = known_installations(id)
            .into_iter()
            .find_map(|(data, directories)| {
                let program = directories
                    .iter()
                    .map(|directory| directory.join(&executable))
                    .find(|program| program.is_file())?;
                let base = get_browser_base_paths(browser)
                    .into_iter()
                    .find(|base| base.ends_with(data))?;
                Some((program, base))
            });
        let Some((program, base)) = installed else {
            // Written past the capture so a run shows what it did not check.
            writeln!(
                std::io::stderr(),
                "browser close: {id} is not installed here"
            )
            .expect("report");
            continue;
        };
        for run in 1..=RUNS {
            close_launched(id, &program, &base, run);
        }
    }
}

fn close_launched(id: &str, program: &Path, base: &Path, run: usize) {
    let browser = browser_by_id(id).expect("browser configuration");
    let gecko = id == "firefox";
    let profile = if !gecko {
        base.join("Default")
    } else if cfg!(target_os = "linux") {
        base.join("knockknock.default")
    } else {
        base.join("Profiles").join("knockknock.default")
    };
    std::fs::create_dir_all(if gecko { &profile } else { base }).expect("create data directory");

    // Closing a browser the test did not start is never acceptable.
    let profiles = [profile.clone()];
    let directories = installations(browser, &profiles);
    let mut system = Installed::new(&directories, browser, &profiles);
    assert!(!system.directories.is_empty(), "{id} is not recognised");
    assert_eq!(system.scan(), Some(Vec::new()), "{id} is already running");

    let headless = cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none();
    let mut command = if headless {
        let mut command = Command::new("xvfb-run");
        command.arg("-a").arg(program);
        command
    } else {
        Command::new(program)
    };
    if gecko {
        command.args(["-no-remote", "-profile"]).arg(&profile);
    } else {
        command
            .arg(format!("--user-data-dir={}", base.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--use-mock-keychain",
            ]);
    }
    command.arg("about:blank");
    let _launched = Launched(command.spawn().expect("start browser"));
    wait_until("the browser holds its profile", || {
        profile.is_dir() && browser.running_state(&profile) == BrowserRunningStatus::Running
    });
    // A browser still starting up may not react yet.
    std::thread::sleep(Duration::from_secs(10));

    let started = Instant::now();
    let result = close_browser(
        id,
        &profiles,
        Duration::from_secs(60),
        &CancellationToken::new(),
    );
    let took = started.elapsed();

    writeln!(
        std::io::stderr(),
        "browser close: {id} run {run}: {result:?} after {:.2} s",
        took.as_secs_f64()
    )
    .expect("report");
    assert!(
        matches!(result, CloseResult::Closed | CloseResult::Forced),
        "{id}: {result:?}, locks {:?}, SingletonLock {:?}",
        browser.running_state(&profile),
        std::fs::read_link(base.join("SingletonLock"))
    );
    assert_eq!(
        browser.running_state(&profile),
        BrowserRunningStatus::Closed
    );
    assert_eq!(system.scan(), Some(Vec::new()), "{id} must be gone");
}

/// Prints what the check before every file costs on this system.
#[test]
fn the_check_before_each_file_is_timed() {
    require_disposable();
    let profiles = [std::env::temp_dir()];
    let chrome = browser_by_id("chrome").expect("Chrome configuration");
    // A directory that exists, so the processes are really listed.
    let directory = tempfile::tempdir().expect("temporary directory");
    std::fs::write(directory.path().join("chrome.exe"), b"").expect("write program name");
    let installation = [directory.path().to_path_buf()];
    let filter = os::Filter::of(&installation);
    for (kind, filter) in [("every process", None), ("by name", Some(&filter))] {
        let started = Instant::now();
        for _ in 0..100 {
            let mut system = Installed::new(&installation, chrome, &profiles);
            system.filter = filter;
            is_closed(&mut system);
        }
        writeln!(
            std::io::stderr(),
            "closed check, {kind}: {:?} per file",
            started.elapsed() / 100
        )
        .expect("write timing");
    }
}
