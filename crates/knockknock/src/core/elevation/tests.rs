//! The administrator prompt is never opened here: a stand-in answers for it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::core::faults::{fail, Step as FaultStep};
use crate::core::pin::{ForgotPinConfirmed, NoPinConfirmed, Pin, ResetBy};
use crate::core::review::Reviews;
use crate::core::run::{RootResultDto, RootStatus};
use crate::core::scan::FailureReason;
use crate::core::settings::SettingsStore;
use crate::core::test_dir::temp_dir;
use crate::core::vault::{EditError, PresetStore};
use crate::core::{DataDir, LockError};

const PIN: &str = "111111";

type During = Box<dyn Fn() + Send + Sync>;

/// What the stand-in was asked, and what it does meanwhile.
#[derive(Default)]
struct Prompt {
    asked: Mutex<Vec<(PathBuf, String)>>,
    during: Mutex<Option<During>>,
    answer: Mutex<Option<Result<(), RestartError>>>,
}

struct Windows {
    may: Result<(), Unavailable>,
    prompt: Arc<Prompt>,
}

impl System for Windows {
    fn may_restart(&self) -> Result<(), Unavailable> {
        self.may
    }

    fn run_as_admin(&self, program: &Path, argument: &str) -> Result<(), RestartError> {
        let asked = (program.to_path_buf(), argument.to_string());
        self.prompt.asked.lock().unwrap().push(asked);
        if let Some(during) = self.prompt.during.lock().unwrap().as_ref() {
            during();
        }
        let answer = self.prompt.answer.lock().unwrap().take();
        answer.unwrap_or(Ok(()))
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    dir: DataDir,
    presets: PresetStore,
    prompt: Arc<Prompt>,
    elevation: Elevation,
}

impl Fixture {
    /// A copy without admin rights on Windows, with no first choice made.
    fn new() -> Self {
        Self::on(Ok(()))
    }

    fn on(may: Result<(), Unavailable>) -> Self {
        let temp = temp_dir();
        let dir = DataDir::new(temp.path().join("data"));
        dir.lock().unwrap();
        let presets = PresetStore::new(dir.clone());
        let reviews = Reviews::new(dir.clone(), presets.clone());
        let runner = Runner::new(dir.clone(), presets.clone(), reviews);
        let prompt = Arc::new(Prompt::default());
        let system = Windows {
            may,
            prompt: prompt.clone(),
        };
        let elevation = Elevation::with(runner, Box::new(system));
        Self {
            temp,
            dir,
            presets,
            prompt,
            elevation,
        }
    }

    fn without_pin(self) -> Self {
        self.presets.start_without_pin(NoPinConfirmed).unwrap();
        self
    }

    fn with_pin(self) -> Self {
        let pin = Pin::new(PIN.to_string()).unwrap();
        self.presets.turn_on(pin).unwrap().saved.unwrap();
        self
    }

    fn preset(&self, name: &str) {
        let _ = self.presets.create(name).unwrap().1;
    }

    fn restart(&self) -> Result<Started, RestartError> {
        self.elevation.restart(&denied(), None)
    }

    fn during(&self, act: impl Fn() + Send + Sync + 'static) {
        *self.prompt.during.lock().unwrap() = Some(Box::new(act));
    }

    fn answer(&self, answer: Result<(), RestartError>) {
        *self.prompt.answer.lock().unwrap() = Some(answer);
    }

    fn asked(&self) -> usize {
        self.prompt.asked.lock().unwrap().len()
    }

    fn saved_list(&self) -> Option<Vec<u8>> {
        std::fs::read(self.temp.path().join("data").join("vault.json")).ok()
    }

    /// Whether the folder is still held against every other copy.
    fn folder_is_held(&self) -> bool {
        let other = DataDir::new(self.temp.path().join("data"));
        matches!(other.lock(), Err(LockError::InUse))
    }
}

fn item(status: RootStatus, reason: Option<FailureReason>) -> RootResultDto {
    RootResultDto {
        target_id: "target".to_string(),
        requested_path: "a.txt".to_string(),
        kind: knockknock_engine::shredder::root_execution::types::TargetKind::File,
        status,
        root_removed: false,
        files_overwritten: 0,
        files_may_be_recoverable: 0,
        files_failed: 0,
        files_not_started: 0,
        directories_removed: 0,
        links_removed: 0,
        bytes_overwritten: 0,
        write_check: crate::core::run::WriteCheckOutcome::NotRun,
        recoverable_reasons: Vec::new(),
        failures: reason
            .into_iter()
            .map(|reason| crate::core::run::FileFailureDto {
                path: "a.txt".to_string(),
                reason,
                content_overwritten: false,
                detail: String::new(),
            })
            .collect(),
        on_ssd: false,
    }
}

fn reported(items: Vec<RootResultDto>) -> End {
    End::Reported {
        run_ids: Vec::new(),
        items,
    }
}

fn denied() -> End {
    reported(vec![item(
        RootStatus::Failed,
        Some(FailureReason::PermissionDenied),
    )])
}

#[test]
fn offered_only_after_an_item_failed_with_permission_denied() {
    let fixture = Fixture::new();
    let denial = Some(FailureReason::PermissionDenied);

    assert_eq!(fixture.elevation.offer(&denied()), Ok(()));
    let broke = End::Broke {
        run_ids: Vec::new(),
        items: vec![item(RootStatus::Failed, denial)],
        unknown: Vec::new(),
    };
    assert_eq!(fixture.elevation.offer(&broke), Ok(()));
    for items in [
        Vec::new(),
        vec![item(RootStatus::Failed, Some(FailureReason::InUse))],
        vec![item(RootStatus::NotStarted, denial)],
        vec![item(RootStatus::MayBeRecoverable, denial)],
    ] {
        assert_eq!(
            fixture.elevation.offer(&reported(items)),
            Err(Unavailable::NothingDenied)
        );
    }
}

#[test]
fn not_offered_where_the_system_says_no_and_then_never_asked() {
    for why in [
        Unavailable::NotSupported,
        Unavailable::AlreadyElevated,
        Unavailable::OtherAccount,
        Unavailable::AccountUnreadable,
    ] {
        let fixture = Fixture::on(Err(why)).without_pin();

        assert_eq!(fixture.elevation.offer(&denied()), Err(why));
        assert!(matches!(
            fixture.restart(),
            Err(RestartError::Unavailable(found)) if found == why
        ));
        assert_eq!(fixture.asked(), 0);
        fixture.preset("still usable");
    }
    let fixture = Fixture::new().without_pin();
    let refused = fixture.elevation.restart(&reported(Vec::new()), None);
    assert!(matches!(refused, Err(RestartError::Unavailable(_))));
    assert_eq!(fixture.asked(), 0);
}

#[test]
fn asks_for_this_program_with_the_one_fixed_argument() {
    let fixture = Fixture::new().without_pin();

    fixture.restart().unwrap();

    let program = std::env::current_exe().unwrap();
    assert!(program.is_absolute());
    assert_eq!(
        *fixture.prompt.asked.lock().unwrap(),
        [(program, RESTARTED.to_string())]
    );
}

#[test]
fn saves_before_it_asks() {
    let fixture = Fixture::new().without_pin().with_pin();
    let before = fixture.saved_list();
    fixture.preset("not yet saved");
    let presets = fixture.presets.clone();
    fixture.during(move || assert!(!presets.has_unsaved()));

    fixture.restart().unwrap();

    assert_ne!(fixture.saved_list(), before);
}

#[test]
fn presets_that_cannot_be_saved_refuse_and_the_app_goes_on() {
    let fixture = Fixture::new().without_pin().with_pin();
    fixture.preset("not yet saved");
    let fault = fail(FaultStep::Create, "vault.json");

    let refused = fixture.restart();

    assert!(matches!(refused, Err(RestartError::Save(_))));
    assert_eq!(fixture.asked(), 0);
    drop(fault);
    fixture.preset("one more");
    fixture.presets.flush().unwrap();
    fixture.restart().unwrap();
}

#[test]
fn presets_kept_only_in_memory_need_a_confirmation_and_are_not_written() {
    let fixture = Fixture::new().without_pin();
    assert!(!fixture.elevation.would_lose_presets());
    fixture.preset("in memory");
    assert!(fixture.elevation.would_lose_presets());

    let unconfirmed = fixture.restart();

    assert!(matches!(
        unconfirmed,
        Err(RestartError::PresetsNotConfirmed)
    ));
    assert_eq!(fixture.asked(), 0);
    fixture.preset("still usable");
    fixture
        .elevation
        .restart(&denied(), Some(PresetsLostConfirmed))
        .unwrap();
    assert_eq!(fixture.saved_list(), None);
}

#[test]
fn nothing_changes_while_the_prompt_is_open() {
    let fixture = Fixture::new().without_pin();
    let presets = fixture.presets.clone();
    let dir = fixture.dir.clone();
    fixture.during(move || {
        assert!(matches!(presets.create("late"), Err(EditError::Restarting)));
        assert!(matches!(dir.lock(), Err(LockError::Restarting)));
    });
    let folder = fixture.temp.path().join("data");
    let held = Arc::new(Mutex::new(false));
    let seen = held.clone();
    let during = fixture.prompt.during.lock().unwrap().take().unwrap();
    fixture.during(move || {
        during();
        let other = DataDir::new(&folder);
        *seen.lock().unwrap() = matches!(other.lock(), Err(LockError::InUse));
    });

    fixture.restart().unwrap();

    assert!(*held.lock().unwrap(), "the lock was let go for the prompt");
}

#[test]
fn a_declined_or_failed_prompt_leaves_a_working_app() {
    let fixture = Fixture::new().without_pin();
    for declined in [true, false] {
        fixture.answer(Err(if declined {
            RestartError::Declined
        } else {
            RestartError::Failed("no".to_string())
        }));

        let refused = fixture.restart().unwrap_err();

        if declined {
            assert!(matches!(refused, RestartError::Declined));
        } else {
            assert!(matches!(refused, RestartError::Failed(why) if why == "no"));
        }
        assert!(fixture.folder_is_held());
        fixture.dir.lock().unwrap();
    }
    SettingsStore::load(fixture.dir.clone())
        .set_auto_clear_log(true)
        .unwrap();
    fixture.preset("usable");
    let pin = Pin::new(PIN.to_string()).unwrap();
    fixture.presets.turn_on(pin).unwrap().saved.unwrap();
    assert_eq!(fixture.asked(), 2);
}

#[test]
fn a_started_restart_leaves_the_old_copy_unable_to_write() {
    let fixture = Fixture::new().without_pin().with_pin();
    fixture.preset("kept");
    fixture.restart().unwrap();
    let data = fixture.temp.path().join("data");
    let files = || {
        let mut files: Vec<_> = std::fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| !path.ends_with("instance.lock"))
            .map(|path| (std::fs::read(&path).unwrap(), path))
            .collect();
        files.sort();
        files
    };
    let before = files();

    assert!(matches!(fixture.dir.lock(), Err(LockError::Restarting)));
    assert!(matches!(
        fixture.presets.create("late"),
        Err(EditError::Restarting)
    ));
    let mut settings = SettingsStore::load(fixture.dir.clone());
    assert!(settings.set_auto_clear_log(true).is_err());
    let pin = Pin::new(PIN.to_string()).unwrap();
    assert!(fixture.presets.turn_on(pin).is_err());
    let forgot = ResetBy::ForgotPin(ForgotPinConfirmed);
    assert!(fixture.presets.reset(forgot).is_err());
    let pins = crate::core::pin::PinStore::new(fixture.dir.clone());
    let pin = Pin::new(PIN.to_string()).unwrap();
    assert!(pins.authorize(Some(&pin)).is_err());

    assert_eq!(files(), before);
    assert!(fixture.folder_is_held(), "held until the process ends");
    assert!(matches!(fixture.restart(), Err(RestartError::Underway)));
    assert_eq!(fixture.asked(), 1);
}

/// Only the half token of an administrator leads to a prompt for that same user.
#[cfg(windows)]
#[test]
fn offered_only_where_the_elevated_copy_is_the_same_user() {
    use super::windows::may_restart;
    use windows_sys::Win32::Security::{
        TokenElevationTypeDefault as STANDARD, TokenElevationTypeFull as FULL,
        TokenElevationTypeLimited as LIMITED,
    };
    let (no, yes) = (Some(false), Some(true));
    let other = Err(Unavailable::OtherAccount);
    let unread = Err(Unavailable::AccountUnreadable);
    let elevated = Err(Unavailable::AlreadyElevated);

    for (facts, expected) in [
        ((no, Some(LIMITED), no), Ok(())),
        // A standard user: the prompt asks for another account's password.
        ((no, Some(STANDARD), no), other),
        // Administrator protection elevates into a hidden account of its own.
        ((no, Some(LIMITED), yes), other),
        ((yes, Some(FULL), no), elevated),
        ((yes, Some(STANDARD), no), elevated),
        ((None, Some(LIMITED), no), unread),
        ((no, None, no), unread),
        ((no, Some(LIMITED), None), unread),
    ] {
        assert_eq!(
            may_restart(facts.0, facts.1, facts.2),
            expected,
            "{facts:?}"
        );
    }
}

/// What the administrator prompt starts must be the program that asked for it.
#[cfg(windows)]
#[test]
fn a_held_program_can_be_started_but_not_replaced() {
    use std::process::{Command, Stdio};
    let temp = temp_dir();
    let folder = temp.path().join("app");
    let program = folder.join("app.exe");
    let moved = folder.join("moved.exe");
    std::fs::create_dir(&folder).unwrap();
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    std::fs::copy(system.join(r"System32\whoami.exe"), &program).unwrap();

    let held = super::windows::hold(&program).unwrap();
    assert!(std::fs::rename(&program, &moved).is_err());
    assert!(std::fs::rename(&folder, temp.path().join("other")).is_err());
    assert!(std::fs::write(&program, "other").is_err());
    assert!(std::fs::remove_file(&program).is_err());
    let started = Command::new(&program).stdout(Stdio::null()).status();
    assert!(started.unwrap().success());

    drop(held);
    std::fs::rename(&program, &moved).unwrap();
}
