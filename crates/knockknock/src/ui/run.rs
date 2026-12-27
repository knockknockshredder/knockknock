//! The fake run: start, stop, progress, and frame ticking.

use std::time::Instant;

use gpui_kit::{Context, ScrollStrategy, Window};

use super::app::Shredder;
use super::format;
use super::list::{Row, Tab};
use crate::fake::{self, Outcome};

/// Seconds the fake run takes, as in the design's prototype.
const RUN_SECONDS: f64 = 7.;
/// A longer pause between two frames counts as this much, so a hidden window
/// does not jump ahead.
const LONGEST_FRAME: f64 = 0.05;
/// Speed of the clock the running file animates by.
const CLOCK_RATE: f64 = 1.6;

#[derive(Clone, Copy)]
pub struct Run {
    /// From 0 to 1.
    pub(super) progress: f64,
    last_frame: Instant,
    pub(super) stopped: bool,
}

#[derive(Clone, Copy)]
pub enum Mode {
    Ready,
    Running(Run),
    Done(Run),
}

impl Shredder {
    pub(super) fn start_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.files == 0 || !matches!(self.mode, Mode::Ready) {
            return;
        }
        self.mode = Mode::Running(Run {
            progress: 0.,
            last_frame: Instant::now(),
            stopped: false,
        });
        self.clock = 0.;
        self.hovered = None;
        self.filter.tab = Tab::All;
        let closes = self.selection.items.iter().enumerate().any(|(i, _)| {
            self.selection.item(&self.presets, i).note == Some(fake::Note::WillClose)
        });
        if closes {
            self.log.say("Closed Google Chrome");
        }
        self.log.say(format!(
            "Overwriting {}",
            format::files(self.selection.files)
        ));
        self.log.start_run();
        self.rebuild_rows(cx);
        self.request_frame(window, cx);
    }

    fn finish_run(&mut self, mut run: Run, stopped: bool, cx: &mut Context<Self>) {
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
        for i in 0..self.selection.items.len() {
            let item = self.selection.item(&self.presets, i);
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
        let mut more = self.light.step(self.reduce_motion);
        if let Mode::Running(mut run) = self.mode {
            let now = Instant::now();
            let passed = now
                .duration_since(run.last_frame)
                .as_secs_f64()
                .min(LONGEST_FRAME);
            run.last_frame = now;
            run.progress = (run.progress + passed / RUN_SECONDS).min(1.);
            if !self.reduce_motion {
                self.clock += passed * CLOCK_RATE;
            }
            self.mode = Mode::Running(run);
            self.follow_run();
            if run.progress >= 1. {
                self.finish_run(run, false, cx);
            } else {
                more = true;
            }
        }
        cx.notify();
        if more {
            self.request_frame(window, cx);
        }
    }

    /// Keeps the current item and the newest log line in view.
    fn follow_run(&mut self) {
        let item = self.selection.item_of_file(self.current_file());
        if let Some(n) = self.rows.iter().position(|row| *row == Row::Item(item)) {
            self.list_scroll.scroll_to_item(n, ScrollStrategy::Center);
        }
        // Leave the log alone once the user has scrolled up in it.
        if self.log_open && self.log_scroll.is_scrolled_to_end() != Some(false) {
            self.log_scroll.scroll_to_bottom();
        }
    }
}
