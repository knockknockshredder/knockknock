//! What this program does when it was started as the Windows helper: connect to
//! the app that started it, serve its one request, and end. No window, setting,
//! data folder or single-copy lock is touched.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::windows_pipe;
use crate::core::elevation;

/// Makes this program the helper. It grants nothing: without administrator
/// rights it is refused, and with them only a copy of this same program can give
/// it a request.
pub(super) const OPTION: &str = "--admin-helper";

/// The exit codes of the helper.
const SERVED: i32 = 0;
const FAILED: i32 = 1;
const REFUSED: i32 = 2;

/// The exit code, if `arguments` ask for the helper; `None` for any other start.
pub(crate) fn run_if_helper(mut arguments: impl Iterator<Item = OsString>) -> Option<i32> {
    if arguments.next()? != OPTION {
        return None;
    }
    let rest: Vec<OsString> = arguments.collect();
    Some(run(&rest, elevation::elevated()))
}

fn run(arguments: &[OsString], elevated: Option<bool>) -> i32 {
    let Some((hash, pipe)) = parse(arguments) else {
        eprintln!("usage: {OPTION} <SHA-256 of the request> <pipe name>");
        return REFUSED;
    };
    if elevated != Some(true) {
        eprintln!("the helper runs only with administrator rights");
        return REFUSED;
    }
    match own_image().and_then(|app| serve(pipe, &hash, &app)) {
        Ok(()) => SERVED,
        Err(error) => {
            eprintln!("{error}");
            FAILED
        }
    }
}

/// The request's hash and the pipe's name, only in the forms the app sends.
fn parse(arguments: &[OsString]) -> Option<([u8; 32], &str)> {
    let [hash, pipe] = arguments else {
        return None;
    };
    let hash = knockknock_engine::elevated::hash_argument(hash.to_str()?)?;
    let pipe = pipe.to_str()?;
    let digits = |byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    (pipe.len() == 32 && pipe.bytes().all(digits)).then_some((hash, pipe))
}

/// Serve the app at the other end of `pipe`, if its program file is `app`.
pub(super) fn serve(pipe: &str, hash: &[u8; 32], app: &Path) -> io::Result<()> {
    let channel = connect(pipe, app)?;
    let writer = channel.try_clone()?;
    knockknock_engine::elevated::serve(channel, writer, hash, None).map_err(io::Error::other)
}

/// Open the pipe and make sure who serves it.
fn connect(pipe: &str, app: &Path) -> io::Result<File> {
    let name = windows_pipe::path(pipe);
    // SAFETY: the name is NUL terminated; the result is checked. The flags let
    // the server learn who connected, but not act as this process.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned this new handle, and only this owns it.
    let channel = unsafe { File::from_raw_handle(handle) };
    let mut server = 0;
    // SAFETY: the handle is open and `server` is writable.
    if unsafe { GetNamedPipeServerProcessId(channel.as_raw_handle(), &mut server) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: takes no pointers; the result is checked.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, server) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned this new handle, and only this owns it.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    if image(process.as_raw_handle())? != app {
        return Err(io::Error::other("the pipe is served by another program"));
    }
    Ok(channel)
}

/// The program file of this process.
pub(super) fn own_image() -> io::Result<PathBuf> {
    // SAFETY: the pseudo handle of this process is always valid.
    image(unsafe { GetCurrentProcess() })
}

/// The program file of a process, as the system has it.
fn image(process: HANDLE) -> io::Result<PathBuf> {
    // The longest path Windows knows, in characters.
    let mut path = vec![0u16; 32_768];
    let mut length = path.len() as u32;
    // SAFETY: the buffer is writable for the length passed with it, and the
    // handle is open for querying.
    if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) } == 0 {
        return Err(io::Error::last_os_error());
    }
    path.truncate(length as usize);
    Ok(OsString::from_wide(&path).into())
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
