//! Windows: asks `AccessCheck` what each entry's permissions grant to two
//! tokens, a copy of this process's own and the administrator token linked to
//! it, and compares that with what the engine opens the entry with.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INSUFFICIENT_BUFFER, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    AccessCheck, DuplicateTokenEx, GetKernelObjectSecurity, GetTokenInformation,
    SecurityIdentification, TokenElevationType, TokenElevationTypeLimited, TokenImpersonation,
    TokenLinkedToken, DACL_SECURITY_INFORMATION, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION,
    LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, TOKEN_DUPLICATE,
    TOKEN_ELEVATION_TYPE, TOKEN_INFORMATION_CLASS, TOKEN_LINKED_TOKEN, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_ADD_FILE, FILE_ALL_ACCESS, FILE_DELETE_CHILD,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, OPEN_EXISTING,
    READ_CONTROL, SYNCHRONIZE,
};
use windows_sys::Win32::System::SystemServices::MAXIMUM_ALLOWED;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::super::exact;
use super::Judge;

// What the engine opens each of these with, from `access` and `OpenRole` in its
// `root_execution/windows.rs`. A right it retries without (FILE_DELETE_CHILD on
// a folder) is not asked for.

/// A folder above the one that holds a chosen item: opened to pass through.
const ABOVE: u32 = FILE_READ_DATA | SYNCHRONIZE;
/// A folder whose entries are removed: listed, and files renamed in it.
const HOLDER: u32 = FILE_READ_DATA | FILE_ADD_FILE | SYNCHRONIZE;
/// An entry that is removed, apart from [`FROM_HOLDER`].
const ENTRY: u32 = FILE_READ_DATA | FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE;
/// What an entry needs that the folder holding it can grant instead: NTFS gives
/// DELETE with that folder's FILE_DELETE_CHILD and reading the attributes with
/// its list right.
const FROM_HOLDER: [(u32, u32); 2] = [
    (DELETE, FILE_DELETE_CHILD),
    (FILE_READ_ATTRIBUTES, FILE_READ_DATA),
];

/// What this process and what the administrator token are granted, or `None`
/// where that cannot be told.
pub(super) type Granted = [Option<u32>; 2];
/// Whether each of the two may.
pub(super) type May = [Option<bool>; 2];

pub(super) trait Grants: Sync {
    /// `descriptor` is self-relative, as the file system returned it.
    fn granted(&self, descriptor: &[u32]) -> Granted;
}

/// An impersonation copy of this process's token, and the administrator token
/// linked to it.
pub(super) struct Tokens {
    own: OwnedHandle,
    admin: OwnedHandle,
}

impl Tokens {
    /// `None` unless this process runs with the limited half of an
    /// administrator's token: elevated it needs no more, and a standard user
    /// has no administrator half.
    pub(super) fn of_this_user() -> Option<Self> {
        let mut primary: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handle of this process is always valid, and
        // `primary` is writable.
        let opened = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut primary,
            )
        };
        if opened == 0 {
            return None;
        }
        // SAFETY: opened above and owned by nothing else.
        let primary = unsafe { OwnedHandle::from_raw_handle(primary as _) };
        let mut kind: TOKEN_ELEVATION_TYPE = 0;
        if !information(&primary, TokenElevationType, &mut kind)
            || kind != TokenElevationTypeLimited
        {
            return None;
        }
        let mut linked = TOKEN_LINKED_TOKEN {
            LinkedToken: std::ptr::null_mut(),
        };
        if !information(&primary, TokenLinkedToken, &mut linked) {
            return None;
        }
        // SAFETY: the call gave a handle that the caller has to close.
        let admin = unsafe { OwnedHandle::from_raw_handle(linked.LinkedToken as _) };
        let own = impersonation(&primary)?;
        Some(Self { own, admin })
    }
}

/// One fixed-size fact of a token. `T` must be the plain data type that `class`
/// returns.
fn information<T>(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS, value: &mut T) -> bool {
    let size = std::mem::size_of::<T>() as u32;
    let mut written = 0;
    // SAFETY: `value` is writable for the size passed with it, and the callers
    // pass the type that their class returns.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            class,
            std::ptr::from_mut(value).cast(),
            size,
            &mut written,
        )
    };
    read != 0
}

/// A copy of `primary`, open with `TOKEN_DUPLICATE`, that `AccessCheck` takes.
pub(super) fn impersonation(primary: &OwnedHandle) -> Option<OwnedHandle> {
    let mut copy: HANDLE = std::ptr::null_mut();
    // SAFETY: `primary` is open and `copy` is writable.
    let duplicated = unsafe {
        DuplicateTokenEx(
            primary.as_raw_handle() as HANDLE,
            TOKEN_QUERY,
            std::ptr::null(),
            SecurityIdentification,
            TokenImpersonation,
            &mut copy,
        )
    };
    // SAFETY: a new handle that nothing else owns.
    (duplicated != 0).then(|| unsafe { OwnedHandle::from_raw_handle(copy as _) })
}

/// What `token`, an impersonation token, is granted by `descriptor`.
pub(super) fn granted_to(token: &OwnedHandle, descriptor: &[u32]) -> Option<u32> {
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    // Room for the privileges the check may report, aligned as the set is.
    let mut privileges = [0u32; 128];
    let mut length = std::mem::size_of_val(&privileges) as u32;
    let (mut granted, mut status) = (0, 0);
    // SAFETY: the descriptor is a whole self-relative one that the file system
    // returned, the other pointers are live locals and `length` is the size of
    // `privileges`.
    let checked = unsafe {
        AccessCheck(
            descriptor.as_ptr() as *mut _,
            token.as_raw_handle() as HANDLE,
            MAXIMUM_ALLOWED,
            &mapping,
            privileges.as_mut_ptr().cast::<PRIVILEGE_SET>(),
            &mut length,
            &mut granted,
            &mut status,
        )
    };
    // Not being granted anything is an answer; a failed call is none.
    (checked != 0).then_some(if status == 0 { 0 } else { granted })
}

impl Grants for Tokens {
    fn granted(&self, descriptor: &[u32]) -> Granted {
        [&self.own, &self.admin].map(|token| granted_to(token, descriptor))
    }
}

/// The owner, group, permissions and integrity label of the entry itself.
/// READ_CONTROL takes no share lock, so a file in use can be asked too.
fn descriptor(path: &Path) -> Option<Vec<u32>> {
    let wide: Vec<u16> = exact(path).as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the name is NUL terminated and the optional pointers are null.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: a valid handle that nothing else owns.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle as _) };
    let wanted = OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | LABEL_SECURITY_INFORMATION;
    // Grown to what the file system asks for.
    let mut buffer = vec![0u32; 64];
    loop {
        let size = (buffer.len() * 4) as u32;
        let mut needed = 0;
        // SAFETY: `buffer` is writable for `size` bytes.
        let read = unsafe {
            GetKernelObjectSecurity(
                handle.as_raw_handle() as HANDLE,
                wanted,
                buffer.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if read != 0 {
            buffer.truncate(needed.div_ceil(4) as usize);
            return Some(buffer);
        }
        // SAFETY: reads the error of the call just made on this thread.
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || needed <= size {
            return None;
        }
        buffer = vec![0; needed.div_ceil(4) as usize];
    }
}

fn both(a: May, b: May) -> May {
    std::array::from_fn(|i| match (a[i], b[i]) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    })
}

fn has(granted: Granted, rights: u32) -> May {
    granted.map(|granted| granted.map(|granted| granted & rights == rights))
}

pub(super) struct Windows<G: Grants = Tokens> {
    grants: G,
    /// Most entries inherit the same permissions.
    by_descriptor: Mutex<HashMap<Vec<u32>, Granted>>,
    /// Of the folders asked about, by their path.
    folders: Mutex<HashMap<PathBuf, Granted>>,
}

impl<G: Grants> Windows<G> {
    pub(super) fn new(grants: G) -> Self {
        Self {
            grants,
            by_descriptor: Mutex::default(),
            folders: Mutex::default(),
        }
    }

    fn read(&self, path: &Path) -> Granted {
        let Some(descriptor) = descriptor(path) else {
            return [None; 2];
        };
        // Held while asking, so that each kind is asked about once.
        let mut known = self
            .by_descriptor
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(&granted) = known.get(&descriptor) {
            return granted;
        }
        let granted = self.grants.granted(&descriptor);
        known.insert(descriptor, granted);
        granted
    }

    fn folder(&self, path: &Path) -> Granted {
        let folders = || self.folders.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&granted) = folders().get(path) {
            return granted;
        }
        let granted = self.read(path);
        folders().insert(path.to_path_buf(), granted);
        granted
    }

    /// Whether the entry itself can be removed from `holder`.
    fn entry(&self, path: &Path) -> May {
        let own = self.read(path);
        let holder = match path.parent() {
            Some(parent) => self.folder(parent),
            None => [None; 2],
        };
        std::array::from_fn(|i| {
            let own = own[i]?;
            if own & ENTRY != ENTRY {
                return Some(false);
            }
            let mut missing = FROM_HOLDER
                .iter()
                .filter(|(right, _)| own & right == 0)
                .peekable();
            if missing.peek().is_none() {
                return Some(true);
            }
            let holder = holder[i]?;
            Some(missing.all(|(_, instead)| holder & instead != 0))
        })
    }
}

impl<G: Grants> Judge for Windows<G> {
    type Folder = May;

    fn holder(&mut self, folder: &Path, of_a_folder: bool) -> May {
        // Windows grants a user little on many drive roots, so the engine falls
        // back to reading one; only a file is renamed in it.
        let rights = if folder.parent().is_none() && of_a_folder {
            ABOVE
        } else {
            HOLDER
        };
        let mut may = has(self.folder(folder), rights);
        // The drive root above is left out: every user can open one.
        for above in folder.ancestors().skip(1) {
            if above.parent().is_some() {
                may = both(may, has(self.folder(above), ABOVE));
            }
        }
        may
    }

    fn enter(&mut self, folder: &Path, above: May) -> May {
        both(above, has(self.folder(folder), HOLDER))
    }

    fn needs_admin(&self, path: &Path, holder: May) -> bool {
        // Only what this process may not and the administrator may.
        both(holder, self.entry(path)) == [Some(false), Some(true)]
    }
}
