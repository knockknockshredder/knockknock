//! Temporary folders only. The engine is real; a test may look on while it
//! works and hold it at a step.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use knockknock_engine::browser::cleanup::execute_roots_while_closed;
use knockknock_engine::browser::process::CloseResult;
use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::types::ShredResult;
use knockknock_engine::shredder::{FileStep, ProgressReporter};

use super::browsers::Closed;
use super::*;
use crate::core::elevation::PresetsLostConfirmed;
use crate::core::faults::{fail, Step as FaultStep};
use crate::core::pin::{AfterWrong, NoPinConfirmed};
use crate::core::review::{Drives, Review, Source};
use crate::core::scan::{Event, Places, Scanner};
use crate::core::test_dir::temp_dir;
use crate::core::vault::{Item, PathKind};

mod admin;
mod after;
mod browser_data;
mod browsers;
mod cleanup;
mod elevation;
mod panics;
mod passes;
mod recovery;
mod shared;
mod stop;
mod trash;

const PIN: &str = "111111";
const WRONG: &str = "222222";
/// A run that never gets to its gate fails the test instead of hanging it.
const NEVER_REACHED: Duration = Duration::from_secs(30);

fn pin(digits: &str) -> Option<Pin> {
    Some(Pin::new(digits.to_string()).unwrap())
}

/// What a test does while the engine works.
#[derive(Default)]
struct Hooks {
    /// Called before the engine starts.
    before: Mutex<Option<Box<dyn FnMut() + Send>>>,
    /// Called for every step, before the engine takes it.
    step: Mutex<Option<OnStep>>,
    /// What the engine is kept from while it works: what needs the rights.
    locked: Mutex<Vec<PathBuf>>,
}

type OnStep = Box<dyn FnMut(&Path, &str) + Send>;

/// Made up: which browsers are open, and what closing one does.
#[derive(Default)]
struct OpenBrowsers {
    /// Open now; the review announces those it sees.
    open: BTreeSet<&'static str>,
    /// Their processes cannot be listed.
    unknown: BTreeSet<&'static str>,
    refuses_to_close: bool,
    asked_to_close: Vec<(String, Vec<PathBuf>)>,
    on_close: Option<Box<dyn FnMut() + Send>>,
    /// Called after each look at whether a browser is closed, with how many
    /// there were: one before a profile, then one before each of its files.
    on_check: Option<Box<dyn FnMut(usize) + Send>>,
    checks: usize,
}

/// The browsers of this computer, made up, with their data below `root`.
fn stand_ins(browsers: &Arc<Mutex<OpenBrowsers>>, root: PathBuf) -> Browsers {
    let (close, closed) = (browsers.clone(), browsers.clone());
    let deleting = browsers.clone();
    Browsers {
        close: Box::new(move |browser, profiles, _| {
            let act = {
                let mut browsers = close.lock().unwrap();
                browsers
                    .asked_to_close
                    .push((browser.to_string(), profiles.to_vec()));
                browsers.on_close.take()
            };
            if let Some(mut act) = act {
                act();
            }
            let mut browsers = close.lock().unwrap();
            if browsers.refuses_to_close {
                return CloseResult::StillRunning;
            }
            browsers.open.remove(browser);
            CloseResult::Closed
        }),
        closed: looking(closed),
        closed_while_deleting: looking(deleting),
        bases: Box::new(move |browser| vec![root.join(browser), root.join("far").join(browser)]),
    }
}

fn looking(closed: Arc<Mutex<OpenBrowsers>>) -> Closed {
    Box::new(move |browser, _| {
        let (browsers, browser) = (closed.clone(), browser.to_string());
        Box::new(move || {
            let (answer, checks, act) = {
                let mut browsers = browsers.lock().unwrap();
                browsers.checks += 1;
                let answer = !browsers.open.contains(browser.as_str())
                    && !browsers.unknown.contains(browser.as_str());
                (answer, browsers.checks, browsers.on_check.take())
            };
            if let Some(mut act) = act {
                act(checks);
                browsers.lock().unwrap().on_check = Some(act);
            }
            answer
        })
    })
}

struct Tap {
    inner: Arc<dyn ProgressReporter>,
    hooks: Arc<Hooks>,
}

impl ProgressReporter for Tap {
    fn on_step(&self, path: &Path, step: FileStep<'_>) {
        self.inner.on_step(path, step);
        #[cfg(unix)]
        if matches!(step, FileStep::Remove) {
            admin::before_removal(path, &self.hooks.locked.lock().unwrap());
        }
        let name = match step {
            FileStep::Overwrite { .. } => "overwrite",
            FileStep::Check { .. } => "check",
            FileStep::Rename { .. } => "rename",
            FileStep::Remove => "remove",
        };
        if let Some(act) = self.hooks.step.lock().unwrap().as_mut() {
            act(path, name);
        }
    }
    fn on_file_start(&self, path: &Path, size: u64) {
        self.inner.on_file_start(path, size);
    }
    fn on_pass_start(&self, pass: u32, passes: u32) {
        self.inner.on_pass_start(pass, passes);
    }
    fn on_progress(&self, done: u64, total: u64) {
        self.inner.on_progress(done, total);
    }
    fn on_pass_complete(&self, pass: u32, passes: u32) {
        self.inner.on_pass_complete(pass, passes);
    }
    fn on_file_complete(&self, path: &Path, result: &ShredResult, passes: u32) {
        self.inner.on_file_complete(path, result, passes);
    }
    fn on_file_result(
        &self,
        path: &Path,
        outcome: FileOutcome,
        recoverable: Option<RecoverableReason>,
        failure: Option<FailureReason>,
    ) {
        self.inner
            .on_file_result(path, outcome, recoverable, failure);
    }
    fn on_error(&self, path: &Path, error: &ShredError) {
        self.inner.on_error(path, error);
    }
    fn on_warning(&self, path: &Path, message: &str) {
        self.inner.on_warning(path, message);
    }
}

fn tapped(hooks: &Arc<Hooks>) -> Engine {
    let hooks = hooks.clone();
    Box::new(
        move |request, policy, protection, progress, cancel, journal, closed| {
            // Not waited for: while one run is held in the hook, a second one that
            // got this far goes past it and fails the test instead of hanging it.
            if let Ok(mut hook) = hooks.before.try_lock() {
                if let Some(act) = hook.as_mut() {
                    act();
                }
            }
            let tap = Arc::new(Tap {
                inner: progress,
                hooks: hooks.clone(),
            });
            let chosen: Vec<PathBuf> = request
                .roots
                .iter()
                .map(|r| r.path.clone().into())
                .collect();
            let _held = admin::hold(&hooks.locked.lock().unwrap(), &chosen);
            match closed {
                Some(closed) => execute_roots_while_closed(
                    request, policy, protection, tap, cancel, journal, closed,
                ),
                None => execute_roots_core(request, policy, protection, tap, cancel, journal),
            }
        },
    )
}

struct Fixture {
    /// Removed with everything in it when the test ends.
    _temp: tempfile::TempDir,
    root: PathBuf,
    dir: DataDir,
    presets: PresetStore,
    reviews: Reviews,
    runner: Runner,
    hooks: Arc<Hooks>,
    browsers: Arc<Mutex<OpenBrowsers>>,
    trash: Arc<Mutex<trash::FakeTrash>>,
    cleanup: Arc<Mutex<cleanup::FakeCleanup>>,
    drives: Arc<Drives>,
    helper: Arc<Mutex<admin::FakeHelper>>,
    id: PresetId,
}

impl Fixture {
    fn new() -> Self {
        Self::with(None)
    }

    fn protected() -> Self {
        Self::with(pin(PIN))
    }

    fn with(protect: Option<Pin>) -> Self {
        let temp = temp_dir();
        // Deletion refuses links above an item; macOS keeps temporary files
        // behind one.
        #[cfg(unix)]
        let root = temp.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = temp.path().to_path_buf();
        let dir = DataDir::new(root.join("data"));
        let presets = PresetStore::new(dir.clone());
        match protect {
            Some(pin) => drop(presets.turn_on(pin).unwrap()),
            None => presets.start_without_pin(NoPinConfirmed).unwrap(),
        }
        // What detection finds, for a profile that a test makes.
        let profiles = ["chrome/Default", "chrome/Profile 1", "firefox/a.default"]
            .map(|name| root.join(name))
            .to_vec();
        let browsers = Arc::new(Mutex::new(OpenBrowsers::default()));
        let open = browsers.clone();
        let trash = Arc::new(Mutex::new(trash::FakeTrash::below(&root)));
        let listed = trash.clone();
        let drives = Arc::new(Drives::default());
        let cleanup = Arc::default();
        let reviews = Reviews::standing_in(
            dir.clone(),
            presets.clone(),
            move || listed.lock().unwrap().listed(),
            profiles,
            move |browser| open.lock().unwrap().open.contains(browser),
            drives.clone(),
        );
        let hooks = Arc::new(Hooks::default());
        let helper = Arc::default();
        let runner = Runner::with(
            dir.clone(),
            presets.clone(),
            reviews.clone(),
            tapped(&hooks),
            stand_ins(&browsers, root.clone()),
            trash::stand_in(&trash, &hooks),
            Prompts {
                clean: cleanup::stand_in(&cleanup),
                helper: admin::stand_in(&helper),
            },
        );
        let (id, _) = presets.create("list").unwrap();
        fs::write(root.join("neighbour.txt"), b"not selected").unwrap();
        Self {
            _temp: temp,
            root,
            dir,
            presets,
            reviews,
            runner,
            hooks,
            browsers,
            trash,
            cleanup,
            drives,
            helper,
            id,
        }
    }

    fn browsers(&self) -> MutexGuard<'_, OpenBrowsers> {
        self.browsers.lock().unwrap()
    }

    fn data(&self, name: &str) -> PathBuf {
        self.root.join("data").join(name)
    }

    fn add(&self, item: Item) {
        let _ = self.presets.add(&self.id, vec![item]).unwrap();
    }

    /// A file of the preset.
    fn file(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, name.as_bytes()).unwrap();
        self.add(item(&path, PathKind::File));
        path
    }

    fn review(&self) -> Review {
        let source = Source::Presets(vec![self.id.clone()]);
        self.reviews.request(source).run().unwrap()
    }

    fn start(
        &self,
        review: &Review,
        pin: Option<Pin>,
    ) -> (Result<(), StartError>, Receiver<RunEvent>) {
        self.start_with(review, pin, Consents::default())
    }

    fn start_with(
        &self,
        review: &Review,
        pin: Option<Pin>,
        consents: Consents,
    ) -> (Result<(), StartError>, Receiver<RunEvent>) {
        let (events, received) = channel();
        let selected = [self.id.clone()];
        let result = self
            .runner
            .start(review.id(), &selected, pin, consents, events);
        (result, received)
    }

    /// Run to the end and give the events.
    fn run(&self, review: &Review, pin: Option<Pin>) -> Vec<RunEvent> {
        let (result, events) = self.start(review, pin);
        result.unwrap();
        events.try_iter().collect()
    }

    fn assert_neighbour(&self) {
        assert_eq!(
            fs::read(self.root.join("neighbour.txt")).unwrap(),
            b"not selected"
        );
    }
}

fn item(path: &Path, kind: PathKind) -> Item {
    Item::Path {
        path: path.to_str().unwrap().to_string(),
        kind,
    }
}

/// The one `Finished`, which is the last event.
fn finished(events: &[RunEvent]) -> &Finished {
    let count = events
        .iter()
        .filter(|event| matches!(event, RunEvent::Finished(_)))
        .count();
    assert_eq!(count, 1);
    match events.last() {
        Some(RunEvent::Finished(finished)) => finished,
        other => panic!("last event: {other:?}"),
    }
}

fn reported(finished: &Finished) -> &[RootResultDto] {
    match &finished.end {
        End::Reported { items, .. } => items,
        other => panic!("{other:?}"),
    }
}

fn statuses(finished: &Finished) -> Vec<RootStatus> {
    reported(finished).iter().map(|item| item.status).collect()
}

fn deleted(status: RootStatus) -> bool {
    matches!(
        status,
        RootStatus::Overwritten | RootStatus::MayBeRecoverable
    )
}

/// Holds the engine where the returned closure is called until it is let go.
fn gate() -> (impl FnMut() + Send, Receiver<()>, Sender<()>) {
    let (reached, at_gate) = channel();
    let (open, gate) = channel::<()>();
    let mut shut = true;
    let wait = move || {
        if std::mem::take(&mut shut) {
            reached.send(()).unwrap();
            // A test that fails drops the other end, which opens the gate.
            let _ = gate.recv();
        }
    };
    (wait, at_gate, open)
}

#[test]
fn a_run_deletes_what_was_reviewed_and_reports_each_step() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let inside = fixture.root.join("folder").join("inside.txt");
    fs::create_dir(fixture.root.join("folder")).unwrap();
    fs::write(&inside, b"content").unwrap();
    fixture.add(item(&fixture.root.join("folder"), PathKind::Directory));

    let events = fixture.run(&fixture.review(), None);

    assert!(!file.exists() && !fixture.root.join("folder").exists());
    fixture.assert_neighbour();
    assert!(matches!(
        events[0],
        RunEvent::Started {
            files: 1,
            folders: 1,
            profiles: 0,
            trash: 0,
            clipboard: false,
        }
    ));
    let steps: Vec<Step> = events
        .iter()
        .filter_map(|event| match event {
            RunEvent::Step { path, step } if **path == *file => Some(*step),
            _ => None,
        })
        .collect();
    let size = "a.txt".len() as u64;
    assert_eq!(
        steps,
        [
            Step::Overwriting { size },
            Step::Checking { size, sample: true },
            Step::Renaming,
            Step::Removing,
        ]
    );
    let files = events
        .iter()
        .filter(|event| matches!(event, RunEvent::File { .. }))
        .count();
    let items = events
        .iter()
        .filter(|event| matches!(event, RunEvent::Item(_)))
        .count();
    assert_eq!((files, items), (2, 2));
    let finished = finished(&events);
    assert!(!finished.stopped && finished.retry.is_none() && finished.left_out.is_empty());
    assert!(statuses(finished).into_iter().all(deleted));
    // What is gone left the preset.
    assert!(fixture.presets.presets()[0].items.is_empty());
}

/// The start was refused: nothing is deleted and the same review still starts.
fn refused(fixture: &Fixture, review: &Review, file: &Path, digits: Option<Pin>) -> StartError {
    let (result, events) = fixture.start(review, digits);
    assert_eq!(events.try_iter().count(), 0);
    assert!(file.exists());
    result.unwrap_err()
}

#[test]
fn a_wrong_or_missing_pin_starts_nothing() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let review = fixture.review();

    let missing = refused(&fixture, &review, &file, None);
    let wrong = refused(&fixture, &review, &file, pin(WRONG));

    assert!(matches!(missing, StartError::Pin(CheckError::PinRequired)));
    assert!(matches!(
        wrong,
        StartError::Pin(CheckError::Wrong(AfterWrong::TriesLeft(4)))
    ));
    fixture.run(&review, pin(PIN));
    assert!(!file.exists());
    fixture.assert_neighbour();
    assert!(!fixture.presets.has_unsaved(), "saved before the deletion");
}

#[test]
fn a_pin_state_that_cannot_be_read_starts_nothing() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let stored = fs::read(fixture.data("pin.json")).unwrap();
    fs::write(fixture.data("pin.json"), b"damaged").unwrap();

    let damaged = refused(&fixture, &review, &file, pin(PIN));

    assert!(matches!(damaged, StartError::Pin(CheckError::File(_))));
    fs::write(fixture.data("pin.json"), stored).unwrap();
    fixture.run(&review, pin(PIN));
    assert!(!file.exists());
}

#[test]
fn a_second_copy_of_the_app_starts_nothing() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let other = DataDir::new(fixture.root.join("data"));
    other.lock().unwrap();

    let second = refused(&fixture, &review, &file, None);

    assert!(matches!(second, StartError::Lock(LockError::InUse)));
    drop(other);
    // Not free at once: see `lock_within`.
    fixture.dir.lock_within(Duration::from_secs(20)).unwrap();
    fixture.run(&review, None);
    assert!(!file.exists());
}

#[test]
fn presets_that_cannot_be_saved_start_nothing() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let fault = fail(FaultStep::Create, "vault.json");

    let unsaved = refused(&fixture, &review, &file, pin(PIN));

    assert!(matches!(unsaved, StartError::Save(_)));
    drop(fault);
    fixture.run(&review, pin(PIN));
    assert!(!file.exists());
}

#[test]
fn a_replaced_review_starts_nothing() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let old = fixture.review();
    let new = fixture.review();

    let stale = refused(&fixture, &old, &file, None);

    assert!(matches!(stale, StartError::Review(TakeError::Stale)));
    fixture.run(&new, None);
    assert!(!file.exists());
}

#[test]
fn one_item_that_fails_does_not_stop_the_others() {
    let fixture = Fixture::new();
    let first = fixture.file("first.txt");
    let linked = fixture.file("linked.txt");
    let last = fixture.file("last.txt");
    let review = fixture.review();
    fs::hard_link(&linked, fixture.root.join("other-name.txt")).unwrap();

    let events = fixture.run(&review, None);

    assert!(!first.exists() && !last.exists());
    assert_eq!(fs::read(&linked).unwrap(), b"linked.txt");
    fixture.assert_neighbour();
    let finished = finished(&events);
    let items = reported(finished);
    // What was not deleted comes first.
    assert_eq!(items[0].status, RootStatus::Failed);
    assert_eq!(items[0].failures[0].reason, FailureReason::HardLink);
    assert!(items[1..].iter().all(|item| deleted(item.status)));
    let retry = finished.retry.as_ref().unwrap();
    assert_eq!(format!("{retry:?}").matches("linked.txt").count(), 1);
    assert!(!format!("{retry:?}").contains("first.txt"));
}

#[test]
fn what_the_review_no_longer_holds_is_named() {
    let fixture = Fixture::new();
    let kept = fixture.file("kept.txt");
    let removed = fixture.file("removed.txt");
    let review = fixture.review();
    let gone = item(&removed, PathKind::File);
    let _ = fixture
        .presets
        .remove_items(&fixture.id, std::slice::from_ref(&gone))
        .unwrap();

    let events = fixture.run(&review, None);

    assert!(!kept.exists() && removed.exists());
    let finished = finished(&events);
    assert_eq!(finished.left_out.len(), 1);
    assert_eq!(finished.left_out[0].item, gone);
}

#[test]
fn a_receiver_that_is_gone_does_not_stop_the_run() {
    let fixture = Fixture::new();
    let files = [fixture.file("a.txt"), fixture.file("b.txt")];
    let review = fixture.review();

    let (result, events) = fixture.start(&review, None);
    drop(events);
    result.unwrap();
    assert!(files.iter().all(|file| !file.exists()));

    let file = fixture.file("c.txt");
    let (events, received) = channel();
    drop(received);
    let selected = [fixture.id.clone()];
    let review = fixture.review();
    fixture
        .runner
        .start(review.id(), &selected, None, Consents::default(), events)
        .unwrap();
    assert!(!file.exists());
}

#[test]
fn a_panic_ends_the_run_once_and_claims_nothing() {
    let fixture = Fixture::new();
    let first = fixture.file("folder/first.txt");
    let second = fixture.file("second.txt");
    let review = fixture.review();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(|_, step| {
        assert_ne!(step, "remove", "a fault in the engine");
    }));

    let events = fixture.run(&review, None);

    let finished = finished(&events);
    let End::Broke { unknown, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    let paths: Vec<&str> = unknown.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(paths, [first.to_str().unwrap(), second.to_str().unwrap()]);
    assert!(finished.retry.is_some());
    assert!(!events
        .iter()
        .any(|event| matches!(event, RunEvent::Item(_))));
    fixture.assert_neighbour();

    // The run is released, also with the hook's lock poisoned.
    fixture.hooks.step.clear_poison();
    *fixture.hooks.step.lock().unwrap() = None;
    let third = fixture.file("third.txt");
    let events = fixture.run(&fixture.review(), None);
    reported(self::finished(&events));
    assert!(!third.exists());
}

/// The panic above strikes between the rename and the removal. The next start
/// of the app finishes that removal before it deletes anything else.
#[test]
fn a_run_first_finishes_what_an_earlier_one_left() {
    let fixture = Fixture::new();
    let first = fixture.file("folder/first.txt");
    let review = fixture.review();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(|_, step| {
        assert_ne!(step, "remove", "a fault in the engine");
    }));
    fixture.run(&review, None);
    let folder = first.parent().unwrap();
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1, "left renamed");

    let restarted = Runner::new(
        fixture.dir.clone(),
        fixture.presets.clone(),
        fixture.reviews.clone(),
    );
    let other = fixture.root.join("other.txt");
    fs::write(&other, b"content").unwrap();
    let gone = item(&first, PathKind::File);
    let _ = fixture.presets.remove_items(&fixture.id, &[gone]).unwrap();
    let _ = fixture
        .presets
        .add(&fixture.id, vec![item(&other, PathKind::File)])
        .unwrap();
    let source = Source::Presets(vec![fixture.id.clone()]);
    let review = fixture.reviews.request(source).run().unwrap();
    let (events, _received) = channel();
    let selected = [fixture.id.clone()];
    restarted
        .start(review.id(), &selected, None, Consents::default(), events)
        .unwrap();

    assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    assert!(!other.exists());
}

#[test]
fn a_run_refuses_while_another_is_active() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let review = fixture.review();
    let (wait, at_gate, open) = gate();
    *fixture.hooks.before.lock().unwrap() = Some(Box::new(wait));

    std::thread::scope(|scope| {
        let running = scope.spawn(|| fixture.run(&review, None));
        let open = open;
        at_gate.recv_timeout(NEVER_REACHED).unwrap();
        let later = fixture.file("later.txt");
        let second = fixture.review();

        let double = refused(&fixture, &second, &later, None);

        assert!(matches!(double, StartError::RunActive));
        open.send(()).unwrap();
        finished(&running.join().unwrap());
        assert!(!file.exists());
        fixture.run(&second, None);
        assert!(!later.exists());
    });
}

/// The interface empties the clipboard when it hears of the start, so the start
/// has to say it, and a refused start has to say nothing.
#[test]
fn a_run_of_the_clipboard_alone_starts_finishes_and_keeps_it_in_the_preset() {
    let fixture = Fixture::protected();
    fixture.add(Item::Clipboard);
    let review = fixture.review();
    let (refused, events) = fixture.start(&review, pin(WRONG));
    assert!(refused.is_err());
    assert_eq!(events.try_iter().count(), 0);

    let events = fixture.run(&review, pin(PIN));

    assert!(matches!(
        events[0],
        RunEvent::Started {
            clipboard: true,
            ..
        }
    ));
    let finished = finished(&events);
    assert!(reported(finished).is_empty());
    assert!(finished.left_out.is_empty());
    assert!(finished.retry.is_none());
    assert_eq!(fixture.presets.presets()[0].items, [Item::Clipboard]);
}
