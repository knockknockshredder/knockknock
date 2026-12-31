use super::plan::{ChildName, DirHandle, NodeHandle, NodeIdentity, NodeKind, RenamedNode};
use super::{Removal, SecureTreeIo};
use crate::shredder::errors::ShredError;
use crate::shredder::storage::{self, OverwriteExpectation};
use crate::shredder::streams;
use crate::shredder::types::{DeletionPolicy, FailureReason, RecoverableReason};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::mem::{size_of, MaybeUninit};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Component, Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FileIdBothDirectoryInformation, NtOpenFile, NtQueryDirectoryFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileAttributeTagInfo, FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx,
    FlushFileBuffers, GetDriveTypeW, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
    FILE_BASIC_INFO, FILE_DISPOSITION_INFO, FILE_INFO_BY_HANDLE_CLASS,
};
use windows_sys::Win32::System::Kernel::{OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::IO::{IO_STATUS_BLOCK, IO_STATUS_BLOCK_0};

const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_RAMDISK: u32 = 6;
const FILE_READ_DATA: u32 = 0x0001;
const FILE_WRITE_DATA: u32 = 0x0002;
const FILE_SHARE_READ_VALUE: u32 = 0x0001;
const FILE_SHARE_WRITE_VALUE: u32 = 0x0002;
const FILE_SHARE_DELETE_VALUE: u32 = 0x0004;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const FILE_ADD_FILE: u32 = 0x0002; // == FILE_WRITE_DATA: create entries in a directory
const FILE_DELETE_CHILD: u32 = 0x0040;
const DELETE: u32 = 0x0001_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const FILE_DISPOSITION_FLAG_DELETE: u32 = 0x0000_0001;
const FILE_DISPOSITION_FLAG_POSIX_SEMANTICS: u32 = 0x0000_0002;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000D_u32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022_u32 as i32;
const STATUS_OBJECT_NAME_COLLISION: i32 = 0xC000_0035_u32 as i32;
// Win32 answers of a filesystem without POSIX delete (FAT32, exFAT).
const ERROR_INVALID_FUNCTION: i32 = 1;
const ERROR_NOT_SUPPORTED: i32 = 50;
const ERROR_INVALID_PARAMETER: i32 = 87;
const STATUS_NO_MORE_FILES: i32 = 0x8000_0006_u32 as i32;
const STATUS_SUCCESS: i32 = 0;

const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;
const FOS_ALLOWMULTISELECT: u32 = 0x200;
const FOS_NODEREFERENCELINKS: u32 = 0x0010_0000;

/// How much access a retained handle holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HandleLevel {
    /// Identity and attribute queries only.
    Inspect,
    /// A folder whose entries are listed and removed through it: list, flush
    /// and rename-destination rights, never DELETE.
    List,
    /// An item being destroyed: full mutation access including DELETE.
    Destructive,
}

struct HandleEntry {
    handle: OwnedHandle,
    identity: NodeIdentity,
    name: OsString,
    parent_id: Option<u64>,
    /// For a directory opened by path, every directory passed on the way.
    ancestors: Vec<NodeIdentity>,
    level: HandleLevel,
    /// The read-only attribute was cleared and must be put back if the entry
    /// stays.
    read_only_cleared: bool,
}

#[derive(Default)]
struct HandleTable {
    next_id: u64,
    entries: HashMap<u64, HandleEntry>,
}

impl HandleTable {
    fn entry(&self, id: u64) -> Result<&HandleEntry, ShredError> {
        self.entries.get(&id).ok_or_else(|| {
            ShredError::ValidationFailed("unknown secure Windows handle".to_string())
        })
    }

    /// The entry, after checking that its handle still names the same object.
    fn verified(&self, id: u64) -> Result<&HandleEntry, ShredError> {
        let entry = self.entry(id)?;
        verify_entry_identity(entry, entry.handle.as_raw_handle())?;
        Ok(entry)
    }

    fn directory(&self, id: u64) -> Result<&HandleEntry, ShredError> {
        let entry = self.verified(id)?;
        if entry.identity.kind() != NodeKind::Directory {
            return Err(ShredError::ValidationFailed(
                "secure handle is not a directory".to_string(),
            ));
        }
        Ok(entry)
    }

    /// Reopen the name under the held parent for more access on the same
    /// object. `ReOpenFile` is denied write access on directories, so the name
    /// is opened again. The old handle stays open until the identity has
    /// matched, so that identity cannot have been reused. Asking for
    /// `Destructive` on a folder held open without delete sharing fails only
    /// here, when the folder itself is about to be removed.
    fn upgrade(&mut self, id: u64, target: HandleLevel) -> Result<(), ShredError> {
        let entry = self.verified(id)?;
        if entry.level == target || entry.level == HandleLevel::Destructive {
            return Ok(());
        }
        let role = match target {
            HandleLevel::Inspect => return Ok(()),
            HandleLevel::List => OpenRole::List,
            HandleLevel::Destructive => OpenRole::Destructive,
        };
        let parent_id = entry.parent_id.ok_or_else(|| {
            ShredError::ValidationFailed("secure Windows handle has no parent".to_string())
        })?;
        let opened = open_relative(
            self.directory(parent_id)?.handle.as_raw_handle(),
            &entry.name,
            role,
        )?;
        if opened.identity != entry.identity {
            return Err(ShredError::refused(
                FailureReason::Changed,
                "object changed before it was opened for writing",
            ));
        }
        let entry = self.entries.get_mut(&id).ok_or_else(|| {
            ShredError::ValidationFailed("secure Windows handle disappeared".to_string())
        })?;
        entry.handle = opened.handle;
        entry.level = target;
        Ok(())
    }

    /// Check that `node` is still the entry of that name in `parent`.
    fn verify_name(&self, parent: &DirHandle, node: &NodeHandle) -> Result<(), ShredError> {
        let parent_entry = self.directory(parent.id())?;
        let node_entry = self.verified(node.id())?;
        if node_entry.parent_id != Some(parent.id()) {
            return Err(ShredError::ValidationFailed(
                "mutation parent identity mismatch".to_string(),
            ));
        }
        let current = open_relative(
            parent_entry.handle.as_raw_handle(),
            &node_entry.name,
            OpenRole::Inspect,
        )?;
        if current.identity != node_entry.identity {
            return Err(ShredError::refused(
                FailureReason::Changed,
                "mutation target identity mismatch",
            ));
        }
        Ok(())
    }
}

pub(crate) struct WindowsSecureTreeIo {
    table: Mutex<HandleTable>,
}

impl WindowsSecureTreeIo {
    /// Open `path` one component at a time; `last` is the access asked for
    /// on the final directory.
    fn walk(&self, path: &Path, last: OpenRole) -> Result<DirHandle, ShredError> {
        let (drive_letter, components) = validate_dir_path(path)?;
        let volume_root = format!("{}:\\", drive_letter as char);
        // A selected volume root hosts removals like any selected folder.
        let selected = components.is_empty().then_some(last);
        let mut current = open_fixed_volume_root(&volume_root, selected)?;
        // `subst` points a local letter at any path; only the open handle
        // shows that it is a share.
        if is_share_path(&final_path(current.as_raw_handle())?) {
            return Err(ShredError::NetworkDrive(path.to_path_buf()));
        }
        let volume_identity = query_identity(current.as_raw_handle())?;
        let mut identity = volume_identity;
        let mut ancestors = vec![volume_identity];

        for (index, component) in components.iter().enumerate() {
            let role = if index + 1 == components.len() {
                last
            } else {
                OpenRole::Traverse
            };
            let opened = open_relative(current.as_raw_handle(), component, role)?;
            if opened.identity.kind() == NodeKind::Link {
                return Err(ShredError::refused(
                    FailureReason::Link,
                    "reparse point in execution root is not safe",
                ));
            }
            if opened.identity.kind() != NodeKind::Directory {
                return Err(ShredError::ValidationFailed(
                    "root path component is not a directory".to_string(),
                ));
            }
            current = opened.handle;
            identity = opened.identity;
            ancestors.push(identity);
        }

        let mut table = self.lock_table()?;
        let id = Self::insert_entry(
            &mut table,
            HandleEntry {
                handle: current,
                identity,
                name: OsString::new(),
                parent_id: None,
                ancestors,
                level: HandleLevel::List,
                read_only_cleared: false,
            },
        )?;
        Ok(DirHandle::new(id))
    }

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
            ShredError::ValidationFailed("secure Windows handle table is poisoned".to_string())
        })
    }

    fn insert_entry(table: &mut HandleTable, entry: HandleEntry) -> Result<u64, ShredError> {
        let id = table.next_id;
        table.next_id = table.next_id.checked_add(1).ok_or_else(|| {
            ShredError::ValidationFailed("secure Windows handle table is exhausted".to_string())
        })?;
        table.entries.insert(id, entry);
        Ok(id)
    }

    /// Delete the verified object by its handle. Without POSIX delete the name
    /// stays until the last handle closes, so it is looked up again.
    fn delete(&self, parent: &DirHandle, node: &NodeHandle) -> Result<Removal, ShredError> {
        let mut table = self.lock_table()?;
        let posix = set_delete_disposition(&table.entry(node.id())?.handle)?;
        let Some(entry) = table.entries.remove(&node.id()) else {
            return Err(ShredError::ValidationFailed(
                "removed secure Windows handle disappeared".to_string(),
            ));
        };
        drop(entry.handle);
        if posix {
            return Ok(Removal::Confirmed);
        }
        let found = open_relative(
            table.directory(parent.id())?.handle.as_raw_handle(),
            &entry.name,
            OpenRole::Inspect,
        );
        Ok(match found {
            Err(error) if error.failure_reason() == FailureReason::NotFound => Removal::Confirmed,
            _ => Removal::Unconfirmed,
        })
    }
}

struct OpenedComponent {
    handle: OwnedHandle,
    identity: NodeIdentity,
}

/// Access-rights role of a single relative component open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenRole {
    /// Identity and attribute queries only.
    Inspect,
    /// Read and change file attributes only, without write data or DELETE.
    Attributes,
    /// Intermediate path component: traversal/read only, never DELETE.
    Traverse,
    /// Directory that hosts the no-replace rename of a root (its containing
    /// directory): traversal plus rename-destination rights. Deliberately
    /// omits DELETE so a directory pinned by the shell without
    /// FILE_SHARE_DELETE can still be opened.
    RenameParent,
    /// A folder opened to list its entries and host removal of them: list,
    /// flush and rename-destination rights, never DELETE. A folder held open
    /// without delete sharing can still be opened with these rights, so its
    /// contents are removed before the folder itself asks for DELETE.
    List,
    /// An item being destroyed: full mutation access including DELETE.
    Destructive,
}

/// Access mask for the one retry after Windows refuses a parent or listing
/// open with access denied: the same rights without FILE_DELETE_CHILD, which
/// a folder that grants only "Modify" does not include. The item opened for
/// destruction keeps DELETE and never retries.
fn access_without_delete_child(role: OpenRole) -> Option<u32> {
    match role {
        OpenRole::RenameParent | OpenRole::List => Some(access(role) & !FILE_DELETE_CHILD),
        OpenRole::Inspect | OpenRole::Traverse | OpenRole::Attributes | OpenRole::Destructive => {
            None
        }
    }
}

fn access(role: OpenRole) -> u32 {
    let list_and_rename =
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE | FILE_ADD_FILE | FILE_DELETE_CHILD;
    match role {
        OpenRole::Inspect => FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        OpenRole::Traverse => FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        OpenRole::RenameParent | OpenRole::List => list_and_rename,
        OpenRole::Attributes => FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
        OpenRole::Destructive => {
            FILE_READ_DATA
                | FILE_READ_ATTRIBUTES
                | SYNCHRONIZE
                | FILE_WRITE_DATA
                | FILE_WRITE_ATTRIBUTES
                | DELETE
        }
    }
}

impl SecureTreeIo for WindowsSecureTreeIo {
    fn open_dir_nofollow(&self, path: &Path) -> Result<DirHandle, ShredError> {
        self.walk(path, OpenRole::RenameParent)
    }

    fn open_dir_for_check(&self, path: &Path) -> Result<DirHandle, ShredError> {
        self.walk(path, OpenRole::Traverse)
    }

    fn ancestors(&self, dir: &DirHandle) -> Result<Vec<NodeIdentity>, ShredError> {
        Ok(self.lock_table()?.entry(dir.id())?.ancestors.clone())
    }

    fn reported_path(&self, node: &NodeHandle) -> Result<PathBuf, ShredError> {
        final_path(
            self.lock_table()?
                .verified(node.id())?
                .handle
                .as_raw_handle(),
        )
    }

    fn enumerate(&self, dir: &DirHandle) -> Result<Vec<ChildName>, ShredError> {
        let table = self.lock_table()?;
        enumerate_handle(table.directory(dir.id())?.handle.as_raw_handle())
    }

    fn inspect(&self, parent: &DirHandle, name: &OsStr) -> Result<NodeHandle, ShredError> {
        validate_component(name)?;
        let mut table = self.lock_table()?;
        let opened = open_relative(
            table.directory(parent.id())?.handle.as_raw_handle(),
            name,
            OpenRole::Inspect,
        )?;
        let id = Self::insert_entry(
            &mut table,
            HandleEntry {
                handle: opened.handle,
                identity: opened.identity,
                name: name.to_os_string(),
                parent_id: Some(parent.id()),
                ancestors: Vec::new(),
                level: HandleLevel::Inspect,
                read_only_cleared: false,
            },
        )?;
        Ok(NodeHandle::new(id))
    }

    fn open_directory(&self, node: &NodeHandle) -> Result<DirHandle, ShredError> {
        let mut table = self.lock_table()?;
        table.directory(node.id())?;
        table.upgrade(node.id(), HandleLevel::List)?;
        Ok(node.as_dir())
    }

    fn identity(&self, node: &NodeHandle) -> Result<NodeIdentity, ShredError> {
        Ok(self.lock_table()?.verified(node.id())?.identity)
    }

    fn link_count(&self, node: &NodeHandle) -> Result<u64, ShredError> {
        let table = self.lock_table()?;
        query_link_count(table.verified(node.id())?.handle.as_raw_handle())
    }

    /// Delete and write access are requested by `open_regular_for_shred`, so a
    /// file that cannot be removed fails there, before anything is written.
    fn check_removable(&self, _parent: &DirHandle, _node: &NodeHandle) -> Result<(), ShredError> {
        Ok(())
    }

    fn clear_read_only(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        let mut table = self.lock_table()?;
        let entry = table.verified(node.id())?;
        let attributes = query_attributes(entry.handle.as_raw_handle())?;
        if attributes & FILE_ATTRIBUTE_READONLY == 0 {
            return Ok(false);
        }
        // A volume root stays, and its attribute blocks nothing inside it.
        let Some(parent_id) = entry.parent_id else {
            return Ok(false);
        };
        let opened = open_relative(
            table.directory(parent_id)?.handle.as_raw_handle(),
            &entry.name,
            OpenRole::Attributes,
        )?;
        if opened.identity != entry.identity {
            return Err(ShredError::refused(
                FailureReason::Changed,
                "object changed before its read-only attribute was cleared",
            ));
        }
        set_read_only(opened.handle.as_raw_handle(), attributes, false)?;
        drop(opened);
        if let Some(entry) = table.entries.get_mut(&node.id()) {
            entry.read_only_cleared = true;
        }
        Ok(true)
    }

    fn restore_read_only(&self, node: &NodeHandle) -> Result<(), ShredError> {
        let mut table = self.lock_table()?;
        if !table.entry(node.id())?.read_only_cleared {
            return Ok(());
        }
        let entry = table.verified(node.id())?;
        let parent_id = entry.parent_id.ok_or_else(|| {
            ShredError::ValidationFailed("secure Windows handle has no parent".to_string())
        })?;
        let opened = open_relative(
            table.directory(parent_id)?.handle.as_raw_handle(),
            &entry.name,
            OpenRole::Attributes,
        )?;
        if opened.identity != entry.identity {
            return Err(ShredError::refused(
                FailureReason::Changed,
                "object changed before its read-only attribute was restored",
            ));
        }
        let attributes = query_attributes(opened.handle.as_raw_handle())?;
        set_read_only(opened.handle.as_raw_handle(), attributes, true)?;
        drop(opened);
        if let Some(entry) = table.entries.get_mut(&node.id()) {
            entry.read_only_cleared = false;
        }
        Ok(())
    }

    fn has_stable_ids(&self, dir: &DirHandle) -> Result<bool, ShredError> {
        let table = self.lock_table()?;
        let name = filesystem_name(table.directory(dir.id())?.handle.as_raw_handle())?;
        Ok(!["fat", "fat32", "exfat"]
            .iter()
            .any(|fat| name.eq_ignore_ascii_case(fat)))
    }

    fn read_only(&self, node: &NodeHandle) -> Result<File, ShredError> {
        let table = self.lock_table()?;
        let duplicate = duplicate_raw_handle(table.verified(node.id())?.handle.as_raw_handle())?;
        // SAFETY: `duplicate` is a newly owned handle returned by DuplicateHandle;
        // ownership is transferred exactly once to the returned File.
        Ok(unsafe { File::from_raw_handle(duplicate as RawHandle) })
    }

    fn is_reparse_file(&self, node: &NodeHandle) -> Result<bool, ShredError> {
        let table = self.lock_table()?;
        let entry = table.verified(node.id())?;
        let attributes = query_attributes(entry.handle.as_raw_handle())?;
        Ok(entry.identity.kind() == NodeKind::RegularFile
            && attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }

    fn volume_expectation(&self, dir: &DirHandle) -> Option<RecoverableReason> {
        match self.read_only(&dir.as_node()) {
            Ok(folder) => storage::volume_expectation(&folder).reason(),
            Err(_) => Some(RecoverableReason::FilesystemUnknown),
        }
    }

    fn overwrite_folder_streams(
        &self,
        dir: &DirHandle,
        policy: DeletionPolicy,
    ) -> Result<Option<RecoverableReason>, ShredError> {
        // A duplicate, so that the table is not locked during the passes.
        let folder = self.read_only(&dir.as_node())?;
        let handle = folder.as_handle();
        Ok(match streams::overwrite_named_streams(handle, policy) {
            Ok(streams) => {
                let check = streams.write_check();
                streams
                    .confirm(handle, OverwriteExpectation::InPlace)
                    .reason()
                    .or_else(|| crate::shredder::unread_from_drive(check))
            }
            Err(_) => Some(RecoverableReason::StreamOverwriteFailed),
        })
    }

    fn open_regular_for_shred(&self, node: &NodeHandle) -> Result<File, ShredError> {
        let mut table = self.lock_table()?;
        if table.entry(node.id())?.identity.kind() != NodeKind::RegularFile {
            return Err(ShredError::ValidationFailed(
                "secure shred open requires a regular file".to_string(),
            ));
        }
        table.upgrade(node.id(), HandleLevel::Destructive)?;
        let duplicate = duplicate_raw_handle(table.entry(node.id())?.handle.as_raw_handle())?;
        // SAFETY: `duplicate` is a newly owned handle returned by DuplicateHandle;
        // ownership is transferred exactly once to the returned File.
        Ok(unsafe { File::from_raw_handle(duplicate as RawHandle) })
    }

    fn rename_noreplace(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
        new_name: &OsStr,
    ) -> Result<RenamedNode, ShredError> {
        validate_component(new_name)?;
        let mut table = self.lock_table()?;
        table.verify_name(parent, node)?;
        table.upgrade(node.id(), HandleLevel::Destructive)?;
        let source = &table.entry(node.id())?.handle;
        let root_directory = table.directory(parent.id())?.handle.as_raw_handle();
        let destination = encode_component(new_name)?;
        let mut bytes =
            vec![0u8; size_of::<RawRenameInfo>() - size_of::<u16>() + destination.len() * 2];
        let info = bytes.as_mut_ptr() as *mut RawRenameInfo;
        // SAFETY: `bytes` is sized for the fixed header plus the UTF-16 tail and
        // remains alive for the synchronous native rename call.
        unsafe {
            (*info).replace_if_exists = 0;
            (*info).root_directory = root_directory;
            (*info).file_name_length = (destination.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(
                destination.as_ptr(),
                (*info).file_name.as_mut_ptr(),
                destination.len(),
            );
            let mut io_status = IO_STATUS_BLOCK {
                Anonymous: IO_STATUS_BLOCK_0 { Status: 0 },
                Information: 0,
            };
            let status = NtSetInformationFile(
                source.as_raw_handle() as HANDLE,
                &mut io_status,
                info.cast(),
                bytes.len() as u32,
                10,
            ) as i32;
            if status == STATUS_OBJECT_NAME_COLLISION {
                return Err(ShredError::ValidationFailed(
                    "safe no-replace rename rejected an existing destination".to_string(),
                ));
            }
            if status != STATUS_SUCCESS {
                return Err(nt_error("safe no-replace rename", status));
            }
        }

        if let Some(entry) = table.entries.get_mut(&node.id()) {
            entry.name = new_name.to_os_string();
        }
        Ok(RenamedNode::new())
    }

    fn unlink_leaf(&self, parent: &DirHandle, node: &NodeHandle) -> Result<Removal, ShredError> {
        {
            let mut table = self.lock_table()?;
            table.verify_name(parent, node)?;
            if table.entry(node.id())?.identity.kind() == NodeKind::Directory {
                return Err(ShredError::ValidationFailed(
                    "unlink_leaf received a directory handle".to_string(),
                ));
            }
            table.upgrade(node.id(), HandleLevel::Destructive)?;
        }
        self.delete(parent, node)
    }

    fn remove_empty_dir(
        &self,
        parent: &DirHandle,
        node: &NodeHandle,
    ) -> Result<Removal, ShredError> {
        {
            let mut table = self.lock_table()?;
            table.verify_name(parent, node)?;
            table.directory(node.id())?;
            // DELETE is asked for only now, when the folder itself is removed.
            table.upgrade(node.id(), HandleLevel::Destructive)?;
        }
        self.delete(parent, node)
    }

    fn sync_parent(&self, parent: &DirHandle) -> Result<(), ShredError> {
        let table = self.lock_table()?;
        let handle = &table.directory(parent.id())?.handle;
        // SAFETY: the handle is owned by the table and remains valid while the
        // mutex guard is held for this synchronous flush.
        if unsafe { FlushFileBuffers(handle.as_raw_handle()) } == 0 {
            return Err(io_error("sync parent", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn close(&self, node: &NodeHandle) {
        if let Ok(mut table) = self.lock_table() {
            table.entries.remove(&node.id());
        }
    }
}

#[repr(C)]
struct RawRenameInfo {
    replace_if_exists: i32,
    root_directory: HANDLE,
    file_name_length: u32,
    file_name: [u16; 1],
}

#[repr(C)]
struct RawDispositionInfoEx {
    flags: u32,
}

/// Open a drive root by its full path. `selected` is the role of a root that is
/// itself the target's folder. Windows grants a user less on many drive roots,
/// so each refusal asks for less, down to read access.
fn open_fixed_volume_root(
    root: &str,
    selected: Option<OpenRole>,
) -> Result<OwnedHandle, ShredError> {
    let read = windows::Win32::Storage::FileSystem::FILE_GENERIC_READ.0;
    let wanted = [
        selected.map(access),
        selected.and_then(access_without_delete_child),
    ];
    for rights in wanted.into_iter().flatten() {
        match create_volume_root_handle(root, rights) {
            Err(error) if error.failure_reason() == FailureReason::PermissionDenied => {}
            opened => return opened,
        }
    }
    create_volume_root_handle(root, read)
}

fn create_volume_root_handle(root: &str, rights: u32) -> Result<OwnedHandle, ShredError> {
    let wide = root
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // SAFETY: `wide` is NUL-terminated and all other arguments are constants or
    // null optional pointers. This is the only full-path CreateFileW call in the
    // adapter; all selected components use RootDirectory-relative NtOpenFile.
    let handle = unsafe {
        windows::Win32::Storage::FileSystem::CreateFileW(
            windows::core::PCWSTR(wide.as_ptr()),
            rights,
            windows::Win32::Storage::FileSystem::FILE_SHARE_READ
                | windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE
                | windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE,
            None,
            windows::Win32::Storage::FileSystem::OPEN_EXISTING,
            windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS
                | windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| {
        // The HRESULT of a Win32 error keeps its code in the low word.
        io_error(
            "open volume root",
            std::io::Error::from_raw_os_error(error.code().0 & 0xFFFF),
        )
    })?;
    if handle.0 == INVALID_HANDLE_VALUE || handle.0.is_null() {
        return Err(io_error(
            "open volume root",
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: CreateFileW returned a valid owned handle and this function returns
    // it through OwnedHandle exactly once.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0 as RawHandle) })
}

fn open_relative(
    parent: RawHandle,
    component: &OsStr,
    role: OpenRole,
) -> Result<OpenedComponent, ShredError> {
    let name = encode_component(component)?;
    // Only items being destroyed request DELETE. Intermediates stay
    // traversal/read-only and a root's containing directory adds exactly the
    // rename-destination rights (FILE_ADD_FILE | FILE_DELETE_CHILD) the
    // no-replace rename requires on its root_directory handle. Requesting
    // DELETE on a directory held by the shell without FILE_SHARE_DELETE fails
    // with STATUS_SHARING_VIOLATION, which is why the containing-directory mask
    // must never include DELETE. FILE_READ_DATA == FILE_LIST_DIRECTORY, and
    // FILE_ADD_FILE (== FILE_WRITE_DATA) also satisfies FlushFileBuffers.
    let mut attempt = open_relative_once(parent, &name, access(role));
    if attempt.0 == STATUS_ACCESS_DENIED {
        if let Some(fallback) = access_without_delete_child(role) {
            attempt = open_relative_once(parent, &name, fallback);
        }
    }
    let (status, handle) = attempt;
    if status != STATUS_SUCCESS {
        return Err(nt_error("open relative component", status));
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(ShredError::ValidationFailed(
            "relative native open returned an invalid handle".to_string(),
        ));
    }
    // SAFETY: NtOpenFile returned a valid handle and this function assumes its
    // ownership exactly once.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) };
    let identity = query_identity(owned.as_raw_handle())?;
    Ok(OpenedComponent {
        handle: owned,
        identity,
    })
}

/// One RootDirectory-relative open, including the compatibility retry for
/// Windows releases that reject OBJ_DONT_REPARSE with STATUS_INVALID_PARAMETER.
/// Returns the final NTSTATUS and handle.
fn open_relative_once(parent: RawHandle, name: &[u16], desired_access: u32) -> (i32, HANDLE) {
    let mut unicode = windows_sys::Win32::Foundation::UNICODE_STRING {
        Length: (name.len() * 2) as u16,
        MaximumLength: (name.len() * 2) as u16,
        Buffer: name.as_ptr() as *mut u16,
    };
    let mut attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent as HANDLE,
        ObjectName: &mut unicode,
        Attributes: (OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE) as u32,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut handle = null_mut();
    let mut io_status = IO_STATUS_BLOCK {
        Anonymous: IO_STATUS_BLOCK_0 { Status: 0 },
        Information: 0,
    };
    let share_access = FILE_SHARE_READ_VALUE | FILE_SHARE_WRITE_VALUE | FILE_SHARE_DELETE_VALUE;
    // Synchronous handles only: the open-file shredder (and any other std
    // file I/O) issues synchronous ReadFile/WriteFile calls with a null
    // OVERLAPPED, which Windows rejects with STATUS_INVALID_PARAMETER on
    // asynchronous handles. Without this flag no file could ever be shredded
    // through the secure adapter.
    let open_options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    // SAFETY: all pointers refer to stack values or the live UTF-16 component;
    // NtOpenFile is synchronous and consumes only the one relative component.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            desired_access,
            &attributes,
            &mut io_status,
            share_access,
            open_options,
        )
    } as i32;
    if status == STATUS_INVALID_PARAMETER {
        // Windows releases predating OBJ_DONT_REPARSE reject the flag with
        // STATUS_INVALID_PARAMETER. Retry the exact same one-component,
        // RootDirectory-relative open while retaining FILE_OPEN_REPARSE_POINT;
        // tag verification below still prevents following any reparse node.
        attributes.Attributes = OBJ_CASE_INSENSITIVE as u32;
        handle = null_mut();
        io_status = IO_STATUS_BLOCK {
            Anonymous: IO_STATUS_BLOCK_0 { Status: 0 },
            Information: 0,
        };
        // SAFETY: this is the documented compatibility retry described above;
        // it remains relative to the trusted parent handle and opens no path.
        let retry_status = unsafe {
            NtOpenFile(
                &mut handle,
                desired_access,
                &attributes,
                &mut io_status,
                share_access,
                open_options,
            )
        } as i32;
        return (retry_status, handle);
    }
    (status, handle)
}

fn enumerate_handle(handle: RawHandle) -> Result<Vec<ChildName>, ShredError> {
    let mut buffer = vec![0u8; 64 * 1024];
    let mut names = Vec::new();
    let mut restart_scan = true;
    loop {
        let mut io_status = IO_STATUS_BLOCK {
            Anonymous: IO_STATUS_BLOCK_0 { Status: 0 },
            Information: 0,
        };
        // SAFETY: `buffer` is writable for its full length and the directory
        // handle is trusted. The query is synchronous with no APC callback.
        let status = unsafe {
            NtQueryDirectoryFile(
                handle as HANDLE,
                null_mut(),
                None,
                null(),
                &mut io_status,
                buffer.as_mut_ptr() as *mut _,
                buffer.len() as u32,
                FileIdBothDirectoryInformation,
                0,
                null(),
                restart_scan as u8,
            )
        } as i32;
        if status == STATUS_NO_MORE_FILES {
            break;
        }
        if status != STATUS_SUCCESS {
            return Err(nt_error("enumerate trusted directory handle", status));
        }

        let bytes_used = io_status.Information;
        if bytes_used == 0 {
            break;
        }
        // The 8-byte alignment of the FileId field pushes FileName to offset
        // 104, not the 102 implied by the unaligned field listing. Parsing
        // against the wrong header reads names six bytes late and rejects the
        // final record of every enumeration.
        let header_length = file_name_offset();
        let mut offset = 0usize;
        while offset < bytes_used {
            if bytes_used - offset < size_of::<u32>() {
                return Err(ShredError::ValidationFailed(
                    "directory enumeration returned a truncated record".to_string(),
                ));
            }
            // SAFETY: the kernel filled `buffer`; bounds are checked before each
            // record and the structure is only read within the returned bytes.
            let record = unsafe {
                &*(buffer.as_ptr().add(offset)
                    as *const windows_sys::Wdk::Storage::FileSystem::FILE_ID_BOTH_DIR_INFORMATION)
            };
            let name_length = record.FileNameLength as usize;
            if name_length % 2 != 0 || offset + header_length + name_length > bytes_used {
                return Err(ShredError::ValidationFailed(
                    "directory enumeration returned an invalid name record".to_string(),
                ));
            }
            // SAFETY: the checked record bounds include the UTF-16 file-name
            // payload, and the slice remains within `buffer` for this iteration.
            let name =
                unsafe { std::slice::from_raw_parts(record.FileName.as_ptr(), name_length / 2) };
            if name != [b'.' as u16] && name != [b'.' as u16, b'.' as u16] {
                names.push(ChildName::new(OsString::from_wide(name)));
            }
            let next = record.NextEntryOffset as usize;
            if next == 0 {
                break;
            }
            if next > bytes_used - offset {
                return Err(ShredError::ValidationFailed(
                    "directory enumeration returned an invalid record offset".to_string(),
                ));
            }
            offset += next;
        }
        restart_scan = false;
    }
    Ok(names)
}

fn file_name_offset() -> usize {
    // offsetof(FILE_ID_BOTH_DIR_INFORMATION, FileName), computed from a
    // zeroed instance so the parser stays correct if the layout changes.
    let instance = windows_sys::Wdk::Storage::FileSystem::FILE_ID_BOTH_DIR_INFORMATION {
        NextEntryOffset: 0,
        FileIndex: 0,
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        EndOfFile: 0,
        AllocationSize: 0,
        FileAttributes: 0,
        FileNameLength: 0,
        EaSize: 0,
        ShortNameLength: 0,
        ShortName: [0; 12],
        FileId: 0,
        FileName: [0; 1],
    };
    (&instance.FileName as *const u16 as usize) - (&instance as *const _ as usize)
}

/// Hard-link count of an already-open handle (M6 preflight and execution-time
/// recheck). Never opens by path.
fn query_link_count(handle: RawHandle) -> Result<u64, ShredError> {
    link_count(handle).map_err(|error| io_error("inspect Windows link count", error))
}

/// How many names the open file has.
pub(crate) fn link_count(handle: RawHandle) -> std::io::Result<u64> {
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: `information` is writable storage for the documented structure
    // and `handle` is owned by the caller.
    if unsafe { GetFileInformationByHandle(handle as HANDLE, information.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: GetFileInformationByHandle returned success and initialized the
    // complete BY_HANDLE_FILE_INFORMATION structure.
    let information = unsafe { information.assume_init() };
    Ok(information.nNumberOfLinks as u64)
}

/// The reparse tag bit of names that stand for another object, such as links
/// and junctions (`IsReparseTagNameSurrogate`).
const NAME_SURROGATE: u32 = 0x2000_0000;

pub(crate) fn query_identity(handle: RawHandle) -> Result<NodeIdentity, ShredError> {
    let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: `information` is writable storage for the documented structure and
    // `handle` is owned by the caller.
    if unsafe { GetFileInformationByHandle(handle as HANDLE, information.as_mut_ptr()) } == 0 {
        return Err(io_error(
            "inspect Windows handle",
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: GetFileInformationByHandle returned success and initialized the
    // complete BY_HANDLE_FILE_INFORMATION structure.
    let information = unsafe { information.assume_init() };
    let attributes = information.dwFileAttributes;
    let directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    // Asked only of a reparse point: FAT32 has none and answers the query with
    // an error.
    let tag = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        match query_reparse_tag(handle)? {
            0 => {
                return Err(ShredError::ValidationFailed(
                    "reparse node has no verifiable reparse tag".to_string(),
                ))
            }
            tag => Some(tag),
        }
    } else {
        None
    };
    // A file whose tag stands for no other name is a file with its content
    // kept elsewhere; a folder with any tag is treated as a link.
    let kind = match tag {
        Some(tag) if directory || tag & NAME_SURROGATE != 0 => NodeKind::Link,
        _ if directory => NodeKind::Directory,
        _ => NodeKind::RegularFile,
    };
    let id = ((information.nFileIndexHigh as u128) << 32) | information.nFileIndexLow as u128;
    Ok(NodeIdentity::new(
        id,
        information.dwVolumeSerialNumber as u64,
        kind,
    ))
}

fn query_reparse_tag(handle: RawHandle) -> Result<u32, ShredError> {
    let mut tag = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: `tag` is writable storage for the documented tag structure.
    if unsafe {
        GetFileInformationByHandleEx(
            handle as HANDLE,
            FileAttributeTagInfo,
            &mut tag as *mut _ as *mut _,
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(io_error(
            "inspect Windows reparse tag",
            std::io::Error::last_os_error(),
        ));
    }
    Ok(tag.ReparseTag)
}

fn verify_entry_identity(
    entry: &HandleEntry,
    handle: RawHandle,
) -> Result<NodeIdentity, ShredError> {
    let actual = query_identity(handle)?;
    if actual != entry.identity {
        return Err(ShredError::ValidationFailed(
            "Windows handle identity mismatch".to_string(),
        ));
    }
    Ok(actual)
}

/// Mark the object for deletion. Returns whether POSIX delete was available.
fn set_delete_disposition(handle: &OwnedHandle) -> Result<bool, ShredError> {
    let information = RawDispositionInfoEx {
        flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    // SAFETY: `information` is valid for the synchronous handle-based call. No
    // pathname or diagnostic path participates in deletion.
    if unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle() as HANDLE,
            FileDispositionInfoEx as FILE_INFO_BY_HANDLE_CLASS,
            &information as *const _ as *const _,
            size_of::<RawDispositionInfoEx>() as u32,
        )
    } != 0
    {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if !matches!(
        error.raw_os_error(),
        Some(ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION)
    ) {
        return Err(io_error("delete verified Windows handle", error));
    }
    let classic = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `classic` is valid for the synchronous handle-based call.
    if unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            &classic as *const _ as *const _,
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io_error(
            "delete verified Windows handle",
            std::io::Error::last_os_error(),
        ));
    }
    Ok(false)
}

/// File attributes of an open handle, including the read-only attribute.
fn query_attributes(handle: RawHandle) -> Result<u32, ShredError> {
    let mut info = MaybeUninit::<FILE_BASIC_INFO>::zeroed();
    // SAFETY: `info` is writable for its size and `handle` is open for
    // attribute queries.
    if unsafe {
        GetFileInformationByHandleEx(
            handle as HANDLE,
            FileBasicInfo,
            info.as_mut_ptr().cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io_error(
            "query file attributes",
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: the call succeeded and initialized the structure.
    Ok(unsafe { info.assume_init() }.FileAttributes)
}

/// Set or clear FILE_ATTRIBUTE_READONLY on a handle opened for writing
/// attributes. Zero times leave the recorded times unchanged.
fn set_read_only(handle: RawHandle, attributes: u32, read_only: bool) -> Result<(), ShredError> {
    let file_attributes = if read_only {
        attributes | FILE_ATTRIBUTE_READONLY
    } else {
        attributes & !FILE_ATTRIBUTE_READONLY
    };
    let info = FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        // Zero would mean "leave the attributes as they are".
        FileAttributes: match file_attributes {
            0 => FILE_ATTRIBUTE_NORMAL,
            attributes => attributes,
        },
    };
    // SAFETY: `info` is valid for the call and the handle has
    // FILE_WRITE_ATTRIBUTES.
    if unsafe {
        SetFileInformationByHandle(
            handle as HANDLE,
            FileBasicInfo,
            (&info as *const FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io_error(
            "change read-only attribute",
            std::io::Error::last_os_error(),
        ));
    }
    Ok(())
}

fn filesystem_name(handle: RawHandle) -> Result<String, ShredError> {
    // MAX_PATH + 1, the size GetVolumeInformationByHandleW documents.
    let mut name = [0u16; 261];
    // SAFETY: `name` is writable for its stated length and the other outputs
    // are optional.
    if unsafe {
        GetVolumeInformationByHandleW(
            handle as HANDLE,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } == 0
    {
        return Err(io_error(
            "query volume filesystem",
            std::io::Error::last_os_error(),
        ));
    }
    let length = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..length]))
}

/// The path of an open handle, with long names and the real drive.
fn final_path(handle: RawHandle) -> Result<PathBuf, ShredError> {
    let mut buffer = vec![0u16; 260];
    loop {
        // SAFETY: `buffer` is writable for its stated length. Flags 0 are
        // VOLUME_NAME_DOS and FILE_NAME_NORMALIZED.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                handle as HANDLE,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        } as usize;
        if length == 0 {
            return Err(io_error("handle path", std::io::Error::last_os_error()));
        }
        // A short buffer is answered with the size it needs.
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(crate::shredder::policy::without_verbatim_prefix(
                PathBuf::from(OsString::from_wide(&buffer)),
            ));
        }
        buffer.resize(length, 0);
    }
}

fn duplicate_raw_handle(handle: RawHandle) -> Result<HANDLE, ShredError> {
    let mut duplicate = null_mut();
    // SAFETY: the source handle is owned by the caller; the target process is the
    // current process and DuplicateHandle writes one new handle to `duplicate`.
    if unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle as HANDLE,
            GetCurrentProcess(),
            &mut duplicate,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(io_error(
            "duplicate Windows handle",
            std::io::Error::last_os_error(),
        ));
    }
    Ok(duplicate)
}

fn is_share_path(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..)
            )
    )
}

/// Local drives only: a network, optical or unrecognised drive is refused.
fn check_drive_type(drive_type: u32, path: &Path) -> Result<(), ShredError> {
    match drive_type {
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK => Ok(()),
        DRIVE_REMOTE => Err(ShredError::NetworkDrive(path.to_path_buf())),
        _ => Err(ShredError::ValidationFailed(
            "only local Windows drives are safe execution roots".to_string(),
        )),
    }
}

fn validate_dir_path(path: &Path) -> Result<(u8, Vec<OsString>), ShredError> {
    let mut components = path.components();
    let drive = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::Disk(letter) => letter,
            _ => {
                return Err(ShredError::NetworkDrive(path.to_path_buf()));
            }
        },
        _ => {
            return Err(ShredError::ValidationFailed(
                "secure Windows root must be an absolute local-drive path".to_string(),
            ));
        }
    };
    if !matches!(components.next(), Some(Component::RootDir)) {
        return Err(ShredError::ValidationFailed(
            "secure Windows root must be an absolute local-drive path".to_string(),
        ));
    }
    let components = components
        .map(|component| match component {
            Component::Normal(name) => Ok(name.to_os_string()),
            _ => Err(ShredError::ValidationFailed(
                "secure Windows root contains a non-normal component".to_string(),
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let drive_root = format!("{}:\\", drive as char);
    let wide = drive_root
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // SAFETY: `wide` is NUL-terminated and points to the fixed drive root only.
    let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
    check_drive_type(drive_type, path)?;
    Ok((drive, components))
}

fn validate_component(name: &OsStr) -> Result<(), ShredError> {
    let path = Path::new(name);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) if !name.is_empty() => Ok(()),
        _ => Err(ShredError::ValidationFailed(
            "secure Windows child name is not a single normal component".to_string(),
        )),
    }
}

fn encode_component(name: &OsStr) -> Result<Vec<u16>, ShredError> {
    validate_component(name)?;
    Ok(name.encode_wide().collect())
}

fn io_error(operation: &str, error: std::io::Error) -> ShredError {
    // Win32 error codes.
    let reason = match error.raw_os_error() {
        Some(2 | 3) => FailureReason::NotFound,
        Some(5) => FailureReason::PermissionDenied,
        Some(19) => FailureReason::ReadOnlyFilesystem,
        Some(32 | 33) => FailureReason::InUse,
        Some(145) => FailureReason::FolderNotEmpty,
        _ => FailureReason::Io,
    };
    ShredError::refused(reason, format!("{operation}: {error}"))
}

fn nt_error(operation: &str, status: i32) -> ShredError {
    let reason = match status as u32 {
        0xC000_000F | 0xC000_0034 | 0xC000_003A => FailureReason::NotFound,
        0xC000_0022 | 0xC000_0121 => FailureReason::PermissionDenied,
        0xC000_0043 | 0xC000_0056 => FailureReason::InUse,
        0xC000_00A2 => FailureReason::ReadOnlyFilesystem,
        0xC000_0101 => FailureReason::FolderNotEmpty,
        _ => FailureReason::Io,
    };
    ShredError::refused(
        reason,
        format!("{operation}: NTSTATUS 0x{:08X}", status as u32),
    )
}

pub fn folder_picker_options() -> u32 {
    FOS_PICKFOLDERS | FOS_NODEREFERENCELINKS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST
}

pub fn file_picker_options() -> u32 {
    FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_NODEREFERENCELINKS | FOS_PATHMUSTEXIST
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "disposable-tests")]
    use crate::shredder::root_execution::Removal;
    use crate::shredder::root_execution::SecureTreeIo;
    #[cfg(feature = "disposable-tests")]
    use std::ffi::OsStr;
    #[cfg(feature = "disposable-tests")]
    use std::fs;
    #[cfg(feature = "disposable-tests")]
    use std::io::{Read, Seek, SeekFrom, Write};
    #[cfg(feature = "disposable-tests")]
    use std::os::windows::fs::{symlink_dir, symlink_file};
    #[cfg(feature = "disposable-tests")]
    use std::path::Path;

    /// Only inspects; nothing is written through the adapter.
    #[test]
    fn a_reparse_file_that_is_no_link_is_a_file() {
        let fixture = tempfile::tempdir().expect("temporary fixture");
        std::fs::write(fixture.path().join("marked"), [0x5A; 100]).expect("write file");
        std::fs::write(fixture.path().join("plain"), [0x5A; 100]).expect("write file");
        crate::test_support::mark_as_reparse_point(&fixture.path().join("marked"));
        let io = WindowsSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open folder");
        for (name, reparse) in [("marked", true), ("plain", false)] {
            let node = io
                .inspect(&parent, std::ffi::OsStr::new(name))
                .expect("inspect");
            assert_eq!(
                io.identity(&node).expect("identity").kind(),
                NodeKind::RegularFile
            );
            assert_eq!(io.is_reparse_file(&node).expect("query"), reparse, "{name}");
        }
    }

    /// Without another attribute to keep, clearing must still take effect:
    /// Windows reads an attribute value of zero as "leave as it is". Only
    /// attributes change.
    #[test]
    fn a_file_whose_only_attribute_is_read_only_is_made_writable() {
        use std::os::windows::fs::MetadataExt;
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let path = fixture.path().join("only-read-only");
        std::fs::write(&path, b"content").expect("write file");
        // A new file carries Archive, which this has to drop.
        let status = std::process::Command::new("attrib")
            .args(["+R", "-A"])
            .arg(&path)
            .status()
            .expect("run attrib");
        assert!(status.success());
        let attributes = || {
            std::fs::metadata(&path)
                .expect("metadata")
                .file_attributes()
        };
        assert_eq!(attributes(), FILE_ATTRIBUTE_READONLY);
        let io = WindowsSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open folder");
        let node = io
            .inspect(&parent, std::ffi::OsStr::new("only-read-only"))
            .expect("inspect");

        assert!(io.clear_read_only(&node).expect("clear"));
        assert_eq!(attributes() & FILE_ATTRIBUTE_READONLY, 0);
        io.restore_read_only(&node).expect("restore");
        assert_ne!(attributes() & FILE_ATTRIBUTE_READONLY, 0);

        io.clear_read_only(&node)
            .expect("leave the fixture removable");
    }

    #[cfg(feature = "disposable-tests")]
    fn assert_error_contains<T: std::fmt::Debug>(
        result: Result<T, crate::shredder::ShredError>,
        expected: &str,
    ) {
        let error = result.expect_err("operation must fail");
        assert!(
            error.to_string().to_ascii_lowercase().contains(expected),
            "expected error containing {expected:?}, got {error}"
        );
    }

    #[cfg(feature = "disposable-tests")]
    fn skip_if_symlink_privilege_error(error: &std::io::Error) -> bool {
        matches!(error.raw_os_error(), Some(5 | 1314))
    }

    #[test]
    fn local_drives_are_accepted_and_all_others_refused() {
        let path = Path::new(r"E:\");
        for drive_type in [DRIVE_FIXED, DRIVE_REMOVABLE, DRIVE_RAMDISK] {
            assert!(check_drive_type(drive_type, path).is_ok(), "{drive_type}");
        }
        let reason = |drive_type| check_drive_type(drive_type, path).expect_err("refused");
        assert_eq!(
            reason(DRIVE_REMOTE).failure_reason(),
            FailureReason::Network
        );
        // Unknown, no root directory and CD-ROM.
        for drive_type in [0, 1, 5] {
            assert_ne!(reason(drive_type).failure_reason(), FailureReason::Network);
        }
    }

    #[test]
    fn a_handle_on_a_share_is_recognised_by_its_path() {
        assert!(is_share_path(Path::new(r"\\server\share\folder")));
        assert!(is_share_path(Path::new(r"\\?\UNC\server\share")));
        assert!(!is_share_path(Path::new(r"C:\Windows")));
        assert!(!is_share_path(Path::new(
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\"
        )));
    }

    #[test]
    fn a_read_only_volume_root_is_listed_without_changing_it() {
        // The folder opened by path stands for a volume root: it has no
        // held parent.
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let folder = fixture.path().join("folder");
        std::fs::create_dir(&folder).expect("folder");
        let set_read_only = |read_only| {
            let mut permissions = std::fs::metadata(&folder).expect("metadata").permissions();
            permissions.set_readonly(read_only);
            std::fs::set_permissions(&folder, permissions).expect("set attribute");
        };
        set_read_only(true);
        let io = WindowsSecureTreeIo::new();
        let dir = io.open_dir_nofollow(&folder).expect("open folder");

        let cleared = io.clear_read_only(&dir.as_node());
        let listed = io
            .open_directory(&dir.as_node())
            .and_then(|dir| io.enumerate(&dir));
        set_read_only(false);

        assert!(matches!(cleared, Ok(false)), "{cleared:?}");
        assert!(listed.expect("list the folder").is_empty());
    }

    #[test]
    fn folder_picker_options_are_non_resolving_multi_path_filesystem_folders() {
        let options = folder_picker_options();
        assert_ne!(options & FOS_PICKFOLDERS, 0);
        assert_ne!(options & FOS_NODEREFERENCELINKS, 0);
        assert_ne!(options & FOS_FORCEFILESYSTEM, 0);
        assert_ne!(options & FOS_PATHMUSTEXIST, 0);
    }

    #[test]
    fn file_picker_options_allow_multiple_raw_filesystem_paths() {
        let options = file_picker_options();
        assert_ne!(options & FOS_ALLOWMULTISELECT, 0);
        assert_ne!(options & FOS_FILEMUSTEXIST, 0);
        assert_ne!(options & FOS_NODEREFERENCELINKS, 0);
        assert_ne!(options & FOS_PATHMUSTEXIST, 0);
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn rejects_remote_roots_before_opening_a_volume_handle() {
        crate::test_support::require_disposable();
        let io = WindowsSecureTreeIo::new();
        assert_error_contains(
            io.open_dir_nofollow(Path::new(r"\\localhost\share\target")),
            "network",
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn rejects_reparse_roots_and_keeps_reparse_children_as_link_leaves() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let real_root = fixture.path().join("real-root");
        fs::create_dir(&real_root).expect("real root");
        fs::write(real_root.join("outside-data"), b"preserve").expect("outside data");

        let symlink_root = fixture.path().join("symlink-root");
        if let Err(error) = symlink_dir(&real_root, &symlink_root) {
            if skip_if_symlink_privilege_error(&error) {
                return;
            }
            panic!("create symlink root: {error}");
        }

        let io = WindowsSecureTreeIo::new();
        assert_error_contains(io.open_dir_nofollow(&symlink_root), "reparse");

        let root = io.open_dir_nofollow(&real_root).expect("open real root");
        let child_link = real_root.join("child-link");
        if let Err(error) = symlink_file("outside-data", &child_link) {
            if skip_if_symlink_privilege_error(&error) {
                return;
            }
            panic!("create child symlink: {error}");
        }
        let child = io
            .inspect(&root, OsStr::new("child-link"))
            .expect("open child reparse point without following it");
        assert_eq!(
            io.identity(&child).expect("child identity").kind(),
            NodeKind::Link
        );
        assert_eq!(
            io.unlink_leaf(&root, &child)
                .expect("unlink verified link handle"),
            Removal::Confirmed
        );
        assert!(real_root.join("outside-data").exists());
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn identity_mismatch_blocks_unlink_of_replaced_name() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("entry"), b"original").expect("entry");

        let io = WindowsSecureTreeIo::new();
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
    fn no_replace_collision_preserves_both_entries_and_handle_state() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("source"), b"source").expect("source");
        fs::write(root_path.join("destination"), b"destination").expect("destination");

        let io = WindowsSecureTreeIo::new();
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
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn enumerate_returns_child_names_without_dot_entries() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");
        fs::write(root_path.join("alpha.txt"), b"a").expect("alpha");
        fs::write(root_path.join("beta"), b"b").expect("beta");
        fs::create_dir(root_path.join("gamma")).expect("gamma");

        let io = WindowsSecureTreeIo::new();
        let root = io.open_dir_nofollow(&root_path).expect("open root");
        let mut names = io
            .enumerate(&root)
            .expect("enumerate root")
            .into_iter()
            .map(|child| child.as_os_str().to_os_string())
            .collect::<Vec<_>>();
        names.sort();

        assert_eq!(
            names,
            vec![
                OsString::from("alpha.txt"),
                OsString::from("beta"),
                OsString::from("gamma")
            ]
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn removed_root_syncs_its_retained_containing_directory() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let root_path = fixture.path().join("root");
        fs::create_dir(&root_path).expect("root");

        let io = WindowsSecureTreeIo::new();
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

    fn open_directory_handle(path: &Path, access: u32, share: u32) -> std::io::Result<OwnedHandle> {
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        // SAFETY: `wide` is NUL-terminated for the duration of the call and
        // the returned handle is transferred to the caller exactly once.
        let handle = unsafe {
            windows::Win32::Storage::FileSystem::CreateFileW(
                windows::core::PCWSTR(wide.as_ptr()),
                access,
                windows::Win32::Storage::FileSystem::FILE_SHARE_MODE(share),
                None,
                windows::Win32::Storage::FileSystem::OPEN_EXISTING,
                windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|error| {
            // CreateFileW failures surface as HRESULT_FROM_WIN32 codes; the
            // low word is the Win32 error (e.g. ERROR_SHARING_VIOLATION).
            std::io::Error::from_raw_os_error(error.code().0 & 0xFFFF)
        })?;
        if handle.0 == INVALID_HANDLE_VALUE || handle.0.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: CreateFileW returned a valid owned handle exactly once.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0 as RawHandle) })
    }

    /// A deny entry on `folder` for the current user, removed on drop.
    struct DeniedAcl {
        folder: PathBuf,
        user: String,
    }

    impl DeniedAcl {
        fn deny(folder: &Path, rights: &str) -> Self {
            let user = std::env::var("USERNAME").expect("user name");
            let status = std::process::Command::new("icacls")
                .arg(folder)
                .args(["/deny", &format!("{user}:{rights}")])
                .stdout(std::process::Stdio::null())
                .status()
                .expect("run icacls");
            assert!(status.success(), "deny {rights}");
            Self {
                folder: folder.to_path_buf(),
                user,
            }
        }
    }

    impl Drop for DeniedAcl {
        fn drop(&mut self) {
            if self.folder.exists() {
                let _ = std::process::Command::new("icacls")
                    .arg(&self.folder)
                    .args(["/remove:d", &self.user])
                    .stdout(std::process::Stdio::null())
                    .status();
            }
        }
    }

    fn canonical_folder(folder: &Path) -> PathBuf {
        crate::shredder::policy::without_verbatim_prefix(
            std::fs::canonicalize(folder).expect("canonical folder"),
        )
    }

    /// A drive that grants "Modify" does not grant FILE_DELETE_CHILD. Parent
    /// and listing opens retry once without it on access denied, while
    /// checking a target only reads.
    #[test]
    fn checking_needs_no_rename_rights_on_the_containing_folder() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let folder = directory.path().join("modify-only");
        std::fs::create_dir(&folder).expect("create folder");
        let denied = DeniedAcl::deny(&folder, "(DC)");
        let io = WindowsSecureTreeIo::new();
        let folder_path = canonical_folder(&folder);
        let share = FILE_SHARE_READ_VALUE | FILE_SHARE_WRITE_VALUE | FILE_SHARE_DELETE_VALUE;

        let full_mask = open_directory_handle(&folder_path, access(OpenRole::RenameParent), share);
        let for_deletion = io.open_dir_nofollow(&folder_path).map(|_| ());
        let for_check = io.open_dir_for_check(&folder_path).map(|_| ());
        drop(denied);

        assert_eq!(
            full_mask
                .expect_err("the denial did not take effect")
                .raw_os_error(),
            Some(5)
        );
        for_deletion.expect("parent open retries without FILE_DELETE_CHILD");
        for_check.expect("open for checking");
    }

    /// FILE_ADD_FILE is needed to rename in the folder, so the retry drops
    /// only FILE_DELETE_CHILD: a refused add-file open still fails.
    #[test]
    fn refused_add_file_is_not_dropped_by_the_retry() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let folder = directory.path().join("no-add-file");
        std::fs::create_dir(&folder).expect("create folder");
        let denied = DeniedAcl::deny(&folder, "(WD)");
        let io = WindowsSecureTreeIo::new();
        let folder_path = canonical_folder(&folder);

        let opened = io.open_dir_nofollow(&folder_path);

        drop(denied);
        let error = opened.expect_err("the FILE_ADD_FILE denial did not take effect");
        assert_eq!(error.failure_reason(), FailureReason::PermissionDenied);
        io.open_dir_nofollow(&folder_path)
            .expect("open after removing the deny");
    }

    /// Only parent and listing opens may drop FILE_DELETE_CHILD; the item open
    /// keeps DELETE and never retries.
    #[test]
    fn only_parent_and_listing_opens_retry_without_delete_child() {
        for role in [OpenRole::RenameParent, OpenRole::List] {
            let retry = access_without_delete_child(role).expect("parent and listing retry");
            assert_eq!(retry & FILE_DELETE_CHILD, 0);
            assert_eq!(retry, access(role) & !FILE_DELETE_CHILD);
            assert_ne!(retry & FILE_ADD_FILE, 0);
        }
        for role in [
            OpenRole::Inspect,
            OpenRole::Attributes,
            OpenRole::Traverse,
            OpenRole::Destructive,
        ] {
            assert!(access_without_delete_child(role).is_none());
        }
        let attributes = access(OpenRole::Attributes);
        assert_ne!(attributes & FILE_READ_ATTRIBUTES, 0);
        assert_ne!(attributes & FILE_WRITE_ATTRIBUTES, 0);
        assert_eq!(attributes & (FILE_WRITE_DATA | DELETE), 0);
        assert_ne!(access(OpenRole::Destructive) & DELETE, 0);
    }

    /// A folder that denies FILE_DELETE_CHILD can still lose a file root:
    /// the parent open retries without it, rename and delete do not need it.
    #[cfg(feature = "disposable-tests")]
    #[test]
    fn denied_delete_child_folder_still_deletes_a_file_root() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let folder = fixture.path().join("modify-only");
        fs::create_dir(&folder).expect("create folder");
        let file_path = folder.join("secret.txt");
        fs::write(&file_path, b"top secret").expect("target file");
        let denied = DeniedAcl::deny(&folder, "(DC)");
        let folder_path = canonical_folder(&folder);
        let io = WindowsSecureTreeIo::new();

        execute_file_root_through_real_adapter(&io, &folder_path.join("secret.txt"));

        drop(denied);
        assert!(!file_path.exists(), "file root must be destroyed");
        assert!(folder.exists(), "containing folder must survive");
    }

    /// Listing a folder that denies FILE_DELETE_CHILD retries without it too.
    #[cfg(feature = "disposable-tests")]
    #[test]
    fn denied_delete_child_folder_is_listed_and_emptied() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let folder = fixture.path().join("modify-only");
        fs::create_dir(&folder).expect("create folder");
        let child_path = folder.join("secret.txt");
        fs::write(&child_path, b"top secret").expect("child file");
        let denied = DeniedAcl::deny(&folder, "(DC)");
        let io = WindowsSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open parent");
        let root = io
            .inspect(&parent, OsStr::new("modify-only"))
            .expect("inspect folder");
        let listing = io
            .open_directory(&root)
            .expect("list folder without FILE_DELETE_CHILD");
        let names: Vec<OsString> = io
            .enumerate(&listing)
            .expect("enumerate folder")
            .into_iter()
            .map(|name| name.as_os_str().to_os_string())
            .collect();
        assert_eq!(names, vec![OsString::from("secret.txt")]);
        let child = io
            .inspect(&listing, OsStr::new("secret.txt"))
            .expect("inspect child");
        let mut file = io
            .open_regular_for_shred(&child)
            .expect("open child for shred");
        file.write_all(&[0u8; 10]).expect("overwrite child");
        drop(file);
        io.rename_noreplace(&listing, &child, OsStr::new("renamed.txt"))
            .expect("rename child without FILE_DELETE_CHILD");
        assert_eq!(
            io.unlink_leaf(&listing, &child).expect("unlink child"),
            Removal::Confirmed
        );
        io.remove_empty_dir(&parent, &root)
            .expect("remove emptied folder");

        drop(denied);
        assert!(!child_path.exists(), "child file must be destroyed");
        assert!(!folder.join("renamed.txt").exists());
        assert!(!folder.exists(), "folder must be removed");
    }

    /// When the folder starts refusing FILE_ADD_FILE after the parent handle
    /// is open, the overwrite still happens and the rename fails after it.
    #[cfg(feature = "disposable-tests")]
    #[test]
    fn refused_add_file_makes_rename_fail_after_overwrite() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let folder = fixture.path().join("no-add-file");
        fs::create_dir(&folder).expect("create folder");
        let file_path = folder.join("secret.txt");
        fs::write(&file_path, b"secret-original").expect("target file");
        let io = WindowsSecureTreeIo::new();
        let folder_path = canonical_folder(&folder);
        let parent = io
            .open_dir_nofollow(&folder_path)
            .expect("open parent before the denial");
        let denied = DeniedAcl::deny(&folder, "(WD)");
        let node = io
            .inspect(&parent, OsStr::new("secret.txt"))
            .expect("inspect target");
        let mut file = io
            .open_regular_for_shred(&node)
            .expect("open target for shred");
        file.write_all(b"overwritten-data")
            .expect("overwrite target");
        file.flush().expect("flush overwrite");
        let rename = io.rename_noreplace(&parent, &node, OsStr::new("renamed.txt"));
        let mut content = Vec::new();
        file.seek(SeekFrom::Start(0)).expect("rewind target");
        file.read_to_end(&mut content)
            .expect("read overwritten target");
        drop(file);
        drop(denied);

        let error = rename.expect_err("rename must fail when FILE_ADD_FILE is refused");
        assert_eq!(error.failure_reason(), FailureReason::PermissionDenied);
        assert_eq!(content, b"overwritten-data");
        assert!(!folder.join("renamed.txt").exists());
        assert!(file_path.exists(), "the target keeps its name");
    }

    /// A read-only file whose write-attributes access is denied is refused
    /// and stays unchanged.
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn denied_write_attributes_refuses_read_only_clearing_untouched() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("locked.txt");
        std::fs::write(&path, b"keep").expect("target file");
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone()).expect("set read-only");
        let denied = DeniedAcl::deny(&path, "(WA)");
        let folder_path = canonical_folder(directory.path());
        let io = WindowsSecureTreeIo::new();
        let parent = io.open_dir_nofollow(&folder_path).expect("open parent");
        let node = io
            .inspect(&parent, std::ffi::OsStr::new("locked.txt"))
            .expect("inspect target");
        let error = io
            .clear_read_only(&node)
            .expect_err("denied write attributes must refuse");
        let kept = std::fs::metadata(&path).expect("metadata");
        let content = std::fs::read(&path).expect("content");
        drop(denied);
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).expect("restore fixture");

        assert_eq!(error.failure_reason(), FailureReason::PermissionDenied);
        assert!(kept.permissions().readonly(), "read-only attribute stays");
        assert_eq!(content, b"keep");
    }

    /// Holds `path` open like the shell does: a share mode that excludes
    /// FILE_SHARE_DELETE, so any open requesting DELETE must be rejected.
    #[cfg(feature = "disposable-tests")]
    fn pin_directory_without_delete_share(path: &Path) -> OwnedHandle {
        let share = windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0
            | windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE.0;
        let access = windows::Win32::Storage::FileSystem::FILE_GENERIC_READ.0
            | windows::Win32::Storage::FileSystem::FILE_GENERIC_WRITE.0;
        open_directory_handle(path, access, share).expect("pin directory without FILE_SHARE_DELETE")
    }

    /// Proves the pin is effective: opening the pinned directory with DELETE
    /// must fail with ERROR_SHARING_VIOLATION, so any adapter success below
    /// demonstrates DELETE was never requested on the pinned directory.
    #[cfg(feature = "disposable-tests")]
    fn assert_delete_open_of_pinned_directory_is_rejected(path: &Path) {
        let share = windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0
            | windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE.0;
        let access = windows::Win32::Storage::FileSystem::FILE_GENERIC_READ.0
            | windows::Win32::Storage::FileSystem::FILE_GENERIC_WRITE.0
            | DELETE;
        let error = open_directory_handle(path, access, share)
            .expect_err("opening the pinned directory with DELETE must fail");
        assert_eq!(
            error.raw_os_error(),
            Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32),
            "expected a sharing violation, got {error}"
        );
    }

    /// Mirrors the file-root destruction sequence of the execution pipeline
    /// (overwrite, no-replace rename, disposition delete) through the real
    /// Windows adapter.
    #[cfg(feature = "disposable-tests")]
    fn execute_file_root_through_real_adapter(io: &WindowsSecureTreeIo, file_path: &Path) {
        let parent = io
            .open_dir_nofollow(file_path.parent().expect("containing directory"))
            .expect("open the containing directory through the real adapter");
        let node = io
            .inspect(&parent, file_path.file_name().expect("file name"))
            .expect("inspect the file root");
        assert_eq!(
            io.identity(&node).expect("root identity").kind(),
            NodeKind::RegularFile
        );

        let mut file = io
            .open_regular_for_shred(&node)
            .expect("open regular file for shred");
        file.write_all(&[0u8; 8192]).expect("overwrite pass");
        file.flush().expect("flush overwrite pass");
        drop(file);

        let obliterated = OsString::from(".knockknock-regression");
        io.rename_noreplace(&parent, &node, &obliterated)
            .expect("no-replace rename inside pinned directory");
        io.unlink_leaf(&parent, &node)
            .expect("disposition delete of renamed file root");
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn pinned_containing_directory_is_never_opened_with_delete() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let pinned = fixture.path().join("pinned");
        fs::create_dir(&pinned).expect("pinned directory");
        let file_path = pinned.join("secret.txt");
        fs::write(&file_path, b"top secret").expect("target file");

        let _pin = pin_directory_without_delete_share(&pinned);
        assert_delete_open_of_pinned_directory_is_rejected(&pinned);

        execute_file_root_through_real_adapter(&WindowsSecureTreeIo::new(), &file_path);

        assert!(!file_path.exists(), "file root must be destroyed");
        assert!(pinned.exists(), "pinned containing directory must survive");
        assert_eq!(
            fs::read_dir(&pinned)
                .expect("read pinned directory")
                .count(),
            0,
            "pinned directory must be empty after destruction"
        );
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn pinned_folder_is_listed_and_emptied_without_delete_before_its_own_removal() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let folder = fixture.path().join("pinned-folder");
        fs::create_dir(&folder).expect("pinned folder");
        let child_path = folder.join("secret.txt");
        fs::write(&child_path, b"top secret").expect("child file");

        let _pin = pin_directory_without_delete_share(&folder);
        assert_delete_open_of_pinned_directory_is_rejected(&folder);

        let io = WindowsSecureTreeIo::new();
        let parent = io.open_dir_nofollow(fixture.path()).expect("open parent");
        let root = io
            .inspect(&parent, OsStr::new("pinned-folder"))
            .expect("inspect pinned folder");
        let listing = io
            .open_directory(&root)
            .expect("list pinned folder without DELETE");
        let names: Vec<OsString> = io
            .enumerate(&listing)
            .expect("enumerate pinned folder")
            .into_iter()
            .map(|name| name.as_os_str().to_os_string())
            .collect();
        assert_eq!(names, vec![OsString::from("secret.txt")]);

        let child = io
            .inspect(&listing, OsStr::new("secret.txt"))
            .expect("inspect child");
        drop(
            io.open_regular_for_shred(&child)
                .expect("open child for shred"),
        );
        io.unlink_leaf(&listing, &child)
            .expect("remove child through pinned folder");

        let error = io
            .remove_empty_dir(&parent, &root)
            .expect_err("a pinned folder must not be removed");
        assert_eq!(error.failure_reason(), FailureReason::InUse);
        assert!(
            !child_path.exists(),
            "the pinned folder's contents must be destroyed"
        );
        assert!(folder.exists(), "the pinned folder must survive");
    }

    #[cfg(feature = "disposable-tests")]
    #[test]
    fn pinned_intermediate_ancestor_allows_deeper_file_root_destruction() {
        crate::test_support::require_disposable();
        let fixture = tempfile::tempdir().expect("temporary fixture");
        let pinned = fixture.path().join("pinned");
        fs::create_dir(&pinned).expect("pinned directory");
        let level = pinned.join("level");
        fs::create_dir(&level).expect("intermediate directory");
        let file_path = level.join("deep.txt");
        fs::write(&file_path, b"deep secret").expect("deep target file");

        let _pin = pin_directory_without_delete_share(&pinned);
        assert_delete_open_of_pinned_directory_is_rejected(&pinned);

        execute_file_root_through_real_adapter(&WindowsSecureTreeIo::new(), &file_path);

        assert!(!file_path.exists(), "deeper file root must be destroyed");
        assert!(pinned.exists(), "pinned intermediate ancestor must survive");
        assert_eq!(
            fs::read_dir(&level)
                .expect("read intermediate directory")
                .count(),
            0,
            "intermediate directory must be empty"
        );
    }
}
