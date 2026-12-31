//! A real run on screen until the full progress and report: that it goes on,
//! how to stop it, and the end result of each item in words.

#[cfg(test)]
mod window_tests;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use gpui_kit::{div, prelude::*, px, Context, Entity, IntoElement, SharedString, Task, Window};

use super::app::Shredder;
use super::elevate::Offer;
use super::modal::Modal;
use super::pin_entry::{PinEntry, Submitted};
use super::progress::{Counts as FileCounts, DoneState, RunProgress};
use super::report::Report;
use super::shell::tray::empty_clipboard;
use super::stop_dialog::StopDialog;
use super::theme;
use super::work::POLL;
use crate::core::pin::{CheckError, Pin};
use crate::core::review::Retry;
use crate::core::run::{
    End, Finished, ListUpdate, RootStatus, RunEvent, Runner, StartError, Step, Stopped,
};

pub struct Deletion {
    pub(super) runner: Runner,
    pub started: bool,
    /// Per-item run progress fed by events.
    pub progress: RunProgress,
    /// A Stop was accepted.
    pub stopping: bool,
    /// The core has not yet said whether this Stop needs the PIN.
    stop_asked: bool,
    pub(super) stop_note: Option<SharedString>,
    /// Whether the clipboard of this run was emptied; None when it has none.
    pub(super) clipboard: Option<bool>,
    /// Why the run went on without administrator rights, if it did.
    pub(super) admin_rights_note: Option<SharedString>,
    /// The end report. None while the run goes on.
    pub report: Option<Report>,
    /// What was not deleted, for a new review.
    pub(super) retry: Option<Retry>,
    /// The restart as administrator, if it is offered.
    pub(super) admin: Offer,
    /// Asks about FileVault for the report. Goes with this deletion, so that a
    /// late answer never reaches another one.
    _file_vault: Option<Task<()>>,
    /// The tab selected in the report view.
    pub tab: Option<super::report::Group>,
    /// Indexes of `report.lines` shown for the selected tab and query.
    pub report_rows: Vec<usize>,
}

impl Deletion {
    /// None after Stop: the user ended that run on purpose.
    pub fn to_try_again(&self) -> Option<&Retry> {
        let report = self.report.as_ref()?;
        self.retry.as_ref().filter(|_| !report.stopped)
    }

    pub fn new(runner: Runner, progress: RunProgress) -> Self {
        Self {
            runner,
            started: false,
            progress,
            stopping: false,
            stop_asked: false,
            stop_note: None,
            clipboard: None,
            admin_rights_note: None,
            report: None,
            retry: None,
            admin: Offer::default(),
            _file_vault: None,
            tab: None,
            report_rows: Vec::new(),
        }
    }

    pub fn running(&self) -> bool {
        self.report.is_none()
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
        DoneState::Cleared => "Cleared".into(),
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
    .map(|(n, what)| format!("{} {what}", super::format::count(n)))
    .collect();
    if counts.is_empty() {
        return "Partly deleted".into();
    }
    format!("Partly deleted ({})", counts.join(", "))
}

impl Shredder {
    pub(super) fn deleting(&self) -> bool {
        self.deletion.as_ref().is_some_and(Deletion::running)
    }

    /// The run to draw. While its dialog is open the core has not taken the
    /// start yet, so the page claims nothing. A finished report stays visible.
    pub(super) fn shown_deletion(&self) -> Option<&Deletion> {
        let asking = matches!(self.modal, Some(Modal::Confirm(_)));
        self.deletion
            .as_ref()
            .filter(|deletion| !(asking && deletion.running()))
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
            let mut clear = false;
            {
                let Some(deletion) = &mut self.deletion else {
                    return false;
                };
                deletion.progress.apply(&event);
                match &event {
                    RunEvent::Started { clipboard, .. } => {
                        deletion.started = true;
                        started = true;
                        // The core has taken the start, so a later Stop does
                        // not bring the content back.
                        clear = *clipboard;
                    }
                    RunEvent::Stopping => deletion.stopping = true,
                    RunEvent::WithoutAdminRights(reason) => {
                        deletion.admin_rights_note =
                            Some(super::report::admin_rights_reason(reason).into());
                    }
                    RunEvent::Finished(_)
                    | RunEvent::File { .. }
                    | RunEvent::Item(_)
                    | RunEvent::Step { .. }
                    | RunEvent::Progress { .. }
                    | RunEvent::Warning { .. }
                    | RunEvent::WaitingForPermission
                    | RunEvent::AdminRightsGiven
                    | RunEvent::DeletedWithAdminRights { .. }
                    | RunEvent::CleaningUp => {}
                }
            }
            self.log.apply(&event);
            if clear {
                self.clear_clipboard_of_run(cx);
            }
            if started {
                // The dialog has done its part.
                self.close_modal(window, cx);
                self.follow_deletion = true;
                self.followed_item = None;
            }
            if let RunEvent::Finished(finished) = event {
                self.finish_deletion(*finished, window, cx);
                // Always the last event. The answer comes a moment later, when
                // a new deletion may be on that it would end by mistake.
                return false;
            }
            cx.notify();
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
                    // The confirmation is still open when it broke off before
                    // the start was told.
                    if matches!(self.modal, Some(Modal::Stop(_) | Modal::Confirm(_))) {
                        self.close_modal(window, cx);
                    }
                    let clipboard = self.deletion.as_ref().and_then(|d| d.clipboard);
                    self.show_report(Report::broke_off(clipboard), window, cx);
                }
                false
            }
        }
    }

    fn clear_clipboard_of_run(&mut self, cx: &mut Context<Self>) {
        let cleared = self.empty_clipboard_of_run(cx);
        if let Some(deletion) = &mut self.deletion {
            deletion.clipboard = Some(cleared);
            deletion.progress.clipboard_done(cleared);
        }
    }

    fn empty_clipboard_of_run(&self, cx: &mut Context<Self>) -> bool {
        // A demo must not empty the user's clipboard; its stand-in is done.
        #[cfg(all(feature = "driver", not(test)))]
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.computer.is_stand_in())
        {
            return true;
        }
        empty_clipboard(cx)
    }

    pub(super) fn finish_deletion(
        &mut self,
        finished: Finished,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clipboard = self.deletion.as_ref().and_then(|d| d.clipboard);
        let admin_rights_note = self
            .deletion
            .as_ref()
            .and_then(|d| d.admin_rights_note.clone());
        let clean = !finished.stopped
            && clipboard != Some(false)
            && matches!(finished.end, End::Reported { .. })
            && finished.totals.is_some_and(|t| {
                t.files.not_deleted == 0
                    && t.files.may_be_recoverable == 0
                    && t.files.not_started == 0
            });
        let retry = finished.retry.clone();
        match finished.list {
            ListUpdate::NotSaved(_) => self.save_failed = true,
            // It wrote all presets, so also what an earlier save left.
            ListUpdate::Saved(_) => self.save_failed = false,
            ListUpdate::Unchanged | ListUpdate::Broke => {}
        }
        self.show_report(
            Report::new(&finished, clipboard).with_admin_rights_note(admin_rights_note),
            window,
            cx,
        );
        if let Some(deletion) = &mut self.deletion {
            deletion.retry = retry;
        }
        if matches!(self.modal, Some(Modal::Stop(_))) {
            self.close_modal(window, cx);
        }
        let auto_clear = self.session.as_ref().is_some_and(|s| {
            crate::core::settings::SettingsStore::load(s.dir.clone())
                .settings()
                .auto_clear_log
        });
        if auto_clear && clean {
            self.log.clear();
        }
        super::shell::notify::notify_end_if_background(&finished, clipboard, window, cx);
        self.ask_about_file_vault(&finished.end, cx);
        self.ask_about_admin(finished.end, cx);
        cx.notify();
    }

    /// Adds a line to the report on whether FileVault protects what may be
    /// recoverable. Not waited for: the report must not depend on it.
    fn ask_about_file_vault(&mut self, end: &End, cx: &mut Context<Self>) {
        let (End::Reported { items, .. } | End::Broke { items, .. }) = end;
        let recoverable: Vec<PathBuf> = items
            .iter()
            .filter(|item| item.files_may_be_recoverable > 0)
            .map(|item| PathBuf::from(&item.requested_path))
            .collect();
        let Some(session) = self.session.as_ref().filter(|_| !recoverable.is_empty()) else {
            return;
        };
        let computer = session.computer.clone();
        let asked = cx.background_spawn(async move { computer.file_vault(&recoverable) });
        let asking = cx.spawn(async move |this, cx| {
            let Some(on) = asked.await else { return };
            this.update(cx, |this, cx| {
                let deletion = this.deletion.as_mut();
                if let Some(report) = deletion.and_then(|deletion| deletion.report.as_mut()) {
                    report.say_file_vault(on);
                    cx.notify();
                }
            })
            .ok();
        });
        if let Some(deletion) = &mut self.deletion {
            deletion._file_vault = Some(asking);
        }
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

    fn stop_dialog_field(&self) -> Option<Entity<PinEntry>> {
        match &self.modal {
            Some(Modal::Stop(dialog)) => Some(dialog.field.clone()),
            _ => None,
        }
    }

    fn open_stop_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pins) = self.session.as_ref().map(|session| session.pins.clone()) else {
            return;
        };
        let field = cx.new(|cx| PinEntry::new("PIN to stop", pins, window, cx));
        field.update(cx, |field, cx| {
            field.watch_wait(cx);
        });
        let subscription = cx.subscribe_in(&field, window, |this, _, _: &Submitted, window, cx| {
            this.submit_stop_pin(window, cx)
        });
        let cancel_focus = cx.focus_handle().tab_stop(true);
        self.open_modal(
            Modal::Stop(StopDialog {
                field,
                note: None,
                cancel_focus,
                _subscription: subscription,
            }),
            window,
            cx,
        );
    }

    fn stop_answered(
        &mut self,
        answer: Result<Stopped, CheckError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(deletion) = &mut self.deletion else {
            return;
        };
        deletion.stop_asked = false;
        let running = deletion.running();
        match &answer {
            Ok(Stopped::Requested) => deletion.stopping = true,
            // The run had not claimed its place yet, or has ended.
            Ok(Stopped::NothingRunning) => {
                deletion.stop_note = Some("Nothing to stop yet. Try again".into());
            }
            Ok(Stopped::AlreadyFinished) | Err(_) => {}
        }
        let field = self.stop_dialog_field();
        if let Some(field) = &field {
            field.update(cx, |field, cx| {
                field.set_checking(false, cx);
                // A click on Stop took the focus.
                if answer.is_err() {
                    field.focus(window, cx);
                }
            });
        }
        match answer {
            Ok(_) => {
                if field.is_some() {
                    self.close_modal(window, cx);
                }
            }
            Err(CheckError::PinRequired) => {
                // The run may have ended while the core was asked.
                if field.is_none() && running {
                    self.open_stop_dialog(window, cx);
                }
            }
            Err(CheckError::Wrong(after)) => {
                if let Some(field) = field {
                    field.update(cx, |field, cx| {
                        field.wrong(after, cx);
                        field.watch_wait(cx);
                    });
                }
            }
            Err(CheckError::Waiting(wait)) => {
                if let Some(field) = field {
                    field.update(cx, |field, cx| field.wait_for(wait, cx));
                }
            }
            Err(_) => {
                let note = Some("Couldn't check the PIN".into());
                if let Some(Modal::Stop(dialog)) = &mut self.modal {
                    dialog.note = note;
                } else if let Some(deletion) = &mut self.deletion {
                    deletion.stop_note = note;
                }
            }
        }
        cx.notify();
    }

    /// The footer Stop button.
    pub(super) fn press_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // One question at a time, and a PIN being typed is kept.
        if self.stop_dialog_field().is_some() {
            return;
        }
        let Some(deletion) = &mut self.deletion else {
            return;
        };
        if deletion.stop_asked {
            return;
        }
        deletion.stop_asked = true;
        deletion.stop_note = None;
        self.stop_deletion(None, window, cx);
    }

    /// Stop or Enter in the stop dialog.
    pub(super) fn submit_stop_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.stop_dialog_field() else {
            return;
        };
        let ready = field.read(cx).is_complete(cx)
            && !field.read(cx).is_waiting()
            && !field.read(cx).is_checking();
        let pin = ready.then(|| {
            field.update(cx, |field, cx| {
                let pin = field.take(window, cx);
                field.set_checking(pin.is_some(), cx);
                pin
            })
        });
        match pin.flatten() {
            Some(pin) => {
                if let Some(Modal::Stop(dialog)) = &mut self.modal {
                    dialog.note = None;
                }
                self.stop_deletion(Some(pin), window, cx);
            }
            None => field.update(cx, |field, cx| field.focus(window, cx)),
        }
    }

    /// Leaves the result of a finished run.
    pub(super) fn close_report(&mut self, cx: &mut Context<Self>) {
        if !self.deleting() {
            self.deletion = None;
            self.reload(cx);
        }
    }

    pub(super) fn render_stop_line(&self, deletion: &Deletion) -> impl IntoElement {
        let has_note = deletion.stop_note.is_some();
        div()
            .flex_none()
            .when(has_note, |this| this.px(px(28.)))
            .children(
                deletion
                    .stop_note
                    .clone()
                    .map(|note| div().mt(px(6.)).text_color(theme::ERROR).child(note)),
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
