//! Looking after chats, bots and the account itself.

use std::{collections::HashMap, rc::Rc};

use grammers_client::{Client, message::InputMessage, tl};
use grammers_session::types::PeerRef;

use crate::{
    convert::*,
    model::*,
    net::{Net, Res},
};

/// In the order of `RULES`.
fn privacy_key(i: usize) -> tl::enums::InputPrivacyKey {
    use tl::enums::InputPrivacyKey as K;
    match i {
        0 => K::PhoneNumber,
        1 => K::AddedByPhone,
        2 => K::StatusTimestamp,
        3 => K::ProfilePhoto,
        4 => K::About,
        5 => K::Birthday,
        6 => K::Forwards,
        7 => K::PhoneCall,
        8 => K::PhoneP2P,
        _ => K::ChatInvite,
    }
}

fn updates_of(u: tl::enums::Updates) -> (Vec<tl::enums::User>, Vec<tl::enums::Chat>) {
    match u {
        tl::enums::Updates::Updates(u) => (u.users, u.chats),
        tl::enums::Updates::Combined(u) => (u.users, u.chats),
        _ => Default::default(),
    }
}

/// What an invite link or a public name points to.
#[derive(Debug, PartialEq)]
enum Way {
    Invite(String),
    Name(String),
}

fn read_link(text: &str) -> Option<Way> {
    let t = text.trim();
    let invite = |h: &str| {
        let h: String = h.chars().take_while(|c| c.is_ascii_alphanumeric() || "_-".contains(*c)).collect();
        (h.len() > 8).then_some(Way::Invite(h))
    };
    if let Some(h) = t.strip_prefix("tg://join?invite=") {
        return invite(h);
    }
    let bare = t.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.");
    let path = ["t.me/", "telegram.me/", "telegram.dog/"].iter().find_map(|h| bare.strip_prefix(h));
    if let Some(h) = path.and_then(|p| p.strip_prefix('+').or(p.strip_prefix("joinchat/"))) {
        return invite(h);
    }
    let name = path.unwrap_or(t.trim_start_matches('@'));
    let name = name.split(['/', '?', '#']).next()?;
    let sound = (4..=32).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    sound.then(|| Way::Name(name.into()))
}

impl Net {
    pub async fn manage(self: &Rc<Self>, c: &Client, cmd: Cmd) -> Res {
        use tl::functions as f;
        match cmd {
            Cmd::Stories => self.stories(c).await?,
            Cmd::StorySeen { peer, id } => self.story_seen(c, peer, id).await?,
            Cmd::Vote { chat, id, options } => {
                let ask = f::messages::SendVote { peer: self.peer(chat)?.into(), msg_id: id, options };
                let updates = match c.invoke(&ask).await? {
                    tl::enums::Updates::Updates(u) => u.updates,
                    tl::enums::Updates::Combined(u) => u.updates,
                    tl::enums::Updates::UpdateShort(u) => vec![u.update],
                    _ => vec![],
                };
                for u in updates {
                    if let tl::enums::Update::MessagePoll(u) = u {
                        self.poll_update(u);
                    }
                }
            }
            Cmd::NewPoll { chat, question, answers, multiple } => {
                let plain = |text| tl::types::TextWithEntities { text, entities: vec![] }.into();
                let answers = answers.into_iter().map(|a| tl::types::InputPollAnswer { text: plain(a), media: None }.into()).collect();
                let poll = tl::types::Poll {
                    id: 0,
                    closed: false,
                    public_voters: false,
                    multiple_choice: multiple,
                    quiz: false,
                    open_answers: false,
                    revoting_disabled: false,
                    shuffle_answers: false,
                    hide_results_until_close: false,
                    creator: false,
                    subscribers_only: false,
                    question: plain(question),
                    answers,
                    close_period: None,
                    close_date: None,
                    countries_iso2: None,
                    hash: 0,
                };
                let media = tl::types::InputMediaPoll {
                    poll: poll.into(),
                    correct_answers: None,
                    attached_media: None,
                    solution: None,
                    solution_entities: None,
                    solution_media: None,
                };
                // The message itself arrives like any other.
                c.send_message(self.peer(chat)?, InputMessage::new().media(media)).await?;
            }
            Cmd::SendFile { chat, path } => self.send_file(c, chat, path).await?,
            Cmd::SendVoice { chat, voice, reply } => self.send_voice(c, chat, voice, reply).await?,
            Cmd::Save { media, name, from } => self.save_media(c, media, &name, from).await?,
            Cmd::Tweak(chat, tweak) => self.tweak(c, chat, tweak).await?,
            Cmd::About(chat) => {
                let about = self.about(c, chat).await?;
                self.send(Ev::About(Box::new(about)));
            }
            Cmd::Show(id) => {
                if let Some(chat) = self.known.borrow().get(&id) {
                    self.send(Ev::Show(Box::new(chat.clone())));
                }
            }
            Cmd::Create { title, channel } => {
                // Large groups need no members to begin with.
                let ask = f::channels::CreateChannel {
                    broadcast: channel,
                    megagroup: !channel,
                    for_import: false,
                    forum: false,
                    title,
                    about: String::new(),
                    geo_point: None,
                    address: None,
                    ttl_period: None,
                };
                let (users, chats) = updates_of(c.invoke(&ask).await?);
                self.show_first(c, users, chats).await;
            }
            Cmd::Join(link) => self.join(c, &link).await?,
            Cmd::Press { chat, id, data } => {
                let ask = f::messages::GetBotCallbackAnswer { game: false, peer: self.peer(chat)?.into(), msg_id: id, data: Some(data), password: None };
                match c.invoke(&ask).await {
                    Ok(tl::enums::messages::BotCallbackAnswer::Answer(a)) => {
                        if let Some(text) = a.message {
                            self.send(Ev::Info(text));
                        }
                        if let Some(url) = a.url {
                            self.send(Ev::Url(url));
                        }
                    }
                    // Many bots just do their work without saying anything.
                    Err(e) if e.is("BOT_RESPONSE_TIMEOUT") => {}
                    Err(e) => return Err(e),
                }
            }
            Cmd::Forward { from, ids, to } => {
                if from >= SECRET || to >= SECRET {
                    self.send(Ev::Error("Messages cannot be forwarded into or out of secret chats".into()));
                    return Ok(());
                }
                let sent = c.forward_messages(self.peer(to)?, &ids, self.peer(from)?).await?;
                for m in sent.into_iter().flatten() {
                    self.send(Ev::Sent { chat: to, tmp: 0, msg: message(&m) });
                }
                self.send(Ev::Info("Forwarded".into()));
            }
            Cmd::PinMsg { chat, id } => {
                c.pin_message(self.peer(chat)?, id).await?;
                self.send(Ev::Info("Pinned".into()));
            }
            Cmd::Find { chat, text } => {
                let mut it = c.search_messages(self.peer(chat)?).query(&text).limit(40);
                let mut list = Vec::new();
                while let Some(m) = it.next().await? {
                    list.push(message(&m));
                }
                self.send(Ev::Results { chat, list });
            }
            Cmd::Sponsored(chat) => {
                let r = c.invoke(&f::messages::GetSponsoredMessages { peer: self.peer(chat)?.into(), msg_id: None }).await?;
                let ad = match r {
                    tl::enums::messages::SponsoredMessages::Messages(m) => m.messages.into_iter().next().map(|m| {
                        let tl::enums::SponsoredMessage::Message(m) = m;
                        Sponsored { id: m.random_id, title: m.title, text: m.message, button: m.button_text, url: m.url }
                    }),
                    _ => None,
                };
                self.send(Ev::Sponsored { chat, ad });
            }
            Cmd::SponsoredSeen(random_id) => drop(c.invoke(&f::messages::ViewSponsoredMessage { random_id }).await?),
            Cmd::SponsoredClicked(random_id) => {
                c.invoke(&f::messages::ClickSponsoredMessage { media: false, fullscreen: false, random_id }).await?;
            }
            Cmd::Profile => self.profile(c).await?,
            Cmd::Own(own) => {
                self.own(c, own).await?;
                self.profile(c).await?;
            }
            Cmd::Rules => self.rules(c).await?,
            Cmd::Rule(i, who) => {
                self.set_rule(c, i, who).await?;
                self.rules(c).await?;
            }
            Cmd::Global(rules) => self.set_global(c, rules).await?,
            Cmd::LockDown => self.lock_down(c).await?,
            Cmd::Devices => self.devices(c).await?,
            Cmd::EndDevice(hash) => {
                c.invoke(&f::account::ResetAuthorization { hash }).await?;
                self.devices(c).await?;
            }
            Cmd::EndDevices => {
                c.invoke(&f::auth::ResetAuthorizations {}).await?;
                self.send(Ev::Info("All other devices were logged out".into()));
                self.devices(c).await?;
            }
            Cmd::Webs => self.webs(c).await?,
            Cmd::EndWeb(hash) => {
                c.invoke(&f::account::ResetWebAuthorization { hash }).await?;
                self.webs(c).await?;
            }
            Cmd::Blocked => self.blocked(c).await?,
            _ => {}
        }
        Ok(())
    }

    async fn show_first(&self, c: &Client, users: Vec<tl::enums::User>, chats: Vec<tl::enums::Chat>) {
        let mut list = self.chats_of(c, vec![], chats).await;
        if list.is_empty() {
            list = self.chats_of(c, users, vec![]).await;
        }
        if let Some(chat) = list.into_iter().next() {
            self.send(Ev::Show(Box::new(chat)));
        }
    }

    // ------------------------------------------------------------ chats

    async fn join(&self, c: &Client, link: &str) -> Res {
        use tl::enums::{ChatInvite as I, messages::ChatInviteJoinResult as J};
        match read_link(link) {
            Some(Way::Name(username)) => {
                let tl::enums::contacts::ResolvedPeer::Peer(p) = c.invoke(&tl::functions::contacts::ResolveUsername { username, referer: None }).await?;
                self.show_first(c, p.users, p.chats).await;
            }
            Some(Way::Invite(hash)) => {
                if let I::Already(a) = c.invoke(&tl::functions::messages::CheckChatInvite { hash: hash.clone() }).await? {
                    self.show_first(c, vec![], vec![a.chat]).await;
                    return Ok(());
                }
                match c.invoke(&tl::functions::messages::ImportChatInvite { hash }).await? {
                    J::Ok(r) => {
                        let (users, chats) = updates_of(r.updates);
                        self.show_first(c, users, chats).await;
                    }
                    J::WebView(_) => self.send(Ev::Error("This chat asks questions first. Join it with an official app".into())),
                }
            }
            None => self.send(Ev::Error("That is neither an invite link nor a public name".into())),
        }
        Ok(())
    }

    async fn tweak(&self, c: &Client, chat: ChatId, tweak: Tweak) -> Res {
        use tl::functions as f;
        let p = self.peer(chat)?;
        let dialog = || tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer { peer: p.into() });
        let known = self.known.borrow().get(&chat).cloned();
        let kind = known.as_ref().map_or(Kind::User, |k| k.kind);
        // Old small groups work differently from all others.
        let small = chat < 0 && chat > -1_000_000_000_000;
        match &tweak {
            Tweak::Pin(on) => {
                c.invoke(&f::messages::ToggleDialogPin { pinned: *on, peer: dialog() }).await?;
                self.send(Ev::Pinned { chat, on: *on });
            }
            Tweak::Archive(on) => {
                let peer = tl::types::InputFolderPeer { peer: p.into(), folder_id: *on as i32 };
                c.invoke(&f::folders::EditPeerFolders { folder_peers: vec![peer.into()] }).await?;
                self.send(Ev::Archived { chat, on: *on });
            }
            Tweak::Mute(until) => {
                let settings = tl::types::InputPeerNotifySettings {
                    show_previews: None,
                    silent: None,
                    mute_until: Some(*until),
                    sound: None,
                    stories_muted: None,
                    stories_hide_sender: None,
                    stories_sound: None,
                };
                let peer = tl::types::InputNotifyPeer { peer: p.into() };
                c.invoke(&f::account::UpdateNotifySettings { peer: peer.into(), settings: settings.into() }).await?;
                self.send(Ev::Muted { chat, on: *until as i64 > now() });
            }
            Tweak::Unread(on) => {
                if !on {
                    c.mark_as_read(p).await?;
                }
                c.invoke(&f::messages::MarkDialogUnread { unread: *on, parent_peer: None, peer: dialog() }).await?;
                self.send(Ev::ReadIn { chat, unread: *on as i32 });
            }
            Tweak::Block(on) => {
                if *on {
                    c.invoke(&f::contacts::Block { my_stories_from: false, id: p.into() }).await?;
                } else {
                    c.invoke(&f::contacts::Unblock { my_stories_from: false, id: p.into() }).await?;
                }
                self.send(Ev::Info(if *on { "Blocked" } else { "Unblocked" }.into()));
            }
            Tweak::Contact(true) => {
                let name = known.map(|k| k.name).unwrap_or_default();
                let (first, last) = name.split_once(' ').unwrap_or((&name, ""));
                // The other person does not get to see our phone number.
                let ask = f::contacts::AddContact {
                    add_phone_privacy_exception: false,
                    id: p.into(),
                    first_name: first.into(),
                    last_name: last.into(),
                    phone: String::new(),
                    note: None,
                };
                c.invoke(&ask).await?;
            }
            Tweak::Contact(false) => drop(c.invoke(&f::contacts::DeleteContacts { id: vec![p.into()] }).await?),
            Tweak::Ttl(period) => drop(c.invoke(&f::messages::SetHistoryTtl { peer: p.into(), period: *period }).await?),
            Tweak::Title(title) => {
                if small {
                    c.invoke(&f::messages::EditChatTitle { chat_id: p.into(), title: title.clone() }).await?;
                } else {
                    c.invoke(&f::channels::EditTitle { channel: p.into(), title: title.clone() }).await?;
                }
                if let Some(mut k) = known {
                    k.name = title.clone();
                    self.known.borrow_mut().insert(chat, k.clone());
                    self.send(Ev::Changed(Box::new(k)));
                }
            }
            Tweak::Text(about) => drop(c.invoke(&f::messages::EditChatAbout { peer: p.into(), about: about.clone() }).await?),
            Tweak::Clear { both } => {
                self.clear(c, p, kind, small, true, *both).await?;
                self.send(Ev::Cleared(chat));
            }
            Tweak::Leave { delete } => {
                match kind {
                    Kind::User | Kind::Saved | Kind::Secret => self.clear(c, p, kind, small, false, *delete).await?,
                    _ if small && *delete => drop(c.invoke(&f::messages::DeleteChat { chat_id: p.into() }).await?),
                    _ if small => {
                        c.invoke(&f::messages::DeleteChatUser { revoke_history: false, chat_id: p.into(), user_id: tl::enums::InputUser::UserSelf }).await?;
                        self.clear(c, p, kind, small, false, false).await?;
                    }
                    _ if *delete => drop(c.invoke(&f::channels::DeleteChannel { channel: p.into() }).await?),
                    _ => drop(c.invoke(&f::channels::LeaveChannel { channel: p.into() }).await?),
                }
                self.send(Ev::ChatGone(chat));
            }
            Tweak::Kick(user) => c.kick_participant(p, self.peer(*user)?).await?,
            Tweak::Invite => {
                let ask = f::messages::ExportChatInvite {
                    legacy_revoke_permanent: false,
                    request_needed: false,
                    peer: p.into(),
                    expire_date: None,
                    usage_limit: None,
                    title: None,
                    subscription_pricing: None,
                };
                if let tl::enums::ExportedChatInvite::ChatInviteExported(i) = c.invoke(&ask).await? {
                    let mut about = self.about(c, chat).await?;
                    about.link = i.link;
                    self.send(Ev::About(Box::new(about)));
                }
                return Ok(());
            }
            Tweak::Join => {
                use tl::enums::messages::ChatInviteJoinResult as J;
                match c.invoke(&f::channels::JoinChannel { channel: p.into() }).await? {
                    J::Ok(r) => {
                        let (users, chats) = updates_of(r.updates);
                        self.show_first(c, users, chats).await;
                    }
                    J::WebView(_) => self.send(Ev::Error("This chat asks questions first. Join it with an official app".into())),
                }
            }
        }
        self.mark(chat, &tweak);
        if matches!(tweak, Tweak::Block(_) | Tweak::Contact(_) | Tweak::Ttl(_) | Tweak::Title(_) | Tweak::Text(_) | Tweak::Kick(_)) {
            let about = self.about(c, chat).await?;
            self.send(Ev::About(Box::new(about)));
        }
        Ok(())
    }

    async fn clear(&self, c: &Client, p: PeerRef, kind: Kind, small: bool, just_clear: bool, revoke: bool) -> Res {
        if matches!(kind, Kind::Group | Kind::Channel) && !small {
            c.invoke(&tl::functions::channels::DeleteHistory { for_everyone: revoke, channel: p.into(), max_id: 0 }).await?;
            return Ok(());
        }
        // Long histories are removed in several rounds.
        for _ in 0..100 {
            let ask = tl::functions::messages::DeleteHistory { just_clear, revoke, peer: p.into(), max_id: 0, min_date: None, max_date: None };
            let tl::enums::messages::AffectedHistory::History(left) = c.invoke(&ask).await?;
            if left.offset <= 0 {
                break;
            }
        }
        Ok(())
    }

    async fn about(&self, c: &Client, chat: ChatId) -> Res<About> {
        use tl::functions as f;
        let p = self.peer(chat)?;
        let mut a = About { chat, ..Default::default() };
        let command = |tl::enums::BotCommand::Command(b): tl::enums::BotCommand| (b.command, b.description);
        let of_bots =
            |list: Vec<tl::enums::BotInfo>| list.into_iter().flat_map(|tl::enums::BotInfo::Info(b)| b.commands.unwrap_or_default()).map(command).collect();
        let invite = |i: Option<tl::enums::ExportedChatInvite>| match i {
            Some(tl::enums::ExportedChatInvite::ChatInviteExported(i)) => i.link,
            _ => String::new(),
        };
        if chat > 0 {
            let tl::enums::users::UserFull::Full(full) = c.invoke(&f::users::GetFullUser { id: p.into() }).await?;
            let tl::enums::UserFull::Full(u) = full.full_user;
            for user in full.users {
                if let tl::enums::User::User(user) = user
                    && user.id == chat
                {
                    a.phone = user.phone.map(|p| format!("+{p}")).unwrap_or_default();
                    a.contact = user.contact;
                }
            }
            a.text = u.about.unwrap_or_default();
            a.blocked = u.blocked;
            a.ttl = u.ttl_period.unwrap_or(0);
            a.commands = of_bots(u.bot_info.into_iter().collect());
            if a.text.is_empty() {
                a.text = self.known.borrow().get(&chat).and_then(|k| k.username.clone()).map(|n| format!("@{n}")).unwrap_or_default();
            }
            return Ok(a);
        }
        let small = chat > -1_000_000_000_000;
        let full = if small {
            c.invoke(&f::messages::GetFullChat { chat_id: p.into() }).await?
        } else {
            c.invoke(&f::channels::GetFullChannel { channel: p.into() }).await?
        };
        let tl::enums::messages::ChatFull::Full(full) = full;
        let mut roles: Vec<(i64, &str)> = Vec::new();
        let mut users = full.users;
        match full.full_chat {
            tl::enums::ChatFull::Full(g) => {
                use tl::enums::{ChatParticipant as P, ChatParticipants as Ps};
                a.text = g.about;
                a.ttl = g.ttl_period.unwrap_or(0);
                a.link = invite(g.exported_invite);
                a.commands = of_bots(g.bot_info.unwrap_or_default());
                if let Ps::Participants(ps) = g.participants {
                    a.count = ps.participants.len() as i32;
                    roles.extend(ps.participants.iter().map(|p| match p {
                        P::Creator(p) => (p.user_id, "owner"),
                        P::Admin(p) => (p.user_id, "admin"),
                        P::Participant(p) => (p.user_id, ""),
                    }));
                }
            }
            tl::enums::ChatFull::ChannelFull(g) => {
                a.text = g.about;
                a.ttl = g.ttl_period.unwrap_or(0);
                a.link = invite(g.exported_invite);
                a.commands = of_bots(g.bot_info);
                a.count = g.participants_count.unwrap_or(0);
                if g.can_view_participants && !g.participants_hidden {
                    use tl::enums::{ChannelParticipant as P, channels::ChannelParticipants as Ps};
                    let filter = tl::enums::ChannelParticipantsFilter::ChannelParticipantsRecent;
                    let ask = f::channels::GetParticipants { channel: p.into(), filter, offset: 0, limit: 200, hash: 0 };
                    if let Ok(Ps::Participants(ps)) = c.invoke(&ask).await {
                        users.extend(ps.users);
                        roles.extend(ps.participants.iter().filter_map(|p| match p {
                            P::Creator(p) => Some((p.user_id, "owner")),
                            P::Admin(p) => Some((p.user_id, "admin")),
                            P::Participant(p) => Some((p.user_id, "")),
                            P::ParticipantSelf(p) => Some((p.user_id, "")),
                            _ => None,
                        }));
                    }
                }
            }
            _ => {}
        }
        let people: HashMap<ChatId, Chat> = self.chats_of(c, users, vec![]).await.into_iter().map(|u| (u.id, u)).collect();
        for (id, role) in roles {
            if let Some(u) = people.get(&id)
                && !a.people.iter().any(|p| p.id == id)
            {
                let name = if u.kind == Kind::Saved { "You".into() } else { u.name.clone() };
                a.people.push(Person { id, name, role, bot: u.bot });
            }
        }
        a.people.sort_by_key(|p| match p.role {
            "owner" => 0,
            "admin" => 1,
            _ => 2,
        });
        Ok(a)
    }

    // ------------------------------------------------------------ the account

    async fn profile(&self, c: &Client) -> Res {
        use tl::functions as f;
        let tl::enums::users::UserFull::Full(full) = c.invoke(&f::users::GetFullUser { id: tl::enums::InputUser::UserSelf }).await?;
        let tl::enums::UserFull::Full(about) = full.full_user;
        let tl::enums::account::Password::Password(password) = c.invoke(&f::account::GetPassword {}).await?;
        let tl::enums::AccountDaysTtl::Ttl(ttl) = c.invoke(&f::account::GetAccountTtl {}).await?;
        let mut p = Profile { bio: about.about.unwrap_or_default(), password: password.has_password, months: (ttl.days + 15) / 30, ..Default::default() };
        for user in full.users {
            let peer = grammers_client::peer::Peer::User(grammers_client::peer::User::from_raw(c, user.clone()));
            if let tl::enums::User::User(u) = user
                && u.is_self
            {
                p.photo = peer.photo(false).await.ok().flatten();
                (p.first, p.last) = (u.first_name.unwrap_or_default(), u.last_name.unwrap_or_default());
                p.username = u.username.unwrap_or_default();
                p.phone = u.phone.map(|p| format!("+{p}")).unwrap_or_default();
            }
        }
        self.send(Ev::Profile(Box::new(p)));
        Ok(())
    }

    async fn own(&self, c: &Client, own: Own) -> Res {
        use tl::functions as f;
        let profile = |first, last, about| f::account::UpdateProfile { first_name: first, last_name: last, about };
        match own {
            Own::Name(first, last) => drop(c.invoke(&profile(Some(first), Some(last), None)).await?),
            Own::Bio(bio) => drop(c.invoke(&profile(None, None, Some(bio))).await?),
            Own::Username(username) => match c.invoke(&f::account::UpdateUsername { username }).await {
                Err(e) if e.is("USERNAME_NOT_MODIFIED") => {}
                result => drop(result?),
            },
            Own::Months(months) => {
                let ttl = tl::types::AccountDaysTtl { days: months * 30 + months / 2 };
                c.invoke(&f::account::SetAccountTtl { ttl: ttl.into() }).await?;
            }
            Own::Photo(path) => {
                let Some(bytes) = self.clean_photo(&path).await? else {
                    self.send(Ev::Error("Only JPEG and PNG pictures can be used".into()));
                    return Ok(());
                };
                let up = c.upload_stream(&mut &bytes[..], bytes.len(), "photo.jpg".into()).await?;
                let ask = f::photos::UploadProfilePhoto {
                    fallback: false,
                    bot: None,
                    file: Some(up.raw),
                    video: None,
                    video_start_ts: None,
                    video_emoji_markup: None,
                };
                c.invoke(&ask).await?;
            }
            Own::NoPhoto => {
                let tl::enums::users::UserFull::Full(full) = c.invoke(&f::users::GetFullUser { id: tl::enums::InputUser::UserSelf }).await?;
                let tl::enums::UserFull::Full(about) = full.full_user;
                if let Some(tl::enums::Photo::Photo(p)) = about.profile_photo {
                    let id = tl::types::InputPhoto { id: p.id, access_hash: p.access_hash, file_reference: p.file_reference };
                    c.invoke(&f::photos::DeletePhotos { id: vec![id.into()] }).await?;
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ privacy

    async fn rules(&self, c: &Client) -> Res {
        use tl::enums::PrivacyRule as R;
        use tl::functions::account as f;
        let mut out = Rules::default();
        for i in 0..RULES.len() - 1 {
            let tl::enums::account::PrivacyRules::Rules(r) = c.invoke(&f::GetPrivacy { key: privacy_key(i) }).await?;
            let has = |want: fn(&R) -> bool| r.rules.iter().any(want);
            out.who.push(Some(if has(|r| matches!(r, R::PrivacyValueAllowAll)) {
                Who::Everybody
            } else if has(|r| matches!(r, R::PrivacyValueAllowContacts)) {
                Who::Contacts
            } else {
                Who::Nobody
            }));
        }
        let tl::enums::GlobalPrivacySettings::Settings(g) = c.invoke(&f::GetGlobalPrivacySettings {}).await?;
        // The last rule has a home of its own.
        out.who.push(Some(if g.new_noncontact_peers_require_premium { Who::Contacts } else { Who::Everybody }));
        out.archive_strangers = g.archive_and_mute_new_noncontact_peers;
        out.hide_read_time = g.hide_read_marks;
        out.top_people = !matches!(
            c.invoke(&tl::functions::contacts::GetTopPeers {
                correspondents: true,
                bots_pm: false,
                bots_inline: false,
                phone_calls: false,
                forward_users: false,
                forward_chats: false,
                groups: false,
                channels: false,
                bots_app: false,
                bots_guestchat: false,
                offset: 0,
                limit: 1,
                hash: 0,
            })
            .await,
            Ok(tl::enums::contacts::TopPeers::Disabled)
        );
        let tl::enums::DefaultHistoryTtl::Ttl(ttl) = c.invoke(&tl::functions::messages::GetDefaultHistoryTtl {}).await?;
        out.ttl = ttl.period;
        self.send(Ev::Rules(Box::new(out)));
        Ok(())
    }

    /// Change who, but keep the people who were allowed or refused by name.
    async fn set_rule(&self, c: &Client, i: usize, who: Who) -> Res {
        use tl::enums::{InputPrivacyRule as I, PrivacyRule as R};
        use tl::functions::account as f;
        if i == RULES.len() - 1 {
            let tl::enums::GlobalPrivacySettings::Settings(mut g) = c.invoke(&f::GetGlobalPrivacySettings {}).await?;
            g.new_noncontact_peers_require_premium = who != Who::Everybody;
            c.invoke(&f::SetGlobalPrivacySettings { settings: g.into() }).await?;
            return Ok(());
        }
        let tl::enums::account::PrivacyRules::Rules(old) = c.invoke(&f::GetPrivacy { key: privacy_key(i) }).await?;
        let hashes: HashMap<i64, i64> =
            old.users.iter().filter_map(|u| if let tl::enums::User::User(u) = u { Some((u.id, u.access_hash?)) } else { None }).collect();
        let users = |ids: &Vec<i64>| -> Vec<tl::enums::InputUser> {
            ids.iter().filter_map(|id| Some(tl::types::InputUser { user_id: *id, access_hash: *hashes.get(id)? }.into())).collect()
        };
        let mut rules: Vec<I> = old
            .rules
            .iter()
            .filter_map(|r| match r {
                R::PrivacyValueAllowUsers(r) => Some(tl::types::InputPrivacyValueAllowUsers { users: users(&r.users) }.into()),
                R::PrivacyValueDisallowUsers(r) => Some(tl::types::InputPrivacyValueDisallowUsers { users: users(&r.users) }.into()),
                R::PrivacyValueAllowChatParticipants(r) => Some(tl::types::InputPrivacyValueAllowChatParticipants { chats: r.chats.clone() }.into()),
                R::PrivacyValueDisallowChatParticipants(r) => Some(tl::types::InputPrivacyValueDisallowChatParticipants { chats: r.chats.clone() }.into()),
                _ => None,
            })
            .collect();
        match who {
            Who::Everybody => rules.push(I::InputPrivacyValueAllowAll),
            // Being found by number cannot be turned off completely.
            Who::Contacts | Who::Nobody if who == Who::Contacts || i == 1 => rules.extend([I::InputPrivacyValueAllowContacts, I::InputPrivacyValueDisallowAll]),
            _ => rules.push(I::InputPrivacyValueDisallowAll),
        }
        c.invoke(&f::SetPrivacy { key: privacy_key(i), rules }).await?;
        Ok(())
    }

    async fn set_global(&self, c: &Client, new: Rules) -> Res {
        use tl::functions::account as f;
        let tl::enums::GlobalPrivacySettings::Settings(mut g) = c.invoke(&f::GetGlobalPrivacySettings {}).await?;
        (g.archive_and_mute_new_noncontact_peers, g.hide_read_marks) = (new.archive_strangers, new.hide_read_time);
        c.invoke(&f::SetGlobalPrivacySettings { settings: g.into() }).await?;
        c.invoke(&tl::functions::contacts::ToggleTopPeers { enabled: new.top_people }).await?;
        c.invoke(&tl::functions::messages::SetDefaultHistoryTtl { period: new.ttl }).await?;
        self.rules(c).await
    }

    /// Apply Telegram's own strictest sensible privacy settings to the account.
    async fn lock_down(&self, c: &Client) -> Res {
        use Who::{Contacts as C, Nobody as N};
        for (i, who) in [N, C, N, C, C, N, N, C, N, C].into_iter().enumerate() {
            self.set_rule(c, i, who).await?;
        }
        self.send(Ev::Info("Account locked down".into()));
        self.rules(c).await
    }

    async fn devices(&self, c: &Client) -> Res {
        let tl::enums::account::Authorizations::Authorizations(a) = c.invoke(&tl::functions::account::GetAuthorizations {}).await?;
        let list = a.authorizations.into_iter().map(|tl::enums::Authorization::Authorization(a)| Device {
            hash: a.hash,
            current: a.current,
            name: format!("{} · {}", a.app_name, a.device_model),
            place: format!("{} · {}", a.country, a.ip),
        });
        self.send(Ev::Devices(list.collect()));
        Ok(())
    }

    async fn webs(&self, c: &Client) -> Res {
        let tl::enums::account::WebAuthorizations::Authorizations(a) = c.invoke(&tl::functions::account::GetWebAuthorizations {}).await?;
        let list = a.authorizations.into_iter().map(|tl::enums::WebAuthorization::Authorization(a)| Device {
            hash: a.hash,
            current: false,
            name: a.domain,
            place: format!("{} · {} · {}", a.browser, a.region, a.ip),
        });
        self.send(Ev::Webs(list.collect()));
        Ok(())
    }

    async fn blocked(&self, c: &Client) -> Res {
        use tl::enums::contacts::Blocked as B;
        let ask = tl::functions::contacts::GetBlocked { my_stories_from: false, offset: 0, limit: 100 };
        let (users, chats) = match c.invoke(&ask).await? {
            B::Blocked(b) => (b.users, b.chats),
            B::Slice(b) => (b.users, b.chats),
        };
        let list = self.chats_of(c, users, chats).await;
        self.send(Ev::Blocked(list.into_iter().map(|u| Person { id: u.id, name: u.name, role: "", bot: u.bot }).collect()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_names() {
        let invite = || Some(Way::Invite("AbCdEf-1234_xyz".into()));
        assert_eq!(read_link("https://t.me/+AbCdEf-1234_xyz"), invite());
        assert_eq!(read_link("t.me/joinchat/AbCdEf-1234_xyz?x=1"), invite());
        assert_eq!(read_link(" tg://join?invite=AbCdEf-1234_xyz "), invite());
        let name = || Some(Way::Name("some_name".into()));
        assert_eq!(read_link("@some_name"), name());
        assert_eq!(read_link("some_name"), name());
        assert_eq!(read_link("http://telegram.me/some_name/123"), name());
        for bad in ["", "@", "t.me/+x", "two words", "https://example.com/some_name"] {
            assert_eq!(read_link(bad), None, "{bad}");
        }
    }
}
