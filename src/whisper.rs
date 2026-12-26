//! Secret chats: carries the packets that `secret` seals and opens. The keys never leave
//! this PC, so these chats exist here and on one device of the other person only.

use std::{rc::Rc, time::Duration};

use grammers_client::{InvocationError, tl};

use crate::{
    convert::{now, preview, secret_message},
    image,
    model::*,
    net::{Net, Res, stubborn},
    secret::{self, Action, Effect, Group, Item, Note, Packet, Secret, Stage},
};

/// How a sealed packet travels.
enum Way {
    Message,
    Service,
    File(tl::enums::InputEncryptedFile),
}

fn number(chat: ChatId) -> i32 {
    (chat - SECRET) as u32 as i32
}

pub type Outgoing = (String, bool, Vec<u8>, Option<(i32, Vec<u8>)>);

impl Net {
    fn with<R>(&self, id: i32, f: impl FnOnce(&mut Secret) -> R) -> Option<R> {
        self.secrets.borrow_mut().iter_mut().find(|s| s.id == id).map(f)
    }

    /// Telegram's numbers for the key exchange, and some fresh random bytes from the server.
    async fn group(&self) -> Res<(Rc<Group>, Vec<u8>)> {
        use tl::enums::messages::DhConfig as D;
        let mut known = self.app.group.lock().await;
        let version = known.as_ref().map_or(0, |k| k.0);
        match (self.client()?.invoke(&tl::functions::messages::GetDhConfig { version, random_length: 256 }).await?, &*known) {
            (D::NotModified(n), Some((_, g))) => Ok((g.clone(), n.random)),
            (D::Config(c), _) => {
                let (g, p) = (c.g, c.p);
                let sound = tokio::task::spawn_blocking(move || Group::new(g, &p)).await.ok().flatten();
                let group = Rc::new(sound.ok_or(InvocationError::Dropped("Telegram proposed unsafe numbers"))?);
                *known = Some((c.version, group.clone()));
                Ok((group, c.random))
            }
            _ => Err(InvocationError::Dropped("no numbers for the key exchange")),
        }
    }

    // ------------------------------------------------------------ what the screen shows

    pub fn secret_chat(&self, s: &Secret) -> Chat {
        let person = self.known.borrow().get(&s.user.0).cloned();
        let last = s.items.last();
        let msg = last.map(|i| secret_message(i, &[]));
        let status = match &s.stage {
            Stage::Asked(_) => format!("Waiting for {} to come online", s.name),
            Stage::Offered(_) => "Wants to start a secret chat".into(),
            Stage::Open if s.ttl > 0 => format!("End-to-end encrypted · deletes after {}", secret::span(s.ttl)),
            Stage::Open => "End-to-end encrypted".into(),
            Stage::Closed => "Closed".into(),
        };
        Chat {
            id: secret_id(s.id),
            kind: Kind::Secret,
            name: s.name.clone(),
            username: None,
            preview: msg.map(|m| preview(&m, Kind::Secret)).unwrap_or_default(),
            date: last.map_or(0, |i| i.date),
            unread: s.unread(),
            pinned: false,
            archived: false,
            muted: person.as_ref().is_some_and(|p| p.muted),
            can_send: s.stage == Stage::Open,
            status,
            bot: false,
            admin: false,
            // Shows the button to accept.
            left: matches!(s.stage, Stage::Offered(_)),
            read_out: s.items.iter().filter(|i| i.out && i.read).map(|i| i.id).max().unwrap_or(0),
            last: last.map_or(0, |i| i.id),
            photo: person.and_then(|p| p.photo),
        }
    }

    fn tell_secret(&self, id: i32) {
        if let Some(chat) = self.secrets.borrow().iter().find(|s| s.id == id).map(|s| self.secret_chat(s)) {
            self.send(Ev::Changed(Box::new(chat)));
        }
    }

    fn tell_item(&self, id: i32, item: i32) {
        let secrets = self.secrets.borrow();
        let Some(s) = secrets.iter().find(|s| s.id == id) else { return };
        if let Some(i) = s.item(item) {
            self.send(Ev::New { chat: self.secret_chat(s), msg: secret_message(i, &s.items) });
        }
    }

    fn note(&self, id: i32, out: bool, text: String) {
        if let Some(item) = self.with(id, |s| s.push_service(out, now(), text)) {
            self.tell_item(id, item);
        }
    }

    // ------------------------------------------------------------ commands

    /// Handle what is about a secret chat and hand back everything else.
    pub async fn secret_command(self: &Rc<Self>, cmd: Cmd) -> Res<Option<Cmd>> {
        let chat = match &cmd {
            Cmd::Secret(chat) if *chat < SECRET => return self.ask_secret(*chat).await.map(|()| None),
            Cmd::Secret(chat) | Cmd::Read(chat) | Cmd::Typing(chat) | Cmd::About(chat) | Cmd::Tweak(chat, _) => *chat,
            Cmd::History { chat, .. } | Cmd::Delete { chat, .. } | Cmd::React { chat, .. } | Cmd::Edit { chat, .. } | Cmd::Sponsored(chat) => *chat,
            Cmd::Find { chat, .. } | Cmd::PinMsg { chat, .. } | Cmd::Press { chat, .. } => *chat,
            _ => return Ok(Some(cmd)),
        };
        if chat < SECRET {
            return Ok(Some(cmd));
        }
        let id = number(chat);
        match cmd {
            Cmd::Secret(_) => self.accept_secret(id).await?,
            Cmd::History { before, .. } => {
                let list = self.with(id, |s| s.items.iter().rev().map(|i| secret_message(i, &s.items)).collect()).unwrap_or_default();
                // All of it fits on one page.
                self.send(Ev::History { chat, before, list: if before == 0 { list } else { vec![] }, more: false });
            }
            Cmd::Find { text, .. } => {
                let text = text.to_lowercase();
                let hit = |i: &&Item| !i.service && i.note.text.to_lowercase().contains(&text);
                let list = self.with(id, |s| s.items.iter().rev().filter(hit).map(|i| secret_message(i, &s.items)).collect()).unwrap_or_default();
                self.send(Ev::Results { chat, list });
            }
            Cmd::Read(_) => {
                let news = self.with(id, |s| {
                    let last = s.items.iter().filter(|i| !i.out).map(|i| i.date).max().unwrap_or(0);
                    (s.unread() > 0).then(|| (s.read(now()), last, peer(s)))
                });
                let Some((ids, date, peer)) = news.flatten() else { return Ok(None) };
                self.save();
                self.arm_expiry();
                self.client()?.invoke(&tl::functions::messages::ReadEncryptedHistory { peer, max_date: date as i32 }).await?;
                if !ids.is_empty() {
                    self.whisper(id, Action::Read(ids)).await?;
                }
            }
            Cmd::Typing(_) => {
                if let Some(peer) = self.with(id, |s| peer(s)) {
                    self.client()?.invoke(&tl::functions::messages::SetEncryptedTyping { peer, typing: true }).await?;
                }
            }
            Cmd::Delete { id: item, .. } => {
                let random = self.with(id, |s| s.remove(item)).flatten();
                self.save_clean();
                self.send(Ev::Deleted { chat: Some(chat), ids: vec![item] });
                if let Some(random) = random {
                    self.whisper(id, Action::Delete(vec![random])).await?;
                }
            }
            Cmd::Tweak(_, Tweak::Ttl(secs)) => {
                self.whisper(id, Action::Ttl(secs)).await?;
                if let Some(last) = self.with(id, |s| s.items.last().map(|i| i.id)).flatten() {
                    self.tell_item(id, last);
                }
                self.about_secret(id);
            }
            Cmd::Tweak(_, Tweak::Clear { .. }) => {
                self.with(id, |s| s.items.clear());
                self.save_clean();
                self.send(Ev::Cleared(chat));
                self.whisper(id, Action::Flush).await?;
            }
            Cmd::Tweak(_, Tweak::Leave { delete }) => {
                let was_open = self.with(id, |s| s.stage != Stage::Closed) == Some(true);
                self.secrets.borrow_mut().retain(|s| s.id != id);
                self.save_clean();
                self.send(Ev::ChatGone(chat));
                if was_open {
                    self.client()?.invoke(&tl::functions::messages::DiscardEncryption { delete_history: delete, chat_id: id }).await?;
                }
            }
            Cmd::About(_) => self.about_secret(id),
            Cmd::Edit { .. } => self.send(Ev::Error("Messages in secret chats cannot be edited".into())),
            Cmd::React { .. } => self.send(Ev::Error("There are no reactions in secret chats".into())),
            _ => {}
        }
        Ok(None)
    }

    fn about_secret(&self, id: i32) {
        let about = self.with(id, |s| About {
            chat: secret_id(id),
            text: "Only this PC and one device of the other person can read this chat. Compare the picture below with theirs: if both look the same, nobody is listening.".into(),
            ttl: s.ttl,
            key: s.key().map(secret::picture),
            ..Default::default()
        });
        if let Some(a) = about {
            self.send(Ev::About(Box::new(a)));
        }
    }

    // ------------------------------------------------------------ beginning and end

    async fn ask_secret(self: &Rc<Self>, user: ChatId) -> Res {
        let open = self.secrets.borrow().iter().find(|s| s.user.0 == user && !matches!(s.stage, Stage::Closed)).map(|s| self.secret_chat(s));
        if let Some(chat) = open {
            self.send(Ev::Show(Box::new(chat)));
            return Ok(());
        }
        let peer = self.peer(user)?;
        let c = self.client()?;
        let (group, random) = self.group().await?;
        let (a, g_a) = group.offer(&random);
        let random_id = i32::from_le_bytes(secret::random());
        let tl::enums::EncryptedChat::Waiting(w) = c.invoke(&tl::functions::messages::RequestEncryption { user_id: peer.into(), random_id, g_a }).await? else {
            return Err(InvocationError::Dropped("this person cannot be asked"));
        };
        let name = self.known.borrow().get(&user).map(|k| k.name.clone()).unwrap_or_else(|| "Secret chat".into());
        let mut s = Secret::new(w.id, w.access_hash, user, name, Stage::Asked(a.to_vec()));
        s.push_service(true, now(), "You asked for a secret chat. It starts once the other person is online.".into());
        let chat = self.secret_chat(&s);
        self.secrets.borrow_mut().push(s);
        self.save();
        self.send(Ev::Show(Box::new(chat)));
        Ok(())
    }

    /// Only when the user says so: a request reaches all their devices, and the first to answer gets the chat.
    async fn accept_secret(self: &Rc<Self>, id: i32) -> Res {
        let Some(Stage::Offered(g_a)) = self.with(id, |s| s.stage.clone()) else { return Ok(()) };
        let c = self.client()?;
        let (group, random) = self.group().await?;
        let (b, g_b) = group.offer(&random);
        let Some(key) = group.finish(&b, &g_a) else {
            return self.close_secret(id, "The other side sent unsafe numbers, so the chat was closed.").await;
        };
        let Some(peer) = self.with(id, |s| peer(s)) else { return Ok(()) };
        let reply = c.invoke(&tl::functions::messages::AcceptEncryption { peer, g_b, key_fingerprint: secret::fingerprint(&key) }).await?;
        if let tl::enums::EncryptedChat::Chat(r) = reply {
            self.with(id, |s| {
                s.hash = r.access_hash;
                s.begin(key, now());
            });
            self.note(id, true, "The secret chat has started. Messages are end-to-end encrypted.".into());
            self.tell_secret(id);
            self.save();
            self.chores(id).await?;
        }
        Ok(())
    }

    async fn close_secret(&self, id: i32, why: &str) -> Res {
        self.with(id, Secret::end);
        self.note(id, true, why.into());
        self.tell_secret(id);
        self.save();
        self.client()?.invoke(&tl::functions::messages::DiscardEncryption { delete_history: false, chat_id: id }).await?;
        Ok(())
    }

    /// Before logging out: nobody could read them any more.
    pub async fn end_secrets(&self) {
        let open: Vec<i32> = self.secrets.borrow().iter().filter(|s| s.stage != Stage::Closed).map(|s| s.id).collect();
        let Ok(c) = self.client() else { return };
        for chat_id in open {
            let _ = c.invoke(&tl::functions::messages::DiscardEncryption { delete_history: false, chat_id }).await;
        }
    }

    pub async fn secret_changed(self: &Rc<Self>, chat: tl::enums::EncryptedChat) {
        use tl::enums::EncryptedChat as E;
        match chat {
            E::Requested(r) => {
                if self.with(r.id, |_| ()).is_some() {
                    return;
                }
                let name = self.known.borrow().get(&r.admin_id).map(|k| k.name.clone()).unwrap_or_else(|| "Somebody".into());
                let text = format!("{name} wants to start a secret chat on this PC. Only the first device that accepts gets it.");
                self.secrets.borrow_mut().push(Secret::new(r.id, r.access_hash, r.admin_id, name, Stage::Offered(r.g_a)));
                self.note(r.id, false, text);
            }
            E::Chat(r) => {
                let stage = self.with(r.id, |s| s.stage.clone());
                match stage {
                    Some(Stage::Asked(a)) => {
                        let Ok((group, _)) = stubborn(async || self.group().await).await else { return };
                        let key = a.first_chunk().and_then(|a| group.finish(a, &r.g_a_or_b)).filter(|k| secret::fingerprint(k) == r.key_fingerprint);
                        let Some(key) = key else {
                            let _ = self.close_secret(r.id, "The keys did not match, so the chat was closed.").await;
                            return;
                        };
                        self.with(r.id, |s| {
                            s.hash = r.access_hash;
                            s.begin(key, now());
                        });
                        self.note(r.id, false, "The secret chat has started. Messages are end-to-end encrypted.".into());
                        self.tell_secret(r.id);
                        let net = self.clone();
                        self.guard(async move { net.chores(r.id).await });
                    }
                    // Accepted on another device.
                    Some(Stage::Offered(_)) => {
                        self.secrets.borrow_mut().retain(|s| s.id != r.id);
                        self.send(Ev::ChatGone(secret_id(r.id)));
                    }
                    _ => return,
                }
            }
            E::Discarded(d) => match self.with(d.id, |s| s.stage.clone()) {
                Some(Stage::Offered(_)) => {
                    self.secrets.borrow_mut().retain(|s| s.id != d.id);
                    self.send(Ev::ChatGone(secret_id(d.id)));
                }
                Some(Stage::Open | Stage::Asked(_)) => {
                    self.with(d.id, |s| {
                        s.end();
                        if d.history_deleted {
                            s.items.clear();
                        }
                    });
                    if d.history_deleted {
                        self.send(Ev::Cleared(secret_id(d.id)));
                    }
                    self.note(d.id, false, "The other side closed this secret chat.".into());
                    self.tell_secret(d.id);
                }
                _ => return,
            },
            _ => return,
        }
        self.save();
    }

    // ------------------------------------------------------------ sending

    /// `line` must be held: the packet was numbered already.
    async fn deliver(&self, id: i32, random_id: i64, data: Vec<u8>, way: Way) -> Res<tl::enums::messages::SentEncryptedMessage> {
        use tl::functions::messages as f;
        let c = self.client()?;
        let peer = self.with(id, |s| peer(s)).ok_or(InvocationError::Dropped("the secret chat is gone"))?;
        let mut wait = 1;
        loop {
            // The number keeps a second try from becoming a second message.
            let (peer, data) = (peer.clone(), data.clone());
            let sent = match &way {
                Way::Message => c.invoke(&f::SendEncrypted { silent: false, peer, random_id, data }).await,
                Way::Service => c.invoke(&f::SendEncryptedService { peer, random_id, data }).await,
                Way::File(file) => c.invoke(&f::SendEncryptedFile { silent: false, peer, random_id, data, file: file.clone() }).await,
            };
            match sent {
                Err(e) if !matches!(e, InvocationError::Rpc(_)) && wait < 30 => {
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    wait *= 3;
                }
                Err(InvocationError::Rpc(r)) if matches!(&r.name[..], "ENCRYPTION_DECLINED" | "ENCRYPTION_ID_INVALID" | "CHAT_ID_INVALID") => {
                    self.with(id, Secret::end);
                    self.note(id, false, "The other side closed this secret chat.".into());
                    self.tell_secret(id);
                    self.save();
                    return Err(InvocationError::Rpc(r));
                }
                result => return result,
            }
        }
    }

    async fn whisper(&self, id: i32, action: Action) -> Res {
        let _line = self.line.lock().await;
        let Some(data) = self
            .with(id, |s| {
                let data = s.act(&action, now());
                if matches!(action, Action::UseKey(..)) {
                    s.switch(now());
                }
                data
            })
            .flatten()
        else {
            return Ok(());
        };
        // Numbers must never be used twice, not even after a crash.
        self.save();
        self.deliver(id, secret::random_id(), data, Way::Service).await.map(drop)
    }

    /// Tell our version, renew an old key.
    async fn chores(&self, id: i32) -> Res {
        let fresh = if self.with(id, |s| s.wants_key(now())) == Some(true) { self.group().await.ok() } else { None };
        let (group, random) = fresh.unzip();
        let todo = self.with(id, |s| s.chores(group.as_deref(), &random.unwrap_or_default(), now())).unwrap_or_default();
        for action in todo {
            self.whisper(id, action).await?;
        }
        Ok(())
    }

    /// `file`: name, whether it is a photo, content, and for voice messages the length and the bars.
    pub async fn send_secret(&self, chat: ChatId, text: &str, reply: Option<i32>, file: Option<Outgoing>) -> Res<Msg> {
        let id = number(chat);
        let c = self.client()?;
        self.chores(id).await?;
        let mut way = Way::Message;
        let mut described = None;
        if let Some((name, photo, mut data, voice)) = file {
            let (key, iv) = (secret::random::<32>(), secret::random::<32>());
            let size = data.len() as i64;
            let mime = if voice.is_some() { "audio/ogg" } else { mime(&name) };
            let seen = if photo { image::decode(&data, 8192).map(|p| (p.w as i32, p.h as i32)) } else { None };
            let (w, h) = seen.unwrap_or((0, 0));
            secret::seal_file(&mut data, &key, &iv);
            let up = c.upload_stream(&mut &data[..], data.len(), "file".into()).await?;
            let print = secret::file_print(&key, &iv);
            way = Way::File(match up.raw {
                tl::enums::InputFile::File(f) => {
                    tl::types::InputEncryptedFileUploaded { id: f.id, parts: f.parts, md5_checksum: f.md5_checksum, key_fingerprint: print }.into()
                }
                tl::enums::InputFile::Big(f) => tl::types::InputEncryptedFileBigUploaded { id: f.id, parts: f.parts, key_fingerprint: print }.into(),
                _ => return Err(InvocationError::Dropped("the upload failed")),
            });
            let photo = photo && seen.is_some();
            let sealed_size = data.len() as i64;
            let mut f = secret::File { key, iv, print, size, sealed_size, w, h, mime: mime.into(), name, photo, voice: voice.is_some(), ..Default::default() };
            (f.secs, f.wave) = voice.unwrap_or_default();
            described = Some(f);
        }
        let _line = self.line.lock().await;
        let random = secret::random_id();
        let written = self.with(id, |s| {
            let reply = reply.and_then(|r| s.item(r)).map(|i| i.note.random);
            s.write(Note { random, ttl: s.ttl, text: text.into(), entities: vec![], reply, file: described }, now())
        });
        let (item, data) = written.flatten().ok_or(InvocationError::Dropped("the secret chat is not open"))?;
        self.save();
        let sent = self.deliver(id, random, data, way).await?;
        let msg = self.with(id, |s| {
            let at = s.items.iter().position(|i| i.id == item)?;
            let i = &mut s.items[at];
            use tl::enums::{EncryptedFile as F, messages::SentEncryptedMessage as M};
            match sent {
                M::Message(m) => i.date = m.date as i64,
                M::SentEncryptedFile(m) => {
                    i.date = m.date as i64;
                    if let (F::File(new), Some(f)) = (m.file, &mut i.note.file) {
                        (f.id, f.hash, f.dc, f.sealed_size) = (new.id, new.access_hash, new.dc_id, new.size);
                    }
                }
            }
            Some(secret_message(&s.items[at], &s.items))
        });
        self.save();
        msg.flatten().ok_or(InvocationError::Dropped("the message is gone"))
    }

    // ------------------------------------------------------------ receiving

    pub async fn secret_arrived(self: &Rc<Self>, list: Vec<tl::enums::EncryptedMessage>, qts: Option<i32>) {
        use tl::enums::{EncryptedFile as F, EncryptedMessage as M};
        let ours = |m: &M| {
            let (M::Message(tl::types::EncryptedMessage { chat_id, .. }) | M::Service(tl::types::EncryptedMessageService { chat_id, .. })) = m;
            self.with(*chat_id, |_| ()).is_some()
        };
        // Needed in case one of them asks for a new key.
        let group = if list.iter().any(ours) { self.group().await.ok().map(|g| g.0) } else { None };
        for m in list {
            let (id, date, data, file) = match m {
                M::Message(m) => {
                    let file = match m.file {
                        F::File(f) => Some((f.id, f.access_hash, f.dc_id, f.size, f.key_fingerprint)),
                        F::Empty => None,
                    };
                    (m.chat_id, m.date, m.bytes, file)
                }
                M::Service(m) => (m.chat_id, m.date, m.bytes, None),
            };
            match self.with(id, |s| s.receive(Packet { date: date as i64, data, file }, group.as_deref(), now())) {
                Some(Ok(effects)) => effects.into_iter().for_each(|e| self.effect(id, e)),
                Some(Err(_)) => {
                    let _ = self.close_secret(id, "Something did not follow the rules of secret chats, so this one was closed.").await;
                }
                None => {}
            }
        }
        if let Some(qts) = qts {
            self.queue.set((qts.max(self.queue.get().0), now() as i32));
        }
        // First keep it, then let the server forget it.
        self.save();
        self.arm_expiry();
        if let (Some(max_qts), Ok(c)) = (qts, self.client()) {
            let _ = c.invoke(&tl::functions::messages::ReceivedQueue { max_qts }).await;
        }
    }

    fn effect(self: &Rc<Self>, id: i32, e: Effect) {
        let chat = secret_id(id);
        let net = self.clone();
        match e {
            Effect::New(item) => self.tell_item(id, item),
            Effect::Deleted(ids) => self.send(Ev::Deleted { chat: Some(chat), ids }),
            Effect::Flushed => self.send(Ev::Cleared(chat)),
            Effect::Read => self.tell_secret(id),
            Effect::Typing => self.send(Ev::Typing(chat)),
            Effect::Send(action) => _ = self.guard(async move { net.whisper(id, action).await }),
            Effect::Again(data) => {
                self.guard(async move {
                    let _line = net.line.lock().await;
                    net.deliver(id, secret::random_id(), data, Way::Service).await.map(drop)
                });
            }
        }
    }

    pub fn secret_seen(self: &Rc<Self>, id: i32, date: i64) {
        self.with(id, |s| s.seen_until(date));
        self.save();
        let max = self.with(id, |s| s.items.iter().filter(|i| i.out && i.read).map(|i| i.id).max()).flatten();
        if let Some(max) = max {
            self.send(Ev::ReadOut { chat: secret_id(id), max });
        }
    }

    /// Messages with a timer disappear on time, whether or not anything else happens.
    pub fn arm_expiry(self: &Rc<Self>) {
        let mut next = None;
        let mut gone = Vec::new();
        for s in self.secrets.borrow_mut().iter_mut() {
            let (ids, then) = s.expire(now());
            if !ids.is_empty() {
                gone.push((s.id, ids));
            }
            next = [next, then].into_iter().flatten().min();
        }
        if !gone.is_empty() {
            self.save_clean();
        }
        for (id, ids) in gone {
            self.send(Ev::Deleted { chat: Some(secret_id(id)), ids });
            self.tell_secret(id);
        }
        let net = self.clone();
        let task = next.map(|then| {
            tokio::task::spawn_local(async move {
                tokio::time::sleep(Duration::from_secs((then - now()).max(1) as u64)).await;
                net.arm_expiry();
            })
            .abort_handle()
        });
        if let Some(old) = std::mem::replace(&mut *self.expiry.borrow_mut(), task) {
            old.abort();
        }
    }

    /// Ask for what arrived while this PC was off. Nobody else can fetch it.
    pub async fn catch_up_secrets(self: &Rc<Self>) -> Res {
        use tl::enums::{Update as U, updates::Difference as D};
        let c = self.client()?;
        let tl::enums::updates::State::State(state) = c.invoke(&tl::functions::updates::GetState {}).await?;
        if self.queue.get() == (0, 0) {
            self.queue.set((state.qts, state.date));
            self.save();
            return Ok(());
        }
        // Ordinary messages are loaded with the chats: the current `pts` leaves them out.
        for _ in 0..50 {
            let (qts, date) = self.queue.get();
            let ask = tl::functions::updates::GetDifference { pts: state.pts, pts_limit: None, pts_total_limit: None, date, qts, qts_limit: None };
            let (messages, others, tl::enums::updates::State::State(new), more) = match c.invoke(&ask).await? {
                D::Difference(d) => (d.new_encrypted_messages, d.other_updates, d.state, false),
                D::Slice(d) => (d.new_encrypted_messages, d.other_updates, d.intermediate_state, true),
                _ => break,
            };
            let (started, rest): (Vec<_>, Vec<_>) =
                others.into_iter().partition(|u| matches!(u, U::Encryption(e) if !matches!(e.chat, tl::enums::EncryptedChat::Discarded(_))));
            for u in started {
                if let U::Encryption(e) = u {
                    self.secret_changed(e.chat).await;
                }
            }
            self.secret_arrived(messages, Some(new.qts)).await;
            for u in rest {
                match u {
                    U::Encryption(e) => self.secret_changed(e.chat).await,
                    U::EncryptedMessagesRead(r) => self.secret_seen(r.chat_id, r.max_date as i64),
                    _ => {}
                }
            }
            self.queue.set((new.qts, new.date));
            if !more {
                break;
            }
        }
        self.save();
        Ok(())
    }
}

fn peer(s: &Secret) -> tl::enums::InputEncryptedChat {
    tl::types::InputEncryptedChat { chat_id: s.id, access_hash: s.hash }.into()
}

fn mime(name: &str) -> &'static str {
    match &name.rsplit('.').next().unwrap_or_default().to_lowercase()[..] {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}
