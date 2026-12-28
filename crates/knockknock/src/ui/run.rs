//! Frame scheduling and following the real run's working item in the list.

use gpui_kit::{Context, ScrollStrategy, Window};

use super::app::Shredder;
use super::list::Row;

impl Shredder {
    // Frames. Nothing asks for one while the pointer rests and no run goes on.

    pub(super) fn request_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.frame_requested {
            self.frame_requested = true;
            cx.on_next_frame(window, Self::step_frame);
        }
    }

    fn step_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame_requested = false;
        let more = self.light.step(self.reduce_motion);
        cx.notify();
        if more {
            self.request_frame(window, cx);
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
