//! Starts the one-time administrator helper with administrator rights and hands
//! back the channel to it, for `knockknock_engine::elevated::HelperSession`.
//! Nothing here decides what is deleted.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod outcome;
#[cfg(any(target_os = "macos", test))]
mod root_copy;
#[cfg(unix)]
mod unix_channel;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_helper;
#[cfg(windows)]
mod windows_pipe;

#[cfg(windows)]
pub(crate) use windows_helper::run_if_helper;

use std::io::{self, Read, Write};
use std::sync::Arc;

use super::elevation;

/// Why the helper cannot be started here, so that it is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// The rights or the account of this process: the reasons of the restart.
    Account(elevation::Unavailable),
    /// The system has no way to ask for administrator rights.
    NoPrompt,
    /// The helper program is missing, or the one that would be started could be
    /// replaced first.
    NoHelper,
    /// Linux with `vm.memfd_noexec=2`: the sealed copy of the helper could not
    /// be run.
    MemoryProgramsForbidden,
}

/// Nothing runs with rights after any of these, and nothing was deleted.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("the administrator prompt was declined")]
    Declined,
    #[error("not available: {0:?}")]
    Unavailable(Unavailable),
    /// Technical text, not interface copy.
    #[error("the administrator helper did not start: {0}")]
    Failed(String),
}

impl From<io::Error> for StartError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Ends the reads and writes of a [`Channel`] that wait for a helper which is
/// alive but says nothing. It does not end that process: dropping the reader and
/// the writer closes the channel, and the helper ends when it reads again.
#[derive(Clone)]
pub struct Closer(Arc<dyn Fn() + Send + Sync>);

impl Closer {
    pub fn new(close: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(close))
    }

    pub fn close(&self) {
        (self.0)();
    }
}

/// A running helper. Dropping the reader and the writer closes the channel.
///
/// A read waits as long as the helper takes: overwriting a large file has no
/// known duration. Stop is only passed on between two items, so whoever stops a
/// run must call [`Closer::close`] to give up on a helper that stays silent.
pub struct Channel {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub closer: Closer,
}

/// Where the helper comes from. Tests and the demo put a stand-in here.
pub trait Starter: Send + Sync {
    /// Whether to offer the helper. It opens no prompt.
    fn availability(&self) -> Result<(), Unavailable>;

    /// Ask the system once for administrator rights and start the helper for
    /// the request whose hash is `argument`, as `Prepared::argument` gives it.
    /// It blocks while the prompt is open: call it off the interface thread.
    fn start(&self, argument: &str) -> Result<Channel, StartError>;
}

/// The starter of this computer. Only the running app gets one that can open a
/// prompt, so call it from nowhere a test reaches.
pub fn system() -> Box<dyn Starter> {
    #[cfg(windows)]
    return Box::new(windows::Windows);
    #[cfg(target_os = "linux")]
    return Box::new(linux::Linux);
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacOs);
}

/// The only argument a helper takes from a user of this module. Checked before
/// anything is started, so that no other text reaches a command line.
fn check_argument(argument: &str) -> Result<(), StartError> {
    knockknock_engine::elevated::hash_argument(argument)
        .map(|_| ())
        .ok_or_else(|| StartError::Failed("the argument is not a request hash".to_owned()))
}

/// 128 random bits as 32 lower-case hexadecimal digits: a name nothing can
/// take in advance.
#[cfg(any(windows, target_os = "macos"))]
fn random_name() -> io::Result<String> {
    use rand::RngCore as _;

    let mut bytes = [0; 16];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(io::Error::other)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

/// An app that runs as root has no rights to ask for.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn not_root() -> Result<(), Unavailable> {
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return Err(Unavailable::Account(
            elevation::Unavailable::AlreadyElevated,
        ));
    }
    Ok(())
}

/// The helper program beside this one, where packaging puts it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn bundled_helper() -> io::Result<std::path::PathBuf> {
    Ok(std::env::current_exe()?.with_file_name(HELPER_PROGRAM))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const HELPER_PROGRAM: &str = "knockknock-helper";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_request_hash_is_taken_as_the_argument() {
        check_argument(&"0a".repeat(32)).unwrap();
        for wrong in ["", "0a", "--help", &"0A".repeat(32), &"0".repeat(65)] {
            assert!(
                matches!(check_argument(wrong), Err(StartError::Failed(_))),
                "{wrong}"
            );
        }
    }

    #[test]
    fn closing_is_passed_on_by_every_copy() {
        let closed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = closed.clone();
        let closer = Closer::new(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        closer.clone().close();
        closer.close();
        assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// The real prompt. CI answers it with a rule on a runner that is thrown
    /// away; a person can run it too. `KNOCKKNOCK_PROMPT_FILE` names a
    /// root-owned file that is to be deleted, and `knockknock-helper` has to be
    /// beside the test program.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "opens the administrator prompt"]
    fn the_prompt_starts_the_helper_which_deletes_a_root_owned_file() {
        use knockknock_engine::elevated::{
            identify, HelperItem, HelperRequest, HelperSession, Prepared,
        };
        use knockknock_engine::shredder::cancel::CancellationToken;
        use knockknock_engine::shredder::journal::JournalStore;
        use knockknock_engine::shredder::progress::NoopProgressReporter;
        use knockknock_engine::shredder::types::{DeletionPolicy, RootStatus};

        let file = std::env::var_os("KNOCKKNOCK_PROMPT_FILE").unwrap();
        let file = std::path::PathBuf::from(file);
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
        let channel = system().start(&prepared.argument()).unwrap();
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
