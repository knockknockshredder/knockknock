//! Linux: pkexec runs a sealed copy of the helper that lives in memory.
//!
//! The helper file beside the app can be on a path its user can write, and a
//! file checked before the prompt could be another one after it. So the bytes
//! are read once into a memory file that nothing can change any more, and pkexec
//! is given that file through this process. pkexec only checks that the path
//! exists and runs it, and root may open it although it is another user's.

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use knockknock_engine::cleanup::system_tool;

use super::{
    bundled_helper, check_argument, not_root, outcome, unix_channel, Channel, StartError, Starter,
    Unavailable,
};

/// `MFD_EXEC` of `linux/memfd.h`, known since Linux 6.3.
const MFD_EXEC: libc::c_uint = 0x0010;

pub(super) struct Linux;

impl Starter for Linux {
    fn availability(&self) -> Result<(), Unavailable> {
        offered().map(|_| ())
    }

    fn start(&self, argument: &str) -> Result<Channel, StartError> {
        let (pkexec, helper) = offered().map_err(StartError::Unavailable)?;
        let helper = std::fs::read(helper)?;
        start_with(Some(&pkexec), &helper, argument)
    }
}

/// pkexec and the helper file, if the helper is offered.
fn offered() -> Result<(PathBuf, PathBuf), Unavailable> {
    not_root()?;
    let pkexec = system_tool("pkexec").ok_or(Unavailable::NoPrompt)?;
    // 2 refuses every program in a memory file. A kernel without the setting
    // has no such file.
    let forbidden = std::fs::read_to_string("/proc/sys/vm/memfd_noexec");
    if forbidden.is_ok_and(|value| value.trim() == "2") {
        return Err(Unavailable::MemoryProgramsForbidden);
    }
    let helper = bundled_helper().ok().filter(|path| path.is_file());
    Ok((pkexec, helper.ok_or(Unavailable::NoHelper)?))
}

/// Start a sealed copy of `helper`, through `pkexec` if one is given. Tests give
/// none, and the copy runs with their own rights.
fn start_with(pkexec: Option<&Path>, helper: &[u8], argument: &str) -> Result<Channel, StartError> {
    check_argument(argument)?;
    // Held open until the helper runs: the path below leads to it.
    let program = sealed(helper)?;
    let path = format!("/proc/{}/fd/{}", std::process::id(), program.as_raw_fd());
    let mut command = match pkexec {
        Some(pkexec) => {
            let mut command = Command::new(pkexec);
            // Without it pkexec asks on the terminal the app was started from,
            // where nobody waits for the question.
            command.arg("--disable-internal-agent").arg(&path);
            command
        }
        None => Command::new(&path),
    };
    // Every descriptor of this process is close-on-exec, the pipe ends and the
    // memory file included, so no other child gets them.
    let mut child = command
        .arg(argument)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (Some(stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(StartError::Failed("a stream is missing".to_owned()));
    };
    let mut channel = unix_channel::channel(stdout.into(), stdin.into())?;
    if !unix_channel::greeted(&mut channel) {
        drop(channel);
        let mut said = String::new();
        // The exit code says what happened, with or without this.
        let _ = stderr.read_to_string(&mut said);
        let status = child.wait()?;
        return Err(outcome::from_pkexec(status.code(), &said));
    }
    // Collects the helper when it ends, which the app does not wait for. Its
    // error stream is kept open until then, as writing to a closed one panics.
    std::thread::spawn(move || {
        let _ = io::copy(&mut stderr, &mut io::sink());
        let _ = child.wait();
    });
    Ok(channel)
}

/// `content` in a memory file that can be run and no longer changed.
fn sealed(content: &[u8]) -> Result<File, StartError> {
    let create = |flags| {
        // SAFETY: the name is NUL terminated; the result is checked.
        let fd = unsafe { libc::memfd_create(c"knockknock-helper".as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned this new descriptor, and only this owns it.
        Ok(unsafe { File::from_raw_fd(fd) })
    };
    let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    let mut file = match create(flags | MFD_EXEC) {
        // An older kernel refuses the flag it does not know; there every memory
        // file can be run.
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => create(flags),
        created => created,
    }
    .map_err(|error| match error.raw_os_error() {
        // What `vm.memfd_noexec=2` answers.
        Some(libc::EACCES) => StartError::Unavailable(Unavailable::MemoryProgramsForbidden),
        _ => error.into(),
    })?;
    file.write_all(content)?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: the descriptor is open; the call takes no pointers.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use knockknock_engine::elevated::GREETING;

    use super::*;

    const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    /// A stand-in for the helper: it greets, then sends back what it gets.
    fn echo() -> Vec<u8> {
        let greeting = std::str::from_utf8(GREETING).unwrap().trim_end();
        format!("#!/bin/sh\nprintf '{greeting}\\n'\nexec /bin/cat\n").into_bytes()
    }

    #[test]
    fn a_sealed_copy_runs_and_is_the_channel() {
        let mut channel = start_with(None, &echo(), HASH).unwrap();
        channel.writer.write_all(b"request").unwrap();
        let mut answer = [0; 7];
        channel.reader.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"request");
    }

    #[test]
    fn the_copy_cannot_be_changed_or_opened_to_change_it() {
        let mut file = sealed(b"program").unwrap();
        for result in [file.write_all(b"other"), file.set_len(0), file.set_len(100)] {
            assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::EPERM));
        }
        // The seals can no longer be changed either.
        // SAFETY: the descriptor is open; the call takes no pointers.
        let added = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_WRITE) };
        assert_eq!(added, -1);
        // The path pkexec gets leads to the same file, which stays sealed.
        let path = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
        assert_eq!(std::fs::read(&path).unwrap(), b"program");
        assert!(std::fs::write(&path, b"other").is_err());
    }

    #[test]
    fn a_program_that_ends_without_greeting_is_a_failure_with_what_it_said() {
        let helper = b"#!/bin/sh\necho broken >&2\nexit 3\n";
        let Err(StartError::Failed(detail)) = start_with(None, helper, HASH) else {
            panic!("it started");
        };
        assert!(
            detail.contains('3') && detail.contains("broken"),
            "{detail}"
        );
        // The dismissed dialog of pkexec.
        let helper = b"#!/bin/sh\nexit 126\n";
        assert!(matches!(
            start_with(None, helper, HASH),
            Err(StartError::Declined)
        ));
    }

    /// The real prompt, so only where a rule answers it: CI, on a runner that
    /// is thrown away. `KNOCKKNOCK_PKEXEC_TEST` names a root-owned file.
    #[test]
    #[ignore = "opens the administrator prompt"]
    fn pkexec_starts_the_helper_which_deletes_a_root_owned_file() {
        use knockknock_engine::elevated::{
            identify, HelperItem, HelperRequest, HelperSession, Prepared,
        };
        use knockknock_engine::shredder::cancel::CancellationToken;
        use knockknock_engine::shredder::journal::JournalStore;
        use knockknock_engine::shredder::progress::NoopProgressReporter;
        use knockknock_engine::shredder::types::{DeletionPolicy, RootStatus};

        let file = PathBuf::from(std::env::var_os("KNOCKKNOCK_PKEXEC_TEST").unwrap());
        let (kind, identity) = identify(&file).unwrap();
        let prepared = Prepared::new(HelperRequest {
            policy: DeletionPolicy::default(),
            items: vec![HelperItem {
                target_id: "file".into(),
                path: file.clone(),
                kind,
                identity,
            }],
            homes: Vec::new(),
            folders: Vec::new(),
        })
        .unwrap();
        let channel = Linux.start(&prepared.argument()).unwrap();
        let journal = tempfile::tempdir().unwrap();
        let mut session = HelperSession::connect(prepared, channel.reader, channel.writer);
        let result = session.delete_files(
            &JournalStore::at(journal.path().join("journal.json")),
            &NoopProgressReporter,
            &CancellationToken::new(),
        );
        assert!(
            result.roots[0].status <= RootStatus::MayBeRecoverable,
            "{result:?}"
        );
        assert!(!file.exists());
    }
}
