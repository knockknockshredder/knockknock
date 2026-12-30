//! The Trash in a run. The bin is a temporary folder with the layout of a Linux
//! trash, so no real Recycle Bin or Trash is looked at; listing and looking up
//! are stood in for, deleting what is found is the engine's.

use std::ffi::OsString;
use std::sync::atomic::Ordering;

use knockknock_engine::shredder::root_execution::types::ExecuteRootRequest;
use knockknock_engine::trash::item_key;

use super::*;
use crate::core::scan::{EntryName, ListedBin, ListedEntry, TrashReason};
use crate::core::settings::SettingsStore;
use crate::core::{DeletionMethod, WriteCheck};

const DRIVE: &str = "C:";

#[derive(Default)]
pub(super) struct FakeTrash {
    files: PathBuf,
    info: PathBuf,
    /// Entries whose change time moved on, as on Unix after a partial deletion.
    changed: BTreeSet<String>,
    list_error: Option<TrashReason>,
    delete_error: Option<TrashReason>,
    /// Called once, when the run lists the bin.
    on_list: Option<Box<dyn FnMut() + Send>>,
    pub panic_on_delete: bool,
    /// The ids each deletion was asked for.
    asked: Vec<Vec<String>>,
    policies: Vec<DeletionPolicy>,
}

impl FakeTrash {
    pub fn below(root: &Path) -> Self {
        let files = root.join("trash").join("files");
        let info = root.join("trash").join("info");
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();
        Self {
            files,
            info,
            ..Self::default()
        }
    }

    pub fn fail_listing(&mut self) {
        self.list_error = Some(TrashReason::Io);
    }

    fn id(&self, name: &str) -> String {
        let change = u32::from(self.changed.contains(name));
        format!("item:7.{change}:{name}")
    }

    pub fn listed(&self) -> Vec<ListedBin> {
        let mut names: Vec<String> = fs::read_dir(&self.files)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let entries = names
            .iter()
            .map(|name| {
                let stored = self.files.join(name);
                let record = self.info.join(format!("{name}.trashinfo"));
                let metadata = fs::symlink_metadata(&stored).unwrap();
                ListedEntry {
                    id: self.id(name),
                    record: record.exists().then_some(record),
                    folder: metadata.is_dir(),
                    bytes: metadata.len(),
                    unreadable: 0,
                    stored,
                }
            })
            .collect();
        vec![ListedBin {
            drive: DRIVE.to_string(),
            error: None,
            entries,
        }]
    }
}

pub(super) fn stand_in(trash: &Arc<Mutex<FakeTrash>>, hooks: &Arc<Hooks>) -> Trash {
    let (list, delete) = (trash.clone(), trash.clone());
    let engine = tapped(hooks);
    Trash {
        list: Box::new(move |cancel| {
            let act = list.lock().unwrap().on_list.take();
            if let Some(mut act) = act {
                act();
            }
            let trash = list.lock().unwrap();
            match trash.list_error {
                Some(reason) => Err(reason),
                None => Ok((!cancel.is_cancelled()).then(|| trash.listed())),
            }
        }),
        delete: Box::new(
            move |selection, policy, protection, progress, cancel, journal| {
                let (listed, error, panics) = {
                    let mut trash = delete.lock().unwrap();
                    let ids = selection.iter().flat_map(|bin| bin.items.clone());
                    let ids = ids.collect();
                    trash.asked.push(ids);
                    trash.policies.push(policy);
                    (trash.listed(), trash.delete_error, trash.panic_on_delete)
                };
                assert!(!panics, "a fault in the Trash");
                if let Some(reason) = error {
                    return Err(reason);
                }
                let mut requests = Vec::new();
                let mut gone = Vec::new();
                for id in selection.iter().flat_map(|bin| &bin.items) {
                    let target_id = format!("{DRIVE}|{id}");
                    match listed[0].entries.iter().find(|entry| entry.id == *id) {
                        Some(entry) => requests.push(ExecuteRootRequest {
                            target_id,
                            path: entry.stored.to_str().unwrap().to_string(),
                            kind: if entry.folder {
                                TargetKind::Directory
                            } else {
                                TargetKind::File
                            },
                        }),
                        None => gone.push(target_id),
                    }
                }
                let request = ExecuteRootsRequest { roots: requests };
                let mut batch = engine(
                    request,
                    policy,
                    protection,
                    progress.clone(),
                    cancel,
                    journal,
                    None,
                );
                // The record follows only once the content is gone, and can only
                // make the result worse.
                let records = batch.roots.iter().filter(|item| item.root_removed);
                let records = records
                    .map(|item| {
                        let name = Path::new(&item.requested_path).file_name().unwrap();
                        let mut record = OsString::from(name);
                        record.push(".trashinfo");
                        let path = delete.lock().unwrap().info.join(record);
                        ExecuteRootRequest {
                            target_id: item.target_id.clone(),
                            path: path.to_str().unwrap().to_string(),
                            kind: TargetKind::File,
                        }
                    })
                    .filter(|record| Path::new(&record.path).exists())
                    .collect();
                let records = engine(
                    ExecuteRootsRequest { roots: records },
                    policy,
                    protection,
                    progress,
                    &CancellationToken::new(),
                    journal,
                    None,
                );
                for record in records.roots {
                    let item = batch
                        .roots
                        .iter_mut()
                        .find(|item| item.target_id == record.target_id)
                        .unwrap();
                    item.status = item.status.max(record.status);
                    item.failures.extend(record.failures);
                }
                for target_id in gone {
                    let mut item = blank(&target_id, DRIVE, RootStatus::Failed, TargetKind::File);
                    item.failures.push(FileFailureDto {
                        path: DRIVE.to_string(),
                        reason: FailureReason::NotFound,
                        content_overwritten: false,
                        detail: "this item is no longer in the bin".to_string(),
                    });
                    batch.roots.push(item);
                }
                Ok(batch)
            },
        ),
    }
}

/// An entry of the bin with its record. The stored name differs from the
/// original one, so that a name is seen to come from the record.
pub(super) fn put(fixture: &Fixture, original: &str) -> PathBuf {
    let trash = fixture.trash.lock().unwrap();
    let stored = format!("stored-{original}");
    let path = trash.files.join(&stored);
    fs::write(&path, original.as_bytes()).unwrap();
    let encoded: String = original
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect();
    let record = format!("[Trash Info]\nPath=/home/user/{encoded}\n");
    fs::write(trash.info.join(format!("{stored}.trashinfo")), record).unwrap();
    path
}

/// A preset with a file, and the given entries in the Trash it holds.
fn filled(fixture: &Fixture, names: &[&str]) -> (PathBuf, Vec<PathBuf>) {
    let file = fixture.file("a.txt");
    let entries = names.iter().map(|name| put(fixture, name)).collect();
    fixture.add(Item::RecycleBin);
    (file, entries)
}

/// The result of the Trash as one item.
fn trash_item(finished: &Finished) -> &RootResultDto {
    let (End::Reported { items, .. } | End::Broke { items, .. }) = &finished.end;
    let mut found = items.iter().filter(|item| item.requested_path.is_empty());
    let item = found.next().expect("a result of the Trash");
    assert!(found.next().is_none());
    item
}

fn original(entry: &TrashEntry) -> &str {
    match entry.name.as_ref() {
        Some(EntryName::Original(name)) => name.to_str().unwrap(),
        other => panic!("{other:?}: {:?}", entry.result),
    }
}

fn retry_review(fixture: &Fixture, events: Vec<RunEvent>) -> Review {
    let Some(RunEvent::Finished(finished)) = events.into_iter().last() else {
        panic!("not finished");
    };
    let retry = finished.retry.expect("something to try again");
    fixture.reviews.request(Source::Retry(retry)).run().unwrap()
}

#[test]
fn the_trash_goes_last_and_only_what_was_reviewed() {
    let fixture = Fixture::new();
    let (file, entries) = filled(&fixture, &["one", "übung %20 ☃.txt", "-rf .. 'x'"]);
    let folder = fixture.trash.lock().unwrap().files.join("stored-folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inside"), b"inside").unwrap();
    let review = fixture.review();
    assert_eq!(review.counts().trash, 4);
    let later = put(&fixture, "later");

    let events = fixture.run(&review, None);

    assert!(!file.exists() && !folder.exists());
    assert!(entries.iter().all(|entry| !entry.exists()));
    assert_eq!(fs::read(&later).unwrap(), b"later");
    fixture.assert_neighbour();
    assert!(matches!(
        events[0],
        RunEvent::Started {
            files: 1,
            folders: 0,
            profiles: 0,
            trash: 4,
            clipboard: false,
        }
    ));
    // The file first, the Trash after it.
    let last_item = events.iter().rev().find_map(|event| match event {
        RunEvent::Item(item) => Some(item),
        _ => None,
    });
    assert!(last_item.unwrap().requested_path.is_empty());
    let finished = finished(&events);
    let End::Reported { run_ids, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert_eq!(run_ids.len(), 2);
    let item = trash_item(finished);
    assert!(deleted(item.status), "{item:?}");
    assert!(!item.root_removed, "the bin stays");
    assert_eq!(item.files_overwritten + item.files_may_be_recoverable, 4);
    assert_eq!(item.directories_removed, 1);
    // Each entry that may be recoverable is named, with its reason.
    assert_eq!(finished.trash.len() as u64, item.files_may_be_recoverable);
    for entry in &finished.trash {
        assert_eq!(entry.result.status, RootStatus::MayBeRecoverable);
        assert!(!entry.result.recoverable_reasons.is_empty());
        assert!(entry.name.is_some());
    }
    assert!(finished.retry.is_none());
}

#[test]
fn an_entry_gone_in_the_meantime_is_not_reported_as_deleted() {
    let fixture = Fixture::new();
    let (_, entries) = filled(&fixture, &["kept", "gone"]);
    let review = fixture.review();
    fs::remove_file(&entries[1]).unwrap();

    let events = fixture.run(&review, None);

    assert!(!entries[0].exists());
    let finished = finished(&events);
    assert_eq!(trash_item(finished).status, RootStatus::Failed);
    let gone = &finished.trash[0];
    assert_eq!(gone.result.failures[0].reason, FailureReason::NotFound);
    assert_eq!(gone.name, None, "its record was not listed any more");
}

#[test]
fn one_entry_that_fails_is_named_and_does_not_stop_the_others() {
    let fixture = Fixture::new();
    let (_, entries) = filled(&fixture, &["first", "linked ü.txt", "last"]);
    let review = fixture.review();
    fs::hard_link(&entries[1], fixture.root.join("other-name")).unwrap();

    let events = fixture.run(&review, None);

    assert!(!entries[0].exists() && !entries[2].exists());
    assert_eq!(fs::read(&entries[1]).unwrap(), "linked ü.txt".as_bytes());
    let finished = finished(&events);
    assert_eq!(trash_item(finished).status, RootStatus::Failed);
    let failed = &finished.trash[0];
    assert_eq!(original(failed), "linked ü.txt");
    assert_eq!(failed.result.status, RootStatus::Failed);
    assert_eq!(failed.result.requested_path, entries[1].to_str().unwrap());
    assert_eq!(failed.result.failures[0].reason, FailureReason::HardLink);
    assert!(finished.trash[1..]
        .iter()
        .all(|entry| entry.result.status == RootStatus::MayBeRecoverable));
}

#[test]
fn a_retry_takes_what_is_left_of_the_reviewed_entries_and_nothing_newer() {
    let fixture = Fixture::new();
    let (_, entries) = filled(&fixture, &["done", "linked"]);
    let review = fixture.review();
    fs::hard_link(&entries[1], fixture.root.join("other-name")).unwrap();
    let events = fixture.run(&review, None);
    // A partial deletion moves the change time on, and with it the id.
    fixture
        .trash
        .lock()
        .unwrap()
        .changed
        .insert("stored-linked".to_string());
    let newer = put(&fixture, "newer");
    fs::remove_file(fixture.root.join("other-name")).unwrap();

    let again = retry_review(&fixture, events);

    assert_eq!(again.counts().trash, 1);
    assert_eq!(again.bins()[0].bytes, "linked".len() as u64);
    fixture.run(&again, None);
    assert!(!entries[1].exists());
    assert_eq!(fs::read(&newer).unwrap(), b"newer");
    // A new review of the preset does show the newer entry.
    assert_eq!(fixture.review().counts().trash, 1);
}

#[test]
fn a_stop_before_the_trash_does_not_list_it() {
    let fixture = Fixture::new();
    let (_, entries) = filled(&fixture, &["kept"]);
    let review = fixture.review();
    let runner = fixture.runner.clone();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, step| {
        if step == "remove" {
            runner.stop(None).unwrap();
        }
    }));
    fixture.trash.lock().unwrap().on_list = Some(Box::new(|| panic!("listed after Stop")));

    let events = fixture.run(&review, None);

    assert!(entries[0].exists());
    assert!(fixture.trash.lock().unwrap().asked.is_empty());
    assert_eq!(trash_item(finished(&events)).status, RootStatus::NotStarted);
    put(&fixture, "newer");
    assert_eq!(retry_review(&fixture, events).counts().trash, 1);
}

#[test]
fn a_stop_while_the_trash_is_listed_deletes_nothing_of_it() {
    let fixture = Fixture::new();
    let (_, entries) = filled(&fixture, &["kept"]);
    let review = fixture.review();
    let runner = fixture.runner.clone();
    fixture.trash.lock().unwrap().on_list = Some(Box::new(move || {
        runner.stop(None).unwrap();
    }));

    let events = fixture.run(&review, None);

    assert!(entries[0].exists());
    assert_eq!(trash_item(finished(&events)).status, RootStatus::NotStarted);
}

#[test]
fn a_stop_among_the_entries_leaves_the_rest() {
    let fixture = Fixture::new();
    let (file, entries) = filled(&fixture, &["one", "two"]);
    let _ = fixture
        .presets
        .remove_items(&fixture.id, &[item(&file, PathKind::File)])
        .unwrap();
    let review = fixture.review();
    let runner = fixture.runner.clone();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(move |_, step| {
        if step == "remove" {
            runner.stop(None).unwrap();
        }
    }));

    let events = fixture.run(&review, None);

    let left = entries.iter().filter(|entry| entry.exists()).count();
    assert_eq!(left, 1);
    let finished = finished(&events);
    assert!(finished.stopped);
    assert_eq!(trash_item(finished).status, RootStatus::NotStarted);
    let not_started: Vec<_> = finished
        .trash
        .iter()
        .filter(|entry| entry.result.status == RootStatus::NotStarted)
        .collect();
    assert_eq!(not_started.len(), 1);
    assert!(["one", "two"].contains(&original(not_started[0])));
    *fixture.hooks.step.lock().unwrap() = None;
    assert_eq!(retry_review(&fixture, events).counts().trash, 1);
}

#[test]
fn a_trash_taken_out_of_the_preset_during_the_run_stays() {
    let fixture = Fixture::new();
    let (file, entries) = filled(&fixture, &["kept"]);
    let review = fixture.review();
    let (presets, id) = (fixture.presets.clone(), fixture.id.clone());
    // The last moment there is: the bin is already listed.
    fixture.trash.lock().unwrap().on_list = Some(Box::new(move || {
        let _ = presets.remove_items(&id, &[Item::RecycleBin]).unwrap();
    }));

    let events = fixture.run(&review, None);

    assert!(!file.exists() && entries[0].exists());
    assert!(fixture.trash.lock().unwrap().asked.is_empty());
    let finished = finished(&events);
    assert_eq!(finished.left_out.len(), 1);
    assert_eq!(finished.left_out[0].item, Item::RecycleBin);
    assert_eq!(reported(finished).len(), 1);
}

#[test]
fn a_trash_that_cannot_be_listed_or_emptied_fails_and_the_rest_stays_reported() {
    for listing in [true, false] {
        let fixture = Fixture::new();
        let (file, entries) = filled(&fixture, &["kept"]);
        let review = fixture.review();
        {
            let mut trash = fixture.trash.lock().unwrap();
            if listing {
                trash.list_error = Some(TrashReason::PermissionDenied);
            } else {
                trash.delete_error = Some(TrashReason::PermissionDenied);
            }
        }

        let events = fixture.run(&review, None);

        assert!(!file.exists() && entries[0].exists());
        let finished = finished(&events);
        let item = trash_item(finished);
        assert_eq!(item.status, RootStatus::Failed);
        assert_eq!(item.failures[0].reason, FailureReason::PermissionDenied);
        assert_eq!(reported(finished).len(), 2);
        assert!(finished.retry.is_some());
    }
}

#[test]
fn a_panic_in_the_trash_keeps_the_earlier_results() {
    let fixture = Fixture::new();
    let (file, _) = filled(&fixture, &["unknown"]);
    let review = fixture.review();
    fixture.trash.lock().unwrap().panic_on_delete = true;

    let events = fixture.run(&review, None);

    assert!(!file.exists());
    let finished = finished(&events);
    let End::Broke { items, unknown, .. } = &finished.end else {
        panic!("{:?}", finished.end);
    };
    assert_eq!(items.len(), 1);
    assert!(deleted(items[0].status));
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].path, "");
    assert!(finished.trash.is_empty());
    assert!(finished.retry.is_some());
}

#[test]
fn a_panic_among_the_files_leaves_the_trash_not_started() {
    let fixture = Fixture::new();
    let (_, entries) = filled(&fixture, &["kept"]);
    let review = fixture.review();
    *fixture.hooks.step.lock().unwrap() = Some(Box::new(|_, step| {
        assert_ne!(step, "remove", "a fault in the engine");
    }));

    let events = fixture.run(&review, None);

    assert!(entries[0].exists());
    assert!(fixture.trash.lock().unwrap().asked.is_empty());
    assert_eq!(trash_item(finished(&events)).status, RootStatus::NotStarted);
}

#[test]
fn a_key_leaves_out_only_the_change_time() {
    assert_eq!(item_key("home:12.99.5:6e"), "home:12:6e");
    assert_eq!(item_key("item::6e"), "item::6e");
    assert_ne!(item_key("home:12.99.5:6e"), item_key("home:13.99.5:6e"));
}

#[test]
fn the_reviewed_method_and_write_check_reach_the_trash() {
    let fixture = Fixture::new();
    fixture.drives.magnetic.store(true, Ordering::Relaxed);
    let mut settings = SettingsStore::load(fixture.dir.clone());
    settings
        .set_overwrite_method(DeletionMethod::LegacyThreePass)
        .unwrap();
    settings.set_write_check(WriteCheck::Full).unwrap();
    filled(&fixture, &["one"]);
    let review = fixture.review();
    // Changed after the review: the run keeps what was reviewed.
    settings
        .set_overwrite_method(DeletionMethod::Automatic)
        .unwrap();
    settings.set_write_check(WriteCheck::Off).unwrap();

    fixture.run(&review, None);

    let policies = &fixture.trash.lock().unwrap().policies;
    assert_eq!(policies.len(), 1);
    assert_eq!(policies[0].method, DeletionMethod::LegacyThreePass);
    assert_eq!(policies[0].write_check, WriteCheck::Full);
}
