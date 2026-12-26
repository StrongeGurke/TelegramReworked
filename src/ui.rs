//! UI state and input. Drawing lives in `view.rs`.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use grammers_client::{media::ChatPhoto, tl};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::{Foundation::*, Graphics::DirectWrite::IDWriteTextLayout, UI::Input::KeyboardAndMouse::*, UI::WindowsAndMessaging::*};

use crate::{
    demo,
    edit::Edit,
    gfx::{self, Gfx, Image, Rect},
    model::*,
    motion::{Motion, Spring},
    net,
    pop::Pop,
    portal::TOO_MANY,
    vault::{Choice, Settings, Toggle, built_in_key, find_key},
    win,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Field {
    Search,
    Composer,
    /// Login fields: API id / phone / code / password, API hash, proxy.
    First,
    Second,
    Proxy,
}

pub const FIELDS: usize = 5;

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
    Minimize,
    Maximize,
    Close,
    Focus(Field),
    Chat(ChatId),
    Back,
    Settings,
    Send,
    Attach,
    CancelReply,
    ToBottom,
    Msg(i32),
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
}

/// What the island is currently saying.
#[derive(Clone)]
pub struct Toast {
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

#[derive(Clone, Copy)]
pub struct Menu {
    pub id: i32,
    pub x: f32,
    pub y: f32,
}

pub struct Ui {
    pub hwnd: HWND,
    pub g: Gfx,
    pub cmd: UnboundedSender<Cmd>,
    pub out: net::Out,
    pub demo: bool,
    pub settings: Settings,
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
    pub tab: usize,
    pub devices: Option<Vec<Device>>,
    pub drafts: HashMap<ChatId, String>,
    pub edits: [Edit; FIELDS],
    pub focus: Option<Field>,
    pub toast: Option<Toast>,
    pub menu: Option<Menu>,
    /// Photo shown full-window.
    pub viewer: Option<i32>,
    /// What to keep drawing while the menu and the photo fade out.
    pub closing: (Option<Menu>, Option<i32>),
    pub pictures: HashMap<u64, Picture>,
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
    presence: Option<bool>,
    next_tmp: i32,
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
    pub fn new(hwnd: HWND, g: Gfx, cmd: UnboundedSender<Cmd>, out: net::Out, settings: Settings, demo: bool) -> Self {
        let mut ui = Self {
            hwnd,
            g,
            cmd,
            out,
            demo,
            settings,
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
            tab: 0,
            devices: None,
            drafts: HashMap::new(),
            edits: Default::default(),
            focus: None,
            toast: None,
            menu: None,
            viewer: None,
            closing: (None, None),
            pictures: HashMap::new(),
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
        self.settings.get(Choice::Idle) == 0 && self.screen == Screen::Main && (!self.demo || cfg!(debug_assertions))
    }

    pub fn moving(&self) -> bool {
        self.visible && (self.dirty || self.animating)
    }

    pub fn unread(&self) -> i32 {
        self.chats.iter().filter(|c| !c.muted && !c.archived).map(|c| c.unread).sum()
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
        let n = self.unread();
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

    fn save_settings(&mut self) {
        let s = self.settings.clone();
        self.send(Cmd::Configure(s));
    }

    pub fn send(&mut self, cmd: Cmd) {
        if self.demo {
            for ev in demo::reply(cmd) {
                self.event(ev);
            }
        } else {
            let _ = self.cmd.send(cmd);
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

    fn row(&self, id: i32) -> Option<&Row> {
        self.open.as_ref()?.rows.iter().find(|r| r.msg.id == id)
    }

    // -------------------------------------------------------- events

    pub fn event(&mut self, ev: Ev) {
        self.dirty = true;
        match ev {
            Ev::Link(l) => {
                self.link = l;
                // A new connection knows nothing about the old one's status.
                if l != Link::Online {
                    self.presence = None;
                } else if self.screen == Screen::Main {
                    self.focus_changed(self.focused);
                }
            }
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
            Ev::Ready { name } => {
                self.me = name;
                self.second_code = false;
                if self.screen != Screen::Main {
                    self.go(Screen::Main);
                }
                self.focus_changed(self.focused);
                if !self.visible && !self.asleep && self.settings.get(Choice::Idle) == 2 {
                    // Minimised while it was still loading.
                    self.asleep = true;
                    self.send(Cmd::Sleep);
                    return;
                }
                if let Some(o) = &self.open {
                    let chat = o.id;
                    self.send(Cmd::History { chat, before: 0 });
                }
            }
            Ev::Chats { list, reset, more } => {
                self.loading_chats = false;
                self.more_chats = more;
                if self.chats.is_empty() {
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
                o.loading = false;
                o.more = more;
                let mut fresh: Vec<Row> = list.into_iter().rev().map(Row::new).collect();
                if before == 0 {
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
                    (c.date, c.preview) = (msg.date, net::preview(&msg, c.kind));
                    self.sort_chats();
                }
                let Some(o) = self.open.as_mut().filter(|o| o.id == chat) else { return };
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
            Ev::SendFailed { chat, tmp } => {
                if let Some(r) = self.find(chat, tmp) {
                    r.failed = true;
                    r.lay = None;
                }
            }
            Ev::Deleted { chat, ids } => {
                let Some(o) = &mut self.open else { return };
                // Ids without a chat are global to private chats and small groups only.
                if chat.map_or(o.id > -1_000_000_000_000, |c| c == o.id) {
                    o.rows.retain(|r| !ids.contains(&r.msg.id));
                    o.rows.iter_mut().for_each(|r| r.lay = None);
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
                if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat && c.kind == Kind::User && c.status != "bot") {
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
            Ev::Devices(d) => self.devices = Some(d),
            Ev::Info(text) => self.show(Toast::info('\u{e946}', "", &text)),
            Ev::Error(text) => {
                self.busy = false;
                if text.starts_with(TOO_MANY) {
                    // Every further try can make the pause longer, so remember it.
                    self.settings.paused = net::now() + 24 * 3600;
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
            Ev::Picked(path) => self.send_file(path),
        }
        self.schedule();
        self.refresh_tray();
    }

    /// The messages were read, here or on another device.
    fn forget_toast(&mut self, id: ChatId) {
        let about = |t: &Toast| t.chat.as_ref().is_some_and(|c| c.id == id);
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
        let seen = self.focused && self.visible && !self.show_settings && self.open.as_ref().is_some_and(|o| o.id == id && o.target < 60.0);
        match self.chats.iter_mut().find(|c| c.id == id) {
            Some(c) => {
                (c.muted, c.archived) = (fresh.muted, fresh.archived);
                // After a reconnect the list may already include this message.
                if msg.id > c.last {
                    (c.date, c.preview, c.last) = (fresh.date, fresh.preview, msg.id);
                    c.unread = if msg.out { 0 } else { c.unread + 1 };
                }
            }
            None => self.chats.push(Chat { unread: if msg.out { 0 } else { fresh.unread.max(1) }, ..fresh }),
        }
        self.sort_chats();
        // Caught up after a reconnect, but read on another device in the meantime.
        let read = self.chat(id).is_some_and(|c| c.unread == 0);
        let chat = self.chat(id).filter(|_| !read).cloned();
        if let Some(o) = self.open.as_mut().filter(|o| o.id == id) {
            o.typing = None;
            if !o.rows.iter().any(|r| r.msg.id == msg.id) {
                o.rows.push(Row::arriving(msg.clone()));
            }
        }
        if seen {
            self.mark_read();
        } else if let Some(chat) = chat.filter(|c| self.worth_showing(c) && !msg.out && !msg.service) {
            self.announce(chat, msg.silent);
        }
    }

    fn worth_showing(&self, c: &Chat) -> bool {
        let who = match self.settings.get(Choice::Who) {
            0 => true,
            1 => c.kind != Kind::Channel,
            _ => matches!(c.kind, Kind::User | Kind::Saved),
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
        if self.settings.on(Toggle::Sound) && !silent && self.chimed.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.chimed = Some(Instant::now());
            win::chime();
        }
        let desktop = !front && self.settings.on(Toggle::Desktop);
        let shown = if desktop { self.pop.as_ref().filter(|p| !p.leaving).map(|p| &p.toast) } else { self.toast.as_ref() };
        let count = 1 + shown.filter(|t| t.chat.as_ref().is_some_and(|c| c.id == chat.id)).map_or(0, |t| t.count);
        let secs = [4.0, 6.0, 10.0, 20.0][self.settings.get(Choice::Stay) as usize];
        let t = Toast {
            over: if count > 1 { format!("{count} new messages") } else { "New message".into() },
            title: chat.name.clone(),
            body: if self.settings.on(Toggle::Previews) { chat.preview.clone() } else { String::new() },
            button: Some(("Open".into(), Act::Chat(chat.id))),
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

    fn mark_read(&mut self) {
        if !self.focused || !self.visible || self.show_settings {
            return;
        }
        let Some(o) = self.open.as_ref().filter(|o| o.target < 60.0 && !o.rows.is_empty()) else { return };
        let id = o.id;
        if let Some(c) = self.chats.iter_mut().find(|c| c.id == id && c.unread > 0) {
            c.unread = 0;
            self.send(Cmd::Read(id));
        }
    }

    fn reset_account(&mut self) {
        self.chats.clear();
        self.open = None;
        self.found = None;
        self.devices = None;
        self.show_settings = false;
        if let Some(p) = &mut self.pop {
            p.leave();
        }
        self.drafts.clear();
        self.pictures.clear();
        self.menu = None;
        self.closing = (None, None);
        self.places.clear();
    }

    fn go(&mut self, screen: Screen) {
        self.busy = false;
        self.problem.clear();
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

    /// Arm a single one-shot timer for the next thing that expires. No timer, no wakeups.
    fn schedule(&mut self) {
        let typing = self.open.as_ref().and_then(|o| o.typing);
        let next = self.toast.as_ref().and_then(|t| t.until).into_iter().chain(typing).min();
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
        self.dirty = true;
        self.schedule();
    }

    // -------------------------------------------------------- pictures

    pub fn avatar_key(p: &ChatPhoto) -> u64 {
        match &p.raw {
            tl::enums::InputFileLocation::InputPeerPhotoFileLocation(l) => l.photo_id as u64 ^ 0xa5a5,
            _ => 0,
        }
    }

    /// Ask for a picture the first time it is actually on screen.
    pub fn want(&mut self, key: u64, src: &ImageSrc, side: f32) {
        if !self.pictures.contains_key(&key) && self.link == Link::Online {
            self.pictures.insert(key, Picture::Loading);
            let side = (side * self.g.scale).ceil() as u32;
            self.send(Cmd::Image { key, src: src.clone(), side });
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
        self.pictures.clear();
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
            Act::Chat(id) => self.open(id),
            Act::Back => {
                if self.show_settings {
                    self.show_settings = false;
                } else {
                    self.stash_draft();
                    self.open = None;
                }
            }
            Act::Tab(i) => {
                self.born[1] = Instant::now();
                self.tab = i;
                self.pane_scroll = Default::default();
            }
            Act::Settings => {
                self.show_settings = !self.show_settings;
                self.born[1] = Instant::now();
                self.pane_scroll = Default::default();
                self.devices = None;
                let proxy = self.settings.proxy.clone();
                self.edit(Field::Proxy).set(&proxy);
                self.focus = (!self.show_settings).then_some(Field::Composer);
            }
            Act::Send => self.submit_message(),
            Act::Attach => {
                let out = self.out.clone();
                win::pick_file(self.hwnd, move |p| out.send(Ev::Picked(p)));
            }
            Act::CancelReply => self.cancel_reply(),
            Act::ToBottom => {
                if let Some(o) = &mut self.open {
                    o.target = 0.0;
                }
            }
            Act::Link { url, ask } => {
                let Some(full) = win::web_url(&url) else {
                    return self.show(Toast::info('\u{e72e}', "Blocked", "Only web links can be opened"));
                };
                if ask {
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
                if let Some(a) = self.row(id).and_then(|r| r.msg.media.clone())
                    && let Some(src) = &a.image
                {
                    self.pictures.remove(&(a.id as u64));
                    self.want(a.id as u64, src, 420.0);
                }
            }
            Act::Save(id) => {
                let Some(r) = self.row(id) else { return };
                if r.msg.protected {
                    return self.show(Toast::info('\u{e72e}', "Protected", "This chat does not allow saving"));
                }
                if let Some(a) = r.msg.media.clone() {
                    self.send(Cmd::Save { name: net::file_name(&a), media: a.media });
                }
            }
            Act::View(id) => self.viewer = Some(id),
            Act::CloseView => self.viewer = None,
            Act::Jump(id) => self.jump(id),
            Act::Reply(id) => {
                self.cancel_reply();
                if let Some(o) = &mut self.open {
                    o.reply = Some(id);
                }
                self.focus = Some(Field::Composer);
            }
            Act::Copy(id) => {
                if let Some(r) = self.row(id) {
                    win::copy(self.hwnd, &r.msg.text);
                    self.show(Toast::info('\u{e8c8}', "", "Copied, and kept out of clipboard history"));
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
                self.devices = Some(Vec::new());
                self.send(Cmd::Devices);
            }
            Act::EndDevice(hash) => self.send(Cmd::EndDevice(hash)),
            Act::AskLogOut => {
                let mut t = Toast::info('\u{e7e8}', "Log out", "Ends this session and wipes its key");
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

    fn stash_draft(&mut self) {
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
        self.show_settings = false;
        self.focus = Some(Field::Composer);
        if self.toast.as_ref().is_some_and(|t| t.chat.as_ref().is_some_and(|c| c.id == id)) {
            self.toast = None;
        }
        if self.open.as_ref().is_some_and(|o| o.id == id) {
            return self.mark_read();
        }
        self.stash_draft();
        // A search result becomes a normal chat once opened.
        if self.chat(id).is_none() {
            let Some(c) = self.found.iter().flatten().find(|c| c.id == id).cloned() else { return };
            self.chats.push(c);
        }
        let draft = self.drafts.get(&id).cloned().unwrap_or_default();
        self.edit(Field::Composer).set(&draft);
        self.open = Some(Open {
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
        });
        self.send(Cmd::History { chat: id, before: 0 });
        if self.chat(id).is_some_and(|c| c.kind == Kind::Channel) {
            self.send(Cmd::Sponsored(id));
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
        match o.rows.iter().position(|r| r.msg.id == id) {
            Some(i) => {
                let below: f32 = o.rows[i + 1..].iter().map(|r| r.lay.as_ref().map_or(60.0, |l| l.h)).sum();
                o.target = (below - 120.0).max(0.0);
            }
            None => self.show(Toast::info('\u{e946}', "", "That message is further up")),
        }
    }

    fn submit_message(&mut self) {
        let text = self.edit(Field::Composer).string().trim().to_string();
        let Some(chat) = self.open_chat().filter(|c| c.can_send).map(|c| c.id) else { return };
        if text.is_empty() {
            return;
        }
        if text.encode_utf16().count() > 4096 {
            return self.show(Toast::info('\u{e7ba}', "Too long", "Telegram allows 4096 characters per message"));
        }
        self.edit(Field::Composer).set("");
        self.drafts.remove(&chat);
        self.last_typing = None;
        let Some(o) = &mut self.open else { return };
        if let Some(id) = o.editing.take() {
            return self.send(Cmd::Edit { chat, id, text });
        }
        let reply = o.reply.take();
        let tmp = self.next_tmp;
        self.next_tmp -= 1;
        let row = Row::arriving(Msg { id: tmp, out: true, text: text.clone(), date: net::now(), reply_to: reply, ..Default::default() });
        o.rows.push(row);
        o.target = 0.0;
        self.send(Cmd::Send { chat, tmp, text, reply });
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
            self.send(Cmd::Start(s));
        }
    }

    // -------------------------------------------------------- input

    pub fn hit(&self, x: f32, y: f32) -> Option<&Act> {
        self.hits.iter().rev().find(|(r, _)| r.has(x, y)).map(|(_, a)| a)
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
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
        let id = self.hits.iter().rev().filter(|(r, _)| r.has(x, y)).map(|(_, a)| a).take_while(|a| **a != Act::Block).find_map(|a| match a {
            Act::Msg(id) if *id > 0 => Some(*id),
            _ => None,
        });
        self.menu = id.map(|id| Menu { id, x, y });
        self.dirty = true;
    }

    pub fn wheel(&mut self, x: f32, delta: f32) {
        let step = delta * [65.0, 110.0, 190.0][self.settings.get(Choice::Scroll) as usize];
        let side = self.sidebar();
        if self.screen != Screen::Main || self.viewer.is_some() {
        } else if x < side {
            self.list_scroll.1 -= step;
        } else if self.show_settings {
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
        let on = on && self.visible;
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
        // After standby the old socket is dead; start clean instead of waiting for a timeout.
        if !self.asleep && matches!(self.screen, Screen::Main | Screen::Qr(_)) {
            self.send(Cmd::Sleep);
            self.send(Cmd::Wake);
        }
    }

    pub fn char(&mut self, c: u16) {
        let Some(f) = self.focus else { return };
        if c < 32 || c == 127 {
            return;
        }
        self.edit(f).type_char(c);
        self.typed(f);
    }

    fn typed(&mut self, f: Field) {
        self.dirty = true;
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
            _ => self.problem.clear(),
        }
    }

    pub fn key(&mut self, vk: VIRTUAL_KEY) {
        self.dirty = true;
        let (ctrl, shift) = (down(VK_CONTROL) && !down(VK_MENU), down(VK_SHIFT));
        if self.screen == Screen::Main {
            match vk {
                VK_ESCAPE => return self.escape(),
                VK_F if ctrl => {
                    self.focus = Some(Field::Search);
                    return self.edit(Field::Search).select_all();
                }
                VK_OEM_COMMA if ctrl => return self.act(Act::Settings),
                VK_UP | VK_DOWN if down(VK_MENU) => return self.step_chat(vk == VK_DOWN),
                _ => {}
            }
        }
        if vk == VK_TAB && self.screen == Screen::Api {
            let order = [Field::First, Field::Second, Field::Proxy];
            let at = order.iter().position(|f| Some(*f) == self.focus).unwrap_or(2);
            self.focus = Some(order[(at + if shift { 2 } else { 1 }) % 3]);
            return;
        }
        let Some(f) = self.focus else { return };
        match vk {
            VK_RETURN => match f {
                // Ctrl+Enter always sends; plain Enter does what the user chose.
                Field::Composer if !ctrl && (shift || !self.settings.on(Toggle::EnterSends)) => {
                    self.edit(f).insert("\n");
                }
                Field::Composer => self.submit_message(),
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
                let secret = matches!(self.screen, Screen::Password(_)) && f == Field::First;
                let text = self.edit(f).selected();
                if !text.is_empty() && !secret {
                    win::copy(self.hwnd, &text);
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
        if self.menu.take().is_some() || self.viewer.take().is_some() || self.toast.take().is_some() {
            return;
        }
        if self.focus == Some(Field::Search) && (self.found.is_some() || !self.edit(Field::Search).text.is_empty()) {
            self.found = None;
            self.edit(Field::Search).set("");
            self.focus = Some(Field::Composer);
            return;
        }
        match &self.open {
            _ if self.show_settings => self.act(Act::Settings),
            Some(o) if o.reply.is_some() || o.editing.is_some() => self.cancel_reply(),
            Some(_) => self.act(Act::Back),
            None => {}
        }
    }

    fn edit_last(&mut self) {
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
        let hit = |c: &&Chat| {
            if q.is_empty() {
                !c.archived
            } else {
                c.name.to_lowercase().contains(&q) || c.username.as_ref().is_some_and(|u| u.to_lowercase().contains(q.trim_start_matches('@')))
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
