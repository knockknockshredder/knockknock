// src-tauri/src/shredder/platform/linux.rs

use super::map_drive_type;
use crate::shredder::errors::ShredError;
use crate::shredder::traits::PlatformIo;
use crate::shredder::types::MediaType;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

pub struct LinuxIo;

impl LinuxIo {
    pub fn new() -> Self {
        Self
    }
}

impl Default for LinuxIo {
    fn default() -> Self {
        Self::new()
    }
}

/// Refuse a volume reached over the network. The filesystem type is read from
/// `/proc/self/mountinfo` by the mount ID of the opened descriptor: `statfs`
/// cannot tell a local `fuseblk` from another FUSE filesystem.
pub(crate) fn ensure_local_volume(fd: &OwnedFd, shown: &Path) -> Result<(), ShredError> {
    let shown_error = |error: std::io::Error| ShredError::from_io_error(shown.to_path_buf(), error);
    let mount_id = mount_id_of(fd).map_err(shown_error)?;
    let table = std::fs::read("/proc/self/mountinfo").map_err(shown_error)?;
    check_local_mount(&table, mount_id, shown)
}

/// Decide from the mount table whether the opened mount is local.
fn check_local_mount(table: &[u8], mount_id: u64, shown: &Path) -> Result<(), ShredError> {
    let kind = crate::shredder::policy::filesystem_of_mount(table, mount_id).ok_or_else(|| {
        ShredError::from_io_error(
            shown.to_path_buf(),
            std::io::Error::other("the mount is not in the mount table"),
        )
    })?;
    if crate::shredder::policy::is_network_filesystem(&kind) {
        return Err(ShredError::NetworkDrive(shown.to_path_buf()));
    }
    Ok(())
}

/// The mount ID of an opened descriptor. `STATX_MNT_ID` needs Linux 5.8;
/// older kernels and some containers report it in the descriptor's fdinfo.
fn mount_id_of(fd: &OwnedFd) -> std::io::Result<u64> {
    use rustix::fs::{statx, AtFlags, StatxFlags};
    match statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) {
        Ok(stat) if stat.stx_mnt_id != 0 => return Ok(stat.stx_mnt_id),
        Ok(_) | Err(rustix::io::Errno::NOSYS | rustix::io::Errno::INVAL) => {}
        Err(error) => return Err(error.into()),
    }
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    mount_id_from_fdinfo(&info)
        .ok_or_else(|| std::io::Error::other("the mount ID is missing from fdinfo"))
}

fn mount_id_from_fdinfo(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse::<u64>().ok())
}

impl PlatformIo for LinuxIo {
    fn detect_media_type(&self, path: &Path) -> Result<MediaType, ShredError> {
        // Delegate to the drive module for centralized detection.
        match crate::drive::detect_drive_info(path) {
            Ok(info) => Ok(map_drive_type(info.drive_type)),
            Err(_) => Ok(MediaType::Unknown),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::map_drive_type;
    use super::{check_local_mount, ensure_local_volume, mount_id_from_fdinfo};
    use crate::drive::DriveType;
    use crate::shredder::types::{FailureReason, MediaType};
    use std::path::Path;

    #[test]
    fn maps_usb_and_conservative_drive_types() {
        let cases = [
            (DriveType::Hdd, MediaType::Hdd),
            (DriveType::UsbHdd, MediaType::Hdd),
            (DriveType::Ssd, MediaType::Ssd),
            (DriveType::UsbSsd, MediaType::Ssd),
            (DriveType::Unknown, MediaType::Unknown),
            (DriveType::Network, MediaType::Unknown),
        ];

        for (drive_type, expected) in cases {
            assert_eq!(map_drive_type(drive_type), expected);
        }
    }

    #[test]
    fn refuses_a_network_mount_and_allows_fuseblk_by_mount_id() {
        let table = b"36 35 98:0 / /mnt/ntfs rw - fuseblk /dev/sdb1 rw\n\
37 35 0:45 / /mnt/nfs rw - nfs4 server:/ rw\n\
38 35 98:1 / /mnt/ssh rw - fuse.sshfs sshfs rw\n";
        let shown = Path::new("/mnt/x");
        check_local_mount(table, 36, shown).expect("fuseblk is a local block device");
        assert_eq!(
            check_local_mount(table, 37, shown)
                .expect_err("nfs must be refused")
                .failure_reason(),
            FailureReason::Network
        );
        assert_eq!(
            check_local_mount(table, 38, shown)
                .expect_err("fuse.sshfs must be refused")
                .failure_reason(),
            FailureReason::Network
        );
        assert_eq!(
            check_local_mount(table, 99, shown)
                .expect_err("an unknown mount must fail closed")
                .failure_reason(),
            FailureReason::Io
        );
    }

    #[test]
    fn reads_the_mount_id_from_fdinfo() {
        assert_eq!(
            mount_id_from_fdinfo("pos:\t0\nflags:\t0100000\nmnt_id:\t123\nino:\t4\n"),
            Some(123)
        );
        assert_eq!(mount_id_from_fdinfo("pos:\t0\nflags:\t0100000\n"), None);
    }

    #[test]
    fn accepts_a_local_filesystem_handle() {
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let directory = std::fs::File::open(fixture.path()).expect("open fixture root");
        let fd: std::os::fd::OwnedFd = directory.into();
        assert!(super::mount_id_of(&fd).expect("mount id") > 0);
        ensure_local_volume(&fd, fixture.path()).expect("temporary fixture is local");
    }
}
