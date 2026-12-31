//! A run with consent to administrator rights. The helper is the engine's own,
//! in a thread of this process, and no prompt is ever opened. What "needs the
//! rights" is held by the test while the normal run works and let go for the
//! helper.

use std::collections::BTreeMap;
use std::io::{self, PipeWriter, Write};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use knockknock_engine::elevated::{hash_argument, serve};

use super::*;
use crate::core::admin_helper::{Channel, StartError as NoStart, Starter, Unavailable};
use crate::core::review::Counted;
use crate::core::scan::{AdminFiles, AdminItem, CancellationToken as Cancelled};

type Act = Box<dyn FnMut() + Send>;

/// What the stand-in helper does, and what became of it.
#[derive(Default)]
pub(super) struct FakeHelper {
    pub started: usize,
    /// The start fails with this.
    refusal: Option<NoStart>,
    /// It is killed when it writes its message with this number, the first
    /// being 0: `Ready`.
    dies_at: Option<usize>,
    /// Called once, before the message with this number is written.
    at: Option<(usize, Act)>,
    /// Called while the prompt is open.
    prompt: Option<Act>,
    /// Bytes the app wrote to the helper.
    sent: Arc<AtomicUsize>,
}

pub(super) fn stand_in(fake: &Arc<Mutex<FakeHelper>>) -> Box<dyn Starter> {
    Box::new(Stand(fake.clone()))
}

struct Stand(Arc<Mutex<FakeHelper>>);

impl Starter for Stand {
    fn availability(&self) -> Result<(), Unavailable> {
        Ok(())
    }

    fn start(&self, argument: &str) -> Result<Channel, NoStart> {
        let (refusal, prompt, dies_at, at, sent) = {
            let mut fake = self.0.lock().unwrap();
            fake.started += 1;
            (
                fake.refusal.take(),
                fake.prompt.take(),
                fake.dies_at,
                fake.at.take(),
                fake.sent.clone(),
            )
        };
        if let Some(mut prompt) = prompt {
            prompt();
        }
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        let expected = hash_argument(argument).unwrap();
        let (helper_reads, app_writes) = io::pipe()?;
        let (app_reads, helper_writes) = io::pipe()?;
        let replies = Replies {
            pipe: helper_writes,
            written: 0,
            dies_at,
            at,
        };
        // A helper that dies ends by a panic, which closes both of its ends.
        std::thread::spawn(move || serve(helper_reads, replies, &expected, None));
        Ok(Channel {
            reader: Box::new(app_reads),
            writer: Box::new(AppEnd {
                pipe: app_writes,
                sent,
            }),
        })
    }
}

/// The app's end.
struct AppEnd {
    pipe: PipeWriter,
    sent: Arc<AtomicUsize>,
}

impl Write for AppEnd {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.pipe.write(buffer)?;
        self.sent.fetch_add(written, SeqCst);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.pipe.flush()
    }
}

/// The helper's end. Each message is flushed once.
struct Replies {
    pipe: PipeWriter,
    written: usize,
    dies_at: Option<usize>,
    at: Option<(usize, Act)>,
}

impl Write for Replies {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        assert_ne!(self.dies_at, Some(self.written), "the helper dies");
        if let Some((number, act)) = &mut self.at {
            if *number == self.written {
                act();
                self.at = None;
            }
        }
        self.pipe.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.written += 1;
        self.pipe.flush()
    }
}

/// Keeps the normal run from removing these, until it is dropped.
pub(super) struct Held {
    #[cfg(windows)]
    _open: Vec<fs::File>,
    #[cfg(unix)]
    closed: Vec<(PathBuf, fs::Permissions)>,
    #[cfg(target_os = "macos")]
    locked: Vec<PathBuf>,
}

/// Sets or clears the "Locked" flag of a file.
#[cfg(target_os = "macos")]
fn lock_file(path: &Path, flag: &str) -> bool {
    let status = std::process::Command::new("/usr/bin/chflags")
        .arg(flag)
        .arg(path)
        .status();
    status.is_ok_and(|status| status.success())
}

/// `chosen` are the items of the run.
pub(super) fn hold(paths: &[PathBuf], chosen: &[PathBuf]) -> Held {
    let paths = paths.iter().filter(|path| path.symlink_metadata().is_ok());
    #[cfg(windows)]
    {
        let _ = chosen;
        use std::os::windows::fs::OpenOptionsExt as _;
        /// Asked of Windows to open a folder.
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const SHARE_READ_AND_WRITE: u32 = 0x3;
        let open = paths
            .map(|path| {
                // A file is not shared at all. A folder can still be listed and
                // emptied, but not removed.
                let share = if path.is_dir() {
                    SHARE_READ_AND_WRITE
                } else {
                    0
                };
                fs::File::options()
                    .read(true)
                    .share_mode(share)
                    .custom_flags(BACKUP_SEMANTICS)
                    .open(path)
                    .unwrap()
            })
            .collect();
        Held { _open: open }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // What holds an entry is the folder above it. The engine makes a
        // read-only folder of this user writable, but only below a chosen item
        // and only when the owner may not write.
        let mut closed: Vec<(PathBuf, fs::Permissions)> = Vec::new();
        let mut modes: Vec<(PathBuf, u32)> = Vec::new();
        #[cfg(target_os = "macos")]
        let mut locked: Vec<PathBuf> = Vec::new();
        for path in paths {
            let above = path.parent().unwrap().to_path_buf();
            if !closed.iter().any(|(known, _)| *known == above) {
                let was = fs::metadata(&above).unwrap().permissions();
                closed.push((above.clone(), was));
            }
            if !chosen.iter().any(|item| above.starts_with(item)) {
                modes.push((above, 0o500));
            } else if !path.is_dir() {
                // Writable, but nothing in it can be reached. macOS would not
                // even list the names in such a folder, so there the file
                // itself is locked.
                #[cfg(not(target_os = "macos"))]
                modes.push((above, 0o600));
                #[cfg(target_os = "macos")]
                {
                    assert!(lock_file(path, "uchg"));
                    locked.push(path.clone());
                }
            }
            // A folder below a chosen item has to be emptied first, so
            // `before_removal` closes the one above it.
        }
        // From the inside out, and back the other way round.
        modes.sort_by(|(a, _), (b, _)| b.cmp(a));
        closed.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (folder, mode) in &modes {
            fs::set_permissions(folder, fs::Permissions::from_mode(*mode)).unwrap();
        }
        Held {
            closed,
            #[cfg(target_os = "macos")]
            locked,
        }
    }
}

/// The normal run is about to remove `path`: keep it from a held folder.
#[cfg(unix)]
pub(super) fn before_removal(path: &Path, held: &[PathBuf]) {
    use std::os::unix::fs::PermissionsExt as _;
    if path.is_dir() && held.iter().any(|entry| entry == path) {
        let above = path.parent().unwrap();
        fs::set_permissions(above, fs::Permissions::from_mode(0o500)).unwrap();
    }
}

#[cfg(unix)]
impl Drop for Held {
    fn drop(&mut self) {
        for (folder, was) in &self.closed {
            // One that was removed needs nothing back.
            let _ = fs::set_permissions(folder, was.clone());
        }
        #[cfg(target_os = "macos")]
        for path in &self.locked {
            lock_file(path, "nouchg");
        }
    }
}

const CONSENT: Consents = Consents {
    free_space_cleanup: false,
    admin_rights: true,
};

/// How many files the normal run counts for one that is held below a chosen
/// folder. On Linux it cannot even be looked at there, so it is listed as an
/// entry that failed, not known to be a file.
const HELD_FILE: u64 = if cfg!(target_os = "linux") { 0 } else { 1 };

impl Fixture {
    fn helper(&self) -> MutexGuard<'_, FakeHelper> {
        self.helper.lock().unwrap()
    }

    /// A folder of the preset.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(&path).unwrap();
        self.add(item(&path, PathKind::Directory));
        path
    }

    /// Say that these need administrator rights, under the chosen item that
    /// holds each, and keep the normal run from them.
    fn needs_admin(&self, paths: &[&Path]) {
        self.counted_as_admin(paths);
        *self.hooks.locked.lock().unwrap() = paths.iter().map(|path| path.to_path_buf()).collect();
    }

    /// Only say so: the normal run is not kept from them.
    fn counted_as_admin(&self, paths: &[&Path]) {
        let chosen = self.presets.presets()[0].items.clone();
        let mut found: BTreeMap<usize, Vec<PathBuf>> = BTreeMap::new();
        for path in paths {
            let holder = chosen
                .iter()
                .position(|item| match item {
                    Item::Path { path: chosen, .. } => path.starts_with(chosen),
                    Item::BrowserProfile { profile_path, .. } => path.starts_with(profile_path),
                    _ => false,
                })
                .expect("inside a chosen item");
            found.entry(holder).or_default().push(path.to_path_buf());
        }
        let items = found.into_iter().map(|(at, paths)| AdminItem {
            item: chosen[at].clone(),
            paths,
        });
        *self.drives.admin.lock().unwrap() = AdminFiles {
            items: items.collect(),
        };
    }

    /// A review with its count done, as the confirmation has it.
    fn counted_review(&self) -> (Review, Counted) {
        let review = self.review();
        let places = Places::system(&self.dir).unwrap();
        let counted = self
            .reviews
            .count(&review, &places, &Cancelled::new())
            .unwrap();
        (review, counted)
    }

    /// Run with consent to the end and give the events.
    fn run_with_rights(&self) -> Vec<RunEvent> {
        let (review, _) = self.counted_review();
        self.confirmed(&review)
    }

    fn confirmed(&self, review: &Review) -> Vec<RunEvent> {
        let (result, events) = self.start_with(review, None, CONSENT);
        result.unwrap();
        events.try_iter().collect()
    }
}

fn waited(events: &[RunEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RunEvent::WaitingForPermission))
        .count()
}

fn without_rights(events: &[RunEvent]) -> Vec<&NoStart> {
    events
        .iter()
        .filter_map(|event| match event {
            RunEvent::WithoutAdminRights(why) => Some(why),
            _ => None,
        })
        .collect()
}

/// The files and folders said to be deleted with the rights, once for each time
/// they were given.
fn with_rights(events: &[RunEvent]) -> Vec<(u64, u64)> {
    let said: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            RunEvent::DeletedWithAdminRights { files, folders } => Some((*files, *folders)),
            _ => None,
        })
        .collect();
    let given = events
        .iter()
        .filter(|event| matches!(event, RunEvent::AdminRightsGiven))
        .count();
    assert_eq!(given, said.len());
    said
}

/// The one result of a chosen item.
fn result_of<'a>(finished: &'a Finished, path: &Path) -> &'a RootResultDto {
    let found: Vec<_> = reported(finished)
        .iter()
        .filter(|item| Path::new(&item.requested_path) == path)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
}

fn failed_paths(result: &RootResultDto) -> Vec<PathBuf> {
    result
        .failures
        .iter()
        .map(|failure| PathBuf::from(&failure.path))
        .collect()
}

/// The `File` events of one path, in order.
fn file_events(events: &[RunEvent], wanted: &Path) -> Vec<FileOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            RunEvent::File { path, outcome, .. } if **path == *wanted => Some(*outcome),
            _ => None,
        })
        .collect()
}

fn item_events(events: &[RunEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RunEvent::Item(_)))
        .count()
}

fn kept(fixture: &Fixture) -> usize {
    fixture.presets.presets()[0].items.len()
}

fn gone_for_good(result: &RootResultDto) {
    assert!(deleted(result.status), "{result:?}");
    assert!(result.root_removed, "{result:?}");
    assert_eq!(result.files_failed, 0, "{result:?}");
    assert!(result.failures.is_empty(), "{result:?}");
}

fn files_of(result: &RootResultDto) -> u64 {
    result.files_overwritten + result.files_may_be_recoverable
}

#[test]
fn without_consent_or_without_anything_to_take_nothing_is_started() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    fixture.needs_admin(&[&file]);
    let (review, counted) = fixture.counted_review();
    assert_eq!(counted.covered, 1);

    let events = fixture.run(&review, None);

    assert_eq!(fixture.helper().started, 0);
    assert_eq!(waited(&events), 0);
    assert!(without_rights(&events).is_empty());
    assert_eq!(
        result_of(finished(&events), &file).status,
        RootStatus::Failed
    );
    assert!(file.exists());

    let other = Fixture::new();
    other.file("a.txt");
    let events = other.run_with_rights();
    assert_eq!(other.helper().started, 0);
    assert_eq!(waited(&events), 0);
    assert!(deleted(statuses(finished(&events))[0]));
}

#[test]
fn a_wrong_pin_or_a_stale_or_changed_review_starts_no_helper() {
    let fixture = Fixture::protected();
    let file = fixture.file("a.txt");
    fixture.needs_admin(&[&file]);
    let selected = [fixture.id.clone()];
    let confirm = |review: &Review, digits| {
        let (events, received) = channel();
        let result = fixture
            .runner
            .confirm(review.id(), &selected, pin(digits), CONSENT, events);
        assert_eq!(received.try_iter().count(), 0);
        result.unwrap_err()
    };

    let (old, _) = fixture.counted_review();
    assert!(matches!(confirm(&old, WRONG), StartError::Pin(_)));
    let (new, _) = fixture.counted_review();
    assert!(matches!(
        confirm(&old, PIN),
        StartError::Review(TakeError::Stale)
    ));
    fixture.file("added.txt");
    assert!(matches!(confirm(&new, PIN), StartError::Changed));

    assert_eq!(fixture.helper().started, 0);
    assert!(file.exists());
}

#[test]
fn a_declined_or_failed_start_is_said_and_the_normal_run_goes_on() {
    for refusal in [
        NoStart::Declined,
        NoStart::Failed("no agent".to_owned()),
        NoStart::Unavailable(Unavailable::NoPrompt),
    ] {
        let said = format!("{refusal:?}");
        let fixture = Fixture::new();
        let needy = fixture.file("held/needy.txt");
        let plain = fixture.file("plain.txt");
        fixture.needs_admin(&[&needy]);
        fixture.helper().refusal = Some(refusal);

        let events = fixture.run_with_rights();

        assert_eq!((fixture.helper().started, waited(&events)), (1, 1));
        assert!(with_rights(&events).is_empty());
        let reasons: Vec<String> = without_rights(&events)
            .iter()
            .map(|why| format!("{why:?}"))
            .collect();
        assert_eq!(reasons, [said]);
        let finished = finished(&events);
        assert_eq!(result_of(finished, &needy).status, RootStatus::Failed);
        assert_eq!(
            failed_paths(result_of(finished, &needy)),
            std::slice::from_ref(&needy)
        );
        gone_for_good(result_of(finished, &plain));
        assert!(needy.exists() && !plain.exists());
        assert_eq!(kept(&fixture), 1);
        fixture.assert_neighbour();
    }
}

#[test]
fn a_helper_that_refuses_the_request_counts_as_a_failed_start() {
    let fixture = Fixture::new();
    let needy = fixture.file("needy.txt");
    fixture.needs_admin(&[&needy]);
    fixture.helper().dies_at = Some(0);

    let events = fixture.run_with_rights();

    assert!(matches!(without_rights(&events)[..], [NoStart::Failed(_)]));
    let finished = finished(&events);
    assert_eq!(
        failed_paths(result_of(finished, &needy)),
        std::slice::from_ref(&needy)
    );
    assert!(needy.exists());
}

#[test]
fn a_chosen_file_is_deleted_by_the_helper() {
    let fixture = Fixture::new();
    let needy = fixture.file("needy.txt");
    let plain = fixture.file("plain.txt");
    fixture.needs_admin(&[&needy]);

    let events = fixture.run_with_rights();

    assert!(!needy.exists() && !plain.exists());
    assert_eq!(waited(&events), 1);
    assert_eq!(with_rights(&events), [(1, 0)]);
    assert!(without_rights(&events).is_empty());
    assert!(matches!(events[0], RunEvent::Started { files: 2, .. }));
    assert_eq!(item_events(&events), 2);
    let finished = finished(&events);
    for path in [&needy, &plain] {
        gone_for_good(result_of(finished, path));
        assert_eq!(files_of(result_of(finished, path)), 1);
        assert_eq!(file_events(&events, path).len(), 1);
    }
    assert!(finished.retry.is_none());
    assert_eq!(finished.totals.unwrap().items.not_deleted, 0);
    assert_eq!(kept(&fixture), 0);
    fixture.assert_neighbour();
}

#[test]
fn a_nested_file_is_deleted_first_and_the_normal_run_removes_the_folder() {
    let fixture = Fixture::new();
    let folder = fixture.folder("chosen");
    let needy = folder.join("sub/needy.txt");
    fs::create_dir(folder.join("sub")).unwrap();
    fs::write(&needy, b"content").unwrap();
    fs::write(folder.join("plain.txt"), b"content").unwrap();
    fixture.needs_admin(&[&needy]);

    let events = fixture.run_with_rights();

    assert!(!folder.exists());
    let finished = finished(&events);
    let result = result_of(finished, &folder);
    gone_for_good(result);
    assert_eq!(files_of(result), 2);
    assert_eq!(result.directories_removed, 2);
    assert_eq!(item_events(&events), 1);
    assert_eq!(file_events(&events, &needy).len(), 1);
    assert_eq!(kept(&fixture), 0);
    fixture.assert_neighbour();
}

#[test]
fn a_chosen_folder_that_needs_the_rights_is_removed_once_it_is_empty() {
    let fixture = Fixture::new();
    let folder = fixture.folder("chosen");
    fs::write(folder.join("plain.txt"), b"content").unwrap();
    fixture.needs_admin(&[&folder]);

    let events = fixture.run_with_rights();

    assert!(!folder.exists());
    assert_eq!(with_rights(&events), [(0, 1)]);
    let finished = finished(&events);
    gone_for_good(result_of(finished, &folder));
    assert_eq!(files_of(result_of(finished, &folder)), 1);
    assert_eq!(result_of(finished, &folder).directories_removed, 1);
    assert_eq!(kept(&fixture), 0);
    fixture.assert_neighbour();
}

/// Rights needed for a file, not for the folder around it, again for the folder
/// around that: helper, normal run, helper, normal run.
#[test]
fn alternating_rights_are_all_reached() {
    let fixture = Fixture::new();
    let folder = fixture.folder("chosen");
    let outer = folder.join("outer");
    let inner = outer.join("inner");
    let needy = inner.join("needy.txt");
    fs::create_dir_all(&inner).unwrap();
    fs::write(&needy, b"content").unwrap();
    fs::write(outer.join("plain.txt"), b"content").unwrap();
    fixture.needs_admin(&[&needy, &outer]);

    let events = fixture.run_with_rights();

    assert!(!folder.exists(), "{events:?}");
    assert_eq!(with_rights(&events), [(1, 1)]);
    let finished = finished(&events);
    let result = result_of(finished, &folder);
    gone_for_good(result);
    assert_eq!(files_of(result), 2);
    assert_eq!(result.directories_removed, 3);
    assert_eq!(item_events(&events), 1);
    fixture.assert_neighbour();
}

#[test]
fn an_entry_changed_since_the_review_is_refused_by_the_helper() {
    let fixture = Fixture::new();
    let folder = fixture.folder("chosen");
    let needy = folder.join("needy.txt");
    fs::write(&needy, b"reviewed").unwrap();
    fixture.needs_admin(&[&needy]);
    let (review, _) = fixture.counted_review();
    // Another file of the same name, made while the reviewed one still exists.
    fs::write(folder.join("new"), b"changed").unwrap();
    fs::rename(folder.join("new"), &needy).unwrap();

    let events = fixture.confirmed(&review);

    assert_eq!(fs::read(&needy).unwrap(), b"changed");
    let finished = finished(&events);
    let result = result_of(finished, &folder);
    assert_eq!(result.status, RootStatus::Failed);
    assert_eq!(failed_paths(result), std::slice::from_ref(&needy));
    assert_eq!(file_events(&events, &needy), [FileOutcome::Failed]);
    assert_eq!(result.files_failed, HELD_FILE);
    assert_eq!(kept(&fixture), 1);
}

/// The helper is killed when it writes this message, for two chosen files and a
/// chosen folder: nothing it did not answer for is reported as deleted.
#[test]
fn a_helper_that_dies_leaves_no_item_reported_as_deleted_without_an_answer() {
    // `Ready`; then the messages of the first file, of the second and of the
    // folder.
    for dies_at in [1, 3, 9, 12] {
        let fixture = Fixture::new();
        let first = fixture.file("first.txt");
        let second = fixture.file("second.txt");
        let folder = fixture.folder("chosen");
        fs::write(folder.join("plain.txt"), b"content").unwrap();
        fixture.needs_admin(&[&first, &second, &folder]);
        fixture.helper().dies_at = Some(dies_at);

        let events = fixture.run_with_rights();

        let finished = finished(&events);
        for path in [&first, &second, &folder] {
            let result = result_of(finished, path);
            if deleted(result.status) {
                assert!(!path.exists(), "{dies_at}: {result:?}");
            } else {
                assert_eq!(result.status, RootStatus::Failed, "{dies_at}: {result:?}");
                assert_eq!(
                    failed_paths(result),
                    std::slice::from_ref(path),
                    "{dies_at}"
                );
                assert!(!result.root_removed, "{dies_at}");
            }
            assert!(file_events(&events, path).len() <= 1, "{dies_at}");
        }
        assert_eq!(result_of(finished, &folder).status, RootStatus::Failed);
        assert!(folder.exists());
        assert!(finished.retry.is_some());
        fixture.assert_neighbour();
    }
}

#[test]
fn a_file_without_an_answer_stays_failed_also_when_it_is_gone() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    // The normal run can delete it, so it is gone at the end.
    fixture.counted_as_admin(&[&file]);
    fixture.helper().dies_at = Some(1);

    let events = fixture.run_with_rights();

    assert!(!file.exists());
    assert_eq!(with_rights(&events), [(0, 0)]);
    let finished = finished(&events);
    let result = result_of(finished, &file);
    assert_eq!(result.status, RootStatus::Failed, "{result:?}");
    assert_eq!(failed_paths(result), std::slice::from_ref(&file));
    assert!(
        result.failures[0].detail.contains("no answer"),
        "{result:?}"
    );
    assert_eq!(
        (result.files_failed, files_of(result)),
        (1, 0),
        "{result:?}"
    );
    assert_eq!(file_events(&events, &file), [FileOutcome::Failed]);
    assert_eq!(kept(&fixture), 1, "not known to be deleted");
}

#[test]
fn a_stop_while_the_prompt_is_open_starts_nothing_once_it_is_answered() {
    let fixture = Fixture::new();
    let needy = fixture.file("needy.txt");
    let plain = fixture.file("plain.txt");
    fixture.needs_admin(&[&needy]);
    let runner = fixture.runner.clone();
    fixture.helper().prompt = Some(Box::new(move || {
        assert_eq!(runner.stop(None).unwrap(), Stopped::Requested);
    }));
    let sent = fixture.helper().sent.clone();

    let events = fixture.run_with_rights();

    assert_eq!(sent.load(SeqCst), 0, "not even the request");
    assert!(needy.exists() && plain.exists());
    assert!(with_rights(&events).is_empty());
    let finished = finished(&events);
    assert!(finished.stopped);
    assert!(statuses(finished)
        .iter()
        .all(|status| *status == RootStatus::NotStarted));
}

#[test]
fn a_stop_during_a_helper_file_finishes_that_file_and_starts_no_more() {
    let fixture = Fixture::new();
    let first = fixture.file("first.txt");
    let second = fixture.file("second.txt");
    let plain = fixture.file("plain.txt");
    fixture.needs_admin(&[&first, &second]);
    let runner = fixture.runner.clone();
    // While the first file is being handled.
    fixture.helper().at = Some((
        2,
        Box::new(move || {
            runner.stop(None).unwrap();
        }),
    ));

    let events = fixture.run_with_rights();

    assert!(!first.exists() && second.exists() && plain.exists());
    let finished = finished(&events);
    assert!(finished.stopped);
    gone_for_good(result_of(finished, &first));
    assert_eq!(result_of(finished, &second).status, RootStatus::NotStarted);
    assert_eq!(result_of(finished, &plain).status, RootStatus::NotStarted);
    assert_eq!(kept(&fixture), 2);
}

#[test]
fn a_stop_between_the_passes_keeps_the_folders() {
    let fixture = Fixture::new();
    let needy = fixture.file("needy.txt");
    let folder = fixture.folder("chosen");
    fs::write(folder.join("plain.txt"), b"content").unwrap();
    fixture.needs_admin(&[&needy, &folder]);
    let runner = fixture.runner.clone();
    // The normal run, after the helper's files.
    *fixture.hooks.before.lock().unwrap() = Some(Box::new(move || {
        runner.stop(None).unwrap();
    }));

    let events = fixture.run_with_rights();

    assert!(!needy.exists() && folder.join("plain.txt").exists());
    let finished = finished(&events);
    assert!(finished.stopped);
    gone_for_good(result_of(finished, &needy));
    assert_eq!(result_of(finished, &folder).status, RootStatus::NotStarted);
    assert_eq!(kept(&fixture), 1);
}

#[test]
fn a_chosen_file_the_helper_deleted_is_left_alone_when_its_name_is_used_again() {
    let fixture = Fixture::new();
    let needy = fixture.file("needy.txt");
    let folder = fixture.folder("chosen");
    fs::write(folder.join("plain.txt"), b"content").unwrap();
    // The folder makes the helper remove one, so the normal run goes twice.
    fixture.needs_admin(&[&needy, &folder]);
    let made = needy.clone();
    // Another program, between the helper's files and the normal run.
    *fixture.hooks.before.lock().unwrap() = Some(Box::new(move || {
        fs::write(&made, b"made again").unwrap();
    }));

    let events = fixture.run_with_rights();

    assert!(!folder.exists(), "{events:?}");
    assert_eq!(fs::read(&needy).unwrap(), b"made again");
    let finished = finished(&events);
    assert_eq!(files_of(result_of(finished, &needy)), 1);
    assert_eq!(file_events(&events, &needy).len(), 1);
}

#[test]
fn a_file_the_review_holds_in_a_browser_folder_is_never_given_to_the_helper() {
    let fixture = Fixture::new();
    let inside = fixture.file("chrome/Default/History");
    let kept = fixture.file("data/kept.txt");
    fixture.counted_as_admin(&[&inside, &kept]);

    let (review, counted) = fixture.counted_review();

    assert_eq!(counted.covered, 0);
    fixture.confirmed(&review);
    assert_eq!(fixture.helper().started, 0);
}

#[test]
fn a_panic_in_any_pass_ends_the_run_once_and_claims_nothing() {
    let while_waiting = |fixture: &Fixture| {
        fixture.helper().prompt = Some(Box::new(|| panic!("a fault at the start")));
    };
    let in_the_normal_run = |fixture: &Fixture| {
        *fixture.hooks.before.lock().unwrap() = Some(Box::new(|| panic!("a fault")));
    };
    for fault in [
        &while_waiting as &dyn Fn(&Fixture),
        &in_the_normal_run as &dyn Fn(&Fixture),
    ] {
        let fixture = Fixture::new();
        let needy = fixture.file("needy.txt");
        let plain = fixture.file("plain.txt");
        fixture.needs_admin(&[&needy]);
        fault(&fixture);

        let events = fixture.run_with_rights();

        let finished = finished(&events);
        let End::Broke { items, unknown, .. } = &finished.end else {
            panic!("{:?}", finished.end);
        };
        assert!(items.is_empty());
        let paths: Vec<&str> = unknown.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, [needy.to_str().unwrap(), plain.to_str().unwrap()]);
        assert_eq!(item_events(&events), 0);
        assert_eq!(kept(&fixture), 2);
        fixture.assert_neighbour();
    }
}

#[test]
fn a_stop_before_the_last_pass_still_says_why_the_item_is_left() {
    let fixture = Fixture::new();
    let folder = fixture.folder("chosen");
    let inner = folder.join("inner");
    fs::create_dir(&inner).unwrap();
    fixture.needs_admin(&[&inner]);
    let runner = fixture.runner.clone();
    // The helper answers that the folder is removed.
    fixture.helper().at = Some((
        1,
        Box::new(move || {
            runner.stop(None).unwrap();
        }),
    ));

    let events = fixture.run_with_rights();

    assert!(folder.exists() && !inner.exists(), "{events:?}");
    let finished = finished(&events);
    assert!(finished.stopped);
    let result = result_of(finished, &folder);
    assert_eq!(result.status, RootStatus::Failed);
    assert!(!result.failures.is_empty(), "{result:?}");
    assert_eq!(kept(&fixture), 1);
}

/// A file the normal run cannot delete and the helper was not given keeps both
/// folders: each is reported once, and the helper's "not empty" adds nothing.
#[test]
fn what_keeps_a_folder_is_reported_once_for_each_path() {
    let fixture = Fixture::new();
    let folder = fixture.folder("chosen");
    let stuck = folder.join("stuck.txt");
    fs::write(&stuck, b"content").unwrap();
    fixture.counted_as_admin(&[&folder]);
    *fixture.hooks.locked.lock().unwrap() = vec![stuck.clone(), folder.clone()];

    let events = fixture.run_with_rights();

    assert!(stuck.exists());
    let finished = finished(&events);
    let result = result_of(finished, &folder);
    assert_eq!(result.status, RootStatus::Failed, "{result:?}");
    assert!(!result.root_removed);
    let mut paths = failed_paths(result);
    paths.sort();
    let all = paths.len();
    paths.dedup();
    assert_eq!(paths.len(), all, "{result:?}");
    assert!(paths.contains(&stuck), "{result:?}");
    assert_eq!((result.files_failed, files_of(result)), (HELD_FILE, 0));
    let told = file_events(&events, &stuck);
    assert_eq!(told, vec![FileOutcome::Failed; HELD_FILE as usize]);
    assert_eq!(kept(&fixture), 1);
}
