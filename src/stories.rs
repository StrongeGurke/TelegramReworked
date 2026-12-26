//! The stories of contacts and channels: fetch, watch, mark as seen.

use grammers_client::{Client, media::Media, tl};

use crate::{
    convert::{attachment, now},
    gfx::{Align, Font, rect},
    model::*,
    net::{Net, Res},
    ui::{Act, Ui},
    view::{BLACK, DIM, TEXT, WHITE, fade},
};

/// Stands for the playing story where a message id is expected.
pub const PLAYING: i32 = i32::MIN;

#[derive(Clone)]
pub struct Story {
    pub peer: ChatId,
    pub name: String,
    pub id: i32,
    pub date: i64,
    pub seen: bool,
    pub caption: String,
    pub media: Attachment,
}

impl Net {
    /// Everybody's current stories, unseen ones first.
    pub async fn stories(&self, c: &Client) -> Res {
        let ask = tl::functions::stories::GetAllStories { next: false, hidden: false, state: None };
        let tl::enums::stories::AllStories::Stories(all) = c.invoke(&ask).await? else { return Ok(()) };
        let chats = self.chats_of(c, all.users, all.chats).await;
        let mut list = vec![];
        for tl::enums::PeerStories::Stories(mut p) in all.peer_stories.into_iter().take(40) {
            let peer = grammers_session::types::PeerId::from(p.peer.clone()).bot_api_dialog_id_unchecked();
            let name = chats.iter().find(|c| c.id == peer).map(|c| c.name.clone()).unwrap_or_default();
            // Long lists come without their pictures: ask for this one in full.
            if p.stories.iter().any(|s| matches!(s, tl::enums::StoryItem::Skipped(_)))
                && let Ok(input) = self.peer(peer)
            {
                let full = c.invoke(&tl::functions::stories::GetPeerStories { peer: input.into() }).await?;
                let tl::enums::stories::PeerStories::Stories(full) = full;
                let tl::enums::PeerStories::Stories(full) = full.stories;
                p.stories = full.stories;
            }
            let read = p.max_read_id.unwrap_or(0);
            for s in p.stories {
                let tl::enums::StoryItem::Item(s) = s else { continue };
                let Some(Ok(media)) = Media::from_raw(s.media).map(attachment) else { continue };
                if s.expire_date as i64 > now() {
                    let caption = s.caption.unwrap_or_default();
                    list.push(Story { peer, name: name.clone(), id: s.id, date: s.date as i64, seen: s.id <= read, caption, media });
                }
            }
        }
        list.sort_by_key(|s| s.seen);
        self.send(Ev::Stories(list));
        Ok(())
    }

    /// Telegram counts who has seen a story, as official apps report it.
    pub async fn story_seen(&self, c: &Client, peer: ChatId, id: i32) -> Res {
        c.invoke(&tl::functions::stories::ReadStories { peer: self.peer(peer)?.into(), max_id: id }).await?;
        Ok(())
    }
}

impl Ui {
    /// Show this story, or close the viewer when there is none.
    pub fn show_story(&mut self, at: Option<usize>) {
        self.stop();
        self.story = at.filter(|i| *i < self.stories.len());
        let Some(s) = self.story.and_then(|i| self.stories.get_mut(i)) else { return };
        let (peer, id, new, a) = (s.peer, s.id, !s.seen, s.media.clone());
        s.seen = true;
        if a.secs > 0 {
            self.play_media(PLAYING, peer, 0, a);
        }
        if new {
            self.send(Cmd::StorySeen { peer, id });
        }
    }

    pub fn draw_story(&mut self) {
        let Some((i, s)) = self.story.and_then(|i| Some((i, self.stories.get(i)?.clone()))) else { return };
        let full = rect(0.0, 0.0, self.g.w, self.g.h);
        self.g.fill(full, 0.0, BLACK);
        // Left third goes back, the rest goes on.
        self.on(rect(0.0, 0.0, full.w / 3.0, full.h), Act::Story(i.checked_sub(1)));
        self.on(rect(full.w / 3.0, 0.0, full.w * 2.0 / 3.0, full.h), Act::Story(Some(i + 1)));
        let a = &s.media;
        let scale = ((full.w - 48.0) / a.w as f32).min((full.h - 170.0) / a.h as f32);
        let (w, h) = (a.w as f32 * scale, a.h as f32 * scale);
        let r = rect((full.w - w) / 2.0, 90.0 + (full.h - 170.0 - h) / 2.0, w, h);
        let key = a.id as u64 ^ 0x5709;
        if let Some(src) = a.image.clone().filter(|_| a.secs == 0) {
            self.want(key, &src, full.w.max(full.h), None);
        } else if let Some(src) = a.image.clone() {
            self.want(key, &src, 420.0, None);
        }
        self.picture(key, r, 14.0);
        if a.secs > 0 {
            self.draw_clip(a.id as u64 ^ 0x50f7, r, 14.0);
        }
        // One stripe for each story of the same author.
        let mine: Vec<usize> = (0..self.stories.len()).filter(|k| self.stories[*k].peer == s.peer).collect();
        let each = (w.max(240.0) - (mine.len() - 1) as f32 * 4.0) / mine.len() as f32;
        for (n, k) in mine.iter().enumerate() {
            let x = (full.w - w.max(240.0)) / 2.0 + n as f32 * (each + 4.0);
            self.g.fill(rect(x, 46.0, each, 3.0), 1.5, if *k <= i { WHITE } else { fade(WHITE, 0.25) });
        }
        let head = format!("{} · {} · {}/{}", s.name, crate::win::clock(s.date), i + 1, self.stories.len());
        self.g.label(&head, Font::Bold, rect(24.0, 56.0, full.w - 48.0, 24.0), Align::Center, TEXT);
        self.g.label(&s.caption.replace('\n', " "), Font::Body, rect(24.0, full.h - 76.0, full.w - 48.0, 22.0), Align::Center, DIM);
        self.pill(-61, rect(full.w / 2.0 - 60.0, full.h - 48.0, 120.0, 36.0), "Close", false, Act::Story(None));
    }
}
