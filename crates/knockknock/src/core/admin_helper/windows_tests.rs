//! The pipe, its checks and the helper over it, without a prompt: the helper
//! is this test program, started as a normal child process.

use std::io::{Read as _, Write as _};
use std::os::windows::io::AsHandle as _;
use std::process::{Child, Command, Stdio};

use knockknock_engine::elevated::{identify, HelperItem, HelperRequest, HelperSession, Prepared};
use knockknock_engine::shredder::cancel::CancellationToken;
use knockknock_engine::shredder::journal::JournalStore;
use knockknock_engine::shredder::progress::NoopProgressReporter;
use knockknock_engine::shredder::types::{DeletionPolicy, RootStatus};
use windows_sys::Win32::Foundation::{
    GetHandleInformation, LocalFree, ERROR_CANCELLED, HANDLE_FLAG_INHERIT,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::super::windows::{connect as start, started};
use super::super::windows_pipe::Server;
use super::super::{random_name, Channel, StartError};
use super::*;
use crate::core::test_dir::temp_dir;

const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The name of [`helper_child`] as the test program lists it.
const CHILD: &str = "core::admin_helper::windows_helper::tests::helper_child";

/// The arguments that make this test program act as the helper.
fn child_arguments(role: &str, hash: &str, pipe: &str) -> [String; 4] {
    [
        CHILD.to_owned(),
        "--exact".to_owned(),
        "--ignored".to_owned(),
        // A second filter, which matches no test and carries the words.
        format!("kk:{role}:{hash}:{pipe}"),
    ]
}

/// Not a test of its own: what the other tests start.
#[test]
#[ignore = "started by the other tests as their helper"]
fn helper_child() {
    let Some(words) = std::env::args().find_map(|word| word.strip_prefix("kk:").map(str::to_owned))
    else {
        return;
    };
    let [role, hash, pipe] = words.split(':').collect::<Vec<_>>()[..] else {
        panic!("{words}");
    };
    if role == "silent" {
        let mut channel = connect(pipe, &own_image().unwrap()).unwrap();
        // Says nothing, and ends when the app closes the channel.
        channel.read_to_end(&mut Vec::new()).unwrap();
    } else if elevation::elevated() == Some(true) {
        let arguments = [hash.into(), pipe.into()];
        assert_eq!(run(&arguments, elevation::elevated()), SERVED);
    } else {
        let hash = knockknock_engine::elevated::hash_argument(hash).unwrap();
        serve(pipe, &hash, &own_image().unwrap()).unwrap();
    }
}

fn child(role: &str, hash: &str, pipe: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(child_arguments(role, hash, pipe))
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// A process that lives until it is killed and never connects.
fn idle() -> Child {
    Command::new("cmd")
        .args(["/c", "pause"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn handle(process: &Child) -> OwnedHandle {
    process.as_handle().try_clone_to_owned().unwrap()
}

fn failed(result: Result<Channel, StartError>) -> String {
    match result {
        Err(StartError::Failed(detail)) => detail,
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("it connected"),
    }
}

/// A request for one new file, run over the channel that `connected` makes.
fn delete_one_file(connected: impl FnOnce(&str) -> Channel) {
    let dir = temp_dir();
    // Without the `\\?\` form and the short names a temporary folder can have.
    let folder = dir.path().canonicalize().unwrap();
    let folder = folder.to_str().unwrap().trim_start_matches(r"\\?\");
    let file = Path::new(folder).join("file");
    std::fs::write(&file, b"secret content").unwrap();
    let neighbour = file.with_file_name("neighbour");
    std::fs::write(&neighbour, b"stays").unwrap();
    let (kind, identity) = identify(&file).unwrap();
    let prepared = Prepared::new(HelperRequest {
        policy: DeletionPolicy::default(),
        items: vec![HelperItem {
            target_id: "file".into(),
            path: file.clone(),
            kind,
            identity,
        }],
        homes: Vec::new(),
        folders: Vec::new(),
    })
    .unwrap();
    let channel = connected(&prepared.argument());
    let mut session = HelperSession::connect(prepared, channel.reader, channel.writer);
    let result = session.delete_files(
        &JournalStore::at(dir.path().join("journal.json")),
        &NoopProgressReporter,
        &CancellationToken::new(),
    );
    assert!(
        result.roots[0].status <= RootStatus::MayBeRecoverable,
        "{result:?}"
    );
    assert!(!file.exists());
    assert_eq!(std::fs::read(&neighbour).unwrap(), b"stays");
}

#[test]
fn a_child_process_serves_a_request_over_the_pipe() {
    let mut helper = None;
    delete_one_file(|argument| {
        start(argument, |pipe| {
            let process = child("serve", argument, pipe);
            let started = handle(&process);
            helper = Some(process);
            Ok(started)
        })
        .unwrap()
    });
    // The channel is closed, so the helper has ended.
    assert!(helper.unwrap().wait().unwrap().success());
}

/// The call that shows the prompt. CI runs it where the process already has
/// administrator rights, so none appears; a person can run it too, and then has
/// to set `KNOCKKNOCK_PROMPT=1`.
#[test]
#[ignore = "opens the administrator prompt"]
fn the_administrator_prompt_starts_the_helper() {
    assert!(
        elevation::elevated() == Some(true) || std::env::var_os("KNOCKKNOCK_PROMPT").is_some(),
        "this would open the administrator prompt; set KNOCKKNOCK_PROMPT=1 to see it"
    );
    delete_one_file(|argument| {
        start(argument, |pipe| {
            let program = std::env::current_exe().unwrap();
            let parameters = child_arguments("serve", argument, pipe).join(" ");
            started(elevation::run_as(
                &program,
                &parameters,
                SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
                SW_HIDE,
            ))
        })
        .unwrap()
    });
}

#[test]
fn closing_ends_the_wait_for_a_helper_that_says_nothing() {
    let mut helper = None;
    let mut channel = start(HASH, |pipe| {
        let process = child("silent", HASH, pipe);
        let started = handle(&process);
        helper = Some(process);
        Ok(started)
    })
    .unwrap();
    let closer = channel.closer.clone();
    let closing = std::thread::spawn(move || closer.close());
    let read = channel.reader.read(&mut [0]);
    assert_eq!(
        read.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionAborted
    );
    closing.join().unwrap();
    assert!(channel.writer.write_all(b"request").is_err());
    drop(channel);
    assert!(helper.unwrap().wait().unwrap().success());
}

#[test]
fn a_helper_that_ends_before_it_connects_does_not_leave_the_app_waiting() {
    let mut helper = None;
    let result = start(HASH, |_| {
        let process = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        let started = handle(&process);
        helper = Some(process);
        Ok(started)
    });
    let detail = failed(result);
    assert!(detail.contains("without connecting"), "{detail}");
    helper.unwrap().wait().unwrap();
}

#[test]
fn only_the_process_that_was_started_may_connect() {
    let mut helper = idle();
    let mut intruder = None;
    let result = start(HASH, |pipe| {
        // This test is not the process whose handle is returned.
        intruder = Some(connect(pipe, &own_image().unwrap()).unwrap());
        Ok(handle(&helper))
    });
    let detail = failed(result);
    assert!(detail.contains("another process"), "{detail}");
    helper.kill().unwrap();
    helper.wait().unwrap();
}

#[test]
fn a_pipe_served_by_another_program_is_refused() {
    let name = random_name().unwrap();
    let _server = Server::create(&name).unwrap();
    let error = connect(&name, Path::new(r"C:\other.exe")).unwrap_err();
    assert!(error.to_string().contains("another program"), "{error}");
}

#[test]
fn nothing_is_started_for_a_wrong_argument_and_a_refused_prompt_is_passed_on() {
    let result = start("--admin-helper", |_| panic!("started"));
    assert!(matches!(result, Err(StartError::Failed(_))));
    let result = start(HASH, |_| started(Err(ERROR_CANCELLED)));
    assert!(matches!(result, Err(StartError::Declined)));
    // Access denied, and a prompt that started nothing.
    for answer in [Err(5), Ok(null_mut())] {
        assert!(matches!(started(answer), Err(StartError::Failed(_))));
    }
}

#[test]
fn the_pipe_is_alone_private_and_not_inherited() {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{GetKernelObjectSecurity, DACL_SECURITY_INFORMATION};

    let name = random_name().unwrap();
    let _server = Server::create(&name).unwrap();
    assert!(Server::create(&name).is_err(), "a second instance");

    let client = connect(&name, &own_image().unwrap()).unwrap();
    let handle = client.as_raw_handle();
    let mut flags = 0;
    // SAFETY: the handle is open and `flags` is writable.
    assert_ne!(unsafe { GetHandleInformation(handle, &mut flags) }, 0);
    assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);

    let mut descriptor = [0u64; 128];
    let mut needed = 0;
    // SAFETY: the buffer is writable for the size passed with it.
    let read = unsafe {
        GetKernelObjectSecurity(
            handle,
            DACL_SECURITY_INFORMATION,
            descriptor.as_mut_ptr().cast(),
            size_of_val(&descriptor) as u32,
            &mut needed,
        )
    };
    assert_ne!(read, 0, "{}", io::Error::last_os_error());
    let mut text = null_mut();
    let mut length = 0;
    // SAFETY: the descriptor was just filled and both outputs are writable.
    let converted = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.as_mut_ptr().cast(),
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            &mut length,
        )
    };
    assert_ne!(converted, 0, "{}", io::Error::last_os_error());
    // SAFETY: the call returned `length` characters.
    let access =
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length as usize) });
    // SAFETY: allocated by the call for the caller, and freed once.
    unsafe { LocalFree(text.cast()) };
    let access = access.trim_end_matches('\0');
    assert!(access.starts_with("D:P("), "{access}");
    assert_eq!(access.matches('(').count(), 3, "{access}");
    assert!(
        access.contains(";;;BA)") && access.contains(";;;SY)"),
        "{access}"
    );
}

#[test]
fn only_the_exact_option_makes_this_program_the_helper() {
    let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
    for other in [&[][..], &["--restarted-as-admin"], &["x", OPTION]] {
        assert_eq!(run_if_helper(words(other).into_iter()), None, "{other:?}");
    }
    // Without both arguments it is refused before anything else.
    assert_eq!(run_if_helper(words(&[OPTION]).into_iter()), Some(REFUSED));
}

#[test]
fn wrong_arguments_and_a_start_without_rights_are_refused() {
    let pipe = "0".repeat(32);
    let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
    assert!(parse(&words(&[HASH, &pipe])).is_some());
    for wrong in [
        &[][..],
        &[HASH],
        &[HASH, &pipe, "more"],
        &["ab", &pipe],
        &[HASH, "ab"],
        &[HASH, r"..\..\other"],
        &[HASH, &"A".repeat(32)],
    ] {
        assert_eq!(parse(&words(wrong)), None, "{wrong:?}");
    }
    for rights in [Some(false), None] {
        assert_eq!(run(&words(&[HASH, &pipe]), rights), REFUSED, "{rights:?}");
    }
}
