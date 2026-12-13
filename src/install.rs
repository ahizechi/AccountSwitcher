//! Where the app lives: `%LOCALAPPDATA%\Programs\AccountSwitcher\accountswitcher.exe`.
//!
//! A release build started from anywhere else (a fresh download, say) copies itself there and
//! starts that copy, so "Start with Windows", the pinned tray icon and updates all refer to one
//! place. Debug builds never install themselves, except under a test profile with its own folder.

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::core::{w, Interface, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

use crate::{procs, profile, update};

pub const EXE_NAME: &str = "accountswitcher.exe";

/// The installed executable's path.
pub fn exe() -> Option<PathBuf> {
    profile::install_dir().map(|d| d.join(EXE_NAME))
}

/// Whether this build installs itself and updates (release builds; debug only under a test
/// profile that names its own install folder).
pub fn enabled() -> bool {
    !cfg!(debug_assertions) || profile::name().is_some() && profile::install_dir().is_some()
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        _ => false,
    }
}

/// True when this process is the installed copy (its exact path, not a folder that looks like it).
pub fn is_installed() -> bool {
    match (std::env::current_exe(), exe()) {
        (Ok(me), Some(target)) => same_path(&me, &target),
        _ => false,
    }
}

/// Copies this executable over the installed one. A running installed copy must have been asked
/// to quit first; if its file is still busy it is renamed aside, as an update does.
pub fn place_self() -> Result<PathBuf, String> {
    let failed = |what: &str| format!("AccountSwitcher couldn't install itself ({what}).");
    let target = exe().ok_or_else(|| failed("no install folder"))?;
    let me = std::env::current_exe().map_err(|_| failed("can't read its own file"))?;
    let bytes = std::fs::read(&me).map_err(|_| failed("can't read its own file"))?;
    std::fs::create_dir_all(target.parent().unwrap_or(&target)).map_err(|_| failed("can't create its folder"))?;
    update::replace(&target, &bytes, update::Version::current()).map_err(|_| failed("can't write its file"))?;
    Ok(target)
}

/// Removes what an earlier update or install left beside the installed copy.
pub fn clean_up() {
    if let Some(target) = exe() {
        let (new, old) = update::side_files(&target);
        let _ = std::fs::remove_file(new);
        // The copy that was replaced may take a moment to exit.
        for _ in 0..20 {
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// Puts AccountSwitcher in the Start menu, so Windows search finds it after Quit. Opening it from
/// there shows the panel. Called by the installed copy on every start, so a removed shortcut comes
/// back; COM must be initialised.
pub fn add_to_start_menu() {
    let (Some(target), Some(dir)) = (exe(), profile::start_menu_dir()) else { return };
    let link = dir.join("AccountSwitcher.lnk");
    if link.exists() || std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    unsafe {
        let Ok(shortcut) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return;
        };
        let _ = shortcut.SetPath(&HSTRING::from(target.as_os_str()));
        let _ = shortcut.SetArguments(w!("--open"));
        if let Some(folder) = target.parent() {
            let _ = shortcut.SetWorkingDirectory(&HSTRING::from(folder.as_os_str()));
        }
        let _ = shortcut.SetDescription(w!("Switch Riot accounts"));
        if let Ok(file) = shortcut.cast::<IPersistFile>() {
            let _ = file.Save(&HSTRING::from(link.as_os_str()), true);
        }
    }
}

/// Waits up to `timeout` for process `pid` to exit. True once it has (or it can't be opened).
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    procs::by_pid(pid).is_none_or(|p| p.wait(timeout))
}
