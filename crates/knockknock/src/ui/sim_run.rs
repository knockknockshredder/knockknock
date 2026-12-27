//! A made-up run for the self-check: it moves the map, the list and the log as
//! a deletion would and touches no file. Stage 3e replaces it with the events of
//! a real run. Only built with the `driver` feature.

use std::time::Instant;

use gpui_kit::{Context, Window};

use super::app::Shredder;
use super::format;
use super::list::Tab;
use super::run::{Mode, Run};

/// Seconds the made-up run takes, as in the design's prototype.
const RUN_SECONDS: f64 = 7.;
/// A longer pause between two frames counts as this much, so a hidden window
/// does not jump ahead.
const LONGEST_FRAME: f64 = 0.05;
/// Speed of the clock the running file animates by.
const CLOCK_RATE: f64 = 1.6;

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
        self.log.say(format!(
            "Simulating {}",
            format::files(self.selection.files)
        ));
        self.log.start_run();
        self.rebuild_rows(cx);
        self.request_frame(window, cx);
    }

    /// One frame of the made-up run. `true` while more are needed.
    pub(super) fn step_run(&mut self, mut run: Run, cx: &mut Context<Self>) -> bool {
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
        }
        run.progress < 1.
    }
}
