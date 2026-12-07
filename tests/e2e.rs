// e2e: the real debug build on a hidden desktop, with only the Riot Client faked (tests/bin/fakeriot.rs).
//! End-to-end tests: the real app (debug build) driven the way a person or a screen reader would,
//! against a stand-in Riot Client.
//!
//! Each test runs the app on its own hidden desktop, so nothing appears on screen or takes focus,
//! under its own test profile: its own Credential Manager prefix, registry key, startup entry and
//! Riot records, so the user's accounts, settings and games are never seen or touched. A fake
//! taskbar on that desktop receives the tray icon. The panel is read and pressed through the
//! accessibility interface (MSAA) it gives screen readers; mouse and keys are posted to it.

#[path = "support/desktop.rs"]
mod desktop;

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use accountswitcher::creds::{Secret, Store};
use accountswitcher::update::{self, Version};
use desktop::{Child, Desktop};
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleChildren, AccessibleObjectFromWindow, IAccessible, SELFLAG_TAKEFOCUS,
};
use windows::Win32::UI::Controls::STATE_SYSTEM_UNAVAILABLE;
use windows::Win32::UI::WindowsAndMessaging::*;

const APP: &str = env!("CARGO_BIN_EXE_accountswitcher");
const FAKE: &str = env!("CARGO_BIN_EXE_fakeriot");
const WM_QUIT_APP: u32 = WM_APP + 7;
const STATE_SELECTED: i32 = 0x2;
const STATE_CHECKED: i32 = 0x10;

fn wait(secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if f() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---- A fake taskbar --------------------------------------------------------------------------

/// What WM_COPYDATA carries.
#[repr(C)]
struct CopyData {
    kind: usize,
    len: u32,
    data: *const u8,
}

/// Tray messages (NIM_ADD = 0, NIM_MODIFY = 1, NIM_DELETE = 2, NIM_SETVERSION = 4) each fake
/// taskbar received, by its window.
fn tray_log() -> &'static Mutex<HashMap<isize, Vec<u32>>> {
    static LOG: OnceLock<Mutex<HashMap<isize, Vec<u32>>>> = OnceLock::new();
    LOG.get_or_init(Default::default)
}

extern "system" fn tray_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_COPYDATA {
            let cds = &*(lparam.0 as *const CopyData);
            // Shell_NotifyIcon sends { signature 0x34753423, message, NOTIFYICONDATA }.
            if cds.kind == 1 && cds.len >= 8 {
                let words = std::slice::from_raw_parts(cds.data as *const u32, 2);
                if words[0] == 0x34753423 {
                    tray_log().lock().unwrap().entry(hwnd.0 as isize).or_default().push(words[1]);
                }
                return LRESULT(1);
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

struct FakeTray {
    hwnd: isize,
}

impl FakeTray {
    /// A window of the taskbar's class on `desktop`, pumping its messages on its own thread.
    fn start(desktop: &Arc<Desktop>) -> FakeTray {
        let (tx, rx) = std::sync::mpsc::channel();
        let desktop = desktop.clone();
        std::thread::spawn(move || unsafe {
            desktop.enter();
            let inst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_proc),
                hInstance: inst,
                lpszClassName: w!("Shell_TrayWnd"),
                ..Default::default()
            };
            RegisterClassW(&wc); // already registered by another test is fine
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("Shell_TrayWnd"),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(inst),
                None,
            )
            .expect("fake taskbar");
            tx.send(hwnd.0 as isize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        FakeTray { hwnd: rx.recv().unwrap() }
    }

    fn messages(&self) -> Vec<u32> {
        tray_log().lock().unwrap().get(&self.hwnd).cloned().unwrap_or_default()
    }
}

impl Drop for FakeTray {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

// ---- The harness -----------------------------------------------------------------------------

struct Harness {
    name: String,
    desktop: Arc<Desktop>,
    root: PathBuf,
    tray: FakeTray,
    env: Vec<(String, String)>,
    app: Option<Child>,
    /// Copies of the app this test did not start itself (an updated or installed copy).
    strays: Vec<u32>,
}

fn copy(from: &str, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(from, to).unwrap();
}

/// A JSON string literal.
fn js(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Harness {
    fn new(tag: &str) -> Harness {
        let name = format!("e2e-{}-{tag}", std::process::id());
        let desktop = Arc::new(Desktop::new(tag));
        desktop.enter();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(&name);
        let _ = std::fs::remove_dir_all(&root);
        // A Riot Client and one installed game, as Riot's records describe them.
        let client = root.join(r"Riot Games\Riot Client");
        copy(FAKE, &client.join("RiotClientServices.exe"));
        copy(FAKE, &client.join("Riot Client.exe"));
        let riot = root.join("riotdata");
        std::fs::create_dir_all(&riot).unwrap();
        let services = client.join("RiotClientServices.exe").display().to_string().replace('\\', "/");
        std::fs::write(riot.join("RiotClientInstalls.json"), format!("{{\"rc_default\": {}}}", js(&services))).unwrap();
        let game = root.join(r"Riot Games\VALORANT\live");
        copy(FAKE, &game.join("FakeGame.exe"));
        let meta = riot.join(r"Metadata\valorant.live");
        std::fs::create_dir_all(&meta).unwrap();
        let yaml = format!(
            "product_install_full_path: {}\nshortcut_name: \"VALORANT.lnk\"\n",
            js(&game.display().to_string().replace('\\', "/"))
        );
        std::fs::write(meta.join("valorant.live.product_settings.yaml"), yaml).unwrap();
        std::fs::create_dir_all(root.join("record")).unwrap();
        // Deceive's releases on GitHub, as its API lists them: the stand-in is the latest.
        let releases = root.join("deceive-releases.json");
        std::fs::write(&releases, deceive_releases(&std::fs::read(FAKE).unwrap(), &altered_deceive())).unwrap();
        let env = vec![
            ("ACCOUNTSWITCHER_PROFILE".to_string(), name.clone()),
            ("ACCOUNTSWITCHER_RIOT_DATA".to_string(), riot.display().to_string()),
            ("ACCOUNTSWITCHER_DATA_DIR".to_string(), root.join("data").display().to_string()),
            ("ACCOUNTSWITCHER_DECEIVE_RELEASES".to_string(), releases.display().to_string()),
            ("FAKERIOT_RECORD".to_string(), root.join("record").display().to_string()),
        ];
        let tray = FakeTray::start(&desktop);
        Harness { name, desktop, root, tray, env, app: None, strays: Vec::new() }
    }

    fn set_env(&mut self, key: &str, value: &str) {
        self.env.retain(|(k, _)| k != key);
        self.env.push((key.into(), value.into()));
    }

    fn store(&self) -> Store {
        Store::with_prefix(&format!("AccountSwitcherTest-{}:", self.name))
    }

    fn add_account(&self, nickname: &str, username: &str, password: &str) {
        self.store().save(nickname, username, &Secret::new(password.encode_utf16().collect())).unwrap();
    }

    fn reg_key(&self) -> String {
        format!(r"Software\AccountSwitcherTest\{}", self.name)
    }

    fn set_dword(&self, name: &str, v: u32) {
        unsafe {
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.reg_key()),
                &HSTRING::from(name),
                REG_DWORD.0,
                Some(&v as *const u32 as *const _),
                4,
            );
        }
    }

    fn set_string(&self, name: &str, v: &str) {
        let wide: Vec<u16> = v.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.reg_key()),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            );
        }
    }

    fn get(&self, path: &str, name: &str) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let mut kind = REG_VALUE_TYPE(0);
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                &HSTRING::from(name),
                RRF_RT_REG_SZ | RRF_RT_REG_DWORD,
                Some(&mut kind),
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut len),
            )
            .ok()
            .ok()?;
        }
        Some(if kind == REG_DWORD {
            (buf[0] as u32 | (buf[1] as u32) << 16).to_string()
        } else {
            String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)])
        })
    }

    fn setting(&self, name: &str) -> Option<String> {
        self.get(&self.reg_key(), name)
    }

    fn record(&self, file: &str) -> String {
        std::fs::read_to_string(self.root.join("record").join(file)).unwrap_or_default()
    }

    fn spawn(&self, exe: &Path, args: &[&str]) -> Child {
        let env: Vec<(&str, &str)> = self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.desktop.spawn(exe, args, &env).unwrap()
    }

    /// Starts the app (with `--open`, the panel shows at once).
    fn launch(&mut self, args: &[&str]) {
        let child = self.spawn(Path::new(APP), args);
        let pid = child.pid;
        self.app = Some(child);
        assert!(wait(20, || self.window(pid, "AccountSwitcherPanel").is_some()), "the app didn't start");
        if args.contains(&"--open") || args.contains(&"--settings") {
            assert!(
                wait(10, || self.panel_open()),
                "the panel didn't open: visible={} view={:?}",
                unsafe { IsWindowVisible(self.panel()) }.as_bool(),
                self.debug_acc()
            );
        }
    }

    fn debug_acc(&self) -> String {
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe {
            let r = AccessibleObjectFromWindow(self.panel(), OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut p);
            if let Err(e) = r {
                return format!("aofw {e:?}");
            }
            let a = IAccessible::from_raw(p);
            format!("name {:?}", a.get_accName(&VARIANT::from(0)))
        }
    }

    fn pid(&self) -> u32 {
        self.app.as_ref().expect("app running").pid
    }

    /// One of the app's windows, by class, shown or not.
    fn window(&self, pid: u32, class: &str) -> Option<HWND> {
        let class = HSTRING::from(class);
        let mut after = None;
        unsafe {
            while let Ok(h) = FindWindowExW(None, after, &class, PCWSTR::null()) {
                let mut owner = 0u32;
                GetWindowThreadProcessId(h, Some(&mut owner));
                if owner == pid {
                    return Some(h);
                }
                after = Some(h);
            }
        }
        None
    }

    fn panel(&self) -> HWND {
        self.window(self.pid(), "AccountSwitcherPanel").expect("panel window")
    }

    fn panel_open(&self) -> bool {
        self.window(self.pid(), "AccountSwitcherPanel").is_some_and(|h| unsafe { IsWindowVisible(h) }.as_bool())
            && self.view().is_some()
    }

    fn accessible(&self) -> Option<IAccessible> {
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe {
            AccessibleObjectFromWindow(self.panel(), OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut p).ok()?;
            Some(IAccessible::from_raw(p))
        }
    }

    /// The panel's name for its view ("AccountSwitcher", "Settings", "Edit account", ...).
    fn view(&self) -> Option<String> {
        unsafe { self.accessible()?.get_accName(&VARIANT::from(0)).ok().map(|b| b.to_string()) }
    }

    /// What the panel says about its state: an error, a question, a switch in progress.
    fn status(&self) -> String {
        unsafe {
            self.accessible()
                .and_then(|a| a.get_accDescription(&VARIANT::from(0)).ok())
                .map(|b| b.to_string())
                .unwrap_or_default()
        }
    }

    /// Every control: (id, name, value, state).
    fn controls(&self) -> Vec<(i32, String, String, i32)> {
        let Some(acc) = self.accessible() else { return Vec::new() };
        unsafe {
            let n = acc.accChildCount().unwrap_or(0);
            let mut kids = vec![VARIANT::default(); n as usize];
            let mut got = 0;
            if AccessibleChildren(&acc, 0, &mut kids, &mut got).is_err() {
                return Vec::new();
            }
            kids.iter()
                .take(got as usize)
                .filter_map(|v| i32::try_from(v).ok())
                .map(|id| {
                    let c = VARIANT::from(id);
                    let name = acc.get_accName(&c).map(|b| b.to_string()).unwrap_or_default();
                    let value = acc.get_accValue(&c).map(|b| b.to_string()).unwrap_or_default();
                    let state = acc.get_accState(&c).ok().and_then(|s| i32::try_from(&s).ok()).unwrap_or(0);
                    (id, name, value, state)
                })
                .collect()
        }
    }

    fn control(&self, name: &str) -> Option<(i32, String, String, i32)> {
        self.controls().into_iter().find(|c| c.1 == name)
    }

    fn has(&self, name: &str) -> bool {
        self.control(name).is_some()
    }

    /// Presses a control the way a screen reader does.
    fn press(&self, name: &str) {
        let id = self.control(name).unwrap_or_else(|| panic!("no control {name:?} in {:?}", self.names())).0;
        unsafe { self.accessible().unwrap().accDoDefaultAction(&VARIANT::from(id)) }.unwrap();
    }

    fn names(&self) -> Vec<String> {
        self.controls().into_iter().map(|c| c.1).collect()
    }

    /// The centre of a control, in the panel's client pixels.
    fn centre(&self, name: &str) -> (i32, i32) {
        let id = self.control(name).unwrap().0;
        let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
        unsafe {
            self.accessible().unwrap().accLocation(&mut x, &mut y, &mut w, &mut h, &VARIANT::from(id)).unwrap();
            let mut r = RECT::default();
            GetWindowRect(self.panel(), &mut r).unwrap();
            (x - r.left + w / 2, y - r.top + h / 2)
        }
    }

    fn mouse(&self, msg: u32, (x, y): (i32, i32), buttons: usize) {
        let l = LPARAM(((y as u16 as isize) << 16) | x as u16 as isize);
        unsafe { PostMessageW(Some(self.panel()), msg, WPARAM(buttons), l).unwrap() };
    }

    fn key(&self, vk: u16) {
        unsafe { PostMessageW(Some(self.panel()), WM_KEYDOWN, WPARAM(vk as usize), LPARAM(1)).unwrap() };
    }

    /// A key pressed with Alt held, as Windows reports it.
    fn alt_key(&self, vk: u16) {
        unsafe { PostMessageW(Some(self.panel()), WM_SYSKEYDOWN, WPARAM(vk as usize), LPARAM(1 | 1 << 29)).unwrap() };
    }

    /// Moves keyboard focus to a control, the way a screen reader does.
    fn focus(&self, name: &str) {
        let id = self.control(name).unwrap_or_else(|| panic!("no control {name:?} in {:?}", self.names())).0;
        unsafe { self.accessible().unwrap().accSelect(SELFLAG_TAKEFOCUS as i32, &VARIANT::from(id)) }.unwrap();
    }

    /// The accounts as the list shows them, top to bottom.
    fn account_order(&self) -> Vec<String> {
        self.names().into_iter().filter_map(|n| n.strip_prefix("Sign in to ").map(String::from)).collect()
    }

    /// The form's text box `i` (nickname, username, password).
    fn field(&self, i: i32) -> HWND {
        unsafe { GetDlgItem(Some(self.panel()), 100 + i) }.expect("text box")
    }

    fn type_into(&self, i: i32, text: &str) {
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        unsafe { SendMessageW(self.field(i), WM_SETTEXT, None, Some(LPARAM(wide.as_ptr() as isize))) };
    }

    fn text_of(&self, i: i32) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe {
            SendMessageW(self.field(i), WM_GETTEXT, Some(WPARAM(buf.len())), Some(LPARAM(buf.as_mut_ptr() as isize)))
        };
        String::from_utf16_lossy(&buf[..n.0 as usize])
    }

    /// The name a screen reader gives text box `i`.
    fn field_name(&self, i: i32) -> String {
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe {
            AccessibleObjectFromWindow(self.field(i), OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut p).unwrap();
            IAccessible::from_raw(p).get_accName(&VARIANT::from(0)).map(|b| b.to_string()).unwrap_or_default()
        }
    }

    /// A copy of the app running from `exe` that this test didn't start (found by its window).
    fn copy_running_from(&mut self, exe: &Path) -> Option<u32> {
        let title = HSTRING::from(format!(r"Local\AccountSwitcherTest-{}", self.name));
        let h = unsafe { FindWindowW(w!("AccountSwitcherTray"), &title) }.ok()?;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        let image = accountswitcher::procs::scan(|_| true).into_iter().find(|p| p.pid == pid)?.image.clone()?;
        if !self.strays.contains(&pid) {
            self.strays.push(pid);
        }
        image.as_os_str().eq_ignore_ascii_case(exe.as_os_str()).then_some(pid)
    }

    /// Asks a copy to quit as Quit does, and waits for it.
    fn quit_copy(&self, pid: u32) -> bool {
        let title = HSTRING::from(format!(r"Local\AccountSwitcherTest-{}", self.name));
        unsafe {
            if let Ok(h) = FindWindowW(w!("AccountSwitcherTray"), &title) {
                let _ = PostMessageW(Some(h), WM_QUIT_APP, WPARAM(0), LPARAM(0));
            }
            let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true };
            let done = WaitForSingleObject(p, 10_000) == WAIT_OBJECT_0;
            let _ = CloseHandle(p);
            done
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(app) = self.app.take() {
            app.kill();
        }
        for pid in &self.strays {
            unsafe {
                if let Ok(p) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, *pid) {
                    let _ = windows::Win32::System::Threading::TerminateProcess(p, 1);
                    WaitForSingleObject(p, 5000);
                    let _ = CloseHandle(p);
                }
            }
        }
        // Whatever the app started on the desktop (the stand-in client, a game) goes too.
        for p in accountswitcher::procs::scan(|_| true) {
            if p.inside(&self.root) {
                accountswitcher::procs::close(&[p], Duration::ZERO);
            }
        }
        let store = self.store();
        for a in store.list() {
            let _ = store.delete(&a.nickname);
        }
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.reg_key()));
            // The parent goes once no other test is using it (deleting a key with subkeys fails).
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, w!(r"Software\AccountSwitcherTest"));
        }
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

// ---- The account list ------------------------------------------------------------------------

#[test]
fn lists_saved_accounts_and_the_launch_choices() {
    let mut h = Harness::new("list");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    h.set_string("LastAccount", "Smurf");
    h.set_string("LaunchAfterSignIn", "league_of_legends.live");
    h.launch(&["--open"]);

    assert_eq!(h.view().as_deref(), Some("AccountSwitcher"));
    let main = h.control("Sign in to Daily").expect("Daily listed");
    let smurf = h.control("Sign in to Smurf").expect("Smurf listed");
    assert_eq!((main.2.as_str(), smurf.2.as_str()), ("", "Last used"));
    assert!(h.has("Edit Daily") && h.has("Add account") && h.has("Settings"));

    let launch: Vec<(String, bool)> = h
        .controls()
        .into_iter()
        .filter(|c| c.1.starts_with("Launch after sign-in: "))
        .map(|c| (c.1, c.3 & STATE_SELECTED != 0))
        .collect();
    let want = ["None", "VALORANT", "League of Legends", "Teamfight Tactics"];
    assert_eq!(launch.len(), want.len());
    for ((name, on), w) in launch.iter().zip(want) {
        assert_eq!(name, &format!("Launch after sign-in: {w}"));
        assert_eq!(*on, w == "League of Legends", "{name}");
    }

    // Every view's controls are listed once each, under ids of their own.
    for view in ["Settings", "Add account"] {
        let mut ids: Vec<i32> = h.controls().iter().map(|c| c.0).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert!(n > 3 && ids.len() == n, "duplicate ids before opening {view}");
        if view == "Add account" {
            h.press("Back from Settings");
            assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
        }
        h.press(view);
        assert!(wait(5, || h.view().as_deref() == Some(view)));
    }

    // Choosing a game is saved.
    h.press("Back from Add account");
    assert!(wait(5, || h.has("Launch after sign-in: VALORANT")));
    h.press("Launch after sign-in: VALORANT");
    assert!(wait(5, || h.setting("LaunchAfterSignIn").as_deref() == Some("valorant.live")));
}

#[test]
fn an_empty_list_shows_only_the_actions() {
    let mut h = Harness::new("empty");
    h.launch(&["--open"]);
    let names = h.names();
    assert!(!names.iter().any(|n| n.starts_with("Sign in to")), "{names:?}");
    assert!(h.has("Add account") && h.has("Settings"));
}

// ---- Adding, editing and removing ------------------------------------------------------------

#[test]
fn adds_edits_renames_and_removes_an_account() {
    let mut h = Harness::new("form");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    h.launch(&["--open"]);

    // Adding: every box is checked, and a nickname can't be used twice.
    h.press("Add account");
    assert!(wait(5, || h.view().as_deref() == Some("Add account")));
    assert_eq!(h.field_name(2), "Password");
    h.press("Save");
    assert!(wait(5, || h.status().contains("nickname")), "status: {:?}", h.status());
    h.type_into(0, "smurf");
    h.type_into(1, "sample-daily");
    h.type_into(2, "Pässwörd ✓ &<>\"' x");
    h.press("Save");
    assert!(wait(5, || h.status().contains("already")), "status: {:?}", h.status());
    h.type_into(0, "Daily");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to Daily")), "{:?}", h.names());
    let store = h.store();
    assert_eq!(store.username("Daily").as_deref(), Some("sample-daily"));
    let saved = store.password("Daily").unwrap();
    assert_eq!(String::from_utf16(saved.as_wide()).unwrap(), "Pässwörd ✓ &<>\"' x");
    drop(saved);

    // Editing: the box is for a new password; left empty, the saved one stays. A rename that only
    // changes the case leaves one account under the new name.
    h.press("Edit Daily");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    assert_eq!(h.field_name(2), "New password");
    assert_eq!((h.text_of(0).as_str(), h.text_of(1).as_str()), ("Daily", "sample-daily"));
    h.type_into(0, "DAILY");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to DAILY")), "{:?}", h.names());
    let names: Vec<String> = store.list().into_iter().map(|a| a.nickname).collect();
    assert_eq!(names, ["DAILY", "Smurf"]);
    let kept = store.password("DAILY").unwrap();
    assert_eq!(String::from_utf16(kept.as_wide()).unwrap(), "Pässwörd ✓ &<>\"' x");
    drop(kept);

    // Removing asks for a second press.
    h.press("Edit DAILY");
    assert!(wait(5, || h.has("Remove \u{201C}DAILY\u{201D}")));
    h.press("Remove \u{201C}DAILY\u{201D}");
    assert!(wait(5, || h.has("Click again to remove \u{201C}DAILY\u{201D}")));
    assert!(store.username("DAILY").is_some(), "the first press only asks");
    h.press("Click again to remove \u{201C}DAILY\u{201D}");
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher") && !h.has("Sign in to DAILY")));
    assert!(store.username("DAILY").is_none());

    // Text typed in the form survives the flyout closing, and the password can't be read by
    // another program.
    h.press("Add account");
    assert!(wait(5, || h.view().as_deref() == Some("Add account")));
    h.type_into(0, "Draft");
    h.type_into(2, "made-up-3");
    assert_eq!(h.text_of(2), "", "another program read the password box");
    h.key(0x1B); // Escape in the panel itself goes back
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    assert_eq!(h.text_of(0), "", "going back discards the form");
}

// ---- Switching -------------------------------------------------------------------------------

#[test]
fn switching_signs_in_with_the_saved_account() {
    let mut h = Harness::new("switch");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.set_string("LaunchAfterSignIn", "valorant.live");
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()), "the flyout closes while signing in");
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
    assert_eq!(h.record("signin.txt").trim(), "submitted|sample-daily|made-up-1|remember=false");
    assert_eq!(h.record("services.txt").trim(), "--launch-product=valorant --launch-patchline=live");
    assert!(wait(10, || h.setting("LastAccount").as_deref() == Some("Daily")));
}

#[test]
fn messages_from_other_programs_carry_nothing_the_app_trusts() {
    let mut h = Harness::new("forged");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.launch(&["--open"]);
    // The messages worker threads use to report back, with made-up payloads.
    unsafe {
        let main = h.window(h.pid(), "AccountSwitcherTray").unwrap();
        for msg in [WM_APP + 2, WM_APP + 8, WM_APP + 9] {
            PostMessageW(Some(main), msg, WPARAM(0), LPARAM(0x10)).unwrap();
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "the app ended");
    // Only the app itself opens the dialog for choosing Deceive.
    assert!(!h.dialog_up(), "another program opened the Open dialog");
    // A real switch still reports back.
    h.press("Sign in to Daily");
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
    assert!(wait(10, || h.setting("LastAccount").as_deref() == Some("Daily")));
}

#[test]
fn switching_closes_a_running_game_without_asking() {
    let mut h = Harness::new("close");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(30, || game.wait(Duration::ZERO)), "the game is still running");
    assert_eq!(h.record("closed.txt").trim(), "FakeGame.exe", "the game was asked to close first");
    assert!(wait(60, || !h.record("signin.txt").is_empty()));
}

#[test]
fn asks_before_closing_a_game_when_set_to() {
    let mut h = Harness::new("ask");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.set_dword("AskBeforeClosingGame", 1);
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || h.view().as_deref() == Some("Close the game and switch")));
    assert_eq!(h.status(), "Signing in to \u{201C}Daily\u{201D} closes it first.");
    assert!(!game.wait(Duration::ZERO), "nothing closes before the answer");
    h.press("Cancel");
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    h.press("Sign in to Daily");
    assert!(wait(5, || h.has("Close and sign in")));
    h.press("Close and sign in");
    assert!(wait(30, || game.wait(Duration::ZERO)));
    assert!(wait(60, || !h.record("signin.txt").is_empty()));
}

#[test]
fn an_unmasked_password_box_is_never_filled() {
    let mut h = Harness::new("plain");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.set_env("FAKERIOT_MODE", "plain");
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(30, || h.record("client.txt").contains("shown")), "the stand-in client didn't start");
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(h.record("signin.txt"), "", "a visible password box was filled");
}

#[test]
fn accounts_cannot_be_switched_to_while_signing_in() {
    let mut h = Harness::new("busy");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    h.set_env("FAKERIOT_MODE", "slow");
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()));
    // Starting the app again opens the running copy's panel.
    let second = h.spawn(Path::new(APP), &[]);
    assert!(second.wait(Duration::from_secs(10)));
    assert!(wait(10, || h.panel_open()));
    let main = h.control("Sign in to Daily").unwrap();
    let smurf = h.control("Sign in to Smurf").unwrap();
    assert_eq!(main.2, "Signing in\u{2026}");
    assert!(main.3 & STATE_SYSTEM_UNAVAILABLE.0 as i32 != 0 && smurf.3 & STATE_SYSTEM_UNAVAILABLE.0 as i32 != 0);
    assert_eq!(h.control("Edit Smurf").unwrap().3 & STATE_SYSTEM_UNAVAILABLE.0 as i32, 0, "editing stays on");
    assert!(h.status().contains("Signing in to Daily"));
    assert!(wait(60, || !h.record("signin.txt").is_empty()));
}

// ---- Deceive ---------------------------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    update::hex(&update::sha256(bytes).unwrap())
}

/// The stand-in with something added: it still calls itself Deceive, but isn't the same file.
fn altered_deceive() -> Vec<u8> {
    let mut bytes = std::fs::read(FAKE).unwrap();
    bytes.extend_from_slice(b"altered");
    bytes
}

/// Deceive's release list as GitHub's API gives it: the latest release with `official` as its
/// `Deceive.exe`, then the kinds of entry that must count for nothing, each carrying `unofficial`'s
/// digest: a pre-release, a draft, a file by another name and one not fully uploaded. An old
/// release from before GitHub recorded digests has none.
fn deceive_releases(official: &[u8], unofficial: &[u8]) -> String {
    let other = sha256_hex(unofficial);
    let asset = |name: &str, state: &str, digest: Option<&str>| {
        let d = digest.map(|d| format!(", \"digest\": \"sha256:{d}\"")).unwrap_or_default();
        format!("{{\"name\": \"{name}\", \"state\": \"{state}\", \"size\": 1{d}}}")
    };
    let release = |tag: &str, draft: bool, pre: bool, assets: Vec<String>| {
        format!(
            "{{\"tag_name\": \"{tag}\", \"draft\": {draft}, \"prerelease\": {pre}, \"body\": \"Notes with \\\"quotes\\\" \
            and \\u00e9\", \"assets\": [{}]}}",
            assets.join(", ")
        )
    };
    let list = [
        release("v1.18.0", false, false, vec![asset("Deceive.exe", "uploaded", Some(&sha256_hex(official)))]),
        release("v1.17.0", false, false, vec![asset("Deceive.exe", "uploaded", None)]),
        release("v1.19.0-beta", false, true, vec![asset("Deceive.exe", "uploaded", Some(&other))]),
        release("v1.19.0", true, false, vec![asset("Deceive.exe", "uploaded", Some(&other))]),
        release("v1.16.0", false, false, vec![asset("Other.exe", "uploaded", Some(&other))]),
        release("v1.15.0", false, false, vec![asset("Deceive.exe", "starter", Some(&other))]),
    ];
    format!("[{}]", list.join(", "))
}

impl Harness {
    /// A stand-in Deceive where a download might sit: a folder with a space and an accent. Tests
    /// run side by side, and Deceive copies are told apart by name, so each test's has its own.
    fn deceive(&self) -> PathBuf {
        self.deceive_in(r"Downloads\Déceive 1.18")
    }

    fn deceive_in(&self, folder: &str) -> PathBuf {
        let exe = self.root.join(folder).join(format!("Deceive-{}.exe", self.name));
        copy(FAKE, &exe);
        exe
    }

    /// Deceive on, as if `exe` were the app's checked copy (the stand-in's digest when it is missing).
    fn use_deceive(&self, exe: &Path) {
        let bytes = std::fs::read(exe).unwrap_or_else(|_| std::fs::read(FAKE).unwrap());
        self.set_string("DeceivePath", &exe.display().to_string());
        self.set_string("DeceiveSha256", &sha256_hex(&bytes));
        self.set_dword("UseDeceive", 1);
    }

    /// The app's own folder for its copies of Deceive.
    fn deceive_copies(&self) -> PathBuf {
        self.root.join(r"data\Deceive")
    }

    /// Copies of the program at `exe` running now.
    fn running_from(&self, exe: &Path) -> usize {
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        accountswitcher::procs::scan(|n| n.eq_ignore_ascii_case(&name))
            .iter()
            .filter(|p| p.image.as_deref().is_some_and(|i| i.as_os_str().eq_ignore_ascii_case(exe.as_os_str())))
            .count()
    }

    /// Opens the panel the way starting the app again does.
    fn reopen(&self) {
        let second = self.spawn(Path::new(APP), &[]);
        assert!(second.wait(Duration::from_secs(10)));
        assert!(wait(10, || self.panel_open()), "the panel didn't open");
    }

    /// An Open dialog is up right now.
    fn dialog_up(&self) -> bool {
        self.desktop.windows_of(self.pid()).into_iter().any(|h| unsafe {
            let mut class = [0u16; 32];
            let n = GetClassNameW(h, &mut class);
            String::from_utf16_lossy(&class[..n as usize]) == "#32770"
        })
    }

    /// The Open dialog the app shows, once it is up.
    fn open_dialog(&self) -> HWND {
        let mut found = None;
        let up = wait(15, || {
            found = self.desktop.windows_of(self.pid()).into_iter().find(|h| unsafe {
                let mut class = [0u16; 32];
                let n = GetClassNameW(*h, &mut class);
                String::from_utf16_lossy(&class[..n as usize]) == "#32770"
            });
            found.is_some()
        });
        assert!(up, "no Open dialog");
        found.unwrap()
    }

    /// Types `path` into the dialog's file name box and presses Open.
    fn choose_in_dialog(&self, dialog: HWND, path: &Path) {
        unsafe {
            // The file name box: an Edit inside the ComboBoxEx (control 1148) inside its ComboBox.
            let combo = GetDlgItem(Some(dialog), 1148).expect("file name box");
            let inner = FindWindowExW(Some(combo), None, w!("ComboBox"), PCWSTR::null()).expect("combo box");
            let edit = FindWindowExW(Some(inner), None, w!("Edit"), PCWSTR::null()).expect("edit box");
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            SendMessageW(edit, WM_SETTEXT, None, Some(LPARAM(wide.as_ptr() as isize)));
            // IDOK, as pressing Open does.
            PostMessageW(Some(dialog), WM_COMMAND, WPARAM(1), LPARAM(0)).unwrap();
        }
    }
}

#[test]
fn switching_through_deceive_starts_the_client_through_it() {
    let mut h = Harness::new("deceive");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    let deceive = h.deceive();
    h.use_deceive(&deceive);
    h.set_string("LaunchAfterSignIn", "valorant.live");
    h.launch(&["--open"]);

    // Each switch starts a new Deceive (with the game in Deceive's own words), which starts the
    // client pointed at its chat proxy. The one left from the switch before is closed first, so
    // the new one never finds another copy running.
    let rounds = [
        (
            "Sign in to Daily",
            None,
            "VALORANT --game-patchline live",
            "--launch-product=valorant --launch-patchline=live --allow-direct-launch",
        ),
        (
            "Sign in to Smurf",
            Some("League of Legends"),
            "LoL --game-patchline live",
            "--launch-product=league_of_legends --launch-patchline=live --allow-direct-launch",
        ),
        ("Sign in to Daily", Some("None"), "RiotClient", ""),
    ];
    for (i, (account, game, args, launch)) in rounds.iter().enumerate() {
        if i > 0 {
            h.reopen();
        }
        if let Some(game) = game {
            h.press(&format!("Launch after sign-in: {game}"));
        }
        h.press(account);
        assert!(wait(60, || h.record("signin.txt").lines().count() == i + 1), "round {i}: nothing was submitted");
        let deceived = h.record("deceive.txt");
        assert_eq!(deceived.lines().nth(i), Some(format!("{args}|others=0").as_str()), "round {i}");
        let services = h.record("services.txt");
        let want = format!("--client-config-url=http://127.0.0.1:1 {launch}");
        assert_eq!(services.lines().nth(i), Some(want.trim_end()), "round {i}");
        assert_eq!(h.running_from(&deceive), 1, "round {i}: Deceive copies running");
    }
    assert!(h.record("signin.txt").lines().all(|l| l.ends_with("remember=false")));
}

#[test]
fn deceive_ending_early_is_reported_without_waiting_for_the_client() {
    let mut h = Harness::new("deceivefail");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let deceive = h.deceive();
    h.use_deceive(&deceive);
    h.set_env("FAKERIOT_MODE", "deceive-fails");
    h.launch(&["--open"]);
    let started = Instant::now();
    h.press("Sign in to Daily");
    assert!(wait(10, || !h.record("deceive.txt").is_empty()), "Deceive wasn't started");
    let reported = wait(20, || {
        if !h.panel_open() {
            h.reopen();
        }
        h.status().contains("Deceive closed before the Riot Client opened")
    });
    assert!(reported, "status: {:?}", h.status());
    assert!(started.elapsed() < Duration::from_secs(30), "the switch waited for a client that wasn't coming");
    assert_eq!(h.record("services.txt"), "", "a client was started anyway");
    assert_eq!(h.record("signin.txt"), "");
    assert_eq!(h.setting("LastAccount"), None);
}

#[test]
fn a_missing_deceive_is_reported_before_anything_closes() {
    let mut h = Harness::new("deceivegone");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.use_deceive(&h.root.join(r"Downloads\moved").join(format!("Deceive-{}.exe", h.name)));
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    let reported = wait(20, || {
        if !h.panel_open() {
            h.reopen();
        }
        h.status().contains("Couldn't find Deceive")
    });
    assert!(reported, "status: {:?}", h.status());
    assert!(!game.wait(Duration::ZERO), "the game was closed for a switch that couldn't happen");
    assert_eq!(h.record("closed.txt"), "");
    assert_eq!(h.record("services.txt"), "");
}

impl Harness {
    /// Ticks Deceive with nothing usable chosen yet, and chooses `file` in
    /// the Open dialog that follows.
    fn choose_deceive(&self, file: &Path) {
        self.press("Deceive");
        let dialog = self.open_dialog();
        // The panel closes while the dialog is up, which clears any earlier message.
        assert!(wait(10, || !self.panel_open()), "the panel stayed open");
        self.choose_in_dialog(dialog, file);
    }

    fn deceive_on(&self) -> bool {
        self.control("Deceive").is_some_and(|c| c.3 & STATE_CHECKED != 0)
    }
}

#[test]
fn turning_deceive_on_accepts_only_an_official_deceive() {
    let mut h = Harness::new("deceivepick");
    let deceive = h.deceive();
    let folder = deceive.parent().unwrap().to_path_buf();
    let notes = folder.join("README.txt");
    std::fs::write(&notes, "not a program").unwrap();
    // Another program named like Deceive, and the stand-in with something added: it still calls
    // itself Deceive, but no Deceive release is that file.
    let impostor = folder.join(format!("Deceive-{}-impostor.exe", h.name));
    copy(APP, &impostor);
    let altered = folder.join(format!("Deceive-{}-altered.exe", h.name));
    std::fs::write(&altered, altered_deceive()).unwrap();
    h.launch(&["--open"]);
    assert!(!h.deceive_on());

    // Cancelling changes nothing.
    h.press("Deceive");
    let dialog = h.open_dialog();
    unsafe { PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0)).unwrap() }; // IDCANCEL
    assert!(wait(10, || h.panel_open() && h.view().as_deref() == Some("AccountSwitcher")), "the list didn't come back");
    assert!(!h.deceive_on());
    assert_eq!(h.setting("UseDeceive"), None);

    let refused =
        [(&notes, "isn't Deceive"), (&impostor, "isn't Deceive"), (&altered, "isn't an official Deceive release")];
    for (wrong, says) in refused {
        h.choose_deceive(wrong);
        assert!(wait(10, || h.panel_open() && h.status().contains(says)), "{}: {:?}", wrong.display(), h.status());
        assert!(!h.deceive_on());
        assert_eq!(h.setting("DeceivePath"), None, "{} was saved", wrong.display());
    }

    // Without GitHub's list nothing can be checked, so nothing is accepted.
    let releases = h.root.join("deceive-releases.json");
    let away = h.root.join("deceive-releases.away");
    std::fs::rename(&releases, &away).unwrap();
    h.choose_deceive(&deceive);
    let offline = "Couldn't check Deceive with GitHub";
    assert!(wait(10, || h.panel_open() && h.status().contains(offline)), "status: {:?}", h.status());
    assert!(!h.deceive_on());
    assert_eq!(h.setting("DeceivePath"), None);
    std::fs::rename(&away, &releases).unwrap();

    // The real thing turns it on, and what is kept is the app's own copy of exactly that file.
    h.choose_deceive(&deceive);
    assert!(wait(10, || h.panel_open() && h.deceive_on()), "not turned on; status: {:?}", h.status());
    let hash = sha256_hex(&std::fs::read(&deceive).unwrap());
    let kept = h.setting("DeceivePath").map(PathBuf::from).expect("no copy saved");
    assert_eq!(kept, h.deceive_copies().join(&hash[..16]).join(deceive.file_name().unwrap()));
    assert_eq!(std::fs::read(&kept).unwrap(), std::fs::read(&deceive).unwrap());
    assert_eq!(h.setting("DeceiveSha256"), Some(hash));
    assert_eq!(h.setting("UseDeceive").as_deref(), Some("1"));
    assert_eq!(h.status(), "", "a message is left over");

    // Turning it off keeps the copy, so one left running is still closed next time.
    h.press("Deceive");
    assert!(wait(5, || !h.deceive_on()));
    assert_eq!(h.setting("UseDeceive").as_deref(), Some("0"));
    assert_eq!(h.setting("DeceivePath").map(PathBuf::from), Some(kept.clone()));
}

#[test]
fn a_chosen_deceive_is_remembered() {
    let mut h = Harness::new("deceivekeep");
    let deceive = h.deceive();
    h.launch(&["--open"]);
    h.choose_deceive(&deceive);
    assert!(wait(10, || h.panel_open() && h.deceive_on()), "not turned on; status: {:?}", h.status());
    let kept = h.setting("DeceivePath").map(PathBuf::from).expect("no copy saved");

    // Off and on again, and across a restart, it never asks again.
    for round in 0..2 {
        h.press("Deceive");
        assert!(wait(5, || !h.deceive_on()), "round {round}: still on");
        h.press("Deceive");
        assert!(wait(5, || h.deceive_on()), "round {round}: not on again");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!h.dialog_up(), "round {round}: it asked for Deceive again");
        assert_eq!(h.setting("UseDeceive").as_deref(), Some("1"));
        let pid = h.pid();
        assert!(h.quit_copy(pid));
        h.launch(&["--open"]);
        assert!(h.deceive_on(), "round {round}: off after a restart");
    }

    // Settings chooses another (a newer Deceive, say) and comes back to Settings.
    h.press("Settings");
    assert!(wait(5, || h.control("Choose Deceive").is_some_and(|c| c.2 == "Chosen")));
    h.press("Choose Deceive");
    let dialog = h.open_dialog();
    h.choose_in_dialog(dialog, &deceive);
    assert!(wait(10, || h.panel_open() && h.view().as_deref() == Some("Settings")), "Settings didn't come back");
    assert!(wait(10, || h.status().is_empty() && h.setting("UseDeceive").as_deref() == Some("1")));

    // Once the copy is gone or changed, ticking it asks again instead of turning on.
    h.press("Back from Settings");
    h.press("Deceive");
    assert!(wait(5, || !h.deceive_on()));
    let mut bytes = std::fs::read(&kept).unwrap();
    bytes.extend_from_slice(b"changed");
    std::fs::write(&kept, bytes).unwrap();
    h.press("Deceive");
    let dialog = h.open_dialog();
    unsafe { PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0)).unwrap() }; // IDCANCEL
    assert!(wait(10, || h.panel_open()), "the panel didn't come back");
    assert!(!h.deceive_on());
}

#[test]
fn a_chosen_deceive_runs_from_the_apps_own_copy() {
    let mut h = Harness::new("deceivecopy");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let download = h.deceive();
    h.launch(&["--open"]);
    h.choose_deceive(&download);
    assert!(wait(10, || h.panel_open() && h.deceive_on()), "not turned on; status: {:?}", h.status());
    let kept = h.setting("DeceivePath").map(PathBuf::from).unwrap();
    // The download can go, or be swapped for anything: only the checked copy is used.
    std::fs::remove_file(&download).unwrap();
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    assert_eq!(h.record("deceive.txt").lines().next(), Some("RiotClient|others=0"));
    assert_eq!(h.running_from(&kept), 1, "Deceive isn't running from the app's copy");
}

#[test]
fn a_changed_deceive_is_never_started() {
    let mut h = Harness::new("deceivechanged");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let deceive = h.deceive();
    h.use_deceive(&deceive);
    // Replaced after it was chosen by a program that still calls itself Deceive.
    let mut bytes = std::fs::read(&deceive).unwrap();
    bytes.extend_from_slice(b"swapped");
    std::fs::write(&deceive, bytes).unwrap();
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    let reported = wait(20, || {
        if !h.panel_open() {
            h.reopen();
        }
        h.status().contains("Deceive has changed since you chose it")
    });
    assert!(reported, "status: {:?}", h.status());
    assert!(!game.wait(Duration::ZERO), "the game was closed for a switch that couldn't happen");
    assert_eq!(h.record("deceive.txt"), "", "the changed program was started");
    assert_eq!(h.record("services.txt"), "");
}

#[test]
fn deceive_cant_be_changed_while_held_and_still_starts() {
    let h = Harness::new("deceivehold");
    let exe = h.deceive();
    let hash = sha256_hex(&std::fs::read(&exe).unwrap());
    let other = sha256_hex(b"something else");
    use accountswitcher::deceive::{verify, Unusable};
    assert_eq!(verify(&exe, &other).err(), Some(Unusable::Changed));
    assert_eq!(verify(&exe.with_file_name("gone.exe"), &hash).err(), Some(Unusable::Missing));

    let held = verify(&exe, &hash).expect("the stand-in didn't verify");
    assert!(std::fs::OpenOptions::new().write(true).open(&exe).is_err(), "it could be written while held");
    assert!(std::fs::rename(&exe, exe.with_extension("old")).is_err(), "it could be replaced while held");
    assert!(std::fs::remove_file(&exe).is_err(), "it could be deleted while held");
    // Windows can still start it, as a switch does while holding it.
    let record = h.root.join("record").display().to_string();
    let env = [("FAKERIOT_MODE", "deceive-fails"), ("FAKERIOT_RECORD", record.as_str())];
    let started = h.desktop.spawn(&exe, &["RiotClient"], &env).expect("couldn't start the held program");
    assert!(started.wait(Duration::from_secs(10)));
    assert_eq!(h.record("deceive.txt").trim_end(), "RiotClient|others=0");
    drop(held);
    assert!(std::fs::OpenOptions::new().write(true).open(&exe).is_ok(), "still locked after it was let go");
}

#[test]
fn switching_without_deceive_still_closes_a_copy_left_running() {
    let mut h = Harness::new("deceiveoff");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let deceive = h.deceive();
    h.use_deceive(&deceive);
    h.set_dword("UseDeceive", 0);
    // A Deceive started by hand from another copy of the same download, still waiting on its client.
    let other = h.deceive_in("Desktop");
    let left = h.spawn(&other, &["VALORANT"]);
    assert!(wait(20, || h.record("client.txt").contains("shown")), "the earlier client didn't start");
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    assert!(left.wait(Duration::from_secs(10)), "the earlier Deceive is still running");
    let services: Vec<String> = h.record("services.txt").lines().map(String::from).collect();
    assert_eq!(services.last().map(String::as_str), Some(""), "the client was started through Deceive: {services:?}");
}

#[test]
fn a_deceive_started_by_hand_stops_a_switch_that_would_show_the_player_online() {
    let mut h = Harness::new("deceivehand");
    h.add_account("Daily", "sample-daily", "made-up-1");
    // Deceive started by hand, with nothing chosen in Settings, and its game running.
    let by_hand = h.deceive();
    let deceive = h.spawn(&by_hand, &["VALORANT"]);
    assert!(wait(20, || h.record("client.txt").contains("shown")), "Deceive's client didn't start");
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    let reported = wait(20, || {
        if !h.panel_open() {
            h.reopen();
        }
        h.status().contains("Deceive is running")
    });
    assert!(reported, "status: {:?}", h.status());
    assert!(!deceive.wait(Duration::ZERO), "Deceive was closed");
    assert!(!game.wait(Duration::ZERO), "the game was closed for a switch that didn't happen");
    assert_eq!(h.record("services.txt").lines().count(), 1, "a client was started without Deceive");
    assert_eq!(h.record("signin.txt"), "");
    assert_eq!(h.setting("LastAccount"), None);

    // Turned off with another copy chosen, the one started by hand still isn't closed silently.
    h.use_deceive(&h.root.join(r"Downloads\other").join(format!("Deceive-{}-other.exe", h.name)));
    h.set_dword("UseDeceive", 0);
    h.reopen();
    h.press("Sign in to Daily");
    // The flyout closes as the switch starts, which clears the first message.
    assert!(wait(10, || !h.panel_open()), "the switch didn't start");
    let reported = wait(20, || {
        if !h.panel_open() {
            h.reopen();
        }
        h.status().contains("Deceive is running")
    });
    assert!(reported, "status: {:?}", h.status());
    assert!(!deceive.wait(Duration::ZERO), "Deceive was closed");
    assert_eq!(h.record("services.txt").lines().count(), 1, "a client was started without Deceive");
    assert_eq!(h.record("signin.txt"), "");
}

// ---- Mouse, keys, settings and quitting ------------------------------------------------------

#[test]
fn a_click_counts_only_when_released_on_the_control_it_began_on() {
    let mut h = Harness::new("click");
    h.launch(&["--open"]);
    let (add, settings) = (h.centre("Add account"), h.centre("Settings"));
    h.mouse(WM_MOUSEMOVE, add, 0);
    h.mouse(WM_LBUTTONDOWN, add, 1);
    h.mouse(WM_MOUSEMOVE, settings, 1);
    h.mouse(WM_LBUTTONUP, settings, 0);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.view().as_deref(), Some("AccountSwitcher"), "a press dragged off Add account did something");
    h.mouse(WM_LBUTTONDOWN, settings, 1);
    h.mouse(WM_LBUTTONUP, settings, 0);
    assert!(wait(5, || h.view().as_deref() == Some("Settings")));
}

#[test]
fn accounts_can_be_dragged_into_any_order_and_stay_there() {
    let mut h = Harness::new("order");
    for (nickname, username) in [("Alpha", "sample-a"), ("Bravo", "sample-b"), ("Charlie", "sample-c")] {
        h.add_account(nickname, username, "made-up");
    }
    h.launch(&["--open"]);
    assert_eq!(h.account_order(), ["Alpha", "Bravo", "Charlie"]);

    // Held by its handle, Alpha is carried down to Charlie's place and let go there.
    let (grip, to) = (h.centre("Move Alpha"), h.centre("Move Charlie"));
    h.mouse(WM_MOUSEMOVE, grip, 0);
    h.mouse(WM_LBUTTONDOWN, grip, 1);
    for step in 1..=6 {
        h.mouse(WM_MOUSEMOVE, (grip.0, grip.1 + (to.1 - grip.1) * step / 6), 1);
    }
    h.mouse(WM_LBUTTONUP, to, 0);
    assert!(wait(5, || h.account_order() == ["Bravo", "Charlie", "Alpha"]), "order: {:?}", h.account_order());
    assert!(h.panel_open() && h.view().as_deref() == Some("AccountSwitcher"), "dropping did something else");

    // Dragging the row itself, not its handle, moves nothing.
    let (row, below) = (h.centre("Sign in to Bravo"), h.centre("Sign in to Alpha"));
    h.mouse(WM_LBUTTONDOWN, row, 1);
    h.mouse(WM_MOUSEMOVE, below, 1);
    h.mouse(WM_LBUTTONUP, below, 0);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.account_order(), ["Bravo", "Charlie", "Alpha"]);
    assert_eq!(h.record("signin.txt"), "", "a drag signed in");

    // The order outlives a restart, a renamed account keeps its place, and a new one goes last.
    let pid = h.pid();
    assert!(h.quit_copy(pid));
    h.launch(&["--open"]);
    assert_eq!(h.account_order(), ["Bravo", "Charlie", "Alpha"]);
    h.press("Edit Bravo");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    h.type_into(0, "Bravo two");
    h.press("Save");
    assert!(wait(5, || h.account_order() == ["Bravo two", "Charlie", "Alpha"]), "order: {:?}", h.account_order());
    h.add_account("Aaron", "sample-aa", "made-up");
    h.reopen();
    assert!(wait(5, || h.account_order() == ["Bravo two", "Charlie", "Alpha", "Aaron"]), "{:?}", h.account_order());

    // Alt+Up and Alt+Down move the focused account, and focus goes with it.
    h.focus("Sign in to Alpha");
    h.alt_key(0x26); // Up
    assert!(wait(5, || h.account_order() == ["Bravo two", "Alpha", "Charlie", "Aaron"]), "{:?}", h.account_order());
    h.alt_key(0x26);
    h.alt_key(0x26); // already first: stays
    assert!(wait(5, || h.account_order() == ["Alpha", "Bravo two", "Charlie", "Aaron"]), "{:?}", h.account_order());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.account_order(), ["Alpha", "Bravo two", "Charlie", "Aaron"]);
    h.alt_key(0x28); // Down
    assert!(wait(5, || h.account_order() == ["Bravo two", "Alpha", "Charlie", "Aaron"]), "{:?}", h.account_order());
    assert_eq!(h.setting("AccountOrder").as_deref(), Some("Bravo two\nAlpha\nCharlie\nAaron"));
    // A screen reader is told the keys that move an account.
    let id = h.control("Move Alpha").unwrap().0;
    let keys = unsafe { h.accessible().unwrap().get_accKeyboardShortcut(&VARIANT::from(id)) }.unwrap();
    assert_eq!(keys.to_string(), "Alt+Up, Alt+Down");

    // A removed account leaves the order, so one added later under its name goes last.
    h.press("Edit Charlie");
    assert!(wait(5, || h.has("Remove \u{201C}Charlie\u{201D}")));
    h.press("Remove \u{201C}Charlie\u{201D}");
    assert!(wait(5, || h.has("Click again to remove \u{201C}Charlie\u{201D}")));
    h.press("Click again to remove \u{201C}Charlie\u{201D}");
    assert!(wait(5, || h.account_order() == ["Bravo two", "Alpha", "Aaron"]), "{:?}", h.account_order());
    assert_eq!(h.setting("AccountOrder").as_deref(), Some("Bravo two\nAlpha\nAaron"));
    h.add_account("Charlie", "sample-c", "made-up");
    h.reopen();
    assert!(wait(5, || h.account_order() == ["Bravo two", "Alpha", "Aaron", "Charlie"]), "{:?}", h.account_order());
}

#[test]
fn keys_move_focus_and_escape_goes_back() {
    let mut h = Harness::new("keys");
    h.launch(&["--open"]);
    let focused = || unsafe { h.accessible().and_then(|a| a.accFocus().ok()).and_then(|v| i32::try_from(&v).ok()) };
    h.key(0x09); // Tab
    assert!(wait(5, || focused().is_some_and(|f| f != 0)));
    let first = focused();
    h.key(0x09);
    assert!(wait(5, || focused() != first));
    h.press("Settings");
    assert!(wait(5, || h.view().as_deref() == Some("Settings")));
    h.key(0x1B); // Escape
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    h.key(0x1B);
    assert!(wait(5, || !h.panel_open()), "Escape on the list closes the flyout");
}

#[test]
fn settings_are_saved() {
    let mut h = Harness::new("settings");
    h.launch(&["--settings"]);
    for name in ["Usernames", "Ask to close games", "Startup"] {
        let before = h.control(name).unwrap().3 & STATE_CHECKED != 0;
        h.press(name);
        assert!(wait(5, || (h.control(name).unwrap().3 & STATE_CHECKED != 0) != before), "{name}");
    }
    assert_eq!(h.setting("ShowUsernames").as_deref(), Some("0"));
    assert_eq!(h.setting("AskBeforeClosingGame").as_deref(), Some("1"));
    let run = h.get(&format!(r"{}\Run", h.reg_key()), "AccountSwitcher");
    assert_eq!(run, Some(format!("\"{}\"", Path::new(APP).display())), "start with Windows points at this copy");
    h.press("Theme: Dark");
    h.press("Accent: Violet");
    assert!(wait(5, || h.setting("Appearance").as_deref() == Some("dark")));
    assert!(wait(5, || h.setting("Accent").as_deref() == Some("violet")));
}

#[test]
fn quit_removes_the_tray_icon_and_ends_the_app() {
    let mut h = Harness::new("quit");
    h.launch(&["--add"]);
    assert!(wait(10, || h.tray.messages().first() == Some(&0)), "tray: {:?}", h.tray.messages());
    // Closing the window the usual ways doesn't quit.
    unsafe {
        let main = h.window(h.pid(), "AccountSwitcherTray").unwrap();
        PostMessageW(Some(main), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO));
    h.type_into(2, "made-up-4");
    h.press("Back from Add account");
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    h.press("Settings");
    assert!(wait(5, || h.has("Quit AccountSwitcher")));
    h.press("Quit AccountSwitcher");
    let app = h.app.as_ref().unwrap();
    assert!(app.wait(Duration::from_secs(10)), "the app didn't end");
    assert_eq!(app.exit_code(), Some(0));
    assert_eq!(h.tray.messages().last(), Some(&2), "the tray icon was left behind: {:?}", h.tray.messages());
}

// ---- Installing and updating ------------------------------------------------------------------

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// A throwaway release key: (public key as the app takes it, a signer).
struct Key(BCRYPT_KEY_HANDLE);

impl Key {
    fn new() -> Key {
        unsafe {
            let mut alg = BCRYPT_ALG_HANDLE::default();
            BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_ECDSA_P256_ALGORITHM,
                None,
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
            .ok()
            .unwrap();
            let mut key = BCRYPT_KEY_HANDLE::default();
            BCryptGenerateKeyPair(alg, &mut key, 256, 0).ok().unwrap();
            BCryptFinalizeKeyPair(key, 0).ok().unwrap();
            Key(key)
        }
    }

    fn public(&self) -> String {
        let mut blob = vec![0u8; 256];
        let mut len = 0u32;
        unsafe { BCryptExportKey(self.0, None, BCRYPT_ECCPUBLIC_BLOB, Some(&mut blob), &mut len, 0).ok().unwrap() };
        base64(&blob[..len as usize])
    }

    fn sign(&self, data: &[u8]) -> String {
        let hash = update::sha256(data).unwrap();
        let mut sig = vec![0u8; 64];
        let mut len = 0u32;
        unsafe { BCryptSignHash(self.0, None, &hash, Some(&mut sig), &mut len, BCRYPT_FLAGS(0)).ok().unwrap() };
        base64(&sig[..len as usize])
    }
}

/// This build with its version resource changed to `v`, standing in for a newer release.
fn build_as(v: Version) -> Vec<u8> {
    let mut exe = std::fs::read(APP).unwrap();
    let at = exe.windows(4).position(|w| w == [0xBD, 0x04, 0xEF, 0xFE]).expect("VS_FIXEDFILEINFO");
    let ms = ((v.0 as u32) << 16 | v.1 as u32).to_le_bytes();
    let ls = ((v.2 as u32) << 16).to_le_bytes();
    exe[at + 8..at + 12].copy_from_slice(&ms);
    exe[at + 12..at + 16].copy_from_slice(&ls);
    exe
}

/// A release feed in `dir`, as GitHub would describe it, signed by `key`. `minimum`: the version
/// its signed list says every older copy must update from (release.ps1 -Mandatory sets it to `v`).
fn publish(dir: &Path, v: Version, exe: &[u8], key: &Key, minimum: Option<Version>) {
    std::fs::create_dir_all(dir).unwrap();
    let name = update::exe_name(v);
    let hash = update::hex(&update::sha256(exe).unwrap());
    let mut sums = format!("{hash} *{name}\n");
    if let Some(m) = minimum {
        sums += &format!("{}{m}\n", update::MINIMUM_LINE);
    }
    let sig = key.sign(sums.as_bytes()) + "\n";
    std::fs::write(dir.join(&name), exe).unwrap();
    std::fs::write(dir.join("SHA256SUMS.txt"), &sums).unwrap();
    std::fs::write(dir.join("SHA256SUMS.txt.sig"), &sig).unwrap();
    let base = format!("https://github.com/{}/releases/download/v{v}/", update::REPOSITORY);
    let asset = |n: &str, size: usize, digest: Option<&str>| {
        let d = digest.map(|d| format!(", \"digest\": \"sha256:{d}\"")).unwrap_or_default();
        format!(
            "{{\"name\": {}, \"state\": \"uploaded\", \"size\": {size}, \"browser_download_url\": {}{d}}}",
            js(n),
            js(&format!("{base}{n}"))
        )
    };
    let json = format!(
        "{{\"tag_name\": \"v{v}\", \"draft\": false, \"prerelease\": false, \"html_url\": \"https://github.com/{}/releases/tag/v{v}\", \"assets\": [{}, {}, {}]}}",
        update::REPOSITORY,
        asset(&name, exe.len(), Some(&hash)),
        asset("SHA256SUMS.txt", sums.len(), None),
        asset("SHA256SUMS.txt.sig", sig.len(), None),
    );
    std::fs::write(dir.join("latest.json"), json).unwrap();
}

fn next(v: Version) -> Version {
    Version(v.0, v.1 + 1, 0)
}

/// Installs this build into the test's install folder and points the app at a feed.
fn installed(h: &mut Harness, key: &Key) -> PathBuf {
    let dir = h.root.join("install");
    let exe = dir.join("accountswitcher.exe");
    copy(APP, &exe);
    h.set_env("ACCOUNTSWITCHER_INSTALL_DIR", &dir.display().to_string());
    h.set_env("ACCOUNTSWITCHER_UPDATE_FEED", &h.root.join("feed").display().to_string());
    h.set_env("ACCOUNTSWITCHER_UPDATE_KEY", &key.public());
    exe
}

/// The copy running from `exe` other than `pid`, once there is one.
fn restarted(h: &mut Harness, exe: &Path, pid: u32) -> Option<u32> {
    let mut found = None;
    wait(20, || {
        found = h.copy_running_from(exe).filter(|p| *p != pid);
        found.is_some()
    });
    found
}

#[test]
fn installs_a_mandatory_release_in_the_background_soon_after_it_is_published() {
    let mut h = Harness::new("update");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let child = h.spawn(&exe, &[]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.window(pid, "AccountSwitcherPanel").is_some()));
    // Nothing released yet; then a mandatory release appears while the app runs, with nobody
    // touching it.
    std::thread::sleep(Duration::from_secs(2));
    let new = next(Version::current());
    let build = build_as(new);
    publish(&h.root.join("feed"), new, &build, &key, Some(new));
    assert!(h.app.as_ref().unwrap().wait(Duration::from_secs(30)), "the old copy didn't make way");
    let restarted = restarted(&mut h, &exe, pid).expect("the updated copy didn't start");
    assert_eq!(update::file_version(&exe), Some(new));
    assert_eq!(std::fs::read(&exe).unwrap(), build);
    let panel = h.window(restarted, "AccountSwitcherPanel").expect("the updated copy's panel");
    assert!(!unsafe { IsWindowVisible(panel) }.as_bool(), "a background update opened the panel");
    assert!(wait(10, || !exe.with_extension("exe.old").exists()), "the replaced copy was left behind");
    assert!(h.quit_copy(restarted));
}

#[test]
fn waits_until_the_panel_is_closed_to_restart_into_an_update() {
    let mut h = Harness::new("updatewait");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &key, Some(new));
    let child = h.spawn(&exe, &["--open"]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    // The new version is put in place, but the copy in use keeps running.
    assert!(wait(20, || update::file_version(&exe) == Some(new)), "the update wasn't installed");
    std::thread::sleep(Duration::from_secs(3));
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "it restarted while the panel was open");
    h.key(0x1B); // Escape closes the panel
    assert!(h.app.as_ref().unwrap().wait(Duration::from_secs(20)), "it didn't restart once the panel closed");
    let restarted = restarted(&mut h, &exe, pid).expect("the updated copy didn't start");
    assert!(h.quit_copy(restarted));
}

#[test]
fn a_release_that_isnt_mandatory_is_installed_only_when_asked() {
    let mut h = Harness::new("optional");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    // The newest mandatory version is the one already running, as when release.ps1 carries the
    // previous minimum over to a release made without -Mandatory.
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &key, Some(Version::current()));
    let before = std::fs::read(&exe).unwrap();
    let child = h.spawn(&exe, &["--settings"]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(std::fs::read(&exe).unwrap(), before, "a release that isn't mandatory installed itself");
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "the app restarted");
    // Clicking the version installs it.
    let check = format!("Version {}. Check for updates", Version::current());
    assert!(wait(10, || h.has(&check)), "{:?}", h.names());
    h.press(&check);
    assert!(h.app.as_ref().unwrap().wait(Duration::from_secs(30)), "asking didn't install it");
    let restarted = restarted(&mut h, &exe, pid).expect("the updated copy didn't start");
    assert_eq!(update::file_version(&exe), Some(new));
    assert!(h.quit_copy(restarted));
}

#[test]
fn refuses_an_update_signed_by_another_key() {
    let mut h = Harness::new("badsig");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    // Even one that says it is mandatory.
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &Key::new(), Some(new));
    let before = std::fs::read(&exe).unwrap();
    let child = h.spawn(&exe, &["--settings"]);
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    // The background check refuses it quietly; asking shows why.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(std::fs::read(&exe).unwrap(), before, "the installed copy changed");
    let check = format!("Version {}. Check for updates", Version::current());
    assert!(wait(10, || h.has(&check)), "{:?}", h.names());
    h.press(&check);
    assert!(wait(20, || h.status().contains("couldn't be verified")), "status: {:?}", h.status());
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "the app quit");
    assert_eq!(std::fs::read(&exe).unwrap(), before, "the installed copy changed");
}

#[test]
fn says_when_it_is_up_to_date() {
    let mut h = Harness::new("current");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    publish(&h.root.join("feed"), Version::current(), &std::fs::read(APP).unwrap(), &key, None);
    let child = h.spawn(&exe, &["--settings"]);
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    let check = format!("Version {}. Check for updates", Version::current());
    assert!(wait(10, || h.has(&check)), "{:?}", h.names());
    h.press(&check);
    let done = format!("Version {}, up to date. Check for updates", Version::current());
    assert!(wait(20, || h.has(&done)), "{:?}", h.names());
    assert!(!h.names().iter().any(|n| n.starts_with("Update to")));
}

#[test]
fn a_downloaded_copy_installs_itself() {
    let mut h = Harness::new("selfinstall");
    let download = h.root.join(r"Downloads\AccountSwitcher-download.exe");
    copy(APP, &download);
    // Files in the download folder named like DLLs the app uses are never loaded.
    for dll in ["version.dll", "winhttp.dll", "dwrite.dll", "propsys.dll", "VCRUNTIME140.dll"] {
        std::fs::write(download.with_file_name(dll), b"not a DLL").unwrap();
    }
    let dir = h.root.join("install");
    h.set_env("ACCOUNTSWITCHER_INSTALL_DIR", &dir.display().to_string());
    let first = h.spawn(&download, &[]);
    assert!(first.wait(Duration::from_secs(20)), "the downloaded copy kept running");
    assert_eq!(first.exit_code(), Some(0));
    let exe = dir.join("accountswitcher.exe");
    let mut pid = None;
    assert!(wait(20, || {
        pid = h.copy_running_from(&exe);
        pid.is_some()
    }));
    assert_eq!(std::fs::read(&exe).unwrap(), std::fs::read(APP).unwrap());
    assert!(h.quit_copy(pid.unwrap()));
}

#[test]
fn a_second_start_opens_the_running_copy() {
    let mut h = Harness::new("second");
    h.launch(&[]);
    assert!(!h.panel_open());
    let second = h.spawn(Path::new(APP), &[]);
    assert!(second.wait(Duration::from_secs(10)));
    assert_eq!(second.exit_code(), Some(0));
    assert!(wait(10, || h.panel_open()));
}
