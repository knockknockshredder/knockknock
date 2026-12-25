// crates/knockknock-engine/src/browser/process/linux.rs

//! A pidfd is opened before a process is inspected and signals go through it,
//! so a signal can only reach the process that was inspected.

use super::{is_installed_in, Instance};
use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

pub(super) struct Process {
    pidfd: OwnedFd,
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

/// State, parent PID and start time from `/proc/<pid>/stat`.
fn stat(pid: i32) -> Option<(u8, u32, u64)> {
    let text = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The command name may hold spaces and brackets; fields follow the last one.
    let end = text.iter().rposition(|byte| *byte == b')')?;
    let mut fields = std::str::from_utf8(&text[end + 1..])
        .ok()?
        .split_ascii_whitespace();
    let state = *fields.next()?.as_bytes().first()?;
    let parent = fields.next()?.parse().ok()?;
    // Start time is field 22 of the file; field 4 was just read.
    let start = fields.nth(17)?.parse().ok()?;
    Some((state, parent, start))
}

pub(crate) fn holder(pid: i32) -> Holder {
    match stat(pid) {
        // A zombie has exited and holds no files.
        Some((b'Z', _, _)) => Holder::Gone,
        Some(_) => std::fs::read_link(format!("/proc/{pid}/exe"))
            .map_or(Holder::Unreadable, Holder::Executable),
        None if Pid::from_raw(pid).is_some_and(|pid| {
            rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH)
        }) =>
        {
            Holder::Gone
        }
        None => Holder::Unreadable,
    }
}

pub(super) fn scan(
    directories: &[PathBuf],
    processes: &mut HashMap<Instance, Process>,
    _filter: Option<&Filter>,
) -> Option<Vec<Instance>> {
    let user = rustix::process::geteuid().as_raw();
    let mut running = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()? {
        let name = entry.ok()?.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
            continue;
        };
        let Some(id) = Pid::from_raw(pid) else {
            continue;
        };
        // Exited processes and other users' processes fail one of these.
        let Ok(pidfd) = pidfd_open(id, PidfdFlags::empty()) else {
            continue;
        };
        let Ok(metadata) = std::fs::metadata(format!("/proc/{pid}")) else {
            continue;
        };
        if metadata.uid() != user {
            continue;
        }
        let Ok(executable) = std::fs::read_link(format!("/proc/{pid}/exe")) else {
            continue;
        };
        if !is_installed_in(&executable, directories) {
            continue;
        }
        let Some((state, parent, start)) = stat(pid) else {
            continue;
        };
        if state == b'Z' {
            continue;
        }
        let instance = (pid as u32, start);
        // The parent changes when the previous one exits.
        processes
            .entry(instance)
            .or_insert(Process { pidfd, parent })
            .parent = parent;
        running.push(instance);
    }
    Some(running)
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
            // A failure means it has exited or will be caught by the next scan.
            let _ = pidfd_send_signal(&process.pidfd, Signal::TERM);
            asked.push(*instance);
        }
    }
    asked
}

pub(super) fn force(processes: &HashMap<Instance, Process>, running: &[Instance]) {
    for process in running
        .iter()
        .filter_map(|instance| processes.get(instance))
    {
        // A survivor shows up in the next scan and is reported.
        let _ = pidfd_send_signal(&process.pidfd, Signal::KILL);
    }
}
