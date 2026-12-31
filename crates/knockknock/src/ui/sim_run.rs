//! A made-up run for the self-check: it moves the map, the list and the log as
//! a deletion would and touches no file. Only built with the `driver` feature.

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{Context, Window};

use super::app::Shredder;
use super::deleting::Deletion;
use super::format;
use super::list::Tab;
use crate::core::review::Counts;
use crate::core::run::{
    Cleanup, End, FileOutcome, Finished, ListUpdate, RootResultDto, RootStatus, RunEvent, Step,
    TargetKind, WriteCheckOutcome,
};

/// Seconds the made-up run takes, as in the design's prototype.
const RUN_SECONDS: f64 = 7.;
/// How often the background thread hands a batch to the interface.
const BATCH_MS: u64 = 16;

struct SimItem {
    path: Option<PathBuf>,
    files: u64,
    requested_path: String,
    kind: TargetKind,
}

impl Shredder {
    /// Starts a made-up run that goes through the real event path and touches
    /// no file.
    pub(super) fn start_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if (self.selection.files == 0 && !self.selection.clipboard) || self.running() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let runner = session.runner.clone();
        let (items, total) = self.sim_plan();
        let progress = self.progress_from_selection();

        if self.filter.tab == Tab::CheckFirst {
            self.filter.tab = Tab::All;
            self.rebuild_rows(cx);
        }
        self.hovered = None;
        self.hovered_panel = None;
        self.follow_deletion = true;
        self.followed_item = None;
        self.log.say(format!(
            "Simulating {}",
            format::files(self.selection.files)
        ));
        self.log.start_run();

        let (events, received) = channel::<RunEvent>();
        let (answer, returned) = channel();
        std::thread::spawn(move || {
            send_made_up_run(items, total, events, answer);
        });
        self.deletion = Some(Deletion::new(runner, progress));
        self.watch_run(received, returned, window, cx);
        cx.notify();
    }

    fn sim_plan(&self) -> (Vec<SimItem>, Counts) {
        let mut counts = Counts::default();
        let mut items = Vec::with_capacity(self.selection.entries.len());
        for entry in &self.selection.entries {
            match entry.kind {
                super::model::Kind::Folder => counts.folders += 1,
                super::model::Kind::File => counts.files += 1,
                super::model::Kind::Profile(_) => counts.profiles += 1,
                super::model::Kind::Bin => counts.trash += 1,
                // Its end comes with the start, as in a real run.
                super::model::Kind::Clipboard => {
                    counts.clipboard = true;
                    continue;
                }
            }
            let item = &self.presets[entry.preset].items[entry.item];
            let (path, requested_path) = match item {
                crate::core::vault::Item::Path { path, .. } => {
                    (Some(PathBuf::from(path)), path.clone())
                }
                crate::core::vault::Item::BrowserProfile { profile_path, .. } => {
                    (Some(PathBuf::from(profile_path)), profile_path.clone())
                }
                crate::core::vault::Item::RecycleBin | crate::core::vault::Item::Clipboard => {
                    (None, String::new())
                }
            };
            let kind = match entry.kind {
                super::model::Kind::File => TargetKind::File,
                super::model::Kind::Folder
                | super::model::Kind::Profile(_)
                | super::model::Kind::Bin
                | super::model::Kind::Clipboard => TargetKind::Directory,
            };
            items.push(SimItem {
                path,
                files: entry.files,
                requested_path,
                kind,
            });
        }
        (items, counts)
    }
}

/// Sends the made-up run on a background thread. Built outside the interface
/// thread and never touches a file.
fn send_made_up_run(
    items: Vec<SimItem>,
    counts: Counts,
    events: std::sync::mpsc::Sender<RunEvent>,
    returned: std::sync::mpsc::Sender<Result<(), crate::core::run::StartError>>,
) {
    let total_files: u64 = items.iter().map(|item| item.files).sum();
    let batches = ((RUN_SECONDS * 1000.0) / BATCH_MS as f64).round().max(1.0) as u64;
    let per_batch = total_files.max(1).div_ceil(batches);

    let _ = events.send(RunEvent::Started {
        files: counts.files,
        folders: counts.folders,
        profiles: counts.profiles,
        trash: counts.trash,
        clipboard: counts.clipboard,
    });

    let mut sent_in_batch: u64 = 0;
    let mut item_results: Vec<RootResultDto> = Vec::with_capacity(items.len());
    for (item_index, item) in items.iter().enumerate() {
        let mut overwritten = 0u64;
        let base = item
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("<trash>"));
        for n in 0..item.files {
            let path: Arc<std::path::Path> = if item.kind == TargetKind::File {
                Arc::from(base.as_path())
            } else {
                Arc::from(base.join(format!("file-{}", n + 1)).as_path())
            };
            let size = 1;
            let _ = events.send(RunEvent::Step {
                path: path.clone(),
                step: Step::Overwriting { size },
            });
            let _ = events.send(RunEvent::Progress {
                path: path.clone(),
                pass: 1,
                passes: 1,
                done: size,
                total: size,
            });
            let _ = events.send(RunEvent::Step {
                path: path.clone(),
                step: Step::Checking {
                    size,
                    sample: false,
                },
            });
            let _ = events.send(RunEvent::Step {
                path: path.clone(),
                step: Step::Renaming,
            });
            let _ = events.send(RunEvent::Step {
                path: path.clone(),
                step: Step::Removing,
            });
            let _ = events.send(RunEvent::File {
                path,
                outcome: FileOutcome::Overwritten,
                recoverable: None,
                failure: None,
            });
            overwritten += 1;
            sent_in_batch += 1;
            if sent_in_batch >= per_batch {
                std::thread::sleep(Duration::from_millis(BATCH_MS));
                sent_in_batch = 0;
            }
        }
        let result = RootResultDto {
            target_id: format!("sim-{item_index}"),
            requested_path: item.requested_path.clone(),
            kind: item.kind,
            status: if item.files == 0 || overwritten == item.files {
                RootStatus::Overwritten
            } else {
                RootStatus::Failed
            },
            root_removed: true,
            files_overwritten: overwritten,
            files_may_be_recoverable: 0,
            files_failed: 0,
            files_not_started: item.files.saturating_sub(overwritten),
            directories_removed: 0,
            links_removed: 0,
            bytes_overwritten: 0,
            write_check: WriteCheckOutcome::NotRun,
            recoverable_reasons: Vec::new(),
            failures: Vec::new(),
            on_ssd: false,
        };
        let _ = events.send(RunEvent::Item(Box::new(result.clone())));
        item_results.push(result);
    }

    let _ = events.send(RunEvent::Finished(Box::new(Finished {
        end: End::Reported {
            run_ids: Vec::new(),
            items: item_results,
        },
        stopped: false,
        left_out: Vec::new(),
        trash: Vec::new(),
        cleanup: Cleanup::NotRequested,
        list: ListUpdate::Unchanged,
        totals: None,
        retry: None,
    })));
    let _ = returned.send(Ok(()));
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::TestAppContext;

    use crate::core::test_dir::temp_dir;
    use crate::core::vault::PathKind;
    use crate::ui::edit::tests::{empty_computer, file, open, path_item, preset, session};
    use crate::ui::work::POLL;

    #[gpui_kit::test]
    async fn made_up_run_reports_all_overwritten_and_touches_no_files(cx: &mut TestAppContext) {
        let temp = temp_dir();
        let a = file(temp.path(), "a.txt");
        let b = file(temp.path(), "b.txt");
        let a_before = std::fs::read(&a).unwrap();
        let b_before = std::fs::read(&b).unwrap();

        let sess = session(temp.path(), empty_computer(temp.path()));
        preset(
            &sess,
            "Files",
            vec![path_item(&a, PathKind::File), path_item(&b, PathKind::File)],
        );
        let app = open(sess, cx).await;

        for _ in 0..400 {
            cx.executor().advance_clock(POLL);
            cx.run_until_parked();
            if app.read(cx, |view| {
                !view.presets.is_empty() && view.counting.is_none()
            }) {
                break;
            }
        }

        app.update(cx, |view, window, cx| {
            if view.selected.is_empty() && !view.presets.is_empty() {
                view.selected = vec![0];
            }
            view.reselect(cx);
            view.start_run(window, cx);
        });

        for _ in 0..1200 {
            cx.executor().advance_clock(POLL);
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
            if !app.read(cx, |view| view.deleting()) {
                break;
            }
        }

        let (heading, lines, notes) = app.read(cx, |view| {
            let report = view
                .deletion
                .as_ref()
                .and_then(|deletion| deletion.report.as_ref())
                .expect("report");
            let lines: Vec<String> = report
                .lines
                .iter()
                .map(|line| format!("{} {:?} {}", line.name, line.group, line.note))
                .collect();
            let notes: Vec<String> = report.notes.iter().map(|n| n.to_string()).collect();
            (report.heading.clone(), lines, notes)
        });
        let text = format!("{heading}\n{}\n{}", lines.join("\n"), notes.join("\n"));
        assert!(text.contains("Overwritten"), "{text}");
        assert!(!text.contains("Not deleted"), "{text}");
        assert_eq!(std::fs::read(&a).unwrap(), a_before);
        assert_eq!(std::fs::read(&b).unwrap(), b_before);
    }
}
