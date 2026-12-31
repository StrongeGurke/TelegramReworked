# TelegramReworked

An **unofficial** Telegram client for Windows 11, written from scratch in Rust.
Pure black for OLED screens, one small executable, several accounts, end-to-end encrypted
secret chats, and new messages in an island at the top of your desktop.

![Chat window with a message popup](docs/screenshot.png)

> This is an independent app that uses the [Telegram API](https://core.telegram.org/api)
> and is part of the Telegram ecosystem. It is not made or endorsed by Telegram.

## Install

1. Download **`TelegramReworked-Setup.exe`** from the
   [latest release](../../releases/latest) and run it. No admin rights needed.
   It is not code-signed, so SmartScreen may ask: *More info → Run anyway*.
2. Type your phone number. **The first time you get two codes**: one sets the app up,
   one logs you in. After that, logging in takes one code or a QR scan
   (*Settings → Devices → Link Desktop Device*), like in any Telegram app.

**Why two codes?** Every Telegram app needs an API key. The official apps have theirs built
in, and Telegram requires unofficial apps to use their own. With the first code the app
signs in to [my.telegram.org](https://my.telegram.org), Telegram's own site, looks up the
key of *your* account or creates one, and signs out again. Nobody else is involved and the
key stays encrypted on your PC. By creating it you accept Telegram's
[API terms](https://core.telegram.org/api/terms).

This project does not borrow the key of an official app, because that breaks Telegram's
terms and could put your account at risk. If you already have a key, enter it under
**I have an API key** on the login screen. You can set a proxy there too.

**"Too many tries"?** That is a temporary limit by Telegram, and no app can lift it. Stop
trying, ideally until the next day, then try once. The app remembers when it happened and
tells you when to try again. A key you already have works right away.

## Verifying downloads

The files are not code-signed yet ([code signing policy](docs/CODE_SIGNING.md)). Releases are built by the
[public workflow](.github/workflows/build.yml), which attests each file. To check one with the
[GitHub CLI](https://cli.github.com):

```
gh attestation verify TelegramReworked-Setup.exe --repo StrongeGurke/TelegramReworked
```

An attestation shows which workflow built a file. It is not a Windows publisher signature and does not
affect the SmartScreen warning.

## Quiet by design

Measured on Windows 11 with an NVIDIA GPU, demo data, build 0.5.0:

| | CPU | Memory (private) | Connections |
| --- | --- | --- | --- |
| Window open, idle | **0 frames drawn**, below 1 % of one core | ~82 MB, mostly the graphics driver | 1 |
| Minimised or closed | **0.00 %** | ~40 MB | 1, or **0** with *While open* |

What is left while idle comes from the graphics driver and from Windows messages sent to
every window, not from this app doing work.

- No telemetry, no crash reports. Starting with Windows is off until you turn it on.
- **Updates ask first.** Twice a day the app asks GitHub whether there is a newer version
  and tells you. One click installs it, and you stay logged in. The download has to match
  the checksum GitHub lists for it. You can turn the question off.
- **Closing the window keeps the app running** near the clock, with one connection to
  Telegram, so that messages still arrive. Right-click the icon there to quit.
- Do not want that? *Settings → Alerts → Receive messages*:
  - **While minimised**: closing the window ends the program.
  - **While open**: minimising also disconnects completely. No traffic, no messages.

## Messages on your desktop

While another window is in front, a new message drops in at the top of the screen. It never
takes the focus, clicks beside it go to whatever is underneath, and its window exists only
while it shows something. It waits while your mouse is on it. Click it to open the chat.

You choose whose messages appear, whether the text is shown, where on the screen, for how
long, and with or without a sound. Muted and archived chats never pop up, and nothing
appears over full-screen apps unless you allow it.

## Smooth when it moves

Movement uses springs solved for the exact time of each frame, so it looks the same at 60
and 240 Hz, and can change direction midway. New messages push the chat up, chats glide to
their new place, menus grow out of the pointer. Once everything has arrived, drawing stops
completely.

Measured on a 165 Hz monitor: 95 % of frames arrived exactly on time, with 2 to 5 ms of
work each. The rest are mostly things shown for the very first time. You can reduce animations to fades or turn them off, and the app follows the
Windows setting *Animation effects*.

## Secret chats

Right-click a person and choose **Start secret chat**. Such a chat exists only on this PC and
on one device of the other person. Telegram carries it but cannot read it. Messages can
delete themselves after they were read, and both sides can compare a picture of the key to be
sure that nobody sits in between.

If somebody asks *you* for a secret chat, it waits until you accept. The first of your
devices that accepts gets it, so you may prefer your phone.

The code follows [Telegram's published rules](https://core.telegram.org/api/end-to-end),
but no independent expert has reviewed it.

## Polls, stories and voice messages

- **Polls**: vote, take a vote back, answer quizzes. Make one by right-clicking a group,
  channel or *Saved Messages*.
- **Stories** of your contacts and channels sit above the chat list. Watching one tells its
  author, as in the official apps.
- **Voice messages**: with nothing typed, the send button is a microphone.

## Several accounts

Click your picture at the top left to add an account or switch (`Ctrl+1` to `Ctrl+9`). Each has its
own connection, and messages from all of them can pop up. Logins survive restarts and updates.

## Private by design

Safe settings are the default. You may change every one of them, and the app says plainly
what you give up when you do. [PRIVACY.md](PRIVACY.md) lists who your PC talks to.

- **One file on disk**, `%APPDATA%\TelegramReworked\vault.bin`, encrypted with your Windows
  account (DPAPI). It holds logins, settings and secret chats. Normal chats, pictures and
  drafts are never written to disk.
- **Passcode**, optional: encrypts your accounts once more and locks the app by hand, after a
  while, or when closed. It can wipe everything after ten wrong tries.
- **Hidden from screen capture.** Screenshots, recordings and Windows Recall see a black window.
- **SOCKS5 proxy**, for example Tor. If the proxy is down, the app stays offline and
  does not fall back to a direct connection. *Set up for me* finds Tor or another proxy
  already running on this PC, sets it up and says whether a VPN is connected.
- **Foreign code stays out**: Windows is told to refuse DLLs from network shares and hooks
  injected by other programs.
- **Location and camera data are removed** from JPEG and PNG photos before sending. If that
  fails, the photo is not sent. Videos and other files are sent unchanged.
- **No link previews** are requested for messages you send.
- **Copied messages stay out** of clipboard history and cloud clipboard, and can vanish after a minute.
- **Downloads are marked** as coming from the internet and are never opened for you.
- **Links with a hidden target** show where they really go before opening.
- **Your account's own privacy settings**, all in one place: who sees your number, last seen,
  photo, bio and birthday, who may call, add or write to you. *Lock down everything* sets
  them to the strictest at once. This applies to all your devices.

## Settings

![Settings](docs/settings.png)

| Page | What you can change |
| --- | --- |
| Look | Accent colour, message text size, animations, compact chat list, window |
| Chats | What `Enter` does, asking before writing to many, loading photos, playing GIFs and stickers, scroll speed |
| Alerts | When to receive messages, start with Windows, all accounts at once, popups: whose, where, how long, text, sound |
| Security | Passcode and lock, screen capture, secret chats, clipboard, photo data, links, proxy, updates |
| Privacy | Who can see or do what, strangers, reading times, automatic deletion, blocked people |
| Account | Name, username, bio, photo, accounts on this PC, logged-in devices and websites, self-destruction, logging out |

Right-click a chat to pin, mute, archive, mark, block or delete it. Click its name at the top for
everything else: members, invite link, bot commands, shared settings.

### What it cannot do for you

- Telegram's normal cloud chats are **not** end-to-end encrypted. Telegram can read them,
  whichever client you use.
- DPAPI protects against someone copying your disk, not against malware running under
  your own Windows account.
- Other people still see when you read messages, type or are online. Telegram's terms
  do not allow clients to hide that.

## What is missing

There are no voice or video calls, on purpose. Posting stories, recording video messages, a sticker
picker and screen reader support are not there yet. View-once media must be opened on your phone, and two-step verification is set up in an
official app. Channels show Telegram's official sponsored messages as plain text, because Telegram's
[API terms](https://core.telegram.org/api/terms) require it. Nothing is loaded from the
advertiser unless you click.

## Keys

| Key | Action |
| --- | --- |
| `Enter` / `Shift+Enter` | Send / new line |
| `↑` in an empty field | Edit your last message |
| `Ctrl+Enter` | Always send |
| `Ctrl+,` | Settings |
| `Ctrl+F` | Search all chats (`Enter` also searches Telegram) |
| `Ctrl+Shift+F` | Search in this chat |
| `Ctrl+1` … `Ctrl+9` | Switch account |
| `Ctrl+L` | Lock |
| `Alt+↑` / `Alt+↓` | Previous / next chat |
| `Esc` | Cancel, close, go back |
| Right click | Everything you can do with a chat or message |

## Build

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```
cargo build --release
target\release\TelegramReworked.exe --demo
```

**Login with a built-in key.** Set `TELEGRAM_API_ID` and `TELEGRAM_API_HASH` while
building and the app starts straight with the QR code. The release workflow reads both
from the repository secrets of the same name. Anyone can extract a built-in key from a
published program, and Telegram ties it to the account that created it.

`--demo` shows the whole interface with invented data and never touches the network.

| File | Job |
| --- | --- |
| `main.rs` | Window, message loop |
| `ui.rs`, `seats.rs`, `edit.rs` | State and input, several accounts, text fields |
| `view.rs`, `over.rs`, `pages.rs` | Drawing: chats, menus and questions, settings |
| `gfx.rs`, `image.rs`, `player.rs`, `lottie.rs` | Direct2D, pictures, videos and sound, animated stickers |
| `net.rs`, `manage.rs`, `media.rs`, `convert.rs` | Everything that talks to Telegram, on [grammers](https://codeberg.org/Lonami/grammers) |
| `secret.rs`, `whisper.rs` | Secret chats: the encryption, and carrying it |
| `portal.rs`, `update.rs`, `web.rs` | Key setup at my.telegram.org, updates from GitHub, a tiny HTTPS client |
| `pop.rs`, `motion.rs` | The island on the desktop, springs |
| `vault.rs`, `store.rs`, `files.rs`, `win.rs` | Encrypted storage, session, file safety, Windows helpers |

[Notes on Telegram Desktop](docs/ANALYSIS.md) explain the design choices.

## Legal

[MIT](LICENSE), without any warranty. The licences of the packages inside are in
[THIRD-PARTY.txt](THIRD-PARTY.txt). [Legal notes](docs/LEGAL.md) explain how this app follows
Telegram's API terms, and why it has no "ghost mode". Telegram is a trademark of its owner.
