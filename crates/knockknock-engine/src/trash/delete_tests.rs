//! Real deletion. Fake bins in temporary folders, and one item of the test's
//! own in the real bin of a disposable machine.

use super::*;
use crate::shredder::policy::ProtectedLocations;
use crate::shredder::root_execution::types::RootStatus;
use crate::shredder::types::{FailureReason, FileOutcome, RecoverableReason, ShredResult};
use crate::test_support::{require_disposable, tempdir};
use std::fs;

const SID: &str = "S-1-5-21-own";

struct Fixture {
    temp: tempfile::TempDir,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        require_disposable();
        let temp = tempdir();
        let bin = temp.path().join("$Recycle.Bin").join(SID);
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        Self { temp, bin }
    }

    fn item(&self, name: &str) -> (PathBuf, PathBuf) {
        let content = self.bin.join(format!("$R{name}"));
        let record = self.bin.join(format!("$I{name}"));
        fs::write(&content, b"content").unwrap();
        fs::write(&record, b"record").unwrap();
        (content, record)
    }

    fn scan(&self) -> Vec<Bin> {
        vec![windows::scan_recycle_bin_root(
            self.temp.path(),
            SID,
            "C:".to_string(),
            &CancellationToken::new(),
        )]
    }

    /// What the interface would send after listing the bin now.
    fn confirm(&self) -> Vec<BinSelection> {
        self.scan()
            .iter()
            .map(Bin::report)
            .map(|bin| BinSelection {
                drive: bin.drive,
                items: bin.items,
            })
            .collect()
    }

    fn delete(
        &self,
        selection: &[BinSelection],
        progress: Arc<dyn ProgressReporter>,
        cancel: &CancellationToken,
    ) -> BatchRootResult {
        delete_from(
            &self.scan(),
            selection,
            DeletionPolicy::default(),
            &protection(),
            progress,
            cancel,
            &JournalStore::at(self.temp.path().join("journal.json")),
        )
    }

    fn delete_all(&self, selection: &[BinSelection]) -> BatchRootResult {
        self.delete(
            selection,
            Arc::new(NoopProgressReporter),
            &CancellationToken::new(),
        )
    }
}

fn protection() -> Protection {
    Protection {
        locations: ProtectedLocations::detect().expect("detect protected locations"),
        protect_system_files: true,
    }
}

fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).unwrap();
}

#[test]
fn confirmed_items_go_and_everything_around_them_stays() {
    let fixture = Fixture::new();
    let root = fixture.temp.path();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept.txt"), b"kept").unwrap();
    let other = root.join("$Recycle.Bin/S-1-5-21-other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("$Rother"), b"other").unwrap();

    let (content, record) = fixture.item("file");
    let folder = fixture.bin.join("$Rfolder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inside"), b"inside").unwrap();
    link_dir(&outside, &folder.join("link"));
    link_dir(&outside, &fixture.bin.join("$Rtoplink"));
    let selection = fixture.confirm();
    let (later, later_record) = fixture.item("later");

    let result = fixture.delete_all(&selection);

    for root in &result.roots {
        assert!(root.root_removed, "{root:?}");
        assert_ne!(root.status, RootStatus::Failed, "{root:?}");
    }
    assert_eq!(result.roots.len(), 3);
    for gone in [&content, &record, &folder, &fixture.bin.join("$Rtoplink")] {
        assert!(fs::symlink_metadata(gone).is_err(), "{gone:?}");
    }
    assert_eq!(fs::read(outside.join("kept.txt")).unwrap(), b"kept");
    assert_eq!(fs::read(other.join("$Rother")).unwrap(), b"other");
    assert_eq!(fs::read(&later).unwrap(), b"content");
    assert_eq!(fs::read(&later_record).unwrap(), b"record");
    assert!(fixture.bin.join("desktop.ini").is_file());
    // The bin is still usable.
    fixture.item("next");
    assert_eq!(fixture.confirm()[0].items.len(), 2);
}

#[test]
fn a_failed_item_keeps_its_record_and_the_others_go() {
    let fixture = Fixture::new();
    let (linked, linked_record) = fixture.item("linked");
    let elsewhere = fixture.temp.path().join("elsewhere");
    fs::hard_link(&linked, &elsewhere).unwrap();
    let (content, record) = fixture.item("plain");

    let result = fixture.delete_all(&fixture.confirm());

    let failed: Vec<_> = result
        .roots
        .iter()
        .filter(|root| root.status == RootStatus::Failed)
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].failures[0].reason, FailureReason::HardLink);
    assert_eq!(fs::read(&elsewhere).unwrap(), b"content");
    assert!(linked.is_file());
    assert!(linked_record.is_file());
    assert!(!content.exists());
    assert!(!record.exists());
}

struct StopAfterFirst(CancellationToken);

impl ProgressReporter for StopAfterFirst {
    fn on_file_start(&self, _path: &Path, _file_size: u64) {}
    fn on_pass_start(&self, _pass: u32, _total_passes: u32) {}
    fn on_progress(&self, _bytes_written: u64, _total: u64) {}
    fn on_pass_complete(&self, _pass: u32, _total_passes: u32) {}
    fn on_file_complete(&self, _path: &Path, _result: &ShredResult, _total_passes: u32) {}
    fn on_file_result(
        &self,
        _path: &Path,
        _outcome: FileOutcome,
        _recoverable: Option<RecoverableReason>,
        _failure: Option<FailureReason>,
    ) {
        self.0.cancel();
    }
    fn on_error(&self, _path: &Path, _error: &crate::shredder::ShredError) {}
    fn on_warning(&self, _path: &Path, _message: &str) {}
}

#[test]
fn stop_leaves_the_rest_with_their_records() {
    let fixture = Fixture::new();
    let items = [fixture.item("one"), fixture.item("two")];
    let cancel = CancellationToken::new();

    let result = fixture.delete(
        &fixture.confirm(),
        Arc::new(StopAfterFirst(cancel.clone())),
        &cancel,
    );

    let kept: Vec<bool> = items.iter().map(|(content, _)| content.exists()).collect();
    assert_eq!(kept.iter().filter(|kept| **kept).count(), 1, "{result:?}");
    for ((content, record), kept) in items.iter().zip(kept) {
        assert_eq!(content.exists(), kept);
        assert_eq!(record.exists(), kept, "{record:?}");
    }
    assert!(result
        .roots
        .iter()
        .any(|root| root.status == RootStatus::NotStarted));
}

/// Deletes one item this test put into the bin of the account, and no other.
#[test]
fn the_real_bin_loses_only_the_item_the_test_put_there() {
    require_disposable();
    let name = format!("knockknock-test-{}", std::process::id());
    let (content, record, drive) = real_item(&name);
    fs::create_dir_all(content.parent().unwrap()).unwrap();
    fs::write(&content, b"content").unwrap();
    if let Some(record) = &record {
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        fs::write(record, b"record").unwrap();
    }
    let ids: Vec<String> = bins(&CancellationToken::new())
        .unwrap()
        .iter()
        .filter(|bin| bin.drive == drive)
        .flat_map(|bin| bin.listing.iter().flatten())
        .filter(|entry| entry.path == content)
        .map(|entry| entry.id.clone())
        .collect();
    assert_eq!(ids.len(), 1, "the item is listed once");
    let journal = tempfile::tempdir().expect("temporary directory");

    let result = delete(
        &[BinSelection { drive, items: ids }],
        DeletionPolicy::default(),
        &protection(),
        Arc::new(NoopProgressReporter),
        &CancellationToken::new(),
        &JournalStore::at(journal.path().join("journal.json")),
    )
    .unwrap();

    assert_ne!(result.roots[0].status, RootStatus::Failed, "{result:?}");
    assert!(!content.exists());
    assert!(record.is_none_or(|record| !record.exists()));
    assert!(content.parent().unwrap().is_dir());
}

#[cfg(windows)]
fn real_item(name: &str) -> (PathBuf, Option<PathBuf>, String) {
    let temp = std::env::temp_dir();
    let drive: String = temp.to_string_lossy().chars().take(2).collect();
    let drive = drive.to_uppercase();
    let sid = crate::browser::process::current_user_sid().expect("current user");
    let bin = PathBuf::from(format!("{drive}\\$Recycle.Bin\\{sid}"));
    (
        bin.join(format!("$R{name}")),
        Some(bin.join(format!("$I{name}"))),
        drive,
    )
}

#[cfg(target_os = "linux")]
fn real_item(name: &str) -> (PathBuf, Option<PathBuf>, String) {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            crate::shredder::policy::account_home()
                .expect("home")
                .join(".local/share")
        });
    let trash = data.join("Trash");
    (
        trash.join("files").join(name),
        Some(trash.join("info").join(format!("{name}.trashinfo"))),
        "Home".to_string(),
    )
}

/// The Trash of macOS keeps no record beside an item.
#[cfg(target_os = "macos")]
fn real_item(name: &str) -> (PathBuf, Option<PathBuf>, String) {
    let home = crate::shredder::policy::account_home().expect("home");
    (home.join(".Trash").join(name), None, "Home".to_string())
}
