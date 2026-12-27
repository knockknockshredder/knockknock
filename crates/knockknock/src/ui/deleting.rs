//! A real run on screen until the full progress and report: that it goes on,
//! how to stop it, and the end result of each item in words.

use std::ops::Range;
use std::sync::mpsc::{Receiver, TryRecvError};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    div, prelude::*, px, uniform_list, Context, Entity, FontWeight, IntoElement, Role,
    SharedString, Subscription, UniformListScrollHandle, Window,
};

use super::app::Shredder;
use super::format;
use super::modal::Modal;
use super::model::{reason_text, recoverable_text, trash_name, Scans};
use super::pin_entry::{PinEntry, Submitted};
use super::progress::{Counts as FileCounts, DoneState, RunProgress};
use super::theme;
use super::work::POLL;
use crate::core::pin::{CheckError, Pin};
use crate::core::review::Counts;
use crate::core::run::{
    Cleanup, CleanupStatus, End, Finished, ListUpdate, RootResultDto, RootStatus, RunEvent, Runner,
    StartError, Step, Stopped,
};
use crate::core::scan::EntryName;

const ROW: f32 = 30.;

pub struct Deletion {
    runner: Runner,
    /// What the review held.
    total: Counts,
    pub started: bool,
    /// Files with a final result.
    done: u64,
    /// The results of items so far.
    items: Vec<RootResultDto>,
    /// Per-item run progress fed by events.
    pub progress: RunProgress,
    /// A Stop was accepted.
    pub stopping: bool,
    /// Asked for when the run started with a PIN.
    pub stop_pin: Option<Entity<PinEntry>>,
    pub(super) stop_note: Option<SharedString>,
    /// The end, as lines of text. `None` while the run goes on.
    pub report: Option<Vec<SharedString>>,
    stopped: bool,
    scroll: UniformListScrollHandle,
    _subscription: Option<Subscription>,
}

impl Deletion {
    pub fn new(runner: Runner, total: Counts, progress: RunProgress) -> Self {
        Self {
            runner,
            total,
            started: false,
            done: 0,
            items: Vec::new(),
            progress,
            stopping: false,
            stop_pin: None,
            stop_note: None,
            report: None,
            stopped: false,
            scroll: UniformListScrollHandle::new(),
            _subscription: None,
        }
    }

    pub fn running(&self) -> bool {
        self.report.is_none()
    }

    fn heading(&self) -> &'static str {
        match (&self.report, self.stopping, self.stopped) {
            (None, true, _) => "Stopping",
            (None, ..) => "Deleting",
            (Some(_), _, true) => "Stopped",
            (Some(_), ..) => "Finished",
        }
    }

    fn progress(&self) -> String {
        let total = &self.total;
        let parts = [
            (total.files, "file"),
            (total.folders, "folder"),
            (total.profiles, "browser profile"),
            (total.trash, "entry"),
        ];
        let parts: Vec<String> = parts
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|&(n, noun)| match noun {
                "entry" => format!(
                    "{} {} {}",
                    format::count(n as u64),
                    trash_name(),
                    if n == 1 { "entry" } else { "entries" }
                ),
                noun => format::plural(n as u64, noun),
            })
            .collect();
        format!(
            "{} processed. Chosen: {}",
            format::files(self.done),
            parts.join(", ")
        )
    }
}

pub fn status_text(status: RootStatus) -> &'static str {
    match status {
        RootStatus::Overwritten => "Overwritten",
        RootStatus::MayBeRecoverable => "May be recoverable",
        RootStatus::NotStarted => "Not started",
        RootStatus::Failed => "Not deleted",
    }
}

/// The word for one step the engine reports.
pub fn step_label(step: Step) -> &'static str {
    match step {
        Step::Overwriting { .. } => "Overwriting",
        Step::Checking { .. } => "Checking",
        Step::Renaming => "Renaming",
        Step::Removing => "Removing",
    }
}

/// The end-state label for one item, including partly-done stopped/failed folders.
pub fn done_label(state: DoneState, counts: FileCounts) -> String {
    match state {
        DoneState::Unknown => "Unknown".into(),
        DoneState::Overwritten => headline(
            RootStatus::Overwritten,
            counts.overwritten,
            counts.may_be_recoverable,
            counts.not_deleted,
            counts.not_started,
            0,
        ),
        DoneState::MayBeRecoverable => headline(
            RootStatus::MayBeRecoverable,
            counts.overwritten,
            counts.may_be_recoverable,
            counts.not_deleted,
            counts.not_started,
            0,
        ),
        DoneState::NotDeleted => headline(
            RootStatus::Failed,
            counts.overwritten,
            counts.may_be_recoverable,
            counts.not_deleted,
            counts.not_started,
            0,
        ),
        DoneState::NotStarted => headline(
            RootStatus::NotStarted,
            counts.overwritten,
            counts.may_be_recoverable,
            counts.not_deleted,
            counts.not_started,
            0,
        ),
    }
}

/// The status in words, the path, and why.
fn result_line(result: &RootResultDto, name: &str) -> SharedString {
    let why = match result.failures.first() {
        Some(failure) => {
            let changed = if failure.content_overwritten {
                ", content already changed"
            } else {
                ""
            };
            format!(" ({}{changed})", reason_text(failure.reason))
        }
        None => match result.recoverable_reasons.first() {
            Some(found) => format!(" ({})", recoverable_text(found.reason)),
            None => String::new(),
        },
    };
    let status = headline(
        result.status,
        result.files_overwritten,
        result.files_may_be_recoverable,
        result.files_failed,
        result.files_not_started,
        result.directories_removed + result.links_removed,
    );
    // The reason comes first: a long path is cut off at its end.
    format!("{status}{why}: {name}").into()
}

/// The status of one item. A stopped or failed folder that already lost
/// something says so, with its file counts.
fn headline(
    status: RootStatus,
    overwritten: u64,
    recoverable: u64,
    failed: u64,
    not_started: u64,
    other_removed: u64,
) -> String {
    let unfinished = matches!(status, RootStatus::NotStarted | RootStatus::Failed);
    if !unfinished || overwritten + recoverable + other_removed == 0 {
        return status_text(status).into();
    }
    let counts: Vec<String> = [
        (overwritten, "overwritten"),
        (recoverable, "may be recoverable"),
        (failed, "not deleted"),
        (not_started, "not started"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{} {what}", format::count(n)))
    .collect();
    if counts.is_empty() {
        return "Partly deleted".into();
    }
    format!("Partly deleted ({})", counts.join(", "))
}

fn report(finished: &Finished) -> Vec<SharedString> {
    let mut lines: Vec<SharedString> = Vec::new();
    let items = match &finished.end {
        End::Reported { items, .. } => items,
        End::Broke { items, unknown, .. } => {
            for item in unknown {
                lines.push(format!("Unknown: {}", item.path).into());
            }
            items
        }
    };
    for result in items {
        // The Trash is told entry by entry below.
        if !result.requested_path.is_empty() {
            lines.push(result_line(result, &result.requested_path));
        }
    }
    for entry in &finished.trash {
        let name = match &entry.name {
            Some(EntryName::Original(name) | EntryName::InBin(name)) => {
                name.to_string_lossy().into_owned()
            }
            None => entry.result.requested_path.clone(),
        };
        lines.push(result_line(&entry.result, &name));
    }
    for left in &finished.left_out {
        if let crate::core::vault::Item::Path { path, .. } = &left.item {
            lines.push(format!("Kept: {path} (no longer in the presets)").into());
        }
    }
    match &finished.cleanup {
        Cleanup::NotRequested => {}
        Cleanup::Stopped => lines.push("Free space not cleaned: stopped".into()),
        Cleanup::NoDrive => lines.push("Free space: no drive to clean".into()),
        Cleanup::Broke => lines.push("Free space cleanup broke off".into()),
        Cleanup::Steps(steps) => lines.extend(steps.iter().map(|step| {
            let status = match step.status {
                CleanupStatus::Done => "cleaned",
                CleanupStatus::NotChecked => "not checked",
                CleanupStatus::Declined => "declined",
                CleanupStatus::Unsupported => "not supported",
                CleanupStatus::Failed => "failed",
                CleanupStatus::NotStarted => "not started",
            };
            format!("Free space on {}: {status}", step.volume).into()
        })),
    }
    if matches!(finished.list, ListUpdate::NotSaved(_) | ListUpdate::Broke) {
        lines.push("The saved list was not updated. Deleted items may still be listed".into());
    }
    lines
}

impl Shredder {
    pub(super) fn deleting(&self) -> bool {
        self.deletion.as_ref().is_some_and(Deletion::running)
    }

    /// The run to draw. While its dialog is open the core has not taken the
    /// start yet, so the page claims nothing.
    pub(super) fn shown_deletion(&self) -> Option<&Deletion> {
        let asking = matches!(self.modal, Some(Modal::Confirm(_)));
        self.deletion.as_ref().filter(|_| !asking)
    }

    /// Takes over the events of the run until the core returns.
    pub(super) fn watch_run(
        &mut self,
        events: Receiver<RunEvent>,
        returned: Receiver<Result<(), StartError>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            let going = this.update_in(cx, |this, window, cx| {
                this.take_run_events(&events, &returned, window, cx)
            });
            if !matches!(going, Ok(true)) {
                return;
            }
        })
        .detach();
    }

    /// `false` once there is nothing more to wait for.
    fn take_run_events(
        &mut self,
        events: &Receiver<RunEvent>,
        returned: &Receiver<Result<(), StartError>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Read first: what was sent before the answer is then all there.
        let answer = match returned.try_recv() {
            Err(TryRecvError::Empty) => None,
            answer => Some(answer),
        };
        for event in events.try_iter() {
            let mut started = false;
            {
                let Some(deletion) = &mut self.deletion else {
                    return false;
                };
                deletion.progress.apply(&event);
                match &event {
                    RunEvent::Started { .. } => {
                        deletion.started = true;
                        started = true;
                    }
                    RunEvent::File { .. } => deletion.done += 1,
                    RunEvent::Item(result) => deletion.items.push((**result).clone()),
                    RunEvent::Stopping => deletion.stopping = true,
                    RunEvent::Finished(_)
                    | RunEvent::Step { .. }
                    | RunEvent::Progress { .. }
                    | RunEvent::Warning { .. }
                    | RunEvent::CleaningUp => {}
                }
            }
            self.log.apply(&event);
            if started {
                // The dialog has done its part.
                self.close_modal(window, cx);
                self.follow_deletion = true;
                self.followed_item = None;
            }
            if let RunEvent::Finished(finished) = event {
                self.finish_deletion(*finished, cx);
            } else {
                cx.notify();
            }
        }
        if self.deleting() {
            self.follow_real_run();
        }
        match answer {
            None => true,
            Some(Ok(Err(error))) => {
                self.refused(error, window, cx);
                false
            }
            // The core returned without an end, or its thread broke off.
            Some(_) => {
                if self.deleting() {
                    if let Some(deletion) = &mut self.deletion {
                        deletion.report = Some(vec![
                            "The run broke off. What happened to the items is unknown".into(),
                        ]);
                    }
                    // Also when it broke off before the start was told.
                    self.close_modal(window, cx);
                    // Keep selection stable until the report is closed.
                    self.scans = Scans::default();
                    cx.notify();
                }
                false
            }
        }
    }

    fn finish_deletion(&mut self, finished: Finished, cx: &mut Context<Self>) {
        let clean = !finished.stopped
            && matches!(finished.end, End::Reported { .. })
            && finished.totals.is_some_and(|t| {
                t.files.not_deleted == 0
                    && t.files.may_be_recoverable == 0
                    && t.files.not_started == 0
            });
        let lines = report(&finished);
        if let Some(deletion) = &mut self.deletion {
            deletion.stopped = finished.stopped;
            deletion.stop_pin = None;
            deletion.report = Some(lines);
        }
        let auto_clear = self.session.as_ref().is_some_and(|s| {
            crate::core::settings::SettingsStore::load(s.dir.clone())
                .settings()
                .auto_clear_log
        });
        if auto_clear && clean {
            self.log.clear();
        }
        // Keep selection stable until the report is closed.
        self.scans = Scans::default();
        cx.notify();
    }

    /// Asks the core to stop. It says whether it wants the PIN.
    pub(super) fn stop_deletion(
        &mut self,
        pin: Option<Pin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(deletion) = &self.deletion else {
            return;
        };
        let runner = deletion.runner.clone();
        // Checking a PIN is slow.
        let asked = cx.background_spawn(async move { runner.stop(pin) });
        cx.spawn_in(window, async move |this, cx| {
            let answer = asked.await;
            this.update_in(cx, |this, window, cx| {
                this.stop_answered(answer, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn stop_answered(
        &mut self,
        answer: Result<Stopped, CheckError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pins) = self.session.as_ref().map(|session| session.pins.clone()) else {
            return;
        };
        let Some(deletion) = &mut self.deletion else {
            return;
        };
        if let Some(field) = &deletion.stop_pin {
            field.update(cx, |field, cx| field.set_checking(false, cx));
        }
        match answer {
            Ok(Stopped::Requested) => {
                deletion.stopping = true;
                deletion.stop_pin = None;
                deletion.stop_note = None;
            }
            // The run had not claimed its place yet, or has ended.
            Ok(Stopped::NothingRunning) => {
                deletion.stop_note = Some("Nothing to stop yet. Try again".into());
            }
            Ok(Stopped::AlreadyFinished) => {}
            Err(CheckError::PinRequired) => {
                let field = cx.new(|cx| PinEntry::new("PIN to stop", pins, window, cx));
                field.update(cx, |field, cx| {
                    field.watch_wait(cx);
                    field.focus(window, cx);
                });
                deletion._subscription = Some(cx.subscribe_in(
                    &field,
                    window,
                    |this, _, _: &Submitted, window, cx| this.press_stop(window, cx),
                ));
                deletion.stop_pin = Some(field);
            }
            Err(CheckError::Wrong(after)) => {
                if let Some(field) = &deletion.stop_pin {
                    field.update(cx, |field, cx| {
                        field.wrong(after, cx);
                        field.watch_wait(cx);
                    });
                }
            }
            Err(CheckError::Waiting(wait)) => {
                if let Some(field) = &deletion.stop_pin {
                    field.update(cx, |field, cx| field.wait_for(wait, cx));
                }
            }
            Err(_) => deletion.stop_note = Some("Couldn't check the PIN".into()),
        }
        cx.notify();
    }

    /// The Stop button, and Enter in its PIN field.
    pub(super) fn press_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self
            .deletion
            .as_ref()
            .and_then(|deletion| deletion.stop_pin.clone());
        let pin = match field {
            None => None,
            Some(field) => {
                let ready = field.read(cx).is_complete(cx) && !field.read(cx).is_waiting();
                let pin = ready.then(|| {
                    field.update(cx, |field, cx| {
                        let pin = field.take(window, cx);
                        field.set_checking(pin.is_some(), cx);
                        pin
                    })
                });
                match pin.flatten() {
                    Some(pin) => Some(pin),
                    None => {
                        field.update(cx, |field, cx| field.focus(window, cx));
                        return;
                    }
                }
            }
        };
        self.stop_deletion(pin, window, cx);
    }

    /// Leaves the result of a finished run.
    pub(super) fn close_report(&mut self, cx: &mut Context<Self>) {
        if !self.deleting() {
            self.deletion = None;
            self.reload(cx);
        }
    }

    pub(super) fn render_stop_line(&self, deletion: &Deletion) -> impl IntoElement {
        let has_pin = deletion.stop_pin.is_some();
        let has_note = deletion.stop_note.is_some();
        div()
            .flex_none()
            .when(has_pin || has_note, |this| this.px(px(28.)))
            .children(
                deletion
                    .stop_pin
                    .clone()
                    .map(|field| div().mt(px(12.)).max_w(px(320.)).child(field)),
            )
            .children(
                deletion
                    .stop_note
                    .clone()
                    .map(|note| div().mt(px(6.)).text_color(theme::ERROR).child(note)),
            )
    }

    pub(super) fn render_deletion(
        &self,
        deletion: &Deletion,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let heading = deletion.heading();
        let count = match &deletion.report {
            Some(lines) => lines.len(),
            None => deletion.items.len(),
        };
        let progress: SharedString = deletion.progress().into();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(28.))
            .pt(px(24.))
            .child(
                div()
                    .id("run-heading")
                    .role(Role::Status)
                    .aria_label(heading)
                    .test_support()
                    .flex_none()
                    .text_size(px(46.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .child(div().flex_none().text_color(theme::MUTED).child(progress))
            .child(
                div()
                    .id("run-results")
                    .role(Role::List)
                    .aria_label("Results")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mt(px(16.))
                    .child(
                        uniform_list(
                            "results",
                            count,
                            cx.processor(|this, range: Range<usize>, _, _| {
                                range.filter_map(|n| this.result_row(n)).collect()
                            }),
                        )
                        .track_scroll(&deletion.scroll)
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&deletion.scroll)),
            )
    }

    fn result_row(&self, n: usize) -> Option<gpui_kit::AnyElement> {
        let deletion = self.deletion.as_ref()?;
        let text = match &deletion.report {
            Some(lines) => lines.get(n)?.clone(),
            None => {
                let result = deletion.items.get(n)?;
                result_line(result, &result.requested_path)
            }
        };
        let full = text.clone();
        Some(
            div()
                .id(("result", n))
                .role(Role::ListItem)
                .aria_label(text.clone())
                .h(px(ROW))
                .w_full()
                .flex()
                .items_center()
                .child(div().min_w_0().truncate().child(text))
                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A stopped or failed folder can have lost files; its status alone says
    // "Not started" or "Not deleted".
    #[test]
    fn a_folder_that_lost_files_is_never_called_untouched() {
        let done = |status, overwritten, recoverable, failed, not_started| {
            headline(status, overwritten, recoverable, failed, not_started, 0)
        };
        assert_eq!(
            done(RootStatus::NotStarted, 49, 0, 0, 71),
            "Partly deleted (49 overwritten, 71 not started)"
        );
        assert_eq!(
            done(RootStatus::Failed, 1, 2, 3, 0),
            "Partly deleted (1 overwritten, 2 may be recoverable, 3 not deleted)"
        );
        assert_eq!(done(RootStatus::NotStarted, 0, 0, 0, 120), "Not started");
        assert_eq!(done(RootStatus::Failed, 0, 0, 1, 0), "Not deleted");
        assert_eq!(done(RootStatus::Overwritten, 5, 0, 0, 0), "Overwritten");
        // Only empty folders or links went.
        assert_eq!(
            headline(RootStatus::NotStarted, 0, 0, 0, 4, 2),
            "Partly deleted (4 not started)"
        );
    }

    #[test]
    fn done_label_maps_states() {
        use super::super::progress::{Counts as FileCounts, DoneState};
        assert_eq!(
            done_label(DoneState::Overwritten, FileCounts::default()),
            "Overwritten"
        );
        assert_eq!(
            done_label(DoneState::MayBeRecoverable, FileCounts::default()),
            "May be recoverable"
        );
        assert_eq!(
            done_label(DoneState::NotDeleted, FileCounts::default()),
            "Not deleted"
        );
        assert_eq!(
            done_label(DoneState::NotStarted, FileCounts::default()),
            "Not started"
        );
        assert_eq!(
            done_label(DoneState::Unknown, FileCounts::default()),
            "Unknown"
        );
        assert_eq!(
            done_label(
                DoneState::NotStarted,
                FileCounts {
                    overwritten: 2,
                    may_be_recoverable: 0,
                    not_deleted: 0,
                    not_started: 3
                }
            ),
            "Partly deleted (2 overwritten, 3 not started)"
        );
    }

    #[test]
    fn step_label_maps_steps() {
        use crate::core::run::Step;
        assert_eq!(step_label(Step::Overwriting { size: 1 }), "Overwriting");
        assert_eq!(
            step_label(Step::Checking {
                size: 1,
                sample: false
            }),
            "Checking"
        );
        assert_eq!(step_label(Step::Renaming), "Renaming");
        assert_eq!(step_label(Step::Removing), "Removing");
    }
}
