//! Starting something with the user's normal rights from a process that has
//! administrator rights: the desktop's own process becomes the parent, and
//! Windows gives a new process the rights of its parent.

use std::ffi::{c_void, OsString};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess,
    OpenProcessToken, UpdateProcThreadAttribute, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

/// Explorer hands a web address to the default browser.
pub(super) fn open_page(url: &str) -> io::Result<()> {
    if !url.starts_with("https://") || url.contains(['"', ' ']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    start(&windows_folder()?.join("explorer.exe"), url)
}

/// The desktop process of the user, which must not have administrator rights
/// itself: with UAC off there are no lower rights to go back to.
fn desktop() -> io::Result<(OwnedHandle, Environment)> {
    let mut id = 0;
    // SAFETY: a null window is answered with 0, which is checked.
    if unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut id) } == 0 {
        return Err(io::Error::other("no desktop is running"));
    }
    // SAFETY: takes no pointers; the result is checked.
    let process = owned(unsafe {
        OpenProcess(
            PROCESS_CREATE_PROCESS | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            id,
        )
    })?;
    let mut token = null_mut();
    // SAFETY: the process handle is open and `token` is writable.
    check(unsafe {
        OpenProcessToken(
            process.as_raw_handle(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        )
    })?;
    let token = owned(token)?;
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 1 };
    let mut returned = 0;
    // SAFETY: the output is the structure this class fills, with its own size.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    })?;
    if elevation.TokenIsElevated != 0 {
        return Err(io::Error::other("the desktop has administrator rights"));
    }
    let mut environment = null_mut();
    // SAFETY: the token is open for what the call asks, and the block it
    // returns belongs to this function.
    check(unsafe { CreateEnvironmentBlock(&mut environment, token.as_raw_handle(), 0) })?;
    Ok((process, Environment(environment)))
}

/// The variables of the desktop's user. Those of this process can hold what
/// only an administrator should see.
struct Environment(*mut c_void);

impl Drop for Environment {
    fn drop(&mut self) {
        // SAFETY: made by CreateEnvironmentBlock and freed only here.
        unsafe { DestroyEnvironmentBlock(self.0) };
    }
}

/// `argument` is put into the command line as it is.
fn start(program: &Path, argument: &str) -> io::Result<()> {
    let (desktop, environment) = desktop()?;
    // Not the current folder of this process, which can be anywhere.
    let folder = wide(&windows_folder()?);
    let parent = desktop.as_raw_handle();
    let mut size = 0;
    // SAFETY: with no list this only answers the size it needs.
    unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
    // Of a type that is aligned for the pointers inside.
    let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list = list.as_mut_ptr().cast();
    // SAFETY: the list has the size asked for above.
    check(unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) })?;

    let program_text = wide(program);
    let mut command = vec![u16::from(b'"')];
    command.extend(program.as_os_str().encode_wide());
    command.extend("\" ".encode_utf16());
    command.extend(argument.encode_utf16());
    command.push(0);
    // SAFETY: plain data for which all zeroes is valid.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = list;
    // SAFETY: as above.
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the list is initialized, and `parent`, the strings, the
    // environment and both structures outlive the calls. No handle is inherited.
    let result = unsafe {
        check(UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
            (&raw const parent).cast(),
            size_of_val(&parent),
            null_mut(),
            null(),
        ))
        .and_then(|()| {
            check(CreateProcessW(
                program_text.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                // A console program cannot share the console of this process.
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                environment.0,
                folder.as_ptr(),
                &startup.StartupInfo,
                &mut started,
            ))
        })
    };
    // SAFETY: initialized above and not used after this.
    unsafe { DeleteProcThreadAttributeList(list) };
    result?;
    // Closes both handles.
    owned(started.hThread)?;
    owned(started.hProcess)?;
    Ok(())
}

fn windows_folder() -> io::Result<PathBuf> {
    // The API asks for a buffer of MAX_PATH characters.
    let mut path = [0u16; 260];
    // SAFETY: the buffer is writable for the length passed.
    let length = unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) };
    match path.get(..length as usize) {
        Some(path) if length > 0 => Ok(OsString::from_wide(path).into()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn owned(handle: windows_sys::Win32::Foundation::HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call before returned this new handle, and only this owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_web_address_is_opened() {
        for url in ["file:///C:/x", "https://a b", "https://a\"b", "calc.exe"] {
            let error = open_page(url).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{url}");
        }
    }

    #[test]
    #[ignore = "needs the desktop of a signed-in user"]
    fn a_program_starts_as_a_child_of_the_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("rights.txt");
        let program = windows_folder().unwrap().join(r"System32\cmd.exe");
        let argument = format!(
            "/c %SystemRoot%\\System32\\whoami.exe /groups > \"{}\"",
            out.display()
        );
        start(&program, &argument).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !std::fs::read_to_string(&out).is_ok_and(|text| text.contains("S-1-16-")) {
            assert!(
                std::time::Instant::now() < end,
                "{:?}",
                std::fs::read(&out).map(|text| String::from_utf8_lossy(&text).into_owned())
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // S-1-16-8192 is the medium level of a normal program.
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("S-1-16-8192"), "{text}");
    }
}
