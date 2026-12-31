use std::time::Instant;

use gpui_kit::TestAppContext;

use crate::core::run::{FileFailureDto, RootStatus};
use crate::core::scan::FailureReason;
use crate::core::test_dir::temp_dir;
use crate::core::vault::PathKind;
use crate::ui::edit::tests::{
    empty_computer, file, open, path_item, preset, running_deletion, session, App_,
};
use crate::ui::filter_bar::Choice;
use crate::ui::report::tests::{folder_result, item_result, reported};
use crate::ui::report::{Group, Report};

/// A folder with `failed` locked files, and one file that is gone.
fn mixed(failed: usize) -> Report {
    let mut folder = folder_result();
    folder.status = RootStatus::Failed;
    folder.files_overwritten = 0;
    folder.files_failed = failed as u64;
    folder.failures = (0..failed)
        .map(|n| FileFailureDto {
            path: format!("C:/Tmp/Locked-{n}.txt"),
            reason: FailureReason::InUse,
            content_overwritten: false,
            detail: String::new(),
        })
        .collect();
    Report::new(&reported(vec![folder, item_result()]), None)
}

/// The page after a made-up deletion with this report.
async fn shown(report: Report, cx: &mut TestAppContext) -> (tempfile::TempDir, App_) {
    let dir = temp_dir();
    let kept = file(dir.path(), "court.txt");
    let session = session(dir.path(), empty_computer(dir.path()));
    preset(&session, "Sources", vec![path_item(&kept, PathKind::File)]);
    let app = open(session, cx).await;
    app.wait(cx, |view| !view.selection.entries.is_empty());
    app.update(cx, |view, window, cx| {
        view.deletion = Some(running_deletion(view));
        // Left over from before the deletion.
        view.find
            .update(cx, |find, cx| find.set_value("gone", window, cx));
        view.filter.query = "gone".into();
        view.show_report(report, window, cx);
    });
    cx.executor().run_until_parked();
    (dir, app)
}

fn names(app: &App_, cx: &mut TestAppContext) -> Vec<String> {
    app.read(cx, |view| {
        let deletion = view.deletion.as_ref().unwrap();
        let lines = &deletion.report.as_ref().unwrap().lines;
        let rows = deletion.report_rows.iter();
        rows.map(|&n| lines[n].name.to_string()).collect()
    })
}

#[gpui_kit::test]
async fn an_old_search_never_hides_what_was_not_deleted(cx: &mut TestAppContext) {
    let (_dir, app) = shown(mixed(2), cx).await;

    assert_eq!(names(&app, cx), ["Locked-0.txt", "Locked-1.txt"]);
    app.read(cx, |view| {
        assert_eq!(view.deletion.as_ref().unwrap().tab, Some(Group::NotDeleted));
    });
}

#[gpui_kit::test]
async fn tabs_and_find_choose_the_lines(cx: &mut TestAppContext) {
    let (_dir, app) = shown(mixed(2), cx).await;
    let find = |app: &App_, text: &'static str, cx: &mut TestAppContext| {
        app.update(cx, |view, window, cx| {
            view.find.update(cx, |find, cx| {
                find.set_value("", window, cx);
                find.insert(text, window, cx);
            });
        });
        cx.executor().run_until_parked();
    };

    find(&app, "LOCKED-1", cx);
    assert_eq!(names(&app, cx), ["Locked-1.txt"]);
    app.update(cx, |view, _, cx| {
        view.choose_tab(Choice::Report(Group::Overwritten), cx)
    });
    assert!(names(&app, cx).is_empty());
    find(&app, "file", cx);
    assert_eq!(names(&app, cx), ["file.txt"]);
}

#[gpui_kit::test]
async fn a_deletion_that_broke_off_never_says_all_was_overwritten(cx: &mut TestAppContext) {
    let (_dir, app) = shown(Report::broke_off(None), cx).await;

    app.read(cx, |view| assert_eq!(view.hint(), ""));
}

#[gpui_kit::test]
async fn the_map_says_all_files_overwritten_only_when_files_were(cx: &mut TestAppContext) {
    let all = Report::new(&reported(vec![item_result()]), None);
    assert!(all.files(Group::Overwritten) > 0);
    let (_dir, app) = shown(all, cx).await;
    app.read(cx, |view| assert_eq!(view.hint(), "All files overwritten"));

    // An empty folder is deleted, but nothing in it was overwritten.
    let mut folder = folder_result();
    folder.files_overwritten = 0;
    folder.files_failed = 0;
    folder.files_may_be_recoverable = 0;
    folder.files_not_started = 0;
    folder.bytes_overwritten = 0;
    folder.failures.clear();
    let (_dir, app) = shown(Report::new(&reported(vec![folder]), None), cx).await;
    app.read(cx, |view| assert_eq!(view.hint(), ""));
}

#[gpui_kit::test]
async fn a_tab_with_100_000_lines_opens_at_once(cx: &mut TestAppContext) {
    let (_dir, app) = shown(mixed(100_000), cx).await;
    app.update(cx, |view, _, cx| {
        view.choose_tab(Choice::Report(Group::Overwritten), cx)
    });

    let start = Instant::now();
    app.update(cx, |view, _, cx| {
        view.choose_tab(Choice::Report(Group::NotDeleted), cx)
    });

    assert!(start.elapsed().as_millis() < 300, "{:?}", start.elapsed());
    assert_eq!(names(&app, cx).len(), 100_000);
}

#[gpui_kit::test]
async fn legend_names_only_colors_with_files_of_that_kind(cx: &mut TestAppContext) {
    let mut folder = folder_result();
    folder.status = RootStatus::Failed;
    folder.root_removed = false;
    folder.files_overwritten = 0;
    folder.files_failed = 0;
    folder.files_may_be_recoverable = 0;
    folder.files_not_started = 0;
    folder.directories_removed = 0;
    folder.links_removed = 0;
    folder.bytes_overwritten = 0;
    folder.failures.clear();
    let report = Report::new(&reported(vec![folder]), None);
    assert!(report.has(Group::NotDeleted));
    assert_eq!(report.files(Group::NotDeleted), 0);

    let (_dir, app) = shown(report, cx).await;
    app.read(cx, |view| {
        let hint = view.hint();
        assert!(!hint.contains("Bright red"), "{hint}");
        assert!(hint.is_empty() || !hint.contains("still here"), "{hint}");
    });
}
