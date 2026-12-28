//! Commands from the sidebar and the list: what is selected and shown.

use gpui_kit::{Context, ScrollStrategy, Window};

use super::app::{Page, Shredder};
use super::list::{Row, Tab};

impl Shredder {
    pub(super) fn select_only(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        if self.shown_deletion().is_some_and(|d| d.report.is_some()) {
            self.close_report(cx);
        }
        self.page = Page::Files;
        self.selected = vec![preset];
        self.reselect(cx);
        self.count(cx);
    }

    pub(super) fn toggle_preset(&mut self, preset: usize, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        if self.shown_deletion().is_some_and(|d| d.report.is_some()) {
            self.close_report(cx);
        }
        match self.selected.binary_search(&preset) {
            Ok(at) if self.selected.len() > 1 => {
                self.selected.remove(at);
            }
            Ok(_) => return,
            Err(at) => self.selected.insert(at, preset),
        }
        self.reselect(cx);
        self.count(cx);
    }

    /// Scrolls the list to item `i` and highlights it.
    pub(super) fn jump(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Files;
        if self.deletion.is_none() {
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
