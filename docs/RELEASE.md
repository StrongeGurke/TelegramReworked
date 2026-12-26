**Install:** download `TelegramReworked-Setup.exe` and run it. No admin rights needed.
`TelegramReworked-Portable.exe` is the same program without the installer.

The files are not code-signed, so SmartScreen may warn you ("More info" → "Run anyway").
They were built by the public workflow in this repository. You can check that yourself:

```
gh attestation verify TelegramReworked-Setup.exe --repo StrongeGurke/TelegramReworked
```

**New in 0.3.0**
- **Log in with just your phone number.** The app sets up its own API key in your Telegram
  account, so there is nothing to copy from a website. The first login takes two codes.
- **Smooth animations** for scrolling, messages, chats, menus and pages, at your monitor's
  full frame rate. Nothing is drawn once they end.
- **New settings:** accent colours, text size, animation level, compact list, sound, scroll
  speed, `Ctrl+Enter` to send, always on top, and the window reopens where you left it.
- The window no longer takes the focus when another program starts it in the background.

If Telegram says "too many tries", wait until the next day. No app can lift that limit.
