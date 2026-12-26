//! UI state and input. Drawing lives in `view.rs`.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use grammers_client::{media::ChatPhoto, tl};
use windows::Win32::{Foundation::*, Graphics::DirectWrite::IDWriteTextLayout, UI::Input::KeyboardAndMouse::*, UI::WindowsAndMessaging::*};

use crate::{
    audio::Recorder,
    convert::{file_name, now, preview},
    demo,
    edit::Edit,
    gfx::{self, Gfx, Image, Rect},
    model::*,
    motion::{Motion, Spring},
    net,
    player::Clip,
    pop::Pop,
    portal::TOO_MANY,
    seats::{Seat, unread},
    update::{self, Release},
    vault::{Choice, Settings, Toggle, built_in_key, find_key},
    win,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Field {
    Search,
    Composer,
    /// Login fields: API id / phone / code / password, API hash, proxy. Questions use the
    /// first three as well.
    First,
    Second,
    Third,
    Proxy,
    /// Search inside the open chat.
    Find,
}

pub const FIELDS: usize = 7;
pub const SHEET_FIELDS: [Field; 3] = [Field::First, Field::Second, Field::Third];

#[derive(Clone, PartialEq, Debug)]
pub enum Screen {
    /// Own API key and proxy.
    Api,
    /// Code for setting up the API key.
    SetupCode,
    Loading,
    Qr(String),
    Phone,
    Code,
    Password(String),
    Main,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    /// Swallows clicks so they do not reach what is underneath.
    Block,
    Probe,
    NoProxy,
    Story(Option<usize>),
    Vote(i32, Option<usize>),
    PollMany(ChatId, bool),
    Minimize,
    Maximize,
    Close,
    Focus(Field),
    Chat(ChatId),
    Back,
    Settings,
    Send,
    Attach,
    Record,
    /// Throw the recording away.
    Unrecord,
    CancelReply,
    ToBottom,
    Msg(i32),
    /// A row in the chat list, for its menu.
    Info,
    Menu(MenuOf),
    OpenIn(AccountId, ChatId),
    Use(AccountId),
    AddAccount,
    DropLogin,
    Lock,
    Filter(u8),
    Tweak(ChatId, Tweak),
    /// Ask before doing something that cannot be taken back.
    AskTweak(ChatId, Tweak),
    Show(ChatId),
    Secret(ChatId),
    Forward(i32),
    ForwardTo(ChatId),
    CancelForward,
    PinMsg(i32),
    /// A button under a message: its row and place.
    Key(i32, usize, usize),
    Say(String),
    Keys,
    Join,
    Find,
    Play(i32),
    Stop,
    Ask(Ask),
    SheetGo,
    CloseSheet,
    Rule(usize, Who),
    Global(Rules),
    Blocked,
    Webs,
    EndWeb(i64),
    AskEndDevices,
    EndDevices,
    Own(Own),
    PickPhoto,
    CopyText(String),
    CheckUpdate,
    Update,
    ReallySend,
    Link {
        url: String,
        ask: bool,
    },
    Reveal(i32),
    Load(i32),
    Save(i32),
    View(i32),
    CloseView,
    Jump(i32),
    Reply(i32),
    Copy(i32),
    Edit(i32),
    AskDelete(i32),
    Delete(i32),
    React(i32, &'static str),
    CloseMenu,
    Ad,
    OpenAd,
    CloseIsland,
    ShowFile(PathBuf),
    SendFile(PathBuf),
    Tab(usize),
    Toggle(Toggle),
    Pick(Choice, u8),
    ApplyProxy,
    AskLockDown,
    LockDown,
    Devices,
    EndDevice(i64),
    AskLogOut,
    LogOut,
    UseQr,
    UsePhone,
    ChangeApi,
    LeaveApi,
    Submit,
    /// Pop up a sample message.
    Example,
    Quit,
}

/// What a menu is about.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MenuOf {
    Msg(i32),
    Chat(ChatId),
    /// Accounts and new chats.
    Main,
}

/// Something that needs an answer in words, or a choice.
#[derive(Clone, PartialEq, Debug)]
pub enum Ask {
    Group,
    Channel,
    Join,
    Name,
    Bio,
    Username,
    Title(ChatId),
    Text(ChatId),
    /// Set or change the passcode.
    Passcode,
    NoPasscode,
    Clear(ChatId),
    Delete(ChatId),
    Poll(ChatId, bool),
}

fn choices(text: &str) -> Vec<String> {
    text.split(';').map(str::trim).filter(|a| !a.is_empty()).map(String::from).collect()
}

/// The question on screen.
pub struct Sheet {
    pub ask: Ask,
    pub title: &'static str,
    pub body: String,
    /// Hint, and whether to hide what is typed.
    pub fields: Vec<(&'static str, bool)>,
    pub go: &'static str,
    /// A second way to answer.
    pub or: Option<(&'static str, Act)>,
    pub problem: String,
}

/// The passcode screen.
#[derive(Default)]
pub struct Lock {
    pub on: bool,
    pub wrong: bool,
    /// Whether there is a passcode at all.
    pub set: bool,
}

/// Lists in the settings that are only loaded on demand.
#[derive(Default)]
pub struct Lists {
    pub devices: Option<Vec<Device>>,
    pub webs: Option<Vec<Device>>,
    pub blocked: Option<Vec<Person>>,
}

/// A highlight colour with its matching bubble and small-print shades.
pub struct Accent {
    pub link: u32,
    pub bubble: u32,
    pub note: u32,
}

pub const ACCENTS: [Accent; 6] = [
    Accent { link: 0xff6cb8ff, bubble: 0xff16324f, note: 0xff8fb0cf },
    Accent { link: 0xffb9a0ff, bubble: 0xff2f2350, note: 0xffaa9fd0 },
    Accent { link: 0xff6fdfa4, bubble: 0xff133a2a, note: 0xff8dbfa6 },
    Accent { link: 0xffffb469, bubble: 0xff452a10, note: 0xffcfab85 },
    Accent { link: 0xffff93bd, bubble: 0xff471c31, note: 0xffd09bb2 },
    Accent { link: 0xffe4e4e8, bubble: 0xff29292c, note: 0xffa6a6ab },
];

/// One message in the open chat plus its cached layout.
pub struct Row {
    pub msg: Msg,
    pub lay: Option<Lay>,
    pub failed: bool,
    pub revealed: bool,
    pub born: Instant,
    /// Just arrived: the list still has to make room for it.
    pub fresh: bool,
}

impl Row {
    pub fn new(msg: Msg) -> Self {
        Self { msg, lay: None, failed: false, revealed: false, born: Instant::now() - Duration::from_secs(9), fresh: false }
    }

    fn arriving(msg: Msg) -> Self {
        Self { born: Instant::now(), fresh: true, ..Self::new(msg) }
    }
}

pub struct Lay {
    pub for_width: f32,
    pub h: f32,
    pub bubble: Rect,
    pub text: Option<(IDWriteTextLayout, f32)>,
    pub web: Option<(IDWriteTextLayout, f32, f32)>,
    pub media: Rect,
    /// Height of the buttons below.
    pub keys: f32,
    pub links: Vec<(Rect, Act)>,
    pub spoilers: Vec<Rect>,
    pub quote: Option<(String, String)>,
    pub footer: String,
}

pub struct Open {
    pub id: ChatId,
    pub rows: Vec<Row>,
    pub more: bool,
    pub loading: bool,
    /// Distance from the newest message, so new history never shifts the view.
    pub scroll: Spring,
    pub target: f32,
    /// Fades the history in once it is there.
    pub shown: Spring,
    /// When its history arrived.
    pub born: Instant,
    pub reply: Option<i32>,
    pub editing: Option<i32>,
    pub typing: Option<Instant>,
    pub ad: Option<Sponsored>,
    pub ad_seen: bool,
    /// Jumped to somewhere in the past: the newest messages are not loaded.
    pub past: bool,
    /// Whether the answers a bot offers are shown.
    pub keys: bool,
    /// Searching in this chat, and what was found.
    pub find: Option<Option<Vec<Msg>>>,
}

impl Open {
    fn new(id: ChatId) -> Self {
        Self {
            id,
            rows: Vec::new(),
            more: false,
            loading: true,
            scroll: Spring::default(),
            target: 0.0,
            shown: Spring::default(),
            born: Instant::now(),
            reply: None,
            editing: None,
            typing: None,
            ad: None,
            ad_seen: false,
            past: false,
            keys: true,
            find: None,
        }
    }

    /// The answers a bot offers at the moment.
    pub fn keyboard(&self) -> &[Vec<String>] {
        self.rows.iter().rev().find_map(|r| r.msg.keyboard.as_deref()).unwrap_or_default()
    }
}

/// What the island is currently saying.
#[derive(Clone)]
pub struct Toast {
    pub account: AccountId,
    pub chat: Option<Chat>,
    pub icon: char,
    pub over: String,
    pub title: String,
    pub body: String,
    pub button: Option<(String, Act)>,
    pub until: Option<Instant>,
    pub percent: Option<u8>,
    /// How many messages of this chat it stands for.
    pub count: u32,
}

/// An island: its size, what it shows, and what it showed before while the two blend.
pub struct Face {
    pub size: [Spring; 2],
    pub now: Option<Toast>,
    pub was: Option<Toast>,
    pub blend: Spring,
    pub at: Rect,
}

impl Default for Face {
    fn default() -> Self {
        Self { size: [Spring::rest(120.0), Spring::rest(30.0)], now: None, was: None, blend: Spring::rest(1.0), at: Rect::default() }
    }
}

pub enum Picture {
    Loading,
    Failed,
    Ready { image: Image, bytes: usize, used: u32 },
}

/// A GIF, sticker, video or voice message.
pub enum Moving {
    Loading,
    Failed,
    Ready { clip: Box<Clip>, image: Option<Image>, last: Instant, used: u32 },
}

/// The one thing that plays with sound.
pub struct Playing {
    pub id: i32,
    pub key: u64,
    _sound: Option<win::Sound>,
}

#[derive(Clone, Copy)]
pub struct Menu {
    pub of: MenuOf,
    pub x: f32,
    pub y: f32,
}

pub struct Ui {
    pub hwnd: HWND,
    pub g: Gfx,
    pub cmd: net::Commands,
    pub out: net::Out,
    pub demo: bool,
    pub settings: Settings,
    /// Whose chats are on screen, everybody who is logged in, and what the others show.
    pub account: AccountId,
    pub logins: Vec<Login>,
    pub parked: HashMap<AccountId, Seat>,
    /// Working on an event for an account that is not on screen.
    pub aside: bool,
    pub lock: Lock,
    pub sheet: Option<Sheet>,
    /// A newer version, and whether it is being installed.
    pub release: Option<Release>,
    pub updating: bool,
    pub screen: Screen,
    pub busy: bool,
    /// What went wrong on a login screen, shown right there.
    pub problem: String,
    /// The key was set up a moment ago, so the next code is the second one.
    pub second_code: bool,
    pub link: Link,
    pub me: String,
    pub chats: Vec<Chat>,
    pub more_chats: bool,
    pub loading_chats: bool,
    pub found: Option<Vec<Chat>>,
    pub open: Option<Open>,
    pub show_settings: bool,
    /// The page about the open chat.
    pub show_info: bool,
    pub about: Option<Box<About>>,
    pub profile: Option<Box<Profile>>,
    pub rules: Option<Box<Rules>>,
    pub lists: Lists,
    pub tab: usize,
    /// Which chats are listed: all, unread, people, groups, channels, bots, archive.
    pub filter: u8,
    /// Messages waiting for a chat to go to.
    pub forward: Option<(ChatId, i32)>,
    pub drafts: HashMap<ChatId, String>,
    pub edits: [Edit; FIELDS],
    pub focus: Option<Field>,
    pub toast: Option<Toast>,
    pub menu: Option<Menu>,
    /// Photo shown full-window.
    pub viewer: Option<i32>,
    pub stories: Vec<crate::stories::Story>,
    pub story: Option<usize>,
    /// What to keep drawing while the menu and the photo fade out.
    pub closing: (Option<Menu>, Option<i32>),
    pub pictures: HashMap<u64, Picture>,
    pub clips: HashMap<u64, Moving>,
    pub playing: Option<Playing>,
    /// A voice message being recorded, or waiting to be sent, and the chat it is for.
    pub voice: Option<(ChatId, Recorder)>,
    pub frame: u32,
    // Input
    pub hits: Vec<(Rect, Act)>,
    pub mouse: (f32, f32),
    pub hover: Option<Act>,
    pub pressed: Option<Act>,
    dragging: Option<Field>,
    /// Caret position for the IME window.
    pub caret: (f32, f32),
    pub focused: bool,
    pub list_scroll: (Spring, f32),
    pub pane_scroll: (Spring, f32),
    pub pane_max: f32,
    last_typing: Option<Instant>,
    pub presence: Option<bool>,
    next_tmp: i32,
    last_input: Instant,
    /// When to empty the clipboard, and whether it is still ours.
    wipe_at: Option<(Instant, u32)>,
    /// When to look for a new version.
    check_at: Option<Instant>,
    // Animation
    pub dirty: bool,
    pub animating: bool,
    pub motion: Motion,
    /// Off while something fades out: it can no longer be clicked.
    pub live: bool,
    pub visible: bool,
    /// Disconnected on purpose while nobody looks.
    asleep: bool,
    /// The icon near the clock is there, showing this many unread messages.
    tray: Option<i32>,
    chimed: Option<Instant>,
    /// When the chat list first had something to show, and when the settings page was opened.
    pub born: [Instant; 2],
    pub last_frame: Instant,
    pub dt: f32,
    pub eased: HashMap<(u8, i64), Spring>,
    /// Where each chat sits in the list, so reordering glides.
    pub places: HashMap<ChatId, Spring>,
    /// What each area shows and how far it has faded in.
    pub views: [(i64, Spring); 3],
    pub island: Face,
    /// The island on the desktop.
    pub pop: Option<Pop>,
    /// Which part of the settings page is being drawn, and where drawing was before it.
    pub wave: (usize, Option<windows_numerics::Matrix3x2>),
}

impl Ui {
    pub fn new(hwnd: HWND, g: Gfx, cmd: net::Commands, out: net::Out, settings: Settings, demo: bool) -> Self {
        let mut ui = Self {
            hwnd,
            g,
            cmd,
            out,
            demo,
            settings,
            account: 0,
            logins: Vec::new(),
            parked: HashMap::new(),
            aside: false,
            lock: Lock::default(),
            sheet: None,
            release: None,
            updating: false,
            screen: Screen::Loading,
            busy: false,
            problem: String::new(),
            second_code: false,
            link: Link::Offline,
            me: String::new(),
            chats: Vec::new(),
            more_chats: false,
            loading_chats: false,
            found: None,
            open: None,
            show_settings: false,
            show_info: false,
            about: None,
            profile: None,
            rules: None,
            lists: Lists::default(),
            tab: 0,
            filter: 0,
            forward: None,
            drafts: HashMap::new(),
            edits: Default::default(),
            focus: None,
            toast: None,
            menu: None,
            viewer: None,
            stories: vec![],
            story: None,
            closing: (None, None),
            pictures: HashMap::new(),
            clips: HashMap::new(),
            playing: None,
            voice: None,
            frame: 0,
            hits: Vec::new(),
            mouse: (-1.0, -1.0),
            hover: None,
            pressed: None,
            dragging: None,
            caret: (0.0, 0.0),
            focused: true,
            list_scroll: Default::default(),
            pane_scroll: Default::default(),
            pane_max: 0.0,
            last_typing: None,
            presence: None,
            next_tmp: -1,
            last_input: Instant::now(),
            wipe_at: None,
            check_at: None,
            dirty: true,
            animating: false,
            motion: Motion::Full,
            live: true,
            visible: true,
            asleep: false,
            tray: None,
            chimed: None,
            born: [Instant::now(); 2],
            last_frame: Instant::now(),
            dt: 0.0,
            eased: HashMap::new(),
            places: HashMap::new(),
            views: Default::default(),
            island: Face::default(),
            pop: None,
            wave: (0, None),
        };
        ui.edits[Field::Composer as usize].multiline = true;
        ui.edits[Field::Proxy as usize].set(&ui.settings.proxy.clone());
        if ui.settings.on(Toggle::Updates) && !demo {
            ui.check_at = Some(Instant::now() + Duration::from_secs(8));
        }
        ui.apply_look();
        ui
    }

    /// Bring colours, text size and motion in line with the settings.
    pub fn apply_look(&mut self) {
        let size = [13.0, 14.0, 16.0, 18.5][self.settings.get(Choice::Text) as usize];
        self.g.set_look(self.accent().link, size);
        self.motion = match self.settings.get(Choice::Motion) {
            _ if !win::animations_enabled() => Motion::Off,
            0 => Motion::Full,
            1 => Motion::Calm,
            _ => Motion::Off,
        };
        if let Some(o) = &mut self.open {
            o.rows.iter_mut().for_each(|r| r.lay = None);
        }
        self.dirty = true;
    }

    pub fn accent(&self) -> &'static Accent {
        &ACCENTS[self.settings.get(Choice::Accent) as usize % ACCENTS.len()]
    }

    /// Whether closing the window leaves the app running for new messages.
    pub fn stays(&self) -> bool {
        self.settings.get(Choice::Idle) == 0 && (self.screen == Screen::Main || self.has_accounts()) && (!self.demo || cfg!(debug_assertions))
    }

    pub fn moving(&self) -> bool {
        self.visible && (self.dirty || self.animating)
    }

    pub fn unread(&self) -> i32 {
        unread(&self.chats)
    }

    /// No window any more, only the icon near the clock.
    pub fn hide(&mut self) {
        self.set_visible(false);
        self.tray = Some(-1);
        self.refresh_tray();
        if !self.settings.on(Toggle::Told) {
            self.settings.flip(Toggle::Told);
            self.save_settings();
            let mut t = Toast::info('\u{e8bd}', "New messages appear here", "To quit, right-click the icon near the clock");
            t.over = "Still running".into();
            t.button = Some(("Quit".into(), Act::Quit));
            self.show_on_desktop(t, 10.0);
        }
    }

    pub fn refresh_tray(&mut self) {
        let n = self.unread() + self.unread_elsewhere();
        if self.tray.is_some_and(|shown| shown != n) {
            self.tray = Some(n);
            let hint = if n > 0 { format!("Unofficial Telegram Reworked, {n} unread") } else { "Unofficial Telegram Reworked".into() };
            win::tray(self.hwnd, crate::WM_TRAY, Some(&hint));
        }
    }

    /// Explorer restarted and forgot the icon.
    pub fn renew_tray(&mut self) {
        self.tray = self.tray.map(|_| -1);
        self.refresh_tray();
    }

    /// The window is about to go away.
    pub fn closing(&mut self) {
        let place = win::placement(self.hwnd).filter(|_| self.settings.on(Toggle::Remember));
        if !self.demo && unsafe { IsWindowVisible(self.hwnd) }.as_bool() && place != self.settings.place {
            self.settings.place = place;
            self.save_settings();
        }
    }

    pub fn save_settings(&mut self) {
        let s = self.settings.clone();
        self.send(Cmd::Configure(s));
    }

    pub fn send(&mut self, cmd: Cmd) {
        if self.demo {
            for (to, ev) in demo::reply(self.account, cmd) {
                self.receive(to, ev);
            }
        } else {
            let _ = self.cmd.send((self.account, cmd));
        }
    }

    pub fn edit(&mut self, f: Field) -> &mut Edit {
        &mut self.edits[f as usize]
    }

    pub fn chat(&self, id: ChatId) -> Option<&Chat> {
        self.chats.iter().find(|c| c.id == id)
    }

    pub fn open_chat(&self) -> Option<&Chat> {
        self.chat(self.open.as_ref()?.id)
    }

    pub fn row(&self, id: i32) -> Option<&Row> {
        self.open.as_ref()?.rows.iter().find(|r| r.msg.id == id)
    }

    // -------------------------------------------------------- events

    pub fn event(&mut self, ev: Ev) {
        self.dirty = true;
        match ev {
            Ev::Link(l) => {
                self.link = l;
                // What was on its way will not arrive any more, and what failed gets a new chance.
                if !self.aside {
                    self.pictures.retain(|_, p| matches!(p, Picture::Ready { .. }));
                    self.clips.retain(|_, c| matches!(c, Moving::Ready { .. }));
                }
                // A new connection knows nothing about the old one's status.
                if l != Link::Online {
                    self.presence = None;
                } else if self.screen == Screen::Main && !self.aside {
                    self.focus_changed(self.focused);
                }
            }
            Ev::Accounts(list, active) => self.accounts(list, active),
            Ev::Is(id) => self.account = id,
            Ev::Gone => {
                self.reset_account();
                self.go(Screen::Loading);
            }
            Ev::Locked(wrong) => {
                self.lock.set = true;
                self.lock();
                (self.lock.wrong, self.busy) = (wrong, false);
                self.edit(Field::First).wipe();
            }
            Ev::Unlocked => {
                (self.lock.on, self.lock.wrong) = (false, false);
                self.busy = false;
                self.edit(Field::First).wipe();
                self.last_input = Instant::now();
                self.focus = (self.screen == Screen::Main).then_some(Field::Composer);
                self.focus_changed(self.focused);
                if let Some(r) = self.release.take_if(|r| r.version != self.settings.seen) {
                    self.announce_update(r);
                }
            }
            Ev::PasscodeSet(Ok(on)) => {
                self.lock.set = on;
                self.close_sheet();
                let text = if on { "Passcode set. Ctrl+L locks the app" } else { "Passcode removed" };
                self.show(Toast::info('\u{e72e}', "", text));
            }
            Ev::PasscodeSet(Err(why)) => {
                if let Some(s) = &mut self.sheet {
                    s.problem = why.into();
                }
            }
            Ev::Release(r) => self.announce_update(*r),
            Ev::CheckLater if self.settings.on(Toggle::Updates) => {
                self.check_at = Some(Instant::now() + Duration::from_secs(1800));
                self.schedule();
            }
            Ev::CheckLater => {}
            Ev::UpToDate => self.show(Toast::info('\u{e73e}', "Up to date", concat!("Version ", env!("CARGO_PKG_VERSION"), " is the newest one"))),
            // No key yet: the login sets one up on the way.
            Ev::NeedApi if self.settings.key().is_none() => self.go(Screen::Phone),
            Ev::NeedApi => self.go(Screen::Api),
            Ev::NeedSetupCode => self.go(Screen::SetupCode),
            Ev::Key(id, hash) => {
                (self.settings.api_id, self.settings.api_hash) = (id, hash);
                self.second_code = true;
            }
            Ev::NeedLogin => {
                self.reset_account();
                self.go(Screen::Qr(String::new()));
                if self.visible {
                    self.send(Cmd::Qr);
                } else {
                    // Logged out from another device: no point in renewing codes nobody sees.
                    self.asleep = true;
                    self.send(Cmd::Sleep);
                }
            }
            Ev::Qr(url) => {
                if matches!(self.screen, Screen::Qr(_)) {
                    self.screen = Screen::Qr(url);
                }
            }
            Ev::NeedCode => self.go(Screen::Code),
            Ev::NeedPassword(hint) => self.go(Screen::Password(hint)),
            Ev::Probed { proxy, vpn } => self.probed(proxy, vpn),
            Ev::Stories(list) => (self.stories, self.story) = (list, None),
            Ev::Ready { name } => {
                self.send(Cmd::Stories);
                self.me = name;
                self.second_code = false;
                if self.screen != Screen::Main {
                    self.go(Screen::Main);
                }
                if !self.aside {
                    self.focus_changed(self.focused);
                    self.welcome_update();
                }
                if !self.visible && !self.asleep && self.settings.get(Choice::Idle) == 2 {
                    // Minimised while it was still loading.
                    self.asleep = true;
                    self.send(Cmd::Sleep);
                    return;
                }
                if let Some(o) = self.open.as_ref().filter(|o| !o.past) {
                    let chat = o.id;
                    self.send(Cmd::History { chat, before: 0 });
                }
            }
            Ev::Chats { list, reset, more } => {
                self.loading_chats = false;
                self.more_chats = more;
                if self.chats.is_empty() && !self.aside {
                    self.born[0] = Instant::now();
                }
                if reset {
                    // Keep the open chat even if it is not on the first page.
                    let keep = self.open.as_ref().map(|o| o.id);
                    self.chats.retain(|c| Some(c.id) == keep);
                }
                for c in list {
                    match self.chats.iter_mut().find(|x| x.id == c.id) {
                        Some(old) => *old = c,
                        None => self.chats.push(c),
                    }
                }
                self.sort_chats();
                self.mark_read();
            }
            Ev::Found(list) => self.found = Some(list),
            Ev::History { chat, before, list, more } => {
                let Some(o) = self.open.as_mut().filter(|o| o.id == chat) else { return };
                // An answer to a question nobody has any more: the view has jumped since.
                let page = before != 0 && !o.rows.is_empty();
                if !page && o.past != (before != 0) {
                    return;
                }
                o.loading = false;
                o.more = more;
                let mut fresh: Vec<Row> = list.into_iter().rev().map(Row::new).collect();
                if !page {
                    // Fresh page: keep only messages still being sent.
                    if o.rows.is_empty() {
                        o.born = Instant::now();
                    }
                    fresh.extend(o.rows.drain(..).filter(|r| r.msg.id < 0));
                    o.rows = fresh;
                } else {
                    fresh.retain(|r| r.msg.id < before);
                    // Grouping depends on the neighbour above, so measure again.
                    o.rows.iter_mut().for_each(|r| r.lay = None);
                    o.rows.splice(0..0, fresh);
                }
                self.mark_read();
            }
            Ev::New { chat, msg } => self.incoming(chat, msg),
            Ev::Edited { chat, msg } => {
                if let Some(r) = self.find(chat, msg.id) {
                    r.msg = msg;
                    r.lay = None;
                }
            }
            Ev::Sent { chat, tmp, msg } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    (c.date, c.preview, c.last) = (msg.date, preview(&msg, c.kind), c.last.max(msg.id));
                    self.sort_chats();
                }
                let Some(o) = self.open.as_mut().filter(|o| o.id == chat && !o.past) else { return };
                let known = o.rows.iter().any(|r| r.msg.id == msg.id);
                match o.rows.iter().position(|r| r.msg.id == tmp && tmp < 0) {
                    Some(i) if known => drop(o.rows.remove(i)),
                    Some(i) => {
                        o.rows[i].msg = msg;
                        o.rows[i].lay = None;
                    }
                    None if !known => o.rows.push(Row::new(msg)),
                    None => {}
                }
            }
            Ev::VoiceBack { chat, voice } => {
                if self.voice.is_none() {
                    self.voice = Some((chat, Recorder::again(voice)));
                }
            }
            Ev::SendFailed { chat, tmp } => {
                if let Some(r) = self.find(chat, tmp) {
                    r.failed = true;
                    r.lay = None;
                }
            }
            Ev::Deleted { chat, ids } => {
                let Some(o) = &mut self.open else { return };
                // Ids without a chat are global to private chats and small groups only.
                if chat.map_or(o.id > -1_000_000_000_000 && o.id < SECRET, |c| c == o.id) {
                    o.rows.retain(|r| !ids.contains(&r.msg.id));
                    o.rows.iter_mut().for_each(|r| r.lay = None);
                }
            }
            Ev::Poll { id, results, closed } => {
                for r in self.open.iter_mut().flat_map(|o| &mut o.rows) {
                    if let Some(p) = r.msg.poll.as_mut().filter(|p| p.id == id) {
                        crate::convert::tally(p, &results);
                        p.closed = closed.unwrap_or(p.closed);
                        r.lay = None;
                    }
                }
            }
            Ev::Reactions { chat, id, text } => {
                if let Some(r) = self.find(chat, id) {
                    r.msg.reactions = text;
                    r.lay = None;
                }
            }
            Ev::ReadIn { chat, unread } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    c.unread = unread;
                }
                if unread == 0 {
                    self.forget_toast(chat);
                }
            }
            Ev::Muted { chat, on } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    c.muted = on;
                }
            }
            Ev::Pinned { chat, on } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    c.pinned = on;
                }
                self.sort_chats();
            }
            Ev::Archived { chat, on } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    c.archived = on;
                }
            }
            Ev::ChatGone(chat) => {
                self.chats.retain(|c| c.id != chat);
                self.drafts.remove(&chat);
                if self.open.as_ref().is_some_and(|o| o.id == chat) {
                    self.open = None;
                    if !self.aside {
                        self.show_info = false;
                        self.edit(Field::Composer).set("");
                    }
                }
                self.forget_toast(chat);
            }
            Ev::Cleared(chat) => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    (c.preview, c.unread) = (String::new(), 0);
                }
                if let Some(o) = self.open.as_mut().filter(|o| o.id == chat) {
                    o.rows.clear();
                }
            }
            Ev::Changed(new) => match self.chats.iter_mut().find(|c| c.id == new.id) {
                Some(c) if c.kind == Kind::Secret => *c = *new,
                Some(c) => (c.name, c.username, c.photo) = (new.name, new.username, new.photo),
                None if new.kind == Kind::Secret => self.chats.push(*new),
                None => {}
            },
            Ev::Show(mut chat) => {
                let id = chat.id;
                match self.chats.iter_mut().find(|c| c.id == id) {
                    Some(c) => (c.left, c.can_send, c.status) = (chat.left, chat.can_send, chat.status),
                    None => {
                        // New or just joined: it belongs to the top.
                        if chat.date == 0 && !chat.left && matches!(chat.kind, Kind::Group | Kind::Channel) {
                            chat.date = now();
                        }
                        self.chats.push(*chat);
                    }
                }
                self.sort_chats();
                self.close_sheet();
                self.open(id);
            }
            Ev::About(a) => self.about = Some(a),
            Ev::Results { chat, list } => {
                if let Some(o) = self.open.as_mut().filter(|o| o.id == chat && o.find.is_some()) {
                    o.find = Some(Some(list));
                }
            }
            Ev::Profile(p) => {
                self.profile = Some(p);
                self.close_sheet();
            }
            Ev::Rules(r) => self.rules = Some(r),
            Ev::Blocked(list) => self.lists.blocked = Some(list),
            Ev::Webs(list) => self.lists.webs = Some(list),
            Ev::Url(url) => return self.act(Act::Link { url, ask: true }),
            Ev::Clip { key, clip } => self.clip_arrived(key, clip),
            Ev::ReadOut { chat, max } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat) {
                    c.read_out = c.read_out.max(max);
                }
            }
            Ev::Typing(chat) => {
                if let Some(o) = self.open.as_mut().filter(|o| o.id == chat) {
                    o.typing = Some(Instant::now() + Duration::from_secs(6));
                }
            }
            Ev::Status { chat, text } => {
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat && c.kind == Kind::User && !c.bot) {
                    c.status = text;
                }
            }
            Ev::Image { key, pixels } => {
                let ready = |g: &Gfx, used| {
                    let p = pixels.as_ref()?;
                    Some(Picture::Ready { image: g.upload(p).ok()?, bytes: p.data.len(), used })
                };
                // Whoever stopped waiting, for example by being minimised, asks again later.
                if let Some(p) = self.pictures.get_mut(&key) {
                    *p = ready(&self.g, self.frame).unwrap_or(Picture::Failed);
                    self.evict();
                }
                if let Some(pop) = &mut self.pop
                    && let Some(p) = pop.pictures.get_mut(&key)
                {
                    *p = ready(&pop.g, 0).unwrap_or(Picture::Failed);
                    pop.dirty = true;
                }
            }
            Ev::Progress { name, percent } => {
                let mut t = Toast::info('\u{e896}', "Downloading", &name);
                t.percent = Some(percent);
                t.until = None;
                self.toast = Some(t);
            }
            Ev::Saved(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                let mut t = Toast::info('\u{e73e}', "Saved to Downloads", &name);
                t.button = Some(("Show".into(), Act::ShowFile(path)));
                self.show(t);
            }
            Ev::Sponsored { chat, ad } => {
                if let Some(o) = self.open.as_mut().filter(|o| o.id == chat) {
                    o.ad = ad;
                }
            }
            Ev::Devices(d) => self.lists.devices = Some(d),
            Ev::Info(text) => self.show(Toast::info('\u{e946}', "", &text)),
            Ev::Error(text) => {
                self.busy = false;
                self.updating = false;
                if let Some(s) = &mut self.sheet {
                    s.problem = text;
                    return;
                }
                if text.starts_with(TOO_MANY) {
                    // Every further try can make the pause longer, so remember it.
                    self.settings.paused = now() + 24 * 3600;
                    self.save_settings();
                    if self.screen == Screen::Phone {
                        return;
                    }
                }
                if matches!(self.screen, Screen::Main | Screen::Loading | Screen::Qr(_)) {
                    self.show(Toast::info('\u{e7ba}', "Something went wrong", &text));
                } else {
                    self.problem = text;
                }
            }
            Ev::Picked(path) if self.show_settings => {
                self.show(Toast::info('\u{e896}', "", "Changing your photo"));
                self.send(Cmd::Own(Own::Photo(path)));
            }
            Ev::Picked(path) => self.send_file(path),
        }
        self.schedule();
        self.refresh_tray();
    }

    /// The messages were read, here or on another device.
    fn forget_toast(&mut self, id: ChatId) {
        let account = self.account;
        let about = |t: &Toast| t.account == account && t.chat.as_ref().is_some_and(|c| c.id == id);
        if self.toast.as_ref().is_some_and(about) {
            self.toast = None;
        }
        if let Some(p) = self.pop.as_mut().filter(|p| about(&p.toast)) {
            p.leave();
        }
    }

    fn find(&mut self, chat: ChatId, id: i32) -> Option<&mut Row> {
        self.open.as_mut().filter(|o| o.id == chat)?.rows.iter_mut().find(|r| r.msg.id == id)
    }

    fn incoming(&mut self, fresh: Chat, msg: Msg) {
        let id = fresh.id;
        let own = msg.out || msg.sender_id == self.account;
        let seen = self.watching() && self.open.as_ref().is_some_and(|o| o.id == id && o.target < 60.0);
        match self.chats.iter_mut().find(|c| c.id == id) {
            // These know themselves what was read.
            Some(c) if c.kind == Kind::Secret => *c = fresh,
            Some(c) => {
                (c.muted, c.archived) = (fresh.muted, fresh.archived);
                (c.left, c.can_send) = (fresh.left, fresh.can_send);
                // After a reconnect the list may already include this message.
                if msg.id > c.last {
                    (c.date, c.preview, c.last) = (fresh.date, fresh.preview, msg.id);
                    c.unread = if own { 0 } else { c.unread + 1 };
                }
            }
            None => self.chats.push(Chat { unread: if own { 0 } else { fresh.unread.max(1) }, ..fresh }),
        }
        self.sort_chats();
        // Caught up after a reconnect, but read on another device in the meantime.
        let read = self.chat(id).is_some_and(|c| c.unread == 0);
        let chat = self.chat(id).filter(|_| !read).cloned();
        if let Some(o) = self.open.as_mut().filter(|o| o.id == id) {
            o.typing = None;
            if !o.past && !o.rows.iter().any(|r| r.msg.id == msg.id) {
                o.rows.push(Row::arriving(msg.clone()));
            }
        }
        if seen {
            self.mark_read();
        } else if let Some(chat) = chat.filter(|c| self.worth_showing(c) && !own && !msg.service) {
            self.announce(chat, msg.silent);
        }
    }

    fn worth_showing(&self, c: &Chat) -> bool {
        let who = match self.settings.get(Choice::Who) {
            0 => true,
            1 => c.kind != Kind::Channel,
            _ => matches!(c.kind, Kind::User | Kind::Saved | Kind::Secret) && !c.bot,
        };
        who && self.settings.on(Toggle::Popups) && !c.muted && !c.archived
    }

    /// In the window while that is in front, otherwise at the top of the desktop.
    fn announce(&mut self, chat: Chat, silent: bool) {
        let front = self.focused && self.visible;
        if !front && self.settings.on(Toggle::Quiet) && !self.demo && win::do_not_disturb() {
            return;
        }
        // One sound is enough when several messages arrive at once.
        if self.settings.on(Toggle::Sound) && !silent && self.playing.is_none() && self.chimed.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.chimed = Some(Instant::now());
            win::chime();
        }
        let desktop = !front && self.settings.on(Toggle::Desktop);
        let shown = if desktop { self.pop.as_ref().filter(|p| !p.leaving).map(|p| &p.toast) } else { self.toast.as_ref() };
        let same = |t: &&Toast| t.account == self.account && t.chat.as_ref().is_some_and(|c| c.id == chat.id);
        let count = 1 + shown.filter(same).map_or(0, |t| t.count);
        let secs = [4.0, 6.0, 10.0, 20.0][self.settings.get(Choice::Stay) as usize];
        let mut over = if count > 1 { format!("{count} new messages") } else { "New message".into() };
        if self.logins.len() > 1 && !self.lock.on {
            over += &format!(" · {}", self.me);
        }
        let open = Some(("Open".into(), Act::OpenIn(self.account, chat.id)));
        if self.lock.on {
            // Whoever sees the screen may not be the one who knows the passcode.
            let t = Toast { over, button: open, until: Some(Instant::now() + Duration::from_secs_f32(secs)), count, ..Toast::info('\u{e72e}', "Locked", "") };
            return if desktop {
                self.show_on_desktop(t, secs)
            };
        }
        let t = Toast {
            account: self.account,
            over,
            title: chat.name.clone(),
            body: if self.settings.on(Toggle::Previews) { chat.preview.clone() } else { String::new() },
            button: open,
            chat: Some(chat),
            until: Some(Instant::now() + Duration::from_secs_f32(secs)),
            count,
            ..Toast::info(' ', "", "")
        };
        // A pending question keeps the window's island; the unread badge is enough.
        let asking = self.toast.as_ref().is_some_and(|t| t.chat.is_none() && t.button.is_some());
        if desktop {
            self.show_on_desktop(t, secs);
        } else if self.visible && !asking {
            self.show(t);
        }
    }

    fn sort_chats(&mut self) {
        self.chats.sort_by_key(|c| (!c.pinned, -c.date));
    }

    /// Somebody is looking at the open chat.
    fn watching(&self) -> bool {
        self.focused && self.visible && !self.show_settings && !self.show_info && !self.aside && !self.lock.on
    }

    fn mark_read(&mut self) {
        if !self.watching() {
            return;
        }
        let Some(o) = self.open.as_ref().filter(|o| o.target < 60.0 && !o.rows.is_empty() && !o.past) else { return };
        let id = o.id;
        if let Some(c) = self.chats.iter_mut().find(|c| c.id == id && c.unread > 0) {
            c.unread = 0;
            self.send(Cmd::Read(id));
        }
    }

    fn reset_account(&mut self) {
        self.chats.clear();
        self.open = None;
        (self.about, self.profile, self.rules, self.lists) = Default::default();
        self.drafts.clear();
        self.places.clear();
        if self.aside {
            return;
        }
        self.found = None;
        (self.show_settings, self.show_info) = (false, false);
        self.forward = None;
        if let Some(p) = &mut self.pop {
            p.leave();
        }
        self.put_away();
        self.pictures.clear();
        self.clips.clear();
    }

    /// Close whatever floats above the chats.
    pub fn put_away(&mut self) {
        (self.menu, self.viewer, self.closing) = (None, None, (None, None));
        (self.stories, self.story) = (vec![], None);
        self.close_sheet();
        self.stop();
        self.voice = None;
        self.toast = None;
    }

    /// The microphone is only open while its picture is on screen.
    pub fn hush(&mut self) {
        if let Some((_, r)) = &mut self.voice {
            r.stop();
        }
    }

    /// Whether the composer shows a recording.
    pub fn recording(&self) -> bool {
        self.open.as_ref().is_some_and(|o| self.records(o))
    }

    /// The same while drawing, when the open chat is taken out.
    pub fn records(&self, o: &Open) -> bool {
        o.editing.is_none() && self.voice.as_ref().is_some_and(|v| v.0 == o.id)
    }

    fn go(&mut self, screen: Screen) {
        self.busy = false;
        self.problem.clear();
        if self.aside {
            self.screen = screen;
            return;
        }
        self.edit(Field::First).wipe();
        self.edit(Field::Second).wipe();
        self.focus = match screen {
            Screen::Main => Some(Field::Composer),
            Screen::Loading | Screen::Qr(_) => None,
            _ => Some(Field::First),
        };
        if screen == Screen::Api && self.settings.api_id > 0 {
            let s = self.settings.clone();
            self.edit(Field::First).set(&s.api_id.to_string());
            self.edit(Field::Second).set(&s.api_hash);
        }
        self.screen = screen;
    }

    pub fn show(&mut self, t: Toast) {
        self.toast = Some(t);
        self.schedule();
    }

    /// Arm a single one-shot timer for the next thing that is due. No timer, no wakeups.
    pub fn schedule(&mut self) {
        let typing = self.open.as_ref().and_then(|o| o.typing);
        let toast = self.toast.as_ref().and_then(|t| t.until);
        let lock = self.idle_limit().map(|limit| self.last_input + limit);
        let next = [typing, toast, lock, self.wipe_at.map(|w| w.0), self.check_at].into_iter().flatten().min();
        unsafe {
            match next {
                Some(at) => {
                    let ms = at.saturating_duration_since(Instant::now()).as_millis() as u32 + 10;
                    SetTimer(Some(self.hwnd), 1, ms, None);
                }
                None => _ = KillTimer(Some(self.hwnd), 1),
            }
        }
    }

    /// How long nobody may touch anything before the app locks itself.
    fn idle_limit(&self) -> Option<Duration> {
        let minutes = [0, 1, 5, 60, 480][self.settings.get(Choice::AutoLock) as usize];
        (minutes > 0 && self.lock.set && !self.lock.on).then(|| Duration::from_secs(minutes * 60))
    }

    pub fn timer(&mut self) {
        let now = Instant::now();
        if let Some(t) = &mut self.toast
            && t.until.is_some_and(|u| u <= now)
        {
            if self.island.at.has(self.mouse.0, self.mouse.1) {
                // Still being read.
                t.until = Some(now + Duration::from_secs(1));
            } else {
                self.toast = None;
            }
        }
        if let Some(o) = &mut self.open
            && o.typing.is_some_and(|t| t <= now)
        {
            o.typing = None;
        }
        if self.idle_limit().is_some_and(|limit| self.last_input.elapsed() >= limit) {
            self.lock();
        }
        if let Some((_, number)) = self.wipe_at.take_if(|w| w.0 <= now) {
            win::wipe_clip(self.hwnd, number);
        }
        if self.check_at.is_some_and(|t| t <= now) {
            self.check_at = Some(now + Duration::from_secs(12 * 3600));
            self.send(Cmd::CheckUpdate { asked: false });
        }
        self.dirty = true;
        self.schedule();
    }

    // -------------------------------------------------------- lock, updates, questions

    pub fn lock(&mut self) {
        if !self.lock.set {
            return self.show(Toast::info('\u{e72e}', "No passcode yet", "Set one in the settings under Security"));
        }
        self.stash_draft();
        self.put_away();
        if let Some(p) = &mut self.pop {
            p.leave();
        }
        (self.lock.on, self.lock.wrong) = (true, false);
        self.edit(Field::First).wipe();
        self.focus = Some(Field::First);
        self.dirty = true;
    }

    fn announce_update(&mut self, r: Release) {
        let new = self.settings.seen != r.version;
        let mut t = Toast::info('\u{e896}', "Update available", &format!("Version {} is ready", r.version));
        t.button = Some((if update::installed() { "Update" } else { "Get it" }.into(), Act::Update));
        t.until = None;
        let version = r.version.clone();
        self.release = Some(r);
        if self.lock.on || !self.visible && (!new || win::do_not_disturb()) {
            // Told after unlocking, or the next time it is looked up.
            return;
        }
        if self.visible {
            self.show(t);
        } else {
            self.show_on_desktop(t, 15.0);
        }
        if new {
            self.settings.seen = version;
            self.save_settings();
        }
    }

    /// The user was told about a new version, and here it is.
    fn welcome_update(&mut self) {
        if self.settings.seen != env!("CARGO_PKG_VERSION") || !self.visible {
            return;
        }
        self.settings.seen.clear();
        self.save_settings();
        let mut t = Toast::info('\u{e73e}', "Updated", concat!("This is version ", env!("CARGO_PKG_VERSION")));
        let news = format!("https://github.com/{}/releases/tag/v{}", update::PROJECT, env!("CARGO_PKG_VERSION"));
        t.button = Some(("What is new".into(), Act::Link { url: news, ask: false }));
        t.until = Some(Instant::now() + Duration::from_secs(20));
        self.show(t);
    }

    pub fn close_sheet(&mut self) {
        if self.sheet.take().is_some() {
            for f in SHEET_FIELDS {
                self.edit(f).wipe();
            }
            self.focus = (!self.show_settings).then_some(Field::Composer);
        }
    }

    fn ask(&mut self, ask: Ask) {
        self.close_sheet();
        let p = self.profile.clone().unwrap_or_default();
        let name = |id| self.chat(id).map(|c| c.name.clone()).unwrap_or_default();
        let new = |title, body: &str, fields: &[(&'static str, bool)], go| Sheet {
            ask: ask.clone(),
            title,
            body: body.into(),
            fields: fields.to_vec(),
            go,
            or: None,
            problem: String::new(),
        };
        let mut start = [String::new(), String::new()];
        let sheet = match &ask {
            Ask::Group => new("New group", "People can join with the invite link on the group's page.", &[("Name of the group", false)], "Create"),
            Ask::Channel => new("New channel", "Only you can post. Others read along.", &[("Name of the channel", false)], "Create"),
            Ask::Poll(_, many) => {
                let fields = [("Question", false), ("Answers, separated by ;", false)];
                let mut s = new("New poll", if *many { "People may pick several answers." } else { "People pick one answer." }, &fields, "Send");
                let Ask::Poll(chat, _) = ask else { unreachable!() };
                s.or = Some((if *many { "Allow only one answer" } else { "Allow several answers" }, Act::PollMany(chat, !*many)));
                s
            }
            Ask::Join => new("Join a chat", "Paste an invite link, or type a public name such as @durov.", &[("Link or name", false)], "Open"),
            Ask::Name => {
                start = [p.first, p.last];
                new("Your name", "Everybody can see it.", &[("First name", false), ("Last name, optional", false)], "Save")
            }
            Ask::Bio => {
                start[0] = p.bio;
                new("Your bio", "A few words about you. Leave it empty to remove it.", &[("Up to 70 characters", false)], "Save")
            }
            Ask::Username => {
                start[0] = p.username;
                new(
                    "Your username",
                    "Anybody can find you by it. Leave it empty to be found less easily.",
                    &[("5 or more letters, digits or _", false)],
                    "Save",
                )
            }
            Ask::Title(id) => {
                start[0] = name(*id);
                new("Rename", "Everybody in the chat sees the new name.", &[("Name", false)], "Save")
            }
            Ask::Text(id) => {
                start[0] = self.about.as_ref().filter(|a| a.chat == *id).map(|a| a.text.clone()).unwrap_or_default();
                new("Description", "Shown on the page about this chat.", &[("Description", false)], "Save")
            }
            Ask::Passcode if self.lock.set => {
                let fields = [("Current passcode", true), ("New passcode", true), ("New passcode again", true)];
                new("Change passcode", "Nobody can recover it for you, not even Telegram.", &fields, "Change")
            }
            Ask::Passcode => {
                let fields = [("Passcode", true), ("The same again", true)];
                new(
                    "Set a passcode",
                    "It encrypts your logins and secret chats on this PC once more. If you forget it, you have to log in again.",
                    &fields,
                    "Set",
                )
            }
            Ask::NoPasscode => new("Remove passcode", "Whoever uses your Windows account can then open your chats.", &[("Current passcode", true)], "Remove"),
            Ask::Clear(id) => {
                let mut s = new("Clear history?", &format!("All messages with {} disappear. This cannot be undone.", name(*id)), &[], "Only for me");
                let tweak = Tweak::Clear { both: true };
                match self.chat(*id).map(|c| c.kind) {
                    Some(Kind::Secret) => s.go = "Clear for both",
                    Some(Kind::User) => s.or = Some(("For both of us", Act::Tweak(*id, tweak))),
                    _ => {}
                }
                s
            }
            Ask::Delete(id) => {
                let mut s = new("Delete chat?", &format!("The chat with {} and its messages disappear. This cannot be undone.", name(*id)), &[], "Only for me");
                match self.chat(*id).map(|c| c.kind) {
                    Some(Kind::Secret) => (s.go, s.or) = ("Close and delete", None),
                    _ => s.or = Some(("For both of us", Act::Tweak(*id, Tweak::Leave { delete: true }))),
                }
                s
            }
        };
        for (f, text) in SHEET_FIELDS.into_iter().zip(start) {
            self.edit(f).set(&text);
        }
        self.focus = (!sheet.fields.is_empty()).then_some(Field::First);
        self.sheet = Some(sheet);
    }

    fn answer(&mut self) {
        let Some(sheet) = &self.sheet else { return };
        let ask = sheet.ask.clone();
        let [a, b, c] = SHEET_FIELDS.map(|f| self.edits[f as usize].string());
        let first = a.trim().to_string();
        let problem = match &ask {
            Ask::Group | Ask::Channel | Ask::Join | Ask::Name | Ask::Title(_) if first.is_empty() => "This cannot stay empty",
            Ask::Poll(..) if first.is_empty() => "Ask something",
            Ask::Poll(..) if !(2..=10).contains(&choices(&b).len()) => "Give two to ten answers",
            Ask::Passcode => {
                let (new, again) = if self.lock.set { (&b, &c) } else { (&a, &b) };
                match () {
                    _ if new.chars().count() < 4 => "Use at least 4 characters",
                    _ if new != again => "The two are not the same",
                    _ => "",
                }
            }
            _ => "",
        };
        if let Some(s) = &mut self.sheet {
            s.problem = problem.into();
        }
        if !problem.is_empty() {
            return;
        }
        let cmd = match ask {
            Ask::Group | Ask::Channel => Cmd::Create { title: first, channel: ask == Ask::Channel },
            Ask::Join => Cmd::Join(first),
            Ask::Poll(chat, multiple) => Cmd::NewPoll { chat, question: first, answers: choices(&b), multiple },
            Ask::Name => Cmd::Own(Own::Name(first, b.trim().into())),
            Ask::Bio => Cmd::Own(Own::Bio(first)),
            Ask::Username => Cmd::Own(Own::Username(first.trim_start_matches('@').into())),
            Ask::Title(id) => Cmd::Tweak(id, Tweak::Title(first)),
            Ask::Text(id) => Cmd::Tweak(id, Tweak::Text(first)),
            Ask::Passcode if self.lock.set => return self.send(Cmd::Passcode { old: a, new: Some(b) }),
            Ask::Passcode => return self.send(Cmd::Passcode { old: String::new(), new: Some(a) }),
            Ask::NoPasscode => return self.send(Cmd::Passcode { old: a, new: None }),
            Ask::Clear(id) => Cmd::Tweak(id, Tweak::Clear { both: false }),
            Ask::Delete(id) => Cmd::Tweak(id, Tweak::Leave { delete: false }),
        };
        // These answer with a new name, a new chat or a problem to be shown right here.
        if !matches!(cmd, Cmd::Create { .. } | Cmd::Join(_) | Cmd::Own(_)) {
            self.close_sheet();
        }
        self.send(cmd);
    }

    // -------------------------------------------------------- things that move

    /// Ask for something that moves the first time it is on screen.
    pub fn want_clip(&mut self, chat: ChatId, id: i32, a: &Attachment, side: f32) {
        let key = a.id as u64;
        if !self.clips.contains_key(&key) && self.link == Link::Online {
            self.clips.insert(key, Moving::Loading);
            let side = (side * self.g.scale).ceil().min(560.0) as u32;
            self.send(Cmd::Clip { key, src: a.media.clone(), from: (chat, id), side, once: false });
        }
    }

    fn play(&mut self, id: i32) {
        self.stop();
        let Some(chat) = self.open.as_ref().map(|o| o.id) else { return };
        let Some(a) = self.row(id).and_then(|r| r.msg.media.clone()) else { return };
        self.play_media(id, chat, id, a);
    }

    pub fn play_media(&mut self, id: i32, chat: ChatId, msg: i32, a: Attachment) {
        // Not the same thing as a still or silent version of it.
        let key = a.id as u64 ^ 0x50f7;
        self.playing = Some(Playing { id, key, _sound: None });
        self.clips.insert(key, Moving::Loading);
        let side = (self.g.w.max(self.g.h) * self.g.scale).min(1280.0) as u32;
        self.send(Cmd::Clip { key, src: a.media, from: (chat, msg), side, once: true });
    }

    pub fn stop(&mut self) {
        if let Some(p) = self.playing.take() {
            self.clips.remove(&p.key);
        }
    }

    fn clip_arrived(&mut self, key: u64, clip: Option<Box<Clip>>) {
        // Nobody waits for it any more if the entry is gone.
        let Some(c) = self.clips.get_mut(&key) else { return };
        let mut sound = None;
        *c = match clip {
            Some(mut clip) => {
                sound = clip.sound.take();
                Moving::Ready { clip, image: None, last: Instant::now(), used: self.frame }
            }
            None => Moving::Failed,
        };
        let failed = matches!(c, Moving::Failed);
        if let Some(p) = self.playing.as_mut().filter(|p| p.key == key) {
            p._sound = sound.map(win::Sound::play);
            if failed {
                self.stop();
                self.show(Toast::info('\u{e7ba}', "Cannot be played here", "Save it and open it with another app"));
            }
        }
    }

    /// Let time pass for everything that moves, and come back when the next picture is due.
    pub fn run_clips(&mut self) {
        const TIMER: usize = 3;
        let active = self.focused || self.demo;
        let playing = self.playing.as_ref().map(|p| p.key);
        let (mut next, mut over) = (f32::MAX, false);
        for (key, c) in &mut self.clips {
            let Moving::Ready { clip, image, last, used } = c else { continue };
            let plays = playing == Some(*key);
            if !plays && (!active || *used + 2 < self.frame) {
                *last = Instant::now();
                continue;
            }
            let dt = last.elapsed().as_secs_f32();
            *last = Instant::now();
            // After a pause it goes on where it was.
            if let Some(p) = clip.advance(if plays { dt } else { dt.min(0.25) }) {
                self.g.refresh(image, &p);
            }
            over |= plays && clip.over();
            next = next.min(if image.is_some() { clip.wait() } else { 0.1 });
        }
        if over {
            self.stop();
        }
        // Keep a few that scrolled out of view: loading them again costs more.
        while self.clips.len() > 24 {
            let old = self.clips.iter().filter_map(|(k, c)| if let Moving::Ready { used, .. } = c { Some((*used, *k)) } else { None }).min();
            let Some((_, key)) = old.filter(|(used, key)| used + 2 < self.frame && playing != Some(*key)) else { break };
            self.clips.remove(&key);
        }
        if next < f32::MAX {
            unsafe { SetTimer(Some(self.hwnd), TIMER, (next * 1000.0).max(1.0) as u32, None) };
        }
    }

    // -------------------------------------------------------- pictures

    pub fn avatar_key(p: &ChatPhoto) -> u64 {
        match &p.raw {
            tl::enums::InputFileLocation::InputPeerPhotoFileLocation(l) => l.photo_id as u64 ^ 0xa5a5,
            _ => 0,
        }
    }

    /// Ask for a picture the first time it is actually on screen.
    pub fn want(&mut self, key: u64, src: &ImageSrc, side: f32, from: Option<(ChatId, i32)>) {
        if !self.pictures.contains_key(&key) && self.link == Link::Online {
            self.pictures.insert(key, Picture::Loading);
            let side = (side * self.g.scale).ceil() as u32;
            self.send(Cmd::Image { key, src: src.clone(), from, side });
        }
    }

    /// Keep decoded pictures under a fixed budget, dropping the longest unseen.
    fn evict(&mut self) {
        const BUDGET: usize = 48 << 20;
        let size = |p: &Picture| if let Picture::Ready { bytes, .. } = p { *bytes } else { 0 };
        let mut total: usize = self.pictures.values().map(size).sum();
        while total > BUDGET {
            let oldest = self.pictures.iter().filter_map(|(k, p)| if let Picture::Ready { used, .. } = p { Some((*used, *k)) } else { None }).min();
            let Some((used, key)) = oldest.filter(|(used, _)| used + 2 < self.frame) else { break };
            debug_assert!(used <= self.frame);
            total -= self.pictures.remove(&key).map_or(0, |p| size(&p));
        }
    }

    /// Drop everything that lives on the graphics card. The next resize brings it back.
    pub fn release_gpu(&mut self) {
        self.stop();
        self.pictures.clear();
        self.clips.clear();
        if let Some(o) = &mut self.open {
            o.rows.iter_mut().for_each(|r| r.lay = None);
        }
        self.edits.iter_mut().for_each(|e| e.view = None);
        self.g.release();
    }

    // -------------------------------------------------------- actions

    pub fn act(&mut self, act: Act) {
        self.dirty = true;
        self.menu = None;
        if self.lock.on && !matches!(act, Act::Submit | Act::Focus(_) | Act::Minimize | Act::Maximize | Act::Close | Act::Quit) {
            return;
        }
        match act {
            Act::Block | Act::CloseMenu | Act::Msg(_) => {}
            Act::Minimize => self.syscommand(SC_MINIMIZE),
            Act::Maximize => self.syscommand(if unsafe { IsZoomed(self.hwnd) }.as_bool() { SC_RESTORE } else { SC_MAXIMIZE }),
            Act::Close => self.syscommand(SC_CLOSE),
            Act::Focus(f) => {
                self.focus = Some(f);
                let (x, y) = self.mouse;
                let shift = down(VK_SHIFT);
                self.edit(f).point(x, y, shift);
                self.dragging = Some(f);
            }
            Act::Chat(id) => match self.forward {
                Some(_) => {
                    let name = self.find_chat(id).map(|c| c.name.clone()).unwrap_or_default();
                    let mut t = Toast::info('\u{e72a}', &format!("Forward to {name}?"), "Your name shows up as the one who forwarded it");
                    t.button = Some(("Send".into(), Act::ForwardTo(id)));
                    self.show(t);
                }
                None => self.open(id),
            },
            Act::OpenIn(account, id) => {
                if account != self.account {
                    self.act(Act::Use(account));
                }
                self.open(id);
            }
            Act::Use(id) => {
                // A login that was started but not finished is not kept.
                let cmd = if self.account == 0 && !self.demo { Cmd::DropNew } else { Cmd::Use(id) };
                let detour = matches!(cmd, Cmd::DropNew);
                self.switch(id);
                self.send(cmd);
                if detour {
                    self.send(Cmd::Use(id));
                }
            }
            Act::AddAccount => self.send(Cmd::Add),
            Act::DropLogin => self.send(Cmd::DropNew),
            Act::Lock => self.lock(),
            Act::Menu(of) => {
                let (x, y) = if of == MenuOf::Main { (12.0, crate::view::TITLE + 50.0) } else { self.mouse };
                self.menu = Some(Menu { of, x, y });
            }
            Act::Filter(i) => {
                self.filter = i;
                self.list_scroll = Default::default();
            }
            Act::Info => {
                let Some(id) = self.open.as_ref().map(|o| o.id) else { return };
                (self.show_info, self.show_settings) = (true, false);
                self.pane_scroll = Default::default();
                self.born[1] = Instant::now();
                self.focus = None;
                self.send(Cmd::About(id));
            }
            Act::Tweak(id, tweak) => {
                self.toast = None;
                self.close_sheet();
                self.send(Cmd::Tweak(id, tweak));
            }
            Act::AskTweak(id, tweak) => self.ask_tweak(id, tweak),
            Act::Show(id) => match self.chat(id) {
                Some(_) => self.open(id),
                None => self.send(Cmd::Show(id)),
            },
            Act::Secret(id) => {
                self.show(Toast::info('\u{e72e}', "Secret chat", "Exchanging keys. This takes a moment"));
                self.send(Cmd::Secret(id));
            }
            Act::Forward(id) => {
                let Some(chat) = self.open.as_ref().map(|o| o.id) else { return };
                self.forward = Some((chat, id));
                self.filter = 0;
                self.focus = Some(Field::Search);
                if self.compact() {
                    self.stash_draft();
                    self.open = None;
                }
            }
            Act::CancelForward => self.forward = None,
            Act::ForwardTo(to) => {
                self.toast = None;
                if let Some((from, id)) = self.forward.take() {
                    self.open(to);
                    self.send(Cmd::Forward { from, ids: vec![id], to });
                }
            }
            Act::PinMsg(id) => {
                if let Some(chat) = self.open.as_ref().map(|o| o.id) {
                    self.send(Cmd::PinMsg { chat, id });
                }
            }
            Act::Key(id, row, at) => {
                let Some(chat) = self.open.as_ref().map(|o| o.id) else { return };
                match self.row(id).and_then(|r| r.msg.buttons.get(row)?.get(at)).map(|b| b.1.clone()) {
                    Some(Press::Url(url)) => self.act(Act::Link { url, ask: true }),
                    Some(Press::Data(data)) => self.send(Cmd::Press { chat, id, data }),
                    Some(Press::Copy(text)) => self.copy(&text),
                    Some(Press::Unsupported) => self.show(Toast::info('\u{e946}', "Not here", "This button only works in an official app")),
                    None => {}
                }
            }
            Act::Say(text) => {
                self.edit(Field::Composer).set("");
                if let Some(chat) = self.open_chat().filter(|c| c.can_send).map(|c| c.id) {
                    self.send_text(chat, text);
                }
            }
            Act::Keys => {
                if let Some(o) = &mut self.open {
                    o.keys ^= true;
                }
            }
            Act::Join => match self.open_chat().map(|c| (c.id, c.kind)) {
                Some((id, Kind::Secret)) => self.act(Act::Secret(id)),
                Some((id, _)) => self.send(Cmd::Tweak(id, Tweak::Join)),
                None => {}
            },
            Act::Find => {
                let Some(o) = &mut self.open else { return };
                o.find = if o.find.is_some() { None } else { Some(None) };
                self.focus = Some(if o.find.is_some() { Field::Find } else { Field::Composer });
                self.edit(Field::Find).set("");
            }
            Act::Play(id) => self.play(id),
            Act::Stop => self.stop(),
            Act::Ask(ask) => self.ask(ask),
            Act::SheetGo => self.answer(),
            Act::CloseSheet => self.close_sheet(),
            Act::Rule(i, who) => {
                if let Some(w) = self.rules.as_mut().and_then(|r| r.who.get_mut(i)) {
                    *w = Some(who);
                }
                self.send(Cmd::Rule(i, who));
            }
            Act::Global(rules) => {
                self.rules = Some(Box::new(rules.clone()));
                self.send(Cmd::Global(rules));
            }
            Act::Blocked => {
                self.lists.blocked = Some(Vec::new());
                self.send(Cmd::Blocked);
            }
            Act::Webs => {
                self.lists.webs = Some(Vec::new());
                self.send(Cmd::Webs);
            }
            Act::EndWeb(hash) => self.send(Cmd::EndWeb(hash)),
            Act::AskEndDevices => {
                let mut t = Toast::info('\u{e7e8}', "Log out all other devices?", "Only this PC stays logged in");
                t.button = Some(("Log out".into(), Act::EndDevices));
                self.show(t);
            }
            Act::EndDevices => {
                self.toast = None;
                self.send(Cmd::EndDevices);
            }
            Act::Own(own) => {
                if let (Some(p), Own::Months(m)) = (&mut self.profile, &own) {
                    p.months = *m;
                }
                self.send(Cmd::Own(own));
            }
            Act::PickPhoto => self.act(Act::Attach),
            Act::CopyText(text) => self.copy(&text),
            Act::CheckUpdate => {
                self.show(Toast::info('\u{e895}', "", "Looking for a new version"));
                self.send(Cmd::CheckUpdate { asked: true });
            }
            Act::Update => {
                self.toast = None;
                let Some(r) = self.release.clone() else { return };
                if !update::installed() && !self.demo {
                    return win::open_url(&format!("https://github.com/{}/releases/latest", update::PROJECT));
                }
                self.updating = true;
                let mut t = Toast::info('\u{e896}', "Updating", "Downloading. The app restarts by itself");
                t.until = None;
                self.show(t);
                self.send(Cmd::Update(Box::new(r)));
            }
            Act::ReallySend => {
                self.toast = None;
                self.submit_message(true);
            }
            Act::Back => {
                if self.show_settings {
                    self.show_settings = false;
                } else if self.show_info {
                    self.show_info = false;
                    self.focus = Some(Field::Composer);
                    self.mark_read();
                } else {
                    self.stash_draft();
                    self.open = None;
                }
            }
            Act::Tab(i) => {
                self.born[1] = Instant::now();
                self.tab = i;
                self.pane_scroll = Default::default();
                self.load_tab();
            }
            Act::Settings => {
                self.show_settings = !self.show_settings;
                self.born[1] = Instant::now();
                self.pane_scroll = Default::default();
                self.show_info = false;
                self.lists = Lists::default();
                let proxy = self.settings.proxy.clone();
                self.edit(Field::Proxy).set(&proxy);
                self.focus = (!self.show_settings).then_some(Field::Composer);
                self.load_tab();
            }
            Act::Send => self.submit_message(false),
            Act::Record => {
                if let Some(chat) = self.open.as_ref().map(|o| o.id) {
                    self.stop();
                    self.voice = Some((chat, Recorder::start(self.demo)));
                }
            }
            Act::Unrecord => self.voice = None,
            Act::Attach => {
                let (out, account) = (self.out.clone(), self.account);
                win::pick_file(self.hwnd, move |p| out.send(account, Ev::Picked(p)));
            }
            Act::CancelReply => self.cancel_reply(),
            Act::ToBottom => {
                if let Some(o) = &mut self.open {
                    o.target = 0.0;
                    if o.past {
                        let chat = o.id;
                        self.open = Some(Open { reply: o.reply, editing: o.editing, ..Open::new(chat) });
                        self.send(Cmd::History { chat, before: 0 });
                    }
                }
            }
            Act::Link { url, ask } => {
                let Some(full) = win::web_url(&url) else {
                    return self.show(Toast::info('\u{e72e}', "Blocked", "Only web links can be opened"));
                };
                if ask && !self.settings.on(Toggle::TrustLinks) {
                    let mut t = Toast::info('\u{e774}', "Open this link?", &full);
                    t.title = win::host(&full).into();
                    t.body = full.clone();
                    t.button = Some(("Open".into(), Act::Link { url: full, ask: false }));
                    t.until = Some(Instant::now() + Duration::from_secs(12));
                    self.show(t);
                } else {
                    self.toast = None;
                    win::open_url(&full);
                }
            }
            Act::Reveal(id) => {
                if let Some(o) = &mut self.open
                    && let Some(r) = o.rows.iter_mut().find(|r| r.msg.id == id)
                {
                    r.revealed = true;
                }
            }
            Act::Load(id) => {
                let Some(chat) = self.open.as_ref().map(|o| o.id) else { return };
                let Some(a) = self.row(id).and_then(|r| r.msg.media.clone()) else { return };
                if a.moves {
                    self.clips.remove(&(a.id as u64));
                    self.want_clip(chat, id, &a, 420.0);
                }
                if let Some(src) = &a.image {
                    self.pictures.remove(&(a.id as u64));
                    self.want(a.id as u64, src, 420.0, Some((chat, id)));
                }
            }
            Act::Save(id) => {
                let Some(r) = self.row(id) else { return };
                if r.msg.protected {
                    return self.show(Toast::info('\u{e72e}', "Protected", "This chat does not allow saving"));
                }
                let (Some(a), Some(chat)) = (r.msg.media.clone(), self.open.as_ref().map(|o| o.id)) else { return };
                self.send(Cmd::Save { name: file_name(&a), media: a.media, from: (chat, id) });
            }
            Act::View(id) => {
                self.viewer = Some(id);
                if self.row(id).and_then(|r| r.msg.media.as_ref()).is_some_and(|a| a.secs > 0) {
                    self.play(id);
                }
            }
            Act::CloseView => {
                self.viewer = None;
                self.stop();
            }
            Act::Jump(id) => self.jump(id),
            Act::Reply(id) => {
                self.cancel_reply();
                if let Some(o) = &mut self.open {
                    o.reply = Some(id);
                }
                self.focus = Some(Field::Composer);
            }
            Act::Copy(id) => {
                if let Some(text) = self.row(id).map(|r| r.msg.text.clone()) {
                    self.copy(&text);
                }
            }
            Act::Edit(id) => {
                let Some(text) = self.row(id).map(|r| r.msg.text.clone()) else { return };
                self.cancel_reply();
                if let Some(o) = &mut self.open {
                    o.editing = Some(id);
                }
                self.edit(Field::Composer).set(&text);
                self.focus = Some(Field::Composer);
            }
            Act::AskDelete(id) => {
                let mut t = Toast::info('\u{e74d}', "Delete message", "Deletes it for everyone");
                t.button = Some(("Delete".into(), Act::Delete(id)));
                self.show(t);
            }
            Act::Delete(id) => {
                self.toast = None;
                if let Some(chat) = self.open.as_ref().map(|o| o.id) {
                    self.send(Cmd::Delete { chat, id });
                }
            }
            Act::Story(at) => self.show_story(at),
            Act::Probe => self.send(Cmd::Probe),
            Act::NoProxy => {
                self.toast = None;
                self.edit(Field::Proxy).set("");
                self.apply_proxy();
            }
            Act::PollMany(chat, many) => {
                let typed = SHEET_FIELDS.map(|f| self.edits[f as usize].string());
                self.ask(Ask::Poll(chat, many));
                for (f, text) in SHEET_FIELDS.into_iter().zip(typed) {
                    self.edit(f).set(&text);
                }
            }
            Act::Vote(id, at) => self.vote(id, at),
            Act::React(id, emoji) => {
                if let Some(chat) = self.open.as_ref().map(|o| o.id) {
                    self.send(Cmd::React { chat, id, emoji: emoji.into() });
                }
            }
            Act::Ad => {
                if let Some(ad) = self.open.as_ref().and_then(|o| o.ad.clone()) {
                    let mut t = Toast::info('\u{e774}', "Sponsored link", win::host(&ad.url));
                    t.button = Some(("Open".into(), Act::OpenAd));
                    self.show(t);
                }
            }
            Act::OpenAd => {
                self.toast = None;
                if let Some(ad) = self.open.as_ref().and_then(|o| o.ad.clone()) {
                    self.send(Cmd::SponsoredClicked(ad.id));
                    win::open_url(&ad.url);
                }
            }
            Act::CloseIsland => self.toast = None,
            Act::Example => {
                let mut t = Toast::info('\u{e8bd}', "This is how messages arrive", "Change it any time in the settings");
                t.over = "New message".into();
                let secs = [4.0, 6.0, 10.0, 20.0][self.settings.get(Choice::Stay) as usize];
                if self.settings.on(Toggle::Sound) {
                    win::chime();
                }
                if self.settings.on(Toggle::Desktop) { self.show_on_desktop(t, secs) } else { self.show(t) }
            }
            Act::Quit => _ = unsafe { PostMessageW(Some(self.hwnd), crate::WM_LEAVE, WPARAM(0), LPARAM(0)) },
            Act::ShowFile(path) => {
                self.toast = None;
                std::thread::spawn(move || win::reveal(&path));
            }
            Act::SendFile(path) => {
                self.toast = None;
                self.send_file(path);
            }
            Act::Toggle(t) => {
                self.settings.flip(t);
                let on = self.settings.on(t);
                match t {
                    Toggle::Capture => {
                        for hwnd in [Some(self.hwnd), self.pop.as_ref().map(|p| p.hwnd)].into_iter().flatten() {
                            win::set_capture_blocked(hwnd, on && !self.demo);
                        }
                    }
                    Toggle::OnTop => win::set_on_top(self.hwnd, on),
                    Toggle::Autostart if !self.demo => win::set_autostart(on),
                    Toggle::Sound if on => win::chime(),
                    Toggle::Remember if !on => self.settings.place = None,
                    Toggle::Updates => self.check_at = on.then(|| Instant::now() + Duration::from_secs(1)),
                    // Whatever was stopped or never asked for gets its chance.
                    Toggle::Play | Toggle::Photos => self.clips.clear(),
                    _ => {}
                }
                self.save_settings();
            }
            Act::Pick(c, value) => {
                self.settings.set(c, value);
                self.apply_look();
                self.save_settings();
            }
            Act::ApplyProxy => _ = self.apply_proxy(),
            Act::AskLockDown => {
                let mut t = Toast::info('\u{e72e}', "Lock down account?", "Overwrites your privacy settings");
                t.over = "Affects all your devices".into();
                t.button = Some(("Apply".into(), Act::LockDown));
                t.until = Some(Instant::now() + Duration::from_secs(15));
                self.show(t);
            }
            Act::LockDown => {
                self.toast = None;
                self.send(Cmd::LockDown);
            }
            Act::Devices => {
                self.lists.devices = Some(Vec::new());
                self.send(Cmd::Devices);
            }
            Act::EndDevice(hash) => self.send(Cmd::EndDevice(hash)),
            Act::AskLogOut => {
                let mut t = Toast::info('\u{e7e8}', "Log out", "Ends this session and wipes its key and secret chats");
                t.button = Some(("Log out".into(), Act::LogOut));
                self.show(t);
            }
            Act::LogOut => {
                self.toast = None;
                self.reset_account();
                self.go(Screen::Loading);
                self.send(Cmd::LogOut);
            }
            Act::UseQr => {
                self.go(Screen::Qr(String::new()));
                self.send(Cmd::Qr);
            }
            Act::UsePhone => self.go(Screen::Phone),
            Act::ChangeApi => self.go(Screen::Api),
            Act::LeaveApi => match self.settings.key() {
                Some(_) => self.start(self.settings.api_id, self.settings.api_hash.clone()),
                None => self.go(Screen::Phone),
            },
            Act::Submit => self.submit_login(),
        }
    }

    fn syscommand(&self, sc: u32) {
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(sc as usize), LPARAM(0)) };
    }

    /// Load what a page of the settings is about, but only when somebody looks at it.
    fn load_tab(&mut self) {
        if self.show_settings && self.screen == Screen::Main {
            match self.tab {
                4 if self.rules.is_none() => self.send(Cmd::Rules),
                3 | 5 => self.send(Cmd::Profile),
                _ => {}
            }
        }
    }

    fn copy(&mut self, text: &str) {
        let history = self.settings.on(Toggle::ClipHistory);
        let number = win::copy(self.hwnd, text, history);
        let wipe = self.settings.on(Toggle::ClipWipe);
        self.wipe_at = wipe.then(|| (Instant::now() + Duration::from_secs(60), number));
        let text = match (wipe, history) {
            (true, _) => "Copied for one minute",
            (_, false) => "Copied, and kept out of clipboard history",
            _ => "Copied",
        };
        self.show(Toast::info('\u{e8c8}', "", text));
    }

    /// Anywhere: in the list or among the search results.
    pub fn find_chat(&self, id: ChatId) -> Option<&Chat> {
        self.chat(id).or_else(|| self.found.iter().flatten().find(|c| c.id == id))
    }

    fn ask_tweak(&mut self, id: ChatId, tweak: Tweak) {
        let name = self.chat(id).map(|c| c.name.clone()).unwrap_or_default();
        let person = |id| self.about.iter().flat_map(|a| &a.people).find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default();
        let (icon, title, body, go) = match &tweak {
            Tweak::Leave { delete: true } => ('\u{e74d}', format!("Delete {name}?"), "It disappears for everybody", "Delete"),
            Tweak::Leave { .. } => ('\u{f3b1}', format!("Leave {name}?"), "You may need an invitation to come back", "Leave"),
            Tweak::Block(_) => ('\u{e8f8}', format!("Block {name}?"), "They can no longer write to you", "Block"),
            Tweak::Kick(who) => ('\u{e8f8}', format!("Remove {}?", person(*who)), "They cannot come back by themselves", "Remove"),
            _ => return self.act(Act::Tweak(id, tweak)),
        };
        let mut t = Toast::info(icon, &title, body);
        t.button = Some((go.into(), Act::Tweak(id, tweak)));
        t.until = Some(Instant::now() + Duration::from_secs(12));
        self.show(t);
    }

    pub fn stash_draft(&mut self) {
        if self.lock.on {
            return;
        }
        if let Some(o) = &self.open {
            let (id, editing) = (o.id, o.editing.is_some());
            let text = self.edit(Field::Composer).string();
            if text.trim().is_empty() || editing {
                self.drafts.remove(&id);
            } else {
                self.drafts.insert(id, text);
            }
        }
    }

    fn open(&mut self, id: ChatId) {
        (self.show_settings, self.show_info) = (false, false);
        self.focus = Some(Field::Composer);
        if self.toast.as_ref().is_some_and(|t| t.chat.as_ref().is_some_and(|c| c.id == id)) {
            self.toast = None;
        }
        if self.open.as_ref().is_some_and(|o| o.id == id) {
            return self.mark_read();
        }
        self.stash_draft();
        self.stop();
        self.hush();
        // A search result becomes a normal chat once opened.
        if self.chat(id).is_none() {
            let Some(c) = self.found.iter().flatten().find(|c| c.id == id).cloned() else { return };
            self.chats.push(c);
        }
        let draft = self.drafts.get(&id).cloned().unwrap_or_default();
        self.edit(Field::Composer).set(&draft);
        self.open = Some(Open::new(id));
        self.send(Cmd::History { chat: id, before: 0 });
        if self.chat(id).is_some_and(|c| c.kind == Kind::Channel) {
            self.send(Cmd::Sponsored(id));
        }
        // What a bot understands is offered while typing.
        if self.chat(id).is_some_and(|c| c.bot) && self.about.as_ref().is_none_or(|a| a.chat != id) {
            self.send(Cmd::About(id));
        }
    }

    fn cancel_reply(&mut self) {
        if let Some(o) = &mut self.open {
            o.reply = None;
            if o.editing.take().is_some() {
                self.edit(Field::Composer).set("");
            }
        }
    }

    fn jump(&mut self, id: i32) {
        let Some(o) = &mut self.open else { return };
        o.find = None;
        self.focus = Some(Field::Composer);
        if let Some(i) = o.rows.iter().position(|r| r.msg.id == id) {
            let below: f32 = o.rows[i + 1..].iter().map(|r| r.lay.as_ref().map_or(60.0, |l| l.h)).sum();
            o.target = (below - 120.0).max(0.0);
        } else if o.id < SECRET {
            // Start over from there. The button at the bottom leads back.
            let chat = o.id;
            self.open = Some(Open { past: true, reply: o.reply, editing: o.editing, ..Open::new(chat) });
            self.send(Cmd::History { chat, before: id + 1 });
        }
    }

    fn submit_voice(&mut self) {
        let Some((chat, recorder)) = self.voice.take() else { return };
        if recorder.state(0).0 < 0.5 {
            // Clicked by accident.
            return;
        }
        let Some(voice) = recorder.finish() else { return };
        let reply = self.open.as_mut().and_then(|o| o.reply.take());
        self.show(Toast::info('\u{e720}', "", "Sending the voice message"));
        self.send(Cmd::SendVoice { chat, voice, reply });
    }

    fn submit_message(&mut self, sure: bool) {
        if self.recording() {
            return self.submit_voice();
        }
        let text = self.edit(Field::Composer).string().trim().to_string();
        let Some((chat, name, many)) = self.open_chat().filter(|c| c.can_send).map(|c| (c.id, c.name.clone(), matches!(c.kind, Kind::Group | Kind::Channel)))
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if text.encode_utf16().count() > 4096 {
            return self.show(Toast::info('\u{e7ba}', "Too long", "Telegram allows 4096 characters per message"));
        }
        if many && !sure && self.settings.on(Toggle::AskGroups) {
            let mut t = Toast::info('\u{e716}', &format!("Send to {name}?"), &text);
            t.button = Some(("Send".into(), Act::ReallySend));
            return self.show(t);
        }
        self.edit(Field::Composer).set("");
        self.drafts.remove(&chat);
        self.last_typing = None;
        if let Some(id) = self.open.as_mut().and_then(|o| o.editing.take()) {
            return self.send(Cmd::Edit { chat, id, text });
        }
        self.send_text(chat, text);
    }

    fn send_text(&mut self, chat: ChatId, text: String) {
        if self.open.as_ref().is_some_and(|o| o.past) {
            self.act(Act::ToBottom);
        }
        let Some(o) = &mut self.open else { return };
        let reply = o.reply.take();
        let tmp = self.next_tmp;
        self.next_tmp -= 1;
        let row = Row::arriving(Msg { id: tmp, out: true, text: text.clone(), date: now(), reply_to: reply, ..Default::default() });
        o.rows.push(row);
        o.target = 0.0;
        self.send(Cmd::Send { chat, tmp, text, reply });
    }

    /// A click on an answer: vote, tick it, or take the vote back. `None` sends the ticks.
    fn vote(&mut self, id: i32, at: Option<usize>) {
        let Some(chat) = self.open.as_ref().map(|o| o.id) else { return };
        let Some(r) = self.open.as_mut().and_then(|o| o.rows.iter_mut().find(|r| r.msg.id == id)) else { return };
        let Some(p) = r.msg.poll.as_mut().filter(|p| !p.closed) else { return };
        let options = match at {
            Some(i) if p.voted() => match p.answers.get(i) {
                Some(a) if a.chosen && !p.quiz => vec![],
                _ => return,
            },
            Some(i) => {
                let Some(a) = p.answers.get_mut(i) else { return };
                if p.multiple {
                    a.picked = !a.picked;
                    return;
                }
                vec![a.option.clone()]
            }
            None => p.answers.iter().filter(|a| a.picked).map(|a| a.option.clone()).collect(),
        };
        self.send(Cmd::Vote { chat, id, options });
    }

    fn probed(&mut self, proxy: Option<String>, vpn: Option<String>) {
        let vpn = vpn.map_or("No VPN is connected".to_string(), |v| format!("VPN connected: {v}"));
        let toast = match proxy {
            Some(p) if self.settings.proxy.is_empty() => {
                self.edit(Field::Proxy).set(&p);
                self.apply_proxy();
                let mut t = Toast::info('\u{e72e}', "Proxy set up", &format!("{p} · {vpn}"));
                t.button = Some(("Undo".into(), Act::NoProxy));
                t
            }
            Some(p) => Toast::info('\u{e72e}', "Proxy found", &format!("{p} · {vpn}")),
            None => {
                let mut t = Toast::info('\u{e774}', "No proxy on this PC", &format!("Start Tor Browser, then try again · {vpn}"));
                t.button = Some(("Get Tor".into(), Act::Link { url: "https://www.torproject.org/download/".into(), ask: false }));
                t
            }
        };
        self.show(toast);
    }

    fn send_file(&mut self, path: PathBuf) {
        match self.open_chat().filter(|c| c.can_send).map(|c| c.id) {
            Some(chat) => self.send(Cmd::SendFile { chat, path }),
            None => self.show(Toast::info('\u{e7ba}', "", "Open a chat you can write in first")),
        }
    }

    /// Files from drag & drop or the clipboard need a second click before they leave the PC.
    pub fn offer_file(&mut self, path: PathBuf) {
        self.dirty = true;
        let Some(chat) = self.open_chat().filter(|c| c.can_send).cloned() else { return };
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let mut t = Toast::info('\u{e8a5}', &format!("Send to {}?", chat.name), &name);
        t.button = Some(("Send".into(), Act::SendFile(path)));
        t.until = Some(Instant::now() + Duration::from_secs(15));
        self.show(t);
    }

    fn apply_proxy(&mut self) -> bool {
        let text = self.edit(Field::Proxy).string();
        let Some(proxy) = net::parse_proxy(&text) else {
            self.show(Toast::info('\u{e7ba}', "Proxy", "Use ip:port, for example 127.0.0.1:9050"));
            return false;
        };
        if proxy != self.settings.proxy {
            self.settings.proxy = proxy;
            if self.screen == Screen::Main {
                self.save_settings();
                self.show(Toast::info('\u{e73e}', "", "Proxy saved. Reconnecting."));
            }
        }
        true
    }

    fn submit_login(&mut self) {
        let first = self.edit(Field::First).string().trim().to_string();
        if self.busy {
            return;
        }
        if self.lock.on {
            let code = self.edit(Field::First).string();
            self.edit(Field::First).wipe();
            (self.busy, self.lock.wrong) = (!code.is_empty(), false);
            return if !code.is_empty() {
                self.send(Cmd::Unlock(code))
            };
        }
        match &self.screen {
            // Nothing entered: use the built-in key, or let the login set one up.
            Screen::Api if first.is_empty() && self.edits[Field::Second as usize].text.is_empty() => {
                if built_in_key().is_some() {
                    self.start(0, String::new());
                } else if self.apply_proxy() {
                    (self.settings.api_id, self.settings.api_hash) = (0, String::new());
                    self.save_settings();
                    self.go(Screen::Phone);
                }
            }
            Screen::Api => {
                let hash = self.edit(Field::Second).string().trim().to_lowercase();
                let id = first.parse::<i32>().ok().filter(|i| *i > 0);
                let ok = hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit());
                let (Some(id), true) = (id, ok) else {
                    return self.show(Toast::info('\u{e7ba}', "Check your API key", "The ID is a number, the hash has 32 characters"));
                };
                self.start(id, hash);
            }
            _ if first.is_empty() => {}
            Screen::Phone if self.settings.key().is_none() => self.log_in(Cmd::Setup(first)),
            Screen::SetupCode => self.log_in(Cmd::SetupCode(first)),
            Screen::Phone => self.log_in(Cmd::Phone(first)),
            Screen::Code => self.log_in(Cmd::Code(first)),
            Screen::Password(_) => {
                // Passwords may start or end with spaces.
                let password = self.edit(Field::First).string();
                self.edit(Field::First).wipe();
                self.log_in(Cmd::Password(password));
            }
            _ => {}
        }
    }

    fn log_in(&mut self, cmd: Cmd) {
        self.busy = true;
        self.problem.clear();
        self.send(cmd);
    }

    fn start(&mut self, id: i32, hash: String) {
        if self.apply_proxy() {
            (self.settings.api_id, self.settings.api_hash) = (id, hash);
            self.go(Screen::Loading);
            let s = self.settings.clone();
            if self.has_accounts() {
                // The others stay as they are; only the login starts over with the new key.
                self.send(Cmd::Configure(s));
                self.send(Cmd::DropNew);
                self.send(Cmd::Add);
            } else {
                self.send(Cmd::Start(s));
            }
        }
    }

    // -------------------------------------------------------- input

    pub fn hit(&self, x: f32, y: f32) -> Option<&Act> {
        self.hits.iter().rev().find(|(r, _)| r.has(x, y)).map(|(_, a)| a)
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        self.last_input = Instant::now();
        if let Some(f) = self.dragging {
            self.edit(f).point(x, y, true);
            self.dirty = true;
        }
        let hover = self.hit(x, y).cloned();
        if hover != self.hover {
            self.hover = hover;
            self.dirty = true;
        }
    }

    pub fn mouse_leave(&mut self) {
        if self.dragging.is_none() {
            self.mouse_move(-1.0, -1.0);
        }
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) {
        self.mouse_move(x, y);
        self.pressed = self.hover.clone();
        if let Some(Act::Focus(f)) = self.pressed {
            self.act(Act::Focus(f));
        }
        self.dirty = true;
    }

    pub fn mouse_up(&mut self, x: f32, y: f32) {
        self.mouse_move(x, y);
        self.dragging = None;
        let pressed = self.pressed.take();
        if pressed != self.hover {
            self.menu = None;
        } else if let Some(act) = pressed.filter(|a| !matches!(a, Act::Focus(_))) {
            self.act(act);
        }
        self.dirty = true;
    }

    pub fn double_click(&mut self, x: f32, y: f32) {
        self.mouse_down(x, y);
        if let Some(Act::Focus(f)) = self.pressed {
            let e = self.edit(f);
            e.left(true, false);
            e.right(true, true);
            self.dragging = None;
        }
    }

    pub fn right_click(&mut self, x: f32, y: f32) {
        self.menu = None;
        // Links and media sit on top of their message, so search downwards.
        let of =
            self.hits.iter().rev().filter(|(r, _)| r.has(x, y)).map(|(_, a)| a).take_while(|a| !matches!(a, Act::Block | Act::CloseSheet)).find_map(
                |a| match a {
                    Act::Msg(id) if *id > 0 => Some(MenuOf::Msg(*id)),
                    // Search results have no place in the list yet.
                    Act::Chat(id) if self.chat(*id).is_some() => Some(MenuOf::Chat(*id)),
                    _ => None,
                },
            );
        self.menu = of.map(|of| Menu { of, x, y });
        self.dirty = true;
    }

    pub fn wheel(&mut self, x: f32, delta: f32) {
        let step = delta * [65.0, 110.0, 190.0][self.settings.get(Choice::Scroll) as usize];
        let side = self.sidebar();
        if self.screen != Screen::Main || self.viewer.is_some() || self.story.is_some() || self.sheet.is_some() || self.lock.on {
        } else if x < side {
            self.list_scroll.1 -= step;
        } else if self.show_settings || self.show_info || self.open.as_ref().is_some_and(|o| o.find.is_some()) {
            self.pane_scroll.1 = (self.pane_scroll.1 - step).clamp(0.0, self.pane_max);
        } else if let Some(o) = &mut self.open {
            o.target = (o.target + step).max(0.0);
        }
        self.menu = None;
        self.dirty = true;
    }

    /// Runs after scrolling settled near the bottom.
    pub fn scrolled(&mut self) {
        self.mark_read();
    }

    pub fn focus_changed(&mut self, on: bool) {
        self.focused = on;
        self.dirty = true;
        // The menu near the clock needs the hidden window in front. That is not being online.
        let on = on && self.visible && !self.lock.on;
        if self.screen == Screen::Main && self.link == Link::Online && self.presence != Some(on) {
            self.presence = Some(on);
            self.send(Cmd::Presence(on));
        }
        if on {
            self.mark_read();
            if let Some(p) = &mut self.pop {
                p.leave();
            }
        }
    }

    /// Minimised or restored.
    pub fn set_visible(&mut self, on: bool) {
        if on == self.visible {
            return;
        }
        self.visible = on;
        if on {
            self.dirty = true;
            self.last_frame = Instant::now();
            if self.tray.take().is_some() {
                win::tray(self.hwnd, crate::WM_TRAY, None);
            }
            if std::mem::take(&mut self.asleep) {
                self.send(Cmd::Wake);
            }
            // Windows may have activated it before showing it.
            self.focus_changed(self.focused);
        } else {
            self.focused = false;
            self.hush();
            if self.lock.set && self.settings.on(Toggle::LockHidden) && !self.lock.on {
                self.lock();
            }
            // Stay connected while a login code or password is being looked up.
            self.asleep = match self.screen {
                Screen::Main => self.settings.get(Choice::Idle) == 2,
                Screen::Qr(_) => true,
                _ => false,
            };
            if self.asleep {
                self.send(Cmd::Sleep);
            }
            if self.toast.as_ref().is_some_and(|t| t.percent.is_none()) {
                self.toast = None;
            }
            self.schedule();
            self.release_gpu();
        }
    }

    pub fn resumed(&mut self) {
        self.timer();
        // After standby the old socket is dead; start clean instead of waiting for a timeout.
        if !self.asleep && matches!(self.screen, Screen::Main | Screen::Qr(_)) {
            self.send(Cmd::Sleep);
            self.send(Cmd::Wake);
        }
    }

    pub fn char(&mut self, c: u16) {
        let Some(f) = self.focus else { return };
        if c < 32 || c == 127 || f == Field::Composer && self.recording() {
            return;
        }
        self.edit(f).type_char(c);
        self.typed(f);
    }

    fn typed(&mut self, f: Field) {
        self.dirty = true;
        self.last_input = Instant::now();
        if let Some(s) = &mut self.sheet {
            return s.problem.clear();
        }
        match f {
            Field::Search => {
                self.found = None;
                self.list_scroll = Default::default();
            }
            Field::Composer => {
                let due = self.last_typing.is_none_or(|t| t.elapsed() > Duration::from_secs(5));
                let chat = self.open_chat().filter(|c| c.can_send && c.kind != Kind::Saved && c.kind != Kind::Channel).map(|c| c.id);
                if let Some(chat) = chat.filter(|_| due && self.link == Link::Online) {
                    self.last_typing = Some(Instant::now());
                    self.send(Cmd::Typing(chat));
                }
            }
            Field::Find => {}
            _ => {
                self.problem.clear();
                self.lock.wrong = false;
            }
        }
    }

    pub fn key(&mut self, vk: VIRTUAL_KEY) {
        self.dirty = true;
        self.last_input = Instant::now();
        let (ctrl, shift) = (down(VK_CONTROL) && !down(VK_MENU), down(VK_SHIFT));
        if ctrl && vk == VK_L && !self.lock.on && self.has_accounts() {
            return self.lock();
        }
        if let Some(n) = self.sheet.as_ref().map(|s| s.fields.len()) {
            let at = SHEET_FIELDS.iter().position(|f| Some(*f) == self.focus).unwrap_or(0);
            match vk {
                VK_ESCAPE => return self.close_sheet(),
                VK_TAB if n > 0 => return self.focus = Some(SHEET_FIELDS[(at + if shift { n - 1 } else { 1 }) % n]),
                VK_RETURN if at + 1 < n => return self.focus = Some(SHEET_FIELDS[at + 1]),
                VK_RETURN => return self.answer(),
                _ => {}
            }
        } else if self.screen == Screen::Main && !self.lock.on {
            match vk {
                VK_ESCAPE => return self.escape(),
                VK_F if ctrl => {
                    if shift && self.open.is_some() {
                        return self.act(Act::Find);
                    }
                    self.focus = Some(Field::Search);
                    return self.edit(Field::Search).select_all();
                }
                _ if ctrl && (VK_1.0..=VK_9.0).contains(&vk.0) => {
                    if let Some(id) = self.logins.get((vk.0 - VK_1.0) as usize).map(|l| l.id).filter(|id| *id != self.account) {
                        self.act(Act::Use(id));
                    }
                    return;
                }
                VK_OEM_COMMA if ctrl => return self.act(Act::Settings),
                VK_UP | VK_DOWN if down(VK_MENU) => return self.step_chat(vk == VK_DOWN),
                _ => {}
            }
        }
        if vk == VK_TAB && self.screen == Screen::Api && !self.lock.on {
            let order = [Field::First, Field::Second, Field::Proxy];
            let at = order.iter().position(|f| Some(*f) == self.focus).unwrap_or(2);
            self.focus = Some(order[(at + if shift { 2 } else { 1 }) % 3]);
            return;
        }
        let Some(f) = self.focus else { return };
        if f == Field::Composer && self.recording() && !matches!(vk, VK_RETURN) {
            return;
        }
        match vk {
            VK_RETURN => match f {
                // Ctrl+Enter always sends; plain Enter does what the user chose.
                Field::Composer if !ctrl && (shift || !self.settings.on(Toggle::EnterSends)) => {
                    self.edit(f).insert("\n");
                }
                Field::Composer => self.submit_message(false),
                Field::Find => {
                    let text = self.edit(f).string().trim().to_string();
                    if let Some(chat) = self.open.as_ref().map(|o| o.id).filter(|_| !text.is_empty()) {
                        self.pane_scroll = Default::default();
                        self.send(Cmd::Find { chat, text });
                    }
                }
                Field::Search => {
                    let q = self.edit(f).string().trim().to_string();
                    if q.chars().count() >= 3 {
                        self.send(Cmd::Search(q));
                    }
                }
                Field::Proxy if self.screen == Screen::Main => _ = self.apply_proxy(),
                _ => self.submit_login(),
            },
            VK_BACK | VK_DELETE => {
                self.edit(f).delete(vk == VK_BACK, ctrl);
                self.typed(f);
            }
            VK_LEFT => self.edit(f).left(ctrl, shift),
            VK_RIGHT => self.edit(f).right(ctrl, shift),
            VK_HOME | VK_END => self.edit(f).line_edge(vk == VK_END, ctrl, shift),
            VK_UP if f == Field::Composer && self.edit(f).text.is_empty() => self.edit_last(),
            VK_UP | VK_DOWN => self.edit(f).line_step(vk == VK_DOWN, shift),
            VK_A if ctrl => self.edit(f).select_all(),
            VK_Z if ctrl => self.edit(f).undo(),
            VK_C | VK_X if ctrl => {
                let masked = self.sheet.as_ref().is_some_and(|s| s.fields.iter().any(|f| f.1));
                let secret = masked || self.lock.on || (matches!(self.screen, Screen::Password(_)) && f == Field::First);
                let text = self.edit(f).selected();
                if !text.is_empty() && !secret {
                    win::copy(self.hwnd, &text, self.settings.on(Toggle::ClipHistory));
                    if vk == VK_X {
                        self.edit(f).delete(true, false);
                    }
                }
            }
            VK_V if ctrl => match win::paste(self.hwnd) {
                // The whole my.telegram.org page may be pasted at once.
                Some(win::Clip::Text(t)) if self.screen == Screen::Api && f != Field::Proxy && find_key(&t).is_some() => {
                    let (id, hash) = find_key(&t).unwrap_or_default();
                    self.edit(Field::First).set(&id.to_string());
                    self.edit(Field::Second).set(&hash);
                }
                Some(win::Clip::Text(t)) => {
                    self.edit(f).insert(&t);
                    self.typed(f);
                }
                Some(win::Clip::File(p)) if f == Field::Composer => self.offer_file(p),
                _ => {}
            },
            _ => {}
        }
    }

    fn escape(&mut self) {
        if self.menu.take().is_some() || self.toast.take().is_some() || self.forward.take().is_some() {
            return;
        }
        if self.story.is_some() {
            return self.show_story(None);
        }
        if self.viewer.is_some() {
            return self.act(Act::CloseView);
        }
        if self.focus == Some(Field::Search) && (self.found.is_some() || !self.edit(Field::Search).text.is_empty()) {
            self.found = None;
            self.edit(Field::Search).set("");
            self.focus = Some(Field::Composer);
            return;
        }
        match &self.open {
            _ if self.show_settings => self.act(Act::Settings),
            Some(_) if self.show_info => self.act(Act::Back),
            Some(_) if self.recording() => self.act(Act::Unrecord),
            Some(o) if o.find.is_some() => self.act(Act::Find),
            Some(o) if o.reply.is_some() || o.editing.is_some() => self.cancel_reply(),
            Some(_) => self.act(Act::Back),
            None => {}
        }
    }

    fn edit_last(&mut self) {
        if self.open.as_ref().is_some_and(|o| o.id >= SECRET) {
            return;
        }
        let last = self.open.as_ref().and_then(|o| o.rows.iter().rev().find(|r| r.msg.out && r.msg.id > 0 && !r.msg.service && !r.msg.text.is_empty()));
        if let Some(id) = last.map(|r| r.msg.id) {
            self.act(Act::Edit(id));
        }
    }

    fn step_chat(&mut self, forward: bool) {
        let list = self.listed();
        let at = self.open.as_ref().and_then(|o| list.iter().position(|c| *c == o.id));
        let next = match (at, forward) {
            (None, _) => 0,
            (Some(i), true) => i + 1,
            (Some(i), false) => i.wrapping_sub(1),
        };
        if let Some(id) = list.get(next) {
            self.open(*id);
        }
    }

    /// Chats shown in the sidebar, in order.
    pub fn listed(&self) -> Vec<ChatId> {
        let q = self.edits[Field::Search as usize].string().trim().to_lowercase();
        let open = self.open.as_ref().map(|o| o.id);
        let hit = |c: &&Chat| {
            if !q.is_empty() {
                return c.name.to_lowercase().contains(&q) || c.username.as_ref().is_some_and(|u| u.to_lowercase().contains(q.trim_start_matches('@')));
            }
            // Only looked at, never joined or written to.
            let visitor = c.left && c.kind != Kind::Secret || c.date == 0;
            if visitor && Some(c.id) != open {
                return false;
            }
            match self.filter {
                6 => c.archived,
                _ if c.archived => false,
                1 => c.unread > 0 || Some(c.id) == open,
                2 => matches!(c.kind, Kind::User | Kind::Secret) && !c.bot,
                3 => c.kind == Kind::Group,
                4 => c.kind == Kind::Channel,
                5 => c.bot,
                _ => true,
            }
        };
        self.chats.iter().filter(hit).map(|c| c.id).collect()
    }

    pub fn compact(&self) -> bool {
        self.g.w < 720.0
    }

    pub fn sidebar(&self) -> f32 {
        match self.compact() {
            false => 320.0,
            true if self.forward.is_some() => self.g.w,
            true if self.open.is_some() || self.show_settings => 0.0,
            true => self.g.w,
        }
    }
}

impl Toast {
    pub fn info(icon: char, title: &str, body: &str) -> Self {
        // A single line of text reads better as the title.
        let (title, body) = if title.is_empty() { (body, "") } else { (title, body) };
        Self {
            account: HERE,
            chat: None,
            icon,
            over: String::new(),
            title: title.into(),
            body: body.into(),
            button: None,
            until: Some(Instant::now() + Duration::from_secs(6)),
            percent: None,
            count: 0,
        }
    }

    pub fn lines(&self) -> usize {
        [&self.over, &self.title, &self.body].iter().filter(|s| !s.is_empty()).count()
    }

    /// Only details such as the progress differ.
    pub fn same(&self, other: &Self) -> bool {
        (self.icon, &self.over, &self.title, &self.body) == (other.icon, &other.over, &other.title, &other.body)
    }
}

pub fn down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

/// Caret movement that needs the drawn layout.
impl Edit {
    pub fn point(&mut self, x: f32, y: f32, select: bool) {
        if let Some((l, ox, oy)) = &self.view {
            let at = gfx::position_at(l, x - ox, y - oy);
            self.move_to(at, select);
        }
    }

    pub fn line_step(&mut self, down: bool, select: bool) {
        if let Some((l, ..)) = &self.view {
            let c = gfx::caret_rect(l, self.caret);
            let y = if down { c.bottom() + c.h / 2.0 } else { c.y - c.h / 2.0 };
            let at = if y < 0.0 { 0 } else { gfx::position_at(l, c.x, y) };
            self.move_to(at, select);
        }
    }

    pub fn line_edge(&mut self, end: bool, all: bool, select: bool) {
        let at = match (&self.view, end) {
            (Some((l, ..)), _) if !all => gfx::position_at(l, if end { 1e5 } else { -1.0 }, gfx::caret_rect(l, self.caret).y + 2.0),
            (_, true) => self.text.len(),
            (_, false) => 0,
        };
        self.move_to(at, select);
    }
}
