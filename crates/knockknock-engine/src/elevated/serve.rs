//! The helper's whole work: take the one request it was started for, and
//! delete its items as the app asks for them.
//!
//! One thread and one message at a time. It reads only between items and for
//! the answer to a crash record, so a channel that ends lets the current file
//! finish and starts nothing more. It writes no file but the items.

use super::wire::{self, Command, Item, Kind, Outcome, Progress, Reply, Request};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::errors::{JournalError, ShredError};
use crate::shredder::journal::{JournalEntry, RenameRecords};
use crate::shredder::policy::{ProtectedLocations, Protection};
use crate::shredder::root_execution::ExactRun;
use crate::shredder::traits::{FileStep, ProgressReporter};
use crate::shredder::types::{DeletionPolicy, ExecuteRootRequest, ShredResult, TargetKind};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("refused: {0}")]
    Refused(String),
    #[error("the channel to the app failed: {0}")]
    Channel(#[from] io::Error),
}

/// Serve one app over `reader` and `writer` until it stops asking.
///
/// `expected` is the hash of the only request that is accepted. `user` is the
/// account that asked, when this process runs as another one: its home is
/// protected like the own home of a normal run. System protection is always on.
pub fn serve<R, W>(
    reader: R,
    writer: W,
    expected: &[u8; 32],
    user: Option<u32>,
) -> Result<(), ServeError>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    serve_with(reader, writer, expected, |homes, folders| {
        ProtectedLocations::detect_for(user, homes, folders)
    })
}

/// `serve` with the protected locations chosen by the caller.
pub(super) fn serve_with<R, W>(
    reader: R,
    writer: W,
    expected: &[u8; 32],
    detect: impl FnOnce(&[PathBuf], &[PathBuf]) -> Result<ProtectedLocations, ShredError>,
) -> Result<(), ServeError>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let channel = Arc::new(Channel {
        reader: Mutex::new(reader),
        writer: Mutex::new(writer),
    });
    let (request, locations) = match accept(&channel, expected, detect) {
        Ok(accepted) => accepted,
        Err(why) => return Err(channel.refuse(why)),
    };
    channel.send(&Reply::Ready)?;

    let policy = DeletionPolicy {
        method: request.method,
        write_check: request.write_check,
    };
    let protection = Protection {
        locations,
        protect_system_files: true,
    };
    let io = crate::shredder::platform_adapter();
    let reporter = Arc::new(Reporter(Arc::clone(&channel)));
    let records = Records(Arc::clone(&channel));
    let shredder = crate::shredder::PolicyFileShredder::new(
        policy,
        Arc::clone(&reporter) as Arc<dyn ProgressReporter>,
    );
    let platform = crate::shredder::platform::create_platform_io();
    let classify = |path: &Path| platform.detect_media_type(path);
    // Stop and a lost channel are seen between two items.
    let cancel = CancellationToken::new();
    let mut run = ExactRun::new(
        policy,
        &protection,
        io.as_ref(),
        &shredder,
        &records,
        reporter.as_ref(),
        &cancel,
        &classify,
    );

    let mut asked = vec![false; request.items.len()];
    loop {
        let number = match channel.receive()? {
            None | Some(Command::Stop) => return Ok(()),
            Some(Command::Delete { item }) => item,
            Some(Command::Recorded { .. }) => {
                return Err(channel.refuse("an answer without a question".into()))
            }
        };
        let index = number as usize;
        if asked.get(index) != Some(&false) {
            return Err(channel.refuse(format!("item {number} cannot be asked for")));
        }
        asked[index] = true;
        let item = &request.items[index];
        // `check` saw that it is there.
        let chosen = Path::new(&request.roots[item.root as usize]);
        let outcome = delete(&mut run, item, chosen);
        channel.send(&Reply::Done {
            item: number,
            outcome,
        })?;
    }
}

/// Read the request and everything needed before the first item.
fn accept<R: Read, W: Write>(
    channel: &Channel<R, W>,
    expected: &[u8; 32],
    detect: impl FnOnce(&[PathBuf], &[PathBuf]) -> Result<ProtectedLocations, ShredError>,
) -> Result<(Request, ProtectedLocations), String> {
    let bytes = wire::read_frame(&mut *lock(&channel.reader), wire::MAX_REQUEST_BYTES)
        .map_err(|error| error.to_string())?
        .ok_or("no request")?;
    // Before parsing: only the bytes the app was started with are looked at.
    if wire::digest(&bytes) != *expected {
        return Err("the request does not have the hash this helper was started with".into());
    }
    let request = wire::parse(&bytes).map_err(|error| error.to_string())?;
    let paths = |paths: &[std::ffi::OsString]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
    let locations = detect(&paths(&request.homes), &paths(&request.folders))
        .map_err(|error| error.to_string())?;
    Ok((request, locations))
}

fn delete(run: &mut ExactRun<'_>, item: &Item, chosen: &Path) -> Outcome {
    let path = Path::new(&item.path);
    // The path only names the item; `path` is what is opened.
    let request = ExecuteRootRequest {
        target_id: String::new(),
        path: path.to_string_lossy().into_owned(),
        kind: match item.kind {
            Kind::File => TargetKind::File,
            Kind::Folder => TargetKind::Directory,
        },
    };
    let result = run.delete(&request, path, chosen, (item.volume, item.id));
    Outcome {
        status: result.status,
        root_removed: result.root_removed,
        files_overwritten: result.files_overwritten,
        files_may_be_recoverable: result.files_may_be_recoverable,
        files_failed: result.files_failed,
        files_not_started: result.files_not_started,
        directories_removed: result.directories_removed,
        links_removed: result.links_removed,
        bytes_overwritten: result.bytes_overwritten,
        write_check: result.write_check,
        reasons: result
            .recoverable_reasons
            .iter()
            .map(|reason| (reason.reason, reason.count))
            .collect(),
        failures: result
            .failures
            .into_iter()
            .map(|failure| wire::Failure {
                path: failure.path,
                reason: failure.reason,
                content_overwritten: failure.content_overwritten,
                detail: failure.detail,
            })
            .collect(),
        on_ssd: result.on_ssd,
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    // One thread uses the channel; a poisoned lock has nothing half done.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Channel<R, W> {
    reader: Mutex<R>,
    writer: Mutex<W>,
}

impl<R: Read, W: Write> Channel<R, W> {
    fn send(&self, reply: &Reply) -> io::Result<()> {
        wire::send(&mut *lock(&self.writer), reply)
    }

    fn receive(&self) -> io::Result<Option<Command>> {
        wire::receive(&mut *lock(&self.reader))
    }

    fn refuse(&self, why: String) -> ServeError {
        // The app may be gone already.
        let _ = self.send(&Reply::Refused { why: why.clone() });
        ServeError::Refused(why)
    }
}

/// The app's journal, at the other end of the channel.
struct Records<R, W>(Arc<Channel<R, W>>);

fn record_error(message: impl Into<String>) -> JournalError {
    JournalError::Io {
        operation: "store the record in the app",
        path: PathBuf::new(),
        message: message.into(),
    }
}

impl<R: Read, W: Write> RenameRecords for Records<R, W> {
    fn append_all(&self, added: &[JournalEntry]) -> Result<(), JournalError> {
        for entry in added {
            let (Some(name), Some(parent)) =
                (&entry.generated_basename, entry.trusted_parent_identity)
            else {
                return Err(record_error("the record has no identity"));
            };
            // As the journal file could not hold it either.
            if entry.trusted_parent_path.to_str().is_none() {
                return Err(JournalError::Serialize("the path is no text".into()));
            }
            self.0
                .send(&Reply::Record {
                    name: name.clone(),
                    volume: parent.mount_id,
                    id: parent.id,
                })
                .map_err(|error| record_error(error.to_string()))?;
            match self.0.receive() {
                Ok(Some(Command::Recorded { stored: true })) => {}
                _ => return Err(record_error("the record was not acknowledged")),
            }
        }
        Ok(())
    }

    fn clear_all(&self, cleared: &[JournalEntry]) -> Result<(), JournalError> {
        for name in cleared
            .iter()
            .filter_map(|entry| entry.generated_basename.clone())
        {
            // A record that stays is dropped by the next recovery.
            self.0
                .send(&Reply::Forget { name })
                .map_err(|error| record_error(error.to_string()))?;
        }
        Ok(())
    }
}

/// Sends progress on. A send that fails changes nothing: the next read finds
/// the channel closed, and the file under way is finished as with Stop.
struct Reporter<R, W>(Arc<Channel<R, W>>);

impl<R: Read, W: Write> Reporter<R, W> {
    fn report(&self, progress: Progress) {
        let _ = self.0.send(&Reply::Progress(progress));
    }
}

impl<R: Read + Send, W: Write + Send> ProgressReporter for Reporter<R, W> {
    fn on_file_start(&self, _path: &Path, size: u64) {
        self.report(Progress::Start { size });
    }

    fn on_step(&self, _path: &Path, step: FileStep<'_>) {
        self.report(match step {
            FileStep::Overwrite { size } => Progress::Overwrite { size },
            FileStep::Check { size, sample } => Progress::Check { size, sample },
            FileStep::Rename { to } => Progress::Rename {
                to: to.to_string_lossy().into_owned(),
            },
            FileStep::Remove => Progress::Remove,
        });
    }

    fn on_pass_start(&self, pass: u32, total: u32) {
        self.report(Progress::PassStart { pass, total });
    }

    fn on_progress(&self, bytes: u64, total: u64) {
        self.report(Progress::Written { bytes, total });
    }

    fn on_pass_complete(&self, pass: u32, total: u32) {
        self.report(Progress::PassDone { pass, total });
    }

    fn on_file_complete(&self, _path: &Path, result: &ShredResult, total: u32) {
        self.report(Progress::Complete {
            passes: result.passes_completed,
            bytes: result.bytes_written,
            total,
        });
    }

    fn on_error(&self, _path: &Path, error: &ShredError) {
        self.report(Progress::Warning {
            message: error.to_string(),
        });
    }

    fn on_warning(&self, _path: &Path, message: &str) {
        self.report(Progress::Warning {
            message: message.to_string(),
        });
    }
}
