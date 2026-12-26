//! Unofficial Telegram Reworked: a small native client for Windows 11.
//!
//! The UI thread sleeps in `GetMessage` until input, a network event or a
//! one-shot timer arrives, and only then draws a frame.
#![windows_subsystem = "windows"]

mod demo;
mod edit;
mod files;
mod gfx;
mod image;
mod model;
mod motion;
mod net;
mod portal;
mod ui;
mod vault;
mod view;
mod win;

use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use critical_section as _;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, ProcessStatus::EmptyWorkingSet, Threading::*},
        UI::{Controls::WM_MOUSELEAVE, HiDpi::*, Input::Ime::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};

use crate::{
    gfx::Gfx,
    model::{Cmd, Ev},
    ui::{Act, Ui},
    vault::Toggle,
};

const WM_NET: u32 = WM_APP;
const DEMO_PING: usize = 2;

struct App {
    ui: Ui,
    events: mpsc::Receiver<Ev>,
    pending: Arc<AtomicBool>,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Run `f` on the app unless we are being re-entered by a synchronous message.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn main() {
    if let Err(e) = run() {
        win::fatal(&format!("Could not start: {}", e.message()));
    }
}

fn run() -> Result<()> {
    let demo = std::env::args().any(|a| a == "--demo");
    unsafe {
        // One instance only: two processes sharing a session key confuse the server.
        // The demo has no session, and development builds may run next to the installed app.
        let _instance = CreateMutexW(None, true, if cfg!(debug_assertions) { w!("TelegramReworked.test") } else { w!("TelegramReworked") })?;
        if GetLastError() == ERROR_ALREADY_EXISTS && !demo {
            if let Ok(other) = FindWindowW(w!("TelegramReworked"), None) {
                let _ = ShowWindow(other, SW_RESTORE);
                let _ = SetForegroundWindow(other);
            }
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = LoadIconW(Some(instance), windows::core::PCWSTR(1 as _)).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hIconSm: icon,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: w!("TelegramReworked"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let dpi = GetDpiForSystem() as i32;
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("TelegramReworked"),
            w!("Unofficial Telegram Reworked"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1080 * dpi / 96,
            740 * dpi / 96,
            None,
            None,
            Some(instance),
            None,
        )?;
        dwm(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        dwm(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32);
        dwm(hwnd, DWMWA_BORDER_COLOR, 0x001e1c1c);
        DragAcceptFiles(hwnd, true);

        let (tx, events) = mpsc::channel();
        let pending = Arc::new(AtomicBool::new(false));
        let (flag, target) = (pending.clone(), hwnd.0 as usize);
        // Coalesce bursts of events into a single window message.
        let wake = move || {
            if !flag.swap(true, Ordering::AcqRel) {
                let _ = PostMessageW(Some(HWND(target as _)), WM_NET, WPARAM(0), LPARAM(0));
            }
        };
        let out = net::Out { tx, wake: Arc::new(wake) };
        let settings = if demo { Default::default() } else { vault::Vault::load().settings };
        win::set_capture_blocked(hwnd, settings.on(Toggle::Capture) && !demo);
        let (cmd, thread) = net::spawn(out.clone());
        let mut ui = Ui::new(hwnd, Gfx::new(hwnd)?, cmd.clone(), out, settings.clone(), demo);
        if demo {
            demo::start().into_iter().for_each(|e| ui.event(e));
            ui.act(Act::Chat(2));
            SetTimer(Some(hwnd), DEMO_PING, 2500, None);
        } else {
            let _ = cmd.send(Cmd::Start(settings.clone()));
        }
        APP.with(|a| *a.borrow_mut() = Some(App { ui, events, pending }));
        // Applies the custom frame before the first paint.
        SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)?;
        match settings.place.filter(|_| settings.on(Toggle::Remember)) {
            Some(p) => win::place(hwnd, p),
            None => _ = ShowWindow(hwnd, SW_SHOWDEFAULT),
        }
        win::set_on_top(hwnd, settings.on(Toggle::OnTop));

        let mut m = MSG::default();
        loop {
            // Drawing blocks on vsync, so animations run at the monitor's rate and
            // everything else waits here without using any CPU.
            if with(|a| a.ui.visible && (a.ui.dirty || a.ui.animating)) == Some(true) {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    if m.message == WM_QUIT {
                        return finish(cmd, thread);
                    }
                    dispatch(&m);
                }
                render();
            } else {
                if GetMessageW(&mut m, None, 0, 0).0 <= 0 {
                    return finish(cmd, thread);
                }
                dispatch(&m);
            }
        }
    }
}

/// Development builds report how even and how expensive the frames were.
#[cfg(debug_assertions)]
fn report() {
    let times = with(|a| std::mem::take(&mut a.ui.g.times)).unwrap_or_default();
    // Gaps above 100 ms are rests, not animation.
    let mut gaps: Vec<f32> = times.iter().map(|t| t.0).filter(|t| *t < 100.0).collect();
    let mut work: Vec<f32> = times.iter().map(|t| t.1).collect();
    gaps.sort_by(f32::total_cmp);
    work.sort_by(f32::total_cmp);
    let at = |v: &[f32], p: f32| v.get((v.len() as f32 * p) as usize).copied().unwrap_or(0.0);
    let line = |v: &[f32]| format!("median {:.2} p95 {:.2} p99 {:.2} max {:.2} ms", at(v, 0.5), at(v, 0.95), at(v, 0.99), at(v, 0.99999));
    let slow: Vec<String> = times.iter().enumerate().filter(|(_, t)| t.1 > 6.0).map(|(i, t)| format!("#{i} {:.0}", t.1)).collect();
    eprintln!("frames over 6 ms: {}", slow.join(", "));
    eprintln!("{} frames, gap {}, drawing {}", times.len(), line(&gaps), line(&work));
}

fn finish(cmd: tokio::sync::mpsc::UnboundedSender<Cmd>, thread: std::thread::JoinHandle<()>) -> Result<()> {
    #[cfg(debug_assertions)]
    report();
    let _ = cmd.send(Cmd::Quit);
    let _ = thread.join();
    APP.with(|a| a.borrow_mut().take());
    Ok(())
}

unsafe fn dispatch(m: &MSG) {
    unsafe {
        let _ = TranslateMessage(m);
        DispatchMessageW(m);
    }
}

fn dwm(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: u32) {
    let _ = unsafe { DwmSetWindowAttribute(hwnd, attribute, &value as *const u32 as *const c_void, 4) };
}

fn render() {
    with(|a| {
        if !a.ui.visible {
            return;
        }
        match a.ui.draw() {
            Ok(true) => {}
            // Covered by another window: finish animations instantly instead of spinning.
            Ok(false) => (a.ui.animating, a.ui.dirty) = (false, false),
            // GPU reset or driver update: rebuild once, otherwise give up quietly.
            Err(_) => {
                a.ui.release_gpu();
                a.ui.dirty = a.ui.g.resize().is_ok();
                a.ui.visible = a.ui.dirty;
            }
        }
    });
}

fn point(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

/// Screen coordinates to device-independent client coordinates.
fn client(hwnd: HWND, l: LPARAM) -> (f32, f32) {
    let (x, y) = point(l);
    let mut p = POINT { x, y };
    let _ = unsafe { ScreenToClient(hwnd, &mut p) };
    let s = with(|a| a.ui.g.scale).unwrap_or(1.0);
    (p.x as f32 / s, p.y as f32 / s)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let mouse = || {
            let (x, y) = point(lp);
            let s = with(|a| a.ui.g.scale).unwrap_or(1.0);
            (x as f32 / s, y as f32 / s)
        };
        let button = matches!(wp.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE);
        match msg {
            WM_NCCALCSIZE if wp.0 == 1 => {
                // Keep the system's side borders and shadow, but draw our own title bar.
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                let top = p.rgrc[0].top;
                DefWindowProcW(hwnd, msg, wp, lp);
                p.rgrc[0].top = top;
                if IsZoomed(hwnd).as_bool() {
                    let dpi = GetDpiForWindow(hwnd);
                    p.rgrc[0].top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                }
                return LRESULT(0);
            }
            WM_NCHITTEST => {
                let edge = DefWindowProcW(hwnd, msg, wp, lp);
                if edge.0 != HTCLIENT as isize {
                    return edge;
                }
                let (x, y) = client(hwnd, lp);
                if y < 5.0 && !IsZoomed(hwnd).as_bool() {
                    return LRESULT(HTTOP as isize);
                }
                let code = with(|a| match a.ui.hit(x, y) {
                    Some(Act::Minimize) => HTMINBUTTON,
                    // Lets Windows show the snap layouts flyout.
                    Some(Act::Maximize) => HTMAXBUTTON,
                    Some(Act::Close) => HTCLOSE,
                    None if y < view::TITLE => HTCAPTION,
                    _ => HTCLIENT,
                });
                return LRESULT(code.unwrap_or(HTCLIENT) as isize);
            }
            WM_NCMOUSEMOVE | WM_MOUSEMOVE => {
                let nc = msg == WM_NCMOUSEMOVE;
                let (x, y) = if nc { client(hwnd, lp) } else { mouse() };
                with(|a| a.ui.mouse_move(x, y));
                let flags = if nc { TME_LEAVE | TME_NONCLIENT } else { TME_LEAVE };
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: flags, hwndTrack: hwnd, dwHoverTime: 0 });
                if !nc {
                    return LRESULT(0);
                }
            }
            WM_NCMOUSELEAVE | WM_MOUSELEAVE => _ = with(|a| a.ui.mouse_leave()),
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if button => {
                let (x, y) = client(hwnd, lp);
                with(|a| a.ui.mouse_down(x, y));
                return LRESULT(0);
            }
            WM_NCLBUTTONUP if button => {
                let (x, y) = client(hwnd, lp);
                with(|a| a.ui.mouse_up(x, y));
                return LRESULT(0);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(hwnd);
                let (x, y) = mouse();
                with(|a| if msg == WM_LBUTTONDOWN { a.ui.mouse_down(x, y) } else { a.ui.double_click(x, y) });
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let (x, y) = mouse();
                with(|a| a.ui.mouse_up(x, y));
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let (x, y) = mouse();
                with(|a| a.ui.right_click(x, y));
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let (x, _) = client(hwnd, lp);
                with(|a| a.ui.wheel(x, (wp.0 >> 16) as i16 as f32 / 120.0));
                return LRESULT(0);
            }
            WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
                let id = with(|a| match &a.ui.hover {
                    Some(Act::Focus(_)) => IDC_IBEAM,
                    None | Some(Act::Block | Act::Msg(_) | Act::CloseMenu) => IDC_ARROW,
                    _ => IDC_HAND,
                });
                SetCursor(LoadCursorW(None, id.unwrap_or(IDC_ARROW)).ok());
                return LRESULT(1);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = VIRTUAL_KEY(wp.0 as u16);
                let alt_nav = msg == WM_SYSKEYDOWN && matches!(vk, VK_UP | VK_DOWN);
                if msg == WM_KEYDOWN || alt_nav {
                    with(|a| a.ui.key(vk));
                    return LRESULT(0);
                }
            }
            WM_CHAR => {
                with(|a| a.ui.char(wp.0 as u16));
                return LRESULT(0);
            }
            WM_IME_STARTCOMPOSITION => {
                let at = with(|a| (a.ui.caret, a.ui.g.scale));
                if let Some(((x, y), s)) = at {
                    let p = POINT { x: (x * s) as i32, y: (y * s) as i32 };
                    let himc = ImmGetContext(hwnd);
                    let _ = ImmSetCompositionWindow(himc, &COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: p, ..Default::default() });
                    let _ = ImmReleaseContext(hwnd, himc);
                }
            }
            WM_DROPFILES => {
                let drop = HDROP(wp.0 as _);
                if let Some(path) = win::dropped(drop) {
                    with(|a| a.ui.offer_file(path));
                }
                DragFinish(drop);
                return LRESULT(0);
            }
            WM_NET => {
                with(|a| {
                    a.pending.store(false, Ordering::Release);
                    while let Ok(ev) = a.events.try_recv() {
                        a.ui.event(ev);
                    }
                });
                return LRESULT(0);
            }
            WM_TIMER => {
                if wp.0 == DEMO_PING {
                    let _ = KillTimer(Some(hwnd), DEMO_PING);
                    with(|a| a.ui.event(demo::ping()));
                } else {
                    with(|a| a.ui.timer());
                }
                return LRESULT(0);
            }
            WM_SETTINGCHANGE => _ = with(|a| a.ui.apply_look()),
            WM_ACTIVATE => _ = with(|a| a.ui.focus_changed(wp.0 as u16 != 0)),
            WM_POWERBROADCAST if wp.0 == PBT_APMRESUMEAUTOMATIC as usize => _ = with(|a| a.ui.resumed()),
            WM_SIZE => {
                let minimised = wp.0 == SIZE_MINIMIZED as usize;
                with(|a| {
                    a.ui.set_visible(!minimised);
                    if !minimised {
                        let _ = a.ui.g.resize();
                    }
                });
                if minimised {
                    let _ = EmptyWorkingSet(GetCurrentProcess());
                } else {
                    render();
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                render();
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_GETMINMAXINFO => {
                let dpi = GetDpiForWindow(hwnd) as i32;
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 420 * dpi / 96, y: 560 * dpi / 96 };
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                return LRESULT(0);
            }
            WM_CLOSE => {
                with(|a| a.ui.closing());
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
