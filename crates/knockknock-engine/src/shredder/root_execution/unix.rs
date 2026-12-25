use super::plan::{ChildName, DirHandle, NodeHandle, NodeIdentity, NodeKind, RenamedNode};
use super::{Removal, SecureTreeIo};
use crate::shredder::errors::ShredError;
use crate::shredder::storage;
use crate::shredder::types::FailureReason;
use crate::shredder::types::{DeletionPolicy, RecoverableReason};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{Access, AtFlags, FileType, Mode, OFlags, RenameFlags, Stat};
use rustix::io::{dup, Errno};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::fd::{FromRawFd, IntoRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

struct HandleEntry {
    /// `None` for entries macOS cannot open without following or blocking
    /// (links, FIFOs, sockets); they are queried by name in the parent.
    fd: Option<OwnedFd>,
    identity: NodeIdentity,
    name: OsString,
    parent_id: Option<u64>,
    /// For a directory opened by path, every directory passed on the way.
    ancestors: Vec<NodeIdentity>,
    /// `fd` is open for reading and writing.
    writable: bool,
    /// This entry is a selected root: opening its name may enter a mount
    /// point from its containing directory.
    cross_mount: bool,
    /// The mode before a read-only entry owned by this user was made
    /// writable, put back if the entry stays.
    read_only_restore: Option<Mode>,
}

#[derive(Default)]
struct HandleTable {
    next_id: u64,
    entries: HashMap<u64, HandleEntry>,
}

impl HandleTable {
    fn entry(&self, id: u64) -> Result<&HandleEntry, ShredError> {
        self.entries
            .get(&id)
            .ok_or_else(|| ShredError::ValidationFailed("unknown secure handle".to_string()))
    }

    /// Current metadata of an entry, after checking it is still the same object.
    fn stat(&self, id: u64) -> Result<Stat, ShredError> {
        let entry = self.entry(id)?;
        let stat = match entry.fd.as_ref() {
            Some(fd) => {
                rustix::fs::fstat(fd).map_err(|error| io_error("inspect node handle", error))?
            }
            None => {
                let parent = entry.parent_id.ok_or_else(|| {
                    ShredError::ValidationFailed(
                        "link handle has no containing directory".to_string(),
                    )
                })?;
                rustix::fs::statat(self.fd(parent)?, &entry.name, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|error| io_error("inspect link handle", error))?
            }
        };
        verify_identity(&stat, entry.identity, "node handle identity changed")?;
        Ok(stat)
    }

    fn fd(&self, id: u64) -> Result<&OwnedFd, ShredError> {
        self.entry(id)?.fd.as_ref().ok_or_else(|| {
            ShredError::ValidationFailed("secure handle has no descriptor".to_string())
        })
    }

    fn directory(&self, id: u64) -> Result<&OwnedFd, ShredError> {
        if self.entry(id)?.identity.kind() != NodeKind::Directory {
            return Err(ShredError::ValidationFailed(
                "secure handle is not a directory".to_string(),
            ));
        }
        self.stat(id)?;
        self.fd(id)
    }

    /// Reopen the entry's name with `flags` and keep that descriptor. The
    /// descriptor held until now keeps the inode number from being reused, so
    /// an equal identity is the same object.
    fn reopen(&mut self, id: u64, flags: OFlags) -> Result<(), ShredError> {
        let entry = self.entry(id)?;
        // A directory opened by path, such as a selected filesystem root, has
        // no held parent and already holds a readable descriptor.
        if entry.parent_id.is_none() && entry.identity.kind() == NodeKind::Directory {
            return Ok(());
        }
        let parent = entry.parent_id.ok_or_else(|| {
            ShredError::ValidationFailed("entry has no containing directory".to_string())
        })?;
        let fd = open_at(
            self.directory(parent)?,
            &entry.name,
            flags,
            entry.cross_mount,
        )
        .map_err(|error| io_error("open verified entry", error))?;
        let stat = rustix::fs::fstat(&fd).map_err(|error| io_error("inspect entry", error))?;
        verify_identity(&stat, entry.identity, "shred handle identity changed")?;
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.fd = Some(fd);
        }
        Ok(())
    }

    /// Check that `node` is still the entry of that name in `parent`, and
    /// return the parent's descriptor with the name.
    fn verify_name(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<(&OwnedFd, &OsStr), ShredError> {
        let parent_fd = self.directory(parent.id())?;
        let entry = self.entry(node.id())?;
        if entry.parent_id != Some(parent.id()) {
            return Err(ShredError::ValidationFailed(
                "mutation parent identity mismatch".to_string(),
            ));
        }
        let actual = rustix::fs::statat(parent_fd, &entry.name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|error| io_error("inspect mutation target", error))?;
        verify_identity(&actual, entry.identity, "mutation target identity mismatch")?;
        Ok((parent_fd, &entry.name))
    }
}

pub(crate) struct UnixSecureTreeIo {
    table: Mutex<HandleTable>,
}

impl UnixSecureTreeIo {
    pub(crate) fn new() -> Self {
        Self {
            table: Mutex::new(HandleTable {
                next_id: 1,
                entries: HashMap::new(),
            }),
        }
    }

    fn lock_table(&self) -> Result<MutexGuard<'_, HandleTable>, ShredError> {
        self.table.lock().map_err(|_| {
            ShredError::ValidationFailed("secure Unix handle table is poisoned".to_string())
        })
    }

    fn insert_entry(table: &mut HandleTable, entry: HandleEntry) -> Result<u64, ShredError> {
        let id = table.next_id;
        table.next_id = table.next_id.checked_add(1).ok_or_else(|| {
            ShredError::ValidationFailed("secure handle table is exhausted".to_string())
        })?;
        table.entries.insert(id, entry);
        Ok(id)
    }

    fn remove(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
        flags: AtFlags,
    ) -> Result<Removal, ShredError> {
        let mut table = self.lock_table()?;
        let is_directory = table.entry(node.id())?.identity.kind() == NodeKind::Directory;
        if is_directory != flags.contains(AtFlags::REMOVEDIR) {
            return Err(ShredError::ValidationFailed(
                "removal does not match the entry kind".to_string(),
            ));
        }
        let (parent_fd, name) = table.verify_name(parent, node)?;
        rustix::fs::unlinkat(parent_fd, name, flags)
            .map_err(|error| io_error("remove verified entry", error))?;
        table.entries.remove(&node.id());
        Ok(Removal::Confirmed)
    }

    fn inspect_entry(
        &self,
        parent: &DirHandle,
        name: &OsStr,
        cross_mount: bool,
    ) -> Result<NodeHandle, ShredError> {
        validate_component(name)?;
        let mut table = self.lock_table()?;
        let (fd, stat) = inspect_at(table.directory(parent.id())?, name, cross_mount)?;
        if cross_mount {
            if let Some(fd) = fd.as_ref() {
                let shown = path_of(fd).unwrap_or_else(|_| PathBuf::from(name));
                ensure_local_volume(fd, &shown)?;
            }
        }
        let id = Self::insert_entry(
            &mut table,
            HandleEntry {
                fd,
                identity: identity_from_stat(&stat),
                name: name.to_os_string(),
                parent_id: Some(parent.id()),
                ancestors: Vec::new(),
                writable: false,
                cross_mount,
                read_only_restore: None,
            },
        )?;
        Ok(NodeHandle::new(id))
    }
}

impl SecureTreeIo for UnixSecureTreeIo {
    fn open_dir_nofollow(&self, path: &Path) -> Result<DirHandle, ShredError> {
        validate_absolute_path(path)?;

        let mut current = open_root_directory()?;
        let mut stat = rustix::fs::fstat(&current)
            .map_err(|error| io_error("inspect filesystem root", error))?;
        let mut ancestors = vec![identity_from_stat(&stat)];
        for component in normal_components(path) {
            let fd = open_at(
                &current,
                &component,
                OFlags::RDONLY | OFlags::DIRECTORY,
                true,
            )
            .map_err(|error| {
                let link = rustix::fs::statat(&current, &component, AtFlags::SYMLINK_NOFOLLOW)
                    .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink);
                if link {
                    ShredError::refused(
                        FailureReason::Link,
                        "symlink root is not a safe execution target",
                    )
                } else {
                    io_error("open root component", error)
                }
            })?;
            let opened = rustix::fs::fstat(&fd)
                .map_err(|error| io_error("inspect root component", error))?;
            current = fd;
            stat = opened;
            ancestors.push(identity_from_stat(&stat));
        }
        // The opened containing directory decides which filesystem the
        // removal happens on.
        ensure_local_volume(&current, path)?;

        let mut table = self.lock_table()?;
        let id = Self::insert_entry(
            &mut table,
            HandleEntry {
                fd: Some(current),
                identity: identity_from_stat(&stat),
                name: OsString::new(),
                parent_id: None,
                ancestors,
                writable: false,
                cross_mount: false,
                read_only_restore: None,
            },
        )?;
        Ok(DirHandle::new(id))
    }

    fn ancestors(&self, dir: &DirHandle) -> Result<Vec<NodeIdentity>, ShredError> {
        Ok(self.lock_table()?.entry(dir.id())?.ancestors.clone())
    }

    fn reported_path(&self, node: &NodeHandle) -> Result<PathBuf, ShredError> {
        let table = self.lock_table()?;
        let entry = table.entry(node.id())?;
        match &entry.fd {
            Some(fd) => path_of(fd),
            // An entry that is not opened is where its directory is.
            None => {
                let parent = entry.parent_id.ok_or_else(|| {
                    ShredError::ValidationFailed(
                        "link handle has no containing directory".to_string(),
                    )
                })?;
                Ok(path_of(table.fd(parent)?)?.join(&entry.name))
            }
        }
    }

    fn enumerate(&self, dir: &DirHandle) -> Result<Vec<ChildName>, ShredError> {
        let table = self.lock_table()?;
        let fd = table.directory(dir.id())?;

        #[cfg(target_os = "linux")]
        {
            let mut storage: Vec<u8> = Vec::with_capacity(64 * 1024);
            let mut directory = rustix::fs::RawDir::new(fd, storage.spare_capacity_mut());
            let mut names = Vec::new();
            while let Some(result) = directory.next() {
                let entry = result.map_err(|error| io_error("enumerate directory", error))?;
                let bytes = entry.file_name().to_bytes();
                if bytes != b"." && bytes != b".." {
                    names.push(ChildName::new(OsString::from_vec(bytes.to_vec())));
                }
            }
            Ok(names)
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut directory = rustix::fs::Dir::read_from(fd)
                .map_err(|error| io_error("enumerate directory", error))?;
            let mut names = Vec::new();
            while let Some(result) = directory.read() {
                let entry = result.map_err(|error| io_error("enumerate directory", error))?;
                let bytes = entry.file_name().to_bytes();
                if bytes != b"." && bytes != b".." {
                    names.push(ChildName::new(OsString::from_vec(bytes.to_vec())));
                }
            }
            Ok(names)
        }
    }

    fn inspect(&self, parent: &DirHandle, name: &OsStr) -> Result<NodeHandle, ShredError> {
        self.inspect_entry(parent, name, false)
    }

    fn inspect_root(&self, parent: &DirHandle, name: &OsStr) -> Result<NodeHandle, ShredError> {
        self.inspect_entry(parent, name, true)
    }

    fn open_directory(&self, node: &NodeHandle) -> Result<DirHandle, ShredError> {
        let mut table = self.lock_table()?;
        if table.entry(node.id())?.identity.kind() != NodeKind::Directory {
            return Err(ShredError::ValidationFailed(
                "secure handle is not a directory".to_string(),
            ));
        }
        table.reopen(node.id(), OFlags::RDONLY | OFlags::DIRECTORY)?;
        Ok(node.as_dir())
    }

    fn identity(&self, node: &NodeHandle) -> Result<NodeIdentity, ShredError> {
        Ok(identity_from_stat(&self.lock_table()?.stat(node.id())?))
    }

    // `st_nlink` is narrower than u64 on some targets.
    #[allow(clippy::unnecessary_cast)]
    fn link_count(&self, node: &NodeHandle) -> Result<u64, ShredError> {
        Ok(self.lock_table()?.stat(node.id())?.st_nlink as u64)
    }

    fn check_removable(&self, parent: &DirHandle, node: &NodeHandle) -> Result<(), ShredError> {
        let table = self.lock_table()?;
        let file = table.stat(node.id())?;
        let parent_fd = table.directory(parent.id())?;
        let directory = rustix::fs::fstat(parent_fd)
            .map_err(|error| io_error("inspect containing directory", error))?;

        match rustix::fs::accessat(
            parent_fd,
            ".",
            Access::WRITE_OK | Access::EXEC_OK,
            AtFlags::EACCESS,
        ) {
            // A kernel without faccessat2 cannot answer; removal then decides.
            Ok(()) | Err(Errno::NOSYS | Errno::INVAL) => {}
            Err(error) => return Err(io_error("containing directory is not writable", error)),
        }

        // SAFETY: geteuid takes no arguments and cannot fail.
        let user = unsafe { libc::geteuid() };
        // `mode_t` is u16 on macOS and u32 on Linux.
        #[allow(clippy::useless_conversion)]
        let sticky = u32::from(directory.st_mode) & u32::from(libc::S_ISVTX) != 0;
        if sticky && user != 0 && user != file.st_uid && user != directory.st_uid {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "the containing directory only lets the owner remove this file",
            ));
        }

        let entry = table.entry(node.id())?;
        if is_write_protected(parent_fd, &entry.name, &directory, &file)? {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "the file or its directory is immutable or append-only",
            ));
        }
        Ok(())
    }

    fn clear_read_only(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        let mut table = self.lock_table()?;
        let stat = table.stat(node.id())?;
        let mode = Mode::from_raw_mode(stat.st_mode);
        if mode.contains(Mode::WUSR) {
            return Ok(false);
        }
        // SAFETY: geteuid takes no arguments and cannot fail.
        let user = unsafe { libc::geteuid() };
        if stat.st_uid != user {
            return Err(ShredError::refused(
                FailureReason::PermissionDenied,
                "the read-only entry is owned by another user",
            ));
        }
        let flags = match table.entry(node.id())?.identity.kind() {
            NodeKind::RegularFile => OFlags::RDONLY | OFlags::NONBLOCK,
            NodeKind::Directory => OFlags::RDONLY | OFlags::DIRECTORY,
            _ => return Ok(false),
        };
        // An O_PATH descriptor cannot change permissions; reopen the same
        // verified object for reading and make it writable there.
        table.reopen(node.id(), flags)?;
        let fd = table.fd(node.id())?;
        rustix::fs::fchmod(fd, mode | Mode::WUSR)
            .map_err(|error| io_error("make read-only entry writable", error))?;
        if let Some(entry) = table.entries.get_mut(&node.id()) {
            entry.read_only_restore = Some(mode);
        }
        Ok(true)
    }

    fn restore_read_only(&self, node: &NodeHandle) -> Result<(), ShredError> {
        let mut table = self.lock_table()?;
        let Some(mode) = table.entry(node.id())?.read_only_restore else {
            return Ok(());
        };
        let fd = table.fd(node.id())?;
        rustix::fs::fchmod(fd, mode).map_err(|error| io_error("restore read-only entry", error))?;
        if let Some(entry) = table.entries.get_mut(&node.id()) {
            entry.read_only_restore = None;
        }
        Ok(())
    }

    fn has_stable_ids(&self, dir: &DirHandle) -> Result<bool, ShredError> {
        let table = self.lock_table()?;
        has_stable_ids(table.directory(dir.id())?)
    }

    fn read_only(&self, node: &NodeHandle) -> Result<File, ShredError> {
        let table = self.lock_table()?;
        let duplicate =
            dup(table.fd(node.id())?).map_err(|error| io_error("duplicate handle", error))?;
        Ok(File::from(duplicate))
    }

    // Unix has no reparse points; its links are their own kind.
    fn is_reparse_file(&self, _node: &NodeHandle) -> Result<bool, ShredError> {
        Ok(false)
    }

    fn volume_expectation(&self, dir: &DirHandle) -> Option<RecoverableReason> {
        match self.read_only(&dir.as_node()) {
            Ok(folder) => storage::volume_expectation(&folder).reason(),
            Err(_) => Some(RecoverableReason::FilesystemUnknown),
        }
    }

    // Unix filesystems have no named streams.
    fn overwrite_folder_streams(
        &self,
        _dir: &DirHandle,
        _policy: DeletionPolicy,
    ) -> Result<Option<RecoverableReason>, ShredError> {
        Ok(None)
    }

    fn open_regular_for_shred(&self, node: &NodeHandle) -> Result<File, ShredError> {
        let mut table = self.lock_table()?;
        if table.entry(node.id())?.identity.kind() != NodeKind::RegularFile {
            return Err(ShredError::ValidationFailed(
                "secure shred open requires a regular file".to_string(),
            ));
        }
        if !table.entry(node.id())?.writable {
            // O_NONBLOCK: a FIFO swapped in under this name must not hang us.
            table.reopen(node.id(), OFlags::RDWR | OFlags::NONBLOCK)?;
            if let Some(entry) = table.entries.get_mut(&node.id()) {
                entry.writable = true;
            }
        }
        let duplicate =
            dup(table.fd(node.id())?).map_err(|error| io_error("duplicate shred handle", error))?;
        let raw_fd = duplicate.into_raw_fd();
        // SAFETY: `raw_fd` is transferred from the owned duplicate exactly once
        // and is therefore owned by the returned `File`.
        Ok(unsafe { File::from_raw_fd(raw_fd) })
    }

    fn rename_noreplace(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
        new_name: &OsStr,
    ) -> Result<RenamedNode, ShredError> {
        validate_component(new_name)?;
        let mut table = self.lock_table()?;
        let (parent_fd, name) = table.verify_name(parent, node)?;
        rustix::fs::renameat_with(parent_fd, name, parent_fd, new_name, RenameFlags::NOREPLACE)
            .map_err(|error| {
                if is_unsupported_noreplace(error) {
                    ShredError::ValidationFailed(format!(
                        "safe no-replace rename is unsupported on this platform/filesystem: {error}"
                    ))
                } else if error == Errno::EXIST {
                    ShredError::ValidationFailed(
                        "safe no-replace rename rejected an existing destination".to_string(),
                    )
                } else {
                    io_error("safe no-replace rename", error)
                }
            })?;
        if let Some(entry) = table.entries.get_mut(&node.id()) {
            entry.name = new_name.to_os_string();
        }
        Ok(RenamedNode::new())
    }

    fn unlink_leaf(&self, parent: &DirHandle, node: &NodeHandle) -> Result<Removal, ShredError> {
        self.remove(parent, node, AtFlags::empty())
    }

    fn remove_empty_dir(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<Removal, ShredError> {
        self.remove(parent, node, AtFlags::REMOVEDIR)
    }

    fn sync_parent(&self, parent: &DirHandle) -> Result<(), ShredError> {
        let table = self.lock_table()?;
        match rustix::fs::fsync(table.directory(parent.id())?) {
            Ok(()) => Ok(()),
            #[cfg(target_os = "macos")]
            Err(Errno::INVAL) => Ok(()),
            Err(error) => Err(io_error("sync parent", error)),
        }
    }

    fn close(&self, node: &NodeHandle) {
        if let Ok(mut table) = self.lock_table() {
            table.entries.remove(&node.id());
        }
    }
}

#[cfg(target_os = "linux")]
fn path_of(fd: &OwnedFd) -> Result<PathBuf, ShredError> {
    use std::os::fd::AsRawFd;
    let path = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))
        .map_err(|error| ShredError::refused(FailureReason::Io, format!("handle path: {error}")))?;
    // The kernel marks the path of a removed entry; it names nothing.
    if path.as_os_str().as_bytes().ends_with(b" (deleted)")
        && rustix::fs::fstat(fd)
            .map_err(|error| io_error("inspect removed entry", error))?
            .st_nlink
            == 0
    {
        return Err(io_error("handle path", Errno::NOENT));
    }
    Ok(path)
}

#[cfg(target_os = "macos")]
fn path_of(fd: &OwnedFd) -> Result<PathBuf, ShredError> {
    let path = rustix::fs::getpath(fd).map_err(|error| io_error("handle path", error))?;
    Ok(PathBuf::from(OsString::from_vec(path.into_bytes())))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn path_of(_fd: &OwnedFd) -> Result<PathBuf, ShredError> {
    Err(ShredError::refused(
        FailureReason::Io,
        "this platform cannot report the path of a handle",
    ))
}

fn open_root_directory() -> Result<OwnedFd, ShredError> {
    rustix::fs::openat(
        rustix::fs::CWD,
        Path::new("/"),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| io_error("open filesystem root", error))
}

/// Open one name in a verified directory without following links. A mount
/// point is entered only when `cross_mount` is true: the walk to a selected
/// root crosses mounts, while an entry inside the selection never does.
fn open_at<Fd: AsFd>(
    parent: Fd,
    name: &OsStr,
    flags: OFlags,
    cross_mount: bool,
) -> Result<OwnedFd, Errno> {
    let flags = flags | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    #[cfg(target_os = "linux")]
    {
        let mut resolve = rustix::fs::ResolveFlags::BENEATH
            | rustix::fs::ResolveFlags::NO_MAGICLINKS
            | rustix::fs::ResolveFlags::NO_SYMLINKS;
        if !cross_mount {
            resolve |= rustix::fs::ResolveFlags::NO_XDEV;
        }
        match rustix::fs::openat2(&parent, name, flags, Mode::empty(), resolve) {
            Err(Errno::NOSYS | Errno::INVAL) => {}
            result => return result,
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cross_mount;
    // Without openat2 there is no kernel-side crossing check here. The plan
    // refuses a child whose volume differs from its directory's, and a listed
    // mount point is refused as a child whatever the setting; a same-device
    // bind mount created after detection is not seen.
    rustix::fs::openat(&parent, name, flags, Mode::empty())
}

/// A descriptor and metadata of one entry, without write access.
#[cfg(target_os = "linux")]
fn inspect_at(
    parent: &OwnedFd,
    name: &OsStr,
    cross_mount: bool,
) -> Result<(Option<OwnedFd>, Stat), ShredError> {
    // O_PATH opens links and FIFOs too, without following or blocking.
    let fd = open_at(parent, name, OFlags::PATH, cross_mount)
        .map_err(|error| io_error("open child component", error))?;
    let stat = rustix::fs::fstat(&fd).map_err(|error| io_error("inspect child", error))?;
    Ok((Some(fd), stat))
}

/// A descriptor and metadata of one entry, without write access.
#[cfg(not(target_os = "linux"))]
fn inspect_at(
    parent: &OwnedFd,
    name: &OsStr,
    cross_mount: bool,
) -> Result<(Option<OwnedFd>, Stat), ShredError> {
    let stat = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|error| io_error("inspect child", error))?;
    let flags = match FileType::from_raw_mode(stat.st_mode) {
        // O_NONBLOCK: a FIFO swapped in under this name must not hang us.
        FileType::RegularFile => OFlags::RDONLY | OFlags::NONBLOCK,
        FileType::Directory => OFlags::RDONLY | OFlags::DIRECTORY,
        _ => return Ok((None, stat)),
    };
    let fd = open_at(parent, name, flags, cross_mount)
        .map_err(|error| io_error("open child component", error))?;
    let opened = rustix::fs::fstat(&fd).map_err(|error| io_error("inspect child", error))?;
    verify_identity(
        &opened,
        identity_from_stat(&stat),
        "child identity changed while opening",
    )?;
    Ok((Some(fd), opened))
}

/// Whether an immutable or append-only flag would refuse the removal.
#[cfg(target_os = "linux")]
fn is_write_protected(
    parent: &OwnedFd,
    name: &OsStr,
    _directory: &Stat,
    _file: &Stat,
) -> Result<bool, ShredError> {
    use rustix::fs::{StatxAttributes, StatxFlags};

    let protected = StatxAttributes::IMMUTABLE | StatxAttributes::APPEND;
    for (path, flags) in [
        (OsStr::new(""), AtFlags::EMPTY_PATH),
        (name, AtFlags::SYMLINK_NOFOLLOW),
    ] {
        match rustix::fs::statx(parent, path, flags, StatxFlags::BASIC_STATS) {
            Ok(stat) if stat.stx_attributes.intersects(protected) => return Ok(true),
            // A kernel without statx cannot answer; removal then decides.
            Ok(_) | Err(Errno::NOSYS) => {}
            Err(error) => return Err(io_error("read file flags", error)),
        }
    }
    Ok(false)
}

/// Whether an immutable or append-only flag would refuse the removal.
#[cfg(target_os = "macos")]
fn is_write_protected(
    _parent: &OwnedFd,
    _name: &OsStr,
    directory: &Stat,
    file: &Stat,
) -> Result<bool, ShredError> {
    let protected = libc::UF_IMMUTABLE | libc::UF_APPEND | libc::SF_IMMUTABLE | libc::SF_APPEND;
    Ok((directory.st_flags | file.st_flags) & protected != 0)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn is_write_protected(
    _parent: &OwnedFd,
    _name: &OsStr,
    _directory: &Stat,
    _file: &Stat,
) -> Result<bool, ShredError> {
    Ok(false)
}

/// FAT32 and exFAT make up inode numbers, so they do not identify a file
/// across a rename or a close.
#[cfg(target_os = "linux")]
fn unstable_filesystem_magic(magic: u64) -> bool {
    // Linux filesystem magic numbers, from statfs(2).
    const MSDOS_SUPER_MAGIC: u64 = 0x4d44;
    const EXFAT_SUPER_MAGIC: u64 = 0x2011_BAB0;
    matches!(magic, MSDOS_SUPER_MAGIC | EXFAT_SUPER_MAGIC)
}

#[cfg(target_os = "linux")]
fn has_stable_ids(dir: &OwnedFd) -> Result<bool, ShredError> {
    let stat = rustix::fs::fstatfs(dir).map_err(|error| io_error("query filesystem", error))?;
    #[allow(clippy::unnecessary_cast)]
    let magic = stat.f_type as u64;
    Ok(!unstable_filesystem_magic(magic))
}

#[cfg(target_os = "macos")]
fn unstable_filesystem_name(name: &[u8]) -> bool {
    name == b"msdos" || name == b"exfat"
}

#[cfg(target_os = "macos")]
fn has_stable_ids(dir: &OwnedFd) -> Result<bool, ShredError> {
    let stat = rustix::fs::fstatfs(dir).map_err(|error| io_error("query filesystem", error))?;
    let name: Vec<u8> = stat
        .f_fstypename
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| byte as u8)
        .collect();
    Ok(!unstable_filesystem_name(&name))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn has_stable_ids(_dir: &OwnedFd) -> Result<bool, ShredError> {
    Ok(false)
}

fn verify_identity(stat: &Stat, expected: NodeIdentity, message: &str) -> Result<(), ShredError> {
    if identity_from_stat(stat) != expected {
        return Err(ShredError::refused(FailureReason::Changed, message));
    }
    Ok(())
}

fn validate_absolute_path(path: &Path) -> Result<(), ShredError> {
    if !path.is_absolute() {
        return Err(ShredError::ValidationFailed(
            "secure Unix root must be absolute".to_string(),
        ));
    }
    for component in path.components() {
        if !matches!(component, Component::RootDir | Component::Normal(_)) {
            return Err(ShredError::ValidationFailed(
                "secure Unix root contains a non-normal component".to_string(),
            ));
        }
    }
    Ok(())
}

fn normal_components(path: &Path) -> impl Iterator<Item = OsString> + '_ {
    path.components().filter_map(|component| match component {
        Component::Normal(name) => Some(name.to_os_string()),
        _ => None,
    })
}

fn validate_component(name: &OsStr) -> Result<(), ShredError> {
    let path = Path::new(name);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) if !name.as_bytes().is_empty() => Ok(()),
        _ => Err(ShredError::ValidationFailed(
            "secure child name is not a single normal component".to_string(),
        )),
    }
}

// `st_dev` is u64 on Linux and i32 on macOS; keeping the Unix adapter shared
// requires the cast even where it is a no-op.
#[cfg_attr(target_os = "linux", allow(clippy::unnecessary_cast))]
fn identity_from_stat(stat: &rustix::fs::Stat) -> NodeIdentity {
    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => NodeKind::RegularFile,
        FileType::Directory => NodeKind::Directory,
        FileType::Symlink => NodeKind::Link,
        _ => NodeKind::Special,
    };
    // Journal recovery defines the stable Unix identity as st_dev + st_ino.
    // Do not substitute Linux's optional mount ID: mount_id is deliberately
    // st_dev for parity with journal metadata and portable fallback behavior.
    NodeIdentity::new(stat.st_ino as u128, stat.st_dev as u64, kind)
}

fn ensure_local_volume(fd: &OwnedFd, shown: &Path) -> Result<(), ShredError> {
    #[cfg(target_os = "linux")]
    {
        crate::shredder::platform::linux::ensure_local_volume(fd, shown)
    }
    #[cfg(target_os = "macos")]
    {
        crate::shredder::platform::macos::ensure_local_volume(fd, shown)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (fd, shown);
        Err(ShredError::ValidationFailed(
            "secure Unix adapter has no local-volume policy for this platform".to_string(),
        ))
    }
}

fn io_error(operation: &str, error: Errno) -> ShredError {
    let reason = match error {
        Errno::NOENT => FailureReason::NotFound,
        Errno::ACCESS | Errno::PERM => FailureReason::PermissionDenied,
        Errno::BUSY | Errno::TXTBSY => FailureReason::InUse,
        Errno::ROFS => FailureReason::ReadOnlyFilesystem,
        Errno::LOOP => FailureReason::Link,
        Errno::XDEV => FailureReason::OtherMount,
        Errno::NOTEMPTY | Errno::EXIST => FailureReason::FolderNotEmpty,
        Errno::NXIO => FailureReason::SpecialFile,
        _ => FailureReason::Io,
    };
    ShredError::refused(reason, format!("{operation}: {error}"))
}

fn is_unsupported_noreplace(error: Errno) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(error, Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) || error == Errno::NOTSUP
    }
    #[cfg(not(target_os = "macos"))]
    {
        matches!(error, Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "disposable-tests", target_os = "linux"))]
    use super::UnixSecureTreeIo;
    #[cfg(feature = "disposable-tests")]
    use crate::shredder::root_execution::NodeKind;
    #[cfg(any(feature = "disposable-tests", target_os = "linux"))]
    use crate::shredder::root_execution::SecureTreeIo;
    #[cfg(feature = "disposable-tests")]
    use std::ffi::OsStr;
    #[cfg(any(feature = "disposable-tests", target_os = "linux"))]
    use std::fs;
    #[cfg(feature = "disposable-tests")]
    use std::os::unix::fs::symlink;
    #[cfg(feature = "disposable-tests")]
    use std::path::{Path, PathBuf};

    #[cfg(feature = "disposable-tests")]
    fn assert_error_contains<T: std::fmt::Debug>(
        result: Result<T, crate::shredder::ShredError>,
        expected: &str,
    ) {
        let error = result.expect_err("operation must fail");
        assert!(
            error.to_string().contains(expected),
            "expected error containing {expected:?}, got {error}"
        );
    }

    /// A temporary fixture under the real home directory. macOS system temp
    /// dirs live under `/var/folders/...`, where `/var` is a symlink to
    /// `/private/var`; the adapter's no-follow root walk refuses symlinked
    /// path components by design, so fixtures must live on a symlink-free
    /// prefix such as the home directory (mirrors `TempHome` in commands).
    #[cfg(feature = "disposable-tests")]
    fn fixture_dir() -> tempfile::TempDir {
        crate::test_support::require_disposable();
        let home = std::env::home_dir().expect("home directory");
        tempfile::Builder::new()
            .prefix(".knockknock-unix-test-")
            .tempdir_in(&home)
            .expect("temporary fixture")
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn rejects_symlink_roots_and_never_follows_symlink_children() {
        let fixture = fixture_dir();
        let real_root = fixture.path().join("real-root");
        fs::create_dir(&real_root).expect("real root");
        fs::write(real_root.join("outside-data"), b"preserve").expect("outside data");
        let symlink_root = fixture.path().join("symlink-root");
        symlink(&real_root, &symlink_root).expect("symlink root");

        let io = UnixSecureTreeIo::new();
        assert_error_contains(io.open_dir_nofollow(&symlink_root), "symlink");

        let root = io.open_dir_nofollow(&real_root).expect("open real root");
        let child_link = real_root.join("child-link");
        symlink("outside-data", &child_link).expect("child symlink");
        let child = io
            .inspect(&root, OsStr::new("child-link"))
            .expect("open child symlink without following it");
        assert_eq!(
            io.identity(&child).expect("child identity").kind(),
            NodeKind::Link
        );
        assert!(real_root.join("outside-data").exists());
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn link_replaced_after_enumeration_is_opened_as_link() {
        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("entry"), b"preserve").expect("entry");

        let io = UnixSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let names = io.enumerate(&root).expect("enumerate root");
        assert_eq!(names.len(), 1);
        fs::remove_file(root_path.join("entry")).expect("remove original entry");
        symlink("/definitely/not-the-entry", root_path.join("entry")).expect("replacement link");

        let child = io
            .inspect(&root, Path::new("entry").as_os_str())
            .expect("open replacement without following it");
        assert_eq!(
            io.identity(&child).expect("replacement identity").kind(),
            NodeKind::Link
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn no_replace_collision_preserves_both_entries_and_handle_state() {
        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("source"), b"source").expect("source");
        fs::write(root_path.join("destination"), b"destination").expect("destination");

        let io = UnixSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let source = io
            .inspect(&root, OsStr::new("source"))
            .expect("open source");
        assert_error_contains(
            io.rename_noreplace(&root, &source, OsStr::new("destination")),
            "destination",
        );
        assert_eq!(
            fs::read(root_path.join("source")).expect("source remains"),
            b"source"
        );
        assert_eq!(
            fs::read(root_path.join("destination")).expect("destination remains"),
            b"destination"
        );

        fs::remove_file(root_path.join("destination")).expect("remove collision fixture");
        io.rename_noreplace(&root, &source, OsStr::new("destination"))
            .expect("rename after collision target is removed");
        assert!(!root_path.join("source").exists());
        assert!(root_path.join("destination").exists());

        io.unlink_leaf(&root, &source)
            .expect("delete renamed source by retained handle");
        assert!(!root_path.join("destination").exists());
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn identity_mismatch_blocks_unlink_of_replaced_name() {
        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("entry"), b"original").expect("entry");

        let io = UnixSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let entry = io.inspect(&root, OsStr::new("entry")).expect("open entry");
        fs::remove_file(root_path.join("entry")).expect("remove original");
        fs::write(root_path.join("entry"), b"replacement").expect("replacement");

        assert_error_contains(io.unlink_leaf(&root, &entry), "identity");
        assert_eq!(
            fs::read(root_path.join("entry")).expect("replacement remains"),
            b"replacement"
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn identity_maps_inode_to_id_and_device_to_mount_id() {
        use std::os::unix::fs::MetadataExt;

        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("entry"), b"entry").expect("entry");

        let io = UnixSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let child = io.inspect(&root, OsStr::new("entry")).expect("open child");
        let identity = io.identity(&child).expect("child identity");
        let metadata = fs::symlink_metadata(root_path.join("entry")).expect("metadata");

        assert_eq!(identity.id(), metadata.ino() as u128);
        assert_eq!(identity.mount_id(), metadata.dev());
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn root_directory_retains_its_containing_handle_until_sync() {
        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");

        let io = UnixSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open parent");
        let root = io
            .inspect(&parent, OsStr::new("root"))
            .expect("inspect root");
        io.open_directory(&root).expect("open root");
        io.remove_empty_dir(&parent, &root)
            .expect("remove root directory");
        io.sync_parent(&parent).expect("sync containing directory");

        assert!(!root_path.exists());
    }

    #[cfg(feature = "disposable-tests")]
    fn sudo(arguments: &[&OsStr]) {
        let status = std::process::Command::new("sudo")
            .arg("-n")
            .args(arguments)
            .status()
            .expect("run sudo");
        assert!(status.success(), "{arguments:?}");
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn reopen_refuses_a_name_replaced_after_inspection() {
        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        let path = root_path.join("entry");
        fs::write(&path, b"original").expect("entry");

        let io = UnixSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let entry = io
            .inspect(&root, OsStr::new("entry"))
            .expect("inspect entry");
        fs::remove_file(&path).expect("remove original");
        fs::write(&path, b"replacement").expect("replacement");

        let error = io
            .open_regular_for_shred(&entry)
            .expect_err("identity check on reopen must refuse");
        assert!(error.to_string().contains("identity"), "{error}");
        assert_eq!(
            fs::read(&path).expect("replacement remains"),
            b"replacement"
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn a_sticky_folder_refuses_removal_of_a_file_owned_by_someone_else() {
        let fixture = fixture_dir();
        let dir = fixture.path().join("sticky");
        fs::create_dir(&dir).expect("sticky directory");
        let file = dir.join("root-owned");
        fs::write(&file, b"keep").expect("root-owned file");
        sudo(&[OsStr::new("chown"), OsStr::new("root"), dir.as_os_str()]);
        sudo(&[OsStr::new("chmod"), OsStr::new("1777"), dir.as_os_str()]);
        sudo(&[OsStr::new("chown"), OsStr::new("root"), file.as_os_str()]);
        struct Cleanup {
            dir: PathBuf,
            file: PathBuf,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::process::Command::new("sudo")
                    .args(["-n", "rm", "-f"])
                    .arg(&self.file)
                    .status();
                let _ = std::process::Command::new("sudo")
                    .args(["-n", "rmdir"])
                    .arg(&self.dir)
                    .status();
            }
        }
        let _cleanup = Cleanup {
            dir: dir.clone(),
            file: file.clone(),
        };

        let io = UnixSecureTreeIo::new();
        let parent = io.open_dir_nofollow(&dir).expect("open sticky directory");
        let node = io
            .inspect(&parent, OsStr::new("root-owned"))
            .expect("inspect file");
        let error = io
            .check_removable(&parent, &node)
            .expect_err("a sticky directory must refuse the removal");
        assert_eq!(
            error.failure_reason(),
            crate::shredder::types::FailureReason::PermissionDenied
        );
        assert_eq!(fs::read(&file).expect("file remains"), b"keep");
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn an_immutable_file_is_refused_before_the_overwrite() {
        let fixture = fixture_dir();
        let dir = fixture.path().join("immutable");
        fs::create_dir(&dir).expect("immutable directory");
        let file = dir.join("locked");
        fs::write(&file, b"keep").expect("immutable file");
        #[cfg(target_os = "linux")]
        sudo(&[OsStr::new("chattr"), OsStr::new("+i"), file.as_os_str()]);
        #[cfg(target_os = "macos")]
        {
            let status = std::process::Command::new("chflags")
                .arg("uchg")
                .arg(&file)
                .status()
                .expect("run chflags");
            assert!(status.success(), "chflags uchg");
        }
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                #[cfg(target_os = "linux")]
                {
                    let _ = std::process::Command::new("sudo")
                        .args(["-n", "chattr", "-i"])
                        .arg(&self.0)
                        .status();
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = std::process::Command::new("chflags")
                        .arg("nouchg")
                        .arg(&self.0)
                        .status();
                }
            }
        }
        let _cleanup = Cleanup(file.clone());

        let io = UnixSecureTreeIo::new();
        let parent = io.open_dir_nofollow(&dir).expect("open directory");
        let node = io
            .inspect(&parent, OsStr::new("locked"))
            .expect("inspect file");
        let error = io
            .check_removable(&parent, &node)
            .expect_err("an immutable file must be refused");
        assert_eq!(
            error.failure_reason(),
            crate::shredder::types::FailureReason::PermissionDenied
        );
        assert_eq!(fs::read(&file).expect("file remains"), b"keep");
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn clear_read_only_round_trips_an_owned_file_and_folder() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = fixture_dir();
        let file = fixture.path().join("locked.txt");
        fs::write(&file, b"content").expect("write file");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).expect("file mode");
        let dir = fixture.path().join("locked-dir");
        fs::create_dir(&dir).expect("directory");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).expect("dir mode");

        let io = UnixSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open fixture");
        for (name, original) in [("locked.txt", 0o444), ("locked-dir", 0o555)] {
            let path = fixture.path().join(name);
            let node = io.inspect(&parent, OsStr::new(name)).expect("inspect");
            assert!(io.clear_read_only(&node).expect("clear read-only"));
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, original | 0o200, "{name} gained owner write");
            assert!(
                !io.clear_read_only(&node).expect("already writable"),
                "{name} is not cleared twice"
            );
            io.restore_read_only(&node).expect("restore read-only");
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, original, "{name} restored");
        }
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn a_read_only_file_owned_by_another_user_is_refused_untouched() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let fixture = fixture_dir();
        let path = fixture.path().join("root-owned");
        fs::write(&path, b"keep").expect("write file");
        sudo(&[OsStr::new("chown"), OsStr::new("root"), path.as_os_str()]);
        sudo(&[OsStr::new("chmod"), OsStr::new("0444"), path.as_os_str()]);

        let io = UnixSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open fixture");
        let node = io
            .inspect(&parent, OsStr::new("root-owned"))
            .expect("inspect");
        let error = io
            .clear_read_only(&node)
            .expect_err("a foreign-owned file must be refused");
        assert_eq!(
            error.failure_reason(),
            crate::shredder::types::FailureReason::PermissionDenied
        );
        assert!(
            error.to_string().contains("another user"),
            "the refusal names the foreign owner: {error}"
        );
        let metadata = fs::metadata(&path).expect("metadata");
        assert_eq!(metadata.uid(), 0);
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            0o444,
            "mode must be unchanged"
        );
        assert_eq!(fs::read(&path).expect("content stays"), b"keep");
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn an_immutable_read_only_folder_is_refused_untouched() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = fixture_dir();
        let dir = fixture.path().join("immutable-dir");
        fs::create_dir(&dir).expect("immutable directory");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).expect("read-only dir");
        #[cfg(target_os = "linux")]
        sudo(&[OsStr::new("chattr"), OsStr::new("+i"), dir.as_os_str()]);
        #[cfg(target_os = "macos")]
        {
            let status = std::process::Command::new("chflags")
                .arg("uchg")
                .arg(&dir)
                .status()
                .expect("run chflags");
            assert!(status.success(), "chflags uchg");
        }
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                #[cfg(target_os = "linux")]
                {
                    let _ = std::process::Command::new("sudo")
                        .args(["-n", "chattr", "-i"])
                        .arg(&self.0)
                        .status();
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = std::process::Command::new("chflags")
                        .arg("nouchg")
                        .arg(&self.0)
                        .status();
                }
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }
        let _cleanup = Cleanup(dir.clone());

        let io = UnixSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open fixture");
        let node = io
            .inspect(&parent, OsStr::new("immutable-dir"))
            .expect("inspect");
        let error = io
            .clear_read_only(&node)
            .expect_err("an immutable folder must be refused");
        assert_eq!(
            error.failure_reason(),
            crate::shredder::types::FailureReason::PermissionDenied
        );
        assert_eq!(
            fs::metadata(&dir).expect("metadata").permissions().mode() & 0o777,
            0o555,
            "mode must be unchanged"
        );
    }

    #[cfg(all(feature = "disposable-tests", target_os = "linux"))]
    #[test]
    fn a_same_device_bind_mount_is_not_crossed() {
        use std::process::Command;

        let fixture = fixture_dir();
        let root_path = fixture.path().join("root");
        let outside = fixture.path().join("outside");
        fs::create_dir(&root_path).expect("root");
        fs::create_dir(&outside).expect("outside");
        let mount_point = root_path.join("bound");
        fs::create_dir(&mount_point).expect("mount point");
        let status = Command::new("sudo")
            .args(["-n", "mount", "--bind"])
            .arg(&outside)
            .arg(&mount_point)
            .status()
            .expect("run sudo mount");
        assert!(status.success(), "bind mount fixture");
        struct Unmount(PathBuf);
        impl Drop for Unmount {
            fn drop(&mut self) {
                let _ = Command::new("sudo")
                    .args(["-n", "umount"])
                    .arg(&self.0)
                    .status();
            }
        }
        let _unmount = Unmount(mount_point);

        let io = UnixSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let error = io
            .inspect(&root, OsStr::new("bound"))
            .expect_err("a same-device bind mount must not be crossed as a child");
        assert_eq!(
            error.failure_reason(),
            crate::shredder::types::FailureReason::OtherMount
        );
        let selected = io
            .inspect_root(&root, OsStr::new("bound"))
            .expect("a selected root may enter a bind mount");
        io.open_directory(&selected)
            .expect("a selected root reopens across a bind mount");
    }

    #[cfg(all(feature = "disposable-tests", target_os = "linux"))]
    #[test]
    fn a_root_may_cross_a_mount_while_a_child_never_does() {
        use std::process::Command;

        let fixture = fixture_dir();
        let image = fixture.path().join("ext4.img");
        std::fs::File::create(&image)
            .and_then(|file| file.set_len(64 << 20))
            .expect("create image");
        let status = Command::new("mkfs.ext4")
            .args(["-q", "-F"])
            .arg(&image)
            .status()
            .expect("run mkfs.ext4");
        assert!(status.success(), "mkfs.ext4 must create the fixture");

        let mount_point = fixture.path().join("mounted");
        fs::create_dir(&mount_point).expect("mount point");
        sudo(&[
            OsStr::new("mount"),
            OsStr::new("-o"),
            OsStr::new("loop"),
            image.as_os_str(),
            mount_point.as_os_str(),
        ]);
        struct Unmount(PathBuf);
        impl Drop for Unmount {
            fn drop(&mut self) {
                let _ = Command::new("sudo")
                    .args(["-n", "umount"])
                    .arg(&self.0)
                    .status();
            }
        }
        let _unmount = Unmount(mount_point.clone());
        let inner = mount_point.join("inner");
        sudo(&[OsStr::new("mkdir"), inner.as_os_str()]);

        let io = UnixSecureTreeIo::new();
        // A child inside the selection may not enter the mount.
        let parent = io.open_dir_nofollow(fixture.path()).expect("open fixture");
        let error = io
            .inspect(&parent, OsStr::new("mounted"))
            .expect_err("a mount point inside the selection is not crossed");
        assert_eq!(
            error.failure_reason(),
            crate::shredder::types::FailureReason::OtherMount
        );
        // The way to a selected root may cross it.
        let containing = io
            .open_dir_nofollow(&inner)
            .expect("the way to a root crosses the mount");
        let ancestors = io.ancestors(&containing).expect("ancestors");
        assert!(ancestors
            .windows(2)
            .any(|pair| pair[0].mount_id() != pair[1].mount_id()));
        // The selected root itself may be the mount point.
        let root = io
            .inspect_root(&parent, OsStr::new("mounted"))
            .expect("a selected root may be a mount root");
        let identity = io.identity(&root).expect("root identity");
        assert_eq!(
            ancestors.last().expect("last ancestor").mount_id(),
            identity.mount_id()
        );
        let opened = io
            .open_directory(&root)
            .expect("a selected root reopens across the mount");
        let names = io.enumerate(&opened).expect("list the selected root");
        assert!(names
            .iter()
            .any(|name| name.as_os_str() == OsStr::new("inner")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_opened_by_path_is_listed_and_made_writable_without_a_parent() {
        // A filesystem root has no containing directory to reopen it from;
        // a folder opened by path stands for it.
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().expect("temporary fixture");
        // The adapter follows no link, and the macOS temporary path has one.
        let folder = fs::canonicalize(fixture.path())
            .expect("real temporary path")
            .join("folder");
        fs::create_dir(&folder).expect("folder");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).expect("read-only");
        let io = UnixSecureTreeIo::new();
        let dir = io.open_dir_nofollow(&folder).expect("open folder");

        let listed = io
            .open_directory(&dir.as_node())
            .and_then(|dir| io.enumerate(&dir));
        let cleared = io.clear_read_only(&dir.as_node());
        let restored = io.restore_read_only(&dir.as_node());

        assert!(listed.expect("list the folder").is_empty());
        assert!(matches!(cleared, Ok(true)), "{cleared:?}");
        restored.expect("restore the mode");
        let mode = fs::metadata(&folder)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o500);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("writable");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fat_magic_numbers_have_no_stable_ids() {
        assert!(super::unstable_filesystem_magic(0x4d44), "FAT");
        assert!(super::unstable_filesystem_magic(0x2011_BAB0), "exFAT");
        assert!(!super::unstable_filesystem_magic(0xEF53), "ext4");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fat_filesystem_names_have_no_stable_ids() {
        assert!(super::unstable_filesystem_name(b"msdos"));
        assert!(super::unstable_filesystem_name(b"exfat"));
        assert!(!super::unstable_filesystem_name(b"apfs"));
    }

    #[cfg(all(feature = "disposable-tests", target_os = "linux"))]
    #[test]
    fn a_fat_filesystem_has_no_stable_ids() {
        use std::process::Command;

        let fixture = fixture_dir();
        let image = fixture.path().join("fat.img");
        std::fs::File::create(&image)
            .and_then(|file| file.set_len(16 << 20))
            .expect("create image");
        let status = Command::new("mkfs.vfat")
            .arg(&image)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run mkfs.vfat");
        assert!(status.success(), "mkfs.vfat must create the fixture");

        let mount_point = fixture.path().join("fat");
        fs::create_dir(&mount_point).expect("mount point");
        sudo(&[
            OsStr::new("mount"),
            OsStr::new("-o"),
            OsStr::new("loop"),
            image.as_os_str(),
            mount_point.as_os_str(),
        ]);
        struct Unmount(PathBuf);
        impl Drop for Unmount {
            fn drop(&mut self) {
                let _ = Command::new("sudo")
                    .args(["-n", "umount"])
                    .arg(&self.0)
                    .status();
            }
        }
        let _unmount = Unmount(mount_point.clone());

        let mount = std::fs::File::open(&mount_point).expect("open mount point");
        let mount_fd: std::os::fd::OwnedFd = mount.into();
        assert!(!super::has_stable_ids(&mount_fd).expect("query FAT"));
        let ext4 = std::fs::File::open(fixture.path()).expect("open ext4 folder");
        let ext4_fd: std::os::fd::OwnedFd = ext4.into();
        assert!(super::has_stable_ids(&ext4_fd).expect("query ext4"));
    }
}
