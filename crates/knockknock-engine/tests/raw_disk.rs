use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::execute_roots_core;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::policy::{ProtectedLocations, Protection};
use knockknock_engine::shredder::progress::NoopProgressReporter;
use knockknock_engine::shredder::root_execution::types::{
    ExecuteRootRequest, ExecuteRootsRequest, RootResultDto, RootStatus, TargetKind,
};
use knockknock_engine::shredder::types::DeletionPolicy;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

const CONTENT_MARKER_LEN: usize = 32;
const NAME_MARKER_LEN: usize = 8;
const MAX_MARKER_BYTES: usize = 32;
const SCAN_BUFFER_SIZE: usize = 64 * 1024;
const CONTENT_PREFIX: &[u8] = b"KKRAWCONTENT";
const CONTENT_SUFFIX: &[u8] = b"MARK";
const CONTENT_HEX_DIGITS: usize = 16;
// FAT stores long names split across directory slots, so the name marker fits
// an 8.3 short name (three-letter prefix plus five hex digits) and stays
// contiguous in FAT, exFAT, NTFS and Unix directory entries.
const NAME_PREFIX: &[u8] = b"KKR";
const NAME_SUFFIX: &[u8] = b"";
const NAME_HEX_DIGITS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Overwritten,
    MayBeRecoverable,
    Failed,
    NotStarted,
}

struct ReportedStatus {
    outcome: Outcome,
    label: &'static str,
}

fn result_status(result: &RootResultDto) -> ReportedStatus {
    match result.status {
        RootStatus::Overwritten => ReportedStatus {
            outcome: Outcome::Overwritten,
            label: "overwritten",
        },
        RootStatus::MayBeRecoverable => ReportedStatus {
            outcome: Outcome::MayBeRecoverable,
            label: "may_be_recoverable",
        },
        RootStatus::Failed => ReportedStatus {
            outcome: Outcome::Failed,
            label: "failed",
        },
        RootStatus::NotStarted => ReportedStatus {
            outcome: Outcome::NotStarted,
            label: "not_started",
        },
    }
}

fn result_errors(result: &RootResultDto) -> Vec<String> {
    let Ok(value) = serde_json::to_value(result) else {
        return Vec::new();
    };
    let mut messages = Vec::new();
    if let Some(reasons) = value.get("recoverable_reasons") {
        messages.push(format!("recoverable_reasons {reasons}"));
    }
    for key in ["errors", "failures"] {
        let Some(items) = value.get(key).and_then(|value| value.as_array()) else {
            continue;
        };
        for item in items {
            let reason = item
                .get("error_type")
                .or_else(|| item.get("reason"))
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let path = item
                .get("path")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let message = item
                .get("message")
                .or_else(|| item.get("detail"))
                .and_then(|value| value.as_str())
                .unwrap_or("");
            messages.push(format!("{reason} {path}: {message}"));
        }
    }
    messages
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerKind {
    Content,
    Name,
}

struct MarkerEntry {
    case_index: usize,
    kind: MarkerKind,
}

struct Markers {
    entries: Vec<MarkerEntry>,
}

impl Markers {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn add(&mut self, case_index: usize, kind: MarkerKind) -> u64 {
        let id = self.entries.len() as u64;
        self.entries.push(MarkerEntry { case_index, kind });
        id
    }

    fn content_marker(id: u64) -> [u8; CONTENT_MARKER_LEN] {
        let hex = format!("{id:016x}");
        let mut marker = [0u8; CONTENT_MARKER_LEN];
        let prefix_len = CONTENT_PREFIX.len();
        marker[..prefix_len].copy_from_slice(CONTENT_PREFIX);
        marker[prefix_len..prefix_len + CONTENT_HEX_DIGITS].copy_from_slice(hex.as_bytes());
        marker[prefix_len + CONTENT_HEX_DIGITS..].copy_from_slice(CONTENT_SUFFIX);
        marker
    }

    fn name_marker(id: u64) -> [u8; NAME_MARKER_LEN] {
        let hex = format!("{id:05X}");
        let mut marker = [0u8; NAME_MARKER_LEN];
        let prefix_len = NAME_PREFIX.len();
        marker[..prefix_len].copy_from_slice(NAME_PREFIX);
        marker[prefix_len..prefix_len + NAME_HEX_DIGITS].copy_from_slice(hex.as_bytes());
        marker
    }
}

fn marker_file_name(id: u64) -> String {
    format!(
        "{}.DAT",
        String::from_utf8(Markers::name_marker(id).to_vec()).expect("name marker is ASCII")
    )
}

fn write_repeated(file: &mut File, marker: &[u8], size: u64) -> io::Result<()> {
    if size == 0 {
        return Ok(());
    }
    debug_assert!(!marker.is_empty());
    let mut block = Vec::with_capacity(marker.len() * 256);
    while block.len() < marker.len() * 256 {
        block.extend_from_slice(marker);
    }
    let mut written = 0u64;
    while written < size {
        let remaining = (size - written) as usize;
        let take = remaining.min(block.len());
        file.write_all(&block[..take])?;
        written += take as u64;
    }
    Ok(())
}

fn write_marked_file(path: &Path, marker: &[u8], size: u64) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    write_repeated(&mut file, marker, size)?;
    file.sync_all()
}

struct RawCase {
    name: &'static str,
    path: PathBuf,
    kind: TargetKind,
    content_ids: Vec<u64>,
    is_reflink: bool,
    timed: bool,
}

fn build_cases(mount: &Path, fs_name: &str, markers: &mut Markers) -> io::Result<Vec<RawCase>> {
    let mut cases = Vec::new();
    for (name, size) in [
        ("file_0b", 0u64),
        ("file_100b", 100),
        ("file_4k", 4096),
        ("file_1mib_1b", 1024 * 1024 + 1),
    ] {
        let case_index = cases.len();
        let content_ids = if size > 0 {
            vec![markers.add(case_index, MarkerKind::Content)]
        } else {
            Vec::new()
        };
        let name_id = markers.add(case_index, MarkerKind::Name);
        let path = mount.join(marker_file_name(name_id));
        if let Some(content_id) = content_ids.first() {
            write_marked_file(&path, &Markers::content_marker(*content_id), size)?;
        } else {
            write_marked_file(&path, &[], size)?;
        }
        cases.push(RawCase {
            name,
            path,
            kind: TargetKind::File,
            content_ids,
            is_reflink: false,
            timed: false,
        });
    }

    let case_index = cases.len();
    let folder = mount.join("case-folder-1100");
    fs::create_dir(&folder)?;
    let mut content_ids = Vec::with_capacity(1100);
    for _ in 0..1100 {
        let content_id = markers.add(case_index, MarkerKind::Content);
        let name_id = markers.add(case_index, MarkerKind::Name);
        let path = folder.join(marker_file_name(name_id));
        write_marked_file(&path, &Markers::content_marker(content_id), 4096)?;
        content_ids.push(content_id);
    }
    cases.push(RawCase {
        name: "folder_1100",
        path: folder,
        kind: TargetKind::Directory,
        content_ids,
        is_reflink: false,
        timed: true,
    });

    if fs_name == "xfs" {
        write_reflink_case(mount, markers, &mut cases)?;
    }
    if fs_name == "ntfs" {
        #[cfg(windows)]
        write_ntfs_stream_cases(mount, markers, &mut cases)?;
        #[cfg(not(windows))]
        {
            return Err(io::Error::other("NTFS named-stream cases require Windows"));
        }
    }
    Ok(cases)
}

fn write_reflink_case(
    mount: &Path,
    markers: &mut Markers,
    cases: &mut Vec<RawCase>,
) -> io::Result<()> {
    let case_index = cases.len();
    let folder = mount.join("case-xfs-reflink");
    fs::create_dir(&folder)?;
    let content_id = markers.add(case_index, MarkerKind::Content);
    let source_name_id = markers.add(case_index, MarkerKind::Name);
    let target_name_id = markers.add(case_index, MarkerKind::Name);
    let source = folder.join(marker_file_name(source_name_id));
    let target = folder.join(marker_file_name(target_name_id));
    write_marked_file(&source, &Markers::content_marker(content_id), 4096)?;
    let status = Command::new("cp")
        .arg("--reflink=always")
        .arg(&source)
        .arg(&target)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "cp --reflink=always failed with {status}"
        )));
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(&target)?
        .sync_all()?;
    cases.push(RawCase {
        name: "xfs_reflink",
        path: folder,
        kind: TargetKind::Directory,
        content_ids: vec![content_id],
        is_reflink: true,
        timed: false,
    });
    Ok(())
}

#[cfg(windows)]
fn write_stream_marker(
    base_path: &Path,
    stream_name: &str,
    marker: &[u8],
    size: u64,
    is_directory: bool,
) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_BACKUP_SEMANTICS opens a directory handle so its named stream
    // can be created.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let stream_path = PathBuf::from(format!("{}:{stream_name}", base_path.display()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    if is_directory {
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    let mut file = options.open(&stream_path)?;
    write_repeated(&mut file, marker, size)?;
    file.sync_all()
}

#[cfg(windows)]
fn write_ntfs_stream_cases(
    mount: &Path,
    markers: &mut Markers,
    cases: &mut Vec<RawCase>,
) -> io::Result<()> {
    let case_index = cases.len();
    let content_id = markers.add(case_index, MarkerKind::Content);
    let stream_id = markers.add(case_index, MarkerKind::Content);
    let name_id = markers.add(case_index, MarkerKind::Name);
    let file_path = mount.join(marker_file_name(name_id));
    write_marked_file(&file_path, &Markers::content_marker(content_id), 4096)?;
    write_stream_marker(
        &file_path,
        "kkrawstream",
        &Markers::content_marker(stream_id),
        4096,
        false,
    )?;
    cases.push(RawCase {
        name: "ntfs_stream_file",
        path: file_path,
        kind: TargetKind::File,
        content_ids: vec![content_id, stream_id],
        is_reflink: false,
        timed: false,
    });

    let case_index = cases.len();
    let stream_id = markers.add(case_index, MarkerKind::Content);
    let name_id = markers.add(case_index, MarkerKind::Name);
    let folder_path = mount.join(marker_file_name(name_id));
    fs::create_dir(&folder_path)?;
    write_stream_marker(
        &folder_path,
        "kkrawstream",
        &Markers::content_marker(stream_id),
        4096,
        true,
    )?;
    cases.push(RawCase {
        name: "ntfs_stream_folder",
        path: folder_path,
        kind: TargetKind::Directory,
        content_ids: vec![stream_id],
        is_reflink: false,
        timed: false,
    });
    Ok(())
}

fn scan_file(path: &Path, markers: &Markers) -> io::Result<Vec<u64>> {
    let mut counts = vec![0u64; markers.entries.len()];
    let mut file = File::open(path)?;
    let mut buffer = vec![0u8; SCAN_BUFFER_SIZE + MAX_MARKER_BYTES];
    let mut carry_len = 0usize;
    loop {
        let read = file.read(&mut buffer[carry_len..carry_len + SCAN_BUFFER_SIZE])?;
        if read == 0 {
            break;
        }
        let total = carry_len + read;
        {
            let data = &buffer[..total];
            scan_family(
                data,
                carry_len,
                markers,
                CONTENT_MARKER_LEN,
                CONTENT_PREFIX,
                CONTENT_HEX_DIGITS,
                CONTENT_SUFFIX,
                MarkerKind::Content,
                1,
                &mut counts,
            );
            scan_family(
                data,
                carry_len,
                markers,
                NAME_MARKER_LEN,
                NAME_PREFIX,
                NAME_HEX_DIGITS,
                NAME_SUFFIX,
                MarkerKind::Name,
                1,
                &mut counts,
            );
            scan_family(
                data,
                carry_len,
                markers,
                NAME_MARKER_LEN,
                NAME_PREFIX,
                NAME_HEX_DIGITS,
                NAME_SUFFIX,
                MarkerKind::Name,
                2,
                &mut counts,
            );
        }
        let keep = (MAX_MARKER_BYTES - 1).min(total);
        let start = total - keep;
        buffer.copy_within(start..total, 0);
        carry_len = keep;
    }
    Ok(counts)
}

#[allow(clippy::too_many_arguments)]
fn scan_family(
    data: &[u8],
    carry_len: usize,
    markers: &Markers,
    marker_len: usize,
    prefix: &[u8],
    hex_digits: usize,
    suffix: &[u8],
    kind: MarkerKind,
    unit: usize,
    counts: &mut [u64],
) {
    debug_assert_eq!(prefix.len() + hex_digits + suffix.len(), marker_len);
    let full_len = marker_len * unit;
    let first = prefix[0];
    let mut search = 0usize;
    while let Some(relative) = data[search..].iter().position(|&byte| byte == first) {
        let pos = search + relative;
        search = pos + 1;
        if pos + full_len > data.len() {
            break;
        }
        if pos + full_len <= carry_len {
            continue;
        }
        if !ascii_matches(data, pos, prefix, unit) {
            continue;
        }
        let id_pos = pos + prefix.len() * unit;
        let mut id = 0u64;
        let mut valid = true;
        for index in 0..hex_digits {
            let offset = id_pos + index * unit;
            let digit = match hex_value(data[offset]) {
                Some(digit) => digit,
                None => {
                    valid = false;
                    break;
                }
            };
            if unit == 2 && data[offset + 1] != 0 {
                valid = false;
                break;
            }
            id = (id << 4) | u64::from(digit);
        }
        if !valid {
            continue;
        }
        let Some(entry) = markers.entries.get(id as usize) else {
            continue;
        };
        if entry.kind != kind {
            continue;
        }
        let suffix_pos = id_pos + hex_digits * unit;
        if !ascii_matches(data, suffix_pos, suffix, unit) {
            continue;
        }
        counts[id as usize] += 1;
    }
}

fn ascii_matches(data: &[u8], pos: usize, expected: &[u8], unit: usize) -> bool {
    for (index, &byte) in expected.iter().enumerate() {
        let offset = pos + index * unit;
        if data[offset] != byte {
            return false;
        }
        if unit == 2 && data[offset + 1] != 0 {
            return false;
        }
    }
    true
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn totals(markers: &Markers, counts: &[u64]) -> (u64, u64) {
    let mut content = 0u64;
    let mut names = 0u64;
    for (id, entry) in markers.entries.iter().enumerate() {
        match entry.kind {
            MarkerKind::Content => content += counts[id],
            MarkerKind::Name => names += counts[id],
        }
    }
    (content, names)
}

fn case_content_total(case: &RawCase, counts: &[u64]) -> u64 {
    case.content_ids.iter().map(|id| counts[*id as usize]).sum()
}

fn assert_self_check(fs_name: &str, markers: &Markers, counts: &[u64]) {
    for (id, entry) in markers.entries.iter().enumerate() {
        assert!(
            counts[id] > 0,
            "self-check failed on {fs_name}: {:?} marker {id} for case {} was not found in the raw image",
            entry.kind,
            entry.case_index
        );
    }
}

struct ScriptGuard {
    script: PathBuf,
    fs: String,
    image: PathBuf,
    mount: PathBuf,
    cleaned: bool,
}

impl ScriptGuard {
    fn new(script: PathBuf, fs: String, image: PathBuf, mount: PathBuf) -> Self {
        Self {
            script,
            fs,
            image,
            mount,
            cleaned: false,
        }
    }

    fn command(&self, action: &str) -> Command {
        if cfg!(windows) {
            let mount_arg = self
                .mount
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_string();
            let mut command = Command::new("powershell");
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&self.script)
                .arg(action)
                .args(["-Fs", &self.fs, "-Image"])
                .arg(&self.image)
                .args(["-Mount", &mount_arg]);
            command
        } else {
            let mut command = Command::new("sudo");
            command
                .arg("-n")
                .arg(&self.script)
                .arg(action)
                .args(["--fs", &self.fs, "--image"])
                .arg(&self.image)
                .arg("--mount")
                .arg(&self.mount);
            command
        }
    }

    fn run(&self, action: &str) -> Result<(), String> {
        let output = self
            .command(action)
            .output()
            .map_err(|error| format!("failed to start raw-disk script for {action}: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "raw-disk script {action} failed on fs {} ({:?}): status={} stdout={} stderr={}",
                self.fs,
                self.image,
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(())
    }

    fn cleanup(&mut self) -> Result<(), String> {
        self.run("cleanup")?;
        self.cleaned = true;
        Ok(())
    }
}

impl Drop for ScriptGuard {
    fn drop(&mut self) {
        if !self.cleaned {
            if let Err(error) = self.run("cleanup") {
                eprintln!("raw-disk cleanup failed in Drop: {error}");
            }
        }
    }
}

fn required_env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!(
            "{name} must be set; the raw-disk test runs only in the raw-disk job on a disposable image"
        )
    })
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate is inside the repository")
        .to_path_buf()
}

fn script_path() -> PathBuf {
    let directory = workspace_root().join("scripts").join("raw-disk");
    if cfg!(windows) {
        directory.join("windows.ps1")
    } else if cfg!(target_os = "macos") {
        directory.join("macos.sh")
    } else {
        directory.join("linux.sh")
    }
}

struct CaseRun {
    case_index: usize,
    status: ReportedStatus,
    errors: Vec<String>,
    elapsed_ms: u128,
}

fn run_engine(cases: &[RawCase], scratch: &Path) -> Vec<CaseRun> {
    let journal = JournalStore::at(scratch.join("journal.json"));
    let protection = Protection {
        locations: ProtectedLocations::detect().expect("protected locations"),
        protect_system_files: true,
    };
    let mut runs = Vec::with_capacity(cases.len());
    for (case_index, case) in cases.iter().enumerate() {
        let request = ExecuteRootsRequest {
            roots: vec![ExecuteRootRequest {
                target_id: format!("case-{case_index}"),
                path: case.path.to_string_lossy().into_owned(),
                kind: case.kind,
            }],
        };
        let started = Instant::now();
        let result = execute_roots_core(
            request,
            DeletionPolicy::default(),
            &protection,
            Arc::new(NoopProgressReporter),
            &CancellationToken::new(),
            &journal,
        );
        let elapsed_ms = started.elapsed().as_millis();
        let root = result
            .roots
            .first()
            .expect("execute_roots_core returns one result per root");
        runs.push(CaseRun {
            case_index,
            status: result_status(root),
            errors: result_errors(root),
            elapsed_ms,
        });
    }
    runs
}

fn combined_status(runs: &[CaseRun]) -> String {
    let mut labels: Vec<&str> = runs.iter().map(|run| run.status.label).collect();
    labels.sort_unstable();
    labels.dedup();
    labels.join("+")
}

fn assert_engine_results(fs_name: &str, cases: &[RawCase], runs: &[CaseRun], after: &[u64]) {
    for run in runs {
        let case = &cases[run.case_index];
        let content_after = case_content_total(case, after);
        // FAT32 and exFAT results never claim an overwrite, but it was measured
        // to reach every content byte there (CI run 51762144012).
        if run.status.outcome == Outcome::Overwritten || matches!(fs_name, "fat32" | "exfat") {
            assert_eq!(
                content_after, 0,
                "case {} on {fs_name} reported {} with {content_after} content markers left",
                case.name, run.status.label
            );
        }
        if fs_name == "btrfs" || fs_name == "apfs" {
            assert_eq!(
                run.status.outcome,
                Outcome::MayBeRecoverable,
                "case {} on {fs_name} must report MayBeRecoverable, got {} errors={:?}",
                case.name,
                run.status.label,
                run.errors
            );
        } else if case.is_reflink {
            assert_ne!(
                run.status.outcome,
                Outcome::Overwritten,
                "reflinked case {} on {fs_name} must never report Overwritten",
                case.name
            );
        } else if fs_name == "ntfs" && case.name == "file_100b" {
            // Content this small is in the MFT record, which no file overwrite
            // is known to reach.
            assert_eq!(
                run.status.outcome,
                Outcome::MayBeRecoverable,
                "resident case {} must report MayBeRecoverable, got {} errors={:?}",
                case.name,
                run.status.label,
                run.errors
            );
        } else if matches!(fs_name, "ext4" | "xfs" | "ntfs") {
            assert_eq!(
                run.status.outcome,
                Outcome::Overwritten,
                "case {} on {fs_name} should report Overwritten, got {} errors={:?}",
                case.name,
                run.status.label,
                run.errors
            );
        } else {
            assert!(
                matches!(
                    run.status.outcome,
                    Outcome::Overwritten | Outcome::MayBeRecoverable
                ),
                "case {} on {fs_name} failed: {} errors={:?}",
                case.name,
                run.status.label,
                run.errors
            );
        }
        if matches!(
            run.status.outcome,
            Outcome::Overwritten | Outcome::MayBeRecoverable
        ) {
            assert!(
                !case.path.exists(),
                "case {} on {fs_name} was reported deleted ({}) but {} still exists",
                case.name,
                run.status.label,
                case.path.display()
            );
        }
    }
}

#[test]
#[ignore = "requires KNOCKKNOCK_RAW_MOUNT, KNOCKKNOCK_RAW_IMAGE and KNOCKKNOCK_RAW_FS on a disposable image"]
fn raw_disk_residue() {
    let mount = PathBuf::from(required_env("KNOCKKNOCK_RAW_MOUNT"));
    let image = PathBuf::from(required_env("KNOCKKNOCK_RAW_IMAGE"));
    let fs_name = required_env("KNOCKKNOCK_RAW_FS");

    #[cfg(unix)]
    fs::create_dir_all(&mount).expect("create mount directory");
    #[cfg(windows)]
    let _ = &mount;

    let mut guard = ScriptGuard::new(script_path(), fs_name.clone(), image.clone(), mount.clone());
    if let Err(error) = guard.run("prepare") {
        panic!("{error}");
    }

    let mut markers = Markers::new();
    let cases = build_cases(&mount, &fs_name, &mut markers).expect("write raw-disk cases");
    guard
        .run("unmount")
        .unwrap_or_else(|error| panic!("{error}"));

    let before = scan_file(&image, &markers).expect("scan raw image before deletion");
    assert_self_check(&fs_name, &markers, &before);
    let (content_before, names_before) = totals(&markers, &before);

    guard
        .run("remount")
        .unwrap_or_else(|error| panic!("{error}"));
    let scratch = tempfile::tempdir().expect("temporary journal directory");
    let runs = run_engine(&cases, scratch.path());
    guard
        .run("unmount")
        .unwrap_or_else(|error| panic!("{error}"));

    let after = scan_file(&image, &markers).expect("scan raw image after deletion");
    let (content_after, names_after) = totals(&markers, &after);
    let status = combined_status(&runs);
    println!(
        "RAW fs={fs_name} content_before={content_before} content_after={content_after} names_before={names_before} names_after={names_after} status={status}"
    );
    for run in &runs {
        let case = &cases[run.case_index];
        if case.timed {
            println!(
                "RAW_TIME fs={fs_name} case={} ms={}",
                case.name, run.elapsed_ms
            );
        }
        for error in &run.errors {
            println!(
                "RAW_ERROR fs={fs_name} case={} status={} error={error}",
                case.name, run.status.label
            );
        }
    }

    assert_engine_results(&fs_name, &cases, &runs, &after);
    guard.cleanup().unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn scanner_finds_markers_across_read_buffer_boundaries() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("small-image.bin");
    let mut markers = Markers::new();
    let content_id = markers.add(0, MarkerKind::Content);
    let name_id = markers.add(0, MarkerKind::Name);
    let content = Markers::content_marker(content_id);
    let name = Markers::name_marker(name_id);
    let name_utf16: Vec<u8> = name.iter().flat_map(|&byte| [byte, 0u8]).collect();

    let mut data = vec![0u8; SCAN_BUFFER_SIZE * 2 + 200];
    data[500..500 + CONTENT_MARKER_LEN].copy_from_slice(&content);
    let boundary = SCAN_BUFFER_SIZE - 10;
    data[boundary..boundary + CONTENT_MARKER_LEN].copy_from_slice(&content);
    let boundary = SCAN_BUFFER_SIZE * 2 - 8;
    data[boundary..boundary + name_utf16.len()].copy_from_slice(&name_utf16);
    fs::write(&path, &data).expect("write scanner fixture");

    let counts = scan_file(&path, &markers).expect("scan fixture");
    assert_eq!(counts[content_id as usize], 2);
    assert_eq!(counts[name_id as usize], 1);
}
