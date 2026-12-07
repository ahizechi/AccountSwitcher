//! A separate, invisible desktop for checks that open windows. Nothing started on it appears on
//! the user's screen or takes their focus, and it goes when the last handle to it closes.

use std::path::Path;
use std::time::Duration;

use windows::core::{BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, EnumDesktopWindows, SetThreadDesktop, DESKTOP_CONTROL_FLAGS, HDESK,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};

pub struct Desktop {
    handle: HDESK,
    pub name: String,
}

// A desktop handle may be used from any thread.
unsafe impl Send for Desktop {}
unsafe impl Sync for Desktop {}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseDesktop(self.handle);
        }
    }
}

/// One argument, quoted the way Windows programs split their command line.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

impl Desktop {
    /// A new desktop named after this process and `tag`.
    pub fn new(tag: &str) -> Desktop {
        let name = format!("AccountSwitcherCheck-{}-{tag}", std::process::id());
        let handle =
            unsafe { CreateDesktopW(&HSTRING::from(&name), None, None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None) }
                .expect("create a desktop");
        Desktop { handle, name }
    }

    /// Moves the calling thread onto this desktop. It must not have created any window yet (COM
    /// creates one, so call this first).
    pub fn enter(&self) {
        unsafe { SetThreadDesktop(self.handle) }.expect("move the thread onto the check desktop");
    }

    /// Starts `exe` on this desktop with `env` added to this process's environment.
    pub fn spawn(&self, exe: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Child, String> {
        let mut vars: Vec<(String, String)> =
            std::env::vars().filter(|(k, _)| !env.iter().any(|(e, _)| e.eq_ignore_ascii_case(k))).collect();
        vars.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        vars.sort_by_key(|(k, _)| k.to_uppercase());
        let mut block: Vec<u16> = Vec::new();
        for (k, v) in &vars {
            block.extend(format!("{k}={v}").encode_utf16());
            block.push(0);
        }
        block.push(0);
        let mut line: Vec<u16> = std::iter::once(quote(&exe.display().to_string()))
            .chain(args.iter().map(|a| quote(a)))
            .collect::<Vec<_>>()
            .join(" ")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut desktop: Vec<u16> = self.name.encode_utf16().chain(Some(0)).collect();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                &HSTRING::from(exe.as_os_str()),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_UNICODE_ENVIRONMENT,
                Some(block.as_ptr() as *const _),
                None,
                &si,
                &mut pi,
            )
        }
        .map_err(|e| format!("couldn't start {}: {e}", exe.display()))?;
        unsafe {
            let _ = CloseHandle(pi.hThread);
        }
        Ok(Child { pid: pi.dwProcessId, process: pi.hProcess })
    }

    /// Visible top-level windows of process `pid` on this desktop.
    pub fn windows_of(&self, pid: u32) -> Vec<HWND> {
        struct Ctx {
            pid: u32,
            out: Vec<HWND>,
        }
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(l.0 as *mut Ctx) };
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if pid == ctx.pid && unsafe { IsWindowVisible(h) }.as_bool() {
                ctx.out.push(h);
            }
            true.into()
        }
        let mut ctx = Ctx { pid, out: Vec::new() };
        unsafe {
            let _ = EnumDesktopWindows(Some(self.handle), Some(each), LPARAM(&mut ctx as *mut Ctx as isize));
        }
        ctx.out
    }
}

/// A process started on a check desktop. Ended when dropped, if it is still running.
pub struct Child {
    pub pid: u32,
    process: HANDLE,
}

impl Child {
    /// True once it has exited, waiting up to `timeout`.
    pub fn wait(&self, timeout: Duration) -> bool {
        unsafe { WaitForSingleObject(self.process, timeout.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    // Used by the end-to-end tests, not by asctl (both include this file).
    #[allow(dead_code)]
    pub fn exit_code(&self) -> Option<u32> {
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(self.process, &mut code) }.ok()?;
        (code != 259).then_some(code) // STILL_ACTIVE
    }

    /// Asks its windows on `desktop` to close, then ends it if it hasn't within `grace`.
    // Used by asctl, not by the end-to-end tests (both include this file).
    #[allow(dead_code)]
    pub fn close(&self, desktop: &Desktop, grace: Duration) {
        for h in desktop.windows_of(self.pid) {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if !self.wait(grace) {
            self.kill();
        }
    }

    pub fn kill(&self) {
        unsafe {
            let _ = TerminateProcess(self.process, 1);
            WaitForSingleObject(self.process, 5000);
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !self.wait(Duration::ZERO) {
            self.kill();
        }
        unsafe {
            let _ = CloseHandle(self.process);
        }
    }
}
