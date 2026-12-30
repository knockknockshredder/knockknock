//! Changes of the presets: the one way they are made, adding paths, and saving.

use std::path::PathBuf;

#[cfg(not(windows))]
use gpui_kit::PathPromptOptions;
use gpui_kit::{prelude::*, Context, SharedString};

use super::app::{Page, Shredder};
use super::format;
use super::gate::submit::MAY_REMAIN;
use super::modal::Modal;
use super::model::{key, reason_text};
use super::session::Gate;
use crate::core::scan::{check_paths, protection, Refusal};
use crate::core::vault::{
    EditError, Item, Mode as Stored, PresetId, PresetStore, SaveError, SaveOutcome, Unsaved,
};

/// The name of the preset that items get when there is none to put them in.
pub const UNNAMED: &str = "Untitled";

/// Why a change of the presets was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Presets are fixed while a run is active.
    Running,
    Store(EditError),
}

impl Refused {
    pub fn text(self) -> &'static str {
        match self {
            Self::Running => "Presets can't change while deleting",
            Self::Store(EditError::NameEmpty) => "Enter a name",
            Self::Store(EditError::NameTaken) => "Another preset has this name",
            Self::Store(_) => "Couldn't change the preset",
        }
    }
}

/// Where paths go once they have been looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dest {
    Preset(PresetId),
    /// There is no preset yet.
    Untitled,
    /// The new preset that the panel with this number is making.
    Draft(u64),
}

impl Shredder {
    /// Every change of the presets goes through here: it refuses one while a run
    /// is active, takes over the new presets and saves them.
    pub(super) fn change_presets<T>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&PresetStore) -> Result<(T, Unsaved), EditError>,
    ) -> Result<T, Refused> {
        if self.running() {
            return Err(Refused::Running);
        }
        let Some(session) = self.session_mut() else {
            return Err(Refused::Store(EditError::NotOpen));
        };
        let (value, unsaved) = change(&session.presets).map_err(Refused::Store)?;
        self.save(unsaved, cx);
        self.reload(cx);
        Ok(value)
    }

    /// A change that gives nothing back.
    pub(super) fn update_presets(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&PresetStore) -> Result<Unsaved, EditError>,
    ) -> Result<(), Refused> {
        self.change_presets(cx, |store| change(store).map(|unsaved| ((), unsaved)))
    }

    pub(super) fn memory_only(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.presets.mode() == Stored::MemoryOnly)
    }

    pub(super) fn say(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text: SharedString = text.into();
        self.log.say(text.as_ref());
        cx.notify();
    }

    /// A log line with a name or path in it, and what stands there when the
    /// log hides names.
    fn say_hiding(
        &mut self,
        full: impl Into<String>,
        hidden: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.log.say_hiding(full, hidden);
        cx.notify();
    }

    /// The one short line above the footer, also kept in the log.
    pub(super) fn tell(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.notice = Some(text.clone());
        self.say(text, cx);
    }

    pub(super) fn select_new(&mut self, id: &PresetId, cx: &mut Context<Self>) {
        if let Some(p) = self.presets.iter().position(|preset| preset.id == *id) {
            self.select_only(p, cx);
        }
    }

    pub(super) fn remove_item(&mut self, i: usize, cx: &mut Context<Self>) {
        // A deletion exists (running, or its report still shown).
        if self.deletion.is_some() {
            return;
        }
        let entry = self.selection.entry(i);
        let preset = &self.presets[entry.preset];
        let item = preset.items[entry.item].clone();
        let (id, name) = (preset.id.clone(), entry.name.clone());
        self.take_out(&id, item, &name, cx);
    }

    pub(super) fn take_out(
        &mut self,
        preset: &PresetId,
        item: Item,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        match self.update_presets(cx, |store| store.remove_items(preset, &[item])) {
            Ok(()) => self.say_hiding(
                format!("Removed {name} from the preset"),
                "Removed an item from the preset",
                cx,
            ),
            Err(refused) => self.tell(refused.text(), cx),
        }
    }

    /// Files dropped on the window go where the open panel adds, or into the
    /// preset that is shown.
    pub(super) fn dropped(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        // A run, another dialog and another page take nothing.
        if self.gate != Gate::Open || self.running() {
            return;
        }
        match &self.modal {
            Some(Modal::Add(panel)) => {
                let dest = panel.dest();
                self.add_paths(paths, dest, cx);
                return;
            }
            Some(_) => return,
            None => {}
        }
        if self.page != Page::Files {
            return;
        }
        let dest = match self.selected.as_slice() {
            [] => Dest::Untitled,
            [one] => Dest::Preset(self.presets[*one].id.clone()),
            // Which of them is meant cannot be told.
            _ => {
                self.tell("Not added: select one preset first", cx);
                return;
            }
        };
        self.add_paths(paths, dest, cx);
    }

    /// Looks at the paths off the interface thread, as each is opened, and then
    /// puts what may be added where it belongs.
    pub(super) fn add_paths(&mut self, paths: &[PathBuf], dest: Dest, cx: &mut Context<Self>) {
        if self.gate != Gate::Open || paths.is_empty() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let (dir, paths) = (session.dir.clone(), paths.to_vec());
        self.notice = None;
        if let Some(Modal::Add(panel)) = &mut self.modal {
            panel.notice = None;
        }
        let checking = cx.background_spawn(async move {
            protection(&dir).map(|protection| check_paths(&paths, &protection))
        });
        cx.spawn(async move |this, cx| {
            let checked = checking.await;
            this.update(cx, |this, cx| match checked {
                Ok((items, refused)) => this.added(dest, items, &refused, cx),
                Err(_) => this.report(&dest, "Couldn't read the protected locations", cx),
            })
        })
        .detach();
    }

    /// A line in the panel that asked, or above the footer.
    fn show_note(&mut self, dest: &Dest, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = Some(text.into());
        match &mut self.modal {
            Some(Modal::Add(panel)) if panel.takes(dest) => panel.notice = text,
            _ => self.notice = text,
        }
        cx.notify();
    }

    /// The same, and in the log.
    fn report(&mut self, dest: &Dest, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.show_note(dest, text.clone(), cx);
        self.say(text, cx);
    }

    fn added(&mut self, dest: Dest, items: Vec<Item>, refused: &[Refusal], cx: &mut Context<Self>) {
        // The panel that asked for a new preset has been closed: so has the wish.
        if matches!(dest, Dest::Draft(_))
            && !matches!(&self.modal, Some(Modal::Add(panel)) if panel.takes(&dest))
        {
            return;
        }
        for refusal in refused {
            let line = format!("Not added, {}", reason_text(refusal.reason).to_lowercase());
            self.say_hiding(format!("{line}: {}", refusal.path.display()), line, cx);
        }
        // The window names the file whatever the log may show.
        if let Some(line) = refusal_line(refused) {
            self.show_note(&dest, line, cx);
        }
        if items.is_empty() {
            return;
        }
        // Counted again: the path may lead to something else by now.
        for item in &items {
            self.scans.forget(&key(item));
        }
        if let Some(Modal::Add(panel)) = &mut self.modal {
            if panel.takes(&dest) {
                panel.picked(&items);
            }
        }
        let count = format::plural(items.len() as u64, "item");
        let result = match &dest {
            Dest::Draft(_) => {
                cx.notify();
                return;
            }
            Dest::Preset(id) => self.update_presets(cx, |store| store.add(id, items)),
            Dest::Untitled => self.add_to_unnamed(items, cx),
        };
        match result {
            Ok(()) => self.say(format!("Added {count}"), cx),
            Err(refused) => self.report(&dest, refused.text(), cx),
        }
    }

    /// Puts items into the preset made for those that had none, and shows it.
    pub(super) fn add_to_unnamed(
        &mut self,
        items: Vec<Item>,
        cx: &mut Context<Self>,
    ) -> Result<(), Refused> {
        let unnamed = self
            .presets
            .iter()
            .find(|preset| preset.name == UNNAMED)
            .map(|preset| preset.id.clone());
        let id = self.change_presets(cx, |store| {
            let id = match unnamed {
                Some(id) => id,
                None => store.create(UNNAMED)?.0,
            };
            let unsaved = store.add(&id, items)?;
            Ok((id, unsaved))
        })?;
        if let Some(Modal::Add(panel)) = &mut self.modal {
            panel.created(&id);
        }
        self.select_new(&id, cx);
        if self.memory_only() {
            self.say("Without a PIN, presets are gone when you close the app", cx);
        }
        Ok(())
    }

    /// Opens the system's dialog for files or for folders.
    pub(super) fn pick(&mut self, folders: bool, dest: Dest, cx: &mut Context<Self>) {
        if self.gate != Gate::Open || self.running() {
            return;
        }
        // GPUI's Windows dialog follows shortcuts to their targets.
        #[cfg(windows)]
        let picked = crate::core::picker::pick(folders);
        #[cfg(windows)]
        cx.spawn(async move |this, cx| {
            let answer = picked
                .await
                .unwrap_or_else(|_| Err("the dialog ended without an answer".to_owned()));
            this.update(cx, |this, cx| this.picked(answer, dest, cx))
        })
        .detach();
        #[cfg(not(windows))]
        self.pick_with_gpui(folders, dest, cx);
    }

    #[cfg(not(windows))]
    fn pick_with_gpui(&mut self, folders: bool, dest: Dest, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = match picked.await {
                Ok(Ok(paths)) => Ok(paths),
                Ok(Err(error)) => Err(error.to_string()),
                // The dialog went away without an answer.
                Err(_) => Ok(None),
            };
            this.update(cx, |this, cx| this.picked(answer, dest, cx))
        })
        .detach();
    }

    /// Takes the answer of the system's dialog; `None` is a cancel.
    pub(super) fn picked(
        &mut self,
        answer: Result<Option<Vec<PathBuf>>, String>,
        dest: Dest,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(Some(paths)) => self.add_paths(&paths, dest, cx),
            Ok(None) => {}
            Err(failure) => self.report(
                &dest,
                format!("Couldn't open the file dialog: {failure}"),
                cx,
            ),
        }
    }

    /// Writes a change of the presets.
    pub(super) fn save(&mut self, unsaved: Unsaved, cx: &mut Context<Self>) {
        let saving = cx.background_spawn(async move { unsaved.save() });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            this.update(cx, |this, cx| this.saved(saved, cx))
        })
        .detach();
    }

    /// The change is only in memory: writes it again.
    pub(super) fn save_again(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let store = session.presets.clone();
        let saving = cx.background_spawn(async move { store.flush() });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            this.update(cx, |this, cx| this.saved(saved, cx))
        })
        .detach();
    }

    /// Saves end in any order, so what still waits decides what is shown.
    fn saved(&mut self, saved: Result<SaveOutcome, SaveError>, cx: &mut Context<Self>) {
        if let Ok(SaveOutcome::Saved { old_erased: false }) = saved {
            self.tell(MAY_REMAIN, cx);
        }
        let saved = saved.is_ok();
        let waits = self
            .session
            .as_ref()
            .is_some_and(|session| session.presets.has_unsaved());
        if !saved && waits && !self.save_failed {
            self.say("Couldn't save the presets", cx);
        }
        self.save_failed = waits && (self.save_failed || !saved);
        cx.notify();
    }
}

/// What to say about refused paths, once and short.
pub fn refusal_line(refused: &[Refusal]) -> Option<String> {
    let first = refused.first()?;
    let name = first
        .path
        .file_name()
        .unwrap_or(first.path.as_os_str())
        .to_string_lossy();
    let mut line = format!(
        "Not added: {name}, {}",
        reason_text(first.reason).to_lowercase()
    );
    if refused.len() > 1 {
        line += &format!(" (and {} more, see the log)", refused.len() - 1);
    }
    Some(line)
}

#[cfg(test)]
pub(super) mod tests;
