//! The flyout's content: layout, drawing and hit areas for the account list, settings, the
//! "close the game?" question and the add/edit form.

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use accountswitcher::rank::{Badge, Ladder, Rank};
use accountswitcher::riot::LAUNCH_TARGETS;

use crate::gfx::{rect, Align, Font, Gfx, Paint, Rgb, Theme};

pub const WIDTH: f32 = 300.0;
/// Height of a text box in the add/edit form.
pub const FIELD_H: f32 = 36.0;
/// The list's rows run nearly edge to edge.
const LIST_X: f32 = 6.0;
const LIST_W: f32 = WIDTH - 2.0 * LIST_X;
/// Where labels start (and right-hand controls end) in the rows.
const EDGE: f32 = 14.0;
/// The centre of the rows' leading column (the dot, the plus, a check box, a mark), and where
/// their text starts after it.
const LEAD_X: f32 = 22.0;
const TEXT_X: f32 = 40.0;
/// The strip along the foot of every view, and its buttons' top and height.
pub const FOOT_H: f32 = 48.0;
const FOOT_BTN_Y: f32 = 8.0;
const FOOT_BTN_H: f32 = 32.0;
/// A rank's icon in an account row.
const RANK_ICON: f32 = 18.0;
/// A row of Settings.
const SET_ROW_H: f32 = 40.0;
/// An item of a menu.
const MENU_ITEM_H: f32 = 32.0;
/// A game tag in the form.
const TAG_H: f32 = 30.0;
/// The line that stands in for the list when no account is tagged for the chosen game.
const EMPTY_H: f32 = 36.0;

/// How a footer button looks.
#[derive(Clone, Copy, PartialEq)]
enum Btn {
    /// Full-strength text, a wash under the pointer: the one thing the view is for.
    Main,
    /// Full-strength text turning red under the pointer: it closes the player's game.
    Danger,
    /// Softer text, a wash under the pointer.
    Quiet,
    /// Like Quiet, but red under the pointer, and red throughout once armed (true).
    Remove(bool),
    /// Greyed out and inert.
    Off,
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
    /// The form's tag for the game at this index of `riot::LAUNCH_TARGETS`: on or off.
    Tag(usize),
    /// The version in Settings' footer: checks for an update now (and installs it).
    CheckUpdates,
    /// Opens or closes the menu of what to open after sign-in.
    LaunchMenu,
    /// Opens or closes the theme menu (Settings).
    ThemeMenu,
    /// Stops the switch that is running (on the row signing in).
    Stop,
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
            Act::Tag(i) => 400 + i as i32,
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
            Act::LaunchMenu => 15,
            Act::ThemeMenu => 16,
            Act::Stop => 17,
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

/// A menu open over the panel. Only its items (and the button that opened it) take the pointer
/// and the keyboard until it closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Launch,
    Theme,
}

impl Menu {
    /// The button that opens and closes it.
    pub fn opener(self) -> Act {
        match self {
            Menu::Launch => Act::LaunchMenu,
            Menu::Theme => Act::ThemeMenu,
        }
    }

    /// `a` is one of its items.
    pub fn has_item(self, a: Act) -> bool {
        matches!((self, a), (Menu::Launch, Act::Launch(_)) | (Menu::Theme, Act::Appearance(_)))
    }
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
    /// The games the account is tagged for (short labels of `riot::LAUNCH_TARGETS`).
    pub tags: Vec<String>,
}

/// The form's text boxes. Editing, the third is a new password (left empty, the saved one stays).
pub const FIELD_NAMES: [&str; 3] = ["Nickname", "Riot username", "Password"];
/// The password's place in `FIELD_NAMES`.
const PASSWORD_FIELD: usize = 2;
/// What the empty password box shows while editing: a password is saved and stays unless replaced.
const SAVED_PASSWORD: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

/// A text box's label (and spoken name) in the form.
pub fn field_name(i: usize, editing: bool) -> &'static str {
    if i == PASSWORD_FIELD && editing {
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
    /// Its player id is known, so its rank can be read.
    pub known: bool,
    /// Its VALORANT rank when last read.
    pub rank: Option<Rank>,
    /// Its League of Legends (Solo/Duo) rank when last read.
    pub solo: Option<Ladder>,
    /// Its TFT rank when last read.
    pub tft: Option<Ladder>,
    /// The games it is tagged for; none shows it whatever game is chosen.
    pub tags: Vec<String>,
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
    /// An update is in place; the app restarts into it once no switch, rank read or Deceive
    /// choice is running.
    Ready,
}

/// The panel's colour scheme: follow Windows, or always light or dark.
pub const APPEARANCES: [&str; 3] = ["System", "Light", "Dark"];

/// Accent choices: Windows' own accent, or a fixed colour.
pub const ACCENTS: [(&str, Option<u32>); 6] = [
    ("System", None),
    // Not blue: Windows' own accent, the first choice, usually is.
    ("Teal", Some(0x14B8A6)),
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
/// A menu opening: a short fade and a small rise from the control it opens from. Closing is
/// instant (the launch menu can make the panel taller, and that room goes with it).
const MENU_S: f64 = 0.12;
const MENU_RISE: f32 = 4.0;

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
    /// A button that opens a menu; true while it is open.
    Menu(bool),
}

#[derive(Clone)]
pub struct Control {
    pub area: D2D_RECT_F,
    /// Its corners' radius, for the focus ring.
    pub radius: f32,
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
    /// That copy's version ("1.18.0"), when its version information gives one.
    pub deceive_version: Option<String>,
    /// A chosen Deceive is being checked with GitHub.
    pub deceive_checking: bool,
    /// Windows' Open dialog for choosing Deceive is up (the panel can be opened meanwhile).
    pub deceive_choosing: bool,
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
    /// The menu open over the panel.
    pub menu: Option<Menu>,
    /// The control the mouse button went down on; it acts only if released over it too.
    pub pressed: Option<Act>,
    pub motion: Motion,
    /// The kind of view last laid out: a different one slides in from the side it lies on.
    pub shown_page: Page,
    /// The menu last laid out: a newly opened one fades in.
    shown_menu: Option<Menu>,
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
    /// The tag of the game chosen to open after sign-in, which narrows the list to accounts
    /// tagged for it; None (the Riot Client alone) lists every account.
    pub fn filter_tag(&self) -> Option<&'static str> {
        LAUNCH_TARGETS.iter().find(|g| self.launch.as_deref() == Some(g.2)).map(|g| g.0)
    }

    /// The indexes of `accounts` the list shows, in order: those tagged for the chosen game and
    /// those with no tags, and always the account being signed in (its row holds Stop).
    pub fn shown(&self) -> Vec<usize> {
        let tag = self.filter_tag();
        let fits = |a: &Account| {
            tag.is_none_or(|t| a.tags.is_empty() || a.tags.iter().any(|x| x == t))
                || self.busy.as_deref() == Some(a.nickname.as_str())
        };
        self.accounts.iter().enumerate().filter(|(_, a)| fits(a)).map(|(i, _)| i).collect()
    }

    /// The rank account `a`'s row shows: the chosen game's; with the Riot Client alone, the game
    /// it is tagged for, or VALORANT's when it has no tag or several.
    pub fn badge(&self, a: &Account) -> Option<Badge> {
        let game = match (self.filter_tag(), a.tags.as_slice()) {
            (Some(t), _) => t,
            (None, [only]) => only.as_str(),
            _ => "VAL",
        };
        match game {
            "LOL" => a.solo.map(|r| r.badge()),
            "TFT" => a.tft.map(|r| r.badge()),
            _ => a.rank.map(|r| r.badge()),
        }
    }

    /// The account at index `i` of `accounts`, as the list's row number (None: not shown).
    pub fn slot_of(&self, i: usize) -> Option<usize> {
        self.shown().iter().position(|&s| s == i)
    }

    /// An account row's height: two lines when any shown row has a second (a username, RR or
    /// "Signing in…"), so every row has the same height.
    pub fn row_h(&self) -> f32 {
        let second = self.show_usernames
            || self.busy.is_some()
            || self.shown().iter().any(|&i| self.badge(&self.accounts[i]).is_some_and(|b| b.label.is_some()));
        if second {
            50.0
        } else {
            36.0
        }
    }

    /// The distance from one account row to the next.
    pub fn row_pitch(&self) -> f32 {
        self.row_h() + 2.0
    }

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
            deceive_version: None,
            deceive_checking: false,
            deceive_choosing: false,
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
            menu: None,
            pressed: None,
            motion: Motion::default(),
            shown_page: Page::Main,
            shown_menu: None,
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
        self.shown_menu = self.menu;
    }

    /// True while a new view is sliding in.
    pub fn page_moving(&self, now: i64) -> bool {
        self.motion.current(K_PAGE, now).is_some_and(|p| p < 1.0)
    }

    /// The control at (x, y). While a menu is open, only its items and its button count.
    pub fn hit(&self, x: f32, y: f32) -> Option<Act> {
        let y = y + self.scroll;
        self.controls
            .iter()
            .rev()
            .filter(|c| self.menu.is_none_or(|m| m.has_item(c.action) || m.opener() == c.action))
            .find(|c| c.enabled && x >= c.area.left && x < c.area.right && y >= c.area.top && y < c.area.bottom)
            .map(|c| c.action)
    }

    /// Where a control is, in panel coordinates before scrolling.
    pub fn area(&self, a: Act) -> Option<D2D_RECT_F> {
        self.controls.iter().find(|c| c.action == a).map(|c| c.area)
    }

    /// Moves focus to the next control (or the previous), round from the end to the start. While a
    /// menu is open it moves among the menu's items.
    pub fn move_focus(&mut self, backwards: bool) {
        self.keyboard = true;
        let menu = self.menu;
        let usable = |c: &&Control| c.enabled && menu.is_none_or(|m| m.has_item(c.action));
        let mut controls = self.controls.iter().filter(usable);
        self.focus = if backwards {
            let mut controls = controls.rev();
            match self.focus {
                Some(a) => controls.find(|c| c.action == a).and_then(|_| controls.next()),
                None => controls.next(),
            }
            .or_else(|| self.controls.iter().rev().find(usable))
        } else {
            match self.focus {
                Some(a) => controls.find(|c| c.action == a).and_then(|_| controls.next()),
                None => controls.next(),
            }
            .or_else(|| self.controls.iter().find(usable))
        }
        .map(|c| c.action);
        self.reveal_focus();
    }

    /// Where the dragged account would land: the index in `accounts` of the shown account whose
    /// place it takes.
    pub fn drag_target(&self) -> Option<usize> {
        let d = self.drag?;
        let shown = self.shown();
        let last = shown.len().checked_sub(1)?;
        let slot = ((d.y - d.grab - ROWS_TOP) / self.row_pitch()).round().max(0.0) as usize;
        Some(shown[slot.min(last)])
    }

    /// The top of the dragged row as drawn: under the pointer, kept within the list.
    pub fn drag_top(&self) -> Option<f32> {
        let d = self.drag?;
        let last = self.shown().len().checked_sub(1)? as f32;
        Some((d.y - d.grab).clamp(ROWS_TOP, ROWS_TOP + last * self.row_pitch()))
    }

    /// Lets the account at `index` glide from `from_top` to its own place (after a drop).
    pub fn land_row(&mut self, index: usize, from_top: f32, now: i64) {
        if let (Some(a), Some(slot)) = (self.accounts.get(index), self.slot_of(index)) {
            let key = row_key(&a.nickname);
            self.motion.start(key, from_top, ROWS_TOP + slot as f32 * self.row_pitch(), now, MOTION_S);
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
            View::Confirm { games, .. } => Some(confirm_text(games)),
            View::Main | View::Settings if self.deceive_checking => Some(DECEIVE_CHECKING.into()),
            View::Main | View::Settings if self.deceive_choosing => Some(DECEIVE_CHOOSING.into()),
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
        if p.is_none() && self.menu != self.shown_menu {
            if self.menu.is_some() {
                self.motion.start_fade(K_MENU, 0.0, 1.0, now, MENU_S);
            }
            self.shown_menu = self.menu;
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
            focus: if self.keyboard { self.focus } else { None },
            motion: &mut motion,
            now,
            fields_shown: self.fields_shown,
        };
        let h = match &self.view {
            View::Main => main_view(&mut c, self),
            View::Settings => settings_view(&mut c, self),
            View::Confirm { games, .. } => confirm_view(&mut c, games),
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
                // The ring lies just inside the control's edge, following its corners.
                if let Some(c) =
                    self.controls.iter().find(|c| Some(c.action) == self.focus && c.kind != ControlKind::Field)
                {
                    if matches!(c.action, Act::Accent(_) | Act::Tag(_)) {
                        // A chosen swatch or tag is drawn in the accent, so focus is a neutral ring
                        // outside it and never reads as a second choice.
                        p.stroke(inset(c.area, -1.0), c.radius + 1.0, t.text, 0.9, 1.5);
                    } else {
                        p.stroke(inset(c.area, 1.0), (c.radius - 1.0).max(0.0), t.accent_text, 1.0, 2.0);
                    }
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

/// The confirm view's question.
fn confirm_text(games: &str) -> String {
    format!("Close {games}?")
}

/// What each moving value is, as a `Motion` key.
#[derive(Clone, Copy)]
pub enum Anim {
    /// A new view sliding and fading in.
    Page = 3,
    Ask = 10,
    Startup = 11,
    Usernames = 12,
    Deceive = 13,
    /// A menu fading and rising in as it opens.
    Menu = 14,
    /// Focus ring of text box n: this plus n.
    Focus = 20,
    /// The form's tag n turning on or off: this plus n.
    Tag = 40,
    /// An account row's highlight, and its handles taking the rank's place: this plus its index.
    RowHot = 1 << 20,
    Tools = 1 << 21,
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
    /// An account row fading in as choosing a game brings it back: this plus a hash of its nickname.
    RowIn = 1 << 25,
    /// "No #TFT accounts" fading in.
    Empty = 15,
}

const K_PAGE: u32 = Anim::Page as u32;
const K_MENU: u32 = Anim::Menu as u32;
const K_HOVER: u32 = Anim::Hover as u32;
const K_FOCUS: u32 = Anim::Focus as u32;
const K_TAG: u32 = Anim::Tag as u32;
const K_EMPTY: u32 = Anim::Empty as u32;
const K_ROW_HOT: u32 = Anim::RowHot as u32;
const K_TOOLS: u32 = Anim::Tools as u32;
const K_ASK: u32 = Anim::Ask as u32;
const K_USERNAMES: u32 = Anim::Usernames as u32;
const K_STARTUP: u32 = Anim::Startup as u32;
const K_DECEIVE: u32 = Anim::Deceive as u32;

/// Shown while a chosen Deceive is checked with GitHub.
const DECEIVE_CHECKING: &str = "Checking Deceive\u{2026}";
/// Shown while the Open dialog for choosing Deceive is up, so the Deceive controls (which wait for
/// it) don't seem dead.
const DECEIVE_CHOOSING: &str = "Choose Deceive in the open window.";

/// Where the main view's first account row starts (level with the other views' first row).
pub const ROWS_TOP: f32 = 6.0;

/// The motion key of the account row for `nickname`, so a row glides to a new place even when its
/// index changes.
pub fn row_key(nickname: &str) -> u32 {
    Anim::Row as u32 + name_hash(nickname)
}

/// The motion key of the fade that brings `nickname`'s row back into the list.
fn row_in_key(nickname: &str) -> u32 {
    Anim::RowIn as u32 + name_hash(nickname)
}

fn name_hash(nickname: &str) -> u32 {
    let hash = nickname.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    hash & ((1 << 22) - 1)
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
    /// The control with keyboard focus, when the keyboard is in use (its ring shows).
    focus: Option<Act>,
    motion: &'a mut Motion,
    now: i64,
    fields_shown: bool,
}

fn center(r: D2D_RECT_F) -> (f32, f32) {
    ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
}

/// `r` moved in by `d` on every side.
fn inset(r: D2D_RECT_F, d: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d }
}

/// A 16-unit icon's points, placed `size` px wide around (cx, cy).
fn icon_pts(cx: f32, cy: f32, size: f32, pts: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let s = size / 16.0;
    pts.iter().map(|(x, y)| (cx + (x - 8.0) * s, cy + (y - 8.0) * s)).collect()
}

impl Cv<'_, '_> {
    fn fill(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32) {
        if let (Some(p), true) = (self.p, a > 0.0) {
            p.fill(r, radius, c, a);
        }
    }
    fn stroke(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32, width: f32) {
        if let (Some(p), true) = (self.p, a > 0.0) {
            p.stroke(r, radius, c, a, width);
        }
    }
    /// A 1 px outline just inside `r`.
    fn outline(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32) {
        self.stroke(inset(r, 0.5), radius - 0.5, c, a, 1.0);
    }
    fn drop_shadow(&self, r: D2D_RECT_F, radius: f32, blur: f32, dy: f32, strength: f32) {
        if let Some(p) = self.p {
            p.drop_shadow(r, radius, blur, dy, strength);
        }
    }
    /// The wide shadow under something floating over the panel: a menu, a lifted row.
    fn float_shadow(&self, r: D2D_RECT_F, radius: f32, dy: f32) {
        self.drop_shadow(r, radius, 14.0, dy, if self.t.dark { 0.5 } else { 0.12 });
    }
    fn lines(&self, pts: &[(f32, f32)], c: Rgb, w: f32) {
        if let Some(p) = self.p {
            p.polyline(pts, c, w);
        }
    }
    /// An icon drawn on a 16-unit grid, `size` px wide around (cx, cy); `w` is in grid units too.
    fn icon(&self, cx: f32, cy: f32, size: f32, pts: &[(f32, f32)], c: Rgb, w: f32) {
        if self.p.is_some() {
            self.lines(&icon_pts(cx, cy, size, pts), c, w * size / 16.0);
        }
    }
    /// A circle outline on the same grid.
    #[allow(clippy::too_many_arguments)]
    fn icon_ring(&self, cx: f32, cy: f32, size: f32, at: (f32, f32), r: f32, c: Rgb, w: f32) {
        let s = size / 16.0;
        let (x, y) = (cx + (at.0 - 8.0) * s, cy + (at.1 - 8.0) * s);
        self.stroke(rect(x - r * s, y - r * s, 2.0 * r * s, 2.0 * r * s), r * s, c, 1.0, w * s);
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
        if let (Some(p), true) = (self.p, a > 0.0) {
            p.circle(x, y, r, c, a);
        }
    }
    /// A rule across the content, inset like the rows' text; returns the space it takes.
    fn rule(&self, y: f32) -> f32 {
        if let Some(p) = self.p {
            p.line(EDGE, y + 6.5, WIDTH - EDGE, y + 6.5, self.t.line, 1.0);
        }
        13.0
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
    fn fade(&mut self, key: u32, on: bool, dur: f64) -> f32 {
        self.motion.fade_for(key, if on { 1.0 } else { 0.0 }, self.now, dur)
    }
    /// Records a control: where it is, what it does and what a screen reader calls it. `radius`
    /// is its corners', for the focus ring.
    #[allow(clippy::too_many_arguments)]
    fn control(
        &mut self,
        area: D2D_RECT_F,
        radius: f32,
        action: Act,
        name: impl FnOnce() -> String,
        kind: ControlKind,
        enabled: bool,
        value: Option<&str>,
    ) {
        if self.p.is_none() {
            self.controls.push(Control {
                area,
                radius,
                action,
                name: name(),
                value: value.map(str::to_owned),
                kind,
                enabled,
            });
        }
    }
    fn measure(&self, s: &str, f: Font, w: f32) -> (f32, f32) {
        self.g.measure(s, f, w)
    }

    /// Wrapped text at `y`; returns its height.
    fn para(&self, s: &str, f: Font, x: f32, y: f32, w: f32, c: Rgb) -> f32 {
        let h = self.measure(s, f, w).1;
        self.text(s, f, rect(x, y, w, h + 2.0), c, Align::Left, false);
        h
    }

    /// A 16 px check box centred on (cx, cy): the accent with a tick when on, an outline when off,
    /// fading between the two. `k` is how far its row is hovered.
    fn check_box(&mut self, cx: f32, cy: f32, key: u32, on: bool, k: f32) {
        let t = *self.t;
        let filled = self.fade(key, on, MOTION_S);
        let b = rect(cx - 8.0, cy - 8.0, 16.0, 16.0);
        if filled < 1.0 {
            self.stroke(inset(b, 0.75), 4.25, t.box_off.mix(t.muted, k), 1.0 - filled, 1.5);
        }
        if filled > 0.0 {
            self.fill(b, 5.0, t.accent_box, filled);
            if filled > 0.5 {
                let tick = [(cx - 3.0, cy + 0.2), (cx - 1.0, cy + 2.2), (cx + 3.0, cy - 2.2)];
                self.lines(&tick, t.accent_tick, 1.8);
            }
        }
    }

    /// The foot of a view: a hairline above it, inset like the rules between Settings' groups;
    /// its controls sit on the panel itself.
    fn footer_band(&self, y: f32) -> f32 {
        if let Some(p) = self.p {
            p.line(EDGE, y + 0.5, WIDTH - EDGE, y + 0.5, self.t.line, 1.0);
        }
        FOOT_H
    }

    /// One saved account: a dot for the one last signed in to, the nickname over the Riot
    /// username and RR, and the rank's icon at the end, which gives way to edit and drag handles
    /// while the row is under the pointer or focused. `lifted`: being dragged. Returns its height.
    fn account(&mut self, y: f32, i: usize, a: &Account, ui: &Ui, lifted: bool) -> f32 {
        let name = a.nickname.as_str();
        let t = *self.t;
        let h = ui.row_h();
        let row = rect(LIST_X, y, LIST_W, h);
        let mid = y + h / 2.0;
        let busy = ui.busy.is_some();
        let signing_in = ui.busy.as_deref() == Some(name);
        let last = ui.last.as_deref() == Some(name);
        let (switch, edit_act, grip_act) = (Act::Switch(i), Act::Edit(i), Act::Grip(i));
        let mine = |x: Option<Act>| x.is_some_and(|x| x == switch || x == edit_act || x == grip_act);
        // The handles show for the row under the pointer or focused (not while it signs in).
        let pointed = [switch, edit_act, grip_act].iter().any(|&x| self.hot(x));
        let hot = lifted || (!signing_in && (pointed || mine(self.focus)));
        let tools = self.fade(K_TOOLS + i as u32, hot, HOVER_S);
        let lit = self.fade(K_ROW_HOT + i as u32, signing_in || (!busy && hot), HOVER_S);
        let under = if lifted { t.menu } else { t.bg.mix(t.hover, lit) };
        if !lifted {
            self.fill(row, 8.0, t.hover, lit);
        }
        if signing_in || last {
            self.dot(LEAD_X, mid, 3.0, if signing_in { t.accent } else { t.live }, 1.0);
        }

        let edit = rect(LIST_X + LIST_W - 6.0 - 44.0, mid - 14.0, 24.0, 28.0);
        let grip = rect(edit.right, mid - 14.0, 20.0, 28.0);
        let room = edit.left - 6.0 - TEXT_X;
        let line2 = if signing_in {
            "Signing in\u{2026}".to_string()
        } else {
            let user = if ui.show_usernames { a.username.as_str() } else { "" };
            let rr = ui.badge(a).and_then(|b| b.label).unwrap_or_default();
            [user, rr.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" \u{00B7} ")
        };
        let ink = if busy && !signing_in { t.faint } else { t.text };
        if line2.is_empty() {
            self.line(name, Font::BodyMedium, rect(TEXT_X, y, room, h), ink, Align::Left);
        } else {
            let top = mid - 17.5;
            self.line(name, Font::BodyMedium, rect(TEXT_X, top, room, 18.0), ink, Align::Left);
            let c2 = if signing_in { t.accent_text } else { t.faint };
            self.line(&line2, Font::Small, rect(TEXT_X, top + 19.0, room, 16.0), c2, Align::Left);
        }
        // The rank's icon, alone at the row's end, on the column of the drag handle that replaces it
        // (and of the footer's Settings button). Unranked shows nothing, like a rank not read yet;
        // a screen reader still hears "Unranked".
        let badge = ui.badge(a);
        let icon = badge.as_ref().and_then(|b| b.icon).filter(|i| Gfx::has_rank_icon(*i) && !signing_in);
        if let (Some(icon), Some(p)) = (icon, self.p) {
            let ink = if busy && !signing_in { 0.35 } else { 1.0 };
            let x = center(grip).0 - RANK_ICON / 2.0;
            if tools < 1.0 {
                p.rank_icon(icon, x, mid - RANK_ICON / 2.0, RANK_ICON, ink * (1.0 - tools));
            }
        }

        let status = if signing_in {
            "Signing in\u{2026}"
        } else if last {
            "Last used"
        } else {
            ""
        };
        let spoken = [status.to_string(), badge.and_then(|b| b.spoken).unwrap_or_default()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        self.control(
            row,
            8.0,
            switch,
            || format!("Sign in to {name}"),
            ControlKind::Button,
            !busy,
            (!spoken.is_empty()).then_some(spoken.as_str()),
        );
        // The account being signed in can't be changed under the switch; the others can.
        let on_edit = self.hover_t(edit_act);
        let ink = under.mix(t.muted.mix(t.text, on_edit), tools);
        if tools > 0.0 {
            let pencil = [(11.0, 2.5), (13.5, 5.0), (6.0, 12.5), (2.75, 13.25), (3.5, 10.0), (11.0, 2.5)];
            let (cx, cy) = center(edit);
            self.icon(cx, cy, 13.0, &pencil, ink, 1.6);
        }
        self.control(edit, 6.0, edit_act, || format!("Edit {name}"), ControlKind::Button, !signing_in, None);
        // The handle: two columns of three dots. Held, it carries the row; it never signs in.
        let on_grip = self.hover_t(grip_act);
        let held = self.pressed == Some(grip_act);
        let grip_ink = if held { t.text } else { t.muted.mix(t.text, on_grip) };
        let ink = under.mix(grip_ink, tools * if busy { 0.4 } else { 1.0 });
        if tools > 0.0 {
            let (gx, gy) = center(grip);
            for (dx, dy) in [(-2.0, -4.0), (2.0, -4.0), (-2.0, 0.0), (2.0, 0.0), (-2.0, 4.0), (2.0, 4.0)] {
                self.dot(gx + dx, gy + dy, 1.0, ink, 1.0);
            }
        }
        self.control(grip, 6.0, grip_act, || format!("Move {name}"), ControlKind::Button, !busy, None);
        // While it signs in, the row's end offers a way out: plain text, red under the pointer.
        if signing_in {
            let tw = self.measure("Stop", Font::Label, 100.0).0.ceil();
            let w = tw + 16.0;
            let stop = rect(grip.right - w, mid - 14.0, w, 28.0);
            let k = self.hover_t(Act::Stop);
            self.fill(stop, 6.0, t.bad, (if t.dark { 0.12 } else { 0.08 }) * k);
            self.line("Stop", Font::Label, stop, t.muted.mix(t.bad, k), Align::Center);
            self.control(
                stop,
                6.0,
                Act::Stop,
                || format!("Stop signing in to {name}"),
                ControlKind::Button,
                true,
                None,
            );
        }
        h
    }

    /// One of the form's game tags at (`x`, `y`): "#VAL" on the text boxes' surface when off, on an
    /// accent tint when on. Returns its right edge.
    fn tag(&mut self, x: f32, y: f32, i: usize, tag: &str, game: &str, on: bool) -> f32 {
        let t = *self.t;
        let label = format!("#{tag}");
        let tw = self.measure(&label, Font::Label, 200.0).0.ceil();
        let r = rect(x, y, tw + 24.0, TAG_H);
        let k = self.hover_t(Act::Tag(i));
        let lit = self.fade(K_TAG + i as u32, on, MOTION_S);
        self.fill(r, 8.0, t.field, 1.0 - lit);
        // A ticked tag's tint deepens a little under the pointer, as an unticked one's edge does.
        self.fill(r, 8.0, t.accent, (if t.dark { 0.16 } else { 0.10 } + 0.08 * k) * lit);
        let edge = t.field_line.mix(t.box_off, 0.45 * k).mix(t.accent, lit);
        self.outline(r, 8.0, edge, 1.0 - 0.45 * lit);
        let ink = t.muted.mix(t.text, k).mix(t.accent_text, lit);
        self.line(&label, Font::Label, r, ink, Align::Center);
        self.control(r, 8.0, Act::Tag(i), || game.to_string(), ControlKind::Toggle(on), true, None);
        r.right
    }

    /// The list's last row: a plus and "Add account". Returns its height.
    fn add_row(&mut self, y: f32) -> f32 {
        let t = *self.t;
        let h = 36.0;
        let row = rect(LIST_X, y, LIST_W, h);
        let k = self.hover_t(Act::Add);
        self.fill(row, 8.0, t.hover, k);
        let ink = t.muted.mix(t.text, k);
        self.icon(LEAD_X, y + h / 2.0, 13.0, &[(8.0, 3.0), (8.0, 13.0)], ink, 1.5);
        self.icon(LEAD_X, y + h / 2.0, 13.0, &[(3.0, 8.0), (13.0, 8.0)], ink, 1.5);
        self.line("Add account", Font::Body, rect(TEXT_X, y, LIST_W - TEXT_X, h), ink, Align::Left);
        self.control(row, 8.0, Act::Add, || "Add account".into(), ControlKind::Button, true, None);
        h
    }

    /// A drop-down button ending at `right`: its value and a chevron (pointing up when its menu
    /// opens upward), on a text box's surface. Returns its area.
    #[allow(clippy::too_many_arguments)]
    fn picker(
        &mut self,
        right: f32,
        top: f32,
        h: f32,
        value: &str,
        act: Act,
        name: &str,
        open: bool,
        up: bool,
    ) -> D2D_RECT_F {
        let t = *self.t;
        let k = self.hover_t(act).max(if open { 1.0 } else { 0.0 });
        let r = if up {
            // In the footer (it opens upward): quiet text with a small chevron, a highlight only
            // under the pointer or while its menu is open.
            let tw = self.measure(value, Font::Body, 200.0).0.ceil();
            let w = 8.0 + tw + 4.0 + 12.0 + 6.0;
            let r = rect(right - w, top, w, h);
            self.fill(r, 8.0, t.hover, k);
            self.line(value, Font::Body, rect(r.left + 8.0, top, tw + 4.0, h), soft(&t).mix(t.text, k), Align::Left);
            // Small and faint, but drawn at the weight of the panel's other icons (about 1.4 px).
            self.icon(
                r.right - 6.0 - 6.0,
                top + h / 2.0,
                12.0,
                &[(4.5, 9.5), (8.0, 6.0), (11.5, 9.5)],
                t.faint.mix(t.muted, k),
                1.9,
            );
            r
        } else {
            let tw = self.measure(value, Font::Label, 200.0).0.ceil();
            let w = 10.0 + tw + 8.0 + 12.0 + 8.0;
            let r = rect(right - w, top, w, h);
            self.fill(r, 8.0, t.field, 1.0);
            self.outline(r, 8.0, t.field_line.mix(t.box_off, 0.45 * k), 1.0);
            self.line(value, Font::Label, rect(r.left + 10.0, top, tw + 4.0, h), t.text, Align::Left);
            let chevron = [(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)];
            self.icon(r.right - 8.0 - 6.0, top + h / 2.0, 12.0, &chevron, t.muted.mix(t.text, k), 1.6);
            r
        };
        self.control(r, 8.0, act, || name.into(), ControlKind::Menu(open), true, Some(value));
        r
    }

    /// A menu over the panel, its top-left corner at `x`, `y`. Each item is its label, spoken
    /// name, action and whether it is the one chosen (ticked). Drawn last, so it lies over
    /// everything.
    /// A menu at (`x`, `y`). It rises in from `from` px away (toward the control it opens from).
    fn menu(&mut self, x: f32, y: f32, w: f32, from: f32, items: &[(&str, String, Act, bool)]) {
        let k = self.motion.fade_for(K_MENU, 1.0, self.now, MENU_S);
        // The movement goes with animation effects; the fade stays. Only the drawing moves: the
        // items are hit-tested where they come to rest.
        let y = if self.p.is_some() && self.motion.enabled { y + from * (1.0 - k) } else { y };
        let fading = self.p.filter(|_| k < 1.0);
        if let Some(p) = fading {
            p.push_opacity(k);
        }
        self.menu_items(x, y, w, items);
        if let Some(p) = fading {
            p.pop_opacity();
        }
    }

    fn menu_items(&mut self, x: f32, y: f32, w: f32, items: &[(&str, String, Act, bool)]) {
        let t = *self.t;
        let r = rect(x, y, w, menu_height(items.len()));
        self.float_shadow(r, 10.0, 12.0);
        self.fill(r, 10.0, t.menu, 1.0);
        self.outline(r, 10.0, t.edge, 1.0);
        let mut iy = y + 5.0;
        for (label, name, act, on) in items {
            let item = rect(x + 5.0, iy, w - 10.0, MENU_ITEM_H);
            let k = self.hover_t(*act);
            self.fill(item, 6.0, t.menu_hover, k);
            self.line(label, Font::Small, rect(item.left + 10.0, iy, w - 50.0, MENU_ITEM_H), t.text, Align::Left);
            if *on {
                let tick = [(3.5, 8.5), (6.5, 11.5), (12.5, 4.5)];
                self.icon(item.right - 8.0 - 7.0, iy + MENU_ITEM_H / 2.0, 14.0, &tick, t.accent_text, 1.6);
            }
            self.control(item, 6.0, *act, || name.clone(), ControlKind::Choice(*on), true, None);
            iy += MENU_ITEM_H;
        }
    }

    /// The main view's foot: Deceive on the left; what opens after sign-in, and Settings, on the
    /// right. Returns its height and the launch picker's area.
    fn main_footer(&mut self, y: f32, ui: &Ui) -> (f32, D2D_RECT_F) {
        let t = *self.t;
        let h = self.footer_band(y);
        let top = y + FOOT_BTN_Y;
        let lw = self.measure("Deceive", Font::Body, 200.0).0.ceil();
        let deceive = rect(LIST_X, top, 8.0 + 16.0 + 10.0 + lw + 8.0, FOOT_BTN_H);
        let k = self.hover_t(Act::Deceive);
        self.fill(deceive, 8.0, t.hover, k);
        self.check_box(LEAD_X, top + FOOT_BTN_H / 2.0, K_DECEIVE, ui.deceive, k);
        let ink = if ui.deceive { t.text } else { soft(&t).mix(t.text, k) };
        self.line("Deceive", Font::Body, rect(TEXT_X, top, lw + 4.0, FOOT_BTN_H), ink, Align::Left);
        self.control(deceive, 8.0, Act::Deceive, || "Deceive".into(), ControlKind::Toggle(ui.deceive), true, None);

        let settings = rect(WIDTH - 6.0 - FOOT_BTN_H, top, FOOT_BTN_H, FOOT_BTN_H);
        let open = ui.menu == Some(Menu::Launch);
        let name = launch_name(ui);
        let picker = self.picker(
            settings.left - 4.0,
            top,
            FOOT_BTN_H,
            name,
            Act::LaunchMenu,
            "Launch after sign-in",
            open,
            true,
        );
        let k = self.hover_t(Act::Settings);
        self.fill(settings, 8.0, t.hover, k);
        self.sliders(settings.left + 16.0, top + 16.0, t.muted.mix(t.text, k));
        self.control(settings, 8.0, Act::Settings, || "Settings".into(), ControlKind::Button, true, None);
        (h, picker)
    }

    /// Two sliders: Settings' icon.
    fn sliders(&self, cx: f32, cy: f32, ink: Rgb) {
        for seg in [
            [(2.5, 4.5), (8.5, 4.5)],
            [(11.5, 4.5), (13.5, 4.5)],
            [(2.5, 11.5), (4.5, 11.5)],
            [(7.5, 11.5), (13.5, 11.5)],
        ] {
            self.icon(cx, cy, 15.0, &seg, ink, 1.5);
        }
        self.icon_ring(cx, cy, 15.0, (10.0, 4.5), 1.5, ink, 1.5);
        self.icon_ring(cx, cy, 15.0, (6.0, 11.5), 1.5, ink, 1.5);
    }

    /// Width of a footer button with this label (and an icon before it, if any).
    fn button_width(&self, label: &str, icon: bool) -> f32 {
        let tw = self.measure(label, Font::Label, 300.0).0.ceil();
        let pad = if icon { 8.0 + 13.0 + 6.0 + 8.0 } else { 16.0 };
        tw + pad
    }

    /// Buttons at the right of a footer strip whose top is `band`, in order from left to right
    /// (the order Tab takes too).
    fn buttons(&mut self, band: f32, items: &[(&str, Act, Btn)]) {
        let gap = 8.0;
        let widths: Vec<f32> = items.iter().map(|i| self.button_width(i.0, false)).collect();
        let mut x = WIDTH - LIST_X - widths.iter().sum::<f32>() - gap * (items.len() as f32 - 1.0);
        for (label, act, kind) in items {
            x = self.button(x, band, label, label.to_string(), *act, *kind, None) + gap;
        }
    }

    /// A button in a footer strip whose top is `band`, starting at `left`; returns its right edge.
    /// `name` is what a screen reader hears.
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
        let w = self.button_width(label, icon.is_some());
        let r = rect(left, band + FOOT_BTN_Y, w, FOOT_BTN_H);
        let k = if kind == Btn::Off { 0.0 } else { self.hover_t(act) };
        let ink = match kind {
            Btn::Main => {
                self.fill(r, 8.0, t.hover, k);
                t.text
            }
            Btn::Danger => {
                self.fill(r, 8.0, t.bad, (if t.dark { 0.12 } else { 0.08 }) * k);
                t.text.mix(t.bad, k)
            }
            Btn::Quiet => {
                self.fill(r, 8.0, t.hover, k);
                soft(&t).mix(t.text, k)
            }
            Btn::Remove(armed) => {
                let red = if armed { 1.0 } else { k };
                self.fill(r, 8.0, t.bad, (if t.dark { 0.12 } else { 0.08 }) * red);
                t.muted.mix(t.bad, red)
            }
            Btn::Off => t.faint,
        };
        if let Some(draw) = icon {
            draw(self, r.left + 8.0 + 6.5, r.top + FOOT_BTN_H / 2.0, t.muted.mix(ink, k));
            let x = r.left + 8.0 + 13.0 + 6.0;
            self.line(label, Font::Label, rect(x, r.top, r.right - x, FOOT_BTN_H), ink, Align::Left);
        } else {
            self.line(label, Font::Label, r, ink, Align::Center);
        }
        self.control(r, 8.0, act, || name, ControlKind::Button, kind != Btn::Off, None);
        r.right
    }

    /// A settings row that is on or off: its label on the left, a check box on the right. Returns
    /// its height.
    fn check_row(&mut self, y: f32, key: u32, label: &str, on: bool, act: Act) -> f32 {
        let t = *self.t;
        let row = rect(LIST_X, y, LIST_W, SET_ROW_H);
        let k = self.hover_t(act);
        self.fill(row, 8.0, t.hover, k);
        self.line(label, Font::Body, rect(EDGE, y, WIDTH - 2.0 * EDGE - 40.0, SET_ROW_H), t.text, Align::Left);
        self.check_box(WIDTH - EDGE - 8.0, y + SET_ROW_H / 2.0, key, on, k);
        self.control(row, 8.0, act, || label.into(), ControlKind::Toggle(on), true, None);
        SET_ROW_H
    }

    /// The Settings foot: the version (which checks for an update when clicked, in the installed
    /// copy) and Quit, which also stops a running switch. Returns its height.
    fn settings_footer(&mut self, y: f32, updates: &Updates) -> f32 {
        let t = *self.t;
        let h = self.footer_band(y);
        let version = env!("CARGO_PKG_VERSION");
        let label = match updates {
            Updates::Checking => "Checking\u{2026}".to_string(),
            Updates::UpToDate => "Up to date".to_string(),
            Updates::Ready => "Update ready".to_string(),
            _ => format!("Version {version}"),
        };
        let top = y + FOOT_BTN_Y;
        let tw = self.measure(&label, Font::Small, 200.0).0.ceil();
        let area = rect(EDGE - 6.0, top, tw + 12.0, FOOT_BTN_H);
        let clickable = matches!(updates, Updates::Idle | Updates::UpToDate);
        let k = if clickable { self.hover_t(Act::CheckUpdates) } else { 0.0 };
        self.line(&label, Font::Small, rect(EDGE, top, tw + 4.0, FOOT_BTN_H), t.faint.mix(t.muted, k), Align::Left);
        if clickable {
            let spoken = if matches!(updates, Updates::UpToDate) {
                format!("Version {version}, up to date. Check for updates")
            } else {
                format!("Version {version}. Check for updates")
            };
            self.control(area, 8.0, Act::CheckUpdates, || spoken, ControlKind::Button, true, None);
        } else if matches!(updates, Updates::Checking | Updates::Ready) {
            // Not clickable, but a screen reader still hears where the update is.
            let spoken = if matches!(updates, Updates::Ready) {
                "Update ready. AccountSwitcher restarts soon"
            } else {
                "Checking for updates"
            };
            self.control(area, 8.0, Act::CheckUpdates, || spoken.into(), ControlKind::Button, false, None);
        }
        let w = self.button_width("Quit", true);
        self.button(
            WIDTH - LIST_X - w,
            y,
            "Quit",
            "Quit AccountSwitcher".into(),
            Act::Quit,
            Btn::Quiet,
            Some(Self::power),
        );
        h
    }

    /// A power symbol: an open ring with a stroke through the gap.
    fn power(&self, cx: f32, cy: f32, ink: Rgb) {
        self.icon(cx, cy, 13.0, &[(8.0, 2.0), (8.0, 8.0)], ink, 1.6);
        let (ox, oy, r) = (8.0, 7.866, 5.0);
        let pts: Vec<(f32, f32)> = (0..=24)
            .map(|n| {
                let a = (227.2 - n as f32 * 274.4 / 24.0f32).to_radians();
                (ox + r * a.cos(), oy + r * a.sin())
            })
            .collect();
        self.icon(cx, cy, 13.0, &pts, ink, 1.6);
    }

    /// A bin: lid, handle and a tapered body.
    fn bin(&self, cx: f32, cy: f32, ink: Rgb) {
        self.icon(cx, cy, 13.0, &[(2.5, 4.5), (13.5, 4.5)], ink, 1.5);
        self.icon(cx, cy, 13.0, &[(6.5, 4.5), (6.5, 3.0), (9.5, 3.0), (9.5, 4.5)], ink, 1.5);
        self.icon(cx, cy, 13.0, &[(4.0, 4.5), (4.7, 13.0), (11.3, 13.0), (12.0, 4.5)], ink, 1.5);
    }

    /// A ring with a mark inside: "!" for a problem, "i" for information.
    fn mark(&self, cx: f32, cy: f32, size: f32, ink: Rgb, problem: bool) {
        self.icon_ring(cx, cy, size, (8.0, 8.0), 6.25, ink, 1.5);
        let s = size / 16.0;
        let (stem, dot) = if problem { ((4.9, 8.5), 11.1) } else { ((7.5, 11.0), 4.9) };
        self.icon(cx, cy, size, &[(8.0, stem.0), (8.0, stem.1)], ink, 1.5);
        self.dot(cx, cy + (dot - 8.0) * s, 1.05 * s, ink, 1.0);
    }

    /// The accent swatches at the right of a row whose top is `y`: one circle per colour, the
    /// chosen one ringed in its own colour.
    fn swatches(&mut self, y: f32, ui: &Ui) {
        let t = *self.t;
        let (w, gap) = (24.0, 2.0);
        let n = ACCENTS.len() as f32;
        let x0 = WIDTH - EDGE + 3.0 - n * w - (n - 1.0) * gap;
        let top = y + (SET_ROW_H - w) / 2.0;
        for (i, (name, rgb)) in ACCENTS.iter().enumerate() {
            let r = rect(x0 + i as f32 * (w + gap), top, w, w);
            let (cx, cy) = center(r);
            let colour = rgb.map(Rgb).unwrap_or(ui.system_accent);
            let selected = ui.accent == i;
            // The ring moves to the chosen colour: the old one fades out as the new one fades in.
            let chosen = self.fade(Anim::Accent as u32 | i as u32, selected, MOTION_S);
            let hover = self.hover_t(Act::Accent(i)) * (1.0 - chosen);
            let ring = rect(cx - 9.75, cy - 9.75, 19.5, 19.5);
            self.stroke(ring, 9.75, colour, chosen, 1.5);
            // Hover is a fainter, thinner ring, so it never reads as a second choice.
            self.stroke(ring, 9.75, t.faint, 0.6 * hover, 1.0);
            self.dot(cx, cy, 7.0, colour, 1.0);
            let label = if rgb.is_none() { "System accent".to_string() } else { name.to_string() };
            let kind = ControlKind::Choice(selected);
            self.control(r, 12.0, Act::Accent(i), || format!("Accent: {label}"), kind, true, None);
        }
    }

    /// The top of a page: a back chevron and the page's name, which goes back when clicked, then a
    /// rule. Returns where the page's content starts.
    fn back_row(&mut self, title: &str) -> f32 {
        let t = *self.t;
        let r = rect(LIST_X, 6.0, LIST_W, 36.0);
        let k = self.hover_t(Act::Back);
        self.fill(r, 8.0, t.hover, k);
        self.icon(LEAD_X, 24.0, 16.0, &[(10.0, 3.5), (5.5, 8.0), (10.0, 12.5)], t.muted.mix(t.text, k), 1.5);
        self.line(title, Font::Title, rect(TEXT_X, 6.0, LIST_W - TEXT_X, 36.0), t.text, Align::Left);
        self.control(r, 8.0, Act::Back, || format!("Back from {title}"), ControlKind::Button, true, None);
        42.0 + self.rule(42.0)
    }

    /// A message on a card between the content and the foot, its sides `x` in from the panel's: a
    /// problem in red with "!", or a note in grey with "i". Returns the space it takes.
    fn card(&self, x: f32, y: f32, text: &str, problem: bool) -> f32 {
        let t = *self.t;
        let (ink, words) = if problem { (t.bad, t.bad_text) } else { (t.muted, t.muted) };
        let tx = x + 8.0 + 16.0 + 10.0;
        let tw = WIDTH - x - 12.0 - tx;
        let th = self.measure(text, Font::Small, tw).1;
        let h = (th + 20.0).max(36.0);
        let card = rect(x, y, WIDTH - 2.0 * x, h);
        let tint = if problem { ink } else { t.text };
        self.fill(card, 8.0, tint, if t.dark { 0.07 } else { 0.05 });
        self.outline(card, 8.0, tint, if problem { 0.16 } else { 0.08 });
        self.mark(x + 8.0 + 8.0, y + h / 2.0, 15.0, ink, problem);
        self.para(text, Font::Small, tx, y + (h - th) / 2.0, tw, words);
        h + 6.0
    }
}

/// The height of a menu of `n` items: a 1 px edge, 4 px in, then the items.
fn menu_height(n: usize) -> f32 {
    2.0 + 8.0 + n as f32 * MENU_ITEM_H
}

const RIOT_CLIENT: &str = "Riot Client";
const LAUNCH_MENU_W: f32 = 180.0;
const THEME_MENU_W: f32 = 140.0;

/// What opens after sign-in, as the picker shows it.
/// The footer's resting text: between muted and full strength.
fn soft(t: &Theme) -> Rgb {
    t.muted.mix(t.text, 0.55)
}

fn launch_name(ui: &Ui) -> &'static str {
    LAUNCH_TARGETS.iter().find(|g| ui.launch.as_deref() == Some(g.2)).map_or(RIOT_CLIENT, |g| g.1)
}

/// The launch menu's item for a choice: `Launch(0)` is the Riot Client alone, `Launch(n)` the game
/// at n - 1 of `riot::LAUNCH_TARGETS`.
pub fn launch_item(launch: Option<&str>) -> Act {
    Act::Launch(LAUNCH_TARGETS.iter().position(|g| Some(g.2) == launch).map_or(0, |g| g + 1))
}

/// The product id a launch menu item chooses (None: the Riot Client alone).
pub fn launch_choice(item: usize) -> Option<&'static str> {
    item.checked_sub(1).and_then(|g| LAUNCH_TARGETS.get(g)).map(|g| g.2)
}

/// The launch menu's items: the Riot Client alone, then each game.
fn launch_items(ui: &Ui) -> Vec<(&'static str, String, Act, bool)> {
    let chosen = launch_item(ui.launch.as_deref());
    let names = std::iter::once(RIOT_CLIENT).chain(LAUNCH_TARGETS.iter().map(|g| g.1));
    names
        .enumerate()
        .map(|(i, name)| (name, format!("Launch after sign-in: {name}"), Act::Launch(i), Act::Launch(i) == chosen))
        .collect()
}

fn main_view(c: &mut Cv, ui: &Ui) -> f32 {
    // Only the accounts for the chosen game. Each row glides to its place: rows make room under one
    // being dragged, and settle after.
    let shown = ui.shown();
    let at = |i: usize| shown.iter().position(|&s| s == i);
    let (from, target) = (ui.drag.and_then(|d| at(d.from)), ui.drag_target().and_then(at));
    for (n, &i) in shown.iter().enumerate() {
        if Some(n) == from {
            continue;
        }
        let slot = match (from, target) {
            (Some(f), Some(to)) if f < n && n <= to => n - 1,
            (Some(f), Some(to)) if to <= n && n < f => n + 1,
            _ => n,
        };
        let a = &ui.accounts[i];
        let place = ROWS_TOP + slot as f32 * ui.row_pitch();
        // A row the chosen game brings back starts at its place and fades in, rather than gliding
        // from wherever it was when it left.
        let back = c.motion.current(row_in_key(&a.nickname), c.now).is_some_and(|k| k < 0.5);
        if back {
            c.motion.start(row_key(&a.nickname), place, place, c.now, MOTION_S);
        }
        let k = c.fade(row_in_key(&a.nickname), true, MOTION_S);
        let y = c.motion.value(row_key(&a.nickname), place, c.now);
        let fading = c.p.filter(|_| k < 1.0);
        if let Some(p) = fading {
            p.push_opacity(k);
        }
        c.account(y, i, a, ui, false);
        if let Some(p) = fading {
            p.pop_opacity();
        }
    }
    // Rows the chosen game leaves out go at once; their fade drops to nothing, ready for their return.
    for (i, a) in ui.accounts.iter().enumerate() {
        if !shown.contains(&i) {
            c.fade(row_in_key(&a.nickname), false, HOVER_S);
        }
    }
    let from = from.map(|n| shown[n]);
    let mut y = ROWS_TOP + shown.len() as f32 * ui.row_pitch();
    // Every account is tagged for other games: say so, so the list doesn't look emptied.
    if let (true, false, Some(tag)) = (shown.is_empty(), ui.accounts.is_empty(), ui.filter_tag()) {
        let none = format!("No #{tag} accounts");
        let k = c.fade(K_EMPTY, true, MOTION_S);
        let ink = c.t.bg.mix(c.t.muted, k);
        c.line(&none, Font::Small, rect(TEXT_X, y, LIST_W - TEXT_X, EMPTY_H), ink, Align::Left);
        y += EMPTY_H;
    } else {
        c.fade(K_EMPTY, false, HOVER_S);
    }
    y += c.add_row(y) + 6.0;
    // The dragged row rides above the others, under the pointer, on a menu's surface.
    if let (Some(f), Some(top)) = (from, ui.drag_top()) {
        let t = *c.t;
        let row = rect(LIST_X, top, LIST_W, ui.row_h());
        c.drop_shadow(row, 8.0, 12.0, 10.0, if t.dark { 0.55 } else { 0.12 });
        c.fill(row, 8.0, t.menu, 1.0);
        c.stroke(inset(row, -0.5), 8.5, t.edge, 1.0, 1.0);
        c.account(top, f, &ui.accounts[f], ui, true);
    }
    if ui.deceive_checking {
        y += c.card(LIST_X, y, DECEIVE_CHECKING, false);
    } else if ui.deceive_choosing {
        y += c.card(LIST_X, y, DECEIVE_CHOOSING, false);
    }
    if let Some(e) = &ui.error {
        y += c.card(LIST_X, y, e, true);
    }
    // The launch menu opens upward from the foot: room for it above, however short the list.
    let open = ui.menu == Some(Menu::Launch);
    let items = launch_items(ui);
    let mh = menu_height(items.len());
    if open {
        y = y.max(6.0 + mh + 2.0);
    }
    let (h, picker) = c.main_footer(y, ui);
    if open {
        c.menu(picker.right - LAUNCH_MENU_W, y - 2.0 - mh, LAUNCH_MENU_W, MENU_RISE, &items);
    }
    y + h
}

fn settings_view(c: &mut Cv, ui: &Ui) -> f32 {
    let t = *c.t;
    let mut y = c.back_row("Settings");
    let theme_y = y;
    c.line("Theme", Font::Body, rect(EDGE, y, 140.0, SET_ROW_H), t.text, Align::Left);
    let open = ui.menu == Some(Menu::Theme);
    let value = APPEARANCES[ui.appearance.min(APPEARANCES.len() - 1)];
    let pill = c.picker(WIDTH - EDGE, y + 5.0, 30.0, value, Act::ThemeMenu, "Theme", open, false);
    y += SET_ROW_H;
    c.line("Accent", Font::Body, rect(EDGE, y, 140.0, SET_ROW_H), t.text, Align::Left);
    c.swatches(y, ui);
    y += SET_ROW_H;
    y += c.rule(y);
    y += c.check_row(y, K_USERNAMES, "Usernames", ui.show_usernames, Act::Usernames);
    y += c.check_row(y, K_ASK, "Ask to close games", ui.ask, Act::Ask);
    y += c.check_row(y, K_STARTUP, "Startup", ui.startup, Act::Startup);
    // Deceive: which copy is used; clicking chooses another.
    let row = rect(LIST_X, y, LIST_W, SET_ROW_H);
    let k = c.hover_t(Act::ChooseDeceive);
    c.fill(row, 8.0, t.hover, k);
    c.line("Deceive", Font::Body, rect(EDGE, y, 120.0, SET_ROW_H), t.text, Align::Left);
    let (shown, value) = match (&ui.deceive_version, ui.deceive_path.is_some()) {
        (Some(v), true) => (format!("v{v}"), format!("Chosen, version {v}")),
        (None, true) => ("Change".to_string(), "Chosen".to_string()),
        _ => ("Choose".to_string(), "Not chosen".to_string()),
    };
    let ink = t.muted.mix(t.text, k);
    let vw = c.measure(&shown, Font::Small, 200.0).0.ceil();
    let right = row.right - 6.0;
    c.icon(right - 7.0, y + SET_ROW_H / 2.0, 14.0, &[(6.0, 3.5), (10.5, 8.0), (6.0, 12.5)], ink, 1.5);
    c.line(&shown, Font::Small, rect(right - 14.0 - 4.0 - vw - 2.0, y, vw + 2.0, SET_ROW_H), ink, Align::Right);
    c.control(row, 8.0, Act::ChooseDeceive, || "Choose Deceive".into(), ControlKind::Button, true, Some(&value));
    y += SET_ROW_H + 6.0;
    if ui.deceive_checking {
        y += c.card(LIST_X, y, DECEIVE_CHECKING, false);
    } else if ui.deceive_choosing {
        y += c.card(LIST_X, y, DECEIVE_CHOOSING, false);
    }
    if let Some(e) = &ui.error {
        y += c.card(LIST_X, y, e, true);
    }
    let h = c.settings_footer(y, &ui.updates);
    if open {
        let items: Vec<(&str, String, Act, bool)> = APPEARANCES
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, format!("Theme: {n}"), Act::Appearance(i), ui.appearance == i))
            .collect();
        c.menu(pill.right - THEME_MENU_W, theme_y + 38.0, THEME_MENU_W, -MENU_RISE, &items);
    }
    y + h
}

fn confirm_view(c: &mut Cv, games: &str) -> f32 {
    let t = *c.t;
    let text = confirm_text(games);
    let tw = WIDTH - TEXT_X - EDGE;
    let th = c.measure(&text, Font::Title, tw).1;
    let h = (th + 34.0).max(52.0);
    c.mark(LEAD_X, h / 2.0, 16.0, t.muted, false);
    c.para(&text, Font::Title, TEXT_X, (h - th) / 2.0, tw, t.text);
    c.footer_band(h);
    c.buttons(h, &[("Cancel", Act::Cancel, Btn::Quiet), ("Close and sign in", Act::Confirm, Btn::Danger)]);
    h + FOOT_H
}

fn form_view(c: &mut Cv, ui: &Ui, f: &Form) -> f32 {
    let t = *c.t;
    let mut y = c.back_row(if f.editing.is_some() { "Edit account" } else { "Add account" }) + 6.0;
    for (i, shown) in FIELD_NAMES.iter().enumerate() {
        // Screen readers hear "New password" when editing; the label stays short.
        let label = field_name(i, f.editing.is_some());
        if i > 0 {
            y += 14.0;
        }
        c.line(shown, Font::Label, rect(EDGE, y, WIDTH - 2.0 * EDGE, 16.0), t.muted, Align::Left);
        y += 16.0 + 6.0;
        let r = rect(EDGE, y, WIDTH - 2.0 * EDGE, FIELD_H);
        c.fill(r, 8.0, t.field, 1.0);
        // Focused, an accent edge with a soft ring outside it. On Tab it fades out of one box as
        // it fades into the next.
        let ring = c.fade(K_FOCUS + i as u32, ui.focused_field() == Some(i), HOVER_S);
        c.outline(r, 8.0, t.field_line.mix(t.accent, ring), 1.0);
        c.stroke(inset(r, -1.5), 9.5, t.accent, (if t.dark { 0.18 } else { 0.14 }) * ring, 3.0);
        // The native boxes appear once the form has slid in; until then their text is drawn here,
        // up to the frame they replace it, so the text never blinks out or shifts.
        if !c.fields_shown && i < 2 {
            // Where the native box draws it: the box sits 12 in with no margins, and GDI places the
            // glyphs about a pixel left of DirectWrite (matched on screen captures).
            let text = rect(r.left + 11.0, r.top, r.right - r.left - 23.0, FIELD_H);
            c.line(&ui.field_text[i], Font::Body, text, t.text, Align::Left);
        }
        // Editing, faint bullets stand for the saved password until the box gets focus or text
        // (the native box's cue banner, drawn here while that box is hidden).
        if !c.fields_shown && i == PASSWORD_FIELD && f.editing.is_some() {
            let text = rect(r.left + 11.0, r.top, r.right - r.left - 23.0, FIELD_H);
            c.line(SAVED_PASSWORD, Font::Body, text, t.faint, Align::Left);
        }
        c.control(r, 8.0, Act::Field(i), || label.to_string(), ControlKind::Field, true, None);
        y += FIELD_H;
    }
    // The games it is for: the list shows it only when one of them is chosen (or none is ticked).
    y += 14.0;
    c.line("Tags", Font::Label, rect(EDGE, y, WIDTH - 2.0 * EDGE, 16.0), t.muted, Align::Left);
    y += 16.0 + 6.0;
    let mut x = EDGE;
    for (i, (tag, game, _)) in LAUNCH_TARGETS.iter().enumerate() {
        x = c.tag(x, y, i, tag, game, f.tags.iter().any(|t| t == tag)) + 6.0;
    }
    y += TAG_H;
    if let Some(e) = &f.error {
        y += 14.0;
        y += c.card(EDGE, y, e, true) - 6.0;
    }
    y += 18.0;
    c.footer_band(y);
    // Remove sits apart on the left; it asks for a second click before it does anything.
    if let Some(name) = &f.editing {
        let (label, spoken) = if f.remove_armed {
            ("Remove?".to_string(), format!("Click again to remove \u{201C}{name}\u{201D}"))
        } else {
            ("Remove".to_string(), format!("Remove \u{201C}{name}\u{201D}"))
        };
        c.button(LIST_X, y, &label, spoken, Act::Remove, Btn::Remove(f.remove_armed), Some(Cv::bin));
    }
    c.buttons(y, &[("Cancel", Act::Cancel, Btn::Quiet), ("Save", Act::Save, Btn::Main)]);
    y + FOOT_H
}
