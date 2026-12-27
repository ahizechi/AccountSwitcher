//! Tray icon and flyout panel. Clicking an account closes any running Riot game and the Riot
//! Client, starts the client and signs in; anything after the sign-in button (CAPTCHA, 2FA) is
//! left to the user.
//!
//! This file holds the app state, what each control does and the window procedures. The tray
//! icon, the flyout window, the add/edit form, the colours and self-updates have modules of
//! their own.
//!
//! Handlers change the app state and queue what Windows must do (`Fx`); the queue runs once the
//! state is released. Windows often answers those calls by sending more messages straight back
//! (focus changes, text box colours, activation), and those then find the state free.

#![windows_subsystem = "windows"]

mod accessibility;
#[cfg(debug_assertions)]
mod film;
mod flyout;
mod form;
mod gfx;
mod glass;
mod panel;
mod pick;
#[cfg(debug_assertions)]
mod shots;
mod theme;
mod tray;
mod updating;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use accountswitcher::creds::Store;
use accountswitcher::{accounts, deceive, install, prefs, procs, profile, rank, riot, switch, update};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::Graphics::Gdi::{ClientToScreen, SetBkColor, SetTextColor, UpdateWindow, ValidateRect, HDC, HFONT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Performance::QueryPerformanceFrequency;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{NIN_BALLOONUSERCLICK, NIN_SELECT};
use windows::Win32::UI::WindowsAndMessaging::*;

use gfx::{Gfx, Theme};
use panel::{Act, Menu, Ui, Updates, View, ACCENTS, APPEARANCES};
use tray::{NIN_KEYSELECT, WM_TRAY};

const WM_MOUSELEAVE: u32 = 0x02A3;
/// A worker thread finished: its result waits in `DONE`.
const WM_DONE: u32 = WM_APP + 2;
const WM_SHOW_PANEL: u32 = WM_APP + 3;
/// Posted after a change so accessibility clients hear about it once the state is settled.
pub const WM_ACCESS_NOTIFY: u32 = WM_APP + 6;
/// Asks the app to quit, as Quit does: from a newer copy installing itself over this one.
const WM_QUIT_APP: u32 = WM_APP + 7;
/// Shows the Open dialog for choosing Deceive, outside any use of the app state.
const WM_PICK_DECEIVE: u32 = WM_APP + 9;

const MAIN_CLASS: PCWSTR = w!("AccountSwitcherTray");
const PANEL_CLASS: PCWSTR = w!("AccountSwitcherPanel");
const SHADOW_CLASS: PCWSTR = w!("AccountSwitcherShadow");
/// How far (in DIPs) a held handle must move before its account row is dragged.
const DRAG_START: f32 = 3.0;

/// Result of a switch, sent from the worker thread to the window.
struct Switched {
    nickname: String,
    /// `SWITCHES` when it began.
    switch: u64,
    result: Result<(), String>,
}

/// What a worker thread finished.
enum Done {
    Switched(Switched),
    Update(Result<Option<update::Version>, String>),
    /// A chosen Deceive was checked and copied, or why not.
    Deceive(Result<deceive::Chosen, String>),
    Ranks(Ranked),
}

/// What a look at the Riot Client for ranks found.
struct Ranked {
    /// The account a switch just signed in to, whose player id this look may learn.
    bind: Option<String>,
    /// `SWITCHES` when the look began: a later switch means the client may hold someone else.
    switch: u64,
    reading: Option<rank::Reading>,
}

/// Counts switches started, so a look for ranks begun after one can tell another has begun since.
static SWITCHES: AtomicU64 = AtomicU64::new(0);
/// After a switch, how long to wait for the player to finish signing in (CAPTCHA, 2FA).
const RANK_WAIT: Duration = Duration::from_secs(3 * 60);
/// After that, how long to wait for the League client to start and sign in, when it was asked for.
const LEAGUE_WAIT: Duration = Duration::from_secs(2 * 60);
/// The least time between looks for ranks when the flyout opens.
const RANK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Results from worker threads, waiting for the main window. The window message only says to look
/// here: it carries nothing, so a message posted by another program can't hand the app a pointer.
static DONE: Mutex<VecDeque<Done>> = Mutex::new(VecDeque::new());

/// Something Windows must do once the app state is released.
pub enum Fx {
    Focus(HWND),
    Foreground(HWND),
    Show(HWND, SHOW_WINDOW_CMD),
    Place {
        hwnd: HWND,
        topmost: bool,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        flags: SET_WINDOW_POS_FLAGS,
    },
    Alpha(HWND, u8),
    /// A layered window can fade as a whole, but Windows keeps an extra copy of its pixels (about
    /// 7 MB here), so the panel is layered only while it is shown.
    Layered(HWND, bool),
    /// Shows a drawn picture in a window whose pixels each have their own opacity.
    Layer {
        hwnd: HWND,
        picture: Rc<gfx::Surface>,
        at: POINT,
        h: i32,
        alpha: u8,
    },
    /// Shows a window just beneath another.
    Under {
        hwnd: HWND,
        over: HWND,
    },
    /// Draws a window now rather than at its next turn.
    Repaint(HWND),
    /// Takes a window off the screen without hiding it (it keeps the keyboard), or brings it back.
    Cloak(HWND, bool),
    /// The panel has been cloaked: once the screen has caught up, make it again (`flyout::remade`).
    Remake,
    Text(HWND, String),
    Send(HWND, u32, WPARAM, LPARAM),
    Post(HWND, u32),
    DeleteFont(HFONT),
    Capture(HWND),
    ReleaseCapture,
    Destroy(HWND),
}

fn run(effects: Vec<Fx>) {
    for e in effects {
        unsafe {
            match e {
                Fx::Focus(h) => {
                    let _ = SetFocus(Some(h));
                }
                Fx::Foreground(h) => {
                    let _ = SetForegroundWindow(h);
                }
                Fx::Show(h, cmd) => {
                    let _ = ShowWindow(h, cmd);
                }
                Fx::Place { hwnd, topmost, x, y, w, h, flags } => {
                    let after = topmost.then_some(HWND_TOPMOST);
                    let _ = SetWindowPos(hwnd, after, x, y, w, h, flags);
                }
                Fx::Alpha(h, a) => {
                    let _ = SetLayeredWindowAttributes(h, COLORREF(0), a, LWA_ALPHA);
                }
                Fx::Layered(h, on) => {
                    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                    let want = if on { ex | WS_EX_LAYERED.0 as isize } else { ex & !(WS_EX_LAYERED.0 as isize) };
                    if want != ex {
                        SetWindowLongPtrW(h, GWL_EXSTYLE, want);
                    }
                }
                Fx::Layer { hwnd, picture, at, h, alpha } => picture.show(hwnd, at, h, alpha),
                Fx::Under { hwnd, over } => {
                    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
                    let _ = SetWindowPos(hwnd, Some(over), 0, 0, 0, 0, flags);
                }
                Fx::Repaint(h) => {
                    flyout::invalidate(h);
                    let _ = UpdateWindow(h);
                }
                Fx::Cloak(h, on) => {
                    let on = windows::core::BOOL::from(on);
                    let _ = DwmSetWindowAttribute(h, DWMWA_CLOAK, &on as *const _ as _, 4);
                }
                Fx::Remake => {
                    let _ = DwmFlush();
                    let _ = DwmFlush();
                    with(flyout::remade);
                }
                Fx::Text(h, s) => {
                    let _ = SetWindowTextW(h, &HSTRING::from(s));
                }
                Fx::Send(h, m, wp, lp) => {
                    SendMessageW(h, m, Some(wp), Some(lp));
                }
                Fx::Post(h, m) => {
                    let _ = PostMessageW(Some(h), m, WPARAM(0), LPARAM(0));
                }
                Fx::DeleteFont(f) => form::delete_font(f),
                Fx::Capture(h) => {
                    SetCapture(h);
                }
                Fx::ReleaseCapture => {
                    let _ = ReleaseCapture();
                }
                Fx::Destroy(h) => {
                    let _ = DestroyWindow(h);
                }
            }
        }
    }
}

/// The flyout window's state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Win {
    /// Not on screen; `since` the last time it began to close.
    Hidden {
        since: Instant,
    },
    Open,
    /// Fading out; it takes no input meanwhile.
    Closing {
        since: Instant,
    },
}

pub struct App {
    main: HWND,
    panel: HWND,
    gfx: Gfx,
    rt: Option<ID2D1HwndRenderTarget>,
    /// The panel is glass: what it is made of. It is then drawn on this instead of `rt`.
    pane: Option<flyout::Pane>,
    /// The window under the panel that is only its shadow, shown with glass.
    shadow: HWND,
    theme: Theme,
    taskbar_light: bool,
    ui: Ui,
    store: Store,
    /// The tray icon's centre, which the flyout opens beside.
    anchor: POINT,
    accessible: accessibility::Announcements,
    icon: Option<HICON>,
    taskbar_created: u32,
    win: Win,
    tracking_leave: bool,
    promote_tries: u32,
    /// The form's native text boxes: nickname, username, password.
    fields: [HWND; 3],
    field_font: Option<(HFONT, i32)>,
    field_colours: theme::FieldColours,
    /// The boxes as they look now, and when one was last typed or clicked in (glass draws them).
    field_shots: Vec<form::Shot>,
    typed_at: Instant,
    /// A failed switch, shown when the panel next opens.
    pending_error: Option<String>,
    /// An update check or install is running on its worker thread.
    updating: bool,
    /// The user asked for the running check (Settings shows how it went).
    update_asked: bool,
    /// The version swapped in on disk, waiting to restart into.
    updated_to: Option<update::Version>,
    /// The user asked for that update: restart as soon as no work is running, back into the panel.
    restart_asked: bool,
    /// The running switch: its number in `SWITCHES` and the flag that stops it. A stopped switch's
    /// worker may still be finishing a step; its result is then ignored.
    switch: Option<(u64, Arc<AtomicBool>)>,
    /// Looks for ranks running on worker threads.
    reading_ranks: u32,
    /// When the last look for ranks began.
    ranks_read_at: Option<Instant>,
    /// The Open dialog for choosing Deceive is up.
    picking: bool,
    /// The app itself asked for that dialog and it hasn't opened yet.
    pick_asked: bool,
    /// It was asked for from Settings, which opens again after it (else the account list).
    pick_from_settings: bool,
    /// The closed hand shown while an account is dragged, and the DPI it was drawn for.
    grab_cursor: Option<(u32, HCURSOR)>,
    // The window's own motion (flyout.rs).
    /// Where the window is heading: the content's full size beside the tray icon.
    target: RECT,
    target_scale: f32,
    /// Every place it can reach as its height changes.
    column: RECT,
    /// Where it is at this moment of its motion: left, top, width, height, and how solid.
    at: (i32, i32, i32, i32, u8),
    /// It is off the screen for a moment, to be made again as glass or not.
    remaking: bool,
    /// The window grows and shrinks upwards (taskbar below), keeping its bottom edge still.
    grow_up: bool,
    alpha: f32,
    page_was_moving: bool,
    /// When and where (on the screen) a click last put something else under the pointer: opened a
    /// page, opened or closed a menu, armed Remove, started or stopped a switch. Until a
    /// double-click's time has passed, a press there is the same double-click's second half and
    /// isn't meant for what is there now.
    clicked_away: Option<(Instant, POINT)>,
    /// The last paint waited for the screen to refresh and asked for the next frame.
    paced: bool,
    effects: Vec<Fx>,
}

/// A mouse message's point, on the screen.
fn screen_point(hwnd: HWND, lparam: LPARAM) -> POINT {
    let mut at = POINT { x: lparam.0 as i16 as i32, y: (lparam.0 >> 16) as i16 as i32 };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut at);
    }
    at
}

/// A press at `now` is the second half of a double-click whose first click was at `first`, `when`.
/// Allows twice Windows' own distance: a shaky double-click on Back must not sign in to the
/// account that takes its place.
fn second_half(when: Instant, first: POINT, now: POINT) -> bool {
    let (time, w, h) =
        unsafe { (GetDoubleClickTime(), GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK)) };
    when.elapsed() < Duration::from_millis(u64::from(time))
        && (now.x - first.x).abs() <= w
        && (now.y - first.y).abs() <= h
}

impl App {
    pub fn fx(&mut self, e: Fx) {
        self.effects.push(e);
    }
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state, then whatever it queued for Windows. None before the state exists.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let (r, effects) = APP.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            // Every Windows call that sends messages back is queued, so this never happens; if it
            // did, the message would get default handling.
            debug_assert!(false, "a window message arrived while the app state was in use");
            return None;
        };
        let app = guard.as_mut()?;
        let r = f(app);
        Some((r, std::mem::take(&mut app.effects)))
    })?;
    run(effects);
    Some(r)
}

/// Hands a worker thread's result to the main window.
fn deliver(main: usize, done: Done) {
    DONE.lock().unwrap_or_else(PoisonError::into_inner).push_back(done);
    unsafe {
        let _ = PostMessageW(Some(HWND(main as *mut _)), WM_DONE, WPARAM(0), LPARAM(0));
    }
}

// ---- Actions --------------------------------------------------------------------------------

fn start_switch(app: &mut App, nickname: String) {
    if app.ui.busy.is_some() {
        return;
    }
    app.ui.busy = Some(nickname.clone());
    let switch = SWITCHES.fetch_add(1, Ordering::SeqCst) + 1;
    let stop = Arc::new(AtomicBool::new(false));
    app.switch = Some((switch, stop.clone()));
    flyout::hide(app);
    tray::set_tip(app);
    let main = app.main.0 as usize;
    let launch = app.ui.launch.clone();
    let deceive = app.ui.deceive_path.clone().zip(app.ui.deceive_sha256.clone()).map(|(exe, sha256)| switch::Deceive {
        exe: PathBuf::from(exe),
        sha256,
        on: app.ui.deceive,
    });
    std::thread::spawn(move || {
        let result = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let r = switch::run(&Store::default(), &nickname, launch.as_deref(), deceive.as_ref(), &stop);
            CoUninitialize();
            r
        };
        deliver(main, Done::Switched(Switched { nickname, switch, result }));
    });
}

/// Stops the running switch: the panel is usable again at once, and the worker ends at its next
/// step without filling anything in. A step stuck on an unanswering client can't be cut short,
/// but nothing waits for it.
fn stop_switch(app: &mut App) {
    let Some((_, stop)) = app.switch.take() else { return };
    stop.store(true, Ordering::SeqCst);
    let name = app.ui.busy.take();
    // From the keyboard, focus goes back to the account it was signing in to.
    if app.ui.focus == Some(Act::Stop) {
        app.ui.focus = name.and_then(|n| app.ui.accounts.iter().position(|a| a.nickname == n)).map(Act::Switch);
    }
    tray::set_tip(app);
    flyout::refresh(app);
}

/// The Open dialog closed. A program chosen is checked with GitHub and copied on a worker thread
/// while the panel says so. Either way the view it was asked from opens again, unless an add/edit
/// form was opened meanwhile: that stays, with what was typed.
fn chose_deceive(app: &mut App, chosen: Option<PathBuf>) {
    app.ui.deceive_choosing = false;
    // Quit while the dialog was up: nothing is left to show it in.
    if !unsafe { IsWindow(Some(app.panel)) }.as_bool() {
        app.picking = false;
        return;
    }
    flyout::show(app);
    if app.pick_from_settings && app.ui.form().is_none() {
        act(app, Act::Settings);
    }
    let Some(chosen) = chosen else {
        app.picking = false;
        return;
    };
    // Still picking until the check ends, so the toggle can't start a second one.
    app.ui.deceive_checking = true;
    flyout::refresh(app);
    let main = app.main.0 as usize;
    std::thread::spawn(move || deliver(main, Done::Deceive(deceive::adopt(&chosen))));
}

/// The app's copy of Deceive is still there and unchanged (a quick local check, no GitHub).
fn saved_deceive_usable(app: &App) -> bool {
    let saved = app.ui.deceive_path.as_deref().zip(app.ui.deceive_sha256.as_deref());
    saved.is_some_and(|(exe, sha256)| deceive::verify(Path::new(exe), sha256).is_ok())
}

/// Opens the dialog for choosing Deceive, once the current message is handled.
fn ask_for_deceive(app: &mut App) {
    if app.picking {
        return;
    }
    app.pick_asked = true;
    app.pick_from_settings = app.ui.view == View::Settings;
    app.fx(Fx::Post(app.main, WM_PICK_DECEIVE));
}

/// Moves the account at `from` to `to` in the list and keeps that order. `dropped_at` is where a
/// dragged row was let go, so it glides from there into its place.
fn move_account(app: &mut App, from: usize, to: usize, dropped_at: Option<f32>) {
    let n = app.ui.accounts.len();
    if from >= n || to >= n {
        return;
    }
    if from != to {
        let account = app.ui.accounts.remove(from);
        app.ui.accounts.insert(to, account);
        accounts::reorder(app.ui.accounts.iter().map(|a| a.nickname.as_str()));
        app.ui.focus = match app.ui.focus {
            Some(Act::Switch(i)) if i == from => Some(Act::Switch(to)),
            Some(Act::Edit(i)) if i == from => Some(Act::Edit(to)),
            Some(Act::Grip(i)) if i == from => Some(Act::Grip(to)),
            other => other,
        };
    }
    if let Some(top) = dropped_at {
        app.ui.land_row(to, top, flyout::qpc());
    }
    flyout::refresh(app);
}

/// The chosen Deceive was checked: a usable copy turns Deceive on; otherwise the panel says why.
fn on_deceive_checked(app: &mut App, result: Result<deceive::Chosen, String>) {
    app.picking = false;
    app.ui.deceive_checking = false;
    match result {
        Ok(chosen) => {
            let path = chosen.exe.display().to_string();
            prefs::set_string(prefs::DECEIVE_PATH, &path);
            prefs::set_string(prefs::DECEIVE_SHA256, &chosen.sha256);
            prefs::set_bool(prefs::USE_DECEIVE, true);
            app.ui.deceive_version = deceive::version(&chosen.exe);
            app.ui.deceive_path = Some(path);
            app.ui.deceive_sha256 = Some(chosen.sha256);
            app.ui.deceive = true;
        }
        Err(e) if flyout::open(app) && matches!(app.ui.view, View::Main | View::Settings) => {
            app.ui.error = Some(e);
            app.ui.scroll = f32::INFINITY;
        }
        Err(e) => app.pending_error = Some(e),
    }
    flyout::refresh(app);
}

fn on_switched(app: &mut App, done: Switched) {
    // A stopped switch: the panel moved on when it was stopped.
    if app.switch.take_if(|(n, _)| *n == done.switch).is_none() {
        return;
    }
    app.ui.busy = None;
    match done.result {
        Ok(()) => {
            // An earlier switch's failure, kept for when the panel opens, is over.
            app.pending_error = None;
            accounts::set_last(&done.nickname);
            read_ranks(app, Some(done.nickname.clone()));
            app.ui.last = Some(done.nickname);
        }
        Err(e) => {
            tray::warn(app, &format!("Couldn't sign in to {}", done.nickname), &e);
            if flyout::open(app) && app.ui.view == View::Main {
                app.ui.error = Some(e);
                app.ui.scroll = f32::INFINITY;
            } else {
                app.pending_error = Some(e);
            }
        }
    }
    tray::set_tip(app);
    flyout::refresh(app);
}

/// Looks for ranks on a worker thread: after a switch to `bind`, waiting for its sign-in to finish
/// so its player id can be learned; otherwise only if someone is signed in now.
fn read_ranks(app: &mut App, bind: Option<String>) {
    let (saved, _) = accounts::list(&app.store);
    let username =
        bind.as_ref().and_then(|b| saved.iter().find(|a| accounts::same(&a.nickname, b))).map(|a| a.username.clone());
    let known: Vec<rank::Known> = saved
        .into_iter()
        .filter_map(|a| {
            let r = a.record?;
            Some(rank::Known { puuid: r.puuid, shard: r.shard, region: a.league.map(|l| l.region) })
        })
        .collect();
    let wait = if bind.is_some() { RANK_WAIT } else { Duration::ZERO };
    // A switch that opens League or TFT also waits for the League client to sign in.
    let league = app.ui.filter_tag().is_some_and(|t| t != "VAL");
    let league_wait = if bind.is_some() && league { LEAGUE_WAIT } else { Duration::ZERO };
    let switch = SWITCHES.load(Ordering::SeqCst);
    app.reading_ranks += 1;
    app.ranks_read_at = Some(Instant::now());
    let main = app.main.0 as usize;
    std::thread::spawn(move || {
        let still_wanted = || SWITCHES.load(Ordering::SeqCst) == switch;
        let reading = rank::read(&known, username.as_deref(), wait, league_wait, still_wanted);
        deliver(main, Done::Ranks(Ranked { bind, switch, reading }));
    });
}

/// When the flyout opens: looks for fresh ranks if any account's player id is known, the Riot
/// Client is running, and the last look was a while ago.
pub fn refresh_ranks(app: &mut App) {
    let due = app.ranks_read_at.is_none_or(|t| t.elapsed() >= RANK_EVERY);
    if app.reading_ranks == 0
        && app.ui.busy.is_none()
        && due
        && app.ui.accounts.iter().any(|a| a.known)
        && rank::client_running()
    {
        read_ranks(app, None);
    }
}

/// A look for ranks ended. What it found is kept; the signed-in player's id goes to the account
/// just switched to only while no other switch has begun since.
fn on_ranks(app: &mut App, done: Ranked) {
    app.reading_ranks = app.reading_ranks.saturating_sub(1);
    let Some(reading) = done.reading else { return };
    let current = done.switch == SWITCHES.load(Ordering::SeqCst) && app.ui.busy.is_none();
    accounts::keep_ranks(&app.store, &reading, done.bind.as_deref().filter(|_| current));
    if flyout::open(app) {
        flyout::load(app);
        flyout::refresh(app);
    }
}

/// Shows the closed hand of a dragged account, drawn for `hwnd`'s DPI the first time it's needed
/// there (the resize pointer if it can't be drawn).
fn show_grab_cursor(a: &mut App, hwnd: HWND) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    if a.grab_cursor.is_none_or(|(at, _)| at != dpi) {
        if let Some((_, old)) = a.grab_cursor.take() {
            unsafe {
                let _ = DestroyCursor(old);
            }
        }
        let size = unsafe { GetSystemMetricsForDpi(SM_CXCURSOR, dpi) };
        a.grab_cursor = a.gfx.grab_cursor(size).map(|c| (dpi, c));
    }
    let cursor = a.grab_cursor.map(|(_, c)| c).or_else(|| unsafe { LoadCursorW(None, IDC_SIZENS).ok() });
    unsafe { SetCursor(cursor) };
}

/// Goes back to the account list from Settings or the confirm view.
fn back_to_main(app: &mut App) {
    flyout::go(app, View::Main, app.ui.keyboard.then_some(Act::Settings));
    flyout::refresh(app);
}

/// Quit: clears the password box, removes the tray icon and ends the app. A running switch is
/// stopped and ends with the app.
fn quit(app: &mut App) {
    if let Some((_, stop)) = app.switch.take() {
        stop.store(true, Ordering::SeqCst);
    }
    form::clear_fields(app);
    tray::remove(app);
    app.fx(Fx::Destroy(app.main));
}

fn act(app: &mut App, a: Act) {
    // An open menu closes once anything is chosen, in it or elsewhere; from the keyboard, focus
    // goes back to the button that opened it.
    if let Some(m) = app.ui.menu.take_if(|m| a != m.opener()) {
        if m.has_item(a) && app.ui.keyboard {
            app.ui.focus = Some(m.opener());
        }
    }
    if !matches!(a, Act::Remove) {
        if let Some(f) = app.ui.form_mut() {
            f.remove_armed = false;
        }
    }
    match a {
        Act::Switch(i) => {
            let Some(name) = app.ui.accounts.get(i).map(|a| a.nickname.clone()) else { return };
            if app.ui.busy.is_some() {
                return;
            }
            if app.ui.ask {
                let running = switch::running_games();
                if !running.is_empty() {
                    let (games, count) = (switch::names(&running), running.len());
                    flyout::go(
                        app,
                        View::Confirm { nickname: name, games, count },
                        app.ui.keyboard.then_some(Act::Confirm),
                    );
                    flyout::refresh(app);
                    return;
                }
            }
            start_switch(app, name);
        }
        Act::Confirm => {
            // The view stays as it is while the flyout fades out.
            if let View::Confirm { nickname, .. } = &app.ui.view {
                let name = nickname.clone();
                start_switch(app, name);
            }
        }
        Act::Cancel | Act::Back => match app.ui.view {
            View::Form(_) => form::close(app),
            _ => back_to_main(app),
        },
        Act::Add => form::open(app, None),
        Act::Edit(i) => {
            let name = app.ui.accounts.get(i).map(|a| a.nickname.clone());
            if let Some(name) = name.filter(|n| app.ui.busy.as_ref() != Some(n)) {
                form::open(app, Some(name));
            }
        }
        Act::LaunchMenu | Act::ThemeMenu => {
            let m = if a == Act::LaunchMenu { Menu::Launch } else { Menu::Theme };
            if app.ui.menu.take().is_none() {
                app.ui.menu = Some(m);
                // From the keyboard, focus starts on the item chosen now.
                if app.ui.keyboard {
                    app.ui.focus = Some(match m {
                        Menu::Launch => panel::launch_item(app.ui.launch.as_deref()),
                        Menu::Theme => Act::Appearance(app.ui.appearance),
                    });
                }
            }
            flyout::refresh(app);
        }
        Act::Launch(i) => {
            let id = panel::launch_choice(i).map(str::to_string);
            prefs::set_string(prefs::LAUNCH, id.as_deref().unwrap_or(""));
            app.ui.launch = id;
            flyout::refresh(app);
        }
        Act::Settings => {
            flyout::go(app, View::Settings, app.ui.keyboard.then_some(Act::Back));
            flyout::refresh(app);
        }
        Act::Appearance(i) if i < APPEARANCES.len() => {
            app.ui.appearance = i;
            theme::save_choices(&app.ui);
            theme::apply(app);
            flyout::refresh(app);
        }
        Act::Accent(i) if i < ACCENTS.len() => {
            app.ui.accent = i;
            theme::save_choices(&app.ui);
            theme::apply(app);
            flyout::refresh(app);
        }
        Act::Appearance(_) | Act::Accent(_) => {}
        Act::Usernames => {
            app.ui.show_usernames = !app.ui.show_usernames;
            prefs::set_bool(prefs::SHOW_USERNAMES, app.ui.show_usernames);
            flyout::refresh(app);
        }
        Act::Glass => {
            app.ui.glass = !app.ui.glass;
            prefs::set_bool(prefs::GLASS, app.ui.glass);
            flyout::refresh(app);
            flyout::remake(app);
        }
        Act::Ask => {
            app.ui.ask = !app.ui.ask;
            prefs::set_bool(prefs::ASK_BEFORE_CLOSING, app.ui.ask);
            flyout::refresh(app);
        }
        Act::Deceive => {
            if app.ui.deceive || saved_deceive_usable(app) {
                // Chosen once, it stays chosen: ticking it again needs no choosing.
                app.ui.deceive = !app.ui.deceive;
                prefs::set_bool(prefs::USE_DECEIVE, app.ui.deceive);
                flyout::refresh(app);
            } else {
                ask_for_deceive(app);
            }
        }
        Act::ChooseDeceive => ask_for_deceive(app),
        // Clicked without moving: nothing to do (dragging is handled with the mouse messages).
        Act::Grip(_) => {}
        Act::Tag(i) => {
            let Some(tag) = riot::LAUNCH_TARGETS.get(i).map(|g| g.0) else { return };
            if let Some(f) = app.ui.form_mut() {
                match f.tags.iter().position(|t| t == tag) {
                    Some(at) => {
                        f.tags.remove(at);
                    }
                    None => f.tags.push(tag.to_string()),
                }
                f.remove_armed = false;
            }
            flyout::refresh(app);
        }
        Act::Startup => {
            let want = !app.ui.startup;
            prefs::set_start_with_windows(want);
            app.ui.startup = prefs::starts_with_windows();
            if app.ui.startup != want {
                app.ui.error = Some("Windows didn't save the startup setting.".into());
                app.ui.scroll = f32::INFINITY;
            }
            flyout::refresh(app);
        }
        Act::Quit => quit(app),
        Act::Stop => stop_switch(app),
        Act::Save => form::save(app),
        Act::Remove => form::remove(app),
        Act::Field(_) => {
            app.ui.focus = Some(a);
            form::sync_focus(app);
        }
        Act::CheckUpdates => updating::start(app, true),
    }
}

// ---- Window procedures ----------------------------------------------------------------------

extern "system" fn main_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TRAY => {
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    // Left click, keyboard and right click all open the panel: it holds everything.
                    // Clicking the icon while the panel is open first takes the panel's focus away,
                    // which closes it; that click must not open it again straight away.
                    NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU => {
                        with(|a| match a.win {
                            Win::Open => flyout::hide(a),
                            Win::Hidden { since } | Win::Closing { since } => {
                                if since.elapsed() > Duration::from_millis(300) {
                                    a.ui.keyboard = event == NIN_KEYSELECT;
                                    flyout::show(a);
                                }
                            }
                        });
                    }
                    NIN_BALLOONUSERCLICK => {
                        with(flyout::show);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_SHOW_PANEL => {
                with(flyout::show);
                LRESULT(0)
            }
            WM_DONE => {
                loop {
                    let next = DONE.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
                    match next {
                        Some(Done::Switched(done)) => with(|a| on_switched(a, done)),
                        Some(Done::Update(done)) => with(|a| updating::on_done(a, done)),
                        Some(Done::Deceive(done)) => with(|a| on_deceive_checked(a, done)),
                        Some(Done::Ranks(done)) => with(|a| on_ranks(a, done)),
                        None => break,
                    };
                }
                LRESULT(0)
            }
            WM_QUIT_APP => {
                with(quit);
                LRESULT(0)
            }
            WM_PICK_DECEIVE => {
                let current = with(|a| {
                    // Only the app's own toggle asks; other programs can post this message too.
                    if a.picking || !std::mem::take(&mut a.pick_asked) {
                        return None;
                    }
                    a.picking = true;
                    a.ui.deceive_choosing = true;
                    flyout::hide(a);
                    Some(a.ui.deceive_path.clone())
                });
                if let Some(Some(current)) = current {
                    let chosen = pick::deceive(current.as_deref().map(Path::new));
                    with(|a| chose_deceive(a, chosen));
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == tray::T_PROMOTE && with(tray::try_promote).unwrap_or(true) {
                    let _ = KillTimer(Some(hwnd), tray::T_PROMOTE);
                }
                updating::on_timer(hwnd, wparam.0);
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                with(|a| {
                    theme::apply(a);
                    flyout::refresh(a);
                });
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            // Only Quit ends the app. This hidden window can be the foreground window, so Alt+F4
            // there (or another program asking windows to close) would otherwise quit without a word.
            WM_CLOSE => LRESULT(0),
            // Sign-out, shutdown, or an installer's Restart Manager closing apps: leave cleanly.
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    with(quit);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => {
                let created = with(|a| a.taskbar_created).unwrap_or(0);
                if created != 0 && msg == created {
                    // Explorer restarted: put the icon back.
                    with(tray::add);
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
    }
}

extern "system" fn plain_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

extern "system" fn panel_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                // Glass draws the text boxes itself, from pictures of them.
                if let Some(Some(fields)) = with(|a| a.pane.is_some().then_some(a.fields)) {
                    let shots = form::shots(hwnd, fields);
                    with(|a| a.field_shots = shots);
                }
                // The window takes its size for this frame first, then is drawn.
                if with(flyout::before_paint).is_none() || with(flyout::paint).is_none() {
                    let _ = ValidateRect(Some(hwnd), None);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            // Alt+F4 closes the flyout like Escape. Destroying the window would leave the tray icon
            // with nothing to open until the app restarts.
            WM_CLOSE => {
                with(flyout::hide);
                LRESULT(0)
            }
            // Clicking elsewhere closes the flyout, like Windows' own; an open form keeps its text.
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    with(flyout::hide);
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT => match with(|a| (a.field_colours.text, a.field_colours.back, a.field_colours.brush)) {
                Some((text, back, brush)) => {
                    let (back, brush) = form::plate().unwrap_or((back, brush));
                    let dc = HDC(wparam.0 as *mut _);
                    SetTextColor(dc, text);
                    SetBkColor(dc, back);
                    LRESULT(brush.0 as isize)
                }
                None => DefWindowProcW(hwnd, msg, wparam, lparam),
            },
            WM_COMMAND => {
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let id = wparam.0 & 0xFFFF;
                if (form::FIELD_ID..form::FIELD_ID + 3).contains(&id) && code == form::EN_SETFOCUS {
                    with(|a| {
                        a.ui.focus = Some(Act::Field(id - form::FIELD_ID));
                        flyout::redraw(a.panel);
                    });
                } else if code == form::EN_CHANGE {
                    with(form::typed);
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == form::CARET_TIMER => {
                let _ = KillTimer(Some(hwnd), form::CARET_TIMER);
                with(|a| {
                    if a.pane.is_some() {
                        flyout::invalidate(hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = flyout::dip_point(hwnd, lparam);
                with(|a| {
                    if !flyout::open(a) {
                        return;
                    }
                    if !a.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        a.tracking_leave = true;
                    }
                    // Dragging an account: the row follows the pointer.
                    let at = y + a.ui.scroll;
                    if let Some(d) = a.ui.drag.as_mut() {
                        d.y = at;
                        flyout::invalidate(hwnd);
                        return;
                    }
                    // The handle held and moved starts a drag.
                    if let Some(Act::Grip(i)) = a.ui.pressed {
                        let slot = a.ui.slot_of(i).unwrap_or(0);
                        let movable = a.ui.view == View::Main && a.ui.busy.is_none() && a.ui.shown().len() > 1;
                        if movable && (at - a.ui.press_y).abs() >= DRAG_START {
                            let top = panel::ROWS_TOP + slot as f32 * a.ui.row_pitch();
                            a.ui.drag = Some(panel::Drag { from: i, y: at, grab: a.ui.press_y - top });
                            a.ui.hover = None;
                            // The window has the mouse, so Windows won't ask for the cursor again.
                            show_grab_cursor(a, hwnd);
                            flyout::invalidate(hwnd);
                            return;
                        }
                    }
                    let h = a.ui.hit(x, y);
                    if h != a.ui.hover {
                        a.ui.hover = h;
                        flyout::invalidate(hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with(|a| {
                    a.tracking_leave = false;
                    if a.ui.hover.take().is_some() {
                        flyout::invalidate(hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if HWND(wparam.0 as *mut _) != hwnd {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let (hover, dragging) = with(|a| (a.ui.hover, a.ui.drag.is_some())).unwrap_or((None, false));
                if dragging && with(|a| show_grab_cursor(a, hwnd)).is_some() {
                    return LRESULT(1);
                }
                let cursor = match hover {
                    Some(Act::Grip(_)) => IDC_SIZENS,
                    Some(Act::Field(_)) => IDC_IBEAM,
                    Some(_) => IDC_HAND,
                    None => IDC_ARROW,
                };
                SetCursor(LoadCursorW(None, cursor).ok());
                LRESULT(1)
            }
            // A control acts when the button is released over the one it went down on, as Windows'
            // own buttons do; dragging off it cancels.
            WM_LBUTTONDOWN => {
                let (x, y) = flyout::dip_point(hwnd, lparam);
                with(|a| {
                    if !flyout::open(a) {
                        return;
                    }
                    if a.clicked_away.is_some_and(|(t, at)| second_half(t, at, screen_point(hwnd, lparam))) {
                        return;
                    }
                    if let Some(h) = a.ui.hit(x, y) {
                        a.ui.pressed = Some(h);
                        a.ui.press_y = y + a.ui.scroll;
                        a.fx(Fx::Capture(hwnd));
                        flyout::invalidate(hwnd);
                    } else if a.ui.menu.take().is_some() {
                        // A click outside an open menu only closes it.
                        a.clicked_away = Some((Instant::now(), screen_point(hwnd, lparam)));
                        flyout::refresh(a);
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = flyout::dip_point(hwnd, lparam);
                with(|a| {
                    let pressed = a.ui.pressed.take();
                    if pressed.is_some() {
                        a.fx(Fx::ReleaseCapture);
                    }
                    if !flyout::open(a) {
                        a.ui.drag = None;
                        return;
                    }
                    // A dragged account is put down where it is; nothing is clicked.
                    let landing = a.ui.drag_target().zip(a.ui.drag_top());
                    if let Some(d) = a.ui.drag.take() {
                        if let Some((to, top)) = landing {
                            move_account(a, d.from, to, Some(top));
                        }
                        // The hand opens: the pointer becomes what it points at again.
                        a.ui.hover = a.ui.hit(x, y);
                        let _ =
                            PostMessageW(Some(hwnd), WM_SETCURSOR, WPARAM(hwnd.0 as usize), LPARAM(HTCLIENT as isize));
                        return;
                    }
                    let hit = a.ui.hit(x, y);
                    match (pressed, hit) {
                        (Some(p), Some(h)) if p == h => {
                            a.ui.focus = Some(h);
                            a.ui.keyboard = false;
                            let under = |a: &App| {
                                let armed = a.ui.form().is_some_and(|f| f.remove_armed);
                                (a.ui.view.page(), a.ui.menu, armed, a.ui.busy.is_some())
                            };
                            let before = under(a);
                            // Taken first: what it changes can move the window.
                            let at = screen_point(hwnd, lparam);
                            act(a, h);
                            if under(a) != before {
                                a.clicked_away = Some((Instant::now(), at));
                            }
                            if flyout::open(a) {
                                flyout::redraw(a.panel);
                            }
                        }
                        _ => flyout::invalidate(hwnd),
                    }
                });
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                with(|a| {
                    // Losing the mouse mid-drag puts the row back where it was.
                    let dragged = a.ui.drag.take().is_some();
                    if a.ui.pressed.take().is_some() || dragged {
                        flyout::invalidate(hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                with(|a| {
                    if !flyout::open(a) {
                        return;
                    }
                    if a.ui.menu.take().is_some() {
                        flyout::refresh(a);
                    }
                    a.ui.scroll_by(-delta as f32 / 120.0 * 48.0);
                    form::place_fields(a);
                    flyout::invalidate(hwnd);
                });
                LRESULT(0)
            }
            WM_GETOBJECT if lparam.0 as i32 == OBJID_CLIENT.0 => accessibility::object_result(hwnd, wparam),
            WM_ACCESS_NOTIFY => {
                accessibility::publish(hwnd);
                LRESULT(0)
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                let _ = PostMessageW(Some(hwnd), WM_ACCESS_NOTIFY, WPARAM(0), LPARAM(0));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            accessibility::WM_ACCESS_ACTION | accessibility::WM_ACCESS_FOCUS => {
                with(|a| {
                    if !flyout::open(a) {
                        return;
                    }
                    let found = a.ui.controls.iter().find(|c| c.enabled && c.action.child_id() as usize == wparam.0);
                    if let Some(action) = found.map(|c| c.action) {
                        a.ui.keyboard = true;
                        a.ui.focus = Some(action);
                        a.ui.reveal_focus();
                        form::sync_focus(a);
                        if msg == accessibility::WM_ACCESS_ACTION {
                            act(a, action);
                        }
                        flyout::redraw(hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let shift = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
                let repeated = lparam.0 & (1 << 30) != 0;
                with(|a| {
                    if flyout::open(a) {
                        panel_key(a, wparam.0 as u16, shift, repeated);
                    }
                });
                LRESULT(0)
            }
            // Alt+Up and Alt+Down move the focused account, as dragging it does.
            WM_SYSKEYDOWN if wparam.0 == usize::from(VK_UP.0) || wparam.0 == usize::from(VK_DOWN.0) => {
                let up = wparam.0 == usize::from(VK_UP.0);
                with(|a| {
                    // Like dragging, not while a switch runs.
                    let blocked = a.ui.drag.is_some() || a.ui.busy.is_some() || a.ui.menu.is_some();
                    if !flyout::open(a) || a.ui.view != View::Main || blocked {
                        return;
                    }
                    // It trades places with the next account shown (others may be hidden between).
                    if let Some(Act::Switch(i) | Act::Edit(i) | Act::Grip(i)) = a.ui.focus {
                        let shown = a.ui.shown();
                        let slot = shown.iter().position(|&s| s == i);
                        let to = slot.and_then(|n| if up { n.checked_sub(1) } else { Some(n + 1) });
                        if let Some(&to) = to.and_then(|n| shown.get(n)) {
                            move_account(a, i, to, None);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_DPICHANGED => {
                with(|a| a.rt = None);
                let r = &*(lparam.0 as *const RECT);
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                with(flyout::refresh);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Keys on the drawn controls: Escape goes back (or closes), Tab and the arrows move focus,
/// Enter and Space press.
fn panel_key(app: &mut App, key: u16, shift: bool, repeated: bool) {
    match key {
        // Escape closes an open menu first.
        k if k == VK_ESCAPE.0 && app.ui.menu.is_some() => {
            if let Some(m) = app.ui.menu.take() {
                if app.ui.keyboard {
                    app.ui.focus = Some(m.opener());
                }
            }
            flyout::refresh(app);
        }
        k if k == VK_ESCAPE.0 => match app.ui.view {
            View::Main => {
                flyout::hide(app);
                return;
            }
            _ => act(app, Act::Back),
        },
        k if k == VK_TAB.0 || [VK_LEFT.0, VK_UP.0, VK_RIGHT.0, VK_DOWN.0].contains(&k) => {
            app.ui.move_focus(k == VK_LEFT.0 || k == VK_UP.0 || (k == VK_TAB.0 && shift));
            form::sync_focus(app);
        }
        k if k == VK_HOME.0 || k == VK_END.0 => {
            app.ui.focus = None;
            app.ui.move_focus(k == VK_END.0);
            form::sync_focus(app);
        }
        k if k == VK_NEXT.0 || k == VK_PRIOR.0 => {
            let step = app.ui.viewport * 0.85;
            app.ui.scroll_by(if k == VK_NEXT.0 { step } else { -step });
            form::place_fields(app);
        }
        k if k == VK_RETURN.0 || k == VK_SPACE.0 => {
            if !repeated {
                app.ui.keyboard = true;
                if let Some(action) = app.ui.focus {
                    act(app, action);
                } else {
                    app.ui.move_focus(false);
                }
            }
        }
        _ => return,
    }
    if flyout::open(app) {
        flyout::redraw(app.panel);
    }
}

/// Keys the text boxes must not handle themselves. True when the message was used.
fn pre_translate(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN && msg.message != WM_CHAR {
        return false;
    }
    with(|a| {
        let Some(i) = form::field_index(a, msg.hwnd) else { return false };
        if msg.message == WM_CHAR {
            return match msg.wParam.0 as u32 {
                // Ctrl+Backspace arrives as U+007F, which the box would insert as-is.
                0x7F => {
                    form::delete_word(a, i);
                    true
                }
                // Tab, Enter and Escape are handled on key down; as characters they only beep.
                0x09 | 0x0D | 0x1B => true,
                // Ctrl+A arrives as U+0001.
                0x01 if unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0 => {
                    form::select_all(a, i);
                    true
                }
                _ => false,
            };
        }
        let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
        form::key(a, i, msg.wParam.0 as u16, shift)
    })
    .unwrap_or(false)
}

// ---- Starting -------------------------------------------------------------------------------

fn message_box(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("AccountSwitcher"), MB_OK | MB_ICONWARNING);
    }
}

/// The running copy's main window, found by class and this profile's title.
fn running_copy() -> Option<HWND> {
    unsafe { FindWindowW(MAIN_CLASS, &HSTRING::from(profile::instance_name())) }.ok()
}

/// Asks the running copy at `exe` (if that is what runs) to quit, and waits for it to go.
fn stop_running_copy(exe: &Path) {
    let Some(h) = running_copy() else { return };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let Some(copy) = procs::by_pid(pid) else { return };
    if copy.image.as_ref().is_some_and(|i| i.as_os_str().eq_ignore_ascii_case(exe.as_os_str())) {
        unsafe {
            let _ = PostMessageW(Some(h), WM_QUIT_APP, WPARAM(0), LPARAM(0));
        }
        copy.wait(Duration::from_secs(10));
    }
}

/// A copy started from anywhere but the install folder installs itself there and starts that
/// copy instead. True when this process should now exit.
fn install_self() -> bool {
    let Some(target) = install::exe() else { return false };
    // Never replace a newer installed copy with this one.
    let newer = target.exists() && update::file_version(&target).is_some_and(|v| v > update::Version::current());
    if !newer {
        stop_running_copy(&target);
        if let Err(e) = install::place_self() {
            message_box(&format!("{e} It will run from where it is for now."));
            return false;
        }
    }
    let me = unsafe { GetCurrentProcessId() }.to_string();
    std::process::Command::new(&target).args(["--updated", &me, "--open"]).spawn().is_ok()
}

fn main() {
    // DLLs loaded while running come from System32 only (the linker flag in build.rs covers the
    // ones loaded at start).
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    #[cfg(debug_assertions)]
    {
        if let Some(i) = args.iter().position(|a| a == "--shots") {
            shots::run(args.get(i + 1).map(String::as_str).unwrap_or("shots"));
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--film") {
            film::run(args.get(i + 1).map(String::as_str).unwrap_or("film"));
            return;
        }
    }
    // After an update or an install, the copy that started this one is still on its way out.
    if let Some(pid) = args.iter().position(|a| a == "--updated").and_then(|i| args.get(i + 1)?.parse().ok()) {
        install::wait_for_exit(pid, Duration::from_secs(10));
    }
    let installed = install::enabled() && install::is_installed();
    if install::enabled() && !installed && !flag("--portable") && install_self() {
        return;
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // One copy only: a second launch opens the running copy's panel.
        let _mutex = CreateMutexW(None, true, &HSTRING::from(profile::instance_name()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(h) = running_copy() {
                let _ = PostMessageW(Some(h), WM_SHOW_PANEL, WPARAM(0), LPARAM(0));
            }
            return;
        }
        // Only the one copy that stays: beside a running copy's files, it would wait for them, and could
        // take away an update being put in place.
        if installed {
            install::clean_up();
        }
        let inst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        // The app icon (resource 1) on both window classes, so Task Manager and anything else that
        // asks a running window for its icon gets the current one rather than the shell's cached
        // copy of the file's icon.
        let app_icon = |metric| {
            let size = GetSystemMetrics(metric);
            LoadImageW(Some(inst), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_SHARED)
                .map(|h| HICON(h.0))
                .unwrap_or_default()
        };
        let (icon, icon_sm) = (app_icon(SM_CXICON), app_icon(SM_CXSMICON));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_proc),
            hInstance: inst,
            lpszClassName: MAIN_CLASS,
            hIcon: icon,
            hIconSm: icon_sm,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let pc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(panel_proc),
            hInstance: inst,
            lpszClassName: PANEL_CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            hIconSm: icon_sm,
            ..Default::default()
        };
        RegisterClassExW(&pc);
        let title = HSTRING::from(profile::instance_name());
        let Ok(main) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MAIN_CLASS,
            &title,
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst),
            None,
        ) else {
            return;
        };
        // Made layered only while shown, for its fade (Fx::Layered).
        let style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_CONTROLPARENT;
        let Ok(panel) = CreateWindowExW(
            style,
            PANEL_CLASS,
            w!("AccountSwitcher"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            panel::WIDTH as i32,
            600,
            None,
            None,
            Some(inst),
            None,
        ) else {
            return;
        };
        let sc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(plain_proc),
            hInstance: inst,
            lpszClassName: SHADOW_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&sc);
        // Clicks go through it, and it never takes the keyboard.
        let style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        let shadow =
            CreateWindowExW(style, SHADOW_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)
                .unwrap_or_default();
        let Ok(gfx) = Gfx::new() else { return };
        let mut ui = Ui::new();
        theme::load_choices(&mut ui);
        let (light, accent) = theme::read_system();
        ui.system_accent = accent;
        if updating::offered() {
            ui.updates = Updates::Idle;
        }
        let theme = theme::theme_for(&ui, light);
        theme::apply_dwm(panel, &theme, false);
        let mut freq = 0i64;
        let _ = QueryPerformanceFrequency(&mut freq);
        ui.motion.freq = freq;
        let fields = form::create_fields(panel, inst);
        let app = App {
            main,
            panel,
            gfx,
            rt: None,
            field_colours: theme::FieldColours::new(&theme),
            theme,
            taskbar_light: light,
            ui,
            store: Store::default(),
            anchor: POINT::default(),
            accessible: accessibility::Announcements::default(),
            icon: None,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            win: Win::Hidden { since: Instant::now() - Duration::from_secs(1) },
            tracking_leave: false,
            promote_tries: 0,
            fields,
            field_font: None,
            pending_error: None,
            updating: false,
            update_asked: false,
            updated_to: None,
            restart_asked: false,
            switch: None,
            reading_ranks: 0,
            ranks_read_at: None,
            picking: false,
            pick_asked: false,
            pick_from_settings: false,
            grab_cursor: None,
            target: RECT::default(),
            target_scale: 1.0,
            column: RECT::default(),
            at: Default::default(),
            remaking: false,
            pane: None,
            shadow,
            field_shots: Vec::new(),
            typed_at: Instant::now(),
            grow_up: true,
            alpha: 1.0,
            page_was_moving: false,
            clicked_away: None,
            paced: false,
            effects: Vec::new(),
        };
        APP.with(|c| *c.borrow_mut() = Some(app));
        with(tray::add);
        tray::first_run_setup(main);
        if install::is_installed() {
            install::add_to_start_menu();
        }
        if updating::offered() {
            updating::schedule(main);
        }
        if flag("--open") {
            with(flyout::show);
        }
        #[cfg(debug_assertions)]
        {
            if flag("--add") {
                with(|a| {
                    flyout::show(a);
                    form::open(a, None);
                });
            }
            if flag("--settings") {
                with(|a| {
                    flyout::show(a);
                    act(a, Act::Settings);
                });
            }
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if pre_translate(&msg) {
                with(form::typed);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            // Keys and the mouse move a text box's caret and selection, which it doesn't report.
            if (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message)
                || (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg.message)
            {
                with(|a| {
                    if form::field_index(a, msg.hwnd).is_some() && (msg.message != WM_MOUSEMOVE || msg.wParam.0 != 0) {
                        form::typed(a);
                    }
                });
            }
        }
        // Tear down while Direct2D and COM are still loaded; left to the end of the process, the
        // app state would be released after them, and the process would end with an error.
        let _ = DestroyWindow(shadow);
        let _ = DestroyWindow(panel);
        drop(APP.with(|c| c.borrow_mut().take()));
        CoUninitialize();
    }
}
