//! Read-only listing of the current user's recycle bin / trash.
//!
//! The scanners take their locations as parameters so tests never touch a
//! real trash directory.

#[cfg(any(windows, test))]
mod windows;

#[cfg(unix)]
mod unix;

#[cfg(all(unix, any(target_os = "macos", test)))]
mod macos;

#[cfg(all(unix, any(target_os = "linux", test)))]
mod linux;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrashReport {
    pub bins: Vec<TrashBin>,
}

/// The current user's trash on one drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrashBin {
    pub drive: String,
    /// Why the bin could not be read. An unreadable bin lists nothing, so this
    /// is what tells it apart from an empty one.
    pub error: Option<TrashReason>,
    /// Ids by which a later command can find these entries again by listing.
    pub items: Vec<String>,
    /// Logical size of everything in `items`.
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashReason {
    PermissionDenied,
    Link,
    NotADirectory,
    Io,
}

/// Id and size of every entry of one bin, or why it could not be read.
pub(crate) type Listing = Result<Vec<(String, u64)>, TrashReason>;

impl TrashBin {
    pub(crate) fn new(drive: String, listing: Listing) -> Self {
        let (mut entries, error) = match listing {
            Ok(entries) => (entries, None),
            Err(reason) => (Vec::new(), Some(reason)),
        };
        entries.sort();
        Self {
            drive,
            error,
            bytes: entries
                .iter()
                .fold(0, |total, (_, size)| total.saturating_add(*size)),
            items: entries.into_iter().map(|(id, _)| id).collect(),
        }
    }
}

pub(crate) fn item_id(prefix: &str, name: &[u8]) -> String {
    let hex: String = name.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}:{hex}")
}

/// List the current user's trash on every supported local drive/mount.
pub fn scan() -> Result<TrashReport, TrashReason> {
    #[cfg(windows)]
    let bins = windows::scan_local_drives()?;
    #[cfg(target_os = "macos")]
    let bins = macos::scan_local_trash()?;
    #[cfg(target_os = "linux")]
    let bins = linux::scan_local_trash()?;
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let bins: Vec<TrashBin> = Vec::new();
    Ok(TrashReport { bins })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bin_totals_its_entries_and_an_unreadable_one_lists_nothing() {
        let bin = TrashBin::new(
            "A".to_string(),
            Ok(vec![("b".to_string(), u64::MAX), ("a".to_string(), 1)]),
        );
        assert_eq!(bin.items, ["a", "b"]);
        assert_eq!(bin.bytes, u64::MAX);

        let bin = TrashBin::new("B".to_string(), Err(TrashReason::PermissionDenied));
        assert_eq!(bin.error, Some(TrashReason::PermissionDenied));
        assert!(bin.items.is_empty());
    }

    #[test]
    fn serializes_reasons_as_stable_snake_case_codes() {
        assert_eq!(
            serde_json::to_string(&TrashReason::PermissionDenied).unwrap(),
            "\"permission_denied\""
        );
        assert_eq!(
            serde_json::to_string(&TrashReason::NotADirectory).unwrap(),
            "\"not_a_directory\""
        );
    }

    #[test]
    fn item_ids_keep_every_name_byte() {
        assert_eq!(item_id("p", b"\x00\x0f\xffA"), "p:000fff41");
    }
}
