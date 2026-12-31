use std::cell::Cell;
use std::time::Duration;

use super::*;

/// An arbitrary time, seconds since 1970.
const START: u64 = 1_800_000_000;
const DAY: u64 = 86_400;

thread_local! {
    static NOW: Cell<u64> = const { Cell::new(START) };
}

fn now() -> u64 {
    NOW.get()
}

fn advance(seconds: u64) {
    NOW.set(now() + seconds);
}

fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

impl Fixture {
    /// A folder with `PIN` set and the test clock.
    fn protected() -> Self {
        NOW.set(START);
        let mut f = Self::new();
        f.store = PinStore::with_clock(DataDir::new(f.temp.path()), now);
        f.write("pin.json", pin_json(PIN));
        f
    }

    /// The same files as the app finds them after a restart.
    fn restarted(&self) -> PinStore {
        PinStore::with_clock(DataDir::new(self.temp.path()), now)
    }

    fn try_pin(&self, digits: &str) -> Result<Authorized, CheckError> {
        self.store.authorize(Some(&pin(digits)))
    }

    fn wrong(&self) -> AfterWrong {
        match self.try_pin(OTHER) {
            Err(CheckError::Wrong(after)) => after,
            other => panic!("expected a wrong PIN, got {other:?}"),
        }
    }

    /// Make `count` wrong tries, sitting out every wait.
    fn wrong_times(&self, count: u32) {
        for _ in 0..count {
            if let AfterWrong::Wait(wait) = self.wrong() {
                advance(wait.as_secs());
            }
        }
    }

    fn wait(&self) -> Option<Duration> {
        self.store.remaining_wait().expect("readable lockout")
    }

    fn lockout(&self) -> serde_json::Value {
        serde_json::from_str(&self.read("lockout.json")).expect("lockout JSON")
    }

    fn assert_waiting(&self, seconds: u64) {
        assert_eq!(self.wait(), Some(secs(seconds)));
        for digits in [PIN, OTHER] {
            let result = self.try_pin(digits);
            assert!(
                matches!(result, Err(CheckError::Waiting(left)) if left == secs(seconds)),
                "{result:?}"
            );
        }
    }
}

#[test]
fn the_right_pin_is_authorized_and_a_missing_one_is_not() {
    let f = Fixture::protected();

    assert!(f.try_pin(PIN).is_ok());
    let missing = f.store.authorize(None);

    assert!(
        matches!(missing, Err(CheckError::PinRequired)),
        "{missing:?}"
    );
    assert!(!f.path("lockout.json").exists(), "nothing was counted");
}

#[test]
fn a_created_pin_is_the_one_that_is_asked() {
    let f = Fixture::new();
    let _ = f.store.create(&exclusive(), &pin(PIN)).unwrap();

    assert!(f.try_pin(PIN).is_ok());
    assert!(matches!(f.try_pin(OTHER), Err(CheckError::Wrong(_))));
}

#[test]
fn off_needs_no_pin_and_no_choice_authorizes_nothing() {
    let f = Fixture::new();
    for attempt in [f.store.authorize(None), f.try_pin(PIN)] {
        assert!(matches!(attempt, Err(CheckError::NotChosen)), "{attempt:?}");
    }

    f.write("pin_enabled", "0");
    f.write("lockout.json", "not read while off");

    assert!(f.store.authorize(None).is_ok());
    assert!(f.try_pin(PIN).is_ok());
    assert!(PinStore::new(DataDir::new(f.temp.path()))
        .authorize(None)
        .is_ok());
}

#[test]
fn a_damaged_or_unreadable_pin_file_authorizes_nothing() {
    let f = Fixture::protected();
    f.write("pin.json", "{}");
    f.write("pin_enabled", "0");
    for attempt in [f.store.authorize(None), f.try_pin(PIN)] {
        assert!(
            matches!(attempt, Err(CheckError::File(FileError::Damaged(_)))),
            "{attempt:?}"
        );
    }

    std::fs::remove_file(f.path("pin.json")).unwrap();
    std::fs::create_dir(f.path("pin.json")).unwrap();
    let attempt = f.store.authorize(None);
    assert!(
        matches!(attempt, Err(CheckError::File(FileError::Unreadable(..)))),
        "{attempt:?}"
    );
}

#[test]
fn five_free_tries_then_waits_that_double_up_to_five_minutes() {
    let f = Fixture::protected();
    for left in [4, 3, 2, 1] {
        assert_eq!(f.wrong(), AfterWrong::TriesLeft(left));
        assert_eq!(f.wait(), None);
    }
    for seconds in [30, 60, 120, 240, 300, 300] {
        assert_eq!(f.wrong(), AfterWrong::Wait(secs(seconds)));
        f.assert_waiting(seconds);
        advance(seconds);
    }
}

#[test]
fn a_wrong_try_is_on_disk_when_it_is_returned() {
    let f = Fixture::protected();
    let _ = f.wrong();
    assert_eq!(f.lockout()["failed_attempts"], 1);
    assert!(f.lockout()["lockout_until_unix"].is_null());

    f.wrong_times(3);
    let _ = f.wrong();
    assert_eq!(f.lockout()["failed_attempts"], 5);
    assert_eq!(f.lockout()["lockout_until_unix"], START + 30);
}

#[test]
fn tries_during_a_wait_are_not_counted() {
    let f = Fixture::protected();
    f.wrong_times(4);
    let _ = f.wrong();
    let before = f.read("lockout.json");

    f.assert_waiting(30);

    assert_eq!(f.read("lockout.json"), before);
}

#[test]
fn count_and_wait_survive_a_restart_and_the_right_pin_resets_both() {
    let mut f = Fixture::protected();
    f.wrong_times(4);
    let _ = f.wrong();
    advance(10);

    f.store = f.restarted();
    f.assert_waiting(20);
    advance(20);
    assert!(f.try_pin(PIN).is_ok());

    assert!(!f.path("lockout.json").exists());
    assert_eq!(f.wrong(), AfterWrong::TriesLeft(4));
}

#[test]
fn a_try_that_cannot_be_stored_is_not_checked() {
    for step in [Step::Write, Step::Rename, Step::SyncRename] {
        let f = Fixture::protected();
        let _fault = fail(step, "lockout.json");

        // The answer is the same for a right and a wrong PIN.
        for digits in [PIN, OTHER] {
            let result = f.try_pin(digits);
            assert!(
                matches!(result, Err(CheckError::NotStored(_))),
                "{step:?} {result:?}"
            );
        }
    }
}

#[test]
fn a_try_is_counted_before_the_pin_is_checked() {
    let f = Fixture::protected();
    // Well formed, but bcrypt refuses the cost, so the check itself fails.
    f.write("pin.json", pin_json(PIN).replace("$2b$04$", "$2b$99$"));

    let result = f.try_pin(PIN);

    assert!(
        matches!(result, Err(CheckError::File(FileError::Damaged(_)))),
        "{result:?}"
    );
    assert_eq!(f.lockout()["failed_attempts"], 1);
}

#[test]
fn a_count_that_cannot_be_reset_does_not_authorize() {
    let f = Fixture::protected();
    let _fault = fail(Step::Remove, "lockout.json");

    let result = f.try_pin(PIN);

    assert!(
        matches!(result, Err(CheckError::NotStored(_))),
        "{result:?}"
    );
}

#[test]
fn parallel_tries_get_no_extra_guesses() {
    let f = Fixture::protected();
    let wrong = std::thread::scope(|scope| {
        let tries: Vec<_> = (0..20)
            .map(|_| {
                let store = f.restarted();
                scope.spawn(move || store.authorize(Some(&pin(OTHER))))
            })
            .collect();
        tries
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(|result| matches!(result, Err(CheckError::Wrong(_))))
            .count()
    });

    assert_eq!(wrong, 5);
    assert_eq!(f.lockout()["failed_attempts"], 5);
}

#[test]
fn a_damaged_lockout_file_locks_for_a_day_across_restarts() {
    for content in [&b"not json {{{"[..], b"{}", &[0xff, 0xfe]] {
        let mut f = Fixture::protected();
        f.write("lockout.json", content);

        f.assert_waiting(DAY);
        advance(3600);
        f.store = f.restarted();
        f.assert_waiting(DAY - 3600);
        advance(DAY - 3600);
        // The waits go on from the limit, not from the start.
        assert_eq!(f.wrong(), AfterWrong::Wait(secs(300)));
        advance(300);
        assert!(f.try_pin(PIN).is_ok());
    }
}

#[test]
fn a_lock_that_cannot_be_stored_still_refuses() {
    let f = Fixture::protected();
    f.write("lockout.json", "junk");
    let _fault = fail(Step::Write, "lockout.json");

    let result = f.try_pin(PIN);

    assert!(
        matches!(result, Err(CheckError::NotStored(_))),
        "{result:?}"
    );
    assert!(f.store.remaining_wait().is_err());
}

#[test]
fn an_unreadable_lockout_file_refuses() {
    let f = Fixture::protected();
    std::fs::create_dir(f.path("lockout.json")).unwrap();

    let result = f.try_pin(PIN);

    assert!(
        matches!(result, Err(CheckError::File(FileError::Unreadable(..)))),
        "{result:?}"
    );
}

#[test]
fn a_lockout_file_of_0_7_1_is_honoured() {
    let old = |attempts: u32, left: u64| {
        format!(
            "{{\n  \"failed_attempts\": {attempts},\n  \"lockout_until_unix\": {}\n}}",
            START + left
        )
    };
    // 0.7.1 waited five minutes from the third wrong try on.
    for (attempts, left) in [(3, 300), (5, 250), (8, 120)] {
        let f = Fixture::protected();
        f.write("lockout.json", old(attempts, left));
        f.assert_waiting(left);
        assert_eq!(f.read("lockout.json"), old(attempts, left));
    }

    let f = Fixture::protected();
    f.write("lockout.json", old(3, 300));
    advance(300);
    assert_eq!(f.wrong(), AfterWrong::TriesLeft(1));
}

#[test]
fn a_clock_set_back_does_not_lengthen_a_wait() {
    let short = Fixture::protected();
    short.wrong_times(4);
    let _ = short.wrong();
    let damaged = Fixture::protected();
    damaged.write("lockout.json", "junk");
    assert_eq!(damaged.wait(), Some(secs(DAY)));
    let old = Fixture::protected();
    old.write(
        "lockout.json",
        format!(
            r#"{{"failed_attempts":3,"lockout_until_unix":{}}}"#,
            START + 300
        ),
    );

    for (f, length) in [(short, 30), (damaged, DAY), (old, 300)] {
        NOW.set(START - 10 * DAY);
        f.assert_waiting(length);
        advance(length);
        assert_eq!(f.wait(), None, "{length}");
        assert!(f.try_pin(PIN).is_ok());
    }
}

#[test]
fn a_clock_set_forward_ends_the_wait() {
    let f = Fixture::protected();
    f.wrong_times(4);
    let _ = f.wrong();

    advance(DAY);

    assert_eq!(f.wait(), None);
}

#[test]
fn a_new_pin_starts_with_no_count() {
    let f = Fixture::protected();
    f.wrong_times(4);
    let _ = f.wrong();
    std::fs::remove_file(f.path("pin.json")).unwrap();

    {
        let _fault = fail(Step::Remove, "lockout.json");
        let refused = f.store.create(&exclusive(), &pin(PIN));
        assert!(
            matches!(refused, Err(CreateError::NotStored(_))),
            "{refused:?}"
        );
        assert!(!f.path("pin.json").exists());
    }
    let _ = f.store.create(&exclusive(), &pin(PIN)).unwrap();

    assert!(f.try_pin(PIN).is_ok());
}

#[test]
fn the_pin_files_of_0_6_0_load_unchanged() {
    const HASH: &str =
        r#"{"pin_hash":"$2b$12$abcdefghijklmnopqrstuuJ0m7K3xLQ5g5z7o1Z3b1G1j1j1j1j1j"}"#;
    const LOCKOUT: &str = "{\n  \"failed_attempts\": 3,\n  \"lockout_until_unix\": 1767225600\n}";
    let f = Fixture::protected();
    NOW.set(1_767_225_600 - 100);
    f.write("pin.json", HASH);
    f.write("lockout.json", LOCKOUT);
    f.write("pin_enabled", "1");

    assert_eq!(f.protection(), Protection::On);
    assert_eq!(f.wait(), Some(secs(100)));
    assert_eq!(f.read("pin.json"), HASH);
    assert_eq!(f.read("lockout.json"), LOCKOUT);
    assert_eq!(f.read("pin_enabled"), "1");
}

#[test]
fn the_lockout_file_is_replaced_without_overwriting_it() {
    let f = Fixture::protected();
    let _ = f.wrong();
    let before = f.read("lockout.json");
    std::fs::hard_link(f.path("lockout.json"), f.path("kept.json")).unwrap();

    let _ = f.wrong();

    assert_eq!(f.read("kept.json"), before);
}
