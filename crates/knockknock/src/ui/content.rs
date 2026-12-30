//! What an expanded row holds: the entries of a folder, the files of a browser
//! profile that deletion takes, or the entries of the Trash. Everything is read
//! off the interface thread, and Trash names only for the rows on screen.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::{div, prelude::*, px, svg, Context, FontWeight, IntoElement, SharedString};

use super::app::Shredder;
use super::format;
use super::list::{column, icon_path, row_shell, Row};
use super::model::{reason_text, Kind};
use super::theme;
use crate::core::computer::{profile_contents, ProfileFile};
use crate::core::scan::{
    children, EntryKind, EntryName, FailureReason, ListedBin, ListedEntry, Listing,
};
use crate::core::vault::Item;

pub enum Content {
    Folder(Arc<Listing>),
    Profile(Arc<Vec<ProfileFile>>),
    Bins(Arc<Vec<ListedBin>>),
    /// It cannot be read, which is not the same as empty.
    Failed(FailureReason),
}

pub type Listings = HashMap<usize, Content>;

/// The names of Trash entries by row, `None` while one is being read.
pub type Names = HashMap<(usize, usize), Option<SharedString>>;

/// The entry `k` of the bins, counted through all drives.
fn bin_entry(bins: &[ListedBin], mut k: usize) -> Option<&ListedEntry> {
    for bin in bins {
        match bin.entries.get(k) {
            Some(entry) => return Some(entry),
            None => k -= bin.entries.len(),
        }
    }
    None
}

impl Content {
    fn len(&self) -> usize {
        match self {
            Self::Folder(listing) => listing.children.len(),
            Self::Profile(files) => files.len(),
            Self::Bins(bins) => bins.iter().map(|bin| bin.entries.len()).sum(),
            Self::Failed(_) => 0,
        }
    }

    /// The line after the entries: what cannot be shown, or that there is
    /// nothing.
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Failed(reason) => {
                return Some(format!("Can't show the content: {}", reason_text(*reason)));
            }
            Self::Folder(listing) if listing.unreadable > 0 => {
                return Some(format!("{} unreadable", listing.unreadable));
            }
            Self::Bins(bins) => {
                let closed: Vec<&str> = bins
                    .iter()
                    .filter(|bin| bin.error.is_some())
                    .map(|bin| bin.drive.as_str())
                    .collect();
                if !closed.is_empty() {
                    return Some(format!("Can't read {}", closed.join(", ")));
                }
            }
            Self::Folder(_) | Self::Profile(_) => {}
        }
        (self.len() == 0).then(|| "Empty".to_owned())
    }

    /// The rows below the row of item `i`.
    pub fn rows(&self, i: usize, into: &mut Vec<Row>) {
        into.extend((0..self.len()).map(|k| Row::Child(i, k)));
        if self.note().is_some() {
            into.push(Row::Unread(i));
        }
    }
}

impl Shredder {
    /// Shows or hides what a counted item holds.
    pub(super) fn toggle_content(&mut self, i: usize, cx: &mut Context<Self>) {
        self.follow_deletion = false;
        if self.filter.expanded.remove(&i) {
            self.rebuild_rows(cx);
            return;
        }
        self.filter.expanded.insert(i);
        self.rebuild_rows(cx);
        let entry = self.selection.entry(i);
        if let Some(bins) = entry.bins.clone() {
            self.listings.insert(i, Content::Bins(bins));
            self.rebuild_rows(cx);
            return;
        }
        let generation = self.generation;
        let reading = match &self.presets[entry.preset].items[entry.item] {
            Item::Path { path, .. } => {
                let Some(folders) = entry.folders.clone() else {
                    return;
                };
                let path = PathBuf::from(path);
                cx.background_spawn(async move {
                    match children(&path, &folders) {
                        Ok(listing) => Content::Folder(Arc::new(listing)),
                        Err(reason) => Content::Failed(reason),
                    }
                })
            }
            Item::BrowserProfile { profile_path, .. } => {
                let Some(session) = &self.session else {
                    return;
                };
                let (dir, path) = (session.dir.clone(), PathBuf::from(profile_path));
                cx.background_spawn(async move {
                    match profile_contents(&dir, &path) {
                        Ok(files) => Content::Profile(Arc::new(files)),
                        Err(reason) => Content::Failed(reason),
                    }
                })
            }
            Item::RecycleBin | Item::Clipboard => return,
        };
        cx.spawn(async move |this, cx| {
            let content = reading.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.listings.insert(i, content);
                    this.rebuild_rows(cx);
                }
            })
        })
        .detach();
    }

    /// Drops everything read for expanded rows, when the rows stand for other
    /// items.
    pub(super) fn forget_content(&mut self) {
        self.filter.expanded.clear();
        self.listings.clear();
        self.names.clear();
        self.found.clear();
        self.generation += 1;
    }

    /// Reads the names of those Trash rows that are about to be drawn: each name
    /// is a file of its own.
    pub(super) fn read_names(&mut self, rows: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let mut wanted = Vec::new();
        for row in self.rows.get(rows).unwrap_or_default() {
            let &Row::Child(i, k) = row else {
                continue;
            };
            let Some(Content::Bins(bins)) = self.listings.get(&i) else {
                continue;
            };
            if self.names.contains_key(&(i, k)) {
                continue;
            }
            if let Some(entry) = bin_entry(bins, k) {
                wanted.push(((i, k), entry.clone()));
            }
        }
        if wanted.is_empty() {
            return;
        }
        for (at, _) in &wanted {
            self.names.insert(*at, None);
        }
        let generation = self.generation;
        let reading = cx.background_spawn(async move {
            wanted
                .into_iter()
                .map(|(at, entry)| {
                    let name = match entry.name() {
                        EntryName::Original(name) | EntryName::InBin(name) => {
                            SharedString::from(name.to_string_lossy().into_owned())
                        }
                    };
                    (at, name)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let read = reading.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    for (at, name) in read {
                        this.names.insert(at, Some(name));
                    }
                    cx.notify();
                }
            })
        })
        .detach();
    }

    pub(super) fn render_child(&self, i: usize, k: usize) -> impl IntoElement {
        let (mut folder, mut name, mut note) = (false, SharedString::default(), "");
        let (mut count, mut bytes) = (String::new(), None);
        match self.listings.get(&i) {
            Some(Content::Folder(listing)) => {
                if let Some(child) = listing.children.get(k) {
                    folder = child.kind == EntryKind::Folder;
                    name = child.name.to_string_lossy().into_owned().into();
                    if let Some(tally) = child.tally {
                        if folder {
                            count = format::files(tally.files);
                        }
                        bytes = Some(tally.bytes);
                    }
                    // A link is deleted itself; what it points to is not.
                    note = match child.kind {
                        EntryKind::Link => "A link",
                        EntryKind::Other => "Special file",
                        EntryKind::File | EntryKind::Folder => "",
                    };
                }
            }
            Some(Content::Profile(files)) => {
                if let Some(file) = files.get(k) {
                    name = file.name.clone().into();
                    bytes = Some(file.bytes);
                }
            }
            Some(Content::Bins(bins)) => {
                if let Some(entry) = bin_entry(bins, k) {
                    folder = entry.folder;
                    name = self
                        .names
                        .get(&(i, k))
                        .cloned()
                        .flatten()
                        .unwrap_or_else(|| "…".into());
                    bytes = Some(entry.bytes);
                    if entry.unreadable > 0 {
                        note = "Partly unreadable";
                    }
                }
            }
            Some(Content::Failed(_)) | None => {}
        }
        entry_row(folder, name, SharedString::default(), note, count, bytes)
    }

    pub(super) fn render_unread(&self, i: usize) -> impl IntoElement {
        let text = self
            .listings
            .get(&i)
            .and_then(Content::note)
            .unwrap_or_default();
        row_shell(26.)
            .text_size(px(14.))
            .text_color(theme::MUTED)
            .child(div().flex_none().w(px(18.)))
            .child(text)
    }
}

/// A row for something inside an item. `place` is the folder it is in, where
/// that is not plain from the row above.
pub(super) fn entry_row(
    folder: bool,
    name: SharedString,
    place: SharedString,
    note: &'static str,
    count: String,
    bytes: Option<u64>,
) -> impl IntoElement {
    row_shell(26.)
        .child(div().flex_none().w(px(18.)))
        .child(
            svg()
                .flex_none()
                .size(px(19.))
                .path(icon_path(if folder { Kind::Folder } else { Kind::File }))
                .text_color(theme::SOFT),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(theme::MUTED)
                        .child(place),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::SOFT)
                .child(note),
        )
        .child(column(88., count))
        .child(column(70., bytes.map(format::size).unwrap_or_default()))
        .child(div().flex_none().w(px(21.)))
}
