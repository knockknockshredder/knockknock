//! Counting each thing once across the selected presets. A file is looked at
//! only when two spellings differ in case, and never changed.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use knockknock_engine::browser::paths::is_link_metadata;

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
    Clipboard,
}

fn key(item: &Item) -> Key {
    match item {
        Item::Path { path, .. } => Key::Path(folded_path_key(Path::new(path))),
        Item::BrowserProfile { profile_path, .. } => {
            Key::Profile(folded_path_key(Path::new(profile_path)))
        }
        Item::RecycleBin => Key::Trash,
        Item::Clipboard => Key::Clipboard,
    }
}

fn path(item: &Item) -> &Path {
    match item {
        Item::Path { path, .. } => Path::new(path),
        Item::BrowserProfile { profile_path, .. } => Path::new(profile_path),
        Item::RecycleBin | Item::Clipboard => Path::new(""),
    }
}

/// Whether two spellings that differ at most in case name one entry. A folder
/// can tell `A` from `a`, so only the disk can say: it gives back the stored
/// name of every part. What cannot be read counts as two entries, and so does a
/// link, which would answer for where it leads.
fn one_entry(a: &Path, b: &Path) -> bool {
    let stored = |path: &Path| {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        (!is_link_metadata(&metadata))
            .then(|| std::fs::canonicalize(path).ok())
            .flatten()
    };
    stored(a).is_some_and(|a| stored(b) == Some(a))
}

/// The places of one folded name, one for each entry it stands for.
type Named<'a> = Vec<(&'a Path, Place)>;

fn find(named: &Named, path: &Path) -> Option<Place> {
    named
        .iter()
        .find(|(other, _)| *other == path)
        .or_else(|| named.iter().find(|(other, _)| one_entry(other, path)))
        .map(|&(_, place)| place)
}

fn note<'a>(named: &mut Named<'a>, path: &'a Path, place: Place) {
    if find(named, path).is_none() {
        named.push((path, place));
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
/// Paths compare by components. On Windows, spellings that differ only in ASCII
/// case are one only if the disk shows them to be.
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

    let mut same: HashMap<&Key, Named> = HashMap::new();
    let mut folders: HashMap<&[OsString], Named> = HashMap::new();
    for (place, item, key, usable) in &entries {
        if !usable {
            continue;
        }
        note(same.entry(key).or_default(), path(item), *place);
        if let (Key::Path(parts), true) = (key, holds_others(item)) {
            note(folders.entry(parts).or_default(), path(item), *place);
        }
    }

    let mut shares: Vec<Vec<Share>> = presets
        .iter()
        .map(|items| Vec::with_capacity(items.len()))
        .collect();
    for (place, item, key, _) in &entries {
        let outer = match key {
            Key::Path(parts) | Key::Profile(parts) => (1..parts.len()).find_map(|length| {
                let named = folders.get(&parts[..length])?;
                let above: PathBuf = path(item).components().take(length).collect();
                find(named, &above)
            }),
            Key::Trash | Key::Clipboard => None,
        };
        let share = match (
            outer,
            same.get(key).and_then(|named| find(named, path(item))),
        ) {
            (Some(outer), _) => Share::Inside(outer),
            (None, Some(first)) if first != *place => Share::SameAs(first),
            _ => Share::Counts,
        };
        shares[place.preset].push(share);
    }
    shares
}
