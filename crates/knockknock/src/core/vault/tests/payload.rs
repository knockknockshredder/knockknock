//! What is read from older and newer files. The files in `0.7.1/` were written
//! by the unchanged code of the v0.7.1 tag.

use std::sync::LazyLock;

use super::*;
use crate::core::vault::crypto::{self, tests::REAL_COST};

const VAULT_0_7_1: &str = include_str!("0.7.1/vault.json");
const PIN_0_7_1: &str = include_str!("0.7.1/pin.json");
/// From the tests of 0.7.1: one file, `known-file.txt`, under PIN `123456`,
/// written by 0.6.0.
const VAULT_0_6_0: &str = include_str!("0.6.0/vault.json");

/// From the tests of 0.7.1: `["legacy-file.txt","legacy-dir"]` under PIN
/// `123456`, written by 0.6.0.
const VAULT_SCHEMA_1: &str = r#"{"ciphertext":[12,188,34,176,210,102,187,134,40,19,207,20,14,188,89,204,65,57,170,212,28,216,63,197,216,47,103,110,77,204,156,177,97,98,77,62,50,55,17,94,96,198,34,254,130,236,105,101],"nonce":[128,221,82,231,40,140,149,155,51,77,94,14],"salt":[180,115,144,86,43,39,108,10,172,218,168,49,11,21,153,182],"version":1}"#;

fn items_of_0_7_1() -> Vec<Item> {
    [
        ("C:\\old list\\file.txt", PathKind::File),
        ("C:\\old list\\folder", PathKind::Directory),
        ("/old list/link \u{e9}", PathKind::Link),
        ("/old list/legacy", PathKind::UnknownLegacy),
    ]
    .map(|(path, kind)| Item::Path {
        path: path.to_string(),
        kind,
    })
    .to_vec()
}

fn write_payload(f: &Fixture, plaintext: &[u8]) {
    let file = crypto::encrypt(plaintext, &pin(PIN)).unwrap();
    fs::write(f.path(VAULT), serde_json::to_vec(&file).unwrap()).unwrap();
}

/// The same content as [`VAULT_0_7_1`], under a key that is cheap to derive.
fn write_schema_2(f: &Fixture) {
    static PLAINTEXT: LazyLock<Vec<u8>> = LazyLock::new(|| {
        REAL_COST.set(true);
        let old = serde_json::from_str(VAULT_0_7_1).unwrap();
        let plaintext = crypto::decrypt(&old, &pin(PIN)).unwrap();
        REAL_COST.set(false);
        plaintext.to_vec()
    });
    write_payload(f, &PLAINTEXT);
}

fn assert_saved_list(presets: &[Preset]) {
    assert_eq!(names(presets), ["Saved list"]);
    assert_eq!(presets[0].items, items_of_0_7_1());
}

#[test]
fn the_files_of_0_7_1_open_as_one_preset_and_are_replaced_by_the_new_format() {
    REAL_COST.set(true);
    let f = Fixture::new();
    fs::write(f.path(VAULT), VAULT_0_7_1).unwrap();
    fs::write(f.path(PIN_FILE), PIN_0_7_1).unwrap();
    let old = f.witness(VAULT);
    let store = PresetStore::new(f.dir());

    let opened = store
        .open(f.authorize(PIN).unwrap(), Some(pin(PIN)))
        .unwrap();

    assert!(matches!(
        opened.upgrade,
        Some(Ok(SaveOutcome::Saved { old_erased: true }))
    ));
    assert_saved_list(&store.presets());
    assert!(old.is_overwritten());
    let reopened = f.unlocked(PIN).presets();
    assert_eq!(reopened, store.presets(), "the id stays the same as well");
    REAL_COST.set(false);
}

#[test]
fn the_lists_of_0_6_0_are_read_or_refused_and_kept() {
    REAL_COST.set(true);
    let f = Fixture::new();
    PresetStore::new(f.dir()).turn_on(pin("123456")).unwrap();
    let open = |list: &str| {
        fs::write(f.path(VAULT), list).unwrap();
        let store = PresetStore::new(f.dir());
        let authorized = f.authorize("123456").unwrap();
        let opened = store.open(authorized, Some(pin("123456")));
        opened.map(|_| store.presets())
    };

    let presets = open(VAULT_0_6_0).unwrap();
    assert_eq!(names(&presets), ["Saved list"]);
    let known = Item::Path {
        path: "known-file.txt".to_string(),
        kind: PathKind::File,
    };
    assert_eq!(presets[0].items, [known]);

    let refused = open(VAULT_SCHEMA_1);
    assert!(matches!(refused, Err(OpenError::List(VaultError::TooOld))));
    assert_eq!(f.read(VAULT), VAULT_SCHEMA_1.as_bytes());
    REAL_COST.set(false);
}

#[test]
fn an_upgrade_that_is_killed_or_fails_keeps_every_item() {
    for stop_at in 0.. {
        let (f, store) = Fixture::with_list();
        drop(store);
        write_schema_2(&f);
        let before = f.read(VAULT);
        let authorized = f.authorize(PIN).unwrap();
        let guard = crash_at(stop_at);
        let result = PresetStore::new(f.dir()).open(authorized, Some(pin(PIN)));
        let killed = guard.interrupted();
        drop(guard);
        if !killed {
            assert!(matches!(result.unwrap().upgrade, Some(Ok(_))));
            assert_eq!(stop_at, 6, "the steps of a normal save");
            break;
        }
        // create, write, sync, replace: until then it is the file of 0.7.1.
        assert_eq!(f.read(VAULT) == before, stop_at <= 3, "step {stop_at}");
        assert_saved_list(&f.unlocked(PIN).presets());
        assert_saved_list(&f.unlocked(PIN).presets());
    }

    for step in [Step::Create, Step::Write, Step::Sync, Step::Replace] {
        let (f, store) = Fixture::with_list();
        drop(store);
        write_schema_2(&f);
        let before = f.read(VAULT);
        let fault = fail(step, VAULT);
        let store = PresetStore::new(f.dir());

        let opened = store
            .open(f.authorize(PIN).unwrap(), Some(pin(PIN)))
            .unwrap();

        assert!(matches!(opened.upgrade, Some(Err(_))), "{step:?}");
        assert_eq!(f.read(VAULT), before, "{step:?}");
        assert_saved_list(&store.presets());
        assert!(store.has_unsaved());
        drop(fault);
        store.flush().unwrap();
        assert_eq!(f.unlocked(PIN).presets(), store.presets());
    }
}

#[test]
fn an_empty_list_of_0_7_1_gives_no_preset() {
    let (f, store) = Fixture::with_list();
    drop(store);
    write_payload(&f, br#"{"schema_version":2,"targets":[]}"#);
    let before = f.read(VAULT);

    let store = f.unlocked(PIN);

    assert!(store.presets().is_empty());
    assert!(!store.has_unsaved());
    assert_eq!(f.read(VAULT), before);
}

fn assert_refused(f: &Fixture, expected: impl Fn(&VaultError) -> bool) {
    let before = f.read(VAULT);
    let store = PresetStore::new(f.dir());

    let error = store
        .open(f.authorize(PIN).unwrap(), Some(pin(PIN)))
        .unwrap_err();

    assert!(
        matches!(&error, OpenError::List(error) if expected(error)),
        "{error:?}"
    );
    assert_eq!(store.mode(), Mode::Refused);
    // Nothing but a reset may touch the file now.
    assert!(matches!(store.create("x"), Err(EditError::NotOpen)));
    assert!(matches!(store.flush(), Err(SaveError::NotOpen)));
    assert!(store.turn_on(pin(NEW)).is_err());
    let change = store.change_pin(f.authorize(PIN).unwrap(), &pin(PIN), pin(NEW));
    assert!(matches!(change, Err(ChangePinError::NotOpen)));
    let off = store.turn_off(f.authorize(PIN).unwrap(), NoPinConfirmed);
    assert!(matches!(off, Err(TurnOffError::NotOpen)));
    assert_eq!(f.read(VAULT), before);
    assert!(f.files().iter().all(|name| !name.ends_with(".tmp")));

    store.reset(ResetBy::ForgotPin(ForgotPinConfirmed)).unwrap();
    assert!(f.files().is_empty());
}

#[test]
fn schema_1_is_refused_and_kept() {
    REAL_COST.set(true);
    let old = serde_json::from_str(VAULT_SCHEMA_1).unwrap();
    let plaintext = crypto::decrypt(&old, &pin("123456")).unwrap();
    REAL_COST.set(false);
    let (f, _) = Fixture::with_list();
    write_payload(&f, &plaintext);

    assert_refused(&f, |error| matches!(error, VaultError::TooOld));
}

#[test]
fn a_newer_list_is_refused_and_kept() {
    let (f, _) = Fixture::with_list();
    write_payload(&f, br#"{"schema_version":5,"presets":{}}"#);
    assert_refused(&f, |error| matches!(error, VaultError::TooNew));

    let (f, _) = Fixture::with_list();
    let mut file: serde_json::Value = serde_json::from_slice(&f.read(VAULT)).unwrap();
    file["version"] = 2.into();
    fs::write(f.path(VAULT), file.to_string()).unwrap();
    assert_refused(&f, |error| matches!(error, VaultError::TooNew));
}

#[test]
fn a_damaged_list_is_refused_and_kept() {
    for plaintext in [
        &b"authenticated but invalid"[..],
        br#"{"targets":[]}"#,
        br#"{"schema_version":3}"#,
        br#"{"schema_version":2,"targets":[{"path":"a","kind":"other"}]}"#,
    ] {
        let (f, _) = Fixture::with_list();
        write_payload(&f, plaintext);
        assert_refused(&f, |error| matches!(error, VaultError::Damaged));
    }
    let (f, _) = Fixture::with_list();
    fs::write(f.path(VAULT), b"{\"version\":1").unwrap();
    assert_refused(&f, |error| matches!(error, VaultError::Damaged));

    let (f, _) = Fixture::with_list();
    let mut file: serde_json::Value = serde_json::from_slice(&f.read(VAULT)).unwrap();
    file["ciphertext"][0] = (file["ciphertext"][0].as_u64().unwrap() ^ 1).into();
    fs::write(f.path(VAULT), file.to_string()).unwrap();
    assert_refused(&f, |error| matches!(error, VaultError::CannotDecrypt));
}

#[test]
fn errors_do_not_quote_the_list() {
    let (f, _) = Fixture::with_list();
    write_payload(
        &f,
        br#"{"schema_version":2,"targets":[{"path":"a","kind":"SECRET"}]}"#,
    );
    let error = f.vault().load(&pin(PIN)).err().unwrap();
    assert!(!format!("{error} {error:?}").contains("SECRET"));
}

/// Lists saved before the clipboard was an item are read as they are.
#[test]
fn a_schema_3_list_is_read() {
    let (f, _) = Fixture::with_list();
    write_payload(
        &f,
        br#"{"schema_version":3,"presets":[{"id":"a","name":"Old","items":[{"type":"recycle_bin"}]}]}"#,
    );

    let presets = f.unlocked(PIN).presets();

    assert_eq!(names(&presets), ["Old"]);
    assert_eq!(presets[0].items, [Item::RecycleBin]);
}

#[test]
fn every_kind_of_item_comes_back() {
    let (f, store) = Fixture::with_list();
    let id = store.presets()[0].id.clone();
    let mut items = items_of_0_7_1();
    items.push(Item::BrowserProfile {
        browser_id: "firefox".into(),
        profile_path: "/profiles/a.default".into(),
    });
    items.push(Item::RecycleBin);
    items.push(Item::Clipboard);

    store.add(&id, items.clone()).unwrap().save().unwrap();

    let reopened = f.unlocked(PIN).presets();
    assert_eq!(reopened, store.presets());
    assert_eq!(reopened[0].items, items);
}
