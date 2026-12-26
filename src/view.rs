//! Everything you see. Immediate-mode drawing on pure black: lit pixels are
//! the only pixels that cost power on an OLED panel.

use std::time::Instant;

use grammers_client::media::ChatPhoto;
use qrcodegen::{QrCode, QrCodeEcc};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;

use crate::{
    convert::{length, now, preview},
    gfx::{self, Align, Color, Font, Rect, metrics, rect},
    model::*,
    motion::{Motion, QUICK, SCROLL, SMOOTH, Spring, ease_out},
    secret,
    ui::*,
    vault::{Toggle, built_in_key},
    win,
};

pub const TEXT: Color = 0xffffffff;
pub const DIM: Color = 0xffa1a1a8;
pub const FAINT: Color = 0xff6c6c74;
pub const LINE: Color = 0x17ffffff;
pub const CARD: Color = 0xff0c0c0d;
/// Around everything that floats.
pub const EDGE: Color = 0x29ffffff;
pub type Undo = (bool, windows_numerics::Matrix3x2);
pub const RAISED: Color = 0xff1c1c1f;
pub const WHITE: Color = 0xffffffff;
pub const BLACK: Color = 0xff000000;
pub const GREEN: Color = 0xff32d74b;
pub const AMBER: Color = 0xffffb340;
pub const RED: Color = 0xffff453a;
/// Text about something that went wrong.
pub const PROBLEM: Color = 0xffff8a80;

pub const TITLE: f32 = 50.0;
/// Larger GIFs wait for a click.
const BY_ITSELF: usize = 24 << 20;
const HEADER: f32 = 60.0;

pub fn fade(c: Color, a: f32) -> Color {
    let alpha = (c >> 24) as f32 * a.clamp(0.0, 1.0);
    (alpha as u32) << 24 | c & 0xffffff
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let f = |s: u32| ((a >> s & 255) as f32 * (1.0 - t) + (b >> s & 255) as f32 * t) as u32;
    f(24) << 24 | f(16) << 16 | f(8) << 8 | f(0)
}

impl Ui {
    pub fn start_frame(&mut self) {
        self.g.begin();
        let now = Instant::now();
        // After an idle period the first step must be small, not a jump.
        self.dt = if self.animating { (now - self.last_frame).as_secs_f32().min(0.05) } else { 1.0 / 120.0 };
        self.last_frame = now;
        self.frame += 1;
        (self.animating, self.dirty, self.live) = (false, false, true);
        self.hits.clear();
    }

    /// Draw one frame. `Ok(false)` when the window is fully covered.
    pub fn draw(&mut self) -> windows::core::Result<bool> {
        self.start_frame();
        let (w, h) = (self.g.w, self.g.h);

        self.run_clips();
        if !self.recording() || self.show_settings || self.show_info {
            self.hush();
        }
        let place = match &self.screen {
            _ if self.lock.on => 9,
            Screen::Main => 1,
            Screen::Api => 2,
            Screen::Loading => 3,
            Screen::Qr(_) => 4,
            Screen::Phone => 5,
            Screen::SetupCode => 6,
            Screen::Code => 7,
            Screen::Password(_) => 8,
        };
        let t = self.enter(0, place);
        let old = self.arrive(t, (0.0, 14.0));
        if self.lock.on {
            self.draw_lock();
        } else if self.screen == Screen::Main {
            let side = self.sidebar();
            if side > 0.0 {
                self.draw_sidebar(rect(0.0, TITLE, side, h - TITLE));
            }
            if side < w {
                let pane = rect(side, TITLE, w - side, h - TITLE);
                if !self.compact() {
                    self.g.fill(rect(side, TITLE, 1.0, h - TITLE), 0.0, LINE);
                }
                let compact = self.compact();
                let what = match &self.open {
                    _ if self.show_settings => 1,
                    // A page of its own, but still about this chat.
                    Some(o) if self.show_info => o.id ^ 1 << 60,
                    Some(o) => o.id,
                    None => 0,
                };
                let t = self.enter(1, what);
                // In a narrow window a chat slides in like a page.
                let old = self.arrive(t, (if compact { 48.0 } else { 14.0 }, 0.0));
                if self.show_settings {
                    self.draw_settings(pane);
                } else if self.show_info && self.open.is_some() {
                    self.draw_info(pane);
                } else if self.open.is_some() {
                    self.draw_chat(pane);
                } else {
                    self.g.icon('\u{e8bd}', Font::IconBig, rect(pane.x, pane.y, pane.w, pane.h - 60.0), FAINT);
                    self.g.label("Pick a chat to start reading", Font::Body, rect(pane.x, pane.y + 20.0, pane.w, pane.h - 40.0), Align::Center, FAINT);
                }
                self.leave(old);
            }
            self.draw_menu();
        } else {
            self.draw_login();
        }
        self.leave(old);
        if !self.lock.on {
            self.draw_viewer();
            self.draw_story();
            self.draw_sheet();
        }
        self.draw_window_buttons();
        self.draw_island();

        // Things may have moved under a resting mouse.
        let hover = self.hit(self.mouse.0, self.mouse.1).cloned();
        if hover != self.hover {
            self.hover = hover;
            self.dirty = true;
        }
        self.g.end()
    }

    /// Move a named value between 0 and 1; keeps frames coming until it arrives.
    pub fn ease(&mut self, kind: u8, id: i64, to: f32) -> f32 {
        self.travel(kind, id, to, false)
    }

    /// The same with a little overshoot, for things that pop.
    fn pop(&mut self, kind: u8, id: i64, to: f32) -> f32 {
        self.travel(kind, id, to, true)
    }

    fn travel(&mut self, kind: u8, id: i64, to: f32, bounce: bool) -> f32 {
        if self.motion == Motion::Off || (bounce && self.motion == Motion::Calm) {
            // Remember it, in case animations are turned on later.
            _ = if to == 0.0 { self.eased.remove(&(kind, id)) } else { self.eased.insert((kind, id), Spring::rest(to)) };
            return to;
        }
        let mut s = self.eased.get(&(kind, id)).copied().unwrap_or_default();
        self.animating |= if bounce { s.bounce(to, self.dt, 0.002) } else { s.glide(to, self.dt, QUICK, 0.002) };
        _ = if s.at == 0.0 && to == 0.0 { self.eased.remove(&(kind, id)) } else { self.eased.insert((kind, id), s) };
        s.at
    }

    /// Follow a size or position. Appears in place, then glides whenever it changes.
    pub fn follow(&mut self, id: i64, to: f32) -> f32 {
        let mut s = self.eased.get(&(0, id)).copied().unwrap_or(Spring::rest(to));
        if self.motion == Motion::Full {
            self.animating |= s.glide(to, self.dt, SMOOTH, 0.05);
        } else {
            s = Spring::rest(to);
        }
        self.eased.insert((0, id), s);
        s.at
    }

    /// The same with a swing at the end.
    pub fn swing(&mut self, id: i64, to: f32) -> f32 {
        let mut s = self.eased.get(&(18, id)).copied().unwrap_or(Spring::rest(to));
        if self.motion == Motion::Full {
            self.animating |= s.bounce(to, self.dt, 0.05);
        } else {
            s = Spring::rest(to);
        }
        self.eased.insert((18, id), s);
        s.at
    }

    pub fn card(&self, r: Rect) {
        self.g.fill(r, 22.0, CARD);
        self.g.stroke(r, 22.0, LINE);
    }

    /// Shows where you are in a list, brighter while it moves.
    pub fn thumb(&mut self, id: i64, view: Rect, at: f32, to: f32, max: f32) {
        let t = self.ease(19, id, ((at - to).abs() > 0.5) as u8 as f32);
        if max > 0.0 {
            let h = (view.h * view.h / (view.h + max)).max(36.0);
            let r = rect(view.right() - 7.0, view.y + 4.0 + at.clamp(0.0, max) / max * (view.h - h - 8.0), 3.0, h);
            self.g.fill(r, 1.5, fade(TEXT, 0.1 + 0.3 * t));
        }
    }

    /// How far an area has faded in since it started showing `what`.
    pub fn enter(&mut self, area: usize, what: i64) -> f32 {
        let (now, s) = &mut self.views[area];
        if *now != what {
            (*now, *s) = (what, Spring::default());
        }
        if self.motion == Motion::Off {
            *s = Spring::rest(1.0);
        }
        self.animating |= s.glide(1.0, self.dt, SCROLL, 0.002);
        s.at
    }

    /// Fade by `t` and slide in from an offset. Undo with `leave`.
    pub fn arrive(&mut self, t: f32, (dx, dy): (f32, f32)) -> Undo {
        let faded = self.g.fade(t);
        let k = if self.motion == Motion::Full { 1.0 - t } else { 0.0 };
        (faded, self.g.pose(1.0, (0.0, 0.0), (self.g.snap(dx * k), self.g.snap(dy * k))))
    }

    /// Fade by `t` and grow out of a point. Undo with `leave`.
    pub fn grow(&mut self, t: f32, from: f32, at: (f32, f32)) -> Undo {
        let faded = self.g.fade(t);
        let scale = if self.motion == Motion::Full { from + (1.0 - from) * t } else { 1.0 };
        (faded, self.g.pose(scale, at, (0.0, 0.0)))
    }

    pub fn leave(&mut self, (faded, pose): Undo) {
        self.g.unpose(pose);
        self.g.unfade(faded);
    }

    /// Buttons come closer under the mouse (`t`) and give way while held down.
    pub fn press(&mut self, id: i64, r: Rect, act: &Act, t: f32) -> Undo {
        let held = self.pressed.as_ref() == Some(act) && self.hot(act);
        let held = self.ease(10, id, held as u8 as f32);
        // Small ones need more to be noticed.
        let k = if self.motion == Motion::Full { (36.0 / r.w).clamp(0.3, 1.0) } else { 0.0 };
        (false, self.g.pose(1.0 + k * (0.05 * t - 0.1 * held), (r.x + r.w / 2.0, r.y + r.h / 2.0), (0.0, 0.0)))
    }

    /// How far below its place something still is, `i` steps into a cascade that started at `since`.
    pub fn rise(&mut self, since: Instant, i: usize) -> f32 {
        let t = (since.elapsed().as_secs_f32() - 0.03 * i.min(14) as f32) / 0.55;
        if t >= 1.0 || self.motion != Motion::Full {
            return 0.0;
        }
        self.animating = true;
        self.g.snap(26.0 * (1.0 - ease_out(t)))
    }

    pub fn hot(&self, act: &Act) -> bool {
        self.hover.as_ref() == Some(act)
    }

    pub fn on(&mut self, r: Rect, act: Act) {
        if self.live {
            self.hits.push((r, act));
        }
    }

    /// Hover amount for a control, animated.
    pub fn glow(&mut self, id: i64, act: &Act) -> f32 {
        let to = self.hot(act) as u8 as f32;
        self.ease(1, id, to)
    }

    pub fn pill(&mut self, id: i64, r: Rect, text: &str, primary: bool, act: Act) {
        let t = self.glow(id, &act);
        let (bg, fg) = if primary { (mix(WHITE, 0xffdcdce0, t), BLACK) } else { (mix(RAISED, 0xff2f2f33, t), TEXT) };
        let old = self.press(id, r, &act, t);
        self.g.fill(r, r.h / 2.0, bg);
        self.g.label(text, Font::Bold, r, Align::Center, fg);
        self.leave(old);
        self.on(r, act);
    }

    pub fn round(&mut self, id: i64, r: Rect, glyph: char, act: Act) {
        let t = self.glow(id, &act);
        let old = self.press(id, r, &act, t);
        self.g.fill(r, r.h / 2.0, fade(RAISED, t));
        self.g.icon(glyph, Font::Icon, r, mix(DIM, TEXT, t));
        self.leave(old);
        self.on(r, act);
    }

    // -------------------------------------------------------- window chrome

    fn draw_window_buttons(&mut self) {
        let w = self.g.w;
        for (i, (act, glyph)) in [(Act::Close, '\u{e8bb}'), (Act::Maximize, '\u{e922}'), (Act::Minimize, '\u{e921}')].into_iter().enumerate() {
            let id = -(i as i64) - 1;
            let r = rect(w - 43.0 - 38.0 * i as f32, 8.0, 34.0, 34.0);
            let t = self.glow(id, &act);
            let old = self.press(id, r, &act, t);
            self.g.fill(r, 17.0, fade(if i == 0 { RED } else { 0xff222225 }, t));
            self.g.icon(glyph, Font::IconSmall, r, mix(DIM, WHITE, t));
            self.leave(old);
            // The corner of the screen counts as well.
            let edge = if i == 0 { w } else { r.right() + 2.0 };
            self.on(rect(r.x - 2.0, 0.0, edge - r.x + 2.0, 44.0), act);
        }
    }

    fn draw_island(&mut self) {
        let (dot, idle) = match self.link {
            // Not even a number.
            _ if self.lock.on => (FAINT, "Locked".to_string()),
            Link::Online => {
                let unread = self.unread();
                (GREEN, if unread > 0 { format!("{unread} unread") } else { "Connected".into() })
            }
            Link::Connecting => (AMBER, "Connecting".into()),
            Link::Offline => (FAINT, "Offline".into()),
        };
        let toast = self.toast.clone();
        let room = self.g.w - 24.0;
        // In a narrow window the popup drops below the window buttons.
        let low = toast.as_ref().is_some_and(|t| (self.g.w + self.toast_size(t, room).0) / 2.0 > self.g.w - 142.0);
        let y = 10.0 + 34.0 * self.ease(8, 0, low as u8 as f32);
        let mut face = std::mem::take(&mut self.island);
        self.paint_island(&mut face, toast, Some((dot, &idle)), (12.0, room, 0.5), y);
        self.island = face;
    }

    fn toast_size(&self, t: &Toast, room: f32) -> (f32, f32) {
        let text = [(&t.over, Font::CaptionBold), (&t.title, Font::Title), (&t.body, Font::Body)].map(|(s, f)| self.g.width(s, f));
        let text = text.into_iter().fold(0.0, f32::max).clamp(90.0, 330.0);
        let button = t.button.as_ref().map_or(0.0, |(l, _)| self.g.width(l, Font::Bold) + 46.0);
        let h = [56.0, 56.0, 72.0, 96.0][t.lines()];
        // Picture, text, button and the round close button.
        ((h - 14.0 + 14.0 + text + 14.0 + button + 54.0).min(room), h)
    }

    /// One island, in the window or on the desktop. It changes its size with a little swing
    /// while the old contents make way for the new ones. `x`: left edge, width, and where
    /// in there it sits, from 0 to 1.
    pub fn paint_island(&mut self, f: &mut Face, want: Option<Toast>, idle: Option<(Color, &str)>, (x, room, spot): (f32, f32, f32), y: f32) {
        let same = match (&f.now, &want) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        let old = std::mem::replace(&mut f.now, want);
        if !same {
            (f.was, f.blend) = (old, Spring::default());
        }
        let size = |ui: &Self, t: &Option<Toast>| match (t, idle) {
            (Some(t), _) => ui.toast_size(t, room),
            (None, Some((_, text))) => (ui.g.width(text, Font::CaptionBold) + 40.0, 30.0),
            (None, None) => (110.0, 32.0),
        };
        let to = size(self, &f.now);
        for (s, to) in f.size.iter_mut().zip([to.0, to.1]) {
            match self.motion {
                Motion::Full => self.animating |= s.bounce(to, self.dt, 0.1),
                _ => *s = Spring::rest(to),
            }
        }
        if self.motion == Motion::Off {
            f.blend = Spring::rest(1.0);
        }
        self.animating |= f.blend.glide(1.0, self.dt, QUICK, 0.002);

        let (w, h) = (f.size[0].at.max(30.0), f.size[1].at.max(24.0));
        let r = rect(x + (room - w) * spot, y, w, h);
        let radius = (h / 2.0).min(36.0);
        if h > 40.0 {
            self.g.shadow(r, radius, 24.0);
        }
        self.g.fill(r, radius, BLACK);
        self.g.stroke(r, radius, EDGE);
        f.at = r;
        // A message opens wherever it is clicked.
        let act = f.now.as_ref().filter(|t| t.chat.is_some()).and_then(|t| t.button.clone());
        self.on(r, act.map_or(Act::Block, |(_, act)| act));
        self.g.clip(r.inset(1.0));
        let middle = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let t = f.blend.at;
        for (what, shown, live) in [(&f.was, (1.0 - t) * (1.0 - t), false), (&f.now, t, true)] {
            if shown < 0.01 {
                continue;
            }
            self.live = live;
            let (w, h) = size(self, what);
            let area = rect(middle.0 - w / 2.0, middle.1 - h / 2.0, w, h);
            let old = self.grow(shown, 0.94, middle);
            match (what, idle) {
                (Some(t), _) => self.draw_toast(t, area),
                (None, Some((dot, text))) => {
                    self.g.fill(rect(area.x + 13.0, area.y + area.h / 2.0 - 3.5, 7.0, 7.0), 3.5, dot);
                    self.g.label(text, Font::CaptionBold, rect(area.x + 27.0, area.y, area.w - 26.0, area.h), Align::Left, TEXT);
                }
                _ => {}
            }
            self.leave(old);
        }
        self.live = true;
        if t == 1.0 {
            f.was = None;
        }
        self.g.unclip();
    }

    fn draw_toast(&mut self, t: &Toast, r: Rect) {
        let d = r.h - 28.0;
        let icon = rect(r.x + 14.0, r.y + 14.0, d, d);
        match &t.chat {
            Some(c) => self.avatar(c, icon),
            None => {
                self.g.fill(icon, d / 2.0, RAISED);
                self.g.icon(t.icon, if d > 60.0 { Font::IconBig } else { Font::Icon }, icon, TEXT);
            }
        }
        let close = rect(r.right() - 48.0, r.y + r.h / 2.0 - 17.0, 34.0, 34.0);
        let mut right = close.x;
        if let Some((label, act)) = &t.button {
            let w = self.g.width(label, Font::Bold) + 36.0;
            let b = rect(close.x - 10.0 - w, r.y + r.h / 2.0 - 19.0, w, 38.0);
            self.pill(-10, b, label, true, act.clone());
            right = b.x;
        }
        let x = icon.right() + 14.0;
        let lines = [(&t.over, Font::CaptionBold, DIM, 18.0), (&t.title, Font::Title, WHITE, 24.0), (&t.body, Font::Body, DIM, 21.0)];
        let lines = lines.into_iter().filter(|l| !l.0.is_empty());
        let mut y = r.y + (r.h - lines.clone().map(|l| l.3).sum::<f32>()) / 2.0;
        for (text, font, color, h) in lines {
            self.g.label(text, font, rect(x, y, right - x - 14.0, h), Align::Left, color);
            y += h;
        }
        let hot = self.glow(-11, &Act::CloseIsland);
        let old = self.press(-11, close, &Act::CloseIsland, hot);
        self.g.fill(close, 17.0, mix(RAISED, 0xff333338, hot));
        self.g.icon('\u{e8bb}', Font::IconSmall, close, mix(DIM, WHITE, hot));
        self.leave(old);
        self.on(close, Act::CloseIsland);
        if let Some(p) = t.percent {
            let bar = rect(r.x + 30.0, r.bottom() - 7.0, r.w - 60.0, 3.0);
            let shown = self.follow(4, p as f32) / 100.0;
            self.g.fill(bar, 1.5, RAISED);
            self.g.fill(rect(bar.x, bar.y, (bar.w * shown).max(3.0), 3.0), 1.5, WHITE);
        }
    }

    // -------------------------------------------------------- shared pieces

    pub fn avatar(&mut self, c: &Chat, r: Rect) {
        self.face(c.photo.as_ref(), c.id, &c.name, c.kind == Kind::Saved, r);
    }

    pub fn face(&mut self, photo: Option<&ChatPhoto>, id: i64, name: &str, saved: bool, r: Rect) {
        let radius = r.w / 2.0;
        if let Some(p) = photo.filter(|_| self.settings.on(Toggle::Avatars)) {
            // The large one in the island is a picture of its own.
            let (key, side) = if r.w > 60.0 { (Self::avatar_key(p) ^ 0xb16, 84.0) } else { (Self::avatar_key(p), 56.0) };
            self.want(key, &ImageSrc::Avatar(p.clone()), side, None);
            if self.picture(key, r, radius) {
                return;
            }
        }
        const TINTS: [Color; 6] = [0xff2b3a55, 0xff3a2b4f, 0xff234238, 0xff4a3326, 0xff45273a, 0xff2c3f48];
        self.g.fill(r, radius, TINTS[id.unsigned_abs() as usize % TINTS.len()]);
        if saved {
            return self.g.icon('\u{e734}', Font::Icon, r, TEXT);
        }
        let initials: String = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).collect();
        let font = match r.w {
            60.0.. => Font::Huge,
            44.0.. => Font::Title,
            _ => Font::Bold,
        };
        self.g.label(&initials.to_uppercase(), font, r, Align::Center, TEXT);
    }

    pub fn picture(&mut self, key: u64, r: Rect, radius: f32) -> bool {
        let shown = self.ease(2, key as i64, matches!(self.pictures.get(&key), Some(Picture::Ready { .. })) as u8 as f32);
        let Some(Picture::Ready { image, used, .. }) = self.pictures.get_mut(&key) else { return false };
        *used = self.frame;
        let alpha = self.g.alpha;
        self.g.alpha = alpha * shown;
        self.g.image(image, r, radius);
        self.g.alpha = alpha;
        shown > 0.5
    }

    /// Text field contents: selection, text, caret. The caller draws the box.
    fn field(&mut self, f: Field, r: Rect, hint: &str, mask: bool) {
        self.on(r, Act::Focus(f));
        let focused = self.focus == Some(f) && self.focused;
        let e = &mut self.edits[f as usize];
        let bullets;
        let text = if mask {
            bullets = vec![0x2022; e.text.len()];
            &bullets
        } else {
            &e.text
        };
        let font = if f == Field::Composer { Font::Msg } else { Font::Body };
        let l = self.g.layout(text, font, if e.multiline { r.w } else { 1e5 });
        let c = gfx::caret_rect(&l, e.caret);
        let m = metrics(&l);
        self.g.clip(r);
        let (ox, oy) = if e.multiline {
            let limit = (m.height - r.h).max(0.0);
            e.scroll = e.scroll.min(c.y).max(c.bottom() - r.h).clamp(0.0, limit);
            (r.x, r.y - e.scroll)
        } else {
            e.scroll = e.scroll.min(c.x).max(c.x + 2.0 - r.w).max(0.0);
            (r.x - e.scroll, r.y + (r.h - m.height) / 2.0)
        };
        let (a, b) = e.selection();
        if a != b {
            for s in gfx::range_rects(&l, a as u32, (b - a) as u32) {
                self.g.fill(rect(ox + s.x, oy + s.y, s.w.max(3.0), s.h), 3.0, 0xff2f5d8c);
            }
        }
        if e.text.is_empty() {
            self.g.label(hint, font, rect(r.x, oy, r.w, m.height), Align::Left, FAINT);
        }
        self.g.text(&l, ox, oy, TEXT);
        // A steady caret: blinking would wake the CPU twice a second.
        if focused {
            self.caret = (ox + c.x, oy + c.y);
            self.g.fill(rect(ox + c.x, oy + c.y + 1.0, 1.5, c.h - 2.0), 0.7, WHITE);
        }
        e.view = Some((l, ox, oy));
        self.g.unclip();
    }

    pub fn boxed_field(&mut self, f: Field, r: Rect, hint: &str, mask: bool) {
        let t = self.ease(3, f as i64, (self.focus == Some(f)) as u8 as f32);
        self.g.fill(r, 14.0, CARD);
        self.g.stroke(r, 14.0, mix(LINE, 0x66ffffff, t));
        self.field(f, rect(r.x + 16.0, r.y, r.w - 32.0, r.h), hint, mask);
    }

    // -------------------------------------------------------- login

    fn draw_login(&mut self) {
        let (w, h) = (self.g.w, self.g.h);
        let cw = (w - 48.0).min(380.0);
        let x = (w - cw) / 2.0;
        let line = |ui: &Self, y: f32, text: &str, font, color| ui.g.label(text, font, rect(x - 40.0, y, cw + 80.0, 24.0), Align::Center, color);
        let busy = self.busy;
        let go = if busy { "One moment…" } else { "Continue" };
        if self.has_accounts() {
            self.pill(10, rect(16.0, TITLE + 4.0, 100.0, 36.0), "Cancel", false, Act::DropLogin);
        }
        match self.screen.clone() {
            Screen::Loading => {
                line(self, h / 2.0 - 40.0, "Connecting securely…", Font::Body, DIM);
                self.pill(7, rect(w / 2.0 - 110.0, h / 2.0 + 10.0, 220.0, 42.0), "Connection settings", false, Act::ChangeApi);
            }
            Screen::Api => {
                let mut y = (h / 2.0 - 220.0).max(60.0);
                line(self, y, "Connection settings", Font::Title, TEXT);
                line(self, y + 30.0, "Everything here is optional.", Font::Body, DIM);
                if built_in_key().is_none() {
                    line(self, y + 58.0, "Leave the key empty and the login sets one up for you.", Font::Caption, FAINT);
                    line(self, y + 76.0, "Or paste the whole my.telegram.org page with Ctrl+V.", Font::Caption, FAINT);
                }
                y += 114.0;
                self.boxed_field(Field::First, rect(x, y, cw, 46.0), "API ID", false);
                self.boxed_field(Field::Second, rect(x, y + 56.0, cw, 46.0), "API hash", self.focus != Some(Field::Second));
                self.boxed_field(Field::Proxy, rect(x, y + 112.0, cw, 46.0), "SOCKS5 proxy, e.g. 127.0.0.1:9050", false);
                self.pill(1, rect(x, y + 176.0, cw, 46.0), go, true, Act::Submit);
                self.pill(8, rect(x, y + 232.0, cw, 46.0), "Back", false, Act::LeaveApi);
                self.pill(2, rect(x, y + 288.0, cw, 46.0), "Open my.telegram.org", false, Act::Link { url: "https://my.telegram.org/apps".into(), ask: false });
                self.draw_problem(x, y + 346.0, cw);
            }
            Screen::Qr(url) => {
                let s = 230.0;
                let y = (h / 2.0 - 230.0).max(90.0);
                line(self, y - 26.0, "Unofficial app using the Telegram API", Font::Caption, FAINT);
                line(self, y, "Log in with your phone", Font::Title, TEXT);
                line(self, y + 30.0, "Telegram → Settings → Devices → Link Desktop Device", Font::Caption, DIM);
                let card = rect((w - s) / 2.0, y + 74.0, s, s);
                match QrCode::encode_text(&url, QrCodeEcc::Low) {
                    Ok(code) if !url.is_empty() => {
                        self.g.fill(card, 24.0, WHITE);
                        // Whole device pixels keep the modules crisp.
                        let n = code.size();
                        let px = ((s - 36.0) * self.g.scale / n as f32).floor() / self.g.scale;
                        let o = card.x + (s - px * n as f32) / 2.0;
                        let (o, p) = ((o * self.g.scale).round() / self.g.scale, ((card.y + (s - px * n as f32) / 2.0) * self.g.scale).round() / self.g.scale);
                        for my in 0..n {
                            for mx in (0..n).filter(|mx| code.get_module(*mx, my)) {
                                self.g.fill(rect(o + mx as f32 * px, p + my as f32 * px, px, px), 0.0, BLACK);
                            }
                        }
                    }
                    _ => {
                        self.g.fill(card, 24.0, CARD);
                        self.g.label("Creating code…", Font::Body, card, Align::Center, DIM);
                    }
                }
                self.pill(3, rect(x, y + 334.0, cw, 46.0), "Use phone number instead", false, Act::UsePhone);
                self.pill(4, rect(x, y + 390.0, cw, 46.0), "Connection settings", false, Act::ChangeApi);
            }
            screen => {
                let y = h / 2.0 - 150.0;
                let setup = self.settings.key().is_none();
                let paused = setup && screen == Screen::Phone && self.settings.paused > now();
                let go = if paused && !busy { "Try anyway" } else { go };
                let hint = |h: &str| if h.is_empty() { "Checked without ever being sent".to_string() } else { format!("Hint: {h}") };
                let (title, sub, field) = match &screen {
                    Screen::Phone if paused => {
                        let (at, now) = (self.settings.paused, now());
                        ("Not yet", format!("Telegram takes no new keys until about {}, {}", win::day_name(at, now), win::clock(at)), "+1 555 010 0100")
                    }
                    Screen::Phone if setup => ("Log in", "Your phone number with country code".into(), "+1 555 010 0100"),
                    Screen::Phone => ("Your phone number", "Telegram sends a code to your other devices".into(), "+1 555 010 0100"),
                    Screen::SetupCode => ("First code", "Telegram has just sent you a message with it".into(), "Code"),
                    Screen::Code if self.second_code => ("Second code", "Almost there: this one logs you in".into(), "Code"),
                    Screen::Code => ("Enter the code", "Check Telegram on another device, or SMS".into(), "Code"),
                    Screen::Password(h) => ("Two-step password", hint(h), "Password"),
                    _ => return,
                };
                line(self, y - 28.0, "Unofficial app using the Telegram API", Font::Caption, FAINT);
                line(self, y, title, Font::Title, TEXT);
                line(self, y + 30.0, &sub, Font::Body, DIM);
                self.boxed_field(Field::First, rect(x, y + 76.0, cw, 46.0), field, matches!(screen, Screen::Password(_)));
                self.pill(5, rect(x, y + 138.0, cw, 46.0), go, true, Act::Submit);
                let (label, act) = match screen {
                    Screen::Phone if setup => ("I have an API key", Act::ChangeApi),
                    Screen::SetupCode => ("Use another number", Act::UsePhone),
                    _ => ("Back to QR code", Act::UseQr),
                };
                self.pill(6, rect(x, y + 194.0, cw, 46.0), label, false, act);
                let mut y = y + 254.0;
                if paused {
                    line(self, y, "Too many tries, says my.telegram.org. Each new one can make it wait", Font::Caption, FAINT);
                    line(self, y + 18.0, "longer. A key from Telegram or from another account works right away.", Font::Caption, FAINT);
                    y += 48.0;
                } else if screen == Screen::Phone && setup {
                    line(self, y, "First time only: this also creates an API key in your Telegram", Font::Caption, FAINT);
                    line(self, y + 18.0, "account, which every unofficial app needs. You get two codes.", Font::Caption, FAINT);
                    y += 48.0;
                }
                self.draw_problem(x, y, cw);
            }
        }
    }

    fn draw_problem(&mut self, x: f32, y: f32, w: f32) {
        let t = self.ease(12, 0, !self.problem.is_empty() as u8 as f32);
        if !self.problem.is_empty() {
            let text: Vec<u16> = self.problem.encode_utf16().collect();
            let l = self.g.layout(&text, Font::Body, w);
            let _ = unsafe { l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
            self.g.text(&l, x, y, fade(PROBLEM, t));
        }
    }

    // -------------------------------------------------------- sidebar

    fn draw_sidebar(&mut self, r: Rect) {
        let ids = self.listed();
        let searching = !self.edits[Field::Search as usize].text.is_empty();
        // The chips below the search box make way for its results.
        let chips = self.ease(21, 0, (!searching || self.forward.is_some()) as u8 as f32);
        let top = r.y + 56.0 + self.g.snap(38.0 * chips);
        let local = ids.len();
        let mut order = ids;
        if searching {
            let more: Vec<ChatId> = self.found.iter().flatten().map(|c| c.id).filter(|id| !order.contains(id)).collect();
            order.extend(more);
        }
        let row = if self.settings.on(Toggle::Dense) { 52.0 } else { 68.0 };
        let archived = self.chats.iter().filter(|c| c.archived).count();
        let front = self.filter == 0 && !searching && self.forward.is_none();
        let shelf = if front && archived > 0 { 44.0 } else { 0.0 };
        let lead = shelf + if front && !self.stories.is_empty() { 44.0 } else { 0.0 };

        let view = rect(r.x, top, r.w, r.bottom() - top);
        let max = (lead + order.len() as f32 * row + 40.0 - view.h).max(0.0);
        self.list_scroll.1 = self.list_scroll.1.clamp(0.0, max);
        self.list_scroll.0 = self.glide(self.list_scroll);
        let scroll = self.g.snap(self.list_scroll.0.at);
        self.g.clip(view);
        // Chats that change places glide there; typing in the search box must not shuffle them.
        if searching || self.motion != Motion::Full {
            self.places.clear();
        }
        if lead > shelf && lead > scroll {
            let b = rect(r.x + 8.0, top + shelf - scroll, r.w - 16.0, 40.0);
            let unseen = self.stories.iter().filter(|s| !s.seen).count();
            let act = Act::Story(Some(self.stories.iter().position(|s| !s.seen).unwrap_or(0)));
            let near = self.glow(-29, &act);
            self.g.fill(b, 16.0, fade(0xff0c0c0e, near));
            self.g.icon('\u{e916}', Font::Icon, rect(b.x + 14.0, b.y, 36.0, b.h), if unseen > 0 { self.g.link } else { DIM });
            self.g.label("Stories", Font::Bold, rect(b.x + 67.0, b.y, b.w - 120.0, b.h), Align::Left, if unseen > 0 { TEXT } else { DIM });
            let count = if unseen > 0 { format!("{unseen} new") } else { self.stories.len().to_string() };
            self.g.label(&count, Font::Caption, rect(b.x, b.y, b.w - 14.0, b.h), Align::Right, FAINT);
            self.on(b, act);
        }
        if shelf > scroll {
            let b = rect(r.x + 8.0, top - scroll, r.w - 16.0, 40.0);
            let act = Act::Filter(6);
            let near = self.glow(-28, &act);
            self.g.fill(b, 16.0, fade(0xff0c0c0e, near));
            self.g.icon('\u{e7b8}', Font::Icon, rect(b.x + 14.0, b.y, 36.0, b.h), DIM);
            self.g.label("Archived chats", Font::Bold, rect(b.x + 67.0, b.y, b.w - 120.0, b.h), Align::Left, DIM);
            self.g.label(&archived.to_string(), Font::Caption, rect(b.x, b.y, b.w - 14.0, b.h), Align::Right, FAINT);
            self.on(b, act);
        }
        let scroll = scroll - lead;
        let mut shown = Vec::new();
        for (i, id) in order.iter().enumerate() {
            let to = i as f32 * row;
            let mut at = to;
            if !searching && self.motion == Motion::Full {
                let s = self.places.entry(*id).or_insert(Spring::rest(to));
                if s.at != to {
                    // Far away moves start just outside the view.
                    s.at = s.at.clamp(scroll - row, scroll + view.h + row);
                    self.animating |= s.glide(to, self.dt, SMOOTH, 0.2);
                }
                at = s.at;
            }
            if at + row > scroll && at < scroll + view.h {
                shown.push((*id, at, at - to, i >= local));
            }
        }
        let now = now();
        // The chat moving up travels above the others.
        shown.sort_by(|a, b| a.2.total_cmp(&b.2));
        for (id, at, away, remote) in shown {
            let c = self.chat(id).or_else(|| self.found.iter().flatten().find(|c| c.id == id)).cloned();
            let late = self.rise(self.born[0], ((at - scroll) / row).max(0.0) as usize);
            let r = rect(r.x + 8.0, top + self.g.snap(at) - scroll + late, r.w - 16.0, row - 4.0);
            if away > 1.0 {
                self.g.fill(r, 18.0, mix(BLACK, RAISED, away / row));
            }
            if let Some(c) = c {
                self.draw_chat_row(&c, r, now, remote);
            }
        }
        let end = top + order.len() as f32 * row - scroll;
        let note = match (searching, self.loading_chats) {
            (true, _) if self.found.is_none() => "Press Enter to search Telegram",
            (true, _) if order.is_empty() => "Nothing found",
            (false, true) => "Loading…",
            (false, false) if order.is_empty() && self.link == Link::Online => match self.filter {
                0 => "No chats yet",
                1 => "Everything is read",
                6 => "Nothing in the archive",
                _ => "None yet",
            },
            _ => "",
        };
        self.g.label(note, Font::Caption, rect(r.x, end + 6.0, r.w, 24.0), Align::Center, FAINT);
        self.g.unclip();
        self.thumb(0, view, self.list_scroll.0.at, self.list_scroll.1, max);
        if self.more_chats && !self.loading_chats && !searching && end < view.bottom() + 600.0 && self.link == Link::Online {
            self.loading_chats = true;
            self.send(Cmd::MoreChats);
        }

        self.g.fill(rect(r.x, r.y, r.w, top - r.y), 0.0, BLACK);
        self.on(rect(r.x, r.y, r.w, top - r.y), Act::Block);
        let me = rect(r.x + 12.0, r.y + 7.0, 38.0, 38.0);
        let act = Act::Menu(MenuOf::Main);
        let near = self.glow(-29, &act);
        let old = self.press(-29, me, &act, near);
        let photo = self.profile.as_ref().and_then(|p| p.photo.clone());
        self.face(photo.as_ref(), self.account, &self.me.clone(), false, me);
        self.leave(old);
        self.on(me, act);
        if self.unread_elsewhere() > 0 {
            let b = rect(me.right() - 11.0, me.y - 1.0, 12.0, 12.0);
            self.g.fill(b, 6.0, BLACK);
            self.g.fill(b.inset(2.0), 4.0, WHITE);
        }
        let search = rect(r.x + 60.0, r.y + 6.0, r.w - 116.0, 40.0);
        let t = self.ease(3, Field::Search as i64, (self.focus == Some(Field::Search)) as u8 as f32);
        self.g.fill(search, 20.0, CARD);
        self.g.stroke(search, 20.0, mix(LINE, 0x66ffffff, t));
        self.g.icon('\u{e721}', Font::Icon, rect(search.x + 6.0, search.y, 34.0, 40.0), FAINT);
        self.field(Field::Search, rect(search.x + 42.0, search.y, search.w - 58.0, 40.0), "Search", false);
        self.round(-20, rect(r.right() - 48.0, r.y + 7.0, 38.0, 38.0), '\u{e713}', Act::Settings);
        if self.release.is_some() {
            self.g.fill(rect(r.right() - 19.0, r.y + 9.0, 8.0, 8.0), 4.0, GREEN);
        }
        if chips > 0.02 {
            let old = self.arrive(chips, (0.0, 0.0));
            self.draw_chips(rect(r.x + 12.0, top - 38.0, r.w - 24.0, 32.0));
            self.leave(old);
        }
    }

    /// Which chats the list shows. The archive and forwarding take the row for themselves.
    fn draw_chips(&mut self, r: Rect) {
        let alone = match (self.forward.is_some(), self.filter) {
            (true, _) => Some(("Forward to…", Act::CancelForward)),
            (_, 6) => Some(("Archive", Act::Filter(0))),
            _ => None,
        };
        let Some((title, back)) = alone else {
            return self.segments(217, r, &["All", "Unread", "People", "Groups", "Channels", "Bots"], self.filter as usize, |i| Act::Filter(i as u8));
        };
        self.round(-27, rect(r.x, r.y - 1.0, 34.0, 34.0), if self.forward.is_some() { '\u{e711}' } else { '\u{e72b}' }, back);
        self.g.label(title, Font::Bold, rect(r.x + 44.0, r.y, r.w - 44.0, 32.0), Align::Left, TEXT);
    }

    /// One step of smooth scrolling towards the target.
    pub fn glide(&mut self, (mut s, to): (Spring, f32)) -> Spring {
        if self.motion == Motion::Off {
            return Spring::rest(to);
        }
        self.animating |= s.glide(to, self.dt, SCROLL, 0.3);
        s
    }

    fn draw_chat_row(&mut self, c: &Chat, r: Rect, now: i64, remote: bool) {
        let act = Act::Chat(c.id);
        let selected = !self.show_settings && self.open.as_ref().is_some_and(|o| o.id == c.id);
        let t = self.ease(4, c.id, selected as u8 as f32);
        let hover = self.glow(c.id, &act) * (1.0 - t);
        self.g.fill(r, 18.0, mix(fade(0xff0c0c0e, hover), RAISED, t));
        self.on(r, act);
        // Everything hangs off the avatar size and the two text lines.
        let (d, y1, y2) = if r.h < 60.0 { (36.0, 4.0, 23.0) } else { (46.0, 11.0, 33.0) };
        self.avatar(c, rect(r.x + 9.0, r.y + (r.h - d) / 2.0, d, d));
        let x = r.x + 21.0 + d;
        let date = if c.date > 1 { win::short_date(c.date, now) } else { String::new() };
        let dw = self.g.width(&date, Font::Caption);
        self.g.label(&date, Font::Caption, rect(x, r.y + y1, r.right() - 14.0 - x, 20.0), Align::Right, FAINT);
        let mut name_w = r.right() - 24.0 - dw - x;
        let secret = c.kind == Kind::Secret;
        let nx = if secret { x + 19.0 } else { x };
        if secret {
            self.g.icon('\u{e72e}', Font::IconSmall, rect(x, r.y + y1, 13.0, 20.0), GREEN);
            name_w -= 19.0;
        }
        if c.muted {
            let nw = self.g.width(&c.name, Font::Bold).min(name_w - 18.0);
            self.g.icon('\u{e74f}', Font::IconSmall, rect(nx + nw + 5.0, r.y + y1, 12.0, 21.0), FAINT);
            name_w -= 18.0;
        }
        self.g.label(&c.name, Font::Bold, rect(nx, r.y + y1, name_w, 20.0), Align::Left, if secret { GREEN } else { TEXT });
        let mut right = r.right() - 14.0;
        let badge = self.pop(13, c.id, (c.unread > 0) as u8 as f32);
        if c.unread > 0 {
            let n = if c.unread > 999 { "999+".into() } else { c.unread.to_string() };
            let bw = (self.g.width(&n, Font::CaptionBold) + 12.0).max(20.0);
            let b = rect(right - bw, r.y + y2, bw, 20.0);
            let old = self.grow(badge, 0.4, (b.x + bw / 2.0, b.y + 10.0));
            self.g.fill(b, 10.0, if c.muted { 0xff3a3a3e } else { WHITE });
            self.g.label(&n, Font::CaptionBold, b, Align::Center, if c.muted { TEXT } else { BLACK });
            self.leave(old);
            right = b.x - 8.0;
        } else if c.pinned {
            self.g.icon('\u{e718}', Font::IconSmall, rect(right - 14.0, r.y + y2, 14.0, 20.0), FAINT);
            right -= 20.0;
        }
        let draft = self.drafts.get(&c.id).filter(|_| !selected).map(|d| format!("Draft: {d}"));
        let handle = c.username.as_ref().filter(|_| remote).map(|u| format!("@{u}"));
        let color = if draft.is_some() { AMBER } else { DIM };
        let preview = draft.or(handle).unwrap_or_else(|| c.preview.clone());
        self.g.label(&preview, Font::Body, rect(x, r.y + y2, right - x, 20.0), Align::Left, color);
    }

    // -------------------------------------------------------- chat

    fn draw_chat(&mut self, pane: Rect) {
        let Some(chat) = self.open_chat().cloned() else { return };
        // Taken out while drawing so rows and the renderer can be borrowed together.
        let Some(mut o) = self.open.take() else { return };

        // Composer height first: it decides how much room the messages get.
        let lines = self.g.layout(&self.edits[Field::Composer as usize].text, Font::Msg, pane.w - 170.0);
        let field_h = self.follow(1, metrics(&lines).height.clamp(19.0, 171.0));
        let bar_h = self.follow(2, if o.reply.is_some() || o.editing.is_some() { 46.0 } else { 0.0 });
        let composer = rect(pane.x + 12.0, pane.bottom() - field_h - 27.0 - 12.0 - bar_h, pane.w - 24.0, field_h + 27.0 + bar_h);
        let keys: Vec<Vec<String>> = if o.keys && chat.can_send { o.keyboard().iter().take(5).cloned().collect() } else { vec![] };
        let keys_h = self.follow(6, keys.len() as f32 * 42.0);
        let view = rect(pane.x, pane.y + HEADER, pane.w, composer.y - 8.0 - keys_h - pane.y - HEADER);

        let was_far = o.scroll.at > 60.0;
        self.make_room(&mut o, &chat, view.w);
        o.scroll = self.glide((o.scroll, o.target));
        let filled = !o.rows.is_empty() as u8 as f32;
        if self.motion == Motion::Off || (filled > 0.0 && !o.loading && o.rows.iter().all(|r| r.msg.id < 0)) {
            o.shown = Spring::rest(1.0);
        }
        self.animating |= filled > 0.0 && o.shown.glide(1.0, self.dt, SCROLL, 0.002);
        self.g.clip(view);
        if let Some(found) = o.find.take() {
            self.draw_results(found.as_deref(), view);
            o.find = Some(found);
        } else {
            let old = self.arrive(if filled > 0.0 { o.shown.at } else { 1.0 }, (0.0, 0.0));
            self.draw_rows(&mut o, &chat, view);
            self.leave(old);
        }
        self.g.unclip();
        let now_near = o.scroll.at <= 60.0;

        // Header
        let head = rect(pane.x + 1.0, pane.y, pane.w - 1.0, HEADER);
        self.g.fill(head, 0.0, BLACK);
        self.g.fill(rect(head.x, head.bottom() - 1.0, head.w, 1.0), 0.0, LINE);
        self.on(head, Act::Block);
        let mut x = pane.x + 16.0;
        if self.compact() {
            self.round(-21, rect(x - 8.0, head.y + 10.0, 38.0, 38.0), '\u{e72b}', Act::Back);
            x += 36.0;
        }
        let finding = o.find.is_some();
        let glass = rect(pane.right() - 54.0, head.y + 11.0, 38.0, 38.0);
        self.round(-26, glass, if finding { '\u{e711}' } else { '\u{e721}' }, Act::Find);
        if finding {
            self.boxed_field(Field::Find, rect(x, head.y + 9.0, glass.x - x - 10.0, 42.0), "Search in this chat, then press Enter", false);
        } else {
            let name = rect(x - 6.0, head.y + 5.0, glass.x - x, 48.0);
            let near = self.glow(-32, &Act::Info);
            self.g.fill(name, 24.0, fade(0xff0c0c0e, near));
            self.on(name, Act::Info);
            self.avatar(&chat, rect(x, head.y + 9.0, 40.0, 40.0));
            let tw = glass.x - x - 66.0;
            self.g.label(&chat.name, Font::Bold, rect(x + 52.0, head.y + 9.0, tw, 20.0), Align::Left, if chat.kind == Kind::Secret { GREEN } else { TEXT });
            let typing = o.typing.is_some();
            let status = if typing { "typing…" } else { &chat.status };
            let color = if typing || chat.status == "online" { GREEN } else { DIM };
            self.g.label(status, Font::Caption, rect(x + 52.0, head.y + 29.0, tw, 18.0), Align::Left, color);
        }

        self.draw_composer(&mut o, &chat, composer, bar_h, pane);
        self.draw_keys(&keys, rect(composer.x, view.bottom(), composer.w, keys_h));
        self.draw_commands(&chat, view);

        let t = self.ease(5, 0, (o.find.is_none() && (o.target > 400.0 || o.past)) as u8 as f32);
        if t > 0.0 {
            let b = rect(pane.right() - 58.0, view.bottom() - 46.0, 40.0, 40.0);
            let old = self.grow(t, 0.7, (b.x + 20.0, b.y + 20.0));
            self.g.fill(b, 20.0, BLACK);
            self.g.stroke(b, 20.0, EDGE);
            self.g.icon('\u{e70d}', Font::Icon, b, TEXT);
            self.leave(old);
            self.on(b, Act::ToBottom);
        }
        self.open = Some(o);
        if was_far && now_near {
            self.scrolled();
        }
    }

    /// The answers a bot offers, above the message box.
    fn draw_keys(&mut self, keys: &[Vec<String>], r: Rect) {
        if r.h < 1.0 {
            return;
        }
        self.g.fill(r, 0.0, BLACK);
        self.on(r, Act::Block);
        self.g.clip(r);
        let mut n = 0;
        for (i, row) in keys.iter().enumerate() {
            let w = (r.w + 6.0) / row.len().max(1) as f32;
            for (j, text) in row.iter().enumerate() {
                self.pill(-3000 - n, rect(r.x + j as f32 * w, r.y + 4.0 + i as f32 * 42.0, w - 6.0, 36.0), text, false, Act::Say(text.clone()));
                n += 1;
            }
        }
        self.g.unclip();
    }

    /// What a bot understands, while a command is being typed.
    fn draw_commands(&mut self, chat: &Chat, view: Rect) {
        let typed = self.edits[Field::Composer as usize].string();
        let Some(about) = self.about.as_ref().filter(|a| a.chat == chat.id && typed.starts_with('/') && chat.can_send) else { return };
        let list: Vec<_> = about.commands.iter().filter(|c| format!("/{}", c.0).starts_with(&typed)).take(6).cloned().collect();
        if list.is_empty() {
            return;
        }
        let h = list.len() as f32 * 38.0 + 14.0;
        let r = rect(view.x + 12.0, view.bottom() - h - 2.0, (view.w - 24.0).min(460.0), h);
        self.g.fill(r, 20.0, BLACK);
        self.g.stroke(r, 20.0, EDGE);
        self.on(r, Act::Block);
        for (i, (name, about)) in list.iter().enumerate() {
            let b = rect(r.x + 7.0, r.y + 7.0 + i as f32 * 38.0, r.w - 14.0, 38.0);
            let act = Act::Say(format!("/{name}"));
            let near = self.glow(-3100 - i as i64, &act);
            self.g.fill(b, 14.0, fade(RAISED, near));
            let nw = self.g.width(name, Font::Bold) + 10.0;
            self.g.label(&format!("/{name}"), Font::Bold, rect(b.x + 12.0, b.y, nw + 6.0, b.h), Align::Left, TEXT);
            self.g.label(about, Font::Body, rect(b.x + 28.0 + nw, b.y, b.w - nw - 40.0, b.h), Align::Left, DIM);
            self.on(b, act);
        }
    }

    /// Messages found in the open chat.
    fn draw_results(&mut self, found: Option<&[Msg]>, view: Rect) {
        let list = found.unwrap_or_default();
        if list.is_empty() {
            let text = if found.is_some() { "Nothing found" } else { "Search for words in this chat" };
            return self.g.label(text, Font::Body, view, Align::Center, FAINT);
        }
        const ROW: f32 = 60.0;
        self.pane_max = (list.len() as f32 * ROW + 16.0 - view.h).max(0.0);
        self.pane_scroll.1 = self.pane_scroll.1.min(self.pane_max);
        self.pane_scroll.0 = self.glide(self.pane_scroll);
        let now = now();
        for (i, m) in list.iter().enumerate() {
            let y = view.y + 8.0 + i as f32 * ROW - self.g.snap(self.pane_scroll.0.at);
            if y > view.bottom() || y + ROW < view.y {
                continue;
            }
            let r = rect(view.x + 12.0, y, view.w - 24.0, ROW - 4.0);
            let act = Act::Jump(m.id);
            let near = self.glow(-3200 - i as i64, &act);
            self.g.fill(r, 18.0, mix(CARD, RAISED, near));
            let who = if m.out { "You" } else { &m.sender };
            self.g.label(who, Font::CaptionBold, rect(r.x + 16.0, r.y + 8.0, r.w - 120.0, 18.0), Align::Left, self.g.link);
            self.g.label(&win::short_date(m.date, now), Font::Caption, rect(r.x + 16.0, r.y + 8.0, r.w - 32.0, 18.0), Align::Right, FAINT);
            self.g.label(&preview(m, Kind::Saved), Font::Body, rect(r.x + 16.0, r.y + 28.0, r.w - 32.0, 20.0), Align::Left, TEXT);
            self.on(r, act);
        }
        self.thumb(2, view, self.pane_scroll.0.at, self.pane_scroll.1, self.pane_max);
    }

    /// Lay out one row if needed. Returns whether it starts a day and whether it joins the row above.
    fn measure(&self, o: &mut Open, i: usize, chat: &Chat, width: f32) -> (bool, bool) {
        let day = i == 0 || win::day(o.rows[i - 1].msg.date) != win::day(o.rows[i].msg.date);
        let grouped = !day && {
            let (a, b) = (&o.rows[i - 1].msg, &o.rows[i].msg);
            a.sender_id == b.sender_id && a.out == b.out && !a.service && !b.service && b.date - a.date < 600
        };
        if o.rows[i].lay.as_ref().is_none_or(|l| l.for_width != width) {
            let quote = o.rows[i].msg.reply_to.map(|id| match o.rows.iter().find(|r| r.msg.id == id) {
                Some(r) => (if r.msg.out { "You".into() } else { r.msg.sender.clone() }, preview(&r.msg, Kind::Saved)),
                None => ("Reply".into(), "to an earlier message".into()),
            });
            let lay = self.lay(&o.rows[i], chat, width, quote, grouped);
            o.rows[i].lay = Some(lay);
        }
        (day, grouped)
    }

    /// New messages push the chat up smoothly, or leave it alone while older ones are being read.
    fn make_room(&mut self, o: &mut Open, chat: &Chat, width: f32) {
        for i in (0..o.rows.len()).rev() {
            if !std::mem::take(&mut o.rows[i].fresh) {
                break;
            }
            let (day, _) = self.measure(o, i, chat, width);
            let h = o.rows[i].lay.as_ref().map_or(0.0, |l| l.h) + if day { 40.0 } else { 0.0 };
            if o.target > 60.0 {
                o.scroll.at += h;
                o.target += h;
            } else if self.motion == Motion::Full {
                o.scroll.at += h;
            }
        }
    }

    fn draw_rows(&mut self, o: &mut Open, chat: &Chat, view: Rect) {
        if o.rows.is_empty() {
            if chat.bot && !o.loading {
                let b = rect(view.x + view.w / 2.0 - 90.0, view.y + view.h / 2.0 - 23.0, 180.0, 46.0);
                return self.pill(-33, b, "Start", true, Act::Say("/start".into()));
            }
            let text = if o.loading { "Loading…" } else { "No messages yet" };
            return self.g.label(text, Font::Body, view, Align::Center, FAINT);
        }
        let now = now();
        let mut y = view.bottom() - 6.0 + self.g.snap(o.scroll.at);
        if let Some(ad) = o.ad.as_ref().filter(|_| !o.past) {
            y -= self.draw_ad(ad, view, y);
            if !o.ad_seen && self.focused && o.scroll.at < 40.0 {
                o.ad_seen = true;
                self.send(Cmd::SponsoredSeen(ad.id.clone()));
            }
        }
        let mut i = o.rows.len();
        while i > 0 && y > view.y - 40.0 {
            i -= 1;
            // The newest message leads, older ones follow.
            let late = self.rise(o.born, o.rows.len() - 1 - i);
            let settled = self.g.pose(1.0, (0.0, 0.0), (0.0, late));
            let (day, grouped) = self.measure(o, i, chat, view.w);
            let row = &o.rows[i];
            let h = row.lay.as_ref().unwrap().h;
            y -= h;
            if y < view.bottom() {
                let age = row.born.elapsed().as_secs_f32() / 0.24;
                let t = if age < 1.0 && self.motion != Motion::Off { 1.0 - (1.0 - age).powi(3) } else { 1.0 };
                self.animating |= t < 1.0;
                // New messages grow out of the corner they were sent from.
                let corner = if row.msg.out { view.right() - 16.0 } else { view.x + 16.0 };
                let emoji = row.msg.text.chars().any(|c| c >= '\u{1f000}' || ('\u{2600}'..'\u{2800}').contains(&c));
                let old = self.grow(t, if emoji { 1.0 } else { 0.86 }, (corner, y + h));
                self.draw_row(row, chat, view, y, grouped);
                self.leave(old);
            }
            if day {
                let label = win::day_name(o.rows[i].msg.date, now);
                let w = self.g.width(&label, Font::CaptionBold) + 24.0;
                let pill = rect(view.x + (view.w - w) / 2.0, y - 32.0, w, 24.0);
                self.g.fill(pill, 12.0, CARD);
                self.g.label(&label, Font::CaptionBold, pill, Align::Center, DIM);
                y -= 40.0;
            }
            self.g.unpose(settled);
        }
        if i == 0 {
            // Reached the top of what is loaded: do not scroll past it.
            let over = y - (view.y + 12.0);
            if over > 0.0 && o.target > 0.0 {
                let limit = (o.scroll.at - over).max(0.0);
                if o.target > limit {
                    o.target = limit;
                    self.animating = true;
                }
            }
        }
        let first = o.rows[0].msg.id;
        if i < 8 && o.more && !o.loading && first > 0 && self.link == Link::Online {
            o.loading = true;
            self.send_deferred(Cmd::History { chat: o.id, before: first });
        }
    }

    /// `open` is taken while rows are drawn, so demo replies must wait for the next event.
    fn send_deferred(&mut self, cmd: Cmd) {
        if !self.demo {
            self.send(cmd);
        }
    }

    fn lay(&self, row: &Row, chat: &Chat, width: f32, quote: Option<(String, String)>, grouped: bool) -> Lay {
        let (m, g) = (&row.msg, &self.g);
        let wide: Vec<u16> = m.text.encode_utf16().collect();
        let gap = if grouped { 2.0 } else { 8.0 };
        let mut l = Lay {
            for_width: width,
            h: 0.0,
            bubble: Rect::default(),
            text: None,
            web: None,
            media: Rect::default(),
            keys: 0.0,
            links: vec![],
            spoilers: vec![],
            quote,
            footer: String::new(),
        };
        if m.service {
            l.h = 34.0;
            return l;
        }
        let gutter = if chat.kind == Kind::Group && !m.out { 40.0 } else { 0.0 };
        let max = ((width - 32.0 - gutter) * 0.78).min(540.0);
        let inner = max - 24.0;

        if let Some(v) = m.views {
            l.footer = format!("{v} views  ");
        }
        if m.edited {
            l.footer += "edited ";
        }
        if m.ttl > 0 {
            l.footer += &format!("{}  ", secret::span(m.ttl));
        }
        l.footer += &win::clock(m.date);
        let foot = g.width(&l.footer, Font::Caption) + if m.out { 20.0 } else { 0.0 };

        let mut w = foot;
        let mut h = 7.0;
        if self.shows_sender(m, chat, grouped) {
            w = w.max(g.width(&m.sender, Font::CaptionBold).min(inner));
            h += 18.0;
        }
        if let Some(f) = &m.forwarded {
            w = w.max(g.width(&format!("Forwarded {f}"), Font::Caption).min(inner));
            h += 18.0;
        }
        if let Some((a, b)) = &l.quote {
            w = w.max((g.width(a, Font::CaptionBold).max(g.width(b, Font::Caption)) + 14.0).min(inner));
            h += 42.0;
        }
        if let Some(a) = &m.media {
            l.media = match a.kind {
                MediaKind::File if a.secs > 0 => rect(0.0, h, inner.min(280.0), 48.0),
                MediaKind::File => rect(0.0, h, (g.width(&a.title, Font::Bold).max(g.width(&a.detail, Font::Caption)) + 56.0).clamp(200.0, inner), 48.0),
                kind => {
                    let limit: (f32, f32) = if kind == MediaKind::Sticker { (180.0, 180.0) } else { (inner.min(400.0), 400.0) };
                    let s = (limit.0 / a.w as f32).min(limit.1 / a.h as f32);
                    rect(0.0, h, (a.w as f32 * s).max(80.0), (a.h as f32 * s).max(60.0))
                }
            };
            w = w.max(l.media.w);
            h += l.media.h + 6.0;
        }
        let mut inline = false;
        if m.poll.is_some() {
            w = w.max(inner.min(320.0));
        }
        if !wide.is_empty() {
            let t = g.layout(&wide, Font::Msg, inner);
            for e in &m.entities {
                g.style(&t, e.start, e.len, &e.style);
            }
            let size = metrics(&t);
            for e in &m.entities {
                let rects = || gfx::range_rects(&t, e.start, e.len);
                match &e.style {
                    Style::Link(target) => {
                        let shown = wide.get(e.start as usize..(e.start + e.len) as usize).map(String::from_utf16_lossy).unwrap_or_default();
                        let url = target.clone().unwrap_or(shown);
                        // Ask when the text hides the target or could imitate another host.
                        let ask = target.is_some() || !url.is_ascii();
                        l.links.extend(rects().into_iter().map(|r| (r, Act::Link { url: url.clone(), ask })));
                    }
                    Style::Spoiler if !row.revealed => l.spoilers.extend(rects()),
                    _ => {}
                }
            }
            w = w.max(size.width);
            // Time shares the last line when it fits.
            let end = gfx::caret_rect(&t, wide.len()).x + 12.0 + foot;
            if l.footer_inline(m) && m.poll.is_none() && end <= inner {
                w = w.max(end);
                inline = true;
            }
            l.text = Some((t, h));
            h += size.height;
        }
        if let Some(p) = &m.poll {
            l.media = rect(0.0, h + 6.0, w, poll_height(p));
            h += l.media.h + 8.0;
        }
        if let Some(web) = &m.web {
            let t = g.layout(&web.encode_utf16().collect::<Vec<_>>(), Font::Caption, inner - 14.0);
            let size = metrics(&t);
            let shown = size.height.min(64.0);
            w = w.max(size.width + 14.0);
            l.web = Some((t, h + 8.0, shown));
            h += shown + 12.0;
        }
        if !m.reactions.is_empty() {
            w = w.max((g.width(&m.reactions, Font::Caption) + 18.0).min(inner));
            h += 30.0;
        }
        h += if inline { 8.0 } else { 23.0 };
        let bw = w + 24.0;
        l.bubble = rect(if m.out { width - 16.0 - bw } else { 16.0 + gutter }, gap, bw, h);
        // Buttons hang below and may be wider than a short message.
        l.keys = m.buttons.len() as f32 * 38.0;
        l.h = h + gap + l.keys;
        l
    }

    fn shows_sender(&self, m: &Msg, chat: &Chat, grouped: bool) -> bool {
        chat.kind == Kind::Group && !m.out && !grouped && !m.sender.is_empty()
    }

    fn draw_row(&mut self, row: &Row, chat: &Chat, view: Rect, y: f32, grouped: bool) {
        let (m, Some(l)) = (&row.msg, &row.lay) else { return };
        if m.service {
            return self.g.label(&m.text, Font::Caption, rect(view.x + 40.0, y, view.w - 80.0, l.h), Align::Center, FAINT);
        }
        let b = rect(view.x + l.bubble.x, y + l.bubble.y, l.bubble.w, l.bubble.h);
        let sticker = m.media.as_ref().is_some_and(|a| a.kind == MediaKind::Sticker);
        if !sticker {
            self.g.fill(b, 18.0, if m.out { self.accent().bubble } else { 0xff151517 });
        }
        self.on(rect(view.x, y, view.w, l.h), Act::Msg(m.id));
        let x = b.x + 12.0;
        let w = b.w - 24.0;
        let mut y = b.y + 7.0;
        if self.shows_sender(m, chat, grouped) {
            const NAMES: [Color; 6] = [0xff7db7ff, 0xffc79bff, 0xff7fe0b0, 0xffffb27a, 0xffff9ac2, 0xff8fdcf0];
            let c = NAMES[m.sender_id.unsigned_abs() as usize % NAMES.len()];
            self.g.label(&m.sender, Font::CaptionBold, rect(x, y, w, 16.0), Align::Left, c);
            // Sender initial in the gutter instead of fetching every member's photo.
            let a = rect(b.x - 40.0, b.y, 32.0, 32.0);
            self.g.fill(a, 16.0, mix(c, BLACK, 0.72));
            let initial: String = m.sender.chars().find(|c| c.is_alphanumeric()).into_iter().flat_map(char::to_uppercase).collect();
            self.g.label(&initial, Font::Bold, a, Align::Center, c);
            y += 18.0;
        }
        if let Some(f) = &m.forwarded {
            self.g.label(&if f.is_empty() { "Forwarded".into() } else { format!("Forwarded from {f}") }, Font::Caption, rect(x, y, w, 16.0), Align::Left, DIM);
            y += 18.0;
        }
        if let Some((who, what)) = &l.quote {
            let q = rect(x, y + 2.0, w, 36.0);
            self.g.fill(q, 8.0, 0x14ffffff);
            self.g.fill(rect(q.x, q.y, 3.0, q.h), 1.5, self.g.link);
            self.g.label(who, Font::CaptionBold, rect(q.x + 10.0, q.y + 2.0, w - 16.0, 16.0), Align::Left, self.g.link);
            self.g.label(what, Font::Caption, rect(q.x + 10.0, q.y + 18.0, w - 16.0, 16.0), Align::Left, DIM);
            if let Some(id) = m.reply_to {
                self.on(q, Act::Jump(id));
            }
        }
        if let Some(a) = &m.media {
            self.draw_media(a, chat.id, m.id, rect(x, b.y + l.media.y, l.media.w, l.media.h));
        }
        if let Some((t, ty)) = &l.text {
            self.g.text(t, x, b.y + ty, TEXT);
            for (r, act) in &l.links {
                let r = rect(x + r.x, b.y + ty + r.y, r.w, r.h);
                if self.hot(act) {
                    self.g.fill(rect(r.x, r.bottom() - 2.0, r.w, 1.0), 0.0, self.g.link);
                }
                self.on(r, act.clone());
            }
            if !row.revealed {
                for r in &l.spoilers {
                    let r = rect(x + r.x - 1.0, b.y + ty + r.y, r.w + 2.0, r.h);
                    self.g.fill(r, 5.0, if m.out { mix(self.accent().bubble, self.g.link, 0.3) } else { 0xff3a3a3e });
                    self.on(r, Act::Reveal(m.id));
                }
            }
        }
        if let Some(p) = &m.poll {
            self.draw_poll(p, m.id, rect(x, b.y + l.media.y, w, l.media.h));
        }
        if let Some((t, wy, wh)) = &l.web {
            self.g.fill(rect(x, b.y + wy, 3.0, *wh), 1.5, self.g.link);
            self.g.clip(rect(x, b.y + wy, w, *wh));
            self.g.text(t, x + 12.0, b.y + wy, DIM);
            self.g.unclip();
        }
        if !m.reactions.is_empty() {
            let rw = self.g.width(&m.reactions, Font::Caption) + 18.0;
            let fy = b.bottom() - 48.0;
            let r = rect(x, fy, rw.min(w), 24.0);
            self.g.fill(r, 12.0, 0x1cffffff);
            self.g.label(&m.reactions, Font::Caption, rect(r.x + 9.0, r.y, r.w - 12.0, 24.0), Align::Left, TEXT);
        }
        for (i, row) in m.buttons.iter().enumerate() {
            let r = rect(b.x, b.bottom() + 4.0 + i as f32 * 38.0, b.w.max(260.0).min(view.right() - b.x - 16.0), 34.0);
            let r = if m.out { rect(b.right() - r.w, r.y, r.w, r.h) } else { r };
            let w = (r.w + 4.0) / row.len().max(1) as f32;
            for (j, (text, press)) in row.iter().enumerate() {
                let r = rect(r.x + j as f32 * w, r.y, w - 4.0, r.h);
                let act = Act::Key(m.id, i, j);
                let id = -(m.id as i64) << 16 | (i << 8 | j) as i64;
                let near = self.glow(id, &act);
                let old = self.press(id, r, &act, near);
                self.g.fill(r, 12.0, mix(0xff151517, 0xff2a2a2e, near));
                self.g.label(text, Font::Bold, r.inset(8.0), Align::Center, self.g.link);
                if matches!(press, Press::Url(_)) {
                    self.g.icon('\u{e8a7}', Font::IconSmall, rect(r.right() - 18.0, r.y + 3.0, 12.0, 12.0), DIM);
                }
                self.leave(old);
                self.on(r, act);
            }
        }
        let foot = rect(x, b.bottom() - 21.0, w, 16.0);
        let ticks = if m.out { 20.0 } else { 0.0 };
        let note = self.accent().note;
        self.g.label(&l.footer, Font::Caption, rect(foot.x, foot.y, foot.w - ticks, foot.h), Align::Right, if m.out { note } else { FAINT });
        if m.out {
            let r = rect(foot.right() - 15.0, foot.y, 14.0, 16.0);
            if row.failed {
                self.g.icon('\u{e783}', Font::IconSmall, r, RED);
            } else if m.id < 0 {
                self.g.icon('\u{e823}', Font::IconSmall, r, note);
            } else {
                let read = m.id <= chat.read_out;
                let c = if read { self.g.link } else { note };
                self.g.icon('\u{e73e}', Font::IconSmall, r, c);
                if read {
                    self.g.icon('\u{e73e}', Font::IconSmall, rect(r.x - 4.0, r.y, r.w, r.h), c);
                }
            }
        }
    }

    fn draw_poll(&mut self, p: &Poll, id: i32, r: Rect) {
        let show = p.closed || p.voted();
        let link = self.g.link;
        for (i, a) in p.answers.iter().enumerate() {
            let line = rect(r.x, r.y + i as f32 * 36.0, r.w, 32.0);
            let act = Act::Vote(id, Some(i));
            let open = !p.closed && (!p.voted() || a.chosen && !p.quiz);
            self.g.fill(line, 10.0, if open && self.hot(&act) { 0x26ffffff } else { 0x12ffffff });
            let percent = if show && p.total > 0 { (a.voters * 100 + p.total / 2) / p.total } else { 0 };
            if percent > 0 {
                let color = match () {
                    _ if p.quiz && a.correct => 0x4034c759,
                    _ if p.quiz && a.chosen => 0x40ff453a,
                    _ => fade(link, 0.22),
                };
                self.g.fill(rect(line.x, line.y, (line.w * percent as f32 / 100.0).max(12.0), line.h), 10.0, color);
            }
            let mark = if a.chosen || a.picked { "✓ " } else { "" };
            let right = if show { format!("{percent}%") } else { String::new() };
            self.g.label(&format!("{mark}{}", a.text), Font::Body, rect(line.x + 10.0, line.y, line.w - 64.0, line.h), Align::Left, TEXT);
            self.g.label(&right, Font::Caption, rect(line.right() - 52.0, line.y, 42.0, line.h), Align::Right, DIM);
            if open {
                self.on(line, act);
            }
        }
        let y = r.y + p.answers.len() as f32 * 36.0;
        let foot = rect(r.x, y, r.w, 20.0);
        if p.multiple && !show && p.answers.iter().any(|a| a.picked) {
            let act = Act::Vote(id, None);
            self.g.label("Vote", Font::Bold, foot, Align::Center, link);
            self.on(foot, act);
        } else {
            let kind = match () {
                _ if p.closed => "Closed",
                _ if p.quiz => "Quiz",
                _ if p.anonymous => "Anonymous",
                _ => "Public",
            };
            let votes = if p.total == 1 { "1 vote".into() } else { format!("{} votes", p.total) };
            self.g.label(&format!("{kind} · {votes}"), Font::Caption, foot, Align::Center, DIM);
        }
        if show && !p.solution.is_empty() {
            self.g.label(&p.solution, Font::Caption, rect(r.x, y + 22.0, r.w, 18.0), Align::Left, DIM);
        }
    }

    fn draw_media(&mut self, a: &Attachment, chat: ChatId, id: i32, r: Rect) {
        let from = Some((chat, id));
        if a.kind == MediaKind::File {
            return self.draw_file(a, id, r);
        }
        let sticker = a.kind == MediaKind::Sticker;
        let radius = if sticker { 0.0 } else { 12.0 };
        let key = a.id as u64;
        let auto = self.settings.on(Toggle::Photos);
        if let Some(src) = a.image.as_ref().filter(|_| auto) {
            self.want(key, src, 420.0, from);
        }
        if !sticker {
            self.g.fill(r, 12.0, 0x12ffffff);
        }
        if a.moves && auto && a.size <= BY_ITSELF && self.settings.on(Toggle::Play) {
            self.want_clip(chat, id, a, r.w.max(r.h));
        }
        let still = self.picture(key, r, radius);
        if a.moves && self.draw_clip(key, r, radius) {
            return if !sticker {
                self.on(r, Act::View(id))
            };
        }
        let mid = rect(r.x + r.w / 2.0 - 24.0, r.y + r.h / 2.0 - 24.0, 48.0, 48.0);
        let failed = match a.image {
            Some(_) => matches!(self.pictures.get(&key), Some(Picture::Failed)),
            None => matches!(self.clips.get(&key), Some(Moving::Failed)),
        };
        match a.kind {
            MediaKind::Sticker => {
                if !still {
                    self.g.label(&a.title, Font::Emoji, r, Align::Center, TEXT);
                }
                if !still && (failed || !auto) || a.moves && !self.clips.contains_key(&key) {
                    self.on(r, Act::Load(id));
                }
            }
            MediaKind::Video => {
                let busy = a.moves && matches!(self.clips.get(&key), Some(Moving::Loading));
                if !busy {
                    self.g.fill(mid, 24.0, 0xb0000000);
                    self.g.icon('\u{e768}', Font::Icon, mid, WHITE);
                }
                let text = if a.secs > 0 { a.detail.clone() } else { format!("{} · {}", a.title, a.detail) };
                let tag = rect(r.x + 8.0, r.y + 8.0, (self.g.width(&text, Font::Caption) + 16.0).min(r.w - 16.0), 22.0);
                self.g.fill(tag, 11.0, 0xb0000000);
                self.g.label(&text, Font::Caption, rect(tag.x + 8.0, tag.y, tag.w - 12.0, tag.h), Align::Left, WHITE);
                self.on(r, if a.moves { Act::Load(id) } else { Act::View(id) });
            }
            _ if still => self.on(r, Act::View(id)),
            _ => {
                if failed || !auto || a.image.is_none() {
                    self.g.icon(if failed { '\u{e72c}' } else { '\u{e896}' }, Font::IconBig, mid, DIM);
                    self.on(r, if a.image.is_none() { Act::Save(id) } else { Act::Load(id) });
                }
            }
        }
    }

    /// A file to save, or a voice message or song to listen to.
    fn draw_file(&mut self, a: &Attachment, id: i32, r: Rect) {
        let key = self.playing.as_ref().filter(|p| p.id == id).map(|p| p.key);
        let heard = a.secs > 0;
        let act = match (heard, key) {
            (false, _) => Act::Save(id),
            (_, Some(_)) => Act::Stop,
            _ => Act::Play(id),
        };
        let t = self.glow(a.id, &act);
        let c = rect(r.x, r.y + 3.0, 42.0, 42.0);
        self.g.fill(c, 21.0, mix(0x20ffffff, 0x38ffffff, t));
        let glyph = match &act {
            Act::Stop => '\u{e71a}',
            Act::Play(_) => '\u{e768}',
            _ if t > 0.5 => '\u{e896}',
            _ => '\u{e8a5}',
        };
        self.g.icon(glyph, Font::Icon, c, TEXT);
        let x = r.x + 54.0;
        let w = r.w - 54.0;
        if !a.wave.is_empty() {
            let done = key.map_or(0.0, |k| self.clip_at(k) / a.secs as f32);
            let bars: Vec<f32> = a.wave.iter().map(|b| *b as f32 / 31.0).collect();
            self.draw_wave(&bars, rect(x, r.y + 4.0, w - 50.0, 24.0), done);
            let text = key.map_or_else(|| a.detail.clone(), |k| length(self.clip_at(k) as i32));
            self.g.label(&text, Font::Caption, rect(x, r.y + 29.0, w, 16.0), Align::Left, DIM);
            return self.on(r, act);
        }
        self.g.label(&a.title, Font::Bold, rect(x, r.y + 5.0, w, 20.0), Align::Left, TEXT);
        if let Some(key) = key {
            let at = self.clip_at(key);
            let bar = rect(x, r.y + 33.0, w - 44.0, 3.0);
            self.g.fill(bar, 1.5, 0x30ffffff);
            self.g.fill(rect(bar.x, bar.y, (bar.w * at / a.secs as f32).clamp(3.0, bar.w), 3.0), 1.5, WHITE);
            self.g.label(&length(at as i32), Font::Caption, rect(bar.right(), r.y + 25.0, 44.0, 18.0), Align::Right, DIM);
        } else {
            self.g.label(&a.detail, Font::Caption, rect(x, r.y + 25.0, w, 18.0), Align::Left, DIM);
        }
        self.on(r, act);
    }

    /// As many bars as fit, however many there are. What was heard already is brighter.
    fn draw_wave(&mut self, bars: &[f32], r: Rect, done: f32) {
        let fit = ((r.w / 4.0) as usize).clamp(1, 80);
        for i in 0..fit {
            let from = i * bars.len() / fit;
            let to = ((i + 1) * bars.len() / fit).clamp(from + 1, bars.len().max(from + 1));
            let loud = crate::audio::peak(bars.get(from..to).unwrap_or_default());
            let h = (loud * r.h).max(2.5);
            let heard = (done * fit as f32 - i as f32).clamp(0.0, 1.0);
            self.g.fill(rect(r.x + i as f32 * 4.0, r.y + (r.h - h) / 2.0, 2.5, h), 1.25, mix(0x55ffffff, WHITE, heard));
        }
    }

    /// The composer while the microphone is open, or a recording waits to be sent.
    fn draw_recording(&mut self, r: Rect) {
        let fit = ((r.w - 190.0) / 4.0).max(1.0) as usize;
        let Some((_, rec)) = &self.voice else { return };
        let ((secs, bars), running, failed) = (rec.state(fit), rec.running(), rec.failed());
        if failed {
            self.voice = None;
            return self.show(Toast::info('\u{e720}', "No microphone", "None is connected, or Windows keeps apps from using it"));
        }
        self.animating |= running;
        let mid = r.bottom() - 23.0;
        self.round(-70, rect(r.x + 6.0, mid - 18.0, 36.0, 36.0), '\u{e74d}', Act::Unrecord);
        let beat = if running && self.motion != Motion::Off { 0.6 + 0.4 * (secs * 4.0).cos() } else { 1.0 };
        self.g.fill(rect(r.x + 54.0, mid - 5.0, 10.0, 10.0), 5.0, if running { mix(0x20ff453a, RED, beat) } else { FAINT });
        self.g.label(&length(secs as i32), Font::Bold, rect(r.x + 74.0, mid - 10.0, 60.0, 20.0), Align::Left, TEXT);
        let shown = bars.len().min(fit);
        if shown > 0 {
            // Loud rooms and quiet voices both fill the strip.
            let top = bars.iter().copied().fold(0.05, f32::max);
            let bars: Vec<f32> = bars.iter().map(|b| b / top).collect();
            let w = if running { shown as f32 * 4.0 } else { (r.w - 190.0).min(320.0) };
            self.draw_wave(&bars, rect(r.right() - 54.0 - w, mid - 13.0, w, 26.0), 1.0);
        }
    }

    /// Official sponsored message. Telegram's API terms require third-party
    /// clients to show these in channels; nothing is loaded from the advertiser.
    fn draw_ad(&mut self, ad: &Sponsored, view: Rect, bottom: f32) -> f32 {
        let w = (view.w - 32.0).min(540.0);
        let text = self.g.layout(&ad.text.encode_utf16().collect::<Vec<_>>(), Font::Body, w - 24.0);
        let th = metrics(&text).height;
        let h = th + 86.0;
        let r = rect(view.x + 16.0, bottom - h, w, h);
        self.g.stroke(r, 18.0, LINE);
        self.g.label("Sponsored", Font::Caption, rect(r.x + 12.0, r.y + 6.0, w - 24.0, 16.0), Align::Left, FAINT);
        self.g.label(&ad.title, Font::Bold, rect(r.x + 12.0, r.y + 22.0, w - 24.0, 20.0), Align::Left, TEXT);
        self.g.text(&text, r.x + 12.0, r.y + 43.0, TEXT);
        let bw = self.g.width(&ad.button, Font::Bold) + 28.0;
        self.pill(-30, rect(r.x + 12.0, r.bottom() - 37.0, bw.min(w - 24.0), 28.0), &ad.button, false, Act::Ad);
        h + 8.0
    }

    fn draw_composer(&mut self, o: &mut Open, chat: &Chat, r: Rect, bar_h: f32, pane: Rect) {
        let floor = rect(pane.x + 1.0, r.y - 8.0, pane.w - 1.0, pane.bottom() - r.y + 8.0);
        self.g.fill(floor, 0.0, BLACK);
        self.on(floor, Act::Block);
        self.g.fill(r, 23.0, CARD);
        self.g.stroke(r, 23.0, LINE);
        if chat.left && (!chat.can_send || chat.kind == Kind::Secret) {
            let text = if chat.kind == Kind::Secret { "Accept on this PC" } else { "Join" };
            return self.pill(-34, r.inset(5.0), text, true, Act::Join);
        }
        if !chat.can_send {
            let text = match chat.kind {
                Kind::Channel => "Only admins can post in this channel",
                Kind::Secret => &chat.status,
                _ => "You cannot write in this chat",
            };
            return self.g.label(text, Font::Body, r, Align::Center, FAINT);
        }
        if let Some(id) = o.editing.or(o.reply) {
            let old = self.arrive(bar_h / 46.0, (0.0, 0.0));
            let title = if o.editing.is_some() { "Edit message" } else { "Reply" };
            let text = o.rows.iter().find(|x| x.msg.id == id).map(|x| preview(&x.msg, Kind::Saved)).unwrap_or_default();
            self.g.fill(rect(r.x + 18.0, r.y + 11.0, 3.0, 32.0), 1.5, self.g.link);
            self.g.label(title, Font::CaptionBold, rect(r.x + 30.0, r.y + 10.0, r.w - 90.0, 16.0), Align::Left, self.g.link);
            self.g.label(&text, Font::Caption, rect(r.x + 30.0, r.y + 27.0, r.w - 90.0, 16.0), Align::Left, DIM);
            self.round(-22, rect(r.right() - 44.0, r.y + 9.0, 34.0, 34.0), '\u{e711}', Act::CancelReply);
            self.leave(old);
        }
        let base = r.bottom() - 41.0;
        if self.records(o) {
            self.draw_recording(r);
            return self.draw_send(o, rect(r.right() - 42.0, base, 36.0, 36.0));
        }
        self.round(-23, rect(r.x + 6.0, base, 36.0, 36.0), '\u{e723}', Act::Attach);
        if !o.keyboard().is_empty() {
            self.round(-35, rect(r.right() - 82.0, base, 36.0, 36.0), if o.keys { '\u{e70d}' } else { '\u{e765}' }, Act::Keys);
        }
        let f = rect(r.x + 50.0, r.y + bar_h + 13.0, pane.w - 170.0, r.h - bar_h - 27.0);
        self.field(Field::Composer, f, "Message", false);
        self.draw_send(o, rect(r.right() - 42.0, base, 36.0, 36.0));
    }

    /// Sends what is there. With nothing written, it is the microphone.
    fn draw_send(&mut self, o: &Open, s: Rect) {
        let voice = self.records(o);
        let ready = voice || self.edits[Field::Composer as usize].text.iter().any(|c| *c > 32);
        let t = self.pop(6, 0, ready as u8 as f32);
        let act = if ready || o.editing.is_some() { Act::Send } else { Act::Record };
        let near = self.glow(-25, &act);
        let held = self.press(-25, s, &act, near);
        let old = self.g.pose(0.88 + 0.12 * t, (s.x + 18.0, s.y + 18.0), (0.0, 0.0));
        self.g.fill(s, 18.0, mix(RAISED, WHITE, t));
        let glyph = match act {
            Act::Record => '\u{e720}',
            _ if o.editing.is_some() => '\u{e73e}',
            _ => '\u{e74a}',
        };
        self.g.icon(glyph, Font::Icon, s, mix(mix(DIM, TEXT, near), BLACK, t));
        self.g.unpose(old);
        self.leave(held);
        self.on(s, act);
    }
}

fn poll_height(p: &Poll) -> f32 {
    let note = !p.solution.is_empty() && (p.closed || p.voted());
    p.answers.len() as f32 * 36.0 + 20.0 + if note { 22.0 } else { 0.0 }
}

impl Lay {
    /// The footer may only join the text's last line when text is the last thing in the bubble.
    fn footer_inline(&self, m: &Msg) -> bool {
        m.web.is_none() && m.reactions.is_empty()
    }
}
