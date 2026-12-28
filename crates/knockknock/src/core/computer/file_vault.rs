//! Whether FileVault protects what a deletion could not overwrite on this Mac.

#[cfg(any(target_os = "macos", all(test, unix)))]
use std::path::Path;

/// FileVault is asked about only for this volume: other drives have their own
/// encryption, or none.
#[cfg(target_os = "macos")]
const OWN_DRIVE: &str = "/System/Volumes/Data";

/// `None` when nothing of `deleted` was on the Mac's own drive, or the state is
/// not a plain on or off.
#[cfg(target_os = "macos")]
pub(super) fn state(deleted: &[std::path::PathBuf]) -> Option<bool> {
    if !deleted
        .iter()
        .any(|path| was_on(Path::new(OWN_DRIVE), path))
    {
        return None;
    }
    let answer = std::process::Command::new("/usr/bin/fdesetup")
        .arg("status")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    parse(std::str::from_utf8(&answer.stdout).ok()?)
}

/// The item is gone, so its folder is asked. No parent further up: that of an
/// ejected drive is on the Mac's own.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn was_on(drive: &Path, deleted: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let device = |path: &Path| std::fs::metadata(path).ok().map(|found| found.dev());
    let folder = deleted.parent().and_then(device);
    folder.is_some() && folder == device(drive)
}

/// While the drive is being encrypted or decrypted there is a second line, and
/// neither answer would be true for all of it.
#[cfg(any(target_os = "macos", test))]
fn parse(answer: &str) -> Option<bool> {
    match answer.trim() {
        "FileVault is On." => Some(true),
        "FileVault is Off." => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_on_or_off_counts() {
        assert_eq!(parse("FileVault is On.\n"), Some(true));
        assert_eq!(parse("FileVault is Off.\n"), Some(false));
        for unclear in [
            "",
            "FileVault is On.\nEncryption in progress: Percent completed = 12\n",
            "FileVault is On.\nDecryption in progress: Percent completed = 12\n",
            "FileVault is Off, but will be enabled after the next restart.\n",
            "FileVault is Off, but needs to be restarted to finish.\n",
        ] {
            assert_eq!(parse(unclear), None, "{unclear:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_gone_is_on_no_drive() {
        let temp = crate::core::test_dir::temp_dir();
        assert!(was_on(temp.path(), &temp.path().join("deleted.txt")));
        assert!(!was_on(temp.path(), &temp.path().join("ejected/file.txt")));
    }

    /// Asks the real system, which changes nothing.
    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_answers_for_its_own_drive_only() {
        let temp = crate::core::test_dir::temp_dir();
        assert!(state(&[temp.path().join("deleted.txt")]).is_some());
        assert_eq!(state(&[Path::new("/dev/deleted").to_path_buf()]), None);
        assert_eq!(state(&[]), None);
    }
}
