//! Tray icon and flyout panel. Clicking an account closes any running Riot game and the Riot
//! Client, starts the client and signs in; anything after the sign-in button (CAPTCHA, 2FA) is
//! left to the user.
//!
//! This file holds the app state, what each control does and the window procedures. The tray
//! icon, the flyout window, the add/edit form and the colours have modules of their own.
//!
//! Handlers change the app state and queue what Windows must do (`Fx`); the queue runs once the
//! state is released. Windows often answers those calls by sending more messages straight back
//! (focus changes, text box colours, activation), and those then find the state free.

#![windows_subsystem = "windows"]

mod accessibility;
mod flyout;
mod form;
mod gfx;
mod panel;
mod pick;
#[cfg(debug_assertions)]
mod shots;
mod theme;
mod tray;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use accountswitcher::creds::Store;
use accountswitcher::{accounts, deceive, install, prefs, profile, riot, switch, update};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{SetBkColor, SetTextColor, ValidateRect, HDC, HFONT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Performance::QueryPerformanceFrequency;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::Shell::{NIN_BALLOONUSERCLICK, NIN_SELECT};
use windows::Win32::UI::WindowsAndMessaging::*;

use gfx::{Gfx, Theme};
use panel::{Act, Ui, Updates, View, ACCENTS, APPEARANCES};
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
/// Looks for a new release (main window timer).
const T_UPDATE: usize = 5;
/// An update is in place: restarts into it once nobody is using the app (main window timer).
const T_RESTART: usize = 6;

/// Result of a switch, sent from the worker thread to the window.
struct Switched {
    nickname: String,
    result: Result<(), String>,
}

/// What a worker thread finished.
enum Done {
    Switched(Switched),
    Update(Result<Found, String>),
    /// A chosen Deceive was checked and copied, or why not.
    Deceive(Result<deceive::Chosen, String>),
}

/// What an update check found.
enum Found {
    /// Nothing newer (or only a release already seen and not required).
    Nothing,
    /// A newer release this copy isn't required to install; only asking installs it.
    Optional(update::Version),
    /// A release now in place on disk.
    Installed(update::Version),
}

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
    /// A failed switch, shown when the panel next opens.
    pending_error: Option<String>,
    /// An update check or install is running on its worker thread.
    updating: bool,
    /// The user asked for the running check (Settings shows how it went).
    update_asked: bool,
    /// The version swapped in on disk, waiting to restart into.
    updated_to: Option<update::Version>,
    /// The Open dialog for choosing Deceive is up.
    picking: bool,
    /// The app itself asked for that dialog and it hasn't opened yet.
    pick_asked: bool,
    /// It was asked for from Settings, which opens again after it (else the account list).
    pick_from_settings: bool,
    /// The latest release, once a background check has found this copy isn't required to install
    /// it; later background checks then skip reading it again.
    not_required: Option<update::Version>,
    // The window's own motion (flyout.rs).
    /// Where the window is heading: the content's full size beside the tray icon.
    target: RECT,
    target_scale: f32,
    /// The window grows and shrinks upwards (taskbar below), keeping its bottom edge still.
    grow_up: bool,
    alpha: f32,
    last_frame: Option<(i32, i32, i32, i32, u8)>,
    page_was_moving: bool,
    /// The last paint waited for the screen to refresh and asked for the next frame.
    paced: bool,
    effects: Vec<Fx>,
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
            let r = switch::run(&Store::default(), &nickname, launch.as_deref(), deceive.as_ref());
            CoUninitialize();
            r
        };
        deliver(main, Done::Switched(Switched { nickname, result }));
    });
}

/// The Open dialog closed. A program chosen is checked with GitHub and copied on a worker thread
/// while the panel says so; the view it was asked from opens again either way.
fn chose_deceive(app: &mut App, chosen: Option<PathBuf>) {
    // Quit while the dialog was up: nothing is left to show it in.
    if !unsafe { IsWindow(Some(app.panel)) }.as_bool() {
        app.picking = false;
        return;
    }
    flyout::show(app);
    if app.pick_from_settings {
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
        let order = accounts::order_text(app.ui.accounts.iter().map(|a| a.nickname.as_str()));
        prefs::set_string(prefs::ACCOUNT_ORDER, &order);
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
    app.ui.busy = None;
    match done.result {
        Ok(()) => {
            prefs::set_string(prefs::LAST_ACCOUNT, &done.nickname);
            app.ui.last = Some(done.nickname);
        }
        Err(e) => {
            tray::balloon(app, &format!("Couldn't sign in to {}", done.nickname), &e, true);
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

/// Goes back to the account list from Settings or the confirm view.
fn back_to_main(app: &mut App) {
    app.ui.view = View::Main;
    app.ui.error = None;
    app.ui.scroll = 0.0;
    app.ui.focus = app.ui.keyboard.then_some(Act::Settings);
    flyout::refresh(app);
}

/// Quit: clears the password box, removes the tray icon and ends the app.
fn quit(app: &mut App) {
    form::clear_fields(app);
    tray::remove(app);
    app.fx(Fx::Destroy(app.main));
}

/// Whether this copy updates itself: the installed copy of a release build.
fn updates_offered() -> bool {
    install::enabled() && install::is_installed()
}

/// How often the installed copy looks for a new release (milliseconds). Test profiles look every
/// second.
fn check_every() -> u32 {
    if profile::name().is_some() {
        1000
    } else {
        update::CHECK_EVERY.as_millis() as u32
    }
}
const RESTART_POLL: u32 = 2000;
/// How far (in DIPs) a held handle must move before its account row is dragged.
const DRAG_START: f32 = 3.0;

/// Looks for a newer release on a worker thread and, when this copy should take it, downloads,
/// verifies and swaps it in. `asked`: the user clicked the version in Settings, which installs any
/// newer release and shows how it went. Otherwise (the regular background check) only a release
/// whose signed list sets a minimum version above this one is installed: nobody is moved to a new
/// version until the maintainer makes it mandatory.
fn start_update(app: &mut App, asked: bool) {
    if app.ui.updates == Updates::Off {
        return;
    }
    if asked {
        app.update_asked = true;
        app.ui.updates = Updates::Checking;
        app.ui.error = None;
        flyout::refresh(app);
    }
    let Some(exe) = install::exe() else { return };
    if app.updating {
        return;
    }
    app.updating = true;
    let after = app.updated_to.unwrap_or_else(update::Version::current);
    let skip = if asked { None } else { app.not_required };
    let main = app.main.0 as usize;
    std::thread::spawn(move || {
        let result = (|| {
            // github.com says which release is latest; the API is read only for one not seen yet.
            if !update::latest_version()?.is_some_and(|v| v > after && Some(v) != skip) {
                return Ok(Found::Nothing);
            }
            let Some(release) = update::check(after)? else { return Ok(Found::Nothing) };
            let sums = update::signed_sums(&release)?;
            if !asked && !update::signed_minimum(&sums).is_some_and(|m| after < m) {
                return Ok(Found::Optional(release.version));
            }
            let bytes = update::download(&release, &sums)?;
            update::replace(&exe, &bytes, release.version)?;
            Ok(Found::Installed(release.version))
        })();
        deliver(main, Done::Update(result));
    });
}

fn on_update(app: &mut App, result: Result<Found, String>) {
    app.updating = false;
    let asked = std::mem::take(&mut app.update_asked);
    match result {
        Ok(found) => {
            match found {
                Found::Installed(v) => app.updated_to = Some(v),
                // The click came while a background check was running: check again, as asked.
                Found::Optional(_) if asked => return start_update(app, true),
                Found::Optional(v) => app.not_required = Some(v),
                Found::Nothing => {}
            }
            if app.updated_to.is_some() {
                // Asked for: restart now, back into Settings' panel. Otherwise once nobody is using it.
                return if asked { restart(app, true) } else { restart_when_idle(app) };
            }
            if asked {
                app.ui.updates = Updates::UpToDate;
            }
        }
        // A failed background check (offline, GitHub busy) is simply tried again next time.
        Err(e) => {
            if asked {
                app.ui.updates = Updates::Idle;
                if flyout::open(app) && app.ui.view == View::Settings {
                    app.ui.error = Some(e);
                }
            }
        }
    }
    flyout::refresh(app);
}

/// Nobody is using the app: the panel is closed, no switch is running and no account form is
/// half filled in (its text survives the panel closing).
fn idle(app: &App) -> bool {
    matches!(app.win, Win::Hidden { .. }) && app.ui.busy.is_none() && !matches!(app.ui.view, View::Form(_))
}

fn restart_when_idle(app: &mut App) {
    if idle(app) {
        restart(app, false);
    } else {
        unsafe { SetTimer(Some(app.main), T_RESTART, RESTART_POLL, None) };
    }
}

/// Starts the updated copy (showing its panel when `open`) and quits this one.
fn restart(app: &mut App, open: bool) {
    let Some(exe) = install::exe() else { return };
    let me = unsafe { GetCurrentProcessId() }.to_string();
    let mut args = vec!["--updated", me.as_str()];
    if open {
        args.push("--open");
    }
    match std::process::Command::new(&exe).args(&args).spawn() {
        Ok(_) => quit(app),
        Err(_) => {
            app.updated_to = None;
            app.ui.updates = Updates::Idle;
            app.ui.error = Some("AccountSwitcher was updated. Quit and start it again to finish.".into());
            flyout::refresh(app);
        }
    }
}

fn act(app: &mut App, a: Act) {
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
                    app.ui.view = View::Confirm { nickname: name, games, count };
                    app.ui.error = None;
                    app.ui.focus = app.ui.keyboard.then_some(Act::Confirm);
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
            if let Some(name) = app.ui.accounts.get(i).map(|a| a.nickname.clone()) {
                form::open(app, Some(name));
            }
        }
        Act::Launch(i) => {
            let id = i.checked_sub(1).and_then(|g| riot::LAUNCH_TARGETS.get(g)).map(|g| g.2.to_string());
            prefs::set_string(prefs::LAUNCH, id.as_deref().unwrap_or(""));
            app.ui.launch = id;
            flyout::refresh(app);
        }
        Act::Settings => {
            app.ui.view = View::Settings;
            app.ui.error = None;
            app.ui.scroll = 0.0;
            app.ui.focus = app.ui.keyboard.then_some(Act::Back);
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
        Act::Save => form::save(app),
        Act::Remove => form::remove(app),
        Act::Field(_) => {
            app.ui.focus = Some(a);
            form::sync_focus(app);
        }
        Act::CheckUpdates => start_update(app, true),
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
                        Some(Done::Update(done)) => with(|a| on_update(a, done)),
                        Some(Done::Deceive(done)) => with(|a| on_deceive_checked(a, done)),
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
                if wparam.0 == T_UPDATE {
                    SetTimer(Some(hwnd), T_UPDATE, check_every(), None);
                    with(|a| start_update(a, false));
                }
                if wparam.0 == T_RESTART {
                    let waiting = with(|a| {
                        if a.updated_to.is_some() && idle(a) {
                            restart(a, false);
                        }
                        a.updated_to.is_some()
                    });
                    if waiting != Some(true) {
                        let _ = KillTimer(Some(hwnd), T_RESTART);
                    }
                }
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

extern "system" fn panel_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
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
                }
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
                        let movable = a.ui.view == View::Main && a.ui.busy.is_none() && a.ui.accounts.len() > 1;
                        if movable && (at - a.ui.press_y).abs() >= DRAG_START {
                            let top = panel::ROWS_TOP + i as f32 * panel::ROW_PITCH;
                            a.ui.drag = Some(panel::Drag { from: i, y: at, grab: a.ui.press_y - top });
                            a.ui.hover = None;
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
                let cursor = match hover {
                    _ if dragging => IDC_SIZENS,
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
                    if let Some(h) = a.ui.hit(x, y) {
                        a.ui.pressed = Some(h);
                        a.ui.press_y = y + a.ui.scroll;
                        a.fx(Fx::Capture(hwnd));
                        flyout::invalidate(hwnd);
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
                        return;
                    }
                    let hit = a.ui.hit(x, y);
                    match (pressed, hit) {
                        (Some(p), Some(h)) if p == h => {
                            a.ui.focus = Some(h);
                            a.ui.keyboard = false;
                            act(a, h);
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
                    if !flyout::open(a) || a.ui.view != View::Main || a.ui.drag.is_some() {
                        return;
                    }
                    if let Some(Act::Switch(i) | Act::Edit(i) | Act::Grip(i)) = a.ui.focus {
                        let to = if up { i.checked_sub(1) } else { Some(i + 1) };
                        if let Some(to) = to.filter(|&to| to < a.ui.accounts.len()) {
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
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let image = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len)
            .map(|_| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
        if image.is_ok_and(|i| i.as_os_str().eq_ignore_ascii_case(exe.as_os_str())) {
            let _ = PostMessageW(Some(h), WM_QUIT_APP, WPARAM(0), LPARAM(0));
            WaitForSingleObject(p, 10_000);
        }
        let _ = CloseHandle(p);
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
    }
    // After an update or an install, the copy that started this one is still on its way out.
    if let Some(pid) = args.iter().position(|a| a == "--updated").and_then(|i| args.get(i + 1)?.parse().ok()) {
        install::wait_for_exit(pid, Duration::from_secs(10));
    }
    if install::enabled() {
        if install::is_installed() {
            install::clean_up();
        } else if !flag("--portable") && install_self() {
            return;
        }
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
        let Ok(gfx) = Gfx::new() else { return };
        let mut ui = Ui::new();
        theme::load_choices(&mut ui);
        let (light, accent) = theme::read_system();
        ui.system_accent = accent;
        if updates_offered() {
            ui.updates = Updates::Idle;
        }
        let theme = theme::theme_for(&ui, light);
        theme::apply_dwm(panel, &theme);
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
            not_required: None,
            picking: false,
            pick_asked: false,
            pick_from_settings: false,
            target: RECT::default(),
            target_scale: 1.0,
            grow_up: true,
            alpha: 1.0,
            last_frame: None,
            page_was_moving: false,
            paced: false,
            effects: Vec::new(),
        };
        APP.with(|c| *c.borrow_mut() = Some(app));
        with(tray::add);
        tray::first_run_setup(main);
        if updates_offered() {
            // The first check waits a little, so starting with Windows isn't slowed by it.
            let first = if profile::name().is_some() { 1000 } else { 30_000 };
            SetTimer(Some(main), T_UPDATE, first, None);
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
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Tear down while Direct2D and COM are still loaded; left to the end of the process, the
        // app state would be released after them, and the process would end with an error.
        let _ = DestroyWindow(panel);
        drop(APP.with(|c| c.borrow_mut().take()));
        CoUninitialize();
    }
}
