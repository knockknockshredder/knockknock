//! A real bind mount inside a chosen folder, in a user and mount namespace of
//! its own, which needs no rights. Skipped where the system allows none.

use super::round_trip::connect_prepared;
use super::{item, quiet, request, Sandbox};
use crate::elevated::Prepared;
use crate::shredder::types::FailureReason;
use std::process::Command;

const INSIDE: &str = "KNOCKKNOCK_IN_MOUNT_NAMESPACE";

fn namespace() -> Command {
    let mut command = Command::new("unshare");
    command.arg("--map-root-user").arg("--mount");
    command
}

#[test]
fn a_bind_mount_inside_the_chosen_folder_is_not_entered() {
    if std::env::var_os(INSIDE).is_some() {
        return delete_behind_a_bind_mount();
    }
    if !namespace()
        .arg("true")
        .status()
        .is_ok_and(|status| status.success())
    {
        eprintln!("skipped: this system gives no user and mount namespace");
        return;
    }
    let name = "elevated::tests::mounts::a_bind_mount_inside_the_chosen_folder_is_not_entered";
    let output = namespace()
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(INSIDE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
}

fn delete_behind_a_bind_mount() {
    let sandbox = Sandbox::new();
    sandbox.folder("chosen");
    let bound = sandbox.folder("chosen/bound");
    let elsewhere = sandbox.folder("elsewhere");
    let kept = sandbox.file("elsewhere/kept");
    let mounted = Command::new("mount")
        .arg("--bind")
        .args([&elsewhere, &bound])
        .status()
        .unwrap();
    assert!(mounted.success());
    let through = bound.join("kept");

    let chosen = sandbox.path("chosen");
    let request = request(vec![item(&through)]);
    let chosen = [("kept", chosen.as_path())].into();
    let mut session = connect_prepared(Prepared::within(request, &chosen).unwrap());
    let (progress, cancel) = quiet();
    let files = session.delete_files(&sandbox.journal, &progress, &cancel);

    let result = &files.roots[0];
    assert!(!result.root_removed, "{result:?}");
    assert_eq!(
        result.failures[0].reason,
        FailureReason::OtherMount,
        "{result:?}"
    );
    assert_eq!(std::fs::read(&kept).unwrap(), b"secret content");
}
