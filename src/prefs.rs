//! Settings in HKCU\Software\AccountSwitcher and the "start with Windows" Run entry (a test
//! profile keeps both under its own key; see `profile`).

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

use crate::profile;

/// Ask before closing a running Riot game (off: switching closes it straight away).
pub const ASK_BEFORE_CLOSING: &str = "AskBeforeClosingGame";
/// The nickname of the account last switched to, marked in the panel.
pub const LAST_ACCOUNT: &str = "LastAccount";
/// 1 (default) shows each account's Riot username beside its nickname in the list.
pub const SHOW_USERNAMES: &str = "ShowUsernames";
/// What the Riot Client opens after sign-in: empty for nothing, else `<product>.<patchline>`
/// as named by Riot's Metadata folder (`valorant.live`).
pub const LAUNCH: &str = "LaunchAfterSignIn";
/// The account list's order as the player arranged it: one nickname per line.
pub const ACCOUNT_ORDER: &str = "AccountOrder";
/// Each account's game tags: one line per tagged account, its nickname, a tab, then the games'
/// short labels from `riot::LAUNCH_TARGETS` separated by spaces ("Daily\tVAL LOL").
pub const ACCOUNT_TAGS: &str = "AccountTags";
/// 1 starts the Riot Client through Deceive, which shows the player as offline in Riot's chat.
pub const USE_DECEIVE: &str = "UseDeceive";
/// AccountSwitcher's own copy of the Deceive program the player chose (see `deceive`). Kept when
/// Deceive is turned off, so turning it on again needs no choosing, and a copy left running from an
/// earlier switch is still closed.
pub const DECEIVE_PATH: &str = "DeceivePath";
/// That copy's SHA-256, lower-case hex, checked before every start.
pub const DECEIVE_SHA256: &str = "DeceiveSha256";
/// The panel's colours: "light", "dark", or anything else (usually absent) to follow Windows.
pub const APPEARANCE: &str = "Appearance";
/// The accent colour's name ("teal", "violet", ...), or absent for Windows' accent. A name no longer
/// offered (0.2.7's "blue") means Windows' accent.
pub const ACCENT: &str = "Accent";
/// 1 makes the panel out of glass (off unless chosen).
pub const GLASS: &str = "Glass";
/// Set once the tray icon has been moved out of the overflow area (first run only).
pub const TRAY_PROMOTED: &str = "TrayPromoted";

fn open(path: &str) -> Option<HKEY> {
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()
        .ok()?;
    }
    Some(key)
}

fn set_raw(path: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) {
    if let Some(k) = open(path) {
        unsafe {
            let _ = RegSetValueExW(k, &HSTRING::from(name), None, kind, Some(data));
            let _ = RegCloseKey(k);
        }
    }
}

/// A DWORD value under HKCU `path`.
pub fn get_dword_at(path: &str, name: &str) -> Option<u32> {
    let mut v = 0u32;
    let mut len = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut len),
        )
        .ok()
        .ok()?;
    }
    Some(v)
}

pub fn get_bool(name: &str, default: bool) -> bool {
    get_dword_at(&profile::registry_key(), name).map_or(default, |v| v != 0)
}

pub fn set_bool(name: &str, on: bool) {
    set_dword(name, on as u32);
}

pub fn set_dword(name: &str, v: u32) {
    set_raw(&profile::registry_key(), name, REG_DWORD, &v.to_le_bytes());
}

fn get_string_at(path: &str, name: &str) -> Option<String> {
    let (path, name) = (HSTRING::from(path), HSTRING::from(name));
    // Read the size, then the value; a value that grew in between is read again.
    for _ in 0..3 {
        let mut len = 0u32;
        unsafe {
            RegGetValueW(HKEY_CURRENT_USER, &path, &name, RRF_RT_REG_SZ, None, None, Some(&mut len)).ok().ok()?;
            let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
            let mut got = (buf.len() * 2) as u32;
            let r = RegGetValueW(
                HKEY_CURRENT_USER,
                &path,
                &name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut got),
            );
            if r.is_ok() {
                let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                return Some(String::from_utf16_lossy(&buf[..end]));
            }
        }
    }
    None
}

fn set_string_at(path: &str, name: &str, value: &str) {
    let bytes: Vec<u8> = value.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
    set_raw(path, name, REG_SZ, &bytes);
}

pub fn get_string(name: &str) -> Option<String> {
    get_string_at(&profile::registry_key(), name)
}

pub fn set_string(name: &str, value: &str) {
    set_string_at(&profile::registry_key(), name, value);
}

/// A string value in the settings key's subkey `sub`.
pub fn get_string_in(sub: &str, name: &str) -> Option<String> {
    get_string_at(&format!(r"{}\{sub}", profile::registry_key()), name)
}

pub fn set_string_in(sub: &str, name: &str, value: &str) {
    set_string_at(&format!(r"{}\{sub}", profile::registry_key()), name, value);
}

pub fn delete_in(sub: &str, name: &str) {
    if let Some(k) = open(&format!(r"{}\{sub}", profile::registry_key())) {
        unsafe {
            let _ = RegDeleteValueW(k, &HSTRING::from(name));
            let _ = RegCloseKey(k);
        }
    }
}

fn exe_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\"", exe.display()))
}

/// True when the Run entry exists and points at this executable.
pub fn starts_with_windows() -> bool {
    let (key, value) = profile::run_entry();
    match (get_string_at(&key, &value), exe_command()) {
        (Some(v), Some(me)) => v.eq_ignore_ascii_case(&me),
        _ => false,
    }
}

pub fn set_start_with_windows(on: bool) {
    let (key, value) = profile::run_entry();
    if on {
        if let Some(cmd) = exe_command() {
            set_string_at(&key, &value, &cmd);
        }
    } else if let Some(k) = open(&key) {
        unsafe {
            let _ = RegDeleteValueW(k, &HSTRING::from(value));
            let _ = RegCloseKey(k);
        }
    }
}

/// Windows 11 hides a new tray icon behind the overflow arrow. Each icon has a key under
/// HKCU\Control Panel\NotifyIconSettings naming its executable; IsPromoted=1 shows it on the
/// taskbar. The key appears a moment after the icon is first added, so this may need retrying.
/// True once set. The user can still hide it again in Windows' taskbar settings.
pub fn promote_tray_icon() -> bool {
    let Some(me) = std::env::current_exe().ok().map(|p| p.display().to_string()) else { return false };
    let base = r"Control Panel\NotifyIconSettings";
    let mut root = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(base), None, KEY_READ, &mut root).is_err() {
            return false;
        }
        let mut found = None;
        for i in 0.. {
            let mut name = [0u16; 128];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            let sub = format!(r"{base}\{}", String::from_utf16_lossy(&name[..len as usize]));
            if get_string_at(&sub, "ExecutablePath").is_some_and(|p| p.eq_ignore_ascii_case(&me)) {
                found = Some(sub);
                break;
            }
        }
        let _ = RegCloseKey(root);
        match found {
            Some(sub) => {
                set_raw(&sub, "IsPromoted", REG_DWORD, &1u32.to_le_bytes());
                true
            }
            None => false,
        }
    }
}
