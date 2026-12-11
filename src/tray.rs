//! The notification-area icon: its glyph and tooltip, balloons, and moving it out of the overflow
//! area on first run.

use accountswitcher::{install, prefs, profile};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, SetTimer, SM_CXSMICON, WM_APP};

use crate::gfx::Rgb;
use crate::App;

/// Callback message for clicks on the icon.
pub const WM_TRAY: u32 = WM_APP + 1;
/// Keyboard selection of the icon (Enter or Space on it).
pub const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// Timer that retries moving the icon onto the taskbar.
pub const T_PROMOTE: usize = 4;

fn copy_wide(dst: &mut [u16], s: &str) {
    let v: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..v.len()].copy_from_slice(&v);
    dst[v.len()] = 0;
}

fn nid(app: &App) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: app.main,
        uID: 1,
        ..Default::default()
    }
}

fn tip(app: &App) -> String {
    match &app.ui.busy {
        Some(n) => format!("AccountSwitcher \u{00B7} signing in to {n}\u{2026}"),
        None => "AccountSwitcher".to_string(),
    }
}

/// Draws the glyph in the taskbar's colour, replacing the last one.
fn draw_glyph(app: &mut App) {
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    let ink = if app.taskbar_light { Rgb(0x1B1B1B) } else { Rgb(0xFFFFFF) };
    let icon = app.gfx.glyph_icon(size, ink);
    if let Some(old) = std::mem::replace(&mut app.icon, icon) {
        unsafe {
            let _ = DestroyIcon(old);
        }
    }
}

/// Adds the icon (at start, and after Explorer restarts).
pub fn add(app: &mut App) {
    if app.icon.is_none() {
        draw_glyph(app);
    }
    let mut n = nid(app);
    n.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = app.icon.unwrap_or_default();
    copy_wide(&mut n.szTip, &tip(app));
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &n);
        n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &n);
    }
}

/// Refreshes the tooltip (signing in, or not).
pub fn set_tip(app: &App) {
    let mut n = nid(app);
    n.uFlags = NIF_TIP | NIF_SHOWTIP;
    copy_wide(&mut n.szTip, &tip(app));
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

/// Redraws the glyph after the taskbar turned light or dark.
pub fn set_glyph(app: &mut App) {
    draw_glyph(app);
    let mut n = nid(app);
    n.uFlags = NIF_ICON;
    n.hIcon = app.icon.unwrap_or_default();
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

pub fn remove(app: &App) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid(app));
    }
}

/// A warning beside the icon.
pub fn warn(app: &App, title: &str, text: &str) {
    let mut n = nid(app);
    n.uFlags = NIF_INFO;
    copy_wide(&mut n.szInfoTitle, title);
    copy_wide(&mut n.szInfo, text);
    n.dwInfoFlags = NIIF_WARNING;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

/// Once per user, for the installed copy: show the icon on the taskbar rather than behind the
/// overflow arrow. The user can move it back in Windows' settings and it stays there.
pub fn first_run_setup(main: HWND) {
    let real = profile::name().is_none();
    if real && install::is_installed() && !prefs::get_bool(prefs::TRAY_PROMOTED, false) {
        unsafe {
            SetTimer(Some(main), T_PROMOTE, 1500, None);
        }
    }
}

/// True when finished (promoted, or given up after ten tries).
pub fn try_promote(app: &mut App) -> bool {
    app.promote_tries += 1;
    if prefs::promote_tray_icon() {
        prefs::set_bool(prefs::TRAY_PROMOTED, true);
        // Re-adding the icon makes Explorer apply the new setting now.
        remove(app);
        add(app);
        return true;
    }
    app.promote_tries >= 10
}
