//! The bins entry by entry, for showing them: size, what of it could not be
//! read, and the name each item had. Read-only.

use super::{bins, Bin, TrashReason};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::root_execution::types::TargetKind;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The longest record read: a version 2 `$I` header and the longest Windows
/// path, 32,767 UTF-16 characters (learn.microsoft.com, "Maximum Path Length
/// Limitation"). A `.trashinfo` record is far shorter.
const RECORD_LIMIT: u64 = 28 + 2 * 32_767;

/// One bin with its entries, one level.
#[derive(Debug, Clone)]
pub struct ListedBin {
    /// The same name as in `TrashReport`.
    pub drive: String,
    pub error: Option<TrashReason>,
    pub entries: Vec<ListedEntry>,
}

#[derive(Debug, Clone)]
pub struct ListedEntry {
    /// The id a `BinSelection` takes. `delete` reports the entry as
    /// `{drive}|{id}`.
    pub id: String,
    /// Where it is in the bin.
    pub stored: PathBuf,
    /// Where the system noted the original name, if it did.
    pub record: Option<PathBuf>,
    pub folder: bool,
    /// Logical size of what could be read.
    pub bytes: u64,
    /// Folders and entries inside that could not be read and are not in
    /// `bytes`.
    pub unreadable: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryName {
    /// What it was called before it was deleted.
    Original(OsString),
    /// The original name cannot be read; this is what the bin calls it. The
    /// macOS Trash keeps no readable record, so it is always this there.
    InBin(OsString),
}

impl ListedEntry {
    /// Reads the record, so call it off the interface thread.
    pub fn name(&self) -> EntryName {
        match self.record.as_deref().and_then(original_name) {
            Some(name) => EntryName::Original(name),
            None => EntryName::InBin(
                self.stored
                    .file_name()
                    .unwrap_or(self.stored.as_os_str())
                    .to_os_string(),
            ),
        }
    }
}

/// What of an id stays the same while its item is deleted only in part: all
/// but the change time, which only the Unix ids hold.
pub fn item_key(id: &str) -> String {
    let mut parts = id.splitn(3, ':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(scope), Some(node), Some(name)) => {
            let node = node.split('.').next().unwrap_or(node);
            format!("{scope}:{node}:{name}")
        }
        _ => id.to_string(),
    }
}

/// The current user's trash, entry by entry. `None` when cancelled.
pub fn list(cancel: &CancellationToken) -> Result<Option<Vec<ListedBin>>, TrashReason> {
    Ok(listed(&bins(cancel)?, cancel))
}

/// `list` of bins that are already scanned. A cancel cuts the sizing short, so
/// nothing of it is given out then.
fn listed(bins: &[Bin], cancel: &CancellationToken) -> Option<Vec<ListedBin>> {
    let listed = bins
        .iter()
        .map(|bin| {
            let (entries, error) = match &bin.listing {
                Ok(entries) => (entries.as_slice(), None),
                Err(reason) => (&[][..], Some(*reason)),
            };
            ListedBin {
                drive: bin.drive.clone(),
                error,
                entries: entries
                    .iter()
                    .map(|entry| {
                        // A record without content is its own record.
                        let orphan = entry
                            .id
                            .split(':')
                            .next()
                            .is_some_and(|scope| scope.ends_with("record"));
                        let record = match &entry.record {
                            Some((path, _)) => Some(path.clone()),
                            None => orphan.then(|| entry.path.clone()),
                        };
                        ListedEntry {
                            id: entry.id.clone(),
                            stored: entry.path.clone(),
                            record,
                            folder: entry.kind == TargetKind::Directory,
                            bytes: entry.size,
                            unreadable: entry.unreadable,
                        }
                    })
                    .collect(),
            }
        })
        .collect();
    (!cancel.is_cancelled()).then_some(listed)
}

/// The last part of the path a record names. A record that is not an ordinary
/// file is not opened.
fn original_name(record: &Path) -> Option<OsString> {
    let metadata = std::fs::symlink_metadata(record).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut content = Vec::new();
    std::fs::File::open(record)
        .ok()?
        .take(RECORD_LIMIT + 1)
        .read_to_end(&mut content)
        .ok()?;
    if content.len() as u64 > RECORD_LIMIT {
        return None;
    }
    let trashinfo = record.extension().is_some_and(|end| end == "trashinfo")
        && record
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|folder| folder == "info");
    if trashinfo {
        from_trashinfo(&content)
    } else {
        from_recycle_record(&content)
    }
}

/// `$I` records, version 1 and 2:
/// <https://github.com/libyal/dtformats/blob/main/documentation/Windows%20Recycle.Bin%20file%20formats.asciidoc>
fn from_recycle_record(content: &[u8]) -> Option<OsString> {
    let version = u64::from_le_bytes(content.get(..8)?.try_into().ok()?);
    let text = match version {
        1 => content.get(24..)?,
        2 => {
            let characters = u32::from_le_bytes(content.get(24..28)?.try_into().ok()?);
            content
                .get(28..)?
                .get(..usize::try_from(characters).ok()?.checked_mul(2)?)?
        }
        _ => return None,
    };
    let path: Vec<u16> = text
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    // Without its end the path is cut off.
    let ended = path.len() < text.len() / 2;
    let name = path.rsplit(|&unit| unit == u16::from(b'\\')).next()?;
    (ended && !name.is_empty()).then(|| wide(name)).flatten()
}

#[cfg(windows)]
fn wide(name: &[u16]) -> Option<OsString> {
    Some(std::os::windows::ffi::OsStringExt::from_wide(name))
}

#[cfg(not(windows))]
fn wide(name: &[u16]) -> Option<OsString> {
    String::from_utf16(name).ok().map(OsString::from)
}

/// The `Path` key of a `.trashinfo` record, percent-encoded:
/// <https://specifications.freedesktop.org/trash/latest/>
fn from_trashinfo(content: &[u8]) -> Option<OsString> {
    let mut lines = content.split(|&byte| byte == b'\n');
    if lines.next()? != b"[Trash Info]" {
        return None;
    }
    let path = lines.find_map(|line| line.strip_prefix(b"Path="))?;
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.iter();
    while let Some(&byte) = bytes.next() {
        if byte == b'%' {
            let digit = |byte: &u8| char::from(*byte).to_digit(16);
            let high = digit(bytes.next()?)?;
            let low = digit(bytes.next()?)?;
            decoded.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            decoded.push(byte);
        }
    }
    let name = decoded.rsplit(|&byte| byte == b'/').next()?;
    (!name.is_empty() && !name.contains(&0))
        .then(|| unix_name(name))
        .flatten()
}

#[cfg(unix)]
fn unix_name(name: &[u8]) -> Option<OsString> {
    Some(std::os::unix::ffi::OsStringExt::from_vec(name.to_vec()))
}

#[cfg(not(unix))]
fn unix_name(name: &[u8]) -> Option<OsString> {
    std::str::from_utf8(name).ok().map(OsString::from)
}

#[cfg(test)]
mod tests;
