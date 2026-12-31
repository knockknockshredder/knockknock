//! What the window does around a run, on temporary folders only.

use std::fs;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::TestAppContext;

use super::super::app::Page;
use super::super::confirm::Stage;
use super::super::edit::tests::{
    empty_computer, file, open, path_item, preset, running_deletion, session,
};
use super::super::report::tests::{item_result, reported};
use super::super::session::Session;
use crate::core::computer::{Browser, Computer, Profile, Running};
use crate::core::pin::Pin;
use crate::core::test_dir::temp_dir;
use crate::core::vault::{Item, PathKind};
use crate::core::DataDir;

const PIN: &str = "135790";

#[gpui_kit::test]
async fn a_list_not_saved_after_a_run_can_be_saved_again(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let data = dir.path().join("data");
    let chosen = file(dir.path(), "files/a.txt");
    let session = Session::on(DataDir::new(&data), empty_computer(dir.path()));
    let pin = || Pin::new(PIN.to_owned()).unwrap();
    session.presets.turn_on(pin()).unwrap();
    preset(
        &session,
        "Sources",
        vec![path_item(&chosen, PathKind::File)],
    );
    session.presets.flush().unwrap();
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.files > 0);
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.confirm()
            .is_some_and(|confirm| !matches!(confirm.stage, Stage::Checking))
    });
    // A folder where the file should be cannot be written.
    let vault = data.join("vault.json");
    fs::remove_file(&vault).unwrap();
    fs::create_dir(&vault).unwrap();

    app.act(cx, |window, cx| window.input(PIN, cx));
    app.click(cx, "confirm-delete");
    app.wait(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| !d.running())
    });

    assert!(!chosen.exists());
    app.read(cx, |view| assert!(view.save_failed));
    app.click(cx, "save-again");
    app.read(cx, |view| assert!(view.save_failed));
    fs::remove_dir(&vault).unwrap();
    app.click(cx, "save-again");
    app.read(cx, |view| {
        assert!(!view.save_failed);
        assert!(!view.session.as_ref().unwrap().presets.has_unsaved());
    });
    assert!(vault.is_file());
}

/// GPUI makes the click itself; a key handler beside it would act twice.
#[gpui_kit::test]
async fn enter_and_space_press_a_title_bar_button_once(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let session = Session::on(
        DataDir::new(dir.path().join("data")),
        empty_computer(dir.path()),
    );
    let app = open(session, cx).await;
    let settings = |cx: &mut TestAppContext| app.read(cx, |view| view.page == Page::Settings);
    // The gear is the fourth stop; Enter on those before it opens nothing.
    for _ in 0..4 {
        app.act(cx, |window, cx| window.press("tab", cx));
        app.act(cx, |window, cx| window.press("enter", cx));
        if settings(cx) {
            break;
        }
    }
    assert!(
        settings(cx),
        "Enter opens the settings and leaves them open"
    );
    app.act(cx, |window, cx| window.press("space", cx));
    assert!(!settings(cx));
}

#[gpui_kit::test]
async fn the_confirmation_says_which_browsers_close_and_how_far(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let profile = dir.path().join("profile");
    file(&profile, "places.sqlite");
    let browser = Browser {
        id: "firefox".to_owned(),
        profiles: vec![Profile {
            path: profile.clone(),
            running: Running::Open,
        }],
    };
    let computer = Computer::standing_in(dir.path(), vec![browser], Vec::new()).unwrap();
    let session = session(dir.path(), computer);
    let item = Item::BrowserProfile {
        browser_id: "firefox".to_owned(),
        profile_path: profile.to_string_lossy().into_owned(),
    };
    preset(&session, "Sources", vec![item]);
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.files > 0);
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.confirm()
            .is_some_and(|confirm| !matches!(confirm.stage, Stage::Checking))
    });

    app.read(cx, |view| {
        let Stage::Ready(shown) = &view.confirm().unwrap().stage else {
            panic!("nothing to confirm");
        };
        let texts: Vec<&str> = shown.lines.iter().map(|line| line.text.as_str()).collect();
        let closing = "open browser will close completely: Mozilla Firefox (all editions)";
        assert!(texts.contains(&closing), "{texts:?}");
    });
    app.click(cx, "confirm-cancel");
    assert!(profile.join("places.sqlite").exists());
}

#[gpui_kit::test]
async fn file_vault_is_named_only_where_data_may_be_recoverable(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let computer = empty_computer(dir.path());
    let app = open(session(dir.path(), computer.clone()), cx).await;
    let mut notes = |recoverable: u64| {
        let mut item = item_result();
        item.files_may_be_recoverable = recoverable;
        app.update(cx, |view, window, cx| {
            view.deletion = Some(running_deletion(view));
            view.finish_deletion(reported(vec![item]), window, cx);
        });
        cx.run_until_parked();
        app.read(cx, |view| {
            let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
            let notes = report.notes.iter().map(|note| note.to_string());
            notes.collect::<Vec<_>>()
        })
    };

    // Not a Mac, or the file was on another drive.
    assert!(notes(1).is_empty());
    computer.set_file_vault(true);
    assert!(notes(0).is_empty());
    let on = notes(1);
    assert!(
        on.len() == 1 && on[0].starts_with("FileVault is on"),
        "{on:?}"
    );
    computer.set_file_vault(false);
    let off = notes(1);
    assert!(
        off.len() == 1 && off[0].starts_with("FileVault is off"),
        "{off:?}"
    );
}
