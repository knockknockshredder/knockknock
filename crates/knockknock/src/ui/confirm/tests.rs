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

fn wait_for_report(app: &App_, cx: &mut TestAppContext) {
    app.wait(cx, |view| {
        view.deletion
            .as_ref()
            .is_some_and(|deletion| !deletion.running())
    });
}

fn report_lines(app: &App_, cx: &mut TestAppContext) -> Vec<String> {
    app.read(cx, |view| {
        let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
        report
            .lines
            .iter()
            .map(|line| format!("{}|{:?}|{}", line.name, line.group, line.note))
            .collect()
    })
}

fn report_notes(app: &App_, cx: &mut TestAppContext) -> Vec<String> {
    app.read(cx, |view| {
        let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
        report.notes.iter().map(|n| n.to_string()).collect()
    })
}

fn report_heading(app: &App_, cx: &mut TestAppContext) -> String {
    app.read(cx, |view| {
        view.deletion
            .as_ref()
            .unwrap()
            .report
            .as_ref()
            .unwrap()
            .heading
            .clone()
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
    wait_for_report(&app, cx);
    assert!(on_screen(&app, cx, "run-heading"));
    assert!(on_screen(&app, cx, "close-report"));
    assert!(!on_screen(&app, cx, "main-button"));

    assert!(fixture.chosen.iter().all(|path| !path.exists()));
    assert!(fixture.neighbour.exists());
    let lines = report_lines(&app, cx);
    let notes = report_notes(&app, cx);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines.iter().all(|line| {
            let parts: Vec<&str> = line.split('|').collect();
            parts.len() == 3 && !parts[0].is_empty() && !parts[2].is_empty()
        }),
        "{lines:?}"
    );
    assert!(
        !notes.iter().any(|line| line.contains("Free space")),
        "not asked for: {notes:?}"
    );
    app.click(cx, "close-report");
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
    wait_for_report(&app, cx);
    let notes = report_notes(&app, cx);

    assert!(
        notes
            .iter()
            .any(|line| line.starts_with("Free space on Demo")),
        "{notes:?}"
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
        deletion.report = Some(super::super::report::Report {
            heading: "Deleted".to_owned(),
            alarm: false,
            sub: "2 files overwritten.".to_owned(),
            log_line: "Finished: 2 files overwritten".to_owned(),
            notes: Vec::new(),
            lines: vec![
                super::super::report::Line {
                    group: super::super::report::Group::Overwritten,
                    name: "a.txt".into(),
                    folder: String::new().into(),
                    note: "Overwritten".into(),
                    search: "a.txt".into(),
                },
                super::super::report::Line {
                    group: super::super::report::Group::Overwritten,
                    name: "b.txt".into(),
                    folder: String::new().into(),
                    note: "Overwritten".into(),
                    search: "b.txt".into(),
                },
            ],
            counts: [0, 0, 0, 2],
            stopped: false,
        });
        cx.notify();
    });
    assert!(on_screen(&app, cx, "run-heading"));
    app.read(cx, |view| {
        let deletion = view.deletion.as_ref().unwrap();
        assert!(!deletion.running());
        let report = deletion.report.as_ref().unwrap();
        assert_eq!(report.heading, "Deleted");
        assert_eq!(report.lines.len(), 2);
    });
    // The finished run shows the result on the files page.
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
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
            || view
                .deletion
                .as_ref()
                .is_some_and(|d| d.stop_note.is_some() || !d.running())
    });
    let running = app.read(cx, |view| view.deleting());
    if !running {
        // The engine finished before the stop landed; the run still ended cleanly.
        let (heading, line_count) = app.read(cx, |view| {
            let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
            (
                report.heading.clone(),
                report.lines.len() + report.notes.len(),
            )
        });
        assert!(!heading.is_empty());
        assert!(line_count > 0 || heading == "Nothing was deleted" || heading == "Deleted");
        assert!(neighbour.exists());
        return;
    }
    assert!(app.read(cx, |view| {
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    }));

    // Wrong PIN: shown, run goes on.
    enter_pin(&app, cx, "000000");
    app.act(cx, |window, cx| window.press("enter", cx));
    app.wait(cx, |view| {
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    cx.executor().run_until_parked();
    let field = app.read(cx, |view| match &view.modal {
        Some(super::super::modal::Modal::Stop(dialog)) => dialog.field.clone(),
        _ => panic!("stop dialog not open"),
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
        assert!(!matches!(
            view.modal,
            Some(super::super::modal::Modal::Stop(_))
        ));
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
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    enter_pin(&app, cx, PIN);
    app.click(cx, "stop-confirm");
    app.wait(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| d.stopping)
    });
    drop(held);
    wait_for_report(&app, cx);
    let lines = report_lines(&app, cx);

    assert!(fixture.untouched(), "{lines:?}");
    assert!(
        lines.iter().all(|line| line.contains("|NotStarted|")),
        "{lines:?}"
    );
}

/// What is typed in the open Stop dialog.
fn stop_text(app: &App_, cx: &mut TestAppContext) -> String {
    let field = app.read(cx, |view| match &view.modal {
        Some(super::super::modal::Modal::Stop(dialog)) => dialog.field.clone(),
        _ => panic!("stop dialog not open"),
    });
    cx.update(|cx| field.read(cx).input().read(cx).text().to_string())
}

#[gpui_kit::test]
async fn a_run_that_breaks_off_before_its_start_closes_the_confirmation(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    app.update(cx, |view, window, cx| {
        let runner = view.session.as_ref().unwrap().runner.clone();
        view.deletion = Some(crate::ui::deleting::Deletion::new(
            runner,
            Default::default(),
            crate::ui::progress::RunProgress::new([]),
        ));
        // Both senders are gone, as after a thread that broke off.
        let (_, events) = std::sync::mpsc::channel();
        let (_, returned) = std::sync::mpsc::channel();
        view.watch_run(events, returned, window, cx);
    });
    wait_for_report(&app, cx);
    let notes = report_notes(&app, cx);
    let heading = report_heading(&app, cx);
    assert_eq!(heading, "Not everything was deleted");
    assert!(notes.iter().any(|n| n.contains("broke off")), "{notes:?}");
    assert!(app.read(cx, |view| view.modal.is_none()));
    assert!(fixture.untouched());
}

#[gpui_kit::test]
async fn stop_without_pin_does_not_ask(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = fixture.session();
    let app = opened(session, cx).await;
    ask(&app, cx);
    let held = fixture.computer.hold_runs();
    app.click(cx, "confirm-delete");
    app.wait(cx, |view| view.deletion.as_ref().is_some_and(|d| d.started));
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        view.deletion.as_ref().is_some_and(|d| d.stopping)
    });
    assert!(app.read(cx, |view| {
        !matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    }));
    drop(held);
    wait_for_report(&app, cx);
    assert!(fixture.untouched());
}

#[gpui_kit::test]
async fn stop_dialog_esc_cancel_reopen_and_run_end(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session_with_pin(), cx).await;
    ask(&app, cx);
    enter_pin(&app, cx, PIN);
    let held = fixture.computer.hold_runs();
    app.click(cx, "confirm-delete");
    app.wait(cx, |view| view.deletion.as_ref().is_some_and(|d| d.started));

    // Open stop dialog.
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });

    // Esc closes it, run goes on.
    app.act(cx, |window, cx| window.press("escape", cx));
    app.wait(cx, |view| {
        !matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    assert!(app.read(cx, |view| view.deleting()));

    // Cancel closes it, run goes on.
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    app.click(cx, "stop-cancel");
    app.wait(cx, |view| {
        !matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    assert!(app.read(cx, |view| view.deleting()));

    // A second press on Stop keeps the PIN being typed.
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    enter_pin(&app, cx, "12");
    app.update(cx, |view, window, cx| view.press_stop(window, cx));
    assert_eq!(stop_text(&app, cx), "12");

    // A dialog opened again starts empty.
    app.act(cx, |window, cx| window.press("escape", cx));
    app.click(cx, "main-button");
    app.wait(cx, |view| {
        matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
    });
    assert_eq!(stop_text(&app, cx), "");

    // Run ends while the dialog is open -> dialog closes.
    drop(held);
    app.wait(cx, |view| {
        !matches!(view.modal, Some(super::super::modal::Modal::Stop(_)))
            && view.deletion.as_ref().is_some_and(|d| !d.running())
    });
    let (heading, line_count) = app.read(cx, |view| {
        let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
        (
            report.heading.clone(),
            report.lines.len() + report.notes.len(),
        )
    });
    assert!(!heading.is_empty());
    assert!(line_count > 0 || heading == "Nothing was deleted" || heading == "Deleted");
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
    wait_for_report(&app, cx);
    let after = app.read(cx, |view| view.selection.clone());
    assert!(std::sync::Arc::ptr_eq(&before, &after));
}
#[gpui_kit::test]
async fn real_run_rows_show_status_per_item(cx: &mut TestAppContext) {
    use super::super::progress::{ProgressItem, RunProgress};
    use crate::core::run::{FileOutcome, RunEvent, Step};
    use std::path::Path;
    use std::sync::Arc;

    let dir = temp_dir();
    let a = file(dir.path(), "files/a.txt");
    let b = file(dir.path(), "files/b.txt");
    let computer = empty_computer(dir.path());
    let session = session(dir.path(), computer);
    preset(
        &session,
        "Sources",
        vec![path_item(&a, PathKind::File), path_item(&b, PathKind::File)],
    );
    let runner = session.runner.clone();
    let app = opened(session, cx).await;

    app.update(cx, |view, _, cx| {
        let mut progress = RunProgress::new(vec![
            ProgressItem {
                path: Some(a.clone()),
                kind: super::super::model::Kind::File,
                files: 1,
                covered: false,
            },
            ProgressItem {
                path: Some(b.clone()),
                kind: super::super::model::Kind::File,
                files: 1,
                covered: false,
            },
        ]);
        progress.apply(&RunEvent::Started {
            files: 2,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        let total = crate::core::review::Counts {
            files: 2,
            folders: 0,
            profiles: 0,
            trash: 0,
        };
        let mut deletion = super::super::deleting::Deletion::new(runner, total, progress);
        deletion.started = true;
        view.deletion = Some(deletion);
        view.follow_deletion = true;
        view.followed_item = None;
        cx.notify();
    });

    // Waiting: nothing.
    app.read(cx, |view| {
        assert_eq!(view.row_status_text(0), "");
        assert_eq!(view.row_status_text(1), "");
        assert_eq!(view.row_status_text(1), "");
    });

    // Step only for the item that owns the current file.
    let a_path: Arc<Path> = Arc::from(a.as_path());
    let b_path: Arc<Path> = Arc::from(b.as_path());
    app.update(cx, |view, _, cx| {
        let d = view.deletion.as_mut().unwrap();
        d.progress.apply(&RunEvent::Step {
            path: a_path.clone(),
            step: Step::Overwriting { size: 10 },
        });
        cx.notify();
    });
    app.read(cx, |view| {
        assert_eq!(view.row_status_text(0), "Overwriting");
        assert_eq!(view.row_status_text(1), "");
    });
    app.update(cx, |view, _, cx| {
        let d = view.deletion.as_mut().unwrap();
        d.progress.apply(&RunEvent::Step {
            path: b_path.clone(),
            step: Step::Checking {
                size: 10,
                sample: false,
            },
        });
        cx.notify();
    });
    app.read(cx, |view| {
        assert_eq!(view.row_status_text(0), "Deleting");
        assert_eq!(view.row_status_text(1), "Checking");
    });

    // A file that cannot be deleted says "Not deleted" with the other rows untouched.
    app.update(cx, |view, _, cx| {
        let d = view.deletion.as_mut().unwrap();
        d.progress.apply(&RunEvent::File {
            path: a_path.clone(),
            outcome: FileOutcome::Failed,
            recoverable: None,
            failure: None,
        });
        d.progress.apply(&RunEvent::Item(Box::new(
            serde_json::from_value(serde_json::json!({
                "target_id": a.to_string_lossy(),
                "requested_path": a.to_string_lossy(),
                "kind": "file",
                "status": "failed",
                "root_removed": false,
                "files_overwritten": 0,
                "files_may_be_recoverable": 0,
                "files_failed": 1,
                "files_not_started": 0,
                "directories_removed": 0,
                "links_removed": 0,
                "bytes_overwritten": 0,
                "write_check": "not_run",
                "recoverable_reasons": [],
                "failures": [],
                "on_ssd": false
            }))
            .unwrap(),
        )));
        cx.notify();
    });
    app.read(cx, |view| {
        assert_eq!(view.row_status_text(0), "Not deleted");
        assert!(view.row_status_failed(0));
        assert_eq!(view.row_status_text(1), "Checking"); // untouched
    });
}

#[gpui_kit::test]
async fn stopped_folder_row_shows_counts(cx: &mut TestAppContext) {
    use super::super::progress::{ProgressItem, RunProgress};
    use crate::core::run::{FileOutcome, RunEvent};
    use std::sync::Arc;

    let dir = temp_dir();
    let folder = dir.path().join("bulk");
    std::fs::create_dir_all(&folder).unwrap();
    for i in 0..5 {
        std::fs::write(folder.join(format!("{i}.txt")), "x").unwrap();
    }
    let computer = empty_computer(dir.path());
    let session = session(dir.path(), computer);
    preset(
        &session,
        "Bulk",
        vec![path_item(&folder, PathKind::Directory)],
    );
    let runner = session.runner.clone();
    let app = opened(session, cx).await;

    app.update(cx, |view, _, cx| {
        let mut progress = RunProgress::new(vec![ProgressItem {
            path: Some(folder.clone()),
            kind: super::super::model::Kind::Folder,
            files: 5,
            covered: false,
        }]);
        progress.apply(&RunEvent::Started {
            files: 5,
            folders: 1,
            profiles: 0,
            trash: 0,
        });
        // 1 overwritten, 4 not started => stopped mid folder.
        progress.apply(&RunEvent::File {
            path: Arc::from(folder.join("0.txt").as_path()),
            outcome: FileOutcome::Overwritten,
            recoverable: None,
            failure: None,
        });
        progress.apply(&RunEvent::Item(Box::new(
            serde_json::from_value(serde_json::json!({
                "target_id": folder.to_string_lossy(),
                "requested_path": folder.to_string_lossy(),
                "kind": "directory",
                "status": "not_started",
                "root_removed": false,
                "files_overwritten": 1,
                "files_may_be_recoverable": 0,
                "files_failed": 0,
                "files_not_started": 4,
                "directories_removed": 0,
                "links_removed": 0,
                "bytes_overwritten": 0,
                "write_check": "not_run",
                "recoverable_reasons": [],
                "failures": [],
                "on_ssd": false
            }))
            .unwrap(),
        )));
        let total = crate::core::review::Counts {
            files: 5,
            folders: 1,
            profiles: 0,
            trash: 0,
        };
        let mut deletion = super::super::deleting::Deletion::new(runner, total, progress);
        deletion.started = true;
        view.deletion = Some(deletion);
        cx.notify();
    });

    app.read(cx, |view| {
        assert_eq!(
            view.row_status_text(0),
            "Partly deleted (1 overwritten, 4 not started)"
        );
    });
}

#[gpui_kit::test]
async fn no_remove_button_during_run_and_back_after_report_closed(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let session = fixture.session();
    let runner = session.runner.clone();
    let app = opened(session, cx).await;

    // Before run: remove is allowed.
    app.read(cx, |view| {
        assert!(!view.running());
        assert!(view.shown_deletion().is_none());
    });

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

    // During run: no remove button / running.
    app.read(cx, |view| {
        assert!(view.deleting());
        assert!(view.running());
    });

    // Finish -> report shown (no list). Close report -> remove button returns.
    app.update(cx, |view, _, cx| {
        let d = view.deletion.as_mut().unwrap();
        d.report = Some(super::super::report::Report {
            heading: "Deleted".to_owned(),
            alarm: false,
            sub: "1 file overwritten.".to_owned(),
            log_line: "Finished: 1 file overwritten".to_owned(),
            notes: Vec::new(),
            lines: vec![super::super::report::Line {
                group: super::super::report::Group::Overwritten,
                name: "a.txt".into(),
                folder: String::new().into(),
                note: "Overwritten".into(),
                search: "a.txt".into(),
            }],
            counts: [0, 0, 0, 1],
            stopped: false,
        });
        cx.notify();
    });
    app.click(cx, "close-report");
    app.wait(cx, |view| view.deletion.is_none());
    cx.executor().run_until_parked();
    app.wait(cx, |view| !view.rows.is_empty());
    // The × is back after closing the report.
    app.wait(cx, |view| view.selection.files > 0);
    app.read(cx, |view| {
        assert!(view.deletion.is_none());
        assert!(view.shown_deletion().is_none());
        assert!(!view.running());
        assert!(!view.rows.is_empty());
    });
}

#[gpui_kit::test]
async fn following_stops_after_scroll(cx: &mut TestAppContext) {
    use super::super::progress::{ProgressItem, RunProgress};
    use crate::core::run::{RunEvent, Step};
    use std::path::Path;
    use std::sync::Arc;

    let dir = temp_dir();
    let a = file(dir.path(), "files/a.txt");
    let b = file(dir.path(), "files/b.txt");
    let computer = empty_computer(dir.path());
    let session = session(dir.path(), computer);
    preset(
        &session,
        "Sources",
        vec![path_item(&a, PathKind::File), path_item(&b, PathKind::File)],
    );
    let runner = session.runner.clone();
    let app = opened(session, cx).await;

    app.update(cx, |view, _, cx| {
        let mut progress = RunProgress::new(vec![
            ProgressItem {
                path: Some(a.clone()),
                kind: super::super::model::Kind::File,
                files: 1,
                covered: false,
            },
            ProgressItem {
                path: Some(b.clone()),
                kind: super::super::model::Kind::File,
                files: 1,
                covered: false,
            },
        ]);
        progress.apply(&RunEvent::Started {
            files: 2,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        let total = crate::core::review::Counts {
            files: 2,
            folders: 0,
            profiles: 0,
            trash: 0,
        };
        let mut deletion = super::super::deleting::Deletion::new(runner, total, progress);
        deletion.started = true;
        view.deletion = Some(deletion);
        view.follow_deletion = true;
        view.followed_item = None;
        cx.notify();
    });

    // First item change is followed.
    let a_path: Arc<Path> = Arc::from(a.as_path());
    app.update(cx, |view, _, _cx| {
        let d = view.deletion.as_mut().unwrap();
        d.progress.apply(&RunEvent::Step {
            path: a_path,
            step: Step::Overwriting { size: 1 },
        });
        view.follow_real_run();
    });
    app.read(cx, |view| {
        assert!(view.follow_deletion);
        assert_eq!(view.followed_item, Some(0));
    });

    // User scroll stops following.
    app.update(cx, |view, _, _| {
        view.follow_deletion = false;
    });
    let b_path: Arc<Path> = Arc::from(b.as_path());
    app.update(cx, |view, _, _cx| {
        let d = view.deletion.as_mut().unwrap();
        d.progress.apply(&RunEvent::Step {
            path: b_path,
            step: Step::Overwriting { size: 1 },
        });
        view.follow_real_run();
    });
    app.read(cx, |view| {
        assert!(!view.follow_deletion);
        assert_eq!(view.followed_item, Some(0)); // unchanged
    });
}

#[gpui_kit::test]
async fn starting_a_deletion_clears_hover(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    app.update(cx, |view, _, cx| {
        view.hovered = Some(0);
        view.hovered_panel = Some(0);
        cx.notify();
    });
    ask(&app, cx);
    app.click(cx, "confirm-delete");
    app.read(cx, |view| {
        assert_eq!(view.hovered, None);
        assert_eq!(view.hovered_panel, None);
    });
    wait_for_report(&app, cx);
}
#[gpui_kit::test]
async fn result_stays_on_files_page_with_close_report_and_without_main_button(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);
    app.read(cx, |view| {
        assert!(matches!(view.page, super::super::app::Page::Files));
        assert!(view.shown_deletion().is_some_and(|d| d.report.is_some()));
    });
    assert!(on_screen(&app, cx, "close-report"));
    assert!(!on_screen(&app, cx, "main-button"));
}

#[cfg(windows)]
fn lock_file(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

#[cfg(not(windows))]
fn lock_file(path: &std::path::Path) -> std::fs::File {
    std::fs::File::open(path).unwrap()
}

#[gpui_kit::test]
async fn report_tabs_and_first_tab_for_a_run_with_one_locked_file(cx: &mut TestAppContext) {
    let dir = temp_dir();
    let ok = file(dir.path(), "files/ok.txt");
    let locked = file(dir.path(), "files/locked.txt");
    let _held = lock_file(&locked);
    let computer = empty_computer(dir.path());
    let session = session(dir.path(), computer);
    preset(
        &session,
        "Sources",
        vec![
            path_item(&ok, PathKind::File),
            path_item(&locked, PathKind::File),
        ],
    );
    let app = opened(session, cx).await;
    ask(&app, cx);
    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);

    let (heading, tabs, first, lines) = app.read(cx, |view| {
        let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
        let tabs = report.tabs();
        let first = report.first_tab();
        let lines = report
            .lines
            .iter()
            .map(|l| (l.group, l.name.to_string()))
            .collect::<Vec<_>>();
        (
            report.heading.clone(),
            tabs.iter()
                .map(|(g, l)| (*g, l.clone()))
                .collect::<Vec<_>>(),
            first,
            lines,
        )
    });
    assert!(heading.contains("still here"), "{heading} {lines:?}");
    assert_eq!(first, Some(super::super::report::Group::NotDeleted));
    assert!(tabs
        .iter()
        .any(|(g, _)| *g == super::super::report::Group::NotDeleted));
    assert!(tabs.iter().any(|(g, _)| {
        *g == super::super::report::Group::Overwritten
            || *g == super::super::report::Group::MayBeRecoverable
    }));
    assert!(lines
        .iter()
        .any(|(g, n)| *g == super::super::report::Group::NotDeleted && n == "locked.txt"));
    assert!(lines
        .iter()
        .any(|(g, n)| *g != super::super::report::Group::NotDeleted && n == "ok.txt"));
}

#[gpui_kit::test]
async fn switching_tab_and_find_filter_the_report_lines(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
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
        let mut deletion = super::super::deleting::Deletion::new(
            view.session.as_ref().unwrap().runner.clone(),
            total,
            progress,
        );
        deletion.started = true;
        deletion.report = Some(super::super::report::Report {
            heading: "2 files are still here".to_owned(),
            alarm: true,
            sub: "0 files overwritten, 2 not deleted.".to_owned(),
            log_line: "Finished: 2 files not deleted".to_owned(),
            notes: Vec::new(),
            lines: vec![
                super::super::report::Line {
                    group: super::super::report::Group::NotDeleted,
                    name: "a.txt".into(),
                    folder: "C:/tmp".into(),
                    note: "Not deleted".into(),
                    search: "c:/tmp\\a.txt".into(),
                },
                super::super::report::Line {
                    group: super::super::report::Group::NotDeleted,
                    name: "b.txt".into(),
                    folder: "C:/tmp".into(),
                    note: "Not deleted".into(),
                    search: "c:/tmp\\b.txt".into(),
                },
                super::super::report::Line {
                    group: super::super::report::Group::Overwritten,
                    name: "ok.txt".into(),
                    folder: "C:/tmp".into(),
                    note: "Overwritten".into(),
                    search: "c:/tmp\\ok.txt".into(),
                },
            ],
            counts: [2, 0, 0, 1],
            stopped: false,
        });
        deletion.tab = Some(super::super::report::Group::NotDeleted);
        deletion.report_query = String::new();
        super::super::report::view::refresh_rows(&mut deletion);
        view.deletion = Some(deletion);
        cx.notify();
    });

    app.read(cx, |view| {
        let d = view.deletion.as_ref().unwrap();
        assert_eq!(d.tab, Some(super::super::report::Group::NotDeleted));
        assert_eq!(d.report_rows.len(), 2);
    });

    // Switch tab.
    app.update(cx, |view, _, cx| {
        let d = view.deletion.as_mut().unwrap();
        d.tab = Some(super::super::report::Group::Overwritten);
        super::super::report::view::refresh_rows(d);
        cx.notify();
    });
    app.read(cx, |view| {
        let d = view.deletion.as_ref().unwrap();
        assert_eq!(d.report_rows.len(), 1);
    });

    // Find filters.
    app.update(cx, |view, _, cx| {
        view.filter.query = "nope".into();
        let d = view.deletion.as_mut().unwrap();
        d.tab = Some(super::super::report::Group::NotDeleted);
        d.report_query = view.filter.query.clone();
        super::super::report::view::refresh_rows(d);
        cx.notify();
    });
    app.read(cx, |view| {
        let d = view.deletion.as_ref().unwrap();
        assert_eq!(d.report_rows.len(), 0);
    });
}

#[gpui_kit::test]
async fn close_report_returns_to_normal_list_with_deleted_file_gone(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);
    assert!(on_screen(&app, cx, "close-report"));
    app.click(cx, "close-report");
    app.wait(cx, |view| view.deletion.is_none());
    app.read(cx, |view| {
        assert!(view.deletion.is_none());
        assert!(!view.running());
    });
    // The deleted file is gone from disk; the normal list is back.
    assert!(fixture.chosen.iter().all(|path| !path.exists()));
    assert!(!on_screen(&app, cx, "close-report"));
}

#[gpui_kit::test]
async fn report_100000_lines_switch_tab_fast(cx: &mut TestAppContext) {
    use std::time::Instant;
    let dir = temp_dir();
    let one = file(dir.path(), "files/one.txt");
    let computer = empty_computer(dir.path());
    let session = session(dir.path(), computer);
    preset(&session, "One", vec![path_item(&one, PathKind::File)]);
    let app = opened(session, cx).await;

    app.update(cx, |view, _, cx| {
        use super::super::progress::{ProgressItem, RunProgress};
        use crate::core::run::RunEvent;
        let mut progress = RunProgress::new(vec![ProgressItem {
            path: Some(one.clone()),
            kind: super::super::model::Kind::File,
            files: 1,
            covered: false,
        }]);
        progress.apply(&RunEvent::Started {
            files: 1,
            folders: 0,
            profiles: 0,
            trash: 0,
        });
        let total = crate::core::review::Counts {
            files: 1,
            folders: 0,
            profiles: 0,
            trash: 0,
        };
        let mut deletion = super::super::deleting::Deletion::new(
            view.session.as_ref().unwrap().runner.clone(),
            total,
            progress,
        );
        deletion.started = true;
        let mut lines = Vec::with_capacity(100_000);
        for i in 0..100_000 {
            let group = if i % 2 == 0 {
                super::super::report::Group::NotDeleted
            } else {
                super::super::report::Group::Overwritten
            };
            let name = format!("file-{i}.txt");
            lines.push(super::super::report::Line {
                group,
                name: name.clone().into(),
                folder: "C:/tmp".into(),
                note: if i % 2 == 0 {
                    "Not deleted".into()
                } else {
                    "Overwritten".into()
                },
                search: format!("c:/tmp\\{}", name.to_lowercase()),
            });
        }
        deletion.report = Some(super::super::report::Report {
            heading: "50000 files are still here".to_owned(),
            alarm: true,
            sub: "50000 files overwritten, 50000 not deleted.".to_owned(),
            log_line: "Finished: 50000 files overwritten, 50000 files not deleted".to_owned(),
            notes: Vec::new(),
            lines,
            counts: [50_000, 0, 0, 50_000],
            stopped: false,
        });
        deletion.tab = Some(super::super::report::Group::NotDeleted);
        deletion.report_query.clear();
        super::super::report::view::refresh_rows(&mut deletion);
        view.deletion = Some(deletion);
        cx.notify();
    });

    let start = Instant::now();
    app.update(cx, |view, _, cx| {
        let d = view.deletion.as_mut().unwrap();
        d.tab = Some(super::super::report::Group::Overwritten);
        super::super::report::view::refresh_rows(d);
        cx.notify();
    });
    let elapsed = start.elapsed();
    assert!(elapsed.as_secs_f64() < 1.0, "switch took {:?}", elapsed);
    app.read(cx, |view| {
        let d = view.deletion.as_ref().unwrap();
        assert_eq!(d.report_rows.len(), 50_000);
    });
}

#[gpui_kit::test]
async fn changing_preset_selection_while_report_shown_closes_report_then_selects(
    cx: &mut TestAppContext,
) {
    let dir = temp_dir();
    let a = file(dir.path(), "files/a.txt");
    let b = file(dir.path(), "files/b.txt");
    let computer = empty_computer(dir.path());
    let session = session(dir.path(), computer);
    preset(&session, "A", vec![path_item(&a, PathKind::File)]);
    preset(&session, "B", vec![path_item(&b, PathKind::File)]);
    let app = opened(session, cx).await;
    // select first preset and make a fake finished report
    app.update(cx, |view, _, cx| {
        view.selected = vec![0];
        view.reselect(cx);
    });
    ask(&app, cx);
    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);
    assert!(app.read(cx, |view| view
        .deletion
        .as_ref()
        .is_some_and(|d| d.report.is_some())));

    // selecting other preset closes report then selects
    app.update(cx, |view, _, cx| {
        view.select_only(1, cx);
    });
    app.read(cx, |view| {
        assert!(view.deletion.is_none());
        assert_eq!(view.selected, vec![1]);
    });
}
