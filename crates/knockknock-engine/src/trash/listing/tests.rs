//! Fake bins in temporary folders. Nothing here looks at a real bin.

use super::*;
use crate::test_support::tempdir;
use crate::trash::{windows, Entry};
use std::fs;

const SID: &str = "S-1-5-21-own";

/// A `$I` record of this version for the path.
fn recycle_record(version: u64, path: &str) -> Vec<u8> {
    let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut record = version.to_le_bytes().to_vec();
    record.extend([0; 16]);
    if version == 2 {
        record.extend(u32::try_from(units.len()).unwrap().to_le_bytes());
    }
    record.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    record
}

fn entry_with_record(folder: &Path, record: &str, content: &[u8]) -> ListedEntry {
    let record = folder.join(record);
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(&record, content).unwrap();
    ListedEntry {
        id: "item::00".to_string(),
        stored: folder.join("stored"),
        record: Some(record),
        folder: false,
        bytes: 0,
        unreadable: 0,
    }
}

fn original(name: &str) -> EntryName {
    EntryName::Original(name.into())
}

fn in_bin(name: &str) -> EntryName {
    EntryName::InBin(name.into())
}

#[test]
fn a_recycle_record_gives_the_name_in_both_versions() {
    let temp = tempdir();
    for version in [1, 2] {
        for name in ["plain.txt", "übung ☃ 𝄞 .txt", "no extension", ".hidden."] {
            let path = format!("C:\\Users\\u\\{name}");
            let entry = entry_with_record(temp.path(), "$Irecord", &recycle_record(version, &path));
            assert_eq!(entry.name(), original(name), "{version} {name:?}");
        }
    }
}

#[test]
fn a_trash_record_gives_the_name_decoded() {
    let temp = tempdir();
    for (path, name) in [
        ("/home/u/plain.txt", "plain.txt"),
        ("/home/u/a%20b%25c%0Ad", "a b%c\nd"),
        ("folder/%C3%BC.txt", "ü.txt"),
    ] {
        let content = format!("[Trash Info]\nPath={path}\nDeletionDate=2026-01-01T00:00:00\n");
        let entry = entry_with_record(temp.path(), "info/x.trashinfo", content.as_bytes());
        assert_eq!(entry.name(), original(name), "{path}");
    }
}

#[test]
fn a_name_that_cannot_be_read_is_said_and_not_invented() {
    let temp = tempdir();
    let whole = recycle_record(2, "C:\\a\\name.txt");
    let cases: [(&str, Vec<u8>); 8] = [
        ("$Iempty", Vec::new()),
        ("$Ishort", whole[..30].to_vec()),
        ("$Iversion", recycle_record(3, "C:\\a\\name.txt")),
        ("$Ifolder", recycle_record(1, "C:\\a\\")),
        (
            "$Iendless",
            recycle_record(1, "C:\\a\\name.txt")[..50].to_vec(),
        ),
        (
            "$Ilong",
            vec![0; usize::try_from(RECORD_LIMIT).unwrap() + 1],
        ),
        ("info/nopath.trashinfo", b"[Trash Info]\n".to_vec()),
        (
            "info/broken.trashinfo",
            b"[Trash Info]\nPath=a%2\n".to_vec(),
        ),
    ];
    for (record, content) in cases {
        let entry = entry_with_record(temp.path(), record, &content);
        assert_eq!(entry.name(), in_bin("stored"), "{record}");
    }
    let mut entry = entry_with_record(temp.path(), "$Igone", &whole);
    fs::remove_file(entry.record.as_ref().unwrap()).unwrap();
    assert_eq!(entry.name(), in_bin("stored"));
    entry.record = None;
    assert_eq!(entry.name(), in_bin("stored"));
}

#[cfg(unix)]
#[test]
fn a_record_that_is_a_link_is_not_followed() {
    let temp = tempdir();
    let outside = temp.path().join("outside");
    fs::write(&outside, recycle_record(2, "C:\\secret")).unwrap();
    let mut entry = entry_with_record(temp.path(), "$Ilink", b"");
    let link = entry.record.clone().unwrap();
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    assert_eq!(entry.name(), in_bin("stored"));
    entry.record = Some(temp.path().to_path_buf());
    assert_eq!(entry.name(), in_bin("stored"));
}

fn recycle_bin(root: &Path, cancel: &CancellationToken) -> Vec<Bin> {
    vec![windows::scan_recycle_bin_root(
        root,
        SID,
        "C:".to_string(),
        cancel,
    )]
}

#[test]
fn each_entry_of_a_bin_has_its_name_and_size() {
    let temp = tempdir();
    let bin = temp.path().join("$Recycle.Bin").join(SID);
    fs::create_dir_all(bin.join("$Rfolder/inner")).unwrap();
    fs::write(bin.join("$Rfolder/inner/a"), b"12345").unwrap();
    fs::write(bin.join("$Ifolder"), recycle_record(2, "C:\\x\\Reports")).unwrap();
    fs::write(bin.join("$Rbare"), b"123").unwrap();
    let orphan = recycle_record(2, "C:\\x\\gone.txt");
    fs::write(bin.join("$Iorphan"), &orphan).unwrap();
    let cancel = CancellationToken::new();

    let listed = listed(&recycle_bin(temp.path(), &cancel), &cancel).unwrap();

    assert_eq!(listed[0].drive, "C:");
    let mut entries: Vec<_> = listed[0]
        .entries
        .iter()
        .map(|entry| (entry.name(), entry.folder, entry.bytes, entry.unreadable))
        .collect();
    entries.sort_by_key(|entry| entry.2);
    assert_eq!(
        entries,
        [
            (in_bin("$Rbare"), false, 3, 0),
            (original("Reports"), true, 5, 0),
            (original("gone.txt"), false, orphan.len() as u64, 0),
        ]
    );
}

#[test]
fn a_cancelled_sizing_stops_and_gives_nothing() {
    let temp = tempdir();
    let bin = temp.path().join("$Recycle.Bin").join(SID);
    fs::create_dir_all(bin.join("$Rfolder")).unwrap();
    fs::write(bin.join("$Rfolder/a"), b"12345").unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();

    let bins = recycle_bin(temp.path(), &cancel);

    let entries: &[Entry] = bins[0].listing.as_ref().unwrap();
    assert_eq!(entries[0].size, 0, "the folder was not walked");
    assert!(listed(&bins, &cancel).is_none());
}

#[cfg(unix)]
#[test]
fn what_cannot_be_read_inside_an_entry_is_counted() {
    use crate::test_support::RestoreMode;
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir();
    let bin = temp.path().join("$Recycle.Bin").join(SID);
    let locked = bin.join("$Rfolder/locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(locked.join("a"), b"12345").unwrap();
    fs::write(bin.join("$Rfolder/b"), b"12").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = RestoreMode {
        path: locked,
        mode: 0o755,
    };
    let cancel = CancellationToken::new();

    let listed = listed(&recycle_bin(temp.path(), &cancel), &cancel).unwrap();

    let entry = &listed[0].entries[0];
    assert_eq!((entry.bytes, entry.unreadable), (2, 1));
}

/// Prints how long the listing and the names of 100,000 entries take; no limit
/// is asserted, as machines differ.
#[test]
#[ignore = "writes 200,000 files; run with --ignored --nocapture"]
fn a_bin_of_100_000_entries() {
    use std::time::Instant;
    let temp = tempdir();
    let bin = temp.path().join("$Recycle.Bin").join(SID);
    fs::create_dir_all(&bin).unwrap();
    for number in 0..100_000 {
        fs::write(bin.join(format!("$R{number:06}")), b"").unwrap();
        let record = recycle_record(2, &format!("C:\\x\\{number:06}.txt"));
        fs::write(bin.join(format!("$I{number:06}")), record).unwrap();
    }
    let cancel = CancellationToken::new();

    let start = Instant::now();
    let listed = listed(&recycle_bin(temp.path(), &cancel), &cancel).unwrap();
    let sized = start.elapsed();
    let start = Instant::now();
    let named = listed[0]
        .entries
        .iter()
        .filter(|entry| matches!(entry.name(), EntryName::Original(_)))
        .count();
    let naming = start.elapsed();

    assert_eq!(named, 100_000);
    eprintln!("listed in {sized:?}, named in {naming:?}");
}
