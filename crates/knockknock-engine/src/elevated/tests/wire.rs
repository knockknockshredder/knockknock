use super::{made_up, request};
use crate::elevated::wire::{parse, read_frame, write_frame, Prepared, RequestError, MAX_ITEMS};
use crate::shredder::types::TargetKind;

fn one_file() -> Prepared {
    Prepared::new(request(vec![made_up("a", TargetKind::File)])).unwrap()
}

/// The request as JSON with one part replaced.
fn altered(from: &str, to: &str) -> Vec<u8> {
    let text = String::from_utf8(one_file().bytes).unwrap();
    assert!(text.contains(from), "{text}");
    text.replacen(from, to, 1).into_bytes()
}

#[test]
fn a_request_is_read_back_as_sent_and_bound_by_its_hash() {
    let prepared = one_file();
    let read = parse(&prepared.bytes).unwrap();
    assert_eq!(read.items.len(), 1);
    assert_eq!(read.items[0].id, 2);
    assert_eq!(prepared.argument().len(), 64);
    let other = Prepared::new(request(vec![made_up("b", TargetKind::File)])).unwrap();
    assert_ne!(prepared.digest, other.digest);
}

#[test]
fn a_path_that_is_no_text_keeps_every_unit() {
    #[cfg(unix)]
    let name = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(vec![b'a', 0xff]);
    #[cfg(windows)]
    let name = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[97, 0xd800]);
    let mut item = made_up("a", TargetKind::File);
    item.path.set_file_name(&name);
    let prepared = Prepared::new(request(vec![item.clone()])).unwrap();
    assert_eq!(parse(&prepared.bytes).unwrap().items[0].path, item.path);
}

#[test]
fn anything_unexpected_in_a_request_is_refused() {
    for (from, to) in [
        (
            "\"version\":1",
            "\"version\":1,\"protect_system_files\":false",
        ),
        ("\"volume\":1", "\"volume\":1,\"recursive\":true"),
        ("\"volume\":1", "\"volume\":1,\"volume\":1"),
        ("\"kind\":\"File\"", "\"kind\":\"Link\""),
    ] {
        assert!(
            matches!(parse(&altered(from, to)), Err(RequestError::Malformed(_))),
            "{to}"
        );
    }
    assert!(matches!(
        parse(&altered("\"version\":1", "\"version\":2")),
        Err(RequestError::Version)
    ));
    let mut trailing = one_file().bytes;
    trailing.extend_from_slice(b"{}");
    assert!(matches!(parse(&trailing), Err(RequestError::Malformed(_))));
    let cut = one_file().bytes;
    assert!(parse(&cut[..cut.len() - 1]).is_err());
}

#[test]
fn a_request_has_limits_and_plain_items_only() {
    let many = (0..=MAX_ITEMS)
        .map(|index| made_up(&index.to_string(), TargetKind::File))
        .collect();
    assert!(matches!(
        Prepared::new(request(many)),
        Err(RequestError::TooManyItems)
    ));
    let twice = vec![made_up("a", TargetKind::File); 2];
    assert!(matches!(
        Prepared::new(request(twice)),
        Err(RequestError::Duplicate)
    ));
    assert!(matches!(
        Prepared::new(request(vec![made_up("a", TargetKind::Link)])),
        Err(RequestError::Kind)
    ));
    let mut relative = made_up("a", TargetKind::File);
    relative.path = "a".into();
    assert!(matches!(
        Prepared::new(request(vec![relative])),
        Err(RequestError::RelativePath)
    ));
    let mut added = request(Vec::new());
    added.folders.push("relative".into());
    assert!(matches!(
        Prepared::new(added),
        Err(RequestError::RelativePath)
    ));
}

#[test]
fn a_frame_that_is_too_long_or_cut_off_is_an_error() {
    let mut sent = Vec::new();
    write_frame(&mut sent, b"abc", 3).unwrap();
    assert_eq!(read_frame(&mut &sent[..], 3).unwrap().unwrap(), b"abc");
    assert!(read_frame(&mut &sent[..], 2).is_err());
    for cut in [1, 4, 6] {
        assert!(read_frame(&mut &sent[..cut], 3).is_err(), "{cut}");
    }
    assert!(read_frame(&mut &sent[..0], 3).unwrap().is_none());
    assert!(write_frame(&mut Vec::new(), b"abcd", 3).is_err());
}

#[test]
fn only_a_whole_lower_case_hash_is_taken() {
    use crate::elevated::hash_argument;

    let text = format!("{}ff", "0".repeat(62));
    assert_eq!(hash_argument(&text).unwrap()[31], 0xff);
    for wrong in ["", "ff", &"0".repeat(65), &"G".repeat(64), &"A".repeat(64)] {
        assert_eq!(hash_argument(wrong), None, "{wrong}");
    }
    // `from_str_radix` alone would take a sign.
    assert_eq!(hash_argument(&"+f".repeat(32)), None);
}

#[test]
fn an_item_outside_what_it_names_as_chosen_is_refused() {
    let request = request(vec![made_up("a", TargetKind::File)]);
    let elsewhere = made_up("b", TargetKind::File).path;
    let chosen = [("a", elsewhere.as_path())].into();
    assert!(matches!(
        Prepared::within(request, &chosen),
        Err(RequestError::Outside)
    ));
    // As a request the helper receives, built by someone else.
    assert!(matches!(
        parse(&altered("\"root\":0", "\"root\":1")),
        Err(RequestError::Outside)
    ));
}
