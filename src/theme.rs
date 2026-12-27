//! The panel's colours: Windows' light or dark setting and accent colour, or the choices made in
//! Settings. The tray glyph always follows the taskbar, whatever the panel uses.

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH};

use accountswitcher::prefs;

use crate::gfx::{Rgb, Theme};
use crate::panel::{Ui, ACCENTS, APPEARANCES};
use crate::{flyout, tray, App};

/// 0xRRGGBB to and from Windows' 0xBBGGRR.
fn swap_rb(v: u32) -> u32 {
    ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF)
}

pub fn colorref(c: Rgb) -> COLORREF {
    COLORREF(swap_rb(c.0))
}

/// The text boxes' text colour, background and background brush.
pub struct FieldColours {
    pub text: COLORREF,
    pub back: COLORREF,
    pub brush: HBRUSH,
}

impl FieldColours {
    pub fn new(t: &Theme) -> FieldColours {
        let brush = unsafe { CreateSolidBrush(colorref(t.field)) };
        FieldColours { text: colorref(t.text), back: colorref(t.field), brush }
    }
}

impl Drop for FieldColours {
    fn drop(&mut self) {
        if !self.brush.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.brush.into());
            }
        }
    }
}

/// Whether the taskbar (and so Windows' own flyouts) is light, and Windows' accent colour.
pub fn read_system() -> (bool, Rgb) {
    let personalize = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let light = prefs::get_dword_at(personalize, "SystemUsesLightTheme").unwrap_or(0) != 0;
    // AccentColor is stored as 0xAABBGGRR.
    let accent = prefs::get_dword_at(r"Software\Microsoft\Windows\DWM", "AccentColor")
        .map(|abgr| Rgb(swap_rb(abgr & 0xFFFFFF)))
        .unwrap_or(Rgb(0x0078D4));
    (light, accent)
}

/// Windows' "Transparency effects" setting.
pub fn transparency_on() -> bool {
    let personalize = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    prefs::get_dword_at(personalize, "EnableTransparency").unwrap_or(1) != 0
}

/// The Settings choices saved in the registry.
pub fn load_choices(ui: &mut Ui) {
    let pick = |name: &str, options: &[&str]| {
        prefs::get_string(name).and_then(|v| options.iter().position(|o| o.eq_ignore_ascii_case(&v))).unwrap_or(0)
    };
    ui.appearance = pick(prefs::APPEARANCE, &APPEARANCES);
    ui.accent = pick(prefs::ACCENT, &ACCENTS.map(|a| a.0));
}

pub fn save_choices(ui: &Ui) {
    let value = |i: usize, name: &str| if i == 0 { String::new() } else { name.to_ascii_lowercase() };
    prefs::set_string(prefs::APPEARANCE, &value(ui.appearance, APPEARANCES[ui.appearance]));
    prefs::set_string(prefs::ACCENT, &value(ui.accent, ACCENTS[ui.accent].0));
}

/// The panel's theme: like the taskbar unless Settings says light or dark.
pub fn theme_for(ui: &Ui, taskbar_light: bool) -> Theme {
    let dark = match ui.appearance {
        1 => false,
        2 => true,
        _ => !taskbar_light,
    };
    let accent = ACCENTS.get(ui.accent).and_then(|a| a.1).map(Rgb).unwrap_or(ui.system_accent);
    Theme::new(dark, accent)
}

/// Rounded corners, dark or light window frame, and a border in the panel's line colour. Glass draws
/// its own edge.
pub fn apply_dwm(hwnd: HWND, t: &Theme, glass: bool) {
    unsafe {
        let corner: u32 = if glass { 1 } else { 2 }; // DWMWCP_DONOTROUND, DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(33), &corner as *const _ as _, 4);
        let dark: u32 = t.dark as u32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &dark as *const _ as _, 4);
        let border = if glass { 0xFFFF_FFFE } else { colorref(t.edge).0 }; // DWMWA_COLOR_NONE
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(34), &border as *const _ as _, 4);
    }
}

/// Re-reads Windows' colours and applies them with the Settings choices to the panel, its text
/// boxes and the tray glyph.
pub fn apply(app: &mut App) {
    let (light, accent) = read_system();
    let taskbar_changed = app.taskbar_light != light;
    app.taskbar_light = light;
    app.ui.system_accent = accent;
    app.theme = theme_for(&app.ui, light);
    apply_dwm(app.panel, &app.theme, app.pane.is_some());
    app.field_colours = FieldColours::new(&app.theme);
    if taskbar_changed {
        tray::set_glyph(app);
    }
    flyout::invalidate(app.panel);
    for f in app.fields {
        flyout::invalidate(f);
    }
}
