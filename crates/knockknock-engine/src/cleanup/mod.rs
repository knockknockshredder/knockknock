//! Optional cleanup after a deletion: telling the drive that free space is
//! unused (TRIM).
//!
//! The module stands alone. It takes no deletion result and returns its own
//! values, so nothing here can change what a deletion reported.

#[cfg(any(target_os = "linux", windows))]
mod elevation;
mod trim;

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
    pub run_id: RunId,
    pub free_space: bool,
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

static RUN: Mutex<Option<RunRecord>> = Mutex::new(None);

fn lock(store: &Mutex<Option<RunRecord>>) -> MutexGuard<'_, Option<RunRecord>> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store_run_in(store: &Mutex<Option<RunRecord>>, record: RunRecord) {
    *lock(store) = Some(record);
}

/// Keeps the record of the newest run, replacing any older one.
pub fn store_run(record: RunRecord) {
    store_run_in(&RUN, record);
}

/// Drops the record when cleanup is skipped or a new run starts.
pub fn discard_run() {
    *lock(&RUN) = None;
}

pub fn cleanup_offer(run: &RunRecord) -> CleanupOffer {
    CleanupOffer {
        free_space: run.volumes.iter().any(|volume| volume.trim_supported),
        // macOS has no supported on-demand trim.
        restart_to_finish: cfg!(target_os = "macos") && !run.volumes.is_empty(),
    }
}

/// Runs what the user ticked. Blocks while an admin prompt is open.
pub fn run_cleanup(request: CleanupRequest) -> Vec<CleanupStepDto> {
    #[cfg(any(target_os = "linux", windows))]
    let runner = elevation::SystemRunner;
    #[cfg(not(any(target_os = "linux", windows)))]
    let runner = ();
    cleanup_stored(&RUN, &request, &runner)
}

#[cfg(any(target_os = "linux", windows))]
type Runner = dyn elevation::Runner;
#[cfg(not(any(target_os = "linux", windows)))]
type Runner = ();

fn cleanup_stored(
    store: &Mutex<Option<RunRecord>>,
    request: &CleanupRequest,
    runner: &Runner,
) -> Vec<CleanupStepDto> {
    let record = {
        let mut slot = lock(store);
        // A refused request leaves the record for a correct one. An accepted
        // one takes it, so it is dropped when cleanup ends.
        if slot
            .as_ref()
            .is_some_and(|record| record.run_id == request.run_id)
        {
            slot.take()
        } else {
            None
        }
    };
    if !request.free_space {
        return Vec::new();
    }
    match record {
        Some(record) => trim::run(&record.volumes, runner),
        None => vec![CleanupStepDto {
            volume: String::new(),
            status: CleanupStatus::Failed,
            detail: "refused: unknown run".to_string(),
        }],
    }
}

#[cfg(test)]
mod tests;
