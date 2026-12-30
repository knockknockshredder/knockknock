//! Reading what is selected now and freezing it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use knockknock_engine::browser::paths::browser_by_id;
use knockknock_engine::shredder::policy::ProtectedLocations;
use knockknock_engine::shredder::review::{
    BrowserToClose, DeletionReview, ForecastItem, ReviewBrowser, ReviewRequest,
};
use knockknock_engine::shredder::types::DeletionPolicy;
use knockknock_engine::trash::{item_key, BinSelection};

use super::{Blocker, Excluded, Frozen, ReviewError, ReviewId, ReviewItem, Shared, Source, Status};
use crate::core::browser_data::Browsers;
use crate::core::scan::{
    check_root, overlap, protection_from, EntryKind, FailureReason, ListedBin, Place, Protection,
    Share, TrashBin,
};
use crate::core::settings::stored;
use crate::core::vault::{Item, PathKind, Preset, PresetId};
use crate::core::DeletionMethod;

pub(super) fn build(shared: &Shared, id: ReviewId, source: Source) -> Result<Frozen, ReviewError> {
    let (presets, mark) = shared
        .presets
        .snapshot()
        .ok_or(ReviewError::PresetsNotOpen)?;
    let settings = stored(&shared.dir).map_err(|_| ReviewError::Settings)?;
    let protection = protection_from(ProtectedLocations::detect, settings.protect_system_files)
        .map_err(ReviewError::Protection)?;
    let again = match &source {
        Source::Presets(_) => None,
        Source::Retry(retry) => Some(retry.bins.clone()),
    };
    let selected = selected(presets, source);
    let all = || selected.iter().flat_map(|preset| &preset.items);

    let bins = if !all().any(|item| *item == Item::RecycleBin) {
        Vec::new()
    } else if let Some(again) = again {
        let listed = (shared.surroundings.listed)().map_err(ReviewError::Trash)?;
        report(&only(listed, &again))
    } else {
        (shared.surroundings.trash)()
            .map_err(ReviewError::Trash)?
            .bins
    };
    let selection: Vec<BinSelection> = bins
        .iter()
        .filter(|bin| bin.error.is_none() && !bin.items.is_empty())
        .map(|bin| BinSelection {
            drive: bin.drive.clone(),
            items: bin.items.clone(),
        })
        .collect();

    let mut listed = HashSet::new();
    let targets: Vec<String> = all()
        .filter_map(|item| match item {
            Item::Path { path, .. } => Some(path.clone()),
            _ => None,
        })
        .filter(|path| listed.insert(path.clone()))
        .collect();
    let mut profiles = Vec::new();
    let mut browsers: Vec<ReviewBrowser> = Vec::new();
    for item in all() {
        let Item::BrowserProfile {
            browser_id,
            profile_path,
        } = item
        else {
            continue;
        };
        let refused = refused_profile(shared, browser_id, profile_path, &protection);
        profiles.push((item, refused));
        if refused.is_none() {
            add_profile(&mut browsers, browser_id, profile_path);
        }
    }
    let engine = (shared.surroundings.review)(
        &ReviewRequest {
            targets: targets.clone(),
            browsers,
            bins: selection.clone(),
        },
        &protection,
    );

    let verdicts = Verdicts::new(&engine, &profiles, selection.is_empty());
    let mut items = entries(&selected, &verdicts);
    for (index, entry) in items.iter_mut().enumerate() {
        entry.target_id = index.to_string();
    }
    let mut browsers_to_close = engine.browsers_to_close.clone();
    announce(shared, &mut items, &mut browsers_to_close);

    let mut policy = DeletionPolicy {
        method: settings.overwrite_method,
        write_check: settings.write_check,
    };
    let legacy_replaced = policy.method == DeletionMethod::LegacyThreePass
        && !all_magnetic(shared, &items, &selection);
    if legacy_replaced {
        policy.method = DeletionMethod::Automatic;
    }

    let blocker = if all().next().is_none() {
        Some(Blocker::NothingSelected)
    } else if items.iter().all(|entry| entry.status != Status::Included) {
        Some(Blocker::NothingIncluded)
    } else {
        None
    };

    // Emptying the clipboard frees no space on any drive.
    let on_drive = items
        .iter()
        .any(|entry| entry.status == Status::Included && entry.item != Item::Clipboard);

    // An entry of a bin is refused when the engine will not delete it.
    let trash_refused = engine
        .blocked
        .iter()
        .map(|item| (&item.path, item.reason))
        .chain(
            engine
                .protected
                .iter()
                .map(|item| (&item.path, item.reason)),
        )
        .filter(|(path, _)| {
            !listed.contains(*path) && !verdicts.forecast.contains_key(path.as_str())
        })
        .map(|(path, reason)| (path.clone(), reason))
        .collect();
    let mut seen = HashSet::new();
    let mut read_only = engine.read_only;
    read_only.retain(|path| seen.insert(path.clone()));

    Ok(Frozen {
        id,
        items,
        policy,
        legacy_replaced,
        protect_system_files: protection.protect_system_files,
        bins,
        selection,
        trash_refused,
        read_only,
        browsers_to_close,
        free_space: engine.cleanup.free_space && on_drive,
        restart_to_finish: engine.cleanup.restart_to_finish,
        shadow_copies_possible: engine.shadow_copies_possible,
        blocker,
        mark,
    })
}

/// Name for each item the browsers whose data it takes, and add to those to
/// close the ones that run and that only a file or folder concerns.
fn announce(shared: &Shared, items: &mut [ReviewItem], close: &mut Vec<BrowserToClose>) {
    let data = Browsers::find(&*shared.surroundings.data);
    let mut checked = HashSet::new();
    for entry in items.iter_mut() {
        if entry.status != Status::Included {
            continue;
        }
        match &entry.item {
            Item::Path { path, .. } => {
                for browser in data.concerned_by(Path::new(path)) {
                    entry.browser_data.push(browser.id);
                    let listed = close.iter().any(|known| known.browser_id == browser.id);
                    if !listed
                        && checked.insert(browser.id)
                        && (shared.surroundings.running)(browser.id, &browser.paths)
                    {
                        close.push(BrowserToClose {
                            browser_id: browser.id.to_string(),
                            name: browser.name.to_string(),
                        });
                    }
                }
            }
            Item::BrowserProfile { browser_id, .. } => {
                entry
                    .browser_data
                    .extend(browser_by_id(browser_id).map(|browser| browser.id));
            }
            Item::RecycleBin | Item::Clipboard => {}
        }
    }
}

/// Of a listing, only the entries that were reviewed before and are still
/// there. A newer entry is not one of them.
fn only(mut listed: Vec<ListedBin>, reviewed: &[BinSelection]) -> Vec<ListedBin> {
    listed.retain_mut(|bin| {
        let Some(selection) = reviewed
            .iter()
            .find(|selection| selection.drive == bin.drive)
        else {
            return false;
        };
        let keys: HashSet<String> = selection.items.iter().map(|id| item_key(id)).collect();
        bin.entries
            .retain(|entry| keys.contains(&item_key(&entry.id)));
        true
    });
    listed
}

/// A listing as the engine's report of the bins would give it.
pub(super) fn report(listed: &[ListedBin]) -> Vec<TrashBin> {
    listed
        .iter()
        .map(|bin| {
            let mut items: Vec<String> = bin.entries.iter().map(|entry| entry.id.clone()).collect();
            items.sort();
            TrashBin {
                drive: bin.drive.clone(),
                error: bin.error,
                items,
                bytes: bin
                    .entries
                    .iter()
                    .fold(0, |total, entry| total.saturating_add(entry.bytes)),
            }
        })
        .collect()
}

/// The selected presets with the items the review is about, in the order of the
/// presets.
fn selected(mut presets: Vec<Preset>, source: Source) -> Vec<Preset> {
    match source {
        Source::Presets(ids) => presets.retain(|preset| ids.contains(&preset.id)),
        Source::Retry(retry) => {
            let again: HashSet<(&PresetId, &Item)> = retry
                .items
                .iter()
                .map(|(from, item)| (from, item))
                .collect();
            for preset in &mut presets {
                let id = &preset.id;
                preset.items.retain(|item| again.contains(&(id, item)));
            }
        }
    }
    presets
}

/// The engine asks for the selected profiles by browser.
fn add_profile(browsers: &mut Vec<ReviewBrowser>, browser_id: &str, profile_path: &String) {
    match browsers
        .iter_mut()
        .find(|browser| browser.browser_id == browser_id)
    {
        Some(browser) if browser.profile_paths.contains(profile_path) => {}
        Some(browser) => browser.profile_paths.push(profile_path.clone()),
        None => browsers.push(ReviewBrowser {
            browser_id: browser_id.to_string(),
            profile_paths: vec![profile_path.clone()],
        }),
    }
}

fn refused_profile(
    shared: &Shared,
    browser_id: &str,
    profile_path: &str,
    protection: &Protection,
) -> Option<FailureReason> {
    let path = Path::new(profile_path);
    if !(shared.surroundings.profiles)(browser_id)
        .iter()
        .any(|found| found == path)
    {
        return Some(FailureReason::NotFound);
    }
    match check_root(path, protection) {
        Ok((_, EntryKind::Folder)) => None,
        Ok(_) => Some(FailureReason::KindMismatch),
        Err(reason) => Some(reason),
    }
}

/// What the engine's review and the profile checks say about one item, by path:
/// searching the report once for each item grows with the square of the
/// selection. A path reported twice keeps what was said first.
struct Verdicts<'a> {
    blocked: HashMap<&'a str, FailureReason>,
    forecast: HashMap<&'a str, &'a ForecastItem>,
    protected: HashMap<&'a str, FailureReason>,
    profiles: &'a [(&'a Item, Option<FailureReason>)],
    trash_empty: bool,
}

/// The values of the first entry for each path.
fn by_path<'a, V>(found: impl Iterator<Item = (&'a String, V)>) -> HashMap<&'a str, V> {
    let mut map = HashMap::new();
    for (path, value) in found {
        map.entry(path.as_str()).or_insert(value);
    }
    map
}

impl<'a> Verdicts<'a> {
    fn new(
        engine: &'a DeletionReview,
        profiles: &'a [(&'a Item, Option<FailureReason>)],
        trash_empty: bool,
    ) -> Self {
        Verdicts {
            blocked: by_path(engine.blocked.iter().map(|item| (&item.path, item.reason))),
            forecast: by_path(engine.forecast.iter().map(|item| (&item.path, item))),
            protected: by_path(
                engine
                    .protected
                    .iter()
                    .map(|item| (&item.path, item.reason)),
            ),
            profiles,
            trash_empty,
        }
    }

    /// The item as a run would take it, or why no run takes it.
    fn of(&self, item: &Item) -> Result<Item, Excluded> {
        match item {
            Item::Path { path, kind } => {
                if let Some(reason) = self.blocked.get(path.as_str()) {
                    return Err(Excluded::Refused(*reason));
                }
                // Only what will be deleted has a forecast; a protected
                // location without one stays.
                let Some(forecast) = self.forecast.get(path.as_str()) else {
                    let reason = self.protected(item).unwrap_or(FailureReason::Io);
                    return Err(Excluded::Refused(reason));
                };
                let kind = match (kind, forecast.folder) {
                    (PathKind::File | PathKind::UnknownLegacy, false) => PathKind::File,
                    (PathKind::Directory | PathKind::UnknownLegacy, true) => PathKind::Directory,
                    _ => return Err(Excluded::Refused(FailureReason::KindMismatch)),
                };
                Ok(Item::Path {
                    path: path.clone(),
                    kind,
                })
            }
            Item::BrowserProfile { .. } => self
                .profiles
                .iter()
                .find(|(profile, _)| *profile == item)
                .and_then(|(_, refused)| *refused)
                .map_or_else(|| Ok(item.clone()), |reason| Err(Excluded::Refused(reason))),
            Item::RecycleBin if self.trash_empty => Err(Excluded::TrashEmpty),
            Item::RecycleBin => Ok(Item::RecycleBin),
            Item::Clipboard => Ok(Item::Clipboard),
        }
    }

    fn protected(&self, item: &Item) -> Option<FailureReason> {
        let Item::Path { path, .. } = item else {
            return None;
        };
        self.protected.get(path.as_str()).copied()
    }

    fn entry(&self, preset: &PresetId, item: &Item) -> ReviewItem {
        let (frozen, status) = match self.of(item) {
            Ok(frozen) => (frozen, Status::Included),
            Err(why) => (item.clone(), Status::Excluded(why)),
        };
        let forecast = match item {
            Item::Path { path, .. } if status == Status::Included => self
                .forecast
                .get(path.as_str())
                .and_then(|forecast| forecast.reason),
            _ => None,
        };
        ReviewItem {
            target_id: String::new(),
            item: frozen,
            holders: vec![(preset.clone(), item.clone())],
            covered: Vec::new(),
            status,
            forecast,
            protected: (status == Status::Included)
                .then(|| self.protected(item))
                .flatten(),
            browser_data: Vec::new(),
        }
    }
}

/// Each thing of the selection once, and what an included folder takes along.
fn entries(selected: &[Preset], verdicts: &Verdicts) -> Vec<ReviewItem> {
    // A profile is cleaned of some data only, so it neither takes a selected
    // file along nor stands for a folder of the same path.
    let is_profile = |item: &&Item| matches!(item, Item::BrowserProfile { .. });
    let others: Vec<Vec<Item>> = selected
        .iter()
        .map(|preset| {
            let items = preset.items.iter().filter(|item| !is_profile(item));
            items.cloned().collect()
        })
        .collect();
    let slices: Vec<&[Item]> = others.iter().map(Vec::as_slice).collect();
    let shares = overlap(&slices, |place| {
        verdicts.of(&others[place.preset][place.item]).is_ok()
    });

    let mut entries = Entries::default();
    let mut at: HashMap<(usize, usize), usize> = HashMap::new();
    // What stands for itself first: what shares with it may be listed earlier.
    for (preset, shares) in shares.iter().enumerate() {
        for (item, share) in shares.iter().enumerate() {
            if *share == Share::Counts {
                let index = entries.own(verdicts, &selected[preset].id, &others[preset][item]);
                at.insert((preset, item), index);
            }
        }
    }
    let found = |place: Place| at.get(&(place.preset, place.item)).copied();
    for (preset, shares) in shares.iter().enumerate() {
        let id = &selected[preset].id;
        for (index, share) in shares.iter().enumerate() {
            let item = &others[preset][index];
            let verdict = verdicts.of(item);
            match *share {
                Share::Counts => {}
                Share::SameAs(first) => match found(first) {
                    // Saved as another kind, it does not hold what was reviewed.
                    Some(entry)
                        if verdict
                            .as_ref()
                            .is_ok_and(|item| same_kind(item, &entries.list[entry].item)) =>
                    {
                        entries.hold(entry, id, item);
                    }
                    Some(_) => {}
                    None => {
                        entries.own(verdicts, id, item);
                    }
                },
                Share::Inside(outer) => match found(outer) {
                    // What no run takes by itself is said so, not hidden. A
                    // changed kind stops nothing: the folder takes it along.
                    Some(entry) if goes_along(&verdict) => {
                        entries.list[entry].covered.push((id.clone(), item.clone()));
                    }
                    _ => {
                        entries.own(verdicts, id, item);
                    }
                },
            }
        }
    }
    for preset in selected {
        for item in preset.items.iter().filter(is_profile) {
            entries.own(verdicts, &preset.id, item);
        }
    }
    entries.list
}

/// The entries made so far, and the first one that holds each item.
#[derive(Default)]
struct Entries {
    list: Vec<ReviewItem>,
    held: HashMap<Item, usize>,
}

impl Entries {
    /// The entry of exactly this item, made if there is none. Returns where it
    /// is.
    fn own(&mut self, verdicts: &Verdicts, preset: &PresetId, item: &Item) -> usize {
        match self.held.get(item) {
            Some(&index) => {
                self.hold(index, preset, item);
                index
            }
            None => {
                self.list.push(verdicts.entry(preset, item));
                let index = self.list.len() - 1;
                self.held.insert(item.clone(), index);
                index
            }
        }
    }

    fn hold(&mut self, index: usize, preset: &PresetId, item: &Item) {
        self.list[index]
            .holders
            .push((preset.clone(), item.clone()));
        let first = self.held.entry(item.clone()).or_insert(index);
        *first = index.min(*first);
    }
}

/// Whether deleting a folder deletes this item inside it too.
fn goes_along(verdict: &Result<Item, Excluded>) -> bool {
    matches!(
        verdict,
        Ok(_) | Err(Excluded::Refused(FailureReason::KindMismatch))
    )
}

/// Of two items that name one path.
fn same_kind(a: &Item, b: &Item) -> bool {
    match (a, b) {
        (Item::Path { kind: a, .. }, Item::Path { kind: b, .. }) => a == b,
        _ => a == b,
    }
}

/// Whether every drive a run would write to is known to be magnetic.
fn all_magnetic(shared: &Shared, items: &[ReviewItem], bins: &[BinSelection]) -> bool {
    let magnetic = |path: &str| (shared.surroundings.magnetic)(Path::new(path));
    items
        .iter()
        .filter(|entry| entry.status == Status::Included)
        .all(|entry| match &entry.item {
            Item::Path { path, .. } => magnetic(path),
            Item::BrowserProfile { profile_path, .. } => magnetic(profile_path),
            Item::RecycleBin => bins.iter().all(|bin| magnetic(&bin.drive)),
            // On no drive.
            Item::Clipboard => true,
        })
}
