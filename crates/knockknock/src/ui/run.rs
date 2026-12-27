//! What the screen shows of a run: its state and its counts. Nothing in the app
//! starts one yet; the self-check of a `driver` build moves a made-up one.

use std::time::Instant;

use gpui_kit::{Context, ScrollStrategy, Window};

use super::app::Shredder;
use super::format;
use super::list::Row;
use super::model::Outcome;

#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "driver"), allow(dead_code))]
pub struct Run {
    /// From 0 to 1.
    pub(super) progress: f64,
    pub(super) last_frame: Instant,
    pub(super) stopped: bool,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "driver"), allow(dead_code))]
pub enum Mode {
    Ready,
    Running(Run),
    Done(Run),
}

impl Shredder {
    pub(super) fn finish_run(&mut self, mut run: Run, stopped: bool, cx: &mut Context<Self>) {
        run.stopped = stopped;
        self.mode = Mode::Done(run);
        let (done, failed, waiting) = self.tally();
        let mut text = format!(
            "{}: {} overwritten",
            if stopped { "Stopped" } else { "Finished" },
            format::files(done)
        );
        if failed > 0 {
            text += &format!(", {} not deleted", format::count(failed));
        }
        if waiting > 0 {
            text += &format!(", {} not started", format::count(waiting));
        }
        self.log.say(text);
        cx.notify();
    }

    pub(super) fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Mode::Running(run) = self.mode {
            self.finish_run(run, true, cx);
        }
    }

    /// Files overwritten, not deleted and not reached by the run.
    pub(super) fn tally(&self) -> (u64, u64, u64) {
        let front = self.front().unwrap_or(0.) + 0.001;
        let (mut done, mut failed, mut waiting) = (0, 0, 0);
        for i in 0..self.selection.entries.len() {
            let item = self.selection.entry(i);
            if front < (self.selection.files_before(i) + item.files) as f64 {
                waiting += item.files;
            } else if item.outcome == Outcome::NotDeleted {
                failed += item.files;
            } else {
                done += item.files;
            }
        }
        (done, failed, waiting)
    }

    // Frames. Nothing asks for one while the pointer rests and no run goes on.

    pub(super) fn request_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.frame_requested {
            self.frame_requested = true;
            cx.on_next_frame(window, Self::step_frame);
        }
    }

    fn step_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame_requested = false;
        #[allow(unused_mut)]
        let mut more = self.light.step(self.reduce_motion);
        #[cfg(feature = "driver")]
        if let Mode::Running(run) = self.mode {
            more |= self.step_run(run, cx);
        }
        cx.notify();
        if more {
            self.request_frame(window, cx);
        }
    }

    /// Keeps the current item and the newest log line in view.
    #[cfg_attr(not(feature = "driver"), allow(dead_code))]
    pub(super) fn follow_run(&mut self) {
        let item = self.selection.item_of_file(self.current_file());
        if let Some(n) = self.rows.iter().position(|row| *row == Row::Item(item)) {
            self.list_scroll.scroll_to_item(n, ScrollStrategy::Center);
        }
        // Leave the log alone once the user has scrolled up in it.
        if self.log_open && self.log_scroll.is_scrolled_to_end() != Some(false) {
            self.log_scroll.scroll_to_bottom();
        }
    }

    /// Follows the real run's working item once per item change.
    pub(super) fn follow_real_run(&mut self) {
        if self.log_open && self.log_scroll.is_scrolled_to_end() != Some(false) {
            self.log_scroll.scroll_to_bottom();
        }
        if !self.follow_deletion {
            return;
        }
        let Some(deletion) = self.shown_deletion() else {
            return;
        };
        if !deletion.running() {
            return;
        }
        let Some(item) = deletion.progress.working_item() else {
            return;
        };
        if self.followed_item == Some(item) {
            return;
        }
        self.followed_item = Some(item);
        if let Some(n) = self.rows.iter().position(|row| *row == Row::Item(item)) {
            self.list_scroll.scroll_to_item(n, ScrollStrategy::Center);
        }
    }
}
