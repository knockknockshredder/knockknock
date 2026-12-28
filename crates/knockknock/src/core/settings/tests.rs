use super::*;
use crate::core::test_dir::temp_dir;

fn folder() -> (tempfile::TempDir, DataDir) {
    let temp = temp_dir();
    let dir = DataDir::new(temp.path());
    (temp, dir)
}

fn load(content: impl AsRef<[u8]>) -> Settings {
    let (_temp, dir) = folder();
    std::fs::write(file(&dir), content).expect("write settings");
    SettingsStore::load(dir).settings()
}

#[test]
fn settings_of_0_7_1_load_unchanged() {
    let settings = load(
        r#"{
            "auto_clear_log": true,
            "log_obfuscation": "partial_mask",
            "left_sidebar_width": 21.5,
            "right_sidebar_width": 25.0,
            "protect_system_files": false
        }"#,
    );

    assert_eq!(
        settings,
        Settings {
            path_display: PathDisplay::PartlyHidden,
            auto_clear_log: true,
            protect_system_files: false,
            ..Settings::default()
        }
    );
}

#[test]
fn a_bad_value_falls_back_alone() {
    let settings = load(
        r#"{
            "auto_clear_log": true,
            "log_obfuscation": "unknown",
            "overwrite_method": "legacy_three_pass",
            "write_check": 7,
            "protect_system_files": false
        }"#,
    );

    assert_eq!(
        settings,
        Settings {
            auto_clear_log: true,
            overwrite_method: DeletionMethod::LegacyThreePass,
            protect_system_files: false,
            ..Settings::default()
        }
    );
}

#[test]
fn protection_stays_on_in_doubt() {
    let (_temp, dir) = folder();
    assert!(stored_protect_system_files(&dir), "missing file");
    std::fs::create_dir(file(&dir)).expect("directory in place of the file");
    assert!(stored_protect_system_files(&dir), "unreadable file");

    for content in [
        &[0xff, 0xfe, 0xfd][..],
        b"{ not json",
        b"{}",
        br#"[null, null, false]"#,
        br#"{"protect_system_files": "false"}"#,
        br#"{"protect_system_files": null}"#,
        br#"{"protect_system_files": true, "protect_system_files": false}"#,
    ] {
        assert!(
            load(content).protect_system_files,
            "{}",
            String::from_utf8_lossy(content)
        );
    }
}

#[test]
fn saved_values_are_stored() {
    let (_temp, dir) = folder();
    let mut store = SettingsStore::load(dir.clone());
    store.set_path_display(PathDisplay::Numbered).unwrap();
    store.set_auto_clear_log(true).unwrap();
    store
        .set_overwrite_method(DeletionMethod::LegacyThreePass)
        .unwrap();
    store.set_write_check(WriteCheck::Full).unwrap();
    store.disable_protection(ProtectionOffConfirmed).unwrap();

    assert!(!stored_protect_system_files(&dir));
    assert_eq!(
        SettingsStore::load(dir.clone()).settings(),
        store.settings()
    );

    store.enable_protection().unwrap();
    assert!(stored_protect_system_files(&dir));
}

#[test]
fn a_failed_save_changes_nothing() {
    let (_temp, dir) = folder();
    let mut store = SettingsStore::load(dir.clone());
    store.set_auto_clear_log(true).unwrap();
    let before = store.settings();
    // A folder where the temporary file belongs makes the write fail.
    std::fs::create_dir(file(&dir).with_extension("tmp")).expect("block the temporary file");

    assert!(store.disable_protection(ProtectionOffConfirmed).is_err());

    assert_eq!(store.settings(), before);
    assert_eq!(SettingsStore::load(dir).settings(), before);
}

#[test]
fn settings_of_0_6_0_load_unchanged() {
    let settings = load(
        r#"{
            "auto_clear_log": true,
            "log_obfuscation": "numbered",
            "left_sidebar_width": 21.5,
            "right_sidebar_width": 7.25
        }"#,
    );

    assert_eq!(
        settings,
        Settings {
            path_display: PathDisplay::Numbered,
            auto_clear_log: true,
            ..Settings::default()
        }
    );
    assert!(settings.protect_system_files);
}
