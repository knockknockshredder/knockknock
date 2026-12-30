//! What of a review may still run.

use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::errors::ShredError;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::root_execution::types::RootStatus;
use knockknock_engine::shredder::traits::ProgressReporter;
use knockknock_engine::shredder::types::ShredResult;

use super::*;
use crate::core::pin::{ForgotPinConfirmed, ResetBy};

fn left(run: &Run) -> Vec<(&Item, LeftOutReason)> {
    run.left_out
        .iter()
        .map(|left| (&left.item, left.reason))
        .collect()
}

#[test]
fn a_review_runs_once() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[fixture.file("a.txt")]);
    let review = fixture.review(&[&id]);

    assert!(fixture.take(&review, &[&id]).is_ok());

    assert_eq!(fixture.take(&review, &[&id]).unwrap_err(), TakeError::Stale);
}

#[test]
fn nothing_added_after_the_review_gets_in() {
    let fixture = Fixture::new();
    let folder = fixture.folder("folder");
    let id = fixture.preset("one", std::slice::from_ref(&folder));
    let review = fixture.review(&[&id]);

    fixture.add(&id, &[fixture.file("late.txt"), Item::RecycleBin]);
    let other = fixture.preset("late", &[fixture.file("later.txt")]);

    let run = fixture.take(&review, &[&id, &other]).unwrap();
    assert_eq!(roots(&run), [path_of(&folder)]);
    assert!(run.bins.is_empty());
    assert!(run.left_out.is_empty());
}

#[test]
fn what_was_taken_out_is_not_run_unless_another_selected_preset_holds_it() {
    let fixture = Fixture::new();
    let removed = fixture.file("removed.txt");
    let shared = fixture.file("shared.txt");
    let kept = fixture.file("kept.txt");
    let first = fixture.preset("first", &[removed.clone(), shared.clone(), kept.clone()]);
    let second = fixture.preset("second", std::slice::from_ref(&shared));
    let review = fixture.review(&[&first, &second]);

    fixture.remove(&first, &[removed.clone(), shared.clone()]);

    let run = fixture.take(&review, &[&first, &second]).unwrap();
    assert_eq!(roots(&run), [path_of(&shared), path_of(&kept)]);
    assert_eq!(left(&run), [(&removed, LeftOutReason::Removed)]);
}

/// Taking something out is read as "not this", also when it is put back: the
/// user sees it again only in a new review.
#[test]
fn what_was_taken_out_and_put_back_stays_out() {
    let fixture = Fixture::new();
    let back = fixture.file("back.txt");
    let kept = fixture.file("kept.txt");
    let id = fixture.preset("one", &[back.clone(), kept.clone()]);
    let review = fixture.review(&[&id]);

    fixture.remove(&id, std::slice::from_ref(&back));
    fixture.add(&id, std::slice::from_ref(&back));

    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(roots(&run), [path_of(&kept)]);
}

#[test]
fn what_was_added_again_as_another_kind_stays_out() {
    let fixture = Fixture::new();
    let changed = fixture.file("changed");
    let kept = fixture.file("kept.txt");
    let id = fixture.preset("one", &[changed.clone(), kept.clone()]);
    let review = fixture.review(&[&id]);

    let as_folder = item(Path::new(path_of(&changed)), PathKind::Directory);
    fixture.add(&id, &[as_folder]);
    fixture.add(&id, std::slice::from_ref(&changed));

    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(roots(&run), [path_of(&kept)]);
}

#[test]
fn a_removed_or_deselected_preset_takes_its_items_with_it() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile");
    let file = fixture.file("a.txt");
    let kept = fixture.file("kept.txt");
    fixture.world().bins = Ok(vec![bin("C:", &["1"])]);
    let removed = fixture.preset("removed", std::slice::from_ref(&file));
    let deselected = fixture.preset("deselected", &[profile, Item::RecycleBin]);
    let stays = fixture.preset("stays", std::slice::from_ref(&kept));
    let review = fixture.review(&[&removed, &deselected, &stays]);

    let _ = fixture.presets.remove(&removed).unwrap();

    let run = fixture.take(&review, &[&removed, &stays]).unwrap();
    assert_eq!(roots(&run), [path_of(&kept)]);
    assert!(run.profiles.is_empty());
    assert!(run.bins.is_empty());
    assert_eq!(run.trash_target, None);
    assert_eq!(run.left_out.len(), 3);
}

#[test]
fn a_profile_and_the_bin_taken_out_of_their_preset_are_not_run() {
    let fixture = Fixture::new();
    let profile = fixture.profile("profile");
    fixture.world().bins = Ok(vec![bin("C:", &["1"])]);
    let kept = fixture.file("kept.txt");
    let id = fixture.preset("one", &[profile.clone(), Item::RecycleBin, kept]);
    let review = fixture.review(&[&id]);

    fixture.remove(&id, &[profile, Item::RecycleBin]);

    let run = fixture.take(&review, &[&id]).unwrap();
    assert!(run.profiles.is_empty());
    assert!(run.bins.is_empty());
}

#[test]
fn when_nothing_is_left_there_is_no_run() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let id = fixture.preset("one", std::slice::from_ref(&file));
    let review = fixture.review(&[&id]);
    fixture.remove(&id, &[file]);

    assert_eq!(
        fixture.take(&review, &[&id]).unwrap_err(),
        TakeError::NothingLeft
    );
}

#[test]
fn presets_that_were_opened_again_give_no_run() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[fixture.file("a.txt")]);
    let review = fixture.review(&[&id]);

    fixture
        .presets
        .reset(ResetBy::ForgotPin(ForgotPinConfirmed))
        .unwrap();
    fixture.presets.start_without_pin(NoPinConfirmed).unwrap();

    assert_eq!(
        fixture.take(&review, &[&id]).unwrap_err(),
        TakeError::PresetsNotOpen
    );
}

#[test]
fn a_covered_item_of_a_refused_folder_is_an_item_of_its_own() {
    let fixture = Fixture::new();
    let inner = fixture.file("outer/inner.txt");
    // Saved as a file, so the folder is refused.
    let outer = item(&fixture.root.join("outer"), PathKind::File);
    let id = fixture.preset("one", &[outer, inner.clone()]);

    let review = fixture.review(&[&id]);

    assert_eq!(entry(&review, &inner).status(), Status::Included);
    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(roots(&run), [path_of(&inner)]);
}

#[test]
fn a_covered_item_is_left_alone_when_its_folder_is_taken_out() {
    let fixture = Fixture::new();
    let outer = fixture.folder("outer");
    let inner = fixture.file("outer/inner.txt");
    let kept = fixture.file("kept.txt");
    let id = fixture.preset("one", &[outer.clone(), inner.clone(), kept.clone()]);
    let review = fixture.review(&[&id]);

    fixture.remove(&id, std::slice::from_ref(&outer));

    let run = fixture.take(&review, &[&id]).unwrap();
    assert_eq!(roots(&run), [path_of(&kept)]);
    assert_eq!(
        left(&run),
        [
            (&outer, LeftOutReason::Removed),
            (&inner, LeftOutReason::OuterRemoved)
        ]
    );
}

#[test]
fn the_stricter_protection_of_review_and_now_applies() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[fixture.file("a.txt")]);
    let protect = |on| {
        let mut settings = fixture.settings();
        match on {
            true => settings.enable_protection().unwrap(),
            false => settings.disable_protection(ProtectionOffConfirmed).unwrap(),
        }
    };

    for (reviewed, now, run_with) in [
        (true, false, true),
        (false, true, true),
        (false, false, false),
    ] {
        protect(reviewed);
        let review = fixture.review(&[&id]);
        assert_eq!(review.protect_system_files(), reviewed);
        protect(now);
        let run = fixture.take(&review, &[&id]).unwrap();
        assert_eq!(run.protection.protect_system_files, run_with);
    }
}

struct Quiet;

impl ProgressReporter for Quiet {
    fn on_file_start(&self, _: &Path, _: u64) {}
    fn on_pass_start(&self, _: u32, _: u32) {}
    fn on_progress(&self, _: u64, _: u64) {}
    fn on_pass_complete(&self, _: u32, _: u32) {}
    fn on_file_complete(&self, _: &Path, _: &ShredResult, _: u32) {}
    fn on_error(&self, _: &Path, _: &ShredError) {}
    fn on_warning(&self, _: &Path, _: &str) {}
}

#[cfg(windows)]
fn link_folder(target: &Path, link: &Path) {
    // A junction needs no privilege, unlike a symbolic link.
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
fn link_folder(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// The engine's own checks decide at execution; this shows that they do for a
/// run made here.
#[test]
fn an_item_that_changed_its_kind_since_the_review_is_refused_not_deleted() {
    let fixture = Fixture::new();
    let to_folder = fixture.file("to-folder");
    let to_link = fixture.folder("to-link");
    let kept = fixture.file("elsewhere/kept.txt");
    let id = fixture.preset("one", &[to_folder.clone(), to_link.clone()]);
    let review = fixture.review(&[&id]);
    let run = fixture.take(&review, &[&id]).unwrap();

    fs::remove_file(path_of(&to_folder)).unwrap();
    let inside = fixture.file("to-folder/new.txt");
    fs::remove_dir(path_of(&to_link)).unwrap();
    link_folder(
        &fixture.root.join("elsewhere"),
        Path::new(path_of(&to_link)),
    );

    let result = knockknock_engine::shredder::execute_roots_core(
        run.roots,
        run.policy,
        &run.protection,
        Arc::new(Quiet),
        &CancellationToken::new(),
        &JournalStore::at(fixture.root.join("journal")),
    );

    assert_eq!(result.roots.len(), 2);
    for root in &result.roots {
        assert_eq!(root.status, RootStatus::Failed, "{:?}", root);
        assert!(!root.root_removed);
    }
    assert_eq!(fs::read(path_of(&inside)).unwrap(), b"content");
    assert_eq!(fs::read(path_of(&kept)).unwrap(), b"content");
}

#[test]
fn the_clipboard_of_two_presets_is_reviewed_once_and_needs_nothing_else() {
    let fixture = Fixture::new();
    let first = fixture.preset("first", &[Item::Clipboard]);
    let second = fixture.preset("second", &[Item::Clipboard]);

    let review = fixture.review(&[&first, &second]);

    assert!(review.counts().clipboard);
    assert_eq!(review.items().len(), 1);
    assert_eq!(review.blocker(), None);
    // Nothing about drives, overwriting or older copies applies to it.
    assert!(!review.free_space_cleanup_offered());
    assert!(!review.restart_to_finish());
    assert!(!review.shadow_copies_possible());
    assert!(!review.legacy_replaced());
    let run = fixture.take(&review, &[&first, &second]).unwrap();
    assert!(run.clipboard);
    assert!(run.roots.roots.is_empty() && run.profiles.is_empty() && run.bins.is_empty());
}

#[test]
fn a_clipboard_taken_out_after_the_review_is_left_alone() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let id = fixture.preset("one", &[file.clone(), Item::Clipboard]);
    let review = fixture.review(&[&id]);

    fixture.remove(&id, &[Item::Clipboard]);

    let run = fixture.take(&review, &[&id]).unwrap();
    assert!(!run.clipboard);
    assert_eq!(left(&run), [(&Item::Clipboard, LeftOutReason::Removed)]);
}

#[test]
fn nothing_is_left_when_the_only_clipboard_was_taken_out() {
    let fixture = Fixture::new();
    let id = fixture.preset("one", &[Item::Clipboard]);
    let review = fixture.review(&[&id]);

    fixture.remove(&id, &[Item::Clipboard]);

    assert_eq!(
        fixture.take(&review, &[&id]).unwrap_err(),
        TakeError::NothingLeft
    );
}
