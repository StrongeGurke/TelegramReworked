# What Telegram Desktop does, and what this client does instead

Notes from reading the public source of
[Telegram Desktop](https://github.com/telegramdesktop/tdesktop) 7.5.4 before writing
this client. No code was copied; Telegram Desktop is GPL-licensed, this project is not
derived from it. Counts come from simple text searches and are approximate.

| Topic | Telegram Desktop | Telegram Reworked |
| --- | --- | --- |
| Size | ~1.58 million lines in `SourceFiles` | ~6 000 lines, one 4 MB executable |
| UI | Qt with its own widget toolkit | Direct2D and DirectWrite, both part of Windows |
| Timers | ~300 `base::Timer` members | One one-shot timer and one for the desktop island, armed only while a popup or "typing…" is showing |
| Tray | Window **and** tray by default, keeps running after close | Icon only while the window is closed. Close can mean exit instead |
| Updates | Built-in update checker (`core/update_checker.cpp`) | None. You decide when to update |
| Crash reports | Can be sent to `tdesktop.com/crash.php` | None |
| Keep-alive | Ping about every 30 s, also in the background | Ping every 60 s. On request no connection when minimised |
| On disk | Encrypted cache of media, drafts, settings | One encrypted file with the login key and settings |

## Design consequences

- **Draw on demand.** The UI thread blocks in `GetMessage`. A frame is drawn only after
  input, a network event, or while something is moving. Even the caret does not blink,
  because blinking wakes the CPU twice a second.
- **Let go of the GPU.** Graphics drivers keep their own threads ticking even when a
  program draws nothing. The device is released on minimise and rebuilt on restore.
- **One idle socket in the background.** Messages arrive over it, nothing polls. If you
  choose *Receive messages: While open*, it is closed as well when you minimise.
- **One network thread.** A single-threaded `tokio` runtime carries all of MTProto.
- **Nothing cached on disk.** Chats and pictures live in memory only, pictures under a
  fixed budget of 48 MB.
