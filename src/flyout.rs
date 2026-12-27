//! The flyout window: where it opens, showing and hiding it, and painting the panel.

use std::rc::Rc;
use std::time::Instant;

use accountswitcher::{accounts, deceive, prefs, riot};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

use crate::gfx::{self, Paint};
use crate::panel::{self, Account, Act, View};
use crate::{form, glass, theme, App, Fx, Win, WM_ACCESS_NOTIFY};

fn scale_of(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// Device pixels per layout unit: the monitor's scale, or less when the screen is too narrow.
pub fn panel_scale(hwnd: HWND) -> f32 {
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_ok() {
        scale_of(hwnd).min((client.right - client.left).max(1) as f32 / panel::WIDTH)
    } else {
        scale_of(hwnd)
    }
}

/// A mouse message's position in layout units.
pub fn dip_point(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let s = panel_scale(hwnd);
    (x / s, y / s)
}

/// The flyout's rectangle beside the tray icon at `point`, kept inside the work area, and the
/// scale its content is laid out at.
fn flyout_rect(work: RECT, point: POINT, scale: f32, content_height: f32) -> (RECT, f32) {
    let avail_w = (work.right - work.left).max(1);
    let avail_h = (work.bottom - work.top).max(1);
    let margin = ((12.0 * scale) as i32).min((avail_w.min(avail_h) - 1) / 2);
    let w = ((panel::WIDTH * scale).round() as i32).clamp(1, avail_w - margin * 2);
    let scale = scale.min(w as f32 / panel::WIDTH);
    let h = ((content_height * scale).round() as i32).clamp(1, avail_h - margin * 2);
    let left = work.left + margin;
    let right = work.left + avail_w - w - margin;
    let top = work.top + margin;
    let bottom = work.top + avail_h - h - margin;
    let x = if point.x >= work.right {
        right
    } else if point.x <= work.left {
        left
    } else {
        (point.x - w / 2).clamp(left, right)
    };
    let y = if point.y >= work.bottom {
        bottom
    } else if point.y <= work.top {
        top
    } else {
        (point.y - h / 2).clamp(top, bottom)
    };
    (RECT { left: x, top: y, right: x + w, bottom: y + h }, scale)
}

/// Fading in, and fading out (quicker and quieter, as closing should be).
const OPEN_S: f64 = 0.18;
const CLOSE_S: f64 = 0.12;
/// Rising the last few pixels into place as it opens, from the taskbar's side.
const LIFT_S: f64 = 0.24;
const LIFT: f32 = 12.0;

fn place(app: &mut App, show: bool) {
    let content = app.ui.render(&app.gfx, None, &app.theme, qpc());
    unsafe {
        let mon = MonitorFromPoint(app.anchor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut info).as_bool() {
            return;
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        let scale = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() {
            dpi_x as f32 / 96.0
        } else {
            scale_of(app.panel)
        };
        let (r, layout_scale) = flyout_rect(info.rcWork, app.anchor, scale, content);
        let h = r.bottom - r.top;
        app.target = r;
        app.target_scale = layout_scale;
        // Grows and shrinks from the edge nearest the tray icon, so that edge stays put.
        app.grow_up = app.anchor.y > (info.rcWork.top + info.rcWork.bottom) / 2;
        app.ui.viewport = h as f32 / layout_scale;
        // Every place it can reach as its height changes: the work area, less the gap around it.
        let gap = (info.rcWork.bottom - r.bottom).min(r.top - info.rcWork.top).max(0);
        app.column = RECT { top: info.rcWork.top + gap, bottom: info.rcWork.bottom - gap, ..r };
        app.ui.scroll_by(0.0);
        if app.ui.keyboard {
            app.ui.reveal_focus();
        }
    }
    if show {
        let now = qpc();
        let from = if matches!(app.win, Win::Closing { .. }) { app.alpha } else { 0.0 };
        // Closing, it is still on the screen, and what is behind it hasn't changed.
        let hidden = !visible(app);
        app.win = Win::Open;
        if hidden {
            app.pane = Pane::new(app);
            dress(app);
        }
        app.ui.motion.start_fade(panel::Anim::Alpha as u32, from, 1.0, now, OPEN_S);
        if from == 0.0 {
            app.ui.motion.start(panel::Anim::Lift as u32, 1.0, 0.0, now, LIFT_S);
        }
        frame(app, true);
    } else {
        // The screen changed under it (another monitor or scale): the glass needs a new look.
        if app.pane.as_ref().is_some_and(|p| (p.column, p.scale) != (app.column, app.target_scale)) {
            remake(app);
        }
        // The window takes its new size in paint, just before drawing: resizing here would let
        // the screen show the new area unpainted (black) for a frame.
        invalidate(app.panel);
    }
    form::place_fields(app);
}

/// Puts the window where it is at this moment of its motion: height easing towards the content's,
/// fading in or out, rising into place. Nothing happens when nothing about it changed.
fn frame(app: &mut App, show: bool) {
    let now = qpc();
    let r = app.target;
    let closing = matches!(app.win, Win::Closing { .. });
    let full = (r.bottom - r.top) as f32;
    let h = app.ui.motion.value_for(panel::Anim::Height as u32, full, now, panel::PAGE_S).round().max(1.0) as i32;
    let alpha = app.ui.motion.fade_for(
        panel::Anim::Alpha as u32,
        if closing { 0.0 } else { 1.0 },
        now,
        if closing { CLOSE_S } else { OPEN_S },
    );
    let lift =
        (app.ui.motion.value_for(panel::Anim::Lift as u32, 0.0, now, LIFT_S) * LIFT * app.target_scale).round() as i32;
    let (top, lift) = if app.grow_up { (r.bottom - h, lift) } else { (r.top, -lift) };
    app.alpha = alpha;
    let state = (r.left, top + lift, r.right - r.left, h, (alpha * 255.0).round() as u8);
    app.at = state;
    if app.pane.is_some() {
        // Drawing it also moves, sizes and fades it, all at the same moment.
        if show {
            paint(app);
            app.fx(Fx::Under { hwnd: app.shadow, over: app.panel });
            let flags = SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE;
            app.fx(Fx::Place { hwnd: app.panel, topmost: true, x: 0, y: 0, w: 0, h: 0, flags });
            app.fx(Fx::Under { hwnd: app.shadow, over: app.panel });
        }
        return;
    }
    let now_shown = on_screen(app.panel);
    if now_shown == Some(state) && !show {
        return;
    }
    let resized = now_shown.is_some_and(|l| (l.1, l.3) != (state.1, state.3));
    if show {
        app.fx(Fx::Layered(app.panel, true));
    }
    // Resize right after the screen refreshes, so the new size and the drawing that follows reach
    // the screen together. While animating, the last paint has just waited for the refresh.
    if resized && !show && !app.paced {
        unsafe {
            let _ = DwmFlush();
        }
    }
    // Opacity first, so a window being shown never flashes fully drawn.
    app.fx(Fx::Alpha(app.panel, state.4));
    let flags = if show { SWP_SHOWWINDOW } else { SWP_NOZORDER | SWP_NOACTIVATE };
    app.fx(Fx::Place { hwnd: app.panel, topmost: true, x: state.0, y: state.1, w: state.2, h: state.3, flags });
}

/// The panel made of glass, while it is open: its picture of what is behind, and what it and its
/// shadow are drawn on.
pub struct Pane {
    column: RECT,
    scale: f32,
    sheet: glass::Sheet,
    canvas: Rc<gfx::Surface>,
    shadow: Rc<gfx::Surface>,
}

impl Pane {
    /// None when glass is off, or can't be made: the panel is then its ordinary self.
    fn new(app: &mut App) -> Option<Pane> {
        if !app.ui.glass {
            return None;
        }
        app.ui.frosted = !theme::transparency_on();
        let (r, scale) = (app.column, app.target_scale);
        let sheet = glass::Sheet::over(r, scale)?;
        let (w, h, m) = (r.right - r.left, r.bottom - r.top, glass::Sheet::around(scale) * 2);
        let canvas = Rc::new(gfx::Surface::new(&app.gfx, w, h)?);
        let shadow = Rc::new(gfx::Surface::new(&app.gfx, w + m, h + m)?);
        Some(Pane { column: r, scale, sheet, canvas, shadow })
    }
}

/// Readies the window for how it is drawn: each pixel's own opacity and no frame on glass, else one
/// opacity for all of it and Windows' rounded frame. Windows forgets the one when the other is asked for
/// only if the window stops being layered in between.
fn dress(app: &mut App) {
    app.fx(Fx::Layered(app.panel, false));
    app.fx(Fx::Layered(app.panel, true));
    theme::apply_dwm(app.panel, &app.theme, app.pane.is_some());
    // On glass the panel draws the text boxes (`form::shots`); what they draw themselves stays unseen.
    for field in app.fields {
        app.fx(Fx::Layered(field, app.pane.is_some()));
        if app.pane.is_some() {
            app.fx(Fx::Alpha(field, 1)); // at 0 it would no longer be clicked
        }
    }
}

/// Makes the open panel again, as glass or not, as Settings now says. It is taken off the screen for a
/// moment first (without losing the keyboard), so the glass doesn't show the panel itself.
pub fn remake(app: &mut App) {
    if !visible(app) || app.remaking {
        return;
    }
    app.remaking = true;
    app.fx(Fx::Cloak(app.panel, true));
    app.fx(Fx::Show(app.shadow, SW_HIDE));
    // Windows only forgets how it was drawn once it is hidden. `SWP_NOACTIVATE` leaves it the keyboard,
    // which `ShowWindow` would hand to another program.
    app.fx(shown(app, SWP_HIDEWINDOW));
    app.fx(Fx::Remake);
}

/// Hides or shows the panel where it is, leaving the keyboard with whoever has it.
fn shown(app: &App, how: SET_WINDOW_POS_FLAGS) -> Fx {
    let flags = how | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    Fx::Place { hwnd: app.panel, topmost: true, x: 0, y: 0, w: 0, h: 0, flags }
}

/// The panel is off the screen: look at what is behind it, and bring it back.
pub fn remade(app: &mut App) {
    app.remaking = false;
    app.pane = None;
    app.rt = None;
    if visible(app) {
        app.pane = Pane::new(app);
        dress(app);
        if open(app) {
            app.ui.motion.start_fade(panel::Anim::Alpha as u32, 0.0, 1.0, qpc(), OPEN_S);
        }
        frame(app, false);
        if app.pane.is_some() {
            app.fx(Fx::Under { hwnd: app.shadow, over: app.panel });
        } else {
            app.fx(Fx::Alpha(app.panel, app.at.4));
        }
        form::place_fields(app);
        app.fx(shown(app, SWP_SHOWWINDOW));
        // Drawn before it is back on the screen.
        app.fx(Fx::Repaint(app.panel));
    }
    app.fx(Fx::Cloak(app.panel, false));
}

/// Where the window is and how opaque, as Windows has it: left, top, width, height, alpha. None
/// while it isn't faded by alpha (not shown).
fn on_screen(hwnd: HWND) -> Option<(i32, i32, i32, i32, u8)> {
    let mut r = RECT::default();
    let mut alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe {
        GetWindowRect(hwnd, &mut r).ok()?;
        GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).ok()?;
    }
    flags.contains(LWA_ALPHA).then_some((r.left, r.top, r.right - r.left, r.bottom - r.top, alpha))
}

/// Reads what the panel shows from the store, Riot's records and the registry.
pub fn load(app: &mut App) {
    let (saved, last) = accounts::list(&app.store);
    app.ui.accounts = saved
        .into_iter()
        .map(|a| Account {
            known: a.record.is_some(),
            rank: a.record.and_then(|r| r.rank),
            solo: a.league.as_ref().and_then(|l| l.solo),
            tft: a.league.and_then(|l| l.tft),
            tags: a.tags,
            nickname: a.nickname,
            username: a.username,
        })
        .collect();
    app.ui.last = last;
    app.ui.launch = prefs::get_string(prefs::LAUNCH).filter(|id| riot::LAUNCH_TARGETS.iter().any(|g| g.2 == id));
    app.ui.ask = prefs::get_bool(prefs::ASK_BEFORE_CLOSING, false);
    app.ui.deceive_path = prefs::get_string(prefs::DECEIVE_PATH).filter(|p| !p.is_empty());
    app.ui.deceive_sha256 = prefs::get_string(prefs::DECEIVE_SHA256).filter(|h| h.len() == 64);
    app.ui.deceive_version = app.ui.deceive_path.as_deref().and_then(|p| deceive::version(std::path::Path::new(p)));
    let chosen = app.ui.deceive_path.is_some() && app.ui.deceive_sha256.is_some();
    app.ui.deceive = chosen && prefs::get_bool(prefs::USE_DECEIVE, false);
    app.ui.show_usernames = prefs::get_bool(prefs::SHOW_USERNAMES, true);
    app.ui.startup = prefs::starts_with_windows();
    app.ui.glass = prefs::get_bool(prefs::GLASS, false);
}

/// Shows another page of the panel, starting it afresh: no error, the given focus, scrolled to
/// the top. Every page change goes through here.
pub fn go(app: &mut App, view: View, focus: Option<Act>) {
    app.ui.view = view;
    app.ui.menu = None;
    app.ui.error = None;
    app.ui.focus = focus;
    app.ui.scroll = 0.0;
}

/// Opens the flyout beside the tray icon. An add/edit form left open comes back as it was;
/// anything else starts at the account list.
pub fn show(app: &mut App) {
    load(app);
    crate::refresh_ranks(app);
    let in_form = app.ui.form().is_some();
    if !in_form {
        go(app, View::Main, None);
        app.ui.error = app.pending_error.take();
    } else if app.ui.focused_field().is_none() {
        app.ui.focus = Some(Act::Field(0));
    }
    if app.ui.updates == panel::Updates::UpToDate {
        app.ui.updates = panel::Updates::Idle;
    }
    app.ui.hover = None;
    app.ui.menu = None;
    app.ui.pressed = None;
    app.ui.drag = None;
    // A failed switch's message sits at the end of the flyout: on a short screen, scroll to it.
    app.ui.scroll = if app.ui.error.is_some() { f32::INFINITY } else { 0.0 };
    app.ui.motion.enabled = animations_on() || (cfg!(debug_assertions) && std::env::args().any(|a| a == "--motion"));
    app.ui.settle();
    unsafe {
        let ident = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: app.main,
            uID: 1,
            ..Default::default()
        };
        app.anchor = Shell_NotifyIconGetRect(&ident)
            .map(|r| POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 })
            .unwrap_or_else(|_| {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                point
            });
    }
    place(app, true);
    app.fx(Fx::Foreground(app.panel));
    form::sync_focus(app);
}

/// Closes the flyout with a quick fade. It stops taking input at once. An open add/edit form keeps
/// its text for when the flyout reopens, so looking something up in another window loses nothing;
/// every other view returns to the account list.
pub fn hide(app: &mut App) {
    if !open(app) {
        return;
    }
    app.ui.keyboard = false;
    app.ui.focus = app.ui.focused_field().map(Act::Field);
    app.ui.hover = None;
    app.ui.menu = None;
    app.ui.pressed = None;
    app.ui.drag = None;
    if app.ui.motion.fades() {
        app.win = Win::Closing { since: Instant::now() };
        invalidate(app.panel);
    } else {
        finish_hide(app);
    }
}

/// The end of closing: the window goes, and the views reset for next time.
fn finish_hide(app: &mut App) {
    // `since` stays when it began to close, which is what a tray click is measured against.
    let since = match app.win {
        Win::Closing { since } | Win::Hidden { since } => since,
        Win::Open => Instant::now(),
    };
    app.win = Win::Hidden { since };
    app.paced = false;
    app.rt = None; // release the render target while hidden
    app.pane = None;
    app.field_shots.clear();
    app.fx(Fx::Show(app.shadow, SW_HIDE));
    app.fx(Fx::Show(app.panel, SW_HIDE));
    app.fx(Fx::Layered(app.panel, false));
    if app.ui.form().is_none() {
        go(app, View::Main, None);
    }
    app.ui.error = None;
    form::place_fields(app);
}

/// On screen, including while it fades out.
pub fn visible(app: &App) -> bool {
    !matches!(app.win, Win::Hidden { .. })
}

/// On screen and not closing: what clicks, keys and messages should go by.
pub fn open(app: &App) -> bool {
    matches!(app.win, Win::Open)
}

pub fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Repaints and tells accessibility clients the content changed.
pub fn redraw(hwnd: HWND) {
    invalidate(hwnd);
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_ACCESS_NOTIFY, WPARAM(0), LPARAM(0));
    }
}

/// Lays the panel out again after a change, resizing the window to fit.
pub fn refresh(app: &mut App) {
    if visible(app) {
        place(app, false);
        update_hover(app);
    }
    redraw(app.panel);
}

/// Hover follows the pointer, not the last control it moved over: after the view changes under
/// a still pointer, the control now beneath it is the one highlighted.
fn update_hover(app: &mut App) {
    let mut p = POINT::default();
    let inside = unsafe {
        let mut rc = RECT::default();
        GetCursorPos(&mut p).is_ok()
            && ScreenToClient(app.panel, &mut p).as_bool()
            && GetClientRect(app.panel, &mut rc).is_ok()
            && p.x >= 0
            && p.y >= 0
            && p.x < rc.right
            && p.y < rc.bottom
    };
    let s = panel_scale(app.panel);
    app.ui.hover = if inside { app.ui.hit(p.x as f32 / s, p.y as f32 / s) } else { None };
}

/// Windows' "Animation effects" setting (Accessibility > Visual effects); off means fades only. Debug
/// builds take `--motion` to check the movement with it off.
fn animations_on() -> bool {
    let mut on = windows::core::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut windows::core::BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on.as_bool()
}

pub fn qpc() -> i64 {
    let mut t = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
    }
    t
}

/// Before drawing: the window takes this frame's size, position and opacity.
pub fn before_paint(app: &mut App) {
    // A new view's first frame is drawn at the old size, almost entirely covered, and the window
    // resizes from the next one. Windows may show a resize a moment before the redraw lands; this
    // way that moment shows a near-blank panel rather than the old view jumping.
    if !(app.ui.page_moving(qpc()) && !app.page_was_moving) {
        frame(app, false);
    }
}

pub fn paint(app: &mut App) {
    let hwnd = app.panel;
    unsafe {
        let _ = ValidateRect(Some(hwnd), None);
    }
    if !visible(app) {
        return;
    }
    let now = qpc();
    match app.pane.take() {
        Some(mut pane) => {
            let drawn = draw_glass(app, &mut pane, now);
            app.pane = Some(pane);
            if !drawn {
                // It can't be drawn: glass is only a look, so carry on without.
                app.ui.glass = false;
                remake(app);
            }
        }
        None => draw_plain(app, now),
    }
    // The text boxes appear once the form has slid in.
    let page_moving = app.ui.page_moving(now);
    if app.page_was_moving && !page_moving {
        form::place_fields(app);
        if app.pane.is_some() {
            invalidate(hwnd);
        }
    }
    app.page_was_moving = page_moving;
    let closing = matches!(app.win, Win::Closing { .. });
    if closing && app.alpha <= 0.0 {
        finish_hide(app);
        return;
    }
    // While anything moves, draw the next frame as soon as the screen has shown this one.
    let moving = app.ui.motion.running(now) || closing;
    app.paced = moving;
    if moving {
        unsafe {
            let _ = DwmFlush();
        }
        invalidate(hwnd);
    }
}

fn draw_plain(app: &mut App, now: i64) {
    let hwnd = app.panel;
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let (w, h) = ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32);
        let dpi = panel_scale(hwnd) * 96.0;
        if app.rt.is_none() {
            app.rt = app.gfx.target(hwnd, w, h, dpi).ok();
        }
        let Some(rt) = app.rt.clone() else { return };
        let size = rt.GetPixelSize();
        if size.width != w || size.height != h {
            let _ = rt.Resize(&D2D_SIZE_U { width: w, height: h });
        }
        rt.SetDpi(dpi, dpi);
        rt.BeginDraw();
        rt.Clear(Some(&app.theme.bg.f(1.0)));
        if let Ok(p) = Paint::new(&rt, &app.gfx) {
            app.ui.draw(&app.gfx, &p, &app.theme, now);
        }
        if rt.EndDraw(None, None).is_err() {
            app.rt = None; // device lost: recreate on the next paint
            invalidate(hwnd);
        }
    }
}

/// Draws the glass, the panel on it and its shadow, and shows them at this moment's place, height and
/// opacity (`App::at`). False if it can't.
fn draw_glass(app: &mut App, pane: &mut Pane, now: i64) -> bool {
    let (x, y, w, h, alpha) = app.at;
    let theme = app.theme.on_glass();
    // The glass bends what is behind where it comes to rest, not where it is as it rises in.
    let top = if app.grow_up { app.target.bottom - h } else { app.target.top } - pane.column.top;
    let h = h.min(pane.canvas.h);
    let rt = &pane.canvas.rt;
    if !pane.canvas.begin(h) {
        return false;
    }
    let mut drawn = false;
    unsafe {
        rt.SetDpi(pane.scale * 96.0, pane.scale * 96.0);
        rt.SetTransform(&Matrix3x2::identity());
        rt.BeginDraw();
        rt.Clear(None);
        if let Ok(p) = Paint::new(rt, &app.gfx) {
            let glass = theme.sheet(panel::SHEET_ROUND, app.ui.frosted);
            drawn = pane.sheet.draw(&p, &glass, top.max(0) as usize, h as usize).is_ok();
            app.ui.draw(&app.gfx, &p, &theme, now);
            rt.SetTransform(&Matrix3x2::identity());
            for shot in &app.field_shots {
                p.picture(shot.x, shot.y, shot.w, &shot.px);
            }
            if let Some(c) = form::caret(app) {
                let k = 1.0 / pane.scale;
                let r = gfx::rect(
                    c.left as f32 * k,
                    c.top as f32 * k,
                    (c.right - c.left) as f32 * k,
                    (c.bottom - c.top) as f32 * k,
                );
                p.fill(r, 0.0, theme.text, 1.0);
            }
        }
        if rt.EndDraw(None, None).is_err() || !drawn {
            return false;
        }
    }
    pane.canvas.edit(|px| pane.sheet.trim(px, w as usize));
    if let Some(px) = pane.sheet.take_shadow() {
        pane.shadow.edit(|to| to[..px.len()].copy_from_slice(&px));
    }
    let m = glass::Sheet::around(pane.scale);
    let at = POINT { x: x - m, y: y - m };
    app.fx(Fx::Layer { hwnd: app.shadow, picture: pane.shadow.clone(), at, h: h + m * 2, alpha });
    app.fx(Fx::Layer { hwnd: app.panel, picture: pane.canvas.clone(), at: POINT { x, y }, h, alpha });
    true
}
