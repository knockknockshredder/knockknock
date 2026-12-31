//! The administrator prompt of Windows.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TokenElevationType, TokenElevationTypeLimited,
    TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_INFORMATION_CLASS, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::{RestartError, System, Unavailable};

pub(super) struct Windows;

static PROGRAM: OnceLock<io::Result<(File, PathBuf)>> = OnceLock::new();

/// Keeps the file of this program open until the process ends. Windows lets any
/// program of the user rename a running one, and the administrator prompt would
/// then start whatever took its place. While this is open nothing can write,
/// rename or remove it, nor rename a folder above it. The path is the one the
/// system has for the running file: the one it was started with can lead through
/// a junction, which another program could point elsewhere.
pub(crate) fn hold_program() {
    PROGRAM.get_or_init(|| {
        let program = own_image()?;
        Ok((hold(&program)?, program))
    });
}

/// The program file of this process.
pub(crate) fn own_image() -> io::Result<PathBuf> {
    // SAFETY: the pseudo handle of this process is always valid.
    image(unsafe { GetCurrentProcess() })
}

/// The program file of a process, as the system has it.
pub(crate) fn image(process: HANDLE) -> io::Result<PathBuf> {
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

pub(super) fn hold(program: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(program)
}

/// Whether this process has administrator rights; `None` if that cannot be read.
pub(crate) fn elevated() -> Option<bool> {
    token_value::<TOKEN_ELEVATION>(TokenElevation).map(|token| token.TokenIsElevated != 0)
}

impl System for Windows {
    fn may_restart(&self) -> Result<(), Unavailable> {
        may_restart(
            elevated(),
            token_value::<TOKEN_ELEVATION_TYPE>(TokenElevationType),
            administrator_protection(),
        )
    }

    /// The program is passed as its own string, never as part of a command
    /// line, so no character in its path needs quoting.
    fn run_as_admin(&self, program: &Path, argument: &str) -> Result<(), RestartError> {
        if held_program() != Some(program) {
            return Err(RestartError::Failed(
                "the program file is not protected against replacement".to_owned(),
            ));
        }
        // NOASYNC: the calling thread may end right after. NO_UI: a failure is
        // reported by the app, not by a system dialog.
        let mask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        match run_as(program, argument, mask, SW_SHOWNORMAL) {
            Ok(_) => Ok(()),
            Err(ERROR_CANCELLED) => Err(RestartError::Declined),
            Err(error) => Err(RestartError::Failed(format!("error {error}"))),
        }
    }
}

/// `program` through the administrator prompt. Returns the process handle, null
/// unless `mask` asks for it, or the Windows error number if nothing started.
/// `parameters` is one command line: pass only what needs no quoting.
pub(crate) fn run_as(
    program: &Path,
    parameters: &str,
    mask: u32,
    show: i32,
) -> Result<HANDLE, u32> {
    let verb = wide("runas".as_ref());
    let file = wide(program.as_os_str());
    let parameters = wide(parameters.as_ref());
    // Not the current folder of this copy, which can be anywhere. The program's
    // own folder is searched for its libraries anyway.
    let directory = wide(program.parent().unwrap_or(program).as_os_str());

    // SAFETY: COM is initialized for this thread as ShellExecuteExW asks, and
    // released below only if this call initialized it.
    let com = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: SHELLEXECUTEINFOW is plain data for which all zeroes is valid.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = mask;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.lpDirectory = directory.as_ptr();
    info.nShow = show;

    // SAFETY: every string is NUL terminated and outlives the call. A process
    // handle that was asked for belongs to the caller.
    let answer = unsafe {
        if ShellExecuteExW(&mut info) != 0 {
            Ok(info.hProcess)
        } else {
            Err(GetLastError())
        }
    };
    if com >= 0 {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    answer
}

/// The program file, if [`hold_program`] holds it.
pub(crate) fn held_program() -> Option<&'static Path> {
    let (_, program) = PROGRAM.get()?.as_ref().ok()?;
    Some(program)
}

/// The prompt elevates this same user only from the limited half of an
/// administrator's token. A standard user has to give another account's
/// password, and under Administrator protection Windows elevates into a hidden
/// account of its own. What cannot be read is not offered.
pub(super) fn may_restart(
    elevated: Option<bool>,
    kind: Option<TOKEN_ELEVATION_TYPE>,
    administrator_protection: Option<bool>,
) -> Result<(), Unavailable> {
    if elevated == Some(true) {
        return Err(Unavailable::AlreadyElevated);
    }
    match (elevated, kind, administrator_protection) {
        (Some(_), Some(kind), Some(false)) if kind == TokenElevationTypeLimited => Ok(()),
        (Some(_), Some(_), Some(_)) => Err(Unavailable::OtherAccount),
        _ => Err(Unavailable::AccountUnreadable),
    }
}

/// Whether Administrator protection is on; `None` if that cannot be read.
fn administrator_protection() -> Option<bool> {
    let key = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System".as_ref());
    let name = wide("TypeOfAdminApprovalMode".as_ref());
    let mut mode = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: both strings are NUL terminated, `mode` is writable for `size`,
    // and only a DWORD is accepted into it.
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut mode).cast(),
            &mut size,
        )
    };
    match read {
        // 2 is "Admin Approval Mode with Administrator protection".
        ERROR_SUCCESS => Some(mode == 2),
        // Not configured: Windows without the feature.
        ERROR_FILE_NOT_FOUND => Some(false),
        _ => None,
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// One fixed-size fact of this process's token. `T` must be the plain data type
/// that `class` returns.
fn token_value<T: Default>(class: TOKEN_INFORMATION_CLASS) -> Option<T> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process is always valid, and `token` is
    // writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut value = T::default();
    let size = std::mem::size_of::<T>() as u32;
    let mut written = 0;
    // SAFETY: the buffer is writable for the size passed with it, and the
    // callers pass the type that their class returns.
    let read =
        unsafe { GetTokenInformation(token, class, (&raw mut value).cast(), size, &mut written) };
    // SAFETY: opened above and closed exactly once.
    unsafe { CloseHandle(token) };
    (read != 0).then_some(value)
}
