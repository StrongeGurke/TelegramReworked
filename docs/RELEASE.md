**Install:** download `TelegramReworked-Setup.exe` and run it. No admin rights needed.
`TelegramReworked-Portable.exe` is the same program without the installer.

The files are not code-signed, so SmartScreen may warn you ("More info" → "Run anyway").
They were built by the public workflow in this repository. You can check that yourself:

```
gh attestation verify TelegramReworked-Setup.exe --repo StrongeGurke/TelegramReworked
```

**New in 0.4.0**
- **Messages arrive in the background** and drop in as an island at the top of the desktop.
  It never takes the focus and stays away from full-screen apps.
- **Changed: closing the window no longer quits.** The app stays near the clock, connected,
  until you quit it there with a right-click. *Settings → Alerts → Receive messages* brings
  the old behaviour back. "Sleep when minimised" is now "While open" on that page and has
  to be chosen again.
- **New Alerts page:** whose messages pop up, where, how long, text, sound, start with Windows.
- **New look and motion:** white controls, stretchy switches, lists that slide in one by one,
  an island that blends from one message to the next.
- **"Too many tries":** the login screen now remembers it and says when to try again.
- Fixed: messages could stop arriving after a flaky connection, unread counts could be too
  high after a reconnect, and muting on another device was not noticed.

If Telegram says "too many tries", wait until the next day. No app can lift that limit.
