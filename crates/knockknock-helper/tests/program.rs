//! The built program, spoken to over its own standard streams.
#![cfg(unix)]

use knockknock_engine::elevated::{
    identify, HelperItem, HelperRequest, HelperSession, Prepared, GREETING,
};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::progress::NoopProgressReporter;
use knockknock_engine::shredder::types::{BatchRootResult, DeletionPolicy, RootStatus};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_knockknock-helper");

#[test]
fn without_one_hash_it_does_not_run_and_prints_nothing_to_stdout() {
    let hash = "0".repeat(64);
    let cases: [&[&str]; 4] = [&[], &["abc"], &[&hash, &hash], &["--help"]];
    for arguments in cases {
        let output = Command::new(PROGRAM)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
    }
}

/// A request for these files and folders, as they are now.
fn request(items: &[&Path]) -> Prepared {
    Prepared::new(HelperRequest {
        policy: DeletionPolicy::default(),
        items: items
            .iter()
            .map(|path| {
                let (kind, identity) = identify(path).unwrap();
                HelperItem {
                    target_id: path.display().to_string(),
                    path: path.to_path_buf(),
                    kind,
                    identity,
                }
            })
            .collect(),
        homes: Vec::new(),
        folders: Vec::new(),
    })
    .unwrap()
}

/// Run `prepared` against the started helper: files, then folders. The helper
/// must end by itself when the channel closes.
fn serve(mut helper: Child, prepared: Prepared, journal: &Path) -> Vec<BatchRootResult> {
    let (mut reader, writer) = (helper.stdout.take().unwrap(), helper.stdin.take().unwrap());
    let mut greeting = [0; GREETING.len()];
    reader.read_exact(&mut greeting).unwrap();
    assert_eq!(greeting, GREETING);
    let journal = JournalStore::at(journal.join("journal.json"));
    let cancel = CancellationToken::new();
    let mut session = HelperSession::connect(prepared, reader, writer);
    let results = vec![
        session.delete_files(&journal, &NoopProgressReporter, &cancel),
        session.delete_folders(&journal, &NoopProgressReporter, &cancel),
    ];
    drop(session);
    assert!(helper.wait().unwrap().success());
    results
}

fn piped(mut command: Command) -> Child {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

/// A folder for test files. Not in the temporary folder, which a system can
/// protect.
fn test_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

fn deleted(results: &[BatchRootResult], path: &Path) -> bool {
    let id = path.display().to_string();
    results
        .iter()
        .flat_map(|result| &result.roots)
        .find(|root| root.target_id == id)
        .is_some_and(|root| root.status <= RootStatus::MayBeRecoverable)
}

fn delete_one_file_with(program: impl FnOnce(&str) -> Command) {
    let (_dir, path) = test_dir();
    let file = path.join("file");
    let neighbour = path.join("neighbour");
    std::fs::write(&file, b"secret content").unwrap();
    std::fs::write(&neighbour, b"stays").unwrap();
    let prepared = request(&[&file]);
    let helper = piped(program(&prepared.argument()));
    let results = serve(helper, prepared, &path);
    assert!(deleted(&results, &file), "{results:?}");
    assert!(!file.exists());
    assert_eq!(std::fs::read(&neighbour).unwrap(), b"stays");
}

#[test]
fn it_deletes_a_file_and_ends_when_the_channel_closes() {
    delete_one_file_with(|argument| {
        let mut command = Command::new(PROGRAM);
        command.arg(argument);
        command
    });
}

/// As pkexec starts it: from a memory file of another process, where the
/// program has no path of its own to protect.
#[cfg(target_os = "linux")]
#[test]
fn it_works_when_it_runs_from_a_memory_file() {
    use std::io::Write as _;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    // SAFETY: the name is NUL terminated; the result is checked.
    let fd = unsafe { libc::memfd_create(c"knockknock-helper".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0, "{}", std::io::Error::last_os_error());
    // SAFETY: the call returned this new descriptor, and only this owns it.
    let mut memory = unsafe { std::fs::File::from_raw_fd(fd) };
    memory.write_all(&std::fs::read(PROGRAM).unwrap()).unwrap();
    let path = format!("/proc/{}/fd/{}", std::process::id(), memory.as_raw_fd());
    delete_one_file_with(|argument| {
        let mut command = Command::new(path);
        command.arg(argument).env_clear();
        command
    });
}

/// `sudo -n`, which never asks: where it would, the test fails.
fn sudo(arguments: &[&std::ffi::OsStr]) {
    let status = Command::new("sudo")
        .arg("-n")
        .args(arguments)
        .status()
        .unwrap();
    assert!(status.success(), "sudo {arguments:?}");
}

/// With root's rights against root's files, on a runner that is thrown away:
/// exactly the listed items go. On Linux as pkexec starts the helper, as root
/// with `PKEXEC_UID`; on macOS as the authorization does, as root with the real
/// user id of the user.
#[test]
#[ignore = "needs sudo without a password"]
fn as_root_it_deletes_exactly_the_listed_root_owned_items() {
    let (_dir, path) = test_dir();
    let listed = path.join("listed");
    let changed = path.join("changed");
    let neighbour = path.join("neighbour");
    let empty = path.join("empty");
    let full = path.join("full");
    let unlisted = full.join("unlisted");
    std::fs::create_dir(&empty).unwrap();
    std::fs::create_dir(&full).unwrap();
    for file in [&listed, &changed, &neighbour, &unlisted] {
        std::fs::write(file, b"content").unwrap();
    }
    let prepared = request(&[&listed, &changed, &empty, &full]);
    // Another file under the reviewed name. The first one still exists, so the
    // new one cannot get its number.
    std::fs::rename(&changed, path.join("reviewed")).unwrap();
    std::fs::write(&changed, b"another file").unwrap();

    // SAFETY: getuid and getgid take no arguments and cannot fail.
    let (user, group) = unsafe { (libc::getuid(), libc::getgid()) };
    assert_ne!(user, 0, "the files must belong to someone else");
    let program = path.join("helper");
    let owner = |user: u32, group: u32| format!("{user}:{group}");
    sudo(&[
        "chown".as_ref(),
        "-R".as_ref(),
        owner(0, 0).as_ref(),
        path.as_ref(),
    ]);
    assert!(std::fs::remove_file(&listed).is_err(), "no rights needed");

    let argument = prepared.argument();
    let mut command = if cfg!(target_os = "macos") {
        sudo(&["cp".as_ref(), PROGRAM.as_ref(), program.as_ref()]);
        sudo(&["chmod".as_ref(), "4755".as_ref(), program.as_ref()]);
        Command::new(&program)
    } else {
        let mut command = Command::new("sudo");
        command.args(["-n", "env", &format!("PKEXEC_UID={user}"), PROGRAM]);
        command
    };
    command.arg(&argument);
    // The journal is the app's, which cannot write beside root's files.
    let (_journal, journal) = test_dir();
    let results = serve(piped(command), prepared, &journal);

    // Back, so that the temporary folder can be removed; and the setuid copy
    // goes first.
    sudo(&["rm".as_ref(), "-f".as_ref(), program.as_ref()]);
    sudo(&[
        "chown".as_ref(),
        "-R".as_ref(),
        owner(user, group).as_ref(),
        path.as_ref(),
    ]);
    assert!(deleted(&results, &listed), "{results:?}");
    assert!(deleted(&results, &empty), "{results:?}");
    assert!(!deleted(&results, &changed), "{results:?}");
    assert!(!deleted(&results, &full), "{results:?}");
    assert!(!listed.exists() && !empty.exists());
    assert_eq!(std::fs::read(&changed).unwrap(), b"another file");
    for stays in [&neighbour, &unlisted, &path.join("reviewed")] {
        assert_eq!(std::fs::read(stays).unwrap(), b"content", "{stays:?}");
    }
}
