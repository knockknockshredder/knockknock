//! The confirmation: it asks the core for a review, shows it and, on the real
//! click, hands the core the review, the PIN and the consents. Nothing is
//! checked here that the core does not check itself.

mod summary;
#[cfg(test)]
mod tests;
pub(in crate::ui) mod view;

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::channel;

use gpui_kit::{
    prelude::*, Context, Entity, FocusHandle, SharedString, Subscription, Task,
    UniformListScrollHandle, Window,
};

use self::summary::{included, summary, Facts, Summary};
use super::app::Shredder;
use super::deleting::Deletion;
use super::modal::Modal;
use super::pin_entry::{PinEntry, Submitted};
use super::progress::{ProgressItem, RunProgress};
use crate::core::pin::{CheckError, Protection};
use crate::core::review::{Retry, ReviewError, Source, TakeError};
use crate::core::run::{Consents, RunEvent, StartError};
use crate::core::scan::{count, CancellationToken};
use crate::core::vault::PresetId;

pub enum Stage {
    /// The review is being made.
    Checking,
    Ready(Box<Summary>),
    /// Nothing can start from this dialog; it offers a new review.
    Over(SharedString),
}

pub struct Confirm {
    pub stage: Stage,
    pub pin: Option<Entity<PinEntry>>,
    /// The consent to clean free space: never ticked by the app.
    pub cleanup: bool,
    /// The lines whose details show.
    pub open: BTreeSet<usize>,
    pub cancel_focus: FocusHandle,
    pub delete_focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    /// The row the arrows are on, and the tab stop of the list.
    pub cursor: usize,
    pub list_focus: FocusHandle,
    /// Names of Trash entries that have been on screen.
    pub names: HashMap<usize, SharedString>,
    /// The click was taken and the core has not yet begun or refused.
    pub starting: bool,
    /// The report behind this dialog, put back when a try-again is refused.
    pub previous: Option<Deletion>,
    /// What to review again: the same try-again, or the selected presets.
    retry: Option<Retry>,
    /// Stops the count of a review nobody waits for.
    token: CancellationToken,
    _task: Option<Task<()>>,
    _subscription: Option<Subscription>,
}

impl Drop for Confirm {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

impl Confirm {
    fn new(retry: Option<Retry>, previous: Option<Deletion>, cx: &mut Context<Shredder>) -> Self {
        Self {
            stage: Stage::Checking,
            pin: None,
            cleanup: false,
            open: BTreeSet::new(),
            cancel_focus: cx.focus_handle().tab_stop(true),
            delete_focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            cursor: 0,
            list_focus: cx.focus_handle().tab_stop(true),
            names: HashMap::new(),
            starting: false,
            previous,
            retry,
            token: CancellationToken::new(),
            _task: None,
            _subscription: None,
        }
    }
}

fn review_error(error: ReviewError) -> &'static str {
    match error {
        ReviewError::Superseded => "This review is out of date",
        ReviewError::PresetsNotOpen => "The presets were closed",
        ReviewError::Settings => "Couldn't read the settings",
        ReviewError::Protection(_) => "Couldn't read the protected locations",
        ReviewError::Trash(_) => "Couldn't list the Recycle Bin or Trash",
    }
}

fn start_error(error: &StartError) -> &'static str {
    match error {
        StartError::RunActive => "A deletion is already running",
        StartError::PinChanging => "The PIN is being changed",
        StartError::Lock(_) => "Couldn't lock the data folder",
        StartError::Pin(CheckError::PinRequired) => "A PIN is needed now",
        StartError::Pin(_) => "Couldn't check the PIN",
        StartError::Save(_) => "Couldn't save the presets",
        StartError::Protection(_) => "Couldn't read the protected locations",
        StartError::Changed => "The presets or settings changed",
        StartError::Review(TakeError::Stale) => "This review is out of date",
        StartError::Review(TakeError::NotStartable(_)) => "Nothing can be deleted",
        StartError::Review(TakeError::PresetsNotOpen) => "The presets were closed",
        StartError::Review(TakeError::Protection(_)) => "Couldn't read the protected locations",
        StartError::Review(TakeError::NothingLeft) => "Nothing of this is left to delete",
    }
}

impl Shredder {
    pub(super) fn confirm(&self) -> Option<&Confirm> {
        match &self.modal {
            Some(Modal::Confirm(confirm)) => Some(confirm),
            _ => None,
        }
    }

    pub(super) fn confirm_mut(&mut self) -> Option<&mut Confirm> {
        match &mut self.modal {
            Some(Modal::Confirm(confirm)) => Some(confirm),
            _ => None,
        }
    }

    fn selected_ids(&self) -> Vec<PresetId> {
        let presets = self.selected.iter().map(|&p| self.presets[p].id.clone());
        presets.collect()
    }

    /// Opens the confirmation for the selected presets.
    pub(super) fn ask_to_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_ids();
        if selected.is_empty() {
            return;
        }
        self.open_review(Source::Presets(selected), None, window, cx);
    }

    /// Opens the confirmation for what a finished run left unfinished.
    pub(super) fn ask_to_try_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let retry = self.deletion.as_ref().and_then(|deletion| {
            deletion
                .report
                .as_ref()
                .filter(|report| !report.stopped)
                .and_then(|_| deletion.retry.clone())
        });
        let Some(retry) = retry else {
            return;
        };
        self.open_review(Source::Retry(retry), None, window, cx);
    }

    /// Opens the confirmation and asks for its review off the interface
    /// thread. Does nothing while a dialog is open or a run goes on.
    fn open_review(
        &mut self,
        source: Source,
        previous: Option<Deletion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() || self.running() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let presets: Vec<(PresetId, String)> = self
            .presets
            .iter()
            .map(|preset| (preset.id.clone(), preset.name.clone()))
            .collect();
        // Asked here, so that reviews are numbered in the order of the clicks.
        let retry = match &source {
            Source::Retry(retry) => Some(retry.clone()),
            Source::Presets(_) => None,
        };
        let pending = session.reviews.request(source);
        let (computer, dir) = (session.computer.clone(), session.dir.clone());
        let pins = session.pins.clone();
        let mut confirm = Confirm::new(retry, previous, cx);
        let token = confirm.token.clone();
        let made = cx.background_spawn(async move {
            let review = pending.run().map_err(review_error)?;
            let places = computer
                .places(&dir)
                .map_err(|_| "Couldn't read the protected locations")?;
            let items: Vec<_> = included(&review)
                .map(|entry| entry.item().clone())
                .collect();
            let counted = count(&items, &places, &token).ok_or("Cancelled")?;
            let browsers = computer.browsers();
            // What cannot be read counts as protected.
            let pin_needed = !matches!(pins.protection(), Ok(Protection::Off));
            Ok::<_, &'static str>(summary(Facts {
                review,
                counted,
                browsers,
                pin_needed,
                presets,
            }))
        });
        confirm._task = Some(cx.spawn_in(window, async move |this, cx| {
            let made = made.await;
            this.update_in(cx, |this, window, cx| this.show_review(made, window, cx))
                .ok();
        }));
        let focus = confirm.cancel_focus.clone();
        self.open_modal(Modal::Confirm(Box::new(confirm)), window, cx);
        focus.focus(window, cx);
    }

    fn show_review(
        &mut self,
        made: Result<Summary, &'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else {
            return;
        };
        let pins = session.pins.clone();
        // The dialog that asked is the one that is open: closing it drops the
        // task that brings this answer.
        if self.confirm().is_none() {
            return;
        }
        let summary = match made {
            Ok(summary) => summary,
            Err(line) => {
                if let Some(confirm) = self.confirm_mut() {
                    confirm.stage = Stage::Over(line.into());
                }
                cx.notify();
                return;
            }
        };
        let field = (summary.pin_needed && summary.button.is_some()).then(|| {
            let field = cx.new(|cx| PinEntry::new("PIN", pins, window, cx));
            field.update(cx, |field, cx| {
                field.watch_wait(cx);
                field.focus(window, cx);
            });
            field
        });
        let subscription = field.as_ref().map(|field| {
            cx.subscribe_in(field, window, |this, _, _: &Submitted, window, cx| {
                this.confirm_delete(window, cx);
            })
        });
        if let Some(confirm) = self.confirm_mut() {
            confirm.stage = Stage::Ready(Box::new(summary));
            confirm.pin = field;
            confirm._subscription = subscription;
        }
        cx.notify();
    }

    /// Cancel and Escape. Does nothing once the click to delete was taken.
    pub(super) fn cancel_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm().is_none_or(|confirm| confirm.starting) {
            return;
        }
        if let Some(session) = &self.session {
            session.reviews.discard();
        }
        self.close_modal(window, cx);
    }

    pub(super) fn review_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let retry = match &self.modal {
            Some(Modal::Confirm(confirm)) => confirm.retry.clone(),
            _ => return,
        };
        let previous = match &mut self.modal {
            Some(Modal::Confirm(confirm)) => confirm.previous.take(),
            _ => None,
        };
        self.close_modal(window, cx);
        let source = match retry {
            Some(retry) => Source::Retry(retry),
            None => {
                let selected = self.selected_ids();
                if selected.is_empty() {
                    if let Some(previous) = previous {
                        self.deletion = Some(previous);
                    }
                    return;
                }
                Source::Presets(selected)
            }
        };
        self.open_review(source, previous, window, cx);
    }

    /// Progress for the items the selection holds now, in the same order the
    /// run will report them.
    pub(super) fn progress_from_selection(&self) -> RunProgress {
        RunProgress::new(self.selection.entries.iter().map(|entry| {
            let item = &self.presets[entry.preset].items[entry.item];
            ProgressItem {
                path: match item {
                    crate::core::vault::Item::Path { path, .. } => {
                        Some(std::path::PathBuf::from(path))
                    }
                    crate::core::vault::Item::BrowserProfile { profile_path, .. } => {
                        Some(std::path::PathBuf::from(profile_path))
                    }
                    crate::core::vault::Item::RecycleBin => None,
                },
                kind: entry.kind,
                files: entry.files,
                covered: matches!(entry.note, Some(super::model::Note::Inside(_))),
            }
        }))
    }

    /// Progress for a retry: only reviewed items count; others keep their old
    /// final state on the page.
    pub(super) fn progress_for_retry(
        &self,
        review_items: &[crate::core::vault::Item],
        trash_files: Option<u64>,
        old: &RunProgress,
    ) -> RunProgress {
        RunProgress::new_retry(
            self.selection
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let item = &self.presets[entry.preset].items[entry.item];
                    let in_review = review_items.iter().any(|review_item| review_item == item);
                    let files = if in_review && matches!(item, crate::core::vault::Item::RecycleBin)
                    {
                        trash_files.unwrap_or(entry.files)
                    } else {
                        entry.files
                    };
                    let progress_item = ProgressItem {
                        path: match item {
                            crate::core::vault::Item::Path { path, .. } => {
                                Some(std::path::PathBuf::from(path))
                            }
                            crate::core::vault::Item::BrowserProfile { profile_path, .. } => {
                                Some(std::path::PathBuf::from(profile_path))
                            }
                            crate::core::vault::Item::RecycleBin => None,
                        },
                        kind: entry.kind,
                        files,
                        covered: matches!(entry.note, Some(super::model::Note::Inside(_))),
                    };
                    let previous = if in_review { None } else { old.item(index) };
                    (progress_item, previous)
                }),
        )
    }

    /// The real click, and Enter in a complete PIN field. The only place that
    /// builds the consents and starts a run.
    pub(super) fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_ids();
        let Some(session) = &self.session else {
            return;
        };
        let runner = session.runner.clone();
        if self.running() {
            return;
        }
        let (id, consents, is_retry, retry_items, retry_trash_files, pin) = {
            let Some(confirm) = self.confirm_mut() else {
                return;
            };
            let Stage::Ready(shown) = &confirm.stage else {
                return;
            };
            if confirm.starting || shown.button.is_none() {
                return;
            }
            let id = shown.review.id();
            let consents = Consents {
                free_space_cleanup: confirm.cleanup && shown.review.free_space_cleanup_offered(),
            };
            let is_retry = confirm.retry.is_some();
            let retry_items = if is_retry {
                Some(
                    included(&shown.review)
                        .map(|e| e.item().clone())
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            let retry_trash_files = if is_retry {
                included(&shown.review)
                    .find(|e| matches!(e.item(), crate::core::vault::Item::RecycleBin))
                    .map(|_| shown.review.counts().trash as u64)
            } else {
                None
            };
            let pin = match &confirm.pin {
                None => None,
                Some(field) => {
                    let field = field.clone();
                    let ready = field.read(cx).is_complete(cx) && !field.read(cx).is_waiting();
                    if !ready {
                        return;
                    }
                    let pin = field.update(cx, |field, cx| {
                        let pin = field.take(window, cx);
                        field.set_checking(pin.is_some(), cx);
                        pin
                    });
                    if pin.is_none() {
                        return;
                    }
                    pin
                }
            };
            confirm.starting = true;
            (id, consents, is_retry, retry_items, retry_trash_files, pin)
        };

        let previous = self.deletion.take().filter(|d| !d.running());
        let progress = if is_retry {
            if let (Some(old), Some(items)) = (&previous, retry_items.as_ref()) {
                self.progress_for_retry(items, retry_trash_files, &old.progress)
            } else {
                self.progress_from_selection()
            }
        } else {
            self.progress_from_selection()
        };
        if let Some(confirm) = self.confirm_mut() {
            confirm.previous = previous;
        }

        let (events, received) = channel::<RunEvent>();
        let (answer, returned) = channel();
        let stopper = runner.clone();
        // A thread of its own: a run can take hours.
        std::thread::spawn(move || {
            let _ = answer.send(runner.confirm(id, &selected, pin, consents, events));
        });
        if self.filter.tab == super::list::Tab::CheckFirst {
            self.filter.tab = super::list::Tab::All;
            self.rebuild_rows(cx);
        }
        self.hovered = None;
        self.hovered_panel = None;
        self.deletion = Some(Deletion::new(stopper, progress));
        self.watch_run(received, returned, window, cx);
        cx.notify();
    }

    /// What the core answered when it did not begin. Nothing was deleted.
    pub(super) fn refused(
        &mut self,
        error: StartError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = match &mut self.modal {
            Some(Modal::Confirm(confirm)) => confirm.previous.take(),
            _ => None,
        };
        self.deletion = previous;
        let line = start_error(&error);
        let Some(confirm) = self.confirm_mut() else {
            self.tell(line, cx);
            return;
        };
        confirm.starting = false;
        let field = confirm.pin.clone();
        let field_again = field.clone();
        if let Some(field) = &field {
            field.update(cx, |field, cx| field.set_checking(false, cx));
        }
        match (error, field) {
            // The review is still unused: the same dialog can be tried again.
            (StartError::Pin(CheckError::Wrong(after)), Some(field)) => {
                field.update(cx, |field, cx| {
                    field.wrong(after, cx);
                    field.watch_wait(cx);
                });
            }
            (StartError::Pin(CheckError::Waiting(wait)), Some(field)) => {
                field.update(cx, |field, cx| field.wait_for(wait, cx));
            }
            _ => {
                confirm.stage = Stage::Over(line.into());
                confirm.cancel_focus.clone().focus(window, cx);
                cx.notify();
                return;
            }
        }
        // The click took the keyboard to the button.
        if let Some(field) = field_again {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        cx.notify();
    }
}
