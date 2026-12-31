//! The confirmation: it asks the core for a review, shows it and, on the real
//! click, hands the core the review, the PIN and the consents. Nothing is
//! checked here that the core does not check itself.

mod summary;
#[cfg(test)]
mod tests;
pub(in crate::ui) mod view;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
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
use super::progress::{Again, ProgressItem, RunProgress};
use crate::core::pin::{CheckError, Protection};
use crate::core::review::{Retry, ReviewError, Source, TakeError};
use crate::core::run::{Consents, RunEvent, StartError};
use crate::core::scan::CancellationToken;
use crate::core::vault::{Item, PresetId};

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
    /// The consent to delete with administrator rights: never ticked by the app.
    pub admin_rights: bool,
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
    fn new(retry: Option<Retry>, cx: &mut Context<Shredder>) -> Self {
        Self {
            stage: Stage::Checking,
            pin: None,
            cleanup: false,
            admin_rights: false,
            open: BTreeSet::new(),
            cancel_focus: cx.focus_handle().tab_stop(true),
            delete_focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            cursor: 0,
            list_focus: cx.focus_handle().tab_stop(true),
            names: HashMap::new(),
            starting: false,
            previous: None,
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

/// None is the Trash.
fn item_path(item: &Item) -> Option<PathBuf> {
    match item {
        Item::Path { path, .. } => Some(path.into()),
        Item::BrowserProfile { profile_path, .. } => Some(profile_path.into()),
        Item::RecycleBin | Item::Clipboard => None,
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
        self.open_review(Source::Presets(selected), window, cx);
    }

    /// Opens the confirmation for what a finished run left unfinished.
    pub(super) fn ask_to_try_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let retry = self
            .deletion
            .as_ref()
            .and_then(Deletion::to_try_again)
            .cloned();
        let Some(retry) = retry else {
            return;
        };
        self.open_review(Source::Retry(retry), window, cx);
    }

    /// Opens the confirmation and asks for its review off the interface
    /// thread. Does nothing while a dialog is open or a run goes on.
    fn open_review(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() || self.running() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let again = matches!(source, Source::Retry(_));
        let mut presets: Vec<(PresetId, String)> = self
            .presets
            .iter()
            .enumerate()
            .filter(|(at, _)| again || self.selected.contains(at))
            .map(|(_, preset)| (preset.id.clone(), preset.name.clone()))
            .collect();
        // Asked here, so that reviews are numbered in the order of the clicks.
        let retry = match &source {
            Source::Retry(retry) => Some(retry.clone()),
            Source::Presets(_) => None,
        };
        let pending = session.reviews.request(source);
        let (computer, dir) = (session.computer.clone(), session.dir.clone());
        let (pins, reviews) = (session.pins.clone(), session.reviews.clone());
        let mut confirm = Confirm::new(retry, cx);
        let token = confirm.token.clone();
        let made = cx.background_spawn(async move {
            let review = pending.run().map_err(review_error)?;
            if again {
                // The report may be about fewer presets than are selected now.
                let held: Vec<_> = review.items().iter().flat_map(|i| i.presets()).collect();
                presets.retain(|(id, _)| held.contains(&id));
            }
            let places = computer
                .places(&dir)
                .map_err(|_| "Couldn't read the protected locations")?;
            let found = reviews.count(&review, &places, &token).ok_or("Cancelled")?;
            let browsers = computer.browsers();
            // What cannot be read counts as protected.
            let pin_needed = !matches!(pins.protection(), Ok(Protection::Off));
            Ok::<_, &'static str>(summary(Facts {
                review,
                counted: found.items,
                admin: found.admin,
                covered: found.covered,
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
        let Some(Modal::Confirm(confirm)) = &self.modal else {
            return;
        };
        let retry = confirm.retry.clone();
        self.close_modal(window, cx);
        match retry {
            Some(retry) => self.open_review(Source::Retry(retry), window, cx),
            None => self.ask_to_delete(window, cx),
        }
    }

    /// The items the selection holds now, in the order a run reports them.
    fn progress_items(&self) -> impl Iterator<Item = ProgressItem> + '_ {
        self.selection.entries.iter().map(|entry| ProgressItem {
            path: item_path(&self.presets[entry.preset].items[entry.item]),
            kind: entry.kind,
            files: entry.files,
            covered: matches!(entry.note, Some(super::model::Note::Inside(_))),
        })
    }

    pub(super) fn progress_from_selection(&self) -> RunProgress {
        RunProgress::new(self.progress_items())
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
            admin_rights: confirm.admin_rights && shown.admin_covered > 0,
        };
        // Of a try-again only these take part.
        let again = confirm.retry.is_some().then(|| {
            included(&shown.review)
                .map(|entry| item_path(entry.item()))
                .zip(shown.files.iter().copied())
                .collect::<Again>()
        });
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

        let previous = self.deletion.take();
        let progress = match (&again, &previous) {
            (Some(again), Some(old)) => {
                RunProgress::again(self.progress_items(), again, &old.progress)
            }
            _ => self.progress_from_selection(),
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
