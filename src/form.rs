//! The add/edit account form: three native text boxes laid over the drawn fields, and saving or
//! removing the account. The password is read straight into a `Secret` and never kept in a
//! `String`.

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

use accountswitcher::accounts;
use accountswitcher::creds::{wipe, Secret};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, FillRect, GdiFlush, GetStockObject, MapWindowPoints,
    SelectObject, BLACK_BRUSH, DIB_RGB_COLORS, HBRUSH, WHITE_BRUSH,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{CLSID_AccPropServices, IAccPropServices, Name_Property_GUID, PROPID_ACC_NAME};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::flyout;
use crate::gfx::pixels;
use crate::panel::{field_name, Act, Form, View, FIELD_NAMES};
use crate::{App, Fx};

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_LIMITTEXT: u32 = 0x00C5;
const EM_SETCUEBANNER: u32 = 0x1501;
const EM_SETMARGINS: u32 = 0x00D3;
const EM_SETPASSWORDCHAR: u32 = 0x00CC;
pub const EN_SETFOCUS: u32 = 0x0100;
pub const EN_CHANGE: u32 = 0x0300;
pub const CARET_TIMER: usize = 1;
/// Control IDs of the text boxes are FIELD_ID + index.
pub const FIELD_ID: usize = 100;
const PASSWORD: usize = 2;

/// Gives each box the name screen readers say: the drawn labels aren't linked to them.
fn name_field(field: HWND, name: &str) {
    let Ok(names) =
        (unsafe { CoCreateInstance::<_, IAccPropServices>(&CLSID_AccPropServices, None, CLSCTX_INPROC_SERVER) })
    else {
        return;
    };
    let name = HSTRING::from(name);
    // Once for MSAA clients and once for UI Automation ones (Narrator).
    for prop in [PROPID_ACC_NAME, Name_Property_GUID] {
        unsafe {
            let _ = names.SetHwndPropStr(field, OBJID_CLIENT.0 as u32, CHILDID_SELF, prop, &name);
        }
    }
}

/// Creates the boxes, hidden. Runs before the app state exists, so it calls Windows directly.
pub fn create_fields(panel: HWND, inst: HINSTANCE) -> [HWND; 3] {
    let mut out = [HWND::default(); 3];
    for (i, f) in out.iter_mut().enumerate() {
        let mut style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        if i == PASSWORD {
            style |= WINDOW_STYLE(ES_PASSWORD as u32);
        }
        unsafe {
            *f = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR::null(),
                style,
                0,
                0,
                10,
                10,
                Some(panel),
                Some(HMENU((FIELD_ID + i) as *mut _)),
                Some(inst),
                None,
            )
            .unwrap_or_default();
            let max = [accounts::MAX_NICKNAME, accounts::MAX_USERNAME, accounts::MAX_PASSWORD][i];
            SendMessageW(*f, EM_LIMITTEXT, Some(WPARAM(max)), None);
            SendMessageW(*f, EM_SETMARGINS, Some(WPARAM(3)), Some(LPARAM(0)));
            if i == PASSWORD {
                // A small bullet rather than the default large circle.
                SendMessageW(*f, EM_SETPASSWORDCHAR, Some(WPARAM(0x2022)), None);
            }
        }
        name_field(*f, FIELD_NAMES[i]);
    }
    out
}

pub fn field_index(app: &App, h: HWND) -> Option<usize> {
    app.fields.iter().position(|f| *f == h)
}

/// Puts the text boxes over their drawn fields (or hides them outside the form).
pub fn place_fields(app: &mut App) {
    // Hidden while the form slides in: native boxes can't move with it, so the panel draws their
    // text until it arrives (paint places them then).
    let show = app.ui.form().is_some() && flyout::visible(app) && !app.ui.page_moving(flyout::qpc());
    app.ui.fields_shown = show;
    let scale = flyout::panel_scale(app.panel);
    let px = (13.0 * scale).round() as i32;
    if app.field_font.is_none_or(|(_, p)| p != px) {
        let font = app.gfx.gdi_font(px);
        for f in app.fields {
            app.fx(Fx::Send(f, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1)));
        }
        if let Some((old, _)) = app.field_font.replace((font, px)) {
            app.fx(Fx::DeleteFont(old));
        }
    }
    for i in 0..app.fields.len() {
        let f = app.fields[i];
        match app.ui.area(Act::Field(i)).filter(|_| show) {
            Some(a) => {
                let h = (px as f32 * 1.4).ceil() as i32;
                let left = ((a.left + 12.0) * scale).round() as i32;
                let right = ((a.right - 12.0) * scale).round() as i32;
                let mid = (((a.top + a.bottom) / 2.0 - app.ui.scroll) * scale).round() as i32;
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
                app.fx(Fx::Place { hwnd: f, topmost: false, x: left, y: mid - h / 2, w: right - left, h, flags });
            }
            None => app.fx(Fx::Show(f, SW_HIDE)),
        }
    }
}

/// A text box as it looks now, for a glass panel: Windows doesn't draw a window's child windows when
/// each of its pixels has its own opacity, so the panel draws them. The boxes stay what is typed in,
/// clicked and read out. A password is only ever seen as the bullets the box draws.
pub struct Shot {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub px: Vec<[u8; 4]>,
}

/// What the boxes are drawn on at the moment, for `WM_CTLCOLOREDIT`: 0 their usual colour, else black
/// (1) or white (2).
static PLATE: AtomicU8 = AtomicU8::new(0);

pub fn plate() -> Option<(COLORREF, HBRUSH)> {
    let (colour, brush) = match PLATE.load(Relaxed) {
        1 => (0, BLACK_BRUSH),
        2 => (0xFFFFFF, WHITE_BRUSH),
        _ => return None,
    };
    Some((COLORREF(colour), HBRUSH(unsafe { GetStockObject(brush) }.0)))
}

/// Pictures the boxes that are showing. They ask the panel for their colours as they draw, so this
/// runs while the app state is free.
pub fn shots(panel: HWND, fields: [HWND; 3]) -> Vec<Shot> {
    fields.into_iter().filter(|f| unsafe { IsWindowVisible(*f) }.as_bool()).filter_map(|f| shot(panel, f)).collect()
}

/// Drawn once on black and once on white: what differs between the two is what shows through.
fn shot(panel: HWND, field: HWND) -> Option<Shot> {
    unsafe {
        let mut rc = RECT::default();
        GetClientRect(field, &mut rc).ok()?;
        let (w, h) = (rc.right, rc.bottom);
        if w < 1 || h < 1 {
            return None;
        }
        let mut at = [POINT::default()];
        MapWindowPoints(Some(field), Some(panel), &mut at);
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let mut px = None;
        if let Ok(bmp) = CreateDIBSection(Some(dc), &pixels(w, h), DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp.into());
            let n = (w * h) as usize;
            let draw = |plate: u8, brush| {
                PLATE.store(plate, Relaxed);
                FillRect(dc, &rc, HBRUSH(GetStockObject(brush).0));
                let parts = (PRF_CLIENT | PRF_ERASEBKGND) as isize;
                SendMessageW(field, WM_PRINTCLIENT, Some(WPARAM(dc.0 as usize)), Some(LPARAM(parts)));
                PLATE.store(0, Relaxed);
                let _ = GdiFlush();
                std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), n).to_vec()
            };
            let (black, white) = (draw(1, BLACK_BRUSH), draw(2, WHITE_BRUSH));
            px = Some(black.iter().zip(&white).map(|(b, w)| over(*b, *w)).collect());
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(dc);
        px.map(|px| Shot { x: at[0].x, y: at[0].y, w, px })
    }
}

/// The colour and opacity that look like `b` on black and `w` on white.
fn over(b: [u8; 4], w: [u8; 4]) -> [u8; 4] {
    let through = (0..3).map(|i| w[i].saturating_sub(b[i]) as u32).sum::<u32>() / 3;
    let solid = 255 - through as u8;
    [b[0].min(solid), b[1].min(solid), b[2].min(solid), solid]
}

/// Something was typed or clicked in a box: glass draws it again, with the caret showing.
pub fn typed(app: &mut App) {
    if app.pane.is_some() {
        app.typed_at = std::time::Instant::now();
        flyout::invalidate(app.panel);
    }
}

/// The caret in the box being typed in, in the panel's pixels, at the moments it shows. Asks for the
/// panel to be drawn again when that changes.
pub fn caret(app: &App) -> Option<RECT> {
    if !flyout::open(app) || !app.ui.fields_shown {
        return None;
    }
    unsafe {
        let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(GetCurrentThreadId(), &mut info).ok()?;
        field_index(app, info.hwndCaret).filter(|_| info.hwndCaret == info.hwndFocus)?;
        let blink = GetCaretBlinkTime();
        if blink != 0 && blink != u32::MAX {
            let since = app.typed_at.elapsed().as_millis() as u32;
            SetTimer(Some(app.panel), CARET_TIMER, blink - since % blink + 1, None);
            if since / blink % 2 == 1 {
                return None;
            }
        }
        let mut at = [POINT { x: info.rcCaret.left, y: info.rcCaret.top }];
        MapWindowPoints(Some(info.hwndCaret), Some(app.panel), &mut at);
        let (w, h) = (info.rcCaret.right - info.rcCaret.left, info.rcCaret.bottom - info.rcCaret.top);
        Some(RECT { left: at[0].x, top: at[0].y, right: at[0].x + w.max(1), bottom: at[0].y + h })
    }
}

/// Frees a font the boxes no longer use (after they have been given the new one).
pub fn delete_font(font: windows::Win32::Graphics::Gdi::HFONT) {
    unsafe {
        let _ = DeleteObject(font.into());
    }
}

fn text_of(h: HWND) -> Vec<u16> {
    unsafe {
        let n = GetWindowTextLengthW(h);
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, &mut buf) as usize;
        buf.truncate(got);
        buf
    }
}

/// Empties the boxes. The password box is first overwritten with filler of the same length, so
/// the control's own buffer no longer holds the password when it is freed.
pub fn clear_fields(app: &mut App) {
    let pw = app.fields[PASSWORD];
    let n = unsafe { GetWindowTextLengthW(pw) } as usize;
    if n > 0 {
        app.fx(Fx::Text(pw, "x".repeat(n)));
    }
    for f in app.fields {
        app.fx(Fx::Text(f, String::new()));
    }
}

pub fn open(app: &mut App, editing: Option<String>) {
    let account = editing.as_deref().and_then(|n| app.ui.accounts.iter().find(|a| a.nickname == n));
    let username = account.map(|a| a.username.clone()).unwrap_or_default();
    // A new account starts tagged for the game chosen, so it shows in the list it was added from.
    let tags = match account {
        Some(a) => a.tags.clone(),
        None => app.ui.filter_tag().map(|t| vec![t.to_string()]).unwrap_or_default(),
    };
    let nickname = editing.clone().unwrap_or_default();
    app.fx(Fx::Text(app.fields[0], nickname.clone()));
    app.fx(Fx::Text(app.fields[1], username.clone()));
    app.fx(Fx::Text(app.fields[PASSWORD], String::new()));
    name_field(app.fields[PASSWORD], field_name(PASSWORD, editing.is_some()));
    // Editing, faint bullets stand for the saved password until the box gets focus.
    let cue =
        if editing.is_some() { w!("\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}") } else { w!("") };
    app.fx(Fx::Send(app.fields[PASSWORD], EM_SETCUEBANNER, WPARAM(0), LPARAM(cue.as_ptr() as isize)));
    app.ui.field_text = [nickname, username];
    flyout::go(app, View::Form(Form { editing, tags, ..Default::default() }), Some(Act::Field(0)));
    flyout::refresh(app);
    sync_focus(app);
}

/// Leaves the form for the account list, discarding what was typed. Keyboard focus goes back to
/// the button that opened the form, or the first control if that account has gone.
pub fn close(app: &mut App) {
    clear_fields(app);
    let editing = app.ui.form().and_then(|f| f.editing.clone());
    flyout::load(app);
    let opener = match editing {
        Some(name) => app.ui.accounts.iter().position(|a| a.nickname == name).map(Act::Edit),
        None => Some(Act::Add),
    };
    flyout::go(app, View::Main, opener.filter(|_| app.ui.keyboard));
    flyout::refresh(app);
    sync_focus(app);
}

fn show_error(app: &mut App, e: String) {
    if let Some(f) = app.ui.form_mut() {
        f.error = Some(e);
        f.remove_armed = false;
    }
    flyout::refresh(app);
}

pub fn save(app: &mut App) {
    let Some((old, tags)) = app.ui.form().map(|f| (f.editing.clone(), f.tags.clone())) else { return };
    let nickname = String::from_utf16_lossy(&text_of(app.fields[0])).trim().to_string();
    let username = String::from_utf16_lossy(&text_of(app.fields[1])).trim().to_string();
    let mut pw = text_of(app.fields[PASSWORD]);
    let password = if pw.is_empty() && old.is_some() { None } else { Some(Secret::new(std::mem::take(&mut pw))) };
    wipe(&mut pw);
    let existing: Vec<String> = app.ui.accounts.iter().map(|a| a.nickname.clone()).collect();
    let result =
        accounts::validate(&nickname, &username, password.as_ref().map(|p| p.len()), &existing, old.as_deref())
            .map_err(|i| i.message().to_string())
            .and_then(|()| match (&old, &password) {
                (None, Some(p)) => accounts::add(&app.store, &nickname, &username, p, &tags),
                (None, None) => Err(accounts::Invalid::PasswordEmpty.message().to_string()),
                (Some(o), p) => accounts::edit(&app.store, o, &nickname, &username, p.as_ref(), &tags),
            });
    drop(password);
    match result {
        Ok(()) => close(app),
        Err(e) => show_error(app, e),
    }
}

/// Removes the account being edited on the second press; the first only asks.
pub fn remove(app: &mut App) {
    let Some(f) = app.ui.form_mut() else { return };
    let Some(name) = f.editing.clone() else { return };
    if !f.remove_armed {
        f.remove_armed = true;
        flyout::refresh(app);
        return;
    }
    match accounts::remove(&app.store, &name) {
        Ok(()) => close(app),
        Err(e) => show_error(app, e),
    }
}

/// Gives keyboard focus to the focused text box, or to the panel for its drawn controls.
pub fn sync_focus(app: &mut App) {
    let target = app.ui.focused_field().map_or(app.panel, |i| app.fields[i]);
    app.fx(Fx::Focus(target));
    flyout::redraw(app.panel);
}

/// Tab, Enter and Escape inside a text box. True when handled (the box doesn't see the key).
pub fn key(app: &mut App, i: usize, key: u16, shift: bool) -> bool {
    match key {
        k if k == VK_TAB.0 => {
            app.ui.focus = Some(Act::Field(i));
            app.ui.move_focus(shift);
            sync_focus(app);
        }
        k if k == VK_RETURN.0 => save(app),
        k if k == VK_ESCAPE.0 => close(app),
        _ => return false,
    }
    true
}

/// Ctrl+A: selects everything, as other Windows text boxes do.
pub fn select_all(app: &mut App, i: usize) {
    app.fx(Fx::Send(app.fields[i], EM_SETSEL, WPARAM(0), LPARAM(-1)));
}

/// Ctrl+Backspace: deletes the word before the caret, as in modern text boxes. A classic EDIT
/// would insert an invisible character instead. In the password box it clears everything before
/// the caret, since the word boundaries can't be seen.
pub fn delete_word(app: &mut App, i: usize) {
    let h = app.fields[i];
    let mut text = text_of(h);
    let (mut start, mut end) = (0u32, 0u32);
    unsafe {
        SendMessageW(
            h,
            EM_GETSEL,
            Some(WPARAM(&mut start as *mut u32 as usize)),
            Some(LPARAM(&mut end as *mut u32 as isize)),
        );
    }
    if start == end {
        let caret = (end as usize).min(text.len());
        start = if i == PASSWORD { 0 } else { word_start(&text[..caret]) as u32 };
    }
    wipe(&mut text);
    app.fx(Fx::Send(h, EM_SETSEL, WPARAM(start as usize), LPARAM(end as isize)));
    app.fx(Fx::Send(h, EM_REPLACESEL, WPARAM(1), LPARAM(w!("").as_ptr() as isize)));
}

/// Where the word ending at the end of `before` starts: trailing spaces, then the word itself.
fn word_start(before: &[u16]) -> usize {
    let space = |c: &u16| char::from_u32(*c as u32).is_some_and(char::is_whitespace);
    let mut i = before.len();
    while i > 0 && space(&before[i - 1]) {
        i -= 1;
    }
    while i > 0 && !space(&before[i - 1]) {
        i -= 1;
    }
    i
}
