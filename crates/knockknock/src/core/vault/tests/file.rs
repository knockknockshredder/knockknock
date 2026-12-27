//! The behaviour of the saved file that 0.7.1 had, on `VaultFile` alone.

use super::*;

const TEMPORARY: &str = ".vault.json.1.2.tmp";

fn saved(name: &str) -> (Fixture, VaultFile) {
    let f = Fixture::new();
    let vault = f.vault();
    assert!(vault.save(&list(name), &pin(PIN)).unwrap());
    (f, vault)
}

fn loaded(vault: &VaultFile) -> Vec<String> {
    let presets = vault.load(&pin(PIN)).expect("readable").presets;
    presets.into_iter().map(|preset| preset.name).collect()
}

/// `saved("first")` and a complete copy that a crash left beside it.
fn saved_with_copy() -> (Fixture, VaultFile) {
    let (f, vault) = saved("first");
    fs::copy(f.path(VAULT), f.path(TEMPORARY)).unwrap();
    (f, vault)
}

#[test]
fn a_replaced_list_is_overwritten_and_leaves_no_file() {
    let (f, vault) = saved("first");
    let old = f.witness(VAULT);

    assert!(vault.save(&list("second"), &pin(PIN)).unwrap());

    assert!(old.is_overwritten());
    assert_eq!(loaded(&vault), ["second"]);
    assert_eq!(f.files(), [VAULT]);
}

#[cfg(unix)]
#[test]
fn the_file_is_for_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (f, _vault) = saved("first");
    let mode = fs::metadata(f.path(VAULT)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_failed_save_keeps_the_old_list_and_no_temporary_file() {
    for step in [Step::Create, Step::Write, Step::Sync, Step::Replace] {
        let (f, vault) = saved("first");
        let before = f.read(VAULT);
        let fault = fail(step, VAULT);

        let error = vault.save(&list("second"), &pin(PIN)).unwrap_err();

        drop(fault);
        assert!(matches!(error, VaultError::Io(..)), "{step:?}: {error:?}");
        assert_eq!(f.read(VAULT), before, "{step:?}");
        assert_eq!(f.files(), [VAULT], "{step:?}");
    }
}

#[test]
fn a_failed_first_save_leaves_nothing() {
    let f = Fixture::new();
    let _fault = fail(Step::Rename, VAULT);

    assert!(f.vault().save(&list("first"), &pin(PIN)).is_err());

    assert!(f.files().is_empty());
}

#[test]
fn a_failed_clean_up_does_not_hide_why_the_save_failed() {
    let (f, vault) = saved("first");
    let before = f.read(VAULT);
    let _fault = fail_all(&[(Step::Write, VAULT), (Step::Overwrite, VAULT)]);

    let error = vault.save(&list("second"), &pin(PIN)).unwrap_err();

    let VaultError::Io(_, source) = error else {
        panic!("{error:?}");
    };
    let text = source.to_string();
    assert!(text.contains("fault at Write"), "{text}");
    assert!(text.contains("temporary file kept"), "{text}");
    assert_eq!(f.read(VAULT), before);
    assert_eq!(f.files().len(), 2);
}

#[test]
fn an_empty_list_erases_the_file_and_its_temporary_copies() {
    let (f, vault) = saved("first");
    let old = f.witness(VAULT);
    fs::write(f.path(TEMPORARY), b"leftover").unwrap();
    fs::write(f.path("settings.json"), b"{}").unwrap();

    assert!(vault.save(&[], &pin(PIN)).unwrap());

    assert!(old.is_overwritten());
    assert_eq!(f.files(), ["settings.json"]);
    assert!(loaded(&vault).is_empty());
}

#[test]
fn an_empty_list_without_a_file_creates_nothing() {
    let f = Fixture::new();
    assert!(f.vault().save(&[], &pin(PIN)).unwrap());
    assert!(f.files().is_empty());
}

#[test]
fn a_failed_erase_is_reported_and_retried_by_the_recovery() {
    let (f, vault) = saved("first");
    let old = f.witness(VAULT);
    let fault = fail(Step::Overwrite, VAULT);

    assert!(!vault.clear().unwrap());

    assert!(loaded(&vault).is_empty());
    assert!(!old.is_overwritten());
    assert_eq!(f.files().len(), 1);
    assert!(!vault.recover().unwrap());

    drop(fault);
    assert!(vault.recover().unwrap());
    assert!(old.is_overwritten());
    assert!(f.files().is_empty());
}

#[test]
fn a_copy_that_cannot_be_erased_never_brings_a_cleared_list_back() {
    let (f, vault) = saved_with_copy();
    let fault = fail(Step::Overwrite, VAULT);
    assert!(!vault.clear().unwrap());
    drop(fault);

    assert!(vault.recover().unwrap());

    assert!(loaded(&vault).is_empty());
    assert!(f.files().is_empty());
}

/// The list is then reported as not removed, and stays the one in use.
#[test]
fn the_list_is_kept_when_a_copy_cannot_be_retired() {
    for step in [Step::RenameLeftover, Step::SyncRename] {
        let (f, vault) = saved_with_copy();
        let fault = fail_all(&[(step, VAULT), (Step::Overwrite, VAULT)]);

        assert!(vault.save(&[], &pin(PIN)).is_err());
        assert!(vault.clear().is_err());

        drop(fault);
        assert!(vault.recover().unwrap());
        assert_eq!(loaded(&vault), ["first"], "{step:?}");
        assert_eq!(f.files(), [VAULT]);
    }
}

#[test]
fn an_old_list_left_by_a_save_that_was_not_durable_is_reported_once() {
    let (_f, vault) = saved("first");
    let fault = fail(Step::SyncRename, VAULT);
    let result = vault.save(&list("second"), &pin(PIN));
    assert!(matches!(result, Err(VaultError::NotDurable(_))));
    drop(fault);

    assert!(!vault.save(&list("third"), &pin(PIN)).unwrap());
    assert!(vault.save(&list("fourth"), &pin(PIN)).unwrap());
}

#[test]
fn a_failed_erase_of_the_replaced_list_keeps_the_new_one() {
    let (_f, vault) = saved("first");
    let _fault = fail(Step::Overwrite, VAULT);

    assert!(!vault.save(&list("second"), &pin(PIN)).unwrap());

    assert_eq!(loaded(&vault), ["second"]);
}

#[test]
fn a_list_that_cannot_be_renamed_is_reported_and_stays_readable() {
    let (f, vault) = saved("first");
    let old = f.witness(VAULT);
    let _fault = fail(Step::RenameErase, VAULT);

    assert!(vault.save(&[], &pin(PIN)).is_err());
    assert!(vault.clear().is_err());

    assert!(!old.is_overwritten());
    assert_eq!(loaded(&vault), ["first"]);
}

/// Overwriting earlier could leave an unreadable list after a power cut.
#[test]
fn nothing_is_overwritten_until_the_rename_is_durable() {
    for presets in [Vec::new(), list("second")] {
        let (f, vault) = saved("first");
        let old = f.witness(VAULT);
        let _fault = fail(Step::SyncRename, VAULT);

        let result = vault.save(&presets, &pin(PIN));

        if presets.is_empty() {
            assert!(!result.unwrap());
        } else {
            assert!(matches!(result, Err(VaultError::NotDurable(_))));
        }
        assert!(!old.is_overwritten());
    }
}

#[cfg(unix)]
#[test]
fn erasing_does_not_write_through_a_link() {
    let f = Fixture::new();
    let outside = f.path("outside");
    fs::write(&outside, b"not ours").unwrap();
    std::os::unix::fs::symlink(&outside, f.path(VAULT)).unwrap();

    assert!(!f.vault().clear().unwrap());

    assert_eq!(fs::read(&outside).unwrap(), b"not ours");
}

#[test]
fn a_complete_copy_is_restored_when_the_list_is_missing() {
    let (f, vault) = saved("first");
    fs::rename(f.path(VAULT), f.path(TEMPORARY)).unwrap();
    fs::write(f.path(".vault.json.1.3.tmp"), b"half").unwrap();

    assert!(vault.recover().unwrap());

    assert_eq!(loaded(&vault), ["first"]);
    assert_eq!(f.files(), [VAULT]);
}

#[test]
fn a_list_that_was_being_erased_is_never_restored() {
    let (f, vault) = saved("first");
    fs::rename(f.path(VAULT), f.path(".vault.json.erase-1-2.tmp")).unwrap();

    assert!(vault.recover().unwrap());

    assert!(f.files().is_empty());
}

/// Loading an empty list here would let the next empty save erase the only copy.
#[test]
fn a_copy_that_cannot_be_restored_is_an_error_and_is_kept() {
    let (f, vault) = saved("first");
    fs::rename(f.path(VAULT), f.path(TEMPORARY)).unwrap();
    let _fault = fail(Step::Rename, VAULT);

    assert!(vault.recover().is_err());

    assert_eq!(f.files(), [TEMPORARY]);
}

#[test]
fn a_replace_that_loses_the_old_file_still_publishes_the_new_one() {
    let (f, vault) = saved("first");
    let _fault = fail(Step::LoseOld, VAULT);

    vault.save(&list("second"), &pin(PIN)).unwrap();

    assert_eq!(loaded(&vault), ["second"]);
    assert_eq!(f.files(), [VAULT]);
}

#[test]
fn a_replace_that_loses_the_old_file_keeps_the_only_copy() {
    let (_f, vault) = saved("first");
    let fault = fail_all(&[(Step::LoseOld, VAULT), (Step::Rename, VAULT)]);
    assert!(vault.save(&list("second"), &pin(PIN)).is_err());
    drop(fault);

    assert!(vault.recover().unwrap());

    assert_eq!(loaded(&vault), ["second"]);
}

/// Kill `operation` at every step; the list must stay readable and end up as one
/// of `allowed`, with no other file left.
fn interrupt(setup: impl Fn(&Fixture, &VaultFile), save: &[Preset], allowed: &[&[&str]]) -> usize {
    for stop_at in 0.. {
        let f = Fixture::new();
        let vault = f.vault();
        setup(&f, &vault);
        {
            let guard = crash_at(stop_at);
            let _ = vault.save(save, &pin(PIN));
            if !guard.interrupted() {
                return stop_at;
            }
        }
        // Readable even before the next start has tidied up.
        loaded(&vault);
        for restart_stop in 0..8 {
            let guard = crash_at(restart_stop);
            let _ = vault.recover();
            drop(guard);
            loaded(&vault);
        }
        vault.recover().unwrap();
        let found = loaded(&vault);
        assert!(
            allowed.iter().any(|names| found == *names),
            "step {stop_at}: {found:?}"
        );
        assert!(
            f.files().iter().all(|name| name == VAULT),
            "step {stop_at}: {:?}",
            f.files()
        );
    }
    unreachable!()
}

#[test]
fn an_interrupted_replace_keeps_the_old_or_the_new_list() {
    let steps = interrupt(
        |_, vault| {
            vault.save(&list("first"), &pin(PIN)).unwrap();
        },
        &list("second"),
        &[&["first"], &["second"]],
    );
    // create, write, sync, replace, sync the rename, overwrite
    assert_eq!(steps, 6);
}

#[test]
fn an_interrupted_erase_leaves_the_old_list_or_none() {
    let steps = interrupt(
        |f, vault| {
            vault.save(&list("stale"), &pin(PIN)).unwrap();
            fs::copy(f.path(VAULT), f.path(TEMPORARY)).unwrap();
            vault.save(&list("first"), &pin(PIN)).unwrap();
        },
        &[],
        &[&["first"], &[]],
    );
    // the copy and the list alike: rename, sync, overwrite, remove
    assert_eq!(steps, 8);
}
