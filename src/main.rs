//! Unofficial Telegram Reworked: a small native client for Windows 11.
//!
//! The UI thread sleeps in `GetMessage` until input, a network event or a
//! one-shot timer arrives, and only then draws a frame.
#![windows_subsystem = "windows"]

mod audio;
mod convert;
mod demo;
mod edit;
mod files;
mod gfx;
mod guard;
mod image;
mod json;
mod lottie;
mod manage;
mod media;
mod model;
mod motion;
mod net;
mod over;
mod pages;
mod player;
mod pop;
mod portal;
mod seats;
mod secret;
mod store;
mod stories;
mod ui;
mod update;
mod vault;
mod view;
mod web;
mod whisper;
mod win;

use std::{
    cell::{Cell, RefCell},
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
    core::{PCWSTR, Result, w},
};

use crate::{
    gfx::Gfx,
    model::{AccountId, Cmd, Ev, HERE},
    motion::Motion,
    ui::{Act, Ui},
    vault::{Choice, Toggle},
};

const WM_NET: u32 = WM_APP;
/// Bring the window back, however it is hidden.
const WM_SUMMON: u32 = WM_APP + 1;
/// Something happened on the icon near the clock.
const WM_TRAY: u32 = WM_APP + 2;
/// Quit, as opposed to just closing the window.
const WM_LEAVE: u32 = WM_APP + 3;
const DEMO_PING: usize = 2;
/// The next picture of a GIF or sticker is due.
const CLIPS: usize = 3;
/// Names the window and the mutex. Development builds may run next to the installed app.
const CLASS: PCWSTR = if cfg!(debug_assertions) { w!("TelegramReworked.test") } else { w!("TelegramReworked") };

struct App {
    ui: Ui,
    events: mpsc::Receiver<(AccountId, Ev)>,
    pending: Arc<AtomicBool>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Explorer sends this after it restarted.
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
}

/// Run `f` on the app unless we are being re-entered by a synchronous message.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn main() {
    guard::harden();
    if let Err(e) = run() {
        win::fatal(&format!("Could not start: {}", e.message()));
    }
}

fn run() -> Result<()> {
    let arg = |name| std::env::args().any(|a| a == name);
    // `--background` is how Windows starts it, `--quit` is how the installer stops it.
    let (demo, background, quit) = (arg("--demo"), arg("--background"), arg("--quit"));
    unsafe {
        // One instance only: two processes sharing a session key confuse the server.
        // The demo has no session.
        let _instance = CreateMutexW(None, true, CLASS)?;
        if GetLastError() == ERROR_ALREADY_EXISTS && !demo {
            if let Ok(other) = FindWindowW(CLASS, None)
                && !background
            {
                let mut process = 0;
                GetWindowThreadProcessId(other, Some(&mut process));
                let _ = AllowSetForegroundWindow(process);
                let _ = PostMessageW(Some(other), if quit { WM_LEAVE } else { WM_SUMMON }, WPARAM(0), LPARAM(0));
                if quit && let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, process) {
                    WaitForSingleObject(process, 5000);
                }
            }
            return Ok(());
        }
        let settings = if demo { Default::default() } else { vault::Vault::load() };
        // Nothing to wait for without an account.
        if quit || (background && !settings.in_use()) {
            return Ok(());
        }
        let settings = settings.settings;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = win::icon();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hIconSm: icon,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let island = WNDCLASSEXW { style: CS_HREDRAW, lpfnWndProc: Some(island_proc), hbrBackground: Default::default(), lpszClassName: pop::CLASS, ..class };
        RegisterClassExW(&island);
        TASKBAR.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let dpi = GetDpiForSystem() as i32;
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            CLASS,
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
        win::set_capture_blocked(hwnd, settings.on(Toggle::Capture) && !demo);
        let (cmd, thread) = net::spawn(out.clone());
        let mut ui = Ui::new(hwnd, Gfx::new(hwnd, false)?, cmd.clone(), out, settings.clone(), demo);
        if demo {
            demo::start().into_iter().for_each(|(to, ev)| ui.receive(to, ev));
            ui.act(Act::Chat(2));
            SetTimer(Some(hwnd), DEMO_PING, 2500, None);
        } else {
            let _ = cmd.send((HERE, Cmd::Start(settings.clone())));
            ui.schedule();
        }
        APP.with(|a| *a.borrow_mut() = Some(App { ui, events, pending }));
        // Applies the custom frame before the first paint.
        SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)?;
        let place = settings.place.filter(|_| settings.on(Toggle::Remember));
        if background && settings.get(Choice::Idle) == 0 {
            // The window waits in its place until somebody opens it.
            if let Some(p) = place {
                win::place(hwnd, p, SW_HIDE);
            }
            with(|a| a.ui.hide());
        } else if background {
            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
        } else {
            match place {
                Some(p) => win::place(hwnd, p, if p[4] == 1 { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL }),
                None => _ = ShowWindow(hwnd, SW_SHOWDEFAULT),
            }
        }
        win::set_on_top(hwnd, settings.on(Toggle::OnTop));

        let mut m = MSG::default();
        loop {
            // Drawing blocks on vsync, so animations run at the monitor's rate and
            // everything else waits here without using any CPU.
            if with(|a| a.ui.moving() || a.ui.pop.as_ref().is_some_and(|p| p.moving())) == Some(true) {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    if m.message == WM_QUIT {
                        return finish(cmd, thread);
                    }
                    dispatch(&m);
                }
                if with(|a| a.ui.moving()) == Some(true) {
                    render();
                }
                with(|a| {
                    if a.ui.pop.as_ref().is_some_and(|p| p.moving()) {
                        a.ui.draw_pop();
                    }
                });
            } else {
                if GetMessageW(&mut m, None, 0, 0).0 <= 0 {
                    return finish(cmd, thread);
                }
                dispatch(&m);
            }
        }
    }
}

fn finish(cmd: net::Commands, thread: std::thread::JoinHandle<()>) -> Result<()> {
    #[cfg(debug_assertions)]
    with(|a| a.ui.g.report("window"));
    let _ = cmd.send((HERE, Cmd::Quit));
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
            // Covered by another window: jump to the end of all animations instead of spinning.
            Ok(false) => {
                let motion = std::mem::replace(&mut a.ui.motion, Motion::Off);
                let _ = a.ui.draw();
                (a.ui.motion, a.ui.animating, a.ui.dirty) = (motion, false, false);
            }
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
                    None | Some(Act::Block | Act::Msg(_) | Act::CloseMenu | Act::CloseSheet) => IDC_ARROW,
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
                    while let Ok((account, ev)) = a.events.try_recv() {
                        a.ui.receive(account, ev);
                    }
                });
                return LRESULT(0);
            }
            WM_TIMER => {
                if wp.0 == CLIPS {
                    let _ = KillTimer(Some(hwnd), CLIPS);
                    with(|a| a.ui.dirty = true);
                } else if wp.0 == DEMO_PING {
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
            WM_SUMMON => {
                if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                    let _ = SetForegroundWindow(hwnd);
                    return LRESULT(0);
                }
                if IsIconic(hwnd).as_bool() {
                    // WM_SIZE does the rest.
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    // Draw before showing, so that nothing flashes.
                    with(|a| {
                        a.ui.set_visible(true);
                        let _ = a.ui.g.resize();
                    });
                    render();
                    // Its place was noted right before it was hidden.
                    let full = with(|a| a.ui.settings.place.is_some_and(|p| p[4] == 1)) == Some(true);
                    let _ = ShowWindow(hwnd, if full { SW_SHOWMAXIMIZED } else { SW_SHOW });
                }
                let _ = SetForegroundWindow(hwnd);
                return LRESULT(0);
            }
            WM_TRAY => {
                match lp.0 as u32 {
                    WM_LBUTTONUP => _ = PostMessageW(Some(hwnd), WM_SUMMON, WPARAM(0), LPARAM(0)),
                    WM_RBUTTONUP => match win::menu(hwnd, &[w!("Open"), w!("Lock"), w!("Quit")]) {
                        1 => _ = PostMessageW(Some(hwnd), WM_SUMMON, WPARAM(0), LPARAM(0)),
                        2 => _ = with(|a| a.ui.lock()),
                        3 => _ = PostMessageW(Some(hwnd), WM_LEAVE, WPARAM(0), LPARAM(0)),
                        _ => {}
                    },
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CLOSE if with(|a| a.ui.stays()) == Some(true) => {
                with(|a| a.ui.closing());
                let _ = ShowWindow(hwnd, SW_HIDE);
                with(|a| a.ui.hide());
                let _ = EmptyWorkingSet(GetCurrentProcess());
                return LRESULT(0);
            }
            WM_CLOSE | WM_LEAVE => {
                with(|a| a.ui.closing());
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            // Windows shuts down, or an installer needs the file.
            WM_ENDSESSION if wp.0 != 0 => {
                with(|a| a.ui.closing());
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                win::tray(hwnd, WM_TRAY, None);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ if msg == TASKBAR.get() => _ = with(|a| a.ui.renew_tray()),
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

/// The desktop island never gets the focus or any keys.
extern "system" fn island_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER => _ = with(|a| a.ui.pop_tick()),
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let (x, y) = point(lp);
                with(|a| {
                    let s = a.ui.pop.as_ref().map_or(1.0, |p| p.g.scale);
                    a.ui.pop_mouse(x as f32 / s, y as f32 / s, msg);
                });
            }
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
                return LRESULT(1);
            }
            WM_PAINT => _ = ValidateRect(Some(hwnd), None),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}
