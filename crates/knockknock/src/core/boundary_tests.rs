//! Only `core` names the deletion engine, so a view cannot run a deletion
//! around the review.

use std::path::Path;

fn naming_the_engine(folder: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().unwrap() != "core" {
                naming_the_engine(&path, found);
            }
        } else if std::fs::read_to_string(&path)
            .is_ok_and(|text| text.contains("knockknock_engine"))
        {
            found.push(path.display().to_string());
        }
    }
}

#[test]
fn nothing_outside_core_names_the_engine() {
    let mut found = Vec::new();
    naming_the_engine(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.is_empty(), "{found:?}");
}
