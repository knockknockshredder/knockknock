//! Runs one system tool with admin rights: by absolute path, without a shell
//! and with a cleared environment. KnockKnock's own executable is never
//! elevated, because the user can write to it.

use super::{trim, RunVolume};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(super) enum Elevated {
    Exited(i32),
    Declined,
    Failed(String),
}

pub(super) trait Runner {
    /// The command for one volume, after the checks that precede its prompt.
    fn prepare(&self, volume: &RunVolume) -> Result<(PathBuf, Vec<OsString>), String> {
        trim::prepare(volume)
    }

    fn elevate(&self, program: &Path, args: &[OsString]) -> Elevated;
}

pub(super) struct SystemRunner;

/// Looks a tool up in the system directories only, never through `PATH`.
#[cfg(target_os = "linux")]
pub(super) fn system_tool(name: &str) -> Option<PathBuf> {
    ["/usr/sbin", "/usr/bin", "/sbin", "/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|path| path.is_file())
}

#[cfg(windows)]
pub(super) fn system_directory() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buffer = [0u16; 261];
    // SAFETY: the buffer is writable for the length passed with it.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    let length = length as usize;
    (length > 0 && length < buffer.len())
        .then(|| PathBuf::from(OsString::from_wide(&buffer[..length])))
}

#[cfg(windows)]
pub(super) fn system_tool(name: &str) -> Option<PathBuf> {
    let path = system_directory()?.join(name);
    path.is_file().then_some(path)
}

#[cfg(target_os = "linux")]
impl Runner for SystemRunner {
    fn elevate(&self, program: &Path, args: &[OsString]) -> Elevated {
        let Some(pkexec) = system_tool("pkexec") else {
            return Elevated::Failed("pkexec is not installed".to_string());
        };
        let output = std::process::Command::new(pkexec)
            .arg(program)
            .args(args)
            .env_clear()
            .stdin(std::process::Stdio::null())
            .output();
        match output {
            Err(error) => Elevated::Failed(error.to_string()),
            Ok(output) => from_pkexec(output.status.code(), &output.stderr),
        }
    }
}

/// pkexec(1): 126 means the dialog was dismissed, 127 that authorization could
/// not be obtained. `fstrim`, the only program elevated here, uses neither.
#[cfg(target_os = "linux")]
pub(super) fn from_pkexec(code: Option<i32>, stderr: &[u8]) -> Elevated {
    let stderr = String::from_utf8_lossy(stderr).trim().to_string();
    match code {
        Some(126) => Elevated::Declined,
        Some(127) => Elevated::Failed(format!("not authorized: {stderr}")),
        Some(code) => Elevated::Exited(code),
        None => Elevated::Failed(format!("ended by a signal: {stderr}")),
    }
}

/// Starts the program through a UAC prompt. Arguments are joined into one
/// command line, so only arguments that need no quoting are accepted.
#[cfg(windows)]
impl Runner for SystemRunner {
    fn elevate(&self, program: &Path, args: &[OsString]) -> Elevated {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, ERROR_CANCELLED, WAIT_OBJECT_0,
        };
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, WaitForSingleObject, INFINITE,
        };
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

        let mut line = String::new();
        for arg in args {
            match arg.to_str() {
                Some(arg) if !arg.is_empty() && !arg.contains([' ', '\t', '"']) => {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(arg);
                }
                _ => return Elevated::Failed("argument needs quoting".to_string()),
            }
        }
        let Some(directory) = system_directory() else {
            return Elevated::Failed("no system directory".to_string());
        };
        let wide = |text: &std::ffi::OsStr| -> Vec<u16> {
            text.encode_wide().chain(std::iter::once(0)).collect()
        };
        let verb = wide("runas".as_ref());
        let file = wide(program.as_os_str());
        let parameters = wide(line.as_ref());
        // Starting in the system directory keeps the elevated process from
        // loading a library out of the current one.
        let directory = wide(directory.as_os_str());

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
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.lpDirectory = directory.as_ptr();
        info.nShow = SW_HIDE;

        // SAFETY: every string is NUL terminated and outlives the call. The
        // process handle is owned here and closed exactly once.
        let result = unsafe {
            if ShellExecuteExW(&mut info) == 0 {
                match GetLastError() {
                    ERROR_CANCELLED => Elevated::Declined,
                    error => Elevated::Failed(format!("could not start: error {error}")),
                }
            } else if info.hProcess.is_null() {
                Elevated::Failed("no process was started".to_string())
            } else {
                let mut code = 0u32;
                let ended = WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0
                    && GetExitCodeProcess(info.hProcess, &mut code) != 0;
                CloseHandle(info.hProcess);
                if ended {
                    Elevated::Exited(code as i32)
                } else {
                    Elevated::Failed("could not read the exit code".to_string())
                }
            }
        };
        if com >= 0 {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        result
    }
}
