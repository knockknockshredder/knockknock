//! Real `Defrag.exe` on virtual disks that each test creates. The runner is
//! already an administrator without a UAC prompt.

use crate::cleanup::{cleanup_offer, cleanup_stored, elevation, CleanupRequest, CleanupStatus};
use crate::cleanup::{RunId, RunRecord};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;

/// A virtual disk the test creates and detaches.
struct Disk {
    dir: tempfile::TempDir,
    letter: char,
}

fn diskpart(dir: &Path, script: &str) -> Output {
    let file = dir.join("diskpart.txt");
    std::fs::write(&file, script).unwrap();
    let program = elevation::system_tool("diskpart.exe").expect("diskpart.exe");
    Command::new(program).arg("/s").arg(&file).output().unwrap()
}

fn free_letter() -> char {
    // A drive without media is assigned although its root does not exist.
    // SAFETY: the call takes no arguments.
    let assigned = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    ('D'..='Z')
        .rev()
        .find(|&letter| assigned & (1 << (letter as u32 - 'A' as u32)) == 0)
        .expect("a free drive letter")
}

impl Disk {
    /// `kind` is a diskpart VHD type; `finish` runs after the partition has its
    /// letter.
    fn new(kind: &str, letter: char, finish: &[&str]) -> Self {
        crate::test_support::require_disposable();
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("trim.vhdx");
        let mut script = format!(
            "create vdisk file=\"{}\" maximum=200 type={kind}\r\n\
             attach vdisk\r\n\
             create partition primary\r\n",
            image.display()
        );
        for line in finish {
            script.push_str(&line.replace("{letter}", &letter.to_string()));
            script.push_str("\r\n");
        }
        let created = diskpart(dir.path(), &script);
        assert!(
            created.status.success(),
            "diskpart failed: {}\n{}",
            String::from_utf8_lossy(&created.stdout),
            String::from_utf8_lossy(&diskpart(dir.path(), "list volume\r\n").stdout)
        );
        Self { dir, letter }
    }

    fn formatted() -> Self {
        Self::new(
            "expandable",
            free_letter(),
            &["format fs=ntfs quick", "assign letter={letter}"],
        )
    }

    fn drive(&self) -> String {
        format!("{}:", self.letter)
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let image = self.dir.path().join("trim.vhdx");
        // Not asserted: a hosted runner answered "already detached" here after
        // a passing test, and the machine is thrown away anyway.
        diskpart(
            self.dir.path(),
            &format!(
                "select vdisk file=\"{}\"\r\ndetach vdisk\r\n",
                image.display()
            ),
        );
    }
}

#[test]
fn retrims_a_virtual_disk_through_the_elevated_system_tool() {
    let disk = Disk::formatted();
    let gone = PathBuf::from(format!("{}\\removed.bin", disk.drive()));
    std::fs::write(&gone, vec![7u8; 1 << 20]).unwrap();
    std::fs::remove_file(&gone).unwrap();

    let mut run = RunRecord::new(RunId("real".into()));
    run.add_removed(&gone, true, false);
    assert!(cleanup_offer(&run).free_space, "the disk reports trim");

    let request = CleanupRequest {
        run_ids: vec!["real".into()],
    };
    let steps = cleanup_stored(
        &Mutex::new(vec![run]),
        &request,
        &elevation::SystemRunner,
        &Default::default(),
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(
        steps[0].status,
        CleanupStatus::NotChecked,
        "{}",
        steps[0].detail
    );
    assert_eq!(steps[0].volume, disk.drive());
}

/// Why Windows never reports a trim as done, and passes one drive per call.
#[test]
fn defrag_exits_zero_when_it_cannot_trim() {
    let good = Disk::formatted();
    let unformatted = Disk::new("expandable", free_letter(), &["assign letter={letter}"]);
    let read_only = Disk::new(
        "expandable",
        free_letter(),
        &[
            "format fs=ntfs quick",
            "assign letter={letter}",
            "attributes volume set readonly",
        ],
    );
    let missing = format!("{}:", free_letter());
    let defrag = elevation::system_tool("Defrag.exe").expect("Defrag.exe");

    let retrim = |drives: &[&str]| {
        let output = Command::new(&defrag)
            .args(drives)
            .arg("/L")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert_eq!(output.status.code(), Some(0), "{drives:?}: {text}");
        text
    };

    let good = good.drive();
    // The error codes show that these calls failed although they exited 0.
    assert!(retrim(&[&read_only.drive()]).contains("0x89000016"));
    for bad in [unformatted.drive(), missing] {
        assert!(retrim(&[&bad]).contains("0x89000001"));
        let both = retrim(&[&good, &bad]);
        assert!(both.contains("0x89000001"), "{both}");
        assert!(!both.contains("Invoking retrim"), "{both}");
    }
}
