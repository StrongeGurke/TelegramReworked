//! Small wrappers around the Windows shell, clipboard and clock.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Media::Audio::*,
        System::{
            Com::*,
            DataExchange::*,
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Memory::*,
            Ole::{CF_HDROP, CF_UNICODETEXT},
            Registry::*,
            Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        },
        UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, PCSTR, PCWSTR, w},
};

pub enum Clip {
    Text(String),
    File(PathBuf),
}

/// Copy text. Unless `history`, keep it out of clipboard history (Win+V) and cloud sync.
/// Returns a number that stays the same as long as nobody else copies something.
pub fn copy(hwnd: HWND, text: &str, history: bool) -> u32 {
    let wide: Vec<u16> = text.replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    let bytes = |v: &[u16]| v.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return 0;
        }
        let _ = EmptyClipboard();
        set_clip(CF_UNICODETEXT.0 as u32, &bytes(&wide));
        if !history {
            for name in [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory"), w!("CanUploadToCloudClipboard")] {
                set_clip(RegisterClipboardFormatW(name), &[0; 4]);
            }
        }
        let _ = CloseClipboard();
        GetClipboardSequenceNumber()
    }
}

/// Empty the clipboard if it still holds what `copy` put there.
pub fn wipe_clip(hwnd: HWND, number: u32) {
    unsafe {
        if GetClipboardSequenceNumber() == number && OpenClipboard(Some(hwnd)).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

unsafe fn set_clip(format: u32, data: &[u8]) {
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else { return };
        let p = GlobalLock(mem) as *mut u8;
        if !p.is_null() {
            p.copy_from_nonoverlapping(data.as_ptr(), data.len());
            let _ = GlobalUnlock(mem);
            // On success the clipboard owns the memory.
            let _ = SetClipboardData(format, Some(HANDLE(mem.0)));
        }
    }
}

pub fn paste(hwnd: HWND) -> Option<Clip> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let clip = if let Ok(h) = GetClipboardData(CF_HDROP.0 as u32) {
            dropped(HDROP(h.0)).map(Clip::File)
        } else if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let mem = HGLOBAL(h.0);
            let p = GlobalLock(mem) as *const u16;
            let text = (!p.is_null()).then(|| {
                let all = std::slice::from_raw_parts(p, GlobalSize(mem) / 2);
                String::from_utf16_lossy(all.split(|c| *c == 0).next().unwrap_or(&[]))
            });
            let _ = GlobalUnlock(mem);
            text.map(Clip::Text)
        } else {
            None
        };
        let _ = CloseClipboard();
        clip
    }
}

/// First regular file in a drop or clipboard file list.
pub fn dropped(drop: HDROP) -> Option<PathBuf> {
    unsafe {
        let mut buf = vec![0; DragQueryFileW(drop, 0, None) as usize + 1];
        DragQueryFileW(drop, 0, Some(&mut buf));
        buf.pop();
        let path = PathBuf::from(String::from_utf16(&buf).ok()?);
        path.is_file().then_some(path)
    }
}

/// The only way this app starts another program: hand an http(s) URL to the browser.
pub fn open_url(url: &str) {
    if let Some(url) = web_url(url) {
        unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };
    }
}

/// Normalise a link and refuse anything that is not plain web.
pub fn web_url(url: &str) -> Option<String> {
    let url = url.trim();
    if url.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '<' | '>' | '\\')) {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(url.into());
    }
    let head = lower.split(['/', '?', '#']).next()?;
    // "javascript:", "file:", "ms-settings:" ... but allow "example.com:8080".
    let scheme = head.split_once(':').is_some_and(|(_, port)| port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()));
    (!scheme && head.contains('.') && !head.starts_with('.')).then(|| format!("https://{url}"))
}

pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or(rest);
    authority.rsplit('@').next().unwrap_or(authority)
}

/// Show a file in Explorer without opening it.
pub fn reveal(path: &Path) {
    unsafe {
        let pidl = ILCreateFromPathW(&HSTRING::from(path));
        if !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
        }
    }
}

/// File picker on its own thread so the UI keeps running.
pub fn pick_file(owner: HWND, done: impl FnOnce(PathBuf) + Send + 'static) {
    let owner = owner.0 as usize;
    std::thread::spawn(move || unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return;
        }
        let pick = || {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            // Do not leave a trace in "Recent files".
            dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT)?;
            dialog.Show(Some(HWND(owner as _)))?;
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string().map(PathBuf::from);
            CoTaskMemFree(Some(name.0 as _));
            windows::core::Result::Ok(path)
        };
        if let Ok(Ok(path)) = pick() {
            done(path);
        }
        CoUninitialize();
    });
}

pub fn set_capture_blocked(hwnd: HWND, blocked: bool) {
    // Development builds stay visible so the UI can be tested.
    let blocked = blocked && !cfg!(debug_assertions);
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, if blocked { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) };
}

/// Local wall-clock time of a Unix timestamp.
pub fn local(t: i64) -> SYSTEMTIME {
    let ticks = ((t.max(0) + 11_644_473_600) * 10_000_000) as u64;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut out) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut out);
    }
    out
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

pub fn clock(t: i64) -> String {
    let l = local(t);
    format!("{:02}:{:02}", l.wHour, l.wMinute)
}

/// Number of local days since the epoch.
pub fn day(t: i64) -> i64 {
    let l = local(t);
    // Civil-from-days inverse (Howard Hinnant).
    let (y, m, d) = (l.wYear as i64 - (l.wMonth <= 2) as i64, l.wMonth as i64, l.wDay as i64);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    y * 365 + y / 4 - y / 100 + y / 400 + doy - 719468
}

pub fn day_name(t: i64, now: i64) -> String {
    let l = local(t);
    let month = MONTHS[(l.wMonth.clamp(1, 12) - 1) as usize];
    match day(now) - day(t) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..7 => DAYS[l.wDayOfWeek as usize % 7].into(),
        _ if l.wYear == local(now).wYear => format!("{} {month}", l.wDay),
        _ => format!("{} {month} {}", l.wDay, l.wYear),
    }
}

/// Compact form for the chat list.
pub fn short_date(t: i64, now: i64) -> String {
    match day(now) - day(t) {
        0 => clock(t),
        1 => day_name(t, now),
        2..7 => day_name(t, now).chars().take(3).collect(),
        _ => day_name(t, now),
    }
}

/// The Windows sound for a new chat message.
pub fn chime() {
    let _ = unsafe { PlaySoundW(w!("Notification.IM"), None, SND_ALIAS | SND_ASYNC | SND_NODEFAULT) };
}

/// A sound that plays until it ends or is dropped.
pub struct Sound(#[allow(dead_code)] Vec<u8>);

impl Sound {
    pub fn play(wav: Vec<u8>) -> Self {
        // Windows reads from this memory while it plays, and moving a `Vec` does not move its contents.
        let _ = unsafe { PlaySoundW(PCWSTR(wav.as_ptr() as _), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
        Self(wav)
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        // Returns only once nothing reads the memory any more.
        let _ = unsafe { PlaySoundW(None, None, SND_FLAGS(0)) };
    }
}

pub fn set_on_top(hwnd: HWND, on: bool) {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    let _ = unsafe { SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

pub fn placement(hwnd: HWND) -> Option<[i32; 5]> {
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(hwnd, &mut p).ok()? };
    let r = p.rcNormalPosition;
    let full = p.showCmd == SW_SHOWMAXIMIZED.0 as u32 || p.flags.contains(WPF_RESTORETOMAXIMIZED);
    Some([r.left, r.top, r.right, r.bottom, full as i32])
}

/// Windows moves the window back on screen if its monitor is gone.
pub fn place(hwnd: HWND, [left, top, right, bottom, full]: [i32; 5], show: SHOW_WINDOW_CMD) {
    let p = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags: if full == 1 { WPF_RESTORETOMAXIMIZED } else { Default::default() },
        showCmd: show.0 as u32,
        rcNormalPosition: RECT { left, top, right, bottom },
        ..Default::default()
    };
    let _ = unsafe { SetWindowPlacement(hwnd, &p) };
}

/// Work area and scale of the monitor somebody is working on.
pub fn desk() -> (RECT, f32) {
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut same) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        (info.rcWork, dpi as f32 / 96.0)
    }
}

/// A game, film or presentation fills the screen, or nobody is there.
pub fn do_not_disturb() -> bool {
    let state = unsafe { SHQueryUserNotificationState() };
    matches!(state, Ok(QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE | QUNS_NOT_PRESENT))
}

// ---------------------------------------------------------------- icon near the clock

pub fn icon() -> HICON {
    unsafe {
        let own = GetModuleHandleW(None).and_then(|m| LoadIconW(Some(m.into()), PCWSTR(1 as _)));
        own.or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default()
    }
}

/// Show the icon with this hint, or take it away.
pub fn tray(hwnd: HWND, message: u32, hint: Option<&str>) {
    let mut data = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
    unsafe {
        let Some(hint) = hint else {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            return;
        };
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = message;
        data.hIcon = icon();
        // The last character stays zero.
        for (to, from) in data.szTip[..127].iter_mut().zip(hint.encode_utf16()) {
            *to = from;
        }
        if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
            let _ = Shell_NotifyIconW(NIM_ADD, &data);
        }
    }
}

/// Menu of the icon. Returns the number of the picked entry, counted from 1.
pub fn menu(hwnd: HWND, entries: &[PCWSTR]) -> usize {
    unsafe {
        dark_menus();
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        for (i, text) in entries.iter().enumerate() {
            let _ = AppendMenuW(menu, MF_STRING, i + 1, *text);
        }
        let _ = SetMenuDefaultItem(menu, 1, 0);
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without this the menu would not close on a click elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        picked.0 as usize
    }
}

/// Windows has no documented way to ask for dark menus. Without these two they are just light.
fn dark_menus() {
    unsafe {
        let Ok(theme) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        let find = |ordinal: usize| GetProcAddress(theme, PCSTR(ordinal as _));
        if let (Some(mode), Some(flush)) = (find(135), find(136)) {
            const FORCE_DARK: i32 = 2;
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(i32) -> i32>(mode)(FORCE_DARK);
            flush();
        }
    }
}

/// Start with Windows, without a window.
pub fn set_autostart(on: bool) {
    const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: PCWSTR = w!("TelegramReworked");
    unsafe {
        let Some(exe) = std::env::current_exe().ok().filter(|_| on) else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME);
            return;
        };
        let line: Vec<u16> = format!("\"{}\" --background\0", exe.display()).encode_utf16().collect();
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, NAME, REG_SZ.0, Some(line.as_ptr() as _), line.len() as u32 * 2);
    }
}

pub fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    on.as_bool()
}

pub fn fatal(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("TelegramReworked"), MB_ICONERROR) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_links_open() {
        assert_eq!(web_url("example.com/a").as_deref(), Some("https://example.com/a"));
        assert_eq!(web_url("example.com:8080/a").as_deref(), Some("https://example.com:8080/a"));
        assert_eq!(web_url("HTTP://x.y").as_deref(), Some("HTTP://x.y"));
        for bad in [
            "javascript:alert(1)",
            "file:///c:/windows/notepad.exe",
            "ms-settings:privacy",
            "\\\\host\\share.x\\a",
            "C:\\x.exe",
            "calc",
            "https://a b",
            "https://evil.example\\@good.example",
            "x.com:evil",
            "tg://resolve?domain=a",
        ] {
            assert_eq!(web_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn host_ignores_userinfo() {
        assert_eq!(host("https://google.com@evil.example/x"), "evil.example");
        assert_eq!(host("https://a.b:1/c"), "a.b:1");
    }

    #[test]
    fn day_counts_are_contiguous() {
        // Noon UTC avoids flipping the local date in any time zone from -11 to +11.
        let noon = |d: i64| d * 86400 + 43200;
        for d in [0, 59, 365, 10957, 19782, 20000, 47540] {
            assert_eq!(day(noon(d)), d);
            assert_eq!(day(noon(d + 1)) - day(noon(d)), 1);
        }
        assert_eq!(day_name(noon(20000), noon(20000)), "Today");
        assert_eq!(day_name(noon(19999), noon(20000)), "Yesterday");
    }
}
