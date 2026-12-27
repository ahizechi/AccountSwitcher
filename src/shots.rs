//! Debug builds only: `accountswitcher --shots <dir>` draws each panel state off-screen to PNG
//! files with made-up sample accounts, for visual review. Nothing is read from or written to the
//! Credential Manager, and no Riot process is touched.

use std::path::Path;

use accountswitcher::rank::{Ladder, Rank};

use windows::core::{GUID, HSTRING};
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

use crate::gfx::{Align, Font, Gfx, Paint, Rgb, Surface, Theme};
use crate::glass::Sheet;
use crate::panel::{Account, Act, Drag, Form, Menu, Ui, Updates, View, FOOT_H, ROWS_TOP, SHEET_ROUND, WIDTH};

fn account(nickname: &str, username: &str) -> Account {
    Account {
        nickname: nickname.into(),
        username: username.into(),
        known: false,
        rank: None,
        solo: None,
        tft: None,
        tags: Vec::new(),
    }
}

/// `a` with League (Solo/Duo) and TFT ranks: (tier, division, LP).
fn league(a: Account, solo: (u32, u32, u32), tft: (u32, u32, u32)) -> Account {
    let ladder = |(tier, division, lp)| Some(Ladder { tier, division, lp });
    Account { known: true, solo: ladder(solo), tft: ladder(tft), ..a }
}

fn ranked(nickname: &str, username: &str, tier: u32, rr: u32) -> Account {
    Account { known: true, rank: Some(Rank { tier, rr }), ..account(nickname, username) }
}

fn tagged(mut a: Account, tags: &[&str]) -> Account {
    a.tags = tags.iter().map(|t| t.to_string()).collect();
    a
}

fn sample() -> Ui {
    let mut ui = Ui::new();
    ui.accounts = vec![
        tagged(ranked("Daily", "sample-daily", 13, 45), &["VAL"]),
        league(ranked("Smurf", "sample-alt", 0, 0), (4, 2, 45), (0, 0, 0)),
        tagged(ranked("Ranked grind", "sample-grind", 25, 112), &["VAL"]),
        account("Unrated with friends", "a-long-sample-username-2026"),
        // Shown only while League of Legends is chosen.
        tagged(league(account("Flex queue", "sample-flex"), (6, 4, 12), (9, 0, 312)), &["LOL", "TFT"]),
    ];
    ui.updates = Updates::Idle;
    ui.last = Some("Smurf".into());
    ui.launch = Some("valorant.live".into());
    ui.startup = true;
    ui
}

/// The panel as the window shows it. `height`: at least this tall, the main view's or the form's
/// footer drawn that much lower (for the README pictures, so all three panels are one size).
fn render(g: &Gfx, ui: &mut Ui, t: &Theme, scale: f32, height: f32, path: &Path) -> windows::core::Result<()> {
    render_at(g, ui, t, scale, height, 0, path)
}

/// As `render`, drawn `at` clock ticks after laying out (for a moment in the middle of motion).
fn render_at(
    g: &Gfx,
    ui: &mut Ui,
    t: &Theme,
    scale: f32,
    height: f32,
    at: i64,
    path: &Path,
) -> windows::core::Result<()> {
    unsafe {
        // Sized exactly as the window is: the same layout and text measurement as drawing.
        let h = ui.render(g, None, t, 0);
        let gap = (height - h).max(0.0);
        let full = h + gap;
        let (bmp, rt) = g.bitmap_target((WIDTH * scale).round() as u32, (full * scale).round() as u32, scale)?;
        rt.BeginDraw();
        rt.Clear(Some(&t.bg.f(1.0)));
        let p = Paint::new(&rt, g)?;
        if gap > 0.0 {
            // The list as drawn, then the footer again, lower down.
            let foot = h - FOOT_H;
            rt.PushAxisAlignedClip(&crate::gfx::rect(0.0, 0.0, WIDTH, foot), D2D1_ANTIALIAS_MODE_ALIASED);
            ui.render(g, Some(&p), t, at);
            rt.PopAxisAlignedClip();
            rt.SetTransform(&windows_numerics::Matrix3x2::translation(0.0, gap));
            rt.PushAxisAlignedClip(&crate::gfx::rect(0.0, foot, WIDTH, FOOT_H), D2D1_ANTIALIAS_MODE_ALIASED);
            ui.render(g, Some(&p), t, at);
            rt.PopAxisAlignedClip();
            rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        } else {
            ui.render(g, Some(&p), t, at);
        }
        // Outline like the DWM border on the real window.
        p.stroke(crate::gfx::rect(0.5, 0.5, WIDTH - 1.0, full - 1.0), 8.0, t.edge, 1.0, 1.0);
        rt.EndDraw(None, None)?;
        save_png(&bmp, path)
    }
}

/// The tray glyph at the sizes the tray uses (100% to 200% scaling), white on a dark taskbar and
/// near-black on a light one, at actual size.
fn render_tray(g: &Gfx, path: &Path) -> windows::core::Result<()> {
    let sizes = [16.0, 20.0, 24.0, 32.0];
    let w = sizes.iter().map(|s| s + 12.0).sum::<f32>() + 12.0;
    unsafe {
        let (bmp, rt) = g.bitmap_target(w as u32, 104, 1.0)?;
        rt.BeginDraw();
        let p = Paint::new(&rt, g)?;
        for (row, (bg, ink)) in [(Rgb(0x1C1C1C), Rgb(0xFFFFFF)), (Rgb(0xF3F3F3), Rgb(0x1B1B1B))].iter().enumerate() {
            let top = row as f32 * 52.0;
            p.fill(crate::gfx::rect(0.0, top, w, 52.0), 0.0, *bg, 1.0);
            let mut x = 12.0;
            for s in sizes {
                p.glyph(x, top + 10.0, s, *ink);
                x += s + 12.0;
            }
        }
        rt.EndDraw(None, None)?;
        save_png(&bmp, path)
    }
}

/// The drag pointer at the cursor sizes of 100%, 150% and 200% scaling, on the dark and the light
/// panel, at actual size and then four times as large.
fn render_grab(g: &Gfx, path: &Path) -> windows::core::Result<()> {
    let sizes = [32.0, 48.0, 64.0];
    let w = sizes.iter().map(|s| s + 12.0).sum::<f32>() + 12.0 + 64.0 * 4.0 + 12.0;
    unsafe {
        let (bmp, rt) = g.bitmap_target(w as u32, 2 * (64 * 4 + 24), 1.0)?;
        rt.BeginDraw();
        let p = Paint::new(&rt, g)?;
        for (row, bg) in [Rgb(0x111113), Rgb(0xF3F3F3)].iter().enumerate() {
            let top = row as f32 * (64.0 * 4.0 + 24.0);
            p.fill(crate::gfx::rect(0.0, top, w, 64.0 * 4.0 + 24.0), 0.0, *bg, 1.0);
            let mut x = 12.0;
            for s in sizes {
                g.draw_grab(&rt, x, top + 12.0, s);
                x += s + 12.0;
            }
            g.draw_grab(&rt, x, top + 12.0, 64.0 * 4.0);
        }
        rt.EndDraw(None, None)?;
        save_png(&bmp, path)
    }
}

pub(crate) fn save_png(bmp: &IWICBitmap, path: &Path) -> windows::core::Result<()> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), 0x40000000)?; // GENERIC_WRITE
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        frame.Initialize(None)?;
        let (mut w, mut hh) = (0, 0);
        bmp.GetSize(&mut w, &mut hh)?;
        frame.SetSize(w, hh)?;
        let mut fmt: GUID = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(bmp, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()?;
        Ok(())
    }
}

/// What is behind the glass: a wallpaper with a document partly behind the panel, or the hardest
/// things to read over.
#[derive(Clone, Copy)]
enum Desktop {
    Usual,
    Plain(u32),
    /// A page of large text, black on white or the other way round.
    Text(bool),
}

impl Desktop {
    fn draw(self, p: &Paint, w: f32, h: f32, dark: bool) {
        use crate::gfx::rect;
        match self {
            Desktop::Usual => {
                let (sky, hill, sun, sea) = if dark {
                    (0x2B2A5E, 0x5B2A6E, 0xE0785A, 0x2F7F8F)
                } else {
                    (0x8FC6F0, 0xF3C6D8, 0xF7B267, 0x4F9DDB)
                };
                for i in 0..h as i32 {
                    p.fill(rect(0.0, i as f32, w, 1.5), 0.0, Rgb(sky).mix(Rgb(hill), i as f32 / h), 1.0);
                }
                p.circle(60.0, h * 0.75, 95.0, Rgb(sun), 1.0);
                p.circle(330.0, 90.0, 80.0, Rgb(sea), 1.0);
                p.fill(rect(150.0, 135.0, 260.0, 170.0), 8.0, Rgb(if dark { 0x1B1D22 } else { 0xFFFFFF }), 1.0);
                for i in 0..8 {
                    let line = rect(166.0, 153.0 + i as f32 * 18.0, 170.0 - (i % 3) as f32 * 28.0, 5.0);
                    p.fill(line, 2.5, Rgb(0x8A8F99), 0.8);
                }
            }
            Desktop::Plain(c) => p.fill(rect(0.0, 0.0, w, h), 0.0, Rgb(c), 1.0),
            Desktop::Text(black) => {
                let (page, ink) = if black { (0xFFFFFF, 0) } else { (0, 0xFFFFFF) };
                p.fill(rect(0.0, 0.0, w, h), 0.0, Rgb(page), 1.0);
                for i in 0..(h / 26.0) as i32 {
                    let line = rect(-8.0 * (i % 4) as f32, i as f32 * 26.0, 700.0, 26.0);
                    p.text(
                        "The quick brown fox jumps over the lazy dog",
                        Font::Title,
                        line,
                        Rgb(ink),
                        Align::Left,
                        true,
                    );
                }
            }
        }
    }
}

/// The panel as glass over a desktop, with its shadow, drawn as the window draws it.
fn render_glass(
    g: &Gfx,
    ui: &mut Ui,
    t: &Theme,
    scale: f32,
    desktop: Desktop,
    path: &Path,
) -> windows::core::Result<()> {
    let t = t.on_glass();
    let h = (ui.render(g, None, &t, 0).min(ui.viewport) * scale).round() as i32;
    let w = (WIDTH * scale).round() as i32;
    let m = Sheet::around(scale);
    let (fw, fh) = (w + m * 2, h + m * 2);
    let (dw, dh) = (fw as f32 / scale, fh as f32 / scale);
    let none = windows::core::Error::empty;
    let back = Surface::new(g, fw, fh).ok_or_else(none)?;
    let paint = |s: &Surface, h: i32, f: &mut dyn FnMut(&Paint)| unsafe {
        s.begin(h);
        s.rt.SetDpi(96.0 * scale, 96.0 * scale);
        s.rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        s.rt.BeginDraw();
        s.rt.Clear(None);
        f(&Paint::new(&s.rt, g)?);
        s.rt.EndDraw(None, None)
    };
    let copy = |s: &Surface| {
        let mut px = Vec::new();
        s.edit(|from| px = from.to_vec());
        px
    };
    paint(&back, fh, &mut |p| desktop.draw(p, dw, dh, t.dark))?;
    let mut sheet = Sheet::from(fw as usize, fh as usize, scale, copy(&back)).ok_or_else(none)?;
    let panel = Surface::new(g, w, h).ok_or_else(none)?;
    paint(&panel, h, &mut |p| {
        let _ = sheet.draw(p, &t.sheet(SHEET_ROUND, ui.frosted), 0, h as usize);
        ui.draw(g, p, &t, 0);
    })?;
    panel.edit(|px| sheet.trim(px, w as usize));
    let (panel, shadow) = (copy(&panel), sheet.take_shadow().unwrap_or_default());
    unsafe {
        let (bmp, rt) = g.bitmap_target(fw as u32, fh as u32, scale)?;
        rt.BeginDraw();
        let p = Paint::new(&rt, g)?;
        desktop.draw(&p, dw, dh, t.dark);
        p.picture(0, 0, fw, &shadow);
        p.picture(m, m, w, &panel);
        rt.EndDraw(None, None)?;
        save_png(&bmp, path)
    }
}

/// Every kind of view as glass over a wallpaper, then the views with the most small text over the
/// hardest things to read over.
fn glass_shots(g: &Gfx, dir: &Path, log: &mut String) {
    type Set = fn(&mut Ui);
    let views: Vec<(&str, Set)> = vec![
        ("main", (|u| u.hover = Some(Act::Switch(1)))),
        (
            "main-menu",
            (|u| {
                u.menu = Some(Menu::Launch);
                u.hover = Some(Act::Launch(1));
            }),
        ),
        (
            "main-busy-error",
            (|u| {
                u.busy = Some("Ranked grind".into());
                u.error = Some("The Riot Client didn't open within 2 minutes.".into());
            }),
        ),
        ("main-drag", (|u| u.drag = Some(Drag { from: 0, y: ROWS_TOP + 60.0, grab: 20.0 }))),
        (
            "main-scrolled",
            (|u| {
                u.viewport = 200.0;
                u.scroll = 30.0;
            }),
        ),
        (
            "settings",
            (|u| {
                u.view = View::Settings;
                u.hover = Some(Act::Glass);
            }),
        ),
        (
            "settings-menu",
            (|u| {
                u.view = View::Settings;
                u.menu = Some(Menu::Theme);
            }),
        ),
        (
            "form",
            (|u| {
                u.view = View::Form(Form {
                    editing: Some("Smurf".into()),
                    error: Some("Another saved account already uses this nickname.".into()),
                    remove_armed: true,
                    tags: vec!["LOL".into()],
                });
                u.field_text = ["Daily".into(), "sample-alt".into()];
                u.focus = Some(Act::Field(0));
            }),
        ),
        ("confirm", (|u| u.view = View::Confirm { nickname: "Daily".into(), games: "Valorant".into(), count: 1 })),
        ("frosted", (|u| u.frosted = true)),
    ];
    let hard = [
        ("white", Desktop::Plain(0xFFFFFF)),
        ("black", Desktop::Plain(0)),
        ("yellow", Desktop::Plain(0xFFD400)),
        ("text", Desktop::Text(true)),
        ("text-light", Desktop::Text(false)),
    ];
    for dark in [true, false] {
        let t = Theme::new(dark, Rgb(0x0078D4));
        let look = if dark { "dark" } else { "light" };
        for (view, set) in &views {
            let tough = matches!(*view, "main" | "settings" | "form" | "main-busy-error" | "main-menu");
            let over = std::iter::once(("", Desktop::Usual)).chain(hard.into_iter().filter(|_| tough));
            for (name, desktop) in over {
                let name = format!("60-glass-{view}-{look}{}{name}", if name.is_empty() { "" } else { "-" });
                let mut ui = sample();
                ui.glass = true;
                set(&mut ui);
                match render_glass(g, &mut ui, &t, 1.5, desktop, &dir.join(format!("{name}.png"))) {
                    Ok(()) => log.push_str(&format!("{name}: ok\n")),
                    Err(e) => log.push_str(&format!("{name}: {e}\n")),
                }
            }
        }
    }
}

pub fn run(dir: &str) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let dir = Path::new(dir);
    let _ = std::fs::create_dir_all(dir);
    let Ok(g) = Gfx::new() else { return };
    let dark = Theme::new(true, Rgb(0x0078D4));
    let light = Theme::new(false, Rgb(0x0078D4));
    let mut log = format!("geist={}\n", g.uses_geist());

    let mut shots: Vec<(&str, Ui, Theme, f32)> = Vec::new();
    shots.push(("01-main-dark", sample(), dark, 1.0));
    shots.push(("02-main-light", sample(), light, 1.0));
    let mut u = sample();
    u.hover = Some(Act::Switch(0));
    u.busy = Some("Ranked grind".into());
    shots.push(("03-signing-in-hover", u, dark, 1.0));
    let mut u = sample();
    u.hover = Some(Act::Stop);
    u.busy = Some("Ranked grind".into());
    shots.push(("03-signing-in-stop-hover", u, light, 1.0));
    shots.push(("04-empty", Ui::new(), dark, 1.0));
    let mut u = sample();
    u.launch = Some("teamfighttactics.live".into());
    u.accounts.push(account("A nickname that is far too long to fit on one line here", "sample-long"));
    u.error = Some("The Riot Client didn't open within 2 minutes.".into());
    shots.push(("05-long-name-error", u, dark, 1.0));
    let mut u = sample();
    u.error = Some(crate::switch::RUN_AS_ADMIN.into());
    shots.push(("57-main-client-run-as-admin", u, light, 1.0));
    let mut u = sample();
    u.view = View::Confirm { nickname: "Daily".into(), games: "Valorant".into(), count: 1 };
    shots.push(("06-confirm", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Form(Form::default());
    u.focus = Some(Act::Field(0));
    shots.push(("07-add", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Form(Form {
        editing: Some("Smurf".into()),
        error: Some("Another saved account already uses this nickname.".into()),
        remove_armed: true,
        tags: vec!["LOL".into()],
    });
    u.field_text = ["Daily".into(), "sample-alt".into()];
    shots.push(("08-edit-error-remove", u, light, 1.0));
    shots.push(("09-main-150pct", sample(), dark, 1.5));
    let mut u = sample();
    u.view = View::Settings;
    shots.push(("10-settings-dark", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Settings;
    u.appearance = 1;
    u.accent = 2;
    u.hover = Some(Act::Accent(4));
    let violet = Theme::new(false, Rgb(0x8B5CF6));
    shots.push(("11-settings-light-violet", u, violet, 1.0));
    let mut u = sample();
    u.show_usernames = false;
    shots.push(("12-main-no-usernames", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Settings;
    u.hover = Some(Act::Quit);
    u.error = Some("Windows didn't save the startup setting.".into());
    shots.push(("13-settings-quit-hover-message", u, dark, 1.5));
    let mut u = sample();
    u.view = View::Form(Form { editing: Some("Smurf".into()), ..Default::default() });
    u.field_text = ["Smurf".into(), "sample-alt".into()];
    shots.push(("15-edit-dark", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Form(Form { editing: Some("Smurf".into()), ..Default::default() });
    u.field_text = ["Smurf".into(), "sample-alt".into()];
    u.hover = Some(Act::Remove);
    shots.push(("16-edit-remove-hover-150pct", u, dark, 1.5));
    let mut u = sample();
    u.view = View::Settings;
    u.updates = Updates::Checking;
    shots.push(("17-settings-checking", u, light, 1.0));
    let mut u = sample();
    u.view = View::Settings;
    u.updates = Updates::Ready;
    u.deceive_choosing = true;
    shots.push(("17b-settings-update-ready-choosing-deceive", u, dark, 1.0));

    let deceive = r"C:\Users\someone\AppData\Local\AccountSwitcher\Deceive\25dc5427affed66a\Deceive.exe";
    let chosen = |mut u: Ui| {
        u.deceive_path = Some(deceive.into());
        u.deceive_sha256 = Some("25dc5427affed66aa38ec1d9103ffa1a47256dab4e698bef32543fbf0cf3d2e5".into());
        u
    };
    let mut u = chosen(sample());
    u.deceive = true;
    shots.push(("18-main-deceive-on-dark", u, dark, 1.0));
    let mut u = chosen(sample());
    u.appearance = 1;
    u.deceive = true;
    u.hover = Some(Act::Deceive);
    shots.push(("19-main-deceive-on-light-hover", u, light, 1.0));
    let mut u = sample();
    u.error = Some(accountswitcher::deceive::NOT_DECEIVE.into());
    shots.push(("20-main-not-deceive", u, dark, 1.0));
    let mut u = chosen(sample());
    u.error = Some("Deceive is running, so switching would show you online. Tick Deceive or close it.".into());
    shots.push(("21-main-deceive-running", u, dark, 1.0));
    let mut u = chosen(sample());
    u.deceive = true;
    u.error = Some("Couldn't find Deceive. Choose it again in Settings.".into());
    shots.push(("22-main-deceive-missing", u, dark, 1.0));
    let mut u = chosen(sample());
    u.deceive = true;
    shots.push(("23-main-deceive-on-150pct", u, dark, 1.5));
    let mut u = sample();
    u.deceive_checking = true;
    shots.push(("24-main-deceive-checking", u, dark, 1.0));
    let mut u = chosen(sample());
    u.view = View::Settings;
    u.appearance = 1;
    u.deceive = true;
    shots.push(("25-settings-deceive-chosen-light", u, light, 1.0));
    let mut u = sample();
    u.error = Some(accountswitcher::deceive::NOT_OFFICIAL.into());
    shots.push(("26-main-not-official", u, dark, 1.0));
    let mut u = sample();
    u.error = Some(accountswitcher::deceive::OFFLINE.into());
    shots.push(("27-main-github-unreachable", u, dark, 1.0));
    let mut u = chosen(sample());
    u.deceive = true;
    u.error = Some("Deceive has changed since you chose it, so it wasn't started. Choose it again in Settings.".into());
    shots.push(("28-main-deceive-changed", u, dark, 1.0));
    // "Daily" picked up and carried most of the way to third place: the rows below make room.
    let dragging = |mut u: Ui| {
        u.pressed = Some(Act::Grip(0));
        u.drag = Some(Drag { from: 0, y: ROWS_TOP + 1.6 * u.row_pitch() + 16.0, grab: 16.0 });
        u
    };
    shots.push(("29-main-dragging", dragging(sample()), dark, 1.0));
    let mut u = dragging(chosen(sample()));
    u.appearance = 1;
    u.deceive = true;
    shots.push(("30-main-dragging-light", u, light, 1.0));
    let mut u = sample();
    u.view = View::Settings;
    u.hover = Some(Act::ChooseDeceive);
    shots.push(("31-settings-deceive-not-chosen-hover", u, dark, 1.0));
    let mut u = sample();
    u.hover = Some(Act::Switch(1));
    shots.push(("34-main-row-hover", u, dark, 1.0));
    let mut u = sample();
    u.menu = Some(Menu::Launch);
    u.hover = Some(Act::Launch(2));
    shots.push(("35-launch-menu", u, dark, 1.0));
    let mut u = Ui::new();
    u.appearance = 1;
    u.menu = Some(Menu::Launch);
    shots.push(("36-launch-menu-empty-light", u, light, 1.0));
    let mut u = sample();
    u.view = View::Settings;
    u.appearance = 1;
    u.menu = Some(Menu::Theme);
    u.hover = Some(Act::Appearance(2));
    shots.push(("37-theme-menu-light", u, light, 1.0));
    let mut u = sample();
    u.keyboard = true;
    u.focus = Some(Act::Switch(2));
    shots.push(("38-focus-row", u, dark, 1.0));
    let mut u = sample();
    u.keyboard = true;
    u.menu = Some(Menu::Launch);
    u.focus = Some(Act::Launch(1));
    shots.push(("39-focus-menu-item-150pct", u, dark, 1.5));
    let mut u = sample();
    u.view = View::Settings;
    u.keyboard = true;
    u.focus = Some(Act::Accent(2));
    shots.push(("40-focus-swatch", u, dark, 1.0));
    // Tags: League chosen lists its accounts and the untagged ones; the form ticks the games.
    let mut u = sample();
    u.launch = Some("league_of_legends.live".into());
    shots.push(("44-main-league", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Form(Form { tags: vec!["VAL".into()], ..Default::default() });
    u.hover = Some(Act::Tag(1));
    shots.push(("45-add-tags-hover", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Form(Form {
        editing: Some("Flex queue".into()),
        tags: vec!["LOL".into(), "TFT".into()],
        ..Default::default()
    });
    u.field_text = ["Flex queue".into(), "sample-flex".into()];
    shots.push(("46-edit-tags-light", u, light, 1.0));
    let mut u = sample();
    u.view = View::Form(Form { tags: vec!["VAL".into()], ..Default::default() });
    u.keyboard = true;
    u.focus = Some(Act::Tag(2));
    shots.push(("47-focus-tag-150pct", u, dark, 1.5));
    // No account tagged for the game chosen, and none untagged.
    let mut u = sample();
    u.accounts.retain(|a| !a.tags.is_empty() && !a.tags.iter().any(|t| t == "TFT"));
    u.launch = Some("teamfighttactics.live".into());
    shots.push(("48-main-no-accounts-for-game", u, dark, 1.0));
    let mut u = sample();
    u.view = View::Form(Form { tags: vec!["VAL".into(), "TFT".into()], ..Default::default() });
    u.hover = Some(Act::Tag(0));
    let teal = Theme::new(false, Rgb(0x14B8A6));
    shots.push(("49-add-tags-light-teal-200pct", u, teal, 2.0));
    let mut u = sample();
    u.view = View::Form(Form {
        editing: Some("Daily".into()),
        error: Some("Enter the Riot username.".into()),
        tags: vec!["VAL".into()],
        ..Default::default()
    });
    u.field_text = ["Daily".into(), String::new()];
    shots.push(("50-edit-tags-error", u, dark, 1.0));
    let mut u = sample();
    u.launch = Some("league_of_legends.live".into());
    u.menu = Some(Menu::Launch);
    u.hover = Some(Act::Launch(1));
    shots.push(("51-launch-menu-league", u, dark, 1.0));
    // League and TFT ranks: the chosen game's rank in each row; with the Riot Client alone, the
    // rank of the game an account is tagged for.
    let mut u = sample();
    u.launch = Some("teamfighttactics.live".into());
    shots.push(("52-main-tft", u, dark, 1.0));
    let mut u = sample();
    u.launch = Some("league_of_legends.live".into());
    u.appearance = 1;
    u.show_usernames = false;
    shots.push(("53-main-league-light-no-usernames", u, light, 1.0));
    let mut u = sample();
    u.launch = None;
    u.accounts[4].tags = vec!["TFT".into()];
    shots.push(("54-main-riot-client", u, dark, 1.0));
    let mut u = sample();
    u.launch = Some("league_of_legends.live".into());
    shots.push(("55-main-league-150pct", u, dark, 1.5));
    // The README's pictures (docs/flyout.png, docs/settings.png, docs/add.png), at 2x so they stay
    // sharp. A fifth shown account brings the main panel close to the others' height; the shorter
    // panels' footers are drawn lower, so the README shows all three panels at exactly one size.
    let mut u = sample();
    u.accounts.push(ranked("Duo queue", "sample-duo", 18, 64));
    let mut settings = sample();
    settings.view = View::Settings;
    let mut add = sample();
    // Valorant is chosen, so a new account starts tagged for it.
    add.view = View::Form(Form { tags: vec!["VAL".into()], ..Default::default() });
    let pair =
        u.render(&g, None, &dark, 0).max(settings.render(&g, None, &dark, 0)).max(add.render(&g, None, &dark, 0));
    for (name, mut ui, t, scale) in shots {
        let path = dir.join(format!("{name}.png"));
        match render(&g, &mut ui, &t, scale, 0.0, &path) {
            Ok(()) => log.push_str(&format!("{name}: ok\n")),
            Err(e) => log.push_str(&format!("{name}: {e}\n")),
        }
    }
    // Every accent in both themes: ticked boxes and a menu's tick. Settings with the theme menu open
    // (Usernames, Ask to close games and Startup ticked), and the main panel with Deceive ticked and
    // the game menu open.
    for (i, (accent, rgb)) in crate::panel::ACCENTS.iter().enumerate() {
        for dark_theme in [true, false] {
            let t = Theme::new(dark_theme, Rgb(rgb.unwrap_or(0x0078D4)));
            let look = if dark_theme { "dark" } else { "light" };
            let mut set = sample();
            set.view = View::Settings;
            set.appearance = if dark_theme { 2 } else { 1 };
            set.accent = i;
            set.ask = true;
            set.menu = Some(Menu::Theme);
            let mut main = chosen(sample());
            main.appearance = set.appearance;
            main.accent = i;
            main.deceive = true;
            main.menu = Some(Menu::Launch);
            for (view, mut ui) in [("settings", set), ("main", main)] {
                let name = format!("56-accent-{}-{look}-{view}", accent.to_lowercase());
                match render(&g, &mut ui, &t, 1.5, 0.0, &dir.join(format!("{name}.png"))) {
                    Ok(()) => log.push_str(&format!("{name}: ok\n")),
                    Err(e) => log.push_str(&format!("{name}: {e}\n")),
                }
            }
        }
    }
    let readme = [("32-readme-main-200pct", u), ("33-readme-settings-200pct", settings), ("42-readme-add-200pct", add)];
    for (name, mut ui) in readme {
        let path = dir.join(format!("{name}.png"));
        match render(&g, &mut ui, &dark, 2.0, pair, &path) {
            Ok(()) => log.push_str(&format!("{name}: ok\n")),
            Err(e) => log.push_str(&format!("{name}: {e}\n")),
        }
    }
    // The launch menu 30 ms into opening: partly faded in and still a little low.
    let mut u = sample();
    u.menu = Some(Menu::Launch);
    u.motion.freq = 1000;
    u.motion.enabled = true;
    match render_at(&g, &mut u, &dark, 2.0, 0.0, 30, &dir.join("43-launch-menu-opening-200pct.png")) {
        Ok(()) => log.push_str("43-launch-menu-opening-200pct: ok\n"),
        Err(e) => log.push_str(&format!("43-launch-menu-opening-200pct: {e}\n")),
    }
    glass_shots(&g, dir, &mut log);
    match render_tray(&g, &dir.join("14-tray-glyph.png")) {
        Ok(()) => log.push_str("14-tray-glyph: ok\n"),
        Err(e) => log.push_str(&format!("14-tray-glyph: {e}\n")),
    }
    match render_grab(&g, &dir.join("41-grab-cursor.png")) {
        Ok(()) => log.push_str("41-grab-cursor: ok\n"),
        Err(e) => log.push_str(&format!("41-grab-cursor: {e}\n")),
    }
    let _ = std::fs::write(dir.join("shots.txt"), log);
}
