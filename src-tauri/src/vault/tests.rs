use super::crypto;
#[cfg(windows)]
use super::storage::ProductionVaultIo;
use super::storage::{
    EraseWarning, FaultInjectingVaultIo, ProductionVaultIo as RealIo, VaultIo, VaultIoFailure,
    VaultPayloadV2, VaultStore,
};
use crate::commands::shred::validate_targets;
use knockknock_engine::erase::EraseSteps;
use knockknock_engine::shredder::root_execution::types::{
    TargetAvailability, TargetKind, VaultError, VaultSchemaSource, VaultTarget,
};
use serde::Serialize;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

fn store() -> (TempDir, VaultStore) {
    let tempdir = tempfile::tempdir().expect("temporary vault directory");
    let path = tempdir.path().join("vault.json");
    (tempdir, VaultStore::at(path))
}

fn write_encrypted<T: Serialize>(store: &VaultStore, pin: &str, payload: &T) {
    let plaintext = serde_json::to_vec(payload).expect("serialize payload");
    write_encrypted_bytes(store, pin, &plaintext);
}

fn write_encrypted_bytes(store: &VaultStore, pin: &str, plaintext: &[u8]) {
    let encrypted = crypto::encrypt(plaintext, pin).expect("encrypt payload");
    let file = json!({
        "version": encrypted.version,
        "salt": encrypted.salt,
        "nonce": encrypted.nonce,
        "ciphertext": encrypted.ciphertext,
    });
    fs::write(
        store.path(),
        serde_json::to_vec(&file).expect("serialize vault file"),
    )
    .expect("write vault fixture");
}

fn v2_target(path: impl Into<String>, kind: TargetKind) -> VaultTarget {
    VaultTarget {
        path: path.into(),
        kind,
    }
}

/// Encrypted with the v0.6.0 tag (`aa1726c`): payload
/// `["legacy-file.txt","legacy-dir"]` under PIN `123456`.
const V0_6_0_VAULT_V1: &str = r#"{"ciphertext":[12,188,34,176,210,102,187,134,40,19,207,20,14,188,89,204,65,57,170,212,28,216,63,197,216,47,103,110,77,204,156,177,97,98,77,62,50,55,17,94,96,198,34,254,130,236,105,101],"nonce":[128,221,82,231,40,140,149,155,51,77,94,14],"salt":[180,115,144,86,43,39,108,10,172,218,168,49,11,21,153,182],"version":1}"#;

/// Encrypted with the v0.6.0 tag (`aa1726c`): payload
/// `{"schema_version":2,"targets":[{"path":"known-file.txt","kind":"file"}]}`
/// under PIN `123456`.
const V0_6_0_VAULT_V2: &str = r#"{"ciphertext":[181,224,118,31,157,25,33,16,20,202,71,36,101,207,152,51,98,58,9,145,76,115,112,175,138,137,31,106,171,232,251,100,121,90,104,143,72,48,101,226,103,141,74,63,103,199,220,75,23,105,246,39,113,217,112,156,123,14,53,32,104,35,49,82,0,235,241,238,24,69,104,76,91,248,198,126,147,188,169,26,5,207,38,11,65,167,115,238],"nonce":[169,145,30,113,150,161,92,174,169,35,11,142],"salt":[193,117,47,198,153,213,200,100,160,65,100,164,167,9,170,99],"version":1}"#;

#[test]
fn loads_v0_6_0_vault_fixtures_unchanged() {
    let (_tempdir, store) = store();
    fs::write(store.path(), V0_6_0_VAULT_V1).expect("write v0.6.0 V1 fixture");
    let before = fs::read(store.path()).expect("read fixture before load");
    let loaded = store.load("123456").expect("load v0.6.0 V1 vault");
    let after = fs::read(store.path()).expect("read fixture after load");
    assert_eq!(loaded.source_schema, VaultSchemaSource::V1);
    assert!(loaded.migration_required);
    assert_eq!(
        loaded.targets,
        vec![
            v2_target("legacy-file.txt", TargetKind::UnknownLegacy),
            v2_target("legacy-dir", TargetKind::UnknownLegacy),
        ]
    );
    assert_eq!(before, after, "loading must not rewrite the vault");

    fs::write(store.path(), V0_6_0_VAULT_V2).expect("write v0.6.0 V2 fixture");
    let before = fs::read(store.path()).expect("read fixture before load");
    let loaded = store.load("123456").expect("load v0.6.0 V2 vault");
    let after = fs::read(store.path()).expect("read fixture after load");
    assert_eq!(loaded.source_schema, VaultSchemaSource::V2);
    assert!(!loaded.migration_required);
    assert_eq!(
        loaded.targets,
        vec![v2_target("known-file.txt", TargetKind::File)]
    );
    assert_eq!(before, after, "loading must not rewrite the vault");
}

#[test]
fn decodes_v1_strings_as_unknown_legacy_and_requires_migration() {
    let (_tempdir, store) = store();
    let legacy = vec!["legacy-file.txt".to_string(), "legacy-dir".to_string()];
    write_encrypted(&store, "123456", &legacy);

    let loaded = store.load("123456").expect("decode V1 vault");

    assert_eq!(loaded.source_schema, VaultSchemaSource::V1);
    assert!(loaded.migration_required);
    assert_eq!(
        loaded.targets,
        legacy
            .into_iter()
            .map(|path| v2_target(path, TargetKind::UnknownLegacy))
            .collect::<Vec<_>>()
    );
}

#[test]
fn decodes_v2_payload_without_migration() {
    let (_tempdir, store) = store();
    let payload = VaultPayloadV2 {
        schema_version: 2,
        targets: vec![v2_target("known-file.txt", TargetKind::File)],
    };
    write_encrypted(&store, "123456", &payload);
    let before = fs::read(store.path()).expect("read V2 ciphertext before load");

    let loaded = store.load("123456").expect("decode V2 vault");
    let after = fs::read(store.path()).expect("read V2 ciphertext after load");

    assert_eq!(loaded.source_schema, VaultSchemaSource::V2);
    assert!(!loaded.migration_required);
    assert_eq!(loaded.targets, payload.targets);
    assert_eq!(before, after);
}

#[test]
fn wrong_pin_returns_crypto_error_without_writing() {
    let (_tempdir, store) = store();
    write_encrypted(&store, "correct", &vec!["legacy.txt".to_string()]);
    let before = fs::read(store.path()).expect("read ciphertext before load");

    let error = store.load("wrong").expect_err("wrong PIN must fail");
    let after = fs::read(store.path()).expect("read ciphertext after load");

    assert!(matches!(error, VaultError::Crypto(_)));
    assert_eq!(before, after);
}

#[test]
fn corrupt_ciphertext_returns_crypto_error_without_writing() {
    let (_tempdir, store) = store();
    write_encrypted(&store, "123456", &vec!["legacy.txt".to_string()]);
    let mut file: serde_json::Value =
        serde_json::from_slice(&fs::read(store.path()).expect("read vault fixture"))
            .expect("parse vault fixture");
    file["ciphertext"] = json!([0, 1, 2, 3]);
    fs::write(
        store.path(),
        serde_json::to_vec(&file).expect("serialize corrupt fixture"),
    )
    .expect("write corrupt fixture");
    let before = fs::read(store.path()).expect("read corrupt ciphertext before load");

    let error = store
        .load("123456")
        .expect_err("corrupt ciphertext must fail");
    let after = fs::read(store.path()).expect("read corrupt ciphertext after load");

    assert!(matches!(error, VaultError::Crypto(_)));
    assert_eq!(before, after);
}

#[test]
fn malformed_outer_json_preserves_ciphertext_without_writing() {
    let (_tempdir, store) = store();
    fs::write(store.path(), b"{ malformed outer json").expect("write malformed vault");
    let before = fs::read(store.path()).expect("read malformed vault before load");

    let error = store
        .load("123456")
        .expect_err("malformed outer JSON must fail");
    let after = fs::read(store.path()).expect("read malformed vault after load");

    assert!(matches!(error, VaultError::Decode(_)));
    assert_eq!(before, after);
}

#[test]
fn authenticated_invalid_payload_preserves_ciphertext_without_writing() {
    let (_tempdir, store) = store();
    write_encrypted_bytes(&store, "123456", b"authenticated but not JSON");
    let before = fs::read(store.path()).expect("read invalid payload before load");

    let error = store
        .load("123456")
        .expect_err("authenticated invalid payload must fail");
    let after = fs::read(store.path()).expect("read invalid payload after load");

    assert!(matches!(error, VaultError::Decode(_)));
    assert_eq!(before, after);
}

#[test]
fn unknown_schema_returns_error_without_writing() {
    let (_tempdir, store) = store();
    let payload = json!({ "schema_version": 99, "targets": [] });
    write_encrypted(&store, "123456", &payload);
    let before = fs::read(store.path()).expect("read ciphertext before load");

    let error = store.load("123456").expect_err("unknown schema must fail");
    let after = fs::read(store.path()).expect("read ciphertext after load");

    assert!(matches!(error, VaultError::UnsupportedSchema(99)));
    assert_eq!(before, after);
}

#[test]
fn validates_existing_and_missing_legacy_roots_without_following_links() {
    let (_tempdir, store) = store();
    // Not the system temp folder: on macOS that is a protected location.
    let targets =
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary target directory");
    let existing_file = targets.path().join("existing.txt");
    let existing_dir = targets.path().join("existing-dir");
    let missing = targets.path().join("missing.txt");
    fs::write(&existing_file, b"data").expect("existing file");
    fs::create_dir(&existing_dir).expect("existing directory");

    let legacy = vec![
        existing_file.to_string_lossy().into_owned(),
        existing_dir.to_string_lossy().into_owned(),
        missing.to_string_lossy().into_owned(),
    ];
    write_encrypted(&store, "123456", &legacy);
    let loaded = store.load("123456").expect("decode legacy roots");
    assert_eq!(loaded.source_schema, VaultSchemaSource::V1);
    assert!(loaded.migration_required);

    let metadata = validate_targets(loaded.targets).expect("validate legacy roots");

    assert_eq!(metadata.len(), 3);
    assert_eq!(metadata[0].kind, TargetKind::File);
    assert_eq!(metadata[0].availability, TargetAvailability::Ready);
    assert_eq!(metadata[1].kind, TargetKind::Directory);
    assert_eq!(metadata[1].availability, TargetAvailability::Ready);
    assert_eq!(metadata[2].kind, TargetKind::UnknownLegacy);
    assert_eq!(metadata[2].availability, TargetAvailability::Blocked);
}

#[test]
fn preserves_known_v2_kinds_for_missing_roots() {
    let (_tempdir, store) = store();
    let targets = vec![
        v2_target(
            store
                .path()
                .with_file_name("missing-file")
                .to_string_lossy()
                .into_owned(),
            TargetKind::File,
        ),
        v2_target(
            store
                .path()
                .with_file_name("missing-directory")
                .to_string_lossy()
                .into_owned(),
            TargetKind::Directory,
        ),
        v2_target(
            store
                .path()
                .with_file_name("missing-link")
                .to_string_lossy()
                .into_owned(),
            TargetKind::Link,
        ),
    ];

    let metadata = validate_targets(targets).expect("validate missing V2 roots");

    assert_eq!(metadata.len(), 3);
    assert_eq!(metadata[0].kind, TargetKind::File);
    assert_eq!(metadata[0].availability, TargetAvailability::Missing);
    assert_eq!(metadata[1].kind, TargetKind::Directory);
    assert_eq!(metadata[1].availability, TargetAvailability::Missing);
    assert_eq!(metadata[2].kind, TargetKind::Link);
    assert_eq!(metadata[2].availability, TargetAvailability::Missing);
}

#[cfg(windows)]
#[test]
fn blocks_relative_protected_and_network_roots() {
    let (_tempdir, store) = store();
    let targets = vec![
        v2_target("relative-root", TargetKind::File),
        v2_target(r"C:\Windows", TargetKind::Directory),
        v2_target(r"\\server\share\root", TargetKind::File),
    ];
    let payload = VaultPayloadV2 {
        schema_version: 2,
        targets,
    };
    write_encrypted(&store, "123456", &payload);
    let before = fs::read(store.path()).expect("read V2 ciphertext before validation");
    let loaded = store.load("123456").expect("decode V2 roots");
    let metadata = validate_targets(loaded.targets).expect("validate mismatched roots");
    let after = fs::read(store.path()).expect("read V2 ciphertext after validation");

    assert_eq!(metadata.len(), 3);
    assert_eq!(metadata[0].availability, TargetAvailability::Blocked);
    assert_eq!(metadata[0].kind, TargetKind::File);
    assert_eq!(
        metadata[0].reason.as_deref(),
        Some("Relative paths are not safe execution roots")
    );
    assert_eq!(metadata[1].availability, TargetAvailability::Blocked);
    assert_eq!(metadata[1].kind, TargetKind::Directory);
    assert!(metadata[1]
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("System file protected")));
    assert_eq!(metadata[2].availability, TargetAvailability::Blocked);
    assert_eq!(metadata[2].kind, TargetKind::File);
    assert_eq!(
        metadata[2].reason.as_deref(),
        Some("Network roots are not safe execution roots")
    );
    assert_eq!(before, after);
}

#[test]
fn returns_one_metadata_record_per_input_root() {
    let (_tempdir, _store) = store();
    let targets = vec![
        v2_target("one", TargetKind::File),
        v2_target("two", TargetKind::Directory),
        v2_target("three", TargetKind::Link),
        v2_target("four", TargetKind::UnknownLegacy),
    ];

    let metadata = validate_targets(targets.clone()).expect("validate roots");

    assert_eq!(metadata.len(), targets.len());
    assert_eq!(
        metadata
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        targets
            .iter()
            .map(|target| target.path.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn fault_injecting_vault_io_covers_atomic_write_operations() {
    let (_tempdir, store) = store();
    let temporary_path = store.path().with_extension("tmp");
    let operations = [
        VaultIoFailure::CreateTemp,
        VaultIoFailure::WriteTemp,
        VaultIoFailure::SyncTemp,
        VaultIoFailure::Replace,
        VaultIoFailure::ReplaceExisting,
        VaultIoFailure::SyncParent,
        VaultIoFailure::CleanupTemp,
    ];
    // Overwrite and RenameErase are erase steps, covered by their own tests.

    for operation in operations {
        let adapter = FaultInjectingVaultIo::failing_at(operation);
        let error = match operation {
            VaultIoFailure::CreateTemp => adapter
                .create_temp(&temporary_path)
                .expect_err("create fault should fail"),
            VaultIoFailure::WriteTemp => {
                let mut file = fs::File::create(&temporary_path).expect("temporary fixture");
                adapter
                    .write_temp(&mut file, &temporary_path, b"data")
                    .expect_err("write fault should fail")
            }
            VaultIoFailure::SyncTemp => {
                let file = fs::File::create(&temporary_path).expect("temporary fixture");
                adapter
                    .sync_temp(&file, &temporary_path)
                    .expect_err("sync fault should fail")
            }
            VaultIoFailure::Replace => adapter
                .replace(&temporary_path, store.path())
                .expect_err("replace fault should fail"),
            VaultIoFailure::ReplaceExisting => adapter
                .replace_existing(&temporary_path, store.path())
                .expect_err("existing replacement fault should fail"),
            VaultIoFailure::SyncParent => adapter
                .sync_parent(store.path())
                .expect_err("parent sync fault should fail"),
            VaultIoFailure::CleanupTemp => adapter
                .cleanup_temp(&temporary_path)
                .expect_err("cleanup fault should fail"),
            VaultIoFailure::Overwrite
            | VaultIoFailure::RenameErase
            | VaultIoFailure::RenameLeftover => unreachable!(),
        };
        assert!(matches!(error, VaultError::Io { .. }));
        let _ = fs::remove_file(&temporary_path);
    }
}

fn assert_no_temporary_files(tempdir: &TempDir) {
    let entries = fs::read_dir(tempdir.path())
        .expect("read temporary vault directory")
        .map(|entry| entry.expect("read temporary vault entry").file_name())
        .collect::<Vec<_>>();
    assert_eq!(entries, vec![std::ffi::OsString::from("vault.json")]);
}

fn all_target_kinds() -> Vec<VaultTarget> {
    vec![
        v2_target("C:\\vault\\file.txt", TargetKind::File),
        v2_target("C:\\vault\\directory", TargetKind::Directory),
        v2_target("C:\\vault\\link", TargetKind::Link),
        v2_target("C:\\vault\\legacy", TargetKind::UnknownLegacy),
    ]
}

#[test]
fn save_v2_publishes_and_round_trips_all_target_kinds() {
    let (tempdir, store) = store();
    let targets = all_target_kinds();

    store.save_v2(&targets, "123456").expect("publish V2 vault");

    let loaded = store.load("123456").expect("load published V2 vault");
    assert_eq!(loaded.source_schema, VaultSchemaSource::V2);
    assert!(!loaded.migration_required);
    assert_eq!(loaded.targets, targets);
    assert_no_temporary_files(&tempdir);
}

#[test]
fn rekey_preserves_v2_target_kinds() {
    let (_tempdir, store) = store();
    let targets = all_target_kinds();

    store
        .save_v2(&targets, "old-pin")
        .expect("publish V2 vault before rekey");
    store.rekey("old-pin", "new-pin").expect("rekey V2 vault");

    let loaded = store.load("new-pin").expect("load rekeyed V2 vault");
    assert_eq!(loaded.targets, targets);
    assert!(store.load("old-pin").is_err());
}

#[test]
fn rekey_propagates_load_failure() {
    let (_tempdir, store) = store();
    write_encrypted_bytes(&store, "old-pin", b"authenticated but invalid payload");

    let error = store
        .rekey("old-pin", "new-pin")
        .expect_err("rekey must propagate load failures");

    assert!(matches!(error, VaultError::Decode(_)));
}

#[test]
fn rekey_sync_parent_failure_reports_commit_and_keeps_new_pin_accessible() {
    let (_tempdir, store) = store();
    let targets = all_target_kinds();
    store
        .save_v2(&targets, "old-pin")
        .expect("publish V2 vault before rekey");
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::SyncParent);

    let outcome = store
        .rekey_with_io("old-pin", "new-pin", &adapter)
        .expect("post-replacement sync failure is a committed outcome");

    assert!(outcome
        .durability_warning
        .as_deref()
        .is_some_and(|warning| warning.contains("durability sync failed")));
    assert_eq!(store.load("new-pin").unwrap().targets, targets);
    assert!(store.load("old-pin").is_err());
}

#[test]
fn save_v2_replaces_existing_ciphertext_atomically() {
    let (tempdir, store) = store();
    let first = vec![v2_target("first", TargetKind::File)];
    let second = all_target_kinds();

    store
        .save_v2(&first, "123456")
        .expect("publish first V2 vault");
    let previous_ciphertext = fs::read(store.path()).expect("read first ciphertext");

    store
        .save_v2(&second, "123456")
        .expect("replace existing V2 vault");

    let current_ciphertext = fs::read(store.path()).expect("read replacement ciphertext");
    let loaded = store.load("123456").expect("load replacement V2 vault");
    assert_ne!(current_ciphertext, previous_ciphertext);
    assert_eq!(loaded.targets, second);
    assert_no_temporary_files(&tempdir);
}

#[test]
fn save_v2_faults_preserve_previous_ciphertext_and_cleanup_temp() {
    let (tempdir, store) = store();
    let previous = vec![v2_target("previous", TargetKind::File)];
    let replacement = all_target_kinds();
    store
        .save_v2(&previous, "123456")
        .expect("publish previous V2 vault");

    for failure in [
        VaultIoFailure::WriteTemp,
        VaultIoFailure::SyncTemp,
        VaultIoFailure::ReplaceExisting,
    ] {
        let before = fs::read(store.path()).expect("read ciphertext before injected failure");
        let adapter = FaultInjectingVaultIo::failing_at(failure);
        let error = store
            .save_v2_with_io(&replacement, "123456", &adapter)
            .expect_err("fault-injected save must fail");
        let after = fs::read(store.path()).expect("read ciphertext after injected failure");

        assert!(matches!(
            error,
            VaultError::Io { .. } | VaultError::Sync { .. } | VaultError::Replace { .. }
        ));
        assert_eq!(before, after);
        assert_no_temporary_files(&tempdir);
    }
}

#[test]
fn save_v2_first_publication_failure_leaves_no_vault_or_temp_file() {
    let (tempdir, store) = store();
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::Replace);

    let error = store
        .save_v2_with_io(&all_target_kinds(), "123456", &adapter)
        .expect_err("fault-injected first publication must fail");

    assert!(matches!(error, VaultError::Io { .. }));
    assert!(!store.path().exists());
    assert!(fs::read_dir(tempdir.path())
        .expect("read temporary vault directory")
        .next()
        .is_none());
}

#[test]
fn save_v2_surfaces_cleanup_failure_without_masking_primary_failure() {
    let (tempdir, store) = store();
    store
        .save_v2(&[v2_target("previous", TargetKind::File)], "123456")
        .expect("publish previous V2 vault");
    let before = fs::read(store.path()).expect("read ciphertext before injected failures");
    let adapter = FaultInjectingVaultIo::failing_at_operations(&[
        VaultIoFailure::WriteTemp,
        VaultIoFailure::CleanupTemp,
    ]);

    let error = store
        .save_v2_with_io(&all_target_kinds(), "123456", &adapter)
        .expect_err("primary and cleanup failures must fail");
    let after = fs::read(store.path()).expect("read ciphertext after injected failures");
    let message = error.to_string();

    assert!(message.contains("fault at WriteTemp"));
    assert!(message.contains("fault at CleanupTemp"));
    assert_eq!(before, after);
    assert_eq!(
        fs::read_dir(tempdir.path())
            .expect("read temporary vault directory")
            .count(),
        2
    );
}

#[cfg(windows)]
#[test]
fn replace_file_windows_invalid_source_preserves_ciphertext() {
    let (tempdir, store) = store();
    store
        .save_v2(&[v2_target("previous", TargetKind::File)], "123456")
        .expect("publish previous V2 vault");
    let before = fs::read(store.path()).expect("read ciphertext before invalid replacement");
    let invalid_source = store.path().with_file_name("missing-replacement.tmp");
    let adapter = ProductionVaultIo;

    let error = adapter
        .replace_existing(&invalid_source, store.path())
        .expect_err("ReplaceFileW must reject missing replacement source");
    let after = fs::read(store.path()).expect("read ciphertext after invalid replacement");

    assert!(matches!(error, VaultError::Replace { .. }));
    assert_eq!(before, after);
    assert_no_temporary_files(&tempdir);
}

const PIN: &str = "123456";

fn list(name: &str) -> Vec<VaultTarget> {
    vec![v2_target(name, TargetKind::File)]
}

fn file_names(tempdir: &TempDir) -> Vec<String> {
    let mut names = fs::read_dir(tempdir.path())
        .expect("read vault directory")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn loaded(store: &VaultStore) -> Vec<VaultTarget> {
    store
        .load(PIN)
        .expect("the vault must stay readable")
        .targets
}

/// A second name for the vault's current content, so a test can see what
/// happened to it after the vault name moved on.
struct Witness {
    _tempdir: TempDir,
    path: std::path::PathBuf,
    original: Vec<u8>,
}

impl Witness {
    fn of(store: &VaultStore) -> Self {
        let tempdir = tempfile::tempdir().expect("witness directory");
        let path = tempdir.path().join("witness");
        fs::hard_link(store.path(), &path).expect("hard link the vault");
        let original = fs::read(&path).expect("read original content");
        Self {
            _tempdir: tempdir,
            path,
            original,
        }
    }

    fn assert_overwritten(&self) {
        let now = fs::read(&self.path).expect("read witness");
        assert_eq!(now.len(), self.original.len(), "overwritten in place");
        assert_ne!(now, self.original, "old content must be overwritten");
    }

    fn assert_untouched(&self) {
        assert_eq!(fs::read(&self.path).expect("read witness"), self.original);
    }
}

#[test]
fn saving_an_empty_list_removes_the_vault_and_its_temporary_files() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    fs::write(tempdir.path().join(".vault.json.1.2.tmp"), b"leftover").unwrap();
    fs::write(tempdir.path().join("settings.json"), b"{}").unwrap();

    assert_eq!(store.save_v2(&[], PIN).unwrap(), None);

    assert_eq!(file_names(&tempdir), ["settings.json"]);
    assert!(loaded(&store).is_empty());
}

#[test]
fn saving_an_empty_list_without_a_vault_creates_nothing() {
    let (tempdir, store) = store();

    assert_eq!(store.save_v2(&[], PIN).unwrap(), None);

    assert!(file_names(&tempdir).is_empty());
}

#[test]
fn emptying_the_list_overwrites_the_old_content() {
    let (_tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let witness = Witness::of(&store);

    store.save_v2(&[], PIN).unwrap();

    witness.assert_overwritten();
}

#[test]
fn replacing_the_list_overwrites_the_old_content() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let witness = Witness::of(&store);

    assert_eq!(store.save_v2(&list("second"), PIN).unwrap(), None);

    witness.assert_overwritten();
    assert_eq!(loaded(&store), list("second"));
    assert_no_temporary_files(&tempdir);
}

#[test]
fn rekey_overwrites_the_content_under_the_old_pin() {
    let (_tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let witness = Witness::of(&store);

    let outcome = store.rekey(PIN, "654321").unwrap();

    assert_eq!(outcome.erase_warning, None);
    witness.assert_overwritten();
}

#[test]
fn clearing_overwrites_and_removes_the_vault() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let witness = Witness::of(&store);

    assert_eq!(store.clear().unwrap(), None);

    witness.assert_overwritten();
    assert!(file_names(&tempdir).is_empty());
}

#[test]
fn a_failed_erase_is_reported_and_retried_at_the_next_start() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let witness = Witness::of(&store);
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::Overwrite);

    let warning = store.save_v2_with_io(&[], PIN, &adapter).unwrap();

    assert_eq!(warning, Some(EraseWarning::SavedListEraseFailed));
    assert!(!store.path().exists());
    assert!(loaded(&store).is_empty());
    witness.assert_untouched();
    assert_eq!(file_names(&tempdir).len(), 1);
    assert_eq!(
        store.recover_with_io(&adapter).unwrap(),
        Some(EraseWarning::SavedListEraseFailed)
    );

    assert_eq!(store.recover().unwrap(), None);

    witness.assert_overwritten();
    assert!(file_names(&tempdir).is_empty());
}

/// A complete copy that a crash left behind must not bring a cleared list back.
fn store_with_temporary_copy() -> (TempDir, VaultStore) {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    fs::copy(store.path(), tempdir.path().join(".vault.json.1.2.tmp")).unwrap();
    (tempdir, store)
}

#[test]
fn a_temporary_copy_that_cannot_be_erased_never_restores_a_cleared_list() {
    let (tempdir, store) = store_with_temporary_copy();
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::Overwrite);

    let warning = store.clear_with_io(&adapter).unwrap();

    assert_eq!(warning, Some(EraseWarning::SavedListEraseFailed));
    assert_eq!(store.recover().unwrap(), None);
    assert!(loaded(&store).is_empty());
    assert!(file_names(&tempdir).is_empty());
}

/// The list is then reported as not removed, and stays the one in use.
#[test]
fn the_vault_is_kept_when_a_temporary_copy_cannot_be_retired() {
    for failure in [VaultIoFailure::RenameLeftover, VaultIoFailure::SyncParent] {
        let (tempdir, store) = store_with_temporary_copy();
        let adapter =
            FaultInjectingVaultIo::failing_at_operations(&[failure, VaultIoFailure::Overwrite]);

        assert!(store.save_v2_with_io(&[], PIN, &adapter).is_err());
        assert!(store.clear_with_io(&adapter).is_err());

        assert!(store.path().exists(), "{failure:?}");
        assert_eq!(store.recover().unwrap(), None);
        assert_eq!(loaded(&store), list("first"));
        assert_eq!(file_names(&tempdir), ["vault.json"]);
    }
}

#[test]
fn an_old_list_left_by_a_save_that_was_not_durable_is_reported_once() {
    let (_tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::SyncParent);
    assert!(store
        .save_v2_with_io(&list("second"), PIN, &adapter)
        .is_err());

    assert_eq!(
        store.save_v2(&list("third"), PIN).unwrap(),
        Some(EraseWarning::SavedListEraseFailed)
    );
    assert_eq!(store.save_v2(&list("fourth"), PIN).unwrap(), None);
}

#[test]
fn a_failed_erase_of_the_replaced_list_keeps_the_new_list() {
    let (_tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::Overwrite);

    let warning = store
        .save_v2_with_io(&list("second"), PIN, &adapter)
        .unwrap();

    assert_eq!(warning, Some(EraseWarning::SavedListEraseFailed));
    assert_eq!(loaded(&store), list("second"));
}

#[test]
fn a_vault_that_cannot_be_renamed_is_reported_and_stays_readable() {
    let (_tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let witness = Witness::of(&store);
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::RenameErase);

    assert!(store.save_v2_with_io(&[], PIN, &adapter).is_err());
    assert!(store.clear_with_io(&adapter).is_err());

    witness.assert_untouched();
    assert_eq!(loaded(&store), list("first"));
}

/// Overwriting before the new name is durable could leave an unreadable vault
/// after a power loss.
#[test]
fn nothing_is_overwritten_until_the_rename_is_durable() {
    for targets in [Vec::new(), list("second")] {
        let (_tempdir, store) = store();
        store.save_v2(&list("first"), PIN).unwrap();
        let witness = Witness::of(&store);
        let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::SyncParent);

        let result = store.save_v2_with_io(&targets, PIN, &adapter);

        if targets.is_empty() {
            assert_eq!(result.unwrap(), Some(EraseWarning::SavedListEraseFailed));
        } else {
            assert!(matches!(result, Err(VaultError::Committed { .. })));
        }
        witness.assert_untouched();
    }
}

#[cfg(unix)]
#[test]
fn erasing_does_not_write_through_a_link() {
    let (tempdir, store) = store();
    let outside = tempdir.path().join("outside");
    fs::write(&outside, b"not ours").unwrap();
    std::os::unix::fs::symlink(&outside, store.path()).unwrap();

    let warning = store.save_v2(&[], PIN).unwrap();

    assert_eq!(warning, Some(EraseWarning::SavedListEraseFailed));
    assert_eq!(fs::read(&outside).unwrap(), b"not ours");
}

#[test]
fn start_up_restores_a_complete_list_when_the_vault_is_missing() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    fs::rename(store.path(), tempdir.path().join(".vault.json.1.2.tmp")).unwrap();
    fs::write(tempdir.path().join(".vault.json.1.3.tmp"), b"half").unwrap();

    assert_eq!(store.recover().unwrap(), None);

    assert_eq!(loaded(&store), list("first"));
    assert_no_temporary_files(&tempdir);
}

#[test]
fn start_up_never_restores_a_list_that_was_being_erased() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    fs::rename(
        store.path(),
        tempdir.path().join(".vault.json.erase-1-2.tmp"),
    )
    .unwrap();

    assert_eq!(store.recover().unwrap(), None);

    assert!(file_names(&tempdir).is_empty());
}

/// Windows `ReplaceFileW` without a backup name can fail after the old file is
/// gone, with the new one still under its temporary name.
struct ReplaceLosesTheVault {
    rename_works: bool,
}

impl EraseSteps for ReplaceLosesTheVault {}

impl VaultIo for ReplaceLosesTheVault {
    fn create_temp(&self, path: &std::path::Path) -> Result<fs::File, VaultError> {
        RealIo.create_temp(path)
    }
    fn write_temp(
        &self,
        file: &mut fs::File,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), VaultError> {
        RealIo.write_temp(file, path, bytes)
    }
    fn sync_temp(&self, file: &fs::File, path: &std::path::Path) -> Result<(), VaultError> {
        RealIo.sync_temp(file, path)
    }
    fn replace(
        &self,
        temporary: &std::path::Path,
        vault: &std::path::Path,
    ) -> Result<(), VaultError> {
        if self.rename_works {
            RealIo.replace(temporary, vault)
        } else {
            Err(crashed())
        }
    }
    fn replace_existing(
        &self,
        _temporary: &std::path::Path,
        vault: &std::path::Path,
    ) -> Result<(), VaultError> {
        fs::remove_file(vault).unwrap();
        Err(crashed())
    }
    fn sync_parent(&self, vault: &std::path::Path) -> Result<(), VaultError> {
        RealIo.sync_parent(vault)
    }
    fn cleanup_temp(&self, temporary: &std::path::Path) -> Result<(), VaultError> {
        RealIo.cleanup_temp(temporary)
    }
}

#[test]
fn a_replace_that_loses_the_old_file_still_publishes_the_new_one() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();

    store
        .save_v2_with_io(
            &list("second"),
            PIN,
            &ReplaceLosesTheVault { rename_works: true },
        )
        .unwrap();

    assert_eq!(loaded(&store), list("second"));
    assert_no_temporary_files(&tempdir);
}

#[test]
fn a_replace_that_loses_the_old_file_keeps_the_temporary_copy() {
    let (_tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    let io = ReplaceLosesTheVault {
        rename_works: false,
    };

    assert!(store.save_v2_with_io(&list("second"), PIN, &io).is_err());
    assert_eq!(store.recover().unwrap(), None);

    assert_eq!(loaded(&store), list("second"));
}

fn crashed() -> VaultError {
    VaultError::Io {
        action: "simulated interruption",
        source: std::io::Error::other("interrupted"),
    }
}

/// Stops like a killed process at IO step `stop_at`: that step is left half
/// done and nothing after it runs.
struct CrashingIo {
    step: std::cell::Cell<usize>,
    stop_at: usize,
}

#[derive(PartialEq)]
enum Step {
    Run,
    Interrupted,
    Dead,
}

impl CrashingIo {
    fn at(stop_at: usize) -> Self {
        Self {
            step: std::cell::Cell::new(0),
            stop_at,
        }
    }

    fn next(&self) -> Step {
        let step = self.step.get();
        self.step.set(step + 1);
        match step.cmp(&self.stop_at) {
            std::cmp::Ordering::Less => Step::Run,
            std::cmp::Ordering::Equal => Step::Interrupted,
            std::cmp::Ordering::Greater => Step::Dead,
        }
    }

    fn interrupted(&self) -> bool {
        self.step.get() > self.stop_at
    }

    fn vault<T>(&self, run: impl FnOnce() -> Result<T, VaultError>) -> Result<T, VaultError> {
        if self.next() == Step::Run {
            run()
        } else {
            Err(crashed())
        }
    }

    fn fs<T>(&self, run: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
        if self.next() == Step::Run {
            run()
        } else {
            Err(std::io::Error::other("interrupted"))
        }
    }
}

impl EraseSteps for CrashingIo {
    fn rename(&self, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        self.fs(|| RealIo.rename(from, to))
    }
    fn sync_rename(&self, renamed: &std::path::Path) -> std::io::Result<()> {
        self.fs(|| RealIo.sync_rename(renamed))
    }
    fn overwrite(&self, file: &mut fs::File, path: &std::path::Path) -> std::io::Result<()> {
        match self.next() {
            Step::Run => RealIo.overwrite(file, path),
            step => {
                if step == Step::Interrupted {
                    use std::io::Write;
                    let half = file.metadata()?.len() as usize / 2;
                    file.write_all(&vec![0xAA; half])?;
                }
                Err(std::io::Error::other("interrupted"))
            }
        }
    }
    fn remove(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.fs(|| RealIo.remove(path))
    }
}

impl VaultIo for CrashingIo {
    fn create_temp(&self, path: &std::path::Path) -> Result<fs::File, VaultError> {
        self.vault(|| RealIo.create_temp(path))
    }
    fn write_temp(
        &self,
        file: &mut fs::File,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), VaultError> {
        match self.next() {
            Step::Run => RealIo.write_temp(file, path, bytes),
            step => {
                if step == Step::Interrupted {
                    use std::io::Write;
                    file.write_all(&bytes[..bytes.len() / 2]).unwrap();
                }
                Err(crashed())
            }
        }
    }
    fn sync_temp(&self, file: &fs::File, path: &std::path::Path) -> Result<(), VaultError> {
        self.vault(|| RealIo.sync_temp(file, path))
    }
    fn replace(
        &self,
        temporary: &std::path::Path,
        vault: &std::path::Path,
    ) -> Result<(), VaultError> {
        self.vault(|| RealIo.replace(temporary, vault))
    }
    fn replace_existing(
        &self,
        temporary: &std::path::Path,
        vault: &std::path::Path,
    ) -> Result<(), VaultError> {
        self.vault(|| RealIo.replace_existing(temporary, vault))
    }
    fn sync_parent(&self, vault: &std::path::Path) -> Result<(), VaultError> {
        self.vault(|| RealIo.sync_parent(vault))
    }
    fn cleanup_temp(&self, temporary: &std::path::Path) -> Result<(), VaultError> {
        self.vault(|| RealIo.cleanup_temp(temporary))
    }
}

/// Run `operation` once for every step it can be interrupted at, restart, and
/// require the list to be one of `allowed` with no other file left behind.
fn interrupt_everywhere(
    setup: impl Fn(&TempDir, &VaultStore),
    operation: impl Fn(&VaultStore, &CrashingIo),
    allowed: &[Vec<VaultTarget>],
) -> usize {
    for stop_at in 0.. {
        let (tempdir, store) = store();
        setup(&tempdir, &store);
        let io = CrashingIo::at(stop_at);

        operation(&store, &io);

        if !io.interrupted() {
            return stop_at;
        }
        // Readable even before the next start has tidied up.
        store
            .load(PIN)
            .expect("readable right after the interruption");
        // Starting up can be interrupted too.
        for restart_stop in 0..8 {
            let _ = store.recover_with_io(&CrashingIo::at(restart_stop));
            store
                .load(PIN)
                .expect("readable after an interrupted start");
        }
        store.recover().unwrap();
        let targets = loaded(&store);
        assert!(allowed.contains(&targets), "step {stop_at}: {targets:?}");
        assert!(
            file_names(&tempdir).iter().all(|name| name == "vault.json"),
            "step {stop_at}: {:?}",
            file_names(&tempdir)
        );
    }
    unreachable!()
}

#[test]
fn an_interrupted_replace_keeps_the_old_or_the_new_list() {
    let steps = interrupt_everywhere(
        |_, store| {
            store.save_v2(&list("first"), PIN).unwrap();
        },
        |store, io| {
            let _ = store.save_v2_with_io(&list("second"), PIN, io);
        },
        &[list("first"), list("second")],
    );
    // create, write, sync, replace, sync the rename, overwrite
    assert_eq!(steps, 6);
}

#[test]
fn an_interrupted_erase_leaves_the_old_list_or_an_empty_one() {
    let steps = interrupt_everywhere(
        |tempdir, store| {
            store.save_v2(&list("stale"), PIN).unwrap();
            fs::copy(store.path(), tempdir.path().join(".vault.json.1.2.tmp")).unwrap();
            store.save_v2(&list("first"), PIN).unwrap();
        },
        |store, io| {
            let _ = store.save_v2_with_io(&[], PIN, io);
        },
        &[list("first"), Vec::new()],
    );
    // stale file and vault alike: rename, sync, overwrite, remove
    assert_eq!(steps, 8);
}

/// Loading an empty list here would let the next empty save erase the only
/// copy.
#[test]
fn a_list_that_cannot_be_restored_stops_the_unlock_and_is_kept() {
    let (tempdir, store) = store();
    store.save_v2(&list("first"), PIN).unwrap();
    fs::rename(store.path(), tempdir.path().join(".vault.json.1.2.tmp")).unwrap();
    let adapter = FaultInjectingVaultIo::failing_at(VaultIoFailure::Replace);

    assert!(store.recover_with_io(&adapter).is_err());

    assert_eq!(file_names(&tempdir), [".vault.json.1.2.tmp"]);
}
