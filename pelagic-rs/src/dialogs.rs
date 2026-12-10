//! The system's file dialog, for "Open file…" (Ctrl+O). Nothing else in Pelagic asks the system for a window like it.

use std::path::PathBuf;

/// Asks the user for a file to open. None: cancelled, or the system has no such dialog.
#[cfg(windows)]
pub fn pick_file(window: &tao::window::Window) -> Option<PathBuf> {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::{FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
                                    SIGDN_FILESYSPATH};
    let owner = HWND(window.hwnd() as *mut core::ffi::c_void);
    // SAFETY: called on the UI thread, which has COM set up for the web views; the dialog is shown, answered and
    // dropped inside this call, and the path the system hands back is freed after it is copied
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST).ok()?;
        dialog.SetTitle(&windows::core::HSTRING::from("Open file")).ok()?;
        dialog.Show(Some(owner)).ok()?; // an error is the user cancelling
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
        path
    }
}

#[cfg(not(windows))]
pub fn pick_file(_window: &tao::window::Window) -> Option<PathBuf> {
    None
}
