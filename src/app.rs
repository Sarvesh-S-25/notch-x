//! The resident process: one layered window, a frame scheduler that sleeps when nothing
//! moves, and the hover rule that brings the notch down.

use crate::agents::{self, Link, News, Session, State};
use crate::audio::Audio;
use crate::clip::{self, Got, History, What};
use crate::edit::{Did, Edit};
use crate::gfx::{Canvas, Img};
use crate::overlay::Dib;
use crate::projects::{self, Project};
use crate::search::{self, Act, Hit, Look};
use crate::store::{self, Settings};
use crate::sys::{self, Load};
use crate::text::Text;
use crate::util::{self, Say};
use crate::{convert, dnd, media, net, tools};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_MEDIA: u32 = WM_APP + 1;
pub const WM_VOLUME: u32 = WM_APP + 2;
const WM_TRAY: u32 = WM_APP + 4;

const T_POLL: usize = 1;
const T_TRIM: usize = 2;
const T_TIDY: usize = 12;
const T_ALARM: usize = 3;
const T_CLIP: usize = 4;

pub const WIDTH: f32 = 640.0;
/// Room around the panel for its shadow and ears.
const PAD: f32 = 30.0;
/// Half the width of the strip at the top edge that wakes the notch.
const REACH: f32 = 130.0;
/// How far below the edge the small notch floats, and how high it is when nothing is said.
pub const FLOAT: f32 = 6.0;
pub const REST: f32 = 28.0;
/// Between two symbols in the top bar.
pub const TAB: f32 = 34.0;
/// Height of a search result.
pub const ROW: f32 = 40.0;
/// Where the results begin on the search page, and how high a line of an answer is.
pub const LIST: f32 = 128.0;
pub const LINE: f32 = 19.0;
pub const ASK_WIDTH: f32 = 520.0;
pub const VOICE_WIDTH: f32 = 492.0;
pub const VOICE_ROOM: f32 = 8.0 * LINE;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Hidden,
    /// The thin line that fills up while the mouse rests at the edge.
    Hint,
    Pill,
    Open,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Page {
    Home,
    Shelf,
    Tools,
    Clip,
    Timer,
    Notes,
    Projects,
    System,
    Agents,
    Settings,
    Search,
    Disk,
    Voice,
    Phone,
    Files,
}

pub const TABS: [(Page, char, &str); 10] = [
    (Page::Home, '\u{E80F}', "Home"),
    (Page::Shelf, '\u{E7B8}', "Shelf"),
    (Page::Files, '\u{EC50}', "Files"),
    (Page::Tools, '\u{E90F}', "Tools"),
    (Page::Clip, '\u{F0E3}', "Clipboard"),
    (Page::Timer, '\u{E916}', "Timer"),
    (Page::Notes, '\u{E70B}', "Notes"),
    (Page::Projects, '\u{F168}', "Projects"),
    (Page::System, '\u{E9D9}', "System"),
    (Page::Agents, '\u{E99A}', "Agents"),
];

/// Everything that can be clicked or dragged.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Id {
    Tab(Page),
    Pin,
    Play,
    Next,
    Prev,
    Shuffle,
    Repeat,
    Seek,
    Volume,
    Mute,
    Bright,
    Lyrics,
    Player,
    Launch(u8),
    Month(i8),
    Tile(usize),
    TileX(usize),
    Convert,
    To(usize),
    ShelfCopy,
    ShelfClear,
    ShelfShow,
    Tool(u8),
    Swatch(usize),
    Clip(usize),
    ClipPin(usize),
    ClipX(usize),
    ClipPaste(usize),
    ClipClear,
    Preset(u32),
    TimerMode(u8),
    Start,
    Reset,
    Field(Field),
    Todo(usize),
    TodoX(usize),
    TodoClear,
    Plan(usize),
    PlanNext(usize),
    PlanNew,
    PlanBack,
    PlanIs(u8),
    PlanGone,
    Toggle(u8),
    Dwell,
    PillMode(u8),
    Task(usize),
    TaskSort(bool),
    TaskAll(bool),
    TaskClose,
    TaskEnd,
    TaskNone,
    Agent(usize),
    AgentX(usize),
    AgentCmd,
    Link(usize),
    Alerts,
    Look(Look),
    HitIn(usize),
    HitPath(usize),
    Allow,
    Deny,
    Mic,
    PhoneOn,
    PhoneOff,
    PhoneForget,
    PhoneYes,
    PhoneNo,
    PhoneAlways,
    PhoneOpen,
    VoiceGet,
    VoiceCopy,
    VoiceNote,
    VoiceClear,
    Disk,
    DiskRow(usize),
    DiskShow(usize),
    DiskBin(usize),
    DiskUp,
    DiskOpen,
    FileRow(usize),
    FileShow(usize),
    FileKeep(usize),
    FileUp,
    FileOpen,
    AgentAsk(usize),
    Asker,
    ChatCopy,
    ChatNew,
    ChatStop,
    WallPick,
    WallOff,
    Updates,
    UpdateNow,
    Theme(u8),
    Mix(usize),
    Hit(usize),
    Body,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Field {
    Search,
    Note,
    Todo,
    /// The name and the notes of the project that is open.
    Name,
    Plan,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Toast {
    Track,
    Volume,
    Shot(String),
    Alarm(String),
    Say(char, String, u32),
    Agent(News),
    Answer(String),
    /// A phone asks whether it may send.
    Phone(crate::phone::Ask),
    /// Files from a phone: from whom, and which.
    Got(String, Vec<String>),
    Link(String, String),
}

/// A damped spring, advanced in small fixed steps so it looks the same at any frame rate.
#[derive(Clone, Copy)]
pub struct Spring {
    pub x: f32,
    v: f32,
    pub to: f32,
}

impl Spring {
    pub fn at(x: f32) -> Self {
        Spring { x, v: 0.0, to: x }
    }
    fn pull(&mut self, dt: f32, response: f32, damping: f32) {
        let w = std::f32::consts::TAU / response;
        let n = (dt / 0.002).ceil().max(1.0);
        let h = dt / n;
        for _ in 0..n as i32 {
            let a = w * w * (self.to - self.x) - 2.0 * damping * w * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
    }
    /// For lengths in pixels: true until it has come to rest.
    fn step(&mut self, dt: f32, response: f32, damping: f32) -> bool {
        self.pull(dt, response, damping);
        if (self.to - self.x).abs() < 0.12 && self.v.abs() < 3.0 {
            self.x = self.to;
            self.v = 0.0;
            return false;
        }
        true
    }
}

pub struct Zone {
    pub id: Id,
    pub r: [f32; 4],
}

#[derive(Clone, Copy, PartialEq)]
pub enum Clock {
    Timer,
    Pomodoro,
    Stopwatch,
}

pub struct Timer {
    pub kind: Clock,
    pub total: u32,
    pub end: Option<Instant>,
    pub left: Duration,
    /// Finished focus rounds, and whether this is a break.
    pub rounds: u32,
    pub rest: bool,
    pub since: Option<Instant>,
    pub ran: Duration,
}

impl Timer {
    pub fn left(&self) -> Duration {
        self.end.map_or(self.left, |e| e.saturating_duration_since(Instant::now()))
    }
    pub fn stopwatch(&self) -> Duration {
        self.ran + self.since.map_or(Duration::ZERO, |s| s.elapsed())
    }
}

pub enum Pic {
    Asked,
    Got(Rc<Img>),
}

pub struct App {
    pub hwnd: HWND,
    dib: Option<Dib>,
    pub text: Rc<Text>,
    pub scale: f32,
    /// Centre-top of the screen the notch is on.
    origin: (i32, i32),
    pub mode: Mode,
    pub page: Page,
    pub prev_page: Page,
    /// 0 to 1 while one page slides out for the next.
    pub slide: Spring,
    /// The page is ready and drawn once, waiting for the panel to open.
    warm: bool,
    pub w: Spring,
    pub h: Spring,
    /// Distance from the top edge of the screen.
    pub gap: Spring,
    /// The mouse is on the small notch, which grows a little to say so.
    pub over: bool,
    /// Something was open or shown, and its memory hasn't been given back yet.
    heavy: bool,
    /// Out of the way of a screenshot since then.
    away: Option<Instant>,
    pub tab_x: Spring,
    pub pinned: bool,
    pub toast: Option<(Toast, Instant)>,
    pub mouse: (f32, f32),
    pub zones: Vec<Zone>,
    pub hover: HashMap<Id, f32>,
    pub hot: Option<Id>,
    pub press: Option<(Id, (f32, f32))>,
    dwell: Option<Instant>,
    left_at: Option<Instant>,
    last_frame: Instant,
    pub now: Instant,
    /// Milliseconds until something on screen changes by itself, and where.
    ambient: Option<(u32, [f32; 4])>,
    pub busy: bool,
    full: bool,
    due: Option<Instant>,
    pub set: Settings,
    pub media: Option<media::Snap>,
    media_tx: Sender<media::Cmd>,
    pub audio: Option<Audio>,
    pub mixer: Vec<crate::audio::AppVol>,
    mixer_at: Option<Instant>,
    pub level: f32,
    pub bars: [f32; 5],
    pub seek_to: Option<(f32, Instant)>,
    pub bright: Option<f32>,
    pub lyrics: Vec<(i64, String)>,
    pub lyrics_for: String,
    pub lyrics_state: u8,
    pub shelf: Vec<String>,
    pub picked: Vec<String>,
    pub offers: Vec<&'static str>,
    pub converting: Option<f32>,
    pub scroll: Spring,
    pub scroll_max: f32,
    pub drag_in: bool,
    pub pics: HashMap<String, Pic>,
    ask: Vec<String>,
    pub clips: History,
    pub timer: Timer,
    pub recording: Option<Instant>,
    pub awake: bool,
    pub mic: Option<bool>,
    pub dark: bool,
    pub autostart: bool,
    pub ffmpeg: bool,
    pub office: bool,
    pub colours: Vec<u32>,
    pub note: Edit,
    pub note_saved: bool,
    pub todo: Edit,
    pub todos: Vec<(bool, String)>,
    pub projects: Vec<Project>,
    pub projects_saved: bool,
    /// The one that is open, instead of the blocks.
    pub plan: Option<usize>,
    pub plan_name: Edit,
    pub plan_note: Edit,
    pub plan_sure: Option<Instant>,
    pub query: Edit,
    pub hits: Vec<Hit>,
    pub sel: usize,
    apps: Vec<(String, String)>,
    pub focus: Option<Field>,
    pub blink: Instant,
    before: HWND,
    pub load: Load,
    /// Names of the apps picked in the task list, how it is sorted and what it shows.
    pub tasks: Vec<String>,
    pub by_cpu: bool,
    pub all_tasks: bool,
    /// When "End" was pressed for the first time; the second press does it.
    pub sure: Option<Instant>,
    /// The order the list is shown in. It holds still while the mouse is on it.
    pub order: Vec<String>,
    pub task_note: Option<(String, Instant)>,
    pub agents: Vec<Session>,
    /// Sessions that ended just now.
    gone: Vec<(String, String, Instant)>,
    pub links: [Link; 4],
    /// What the search page looks for.
    pub look: Look,
    pub chat: crate::ask::Chat,
    /// When something was copied by a button that says so.
    pub copied: Option<Instant>,
    pub found: Vec<Hit>,
    pub disk: crate::disk::Disk,
    pub files: crate::files::Files,
    /// Where something was just copied.
    pub flash: Option<((f32, f32), Instant)>,
    pub voice: crate::voice::Voice,
    pub phone: crate::phone::Phone,
    pub update: crate::update::Update,
    pub start: Instant,
    /// The visible part of a list while it is drawn: rows can't be clicked beyond it.
    pub view: Option<[f32; 4]>,
    load_at: Option<Instant>,
    pub month: i32,
    pub weather: Option<String>,
    pub keys_failed: Vec<&'static str>,
    pub battery: Option<(u8, bool)>,
    drop: Option<IDropTarget>,
    seen_track: String,
    poll_ms: u32,
    tray_msg: u32,
}

struct Slot(UnsafeCell<Option<Box<App>>>);
// Only ever touched from the window's own thread.
unsafe impl Sync for Slot {}
static APP: Slot = Slot(UnsafeCell::new(None));
static DRAGGING: AtomicBool = AtomicBool::new(false);

fn app() -> Option<&'static mut App> {
    unsafe { (*APP.0.get()).as_deref_mut() }
}

pub fn dragging_out() -> bool {
    DRAGGING.load(Ordering::Relaxed)
}
pub fn drag_hover(on: bool) {
    if let Some(a) = app() {
        a.drag_in = on;
        if on {
            a.open(Page::Shelf);
        }
        a.touch();
    }
}
pub fn dropped(files: Vec<String>) {
    if let Some(a) = app() {
        a.shelve(files);
    }
}
/// Called from inside the drag loop, where our own message loop isn't running.
pub fn drag_tick() {
    if let Some(a) = app() {
        a.poll();
        if a.pending() {
            a.frame();
        }
    }
}

const KEYS: [(i32, HOT_KEY_MODIFIERS, u16, &str, &str); 9] = [
    (1, MOD_ALT, 0x20, "Alt+Space", "search"),
    (2, HOT_KEY_MODIFIERS(3), 0x4E, "Ctrl+Alt+N", "open"),
    (3, HOT_KEY_MODIFIERS(3), 0x53, "Ctrl+Alt+S", "snip"),
    (4, HOT_KEY_MODIFIERS(3), 0x54, "Ctrl+Alt+T", "ocr"),
    (5, HOT_KEY_MODIFIERS(3), 0x43, "Ctrl+Alt+C", "pick"),
    (6, HOT_KEY_MODIFIERS(3), 0x44, "Ctrl+Alt+D", "draw"),
    (7, HOT_KEY_MODIFIERS(3), 0x56, "Ctrl+Alt+V", "page clip"),
    (8, HOT_KEY_MODIFIERS(3), 0x46, "Ctrl+Alt+F", "page shelf"),
    (9, HOT_KEY_MODIFIERS(3), 0x4D, "Ctrl+Alt+M", "dictate"),
];
pub const KEY_NAMES: [(&str, &str); 9] = [
    ("Alt+Space", "Search"), ("Ctrl+Alt+N", "Open notch"), ("Ctrl+Alt+S", "Screenshot"), ("Ctrl+Alt+T", "Copy text"),
    ("Ctrl+Alt+C", "Pick colour"), ("Ctrl+Alt+D", "Draw"), ("Ctrl+Alt+V", "Clipboard"), ("Ctrl+Alt+F", "File shelf"), ("Ctrl+Alt+M", "Speak"),
];

impl App {
    /// Something changed: draw everything on the next frame.
    pub fn touch(&mut self) {
        self.full = true;
        self.due = Some(Instant::now());
    }
    /// Ask for another frame within `ms`, for just this part of the panel.
    pub fn again(&mut self, ms: u32, r: [f32; 4]) {
        self.ambient = Some(match self.ambient {
            None => (ms, r),
            Some((m, a)) => {
                let (x, y) = (a[0].min(r[0]), a[1].min(r[1]));
                (m.min(ms), [x, y, (a[0] + a[2]).max(r[0] + r[2]) - x, (a[1] + a[3]).max(r[1] + r[3]) - y])
            }
        });
    }
    fn pending(&self) -> bool {
        self.due.is_some_and(|d| d <= Instant::now())
    }
    pub fn tx(&self, c: media::Cmd) {
        let _ = self.media_tx.send(c);
    }

    pub fn open_height(&self, p: Page) -> f32 {
        match p {
            Page::Home => 214.0,
            Page::Shelf => if self.offers.is_empty() && self.converting.is_none() { 194.0 } else { 244.0 },
            Page::Tools => if self.colours.is_empty() { 210.0 } else { 246.0 },
            Page::Clip => 306.0,
            Page::Timer => 204.0,
            Page::Notes => 296.0,
            Page::Projects if self.plan.is_some() => 296.0,
            Page::Projects => 86.0 + self.projects.len().div_ceil(3).clamp(1, 3) as f32 * 68.0,
            Page::System => if self.mixer.is_empty() { 344.0 } else { 402.0 },
            Page::Agents => 134.0 + self.agents.len().clamp(1, 4) as f32 * 52.0,
            Page::Settings => 427.0,
            Page::Disk => 392.0,
            Page::Files => 332.0,
            Page::Voice => 268.0,
            Page::Phone => 244.0,
            Page::Search => LIST + if self.look == Look::Ask { self.chat_height() } else if self.hits.is_empty() { 34.0 } else { self.hits.len().min(6) as f32 * ROW + 6.0 },
        }
    }

    pub fn pill_width(&self) -> f32 {
        match self.toast.as_ref().map(|t| &t.0) {
            Some(Toast::Track) => 330.0,
            Some(Toast::Shot(_)) => 300.0,
            Some(Toast::Got(..) | Toast::Link(..)) => 380.0,
            Some(Toast::Phone(_)) => ASK_WIDTH,
            Some(Toast::Agent(n)) if n.reply != 0 => ASK_WIDTH,
            Some(Toast::Agent(_) | Toast::Answer(_)) => 420.0,
            Some(Toast::Volume) => 240.0,
            Some(Toast::Say(_, s, _) | Toast::Alarm(s)) => {
                let cv = Canvas::new(std::ptr::null_mut(), 0, 0, self.scale);
                (self.text.size(&cv, s, crate::text::st(13.5, crate::text::SEMI)).0 + 84.0).clamp(150.0, 520.0)
            }
            None if self.recording.is_some() => 158.0,
            None if self.voice.busy() => 440.0,
            None if self.phone.load.is_some() || self.timer.end.is_some() => 150.0,
            None if self.media.as_ref().is_some_and(|m| m.playing) => 160.0,
            None => 100.0,
        }
    }

    /// The whole question, line by line.
    pub fn asked(&self, n: &News) -> Vec<String> {
        self.text.lines(&n.text, crate::text::st(12.5, crate::text::REG).wrap(ASK_WIDTH - 80.0, 90_000.0), self.scale)
    }

    /// What the phone wants to send, line by line.
    pub fn phone_asks(&self, q: &crate::phone::Ask) -> Vec<String> {
        self.text.lines(&q.what, crate::text::st(12.5, crate::text::REG).wrap(ASK_WIDTH - 80.0, 90_000.0), self.scale)
    }

    pub fn pill_height(&self) -> f32 {
        match self.toast.as_ref().map(|t| &t.0) {
            Some(Toast::Shot(_) | Toast::Got(..)) => 62.0,
            Some(Toast::Link(..)) => 54.0,
            Some(Toast::Phone(q)) => 78.0 + self.phone_asks(q).len() as f32 * 17.0,
            Some(Toast::Agent(n)) if n.reply != 0 => 78.0 + self.asked(n).len() as f32 * 17.0,
            Some(Toast::Track | Toast::Alarm(_) | Toast::Agent(_) | Toast::Answer(_)) => 54.0,
            None if self.voice.busy() && self.recording.is_none() => 42.0,
            None => REST,
            _ => 34.0,
        }
    }

    pub fn retarget(&mut self) {
        let (w, h) = match self.mode {
            Mode::Hidden => (100.0, 0.0),
            Mode::Hint => (170.0, 5.0),
            Mode::Pill if self.over => (self.pill_width() + 10.0, self.pill_height() + 3.0),
            Mode::Pill => (self.pill_width(), self.pill_height()),
            Mode::Open => (WIDTH, self.open_height(self.page)),
        };
        let gap = if self.mode == Mode::Pill { FLOAT } else { 0.0 };
        if self.w.to != w || self.h.to != h || self.gap.to != gap {
            self.gap.to = gap;
            self.w.to = w;
            self.h.to = h;
            self.touch();
        }
    }

    /// What the notch rests as when nobody is using it.
    fn rest(&self) -> Mode {
        if self.toast.is_some() {
            return Mode::Pill;
        }
        let busy = self.recording.is_some() || self.timer.end.is_some();
        match self.set.pill {
            // Stopping a recording must always be possible.
            _ if self.recording.is_some() || self.voice.busy() => Mode::Pill,
            _ if self.aside() => Mode::Hidden,
            1 | 2 if self.phone.load.is_some() && !self.quiet() => Mode::Pill,
            1 if busy && !self.quiet() => Mode::Pill,
            2 if !self.quiet() => Mode::Pill,
            _ => Mode::Hidden,
        }
    }
    /// A screenshot is being taken or somebody draws on the screen: the notch has no place there.
    fn aside(&self) -> bool {
        self.away.is_some_and(|t| t.elapsed().as_millis() < 1200 || unsafe { FindWindowW(w!("NotchOverlay"), None).is_ok() || FindWindowW(w!("NotchDraw"), None).is_ok() })
    }
    fn quiet(&self) -> bool {
        self.set.quiet_fullscreen && sys::fullscreen()
    }

    /// Comes down on whichever screen the mouse is on. Nothing changes if it is there already.
    fn place(&mut self) {
        let (r, s) = crate::overlay::monitor_at_cursor();
        let to = ((r.left + r.right) / 2, r.top);
        if to != self.origin || s != self.scale || self.mode == Mode::Hidden {
            self.h = Spring::at(0.0);
            self.w = Spring::at(100.0);
            self.gap = Spring::at(0.0);
        }
        self.origin = to;
        if s != self.scale {
            self.scale = s;
            self.text.forget();
            self.pics.clear();
        }
    }

    fn set_mode(&mut self, m: Mode) {
        if self.mode == m {
            self.retarget();
            return;
        }
        if self.mode == Mode::Hidden {
            self.place();
            self.last_frame = Instant::now();
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_TRIM);
            }
        }
        self.mode = m;
        self.left_at = None;
        self.over = false;
        self.heavy |= m == Mode::Open;
        if !matches!(m, Mode::Hint | Mode::Open) {
            self.warm = false;
        }
        self.retarget();
        self.touch();
        self.pace();
    }

    /// How often the mouse is looked at: ten times a second at rest.
    fn pace(&mut self) {
        let ms = match self.mode {
            Mode::Hidden if self.dwell.is_none() => 100,
            Mode::Hidden | Mode::Hint => 15,
            Mode::Pill => 60,
            Mode::Open => 40,
        };
        if ms != self.poll_ms {
            self.poll_ms = ms;
            unsafe {
                SetCoalescableTimer(Some(self.hwnd), T_POLL, ms, None, if ms == 100 { 30 } else { TIMERV_DEFAULT_COALESCING });
            }
        }
    }

    pub fn open(&mut self, p: Page) {
        if self.mode != Mode::Open {
            if !std::mem::take(&mut self.warm) || self.page != p {
                self.begin(p);
            }
            if self.toast.as_ref().is_some_and(|t| !matches!(t.0, Toast::Alarm(_) | Toast::Phone(_))) {
                self.toast = None;
            }
            self.set_mode(Mode::Open);
        } else {
            self.go(p);
        }
    }

    fn begin(&mut self, p: Page) {
        self.battery = sys::battery();
        self.page = p;
        self.prev_page = p;
        self.slide = Spring::at(1.0);
        self.tab_x = Spring::at(self.tab_at(p));
        self.enter(p);
    }

    pub fn tab_at(&self, p: Page) -> f32 {
        let p = if p == Page::Disk { Page::System } else { p };
        TABS.iter().position(|t| t.0 == p).map_or(-60.0, |i| 14.0 + i as f32 * TAB)
    }

    pub fn go(&mut self, p: Page) {
        if self.page == p {
            return;
        }
        self.leave_page();
        self.prev_page = self.page;
        self.page = p;
        self.slide = Spring { x: 0.0, v: 0.0, to: 1.0 };
        self.tab_x.to = self.tab_at(p);
        self.enter(p);
        self.retarget();
        self.touch();
        unsafe { SetCoalescableTimer(Some(self.hwnd), T_TIDY, 900, None, 300) };
    }

    /// A moment after changing pages: gives back what only the page before needed.
    fn tidy(&mut self) {
        let need = ((self.open_height(self.page) + PAD + 24.0) * self.scale).ceil() as i32;
        if self.mode == Mode::Open && self.slide.x >= 1.0 && self.dib.as_ref().is_some_and(|d| d.h > need + need / 8) {
            // Rows below the page keep their memory for as long as the picture lives.
            self.dib = None;
            self.prev_page = self.page;
            self.touch();
        }
        self.text.prune();
        sys::tidy();
        // What was needed once, while the page was being built, can go too.
        sys::trim();
    }

    fn leave_page(&mut self) {
        self.save_note();
        self.focus = None;
        self.offers.clear();
        self.pics = HashMap::new();
        if self.page == Page::Search {
            search::cancel_files();
            self.apps = vec![];
            self.hits.clear();
            self.found.clear();
            self.look = Look::All;
        }
        if self.page == Page::Projects {
            // Back where it was next time, unless there was nothing in it.
            let i = self.plan.filter(|i| self.projects.get(*i).is_some_and(|p| !p.empty()));
            self.plan_open(i);
        }
        if self.page == Page::Disk {
            self.disk.leave();
        }
        if self.page == Page::Files {
            self.files.leave();
        }
        if self.page == Page::System {
            self.mixer.clear();
            // Starting afresh next time: an average over hours would say nothing.
            self.load = Load::default();
            self.load_at = None;
            self.tasks.clear();
            self.order.clear();
            self.sure = None;
            self.task_note = None;
        }
    }

    fn enter(&mut self, p: Page) {
        self.scroll = Spring::at(0.0);
        self.scroll_max = 0.0;
        match p {
            Page::Home => {
                self.month = 0;
                if self.audio.is_none() {
                    self.audio = Audio::new(self.set.hud.then_some(self.hwnd));
                }
                self.bright = sys::brightness();
                self.need_lyrics();
                if !self.set.city.is_empty() {
                    self.weather = std::fs::read_to_string(net::weather_path()).ok();
                    if net::stale(&net::weather_path(), 1) {
                        util::helper(&["--weather", &self.set.city]);
                    }
                }
            }
            Page::Shelf => {
                let n = self.shelf.len();
                self.shelf.retain(|f| std::path::Path::new(f).exists());
                self.picked.retain(|p| self.shelf.contains(p));
                if n != self.shelf.len() {
                    self.save_shelf();
                }
            }
            Page::Tools => {
                self.dark = sys::dark();
                self.mic = crate::audio::mic(false);
                self.ffmpeg = tools::ffmpeg().is_some();
            }
            Page::Settings => self.autostart = sys::autostart(),
            Page::Agents => {
                self.agents.retain(Session::fresh);
                self.links = std::array::from_fn(|i| agents::link(agents::KNOWN[i].0));
            }
            Page::Voice => {
                self.voice.look();
                self.mic = crate::audio::mic(false);
                self.voice_lines();
            }
            Page::Phone => self.phone.look(),
            Page::Files => {
                let at = std::mem::take(&mut self.files.at);
                self.files.look(&at);
            }
            Page::Disk => {
                let c = std::env::var("SystemDrive").unwrap_or("C:".into());
                self.disk.look(&(c + "\\"));
            }
            Page::System => {
                if self.audio.is_none() {
                    self.audio = Audio::new(self.set.hud.then_some(self.hwnd));
                }
                self.sample();
            }
            Page::Search => {
                self.query.set("");
                self.sel = 0;
                self.apps = search::load_apps();
                if net::stale(&search::apps_path(), 6) {
                    util::helper(&["--apps"]);
                }
                if self.look != Look::All {
                    self.look_for_files();
                }
            }
            _ => {}
        }
    }

    pub fn close(&mut self) {
        if self.mode != Mode::Open {
            return;
        }
        self.leave_page();
        self.pinned = false;
        self.press = None;
        self.dwell = None;
        self.give_back_focus();
        let m = self.rest();
        self.set_mode(m);
    }

    pub fn give_back_focus(&mut self) {
        unsafe {
            if GetForegroundWindow() == self.hwnd && !self.before.is_invalid() {
                let _ = SetForegroundWindow(self.before);
            }
        }
        self.focus = None;
    }

    pub fn take_focus(&mut self, f: Field) {
        unsafe {
            let front = GetForegroundWindow();
            if front != self.hwnd && !staged() {
                self.before = front;
                if !SetForegroundWindow(self.hwnd).as_bool() || GetForegroundWindow() != self.hwnd {
                    // Windows lets the program that had the last input come forward; an unassigned key counts.
                    let k = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: KEYEVENTF_KEYUP, ..Default::default() } } };
                    SendInput(&[k], size_of::<INPUT>() as i32);
                    let _ = SetForegroundWindow(self.hwnd);
                }
                let _ = SetFocus(Some(self.hwnd));
            }
        }
        self.focus = Some(f);
        self.blink = Instant::now();
        self.touch();
    }

    pub fn show_toast(&mut self, t: Toast) {
        // An alarm isn't brushed aside by a passing message.
        if self.toast.as_ref().is_some_and(|x| matches!(x.0, Toast::Alarm(_))) && !matches!(t, Toast::Alarm(_)) {
            return;
        }
        // Nor is a question that is still open.
        if self.asked_by_phone() && !matches!(t, Toast::Phone(_) | Toast::Alarm(_)) {
            return;
        }
        self.toast = Some((t, Instant::now()));
        self.over = false;
        self.heavy = true;
        if self.mode != Mode::Open {
            self.set_mode(Mode::Pill);
        }
        self.touch();
    }

    fn toast_life(t: &Toast) -> u64 {
        match t {
            Toast::Volume => 1300,
            Toast::Answer(_) => 9000,
            Toast::Track => 3200,
            Toast::Shot(_) => 5000,
            Toast::Got(..) | Toast::Link(..) => 9000,
            // The phone itself says when it is over.
            Toast::Phone(_) => crate::phone::PATIENCE * 1000 + 2000,
            Toast::Alarm(_) => 30_000,
            Toast::Say(..) => 2600,
            // Somebody is waiting for an answer, so it stays a while.
            Toast::Agent(n) if n.reply != 0 => 45_000,
            Toast::Agent(n) => match n.state { State::Ask => 20_000, State::Info => 4500, _ => 8000 },
        }
    }

    pub fn inside(&self, m: f32) -> bool {
        let (x, y) = self.mouse;
        x >= -m && x <= self.w.x + m && y >= -40.0 && y <= self.h.x + m
    }

    /// Looks at the mouse and decides whether to come down, stay or leave.
    fn poll(&mut self) {
        if self.voice.lost() {
            self.show_toast(Toast::Say('\u{E720}', "Speech to text stopped by itself".into(), 0xffff9f0a));
            self.touch();
        }
        if self.set.update && self.update.due() {
            self.update.look();
        }
        if self.set.update && matches!(self.mode, Mode::Hidden | Mode::Pill) && self.nothing_to_lose() && self.update.may_run() {
            self.update.run();
        }
        if self.phone.lost() {
            let m = if self.mode == Mode::Open { Mode::Open } else { self.rest() };
            self.set_mode(m);
            self.touch();
        }
        if self.away.is_some() && !self.aside() {
            self.away = None;
        }
        let Some((p, down)) = cursor() else { return };
        let now = Instant::now();
        let edge = |reach: f32| {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let ok = unsafe { GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool();
            let r = mi.rcMonitor;
            // The screen's own size stands in for its scale, so this stays one cheap call.
            let half = (reach * (self.scale.max(1.0))) as i32;
            ok && p.y - r.top <= if down { 6 } else { 1 } && (p.x - (r.left + r.right) / 2).abs() <= half
        };
        if self.toast.as_ref().is_some_and(|(t, at)| at.elapsed().as_millis() as u64 > Self::toast_life(t)) && !(self.mode == Mode::Pill && self.inside(4.0)) {
            // Nobody answered here, so the agent asks in its own window.
            if let Some((Toast::Agent(n), _)) = &self.toast {
                if agents::waiting(n) {
                    agents::reply(n.reply, None);
                }
            }
            self.toast = None;
        }
        self.mouse = ((p.x - self.origin.0) as f32 / self.scale + self.w.x * 0.5, (p.y - self.origin.1) as f32 / self.scale - self.gap.x);
        let at_edge = self.mode != Mode::Open && edge(REACH);
        match self.mode {
            Mode::Hidden | Mode::Hint => {
                if at_edge && !(down && moving_window()) {
                    let t = *self.dwell.get_or_insert(now);
                    let need = if down { 260 } else { self.set.dwell_ms as u128 };
                    let gone = t.elapsed().as_millis();
                    if gone >= need {
                        self.dwell = None;
                        let page = if down { Page::Shelf } else { self.home_page() };
                        self.open(page);
                    } else if gone > (need / 4).min(300) && self.mode == Mode::Hidden {
                        self.set_mode(Mode::Hint);
                    } else if self.mode == Mode::Hint {
                        // Once the line has settled, and with time to spare before the panel comes.
                        if !self.warm && !down && gone > 450.min(need / 2) && self.h.x == self.h.to {
                            self.warm_up();
                        }
                        self.touch();
                    }
                } else {
                    self.dwell = None;
                    let m = self.rest();
                    self.set_mode(m);
                }
            }
            Mode::Pill => {
                let grab = matches!(self.toast, Some((Toast::Shot(_) | Toast::Got(..), _))) && down;
                let inside = self.inside(0.0);
                let over = inside && self.toast.is_none() && !self.voice.busy();
                if over != self.over {
                    self.over = over;
                    self.retarget();
                }
                if inside && !grab {
                    let t = *self.dwell.get_or_insert(now);
                    // A picture to drag stays put longer before the panel takes over.
                    let need = match self.toast {
                        Some((Toast::Shot(_) | Toast::Got(..), _)) => 1500,
                        Some((Toast::Phone(_), _)) => u128::MAX,
                        Some((Toast::Link(..), _)) => 2500,
                        _ if down => 200,
                        // A question is there to be read and answered; news to be clicked on.
                        Some((Toast::Agent(ref n), _)) if n.reply != 0 => u128::MAX,
                        Some((Toast::Agent(_) | Toast::Answer(_), _)) => 2500,
                        // Long enough to pass over it on the way to something else.
                        _ => self.set.dwell_ms.min(700) as u128,
                    };
                    if t.elapsed().as_millis() > need && self.press.is_none() && !(down && moving_window()) {
                        self.dwell = None;
                        let p = match &self.toast {
                            Some((Toast::Shot(_) | Toast::Got(..), _)) => Page::Shelf,
                            None if self.phone.load.is_some() && !self.voice.busy() => Page::Phone,
                            Some((Toast::Alarm(_), _)) => Page::Timer,
                            _ if down => Page::Shelf,
                            Some((Toast::Agent(_), _)) => Page::Agents,
                            Some((Toast::Answer(_), _)) => return self.run("ask"),
                            _ => self.home_page(),
                        };
                        self.open(p);
                    }
                } else if at_edge && self.toast.is_none() && self.press.is_none() && !(down && moving_window()) {
                    // Beside the small notch, or on another screen, the edge works as it always does.
                    if self.dwell.get_or_insert(now).elapsed().as_millis() >= if down { 260 } else { self.set.dwell_ms as u128 } {
                        self.dwell = None;
                        self.place();
                        let p = if down { Page::Shelf } else { self.home_page() };
                        self.open(p);
                    }
                } else {
                    self.dwell = None;
                    if self.press.is_none() {
                        let m = self.rest();
                        self.set_mode(m);
                    }
                }
            }
            Mode::Open => {
                // Typing holds the panel open only while the keys really come here.
                if self.focus.is_some() && self.blink.elapsed().as_millis() > 700 && !staged() && unsafe { GetForegroundWindow() } != self.hwnd {
                    self.save_note();
                    self.focus = None;
                    self.touch();
                }
                let stay = self.pinned || self.focus.is_some() || self.drag_in || (self.press.is_some() && !dragging_out()) || self.inside(14.0);
                if stay {
                    self.left_at = None;
                } else if self.left_at.get_or_insert(now).elapsed().as_millis() > 420 {
                    self.close();
                }
            }
        }
        // Clicks on the shadow belong to the window underneath.
        let through = !self.inside(0.0) && self.press.is_none();
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            let want = if through { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
            if want != ex {
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, want as i32);
            }
        }
        if through && self.hot.is_some() {
            self.hot = None;
            self.touch();
        }
        self.pace();
    }

    /// Nothing is going on that a restart would cut short.
    fn nothing_to_lose(&self) -> bool {
        self.toast.is_none() && self.recording.is_none() && self.timer.end.is_none() && self.timer.since.is_none() && !self.awake && !self.voice.busy() && !matches!(self.voice.state, crate::voice::State::Load(_)) && self.phone.load.is_none() && self.converting.is_none() && !self.chat.busy && !self.agents.iter().any(|s| s.fresh() && matches!(s.news.state, State::Work | State::Ask)) && !sys::fullscreen()
    }

    fn home_page(&self) -> Page {
        if self.voice.busy() {
            return Page::Voice;
        }
        if self.timer.end.is_some() && self.media.as_ref().is_none_or(|m| !m.playing) { Page::Timer } else { Page::Home }
    }

    pub fn progress(&self) -> f32 {
        self.dwell.map_or(0.0, |t| t.elapsed().as_millis() as f32 / self.set.dwell_ms as f32).clamp(0.0, 1.0)
    }

    // ---- drawing ----

    fn surface(&mut self) -> Option<()> {
        let need = if self.mode == Mode::Open || self.warm || self.h.x > 70.0 { self.open_height(self.page).max(self.open_height(self.prev_page)).max(self.h.x - 10.0) } else { 70.0 };
        let w = ((WIDTH + PAD * 2.0) * self.scale).ceil() as i32;
        // Ten more for the spring, which swings a little past its goal.
        let h = ((need + PAD + 24.0) * self.scale).ceil() as i32;
        if self.dib.as_ref().is_none_or(|d| d.w != w || d.cap < h) {
            // Room for the tallest page at once. Rows cost nothing until they are drawn on.
            self.dib = None;
            self.dib = Dib::new(w, h.max((484.0 * self.scale) as i32)).ok();
            self.dib.as_mut()?.h = 0;
        }
        let d = self.dib.as_mut()?;
        if d.h < h {
            d.h = h;
            self.full = true;
        }
        self.dib.as_ref().map(|_| ())
    }

    fn frame(&mut self) {
        self.now = Instant::now();
        #[cfg(feature = "dev")]
        let gap = self.now.duration_since(self.last_frame).as_micros() as u32;
        let dt = self.now.duration_since(self.last_frame).as_secs_f32().clamp(0.0005, 0.034);
        self.last_frame = self.now;
        let opening = self.h.to > self.h.x;
        let (resp, damp) = if opening { (0.34, 0.80) } else { (0.28, 0.98) };
        let mut moving = self.w.step(dt, resp, damp);
        moving |= self.h.step(dt, resp, damp);
        moving |= self.gap.step(dt, resp, 1.0);
        self.slide.pull(dt, 0.30, 1.0);
        moving |= self.tab_x.step(dt, 0.30, 0.82);
        moving |= self.scroll.step(dt, 0.24, 1.0);
        self.slide.x = self.slide.x.clamp(0.0, 1.0);
        // The slide spring works in 0..1, far below the pixel thresholds above.
        if (1.0 - self.slide.x).abs() < 0.004 {
            self.slide = Spring::at(1.0);
        } else {
            moving = true;
        }
        self.h.x = self.h.x.max(0.0);
        let mut settle = false;
        for (id, v) in self.hover.iter_mut() {
            let to = if self.hot == Some(*id) { 1.0 } else { 0.0 };
            let k = 1.0 - (-dt * if to > *v { 26.0 } else { 14.0 }).exp();
            *v += (to - *v) * k;
            if (to - *v).abs() < 0.01 {
                *v = to;
            } else {
                settle = true;
            }
        }
        self.hover.retain(|id, v| *v > 0.0 || self.hot == Some(*id));
        if self.mode == Mode::Hidden && self.h.x < 0.6 && !moving {
            self.sleep();
            return;
        }
        if self.surface().is_none() {
            return;
        }
        let whole = std::mem::take(&mut self.full) || moving || settle;
        let part = self.ambient.take();
        let d = self.dib.take().unwrap();
        let mut cv = Canvas::new(d.px, d.w, d.h, self.scale);
        let mut r = RECT { left: 0, top: 0, right: d.w, bottom: d.h };
        let left = (d.w as f32 / self.scale - self.w.x) * 0.5;
        if let (false, Some((_, a))) = (whole, part) {
            cv.ox = left;
            cv.push_clip(a[0] - 1.0, a[1] - 1.0, a[2] + 2.0, a[3] + 2.0);
            cv.ox = 0.0;
            r = RECT { left: cv.clip[0], top: cv.clip[1], right: cv.clip[2], bottom: cv.clip[3] };
        }
        self.busy = false;
        if r.right > r.left && r.bottom > r.top {
            cv.clear();
            self.zones.clear();
            self.draw(&mut cv, left);
            #[cfg(feature = "dev")]
            dev::DRAWN.store(self.now.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
            self.present(&d, r);
        }
        self.dib = Some(d);
        #[cfg(feature = "dev")]
        dev::FRAMES.lock().unwrap().push((self.now.elapsed().as_micros() as u32, gap, dev::DRAWN.load(std::sync::atomic::Ordering::Relaxed)));
        if !self.ask.is_empty() {
            let all = std::mem::take(&mut self.ask);
            let mut sizes: Vec<u32> = all.iter().map(|i| self.pic_px(i)).collect();
            sizes.dedup();
            for px in sizes {
                let mut args = vec!["--thumbs".to_string(), px.to_string()];
                args.extend(all.iter().filter(|i| self.pic_px(i) == px).cloned());
                util::helper(&args.iter().map(String::as_str).collect::<Vec<_>>());
            }
        }
        self.due = if moving || settle || self.busy {
            self.full = true;
            Some(self.now)
        } else {
            self.ambient.map(|(ms, _)| self.now + Duration::from_millis(ms as u64))
        };
        if self.heavy && self.mode == Mode::Pill && !moving && self.toast.is_none() {
            self.lighten();
        }
    }

    fn present(&self, d: &Dib, r: RECT) {
        unsafe {
            let size = SIZE { cx: d.w, cy: d.h };
            let dst = POINT { x: self.origin.0 - d.w / 2, y: self.origin.1 + (self.gap.x * self.scale).round() as i32 };
            let src = POINT::default();
            let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            let u = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, pptDst: &dst, psize: &size, hdcSrc: d.dc, pptSrc: &src, pblend: &bf, dwFlags: ULW_ALPHA, prcDirty: &r, ..Default::default() };
            let _ = UpdateLayeredWindowIndirect(self.hwnd, &u);
            if !IsWindowVisible(self.hwnd).as_bool() {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
    }

    /// While the mouse is still waiting at the edge, prepares the page and draws it once unseen,
    /// so the first frames of the opening have nothing left to load.
    fn warm_up(&mut self) {
        let p = self.home_page();
        self.begin(p);
        self.warm = true;
        if self.surface().is_none() {
            return;
        }
        let d = self.dib.take().unwrap();
        let mut cv = Canvas::new(d.px, d.w, d.h, self.scale);
        self.now = Instant::now();
        self.panel(&mut cv);
        self.zones.clear();
        self.ambient = None;
        self.dib = Some(d);
        self.full = true;
    }

    /// Small again, but still there: what the panel or a message needed can go.
    /// The picture on the screen stays; Windows keeps its own copy of it.
    fn lighten(&mut self) {
        self.heavy = false;
        self.dib = None;
        self.pics = HashMap::new();
        self.mixer = vec![];
        self.load.apps = vec![];
        self.text.forget();
        if !self.set.hud && !self.media.as_ref().is_some_and(|m| m.playing) {
            self.audio = None;
        }
        sys::tidy();
        unsafe {
            SetCoalescableTimer(Some(self.hwnd), T_TRIM, 1500, None, 500);
        }
    }

    /// Out of sight: give everything back.
    fn sleep(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            SetCoalescableTimer(Some(self.hwnd), T_TRIM, 1500, None, 500);
        }
        self.dib = None;
        self.due = None;
        self.ambient = None;
        self.hot = None;
        self.zones = vec![];
        self.hover = HashMap::new();
        self.pics = HashMap::new();
        self.mixer = vec![];
        self.load.apps = vec![];
        self.text.forget();
        if !self.set.hud {
            self.audio = None;
        }
    }

    /// App icons are drawn at half the size of shelf pictures, a quarter of the memory.
    fn pic_px(&self, item: &str) -> u32 {
        ((if item.starts_with("shell:") || [Page::Search, Page::Clip, Page::System].contains(&self.page) { 28.0 } else { 58.0 }) * self.scale) as u32
    }

    /// The picture for a file or app, from the cache or from a helper.
    pub fn pic(&mut self, item: &str) -> Option<Rc<Img>> {
        if let Some(p) = self.pics.get(item) {
            return match p {
                Pic::Got(i) if i.w > 1 => Some(i.clone()),
                _ => None,
            };
        }
        let px = self.pic_px(item);
        match Img::load(&tools::thumb_path(item, px)) {
            Some(i) => {
                let i = Rc::new(i);
                // Long lists would pile up pictures of rows that are out of sight. Those in sight are back at once.
                let held: usize = self.pics.values().map(|p| if let Pic::Got(i) = p { i.px.len() * 4 } else { 0 }).sum();
                let small = self.pic_px(item) < (40.0 * self.scale) as u32;
                if held > if small { 330_000 } else { 900_000 } {
                    self.pics.retain(|_, p| matches!(p, Pic::Asked));
                }
                self.pics.insert(item.into(), Pic::Got(i.clone()));
                (i.w > 1).then_some(i)
            }
            None => {
                self.pics.insert(item.into(), Pic::Asked);
                self.ask.push(item.into());
                None
            }
        }
    }

    // ---- data ----

    pub fn save_shelf(&self) {
        store::write("shelf.txt", &self.shelf.join("\n"));
    }
    pub fn shelve(&mut self, files: Vec<String>) {
        for f in files {
            self.shelf.retain(|x| *x != f);
            self.shelf.insert(0, f);
        }
        self.shelf.truncate(60);
        self.scroll.to = 0.0;
        self.save_shelf();
        self.touch();
    }
    /// The picked files, or all of them when none is picked.
    pub fn chosen(&self) -> Vec<String> {
        let v: Vec<String> = self.shelf.iter().filter(|f| self.picked.contains(f)).cloned().collect();
        if v.is_empty() { self.shelf.clone() } else { v }
    }
    pub fn save_note(&mut self) {
        if !self.note_saved {
            store::write("notes.txt", &self.note.text());
            self.note_saved = true;
        }
        if !self.projects_saved {
            store::write("projects.txt", &projects::write(&self.projects));
            self.projects_saved = true;
        }
    }
    /// Opens a project, or goes back to the blocks. One left without a word is gone again.
    pub fn plan_open(&mut self, i: Option<usize>) {
        self.save_note();
        self.focus = self.focus.filter(|f| !matches!(f, Field::Name | Field::Plan));
        if let Some(k) = self.plan.take().filter(|k| self.projects.get(*k).is_some_and(|p| p.empty())) {
            self.projects.remove(k);
            self.projects_saved = false;
        }
        self.plan_sure = None;
        self.scroll = Spring::at(0.0);
        self.scroll_max = 0.0;
        if let Some(p) = i.and_then(|i| self.projects.get(i)) {
            self.plan_name.set(&p.name);
            self.plan_note.set(&p.note);
            self.plan = i;
        }
        self.retarget();
    }
    pub fn save_todos(&self) {
        store::write("todo.txt", &self.todos.iter().map(|(d, t)| format!("{} {t}", if *d { 'x' } else { '-' })).collect::<Vec<_>>().join("\n"));
    }
    pub fn sample(&mut self) {
        // Usage is the difference between two looks, so the second one comes soon.
        let wait = if self.load.cpu.is_empty() { 300 } else { 950 };
        if self.load_at.is_none_or(|t| t.elapsed().as_millis() >= wait) {
            self.load_at = Some(Instant::now());
            self.load.sample();
        }
        if self.mixer_at.is_none_or(|t| t.elapsed().as_millis() > 4000) || self.mixer.is_empty() {
            self.mixer_at = Some(Instant::now());
            if self.press.is_none() {
                self.mixer = self.audio.as_ref().map(|a| a.apps()).unwrap_or_default();
                self.mixer.truncate(4);
                self.retarget();
            }
        }
    }

    pub fn need_lyrics(&mut self) {
        let Some(m) = self.media.clone().filter(|_| self.set.lyrics) else { return };
        let k = m.key();
        if self.lyrics_for == k && self.lyrics_state != 0 {
            return;
        }
        self.lyrics_for = k;
        self.lyrics.clear();
        match std::fs::read_to_string(net::lyrics_path(&m.title, &m.artist)) {
            Ok(t) => {
                self.lyrics = net::parse_lrc(&t);
                self.lyrics_state = if self.lyrics.is_empty() { 3 } else { 2 };
            }
            Err(_) => {
                self.lyrics_state = 1;
                util::helper(&["--lyrics", &m.title, &m.artist, &m.album, &(m.dur / 1000).to_string()]);
            }
        }
    }

    /// Opens the search page, or changes what it looks for.
    pub fn look_for(&mut self, l: Look) {
        self.found.clear();
        if self.mode == Mode::Open && self.page == Page::Search {
            // The words stay when only the kind changes.
            if l == Look::Ask || self.look == Look::Ask {
                self.query.set("");
            }
            self.look = l;
            self.sel = 0;
            self.scroll = Spring::at(0.0);
            self.look_for_files();
        } else {
            self.open(Page::Search);
            self.look = l;
            self.look_for_files();
        }
        self.take_focus(Field::Search);
        self.retarget();
    }

    pub fn run_copy(&mut self, s: &str) {
        util::copy_text(Some(self.hwnd), s, false);
        self.close();
        let short: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
        self.show_toast(Toast::Say('\u{E73E}', format!("Copied {short}"), 0xff30d158));
    }

    /// Shows a shelf file in its folder. Everything else that can be read can be copied.
    fn right_click(&mut self) {
        if self.mode == Mode::Pill && self.toast.is_none() && !self.voice.busy() {
            // Held, so the panel doesn't come down behind the menu.
            self.press = Some((Id::Body, self.mouse));
            self.tray_menu();
            self.press = None;
            return;
        }
        let (x, y) = self.mouse;
        let id = self.zone(x, y).map(|z| z.id);
        if let Some(Id::Tile(i)) = id {
            if let Some(f) = self.shelf.get(i).cloned() {
                util::reveal(&f);
                self.close();
            }
            return;
        }
        let card = |a: f32, b: f32| (a..b).contains(&y);
        let whole = match (id, self.mode) {
            // Things that show less than there is.
            (_, Mode::Pill) => match &self.toast {
                Some((Toast::Agent(n), _)) => Some(n.text.clone()),
                Some((Toast::Answer(s) | Toast::Alarm(s) | Toast::Say(_, s, _) | Toast::Link(_, s), _)) => Some(s.clone()),
                None if self.voice.busy() => Some(self.voice.all()),
                _ => None,
            },
            (Some(Id::Clip(i)), _) => {
                let Some(w) = self.clips.items.get(i).map(|c| c.what.clone()) else { return };
                self.copy(&w);
                return self.say_copied();
            }
            (Some(Id::DiskRow(i)), _) => self.disk.now.rows.get(i).map(|r| r.path.clone()),
            (Some(Id::FileRow(i)), _) => self.files.path(i),
            (Some(Id::Hit(i)), _) => self.hits.get(i).and_then(|h| match &h.act {
                search::Act::Open(p) if p.get(1..3) == Some(":\\") => Some(p.clone()),
                search::Act::Copy(s) => Some(s.clone()),
                _ => None,
            }),
            (Some(Id::Agent(i)), _) => self.agents.get(i).map(|s| s.news.text.clone()),
            (Some(Id::Field(f)), _) => Some(self.field(f).chosen()),
            _ if self.page == Page::Voice && card(46.0, 46.0 + VOICE_ROOM + 20.0) => Some(self.voice.all()),
            _ if self.page == Page::Search && self.look == Look::Ask && !self.chat.empty() && y > LIST + 24.0 && id.is_none() => Some(self.chat.answer.clone()),
            _ => None,
        };
        let s = whole.filter(|s| !s.trim().is_empty()).or_else(|| {
            // Draws everything once more and looks what is written here.
            let left = PAD + (WIDTH - self.w.x) * 0.5;
            *self.text.aim.borrow_mut() = Some(((x + left) * self.scale, y * self.scale, None));
            self.full = true;
            self.frame();
            self.text.aim.borrow_mut().take().and_then(|a| a.2)
        });
        if let Some(s) = s.filter(|s| !s.trim().is_empty()) {
            util::copy_text(Some(self.hwnd), s.trim_end(), false);
            self.say_copied();
        }
    }

    fn say_copied(&mut self) {
        if self.mode == Mode::Open {
            self.flash = Some((self.mouse, Instant::now()));
        }
        self.touch();
    }

    fn go_open(&mut self, p: Page) {
        if self.mode == Mode::Open {
            self.go(p);
        } else {
            self.open(p);
            self.hold();
        }
    }

    fn voice_news(&mut self, s: &str) -> bool {
        use crate::voice::News;
        let (on, news) = self.voice.told(s);
        let seen = self.mode == Mode::Open && self.page == Page::Voice;
        match news {
            // Only the bars move.
            News::Nothing if self.voice.busy() && (seen || self.mode == Mode::Pill) => self.again(16, if seen { [10.0, 40.0, 84.0, 220.0] } else { [0.0, 0.0, 60.0, 42.0] }),
            News::Nothing if !seen => {}
            News::Nothing => self.touch(),
            News::Text => {
                if seen {
                    self.voice_lines();
                }
                self.touch();
            }
            News::Done => {
                let t = self.voice.text.clone();
                if !t.is_empty() {
                    util::copy_text(Some(self.hwnd), &t, false);
                    self.copied = Some(Instant::now());
                }
                if seen {
                    self.voice_lines();
                } else {
                    let short: String = t.chars().take(60).collect();
                    let (g, s, c) = if t.is_empty() { ('\u{E720}', "No speech was heard".into(), 0xffff9f0a) } else { ('\u{E73E}', format!("Copied {short}"), 0xff30d158) };
                    self.show_toast(Toast::Say(g, s, c));
                }
                let m = if self.mode == Mode::Open { Mode::Open } else { self.rest() };
                self.set_mode(m);
                self.touch();
            }
            News::Got => {
                self.note_if_closed('\u{E720}', "Speech to text is ready");
                self.touch();
            }
            News::Problem => {
                if !seen {
                    let s = self.voice.problem.clone().unwrap_or_default();
                    self.show_toast(Toast::Say('\u{E720}', s, 0xffff9f0a));
                }
                self.touch();
            }
        }
        on
    }

    /// Breaks the text into lines, and stays at the end if it was there.
    pub fn voice_lines(&mut self) {
        let end = self.scroll.to >= self.scroll_max - 1.0;
        let style = crate::text::st(13.5, crate::text::REG).wrap(VOICE_WIDTH, 90_000.0);
        let lines = |s: &str| if s.is_empty() { vec![] } else { self.text.lines(s, style, self.scale) };
        let (firm, all) = (lines(&self.voice.text), lines(&self.voice.all()));
        // A line that is still growing counts as a guess.
        self.voice.firm = firm.iter().zip(&all).take_while(|(a, b)| a == b).count();
        self.voice.lines = all;
        self.scroll_max = (self.voice.lines.len() as f32 * LINE - VOICE_ROOM).max(0.0);
        if end {
            self.scroll.to = self.scroll_max;
        }
    }

    fn chat_height(&self) -> f32 {
        if self.chat.empty() { 68.0 } else { 66.0 + self.chat.lines.len().clamp(1, 11) as f32 * LINE }
    }

    /// The answer has grown: breaks it into lines again.
    fn chat_lines(&mut self) {
        self.chat.lines = self.text.lines(&self.chat.answer, crate::text::st(13.5, crate::text::REG).wrap(592.0, 90_000.0), self.scale);
        self.retarget();
        self.touch();
    }

    pub fn look_for_files(&mut self) {
        // What was found for the shorter word stays until the new answer is there, or the list would jump.
        if self.query.t.is_empty() {
            self.found.clear();
        }
        search::files(&self.query.text(), self.look);
        self.update_hits();
    }

    /// Keeps the chosen row in view.
    fn see_hit(&mut self) {
        let y = self.sel as f32 * ROW;
        self.scroll.to = self.scroll.to.clamp((y - 5.0 * ROW).max(0.0), y);
    }

    pub fn update_hits(&mut self) {
        let q = self.query.text();
        let mut v = vec![];
        if self.look == Look::All {
            v = search::run(&q, &self.apps);
            v.truncate(4);
            // Up to three by name, then as many by contents as there is room for.
            let (names, inside): (Vec<Hit>, Vec<Hit>) = self.found.iter().cloned().partition(|f| f.note.is_empty());
            v.extend(names.into_iter().take(3));
            let room = 6 - v.len().min(6);
            v.extend(inside.into_iter().take(room));
            if !q.trim().is_empty() {
                v.push(search::web(&q));
                let ask = search::ask(&q, &self.set.ask);
                // A sum or a unit has its answer already.
                if crate::ask::question(&q) && !matches!(v.first(), Some(Hit { act: Act::Copy(_), .. })) {
                    v.insert(0, ask);
                } else {
                    v.push(ask);
                }
            }
        } else if self.look != Look::Ask {
            v = self.found.clone();
        }
        self.hits = v;
        self.sel = self.sel.min(self.hits.len().saturating_sub(1));
        self.retarget();
        self.touch();
    }

    pub fn start_timer(&mut self, secs: u32) {
        self.timer.kind = if self.timer.kind == Clock::Stopwatch { Clock::Timer } else { self.timer.kind };
        self.timer.total = secs.max(1);
        self.run_timer(Duration::from_secs(secs.max(1) as u64));
    }
    pub fn run_timer(&mut self, left: Duration) {
        self.timer.end = Some(Instant::now() + left);
        self.timer.left = left;
        unsafe {
            SetTimer(Some(self.hwnd), T_ALARM, left.as_millis() as u32 + 15, None);
        }
        self.touch();
    }
    pub fn pause_timer(&mut self) {
        self.timer.left = self.timer.left();
        self.timer.end = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_ALARM);
        }
        self.touch();
    }
    fn alarm(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_ALARM);
        }
        if self.timer.end.is_none() {
            return;
        }
        let left = self.timer.left();
        if left > Duration::from_millis(30) {
            self.run_timer(left);
            return;
        }
        self.timer.end = None;
        let mut say = format!("{} timer is done", search::clock(self.timer.total));
        if self.timer.kind == Clock::Pomodoro {
            if !self.timer.rest {
                self.timer.rounds += 1;
            }
            self.timer.rest = !self.timer.rest;
            let mins = if !self.timer.rest { 25 } else if self.timer.rounds % 4 == 0 { 15 } else { 5 };
            say = if self.timer.rest { format!("Round {} done. Take {mins} minutes", self.timer.rounds) } else { "Break is over".into() };
            self.timer.total = mins * 60;
        }
        self.timer.left = Duration::from_secs(self.timer.total as u64);
        if self.set.sounds {
            util::helper(&["--sound", "Notification.Reminder"]);
        }
        self.show_toast(Toast::Alarm(say));
    }

    pub fn copy(&mut self, w: &What) {
        match w {
            What::Text(t) => drop(util::copy_text(Some(self.hwnd), t, true)),
            What::Files(f) => drop(util::copy_files(Some(self.hwnd), f)),
            What::Image(p) => drop(util::helper(&["--put-image", p])),
        }
    }

    pub fn paste_front(&mut self) {
        self.give_back_focus();
        let k = |vk: VIRTUAL_KEY, up: bool| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() } } };
        unsafe {
            SendInput(&[k(VK_CONTROL, false), k(VK_V, false), k(VK_V, true), k(VK_CONTROL, true)], size_of::<INPUT>() as i32);
        }
    }

    /// Gets out of the way at once, so the notch isn't in the picture.
    fn vanish(&mut self) {
        self.close();
        self.toast = None;
        if self.recording.is_none() {
            self.mode = Mode::Hidden;
            self.h = Spring::at(0.0);
            self.w = Spring::at(100.0);
            self.gap = Spring::at(0.0);
            self.over = false;
            self.away = Some(Instant::now());
            self.sleep();
            self.pace();
            unsafe {
                let _ = DwmFlush();
            }
        }
    }

    /// The apps that are picked, as they are right now.
    pub fn picked_tasks(&self) -> Vec<sys::Group> {
        self.load.apps.iter().filter(|g| !g.locked && self.tasks.contains(&g.name)).cloned().collect()
    }

    pub fn close_tasks(&mut self) {
        let n: usize = self.picked_tasks().iter().map(sys::close_app).sum();
        self.after_tasks(if n > 0 { "Asked to close. An app may want to save first".into() } else { "Nothing there has a window to close".into() });
    }

    pub fn end_tasks(&mut self) {
        let (mut mem, mut left, mut apps) = (0, vec![], 0);
        for g in self.picked_tasks() {
            let (gone, stay) = sys::end_app(&g);
            if gone > 0 {
                mem += g.mem;
                apps += 1;
            }
            if stay > 0 {
                left.push(g.name);
            }
        }
        self.after_tasks(match (apps, left.first()) {
            (_, Some(n)) => format!("Windows doesn't let {n} be ended without administrator rights"),
            (0, _) => "Already gone".into(),
            (n, _) => format!("Ended {n} app{}, {} free again", if n == 1 { "" } else { "s" }, util::bytes_label(mem)),
        });
    }

    fn after_tasks(&mut self, say: String) {
        self.tasks.clear();
        self.order.clear();
        self.sure = None;
        self.load_at = None;
        self.task_note = Some((say, Instant::now()));
        self.touch();
    }

    /// Named actions, shared by buttons, search and shortcuts.
    pub fn run(&mut self, cmd: &str) {
        let (c, arg) = cmd.split_once(' ').unwrap_or((cmd, ""));
        match c {
            "snip" | "ocr" | "pick" | "draw" | "full" => {
                self.vanish();
                util::helper(&[&format!("--{c}")]);
            }
            "record" => {
                if self.recording.is_some() {
                    self.stop_recording();
                } else if tools::ffmpeg().is_none() {
                    self.show_toast(Toast::Say('\u{E7BA}', "Recording needs ffmpeg: winget install ffmpeg".into(), 0xffff9f0a));
                } else {
                    self.vanish();
                    util::helper(&["--record"]);
                }
            }
            "awake" => {
                self.awake = !self.awake;
                sys::keep_awake(self.awake);
                self.note_if_closed('\u{EC32}', if self.awake { "The screen stays on" } else { "The screen can sleep again" });
            }
            "dark" => {
                self.dark = !sys::dark();
                sys::set_dark(self.dark);
            }
            "mic" => {
                self.mic = crate::audio::mic(true);
                self.note_if_closed('\u{E720}', if self.mic == Some(true) { "Microphone off" } else { "Microphone on" });
            }
            "lock" => {
                self.close();
                unsafe {
                    let _ = windows::Win32::System::Shutdown::LockWorkStation();
                }
            }
            "apple" => {
                util::open(&format!("shell:AppsFolder\\{}", media::APPLE_MUSIC));
                self.close();
            }
            "spotify" => {
                util::open(&format!("shell:AppsFolder\\{}", media::SPOTIFY));
                self.close();
            }
            "phone" => {
                util::open("ms-phone:");
                self.close();
            }
            "wall-choose" => {
                // The dialog belongs to another process; without this it would open behind everything.
                unsafe {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                }
                util::helper(&["--wall-choose"]);
                self.close();
            }
            "wall-off" => self.set_wall(""),
            "atlas" => {
                match util::atlas() {
                    Some(a) => drop(std::process::Command::new(a).spawn()),
                    None => util::open("ms-windows-store://pdp/?productid=9MX95D1GDMR3"),
                }
                self.close();
            }
            "update" => {
                self.go_open(Page::Settings);
                self.update.look();
            }
            "atlas-switch" => {
                self.set.atlas = !self.set.atlas;
                self.set.save();
                util::ATLAS.store(self.set.atlas, Ordering::Relaxed);
                self.close();
                let c = self.accent();
                self.show_toast(Toast::Say('\u{EC50}', match (self.set.atlas, util::atlas().is_some()) {
                    (true, true) => "Folders open in Atlas",
                    (true, false) => "Folders open in Atlas once it is installed",
                    _ => "Folders open in Explorer",
                }.into(), c));
            }
            "dictate" => {
                self.voice.look();
                if self.voice.busy() {
                    self.voice.stop();
                } else if !self.voice.ready || self.mode == Mode::Open {
                    self.go_open(Page::Voice);
                    if self.voice.ready {
                        self.voice.start(self.hwnd);
                    }
                } else {
                    // From another app: a fresh text, and only the small pill, so that app stays in view.
                    self.voice.clear();
                    self.toast = None;
                    self.voice.start(self.hwnd);
                    if self.voice.problem.is_some() {
                        self.go_open(Page::Voice);
                    } else {
                        let m = self.rest();
                        self.set_mode(m);
                    }
                }
            }
            "docs" => self.look_for(Look::Docs),
            "files" => self.look_for(Look::Files),
            "folders" => self.look_for(Look::Folders),
            "ask" => {
                if !crate::ask::there(&self.set.ask) {
                    let other = if self.set.ask == "codex" { "claude" } else { "codex" };
                    if crate::ask::there(other) {
                        self.set.ask = other.into();
                    }
                }
                self.look_for(Look::Ask);
                if !arg.is_empty() {
                    self.chat.ask(&self.set.ask, arg);
                    self.scroll = Spring::at(0.0);
                    self.retarget();
                }
            }
            "toggle" => self.tx(media::Cmd::Toggle),
            "next" => self.tx(media::Cmd::Next),
            "prev" => self.tx(media::Cmd::Prev),
            "timer" => {
                if let Ok(s) = arg.parse() {
                    self.timer.kind = Clock::Timer;
                    self.start_timer(s);
                    self.open(Page::Timer);
                    self.give_back_focus();
                }
            }
            "weather" => {
                self.set.city = arg.replace(['\n', '\r', '='], " ");
                self.set.save();
                util::helper(&["--weather", arg]);
                self.go(Page::Home);
                self.give_back_focus();
            }
            "search" => {
                if self.mode == Mode::Open && self.page == Page::Search {
                    self.close();
                } else {
                    self.open(Page::Search);
                    self.take_focus(Field::Search);
                }
            }
            "open" => {
                if self.mode == Mode::Open {
                    self.close();
                } else {
                    let p = self.home_page();
                    self.open(p);
                    self.hold();
                }
            }
            "page" => {
                let p = match arg {
                    "shelf" => Page::Shelf,
                    "tools" => Page::Tools,
                    "clip" => Page::Clip,
                    "timer" => Page::Timer,
                    "notes" => Page::Notes,
                    "projects" => Page::Projects,
                    "system" => Page::System,
                    "disk" => Page::Disk,
                    "explorer" => Page::Files,
                    "voice" => Page::Voice,
                    "phone" => Page::Phone,
                    "agents" => Page::Agents,
                    "settings" => Page::Settings,
                    "search" => return self.run("search"),
                    _ => Page::Home,
                };
                if self.mode == Mode::Open && self.page == p {
                    self.close();
                } else {
                    self.open(p);
                    self.hold();
                }
            }
            "pin" => self.pinned = true,
            "close" => self.close(),
            "quit" => unsafe {
                self.save_note();
                let _ = DestroyWindow(self.hwnd);
            },
            #[cfg(feature = "dev")]
            c => return dev::run(self, c, arg),
            #[cfg(not(feature = "dev"))]
            _ => {}
        }
        self.touch();
    }

    /// True if there are now buttons for the question.
    fn agent_news(&mut self, n: News) -> bool {
        let i = self.agents.iter().position(|s| s.news.agent == n.agent && s.news.session == n.session);
        if n.state == State::Gone {
            if let Some(i) = i {
                self.agents.remove(i);
                self.retarget();
            }
            self.gone.retain(|g| g.2.elapsed().as_secs() < 10);
            self.gone.push((n.agent, n.session, Instant::now()));
            return false;
        }
        // Messages come from separate programs and can overtake each other: this one's session is over.
        let over = self.gone.iter().any(|g| g.0 == n.agent && g.1 == n.session && g.2.elapsed().as_secs() < 10) && n.state != State::Ready;
        self.agents.retain(Session::fresh);
        let i = i.and_then(|_| self.agents.iter().position(|s| s.news.agent == n.agent && s.news.session == n.session));
        // A terminal with several tabs is one window: the agent in the other tab still has to say so.
        let front = agents::in_front(n.window) && !self.agents.iter().any(|s| s.news.window == n.window && (s.news.agent != n.agent || s.news.session != n.session));
        let tell = matches!(n.state, State::Ask | State::Done | State::Error | State::Info);
        let mut n = n;
        match i {
            Some(i) => {
                let s = &mut self.agents[i];
                // Claude Code asks, and a few seconds later reminds of the same question.
                if n.state == State::Ask && s.news.state == State::Ask && s.since.elapsed().as_secs() < 90 && !n.text.starts_with("May I") {
                    return false;
                }
                if n.state == State::Back {
                    // Another of its tools is done; this question is still open.
                    if agents::waiting(&s.news) && s.news.window != 0 {
                        return false;
                    }
                    if s.news.state == State::Ask {
                        s.news.state = State::Work;
                        s.news.text = s.task.clone();
                        s.unseen = false;
                        if matches!(&self.toast, Some((Toast::Agent(t), _)) if t.agent == n.agent && t.session == n.session) {
                            self.toast = None;
                        }
                        self.touch();
                    }
                    return false;
                }
                // Two questions at once: the first one is asked in the agent's own window.
                if n.state != State::Info && agents::waiting(&s.news) {
                    agents::reply(s.news.reply, None);
                }
                if n.window == 0 {
                    n.window = s.news.window;
                }
                if n.state != State::Info {
                    if n.state == State::Work && s.news.state != State::Work {
                        s.began = Some(Instant::now());
                    }
                    if n.state == State::Work {
                        s.task = n.text.clone();
                    } else if n.state != State::Ask {
                        s.took = s.began.take().map(|b| b.elapsed());
                    }
                    s.since = Instant::now();
                    s.unseen = tell && !front;
                    s.news = n.clone();
                }
                // The one with news goes to the top.
                let s = self.agents.remove(i);
                self.agents.insert(0, s);
            }
            None if over => {}
            None => {
                if n.state == State::Back {
                    n.state = State::Work;
                }
                let work = n.state == State::Work;
                self.agents.insert(0, Session { news: n.clone(), since: Instant::now(), unseen: tell && !front, began: work.then(Instant::now), task: if work { n.text.clone() } else { String::new() }, took: None });
                self.agents.truncate(20);
            }
        }
        self.retarget();
        // Nobody needs telling about the window they are looking at.
        if tell && self.set.agents && !front {
            if self.set.sounds {
                util::helper(&["--sound", if n.state == State::Ask { "Notification.IM" } else { "Notification.Default" }]);
            }
            let buttons = n.reply != 0;
            if buttons && self.mode == Mode::Open && !self.busy_here() {
                self.close();
            }
            if buttons || self.mode != Mode::Open || self.page != Page::Agents {
                self.show_toast(Toast::Agent(n));
            }
            // Somebody else's question is on show: the agent asks in its own window then.
            return buttons && matches!(self.toast, Some((Toast::Agent(_), _)));
        }
        false
    }

    pub fn asked_by_phone(&self) -> bool {
        matches!(&self.toast, Some((Toast::Phone(q), _)) if q.open())
    }

    /// True if the question is on show.
    fn phone_news(&mut self, s: &str) -> bool {
        use crate::phone::News;
        match self.phone.told(s) {
            News::Nothing => {
                let m = if self.mode == Mode::Open { Mode::Open } else { self.rest() };
                self.set_mode(m);
            }
            News::Ask(q) => {
                // One question at a time. The phone asks again in a moment.
                if self.asked_by_phone() || matches!(&self.toast, Some((Toast::Alarm(_), _))) || matches!(&self.toast, Some((Toast::Agent(n), _)) if agents::waiting(n)) {
                    return false;
                }
                if self.set.sounds {
                    util::helper(&["--sound", "Notification.IM"]);
                }
                if self.mode == Mode::Open && self.page != Page::Phone && !self.busy_here() {
                    self.close();
                }
                self.show_toast(Toast::Phone(q));
                if self.mode == Mode::Open && self.page != Page::Phone && self.pinned && self.focus.is_none() {
                    self.go(Page::Phone);
                }
                return true;
            }
            News::Never => {
                if matches!(self.toast, Some((Toast::Phone(_), _))) {
                    self.toast = None;
                }
            }
            News::Got(who, files) => {
                self.phone.problem = None;
                self.shelve(files.clone());
                if self.set.sounds {
                    util::helper(&["--sound", "Notification.Default"]);
                }
                self.show_toast(Toast::Got(who, files));
            }
            News::Text(who, t) => {
                self.phone.problem = None;
                util::copy_text(Some(self.hwnd), &t, false);
                match crate::phone::link(&t) {
                    Some(l) => self.show_toast(Toast::Link(who, l.into())),
                    None => {
                        let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(46).collect();
                        self.show_toast(Toast::Say('\u{E8EA}', format!("Copied from {who}: {one}"), 0xff30d158));
                    }
                }
            }
            News::Problem(s) => {
                self.phone.load = None;
                self.phone.problem = Some(s.clone());
                self.show_toast(Toast::Say('\u{E7BA}', s, 0xffff9f0a));
            }
        }
        self.touch();
        false
    }

    /// The answer to a phone that asks.
    pub fn phone_reply(&mut self, r: crate::phone::Reply) {
        let Some((Toast::Phone(q), since)) = &self.toast else { return };
        // It may have come down right under a finger that was about to click something else.
        if since.elapsed().as_millis() < 600 {
            return;
        }
        q.reply(r);
        self.phone.known += (r == crate::phone::Reply::Always) as usize;
        self.answered();
    }

    /// The question is gone but the pointer still rests where its button was. That isn't a wish for the panel.
    fn answered(&mut self) {
        self.toast = None;
        if self.mode == Mode::Pill {
            self.dwell = Some(Instant::now() + Duration::from_secs(3));
            let m = self.rest();
            self.set_mode(m);
        }
        self.touch();
    }

    pub fn phone_switch(&mut self, on: bool) {
        self.set.phone = on;
        self.set.save();
        if on {
            // Windows' question belongs to another process; without this it would open behind everything.
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            self.phone.start(true);
        } else {
            self.phone.stop();
            self.phone.problem = None;
        }
        self.touch();
    }

    /// Typing, or pinned: not a moment to take the page away.
    fn busy_here(&self) -> bool {
        self.focus.is_some() || self.pinned
    }

    /// Yes or no to the question in the pill.
    pub fn verdict(&mut self, yes: bool) {
        let Some((Toast::Agent(n), since)) = &self.toast else { return };
        // It may have come down right under a finger that was about to click something else.
        if since.elapsed().as_millis() < 600 || !agents::waiting(n) {
            return;
        }
        let n = n.clone();
        agents::reply(n.reply, Some(yes));
        if let Some(s) = self.agents.iter_mut().find(|s| s.news.reply == n.reply) {
            s.news.state = State::Work;
            s.news.text = s.task.clone();
            s.news.reply = 0;
            s.unseen = false;
        }
        self.answered();
    }

    /// Starts or ends the moving wallpaper and remembers it.
    fn set_wall(&mut self, file: &str) {
        self.set.wall = file.into();
        self.set.save();
        if file.is_empty() {
            crate::wall::stop();
        } else {
            util::helper(&["--wall-play", file]);
            self.note_if_closed('\u{E91B}', "Your wallpaper is moving");
        }
        // Films made for earlier wallpapers aren't needed any more. Only our own folder is touched.
        for f in std::fs::read_dir(crate::wall::folder()).into_iter().flatten().flatten() {
            if f.path() != std::path::Path::new(file) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    /// Opened from the keyboard with the mouse elsewhere: give it time to arrive.
    fn hold(&mut self) {
        self.left_at = Some(Instant::now() + Duration::from_millis(2600));
    }

    fn note_if_closed(&mut self, icon: char, s: &str) {
        if self.mode != Mode::Open {
            self.show_toast(Toast::Say(icon, s.into(), 0xffffffff));
        }
    }

    pub fn stop_recording(&mut self) {
        unsafe {
            if let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, tools::STOP) {
                let _ = SetEvent(e);
                let _ = CloseHandle(e);
            }
        }
    }

    fn act(&mut self, h: Hit) {
        match h.act {
            Act::Copy(s) => {
                util::copy_text(Some(self.hwnd), &s, false);
                self.close();
                self.show_toast(Toast::Say('\u{E73E}', format!("Copied {s}"), 0xff30d158));
            }
            Act::Open(t) => {
                self.close();
                util::open(&t);
            }
            Act::Do(c) => {
                if !["page", "timer", "weather", "docs", "files", "folders", "ask"].contains(&c.split(' ').next().unwrap_or("")) {
                    self.close();
                }
                self.run(&c);
            }
            Act::None => {}
        }
    }

    fn told(&mut self, what: Say, s: String) -> bool {
        match what {
            Say::Shot => {
                self.shelve(vec![s.clone()]);
                self.show_toast(Toast::Shot(s));
            }
            Say::Text => {
                self.clips.add(What::Text(s.clone()));
                let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(46).collect();
                self.show_toast(Toast::Say('\u{E8C8}', format!("Copied “{one}”"), 0xff30d158));
            }
            Say::Colour => {
                if let Ok(c) = u32::from_str_radix(s.trim_start_matches('#'), 16) {
                    self.colours.retain(|x| *x != c);
                    self.colours.insert(0, c);
                    self.colours.truncate(14);
                    store::write("colours.txt", &self.colours.iter().map(|c| format!("{c:06X}")).collect::<Vec<_>>().join("\n"));
                    self.clips.add(What::Text(s.clone()));
                    self.show_toast(Toast::Say('\u{E91F}', format!("Copied {s}"), 0xff000000 | c));
                }
            }
            Say::Converted => {
                self.converting = None;
                self.offers.clear();
                self.picked.clear();
                let v: Vec<String> = s.split('|').map(String::from).collect();
                let n = if v.len() > 1 { format!("{} files", v.len()) } else { util::file_name(&s) };
                self.shelve(v);
                self.retarget();
                if self.mode != Mode::Open {
                    self.show_toast(Toast::Say('\u{E73E}', format!("Saved {n}"), 0xff30d158));
                }
            }
            Say::Failed => {
                self.converting = None;
                self.retarget();
                if self.mode == Mode::Open {
                    self.offers.clear();
                    self.retarget();
                }
                self.show_toast(Toast::Say('\u{E7BA}', s, 0xffff9f0a));
            }
            Say::Progress => {
                self.converting = s.parse().ok();
                self.retarget();
            }
            Say::Thumb => {
                self.pics.remove(&s);
            }
            Say::Lyrics => {
                self.lyrics_state = 0;
                self.need_lyrics();
            }
            Say::Rates | Say::Apps => {
                if self.page == Page::Search && self.mode == Mode::Open {
                    self.apps = search::load_apps();
                    self.update_hits();
                }
            }
            Say::Weather => self.weather = std::fs::read_to_string(net::weather_path()).ok(),
            Say::Wall => {
                self.converting = None;
                self.offers.clear();
                self.picked.clear();
                self.set_wall(&s);
                self.retarget();
            }
            Say::Agent => {
                if let Some(n) = agents::parse(&s) {
                    return self.agent_news(n);
                }
            }
            Say::Sizes => {
                let hold = self.mode == Mode::Open && self.inside(0.0) && self.mouse.1 > 80.0;
                let on = self.page == Page::Disk && self.mode == Mode::Open && self.disk.told(&s, hold);
                self.touch();
                return on;
            }
            Say::Listed => {
                if self.page == Page::Files && self.mode == Mode::Open {
                    self.files.told(&s);
                }
            }
            Say::Binned => self.disk.gone(&s),
            Say::Voice => return self.voice_news(&s),
            Say::Phone => return self.phone_news(&s),
            Say::Update => self.update.told(&s),
            Say::Answer => {
                if self.chat.told(&s) {
                    self.chat_lines();
                    let away = self.mode != Mode::Open || self.page != Page::Search || self.look != Look::Ask;
                    if !self.chat.busy && away {
                        self.show_toast(Toast::Answer(self.chat.answer.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()));
                    }
                }
            }
            Say::Found => {
                if let Some(f) = search::found(&s) {
                    self.found = f;
                    self.update_hits();
                    unsafe { SetCoalescableTimer(Some(self.hwnd), T_TIDY, 900, None, 300) };
                }
            }
            Say::Open => self.run(&s),
            Say::Quit => self.run("quit"),
            Say::ClipImage => self.clips.add(What::Image(s)),
            Say::Toast => match s.as_str() {
                "recording" => {
                    self.recording = Some(Instant::now());
                    // Keep our own pill out of the film.
                    unsafe {
                        let _ = SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE);
                    }
                    self.set_mode(Mode::Pill);
                }
                "recorded" => {
                    self.recording = None;
                    unsafe {
                        let _ = SetWindowDisplayAffinity(self.hwnd, WDA_NONE);
                    }
                }
                _ => self.show_toast(Toast::Say('\u{E946}', s, 0xffffffff)),
            },
        }
        self.touch();
        false
    }

    // ---- input ----

    pub fn zone(&self, x: f32, y: f32) -> Option<&Zone> {
        self.zones.iter().rev().find(|z| x >= z.r[0] && x < z.r[0] + z.r[2] && y >= z.r[1] && y < z.r[1] + z.r[3])
    }

    fn mouse_from(&mut self, l: LPARAM) {
        let half = ((WIDTH + PAD * 2.0) * self.scale).ceil() as i32 / 2;
        let (x, y) = ((l.0 & 0xffff) as i16 as i32, ((l.0 >> 16) & 0xffff) as i16 as i32);
        self.mouse = ((x - half) as f32 / self.scale + self.w.x * 0.5, y as f32 / self.scale);
    }

    fn mouse_move(&mut self) {
        let (x, y) = self.mouse;
        if let Some((id, from)) = self.press {
            if matches!(id, Id::Seek | Id::Volume | Id::Bright | Id::Dwell | Id::Mix(_)) {
                if let Some(z) = self.zones.iter().find(|z| z.id == id) {
                    let f = ((x - z.r[0]) / z.r[2]).clamp(0.0, 1.0);
                    self.slid(id, f, false);
                }
                return;
            }
            if matches!(id, Id::Field(Field::Note | Field::Plan)) {
                self.place_caret(true);
            }
            if (x - from.0).hypot(y - from.1) > 6.0 {
                let files = match id {
                    Id::Tile(i) => self.shelf.get(i).map(|f| if self.picked.contains(f) { self.chosen() } else { vec![f.clone()] }),
                    Id::Body => match &self.toast {
                        Some((Toast::Shot(p), _)) if self.mode == Mode::Pill => Some(vec![p.clone()]),
                        Some((Toast::Got(_, v), _)) if self.mode == Mode::Pill => Some(v.clone()),
                        _ => None,
                    },
                    Id::FileRow(i) => self.files.path(i).filter(|_| !self.files.at.is_empty()).map(|f| vec![f]),
                    Id::Clip(i) => match self.clips.items.get(i).map(|c| &c.what) {
                        Some(What::Image(p)) => Some(vec![p.clone()]),
                        Some(What::Files(f)) => Some(f.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(f) = files.filter(|f| !f.is_empty()) {
                    self.press = None;
                    self.hot = None;
                    self.drag(f);
                    return;
                }
            }
        }
        let hot = self.zone(x, y).map(|z| z.id).filter(|i| *i != Id::Body);
        if hot != self.hot {
            self.hot = hot;
            if let Some(h) = hot {
                self.hover.entry(h).or_insert(0.0);
            }
            self.touch();
        }
    }

    fn drag(&mut self, files: Vec<String>) {
        unsafe {
            let _ = ReleaseCapture();
        }
        DRAGGING.store(true, Ordering::Relaxed);
        self.touch();
        dnd::drag_out(&files);
        DRAGGING.store(false, Ordering::Relaxed);
        // Moved away means gone from the shelf; copied means it stays.
        let n = self.shelf.len();
        self.shelf.retain(|f| std::path::Path::new(f).exists());
        if n != self.shelf.len() {
            self.save_shelf();
        }
        self.picked.clear();
        self.offers.clear();
        if self.mode == Mode::Open && self.page == Page::Files {
            // It may have been moved out of here.
            let at = std::mem::take(&mut self.files.at);
            self.files.look(&at);
        }
        self.retarget();
        self.touch();
    }

    fn wheel(&mut self, d: f32) {
        if self.mode != Mode::Open {
            return;
        }
        let over = self.zone(self.mouse.0, self.mouse.1).map(|z| z.id);
        match over {
            Some(Id::Volume | Id::Mute) => {
                if let Some(a) = &self.audio {
                    a.set(a.get().0 + d * 0.04);
                }
            }
            Some(Id::Bright) => {
                let b = (self.bright.unwrap_or(0.5) + d * 0.05).clamp(0.01, 1.0);
                sys::set_brightness(b);
                self.bright = Some(b);
            }
            _ if self.scroll_max > 0.0 => {
                self.scroll.to = (self.scroll.to - d * 70.0).clamp(0.0, self.scroll_max);
                unsafe { SetCoalescableTimer(Some(self.hwnd), T_TIDY, 900, None, 300) };
            }
            _ => return,
        }
        self.touch();
    }

    fn key(&mut self, vk: VIRTUAL_KEY) {
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift) = (held(VK_CONTROL), held(VK_SHIFT));
        self.blink = Instant::now();
        match (self.focus, vk) {
            (_, VK_ESCAPE) => {
                if self.focus == Some(Field::Search) && !self.query.t.is_empty() {
                    self.query.set("");
                    self.update_hits();
                } else {
                    self.close();
                }
            }
            (Some(Field::Search), VK_RETURN) if self.look == Look::Ask => {
                let q = self.query.text();
                if !q.trim().is_empty() {
                    self.query.set("");
                    self.run(&format!("ask {}", q.trim()));
                    self.chat_lines();
                }
            }
            (Some(Field::Search), VK_DOWN | VK_UP) if self.look == Look::Ask => {
                self.scroll.to = (self.scroll.to + if vk == VK_DOWN { 3.0 * LINE } else { -3.0 * LINE }).clamp(0.0, self.scroll_max);
            }
            (Some(Field::Search), VK_RETURN) => {
                if let Some(h) = self.hits.get(self.sel).cloned() {
                    if let (true, Act::Open(p)) = (ctrl, &h.act) {
                        if std::path::Path::new(p).exists() {
                            util::reveal(p);
                            self.close();
                            return;
                        }
                    }
                    self.act(h);
                }
            }
            (Some(Field::Search), VK_DOWN | VK_TAB) => {
                self.sel = if self.hits.is_empty() { 0 } else { (self.sel + 1) % self.hits.len() };
                self.see_hit();
            }
            (Some(Field::Search), VK_UP) => {
                self.sel = if self.hits.is_empty() { 0 } else { (self.sel + self.hits.len() - 1) % self.hits.len() };
                self.see_hit();
            }
            (Some(Field::Todo), VK_RETURN) => {
                let t = self.todo.text().trim().to_string();
                if !t.is_empty() {
                    self.todos.insert(0, (false, t));
                    self.todo.set("");
                    self.save_todos();
                }
            }
            (Some(Field::Name), VK_RETURN | VK_TAB | VK_DOWN) => self.take_focus(Field::Plan),
            (Some(Field::Note | Field::Plan), VK_UP | VK_DOWN) => self.caret_line(vk == VK_DOWN, shift),
            (Some(f), _) => {
                let e = self.field(f);
                let did = e.key(vk, ctrl, shift);
                match did {
                    Did::Copy(s) | Did::Cut(s) => {
                        util::copy_text(Some(self.hwnd), &s, false);
                        self.changed(f);
                    }
                    Did::Paste => {
                        let t = util::Clip::open(Some(self.hwnd)).and_then(|_c| clip::read_format(13)).map(|b| clip::utf16(&b)).unwrap_or_default();
                        self.field(f).insert(&t);
                        self.changed(f);
                    }
                    Did::Changed => self.changed(f),
                    _ => {}
                }
            }
            _ => {}
        }
        self.touch();
    }

    pub fn field(&mut self, f: Field) -> &mut Edit {
        match f {
            Field::Search => &mut self.query,
            Field::Note => &mut self.note,
            Field::Todo => &mut self.todo,
            Field::Name => &mut self.plan_name,
            Field::Plan => &mut self.plan_note,
        }
    }

    fn changed(&mut self, f: Field) {
        match f {
            Field::Search => {
                self.sel = 0;
                self.look_for_files();
            }
            Field::Note => self.note_saved = false,
            Field::Todo => {}
            Field::Name | Field::Plan => {
                if let Some(p) = self.plan.and_then(|i| self.projects.get_mut(i)) {
                    (p.name, p.note) = (self.plan_name.text(), self.plan_note.text());
                    self.projects_saved = false;
                }
            }
        }
    }

    fn click_up(&mut self) {
        let Some((id, _)) = self.press.take() else { return };
        let same = self.zone(self.mouse.0, self.mouse.1).map(|z| z.id) == Some(id);
        if matches!(id, Id::Seek | Id::Volume | Id::Bright | Id::Dwell | Id::Mix(_)) {
            if let Some(z) = self.zones.iter().find(|z| z.id == id) {
                let f = ((self.mouse.0 - z.r[0]) / z.r[2]).clamp(0.0, 1.0);
                self.slid(id, f, true);
            }
        } else if same {
            self.click(id);
        }
        self.touch();
    }

    /// The hit that a row stands for, run as if Enter was pressed.
    pub fn hit(&mut self, i: usize) {
        if let Some(h) = self.hits.get(i).cloned() {
            self.act(h);
        }
    }

    pub fn convert_to(&mut self, i: usize) {
        let Some(to) = self.offers.get(i).copied() else { return };
        let files = self.chosen();
        self.converting = Some(0.0);
        self.offers.clear();
        let mut a = if to == "Wallpaper" { vec!["--wall-make"] } else { vec!["--convert", to] };
        a.extend(files.iter().map(String::as_str));
        if !util::helper(&a) {
            self.converting = None;
        }
        self.retarget();
    }

    pub fn toggle_offers(&mut self) {
        if self.offers.is_empty() {
            self.ffmpeg = tools::ffmpeg().is_some();
            self.offers = convert::offers(&self.chosen(), self.ffmpeg, self.office);
        } else {
            self.offers.clear();
        }
        self.retarget();
    }

    pub fn hotkeys(&mut self) {
        self.keys_failed.clear();
        for (id, m, vk, name, _) in KEYS {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
                if self.set.hotkeys && RegisterHotKey(Some(self.hwnd), id, m | MOD_NOREPEAT, vk as u32).is_err() {
                    self.keys_failed.push(name);
                }
            }
        }
    }

    pub fn hud_changed(&mut self) {
        self.audio = Audio::new(self.set.hud.then_some(self.hwnd));
    }

    fn tray(&self, add: bool) {
        let mut n = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP, uCallbackMessage: WM_TRAY, ..Default::default() };
        unsafe {
            n.hIcon = GetModuleHandleW(None).ok().and_then(|m| LoadIconW(Some(m.into()), PCWSTR(1 as _)).ok()).or_else(|| LoadIconW(None, IDI_APPLICATION).ok()).unwrap_or_default();
            for (d, s) in n.szTip.iter_mut().zip("Notch: rest the mouse at the top of the screen".encode_utf16()) {
                *d = s;
            }
            let _ = Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &n);
        }
    }

    fn tray_menu(&mut self) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let auto = if sys::autostart() { MF_CHECKED } else { Default::default() };
            let _ = AppendMenuW(m, MF_STRING, 1, w!("Open"));
            let _ = AppendMenuW(m, MF_STRING, 2, w!("Settings"));
            let small = if self.set.pill == 2 { MF_CHECKED } else { Default::default() };
            let _ = AppendMenuW(m, MF_STRING | small, 5, w!("Always show the small notch"));
            let _ = AppendMenuW(m, MF_STRING | auto, 3, w!("Start with Windows"));
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(m, MF_STRING, 4, w!("Quit"));
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let front = GetForegroundWindow();
            let _ = SetForegroundWindow(self.hwnd);
            let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, self.hwnd, None).0;
            let _ = DestroyMenu(m);
            if !front.is_invalid() && front != self.hwnd {
                let _ = SetForegroundWindow(front);
            }
            match c {
                1 => self.run("open"),
                2 => self.run("page settings"),
                3 => sys::set_autostart(!sys::autostart()),
                4 => self.run("quit"),
                // Off still leaves timers and transfers something to show themselves in.
                5 => {
                    self.set.pill = if self.set.pill == 2 { 1 } else { 2 };
                    self.set.save();
                }
                _ => {}
            }
        }
    }
}

/// Where the mouse is and whether its left button is down. None on the lock screen.
fn cursor() -> Option<(POINT, bool)> {
    #[cfg(feature = "dev")]
    if let Some(m) = *dev::MOUSE.lock().unwrap() {
        return Some((POINT { x: m.0, y: m.1 }, m.2));
    }
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p).ok()?;
        Some((p, GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0))
    }
}

/// True while a test moves the mouse, so it doesn't take the keyboard from whoever is working.
fn staged() -> bool {
    #[cfg(feature = "dev")]
    return dev::MOUSE.lock().unwrap().is_some();
    #[cfg(not(feature = "dev"))]
    false
}

#[cfg(feature = "dev")]
mod dev {
    use super::*;
    pub static MOUSE: std::sync::Mutex<Option<(i32, i32, bool)>> = std::sync::Mutex::new(None);
    /// Draw time and time since the frame before, in microseconds.
    pub static DRAWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    pub static FRAMES: std::sync::Mutex<Vec<(u32, u32, u32)>> = std::sync::Mutex::new(vec![]);

    pub fn run(a: &mut App, c: &str, arg: &str) {
        let v: Vec<&str> = arg.split(' ').collect();
        match c {
            // A song without a player: a picture for its cover, or nothing to stop it.
            "song" => {
                a.media = (!arg.is_empty()).then(|| media::Snap { app: "Spotify".into(), title: "Golden Hour".into(), artist: "The Examples".into(), album: String::new(), playing: true, pos: 0, dur: 200_000, at: Instant::now(), rate: 1.0, shuffle: None, repeat: None, seek: false, art: crate::img::load(arg, crate::img::Fit::Square((106.0 * a.scale) as u32)).ok().map(std::sync::Arc::new), accent: 0xffff9f0a, players: 1 });
                if a.media.is_some() && a.mode != Mode::Open {
                    a.show_toast(Toast::Track);
                }
                a.retarget();
            }
            "dump" => {
                // The small notch keeps no picture of itself.
                if a.dib.is_none() && a.mode == Mode::Pill {
                    a.full = true;
                    a.frame();
                }
                if let Some(d) = &mut a.dib {
                    let mut im = Img { w: d.w, h: d.h, px: d.data().to_vec() };
                    // Over a light desk, so the shadow and edges can be judged.
                    for p in im.px.iter_mut() {
                        let k = 255 - (*p >> 24);
                        let add = |s: u32, b: u32| ((*p >> s & 255) + b * k / 255) << s;
                        *p = 0xff000000 | add(0, 0xd8) | add(8, 0xcf) | add(16, 0xc8);
                    }
                    let _ = crate::img::save(arg, &im, "png", 1.0);
                } else {
                    let _ = std::fs::remove_file(arg);
                }
            }
            "mouse" => {
                let n = |i: usize| v.get(i).and_then(|s| s.parse().ok()).unwrap_or(0);
                *MOUSE.lock().unwrap() = Some((n(0), n(1), n(2) == 1));
                a.poll();
            }
            "state" => {
                let s = format!("{:?} {:?} gap={:.1} w={:.1} h={:.1} hot={:?} shelf={} clips={} hits={:?} zones={:?}", a.mode, a.page, a.gap.x, a.w.x, a.h.x, a.hot, a.shelf.len(), a.clips.items.len(), a.hits.iter().map(|h| h.title.clone()).collect::<Vec<_>>(), a.zones.iter().map(|z| (format!("{:?}", z.id), z.r)).collect::<Vec<_>>());
                let _ = std::fs::write(arg, s);
            }
            "frames" => {
                let f = std::mem::take(&mut *FRAMES.lock().unwrap());
                let _ = std::fs::write(arg, f.iter().map(|f| format!("{} {} {}", f.0, f.1, f.2)).collect::<Vec<_>>().join("\n"));
            }
            "browse" => a.files.look(arg),
            "shelve" => a.shelve(arg.split('|').map(String::from).collect()),
            "drop" => super::drag_hover(arg == "1"),
            "query" => {
                a.query.set(arg);
                a.look_for_files();
            }
            // Everything the newer pages show, for checking against the outside.
            "more" => {
                let g = |g: &sys::Group| format!("{}|{:.1}|{}|{}|{}|{}", g.name, g.cpu * 100.0, g.mem, g.pids.iter().map(|p| p.0.to_string()).collect::<Vec<_>>().join(","), g.window, g.locked);
                let mut v = vec![format!("toast={:?}", a.toast.as_ref().map(|t| if let Toast::Agent(n) = &t.0 { format!("{} {}", agents::headline(n), n.text) } else { "other".into() })), format!("picked={:?} sure={} note={:?}", a.tasks, a.sure.is_some(), a.task_note.as_ref().map(|n| &n.0)), format!("order={}", a.order.join("|")), format!("links={:?}", a.links), format!("voice={:?}|{}|{}|{}|{:?}|{}", a.voice.state, a.voice.ready, a.voice.text, a.voice.part, a.voice.problem, a.voice.lang), format!("plan={:?}|{:?}", a.plan, a.projects), format!("update={:?}", a.update.state), format!("phone={:?}|{}|{:?}|{:?}|{}", a.phone.state, a.phone.url, a.phone.load, a.phone.problem, match &a.toast { Some((Toast::Phone(q), _)) => format!("ask {} {} {}", q.who, q.what, q.sure), Some((Toast::Got(w, v), _)) => format!("got {w} {v:?}"), Some((Toast::Link(w, l), _)) => format!("link {w} {l}"), Some((Toast::Say(_, s, _), _)) => format!("say {s}"), _ => String::new() }), format!("disk={}|{}|{}|{}|{}|{:?}", a.disk.now.at, a.disk.now.done, a.disk.now.sum, a.disk.now.used, a.disk.now.files, a.disk.note.as_ref().map(|n| &n.0))];
                v.extend(a.disk.now.rows.iter().map(|r| format!("row={}|{}", r.size, r.path)));
                v.extend(a.agents.iter().map(|s| format!("agent={:?} unseen={} for={}", s.news, s.unseen, s.since.elapsed().as_secs())));
                v.extend(a.hits.iter().map(|h| format!("hit={}|{}|{}", h.title, h.sub, h.note)));
                v.extend(a.load.apps.iter().map(|x| format!("app={}", g(x))));
                let _ = std::fs::write(arg, v.join("\n"));
            }
            _ => {}
        }
    }
}

/// A window being dragged to the top edge is a snap, not a call for the notch.
fn moving_window() -> bool {
    let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(0, &mut g).is_ok() && (g.flags & GUI_INMOVESIZE).0 != 0 }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(a) = app() else { return DefWindowProcW(h, m, w, l) };
    match m {
        WM_TIMER => match w.0 {
            T_POLL => a.poll(),
            T_TIDY => {
                let _ = KillTimer(Some(h), T_TIDY);
                a.tidy();
            }
            T_TRIM => {
                let _ = KillTimer(Some(h), T_TRIM);
                sys::trim();
            }
            T_ALARM => a.alarm(),
            T_CLIP => {
                let _ = KillTimer(Some(h), T_CLIP);
                if a.set.clip_history {
                    match clip::read(h) {
                        Got::New(w) => a.clips.add(w),
                        Got::Picture => drop(util::helper(&["--clip-image"])),
                        Got::Nothing => {}
                    }
                    if a.mode == Mode::Open && a.page == Page::Clip {
                        a.touch();
                    }
                }
            }
            _ => {}
        },
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let hand = a.hot.is_some_and(|i| !matches!(i, Id::Field(_)));
            let c = if matches!(a.hot, Some(Id::Field(_))) { IDC_IBEAM } else if hand { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(None, c).ok());
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            a.mouse_from(l);
            a.mouse_move();
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            a.mouse_from(l);
            let id = a.zone(a.mouse.0, a.mouse.1).map_or(Id::Body, |z| z.id);
            if m == WM_LBUTTONDBLCLK {
                if let Id::Tile(i) = id {
                    if let Some(f) = a.shelf.get(i).cloned() {
                        util::open(&f);
                        a.close();
                        return LRESULT(0);
                    }
                }
            }
            a.press = Some((id, a.mouse));
            SetCapture(h);
            if let Id::Field(f) = id {
                a.take_focus(f);
                a.place_caret(false);
            } else if a.focus.is_some_and(|f| f != Field::Search) {
                a.give_back_focus();
            }
            a.mouse_move();
            a.touch();
        }
        WM_LBUTTONUP => {
            a.mouse_from(l);
            let _ = ReleaseCapture();
            a.click_up();
        }
        WM_RBUTTONUP => {
            a.mouse_from(l);
            a.right_click();
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let d = ((w.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
            a.wheel(if m == WM_MOUSEHWHEEL { -d } else { d });
        }
        WM_KEYDOWN => a.key(VIRTUAL_KEY(w.0 as u16)),
        WM_CHAR => {
            if let (Some(f), c) = (a.focus, w.0 as u32) {
                // Characters beyond the first plane arrive as two halves.
                static HIGH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let c = match c {
                    0xD800..=0xDBFF => {
                        HIGH.store(c, Ordering::Relaxed);
                        return LRESULT(0);
                    }
                    0xDC00..=0xDFFF => 0x10000 + ((HIGH.load(Ordering::Relaxed).wrapping_sub(0xD800) & 0x3ff) << 10) + (c - 0xDC00),
                    c => c,
                };
                if let Some(c) = char::from_u32(c) {
                    if let Did::Changed = a.field(f).ch(c) {
                        a.changed(f);
                    }
                }
                a.blink = Instant::now();
                a.touch();
            }
        }
        WM_ACTIVATE if w.0 & 0xffff == 0 => {
            a.focus = None;
            a.save_note();
            a.touch();
        }
        WM_HOTKEY => {
            if let Some(k) = KEYS.iter().find(|k| k.0 == w.0 as i32) {
                a.run(k.4);
            }
        }
        // Programs write the clipboard in several steps; wait for the last one.
        WM_CLIPBOARDUPDATE => {
            SetTimer(Some(h), T_CLIP, 80, None);
        }
        WM_MEDIA => {
            a.media = media::NOW.lock().unwrap().clone();
            if let Some(m) = a.media.clone() {
                let k = m.key();
                if k != a.seen_track {
                    let first = std::mem::replace(&mut a.seen_track, k).is_empty();
                    if m.playing && !first && a.set.peek_music && a.mode != Mode::Open && !a.quiet() {
                        a.show_toast(Toast::Track);
                    }
                }
                if !m.playing && a.mode != Mode::Open && !a.set.hud {
                    a.audio = None;
                }
                if a.mode == Mode::Open {
                    a.need_lyrics();
                }
            }
            if a.mode != Mode::Hidden {
                a.retarget();
                a.touch();
            }
        }
        WM_VOLUME => {
            if a.set.hud && a.mode != Mode::Open && !a.quiet() {
                a.show_toast(Toast::Volume);
            } else if a.mode == Mode::Open {
                a.touch();
            }
        }
        WM_COPYDATA => {
            let c = &*(l.0 as *const COPYDATASTRUCT);
            if let Some(s) = Say::from(c.dwData).filter(|_| c.cbData < 4_000_000 && !c.lpData.is_null()) {
                let t = String::from_utf16_lossy(std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2));
                return LRESULT(if a.told(s, t) { 2 } else { 1 });
            }
            return LRESULT(1);
        }
        WM_TRAY => match l.0 as u32 & 0xffff {
            WM_LBUTTONUP => a.run("open"),
            WM_RBUTTONUP => a.tray_menu(),
            _ => {}
        },
        // Moving to a screen with another scale says the same, but by then that is known.
        WM_DPICHANGED if (w.0 & 0xffff) as f32 / 96.0 == a.scale => {}
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            a.close();
            if a.mode == Mode::Pill {
                a.set_mode(Mode::Hidden);
            }
        }
        WM_ENDSESSION => a.save_note(),
        WM_DESTROY => {
            a.save_note();
            a.tray(false);
            crate::wall::stop();
            a.phone.stop();
            let _ = RevokeDragDrop(h);
            let _ = RemoveClipboardFormatListener(h);
            PostQuitMessage(0);
        }
        m if m == a.tray_msg && m != 0 => a.tray(true),
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}

pub fn run(first: Option<&str>) -> Result<()> {
    unsafe {
        OleInitialize(None)?;
        let inst = GetModuleHandleW(None)?;
        let wc = WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: util::CLASS, ..Default::default() };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let hwnd = CreateWindowExW(ex, util::CLASS, w!("Notch"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None)?;
        let (mon, scale) = crate::overlay::monitor_at_cursor();
        let set = Settings::load();
        util::ATLAS.store(set.atlas, Ordering::Relaxed);
        let media_tx = media::start(hwnd, (106.0 * scale) as u32);
        let todos = store::read("todo.txt").lines().filter_map(|l| Some((l.starts_with('x'), l.get(2..)?.to_string()))).collect();
        let mut note = Edit::lines();
        note.set(&store::read("notes.txt"));
        let now = Instant::now();
        let a = App {
            hwnd,
            dib: None,
            text: Rc::new(Text::new()?),
            scale,
            origin: ((mon.left + mon.right) / 2, mon.top),
            mode: Mode::Hidden,
            page: Page::Home,
            prev_page: Page::Home,
            slide: Spring::at(1.0),
            warm: false,
            w: Spring::at(100.0),
            gap: Spring::at(0.0),
            over: false,
            heavy: true,
            away: None,
            h: Spring::at(0.0),
            tab_x: Spring::at(14.0),
            pinned: false,
            toast: None,
            mouse: (-999.0, -999.0),
            zones: vec![],
            hover: HashMap::new(),
            hot: None,
            press: None,
            dwell: None,
            left_at: None,
            last_frame: now,
            now,
            ambient: None,
            busy: false,
            full: false,
            due: None,
            media: None,
            media_tx,
            audio: None,
            mixer: vec![],
            mixer_at: None,
            level: 0.0,
            bars: [0.0; 5],
            seek_to: None,
            bright: None,
            lyrics: vec![],
            lyrics_for: String::new(),
            lyrics_state: 0,
            shelf: store::read("shelf.txt").lines().filter(|l| !l.is_empty()).map(String::from).collect(),
            picked: vec![],
            offers: vec![],
            converting: None,
            scroll: Spring::at(0.0),
            scroll_max: 0.0,
            drag_in: false,
            pics: HashMap::new(),
            ask: vec![],
            clips: History::load(),
            timer: Timer { kind: Clock::Timer, total: 300, end: None, left: Duration::from_secs(300), rounds: 0, rest: false, since: None, ran: Duration::ZERO },
            recording: None,
            awake: false,
            mic: None,
            dark: true,
            autostart: false,
            ffmpeg: false,
            office: convert::has_office(),
            colours: store::read("colours.txt").lines().filter_map(|l| u32::from_str_radix(l, 16).ok()).collect(),
            note,
            note_saved: true,
            todo: Edit::default(),
            todos,
            projects: projects::read(&store::read("projects.txt")),
            projects_saved: true,
            plan: None,
            plan_name: Edit::default(),
            plan_note: Edit::lines(),
            plan_sure: None,
            query: Edit::default(),
            hits: vec![],
            sel: 0,
            apps: vec![],
            focus: None,
            blink: now,
            before: HWND::default(),
            load: Load::default(),
            tasks: vec![],
            by_cpu: false,
            all_tasks: false,
            sure: None,
            order: vec![],
            task_note: None,
            agents: vec![],
            gone: vec![],
            links: [Link::Off; 4],
            look: Look::All,
            chat: Default::default(),
            copied: None,
            found: vec![],
            disk: Default::default(),
            files: Default::default(),
            flash: None,
            voice: Default::default(),
            phone: Default::default(),
            update: Default::default(),
            start: Instant::now(),
            view: None,
            load_at: None,
            month: 0,
            weather: None,
            keys_failed: vec![],
            battery: None,
            drop: None,
            seen_track: String::new(),
            poll_ms: 0,
            tray_msg: RegisterWindowMessageW(w!("TaskbarCreated")),
            set,
        };
        *APP.0.get() = Some(Box::new(a));
        let a = app().unwrap();
        let _ = AddClipboardFormatListener(hwnd);
        let t = dnd::Target::make();
        RegisterDragDrop(hwnd, &t)?;
        a.drop = Some(t);
        a.hotkeys();
        a.tray(true);
        if a.set.hud {
            a.hud_changed();
        }
        a.pace();
        if !a.set.wall.is_empty() {
            if std::path::Path::new(&a.set.wall).is_file() {
                util::helper(&["--wall-play", &a.set.wall]);
            } else {
                // The film was moved or deleted. The normal wallpaper is simply there again.
                a.set.wall.clear();
                a.set.save();
            }
        }
        if a.set.phone {
            a.phone.start(false);
        }
        let new = a.update.begin();
        SetCoalescableTimer(Some(hwnd), T_TRIM, 4000, None, 1000);
        match first {
            Some(c) => a.run(c),
            None if store::read("settings.ini").is_empty() => {
                a.set.save();
                a.show_toast(Toast::Say('\u{E946}', "Rest the mouse here at the top to open the notch".into(), 0xffffffff));
                if let Some(t) = &mut a.toast {
                    t.1 = Instant::now() + Duration::from_secs(4);
                }
            }
            None => {
                if let Some(v) = new {
                    a.show_toast(Toast::Say('\u{E73E}', format!("Notch is now version {v}"), 0xff30d158));
                }
            }
        }
        let mut m = MSG::default();
        loop {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    *APP.0.get() = None;
                    OleUninitialize();
                    return Ok(());
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            let Some(a) = app() else { return Ok(()) };
            if a.pending() {
                a.frame();
                if a.pending() {
                    // Next frame with the next refresh, whatever rate the screen runs at.
                    let _ = DwmFlush();
                }
                continue;
            }
            let wait = a.due.map_or(INFINITE, |d| d.saturating_duration_since(Instant::now()).as_millis() as u32 + 1);
            MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}
