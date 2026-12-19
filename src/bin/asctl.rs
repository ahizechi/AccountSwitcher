//! Developer checks.
//!
//!   asctl probe     Reports what the open Riot Client window exposes (no values, no changes
//!                   except restoring a minimized window).
//!   asctl standin   Opens tests/fixtures/standin.html in a throwaway Chromium app window on a
//!                   hidden desktop, fills it with a made-up account the way a switch does, and
//!                   checks what the page received. Also checks that a page whose password box
//!                   isn't masked is refused. Nothing appears on screen. Exits non-zero on failure.
//!   asctl names     Prints the names screen readers get for the open flyout's text boxes (start
//!                   the app with --add first). Exits non-zero when one has no name.

use std::path::{Path, PathBuf};
use std::time::Duration;

use accountswitcher::creds::Secret;
use accountswitcher::procs;
use accountswitcher::riot;
use accountswitcher::signin::Automation;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[path = "../../tests/support/desktop.rs"]
mod desktop;
use desktop::{Child, Desktop};

/// Chromium browsers to host the stand-in page, most likely first. Always run with a throwaway
/// profile, so the user's own browser profile is never touched.
fn browser() -> Option<PathBuf> {
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    [
        format!(r"{pf86}\Microsoft\Edge\Application\msedge.exe"),
        format!(r"{pf}\Microsoft\Edge\Application\msedge.exe"),
        format!(r"{local}\BraveSoftware\Brave-Browser\Application\brave.exe"),
        format!(r"{pf}\BraveSoftware\Brave-Browser\Application\brave.exe"),
        format!(r"{pf}\Google\Chrome\Application\chrome.exe"),
        format!(r"{local}\Google\Chrome\Application\chrome.exe"),
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    // The stand-in check works on its own desktop; the thread must move there before COM starts.
    let check_desktop = (cmd == "standin").then(|| Desktop::new("standin"));
    if let Some(d) = &check_desktop {
        d.enter();
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let code = match cmd.as_str() {
        "probe" => probe(),
        "standin" => standin(check_desktop.as_ref().expect("desktop")),
        "names" => names(),
        _ => {
            eprintln!("usage: asctl probe | asctl standin | asctl names");
            2
        }
    };
    std::process::exit(code);
}

fn names() -> i32 {
    use windows::core::w;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW};
    unsafe {
        let Ok(panel) = FindWindowW(w!("AccountSwitcherPanel"), None) else {
            println!("no AccountSwitcher flyout is open");
            return 1;
        };
        let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else {
            println!("UI Automation is unavailable");
            return 1;
        };
        let (mut after, mut missing, mut seen) = (None::<HWND>, 0, 0);
        while let Ok(edit) = FindWindowExW(Some(panel), after, w!("Edit"), None) {
            after = Some(edit);
            seen += 1;
            let name =
                uia.ElementFromHandle(edit).and_then(|e| e.CurrentName()).map(|n| n.to_string()).unwrap_or_default();
            println!("text box {seen}: {name:?}");
            missing += name.is_empty() as i32;
        }
        if seen == 0 || missing > 0 {
            1
        } else {
            0
        }
    }
}

fn probe() -> i32 {
    let Some(exe) = riot::client_path() else {
        println!("Riot Client: not found via {}", riot::installs_json().display());
        return 1;
    };
    println!("Riot Client: {}", exe.display());
    let dir = riot::client_dir(&exe).unwrap();
    let ui_procs = procs::find(riot::CLIENT_UI_EXES, &dir);
    println!("client UI processes: {}", ui_procs.len());
    let games: Vec<String> =
        riot::installed_games().iter().map(|g| format!("{} ({})", g.name, g.dir.display())).collect();
    println!("installed games: {}", if games.is_empty() { "none found".into() } else { games.join(", ") });
    let running = accountswitcher::switch::running_games();
    println!(
        "running games: {}",
        if running.is_empty() { "none".into() } else { accountswitcher::switch::names(&running) }
    );
    let ui = match Automation::new() {
        Ok(u) => u,
        Err(e) => {
            println!("{e}");
            return 1;
        }
    };
    let mut found = false;
    for w in procs::windows_of(&ui_procs) {
        let p = ui.probe(w);
        println!(
            "window {:?}: sign-in form={} masked password={} stay-signed-in={:?} sign-in button enabled={:?}",
            w.0, p.username, p.password_is_masked, p.remember_on, p.submit_enabled
        );
        found |= p.username;
    }
    if found {
        0
    } else {
        1
    }
}

struct Browser<'a> {
    child: Child,
    desktop: &'a Desktop,
    profile: PathBuf,
}

impl Drop for Browser<'_> {
    fn drop(&mut self) {
        self.child.close(self.desktop, Duration::from_secs(5));
        // Its helper processes leave with it; then the throwaway profile can go.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

fn open_browser<'a>(desktop: &'a Desktop, page: &Path, query: &str, tag: &str) -> Result<Browser<'a>, String> {
    let exe = browser().ok_or("no Chromium browser (Edge, Brave or Chrome) found")?;
    let profile = std::env::temp_dir().join(format!("accountswitcher-standin-{}-{tag}", std::process::id()));
    let url = format!("file:///{}{query}", page.display().to_string().replace('\\', "/"));
    let args = [
        format!("--app={url}"),
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-sync".into(),
        "--window-size=420,420".into(),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let child = desktop.spawn(&exe, &args, &[])?;
    Ok(Browser { child, desktop, profile })
}

fn standin(desktop: &Desktop) -> i32 {
    let page = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(r"tests\fixtures\standin.html");
    let ui = Automation::new().expect("UI Automation");
    let mut failures = 0;

    // 1. A masked form is filled, "Stay signed in" is unticked and the button is pressed.
    let user = "standin.user";
    let pass = "Pässwörd ✓ &<>\"' x";
    match open_browser(desktop, &page, "", "masked") {
        Err(e) => {
            println!("FAIL masked: {e}");
            failures += 1;
        }
        Ok(browser) => {
            let windows = || desktop.windows_of(browser.child.pid);
            match ui.wait_for_form(windows, || false, || false, Duration::from_secs(30)) {
                Err(_) => {
                    println!("FAIL masked: the stand-in form was not found");
                    failures += 1;
                }
                Ok(form) => {
                    let secret = Secret::new(pass.encode_utf16().collect());
                    let filled = ui.fill_and_submit(&form, user, &secret, || false);
                    std::thread::sleep(Duration::from_millis(500));
                    let got = ui.value_of(form.window, "result").unwrap_or_default();
                    let want = format!("submitted|{user}|{pass}|remember=false");
                    if filled.is_ok() && got == want {
                        println!("PASS masked: page received the exact username and password, Stay signed in unticked");
                    } else {
                        let user_now = ui.value_of(form.window, "username");
                        let pass_now = ui.value_of(form.window, "password").map(|p| p.chars().count());
                        println!("FAIL masked: fill={filled:?} page={got:?} username box={user_now:?} password box length={pass_now:?} (sent {})", pass.chars().count());
                        failures += 1;
                    }
                }
            }
        }
    }

    // 2. A password box that isn't masked is never treated as the sign-in form.
    match open_browser(desktop, &page, "?plain", "plain") {
        Err(e) => {
            println!("FAIL plain: {e}");
            failures += 1;
        }
        Ok(browser) => {
            let windows = || desktop.windows_of(browser.child.pid);
            // Wait for the page itself, then make sure the form is still refused.
            let mut loaded = false;
            for _ in 0..60 {
                if windows().iter().any(|w| ui.value_of(*w, "result").is_some()) {
                    loaded = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            let refused = ui.wait_for_form(windows, || false, || false, Duration::from_secs(3)).is_err();
            if loaded && refused {
                println!("PASS plain: a visible password box was refused");
            } else {
                println!("FAIL plain: loaded={loaded} refused={refused}");
                failures += 1;
            }
        }
    }
    if failures == 0 {
        0
    } else {
        1
    }
}
