//! The line about what needs administrator rights. The computer stands in for
//! what the check finds, so no protected files are needed.

use gpui_kit::TestAppContext;

use super::super::summary::Details;
use super::*;
use crate::core::scan::{AdminFiles, AdminItem};

/// Number, text and details of the line about administrator rights.
fn admin_line(app: &App_, cx: &mut TestAppContext) -> Option<(Option<u64>, String, Vec<String>)> {
    app.read(cx, |view| {
        let Some(Stage::Ready(shown)) = view.confirm().map(|confirm| &confirm.stage) else {
            panic!("no review");
        };
        let line = shown
            .lines
            .iter()
            .find(|line| line.text.contains("administrator"))?;
        let Details::Text(details) = &line.details else {
            panic!("no paths");
        };
        Some((line.number, line.text.clone(), details.clone()))
    })
}

fn found(fixture: &Fixture, files: usize) -> AdminFiles {
    AdminFiles {
        items: fixture.items()[..files]
            .iter()
            .zip(&fixture.chosen)
            .map(|(item, path)| AdminItem {
                item: item.clone(),
                paths: vec![path.clone()],
            })
            .collect(),
    }
}

#[gpui_kit::test]
async fn the_review_lists_what_needs_administrator_rights(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.computer.set_admin_files(found(&fixture, 2));
    let app = opened(fixture.session(), cx).await;

    ask(&app, cx);

    let paths = fixture.chosen.map(|path| path.display().to_string());
    assert_eq!(
        admin_line(&app, cx),
        Some((
            Some(2),
            "items need administrator rights".to_owned(),
            paths.to_vec()
        ))
    );
    assert_eq!(title(&app, cx), "Delete 2 files?");
}

#[gpui_kit::test]
async fn one_file_is_said_in_the_singular_and_is_still_deleted_on_confirm(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.computer.set_admin_files(found(&fixture, 1));
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    assert_eq!(
        admin_line(&app, cx).map(|(number, text, _)| (number, text)),
        Some((Some(1), "item needs administrator rights".to_owned()))
    );

    app.click(cx, "confirm-delete");
    wait_for_report(&app, cx);

    assert!(fixture.chosen.iter().all(|path| !path.exists()));
    assert!(fixture.neighbour.exists());
}

#[gpui_kit::test]
async fn nothing_is_said_when_nothing_needs_them(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = opened(fixture.session(), cx).await;

    ask(&app, cx);

    assert_eq!(admin_line(&app, cx), None);
}

fn needing(files: usize) -> Fixture {
    let fixture = Fixture::new();
    fixture.computer.set_admin_files(found(&fixture, files));
    fixture.computer.set_declining_helper();
    fixture
}

fn ticked(app: &App_, cx: &mut TestAppContext) -> bool {
    app.read(cx, |view| view.confirm().unwrap().admin_rights)
}

fn notes(app: &App_, cx: &mut TestAppContext) -> Vec<String> {
    app.read(cx, |view| {
        let report = view.deletion.as_ref().unwrap().report.as_ref().unwrap();
        report.notes.iter().map(|note| note.to_string()).collect()
    })
}

const NOT_GIVEN: &str = "Administrator rights not given";

#[gpui_kit::test]
async fn nothing_is_offered_where_no_helper_can_be_started(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    fixture.computer.set_admin_files(found(&fixture, 2));
    let app = opened(fixture.session(), cx).await;

    ask(&app, cx);

    assert!(admin_line(&app, cx).is_some());
    assert!(!on_screen(&app, cx, "confirm-admin-rights"));
}

#[test]
fn the_offer_names_how_many_it_covers() {
    let label = crate::ui::confirm::view::admin_rights_label;
    assert_eq!(label(1), "Delete 1 item with administrator rights");
    assert_eq!(label(1234), "Delete 1,234 items with administrator rights");
}

#[gpui_kit::test]
async fn the_consent_is_never_ticked_by_the_app(cx: &mut TestAppContext) {
    let fixture = needing(2);
    let app = opened(fixture.session(), cx).await;
    ask(&app, cx);
    assert!(!ticked(&app, cx));

    app.click(cx, "confirm-admin-rights");
    assert!(ticked(&app, cx));

    app.click(cx, "confirm-cancel");
    ask(&app, cx);
    assert!(!ticked(&app, cx));
}

/// The stand-in declines, so the report tells whether it was asked at all.
#[gpui_kit::test]
async fn only_a_tick_asks_for_administrator_rights(cx: &mut TestAppContext) {
    for tick in [false, true] {
        let fixture = needing(2);
        let app = opened(fixture.session(), cx).await;
        ask(&app, cx);
        if tick {
            app.click(cx, "confirm-admin-rights");
        }

        app.click(cx, "confirm-delete");
        wait_for_report(&app, cx);

        assert_eq!(notes(&app, cx).iter().any(|note| note == NOT_GIVEN), tick);
        // The normal run goes on either way.
        assert!(fixture.chosen.iter().all(|path| !path.exists()));
        assert!(fixture.neighbour.exists());
    }
}
