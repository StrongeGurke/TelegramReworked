//! `--demo`: the full interface with invented data, no network and no files.
//! Used for screenshots and for trying the UI before logging in.

use std::sync::Arc;

use grammers_client::{
    media::{Media, Photo},
    tl,
};

use crate::{image::Pixels, model::*, net::now, portal::TOO_MANY};

fn chat(id: ChatId, kind: Kind, name: &str, preview: &str, ago: i64, unread: i32, status: &str) -> Chat {
    Chat {
        id,
        kind,
        name: name.into(),
        username: None,
        preview: preview.into(),
        date: now() - ago,
        unread,
        pinned: id == 1,
        archived: false,
        muted: matches!(id, 5 | 7),
        can_send: kind != Kind::Channel,
        status: status.into(),
        read_out: 104,
        last: 0,
        photo: None,
    }
}

fn chats() -> Vec<Chat> {
    vec![
        chat(1, Kind::Saved, "Saved Messages", "Boarding pass.pdf", 90_000, 0, "Your cloud notes"),
        chat(2, Kind::User, "Mira Falk", "You: See you at eight then ✨", 240, 0, "online"),
        chat(3, Kind::Group, "Climbing Crew", "Jonas: Who brings the rope?", 1_500, 3, "12 members"),
        chat(4, Kind::User, "Leo Brandt", "Haha perfect 😂", 5_400, 0, "last seen 12 min ago"),
        chat(5, Kind::Channel, "Rust Weekly", "This week: faster linking on Windows", 9_000, 12, "48 210 subscribers"),
        chat(6, Kind::User, "Ada Winter", "The draft is ready for review", 80_000, 1, "last seen recently"),
        chat(7, Kind::Group, "Neighbours 14b", "Parcel for the 3rd floor is at mine", 170_000, 0, "31 members"),
        chat(8, Kind::User, "Tom Okafor", "Voice message", 260_000, 0, "last seen 3 h ago"),
        chat(9, Kind::Channel, "Night Sky", "Geminids peak tonight", 600_000, 0, "9 304 subscribers"),
    ]
}

fn msg(id: i32, out: bool, ago: i64, text: &str) -> Msg {
    Msg { id, out, text: text.into(), date: now() - ago, sender: if out { "" } else { "Mira" }.into(), sender_id: !out as i64 * 2, ..Default::default() }
}

fn photo(id: i64, w: i32, h: i32) -> Attachment {
    let media = Arc::new(Media::Photo(Photo::from_raw(tl::types::PhotoEmpty { id }.into())));
    Attachment { kind: MediaKind::Photo, id, w, h, title: "Photo".into(), detail: String::new(), image: Some(ImageSrc::Full(media.clone())), media }
}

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
            .collect(),
        id => vec![msg(40, false, 5_400, &chats().into_iter().find(|c| c.id == id).map(|c| c.preview).unwrap_or_default())],
    };
    list.reverse();
    list
}

pub fn start() -> Vec<Ev> {
    vec![Ev::Link(Link::Online), Ev::Ready { name: "Alex Demo".into() }, Ev::Chats { list: chats(), reset: true, more: false }]
}

/// A message arriving in a chat that is not open.
pub fn ping() -> Ev {
    let text = "The draft is ready, want to take a look?";
    Ev::New { chat: chat(6, Kind::User, "Ada Winter", text, 0, 0, "online"), msg: Msg { sender: "Ada".into(), ..msg(900, false, 0, text) } }
}

pub fn reply(cmd: Cmd) -> Vec<Ev> {
    match cmd {
        Cmd::History { chat, before: 0 } => vec![Ev::History { chat, before: 0, list: history(chat), more: false }],
        Cmd::Send { chat, tmp, text, reply } => vec![Ev::Sent { chat, tmp, msg: Msg { reply_to: reply, ..msg(1000 - tmp, true, 0, &text) } }],
        Cmd::Delete { chat, id } => vec![Ev::Deleted { chat: Some(chat), ids: vec![id] }],
        Cmd::React { chat, id, emoji } => vec![Ev::Reactions { chat, id, text: format!("{emoji} 1") }],
        Cmd::Search(_) => vec![Ev::Found(vec![])],
        Cmd::Devices => vec![Ev::Devices(vec![
            Device { hash: 1, current: true, name: "Unofficial Telegram Reworked · Desktop".into(), place: "Oslo, Norway · 192.0.2.10".into() },
            Device { hash: 2, current: false, name: "Telegram Android · Phone".into(), place: "Oslo, Norway · 192.0.2.44".into() },
        ])],
        Cmd::Image { key, side, .. } => vec![Ev::Image { key, pixels: Some(dusk(side.min(900))) }],
        Cmd::LockDown | Cmd::SendFile { .. } | Cmd::Save { .. } => vec![Ev::Info("Demo mode: nothing was sent".into())],
        // A walk through the login screens.
        Cmd::LogOut => vec![Ev::NeedApi],
        Cmd::Start(_) => vec![Ev::NeedLogin],
        Cmd::Qr => vec![Ev::Qr("tg://login?token=ZGVtby1vbmx5LW5vdC1hLXJlYWwtdG9rZW4".into())],
        Cmd::Setup(phone) if phone.ends_with("000") => vec![Ev::Error(format!("{TOO_MANY}. Telegram paused this for now, wait until tomorrow"))],
        Cmd::Setup(_) => vec![Ev::NeedSetupCode],
        Cmd::SetupCode(_) => vec![Ev::Key(1, String::new()), Ev::NeedCode],
        Cmd::Phone(_) => vec![Ev::NeedCode],
        Cmd::Code(_) => vec![Ev::NeedPassword("the usual".into())],
        Cmd::Password(_) => start(),
        _ => vec![],
    }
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
