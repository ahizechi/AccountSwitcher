//! Fills the Riot Client's sign-in form through UI Automation and presses its sign-in button.
//!
//! No keystrokes are simulated: the text is set on the username and password boxes directly
//! (checked on 5 Dec 2026 against client v143.0.18: the client's sign-in button enables as for
//! typed text), so nothing can land in another window if focus moves. The form's controls are
//! found by the ids the client gives them: `username`, `password` and `remember-me`.

use std::time::{Duration, Instant};

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, ToggleState_On, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
    UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindowAsync, SW_RESTORE};

use crate::creds::{wipe, Secret};

pub const USERNAME_ID: &str = "username";
pub const PASSWORD_ID: &str = "password";
pub const REMEMBER_ID: &str = "remember-me";
/// The sign-in arrow button has no name or id; its class list includes this.
pub const SUBMIT_CLASS: &str = "icon-button";

pub struct Form {
    pub window: HWND,
    root: IUIAutomationElement,
    username: IUIAutomationElement,
    password: IUIAutomationElement,
}

/// What `probe` saw, for diagnostics. Never includes field contents.
#[derive(Debug, Default)]
pub struct Probe {
    pub username: bool,
    pub password_is_masked: bool,
    pub remember_on: Option<bool>,
    pub submit_enabled: Option<bool>,
}

pub enum WaitError {
    /// No sign-in form appeared. `window` says whether a client window was seen at all.
    Timeout { window: bool },
    /// The program starting the client ended first, so no form is coming.
    Gone,
    /// The user stopped the switch.
    Stopped,
}

/// How long one call into the client may take before it counts as failed. A client that hangs
/// (busy updating, or stuck) would otherwise hold the switch for as long as it hangs.
const CONNECT_MS: u32 = 2_000;
const CALL_MS: u32 = 5_000;

pub struct Automation(IUIAutomation);

/// Clears a BSTR's characters before it is freed. Used for anything holding a password.
fn wipe_bstr(b: &BSTR) {
    let len = b.len();
    if len > 0 {
        let p = b.as_ptr() as *mut u16;
        wipe(unsafe { std::slice::from_raw_parts_mut(p, len) });
    }
}

impl Automation {
    /// Needs COM initialized on the calling thread.
    pub fn new() -> Result<Self, String> {
        let ui: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("Windows UI Automation isn't available ({}).", e.code()))?;
        if let Ok(limits) = ui.cast::<IUIAutomation2>() {
            unsafe {
                let _ = limits.SetConnectionTimeout(CONNECT_MS);
                let _ = limits.SetTransactionTimeout(CALL_MS);
            }
        }
        Ok(Automation(ui))
    }

    fn by_id(&self, root: &IUIAutomationElement, id: &str) -> Option<IUIAutomationElement> {
        unsafe {
            let cond = self.0.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id)).ok()?;
            root.FindFirst(TreeScope_Descendants, &cond).ok()
        }
    }

    fn submit_button(&self, root: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        unsafe {
            let cond = self
                .0
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0))
                .ok()?;
            let all = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            for i in 0..all.Length().unwrap_or(0) {
                let Ok(b) = all.GetElement(i) else { continue };
                let class = b.CurrentClassName().map(|c| c.to_string()).unwrap_or_default();
                if class.split_whitespace().any(|c| c == SUBMIT_CLASS) {
                    return Some(b);
                }
            }
            None
        }
    }

    /// The sign-in form in `window`, if that window is showing it.
    pub fn form(&self, window: HWND) -> Option<Form> {
        unsafe {
            // A minimized Chromium window exposes no page content. Asked without waiting: a client
            // that has stopped answering would otherwise hold this thread for good.
            if IsIconic(window).as_bool() {
                let _ = ShowWindowAsync(window, SW_RESTORE);
            }
            let root = self.0.ElementFromHandle(window).ok()?;
            let username = self.by_id(&root, USERNAME_ID)?;
            let password = self.by_id(&root, PASSWORD_ID)?;
            // Only a masked password box counts: never put a password in a visible field.
            if !password.CurrentIsPassword().ok()?.as_bool() {
                return None;
            }
            Some(Form { window, root, username, password })
        }
    }

    /// Polls `windows()` until one shows the sign-in form or `timeout` passes. Stops early once
    /// `gone()` says the program starting the client has ended, or `stopped()` says the user
    /// stopped the switch.
    pub fn wait_for_form(
        &self,
        windows: impl Fn() -> Vec<HWND>,
        gone: impl Fn() -> bool,
        stopped: impl Fn() -> bool,
        timeout: Duration,
    ) -> Result<Form, WaitError> {
        let deadline = Instant::now() + timeout;
        let mut seen = false;
        loop {
            if stopped() {
                return Err(WaitError::Stopped);
            }
            // Read before looking, so a form shown just before it ended is still found.
            let ended = gone();
            for w in windows() {
                seen = true;
                if stopped() {
                    return Err(WaitError::Stopped);
                }
                if let Some(f) = self.form(w) {
                    return Ok(f);
                }
            }
            if ended {
                return Err(WaitError::Gone);
            }
            if Instant::now() >= deadline {
                return Err(WaitError::Timeout { window: seen });
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// The form once the page has stopped changing: the same boxes found twice in a row, 300 ms
    /// apart (the page can re-render just after it first appears). None if the form went away.
    pub fn settled(&self, first: Form) -> Option<Form> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = first;
        loop {
            std::thread::sleep(Duration::from_millis(300));
            let now = self.form(last.window)?;
            let same = |a: &IUIAutomationElement, b: &IUIAutomationElement| {
                unsafe { self.0.CompareElements(a, b) }.is_ok_and(|s| s.as_bool())
            };
            if (same(&now.username, &last.username) && same(&now.password, &last.password))
                || Instant::now() >= deadline
            {
                return Some(now);
            }
            last = now;
        }
    }

    /// Puts the username and password in the form, unticks "Stay signed in" and presses the
    /// sign-in button. Returns once the button is pressed; what follows (CAPTCHA, 2FA) is the
    /// user's. Once `stopped()` says so, it ends without pressing anything more.
    pub fn fill_and_submit(
        &self,
        form: &Form,
        username: &str,
        password: &Secret,
        stopped: impl Fn() -> bool,
    ) -> Result<(), String> {
        let lost = || "The Riot sign-in screen changed while filling it in. Try again.".to_string();
        let halt = || crate::switch::STOPPED.to_string();
        unsafe {
            let user_box: IUIAutomationValuePattern =
                form.username.GetCurrentPatternAs(UIA_ValuePatternId).map_err(|_| lost())?;
            let pass_box: IUIAutomationValuePattern =
                form.password.GetCurrentPatternAs(UIA_ValuePatternId).map_err(|_| lost())?;

            if stopped() {
                return Err(halt());
            }
            user_box.SetValue(&BSTR::from(username)).map_err(|_| lost())?;
            if stopped() {
                return Err(halt());
            }
            let secret = BSTR::from_wide(password.as_wide());
            let set = pass_box.SetValue(&secret);
            wipe_bstr(&secret);
            drop(secret);
            set.map_err(|_| lost())?;

            // Read back: the username exactly, the password by length only. Chromium applies the
            // values asynchronously, so give it a moment.
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let typed_user = user_box.CurrentValue().map_err(|_| lost())?;
                let typed_pass = pass_box.CurrentValue().map_err(|_| lost())?;
                let pass_len = typed_pass.len();
                wipe_bstr(&typed_pass);
                if typed_user.iter().copied().eq(username.encode_utf16()) && pass_len == password.len() {
                    break;
                }
                if stopped() {
                    return Err(halt());
                }
                if Instant::now() >= deadline {
                    return Err("The Riot Client didn't accept the sign-in details. Try again.".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }

            // With "Stay signed in" ticked the next launch skips this screen, which would stop the
            // next switch.
            if let Some(remember) = self.by_id(&form.root, REMEMBER_ID) {
                if let Ok(t) = remember.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                    if t.CurrentToggleState().is_ok_and(|s| s == ToggleState_On) {
                        let _ = t.Toggle();
                    }
                }
            }

            // The button enables once the client has taken the input.
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if stopped() {
                    return Err(halt());
                }
                if let Some(b) = self.submit_button(&form.root) {
                    if b.CurrentIsEnabled().is_ok_and(|e| e.as_bool()) {
                        let invoke: IUIAutomationInvokePattern =
                            b.GetCurrentPatternAs(UIA_InvokePatternId).map_err(|_| lost())?;
                        // A slow client can take seconds to answer the calls above.
                        if stopped() {
                            return Err(halt());
                        }
                        invoke.Invoke().map_err(|_| lost())?;
                        let _ = SetForegroundWindow(form.window);
                        return Ok(());
                    }
                }
                if Instant::now() >= deadline {
                    let _ = SetForegroundWindow(form.window);
                    return Err("Your details are filled in, but the sign-in button didn't respond. Press Enter in the Riot Client.".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// The value of the control with `id` in `window` (used by the stand-in check).
    pub fn value_of(&self, window: HWND, id: &str) -> Option<String> {
        unsafe {
            let root = self.0.ElementFromHandle(window).ok()?;
            let v: IUIAutomationValuePattern = self.by_id(&root, id)?.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            v.CurrentValue().ok().map(|b| b.to_string())
        }
    }

    /// Reports what the form exposes without changing anything.
    pub fn probe(&self, window: HWND) -> Probe {
        let mut p = Probe::default();
        let Some(f) = self.form(window) else { return p };
        p.username = true;
        p.password_is_masked = true;
        unsafe {
            p.remember_on = self
                .by_id(&f.root, REMEMBER_ID)
                .and_then(|r| r.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).ok())
                .and_then(|t| t.CurrentToggleState().ok())
                .map(|s| s == ToggleState_On);
            p.submit_enabled = self.submit_button(&f.root).and_then(|b| b.CurrentIsEnabled().ok()).map(|e| e.as_bool());
        }
        p
    }
}
