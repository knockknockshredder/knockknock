use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Role, TestAppContext};

use super::super::app::Page;
use super::super::edit::tests::{empty_computer, open, open_sized, preset, session};
use super::super::modal::Modal;
use super::SettingKey;
use crate::core::settings::{PathDisplay, SettingsStore};
use crate::core::{DataDir, DeletionMethod, WriteCheck};

fn dir_of(app: &super::super::edit::tests::App_, cx: &mut TestAppContext) -> DataDir {
    app.read(cx, |view| view.session.as_ref().unwrap().dir.clone())
}

#[gpui_kit::test]
async fn controls_store_values_and_reload_shows_them(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dir = dir_of(&app, cx);
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));

    app.click(cx, "setting-overwrite-1");
    app.click(cx, "setting-write-check-2");
    app.click(cx, "setting-path-display-1");
    app.click(cx, "setting-auto-clear-log");
    app.wait(cx, |view| {
        let s = view.settings_page.current();
        s.overwrite_method == DeletionMethod::LegacyThreePass
            && s.write_check == WriteCheck::Full
            && s.path_display == PathDisplay::Numbered
            && s.auto_clear_log
    });
    app.read(cx, |view| {
        assert_eq!(view.path_display, PathDisplay::Numbered)
    });

    let stored = SettingsStore::load(dir.clone()).settings();
    assert_eq!(stored.overwrite_method, DeletionMethod::LegacyThreePass);
    assert_eq!(stored.write_check, WriteCheck::Full);
    assert_eq!(stored.path_display, PathDisplay::Numbered);
    assert!(stored.auto_clear_log);

    drop(app);
    let session2 = crate::ui::session::Session::on(dir.clone(), empty_computer(temp.path()));
    let app2 = open(session2, cx).await;
    app2.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app2.read(cx, |view| {
        let s = view.settings_page.current();
        assert_eq!(s.overwrite_method, DeletionMethod::LegacyThreePass);
        assert_eq!(s.write_check, WriteCheck::Full);
        assert_eq!(s.path_display, PathDisplay::Numbered);
        assert!(s.auto_clear_log);
    });
}

#[gpui_kit::test]
async fn first_change_fails_second_succeeds_only_second_is_stored(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dir = dir_of(&app, cx);
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));

    // Simulate: first op (overwrite) failed, second (write_check) succeeded.
    app.update(cx, |view, _, cx| {
        let saved = view.settings_page.current();
        view.finish_op(SettingKey::Overwrite, saved, false, cx);
        let mut after = view.settings_page.current();
        after.write_check = WriteCheck::Full;
        view.finish_op(SettingKey::WriteCheck, after, true, cx);
    });
    app.read(cx, |view| {
        let s = view.settings_page.current();
        assert_eq!(s.overwrite_method, DeletionMethod::Automatic);
        assert_eq!(s.write_check, WriteCheck::Full);
        assert!(view.settings_page.error_for(SettingKey::Overwrite));
        assert!(!view.settings_page.error_for(SettingKey::WriteCheck));
    });
    // The real file is unchanged by the simulated failure; real store was not used.
    let stored = SettingsStore::load(dir).settings();
    assert_eq!(stored.overwrite_method, DeletionMethod::Automatic);
}

#[gpui_kit::test]
async fn two_quick_changes_to_different_settings_are_both_stored(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dir = dir_of(&app, cx);
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));

    app.click(cx, "setting-overwrite-1");
    app.click(cx, "setting-write-check-2");
    app.wait(cx, |view| {
        let s = view.settings_page.current();
        s.overwrite_method == DeletionMethod::LegacyThreePass && s.write_check == WriteCheck::Full
    });

    let stored = SettingsStore::load(dir).settings();
    assert_eq!(stored.overwrite_method, DeletionMethod::LegacyThreePass);
    assert_eq!(stored.write_check, WriteCheck::Full);
}

#[gpui_kit::test]
async fn protection_off_needs_confirmation_and_escape_enter_cancel_keep_it_on(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dir = dir_of(&app, cx);
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));

    app.click(cx, "setting-protect-system-files");
    app.read(cx, |view| {
        assert!(matches!(view.modal, Some(Modal::ProtectionOff(_))))
    });
    app.act(cx, |window, cx| window.press("escape", cx));
    app.read(cx, |view| assert!(view.modal.is_none()));
    assert!(
        SettingsStore::load(dir.clone())
            .settings()
            .protect_system_files
    );

    // Enter on the focused Cancel button closes the dialog but must not confirm.
    app.click(cx, "setting-protect-system-files");
    app.act(cx, |window, cx| window.press("enter", cx));
    app.read(cx, |view| assert!(view.modal.is_none()));
    assert!(
        SettingsStore::load(dir.clone())
            .settings()
            .protect_system_files
    );

    // Cancel button keeps it on.
    app.click(cx, "setting-protect-system-files");
    app.click(cx, "protection-off-cancel");
    app.read(cx, |view| assert!(view.modal.is_none()));
    assert!(
        SettingsStore::load(dir.clone())
            .settings()
            .protect_system_files
    );

    // Confirm turns it off.
    app.click(cx, "setting-protect-system-files");
    app.click(cx, "protection-off-confirm");
    app.wait(cx, |view| {
        !view.settings_page.current().protect_system_files
    });
    assert!(
        !SettingsStore::load(dir.clone())
            .settings()
            .protect_system_files
    );

    // Turning on needs no confirmation.
    app.click(cx, "setting-protect-system-files");
    app.wait(cx, |view| view.settings_page.current().protect_system_files);
    assert!(SettingsStore::load(dir).settings().protect_system_files);
}

#[gpui_kit::test]
async fn protection_off_refuses_while_deletion_runs(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app.update(cx, |view, _, cx| {
        view.modal = Some(Modal::ProtectionOff(super::ProtectionOffDialog::new(cx)));
        let deletion = super::super::edit::tests::running_deletion(view);
        view.deletion = Some(deletion);
    });
    app.update(cx, |view, window, cx| {
        view.confirm_protection_off(window, cx)
    });
    app.read(cx, |view| {
        assert!(view.settings_page.current().protect_system_files);
        assert!(matches!(view.modal, Some(Modal::ProtectionOff(_))));
    });
}

#[gpui_kit::test]
async fn deletion_group_is_disabled_during_deletion(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| {
        let deletion = super::super::edit::tests::running_deletion(view);
        view.deletion = Some(deletion);
        view.show(Page::Settings, cx);
    });
    // A running deletion forces the files view; the guard itself must still hold.
    app.read(cx, |view| {
        assert!(view.running());
        assert!(view.deleting());
    });
    app.update(cx, |view, _, cx| {
        view.apply_setting(super::Op::Overwrite(DeletionMethod::LegacyThreePass), cx);
    });
    app.read(cx, |view| {
        assert_eq!(
            view.settings_page.current().overwrite_method,
            DeletionMethod::Automatic
        );
    });
}

#[gpui_kit::test]
async fn segmented_can_be_changed_with_keyboard(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app.act(cx, |window, cx| {
        window.click("setting-write-check-1", cx);
    });
    app.read(cx, |view| {
        assert_eq!(view.settings_page.current().write_check, WriteCheck::Spot);
    });
    app.act(cx, |window, cx| {
        window.press("right", cx);
    });
    app.wait(cx, |view| {
        view.settings_page.current().write_check == WriteCheck::Full
    });
}

#[gpui_kit::test]
async fn settings_page_has_accessible_names(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open_sized(session, (1200., 800.), cx).await;
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));
    app.act(cx, |window, _| {
        let group = window.find("setting-overwrite");
        assert_eq!(group.role(), Some(Role::RadioGroup));
        assert_eq!(group.label(), Some("Overwrite"));
        let radio = window.find("setting-overwrite-0");
        assert_eq!(radio.role(), Some(Role::RadioButton));
        assert_eq!(radio.label(), Some("Automatic"));
    });
}

#[gpui_kit::test]
async fn failed_save_keeps_old_value_and_shows_line(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path(), empty_computer(temp.path()));
    preset(&session, "Sources", Vec::new());
    let app = open(session, cx).await;
    let dir = dir_of(&app, cx);
    app.update(cx, |view, _, cx| view.show(Page::Settings, cx));

    // Make the target directory unwritable by pointing at an invalid path.
    let bad_parent = temp.path().join("not_a_dir");
    std::fs::write(&bad_parent, "x").unwrap();
    let bad = bad_parent.join("settings");
    let bad_store = SettingsStore::load(DataDir::new(&bad));
    app.update(cx, |view, _, _cx| {
        view.settings_page.store = Some(std::sync::Arc::new(std::sync::Mutex::new(bad_store)));
    });

    app.click(cx, "setting-write-check-0");
    app.wait(cx, |view| {
        view.settings_page.error_for(SettingKey::WriteCheck)
    });
    app.read(cx, |view| {
        assert_eq!(view.settings_page.current().write_check, WriteCheck::Spot);
    });
    // The original file was never created/changed.
    assert_eq!(
        SettingsStore::load(dir).settings().write_check,
        WriteCheck::Spot
    );
}
