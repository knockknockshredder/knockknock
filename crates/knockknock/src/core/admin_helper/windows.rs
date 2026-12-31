//! Windows: this program starts again through the administrator prompt, as the
//! helper, and connects back over a named pipe.

use std::os::windows::io::{FromRawHandle as _, OwnedHandle};

use windows_sys::Win32::Foundation::{ERROR_CANCELLED, HANDLE};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::windows_helper::OPTION;
use super::windows_pipe::Server;
use super::{check_argument, random_name, Channel, StartError, Starter, Unavailable};
use crate::core::elevation;

pub(super) struct Windows;

impl Starter for Windows {
    /// Offered where the restart is: from the limited half of the same account.
    fn availability(&self) -> Result<(), Unavailable> {
        elevation::same_user_prompt().map_err(Unavailable::Account)?;
        // Without the hold another program could take the file's place while
        // the prompt is open.
        elevation::held_program().ok_or(Unavailable::NoHelper)?;
        Ok(())
    }

    fn start(&self, argument: &str) -> Result<Channel, StartError> {
        self.availability().map_err(StartError::Unavailable)?;
        let program = elevation::held_program();
        let program = program.ok_or(StartError::Unavailable(Unavailable::NoHelper))?;
        connect(argument, |pipe| {
            // Both arguments are hexadecimal digits, so nothing needs quoting.
            let parameters = format!("{OPTION} {argument} {pipe}");
            let mask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
            started(elevation::run_as(program, &parameters, mask, SW_HIDE))
        })
    }
}

/// The process handle of what the prompt started.
pub(super) fn started(answer: Result<HANDLE, u32>) -> Result<OwnedHandle, StartError> {
    match answer {
        Ok(process) if process.is_null() => {
            Err(StartError::Failed("no process was started".to_owned()))
        }
        // SAFETY: a handle that was asked for belongs to the caller, and only
        // this owns it.
        Ok(process) => Ok(unsafe { OwnedHandle::from_raw_handle(process) }),
        Err(ERROR_CANCELLED) => Err(StartError::Declined),
        Err(error) => Err(StartError::Failed(format!("error {error}"))),
    }
}

/// Make the pipe, have `launch` start the helper for its name, and wait for that
/// process.
pub(super) fn connect(
    argument: &str,
    launch: impl FnOnce(&str) -> Result<OwnedHandle, StartError>,
) -> Result<Channel, StartError> {
    check_argument(argument)?;
    let name = random_name()?;
    // Before the start, so that the helper finds it.
    let server = Server::create(&name)?;
    let helper = launch(&name)?;
    server.accept(&helper)
}
