//! What the root-owned copy of the helper on macOS must be before it is started.
//! The commands that make it report no exit code, so this is also how their
//! effect is checked. Apart from the system, so that every system tests it.

use sha2::{Digest as _, Sha256};

/// The file type bits of a Unix mode, as every Unix has them.
const KIND: u32 = 0o170000;
const FOLDER: u32 = 0o040000;
const FILE: u32 = 0o100000;
/// Writable by the group or by everyone.
const OTHERS_WRITE: u32 = 0o022;

/// What the system says about a path, not following a link.
#[derive(Debug, Clone, Copy)]
pub(super) struct Found {
    pub uid: u32,
    pub mode: u32,
    pub links: u64,
}

/// Whether only root can change what is at a path of this kind.
fn owned_by_root(found: Found, kind: u32) -> Result<(), &'static str> {
    if found.mode & KIND != kind {
        Err("it is of another kind")
    } else if found.uid != 0 {
        Err("it does not belong to root")
    } else if found.mode & OTHERS_WRITE != 0 {
        Err("others can write to it")
    } else {
        Ok(())
    }
}

pub(super) fn check_folder(found: Found) -> Result<(), &'static str> {
    owned_by_root(found, FOLDER)
}

/// `content` is what was read through the same opened file as `found`.
pub(super) fn check_copy(
    found: Found,
    content: &[u8],
    bundled: &[u8; 32],
) -> Result<(), &'static str> {
    owned_by_root(found, FILE)?;
    if found.links != 1 {
        return Err("it has another name");
    }
    if Sha256::digest(content).as_slice() != bundled {
        return Err("it is not the helper of this app");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: &[u8] = b"helper";

    fn found(mode: u32) -> Found {
        Found {
            uid: 0,
            mode,
            links: 1,
        }
    }

    fn bundled() -> [u8; 32] {
        Sha256::digest(CONTENT).into()
    }

    #[test]
    fn a_folder_and_a_copy_that_only_root_can_change_pass() {
        check_folder(found(FOLDER | 0o755)).unwrap();
        check_copy(found(FILE | 0o755), CONTENT, &bundled()).unwrap();
    }

    #[test]
    fn anything_another_account_could_have_made_is_refused() {
        let folder = found(FOLDER | 0o755);
        for wrong in [
            Found { uid: 501, ..folder },
            found(FOLDER | 0o775),
            found(FOLDER | 0o757),
            // A link and a file in the folder's place.
            found(0o120000 | 0o755),
            found(FILE | 0o755),
        ] {
            assert!(check_folder(wrong).is_err(), "{wrong:?}");
        }
        let file = found(FILE | 0o755);
        for wrong in [
            Found { uid: 501, ..file },
            Found { links: 2, ..file },
            found(FILE | 0o775),
            found(0o120000 | 0o755),
            folder,
        ] {
            assert!(check_copy(wrong, CONTENT, &bundled()).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn another_program_is_refused() {
        assert!(check_copy(found(FILE | 0o755), b"helpe", &bundled()).is_err());
        assert!(check_copy(found(FILE | 0o755), b"", &bundled()).is_err());
    }
}
