// Texts that appear outside the window. Keeping them here keeps UI prose out of
// the deletion logic and out of platform code.

pub const TOOLTIP: &str = "KnockKnock";
pub const DELETE_SELECTED: &str = "Delete selected";
pub const CLEAR_CLIPBOARD: &str = "Clear clipboard";
pub const SHOW_WINDOW: &str = "Show KnockKnock";
pub const SETTINGS: &str = "Settings";
pub const QUIT: &str = "Quit";

pub const STOP_DELETION_FIRST: &str = "Stop the deletion first";

pub const NOTIFY_FINISHED: &str = "Deletion finished";
pub const NOTIFY_STOPPED: &str = "Deletion stopped";
pub const NOTIFY_PROBLEMS: &str = "Deletion finished with problems";

pub const CLIPBOARD_CLEARED: &str = "Clipboard cleared";
pub const CLIPBOARD_NOT_CLEARED: &str = "Couldn't clear the clipboard";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndCounts {
    pub overwritten: u64,
    pub not_deleted: u64,
    pub not_started: u64,
    pub may_be_recoverable: u64,
    pub unknown: u64,
    /// Whether the clipboard was emptied; None when the run had none.
    pub clipboard: Option<bool>,
    pub stopped: bool,
}

impl EndCounts {
    pub fn has_problems(self) -> bool {
        self.not_deleted > 0
            || self.not_started > 0
            || self.may_be_recoverable > 0
            || self.unknown > 0
            || self.clipboard == Some(false)
    }
}

pub fn notification_title(counts: EndCounts) -> &'static str {
    if counts.stopped {
        NOTIFY_STOPPED
    } else if counts.has_problems() {
        NOTIFY_PROBLEMS
    } else {
        NOTIFY_FINISHED
    }
}

/// Body: counts only, never a path or file name (notifications stay in the
/// system's history).
pub fn notification_body(counts: EndCounts) -> String {
    let mut parts = Vec::new();
    if let Some(cleared) = counts.clipboard {
        let text = if cleared {
            CLIPBOARD_CLEARED
        } else {
            CLIPBOARD_NOT_CLEARED
        };
        parts.push(text.to_owned());
    }
    if counts.overwritten > 0 {
        parts.push(files(counts.overwritten, "overwritten"));
    }
    if counts.may_be_recoverable > 0 {
        parts.push(files(counts.may_be_recoverable, "may be recoverable"));
    }
    if counts.not_deleted > 0 {
        parts.push(files(counts.not_deleted, "not deleted"));
    }
    if counts.not_started > 0 {
        parts.push(files(counts.not_started, "not started"));
    }
    if counts.unknown > 0 {
        parts.push(files(counts.unknown, "unknown"));
    }
    if parts.is_empty() {
        "No files were processed".into()
    } else {
        parts.join(", ")
    }
}

fn files(n: u64, what: &str) -> String {
    format!("{} {what}", super::super::format::files(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> EndCounts {
        EndCounts {
            overwritten: 0,
            not_deleted: 0,
            not_started: 0,
            may_be_recoverable: 0,
            unknown: 0,
            clipboard: None,
            stopped: false,
        }
    }

    #[test]
    fn the_tray_says_what_it_does() {
        assert_eq!(
            [
                TOOLTIP,
                DELETE_SELECTED,
                CLEAR_CLIPBOARD,
                SHOW_WINDOW,
                SETTINGS,
                QUIT,
                STOP_DELETION_FIRST,
                CLIPBOARD_CLEARED,
                CLIPBOARD_NOT_CLEARED,
            ],
            [
                "KnockKnock",
                "Delete selected",
                "Clear clipboard",
                "Show KnockKnock",
                "Settings",
                "Quit",
                "Stop the deletion first",
                "Clipboard cleared",
                "Couldn't clear the clipboard",
            ]
        );
    }

    #[test]
    fn finished_without_problems() {
        let c = EndCounts {
            overwritten: 12_656,
            ..counts()
        };
        assert_eq!(notification_title(c), "Deletion finished");
        assert_eq!(notification_body(c), "12,656 files overwritten");
    }

    #[test]
    fn stopped_is_said() {
        let c = EndCounts {
            overwritten: 1,
            stopped: true,
            ..counts()
        };
        assert_eq!(notification_title(c), "Deletion stopped");
    }

    #[test]
    fn problems_are_said() {
        let c = EndCounts {
            overwritten: 12_656,
            not_deleted: 3,
            ..counts()
        };
        assert_eq!(notification_title(c), "Deletion finished with problems");
        assert_eq!(
            notification_body(c),
            "12,656 files overwritten, 3 files not deleted"
        );
    }

    #[test]
    fn every_problem_kind_is_counted() {
        let c = EndCounts {
            overwritten: 1,
            may_be_recoverable: 2,
            not_deleted: 3,
            not_started: 4,
            unknown: 5,
            clipboard: None,
            stopped: false,
        };
        assert_eq!(
            notification_body(c),
            "1 file overwritten, 2 files may be recoverable, 3 files not deleted, 4 files not started, 5 files unknown"
        );
        assert!(c.has_problems());
    }

    #[test]
    fn a_clipboard_alone_is_never_zero_files() {
        let cleared = EndCounts {
            clipboard: Some(true),
            ..counts()
        };
        assert_eq!(notification_title(cleared), "Deletion finished");
        assert_eq!(notification_body(cleared), "Clipboard cleared");

        let stayed = EndCounts {
            clipboard: Some(false),
            ..counts()
        };
        assert_eq!(
            notification_title(stayed),
            "Deletion finished with problems"
        );
        assert_eq!(notification_body(stayed), "Couldn't clear the clipboard");
    }

    #[test]
    fn empty_run_is_plain() {
        assert_eq!(notification_body(counts()), "No files were processed");
    }
}
