//! Counting each thing once across the selected presets. Nothing here touches a
//! file.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;

use knockknock_engine::shredder::root_execution::folded_path_key;

use crate::core::vault::{Item, PathKind};

/// An item of the selected presets, by position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub preset: usize,
    pub item: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Share {
    Counts,
    /// The same thing is counted at this place.
    SameAs(Place),
    /// Counted as part of the folder at this place.
    Inside(Place),
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Path(Vec<OsString>),
    /// Only some of a profile is deleted, so it is not the same thing as its
    /// folder.
    Profile(Vec<OsString>),
    Trash,
}

fn key(item: &Item) -> Key {
    match item {
        Item::Path { path, .. } => Key::Path(folded_path_key(Path::new(path))),
        Item::BrowserProfile { profile_path, .. } => {
            Key::Profile(folded_path_key(Path::new(profile_path)))
        }
        Item::RecycleBin => Key::Trash,
    }
}

fn holds_others(item: &Item) -> bool {
    matches!(
        item,
        Item::Path {
            kind: PathKind::Directory | PathKind::UnknownLegacy,
            ..
        }
    )
}

/// For each item of each preset, given in preset order, whether it counts.
/// A file chosen inside a profile counts on its own, as in the review.
///
/// Of several places naming one thing, the first counts: the earliest preset,
/// and in it the earliest item. An item inside a counted folder is part of the
/// outermost one, wherever that is listed. `usable` is false for an item whose
/// scan refused it or found nothing: it takes no other item's count.
///
/// Paths compare as the engine orders nested targets: by components, ignoring
/// ASCII case on Windows.
pub fn overlap(presets: &[&[Item]], usable: impl Fn(Place) -> bool) -> Vec<Vec<Share>> {
    let entries: Vec<(Place, &Item, Key, bool)> = presets
        .iter()
        .enumerate()
        .flat_map(|(preset, items)| {
            items
                .iter()
                .enumerate()
                .map(move |(item, value)| (Place { preset, item }, value))
        })
        .map(|(place, item)| (place, item, key(item), usable(place)))
        .collect();

    let mut same: HashMap<&Key, Place> = HashMap::new();
    let mut folders: HashMap<&[OsString], Place> = HashMap::new();
    for (place, item, key, usable) in &entries {
        if !usable {
            continue;
        }
        same.entry(key).or_insert(*place);
        if let (Key::Path(parts), true) = (key, holds_others(item)) {
            folders.entry(parts).or_insert(*place);
        }
    }

    let mut shares: Vec<Vec<Share>> = presets
        .iter()
        .map(|items| Vec::with_capacity(items.len()))
        .collect();
    for (place, _, key, _) in &entries {
        let outer = match key {
            Key::Path(parts) | Key::Profile(parts) => {
                (1..parts.len()).find_map(|length| folders.get(&parts[..length]).copied())
            }
            Key::Trash => None,
        };
        let share = match (outer, same.get(key)) {
            (Some(outer), _) => Share::Inside(outer),
            (None, Some(&first)) if first != *place => Share::SameAs(first),
            _ => Share::Counts,
        };
        shares[place.preset].push(share);
    }
    shares
}
