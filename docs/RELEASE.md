**Install:** download `TelegramReworked-Setup.exe` and run it. No admin rights needed.
`TelegramReworked-Portable.exe` is the same program without the installer.

The files are not code-signed, so SmartScreen may warn you ("More info" → "Run anyway").
They were built by the public workflow in this repository. You can check that yourself:

```
gh attestation verify TelegramReworked-Setup.exe --repo StrongeGurke/TelegramReworked
```

You need your own free API key from https://my.telegram.org to log in. See the README.
