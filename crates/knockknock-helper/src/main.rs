//! Deletes the items of one request with the rights it was started with, over
//! stdin and stdout, and ends. Its only argument is the hash of that request.
//! Nothing but protocol messages goes to stdout.

use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let hash = match arguments.as_slice() {
        [hash] => hash.to_str().and_then(hash_bytes),
        _ => None,
    };
    let Some(expected) = hash else {
        eprintln!("usage: knockknock-helper <SHA-256 of the request>");
        return ExitCode::from(2);
    };
    // SAFETY: getuid takes no arguments and cannot fail.
    let real = unsafe { libc::getuid() };
    let user = match invoking_user(real, std::env::var_os("PKEXEC_UID")) {
        Ok(user) => user,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let served = knockknock_engine::elevated::serve(
        std::io::stdin(),
        std::io::stdout(),
        &expected,
        Some(user),
    );
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The app's own program serves as the helper on Windows.
#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("knockknock-helper is not used on this system");
    ExitCode::FAILURE
}

#[cfg(any(unix, test))]
fn hash_bytes(text: &str) -> Option<[u8; 32]> {
    let digits = text.as_bytes();
    if digits.len() != 64
        || !digits
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut hash = [0; 32];
    for (byte, pair) in hash.iter_mut().zip(digits.chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(hash)
}

/// Whose home to protect. pkexec runs this program as root and names the user
/// in `PKEXEC_UID`; the macOS authorization keeps the real user id. The
/// variable counts only for root, as anyone else can set it.
#[cfg(any(unix, test))]
fn invoking_user(real: u32, pkexec: Option<std::ffi::OsString>) -> Result<u32, &'static str> {
    match pkexec {
        Some(user) if real == 0 => user
            .to_str()
            .and_then(|user| user.parse().ok())
            .ok_or("PKEXEC_UID is not a user number"),
        _ => Ok(real),
    }
}

#[cfg(test)]
mod tests {
    use super::{hash_bytes, invoking_user};

    #[test]
    fn only_a_whole_lower_case_hash_is_taken() {
        let text = format!("{}ff", "0".repeat(62));
        assert_eq!(hash_bytes(&text).unwrap()[31], 0xff);
        for wrong in ["", "ff", &"0".repeat(65), &"G".repeat(64), &"A".repeat(64)] {
            assert_eq!(hash_bytes(wrong), None, "{wrong}");
        }
        // `from_str_radix` alone would take a sign.
        assert_eq!(hash_bytes(&"+f".repeat(32)), None);
    }

    #[test]
    fn the_user_pkexec_names_counts_only_for_root() {
        let named = |text: &str| Some(std::ffi::OsString::from(text));
        assert_eq!(invoking_user(0, named("1000")), Ok(1000));
        assert_eq!(invoking_user(1000, named("0")), Ok(1000));
        assert_eq!(invoking_user(501, None), Ok(501));
        assert_eq!(invoking_user(0, None), Ok(0));
        assert!(invoking_user(0, named("someone")).is_err());
    }
}
