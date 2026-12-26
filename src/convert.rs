//! Telegram's objects, turned into what the screen shows.

use std::{
    io,
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use grammers_client::{
    InvocationError,
    media::{Media, PhotoSize},
    message::Message,
    tl,
};

use crate::{audio::unpack_wave, model::*, secret};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub fn downloads_dir() -> Option<PathBuf> {
    use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0 as _));
        path
    }
}

/// Turn an API error into something a person can act on.
pub fn explain(e: &InvocationError) -> String {
    match e {
        InvocationError::Rpc(r) => match (&r.name[..], r.value) {
            ("FLOOD_WAIT" | "SLOWMODE_WAIT" | "FLOOD_PREMIUM_WAIT", Some(s)) => format!("Too fast. Telegram asks to wait {}.", wait(s)),
            ("API_ID_INVALID", _) => "Telegram rejected the API ID or hash".into(),
            ("API_ID_PUBLISHED_FLOOD", _) => "Telegram has blocked this public API ID".into(),
            ("PHONE_NUMBER_INVALID", _) => "That phone number is not valid".into(),
            ("PHONE_NUMBER_BANNED", _) => "Telegram has banned this phone number".into(),
            ("USERNAME_OCCUPIED", _) => "That username is taken".into(),
            ("USERNAME_INVALID" | "USERNAME_NOT_MODIFIED", _) => "That username cannot be used".into(),
            ("USERNAME_NOT_OCCUPIED", _) => "Nobody has that name".into(),
            ("INVITE_HASH_EXPIRED" | "INVITE_HASH_INVALID", _) => "That invite link is no longer valid".into(),
            ("INVITE_REQUEST_SENT", _) => "Asked to join. An admin has to agree".into(),
            ("CHAT_ADMIN_REQUIRED", _) => "Only admins can do that".into(),
            ("PINNED_DIALOGS_TOO_MUCH", _) => "Telegram allows no more pinned chats".into(),
            ("CHAT_FORWARDS_RESTRICTED", _) => "This chat does not allow forwarding".into(),
            ("USER_PRIVACY_RESTRICTED", _) => "This person's privacy settings do not allow that".into(),
            ("PEER_FLOOD", _) => "Telegram limited this account from messaging strangers".into(),
            ("CHAT_WRITE_FORBIDDEN" | "USER_BANNED_IN_CHANNEL", _) => "You cannot write here".into(),
            ("MESSAGE_DELETE_FORBIDDEN", _) => "You cannot delete this message".into(),
            ("FRESH_RESET_AUTHORISATION_FORBIDDEN", _) => "New logins must wait 24 hours before ending other sessions".into(),
            (name, _) => format!("Telegram said: {}", name.replace('_', " ").to_lowercase()),
        },
        InvocationError::Io(e) if e.kind() == io::ErrorKind::NotFound => "File not found".into(),
        InvocationError::Io(_) => "No connection to Telegram".into(),
        InvocationError::Dropped(why) => format!("Request cancelled: {why}"),
        _ => "Telegram sent an unexpected reply".into(),
    }
}

fn wait(secs: u32) -> String {
    match secs {
        0..120 => format!("{secs} seconds"),
        120..7200 => format!("{} minutes", secs.div_ceil(60)),
        _ => format!("{} hours", secs.div_ceil(3600)),
    }
}

pub fn typing(chat: ChatId, action: &tl::enums::SendMessageAction) -> Ev {
    Ev::Typing(if matches!(action, tl::enums::SendMessageAction::SendMessageCancelAction) { 0 } else { chat })
}

pub fn members(n: Option<i32>) -> String {
    n.map_or("group".into(), |n| format!("{} members", thousands(n)))
}

pub fn thousands(n: i32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

pub fn last_seen(s: &tl::enums::UserStatus) -> String {
    use tl::enums::UserStatus as S;
    match s {
        S::Online(o) if o.expires as i64 > now() => "online".into(),
        S::Offline(tl::types::UserStatusOffline { was_online: t }) | S::Online(tl::types::UserStatusOnline { expires: t }) => {
            match (now() - *t as i64).max(0) / 60 {
                0 => "last seen just now".into(),
                m @ 1..60 => format!("last seen {m} min ago"),
                m @ 60..1440 => format!("last seen {} h ago", m / 60),
                m => format!("last seen {} d ago", m / 1440),
            }
        }
        S::Recently(_) => "last seen recently".into(),
        S::LastWeek(_) => "last seen within a week".into(),
        S::LastMonth(_) => "last seen within a month".into(),
        S::Empty => "last seen a long time ago".into(),
    }
}

pub fn reactions(r: &tl::enums::MessageReactions) -> String {
    let tl::enums::MessageReactions::Reactions(r) = r;
    let parts = r.results.iter().map(|tl::enums::ReactionCount::Count(c)| {
        let emoji = match &c.reaction {
            tl::enums::Reaction::Emoji(e) => &e.emoticon[..],
            _ => "⭐",
        };
        format!("{emoji} {}", c.count)
    });
    parts.collect::<Vec<_>>().join("   ")
}

pub fn preview(m: &Msg, kind: Kind) -> String {
    let what = match &m.media {
        _ if m.poll.is_some() => format!("📊 {}", m.text),
        Some(a) if m.text.is_empty() => match a.kind {
            MediaKind::Sticker => format!("{} Sticker", a.title),
            _ => a.title.clone(),
        },
        _ => m.text.chars().take(160).map(|c| if c == '\n' { ' ' } else { c }).collect(),
    };
    match kind {
        _ if m.service => what,
        Kind::Saved | Kind::Channel => what,
        _ if m.out => format!("You: {what}"),
        Kind::Group if !m.sender.is_empty() => format!("{}: {what}", m.sender),
        _ => what,
    }
}

pub fn message(m: &Message) -> Msg {
    let mut out = Msg {
        id: m.id(),
        out: m.outgoing(),
        silent: m.silent(),
        sender: m.sender().and_then(|p| p.name()).unwrap_or_default().to_string(),
        sender_id: m.sender_id().and_then(|p| p.bot_api_dialog_id()).unwrap_or(0),
        text: m.text().to_string(),
        date: m.date().as_second(),
        edited: m.edit_date().is_some() && !m.edit_hide(),
        reply_to: m.reply_to_message_id(),
        views: m.view_count(),
        ..Default::default()
    };
    if let Some(action) = m.action() {
        out.service = true;
        out.text = service_text(action, &out.sender);
        return out;
    }
    if let Some(tl::enums::MessageFwdHeader::Header(f)) = m.forward_header() {
        out.forwarded = Some(f.from_name.or(f.post_author).unwrap_or_default());
    }
    if let tl::enums::Message::Message(raw) = &m.raw {
        out.protected = raw.noforwards;
        out.reactions = raw.reactions.as_ref().map(reactions).unwrap_or_default();
        out.ttl = raw.ttl_period.unwrap_or(0);
        (out.buttons, out.keyboard) = raw.reply_markup.as_ref().map(buttons).unwrap_or_default();
    }
    out.entities = m.fmt_entities().into_iter().flatten().filter_map(entity).collect();
    match m.media() {
        Some(Media::WebPage(w)) => {
            if let tl::enums::WebPage::Page(p) = &w.raw.webpage {
                let parts = [p.site_name.as_deref(), p.title.as_deref(), p.description.as_deref()];
                let text = parts.into_iter().flatten().collect::<Vec<_>>().join("\n");
                out.web = (!text.is_empty()).then(|| text.chars().take(240).collect());
            }
        }
        Some(Media::Poll(p)) => {
            let tl::enums::TextWithEntities::Entities(q) = &p.raw.question;
            out.text = q.text.clone();
            out.entities.clear();
            out.poll = Some(Box::new(poll(&p.raw, &p.raw_results)));
        }
        Some(media) => match attachment(media) {
            Ok(a) => out.media = Some(a),
            Err(label) => out.text = if out.text.is_empty() { label } else { format!("{label}\n{}", out.text) },
        },
        None => {}
    }
    if out.text.is_empty() && out.media.is_none() {
        out.text = "This message type is not supported here yet. Open it in an official app.".into();
    } else if out.media.is_none() && m.media().is_some() && !out.entities.is_empty() && out.web.is_none() {
        // A label was prepended, so entity offsets no longer line up.
        out.entities.clear();
    }
    out
}

fn poll(p: &tl::types::Poll, results: &tl::types::PollResults) -> Poll {
    let answers = p.answers.iter().filter_map(|a| {
        let tl::enums::PollAnswer::Answer(a) = a else { return None };
        let tl::enums::TextWithEntities::Entities(text) = &a.text;
        Some(Answer { text: text.text.clone(), option: a.option.clone(), ..Default::default() })
    });
    let mut out = Poll {
        id: p.id,
        answers: answers.collect(),
        closed: p.closed,
        multiple: p.multiple_choice,
        quiz: p.quiz,
        anonymous: !p.public_voters,
        ..Default::default()
    };
    tally(&mut out, results);
    out
}

/// Put newer numbers into a poll.
pub fn tally(p: &mut Poll, r: &tl::types::PollResults) {
    p.total = r.total_voters.unwrap_or(p.total);
    if let Some(s) = &r.solution {
        p.solution = s.clone();
    }
    for tl::enums::PollAnswerVoters::Voters(v) in r.results.iter().flatten() {
        let Some(a) = p.answers.iter_mut().find(|a| a.option == v.option) else { continue };
        a.voters = v.voters.unwrap_or(0);
        // A "min" update does not know what we picked.
        if !r.min {
            (a.chosen, a.correct, a.picked) = (v.chosen, v.correct, false);
        }
    }
}

/// The buttons under a message and the answers a bot offers.
fn buttons(m: &tl::enums::ReplyMarkup) -> (Buttons, Option<Vec<Vec<String>>>) {
    use tl::enums::{InlineButtonType as T, ReplyMarkup as M};
    match m {
        M::ReplyInlineMarkup(m) => {
            let press = |b: &tl::enums::KeyboardInlineButton| {
                let tl::enums::KeyboardInlineButton::Button(b) = b;
                let what = match &b.r#type {
                    T::Url(u) => Press::Url(u.url.clone()),
                    T::UrlAuth(u) => Press::Url(u.url.clone()),
                    T::Callback(c) if !c.requires_password => Press::Data(c.data.clone()),
                    T::Copy(c) => Press::Copy(c.copy_text.clone()),
                    _ => Press::Unsupported,
                };
                (b.text.clone(), what)
            };
            let rows = m.rows.iter().map(|tl::enums::KeyboardInlineButtonRow::Row(r)| r.buttons.iter().map(press).collect());
            (rows.collect(), None)
        }
        M::ReplyKeyboardMarkup(m) => {
            // Answers that would give away a phone number or a place are left out.
            let plain = |b: &tl::enums::KeyboardButton| {
                let tl::enums::KeyboardButton::Button(b) = b;
                matches!(b.r#type, tl::enums::ButtonType::Default).then(|| b.text.clone())
            };
            let rows = m.rows.iter().map(|tl::enums::KeyboardButtonRow::Row(r)| r.buttons.iter().filter_map(plain).collect::<Vec<_>>());
            (vec![], Some(rows.filter(|r| !r.is_empty()).collect()))
        }
        M::ReplyKeyboardHide(_) => (vec![], Some(vec![])),
        M::ReplyKeyboardForceReply(_) => (vec![], None),
    }
}

fn service_text(action: &tl::enums::MessageAction, who: &str) -> String {
    use tl::enums::MessageAction as A;
    let who = if who.is_empty() { "Someone" } else { who };
    match action {
        A::ChatCreate(a) => format!("{who} created “{}”", a.title),
        A::ChannelCreate(_) => "Channel created".into(),
        A::ChatEditTitle(a) => format!("{who} renamed the chat to “{}”", a.title),
        A::ChatEditPhoto(_) => format!("{who} changed the photo"),
        A::ChatAddUser(_) | A::ChatJoinedByLink(_) | A::ChatJoinedByRequest => format!("{who} joined"),
        A::ChatDeleteUser(_) => format!("{who} left or was removed"),
        A::PinMessage => format!("{who} pinned a message"),
        A::PhoneCall(c) => match c.duration {
            Some(s) => format!("Call · {}:{:02}", s / 60, s % 60),
            None => "Missed call".into(),
        },
        A::ContactSignUp => format!("{who} joined Telegram"),
        A::SetMessagesTtl(t) if t.period == 0 => "Auto-delete is off".into(),
        A::SetMessagesTtl(t) => format!("Messages delete themselves after {}", secret::span(t.period)),
        _ => format!("{who} updated the chat"),
    }
}

fn entity(e: &tl::enums::MessageEntity) -> Option<Entity> {
    use tl::enums::MessageEntity as E;
    let (start, len, style) = match e {
        E::Bold(e) => (e.offset, e.length, Style::Bold),
        E::Italic(e) => (e.offset, e.length, Style::Italic),
        E::Underline(e) => (e.offset, e.length, Style::Underline),
        E::Strike(e) => (e.offset, e.length, Style::Strike),
        E::Code(e) => (e.offset, e.length, Style::Code),
        E::Pre(e) => (e.offset, e.length, Style::Code),
        E::Spoiler(e) => (e.offset, e.length, Style::Spoiler),
        E::Url(e) => (e.offset, e.length, Style::Link(None)),
        E::TextUrl(e) => (e.offset, e.length, Style::Link(Some(e.url.clone()))),
        _ => return None,
    };
    Some(Entity { start: start.try_into().ok()?, len: len.try_into().ok()?, style })
}

/// Media we can show, or a label for the kinds we cannot.
pub fn attachment(media: Media) -> Result<Attachment, String> {
    const ONCE: &str = "🔥 View-once media. Open it on your phone.";
    let pick = |thumbs: Vec<PhotoSize>, want: i32| {
        let side = |s: &PhotoSize| match s {
            PhotoSize::Size(s) => Some((s.width, s.height)),
            PhotoSize::Progressive(s) => Some((s.width, s.height)),
            PhotoSize::Cached(s) => Some((s.width, s.height)),
            _ => None,
        };
        // Smallest size that is big enough, otherwise the largest one.
        let mut sizes: Vec<_> = thumbs.into_iter().filter_map(|s| side(&s).map(|d| (d, s))).collect();
        sizes.sort_by_key(|((w, h), _)| w.max(h).to_owned());
        let i = sizes.iter().position(|((w, h), _)| *w.max(h) >= want).unwrap_or(sizes.len().saturating_sub(1));
        (i < sizes.len()).then(|| sizes.swap_remove(i))
    };
    let full = || Some(ImageSrc::Full(Source::Cloud(Arc::new(media.clone()))));
    let thumb = |thumbs, want| pick(thumbs, want).map(|(_, s)| ImageSrc::Size(s));
    let (mut moves, mut secs, mut size, mut wave) = (false, 0, 0, vec![]);
    let (kind, id, w, h, title, detail, image) = match &media {
        Media::Photo(p) => {
            if p.ttl_seconds().is_some() {
                return Err(ONCE.into());
            }
            let ((w, h), size) = pick(p.thumbs(), 700).ok_or("Photo expired")?;
            (MediaKind::Photo, p.id(), w, h, "Photo".into(), String::new(), Some(ImageSrc::Size(size)))
        }
        Media::Sticker(s) => {
            let d = &s.document;
            let (w, h) = d.resolution().unwrap_or((512, 512));
            size = d.size().unwrap_or(0);
            moves = matches!(d.mime_type(), Some("application/x-tgsticker" | "video/webm"));
            // Until it moves, or when it must not, the still thumbnail is shown.
            let image = if moves { thumb(d.thumbs(), 256) } else { full() };
            (MediaKind::Sticker, d.id(), w, h, s.emoji().to_string(), String::new(), image)
        }
        Media::Document(d) => {
            if d.raw.ttl_seconds.is_some() {
                return Err(ONCE.into());
            }
            if !matches!(d.raw.document, Some(tl::enums::Document::Document(_))) {
                return Err("File expired".into());
            }
            size = d.size().unwrap_or(0);
            let length = d.duration().unwrap_or(0.0).ceil() as i32;
            let detail = detail(length, size);
            let mime = d.mime_type().unwrap_or_default();
            let named = |fallback: &str| d.name().filter(|n| !n.is_empty()).unwrap_or(fallback).to_string();
            match d.resolution() {
                size if mime.starts_with("video/") => {
                    let (w, h) = size.unwrap_or((320, 180));
                    moves = d.is_animated();
                    secs = if moves { 0 } else { length.max(1) };
                    (MediaKind::Video, d.id(), w, h, if moves { "GIF" } else { "Video" }.into(), detail, thumb(d.thumbs(), 320))
                }
                // Pictures sent as files are still pictures.
                Some((w, h)) if mime.starts_with("image/") => {
                    let image = if size <= SMALL_FILE { full() } else { thumb(d.thumbs(), 320) };
                    (MediaKind::Photo, d.id(), w, h, named("Picture"), detail, image)
                }
                _ => {
                    secs = if d.raw.voice || mime.starts_with("audio/") { length.max(1) } else { 0 };
                    if d.raw.voice
                        && let Some(tl::enums::Document::Document(raw)) = &d.raw.document
                    {
                        let audio = raw.attributes.iter().find_map(|a| if let tl::enums::DocumentAttribute::Audio(a) = a { a.waveform.as_ref() } else { None });
                        wave = audio.map(|w| unpack_wave(w)).unwrap_or_default();
                    }
                    let title = if d.raw.voice { "Voice message".into() } else { named("File") };
                    (MediaKind::File, d.id(), 0, 0, title, detail, None)
                }
            }
        }
        Media::Poll(_) => return Err("📊 Poll".into()),
        Media::Contact(c) => return Err(format!("👤 {} {}", c.raw.first_name, c.raw.last_name)),
        Media::Geo(_) | Media::GeoLive(_) | Media::Venue(_) => return Err("📍 Location".into()),
        Media::Dice(d) => return Err(format!("{} {}", d.raw.emoticon, d.raw.value)),
        _ => return Err("Unsupported attachment".into()),
    };
    Ok(Attachment { kind, id, w: w.max(1), h: h.max(1), title, detail, image, media: Source::Cloud(Arc::new(media)), moves, secs, size, wave })
}

/// Pictures sent as files load by themselves up to this size.
const SMALL_FILE: usize = 6 << 20;

fn detail(secs: i32, size: usize) -> String {
    let length = if secs > 0 { format!("{} · ", length(secs)) } else { String::new() };
    format!("{length}{}", size_text(size))
}

pub fn length(secs: i32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The same for a file from a secret chat.
pub fn secret_attachment(f: &secret::File) -> Attachment {
    let kind = f.kind();
    let wave = if f.voice { unpack_wave(&f.wave) } else { vec![] };
    let source = Source::Secret(Arc::new(f.clone()));
    let size = f.size as usize;
    let thumb = (!f.thumb.is_empty()).then(|| ImageSrc::Here(Arc::new(f.thumb.clone())));
    let moves = f.looped || (kind == MediaKind::Sticker && f.mime != "image/webp");
    let plays = !moves && (kind == MediaKind::Video || f.voice || f.mime.starts_with("audio/"));
    let title = match kind {
        MediaKind::Photo => "Photo".into(),
        MediaKind::Sticker => String::new(),
        MediaKind::Video if moves => "GIF".into(),
        MediaKind::Video => "Video".into(),
        _ if f.voice => "Voice message".into(),
        _ if f.name.is_empty() => "File".into(),
        _ => f.name.clone(),
    };
    let still = matches!(kind, MediaKind::Photo) && size <= SMALL_FILE * 2 || kind == MediaKind::Sticker && !moves;
    Attachment {
        kind,
        id: f.id,
        w: f.w.max(1),
        h: f.h.max(1),
        title,
        detail: detail(if plays { f.secs } else { 0 }, size),
        image: if still { Some(ImageSrc::Full(source.clone())) } else { thumb },
        media: source,
        moves,
        secs: if plays { f.secs.max(1) } else { 0 },
        size,
        wave,
    }
}

/// A message from a secret chat.
pub fn secret_message(i: &secret::Item, all: &[secret::Item]) -> Msg {
    let n = &i.note;
    Msg {
        id: i.id,
        out: i.out,
        service: i.service,
        text: n.text.clone(),
        entities: n.entities.clone(),
        date: i.date,
        reply_to: n.reply.and_then(|r| all.iter().find(|a| a.note.random == r)).map(|a| a.id),
        media: n.file.as_ref().map(secret_attachment),
        ttl: n.ttl,
        ..Default::default()
    }
}

/// Name to save an attachment under.
pub fn file_name(a: &Attachment) -> String {
    let (name, voice) = match &a.media {
        Source::Cloud(m) => match &**m {
            Media::Document(d) => (d.name().unwrap_or_default().to_string(), d.raw.voice),
            _ => Default::default(),
        },
        Source::Secret(f) => (f.name.clone(), f.voice),
    };
    match a.kind {
        _ if !name.is_empty() => name,
        MediaKind::Photo => "photo.jpg".into(),
        MediaKind::Video => "video.mp4".into(),
        _ if voice => "voice.ogg".into(),
        _ => "file".into(),
    }
}

pub fn size_text(n: usize) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{} KB", n / 1024),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!(thousands(1234567), "1 234 567");
        assert_eq!(thousands(12), "12");
        assert_eq!(size_text(1536), "1 KB");
        assert_eq!(detail(75, 2048), "1:15 · 2 KB");
    }
}
