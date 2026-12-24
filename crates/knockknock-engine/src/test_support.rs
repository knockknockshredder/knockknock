#[cfg_attr(not(feature = "disposable-tests"), allow(dead_code))]
const DISPOSABLE_ENV: &str = "KNOCKKNOCK_DISPOSABLE";

fn value_allows_disposable(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Guard for tests that overwrite or delete real files. They must only run
/// where losing files is harmless, so the operator opts in explicitly.
#[cfg_attr(not(feature = "disposable-tests"), allow(dead_code))]
pub(crate) fn require_disposable() {
    let value = std::env::var(DISPOSABLE_ENV).ok();
    if !value_allows_disposable(value.as_deref()) {
        panic!(
            "refusing destructive test: set {DISPOSABLE_ENV}=1 and run only on a disposable machine (got {value:?})"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::value_allows_disposable;

    #[test]
    fn disposable_env_accepts_only_exact_one() {
        assert!(value_allows_disposable(Some("1")));
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("yes"),
            Some(" 1"),
            Some("1 "),
            Some("11"),
        ] {
            assert!(!value_allows_disposable(value), "{value:?} must be refused");
        }
    }
}
