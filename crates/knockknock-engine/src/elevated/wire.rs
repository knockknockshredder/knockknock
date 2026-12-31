//! What crosses the channel: length-prefixed JSON messages, strictly parsed.

use super::{HelperItem, HelperRequest};
use crate::shredder::types::{
    DeletionMethod, FailureReason, RecoverableReason, RootStatus, TargetKind, WriteCheck,
    WriteCheckOutcome,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::Path;
use thiserror::Error;

/// Raised whenever a message changes. App and helper ship together, so any
/// other number is refused.
pub(super) const VERSION: u32 = 1;

/// A design limit on what one request asks of a process with rights. Far above
/// any selection the review lists by hand.
pub const MAX_ITEMS: usize = 100_000;

/// Bounds what the helper reads before it has checked the hash. Holds
/// [`MAX_ITEMS`] items of 150-byte paths, written as JSON numbers.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

/// Every other message concerns one item: names, counts and short technical
/// texts. 1 MiB is the engine's own unit of work and far above any of them.
pub(super) const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum RequestError {
    #[error("the request is longer than the limit")]
    TooLarge,
    #[error("the request has more items than the limit")]
    TooManyItems,
    #[error("the request has an unsupported version")]
    Version,
    #[error("the request cannot be read: {0}")]
    Malformed(String),
    #[error("an item is neither a file nor a folder")]
    Kind,
    #[error("a path in the request is not absolute")]
    RelativePath,
    #[error("the same path is in the request twice")]
    Duplicate,
    #[error("an item does not lie in what was chosen")]
    Outside,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub version: u32,
    pub method: DeletionMethod,
    pub write_check: WriteCheck,
    pub items: Vec<Item>,
    /// What was chosen and holds items, each once.
    pub roots: Vec<OsString>,
    /// `OsString` keeps a path as the system has it, also when it is no text.
    pub homes: Vec<OsString>,
    pub folders: Vec<OsString>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub path: OsString,
    /// Where the chosen item that holds this one is in `roots`.
    pub root: u32,
    pub kind: Kind,
    pub volume: u64,
    pub id: u128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Kind {
    File,
    Folder,
}

/// From the app.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Command {
    /// Delete the item at this place in the request.
    Delete {
        item: u32,
    },
    Stop,
    /// The answer to [`Reply::Record`].
    Recorded {
        stored: bool,
    },
}

/// From the helper. All but `Ready` and `Refused` concern the item of the last
/// `Delete`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Reply {
    Ready,
    Refused {
        why: String,
    },
    /// Store a crash record: the file is about to get `name` in the folder with
    /// this identity. Nothing is touched before the answer.
    Record {
        name: String,
        volume: u64,
        id: u128,
    },
    /// The record for `name` says nothing any more.
    Forget {
        name: String,
    },
    Progress(Progress),
    Done {
        item: u32,
        outcome: Outcome,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Progress {
    Start { size: u64 },
    Overwrite { size: u64 },
    Check { size: u64, sample: bool },
    Rename { to: String },
    Remove,
    PassStart { pass: u32, total: u32 },
    Written { bytes: u64, total: u64 },
    PassDone { pass: u32, total: u32 },
    Complete { passes: u32, bytes: u64, total: u32 },
    Warning { message: String },
}

/// The engine's result for one item, without what the app already knows.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Outcome {
    pub status: RootStatus,
    pub root_removed: bool,
    pub files_overwritten: u64,
    pub files_may_be_recoverable: u64,
    pub files_failed: u64,
    pub files_not_started: u64,
    pub directories_removed: u64,
    pub links_removed: u64,
    pub bytes_overwritten: u64,
    pub write_check: WriteCheckOutcome,
    pub reasons: Vec<(RecoverableReason, u64)>,
    pub failures: Vec<Failure>,
    pub on_ssd: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Failure {
    /// The item, or the name it was given before it was to be removed.
    pub path: String,
    pub reason: FailureReason,
    pub content_overwritten: bool,
    pub detail: String,
}

pub(super) fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Four bytes of length, then that many bytes.
pub(super) fn write_frame(writer: &mut dyn Write, body: &[u8], limit: usize) -> io::Result<()> {
    let length = u32::try_from(body.len())
        .ok()
        .filter(|_| body.len() <= limit)
        .ok_or_else(|| invalid("the message is longer than the limit"))?;
    writer.write_all(&length.to_le_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

/// None when the channel ended between two messages.
pub(super) fn read_frame(reader: &mut dyn Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut header = Vec::with_capacity(4);
    (&mut *reader).take(4).read_to_end(&mut header)?;
    if header.is_empty() {
        return Ok(None);
    }
    let header: [u8; 4] = header
        .try_into()
        .map_err(|_| invalid("the message is cut off"))?;
    let length = u32::from_le_bytes(header) as usize;
    if length > limit {
        return Err(invalid("the message is longer than the limit"));
    }
    let mut body = Vec::new();
    (&mut *reader).take(length as u64).read_to_end(&mut body)?;
    if body.len() != length {
        return Err(invalid("the message is cut off"));
    }
    Ok(Some(body))
}

pub(super) fn send<T: Serialize>(writer: &mut dyn Write, message: &T) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(|error| invalid(error.to_string()))?;
    write_frame(writer, &body, MAX_MESSAGE_BYTES)
}

pub(super) fn receive<T: DeserializeOwned>(reader: &mut dyn Read) -> io::Result<Option<T>> {
    let Some(body) = read_frame(reader, MAX_MESSAGE_BYTES)? else {
        return Ok(None);
    };
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|error| invalid(error.to_string()))
}

/// The checks both sides apply to a request.
fn check(request: &Request) -> Result<(), RequestError> {
    if request.version != VERSION {
        return Err(RequestError::Version);
    }
    if request.items.len() > MAX_ITEMS || request.roots.len() > MAX_ITEMS {
        return Err(RequestError::TooManyItems);
    }
    let paths = request
        .items
        .iter()
        .map(|item| &item.path)
        .chain(&request.roots)
        .chain(&request.homes)
        .chain(&request.folders);
    if paths.into_iter().any(|path| !Path::new(path).is_absolute()) {
        return Err(RequestError::RelativePath);
    }
    let inside = |item: &Item| {
        let root = request.roots.get(item.root as usize);
        root.is_some_and(|root| Path::new(&item.path).starts_with(root))
    };
    if !request.items.iter().all(inside) {
        return Err(RequestError::Outside);
    }
    let mut seen = HashSet::new();
    if !request.items.iter().all(|item| seen.insert(&item.path)) {
        return Err(RequestError::Duplicate);
    }
    Ok(())
}

/// Parse a request the helper received. Unknown fields, a second value and any
/// other version are refused.
pub(super) fn parse(bytes: &[u8]) -> Result<Request, RequestError> {
    let request: Request = serde_json::from_slice(bytes)
        .map_err(|error| RequestError::Malformed(error.to_string()))?;
    check(&request)?;
    Ok(request)
}

/// The hash in the form [`Prepared::argument`] gives it, and no other.
pub fn hash_argument(text: &str) -> Option<[u8; 32]> {
    let digits = text.as_bytes();
    if digits.len() != 64
        || !digits
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut hash = [0; 32];
    for (byte, pair) in hash.iter_mut().zip(digits.chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(hash)
}

/// A request as it will be sent, with the hash the helper is started with.
#[derive(Debug)]
pub struct Prepared {
    pub(super) bytes: Vec<u8>,
    pub(super) digest: [u8; 32],
    pub(super) items: Vec<HelperItem>,
}

impl Prepared {
    pub fn new(request: HelperRequest) -> Result<Self, RequestError> {
        Self::within(request, &HashMap::new())
    }

    /// `new` for items that lie inside what was chosen: `chosen` has the path
    /// of the chosen item of each `target_id`. The helper enters no mount below
    /// it. An item without an entry counts as chosen itself.
    pub fn within(
        request: HelperRequest,
        chosen: &HashMap<&str, &Path>,
    ) -> Result<Self, RequestError> {
        let mut roots = Vec::new();
        let mut places: HashMap<OsString, u32> = HashMap::new();
        let items = request
            .items
            .iter()
            .map(|item| {
                let kind = match item.kind {
                    TargetKind::File => Kind::File,
                    TargetKind::Directory => Kind::Folder,
                    _ => return Err(RequestError::Kind),
                };
                let root = chosen.get(item.target_id.as_str()).copied();
                let root = root.unwrap_or(&item.path).as_os_str();
                let root = match places.get(root) {
                    Some(&place) => place,
                    None => {
                        let place =
                            u32::try_from(roots.len()).map_err(|_| RequestError::TooManyItems)?;
                        places.insert(root.to_os_string(), place);
                        roots.push(root.to_os_string());
                        place
                    }
                };
                Ok(Item {
                    path: item.path.clone().into_os_string(),
                    root,
                    kind,
                    volume: item.identity.volume,
                    id: item.identity.id,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let paths = |paths: Vec<std::path::PathBuf>| {
            paths
                .into_iter()
                .map(|path| path.into_os_string())
                .collect()
        };
        let wire = Request {
            version: VERSION,
            method: request.policy.method,
            write_check: request.policy.write_check,
            items,
            roots,
            homes: paths(request.homes),
            folders: paths(request.folders),
        };
        check(&wire)?;
        let bytes = serde_json::to_vec(&wire)
            .map_err(|error| RequestError::Malformed(error.to_string()))?;
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(RequestError::TooLarge);
        }
        Ok(Self {
            digest: digest(&bytes),
            bytes,
            items: request.items,
        })
    }

    /// The hash as the helper takes it: 64 lower-case hexadecimal digits.
    pub fn argument(&self) -> String {
        self.digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}
