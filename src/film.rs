//! Debug builds only: `accountswitcher --film <dir>` plays a scripted visit to the panel with
//! made-up sample accounts and draws it, frame by frame at 60 fps, through the panel's own
//! drawing, for the README video. It writes `<dir>/panel/NNNNN.png` (the window as it would be
//! that frame, at 200%), `<dir>/grab.png` (the drag cursor), `<dir>/tray.png` (the tray icon) and `<dir>/log.json` (for each frame:
//! the window's opacity, rise and height, and the pointer). Clicks change the panel as the app's
//! own handlers do; nothing is read from or written to the Credential Manager, the settings or
//! any Riot process.

use std::fmt::Write as _;
use std::path::Path;

use accountswitcher::rank::{Ladder, Rank};
use accountswitcher::riot::LAUNCH_TARGETS;

use windows::Win32::System::Com::*;

use crate::gfx::{rect, Gfx, Paint};
use crate::panel::{self, Account, Act, Anim, Drag, Form, Menu, Ui, View, PAGE_S, WIDTH};
use crate::theme::theme_for;

const FPS: i64 = 60;
/// Clock ticks per frame (the panel's motion counts in ticks of `TICKS` a second).
const TICKS: i64 = 6_000;
const SCALE: f32 = 2.0;
/// The film's screen, in panel units: the video is twice this.
const SCREEN: (f32, f32) = (960.0, 540.0);
const TASKBAR: f32 = 48.0;
/// The tray icon's centre, and the panel's right edge and bottom (12 clear of the taskbar).
const TRAY: (f32, f32) = (848.0, SCREEN.1 - TASKBAR / 2.0);
const PANEL_RIGHT: f32 = SCREEN.0 - 12.0;
const PANEL_BOTTOM: f32 = SCREEN.1 - TASKBAR - 12.0;
const PANEL_LEFT: f32 = PANEL_RIGHT - WIDTH;
/// The window's opening and closing, as the flyout has them.
const OPEN_S: f64 = 0.18;
const CLOSE_S: f64 = 0.12;
const LIFT_S: f64 = 0.24;
const LIFT: f32 = 12.0;
const DRAG_START: f32 = 3.0;

/// Where the pointer goes: a control (an account's by nickname, so a reorder doesn't confuse it)
/// or a point on the screen.
#[derive(Clone)]
enum To {
    Act(Act),
    Row(&'static str, fn(usize) -> Act),
    Screen(f32, f32),
}

type Point = (f32, f32);

#[derive(Clone)]
enum Step {
    Move(To, f64),
    Down,
    Up,
}

fn script() -> (Vec<(f64, Step)>, f64) {
    use Step::*;
    let mut s: Vec<(f64, Step)> = Vec::new();
    let click = |s: &mut Vec<(f64, Step)>, t: f64| {
        s.push((t, Down));
        s.push((t + 0.09, Up));
    };
    let mv = |s: &mut Vec<(f64, Step)>, t: f64, to: To, dur: f64| s.push((t, Move(to, dur)));
    // Open the panel from the tray.
    mv(&mut s, 0.3, To::Screen(TRAY.0, TRAY.1), 1.0);
    click(&mut s, 1.5);
    // Past an account (its edit and drag handles show), then Valorant from the game picker.
    mv(&mut s, 2.0, To::Row("Ranked grind", Act::Switch), 0.5);
    mv(&mut s, 2.9, To::Act(Act::LaunchMenu), 0.6);
    click(&mut s, 3.7);
    mv(&mut s, 4.0, To::Act(Act::Launch(1)), 0.45);
    click(&mut s, 4.7);
    // League of Legends.
    mv(&mut s, 5.9, To::Act(Act::LaunchMenu), 0.4);
    click(&mut s, 6.5);
    mv(&mut s, 6.8, To::Act(Act::Launch(2)), 0.35);
    click(&mut s, 7.4);
    // Tag Smurf for Valorant: it leaves League's list.
    mv(&mut s, 8.5, To::Row("Smurf", Act::Switch), 0.45);
    mv(&mut s, 9.1, To::Row("Smurf", Act::Edit), 0.3);
    click(&mut s, 9.6);
    mv(&mut s, 10.3, To::Act(Act::Tag(0)), 0.5);
    click(&mut s, 11.0);
    mv(&mut s, 11.5, To::Act(Act::Save), 0.55);
    click(&mut s, 12.3);
    // Back to Valorant, where Smurf now is.
    mv(&mut s, 13.5, To::Act(Act::LaunchMenu), 0.4);
    click(&mut s, 14.1);
    mv(&mut s, 14.4, To::Act(Act::Launch(1)), 0.35);
    click(&mut s, 15.0);
    // Drag Smurf to the top.
    mv(&mut s, 15.9, To::Row("Smurf", Act::Switch), 0.4);
    mv(&mut s, 16.4, To::Row("Smurf", Act::Grip), 0.3);
    s.push((16.9, Down));
    mv(&mut s, 17.0, To::Row("Daily", Act::Grip), 0.75);
    s.push((17.95, Up));
    // Deceive on.
    mv(&mut s, 18.5, To::Act(Act::Deceive), 0.6);
    click(&mut s, 19.3);
    // Settings: violet, then light and back to dark.
    mv(&mut s, 19.9, To::Act(Act::Settings), 0.45);
    click(&mut s, 20.6);
    mv(&mut s, 21.2, To::Act(Act::Accent(2)), 0.5);
    click(&mut s, 21.9);
    mv(&mut s, 22.5, To::Act(Act::ThemeMenu), 0.45);
    click(&mut s, 23.1);
    mv(&mut s, 23.4, To::Act(Act::Appearance(1)), 0.35);
    click(&mut s, 24.0);
    mv(&mut s, 25.0, To::Act(Act::ThemeMenu), 0.3);
    click(&mut s, 25.5);
    mv(&mut s, 25.8, To::Act(Act::Appearance(2)), 0.35);
    click(&mut s, 26.4);
    mv(&mut s, 27.1, To::Act(Act::Back), 0.5);
    click(&mut s, 27.8);
    // Sign in to Daily: the panel goes, and the switch carries on in the background.
    mv(&mut s, 28.5, To::Row("Daily", Act::Switch), 0.55);
    click(&mut s, 29.4);
    mv(&mut s, 29.9, To::Screen(640.0, 330.0), 0.9);
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    (s, 31.4)
}

fn account(nickname: &str, username: &str, rank: Option<(u32, u32)>, tags: &[&str]) -> Account {
    Account {
        nickname: nickname.into(),
        username: username.into(),
        known: rank.is_some(),
        rank: rank.map(|(tier, rr)| Rank { tier, rr }),
        solo: None,
        tft: None,
        tags: tags.iter().map(|t| t.to_string()).collect(),
    }
}

fn sample() -> Ui {
    let mut ui = Ui::new();
    ui.accounts = vec![
        account("Daily", "sample-daily", Some((13, 45)), &["VAL"]),
        account("Ranked grind", "sample-grind", Some((21, 78)), &["VAL"]),
        account("Flex queue", "sample-flex", None, &["LOL"]),
        account("Chill TFT", "sample-tft", None, &["TFT"]),
        account("Smurf", "sample-alt", Some((0, 0)), &[]),
    ];
    // League and TFT ranks, shown while their game is chosen: Gold II and Platinum IV.
    ui.accounts[2].solo = Some(Ladder { tier: 4, division: 2, lp: 45 });
    ui.accounts[3].tft = Some(Ladder { tier: 5, division: 4, lp: 12 });
    ui.last = Some("Smurf".into());
    ui.accent = 1;
    ui.startup = true;
    ui.deceive_path = Some("Deceive.exe".into());
    ui.updates = panel::Updates::Idle;
    ui.motion.enabled = true;
    ui.motion.freq = TICKS;
    ui
}

/// The panel's top on the screen, for a window `h` tall.
fn top(h: f32) -> f32 {
    PANEL_BOTTOM - h
}

/// What a click on `a` does, as the app's handlers have it (without saving anything).
fn act(ui: &mut Ui, a: Act) -> bool {
    let mut closes = false;
    // An open menu closes once anything is chosen, in it or elsewhere.
    ui.menu.take_if(|m| a != m.opener());
    let go = |ui: &mut Ui, view: View| {
        ui.view = view;
        ui.menu = None;
        ui.error = None;
        ui.focus = None;
        ui.scroll = 0.0;
    };
    match a {
        Act::LaunchMenu | Act::ThemeMenu => {
            let m = if a == Act::LaunchMenu { Menu::Launch } else { Menu::Theme };
            if ui.menu.take().is_none() {
                ui.menu = Some(m);
            }
        }
        Act::Launch(i) => ui.launch = panel::launch_choice(i).map(str::to_string),
        Act::Edit(i) => {
            let a = &ui.accounts[i];
            ui.field_text = [a.nickname.clone(), a.username.clone()];
            ui.fields_shown = false;
            let form = Form { editing: Some(a.nickname.clone()), tags: a.tags.clone(), ..Default::default() };
            go(ui, View::Form(form));
        }
        Act::Tag(i) => {
            let tag = LAUNCH_TARGETS[i].0;
            if let Some(f) = ui.form_mut() {
                match f.tags.iter().position(|t| t == tag) {
                    Some(at) => {
                        f.tags.remove(at);
                    }
                    None => f.tags.push(tag.to_string()),
                }
            }
        }
        Act::Save => {
            if let Some(f) = ui.form().cloned() {
                if let Some(a) = ui.accounts.iter_mut().find(|a| Some(&a.nickname) == f.editing.as_ref()) {
                    a.tags = f.tags;
                }
            }
            go(ui, View::Main);
        }
        Act::Deceive => ui.deceive = !ui.deceive,
        Act::Settings => go(ui, View::Settings),
        Act::Accent(i) => ui.accent = i,
        Act::Appearance(i) => ui.appearance = i,
        Act::Back => go(ui, View::Main),
        Act::Switch(i) => {
            ui.busy = Some(ui.accounts[i].nickname.clone());
            closes = true;
        }
        _ => {}
    }
    closes
}

fn ease(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
    }
}

pub fn run(dir: &str) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let dir = Path::new(dir);
    let _ = std::fs::create_dir_all(dir.join("panel"));
    let Ok(g) = Gfx::new() else { return };
    if let Ok((bmp, rt)) = g.bitmap_target(64, 64, 1.0) {
        unsafe {
            rt.BeginDraw();
            g.draw_grab(&rt, 0.0, 0.0, 64.0);
            let _ = rt.EndDraw(None, None);
        }
        let _ = crate::shots::save_png(&bmp, &dir.join("grab.png"));
    }
    // The tray icon, white for a dark taskbar.
    if let Ok((bmp, rt)) = g.bitmap_target(64, 64, 1.0) {
        unsafe {
            rt.BeginDraw();
            if let Ok(p) = Paint::new(&rt, &g) {
                p.glyph(0.0, 0.0, 64.0, crate::gfx::Rgb(0xFFFFFF));
            }
            let _ = rt.EndDraw(None, None);
        }
        let _ = crate::shots::save_png(&bmp, &dir.join("tray.png"));
    }
    let (steps, end) = script();
    let mut ui = sample();
    let mut fired = 0;
    // The pointer: where it is, and the move under way (from, to, start, length).
    let mut at = (560.0f32, 300.0f32);
    // The pointer's current move: from, to, start and length in seconds.
    let mut moving: Option<(Point, Point, f64, f64)> = None;
    let mut down = false;
    // Open: Some(true); closing: Some(false) until faded; shut: None.
    let mut open: Option<bool> = None;
    let mut closing_since = 0i64;
    let mut win_h = 0.0f32;
    let mut log = String::from("{\"fps\":60,\"screen\":[960,540],\"taskbar\":48,");
    let _ = write!(
        log,
        "\"tray\":[{},{}],\"panel\":[{},{}],\"end\":{end},\"frames\":[",
        TRAY.0, TRAY.1, PANEL_LEFT, PANEL_BOTTOM
    );
    let frames = (end * FPS as f64).round() as i64;
    for f in 0..frames {
        let t = f as f64 / FPS as f64;
        let now = 1_000_000 + f * TICKS / FPS;
        let local = |p: (f32, f32), h: f32| (p.0 - PANEL_LEFT, p.1 - top(h));
        while fired < steps.len() && steps[fired].0 <= t {
            let (st, step) = steps[fired].clone();
            fired += 1;
            match step {
                Step::Move(to, dur) => {
                    let target = match to {
                        To::Screen(x, y) => Some((x, y)),
                        To::Act(a) => ui.area(a).map(|r| ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)),
                        To::Row(name, make) => ui
                            .accounts
                            .iter()
                            .position(|a| a.nickname == name)
                            .and_then(|i| ui.area(make(i)))
                            .map(|r| ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)),
                    };
                    let target = match (&to, target) {
                        (To::Screen(..), Some(p)) => p,
                        (_, Some(p)) => (p.0 + PANEL_LEFT, p.1 - ui.scroll + top(win_h)),
                        (_, None) => {
                            eprintln!("film: nothing to point at for step at {st}s");
                            at
                        }
                    };
                    moving = Some((at, target, st, dur));
                }
                Step::Down => {
                    down = true;
                    let p = local(at, win_h);
                    if open == Some(true) && p.0 >= 0.0 && p.1 >= 0.0 {
                        ui.pressed = ui.hit(p.0, p.1);
                        ui.press_y = p.1 + ui.scroll;
                    } else if open.is_none() && (at.0 - TRAY.0).abs() < 16.0 && (at.1 - TRAY.1).abs() < 16.0 {
                        // The tray icon: the panel opens on the account list.
                        ui.view = View::Main;
                        ui.busy = None;
                        ui.settle();
                        ui.render(&g, None, &theme_for(&ui, false), now);
                        win_h = ui.content_height;
                        ui.motion.start_fade(Anim::Alpha as u32, 0.0, 1.0, now, OPEN_S);
                        ui.motion.start(Anim::Lift as u32, 1.0, 0.0, now, LIFT_S);
                        open = Some(true);
                    }
                }
                Step::Up => {
                    down = false;
                    let p = local(at, win_h);
                    let pressed = ui.pressed.take();
                    let landing = ui.drag_target().zip(ui.drag_top());
                    if let Some(d) = ui.drag.take() {
                        if let Some((to, top)) = landing {
                            if d.from != to {
                                let a = ui.accounts.remove(d.from);
                                ui.accounts.insert(to, a);
                            }
                            ui.land_row(to, top, now);
                        }
                        ui.hover = ui.hit(p.0, p.1);
                    } else if let (Some(pr), Some(h)) = (pressed, ui.hit(p.0, p.1)) {
                        if pr == h && open == Some(true) && act(&mut ui, h) {
                            ui.hover = None;
                            ui.motion.start_fade(Anim::Alpha as u32, 1.0, 0.0, now, CLOSE_S);
                            open = Some(false);
                            closing_since = now;
                        }
                    }
                }
            }
        }
        if let Some((from, to, st, dur)) = moving {
            let u = ease((t - st) / dur) as f32;
            at = (from.0 + (to.0 - from.0) * u, from.1 + (to.1 - from.1) * u);
        }
        let p = local(at, win_h);
        if open == Some(true) {
            if let Some(d) = ui.drag.as_mut() {
                d.y = p.1 + ui.scroll;
            } else if let Some(Act::Grip(i)) = ui.pressed {
                let y = p.1 + ui.scroll;
                if (y - ui.press_y).abs() >= DRAG_START {
                    let slot = ui.slot_of(i).unwrap_or(0);
                    let row_top = panel::ROWS_TOP + slot as f32 * ui.row_pitch();
                    ui.drag = Some(Drag { from: i, y, grab: ui.press_y - row_top });
                    ui.hover = None;
                }
            } else {
                let inside = p.0 >= 0.0 && p.0 < WIDTH && p.1 >= 0.0 && p.1 < win_h;
                ui.hover = if inside { ui.hit(p.0, p.1) } else { None };
            }
        }
        let theme = theme_for(&ui, false);
        let mut alpha = 0.0;
        let mut lift = 0.0;
        if open.is_some() {
            ui.render(&g, None, &theme, now);
            let content = ui.content_height;
            win_h = ui.motion.value_for(Anim::Height as u32, content, now, PAGE_S).round().max(1.0);
            alpha = ui.motion.fade_for(Anim::Alpha as u32, if open == Some(true) { 1.0 } else { 0.0 }, now, CLOSE_S);
            lift = ui.motion.value_for(Anim::Lift as u32, 0.0, now, LIFT_S) * LIFT;
            if open == Some(false) && now - closing_since >= (CLOSE_S * TICKS as f64) as i64 {
                open = None;
                alpha = 0.0;
                ui.view = View::Main;
                ui.menu = None;
            }
        }
        if alpha > 0.0 {
            let h = (win_h * SCALE).round() as u32;
            if let Ok((bmp, rt)) = g.bitmap_target((WIDTH * SCALE) as u32, h, SCALE) {
                unsafe {
                    rt.BeginDraw();
                    rt.Clear(Some(&theme.bg.f(1.0)));
                    if let Ok(paint) = Paint::new(&rt, &g) {
                        ui.render(&g, Some(&paint), &theme, now);
                        // The window's border, as Windows draws it.
                        paint.stroke(rect(0.5, 0.5, WIDTH - 1.0, win_h - 1.0), 8.0, theme.edge, 1.0, 1.0);
                    }
                    let _ = rt.EndDraw(None, None);
                }
                let _ = crate::shots::save_png(&bmp, &dir.join("panel").join(format!("{f:05}.png")));
            }
        }
        let cursor = if ui.drag.is_some() {
            "grab"
        } else if open == Some(true) {
            match ui.hover {
                Some(Act::Grip(_)) => "ns",
                Some(Act::Field(_)) => "beam",
                Some(_) => "hand",
                None => "arrow",
            }
        } else {
            "arrow"
        };
        let _ = write!(
            log,
            "{}[{alpha:.4},{lift:.3},{win_h},{:.2},{:.2},{},\"{cursor}\",{}]",
            if f == 0 { "" } else { "," },
            at.0,
            at.1,
            down as u8,
            theme.dark as u8,
        );
    }
    log.push_str("]}");
    let _ = std::fs::write(dir.join("log.json"), log);
    println!("film: {frames} frames in {}", dir.display());
}
