//! The system's file dialog on Windows. GPUI's own dialog follows a picked
//! shortcut to its target, which would then be deleted instead of the shortcut,
//! and adds every pick to the recent files.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use knockknock_engine::shredder::root_execution::windows::{
    file_picker_options, folder_picker_options,
};
use windows::core::{w, HRESULT};
use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT,
    FOS_DONTADDTORECENT, SIGDN_FILESYSPATH,
};

fn options(folders: bool) -> FILEOPENDIALOGOPTIONS {
    let asked = if folders {
        folder_picker_options() | FOS_ALLOWMULTISELECT.0
    } else {
        file_picker_options()
    };
    FILEOPENDIALOGOPTIONS(asked | FOS_DONTADDTORECENT.0)
}

/// Shows the dialog and waits for the answer; `None` is a cancel. Must be called
/// on the interface's thread, which GPUI has set up for COM.
pub fn pick(folders: bool) -> Result<Option<Vec<PathBuf>>, String> {
    show(folders).map_err(|error| error.to_string())
}

fn show(folders: bool) -> windows::core::Result<Option<Vec<PathBuf>>> {
    // SAFETY: the calling thread has COM initialised, the interfaces are used on
    // it only, and no argument outlives its call.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)? };
    // SAFETY: as above.
    unsafe {
        dialog.SetOptions(options(folders))?;
        dialog.SetOkButtonLabel(w!("Add"))?;
        let window = GetActiveWindow();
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
    fn a_pick_keeps_shortcuts_as_they_are_and_stays_out_of_recent_files() {
        for folders in [false, true] {
            let set = options(folders).0;
            assert_ne!(set & FOS_NODEREFERENCELINKS.0, 0);
            assert_ne!(set & FOS_DONTADDTORECENT.0, 0);
            assert_ne!(set & FOS_ALLOWMULTISELECT.0, 0);
            assert_eq!(set & FOS_PICKFOLDERS.0 != 0, folders);
        }
    }
}
