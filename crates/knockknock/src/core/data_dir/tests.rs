use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::*;
use crate::core::elevation::RESTARTED;
use crate::core::test_dir::temp_dir;

/// The folder the stand-in process locks.
const LOCK_FOLDER: &str = "KNOCKKNOCK_TEST_LOCK_FOLDER";
const HOLDING: &str = "holding";

#[test]
fn a_second_copy_is_refused_until_the_first_closes() {
    let temp = temp_dir();
    let first = DataDir::new(temp.path());
    first.lock().unwrap();

    let second = DataDir::new(temp.path());
    assert!(matches!(second.lock(), Err(LockError::InUse)));

    drop(first);
    // Only on Unix can a child process of another test still hold the lock.
    let wait = if cfg!(unix) {
        RESTART_WAIT
    } else {
        Duration::ZERO
    };
    second.lock_within(wait).unwrap();
}

#[test]
fn clones_share_one_lock_and_keep_it() {
    let temp = temp_dir();
    let first = DataDir::new(temp.path());
    let clone = first.clone();
    first.lock().unwrap();
    clone.lock().unwrap();

    drop(first);

    assert!(matches!(
        DataDir::new(temp.path()).lock(),
        Err(LockError::InUse)
    ));
}

#[test]
fn a_folder_that_cannot_be_locked_is_refused() {
    let temp = temp_dir();
    let file = temp.path().join("not-a-folder");
    std::fs::write(&file, b"").unwrap();

    let refused = DataDir::new(file).lock();

    assert!(matches!(refused, Err(LockError::Unavailable(_))));
}

#[test]
#[ignore = "only runs as a stand-in process"]
fn lock_holder() {
    let Some(folder) = std::env::var_os(LOCK_FOLDER) else {
        return;
    };
    let dir = DataDir::new(&folder);
    dir.lock().unwrap();
    std::fs::write(Path::new(&folder).join(HOLDING), b"").unwrap();
    // The test kills this process long before.
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_killed_copy_leaves_the_folder_free() {
    let temp = temp_dir();
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["core::data_dir::tests::lock_holder", "--exact", "--ignored"])
        .env(LOCK_FOLDER, temp.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !temp.path().join(HOLDING).exists() {
        assert!(started.elapsed() < Duration::from_secs(30), "no stand-in");
        std::thread::sleep(Duration::from_millis(20));
    }
    let dir = DataDir::new(temp.path());
    assert!(matches!(dir.lock(), Err(LockError::InUse)));

    holder.kill().unwrap();
    holder.wait().unwrap();

    // Windows releases the lock a moment after the process is gone.
    while let Err(error) = dir.lock() {
        assert!(started.elapsed() < Duration::from_secs(60), "{error}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A stand-in process that holds the folder until it is killed.
fn holder(folder: &Path) -> std::process::Child {
    let holder = Command::new(std::env::current_exe().unwrap())
        .args(["core::data_dir::tests::lock_holder", "--exact", "--ignored"])
        .env(LOCK_FOLDER, folder)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !folder.join(HOLDING).exists() {
        assert!(started.elapsed() < Duration::from_secs(30), "no stand-in");
        std::thread::sleep(Duration::from_millis(20));
    }
    holder
}

#[test]
fn a_restarted_copy_waits_for_the_old_one_to_end() {
    let temp = temp_dir();
    let mut old = holder(temp.path());
    let ending = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        old.kill().unwrap();
        old.wait().unwrap();
    });
    let started = Instant::now();

    DataDir::new(temp.path())
        .lock_at_start([RESTARTED.into()])
        .unwrap();

    assert!(started.elapsed() >= Duration::from_millis(500));
    ending.join().unwrap();
}

#[test]
fn only_a_restarted_copy_waits_and_not_for_ever() {
    let temp = temp_dir();
    let mut old = holder(temp.path());
    let dir = DataDir::new(temp.path());
    let started = Instant::now();

    let normal = dir.lock_at_start(["--restarted".into()]);
    let normal_took = started.elapsed();
    let given_up = dir.lock_within(Duration::from_millis(300));

    old.kill().unwrap();
    old.wait().unwrap();
    assert!(matches!(normal, Err(LockError::InUse)));
    assert!(normal_took < RESTART_WAIT);
    assert!(matches!(given_up, Err(LockError::InUse)));
    assert!(started.elapsed() >= Duration::from_millis(300));
}

/// A folder link that needs no special rights: a junction on Windows.
fn link_folder(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .stdout(Stdio::null())
        .status()
        .unwrap()
        .success());
}

#[test]
fn only_the_old_web_data_is_removed() {
    let temp = temp_dir();
    let outside = temp.path().join("outside");
    let data = temp.path().join("data");
    let old = data.join("webview").join("EBWebView");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&old).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    fs::write(old.join("cache"), "old").unwrap();
    fs::write(data.join("settings.json"), "{}").unwrap();
    link_folder(&outside, &old.join("link"));

    remove_old_web_data(&data);

    assert!(!data.join("webview").exists());
    assert!(data.join("settings.json").exists());
    assert!(outside.join("keep.txt").exists());
}

#[test]
fn a_link_in_place_of_the_old_web_data_is_left_alone() {
    let temp = temp_dir();
    let outside = temp.path().join("outside");
    let data = temp.path().join("data");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    link_folder(&outside, &data.join("webview"));

    remove_old_web_data(&data);

    assert!(outside.join("keep.txt").exists());
    assert!(fs::symlink_metadata(data.join("webview")).is_ok());
}
