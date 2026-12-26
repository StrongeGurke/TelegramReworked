//! What floats above everything else: menus, questions, photos and videos, and the lock.

use crate::{
    convert::length,
    gfx::{Align, Color, Font, metrics, rect},
    model::*,
    ui::*,
    vault::Toggle,
    view::*,
};

type Entry = (char, String, Act, Color);

impl Ui {
    fn entries(&self, of: MenuOf) -> Option<Vec<Entry>> {
        let mut out: Vec<Entry> = Vec::new();
        let mut add = |glyph, text: &str, act| out.push((glyph, text.into(), act, TEXT));
        match of {
            MenuOf::Msg(id) => {
                let m = &self.row(id)?.msg;
                let c = self.open_chat()?;
                let secret = c.kind == Kind::Secret;
                if c.can_send {
                    add('\u{e97a}', "Reply", Act::Reply(id));
                }
                if !m.text.is_empty() && !m.protected {
                    add('\u{e8c8}', "Copy text", Act::Copy(id));
                }
                if !m.protected && !m.service && !secret {
                    add('\u{e72a}', "Forward", Act::Forward(id));
                }
                if m.media.is_some() && !m.protected {
                    add('\u{e896}', "Save to Downloads", Act::Save(id));
                }
                if m.out && !m.text.is_empty() && !m.service && !secret {
                    add('\u{e70f}', "Edit", Act::Edit(id));
                }
                if !secret && !m.service && (c.admin || matches!(c.kind, Kind::User | Kind::Saved)) {
                    add('\u{e718}', "Pin", Act::PinMsg(id));
                }
                if m.out || c.can_send {
                    out.push(('\u{e74d}', "Delete".into(), Act::AskDelete(id), RED));
                }
            }
            MenuOf::Chat(id) => {
                let c = self.chat(id)?;
                let person = c.kind == Kind::User;
                if c.kind != Kind::Secret {
                    let tweak = |t| Act::Tweak(id, t);
                    if c.unread > 0 {
                        add('\u{e8c3}', "Mark as read", tweak(Tweak::Unread(false)))
                    } else {
                        add('\u{e715}', "Mark as unread", tweak(Tweak::Unread(true)))
                    }
                    add(if c.pinned { '\u{e77a}' } else { '\u{e718}' }, if c.pinned { "Unpin" } else { "Pin to the top" }, tweak(Tweak::Pin(!c.pinned)));
                    if c.muted {
                        add('\u{e767}', "Unmute", tweak(Tweak::Mute(0)))
                    } else {
                        add('\u{e74f}', "Mute", tweak(Tweak::Mute(i32::MAX)))
                    }
                    if c.can_send && matches!(c.kind, Kind::Group | Kind::Channel | Kind::Saved) {
                        add('\u{e9d2}', "New poll", Act::Ask(Ask::Poll(id, false)));
                    }
                    add('\u{e7b8}', if c.archived { "Take out of the archive" } else { "Archive" }, tweak(Tweak::Archive(!c.archived)));
                }
                if person && !c.bot {
                    add('\u{e72e}', "Start secret chat", Act::Secret(id));
                }
                let mut end = |glyph, text: &str, act| out.push((glyph, text.into(), act, RED));
                if person {
                    end('\u{e8f8}', "Block", Act::AskTweak(id, Tweak::Block(true)));
                }
                if matches!(c.kind, Kind::Group | Kind::Channel) && !c.left {
                    end('\u{f3b1}', "Leave", Act::AskTweak(id, Tweak::Leave { delete: false }));
                } else if !matches!(c.kind, Kind::Group | Kind::Channel | Kind::Saved) {
                    end('\u{e74d}', "Delete chat", Act::Ask(Ask::Delete(id)));
                }
            }
            MenuOf::Main => {
                for l in &self.logins {
                    let n = self.unread_of(l.id);
                    let name = match (&l.name[..], n) {
                        ("", _) if l.id == 0 => "New login".to_string(),
                        ("", _) => "Account".into(),
                        (name, 0) => name.into(),
                        (name, n) => format!("{name}  ({n})"),
                    };
                    add(if l.id == self.account { '\u{e73e}' } else { '\u{e77b}' }, &name, if l.id == self.account { Act::Tab(5) } else { Act::Use(l.id) });
                }
                add('\u{e710}', "Add account", Act::AddAccount);
                add('\u{e716}', "New group", Act::Ask(Ask::Group));
                add('\u{e789}', "New channel", Act::Ask(Ask::Channel));
                add('\u{e71b}', "Join with a link", Act::Ask(Ask::Join));
                add('\u{e72e}', if self.lock.set { "Lock" } else { "Set a passcode" }, if self.lock.set { Act::Lock } else { Act::Ask(Ask::Passcode) });
            }
        }
        Some(out)
    }

    pub fn draw_menu(&mut self) {
        let open = self.menu.is_some();
        let t = self.ease(14, 0, open as u8 as f32);
        if open {
            self.closing.0 = self.menu;
        } else if t == 0.0 {
            self.closing.0 = None;
        }
        let Some(Menu { of, x, y }) = self.closing.0 else { return };
        let Some(items) = self.entries(of).filter(|e| !e.is_empty()) else {
            self.menu = None;
            return;
        };
        self.live = open;
        let reactions = match of {
            MenuOf::Msg(id) if id > 0 && self.open.as_ref().is_some_and(|o| o.id < SECRET) => Some(id),
            _ => None,
        };
        let top = if reactions.is_some() { 54.0 } else { 7.0 };
        let (w, h) = (246.0, items.len() as f32 * 38.0 + top + 8.0);
        let r = rect(x.min(self.g.w - w - 12.0).max(8.0), y.min(self.g.h - h - 12.0).max(TITLE), w, h);
        self.on(rect(0.0, 0.0, self.g.w, self.g.h), Act::CloseMenu);
        let old = self.grow(t, 0.88, (x.clamp(r.x, r.right()), y.clamp(r.y, r.bottom())));
        self.g.fill(r, 22.0, BLACK);
        self.g.stroke(r, 22.0, EDGE);
        self.on(r, Act::Block);
        for (i, emoji) in ["👍", "❤", "😂", "🔥", "😢"].into_iter().enumerate() {
            let Some(id) = reactions else { break };
            let b = rect(r.x + 12.0 + i as f32 * 45.0, r.y + 9.0, 42.0, 38.0);
            let act = Act::React(id, emoji);
            let t = self.glow(-40 - i as i64, &act);
            self.g.fill(b, 19.0, fade(RAISED, t));
            // Presentation selector: show the colour glyph.
            let scaled = self.g.unscaled((b.x + b.w / 2.0, b.y + b.h / 2.0));
            self.g.label(&format!("{emoji}\u{fe0f}"), Font::Title, b, Align::Center, TEXT);
            self.g.unpose(scaled);
            self.on(b, act);
        }
        for (i, (glyph, text, act, color)) in items.into_iter().enumerate() {
            let b = rect(r.x + 7.0, r.y + top + i as f32 * 38.0, w - 14.0, 37.0);
            let t = self.glow(-50 - i as i64, &act);
            self.g.fill(b, 15.0, fade(RAISED, t));
            let scaled = self.g.unscaled((b.x, b.y + b.h / 2.0));
            self.g.icon(glyph, Font::Icon, rect(b.x + 6.0, b.y, 34.0, b.h), color);
            self.g.label(&text, Font::Body, rect(b.x + 46.0, b.y, b.w - 50.0, b.h), Align::Left, color);
            self.g.unpose(scaled);
            self.on(b, act);
        }
        self.leave(old);
        self.live = true;
    }

    // -------------------------------------------------------- questions

    pub fn draw_sheet(&mut self) {
        let Some(s) = &self.sheet else {
            self.eased.remove(&(20, 0));
            return;
        };
        let (title, body, fields, go, or, problem) = (s.title, s.body.clone(), s.fields.clone(), s.go, s.or.clone(), s.problem.clone());
        let t = self.ease(20, 0, 1.0);
        let full = rect(0.0, 0.0, self.g.w, self.g.h);
        self.g.fill(full, 0.0, fade(0xb8000000, t));
        self.on(full, Act::CloseSheet);
        let w = (full.w - 32.0).min(400.0);
        let text = |ui: &Self, s: &str, font| ui.g.layout(&s.encode_utf16().collect::<Vec<_>>(), font, w - 48.0);
        let about = text(self, &body, Font::Body);
        let wrong = text(self, &problem, Font::Body);
        let about_h = metrics(&about).height;
        let wrong_h = if problem.is_empty() { 0.0 } else { metrics(&wrong).height + 12.0 };
        let danger = fields.is_empty();
        let h = 24.0 + 34.0 + about_h + 18.0 + fields.len() as f32 * 56.0 + wrong_h + if or.is_some() { 54.0 } else { 0.0 } + 46.0 + 24.0;
        let r = rect((full.w - w) / 2.0, ((full.h - h) / 2.0).max(TITLE), w, h);
        let old = self.grow(t, 0.92, (full.w / 2.0, full.h / 2.0));
        self.g.shadow(r, 28.0, 24.0);
        self.g.fill(r, 28.0, BLACK);
        self.g.stroke(r, 28.0, EDGE);
        self.on(r, Act::Block);
        let x = r.x + 24.0;
        let w = w - 48.0;
        let mut y = r.y + 24.0;
        self.g.label(title, Font::Title, rect(x, y, w, 26.0), Align::Left, TEXT);
        y += 34.0;
        self.g.text(&about, x, y, DIM);
        y += about_h + 18.0;
        for (f, (hint, mask)) in SHEET_FIELDS.into_iter().zip(fields) {
            self.boxed_field(f, rect(x, y, w, 46.0), hint, mask);
            y += 56.0;
        }
        if !problem.is_empty() {
            self.g.text(&wrong, x, y - 2.0, PROBLEM);
            y += wrong_h;
        }
        if let Some((label, act)) = or {
            self.pill(-68, rect(x, y, w, 46.0), label, !danger, act);
            y += 54.0;
        }
        let half = (w - 10.0) / 2.0;
        self.pill(-69, rect(x, y, half, 46.0), "Cancel", false, Act::CloseSheet);
        self.pill(-67, rect(x + half + 10.0, y, half, 46.0), go, true, Act::SheetGo);
        self.leave(old);
    }

    // -------------------------------------------------------- photos and videos

    pub fn draw_viewer(&mut self) {
        let open = self.viewer.is_some();
        let t = self.ease(15, 0, open as u8 as f32);
        if open {
            self.closing.1 = self.viewer;
        } else if t == 0.0 {
            self.closing.1 = None;
        }
        let Some(id) = self.closing.1 else { return };
        self.live = open;
        let chat = self.open.as_ref().map_or(0, |o| o.id);
        let Some((a, protected)) = self.row(id).and_then(|r| r.msg.media.clone().map(|a| (a, r.msg.protected))) else {
            (self.viewer, self.closing.1, self.live) = (None, None, true);
            return;
        };
        let full = rect(0.0, 0.0, self.g.w, self.g.h);
        self.g.fill(full, 0.0, fade(0xf2000000, t));
        self.on(full, Act::CloseView);
        let s = ((full.w - 48.0) / a.w as f32).min((full.h - 150.0) / a.h as f32);
        let (w, h) = (a.w as f32 * s, a.h as f32 * s);
        let r = rect((full.w - w) / 2.0, 70.0 + (full.h - 150.0 - h) / 2.0, w, h);
        let old = self.grow(t, 0.92, (full.w / 2.0, full.h / 2.0));
        let film = a.kind == MediaKind::Video;
        let big = a.id as u64 ^ 0xb16;
        if open && !film {
            self.want(big, &ImageSrc::Full(a.media.clone()), full.w.max(full.h), Some((chat, id)));
        }
        // The small version stands in until the large one arrives.
        if film || !matches!(self.pictures.get(&big), Some(Picture::Ready { .. })) || self.eased.get(&(2, big as i64)).is_none_or(|t| t.at < 1.0) {
            self.picture(a.id as u64, r, 14.0);
        }
        self.picture(big, r, 14.0);
        let middle = rect(full.w / 2.0 - 36.0, r.y + r.h / 2.0 - 36.0, 72.0, 72.0);
        if film && a.moves {
            self.want_clip(chat, id, &a, 420.0);
            self.draw_clip(a.id as u64, r, 14.0);
        } else if film {
            let key = self.playing.as_ref().filter(|p| p.id == id).map(|p| p.key);
            let shown = key.is_some_and(|k| self.draw_clip(k, r, 14.0));
            if key.is_none() {
                let act = Act::Play(id);
                let near = self.glow(-31, &act);
                self.g.fill(middle, 36.0, mix(0xb0000000, 0xe0202024, near));
                self.g.icon('\u{e768}', Font::IconBig, middle, WHITE);
                self.on(middle, act);
            } else if !shown && key.is_some_and(|k| matches!(self.clips.get(&k), Some(Moving::Loading))) {
                let tag = rect(full.w / 2.0 - 50.0, r.y + r.h / 2.0 - 16.0, 100.0, 32.0);
                self.g.fill(tag, 16.0, 0xb0000000);
                self.g.label("Loading…", Font::Body, tag, Align::Center, WHITE);
            }
            let at = key.map_or(0.0, |k| self.clip_at(k));
            let bar = rect(full.w / 2.0 - 150.0, full.h - 72.0, 300.0, 3.0);
            self.g.fill(bar, 1.5, RAISED);
            self.g.fill(rect(bar.x, bar.y, (bar.w * at / a.secs as f32).clamp(3.0, bar.w), 3.0), 1.5, WHITE);
            self.g.label(&length(at as i32), Font::Caption, rect(bar.x - 60.0, bar.y - 8.0, 50.0, 18.0), Align::Right, DIM);
            self.g.label(&length(a.secs), Font::Caption, rect(bar.right() + 10.0, bar.y - 8.0, 50.0, 18.0), Align::Left, DIM);
        }
        if !protected {
            self.pill(-60, rect(full.w / 2.0 - 70.0, full.h - 58.0, 140.0, 40.0), "Save", false, Act::Save(id));
        }
        self.leave(old);
        self.live = true;
    }

    /// Draw the current picture of something that moves. Returns whether there is one.
    pub fn draw_clip(&mut self, key: u64, r: crate::gfx::Rect, radius: f32) -> bool {
        let Some(Moving::Ready { image, used, .. }) = self.clips.get_mut(&key) else { return false };
        if *used + 2 < self.frame {
            // It has been out of sight and starts moving again now.
            self.dirty = true;
        }
        *used = self.frame;
        match image {
            Some(i) => self.g.image(i, r, radius),
            None => self.dirty = true,
        }
        image.is_some()
    }

    pub fn clip_at(&self, key: u64) -> f32 {
        if let Some(Moving::Ready { clip, .. }) = self.clips.get(&key) { clip.at() } else { 0.0 }
    }

    // -------------------------------------------------------- lock

    pub fn draw_lock(&mut self) {
        let (w, h) = (self.g.w, self.g.h);
        let cw = (w - 48.0).min(340.0);
        let x = (w - cw) / 2.0;
        let y = h / 2.0 - 150.0;
        self.g.icon('\u{e72e}', Font::IconBig, rect(x, y, cw, 48.0), TEXT);
        self.g.label("Locked", Font::Title, rect(x, y + 54.0, cw, 26.0), Align::Center, TEXT);
        let (text, color) = match () {
            _ if self.lock.wrong => ("That was not it", PROBLEM),
            _ if self.settings.on(Toggle::WipeOnFail) => ("Ten wrong tries wipe everything on this PC", DIM),
            _ => ("Enter your passcode", DIM),
        };
        self.g.label(text, Font::Body, rect(x, y + 84.0, cw, 24.0), Align::Center, color);
        self.boxed_field(Field::First, rect(x, y + 124.0, cw, 46.0), "Passcode", true);
        self.pill(9, rect(x, y + 182.0, cw, 46.0), if self.busy { "One moment…" } else { "Unlock" }, true, Act::Submit);
        self.g.label(
            "Forgot it? Uninstalling the app wipes it. Then log in again.",
            Font::Caption,
            rect(x - 40.0, y + 242.0, cw + 80.0, 18.0),
            Align::Center,
            FAINT,
        );
    }
}
