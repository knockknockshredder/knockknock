#[cfg_attr(not(feature = "disposable-tests"), allow(dead_code))]
const DISPOSABLE_ENV: &str = "KNOCKKNOCK_DISPOSABLE";

fn value_allows_disposable(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Guard for tests that overwrite or delete real files. They must only run
/// where losing files is harmless, so the operator opts in explicitly.
#[cfg_attr(not(feature = "disposable-tests"), allow(dead_code))]
pub(crate) fn require_disposable() {
    let value = std::env::var(DISPOSABLE_ENV).ok();
    if !value_allows_disposable(value.as_deref()) {
        panic!(
            "refusing destructive test: set {DISPOSABLE_ENV}=1 and run only on a disposable machine (got {value:?})"
        );
    }
}

/// What a file of a few bytes can honestly get on the CI machines: ext4 keeps
/// it in a block of its own, NTFS in the file record, and APFS copies on write.
#[cfg(all(test, feature = "disposable-tests"))]
pub(crate) fn tiny_file_status() -> crate::shredder::root_execution::types::RootStatus {
    use crate::shredder::root_execution::types::RootStatus;
    if cfg!(target_os = "linux") {
        RootStatus::Overwritten
    } else {
        RootStatus::MayBeRecoverable
    }
}

/// Puts a reparse point that is no link on `path`, as deduplication and cloud
/// providers do. Another vendor's tag needs no privilege.
#[cfg(all(test, windows))]
pub(crate) fn mark_as_reparse_point(path: &std::path::Path) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let file = std::fs::File::options().write(true).open(path).unwrap();
    // REPARSE_GUID_DATA_BUFFER without data: tag, two lengths, GUID.
    let mut input = [0u8; 24];
    input[0..4].copy_from_slice(&0x0000_0042u32.to_le_bytes());
    input[8..].copy_from_slice(&[0x5A; 16]);
    let mut returned = 0u32;
    // SAFETY: the input is readable for its length, there is no output and the
    // call is synchronous.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as HANDLE,
            FSCTL_SET_REPARSE_POINT,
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

/// A temporary folder inside the crate, so it is on the disk of the checkout.
#[cfg(test)]
pub(crate) fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory")
}

/// Puts a mode back when the test ends, so its folder can be removed.
#[cfg(all(test, unix))]
pub(crate) struct RestoreMode {
    pub(crate) path: std::path::PathBuf,
    pub(crate) mode: u32,
}

#[cfg(all(test, unix))]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
    }
}

#[cfg(test)]
mod tests {
    use super::value_allows_disposable;

    #[test]
    fn disposable_env_accepts_only_exact_one() {
        assert!(value_allows_disposable(Some("1")));
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("yes"),
            Some(" 1"),
            Some("1 "),
            Some("11"),
        ] {
            assert!(!value_allows_disposable(value), "{value:?} must be refused");
        }
    }
}
