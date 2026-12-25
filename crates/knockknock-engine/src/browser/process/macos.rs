// crates/knockknock-engine/src/browser/process/macos.rs

//! macOS has no process handle to signal through, so PID, start time, owner and
//! executable are read again immediately before every signal.

use super::{is_installed_in, Instance};
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

pub(super) struct Process {
    parent: u32,
}

/// Listing costs little here, so no process is skipped by name.
pub(super) struct Filter;

impl Filter {
    pub(super) fn of(_directories: &[PathBuf]) -> Self {
        Self
    }
}

/// The process named in a lock file.
pub(crate) enum Holder {
    Gone,
    Executable(PathBuf),
    Unreadable,
}

fn info(pid: i32) -> Option<libc::proc_bsdinfo> {
    // SAFETY: `proc_bsdinfo` is plain data, so all zeroes is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, and `size` is its length.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            // Without this an exited, unreaped process is reported as missing.
            1,
            std::ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    (written == size).then_some(info)
}

/// In microseconds.
fn start_time(info: &libc::proc_bsdinfo) -> u64 {
    info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
}

fn executable(pid: i32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the pointer and length describe `buffer`.
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return None;
    }
    buffer.truncate(length as usize);
    Some(PathBuf::from(OsString::from_vec(buffer)))
}

pub(crate) fn holder(pid: i32) -> Holder {
    match info(pid) {
        // A zombie has exited and holds no files.
        Some(info) if info.pbi_status == libc::SZOMB => Holder::Gone,
        Some(_) => executable(pid).map_or(Holder::Unreadable, Holder::Executable),
        // SAFETY: signal 0 only asks whether the process exists.
        None if unsafe { libc::kill(pid, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) =>
        {
            Holder::Gone
        }
        None => Holder::Unreadable,
    }
}

fn pids() -> Option<Vec<i32>> {
    // SAFETY: a null buffer asks for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut capacity = usize::try_from(count).ok().filter(|count| *count > 0)?;
    loop {
        capacity *= 2;
        let mut pids = vec![0i32; capacity];
        let bytes = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).ok()?;
        // SAFETY: the pointer and length describe `pids`.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let count = usize::try_from(count).ok().filter(|count| *count > 0)?;
        // A full buffer may have been cut short.
        if count < capacity {
            pids.truncate(count);
            return Some(pids);
        }
    }
}

/// The current user's live process at `pid` inside `directories`.
fn inspect(pid: i32, directories: &[PathBuf]) -> Option<(Instance, u32)> {
    let info = info(pid)?;
    // SAFETY: `geteuid` cannot fail.
    if info.pbi_uid != unsafe { libc::geteuid() } || info.pbi_status == libc::SZOMB {
        return None;
    }
    if !is_installed_in(&executable(pid)?, directories) {
        return None;
    }
    Some(((pid as u32, start_time(&info)), info.pbi_ppid))
}

pub(super) fn scan(
    directories: &[PathBuf],
    processes: &mut HashMap<Instance, Process>,
    _filter: Option<&Filter>,
) -> Option<Vec<Instance>> {
    let mut running = Vec::new();
    for pid in pids()? {
        if let Some((instance, parent)) = inspect(pid, directories) {
            processes.insert(instance, Process { parent });
            running.push(instance);
        }
    }
    Some(running)
}

fn signal(instance: Instance, signal: libc::c_int) {
    let pid = instance.0 as i32;
    if info(pid).is_some_and(|info| start_time(&info) == instance.1) {
        // SAFETY: the PID was just confirmed to be the inspected process. A
        // failure means it has exited or the next scan reports it.
        unsafe { libc::kill(pid, signal) };
    }
}

/// `SIGTERM` to the processes whose parent is not part of the browser: the
/// main process shuts its children down itself.
pub(super) fn quit(
    processes: &HashMap<Instance, Process>,
    running: &[Instance],
    unasked: &[Instance],
) -> Vec<Instance> {
    let mut asked = Vec::new();
    for instance in unasked {
        let Some(process) = processes.get(instance) else {
            continue;
        };
        if !running.iter().any(|(pid, _)| *pid == process.parent) {
            signal(*instance, libc::SIGTERM);
            asked.push(*instance);
        }
    }
    asked
}

pub(super) fn force(_processes: &HashMap<Instance, Process>, running: &[Instance]) {
    for instance in running {
        signal(*instance, libc::SIGKILL);
    }
}
