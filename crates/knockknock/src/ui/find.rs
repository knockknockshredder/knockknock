//! What Find finds inside the folders of the list. The folders are read off the
//! interface thread, and only while something is being searched for.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::{Context, IntoElement, SharedString, Task};

use super::app::Shredder;
use super::content::entry_row;
use super::format;
use crate::core::scan::{find, CancellationToken, EntryKind, Match};
use crate::core::vault::Item;

/// What was found, by the number of the item it is in.
pub type FoundByItem = HashMap<usize, Vec<Match>>;

#[derive(Default)]
pub struct Found {
    pub by_item: FoundByItem,
    search: Option<(CancellationToken, Task<()>)>,
}

impl Found {
    pub fn searching(&self) -> bool {
        self.search.is_some()
    }

    pub fn clear(&mut self) {
        if let Some((cancel, _)) = self.search.take() {
            cancel.cancel();
        }
        self.by_item.clear();
    }
}

impl Shredder {
    /// Searches the counted folders for what is in Find, in place of the search
    /// before.
    pub(super) fn find_inside(&mut self, cx: &mut Context<Self>) {
        self.found.clear();
        let query = self.filter.query.clone();
        if query.is_empty() {
            return;
        }
        let folders: Vec<_> = self
            .selection
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                let Item::Path { path, .. } = &self.presets[entry.preset].items[entry.item] else {
                    return None;
                };
                Some((i, PathBuf::from(path), entry.folders.clone()?))
            })
            .collect();
        if folders.is_empty() {
            return;
        }
        let cancel = CancellationToken::default();
        let token = cancel.clone();
        let search = cx.spawn(async move |this, cx| {
            for (i, path, known) in folders {
                let (query, token) = (query.clone(), token.clone());
                let reading = cx
                    .background_executor()
                    .spawn(async move { find(&path, &known, &query, &token) });
                let Some(matches) = reading.await else {
                    return;
                };
                if matches.is_empty() {
                    continue;
                }
                let shown = this.update(cx, |this, cx| {
                    this.found.by_item.insert(i, matches);
                    this.rebuild_rows(cx);
                });
                if shown.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.found.search = None;
                cx.notify();
            })
            .ok();
        });
        self.found.search = Some((cancel, search));
    }

    pub(super) fn render_found(&self, i: usize, k: usize) -> impl IntoElement {
        let found = self.found.by_item.get(&i).and_then(|found| found.get(k));
        let (mut folder, mut name, mut place) = (false, SharedString::default(), String::new());
        let (mut count, mut bytes) = (String::new(), None);
        if let Some(found) = found {
            folder = found.kind == EntryKind::Folder;
            name = found.name.to_string_lossy().into_owned().into();
            place = found.place.to_string_lossy().into_owned();
            if let Some(tally) = found.tally {
                if folder {
                    count = format::files(tally.files);
                }
                bytes = Some(tally.bytes);
            }
        }
        entry_row(folder, name, place.into(), "", count, bytes)
    }
}
