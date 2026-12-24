//! Read-only listing of the current user's recycle bin / trash.
//!
//! Every platform implementation only reads fake or real locations for the
//! current user. The scanners take their locations as parameters so tests
//! never touch a real trash directory.

#[cfg(any(windows, test))]
mod windows;

#[cfg(unix)]
mod unix;

#[cfg(all(unix, any(target_os = "macos", test)))]
mod macos;

#[cfg(all(unix, any(target_os = "linux", test)))]
mod linux;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TrashReport {
    pub bins: Vec<TrashBin>,
    pub totals: TrashTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TrashTotals {
    pub items: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashBin {
    pub id: String,
    pub drive: String,
    pub location: String,
    pub state: TrashBinState,
    pub reason: Option<TrashReason>,
    pub items: Vec<TrashItem>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashBinState {
    Readable,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashReason {
    PermissionDenied,
    Link,
    NotADirectory,
    UnsafeTrash,
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: String,
    pub content_path: String,
    pub info_path: Option<String>,
    pub original_path: Option<String>,
    pub size: u64,
}

impl TrashBin {
    pub(crate) fn readable(
        id: String,
        drive: String,
        location: String,
        mut items: Vec<TrashItem>,
    ) -> Self {
        items.sort_by(|left, right| left.id.cmp(&right.id));
        let bytes = items
            .iter()
            .fold(0_u64, |total, item| total.saturating_add(item.size));
        Self {
            id,
            drive,
            location,
            state: TrashBinState::Readable,
            reason: None,
            items,
            bytes,
        }
    }

    pub(crate) fn unreadable(
        id: String,
        drive: String,
        location: String,
        reason: TrashReason,
    ) -> Self {
        Self {
            id,
            drive,
            location,
            state: TrashBinState::Unreadable,
            reason: Some(reason),
            items: Vec::new(),
            bytes: 0,
        }
    }
}

pub(crate) fn build_report(bins: Vec<TrashBin>) -> TrashReport {
    let mut totals = TrashTotals::default();
    for bin in &bins {
        if bin.state == TrashBinState::Readable {
            totals.items = totals.items.saturating_add(bin.items.len() as u64);
            totals.bytes = totals.bytes.saturating_add(bin.bytes);
        }
    }
    TrashReport { bins, totals }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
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
    Ok(build_report(bins))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, size: u64) -> TrashItem {
        TrashItem {
            id: id.to_string(),
            content_path: format!("/trash/{id}"),
            info_path: None,
            original_path: None,
            size,
        }
    }

    #[test]
    fn totals_include_only_readable_bins_and_saturate() {
        let report = build_report(vec![
            TrashBin::readable(
                "a".to_string(),
                "A".to_string(),
                "/a".to_string(),
                vec![item("one", 10), item("two", 20)],
            ),
            TrashBin::unreadable(
                "b".to_string(),
                "B".to_string(),
                "/b".to_string(),
                TrashReason::PermissionDenied,
            ),
            TrashBin::readable(
                "c".to_string(),
                "C".to_string(),
                "/c".to_string(),
                vec![item("huge", u64::MAX)],
            ),
        ]);

        assert_eq!(report.totals.items, 3);
        assert_eq!(report.totals.bytes, u64::MAX);
        assert_eq!(report.bins[0].bytes, 30);
        assert_eq!(report.bins[1].state, TrashBinState::Unreadable);
        assert_eq!(report.bins[1].reason, Some(TrashReason::PermissionDenied));
    }

    #[test]
    fn serializes_states_and_reasons_as_stable_snake_case_codes() {
        assert_eq!(
            serde_json::to_string(&TrashBinState::Unreadable).unwrap(),
            "\"unreadable\""
        );
        assert_eq!(
            serde_json::to_string(&TrashReason::PermissionDenied).unwrap(),
            "\"permission_denied\""
        );
        assert_eq!(
            serde_json::to_string(&TrashReason::NotADirectory).unwrap(),
            "\"not_a_directory\""
        );
        assert_eq!(
            serde_json::to_string(&TrashReason::UnsafeTrash).unwrap(),
            "\"unsafe_trash\""
        );
    }

    #[test]
    fn hex_encoding_is_lowercase_and_preserves_bytes() {
        assert_eq!(hex_encode(b"\x00\x0f\xffA"), "000fff41");
    }
}
