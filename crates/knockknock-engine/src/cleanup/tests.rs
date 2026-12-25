use super::*;
use crate::shredder::cancel::{begin_global_operation, global_state_test_guard};
use crate::shredder::root_execution::types::{
    BatchRootResult, RootResultDto, RootStatus, TargetKind,
};

fn volume(mount_point: &str) -> RunVolume {
    RunVolume {
        mount_point: PathBuf::from(mount_point),
        device: mount_point.to_string(),
        trim_supported: true,
    }
}

fn plain_volume(mount_point: &str) -> RunVolume {
    RunVolume {
        mount_point: PathBuf::from(mount_point),
        device: mount_point.to_string(),
        trim_supported: false,
    }
}

fn run_record(run: &str, volumes: Vec<RunVolume>) -> RunRecord {
    let mut record = RunRecord::new(RunId(run.to_string()));
    record.volumes = volumes;
    record
}

fn record(run: &str, volumes: Vec<RunVolume>) -> Mutex<Vec<RunRecord>> {
    Mutex::new(vec![run_record(run, volumes)])
}

fn request(runs: &[&str]) -> CleanupRequest {
    CleanupRequest {
        run_ids: runs.iter().map(|run| run.to_string()).collect(),
    }
}

/// Fails the test if anything would be elevated.
#[cfg(any(target_os = "linux", windows))]
struct NeverElevate;

#[cfg(any(target_os = "linux", windows))]
impl elevation::Runner for NeverElevate {
    fn elevate(&self, program: &Path, args: &[std::ffi::OsString]) -> elevation::Elevated {
        panic!("elevated {program:?} {args:?}");
    }
}

#[cfg(any(target_os = "linux", windows))]
const NO_RUNNER: &Runner = &NeverElevate;
#[cfg(not(any(target_os = "linux", windows)))]
const NO_RUNNER: &Runner = &();

#[test]
fn offers_only_what_a_volume_supports() {
    let mut plain = volume("plain");
    plain.trim_supported = false;
    let mut run = run_record("a", vec![plain]);

    let offer = cleanup_offer(&run);
    assert!(!offer.free_space);
    assert_eq!(offer.restart_to_finish, cfg!(target_os = "macos"));

    run.volumes.push(volume("ssd"));
    assert!(cleanup_offer(&run).free_space);
}

#[test]
fn only_a_removal_that_a_trim_helps_is_recorded() {
    let gone = std::env::temp_dir().join("knockknock-cleanup-removed");
    for (may_be_recoverable, on_ssd, volumes) in
        [(false, false, 0), (true, false, 1), (false, true, 1)]
    {
        let mut run = RunRecord::new(RunId("a".into()));
        run.add_removed(&gone, may_be_recoverable, on_ssd);
        run.add_removed(&gone, may_be_recoverable, on_ssd);
        assert_eq!(run.volumes.len(), volumes);
    }
}

#[test]
fn an_old_or_invented_run_is_refused_and_keeps_the_record() {
    let store = record("current", vec![volume("data")]);

    for bad in ["older", "invented", ""] {
        let steps = cleanup_stored(
            &store,
            &request(&[bad]),
            NO_RUNNER,
            &CancellationToken::new(),
        );
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].status, CleanupStatus::Failed);
        assert_eq!(steps[0].volume, "");
        assert_eq!(lock(&store).len(), 1, "{bad:?} dropped the record");
    }
}

#[test]
fn the_record_is_dropped_when_there_is_nothing_to_trim() {
    let store = record("current", Vec::new());
    assert!(cleanup_stored(
        &store,
        &request(&["current"]),
        NO_RUNNER,
        &CancellationToken::new()
    )
    .is_empty());
    assert!(lock(&store).is_empty());
}

#[test]
fn the_record_is_dropped_when_cleanup_ends() {
    let mut plain = volume("data");
    plain.trim_supported = false;
    let store = record("current", vec![plain]);
    let steps = cleanup_stored(
        &store,
        &request(&["current"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].status, CleanupStatus::Unsupported);
    assert!(lock(&store).is_empty());
    assert_eq!(
        cleanup_stored(
            &store,
            &request(&["current"]),
            NO_RUNNER,
            &CancellationToken::new()
        )[0]
        .status,
        CleanupStatus::Failed
    );
}

#[test]
fn two_runs_on_the_same_drive_are_trimmed_once() {
    let store = Mutex::new(Vec::new());
    store_run_in(&store, run_record("one", vec![plain_volume("same")]));
    store_run_in(&store, run_record("two", vec![plain_volume("same")]));

    let steps = cleanup_stored(
        &store,
        &request(&["one", "two"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );

    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(steps[0].volume, "same");
    assert_eq!(steps[0].status, CleanupStatus::Unsupported);
    assert!(lock(&store).is_empty(), "both records are used up");
}

#[test]
fn two_runs_on_two_drives_trim_both() {
    let store = Mutex::new(Vec::new());
    store_run_in(&store, run_record("one", vec![plain_volume("first")]));
    store_run_in(&store, run_record("two", vec![plain_volume("second")]));

    let steps = cleanup_stored(
        &store,
        &request(&["one", "two"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );

    let volumes: Vec<&str> = steps.iter().map(|step| step.volume.as_str()).collect();
    assert_eq!(volumes, ["first", "second"]);
    assert!(steps
        .iter()
        .all(|step| step.status == CleanupStatus::Unsupported));
    assert!(lock(&store).is_empty());
}

#[test]
fn a_failed_second_run_leaves_the_first_record_usable() {
    let store = Mutex::new(Vec::new());
    store_run_in(&store, run_record("first", vec![plain_volume("data")]));
    // The second command failed before it could store its own record.
    let steps = cleanup_stored(
        &store,
        &request(&["first"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].volume, "data");
    assert!(lock(&store).is_empty());
}

#[test]
fn an_unknown_id_refuses_the_request_and_runs_nothing() {
    let store = Mutex::new(vec![
        run_record("one", vec![volume("first")]),
        run_record("two", vec![volume("second")]),
    ]);

    let steps = cleanup_stored(
        &store,
        &request(&["one", "missing"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );

    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].status, CleanupStatus::Failed);
    assert_eq!(steps[0].volume, "");
    assert_eq!(steps[0].detail, "refused: unknown run");
    assert_eq!(lock(&store).len(), 2, "a refused request keeps the records");
}

#[test]
fn a_new_review_discards_records_from_earlier_confirmations() {
    let store = record("old", vec![plain_volume("data")]);

    discard_runs_in(&store);

    let steps = cleanup_stored(
        &store,
        &request(&["old"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].status, CleanupStatus::Failed);
    assert!(lock(&store).is_empty());
}

fn root_result(
    path: &Path,
    root_removed: bool,
    files_may_be_recoverable: u64,
    on_ssd: bool,
) -> RootResultDto {
    RootResultDto {
        target_id: "target".to_string(),
        requested_path: path.to_string_lossy().into_owned(),
        kind: TargetKind::File,
        status: if files_may_be_recoverable > 0 {
            RootStatus::MayBeRecoverable
        } else {
            RootStatus::Failed
        },
        root_removed,
        files_overwritten: 0,
        files_may_be_recoverable,
        files_failed: 0,
        files_not_started: 0,
        directories_removed: 0,
        links_removed: 0,
        bytes_overwritten: 0,
        write_check: crate::shredder::types::WriteCheckOutcome::NotRun,
        recoverable_reasons: Vec::new(),
        failures: Vec::new(),
        on_ssd,
    }
}

#[test]
fn only_roots_that_removed_something_enter_the_run_record() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let gone = temp.path().join("gone.txt");
    std::fs::write(&gone, b"gone").expect("write removed file");
    let failed_dir = temp.path().join("failed");
    std::fs::create_dir_all(&failed_dir).expect("create failed folder");
    let failed = failed_dir.join("failed.txt");
    std::fs::write(&failed, b"still there").expect("write failed file");

    let result = BatchRootResult {
        run_id: "run-1".to_string(),
        roots: vec![
            root_result(&gone, true, 1, false),
            root_result(&failed, false, 0, true),
        ],
    };
    let record = crate::shredder::cleanup_run(&result);

    assert_eq!(record.run_id, RunId("run-1".to_string()));
    assert!(record.directories.contains(temp.path()));
    assert!(
        !record.directories.contains(&failed_dir),
        "a root that removed nothing must not be recorded"
    );
}

#[test]
fn a_volume_without_trim_is_unsupported_and_never_elevated() {
    let mut plain = volume("data");
    plain.trim_supported = false;
    let store = record("current", vec![plain]);
    let steps = cleanup_stored(
        &store,
        &request(&["current"]),
        NO_RUNNER,
        &CancellationToken::new(),
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].status, CleanupStatus::Unsupported);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_offers_a_restart_and_no_trim() {
    let mut run = RunRecord::new(RunId("a".into()));
    let gone = std::env::temp_dir().join("knockknock-cleanup-removed");
    run.add_removed(&gone, true, true);

    let offer = cleanup_offer(&run);
    assert!(!offer.free_space);
    assert!(offer.restart_to_finish);
}

#[cfg(any(target_os = "linux", windows))]
mod prompts {
    use super::*;
    use elevation::{Elevated, Runner};
    use std::cell::RefCell;
    use std::ffi::OsString;

    /// Answers prompts in the order given and records which volumes were asked.
    /// A volume named `gone` fails the checks before its prompt.
    struct Fake {
        answers: RefCell<Vec<Elevated>>,
        asked: RefCell<Vec<OsString>>,
    }

    impl Runner for Fake {
        fn prepare(&self, volume: &RunVolume) -> Result<(PathBuf, Vec<OsString>), String> {
            if volume.mount_point == Path::new("gone") {
                return Err("gone".to_string());
            }
            Ok(("tool".into(), vec![volume.mount_point.clone().into()]))
        }

        fn elevate(&self, _program: &Path, args: &[OsString]) -> Elevated {
            self.asked.borrow_mut().push(args[0].clone());
            self.answers.borrow_mut().remove(0)
        }
    }

    fn trim(mount_points: &[&str], answers: Vec<Elevated>) -> (Vec<CleanupStatus>, Vec<OsString>) {
        let volumes = mount_points.iter().map(|point| volume(point)).collect();
        let store = record("current", volumes);
        let fake = Fake {
            answers: RefCell::new(answers),
            asked: RefCell::new(Vec::new()),
        };
        let steps = cleanup_stored(
            &store,
            &request(&["current"]),
            &fake,
            &CancellationToken::new(),
        );
        let named: Vec<&str> = steps.iter().map(|step| step.volume.as_str()).collect();
        assert_eq!(named, mount_points);
        (
            steps.iter().map(|step| step.status).collect(),
            fake.asked.into_inner(),
        )
    }

    use CleanupStatus::{Declined, Failed};

    /// Exit code 0 confirms a trim on Linux only.
    const RAN: CleanupStatus = if cfg!(windows) {
        CleanupStatus::NotChecked
    } else {
        CleanupStatus::Done
    };

    #[test]
    fn two_runs_on_the_same_drive_prompt_once() {
        let store = Mutex::new(vec![
            run_record("one", vec![volume("a")]),
            run_record("two", vec![volume("a")]),
        ]);
        let fake = Fake {
            answers: RefCell::new(vec![Elevated::Exited(0)]),
            asked: RefCell::new(Vec::new()),
        };

        let steps = cleanup_stored(
            &store,
            &request(&["one", "two"]),
            &fake,
            &CancellationToken::new(),
        );

        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].volume, "a");
        assert_eq!(steps[0].status, RAN);
        assert_eq!(fake.asked.into_inner(), [OsString::from("a")]);
    }

    #[test]
    fn two_runs_on_two_drives_prompt_for_each_drive() {
        let store = Mutex::new(vec![
            run_record("one", vec![volume("a")]),
            run_record("two", vec![volume("b")]),
        ]);
        let fake = Fake {
            answers: RefCell::new(vec![Elevated::Exited(0), Elevated::Exited(0)]),
            asked: RefCell::new(Vec::new()),
        };

        let steps = cleanup_stored(
            &store,
            &request(&["one", "two"]),
            &fake,
            &CancellationToken::new(),
        );

        assert_eq!(
            steps
                .iter()
                .map(|step| step.volume.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(
            fake.asked.into_inner(),
            [OsString::from("a"), OsString::from("b")]
        );
    }

    #[test]
    fn a_failed_volume_does_not_stop_the_others() {
        let (statuses, asked) = trim(
            &["a", "gone", "b", "c"],
            vec![
                Elevated::Exited(0),
                Elevated::Exited(1),
                Elevated::Exited(0),
            ],
        );
        assert_eq!(statuses, [RAN, Failed, Failed, RAN]);
        assert_eq!(asked, ["a", "b", "c"]);
    }

    #[test]
    fn a_declined_prompt_is_not_followed_by_another() {
        let (statuses, asked) = trim(
            &["a", "b", "c"],
            vec![Elevated::Exited(0), Elevated::Declined],
        );
        assert_eq!(statuses, [RAN, Declined, Declined]);
        assert_eq!(asked, ["a", "b"]);
    }

    /// The user presses Stop while the volume is prepared or its prompt is open.
    struct Stops {
        token: CancellationToken,
        while_preparing: bool,
        asked: RefCell<Vec<OsString>>,
    }

    impl Runner for Stops {
        fn prepare(&self, volume: &RunVolume) -> Result<(PathBuf, Vec<OsString>), String> {
            if self.while_preparing {
                self.token.cancel();
            }
            Ok(("tool".into(), vec![volume.mount_point.clone().into()]))
        }

        fn elevate(&self, _program: &Path, args: &[OsString]) -> Elevated {
            self.asked.borrow_mut().push(args[0].clone());
            self.token.cancel();
            Elevated::Exited(0)
        }
    }

    #[test]
    fn no_prompt_is_opened_after_stop() {
        for (while_preparing, prompts) in [(false, 1), (true, 0)] {
            let stops = Stops {
                token: CancellationToken::new(),
                while_preparing,
                asked: RefCell::new(Vec::new()),
            };
            let store = record("current", vec![volume("a"), volume("b")]);

            let steps = cleanup_stored(&store, &request(&["current"]), &stops, &stops.token);

            let statuses: Vec<CleanupStatus> = steps.iter().map(|step| step.status).collect();
            let first = if prompts == 1 {
                RAN
            } else {
                CleanupStatus::NotStarted
            };
            assert_eq!(statuses, [first, CleanupStatus::NotStarted]);
            assert_eq!(stops.asked.into_inner().len(), prompts);
        }
    }

    #[test]
    fn stop_from_an_earlier_operation_does_not_skip_a_new_cleanup() {
        let _state = global_state_test_guard();
        begin_global_operation().cancel();
        begin_global_operation();
        let fake = Fake {
            answers: RefCell::new(vec![Elevated::Exited(0)]),
            asked: RefCell::new(Vec::new()),
        };
        let store = record("current", vec![volume("a")]);
        let cancel = get_global_token().expect("an operation was begun");

        let steps = cleanup_stored(&store, &request(&["current"]), &fake, &cancel);

        assert_eq!(steps[0].status, RAN);
    }

    #[test]
    fn a_prompt_that_cannot_be_shown_is_not_tried_again() {
        let (statuses, asked) = trim(&["a", "b"], vec![Elevated::Failed("no".into())]);
        assert_eq!(statuses, [Failed, Failed]);
        assert_eq!(asked, ["a"]);
    }
}

/// The real checks before a prompt. Nothing is elevated.
#[cfg(any(target_os = "linux", windows))]
mod checks {
    use super::*;

    /// The volume holding the temporary directory, as a run would record it.
    fn real_volume() -> RunVolume {
        let dir = tempfile::tempdir().unwrap();
        let mut volume = trim::volume_of(&dir.path().join("removed")).unwrap();
        volume.trim_supported = true;
        volume
    }

    #[test]
    fn the_command_names_the_recorded_volume() {
        let volume = real_volume();
        let (program, args) = trim::prepare(&volume).unwrap();
        assert!(program.is_absolute());
        assert_eq!(args, trim::trim_args(&volume.mount_point).unwrap());
        assert_eq!(args[0], volume.mount_point.as_os_str());
    }

    #[test]
    fn another_volume_at_the_mount_point_is_never_elevated() {
        let mut volume = real_volume();
        volume.device.push('0');
        let store = record("current", vec![volume]);
        let steps = cleanup_stored(
            &store,
            &request(&["current"]),
            NO_RUNNER,
            &CancellationToken::new(),
        );
        assert_eq!(steps[0].status, CleanupStatus::Failed, "{steps:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_that_is_no_mount_point_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut volume = real_volume();
        volume.mount_point = dir.path().to_path_buf();
        assert!(trim::prepare(&volume).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fstrim_gets_only_an_absolute_path() {
        for bad in ["", "-a", "--all", "mnt/data", "./-a"] {
            assert!(trim::trim_args(Path::new(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(
            trim::trim_args(Path::new("/mnt/my data")).unwrap(),
            ["/mnt/my data"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn defrag_gets_only_one_drive_letter() {
        for bad in [
            "",
            "C",
            "c:",
            r"C:\",
            "C: D:",
            "/C",
            "/AllConcurrent",
            r"\\server\share",
            "CC:",
        ] {
            assert!(trim::trim_args(Path::new(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(trim::trim_args(Path::new("C:")).unwrap(), ["C:", "/L"]);
    }

    #[cfg(windows)]
    #[test]
    fn only_a_lettered_drive_root_is_taken() {
        assert_eq!(trim::parse_drive(r"c:\").as_deref(), Some("C:"));
        assert_eq!(trim::parse_drive(r"\\?\D:\").as_deref(), Some("D:"));
        for other in [r"C:\mounted\", r"\\server\share\", r"\\?\Volume{1}\"] {
            assert_eq!(trim::parse_drive(other), None, "{other}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mount_points_are_read_as_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let table = b"36 35 98:0 / /mnt/a\\040b\xff rw,noatime master:1 - ext4 /dev/sda1 rw\n\
                      37 35 0:31 /sub /mnt/ro ro,relatime - btrfs /dev/loop0 rw\n";
        let mounts = trim::parse_mounts(table);
        assert_eq!(mounts.len(), 2);
        assert_eq!((mounts[0].id, mounts[0].device.as_str()), (36, "98:0"));
        assert_eq!(mounts[0].point.as_os_str().as_bytes(), b"/mnt/a b\xff");
        assert_eq!(mounts[0].source, Path::new("/dev/sda1"));
        assert!(!mounts[0].read_only && mounts[1].read_only);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pkexec_exit_codes_are_told_apart() {
        use elevation::{from_pkexec, Elevated};
        assert!(matches!(from_pkexec(Some(126), b""), Elevated::Declined));
        assert!(matches!(from_pkexec(Some(127), b""), Elevated::Failed(_)));
        assert!(matches!(from_pkexec(None, b""), Elevated::Failed(_)));
        assert!(matches!(from_pkexec(Some(0), b""), Elevated::Exited(0)));
        assert!(matches!(from_pkexec(Some(32), b""), Elevated::Exited(32)));
    }
}

#[cfg(all(target_os = "linux", feature = "disposable-tests"))]
mod real_linux;

#[cfg(all(windows, feature = "disposable-tests"))]
mod real_windows;
