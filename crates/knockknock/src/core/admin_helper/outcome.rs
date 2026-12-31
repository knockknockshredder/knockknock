//! What the answers of the two prompts mean. Apart from the systems themselves,
//! so that every system tests them.

use super::StartError;

/// pkexec(1): 126 means the dialog was dismissed, 127 that authorization could
/// not be obtained, also because no agent can ask. The helper uses neither.
#[cfg(any(target_os = "linux", test))]
pub(super) fn from_pkexec(code: Option<i32>, stderr: &str) -> StartError {
    let stderr = stderr.trim();
    match code {
        Some(126) => StartError::Declined,
        Some(127) => StartError::Failed(format!("not authorized: {stderr}")),
        Some(code) => StartError::Failed(format!("ended with code {code}: {stderr}")),
        None => StartError::Failed(format!("ended by a signal: {stderr}")),
    }
}

/// An `OSStatus` of the Authorization Services other than success, with the
/// values of `Authorization.h`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn from_authorization(status: i32) -> StartError {
    const CANCELED: i32 = -60006;
    const INTERACTION_NOT_ALLOWED: i32 = -60007;
    match status {
        CANCELED => StartError::Declined,
        // No window server to ask in, as in a remote login.
        INTERACTION_NOT_ALLOWED => StartError::Unavailable(super::Unavailable::NoPrompt),
        status => StartError::Failed(format!("authorization error {status}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_dismissed_pkexec_dialog_counts_as_declined() {
        assert!(matches!(from_pkexec(Some(126), ""), StartError::Declined));
        for (code, text) in [(Some(127), "not authorized"), (Some(1), "code 1")] {
            let StartError::Failed(detail) = from_pkexec(code, "no agent\n") else {
                panic!("{code:?}");
            };
            assert!(
                detail.contains(text) && detail.ends_with("no agent"),
                "{detail}"
            );
        }
        assert!(matches!(from_pkexec(None, ""), StartError::Failed(_)));
    }

    #[test]
    fn only_a_cancelled_authorization_counts_as_declined() {
        assert!(matches!(from_authorization(-60006), StartError::Declined));
        assert!(matches!(
            from_authorization(-60007),
            StartError::Unavailable(crate::core::admin_helper::Unavailable::NoPrompt)
        ));
        // Denied, as after wrong passwords.
        assert!(matches!(from_authorization(-60005), StartError::Failed(_)));
    }
}
