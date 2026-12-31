//! macOS: one authorization, and with it a copy of the helper that only root can
//! change.
//!
//! `AuthorizationExecuteWithPrivileges` is deprecated. The supported ways need a
//! paid signature and a resident tool, which this app does not install. It is
//! looked up when needed, so a system without it says so instead of not starting
//! the app.
//!
//! The app's own files can be written by their user, so the helper in the app is
//! not started: root copies it to a new folder, the copy is compared with what
//! the app holds, and only the copy runs. It is removed as soon as it runs.

use std::ffi::{c_void, CStr, CString};
use std::fs::File;
use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::ptr::{null, null_mut};

use sha2::{Digest as _, Sha256};

use super::root_copy::{check_copy, check_folder, Found};
use super::{
    bundled_helper, check_argument, not_root, outcome, random_name, unix_channel, Channel,
    StartError, Starter, Unavailable, HELPER_PROGRAM,
};

// The values of `Authorization.h`.
const SUCCESS: i32 = 0;
const INTERACTION_ALLOWED: u32 = 1 << 0;
const EXTEND_RIGHTS: u32 = 1 << 1;
const DESTROY_RIGHTS: u32 = 1 << 3;
const PRE_AUTHORIZE: u32 = 1 << 4;
/// `kAuthorizationRightExecute`, the right the tool that starts programs asks.
const EXECUTE: &CStr = c"system.privilege.admin";

#[repr(C)]
struct Item {
    name: *const c_char,
    value_length: usize,
    value: *mut c_void,
    flags: u32,
}

#[repr(C)]
struct Rights {
    count: u32,
    items: *mut Item,
}

type Reference = *mut c_void;

type Execute = unsafe extern "C" fn(
    Reference,
    *const c_char,
    u32,
    *const *mut c_char,
    *mut *mut libc::FILE,
) -> i32;

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn AuthorizationCreate(
        rights: *const Rights,
        environment: *const Rights,
        flags: u32,
        authorization: *mut Reference,
    ) -> i32;
    fn AuthorizationCopyRights(
        authorization: Reference,
        rights: *const Rights,
        environment: *const Rights,
        flags: u32,
        authorized: *mut *mut Rights,
    ) -> i32;
    fn AuthorizationFree(authorization: Reference, flags: u32) -> i32;
}

pub(super) struct MacOs;

impl Starter for MacOs {
    fn availability(&self) -> Result<(), Unavailable> {
        not_root()?;
        execute().ok_or(Unavailable::NoPrompt)?;
        if !bundled_helper().is_ok_and(|path| path.is_file()) {
            return Err(Unavailable::NoHelper);
        }
        Ok(())
    }

    fn start(&self, argument: &str) -> Result<Channel, StartError> {
        self.availability().map_err(StartError::Unavailable)?;
        check_argument(argument)?;
        let bundled = bundled_helper()?;
        let hash: [u8; 32] = Sha256::digest(std::fs::read(&bundled)?).into();
        let folder = format!("/private/var/run/knockknock-{}", random_name()?);
        let copy = format!("{folder}/{HELPER_PROGRAM}");
        // The one prompt. Dropped on every way out, which takes the right back.
        let authorization = Authorization::ask()?;
        let started = install(&authorization, &bundled, &folder, &copy, &hash)
            .and_then(|()| launch(&authorization, &copy, argument));
        // Now and not at the end of the helper: it runs without its file, and
        // the right may have expired by then, so that removing would ask again.
        remove(&authorization, &folder);
        started
    }
}

/// The function that starts a program with rights, if this system has it.
fn execute() -> Option<Execute> {
    // SAFETY: the name is NUL terminated. The Security framework is linked, so
    // the search of everything loaded covers it.
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"AuthorizationExecuteWithPrivileges".as_ptr(),
        )
    };
    // SAFETY: a symbol of this name has the signature `Execute` describes, as
    // `Authorization.h` declares it.
    (!symbol.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Execute>(symbol) })
}

struct Authorization {
    reference: Reference,
    execute: Execute,
}

impl Authorization {
    /// Ask the user for the right to start programs.
    fn ask() -> Result<Self, StartError> {
        let execute = execute().ok_or(StartError::Unavailable(Unavailable::NoPrompt))?;
        let mut reference = null_mut();
        // SAFETY: no rights and no environment are passed, and `reference` is
        // writable.
        let status = unsafe { AuthorizationCreate(null(), null(), 0, &mut reference) };
        if status != SUCCESS {
            return Err(outcome::from_authorization(status));
        }
        let authorization = Self { reference, execute };
        authorization.obtain(INTERACTION_ALLOWED | EXTEND_RIGHTS | PRE_AUTHORIZE)?;
        Ok(authorization)
    }

    fn obtain(&self, flags: u32) -> Result<(), StartError> {
        let mut item = Item {
            name: EXECUTE.as_ptr(),
            value_length: 0,
            value: null_mut(),
            flags: 0,
        };
        let rights = Rights {
            count: 1,
            items: &mut item,
        };
        // SAFETY: the reference is live, `rights` holds one item that outlives
        // the call, and no granted rights are asked back.
        let status =
            unsafe { AuthorizationCopyRights(self.reference, &rights, null(), flags, null_mut()) };
        match status {
            SUCCESS => Ok(()),
            status => Err(outcome::from_authorization(status)),
        }
    }

    /// Start `program` with rights and `arguments`. Its standard input and
    /// output are the socket returned, and its process id is returned if it can
    /// be told apart from other children.
    fn start(
        &self,
        program: &str,
        arguments: &[&[u8]],
    ) -> Result<(OwnedFd, Option<libc::pid_t>), StartError> {
        // The tool that starts the program may ask the user again. Checking
        // first without a dialog keeps that from happening.
        self.obtain(EXTEND_RIGHTS)
            .map_err(|_| StartError::Failed("the authorization has expired".to_owned()))?;
        let text = |bytes: &[u8]| {
            CString::new(bytes).map_err(|_| StartError::Failed("a NUL in a path".to_owned()))
        };
        let program = text(program.as_bytes())?;
        let arguments = arguments
            .iter()
            .map(|argument| text(argument))
            .collect::<Result<Vec<_>, _>>()?;
        let mut pointers: Vec<*mut c_char> = arguments
            .iter()
            .map(|argument| argument.as_ptr().cast_mut())
            .collect();
        pointers.push(null_mut());
        let mut pipe: *mut libc::FILE = null_mut();
        let before = children();
        // SAFETY: the reference is live, the program and every argument are NUL
        // terminated and outlive the call, the list ends with a null pointer and
        // is not written to, and `pipe` is writable. No flags are defined.
        let status = unsafe {
            (self.execute)(
                self.reference,
                program.as_ptr(),
                0,
                pointers.as_ptr(),
                &mut pipe,
            )
        };
        if status != SUCCESS {
            return Err(outcome::from_authorization(status));
        }
        let started = only_new(&before, &children());
        if pipe.is_null() {
            return Err(StartError::Failed("no pipe to the program".to_owned()));
        }
        // SAFETY: the call returned this open stream. Its descriptor is copied
        // close-on-exec while the stream is open, then the stream is closed
        // once and not used again.
        let socket = unsafe {
            let copy = std::os::fd::BorrowedFd::borrow_raw(libc::fileno(pipe)).try_clone_to_owned();
            libc::fclose(pipe);
            copy?
        };
        Ok((socket, started))
    }

    /// Run a command of the system to its end. It reports no exit code, so the
    /// caller looks at what it did.
    fn run(&self, program: &str, arguments: &[&[u8]]) -> Result<(), StartError> {
        let (socket, pid) = self.start(program, arguments)?;
        // The socket closes when the command ends.
        io::copy(&mut File::from(socket), &mut io::sink())?;
        if let Some(pid) = pid {
            reap(pid);
        }
        Ok(())
    }
}

impl Drop for Authorization {
    fn drop(&mut self) {
        // SAFETY: made by AuthorizationCreate and freed only here.
        unsafe { AuthorizationFree(self.reference, DESTROY_RIGHTS) };
    }
}

/// The children of this process. A started program is this process's child, and
/// the function that starts it does not say which.
fn children() -> Vec<libc::pid_t> {
    // Far more than the app ever has at once. With more, the new one may be
    // missed, and then it is not collected.
    let mut pids = vec![0 as libc::pid_t; 256];
    let bytes = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
    // SAFETY: the buffer is writable for the size passed with it.
    unsafe { libc::proc_listchildpids(libc::getpid(), pids.as_mut_ptr().cast(), bytes) };
    pids.retain(|&pid| pid > 0);
    pids
}

/// The one child that was not there before, if there is exactly one: collecting
/// another would take its result from whoever waits for it.
fn only_new(before: &[libc::pid_t], after: &[libc::pid_t]) -> Option<libc::pid_t> {
    let mut new = after.iter().filter(|pid| !before.contains(pid));
    match (new.next(), new.next()) {
        (Some(&pid), None) => Some(pid),
        _ => None,
    }
}

fn reap(pid: libc::pid_t) {
    let mut status = 0;
    // SAFETY: `status` is writable. A process that is not a child is an error,
    // which changes nothing.
    while unsafe { libc::waitpid(pid, &mut status, 0) } < 0
        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
    {}
}

/// What is at `path` itself, as the checks want it.
fn found(metadata: &std::fs::Metadata) -> Found {
    Found {
        uid: metadata.uid(),
        mode: metadata.mode(),
        links: metadata.nlink(),
    }
}

/// Make the root-owned copy and make sure that it is what was meant.
fn install(
    authorization: &Authorization,
    bundled: &Path,
    folder: &str,
    copy: &str,
    hash: &[u8; 32],
) -> Result<(), StartError> {
    let refused = |what: &str, why: &str| StartError::Failed(format!("the {what}: {why}"));
    // Root would copy a whole folder put in its place while the prompt was open.
    if !std::fs::symlink_metadata(bundled)?.is_file() {
        return Err(refused("helper of this app", "it is not a file"));
    }
    authorization.run("/bin/mkdir", &[b"-m", b"755", folder.as_bytes()])?;
    let made = std::fs::symlink_metadata(folder)?;
    check_folder(found(&made)).map_err(|why| refused("folder", why))?;
    // `-RP` copies a link as a link, which the check refuses: whoever can write
    // the app cannot have root copy a file it may not read. `-X` leaves out
    // attributes such as the download mark.
    authorization.run(
        "/bin/cp",
        &[
            b"-X",
            b"-R",
            b"-P",
            bundled.as_os_str().as_bytes(),
            copy.as_bytes(),
        ],
    )?;
    let mut file = File::options()
        .read(true)
        // Opening a FIFO, which `cp` copies as one, would otherwise wait for ever.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(copy)?;
    let metadata = file.metadata()?;
    let mut content = Vec::new();
    if metadata.is_file() {
        file.read_to_end(&mut content)?;
    }
    check_copy(found(&metadata), &content, hash).map_err(|why| refused("copy", why))
}

/// Start the copy and wait until it says that it runs.
fn launch(
    authorization: &Authorization,
    copy: &str,
    argument: &str,
) -> Result<Channel, StartError> {
    let (socket, pid) = authorization.start(copy, &[argument.as_bytes()])?;
    let to_helper = socket.as_fd().try_clone_to_owned()?;
    let mut channel = unix_channel::channel(socket, to_helper);
    if let Some(pid) = pid {
        // Collects the helper when it ends, which the app does not wait for.
        std::thread::spawn(move || reap(pid));
    }
    if unix_channel::greeted(&mut channel) {
        Ok(channel)
    } else {
        Err(StartError::Failed("the helper did not run".to_owned()))
    }
}

/// Remove the folder with the copy, whether or not they were made. Its random
/// name was made for this start and only root can put anything into it. `-R`
/// takes also what is not the expected single file, and follows no link.
fn remove(authorization: &Authorization, folder: &str) {
    let gone = || {
        std::fs::symlink_metadata(folder)
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    if gone() {
        return;
    }
    let ran = authorization.run("/bin/rm", &[b"-R", b"-f", folder.as_bytes()]);
    if !gone() {
        // Left behind until the next start of the computer, which empties the
        // folder around it.
        eprintln!("could not remove {folder}: {ran:?}");
    }
}
