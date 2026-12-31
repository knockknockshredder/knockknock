//! Deleting bin items through the engine. An item's content goes first; its
//! record follows only once the content is gone.

use super::{Bin, BinSelection, Entry, TrashReason};
use crate::shredder::root_execution::types::{
    BatchRootResult, ExecuteRootRequest, FileFailureDto, ReasonCountDto, RootResultDto, RootStatus,
    TargetKind,
};
use crate::shredder::types::{FailureReason, WriteCheckOutcome};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Which run of the engine is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// What the user selected: it reports progress and Stop ends it.
    Content,
    /// Records and name lists of content that is already gone. Stop does not
    /// apply: leaving them would keep the names of deleted items.
    Records,
}

fn refused(id: &str, path: &str, reason: FailureReason, detail: &str) -> RootResultDto {
    RootResultDto {
        target_id: id.to_string(),
        requested_path: path.to_string(),
        kind: TargetKind::UnknownLegacy,
        status: RootStatus::Failed,
        root_removed: false,
        files_overwritten: 0,
        files_may_be_recoverable: 0,
        files_failed: 1,
        files_not_started: 0,
        directories_removed: 0,
        links_removed: 0,
        bytes_overwritten: 0,
        write_check: WriteCheckOutcome::NotRun,
        recoverable_reasons: Vec::new(),
        failures: vec![FileFailureDto {
            path: path.to_string(),
            reason,
            content_overwritten: false,
            detail: detail.to_string(),
        }],
        on_ssd: false,
    }
}

fn request(id: &str, path: &Path, kind: TargetKind) -> Option<ExecuteRootRequest> {
    Some(ExecuteRootRequest {
        target_id: id.to_string(),
        path: path.to_str()?.to_string(),
        kind,
    })
}

fn refused_name(id: &str, path: &Path) -> RootResultDto {
    refused(
        id,
        &path.to_string_lossy(),
        FailureReason::InvalidPath,
        "the name is not valid Unicode",
    )
}

fn bin_refusal(reason: TrashReason) -> FailureReason {
    match reason {
        TrashReason::PermissionDenied => FailureReason::PermissionDenied,
        TrashReason::Link => FailureReason::Link,
        TrashReason::NotADirectory => FailureReason::KindMismatch,
        TrashReason::Io => FailureReason::Io,
    }
}

/// Folds what happened to an item's record into the item's own result. The
/// record can only make it worse, and it is not counted as a file of the user.
fn merge_record(item: &mut RootResultDto, record: RootResultDto) {
    item.status = item.status.max(record.status);
    item.files_failed += record.files_failed;
    item.failures.extend(record.failures);
    for ReasonCountDto { reason, count } in record.recoverable_reasons {
        match item
            .recoverable_reasons
            .iter_mut()
            .find(|known| known.reason == reason)
        {
            Some(known) => known.count += count,
            None => item
                .recoverable_reasons
                .push(ReasonCountDto { reason, count }),
        }
    }
}

/// Deletes the selected items that `bins`, listed just now, still hold.
pub(super) fn delete_listed(
    bins: &[Bin],
    selection: &[BinSelection],
    run: &mut dyn FnMut(Stage, Vec<ExecuteRootRequest>) -> BatchRootResult,
) -> BatchRootResult {
    let mut refusals = Vec::new();
    let mut content = Vec::new();
    // By target id, which is unique across bins: the entry and its bin.
    let mut chosen: HashMap<String, (usize, &Entry)> = HashMap::new();
    let mut asked = HashSet::new();
    for BinSelection { drive, items } in selection {
        let found = bins.iter().position(|bin| &bin.drive == drive);
        for item in items {
            let target = format!("{drive}|{item}");
            if !asked.insert(target.clone()) {
                continue;
            }
            let Some(index) = found else {
                refusals.push(refused(
                    &target,
                    drive,
                    FailureReason::NotFound,
                    "this bin is no longer there",
                ));
                continue;
            };
            let entries = match &bins[index].listing {
                Ok(entries) => entries,
                Err(reason) => {
                    refusals.push(refused(
                        &target,
                        drive,
                        bin_refusal(*reason),
                        "the bin cannot be read",
                    ));
                    continue;
                }
            };
            let Some(entry) = entries.iter().find(|entry| &entry.id == item) else {
                refusals.push(refused(
                    &target,
                    drive,
                    FailureReason::NotFound,
                    "this item is no longer in the bin",
                ));
                continue;
            };
            match request(&target, &entry.path, entry.kind) {
                Some(request) => {
                    content.push(request);
                    chosen.insert(target, (index, entry));
                }
                None => refusals.push(refused_name(&target, &entry.path)),
            }
        }
    }

    let mut result = run(Stage::Content, content);

    let mut emptied = HashSet::new();
    let mut records = Vec::new();
    for item in &result.roots {
        let Some(&(index, entry)) = chosen.get(&item.target_id) else {
            continue;
        };
        if !item.root_removed {
            continue;
        }
        emptied.insert(index);
        let Some((path, kind)) = &entry.record else {
            continue;
        };
        match request(&item.target_id, path, *kind) {
            Some(request) => records.push(request),
            None => refusals.push(refused_name(&item.target_id, path)),
        }
    }
    if !records.is_empty() {
        for record in run(Stage::Records, records).roots {
            if let Some(item) = result
                .roots
                .iter_mut()
                .find(|item| item.target_id == record.target_id)
            {
                merge_record(item, record);
            }
        }
    }

    // Looked at only now: a list that must be alone in its folder is so only
    // once everything else is gone.
    let lists: Vec<_> = emptied
        .iter()
        .flat_map(|&index| &bins[index].leftovers)
        .filter(|leftover| leftover.is_due())
        .filter_map(|leftover| {
            let path = leftover.path.to_str()?;
            request(path, &leftover.path, TargetKind::File)
        })
        .collect();
    if !lists.is_empty() {
        // Only a failure is worth a line of its own.
        result.roots.extend(
            run(Stage::Records, lists)
                .roots
                .into_iter()
                .filter(|list| !list.failures.is_empty()),
        );
    }

    result.roots.extend(refusals);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tempdir;
    use crate::trash::Leftover;
    use std::fs;
    use std::path::PathBuf;

    fn entry(id: &str, path: PathBuf, record: Option<PathBuf>) -> Entry {
        Entry {
            id: id.to_string(),
            path,
            record: record.map(|path| (path, TargetKind::File)),
            kind: TargetKind::File,
            size: 1,
            unreadable: 0,
        }
    }

    fn bin(drive: &str, entries: Vec<Entry>) -> Bin {
        Bin {
            drive: drive.to_string(),
            listing: Ok(entries),
            leftovers: Vec::new(),
        }
    }

    fn select(drive: &str, items: &[&str]) -> Vec<BinSelection> {
        vec![BinSelection {
            drive: drive.to_string(),
            items: items.iter().map(|item| item.to_string()).collect(),
        }]
    }

    fn done(request: &ExecuteRootRequest, removed: bool) -> RootResultDto {
        let mut result = refused(&request.target_id, &request.path, FailureReason::InUse, "");
        result.kind = request.kind;
        if removed {
            result.status = RootStatus::Overwritten;
            result.root_removed = true;
            result.files_failed = 0;
            result.files_overwritten = 1;
            result.failures.clear();
        }
        result
    }

    /// Stands in for the engine: nothing is deleted, every call is recorded,
    /// and a path ending in `keep` stays.
    fn record_calls(
        calls: &mut Vec<(Stage, Vec<String>)>,
    ) -> impl FnMut(Stage, Vec<ExecuteRootRequest>) -> BatchRootResult + '_ {
        move |stage, requests| {
            calls.push((stage, requests.iter().map(|r| r.path.clone()).collect()));
            BatchRootResult {
                run_id: "run".to_string(),
                roots: requests
                    .iter()
                    .map(|r| done(r, !r.path.ends_with("keep")))
                    .collect(),
            }
        }
    }

    fn strings(paths: &[&Path]) -> Vec<String> {
        paths
            .iter()
            .map(|path| path.to_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_record_goes_only_when_its_content_is_gone() {
        let base = std::env::temp_dir().join("bin");
        let bins = [bin(
            "C:",
            vec![
                entry("a", base.join("gone"), Some(base.join("gone.record"))),
                entry("b", base.join("keep"), Some(base.join("keep.record"))),
            ],
        )];
        let mut calls = Vec::new();
        let result = delete_listed(
            &bins,
            &select("C:", &["a", "b"]),
            &mut record_calls(&mut calls),
        );

        assert_eq!(
            calls,
            [
                (
                    Stage::Content,
                    strings(&[&base.join("gone"), &base.join("keep")])
                ),
                (Stage::Records, strings(&[&base.join("gone.record")])),
            ]
        );
        assert_eq!(result.roots.len(), 2);
        assert_eq!(result.roots[0].status, RootStatus::Overwritten);
        // The record is not counted as a second file of the user.
        assert_eq!(result.roots[0].files_overwritten, 1);
        assert_eq!(result.roots[1].status, RootStatus::Failed);
    }

    #[test]
    fn a_record_that_stays_fails_its_item() {
        let base = std::env::temp_dir().join("bin");
        let bins = [bin(
            "C:",
            vec![entry("a", base.join("gone"), Some(base.join("keep")))],
        )];
        let mut calls = Vec::new();
        let result = delete_listed(&bins, &select("C:", &["a"]), &mut record_calls(&mut calls));

        let item = &result.roots[0];
        assert_eq!(item.status, RootStatus::Failed);
        assert!(item.root_removed);
        assert_eq!(item.files_failed, 1);
        assert_eq!(item.failures.len(), 1);
        assert_eq!(item.failures[0].path, strings(&[&base.join("keep")])[0]);
    }

    #[test]
    fn an_item_not_selected_is_left_alone_and_a_missing_one_is_reported() {
        let base = std::env::temp_dir().join("bin");
        let bins = [bin(
            "C:",
            vec![
                entry("a", base.join("a"), None),
                entry("added-later", base.join("later"), None),
            ],
        )];
        let mut calls = Vec::new();
        let mut selection = select("C:", &["a", "a", "vanished"]);
        selection.extend(select("Z:", &["a"]));
        let result = delete_listed(&bins, &selection, &mut record_calls(&mut calls));

        assert_eq!(calls, [(Stage::Content, strings(&[&base.join("a")]))]);
        let failed: Vec<_> = result
            .roots
            .iter()
            .filter(|root| root.status == RootStatus::Failed)
            .map(|root| (root.requested_path.as_str(), root.failures[0].reason))
            .collect();
        assert_eq!(
            failed,
            [
                ("C:", FailureReason::NotFound),
                ("Z:", FailureReason::NotFound)
            ]
        );
    }

    #[test]
    fn an_unreadable_bin_fails_its_items_and_the_others_still_run() {
        let base = std::env::temp_dir().join("bin");
        let bins = [
            Bin {
                drive: "D:".to_string(),
                listing: Err(TrashReason::PermissionDenied),
                leftovers: Vec::new(),
            },
            bin("C:", vec![entry("a", base.join("a"), None)]),
        ];
        let mut selection = select("D:", &["x"]);
        selection.extend(select("C:", &["a"]));
        let mut calls = Vec::new();
        let result = delete_listed(&bins, &selection, &mut record_calls(&mut calls));

        assert_eq!(calls, [(Stage::Content, strings(&[&base.join("a")]))]);
        assert_eq!(result.roots.len(), 2);
        assert_eq!(
            result.roots[1].failures[0].reason,
            FailureReason::PermissionDenied
        );
    }

    #[test]
    fn a_name_list_that_must_be_alone_waits_for_the_folder_to_empty() {
        let temp = tempdir();
        let list = temp.path().join(".DS_Store");
        fs::write(&list, b"names").unwrap();
        let other = temp.path().join("other");
        fs::write(&other, b"data").unwrap();
        let mut bins = vec![bin(
            "Home",
            vec![entry("a", temp.path().join("gone"), None)],
        )];
        bins[0].leftovers.push(Leftover {
            path: list.clone(),
            only_if_alone: true,
        });

        let mut calls = Vec::new();
        delete_listed(
            &bins,
            &select("Home", &["a"]),
            &mut record_calls(&mut calls),
        );
        assert_eq!(calls.len(), 1);

        fs::remove_file(&other).unwrap();
        calls.clear();
        let result = delete_listed(
            &bins,
            &select("Home", &["a"]),
            &mut record_calls(&mut calls),
        );
        assert_eq!(calls[1], (Stage::Records, strings(&[&list])));
        // A list that went adds no line to the result.
        assert_eq!(result.roots.len(), 1);
    }

    #[test]
    fn a_name_list_stays_when_nothing_was_removed() {
        let temp = tempdir();
        let list = temp.path().join("directorysizes");
        fs::write(&list, b"names").unwrap();
        let mut bins = vec![bin(
            "Home",
            vec![entry("a", temp.path().join("keep"), None)],
        )];
        bins[0].leftovers.push(Leftover {
            path: list,
            only_if_alone: false,
        });
        let mut calls = Vec::new();
        delete_listed(
            &bins,
            &select("Home", &["a"]),
            &mut record_calls(&mut calls),
        );
        assert_eq!(calls.len(), 1);
    }
}
