//! The message for a start that ends without a window. Everything that fails
//! later is shown in the window.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

const TITLE: &str = "KnockKnock couldn't start";
const LOG_NAME: &str = "knockknock-startup-error.log";

static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);

/// A missing display or graphics driver ends in a panic before the window is
/// there, and a release build has no console that would show it.
pub fn watch() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        usual(panic);
        if !WINDOW_OPEN.load(Ordering::Relaxed) {
            exit(&panic.to_string());
        }
    }));
}

pub fn window_opened() {
    WINDOW_OPEN.store(true, Ordering::Relaxed);
}

/// Writes the reason down and to the terminal first: the message itself needs a
/// desktop that may be what is missing.
pub fn exit(reason: &str) -> ! {
    // A panic while this message is shown must not lead back here.
    window_opened();
    let log = std::env::temp_dir().join(LOG_NAME);
    let written = std::fs::File::create(&log)
        .and_then(|mut file| writeln!(file, "{TITLE}\n\n{reason}"))
        .is_ok();
    let text = text(reason, written.then_some(log.as_path()));
    let _ = writeln!(std::io::stderr(), "{TITLE}\n\n{text}");
    let _ = native_dialog::DialogBuilder::message()
        .set_title(TITLE)
        .set_text(text)
        .set_level(native_dialog::MessageLevel::Error)
        .alert()
        .show();
    std::process::exit(1);
}

fn text(reason: &str, log: Option<&std::path::Path>) -> String {
    let mut text = format!("The window couldn't be opened. Nothing was deleted.\n\n{reason}");
    if let Some(log) = log {
        text.push_str(&format!("\n\nSaved in {}", log.display()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_names_the_reason_and_only_a_log_that_exists() {
        let log = std::path::Path::new("start.log");
        assert!(text("no display", Some(log)).ends_with("no display\n\nSaved in start.log"));
        assert!(text("no display", None).ends_with("no display"));
    }
}
