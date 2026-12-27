//! Every test has a data folder of its own. A new [`PresetStore`] on the same
//! folder is the app after a restart.

use std::fs;
use std::path::PathBuf;

use super::file::VAULT;
use super::*;
use crate::core::faults::{crash_at, fail, fail_all, Step};
use crate::core::pin::{
    Authorized, CheckError, ForgotPinConfirmed, NoPinConfirmed, Pin, PinStore, Protection, ResetBy,
};
use crate::core::DataDir;

mod change;
mod file;
mod payload;
mod protection;
mod store;

const PIN: &str = "111111";
const NEW: &str = "222222";
const PIN_FILE: &str = "pin.json";
const SWITCH: &str = "pin_enabled";

fn pin(digits: &str) -> Pin {
    Pin::new(digits.to_string()).unwrap()
}

fn file_item(path: &str) -> Item {
    Item::Path {
        path: path.to_string(),
        kind: PathKind::File,
    }
}

/// One preset of this name with one file in it.
fn list(name: &str) -> Vec<Preset> {
    vec![Preset {
        id: PresetId::random(),
        name: name.to_string(),
        items: vec![file_item("pending.txt")],
    }]
}

fn names(presets: &[Preset]) -> Vec<&str> {
    presets.iter().map(|preset| preset.name.as_str()).collect()
}

struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn dir(&self) -> DataDir {
        DataDir::new(self.temp.path())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap()
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn vault(&self) -> VaultFile {
        VaultFile::new(&self.dir())
    }

    fn pins(&self) -> PinStore {
        PinStore::new(self.dir())
    }

    fn protection(&self) -> Protection {
        self.pins().protection().unwrap()
    }

    fn authorize(&self, digits: &str) -> Result<Authorized, CheckError> {
        self.pins().authorize(Some(&pin(digits)))
    }

    /// The app after a restart, unlocked with this PIN.
    fn unlocked(&self, digits: &str) -> PresetStore {
        let store = PresetStore::new(self.dir());
        let authorized = self.authorize(digits).unwrap();
        store.open(authorized, Some(pin(digits))).unwrap();
        store
    }

    /// The PIN is on and one preset "first" is saved.
    fn with_list() -> (Self, PresetStore) {
        let f = Self::new();
        let store = PresetStore::new(f.dir());
        assert!(store.turn_on(pin(PIN)).unwrap().saved.is_ok());
        add(&store, "first");
        (f, store)
    }

    /// The PIN is off and one preset "first" is in memory.
    fn without_pin() -> (Self, PresetStore) {
        let f = Self::new();
        let store = PresetStore::new(f.dir());
        store.start_without_pin(NoPinConfirmed).unwrap();
        let _ = store.create("first").unwrap();
        (f, store)
    }

    /// Exactly one of the two PINs gets in, and it opens this list.
    fn assert_only(&self, right: &str, wrong: &str, expected: &[&str]) {
        assert!(
            matches!(self.authorize(wrong), Err(CheckError::Wrong(_))),
            "{wrong} must be refused"
        );
        assert_eq!(names(&self.unlocked(right).presets()), expected);
        let stored = String::from_utf8(self.read(PIN_FILE)).unwrap();
        assert!(!stored.contains("previous"), "one hash must be left");
    }

    /// Finish an interrupted change and say which of the two PINs counts.
    fn valid_pin(&self) -> &'static str {
        let valid: Vec<_> = [PIN, NEW]
            .into_iter()
            .filter(|digits| self.authorize(digits).is_ok())
            .collect();
        assert_eq!(valid.len(), 1, "exactly one PIN must count: {valid:?}");
        valid[0]
    }

    /// A second name for a file's content, to see what happens to it after the
    /// file's own name has moved on.
    fn witness(&self, name: &str) -> Witness {
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("witness");
        fs::hard_link(self.path(name), &path).unwrap();
        Witness {
            original: fs::read(&path).unwrap(),
            path,
            _outside: outside,
        }
    }
}

fn add(store: &PresetStore, name: &str) {
    store.create(name).unwrap().1.save().unwrap();
}

struct Witness {
    _outside: tempfile::TempDir,
    path: PathBuf,
    original: Vec<u8>,
}

impl Witness {
    fn is_overwritten(&self) -> bool {
        let now = fs::read(&self.path).unwrap();
        assert_eq!(now.len(), self.original.len(), "overwritten in place");
        now != self.original
    }
}

/// Run `operation` once for every step at which the app can be killed, restart
/// a few times that are killed as well, and `check` what is left. Returns the
/// number of steps.
fn kill_everywhere(
    setup: impl Fn() -> (Fixture, PresetStore),
    operation: impl Fn(&PresetStore, Authorized),
    check: impl Fn(&Fixture, usize),
) -> usize {
    for stop_at in 0.. {
        let (f, store) = setup();
        let authorized = f.authorize(PIN).unwrap();
        let killed = {
            let guard = crash_at(stop_at);
            operation(&store, authorized);
            guard.interrupted()
        };
        drop(store);
        if !killed {
            return stop_at;
        }
        for restart_stop in 0..10 {
            let _guard = crash_at(restart_stop);
            for digits in [PIN, NEW] {
                if let Ok(authorized) = f.authorize(digits) {
                    let _ = PresetStore::new(f.dir()).open(authorized, Some(pin(digits)));
                }
            }
        }
        // The tries above are not what is tested here.
        let _ = fs::remove_file(f.path("lockout.json"));
        check(&f, stop_at);
    }
    unreachable!()
}
