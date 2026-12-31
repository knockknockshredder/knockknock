//! What of a review needs administrator rights. The count is bound to the
//! review it was made for and leaves with it: an interface asks for the count
//! and shows it, and never names what is to be deleted with the rights.

use std::collections::HashMap;

use knockknock_engine::elevated::{identify, HelperItem, MAX_ITEMS};
use knockknock_engine::shredder::policy::{ProtectedLocations, TargetCheck};

use super::{Review, ReviewItem, Reviews, Status};
use crate::core::scan::{count, AdminFiles, CancellationToken, ItemScan, Places};
use crate::core::vault::Item;

/// What was found out about the items of a review.
#[derive(Debug)]
pub struct Counted {
    /// One for each included item, in the order of the review.
    pub items: Vec<ItemScan>,
    /// What needs administrator rights.
    pub admin: AdminFiles,
    /// How many of `admin` a consent covers. With none there is nothing to ask.
    pub covered: usize,
}

impl Reviews {
    /// Count what the included items of `review` delete, and which of it needs
    /// administrator rights. `None` when cancelled. It reads the disk, so call
    /// it off the interface thread.
    pub fn count(
        &self,
        review: &Review,
        places: &Places,
        cancel: &CancellationToken,
    ) -> Option<Counted> {
        let included: Vec<&ReviewItem> = review
            .items()
            .iter()
            .filter(|entry| entry.status == Status::Included)
            .collect();
        let items: Vec<Item> = included.iter().map(|entry| entry.item.clone()).collect();
        let counted = count(&items, places, cancel)?;
        let admin = (self.0.surroundings.admin)(&items, &counted, cancel)?;
        let covered = if admin.items.is_empty() || !(self.0.surroundings.helper)() {
            Vec::new()
        } else {
            self.covered(&included, &admin, cancel)?
        };
        let count = covered.len();
        let mut latest = self.0.latest();
        // A count that arrives late belongs to no review any more.
        let current = latest
            .ready
            .as_ref()
            .is_some_and(|ready| ready.id == review.id());
        if current {
            latest.admin = covered;
        }
        Some(Counted {
            items: counted,
            admin,
            covered: if current { count } else { 0 },
        })
    }

    /// The entries the helper is given: those of chosen files and folders that
    /// hold no browser data. Links, what is protected and what cannot be told
    /// apart from another item are left to the normal run. `None` when
    /// cancelled.
    fn covered(
        &self,
        included: &[&ReviewItem],
        admin: &AdminFiles,
        cancel: &CancellationToken,
    ) -> Option<Vec<HelperItem>> {
        // What cannot be told to be unprotected is left to the normal run.
        let Ok(mut locations) = ProtectedLocations::detect() else {
            return Some(Vec::new());
        };
        locations.app.push(self.0.dir.path().to_path_buf());
        // The helper always protects the system, whatever is stored here.
        let mut check = TargetCheck::new(&locations, true);
        let of: HashMap<&Item, &&ReviewItem> =
            included.iter().map(|entry| (&entry.item, entry)).collect();
        let mut covered = Vec::new();
        for found in &admin.items {
            let Some(entry) = of.get(&found.item) else {
                continue;
            };
            if !matches!(entry.item, Item::Path { .. }) || !entry.browser_data.is_empty() {
                continue;
            }
            for path in &found.paths {
                if cancel.is_cancelled() {
                    return None;
                }
                // The engine takes no more in one request.
                if covered.len() == MAX_ITEMS {
                    return Some(covered);
                }
                if check.check(path).is_err() {
                    continue;
                }
                if let Ok((kind, identity)) = identify(path) {
                    covered.push(HelperItem {
                        target_id: entry.target_id.clone(),
                        path: path.clone(),
                        kind,
                        identity,
                    });
                }
            }
        }
        Some(covered)
    }
}
