//! The stored settings, `settings.json` in the data folder.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

use super::{DataDir, DeletionMethod, WriteCheck};

/// Concurrent saves would race on the shared temporary file.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

/// How the log shows paths. The stored words are those of 0.7.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathDisplay {
    #[default]
    #[serde(rename = "none")]
    Full,
    #[serde(rename = "numbered")]
    Numbered,
    #[serde(rename = "partial_mask")]
    PartlyHidden,
}

/// A copy of the settings for showing. Changes go through [`SettingsStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Settings {
    #[serde(rename = "log_obfuscation")]
    pub path_display: PathDisplay,
    pub auto_clear_log: bool,
    pub protect_system_files: bool,
    pub overwrite_method: DeletionMethod,
    pub write_check: WriteCheck,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            path_display: PathDisplay::Full,
            auto_clear_log: false,
            protect_system_files: true,
            overwrite_method: DeletionMethod::Automatic,
            write_check: WriteCheck::Spot,
        }
    }
}

/// Built by a view only after the user has confirmed that system locations may
/// be deleted. It exists so that no plain setter can turn protection off.
#[derive(Debug)]
pub struct ProtectionOffConfirmed;

/// The settings could not be written. Nothing changed.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct SaveError(#[from] io::Error);

/// The settings as they are on disk. A value changes here only once it has been
/// saved, so nothing can show a setting that is not stored.
#[derive(Debug)]
pub struct SettingsStore {
    dir: DataDir,
    current: Settings,
}

impl SettingsStore {
    /// Never fails: what cannot be read falls back to its default.
    pub fn load(dir: DataDir) -> Self {
        let current = read(&file(&dir));
        Self { dir, current }
    }

    pub fn settings(&self) -> Settings {
        self.current
    }

    pub fn set_path_display(&mut self, value: PathDisplay) -> Result<(), SaveError> {
        self.save(Settings {
            path_display: value,
            ..self.current
        })
    }

    pub fn set_auto_clear_log(&mut self, value: bool) -> Result<(), SaveError> {
        self.save(Settings {
            auto_clear_log: value,
            ..self.current
        })
    }

    pub fn set_overwrite_method(&mut self, value: DeletionMethod) -> Result<(), SaveError> {
        self.save(Settings {
            overwrite_method: value,
            ..self.current
        })
    }

    pub fn set_write_check(&mut self, value: WriteCheck) -> Result<(), SaveError> {
        self.save(Settings {
            write_check: value,
            ..self.current
        })
    }

    pub fn enable_protection(&mut self) -> Result<(), SaveError> {
        self.save(Settings {
            protect_system_files: true,
            ..self.current
        })
    }

    pub fn disable_protection(&mut self, _: ProtectionOffConfirmed) -> Result<(), SaveError> {
        self.save(Settings {
            protect_system_files: false,
            ..self.current
        })
    }

    fn save(&mut self, next: Settings) -> Result<(), SaveError> {
        write(&self.dir, &next)?;
        self.current = next;
        Ok(())
    }
}

/// The protection value on disk right now, for review and execution. Only a
/// readable stored `false` turns protection off.
pub fn stored_protect_system_files(dir: &DataDir) -> bool {
    read(&file(dir)).protect_system_files
}

/// The settings on disk now, for a review. A missing file means the defaults; a
/// file that is there but cannot be read is an error.
pub(in crate::core) fn stored(dir: &DataDir) -> io::Result<Settings> {
    try_read(&file(dir))
}

fn file(dir: &DataDir) -> PathBuf {
    dir.path().join("settings.json")
}

/// The file's values before each is checked on its own. The panel widths that
/// 0.7 stored are not listed, so they are ignored.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Stored {
    log_obfuscation: Value,
    auto_clear_log: Value,
    protect_system_files: Value,
    overwrite_method: Value,
    write_check: Value,
}

fn read(path: &Path) -> Settings {
    try_read(path).unwrap_or_else(|error| {
        eprintln!("settings: cannot read, using defaults: {error}");
        Settings::default()
    })
}

fn try_read(path: &Path) -> io::Result<Settings> {
    let stored = match std::fs::read_to_string(path) {
        // A struct would also accept a JSON array, matched by position.
        Ok(data) if data.trim_start().starts_with('{') => serde_json::from_str::<Stored>(&data)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a JSON object",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Stored::default(),
        Err(error) => return Err(error),
    };
    let default = Settings::default();
    Ok(Settings {
        path_display: or(stored.log_obfuscation, default.path_display),
        auto_clear_log: or(stored.auto_clear_log, default.auto_clear_log),
        protect_system_files: or(stored.protect_system_files, default.protect_system_files),
        overwrite_method: or(stored.overwrite_method, default.overwrite_method),
        write_check: or(stored.write_check, default.write_check),
    })
}

fn or<T: DeserializeOwned>(value: Value, default: T) -> T {
    T::deserialize(value).unwrap_or(default)
}

/// Writes beside the file and renames over it, so a crash leaves the old or the
/// new settings, never half of one.
fn write(dir: &DataDir, settings: &Settings) -> io::Result<()> {
    let _guard = SAVE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);

    let json = serde_json::to_string_pretty(settings)?;
    dir.writable()?;
    std::fs::create_dir_all(dir.path())?;
    let path = file(dir);
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);

    let mut out = std::fs::File::create(&tmp)?;
    out.write_all(json.as_bytes())?;
    out.sync_all()?;
    drop(out);

    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests;
