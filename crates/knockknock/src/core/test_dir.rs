//! Where the tests of `core` put what they review and delete.

/// A new folder next to the test program, removed when dropped. The system
/// temporary folder will not do: on macOS it is inside a protected location.
pub(in crate::core) fn temp_dir() -> tempfile::TempDir {
    let program = std::env::current_exe().expect("test program");
    let folder = program.parent().expect("the folder of the test program");
    // Deletion refuses a link above an item. Windows would answer with a `\\?\`
    // path, which the items of a preset do not have.
    #[cfg(unix)]
    let folder = std::fs::canonicalize(folder).expect("its real path");
    tempfile::tempdir_in(folder).expect("temporary folder")
}

/// A new folder that tells `A` from `a`. Setting that needs no admin rights,
/// only full rights on the folder, which the system temporary folder gives.
#[cfg(windows)]
pub(in crate::core) fn case_sensitive_dir() -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("temporary folder");
    let set = std::process::Command::new("fsutil.exe")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(folder.path())
        .arg("enable")
        .output()
        .unwrap();
    // fsutil exits with 0 even when it is refused, so look at what it did.
    let [lower, upper] = ["probe", "PROBE"].map(|name| folder.path().join(name));
    std::fs::File::create_new(&lower).unwrap();
    std::fs::File::create_new(&upper)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&set.stdout)));
    std::fs::remove_file(lower).unwrap();
    std::fs::remove_file(upper).unwrap();
    folder
}
