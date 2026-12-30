//! The clipboard as an item of a preset, from the review to the report.

use super::*;
use crate::ui::confirm::Stage;

/// The gpui test clipboard stands in for the system's; the real one is never
/// touched.
fn copy_something(cx: &mut TestAppContext) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("secret".into()));
}

fn clipboard_text(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

async fn opened_with_clipboard(session: Session, cx: &mut TestAppContext) -> App_ {
    let app = open(session, cx).await;
    app.wait(cx, |view| !view.selection.entries.is_empty());
    copy_something(cx);
    app
}

fn shown_lines(app: &App_, cx: &mut TestAppContext) -> (String, Vec<String>) {
    app.read(cx, |view| match view.confirm().map(|c| &c.stage) {
        Some(Stage::Ready(shown)) => (
            shown.subtitle.clone(),
            shown.lines.iter().map(|line| line.text.clone()).collect(),
        ),
        _ => panic!("no review"),
    })
}

#[gpui_kit::test]
async fn a_preset_of_the_clipboard_alone_clears_it_and_says_so(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Paste", vec![crate::core::vault::Item::Clipboard]);
    let app = opened_with_clipboard(session, cx).await;

    ask(&app, cx);
    assert_eq!(title(&app, cx), "Delete 1 item?");
    let (subtitle, lines) = shown_lines(&app, cx);
    assert_eq!(subtitle, "Paste, 1 item. This can't be undone.");
    assert_eq!(lines, ["Clipboard, not its history or synced copies"]);
    let offered = app.read(cx, |view| match &view.confirm().unwrap().stage {
        Stage::Ready(shown) => shown.review.free_space_cleanup_offered(),
        _ => panic!("no review"),
    });
    assert!(!offered, "no drive is involved");
    assert_eq!(clipboard_text(cx).as_deref(), Some("secret"), "a review");

    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);

    assert_ne!(clipboard_text(cx).as_deref(), Some("secret"));
    assert_eq!(report_heading(&app, cx), "Clipboard cleared");
    assert!(report_lines(&app, cx).is_empty());
}

#[gpui_kit::test]
async fn a_clipboard_beside_files_is_cleared_with_them(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = fixture.session();
    preset(&session, "Paste", vec![crate::core::vault::Item::Clipboard]);
    let app = opened_with_clipboard(session, cx).await;
    app.update(cx, |view, _, cx| {
        view.selected = vec![0, 1];
        view.reselect(cx);
    });
    app.wait(cx, |view| view.selection.files == 2);

    ask(&app, cx);
    assert_eq!(title(&app, cx), "Delete 2 files?");
    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);

    assert_ne!(clipboard_text(cx).as_deref(), Some("secret"));
    assert_eq!(report_heading(&app, cx), "Deleted");
    assert!(report_notes(&app, cx).contains(&"Clipboard cleared".to_owned()));
    assert!(fixture.neighbour.exists());
}

#[gpui_kit::test]
async fn a_wrong_pin_or_cancel_leaves_the_clipboard(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = fixture.session_with_pin();
    let id = session.presets.presets()[0].id.clone();
    let _ = session
        .presets
        .add(&id, vec![crate::core::vault::Item::Clipboard])
        .unwrap();
    let app = opened_with_clipboard(session, cx).await;

    ask(&app, cx);
    enter_pin(&app, cx, "000000");
    app.click(cx, "confirm-delete");
    app.wait(cx, |view| view.confirm().is_some_and(|c| !c.starting));
    assert_eq!(clipboard_text(cx).as_deref(), Some("secret"));

    app.update(cx, |view, window, cx| view.cancel_confirm(window, cx));
    assert_eq!(clipboard_text(cx).as_deref(), Some("secret"));
    assert!(fixture.untouched());
}
