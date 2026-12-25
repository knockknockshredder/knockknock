//! Real `fstrim` on loop images that each test creates. The elevated command
//! line is the real one; only the prompt is replaced by the runner's
//! passwordless sudo.

use crate::cleanup::elevation::{from_pkexec, system_tool, Elevated, Runner};
use crate::cleanup::{cleanup_offer, cleanup_stored, CleanupRequest, CleanupStatus};
use crate::cleanup::{RunId, RunRecord};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

struct Sudo;

impl Runner for Sudo {
    fn elevate(&self, program: &Path, args: &[OsString]) -> Elevated {
        let pkexec = system_tool("pkexec").expect("pkexec");
        let output = Command::new("sudo")
            .arg("-n")
            .arg(pkexec)
            .arg(program)
            .args(args)
            .output()
            .unwrap();
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        from_pkexec(output.status.code(), &output.stderr)
    }
}

fn run(program: &str, args: &[&OsStr]) {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn root(args: &[&OsStr]) {
    run("sudo", &[&[OsStr::new("-n")], args].concat());
}

macro_rules! os {
    ($($arg:expr),*) => { &[$(OsStr::new($arg)),*] };
}

/// A filesystem on a sparse file, mounted through a loop device.
struct Image {
    dir: tempfile::TempDir,
    mount_point: PathBuf,
}

impl Image {
    fn new(mkfs: &str, mount_name: &[u8]) -> Self {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("image");
        std::fs::File::create(&file)
            .unwrap()
            .set_len(512 << 20)
            .unwrap();
        run(mkfs, os!["-q", &file]);
        let mount_point = dir.path().join(OsStr::from_bytes(mount_name));
        std::fs::create_dir(&mount_point).unwrap();
        root(os!["mount", "-o", "loop", &file, &mount_point]);
        let image = Self { dir, mount_point };
        let owner = Command::new("id").args(["-u"]).output().unwrap();
        root(os![
            "chown",
            String::from_utf8_lossy(&owner.stdout).trim(),
            &image.mount_point
        ]);
        image
    }

    fn unmount(&self) {
        root(os!["umount", &self.mount_point]);
    }

    fn holds(&self, marker: &[u8]) -> bool {
        let mut file = std::fs::File::open(self.dir.path().join("image")).unwrap();
        let mut buffer = vec![0u8; 1 << 20];
        let mut kept = 0;
        loop {
            let read = file.read(&mut buffer[kept..]).unwrap();
            if read == 0 {
                return false;
            }
            let filled = kept + read;
            if buffer[..filled]
                .windows(marker.len())
                .any(|window| window == marker)
            {
                return true;
            }
            // A marker may straddle two reads.
            kept = filled.min(marker.len() - 1);
            buffer.copy_within(filled - kept..filled, 0);
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // Fails when the test already unmounted, which is fine.
        let _ = Command::new("sudo")
            .args(["-n", "umount"])
            .arg(&self.mount_point)
            .output();
    }
}

fn trim_leaves_no_content(image: Image, marker: &[u8]) {
    let file = image.mount_point.join("source.txt");
    // Large enough to be stored outside the metadata.
    std::fs::write(&file, marker.repeat((1 << 20) / marker.len())).unwrap();
    run("sync", &[]);
    assert!(
        image.holds(marker),
        "the scan must be able to see the marker"
    );
    std::fs::remove_file(&file).unwrap();

    let mut record = RunRecord::new(RunId("real".into()));
    record.add_removed(&file, true, false);
    assert!(
        cleanup_offer(&record).free_space,
        "the loop device discards"
    );
    let request = CleanupRequest {
        run_ids: vec!["real".into()],
    };
    let steps = cleanup_stored(
        &Mutex::new(vec![record]),
        &request,
        &Sudo,
        &Default::default(),
    );

    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(steps[0].status, CleanupStatus::Done, "{steps:?}");
    image.unmount();
    assert!(!image.holds(marker), "content is still in the image");
}

#[test]
fn trims_a_mount_point_whose_name_is_not_utf8() {
    let image = Image::new("mkfs.ext4", b"mounted \xff");
    trim_leaves_no_content(image, b"knockknock-cleanup-marker-41d8aa07");
}

/// btrfs frees blocks only when its transaction commits, so this needs the
/// `sync` before the trim.
#[test]
fn trims_btrfs_after_flushing_it() {
    let image = Image::new("mkfs.btrfs", b"mounted");
    trim_leaves_no_content(image, b"knockknock-cleanup-marker-9f2c71d4");
}
