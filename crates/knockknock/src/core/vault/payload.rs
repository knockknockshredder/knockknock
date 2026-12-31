//! What the saved list holds once decrypted: presets, as schema 4.

use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use knockknock_engine::shredder::root_execution::types::TargetKind;

use super::VaultError;

/// Raise this with any change to the types below, also for a new field: an
/// older app would drop the field without a word at its next save.
const SCHEMA: u64 = 4;
/// Before the clipboard was an item. Nothing else differs.
const SCHEMA_3: u64 = 3;
/// Of 0.5.0 to 0.7.1: one list of files and folders.
const SCHEMA_0_7: u64 = 2;
/// What the list of 0.7.1 becomes.
const SAVED_LIST: &str = "Saved list";

/// Random, so it stays the same when the preset is renamed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PresetId(String);

impl PresetId {
    pub(super) fn random() -> Self {
        let mut bytes = [0; 16];
        rand::thread_rng().fill_bytes(&mut bytes);
        Self(format!("{:032x}", u128::from_ne_bytes(bytes)))
    }
}

/// A copy for showing. Changes go through [`super::PresetStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    pub id: PresetId,
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    Path {
        path: String,
        kind: PathKind,
    },
    /// The engine finds a profile by these two. The `id` it gives a profile is
    /// made of display names and is not unique, so it is not stored.
    BrowserProfile {
        browser_id: String,
        profile_path: String,
    },
    /// The Recycle Bin, or the Trash.
    RecycleBin,
    /// Emptied by the interface, which alone can reach it.
    Clipboard,
}

/// The kinds that 0.7.1 saves, by the same names. The engine's own type has one
/// more that it can write but not read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    File,
    Directory,
    Link,
    /// Saved before 0.5.0 and not found since, so its kind was never learned.
    UnknownLegacy,
}

impl From<PathKind> for TargetKind {
    fn from(kind: PathKind) -> Self {
        match kind {
            PathKind::File => Self::File,
            PathKind::Directory => Self::Directory,
            PathKind::Link => Self::Link,
            PathKind::UnknownLegacy => Self::UnknownLegacy,
        }
    }
}

pub(in crate::core) struct Decoded {
    pub presets: Vec<Preset>,
    /// It was the list of 0.7.1, which the next save replaces.
    pub upgraded: bool,
}

pub(super) fn encode(presets: &[Preset]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    #[derive(Serialize)]
    struct Payload<'a> {
        schema_version: u64,
        presets: &'a [Preset],
    }
    serde_json::to_vec(&Payload {
        schema_version: SCHEMA,
        presets,
    })
    .map(Zeroizing::new)
    .map_err(|_| VaultError::Encrypt)
}

/// Parsing errors are dropped here because their text can quote the content.
pub(super) fn decode(plaintext: &[u8]) -> Result<Decoded, VaultError> {
    #[derive(Deserialize)]
    struct Version {
        schema_version: u64,
    }
    #[derive(Deserialize)]
    struct Current {
        presets: Vec<Preset>,
    }
    #[derive(Deserialize)]
    struct Old {
        targets: Vec<OldTarget>,
    }
    #[derive(Deserialize)]
    struct OldTarget {
        path: String,
        kind: PathKind,
    }
    fn parse<'a, T: Deserialize<'a>>(plaintext: &'a [u8]) -> Result<T, VaultError> {
        serde_json::from_slice(plaintext).map_err(|_| VaultError::Damaged)
    }

    // Schema 1 was a bare list of paths.
    if plaintext.trim_ascii_start().first() == Some(&b'[') {
        return Err(VaultError::TooOld);
    }
    match parse::<Version>(plaintext)?.schema_version {
        0 => Err(VaultError::Damaged),
        1 => Err(VaultError::TooOld),
        SCHEMA_0_7 => {
            let items: Vec<_> = parse::<Old>(plaintext)?
                .targets
                .into_iter()
                .map(|OldTarget { path, kind }| Item::Path { path, kind })
                .collect();
            let preset = (!items.is_empty()).then(|| Preset {
                id: PresetId::random(),
                name: SAVED_LIST.to_string(),
                items,
            });
            Ok(Decoded {
                upgraded: preset.is_some(),
                presets: preset.into_iter().collect(),
            })
        }
        SCHEMA_3 | SCHEMA => Ok(Decoded {
            presets: parse::<Current>(plaintext)?.presets,
            upgraded: false,
        }),
        _ => Err(VaultError::TooNew),
    }
}
