//! `--demo`: the full interface with invented data, no network and no files.
//! Used for screenshots and for trying the UI before logging in.

use std::sync::Arc;

use grammers_client::{
    media::{Media, Photo},
    tl,
};

use crate::{
    convert::{length, now},
    image::Pixels,
    model::*,
    player::Clip,
    portal::TOO_MANY,
    update::Release,
};

const ALEX: AccountId = 1;
const WORK: AccountId = 2;
/// The other person has accepted, and still has to.
const NORA: ChatId = SECRET + 1;
const SAM: ChatId = SECRET + 2;
const BOT: ChatId = 10;

fn chat(id: ChatId, kind: Kind, name: &str, preview: &str, ago: i64, unread: i32, status: &str) -> Chat {
    Chat {
        id,
        kind,
        name: name.into(),
        username: (id == BOT).then(|| "weather_example_bot".into()),
        preview: preview.into(),
        date: now() - ago,
        unread,
        pinned: id == 1,
        archived: id > 10 && id < SECRET,
        muted: matches!(id, 5 | 7 | 11 | 12),
        can_send: kind != Kind::Channel && id != SAM,
        status: status.into(),
        bot: id == BOT,
        admin: id == 3,
        left: id == SAM,
        read_out: 104,
        last: 0,
        photo: None,
    }
}

fn chats() -> Vec<Chat> {
    vec![
        chat(1, Kind::Saved, "Saved Messages", "Boarding pass.pdf", 90_000, 0, "Your cloud notes"),
        chat(2, Kind::User, "Mira Falk", "You: See you at eight then ✨", 240, 0, "online"),
        chat(NORA, Kind::Secret, "Nora Lind", "Only on our two devices", 900, 0, "End-to-end encrypted"),
        chat(3, Kind::Group, "Climbing Crew", "Jonas: Who brings the rope?", 1_500, 3, "12 members"),
        chat(SAM, Kind::Secret, "Sam Reyes", "Wants to start a secret chat", 3_000, 1, "Waiting for you"),
        chat(4, Kind::User, "Leo Brandt", "Haha perfect 😂", 5_400, 0, "last seen 12 min ago"),
        chat(5, Kind::Channel, "Rust Weekly", "This week: faster linking on Windows", 9_000, 12, "48 210 subscribers"),
        chat(BOT, Kind::User, "Weather Bot", "Where should I look?", 20_000, 0, "bot"),
        chat(6, Kind::User, "Ada Winter", "The draft is ready for review", 80_000, 1, "last seen recently"),
        chat(7, Kind::Group, "Neighbours 14b", "Parcel for the 3rd floor is at mine", 170_000, 0, "31 members"),
        chat(8, Kind::User, "Tom Okafor", "Voice message", 260_000, 0, "last seen 3 h ago"),
        chat(9, Kind::Channel, "Night Sky", "Geminids peak tonight", 600_000, 0, "9 304 subscribers"),
        chat(11, Kind::Group, "Old flat share", "Who still has a key?", 9_000_000, 0, "4 members"),
        chat(12, Kind::Channel, "Train delays", "All lines are back to normal", 700_000, 6, "120 431 subscribers"),
    ]
}

fn msg(id: i32, out: bool, ago: i64, text: &str) -> Msg {
    Msg { id, out, text: text.into(), date: now() - ago, sender: if out { "" } else { "Mira" }.into(), sender_id: !out as i64 * 2, ..Default::default() }
}

fn photo(id: i64, w: i32, h: i32) -> Attachment {
    let media = Source::Cloud(Arc::new(Media::Photo(Photo::from_raw(tl::types::PhotoEmpty { id }.into()))));
    let image = Some(ImageSrc::Full(media.clone()));
    Attachment { kind: MediaKind::Photo, id, w, h, title: "Photo".into(), detail: String::new(), image, media, moves: false, secs: 0, size: 0, wave: vec![] }
}

const FILM: i64 = 80;
const STICKER: i64 = 81;
const VOICE: i64 = 82;

fn history(chat: ChatId) -> Vec<Msg> {
    let mut list = match chat {
        2 => {
            let mut link = msg(100, false, 4_000, "Found the place, it is on example.com/lakeside and the password is swordfish");
            link.entities = vec![Entity { start: 26, len: 20, style: Style::Link(None) }, Entity { start: 67, len: 9, style: Style::Spoiler }];
            let mut picture = msg(101, false, 3_900, "This was the view yesterday");
            picture.media = Some(photo(77, 1200, 760));
            picture.reactions = "❤ 1".into();
            let mut reply = msg(103, false, 700, "Eight works. Bring a jacket, it gets cold by the water");
            reply.reply_to = Some(102);
            reply.entities = vec![Entity { start: 13, len: 14, style: Style::Bold }];
            let mut file = msg(104, true, 600, "");
            let a = photo(78, 1, 1);
            file.media = Some(Attachment { kind: MediaKind::File, title: "Tickets.pdf".into(), detail: "248 KB".into(), image: None, ..a });
            vec![
                msg(98, true, 90_000, "Are we still on for tomorrow?"),
                msg(99, false, 89_000, "Of course! I will look for a good spot"),
                link,
                picture,
                msg(102, true, 800, "Wow. Dinner at eight?"),
                reply,
                file,
                msg(105, true, 240, "See you at eight then ✨"),
            ]
        }
        3 => ["Weather looks great for Saturday", "I am in", "Same here, leaving at 7", "Who brings the rope?"]
            .into_iter()
            .zip(["Ada", "Leo", "Leo", "Jonas"])
            .enumerate()
            .map(|(i, (t, who))| Msg { sender: who.into(), sender_id: who.len() as i64, ..msg(50 + i as i32, false, 4_000 - i as i64 * 700, t) })
            .chain([Msg { sender: "Ada".into(), sender_id: 3, poll: Some(Box::new(poll())), ..msg(60, false, 1_500, "Which day do we climb?") }])
            .collect(),
        NORA => vec![
            msg(201, false, 1_000, "This one is end-to-end encrypted"),
            Msg { ttl: 3600, ..msg(202, true, 950, "Good. I compared the key, it matches") },
            Msg { ttl: 3600, ..msg(203, false, 900, "Only on our two devices") },
        ],
        SAM => vec![Msg {
            service: true,
            ..msg(210, false, 3_000, "Sam Reyes wants to start a secret chat on this PC. Only the first device that accepts gets it.")
        }],
        BOT => {
            let url = |t: &str| (t.to_string(), Press::Url("https://example.com/forecast".into()));
            let data = |t: &str| (t.to_string(), Press::Data(t.into()));
            let keys = [&["Oslo", "Bergen"][..], &["My location"]].map(|r| r.iter().map(|s| s.to_string()).collect()).to_vec();
            vec![
                msg(300, true, 20_400, "/start"),
                Msg {
                    buttons: vec![vec![data("Today"), data("Weekend")], vec![url("Full forecast")]],
                    keyboard: Some(keys),
                    sender: "Weather Bot".into(),
                    ..msg(301, false, 20_000, "Where should I look?")
                },
            ]
        }
        8 => {
            let moving =
                |id, kind, w, h, secs| Attachment { kind, moves: secs == 0, secs, detail: "0:08".into(), title: "Voice message".into(), ..photo(id, w, h) };
            vec![
                Msg { media: Some(moving(STICKER, MediaKind::Sticker, 180, 180, 0)), ..msg(400, true, 261_000, "") },
                Msg { media: Some(moving(FILM, MediaKind::Video, 640, 405, 8)), ..msg(401, false, 260_500, "") },
                Msg { media: Some(Attachment { image: None, wave: bars(), ..moving(VOICE, MediaKind::File, 1, 1, 8) }), ..msg(402, false, 260_000, "") },
            ]
        }
        id => vec![msg(40, false, 5_400, &chats().into_iter().find(|c| c.id == id).map(|c| c.preview).unwrap_or_default())],
    };
    list.reverse();
    list
}

fn poll() -> Poll {
    let answer = |t: &str, voters| Answer { text: t.into(), option: t.into(), voters, ..Default::default() };
    Poll { id: 1, answers: vec![answer("Saturday", 3), answer("Sunday", 1), answer("Next week", 0)], total: 4, anonymous: true, ..Default::default() }
}

/// What a sentence or two looks like.
fn bars() -> Vec<u8> {
    (0..100).map(|i| i as f32).map(|i| ((i * 0.9).sin() * (i * 0.23).cos()).abs() * 26.0 + 2.0).map(|b| b as u8).collect()
}

fn logins(active: AccountId) -> Ev {
    Ev::Accounts([(ALEX, "Alex Demo"), (WORK, "Alex at work")].map(|(id, name)| Login { id, name: name.into() }).to_vec(), active)
}

type Reply = Vec<(AccountId, Ev)>;

pub fn start() -> Reply {
    let work = vec![
        chat(21, Kind::Group, "Project Aurora", "Lea: The plan is up", 700, 2, "8 members"),
        chat(22, Kind::User, "Lea Sommer", "Thanks!", 5_000, 0, "online"),
    ];
    vec![
        (HERE, logins(WORK)),
        (WORK, Ev::Link(Link::Online)),
        (WORK, Ev::Ready { name: "Alex at work".into() }),
        (WORK, Ev::Chats { list: work.into_iter().map(|c| Chat { archived: false, ..c }).collect(), reset: true, more: false }),
        (HERE, logins(ALEX)),
        (ALEX, Ev::Link(Link::Online)),
        (ALEX, Ev::Ready { name: "Alex Demo".into() }),
        (ALEX, Ev::Chats { list: chats(), reset: true, more: false }),
        (ALEX, Ev::Stories(stories())),
    ]
}

/// A message arriving in a chat that is not open.
pub fn ping() -> Ev {
    let text = "The draft is ready, want to take a look?";
    Ev::New { chat: chat(6, Kind::User, "Ada Winter", text, 0, 0, "online"), msg: Msg { sender: "Ada".into(), ..msg(900, false, 0, text) } }
}

fn about(id: ChatId) -> About {
    let person = |id, name: &str, role| Person { id, name: name.into(), role, bot: false };
    let base = About { chat: id, ..Default::default() };
    match id {
        2 => About { text: "Tea, lakes and long walks".into(), phone: "+47 555 0100".into(), contact: true, ..base },
        3 => About {
            text: "Every Saturday, if it does not rain".into(),
            link: "https://t.me/+ZXhhbXBsZQ".into(),
            people: vec![person(ALEX, "You", "owner"), person(4, "Leo Brandt", "admin"), person(6, "Ada Winter", ""), person(30, "Jonas Moe", "")],
            count: 12,
            ..base
        },
        BOT => About {
            text: "The weather, wherever you are".into(),
            commands: [("start", "Begin again"), ("today", "The weather today"), ("units", "Celsius or Fahrenheit")]
                .map(|(a, b)| (a.into(), b.into()))
                .to_vec(),
            ..base
        },
        // Not a real key, of course.
        NORA => About { ttl: 3600, key: Some(std::array::from_fn(|i| (i as u8).wrapping_mul(73) ^ 0x5a)), ..base },
        _ => base,
    }
}

fn rules() -> Rules {
    let who = [
        Who::Contacts,
        Who::Contacts,
        Who::Everybody,
        Who::Everybody,
        Who::Everybody,
        Who::Contacts,
        Who::Everybody,
        Who::Everybody,
        Who::Contacts,
        Who::Contacts,
        Who::Everybody,
    ];
    Rules { who: who.map(Some).to_vec(), ..Default::default() }
}

fn profile() -> Profile {
    Profile {
        first: "Alex".into(),
        last: "Demo".into(),
        username: "alex_example".into(),
        bio: "Only invented data in here".into(),
        phone: "+47 555 0101".into(),
        photo: None,
        password: false,
        months: 18,
    }
}

pub fn reply(account: AccountId, cmd: Cmd) -> Reply {
    let device = |hash, name: &str, place: &str| Device { hash, current: hash == 1, name: name.into(), place: place.into() };
    let list = match cmd {
        Cmd::Use(id) => return vec![(HERE, logins(id))],
        Cmd::DropNew => return start(),
        Cmd::Add => {
            let mut list = vec![Login { id: 0, name: String::new() }];
            list.splice(0..0, [(ALEX, "Alex Demo"), (WORK, "Alex at work")].map(|(id, name)| Login { id, name: name.into() }));
            return vec![(HERE, Ev::Accounts(list, 0)), (0, Ev::Link(Link::Online)), (0, Ev::NeedLogin)];
        }
        // Any passcode but "wrong" is the right one.
        Cmd::Unlock(code) => vec![if code == "wrong" { Ev::Locked(true) } else { Ev::Unlocked }],
        Cmd::Passcode { old, .. } if old == "wrong" => vec![Ev::PasscodeSet(Err("That is not the current passcode"))],
        Cmd::Passcode { new, .. } => vec![Ev::PasscodeSet(Ok(new.is_some()))],
        Cmd::CheckUpdate { .. } => vec![Ev::Release(Box::new(Release { version: "9.9.9".into(), url: String::new(), sha256: String::new() }))],
        Cmd::History { chat, before: 0 } => vec![Ev::History { chat, before: 0, list: history(chat), more: false }],
        Cmd::Send { chat, tmp, text, reply } => vec![Ev::Sent { chat, tmp, msg: Msg { reply_to: reply, ..msg(1000 - tmp, true, 0, &text) } }],
        Cmd::SendVoice { chat, voice, reply } => {
            let wave = crate::audio::unpack_wave(&voice.wave);
            let a = Attachment {
                kind: MediaKind::File,
                title: "Voice message".into(),
                detail: length(voice.secs),
                image: None,
                secs: voice.secs,
                wave,
                ..photo(VOICE + 1, 1, 1)
            };
            vec![Ev::Sent { chat, tmp: 0, msg: Msg { reply_to: reply, media: Some(a), ..msg(1000 + now() as i32 % 100_000, true, 0, "") } }]
        }
        Cmd::Delete { chat, id } => vec![Ev::Deleted { chat: Some(chat), ids: vec![id] }],
        Cmd::React { chat, id, emoji } => vec![Ev::Reactions { chat, id, text: format!("{emoji} 1") }],
        Cmd::Search(_) => vec![Ev::Found(vec![])],
        Cmd::Find { chat, text } => {
            vec![Ev::Results { chat, list: history(chat).into_iter().filter(|m| m.text.to_lowercase().contains(&text.to_lowercase())).collect() }]
        }
        Cmd::About(id) => vec![Ev::About(Box::new(about(id)))],
        Cmd::Profile => vec![Ev::Profile(Box::new(profile()))],
        Cmd::Rules => vec![Ev::Rules(Box::new(rules()))],
        Cmd::Blocked => vec![Ev::Blocked(vec![Person { id: 90, name: "Prize Winner 4711".into(), role: "", bot: true }])],
        Cmd::Tweak(chat, t) => match t {
            Tweak::Pin(on) => vec![Ev::Pinned { chat, on }],
            Tweak::Archive(on) => vec![Ev::Archived { chat, on }],
            Tweak::Mute(until) => vec![Ev::Muted { chat, on: until > 0 }],
            Tweak::Unread(on) => vec![Ev::ReadIn { chat, unread: on as i32 }],
            Tweak::Leave { .. } => vec![Ev::ChatGone(chat)],
            Tweak::Clear { .. } => vec![Ev::Cleared(chat)],
            Tweak::Ttl(ttl) => vec![Ev::About(Box::new(About { ttl, ..about(chat) }))],
            _ => vec![Ev::Info("Demo mode: nothing was changed".into())],
        },
        Cmd::Devices => vec![Ev::Devices(vec![
            device(1, "Unofficial Telegram Reworked · Desktop", "Oslo, Norway · 192.0.2.10"),
            device(2, "Telegram Android · Phone", "Oslo, Norway · 192.0.2.44"),
        ])],
        Cmd::Webs => vec![Ev::Webs(vec![device(3, "example.com", "Firefox · Oslo, Norway")])],
        Cmd::Image { key, .. } if key as i64 == STICKER => vec![Ev::Image { key, pixels: None }],
        Cmd::Image { key, side, .. } => vec![Ev::Image { key, pixels: Some(dusk(side.min(900))) }],
        Cmd::Clip { key, side, once, .. } => {
            let clip = if once { Clip::play(silence(), side) } else { Clip::open(STAR.into(), side, false) };
            vec![Ev::Clip { key, clip: clip.map(Box::new) }]
        }
        Cmd::LockDown | Cmd::SendFile { .. } | Cmd::Save { .. } | Cmd::Own(_) | Cmd::Forward { .. } | Cmd::PinMsg { .. } | Cmd::Press { .. } => {
            vec![Ev::Info("Demo mode: nothing was sent".into())]
        }
        // A walk through the login screens.
        Cmd::LogOut => vec![Ev::NeedApi],
        Cmd::Start(_) => vec![Ev::NeedLogin],
        // This is an intentionally invalid demo payload, never a real login token.
        Cmd::Qr => vec![Ev::Qr("tg://login?token=demo".into())],
        Cmd::Setup(phone) if phone.ends_with("000") => vec![Ev::Error(format!("{TOO_MANY}. Telegram paused this for now, wait until tomorrow"))],
        Cmd::Setup(_) => vec![Ev::NeedSetupCode],
        Cmd::SetupCode(_) => vec![Ev::Key(1, String::new()), Ev::NeedCode],
        Cmd::Phone(_) => vec![Ev::NeedCode],
        Cmd::Code(_) => vec![Ev::NeedPassword("the usual".into())],
        Cmd::Password(_) => return start(),
        _ => vec![],
    };
    list.into_iter().map(|ev| (account, ev)).collect()
}

/// A turning star in the format of animated stickers.
const STAR: &str = r#"{"fr":30,"ip":0,"op":60,"w":512,"h":512,"layers":[{"ty":4,"ip":0,"op":60,"ks":{"p":{"k":[256,256]},
"r":{"a":1,"k":[{"t":0,"s":[0],"i":{"x":[0.5],"y":[1]},"o":{"x":[0.5],"y":[0]}},{"t":60,"s":[72]}]}},
"shapes":[{"ty":"gr","it":[{"ty":"sh","ks":{"k":{"c":true,"v":[[0,-210],[62,-85],[200,-65],[100,32],[123,170],[0,105],[-123,170],[-100,32],[-200,-65],[-62,-85]],
"i":[[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0],[0,0]]}}},
{"ty":"fl","c":{"k":[1,0.8,0.2,1]},"o":{"k":100}},{"ty":"tr"}]}]}]}"#;

/// Eight seconds of nothing, as a sound file.
fn silence() -> Vec<u8> {
    const RATE: u32 = 8_000;
    let n = RATE * 8;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + n).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(RATE.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend(b"\x01\0\x08\0data");
    out.extend(n.to_le_bytes());
    out.resize(out.len() + n as usize, 0x80);
    out
}

/// A generated evening lake, so the demo ships no pictures.
fn dusk(w: u32) -> Pixels {
    let h = w * 760 / 1200;
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let hill = 0.55 - 0.10 * (u * 5.0).sin() * (u * 2.3 + 1.0).cos() - 0.03 * (u * 17.0).sin();
            let sky = |v: f32| [90.0 - 40.0 * v, 60.0 + 70.0 * v, 70.0 + 180.0 * v * v];
            let glow = |v: f32| 90.0 * (-((u - 0.68).powi(2) * 30.0 + (v - 0.5).powi(2) * 60.0)).exp();
            let c = if v < hill {
                sky(v / 0.62).map(|c| c + glow(v))
            } else if v < 0.62 {
                [28.0, 20.0, 18.0]
            } else {
                let ripple = 6.0 * (v * 260.0 + (u * 40.0).sin() * 1.5).sin();
                let m = 1.24 - v;
                sky(m / 0.62).map(|c| (c + glow(m)) * 0.55 + ripple)
            };
            data.extend(c.map(|c| c.clamp(0.0, 255.0) as u8));
            data.push(255);
        }
    }
    Pixels { w, h, data }
}

fn stories() -> Vec<crate::stories::Story> {
    let story = |peer, name: &str, id, media: i64, caption: &str| {
        let (name, caption) = (name.into(), caption.into());
        crate::stories::Story { peer, name, id, date: now() - 3_600, seen: false, caption, media: photo(media, 720, 1080) }
    };
    vec![story(2, "Mira Falk", 1, 77, "Morning at the lake"), story(2, "Mira Falk", 2, 77, "Still there"), story(1, "Ada Winter", 3, 77, "")]
}
