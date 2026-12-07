//! The flyout's content: layout, drawing and hit areas for the account list, settings, the
//! "close the game?" question and the add/edit form.

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use accountswitcher::riot::LAUNCH_TARGETS;

use crate::gfx::{rect, Align, Font, Gfx, Paint, Rgb, Theme};

pub const WIDTH: f32 = 320.0;
/// Height of a text box in the add/edit form.
pub const FIELD_H: f32 = 34.0;
/// The main view's list rows run nearly edge to edge.
const LIST_X: f32 = 6.0;
const LIST_W: f32 = WIDTH - 2.0 * LIST_X;
/// Where text and controls start inside the list's rows, and where they end on the right.
const EDGE: f32 = LIST_X + 8.0;
/// The strip along the foot of every view.
const FOOT_H: f32 = 44.0;
/// Buttons in a footer strip: their top inside it, their height, and where the last one ends.
const FOOT_BTN_Y: f32 = 8.0;
const FOOT_BTN_H: f32 = 28.0;
const FOOT_RIGHT: f32 = WIDTH - EDGE;

/// How a footer button looks. All of them follow the "Open:" choices: 12 px text, quiet until
/// hovered, and one raised pill for what matters most.
#[derive(Clone, Copy, PartialEq)]
enum Btn {
    /// The raised pill, like the chosen game: the one thing the view is for.
    Primary,
    /// Muted text, a raised wash on hover.
    Quiet,
    /// Like Quiet, but red on hover, and red throughout once armed (true).
    Danger(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Sign in to the account at this index of `Ui::accounts`.
    Switch(usize),
    Edit(usize),
    /// The handle that drags the account at this index to another place (Alt+Up/Down moves it too).
    Grip(usize),
    Add,
    /// 0: open nothing after sign-in; n: the game at index n - 1 of `riot::LAUNCH_TARGETS`.
    Launch(usize),
    Settings,
    /// An index of `APPEARANCES`.
    Appearance(usize),
    /// An index of `ACCENTS`.
    Accent(usize),
    Ask,
    /// Show the Riot usernames in the account list.
    Usernames,
    Startup,
    /// Start the Riot Client through Deceive (the first time asks for the program).
    Deceive,
    /// Choose the Deceive program (Settings), for a newer one or a moved one.
    ChooseDeceive,
    Quit,
    /// Close the running game and sign in (the confirm view).
    Confirm,
    Cancel,
    Back,
    Save,
    Remove,
    /// The text box at this index of the form (nickname, username, password).
    Field(usize),
    /// The version in Settings' footer: checks for an update now (and installs it).
    CheckUpdates,
}

impl Act {
    /// Stable child IDs for Windows accessibility clients, independent of layout and view.
    pub fn child_id(self) -> i32 {
        match self {
            Act::Switch(i) => 10_000 + i as i32,
            Act::Edit(i) => 20_000 + i as i32,
            Act::Grip(i) => 30_000 + i as i32,
            Act::Launch(i) => 1_000 + i as i32,
            Act::Field(i) => 100 + i as i32,
            Act::Appearance(i) => 200 + i as i32,
            Act::Accent(i) => 300 + i as i32,
            Act::Add => 1,
            Act::Ask => 2,
            Act::Usernames => 11,
            Act::Startup => 3,
            Act::Quit => 4,
            Act::Confirm => 5,
            Act::Cancel => 6,
            Act::Back => 7,
            Act::Save => 8,
            Act::Remove => 9,
            Act::Settings => 10,
            Act::CheckUpdates => 12,
            Act::Deceive => 13,
            Act::ChooseDeceive => 14,
        }
    }
}

/// What the flyout shows. Each view carries what it needs, so none can be shown without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Main,
    Settings,
    /// Asking before closing running games: the account to switch to, the games' names and how
    /// many there are.
    Confirm {
        nickname: String,
        games: String,
        count: usize,
    },
    Form(Form),
}

/// Which kind of view, for transitions between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Main,
    Settings,
    Confirm,
    Form,
}

impl View {
    pub fn page(&self) -> Page {
        match self {
            View::Main => Page::Main,
            View::Settings => Page::Settings,
            View::Confirm { .. } => Page::Confirm,
            View::Form(_) => Page::Form,
        }
    }
}

/// The add/edit form's state; the text itself lives in the native text boxes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    /// The nickname being edited, or None when adding.
    pub editing: Option<String>,
    pub error: Option<String>,
    /// "Remove" was pressed once; the next press removes the account.
    pub remove_armed: bool,
}

/// The form's text boxes. Editing, the third is a new password (left empty, the saved one stays).
pub const FIELD_NAMES: [&str; 3] = ["Nickname", "Riot username", "Password"];

/// A text box's label (and spoken name) in the form.
pub fn field_name(i: usize, editing: bool) -> &'static str {
    if i == 2 && editing {
        "New password"
    } else {
        FIELD_NAMES[i]
    }
}

/// One saved account as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub nickname: String,
    pub username: String,
}

/// The updater as Settings shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Updates {
    /// Not offered (a development build, or a copy not installed).
    #[default]
    Off,
    Idle,
    Checking,
    UpToDate,
}

/// The panel's colour scheme: follow Windows, or always light or dark.
pub const APPEARANCES: [&str; 3] = ["System", "Light", "Dark"];

/// Accent choices: Windows' own accent, or a fixed colour.
pub const ACCENTS: [(&str, Option<u32>); 6] = [
    ("System", None),
    ("Blue", Some(0x3B82F6)),
    ("Violet", Some(0x8B5CF6)),
    ("Rose", Some(0xF43F5E)),
    ("Amber", Some(0xF59E0B)),
    ("Green", Some(0x22C55E)),
];

/// Short transitions. Each value eases from wherever it is on screen to its new target, so a quick
/// second click reverses without a jump. Two kinds: movement (knobs, pills, slides, the window's
/// height) and fades (hover, focus, views and the window appearing). With Windows' animation
/// effects off, movement goes straight to its target and only fades run, so changes still read as
/// changes without anything moving. Without a clock (tests and screenshots) nothing animates.
#[derive(Default)]
pub struct Motion {
    /// Movement as well as fades: Windows' animation effects are on.
    pub enabled: bool,
    /// QPC ticks per second.
    pub freq: i64,
    items: Vec<Tween>,
}

#[derive(Clone, Copy)]
struct Tween {
    key: u32,
    from: f32,
    to: f32,
    start: i64,
    /// Seconds.
    dur: f64,
}

/// Switch knobs and selection pills.
const MOTION_S: f64 = 0.16;
/// Hover highlights: quick, so they never trail the pointer.
const HOVER_S: f64 = 0.1;
/// A new view sliding in.
pub const PAGE_S: f64 = 0.22;
/// How far a new view slides in from.
const PAGE_SHIFT: f32 = 10.0;

impl Motion {
    fn elapsed(&self, tw: &Tween, now: i64) -> f64 {
        (now - tw.start) as f64 / self.freq as f64
    }

    fn progress(&self, tw: &Tween, now: i64) -> f32 {
        let t = (self.elapsed(tw, now) / tw.dur).clamp(0.0, 1.0) as f32;
        let e = 1.0 - (1.0 - t).powi(4); // ease-out quart: quick to respond, soft to land
        tw.from + (tw.to - tw.from) * e
    }

    fn on(&self) -> bool {
        self.enabled && self.freq > 0
    }

    /// Fades run whenever there is a clock.
    pub fn fades(&self) -> bool {
        self.freq > 0
    }

    /// The value to draw for `key` at `now`, heading for `target`.
    fn value(&mut self, key: u32, target: f32, now: i64) -> f32 {
        self.value_for(key, target, now, MOTION_S)
    }

    /// Like `value`, with a movement lasting `dur` seconds.
    pub fn value_for(&mut self, key: u32, target: f32, now: i64, dur: f64) -> f32 {
        let on = self.on();
        self.tween(key, target, now, dur, on)
    }

    /// Like `value_for`, for a fade: it runs with Windows' animation effects off too.
    pub fn fade_for(&mut self, key: u32, target: f32, now: i64, dur: f64) -> f32 {
        let on = self.fades();
        self.tween(key, target, now, dur, on)
    }

    fn tween(&mut self, key: u32, target: f32, now: i64, dur: f64, on: bool) -> f32 {
        if !on {
            return target;
        }
        match self.items.iter().position(|t| t.key == key) {
            None => {
                self.items.push(Tween { key, from: target, to: target, start: now, dur });
                target
            }
            Some(i) => {
                let tw = self.items[i];
                let cur = self.progress(&tw, now);
                if tw.to != target {
                    self.items[i] = Tween { key, from: cur, to: target, start: now, dur };
                }
                cur
            }
        }
    }

    /// Moves `key` from `from` to `to` starting now, whatever it was doing.
    pub fn start(&mut self, key: u32, from: f32, to: f32, now: i64, dur: f64) {
        if self.on() {
            self.restart(key, from, to, now, dur);
        }
    }

    /// Like `start`, for a fade.
    pub fn start_fade(&mut self, key: u32, from: f32, to: f32, now: i64, dur: f64) {
        if self.fades() {
            self.restart(key, from, to, now, dur);
        }
    }

    fn restart(&mut self, key: u32, from: f32, to: f32, now: i64, dur: f64) {
        self.items.retain(|t| t.key != key);
        self.items.push(Tween { key, from, to, start: now, dur });
    }

    /// Where `key` is now, if it has been drawn since the last reset.
    pub fn current(&self, key: u32, now: i64) -> Option<f32> {
        self.items.iter().find(|t| t.key == key).map(|t| if self.fades() { self.progress(t, now) } else { t.to })
    }

    /// True while something is still changing (the window keeps repainting until then). Only
    /// tweens allowed to run are ever stored, so this covers movement and fades alike.
    pub fn running(&self, now: i64) -> bool {
        self.fades() && self.items.iter().any(|t| t.from != t.to && self.elapsed(t, now) < t.dur)
    }

    /// Forget positions, so reopening the panel shows the current state without animating to it.
    pub fn reset(&mut self) {
        self.items.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    Button,
    Choice(bool),
    Toggle(bool),
    /// A text box of the form (the native box itself takes the typing).
    Field,
}

#[derive(Clone)]
pub struct Control {
    pub area: D2D_RECT_F,
    pub action: Act,
    pub name: String,
    pub value: Option<String>,
    pub kind: ControlKind,
    pub enabled: bool,
}

pub struct Ui {
    pub view: View,
    /// Saved accounts, in the order the player arranged them (new ones last).
    pub accounts: Vec<Account>,
    /// The account last switched to.
    pub last: Option<String>,
    /// The account being signed in to right now.
    pub busy: Option<String>,
    /// The product id opened after sign-in (always one of `riot::LAUNCH_TARGETS`), or None.
    pub launch: Option<String>,
    pub ask: bool,
    /// Start the Riot Client through Deceive.
    pub deceive: bool,
    /// AccountSwitcher's copy of the Deceive program the player chose, kept while Deceive is off.
    pub deceive_path: Option<String>,
    /// That copy's SHA-256, lower-case hex.
    pub deceive_sha256: Option<String>,
    /// A chosen Deceive is being checked with GitHub.
    pub deceive_checking: bool,
    /// An account row being dragged, once the pointer has moved far enough with the button down.
    pub drag: Option<Drag>,
    /// Where the mouse button went down, in panel coordinates before scrolling.
    pub press_y: f32,
    pub show_usernames: bool,
    pub startup: bool,
    /// An index of `APPEARANCES`.
    pub appearance: usize,
    /// An index of `ACCENTS`.
    pub accent: usize,
    /// Windows' accent colour, shown on the "System" swatch.
    pub system_accent: Rgb,
    pub updates: Updates,
    /// What went wrong, shown in red at the end of the main view or Settings until the view
    /// changes or the flyout closes.
    pub error: Option<String>,
    pub hover: Option<Act>,
    /// The control the mouse button went down on; it acts only if released over it too.
    pub pressed: Option<Act>,
    pub motion: Motion,
    /// The kind of view last laid out: a different one slides in from the side it lies on.
    pub shown_page: Page,
    /// +1 when the new view slides in from the right (going deeper), -1 from the left (back).
    page_dir: f32,
    /// The nickname and username boxes' text, drawn while the form slides in (the native boxes
    /// can't move with it, so they appear once it has arrived).
    pub field_text: [String; 2],
    /// The native text boxes are on screen; until they are, the panel draws their text.
    pub fields_shown: bool,
    pub controls: Vec<Control>,
    /// The focused control; a text box of the form when it has keyboard focus.
    pub focus: Option<Act>,
    pub keyboard: bool,
    pub scroll: f32,
    pub viewport: f32,
    pub content_height: f32,
}

impl Ui {
    pub fn new() -> Ui {
        Ui {
            view: View::Main,
            accounts: Vec::new(),
            last: None,
            busy: None,
            launch: None,
            ask: false,
            deceive: false,
            deceive_path: None,
            deceive_sha256: None,
            deceive_checking: false,
            drag: None,
            press_y: 0.0,
            show_usernames: true,
            startup: false,
            appearance: 0,
            accent: 0,
            system_accent: Rgb(0x0078D4),
            updates: Updates::Off,
            error: None,
            hover: None,
            pressed: None,
            motion: Motion::default(),
            shown_page: Page::Main,
            page_dir: 1.0,
            field_text: [String::new(), String::new()],
            fields_shown: false,
            controls: Vec::new(),
            focus: None,
            keyboard: false,
            scroll: 0.0,
            viewport: f32::INFINITY,
            content_height: 0.0,
        }
    }

    pub fn form(&self) -> Option<&Form> {
        match &self.view {
            View::Form(f) => Some(f),
            _ => None,
        }
    }

    pub fn form_mut(&mut self) -> Option<&mut Form> {
        match &mut self.view {
            View::Form(f) => Some(f),
            _ => None,
        }
    }

    /// The text box with keyboard focus.
    pub fn focused_field(&self) -> Option<usize> {
        match self.focus {
            Some(Act::Field(i)) if self.form().is_some() => Some(i),
            _ => None,
        }
    }

    /// Shows the current view as it is, with nothing in motion (the flyout opening).
    pub fn settle(&mut self) {
        self.motion.reset();
        self.shown_page = self.view.page();
    }

    /// True while a new view is sliding in.
    pub fn page_moving(&self, now: i64) -> bool {
        self.motion.current(K_PAGE, now).is_some_and(|p| p < 1.0)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Act> {
        let y = y + self.scroll;
        self.controls
            .iter()
            .rev()
            .find(|c| c.enabled && x >= c.area.left && x < c.area.right && y >= c.area.top && y < c.area.bottom)
            .map(|c| c.action)
    }

    /// Where a control is, in panel coordinates before scrolling.
    pub fn area(&self, a: Act) -> Option<D2D_RECT_F> {
        self.controls.iter().find(|c| c.action == a).map(|c| c.area)
    }

    pub fn move_focus(&mut self, backwards: bool) {
        self.keyboard = true;
        let mut controls = self.controls.iter().filter(|c| c.enabled);
        self.focus = if backwards {
            let mut controls = controls.rev();
            match self.focus {
                Some(a) => controls.find(|c| c.action == a).and_then(|_| controls.next()),
                None => controls.next(),
            }
            .or_else(|| self.controls.iter().rev().find(|c| c.enabled))
        } else {
            match self.focus {
                Some(a) => controls.find(|c| c.action == a).and_then(|_| controls.next()),
                None => controls.next(),
            }
            .or_else(|| self.controls.iter().find(|c| c.enabled))
        }
        .map(|c| c.action);
        self.reveal_focus();
    }

    /// Where the dragged account would land: an index of `accounts`.
    pub fn drag_target(&self) -> Option<usize> {
        let d = self.drag?;
        let last = self.accounts.len().checked_sub(1)?;
        let slot = ((d.y - d.grab - ROWS_TOP) / ROW_PITCH).round().max(0.0) as usize;
        Some(slot.min(last))
    }

    /// The top of the dragged row as drawn: under the pointer, kept within the list.
    pub fn drag_top(&self) -> Option<f32> {
        let d = self.drag?;
        let last = self.accounts.len().checked_sub(1)? as f32;
        Some((d.y - d.grab).clamp(ROWS_TOP, ROWS_TOP + last * ROW_PITCH))
    }

    /// Lets the account at `index` glide from `from_top` to its own place (after a drop).
    pub fn land_row(&mut self, index: usize, from_top: f32, now: i64) {
        if let Some(a) = self.accounts.get(index) {
            let key = row_key(&a.nickname);
            self.motion.start(key, from_top, ROWS_TOP + index as f32 * ROW_PITCH, now, MOTION_S);
        }
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.scroll = (self.scroll + delta).clamp(0.0, (self.content_height - self.viewport).max(0.0));
    }

    pub fn reveal_focus(&mut self) {
        if let Some(c) = self.controls.iter().find(|c| Some(c.action) == self.focus) {
            let top = c.area.top - 4.0;
            let bottom = c.area.bottom + 4.0;
            if top < self.scroll {
                self.scroll_by(top - self.scroll);
            } else if bottom > self.scroll + self.viewport {
                self.scroll_by(bottom - self.scroll - self.viewport);
            }
        }
    }

    pub fn accessible_status(&self) -> Option<String> {
        if let Some(message) = &self.error {
            return Some(message.clone());
        }
        match &self.view {
            View::Form(f) => f.error.clone(),
            View::Confirm { nickname, games, count } => Some(confirm_text(nickname, games, *count).1),
            View::Main | View::Settings if self.deceive_checking => Some(DECEIVE_CHECKING.into()),
            View::Main | View::Settings => self.busy.as_ref().map(|n| format!("Signing in to {n}")),
        }
    }

    pub fn accessible_name(&self) -> &'static str {
        match &self.view {
            View::Main => "AccountSwitcher",
            View::Settings => "Settings",
            View::Confirm { .. } => "Close the game and switch",
            View::Form(f) if f.editing.is_some() => "Edit account",
            View::Form(_) => "Add account",
        }
    }

    /// Lays out and (when `p` is given) draws the current view. Returns the content height, which is
    /// the same with or without a painter: text is always measured with DirectWrite.
    pub fn render(&mut self, g: &Gfx, p: Option<&Paint>, t: &Theme, now: i64) -> f32 {
        let mut controls = Vec::new();
        if p.is_none() {
            controls = std::mem::take(&mut self.controls);
            controls.clear();
        }
        if p.is_none() && self.view.page() != self.shown_page {
            // Deeper views come in from the right, the account list from the left.
            self.page_dir = if self.view == View::Main { -1.0 } else { 1.0 };
            self.motion.start_fade(K_PAGE, 0.0, 1.0, now, PAGE_S);
            self.shown_page = self.view.page();
        }
        let page = self.motion.fade_for(K_PAGE, 1.0, now, PAGE_S);
        // The slide is movement; with animation effects off the view only fades in.
        let shift = if self.motion.enabled { self.page_dir * PAGE_SHIFT * (1.0 - page) } else { 0.0 };
        let mut motion = std::mem::take(&mut self.motion);
        let mut saved = None;
        if let (Some(p), true) = (p, page < 1.0) {
            let mut m = windows_numerics::Matrix3x2::default();
            unsafe {
                p.rt.GetTransform(&mut m);
                p.rt.SetTransform(&(windows_numerics::Matrix3x2::translation(shift, 0.0) * m));
            }
            saved = Some(m);
        }
        let mut c = Cv {
            g,
            p,
            t,
            controls: &mut controls,
            hover: self.hover,
            pressed: self.pressed,
            motion: &mut motion,
            now,
            fields_shown: self.fields_shown,
        };
        let h = match &self.view {
            View::Main => main_view(&mut c, self),
            View::Settings => settings_view(&mut c, self),
            View::Confirm { nickname, games, count } => confirm_view(&mut c, nickname, games, *count),
            View::Form(f) => form_view(&mut c, self, f),
        };
        self.motion = motion;
        self.content_height = h;
        if p.is_none() {
            self.controls = controls;
            if self.focus.is_some_and(|action| !self.controls.iter().any(|c| c.action == action && c.enabled)) {
                self.focus = None;
            }
            if self.keyboard && self.focus.is_none() {
                self.move_focus(false);
            }
        }
        if let Some(p) = p {
            if self.keyboard {
                // A text box shows its own caret and outline.
                if let Some(c) =
                    self.controls.iter().find(|c| Some(c.action) == self.focus && c.kind != ControlKind::Field)
                {
                    p.stroke(
                        rect(
                            c.area.left + 2.0,
                            c.area.top + 2.0,
                            c.area.right - c.area.left - 4.0,
                            c.area.bottom - c.area.top - 4.0,
                        ),
                        6.0,
                        t.accent_text,
                        1.0,
                        2.0,
                    );
                }
            }
            if let Some(m) = saved {
                unsafe { p.rt.SetTransform(&m) };
                // The new view fades in: the background laid over it, thinning out.
                let cover = h.max(self.viewport.min(4000.0)) + 40.0;
                p.fill(rect(-20.0, -20.0, WIDTH + 40.0, cover), 0.0, t.bg, 1.0 - page);
            }
        }
        h
    }
}

/// The confirm view's title and sentence.
fn confirm_text(nickname: &str, games: &str, count: usize) -> (String, String) {
    let it = if count > 1 { "them" } else { "it" };
    (format!("Close {games}?"), format!("Signing in to \u{201C}{nickname}\u{201D} closes {it} first."))
}

/// What each moving value is, as a `Motion` key.
#[derive(Clone, Copy)]
pub enum Anim {
    /// The "Open:" pill.
    Launch = 1,
    /// The theme pill.
    Appearance = 2,
    /// A new view sliding and fading in.
    Page = 3,
    Ask = 10,
    Startup = 11,
    Usernames = 12,
    Deceive = 13,
    /// Focus ring of text box n: this plus n.
    Focus = 20,
    /// An account row's place in the list: this plus a hash of its nickname (`row_key`).
    Row = 1 << 22,
    /// The window's height, opacity and rise as it opens.
    Height = 900,
    Alpha = 901,
    Lift = 902,
    /// A chosen accent's ring: this plus the accent's index.
    Accent = 1 << 23,
    /// Hover highlights: this plus the control's accessibility id.
    Hover = 1 << 24,
}

const K_LAUNCH: u32 = Anim::Launch as u32;
const K_PAGE: u32 = Anim::Page as u32;
const K_HOVER: u32 = Anim::Hover as u32;
const K_FOCUS: u32 = Anim::Focus as u32;
const K_APPEARANCE: u32 = Anim::Appearance as u32;
const K_ASK: u32 = Anim::Ask as u32;
const K_USERNAMES: u32 = Anim::Usernames as u32;
const K_STARTUP: u32 = Anim::Startup as u32;
const K_DECEIVE: u32 = Anim::Deceive as u32;

/// Shown while a chosen Deceive is checked with GitHub.
const DECEIVE_CHECKING: &str = "Checking Deceive with GitHub\u{2026}";

/// Where the main view's first account row starts, and the distance from one row to the next.
pub const ROWS_TOP: f32 = 30.0;
pub const ROW_PITCH: f32 = 40.0;

/// The motion key of the account row for `nickname`, so a row glides to a new place even when its
/// index changes.
pub fn row_key(nickname: &str) -> u32 {
    let hash = nickname.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    Anim::Row as u32 + (hash & ((1 << 22) - 1))
}

/// An account row being dragged to another place in the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    /// The row's index in `Ui::accounts`.
    pub from: usize,
    /// The pointer, in panel coordinates before scrolling.
    pub y: f32,
    /// How far below the row's top the pointer picked it up.
    pub grab: f32,
}

/// Canvas: draws when painting, always measures and records hit areas.
struct Cv<'a, 'b> {
    g: &'a Gfx,
    p: Option<&'a Paint<'b>>,
    t: &'a Theme,
    controls: &'a mut Vec<Control>,
    hover: Option<Act>,
    pressed: Option<Act>,
    motion: &'a mut Motion,
    now: i64,
    fields_shown: bool,
}

fn center(r: D2D_RECT_F) -> (f32, f32) {
    ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
}

impl Cv<'_, '_> {
    fn fill(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32) {
        if let Some(p) = self.p {
            p.fill(r, radius, c, a);
        }
    }
    fn stroke(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32, width: f32) {
        if let Some(p) = self.p {
            p.stroke(r, radius, c, a, width);
        }
    }
    fn shadow(&self, r: D2D_RECT_F, radius: f32) {
        if let Some(p) = self.p {
            p.shadow(r, radius, self.t.shadow);
        }
    }
    fn lines(&self, pts: &[(f32, f32)], c: Rgb, w: f32) {
        if let Some(p) = self.p {
            p.polyline(pts, c, w);
        }
    }
    fn text(&self, s: &str, f: Font, r: D2D_RECT_F, c: Rgb, a: Align, vc: bool) {
        if let Some(p) = self.p {
            p.text(s, f, r, c, a, vc);
        }
    }
    /// One line, cut short with an ellipsis when it doesn't fit.
    fn line(&self, s: &str, f: Font, r: D2D_RECT_F, c: Rgb, a: Align) {
        if let Some(p) = self.p {
            p.text_line(s, f, r, c, a);
        }
    }
    fn dot(&self, x: f32, y: f32, r: f32, c: Rgb, a: f32) {
        if let Some(p) = self.p {
            p.circle(x, y, r, c, a);
        }
    }
    /// Highlighted: under the pointer, or held down with the pointer still over it.
    fn hot(&self, a: Act) -> bool {
        self.hover == Some(a) && self.pressed.is_none_or(|p| p == a)
    }
    /// How far into its hover highlight a control is, 0 to 1: fades in and out quickly.
    fn hover_t(&mut self, a: Act) -> f32 {
        let target = if self.hot(a) { 1.0 } else { 0.0 };
        self.motion.fade_for(K_HOVER | a.child_id() as u32, target, self.now, HOVER_S)
    }
    fn control(
        &mut self,
        area: D2D_RECT_F,
        action: Act,
        name: impl FnOnce() -> String,
        kind: ControlKind,
        enabled: bool,
        value: Option<&str>,
    ) {
        if self.p.is_none() {
            self.controls.push(Control { area, action, name: name(), value: value.map(str::to_owned), kind, enabled });
        }
    }
    fn measure(&self, s: &str, f: Font, w: f32) -> (f32, f32) {
        self.g.measure(s, f, w)
    }
    /// How far to move a line in font `f` so it sits on the baseline of a line in font `on`, when
    /// both are centred in boxes of the same height.
    fn baseline_shift(&self, f: Font, on: Font) -> f32 {
        let (lh, bl) = self.g.line_box(f);
        let (lh_on, bl_on) = self.g.line_box(on);
        (lh - lh_on) / 2.0 + bl_on - bl
    }
    fn anim(&mut self, key: u32, target: f32) -> f32 {
        self.motion.value(key, target, self.now)
    }

    /// Wrapped text at `y`; returns its height.
    fn para(&self, s: &str, f: Font, x: f32, y: f32, w: f32, c: Rgb) -> f32 {
        let h = self.measure(s, f, w).1;
        self.text(s, f, rect(x, y, w, h + 2.0), c, Align::Left, false);
        h
    }

    /// A small square icon button; `draw` paints the glyph centred at the given point in `ink`
    /// (`rest` when not hovered).
    fn icon_button(
        &mut self,
        r: D2D_RECT_F,
        act: Act,
        name: String,
        on_hover: Rgb,
        rest: Rgb,
        draw: impl FnOnce(&Self, f32, f32, Rgb),
    ) {
        let t = *self.t;
        let k = self.hover_t(act);
        if k > 0.0 {
            self.fill(r, 7.0, on_hover, k);
        }
        let (cx, cy) = center(r);
        draw(self, cx, cy, rest.mix(t.text, k));
        self.control(r, act, || name, ControlKind::Button, true, None);
    }

    /// Width of a footer button with this label (and an icon before it, if any).
    fn button_width(&self, label: &str, kind: Btn, icon: bool) -> f32 {
        let w = self.measure(label, Font::Label, 300.0).0 + if icon { 40.0 } else { 26.0 };
        match kind {
            Btn::Primary => w.max(64.0),
            Btn::Quiet | Btn::Danger(_) => w,
        }
    }

    /// Buttons at the right of a footer strip whose top is `band`, in order from left to right
    /// (the order Tab takes too).
    fn buttons(&mut self, band: f32, items: &[(&str, &str, Act, Btn)]) {
        let gap = 6.0;
        let widths: Vec<f32> = items.iter().map(|i| self.button_width(i.0, i.3, false)).collect();
        let mut x = FOOT_RIGHT - widths.iter().sum::<f32>() - gap * (items.len() as f32 - 1.0);
        for (label, name, act, kind) in items {
            x = self.button(x, band, label, name.to_string(), *act, *kind, None) + gap;
        }
    }

    /// A button in a footer strip whose top is `band`, starting at `left`; returns its right edge.
    /// The accent stays for what is on, selected or focused. `name` is what a screen reader hears.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        left: f32,
        band: f32,
        label: &str,
        name: String,
        act: Act,
        kind: Btn,
        icon: Option<fn(&Self, f32, f32, Rgb)>,
    ) -> f32 {
        let t = *self.t;
        let w = self.button_width(label, kind, icon.is_some());
        let r = rect(left, band + FOOT_BTN_Y, w, FOOT_BTN_H);
        let k = self.hover_t(act);
        let ink = match kind {
            Btn::Primary => {
                self.shadow(r, 7.0);
                self.fill(r, 7.0, t.raised.mix(t.off, 0.4 * k), 1.0);
                t.text
            }
            Btn::Quiet => {
                self.fill(r, 7.0, t.raised, k);
                t.muted.mix(t.text, k)
            }
            Btn::Danger(armed) => {
                let red = if armed { 1.0 } else { k };
                self.fill(r, 7.0, t.bad, 0.12 * red);
                t.muted.mix(t.bad, red)
            }
        };
        let mut x = r.left + 13.0;
        if let Some(draw) = icon {
            draw(self, r.left + 16.0, r.top + FOOT_BTN_H / 2.0, ink);
            x = r.left + 28.0;
        }
        let align = if icon.is_some() { Align::Left } else { Align::Center };
        let text = if icon.is_some() { rect(x, r.top, r.right - x, FOOT_BTN_H) } else { r };
        self.line(label, Font::Label, text, ink, align);
        self.control(r, act, || name, ControlKind::Button, true, None);
        r.right
    }

    /// A settings row that is on or off: its label on the left, a check box on the right. Returns
    /// its height.
    fn check_row(&mut self, y: f32, key: u32, label: &str, on: bool, act: Act) -> f32 {
        let t = *self.t;
        let h = 38.0;
        let row = rect(LIST_X, y, LIST_W, h);
        let k = self.hover_t(act);
        if k > 0.0 {
            self.fill(row, 8.0, t.hover, k);
        }
        self.line(label, Font::Body, rect(EDGE, y, WIDTH - 2.0 * EDGE - 48.0, h), t.text, Align::Left);
        self.check_box(WIDTH - EDGE - 7.5, y + h / 2.0, key, on, k);
        self.control(row, act, || label.into(), ControlKind::Toggle(on), true, None);
        h
    }

    /// A 15 px check box centred on (cx, cy): green with a tick when on, an outline when off,
    /// fading between the two. `k` is how far the row is hovered.
    fn check_box(&mut self, cx: f32, cy: f32, key: u32, on: bool, k: f32) {
        let t = *self.t;
        let filled = self.motion.fade_for(key, if on { 1.0 } else { 0.0 }, self.now, MOTION_S);
        let b = rect(cx - 7.5, cy - 7.5, 15.0, 15.0);
        if filled < 1.0 {
            self.stroke(rect(b.left + 0.75, b.top + 0.75, 13.5, 13.5), 3.5, t.muted.mix(t.text, k), 1.0 - filled, 1.5);
        }
        if filled > 0.0 {
            self.fill(b, 4.0, t.live, filled);
            // The panel's own background makes the tick: dark on the bright green of the dark
            // theme, white on the deeper green of the light one.
            if filled > 0.5 {
                self.lines(&[(cx - 3.6, cy + 0.2), (cx - 1.1, cy + 2.8), (cx + 3.8, cy - 2.6)], t.bg, 1.8);
            }
        }
    }

    /// A thin rule between groups of rows; returns the space it takes.
    fn divider(&self, y: f32) -> f32 {
        if let Some(p) = self.p {
            p.line(EDGE, y + 6.5, WIDTH - EDGE, y + 6.5, self.t.line, 1.0);
        }
        14.0
    }

    /// A quiet section heading in the list ("Accounts", "Actions"); returns the space it takes.
    fn section(&self, s: &str, y: f32) -> f32 {
        self.text(s, Font::Tiny, rect(EDGE, y, WIDTH - 2.0 * EDGE, 20.0), self.t.faint, Align::Left, true);
        22.0
    }

    /// A strip along the foot of a view, a shade darker than the panel, with a hairline above.
    fn footer_band(&self, y: f32) -> f32 {
        let h = FOOT_H;
        self.fill(rect(0.0, y, WIDTH, h), 0.0, self.t.footer, 1.0);
        if let Some(p) = self.p {
            p.line(0.0, y + 0.5, WIDTH, y + 0.5, self.t.line, 1.0);
        }
        h
    }

    /// One saved account: a dot (lit for the one last signed in to), the nickname, its Riot
    /// username, and an edit button. Returns its height.
    fn account(&mut self, y: f32, i: usize, a: &Account, ui: &Ui) -> f32 {
        let name = a.nickname.as_str();
        let t = *self.t;
        let h = 38.0;
        let row = rect(LIST_X, y, LIST_W, h);
        let busy = ui.busy.is_some();
        let signing_in = ui.busy.as_deref() == Some(name);
        let last = ui.last.as_deref() == Some(name);
        let on_row = self.hover_t(Act::Switch(i));
        let on_edit = self.hover_t(Act::Edit(i));
        let k = if busy { 0.0 } else { on_row.max(on_edit) };
        if k > 0.0 {
            self.fill(row, 8.0, t.hover, k);
        }
        self.dot(LIST_X + 12.0, y + h / 2.0, 4.0, if last { t.live } else { t.off }, 1.0);

        let grip = rect(LIST_X + LIST_W - 24.0, y + 5.0, 20.0, 28.0);
        let edit = rect(grip.left - 30.0, y + 5.0, 28.0, 28.0);
        let status = if signing_in {
            "Signing in\u{2026}"
        } else if last {
            "Last used"
        } else {
            ""
        };
        // Only "Signing in…" is written out; "Last used" is the lit dot (and its spoken value).
        let shown = if signing_in { status } else { "" };
        let sw = if shown.is_empty() { 0.0 } else { self.measure(shown, Font::Small, 200.0).0 + 2.0 };
        // The smaller text shares the nickname's baseline rather than being centred on its own.
        let sy = y + self.baseline_shift(Font::Small, Font::BodyMedium);
        if sw > 0.0 {
            self.text(shown, Font::Small, rect(edit.left - 6.0 - sw, sy, sw, h), t.accent_text, Align::Right, true);
        }
        let nx = LIST_X + 26.0;
        let room = edit.left - 8.0 - if sw > 0.0 { sw + 10.0 } else { 0.0 } - nx;
        let user = if ui.show_usernames { a.username.as_str() } else { "" };
        // The nickname keeps most of the room; the username takes what is left, if enough.
        let nw =
            (self.measure(name, Font::BodyMedium, 1000.0).0 + 2.0).min(if user.is_empty() { room } else { room * 0.7 });
        self.line(
            name,
            Font::BodyMedium,
            rect(nx, y, nw, h),
            if busy && !signing_in { t.faint } else { t.text },
            Align::Left,
        );
        let ux = nx + nw + 8.0;
        if !user.is_empty() && nx + room - ux > 24.0 {
            self.line(user, Font::Small, rect(ux, sy, nx + room - ux, h), t.faint, Align::Left);
        }

        self.control(
            row,
            Act::Switch(i),
            || format!("Sign in to {name}"),
            ControlKind::Button,
            !busy,
            (!status.is_empty()).then_some(status),
        );
        let rest = t.faint.mix(t.muted, on_row);
        self.icon_button(edit, Act::Edit(i), format!("Edit {name}"), t.raised, rest, |c, x, y, ink| {
            c.pencil(x, y, ink)
        });
        // The handle: two columns of three dots. Held, it carries the row; it never signs in.
        let on_grip = self.hover_t(Act::Grip(i));
        let held = self.pressed == Some(Act::Grip(i));
        let ink = if held { t.text } else { rest.mix(t.text, on_grip) };
        let (gx, gy) = center(grip);
        for (dx, dy) in [(-2.5, -5.0), (2.5, -5.0), (-2.5, 0.0), (2.5, 0.0), (-2.5, 5.0), (2.5, 5.0)] {
            self.dot(gx + dx, gy + dy, 1.4, ink, 1.0);
        }
        self.control(grip, Act::Grip(i), || format!("Move {name}"), ControlKind::Button, !busy, None);
        h
    }

    /// An action in the list ("Add account", "Settings"): an icon and a label. Returns its height.
    fn action(&mut self, y: f32, label: &str, act: Act, icon: impl FnOnce(&Self, f32, f32, Rgb)) -> f32 {
        self.action_named(y, label, label, act, icon)
    }

    /// An action whose spoken name differs from its label.
    fn action_named(
        &mut self,
        y: f32,
        label: &str,
        name: &str,
        act: Act,
        icon: impl FnOnce(&Self, f32, f32, Rgb),
    ) -> f32 {
        let t = *self.t;
        let h = 34.0;
        let row = rect(LIST_X, y, LIST_W, h);
        let k = self.hover_t(act);
        if k > 0.0 {
            self.fill(row, 8.0, t.hover, k);
        }
        icon(self, LIST_X + 16.0, y + h / 2.0, t.muted.mix(t.text, k));
        self.line(label, Font::Body, rect(LIST_X + 34.0, y, LIST_W - 42.0, h), t.text, Align::Left);
        self.control(row, act, || name.into(), ControlKind::Button, true, None);
        h
    }

    /// An action that is on or off, in the list beside the others: a box in the icon's place,
    /// green with a tick when on and empty when off. Returns its height.
    fn check_action(&mut self, y: f32, key: u32, label: &str, on: bool, act: Act) -> f32 {
        let t = *self.t;
        let h = 34.0;
        let row = rect(LIST_X, y, LIST_W, h);
        let k = self.hover_t(act);
        if k > 0.0 {
            self.fill(row, 8.0, t.hover, k);
        }
        self.check_box(LIST_X + 16.0, y + h / 2.0, key, on, k);
        self.line(label, Font::Body, rect(LIST_X + 34.0, y, LIST_W - 42.0, h), t.text, Align::Left);
        self.control(row, act, || label.into(), ControlKind::Toggle(on), true, None);
        h
    }

    /// A settings row that opens something: its name on the left, what clicking does on the right.
    /// Returns its height.
    fn open_row(&mut self, y: f32, title: &str, verb: &str, name: &str, value: &str, act: Act) -> f32 {
        let t = *self.t;
        let h = 38.0;
        let row = rect(LIST_X, y, LIST_W, h);
        let k = self.hover_t(act);
        if k > 0.0 {
            self.fill(row, 8.0, t.hover, k);
        }
        self.line(title, Font::Body, rect(EDGE, y, WIDTH - 2.0 * EDGE - 110.0, h), t.text, Align::Left);
        let vy = y + self.baseline_shift(Font::Label, Font::Body);
        self.line(verb, Font::Label, rect(WIDTH - EDGE - 110.0, vy, 110.0, h), t.muted.mix(t.text, k), Align::Right);
        self.control(row, act, || name.into(), ControlKind::Button, true, Some(value));
        h
    }

    /// The strip along the foot: "Open:" and the games to pick from. The highlight slides to
    /// the chosen one. Returns its height.
    fn footer(&mut self, y: f32, ui: &Ui) -> f32 {
        let t = *self.t;
        let h = self.footer_band(y);
        self.text("Open:", Font::Small, rect(EDGE, y, 120.0, h), t.muted, Align::Left, true);
        let mut items = vec![("None", "Launch after sign-in: None".to_string(), Act::Launch(0), ui.launch.is_none())];
        for (i, (short, full, id)) in LAUNCH_TARGETS.iter().enumerate() {
            let on = ui.launch.as_deref() == Some(*id);
            items.push((short, format!("Launch after sign-in: {full}"), Act::Launch(i + 1), on));
        }
        self.pills(y + FOOT_BTN_Y, K_LAUNCH, &items);
        h
    }

    /// A row of short choices ending at the right edge, `top` their top. The raised highlight
    /// glides to the chosen one. Each item is its label, its spoken name, its action and whether
    /// it is chosen.
    fn pills(&mut self, top: f32, key: u32, items: &[(&str, String, Act, bool)]) {
        let t = *self.t;
        let widths: Vec<f32> = items.iter().map(|i| self.measure(i.0, Font::Label, 200.0).0 + 18.0).collect();
        let gap = 2.0;
        let mut x = FOOT_RIGHT - widths.iter().sum::<f32>() - gap * (items.len() - 1) as f32;
        let cells: Vec<D2D_RECT_F> = widths
            .iter()
            .map(|w| {
                let r = rect(x, top, *w, FOOT_BTN_H);
                x += w + gap;
                r
            })
            .collect();
        if let Some(sel) = items.iter().position(|i| i.3) {
            // Between two cells while it moves: position and width both glide.
            let at = self.anim(key, sel as f32).clamp(0.0, (cells.len() - 1) as f32);
            let (a, b) = (at.floor() as usize, (at.ceil() as usize).min(cells.len() - 1));
            let f = at - a as f32;
            let left = cells[a].left + (cells[b].left - cells[a].left) * f;
            let right = cells[a].right + (cells[b].right - cells[a].right) * f;
            let pill = rect(left, top, right - left, FOOT_BTN_H);
            self.shadow(pill, 7.0);
            self.fill(pill, 7.0, t.raised, 1.0);
        }
        for (i, (short, name, act, on)) in items.iter().enumerate() {
            let k = self.hover_t(*act);
            let ink = if *on { t.text } else { t.muted.mix(t.text, k) };
            self.line(short, Font::Label, cells[i], ink, Align::Center);
            self.control(cells[i], *act, || name.clone(), ControlKind::Choice(*on), true, None);
        }
    }

    /// The Settings foot: the version (which checks for an update when clicked, in the installed
    /// copy) and Quit. Returns its height.
    fn settings_footer(&mut self, y: f32, updates: &Updates) -> f32 {
        let t = *self.t;
        let h = self.footer_band(y);
        let version = env!("CARGO_PKG_VERSION");
        let label = match updates {
            Updates::Checking => "Checking\u{2026}".to_string(),
            Updates::UpToDate => "Up to date".to_string(),
            _ => format!("Version {version}"),
        };
        let w = self.button_width("Quit", Btn::Quiet, true);
        let quit = FOOT_RIGHT - w;
        let end = quit;
        match updates {
            Updates::Idle | Updates::UpToDate => {
                let spoken = if matches!(updates, Updates::UpToDate) {
                    format!("Version {version}, up to date. Check for updates")
                } else {
                    format!("Version {version}. Check for updates")
                };
                let right = self.button(LIST_X, y, &label, spoken, Act::CheckUpdates, Btn::Quiet, None);
                debug_assert!(right <= end);
            }
            _ => {
                // Where the version button's label sits, so the text doesn't jump.
                let x = LIST_X + 13.0;
                self.line(&label, Font::Label, rect(x, y, end - x - 6.0, h), t.muted, Align::Left);
            }
        }
        self.button(quit, y, "Quit", "Quit AccountSwitcher".into(), Act::Quit, Btn::Quiet, Some(Self::power));
        h
    }

    /// A power symbol: an open ring with a stroke through the gap.
    fn power(&self, cx: f32, cy: f32, ink: Rgb) {
        let r = 5.0;
        let pts: Vec<(f32, f32)> = (0..=20)
            .map(|n| {
                // Clockwise from 1 o'clock round to 11 o'clock, leaving the top open.
                let a = (35.0 + n as f32 * 290.0 / 20.0).to_radians();
                (cx + r * a.sin(), cy - r * a.cos())
            })
            .collect();
        self.lines(&pts, ink, 1.4);
        self.lines(&[(cx, cy - 6.5), (cx, cy - 1.0)], ink, 1.4);
    }

    /// A bin: lid, handle and a tapered body with two ribs.
    fn bin(&self, cx: f32, cy: f32, ink: Rgb) {
        let p = |a: f32, b: f32| (cx + a, cy + b);
        self.lines(&[p(-5.5, -3.5), p(5.5, -3.5)], ink, 1.4);
        self.lines(&[p(-2.0, -3.5), p(-2.0, -5.5), p(2.0, -5.5), p(2.0, -3.5)], ink, 1.4);
        self.lines(&[p(-4.0, -3.5), p(-3.3, 5.5), p(3.3, 5.5), p(4.0, -3.5)], ink, 1.4);
        self.lines(&[p(-1.2, -1.0), p(-1.2, 3.0)], ink, 1.2);
        self.lines(&[p(1.2, -1.0), p(1.2, 3.0)], ink, 1.2);
    }

    fn pencil(&self, cx: f32, cy: f32, ink: Rgb) {
        let (x, y) = (cx - 8.0, cy - 8.0);
        let p = |a: f32, b: f32| (x + a, y + b);
        self.lines(&[p(3.5, 12.5), p(3.5, 10.0), p(10.5, 3.0), p(13.0, 5.5), p(6.0, 12.5), p(3.5, 12.5)], ink, 1.4);
        self.lines(&[p(8.75, 4.75), p(11.25, 7.25)], ink, 1.4);
    }

    /// A small gear: a ring with eight short spokes.
    fn gear(&self, cx: f32, cy: f32, ink: Rgb) {
        if let Some(p) = self.p {
            p.stroke(rect(cx - 2.6, cy - 2.6, 5.2, 5.2), 2.6, ink, 1.0, 1.4);
        }
        for n in 0..8 {
            let a = n as f32 * std::f32::consts::FRAC_PI_4;
            let (dx, dy) = (a.cos(), a.sin());
            self.lines(&[(cx + dx * 4.6, cy + dy * 4.6), (cx + dx * 6.6, cy + dy * 6.6)], ink, 1.4);
        }
    }

    /// The accent swatches at the right of a row whose top is `y`: one circle per colour, the
    /// chosen one ringed. Windows' own accent comes first, set apart by a short rule so it doesn't
    /// read as a second blue.
    fn swatches(&mut self, y: f32, ui: &Ui) {
        let t = *self.t;
        let (w, gap, apart) = (26.0, 2.0, 9.0);
        let n = ACCENTS.len() as f32;
        // The last circle's edge lines up with the switches and pills below and above it.
        let x0 = FOOT_RIGHT - 7.0 - w / 2.0 - (n - 1.0) * (w + gap) - apart;
        let top = y + 5.0;
        if let Some(p) = self.p {
            let x = x0 + w + (gap + apart) / 2.0;
            p.line(x, top + 8.0, x, top + FOOT_BTN_H - 8.0, t.line, 1.0);
        }
        for (i, (name, rgb)) in ACCENTS.iter().enumerate() {
            let r = rect(x0 + i as f32 * (w + gap) + if i > 0 { apart } else { 0.0 }, top, w, FOOT_BTN_H);
            let (cx, cy) = center(r);
            let colour = rgb.map(Rgb).unwrap_or(ui.system_accent);
            let selected = ui.accent == i;
            // The ring moves to the chosen colour: the old one fades out as the new one fades in.
            let chosen = self.motion.fade_for(
                Anim::Accent as u32 | i as u32,
                if selected { 1.0 } else { 0.0 },
                self.now,
                MOTION_S,
            );
            let hover = self.hover_t(Act::Accent(i)) * (1.0 - chosen);
            if let Some(p) = self.p {
                let ring = rect(cx - 11.0, cy - 11.0, 22.0, 22.0);
                if chosen > 0.0 {
                    p.stroke(ring, 11.0, t.text, chosen, 1.5);
                }
                // Hover is a fainter, thinner ring, so it never reads as a second choice.
                if hover > 0.0 {
                    p.stroke(ring, 11.0, t.faint, 0.6 * hover, 1.0);
                }
            }
            self.dot(cx, cy, 7.0, colour, 1.0);
            let label = if rgb.is_none() { "System accent".to_string() } else { name.to_string() };
            self.control(r, Act::Accent(i), || format!("Accent: {label}"), ControlKind::Choice(selected), true, None);
        }
    }

    fn plus(&self, cx: f32, cy: f32, ink: Rgb) {
        self.lines(&[(cx - 5.5, cy), (cx + 5.5, cy)], ink, 1.6);
        self.lines(&[(cx, cy - 5.5), (cx, cy + 5.5)], ink, 1.6);
    }

    /// The top of a page: a list row like the main view's actions, a back arrow then the page's
    /// name, that goes back when clicked. Returns where the page's content starts.
    fn back_row(&mut self, title: &str) -> f32 {
        let y = 6.0;
        let h = self.action_named(y, title, &format!("Back from {title}"), Act::Back, |c, x, y, ink| {
            c.lines(&[(x + 2.0, y - 4.5), (x - 2.5, y), (x + 2.0, y + 4.5)], ink, 1.6);
        });
        // The same gap as between the main view's groups.
        y + h + 8.0
    }

    /// A settings row with a label on the left and its own controls on the right (drawn by the
    /// caller). Returns its height.
    fn labelled(&self, y: f32, label: &str) -> f32 {
        let h = 38.0;
        self.line(label, Font::Body, rect(EDGE, y, 120.0, h), self.t.text, Align::Left);
        h
    }

    /// An error at the end of a view, in red. Returns its height.
    fn error(&self, y: f32, error: &Option<String>) -> f32 {
        match error {
            Some(m) => 2.0 + self.para(m, Font::Small, EDGE, y + 2.0, WIDTH - 2.0 * EDGE, self.t.bad) + 4.0,
            None => 0.0,
        }
    }
}

fn main_view(c: &mut Cv, ui: &Ui) -> f32 {
    let t = *c.t;
    c.section("Accounts", 8.0);
    // Each row glides to its place: rows make room under one being dragged, and settle after.
    let (from, target) = (ui.drag.map(|d| d.from), ui.drag_target());
    for (i, a) in ui.accounts.iter().enumerate() {
        if Some(i) == from {
            continue;
        }
        let slot = match (from, target) {
            (Some(f), Some(to)) if f < i && i <= to => i - 1,
            (Some(f), Some(to)) if to <= i && i < f => i + 1,
            _ => i,
        };
        let y = c.anim(row_key(&a.nickname), ROWS_TOP + slot as f32 * ROW_PITCH);
        c.account(y, i, a, ui);
    }
    // The dragged row rides above the others, under the pointer.
    if let (Some(f), Some(top)) = (from, ui.drag_top()) {
        let row = rect(LIST_X, top, LIST_W, 38.0);
        c.shadow(row, 8.0);
        c.fill(row, 8.0, t.raised, 1.0);
        c.account(top, f, &ui.accounts[f], ui);
    }
    let mut y = ROWS_TOP + ui.accounts.len() as f32 * ROW_PITCH;
    y += 8.0;
    y += c.section("Actions", y);
    y += c.action(y, "Add account", Act::Add, |c, x, y, ink| c.plus(x, y, ink)) + 2.0;
    y += c.check_action(y, K_DECEIVE, "Deceive", ui.deceive, Act::Deceive) + 2.0;
    y += c.action(y, "Settings", Act::Settings, |c, x, y, ink| c.gear(x, y, ink));
    y += 6.0;
    if ui.deceive_checking {
        y += 2.0 + c.para(DECEIVE_CHECKING, Font::Small, EDGE, y + 2.0, WIDTH - 2.0 * EDGE, t.muted) + 4.0;
    }
    y += c.error(y, &ui.error);
    y + c.footer(y, ui)
}

fn settings_view(c: &mut Cv, ui: &Ui) -> f32 {
    // The same list as the main view: rows of 13 px text and 12 px pills, in groups set apart by
    // thin rules.
    let mut y = c.back_row("Settings") - 8.0;
    y += c.divider(y);
    let items: Vec<(&str, String, Act, bool)> = APPEARANCES
        .iter()
        .enumerate()
        .map(|(i, n)| (*n, format!("Theme: {n}"), Act::Appearance(i), ui.appearance == i))
        .collect();
    let h = c.labelled(y, "Theme");
    c.pills(y + (h - FOOT_BTN_H) / 2.0, K_APPEARANCE, &items);
    y += h + 2.0;
    let h = c.labelled(y, "Accent");
    c.swatches(y, ui);
    y += h;
    y += c.divider(y);
    y += c.check_row(y, K_USERNAMES, "Usernames", ui.show_usernames, Act::Usernames) + 2.0;
    y += c.check_row(y, K_ASK, "Ask to close games", ui.ask, Act::Ask) + 2.0;
    y += c.check_row(y, K_STARTUP, "Startup", ui.startup, Act::Startup) + 2.0;
    let chosen = ui.deceive_path.is_some();
    let (verb, value) = if chosen { ("Change\u{2026}", "Chosen") } else { ("Choose\u{2026}", "Not chosen") };
    y += c.open_row(y, "Deceive", verb, "Choose Deceive", value, Act::ChooseDeceive);
    y += 6.0;
    if ui.deceive_checking {
        y += 2.0 + c.para(DECEIVE_CHECKING, Font::Small, EDGE, y + 2.0, WIDTH - 2.0 * EDGE, c.t.muted) + 4.0;
    }
    y += c.error(y, &ui.error);
    y + c.settings_footer(y, &ui.updates)
}

fn confirm_view(c: &mut Cv, nickname: &str, games: &str, count: usize) -> f32 {
    let t = *c.t;
    let (title, text) = confirm_text(nickname, games, count);
    let mut y = 16.0;
    y += c.para(&title, Font::BodyMedium, EDGE, y, WIDTH - 2.0 * EDGE, t.text) + 4.0;
    y += c.para(&text, Font::Body, EDGE, y, WIDTH - 2.0 * EDGE, t.muted) + 16.0;
    c.footer_band(y);
    c.buttons(
        y,
        &[
            ("Cancel", "Cancel", Act::Cancel, Btn::Quiet),
            ("Close and sign in", "Close and sign in", Act::Confirm, Btn::Primary),
        ],
    );
    y + FOOT_H
}

fn form_view(c: &mut Cv, ui: &Ui, f: &Form) -> f32 {
    let t = *c.t;
    let mut y = c.back_row(if f.editing.is_some() { "Edit account" } else { "Add account" });
    for i in 0..FIELD_NAMES.len() {
        let label = field_name(i, f.editing.is_some());
        y += c.section(label, y);
        let r = rect(EDGE, y, WIDTH - 2.0 * EDGE, FIELD_H);
        c.fill(r, 9.0, t.track, 1.0);
        // A soft ring outside a crisp edge, like the focus ring on a web input. On Tab it fades
        // out of one box as it fades into the next.
        let ring = c.motion.fade_for(
            K_FOCUS + i as u32,
            if ui.focused_field() == Some(i) { 1.0 } else { 0.0 },
            c.now,
            HOVER_S,
        );
        if let (Some(p), true) = (c.p, ring > 0.0) {
            p.stroke(
                rect(r.left - 3.0, r.top - 3.0, r.right - r.left + 6.0, r.bottom - r.top + 6.0),
                12.0,
                t.accent,
                0.28 * ring,
                3.0,
            );
            p.stroke(r, 9.0, t.accent_text, ring, 1.0);
        }
        // The native boxes appear once the form has slid in; until then their text is drawn here,
        // up to the frame they replace it, so the text never blinks out or shifts.
        if !c.fields_shown && i < 2 {
            // Where the native box draws it: the box sits 12 in with no margins, and GDI places the
            // glyphs about a pixel left of DirectWrite (matched on screen captures).
            let text = rect(r.left + 11.0, r.top, r.right - r.left - 23.0, FIELD_H);
            c.line(&ui.field_text[i], Font::Body, text, t.text, Align::Left);
        }
        c.control(r, Act::Field(i), || label.to_string(), ControlKind::Field, true, None);
        y += FIELD_H + 10.0;
    }
    if let Some(e) = &f.error {
        y += c.para(e, Font::Small, EDGE, y - 4.0, WIDTH - 2.0 * EDGE, t.bad) + 8.0;
    }
    y += 2.0;
    c.footer_band(y);
    // Remove sits apart on the left; it asks for a second click before it does anything.
    if let Some(name) = &f.editing {
        let (label, spoken) = if f.remove_armed {
            ("Click again to remove".to_string(), format!("Click again to remove \u{201C}{name}\u{201D}"))
        } else {
            ("Remove".to_string(), format!("Remove \u{201C}{name}\u{201D}"))
        };
        c.button(LIST_X, y, &label, spoken, Act::Remove, Btn::Danger(f.remove_armed), Some(Cv::bin));
    }
    c.buttons(y, &[("Cancel", "Cancel", Act::Cancel, Btn::Quiet), ("Save", "Save", Act::Save, Btn::Primary)]);
    y + FOOT_H
}
