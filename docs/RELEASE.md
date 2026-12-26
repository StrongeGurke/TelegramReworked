**Install:** download `TelegramReworked-Setup.exe` and run it. No admin rights needed.
`TelegramReworked-Portable.exe` is the same program without the installer.

The files are not code-signed, so SmartScreen may warn you ("More info" → "Run anyway").
They were built by the public workflow in this repository. You can check that yourself:

```
gh attestation verify TelegramReworked-Setup.exe --repo StrongeGurke/TelegramReworked
```

**New in 0.2.0**
- Copy the whole my.telegram.org page and paste it once. The app finds the key itself.
- Builds can carry their own key. Then the app starts straight with the QR code.
- Clearer login screens and error messages.

Telegram requires an API key for unofficial apps. See the README for the one-time setup.
