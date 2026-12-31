//! What runs off the interface thread: opening, counting, listing and saving.

use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{prelude::*, Context};

use super::app::Shredder;
use super::format;
use super::model::{browser_name, keep_selected, Key, Selection, Shown};
use super::session::Session;
use crate::core::computer::{Browser, Running};
use crate::core::scan::{Event, Places, ScanId, Update};
use crate::core::vault::Item;
use gpui_kit::Window;

/// How often a running count is taken over: the core reports at most every
/// 0.1 s, so more often finds nothing new.
pub const POLL: Duration = Duration::from_millis(100);

impl Shredder {
    /// Finds out which screen to show, and finishes what an earlier start left
    /// part way, as 0.7.1 does at every start.
    pub(super) fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_gate(window, cx);
        let Some(session) = &self.session else {
            return;
        };

        let runner = session.runner.clone();
        let recovery = cx.background_spawn(async move { runner.unfinished() });
        cx.spawn(async move |this, cx| {
            let result = recovery.await;
            this.update(cx, |this, cx| {
                if let Some(session) = &mut this.session {
                    session.unfinished = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Takes the presets from the store again, keeping what is checked.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let ids = |list: &[usize]| -> Vec<_> {
            list.iter().map(|&p| self.presets[p].id.clone()).collect()
        };
        let (checked, unfolded) = (ids(&self.selected), ids(&self.unfolded));
        let cleared = !self.presets.is_empty() && self.selected.is_empty();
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
        self.selected = keep_selected(&checked, cleared, &self.presets);
        self.unfolded = (0..self.presets.len())
            .filter(|&p| unfolded.contains(&self.presets[p].id))
            .collect();
        self.reselect(cx);
        self.count(cx);
        if self.browsers.is_none() {
            self.detect_browsers(cx);
        }
    }

    /// Recomputes everything that follows from the checked presets.
    pub(super) fn reselect(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.selection = Arc::new(Selection::new(&self.presets, &self.selected, &self.scans));
        self.version += 1;
        self.hovered = None;
        self.hovered_panel = None;
        // Item numbers change with the selection.
        self.forget_content();
        self.rebuild_rows(cx);
    }

    /// Counts the checked presets, then what was never counted, and cancels the
    /// count before.
    pub(super) fn count(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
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
            self.find_inside(cx);
            return;
        }
        let (computer, dir) = (session.computer.clone(), session.dir.clone());
        let places = cx.background_spawn(async move { computer.places(&dir) });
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
        if self.running() {
            return true;
        }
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
            self.forget_content();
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
            self.find_inside(cx);
            self.log.say(format!(
                "Counted {} in {}",
                format::files(self.selection.files),
                format::plural(self.selection.entries.len() as u64, "item")
            ));
            cx.notify();
        }
        finished
    }

    /// Looks at the browsers off the interface thread. The first look is said in
    /// the log.
    pub(super) fn detect_browsers(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let computer = session.computer.clone();
        let detecting = cx.background_spawn(async move { computer.browsers() });
        cx.spawn(async move |this, cx| {
            let found = detecting.await;
            this.update(cx, |this, cx| {
                if this.browsers.is_none() && !found.is_empty() {
                    this.log.say(found_line(&found));
                }
                this.browsers = Some(found);
                this.count_choices(cx);
                cx.notify();
            })
        })
        .detach();
    }

    pub(super) fn session_mut(&mut self) -> Option<&mut Session> {
        self.session.as_mut()
    }
}

/// What a look at the browsers found, for the log.
fn found_line(browsers: &[Browser]) -> String {
    let profiles = browsers.iter().map(|browser| browser.profiles.len() as u64);
    let mut line = format!(
        "Found {} with {}",
        format::plural(browsers.len() as u64, "browser"),
        format::plural(profiles.sum(), "profile")
    );
    for browser in browsers {
        if browser
            .profiles
            .iter()
            .any(|profile| profile.running == Running::Open)
        {
            line += &format!(". {} is open", browser_name(&browser.id));
        }
    }
    line
}
