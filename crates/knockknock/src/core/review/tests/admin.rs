//! What needs administrator rights is counted for one review and leaves with it.

use knockknock_engine::elevated::{identify, HelperItem};

use super::*;
use crate::core::scan::{AdminFiles, AdminItem, CancellationToken, Places};

/// Says that these paths, each of the item before it, need the rights.
fn needs(fixture: &Fixture, found: &[(&Item, &Path)]) {
    let items = found.iter().map(|(item, path)| AdminItem {
        item: (*item).clone(),
        paths: vec![path.to_path_buf()],
    });
    fixture.world().admin = AdminFiles {
        items: items.collect(),
    };
}

fn counted(fixture: &Fixture, review: &Review) -> Counted {
    let places = Places::system(&DataDir::new(fixture.root.join("data"))).unwrap();
    fixture
        .reviews
        .count(review, &places, &CancellationToken::new())
        .unwrap()
}

/// What the run of this review would give the helper.
fn taken(fixture: &Fixture, review: &Review, id: &PresetId) -> Vec<HelperItem> {
    fixture.take(review, &[id]).unwrap().admin
}

fn path_item(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[test]
fn the_run_gets_the_counted_entries_with_the_identity_they_had() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let folder = fixture.folder("folder");
    let inner = path_item(Path::new(path_of(&folder))).join("inner.txt");
    fs::write(&inner, b"content").unwrap();
    let id = fixture.preset("list", &[file.clone(), folder.clone()]);
    needs(
        &fixture,
        &[(&file, Path::new(path_of(&file))), (&folder, &inner)],
    );
    let review = fixture.review(&[&id]);

    let counted = counted(&fixture, &review);

    assert_eq!(counted.covered, 2);
    assert_eq!(counted.admin, fixture.world().admin);
    assert_eq!(counted.items.len(), 2);
    let (_, reviewed) = identify(&inner).unwrap();
    // Another file of the same name, made while the first one still exists.
    fs::write(inner.with_extension("new"), b"replaced").unwrap();
    fs::rename(inner.with_extension("new"), &inner).unwrap();
    let taken = taken(&fixture, &review, &id);
    let target = |item: &Item| entry(&review, item).target_id().to_string();
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].target_id, target(&file));
    assert_eq!(taken[1].target_id, target(&folder));
    assert_eq!(taken[1].path, inner);
    assert_eq!(taken[1].identity, reviewed);
    assert_ne!(identify(&inner).unwrap().1, reviewed);
}

#[test]
fn what_the_helper_must_not_take_stays_counted_and_is_not_covered() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let profile = fixture.profile("chrome/Default");
    // In the data folder, which stays.
    let kept = fixture.file("data/kept.txt");
    let folder = fixture.folder("folder");
    let link = PathBuf::from(path_of(&folder)).join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(path_of(&file), &link).unwrap();
    #[cfg(windows)]
    junction(&link, &fixture.root.join("target"));
    let id = fixture.preset(
        "list",
        &[file.clone(), profile.clone(), kept.clone(), folder.clone()],
    );
    let history = PathBuf::from(path_of(&profile)).join("History");
    let gone = PathBuf::from(path_of(&folder)).join("gone.txt");
    needs(
        &fixture,
        &[
            (&file, Path::new(path_of(&file))),
            (&profile, &history),
            (&kept, Path::new(path_of(&kept))),
            (&folder, &link),
            (&folder, &gone),
        ],
    );
    let review = fixture.review(&[&id]);

    let counted = counted(&fixture, &review);

    assert_eq!(counted.covered, 1);
    let paths: Vec<PathBuf> = taken(&fixture, &review, &id)
        .into_iter()
        .map(|item| item.path)
        .collect();
    assert_eq!(paths, [PathBuf::from(path_of(&file))]);
}

#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

#[test]
fn a_newer_review_never_gets_an_old_list() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let id = fixture.preset("list", std::slice::from_ref(&file));
    needs(&fixture, &[(&file, Path::new(path_of(&file)))]);

    // Counted, then replaced by a review that was not counted.
    let old = fixture.review(&[&id]);
    counted(&fixture, &old);
    let new = fixture.review(&[&id]);
    assert!(taken(&fixture, &new, &id).is_empty());

    // A count that arrives late, for a review that was replaced.
    let old = fixture.review(&[&id]);
    let new = fixture.review(&[&id]);
    let late = counted(&fixture, &old);
    assert_eq!(late.covered, 0);
    assert!(taken(&fixture, &new, &id).is_empty());

    // Counted, then discarded: the review is gone and so is its list.
    let dropped = fixture.review(&[&id]);
    counted(&fixture, &dropped);
    fixture.reviews.discard();
    let new = fixture.review(&[&id]);
    assert!(taken(&fixture, &new, &id).is_empty());
}

#[test]
fn nothing_is_covered_where_the_helper_cannot_be_started() {
    let fixture = Fixture::new();
    let file = fixture.file("a.txt");
    let id = fixture.preset("list", std::slice::from_ref(&file));
    needs(&fixture, &[(&file, Path::new(path_of(&file)))]);
    fixture.world().no_helper = true;
    let review = fixture.review(&[&id]);

    let counted = counted(&fixture, &review);

    assert_eq!(counted.covered, 0);
    assert_eq!(counted.admin, fixture.world().admin);
    assert!(taken(&fixture, &review, &id).is_empty());
}
