//! What the system says about who may delete an entry on Linux and macOS, read
//! for the review. Nothing here opens, changes or locks anything.

use std::path::Path;

use rustix::fs::{Access, AtFlags, StatVfsMountFlags};
use rustix::io::Errno;

/// The user whose rights this process has.
pub fn effective_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Whether the effective user may do all of this with the entry that `path`
/// names; `None` when that cannot be told. It follows a link, so ask it about
/// files and folders only.
pub fn may(path: &Path, read: bool, write: bool, search: bool) -> Option<bool> {
    let mut wanted = Access::empty();
    wanted.set(Access::READ_OK, read);
    wanted.set(Access::WRITE_OK, write);
    wanted.set(Access::EXEC_OK, search);
    match rustix::fs::accessat(rustix::fs::CWD, path, wanted, AtFlags::EACCESS) {
        Ok(()) => Some(true),
        Err(Errno::ACCESS | Errno::PERM | Errno::ROFS) => Some(false),
        Err(_) => None,
    }
}

/// Whether the file system holding `path` is mounted read-only.
pub fn read_only_volume(path: &Path) -> Option<bool> {
    let volume = rustix::fs::statvfs(path).ok()?;
    Some(volume.f_flag.contains(StatVfsMountFlags::RDONLY))
}

/// Whether flags on the entry itself keep even root, through this engine, from
/// removing it or anything in it: immutable, append-only, and on macOS what
/// System Integrity Protection holds.
#[cfg(target_os = "linux")]
pub fn locked(path: &Path) -> Option<bool> {
    use rustix::fs::{StatxAttributes, StatxFlags};

    let protected = StatxAttributes::IMMUTABLE | StatxAttributes::APPEND;
    let flags = AtFlags::SYMLINK_NOFOLLOW;
    match rustix::fs::statx(rustix::fs::CWD, path, flags, StatxFlags::BASIC_STATS) {
        Ok(stat) => Some(stat.stx_attributes.intersects(protected)),
        // A kernel without statx: the engine reads no flags there either.
        Err(Errno::NOSYS) => Some(false),
        Err(_) => None,
    }
}

#[cfg(target_os = "macos")]
pub fn locked(path: &Path) -> Option<bool> {
    use std::os::macos::fs::MetadataExt as _;

    // From <sys/stat.h>: kept by System Integrity Protection, and may not be
    // removed or renamed.
    const SF_RESTRICTED: u32 = 0x0008_0000;
    const SF_NOUNLINK: u32 = 0x0010_0000;
    let protected = libc::UF_IMMUTABLE
        | libc::UF_APPEND
        | libc::SF_IMMUTABLE
        | libc::SF_APPEND
        | SF_RESTRICTED
        | SF_NOUNLINK;
    let metadata = std::fs::symlink_metadata(path).ok()?;
    Some(metadata.st_flags() & protected != 0)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn locked(_path: &Path) -> Option<bool> {
    None
}
