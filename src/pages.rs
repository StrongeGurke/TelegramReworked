//! Full pages: the settings and everything about a chat.

use crate::{
    gfx::{Align, Color, Font, Rect, metrics, rect},
    model::*,
    ui::*,
    update,
    vault::{Choice, Toggle, built_in_key},
    view::*,
    win,
};

/// One line of a list that does something: icon, name, value, action.
type Line<'a> = (char, &'a str, String, Act, Color);

/// Somebody or something in a list: name, what is known, button.
type Entry = (String, String, Option<(&'static str, Act)>);

const DAY: i32 = 86_400;

impl Ui {
    // -------------------------------------------------------- settings

    pub fn draw_settings(&mut self, pane: Rect) {
        const TABS: [&str; 6] = ["Look", "Chats", "Alerts", "Security", "Privacy", "Account"];
        let tab = self.tab.min(TABS.len() - 1);
        let w = (pane.w - 48.0).min(560.0);
        let x = pane.x + (pane.w - w) / 2.0;
        self.scrolling(rect(pane.x + 1.0, pane.y + 108.0, pane.w - 1.0, pane.h - 108.0), tab as i64, |ui, y| match tab {
            0 => ui.tab_look(x, y, w),
            1 => ui.tab_chats(x, y, w),
            2 => ui.tab_alerts(x, y, w),
            3 => ui.tab_security(x, y, w),
            4 => ui.tab_privacy(x, y, w),
            _ => ui.tab_account(x, y, w),
        });
        // Title and tabs stay put above the scrolling part.
        self.on(rect(pane.x, pane.y, pane.w, 108.0), Act::Block);
        let mut left = x;
        if self.compact() {
            self.round(-24, rect(x - 8.0, pane.y + 6.0, 38.0, 38.0), '\u{e72b}', Act::Back);
            left += 40.0;
        }
        self.g.label("Settings", Font::Huge, rect(left, pane.y + 6.0, w - 40.0, 38.0), Align::Left, TEXT);
        self.segments(20, rect(x, pane.y + 56.0, w, 40.0), &TABS, tab, Act::Tab);
    }

    /// A page that scrolls and whose parts rise into place one after the other.
    fn scrolling(&mut self, view: Rect, what: i64, draw: impl FnOnce(&mut Self, &mut f32)) {
        self.pane_scroll.0 = self.glide(self.pane_scroll);
        let t = self.enter(2, what);
        self.g.clip(view);
        let old = self.arrive(t, (0.0, 0.0));
        self.wave = (0, None);
        self.next_wave();
        let top = view.y + 8.0 - self.g.snap(self.pane_scroll.0.at);
        let mut y = top;
        draw(self, &mut y);
        if let Some(pose) = self.wave.1.take() {
            self.g.unpose(pose);
        }
        self.leave(old);
        self.g.unclip();
        self.pane_max = (y - top + 24.0 - view.h).max(0.0);
        self.thumb(1, view, self.pane_scroll.0.at, self.pane_scroll.1, self.pane_max);
        self.pane_scroll.1 = self.pane_scroll.1.min(self.pane_max);
    }

    fn tab_look(&mut self, x: f32, y: &mut f32, w: f32) {
        // A live sample of the colour and text size below.
        let card = rect(x, *y, w, 118.0);
        self.card(card);
        let accent = self.accent();
        for (i, (text, out)) in [("How does this look?", false), ("Just right", true)].into_iter().enumerate() {
            let bw = self.g.width(text, Font::Msg) + 28.0;
            let b = rect(if out { card.right() - 16.0 - bw } else { x + 16.0 }, *y + 16.0 + i as f32 * 46.0, bw, 40.0);
            self.g.fill(b, 18.0, if out { accent.bubble } else { 0xff1d1d20 });
            self.g.label(text, Font::Msg, b, Align::Center, TEXT);
        }
        *y += 142.0;

        self.section(x, y, "Accent colour");
        let gap = (w - 36.0 - 40.0) / (ACCENTS.len() - 1) as f32;
        self.card(rect(x, *y, w, 68.0));
        let at = self.follow(3, self.settings.get(Choice::Accent) as f32 * gap);
        self.g.stroke(rect(x + 14.0 + at, *y + 10.0, 48.0, 48.0), 24.0, TEXT);
        for (i, a) in ACCENTS.iter().enumerate() {
            let c = rect(x + 18.0 + i as f32 * gap, *y + 14.0, 40.0, 40.0);
            let act = Act::Pick(Choice::Accent, i as u8);
            let near = self.glow(-80 - i as i64, &act);
            let old = self.press(-80 - i as i64, c, &act, near);
            self.g.fill(c, 20.0, a.link);
            self.leave(old);
            self.on(c, act);
        }
        *y += 92.0;

        self.section(x, y, "Message text");
        self.choice(x, y, w, Choice::Text, &["Small", "Normal", "Large", "Huge"]);
        self.section(x, y, "Animations");
        self.choice(x, y, w, Choice::Motion, &["Full", "Fades only", "Off"]);
        if !win::animations_enabled() {
            self.note(x, y, w, "Windows has animations turned off, so nothing moves here either.");
        }
        self.section(x, y, "Window");
        let rows = [
            (Toggle::Dense, "Compact chat list", "Fits more chats on the screen", ""),
            (Toggle::Remember, "Remember size and position", "Opens where you closed it", ""),
            (Toggle::OnTop, "Always on top", "Stays above other windows", ""),
        ];
        self.toggles(x, y, w, &rows);
    }

    fn tab_chats(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "Writing");
        let rows = [
            (Toggle::EnterSends, "Enter sends", "Off: Enter starts a new line, Ctrl+Enter sends", ""),
            (Toggle::AskGroups, "Ask before writing to many", "Confirm every message to a group or channel", ""),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "Photos, GIFs and stickers");
        let rows = [
            (Toggle::Photos, "Load photos on screen", "Off: nothing downloads until you click it", ""),
            (Toggle::Play, "Play GIFs and stickers", "Only while they are on screen and the window is in front", ""),
            (Toggle::Avatars, "Load profile photos", "Off: shows initials instead", ""),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "Scroll speed");
        self.choice(x, y, w, Choice::Scroll, &["Slow", "Normal", "Fast"]);
        self.section(x, y, "Shortcuts");
        let keys = [
            ("Search all chats", "Ctrl + F"),
            ("Search in this chat", "Ctrl + Shift + F"),
            ("Next or previous chat", "Alt + Up / Down"),
            ("Edit last message", "Up"),
            ("Switch account", "Ctrl + 1 to 9"),
            ("Lock", "Ctrl + L"),
            ("Settings", "Ctrl + ,"),
            ("Go back", "Esc"),
        ];
        self.card(rect(x, *y, w, keys.len() as f32 * 38.0 + 12.0));
        *y += 6.0;
        for (what, key) in keys {
            self.g.label(what, Font::Body, rect(x + 18.0, *y, w - 36.0, 38.0), Align::Left, TEXT);
            self.g.label(key, Font::Body, rect(x + 18.0, *y, w - 36.0, 38.0), Align::Right, DIM);
            *y += 38.0;
        }
        *y += 14.0;
        self.note(x, y, w, "Right-click a chat or a message to see what you can do with it.");
    }

    fn tab_alerts(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "Receive messages");
        self.choice(x, y, w, Choice::Idle, &["Always", "While minimised", "While open"]);
        *y -= 16.0;
        let about = match self.settings.get(Choice::Idle) {
            0 => "Closing the window keeps the app near the clock. Quit it there with a right-click.",
            1 => "Closing the window quits the app.",
            _ => "Minimised, the app disconnects completely: no traffic, no messages.",
        };
        self.note(x, y, w, about);
        let rows = [
            (Toggle::Autostart, "Start with Windows", "Without a window, just to receive messages", ""),
            (Toggle::AllAccounts, "All accounts at once", "Off: only the account on screen is connected", ""),
        ];
        self.toggles(x, y, w, &rows);

        self.section(x, y, "Popups");
        let rows = [
            (Toggle::Popups, "Show new messages", "Muted and archived chats never appear", ""),
            (Toggle::Desktop, "On the desktop", "At the top of the screen while another window is in front", ""),
            (Toggle::Previews, "Include the text", "Off: shows only who wrote", ""),
            (Toggle::Quiet, "Quiet in full screen", "Nothing over games, films and presentations", ""),
            (Toggle::Sound, "Play a sound", "The Windows chat sound", ""),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "From");
        self.choice(x, y, w, Choice::Who, &["Everyone", "No channels", "People only"]);
        self.section(x, y, "Where on the desktop");
        self.choice(x, y, w, Choice::Spot, &["Left", "Centre", "Right"]);
        self.section(x, y, "How long");
        self.choice(x, y, w, Choice::Stay, &["4 s", "6 s", "10 s", "20 s"]);
        self.pill(-66, rect(x, *y, w, 46.0), "Show an example", false, Act::Example);
        *y += 56.0;
    }

    /// What happens on this PC.
    fn tab_security(&mut self, x: f32, y: &mut f32, w: f32) {
        // The one thing about this account which decides whether a stolen SMS code is enough.
        if let Some(two_step) = self.profile.as_ref().map(|p| p.password) {
            self.section(x, y, "Account");
            let (state, color) = if two_step { ("On", GREEN) } else { ("Off", AMBER) };
            self.lines(290, x, y, w, &[('\u{e8d7}', "Two-step verification", state.into(), Act::Block, color)]);
            if !two_step {
                self.warn(x, y, w, "Turn it on in an official app: without it, a stolen SMS code opens your account.");
            }
        }
        self.section(x, y, "Passcode");
        let lock = |glyph, name, act| (glyph, name, String::new(), act, TEXT);
        if self.lock.set {
            let lines = [
                lock('\u{e72e}', "Lock now", Act::Lock),
                lock('\u{e70f}', "Change passcode", Act::Ask(Ask::Passcode)),
                lock('\u{e785}', "Remove passcode", Act::Ask(Ask::NoPasscode)),
            ];
            self.lines(300, x, y, w, &lines);
            self.section(x, y, "Lock after");
            self.choice(x, y, w, Choice::AutoLock, &["Never", "1 min", "5 min", "1 h", "8 h"]);
            let rows = [
                (Toggle::LockHidden, "Lock when closed or minimised", "Popups then show that something arrived, but not what", ""),
                (Toggle::WipeOnFail, "Wipe after ten wrong tries", "Logs out and deletes everything on this PC", "+On: anybody at this PC can wipe it, too"),
            ];
            self.toggles(x, y, w, &rows);
        } else {
            self.lines(300, x, y, w, &[lock('\u{e72e}', "Set a passcode", Act::Ask(Ask::Passcode))]);
            self.warn(x, y, w, "Without one, whoever uses your Windows account can open your chats.");
        }
        self.section(x, y, "On this PC");
        let rows = [
            (
                Toggle::Capture,
                "Hide from screen capture",
                "Screenshots, recordings and Windows Recall see nothing",
                "-Other programs can take pictures of your chats",
            ),
            (Toggle::KeepSecrets, "Keep secret chats", "Encrypted on this PC. Off: gone when you quit", ""),
            (Toggle::ClipHistory, "Copies in clipboard history", "Off: Win+V and other devices never see them", "+Windows keeps what you copy and may sync it"),
            (Toggle::ClipWipe, "Clear copies after a minute", "Unless you have copied something else since", ""),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "What you send and open");
        let rows = [
            (Toggle::KeepExif, "Keep hidden photo data", "Off: place, time and camera are removed first", "+Photos can tell others where they were taken"),
            (Toggle::LinkPreviews, "Link previews", "Off: links you send stay plain", "+Telegram opens every link you send"),
            (Toggle::TrustLinks, "Open links without asking", "Off: asks when a link hides where it leads", "+A link may lead somewhere else than it says"),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "Proxy");
        self.boxed_field(Field::Proxy, rect(x, *y, w - 110.0, 46.0), "SOCKS5, e.g. 127.0.0.1:9050 for Tor", false);
        self.pill(-61, rect(x + w - 100.0, *y, 100.0, 46.0), "Apply", false, Act::ApplyProxy);
        *y += 52.0;
        self.note(x, y, w, "Hides your address from Telegram. With a proxy set there is no fallback to a direct connection.");
        let find = ('\u{e721}', "Set up for me", "Finds Tor, proxy, VPN".into(), Act::Probe, TEXT);
        self.lines(305, x, y, w, &[find]);
        self.section(x, y, "Updates");
        let rows = [(
            Toggle::Updates,
            "Look for new versions",
            "Asks GitHub twice a day. Nothing is installed without you",
            "-You will not hear about security fixes",
        )];
        self.toggles(x, y, w, &rows);
        self.update_line(x, y, w);
    }

    fn update_line(&mut self, x: f32, y: &mut f32, w: f32) {
        let line = match &self.release {
            Some(r) if !self.updating => ('\u{e896}', "Update now", format!("Version {}", r.version), Act::Update, GREEN),
            Some(_) => ('\u{e896}', "Updating", "Downloading".into(), Act::Block, DIM),
            None => ('\u{e895}', "Check now", format!("Version {}", env!("CARGO_PKG_VERSION")), Act::CheckUpdate, TEXT),
        };
        self.lines(310, x, y, w, &[line]);
        if self.release.is_some() && !update::installed() && !self.demo {
            self.note(x, y, w, "This copy was not installed, so the download page opens instead.");
        }
    }

    /// What Telegram enforces for the account, on all devices.
    fn tab_privacy(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "Who can see or do what");
        let Some(rules) = self.rules.as_deref().cloned() else {
            self.g.label("Loading…", Font::Body, rect(x, *y, w, 46.0), Align::Center, FAINT);
            *y += 60.0;
            return;
        };
        let tight = w < 480.0;
        let row = if tight { 76.0 } else { 52.0 };
        self.card(rect(x, *y, w, RULES.len() as f32 * row));
        for (i, name) in RULES.iter().enumerate() {
            let now = rules.who.get(i).copied().flatten();
            // Nobody at all is not among the choices everywhere.
            let names: &[&str] = match i {
                1 => &["Everybody", "Contacts"],
                10 => &["Everybody", "Contacts + Premium"],
                _ => &["Everybody", "Contacts", "Nobody"],
            };
            let color = if i == 0 && now == Some(Who::Everybody) { AMBER } else { TEXT };
            self.g.label(name, Font::Bold, rect(x + 18.0, *y + if tight { 8.0 } else { 16.0 }, w - 36.0, 20.0), Align::Left, color);
            let sw = if tight { w - 36.0 } else { 290.0 };
            let r = rect(x + w - sw - 12.0, *y + if tight { 34.0 } else { 9.0 }, sw, 34.0);
            let at = now.map_or(0, |n| n as usize).min(names.len() - 1);
            self.segments(200 + i as i64, r, names, at, |n| Act::Rule(i, [Who::Everybody, Who::Contacts, Who::Nobody][n]));
            *y += row;
        }
        *y += 14.0;
        self.note(x, y, w, "People you allowed or refused by name in another app keep that. Peer-to-peer calls show your address to the other person.");
        self.lines(320, x, y, w, &[('\u{ea18}', "Lock down everything", "Strictest settings".into(), Act::AskLockDown, TEXT)]);

        self.section(x, y, "Strangers and habits");
        self.card(rect(x, *y, w, 3.0 * 62.0));
        let flip = |f: fn(&mut Rules)| {
            let mut r = rules.clone();
            f(&mut r);
            Act::Global(r)
        };
        let rows = [
            (
                "Archive strangers",
                "New chats from people you do not know land muted in the archive",
                "",
                rules.archive_strangers,
                flip(|r| r.archive_strangers ^= true),
            ),
            ("Hide when you read", "You no longer see when others read your messages either", "", rules.hide_read_time, flip(|r| r.hide_read_time ^= true)),
            (
                "Suggest people you write to",
                "Off: Telegram keeps no list of them",
                "+Telegram remembers whom you write to most",
                rules.top_people,
                flip(|r| r.top_people ^= true),
            ),
        ];
        for (i, (name, about, risk, on, act)) in rows.into_iter().enumerate() {
            self.switch_row(60 + i as i64, rect(x, *y, w, 62.0), i > 0, (name, about, risk), on, act);
            *y += 62.0;
        }
        *y += 24.0;

        self.section(x, y, "Delete messages in new chats after");
        const TTLS: [i32; 4] = [0, DAY, 7 * DAY, 31 * DAY];
        let at = TTLS.iter().position(|t| *t >= rules.ttl).unwrap_or(3);
        self.segments(212, rect(x, *y, w, 44.0), &["Never", "1 day", "1 week", "1 month"], at, |i| Act::Global(Rules { ttl: TTLS[i], ..rules.clone() }));
        *y += 68.0;

        self.section(x, y, "Blocked");
        match self.lists.blocked.clone() {
            None => self.lines(330, x, y, w, &[('\u{e8f8}', "Show who is blocked", String::new(), Act::Blocked, TEXT)]),
            Some(list) if list.is_empty() => self.note(x, y, w, "Nobody, or still loading."),
            Some(list) => {
                let rows: Vec<_> = list.iter().map(|p| (p.name.clone(), String::new(), Some(("Unblock", Act::Tweak(p.id, Tweak::Block(false)))))).collect();
                self.people(340, x, y, w, &rows);
            }
        }
    }

    fn tab_account(&mut self, x: f32, y: &mut f32, w: f32) {
        let p = self.profile.as_deref().cloned().unwrap_or_default();
        self.card(rect(x, *y, w, 92.0));
        self.face(p.photo.as_ref(), self.account, &self.me.clone(), false, rect(x + 16.0, *y + 14.0, 64.0, 64.0));
        let sub: Vec<&str> = [&p.phone[..]].into_iter().filter(|s| !s.is_empty()).collect();
        self.g.label(&self.me, Font::Title, rect(x + 96.0, *y + 20.0, w - 112.0, 26.0), Align::Left, TEXT);
        self.g.label(sub.first().unwrap_or(&""), Font::Body, rect(x + 96.0, *y + 48.0, w - 112.0, 20.0), Align::Left, DIM);
        *y += 104.0;
        let or = |s: &str, empty: &str| if s.is_empty() { empty.to_string() } else { s.to_string() };
        let handle = if p.username.is_empty() { "None".into() } else { format!("@{}", p.username) };
        let mut lines = vec![
            ('\u{e77b}', "Name", format!("{} {}", p.first, p.last), Act::Ask(Ask::Name), TEXT),
            ('\u{e910}', "Username", handle, Act::Ask(Ask::Username), TEXT),
            ('\u{e946}', "Bio", or(&p.bio, "Empty"), Act::Ask(Ask::Bio), TEXT),
            ('\u{e722}', "Change photo", String::new(), Act::PickPhoto, TEXT),
        ];
        if p.photo.is_some() {
            lines.push(('\u{e74d}', "Remove photo", String::new(), Act::Own(Own::NoPhoto), TEXT));
        }
        if self.profile.is_some() {
            self.lines(350, x, y, w, &lines);
        } else {
            self.note(x, y, w, "Loading…");
        }

        self.section(x, y, "Accounts on this PC");
        let mut lines: Vec<Line> = Vec::new();
        let logins = self.logins.clone();
        for l in logins.iter().filter(|l| l.id != 0) {
            let here = l.id == self.account;
            let value =
                if here { "On screen".into() } else { Some(self.unread_of(l.id)).filter(|n| *n > 0).map(|n| format!("{n} unread")).unwrap_or_default() };
            lines.push((if here { '\u{e73e}' } else { '\u{e77b}' }, &l.name, value, if here { Act::Block } else { Act::Use(l.id) }, TEXT));
        }
        lines.push(('\u{e710}', "Add account", String::new(), Act::AddAccount, TEXT));
        self.lines(360, x, y, w, &lines);

        self.section(x, y, "Where you are logged in");
        self.devices(x, y, w, 0);
        self.devices(x, y, w, 1);

        if self.profile.is_some() {
            self.section(x, y, "Two-step verification");
            if p.password {
                self.note(x, y, w, "On. Change its password in an official app.");
            } else {
                self.warn(x, y, w, "Off: whoever gets your login code gets your account. Turn it on in an official app under Privacy and Security.");
            }
            self.section(x, y, "Delete the account if unused for");
            const MONTHS: [i32; 5] = [1, 3, 6, 12, 18];
            let at = MONTHS.iter().position(|m| *m >= p.months).unwrap_or(4);
            self.segments(213, rect(x, *y, w, 44.0), &["1 month", "3", "6", "12", "18 months"], at, |i| Act::Own(Own::Months(MONTHS[i])));
            *y += 68.0;
        }
        self.section(x, y, "Leave");
        let delete = Act::Link { url: "https://my.telegram.org/auth?to=delete".into(), ask: false };
        let lines = [
            ('\u{f3b1}', "Log out and wipe this account here", String::new(), Act::AskLogOut, TEXT),
            ('\u{e74d}', "Delete the Telegram account", "On telegram.org".into(), delete, RED),
        ];
        self.lines(370, x, y, w, &lines);

        self.section(x, y, "About");
        let page = |path: &str| Act::Link { url: format!("https://github.com/{}{path}", update::PROJECT), ask: false };
        let lines = [
            ('\u{e943}', "Source code", String::new(), page(""), TEXT),
            ('\u{ea18}', "Privacy", String::new(), page("/blob/main/PRIVACY.md"), TEXT),
            ('\u{e8a5}', "Licences", String::new(), page("/blob/main/THIRD-PARTY.txt"), TEXT),
        ];
        self.lines(380, x, y, w, &lines);
        let key = match (self.settings.api_id, built_in_key()) {
            (0, None) => "Demo.",
            (0, _) => "It uses the API key built into it.",
            _ => "It uses your own API key.",
        };
        let text = format!(
            "Unofficial Telegram Reworked {}, an independent app that uses the Telegram API. It is not made or endorsed by Telegram. {key}",
            env!("CARGO_PKG_VERSION")
        );
        self.note(x, y, w, &text);
    }

    /// Other apps, or websites, with access to the account.
    fn devices(&mut self, x: f32, y: &mut f32, w: f32, webs: usize) {
        let list = if webs == 1 { self.lists.webs.clone() } else { self.lists.devices.clone() };
        let ask = [('\u{e772}', "Show devices", Act::Devices), ('\u{e774}', "Show websites", Act::Webs)][webs].clone();
        match list {
            None => self.lines(390 + webs as i64 * 5, x, y, w, &[(ask.0, ask.1, String::new(), ask.2, TEXT)]),
            Some(list) if list.is_empty() => self.note(x, y, w, ["Loading devices…", "No websites, or still loading."][webs]),
            Some(list) => {
                let end = |d: &Device| if webs == 1 { Act::EndWeb(d.hash) } else { Act::EndDevice(d.hash) };
                let rows: Vec<_> = list
                    .iter()
                    .map(|d| {
                        (d.name.clone(), if d.current { format!("This PC · {}", d.place) } else { d.place.clone() }, (!d.current).then(|| ("End", end(d))))
                    })
                    .collect();
                self.people(400 + webs as i64 * 100, x, y, w, &rows);
                if webs == 0 && list.len() > 1 {
                    self.lines(395, x, y, w, &[('\u{e7e8}', "Log out all other devices", String::new(), Act::AskEndDevices, RED)]);
                }
            }
        }
    }

    // -------------------------------------------------------- about a chat

    pub fn draw_info(&mut self, pane: Rect) {
        let Some(chat) = self.open_chat().cloned() else { return };
        let a = self.about.as_deref().filter(|a| a.chat == chat.id).cloned();
        let w = (pane.w - 48.0).min(560.0);
        let x = pane.x + (pane.w - w) / 2.0;
        self.scrolling(rect(pane.x + 1.0, pane.y + 50.0, pane.w - 1.0, pane.h - 50.0), chat.id, |ui, y| ui.info(&chat, a, x, y, w));
        self.on(rect(pane.x, pane.y, pane.w, 50.0), Act::Block);
        self.round(-24, rect(x - 8.0, pane.y + 6.0, 38.0, 38.0), '\u{e72b}', Act::Back);
    }

    fn info(&mut self, c: &Chat, a: Option<About>, x: f32, y: &mut f32, w: f32) {
        let (id, loaded) = (c.id, a.is_some());
        let a = a.unwrap_or_default();
        self.face(c.photo.as_ref(), c.id, &c.name, c.kind == Kind::Saved, rect(x + w / 2.0 - 42.0, *y, 84.0, 84.0));
        self.g.label(&c.name, Font::Huge, rect(x, *y + 94.0, w, 36.0), Align::Center, TEXT);
        self.g.label(&c.status, Font::Body, rect(x, *y + 130.0, w, 20.0), Align::Center, DIM);
        *y += 170.0;
        let secret = c.kind == Kind::Secret;
        let (group, person) = (matches!(c.kind, Kind::Group | Kind::Channel), c.kind == Kind::User);

        if !a.text.is_empty() {
            self.next_wave();
            let l = self.g.layout(&a.text.encode_utf16().collect::<Vec<_>>(), Font::Body, w - 36.0);
            let h = metrics(&l).height + 28.0;
            self.card(rect(x, *y, w, h));
            self.g.text(&l, x + 18.0, *y + 14.0, TEXT);
            *y += h + 16.0;
        }
        if let Some(key) = &a.key {
            self.key_picture(key, x, y, w);
        }
        let mut lines: Vec<Line> = Vec::new();
        if let Some(u) = &c.username {
            lines.push(('\u{e910}', "Username", format!("@{u}"), Act::CopyText(format!("@{u}")), TEXT));
        }
        if !a.phone.is_empty() {
            lines.push(('\u{e717}', "Phone", a.phone.clone(), Act::CopyText(a.phone.clone()), TEXT));
        }
        if !a.link.is_empty() {
            lines.push(('\u{e71b}', "Invite link", a.link.trim_start_matches("https://").into(), Act::CopyText(a.link.clone()), TEXT));
        } else if group && c.admin && loaded {
            lines.push(('\u{e71b}', "Create invite link", String::new(), Act::Tweak(id, Tweak::Invite), TEXT));
        }
        if group && c.admin {
            lines.push(('\u{e70f}', "Rename", String::new(), Act::Ask(Ask::Title(id)), TEXT));
            lines.push(('\u{e946}', "Edit description", String::new(), Act::Ask(Ask::Text(id)), TEXT));
        }
        if person && !c.bot {
            lines.push(('\u{e72e}', "Start secret chat", "End-to-end encrypted".into(), Act::Secret(id), TEXT));
            if loaded {
                let (name, act) = if a.contact { ("Remove from contacts", Tweak::Contact(false)) } else { ("Add to contacts", Tweak::Contact(true)) };
                lines.push(('\u{e8fa}', name, String::new(), Act::Tweak(id, act), TEXT));
            }
        }
        if !lines.is_empty() {
            self.lines(500, x, y, w, &lines);
        }

        if !secret {
            self.section(x, y, "Notifications");
            let now = crate::convert::now() as i32;
            let until = [0, now + 3600, now + 8 * 3600, i32::MAX];
            self.segments(214, rect(x, *y, w, 44.0), &["On", "Off for 1 h", "Off for 8 h", "Off"], if c.muted { 3 } else { 0 }, |i| {
                Act::Tweak(id, Tweak::Mute(until[i]))
            });
            *y += 68.0;
            self.card(rect(x, *y, w, 124.0));
            let rows = [
                ("Pinned", "Stays at the top of the list", c.pinned, Tweak::Pin(!c.pinned)),
                ("Archived", "Out of the list, and no popups", c.archived, Tweak::Archive(!c.archived)),
            ];
            for (i, (name, about, on, t)) in rows.into_iter().enumerate() {
                self.switch_row(70 + i as i64, rect(x, *y, w, 62.0), i > 0, (name, about, ""), on, Act::Tweak(id, t));
                *y += 62.0;
            }
            *y += 24.0;
        }
        if (secret && a.key.is_some()) || (loaded && (person || group && c.admin)) {
            self.section(x, y, if secret { "Delete messages after they were read" } else { "Delete new messages after" });
            let (times, names): (&[i32], &[&str]) = if secret {
                (&[0, 10, 60, 3600, DAY, 7 * DAY], &["Never", "10 s", "1 min", "1 h", "1 day", "1 week"])
            } else {
                (&[0, DAY, 7 * DAY, 31 * DAY], &["Never", "1 day", "1 week", "1 month"])
            };
            let at = times.iter().position(|t| *t >= a.ttl).unwrap_or(times.len() - 1);
            self.segments(if secret { 215 } else { 216 }, rect(x, *y, w, 44.0), names, at, |i| Act::Tweak(id, Tweak::Ttl(times[i])));
            *y += 68.0;
        }
        if !a.commands.is_empty() {
            self.section(x, y, "Commands");
            let commands: Vec<String> = a.commands.iter().map(|c| format!("/{}", c.0)).collect();
            let lines: Vec<Line> =
                commands.iter().zip(&a.commands).map(|(c, (_, about))| ('\u{e756}', &c[..], about.clone(), Act::Say(c.clone()), TEXT)).collect();
            self.lines(520, x, y, w, &lines);
        }
        if !a.people.is_empty() {
            self.section(x, y, &format!("Members, {}", crate::convert::thousands(a.count.max(a.people.len() as i32))));
            let rows: Vec<_> = a
                .people
                .iter()
                .map(|p| {
                    let role = if p.bot && p.role.is_empty() { "bot" } else { p.role };
                    let kick = c.admin && p.role.is_empty() && p.name != "You";
                    (p.name.clone(), role.to_string(), kick.then_some(("Remove", Act::AskTweak(id, Tweak::Kick(p.id)))))
                })
                .collect();
            let from = *y;
            self.people(600, x, y, w, &rows);
            // The name leads to a chat with that person.
            for (i, p) in a.people.iter().enumerate().filter(|(_, p)| p.name != "You") {
                self.on(rect(x, from + i as f32 * 58.0, w - 110.0, 58.0), Act::Show(p.id));
            }
        }
        let mut lines: Vec<Line> = Vec::new();
        if !group {
            lines.push(('\u{e894}', "Clear history", String::new(), Act::Ask(Ask::Clear(id)), RED));
        }
        if person && loaded {
            let act = if a.blocked { Act::Tweak(id, Tweak::Block(false)) } else { Act::AskTweak(id, Tweak::Block(true)) };
            lines.push(('\u{e8f8}', if a.blocked { "Unblock" } else { "Block" }, String::new(), act, RED));
        }
        if group {
            if !c.left {
                lines.push(('\u{f3b1}', "Leave", String::new(), Act::AskTweak(id, Tweak::Leave { delete: false }), RED));
            }
            if a.people.iter().any(|p| p.name == "You" && p.role == "owner") {
                lines.push(('\u{e74d}', "Delete for everybody", String::new(), Act::AskTweak(id, Tweak::Leave { delete: true }), RED));
            }
        } else if c.kind != Kind::Saved {
            lines.push(('\u{e74d}', "Delete chat", String::new(), Act::Ask(Ask::Delete(id)), RED));
        }
        if !lines.is_empty() {
            self.lines(540, x, y, w, &lines);
        }
        if !loaded {
            self.note(x, y, w, "Loading…");
        }
    }

    /// The key as a picture and as numbers. Official apps draw the same one.
    fn key_picture(&mut self, key: &[u8; 36], x: f32, y: &mut f32, w: f32) {
        const COLORS: [Color; 4] = [0xffffffff, 0xffd5e6f3, 0xff2d5775, 0xff2f99c9];
        self.next_wave();
        self.card(rect(x, *y, w, 156.0));
        for i in 0..144 {
            let c = COLORS[(key[i / 4] >> (i % 4 * 2) & 3) as usize];
            self.g.fill(rect(x + 18.0 + (i % 12) as f32 * 10.0, *y + 18.0 + (i / 12) as f32 * 10.0, 10.0, 10.0), 0.0, c);
        }
        for (i, line) in key[..32].chunks(8).enumerate() {
            let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
            let text = format!("{}   {}", hex(&line[..4]), hex(&line[4..]));
            self.g.label(&text, Font::Body, rect(x + 162.0, *y + 34.0 + i as f32 * 22.0, w - 176.0, 20.0), Align::Left, DIM);
        }
        *y += 164.0;
        self.note(x, y, w, "Compare this with what the other person sees, best in person. If it is the same, nobody else can read along.");
    }

    // Building blocks. Each one moves `y` below itself.

    /// What follows arrives together, a moment after what came before.
    fn next_wave(&mut self) {
        let i = self.wave.0;
        let dy = self.rise(self.born[1], i * 2);
        if let Some(pose) = self.wave.1.take() {
            self.g.unpose(pose);
        }
        self.wave = (i + 1, Some(self.g.pose(1.0, (0.0, 0.0), (0.0, dy))));
    }

    fn section(&mut self, x: f32, y: &mut f32, name: &str) {
        self.next_wave();
        self.g.label(name, Font::CaptionBold, rect(x + 4.0, *y, 400.0, 18.0), Align::Left, DIM);
        *y += 26.0;
    }

    fn note(&self, x: f32, y: &mut f32, w: f32, text: &str) {
        self.small_print(x, y, w, text, FAINT);
    }

    fn warn(&self, x: f32, y: &mut f32, w: f32, text: &str) {
        self.small_print(x, y, w, text, AMBER);
    }

    fn small_print(&self, x: f32, y: &mut f32, w: f32, text: &str, color: Color) {
        let l = self.g.layout(&text.encode_utf16().collect::<Vec<_>>(), Font::Caption, w - 8.0);
        self.g.text(&l, x + 4.0, *y, color);
        *y += metrics(&l).height + 20.0;
    }

    /// Rows that can be clicked.
    fn lines(&mut self, id: i64, x: f32, y: &mut f32, w: f32, rows: &[Line]) {
        self.card(rect(x, *y, w, rows.len() as f32 * 48.0));
        for (i, (glyph, name, value, act, color)) in rows.iter().enumerate() {
            let r = rect(x, *y, w, 48.0);
            let near = self.glow(-2000 - id - i as i64, act);
            let quiet = *act == Act::Block;
            if !quiet {
                self.g.fill(r.inset(4.0), 18.0, fade(RAISED, near));
            }
            if i > 0 {
                self.g.fill(rect(x + 18.0, r.y, w - 36.0, 1.0), 0.0, LINE);
            }
            self.g.icon(*glyph, Font::Icon, rect(x + 12.0, r.y, 34.0, 48.0), *color);
            let nw = self.g.width(name, Font::Bold).min(w - 80.0);
            self.g.label(name, Font::Bold, rect(x + 54.0, r.y, nw + 4.0, 48.0), Align::Left, *color);
            let left = x + 54.0 + nw + 16.0;
            self.g.label(value, Font::Body, rect(left, r.y, (r.right() - 18.0 - left).max(0.0), 48.0), Align::Right, DIM);
            self.on(r, act.clone());
            *y += 48.0;
        }
        *y += 20.0;
    }

    /// People or devices, each with a button.
    fn people(&mut self, id: i64, x: f32, y: &mut f32, w: f32, rows: &[Entry]) {
        self.card(rect(x, *y, w, rows.len() as f32 * 58.0));
        for (i, (name, about, button)) in rows.iter().enumerate() {
            let room = w - if button.is_some() { 130.0 } else { 36.0 };
            let ty = if about.is_empty() { 19.0 } else { 10.0 };
            self.g.label(name, Font::Bold, rect(x + 18.0, *y + ty, room, 20.0), Align::Left, TEXT);
            let color = if about.starts_with("This PC") { GREEN } else { DIM };
            self.g.label(about, Font::Caption, rect(x + 18.0, *y + 31.0, room, 18.0), Align::Left, color);
            if let Some((label, act)) = button {
                self.pill(-2000 - id - i as i64, rect(x + w - 104.0, *y + 13.0, 88.0, 32.0), label, false, act.clone());
            }
            *y += 58.0;
        }
        *y += 20.0;
    }

    fn toggles(&mut self, x: f32, y: &mut f32, w: f32, rows: &[(Toggle, &str, &str, &str)]) {
        self.card(rect(x, *y, w, rows.len() as f32 * 62.0));
        for (i, (t, name, about, risk)) in rows.iter().enumerate() {
            self.switch_row(*t as i64, rect(x, *y, w, 62.0), i > 0, (name, about, risk), self.settings.on(*t), Act::Toggle(*t));
            *y += 62.0;
        }
        *y += 24.0;
    }

    /// `risk`: what to say instead of `about` while the switch is on ("+…") or off ("-…").
    /// Nothing is forbidden, but nobody should be surprised.
    fn switch_row(&mut self, id: i64, r: Rect, line: bool, (name, about, risk): (&str, &str, &str), on: bool, act: Act) {
        let x = r.x;
        if line {
            self.g.fill(rect(x + 18.0, r.y, r.w - 36.0, 1.0), 0.0, LINE);
        }
        let risky = !risk.is_empty() && risk.starts_with('+') == on;
        let (about, color) = if risky { (&risk[1..], AMBER) } else { (about, DIM) };
        self.g.label(name, Font::Bold, rect(x + 18.0, r.y + 11.0, r.w - 100.0, 20.0), Align::Left, TEXT);
        self.g.label(about, Font::Caption, rect(x + 18.0, r.y + 32.0, r.w - 100.0, 18.0), Align::Left, color);
        let a = self.swing(-100 - id, on as u8 as f32 * 100.0) / 100.0;
        let near = self.glow(-900 - id, &act);
        let held = self.pressed.as_ref() == Some(&act) && self.hot(&act);
        let held = self.ease(16, id, held as u8 as f32);
        let k = rect(r.right() - 66.0, r.y + 17.0, 48.0, 28.0);
        self.g.fill(k, 14.0, mix(mix(RAISED, 0xff2f2f33, near), if risky && on { AMBER } else { WHITE }, a));
        self.g.stroke(k, 14.0, LINE);
        // The knob stretches while held, towards where it will go.
        let knob = 22.0 + 4.0 * held;
        self.g.fill(rect(k.x + 3.0 + a * (42.0 - knob), k.y + 3.0, knob, 22.0), 11.0, mix(DIM, BLACK, a));
        self.on(r, act);
    }

    fn choice(&mut self, x: f32, y: &mut f32, w: f32, c: Choice, names: &[&str]) {
        let now = self.settings.get(c) as usize;
        self.segments(30 + c as i64 * 10, rect(x, *y, w, 44.0), names, now, |i| Act::Pick(c, i as u8));
        *y += 68.0;
    }

    /// A row of options with a marker that slides to the chosen one.
    pub fn segments(&mut self, id: i64, r: Rect, names: &[&str], now: usize, act: impl Fn(usize) -> Act) {
        self.g.fill(r, r.h / 2.0, CARD);
        self.g.stroke(r, r.h / 2.0, LINE);
        let font = if (r.w - 8.0) / (names.len() as f32) < 84.0 || r.h < 40.0 { Font::CaptionBold } else { Font::Bold };
        // Longer names get more room when it is scarce.
        let widths: Vec<f32> = names.iter().map(|n| self.g.width(n, font)).collect();
        let even = (r.w - 8.0) / names.len() as f32;
        let snug = widths.iter().any(|w| *w > even - 12.0);
        let spare = (r.w - 8.0 - widths.iter().sum::<f32>()) / names.len() as f32;
        let cells: Vec<f32> = widths.iter().map(|w| if snug { w + spare } else { even }).collect();
        let left_of = |t: f32| {
            let i = (t.max(0.0) as usize).min(cells.len() - 1);
            cells[..i].iter().sum::<f32>() + cells[i] * (t - i as f32)
        };
        // One edge hurries ahead and swings, the other follows: the marker stretches on its way.
        let left = left_of(self.follow(id, now as f32 * 100.0) / 100.0);
        let right = left_of(self.swing(id, now as f32 * 100.0) / 100.0 + 1.0);
        let wide = (right - left).max(r.h - 8.0);
        let marker = rect(r.x + 4.0 + left, r.y + 4.0, wide.min(r.w - 8.0 - left), r.h - 8.0);
        let place = |i: usize| rect(r.x + 4.0 + cells[..i].iter().sum::<f32>(), r.y, cells[i], r.h);
        for (i, name) in names.iter().enumerate() {
            let act = act(i);
            let hot = self.glow(-10_000 - id * 10 - i as i64, &act);
            self.g.label(name, font, place(i), Align::Center, mix(DIM, TEXT, hot));
            self.on(place(i), act);
        }
        // The names turn black exactly where the marker is.
        self.g.fill(marker, marker.h / 2.0, WHITE);
        self.g.clip(marker);
        names.iter().enumerate().for_each(|(i, name)| self.g.label(name, font, place(i), Align::Center, BLACK));
        self.g.unclip();
    }
}
