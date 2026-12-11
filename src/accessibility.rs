//! The panel's custom-drawn controls exposed through Windows Active Accessibility.

use std::cell::Cell;

use windows::core::{implement, Interface, Result, BSTR, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{IDispatch, IDispatch_Impl, ITypeInfo, DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO};
use windows::Win32::System::Ole::{IEnumVARIANT, IEnumVARIANT_Impl};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::{STATE_SYSTEM_FOCUSABLE, STATE_SYSTEM_OFFSCREEN, STATE_SYSTEM_UNAVAILABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::flyout::panel_scale;
use crate::panel::{Act, Control, ControlKind};
use crate::{with, App};

pub const WM_ACCESS_ACTION: u32 = WM_APP + 4;
pub const WM_ACCESS_FOCUS: u32 = WM_APP + 5;

// Not agile: COM then delivers every call, including a screen reader's from another process, on
// the UI thread, where the app state lives.
#[implement(IAccessible, IEnumVARIANT, Agile = false)]
struct Panel {
    hwnd: HWND,
    position: Cell<usize>,
}

pub fn object_result(hwnd: HWND, wparam: WPARAM) -> LRESULT {
    let accessible: IAccessible = Panel { hwnd, position: Cell::new(0) }.into();
    // COM takes the returned object through the system accessibility marshaler.
    unsafe { LresultFromObject(&IAccessible::IID, wparam, &accessible) }
}

fn no_value<T>() -> Result<T> {
    Err(S_FALSE.into())
}

impl Panel {
    fn app<T>(&self, f: impl FnOnce(&App) -> Result<T>) -> Result<T> {
        with(|app| {
            if app.panel != self.hwnd || !unsafe { IsWindowVisible(self.hwnd) }.as_bool() {
                return Err(CO_E_OBJNOTCONNECTED.into());
            }
            f(app)
        })
        .ok_or(CO_E_OBJNOTCONNECTED)?
    }

    fn control<T>(&self, child: &VARIANT, f: impl FnOnce(&App, &Control) -> Result<T>) -> Result<T> {
        let id = i32::try_from(child)?;
        self.app(|app| {
            let control = app.ui.controls.iter().find(|control| control.action.child_id() == id).ok_or(E_INVALIDARG)?;
            f(app, control)
        })
    }

    fn command(&self, child: &VARIANT, message: u32) -> Result<()> {
        self.control(child, |_, control| {
            if !control.enabled {
                return Err(E_ACCESSDENIED.into());
            }
            unsafe { PostMessageW(Some(self.hwnd), message, WPARAM(control.action.child_id() as usize), LPARAM(0)) }
        })
    }
}

impl IDispatch_Impl for Panel_Impl {
    fn GetTypeInfoCount(&self) -> Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _: u32, _: u32) -> Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }
    fn GetIDsOfNames(&self, _: *const GUID, _: *const PCWSTR, _: u32, _: u32, _: *mut i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Invoke(
        &self,
        _: i32,
        _: *const GUID,
        _: u32,
        _: DISPATCH_FLAGS,
        _: *const DISPPARAMS,
        _: *mut VARIANT,
        _: *mut EXCEPINFO,
        _: *mut u32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IAccessible_Impl for Panel_Impl {
    fn accParent(&self) -> Result<IDispatch> {
        let mut parent = std::ptr::null_mut();
        unsafe {
            CreateStdAccessibleObject(self.hwnd, OBJID_WINDOW.0, &IAccessible::IID, &mut parent)?;
            IAccessible::from_raw(parent).cast()
        }
    }
    fn accChildCount(&self) -> Result<i32> {
        self.app(|app| Ok(app.ui.controls.len() as i32))
    }
    fn get_accChild(&self, child: &VARIANT) -> Result<IDispatch> {
        self.control(child, |_, _| no_value())
    }
    fn get_accName(&self, child: &VARIANT) -> Result<BSTR> {
        if i32::try_from(child)? == 0 {
            self.app(|app| Ok(BSTR::from(app.ui.accessible_name())))
        } else {
            self.control(child, |_, control| Ok(BSTR::from(control.name.as_str())))
        }
    }
    fn get_accValue(&self, child: &VARIANT) -> Result<BSTR> {
        if i32::try_from(child)? == 0 {
            return no_value();
        }
        self.control(child, |_, control| control.value.as_deref().map(BSTR::from).map_or_else(no_value, Ok))
    }
    fn get_accDescription(&self, child: &VARIANT) -> Result<BSTR> {
        if i32::try_from(child)? == 0 {
            return self.app(|app| app.ui.accessible_status().as_deref().map(BSTR::from).map_or_else(no_value, Ok));
        }
        no_value()
    }
    fn get_accRole(&self, child: &VARIANT) -> Result<VARIANT> {
        if i32::try_from(child)? == 0 {
            return Ok((ROLE_SYSTEM_PANE as i32).into());
        }
        self.control(child, |_, control| {
            let role = match control.kind {
                ControlKind::Button => ROLE_SYSTEM_PUSHBUTTON,
                ControlKind::Choice(_) => ROLE_SYSTEM_RADIOBUTTON,
                ControlKind::Toggle(_) => ROLE_SYSTEM_CHECKBUTTON,
                ControlKind::Field => ROLE_SYSTEM_TEXT,
                ControlKind::Menu(_) => ROLE_SYSTEM_BUTTONMENU,
            };
            Ok((role as i32).into())
        })
    }
    fn get_accState(&self, child: &VARIANT) -> Result<VARIANT> {
        if i32::try_from(child)? == 0 {
            return self.app(|_| {
                let focused = if unsafe { GetFocus() } == self.hwnd { STATE_SYSTEM_FOCUSED } else { 0 };
                let state = STATE_SYSTEM_FOCUSABLE.0 | focused;
                Ok((state as i32).into())
            });
        }
        self.control(child, |app, control| {
            let mut state = if control.enabled { STATE_SYSTEM_FOCUSABLE.0 } else { STATE_SYSTEM_UNAVAILABLE.0 };
            if app.ui.focus == Some(control.action) && unsafe { GetFocus() } == self.hwnd {
                state |= STATE_SYSTEM_FOCUSED;
            }
            if matches!(control.kind, ControlKind::Choice(true)) {
                state |= STATE_SYSTEM_SELECTED | STATE_SYSTEM_CHECKED;
            }
            if matches!(control.kind, ControlKind::Toggle(true)) {
                state |= STATE_SYSTEM_CHECKED;
            }
            match control.kind {
                ControlKind::Menu(true) => state |= STATE_SYSTEM_EXPANDED,
                ControlKind::Menu(false) => state |= STATE_SYSTEM_COLLAPSED,
                _ => {}
            }
            if control.area.bottom <= app.ui.scroll || control.area.top >= app.ui.scroll + app.ui.viewport {
                state |= STATE_SYSTEM_OFFSCREEN.0;
            }
            Ok((state as i32).into())
        })
    }
    fn get_accHelp(&self, _: &VARIANT) -> Result<BSTR> {
        no_value()
    }
    fn get_accHelpTopic(&self, _: *mut BSTR, _: &VARIANT) -> Result<i32> {
        no_value()
    }
    fn get_accKeyboardShortcut(&self, child: &VARIANT) -> Result<BSTR> {
        if i32::try_from(child)? == 0 {
            return no_value();
        }
        // An account's handle is dragged with the mouse; from the keyboard, these move it.
        self.control(child, |_, control| match control.action {
            Act::Grip(_) => Ok(BSTR::from("Alt+Up, Alt+Down")),
            _ => no_value(),
        })
    }
    fn accFocus(&self) -> Result<VARIANT> {
        self.app(|app| {
            if unsafe { GetFocus() } != self.hwnd {
                return Ok(VARIANT::default());
            }
            Ok(app.ui.focus.map_or(0, |action| action.child_id()).into())
        })
    }
    fn accSelection(&self) -> Result<VARIANT> {
        Ok(VARIANT::default())
    }
    fn get_accDefaultAction(&self, child: &VARIANT) -> Result<BSTR> {
        self.control(child, |_, control| {
            if !control.enabled {
                return no_value();
            }
            Ok(BSTR::from(match control.kind {
                ControlKind::Toggle(_) => "Toggle",
                ControlKind::Choice(_) => "Select",
                ControlKind::Field => "Focus",
                ControlKind::Menu(true) => "Close",
                ControlKind::Menu(false) => "Open",
                _ => "Press",
            }))
        })
    }
    fn accSelect(&self, flags: i32, child: &VARIANT) -> Result<()> {
        if flags & SELFLAG_TAKESELECTION as i32 != 0 {
            self.command(child, WM_ACCESS_ACTION)
        } else if flags & SELFLAG_TAKEFOCUS as i32 != 0 {
            self.command(child, WM_ACCESS_FOCUS)
        } else {
            Err(E_INVALIDARG.into())
        }
    }
    fn accLocation(
        &self,
        left: *mut i32,
        top: *mut i32,
        width: *mut i32,
        height: *mut i32,
        child: &VARIANT,
    ) -> Result<()> {
        if [left, top, width, height].iter().any(|p| p.is_null()) {
            return Err(E_POINTER.into());
        }
        let area = if i32::try_from(child)? == 0 {
            self.app(|_| {
                let mut area = RECT::default();
                unsafe { GetWindowRect(self.hwnd, &mut area)? };
                Ok(area)
            })?
        } else {
            self.control(child, |app, control| {
                let mut origin = POINT::default();
                unsafe {
                    let _ = ClientToScreen(self.hwnd, &mut origin);
                }
                let scale = panel_scale(self.hwnd);
                Ok(RECT {
                    left: origin.x + (control.area.left * scale).round() as i32,
                    top: origin.y + ((control.area.top - app.ui.scroll) * scale).round() as i32,
                    right: origin.x + (control.area.right * scale).round() as i32,
                    bottom: origin.y + ((control.area.bottom - app.ui.scroll) * scale).round() as i32,
                })
            })?
        };
        unsafe {
            left.write(area.left);
            top.write(area.top);
            width.write(area.right - area.left);
            height.write(area.bottom - area.top);
        }
        Ok(())
    }
    fn accNavigate(&self, direction: i32, start: &VARIANT) -> Result<VARIANT> {
        let start = i32::try_from(start)?;
        self.app(|app| {
            let controls = &app.ui.controls;
            let i = controls.iter().position(|c| c.action.child_id() == start);
            let control = match direction as u32 {
                NAVDIR_FIRSTCHILD if start == 0 => controls.first(),
                NAVDIR_LASTCHILD if start == 0 => controls.last(),
                NAVDIR_NEXT => i.and_then(|i| controls.get(i + 1)),
                NAVDIR_PREVIOUS => i.and_then(|i| i.checked_sub(1)).and_then(|i| controls.get(i)),
                _ => return Err(E_INVALIDARG.into()),
            };
            control.map(|c| c.action.child_id().into()).map_or_else(no_value, Ok)
        })
    }
    fn accHitTest(&self, x: i32, y: i32) -> Result<VARIANT> {
        self.app(|app| {
            let mut point = POINT { x, y };
            let mut area = RECT::default();
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut point);
                GetClientRect(self.hwnd, &mut area)?;
            }
            if point.x < 0 || point.y < 0 || point.x >= area.right || point.y >= area.bottom {
                return Ok(VARIANT::default());
            }
            let scale = panel_scale(self.hwnd);
            let x = point.x as f32 / scale;
            let y = point.y as f32 / scale + app.ui.scroll;
            let id = app
                .ui
                .controls
                .iter()
                .rev()
                .find(|c| x >= c.area.left && x < c.area.right && y >= c.area.top && y < c.area.bottom)
                .map_or(0, |c| c.action.child_id());
            Ok(id.into())
        })
    }
    fn accDoDefaultAction(&self, child: &VARIANT) -> Result<()> {
        self.command(child, WM_ACCESS_ACTION)
    }
    fn put_accName(&self, _: &VARIANT, _: &BSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn put_accValue(&self, _: &VARIANT, _: &BSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

// MSAA child IDs remain stable when the visible list changes. Enumerate the actual IDs
// instead of using the default assumption that the IDs are consecutive integers.
impl IEnumVARIANT_Impl for Panel_Impl {
    fn Next(&self, count: u32, output: *mut VARIANT, fetched: *mut u32) -> HRESULT {
        if output.is_null() || (fetched.is_null() && count != 1) {
            return E_POINTER;
        }
        let result = self.app(|app| {
            let position = self.position.get();
            let mut n = 0;
            for control in app.ui.controls.iter().skip(position).take(count as usize) {
                unsafe {
                    output.add(n).write(control.action.child_id().into());
                }
                n += 1;
            }
            self.position.set(position + n);
            Ok(n as u32)
        });
        match result {
            Ok(n) => {
                if !fetched.is_null() {
                    unsafe {
                        fetched.write(n);
                    }
                }
                if n == count {
                    S_OK
                } else {
                    S_FALSE
                }
            }
            Err(error) => error.code(),
        }
    }
    fn Skip(&self, count: u32) -> HRESULT {
        match self.app(|app| {
            let next = self.position.get().saturating_add(count as usize);
            self.position.set(next.min(app.ui.controls.len()));
            Ok(if next <= app.ui.controls.len() { S_OK } else { S_FALSE })
        }) {
            Ok(code) => code,
            Err(error) => error.code(),
        }
    }
    fn Reset(&self) -> Result<()> {
        self.position.set(0);
        Ok(())
    }
    fn Clone(&self) -> Result<IEnumVARIANT> {
        Ok(Panel { hwnd: self.hwnd, position: Cell::new(self.position.get()) }.into())
    }
}

// Look up both the previous and current control states outside COM callbacks.
#[derive(Default)]
pub struct Announcements {
    focus: Option<i32>,
    items: Vec<Control>,
    description: Option<String>,
}

pub fn publish(hwnd: HWND) {
    let events = with(|app| {
        let mut events = Vec::new();
        let old = &mut app.accessible;
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            *old = Announcements::default();
            return events;
        }
        let focus = (unsafe { GetFocus() } == hwnd).then(|| app.ui.focus.map_or(0, |a| a.child_id()));
        if let Some(child) = focus.filter(|_| focus != old.focus) {
            events.push((EVENT_OBJECT_FOCUS, child));
        }
        old.focus = focus;
        let items = &app.ui.controls;
        if items.iter().map(|i| i.action).ne(old.items.iter().map(|i| i.action)) {
            events.push((EVENT_OBJECT_REORDER, 0));
        }
        for new in items {
            if let Some(previous) = old.items.iter().find(|item| item.action == new.action) {
                let child = new.action.child_id();
                if (new.kind, new.enabled) != (previous.kind, previous.enabled) {
                    events.push((EVENT_OBJECT_STATECHANGE, child));
                }
                if new.value != previous.value {
                    events.push((EVENT_OBJECT_VALUECHANGE, child));
                }
                if new.name != previous.name {
                    events.push((EVENT_OBJECT_NAMECHANGE, child));
                }
            }
        }
        old.items.clone_from(items);
        let description = app.ui.accessible_status();
        if description != old.description {
            events.push((EVENT_OBJECT_DESCRIPTIONCHANGE, 0));
        }
        old.description = description;
        events
    })
    .unwrap_or_default();
    for (kind, child) in events {
        unsafe {
            NotifyWinEvent(kind, hwnd, OBJID_CLIENT.0, child);
        }
    }
}
