//! freedesktop.org Trash specification implementation for Linux.
//!
//! Locations, `.trashinfo` fields and the `directorysizes` cache follow the
//! Trash Specification 1.0:
//! <https://specifications.freedesktop.org/trash/latest/>

use super::unix::{
    self, has_sticky_bit, is_directory, is_regular_file, is_symlink, name_bytes, open_dir_at,
    open_dir_nofollow, open_regular_stream_at, read_dir_fd, read_regular_at, stat_at,
    stat_blocks_bytes, stat_size,
};
use super::{hex_encode, TrashBin, TrashItem, TrashReason};
use rustix::fd::OwnedFd;
use rustix::fs::{statat, AtFlags, Stat, CWD};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// Linux `PATH_MAX` from `include/uapi/linux/limits.h`.
const PATH_MAX: usize = 4096;

/// Maximum size of a `.trashinfo` record we read. The longest valid record is
/// the header, `Path=` with a `PATH_MAX - 1` byte path percent-encoded at up
/// to three bytes per byte (RFC 2396 section 2), and the fixed-length
/// `DeletionDate=YYYY-MM-DDThh:mm:ss` line.
const MAX_TRASHINFO_BYTES: usize =
    "[Trash Info]\nPath=".len() + 3 * (PATH_MAX - 1) + "\nDeletionDate=".len() + 19 + 1;

/// Linux `NAME_MAX` from `include/uapi/linux/limits.h`.
const NAME_MAX: usize = 255;

/// Maximum size of one `directorysizes` line: a percent-encoded `NAME_MAX`
/// name, two decimal numbers (at most 20 digits each) and separators.
const MAX_DIRECTORYSIZES_LINE: usize = 3 * NAME_MAX + 64;

#[cfg(target_os = "linux")]
pub(super) fn scan_local_trash() -> Result<Vec<TrashBin>, TrashReason> {
    let home = unix::account_home().map_err(|_| TrashReason::Io)?;
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let home_trash = home_trash_dir(xdg_data_home.as_deref(), &home);
    let mut bins = vec![scan_home_trash(&home_trash)];

    let uid = unix::current_uid();
    let mut points: Vec<PathBuf> = mount_table()?
        .into_iter()
        .filter(|mount| !is_network_filesystem(&mount.filesystem))
        .map(|mount| mount.point)
        .collect();
    points.sort();
    points.dedup();
    for point in points {
        if let Some(bin) = scan_mount_trash(&point, uid) {
            bins.push(bin);
        }
    }
    Ok(bins)
}

pub(super) fn home_trash_dir(xdg_data_home: Option<&Path>, home: &Path) -> PathBuf {
    match xdg_data_home {
        Some(path) if path.is_absolute() && !path.as_os_str().is_empty() => path.join("Trash"),
        _ => home.join(".local/share/Trash"),
    }
}

pub(super) fn scan_home_trash(trash_dir: &Path) -> TrashBin {
    let id = "linux:home".to_string();
    let drive = "Home".to_string();
    let location = trash_dir.to_string_lossy().into_owned();
    match open_dir_nofollow(trash_dir) {
        Ok(Some(directory)) => match scan_trash_dir_fd(&directory, trash_dir, &id, "home") {
            Ok(items) => TrashBin::readable(id, drive, location, items),
            Err(reason) => TrashBin::unreadable(id, drive, location, reason),
        },
        Ok(None) => TrashBin::readable(id, drive, location, Vec::new()),
        Err(reason) => TrashBin::unreadable(id, drive, location, reason),
    }
}

pub(super) fn scan_mount_trash(topdir: &Path, uid: u32) -> Option<TrashBin> {
    let drive = topdir.to_string_lossy().into_owned();
    let id = format!("linux:mount:{drive}");
    let uid_text = uid.to_string();
    let shared_root = topdir.join(".Trash");
    let shared_uid = shared_root.join(&uid_text);
    let private_root = topdir.join(format!(".Trash-{uid}"));

    let mut present = false;
    let mut location: Option<PathBuf> = None;
    let mut error: Option<TrashReason> = None;
    let mut items = Vec::new();

    // Method (1): $topdir/.Trash/$uid, only when .Trash is a real directory
    // with the sticky bit set and not a link.
    let shared_stat = match statat(CWD, &shared_root, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Some(stat),
        Err(errno) if errno == rustix::io::Errno::NOENT => None,
        Err(errno) => {
            present = true;
            location = Some(shared_uid.clone());
            error = Some(unix::map_errno(errno));
            None
        }
    };
    if let Some(stat) = shared_stat {
        present = true;
        location.get_or_insert_with(|| shared_uid.clone());
        if is_symlink(&stat) {
            if error.is_none() {
                error = Some(TrashReason::Link);
            }
        } else if !is_directory(&stat) {
            if error.is_none() {
                error = Some(TrashReason::NotADirectory);
            }
        } else if !has_sticky_bit(&stat) {
            if error.is_none() {
                error = Some(TrashReason::UnsafeTrash);
            }
        } else {
            match open_dir_nofollow(&shared_root) {
                Ok(Some(shared_dir)) => {
                    let uid_name = OsString::from(&uid_text);
                    match open_dir_at(&shared_dir, &uid_name) {
                        Ok(Some(uid_dir)) => {
                            match scan_trash_dir_fd(&uid_dir, &shared_uid, &id, "shared") {
                                Ok(mut found) => items.append(&mut found),
                                Err(reason) => {
                                    if error.is_none() {
                                        error = Some(reason);
                                    }
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(reason) => {
                            if error.is_none() {
                                error = Some(reason);
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(reason) => {
                    if error.is_none() {
                        error = Some(reason);
                    }
                }
            }
        }
    }

    // Method (2): $topdir/.Trash-$uid.
    match open_dir_nofollow(&private_root) {
        Ok(Some(private_dir)) => {
            present = true;
            location.get_or_insert_with(|| private_root.clone());
            match scan_trash_dir_fd(&private_dir, &private_root, &id, "private") {
                Ok(mut found) => items.append(&mut found),
                Err(reason) => {
                    if error.is_none() {
                        error = Some(reason);
                    }
                }
            }
        }
        Ok(None) => {}
        Err(reason) => {
            present = true;
            location.get_or_insert_with(|| private_root.clone());
            if error.is_none() {
                error = Some(reason);
            }
        }
    }

    if let Some(reason) = error {
        return Some(TrashBin::unreadable(
            id,
            drive,
            location
                .unwrap_or(shared_uid)
                .to_string_lossy()
                .into_owned(),
            reason,
        ));
    }
    if !present {
        return None;
    }
    Some(TrashBin::readable(
        id,
        drive,
        location
            .unwrap_or(shared_uid)
            .to_string_lossy()
            .into_owned(),
        items,
    ))
}

/// Scan one `$trash` directory (`files/`, `info/`, optional `directorysizes`)
/// through its already opened, verified directory descriptor.
fn scan_trash_dir_fd(
    trash_dir: &OwnedFd,
    location: &Path,
    bin_id: &str,
    tag: &str,
) -> Result<Vec<TrashItem>, TrashReason> {
    let files = match open_dir_at(trash_dir, OsStr::new("files"))? {
        Some(directory) => directory,
        None => return Ok(Vec::new()),
    };
    let info = open_dir_at(trash_dir, OsStr::new("info"))?;

    let mut names = read_dir_fd(&files)?;
    names.sort_by_key(|name| name_bytes(name));

    let mut entries: Vec<(OsString, Stat)> = Vec::new();
    let mut directory_names: HashSet<Vec<u8>> = HashSet::new();
    for name in names {
        let Some(stat) = stat_at(&files, &name)? else {
            continue;
        };
        if is_directory(&stat) {
            directory_names.insert(name_bytes(&name));
        }
        entries.push((name, stat));
    }

    let cached = if directory_names.is_empty() {
        HashMap::new()
    } else {
        read_directorysizes(trash_dir, &directory_names)
    };

    let mut items = Vec::new();
    for (name, stat) in entries {
        let name_raw = name_bytes(&name);
        let mut info_path = None;
        let mut original_path = None;
        let mut info_mtime = None;
        if let Some(info_dir) = &info {
            let mut info_name_raw = name_raw.clone();
            info_name_raw.extend_from_slice(b".trashinfo");
            let info_name = OsString::from_vec(info_name_raw);
            if let Ok(Some(info_stat)) = stat_at(info_dir, &info_name) {
                if is_regular_file(&info_stat) {
                    let path = location.join("info").join(&info_name);
                    info_path = Some(path.to_string_lossy().into_owned());
                    info_mtime = Some(info_stat.st_mtime);
                    if let Ok(Some(bytes)) =
                        read_regular_at(info_dir, &info_name, MAX_TRASHINFO_BYTES)
                    {
                        if let Some(decoded) = parse_trashinfo(&bytes) {
                            if let Some(resolved) = resolve_original(location, &decoded) {
                                original_path = Some(resolved.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
        }

        let size = if is_directory(&stat) {
            let cached_size = info_mtime.and_then(|mtime| {
                cached
                    .get(&name_raw)
                    .filter(|(_, cached_mtime)| *cached_mtime == mtime)
                    .map(|(size, _)| *size)
            });
            match cached_size {
                Some(size) => size,
                None => directory_disk_usage(&files, &name, &stat),
            }
        } else {
            stat_size(&stat)
        };

        items.push(TrashItem {
            id: format!("{bin_id}:{tag}:{}", hex_encode(&name_raw)),
            content_path: location
                .join("files")
                .join(&name)
                .to_string_lossy()
                .into_owned(),
            info_path,
            original_path,
            size,
        });
    }
    Ok(items)
}

/// Read the optional `directorysizes` cache, keeping only entries for
/// directories currently present in `files/`.
fn read_directorysizes(
    trash_dir: &OwnedFd,
    wanted: &HashSet<Vec<u8>>,
) -> HashMap<Vec<u8>, (u64, i64)> {
    let mut cached = HashMap::new();
    let Ok(Some(file)) = open_regular_stream_at(trash_dir, OsStr::new("directorysizes")) else {
        return cached;
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        match next_bounded_line(&mut reader, &mut line, MAX_DIRECTORYSIZES_LINE) {
            Ok(Some(true)) => {
                let trimmed = strip_newline(&line);
                if let Some((name, size, mtime)) = parse_directorysizes_line(trimmed) {
                    if wanted.contains(&name) {
                        cached.insert(name, (size, mtime));
                    }
                }
            }
            Ok(Some(false)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    cached
}

/// Read one line, storing at most `cap` bytes. Returns `Ok(None)` at end of
/// input, `Ok(Some(false))` for an overlong line that was discarded, and
/// `Ok(Some(true))` for a stored line.
fn next_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    cap: usize,
) -> io::Result<Option<bool>> {
    line.clear();
    let mut too_long = false;
    let mut saw_bytes = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(saw_bytes.then_some(!too_long));
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let take = newline.map_or(available.len(), |position| position + 1);
        if !too_long {
            let chunk = &available[..take];
            if line.len().saturating_add(chunk.len()) > cap {
                too_long = true;
            } else {
                line.extend_from_slice(chunk);
            }
        }
        reader.consume(take);
        saw_bytes = true;
        if newline.is_some() {
            return Ok(Some(!too_long));
        }
    }
}

fn strip_newline(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn parse_directorysizes_line(line: &[u8]) -> Option<(Vec<u8>, u64, i64)> {
    let first_space = line.iter().position(|&byte| byte == b' ')?;
    let size = std::str::from_utf8(&line[..first_space])
        .ok()?
        .parse::<u64>()
        .ok()?;
    let rest = &line[first_space + 1..];
    let second_space = rest.iter().position(|&byte| byte == b' ')?;
    let mtime = std::str::from_utf8(&rest[..second_space])
        .ok()?
        .parse::<i64>()
        .ok()?;
    let encoded_name = &rest[second_space + 1..];
    if encoded_name.is_empty() {
        return None;
    }
    let name = percent_decode(encoded_name)?;
    if name.is_empty() || name[0] == b'/' || name.contains(&b'/') {
        return None;
    }
    Some((name, size, mtime))
}

/// Disk space used by a trashed directory and its contents in bytes, matching
/// `du -B1` (the specification's directory size definition). Links are not
/// followed; their own blocks are counted.
fn directory_disk_usage(parent: &OwnedFd, name: &OsStr, stat: &Stat) -> u64 {
    let Ok(Some(directory)) = open_dir_at(parent, name) else {
        return stat_blocks_bytes(stat);
    };
    let mut total = stat_blocks_bytes(stat);
    let mut stack = vec![directory];
    while let Some(directory) = stack.pop() {
        let Ok(names) = read_dir_fd(&directory) else {
            continue;
        };
        for child in names {
            let Ok(Some(child_stat)) = stat_at(&directory, &child) else {
                continue;
            };
            total = total.saturating_add(stat_blocks_bytes(&child_stat));
            if is_directory(&child_stat) {
                if let Ok(Some(child_dir)) = open_dir_at(&directory, &child) {
                    stack.push(child_dir);
                }
            }
        }
    }
    total
}

/// Parse a `.trashinfo` file and return the decoded original path bytes.
/// The first line must be `[Trash Info]`; the first `Path=` occurrence is
/// used and other lines are ignored, as the specification requires.
pub(super) fn parse_trashinfo(data: &[u8]) -> Option<Vec<u8>> {
    let mut lines = data.split(|&byte| byte == b'\n');
    let first = strip_newline(lines.next()?);
    if first != b"[Trash Info]" {
        return None;
    }
    let mut raw_path: Option<&[u8]> = None;
    for line in lines {
        let line = strip_newline(line);
        if raw_path.is_none() {
            if let Some(value) = line.strip_prefix(b"Path=") {
                raw_path = Some(value);
            }
        }
    }
    let raw_path = raw_path?;
    if raw_path.is_empty() {
        return None;
    }
    let decoded = percent_decode(raw_path)?;
    if decoded.is_empty() || decoded.contains(&0) {
        return None;
    }
    Some(decoded)
}

fn percent_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        if byte == b'%' {
            let high = input.get(index + 1)?;
            let low = input.get(index + 2)?;
            let high = hex_value(*high)?;
            let low = hex_value(*low)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    Some(decoded)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Resolve the decoded `Path=` value. Relative paths are relative to the
/// directory containing `$trash` and must not contain `..` (specification
/// section 6).
pub(super) fn resolve_original(trash_dir: &Path, decoded: &[u8]) -> Option<PathBuf> {
    if decoded.is_empty() || decoded.contains(&0) {
        return None;
    }
    let path = PathBuf::from(OsString::from_vec(decoded.to_vec()));
    if decoded.starts_with(b"/") {
        return Some(path);
    }
    if decoded
        .split(|&byte| byte == b'/')
        .any(|part| part == b"..")
    {
        return None;
    }
    Some(trash_dir.parent()?.join(path))
}

struct Mount {
    point: PathBuf,
    filesystem: String,
}

#[cfg(target_os = "linux")]
fn mount_table() -> Result<Vec<Mount>, TrashReason> {
    let table = std::fs::read("/proc/self/mountinfo").map_err(|_| TrashReason::Io)?;
    parse_mountinfo(&table).ok_or(TrashReason::Io)
}

/// `proc_pid_mountinfo(5)`: the mount point is field 5 and the filesystem
/// follows the `-` separator. Paths are escaped as `\ooo`.
fn parse_mountinfo(table: &[u8]) -> Option<Vec<Mount>> {
    let text = |field: &[u8]| String::from_utf8(field.to_vec()).ok();
    let path = |field: &[u8]| {
        let mut bytes = Vec::with_capacity(field.len());
        let mut rest = field;
        while let Some((&byte, after)) = rest.split_first() {
            if byte == b'\\' {
                let code = std::str::from_utf8(after.get(..3)?).ok()?;
                bytes.push(u8::from_str_radix(code, 8).ok()?);
                rest = &after[3..];
            } else {
                bytes.push(byte);
                rest = after;
            }
        }
        Some(PathBuf::from(OsString::from_vec(bytes)))
    };

    table
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&[u8]> = line.split(|&byte| byte == b' ').collect();
            let separator = fields.iter().position(|&field| field == b"-")?;
            Some(Mount {
                point: path(fields.get(4)?)?,
                filesystem: text(fields.get(separator + 1)?)?,
            })
        })
        .collect()
}

fn is_network_filesystem(kind: &str) -> bool {
    matches!(
        kind,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "ceph" | "9p" | "afs" | "ncpfs"
    ) || kind.starts_with("fuse")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trash::{build_report, TrashBinState};
    use std::fs;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("temporary directory")
    }

    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }

    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
        }
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn write_info(trash: &Path, name: &str, path: &str, date: &str) {
        fs::write(
            trash.join("info").join(format!("{name}.trashinfo")),
            format!("[Trash Info]\nPath={path}\nDeletionDate={date}\n"),
        )
        .unwrap();
    }

    fn make_home_trash(root: &Path) -> PathBuf {
        let trash = root.join("Trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        trash
    }

    #[test]
    fn home_trash_follows_xdg_data_home() {
        assert_eq!(
            home_trash_dir(Some(Path::new("/data/xdg")), Path::new("/home/u")),
            PathBuf::from("/data/xdg/Trash")
        );
        assert_eq!(
            home_trash_dir(Some(Path::new("relative")), Path::new("/home/u")),
            PathBuf::from("/home/u/.local/share/Trash")
        );
        assert_eq!(
            home_trash_dir(Some(Path::new("")), Path::new("/home/u")),
            PathBuf::from("/home/u/.local/share/Trash")
        );
        assert_eq!(
            home_trash_dir(None, Path::new("/home/u")),
            PathBuf::from("/home/u/.local/share/Trash")
        );
    }

    #[test]
    fn trashinfo_parses_spec_fields_defensively() {
        let data = b"[Trash Info]\nPath=%2Fhome%2Fu%2Fa%20b%2F%FF\nDeletionDate=2024-01-02T03:04:05\nIgnored=1\n";
        assert_eq!(parse_trashinfo(data), Some(b"/home/u/a b/\xff".to_vec()));
        assert_eq!(
            parse_trashinfo(b"[Trash Info]\nPath=/a\nPath=/b\n"),
            Some(b"/a".to_vec())
        );
        assert_eq!(
            parse_trashinfo(b"[Trash Info]\nPath=/a\r\n"),
            Some(b"/a".to_vec())
        );
        assert_eq!(parse_trashinfo(b"[Wrong]\nPath=/a\n"), None);
        assert_eq!(parse_trashinfo(b"[Trash Info]\nDeletionDate=x\n"), None);
        assert_eq!(parse_trashinfo(b"[Trash Info]\nPath=/a%ZZ\n"), None);
        assert_eq!(parse_trashinfo(b"[Trash Info]\nPath=/a%00b\n"), None);
        assert_eq!(parse_trashinfo(b""), None);
    }

    #[test]
    fn relative_original_paths_resolve_from_the_trash_parent() {
        let trash = Path::new("/home/u/.local/share/Trash");
        assert_eq!(
            resolve_original(trash, b"docs/report.txt"),
            Some(PathBuf::from("/home/u/.local/share/docs/report.txt"))
        );
        assert_eq!(resolve_original(trash, b"../escape.txt"), None);
        assert_eq!(
            resolve_original(trash, b"/absolute/path"),
            Some(PathBuf::from("/absolute/path"))
        );
    }

    #[test]
    fn directorysizes_parses_lines_and_rejects_bad_names() {
        assert_eq!(
            parse_directorysizes_line(b"16384 15803468 Documents"),
            Some((b"Documents".to_vec(), 16384, 15803468))
        );
        assert_eq!(
            parse_directorysizes_line(b"123 99 Two%20Words"),
            Some((b"Two Words".to_vec(), 123, 99))
        );
        assert_eq!(parse_directorysizes_line(b"123 99 %2Fescape"), None);
        assert_eq!(parse_directorysizes_line(b"123 99 /absolute"), None);
        assert_eq!(parse_directorysizes_line(b"123 99 bad%"), None);
        assert_eq!(parse_directorysizes_line(b"bad line"), None);
        assert_eq!(parse_directorysizes_line(b"123"), None);
    }

    #[test]
    fn home_trash_lists_items_and_missing_or_broken_records() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        fs::write(trash.join("files/note.txt"), b"hello").unwrap();
        write_info(
            &trash,
            "note.txt",
            "%2Fhome%2Fu%2Fnote.txt",
            "2024-01-02T03:04:05",
        );
        fs::write(trash.join("files/orphan.txt"), b"abc").unwrap();
        fs::write(trash.join("files/broken.txt"), b"1234").unwrap();
        fs::write(trash.join("info/broken.txt.trashinfo"), b"not a trashinfo").unwrap();

        let outside = temp.path().join("secret.trashinfo");
        fs::write(
            &outside,
            b"[Trash Info]\nPath=%2Fsecret%2Foutside\nDeletionDate=x\n",
        )
        .unwrap();
        fs::write(trash.join("files/linked.txt"), b"12345").unwrap();
        symlink(&outside, trash.join("info/linked.txt.trashinfo")).unwrap();

        let bin = scan_home_trash(&trash);
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 4);
        assert_eq!(bin.bytes, 5 + 3 + 4 + 5);

        let note = bin
            .items
            .iter()
            .find(|item| item.content_path.ends_with("note.txt"))
            .unwrap();
        assert_eq!(note.original_path.as_deref(), Some("/home/u/note.txt"));
        assert!(note
            .info_path
            .as_deref()
            .unwrap()
            .ends_with("note.txt.trashinfo"));
        assert_eq!(note.size, 5);

        let orphan = bin
            .items
            .iter()
            .find(|item| item.content_path.ends_with("orphan.txt"))
            .unwrap();
        assert_eq!(orphan.original_path, None);
        assert_eq!(orphan.info_path, None);
        assert_eq!(orphan.size, 3);

        let broken = bin
            .items
            .iter()
            .find(|item| item.content_path.ends_with("broken.txt"))
            .unwrap();
        assert_eq!(broken.original_path, None);
        assert!(broken.info_path.is_some());
        assert_eq!(broken.size, 4);

        let linked = bin
            .items
            .iter()
            .find(|item| item.content_path.ends_with("linked.txt"))
            .unwrap();
        assert_eq!(
            linked.original_path, None,
            "a linked info record is not read"
        );
        assert_eq!(linked.info_path, None);

        let report = build_report(vec![bin]);
        assert_eq!(report.totals.items, 4);
        assert_eq!(report.totals.bytes, 17);
    }

    #[test]
    fn empty_trash_is_readable_and_empty() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        let bin = scan_home_trash(&trash);
        assert_eq!(bin.state, TrashBinState::Readable);
        assert!(bin.items.is_empty());
        assert_eq!(bin.bytes, 0);
    }

    #[test]
    fn unreadable_is_not_empty() {
        let temp = tempdir();
        let trash = temp.path().join("Trash");
        fs::write(&trash, b"file").unwrap();
        let bin = scan_home_trash(&trash);
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::NotADirectory));
        assert!(bin.items.is_empty());

        let locked = temp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        set_mode(&locked, 0o000);
        let _restore = RestoreMode {
            path: locked.clone(),
            mode: 0o755,
        };
        let bin = scan_home_trash(&locked);
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::PermissionDenied));
    }

    #[test]
    fn links_as_bin_or_inside_are_never_followed() {
        let temp = tempdir();
        let outside = temp.path().join("outside");
        let outside_trash = make_home_trash(&outside);
        fs::write(
            outside_trash.join("files/outside.bin"),
            vec![1_u8; 1024 * 1024],
        )
        .unwrap();

        let linked_trash = temp.path().join("linked");
        symlink(&outside_trash, &linked_trash).unwrap();
        let bin = scan_home_trash(&linked_trash);
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let home = temp.path().join("home");
        let trash = make_home_trash(&home);
        fs::create_dir_all(trash.join("files/folder")).unwrap();
        symlink(
            outside_trash.join("files/outside.bin"),
            trash.join("files/folder/big-link"),
        )
        .unwrap();
        symlink(&outside_trash, trash.join("files/top-link")).unwrap();
        let bin = scan_home_trash(&trash);
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 2);
        assert!(bin.bytes < 1024 * 1024);

        let files_link = temp.path().join("files-link");
        let trash2 = files_link.join("Trash");
        fs::create_dir_all(&trash2).unwrap();
        symlink(outside_trash.join("files"), trash2.join("files")).unwrap();
        let bin = scan_home_trash(&trash2);
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
    }

    #[test]
    fn directorysizes_cache_is_used_only_for_matching_mtime() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        fs::create_dir(trash.join("files/Reports")).unwrap();
        fs::write(trash.join("files/Reports/a.txt"), b"1234567890").unwrap();
        write_info(
            &trash,
            "Reports",
            "%2Fhome%2Fu%2FReports",
            "2024-01-02T03:04:05",
        );
        let mtime = fs::metadata(trash.join("info/Reports.trashinfo"))
            .unwrap()
            .mtime();

        fs::write(
            trash.join("directorysizes"),
            format!("123456 {mtime} Reports\ninvalid line\n999 1 %2Fescape\n"),
        )
        .unwrap();
        let bin = scan_home_trash(&trash);
        let reports = bin
            .items
            .iter()
            .find(|item| item.content_path.ends_with("Reports"))
            .unwrap();
        assert_eq!(reports.size, 123456);

        fs::write(
            trash.join("directorysizes"),
            format!("123456 {} Reports\n", mtime - 10),
        )
        .unwrap();
        let bin = scan_home_trash(&trash);
        let reports = bin
            .items
            .iter()
            .find(|item| item.content_path.ends_with("Reports"))
            .unwrap();
        assert_ne!(reports.size, 123456);
    }

    #[test]
    fn long_names_are_listed() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        let long = OsString::from("y".repeat(200));
        fs::write(trash.join("files").join(&long), b"333").unwrap();

        let bin = scan_home_trash(&trash);
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 1);
        assert_eq!(bin.items[0].size, 3);
        assert!(bin.items[0].content_path.contains(&"y".repeat(200)));
        assert!(bin.items[0]
            .id
            .ends_with(&crate::trash::hex_encode("y".repeat(200).as_bytes())));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_are_listed_with_distinct_ids() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        let first = OsString::from_vec(b"bad-\xff".to_vec());
        let second = OsString::from_vec(b"bad-\xfe".to_vec());
        fs::write(trash.join("files").join(&first), b"1").unwrap();
        fs::write(trash.join("files").join(&second), b"22").unwrap();
        fs::write(
            trash
                .join("info")
                .join(OsString::from_vec(b"bad-\xff.trashinfo".to_vec())),
            b"[Trash Info]\nPath=%2Ftmp%2Fbad-%FF\nDeletionDate=2024-01-02T03:04:05\n",
        )
        .unwrap();

        let bin = scan_home_trash(&trash);
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 2);
        let ids: HashSet<&str> = bin.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        let ff_id = format!(":{}", crate::trash::hex_encode(b"bad-\xff"));
        let fe_id = format!(":{}", crate::trash::hex_encode(b"bad-\xfe"));
        assert!(bin
            .items
            .iter()
            .any(|item| item.id.ends_with(&ff_id) && item.size == 1));
        assert!(bin
            .items
            .iter()
            .any(|item| item.id.ends_with(&fe_id) && item.size == 2));
        let non_utf8 = bin
            .items
            .iter()
            .find(|item| item.id.ends_with(&ff_id))
            .unwrap();
        assert_eq!(non_utf8.original_path.as_deref(), Some("/tmp/bad-\u{fffd}"));
        assert_eq!(bin.bytes, 3);
    }

    #[test]
    fn mount_trash_uses_private_fallback_and_ignores_other_users() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let private = mount.join(".Trash-1000");
        fs::create_dir_all(private.join("files")).unwrap();
        fs::create_dir_all(private.join("info")).unwrap();
        fs::write(private.join("files/mine.txt"), b"mine").unwrap();
        write_info(
            &private,
            "mine.txt",
            "%2Fmedia%2Fmine.txt",
            "2024-01-02T03:04:05",
        );

        let other = mount.join(".Trash-2000");
        fs::create_dir_all(other.join("files")).unwrap();
        fs::write(other.join("files/other.txt"), b"other").unwrap();

        let bin = scan_mount_trash(&mount, 1000).unwrap();
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 1);
        assert_eq!(
            bin.items[0].original_path.as_deref(),
            Some("/media/mine.txt")
        );
        assert_eq!(bin.items[0].size, 4);
        assert_eq!(bin.bytes, 4);
        assert_eq!(bin.drive, mount.to_string_lossy());
    }

    #[test]
    fn shared_trash_requires_sticky_directory_and_lists_both_locations() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let shared = mount.join(".Trash");
        fs::create_dir_all(shared.join("1000/files")).unwrap();
        fs::create_dir_all(shared.join("1000/info")).unwrap();
        fs::write(shared.join("1000/files/shared.txt"), b"shared").unwrap();
        write_info(
            &shared.join("1000"),
            "shared.txt",
            "%2Fmnt%2Fshared.txt",
            "2024-01-02T03:04:05",
        );
        let other = shared.join("2000");
        fs::create_dir_all(other.join("files")).unwrap();
        fs::write(other.join("files/other.txt"), b"other").unwrap();
        set_mode(&shared, 0o1777);

        let private = mount.join(".Trash-1000");
        fs::create_dir_all(private.join("files")).unwrap();
        fs::write(private.join("files/private.txt"), b"priv").unwrap();

        let bin = scan_mount_trash(&mount, 1000).unwrap();
        assert_eq!(bin.state, TrashBinState::Readable);
        assert_eq!(bin.items.len(), 2);
        assert_eq!(bin.bytes, 10);
        assert!(bin
            .items
            .iter()
            .any(|item| item.content_path.ends_with("shared.txt")));
        assert!(bin
            .items
            .iter()
            .any(|item| item.content_path.ends_with("private.txt")));
        assert_ne!(bin.items[0].id, bin.items[1].id);
        assert!(bin
            .items
            .iter()
            .all(|item| !item.content_path.contains("other.txt")));
    }

    #[test]
    fn shared_trash_failing_checks_is_not_used() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        let shared = mount.join(".Trash");
        fs::create_dir_all(shared.join("1000/files")).unwrap();
        fs::write(shared.join("1000/files/item.txt"), b"item").unwrap();
        set_mode(&shared, 0o0777);

        let bin = scan_mount_trash(&mount, 1000).unwrap();
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::UnsafeTrash));
        assert!(bin.items.is_empty());

        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join("1000/files")).unwrap();
        fs::write(outside.join("1000/files/outside.txt"), b"outside").unwrap();
        let linked_mount = temp.path().join("linked-mount");
        fs::create_dir(&linked_mount).unwrap();
        symlink(&outside, linked_mount.join(".Trash")).unwrap();
        let bin = scan_mount_trash(&linked_mount, 1000).unwrap();
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
        assert!(bin.items.is_empty());

        let linked_uid_mount = temp.path().join("linked-uid-mount");
        let shared2 = linked_uid_mount.join(".Trash");
        fs::create_dir_all(&shared2).unwrap();
        set_mode(&shared2, 0o1777);
        symlink(&outside, shared2.join("1000")).unwrap();
        let bin = scan_mount_trash(&linked_uid_mount, 1000).unwrap();
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));

        let linked_private_mount = temp.path().join("linked-private-mount");
        fs::create_dir(&linked_private_mount).unwrap();
        symlink(&outside, linked_private_mount.join(".Trash-1000")).unwrap();
        let bin = scan_mount_trash(&linked_private_mount, 1000).unwrap();
        assert_eq!(bin.state, TrashBinState::Unreadable);
        assert_eq!(bin.reason, Some(TrashReason::Link));
    }

    #[test]
    fn mount_without_trash_directories_is_skipped() {
        let temp = tempdir();
        let mount = temp.path().join("mount");
        fs::create_dir(&mount).unwrap();
        assert!(scan_mount_trash(&mount, 1000).is_none());
    }

    #[test]
    fn mountinfo_parses_escaped_paths_and_network_filesystems() {
        let table =
            b"36 35 98:0 / /mnt/a\\040b rw,noatime master:1 - ext4 /dev/root rw\n24 35 0:50 / /mnt/net rw - nfs4 server:/x rw\n";
        let mounts = parse_mountinfo(table).unwrap();
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].point, PathBuf::from("/mnt/a b"));
        assert_eq!(mounts[0].filesystem, "ext4");
        assert!(!is_network_filesystem(&mounts[0].filesystem));
        assert_eq!(mounts[1].filesystem, "nfs4");
        assert!(is_network_filesystem(&mounts[1].filesystem));
        assert!(is_network_filesystem("fuse.sshfs"));
        assert!(parse_mountinfo(b"36 35 98:0 / /mnt rw\n").is_none());
    }

    #[test]
    fn totals_sum_readable_linux_bins_and_ignore_unreadable_ones() {
        let temp = tempdir();
        let trash = make_home_trash(temp.path());
        fs::write(trash.join("files/a"), b"123").unwrap();
        fs::write(trash.join("files/b"), b"45").unwrap();
        let home = scan_home_trash(&trash);
        let unreadable = TrashBin::unreadable(
            "linux:mount:/mnt/x".to_string(),
            "/mnt/x".to_string(),
            "/mnt/x/.Trash-1000".to_string(),
            TrashReason::PermissionDenied,
        );
        let report = build_report(vec![home, unreadable]);
        assert_eq!(report.totals.items, 2);
        assert_eq!(report.totals.bytes, 5);
    }
}
