//! Commands from the sidebar, the list and the Add menu.

use std::path::PathBuf;

use gpui_kit::{prelude::*, Context, PathPromptOptions, ScrollStrategy, Window};

use super::app::{Page, Shredder};
use super::format;
use super::list::{Row, Tab};
use super::run::Mode;
use crate::fake::{self, Preset};

impl Shredder {
    pub(super) fn select_only(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.page = Page::Files;
        self.mode = Mode::Ready;
        self.selected = vec![preset];
        self.reselect(cx);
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
        let at = self.selection.items[i];
        self.presets[at.preset].items.remove(at.index);
        self.reselect(cx);
    }

    pub(super) fn new_preset(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.presets.push(Preset {
            name: "New preset".into(),
            items: Vec::new(),
        });
        self.select_only(self.presets.len() - 1, cx);
    }

    /// Lists the given paths in the first checked preset. The files are not
    /// opened or changed.
    pub(super) fn add_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.running() || paths.is_empty() {
            return;
        }
        let preset = match self.selected.first() {
            Some(&preset) => preset,
            None => {
                self.presets.push(Preset {
                    name: "Untitled".into(),
                    items: Vec::new(),
                });
                self.selected = vec![self.presets.len() - 1];
                self.selected[0]
            }
        };
        let items = &mut self.presets[preset].items;
        let before = items.len();
        for path in paths {
            let item = fake::picked(path);
            if !items.iter().any(|old| old.key() == item.key()) {
                items.push(item);
            }
        }
        let added = (items.len() - before) as u64;
        self.log
            .say(format!("Added {}", format::plural(added, "item")));
        self.mode = Mode::Ready;
        self.page = Page::Files;
        self.reselect(cx);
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
        let key = self.presets[preset].items[index].key();
        let found = (0..self.selection.items.len())
            .find(|&i| self.selection.item(&self.presets, i).key() == key);
        if let Some(i) = found {
            self.jump(i, window, cx);
        }
    }
}
