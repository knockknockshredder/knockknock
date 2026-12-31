//! What of the helper's answer is believed. It must fit one item and may not
//! claim more than the messages before it showed.

use super::wire::Outcome;
use crate::shredder::journal;
use crate::shredder::types::{RecoverableReason, RootStatus, TargetKind, WriteCheckOutcome};
use std::path::Path;

/// What the app saw while the item was handled.
#[derive(Debug, Default)]
pub(super) struct Seen {
    /// The overwrite of the file ended.
    pub completed: bool,
    /// The removal of the name began.
    pub removing: bool,
    /// The app could not store the crash record.
    pub record_refused: bool,
}

/// Whether `path` is the item, or a name this program gives in its folder.
fn names(item: &Path, path: &str) -> bool {
    let shown = item.to_string_lossy();
    let named = Path::new(path);
    path == shown
        || (named.parent() == Path::new(shown.as_ref()).parent()
            && named
                .file_name()
                .and_then(journal::generated_number)
                .is_some())
}

pub(super) fn check(
    item: &Path,
    kind: TargetKind,
    outcome: &Outcome,
    seen: &Seen,
) -> Result<(), &'static str> {
    if !outcome
        .failures
        .iter()
        .all(|failure| names(item, &failure.path))
    {
        return Err("a failure for something else than the item");
    }
    let file = kind == TargetKind::File;
    let files = [
        outcome.files_overwritten,
        outcome.files_may_be_recoverable,
        outcome.files_failed,
        outcome.files_not_started,
    ];
    let counted = files
        .iter()
        .try_fold(0u64, |sum, &count| sum.checked_add(count));
    if outcome.links_removed != 0
        || outcome.directories_removed > u64::from(!file)
        || counted.is_none_or(|sum| sum > u64::from(file))
    {
        return Err("counts for more than the item");
    }

    // The worst status the details call for.
    let worst = if outcome.files_failed > 0 || !outcome.failures.is_empty() {
        RootStatus::Failed
    } else if outcome.files_not_started > 0 {
        RootStatus::NotStarted
    } else if !outcome.reasons.is_empty()
        || outcome.files_may_be_recoverable > 0
        || matches!(
            outcome.write_check,
            WriteCheckOutcome::Failed | WriteCheckOutcome::PassedCached
        )
    {
        RootStatus::MayBeRecoverable
    } else {
        RootStatus::Overwritten
    };
    if outcome.status < worst {
        return Err("a status better than its details");
    }
    if outcome.status == RootStatus::Failed && outcome.failures.is_empty() {
        return Err("a failure without a reason");
    }

    let removed = if file {
        outcome.files_overwritten + outcome.files_may_be_recoverable
    } else {
        outcome.directories_removed
    };
    let succeeded = outcome.status <= RootStatus::MayBeRecoverable;
    let unconfirmed = outcome
        .reasons
        .iter()
        .any(|&(reason, _)| reason == RecoverableReason::RemovalNotConfirmed);
    if !succeeded && (outcome.root_removed || removed > 0) {
        return Err("a removal in an unsuccessful result");
    }
    if succeeded
        && (seen.record_refused
            || !seen.removing
            || !(outcome.root_removed || unconfirmed)
            || (removed != 1 && (file || outcome.root_removed)))
    {
        return Err("a success the messages do not show");
    }
    if outcome.files_overwritten > 0 && !seen.completed {
        return Err("an overwrite the messages do not show");
    }
    Ok(())
}
