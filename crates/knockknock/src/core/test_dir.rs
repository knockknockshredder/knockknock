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
