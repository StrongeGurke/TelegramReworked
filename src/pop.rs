//! The island on the desktop: a message at the top of the screen while another window
//! is in front. Its window never takes the focus, lets clicks beside the island through,
//! and exists only while it shows something.

use std::{
    collections::HashMap,
    mem::swap,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::*,
        System::{LibraryLoader::GetModuleHandleW, ProcessStatus::EmptyWorkingSet, Threading::GetCurrentProcess},
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, Result, w},
};

use crate::{
    gfx::{Gfx, Rect},
    motion::{Motion, SMOOTH, Spring},
    ui::*,
    vault::{Choice, Toggle},
    win,
};

pub const CLASS: PCWSTR = w!("TelegramReworkedIsland");
const W: f32 = 660.0;
const H: f32 = 170.0;
/// Distance from the top of the screen, and where the island waits above it.
const TOP: f32 = 12.0;
const ABOVE: f32 = -130.0;

pub struct Pop {
    pub hwnd: HWND,
    pub toast: Toast,
    pub leaving: bool,
    /// Seconds it stays. Stops while the mouse is on it.
    left: f32,
    born: Instant,
    ticked: Instant,
    /// Clicks reach whatever is underneath.
    through: bool,
    height: Spring,
    face: Face,
    /// Where it was opened: work area, scale and which side.
    place: (RECT, f32, u8),
    pub dirty: bool,
    // What `Ui` has for its own window as well; they trade places while drawing.
    pub g: Gfx,
    pub pictures: HashMap<u64, Picture>,
    hits: Vec<(Rect, Act)>,
    mouse: (f32, f32),
    hover: Option<Act>,
    pressed: Option<Act>,
    eased: HashMap<(u8, i64), Spring>,
    animating: bool,
    last_frame: Instant,
    dt: f32,
}

impl Pop {
    fn open(toast: Toast, secs: f32, spot: u8) -> Result<Self> {
        let (area, scale) = win::desk();
        let px = |v: f32| (v * scale).round() as i32;
        let w = px(W).min(area.right - area.left);
        let x = area.left + (area.right - area.left - w) * spot as i32 / 2;
        let style = WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
        let (hwnd, g) = unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let hwnd = CreateWindowExW(style, CLASS, None, WS_POPUP, x, area.top, w, px(H), None, None, Some(instance), None)?;
            let g = Gfx::new(hwnd, true).inspect_err(|_| _ = DestroyWindow(hwnd))?;
            (hwnd, g)
        };
        let now = Instant::now();
        Ok(Self {
            hwnd,
            toast,
            leaving: false,
            left: secs,
            born: now,
            ticked: now,
            through: true,
            height: Spring::rest(ABOVE),
            face: Face::default(),
            place: (area, scale, spot),
            dirty: true,
            g,
            pictures: HashMap::new(),
            hits: Vec::new(),
            mouse: (-1.0, -1.0),
            hover: None,
            pressed: None,
            eased: HashMap::new(),
            animating: false,
            last_frame: now,
            dt: 0.0,
        })
    }

    pub fn leave(&mut self) {
        self.leaving = true;
        self.dirty = true;
    }

    pub fn moving(&self) -> bool {
        self.dirty || self.animating
    }

    fn close(mut self) {
        #[cfg(debug_assertions)]
        self.g.report("desktop island");
        self.pictures.clear();
        self.g.release();
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }

    fn point(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        let hover = self.hits.iter().rev().find(|(r, _)| r.has(x, y)).map(|(_, a)| a.clone());
        self.dirty |= hover != self.hover;
        self.hover = hover;
    }

    /// Twenty times a second while it is there: count down and see whether the mouse is on it.
    fn tick(&mut self) {
        let mut at = POINT::default();
        let mut window = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut at);
            let _ = GetWindowRect(self.hwnd, &mut window);
        }
        let (x, y) = ((at.x - window.left) as f32 / self.g.scale, (at.y - window.top) as f32 / self.g.scale);
        // Not at once: a click meant for something else must not land here.
        let on = self.face.at.has(x, y) && !self.leaving && self.born.elapsed() > Duration::from_millis(400);
        if on == self.through {
            self.through = !on;
            unsafe {
                let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                let bit = WS_EX_TRANSPARENT.0 as isize;
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, if on { style & !bit } else { style | bit });
            }
            self.pressed = None;
            self.point(if on { x } else { -1.0 }, y);
        }
        if !on {
            self.left -= self.ticked.elapsed().as_secs_f32();
        }
        self.ticked = Instant::now();
        if self.left <= 0.0 && !self.leaving {
            self.leave();
        }
    }
}

impl Ui {
    pub fn show_on_desktop(&mut self, toast: Toast, secs: f32) {
        let spot = self.settings.get(Choice::Spot);
        let (area, scale) = win::desk();
        if let Some(p) = self.pop.as_mut().filter(|p| p.place == (area, scale, spot)) {
            (p.toast, p.left, p.leaving, p.dirty) = (toast, secs, false, true);
            return;
        }
        // It belongs somewhere else now, so start over there.
        if let Some(p) = self.pop.take() {
            p.close();
        }
        match Pop::open(toast.clone(), secs, spot) {
            Ok(mut p) => {
                p.g.set_look(self.accent().link, 14.0);
                win::set_capture_blocked(p.hwnd, self.settings.on(Toggle::Capture) && !self.demo);
                unsafe {
                    let _ = ShowWindow(p.hwnd, SW_SHOWNOACTIVATE);
                    SetTimer(Some(p.hwnd), 1, 50, None);
                }
                self.pop = Some(p);
            }
            Err(_) => self.show(toast),
        }
    }

    pub fn pop_tick(&mut self) {
        if let Some(p) = &mut self.pop {
            p.tick();
        }
    }

    pub fn pop_mouse(&mut self, x: f32, y: f32, message: u32) {
        let Some(p) = self.pop.as_mut().filter(|p| !p.leaving) else { return };
        p.point(x, y);
        match message {
            WM_LBUTTONDOWN => (p.pressed, p.dirty) = (p.hover.clone(), true),
            WM_LBUTTONUP => {
                p.dirty = true;
                let Some(act) = p.pressed.take().filter(|a| Some(a) == p.hover.as_ref() && *a != Act::Block) else { return };
                p.leave();
                if act != Act::CloseIsland {
                    // An update needs the window too: it shows how far it is.
                    if matches!(act, Act::OpenIn(..) | Act::Update) {
                        let _ = unsafe { PostMessageW(Some(self.hwnd), crate::WM_SUMMON, WPARAM(0), LPARAM(0)) };
                    }
                    self.act(act);
                }
            }
            _ => {}
        }
    }

    fn trade(&mut self, p: &mut Pop) {
        swap(&mut self.g, &mut p.g);
        swap(&mut self.pictures, &mut p.pictures);
        swap(&mut self.hits, &mut p.hits);
        swap(&mut self.mouse, &mut p.mouse);
        swap(&mut self.hover, &mut p.hover);
        swap(&mut self.pressed, &mut p.pressed);
        swap(&mut self.eased, &mut p.eased);
        swap(&mut self.dirty, &mut p.dirty);
        swap(&mut self.animating, &mut p.animating);
        swap(&mut self.last_frame, &mut p.last_frame);
        swap(&mut self.dt, &mut p.dt);
    }

    pub fn draw_pop(&mut self) {
        let Some(mut p) = self.pop.take() else { return };
        self.trade(&mut p);
        let there = self.paint_pop(&mut p);
        self.trade(&mut p);
        if there {
            self.pop = Some(p);
            return;
        }
        p.close();
        if !self.visible {
            let _ = unsafe { EmptyWorkingSet(GetCurrentProcess()) };
        }
    }

    /// Returns whether there is still something to show.
    fn paint_pop(&mut self, p: &mut Pop) -> bool {
        self.start_frame();
        let toast = (!p.leaving).then(|| p.toast.clone());
        let to = if p.leaving { ABOVE } else { TOP };
        let full = self.motion == Motion::Full;
        let mut shown = 1.0;
        if full {
            // It drops in from behind the edge of the screen as a small pill and opens up.
            self.animating |= p.height.glide(to, self.dt, SMOOTH, 0.2);
        } else {
            p.height = Spring::rest(TOP);
            shown = self.ease(9, 0, !p.leaving as u8 as f32);
        }
        let spot = self.settings.get(Choice::Spot) as f32 / 2.0;
        let faded = self.g.fade(shown);
        self.paint_island(&mut p.face, toast, None, (16.0, self.g.w - 32.0, spot), p.height.at);
        self.g.unfade(faded);
        let gone = p.leaving && if full { p.face.at.bottom() < -20.0 } else { shown == 0.0 };
        self.g.end().is_ok() && !gone
    }
}
