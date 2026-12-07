//! Windows' Open dialog, for choosing the Deceive program.

use std::path::{Path, PathBuf};

use windows::core::{w, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};

/// Asks for Deceive's program, opening beside `current` when there is one. Blocks until the dialog
/// closes, handling window messages meanwhile, so it must not run while the app state is in use.
/// Needs COM initialized as single-threaded. None when cancelled.
pub fn deceive(current: Option<&Path>) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        let wanted =
            FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_DONTADDTORECENT;
        dialog.SetOptions(options | wanted).ok()?;
        dialog.SetTitle(w!("Choose Deceive")).ok()?;
        let filters = [COMDLG_FILTERSPEC { pszName: w!("Programs (*.exe)"), pszSpec: w!("*.exe") }];
        dialog.SetFileTypes(&filters).ok()?;
        if let Some(current) = current {
            if let Some(folder) = current.parent() {
                let folder: Option<IShellItem> =
                    SHCreateItemFromParsingName(&HSTRING::from(folder.as_os_str()), None).ok();
                if let Some(folder) = folder {
                    let _ = dialog.SetFolder(&folder);
                }
            }
            if let Some(name) = current.file_name() {
                let _ = dialog.SetFileName(&HSTRING::from(name));
            }
        }
        // No owner: the panel closes once it loses focus, so the dialog stands on its own (with a
        // taskbar button, so it can't get lost behind other windows).
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const _));
        path
    }
}
