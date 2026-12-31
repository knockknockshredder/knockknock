use gpui::SystemNotification;
use gpui_kit::{Context, SharedString, Window};

use super::super::app::Shredder;
use super::super::report::{Group, Report};
use super::copy::{notification_body, notification_title, EndCounts};
use crate::core::run::{End, Finished};

/// Tells the end of a deletion when the window is not active. Counts only, never
/// a path or file name: notifications stay in the system's history.
pub fn notify_end_if_background(
    finished: &Finished,
    clipboard: Option<bool>,
    window: &Window,
    cx: &mut Context<Shredder>,
) {
    if window.is_window_active() {
        return;
    }
    let report = Report::new(finished, clipboard);
    let unknown = match &finished.end {
        End::Broke { unknown, .. } => unknown.len() as u64,
        _ => 0,
    };
    let counts = EndCounts {
        overwritten: report.files(Group::Overwritten),
        not_deleted: report.files_stayed().saturating_sub(unknown),
        not_started: report.files(Group::NotStarted),
        may_be_recoverable: report.files(Group::MayBeRecoverable),
        unknown,
        clipboard,
        stopped: report.stopped,
    };
    cx.show_system_notification(SystemNotification {
        tag: SharedString::from("deletion-end"),
        title: SharedString::from(notification_title(counts)),
        body: SharedString::from(notification_body(counts)),
        actions: Vec::new(),
    });
}
