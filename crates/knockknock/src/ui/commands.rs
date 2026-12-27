//! Commands from the sidebar, the list and the Add menu.

use std::path::PathBuf;

use gpui_kit::{prelude::*, Context, PathPromptOptions, ScrollStrategy, Window};

use super::app::{Page, Shredder};
use super::format;
use super::list::{Row, Tab};
use super::model::{key, reason_text};
use super::run::Mode;
use super::session::Gate;
use crate::core::scan::{check_paths, protection, Refusal};
use crate::core::vault::{Item, PresetId, PresetStore, Unsaved};

/// What adding paths to a preset did.
struct Added {
    items: Vec<Item>,
    refused: Vec<Refusal>,
    unsaved: Option<Unsaved>,
}

/// Looks at the paths and puts what may be added into `preset`, or into a new
/// one. Opens every path, so it runs off the interface thread. `None` when the
/// protected locations cannot be read, and then nothing is added.
fn add(
    store: &PresetStore,
    dir: &crate::core::DataDir,
    preset: Option<PresetId>,
    paths: &[PathBuf],
) -> Option<Added> {
    let (items, refused) = check_paths(paths, &protection(dir).ok()?);
    let unsaved = (!items.is_empty())
        .then(|| {
            let preset = match preset {
                Some(preset) => preset,
                None => store.create("Untitled").ok()?.0,
            };
            store.add(&preset, items.clone()).ok()
        })
        .flatten();
    Some(Added {
        items,
        refused,
        unsaved,
    })
}

impl Shredder {
    pub(super) fn select_only(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.page = Page::Files;
        self.mode = Mode::Ready;
        self.selected = vec![preset];
        self.reselect(cx);
        self.count(cx);
    }

    pub(super) fn toggle_preset(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        match self.selected.binary_search(&preset) {
            Ok(at) if self.selected.len() > 1 => {
                self.selected.remove(at);
            }
            Ok(_) => return,
            Err(at) => self.selected.insert(at, preset),
        }
        self.mode = Mode::Ready;
        self.reselect(cx);
        self.count(cx);
    }

    /// Scrolls the list to item `i` and highlights it.
    pub(super) fn jump(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Files;
        if !matches!(self.mode, Mode::Done(_)) {
            self.filter.tab = Tab::All;
        }
        if let Some(part) = self.selection.parts.iter().find(|p| p.items.contains(&i)) {
            self.filter.folded.remove(&part.preset);
        }
        self.filter.query.clear();
        self.find
            .update(cx, |find, cx| find.set_value("", window, cx));
        self.hovered = Some(i);
        self.rebuild_rows(cx);
        if let Some(n) = self.rows.iter().position(|row| *row == Row::Item(i)) {
            self.list_scroll.scroll_to_item(n, ScrollStrategy::Center);
        }
    }

    pub(super) fn remove_item(&mut self, i: usize, cx: &mut Context<Self>) {
        if !matches!(self.mode, Mode::Ready) {
            return;
        }
        let entry = self.selection.entry(i);
        let preset = &self.presets[entry.preset];
        let item = preset.items[entry.item].clone();
        let (id, name) = (preset.id.clone(), entry.name.clone());
        let Some(session) = self.session_mut() else {
            return;
        };
        match session.presets.remove_items(&id, &[item]) {
            Ok(unsaved) => {
                self.log.say(format!("Removed {name} from the preset"));
                self.save(unsaved, cx);
                self.reload(cx);
            }
            Err(_) => {
                self.log.say("Couldn't change the preset");
                cx.notify();
            }
        }
    }

    pub(super) fn new_preset(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let taken = |name: &str| {
            self.presets
                .iter()
                .any(|preset| preset.name.eq_ignore_ascii_case(name))
        };
        let mut name = "New preset".to_owned();
        for n in 2.. {
            if !taken(&name) {
                break;
            }
            name = format!("New preset {n}");
        }
        let Some(session) = self.session_mut() else {
            return;
        };
        match session.presets.create(&name) {
            Ok((id, unsaved)) => {
                self.save(unsaved, cx);
                self.reload(cx);
                if let Some(p) = self.presets.iter().position(|preset| preset.id == id) {
                    self.select_only(p, cx);
                }
            }
            Err(_) => {
                self.log.say("Couldn't create the preset");
                cx.notify();
            }
        }
    }

    /// Adds the given paths to the first checked preset.
    pub(super) fn add_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.gate != Gate::Open || self.running() || paths.is_empty() {
            return;
        }
        let preset = self.selected.first().map(|&p| self.presets[p].id.clone());
        let Some(session) = self.session_mut() else {
            return;
        };
        let (store, dir, paths) = (session.presets.clone(), session.dir.clone(), paths.to_vec());
        let adding = cx.background_spawn(async move { add(&store, &dir, preset, &paths) });
        cx.spawn(async move |this, cx| {
            let added = adding.await;
            this.update(cx, |this, cx| this.added(added, cx))
        })
        .detach();
    }

    fn added(&mut self, added: Option<Added>, cx: &mut Context<Self>) {
        let Some(added) = added else {
            self.log.say("Couldn't read the protected locations");
            cx.notify();
            return;
        };
        for refusal in &added.refused {
            self.log.say(format!(
                "Not added, {}: {}",
                reason_text(refusal.reason).to_lowercase(),
                refusal.path.display()
            ));
        }
        self.page = Page::Files;
        match added.unsaved {
            Some(unsaved) => {
                // Counted again: the path may lead to something else by now.
                for item in &added.items {
                    self.scans.forget(&key(item));
                }
                self.log.say(format!(
                    "Added {}",
                    format::plural(added.items.len() as u64, "item")
                ));
                self.save(unsaved, cx);
                self.reload(cx);
            }
            None => {
                if !added.items.is_empty() {
                    self.log.say("Couldn't change the preset");
                }
                cx.notify();
            }
        }
    }

    pub(super) fn pick_paths(&mut self, folders: bool, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let failure = match picked.await {
                Ok(Ok(Some(paths))) => {
                    return this.update(cx, |this, cx| this.add_paths(&paths, cx));
                }
                Ok(Err(error)) => error.to_string(),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return Ok(()),
            };
            this.update(cx, |this, cx| {
                this.log
                    .say(format!("Couldn't open the file dialog: {failure}"));
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    /// Shows the sidebar's part in the list, selecting its preset if needed.
    pub(super) fn open_part(
        &mut self,
        preset: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selected.contains(&preset) {
            self.select_only(preset, cx);
        }
        let key = &self.presets[preset].keys[index];
        let found = self
            .selection
            .entries
            .iter()
            .position(|entry| self.presets[entry.preset].keys[entry.item] == *key);
        if let Some(i) = found {
            self.jump(i, window, cx);
        }
    }
}
