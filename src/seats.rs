//! Several accounts in one window. Each has a seat with everything it shows. One seat is
//! on screen; the others wait and only take in what arrives for them.

use std::{collections::HashMap, mem::swap};

use crate::{model::*, motion::Spring, ui::*};

pub struct Seat {
    screen: Screen,
    busy: bool,
    problem: String,
    second_code: bool,
    link: Link,
    me: String,
    pub chats: Vec<Chat>,
    more_chats: bool,
    loading_chats: bool,
    open: Option<Open>,
    drafts: HashMap<ChatId, String>,
    about: Option<Box<About>>,
    profile: Option<Box<Profile>>,
    rules: Option<Box<Rules>>,
    lists: Lists,
    presence: Option<bool>,
    places: HashMap<ChatId, Spring>,
}

impl Default for Seat {
    fn default() -> Self {
        Self {
            screen: Screen::Loading,
            busy: false,
            problem: String::new(),
            second_code: false,
            link: Link::Offline,
            me: String::new(),
            chats: vec![],
            more_chats: false,
            loading_chats: false,
            open: None,
            drafts: HashMap::new(),
            about: None,
            profile: None,
            rules: None,
            lists: Lists::default(),
            presence: None,
            places: HashMap::new(),
        }
    }
}

impl Ui {
    fn sit(&mut self, s: &mut Seat) {
        swap(&mut self.screen, &mut s.screen);
        swap(&mut self.busy, &mut s.busy);
        swap(&mut self.problem, &mut s.problem);
        swap(&mut self.second_code, &mut s.second_code);
        swap(&mut self.link, &mut s.link);
        swap(&mut self.me, &mut s.me);
        swap(&mut self.chats, &mut s.chats);
        swap(&mut self.more_chats, &mut s.more_chats);
        swap(&mut self.loading_chats, &mut s.loading_chats);
        swap(&mut self.open, &mut s.open);
        swap(&mut self.drafts, &mut s.drafts);
        swap(&mut self.about, &mut s.about);
        swap(&mut self.profile, &mut s.profile);
        swap(&mut self.rules, &mut s.rules);
        swap(&mut self.lists, &mut s.lists);
        swap(&mut self.presence, &mut s.presence);
        swap(&mut self.places, &mut s.places);
    }

    /// Give an event to the account it is for.
    pub fn receive(&mut self, to: AccountId, ev: Ev) {
        let anywhere = matches!(ev, Ev::Image { .. } | Ev::Clip { .. } | Ev::Saved(_) | Ev::Progress { .. });
        if anywhere || to == HERE || to == self.account {
            return self.event(ev);
        }
        let Some(mut seat) = self.parked.remove(&to) else { return };
        match ev {
            Ev::Gone => (),
            Ev::Is(id) => _ = self.parked.insert(id, seat),
            // Nobody asked for these any more.
            Ev::Error(_) | Ev::Info(_) | Ev::Show(_) | Ev::Url(_) | Ev::VoiceBack { .. } => _ = self.parked.insert(to, seat),
            ev => {
                self.sit(&mut seat);
                let front = std::mem::replace(&mut self.account, to);
                self.aside = true;
                self.event(ev);
                self.aside = false;
                self.account = front;
                self.sit(&mut seat);
                self.parked.insert(to, seat);
            }
        }
    }

    /// The network thread told which accounts there are and which one is on screen.
    pub fn accounts(&mut self, list: Vec<Login>, active: AccountId) {
        self.logins = list;
        self.switch(active);
        let logins = &self.logins;
        self.parked.retain(|id, _| logins.iter().any(|l| l.id == *id));
    }

    /// Put another account on screen.
    pub fn switch(&mut self, id: AccountId) {
        if id == self.account {
            return;
        }
        self.stash_draft();
        self.put_away();
        if self.presence == Some(true) {
            self.send(Cmd::Presence(false));
        }
        self.presence = None;
        let mut seat = self.parked.remove(&id).unwrap_or_default();
        self.sit(&mut seat);
        self.parked.insert(self.account, seat);
        self.account = id;
        self.found = None;
        (self.show_settings, self.show_info) = (false, false);
        self.list_scroll = Default::default();
        self.edit(Field::Search).set("");
        for f in SHEET_FIELDS {
            self.edit(f).wipe();
        }
        let draft = self.open.as_ref().and_then(|o| self.drafts.get(&o.id)).cloned().unwrap_or_default();
        self.edit(Field::Composer).set(&draft);
        self.focus = match self.screen {
            Screen::Main => Some(Field::Composer),
            Screen::Loading | Screen::Qr(_) => None,
            _ => Some(Field::First),
        };
        self.dirty = true;
        self.focus_changed(self.focused);
    }

    /// Unread messages of the accounts that are not on screen.
    pub fn unread_elsewhere(&self) -> i32 {
        self.parked.values().map(|s| unread(&s.chats)).sum()
    }

    pub fn unread_of(&self, id: AccountId) -> i32 {
        if id == self.account { unread(&self.chats) } else { self.parked.get(&id).map_or(0, |s| unread(&s.chats)) }
    }

    /// Whether somebody is logged in here, on screen or not.
    pub fn has_accounts(&self) -> bool {
        self.logins.iter().any(|l| l.id != 0)
    }
}

pub fn unread(chats: &[Chat]) -> i32 {
    chats.iter().filter(|c| !c.muted && !c.archived).map(|c| c.unread).sum()
}
