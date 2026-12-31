//! The app's end of the named pipe: one instance for one process, and waits that
//! the app or the end of that process can cut short.

use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{
    GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessId, OpenProcessToken, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::{Channel, Closer, StartError};

/// Room per direction, so that a report is not held up until the app reads it.
/// One message of the protocol is far smaller.
const BUFFER: u32 = 64 * 1024;

pub(super) fn path(name: &str) -> Vec<u16> {
    format!(r"\\.\pipe\knockknock-{name}")
        .encode_utf16()
        .chain([0])
        .collect()
}

/// The server end of a new pipe, before anyone is connected.
pub(super) struct Server(OwnedHandle);

impl Server {
    /// The only instance of this name, for this computer only, open to this
    /// user, administrators and the system, and not inherited by children.
    pub(super) fn create(name: &str) -> io::Result<Self> {
        let descriptor = Descriptor::new(&user_sid()?)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let name = path(name);
        // SAFETY: the name is NUL terminated, and the attributes with their
        // descriptor outlive the call.
        let pipe = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER,
                BUFFER,
                0,
                &attributes,
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned this new handle, and only this owns it.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(pipe) }))
    }

    /// Wait for `helper` to connect. The wait ends when that process does, and
    /// any other process that connects ends the attempt.
    pub(super) fn accept(self, helper: &OwnedHandle) -> Result<Channel, StartError> {
        let pipe = Arc::new(Pipe {
            handle: self.0,
            closed: Arc::new(event()?),
        });
        let operation = event()?;
        let waited = pipe.transfer(&operation, helper.as_raw_handle(), |handle, state| {
            // SAFETY: the handle is an open overlapped pipe, and `state`
            // outlives the operation, which `transfer` waits for.
            unsafe { ConnectNamedPipe(handle, state) }
        });
        match waited {
            // A client that was there first is no error.
            Err(error) if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) => {
                // SAFETY: the process handle is open; a zero wait only asks.
                let gone = unsafe { WaitForSingleObject(helper.as_raw_handle(), 0) };
                return Err(StartError::Failed(if gone == WAIT_OBJECT_0 {
                    "the helper ended without connecting".to_owned()
                } else {
                    error.to_string()
                }));
            }
            _ => {}
        }
        let mut client = 0;
        // SAFETY: the handle is open and `client` is writable.
        if unsafe { GetNamedPipeClientProcessId(pipe.handle.as_raw_handle(), &mut client) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: the process handle is open. It keeps the id from being given
        // to another process.
        if client != unsafe { GetProcessId(helper.as_raw_handle()) } {
            return Err(StartError::Failed(
                "another process connected to the pipe".to_owned(),
            ));
        }
        let closed = pipe.closed.clone();
        Ok(Channel {
            reader: Box::new(End {
                pipe: pipe.clone(),
                operation,
            }),
            writer: Box::new(End {
                pipe,
                operation: event()?,
            }),
            closer: Closer::new(move || {
                // SAFETY: the event is open for as long as this closer holds it.
                unsafe { SetEvent(closed.as_raw_handle()) };
            }),
        })
    }
}

/// An unnamed event that stays set.
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: takes no pointers that are read; the result is checked.
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned this new handle, and only this owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

struct Pipe {
    handle: OwnedHandle,
    closed: Arc<OwnedHandle>,
}

impl Pipe {
    /// Run one overlapped operation to its end, or cancel it when the channel is
    /// closed or `stop` is signalled. Returns the bytes moved.
    fn transfer(
        &self,
        operation: &OwnedHandle,
        stop: HANDLE,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        let handle = self.handle.as_raw_handle();
        // SAFETY: the event is open; a zero wait only asks.
        if unsafe { WaitForSingleObject(self.closed.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        // SAFETY: OVERLAPPED is plain data for which all zeroes is valid.
        let mut state: OVERLAPPED = unsafe { std::mem::zeroed() };
        state.hEvent = operation.as_raw_handle();
        // The operation resets the event itself.
        if start(handle, &mut state) == 0 {
            // SAFETY: reads the thread's last error only.
            let error = unsafe { GetLastError() };
            if error != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
        }
        let watched = [operation.as_raw_handle(), self.closed.as_raw_handle(), stop];
        let count = if stop.is_null() { 2 } else { 3 };
        // SAFETY: the first `count` handles are open for the whole wait. Of
        // several that are signalled the first is named, so a result that is
        // there is taken.
        let woken = unsafe { WaitForMultipleObjects(count, watched.as_ptr(), 0, INFINITE) };
        let cancelled = woken != WAIT_OBJECT_0;
        if cancelled {
            // SAFETY: cancels only this operation on the open handle.
            unsafe { CancelIoEx(handle, &state) };
        }
        let mut moved = 0;
        // SAFETY: waits until the operation is over, so that nothing writes to
        // `state` or the buffer after this returns.
        if unsafe { GetOverlappedResult(handle, &state, &mut moved, 1) } == 0 {
            return Err(if cancelled {
                io::ErrorKind::ConnectionAborted.into()
            } else {
                io::Error::last_os_error()
            });
        }
        Ok(moved as usize)
    }
}

/// One direction, with its own event.
struct End {
    pipe: Arc<Pipe>,
    operation: OwnedHandle,
}

/// The most one call takes; the callers loop.
fn length(bytes: usize) -> u32 {
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

impl Read for End {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self
            .pipe
            .transfer(&self.operation, null_mut(), |handle, state| {
                // SAFETY: the buffer is writable for the length passed, and it
                // and `state` outlive the operation, which `transfer` waits for.
                unsafe {
                    ReadFile(
                        handle,
                        buffer.as_mut_ptr(),
                        length(buffer.len()),
                        null_mut(),
                        state,
                    )
                }
            });
        match read {
            // The helper closed its end.
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            read => read,
        }
    }
}

impl Write for End {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.pipe
            .transfer(&self.operation, null_mut(), |handle, state| {
                // SAFETY: the buffer is readable for the length passed, and it
                // and `state` outlive the operation, which `transfer` waits for.
                unsafe {
                    WriteFile(
                        handle,
                        buffer.as_ptr(),
                        length(buffer.len()),
                        null_mut(),
                        state,
                    )
                }
            })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The security identifier of this process's user, as text.
fn user_sid() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process is always valid, and `token` is
    // writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: opened above, and only this owns it.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut size = 0;
    // SAFETY: with no buffer this only answers the size it needs.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size) };
    // Of a type aligned for the pointer inside the structure.
    let mut user = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: the buffer is writable for the size asked for above.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call filled a TOKEN_USER at the start of the buffer, whose
    // identifier lies in the same buffer.
    let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = null_mut();
    // SAFETY: `sid` is valid while `user` lives, and `text` is writable.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: success returns a NUL terminated string.
    let length = (0..)
        .take_while(|&at| unsafe { *text.add(at) } != 0)
        .count();
    // SAFETY: the string has that length before its end.
    let owned = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    // SAFETY: allocated by the call for the caller, and freed once.
    unsafe { LocalFree(text.cast()) };
    Ok(owned)
}

/// A security descriptor made from its text form.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    /// Full access for the user, the administrators and the system. `P` takes
    /// nothing over from anywhere else.
    fn new(user: &str) -> io::Result<Self> {
        let text: Vec<u16> = format!("D:P(A;;GA;;;{user})(A;;GA;;;BA)(A;;GA;;;SY)")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor = null_mut();
        // SAFETY: the text is NUL terminated and `descriptor` is writable.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion, and freed only here.
        unsafe { LocalFree(self.0) };
    }
}
