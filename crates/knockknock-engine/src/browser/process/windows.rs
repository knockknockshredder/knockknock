// crates/knockknock-engine/src/browser/process/windows.rs

//! An open process handle stays with its process and keeps the PID from being
//! reused, so windows and terminations are matched against held handles.

use super::{is_installed_in, Instance};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{
    LocalFree, BOOL, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, TRUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};

pub(super) struct Process {
    handle: OwnedHandle,
}

/// The file names inside the installations, in lower case: a process of one of
/// them has one of these names. `None` if they cannot all be listed, so that
/// no process is skipped.
pub(super) struct Filter(Option<HashSet<OsString>>);

impl Filter {
    pub(super) fn of(directories: &[PathBuf]) -> Self {
        let mut names = HashSet::new();
        let listed = directories
            .iter()
            .all(|directory| add_file_names(directory, &mut names).is_ok());
        Self(listed.then_some(names))
    }

    /// An unreadable (empty) name is never ruled out.
    fn admits(&self, name: &OsStr) -> bool {
        name.is_empty()
            || self
                .0
                .as_ref()
                .is_none_or(|names| names.contains(&name.to_ascii_lowercase()))
    }
}

/// Links are not followed: a running program is reported by its own path.
fn add_file_names(directory: &Path, names: &mut HashSet<OsString>) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            add_file_names(&entry.path(), names)?;
        } else {
            names.insert(entry.file_name().to_ascii_lowercase());
        }
    }
    Ok(())
}

fn owned(handle: HANDLE) -> Option<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: the caller passes a handle it was just given and nothing else owns.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The user a process runs as: a `TOKEN_USER` followed by the SID it points to.
fn user(process: HANDLE) -> Option<Vec<u64>> {
    let mut token = std::ptr::null_mut();
    // SAFETY: `process` is a live handle and `token` receives the result.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = owned(token)?;
    let mut length = 0;
    // SAFETY: a null buffer of length zero asks for the needed length.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut length,
        )
    };
    // `u64` elements give the alignment `TOKEN_USER` needs.
    let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `length` bytes long.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    };
    (read != 0 && !buffer.is_empty()).then_some(buffer)
}

/// The current user's SID as text, as the Recycle Bin names its folders.
pub(crate) fn current_user_sid() -> Option<String> {
    // SAFETY: the pseudo handle of the current process is always valid.
    let buffer = user(unsafe { GetCurrentProcess() })?;
    // SAFETY: `user` returns a buffer that starts with a `TOKEN_USER` whose
    // SID points into it.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is valid while `buffer` lives; `text` receives an
    // allocated NUL-terminated string.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return None;
    }
    let mut length = 0;
    // SAFETY: the string is NUL-terminated.
    while unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: the first `length` units are initialized.
    let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    // SAFETY: the string was allocated by the call above and is freed once.
    unsafe { LocalFree(text.cast()) };
    Some(name)
}

fn same_user(first: &[u64], second: &[u64]) -> bool {
    // SAFETY: both buffers were filled by `user`, so each starts with a
    // `TOKEN_USER` whose SID points into the same, still borrowed, buffer.
    unsafe {
        let first = &*first.as_ptr().cast::<TOKEN_USER>();
        let second = &*second.as_ptr().cast::<TOKEN_USER>();
        EqualSid(first.User.Sid, second.User.Sid) != 0
    }
}

fn executable(process: HANDLE) -> Option<PathBuf> {
    // The longest path Windows supports, in UTF-16 units.
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    // SAFETY: the pointer and length describe `buffer`.
    let read = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    (read != 0).then(|| std::ffi::OsString::from_wide(&buffer[..length as usize]).into())
}

fn start_time(process: HANDLE) -> Option<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: all four pointers are valid for writes.
    let read =
        unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    (read != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn is_alive(process: &Process) -> bool {
    // SAFETY: the handle is owned and was opened with `PROCESS_SYNCHRONIZE`.
    unsafe { WaitForSingleObject(process.handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

/// Every process with its executable's file name, which needs no handle.
fn listed() -> Option<Vec<(u32, OsString)>> {
    // SAFETY: takes no pointers.
    let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    // SAFETY: `PROCESSENTRY32W` is plain data, so all zeroes is a valid value.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut listed = Vec::new();
    // SAFETY: the snapshot is open and `entry` has its size set.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        let name = &entry.szExeFile;
        let length = name
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(name.len());
        listed.push((entry.th32ProcessID, OsString::from_wide(&name[..length])));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    Some(listed)
}

/// Opens what `filter` does not rule out by name; without one, everything.
fn open_admitted<'a, T>(
    listed: Vec<(u32, OsString)>,
    filter: Option<&'a Filter>,
    mut open: impl FnMut(u32) -> Option<T> + 'a,
) -> impl Iterator<Item = (u32, T)> + 'a {
    listed
        .into_iter()
        .filter(move |(_, name)| filter.is_none_or(|filter| filter.admits(name)))
        .filter_map(move |(pid, _)| Some((pid, open(pid)?)))
}

pub(super) fn scan(
    directories: &[PathBuf],
    processes: &mut HashMap<Instance, Process>,
    filter: Option<&Filter>,
) -> Option<Vec<Instance>> {
    // SAFETY: the pseudo handle of this process needs no closing.
    let current_user = user(unsafe { GetCurrentProcess() })?;
    let mut running = Vec::new();
    // Processes of other accounts mostly refuse to be opened.
    let opened = open_admitted(listed()?, filter, |pid| {
        // SAFETY: takes no pointers.
        owned(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        })
    });
    for (pid, handle) in opened {
        let raw = handle.as_raw_handle();
        if !executable(raw).is_some_and(|path| is_installed_in(&path, directories)) {
            continue;
        }
        if !user(raw).is_some_and(|owner| same_user(&owner, &current_user)) {
            continue;
        }
        let Some(start) = start_time(raw) else {
            continue;
        };
        let process = Process { handle };
        if !is_alive(&process) {
            continue;
        }
        processes.entry((pid, start)).or_insert(process);
        running.push((pid, start));
    }
    Some(running)
}

struct Closing {
    pids: Vec<u32>,
    asked: Vec<u32>,
}

unsafe extern "system" fn close_window(window: HWND, closing: LPARAM) -> BOOL {
    // SAFETY: `quit` passes a pointer to a `Closing` that outlives the call to
    // `EnumWindows` and is not touched elsewhere while it runs.
    let closing = unsafe { &mut *(closing as *mut Closing) };
    let mut pid = 0;
    // SAFETY: `pid` is valid for writes. Hidden windows are not the ones a user
    // closes; a background process without a visible window is ended later.
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
        if closing.pids.contains(&pid)
            && IsWindowVisible(window) != 0
            && PostMessageW(window, WM_CLOSE, 0, 0) != 0
        {
            closing.asked.push(pid);
        }
    }
    TRUE
}

/// `WM_CLOSE` to the visible top-level windows. A process that has none yet is
/// not counted as asked.
pub(super) fn quit(
    processes: &HashMap<Instance, Process>,
    _running: &[Instance],
    unasked: &[Instance],
) -> Vec<Instance> {
    let alive: Vec<Instance> = unasked
        .iter()
        .filter(|instance| processes.get(instance).is_some_and(is_alive))
        .copied()
        .collect();
    let mut closing = Closing {
        pids: alive.iter().map(|(pid, _)| *pid).collect(),
        asked: Vec::new(),
    };
    // SAFETY: the callback only uses `closing`, which lives past the call. A
    // failure leaves the processes to be ended after the wait.
    unsafe {
        EnumWindows(
            Some(close_window),
            std::ptr::from_mut(&mut closing) as LPARAM,
        )
    };
    alive
        .into_iter()
        .filter(|(pid, _)| closing.asked.contains(pid))
        .collect()
}

pub(super) fn force(processes: &HashMap<Instance, Process>, running: &[Instance]) {
    for instance in running {
        let Some(process) = processes.get(instance) else {
            continue;
        };
        // The held handle keeps the PID from naming another process.
        // SAFETY: takes no pointers.
        let target = owned(unsafe { OpenProcess(PROCESS_TERMINATE, 0, instance.0) });
        if let Some(target) = target.filter(|_| is_alive(process)) {
            // SAFETY: the handle is open with terminate access. A survivor shows
            // up in the next scan and is reported.
            unsafe { TerminateProcess(target.as_raw_handle(), 1) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(filter: Option<&Filter>) -> Vec<u32> {
        let listed = [
            (1, "Chrome.exe"),
            (2, "notepad.exe"),
            (3, ""),
            (4, "helper.exe"),
        ]
        .map(|(pid, name)| (pid, OsString::from(name)));
        let mut opens = Vec::new();
        open_admitted(listed.to_vec(), filter, |pid| {
            opens.push(pid);
            None::<()>
        })
        .for_each(drop);
        opens
    }

    #[test]
    fn only_installed_and_unreadable_names_are_opened() {
        let installation = tempfile::tempdir().expect("temporary directory");
        std::fs::write(installation.path().join("chrome.exe"), b"").expect("write program");
        std::fs::create_dir(installation.path().join("150.0")).expect("create version folder");
        std::fs::write(installation.path().join("150.0/helper.exe"), b"").expect("write helper");
        let missing = installation.path().join("not-installed");

        let filter = Filter::of(&[installation.path().to_path_buf(), missing]);

        assert_eq!(opened(Some(&filter)), [1, 3, 4]);
        assert_eq!(opened(None), [1, 2, 3, 4]);
    }

    #[test]
    fn nothing_is_skipped_when_the_names_cannot_be_listed() {
        let installation = tempfile::tempdir().expect("temporary directory");
        // Listing a file as a directory fails.
        let file = installation.path().join("file");
        std::fs::write(&file, b"").expect("write file");

        assert_eq!(opened(Some(&Filter::of(&[file]))), [1, 2, 3, 4]);
    }
}
