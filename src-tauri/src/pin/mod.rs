// src-tauri/src/pin/mod.rs

pub mod config;

use crate::vault::storage::{EraseWarning, RekeyOutcome};
use bcrypt::{hash, verify, DEFAULT_COST};
use serde::Serialize;
use std::sync::{LazyLock, Mutex};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinChangeOutcome {
    pub durability_warning: Option<String>,
    pub erase_warning: Option<EraseWarning>,
}

static PIN_STATE: LazyLock<Mutex<PinState>> = LazyLock::new(|| Mutex::new(PinState::new()));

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
pub fn setup_pin(old_pin: Option<&str>, new_pin: &str) -> Result<(), String> {
    if config::load_pin_hash()?.is_some() {
        let old = old_pin.ok_or_else(|| "Old PIN required to replace existing PIN".to_string())?;
        if !verify_pin(old)? {
            return Err("Old PIN is incorrect".to_string());
        }
    }

    validate_pin_format(new_pin)?;

    let hashed = hash(new_pin, DEFAULT_COST).map_err(|e| format!("Failed to hash PIN: {}", e))?;
    config::save_pin_hash(&hashed)?;

    // Successful setup clears any prior lockout state.
    let mut guard = PIN_STATE
        .lock()
        .map_err(|e| format!("Lock poisoned: {}", e))?;
    *guard = PinState::new();
    config::clear_lockout_state()?;

    Ok(())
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

    let stored_hash = config::load_pin_hash()?;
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
/// vault is re-encrypted, then restored if rekeying fails so the user can
/// still unlock with the old PIN.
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
    let old_hash = config::load_pin_hash()?.ok_or_else(|| "No PIN configured".to_string())?;
    // Step 1: write new hash (after verifying old PIN matches).
    setup_pin(Some(&old_pin), &new_pin)?;
    // Step 2: rekey vault to new PIN.
    let outcome = match rekey(&old_pin, &new_pin) {
        Ok(outcome) => outcome,
        Err(rekey_error) => {
            if let Err(rollback_error) = config::save_pin_hash(&old_hash) {
                return Err(format!(
                    "PIN rekey failed: {rekey_error}; PIN hash rollback failed: {rollback_error}"
                ));
            }
            return Err(rekey_error);
        }
    };
    Ok(PinChangeOutcome {
        durability_warning: outcome.durability_warning,
        erase_warning: outcome.erase_warning,
    })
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
            outcome.durability_warning.as_deref(),
            Some("durability sync failed after commit")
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
}
