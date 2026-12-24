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

/// What a handle without write access showed about the file's content being
/// kept outside the file, as with Windows `compact /exe`. Only
/// [`inspect_backing`] makes one for a file.
#[derive(Debug)]
#[must_use]
pub struct Backing(Option<RecoverableReason>);

impl Backing {
    /// External backing covers the main stream only.
    #[cfg(windows)]
    pub(crate) fn named_stream() -> Self {
        Self(None)
    }
}

/// Must run before the file (or one of its streams) is opened for writing:
/// that open moves externally backed content into new clusters and leaves the
/// old ones behind. On Windows a handle with write access is answered with
/// `AllocationUnknown`.
///
/// The caller must refuse network targets first.
pub fn inspect_backing(read_only: &File) -> Backing {
    Backing(platform::external_backing(read_only))
}

/// What was recorded about one file before the first write.
#[derive(Debug)]
#[must_use]
pub struct BeforeWrite(Result<Vec<Range>, RecoverableReason>);

/// Record where the file's content is, on the handle that will overwrite it
/// and before its first write.
///
/// The caller must refuse network targets first.
pub fn record_before_write(file: &File, backing: Backing) -> BeforeWrite {
    BeforeWrite(record(volume_expectation(file), backing, || {
        platform::file_facts(file)
    }))
}

impl BeforeWrite {
    /// The answer for the file, after the last pass was synced. `InPlace` only
    /// if nothing was against it before and the content did not move.
    pub fn after_sync(self, file: &File) -> OverwriteExpectation {
        compare(self.0, || platform::file_facts(file))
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
    let found = decide_file(volume, || {
        facts().inspect(|facts| ranges = Some(normalize(facts.ranges.clone())))
    });
    match found {
        NotInPlace(reason) => Err(reason),
        OverwriteExpectation::InPlace => ranges.ok_or(RecoverableReason::AllocationUnknown),
    }
}

fn compare(
    before: Result<Vec<Range>, RecoverableReason>,
    facts: impl FnOnce() -> Option<FileFacts>,
) -> OverwriteExpectation {
    let both = before.and_then(|before| {
        let after = record(OverwriteExpectation::InPlace, Backing(None), facts)?;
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

/// Whether the node's volume says it has no named streams.
#[cfg(windows)]
pub(crate) fn lacks_named_streams(node: std::os::windows::io::BorrowedHandle) -> bool {
    platform::lacks_named_streams(node)
}

/// Whether an unbuffered read of this file is served by the device: not for
/// content in the MFT record, compressed or encrypted.
#[cfg(windows)]
pub(crate) fn reads_reach_the_device(file: &File) -> bool {
    platform::reads_reach_the_device(file)
}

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

fn decide_file(
    volume: OverwriteExpectation,
    facts: impl FnOnce() -> Option<FileFacts>,
) -> OverwriteExpectation {
    use RecoverableReason as Reason;
    if volume != OverwriteExpectation::InPlace {
        return volume;
    }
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
        let (device, name) = find_mount(&mountinfo, mount_id)?;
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
            facts.unproven_layer = !layers_in_place(&sysfs)?;
        }
        Some(facts)
    }

    /// `(major:minor, filesystem type)` of the mount with this ID.
    fn find_mount<'a>(mountinfo: &'a str, mount_id: &str) -> Option<(&'a str, &'a str)> {
        let line = mountinfo
            .lines()
            .find(|line| line.split(' ').next() == Some(mount_id))?;
        let (mount, filesystem) = line.split_once(" - ")?;
        Some((mount.split(' ').nth(2)?, filesystem.split(' ').next()?))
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

    /// Device-mapper targets known to write in place: plain LVM volumes,
    /// dm-crypt, multipath and partition mappings. Every LVM device with a
    /// suffix (thin pool, VDO pool, snapshot, cache parts) is something else.
    fn dm_passes(uuid: &str) -> bool {
        if let Some(ids) = uuid.strip_prefix("LVM-") {
            return !ids.is_empty() && !ids.contains('-');
        }
        let partition = uuid
            .strip_prefix("part")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        (uuid.starts_with("CRYPT-") || uuid.starts_with("mpath-") || partition)
            && !["-tpool", "-vpool", "-real", "-cow"]
                .iter()
                .any(|suffix| uuid.ends_with(suffix))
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
        let passes = if dm {
            dm_passes(&attribute(&device, "dm/uuid", "")?)
        } else if md {
            md_passes(&device)?
        } else {
            // Of the devices without hardware behind them, only the kinds
            // above are understood.
            !device
                .components()
                .any(|part| part.as_os_str() == "virtual")
        };
        if !passes {
            return Some(false);
        }
        let mut below = 0;
        match std::fs::read_dir(device.join("slaves")) {
            Ok(slaves) => {
                for slave in slaves {
                    if !layers_in_place(&slave.ok()?.path())? {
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
        let (extents, ranges) = if file.metadata().ok()?.len() == 0 {
            (Extents::InBlocks, Vec::new())
        } else {
            map_extents(file)?
        };
        Some(FileFacts {
            ranges,
            // Compression and encryption show in the extent flags. A hole has
            // no old content, so a sparse file needs no downgrade here.
            compressed: false,
            sparse: false,
            encrypted: false,
            data_journaling: flags.contains(IFlags::JOURNALING),
            reparse_point: false,
            extents,
        })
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
                 229 82 7:0 / /mnt/m rw,relatime shared:5 - ext4 /dev/loop0 rw\n";
            assert_eq!(find_mount(mountinfo, "229"), Some(("7:0", "ext4")));
            assert_eq!(find_mount(mountinfo, "22"), Some(("8:2", "ext4")));
            assert_eq!(find_mount(mountinfo, "2"), None);
            assert!(journals_data("rw\ndata=journal\nbarrier\n"));
            assert!(!journals_data("rw\ndata=ordered\n"));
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
                "CRYPT-x-real",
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
                "virtual/md-degraded",
                "virtual/md5",
                "virtual/md-reshaping",
            ] {
                assert_eq!(sysfs.check(name), Some(false), "{name}");
            }
            assert_eq!(sysfs.check("missing"), None);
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
        ERROR_HANDLE_EOF, ERROR_MORE_DATA, ERROR_OBJECT_NOT_EXTERNALLY_BACKED, HANDLE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetVolumeInformationByHandleW, FILE_APPEND_DATA, FILE_ATTRIBUTE_COMPRESSED,
        FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
        FILE_WRITE_DATA,
    };
    use windows_sys::Win32::System::Ioctl::{
        FSCTL_GET_COMPRESSION, FSCTL_GET_EXTERNAL_BACKING, FSCTL_GET_RETRIEVAL_POINTERS,
        STARTING_VCN_INPUT_BUFFER,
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
            unproven_layer: false,
        })
    }

    /// Whether the volume says it has no named streams. A failed query is not
    /// such an answer.
    pub(super) fn lacks_named_streams(node: BorrowedHandle) -> bool {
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

    pub(super) fn reads_reach_the_device(file: &File) -> bool {
        let Ok(metadata) = file.metadata() else {
            return false;
        };
        metadata.file_attributes() & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_ENCRYPTED) == 0
            && compressed(file) == Some(false)
            && (metadata.len() == 0
                || clusters(file).is_some_and(|(extents, _)| extents == Extents::InBlocks))
    }

    /// Why content kept outside the file's own clusters rules out an in-place
    /// overwrite (`compact /exe`, WIM boot). Opening such a file for writing
    /// expands it into new clusters, so it has to be asked before that.
    pub(super) fn external_backing(file: &File) -> Option<RecoverableReason> {
        let unknown = Some(RecoverableReason::AllocationUnknown);
        // A handle that can write has already expanded the file.
        if !granted_access(file)
            .is_some_and(|access| access & (FILE_WRITE_DATA | FILE_APPEND_DATA) == 0)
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
        match std::io::Error::last_os_error()
            .raw_os_error()
            .map(|e| e as u32)
        {
            Some(ERROR_OBJECT_NOT_EXTERNALLY_BACKED) => None,
            Some(ERROR_MORE_DATA) => Some(RecoverableReason::Compressed),
            _ => unknown,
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
            decide_file(OverwriteExpectation::InPlace, || None),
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
                decide_file(OverwriteExpectation::InPlace, || Some(facts.clone())),
                not_in_place(reason),
                "{facts:?}"
            );
        }
        assert_eq!(
            decide_file(OverwriteExpectation::InPlace, || Some(file())),
            OverwriteExpectation::InPlace
        );
    }

    #[test]
    fn the_volume_answer_wins_without_querying_the_file() {
        assert_eq!(
            decide_file(not_in_place(Reason::FilesystemNotInPlace), || panic!(
                "the file must not be queried"
            )),
            not_in_place(Reason::FilesystemNotInPlace)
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

    /// `record` then `compare`, on an allowlisted volume.
    fn answer(before: Option<FileFacts>, after: Option<FileFacts>) -> OverwriteExpectation {
        let recorded = record(OverwriteExpectation::InPlace, Backing(None), || before);
        compare(recorded, || after)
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
            compare(externally_backed, || Some(plain_file())),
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

    /// The whole call order: inspect without write access, open for writing,
    /// record, overwrite in place, sync, compare.
    fn overwrite_and_answer(path: &Path) -> OverwriteExpectation {
        let backing = inspect_backing(&File::open(path).unwrap());
        let mut file = open_rw(path);
        let before = record_before_write(&file, backing);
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

        fn backing_of(path: &Path) -> Backing {
            inspect_backing(&File::open(path).unwrap())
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

            let backing = backing_of(&path);
            assert_eq!(backing.0, Some(RecoverableReason::Compressed));
            assert_eq!(
                overwrite_and_answer(&path),
                not_in_place(RecoverableReason::Compressed)
            );
            // Why the check must come first: after the open for writing the
            // file no longer shows that it was compressed.
            assert_eq!(backing_of(&path).0, None);
        }

        #[test]
        fn a_handle_with_write_access_cannot_answer_for_the_backing() {
            let (_dir, path) = plain(1024 * 1024);
            assert_eq!(backing_of(&path).0, None);
            assert_eq!(
                inspect_backing(&open_rw(&path)).0,
                Some(RecoverableReason::AllocationUnknown)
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
            std::fs::remove_file(&clone).unwrap();
            File::open(&dir).unwrap().sync_all().unwrap();

            // Nothing shows before the write. XFS drops the clone's references
            // in the background, so give it a moment: 30 s is a generous limit
            // for work that takes milliseconds.
            let mut attempts = 0;
            let before = loop {
                let backing = inspect_backing(&File::open(&original).unwrap());
                let before = record_before_write(&file, backing);
                if before.0.is_ok() || attempts == 300 {
                    break before;
                }
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            };
            assert!(before.0.is_ok(), "after {attempts} waits: {before:?}");
            println!("shared flag gone after {attempts} waits");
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
            for name in ["on-xfs", "deleted-image"] {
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
            for name in ["lv-thin", "lv-origin", "md-raid5", "lv-cache"] {
                assert_eq!(answer_on(name), UNKNOWN, "{name}");
            }
        }
    }
}
