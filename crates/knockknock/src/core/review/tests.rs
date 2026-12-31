//! Every test has folders of its own and stand-ins for the Trash, the browser
//! profiles and the drives. The engine's own review and deletion are real.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use knockknock_engine::shredder::review::{review_deletion, ReviewRequest};

use super::*;
use crate::core::pin::NoPinConfirmed;
use crate::core::scan::{AdminFiles, ListedBin, ListedEntry, TrashReport};
use crate::core::settings::{ProtectionOffConfirmed, SettingsStore};
use crate::core::test_dir::temp_dir;
use crate::core::vault::PathKind;

mod admin;
mod freeze;
mod retry;
mod take;

/// What the stand-ins answer, and what the engine was asked.
struct World {
    bins: Result<Vec<TrashBin>, TrashReason>,
    profiles: Vec<PathBuf>,
    /// Paths containing this are on a solid-state drive.
    solid: Option<String>,
    asked: Vec<ReviewRequest>,
    /// What the permission check finds.
    admin: AdminFiles,
    /// No way to start the administrator helper.
    no_helper: bool,
}

impl Default for World {
    fn default() -> Self {
        Self {
            bins: Ok(Vec::new()),
            profiles: Vec::new(),
            solid: None,
            asked: Vec::new(),
            admin: AdminFiles::default(),
            no_helper: false,
        }
    }
}

struct Fixture {
    /// Removed with everything in it when the test ends.
    _temp: tempfile::TempDir,
    root: PathBuf,
    presets: PresetStore,
    reviews: Reviews,
    world: Arc<Mutex<World>>,
}

impl Fixture {
    fn new() -> Self {
        let temp = temp_dir();
        // Deletion refuses links above an item; macOS keeps temporary files
        // behind one.
        #[cfg(unix)]
        let root = temp.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = temp.path().to_path_buf();
        let dir = DataDir::new(root.join("data"));
        let presets = PresetStore::new(dir.clone());
        presets.start_without_pin(NoPinConfirmed).unwrap();
        let world = Arc::new(Mutex::new(World::default()));
        let reviews = Reviews::with(dir, presets.clone(), stand_ins(&world));
        Self {
            _temp: temp,
            root,
            presets,
            reviews,
            world,
        }
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    fn settings(&self) -> SettingsStore {
        SettingsStore::load(DataDir::new(self.root.join("data")))
    }

    fn file(&self, name: &str) -> Item {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"content").unwrap();
        item(&path, PathKind::File)
    }

    fn folder(&self, name: &str) -> Item {
        let path = self.root.join(name);
        fs::create_dir_all(&path).unwrap();
        item(&path, PathKind::Directory)
    }

    fn missing(&self, name: &str) -> Item {
        item(&self.root.join(name), PathKind::File)
    }

    fn profile(&self, name: &str) -> Item {
        let path = self.root.join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("History"), b"visited").unwrap();
        self.world().profiles.push(path.clone());
        Item::BrowserProfile {
            browser_id: "chrome".to_string(),
            profile_path: path.to_str().unwrap().to_string(),
        }
    }

    fn preset(&self, name: &str, items: &[Item]) -> PresetId {
        let (id, _) = self.presets.create(name).unwrap();
        self.add(&id, items);
        id
    }

    fn add(&self, id: &PresetId, items: &[Item]) {
        let _ = self.presets.add(id, items.to_vec()).unwrap();
    }

    fn remove(&self, id: &PresetId, items: &[Item]) {
        let _ = self.presets.remove_items(id, items).unwrap();
    }

    fn review(&self, ids: &[&PresetId]) -> Review {
        self.try_review(ids).unwrap()
    }

    fn try_review(&self, ids: &[&PresetId]) -> Result<Review, ReviewError> {
        let ids = ids.iter().map(|&id| id.clone()).collect();
        self.reviews.request(Source::Presets(ids)).run()
    }

    fn take(&self, review: &Review, selected: &[&PresetId]) -> Result<Run, TakeError> {
        let selected: Vec<PresetId> = selected.iter().map(|&id| id.clone()).collect();
        self.reviews.take(review.id(), &selected)
    }
}

fn stand_ins(world: &Arc<Mutex<World>>) -> Surroundings {
    let (trash, profiles, magnetic, asked) =
        (world.clone(), world.clone(), world.clone(), world.clone());
    let listed = world.clone();
    let (admin, helper) = (world.clone(), world.clone());
    Surroundings {
        trash: Box::new(move || {
            let bins = trash.lock().unwrap().bins.clone()?;
            Ok(TrashReport { bins })
        }),
        listed: Box::new(move || {
            let bins = listed.lock().unwrap().bins.clone()?;
            Ok(bins
                .into_iter()
                .map(|bin| ListedBin {
                    drive: bin.drive,
                    error: bin.error,
                    entries: bin.items.iter().map(|id| listed_entry(id)).collect(),
                })
                .collect())
        }),
        profiles: Box::new(move |_| profiles.lock().unwrap().profiles.clone()),
        magnetic: Box::new(move |path| {
            let solid = magnetic.lock().unwrap().solid.clone();
            solid.is_none_or(|part| !path.to_string_lossy().contains(&part))
        }),
        review: Box::new(move |request, protection| {
            asked.lock().unwrap().asked.push(request.clone());
            // The engine would list the real bins to find the selected entries.
            let request = ReviewRequest {
                bins: Vec::new(),
                ..request.clone()
            };
            review_deletion(&request, protection)
        }),
        data: Box::new(|_| Vec::new()),
        running: Box::new(|_, _| false),
        admin: Box::new(move |_, _, _| Some(admin.lock().unwrap().admin.clone())),
        helper: Box::new(move || !helper.lock().unwrap().no_helper),
    }
}

/// An entry of one byte, as `bin` counts them.
fn listed_entry(id: &str) -> ListedEntry {
    ListedEntry {
        id: id.to_string(),
        stored: id.into(),
        record: None,
        folder: false,
        bytes: 1,
        unreadable: 0,
    }
}

fn item(path: &Path, kind: PathKind) -> Item {
    Item::Path {
        path: path.to_str().unwrap().to_string(),
        kind,
    }
}

fn path_of(item: &Item) -> &str {
    match item {
        Item::Path { path, .. } => path,
        Item::BrowserProfile { profile_path, .. } => profile_path,
        Item::RecycleBin | Item::Clipboard => "",
    }
}

fn bin(drive: &str, items: &[&str]) -> TrashBin {
    TrashBin {
        drive: drive.to_string(),
        error: None,
        items: items.iter().map(|id| id.to_string()).collect(),
        bytes: items.len() as u64,
    }
}

fn entry<'a>(review: &'a Review, item: &Item) -> &'a ReviewItem {
    review
        .items()
        .iter()
        .find(|entry| entry.item() == item)
        .expect("no such item in the review")
}

fn roots(run: &Run) -> Vec<&str> {
    run.roots
        .roots
        .iter()
        .map(|root| root.path.as_str())
        .collect()
}

/// Prints how long the review of items chosen one by one takes.
#[test]
#[ignore = "a measurement, not a check"]
fn many_items_in_one_review() {
    const FILES: usize = 8_000;
    let fixture = Fixture::new();
    let items: Vec<Item> = (0..FILES)
        .map(|number| fixture.file(&format!("files/{number:06}")))
        .collect();
    let id = fixture.preset("many", &items);

    let start = std::time::Instant::now();
    let review = fixture.review(&[&id]);
    let reviewed = start.elapsed();

    assert_eq!(review.items().len(), FILES);
    eprintln!("{FILES} items: reviewed in {reviewed:?}");
}
