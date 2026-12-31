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
            "files need administrator rights".to_owned(),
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
        Some((Some(1), "file needs administrator rights".to_owned()))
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
