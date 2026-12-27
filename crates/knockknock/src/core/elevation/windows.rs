//! The administrator prompt of Windows.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::{RestartError, System};

pub(super) struct Windows;

impl System for Windows {
    fn elevated(&self) -> Option<bool> {
        // An unreadable token counts as not elevated: the offer then only leads
        // to the prompt of the system.
        Some(token_is_elevated().unwrap_or(false))
    }

    /// The program is passed as its own string, never as part of a command
    /// line, so no character in its path needs quoting.
    fn run_as_admin(&self, program: &Path, argument: &str) -> Result<(), RestartError> {
        let verb = wide("runas".as_ref());
        let file = wide(program.as_os_str());
        let parameters = wide(argument.as_ref());
        // Not the current folder of this copy, which can be anywhere. The
        // program's own folder is searched for its libraries anyway.
        let directory = wide(program.parent().unwrap_or(program).as_os_str());

        // SAFETY: COM is initialized for this thread as ShellExecuteExW asks,
        // and released below only if this call initialized it.
        let com = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        // SAFETY: SHELLEXECUTEINFOW is plain data for which all zeroes is valid.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        // NOASYNC: the calling thread may end right after. NO_UI: a failure is
        // reported by the app, not by a system dialog.
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.lpDirectory = directory.as_ptr();
        info.nShow = SW_SHOWNORMAL;

        // SAFETY: every string is NUL terminated and outlives the call, and no
        // process handle is asked for.
        let answer = unsafe {
            if ShellExecuteExW(&mut info) != 0 {
                Ok(())
            } else {
                match GetLastError() {
                    ERROR_CANCELLED => Err(RestartError::Declined),
                    error => Err(RestartError::Failed(format!("error {error}"))),
                }
            }
        };
        if com >= 0 {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        answer
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn token_is_elevated() -> Option<bool> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process is always valid, and `token` is
    // writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
    let mut written = 0;
    // SAFETY: the buffer is writable for the size passed with it, and it has the
    // type that TokenElevation returns.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size,
            &mut written,
        )
    };
    // SAFETY: opened above and closed exactly once.
    unsafe { CloseHandle(token) };
    (read != 0).then_some(elevation.TokenIsElevated != 0)
}
