// e2e: the real debug build on a hidden desktop, with only the Riot Client faked (tests/bin/fakeriot.rs).
//! End-to-end tests: the real app (debug build) driven the way a person or a screen reader would,
//! against a stand-in Riot Client.
//!
//! Each test runs the app on its own hidden desktop, so nothing appears on screen or takes focus,
//! under its own test profile: its own Credential Manager prefix, registry key, startup entry and
//! Riot records, so the user's accounts, settings and games are never seen or touched. A fake
//! taskbar on that desktop receives the tray icon. The panel is read and pressed through the
//! accessibility interface (MSAA) it gives screen readers; mouse and keys are posted to it.

// A release build ignores the test profile, so its launches would install over the user's copy.
#[cfg(not(debug_assertions))]
compile_error!("The end-to-end tests run only on a debug build: use `cargo test`, not `cargo test --release`.");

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
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS,
};
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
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

    /// Opens the panel by clicking the tray icon, as the shell reports it (NIN_SELECT). A click
    /// just after the panel closed is ignored, so it clicks until the panel is open.
    fn open_by_tray(&self) -> bool {
        let main = self.window(self.pid(), "AccountSwitcherTray").expect("main window");
        wait(10, || {
            self.panel_open() || {
                unsafe { PostMessageW(Some(main), WM_APP + 1, WPARAM(0), LPARAM(0x400)).unwrap() };
                std::thread::sleep(Duration::from_millis(400));
                self.panel_open()
            }
        })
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

    /// Opens the launch menu and chooses `game` in it.
    fn choose_launch(&self, game: &str) {
        let item = format!("Launch after sign-in: {game}");
        self.press("Launch after sign-in");
        assert!(wait(5, || self.has(&item)), "no {item:?} in {:?}", self.names());
        self.press(&item);
        assert!(wait(5, || !self.has(&item)), "the launch menu stayed open");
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

    fn double_click(&self, at: (i32, i32)) {
        for (msg, buttons) in [(WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
            self.mouse(msg, at, buttons);
        }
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
                accountswitcher::procs::close(&[p], Duration::ZERO, || false);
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

    // What opens after sign-in is one button showing the choice; its menu lists them all.
    assert_eq!(h.control("Launch after sign-in").expect("launch button").2, "League of Legends");
    assert!(!h.has("Launch after sign-in: Valorant"), "the menu is closed until opened");
    h.press("Launch after sign-in");
    assert!(wait(5, || h.has("Launch after sign-in: Valorant")));
    let launch: Vec<(String, bool)> = h
        .controls()
        .into_iter()
        .filter(|c| c.1.starts_with("Launch after sign-in: "))
        .map(|c| (c.1, c.3 & STATE_SELECTED != 0))
        .collect();
    let want = ["Riot Client", "Valorant", "League of Legends", "Teamfight Tactics"];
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

    // Choosing a game is saved, and closes the menu.
    h.press("Back from Add account");
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    assert!(!h.has("Launch after sign-in: Valorant"), "a new view starts with the menu closed");
    h.choose_launch("Valorant");
    assert!(wait(5, || h.setting("LaunchAfterSignIn").as_deref() == Some("valorant.live")));
    assert!(wait(5, || !h.has("Launch after sign-in: Valorant")), "the menu stayed open");
    assert_eq!(h.control("Launch after sign-in").unwrap().2, "Valorant");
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
    h.type_into(2, "PÃƒÂ¤sswÃƒÂ¶rd Ã¢Å“â€œ &<>\"' x");
    h.press("Save");
    assert!(wait(5, || h.status().contains("already")), "status: {:?}", h.status());
    h.type_into(0, "Daily");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to Daily")), "{:?}", h.names());
    let store = h.store();
    assert_eq!(store.username("Daily").as_deref(), Some("sample-daily"));
    let saved = store.password("Daily").unwrap();
    assert_eq!(String::from_utf16(saved.as_wide()).unwrap(), "PÃƒÂ¤sswÃƒÂ¶rd Ã¢Å“â€œ &<>\"' x");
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
    assert_eq!(String::from_utf16(kept.as_wide()).unwrap(), "PÃƒÂ¤sswÃƒÂ¶rd Ã¢Å“â€œ &<>\"' x");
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
fn a_session_kept_by_stay_signed_in_is_forgotten_so_the_chosen_account_signs_in() {
    let mut h = Harness::new("remembered");
    h.add_account("Daily", "sample-daily", "made-up-1");
    // The client's private settings as v144 leaves them after a sign-in with "Stay signed in"
    // ticked (values invented): the saved session, then the device id Riot knows this PC by.
    let settings = h.root.join("RiotGamesPrivateSettings.yaml");
    let device = "rso-authenticator:\r\n    tdid:\r\n        name: \"tdid\"\r\n        value: \"sample-device-id\"\r\n";
    let saved = "psl:\r\n    authorization:\r\n        riot-client: \"session-of-sample-other\"\r\n";
    std::fs::write(&settings, format!("{saved}{device}")).unwrap();
    h.set_env("ACCOUNTSWITCHER_RIOT_SETTINGS", &settings.display().to_string());
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "the client signed straight back in");
    assert_eq!(h.record("signin.txt").trim(), "submitted|sample-daily|made-up-1|remember=false");
    assert!(!h.record("client.txt").contains("restored"));
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), device, "only the saved session goes");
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

// Windows' own Credential Manager can save a credential with no password; the app never does.
#[test]
fn an_account_with_a_blank_password_asks_for_one_and_leaves_the_game_running() {
    let mut h = Harness::new("blankpassword");
    h.add_account("Daily", "sample-daily", "");
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    let says = "\u{201C}Daily\u{201D} has no saved password. Edit it to add one.";
    assert!(wait(20, || h.open_by_tray() && h.status() == says), "status: {:?}", h.status());
    assert!(!game.wait(Duration::ZERO), "the game was closed for a switch that couldn't work");
    assert_eq!(h.record("services.txt"), "", "the client was started");

    // Editing can't keep a password that isn't there.
    h.press("Edit Daily");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    h.press("Save");
    assert!(wait(5, || h.status() == "Enter the password."), "status: {:?}", h.status());
    h.type_into(2, "made-up-1");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to Daily")), "{:?}", h.names());
    h.press("Sign in to Daily");
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
    assert_eq!(h.record("signin.txt").trim(), "submitted|sample-daily|made-up-1|remember=false");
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
    assert_eq!(h.status(), "Close Valorant?");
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
    assert_ne!(
        h.control("Edit Daily").unwrap().3 & STATE_SYSTEM_UNAVAILABLE.0 as i32,
        0,
        "the account signing in was editable"
    );
    assert!(h.status().contains("Signing in to Daily"));
    // Nor can it be moved by keys. The switch can be stopped, and Quit stays on (it stops it too).
    assert!(h.has("Stop signing in to Daily"));
    h.focus("Edit Smurf");
    h.alt_key(0x26); // Up
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.account_order(), ["Daily", "Smurf"], "an account moved during a switch");
    h.press("Settings");
    assert!(wait(5, || h.view().as_deref() == Some("Settings")));
    assert_eq!(h.control("Quit AccountSwitcher").unwrap().3 & STATE_SYSTEM_UNAVAILABLE.0 as i32, 0, "Quit was off");
    assert!(wait(60, || !h.record("signin.txt").is_empty()));
}

/// Starts a switch to Daily against a stand-in client that shows its window and then stops
/// answering, and opens the panel again while the switch waits on it.
fn switch_into_a_hung_client(h: &mut Harness) {
    std::fs::write(h.root.join(r"record\mode.txt"), "hang").unwrap();
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()));
    assert!(wait(30, || h.record("client.txt").contains("hung")), "the stand-in client didn't start");
    std::thread::sleep(Duration::from_secs(1));
    // Starting the app again opens the running copy's panel.
    assert!(h.spawn(Path::new(APP), &[]).wait(Duration::from_secs(10)));
    assert!(wait(10, || h.panel_open()));
    assert!(h.status().contains("Signing in to Daily"), "{}", h.status());
}

#[test]
fn a_sign_in_stuck_on_a_client_that_stopped_answering_can_be_stopped() {
    let mut h = Harness::new("stop");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    h.set_string("AccountTags", "Daily\tVAL");
    h.set_string("LaunchAfterSignIn", "valorant.live");
    switch_into_a_hung_client(&mut h);
    // Choosing a game the account isn't tagged for keeps it listed while it signs in, Stop and all.
    h.choose_launch("League of Legends");
    assert_eq!(h.account_order(), ["Daily", "Smurf"]);
    h.press("Stop signing in to Daily");
    assert!(wait(2, || !h.status().contains("Signing in")), "still signing in: {}", h.status());
    // Stopped, it is filtered out again like any account not tagged for the game.
    assert!(wait(5, || h.account_order() == ["Smurf"]), "{:?}", h.account_order());
    assert!(!h.has("Stop signing in to Daily"));
    h.choose_launch("Riot Client");
    let off = |name: &str| h.control(name).unwrap().3 & STATE_SYSTEM_UNAVAILABLE.0 as i32 != 0;
    assert!(!off("Sign in to Daily") && !off("Sign in to Smurf") && !off("Edit Daily"));
    // Another switch works, and the stopped one neither fills anything in nor reports back.
    std::fs::write(h.root.join(r"record\mode.txt"), "").unwrap();
    h.press("Sign in to Smurf");
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(h.record("signin.txt").trim(), "submitted|sample-alt|made-up-2|remember=false");
    assert!(wait(10, || h.setting("LastAccount").as_deref() == Some("Smurf")));
    assert!(h.spawn(Path::new(APP), &[]).wait(Duration::from_secs(10)));
    assert!(wait(10, || h.panel_open()));
    assert_eq!(h.status(), "", "the stopped switch reported back");
}

/// Starts the app again, which opens the running copy's panel.
fn open_running_copy(h: &Harness) {
    assert!(h.spawn(Path::new(APP), &[]).wait(Duration::from_secs(10)));
    assert!(wait(10, || h.panel_open()));
}

#[test]
fn stopping_a_switch_spares_a_game_that_is_still_closing() {
    let mut h = Harness::new("stopgame");
    h.add_account("Daily", "sample-daily", "made-up-1");
    std::fs::write(h.root.join(r"record\mode.txt"), "keeps-open").unwrap();
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    assert!(wait(10, || !h.desktop.windows_of(game.pid).is_empty()));
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(10, || !h.record("closed.txt").is_empty()), "the game wasn't asked to close");
    open_running_copy(&h);
    h.press("Stop signing in to Daily");
    // Longer than a game is given to close by itself.
    assert!(!game.wait(Duration::from_secs(10)), "the game was ended although the switch was stopped");
    assert_eq!(h.record("services.txt"), "", "the client was started anyway");
    // Not stopped, a switch still ends a game that doesn't close.
    h.press("Sign in to Daily");
    assert!(game.wait(Duration::from_secs(20)), "the game is still running");
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
}

#[test]
fn stop_holds_while_the_client_is_slow_to_show_its_sign_in_button() {
    let mut h = Harness::new("stoplate");
    h.add_account("Daily", "sample-daily", "made-up-1");
    std::fs::write(h.root.join(r"record\mode.txt"), "slow slow-button").unwrap();
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()));
    open_running_copy(&h);
    assert!(wait(40, || h.record("client.txt").contains("button")), "the form wasn't filled in");
    h.press("Stop signing in to Daily");
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(h.record("signin.txt"), "", "it signed in after Stop");
}

#[test]
fn quit_ends_the_app_while_a_sign_in_is_stuck() {
    let mut h = Harness::new("quitstuck");
    h.add_account("Daily", "sample-daily", "made-up-1");
    switch_into_a_hung_client(&mut h);
    h.press("Settings");
    assert!(wait(5, || h.has("Quit AccountSwitcher")));
    h.press("Quit AccountSwitcher");
    let app = h.app.as_ref().unwrap();
    assert!(app.wait(Duration::from_secs(10)), "the app didn't end");
    assert_eq!(app.exit_code(), Some(0));
    assert_eq!(h.tray.messages().last(), Some(&2), "the tray icon was left behind: {:?}", h.tray.messages());
    assert_eq!(h.record("signin.txt"), "", "something was filled in");
}

#[test]
fn a_double_click_acts_once_and_never_on_the_page_it_opens() {
    let mut h = Harness::new("dblclick");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.launch(&["--settings"]);
    assert!(wait(5, || h.view().as_deref() == Some("Settings")));
    // Back sits where the account list's first row appears.
    h.double_click(h.centre("Back from Settings"));
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    std::thread::sleep(Duration::from_secs(2));
    assert!(h.panel_open(), "the second click signed in to the first account");
    assert_eq!(h.record("signin.txt"), "");

    // Remove asks once; a double-click is still one press.
    h.press("Edit Daily");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    let remove = h.centre("Remove \u{201C}Daily\u{201D}");
    h.double_click(remove);
    assert!(wait(5, || h.has("Click again to remove \u{201C}Daily\u{201D}")));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(h.store().list().len(), 1, "a double-click removed the account");
    // A second, separate click does.
    h.mouse(WM_LBUTTONDOWN, remove, 1);
    h.mouse(WM_LBUTTONUP, remove, 0);
    assert!(wait(5, || h.store().list().is_empty()));
}

#[test]
fn a_double_click_on_a_menu_never_reaches_what_it_covered() {
    let mut h = Harness::new("dblmenu");
    for name in ["Alpha", "Bravo", "Charlie", "Delta"] {
        h.add_account(name, &format!("sample-{}", name.to_lowercase()), "made-up-1");
    }
    h.launch(&["--open"]);
    let (menu, item) = ("Launch after sign-in", "Launch after sign-in: Valorant");
    assert!(wait(5, || h.has(menu)));
    let row = h.centre("Sign in to Alpha");
    let no_switch = |what: &str| {
        std::thread::sleep(Duration::from_secs(2));
        assert!(h.panel_open() && h.status().is_empty(), "{what} signed in to an account: {:?}", h.status());
        assert_eq!(h.record("client.txt"), "", "{what} started the client");
    };
    // The button that opens the menu: it opens once and stays.
    h.double_click(h.centre(menu));
    std::thread::sleep(Duration::from_secs(1));
    assert!(h.has(item), "the second click closed the menu again");
    // An item: chosen, and the account it covered is left alone.
    h.double_click(h.centre(item));
    assert!(wait(5, || !h.has(item)));
    no_switch("a double-click on a menu item");
    assert_eq!(h.control(menu).unwrap().2, "Valorant");
    // Outside the menu: that only closes it.
    h.press(menu);
    assert!(wait(5, || h.has(item)));
    std::thread::sleep(Duration::from_secs(1));
    h.double_click(row);
    assert!(wait(5, || !h.has(item)));
    no_switch("a double-click beside the menu");
}

#[test]
fn a_double_click_on_stop_only_stops() {
    let mut h = Harness::new("dblstop");
    h.add_account("Daily", "sample-daily", "made-up-1");
    switch_into_a_hung_client(&mut h);
    // Stop covers the place where the row's edit button comes back.
    h.double_click(h.centre("Edit Daily"));
    assert!(wait(5, || !h.has("Stop signing in to Daily")), "the switch wasn't stopped");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(h.view().as_deref(), Some("AccountSwitcher"), "the second click opened another page");
}

#[test]
fn a_quick_click_elsewhere_on_a_page_just_opened_counts() {
    let mut h = Harness::new("quickclick");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.launch(&["--settings"]);
    assert!(wait(5, || h.has("Usernames")));
    std::thread::sleep(Duration::from_secs(1));
    let usernames = h.centre("Usernames");
    let ticked = || h.control("Usernames").map(|c| c.3 & STATE_SYSTEM_CHECKED as i32 != 0);
    let before = ticked().unwrap();
    h.press("Back from Settings");
    assert!(wait(5, || h.has("Settings")));
    std::thread::sleep(Duration::from_secs(1));
    for at in [h.centre("Settings"), usernames] {
        h.mouse(WM_LBUTTONDOWN, at, 1);
        h.mouse(WM_LBUTTONUP, at, 0);
    }
    assert!(wait(3, || ticked() == Some(!before)), "the second click did nothing: {:?}", h.names());
}

#[test]
fn a_settings_file_held_for_a_moment_doesnt_stop_the_switch() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new("brieflock");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let settings = h.root.join("RiotGamesPrivateSettings.yaml");
    std::fs::write(&settings, "psl:\r\n    authorization:\r\n        riot-client: \"session-of-sample-other\"\r\n")
        .unwrap();
    h.set_env("ACCOUNTSWITCHER_RIOT_SETTINGS", &settings.display().to_string());
    // The switch reads the file as soon as this client has ended.
    let client = h.spawn(&h.root.join(r"Riot Games\Riot Client\Riot Client.exe"), &[]);
    assert!(wait(10, || h.record("client.txt").contains("restored")));
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&settings).unwrap();
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(client.wait(Duration::from_secs(20)), "the old client is still running");
    std::thread::sleep(Duration::from_millis(700));
    drop(held);
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
    assert!(h.record("signin.txt").starts_with("submitted|sample-daily|"), "{}", h.record("signin.txt"));
}

#[test]
fn a_saved_session_that_cant_be_read_stops_the_switch() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new("stuck");
    h.add_account("Daily", "sample-daily", "made-up-1");
    let settings = h.root.join("RiotGamesPrivateSettings.yaml");
    std::fs::write(&settings, "psl:\r\n    authorization:\r\n        riot-client: \"session-of-sample-other\"\r\n")
        .unwrap();
    h.set_env("ACCOUNTSWITCHER_RIOT_SETTINGS", &settings.display().to_string());
    // Something else (an antivirus scan, say) holds the file with no sharing.
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&settings).unwrap();
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()));
    std::thread::sleep(Duration::from_secs(3));
    h.reopen();
    assert!(
        wait(20, || h.status().contains("Couldn't sign the Riot Client out")),
        "status: {:?}, signed in: {:?}",
        h.status(),
        h.record("signin.txt")
    );
    assert_eq!(h.record("signin.txt"), "", "it signed in to whoever the client remembered");
    assert_eq!(h.record("services.txt"), "", "the client was started anyway");
    drop(held);
}

#[test]
fn an_earlier_switchs_error_doesnt_come_back_after_one_works() {
    let mut h = Harness::new("staleerror");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    // The first sign-in fails late, while Settings is open: a game starts before the form shows.
    h.set_env("FAKERIOT_MODE", "slow");
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()));
    h.reopen();
    h.press("Settings");
    assert!(wait(5, || h.view().as_deref() == Some("Settings")));
    let game = h.spawn(&h.root.join(r"Riot Games\VALORANT\live\FakeGame.exe"), &[]);
    // The switch ends when it finds the form and the game beside it.
    assert!(wait(30, || h.record("client.txt").contains("shown")), "the stand-in client didn't start");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(h.record("signin.txt"), "");
    game.kill();
    assert!(game.wait(Duration::from_secs(10)));
    h.press("Back from Settings");
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    h.press("Sign in to Smurf");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "the second switch didn't sign in");
    assert!(wait(10, || h.setting("LastAccount").as_deref() == Some("Smurf")));
    h.reopen();
    assert_eq!(h.status(), "", "the first switch's error came back");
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
        self.deceive_in(r"Downloads\DÃƒÂ©ceive 1.18")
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
        ("Sign in to Daily", Some("Riot Client"), "RiotClient", ""),
    ];
    for (i, (account, game, args, launch)) in rounds.iter().enumerate() {
        if i > 0 {
            h.reopen();
        }
        if let Some(game) = game {
            h.choose_launch(game);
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

    // Cancelling changes nothing. While the dialog is up, the panel says where the choice is made.
    h.press("Deceive");
    let dialog = h.open_dialog();
    assert!(h.open_by_tray(), "the panel didn't open");
    assert!(wait(5, || h.status() == "Choose Deceive in the open window."), "{:?}", h.status());
    unsafe { PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0)).unwrap() }; // IDCANCEL
    assert!(wait(10, || h.panel_open() && h.view().as_deref() == Some("AccountSwitcher")), "the list didn't come back");
    assert!(!h.deceive_on());
    assert_eq!(h.setting("UseDeceive"), None);

    let refused = [
        (&notes, "isn't Deceive"),
        (&impostor, "isn't Deceive"),
        (&altered, "Not an official Deceive, or too old to check. Get the latest from GitHub and choose it."),
    ];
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
fn a_form_opened_while_choosing_deceive_keeps_what_was_typed() {
    let mut h = Harness::new("deceiveform");
    let deceive = h.deceive();
    h.launch(&["--open"]);
    // Once cancelling the dialog, once choosing: the form stays either way, password included.
    for (nickname, choose) in [("Daily", false), ("Smurf", true)] {
        h.press("Settings");
        assert!(wait(5, || h.has("Choose Deceive")), "{:?}", h.names());
        h.press("Choose Deceive");
        let dialog = h.open_dialog();
        // The panel closes as the dialog comes up.
        let settled = || !h.panel_open() && unsafe { IsWindowVisible(dialog) }.as_bool();
        assert!(wait(10, settled), "the panel stayed open");
        assert!(h.open_by_tray(), "the panel didn't open");
        h.press("Add account");
        assert!(wait(5, || h.view().as_deref() == Some("Add account")));
        h.type_into(0, nickname);
        h.type_into(1, "sample-user");
        h.type_into(2, "made-up-1");
        if choose {
            h.choose_in_dialog(dialog, &deceive);
            assert!(wait(10, || h.setting("UseDeceive").as_deref() == Some("1")), "Deceive wasn't kept");
        } else {
            unsafe { PostMessageW(Some(dialog), WM_COMMAND, WPARAM(2), LPARAM(0)).unwrap() }; // IDCANCEL
            assert!(wait(10, || !h.dialog_up()), "the dialog stayed open");
            std::thread::sleep(Duration::from_millis(500));
        }
        assert!(wait(5, || h.panel_open()));
        assert_eq!(h.view().as_deref(), Some("Add account"), "the form was dropped");
        assert_eq!((h.text_of(0).as_str(), h.text_of(1).as_str()), (nickname, "sample-user"));
        h.press("Save");
        assert!(wait(5, || h.has(&format!("Sign in to {nickname}"))), "status: {:?}", h.status());
        let saved = h.store().password(nickname).expect("no password saved");
        assert_eq!(String::from_utf16(saved.as_wide()).unwrap(), "made-up-1");
    }
    assert!(h.deceive_on());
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
    // Its value says it is chosen, with the version read from the copy (the stand-in is 1.18.0).
    assert!(wait(5, || h.control("Choose Deceive").is_some_and(|c| c.2 == "Chosen, version 1.18.0")));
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
        h.status().contains("Deceive is running, so switching would show you online. Tick Deceive or close it.")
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
        h.status().contains("Deceive is running, so switching would show you online. Tick Deceive or close it.")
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

// ---- Tags ------------------------------------------------------------------------------------

impl Harness {
    /// The form's tag for `game` is ticked.
    fn tag_on(&self, game: &str) -> bool {
        self.control(game).unwrap_or_else(|| panic!("no tag {game:?} in {:?}", self.names())).3 & STATE_CHECKED != 0
    }
}

#[test]
fn the_chosen_game_lists_only_its_tagged_accounts_and_untagged_ones() {
    let mut h = Harness::new("tags");
    for (nickname, username) in
        [("Alpha", "sample-a"), ("Bravo", "sample-b"), ("Charlie", "sample-c"), ("Delta", "sample-d")]
    {
        h.add_account(nickname, username, "made-up");
    }
    h.set_string("AccountTags", "Alpha\tVAL\nBravo\tLOL\nCharlie\tVAL LOL");
    h.launch(&["--open"]);
    let all = ["Alpha", "Bravo", "Charlie", "Delta"];
    assert_eq!(h.account_order(), all, "the Riot Client alone lists every account");
    for (game, shown) in [
        ("Valorant", &["Alpha", "Charlie", "Delta"][..]),
        ("League of Legends", &["Bravo", "Charlie", "Delta"]),
        ("Teamfight Tactics", &["Delta"]),
        ("Riot Client", &all),
    ] {
        h.choose_launch(game);
        assert!(wait(5, || h.account_order() == shown), "{game}: {:?}", h.account_order());
    }

    // Tagging an account in the form moves it out of the games it isn't tagged for.
    h.choose_launch("Valorant");
    h.press("Edit Delta");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    assert!(!h.tag_on("Valorant") && !h.tag_on("League of Legends"), "Delta has no tags");
    h.press("League of Legends");
    assert!(wait(5, || h.tag_on("League of Legends")));
    h.press("Save");
    assert!(wait(5, || h.account_order() == ["Alpha", "Charlie"]), "{:?}", h.account_order());
    assert!(h.setting("AccountTags").unwrap().lines().any(|l| l == "Delta\tLOL"));

    // A new account starts tagged for the game chosen, and its tags can be cleared.
    h.press("Add account");
    assert!(wait(5, || h.view().as_deref() == Some("Add account")));
    assert!(h.tag_on("Valorant") && !h.tag_on("Teamfight Tactics"));
    h.type_into(0, "Echo");
    h.type_into(1, "sample-e");
    h.type_into(2, "made-up");
    h.press("Save");
    assert!(wait(5, || h.account_order() == ["Alpha", "Charlie", "Echo"]), "{:?}", h.account_order());
    h.press("Edit Charlie");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    h.press("Valorant");
    h.press("League of Legends");
    assert!(wait(5, || !h.tag_on("Valorant") && !h.tag_on("League of Legends")));
    h.press("Save");
    assert!(wait(5, || h.view().as_deref() == Some("AccountSwitcher")));
    h.choose_launch("Teamfight Tactics");
    assert!(wait(5, || h.account_order() == ["Charlie"]), "untagged again: {:?}", h.account_order());

    // Tags go with a renamed account, and a removed account's tags go with it.
    h.choose_launch("Valorant");
    h.press("Edit Alpha");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    h.type_into(0, "Alpha two");
    h.press("Save");
    assert!(wait(5, || h.account_order() == ["Alpha two", "Charlie", "Echo"]), "{:?}", h.account_order());
    h.press("Edit Echo");
    assert!(wait(5, || h.has("Remove \u{201C}Echo\u{201D}")));
    h.press("Remove \u{201C}Echo\u{201D}");
    h.press("Click again to remove \u{201C}Echo\u{201D}");
    assert!(wait(5, || h.account_order() == ["Alpha two", "Charlie"]), "{:?}", h.account_order());
    let mut tags: Vec<String> = h.setting("AccountTags").unwrap().lines().map(String::from).collect();
    tags.sort();
    assert_eq!(tags, ["Alpha two\tVAL", "Bravo\tLOL", "Delta\tLOL"]);
}

#[test]
fn moving_an_account_in_a_narrowed_list_passes_over_the_hidden_ones() {
    let mut h = Harness::new("tagorder");
    for (nickname, username) in [("Alpha", "sample-a"), ("Bravo", "sample-b"), ("Charlie", "sample-c")] {
        h.add_account(nickname, username, "made-up");
    }
    h.set_string("AccountTags", "Alpha\tVAL\nBravo\tLOL\nCharlie\tVAL");
    h.set_string("LaunchAfterSignIn", "valorant.live");
    h.launch(&["--open"]);
    assert_eq!(h.account_order(), ["Alpha", "Charlie"]);

    // Alt+Down trades places with the next account shown, not the hidden one between.
    h.focus("Sign in to Alpha");
    h.alt_key(0x28);
    assert!(wait(5, || h.account_order() == ["Charlie", "Alpha"]), "{:?}", h.account_order());
    assert_eq!(h.setting("AccountOrder").as_deref(), Some("Bravo\nCharlie\nAlpha"));

    // Dragging lands on the rows shown, too.
    let (grip, to) = (h.centre("Move Charlie"), h.centre("Move Alpha"));
    h.mouse(WM_MOUSEMOVE, grip, 0);
    h.mouse(WM_LBUTTONDOWN, grip, 1);
    for step in 1..=6 {
        h.mouse(WM_MOUSEMOVE, (grip.0, grip.1 + (to.1 - grip.1) * step / 6), 1);
    }
    h.mouse(WM_LBUTTONUP, to, 0);
    assert!(wait(5, || h.account_order() == ["Alpha", "Charlie"]), "{:?}", h.account_order());
    assert_eq!(h.setting("AccountOrder").as_deref(), Some("Bravo\nAlpha\nCharlie"));
    h.choose_launch("Riot Client");
    assert!(wait(5, || h.account_order() == ["Bravo", "Alpha", "Charlie"]), "{:?}", h.account_order());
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
fn a_menu_keeps_the_keys_until_escape_or_a_click_outside() {
    let mut h = Harness::new("menu");
    h.launch(&["--open"]);
    let focused = || unsafe { h.accessible().and_then(|a| a.accFocus().ok()).and_then(|v| i32::try_from(&v).ok()) };
    let id = |name: &str| h.control(name).map(|c| c.0);
    // Enter opens it with focus on the choice in force.
    h.focus("Launch after sign-in");
    h.key(0x0D);
    assert!(wait(5, || h.has("Launch after sign-in: Riot Client")));
    let chosen =
        h.controls().into_iter().find(|c| c.1.starts_with("Launch after sign-in: ") && c.3 & STATE_SELECTED != 0);
    let chosen = chosen.expect("no choice selected").0;
    assert!(wait(5, || focused() == Some(chosen)));
    // The arrows stay inside it, round from the first item to the last.
    h.focus("Launch after sign-in: Riot Client");
    h.key(0x26); // Up
    assert!(wait(5, || focused() == id("Launch after sign-in: Teamfight Tactics")));
    h.key(0x28); // Down
    assert!(wait(5, || focused() == id("Launch after sign-in: Riot Client")));
    // Escape closes the menu, not the flyout, and focus goes back to its button.
    h.key(0x1B);
    assert!(wait(5, || !h.has("Launch after sign-in: Riot Client")), "the menu stayed open");
    assert!(h.panel_open(), "Escape closed the flyout instead of the menu");
    assert!(wait(5, || focused() == id("Launch after sign-in")));
    // A click outside it only closes it: what is under the pointer isn't pressed.
    h.press("Launch after sign-in");
    assert!(wait(5, || h.has("Launch after sign-in: Valorant")));
    let (x, y) = h.centre("Add account");
    let outside = (x / 8, y);
    h.mouse(WM_LBUTTONDOWN, outside, 1);
    h.mouse(WM_LBUTTONUP, outside, 0);
    assert!(wait(5, || !h.has("Launch after sign-in: Valorant")), "the menu stayed open");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.view().as_deref(), Some("AccountSwitcher"), "the click went through the menu");
    assert_eq!(h.setting("LaunchAfterSignIn"), None, "closing the menu chose something");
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
    h.press("Theme");
    assert!(wait(5, || h.has("Theme: Dark")));
    h.press("Theme: Dark");
    assert!(wait(5, || !h.has("Theme: Dark")), "the theme menu stayed open");
    h.press("Accent: Violet");
    assert!(wait(5, || h.setting("Appearance").as_deref() == Some("dark")));
    assert!(wait(5, || h.setting("Accent").as_deref() == Some("violet")));

    // All of it is still there after a restart.
    let pid = h.pid();
    assert!(h.quit_copy(pid));
    h.launch(&["--settings"]);
    let checked = |name: &str| h.control(name).unwrap().3 & STATE_CHECKED != 0;
    assert_eq!([checked("Usernames"), checked("Ask to close games"), checked("Startup")], [false, true, true]);
    assert_eq!(h.control("Theme").unwrap().2, "Dark");
    let violet = h.control("Accent: Violet").unwrap().3;
    assert!(violet & (STATE_CHECKED | STATE_SELECTED) != 0, "Violet isn't the chosen accent: {violet:#x}");
}

/// What a window shows, as BGRA pixels, and its width.
struct Picture {
    w: i32,
    h: i32,
    px: Vec<[u8; 4]>,
}

impl Picture {
    fn at(&self, x: i32, y: i32) -> [u8; 4] {
        self.px[(y * self.w + x) as usize]
    }

    /// How many pixels of `r` differ from `other`'s by enough to see.
    fn changed(&self, other: &Picture, r: RECT) -> usize {
        let seen = |x, y| (0..3).any(|i| self.at(x, y)[i].abs_diff(other.at(x, y)[i]) > 24);
        (r.top..r.bottom).flat_map(|y| (r.left..r.right).map(move |x| (x, y))).filter(|&(x, y)| seen(x, y)).count()
    }
}

impl Harness {
    fn rect(&self, window: HWND) -> RECT {
        let mut r = RECT::default();
        unsafe { GetWindowRect(window, &mut r) }.unwrap();
        r
    }

    /// The panel as it is on the screen.
    fn picture(&self) -> Picture {
        unsafe {
            let r = self.rect(self.panel());
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bmp.into());
            assert!(PrintWindow(self.panel(), dc, PRINT_WINDOW_FLAGS(2)).as_bool()); // PW_RENDERFULLCONTENT
            let _ = GdiFlush();
            let px = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (w * h) as usize).to_vec();
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            Picture { w, h, px }
        }
    }

    /// The panel's shadow, when it has one showing.
    fn shadow(&self) -> Option<HWND> {
        self.window(self.pid(), "AccountSwitcherShadow").filter(|s| unsafe { IsWindowVisible(*s) }.as_bool())
    }

    fn glass_on(&self) -> bool {
        self.control("Glass").unwrap().3 & STATE_CHECKED != 0
    }

    /// Whether the panel is see-through: the red and blue stripes a test's glass is laid over tell in it.
    fn see_through(&self) -> bool {
        let p = self.picture();
        let (mut red, mut blue) = (false, false);
        for x in 0..p.w {
            let [b, _, r, _] = p.at(x, p.h - 6);
            red |= r > b.saturating_add(20);
            blue |= b > r.saturating_add(20);
        }
        red && blue
    }
}

#[test]
fn glass_is_off_until_chosen_turns_on_and_off_at_once_and_is_remembered() {
    let mut h = Harness::new("glass");
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.launch(&["--settings"]);
    assert!(!h.glass_on(), "glass was on without being chosen");
    assert!(!h.see_through() && h.shadow().is_none());
    let place = h.rect(h.panel());

    // It keeps the keyboard: losing it is what closes the panel.
    let active = |h: &Harness| unsafe {
        let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(GetWindowThreadProcessId(h.panel(), None), &mut info).unwrap();
        info.hwndActive == h.panel()
    };
    assert!(active(&h));
    h.press("Glass");
    assert!(wait(5, || h.see_through()), "the panel didn't turn to glass");
    assert!(active(&h), "the panel lost the keyboard");
    assert!(h.glass_on() && h.setting("Glass").as_deref() == Some("1"));
    assert_eq!(h.rect(h.panel()), place, "the panel moved");
    let shadow = h.shadow().expect("no shadow around the glass");
    let style = unsafe { GetWindowLongW(shadow, GWL_EXSTYLE) } as u32;
    assert!(style & WS_EX_TRANSPARENT.0 != 0 && style & WS_EX_NOACTIVATE.0 != 0, "the shadow takes clicks or focus");
    let around = h.rect(shadow);
    assert!(around.left < place.left && around.right > place.right && around.bottom > place.bottom);

    // Every view is glass, at its own height, with the shadow following.
    for (press, view) in
        [("Back from Settings", "AccountSwitcher"), ("Add account", "Add account"), ("Cancel", "AccountSwitcher")]
    {
        let from = h.view();
        h.press(press);
        assert!(wait(5, || h.view() != from), "still on {from:?} after {press:?}");
        assert!(wait(5, || h.see_through()), "{view} isn't glass");
        assert!(wait(5, || {
            let (p, s) = (h.rect(h.panel()), h.rect(h.shadow().unwrap()));
            p.top - s.top == s.bottom - p.bottom && p.left - s.left == s.right - p.right
        }));
    }

    // Closing takes the shadow with it; opening again and a restart are still glass.
    h.key(0x1B);
    assert!(wait(5, || !h.panel_open()), "Escape didn't close it");
    assert!(wait(5, || h.shadow().is_none()), "the shadow stayed behind");
    assert!(h.open_by_tray());
    assert!(wait(5, || h.see_through() && h.shadow().is_some()), "opened again without glass");
    let pid = h.pid();
    assert!(h.quit_copy(pid));
    h.launch(&["--settings"]);
    assert!(wait(5, || h.see_through()) && h.glass_on(), "glass was forgotten");

    h.press("Glass");
    assert!(wait(5, || !h.see_through() && h.shadow().is_none()), "it stayed glass");
    assert!(active(&h), "the panel lost the keyboard");
    assert_eq!(h.setting("Glass").as_deref(), Some("0"));
}

#[test]
fn the_form_shows_what_is_typed_on_glass_and_never_the_password() {
    let mut h = Harness::new("glassform");
    h.set_dword("Glass", 1);
    h.launch(&["--open"]);
    h.press("Add account");
    assert!(wait(5, || h.view().as_deref() == Some("Add account") && h.see_through()));
    let shown = |i: i32| unsafe { IsWindowVisible(h.field(i)) }.as_bool();
    assert!(wait(5, || (0..3).all(shown)));
    let inside = |i: i32| {
        let (p, f) = (h.rect(h.panel()), h.rect(h.field(i)));
        RECT { left: f.left - p.left, top: f.top - p.top, right: f.right - p.left, bottom: f.bottom - p.top }
    };
    // A click reaches the box, and one beside the panel goes through its shadow.
    let under = |x: i32, y: i32| unsafe { WindowFromPoint(POINT { x, y }) };
    let (f, p) = (h.rect(h.field(1)), h.rect(h.panel()));
    assert_eq!(under((f.left + f.right) / 2, (f.top + f.bottom) / 2), h.field(1));
    assert_ne!(under(p.left - 3, (p.top + p.bottom) / 2), h.shadow().expect("no shadow around the glass"));
    let empty = h.picture();
    let post = |i: i32, text: &str| {
        for c in text.encode_utf16() {
            unsafe { PostMessageW(Some(h.field(i)), WM_CHAR, WPARAM(c as usize), LPARAM(1)).unwrap() };
        }
    };
    for (i, text) in [(0, "Daily"), (1, "sample-daily"), (2, "made-up-1")] {
        post(i, text);
        assert!(wait(5, || h.picture().changed(&empty, inside(i)) > 40), "box {i} doesn't show what was typed");
    }
    // The same number of other characters looks the same: only bullets are drawn.
    let bullets = h.picture();
    h.type_into(2, "9876543ab");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.picture().changed(&bullets, inside(2)), 0, "the password shows");
    // Selected text shows as selected.
    let before = h.picture();
    unsafe { SendMessageW(h.field(0), 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1))) }; // EM_SETSEL: all of it
    assert!(wait(5, || h.picture().changed(&before, inside(0)) > 100), "the selection doesn't show");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to Daily")), "status: {:?}", h.status());
    let saved = h.store().password("Daily").expect("no password saved");
    assert_eq!(String::from_utf16(saved.as_wide()).unwrap(), "9876543ab");
}

#[test]
fn a_list_longer_than_the_screen_scrolls_to_every_account() {
    let mut h = Harness::new("longlist");
    for i in 1..=60 {
        h.add_account(&format!("Account {i:02}"), &format!("sample-{i:02}"), "made-up-1");
    }
    h.launch(&["--open"]);
    assert_eq!(h.account_order().len(), 60);
    let height = || {
        let mut r = RECT::default();
        unsafe { GetClientRect(h.panel(), &mut r) }.unwrap();
        r.bottom
    };
    let on_screen = |name: &str| (0..height()).contains(&h.centre(name).1);
    let (first, last) = ("Sign in to Account 01", "Sign in to Account 60");
    assert!(on_screen(first) && !on_screen(last), "the whole list fits, so this shows nothing");
    // By keyboard, then with the wheel, and a click lands on the account under the pointer.
    h.key(0x23); // End
    assert!(wait(5, || on_screen("Settings") && !on_screen(first)), "End didn't reach the foot");
    h.key(0x24); // Home
    assert!(wait(5, || on_screen(first) && !on_screen(last)), "Home didn't go back to the top");
    for _ in 0..100 {
        h.mouse(WM_MOUSEWHEEL, (10, 10), (-120i16 as u16 as usize) << 16);
    }
    assert!(wait(5, || on_screen(last)), "the wheel didn't reach the last account");
    let at = h.centre(last);
    h.mouse(WM_LBUTTONDOWN, at, 1);
    h.mouse(WM_LBUTTONUP, at, 0);
    assert!(wait(60, || !h.record("signin.txt").is_empty()), "nothing was submitted");
    assert_eq!(h.record("signin.txt").trim(), "submitted|sample-60|made-up-1|remember=false");
}

#[test]
fn the_form_can_be_filled_in_and_saved_from_the_keyboard() {
    let mut h = Harness::new("formkeys");
    h.launch(&["--open"]);
    h.press("Add account");
    assert!(wait(5, || h.view().as_deref() == Some("Add account")));
    // Which box Windows sends typing to.
    let focused = || unsafe {
        let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(GetWindowThreadProcessId(h.panel(), None), &mut info).unwrap();
        info.hwndFocus
    };
    let post =
        |i: i32, msg: u32, key: usize| unsafe { PostMessageW(Some(h.field(i)), msg, WPARAM(key), LPARAM(1)).unwrap() };
    // It opens on the nickname, and Tab goes to the next box.
    for i in 0..3 {
        assert!(wait(5, || focused() == h.field(i)), "box {i} isn't focused");
        if i < 2 {
            post(i, WM_KEYDOWN, 0x09);
        }
    }
    // Ctrl+Backspace deletes a whole word.
    h.type_into(0, "Daily draft");
    unsafe { SendMessageW(h.field(0), 0x00B1, Some(WPARAM(11)), Some(LPARAM(11))) }; // EM_SETSEL: caret to the end
    post(0, WM_CHAR, 0x7F);
    assert!(wait(5, || h.text_of(0) == "Daily "), "{:?}", h.text_of(0));
    h.type_into(1, "sample-daily");
    h.type_into(2, "made-up-1");
    post(2, WM_KEYDOWN, 0x0D); // Enter
    assert!(wait(5, || h.has("Sign in to Daily")), "status: {:?}", h.status());
    let saved = h.store().password("Daily").expect("no password saved");
    assert_eq!(String::from_utf16(saved.as_wide()).unwrap(), "made-up-1");
}

#[test]
fn windows_shutting_down_ends_the_app_and_removes_the_tray_icon() {
    let mut h = Harness::new("shutdown");
    h.launch(&["--open"]);
    assert!(wait(10, || h.tray.messages().first() == Some(&0)), "tray: {:?}", h.tray.messages());
    let main = h.window(h.pid(), "AccountSwitcherTray").unwrap();
    // A shutdown that was called off changes nothing.
    unsafe { PostMessageW(Some(main), WM_ENDSESSION, WPARAM(0), LPARAM(0)).unwrap() };
    std::thread::sleep(Duration::from_millis(300));
    let app = h.app.as_ref().unwrap();
    assert!(!app.wait(Duration::ZERO), "it quit although the shutdown was called off");
    unsafe { PostMessageW(Some(main), WM_ENDSESSION, WPARAM(1), LPARAM(0)).unwrap() };
    assert!(app.wait(Duration::from_secs(10)), "the app didn't end");
    assert_eq!(app.exit_code(), Some(0));
    assert_eq!(h.tray.messages().last(), Some(&2), "the tray icon was left behind: {:?}", h.tray.messages());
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

// ---- Ranks ----------------------------------------------------------------------------------

const ACT_NOW: &str = "0f000000-0000-4000-8000-0000000000a2";
const ACT_BEFORE: &str = "0f000000-0000-4000-8000-0000000000a1";
const LOCK_PASSWORD: &str = "sample-lock-password";
const LEAGUE_PASSWORD: &str = "sample-league-password";
const GAME_VERSION: &str = "release-99.01-shipping-1-1";

/// A player the stand-in Riot knows: login, player id, and competitive matches (act, tier, RR).
struct Player {
    username: String,
    puuid: String,
    matches: Vec<(&'static str, u32, u32)>,
    league: Option<LeaguePlayer>,
}

/// A League of Legends player: its region, and its Solo/Duo and TFT ranks (tier, division, LP)
/// when it has played them.
#[derive(Clone)]
struct LeaguePlayer {
    region: &'static str,
    solo: Option<(&'static str, &'static str, u32)>,
    tft: Option<(&'static str, &'static str, u32)>,
}

#[derive(Default)]
struct RiotState {
    players: Vec<Player>,
    /// Who the client says is signed in, instead of the login last submitted.
    signed_in_as: Option<String>,
    /// What the player-data host answers instead of a match history.
    history_fails: Option<u16>,
    /// The player is still busy signing in (a captcha, 2FA): the client has nobody's tokens yet.
    hold_sign_in: bool,
    /// The client's account details name no login, so who signed in can't be checked by name.
    hide_username: bool,
    /// Every request: its path, then whether it carried the right credentials.
    requests: Vec<(String, bool)>,
}

/// The Riot Client's local API, Riot's player-data hosts and the League client's local API, over
/// plain HTTP on one port (the League client's has its own password). Who is signed in, to both
/// clients, is whoever the stand-in client last submitted.
struct FakeRiotApi {
    state: Arc<Mutex<RiotState>>,
    port: u16,
}

impl FakeRiotApi {
    fn start(h: &mut Harness) -> FakeRiotApi {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(RiotState::default()));
        let shared = state.clone();
        let signins = h.root.join(r"record\signin.txt");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&raw).to_string();
                let path = text.split(' ').nth(1).unwrap_or("").to_string();
                let header = |name: &str| {
                    text.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
                    })
                };
                let submitted = std::fs::read_to_string(&signins).unwrap_or_default();
                let last = submitted.lines().last().and_then(|l| l.split('|').nth(1)).map(String::from);
                let (status, body) = {
                    let mut st = shared.lock().unwrap();
                    let who = st.signed_in_as.clone().or(last);
                    let me = who.as_deref().and_then(|u| st.players.iter().find(|p| p.username == u));
                    let local_auth = header("Authorization")
                        == Some(format!("Basic {}", base64(format!("riot:{LOCK_PASSWORD}").as_bytes())));
                    let riot_auth = me.is_some_and(|p| {
                        header("Authorization") == Some(format!("Bearer access-{}", p.username))
                            && header("X-Riot-Entitlements-JWT") == Some(format!("entitlement-{}", p.username))
                            && header("X-Riot-ClientVersion").as_deref() == Some(GAME_VERSION)
                            && header("X-Riot-ClientPlatform").is_some_and(|v| !v.is_empty())
                    });
                    let league_auth = header("Authorization")
                        == Some(format!("Basic {}", base64(format!("riot:{LEAGUE_PASSWORD}").as_bytes())));
                    let local = !path.starts_with("/mmr/") && !path.starts_with("/content-service/");
                    let ok = league_auth || if local { local_auth } else { riot_auth };
                    let my_league = me.and_then(|p| p.league.clone());
                    let answer = match path.as_str() {
                        _ if !ok => (401, "{}".to_string()),
                        // The League client: who is signed in to it, its region, and the ranked
                        // stats of any player (none for a player of another region).
                        "/lol-summoner/v1/current-summoner" if league_auth => match (me, &my_league) {
                            (Some(p), Some(_)) => (200, format!("{{\"gameName\":\"Sample\",\"puuid\":\"{}\",\"summonerLevel\":30}}", p.puuid)),
                            _ => (404, "{\"errorCode\":\"RPC_ERROR\"}".to_string()),
                        },
                        "/riotclient/region-locale" if league_auth => match &my_league {
                            Some(l) => (200, format!("{{\"locale\":\"en_GB\",\"region\":\"{}\",\"webLanguage\":\"en\",\"webRegion\":\"euw\"}}", l.region)),
                            None => (404, "{}".to_string()),
                        },
                        p if league_auth && p.starts_with("/lol-ranked/v1/ranked-stats/") => {
                            let id = &p["/lol-ranked/v1/ranked-stats/".len()..];
                            let them = st.players.iter().find(|x| x.puuid == id).and_then(|x| x.league.clone());
                            let here = them.filter(|t| my_league.as_ref().is_some_and(|m| m.region == t.region));
                            let queue = |name: &str, rank: Option<(&str, &str, u32)>| rank.map(|(tier, division, lp)| format!(
                                "{{\"queueType\":\"{name}\",\"tier\":\"{tier}\",\"division\":\"{division}\",\"leaguePoints\":{lp},\"wins\":12,\"losses\":9,\"isProvisional\":false}}"
                            ));
                            let queues: Vec<String> = here
                                .map(|t| [queue("RANKED_SOLO_5x5", t.solo), queue("RANKED_FLEX_SR", Some(("SILVER", "I", 3))), queue("RANKED_TFT", t.tft)])
                                .into_iter()
                                .flatten()
                                .flatten()
                                .collect();
                            (200, format!("{{\"queues\":[{}],\"seasons\":{{}}}}", queues.join(",")))
                        }
                        _ if league_auth => (404, "{}".to_string()),
                        "/entitlements/v1/token" if st.hold_sign_in => (404, "{}".to_string()),
                        "/entitlements/v1/token" => match me {
                            Some(p) => (200, format!(
                                "{{\"accessToken\":\"access-{u}\",\"entitlements\":[],\"issuer\":\"https://example.com\",\"subject\":\"{id}\",\"token\":\"entitlement-{u}\"}}",
                                u = p.username, id = p.puuid
                            )),
                            None => (404, "{\"errorCode\":\"RESOURCE_NOT_FOUND\"}".to_string()),
                        },
                        "/riotclient/region-locale" => (200, "{\"locale\":\"en_GB\",\"region\":\"EUW\",\"webLanguage\":\"en\",\"webRegion\":\"eu\"}".to_string()),
                        "/product-session/v1/external-sessions" => (200, "{}".to_string()),
                        "/rso-auth/v1/authorization/userinfo" => match me {
                            Some(_) if st.hide_username => (200, format!("{{\"userInfo\":{}}}", js("{\"acct\":{}}"))),
                            Some(p) => (200, format!("{{\"userInfo\":{}}}", js(&format!("{{\"username\":\"{}\"}}", p.username)))),
                            None => (404, "{}".to_string()),
                        },
                        "/content-service/v3/content" => (200, format!(
                            "{{\"DisabledIDs\":[],\"Seasons\":[{{\"ID\":\"{ACT_BEFORE}\",\"Type\":\"act\",\"IsActive\":false}},{{\"ID\":\"{ACT_NOW}\",\"Type\":\"act\",\"IsActive\":true}}],\"Events\":[]}}"
                        )),
                        p if p.starts_with("/mmr/v1/players/") => {
                            let id = p["/mmr/v1/players/".len()..].split('/').next().unwrap_or("");
                            match (st.history_fails, st.players.iter().find(|x| x.puuid == id)) {
                                (Some(code), _) => (code, "{}".to_string()),
                                (None, Some(x)) => {
                                    let n = x.matches.len() as u64;
                                    let matches: Vec<String> = x.matches.iter().enumerate().map(|(i, (act, tier, rr))| format!(
                                        "{{\"MatchID\":\"m{i}\",\"SeasonID\":\"{act}\",\"MatchStartTime\":{},\"TierAfterUpdate\":{tier},\"RankedRatingAfterUpdate\":{rr},\"RankedRatingEarned\":-12}}",
                                        1_765_000_000_000u64 + (n - i as u64) * 3_600_000
                                    )).collect();
                                    (200, format!("{{\"Version\":1,\"Subject\":\"{id}\",\"Matches\":[{}]}}", matches.join(",")))
                                }
                                (None, None) => (404, "{}".to_string()),
                            }
                        }
                        _ => (404, "{}".to_string()),
                    };
                    st.requests.push((path.clone(), ok));
                    answer
                };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        // The stand-in client writes the lockfile when it starts, naming this API.
        let lockfile = h.root.join("lockfile");
        h.set_env("FAKERIOT_LOCK", &format!("{port}:{LOCK_PASSWORD}:http"));
        h.set_env("FAKERIOT_LEAGUE_LOCK", &format!("{port}:{LEAGUE_PASSWORD}:http"));
        let log = h.root.join("ShooterGame.log");
        std::fs::write(
            &log,
            format!("LogShooter: Display: CI server version: {GAME_VERSION}\r\nLogHttp: GET https://glz-eu-1.eu.a.pvp.net/session\r\n"),
        )
        .unwrap();
        h.set_env("ACCOUNTSWITCHER_RIOT_LOCKFILE", &lockfile.display().to_string());
        h.set_env("ACCOUNTSWITCHER_VALORANT_LOG", &log.display().to_string());
        h.set_env("ACCOUNTSWITCHER_RIOT_PD", &port.to_string());
        FakeRiotApi { state, port }
    }

    fn player(&self, username: &str, puuid: &str, matches: Vec<(&'static str, u32, u32)>) {
        let mut st = self.state.lock().unwrap();
        st.players.retain(|p| p.username != username);
        let league = st.players.iter().find(|p| p.username == username).and_then(|p| p.league.clone());
        st.players.retain(|p| p.username != username);
        st.players.push(Player { username: username.into(), puuid: puuid.into(), matches, league });
    }

    /// Makes `username` (a player already known) a League player.
    fn league(&self, username: &str, league: LeaguePlayer) {
        let mut st = self.state.lock().unwrap();
        st.players.iter_mut().filter(|p| p.username == username).for_each(|p| p.league = Some(league.clone()));
    }

    /// Requests for `puuid`'s League ranks so far, and whether each carried the right password.
    fn ranked_stats_of(&self, puuid: &str) -> Vec<bool> {
        let st = self.state.lock().unwrap();
        st.requests.iter().filter(|(p, _)| *p == format!("/lol-ranked/v1/ranked-stats/{puuid}")).map(|r| r.1).collect()
    }

    /// Starts the League client, as the Riot Client does after sign-in when League or TFT is to
    /// open; it runs from its own folder and names this API in its lockfile.
    fn league_client(&self, h: &Harness) -> Child {
        let exe = h.root.join(r"Riot Games\League of Legends\LeagueClient.exe");
        if !exe.exists() {
            copy(FAKE, &exe);
        }
        h.spawn(&exe, &[])
    }

    /// Requests for `puuid`'s match history so far, and whether each carried the right tokens.
    fn histories_of(&self, puuid: &str) -> Vec<bool> {
        let st = self.state.lock().unwrap();
        st.requests.iter().filter(|(p, _)| p.starts_with(&format!("/mmr/v1/players/{puuid}/"))).map(|r| r.1).collect()
    }
}

impl Harness {
    /// The rank record kept for `nickname`.
    fn rank_record(&self, nickname: &str) -> Option<String> {
        self.get(&format!(r"{}\Ranks", self.reg_key()), &nickname.to_lowercase())
    }

    fn set_rank_record(&self, nickname: &str, record: &str) {
        let wide: Vec<u16> = record.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(format!(r"{}\Ranks", self.reg_key())),
                &HSTRING::from(nickname.to_lowercase()),
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            );
        }
    }

    /// The League record kept for `nickname`.
    fn league_record(&self, nickname: &str) -> Option<String> {
        self.get(&format!(r"{}\LeagueRanks", self.reg_key()), &nickname.to_lowercase())
    }

    fn set_league_record(&self, nickname: &str, record: &str) {
        let wide: Vec<u16> = record.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(format!(r"{}\LeagueRanks", self.reg_key())),
                &HSTRING::from(nickname.to_lowercase()),
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            );
        }
    }

    /// What a screen reader hears for `nickname`'s row.
    fn row_value(&self, nickname: &str) -> String {
        self.control(&format!("Sign in to {nickname}")).map(|c| c.2).unwrap_or_default()
    }
}

const DAILY_ID: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const SMURF_ID: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const STRANGER_ID: &str = "aaaaaaaa-0000-4000-8000-000000000003";

#[test]
fn each_account_shows_its_rank_once_it_has_signed_in() {
    let mut h = Harness::new("ranks");
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45), (ACT_NOW, 12, 90)]);
    // Smurf's last ranked match was in an earlier act.
    riot.player("sample-alt", SMURF_ID, vec![(ACT_BEFORE, 20, 10)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    h.launch(&["--open"]);
    assert_eq!((h.row_value("Daily").as_str(), h.row_value("Smurf").as_str()), ("", ""), "nothing is known yet");

    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    assert!(wait(30, || h.rank_record("Daily").is_some_and(|r| r.split(' ').count() == 4)), "no rank was read");
    assert_eq!(h.rank_record("Daily").unwrap(), format!("{DAILY_ID} eu 13 45"));
    assert!(riot.histories_of(DAILY_ID).iter().all(|ok| *ok), "a request went without the signed-in player's tokens");
    h.reopen();
    assert_eq!(h.row_value("Daily"), "Last used, Gold 2, 45 RR");
    assert_eq!(h.row_value("Smurf"), "");

    // Signed in as Smurf, Daily's rank is read through Smurf's session too.
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 14, 3), (ACT_NOW, 13, 45)]);
    h.press("Sign in to Smurf");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 2), "nothing was submitted");
    assert!(wait(30, || h.rank_record("Smurf").is_some_and(|r| r.split(' ').count() == 4)), "no rank was read");
    assert!(wait(10, || h.rank_record("Daily").is_some_and(|r| *r == format!("{DAILY_ID} eu 14 3"))));
    h.reopen();
    assert_eq!(h.row_value("Smurf"), "Last used, Unranked");
    assert_eq!(h.row_value("Daily"), "Gold 3, 3 RR");
    let shown = format!("{:?} {}", h.controls(), h.status());
    assert!(!shown.contains("access-") && !shown.contains("entitlement-") && !shown.contains(LOCK_PASSWORD));

    // A renamed account keeps its rank; a removed one takes it along.
    h.press("Edit Daily");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    h.type_into(0, "Main");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to Main")), "{:?}", h.names());
    assert_eq!(h.row_value("Main"), "Gold 3, 3 RR");
    assert!(h.rank_record("Daily").is_none());
    h.press("Edit Main");
    assert!(wait(5, || h.has("Remove \u{201C}Main\u{201D}")));
    h.press("Remove \u{201C}Main\u{201D}");
    h.press("Click again to remove \u{201C}Main\u{201D}");
    assert!(wait(5, || !h.has("Sign in to Main")));
    assert!(h.rank_record("Main").is_none());
}

#[test]
fn league_and_tft_ranks_show_for_the_game_chosen() {
    let mut h = Harness::new("leagueranks");
    let riot = FakeRiotApi::start(&mut h);
    // A PC with League but not VALORANT: there is no VALORANT log, so no VALORANT rank is read,
    // but each account's player id is still learned.
    h.set_env("ACCOUNTSWITCHER_VALORANT_LOG", &h.root.join("no-valorant.log").display().to_string());
    riot.player("sample-daily", DAILY_ID, vec![]);
    riot.league(
        "sample-daily",
        LeaguePlayer { region: "EUW", solo: Some(("GOLD", "II", 45)), tft: Some(("MASTER", "I", 312)) },
    );
    riot.player("sample-alt", SMURF_ID, vec![]);
    // Smurf has never played TFT ranked.
    riot.league("sample-alt", LeaguePlayer { region: "EUW", solo: Some(("EMERALD", "IV", 12)), tft: None });
    // Far plays on another region, which this League client can't read: it is never asked about.
    riot.player("sample-far", STRANGER_ID, vec![]);
    riot.league("sample-far", LeaguePlayer { region: "NA", solo: Some(("IRON", "IV", 0)), tft: None });
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    h.add_account("Far", "sample-far", "made-up-3");
    h.set_rank_record("Far", &format!("{STRANGER_ID} na"));
    h.set_league_record("Far", "NA 2.1.50 -");
    h.set_string("LaunchAfterSignIn", "league_of_legends.live");
    h.launch(&["--open"]);

    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    // The Riot Client opens League once signed in; its ranks are read when it has signed in too.
    let _league = riot.league_client(&h);
    assert!(wait(60, || h.league_record("Daily").is_some()), "no League rank was read");
    assert_eq!(h.league_record("Daily").unwrap(), "EUW 4.2.45 8.0.312");
    assert_eq!(h.rank_record("Daily").unwrap(), format!("{DAILY_ID} eu"), "no VALORANT rank without VALORANT");
    assert!(riot.ranked_stats_of(DAILY_ID).iter().all(|ok| *ok), "a request went without the client's password");
    assert!(riot.ranked_stats_of(STRANGER_ID).is_empty(), "a player of another region was asked about");
    assert_eq!(h.league_record("Far").unwrap(), "NA 2.1.50 -");

    // Each row shows the rank of the game chosen.
    h.reopen();
    assert_eq!(h.row_value("Daily"), "Last used, Gold 2, 45 LP");
    assert_eq!(h.row_value("Smurf"), "", "not read yet");
    assert_eq!(h.row_value("Far"), "Bronze 1, 50 LP");
    h.choose_launch("Teamfight Tactics");
    assert!(wait(5, || h.row_value("Daily") == "Last used, Master, 312 LP"), "{}", h.row_value("Daily"));
    assert_eq!(h.row_value("Far"), "", "Far's TFT rank was never read");
    h.choose_launch("Valorant");
    assert!(wait(5, || h.row_value("Daily") == "Last used"), "{}", h.row_value("Daily"));

    // Signed in as Smurf (TFT chosen), Daily's ranks are read through Smurf's League client too.
    h.choose_launch("Teamfight Tactics");
    riot.league(
        "sample-daily",
        LeaguePlayer { region: "EUW", solo: Some(("GOLD", "I", 10)), tft: Some(("MASTER", "I", 330)) },
    );
    h.press("Sign in to Smurf");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 2), "nothing was submitted");
    let _league = riot.league_client(&h);
    assert!(wait(60, || h.league_record("Smurf").is_some()), "no League rank was read for Smurf");
    assert_eq!(h.league_record("Smurf").unwrap(), "EUW 6.4.12 0.0.0");
    assert!(wait(10, || h.league_record("Daily").as_deref() == Some("EUW 4.1.10 8.0.330")));
    assert!(riot.ranked_stats_of(STRANGER_ID).is_empty(), "a player of another region was asked about");
    h.reopen();
    assert_eq!(h.row_value("Smurf"), "Last used, Unranked");
    assert_eq!(h.row_value("Daily"), "Master, 330 LP");
    let shown = format!("{:?} {}", h.controls(), h.status());
    assert!(!shown.contains(LEAGUE_PASSWORD) && !shown.contains(LOCK_PASSWORD));

    // A renamed account keeps its League ranks; a removed one takes them along.
    h.press("Edit Daily");
    assert!(wait(5, || h.view().as_deref() == Some("Edit account")));
    h.type_into(0, "Main");
    h.press("Save");
    assert!(wait(5, || h.has("Sign in to Main")), "{:?}", h.names());
    assert_eq!(h.league_record("Main").as_deref(), Some("EUW 4.1.10 8.0.330"));
    assert!(h.league_record("Daily").is_none());
    h.press("Edit Main");
    assert!(wait(5, || h.has("Remove \u{201C}Main\u{201D}")));
    h.press("Remove \u{201C}Main\u{201D}");
    h.press("Click again to remove \u{201C}Main\u{201D}");
    assert!(wait(5, || !h.has("Sign in to Main")));
    assert!(h.league_record("Main").is_none());
}

#[test]
fn a_rank_is_never_kept_for_the_wrong_account() {
    let mut h = Harness::new("rankwrong");
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45)]);
    riot.player("someone-else", STRANGER_ID, vec![(ACT_NOW, 27, 400)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    // Someone else signs in by hand while the switch waits.
    riot.state.lock().unwrap().signed_in_as = Some("someone-else".into());
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    assert!(wait(30, || !riot.histories_of(STRANGER_ID).is_empty()), "the signed-in player wasn't read");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(h.rank_record("Daily"), None);

    // Riot refusing the history keeps the switch quiet: the id is learned, no rank is shown.
    {
        let mut st = riot.state.lock().unwrap();
        st.signed_in_as = None;
        st.history_fails = Some(401);
    }
    h.reopen();
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 2), "nothing was submitted");
    assert!(
        wait(30, || h.rank_record("Daily").as_deref() == Some(&format!("{DAILY_ID} eu"))),
        "{:?}",
        h.rank_record("Daily")
    );
    h.reopen();
    assert_eq!(h.row_value("Daily"), "Last used");
    assert_eq!(h.status(), "");
}

#[test]
fn a_switch_puts_right_a_player_id_kept_for_the_wrong_account() {
    let mut h = Harness::new("rankrebind");
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45)]);
    riot.player("sample-alt", SMURF_ID, vec![(ACT_NOW, 20, 10)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.add_account("Smurf", "sample-alt", "made-up-2");
    // The client names no login, and Smurf signs in by hand while the switch to Daily waits, so
    // Smurf's id goes to Daily.
    {
        let mut st = riot.state.lock().unwrap();
        st.hide_username = true;
        st.signed_in_as = Some("sample-alt".into());
    }
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    assert!(
        wait(30, || h.rank_record("Daily") == Some(format!("{SMURF_ID} eu 20 10"))),
        "{:?}",
        h.rank_record("Daily")
    );

    // The next switch to Smurf takes its id back.
    riot.state.lock().unwrap().signed_in_as = None;
    h.reopen();
    h.press("Sign in to Smurf");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 2), "nothing was submitted");
    assert!(
        wait(30, || h.rank_record("Smurf") == Some(format!("{SMURF_ID} eu 20 10"))),
        "{:?}",
        h.rank_record("Smurf")
    );
    assert_eq!(h.rank_record("Daily"), None);

    // And Daily learns its own id on its next switch.
    h.reopen();
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 3), "nothing was submitted");
    assert!(
        wait(30, || h.rank_record("Daily") == Some(format!("{DAILY_ID} eu 13 45"))),
        "{:?}",
        h.rank_record("Daily")
    );
    assert_eq!(h.rank_record("Smurf"), Some(format!("{SMURF_ID} eu 20 10")));
    h.reopen();
    assert_eq!(h.row_value("Daily"), "Last used, Gold 2, 45 RR");
}

#[test]
fn a_rank_is_read_even_when_signing_in_takes_over_a_minute() {
    let mut h = Harness::new("rankslow");
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    // A captcha keeps the player signing in for over a minute.
    riot.state.lock().unwrap().hold_sign_in = true;
    h.launch(&["--open"]);
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    std::thread::sleep(Duration::from_secs(65));
    riot.state.lock().unwrap().hold_sign_in = false;
    assert!(
        wait(30, || h.rank_record("Daily") == Some(format!("{DAILY_ID} eu 13 45"))),
        "{:?}",
        h.rank_record("Daily")
    );
}

#[test]
fn a_lockfile_left_by_a_closed_client_is_ignored() {
    let mut h = Harness::new("stalelock");
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    h.set_rank_record("Daily", &format!("{DAILY_ID} eu"));
    // The client crashed and left its lockfile; something else (here, this test) has the pid now.
    let lockfile = h.env.iter().find(|(k, _)| k == "ACCOUNTSWITCHER_RIOT_LOCKFILE").unwrap().1.clone();
    let port = riot.port;
    std::fs::write(&lockfile, format!("Riot Client:{}:{port}:{LOCK_PASSWORD}:http", std::process::id())).unwrap();
    h.launch(&["--open"]);
    std::thread::sleep(Duration::from_secs(3));
    assert!(riot.state.lock().unwrap().requests.is_empty(), "the old client's password went to whoever has its port");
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

/// A release feed in `dir`: `v` as the latest release, with its files signed by `key`. `for_older`:
/// whether the list has the line release.ps1 writes for copies up to 0.3.0, which need it to update
/// by themselves.
fn publish(dir: &Path, v: Version, exe: &[u8], key: &Key, for_older: bool) {
    std::fs::create_dir_all(dir).unwrap();
    let name = update::exe_name(v);
    let hash = update::hex(&update::sha256(exe).unwrap());
    let mut sums = format!("{hash} *{name}\n");
    if for_older {
        sums += &format!("{} *minimum-version {v}\n", "0".repeat(64));
    }
    std::fs::write(dir.join(&name), exe).unwrap();
    std::fs::write(dir.join("SHA256SUMS.txt"), &sums).unwrap();
    std::fs::write(dir.join("SHA256SUMS.txt.sig"), key.sign(sums.as_bytes()) + "\n").unwrap();
    std::fs::write(dir.join("latest.json"), format!("{{\"tag_name\": \"v{v}\"}}")).unwrap();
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
fn installs_any_newer_release_in_the_background_soon_after_it_is_published() {
    let mut h = Harness::new("update");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let child = h.spawn(&exe, &[]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.window(pid, "AccountSwitcherPanel").is_some()));
    // Nothing released yet; then a release appears while the app runs, with nobody touching it.
    std::thread::sleep(Duration::from_secs(2));
    let new = next(Version::current());
    let build = build_as(new);
    publish(&h.root.join("feed"), new, &build, &key, false);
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
fn an_update_that_cant_restart_the_app_says_so_when_the_panel_opens() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new("updatestuck");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &key, true);
    let child = h.spawn(&exe, &["--open"]);
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    assert!(wait(20, || update::file_version(&exe) == Some(new)), "the update wasn't installed");
    // Something holds the new copy, so Windows can't start it.
    let mut held = None;
    assert!(wait(10, || {
        held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&exe).ok();
        held.is_some()
    }));
    h.key(0x1B); // Escape closes the panel, and the app tries to restart
    assert!(wait(5, || !h.panel_open()));
    std::thread::sleep(Duration::from_secs(4));
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "the app ended without starting the new copy");
    assert!(h.open_by_tray());
    assert!(h.status().contains("Quit and start it again"), "status: {:?}", h.status());
    drop(held);
}

#[test]
fn waits_until_the_panel_is_closed_to_restart_into_an_update() {
    let mut h = Harness::new("updatewait");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &key, true);
    let child = h.spawn(&exe, &["--open"]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    // The new version is put in place, but the copy in use keeps running.
    assert!(wait(20, || update::file_version(&exe) == Some(new)), "the update wasn't installed");
    std::thread::sleep(Duration::from_secs(3));
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "it restarted while the panel was open");
    // Opening it again meanwhile only shows the copy in use, without waiting for its files.
    let again = h.spawn(&exe, &["--open"]);
    assert!(again.wait(Duration::from_secs(3)), "opening it again waited for the copy in use");
    assert!(h.panel_open() && !h.app.as_ref().unwrap().wait(Duration::ZERO));
    h.key(0x1B); // Escape closes the panel
    assert!(h.app.as_ref().unwrap().wait(Duration::from_secs(20)), "it didn't restart once the panel closed");
    let restarted = restarted(&mut h, &exe, pid).expect("the updated copy didn't start");
    assert!(h.quit_copy(restarted));
}

#[test]
fn an_update_waits_for_the_rank_read_after_a_switch() {
    let mut h = Harness::new("updaterank");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    riot.state.lock().unwrap().hold_sign_in = true;
    let child = h.spawn(&exe, &["--open"]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    h.press("Sign in to Daily");
    assert!(wait(60, || h.record("signin.txt").lines().count() == 1), "nothing was submitted");
    // A release arrives while the app waits for the player to finish signing in.
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &key, true);
    assert!(wait(20, || update::file_version(&exe) == Some(new)), "the update wasn't installed");
    std::thread::sleep(Duration::from_secs(4));
    assert!(!h.app.as_ref().unwrap().wait(Duration::ZERO), "it restarted while a rank was being read");
    riot.state.lock().unwrap().hold_sign_in = false;
    assert!(
        wait(30, || h.rank_record("Daily") == Some(format!("{DAILY_ID} eu 13 45"))),
        "{:?}",
        h.rank_record("Daily")
    );
    assert!(h.app.as_ref().unwrap().wait(Duration::from_secs(30)), "it didn't restart once the read ended");
    let restarted = restarted(&mut h, &exe, pid).expect("the updated copy didn't start");
    assert!(h.quit_copy(restarted));
}

#[test]
fn an_update_asked_for_during_a_switch_waits_for_it_to_finish() {
    let mut h = Harness::new("updateasked");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let riot = FakeRiotApi::start(&mut h);
    riot.player("sample-daily", DAILY_ID, vec![(ACT_NOW, 13, 45)]);
    h.add_account("Daily", "sample-daily", "made-up-1");
    riot.state.lock().unwrap().hold_sign_in = true;
    // The client takes a while to open, so the version is clicked while the switch is running.
    h.set_env("FAKERIOT_MODE", "slow");
    // No background check comes first: the click alone installs the update.
    h.set_env("ACCOUNTSWITCHER_UPDATE_CHECK_MS", "600000");
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &key, true);
    let child = h.spawn(&exe, &["--open"]);
    let pid = child.pid;
    h.app = Some(child);
    assert!(wait(20, || h.panel_open()));
    h.press("Sign in to Daily");
    assert!(wait(5, || !h.panel_open()));
    // Starting the installed copy again opens the running one's panel.
    assert!(h.spawn(&exe, &[]).wait(Duration::from_secs(10)));
    assert!(wait(10, || h.panel_open()), "the panel didn't open");
    h.press("Settings");
    assert!(wait(5, || h.view().as_deref() == Some("Settings")), "{:?}", h.view());
    let check = format!("Version {}. Check for updates", Version::current());
    assert!(wait(10, || h.has(&check)), "{:?}", h.names());
    assert_eq!(update::file_version(&exe), Some(Version::current()), "it was installed before the click");
    h.press(&check);
    assert!(wait(20, || update::file_version(&exe) == Some(new)), "the update wasn't installed");
    // It neither quits the switch halfway nor the rank read that follows it.
    let app = h.app.as_ref().unwrap();
    assert!(wait(60, || app.wait(Duration::ZERO) || h.record("signin.txt").lines().count() == 1));
    assert_eq!(h.record("signin.txt").lines().count(), 1, "it restarted in the middle of the switch");
    // While it waits, Settings says the update is ready, not that it is still checking.
    if !h.panel_open() {
        assert!(h.open_by_tray(), "the panel didn't open");
        h.press("Settings");
    }
    let ready = "Update ready. AccountSwitcher restarts soon";
    assert!(wait(5, || h.has(ready)), "{:?}", h.names());
    std::thread::sleep(Duration::from_secs(4));
    assert!(!app.wait(Duration::ZERO), "it restarted while a rank was being read");
    riot.state.lock().unwrap().hold_sign_in = false;
    assert!(
        wait(30, || h.rank_record("Daily") == Some(format!("{DAILY_ID} eu 13 45"))),
        "{:?}",
        h.rank_record("Daily")
    );
    assert!(h.app.as_ref().unwrap().wait(Duration::from_secs(30)), "it didn't restart once the read ended");
    let restarted = restarted(&mut h, &exe, pid).expect("the updated copy didn't start");
    assert!(h.quit_copy(restarted));
}

#[test]
fn refuses_an_update_signed_by_another_key() {
    let mut h = Harness::new("badsig");
    let key = Key::new();
    let exe = installed(&mut h, &key);
    let new = next(Version::current());
    publish(&h.root.join("feed"), new, &build_as(new), &Key::new(), true);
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
    publish(&h.root.join("feed"), Version::current(), &std::fs::read(APP).unwrap(), &key, true);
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
    let start_menu = h.root.join("Start Menu");
    h.set_env("ACCOUNTSWITCHER_START_MENU", &start_menu.display().to_string());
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
    // Windows search finds it in the Start menu, and opening it from there shows the panel.
    let link = start_menu.join("AccountSwitcher.lnk");
    assert!(wait(10, || link.exists()), "no Start menu shortcut");
    let (target, args) = shortcut(&link);
    assert!(target.eq_ignore_ascii_case(&exe.display().to_string()), "{target}");
    assert_eq!(args, "--open");
    assert!(h.quit_copy(pid.unwrap()));
}

/// A shortcut's target and arguments.
fn shortcut(link: &Path) -> (String, String) {
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        sl.cast::<IPersistFile>().unwrap().Load(&HSTRING::from(link.as_os_str()), STGM_READ).unwrap();
        let (mut target, mut args) = ([0u16; 520], [0u16; 520]);
        sl.GetPath(&mut target, std::ptr::null_mut(), 0).unwrap();
        sl.GetArguments(&mut args).unwrap();
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        (text(&target), text(&args))
    }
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
