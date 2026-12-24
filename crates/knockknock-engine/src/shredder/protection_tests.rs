//! The protection check with the real adapter. Disposable folders are
//! registered as the protected locations; no real system path is named.

use super::execute_roots_core;
use super::policy::{check_target, identity_of, ProtectedLocations, Protection};
use crate::shredder::cancel::CancellationToken;
use crate::shredder::journal::JournalStore;
use crate::shredder::progress::NoopProgressReporter;
use crate::shredder::types::{
    DeletionMethod, DeletionPolicy, ExecuteRootRequest, ExecuteRootsRequest, FailureReason,
    RootResultDto, TargetKind, WriteCheck,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const CONTENT: &[u8] = b"must stay";

/// `guarded/inner/file` (registered as a system folder) and `mine/file`,
/// under the real home because execution refuses roots outside it.
struct Fixture {
    directory: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        crate::test_support::require_disposable();
        let directory = tempfile::Builder::new()
            .prefix(".knockknock-guard-")
            .tempdir_in(std::env::home_dir().expect("home directory"))
            .expect("home fixture");
        let fixture = Self { directory };
        for file in [fixture.guarded_file(), fixture.path("mine/file")] {
            std::fs::create_dir_all(file.parent().unwrap()).expect("create folders");
            std::fs::write(file, CONTENT).expect("write file");
        }
        fixture
    }

    fn path(&self, relative: &str) -> PathBuf {
        relative
            .split('/')
            .fold(self.directory.path().to_path_buf(), |path, part| {
                path.join(part)
            })
    }

    /// The folder to register; its name is long enough to get an 8.3 name.
    fn guarded(&self) -> PathBuf {
        self.path("guarded-folder")
    }

    fn guarded_file(&self) -> PathBuf {
        self.path("guarded-folder/inner/file")
    }

    fn protection(&self) -> Protection {
        protection(vec![self.guarded()], Vec::new())
    }

    fn assert_untouched(&self) {
        assert_eq!(
            std::fs::read(self.guarded_file()).expect("the guarded file"),
            CONTENT
        );
    }
}

fn protection(system: Vec<PathBuf>, app: Vec<PathBuf>) -> Protection {
    Protection {
        locations: ProtectedLocations {
            system,
            app,
            ..ProtectedLocations::default()
        }
        .recorded()
        .expect("record the fake locations"),
        protect_system_files: true,
    }
}

fn execute(protection: &Protection, path: &Path, kind: TargetKind) -> RootResultDto {
    let journal_directory = tempfile::tempdir().expect("temporary journal directory");
    let journal = JournalStore::at(journal_directory.path().join("journal.json"));
    execute_roots_core(
        ExecuteRootsRequest {
            roots: vec![ExecuteRootRequest {
                target_id: "target".to_string(),
                path: path.to_string_lossy().into_owned(),
                kind,
            }],
        },
        DeletionPolicy {
            method: DeletionMethod::Automatic,
            write_check: WriteCheck::Off,
        },
        protection,
        Arc::new(NoopProgressReporter),
        &CancellationToken::new(),
        &journal,
    )
    .roots
    .remove(0)
}

fn check(protection: &Protection, path: &Path) -> Result<(), FailureReason> {
    check_target(path, &protection.locations, protection.protect_system_files)
}

/// Both the add-time check and the execution refuse `path` for `reason`.
fn assert_refused(protection: &Protection, path: &Path, kind: TargetKind, reason: FailureReason) {
    assert_eq!(check(protection, path), Err(reason), "{}", path.display());
    let root = execute(protection, path, kind);
    assert!(!root.root_removed);
    assert_eq!(
        root.failures.iter().map(|f| f.reason).collect::<Vec<_>>(),
        [reason],
        "{}",
        path.display()
    );
}

#[test]
fn a_protected_folder_is_refused_and_its_neighbour_is_not() {
    let fixture = Fixture::new();
    let protection = fixture.protection();

    assert_refused(
        &protection,
        &fixture.guarded_file(),
        TargetKind::File,
        FailureReason::ProtectedSystem,
    );
    // A folder that holds the protected one.
    assert_refused(
        &protection,
        fixture.directory.path(),
        TargetKind::Directory,
        FailureReason::ProtectedSystem,
    );
    fixture.assert_untouched();

    // The same setup does delete what is not protected.
    assert_eq!(check(&protection, &fixture.path("mine")), Ok(()));
    let root = execute(&protection, &fixture.path("mine"), TargetKind::Directory);
    assert!(root.root_removed, "{:?}", root.failures);
}

#[test]
fn the_program_and_its_data_survive_a_deleted_folder() {
    let fixture = Fixture::new();
    let program = fixture.path("mine/program");
    let data = fixture.path("mine/KnockKnock-data");
    std::fs::write(&program, CONTENT).unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("vault.json"), CONTENT).unwrap();
    let protection = protection(Vec::new(), vec![program.clone(), data.clone()]);

    let root = execute(&protection, &fixture.path("mine"), TargetKind::Directory);

    assert!(!root.root_removed);
    assert_eq!(root.failures.len(), 2, "{:?}", root.failures);
    assert!(root
        .failures
        .iter()
        .all(|failure| failure.reason == FailureReason::AppFolder));
    assert!(!fixture.path("mine/file").exists());
    assert_eq!(std::fs::read(program).unwrap(), CONTENT);
    assert_eq!(std::fs::read(data.join("vault.json")).unwrap(), CONTENT);
}

/// A directory link: a symlink on Unix, a junction on Windows.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create symlink");
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .expect("run mklink");
        assert!(
            status.success(),
            "mklink /J {} {}",
            link.display(),
            target.display()
        );
    }
}

/// The locations of a fake account whose home or app folder is reached
/// through a link.
fn linked_protection(home: Option<PathBuf>, app: Vec<PathBuf>) -> Protection {
    Protection {
        locations: ProtectedLocations::from_paths(Vec::new(), home, app, Vec::new())
            .expect("resolve the fake locations")
            .recorded()
            .expect("record the fake locations"),
        protect_system_files: true,
    }
}

/// The account reports the home through a link, so its parent holds that
/// link.
#[test]
fn a_link_to_the_home_folder_and_its_parent_are_refused() {
    let fixture = Fixture::new();
    let home = fixture.path("data/home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("file"), CONTENT).unwrap();
    let users = fixture.path("users");
    std::fs::create_dir(&users).unwrap();
    let link = users.join("home");
    link_dir(&home, &link);
    let protection = linked_protection(Some(link.clone()), Vec::new());

    assert_refused(
        &protection,
        &users,
        TargetKind::Directory,
        FailureReason::ProtectedHome,
    );
    assert_refused(
        &protection,
        &link,
        TargetKind::Directory,
        FailureReason::ProtectedHome,
    );
    assert_eq!(std::fs::read(home.join("file")).unwrap(), CONTENT);
}

/// The data folder is reached through a link: the link stays, its neighbour
/// goes.
#[test]
fn a_link_to_the_data_folder_is_refused() {
    let fixture = Fixture::new();
    let data = fixture.path("data/KnockKnock-data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("vault.json"), CONTENT).unwrap();
    let users = fixture.path("users");
    std::fs::create_dir(&users).unwrap();
    std::fs::write(users.join("other"), CONTENT).unwrap();
    let link = users.join("KnockKnock-data");
    link_dir(&data, &link);
    let protection = linked_protection(None, vec![link.clone()]);

    assert_refused(
        &protection,
        &link,
        TargetKind::Directory,
        FailureReason::AppFolder,
    );
    let root = execute(&protection, &users, TargetKind::Directory);
    assert!(!root.root_removed);
    assert_eq!(
        root.failures
            .iter()
            .map(|failure| (failure.path.clone(), failure.reason))
            .collect::<Vec<_>>(),
        [(
            link.to_string_lossy().into_owned(),
            FailureReason::AppFolder
        )]
    );
    assert!(!users.join("other").exists(), "its neighbour is deleted");
    assert!(link.symlink_metadata().is_ok(), "the link stays");
    assert_eq!(std::fs::read(data.join("vault.json")).unwrap(), CONTENT);
}

/// The registered name is one no path mentions, so only the identities of the
/// opened folders can refuse.
#[test]
fn the_add_time_check_compares_the_identities_of_what_it_opens() {
    let fixture = Fixture::new();
    let elsewhere = fixture.path("another-name");
    let guarded = fixture.guarded();
    let protection = Protection {
        locations: ProtectedLocations {
            system: vec![elsewhere.clone()],
            ..ProtectedLocations::default()
        }
        .record(Vec::new(), &[], &|path: &Path| {
            if path == elsewhere {
                identity_of(&guarded)
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            }
        })
        .expect("record the fake location"),
        protect_system_files: true,
    };

    assert_refused(
        &protection,
        &fixture.guarded_file(),
        TargetKind::File,
        FailureReason::ProtectedSystem,
    );
    assert_eq!(check(&protection, &fixture.path("mine/file")), Ok(()));
    fixture.assert_untouched();
}

/// A walk that cannot reach the target refuses instead of allowing it.
#[test]
fn the_add_time_check_refuses_when_the_walk_cannot_reach_the_target() {
    let fixture = Fixture::new();
    let protection = fixture.protection();
    let not_a_folder = fixture.path("mine/file");
    assert!(
        check(&protection, &not_a_folder.join("child")).is_err(),
        "a parent that cannot be opened must refuse"
    );
    assert_eq!(
        check(&protection, &fixture.path("mine/missing")),
        Err(FailureReason::NotFound)
    );
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn another_case_of_a_protected_folder_is_refused() {
    let fixture = Fixture::new();
    assert_refused(
        &fixture.protection(),
        &fixture.path("GUARDED-FOLDER/INNER/FILE"),
        TargetKind::File,
        FailureReason::ProtectedSystem,
    );
    fixture.assert_untouched();
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::process::Command;

    fn short_name(path: &Path) -> PathBuf {
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buffer = vec![0u16; 1024];
        // SAFETY: `wide` is NUL-terminated and `buffer` has its stated length.
        let length = unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), 1024) };
        assert!(length > 0 && length < 1024, "no short path name");
        PathBuf::from(OsString::from_wide(&buffer[..length as usize]))
    }

    fn command(arguments: &[&std::ffi::OsStr]) {
        let status = Command::new("cmd")
            .arg("/c")
            .args(arguments)
            .status()
            .expect("run cmd");
        assert!(status.success(), "{arguments:?}");
    }

    #[test]
    fn the_short_name_of_a_protected_folder_is_refused() {
        let fixture = Fixture::new();
        let short = short_name(&fixture.guarded());
        assert_ne!(
            short.file_name(),
            fixture.guarded().file_name(),
            "the volume creates no 8.3 names, so this test proves nothing"
        );
        assert_refused(
            &fixture.protection(),
            &short.join("inner").join("file"),
            TargetKind::File,
            FailureReason::ProtectedSystem,
        );
        fixture.assert_untouched();
    }

    #[test]
    fn a_junction_to_a_protected_folder_is_refused() {
        let fixture = Fixture::new();
        let junction = fixture.path("junction");
        command(&[
            "mklink".as_ref(),
            "/J".as_ref(),
            junction.as_os_str(),
            fixture.guarded().as_os_str(),
        ]);
        let protection = fixture.protection();
        let through = junction.join("inner").join("file");

        // Adding follows the junction to the folder that holds the target.
        assert_eq!(
            check(&protection, &through),
            Err(FailureReason::ProtectedSystem)
        );
        // Deletion does not follow it at all.
        let root = execute(&protection, &through, TargetKind::File);
        assert_eq!(
            root.failures.iter().map(|f| f.reason).collect::<Vec<_>>(),
            [FailureReason::Link]
        );
        fixture.assert_untouched();
        command(&["rmdir".as_ref(), junction.as_os_str()]);
    }

    /// A `subst` drive, removed on drop.
    struct Subst(String);

    impl Subst {
        fn new(folder: &Path) -> Self {
            let drive = ('M'..='Z')
                .map(|letter| format!("{letter}:"))
                .find(|drive| !Path::new(&format!(r"{drive}\")).exists())
                .expect("a free drive letter");
            command(&["subst".as_ref(), drive.as_ref(), folder.as_os_str()]);
            Subst(drive)
        }
    }

    impl Drop for Subst {
        fn drop(&mut self) {
            let _ = Command::new("subst").args([&self.0, "/D"]).status();
        }
    }

    #[test]
    fn a_subst_drive_over_a_protected_folder_is_refused() {
        let fixture = Fixture::new();
        let drive = Subst::new(fixture.directory.path());
        let protection = fixture.protection();
        let through = PathBuf::from(format!(r"{}\guarded-folder\inner\file", drive.0));

        assert_eq!(
            check(&protection, &through),
            Err(FailureReason::ProtectedSystem)
        );
        assert_eq!(
            check(
                &protection,
                &PathBuf::from(format!(r"{}\mine\file", drive.0))
            ),
            Ok(())
        );
        // Outside the home by name, which the home-only rule refuses as well.
        let root = execute(&protection, &through, TargetKind::File);
        assert!(!root.root_removed);
        fixture.assert_untouched();
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::ffi::OsStr;
    use std::process::Command;

    fn sudo(arguments: &[&OsStr]) {
        let status = Command::new("sudo")
            .arg("-n")
            .args(arguments)
            .status()
            .expect("run sudo");
        assert!(status.success(), "{arguments:?}");
    }

    /// A mount, removed on drop.
    struct Mounted(PathBuf);

    impl Mounted {
        fn new(options: &[&OsStr], source: &Path, point: PathBuf) -> Self {
            std::fs::create_dir(&point).expect("create mount point");
            let mut arguments = vec![OsStr::new("mount")];
            arguments.extend(options);
            arguments.extend([source.as_os_str(), point.as_os_str()]);
            sudo(&arguments);
            Mounted(point)
        }

        fn bind(source: &Path, point: PathBuf) -> Self {
            Self::new(&["--bind".as_ref()], source, point)
        }
    }

    impl Drop for Mounted {
        fn drop(&mut self) {
            sudo(&["umount".as_ref(), self.0.as_os_str()]);
        }
    }

    #[test]
    fn a_bind_mount_of_a_protected_folder_is_refused() {
        let fixture = Fixture::new();
        // The folder itself, a folder inside it, and a folder above it.
        let whole = Mounted::bind(&fixture.guarded(), fixture.path("whole"));
        let part = Mounted::bind(&fixture.path("guarded-folder/inner"), fixture.path("part"));
        let protection = fixture.protection();

        for through in [whole.0.join("inner").join("file"), part.0.join("file")] {
            assert_refused(
                &protection,
                &through,
                TargetKind::File,
                FailureReason::ProtectedSystem,
            );
        }
        fixture.assert_untouched();
    }

    #[test]
    fn a_second_mount_of_a_filesystem_is_refused() {
        let fixture = Fixture::new();
        // A disposable filesystem in an image file, mounted twice.
        let image = fixture.path("disk.img");
        std::fs::File::create(&image)
            .and_then(|file| file.set_len(16 << 20))
            .expect("create image");
        // SAFETY: these calls have no preconditions.
        let owner = unsafe { format!("root_owner={}:{}", libc::getuid(), libc::getgid()) };
        let status = Command::new("mkfs.ext4")
            .args(["-q", "-F", "-E", &owner])
            .arg(&image)
            .status()
            .expect("run mkfs.ext4");
        assert!(status.success());

        let loop_option: &[&OsStr] = &["-o".as_ref(), "loop".as_ref()];
        let first = Mounted::new(loop_option, &image, fixture.path("first"));
        std::fs::create_dir(first.0.join("guarded")).unwrap();
        std::fs::write(first.0.join("guarded").join("file"), CONTENT).unwrap();
        let loop_device = Command::new("findmnt")
            .args(["-n", "-o", "SOURCE"])
            .arg(&first.0)
            .output()
            .expect("run findmnt");
        let loop_device = String::from_utf8(loop_device.stdout).unwrap();
        let second = Mounted::new(&[], Path::new(loop_device.trim()), fixture.path("second"));
        let protection = protection(vec![first.0.join("guarded")], Vec::new());

        assert_refused(
            &protection,
            &second.0.join("guarded").join("file"),
            TargetKind::File,
            FailureReason::ProtectedSystem,
        );
        assert_eq!(
            std::fs::read(first.0.join("guarded").join("file")).unwrap(),
            CONTENT
        );
    }
}
