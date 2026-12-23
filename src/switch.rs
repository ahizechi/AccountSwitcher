//! One account switch: close any running Riot game and the Riot Client, start the client (told to
//! open a game after sign-in when one is chosen), fill in the sign-in form and press sign in.
//! Runs on a worker thread with COM initialized.
//!
//! With Deceive on, Deceive starts the client instead: it points the client's chat at a proxy of
//! its own, which shows the player as offline. The sign-in form is the same either way.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::creds::Store;
use crate::deceive::{self, Unusable};
use crate::procs::{self, Process};
use crate::signin::{Automation, WaitError};
use crate::{profile, riot};

/// How long the client gets to show its sign-in screen (it may update itself first).
pub const SIGNIN_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a game gets to close normally before it is ended.
pub const GAME_GRACE: Duration = Duration::from_secs(8);
/// How long to keep trying to forget the client's saved session while another program holds its file.
const SESSION_GRACE: Duration = Duration::from_secs(2);

/// A running Riot game and its processes, held open.
pub struct Running {
    pub name: String,
    pub procs: Vec<Process>,
}

/// Riot games running now: processes inside an installed game's folder, plus known game
/// executables wherever they run. Never includes the Riot Client or Vanguard. One pass over one
/// process snapshot. A test profile only sees games in its own records, never the user's.
pub fn running_games() -> Vec<Running> {
    let games = riot::installed_games();
    let anywhere = profile::name().is_none();
    let mut out: Vec<Running> = Vec::new();
    for p in procs::scan(|_| true) {
        let name = match games.iter().find(|g| p.inside(&g.dir)) {
            Some(g) => g.name.as_str(),
            None => match riot::KNOWN_GAME_EXES.iter().find(|(exe, _)| anywhere && p.is(&[exe])) {
                Some((_, name)) => name,
                None => continue,
            },
        };
        match out.iter_mut().find(|r| r.name == name) {
            Some(r) => r.procs.push(p),
            None => out.push(Running { name: name.to_string(), procs: vec![p] }),
        }
    }
    out
}

/// "Valorant", "Valorant and League of Legends", "A, B and C".
pub fn names(games: &[Running]) -> String {
    let n: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
    match n.as_slice() {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Deceive, once the player has chosen its program.
pub struct Deceive {
    /// AccountSwitcher's own copy of the program (see `deceive`).
    pub exe: PathBuf,
    /// The copy's SHA-256, lower-case hex, as checked when it was chosen.
    pub sha256: String,
    /// Start the Riot Client through it. Off, a copy still running is closed all the same.
    pub on: bool,
}

/// Running copies of Deceive under the chosen program's name: Deceive treats any other process
/// with its own name as a running Riot Client and stops at a question about closing it. Counted
/// are the chosen program itself and, when its name starts with "Deceive", copies of it elsewhere;
/// a renamed copy's name could belong to anything, so only its own file counts then.
fn deceive_procs(exe: &Path) -> Vec<Process> {
    let Some(name) = exe.file_name().map(|n| n.to_string_lossy().to_string()) else { return Vec::new() };
    let named = deceive_named(&name);
    let chosen = |p: &Process| p.image.as_deref().is_some_and(|i| i.as_os_str().eq_ignore_ascii_case(exe.as_os_str()));
    procs::scan(|n| n.eq_ignore_ascii_case(&name))
        .into_iter()
        .filter(|p| p.in_this_session() && (named || chosen(p)))
        .collect()
}

/// A program file name that starts with "Deceive", as its downloads are named.
fn deceive_named(name: &str) -> bool {
    name.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("deceive"))
}

/// A Deceive the player started themselves, other than the copies a switch closes (those of the
/// `chosen` program). Switching without Deceive would leave it running, its tray icon saying
/// offline while the player shows online. A test profile only sees copies inside its own folders,
/// as with games. Only this Windows session counts: another account's Deceive changes nothing
/// for this player, and couldn't be closed anyway.
fn other_deceive_running(chosen: Option<&Path>) -> bool {
    let own = profile::name().and_then(|_| profile::riot_data().parent().map(Path::to_path_buf));
    let closed: Vec<u32> = chosen.map(deceive_procs).unwrap_or_default().iter().map(|p| p.pid).collect();
    procs::scan(deceive_named)
        .iter()
        .any(|p| p.in_this_session() && own.as_deref().is_none_or(|dir| p.inside(dir)) && !closed.contains(&p.pid))
}

/// What a stopped switch returns. The app has already put the panel back, so nothing shows it.
pub const STOPPED: &str = "Stopped.";

/// Switches to `nickname`. `launch` is a game's id (`valorant.live`) for the client to open once
/// the account is signed in, or None for the client alone. Once `stop` is set the switch ends at
/// its next step, and nothing is filled in after that.
pub fn run(
    store: &Store,
    nickname: &str,
    launch: Option<&str>,
    deceive: Option<&Deceive>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let stopped = || stop.load(Ordering::SeqCst);
    let go_on = || if stopped() { Err(STOPPED.to_string()) } else { Ok(()) };
    let gone = || "This account is no longer saved.".to_string();
    let username = store.username(nickname).ok_or_else(gone)?;
    let saved_password = || match store.password(nickname) {
        Some(p) if p.is_empty() => {
            Err(format!("\u{201C}{nickname}\u{201D} has no saved password. Edit it to add one."))
        }
        Some(p) => Ok(p),
        None => Err(gone()),
    };
    // Checked before anything is closed, then wiped: it is read again when the form is ready.
    drop(saved_password()?);
    let exe = riot::client_path().ok_or("Couldn't find the Riot Client. Is it installed?")?;
    let dir = riot::client_dir(&exe).ok_or("Couldn't find the Riot Client's folder.")?;
    // Checked before anything is closed, so a missing or changed Deceive leaves the game running.
    // The copy stays held open from here until it has started, so it can't be swapped meanwhile.
    let mut held = None;
    let through = match deceive {
        Some(d) if d.on => {
            held = Some(deceive::verify(&d.exe, &d.sha256).map_err(|e| match e {
                Unusable::Missing => "Couldn't find Deceive. Choose it again in Settings.",
                Unusable::Changed => {
                    "Deceive has changed since you chose it, so it wasn't started. Choose it again in Settings."
                }
            })?);
            let args = riot::deceive_args(launch).ok_or("Deceive can't open the chosen game.")?;
            Some((d.exe.as_path(), args))
        }
        _ => {
            if other_deceive_running(deceive.map(|d| d.exe.as_path())) {
                return Err("Deceive is running, so switching would show you online. Tick Deceive or close it.".into());
            }
            None
        }
    };

    go_on()?;
    let games = running_games();
    let names_of_games = names(&games);
    let game_procs: Vec<Process> = games.into_iter().flat_map(|g| g.procs).collect();
    if !procs::close(&game_procs, GAME_GRACE, stopped) {
        go_on()?;
        return Err(format!("{names_of_games} didn't close, so the account wasn't switched."));
    }
    // The client keeps no unsaved work, and closing its window only hides it in the tray. A Deceive
    // left from an earlier switch would stop a new one at its "close the Riot Client?" question, or
    // attach itself to the new client; it keeps nothing worth saving either. Both end together.
    go_on()?;
    let mut stale = procs::find(riot::CLIENT_EXES, &dir);
    stale.extend(deceive.map(|d| deceive_procs(&d.exe)).unwrap_or_default());
    if !procs::close(&stale, Duration::ZERO, stopped) {
        go_on()?;
        return Err("The Riot Client didn't close, so the account wasn't switched.".into());
    }
    // With "Stay signed in" ticked for the last account, the client would sign straight back in
    // to it and never show the sign-in screen. Now that it's closed, forget that session. Another
    // program (an antivirus scan, say) can hold the file for a moment, so give it a little time.
    let deadline = Instant::now() + SESSION_GRACE;
    loop {
        go_on()?;
        if riot::forget_saved_session().is_ok() {
            break;
        }
        if Instant::now() >= deadline {
            return Err("Couldn't sign the Riot Client out of the last account. Open the Riot Client, sign out, \
                then switch again."
                .into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    go_on()?;
    let starter = match &through {
        Some((deceive, args)) => {
            let mut cmd = Command::new(deceive);
            if let Some(folder) = deceive.parent() {
                cmd.current_dir(folder);
            }
            cmd.args(args);
            let started = cmd.spawn().map_err(|e| format!("Couldn't start Deceive ({e})."));
            drop(held.take());
            Some(started?)
        }
        None => {
            let mut client = Command::new(&exe);
            client.current_dir(&dir);
            if let Some(args) = launch.and_then(riot::launch_args) {
                client.args(args);
            }
            client.spawn().map_err(client_start_error)?;
            None
        }
    };

    let ui = Automation::new()?;
    let windows = || procs::windows_of(&procs::find(riot::CLIENT_UI_EXES, &dir));
    // Deceive shows its own message and ends when it can't start the client; waiting the full two
    // minutes after that would only blame the client.
    let starter = RefCell::new(starter);
    let ended = || starter.borrow_mut().as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None)));
    let form = ui.wait_for_form(windows, ended, stopped, SIGNIN_TIMEOUT).map_err(|e| match e {
        WaitError::Timeout { window: true } => {
            "The Riot Client didn't show its sign-in screen. If it's updating, switch again once it's \
            done. If it signed straight in, sign out, untick \"Stay signed in\" and switch again."
                .to_string()
        }
        WaitError::Timeout { window: false } => "The Riot Client didn't open within 2 minutes.".to_string(),
        WaitError::Gone => "Deceive closed before the Riot Client opened, so the account wasn't switched.".to_string(),
        WaitError::Stopped => STOPPED.to_string(),
    })?;
    let form = ui.settled(form).ok_or("The Riot sign-in screen closed before it could be filled in.")?;
    go_on()?;

    // Never act while a game runs, even if something started one in the meantime.
    let started = running_games();
    if !started.is_empty() {
        return Err(format!("{} is running, so nothing was filled in.", names(&started)));
    }
    let password = saved_password()?;
    go_on()?;
    ui.fill_and_submit(&form, &username, &password, stopped)
}

/// Shown when the Riot Client is set to run as administrator and Windows won't start it.
pub const RUN_AS_ADMIN: &str =
    "The Riot Client is set to run as administrator, so it couldn't start. In the Properties of \
        RiotClientServices.exe, untick \"Run this program as an administrator\" on the Compatibility \
        tab, then switch again.";

/// Windows refuses to start a program that needs admin rights from one that has none.
const ERROR_ELEVATION_REQUIRED: i32 = 740;

/// What to tell the user when the Riot Client won't start. The client itself never asks for admin
/// rights; Windows asks for them when "Run this program as an administrator" is ticked on it.
fn client_start_error(e: std::io::Error) -> String {
    if e.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED) {
        RUN_AS_ADMIN.into()
    } else {
        format!("Couldn't start the Riot Client ({e}).")
    }
}

// unit: Windows only refuses with 740 when UAC is on and the client is set to run as administrator,
// which a test can't set up without changing the PC's settings.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_set_to_run_as_administrator_says_how_to_fix_it() {
        let message = client_start_error(std::io::Error::from_raw_os_error(740));
        assert!(message.contains("Run this program as an administrator"), "{message}");
        assert!(!message.contains("740"), "{message}");
        let other = client_start_error(std::io::Error::from_raw_os_error(2));
        assert!(other.starts_with("Couldn't start the Riot Client ("), "{other}");
    }
}
