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
    /// A lower block layer keeps or remaps old blocks (LVM thin, snapshot).
    remapping_layer: bool,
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

#[derive(Debug, Clone, Copy)]
struct FileFacts {
    compressed: bool,
    sparse: bool,
    encrypted: bool,
    data_journaling: bool,
    /// A reparse point the engine does not treat as a link: deduplicated or
    /// cloud-backed content is not where an overwrite goes.
    reparse_point: bool,
    extents: Extents,
}

/// Expectation for every file on the volume holding `file_or_dir`.
pub fn volume_expectation(file_or_dir: &File) -> OverwriteExpectation {
    decide_volume(platform::volume_facts(file_or_dir))
}

/// Expectation for one open file, taken before the first write. Includes the
/// volume.
pub fn file_expectation(file: &File) -> OverwriteExpectation {
    decide_file(volume_expectation(file), || platform::file_facts(file))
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
        _ if facts.remapping_layer => Reason::FilesystemUnknown,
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
    use super::{Extents, FileFacts, Filesystem, VolumeFacts};
    use rustix::fs::IFlags;
    use std::fs::File;
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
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
            remapping_layer: false,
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
            facts.remapping_layer = remapping_layer(&sysfs)?;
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

    /// Device-mapper layers that keep old blocks: an LVM thin pool, and the
    /// hidden devices under a classic snapshot or its origin.
    fn is_remapping_dm(uuid: &str) -> bool {
        ["-tpool", "-real", "-cow"]
            .iter()
            .any(|suffix| uuid.ends_with(suffix))
    }

    /// Walks the block device and everything it is stacked on. `None` when
    /// sysfs cannot be read.
    fn remapping_layer(device: &Path) -> Option<bool> {
        device.metadata().ok()?;
        match std::fs::read_to_string(device.join("dm/uuid")) {
            Ok(uuid) if is_remapping_dm(uuid.trim_end()) => return Some(true),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        match std::fs::read_dir(device.join("slaves")) {
            Ok(slaves) => {
                for slave in slaves {
                    if remapping_layer(&slave.ok()?.path())? {
                        return Some(true);
                    }
                }
            }
            // Partitions have no `slaves` directory.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        Some(false)
    }

    pub(super) fn file_facts(file: &File) -> Option<FileFacts> {
        let flags = rustix::fs::ioctl_getflags(file).ok()?;
        let extents = if file.metadata().ok()?.len() == 0 {
            Extents::InBlocks
        } else {
            map_extents(file)?
        };
        Some(FileFacts {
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

    fn map_extents(file: &File) -> Option<Extents> {
        let mut start = 0u64;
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
                return Some(Extents::InBlocks);
            };
            for extent in extents {
                let found = classify_extent(extent.flags);
                if found != Extents::InBlocks {
                    return Some(found);
                }
            }
            if last.flags & EXTENT_LAST != 0 {
                return Some(Extents::InBlocks);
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
        fn finds_thin_and_snapshot_layers_below_a_device() {
            let sysfs = tempfile::tempdir().unwrap();
            let device = |name: &str, uuid: Option<&str>, slaves: &[&str]| {
                let dir = sysfs.path().join(name);
                std::fs::create_dir_all(dir.join("slaves")).unwrap();
                if let Some(uuid) = uuid {
                    std::fs::create_dir_all(dir.join("dm")).unwrap();
                    std::fs::write(dir.join("dm/uuid"), format!("{uuid}\n")).unwrap();
                }
                for slave in slaves {
                    std::os::unix::fs::symlink(
                        sysfs.path().join(slave),
                        dir.join("slaves").join(slave),
                    )
                    .unwrap();
                }
            };
            device("loop0", None, &[]);
            device("thick", Some("LVM-abc"), &["loop0"]);
            device("tpool", Some("LVM-def-tpool"), &["loop0"]);
            device("thin", Some("LVM-ghi"), &["tpool"]);
            device("crypt-on-thin", Some("CRYPT-LUKS2-x"), &["thin"]);
            device("real", Some("LVM-jkl-real"), &["loop0"]);
            device("origin", Some("LVM-jkl"), &["real"]);
            let at = |name: &str| remapping_layer(&sysfs.path().join(name));
            assert_eq!(at("loop0"), Some(false));
            assert_eq!(at("thick"), Some(false));
            assert_eq!(at("thin"), Some(true));
            assert_eq!(at("crypt-on-thin"), Some(true));
            assert_eq!(at("origin"), Some(true));
            assert_eq!(at("missing"), None);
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
            remapping_layer: false,
        })
    }

    /// No macOS filesystem is on the allowlist, so no file is ever asked about.
    pub(super) fn file_facts(_file: &File) -> Option<FileFacts> {
        None
    }
}

#[cfg(windows)]
mod platform {
    use super::{Extents, FileFacts, Filesystem, VolumeFacts};
    use std::fs::File;
    use std::mem::{size_of, MaybeUninit};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_MORE_DATA, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        GetVolumeInformationByHandleW, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
    };
    use windows_sys::Win32::System::Ioctl::{
        FSCTL_GET_COMPRESSION, FSCTL_GET_RETRIEVAL_POINTERS, RETRIEVAL_POINTERS_BUFFER,
        STARTING_VCN_INPUT_BUFFER,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    pub(super) fn volume_facts(file: &File) -> Option<VolumeFacts> {
        // MAX_PATH + 1 is the documented maximum for the filesystem name.
        let mut name = [0u16; 261];
        // SAFETY: `name` is writable for the length passed; every other output
        // is optional and null.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle() as HANDLE,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        let length = name.iter().position(|&unit| unit == 0)?;
        Some(VolumeFacts {
            filesystem: filesystem(&String::from_utf16_lossy(&name[..length])),
            data_journaling: false,
            remapping_layer: false,
        })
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
        let extents = if metadata.len() == 0 {
            Extents::InBlocks
        } else {
            clusters(file)?
        };
        Some(FileFacts {
            // Each named stream has its own compression state, which the
            // file attribute does not show.
            compressed: has(FILE_ATTRIBUTE_COMPRESSED) || compression_format(file)? != 0,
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
            // FAT does not answer the compression query and cannot compress.
            && compression_format(file).unwrap_or(0) == 0
            && (metadata.len() == 0 || clusters(file) == Some(Extents::InBlocks))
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

    /// A non-empty stream without any cluster lives in its MFT record.
    fn clusters(file: &File) -> Option<Extents> {
        let input = STARTING_VCN_INPUT_BUFFER { StartingVcn: 0 };
        let mut output = MaybeUninit::<RETRIEVAL_POINTERS_BUFFER>::zeroed();
        let mut returned = 0u32;
        // SAFETY: input and output are the documented structures with their
        // exact sizes, and the call is synchronous.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as HANDLE,
                FSCTL_GET_RETRIEVAL_POINTERS,
                (&input as *const STARTING_VCN_INPUT_BUFFER).cast(),
                size_of::<STARTING_VCN_INPUT_BUFFER>() as u32,
                output.as_mut_ptr().cast(),
                size_of::<RETRIEVAL_POINTERS_BUFFER>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok != 0 {
            return Some(Extents::InBlocks);
        }
        match std::io::Error::last_os_error().raw_os_error()? as u32 {
            // One extent is enough to know the content is in clusters.
            ERROR_MORE_DATA => Some(Extents::InBlocks),
            ERROR_HANDLE_EOF => Some(Extents::InMetadata),
            _ => None,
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
            remapping_layer: false,
        }
    }

    fn plain_file() -> FileFacts {
        FileFacts {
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
                remapping_layer: true,
                ..volume(Filesystem::Ext)
            })),
            not_in_place(Reason::FilesystemUnknown)
        );
    }

    #[test]
    fn file_exceptions_downgrade() {
        let file = plain_file();
        for (facts, reason) in [
            (
                FileFacts {
                    compressed: true,
                    ..file
                },
                Reason::Compressed,
            ),
            (
                FileFacts {
                    sparse: true,
                    ..file
                },
                Reason::Sparse,
            ),
            (
                FileFacts {
                    encrypted: true,
                    ..file
                },
                Reason::Encrypted,
            ),
            (
                FileFacts {
                    data_journaling: true,
                    ..file
                },
                Reason::DataJournaling,
            ),
            (
                FileFacts {
                    reparse_point: true,
                    ..file
                },
                Reason::AllocationUnknown,
            ),
            (
                FileFacts {
                    extents: Extents::Shared,
                    ..file
                },
                Reason::SharedExtents,
            ),
            (
                FileFacts {
                    extents: Extents::Compressed,
                    ..file
                },
                Reason::Compressed,
            ),
            (
                FileFacts {
                    extents: Extents::Encrypted,
                    ..file
                },
                Reason::Encrypted,
            ),
            (
                FileFacts {
                    extents: Extents::InMetadata,
                    ..file
                },
                Reason::StoredInMetadata,
            ),
            (
                FileFacts {
                    extents: Extents::Unknown,
                    ..file
                },
                Reason::AllocationUnknown,
            ),
        ] {
            assert_eq!(
                decide_file(OverwriteExpectation::InPlace, || Some(facts)),
                not_in_place(reason),
                "{facts:?}"
            );
        }
        assert_eq!(
            decide_file(OverwriteExpectation::InPlace, || Some(file)),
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
}

/// Real queries against the disposable machine's own filesystem. btrfs, XFS
/// reflinks and `data=journal` need prepared images and belong to the raw-disk
/// job.
#[cfg(all(test, feature = "disposable-tests"))]
mod real_disk_tests {
    use super::*;
    use std::io::Write;

    fn synced_file(len: usize) -> (tempfile::TempDir, File) {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target");
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap();
        file.write_all(&vec![0x5A; len]).unwrap();
        file.sync_all().unwrap();
        (dir, file)
    }

    /// The CI temporary directories are on ext4, NTFS and APFS.
    #[test]
    fn a_plain_file_gets_the_platform_filesystem_answer() {
        let (_dir, file) = synced_file(1024 * 1024);
        let expected = if cfg!(target_os = "macos") {
            OverwriteExpectation::NotInPlace(RecoverableReason::FilesystemNotInPlace)
        } else {
            OverwriteExpectation::InPlace
        };
        assert_eq!(volume_expectation(&file), expected);
        assert_eq!(file_expectation(&file), expected);
    }

    #[cfg(windows)]
    mod ntfs {
        use super::*;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::Ioctl::{FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE};
        use windows_sys::Win32::System::IO::DeviceIoControl;

        fn control(file: &File, code: u32, input: &[u8]) {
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

        #[test]
        fn a_small_file_lives_in_the_mft() {
            let (_dir, file) = synced_file(100);
            assert_eq!(
                file_expectation(&file),
                not_in_place(RecoverableReason::StoredInMetadata)
            );
        }

        #[test]
        fn a_compressed_file_is_recognised() {
            let (_dir, file) = synced_file(1024 * 1024);
            // COMPRESSION_FORMAT_DEFAULT
            control(&file, FSCTL_SET_COMPRESSION, &1u16.to_le_bytes());
            assert_eq!(
                file_expectation(&file),
                not_in_place(RecoverableReason::Compressed)
            );
        }

        #[test]
        fn a_sparse_file_is_recognised() {
            let (_dir, file) = synced_file(1024 * 1024);
            control(&file, FSCTL_SET_SPARSE, &[]);
            assert_eq!(
                file_expectation(&file),
                not_in_place(RecoverableReason::Sparse)
            );
        }
    }
}
