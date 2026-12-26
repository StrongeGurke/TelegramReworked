//! Secret chats: end-to-end encryption as described at core.telegram.org/api/end-to-end.
//! This file never touches the network. It turns messages into sealed packets and back,
//! keeps count of them, and replaces the key regularly so that old messages stay safe
//! even if a key leaks later.

use std::collections::BTreeMap;

use grammers_crypto::aes::{ige_decrypt, ige_encrypt};
use grammers_tl_types::{Cursor, Deserializable, Serializable};
use num_bigint::BigUint;
use sha1::Digest;

use crate::model::{Entity, MediaKind, Style};

/// The newest version of the format this app understands, and the oldest it still talks to.
pub const LAYER: i32 = 144;
const OLDEST: i32 = 73;
/// A new key after this many messages or seconds.
const KEY_USES: u32 = 100;
const KEY_AGE: i64 = 7 * 24 * 3600;
/// Sent packets kept in case the other side missed some.
const RESEND: usize = 100;
/// Messages kept per chat.
const KEEP: usize = 1000;

pub type Key = [u8; 256];
type Read<T> = Result<T, grammers_tl_types::deserialize::Error>;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("Windows random numbers");
    b
}

pub fn random_id() -> i64 {
    i64::from_le_bytes(random())
}

// ---------------------------------------------------------------- key exchange

/// The numbers Telegram proposes for the exchange, already checked.
#[derive(Clone, Debug)]
pub struct Group {
    g: BigUint,
    p: BigUint,
}

impl Group {
    /// Slow: proves that `p` is a safe prime, so that the server cannot weaken the key.
    pub fn new(g: i32, p: &[u8]) -> Option<Self> {
        let p = BigUint::from_bytes_be(p);
        matches!(grammers_crypto::check_dh_prime(&p, g), Ok(true)).then(|| Self { g: BigUint::from(g as u32), p })
    }

    /// Our half: what to keep and what to send. The server's random bytes are mixed in, never trusted alone.
    pub fn offer(&self, theirs: &[u8]) -> (Key, Vec<u8>) {
        loop {
            let mut a: Key = random();
            a.iter_mut().zip(theirs).for_each(|(a, b)| *a ^= b);
            let out = self.g.modpow(&BigUint::from_bytes_be(&a), &self.p);
            if self.fits(&out) {
                return (a, pad(&out).to_vec());
            }
        }
    }

    pub fn finish(&self, a: &Key, theirs: &[u8]) -> Option<Key> {
        let theirs = BigUint::from_bytes_be(theirs);
        self.fits(&theirs).then(|| pad(&theirs.modpow(&BigUint::from_bytes_be(a), &self.p)))
    }

    /// Numbers near the edges would make the key easy to guess.
    fn fits(&self, n: &BigUint) -> bool {
        let edge = BigUint::from(1u32) << (2048 - 64);
        *n >= edge && *n <= &self.p - &edge
    }
}

fn pad(n: &BigUint) -> Key {
    let b = n.to_bytes_be();
    let mut out = [0; 256];
    out[256 - b.len()..].copy_from_slice(&b);
    out
}

pub fn fingerprint(key: &Key) -> i64 {
    i64::from_le_bytes(sha1::Sha1::digest(key)[12..20].try_into().unwrap())
}

/// What both people compare to be sure that nobody sits between them.
pub fn picture(key: &Key) -> [u8; 36] {
    let mut out = [0; 36];
    out[..16].copy_from_slice(&sha1::Sha1::digest(key)[..16]);
    out[16..].copy_from_slice(&sha2::Sha256::digest(key)[..20]);
    out
}

fn sha256(a: &[u8], b: &[u8]) -> [u8; 32] {
    sha2::Sha256::new().chain_update(a).chain_update(b).finalize().into()
}

fn aes_key(key: &Key, msg_key: &[u8; 16], x: usize) -> ([u8; 32], [u8; 32]) {
    let a = sha256(msg_key, &key[x..x + 36]);
    let b = sha256(&key[40 + x..76 + x], msg_key);
    let mix = |a: &[u8; 32], b: &[u8; 32]| {
        let mut out = *a;
        out[8..24].copy_from_slice(&b[8..24]);
        out
    };
    (mix(&a, &b), mix(&b, &a))
}

/// `first`: written by the one who started the chat.
fn seal(key: &Key, first: bool, body: &[u8]) -> Vec<u8> {
    let x = if first { 0 } else { 8 };
    let mut plain = (body.len() as u32).to_le_bytes().to_vec();
    plain.extend(body);
    // 12 to 1024 random bytes hide the exact length.
    let extra = 12 + random::<1>()[0] as usize % 128;
    let fill = extra + (16 - (plain.len() + extra) % 16) % 16;
    plain.extend(&random::<160>()[..fill]);
    let msg_key: [u8; 16] = sha256(&key[88 + x..120 + x], &plain)[8..24].try_into().unwrap();
    let (k, iv) = aes_key(key, &msg_key, x);
    ige_encrypt(&mut plain, &k, &iv);
    [&fingerprint(key).to_le_bytes()[..], &msg_key, &plain].concat()
}

fn open(key: &Key, first: bool, packet: &[u8]) -> Option<Vec<u8>> {
    let x = if first { 0 } else { 8 };
    let (head, sealed) = packet.split_at_checked(24)?;
    if head[..8] != fingerprint(key).to_le_bytes() || sealed.len() < 32 || !sealed.len().is_multiple_of(16) {
        return None;
    }
    let msg_key: [u8; 16] = head[8..].try_into().ok()?;
    let (k, iv) = aes_key(key, &msg_key, x);
    let mut plain = sealed.to_vec();
    ige_decrypt(&mut plain, &k, &iv);
    // Nothing inside may be looked at before this holds.
    if sha256(&key[88 + x..120 + x], &plain)[8..24] != msg_key {
        return None;
    }
    let len = u32::from_le_bytes(plain[..4].try_into().ok()?) as usize;
    let rest = (plain.len() - 4).checked_sub(len)?;
    (len.is_multiple_of(4) && (12..=1024).contains(&rest)).then(|| plain[4..4 + len].to_vec())
}

/// Files travel separately, each with a key of its own.
pub fn seal_file(data: &mut Vec<u8>, key: &[u8; 32], iv: &[u8; 32]) {
    let fill = (16 - data.len() % 16) % 16;
    data.extend(&random::<16>()[..fill]);
    ige_encrypt(data, key, iv);
}

pub fn open_file(data: &mut Vec<u8>, f: &File) -> Option<()> {
    if f.print != file_print(&f.key, &f.iv) || !data.len().is_multiple_of(16) || (data.len() as i64) < f.size {
        return None;
    }
    ige_decrypt(data, &f.key, &f.iv);
    data.truncate(f.size as usize);
    Some(())
}

pub fn file_print(key: &[u8; 32], iv: &[u8; 32]) -> i32 {
    let d = md5::compute([&key[..], iv].concat());
    let part = |i: usize| i32::from_le_bytes(d[i..i + 4].try_into().unwrap());
    part(0) ^ part(4)
}

// ---------------------------------------------------------------- messages

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Ttl(i32),
    Read(Vec<i64>),
    Delete(Vec<i64>),
    Screenshot,
    Flush,
    Resend(i32, i32),
    Layer(i32),
    Typing,
    AskKey(i64, Vec<u8>),
    TakeKey(i64, Vec<u8>, i64),
    DropKey(i64),
    UseKey(i64, i64),
    Noop,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    // Where the server keeps it.
    pub id: i64,
    pub hash: i64,
    pub dc: i32,
    pub sealed_size: i64,
    pub print: i32,
    // What only the two people know.
    pub key: [u8; 32],
    pub iv: [u8; 32],
    pub size: i64,
    pub w: i32,
    pub h: i32,
    pub secs: i32,
    pub mime: String,
    pub name: String,
    pub thumb: Vec<u8>,
    /// Photo, GIF, sticker, voice message: anything `kind` cannot tell from the type.
    pub photo: bool,
    pub looped: bool,
    pub voice: bool,
    /// Bars of a voice message.
    pub wave: Vec<u8>,
}

impl File {
    pub fn kind(&self) -> MediaKind {
        match &self.mime[..] {
            _ if self.photo => MediaKind::Photo,
            "image/webp" if self.w <= 512 && self.h <= 512 => MediaKind::Sticker,
            m if m.starts_with("video/") => MediaKind::Video,
            _ => MediaKind::File,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Note {
    pub random: i64,
    pub ttl: i32,
    pub text: String,
    pub entities: Vec<Entity>,
    pub reply: Option<i64>,
    pub file: Option<File>,
}

/// A message as it is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: i32,
    pub out: bool,
    pub service: bool,
    pub date: i64,
    pub read: bool,
    /// When it disappears. 0: the countdown has not started.
    pub gone: i64,
    pub note: Note,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    /// We asked; the other device has to answer.
    Asked(Vec<u8>),
    /// They asked and wait for us.
    Offered(Vec<u8>),
    Open,
    #[default]
    Closed,
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Rekey {
    #[default]
    No,
    Asked(i64, Vec<u8>),
    Taken(i64, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Secret {
    pub id: i32,
    pub hash: i64,
    /// The other person.
    pub user: (i64, i64),
    pub name: String,
    /// We started it.
    pub first: bool,
    pub stage: Stage,
    key: Vec<u8>,
    old_key: Vec<u8>,
    rekey: Rekey,
    key_uses: u32,
    key_born: i64,
    pub their_layer: i32,
    told_layer: i32,
    /// Messages received and sent, and how many of ours they have seen.
    got: i32,
    sent: i32,
    acked: i32,
    /// Seconds until read messages disappear, 0 for never.
    pub ttl: i32,
    next: i32,
    pub items: Vec<Item>,
    outbox: Vec<(i32, Vec<u8>)>,
    /// Arrived too early: something before them is missing.
    early: BTreeMap<i32, Packet>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub date: i64,
    pub data: Vec<u8>,
    pub file: Option<(i64, i64, i32, i64, i32)>,
}

/// What an incoming packet means for the rest of the app.
#[derive(Debug, PartialEq)]
pub enum Effect {
    New(i32),
    Deleted(Vec<i32>),
    Flushed,
    Read,
    Typing,
    /// Answer with this.
    Send(Action),
    /// Send this sealed packet once more.
    Again(Vec<u8>),
}

impl Secret {
    pub fn new(id: i32, hash: i64, user: i64, name: String, stage: Stage) -> Self {
        let first = matches!(stage, Stage::Asked(_));
        Self { id, hash, user: (user, 0), name, first, stage, ..Default::default() }
    }
}

impl Default for Secret {
    fn default() -> Self {
        Self {
            id: 0,
            hash: 0,
            user: (0, 0),
            name: String::new(),
            first: false,
            stage: Stage::Closed,
            key: Vec::new(),
            old_key: Vec::new(),
            rekey: Rekey::No,
            key_uses: 0,
            key_born: 0,
            their_layer: OLDEST,
            told_layer: 0,
            got: 0,
            sent: 0,
            acked: 0,
            ttl: 0,
            next: 1,
            items: Vec::new(),
            outbox: Vec::new(),
            early: BTreeMap::new(),
        }
    }
}

impl Secret {
    pub fn key(&self) -> Option<&Key> {
        self.key.first_chunk().filter(|_| self.key.len() == 256)
    }

    /// Both halves are known: the chat can begin.
    pub fn begin(&mut self, key: Key, now: i64) {
        (self.key, self.key_born, self.stage) = (key.to_vec(), now, Stage::Open);
    }

    /// Forget everything that could open its messages.
    pub fn end(&mut self) {
        let last = Self {
            id: self.id,
            user: self.user,
            name: std::mem::take(&mut self.name),
            next: self.next,
            items: std::mem::take(&mut self.items),
            ..Default::default()
        };
        for k in [&mut self.key, &mut self.old_key] {
            k.fill(0);
        }
        *self = last;
    }

    // ------------------------------------------------------------ sending

    pub fn write(&mut self, note: Note, now: i64) -> Option<(i32, Vec<u8>)> {
        let packet = self.pack(&note_bytes(&note))?;
        let id = self.push(Item { out: true, date: now, note, ..Default::default() });
        Some((id, packet))
    }

    pub fn act(&mut self, action: &Action, now: i64) -> Option<Vec<u8>> {
        let id = random_id();
        if let Action::Ttl(t) = action {
            self.ttl = *t;
            self.push_service(true, now, ttl_text(true, *t));
        }
        self.pack(&action_bytes(id, action))
    }

    /// Due before the next message: tell our version, or start replacing the key.
    pub fn chores(&mut self, group: Option<&Group>, theirs: &[u8], now: i64) -> Vec<Action> {
        let mut out = Vec::new();
        if self.stage != Stage::Open {
            return out;
        }
        if self.told_layer < LAYER {
            self.told_layer = LAYER;
            out.push(Action::Layer(LAYER));
        }
        let worn = self.key_uses >= KEY_USES || now - self.key_born > KEY_AGE;
        if worn
            && self.rekey == Rekey::No
            && self.old_key.is_empty()
            && self.early.is_empty()
            && let Some(group) = group
        {
            let (a, g_a) = group.offer(theirs);
            let exchange = random_id();
            self.rekey = Rekey::Asked(exchange, a.to_vec());
            out.push(Action::AskKey(exchange, g_a));
        }
        out
    }

    pub fn wants_key(&self, now: i64) -> bool {
        self.stage == Stage::Open && self.rekey == Rekey::No && (self.key_uses >= KEY_USES || now - self.key_born > KEY_AGE)
    }

    fn pack(&mut self, message: &[u8]) -> Option<Vec<u8>> {
        if self.stage != Stage::Open {
            return None;
        }
        let x = !self.first as i32;
        let mut b = 0x1be31789u32.to_le_bytes().to_vec();
        random::<15>().to_vec().put(&mut b);
        LAYER.min(self.their_layer).put(&mut b);
        (self.got * 2 + x).put(&mut b);
        (self.sent * 2 + 1 - x).put(&mut b);
        b.extend(message);
        self.outbox.push((self.sent, b.clone()));
        if self.outbox.len() > RESEND {
            self.outbox.remove(0);
        }
        self.sent += 1;
        self.key_uses += 1;
        Some(seal(self.key()?, self.first, &b))
    }

    // ------------------------------------------------------------ receiving

    /// `Err`: the rules were broken, so the chat must be closed.
    pub fn receive(&mut self, packet: Packet, group: Option<&Group>, now: i64) -> Result<Vec<Effect>, &'static str> {
        let mut out = Vec::new();
        if self.stage != Stage::Open {
            return Ok(out);
        }
        let mut next = Some(packet);
        while let Some(packet) = next.take() {
            // Not for this key, or damaged on the way: nothing can be said about it.
            let Some(body) = self.unseal(&packet.data) else { return Ok(out) };
            let head = Head::read(&body).map_err(|_| "unreadable message")?;
            let x = !self.first as i32;
            if head.seen % 2 != 1 - x || head.number % 2 != x || head.number < 0 || head.seen < 0 {
                return Err("wrong message numbers");
            }
            let (seen, number) = (head.seen / 2, head.number / 2);
            if number < self.got {
                return Ok(out);
            }
            if number > self.got {
                if self.early.len() >= RESEND {
                    return Err("too many missing messages");
                }
                if self.early.is_empty() {
                    let x = !self.first as i32;
                    out.push(Effect::Send(Action::Resend(self.got * 2 + x, (number - 1) * 2 + x)));
                }
                self.early.insert(number, packet);
                return Ok(out);
            }
            if seen > self.sent || seen < self.acked {
                return Err("wrong message numbers");
            }
            self.acked = seen;
            self.got += 1;
            self.key_uses += 1;
            if head.layer > self.their_layer {
                self.their_layer = head.layer;
            }
            self.early.remove(&number);
            self.take(&body[head.at..], &packet, group, now, &mut out)?;
            next = self.early.remove(&self.got);
        }
        Ok(out)
    }

    fn unseal(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        let whole = |k: &[u8]| Key::try_from(k).ok();
        if let Some(b) = whole(&self.key).and_then(|k| open(&k, !self.first, data)) {
            // They use the new key, so the old one has done its duty.
            self.old_key.fill(0);
            self.old_key.clear();
            return Some(b);
        }
        whole(&self.old_key).and_then(|k| open(&k, !self.first, data))
    }

    fn take(&mut self, body: &[u8], packet: &Packet, group: Option<&Group>, now: i64, out: &mut Vec<Effect>) -> Result<(), &'static str> {
        let message = match read_message(body) {
            Ok(m) => m,
            // Something newer than this app. Say so instead of losing it.
            Err(_) => {
                let note = Note { text: "This message type is not supported here yet.".into(), ..Default::default() };
                out.push(Effect::New(self.push(Item { date: packet.date, note, ..Default::default() })));
                return Ok(());
            }
        };
        match message {
            Incoming::Note(mut note) => {
                match (&mut note.file, packet.file) {
                    (Some(f), Some((id, hash, dc, size, print))) => (f.id, f.hash, f.dc, f.sealed_size, f.print) = (id, hash, dc, size, print),
                    (Some(_), None) => note.file = None,
                    _ => {}
                }
                out.push(Effect::New(self.push(Item { date: packet.date, note: *note, ..Default::default() })));
            }
            Incoming::Action(a) => match a {
                Action::Ttl(t) => {
                    self.ttl = t.max(0);
                    let text = ttl_text(false, self.ttl);
                    out.push(Effect::New(self.push_service(false, packet.date, text)));
                }
                Action::Read(ids) => {
                    for i in self.items.iter_mut().filter(|i| i.out && ids.contains(&i.note.random)) {
                        i.read = true;
                        if i.note.ttl > 0 && i.gone == 0 {
                            i.gone = now + i.note.ttl as i64;
                        }
                    }
                    out.push(Effect::Read);
                }
                Action::Delete(ids) => {
                    let (gone, rest) = std::mem::take(&mut self.items).into_iter().partition(|i: &Item| !i.service && ids.contains(&i.note.random));
                    self.items = rest;
                    out.push(Effect::Deleted(gone.iter().map(|i: &Item| i.id).collect()));
                }
                Action::Screenshot => out.push(Effect::New(self.push_service(false, packet.date, "They took a screenshot".into()))),
                Action::Flush => {
                    self.items.clear();
                    out.push(Effect::Flushed);
                }
                Action::Resend(from, to) => {
                    let (from, to) = (from / 2, to / 2);
                    let Some(key) = self.key().copied() else { return Ok(()) };
                    out.extend(self.outbox.iter().filter(|(n, _)| (from..=to).contains(n)).map(|(_, b)| Effect::Again(seal(&key, self.first, b))));
                }
                Action::Layer(l) => {
                    self.their_layer = self.their_layer.max(l);
                    if l < OLDEST {
                        out.push(Effect::New(self.push_service(false, packet.date, "Their app is too old for safe secret chats".into())));
                    }
                }
                Action::Typing => out.push(Effect::Typing),
                Action::AskKey(exchange, g_a) => {
                    if let Rekey::Asked(own, _) = self.rekey {
                        // Both asked at once: the larger number wins.
                        if own > exchange {
                            return Ok(());
                        }
                    }
                    let group = group.ok_or("no numbers for a new key")?;
                    let (b, g_b) = group.offer(&random::<256>());
                    let key = group.finish(&b, &g_a).ok_or("unsafe key")?;
                    self.rekey = Rekey::Taken(exchange, key.to_vec());
                    out.push(Effect::Send(Action::TakeKey(exchange, g_b, fingerprint(&key))));
                }
                Action::TakeKey(exchange, g_b, print) => {
                    let Rekey::Asked(own, a) = std::mem::take(&mut self.rekey) else { return Ok(()) };
                    if own != exchange {
                        self.rekey = Rekey::Asked(own, a);
                        return Ok(());
                    }
                    let a = Key::try_from(&a[..]).map_err(|_| "unsafe key")?;
                    let key = group.and_then(|g| g.finish(&a, &g_b)).ok_or("unsafe key")?;
                    if fingerprint(&key) != print {
                        return Err("the new keys do not match");
                    }
                    // Still sent with the old key. `switch` follows right after it.
                    out.push(Effect::Send(Action::UseKey(exchange, print)));
                    self.rekey = Rekey::Taken(exchange, key.to_vec());
                }
                Action::DropKey(exchange) => {
                    if matches!(&self.rekey, Rekey::Asked(e, _) | Rekey::Taken(e, _) if *e == exchange) {
                        self.rekey = Rekey::No;
                    }
                }
                Action::UseKey(exchange, print) => {
                    if let Rekey::Taken(e, key) = &self.rekey
                        && *e == exchange
                    {
                        if Key::try_from(&key[..]).is_ok_and(|k| fingerprint(&k) != print) {
                            return Err("the new keys do not match");
                        }
                        self.switch(now);
                        out.push(Effect::Send(Action::Noop));
                    }
                }
                Action::Noop => {}
            },
        }
        Ok(())
    }

    /// Everything from now on uses the new key.
    pub fn switch(&mut self, now: i64) {
        if let Rekey::Taken(_, key) = std::mem::take(&mut self.rekey) {
            self.old_key = std::mem::replace(&mut self.key, key);
            (self.key_uses, self.key_born) = (0, now);
        }
    }

    // ------------------------------------------------------------ messages

    fn push(&mut self, mut item: Item) -> i32 {
        item.id = self.next;
        self.next += 1;
        self.items.push(item);
        if self.items.len() > KEEP {
            self.items.remove(0);
        }
        self.next - 1
    }

    pub fn push_service(&mut self, out: bool, date: i64, text: String) -> i32 {
        self.push(Item { out, service: true, read: true, date, note: Note { text, ..Default::default() }, ..Default::default() })
    }

    pub fn item(&self, id: i32) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    /// The other side sees them as read; timers start. Returns the ids to report.
    pub fn read(&mut self, now: i64) -> Vec<i64> {
        let mut ids = Vec::new();
        for i in self.items.iter_mut().filter(|i| !i.out && !i.read) {
            i.read = true;
            if i.note.ttl > 0 {
                i.gone = now + i.note.ttl as i64;
                ids.push(i.note.random);
            }
        }
        ids
    }

    pub fn unread(&self) -> i32 {
        self.items.iter().filter(|i| !i.out && !i.read).count() as i32
    }

    /// Everything sent before `date` was read.
    pub fn seen_until(&mut self, date: i64) {
        self.items.iter_mut().filter(|i| i.out && i.date <= date).for_each(|i| i.read = true);
    }

    /// Remove what has run out. Returns their ids and when to look again.
    pub fn expire(&mut self, now: i64) -> (Vec<i32>, Option<i64>) {
        let over = |i: &Item| i.gone > 0 && i.gone <= now;
        let ids = self.items.iter().filter(|i| over(i)).map(|i| i.id).collect();
        self.items.retain(|i| !over(i));
        (ids, self.items.iter().map(|i| i.gone).filter(|g| *g > 0).min())
    }

    pub fn remove(&mut self, id: i32) -> Option<i64> {
        let at = self.items.iter().position(|i| i.id == id)?;
        let i = self.items.remove(at);
        (!i.service).then_some(i.note.random)
    }

    // ------------------------------------------------------------ storage

    /// For the vault. `whole`: with the messages.
    pub fn save(&self, whole: bool) -> Vec<u8> {
        let mut b = Vec::new();
        (2i32, self.id, self.hash).put_all(&mut b);
        (self.user.0, self.user.1, self.first).put_all(&mut b);
        self.name.put(&mut b);
        let (stage, extra) = match &self.stage {
            Stage::Asked(a) => (0, a),
            Stage::Offered(a) => (1, a),
            Stage::Open => (2, &Vec::new()),
            Stage::Closed => (3, &Vec::new()),
        };
        let (rekey, exchange, half) = match &self.rekey {
            Rekey::No => (0, 0, &Vec::new()),
            Rekey::Asked(e, a) => (1, *e, a),
            Rekey::Taken(e, k) => (2, *e, k),
        };
        stage.put(&mut b);
        rekey.put(&mut b);
        exchange.put(&mut b);
        for v in [extra, half, &self.key, &self.old_key] {
            v.put(&mut b);
        }
        (self.key_uses as i32, self.their_layer, self.key_born).put_all(&mut b);
        for n in [self.told_layer, self.got, self.sent, self.acked, self.ttl, self.next] {
            n.put(&mut b);
        }
        (self.outbox.len() as i32).put(&mut b);
        for (n, body) in &self.outbox {
            n.put(&mut b);
            body.put(&mut b);
        }
        let items = if whole { &self.items[..] } else { &[] };
        (items.len() as i32).put(&mut b);
        for i in items {
            (i.id, i.out as i32 | (i.service as i32) << 1 | (i.read as i32) << 2, i.date).put_all(&mut b);
            i.gone.put(&mut b);
            let n = &i.note;
            (n.ttl, n.entities.len() as i32, n.random).put_all(&mut b);
            n.reply.unwrap_or(0).put(&mut b);
            n.text.put(&mut b);
            for e in &n.entities {
                let (kind, url) = style_number(&e.style);
                (e.start as i32, e.len as i32, kind as i64).put_all(&mut b);
                url.put(&mut b);
            }
            n.file.is_some().put(&mut b);
            if let Some(f) = &n.file {
                (f.dc, f.print, f.id).put_all(&mut b);
                (f.w, f.h, f.hash).put_all(&mut b);
                let flags = f.photo as i32 | (f.looped as i32) << 1 | (f.voice as i32) << 2 | (!f.wave.is_empty() as i32) << 3;
                (f.secs, flags, f.sealed_size).put_all(&mut b);
                f.size.put(&mut b);
                f.key.put(&mut b);
                f.iv.put(&mut b);
                f.mime.put(&mut b);
                f.name.put(&mut b);
                f.thumb.put(&mut b);
                if !f.wave.is_empty() {
                    f.wave.put(&mut b);
                }
            }
        }
        b
    }

    pub fn load(b: &[u8]) -> Option<Self> {
        Self::read_saved(&mut Cursor::from_slice(b)).ok().flatten()
    }

    fn read_saved(c: &mut Cursor) -> Read<Option<Self>> {
        if i32::deserialize(c)? != 2 {
            return Ok(None);
        }
        let mut s = Self { id: get(c)?, hash: get(c)?, user: (get(c)?, get(c)?), first: get(c)?, name: get(c)?, ..Default::default() };
        let (stage, rekey, exchange): (i32, i32, i64) = (get(c)?, get(c)?, get(c)?);
        let (extra, half): (Vec<u8>, Vec<u8>) = (get(c)?, get(c)?);
        (s.key, s.old_key) = (get(c)?, get(c)?);
        s.stage = match stage {
            0 => Stage::Asked(extra),
            1 => Stage::Offered(extra),
            2 => Stage::Open,
            _ => Stage::Closed,
        };
        s.rekey = match rekey {
            1 => Rekey::Asked(exchange, half),
            2 => Rekey::Taken(exchange, half),
            _ => Rekey::No,
        };
        s.key_uses = get::<i32>(c)? as u32;
        (s.their_layer, s.key_born, s.told_layer, s.got, s.sent) = (get(c)?, get(c)?, get(c)?, get(c)?, get(c)?);
        (s.acked, s.ttl, s.next) = (get(c)?, get(c)?, get(c)?);
        for _ in 0..get::<i32>(c)? {
            s.outbox.push((get(c)?, get(c)?));
        }
        for _ in 0..get::<i32>(c)? {
            let id = get(c)?;
            let flags: i32 = get(c)?;
            let mut i = Item { id, out: flags & 1 != 0, service: flags & 2 != 0, read: flags & 4 != 0, date: get(c)?, gone: get(c)?, ..Default::default() };
            i.note.ttl = get(c)?;
            let entities: i32 = get(c)?;
            i.note.random = get(c)?;
            i.note.reply = Some(get(c)?).filter(|r| *r != 0);
            i.note.text = get(c)?;
            for _ in 0..entities {
                let (start, len, kind, url): (i32, i32, i64, String) = (get(c)?, get(c)?, get(c)?, get(c)?);
                i.note.entities.push(Entity { start: start as u32, len: len as u32, style: number_style(kind as i32, url) });
            }
            if get(c)? {
                let mut f = File { dc: get(c)?, print: get(c)?, id: get(c)?, w: get(c)?, h: get(c)?, hash: get(c)?, secs: get(c)?, ..Default::default() };
                let flags: i32 = get(c)?;
                (f.photo, f.looped, f.voice) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
                (f.sealed_size, f.size, f.key, f.iv) = (get(c)?, get(c)?, get(c)?, get(c)?);
                (f.mime, f.name, f.thumb) = (get(c)?, get(c)?, get(c)?);
                if flags & 8 != 0 {
                    f.wave = get(c)?;
                }
                i.note.file = Some(f);
            }
            s.items.push(i);
        }
        Ok(Some(s))
    }
}

trait Put {
    fn put(&self, b: &mut Vec<u8>);
}

impl<T: Serializable> Put for T {
    fn put(&self, b: &mut Vec<u8>) {
        self.serialize(&mut |d: &[u8]| b.extend(d));
    }
}

trait PutAll {
    fn put_all(&self, b: &mut Vec<u8>);
}

impl<A: Serializable, B: Serializable, C: Serializable> PutAll for (A, B, C) {
    fn put_all(&self, b: &mut Vec<u8>) {
        self.0.put(b);
        self.1.put(b);
        self.2.put(b);
    }
}

fn get<T: Deserializable>(c: &mut Cursor) -> Read<T> {
    T::deserialize(c)
}

pub fn ttl_text(own: bool, secs: i32) -> String {
    let who = if own { "You" } else { "They" };
    if secs == 0 { format!("{who} turned off the self-destruct timer") } else { format!("{who} set messages to disappear {} after reading", span(secs)) }
}

pub fn span(secs: i32) -> String {
    let (n, unit) = match secs {
        0..60 => (secs, "second"),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        86_400..604_800 => (secs / 86_400, "day"),
        _ => (secs / 604_800, "week"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

// ---------------------------------------------------------------- the format both sides speak

struct Head {
    layer: i32,
    seen: i32,
    number: i32,
    at: usize,
}

impl Head {
    fn read(b: &[u8]) -> Read<Self> {
        let mut c = Cursor::from_slice(b);
        expect(&mut c, 0x1be31789)?;
        let padding: Vec<u8> = get(&mut c)?;
        if padding.len() < 15 {
            return Err(bad(0));
        }
        Ok(Self { layer: get(&mut c)?, seen: get(&mut c)?, number: get(&mut c)?, at: c.pos() })
    }
}

fn bad(id: u32) -> grammers_tl_types::deserialize::Error {
    grammers_tl_types::deserialize::Error::UnexpectedConstructor { id }
}

fn expect(c: &mut Cursor, id: u32) -> Read<()> {
    let got: u32 = get(c)?;
    if got == id { Ok(()) } else { Err(bad(got)) }
}

enum Incoming {
    Note(Box<Note>),
    Action(Action),
}

fn mark(b: &mut Vec<u8>, id: u32) {
    id.put(b);
}

fn note_bytes(n: &Note) -> Vec<u8> {
    let mut b = Vec::new();
    mark(&mut b, 0x91cc4674);
    let flags = (n.reply.is_some() as u32) << 3 | (!n.entities.is_empty() as u32) << 7 | (n.file.is_some() as u32) << 9;
    mark(&mut b, flags);
    (n.random, n.ttl, n.text.clone()).put_all(&mut b);
    if let Some(f) = &n.file {
        let thumb = |b: &mut Vec<u8>| {
            f.thumb.put(b);
            let (w, h) = if f.thumb.is_empty() { (0, 0) } else { (f.w.min(90), f.h.min(90)) };
            w.put(b);
            h.put(b);
        };
        if f.photo {
            mark(&mut b, 0xf1fa8d78);
            thumb(&mut b);
            (f.w, f.h, f.size as i32).put_all(&mut b);
        } else {
            mark(&mut b, 0x6abd9782);
            thumb(&mut b);
            f.mime.put(&mut b);
            f.size.put(&mut b);
        }
        f.key.to_vec().put(&mut b);
        f.iv.to_vec().put(&mut b);
        if !f.photo {
            mark(&mut b, 0x1cb5c415);
            1i32.put(&mut b);
            if f.voice {
                mark(&mut b, 0x9852f9c6);
                mark(&mut b, 1 << 10 | 1 << 2);
                f.secs.put(&mut b);
                f.wave.put(&mut b);
            } else {
                mark(&mut b, 0x15590068);
                f.name.put(&mut b);
            }
        }
        // Caption: the text above serves as one.
        String::new().put(&mut b);
    }
    if !n.entities.is_empty() {
        mark(&mut b, 0x1cb5c415);
        (n.entities.len() as i32).put(&mut b);
        for e in &n.entities {
            let (id, url) = style_id(&e.style);
            mark(&mut b, id);
            (e.start as i32).put(&mut b);
            (e.len as i32).put(&mut b);
            if let Some(url) = url {
                url.put(&mut b);
            }
        }
    }
    if let Some(r) = n.reply {
        r.put(&mut b);
    }
    b
}

fn action_bytes(id: i64, a: &Action) -> Vec<u8> {
    let mut b = Vec::new();
    mark(&mut b, 0x73164160);
    id.put(&mut b);
    match a {
        Action::Ttl(t) => {
            mark(&mut b, 0xa1733aec);
            t.put(&mut b);
        }
        Action::Read(ids) => {
            mark(&mut b, 0x0c4f40be);
            ids.put(&mut b);
        }
        Action::Delete(ids) => {
            mark(&mut b, 0x65614304);
            ids.put(&mut b);
        }
        Action::Screenshot => {
            mark(&mut b, 0x8ac1f475);
            Vec::<i64>::new().put(&mut b);
        }
        Action::Flush => mark(&mut b, 0x6719e45c),
        Action::Resend(from, to) => {
            mark(&mut b, 0x511110b0);
            from.put(&mut b);
            to.put(&mut b);
        }
        Action::Layer(l) => {
            mark(&mut b, 0xf3048883);
            l.put(&mut b);
        }
        Action::Typing => {
            mark(&mut b, 0xccb27641);
            mark(&mut b, 0x16bf744e);
        }
        Action::AskKey(e, g) => {
            mark(&mut b, 0xf3c9611b);
            e.put(&mut b);
            g.put(&mut b);
        }
        Action::TakeKey(e, g, print) => {
            mark(&mut b, 0x6fe1735b);
            (*e, g.clone(), *print).put_all(&mut b);
        }
        Action::DropKey(e) => {
            mark(&mut b, 0xdd05ec6b);
            e.put(&mut b);
        }
        Action::UseKey(e, print) => {
            mark(&mut b, 0xec2e0b9b);
            e.put(&mut b);
            print.put(&mut b);
        }
        Action::Noop => mark(&mut b, 0xa82fdd63),
    }
    b
}

fn read_message(b: &[u8]) -> Read<Incoming> {
    let c = &mut Cursor::from_slice(b);
    let id: u32 = get(c)?;
    let mut n = Note::default();
    match id {
        0x73164160 | 0xaa48327d => {
            get::<i64>(c)?;
            if id == 0xaa48327d {
                get::<Vec<u8>>(c)?;
            }
            return read_action(c).map(Incoming::Action);
        }
        0x204d3878 => {
            (n.random, n.ttl, n.text) = (get(c)?, get(c)?, get(c)?);
            read_media(c, &mut n)?;
        }
        0x1f814f1f => {
            n.random = get(c)?;
            get::<Vec<u8>>(c)?;
            n.text = get(c)?;
            read_media(c, &mut n)?;
        }
        0x36b091de | 0x91cc4674 => {
            let flags: u32 = get(c)?;
            (n.random, n.ttl, n.text) = (get(c)?, get(c)?, get(c)?);
            if flags & 1 << 9 != 0 {
                read_media(c, &mut n)?;
            }
            if flags & 1 << 7 != 0 {
                expect(c, 0x1cb5c415)?;
                for _ in 0..get::<i32>(c)? {
                    n.entities.extend(read_entity(c)?);
                }
            }
            if flags & 1 << 11 != 0 {
                get::<String>(c)?;
            }
            if flags & 1 << 3 != 0 {
                n.reply = Some(get(c)?);
            }
        }
        id => return Err(bad(id)),
    }
    n.ttl = n.ttl.max(0);
    Ok(Incoming::Note(Box::new(n)))
}

fn read_action(c: &mut Cursor) -> Read<Action> {
    Ok(match get::<u32>(c)? {
        0xa1733aec => Action::Ttl(get(c)?),
        0x0c4f40be => Action::Read(get(c)?),
        0x65614304 => Action::Delete(get(c)?),
        0x8ac1f475 => Action::Screenshot,
        0x6719e45c => Action::Flush,
        0x511110b0 => Action::Resend(get(c)?, get(c)?),
        0xf3048883 => Action::Layer(get(c)?),
        0xccb27641 => Action::Typing,
        0xf3c9611b => Action::AskKey(get(c)?, get(c)?),
        0x6fe1735b => Action::TakeKey(get(c)?, get(c)?, get(c)?),
        0xdd05ec6b => Action::DropKey(get(c)?),
        0xec2e0b9b => Action::UseKey(get(c)?, get(c)?),
        0xa82fdd63 => Action::Noop,
        id => return Err(bad(id)),
    })
}

fn read_media(c: &mut Cursor, n: &mut Note) -> Read<()> {
    let id: u32 = get(c)?;
    let label = |n: &mut Note, text: String| n.text = if n.text.is_empty() { text } else { format!("{text}\n{}", n.text) };
    let mut f = File::default();
    let mut caption = String::new();
    match id {
        // Nothing attached.
        0x089f5c4a => return Ok(()),
        0x35480a59 => {
            let (lat, long): (f64, f64) = (get(c)?, get(c)?);
            label(n, format!("📍 {lat:.5}, {long:.5}"));
            return Ok(());
        }
        0x588a0a97 => {
            let (phone, first, last): (String, String, String) = (get(c)?, get(c)?, get(c)?);
            get::<i32>(c)?;
            label(n, format!("👤 {first} {last} {phone}"));
            return Ok(());
        }
        0x8a0df56f => {
            let (_, _): (f64, f64) = (get(c)?, get(c)?);
            let (title, address): (String, String) = (get(c)?, get(c)?);
            get::<String>(c)?;
            get::<String>(c)?;
            label(n, format!("📍 {title}, {address}"));
            return Ok(());
        }
        // The address is in the text already.
        0xe50511d8 => return get::<String>(c).map(drop),
        // A sticker from Telegram's cloud. Fetching it would tell the server what was sent.
        0xfa95b0dd => {
            get::<i64>(c)?;
            get::<i64>(c)?;
            get::<i32>(c)?;
            f.mime = get(c)?;
            get::<i32>(c)?;
            read_cloud_thumb(c)?;
            get::<i32>(c)?;
            read_attributes(c, &mut f)?;
            label(n, format!("{} Sticker", f.name));
            return Ok(());
        }
        0xf1fa8d78 | 0x32798a8c => {
            f.photo = true;
            f.mime = "image/jpeg".into();
            f.thumb = get(c)?;
            get::<i32>(c)?;
            get::<i32>(c)?;
            (f.w, f.h) = (get(c)?, get(c)?);
            f.size = get::<i32>(c)? as i64;
            read_file_key(c, &mut f)?;
            if id == 0xf1fa8d78 {
                caption = get(c)?;
            }
        }
        0x970c8c0e | 0x524a415d | 0x4cee6ef3 => {
            f.thumb = get(c)?;
            get::<i32>(c)?;
            get::<i32>(c)?;
            f.secs = get(c)?;
            f.mime = if id == 0x4cee6ef3 { "video/mp4".into() } else { get(c)? };
            (f.w, f.h) = (get(c)?, get(c)?);
            f.size = get::<i32>(c)? as i64;
            read_file_key(c, &mut f)?;
            if id == 0x970c8c0e {
                caption = get(c)?;
            }
        }
        0x57e0a9cb | 0x6080758f => {
            f.secs = get(c)?;
            f.mime = if id == 0x6080758f { "audio/ogg".into() } else { get(c)? };
            f.size = get::<i32>(c)? as i64;
            f.voice = true;
            read_file_key(c, &mut f)?;
        }
        0xb095434b => {
            f.thumb = get(c)?;
            get::<i32>(c)?;
            get::<i32>(c)?;
            (f.name, f.mime) = (get(c)?, get(c)?);
            f.size = get::<i32>(c)? as i64;
            read_file_key(c, &mut f)?;
        }
        0x6abd9782 | 0x7afe8ae2 => {
            f.thumb = get(c)?;
            get::<i32>(c)?;
            get::<i32>(c)?;
            f.mime = get(c)?;
            f.size = if id == 0x6abd9782 { get(c)? } else { get::<i32>(c)? as i64 };
            read_file_key(c, &mut f)?;
            read_attributes(c, &mut f)?;
            caption = get(c)?;
        }
        id => return Err(bad(id)),
    }
    if !caption.is_empty() && n.text.is_empty() {
        n.text = caption;
    }
    if f.size < 0 {
        return Err(bad(id));
    }
    n.file = Some(f);
    Ok(())
}

fn read_file_key(c: &mut Cursor, f: &mut File) -> Read<()> {
    let (key, iv): (Vec<u8>, Vec<u8>) = (get(c)?, get(c)?);
    f.key = key.try_into().map_err(|_| bad(0))?;
    f.iv = iv.try_into().map_err(|_| bad(0))?;
    Ok(())
}

fn read_cloud_thumb(c: &mut Cursor) -> Read<()> {
    let id: u32 = get(c)?;
    get::<String>(c)?;
    if id == 0x0e17e23c {
        return Ok(());
    }
    if get::<u32>(c)? == 0x53d69076 {
        get::<i32>(c)?;
    }
    get::<i64>(c)?;
    get::<i32>(c)?;
    get::<i64>(c)?;
    get::<i32>(c)?;
    get::<i32>(c)?;
    match id {
        0x77bfb61b => get::<i32>(c).map(drop),
        0xe9a734fa => get::<Vec<u8>>(c).map(drop),
        id => Err(bad(id)),
    }
}

fn read_attributes(c: &mut Cursor, f: &mut File) -> Read<()> {
    expect(c, 0x1cb5c415)?;
    for _ in 0..get::<i32>(c)? {
        match get::<u32>(c)? {
            0x6c37c15c => (f.w, f.h) = (get(c)?, get(c)?),
            0x11b58939 => f.looped = true,
            0xfb0a5727 => {}
            0x3a556302 => {
                let alt: String = get(c)?;
                if f.name.is_empty() {
                    f.name = alt;
                }
                if get::<u32>(c)? == 0x861cc8a0 {
                    get::<String>(c)?;
                }
            }
            0x5910cccb => (f.secs, f.w, f.h) = (get(c)?, get(c)?, get(c)?),
            0x0ef02ce6 => {
                get::<u32>(c)?;
                (f.secs, f.w, f.h) = (get(c)?, get(c)?, get(c)?);
            }
            0x051448e5 => f.secs = get(c)?,
            0xded218e0 => {
                f.secs = get(c)?;
                get::<String>(c)?;
                get::<String>(c)?;
            }
            0x9852f9c6 => {
                let flags: u32 = get(c)?;
                f.voice = flags & 1 << 10 != 0;
                f.secs = get(c)?;
                for bit in 0..2 {
                    if flags & 1 << bit != 0 {
                        get::<String>(c)?;
                    }
                }
                if flags & 1 << 2 != 0 {
                    f.wave = get(c)?;
                }
            }
            0x15590068 => f.name = get(c)?,
            id => return Err(bad(id)),
        }
    }
    Ok(())
}

fn read_entity(c: &mut Cursor) -> Read<Option<Entity>> {
    let id: u32 = get(c)?;
    let (start, len): (i32, i32) = (get(c)?, get(c)?);
    let style = match id {
        0xbd610bc9 => Style::Bold,
        0x826f8b60 => Style::Italic,
        0x9c4e7e8b => Style::Underline,
        0xbf0693d4 => Style::Strike,
        0x28a20571 => Style::Code,
        0x73924be0 => {
            get::<String>(c)?;
            Style::Code
        }
        0x32ca960f => Style::Spoiler,
        0x6ed02538 => Style::Link(None),
        0x76a6d327 => Style::Link(Some(get(c)?)),
        // Understood, but nothing special to show.
        0xbb92ba95 | 0xfa04579d | 0x6f635b0d | 0x6cef8ac7 | 0x64e475c2 | 0x9b69e34b | 0x4c4e743f | 0x761e6af4 | 0x020df5d0 => return Ok(None),
        0x352dca58 => return get::<i32>(c).map(|_| None),
        0xc8cf05f8 => return get::<i64>(c).map(|_| None),
        id => return Err(bad(id)),
    };
    Ok(match (start.try_into(), len.try_into()) {
        (Ok(start), Ok(len)) => Some(Entity { start, len, style }),
        _ => None,
    })
}

const STYLES: [(Style, u32); 8] = [
    (Style::Bold, 0xbd610bc9),
    (Style::Italic, 0x826f8b60),
    (Style::Underline, 0x9c4e7e8b),
    (Style::Strike, 0xbf0693d4),
    (Style::Code, 0x28a20571),
    (Style::Spoiler, 0x32ca960f),
    (Style::Link(None), 0x6ed02538),
    (Style::Link(Some(String::new())), 0x76a6d327),
];

fn style_number(s: &Style) -> (i32, String) {
    match s {
        Style::Link(Some(url)) => (7, url.clone()),
        s => (STYLES.iter().position(|(k, _)| k == s).unwrap_or(0) as i32, String::new()),
    }
}

fn number_style(n: i32, url: String) -> Style {
    if n == 7 { Style::Link(Some(url)) } else { STYLES.get(n as usize).map_or(Style::Bold, |s| s.0.clone()) }
}

fn style_id(s: &Style) -> (u32, Option<&String>) {
    let (n, _) = style_number(s);
    (STYLES[n as usize].1, if let Style::Link(url) = s { url.as_ref() } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIME: &str = "c71caeb9c6b1c9048e6c522f70f13f73980d40238e3e21c14934d037563d930f48198a0aa7c14058229493d22530f4dbfa336f6e0ac925139543aed44cce7c3720fd51f69458705ac68cd4fe6b6b13abdc9746512969328454f18faf8c595f642477fe96bb2a941d5bcd1d4ac8cc49880708fa9b378e3c4f3a9060bee67cf9a4a4a695811051907e162753b56b0f6b410dba74d8a84b2a14b3144e0ef1284754fd17ed950d5965b4b9dd46582db1178d169c6bc465b0d6ff9ca3928fef5b9ae4e418fc15e83ebea0f87fa9ff5eed70050ded2849f47bf959d956850ce929851f0d8115f635b105ee2e4e15d04b2454bf6f4fadf034b10403119cd8e3b92fcc5b";

    /// Telegram's real numbers, without the slow proof.
    fn group() -> Group {
        let p: Vec<u8> = (0..256).map(|i| u8::from_str_radix(&PRIME[i * 2..i * 2 + 2], 16).unwrap()).collect();
        Group { g: BigUint::from(3u32), p: BigUint::from_bytes_be(&p) }
    }

    fn pair() -> (Secret, Secret) {
        let g = group();
        let (a, g_a) = g.offer(&[1; 256]);
        let (b, g_b) = g.offer(&[2; 256]);
        let (ka, kb) = (g.finish(&a, &g_b).unwrap(), g.finish(&b, &g_a).unwrap());
        assert_eq!(ka, kb);
        let mut one = Secret { first: true, their_layer: LAYER, ..Default::default() };
        let mut two = Secret { their_layer: LAYER, ..Default::default() };
        one.begin(ka, 0);
        two.begin(kb, 0);
        (one, two)
    }

    fn wrap(data: Vec<u8>) -> Packet {
        Packet { date: 5, data, file: None }
    }

    fn say(s: &mut Secret, text: &str) -> Vec<u8> {
        s.write(Note { random: random_id(), text: text.into(), ttl: s.ttl, ..Default::default() }, 5).unwrap().1
    }

    fn texts(s: &Secret) -> Vec<&str> {
        s.items.iter().filter(|i| !i.out).map(|i| &i.note.text[..]).collect()
    }

    /// Deliver a packet and everything it leads to, back and forth.
    fn deliver(from: &mut Secret, to: &mut Secret, data: Vec<u8>, now: i64) {
        let g = group();
        for e in to.receive(wrap(data), Some(&g), now).unwrap() {
            match e {
                Effect::Send(a) => {
                    let p = to.act(&a, now).unwrap();
                    if matches!(a, Action::UseKey(..)) {
                        to.switch(now);
                    }
                    deliver(to, from, p, now);
                }
                Effect::Again(p) => deliver(to, from, p, now),
                _ => {}
            }
        }
    }

    #[test]
    fn telegrams_prime_is_accepted_and_weak_numbers_are_not() {
        let g = group();
        assert!(Group::new(3, &g.p.to_bytes_be()).is_some());
        assert!(Group::new(3, &(&g.p - 2u32).to_bytes_be()).is_none());
        let (a, _) = g.offer(&[]);
        for weak in [BigUint::from(1u32), BigUint::from(0u32), &g.p - 1u32, g.p.clone(), BigUint::from(1u32) << 1900] {
            assert!(g.finish(&a, &weak.to_bytes_be()).is_none());
        }
    }

    #[test]
    fn both_sides_understand_each_other() {
        let (mut a, mut b) = pair();
        let note = Note {
            random: 77,
            ttl: 30,
            text: "héllo 👋 link".into(),
            entities: vec![
                Entity { start: 0, len: 5, style: Style::Bold },
                Entity { start: 9, len: 4, style: Style::Link(Some("https://example.com".into())) },
            ],
            reply: Some(5),
            file: None,
        };
        let (_, p) = a.write(note.clone(), 5).unwrap();
        assert_eq!(b.receive(wrap(p), None, 9).unwrap(), [Effect::New(1)]);
        assert_eq!(b.items[0].note, note);
        for i in 0..5 {
            let p = say(&mut b, &format!("answer {i}"));
            deliver(&mut b, &mut a, p, 9);
            let p = say(&mut a, "ok");
            deliver(&mut a, &mut b, p, 9);
        }
        assert_eq!(texts(&a), ["answer 0", "answer 1", "answer 2", "answer 3", "answer 4"]);
        assert_eq!(picture(a.key().unwrap()), picture(b.key().unwrap()));
    }

    #[test]
    fn files_keep_their_shape() {
        let (mut a, mut b) = pair();
        let (key, iv) = (random(), random());
        let mut data = b"some file contents".to_vec();
        let f = File { key, iv, size: data.len() as i64, mime: "application/pdf".into(), name: "a.pdf".into(), ..Default::default() };
        seal_file(&mut data, &key, &iv);
        assert!(data.len() == 32 && !data.starts_with(b"some"));
        let (_, p) = a.write(Note { file: Some(f.clone()), ..Default::default() }, 1).unwrap();
        b.receive(Packet { date: 1, data: p, file: Some((1, 2, 3, 32, file_print(&key, &iv))) }, None, 1).unwrap();
        let mut got = b.items[0].note.file.clone().unwrap();
        assert_eq!((got.id, got.dc, &got.name[..], got.kind()), (1, 3, "a.pdf", MediaKind::File));
        open_file(&mut data, &got).unwrap();
        assert_eq!(data, b"some file contents");
        got.print ^= 1;
        assert!(open_file(&mut vec![0; 32], &got).is_none());
        let photo = File { photo: true, w: 800, h: 600, mime: "image/jpeg".into(), ..f };
        let (_, p) = b.write(Note { file: Some(photo), text: "look".into(), ..Default::default() }, 1).unwrap();
        a.receive(Packet { date: 1, data: p, file: Some((1, 2, 3, 32, 0)) }, None, 1).unwrap();
        let got = a.items.last().unwrap();
        assert_eq!((got.note.file.as_ref().unwrap().w, &got.note.text[..]), (800, "look"));
    }

    #[test]
    fn tampering_replays_and_reflections_are_ignored() {
        let (mut a, mut b) = pair();
        let p = say(&mut a, "one");
        for at in [0, 9, 30, p.len() - 1] {
            let mut bad = p.clone();
            bad[at] ^= 1;
            assert_eq!(b.receive(wrap(bad), None, 1).unwrap(), []);
        }
        assert_eq!(b.receive(wrap(p[..20].to_vec()), None, 1).unwrap(), []);
        // Our own packet sent back to us.
        assert_eq!(a.receive(wrap(p.clone()), None, 1).unwrap(), []);
        assert_eq!(b.receive(wrap(p.clone()), None, 1).unwrap(), [Effect::New(1)]);
        assert_eq!(b.receive(wrap(p), None, 1).unwrap(), []);
        assert_eq!(texts(&b), ["one"]);
    }

    #[test]
    fn missing_messages_are_asked_for_and_put_in_order() {
        let (mut a, mut b) = pair();
        let first = say(&mut a, "1");
        deliver(&mut a, &mut b, first, 1);
        let (_lost, _lost2, p4, p5) = (say(&mut a, "2"), say(&mut a, "3"), say(&mut a, "4"), say(&mut a, "5"));
        // 5 before 4, and 2 and 3 never arrive by themselves.
        deliver(&mut a, &mut b, p5, 1);
        deliver(&mut a, &mut b, p4, 1);
        assert_eq!(texts(&b), ["1", "2", "3", "4", "5"]);
        let p = say(&mut b, "all here");
        deliver(&mut b, &mut a, p, 1);
        assert_eq!(texts(&a), ["all here"]);
    }

    #[test]
    fn impossible_numbers_close_the_chat() {
        let (mut a, mut b) = pair();
        a.got = 7;
        let p = say(&mut a, "I have seen seven messages you never sent");
        assert!(b.receive(wrap(p), None, 1).is_err());
    }

    #[test]
    fn keys_are_replaced_without_losing_anything() {
        let g = group();
        let (mut a, mut b) = pair();
        let old = a.key.clone();
        for i in 0..KEY_USES {
            let p = say(&mut a, &i.to_string());
            deliver(&mut a, &mut b, p, 10);
        }
        assert!(a.wants_key(10));
        let chores = a.chores(Some(&g), &[3; 256], 10);
        assert!(matches!(&chores[..], [Action::Layer(LAYER), Action::AskKey(..)]));
        for c in &chores {
            let p = a.act(c, 10).unwrap();
            deliver(&mut a, &mut b, p, 10);
        }
        assert!(a.key != old && a.key == b.key && a.old_key.is_empty());
        let p = say(&mut a, "with the new key");
        deliver(&mut a, &mut b, p, 11);
        let p = say(&mut b, "same here");
        deliver(&mut b, &mut a, p, 11);
        assert_eq!((texts(&b).last(), texts(&a).last()), (Some(&"with the new key"), Some(&"same here")));
        assert!(b.old_key.is_empty() && !a.wants_key(11) && a.wants_key(12 + KEY_AGE));
    }

    #[test]
    fn both_asking_for_a_new_key_at_once_ends_with_one() {
        let g = group();
        let (mut a, mut b) = pair();
        (a.key_uses, b.key_uses, a.told_layer, b.told_layer) = (KEY_USES, KEY_USES, LAYER, LAYER);
        let (qa, qb) = (a.chores(Some(&g), &[], 1), b.chores(Some(&g), &[], 1));
        let (pa, pb) = (a.act(&qa[0], 1).unwrap(), b.act(&qb[0], 1).unwrap());
        deliver(&mut a, &mut b, pa, 1);
        deliver(&mut b, &mut a, pb, 1);
        assert_eq!(a.key, b.key);
        assert_eq!((&a.rekey, &b.rekey), (&Rekey::No, &Rekey::No));
        let p = say(&mut a, "still fine");
        deliver(&mut a, &mut b, p, 1);
        assert_eq!(texts(&b), ["still fine"]);
    }

    #[test]
    fn timers_start_when_read_and_run_out() {
        let (mut a, mut b) = pair();
        let p = a.act(&Action::Ttl(60), 1).unwrap();
        deliver(&mut a, &mut b, p, 1);
        assert_eq!((b.ttl, b.items[0].note.text.contains("1 minute")), (60, true));
        let p = say(&mut a, "soon gone");
        deliver(&mut a, &mut b, p, 1);
        assert_eq!((b.unread(), b.expire(1000).0.len()), (1, 0));
        let ids = b.read(1000);
        assert_eq!((ids.len(), b.unread()), (1, 0));
        let p = b.act(&Action::Read(ids), 1000).unwrap();
        deliver(&mut b, &mut a, p, 1001);
        assert_eq!(b.expire(1059), (vec![], Some(1060)));
        assert_eq!(b.expire(1060), (vec![2], None));
        assert_eq!(a.expire(1061), (vec![2], None));
    }

    #[test]
    fn deleting_works_on_both_sides() {
        let (mut a, mut b) = pair();
        for t in ["keep", "drop"] {
            let p = say(&mut a, t);
            deliver(&mut a, &mut b, p, 1);
        }
        let id = a.remove(2).unwrap();
        let p = a.act(&Action::Delete(vec![id]), 1).unwrap();
        deliver(&mut a, &mut b, p, 1);
        assert_eq!(texts(&b), ["keep"]);
        let p = b.act(&Action::Flush, 1).unwrap();
        deliver(&mut b, &mut a, p, 1);
        assert!(a.items.is_empty());
    }

    #[test]
    fn survives_a_restart_at_any_point() {
        let (mut a, mut b) = pair();
        let f = File { mime: "video/mp4".into(), looped: true, thumb: vec![1, 2, 3], ..Default::default() };
        let (_, p) = a.write(Note { file: Some(f), entities: vec![Entity { start: 1, len: 2, style: Style::Spoiler }], ..Default::default() }, 1).unwrap();
        b.receive(Packet { date: 1, data: p, file: Some((1, 2, 3, 4, 5)) }, None, 1).unwrap();
        a = Secret::load(&a.save(true)).unwrap();
        assert_eq!(Secret::load(&b.save(true)).unwrap(), b);
        b = Secret::load(&b.save(false)).unwrap();
        assert!(b.items.is_empty());
        let _lost = say(&mut a, "2");
        a = Secret::load(&a.save(false)).unwrap();
        let p = say(&mut a, "3");
        deliver(&mut a, &mut b, p, 1);
        assert_eq!(texts(&b), ["2", "3"]);
        assert!(Secret::load(b"").is_none() && Secret::load(&a.save(true)[..50]).is_none());
        a.end();
        assert!(a.key().is_none() && a.stage == Stage::Closed);
    }

    /// Values computed with the official formula, so that a mistake cannot hide in both directions.
    #[test]
    fn matches_the_official_description() {
        let key: Key = std::array::from_fn(|i| i as u8);
        let msg_key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let (k, iv) = aes_key(&key, &msg_key, 0);
        assert_eq!((&k[..4], &iv[..4]), (&[112, 78, 208, 156][..], &[77, 38, 96, 0][..]));
        let (k, iv) = aes_key(&key, &msg_key, 8);
        assert_eq!((&k[..4], &iv[..4]), (&[33, 119, 37, 121][..], &[102, 154, 101, 56][..]));
        assert_eq!(span(3600), "1 hour");
    }
}
