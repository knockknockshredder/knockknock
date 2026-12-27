//! AES-256-GCM with a key derived from the PIN by PBKDF2-SHA256, as in 0.7.1.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::VaultError;
use crate::core::pin::Pin;

/// Part of the file format of 0.7.1. OWASP asks for at least 600,000 (2023).
const ITERATIONS: u32 = 1_000_000;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
/// The version of [`Encrypted`], not of the payload inside.
const VERSION: u32 = 1;

/// The whole content of `vault.json`.
#[derive(Serialize, Deserialize)]
pub(super) struct Encrypted {
    version: u32,
    pub(super) salt: Vec<u8>,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

/// Every call makes a new salt and nonce, which a PIN change relies on.
pub(super) fn encrypt(plaintext: &[u8], pin: &Pin) -> Result<Encrypted, VaultError> {
    let mut salt = vec![0; SALT_LEN];
    let mut nonce = vec![0; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce);
    let ciphertext = cipher(pin, &salt)
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .map_err(|_| VaultError::Encrypt)?;
    Ok(Encrypted {
        version: VERSION,
        salt,
        nonce,
        ciphertext,
    })
}

pub(super) fn decrypt(file: &Encrypted, pin: &Pin) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if file.version > VERSION {
        return Err(VaultError::TooNew);
    }
    // `from_slice` panics on another length.
    if file.version != VERSION || file.nonce.len() != NONCE_LEN {
        return Err(VaultError::Damaged);
    }
    cipher(pin, &file.salt)
        .decrypt(Nonce::from_slice(&file.nonce), file.ciphertext.as_ref())
        .map(Zeroizing::new)
        .map_err(|_| VaultError::CannotDecrypt)
}

fn cipher(pin: &Pin, salt: &[u8]) -> Aes256Gcm {
    let mut key = Zeroizing::new([0; 32]);
    pbkdf2_hmac::<Sha256>(pin.digits().as_bytes(), salt, iterations(), key.as_mut());
    Aes256Gcm::new((&*key).into())
}

#[cfg(not(test))]
fn iterations() -> u32 {
    ITERATIONS
}

/// Tests only, so that no build of the app can derive a cheap key.
#[cfg(test)]
fn iterations() -> u32 {
    if tests::REAL_COST.get() {
        ITERATIONS
    } else {
        1
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// Derive keys as the app does, to read what 0.7.1 wrote.
        pub static REAL_COST: Cell<bool> = const { Cell::new(false) };
    }

    fn pin(digits: &str) -> Pin {
        Pin::new(digits.to_string()).unwrap()
    }

    #[test]
    fn only_the_pin_opens_what_it_closed() {
        let file = encrypt(b"hello vault", &pin("123456")).unwrap();

        assert_eq!(*decrypt(&file, &pin("123456")).unwrap(), b"hello vault");
        assert!(matches!(
            decrypt(&file, &pin("654321")),
            Err(VaultError::CannotDecrypt)
        ));
    }

    #[test]
    fn changed_content_is_refused() {
        let mut file = encrypt(b"secret", &pin("123456")).unwrap();
        *file.ciphertext.last_mut().unwrap() ^= 1;
        assert!(matches!(
            decrypt(&file, &pin("123456")),
            Err(VaultError::CannotDecrypt)
        ));

        file.nonce.pop();
        assert!(matches!(
            decrypt(&file, &pin("123456")),
            Err(VaultError::Damaged)
        ));
    }

    #[test]
    fn another_file_version_is_refused() {
        let mut file = encrypt(b"x", &pin("123456")).unwrap();
        file.version = VERSION + 1;
        assert!(matches!(
            decrypt(&file, &pin("123456")),
            Err(VaultError::TooNew)
        ));
    }

    #[test]
    fn the_same_content_never_gets_the_same_salt_or_nonce() {
        let [a, b] = [(); 2].map(|()| encrypt(b"x", &pin("123456")).unwrap());
        assert_ne!(a.salt, b.salt);
        assert_ne!(a.nonce, b.nonce);
    }
}
