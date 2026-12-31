use gpui_kit::Context;

use super::super::app::Shredder;
use super::copy;

/// False while a deletion runs, so closing does not end it without the PIN
/// that Stop asks for, in the middle of a file.
pub fn may_close(this: &mut Shredder, cx: &mut Context<Shredder>) -> bool {
    if this.running() {
        this.tell(copy::STOP_DELETION_FIRST, cx);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::super::edit::tests::{
        empty_computer, file, open, path_item, preset, running_deletion, session,
    };
    use super::copy;
    use super::may_close;
    use crate::core::vault::PathKind;
    use gpui_kit::TestAppContext;
    use tempfile::tempdir;

    #[gpui_kit::test]
    async fn a_running_deletion_keeps_the_window(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let kept = file(dir.path(), "court.txt");
        let session = session(dir.path(), empty_computer(dir.path()));
        preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
        let app = open(session, cx).await;
        app.wait(cx, |view| !view.selection.entries.is_empty());

        app.update(cx, |view, _, _| {
            view.deletion = Some(running_deletion(view));
        });
        let allowed = app.update(cx, |view, _, cx| may_close(view, cx));
        assert!(!allowed);
        app.read(cx, |view| {
            assert!(view.deletion.is_some());
            assert_eq!(
                view.notice.as_ref().map(|s| s.as_ref()),
                Some(copy::STOP_DELETION_FIRST)
            );
        });
    }

    #[gpui_kit::test]
    async fn an_idle_window_may_close(cx: &mut TestAppContext) {
        let dir = tempdir().unwrap();
        let session = session(dir.path(), empty_computer(dir.path()));
        preset(&session, "Sources", Vec::new());
        let app = open(session, cx).await;
        let allowed = app.update(cx, |view, _, cx| may_close(view, cx));
        assert!(allowed);
        app.read(cx, |view| assert!(view.notice.is_none()));
    }
}
