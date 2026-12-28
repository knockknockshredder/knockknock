//! The system's file dialog on Windows. GPUI's own dialog follows a picked
//! shortcut to its target, which would then be deleted instead of the shortcut,
//! and adds every pick to the recent files.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::channel::oneshot;
use knockknock_engine::shredder::root_execution::windows::{
    file_picker_options, folder_picker_options,
};
use windows::core::{w, HRESULT};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT,
    FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
};

fn options(folders: bool) -> FILEOPENDIALOGOPTIONS {
    let asked = if folders {
        folder_picker_options() | FOS_ALLOWMULTISELECT.0
    } else {
        file_picker_options()
    };
    FILEOPENDIALOGOPTIONS(asked | FOS_DONTADDTORECENT.0 | FOS_FORCEFILESYSTEM.0)
}

pub type Answer = Result<Option<Vec<PathBuf>>, String>;

static OPEN: AtomicBool = AtomicBool::new(false);

/// Holds the only place for a dialog until it is dropped.
struct Turn;

impl Turn {
    fn take() -> Option<Self> {
        (!OPEN.swap(true, Ordering::AcqRel)).then_some(Self)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        OPEN.store(false, Ordering::Release);
    }
}

/// COM on the current thread, until it is dropped.
struct Apartment;

impl Apartment {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: called on a new thread; the drop balances a success.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Shows the dialog; `None` is a cancel, also for a second call while one is
/// open. Call it on the interface's thread. The dialog gets its own thread: it
/// sends messages to its owner, which must go on answering them.
pub fn pick(folders: bool) -> oneshot::Receiver<Answer> {
    let (sender, receiver) = oneshot::channel();
    let Some(turn) = Turn::take() else {
        sender.send(Ok(None)).ok();
        return receiver;
    };
    // SAFETY: takes no arguments.
    let owner = unsafe { GetActiveWindow() }.0 as isize;
    // If the thread can't start, the sender is dropped and the receiver says so.
    let _ = std::thread::Builder::new()
        .name("file-dialog".into())
        .spawn(move || {
            let _turn = turn;
            let answer = Apartment::new().and_then(|_com| show(folders, owner));
            sender.send(answer.map_err(|error| error.to_string())).ok();
        });
    receiver
}

fn show(folders: bool, owner: isize) -> windows::core::Result<Option<Vec<PathBuf>>> {
    // SAFETY: the calling thread has COM initialised, the interfaces are used on
    // it only, and no argument outlives its call.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)? };
    // SAFETY: as above.
    unsafe {
        dialog.SetOptions(options(folders))?;
        dialog.SetOkButtonLabel(w!("Add"))?;
        let window = HWND(owner as *mut _);
        if let Err(error) = dialog.Show((!window.is_invalid()).then_some(window)) {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(error);
        }
    }
    // SAFETY: as above.
    let items = unsafe { dialog.GetResults()? };
    // SAFETY: as above.
    let count = unsafe { items.GetCount()? };
    let mut paths = Vec::new();
    for index in 0..count {
        // SAFETY: as above, and `index` is below the count of the same list.
        let name = unsafe { items.GetItemAt(index)?.GetDisplayName(SIGDN_FILESYSPATH)? };
        // SAFETY: `name` is the terminated string the call just returned; it is
        // copied before it is freed, once.
        let path = unsafe {
            let path = OsString::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.0 as *const _));
            path
        };
        paths.push(PathBuf::from(path));
    }
    Ok(Some(paths))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::{FOS_NODEREFERENCELINKS, FOS_PICKFOLDERS};

    #[test]
    fn only_one_dialog_is_open_at_a_time() {
        let first = Turn::take().unwrap();
        let mut second = pick(false);
        assert_eq!(second.try_recv(), Ok(Some(Ok(None))));
        drop(first);
        assert!(Turn::take().is_some());
    }

    #[test]
    fn a_pick_keeps_shortcuts_as_they_are_and_stays_out_of_recent_files() {
        for folders in [false, true] {
            let set = options(folders).0;
            assert_ne!(set & FOS_NODEREFERENCELINKS.0, 0);
            assert_ne!(set & FOS_DONTADDTORECENT.0, 0);
            assert_ne!(set & FOS_ALLOWMULTISELECT.0, 0);
            assert_ne!(set & FOS_FORCEFILESYSTEM.0, 0);
            assert_eq!(set & FOS_PICKFOLDERS.0 != 0, folders);
        }
    }
}
