// src-tauri/src/pin/mod.rs

pub mod config;

use crate::vault::storage::{EraseWarning, RekeyOutcome, VaultStore};
use bcrypt::{hash, verify, DEFAULT_COST};
use knockknock_engine::shredder::root_execution::types::VaultError;
use serde::Serialize;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum failed PIN attempts before triggering a lockout.
pub const MAX_ATTEMPTS: u32 = 3;

/// Duration of the lockout window after `MAX_ATTEMPTS` consecutive failures.
pub const LOCKOUT_DURATION: u64 = 300; // seconds

/// Duration of the lockout applied when the persisted lockout file is found
/// in a corrupt state — signals tampering rather than normal user failure.
/// Long enough to be a real obstacle but short enough that a legitimate user
/// who caused corruption by other means isn't permanently locked out.
pub const LOCKOUT_DURATION_TAMPERED: u64 = 86400; // 24 hours

/// Minimum and maximum allowed PIN lengths (digits only).
const MIN_PIN_LEN: usize = 6;
const MAX_PIN_LEN: usize = 32;

/// Runtime lockout state. Persisted to disk via `config` so it survives
/// app restarts — without disk persistence, an attacker could simply
/// relaunch the app to reset the counter.
#[derive(Debug, Clone)]
pub struct PinState {
    pub failed_attempts: u32,
    pub lockout_until_unix: Option<u64>,
}

impl PinState {
    fn new() -> Self {
        Self {
            failed_attempts: 0,
            lockout_until_unix: None,
        }
    }
}

/// A problem with a PIN change that did take effect. The interface has the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PinWarning {
    PinChangedWithError,
}

fn changed_with(error: &str) -> PinWarning {
    eprintln!("[KnockKnock] the PIN was changed, but: {error}");
    PinWarning::PinChangedWithError
}

/// Store a new hash. A write can fail with the new file already in place, and
/// then the PIN has changed, whatever the error says.
fn save_new_hash(new_hash: &str) -> Result<Option<PinWarning>, String> {
    match config::save_pin_hash(new_hash) {
        Ok(()) => Ok(None),
        Err(error) if config::load_pin_hash()?.as_deref() == Some(new_hash) => {
            Ok(Some(changed_with(&error)))
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinChangeOutcome {
    pub durability_warning: Option<PinWarning>,
    pub erase_warning: Option<EraseWarning>,
}

static PIN_STATE: LazyLock<Mutex<PinState>> = LazyLock::new(|| Mutex::new(PinState::new()));

/// Held while a PIN change runs, so that nothing settles it half done.
static PIN_CHANGE: Mutex<()> = Mutex::new(());

fn lock_pin_change() -> MutexGuard<'static, ()> {
    PIN_CHANGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run `save` with any interrupted change settled and none able to start: a
/// save gives the list a new salt, which the settling relies on.
pub fn with_pin_settled<T>(save: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let guard = lock_pin_change();
    settle_locked(&guard)?;
    save()
}

/// Whether the saved list is still the one the previous PIN opens. An error
/// means the list cannot be read, so neither PIN can be chosen.
fn list_is_previous(change: &config::PinChange) -> Result<bool, String> {
    let store = VaultStore::production().map_err(String::from)?;
    if !store.path().exists() {
        // A replacement that stopped half way left only the temporary file.
        // Its warning is not lost: the start-up recovery tries again.
        store.recover().map_err(String::from)?;
    }
    match store.salt() {
        Ok(salt) => Ok(salt.as_ref() == Some(&change.previous_vault_salt)),
        // Damaged: not the list the previous PIN opened.
        Err(VaultError::Decode(_)) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Finish an interrupted PIN change, leaving the PIN that opens the saved list.
fn settle_locked(_guard: &MutexGuard<'_, ()>) -> Result<(), String> {
    let Some(change) = config::load_pin_change()? else {
        return Ok(());
    };
    if list_is_previous(&change)? {
        config::save_pin_hash(&change.previous_pin_hash)
    } else if VaultStore::production().map_err(String::from)?.sync() {
        config::save_pin_hash(&change.pin_hash)
    } else {
        // The record stays until the new list is durable.
        Ok(())
    }
}

/// Load lockout state from disk into the in-memory mutex. Call once at
/// app startup so a previously locked-out user cannot bypass the lockout
/// by relaunching the app.
///
/// If the on-disk lockout file is corrupt (missing but unparseable, or
/// reads back invalid JSON), treat it as a tampering signal: load a
/// 24-hour lockout into memory and return `Err` so the caller can surface
/// the condition. A missing file or a clean parse behaves as before.
pub fn init_lockout_state() -> Result<(), String> {
    if config::lockout_file_is_corrupt() {
        let mut guard = PIN_STATE
            .lock()
            .map_err(|e| format!("Lock poisoned: {}", e))?;
        *guard = PinState {
            failed_attempts: MAX_ATTEMPTS + 1,
            lockout_until_unix: Some(now_unix() + LOCKOUT_DURATION_TAMPERED),
        };
        return Err("Lockout state file is corrupt — treating as tampering signal.".to_string());
    }

    let loaded = config::load_lockout_state()?;
    let mut guard = PIN_STATE
        .lock()
        .map_err(|e| format!("Lock poisoned: {}", e))?;
    *guard = PinState {
        failed_attempts: loaded.failed_attempts,
        lockout_until_unix: loaded.lockout_until_unix,
    };
    Ok(())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_pin_format(pin: &str) -> Result<(), String> {
    if pin.len() < MIN_PIN_LEN || pin.len() > MAX_PIN_LEN {
        return Err(format!(
            "PIN must be between {} and {} characters",
            MIN_PIN_LEN, MAX_PIN_LEN
        ));
    }
    if !pin.chars().all(|c| c.is_ascii_digit()) {
        return Err("PIN must contain only digits".to_string());
    }
    Ok(())
}

fn persist_state(state: &PinState) -> Result<(), String> {
    config::save_lockout_state(&config::LockoutState {
        failed_attempts: state.failed_attempts,
        lockout_until_unix: state.lockout_until_unix,
    })
}

/// Configure a new PIN. Resets the lockout counter on success.
///
/// When a PIN hash already exists, `old_pin` must be the current PIN and
/// is verified before the new hash is written. When no hash exists,
/// `old_pin` is ignored (forward-compat: callers can always pass `Some`).
pub fn setup_pin(old_pin: Option<&str>, new_pin: &str) -> Result<Option<PinWarning>, String> {
    if config::load_pin_hash()?.is_some() {
        let old = old_pin.ok_or_else(|| "Old PIN required to replace existing PIN".to_string())?;
        if !verify_pin(old)? {
            return Err("Old PIN is incorrect".to_string());
        }
    }

    validate_pin_format(new_pin)?;

    let hashed = hash(new_pin, DEFAULT_COST).map_err(|e| format!("Failed to hash PIN: {}", e))?;
    let warning = save_new_hash(&hashed)?;

    // Successful setup clears any prior lockout state.
    let mut guard = PIN_STATE
        .lock()
        .map_err(|e| format!("Lock poisoned: {}", e))?;
    *guard = PinState::new();
    config::clear_lockout_state()?;

    Ok(warning)
}

/// Verify a PIN attempt. Returns:
/// - `Ok(true)` on correct PIN (also resets the failure counter)
/// - `Ok(false)` on incorrect PIN (also increments the counter and
///   may trigger a lockout)
/// - `Err(_)` if locked out, format invalid, or PIN not set
pub fn verify_pin(pin: &str) -> Result<bool, String> {
    // Lockout check runs BEFORE format validation to avoid leaking
    // information about valid PIN shape while locked.
    if let Some(remaining) = lockout_remaining()? {
        return Err(format!(
            "PIN entry is locked. Try again in {} seconds.",
            remaining
        ));
    }

    validate_pin_format(pin)?;
    // One lock for both, so that no change starts in between. It is released
    // before the slow comparison.
    let stored_hash = {
        let guard = lock_pin_change();
        settle_locked(&guard)?;
        config::load_pin_hash()?
    };
    let stored_hash = match stored_hash {
        Some(h) => h,
        None => return Ok(true), // No PIN configured = nothing to verify
    };

    let valid = verify(pin, &stored_hash).map_err(|e| format!("PIN verification failed: {}", e))?;

    let mut guard = PIN_STATE
        .lock()
        .map_err(|e| format!("Lock poisoned: {}", e))?;

    if valid {
        guard.failed_attempts = 0;
        guard.lockout_until_unix = None;
        config::clear_lockout_state()?;
    } else {
        guard.failed_attempts = guard.failed_attempts.saturating_add(1);
        if guard.failed_attempts >= MAX_ATTEMPTS {
            guard.lockout_until_unix = Some(now_unix() + LOCKOUT_DURATION);
        }
        persist_state(&guard)?;
    }

    Ok(valid)
}

/// Returns `true` if PIN entry is currently blocked due to too many
/// recent failed attempts.
pub fn is_pin_locked() -> Result<bool, String> {
    Ok(lockout_remaining()?.is_some())
}

/// Seconds remaining on the current lockout, or `None` if not locked.
pub fn lockout_remaining() -> Result<Option<u64>, String> {
    let guard = PIN_STATE
        .lock()
        .map_err(|e| format!("Lock poisoned: {}", e))?;

    match guard.lockout_until_unix {
        None => Ok(None),
        Some(until) => {
            let now = now_unix();
            if until <= now {
                Ok(None)
            } else {
                Ok(Some(until - now))
            }
        }
    }
}

/// Change an existing PIN. Requires the current PIN to be valid
/// (and not in a lockout window). The new PIN hash is written before the
/// vault is re-encrypted; while a saved list exists, the previous hash is kept
/// beside it until the re-encrypted list is durably in place, so that an
/// interruption cannot leave a PIN that does not open the list.
pub fn change_pin(old_pin: String, new_pin: String) -> Result<PinChangeOutcome, String> {
    change_pin_with_rekey(old_pin, new_pin, |old, new| {
        crate::vault::storage::rekey(old, new).map_err(String::from)
    })
}

fn change_pin_with_rekey(
    old_pin: String,
    new_pin: String,
    rekey: impl FnOnce(&str, &str) -> Result<RekeyOutcome, String>,
) -> Result<PinChangeOutcome, String> {
    if config::load_pin_hash()?.is_none() {
        return Err("No PIN configured".to_string());
    }
    if !verify_pin(&old_pin)? {
        return Err("Old PIN is incorrect".to_string());
    }
    validate_pin_format(&new_pin)?;
    let new_hash =
        hash(&new_pin, DEFAULT_COST).map_err(|e| format!("Failed to hash PIN: {}", e))?;

    let guard = lock_pin_change();
    if config::load_pin_change()?.is_some() {
        return Err("The previous PIN change is not finished yet".to_string());
    }
    let old_hash = config::load_pin_hash()?.ok_or_else(|| "No PIN configured".to_string())?;
    let salt = VaultStore::production()
        .and_then(|store| store.salt())
        .map_err(String::from)?;

    // Step 1: write the new hash, keeping the old one if there is a list.
    let change = salt.map(|previous_vault_salt| config::PinChange {
        pin_hash: new_hash.clone(),
        previous_pin_hash: old_hash.clone(),
        previous_vault_salt,
    });
    // A record that fails to write leaves the list untouched, so the next
    // settling restores the old PIN.
    let write_warning = match &change {
        Some(change) => {
            config::save_pin_change(change)?;
            None
        }
        None => save_new_hash(&new_hash)?,
    };

    // Step 2: rekey vault to new PIN, then drop the old hash.
    match rekey(&old_pin, &new_pin) {
        Ok(outcome) => {
            let mut warning =
                write_warning.or(outcome.durability_warning.map(|error| changed_with(&error)));
            // A list that may not be durable yet keeps the record.
            if warning.is_none() && change.is_some() {
                warning = config::save_pin_hash(&new_hash)
                    .err()
                    .map(|error| changed_with(&error));
            }
            Ok(PinChangeOutcome {
                durability_warning: warning,
                erase_warning: outcome.erase_warning,
            })
        }
        Err(rekey_error) => {
            let rollback = match &change {
                Some(_) => settle_locked(&guard),
                None => config::save_pin_hash(&old_hash),
            };
            // What is on disk decides, not whether writing it succeeded.
            let changed = match &change {
                Some(change) => matches!(list_is_previous(change), Ok(false)),
                None => config::load_pin_hash()?.as_deref() == Some(new_hash.as_str()),
            };
            if changed {
                return Ok(PinChangeOutcome {
                    durability_warning: Some(changed_with(&rekey_error)),
                    // A replacement that reported failure overwrote nothing.
                    erase_warning: change.map(|_| EraseWarning::SavedListEraseFailed),
                });
            }
            let restored = config::load_pin_hash()?.as_deref() == Some(old_hash.as_str());
            Err(match rollback {
                // A rollback that failed with the old hash in place is done.
                Err(rollback_error) if !restored => format!(
                    "PIN rekey failed: {rekey_error}; PIN hash rollback failed: {rollback_error}"
                ),
                _ => rekey_error,
            })
        }
    }
}

fn clear_app_state() -> Result<Option<EraseWarning>, String> {
    let erase_warning = crate::vault::storage::clear().map_err(|e| {
        format!(
            "Vault cleanup failed: reset failed before PIN metadata was cleared: {}",
            e
        )
    })?;
    config::remove_pin_hash().map_err(|e| {
        format!(
            "PIN hash cleanup failed: saved shred list was cleared but PIN reset is incomplete: {}",
            e
        )
    })?;
    config::save_pin_enabled(false).map_err(|e| {
        format!(
            "PIN enabled flag cleanup failed: saved shred list and PIN were cleared but the enabled state reset is incomplete: {}",
            e
        )
    })?;
    config::clear_lockout_state().map_err(|e| {
        format!(
            "Lockout cleanup failed: saved shred list and PIN were cleared but lockout reset is incomplete: {}",
            e
        )
    })?;

    let mut guard = PIN_STATE
        .lock()
        .map_err(|e| {
            format!(
                "Runtime lockout state cleanup failed: persisted app state was reset but runtime lockout state could not be cleared: {}",
                e
            )
        })?;
    *guard = PinState::new();
    Ok(erase_warning)
}

/// Wipe ALL app state (PIN, lockout counter, config, encrypted vault).
/// Requires the current PIN to be valid as a safety check before destruction.
/// The vault is also cleared so no encrypted blob keyed by the now-deleted
/// PIN can linger on disk and fail to decrypt on a future setup.
pub fn reset_app(current_pin: &str) -> Result<Option<EraseWarning>, String> {
    if !verify_pin(current_pin)? {
        return Err("Current PIN is incorrect".to_string());
    }

    clear_app_state()
}

/// Reset protected app metadata for a user who cannot provide the PIN.
/// This intentionally destroys the encrypted shred-list vault rather than
/// unlocking it. User files are never touched.
pub fn reset_app_without_pin() -> Result<Option<EraseWarning>, String> {
    clear_app_state()
}

/// Returns `true` only when BOTH a PIN hash exists AND the user has
/// explicitly enabled PIN protection via settings. Merely setting a PIN
/// does not enable it — the user must toggle "Enable PIN" separately.
pub fn is_pin_enabled() -> bool {
    let hash_present = match config::load_pin_hash() {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(_) => true, // fail closed — treat unreadable hash as protected
    };
    let enabled = config::load_pin_enabled().unwrap_or(true); // fail closed
    hash_present && enabled
}

/// Toggle the PIN protection flag independently from the PIN hash.
/// When `false`, no PIN prompt appears even if a PIN is configured.
/// Requires the current PIN to be valid so an attacker with WebView
/// access cannot bypass the gate by toggling the flag.
pub fn set_pin_enabled(current_pin: &str, enabled: bool) -> Result<(), String> {
    if !verify_pin(current_pin)? {
        return Err("Current PIN is incorrect".to_string());
    }
    config::save_pin_enabled(enabled)
}

/// Returns `true` when a PIN hash has been configured (regardless of
/// whether PIN protection is currently enabled).
pub fn has_pin() -> bool {
    match config::load_pin_hash() {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(_) => true, // fail closed
    }
}

/// Delete the PIN hash and clear the enabled flag. Requires the current
/// PIN. Also wipes the encrypted vault so a vault keyed by the now-
/// deleted PIN cannot linger on disk and fail to decrypt on next setup.
pub fn disable_pin(current_pin: &str) -> Result<Option<EraseWarning>, String> {
    if !verify_pin(current_pin)? {
        return Err("Current PIN is incorrect".to_string());
    }
    let erase_warning = crate::vault::storage::clear()?;
    config::remove_pin_hash()?;
    config::save_pin_enabled(false)?;
    config::clear_lockout_state()?;
    let mut guard = PIN_STATE
        .lock()
        .map_err(|e| format!("Lock poisoned: {}", e))?;
    *guard = PinState::new();
    Ok(erase_warning)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::storage::RekeyOutcome;
    use knockknock_engine::shredder::root_execution::types::{TargetKind, VaultTarget};

    // NOTE: tests touch the on-disk config dir. `bcrypt` hashing is
    // intentionally slow (~100ms with DEFAULT_COST) so these tests
    // cover the lockout logic, not the cryptographic path.
    //
    // All PIN tests share the global `PIN_STATE` mutex and the user's
    // config dir, so the test runner must be invoked with
    // `--test-threads=1` to avoid races on shared state. The package.json
    // `test` script enforces this.
    //
    // IMPORTANT: every `let g = PIN_STATE.lock().unwrap();` MUST be
    // followed by either an explicit `drop(g)` or be scoped to a
    // block — otherwise the lock guard outlives subsequent calls into
    // helpers that try to re-acquire the same lock from the same
    // thread, which deadlocks on Windows.

    fn reset_state() {
        // With APPIMAGE set, the data folder is the one beside that AppImage,
        // which can hold a real vault and PIN.
        assert!(
            std::env::var_os("APPIMAGE").is_none(),
            "unset APPIMAGE before running these tests"
        );
        if let Ok(mut g) = PIN_STATE.lock() {
            *g = PinState::new();
        }
        let _ = config::clear_lockout_state();
        let _ = config::remove_pin_hash();
        let _ = config::save_pin_enabled(false);
    }

    #[test]
    fn validate_pin_format_rejects_short() {
        assert!(validate_pin_format("12345").is_err());
    }

    #[test]
    fn validate_pin_format_rejects_long() {
        let too_long = "1".repeat(MAX_PIN_LEN + 1);
        assert!(validate_pin_format(&too_long).is_err());
    }

    #[test]
    fn validate_pin_format_rejects_non_digits() {
        assert!(validate_pin_format("12345a").is_err());
        assert!(validate_pin_format("abcdef").is_err());
        assert!(validate_pin_format("12 456").is_err());
    }

    #[test]
    fn validate_pin_format_accepts_valid_range() {
        assert!(validate_pin_format("123456").is_ok());
        assert!(validate_pin_format(&"1".repeat(MAX_PIN_LEN)).is_ok());
    }

    #[test]
    fn lockout_remaining_none_when_unlocked() {
        reset_state();
        assert_eq!(lockout_remaining().unwrap(), None);
        assert!(!is_pin_locked().unwrap());
    }

    #[test]
    fn setup_pin_resets_lockout_state() {
        reset_state();
        // Simulate prior failures
        {
            let mut g = PIN_STATE.lock().unwrap();
            g.failed_attempts = MAX_ATTEMPTS;
            g.lockout_until_unix = Some(now_unix() + 1000);
        }
        assert!(is_pin_locked().unwrap());

        setup_pin(None, "123456").unwrap();
        assert!(!is_pin_locked().unwrap());
        assert_eq!(lockout_remaining().unwrap(), None);
    }

    #[test]
    fn verify_pin_blocks_when_locked() {
        reset_state();
        {
            let mut g = PIN_STATE.lock().unwrap();
            g.failed_attempts = MAX_ATTEMPTS;
            g.lockout_until_unix = Some(now_unix() + 60);
        }
        let result = verify_pin("123456");
        assert!(
            result.is_err(),
            "expected Err while locked, got {:?}",
            result
        );
    }

    #[test]
    fn lockout_expires_after_duration() {
        reset_state();
        {
            let mut g = PIN_STATE.lock().unwrap();
            g.failed_attempts = MAX_ATTEMPTS;
            g.lockout_until_unix = Some(now_unix().saturating_sub(1)); // already expired
        }
        assert!(!is_pin_locked().unwrap());
        assert_eq!(lockout_remaining().unwrap(), None);
    }

    #[test]
    fn lockout_state_persists_to_disk() {
        reset_state();
        {
            let mut g = PIN_STATE.lock().unwrap();
            g.failed_attempts = 2;
            g.lockout_until_unix = None;
            persist_state(&g).unwrap();
        }
        let loaded = config::load_lockout_state().unwrap();
        assert_eq!(loaded.failed_attempts, 2);
        assert!(loaded.lockout_until_unix.is_none());

        reset_state();
    }

    #[test]
    fn init_lockout_state_restores_from_disk() {
        reset_state();
        // Write a "locked" state directly to disk
        let locked = config::LockoutState {
            failed_attempts: MAX_ATTEMPTS,
            lockout_until_unix: Some(now_unix() + 120),
        };
        config::save_lockout_state(&locked).unwrap();

        // In-memory state should be fresh before init
        {
            let g = PIN_STATE.lock().unwrap();
            assert_eq!(g.failed_attempts, 0);
        }

        init_lockout_state().unwrap();

        {
            let g = PIN_STATE.lock().unwrap();
            assert_eq!(g.failed_attempts, MAX_ATTEMPTS);
            assert!(g.lockout_until_unix.is_some());
        }

        reset_state();
    }

    #[test]
    fn reset_app_requires_valid_pin() {
        reset_state();
        setup_pin(None, "654321").unwrap();
        // set_pin_enabled must be called separately to activate protection
        set_pin_enabled("654321", true).unwrap();

        // Wrong PIN -> error, state preserved
        assert!(reset_app("000000").is_err());
        assert!(is_pin_enabled());

        // Correct PIN -> succeeds, clears state
        assert!(reset_app("654321").is_ok());
        assert!(!is_pin_enabled());

        reset_state();
    }

    #[test]
    fn reset_app_without_pin_clears_pin_vault_and_lockout_state() {
        reset_state();
        setup_pin(None, "654321").unwrap();
        set_pin_enabled("654321", true).unwrap();
        let targets = [VaultTarget {
            path: "C:\\pending.txt".to_string(),
            kind: TargetKind::File,
        }];
        crate::vault::storage::VaultStore::production()
            .unwrap()
            .save_v2(&targets, "654321")
            .unwrap();

        {
            let mut guard = PIN_STATE.lock().unwrap();
            guard.failed_attempts = MAX_ATTEMPTS;
            guard.lockout_until_unix = Some(now_unix() + 60);
            persist_state(&guard).unwrap();
        }

        assert!(crate::vault::storage::exists());
        assert!(reset_app_without_pin().is_ok());
        assert!(!crate::vault::storage::exists());
        assert!(!has_pin());
        assert!(!is_pin_enabled());
        assert!(!is_pin_locked().unwrap());
        let persisted_lockout = config::load_lockout_state().unwrap();
        assert_eq!(persisted_lockout.failed_attempts, 0);
        assert!(persisted_lockout.lockout_until_unix.is_none());
        assert!(!config::load_pin_enabled().unwrap());

        reset_state();
    }

    #[test]
    fn change_pin_rejects_wrong_old_pin() {
        reset_state();
        setup_pin(None, "111111").unwrap();

        assert!(change_pin("000000".to_string(), "222222".to_string()).is_err());
        // Original PIN still works
        assert!(verify_pin("111111").unwrap());
        assert!(!verify_pin("222222").unwrap());

        reset_state();
    }

    #[test]
    fn change_pin_rolls_back_hash_when_rekey_fails() {
        reset_state();
        setup_pin(None, "111111").unwrap();

        let error = change_pin_with_rekey("111111".to_string(), "222222".to_string(), |_, _| {
            Err("injected rekey failure".to_string())
        })
        .expect_err("rekey failure must fail PIN change");

        assert_eq!(error, "injected rekey failure");
        assert!(verify_pin("111111").unwrap());
        assert!(!verify_pin("222222").unwrap());

        reset_state();
    }

    #[test]
    fn change_pin_rolls_back_hash_when_vault_load_fails() {
        reset_state();
        crate::vault::storage::clear().unwrap();
        setup_pin(None, "111111").unwrap();
        let store = crate::vault::storage::VaultStore::production().unwrap();
        std::fs::write(store.path(), b"corrupt vault").unwrap();

        let error = change_pin("111111".to_string(), "222222".to_string())
            .expect_err("vault load failure must fail PIN change");

        assert!(error.contains("Decode error"));
        assert!(verify_pin("111111").unwrap());
        assert!(!verify_pin("222222").unwrap());

        crate::vault::storage::clear().unwrap();
        reset_state();
    }

    #[test]
    fn change_pin_keeps_new_hash_for_committed_rekey_warning() {
        reset_state();
        setup_pin(None, "111111").unwrap();

        let outcome = change_pin_with_rekey("111111".to_string(), "222222".to_string(), |_, _| {
            Ok(RekeyOutcome {
                durability_warning: Some("durability sync failed after commit".to_string()),
                ..Default::default()
            })
        })
        .expect("committed rekey warning must not roll back the PIN");

        assert_eq!(
            outcome.durability_warning,
            Some(PinWarning::PinChangedWithError)
        );
        assert!(!verify_pin("111111").unwrap());
        assert!(verify_pin("222222").unwrap());

        reset_state();
    }

    #[test]
    fn change_pin_accepts_correct_old_pin() {
        reset_state();
        setup_pin(None, "111111").unwrap();
        change_pin("111111".to_string(), "222222".to_string()).unwrap();

        assert!(verify_pin("222222").unwrap());
        assert!(!verify_pin("111111").unwrap());

        reset_state();
    }

    #[test]
    fn setup_pin_succeeds_with_correct_old_pin() {
        reset_state();
        setup_pin(None, "123456").unwrap();
        assert!(setup_pin(Some("123456"), "654321").is_ok());

        // New PIN works, old does not
        assert!(verify_pin("654321").unwrap());
        assert!(!verify_pin("123456").unwrap());

        reset_state();
    }

    #[test]
    fn setup_pin_requires_old_when_hash_exists() {
        reset_state();
        setup_pin(None, "123456").unwrap();

        // Wrong old PIN -> error, original PIN still works
        assert!(setup_pin(Some("000000"), "654321").is_err());
        assert!(verify_pin("123456").unwrap());
        assert!(!verify_pin("654321").unwrap());

        reset_state();
    }

    #[test]
    fn setup_pin_rejects_missing_old_pin_when_hash_exists() {
        reset_state();
        setup_pin(None, "123456").unwrap();

        // Missing old PIN -> error
        assert!(setup_pin(None, "654321").is_err());
        // Original PIN still works
        assert!(verify_pin("123456").unwrap());

        reset_state();
    }

    #[test]
    fn init_lockout_state_24h_lockout_when_corrupt() {
        reset_state();
        // Write a deliberately corrupt lockout file to disk.
        let path = knockknock_engine::paths::portable_data_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join("lockout.json");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, "not valid json {{{").unwrap();

        // init must return Err and pre-load a tamper lockout.
        assert!(init_lockout_state().is_err());
        assert!(is_pin_locked().unwrap());
        let remaining = lockout_remaining().unwrap().unwrap();
        assert!(
            remaining > LOCKOUT_DURATION,
            "expected tamper lockout > LOCKOUT_DURATION, got {}",
            remaining
        );

        reset_state();
    }

    #[test]
    fn a_vault_deleted_by_hand_loads_empty_and_keeps_pin_and_settings() {
        reset_state();
        setup_pin(None, "123456").unwrap();
        set_pin_enabled("123456", true).unwrap();
        let settings = knockknock_engine::paths::portable_data_dir()
            .unwrap()
            .join("settings.json");
        std::fs::write(&settings, b"{\"protect_system_files\":false}").unwrap();
        let store = crate::vault::storage::VaultStore::production().unwrap();
        let targets = [VaultTarget {
            path: "pending.txt".to_string(),
            kind: TargetKind::File,
        }];
        store.save_v2(&targets, "123456").unwrap();

        std::fs::remove_file(store.path()).unwrap();

        assert!(store.load("123456").unwrap().targets.is_empty());
        assert!(!crate::vault::storage::exists());
        assert!(is_pin_enabled());
        assert!(verify_pin("123456").unwrap());
        assert_eq!(
            std::fs::read(&settings).unwrap(),
            b"{\"protect_system_files\":false}"
        );

        std::fs::remove_file(&settings).unwrap();
        reset_state();
    }

    // --- A PIN change that stops part way ---

    const OLD: &str = "111111";
    const NEW: &str = "222222";

    fn data_file(name: &str) -> std::path::PathBuf {
        knockknock_engine::paths::portable_data_dir()
            .unwrap()
            .join(name)
    }

    fn store() -> crate::vault::storage::VaultStore {
        crate::vault::storage::VaultStore::production().unwrap()
    }

    fn targets() -> [VaultTarget; 1] {
        [VaultTarget {
            path: "pending.txt".to_string(),
            kind: TargetKind::File,
        }]
    }

    fn clean_slate() {
        reset_state();
        let _ = std::fs::remove_dir(data_file("pin.tmp"));
        let _ = std::fs::remove_dir(data_file("vault.json"));
        crate::vault::storage::clear().unwrap();
    }

    fn with_saved_list() {
        clean_slate();
        setup_pin(None, OLD).unwrap();
        store().save_v2(&targets(), OLD).unwrap();
    }

    fn rekey_list(old: &str, new: &str) -> Result<RekeyOutcome, String> {
        store().rekey(old, new).map_err(String::from)
    }

    fn change_with(
        rekey: impl FnOnce(&str, &str) -> Result<RekeyOutcome, String>,
    ) -> Result<PinChangeOutcome, String> {
        change_pin_with_rekey(OLD.to_string(), NEW.to_string(), rekey)
    }

    /// Runs a change that dies after `step`, then starts the app again.
    fn interrupt_after(step: impl FnOnce(&str, &str)) {
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            change_with(|old, new| {
                step(old, new);
                panic!("interrupted")
            })
        }));
        assert!(stopped.is_err(), "the change must have been interrupted");
        *PIN_STATE.lock().unwrap() = PinState::new();
        init_lockout_state().unwrap();
    }

    fn pin_file() -> String {
        std::fs::read_to_string(data_file("pin.json")).unwrap()
    }

    /// `pin` gets in, `other` does not, one hash is left.
    fn assert_only(pin: &str, other: &str) {
        assert!(verify_pin(pin).unwrap(), "{pin} must get in");
        assert!(!verify_pin(other).unwrap(), "{other} must be rejected");
        assert!(!pin_file().contains("previous"), "one hash must be left");
    }

    fn assert_list_opens_with(pin: &str) {
        assert_eq!(store().load(pin).unwrap().targets, targets());
    }

    /// What a save that stopped before its rename leaves behind.
    fn leave_temporary_list(pin: &str) {
        let other = data_file("other.json");
        crate::vault::storage::VaultStore::at(other.clone())
            .save_v2(&targets(), pin)
            .unwrap();
        std::fs::rename(other, data_file(".vault.json.1.2.tmp")).unwrap();
    }

    #[test]
    fn interrupted_before_the_list_is_re_encrypted() {
        with_saved_list();
        let old_hash = config::load_pin_hash().unwrap().unwrap();
        interrupt_after(|_, _| {});

        assert_only(OLD, NEW);
        assert_eq!(config::load_pin_hash().unwrap().unwrap(), old_hash);
        assert_list_opens_with(OLD);
        clean_slate();
    }

    #[test]
    fn interrupted_with_the_new_list_not_yet_in_place() {
        with_saved_list();
        interrupt_after(|_, new| leave_temporary_list(new));

        assert_only(OLD, NEW);
        store().recover().unwrap();
        assert_list_opens_with(OLD);
        clean_slate();
    }

    #[test]
    fn interrupted_after_the_list_was_re_encrypted() {
        with_saved_list();
        let old_hash = config::load_pin_hash().unwrap().unwrap();
        interrupt_after(|old, new| {
            rekey_list(old, new).unwrap();
        });

        assert_only(NEW, OLD);
        assert!(!pin_file().contains(&old_hash));
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn interrupted_with_only_a_temporary_copy_of_the_new_list() {
        with_saved_list();
        interrupt_after(|_, new| {
            leave_temporary_list(new);
            std::fs::remove_file(store().path()).unwrap();
        });

        assert_only(NEW, OLD);
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn interrupted_after_the_list_was_removed() {
        with_saved_list();
        interrupt_after(|_, _| {
            crate::vault::storage::clear().unwrap();
        });

        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn interrupted_without_a_saved_list() {
        clean_slate();
        setup_pin(None, OLD).unwrap();
        interrupt_after(|_, _| {});

        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_list_damaged_otherwise_does_not_keep_the_old_pin_open() {
        with_saved_list();
        interrupt_after(|_, _| {});
        std::fs::write(store().path(), b"damaged").unwrap();

        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_failed_change_of_a_list_that_cannot_be_decrypted_keeps_one_pin() {
        with_saved_list();
        let mut file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(store().path()).unwrap()).unwrap();
        file["ciphertext"] = serde_json::json!([0, 1, 2, 3]);
        std::fs::write(store().path(), file.to_string()).unwrap();

        assert!(change_pin(OLD.to_string(), NEW.to_string()).is_err());

        assert_only(OLD, NEW);
        clean_slate();
    }

    #[test]
    fn an_unreadable_list_leaves_the_change_undecided() {
        with_saved_list();
        interrupt_after(|_, _| {});
        std::fs::rename(store().path(), data_file("kept.json")).unwrap();
        std::fs::create_dir(store().path()).unwrap();

        assert!(verify_pin(OLD).is_err());
        assert!(verify_pin(NEW).is_err());
        assert_eq!(PIN_STATE.lock().unwrap().failed_attempts, 0);

        std::fs::remove_dir(store().path()).unwrap();
        std::fs::rename(data_file("kept.json"), store().path()).unwrap();
        assert_only(OLD, NEW);
        clean_slate();
    }

    #[test]
    fn a_damaged_record_of_a_change_lets_nobody_in() {
        with_saved_list();
        interrupt_after(|_, _| {});
        let mut file: serde_json::Value = serde_json::from_str(&pin_file()).unwrap();
        file["previous_vault_salt"] = serde_json::json!("not a salt");
        std::fs::write(data_file("pin.json"), file.to_string()).unwrap();

        assert!(verify_pin(OLD).is_err());
        assert!(verify_pin(NEW).is_err());
        assert!(has_pin());
        clean_slate();
    }

    #[test]
    fn a_wrong_pin_during_an_unresolved_change_is_one_attempt() {
        with_saved_list();
        interrupt_after(|_, _| {});

        assert!(!verify_pin(NEW).unwrap());

        assert_eq!(PIN_STATE.lock().unwrap().failed_attempts, 1);
        assert_eq!(config::load_lockout_state().unwrap().failed_attempts, 1);
        clean_slate();
    }

    #[test]
    fn a_lockout_holds_during_an_unresolved_change() {
        with_saved_list();
        interrupt_after(|_, _| {});
        PIN_STATE.lock().unwrap().lockout_until_unix = Some(now_unix() + 60);
        let before = pin_file();

        assert!(verify_pin(OLD).is_err());

        assert_eq!(pin_file(), before);
        clean_slate();
    }

    #[test]
    fn a_change_whose_record_cannot_be_written_does_not_touch_the_list() {
        with_saved_list();
        std::fs::create_dir(data_file("pin.tmp")).unwrap();

        assert!(change_with(|_, _| panic!("the list must not be re-encrypted")).is_err());

        std::fs::remove_dir(data_file("pin.tmp")).unwrap();
        assert_only(OLD, NEW);
        assert_list_opens_with(OLD);
        clean_slate();
    }

    #[test]
    fn a_change_that_cannot_be_finished_still_succeeds_with_a_warning() {
        with_saved_list();

        let outcome = change_with(|old, new| {
            let outcome = rekey_list(old, new);
            std::fs::create_dir(data_file("pin.tmp")).unwrap();
            outcome
        })
        .unwrap();

        assert!(outcome.durability_warning.is_some());
        assert!(verify_pin(NEW).is_err(), "nothing is opened half settled");
        std::fs::remove_dir(data_file("pin.tmp")).unwrap();
        assert_only(NEW, OLD);
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn a_change_not_yet_durable_keeps_the_record_until_it_is() {
        with_saved_list();

        change_with(|old, new| {
            rekey_list(old, new).map(|outcome| RekeyOutcome {
                durability_warning: Some("not synced".to_string()),
                ..outcome
            })
        })
        .unwrap();

        assert!(pin_file().contains("previous"));
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_rekey_that_fails_after_replacing_the_list_keeps_the_new_pin() {
        with_saved_list();

        let outcome = change_with(|old, new| {
            rekey_list(old, new).unwrap();
            Err("late failure".to_string())
        })
        .unwrap();

        assert_eq!(
            outcome.durability_warning,
            Some(PinWarning::PinChangedWithError)
        );
        assert!(outcome.erase_warning.is_some());
        assert_only(NEW, OLD);
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn a_rekey_that_leaves_only_a_temporary_list_keeps_the_new_pin() {
        with_saved_list();

        change_with(|_, new| {
            leave_temporary_list(new);
            std::fs::remove_file(store().path()).unwrap();
            Err("replace failed".to_string())
        })
        .unwrap();

        assert_only(NEW, OLD);
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn a_rollback_that_cannot_be_written_is_finished_later() {
        with_saved_list();

        assert!(change_with(|_, _| {
            std::fs::create_dir(data_file("pin.tmp")).unwrap();
            Err("injected rekey failure".to_string())
        })
        .is_err());

        assert!(verify_pin(OLD).is_err());
        std::fs::remove_dir(data_file("pin.tmp")).unwrap();
        assert_only(OLD, NEW);
        assert_list_opens_with(OLD);
        clean_slate();
    }

    #[test]
    fn saving_the_list_settles_an_unresolved_change_first() {
        with_saved_list();
        interrupt_after(|_, _| {});

        tauri::async_runtime::block_on(crate::commands::vault::save_vault(
            targets().to_vec(),
            OLD.to_string(),
        ))
        .unwrap();

        assert_only(OLD, NEW);
        assert_list_opens_with(OLD);
        clean_slate();
    }

    #[test]
    fn a_running_change_is_not_settled_by_another_caller() {
        with_saved_list();
        let mut other = None;
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            change_with(|old, new| {
                other = Some(std::thread::spawn(|| verify_pin(NEW)));
                // Time for the other caller to get in the way if it can.
                std::thread::sleep(std::time::Duration::from_millis(500));
                rekey_list(old, new).unwrap();
                panic!("interrupted")
            })
        }));
        assert!(stopped.is_err());

        assert!(other.unwrap().join().unwrap().unwrap());
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_second_change_during_an_unresolved_one() {
        const THIRD: &str = "333333";
        with_saved_list();
        interrupt_after(|_, _| {});
        assert!(change_pin(NEW.to_string(), THIRD.to_string()).is_err());
        change_pin(OLD.to_string(), THIRD.to_string()).unwrap();
        assert_only(THIRD, OLD);
        assert_list_opens_with(THIRD);

        with_saved_list();
        interrupt_after(|old, new| {
            rekey_list(old, new).unwrap();
        });
        assert!(change_pin(OLD.to_string(), THIRD.to_string()).is_err());
        change_pin(NEW.to_string(), THIRD.to_string()).unwrap();
        assert_only(THIRD, NEW);
        assert_list_opens_with(THIRD);
        clean_slate();
    }

    #[test]
    fn removing_the_pin_during_an_unresolved_change() {
        with_saved_list();
        interrupt_after(|_, _| {});

        assert!(disable_pin(NEW).is_err());
        disable_pin(OLD).unwrap();

        assert!(!has_pin());
        assert!(!data_file("pin.json").exists());
        clean_slate();
    }

    #[test]
    fn reset_during_an_unresolved_change() {
        with_saved_list();
        interrupt_after(|_, _| {});

        reset_app_without_pin().unwrap();

        assert!(!has_pin());
        assert!(!data_file("pin.json").exists());
        assert!(!crate::vault::storage::exists());
        setup_pin(None, NEW).unwrap();
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_leftover_temporary_pin_file_is_ignored() {
        with_saved_list();
        std::fs::write(data_file("pin.tmp"), "{\"pin_ha").unwrap();

        change_pin(OLD.to_string(), NEW.to_string()).unwrap();

        assert_only(NEW, OLD);
        assert!(!data_file("pin.tmp").exists());
        clean_slate();
    }

    fn hashes_in(path: &std::path::Path, hash: &str) -> bool {
        std::fs::read(path).is_ok_and(|bytes| {
            bytes
                .windows(hash.len())
                .any(|window| window == hash.as_bytes())
        })
    }

    #[test]
    fn a_new_hash_that_is_in_place_but_not_synced_counts_as_changed() {
        clean_slate();
        setup_pin(None, OLD).unwrap();
        config::faults::PIN_SYNC_FAILS.set(true);

        let outcome = change_pin(OLD.to_string(), NEW.to_string());

        config::faults::PIN_SYNC_FAILS.set(false);
        assert!(outcome.unwrap().durability_warning.is_some());
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_first_pin_that_is_in_place_but_not_synced_counts_as_set() {
        clean_slate();
        config::faults::PIN_SYNC_FAILS.set(true);

        let outcome = setup_pin(None, OLD);

        config::faults::PIN_SYNC_FAILS.set(false);
        assert!(outcome.is_ok());
        assert_only(OLD, NEW);
        clean_slate();
    }

    #[test]
    fn a_record_that_is_not_synced_leaves_the_old_pin_and_the_list() {
        with_saved_list();
        config::faults::PIN_SYNC_FAILS.set(true);

        let outcome = change_with(|_, _| panic!("the list must not be re-encrypted"));

        config::faults::PIN_SYNC_FAILS.set(false);
        assert!(outcome.is_err());
        assert_only(OLD, NEW);
        assert_list_opens_with(OLD);
        clean_slate();
    }

    #[test]
    fn a_rollback_that_cannot_be_written_without_a_list_counts_as_changed() {
        clean_slate();
        setup_pin(None, OLD).unwrap();

        let outcome = change_with(|_, _| {
            std::fs::create_dir(data_file("pin.tmp")).unwrap();
            Err("injected rekey failure".to_string())
        });

        std::fs::remove_dir(data_file("pin.tmp")).unwrap();
        assert!(outcome.unwrap().durability_warning.is_some());
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_late_rekey_failure_that_cannot_be_settled_yet_counts_as_changed() {
        with_saved_list();

        let outcome = change_with(|old, new| {
            rekey_list(old, new).unwrap();
            std::fs::create_dir(data_file("pin.tmp")).unwrap();
            Err("late failure".to_string())
        });

        std::fs::remove_dir(data_file("pin.tmp")).unwrap();
        assert!(outcome.unwrap().erase_warning.is_some());
        assert_only(NEW, OLD);
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn a_new_list_that_cannot_be_synced_keeps_the_record() {
        with_saved_list();
        interrupt_after(|old, new| {
            rekey_list(old, new).unwrap();
        });
        config::faults::LIST_SYNC_FAILS.set(true);

        let accepted = verify_pin(NEW);
        let rejected = verify_pin(OLD);

        config::faults::LIST_SYNC_FAILS.set(false);
        assert!(accepted.unwrap());
        assert!(!rejected.unwrap());
        assert!(pin_file().contains("previous"));
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn a_save_during_a_change_waits_for_it() {
        with_saved_list();
        let mut save = None;

        change_with(|old, new| {
            save = Some(std::thread::spawn(|| {
                tauri::async_runtime::block_on(crate::commands::vault::save_vault(
                    targets().to_vec(),
                    NEW.to_string(),
                ))
            }));
            // Time for the save to get in the way if it can.
            std::thread::sleep(std::time::Duration::from_millis(500));
            assert!(!save.as_ref().unwrap().is_finished());
            rekey_list(old, new)
        })
        .unwrap();

        save.unwrap().join().unwrap().unwrap();
        assert_only(NEW, OLD);
        assert_list_opens_with(NEW);
        clean_slate();
    }

    #[test]
    fn a_reset_that_stopped_after_removing_the_list() {
        with_saved_list();
        interrupt_after(|_, _| {});
        crate::vault::storage::clear().unwrap();

        assert_only(NEW, OLD);
        reset_app_without_pin().unwrap();
        assert!(!has_pin());
        clean_slate();
    }

    #[test]
    fn disabling_that_stops_after_removing_the_pin_leaves_no_pin() {
        with_saved_list();
        interrupt_after(|_, _| {});
        let _ = std::fs::remove_file(data_file("pin_enabled"));
        std::fs::create_dir(data_file("pin_enabled")).unwrap();

        assert!(disable_pin(OLD).is_err());

        std::fs::remove_dir(data_file("pin_enabled")).unwrap();
        assert!(!has_pin());
        assert!(!crate::vault::storage::exists());
        setup_pin(None, NEW).unwrap();
        assert_only(NEW, OLD);
        clean_slate();
    }

    #[test]
    fn removing_the_pin_erases_every_copy_of_the_hashes() {
        with_saved_list();
        interrupt_after(|_, _| {});
        let new_hash = config::load_pin_hash().unwrap().unwrap();
        let kept = data_file("kept.json");
        let _ = std::fs::remove_file(&kept);
        std::fs::hard_link(data_file("pin.json"), &kept).unwrap();
        let tmp = data_file("pin.tmp");
        std::fs::write(&tmp, pin_file()).unwrap();
        let leftover = data_file(".pin.json.erase-1-2-3.tmp");
        std::fs::write(&leftover, pin_file()).unwrap();

        reset_app_without_pin().unwrap();

        assert!(!hashes_in(&kept, &new_hash), "pin.json was not overwritten");
        assert!(!tmp.exists());
        assert!(!leftover.exists());
        std::fs::remove_file(kept).unwrap();
        clean_slate();
    }

    #[test]
    fn a_temporary_pin_file_that_cannot_be_erased_does_not_fail_a_reset() {
        with_saved_list();
        std::fs::create_dir(data_file("pin.tmp")).unwrap();

        reset_app_without_pin().unwrap();

        assert!(!has_pin());
        clean_slate();
    }

    #[test]
    fn the_lockout_file_is_replaced_without_overwriting_it() {
        clean_slate();
        let state = |failed_attempts| config::LockoutState {
            failed_attempts,
            lockout_until_unix: None,
        };
        config::save_lockout_state(&state(1)).unwrap();
        let kept = data_file("kept.json");
        let _ = std::fs::remove_file(&kept);
        std::fs::hard_link(data_file("lockout.json"), &kept).unwrap();

        config::save_lockout_state(&state(2)).unwrap();

        assert!(hashes_in(&kept, "\"failed_attempts\": 1"));
        std::fs::remove_file(kept).unwrap();
        clean_slate();
    }

    #[test]
    fn a_replaced_pin_hash_is_overwritten() {
        clean_slate();
        setup_pin(None, OLD).unwrap();
        let old_hash = config::load_pin_hash().unwrap().unwrap();
        let kept = data_file("kept.json");
        let _ = std::fs::remove_file(&kept);
        std::fs::hard_link(data_file("pin.json"), &kept).unwrap();

        change_pin(OLD.to_string(), NEW.to_string()).unwrap();

        assert!(!hashes_in(&kept, &old_hash));
        std::fs::remove_file(kept).unwrap();
        clean_slate();
    }

    #[test]
    fn a_rollback_that_is_in_place_but_not_synced_reports_only_the_rekey_error() {
        for saved_list in [false, true] {
            clean_slate();
            setup_pin(None, OLD).unwrap();
            if saved_list {
                store().save_v2(&targets(), OLD).unwrap();
            }

            let error = change_with(|_, _| {
                config::faults::PIN_SYNC_FAILS.set(true);
                Err("injected rekey failure".to_string())
            });

            config::faults::PIN_SYNC_FAILS.set(false);
            assert_eq!(error.unwrap_err(), "injected rekey failure");
            assert_only(OLD, NEW);
        }
        clean_slate();
    }
}
