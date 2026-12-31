use std::path::Path;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Focusable as _, TestAppContext};

use super::super::super::app::Page;
use super::super::super::edit::tests::{
    empty_computer, open, preset, running_deletion, session, App_,
};
use super::super::super::gate::submit;
use super::super::super::modal::Modal;
use super::super::super::session::{gate, Gate, Session};
use super::PinAction;
use crate::core::faults::{self, Step};
use crate::core::pin::{Pin, Protection};
use crate::core::DataDir;

const PIN: &str = "123456";
const NEW: &str = "234567";
const WRONG: &str = "999999";

async fn settings(temp: &Path, cx: &mut TestAppContext) -> App_ {
    let session = session(temp, empty_computer(temp));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app
}

/// Types into the focused field and presses Enter, for each text.
fn type_in(app: &App_, cx: &mut TestAppContext, texts: &[&str]) {
    for text in texts {
        app.act(cx, |window, cx| {
            window.input(text, cx);
            window.press("enter", cx);
        });
    }
}

fn closed(app: &App_, cx: &mut TestAppContext) {
    app.wait(cx, |view| view.modal.is_none());
}

/// What the line under a field says.
fn line(app: &App_, cx: &mut TestAppContext, field: usize) -> String {
    let field = app.read(cx, |view| match &view.modal {
        Some(Modal::Pin(dialog)) => dialog.fields[field].clone(),
        _ => panic!("no PIN dialog"),
    });
    cx.update(|cx| field.read(cx).shown().unwrap_or_default().into())
}

fn answered(app: &App_, cx: &mut TestAppContext) {
    app.wait(
        cx,
        |view| !matches!(&view.modal, Some(Modal::Pin(dialog)) if dialog.busy),
    );
}

fn is_on(app: &App_, cx: &mut TestAppContext) -> bool {
    app.read(cx, |view| view.pin_on())
}

/// A new app on the same folder asks for the PIN and `pin` opens the presets.
fn opens_with(temp: &Path, pin: &str) {
    let session = Session::on(DataDir::new(temp.join("data")), empty_computer(temp));
    assert_eq!(gate(&session.pins, &session.presets), Gate::Locked);
    let pin = Pin::new(pin.to_owned()).unwrap();
    assert!(submit::unlock(&session.pins, &session.presets, pin).is_ok());
}

fn protection(app: &App_, cx: &mut TestAppContext) -> Protection {
    app.read(cx, |view| {
        view.session.as_ref().unwrap().pins.protection().unwrap()
    })
}

fn turn_on(app: &App_, cx: &mut TestAppContext) {
    app.click(cx, "setting-pin");
    type_in(app, cx, &[PIN, PIN]);
    closed(app, cx);
    assert!(is_on(app, cx));
}

#[gpui_kit::test]
async fn the_pin_is_turned_on_changed_and_turned_off(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = settings(temp.path(), cx).await;
    assert!(!is_on(&app, cx));

    app.click(cx, "setting-pin");
    let field = app.read(cx, |view| match &view.modal {
        Some(Modal::Pin(dialog)) => dialog.fields[0].clone(),
        _ => panic!("no PIN dialog"),
    });
    app.act(cx, |window, cx| {
        assert!(field.read(cx).input().focus_handle(cx).is_focused(window));
    });
    type_in(&app, cx, &[PIN, WRONG]);
    assert_eq!(line(&app, cx, 1), "The PINs are different");
    assert!(!is_on(&app, cx));
    assert_eq!(protection(&app, cx), Protection::Off);
    type_in(&app, cx, &[PIN, PIN]);
    closed(&app, cx);
    assert!(is_on(&app, cx));
    drop(app);

    let session = Session::on(
        DataDir::new(temp.path().join("data")),
        empty_computer(temp.path()),
    );
    assert_eq!(gate(&session.pins, &session.presets), Gate::Locked);
    let pin = Pin::new(PIN.to_owned()).unwrap();
    assert!(submit::unlock(&session.pins, &session.presets, pin).is_ok());
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app.read(cx, |view| assert_eq!(view.presets[0].name, "Sources"));

    app.click(cx, "setting-change-pin");
    type_in(&app, cx, &[PIN, NEW, WRONG]);
    assert_eq!(line(&app, cx, 2), "The PINs are different");
    // The current PIN is still typed, and the keyboard is in the new one.
    type_in(&app, cx, &[NEW, NEW]);
    closed(&app, cx);
    assert!(is_on(&app, cx));
    opens_with(temp.path(), NEW);

    app.click(cx, "setting-pin");
    type_in(&app, cx, &[NEW]);
    closed(&app, cx);
    assert!(!is_on(&app, cx));
    assert_eq!(protection(&app, cx), Protection::Off);
    assert!(!temp.path().join("data").join("vault.json").exists());
    app.read(cx, |view| assert_eq!(view.presets[0].name, "Sources"));
}

#[gpui_kit::test]
async fn cancel_and_escape_change_nothing(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = settings(temp.path(), cx).await;

    for on in [false, true] {
        if on {
            turn_on(&app, cx);
        }
        let mut openers = vec!["setting-pin"];
        if on {
            openers.push("setting-change-pin");
        }
        for opener in openers {
            app.click(cx, opener);
            app.act(cx, |window, cx| {
                window.input(PIN, cx);
                window.press("escape", cx);
            });
            app.read(cx, |view| assert!(view.modal.is_none()));
            app.click(cx, opener);
            app.click(cx, "pin-cancel");
            app.read(cx, |view| assert!(view.modal.is_none()));
            assert_eq!(is_on(&app, cx), on);
        }
    }
    drop(app);
    opens_with(temp.path(), PIN);
}

#[gpui_kit::test]
async fn a_wrong_pin_counts_and_waits_and_the_switch_stays(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = settings(temp.path(), cx).await;
    turn_on(&app, cx);

    app.click(cx, "setting-pin");
    type_in(&app, cx, &[WRONG]);
    answered(&app, cx);
    assert_eq!(line(&app, cx, 0), "Wrong PIN. 4 tries left");
    assert!(is_on(&app, cx));
    app.click(cx, "pin-cancel");

    // The same count in the other dialog.
    app.click(cx, "setting-change-pin");
    type_in(&app, cx, &[WRONG, NEW, NEW]);
    answered(&app, cx);
    assert_eq!(line(&app, cx, 0), "Wrong PIN. 3 tries left");
    for _ in 0..3 {
        type_in(&app, cx, &[WRONG, NEW, NEW]);
        answered(&app, cx);
    }
    assert!(line(&app, cx, 0).starts_with("Too many wrong tries. Wait "));
    assert!(is_on(&app, cx));
    assert_eq!(protection(&app, cx), Protection::On);
}

#[gpui_kit::test]
async fn a_failed_save_keeps_the_old_state_and_says_so(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = settings(temp.path(), cx).await;

    {
        let _fault = faults::fail(Step::Create, "pin.json");
        app.click(cx, "setting-pin");
        type_in(&app, cx, &[PIN, PIN]);
        answered(&app, cx);
        assert_eq!(line(&app, cx, 1), "Couldn't save the PIN");
        assert!(!is_on(&app, cx));
        app.click(cx, "pin-cancel");
    }
    turn_on(&app, cx);
    {
        let _fault = faults::fail(Step::Create, "vault.json");
        app.click(cx, "setting-change-pin");
        type_in(&app, cx, &[PIN, NEW, NEW]);
        answered(&app, cx);
        assert_eq!(
            line(&app, cx, 2),
            "Couldn't change the PIN. The old one still works"
        );
        app.click(cx, "pin-cancel");
    }
    {
        let _fault = faults::fail(Step::Create, "pin_enabled");
        app.click(cx, "setting-pin");
        type_in(&app, cx, &[PIN]);
        answered(&app, cx);
        assert_eq!(
            line(&app, cx, 0),
            "Couldn't turn off the PIN. It is still on"
        );
        assert!(is_on(&app, cx));
    }
    drop(app);
    opens_with(temp.path(), PIN);
}

#[gpui_kit::test]
async fn a_second_press_does_nothing_while_the_core_works(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = settings(temp.path(), cx).await;
    turn_on(&app, cx);

    app.click(cx, "setting-change-pin");
    type_in(&app, cx, &[PIN, NEW]);
    app.act(cx, |window, cx| window.input(NEW, cx));
    app.update(cx, |view, window, cx| {
        view.submit_pin_dialog(window, cx);
        view.submit_pin_dialog(window, cx);
        // Neither another page nor a second dialog gets in the way.
        view.show(Page::Files, cx);
        view.open_pin_dialog(PinAction::TurnOff, window, cx);
        assert!(matches!(&view.modal, Some(Modal::Pin(dialog)) if dialog.busy));
    });
    closed(&app, cx);
    app.read(cx, |view| assert_eq!(view.settings_page.pin_note, None));
    drop(app);
    opens_with(temp.path(), NEW);
}

#[gpui_kit::test]
async fn nothing_changes_while_a_deletion_runs(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let app = settings(temp.path(), cx).await;

    app.click(cx, "setting-pin");
    app.act(cx, |window, cx| window.input(PIN, cx));
    app.act(cx, |window, cx| window.press("enter", cx));
    app.act(cx, |window, cx| window.input(PIN, cx));
    app.update(cx, |view, window, cx| {
        view.deletion = Some(running_deletion(view));
        view.submit_pin_dialog(window, cx);
        assert!(matches!(&view.modal, Some(Modal::Pin(dialog)) if !dialog.busy));
        view.close_modal(window, cx);
        view.open_pin_dialog(PinAction::TurnOn, window, cx);
        assert!(view.modal.is_none());
    });
    assert_eq!(protection(&app, cx), Protection::Off);
}
