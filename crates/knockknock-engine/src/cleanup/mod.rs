//! Optional cleanup after a deletion: telling the drive that free space is
//! unused (TRIM).
//!
//! The module stands alone. It takes no deletion result and returns its own
//! values, so nothing here can change what a deletion reported.

#[cfg(any(target_os = "linux", windows))]
mod elevation;
#[cfg(target_os = "linux")]
pub use elevation::system_tool;
mod trim;

use crate::shredder::cancel::{get_global_token, CancellationToken};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStatus {
    /// Free space was trimmed. Snapshots, shadow copies and other copies keep
    /// their data.
    Done,
    /// The trim command ran, but whether it trimmed cannot be told.
    NotChecked,
    Declined,
    Unsupported,
    Failed,
    /// Stop was requested before this volume's turn.
    NotStarted,
}

/// The outcome of trimming one volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CleanupStepDto {
    pub volume: String,
    pub status: CleanupStatus,
    /// Technical text for a details view, never the primary message.
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CleanupRequest {
    pub run_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CleanupOffer {
    pub free_space: bool,
    pub restart_to_finish: bool,
}

/// One volume that lost files a trim is useful for.
#[derive(Debug, Clone)]
struct RunVolume {
    mount_point: PathBuf,
    /// Identifies the filesystem: it is trimmed once even with two mounts, and
    /// only while it is still the one mounted there.
    device: String,
    trim_supported: bool,
}

/// What a deletion run removed. Held in memory only and never serialized.
pub struct RunRecord {
    run_id: RunId,
    volumes: Vec<RunVolume>,
    /// Directories already looked up: a run can remove thousands of files from
    /// a few of them.
    directories: HashSet<PathBuf>,
}

impl RunRecord {
    pub fn new(run_id: RunId) -> Self {
        Self {
            run_id,
            volumes: Vec::new(),
            directories: HashSet::new(),
        }
    }

    /// Records one removed path. A path whose volume cannot be identified gets
    /// no cleanup offer.
    pub fn add_removed(&mut self, path: &Path, may_be_recoverable: bool, on_ssd: bool) {
        // Trimming is useful on an SSD, or for a file that may be recoverable.
        if !may_be_recoverable && !on_ssd {
            return;
        }
        let directory = path.parent().unwrap_or(path);
        if self.directories.contains(directory) {
            return;
        }
        let Some(found) = trim::volume_of(path) else {
            return;
        };
        if self.volumes.iter().all(|v| v.device != found.device) {
            self.volumes.push(found);
        }
        self.directories.insert(directory.to_path_buf());
    }
}

type Store = Vec<RunRecord>;

static RUNS: Mutex<Store> = Mutex::new(Vec::new());

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store_run_in(store: &Mutex<Store>, record: RunRecord) {
    let mut records = lock(store);
    records.retain(|existing| existing.run_id != record.run_id);
    records.push(record);
}

/// Keeps the record for this run id alongside records of the same confirmation.
pub fn store_run(record: RunRecord) {
    store_run_in(&RUNS, record);
}

/// Drops every old record when a new confirmation starts with its review.
pub fn discard_runs() {
    discard_runs_in(&RUNS);
}

fn discard_runs_in(store: &Mutex<Store>) {
    lock(store).clear();
}

pub fn cleanup_offer(run: &RunRecord) -> CleanupOffer {
    CleanupOffer {
        free_space: run.volumes.iter().any(|volume| volume.trim_supported),
        // macOS has no supported on-demand trim.
        restart_to_finish: cfg!(target_os = "macos") && !run.volumes.is_empty(),
    }
}

/// Trims the runs' volumes, so only for a user who ticked it. Blocks while an
/// admin prompt is open.
pub fn run_cleanup(request: CleanupRequest) -> Vec<CleanupStepDto> {
    #[cfg(any(target_os = "linux", windows))]
    let runner = elevation::SystemRunner;
    #[cfg(not(any(target_os = "linux", windows)))]
    let runner = ();
    // The token of the operation that asked: a later one starts a new token.
    let cancel = get_global_token().unwrap_or_default();
    cleanup_stored(&RUNS, &request, &runner, &cancel)
}

#[cfg(any(target_os = "linux", windows))]
type Runner = dyn elevation::Runner;
#[cfg(not(any(target_os = "linux", windows)))]
type Runner = ();

fn cleanup_stored(
    store: &Mutex<Store>,
    request: &CleanupRequest,
    runner: &Runner,
    cancel: &CancellationToken,
) -> Vec<CleanupStepDto> {
    let mut run_ids: Vec<&str> = Vec::new();
    for run_id in &request.run_ids {
        if !run_ids.contains(&run_id.as_str()) {
            run_ids.push(run_id.as_str());
        }
    }

    let volumes = {
        let mut records = lock(store);
        let all_known = run_ids
            .iter()
            .all(|run_id| records.iter().any(|record| record.run_id.0 == *run_id));
        if !all_known {
            // A refused request leaves every record for a correct one.
            return vec![CleanupStepDto {
                volume: String::new(),
                status: CleanupStatus::Failed,
                detail: "refused: unknown run".to_string(),
            }];
        }

        let mut removed = Vec::with_capacity(run_ids.len());
        for run_id in &run_ids {
            if let Some(index) = records.iter().position(|record| record.run_id.0 == *run_id) {
                removed.push(records.remove(index));
            }
        }

        let mut seen_devices = HashSet::new();
        let mut volumes = Vec::new();
        for record in removed {
            for volume in record.volumes {
                if seen_devices.insert(volume.device.clone()) {
                    volumes.push(volume);
                }
            }
        }
        volumes
    };

    trim::run(&volumes, runner, cancel)
}

#[cfg(test)]
mod tests;
