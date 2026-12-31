//! Deletes the items of one request with the rights it was started with, over
//! stdin and stdout, and ends. Its only argument is the hash of that request.
//! Nothing but a greeting and protocol messages goes to stdout.

use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    use std::io::Write as _;

    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let hash = match arguments.as_slice() {
        [hash] => hash
            .to_str()
            .and_then(knockknock_engine::elevated::hash_argument),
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
    // Tells the app that the prompt is over and this program runs.
    let mut stdout = std::io::stdout();
    if let Err(error) = stdout
        .write_all(knockknock_engine::elevated::GREETING)
        .and_then(|()| stdout.flush())
    {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    let served =
        knockknock_engine::elevated::serve(std::io::stdin(), stdout, &expected, Some(user));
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
    use super::invoking_user;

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
