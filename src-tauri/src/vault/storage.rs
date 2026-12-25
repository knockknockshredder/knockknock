// src-tauri/src/vault/storage.rs
//
// File-based persistence for the encrypted vault. Each save generates a new
// salt and nonce, so the file is safe to keep on disk without the PIN.
//
// File layout: <KnockKnock-data>/vault.json
//
// Content the vault no longer holds is overwritten, not only unlinked. An
// empty list is saved by removing the vault; a missing vault loads as empty.

use super::crypto::{self, EncryptedData};
use crate::pin::config::set_owner_only;
use knockknock_engine::erase::{self, EraseError, EraseSteps, ReplaceError};
use knockknock_engine::shredder::root_execution::types::{
    TargetKind, VaultError, VaultSchemaSource, VaultTarget,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize)]
struct VaultFile {
    /// Format version. Mirrors [`crypto::VAULT_VERSION`] at the time of
    /// encryption. Stored so we can reject unsupported vaults explicitly.
    version: u32,
    salt: Vec<u8>,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultPayloadV2 {
    pub schema_version: u32,
    pub targets: Vec<VaultTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultLoadDto {
    pub source_schema: VaultSchemaSource,
    pub migration_required: bool,
    pub targets: Vec<VaultTarget>,
}

/// The list was saved or removed, but its old content could not be erased.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EraseWarning {
    SavedListEraseFailed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RekeyOutcome {
    pub durability_warning: Option<String>,
    pub erase_warning: Option<EraseWarning>,
}

/// One writer at a time, so that tidying up cannot take a temporary file a
/// save is still using.
static VAULT_LOCK: Mutex<()> = Mutex::new(());

/// Vaults whose replaced content was left in free space without the user being
/// told, until the next successful save says so.
static UNREPORTED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn unreported() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    UNREPORTED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock() -> MutexGuard<'static, ()> {
    VAULT_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct VaultStore {
    vault_path: PathBuf,
}

impl VaultStore {
    pub fn production() -> Result<Self, VaultError> {
        let data_dir =
            knockknock_engine::paths::portable_data_dir().map_err(|message| VaultError::Io {
                action: "resolve vault path",
                source: std::io::Error::other(message),
            })?;
        Ok(Self {
            vault_path: data_dir.join("vault.json"),
        })
    }

    #[cfg(test)]
    pub fn at(vault_path: PathBuf) -> Self {
        Self { vault_path }
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.vault_path
    }

    /// Fresh random bytes on every save, so it tells one saved list from
    /// another without the PIN. `None` without a saved list.
    pub fn salt(&self) -> Result<Option<Vec<u8>>, VaultError> {
        match read_vault_file(&self.vault_path) {
            Ok(file) => Ok(Some(file.salt)),
            Err(VaultError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Make the saved list that is in place survive a power cut. `false` means
    /// an earlier one may still come back.
    pub fn sync(&self) -> bool {
        #[cfg(test)]
        if crate::pin::config::faults::LIST_SYNC_FAILS.get() {
            return false;
        }
        !self.vault_path.exists() || ProductionVaultIo.sync_parent(&self.vault_path).is_ok()
    }

    pub fn load(&self, pin: &str) -> Result<VaultLoadDto, VaultError> {
        if !self.vault_path.exists() {
            return Ok(VaultLoadDto {
                source_schema: VaultSchemaSource::V2,
                migration_required: false,
                targets: Vec::new(),
            });
        }

        let vault_file = read_vault_file(&self.vault_path)?;

        if vault_file.version != crypto::VAULT_VERSION {
            return Err(VaultError::UnsupportedSchema(vault_file.version));
        }

        let encrypted = EncryptedData {
            version: vault_file.version,
            salt: vault_file.salt,
            nonce: vault_file.nonce,
            ciphertext: vault_file.ciphertext,
        };
        let plaintext = crypto::decrypt(&encrypted, pin).map_err(VaultError::Crypto)?;
        decode_payload(&plaintext)
    }

    pub fn save_v2(
        &self,
        targets: &[VaultTarget],
        pin: &str,
    ) -> Result<Option<EraseWarning>, VaultError> {
        let _lock = lock();
        self.save_v2_with_io(targets, pin, &ProductionVaultIo)
    }

    pub fn rekey(&self, old_pin: &str, new_pin: &str) -> Result<RekeyOutcome, VaultError> {
        let _lock = lock();
        self.rekey_with_io(old_pin, new_pin, &ProductionVaultIo)
    }

    pub(crate) fn rekey_with_io(
        &self,
        old_pin: &str,
        new_pin: &str,
        io: &dyn VaultIo,
    ) -> Result<RekeyOutcome, VaultError> {
        if !self.vault_path.exists() {
            return Ok(RekeyOutcome::default());
        }

        let loaded = self.load(old_pin)?;

        match self.save_v2_with_io(&loaded.targets, new_pin, io) {
            Ok(erase_warning) => Ok(RekeyOutcome {
                durability_warning: None,
                erase_warning,
            }),
            // The old content is left alone when the new one may not be durable.
            Err(error @ VaultError::Committed { .. }) => {
                unreported().remove(&self.vault_path);
                Ok(RekeyOutcome {
                    durability_warning: Some(error.to_string()),
                    erase_warning: Some(EraseWarning::SavedListEraseFailed),
                })
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save_v2_with_io(
        &self,
        targets: &[VaultTarget],
        pin: &str,
        io: &dyn VaultIo,
    ) -> Result<Option<EraseWarning>, VaultError> {
        let warning = self.write_v2(targets, pin, io)?;
        let owed = unreported().remove(&self.vault_path);
        Ok(warning.or(owed.then_some(EraseWarning::SavedListEraseFailed)))
    }

    fn write_v2(
        &self,
        targets: &[VaultTarget],
        pin: &str,
        io: &dyn VaultIo,
    ) -> Result<Option<EraseWarning>, VaultError> {
        if targets.is_empty() {
            return self.erase_with_io(io).map_err(|source| VaultError::Io {
                action: "remove saved list",
                source,
            });
        }

        let payload = VaultPayloadV2 {
            schema_version: 2,
            targets: targets.to_vec(),
        };
        let plaintext = serde_json::to_vec(&payload)
            .map_err(|source| VaultError::Decode(source.to_string()))?;
        let encrypted = crypto::encrypt(&plaintext, pin).map_err(VaultError::Crypto)?;
        let vault_file = VaultFile {
            version: encrypted.version,
            salt: encrypted.salt,
            nonce: encrypted.nonce,
            ciphertext: encrypted.ciphertext,
        };
        let bytes = serde_json::to_vec(&vault_file)
            .map_err(|source| VaultError::Decode(source.to_string()))?;

        let (temporary_path, mut temporary_file) = create_unique_temp(io, &self.vault_path)?;
        if let Err(error) = io.write_temp(&mut temporary_file, &temporary_path, &bytes) {
            drop(temporary_file);
            return Err(save_failure_with_cleanup(io, &temporary_path, error));
        }
        if let Err(error) = io.sync_temp(&temporary_file, &temporary_path) {
            drop(temporary_file);
            return Err(save_failure_with_cleanup(io, &temporary_path, error));
        }
        drop(temporary_file);

        let had_vault = self.vault_path.exists();
        let replaced = erase::replace_file(&self.vault_path, io, || {
            if !had_vault {
                return io.replace(&temporary_path, &self.vault_path);
            }
            io.replace_existing(&temporary_path, &self.vault_path)
                .or_else(|error| {
                    // Windows can fail after the old file is already gone.
                    if self.vault_path.exists() {
                        return Err(error);
                    }
                    io.replace(&temporary_path, &self.vault_path)
                        .map_err(|_| error)
                })
        });

        match replaced {
            Ok(true) => Ok(None),
            Ok(false) => Ok(Some(EraseWarning::SavedListEraseFailed)),
            // Without a vault the temporary file may be the only copy of the
            // list; the next start restores it.
            Err(ReplaceError::Replace(error)) if had_vault && !self.vault_path.exists() => {
                Err(error)
            }
            Err(ReplaceError::Replace(error)) => {
                Err(save_failure_with_cleanup(io, &temporary_path, error))
            }
            Err(ReplaceError::NotDurable(source)) => {
                if had_vault {
                    unreported().insert(self.vault_path.clone());
                }
                Err(VaultError::Committed {
                    path: self.vault_path.clone(),
                    source,
                })
            }
        }
    }

    /// Remove the saved list and erase its content.
    pub fn clear(&self) -> Result<Option<EraseWarning>, String> {
        let _lock = lock();
        self.clear_with_io(&ProductionVaultIo)
    }

    pub(crate) fn clear_with_io(&self, io: &dyn VaultIo) -> Result<Option<EraseWarning>, String> {
        self.erase_with_io(io)
            .map_err(|e| format!("Failed to delete vault: {}", e))
    }

    /// `Err` means the list was not removed: the vault, if there was one, is
    /// still there, unchanged.
    fn erase_with_io(&self, io: &dyn VaultIo) -> std::io::Result<Option<EraseWarning>> {
        // Temporary files go first: once the vault is gone, a start-up could
        // take one of them for an unfinished save. One that could not be
        // retired keeps the vault in place.
        let leftovers = erase::retire_leftovers(&self.vault_path, io)?;
        let mut erased = erase_all(&leftovers, io);
        match erase::erase_file(&self.vault_path, io) {
            Ok(()) => {}
            Err(EraseError::Kept(error)) => return Err(error),
            Err(EraseError::NotErased(_)) => erased = false,
        }
        Ok((!erased).then_some(EraseWarning::SavedListEraseFailed))
    }

    /// Finish what an interrupted save or erase left behind. `Err` means a
    /// list waits to be restored and could not be.
    pub fn recover(&self) -> Result<Option<EraseWarning>, VaultError> {
        let _lock = lock();
        self.recover_with_io(&ProductionVaultIo)
    }

    pub(crate) fn recover_with_io(
        &self,
        io: &dyn VaultIo,
    ) -> Result<Option<EraseWarning>, VaultError> {
        let mut leftovers =
            erase::leftovers(&self.vault_path).map_err(|source| VaultError::Io {
                action: "look for an unfinished save",
                source,
            })?;
        // A complete temporary file without a vault is a save that stopped
        // before its rename: it may be the only copy of the list.
        if !self.vault_path.exists() {
            let newest = leftovers
                .iter()
                .enumerate()
                .filter(|(_, path)| {
                    !erase::is_erase_name(path, &self.vault_path) && read_vault_file(path).is_ok()
                })
                .max_by_key(|(_, path)| std::fs::metadata(path).and_then(|m| m.modified()).ok())
                .map(|(index, _)| index);
            if let Some(index) = newest {
                io.replace(&leftovers[index], &self.vault_path)?;
                leftovers.remove(index);
                if io.sync_parent(&self.vault_path).is_err() {
                    // Keep every other copy until the restored one is durable.
                    return Ok(Some(EraseWarning::SavedListEraseFailed));
                }
            }
        }
        Ok((!erase_all(&leftovers, io)).then_some(EraseWarning::SavedListEraseFailed))
    }
}

fn erase_all(paths: &[PathBuf], io: &dyn VaultIo) -> bool {
    // Every file is tried; `all` would stop at the first failure.
    let failed = paths
        .iter()
        .filter(|path| erase::erase_leftover(path, io).is_err())
        .count();
    failed == 0
}

fn read_vault_file(path: &Path) -> Result<VaultFile, VaultError> {
    let json = std::fs::read(path).map_err(|source| VaultError::Io {
        action: "read vault",
        source,
    })?;
    serde_json::from_slice(&json).map_err(|source| VaultError::Decode(source.to_string()))
}

fn save_failure_with_cleanup(
    io: &dyn VaultIo,
    temporary_path: &Path,
    primary: VaultError,
) -> VaultError {
    match io.cleanup_temp(temporary_path) {
        Ok(()) => primary,
        Err(cleanup) => VaultError::Io {
            action: "save V2 vault and clean up temporary file",
            source: std::io::Error::other(format!(
                "primary error: {primary}; cleanup error: {cleanup}"
            )),
        },
    }
}

fn create_unique_temp(io: &dyn VaultIo, vault_path: &Path) -> Result<(PathBuf, File), VaultError> {
    let parent = vault_path.parent().unwrap_or_else(|| Path::new("."));
    let name = vault_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("vault.json");
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let process_id = std::process::id();

    for attempt in 0..128u32 {
        let temporary_path = parent.join(format!(
            ".{name}.{}.{}.tmp",
            process_id,
            timestamp + u128::from(attempt)
        ));
        match io.create_temp(&temporary_path) {
            Ok(file) => return Ok((temporary_path, file)),
            Err(error) if is_already_exists(&error) => continue,
            Err(error) => return Err(error),
        }
    }

    Err(VaultError::Io {
        action: "create unique temporary vault",
        source: std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "temporary vault name collision limit reached",
        ),
    })
}

fn is_already_exists(error: &VaultError) -> bool {
    matches!(
        error,
        VaultError::Io { source, .. } if source.kind() == std::io::ErrorKind::AlreadyExists
    )
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VaultIoFailure {
    CreateTemp,
    WriteTemp,
    SyncTemp,
    Replace,
    ReplaceExisting,
    SyncParent,
    CleanupTemp,
    Overwrite,
    RenameErase,
    /// Renaming a temporary copy fails; renaming the vault itself works.
    RenameLeftover,
}

pub(crate) trait VaultIo: EraseSteps {
    fn create_temp(&self, path: &std::path::Path) -> Result<File, VaultError>;
    fn write_temp(
        &self,
        file: &mut File,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), VaultError>;
    fn sync_temp(&self, file: &File, path: &std::path::Path) -> Result<(), VaultError>;
    fn replace(
        &self,
        temporary_path: &std::path::Path,
        vault_path: &std::path::Path,
    ) -> Result<(), VaultError>;
    fn replace_existing(
        &self,
        temporary_path: &std::path::Path,
        vault_path: &std::path::Path,
    ) -> Result<(), VaultError>;
    fn sync_parent(&self, vault_path: &std::path::Path) -> Result<(), VaultError>;
    fn cleanup_temp(&self, temporary_path: &std::path::Path) -> Result<(), VaultError>;
}

pub(crate) struct ProductionVaultIo;

impl EraseSteps for ProductionVaultIo {}

impl VaultIo for ProductionVaultIo {
    fn create_temp(&self, path: &std::path::Path) -> Result<File, VaultError> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|source| VaultError::Io {
                action: "create temporary vault",
                source,
            })
    }

    fn write_temp(
        &self,
        file: &mut File,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), VaultError> {
        file.write_all(bytes).map_err(|source| VaultError::Io {
            action: "write temporary vault",
            source,
        })?;
        set_owner_only(path).map_err(|message| VaultError::Io {
            action: "protect temporary vault",
            source: std::io::Error::other(message),
        })
    }

    fn sync_temp(&self, file: &File, path: &std::path::Path) -> Result<(), VaultError> {
        file.sync_all().map_err(|source| VaultError::Sync {
            path: path.to_path_buf(),
            source,
        })
    }

    fn replace(
        &self,
        temporary_path: &std::path::Path,
        vault_path: &std::path::Path,
    ) -> Result<(), VaultError> {
        std::fs::rename(temporary_path, vault_path).map_err(|source| VaultError::Replace { source })
    }

    fn replace_existing(
        &self,
        temporary_path: &std::path::Path,
        vault_path: &std::path::Path,
    ) -> Result<(), VaultError> {
        #[cfg(unix)]
        {
            std::fs::rename(temporary_path, vault_path)
                .map_err(|source| VaultError::Replace { source })
        }

        #[cfg(windows)]
        {
            replace_file_windows(temporary_path, vault_path)
        }
    }

    fn sync_parent(&self, vault_path: &std::path::Path) -> Result<(), VaultError> {
        erase::FsSteps
            .sync_rename(vault_path)
            .map_err(|source| VaultError::Sync {
                path: vault_path.to_path_buf(),
                source,
            })
    }

    fn cleanup_temp(&self, temporary_path: &std::path::Path) -> Result<(), VaultError> {
        erase::erase_leftover(temporary_path, self).map_err(|source| VaultError::Io {
            action: "cleanup temporary vault",
            source,
        })
    }
}

#[cfg(test)]
pub(crate) struct FaultInjectingVaultIo {
    failures: Vec<VaultIoFailure>,
}

#[cfg(test)]
impl FaultInjectingVaultIo {
    pub(crate) fn failing_at(failure: VaultIoFailure) -> Self {
        Self {
            failures: vec![failure],
        }
    }

    pub(crate) fn failing_at_operations(failures: &[VaultIoFailure]) -> Self {
        Self {
            failures: failures.to_vec(),
        }
    }

    fn fail_if(&self, operation: VaultIoFailure) -> Result<(), VaultError> {
        if self.failures.contains(&operation) {
            return Err(VaultError::Io {
                action: "fault-injected vault operation",
                source: std::io::Error::other(format!("fault at {operation:?}")),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
impl EraseSteps for FaultInjectingVaultIo {
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        if self.failures.contains(&VaultIoFailure::RenameErase) {
            return Err(std::io::Error::other("fault at RenameErase"));
        }
        if self.failures.contains(&VaultIoFailure::RenameLeftover)
            && from.extension().is_some_and(|extension| extension == "tmp")
        {
            return Err(std::io::Error::other("fault at RenameLeftover"));
        }
        ProductionVaultIo.rename(from, to)
    }

    fn sync_rename(&self, renamed: &Path) -> std::io::Result<()> {
        self.sync_parent(renamed).map_err(std::io::Error::other)
    }

    fn overwrite(&self, file: &mut File, path: &Path) -> std::io::Result<()> {
        if self.failures.contains(&VaultIoFailure::Overwrite) {
            return Err(std::io::Error::other("fault at Overwrite"));
        }
        ProductionVaultIo.overwrite(file, path)
    }
}

#[cfg(test)]
impl VaultIo for FaultInjectingVaultIo {
    fn create_temp(&self, path: &std::path::Path) -> Result<File, VaultError> {
        self.fail_if(VaultIoFailure::CreateTemp)?;
        ProductionVaultIo.create_temp(path)
    }

    fn write_temp(
        &self,
        file: &mut File,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), VaultError> {
        self.fail_if(VaultIoFailure::WriteTemp)?;
        ProductionVaultIo.write_temp(file, path, bytes)
    }

    fn sync_temp(&self, file: &File, path: &std::path::Path) -> Result<(), VaultError> {
        self.fail_if(VaultIoFailure::SyncTemp)?;
        ProductionVaultIo.sync_temp(file, path)
    }

    fn replace(
        &self,
        temporary_path: &std::path::Path,
        vault_path: &std::path::Path,
    ) -> Result<(), VaultError> {
        self.fail_if(VaultIoFailure::Replace)?;
        ProductionVaultIo.replace(temporary_path, vault_path)
    }

    fn replace_existing(
        &self,
        temporary_path: &std::path::Path,
        vault_path: &std::path::Path,
    ) -> Result<(), VaultError> {
        self.fail_if(VaultIoFailure::ReplaceExisting)?;
        ProductionVaultIo.replace_existing(temporary_path, vault_path)
    }

    fn sync_parent(&self, vault_path: &std::path::Path) -> Result<(), VaultError> {
        self.fail_if(VaultIoFailure::SyncParent)?;
        ProductionVaultIo.sync_parent(vault_path)
    }

    fn cleanup_temp(&self, temporary_path: &std::path::Path) -> Result<(), VaultError> {
        self.fail_if(VaultIoFailure::CleanupTemp)?;
        ProductionVaultIo.cleanup_temp(temporary_path)
    }
}

#[cfg(windows)]
fn replace_file_windows(
    temporary_path: &std::path::Path,
    vault_path: &std::path::Path,
) -> Result<(), VaultError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let vault_path_wide: Vec<u16> = vault_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let temporary_path_wide: Vec<u16> = temporary_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Both UTF-16 buffers are NUL-terminated, remain alive and
    // immutable for the duration of the call, and the optional backup,
    // exclude, and reserved pointers are explicitly null as permitted by
    // ReplaceFileW.
    let result = unsafe {
        ReplaceFileW(
            vault_path_wide.as_ptr(),
            temporary_path_wide.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if result == 0 {
        Err(VaultError::Replace {
            source: std::io::Error::last_os_error(),
        })
    } else {
        Ok(())
    }
}

fn decode_payload(plaintext: &[u8]) -> Result<VaultLoadDto, VaultError> {
    let value: serde_json::Value = serde_json::from_slice(plaintext)
        .map_err(|source| VaultError::Decode(source.to_string()))?;

    match value {
        serde_json::Value::Array(_) => {
            let paths: Vec<String> = serde_json::from_value(value)
                .map_err(|source| VaultError::Decode(source.to_string()))?;
            Ok(VaultLoadDto {
                source_schema: VaultSchemaSource::V1,
                migration_required: true,
                targets: paths
                    .into_iter()
                    .map(|path| VaultTarget {
                        path,
                        kind: TargetKind::UnknownLegacy,
                    })
                    .collect(),
            })
        }
        serde_json::Value::Object(ref object) => {
            let schema_version = object
                .get("schema_version")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| VaultError::Decode("Missing schema_version".to_string()))?;
            let schema_version = u32::try_from(schema_version)
                .map_err(|_| VaultError::UnsupportedSchema(u32::MAX))?;
            if schema_version != 2 {
                return Err(VaultError::UnsupportedSchema(schema_version));
            }

            let payload: VaultPayloadV2 = serde_json::from_value(value)
                .map_err(|source| VaultError::Decode(source.to_string()))?;
            Ok(VaultLoadDto {
                source_schema: VaultSchemaSource::V2,
                migration_required: false,
                targets: payload.targets,
            })
        }
        _ => Err(VaultError::Decode(
            "Vault payload must be a V1 array or V2 object".to_string(),
        )),
    }
}

/// Delete the on-disk vault if present. No-op if it doesn't exist.
pub fn clear() -> Result<Option<EraseWarning>, String> {
    VaultStore::production().map_err(String::from)?.clear()
}

/// True if a vault file currently exists on disk.
pub fn exists() -> bool {
    VaultStore::production()
        .map(|store| store.vault_path.exists())
        .unwrap_or(false)
}

/// Re-encrypt the on-disk vault from `old_pin` to `new_pin`.
///
/// Returns a durability warning when replacement succeeded but syncing the
/// parent directory failed. That outcome must keep the new PIN active.
pub fn rekey(old_pin: &str, new_pin: &str) -> Result<RekeyOutcome, VaultError> {
    let store = VaultStore::production()?;
    store.rekey(old_pin, new_pin)
}
