# TelegramReworked

An **unofficial** Telegram client for Windows 11, written from scratch in Rust.
Pure black for OLED screens, one small executable, and nothing running in the background.

![Chat window with a message popup](docs/screenshot.png)

> This is an independent app that uses the [Telegram API](https://core.telegram.org/api)
> and is part of the Telegram ecosystem. It is not made or endorsed by Telegram.

## Install

1. Download **`TelegramReworked-Setup.exe`** from the
   [latest release](../../releases/latest) and run it. No admin rights needed.
   It is not code-signed, so SmartScreen may ask: *More info → Run anyway*.
2. One time only: sign in at [my.telegram.org](https://my.telegram.org/apps), open
   **API development tools** and create an app. Copy the whole page (`Ctrl+A`, `Ctrl+C`)
   and press `Ctrl+V` in TelegramReworked. It finds the key by itself.
3. Log in like in any Telegram app: scan the QR code
   (*Settings → Devices → Link Desktop Device*) or use your phone number.

**Why a key?** Every Telegram app has one. The official apps have it built in. Telegram
requires unofficial apps to use their own and blocks its public sample key for logins.
This project does not borrow the key of an official app, because that breaks Telegram's
terms and could put your account at risk.

**"Too many tries" on my.telegram.org?** That is a temporary limit by Telegram. Stop
trying for a while, ideally until the next day, then try once.

## Quiet by design

Measured on Windows 11 with an NVIDIA GPU, demo data, build 0.1.0:

| | CPU | Memory (private) | Connections |
| --- | --- | --- | --- |
| Window open, idle | 0.05 to 0.2 % of one core, **0 frames drawn** | ~75 MB, mostly the graphics driver | 1 |
| Minimised | **0.00 %** | ~11 MB | **0** |

What is left while idle comes from the graphics driver and from Windows messages sent to
every window, not from this app doing work.

- No tray icon, no autostart, no updater, no telemetry, no crash reports.
- Closing the window ends the program.
- Minimised means disconnected, so **you get no notifications while minimised**.
  You can turn this off in the settings.

## Private by design

- **One file on disk.** The login key and settings sit in
  `%APPDATA%\TelegramReworked\vault.bin`, encrypted with your Windows account (DPAPI).
  Chats, pictures and drafts are never written to disk.
- **Hidden from screen capture.** Screenshots, recordings and Windows Recall see a black
  window. This is a setting.
- **SOCKS5 proxy**, for example Tor. If the proxy is down, the app stays offline and
  does not fall back to a direct connection.
- **Location and camera data are removed** from JPEG and PNG photos before sending. If that
  fails, the photo is not sent. Videos and other files are sent unchanged.
- **No link previews** are requested for messages you send.
- **Copied messages stay out** of clipboard history and cloud clipboard.
- **Downloads are marked** as coming from the internet and are never opened for you.
- **Links with a hidden target** show where they really go before opening.
- **Lock down account privacy** hides your number, last seen, birthday and the link on
  forwarded messages from everyone, and limits photo, bio, calls and group invites to
  contacts. It changes your account, so it applies to all your devices. Telegram also
  stops showing you other people's last seen.

![Settings](docs/settings.png)

### What it cannot do for you

- Telegram's normal cloud chats are **not** end-to-end encrypted. Telegram can read them,
  whichever client you use.
- DPAPI protects against someone copying your disk, not against malware running under
  your own Windows account.
- Other people still see when you read messages, type or are online. Telegram's terms
  do not allow clients to hide that.

## What is missing

No secret chats, calls, voice message playback, animated stickers, polls or screen reader
support yet. Self-destructing media must be opened on your phone. Channels show Telegram's
official sponsored messages as plain text, because Telegram's
[API terms](https://core.telegram.org/api/terms) require it. Nothing is loaded from the
advertiser unless you click.

## Keys

| Key | Action |
| --- | --- |
| `Enter` / `Shift+Enter` | Send / new line |
| `↑` in an empty field | Edit your last message |
| `Ctrl+F` | Search (`Enter` also searches Telegram) |
| `Alt+↑` / `Alt+↓` | Previous / next chat |
| `Esc` | Cancel, close, go back |
| Right click | Reply, react, copy, save, edit, delete |

## Build

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```
cargo build --release
target\release\TelegramReworked.exe --demo
```

**Login without the key step.** Set `TELEGRAM_API_ID` and `TELEGRAM_API_HASH` while
building and the app starts straight with the QR code. The release workflow reads both
from the repository secrets of the same name. Anyone can extract a built-in key from a
published program, and Telegram ties it to the account that created it.

`--demo` shows the whole interface with invented data and never touches the network.

| File | Job |
| --- | --- |
| `main.rs` | Window, message loop |
| `ui.rs`, `view.rs`, `edit.rs` | State and input, drawing, text fields |
| `gfx.rs`, `image.rs` | Direct2D, safe picture decoding |
| `net.rs` | Everything that talks to Telegram, on [grammers](https://codeberg.org/Lonami/grammers) |
| `vault.rs`, `files.rs`, `win.rs` | Encrypted storage, file safety, Windows helpers |

[Notes on Telegram Desktop](docs/ANALYSIS.md) explain the design choices.

## License

[MIT](LICENSE)
