//! Which volume a path was on, whether it can be trimmed, and the trim itself:
//! one elevated system tool per volume.

use super::{CleanupStatus, CleanupStepDto, RunVolume, Runner};
use crate::shredder::cancel::CancellationToken;
#[cfg(any(target_os = "linux", windows))]
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
pub(super) struct Mount {
    pub id: u64,
    pub device: String,
    pub point: PathBuf,
    pub source: PathBuf,
    pub read_only: bool,
}

/// Parses `/proc/self/mountinfo` (proc_pid_mountinfo(5)) as bytes: a mount
/// point need not be UTF-8, and a changed one would name another directory.
#[cfg(target_os = "linux")]
pub(super) fn parse_mounts(table: &[u8]) -> Vec<Mount> {
    fn unescape(field: &[u8]) -> PathBuf {
        use std::os::unix::ffi::OsStringExt;
        let mut out = Vec::with_capacity(field.len());
        let mut at = 0;
        while at < field.len() {
            let octal = (field[at] == b'\\')
                .then(|| field.get(at + 1..at + 4))
                .flatten()
                .and_then(|digits| std::str::from_utf8(digits).ok())
                .and_then(|digits| u8::from_str_radix(digits, 8).ok());
            match octal {
                Some(byte) => {
                    out.push(byte);
                    at += 4;
                }
                None => {
                    out.push(field[at]);
                    at += 1;
                }
            }
        }
        PathBuf::from(OsString::from_vec(out))
    }

    fn parse(line: &[u8]) -> Option<Mount> {
        let fields: Vec<&[u8]> = line.split(|&byte| byte == b' ').collect();
        // Optional fields end with a lone "-" after the sixth field.
        let separator = 6 + fields.get(6..)?.iter().position(|&field| field == b"-")?;
        Some(Mount {
            id: std::str::from_utf8(fields[0]).ok()?.parse().ok()?,
            device: std::str::from_utf8(fields[2]).ok()?.to_string(),
            point: unescape(fields[4]),
            source: unescape(fields.get(separator + 2)?),
            read_only: fields[5].split(|&byte| byte == b',').any(|o| o == b"ro"),
        })
    }

    table
        .split(|&byte| byte == b'\n')
        .filter_map(parse)
        .collect()
}

/// The kernel's ID of the mount a path resolves to (statx(2), Linux 5.8).
#[cfg(target_os = "linux")]
fn mount_id(path: &Path) -> Option<u64> {
    use rustix::fs::{statx, AtFlags, StatxFlags, CWD};
    let found = statx(CWD, path, AtFlags::empty(), StatxFlags::MNT_ID).ok()?;
    (found.stx_mask & StatxFlags::MNT_ID.bits() != 0).then_some(found.stx_mnt_id)
}

#[cfg(target_os = "linux")]
fn mount_with_id(id: u64) -> Option<Mount> {
    let table = std::fs::read("/proc/self/mountinfo").ok()?;
    parse_mounts(&table)
        .into_iter()
        .find(|mount| mount.id == id)
}

/// A discard limit of zero in sysfs means the device cannot trim.
#[cfg(target_os = "linux")]
fn can_discard(source: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Ok(metadata) = std::fs::metadata(source) else {
        return false;
    };
    if !metadata.file_type().is_block_device() {
        return false;
    }
    let device = metadata.rdev();
    let base = format!(
        "/sys/dev/block/{}:{}",
        libc::major(device),
        libc::minor(device)
    );
    // A partition has no queue of its own; its disk does.
    [
        format!("{base}/queue/discard_max_bytes"),
        format!("{base}/../queue/discard_max_bytes"),
    ]
    .iter()
    .find_map(|path| std::fs::read_to_string(path).ok())
    .and_then(|value| value.trim().parse::<u64>().ok())
    .is_some_and(|limit| limit > 0)
}

#[cfg(target_os = "linux")]
pub(super) fn volume_of(path: &Path) -> Option<RunVolume> {
    use super::elevation::system_tool;
    // The removed path is gone, so ask its nearest remaining ancestor.
    let mount = mount_with_id(path.ancestors().find_map(mount_id)?)?;
    let trim_supported = !mount.read_only
        && ["pkexec", "fstrim", "sync"]
            .iter()
            .all(|tool| system_tool(tool).is_some())
        && can_discard(&mount.source);
    Some(RunVolume {
        mount_point: mount.point,
        device: mount.device,
        trim_supported,
    })
}

/// The only argument `fstrim` gets. An absolute path cannot be read as an
/// option, such as `-a` for every filesystem.
#[cfg(target_os = "linux")]
pub(super) fn trim_args(mount_point: &Path) -> Result<Vec<OsString>, String> {
    if !mount_point.is_absolute() {
        return Err("the mount point is not an absolute path".to_string());
    }
    Ok(vec![mount_point.as_os_str().to_os_string()])
}

/// Flushes the volume, so that deleted blocks are free before the trim, and
/// checks that it is still mounted at its mount point.
#[cfg(target_os = "linux")]
pub(super) fn prepare(volume: &RunVolume) -> Result<(PathBuf, Vec<OsString>), String> {
    use super::elevation::system_tool;
    let args = trim_args(&volume.mount_point)?;
    let fstrim = system_tool("fstrim").ok_or("fstrim was not found")?;
    let sync = system_tool("sync").ok_or("sync was not found")?;
    let synced = std::process::Command::new(sync)
        .arg("-f")
        .arg(&volume.mount_point)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    if !synced.success() {
        return Err(format!("sync failed: {synced}"));
    }
    // Last, directly before the prompt.
    mount_id(&volume.mount_point)
        .and_then(mount_with_id)
        .filter(|mount| mount.point == volume.mount_point && mount.device == volume.device)
        .ok_or("the volume is no longer mounted there")?;
    Ok((fstrim, args))
}

/// The drive as `defrag.exe` takes it, if the path is on a lettered local
/// drive.
#[cfg(windows)]
fn drive_of(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut root = [0u16; 261];
    // SAFETY: the input is NUL terminated and the output length is passed.
    let found = unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    if found == 0 {
        return None;
    }
    let length = root.iter().position(|&unit| unit == 0)?;
    parse_drive(&String::from_utf16(&root[..length]).ok()?)
}

/// Accepts exactly `X:\`, with or without the `\\?\` prefix.
#[cfg(windows)]
pub(super) fn parse_drive(root: &str) -> Option<String> {
    let root = root.strip_prefix(r"\\?\").unwrap_or(root);
    match root.as_bytes() {
        [letter, b':', b'\\'] if letter.is_ascii_alphabetic() => {
            Some(format!("{}:", letter.to_ascii_uppercase() as char))
        }
        _ => None,
    }
}

/// The GUID name of the volume behind a drive letter, which stays with the
/// volume when the letter is given to another one.
#[cfg(windows)]
fn volume_name(drive: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;

    let root: Vec<u16> = format!("{drive}\\").encode_utf16().chain(Some(0)).collect();
    // A volume GUID path is at most 50 units long with its NUL.
    let mut name = [0u16; 50];
    // SAFETY: the input is NUL terminated and the output length is passed.
    let found = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    if found == 0 {
        return None;
    }
    let length = name.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&name[..length]).ok()
}

#[cfg(windows)]
fn can_trim(drive: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetDriveTypeW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceTrimProperty, DEVICE_TRIM_DESCRIPTOR,
        IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
    };
    use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let wide = |text: String| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    let root = wide(format!("{drive}\\"));
    // SAFETY: the string is NUL terminated.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
        return false;
    }
    let device = wide(format!(r"\\.\{drive}"));
    // SAFETY: zero access only queries the device and needs no admin rights.
    // The handle is checked and closed; the buffers match the sizes passed.
    unsafe {
        let handle = CreateFileW(
            device.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut query: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
        query.PropertyId = StorageDeviceTrimProperty;
        query.QueryType = PropertyStandardQuery;
        let mut answer: DEVICE_TRIM_DESCRIPTOR = std::mem::zeroed();
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            std::ptr::addr_of!(query).cast(),
            std::mem::size_of_val(&query) as u32,
            std::ptr::addr_of_mut!(answer).cast(),
            std::mem::size_of_val(&answer) as u32,
            &mut returned,
            std::ptr::null_mut(),
        );
        CloseHandle(handle);
        ok != 0 && returned as usize >= std::mem::size_of_val(&answer) && answer.TrimEnabled != 0
    }
}

#[cfg(windows)]
pub(super) fn volume_of(path: &Path) -> Option<RunVolume> {
    let drive = drive_of(path)?;
    Some(RunVolume {
        mount_point: PathBuf::from(&drive),
        device: volume_name(&drive)?,
        trim_supported: super::elevation::system_tool("Defrag.exe").is_some() && can_trim(&drive),
    })
}

/// The arguments for `defrag.exe`: one drive, written `X:`, and `/L` (retrim).
#[cfg(windows)]
pub(super) fn trim_args(mount_point: &Path) -> Result<Vec<OsString>, String> {
    mount_point
        .to_str()
        .filter(|text| matches!(text.as_bytes(), [b'A'..=b'Z', b':']))
        .map(|drive| vec![drive.into(), "/L".into()])
        .ok_or_else(|| "the drive is not a drive letter".to_string())
}

/// Checks that the letter still belongs to the recorded volume.
#[cfg(windows)]
pub(super) fn prepare(volume: &RunVolume) -> Result<(PathBuf, Vec<OsString>), String> {
    let args = trim_args(&volume.mount_point)?;
    let defrag = super::elevation::system_tool("Defrag.exe").ok_or("Defrag.exe was not found")?;
    // Last, directly before the prompt.
    args[0]
        .to_str()
        .and_then(volume_name)
        .filter(|name| *name == volume.device)
        .ok_or("the drive letter no longer names the same volume")?;
    Ok((defrag, args))
}

#[cfg(target_os = "macos")]
pub(super) fn volume_of(path: &Path) -> Option<RunVolume> {
    use std::os::unix::fs::MetadataExt;
    // The removed path is gone, so ask its nearest remaining ancestor, then
    // climb to the top of that filesystem.
    let (mut top, device) = path
        .ancestors()
        .find_map(|dir| Some((dir, std::fs::symlink_metadata(dir).ok()?.dev())))?;
    while let Some(parent) = top.parent() {
        match std::fs::symlink_metadata(parent) {
            Ok(metadata) if metadata.dev() == device => top = parent,
            _ => break,
        }
    }
    Some(RunVolume {
        mount_point: PathBuf::from(top),
        device: device.to_string(),
        trim_supported: false,
    })
}

fn step(volume: &RunVolume, status: CleanupStatus, detail: impl Into<String>) -> CleanupStepDto {
    CleanupStepDto {
        volume: volume.mount_point.display().to_string(),
        status,
        detail: detail.into(),
    }
}

/// What exit code 0 of the trim command shows.
#[cfg(target_os = "linux")]
const EXIT_ZERO: (CleanupStatus, &str) = (
    CleanupStatus::Done,
    "free space only; snapshots and other copies keep their data",
);

/// `Defrag.exe /L` also exits 0 for a drive that is missing, unformatted or
/// read-only, and an elevated process returns no output to read instead.
#[cfg(windows)]
const EXIT_ZERO: (CleanupStatus, &str) = (
    CleanupStatus::NotChecked,
    "Defrag.exe exit code does not show whether the drive was trimmed",
);

/// One admin prompt per volume: `Defrag.exe` trims none of its volumes if one
/// path is invalid. After a declined prompt, or one that could not be
/// shown, no further prompt is opened, nor after Stop. A running trim is left to
/// finish.
#[cfg(any(target_os = "linux", windows))]
pub(super) fn run(
    volumes: &[RunVolume],
    runner: &Runner,
    cancel: &CancellationToken,
) -> Vec<CleanupStepDto> {
    use super::elevation::Elevated;

    let not_started = |volume| step(volume, CleanupStatus::NotStarted, "");
    let mut stopped: Option<(CleanupStatus, String)> = None;
    volumes
        .iter()
        .map(|volume| {
            if !volume.trim_supported {
                let detail = "this volume does not report trim support";
                return step(volume, CleanupStatus::Unsupported, detail);
            }
            if cancel.is_cancelled() {
                return not_started(volume);
            }
            if let Some((status, detail)) = &stopped {
                return step(volume, *status, detail.clone());
            }
            let (program, args) = match runner.prepare(volume) {
                Ok(command) => command,
                Err(detail) => return step(volume, CleanupStatus::Failed, detail),
            };
            // Preparing flushes the volume, which can take a while.
            if cancel.is_cancelled() {
                return not_started(volume);
            }
            match runner.elevate(&program, &args) {
                Elevated::Exited(0) => step(volume, EXIT_ZERO.0, EXIT_ZERO.1),
                Elevated::Exited(code) => step(
                    volume,
                    CleanupStatus::Failed,
                    format!("{} ended with code {code}", program.display()),
                ),
                Elevated::Declined => {
                    let detail = "not asked again after a declined prompt";
                    stopped = Some((CleanupStatus::Declined, detail.to_string()));
                    step(volume, CleanupStatus::Declined, "")
                }
                Elevated::Failed(detail) => {
                    let later = format!("not asked again: {detail}");
                    stopped = Some((CleanupStatus::Failed, later));
                    step(volume, CleanupStatus::Failed, detail)
                }
            }
        })
        .collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn run(
    volumes: &[RunVolume],
    _runner: &Runner,
    _cancel: &CancellationToken,
) -> Vec<CleanupStepDto> {
    let detail = "no supported command trims free space on this system";
    volumes
        .iter()
        .map(|volume| step(volume, CleanupStatus::Unsupported, detail))
        .collect()
}
