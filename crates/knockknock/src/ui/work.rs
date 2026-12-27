//! What runs off the interface thread: opening, counting, listing and saving.

use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{prelude::*, Context};

use super::app::{Mode, Shredder};
use super::format;
use super::model::{keep_selected, Key, Selection, Shown};
use super::session::{self, Gate, Session};
use crate::core::scan::{children, Event, Places, ScanId, Update};
use crate::core::vault::{Item, Unsaved};

/// How often a running count is taken over: the core reports at most every
/// 0.1 s, so more often finds nothing new.
const POLL: Duration = Duration::from_millis(100);

impl Shredder {
    /// Finds out which screen to show, and finishes what an earlier start left
    /// part way, as 0.7.1 does at every start.
    pub(super) fn begin(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let (pins, presets) = (session.pins.clone(), session.presets.clone());
        let opening = cx.background_spawn(async move { session::gate(&pins, &presets) });
        cx.spawn(async move |this, cx| {
            let gate = opening.await;
            this.update(cx, |this, cx| this.opened(gate, cx))
        })
        .detach();

        let runner = session.runner.clone();
        let recovery = cx.background_spawn(async move { runner.unfinished() });
        cx.spawn(async move |this, cx| {
            let result = recovery.await;
            this.update(cx, |this, _| {
                if let Some(session) = &mut this.session {
                    session.unfinished = Some(result);
                }
            })
        })
        .detach();
    }

    fn opened(&mut self, gate: Gate, cx: &mut Context<Self>) {
        self.gate = gate;
        if gate == Gate::Open {
            self.reload(cx);
        }
        cx.notify();
    }

    /// Takes the presets from the store again, keeping what is checked.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let ids = |list: &[usize]| -> Vec<_> {
            list.iter().map(|&p| self.presets[p].id.clone()).collect()
        };
        let (checked, unfolded) = (ids(&self.selected), ids(&self.unfolded));
        self.presets = session
            .presets
            .presets()
            .into_iter()
            .map(|preset| Shown::new(preset, &self.scans))
            .collect();
        self.holders.clear();
        for preset in &self.presets {
            preset.holders(&mut self.holders);
        }
        self.selected = keep_selected(&checked, &self.presets);
        self.unfolded = (0..self.presets.len())
            .filter(|&p| unfolded.contains(&self.presets[p].id))
            .collect();
        self.mode = Mode::Ready;
        self.reselect(cx);
        self.count(cx);
    }

    /// Recomputes everything that follows from the checked presets.
    pub(super) fn reselect(&mut self, cx: &mut Context<Self>) {
        self.selection = Arc::new(Selection::new(&self.presets, &self.selected, &self.scans));
        self.version += 1;
        self.generation += 1;
        self.hovered = None;
        self.hovered_panel = None;
        // Item numbers change with the selection.
        self.filter.expanded.clear();
        self.listings.clear();
        self.rebuild_rows(cx);
    }

    /// Counts the checked presets, then what was never counted, and cancels the
    /// count before.
    pub(super) fn count(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        session.scanner.cancel();
        let (mut keys, mut items) = (Vec::new(), Vec::new());
        let mut seen = HashSet::new();
        let mut order: VecDeque<usize> = (0..self.presets.len()).collect();
        order.retain(|p| !self.selected.contains(p));
        for &p in self.selected.iter().chain(&order) {
            let checked = self.selected.contains(&p);
            let preset = &self.presets[p];
            for (key, item) in preset.keys.iter().zip(&preset.items) {
                if (checked || !self.scans.done(key)) && seen.insert(key) {
                    keys.push(key.clone());
                    items.push(item.clone());
                }
            }
        }
        if items.is_empty() {
            self.counting = None;
            return;
        }
        let dir = session.dir.clone();
        let places = cx.background_spawn(async move { Places::system(&dir) });
        self.counting = Some(cx.spawn(async move |this, cx| {
            let Ok(places) = places.await else {
                this.update(cx, |this, cx| {
                    this.counting = None;
                    this.log.say("Couldn't read the protected locations");
                    cx.notify();
                })
                .ok();
                return;
            };
            let (scan, updates) = match this.update(cx, |this, _| this.scan(items, places)) {
                Ok(Some(started)) => started,
                _ => return,
            };
            loop {
                cx.background_executor().timer(POLL).await;
                let finished =
                    this.update(cx, |this, cx| this.take_updates(scan, &updates, &keys, cx));
                if !matches!(finished, Ok(false)) {
                    return;
                }
            }
        }));
    }

    fn scan(&mut self, items: Vec<Item>, places: Places) -> Option<(ScanId, Receiver<Update>)> {
        let (sender, updates) = channel();
        let scan = self
            .session
            .as_mut()?
            .scanner
            .start(items, places, move |update| {
                // The receiver is gone once a newer count has started.
                let _ = sender.send(update);
            });
        Some((scan, updates))
    }

    /// Takes over what has arrived. `true` once the count is finished.
    fn take_updates(
        &mut self,
        scan: ScanId,
        updates: &Receiver<Update>,
        keys: &[Key],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = &self.session else {
            return true;
        };
        let (mut changed, mut reshare, mut finished) = (false, false, false);
        for update in updates.try_iter() {
            if update.scan != scan || !session.scanner.is_current(update.scan) {
                continue;
            }
            match update.event {
                Event::Item {
                    index,
                    result,
                    done,
                } => {
                    let key = &keys[index];
                    let was = self.scans.usable(key);
                    if !self.scans.put(key.clone(), result.clone(), done) {
                        continue;
                    }
                    // What another item counts under is gone, or back.
                    reshare |= was != self.scans.usable(key)
                        && (self.selection.stands_for_others(key) || self.holders.contains(key));
                    Arc::make_mut(&mut self.selection).counted(key, &result, done);
                    changed = true;
                }
                Event::Finished { .. } => finished = true,
            }
        }
        if reshare {
            self.holders.clear();
            for preset in &mut self.presets {
                preset.share(&self.scans);
                preset.holders(&mut self.holders);
            }
            self.selection = Arc::new(Selection::new(&self.presets, &self.selected, &self.scans));
            self.filter.expanded.clear();
            self.listings.clear();
            self.generation += 1;
        }
        if changed {
            for preset in &mut self.presets {
                preset.sum(&self.scans);
            }
            Arc::make_mut(&mut self.selection).recount();
            self.version += 1;
            self.rebuild_rows(cx);
        }
        if finished {
            self.counting = None;
            self.log.say(format!(
                "Counted {} in {}",
                format::files(self.selection.files),
                format::plural(self.selection.entries.len() as u64, "item")
            ));
            cx.notify();
        }
        finished
    }

    /// Shows or hides what a counted folder holds.
    pub(super) fn toggle_content(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.filter.expanded.remove(&i) {
            self.rebuild_rows(cx);
            return;
        }
        self.filter.expanded.insert(i);
        self.rebuild_rows(cx);
        let entry = self.selection.entry(i);
        let (Some(folders), Item::Path { path, .. }) = (
            entry.folders.clone(),
            &self.presets[entry.preset].items[entry.item],
        ) else {
            return;
        };
        let (path, generation) = (std::path::PathBuf::from(path), self.generation);
        let listing = cx.background_spawn(async move { children(&path, &folders) });
        cx.spawn(async move |this, cx| {
            let listing = listing.await.map(Arc::new);
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.listings.insert(i, listing);
                    this.rebuild_rows(cx);
                }
            })
        })
        .detach();
    }

    /// Writes a change of the presets.
    pub(super) fn save(&mut self, unsaved: Unsaved, cx: &mut Context<Self>) {
        let saving = cx.background_spawn(async move { unsaved.save() });
        cx.spawn(async move |this, cx| {
            if saving.await.is_err() {
                this.update(cx, |this, cx| {
                    this.log.say("Couldn't save the presets");
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn session_mut(&mut self) -> Option<&mut Session> {
        self.session.as_mut()
    }
}
