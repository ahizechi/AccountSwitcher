//! Self-updates of the installed copy: a background check every 10 minutes installs only a
//! release made mandatory, a click on the version in Settings installs any newer one, and the app
//! restarts into what was installed once nobody is using it.

use accountswitcher::{install, profile, update};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::panel::{Updates, View};
use crate::{deliver, flyout, quit, with, App, Done, Win};

/// Looks for a new release (main window timer).
const T_UPDATE: usize = 5;
/// An update is in place: restarts into it once the app is free (main window timer).
const T_RESTART: usize = 6;
/// How often a waiting restart looks again whether the app is free (milliseconds).
const RESTART_POLL: u32 = 2000;

/// What an update check found.
pub enum Found {
    /// Nothing newer.
    Nothing,
    /// A newer release this copy isn't required to install; only asking installs it.
    Optional,
    /// A release now in place on disk.
    Installed(update::Version),
}

/// Whether this copy updates itself: the installed copy of a release build.
pub fn offered() -> bool {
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

/// Looks for a newer release on a worker thread and, when this copy should take it, downloads,
/// verifies and swaps it in. `asked`: the user clicked the version in Settings, which installs any
/// newer release and shows how it went. Otherwise (the regular background check) only a release
/// whose signed list sets a minimum version above this one is installed: nobody is moved to a new
/// version until the maintainer makes it mandatory.
pub fn start(app: &mut App, asked: bool) {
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
    let main = app.main.0 as usize;
    std::thread::spawn(move || {
        let result = (|| {
            let Some(latest) = update::latest_version()?.filter(|v| *v > after) else { return Ok(Found::Nothing) };
            let bytes = if asked {
                update::download_release(latest)?
            } else {
                // The executable is downloaded only once the signed list says this copy must update.
                let sums = update::signed_sums(latest)?;
                if !update::signed_minimum(&sums).is_some_and(|m| after < m) {
                    return Ok(Found::Optional);
                }
                update::download(latest, &sums)?
            };
            update::replace(&exe, &bytes, latest)?;
            Ok(Found::Installed(latest))
        })();
        deliver(main, Done::Update(result));
    });
}

pub fn on_done(app: &mut App, result: Result<Found, String>) {
    app.updating = false;
    let asked = std::mem::take(&mut app.update_asked);
    match result {
        Ok(found) => {
            match found {
                Found::Installed(v) => app.updated_to = Some(v),
                // The click came while a background check was running: check again, as asked.
                Found::Optional if asked => return start(app, true),
                Found::Optional | Found::Nothing => {}
            }
            if app.updated_to.is_some() {
                app.restart_asked |= asked;
                // Settings says so while the restart waits for work to end, not "Checking…".
                app.ui.updates = Updates::Ready;
                return restart_when_free(app);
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

/// Restarting now would cut nothing short: no switch or look for ranks is running and no Open
/// dialog for Deceive is up. An update the user didn't ask for also waits until nobody is using
/// the app: the panel is closed and no account form is half filled in (its text survives the
/// panel closing).
fn free(app: &App) -> bool {
    let working = app.ui.busy.is_some() || app.reading_ranks > 0 || app.picking;
    let in_use = !matches!(app.win, Win::Hidden { .. }) || matches!(app.ui.view, View::Form(_));
    !working && (app.restart_asked || !in_use)
}

/// Restarts into the update now if the app is free, otherwise once it is (back into the panel
/// when the user asked for the update).
fn restart_when_free(app: &mut App) {
    if free(app) {
        restart(app, app.restart_asked);
    } else {
        unsafe { SetTimer(Some(app.main), T_RESTART, RESTART_POLL, None) };
        flyout::refresh(app);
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
            app.restart_asked = false;
            app.ui.updates = Updates::Idle;
            // Closed, or on a page without room for it, the panel shows it when it next opens.
            let error = Some("AccountSwitcher was updated. Quit and start it again to finish.".into());
            if flyout::open(app) && matches!(app.ui.view, View::Main | View::Settings) {
                app.ui.error = error;
            } else {
                app.pending_error = error;
            }
            flyout::refresh(app);
        }
    }
}

/// Starts the background checks; the first waits a little, so starting with Windows isn't slowed
/// by it.
pub fn schedule(main: HWND) {
    let first = if profile::name().is_some() { 1000 } else { 30_000 };
    unsafe { SetTimer(Some(main), T_UPDATE, first, None) };
}

/// Handles the main window's update timers.
pub fn on_timer(hwnd: HWND, id: usize) {
    if id == T_UPDATE {
        unsafe { SetTimer(Some(hwnd), T_UPDATE, check_every(), None) };
        with(|a| start(a, false));
    }
    if id == T_RESTART {
        let waiting = with(|a| {
            if a.updated_to.is_some() && free(a) {
                restart(a, a.restart_asked);
            }
            a.updated_to.is_some()
        });
        if waiting != Some(true) {
            unsafe {
                let _ = KillTimer(Some(hwnd), T_RESTART);
            }
        }
    }
}
