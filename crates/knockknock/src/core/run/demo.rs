//! A run on a folder that stands in for this computer: the engine gets only
//! what is inside it, and browsers, the Trash, the cleanup and the recovery are
//! answered from it.

use std::sync::Arc;

use knockknock_engine::shredder::recovery::Recovered;
use knockknock_engine::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, ExecuteRootsRequest, TargetKind,
};
use knockknock_engine::trash::BinSelection;

use super::browsers::{Browsers, Closed};
use super::cleanup::Clean;
use super::trash::Trash;
use super::{
    blank, system_engine, CleanupStatus, CleanupStepDto, Engine, FileFailureDto, Prompts,
    RootStatus, Runner,
};
use crate::core::admin_helper::{Channel, StartError as NoStart, Starter, Unavailable};
use crate::core::computer::{Running, StandIns};
use crate::core::review::Reviews;
use crate::core::scan::{FailureReason, TrashReason};
use crate::core::vault::PresetStore;
use crate::core::DataDir;

impl Runner {
    pub(in crate::core) fn standing_in_folder(
        dir: DataDir,
        presets: PresetStore,
        reviews: &Reviews,
        stand_ins: &Arc<StandIns>,
    ) -> Self {
        let runner = Self::with(
            dir,
            presets,
            reviews.clone(),
            engine(stand_ins),
            browsers(stand_ins),
            trash(stand_ins),
            Prompts {
                clean: clean(),
                helper: Box::new(Helper(stand_ins.clone())),
            },
        );
        // A record could name files anywhere, so nothing is recovered: it counts
        // as done, with nothing removed.
        *runner.recovered() = Some(Recovered::default());
        runner
    }
}

/// The engine, which gets only what is inside the folder. The rest fails.
fn engine(stand_ins: &Arc<StandIns>) -> Engine {
    let stand_ins = stand_ins.clone();
    let system = system_engine();
    Box::new(
        move |request, policy, protection, progress, cancel, journal, closed| {
            let (inside, outside): (Vec<ExecuteRootRequest>, Vec<ExecuteRootRequest>) = request
                .roots
                .into_iter()
                .partition(|root| stand_ins.holds(root.path.as_ref()));
            let mut batch = if inside.is_empty() {
                BatchRootResult {
                    run_id: String::new(),
                    roots: Vec::new(),
                }
            } else {
                #[cfg(test)]
                drop(stand_ins.hold.lock());
                let request = ExecuteRootsRequest { roots: inside };
                system(
                    request, policy, protection, progress, cancel, journal, closed,
                )
            };
            batch.roots.extend(outside.into_iter().map(|root| {
                failed(
                    &root.target_id,
                    &root.path,
                    root.kind,
                    FailureReason::ProtectedSystem,
                    "outside the demo folder",
                )
            }));
            batch
        },
    )
}

fn failed(
    target_id: &str,
    path: &str,
    kind: TargetKind,
    reason: FailureReason,
    detail: &str,
) -> super::RootResultDto {
    let mut result = blank(target_id, path, RootStatus::Failed, kind);
    result.failures.push(FileFailureDto {
        path: path.to_owned(),
        reason,
        content_overwritten: false,
        detail: detail.to_owned(),
    });
    result
}

fn browsers(stand_ins: &Arc<StandIns>) -> Browsers {
    let closed = |stand_ins: &Arc<StandIns>| -> Closed {
        let stand_ins = stand_ins.clone();
        Box::new(move |browser, profiles| {
            let (stand_ins, browser) = (stand_ins.clone(), browser.to_owned());
            Box::new(move || {
                profiles.iter().all(|path| stand_ins.holds(path))
                    && stand_ins.running(&browser) == Running::Closed
            })
        })
    };
    let (close, data) = (stand_ins.clone(), stand_ins.clone());
    Browsers {
        close: Box::new(move |browser, _, _| {
            close.close(browser);
            // Not read by a run: each thing is checked on its own.
            knockknock_engine::browser::process::CloseResult::Unknown
        }),
        closed: closed(stand_ins),
        closed_while_deleting: closed(stand_ins),
        bases: Box::new(move |browser| data.data_folders(browser)),
    }
}

/// The entries of the stand-in bins, deleted like files.
fn trash(stand_ins: &Arc<StandIns>) -> Trash {
    let (list, delete) = (stand_ins.clone(), stand_ins.clone());
    let engine = engine(stand_ins);
    Trash {
        list: Box::new(move |_| Ok(Some(list.listing()))),
        delete: Box::new(
            move |selection: &[BinSelection], policy, protection, progress, cancel, journal| {
                let listed = delete.listing();
                let mut roots = Vec::new();
                for bin in selection {
                    let Some(there) = listed.iter().find(|there| there.drive == bin.drive) else {
                        return Err(TrashReason::Io);
                    };
                    let chosen = there
                        .entries
                        .iter()
                        .filter(|entry| bin.items.contains(&entry.id));
                    roots.extend(chosen.map(|entry| ExecuteRootRequest {
                        target_id: format!("{}|{}", bin.drive, entry.id),
                        path: entry.stored.to_string_lossy().into_owned(),
                        kind: if entry.folder {
                            TargetKind::Directory
                        } else {
                            TargetKind::File
                        },
                    }));
                }
                let request = ExecuteRootsRequest { roots };
                Ok(engine(
                    request, policy, protection, progress, cancel, journal, None,
                ))
            },
        ),
    }
}

/// Opens no prompt and never starts anything.
struct Helper(Arc<StandIns>);

impl Starter for Helper {
    fn availability(&self) -> Result<(), Unavailable> {
        if self.0.has_helper() {
            Ok(())
        } else {
            Err(Unavailable::NoPrompt)
        }
    }

    fn start(&self, _argument: &str) -> Result<Channel, NoStart> {
        self.availability().map_err(NoStart::Unavailable)?;
        Err(NoStart::Declined)
    }
}

/// Nothing is trimmed.
fn clean() -> Clean {
    Box::new(|_, _| {
        vec![CleanupStepDto {
            volume: "Demo".to_owned(),
            status: CleanupStatus::Unsupported,
            detail: "a demo trims nothing".to_owned(),
        }]
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use knockknock_engine::shredder::cancel::CancellationToken;
    use knockknock_engine::shredder::journal::JournalStore;
    use knockknock_engine::shredder::types::DeletionPolicy;

    use super::super::Reporter;
    use super::*;
    use crate::core::scan::protection;
    use crate::core::test_dir::temp_dir;

    /// The last guard, behind the review.
    #[test]
    fn the_engine_of_a_folder_refuses_what_is_outside_it() {
        let temp = temp_dir();
        #[cfg(unix)]
        let root = temp.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = temp.path().to_path_buf();
        let demo = root.join("demo");
        fs::create_dir_all(demo.join("files")).unwrap();
        fs::write(root.join("outside.txt"), "content").unwrap();
        fs::write(demo.join("files").join("inside.txt"), "content").unwrap();
        let stand_ins = Arc::new(StandIns::new(&demo, Vec::new(), Vec::new()).unwrap());
        let paths: [PathBuf; 4] = [
            demo.join("files").join("inside.txt"),
            root.join("outside.txt"),
            demo.join("files").join("..").join("..").join("outside.txt"),
            demo.clone(),
        ];
        let roots = paths
            .iter()
            .enumerate()
            .map(|(i, path)| ExecuteRootRequest {
                target_id: i.to_string(),
                path: path.to_string_lossy().into_owned(),
                kind: TargetKind::File,
            })
            .collect();
        let (events, _received) = std::sync::mpsc::channel();
        let dir = DataDir::new(root.join("data"));

        let batch = engine(&stand_ins)(
            ExecuteRootsRequest { roots },
            DeletionPolicy::default(),
            &protection(&dir).unwrap(),
            Arc::new(Reporter::new(events)),
            &CancellationToken::new(),
            &JournalStore::at(demo.join("journal.json")),
            None,
        );

        assert!(!paths[0].exists());
        assert_eq!(fs::read_to_string(&paths[1]).unwrap(), "content");
        assert!(demo.join("files").is_dir());
        let mut failed: Vec<&str> = batch
            .roots
            .iter()
            .filter(|root| root.status == RootStatus::Failed)
            .map(|root| root.target_id.as_str())
            .collect();
        failed.sort_unstable();
        assert_eq!(failed, ["1", "2", "3"]);
    }
}
