//! The button and its dialog on temporary folders. A stand-in answers for the
//! administrator prompt, so none is ever opened.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{InputEvent as _, MouseDownEvent, MouseUpEvent, TestAppContext};

use super::super::edit::tests::{
    empty_computer, file, open, path_item, preset, running_deletion, session, App_,
};
use super::super::modal::Modal;
use super::super::report::tests::{item_result, reported};
use super::super::session::Session;
use super::{DECLINED, LOSES, RESTARTS};
use crate::core::computer::Computer;
use crate::core::elevation::RestartError;
use crate::core::pin::Pin;
use crate::core::run::{FileFailureDto, Finished, RootStatus};
use crate::core::scan::FailureReason;
use crate::core::test_dir::temp_dir;
use crate::core::vault::PathKind;
use crate::core::DataDir;

fn with_preset(session: Session, dir: &Path) -> Session {
    let kept = file(dir, "files/a.txt");
    preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
    session
}

/// Presets only in memory.
fn without_pin(dir: &Path, computer: Computer) -> Session {
    with_preset(session(dir, computer), dir)
}

fn with_pin(dir: &Path, computer: Computer) -> Session {
    let session = Session::on(DataDir::new(dir.join("data")), computer);
    let pin = Pin::new("135790".to_owned()).unwrap();
    session.presets.turn_on(pin).unwrap();
    with_preset(session, dir)
}

async fn opened(session: Session, cx: &mut TestAppContext) -> App_ {
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.files > 0);
    app
}

/// A run in which one item was refused with `reason`.
fn refused(reason: FailureReason) -> Finished {
    let mut item = item_result();
    item.status = RootStatus::Failed;
    item.failures.push(FileFailureDto {
        path: item.requested_path.clone(),
        reason,
        content_overwritten: false,
        detail: String::new(),
    });
    reported(vec![item])
}

fn finish(app: &App_, cx: &mut TestAppContext, reason: FailureReason) {
    app.update(cx, |view, window, cx| {
        view.deletion = Some(running_deletion(view));
        view.finish_deletion(refused(reason), window, cx);
    });
}

fn shown(app: &App_, cx: &mut TestAppContext, id: &'static str) -> bool {
    let mut found = false;
    app.act(cx, |window, _| found = window.try_find(id).is_some());
    found
}

/// What the open dialog says, and its line; `None` without the dialog.
fn dialog(app: &App_, cx: &mut TestAppContext) -> Option<(&'static str, Option<String>, bool)> {
    app.read(cx, |view| match &view.modal {
        Some(Modal::Elevate(dialog)) => Some((
            if dialog.loses { LOSES } else { RESTARTS },
            dialog.note.as_ref().map(|(text, _)| text.to_string()),
            dialog.busy,
        )),
        _ => None,
    })
}

#[gpui_kit::test]
async fn offered_only_for_a_refused_item_and_where_the_system_allows(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    let app = opened(without_pin(dir.path(), computer.clone()), cx).await;

    // A folder has no restart.
    finish(&app, cx, FailureReason::PermissionDenied);
    assert!(!shown(&app, cx, "retry-admin"));

    computer.stand_in_prompt();
    finish(&app, cx, FailureReason::InUse);
    assert!(!shown(&app, cx, "retry-admin"));
    finish(&app, cx, FailureReason::PermissionDenied);
    assert!(shown(&app, cx, "retry-admin"));
}

#[gpui_kit::test]
async fn the_answer_for_an_old_run_does_not_reach_a_newer_one(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    computer.stand_in_prompt();
    let app = opened(without_pin(dir.path(), computer), cx).await;
    app.update(cx, |view, window, cx| {
        view.deletion = Some(running_deletion(view));
        view.finish_deletion(refused(FailureReason::PermissionDenied), window, cx);
        // Before the answer is there.
        view.deletion = Some(running_deletion(view));
    });

    app.read(cx, |view| {
        assert!(view.deletion.as_ref().unwrap().admin.end.is_none());
    });
}

#[gpui_kit::test]
async fn cancel_escape_and_a_double_click_start_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    let prompt = computer.stand_in_prompt();
    let app = opened(with_pin(dir.path(), computer), cx).await;
    finish(&app, cx, FailureReason::PermissionDenied);

    app.click(cx, "retry-admin");
    assert_eq!(dialog(&app, cx), Some((RESTARTS, None, false)));
    // Cancel has the focus.
    app.act(cx, |window, cx| window.press("enter", cx));
    assert_eq!(dialog(&app, cx), None);

    app.click(cx, "retry-admin");
    app.act(cx, |window, cx| window.press("escape", cx));
    assert_eq!(dialog(&app, cx), None);

    app.click(cx, "retry-admin");
    app.click(cx, "elevate-cancel");
    assert_eq!(dialog(&app, cx), None);

    app.act(cx, |window, cx| window.double_click("retry-admin", cx));
    assert!(dialog(&app, cx).is_some_and(|(_, _, busy)| !busy));
    // The second click of a double click, landing on the confirm button.
    app.act(cx, |window, cx| {
        let position = window.find("elevate-confirm").bounds().center();
        let down = MouseDownEvent {
            position,
            click_count: 2,
            ..Default::default()
        };
        window.dispatch_event(down.to_platform_input(), cx);
        window.render_frame(cx);
        let up = MouseUpEvent {
            position,
            click_count: 2,
            ..Default::default()
        };
        window.dispatch_event(up.to_platform_input(), cx);
    });
    assert!(dialog(&app, cx).is_some_and(|(_, _, busy)| !busy));
    assert_eq!(prompt.asked.load(Ordering::SeqCst), 0);
    // A single click does confirm, so the double one did reach the button.
    app.click(cx, "elevate-confirm");
    assert_eq!(prompt.asked.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
async fn confirming_asks_once_and_the_dialog_stays(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    let prompt = computer.stand_in_prompt();
    let app = opened(with_pin(dir.path(), computer), cx).await;
    finish(&app, cx, FailureReason::PermissionDenied);
    app.click(cx, "retry-admin");

    app.update(cx, |view, window, cx| match &view.modal {
        Some(Modal::Elevate(dialog)) => dialog.confirm_focus.clone().focus(window, cx),
        _ => panic!("no dialog"),
    });
    app.act(cx, |window, cx| {
        window.press("enter", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        window.click("elevate-confirm", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("elevate-cancel", cx);
    });

    assert_eq!(prompt.asked.load(Ordering::SeqCst), 1);
    // Busy until the app is gone.
    assert_eq!(dialog(&app, cx), Some((RESTARTS, None, true)));
}

#[gpui_kit::test]
async fn without_a_pin_the_loss_is_confirmed_first(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    let prompt = computer.stand_in_prompt();
    let app = opened(without_pin(dir.path(), computer), cx).await;
    finish(&app, cx, FailureReason::PermissionDenied);

    app.click(cx, "retry-admin");

    assert_eq!(dialog(&app, cx), Some((LOSES, None, false)));
    assert_eq!(prompt.asked.load(Ordering::SeqCst), 0);
    app.click(cx, "elevate-confirm");
    assert_eq!(prompt.asked.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
async fn a_declined_or_failed_prompt_keeps_the_app_and_the_report(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    let prompt: Arc<_> = computer.stand_in_prompt();
    let app = opened(with_pin(dir.path(), computer), cx).await;
    finish(&app, cx, FailureReason::PermissionDenied);
    app.click(cx, "retry-admin");

    *prompt.answer.lock().unwrap() = Some(RestartError::Declined);
    app.click(cx, "elevate-confirm");
    assert_eq!(
        dialog(&app, cx),
        Some((RESTARTS, Some(DECLINED.to_owned()), false))
    );

    *prompt.answer.lock().unwrap() = Some(RestartError::Failed("no".to_owned()));
    app.click(cx, "elevate-confirm");
    let line = dialog(&app, cx).and_then(|(_, note, _)| note);
    assert_eq!(line.as_deref(), Some("Couldn't restart as administrator."));

    assert_eq!(prompt.asked.load(Ordering::SeqCst), 2);
    app.click(cx, "elevate-cancel");
    app.read(cx, |view| {
        assert!(view.deletion.as_ref().is_some_and(|d| d.report.is_some()));
    });
    assert!(shown(&app, cx, "retry-admin"));
}
