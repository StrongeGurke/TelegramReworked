# What Telegram Desktop does, and what this client does instead

Notes from reading the public source of
[Telegram Desktop](https://github.com/telegramdesktop/tdesktop) 7.5.4 before writing
this client. No code was copied; Telegram Desktop is GPL-licensed, this project is not
derived from it. Counts come from simple text searches and are approximate.

| Topic | Telegram Desktop | Telegram Reworked |
| --- | --- | --- |
| Size | ~1.58 million lines in `SourceFiles` | ~16 000 lines including tests, one 7 MB executable |
| UI | Qt with its own widget toolkit | Direct2D and DirectWrite, both part of Windows |
| Timers | ~300 `base::Timer` members | One one-shot timer and one for the desktop island, armed only for popups, "typing…", the lock and the next look for updates |
| Tray | Window **and** tray by default, keeps running after close | Icon only while the window is closed. Close can mean exit instead |
| Updates | Built-in update checker (`core/update_checker.cpp`) | Asks GitHub twice a day, tells you, installs only when you say so. Can be turned off |
| Crash reports | Can be sent to `tdesktop.com/crash.php` | None |
| Keep-alive | Ping about every 30 s, also in the background | Ping every 60 s. On request no connection when minimised |
| On disk | Encrypted cache of media, drafts, settings | One encrypted file with logins, settings and secret chats |

## Design consequences

- **Draw on demand.** The UI thread blocks in `GetMessage`. A frame is drawn only after
  input, a network event, or while something is moving. Even the caret does not blink,
  because blinking wakes the CPU twice a second.
- **Let go of the GPU.** Graphics drivers keep their own threads ticking even when a
  program draws nothing. The device is released on minimise and rebuilt on restore.
- **One idle socket per account in the background.** Messages arrive over it, nothing polls. If you
  choose *Receive messages: While open*, it is closed as well when you minimise.
- **One network thread.** A single-threaded `tokio` runtime carries all of MTProto.
- **Secret chats.** Telegram Desktop has none. Here they work, and because their keys cannot
  be fetched again, they are written to the encrypted file before anything is confirmed.
- **Moving pictures without extra libraries.** Videos and GIFs go through Windows' own
  decoder. Animated stickers are drawn by a small player for the subset of Lottie that
  Telegram allows. Only what is on screen moves, and only while the window is in front.
- **Nothing cached on disk.** Chats and pictures live in memory only, pictures under a
  fixed budget of 48 MB.
