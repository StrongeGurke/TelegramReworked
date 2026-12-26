//! Everything you see. Immediate-mode drawing on pure black: lit pixels are
//! the only pixels that cost power on an OLED panel.

use std::time::Instant;

use qrcodegen::{QrCode, QrCodeEcc};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;

use crate::{
    gfx::{self, Align, Color, Font, Rect, metrics, rect},
    model::*,
    motion::{Motion, QUICK, SCROLL, SMOOTH, Spring, ease_out},
    net,
    ui::*,
    vault::{Choice, Toggle, built_in_key},
    win,
};

const TEXT: Color = 0xffffffff;
const DIM: Color = 0xffa1a1a8;
const FAINT: Color = 0xff6c6c74;
const LINE: Color = 0x17ffffff;
const CARD: Color = 0xff0c0c0d;
/// Around everything that floats.
const EDGE: Color = 0x29ffffff;
type Undo = (bool, windows_numerics::Matrix3x2);
const RAISED: Color = 0xff1c1c1f;
const WHITE: Color = 0xffffffff;
const BLACK: Color = 0xff000000;
const GREEN: Color = 0xff32d74b;
const AMBER: Color = 0xffffb340;
const RED: Color = 0xffff453a;

pub const TITLE: f32 = 50.0;
const HEADER: f32 = 60.0;

fn fade(c: Color, a: f32) -> Color {
    let alpha = (c >> 24) as f32 * a.clamp(0.0, 1.0);
    (alpha as u32) << 24 | c & 0xffffff
}

fn mix(a: Color, b: Color, t: f32) -> Color {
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

        let place = match &self.screen {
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
        if self.screen == Screen::Main {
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
                let what = if self.show_settings { 1 } else { self.open.as_ref().map_or(0, |o| o.id) };
                let t = self.enter(1, what);
                // In a narrow window a chat slides in like a page.
                let old = self.arrive(t, (if compact { 48.0 } else { 14.0 }, 0.0));
                if self.show_settings {
                    self.draw_settings(pane);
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
        self.draw_viewer();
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
    fn follow(&mut self, id: i64, to: f32) -> f32 {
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
    fn swing(&mut self, id: i64, to: f32) -> f32 {
        let mut s = self.eased.get(&(18, id)).copied().unwrap_or(Spring::rest(to));
        if self.motion == Motion::Full {
            self.animating |= s.bounce(to, self.dt, 0.05);
        } else {
            s = Spring::rest(to);
        }
        self.eased.insert((18, id), s);
        s.at
    }

    fn card(&self, r: Rect) {
        self.g.fill(r, 22.0, CARD);
        self.g.stroke(r, 22.0, LINE);
    }

    /// Shows where you are in a list, brighter while it moves.
    fn thumb(&mut self, id: i64, view: Rect, at: f32, to: f32, max: f32) {
        let t = self.ease(19, id, ((at - to).abs() > 0.5) as u8 as f32);
        if max > 0.0 {
            let h = (view.h * view.h / (view.h + max)).max(36.0);
            let r = rect(view.right() - 7.0, view.y + 4.0 + at.clamp(0.0, max) / max * (view.h - h - 8.0), 3.0, h);
            self.g.fill(r, 1.5, fade(TEXT, 0.1 + 0.3 * t));
        }
    }

    /// How far an area has faded in since it started showing `what`.
    fn enter(&mut self, area: usize, what: i64) -> f32 {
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
    fn arrive(&mut self, t: f32, (dx, dy): (f32, f32)) -> Undo {
        let faded = self.g.fade(t);
        let k = if self.motion == Motion::Full { 1.0 - t } else { 0.0 };
        (faded, self.g.pose(1.0, (0.0, 0.0), (self.g.snap(dx * k), self.g.snap(dy * k))))
    }

    /// Fade by `t` and grow out of a point. Undo with `leave`.
    fn grow(&mut self, t: f32, from: f32, at: (f32, f32)) -> Undo {
        let faded = self.g.fade(t);
        let scale = if self.motion == Motion::Full { from + (1.0 - from) * t } else { 1.0 };
        (faded, self.g.pose(scale, at, (0.0, 0.0)))
    }

    fn leave(&mut self, (faded, pose): Undo) {
        self.g.unpose(pose);
        self.g.unfade(faded);
    }

    /// Buttons come closer under the mouse (`t`) and give way while held down.
    fn press(&mut self, id: i64, r: Rect, act: &Act, t: f32) -> Undo {
        let held = self.pressed.as_ref() == Some(act) && self.hot(act);
        let held = self.ease(10, id, held as u8 as f32);
        // Small ones need more to be noticed.
        let k = if self.motion == Motion::Full { (36.0 / r.w).clamp(0.3, 1.0) } else { 0.0 };
        (false, self.g.pose(1.0 + k * (0.05 * t - 0.1 * held), (r.x + r.w / 2.0, r.y + r.h / 2.0), (0.0, 0.0)))
    }

    /// How far below its place something still is, `i` steps into a cascade that started at `since`.
    fn rise(&mut self, since: Instant, i: usize) -> f32 {
        let t = (since.elapsed().as_secs_f32() - 0.03 * i.min(14) as f32) / 0.55;
        if t >= 1.0 || self.motion != Motion::Full {
            return 0.0;
        }
        self.animating = true;
        self.g.snap(26.0 * (1.0 - ease_out(t)))
    }

    fn hot(&self, act: &Act) -> bool {
        self.hover.as_ref() == Some(act)
    }

    fn on(&mut self, r: Rect, act: Act) {
        if self.live {
            self.hits.push((r, act));
        }
    }

    /// Hover amount for a control, animated.
    fn glow(&mut self, id: i64, act: &Act) -> f32 {
        let to = self.hot(act) as u8 as f32;
        self.ease(1, id, to)
    }

    fn pill(&mut self, id: i64, r: Rect, text: &str, primary: bool, act: Act) {
        let t = self.glow(id, &act);
        let (bg, fg) = if primary { (mix(WHITE, 0xffdcdce0, t), BLACK) } else { (mix(RAISED, 0xff2f2f33, t), TEXT) };
        let old = self.press(id, r, &act, t);
        self.g.fill(r, r.h / 2.0, bg);
        self.g.label(text, Font::Bold, r, Align::Center, fg);
        self.leave(old);
        self.on(r, act);
    }

    fn round(&mut self, id: i64, r: Rect, glyph: char, act: Act) {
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
            Link::Online => {
                let unread = self.unread();
                (GREEN, if unread > 0 { format!("{unread} unread") } else { "Connected".into() })
            }
            Link::Connecting => (AMBER, "Connecting".into()),
            Link::Offline => (FAINT, "Offline".to_string()),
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

    fn avatar(&mut self, c: &Chat, r: Rect) {
        let radius = r.w / 2.0;
        if let Some(p) = c.photo.as_ref().filter(|_| self.settings.on(Toggle::Avatars)) {
            // The large one in the island is a picture of its own.
            let (key, side) = if r.w > 60.0 { (Self::avatar_key(p) ^ 0xb16, 72.0) } else { (Self::avatar_key(p), 56.0) };
            self.want(key, &ImageSrc::Avatar(p.clone()), side);
            if self.picture(key, r, radius) {
                return;
            }
        }
        const TINTS: [Color; 6] = [0xff2b3a55, 0xff3a2b4f, 0xff234238, 0xff4a3326, 0xff45273a, 0xff2c3f48];
        self.g.fill(r, radius, TINTS[c.id.unsigned_abs() as usize % TINTS.len()]);
        if c.kind == Kind::Saved {
            return self.g.icon('\u{e734}', Font::Icon, r, TEXT);
        }
        let initials: String = c.name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).collect();
        let font = match r.w {
            60.0.. => Font::Huge,
            44.0.. => Font::Title,
            _ => Font::Bold,
        };
        self.g.label(&initials.to_uppercase(), font, r, Align::Center, TEXT);
    }

    fn picture(&mut self, key: u64, r: Rect, radius: f32) -> bool {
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

    fn boxed_field(&mut self, f: Field, r: Rect, hint: &str, mask: bool) {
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
                let paused = setup && screen == Screen::Phone && self.settings.paused > net::now();
                let go = if paused && !busy { "Try anyway" } else { go };
                let hint = |h: &str| if h.is_empty() { "Checked without ever being sent".to_string() } else { format!("Hint: {h}") };
                let (title, sub, field) = match &screen {
                    Screen::Phone if paused => {
                        let (at, now) = (self.settings.paused, net::now());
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
            self.g.text(&l, x, y, fade(0xffff8a80, t));
        }
    }

    // -------------------------------------------------------- sidebar

    fn draw_sidebar(&mut self, r: Rect) {
        let top = r.y + 56.0;
        let ids = self.listed();
        let searching = !self.edits[Field::Search as usize].text.is_empty();
        let local = ids.len();
        let mut order = ids;
        if searching {
            let more: Vec<ChatId> = self.found.iter().flatten().map(|c| c.id).filter(|id| !order.contains(id)).collect();
            order.extend(more);
        }
        let row = if self.settings.on(Toggle::Dense) { 52.0 } else { 68.0 };

        let view = rect(r.x, top, r.w, r.bottom() - top);
        let max = (order.len() as f32 * row + 40.0 - view.h).max(0.0);
        self.list_scroll.1 = self.list_scroll.1.clamp(0.0, max);
        self.list_scroll.0 = self.glide(self.list_scroll);
        let scroll = self.g.snap(self.list_scroll.0.at);
        self.g.clip(view);
        // Chats that change places glide there; typing in the search box must not shuffle them.
        if searching || self.motion != Motion::Full {
            self.places.clear();
        }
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
        let now = net::now();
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
            (false, false) if order.is_empty() && self.link == Link::Online => "No chats yet",
            _ => "",
        };
        self.g.label(note, Font::Caption, rect(r.x, end + 6.0, r.w, 24.0), Align::Center, FAINT);
        self.g.unclip();
        self.thumb(0, view, self.list_scroll.0.at, self.list_scroll.1, max);
        if self.more_chats && !self.loading_chats && !searching && end < view.bottom() + 600.0 && self.link == Link::Online {
            self.loading_chats = true;
            self.send(Cmd::MoreChats);
        }

        self.g.fill(rect(r.x, r.y, r.w, 56.0), 0.0, BLACK);
        self.on(rect(r.x, r.y, r.w, 56.0), Act::Block);
        let search = rect(r.x + 12.0, r.y + 6.0, r.w - 68.0, 40.0);
        let t = self.ease(3, Field::Search as i64, (self.focus == Some(Field::Search)) as u8 as f32);
        self.g.fill(search, 20.0, CARD);
        self.g.stroke(search, 20.0, mix(LINE, 0x66ffffff, t));
        self.g.icon('\u{e721}', Font::Icon, rect(search.x + 6.0, search.y, 34.0, 40.0), FAINT);
        self.field(Field::Search, rect(search.x + 42.0, search.y, search.w - 58.0, 40.0), "Search", false);
        self.round(-20, rect(r.right() - 48.0, r.y + 7.0, 38.0, 38.0), '\u{e713}', Act::Settings);
    }

    /// One step of smooth scrolling towards the target.
    fn glide(&mut self, (mut s, to): (Spring, f32)) -> Spring {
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
        let date = if c.date > 0 { win::short_date(c.date, now) } else { String::new() };
        let dw = self.g.width(&date, Font::Caption);
        self.g.label(&date, Font::Caption, rect(x, r.y + y1, r.right() - 14.0 - x, 20.0), Align::Right, FAINT);
        let mut name_w = r.right() - 24.0 - dw - x;
        if c.muted {
            let nw = self.g.width(&c.name, Font::Bold).min(name_w - 18.0);
            self.g.icon('\u{e74f}', Font::IconSmall, rect(x + nw + 5.0, r.y + y1, 12.0, 21.0), FAINT);
            name_w -= 18.0;
        }
        self.g.label(&c.name, Font::Bold, rect(x, r.y + y1, name_w, 20.0), Align::Left, TEXT);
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
        let lines = self.g.layout(&self.edits[Field::Composer as usize].text, Font::Msg, pane.w - 150.0);
        let field_h = self.follow(1, metrics(&lines).height.clamp(19.0, 171.0));
        let bar_h = self.follow(2, if o.reply.is_some() || o.editing.is_some() { 46.0 } else { 0.0 });
        let composer = rect(pane.x + 12.0, pane.bottom() - field_h - 27.0 - 12.0 - bar_h, pane.w - 24.0, field_h + 27.0 + bar_h);
        let view = rect(pane.x, pane.y + HEADER, pane.w, composer.y - 8.0 - pane.y - HEADER);

        let was_far = o.scroll.at > 60.0;
        self.make_room(&mut o, &chat, view.w);
        o.scroll = self.glide((o.scroll, o.target));
        let filled = !o.rows.is_empty() as u8 as f32;
        if self.motion == Motion::Off || (filled > 0.0 && !o.loading && o.rows.iter().all(|r| r.msg.id < 0)) {
            o.shown = Spring::rest(1.0);
        }
        self.animating |= filled > 0.0 && o.shown.glide(1.0, self.dt, SCROLL, 0.002);
        self.g.clip(view);
        let old = self.arrive(if filled > 0.0 { o.shown.at } else { 1.0 }, (0.0, 0.0));
        self.draw_rows(&mut o, &chat, view);
        self.leave(old);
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
        self.avatar(&chat, rect(x, head.y + 9.0, 40.0, 40.0));
        let tw = pane.right() - x - 70.0;
        self.g.label(&chat.name, Font::Bold, rect(x + 52.0, head.y + 9.0, tw, 20.0), Align::Left, TEXT);
        let typing = o.typing.is_some();
        let status = if typing { "typing…" } else { &chat.status };
        let color = if typing || chat.status == "online" { GREEN } else { DIM };
        self.g.label(status, Font::Caption, rect(x + 52.0, head.y + 29.0, tw, 18.0), Align::Left, color);

        self.draw_composer(&mut o, &chat, composer, bar_h, pane);

        let t = self.ease(5, 0, (o.target > 400.0) as u8 as f32);
        if t > 0.0 {
            let b = rect(pane.right() - 58.0, composer.y - 54.0, 40.0, 40.0);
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

    /// Lay out one row if needed. Returns whether it starts a day and whether it joins the row above.
    fn measure(&self, o: &mut Open, i: usize, chat: &Chat, width: f32) -> (bool, bool) {
        let day = i == 0 || win::day(o.rows[i - 1].msg.date) != win::day(o.rows[i].msg.date);
        let grouped = !day && {
            let (a, b) = (&o.rows[i - 1].msg, &o.rows[i].msg);
            a.sender_id == b.sender_id && a.out == b.out && !a.service && !b.service && b.date - a.date < 600
        };
        if o.rows[i].lay.as_ref().is_none_or(|l| l.for_width != width) {
            let quote = o.rows[i].msg.reply_to.map(|id| match o.rows.iter().find(|r| r.msg.id == id) {
                Some(r) => (if r.msg.out { "You".into() } else { r.msg.sender.clone() }, net::preview(&r.msg, Kind::Saved)),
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
            let text = if o.loading { "Loading…" } else { "No messages yet" };
            return self.g.label(text, Font::Body, view, Align::Center, FAINT);
        }
        let now = net::now();
        let mut y = view.bottom() - 6.0 + self.g.snap(o.scroll.at);
        if let Some(ad) = &o.ad {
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
            if l.footer_inline(m) && end <= inner {
                w = w.max(end);
                inline = true;
            }
            l.text = Some((t, h));
            h += size.height;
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
        l.h = h + gap;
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
            self.draw_media(a, m.id, rect(x, b.y + l.media.y, l.media.w, l.media.h));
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

    fn draw_media(&mut self, a: &Attachment, id: i32, r: Rect) {
        if a.kind == MediaKind::File {
            let act = Act::Save(id);
            let t = self.glow(a.id, &act);
            let c = rect(r.x, r.y + 3.0, 42.0, 42.0);
            self.g.fill(c, 21.0, mix(0x20ffffff, 0x38ffffff, t));
            self.g.icon(if t > 0.5 { '\u{e896}' } else { '\u{e8a5}' }, Font::Icon, c, TEXT);
            self.g.label(&a.title, Font::Bold, rect(r.x + 54.0, r.y + 5.0, r.w - 54.0, 20.0), Align::Left, TEXT);
            self.g.label(&a.detail, Font::Caption, rect(r.x + 54.0, r.y + 25.0, r.w - 54.0, 18.0), Align::Left, DIM);
            return self.on(r, act);
        }
        let sticker = a.kind == MediaKind::Sticker;
        let key = a.id as u64;
        let auto = self.settings.on(Toggle::Photos);
        if let Some(src) = a.image.as_ref().filter(|_| auto) {
            self.want(key, src, 420.0);
        }
        if !sticker {
            self.g.fill(r, 12.0, 0x12ffffff);
        }
        let shown = self.picture(key, r, if sticker { 0.0 } else { 12.0 });
        let mid = rect(r.x + r.w / 2.0 - 24.0, r.y + r.h / 2.0 - 24.0, 48.0, 48.0);
        match a.kind {
            MediaKind::Sticker if !shown => {
                self.g.label(&a.title, Font::Emoji, r, Align::Center, TEXT);
                if !auto {
                    self.on(r, Act::Load(id));
                }
            }
            MediaKind::Sticker => {}
            MediaKind::Video => {
                self.g.fill(mid, 24.0, 0xb0000000);
                self.g.icon('\u{e896}', Font::IconBig, mid, WHITE);
                let text = format!("{} · {}", a.title, a.detail);
                let tag = rect(r.x + 8.0, r.y + 8.0, (self.g.width(&text, Font::Caption) + 16.0).min(r.w - 16.0), 22.0);
                self.g.fill(tag, 11.0, 0xb0000000);
                self.g.label(&text, Font::Caption, rect(tag.x + 8.0, tag.y, tag.w - 12.0, tag.h), Align::Left, WHITE);
                self.on(r, Act::Save(id));
            }
            _ if shown => self.on(r, Act::View(id)),
            _ => {
                let failed = matches!(self.pictures.get(&key), Some(Picture::Failed));
                if failed || !auto {
                    self.g.icon(if failed { '\u{e72c}' } else { '\u{e896}' }, Font::IconBig, mid, DIM);
                    self.on(r, Act::Load(id));
                }
            }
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
        if !chat.can_send {
            let text = if chat.kind == Kind::Channel { "Only admins can post in this channel" } else { "You cannot write in this chat" };
            return self.g.label(text, Font::Body, r, Align::Center, FAINT);
        }
        if let Some(id) = o.editing.or(o.reply) {
            let old = self.arrive(bar_h / 46.0, (0.0, 0.0));
            let title = if o.editing.is_some() { "Edit message" } else { "Reply" };
            let text = o.rows.iter().find(|x| x.msg.id == id).map(|x| net::preview(&x.msg, Kind::Saved)).unwrap_or_default();
            self.g.fill(rect(r.x + 18.0, r.y + 11.0, 3.0, 32.0), 1.5, self.g.link);
            self.g.label(title, Font::CaptionBold, rect(r.x + 30.0, r.y + 10.0, r.w - 90.0, 16.0), Align::Left, self.g.link);
            self.g.label(&text, Font::Caption, rect(r.x + 30.0, r.y + 27.0, r.w - 90.0, 16.0), Align::Left, DIM);
            self.round(-22, rect(r.right() - 44.0, r.y + 9.0, 34.0, 34.0), '\u{e711}', Act::CancelReply);
            self.leave(old);
        }
        let base = r.bottom() - 41.0;
        self.round(-23, rect(r.x + 6.0, base, 36.0, 36.0), '\u{e723}', Act::Attach);
        let f = rect(r.x + 50.0, r.y + bar_h + 13.0, pane.w - 150.0, r.h - bar_h - 27.0);
        self.field(Field::Composer, f, "Message", false);
        let ready = self.edits[Field::Composer as usize].text.iter().any(|c| *c > 32);
        let t = self.pop(6, 0, ready as u8 as f32);
        let s = rect(r.right() - 42.0, base, 36.0, 36.0);
        let near = self.glow(-25, &Act::Send);
        let held = self.press(-25, s, &Act::Send, near * t.min(1.0));
        let old = self.g.pose(0.88 + 0.12 * t, (s.x + 18.0, s.y + 18.0), (0.0, 0.0));
        self.g.fill(s, 18.0, mix(RAISED, WHITE, t));
        self.g.icon(if o.editing.is_some() { '\u{e73e}' } else { '\u{e74a}' }, Font::Icon, s, mix(FAINT, BLACK, t));
        self.g.unpose(old);
        self.leave(held);
        self.on(s, Act::Send);
    }

    // -------------------------------------------------------- overlays

    fn draw_menu(&mut self) {
        let open = self.menu.is_some();
        let t = self.ease(14, 0, open as u8 as f32);
        if open {
            self.closing.0 = self.menu;
        } else if t == 0.0 {
            self.closing.0 = None;
        }
        let Some(Menu { id, x, y }) = self.closing.0 else { return };
        self.live = open;
        let Some(m) = self.open.as_ref().and_then(|o| o.rows.iter().find(|r| r.msg.id == id)).map(|r| r.msg.clone()) else {
            self.live = true;
            return;
        };
        let can_send = self.open_chat().is_some_and(|c| c.can_send);
        let mut items: Vec<(char, &str, Act, Color)> = Vec::new();
        if can_send {
            items.push(('\u{e97a}', "Reply", Act::Reply(id), TEXT));
        }
        if !m.text.is_empty() && !m.protected {
            items.push(('\u{e8c8}', "Copy text", Act::Copy(id), TEXT));
        }
        if m.media.is_some() && !m.protected {
            items.push(('\u{e896}', "Save to Downloads", Act::Save(id), TEXT));
        }
        if m.out && !m.text.is_empty() && !m.service {
            items.push(('\u{e70f}', "Edit", Act::Edit(id), TEXT));
        }
        if m.out || can_send {
            items.push(('\u{e74d}', "Delete", Act::AskDelete(id), RED));
        }
        let (w, h) = (236.0, items.len() as f32 * 38.0 + 62.0);
        let r = rect(x.min(self.g.w - w - 12.0), y.min(self.g.h - h - 12.0).max(TITLE), w, h);
        self.on(rect(0.0, 0.0, self.g.w, self.g.h), Act::CloseMenu);
        let old = self.grow(t, 0.88, (x.clamp(r.x, r.right()), y.clamp(r.y, r.bottom())));
        self.g.fill(r, 22.0, BLACK);
        self.g.stroke(r, 22.0, EDGE);
        self.on(r, Act::Block);
        for (i, emoji) in ["👍", "❤", "😂", "🔥", "😢"].into_iter().enumerate() {
            let b = rect(r.x + 10.0 + i as f32 * 43.5, r.y + 9.0, 42.0, 38.0);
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
            let b = rect(r.x + 7.0, r.y + 54.0 + i as f32 * 38.0, w - 14.0, 37.0);
            let t = self.glow(-50 - i as i64, &act);
            self.g.fill(b, 15.0, fade(RAISED, t));
            let scaled = self.g.unscaled((b.x, b.y + b.h / 2.0));
            self.g.icon(glyph, Font::Icon, rect(b.x + 6.0, b.y, 34.0, b.h), color);
            self.g.label(text, Font::Body, rect(b.x + 46.0, b.y, b.w - 50.0, b.h), Align::Left, color);
            self.g.unpose(scaled);
            self.on(b, act);
        }
        self.leave(old);
        self.live = true;
    }

    fn draw_viewer(&mut self) {
        let open = self.viewer.is_some();
        let t = self.ease(15, 0, open as u8 as f32);
        if open {
            self.closing.1 = self.viewer;
        } else if t == 0.0 {
            self.closing.1 = None;
        }
        let Some(id) = self.closing.1 else { return };
        self.live = open;
        let row = self.open.as_ref().and_then(|o| o.rows.iter().find(|r| r.msg.id == id));
        let Some((a, protected)) = row.and_then(|r| r.msg.media.clone().map(|a| (a, r.msg.protected))) else {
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
        let big = a.id as u64 ^ 0xb16;
        if open {
            self.want(big, &ImageSrc::Full(a.media.clone()), full.w.max(full.h));
        }
        // The small version stands in until the large one arrives.
        if !matches!(self.pictures.get(&big), Some(Picture::Ready { .. })) || self.eased.get(&(2, big as i64)).is_none_or(|t| t.at < 1.0) {
            self.picture(a.id as u64, r, 14.0);
        }
        self.picture(big, r, 14.0);
        if !protected {
            self.pill(-60, rect(full.w / 2.0 - 70.0, full.h - 58.0, 140.0, 40.0), "Save", false, Act::Save(id));
        }
        self.leave(old);
        self.live = true;
    }

    // -------------------------------------------------------- settings

    fn draw_settings(&mut self, pane: Rect) {
        const TABS: [&str; 6] = ["Look", "Chats", "Alerts", "Privacy", "Network", "Account"];
        let w = (pane.w - 48.0).min(560.0);
        let x = pane.x + (pane.w - w) / 2.0;
        self.pane_scroll.0 = self.glide(self.pane_scroll);
        let view = rect(pane.x + 1.0, pane.y + 108.0, pane.w - 1.0, pane.h - 108.0);
        let tab = self.tab.min(TABS.len() - 1);
        let t = self.enter(2, tab as i64);
        self.g.clip(view);
        let old = self.arrive(t, (0.0, 0.0));
        self.wave = (0, None);
        self.next_wave();
        let top = view.y + 8.0 - self.g.snap(self.pane_scroll.0.at);
        let mut y = top;
        match tab {
            0 => self.tab_look(x, &mut y, w),
            1 => self.tab_chats(x, &mut y, w),
            2 => self.tab_alerts(x, &mut y, w),
            3 => self.tab_privacy(x, &mut y, w),
            4 => self.tab_network(x, &mut y, w),
            _ => self.tab_account(x, &mut y, w),
        }
        if let Some(pose) = self.wave.1.take() {
            self.g.unpose(pose);
        }
        self.leave(old);
        self.g.unclip();
        self.pane_max = (y - top + 24.0 - view.h).max(0.0);
        self.thumb(1, view, self.pane_scroll.0.at, self.pane_scroll.1, self.pane_max);
        self.pane_scroll.1 = self.pane_scroll.1.min(self.pane_max);

        // Title and tabs stay put above the scrolling part.
        self.on(rect(pane.x, pane.y, pane.w, 108.0), Act::Block);
        let mut left = x;
        if self.compact() {
            self.round(-24, rect(x - 8.0, pane.y + 6.0, 38.0, 38.0), '\u{e72b}', Act::Back);
            left += 40.0;
        }
        self.g.label("Settings", Font::Huge, rect(left, pane.y + 6.0, w - 40.0, 38.0), Align::Left, TEXT);
        self.segments(20, rect(x, pane.y + 56.0, w, 40.0), &TABS, tab, Act::Tab);
    }

    fn tab_look(&mut self, x: f32, y: &mut f32, w: f32) {
        // A live sample of the colour and text size below.
        let card = rect(x, *y, w, 118.0);
        self.card(card);
        let accent = self.accent();
        for (i, (text, out)) in [("How does this look?", false), ("Just right", true)].into_iter().enumerate() {
            let bw = self.g.width(text, Font::Msg) + 28.0;
            let b = rect(if out { card.right() - 16.0 - bw } else { x + 16.0 }, *y + 16.0 + i as f32 * 46.0, bw, 40.0);
            self.g.fill(b, 18.0, if out { accent.bubble } else { 0xff1d1d20 });
            self.g.label(text, Font::Msg, b, Align::Center, TEXT);
        }
        *y += 142.0;

        self.section(x, y, "Accent colour");
        let gap = (w - 36.0 - 40.0) / (ACCENTS.len() - 1) as f32;
        self.card(rect(x, *y, w, 68.0));
        let at = self.follow(3, self.settings.get(Choice::Accent) as f32 * gap);
        self.g.stroke(rect(x + 14.0 + at, *y + 10.0, 48.0, 48.0), 24.0, TEXT);
        for (i, a) in ACCENTS.iter().enumerate() {
            let c = rect(x + 18.0 + i as f32 * gap, *y + 14.0, 40.0, 40.0);
            let act = Act::Pick(Choice::Accent, i as u8);
            let near = self.glow(-80 - i as i64, &act);
            let old = self.press(-80 - i as i64, c, &act, near);
            self.g.fill(c, 20.0, a.link);
            self.leave(old);
            self.on(c, act);
        }
        *y += 92.0;

        self.section(x, y, "Message text");
        self.choice(x, y, w, Choice::Text, &["Small", "Normal", "Large", "Huge"]);
        self.section(x, y, "Animations");
        self.choice(x, y, w, Choice::Motion, &["Full", "Fades only", "Off"]);
        if !win::animations_enabled() {
            self.note(x, y, w, "Windows has animations turned off, so nothing moves here either.");
        }
        self.section(x, y, "Window");
        let rows = [
            (Toggle::Dense, "Compact chat list", "Fits more chats on the screen"),
            (Toggle::Remember, "Remember size and position", "Opens where you closed it"),
            (Toggle::OnTop, "Always on top", "Stays above other windows"),
        ];
        self.toggles(x, y, w, &rows);
    }

    fn tab_chats(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "Writing");
        self.toggles(x, y, w, &[(Toggle::EnterSends, "Enter sends", "Off: Enter starts a new line, Ctrl+Enter sends")]);
        self.section(x, y, "Scroll speed");
        self.choice(x, y, w, Choice::Scroll, &["Slow", "Normal", "Fast"]);
        self.section(x, y, "Shortcuts");
        let keys =
            [("Search", "Ctrl + F"), ("Next or previous chat", "Alt + Up / Down"), ("Edit last message", "Up"), ("Settings", "Ctrl + ,"), ("Go back", "Esc")];
        self.card(rect(x, *y, w, keys.len() as f32 * 38.0 + 12.0));
        *y += 6.0;
        for (what, key) in keys {
            self.g.label(what, Font::Body, rect(x + 18.0, *y, w - 36.0, 38.0), Align::Left, TEXT);
            self.g.label(key, Font::Body, rect(x + 18.0, *y, w - 36.0, 38.0), Align::Right, DIM);
            *y += 38.0;
        }
        *y += 14.0;
    }

    fn tab_alerts(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "Receive messages");
        self.choice(x, y, w, Choice::Idle, &["Always", "While minimised", "While open"]);
        *y -= 16.0;
        let about = match self.settings.get(Choice::Idle) {
            0 => "Closing the window keeps the app near the clock. Quit it there with a right-click.",
            1 => "Closing the window quits the app.",
            _ => "Minimised, the app disconnects completely: no traffic, no messages.",
        };
        self.note(x, y, w, about);
        self.toggles(x, y, w, &[(Toggle::Autostart, "Start with Windows", "Without a window, just to receive messages")]);

        self.section(x, y, "Popups");
        let rows = [
            (Toggle::Popups, "Show new messages", "Muted and archived chats never appear"),
            (Toggle::Desktop, "On the desktop", "At the top of the screen while another window is in front"),
            (Toggle::Previews, "Include the text", "Off: shows only who wrote"),
            (Toggle::Quiet, "Quiet in full screen", "Nothing over games, films and presentations"),
            (Toggle::Sound, "Play a sound", "The Windows chat sound"),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "From");
        self.choice(x, y, w, Choice::Who, &["Everyone", "No channels", "People only"]);
        self.section(x, y, "Where on the desktop");
        self.choice(x, y, w, Choice::Spot, &["Left", "Centre", "Right"]);
        self.section(x, y, "How long");
        self.choice(x, y, w, Choice::Stay, &["4 s", "6 s", "10 s", "20 s"]);
        self.pill(-66, rect(x, *y, w, 46.0), "Show an example", false, Act::Example);
        *y += 56.0;
    }

    fn tab_privacy(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "On this PC");
        let rows = [
            (Toggle::Capture, "Hide from screen capture", "Screenshots, recordings and Windows Recall see nothing"),
            (Toggle::Photos, "Load photos on screen", "Off: nothing downloads until you click it"),
            (Toggle::Avatars, "Load profile photos", "Off: shows initials instead"),
        ];
        self.toggles(x, y, w, &rows);
        self.section(x, y, "Your account, on all devices");
        self.pill(-62, rect(x, *y, w, 46.0), "Lock down account privacy", false, Act::AskLockDown);
        *y += 52.0;
        self.note(x, y, w, "Nobody: number, last seen, birthday, forwards. Contacts only: photo, bio, calls, invites.");
        self.section(x, y, "Logged-in devices");
        match self.devices.clone() {
            None => {
                self.pill(-63, rect(x, *y, w, 46.0), "Show devices", false, Act::Devices);
                *y += 54.0;
            }
            Some(list) if list.is_empty() => {
                self.g.label("Loading devices…", Font::Body, rect(x, *y, w, 46.0), Align::Center, FAINT);
                *y += 54.0;
            }
            Some(list) => {
                self.card(rect(x, *y, w, list.len() as f32 * 58.0));
                for (i, d) in list.iter().enumerate() {
                    self.g.label(&d.name, Font::Bold, rect(x + 18.0, *y + 10.0, w - 130.0, 20.0), Align::Left, TEXT);
                    self.g.label(&d.place, Font::Caption, rect(x + 18.0, *y + 31.0, w - 130.0, 18.0), Align::Left, DIM);
                    let b = rect(x + w - 92.0, *y + 13.0, 76.0, 32.0);
                    if d.current {
                        self.g.label("This PC", Font::Caption, b, Align::Center, GREEN);
                    } else {
                        self.pill(-70 - i as i64, b, "End", false, Act::EndDevice(d.hash));
                    }
                    *y += 58.0;
                }
                *y += 8.0;
            }
        }
    }

    fn tab_network(&mut self, x: f32, y: &mut f32, w: f32) {
        self.section(x, y, "Proxy");
        self.boxed_field(Field::Proxy, rect(x, *y, w - 110.0, 46.0), "SOCKS5, e.g. 127.0.0.1:9050 for Tor", false);
        self.pill(-61, rect(x + w - 100.0, *y, 100.0, 46.0), "Apply", false, Act::ApplyProxy);
        *y += 52.0;
        self.note(x, y, w, "With a proxy set there is no fallback to a direct connection.");
    }

    fn tab_account(&mut self, x: f32, y: &mut f32, w: f32) {
        self.card(rect(x, *y, w, 76.0));
        self.g.fill(rect(x + 16.0, *y + 14.0, 48.0, 48.0), 24.0, self.accent().bubble);
        let initial: String = self.me.chars().take(1).flat_map(char::to_uppercase).collect();
        self.g.label(&initial, Font::Title, rect(x + 16.0, *y + 14.0, 48.0, 48.0), Align::Center, self.g.link);
        let key = match (self.settings.api_id, built_in_key()) {
            (0, None) => "Demo".into(),
            (0, _) => "Uses the API key built into this app".into(),
            (id, _) => format!("Uses your own API key {id}"),
        };
        self.g.label(&self.me, Font::Bold, rect(x + 80.0, *y + 18.0, w - 96.0, 20.0), Align::Left, TEXT);
        self.g.label(&key, Font::Caption, rect(x + 80.0, *y + 39.0, w - 96.0, 18.0), Align::Left, DIM);
        *y += 92.0;
        self.pill(-64, rect(x, *y, w, 46.0), "Log out and wipe this PC", false, Act::AskLogOut);
        *y += 52.0;
        self.note(x, y, w, "Removes the session here and on Telegram's servers. Your settings stay.");
        self.section(x, y, "About");
        let url = "https://github.com/StrongeGurke/TelegramReworked";
        self.pill(-65, rect(x, *y, w, 46.0), "Source code and updates", false, Act::Link { url: url.into(), ask: false });
        *y += 52.0;
        self.note(x, y, w, concat!("Unofficial Telegram Reworked ", env!("CARGO_PKG_VERSION"), ", an independent app using the Telegram API."));
    }

    // Building blocks. Each one moves `y` below itself.

    /// What follows arrives together, a moment after what came before.
    fn next_wave(&mut self) {
        let i = self.wave.0;
        let dy = self.rise(self.born[1], i * 2);
        if let Some(pose) = self.wave.1.take() {
            self.g.unpose(pose);
        }
        self.wave = (i + 1, Some(self.g.pose(1.0, (0.0, 0.0), (0.0, dy))));
    }

    fn section(&mut self, x: f32, y: &mut f32, name: &str) {
        self.next_wave();
        self.g.label(name, Font::CaptionBold, rect(x + 4.0, *y, 300.0, 18.0), Align::Left, DIM);
        *y += 26.0;
    }

    fn note(&self, x: f32, y: &mut f32, w: f32, text: &str) {
        self.g.label(text, Font::Caption, rect(x + 4.0, *y, w - 8.0, 18.0), Align::Left, FAINT);
        *y += 36.0;
    }

    fn toggles(&mut self, x: f32, y: &mut f32, w: f32, rows: &[(Toggle, &str, &str)]) {
        self.card(rect(x, *y, w, rows.len() as f32 * 62.0));
        for (i, (t, name, about)) in rows.iter().enumerate() {
            let r = rect(x, *y, w, 62.0);
            if i > 0 {
                self.g.fill(rect(x + 18.0, r.y, w - 36.0, 1.0), 0.0, LINE);
            }
            self.g.label(name, Font::Bold, rect(x + 18.0, r.y + 11.0, w - 100.0, 20.0), Align::Left, TEXT);
            self.g.label(about, Font::Caption, rect(x + 18.0, r.y + 32.0, w - 100.0, 18.0), Align::Left, DIM);
            let a = self.swing(-100 - *t as i64, self.settings.on(*t) as u8 as f32 * 100.0) / 100.0;
            let act = Act::Toggle(*t);
            let near = self.glow(-900 - *t as i64, &act);
            let held = self.pressed.as_ref() == Some(&act) && self.hot(&act);
            let held = self.ease(16, *t as i64, held as u8 as f32);
            let k = rect(r.right() - 66.0, r.y + 17.0, 48.0, 28.0);
            self.g.fill(k, 14.0, mix(mix(RAISED, 0xff2f2f33, near), WHITE, a));
            self.g.stroke(k, 14.0, LINE);
            // The knob stretches while held, towards where it will go.
            let knob = 22.0 + 4.0 * held;
            self.g.fill(rect(k.x + 3.0 + a * (42.0 - knob), k.y + 3.0, knob, 22.0), 11.0, mix(DIM, BLACK, a));
            self.on(r, act);
            *y += 62.0;
        }
        *y += 24.0;
    }

    fn choice(&mut self, x: f32, y: &mut f32, w: f32, c: Choice, names: &[&str]) {
        let now = self.settings.get(c) as usize;
        self.segments(30 + c as i64 * 10, rect(x, *y, w, 44.0), names, now, |i| Act::Pick(c, i as u8));
        *y += 68.0;
    }

    /// A row of options with a marker that slides to the chosen one.
    fn segments(&mut self, id: i64, r: Rect, names: &[&str], now: usize, act: impl Fn(usize) -> Act) {
        self.g.fill(r, r.h / 2.0, CARD);
        self.g.stroke(r, r.h / 2.0, LINE);
        let cell = (r.w - 8.0) / names.len() as f32;
        // One edge hurries ahead and swings, the other follows: the marker stretches on its way.
        let left = self.follow(id, now as f32 * 100.0) / 100.0;
        let right = self.swing(id, now as f32 * 100.0) / 100.0 + 1.0;
        let wide = ((right - left) * cell).max(r.h);
        let marker = rect(r.x + 4.0 + left * cell, r.y + 4.0, wide.min(r.w - 8.0 - left * cell), r.h - 8.0);
        let font = if cell < 76.0 { Font::CaptionBold } else { Font::Bold };
        let place = |i: usize| rect(r.x + 4.0 + i as f32 * cell, r.y, cell, r.h);
        for (i, name) in names.iter().enumerate() {
            let act = act(i);
            let hot = self.glow(-1000 - id * 10 - i as i64, &act);
            self.g.label(name, font, place(i), Align::Center, mix(DIM, TEXT, hot));
            self.on(place(i), act);
        }
        // The names turn black exactly where the marker is.
        self.g.fill(marker, marker.h / 2.0, WHITE);
        self.g.clip(marker);
        names.iter().enumerate().for_each(|(i, name)| self.g.label(name, font, place(i), Align::Center, BLACK));
        self.g.unclip();
    }
}

impl Lay {
    /// The footer may only join the text's last line when text is the last thing in the bubble.
    fn footer_inline(&self, m: &Msg) -> bool {
        m.web.is_none() && m.reactions.is_empty()
    }
}
