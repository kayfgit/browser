//! Windows' own window for choosing files, for a page's upload button.
use std::path::PathBuf;

use windows::Win32::{
    Foundation::HWND,
    System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER},
    UI::{
        Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM,
            FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        },
        WindowsAndMessaging::{GetAncestor, GA_ROOT},
    },
};

/// Let the user choose a file, `many` files or a `folder` for the page in `window`. None if
/// they'd rather not.
pub(super) fn choose(window: HWND, many: bool, folder: bool) -> Vec<PathBuf> {
    unsafe { ask(window, many, folder) }.unwrap_or_default()
}

unsafe fn ask(window: HWND, many: bool, folder: bool) -> windows::core::Result<Vec<PathBuf>> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
    if many {
        options |= FOS_ALLOWMULTISELECT;
    }
    if folder {
        options |= FOS_PICKFOLDERS;
    }
    dialog.SetOptions(options)?;
    dialog.Show(Some(GetAncestor(window, GA_ROOT)))?;
    let chosen = dialog.GetResults()?;
    (0..chosen.GetCount()?)
        .map(|at| {
            let path = chosen.GetItemAt(at)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = path.to_hstring();
            CoTaskMemFree(Some(path.0.cast()));
            Ok(PathBuf::from(text.to_os_string()))
        })
        .collect()
}
