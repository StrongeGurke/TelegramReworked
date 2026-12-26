# Privacy

Unofficial Telegram Reworked is a program that runs on your PC. There is no server behind
it and no company that receives anything. The people who write it **do not collect, see or
store any data about you**: no telemetry, no crash reports, no statistics.

## Who your PC talks to

| Whom | When | What they learn |
| --- | --- | --- |
| **Telegram** | While you are logged in | Everything you do in Telegram, exactly as with the official apps, and your IP address. The app says it is running on a "Desktop" with "Windows", not more. [Telegram's privacy policy](https://telegram.org/privacy) applies |
| **my.telegram.org** | Once, if you let the app set up your API key | Your phone number and the login code, which Telegram has anyway |
| **GitHub** | 8 seconds after the start and every 12 hours, and when you install an update | Your IP address and that somebody uses this app. Not your account, not your version. [GitHub's privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) applies. Turn it off under *Settings → Security → Updates* |

The microphone is used only while you record a voice message. *Set up for me* looks for a
proxy on this PC and reads the names of network adapters to see a VPN; neither leaves the PC.
Watching a story tells its author, and votes in public polls are visible to others.

Links you click open in your browser. Nothing else is contacted. With a SOCKS5 proxy set,
all of the above goes through it, and nothing falls back to a direct connection.

Channels show Telegram's official sponsored messages because Telegram requires that of every
app. They come from Telegram as plain text. Telegram is told that one was shown or clicked.
The advertiser learns nothing unless you click. Nobody involved in this project earns
anything from them.

## What is on your PC

One file, `%APPDATA%\TelegramReworked\vault.bin`, encrypted with your Windows account. If
you set a passcode, accounts and secret chats are encrypted with that as well. It holds:

- the login of each account, its name and your API key,
- your settings, the window position and the proxy,
- secret chats with their keys and texts, unless you turn off *Keep secret chats*.

Normal chats, pictures and drafts live in memory and are gone when the app quits. Files you
save go to your Downloads folder. An update passes through
`%LOCALAPPDATA%\TelegramReworked-Update` and is deleted at the next check. If you turn on
*Start with Windows*, that is noted in the registry.

**Deleting it:** *Log out and wipe this account here* ends the login at Telegram and removes
the account from the file. Uninstalling removes the file. What is in your Telegram account
stays there until you delete it with Telegram.

## What it cannot promise

- Normal chats are not end-to-end encrypted. Telegram can read them, whatever app you use.
  Only secret chats are.
- Neither the encryption nor the passcode helps against malware that runs under your own
  Windows account while the app is unlocked.
- The passcode protects your accounts in that file. A short one can be guessed by somebody who has
  a copy of the file **and** access to your Windows account.
- Hiding the window from screen capture is a request to Windows. A camera still sees the screen.
- The secret chat code follows Telegram's published rules and is tested, but no independent
  expert has reviewed it. Do not bet your safety on it.

Changes to this page are visible in [its history](https://github.com/StrongeGurke/TelegramReworked/commits/main/PRIVACY.md).
