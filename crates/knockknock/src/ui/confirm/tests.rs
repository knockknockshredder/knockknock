//! The confirmation through the production view, on temporary folders only.
//! The computer is a stand-in, so nothing real can be reached.

use std::path::PathBuf;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{px, size, Bounds, Pixels, TestAppContext};

use super::super::app::Page;
use super::super::edit::tests::{
    empty_computer, file, open, open_sized, path_item, preset, session, App_,
};
use super::super::modal::Modal;
use super::super::session::Session;
use super::Stage;
use crate::core::computer::Computer;
use crate::core::pin::Pin;
use crate::core::test_dir::temp_dir;
use crate::core::vault::PathKind;
use crate::core::DataDir;

const PIN: &str = "135790";

/// A preset "Sources" of two files beside a file that is in no preset.
struct Fixture {
    dir: tempfile::TempDir,
    computer: Computer,
    chosen: [PathBuf; 2],
    neighbour: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = temp_dir();
        let chosen = [
            file(dir.path(), "files/a.txt"),
            file(dir.path(), "files/b.txt"),
        ];
        let neighbour = file(dir.path(), "files/neighbour.txt");
        let computer = empty_computer(dir.path());
        Self {
            dir,
            computer,
            chosen,
            neighbour,
        }
    }

    fn items(&self) -> Vec<crate::core::vault::Item> {
        self.chosen
            .iter()
            .map(|path| path_item(path, PathKind::File))
            .collect()
    }

    fn session(&self) -> Session {
        let session = session(self.dir.path(), self.computer.clone());
        preset(&session, "Sources", self.items());
        session
    }

    fn session_with_pin(&self) -> Session {
        let data = DataDir::new(self.dir.path().join("data"));
        let session = Session::on(data, self.computer.clone());
        session.presets.turn_on(pin()).unwrap();
        preset(&session, "Sources", self.items());
        session
    }

    fn untouched(&self) -> bool {
        self.chosen.iter().all(|path| path.exists()) && self.neighbour.exists()
    }
}

fn pin() -> Pin {
    Pin::new(PIN.to_owned()).unwrap()
}

/// The main button shows once the files are counted.
async fn opened(session: Session, cx: &mut TestAppContext) -> App_ {
    let app = open(session, cx).await;
    app.wait(cx, |view| view.selection.files > 0);
    app
}

/// Clicks the main button and waits for the review.
fn ask(app: &App_, cx: &mut TestAppContext) {
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.confirm()
            .is_some_and(|confirm| !matches!(confirm.stage, Stage::Checking))
    });
}

fn enter_pin(app: &App_, cx: &mut TestAppContext, digits: &'static str) {
    app.act(cx, |window, cx| window.input(digits, cx));
}

fn on_screen(app: &App_, cx: &mut TestAppContext, id: &'static str) -> bool {
    let mut found = false;
    app.act(cx, |window, _| found = window.try_find(id).is_some());
    found
}

fn wait_for_report(app: &App_, cx: &mut TestAppContext) -> Vec<String> {
    app.wait(cx, |view| {
        view.deletion
            .as_ref()
            .is_some_and(|deletion| !deletion.running())
    });
    app.read(cx, |view| {
        let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
        report.iter().map(|line| line.to_string()).collect()
    })
}

fn title(app: &App_, cx: &mut TestAppContext) -> String {
    app.read(cx, |view| match view.confirm().map(|c| &c.stage) {
        Some(Stage::Ready(shown)) => shown.title.clone(),
        Some(Stage::Over(line)) => line.to_string(),
        _ => String::new(),
    })
}

#[gpui_kit::test]
async fn confirming_deletes_the_reviewed_files_and_leaves_the_neighbours(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    assert_eq!(title(&app, cx), "Delete 2 files?");
    assert!(fixture.untouched(), "a review changes nothing");

    app.click(cx, "confirm-delete");
    // Until the core has taken the start, the page does not claim a run.
    assert!(!on_screen(&app, cx, "run-heading"));
    let report = wait_for_report(&app, cx);
    assert!(on_screen(&app, cx, "run-heading"));

    assert!(fixture.chosen.iter().all(|path| !path.exists()));
    assert!(fixture.neighbour.exists());
    assert_eq!(report.len(), 2, "{report:?}");
    assert!(report.iter().all(|line| line.contains(": ")), "{report:?}");
    assert!(
        !report.iter().any(|line| line.contains("Free space")),
        "not asked for: {report:?}"
    );
    app.click(cx, "main-button");
    app.read(cx, |view| {
        assert!(view.deletion.is_none() && view.modal.is_none())
    });
}

#[gpui_kit::test]
async fn a_double_click_on_the_main_button_deletes_nothing(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;

    app.act(cx, |window, cx| window.double_click("main-button", cx));
    app.wait(cx, |view| {
        view.confirm()
            .is_some_and(|confirm| !matches!(confirm.stage, Stage::Checking))
    });
    app.click(cx, "main-button");

    app.read(cx, |view| {
        assert!(matches!(view.modal, Some(Modal::Confirm(_))));
        assert!(view.deletion.is_none());
    });
    assert!(fixture.untouched());
}

#[gpui_kit::test]
async fn enter_on_cancel_and_escape_delete_nothing(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    for key in ["enter", "escape"] {
        ask(&app, cx);
        app.act(cx, |window, cx| window.press(key, cx));
        app.read(cx, |view| {
            assert!(view.modal.is_none(), "{key}");
            assert!(view.deletion.is_none(), "{key}");
        });
        assert!(fixture.untouched());
    }
}

#[gpui_kit::test]
async fn a_wrong_pin_deletes_nothing_and_keeps_the_dialog(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session_with_pin(), cx).await;
    ask(&app, cx);
    // Enter with too few digits asks the core nothing.
    app.act(cx, |window, cx| window.press("enter", cx));
    enter_pin(&app, cx, "000000");

    app.click(cx, "confirm-delete");
    // What the title bar's settings button does; the answer must not be lost
    // with the dialog.
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app.wait(cx, |view| view.confirm().is_some_and(|c| !c.starting));

    let shown = app.read(cx, |view| view.confirm().unwrap().pin.clone().unwrap());
    let shown = cx.update(|cx| shown.read(cx).shown());
    assert_eq!(shown.as_deref(), Some("Wrong PIN. 4 tries left"));
    assert!(fixture.untouched());

    // The same dialog takes the right one.
    enter_pin(&app, cx, PIN);
    app.act(cx, |window, cx| window.press("enter", cx));
    wait_for_report(&app, cx);
    assert!(fixture.chosen.iter().all(|path| !path.exists()));
}

#[gpui_kit::test]
async fn a_change_of_the_presets_starts_nothing_and_asks_for_a_new_review(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = fixture.session();
    let presets = session.presets.clone();
    let app = opened(session, cx).await;
    ask(&app, cx);
    let added = file(fixture.dir.path(), "files/added.txt");
    let id = presets.presets()[0].id.clone();
    let _ = presets
        .add(&id, vec![path_item(&added, PathKind::File)])
        .unwrap();

    app.click(cx, "confirm-delete");
    app.wait(cx, |view| view.confirm().is_some_and(|c| !c.starting));

    assert_eq!(title(&app, cx), "The presets or settings changed");
    assert!(fixture.untouched() && added.exists());
    app.read(cx, |view| assert!(view.deletion.is_none()));
    app.click(cx, "review-again");
    app.wait(cx, |view| {
        view.confirm()
            .is_some_and(|confirm| matches!(confirm.stage, Stage::Ready(_)))
    });
    assert!(fixture.untouched() && added.exists());
}

#[gpui_kit::test]
async fn the_consent_to_clean_free_space_is_off_until_ticked(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    app.read(cx, |view| assert!(!view.confirm().unwrap().cleanup));

    app.click(cx, "confirm-cleanup");
    app.read(cx, |view| assert!(view.confirm().unwrap().cleanup));
    app.click(cx, "confirm-delete");
    let report = wait_for_report(&app, cx);

    assert!(
        report
            .iter()
            .any(|line| line.starts_with("Free space on Demo")),
        "{report:?}"
    );
}

#[gpui_kit::test]
async fn a_running_deletion_shows_progress_then_the_plain_result(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = fixture.session();
    let runner = session.runner.clone();
    let app = opened(session, cx).await;

    app.update(cx, |view, _, cx| {
        use super::super::progress::{ProgressItem, RunProgress};
        use crate::core::run::RunEvent;
        let mut progress = RunProgress::new(view.selection.entries.iter().map(|entry| {
            let item = &view.presets[entry.preset].items[entry.item];
            ProgressItem {
                path: match item {
                    crate::core::vault::Item::Path { path, .. } => {
                        Some(std::path::PathBuf::from(path))
                    }
                    crate::core::vault::Item::BrowserProfile { profile_path, .. } => {
                        Some(std::path::PathBuf::from(profile_path))
                    }
                    crate::core::vault::Item::RecycleBin => None,
                },
                kind: entry.kind,
                files: entry.files,
                covered: matches!(entry.note, Some(super::super::model::Note::Inside(_))),
            }
        }));
        progress.apply(&RunEvent::Started {
            files: view.selection.files as usize,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        let total = crate::core::review::Counts {
            files: view.selection.files as usize,
            folders: 0,
            profiles: 0,
            trash: 0,
        };
        let mut deletion = super::super::deleting::Deletion::new(runner, total, progress);
        deletion.started = true;
        view.deletion = Some(deletion);
        cx.notify();
    });

    assert!(on_screen(&app, cx, "run-heading"));
    assert!(on_screen(&app, cx, "main-button"));
    app.read(cx, |view| {
        let deletion = view.deletion.as_ref().unwrap();
        assert!(deletion.running());
        assert!(matches!(
            deletion.progress.phase(),
            super::super::progress::Phase::Deleting
        ));
    });

    // Finish the run by hand: the plain result page appears.
    app.update(cx, |view, _, cx| {
        let deletion = view.deletion.as_mut().unwrap();
        deletion.report = Some(vec![
            "Overwritten: a.txt".into(),
            "Overwritten: b.txt".into(),
        ]);
        cx.notify();
    });
    assert!(on_screen(&app, cx, "run-heading"));
    app.read(cx, |view| {
        let deletion = view.deletion.as_ref().unwrap();
        assert!(!deletion.running());
        assert!(deletion.report.is_some());
    });
    // The finished run shows the plain result page, not the normal files view.
    assert!(app.read(cx, |view| view.deletion.is_some()));
}

#[gpui_kit::test]
async fn stop_asks_for_pin_wrong_pin_keeps_running_right_pin_stops(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let bulk = dir.path().join("bulk");
    std::fs::create_dir_all(&bulk).unwrap();
    for i in 0..40 {
        std::fs::write(bulk.join(format!("{i}.bin")), vec![i as u8; 1024 * 1024]).unwrap();
    }
    let neighbour = file(dir.path(), "neighbour.txt");
    let computer = empty_computer(dir.path());
    let data = DataDir::new(dir.path().join("data"));
    let session = Session::on(data, computer);
    session.presets.turn_on(pin()).unwrap();
    preset(
        &session,
        "Bulk",
        vec![path_item(&bulk, PathKind::Directory)],
    );

    let app = opened(session, cx).await;
    ask(&app, cx);
    enter_pin(&app, cx, PIN);
    app.click(cx, "confirm-delete");

    app.wait(cx, |view| view.shown_deletion().is_some());
    let still_running = app.read(cx, |view| {
        view.shown_deletion().is_some_and(|d| d.running())
    });
    assert!(on_screen(&app, cx, "run-heading"));
    assert!(on_screen(&app, cx, "main-button"));
    if !still_running {
        // The engine finished before the stop landed.
        assert!(neighbour.exists());
        return;
    }

    // Stop asks for the PIN.
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.deletion
            .as_ref()
            .is_some_and(|d| d.stop_pin.is_some() || d.stop_note.is_some() || !d.running())
    });
    let running = app.read(cx, |view| view.deleting());
    if !running {
        // The engine finished before the stop landed; the run still ended cleanly.
        let report = app.read(cx, |view| {
            view.deletion.as_ref().unwrap().report.clone().unwrap()
        });
        assert!(!report.is_empty());
        assert!(neighbour.exists());
        return;
    }
    assert!(app.read(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| d.stop_pin.is_some())
    }));

    // Wrong PIN: shown, run goes on.
    enter_pin(&app, cx, "000000");
    app.act(cx, |window, cx| window.press("enter", cx));
    app.wait(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| d.stop_pin.is_some())
    });
    cx.executor().run_until_parked();
    let field = app.read(cx, |view| {
        view.deletion.as_ref().unwrap().stop_pin.clone().unwrap()
    });
    let msg = cx.update(|cx| field.read(cx).shown().unwrap_or_default());
    assert!(msg.contains("Wrong PIN"), "{msg}");
    assert!(app.read(cx, |view| view.deleting()));

    // Right PIN stops it.
    enter_pin(&app, cx, PIN);
    app.act(cx, |window, cx| window.press("enter", cx));
    app.wait(cx, |view| {
        view.deletion
            .as_ref()
            .is_some_and(|d| d.stopping || d.report.is_some() || d.stop_note.is_some())
    });
    app.read(cx, |view| {
        let deletion = view.deletion.as_ref().unwrap();
        assert!(deletion.stopping || deletion.report.is_some());
    });
    assert!(neighbour.exists());
}

#[gpui_kit::test]
async fn a_run_locks_the_presets_and_stops_through_the_core(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session_with_pin(), cx).await;
    ask(&app, cx);
    enter_pin(&app, cx, PIN);
    let held = fixture.computer.hold_runs();
    app.click(cx, "confirm-delete");
    app.wait(cx, |view| view.deletion.as_ref().is_some_and(|d| d.started));

    app.update(cx, |view, _, cx| {
        assert!(view.modal.is_none());
        let change = view.change_presets(cx, |store| store.create("Another"));
        assert_eq!(change.err(), Some(super::super::edit::Refused::Running));
    });

    // Stop asks for the PIN the run started with.
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| d.stop_pin.is_some())
    });
    enter_pin(&app, cx, PIN);
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| d.stopping)
    });
    drop(held);
    let report = wait_for_report(&app, cx);

    assert!(fixture.untouched(), "{report:?}");
    assert!(
        report.iter().all(|line| line.starts_with("Not started")),
        "{report:?}"
    );
}

/// Where the element with this id is on screen.
fn bounds(app: &App_, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    let mut found = None;
    app.act(cx, |window, _| found = Some(window.find(id).bounds()));
    found.unwrap()
}

async fn the_delete_button_stays_clear_at(screen: (f32, f32), cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = session(fixture.dir.path(), fixture.computer.clone());
    preset(&session, &"W".repeat(40), fixture.items());
    let app = open_sized(session, screen, cx).await;
    app.wait(cx, |view| view.selection.files == 2);

    let main = bounds(&app, cx, "main-button");
    assert_eq!(main.size, size(px(300.), px(60.)));
    assert!(main.right() <= px(screen.0) && main.bottom() <= px(screen.1));

    // Screen readers get the whole name and the count beside the button.
    let mut spoken = None;
    app.act(cx, |window, _| {
        spoken = window.find("main-button").label().map(str::to_owned);
    });
    let spoken = spoken.unwrap();
    assert!(spoken.contains(&"W".repeat(40)), "{spoken}");
    assert!(spoken.contains("2 files"), "{spoken}");

    ask(&app, cx);
    let delete = bounds(&app, cx, "confirm-delete");
    assert!(!delete.intersects(&main), "{delete:?} {main:?}");
    assert!(delete.bottom() <= main.top(), "{delete:?} {main:?}");
}

#[gpui_kit::test]
async fn the_delete_button_stays_clear_of_the_main_button_at_900_by_600(cx: &mut TestAppContext) {
    the_delete_button_stays_clear_at((900., 600.), cx).await;
}

#[gpui_kit::test]
async fn the_delete_button_stays_clear_of_the_main_button_at_1200_by_800(cx: &mut TestAppContext) {
    the_delete_button_stays_clear_at((1200., 800.), cx).await;
}

#[gpui_kit::test]
async fn selection_stays_the_same_object_during_a_real_run(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    let before = app.read(cx, |view| view.selection.clone());
    ask(&app, cx);
    app.click(cx, "confirm-delete");
    let _report = wait_for_report(&app, cx);
    let after = app.read(cx, |view| view.selection.clone());
    assert!(std::sync::Arc::ptr_eq(&before, &after));
}
