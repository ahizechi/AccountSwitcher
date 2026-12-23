#![allow(non_upper_case_globals)]
//! A stand-in for the Riot Client and a Riot game, for the end-to-end tests only. Never shipped.
//!
//! What it does depends on the name it is copied to:
//!   RiotClientServices.exe  records its arguments, starts "Riot Client.exe" beside it and waits
//!                           for it.
//!   Riot Client.exe         shows a sign-in window whose UI Automation tree matches the real
//!                           client's (ids `username`, `password`, `remember-me`, and a button of
//!                           class `icon-button`), and records what was submitted.
//!   Deceive*.exe            Deceive (v1.18.0): records its arguments and how many other processes
//!                           share its name (the real one stops to ask about those), then starts
//!                           the Riot Client named in RiotClientInstalls.json with Deceive's
//!                           arguments and stays until it exits.
//!   anything else           a game: a window that records it was asked to close, then closes.
//!                           As LeagueClient.exe, it also writes a lockfile beside itself naming
//!                           FAKERIOT_LEAGUE_LOCK (the League client's local API) while it runs.
//!
//! Like client v144, the client keeps a "Stay signed in" session under `psl:` → `authorization:`
//! in the private settings file named by ACCOUNTSWITCHER_RIOT_SETTINGS: it writes one there when
//! the form is submitted with the box ticked, and when it starts with one it is signed straight
//! in and shows no form.
//!
//! Like the real client, RiotClientServices.exe writes the lockfile named by
//! ACCOUNTSWITCHER_RIOT_LOCKFILE when it starts (`Riot Client:<its pid>:<FAKERIOT_LOCK>`), so the
//! local API it names belongs to a running client.
//!
//! It writes to the folder in FAKERIOT_RECORD. Its mode is the words in FAKERIOT_MODE, or else in
//! `mode.txt` in that folder (which a test can change between switches): `plain` shows an
//! unmasked password box; `slow` waits five seconds before showing the form; `hang` shows the
//! window and then stops answering it; `deceive-fails` makes Deceive end without starting the
//! client, as the real one does when it can't get its certificate; `keeps-open` makes a game stay
//! open when asked to close, as one asking "leave match?" does; `slow-button` takes three seconds
//! to answer the first time it is asked about the sign-in button of a filled-in form.

#![windows_subsystem = "windows"]

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{implement, w, Error, IUnknownImpl, Result, BOOL, BSTR, HRESULT, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn record(file: &str, line: &str) {
    let Some(dir) = std::env::var_os("FAKERIOT_RECORD") else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(PathBuf::from(dir).join(file)) {
        let _ = writeln!(f, "{line}");
    }
}

/// Whether `word` is one of the mode's words.
fn mode(word: &str) -> bool {
    let words = std::env::var("FAKERIOT_MODE")
        .ok()
        .or_else(|| std::fs::read_to_string(PathBuf::from(std::env::var_os("FAKERIOT_RECORD")?).join("mode.txt")).ok());
    words.is_some_and(|w| w.split_whitespace().any(|m| m == word))
}

fn exe_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_default()
}

fn main() {
    let name = exe_name();
    if name.eq_ignore_ascii_case("RiotClientServices.exe") {
        let args: Vec<String> = std::env::args().skip(1).collect();
        record("services.txt", &args.join(" "));
        if let (Some(file), Ok(lock)) =
            (std::env::var_os("ACCOUNTSWITCHER_RIOT_LOCKFILE"), std::env::var("FAKERIOT_LOCK"))
        {
            let _ = std::fs::write(file, format!("Riot Client:{}:{lock}", std::process::id()));
        }
        let ui = std::env::current_exe().unwrap().with_file_name("Riot Client.exe");
        if let Ok(mut child) = std::process::Command::new(ui).spawn() {
            let _ = child.wait();
        }
        return;
    }
    if name.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("deceive")) {
        return deceive(&name);
    }
    let client = name.eq_ignore_ascii_case("Riot Client.exe");
    if client && mode("slow") {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    // Like the League client, LeagueClient.exe names its local API in a lockfile beside itself
    // while it runs.
    let league = name.eq_ignore_ascii_case("LeagueClient.exe");
    let lockfile = std::env::current_exe().unwrap().with_file_name("lockfile");
    if let (true, Ok(lock)) = (league, std::env::var("FAKERIOT_LEAGUE_LOCK")) {
        let _ = std::fs::write(&lockfile, format!("LeagueClient:{}:{lock}", std::process::id()));
    }
    window(client);
    if league {
        let _ = std::fs::remove_file(&lockfile);
    }
}

// ---- Deceive --------------------------------------------------------------------------------

/// Other running processes named `name`.
fn others_named(name: &str) -> usize {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let me = std::process::id();
    let mut n = 0;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return 0 };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            if e.th32ProcessID != me && String::from_utf16_lossy(&e.szExeFile[..end]).eq_ignore_ascii_case(name) {
                n += 1;
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    n
}

/// `rc_default` from RiotClientInstalls.json in the test's Riot records (the harness writes it
/// with forward slashes and nothing escaped).
fn client_from_records() -> Option<PathBuf> {
    let records = PathBuf::from(std::env::var_os("ACCOUNTSWITCHER_RIOT_DATA")?).join("RiotClientInstalls.json");
    let text = std::fs::read_to_string(records).ok()?;
    let rest = &text[text.find("\"rc_default\"")? + 12..];
    let start = rest.find('"')? + 1;
    let len = rest[start..].find('"')?;
    Some(PathBuf::from(rest[start..start + len].replace('/', "\\")))
}

fn deceive(name: &str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    record("deceive.txt", &format!("{}|others={}", args.join(" "), others_named(name)));
    if mode("deceive-fails") {
        return;
    }
    let product = match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
        Some("valorant") => Some("valorant"),
        Some("lol") => Some("league_of_legends"),
        Some("teamfighttactics") => Some("teamfighttactics"),
        _ => None,
    };
    let patchline = args.iter().position(|a| a == "--game-patchline").and_then(|i| args.get(i + 1)).cloned();
    let Some(client) = client_from_records() else { return };
    let mut rc = std::process::Command::new(&client);
    rc.arg("--client-config-url=http://127.0.0.1:1");
    if let Some(product) = product {
        rc.arg(format!("--launch-product={product}"));
        rc.arg(format!("--launch-patchline={}", patchline.as_deref().unwrap_or("live")));
        rc.arg("--allow-direct-launch");
    }
    if let Ok(mut child) = rc.spawn() {
        let _ = child.wait();
    }
    // Like the real one: once its client exits it waits 3 seconds, then stays for as long as a
    // client is running again (it takes a new one for a restart of its own).
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3));
        if !client_running(&client) {
            return;
        }
    }
}

/// A process is running from `exe`.
fn client_running(exe: &std::path::Path) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::*;
    let name = exe.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut found = false;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok && !found {
            let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            if String::from_utf16_lossy(&e.szExeFile[..end]).eq_ignore_ascii_case(&name) {
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID) {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                        found =
                            String::from_utf16_lossy(&buf[..len as usize]).eq_ignore_ascii_case(&exe.to_string_lossy());
                    }
                    let _ = CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    found
}

// ---- The sign-in form's state ---------------------------------------------------------------

#[derive(Default)]
struct Form {
    username: String,
    password: String,
    remember: bool,
    masked: bool,
}

type Shared = Arc<Mutex<Form>>;

const ROOT: i32 = 0;
const USER: i32 = 1;
const PASS: i32 = 2;
const REMEMBER: i32 = 3;
const SUBMIT: i32 = 4;
const LAST: i32 = SUBMIT;

thread_local! {
    static PROVIDER: std::cell::RefCell<Option<IRawElementProviderSimple>> = const { std::cell::RefCell::new(None) };
}

fn window(client: bool) {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            lpszClassName: w!("FakeRiot"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = if client { w!("Riot Client") } else { w!("Fake game") };
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FakeRiot"),
            title,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            400,
            300,
            None,
            None,
            Some(inst),
            None,
        ) else {
            return;
        };
        if client && saved_session() {
            record("client.txt", "restored");
        } else if client {
            let masked = !mode("plain");
            let form = Arc::new(Mutex::new(Form { remember: true, masked, ..Default::default() }));
            let root: IRawElementProviderSimple = Element { id: ROOT, hwnd, form }.into();
            PROVIDER.with(|p| *p.borrow_mut() = Some(root));
            record("client.txt", "shown");
        }
        // A client that has stopped answering: its window stays up, but nothing reads its messages.
        if client && mode("hang") {
            record("client.txt", "hung");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_GETOBJECT if lparam.0 as i32 == UiaRootObjectId => match PROVIDER.with(|p| p.borrow().clone()) {
                Some(root) => UiaReturnRawElementProvider(hwnd, wparam, lparam, &root),
                None => DefWindowProcW(hwnd, msg, wparam, lparam),
            },
            WM_CLOSE => {
                record("closed.txt", &exe_name());
                if !mode("keeps-open") {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

// ---- "Stay signed in" -----------------------------------------------------------------------

fn settings_file() -> Option<PathBuf> {
    std::env::var_os("ACCOUNTSWITCHER_RIOT_SETTINGS").map(PathBuf::from)
}

/// The private settings hold a saved session: an indented `authorization:` under `psl:`.
fn saved_session() -> bool {
    let Some(text) = settings_file().and_then(|f| std::fs::read_to_string(f).ok()) else { return false };
    let mut in_psl = false;
    for line in text.lines() {
        if !line.starts_with(' ') && !line.trim().is_empty() {
            in_psl = line.trim_end() == "psl:";
        } else if in_psl && line.trim_start().starts_with("authorization:") {
            return true;
        }
    }
    false
}

/// Saves a session for "Stay signed in", as the real client does on sign-in.
fn save_session(username: &str) {
    let Some(file) = settings_file() else { return };
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let session = format!("psl:\r\n    authorization:\r\n        riot-client: \"session-of-{username}\"\r\n");
    let _ = std::fs::write(file, session + &text);
}

// ---- UI Automation --------------------------------------------------------------------------

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IValueProvider,
    IToggleProvider,
    IInvokeProvider
)]
struct Element {
    id: i32,
    hwnd: HWND,
    form: Shared,
}

impl Element {
    fn other(&self, id: i32) -> Result<IRawElementProviderFragment> {
        Ok(Element { id, hwnd: self.hwnd, form: self.form.clone() }.into())
    }
    fn submit_enabled(&self) -> bool {
        let f = self.form.lock().unwrap();
        !f.username.is_empty() && !f.password.is_empty()
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }
    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<windows::core::IUnknown> {
        let me: IRawElementProviderSimple = self.to_interface();
        let supported = match self.id {
            USER | PASS => pattern == UIA_ValuePatternId,
            REMEMBER => pattern == UIA_TogglePatternId,
            SUBMIT => pattern == UIA_InvokePatternId,
            _ => false,
        };
        if supported {
            windows::core::Interface::cast(&me)
        } else {
            Err(Error::empty())
        }
    }
    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        static ASKED: AtomicBool = AtomicBool::new(false);
        if (self.id, property) == (SUBMIT, UIA_IsEnabledPropertyId)
            && self.submit_enabled()
            && mode("slow-button")
            && !ASKED.swap(true, Ordering::SeqCst)
        {
            record("client.txt", "button");
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        let v = match (self.id, property) {
            (USER, UIA_AutomationIdPropertyId) => VARIANT::from("username"),
            (PASS, UIA_AutomationIdPropertyId) => VARIANT::from("password"),
            (REMEMBER, UIA_AutomationIdPropertyId) => VARIANT::from("remember-me"),
            (USER | PASS, UIA_ControlTypePropertyId) => VARIANT::from(UIA_EditControlTypeId.0),
            (REMEMBER, UIA_ControlTypePropertyId) => VARIANT::from(UIA_CheckBoxControlTypeId.0),
            (SUBMIT, UIA_ControlTypePropertyId) => VARIANT::from(UIA_ButtonControlTypeId.0),
            (SUBMIT, UIA_ClassNamePropertyId) => VARIANT::from("mobile-button icon-button"),
            (PASS, UIA_IsPasswordPropertyId) => VARIANT::from(self.form.lock().unwrap().masked),
            (SUBMIT, UIA_IsEnabledPropertyId) => VARIANT::from(self.submit_enabled()),
            (ROOT, _) => VARIANT::default(),
            (_, UIA_IsEnabledPropertyId) => VARIANT::from(true),
            _ => VARIANT::default(),
        };
        Ok(v)
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.id == ROOT {
            unsafe { UiaHostProviderFromHwnd(self.hwnd) }
        } else {
            Err(Error::empty())
        }
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let to = match (self.id, direction) {
            (ROOT, NavigateDirection_FirstChild) => USER,
            (ROOT, NavigateDirection_LastChild) => LAST,
            (ROOT, _) => return Err(Error::empty()),
            (_, NavigateDirection_Parent) => ROOT,
            (id, NavigateDirection_NextSibling) if id < LAST => id + 1,
            (id, NavigateDirection_PreviousSibling) if id > USER => id - 1,
            _ => return Err(Error::empty()),
        };
        self.other(to)
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        if self.id == ROOT {
            return Ok(std::ptr::null_mut());
        }
        unsafe {
            let sa = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, v) in [UiaAppendRuntimeId as i32, self.id].iter().enumerate() {
                SafeArrayPutElement(sa, &(i as i32), v as *const i32 as *const _)?;
            }
            Ok(sa)
        }
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        let top = r.top as f64 + 40.0 * self.id as f64;
        Ok(UiaRect { left: r.left as f64 + 20.0, top, width: 200.0, height: 30.0 })
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        let root: IRawElementProviderFragment = self.other(ROOT)?;
        windows::core::Interface::cast(&root)
    }
}

impl IRawElementProviderFragmentRoot_Impl for Element_Impl {
    fn ElementProviderFromPoint(&self, _x: f64, _y: f64) -> Result<IRawElementProviderFragment> {
        Err(Error::empty())
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        Err(Error::empty())
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: &PCWSTR) -> Result<()> {
        let text = unsafe { value.to_string() }.unwrap_or_default();
        let mut f = self.form.lock().unwrap();
        match self.id {
            USER => f.username = text,
            PASS => f.password = text,
            _ => return Err(E_FAIL.into()),
        }
        Ok(())
    }
    fn Value(&self) -> Result<BSTR> {
        let f = self.form.lock().unwrap();
        Ok(match self.id {
            USER => BSTR::from(f.username.as_str()),
            PASS => BSTR::from(f.password.as_str()),
            _ => BSTR::new(),
        })
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        let mut f = self.form.lock().unwrap();
        f.remember = !f.remember;
        Ok(())
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(if self.form.lock().unwrap().remember { ToggleState_On } else { ToggleState_Off })
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        if !self.submit_enabled() {
            return Err(HRESULT(UIA_E_ELEMENTNOTENABLED as i32).into());
        }
        let f = self.form.lock().unwrap();
        record("signin.txt", &format!("submitted|{}|{}|remember={}", f.username, f.password, f.remember));
        if f.remember {
            save_session(&f.username);
        }
        Ok(())
    }
}
