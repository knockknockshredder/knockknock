// src-tauri/src/commands/recovery.rs

use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::policy::Protection;
use knockknock_engine::shredder::recovery::{self, Recovered, UnfinishedRecord};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Set by the one recovery run of this start.
static RECOVERY: OnceLock<Mutex<Recovered>> = OnceLock::new();

/// Run recovery, or wait until the run that is under way has finished. Every
/// deletion calls this first, so neither touches a file the other is working
/// on. Blocks, so it must stay off the UI thread.
pub(crate) fn finish_recovery() -> &'static Mutex<Recovered> {
    RECOVERY.get_or_init(|| Mutex::new(recover()))
}

fn recover() -> Recovered {
    let recovered = open().map(|(journal, protection)| recovery::recover(&journal, &protection));
    recovered.unwrap_or_else(|error| {
        eprintln!("[KnockKnock] recovery did not run: {error}");
        Recovered::default()
    })
}

fn open() -> Result<(JournalStore, Protection), String> {
    let journal = JournalStore::portable().map_err(|error| error.to_string())?;
    Ok((journal, crate::commands::shred::protection()?))
}

#[derive(serde::Serialize)]
pub struct UnfinishedReport {
    /// Files removed by recovery, reported once.
    removed: u64,
    records: Vec<UnfinishedRecord>,
}

fn list(recovered: &Recovered) -> Result<Vec<UnfinishedRecord>, String> {
    let (journal, protection) = open()?;
    recovery::unfinished(&journal, &protection, recovered).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn unfinished_records() -> Result<UnfinishedReport, String> {
    tokio::task::spawn_blocking(|| {
        let mut recovered = finish_recovery()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let records = list(&recovered)?;
        Ok(UnfinishedReport {
            removed: std::mem::take(&mut recovered.removed),
            records,
        })
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

/// Drop one record. No file it names is deleted.
#[tauri::command]
pub async fn discard_unfinished_record(id: String) -> Result<Vec<UnfinishedRecord>, String> {
    tokio::task::spawn_blocking(move || {
        let recovered = finish_recovery()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (journal, _) = open()?;
        recovery::discard(&journal, &id).map_err(|error| error.to_string())?;
        list(&recovered)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}
