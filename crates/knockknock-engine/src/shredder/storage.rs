//! Whether overwriting a file is known to replace its bytes on the device.
//!
//! The answer is an allowlist: only a filesystem known to overwrite in place,
//! with nothing about the volume or the file that breaks that, is `InPlace`.
//! A query that fails is never read as good news.

use crate::shredder::types::RecoverableReason;
use std::fs::File;

/// What can be said about an overwrite before the first write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverwriteExpectation {
    InPlace,
    NotInPlace(RecoverableReason),
}

impl OverwriteExpectation {
    /// Why the data may stay recoverable, if it may.
    pub(crate) fn reason(self) -> Option<RecoverableReason> {
        match self {
            Self::InPlace => None,
            Self::NotInPlace(reason) => Some(reason),
        }
    }
}

/// The filesystem family, already mapped from the platform's type name.
// Each platform builds only some of the variants in these two enums.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filesystem {
    Ext,
    Xfs,
    Ntfs,
    CopyOnWrite,
    Unknown,
}

#[derive(Debug, Clone, Copy)]
struct VolumeFacts {
    filesystem: Filesystem,
    data_journaling: bool,
    /// A lower block layer is not known to overwrite in place.
    unproven_layer: bool,
}

/// Where the platform says the file's content lives.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extents {
    InBlocks,
    Shared,
    Compressed,
    Encrypted,
    InMetadata,
    Unknown,
}

/// A run of a file's content at one place on the volume, in the platform's
/// units (bytes on Linux, clusters on Windows).
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    logical: u64,
    physical: u64,
    length: u64,
}

#[derive(Debug, Clone)]
struct FileFacts {
    ranges: Vec<Range>,
    compressed: bool,
    sparse: bool,
    encrypted: bool,
    data_journaling: bool,
    /// A reparse point the engine does not treat as a link: deduplicated or
    /// cloud-backed content is not where an overwrite goes.
    reparse_point: bool,
    extents: Extents,
}

/// Forecast for every file on the volume holding `file_or_dir`. It is not an
/// answer about any file: only [`BeforeWrite::after_sync`] gives that.
///
/// The caller must refuse network targets first. A share reports the server's
/// filesystem name (`NTFS`, for example), and nothing here can see past it.
pub fn volume_expectation(file_or_dir: &File) -> OverwriteExpectation {
    decide_volume(platform::volume_facts(file_or_dir))
}

/// The review's forecast for one selected item, from read-only queries: why its
/// data may stay recoverable, and whether it is on NTFS. A folder is judged by
/// its volume only.
///
/// The caller must refuse network targets first.
pub(crate) fn forecast(node: &File, folder: bool) -> (Option<RecoverableReason>, bool) {
    let facts = platform::volume_facts(node);
    let ntfs = facts.is_some_and(|facts| facts.filesystem == Filesystem::Ntfs);
    let volume = decide_volume(facts);
    let reason = if folder {
        volume.reason()
    } else {
        let backing = Backing(platform::external_backing(node));
        record(volume, backing, || platform::file_facts(node)).err()
    };
    (reason, ntfs)
}

/// What a read-only handle showed about the file's content being kept outside
/// the file, as with Windows `compact /exe`.
///
/// Only [`open_for_overwrite`] produces one for a main stream, after checking
/// that the handle it opened is the file that was inspected. A named stream
/// has no external backing of its own; [`Backing::named_stream`] stands for
/// that answer.
#[derive(Debug)]
#[must_use]
pub(crate) struct Backing(Option<RecoverableReason>);

impl Backing {
    /// External backing covers the main stream only.
    #[cfg(windows)]
    pub(crate) fn named_stream() -> Self {
        Self(None)
    }
}

/// The handle opened for overwriting and the state recorded before its first
/// write.
#[derive(Debug)]
#[must_use]
pub struct OpenedForWrite {
    file: File,
    before: BeforeWrite,
}

impl OpenedForWrite {
    /// The handle and the state recorded before its first write.
    pub fn into_parts(self) -> (File, BeforeWrite) {
        (self.file, self.before)
    }
}

/// Inspect `read_only` for content kept outside the file, call `open` to get
/// the handle that will be overwritten, and record that file before its first
/// write.
///
/// The inspection runs before `open`: on Windows, opening a file such as a
/// `compact /exe` one for writing moves its content into new clusters and
/// leaves the old copies behind. The two handles must be the same file; when
/// their identities differ or cannot be compared,
/// [`RecoverableReason::AllocationUnknown`] is recorded instead of the answer
/// for the inspected handle.
///
/// `read_only` must have been opened without write access. On Windows, a
/// handle that can write yields [`RecoverableReason::AllocationUnknown`].
///
/// An error means that `open` failed or that the opened file's length could
/// not be read, which `io_error` turns into the caller's error; nothing was
/// written either way.
///
/// The caller must refuse network targets first.
pub fn open_for_overwrite<E>(
    read_only: &File,
    open: impl FnOnce() -> Result<File, E>,
    io_error: impl FnOnce(std::io::Error) -> E,
) -> Result<OpenedForWrite, E> {
    let inspected = platform::external_backing(read_only);
    let file = open()?;
    let same = identity(read_only)
        .zip(identity(&file))
        .map(|(inspected, opened)| inspected == opened);
    let backing = backing_if_same(inspected, same);
    let before = record_before_write(&file, backing).map_err(io_error)?;
    Ok(OpenedForWrite { file, before })
}

/// Trust a backing answer only when both handles are the same file.
fn backing_if_same(inspected: Option<RecoverableReason>, same: Option<bool>) -> Backing {
    match same {
        Some(true) => Backing(inspected),
        _ => Backing(Some(RecoverableReason::AllocationUnknown)),
    }
}

/// The volume and file numbers behind an open handle. `None` when the platform
/// cannot tell. The streams of one file share them.
#[cfg(unix)]
fn identity(file: &File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata().ok()?;
    Some((metadata.dev(), metadata.ino()))
}

/// The volume and file numbers behind an open handle. `None` when the platform
/// cannot tell. The streams of one file share them.
#[cfg(windows)]
fn identity(file: &File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    // SAFETY: all-zero is a valid output value for this call.
    let mut information = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    // SAFETY: the handle is open and `information` is writable for its size.
    let ok =
        unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut information) };
    (ok != 0).then(|| {
        (
            u64::from(information.dwVolumeSerialNumber),
            u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow),
        )
    })
}

/// What was recorded about one file before the first write.
#[derive(Debug)]
#[must_use]
pub struct BeforeWrite {
    identity: Option<(u64, u64)>,
    len: u64,
    ranges: Result<Vec<Range>, RecoverableReason>,
}

/// Record where the file's content is, on the handle that will overwrite it
/// and before its first write.
///
/// Main streams are recorded through [`open_for_overwrite`]. Only named
/// streams, which have no external backing of their own, pass
/// [`Backing::named_stream`] directly.
///
/// The caller must refuse network targets first.
pub(crate) fn record_before_write(file: &File, backing: Backing) -> std::io::Result<BeforeWrite> {
    Ok(BeforeWrite {
        identity: identity(file),
        len: file.metadata()?.len(),
        ranges: record(volume_expectation(file), backing, || {
            platform::file_facts(file)
        }),
    })
}

impl BeforeWrite {
    /// The length the passes have to cover.
    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The answer for the file, after the last pass was synced. `InPlace` only
    /// if nothing was against it before, the volume still allows it, and the
    /// content did not move.
    ///
    /// `file` is the handle that was recorded; another file gets
    /// [`RecoverableReason::AllocationUnknown`], and a length other than
    /// the recorded one gets [`RecoverableReason::OverwriteIncomplete`].
    /// Call this only after every pass was written and the file was synced: nothing here
    /// can tell. A volume change made between this check
    /// and the one before the write is caught here while it still shows in the
    /// volume's layers. A snapshot created and removed between the two checks
    /// cannot be seen.
    pub fn after_sync(self, file: &File) -> OverwriteExpectation {
        use OverwriteExpectation::NotInPlace;
        if self.identity.is_none() || identity(file) != self.identity {
            return NotInPlace(RecoverableReason::AllocationUnknown);
        }
        match file.metadata() {
            Ok(metadata) if metadata.len() == self.len => {}
            Ok(_) => return NotInPlace(RecoverableReason::OverwriteIncomplete),
            Err(_) => return NotInPlace(RecoverableReason::AllocationUnknown),
        }
        compare(self.ranges, volume_expectation(file), || {
            platform::file_facts(file)
        })
    }
}

fn record(
    volume: OverwriteExpectation,
    backing: Backing,
    facts: impl FnOnce() -> Option<FileFacts>,
) -> Result<Vec<Range>, RecoverableReason> {
    use OverwriteExpectation::NotInPlace;
    if let NotInPlace(reason) = volume {
        return Err(reason);
    }
    if let Some(reason) = backing.0 {
        return Err(reason);
    }
    let mut ranges = None;
    let found =
        decide_file(|| facts().inspect(|facts| ranges = Some(normalize(facts.ranges.clone()))));
    match found {
        NotInPlace(reason) => Err(reason),
        OverwriteExpectation::InPlace => ranges.ok_or(RecoverableReason::AllocationUnknown),
    }
}

fn compare(
    before: Result<Vec<Range>, RecoverableReason>,
    volume: OverwriteExpectation,
    facts: impl FnOnce() -> Option<FileFacts>,
) -> OverwriteExpectation {
    let both = before.and_then(|before| {
        let after = record(volume, Backing(None), facts)?;
        Ok((before, after))
    });
    match both {
        Ok((before, after)) if before == after => OverwriteExpectation::InPlace,
        Ok(_) => OverwriteExpectation::NotInPlace(RecoverableReason::SharedExtents),
        Err(reason) => OverwriteExpectation::NotInPlace(reason),
    }
}

/// Sorted by position in the file, with neighbouring runs over neighbouring
/// blocks joined, so that splitting or merging extents is not a move.
fn normalize(mut ranges: Vec<Range>) -> Vec<Range> {
    ranges.sort_by_key(|range| range.logical);
    ranges.dedup_by(|next, run| {
        let joins = run.logical.checked_add(run.length) == Some(next.logical)
            && run.physical.checked_add(run.length) == Some(next.physical);
        if joins {
            run.length = run.length.saturating_add(next.length);
        }
        joins
    });
    ranges
}

#[cfg(windows)]
pub(crate) use platform::{lacks_named_streams, reads_reach_the_device};

fn decide_volume(facts: Option<VolumeFacts>) -> OverwriteExpectation {
    use RecoverableReason as Reason;
    let Some(facts) = facts else {
        return OverwriteExpectation::NotInPlace(Reason::AllocationUnknown);
    };
    let reason = match facts.filesystem {
        Filesystem::CopyOnWrite => Reason::FilesystemNotInPlace,
        Filesystem::Unknown => Reason::FilesystemUnknown,
        _ if facts.unproven_layer => Reason::FilesystemUnknown,
        _ if facts.data_journaling => Reason::DataJournaling,
        Filesystem::Ext | Filesystem::Xfs | Filesystem::Ntfs => {
            return OverwriteExpectation::InPlace
        }
    };
    OverwriteExpectation::NotInPlace(reason)
}

fn decide_file(facts: impl FnOnce() -> Option<FileFacts>) -> OverwriteExpectation {
    use RecoverableReason as Reason;
    let Some(facts) = facts() else {
        return OverwriteExpectation::NotInPlace(Reason::AllocationUnknown);
    };
    let reason = if facts.encrypted {
        Reason::Encrypted
    } else if facts.compressed {
        Reason::Compressed
    } else if facts.sparse {
        Reason::Sparse
    } else if facts.data_journaling {
        Reason::DataJournaling
    } else if facts.reparse_point {
        Reason::AllocationUnknown
    } else {
        match facts.extents {
            Extents::InBlocks => return OverwriteExpectation::InPlace,
            Extents::Shared => Reason::SharedExtents,
            Extents::Compressed => Reason::Compressed,
            Extents::Encrypted => Reason::Encrypted,
            Extents::InMetadata => Reason::StoredInMetadata,
            Extents::Unknown => Reason::AllocationUnknown,
        }
    };
    OverwriteExpectation::NotInPlace(reason)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{Extents, FileFacts, Filesystem, Range, VolumeFacts};
    use rustix::fs::IFlags;
    use std::fs::File;
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    pub(super) fn volume_facts(file: &File) -> Option<VolumeFacts> {
        let fdinfo =
            std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd())).ok()?;
        let mount_id = fdinfo
            .lines()
            .find_map(|line| line.strip_prefix("mnt_id:"))?
            .trim();
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
        let (device, name, options) = find_mount(&mountinfo, mount_id)?;
        let mut facts = VolumeFacts {
            filesystem: filesystem(name),
            data_journaling: false,
            unproven_layer: false,
        };
        if matches!(facts.filesystem, Filesystem::Ext | Filesystem::Xfs) {
            let sysfs = Path::new("/sys/dev/block").join(device);
            if matches!(name, "ext3" | "ext4") {
                // mountinfo leaves out a `data=journal` default stored in the
                // superblock; the ext4 options file lists it.
                let kernel_name = sysfs.canonicalize().ok()?;
                let options = Path::new("/proc/fs/ext4")
                    .join(kernel_name.file_name()?)
                    .join("options");
                facts.data_journaling = journals_data(&std::fs::read_to_string(options).ok()?);
            }
            facts.unproven_layer = if extra_data_device(name, options) {
                true
            } else {
                !layers_in_place(&sysfs)?
            };
        }
        Some(facts)
    }

    /// `(major:minor, filesystem type, super options)` of the mount with this
    /// ID.
    fn find_mount<'a>(mountinfo: &'a str, mount_id: &str) -> Option<(&'a str, &'a str, &'a str)> {
        let line = mountinfo
            .lines()
            .find(|line| line.split(' ').next() == Some(mount_id))?;
        let (mount, filesystem) = line.split_once(" - ")?;
        let mut fields = filesystem.split(' ');
        let kind = fields.next()?;
        let _source = fields.next()?;
        let options = fields.next()?;
        Some((mount.split(' ').nth(2)?, kind, options))
    }

    /// A mounted filesystem that keeps file data on a device other than the
    /// one the mount names: XFS realtime extents live on `rtdev=`, whose
    /// layers are not judged here.
    fn extra_data_device(name: &str, options: &str) -> bool {
        name == "xfs"
            && options
                .split(',')
                .any(|option| option.starts_with("rtdev="))
    }

    fn filesystem(name: &str) -> Filesystem {
        match name {
            "ext2" | "ext3" | "ext4" => Filesystem::Ext,
            "xfs" => Filesystem::Xfs,
            "btrfs" | "zfs" | "bcachefs" | "f2fs" | "apfs" => Filesystem::CopyOnWrite,
            _ => Filesystem::Unknown,
        }
    }

    fn journals_data(ext4_options: &str) -> bool {
        ext4_options.lines().any(|line| line == "data=journal")
    }

    /// The volume group id at the start of an LVM mapping's uuid: the first
    /// 32 characters after `LVM-`.
    fn lvm_vg(uuid: &str) -> Option<&str> {
        uuid.strip_prefix("LVM-").and_then(|ids| ids.get(..32))
    }

    /// Device-mapper targets known to write in place: plain LVM volumes,
    /// dm-crypt mappings of a listed type, multipath and partition mappings.
    /// Every LVM device with a suffix (thin pool, VDO pool, snapshot, cache
    /// parts) is something else. dm-integrity and cryptsetup's sublayered
    /// helper devices can keep old data, so only the plain dm-crypt types
    /// pass.
    fn dm_passes(uuid: &str) -> bool {
        if let Some(ids) = uuid.strip_prefix("LVM-") {
            return !ids.is_empty() && !ids.contains('-');
        }
        if let Some(rest) = uuid.strip_prefix("CRYPT-") {
            let Some((kind, rest)) = rest.split_once('-') else {
                return false;
            };
            if !matches!(kind, "LUKS1" | "LUKS2" | "PLAIN" | "TCRYPT" | "BITLK") {
                return false;
            }
            // `LUKS2-OPAL` is its own cryptsetup type, not a plain LUKS2
            // mapping.
            return !rest.is_empty() && !(kind == "LUKS2" && rest.starts_with("OPAL"));
        }
        let partition = uuid
            .strip_prefix("part")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        let multipath = uuid
            .strip_prefix("mpath-")
            .is_some_and(|rest| !rest.is_empty());
        let suffixed = ["-tpool", "-vpool", "-real", "-cow"]
            .iter()
            .any(|suffix| uuid.ends_with(suffix));
        (partition || multipath) && !suffixed
    }

    /// A sysfs attribute, or `missing` where the device does not have it.
    /// `None` when it cannot be read.
    fn attribute(device: &Path, name: &str, missing: &str) -> Option<String> {
        match std::fs::read_to_string(device.join(name)) {
            Ok(value) => Some(value.trim_end().to_string()),
            Err(error) if error.kind() == ErrorKind::NotFound => Some(missing.to_string()),
            Err(_) => None,
        }
    }

    /// Mirrors and stripes rewrite the same blocks. Parity levels keep a
    /// stripe cache and may journal writes; a missing member keeps an old
    /// copy; a reshape moves blocks.
    fn md_passes(device: &Path) -> Option<bool> {
        let level = attribute(device, "md/level", "")?;
        Some(
            matches!(level.as_str(), "linear" | "raid0" | "raid1" | "raid10")
                && attribute(device, "md/degraded", "0")? == "0"
                && attribute(device, "md/sync_action", "idle")? != "reshape",
        )
    }

    /// A device without a mapper or an array on it must not sit on a
    /// synthetic kernel bus whose copies live elsewhere. `virtual` covers
    /// network block devices such as nbd, drbd and zvol; Ceph RBD devices are
    /// bus devices under `/sys/devices/rbd`; an iSCSI disk, from software or an
    /// adapter, sits under its `session<digits>` device; a Fibre Channel or
    /// FCoE disk under its `rport-` device; a USB over network disk under the
    /// `vhci_hcd` controller.
    fn synthetic_bus(device: &Path) -> bool {
        device
            .components()
            .filter_map(|part| part.as_os_str().to_str())
            .any(|part| {
                matches!(part, "virtual" | "rbd")
                    || part.starts_with("rport-")
                    || part.starts_with("vhci_hcd")
                    || iscsi_session(part)
            })
    }

    /// With native multipath the kernel lists an NVMe disk under its subsystem
    /// in `/sys/devices/virtual/nvme-subsystem`, also a local drive with a single
    /// path. The subsystem folder links every controller that leads to the disk.
    /// `Some(true)` only if all of them are PCIe; TCP, RDMA, Fibre Channel and
    /// loop are not. The path is picked inside the kernel, the blocks stay the
    /// same.
    fn local_nvme_multipath(device: &Path) -> Option<bool> {
        let Some(subsystem) = device.parent() else {
            return Some(false);
        };
        let class = subsystem.parent().and_then(Path::file_name);
        if class != Some("nvme-subsystem".as_ref()) {
            return Some(false);
        }
        let mut controllers = 0;
        for entry in std::fs::read_dir(subsystem).ok()? {
            let entry = entry.ok()?;
            // `nvme0` is a controller, `nvme0n1` the disk itself.
            let name = entry.file_name();
            let is_controller = name
                .to_str()
                .and_then(|name| name.strip_prefix("nvme"))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
            if !is_controller {
                continue;
            }
            let controller = entry.path().canonicalize().ok()?;
            if synthetic_bus(&controller) || attribute(&controller, "transport", "")? != "pcie" {
                return Some(false);
            }
            controllers += 1;
        }
        Some(controllers > 0)
    }

    fn iscsi_session(part: &str) -> bool {
        part.strip_prefix("session")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    }

    /// Whether everything under this block device is known to overwrite in
    /// place. `None` when sysfs cannot be read.
    fn layers_in_place(device: &Path) -> Option<bool> {
        let device = device.canonicalize().ok()?;
        if device.join("partition").exists() {
            return layers_in_place(device.parent()?);
        }
        if device.join("loop").is_dir() {
            return Some(image_in_place(&device) == Some(true));
        }
        if device.join("bcache").exists() {
            return Some(false);
        }
        let dm = device.join("dm").is_dir();
        let md = device.join("md").is_dir();
        let uuid = if dm {
            Some(attribute(&device, "dm/uuid", "")?)
        } else {
            None
        };
        let passes = match uuid.as_deref() {
            Some(uuid) => dm_passes(uuid),
            None if md => md_passes(&device)?,
            None => !synthetic_bus(&device) || local_nvme_multipath(&device)?,
        };
        if !passes {
            return Some(false);
        }
        // An LVM mapping's slaves are its physical volumes, or its own
        // sub-volumes (raid images and metadata). A slave from the same
        // volume group means the top device is assembled, not one plain
        // volume; a volume group stacked on another group's LV still passes.
        let group = uuid.as_deref().and_then(lvm_vg);
        let mut below = 0;
        match std::fs::read_dir(device.join("slaves")) {
            Ok(slaves) => {
                for slave in slaves {
                    let slave = slave.ok()?.path();
                    if let Some(group) = group {
                        if lvm_vg(&attribute(&slave, "dm/uuid", "")?) == Some(group) {
                            return Some(false);
                        }
                    }
                    if !layers_in_place(&slave)? {
                        return Some(false);
                    }
                    below += 1;
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        // A mapping or an array with nothing under it is not understood.
        Some(below > 0 || !(dm || md))
    }

    /// Judges the file behind a loop device. Only ext2/3/4 is accepted as its
    /// filesystem: an image that can move its blocks (XFS with reflink,
    /// btrfs) cannot be compared before and after from here.
    ///
    /// The path and size identify the attached file. Its inode is only
    /// available to root, so a different file of the same size mounted over
    /// that path would not be noticed.
    fn image_in_place(device: &Path) -> Option<bool> {
        let number = |name| attribute(device, name, "")?.parse::<u64>().ok();
        let path = std::fs::read_to_string(device.join("loop/backing_file")).ok()?;
        let path = path.strip_suffix('\n')?;
        if path.ends_with(" (deleted)") {
            return Some(false);
        }
        let image = File::options()
            .read(true)
            // The path may meanwhile name a FIFO, which would block.
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let metadata = image.metadata().ok()?;
        let mut length = metadata.len().checked_sub(number("loop/offset")?)?;
        let limit = number("loop/sizelimit")?;
        if limit > 0 {
            length = length.min(limit);
        }
        // sysfs counts 512-byte sectors on every device.
        if !metadata.is_file() || length / 512 != number("size")? {
            return Some(false);
        }
        let host = volume_facts(&image)?;
        Some(
            host.filesystem == Filesystem::Ext
                && !host.data_journaling
                && !host.unproven_layer
                && !rustix::fs::ioctl_getflags(&image)
                    .ok()?
                    .contains(IFlags::JOURNALING),
        )
    }

    /// Only Windows keeps a file's content in another form elsewhere.
    pub(super) fn external_backing(_file: &File) -> Option<super::RecoverableReason> {
        None
    }

    pub(super) fn file_facts(file: &File) -> Option<FileFacts> {
        let flags = rustix::fs::ioctl_getflags(file).ok()?;
        let len = file.metadata().ok()?.len();
        let (extents, ranges) = if len == 0 {
            (Extents::InBlocks, Vec::new())
        } else {
            map_extents(file)?
        };
        let sparse = has_holes(&ranges, len);
        Some(FileFacts {
            ranges,
            // Compression and encryption show in the extent flags. A file
            // that was sparse before the write stays sparse in the report even
            // after the overwrite fills its blocks.
            compressed: false,
            sparse,
            encrypted: false,
            data_journaling: flags.contains(IFlags::JOURNALING),
            reparse_point: false,
            extents,
        })
    }

    /// Whether any byte of the logical range `0..len` has no extent behind it.
    /// Filesystems return only mapped extents, so a gap before the first
    /// extent, between extents or after the last one is a hole.
    fn has_holes(ranges: &[Range], len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let mut ordered: Vec<&Range> = ranges.iter().collect();
        ordered.sort_by_key(|range| range.logical);
        let mut covered = 0u64;
        for range in ordered {
            if range.logical > covered {
                return true;
            }
            covered = covered.max(range.logical.saturating_add(range.length));
            if covered >= len {
                return false;
            }
        }
        covered < len
    }

    // Layout and values from the kernel's `linux/fiemap.h`.
    const FS_IOC_FIEMAP: u32 = 0xC020_660B;
    const FIEMAP_FLAG_SYNC: u32 = 0x1;
    const EXTENT_LAST: u32 = 0x1;
    const EXTENT_UNKNOWN: u32 = 0x2;
    const EXTENT_DELALLOC: u32 = 0x4;
    const EXTENT_ENCODED: u32 = 0x8;
    const EXTENT_DATA_ENCRYPTED: u32 = 0x80;
    const EXTENT_NOT_ALIGNED: u32 = 0x100;
    const EXTENT_DATA_INLINE: u32 = 0x200;
    const EXTENT_DATA_TAIL: u32 = 0x400;
    const EXTENT_SHARED: u32 = 0x2000;
    /// Extents fetched per call; the loop reads as many batches as there are.
    const BATCH: usize = 32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Extent {
        logical: u64,
        physical: u64,
        length: u64,
        reserved64: [u64; 2],
        flags: u32,
        reserved: [u32; 3],
    }

    #[repr(C)]
    struct Fiemap {
        start: u64,
        length: u64,
        flags: u32,
        mapped_extents: u32,
        extent_count: u32,
        reserved: u32,
        extents: [Extent; BATCH],
    }

    fn classify_extent(flags: u32) -> Extents {
        if flags & EXTENT_SHARED != 0 {
            Extents::Shared
        } else if flags & EXTENT_DATA_ENCRYPTED != 0 {
            Extents::Encrypted
        } else if flags & EXTENT_ENCODED != 0 {
            Extents::Compressed
        } else if flags & (EXTENT_DATA_INLINE | EXTENT_NOT_ALIGNED | EXTENT_DATA_TAIL) != 0 {
            Extents::InMetadata
        } else if flags & (EXTENT_UNKNOWN | EXTENT_DELALLOC) != 0 {
            Extents::Unknown
        } else {
            Extents::InBlocks
        }
    }

    /// Where the content lives, and every run of blocks holding it. The
    /// classification is that of the first extent that is not plain blocks.
    fn map_extents(file: &File) -> Option<(Extents, Vec<Range>)> {
        let mut start = 0u64;
        let mut kind = Extents::InBlocks;
        let mut ranges = Vec::new();
        loop {
            // SAFETY: every field is an integer, so all-zero is a valid value.
            let mut map: Fiemap = unsafe { std::mem::zeroed() };
            map.start = start;
            map.length = u64::MAX - start;
            map.flags = FIEMAP_FLAG_SYNC;
            map.extent_count = BATCH as u32;
            // SAFETY: `map` is writable and holds the `extent_count` entries
            // the kernel is allowed to fill; the descriptor is open.
            let status = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP as _, &mut map) };
            if status != 0 {
                return None;
            }
            let extents = map.extents.get(..map.mapped_extents as usize)?;
            let Some(last) = extents.last() else {
                return Some((kind, ranges));
            };
            for extent in extents {
                ranges.push(Range {
                    logical: extent.logical,
                    physical: extent.physical,
                    length: extent.length,
                });
                if kind == Extents::InBlocks {
                    kind = classify_extent(extent.flags);
                }
            }
            if last.flags & EXTENT_LAST != 0 {
                return Some((kind, ranges));
            }
            let next = last.logical.checked_add(last.length)?;
            if next <= start {
                return None;
            }
            start = next;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::PathBuf;

        #[test]
        fn maps_filesystem_type_names() {
            for (name, expected) in [
                ("ext2", Filesystem::Ext),
                ("ext3", Filesystem::Ext),
                ("ext4", Filesystem::Ext),
                ("xfs", Filesystem::Xfs),
                ("btrfs", Filesystem::CopyOnWrite),
                ("zfs", Filesystem::CopyOnWrite),
                ("bcachefs", Filesystem::CopyOnWrite),
                ("f2fs", Filesystem::CopyOnWrite),
                ("ntfs3", Filesystem::Unknown),
                ("fuseblk", Filesystem::Unknown),
                ("vfat", Filesystem::Unknown),
                ("exfat", Filesystem::Unknown),
                ("overlay", Filesystem::Unknown),
                ("tmpfs", Filesystem::Unknown),
            ] {
                assert_eq!(filesystem(name), expected, "{name}");
            }
        }

        #[test]
        fn finds_the_mount_and_reads_the_data_mode() {
            let mountinfo = "22 1 8:2 / / rw,relatime - ext4 /dev/sda2 rw\n\
                 229 82 7:0 / /mnt/m rw,relatime shared:5 - ext4 /dev/loop0 rw\n\
                 230 82 7:1 / /mnt/x rw,relatime shared:5 - xfs /dev/loop1 rw,attr2,rtdev=/dev/loop2\n";
            assert_eq!(find_mount(mountinfo, "229"), Some(("7:0", "ext4", "rw")));
            assert_eq!(find_mount(mountinfo, "22"), Some(("8:2", "ext4", "rw")));
            assert_eq!(
                find_mount(mountinfo, "230"),
                Some(("7:1", "xfs", "rw,attr2,rtdev=/dev/loop2"))
            );
            assert_eq!(find_mount(mountinfo, "2"), None);
            assert!(journals_data("rw\ndata=journal\nbarrier\n"));
            assert!(!journals_data("rw\ndata=ordered\n"));
            assert!(extra_data_device("xfs", "rw,attr2,rtdev=/dev/loop2"));
            assert!(!extra_data_device("xfs", "rw,attr2,logdev=/dev/loop2"));
            assert!(!extra_data_device("ext4", "rw,rtdev=/dev/loop2"));
            assert!(!extra_data_device("xfs", "rw,attr2"));
        }

        #[test]
        fn extent_flags_map_to_where_the_content_lives() {
            // LAST and UNWRITTEN alone say nothing against in-place writes;
            // MERGED is what ext2/3 block maps report.
            for flags in [0, EXTENT_LAST, 0x800, 0x1000] {
                assert_eq!(classify_extent(flags), Extents::InBlocks, "{flags:#x}");
            }
            for (flags, expected) in [
                (EXTENT_SHARED, Extents::Shared),
                (EXTENT_ENCODED, Extents::Compressed),
                (EXTENT_ENCODED | EXTENT_DATA_ENCRYPTED, Extents::Encrypted),
                (EXTENT_DATA_INLINE | EXTENT_NOT_ALIGNED, Extents::InMetadata),
                (EXTENT_DATA_TAIL, Extents::InMetadata),
                (EXTENT_UNKNOWN, Extents::Unknown),
                (EXTENT_DELALLOC, Extents::Unknown),
            ] {
                assert_eq!(classify_extent(flags), expected, "{flags:#x}");
            }
        }

        #[test]
        fn only_these_device_mapper_uuids_pass() {
            let id = "a".repeat(64);
            for uuid in [
                format!("LVM-{id}"),
                "CRYPT-LUKS2-0123-name".to_string(),
                "CRYPT-LUKS1-0123-name".to_string(),
                "CRYPT-PLAIN-name".to_string(),
                "CRYPT-TCRYPT-name".to_string(),
                "CRYPT-BITLK-name".to_string(),
                "mpath-3600508b400105e210000900000490000".to_string(),
                "part1-mpath-3600508b400105e210000900000490000".to_string(),
            ] {
                assert!(dm_passes(&uuid), "{uuid}");
            }
            for suffix in [
                "tpool", "vpool", "real", "cow", "cdata", "cmeta", "corig", "cvol", "pool",
            ] {
                assert!(!dm_passes(&format!("LVM-{id}-{suffix}")), "{suffix}");
            }
            for uuid in [
                "",
                "LVM-",
                "VDO-x",
                "DMRAID-isw",
                "stratis-1-x",
                "partial",
                "mpath-",
                "mpath-abc-real",
                "part1-cow",
                "CRYPT-",
                "CRYPT-LUKS2-",
                "CRYPT-x-real",
                "CRYPT-INTEGRITY-0123-name",
                "CRYPT-SUBDEV-0123-name",
                "CRYPT-LUKS2-OPAL-0123-name",
                "CRYPT-LUKS2-OPAL-name",
                "CRYPT-TEMP-name",
                "CRYPT-FVAULT2-name",
                "something",
            ] {
                assert!(!dm_passes(uuid), "{uuid:?}");
            }
        }

        /// Just enough of sysfs: one directory per block device.
        struct Sysfs(tempfile::TempDir);

        impl Sysfs {
            fn path(&self, name: &str) -> PathBuf {
                self.0.path().join("devices").join(name)
            }

            fn add(&self, name: &str, files: &[(&str, &str)], slaves: &[&str]) {
                let dir = self.path(name);
                std::fs::create_dir_all(dir.join("slaves")).unwrap();
                for (file, content) in files {
                    let file = dir.join(file);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, format!("{content}\n")).unwrap();
                }
                for slave in slaves {
                    let link = dir.join("slaves").join(slave.replace('/', "_"));
                    std::os::unix::fs::symlink(self.path(slave), link).unwrap();
                }
            }

            fn check(&self, name: &str) -> Option<bool> {
                layers_in_place(&self.path(name))
            }
        }

        #[test]
        fn walks_every_layer_below_a_filesystem() {
            let sysfs = Sysfs(tempfile::tempdir().unwrap());
            let lvm = format!("LVM-{}", "a".repeat(64));
            let tpool = format!("{lvm}-tpool");
            sysfs.add("sda", &[], &[]);
            sysfs.add("sda/sda1", &[("partition", "1")], &[]);
            sysfs.add("virtual/thick", &[("dm/uuid", &lvm)], &["sda/sda1"]);
            sysfs.add("virtual/tpool", &[("dm/uuid", &tpool)], &["sda"]);
            sysfs.add("virtual/thin", &[("dm/uuid", &lvm)], &["virtual/tpool"]);
            sysfs.add(
                "virtual/crypt",
                &[("dm/uuid", "CRYPT-LUKS2-x")],
                &["virtual/thick"],
            );
            sysfs.add(
                "virtual/crypt-on-thin",
                &[("dm/uuid", "CRYPT-LUKS2-y")],
                &["virtual/thin"],
            );
            sysfs.add("virtual/no-uuid", &[("dm/uuid", "")], &["sda"]);
            sysfs.add("virtual/no-slaves", &[("dm/uuid", "CRYPT-LUKS2-z")], &[]);
            sysfs.add("virtual/bcache0", &[("bcache/state", "clean")], &["sda"]);
            sysfs.add("virtual/bcache0/bcache0p1", &[("partition", "1")], &[]);
            sysfs.add("virtual/nbd0", &[], &[]);
            sysfs.add("virtual/drbd0", &[], &[]);
            sysfs.add("virtual/zd0", &[], &[]);
            sysfs.add("rbd/0/rbd0", &[], &[]);
            for (name, level, degraded) in [
                ("md1", "raid1", "0"),
                ("md10", "raid10", "0"),
                ("md-degraded", "raid1", "1"),
                ("md5", "raid5", "0"),
            ] {
                let files = [("md/level", level), ("md/degraded", degraded)];
                sysfs.add(&format!("virtual/{name}"), &files, &["sda"]);
            }
            sysfs.add("virtual/md0", &[("md/level", "raid0")], &["sda"]);
            sysfs.add("virtual/md0/md0p1", &[("partition", "1")], &[]);
            sysfs.add(
                "virtual/md-reshaping",
                &[
                    ("md/level", "raid10"),
                    ("md/degraded", "0"),
                    ("md/sync_action", "reshape"),
                ],
                &["sda"],
            );

            for name in [
                "sda",
                "sda/sda1",
                "virtual/thick",
                "virtual/crypt",
                "virtual/md1",
                "virtual/md10",
                "virtual/md0",
                "virtual/md0/md0p1",
            ] {
                assert_eq!(sysfs.check(name), Some(true), "{name}");
            }
            for name in [
                "virtual/tpool",
                "virtual/thin",
                "virtual/crypt-on-thin",
                "virtual/no-uuid",
                "virtual/no-slaves",
                "virtual/bcache0",
                "virtual/bcache0/bcache0p1",
                "virtual/nbd0",
                "virtual/drbd0",
                "virtual/zd0",
                "rbd/0/rbd0",
                "virtual/md-degraded",
                "virtual/md5",
                "virtual/md-reshaping",
            ] {
                assert_eq!(sysfs.check(name), Some(false), "{name}");
            }
            assert_eq!(sysfs.check("missing"), None);
        }

        #[test]
        fn an_lvm_volume_with_a_slave_from_its_own_group_is_refused() {
            let sysfs = Sysfs(tempfile::tempdir().unwrap());
            let vg_a = "a".repeat(32);
            let vg_b = "b".repeat(32);
            let lvm = |vg: &str, lv: char| format!("LVM-{vg}{}", lv.to_string().repeat(32));
            sysfs.add("sda", &[], &[]);
            // LVM raid: the top volume's slaves are its image and metadata
            // sub-volumes from the same group.
            sysfs.add(
                "virtual/raid-top",
                &[("dm/uuid", &lvm(&vg_a, '1'))],
                &["virtual/rimage", "virtual/rmeta"],
            );
            sysfs.add("virtual/rimage", &[("dm/uuid", &lvm(&vg_a, '2'))], &["sda"]);
            sysfs.add("virtual/rmeta", &[("dm/uuid", &lvm(&vg_a, '3'))], &["sda"]);
            // A group built on an LV of another group is still plain LVM on
            // plain LVM.
            sysfs.add("virtual/inner", &[("dm/uuid", &lvm(&vg_b, '4'))], &["sda"]);
            sysfs.add(
                "virtual/outer",
                &[("dm/uuid", &lvm(&vg_a, '5'))],
                &["virtual/inner"],
            );
            assert_eq!(sysfs.check("virtual/raid-top"), Some(false));
            assert_eq!(sysfs.check("virtual/inner"), Some(true));
            assert_eq!(sysfs.check("virtual/outer"), Some(true));
        }

        #[test]
        fn an_iscsi_disk_is_refused() {
            let sysfs = Sysfs(tempfile::tempdir().unwrap());
            let iscsi = "platform/host3/session1/target3:0:0/3:0:0:0/block/sdb";
            let hardware = "pci0000:00/0000:00:02.0/host4/session12/target4:0:0/4:0:0:0/block/sdc";
            // Names that only look like a session.
            let local = "pci0000:00/0000:00:1f.2/host0/sessions/session/target0:0:0/block/sda";
            for disk in [iscsi, hardware, local] {
                sysfs.add(disk, &[], &[]);
            }
            assert_eq!(sysfs.check(iscsi), Some(false));
            assert_eq!(sysfs.check(hardware), Some(false));
            assert_eq!(sysfs.check(local), Some(true));
        }

        #[test]
        fn fibre_channel_and_usb_over_network_disks_are_refused() {
            let sysfs = Sysfs(tempfile::tempdir().unwrap());
            let fibre = "pci0000:00/0000:00:03.0/host5/rport-5:0-1/target5:0:0/block/sdd";
            let usbip = "platform/vhci_hcd.0/usb3/3-1/host6/target6:0:0/block/sde";
            for disk in [fibre, usbip] {
                sysfs.add(disk, &[], &[]);
                assert_eq!(sysfs.check(disk), Some(false), "{disk}");
            }
        }

        #[test]
        fn an_nvme_multipath_disk_passes_only_if_every_controller_is_pcie() {
            let sysfs = Sysfs(tempfile::tempdir().unwrap());
            let cases: [(&str, &[&str], bool); 8] = [
                ("one", &["pcie"], true),
                ("two", &["pcie", "pcie"], true),
                ("tcp", &["tcp"], false),
                ("rdma", &["rdma"], false),
                ("fc", &["fc"], false),
                ("loop", &["loop"], false),
                ("mixed", &["pcie", "tcp"], false),
                ("none", &[], false),
            ];
            let mut next = 0;
            for (name, transports, expected) in cases {
                let subsystem = format!("virtual/nvme-subsystem/{name}");
                let disk = format!("{subsystem}/nvme0n1");
                let partition = format!("{disk}/nvme0n1p1");
                sysfs.add(&disk, &[], &[]);
                sysfs.add(&partition, &[("partition", "1")], &[]);
                for transport in transports {
                    let controller = format!("pci0000:00/0000:00:04.0/nvme/nvme{next}");
                    sysfs.add(&controller, &[("transport", transport)], &[]);
                    let link = sysfs.path(&subsystem).join(format!("nvme{next}"));
                    std::os::unix::fs::symlink(sysfs.path(&controller), link).unwrap();
                    next += 1;
                }
                assert_eq!(sysfs.check(&disk), Some(expected), "{name}");
                assert_eq!(sysfs.check(&partition), Some(expected), "{name}");
            }

            // PCIe by name, but no controller of this computer's bus.
            let subsystem = "virtual/nvme-subsystem/emulated";
            sysfs.add(&format!("{subsystem}/nvme0n1"), &[], &[]);
            sysfs.add("virtual/other/nvme90", &[("transport", "pcie")], &[]);
            let link = sysfs.path(subsystem).join("nvme90");
            std::os::unix::fs::symlink(sysfs.path("virtual/other/nvme90"), link).unwrap();
            assert_eq!(sysfs.check(&format!("{subsystem}/nvme0n1")), Some(false));

            // Without the attribute the transport is not known.
            let subsystem = "virtual/nvme-subsystem/silent";
            sysfs.add(&format!("{subsystem}/nvme0n1"), &[], &[]);
            sysfs.add("pci0000:00/0000:00:05.0/nvme/nvme91", &[], &[]);
            let link = sysfs.path(subsystem).join("nvme91");
            let silent = sysfs.path("pci0000:00/0000:00:05.0/nvme/nvme91");
            std::os::unix::fs::symlink(silent, link).unwrap();
            assert_eq!(sysfs.check(&format!("{subsystem}/nvme0n1")), Some(false));
        }

        #[test]
        fn holes_in_a_file_show_as_sparse() {
            let run = |logical, physical, length| Range {
                logical,
                physical,
                length,
            };
            assert!(!has_holes(&[], 0));
            assert!(!has_holes(&[run(0, 8, 8)], 8));
            // An odd length rounded up to whole blocks is still full.
            assert!(!has_holes(&[run(0, 8, 8192)], 5000));
            // Preallocated blocks are mapped, though unwritten.
            assert!(!has_holes(&[run(0, 8, 16384)], 16384));
            assert!(!has_holes(&[run(4096, 104, 4096), run(0, 100, 4096)], 8192));
            assert!(has_holes(&[run(8192, 4, 4096)], 12288));
            assert!(has_holes(&[run(0, 8, 4096), run(8192, 16, 4096)], 12288));
            assert!(has_holes(&[run(0, 8, 4096)], 12288));
        }

        #[test]
        fn a_loop_device_whose_image_cannot_be_checked_does_not_pass() {
            let sysfs = Sysfs(tempfile::tempdir().unwrap());
            let image = sysfs.0.path().join("image");
            std::fs::write(&image, vec![0u8; 4096]).unwrap();
            let image = image.to_str().unwrap();
            let deleted = format!("{image} (deleted)");
            for (name, backing_file, sectors) in [
                ("loop-deleted", deleted.as_str(), "8"),
                ("loop-missing", "/nowhere/image", "8"),
                ("loop-other-size", image, "16"),
            ] {
                sysfs.add(
                    &format!("virtual/{name}"),
                    &[
                        ("loop/backing_file", backing_file),
                        ("loop/offset", "0"),
                        ("loop/sizelimit", "0"),
                        ("size", sectors),
                    ],
                    &[],
                );
                assert_eq!(
                    sysfs.check(&format!("virtual/{name}")),
                    Some(false),
                    "{name}"
                );
            }
            sysfs.add("virtual/loop-unreadable", &[("loop/offset", "0")], &[]);
            assert_eq!(sysfs.check("virtual/loop-unreadable"), Some(false));
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{FileFacts, Filesystem, VolumeFacts};
    use std::ffi::CStr;
    use std::fs::File;
    use std::mem::MaybeUninit;
    use std::os::fd::AsRawFd;

    pub(super) fn volume_facts(file: &File) -> Option<VolumeFacts> {
        let mut stat = MaybeUninit::<libc::statfs>::zeroed();
        // SAFETY: `stat` is writable storage for one `statfs` and the
        // descriptor is open.
        if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: fstatfs succeeded and filled the structure.
        let stat = unsafe { stat.assume_init() };
        // SAFETY: the kernel NUL-terminates the type name inside the array.
        let name = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) };
        Some(VolumeFacts {
            filesystem: match name.to_bytes() {
                b"apfs" | b"zfs" => Filesystem::CopyOnWrite,
                _ => Filesystem::Unknown,
            },
            data_journaling: false,
            unproven_layer: false,
        })
    }

    /// Only Windows keeps a file's content in another form elsewhere.
    pub(super) fn external_backing(_file: &File) -> Option<super::RecoverableReason> {
        None
    }

    /// No macOS filesystem is on the allowlist, so no file is ever asked about.
    pub(super) fn file_facts(_file: &File) -> Option<FileFacts> {
        None
    }
}

#[cfg(windows)]
mod platform {
    use super::{Extents, FileFacts, Filesystem, Range, RecoverableReason, VolumeFacts};
    use std::fs::File;
    use std::mem::{size_of, size_of_val};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Wdk::Storage::FileSystem::{
        FileAccessInformation, NtQueryInformationFile, FILE_ACCESS_INFORMATION,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION, ERROR_MORE_DATA,
        ERROR_OBJECT_NOT_EXTERNALLY_BACKED, HANDLE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BusType1394, BusTypeAta, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeNvme, BusTypeRAID,
        BusTypeSas, BusTypeSata, BusTypeScsi, BusTypeSd, BusTypeUfs, BusTypeUsb, BusTypeVirtual,
        GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, FILE_APPEND_DATA,
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_SPARSE_FILE, FILE_WRITE_DATA, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        VOLUME_NAME_GUID,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, FSCTL_GET_COMPRESSION,
        FSCTL_GET_EXTERNAL_BACKING, FSCTL_GET_RETRIEVAL_POINTERS, IOCTL_STORAGE_QUERY_PROPERTY,
        STARTING_VCN_INPUT_BUFFER, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
        VOLUME_DISK_EXTENTS,
    };
    use windows_sys::Win32::System::SystemServices::{FILE_FILE_COMPRESSION, FILE_NAMED_STREAMS};
    use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};

    /// The filesystem's name and capability flags.
    fn volume_information(handle: BorrowedHandle) -> Option<(String, u32)> {
        // MAX_PATH + 1 is the documented maximum for the filesystem name.
        let mut name = [0u16; 261];
        let mut flags = 0u32;
        // SAFETY: `flags` and `name` are writable for the sizes passed; every
        // other output is optional and null.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                handle.as_raw_handle() as HANDLE,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                name.as_mut_ptr(),
                name.len() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        let length = name.iter().position(|&unit| unit == 0)?;
        Some((String::from_utf16_lossy(&name[..length]), flags))
    }

    pub(super) fn volume_facts(file: &File) -> Option<VolumeFacts> {
        let (name, _) = volume_information(file.as_handle())?;
        Some(VolumeFacts {
            filesystem: filesystem(&name),
            data_journaling: false,
            unproven_layer: !backing_allows_in_place(volume_backing(file)),
        })
    }

    /// A volume is judged from its own layers only when it sits on one disk
    /// extent on a bus that carries locally attached drives. Everything else is
    /// refused: unknown, Fibre Channel, iSCSI, NVMe over fabrics, Storage
    /// Spaces, storage class memory (its block translation may write
    /// elsewhere), SSA and ATAPI. Virtual and VHD/VHDX disks pass although the
    /// host's storage cannot be seen. SCSI also covers many virtual disks.
    fn backing_allows_in_place(backing: Option<(i32, u32)>) -> bool {
        const LOCAL: [i32; 13] = [
            BusTypeScsi,
            BusTypeAta,
            BusType1394,
            BusTypeUsb,
            BusTypeRAID,
            BusTypeSas,
            BusTypeSata,
            BusTypeSd,
            BusTypeMmc,
            BusTypeVirtual,
            BusTypeFileBackedVirtual,
            BusTypeNvme,
            BusTypeUfs,
        ];
        matches!(backing, Some((bus, 1)) if LOCAL.contains(&bus))
    }

    /// The device path of the volume holding `handle`, as
    /// `\\.\Volume{GUID}`.
    fn volume_device(handle: BorrowedHandle) -> Option<Vec<u16>> {
        // 32,768 UTF-16 units is the documented maximum extended path length.
        let mut path = vec![0u16; 32_768];
        // SAFETY: `path` is writable for its length and the handle is open.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                handle.as_raw_handle() as HANDLE,
                path.as_mut_ptr(),
                path.len() as u32,
                VOLUME_NAME_GUID,
            )
        } as usize;
        if length == 0 || length >= path.len() {
            return None;
        }
        path.truncate(length);
        // `VOLUME_NAME_GUID` returns `\\?\Volume{GUID}\...`.
        let prefix: Vec<u16> = "\\\\?\\Volume{".encode_utf16().collect();
        if !path.starts_with(&prefix) {
            return None;
        }
        let end = path.iter().position(|&unit| unit == u16::from(b'}'))?;
        let mut device: Vec<u16> = "\\\\.\\".encode_utf16().collect();
        device.extend_from_slice(&path[4..=end]);
        device.push(0);
        Some(device)
    }

    /// The volume's device bus type and disk extent count. `None` when any
    /// query fails.
    fn volume_backing(file: &File) -> Option<(i32, u32)> {
        let device = volume_device(file.as_handle())?;
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        // SAFETY: `device` is NUL-terminated; access 0 asks for device queries
        // only, and sharing every mode lets other openers keep the volume.
        let volume = match unsafe {
            CreateFileW(
                windows::core::PCWSTR(device.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        } {
            Ok(handle) => handle,
            Err(_) => return None,
        };
        let raw: HANDLE = volume.0;
        let result = device_bus_type(raw).zip(volume_disk_extents(raw));
        // SAFETY: `volume` is an owned handle and is not used afterwards.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(volume) };
        result
    }

    fn device_bus_type(volume: HANDLE) -> Option<i32> {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        // A storage descriptor is a few hundred bytes; a descriptor too large
        // for this buffer fails the call and is reported as unknown.
        let mut output = [0u64; 128];
        let mut returned = 0u32;
        // SAFETY: `query` is readable for its size, `output` is writable for
        // its size and aligned, and the call is synchronous.
        let ok = unsafe {
            DeviceIoControl(
                volume,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&query as *const STORAGE_PROPERTY_QUERY).cast(),
                size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                output.as_mut_ptr().cast(),
                size_of_val(&output) as u32,
                &mut returned,
                null_mut(),
            )
        };
        let bus_offset = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
        if ok == 0 || (returned as usize) < bus_offset + size_of::<i32>() {
            return None;
        }
        // SAFETY: the call succeeded and reported at least through the bus
        // type field; the read is unaligned on a byte buffer.
        Some(unsafe {
            std::ptr::read_unaligned((output.as_ptr() as *const u8).add(bus_offset) as *const i32)
        })
    }

    fn volume_disk_extents(volume: HANDLE) -> Option<u32> {
        // SAFETY: all-zero is a valid `VOLUME_DISK_EXTENTS` before the call.
        let mut extents = unsafe { std::mem::zeroed::<VOLUME_DISK_EXTENTS>() };
        let mut returned = 0u32;
        // SAFETY: the output is writable and aligned for its size; the call
        // takes no input and is synchronous.
        let ok = unsafe {
            DeviceIoControl(
                volume,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                null(),
                0,
                (&mut extents as *mut VOLUME_DISK_EXTENTS).cast(),
                size_of::<VOLUME_DISK_EXTENTS>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        (ok != 0 && (returned as usize) >= size_of::<VOLUME_DISK_EXTENTS>())
            .then_some(extents.NumberOfDiskExtents)
    }

    /// Whether the volume says it has no named streams. A failed query is not
    /// such an answer.
    pub(crate) fn lacks_named_streams(node: BorrowedHandle) -> bool {
        volume_information(node).is_some_and(|(_, flags)| flags & FILE_NAMED_STREAMS == 0)
    }

    fn filesystem(name: &str) -> Filesystem {
        match name {
            "NTFS" => Filesystem::Ntfs,
            "ReFS" => Filesystem::CopyOnWrite,
            _ => Filesystem::Unknown,
        }
    }

    pub(super) fn file_facts(file: &File) -> Option<FileFacts> {
        let metadata = file.metadata().ok()?;
        let attributes = metadata.file_attributes();
        let has = |attribute: u32| attributes & attribute != 0;
        let (extents, ranges) = if metadata.len() == 0 {
            (Extents::InBlocks, Vec::new())
        } else {
            clusters(file)?
        };
        Some(FileFacts {
            ranges,
            // Each named stream has its own compression state, which the
            // file attribute does not show.
            compressed: has(FILE_ATTRIBUTE_COMPRESSED) || compressed(file)?,
            sparse: has(FILE_ATTRIBUTE_SPARSE_FILE),
            encrypted: has(FILE_ATTRIBUTE_ENCRYPTED),
            data_journaling: false,
            reparse_point: has(FILE_ATTRIBUTE_REPARSE_POINT),
            extents,
        })
    }

    /// Whether an unbuffered read of this file is served by the device: not for
    /// content in the MFT record, compressed or encrypted.
    pub(crate) fn reads_reach_the_device(file: &File) -> bool {
        let Ok(metadata) = file.metadata() else {
            return false;
        };
        metadata.file_attributes() & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_ENCRYPTED) == 0
            && compressed(file) == Some(false)
            && (metadata.len() == 0
                || clusters(file).is_some_and(|(extents, _)| extents == Extents::InBlocks))
    }

    /// Why content kept outside the file's own clusters rules out an in-place
    /// overwrite (`compact /exe`, WIM boot, reparse points). Opening such a file for writing
    /// expands it into new clusters, so it has to be asked before that.
    pub(super) fn external_backing(file: &File) -> Option<RecoverableReason> {
        let unknown = Some(RecoverableReason::AllocationUnknown);
        // A handle that can write has already expanded the file.
        if !granted_access(file)
            .is_some_and(|access| access & (FILE_WRITE_DATA | FILE_APPEND_DATA) == 0)
        {
            return unknown;
        }
        // A deduplicated or cloud file may stop being a reparse point once it
        // is opened for writing, so this handle has to answer.
        if !file
            .metadata()
            .is_ok_and(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        {
            return unknown;
        }
        // Larger than any provider's description; a longer one still means
        // the file is backed.
        let mut output = [0u64; 8];
        let mut returned = 0u32;
        // SAFETY: the output is writable for the size passed and the call is
        // synchronous.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as HANDLE,
                FSCTL_GET_EXTERNAL_BACKING,
                null(),
                0,
                output.as_mut_ptr().cast(),
                size_of_val(&output) as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok != 0 {
            return Some(RecoverableReason::Compressed);
        }
        backing_from_error(
            std::io::Error::last_os_error()
                .raw_os_error()
                .map(|e| e as u32),
        )
    }

    /// What a failed backing query says about the file.
    fn backing_from_error(error: Option<u32>) -> Option<RecoverableReason> {
        match error {
            Some(ERROR_OBJECT_NOT_EXTERNALLY_BACKED) => None,
            // The volume has no backing service, as on a freshly formatted
            // disk. A file that needs one then still shows its reparse
            // attribute, which was refused above.
            Some(ERROR_INVALID_FUNCTION) => None,
            Some(ERROR_MORE_DATA) => Some(RecoverableReason::Compressed),
            _ => Some(RecoverableReason::AllocationUnknown),
        }
    }

    fn granted_access(file: &File) -> Option<u32> {
        let mut access = FILE_ACCESS_INFORMATION { AccessFlags: 0 };
        // SAFETY: all-zero is a valid IO_STATUS_BLOCK.
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        // SAFETY: the output is the structure this information class fills,
        // passed with its own size.
        let result = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle() as HANDLE,
                &mut status,
                (&mut access as *mut FILE_ACCESS_INFORMATION).cast(),
                size_of::<FILE_ACCESS_INFORMATION>() as u32,
                FileAccessInformation,
            )
        };
        (result >= 0).then_some(access.AccessFlags)
    }

    fn compressed(file: &File) -> Option<bool> {
        compression_state(
            volume_information(file.as_handle()).map(|(_, flags)| flags),
            || compression_format(file),
        )
    }

    /// A failed compression query means "not compressed" only on a volume that
    /// says it cannot compress files, such as FAT.
    fn compression_state(
        volume_flags: Option<u32>,
        format: impl FnOnce() -> Option<u16>,
    ) -> Option<bool> {
        if volume_flags.is_some_and(|flags| flags & FILE_FILE_COMPRESSION == 0) {
            return Some(false);
        }
        format().map(|format| format != 0)
    }

    fn compression_format(file: &File) -> Option<u16> {
        let mut format = 0u16;
        let mut returned = 0u32;
        // SAFETY: the output is one writable USHORT, as the control code
        // requires, and the call is synchronous.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as HANDLE,
                FSCTL_GET_COMPRESSION,
                null(),
                0,
                (&mut format as *mut u16).cast(),
                size_of::<u16>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        (ok != 0).then_some(format)
    }

    /// Adds the runs of clusters in one `RETRIEVAL_POINTERS_BUFFER`, read as
    /// 64-bit words: the extent count, the starting VCN, then a next VCN and
    /// an LCN per extent. Returns the VCN after the last extent.
    fn append_ranges(words: &[u64], ranges: &mut Vec<Range>) -> Option<u64> {
        let count = (*words.first()? & u64::from(u32::MAX)) as usize;
        let mut vcn = *words.get(1)?;
        for pair in words
            .get(2..)?
            .get(..count.checked_mul(2)?)?
            .chunks_exact(2)
        {
            let (next, lcn) = (pair[0], pair[1]);
            // LCN -1 is a hole: no cluster holds it.
            if lcn != u64::MAX {
                ranges.push(Range {
                    logical: vcn,
                    physical: lcn,
                    length: next.checked_sub(vcn)?,
                });
            }
            vcn = next;
        }
        Some(vcn)
    }

    /// The file's clusters. A non-empty stream without any lives in its MFT
    /// record.
    fn clusters(file: &File) -> Option<(Extents, Vec<Range>)> {
        let mut input = STARTING_VCN_INPUT_BUFFER { StartingVcn: 0 };
        let mut ranges = Vec::new();
        loop {
            // Room for 32 extents per call; the loop reads as many as there are.
            let mut output = [0u64; 2 + 2 * 32];
            let mut returned = 0u32;
            // SAFETY: the input is the documented structure, the output is
            // writable and aligned for the size passed, and the call is
            // synchronous.
            let ok = unsafe {
                DeviceIoControl(
                    file.as_raw_handle() as HANDLE,
                    FSCTL_GET_RETRIEVAL_POINTERS,
                    (&input as *const STARTING_VCN_INPUT_BUFFER).cast(),
                    size_of::<STARTING_VCN_INPUT_BUFFER>() as u32,
                    output.as_mut_ptr().cast(),
                    size_of_val(&output) as u32,
                    &mut returned,
                    null_mut(),
                )
            };
            if ok != 0 {
                append_ranges(&output, &mut ranges)?;
                return Some((Extents::InBlocks, ranges));
            }
            match std::io::Error::last_os_error().raw_os_error()? as u32 {
                ERROR_MORE_DATA => {
                    let next = i64::try_from(append_ranges(&output, &mut ranges)?).ok()?;
                    if next <= input.StartingVcn {
                        return None;
                    }
                    input.StartingVcn = next;
                }
                ERROR_HANDLE_EOF if input.StartingVcn == 0 => {
                    return Some((Extents::InMetadata, ranges))
                }
                _ => return None,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn maps_filesystem_type_names() {
            assert_eq!(filesystem("NTFS"), Filesystem::Ntfs);
            assert_eq!(filesystem("ReFS"), Filesystem::CopyOnWrite);
            for name in ["FAT32", "exFAT", "CDFS", "ntfs"] {
                assert_eq!(filesystem(name), Filesystem::Unknown, "{name}");
            }
        }

        #[test]
        fn only_a_clear_answer_means_the_file_is_not_backed() {
            use windows_sys::Win32::Foundation::{
                ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_MORE_DATA,
                ERROR_OBJECT_NOT_EXTERNALLY_BACKED,
            };
            for (error, expected) in [
                (Some(ERROR_OBJECT_NOT_EXTERNALLY_BACKED), None),
                (Some(ERROR_INVALID_FUNCTION), None),
                (Some(ERROR_MORE_DATA), Some(RecoverableReason::Compressed)),
                (
                    Some(ERROR_ACCESS_DENIED),
                    Some(RecoverableReason::AllocationUnknown),
                ),
                (None, Some(RecoverableReason::AllocationUnknown)),
            ] {
                assert_eq!(backing_from_error(error), expected, "{error:?}");
            }
        }

        #[test]
        fn a_failed_compression_query_counts_only_where_nothing_can_be_compressed() {
            let supported = Some(FILE_FILE_COMPRESSION);
            for (flags, format, expected) in [
                (Some(0), None, Some(false)),
                (supported, Some(0), Some(false)),
                (supported, Some(2), Some(true)),
                (supported, None, None),
                (None, Some(2), Some(true)),
                (None, None, None),
            ] {
                assert_eq!(
                    compression_state(flags, || format),
                    expected,
                    "{flags:?} {format:?}"
                );
            }
        }

        #[test]
        fn only_single_extent_volumes_on_a_local_bus_are_judged() {
            // Values of STORAGE_BUS_TYPE. 20 is BusTypeNvmeof, which these
            // bindings do not define yet.
            let local = [
                (1, "SCSI"),
                (3, "ATA"),
                (4, "1394"),
                (7, "USB"),
                (8, "RAID"),
                (10, "SAS"),
                (11, "SATA"),
                (12, "SD"),
                (13, "MMC"),
                (14, "virtual"),
                (15, "file backed virtual"),
                (17, "NVMe"),
                (19, "UFS"),
            ];
            for bus in (-1..=127).chain([1000]) {
                let name = local.iter().find(|(value, _)| *value == bus);
                assert_eq!(
                    backing_allows_in_place(Some((bus, 1))),
                    name.is_some(),
                    "bus {bus} {name:?}"
                );
            }
            assert!(!backing_allows_in_place(Some((17, 2))));
            assert!(!backing_allows_in_place(Some((17, 0))));
            assert!(!backing_allows_in_place(None));
        }

        #[test]
        fn a_reparse_point_on_the_inspected_handle_is_not_in_place() {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("target");
            std::fs::write(&path, [0x5A; 5000]).unwrap();
            let inspect = || {
                File::options()
                    .read(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)
                    .unwrap()
            };
            assert_eq!(external_backing(&inspect()), None);
            crate::test_support::mark_as_reparse_point(&path);
            assert_eq!(
                external_backing(&inspect()),
                Some(RecoverableReason::AllocationUnknown)
            );
        }

        #[test]
        fn reads_runs_of_clusters_from_the_retrieval_pointers() {
            // Two extents from VCN 0: clusters 100..104, then a hole up to 10.
            let buffer = [2, 0, 4, 100, 10, u64::MAX];
            let mut ranges = Vec::new();
            assert_eq!(append_ranges(&buffer, &mut ranges), Some(10));
            assert_eq!(
                ranges,
                [Range {
                    logical: 0,
                    physical: 100,
                    length: 4
                }]
            );
            assert_eq!(append_ranges(&[9, 0, 4, 100], &mut ranges), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RecoverableReason as Reason;

    fn volume(filesystem: Filesystem) -> VolumeFacts {
        VolumeFacts {
            filesystem,
            data_journaling: false,
            unproven_layer: false,
        }
    }

    fn plain_file() -> FileFacts {
        FileFacts {
            ranges: Vec::new(),
            compressed: false,
            sparse: false,
            encrypted: false,
            data_journaling: false,
            reparse_point: false,
            extents: Extents::InBlocks,
        }
    }

    fn not_in_place(reason: Reason) -> OverwriteExpectation {
        OverwriteExpectation::NotInPlace(reason)
    }

    #[test]
    fn only_allowlisted_filesystems_overwrite_in_place() {
        for filesystem in [Filesystem::Ext, Filesystem::Xfs, Filesystem::Ntfs] {
            assert_eq!(
                decide_volume(Some(volume(filesystem))),
                OverwriteExpectation::InPlace,
                "{filesystem:?}"
            );
        }
        assert_eq!(
            decide_volume(Some(volume(Filesystem::CopyOnWrite))),
            not_in_place(Reason::FilesystemNotInPlace)
        );
        assert_eq!(
            decide_volume(Some(volume(Filesystem::Unknown))),
            not_in_place(Reason::FilesystemUnknown)
        );
    }

    #[test]
    fn a_failed_query_is_allocation_unknown() {
        assert_eq!(decide_volume(None), not_in_place(Reason::AllocationUnknown));
        assert_eq!(
            decide_file(|| None),
            not_in_place(Reason::AllocationUnknown)
        );
    }

    #[test]
    fn volume_exceptions_downgrade() {
        assert_eq!(
            decide_volume(Some(VolumeFacts {
                data_journaling: true,
                ..volume(Filesystem::Ext)
            })),
            not_in_place(Reason::DataJournaling)
        );
        assert_eq!(
            decide_volume(Some(VolumeFacts {
                unproven_layer: true,
                ..volume(Filesystem::Ext)
            })),
            not_in_place(Reason::FilesystemUnknown)
        );
    }

    #[test]
    fn file_exceptions_downgrade() {
        let file = plain_file;
        for (facts, reason) in [
            (
                FileFacts {
                    compressed: true,
                    ..file()
                },
                Reason::Compressed,
            ),
            (
                FileFacts {
                    sparse: true,
                    ..file()
                },
                Reason::Sparse,
            ),
            (
                FileFacts {
                    encrypted: true,
                    ..file()
                },
                Reason::Encrypted,
            ),
            (
                FileFacts {
                    data_journaling: true,
                    ..file()
                },
                Reason::DataJournaling,
            ),
            (
                FileFacts {
                    reparse_point: true,
                    ..file()
                },
                Reason::AllocationUnknown,
            ),
            (
                FileFacts {
                    extents: Extents::Shared,
                    ..file()
                },
                Reason::SharedExtents,
            ),
            (
                FileFacts {
                    extents: Extents::Compressed,
                    ..file()
                },
                Reason::Compressed,
            ),
            (
                FileFacts {
                    extents: Extents::Encrypted,
                    ..file()
                },
                Reason::Encrypted,
            ),
            (
                FileFacts {
                    extents: Extents::InMetadata,
                    ..file()
                },
                Reason::StoredInMetadata,
            ),
            (
                FileFacts {
                    extents: Extents::Unknown,
                    ..file()
                },
                Reason::AllocationUnknown,
            ),
        ] {
            assert_eq!(
                decide_file(|| Some(facts.clone())),
                not_in_place(reason),
                "{facts:?}"
            );
        }
        assert_eq!(decide_file(|| Some(file())), OverwriteExpectation::InPlace);
    }

    #[test]
    fn the_volume_answer_wins_without_querying_the_file() {
        assert_eq!(
            record(
                not_in_place(Reason::FilesystemNotInPlace),
                Backing(None),
                || panic!("the file must not be queried")
            ),
            Err(Reason::FilesystemNotInPlace)
        );
    }

    fn run(logical: u64, physical: u64, length: u64) -> Range {
        Range {
            logical,
            physical,
            length,
        }
    }

    fn facts_at(ranges: &[Range]) -> FileFacts {
        FileFacts {
            ranges: ranges.to_vec(),
            ..plain_file()
        }
    }

    /// `record` then `compare`, on an allowlisted volume that stays one.
    fn answer(before: Option<FileFacts>, after: Option<FileFacts>) -> OverwriteExpectation {
        let recorded = record(OverwriteExpectation::InPlace, Backing(None), || before);
        compare(recorded, OverwriteExpectation::InPlace, || after)
    }

    fn recorded(path: &std::path::Path) -> BeforeWrite {
        record_before_write(&File::open(path).unwrap(), Backing(None)).unwrap()
    }

    #[test]
    fn after_sync_refuses_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        std::fs::write(&first, [0x5A; 5000]).unwrap();
        std::fs::write(&second, [0x5A; 5000]).unwrap();
        let before = recorded(&first);
        assert_eq!(before.len(), 5000);
        assert_eq!(
            before.after_sync(&File::open(&second).unwrap()),
            not_in_place(Reason::AllocationUnknown)
        );
    }

    /// Also within the last block, where no new block shows the change.
    #[test]
    fn after_sync_refuses_a_changed_length() {
        let dir = tempfile::tempdir().unwrap();
        for length in [5001, 4999] {
            let path = dir.path().join(length.to_string());
            std::fs::write(&path, [0x5A; 5000]).unwrap();
            let before = recorded(&path);
            let file = File::options().write(true).open(&path).unwrap();
            file.set_len(length).unwrap();
            assert_eq!(
                before.after_sync(&File::open(&path).unwrap()),
                not_in_place(Reason::OverwriteIncomplete),
                "{length}"
            );
        }
    }

    #[test]
    fn a_backing_answer_is_kept_only_for_the_same_file() {
        assert_eq!(backing_if_same(None, Some(true)).0, None);
        assert_eq!(
            backing_if_same(Some(Reason::Compressed), Some(true)).0,
            Some(Reason::Compressed)
        );
        for same in [Some(false), None] {
            assert_eq!(
                backing_if_same(None, same).0,
                Some(Reason::AllocationUnknown),
                "{same:?}"
            );
            assert_eq!(
                backing_if_same(Some(Reason::Compressed), same).0,
                Some(Reason::AllocationUnknown),
                "{same:?}"
            );
        }
    }

    #[test]
    fn a_volume_that_changes_during_the_run_is_never_in_place() {
        let ranges = [run(0, 100, 8)];
        let recorded = record(OverwriteExpectation::InPlace, Backing(None), || {
            Some(facts_at(&ranges))
        });
        assert_eq!(
            compare(recorded, not_in_place(Reason::FilesystemUnknown), || Some(
                facts_at(&ranges)
            )),
            not_in_place(Reason::FilesystemUnknown)
        );
        let recorded = record(OverwriteExpectation::InPlace, Backing(None), || None);
        assert_eq!(
            compare(recorded, OverwriteExpectation::InPlace, || {
                Some(facts_at(&ranges))
            }),
            not_in_place(Reason::AllocationUnknown)
        );
    }

    #[test]
    fn split_or_merged_extents_over_the_same_blocks_have_not_moved() {
        let merged = [run(0, 100, 8)];
        let split = [run(4, 104, 4), run(0, 100, 4)];
        assert_eq!(normalize(split.to_vec()), merged);
        assert_eq!(
            answer(Some(facts_at(&split)), Some(facts_at(&merged))),
            OverwriteExpectation::InPlace
        );
    }

    #[test]
    fn any_change_of_the_physical_ranges_is_not_in_place() {
        for (before, after) in [
            // The XFS case: same length, other blocks.
            (vec![run(0, 100, 8)], vec![run(0, 200, 8)]),
            (vec![run(0, 100, 8)], vec![run(0, 100, 4), run(4, 200, 4)]),
            // A filled hole.
            (
                vec![run(0, 100, 4)],
                vec![run(0, 100, 4), run(4, 104, 4), run(8, 300, 1)],
            ),
            (vec![run(0, 100, 8)], vec![]),
        ] {
            assert_eq!(
                answer(Some(facts_at(&before)), Some(facts_at(&after))),
                not_in_place(Reason::SharedExtents),
                "{before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn a_failed_query_before_or_after_the_write_is_never_in_place() {
        let unchanged = facts_at(&[run(0, 100, 8)]);
        assert_eq!(
            answer(None, Some(unchanged.clone())),
            not_in_place(Reason::AllocationUnknown)
        );
        assert_eq!(
            answer(Some(unchanged), None),
            not_in_place(Reason::AllocationUnknown)
        );
    }

    #[test]
    fn what_was_found_before_or_after_the_write_stays() {
        let shared = FileFacts {
            extents: Extents::Shared,
            ..plain_file()
        };
        assert_eq!(
            answer(Some(shared.clone()), Some(plain_file())),
            not_in_place(Reason::SharedExtents)
        );
        assert_eq!(
            answer(Some(plain_file()), Some(shared)),
            not_in_place(Reason::SharedExtents)
        );
        let externally_backed = record(
            OverwriteExpectation::InPlace,
            Backing(Some(Reason::Compressed)),
            || Some(plain_file()),
        );
        assert_eq!(
            compare(externally_backed, OverwriteExpectation::InPlace, || Some(
                plain_file()
            )),
            not_in_place(Reason::Compressed)
        );
        // The volume's reason comes first.
        assert_eq!(
            record(
                not_in_place(Reason::FilesystemNotInPlace),
                Backing(Some(Reason::Compressed)),
                || None
            ),
            Err(Reason::FilesystemNotInPlace)
        );
    }
}

/// Real queries against the disposable machine's own filesystem. btrfs, XFS
/// reflinks, device layers and `data=journal` need the prepared images of
/// `on_prepared_images`.
#[cfg(all(test, feature = "disposable-tests"))]
mod real_disk_tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};

    fn create(path: &Path, len: usize) {
        let mut file = File::create_new(path).unwrap();
        file.write_all(&vec![0x5A; len]).unwrap();
        file.sync_all().unwrap();
    }

    fn open_rw(path: &Path) -> File {
        File::options().read(true).write(true).open(path).unwrap()
    }

    fn open_with_check(path: &Path) -> OpenedForWrite {
        let read_only = File::open(path).unwrap();
        open_for_overwrite(
            &read_only,
            || Ok::<_, std::io::Error>(open_rw(path)),
            std::convert::identity,
        )
        .unwrap()
    }

    /// The whole call order: inspect without write access, open for writing,
    /// record, overwrite in place, sync, compare.
    fn overwrite_and_answer(path: &Path) -> OverwriteExpectation {
        let (mut file, before) = open_with_check(path).into_parts();
        let len = file.metadata().unwrap().len() as usize;
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&vec![0xA5; len]).unwrap();
        file.sync_all().unwrap();
        before.after_sync(&file)
    }

    fn plain(len: usize) -> (tempfile::TempDir, PathBuf) {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target");
        create(&path, len);
        (dir, path)
    }

    /// The CI temporary directories are on ext4, NTFS and APFS.
    #[test]
    fn a_plain_file_gets_the_platform_filesystem_answer() {
        let (_dir, path) = plain(1024 * 1024);
        let expected = if cfg!(target_os = "macos") {
            OverwriteExpectation::NotInPlace(RecoverableReason::FilesystemNotInPlace)
        } else {
            OverwriteExpectation::InPlace
        };
        assert_eq!(volume_expectation(&File::open(&path).unwrap()), expected);
        assert_eq!(overwrite_and_answer(&path), expected);
    }

    /// A backing answer belongs to the handle it was taken from; once the
    /// opener returns another file it must not pass for that file.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_backing_from_another_file_is_not_used() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        create(&first, 1024 * 1024);
        create(&second, 1024 * 1024);
        let read_only = File::open(&first).unwrap();
        let opened = open_for_overwrite(
            &read_only,
            || Ok::<_, std::io::Error>(open_rw(&second)),
            std::convert::identity,
        )
        .unwrap();
        assert_eq!(
            opened.before.ranges,
            Err(RecoverableReason::AllocationUnknown)
        );
    }

    /// The volume is asked again after the sync: a volume that does not allow
    /// in-place writes cannot pass on the answer taken before the write.
    #[cfg(target_os = "linux")]
    #[test]
    fn after_sync_rechecks_the_volume() {
        crate::test_support::require_disposable();
        // tmpfs is not on the allowlist, while a recorded empty file has no
        // extents to compare.
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        let path = dir.path().join("target");
        create(&path, 0);
        let file = File::open(&path).unwrap();
        let mut recorded = record_before_write(&file, Backing(None)).unwrap();
        recorded.ranges = Ok(Vec::new());
        assert_eq!(
            recorded.after_sync(&file),
            OverwriteExpectation::NotInPlace(RecoverableReason::FilesystemUnknown)
        );
    }

    /// A file that was sparse before the overwrite keeps the Sparse reason,
    /// including a gap at the end. Dense, odd-length, preallocated and empty
    /// files stay in place.
    #[cfg(target_os = "linux")]
    #[test]
    fn sparse_files_report_sparse_and_dense_ones_stay_in_place() {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let sparse_end = dir.path().join("sparse-end");
        let sparse_middle = dir.path().join("sparse-middle");
        let dense = dir.path().join("dense");
        let odd = dir.path().join("odd");
        let preallocated = dir.path().join("preallocated");
        let empty = dir.path().join("empty");

        create(&sparse_end, 4096);
        File::options()
            .write(true)
            .open(&sparse_end)
            .unwrap()
            .set_len(12288)
            .unwrap();
        let mut middle = File::create_new(&sparse_middle).unwrap();
        middle.write_all(&vec![0x5A; 4096]).unwrap();
        middle.seek(SeekFrom::Start(8192)).unwrap();
        middle.write_all(&vec![0x5A; 4096]).unwrap();
        middle.sync_all().unwrap();
        drop(middle);
        create(&dense, 8192);
        create(&odd, 5000);
        let preallocated_file = File::create_new(&preallocated).unwrap();
        rustix::fs::fallocate(
            &preallocated_file,
            rustix::fs::FallocateFlags::empty(),
            0,
            16384,
        )
        .unwrap();
        preallocated_file.sync_all().unwrap();
        drop(preallocated_file);
        create(&empty, 0);

        for path in [&sparse_end, &sparse_middle] {
            assert_eq!(
                overwrite_and_answer(path),
                OverwriteExpectation::NotInPlace(RecoverableReason::Sparse),
                "{}",
                path.display()
            );
        }
        for path in [&dense, &odd, &preallocated, &empty] {
            assert_eq!(
                overwrite_and_answer(path),
                OverwriteExpectation::InPlace,
                "{}",
                path.display()
            );
        }
    }

    #[cfg(windows)]
    mod ntfs {
        use super::*;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::Ioctl::{FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE};
        use windows_sys::Win32::System::IO::DeviceIoControl;

        fn control(path: &Path, code: u32, input: &[u8]) {
            let file = open_rw(path);
            let mut returned = 0u32;
            // SAFETY: the input buffer is readable for its length and there is
            // no output.
            let ok = unsafe {
                DeviceIoControl(
                    file.as_raw_handle() as HANDLE,
                    code,
                    input.as_ptr().cast(),
                    input.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        }

        fn not_in_place(reason: RecoverableReason) -> OverwriteExpectation {
            OverwriteExpectation::NotInPlace(reason)
        }

        fn before_of(path: &Path) -> BeforeWrite {
            open_with_check(path).into_parts().1
        }

        #[test]
        fn a_small_file_lives_in_the_mft() {
            let (_dir, path) = plain(100);
            assert_eq!(
                overwrite_and_answer(&path),
                not_in_place(RecoverableReason::StoredInMetadata)
            );
        }

        #[test]
        fn a_compressed_file_is_recognised() {
            let (_dir, path) = plain(1024 * 1024);
            // COMPRESSION_FORMAT_DEFAULT
            control(&path, FSCTL_SET_COMPRESSION, &1u16.to_le_bytes());
            assert_eq!(
                overwrite_and_answer(&path),
                not_in_place(RecoverableReason::Compressed)
            );
        }

        #[test]
        fn a_sparse_file_is_recognised() {
            let (_dir, path) = plain(1024 * 1024);
            control(&path, FSCTL_SET_SPARSE, &[]);
            assert_eq!(
                overwrite_and_answer(&path),
                not_in_place(RecoverableReason::Sparse)
            );
        }

        #[test]
        fn a_wof_compressed_file_is_found_before_it_is_opened_for_writing() {
            let (_dir, path) = plain(1024 * 1024);
            let compact = std::process::Command::new("compact")
                .args(["/c", "/exe:lzx"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(compact.status.success(), "{compact:?}");

            assert_eq!(
                overwrite_and_answer(&path),
                not_in_place(RecoverableReason::Compressed)
            );
            // Why the check must come first: after the open for writing the
            // file no longer shows that it was compressed.
            let (_, before) = open_with_check(&path).into_parts();
            assert!(before.ranges.is_ok(), "{before:?}");
        }

        #[test]
        fn a_handle_with_write_access_cannot_answer_for_the_backing() {
            let (_dir, path) = plain(1024 * 1024);
            assert!(before_of(&path).ranges.is_ok());
            let write_handle = open_rw(&path);
            let opened = open_for_overwrite(
                &write_handle,
                || Ok::<_, std::io::Error>(open_rw(&path)),
                std::convert::identity,
            )
            .unwrap();
            assert_eq!(
                opened.before.ranges,
                Err(RecoverableReason::AllocationUnknown)
            );
        }
    }

    /// Images mounted by `scripts/storage-images.sh`, which also sets
    /// `KNOCKKNOCK_IMAGES`.
    #[cfg(target_os = "linux")]
    mod on_prepared_images {
        use super::*;

        fn mounted(name: &str) -> PathBuf {
            crate::test_support::require_disposable();
            let images =
                std::env::var_os("KNOCKKNOCK_IMAGES").expect("run scripts/storage-images.sh first");
            let dir = Path::new(&images).join(name);
            assert!(dir.is_dir(), "{} is not prepared", dir.display());
            dir
        }

        fn answer_on(name: &str) -> OverwriteExpectation {
            let path = mounted(name).join("target");
            create(&path, 1024 * 1024);
            let answer = overwrite_and_answer(&path);
            std::fs::remove_file(path).unwrap();
            answer
        }

        const IN_PLACE: OverwriteExpectation = OverwriteExpectation::InPlace;
        const fn not_in_place(reason: RecoverableReason) -> OverwriteExpectation {
            OverwriteExpectation::NotInPlace(reason)
        }
        const UNKNOWN: OverwriteExpectation = not_in_place(RecoverableReason::FilesystemUnknown);

        /// Nothing is shared any more once the clone is gone, yet XFS still
        /// holds a copy-on-write reservation and writes to new blocks.
        #[test]
        #[ignore = "needs scripts/storage-images.sh"]
        fn an_xfs_copy_on_write_reservation_moves_the_blocks() {
            let dir = mounted("xfs");
            let (original, clone) = (dir.join("original"), dir.join("clone"));
            create(&original, 64 * 1024);
            let copy = File::create_new(&clone).unwrap();
            rustix::fs::ioctl_ficlone(&copy, File::open(&original).unwrap()).unwrap();
            copy.sync_all().unwrap();
            // An open handle would keep the clone, and the sharing, alive.
            drop(copy);
            let mut file = open_rw(&original);
            file.seek(SeekFrom::Start(100)).unwrap();
            file.write_all(b"X").unwrap();
            file.sync_all().unwrap();
            drop(file);
            std::fs::remove_file(&clone).unwrap();
            File::open(&dir).unwrap().sync_all().unwrap();

            // Nothing shows before the write. XFS drops the clone's references
            // in the background, so give it a moment: 30 s is a generous limit
            // for work that takes milliseconds.
            let mut attempts = 0;
            let opened = loop {
                let read_only = File::open(&original).unwrap();
                let opened = open_for_overwrite(
                    &read_only,
                    || Ok::<_, std::io::Error>(open_rw(&original)),
                    std::convert::identity,
                )
                .unwrap();
                drop(read_only);
                if opened.before.ranges.is_ok() || attempts == 300 {
                    break opened;
                }
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            };
            assert!(
                opened.before.ranges.is_ok(),
                "after {attempts} waits: {:?}",
                opened.before
            );
            println!("shared flag gone after {attempts} waits");
            let (mut file, before) = opened.into_parts();
            file.seek(SeekFrom::Start(0)).unwrap();
            file.write_all(&vec![0xA5; 64 * 1024]).unwrap();
            file.sync_all().unwrap();
            assert_eq!(
                before.after_sync(&file),
                not_in_place(RecoverableReason::SharedExtents)
            );
            std::fs::remove_file(original).unwrap();
        }

        #[test]
        #[ignore = "needs scripts/storage-images.sh"]
        fn ext4_and_xfs_images_on_an_ext4_host_overwrite_in_place() {
            for name in ["ext4", "xfs"] {
                assert_eq!(answer_on(name), IN_PLACE, "{name}");
            }
        }

        #[test]
        #[ignore = "needs scripts/storage-images.sh"]
        fn images_that_cannot_be_judged_are_unknown() {
            for name in ["on-xfs", "deleted-image", "xfs-rt"] {
                assert_eq!(answer_on(name), UNKNOWN, "{name}");
            }
            assert_eq!(
                answer_on("data-journal"),
                not_in_place(RecoverableReason::DataJournaling)
            );
        }

        #[test]
        #[ignore = "needs scripts/storage-images.sh"]
        fn only_known_device_layers_overwrite_in_place() {
            for name in ["lv-linear", "md-raid1"] {
                assert_eq!(answer_on(name), IN_PLACE, "{name}");
            }
            // lv-cache last: WSL cannot prepare it.
            for name in ["lv-thin", "lv-origin", "lv-raid1", "md-raid5", "lv-cache"] {
                assert_eq!(answer_on(name), UNKNOWN, "{name}");
            }
        }
    }
}
