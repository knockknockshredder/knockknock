use std::path::PathBuf;

use super::*;
use crate::core::faults::{fail, Step};

mod attempts;

const PIN: &str = "123456";
const OTHER: &str = "654321";

fn pin(digits: &str) -> Pin {
    Pin::new(digits.to_string()).expect("a valid PIN")
}

struct Fixture {
    temp: tempfile::TempDir,
    store: PinStore,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temporary directory");
        let store = PinStore::new(DataDir::new(temp.path()));
        Self { temp, store }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        std::fs::write(self.path(name), content).expect("write");
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).expect("read")
    }

    fn protection(&self) -> Protection {
        self.store.protection().expect("readable state")
    }
}

/// A `pin.json` as 0.7.1 writes it, at the cheapest cost.
fn pin_json(digits: &str) -> String {
    format!(r#"{{"pin_hash":"{}"}}"#, bcrypt::hash(digits, 4).unwrap())
}

#[test]
fn a_new_folder_has_made_no_choice() {
    assert_eq!(Fixture::new().protection(), Protection::NeverChosen);
}

#[test]
fn creating_a_pin_turns_protection_on_in_the_0_7_files() {
    let f = Fixture::new();

    let created = f.store.create(&exclusive(), &pin(PIN)).unwrap();

    assert!(created.durable);
    assert_eq!(f.protection(), Protection::On);
    let stored: serde_json::Value = serde_json::from_str(&f.read("pin.json")).unwrap();
    assert_eq!(stored.as_object().unwrap().len(), 1);
    let hash = stored["pin_hash"].as_str().unwrap();
    assert!(bcrypt::verify(PIN, hash).unwrap());
    assert!(hash.starts_with("$2b$04$"), "cheap cost in tests only");
    assert_eq!(f.read("pin_enabled"), "1");
    assert!(!f.path("pin.tmp").exists());
}

#[cfg(unix)]
#[test]
fn the_files_are_for_their_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let _ = f.store.create(&exclusive(), &pin(PIN)).unwrap();
    for (name, mode) in [("pin.json", 0o600), ("pin_enabled", 0o600), ("", 0o700)] {
        let found = std::fs::metadata(f.path(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(found & 0o777, mode, "{name}");
    }
}

#[test]
fn a_second_pin_cannot_replace_the_first() {
    let f = Fixture::new();
    let _ = f.store.create(&exclusive(), &pin(PIN)).unwrap();
    let before = f.read("pin.json");

    let error = f.store.create(&exclusive(), &pin(OTHER)).unwrap_err();

    assert!(matches!(error, CreateError::AlreadySet), "{error:?}");
    assert_eq!(f.read("pin.json"), before);
}

#[test]
fn a_stored_hash_means_on_whatever_the_old_switch_said() {
    for switch in [Some("0"), Some("1"), Some("junk"), None] {
        let f = Fixture::new();
        f.write("pin.json", pin_json(PIN));
        if let Some(value) = switch {
            f.write("pin_enabled", value);
        }
        assert_eq!(f.protection(), Protection::On, "{switch:?}");
    }
    let f = Fixture::new();
    f.write("pin.json", pin_json(PIN));
    std::fs::create_dir(f.path("pin_enabled")).unwrap();
    assert_eq!(f.protection(), Protection::On, "unreadable switch");
}

#[test]
fn without_a_hash_only_a_stored_off_means_off() {
    let f = Fixture::new();
    f.write("pin_enabled", "0");
    assert_eq!(f.protection(), Protection::Off);
    // 0.7.1 stopping while it removed the PIN leaves this.
    f.write("pin_enabled", "1");
    assert_eq!(f.protection(), Protection::NeverChosen);
}

#[test]
fn damaged_files_are_an_error_and_stay_as_they_are() {
    let contents: [&[u8]; 9] = [
        b"",
        b"{",
        b"{}",
        b"[]",
        br#"{"pin_hash":5}"#,
        br#"{"pin_hash":"1234"}"#,
        br#"{"pin_hash":null}"#,
        br#"{"previous_pin_hash":"x"}"#,
        &[0xff, 0xfe],
    ];
    for content in contents {
        let f = Fixture::new();
        f.write("pin.json", content);
        // Even a stored "off" does not excuse a damaged PIN file.
        f.write("pin_enabled", "0");

        let shown = String::from_utf8_lossy(content);
        let state = f.store.protection();
        assert!(
            matches!(state, Err(FileError::Damaged("pin.json"))),
            "{shown}: {state:?}"
        );
        let created = f.store.create(&exclusive(), &pin(PIN));
        assert!(matches!(created, Err(CreateError::File(_))), "{shown}");
        assert_eq!(
            std::fs::read(f.path("pin.json")).unwrap(),
            content,
            "{shown}"
        );
    }

    let f = Fixture::new();
    f.write("pin_enabled", "off");
    let state = f.store.protection();
    assert!(
        matches!(state, Err(FileError::Damaged("pin_enabled"))),
        "{state:?}"
    );
}

#[test]
fn unreadable_files_are_an_error_not_off() {
    for name in ["pin.json", "pin_enabled"] {
        let f = Fixture::new();
        std::fs::create_dir(f.path(name)).unwrap();

        let state = f.store.protection();

        assert!(
            matches!(state, Err(FileError::Unreadable(file, _)) if file == name),
            "{state:?}"
        );
        assert!(f.store.create(&exclusive(), &pin(PIN)).is_err());
    }
}

#[test]
fn an_unfinished_pin_change_is_on_and_is_not_overwritten() {
    let f = Fixture::new();
    let record = r#"{"pin_hash":"a","previous_pin_hash":"b","previous_vault_salt":[1,2]}"#;
    f.write("pin.json", record);

    assert_eq!(f.protection(), Protection::On);
    assert!(matches!(
        f.store.create(&exclusive(), &pin(PIN)),
        Err(CreateError::AlreadySet)
    ));
    assert_eq!(f.read("pin.json"), record);
}

#[test]
fn a_pin_that_cannot_be_written_changes_nothing() {
    for off in [false, true] {
        for step in [Step::Create, Step::Write, Step::Rename] {
            let f = Fixture::new();
            if off {
                f.write("pin_enabled", "0");
            }
            let before = f.protection();
            let _fault = fail(step, "pin.json");

            let error = f.store.create(&exclusive(), &pin(PIN)).unwrap_err();

            assert!(matches!(error, CreateError::NotStored(_)), "{error:?}");
            assert_eq!(f.protection(), before, "{step:?}");
            assert!(!f.path("pin.json").exists());
        }
    }
}

#[test]
fn a_pin_in_place_but_not_synced_counts_as_set() {
    let f = Fixture::new();
    let _fault = fail(Step::SyncRename, "pin.json");

    let created = f.store.create(&exclusive(), &pin(PIN)).unwrap();

    assert!(!created.durable);
    assert_eq!(f.protection(), Protection::On);
}

#[test]
fn a_switch_that_cannot_be_written_leaves_protection_on() {
    for step in [Step::Write, Step::Rename, Step::SyncRename] {
        let f = Fixture::new();
        f.write("pin_enabled", "0");
        let _fault = fail(step, "pin_enabled");

        let _ = f.store.create(&exclusive(), &pin(PIN)).unwrap();

        assert_eq!(f.protection(), Protection::On, "{step:?}");
    }
}

#[test]
fn the_store_can_be_moved_off_the_interface_thread() {
    fn movable<T: Send + Sync + Clone + 'static>() {}
    movable::<PinStore>();
    fn sendable<T: Send + 'static>() {}
    sendable::<Pin>();
    sendable::<Authorized>();
}
